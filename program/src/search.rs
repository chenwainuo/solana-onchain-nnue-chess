//! CU-metered Iterative-Deepening Alpha-Beta + Quiescence chess search for Solana sBPF.

use crate::board::{
    move_flags, move_from, move_is_capture, move_is_promo, move_promo_piece, move_to, BoardState,
    Move, BISHOP, FLAG_EP_CAPTURE, FLAG_KING_CASTLE, FLAG_QUEEN_CASTLE, KING, KNIGHT, NO_PIECE,
    PAWN, QUEEN, ROOK,
};
use crate::nnue::{evaluate, update_accumulator_fused, Accumulator, NnueWeightsAccount};

pub const MAX_PLY: usize = 14;
pub const TT_SIZE: usize = 1024; // Power of 2 (1024 * 8 = 8 KB)
const TT_MASK: usize = TT_SIZE - 1;

const INF: i32 = 30_000;
const MATE_SCORE: i32 = 29_000;
const MATE_THRESHOLD: i32 = 28_000;

const TT_EXACT: u8 = 1;
const TT_LOWER: u8 = 2;
const TT_UPPER: u8 = 3;

// Calibrated to akimbo's SCALE=400 WDL-logit internal units (~300 = 1 pawn, ~1200 = minor, ~3000 = queen)
static PIECE_VALUES: [i32; 6] = [350, 1_200, 1_250, 1_850, 3_200, 20_000];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TtEntry {
    pub key16: u16,
    pub best_move: Move,
    pub score: i16,
    pub depth: i8,
    pub flag: u8,
}

/// Static search workspace (~31.5 KB) mapped directly into sBPF's unused 32 KB heap region.
/// Keeps recursive stack frames < 200 bytes and eliminates per-node array zero-initialization.
#[repr(C, align(8))]
pub struct SearchWorkspace {
    pub tt: [TtEntry; TT_SIZE],
    pub acc: [Accumulator; MAX_PLY + 1],
    pub move_bufs: [[Move; 256]; MAX_PLY + 1],
    pub score_bufs: [[i16; 256]; MAX_PLY + 1],
    pub history: [[i16; 64]; 6],
    pub killers: [[Move; 2]; MAX_PLY + 1],
    pub rep_stack: [u64; 48],
    pub rep_base_len: usize,
    pub nodes: u32,
    pub q_fast_leaves: u32,
    pub pseudo_tested: u32,
    pub acc_updates: u32,
    pub evals: u32,
    pub max_cu_budget: u64,
    pub aborted: bool,
}

const _: () = assert!(core::mem::size_of::<SearchWorkspace>() <= 32 * 1024);

pub struct SearchResult {
    pub best_move: Move,
    pub score_cp: i16,
    pub depth: u8,
    pub nodes: u32,
    pub remaining_cus: u64,
}

#[inline(always)]
pub fn estimated_used_cus(
    nodes: u32,
    q_fast_leaves: u32,
    pseudo_tested: u32,
    acc_updates: u32,
    evals: u32,
) -> u64 {
    // Hardware-calibrated sBPF instruction cost model including rejected check-evasion `try_make_move` calls!
    let full_nodes = nodes.saturating_sub(q_fast_leaves);
    32_000u64
        + (full_nodes as u64) * 2_200u64
        + (q_fast_leaves as u64) * 300u64
        + (pseudo_tested as u64) * 850u64
        + (acc_updates as u64) * 950u64
        + (evals as u64) * 1_500u64
}

impl SearchWorkspace {
    pub fn init_for_search(
        &mut self,
        root_acc: &Accumulator,
        hash_history: &[u64; 32],
        history_len: usize,
        max_cu_budget: u64,
    ) {
        self.acc[0] = *root_acc;
        self.nodes = 0;
        self.q_fast_leaves = 0;
        self.pseudo_tested = 0;
        self.acc_updates = 0;
        self.evals = 0;
        self.max_cu_budget = max_cu_budget;
        self.aborted = false;

        let h_len = if history_len > 32 { 32 } else { history_len };
        for i in 0..h_len {
            self.rep_stack[i] = hash_history[i];
        }
        self.rep_base_len = h_len;

        // Clear small heuristic tables (TT is cleared by caller or freshly zeroed by SVM heap)
        self.killers = [[0; 2]; MAX_PLY + 1];
        self.history = [[0; 64]; 6];
    }

    #[inline(always)]
    fn check_budget(&mut self) -> bool {
        if self.aborted {
            return true;
        }
        if estimated_used_cus(
            self.nodes,
            self.q_fast_leaves,
            self.pseudo_tested,
            self.acc_updates,
            self.evals,
        ) >= self.max_cu_budget
        {
            self.aborted = true;
            return true;
        }
        false
    }

    #[inline]
    fn is_repetition(&self, zobrist: u64, ply: usize) -> bool {
        let total = self.rep_base_len + ply;
        let mut i = 0;
        while i < total {
            if self.rep_stack[i] == zobrist {
                return true;
            }
            i += 1;
        }
        false
    }
}

static CENTER_PST: [i16; 64] = [
    -20, -10, -10, -10, -10, -10, -10, -20,
    -10,   0,   5,   5,   5,   5,   0, -10,
    -10,   5,  18,  22,  22,  18,   5, -10,
    -10,   8,  22,  32,  32,  22,   8, -10,
    -10,   8,  22,  32,  32,  22,   8, -10,
    -10,   5,  18,  22,  22,  18,   5, -10,
    -10,   0,   5,   5,   5,   5,   0, -10,
    -20, -10, -10, -10, -10, -10, -10, -20,
];

#[inline(always)]
fn score_moves(
    ws: &mut SearchWorkspace,
    board: &BoardState,
    ply: usize,
    count: usize,
    tt_move: Move,
) {
    let k0 = ws.killers[ply][0];
    let k1 = ws.killers[ply][1];
    for i in 0..count {
        let mv = ws.move_bufs[ply][i];
        let s: i32 = if mv == tt_move {
            30_000
        } else if move_is_promo(mv) {
            let pp = move_promo_piece(mv);
            if pp == QUEEN {
                26_000
            } else if pp == KNIGHT {
                20_000
            } else {
                12_000
            }
        } else if move_is_capture(mv) {
            let from = move_from(mv);
            let to = move_to(mv);
            let attacker = board.mailbox[from] as usize;
            let victim = if move_flags(mv) == FLAG_EP_CAPTURE {
                PAWN
            } else {
                let v = board.mailbox[to];
                if v == NO_PIECE { PAWN } else { v as usize }
            };
            15_000 + (victim as i32) * 32 - (attacker as i32)
        } else if mv == k0 {
            11_000
        } else if mv == k1 {
            10_500
        } else {
            let from = move_from(mv);
            let to = move_to(mv);
            let p = board.mailbox[from] as usize;
            let flags = move_flags(mv);
            let positional = if flags == FLAG_KING_CASTLE || flags == FLAG_QUEEN_CASTLE {
                90
            } else if p == KING {
                -50
            } else if p == KNIGHT || p == BISHOP || p == PAWN {
                (CENTER_PST[to] - CENTER_PST[from]) as i32
            } else {
                0
            };
            (ws.history[p][to] as i32) + positional
        };
        ws.score_bufs[ply][i] = s as i16;
    }
}

#[inline(always)]
fn pick_next_move(ws: &mut SearchWorkspace, ply: usize, idx: usize, count: usize) -> Move {
    let mut best_idx = idx;
    let mut best_score = ws.score_bufs[ply][idx];
    let mut j = idx + 1;
    while j < count {
        let sc = ws.score_bufs[ply][j];
        if sc > best_score {
            best_score = sc;
            best_idx = j;
        }
        j += 1;
    }
    if best_idx != idx {
        ws.move_bufs[ply].swap(idx, best_idx);
        ws.score_bufs[ply].swap(idx, best_idx);
    }
    ws.move_bufs[ply][idx]
}

#[inline(never)]
fn quiesce(
    ws: &mut SearchWorkspace,
    board: &BoardState,
    weights: &NnueWeightsAccount,
    ply: usize,
    qdepth: u8,
    mut alpha: i32,
    beta: i32,
) -> i32 {
    ws.nodes += 1;
    if ws.check_budget() {
        return 0;
    }

    let us = board.side_to_move as usize;
    if ply >= MAX_PLY || qdepth >= 4 {
        ws.evals += 1;
        return evaluate(&ws.acc[ply], us, weights);
    }

    let in_check = board.in_check(us);
    let mut stand_pat = -INF;

    if !in_check {
        ws.evals += 1;
        stand_pat = evaluate(&ws.acc[ply], us, weights);
        if stand_pat >= beta {
            return beta;
        }
        if stand_pat > alpha {
            alpha = stand_pat;
        }
    }

    let count = if in_check {
        board.generate_pseudo_moves(&mut ws.move_bufs[ply], false)
    } else {
        // Pre-filter target bitboard to ONLY enemy pieces valuable enough to raise stand_pat >= alpha
        let them_bb = board.colors[us ^ 1];
        let mut target_bb = 0u64;
        for p in [PAWN, KNIGHT, BISHOP, ROOK, QUEEN] {
            if stand_pat + PIECE_VALUES[p] + 420 >= alpha {
                target_bb |= board.pieces[p] & them_bb;
            }
        }
        let c = board.generate_captures_onto(&mut ws.move_bufs[ply], target_bb);
        if c == 0 {
            ws.q_fast_leaves += 1;
            return alpha;
        }
        c
    };
    score_moves(ws, board, ply, count, 0);

    let mut legal_count = 0usize;
    for i in 0..count {
        let mv = pick_next_move(ws, ply, i, count);

        // Delta & pawn-defense bad-capture pruning in quiescence when not in check
        if !in_check && !move_is_promo(mv) {
            let to = move_to(mv);
            let victim = if move_flags(mv) == FLAG_EP_CAPTURE {
                PAWN
            } else {
                board.mailbox[to] as usize
            };
            if stand_pat + PIECE_VALUES[victim] + 450 < alpha {
                continue;
            }
            let attacker = board.mailbox[move_from(mv)] as usize;
            if PIECE_VALUES[attacker] > PIECE_VALUES[victim] + 250
                && board.is_attacked_by_pawn(to, us ^ 1)
            {
                continue;
            }
        }

        ws.pseudo_tested += 1;
        if (ws.pseudo_tested & 7) == 0 && ws.check_budget() {
            return 0;
        }
        if let Some((next_board, delta)) = board.try_make_move(mv) {
            legal_count += 1;
            ws.acc_updates += 1;
            if ws.check_budget() {
                return 0;
            }
            let (parent_slice, child_slice) = ws.acc.split_at_mut(ply + 1);
            update_accumulator_fused(&parent_slice[ply], &mut child_slice[0], &delta, weights);

            let score = -quiesce(
                ws,
                &next_board,
                weights,
                ply + 1,
                qdepth + 1,
                -beta,
                -alpha,
            );
            if ws.aborted {
                return 0;
            }
            if score >= beta {
                return beta;
            }
            if score > alpha {
                alpha = score;
            }
        }
    }

    if in_check && legal_count == 0 {
        return -MATE_SCORE + (ply as i32);
    }

    alpha
}

#[inline(never)]
fn negamax(
    ws: &mut SearchWorkspace,
    board: &BoardState,
    weights: &NnueWeightsAccount,
    mut depth: i8,
    ply: usize,
    mut alpha: i32,
    beta: i32,
    allow_null: bool,
) -> i32 {
    if ply > 0 {
        if board.halfmove >= 100
            || board.is_insufficient_material()
            || ws.is_repetition(board.zobrist, ply)
        {
            return 0;
        }
    }

    let is_pv = (beta - alpha) > 1;
    let us = board.side_to_move as usize;
    let in_check = board.in_check(us);

    if in_check && ply + 1 < MAX_PLY {
        depth += 1;
    }

    if depth <= 0 || ply >= MAX_PLY {
        return quiesce(ws, board, weights, ply, 0, alpha, beta);
    }

    ws.nodes += 1;
    if ws.check_budget() {
        return 0;
    }

    if ws.rep_base_len + ply < ws.rep_stack.len() {
        ws.rep_stack[ws.rep_base_len + ply] = board.zobrist;
    }

    // Transposition Table lookup
    let tt_idx = (board.zobrist as usize) & TT_MASK;
    let key16 = (board.zobrist >> 48) as u16;
    let entry = ws.tt[tt_idx];
    let mut tt_move: Move = 0;
    if entry.flag != 0 && entry.key16 == key16 {
        tt_move = entry.best_move;
        if !is_pv && entry.depth >= depth {
            let mut tt_score = entry.score as i32;
            if tt_score > MATE_THRESHOLD {
                tt_score -= ply as i32;
            } else if tt_score < -MATE_THRESHOLD {
                tt_score += ply as i32;
            }
            match entry.flag {
                TT_EXACT => return tt_score,
                TT_LOWER if tt_score >= beta => return tt_score,
                TT_UPPER if tt_score <= alpha => return tt_score,
                _ => {}
            }
        }
    }

    // Pruning on non-PV, non-check nodes
    let mut futility_prune = false;
    if !is_pv && !in_check {
        ws.evals += 1;
        let static_eval = evaluate(&ws.acc[ply], us, weights);

        // Reverse Futility Pruning (calibrated to SCALE=400 internal units)
        if depth <= 2 && static_eval - 210 * (depth as i32) >= beta {
            return static_eval;
        }

        // Frontier Futility Pruning flag: at depth 1, if static_eval + margin <= alpha,
        // quiet moves have near-zero chance of raising stand_pat above alpha in quiescence.
        if depth == 1 && static_eval + 360 <= alpha {
            futility_prune = true;
        }

        // Null-Move Pruning
        if allow_null
            && depth >= 3
            && static_eval >= beta
            && ply + 1 < MAX_PLY
            && board.has_non_pawn_material(us)
        {
            ws.acc[ply + 1] = ws.acc[ply];
            let null_board = board.make_null_move();
            let r = 2;
            let score = -negamax(
                ws,
                &null_board,
                weights,
                depth - 1 - r,
                ply + 1,
                -beta,
                -beta + 1,
                false,
            );
            if ws.aborted {
                return 0;
            }
            if score >= beta {
                return beta;
            }
        }
    }

    let count = board.generate_pseudo_moves(&mut ws.move_bufs[ply], false);
    score_moves(ws, board, ply, count, tt_move);

    let orig_alpha = alpha;
    let mut best_score = -INF;
    let mut best_move: Move = 0;
    let mut legal_tried = 0usize;

    for i in 0..count {
        let mv = pick_next_move(ws, ply, i, count);
        let is_noisy = move_is_capture(mv) || move_is_promo(mv);

        // Frontier futility & late-move pruning on quiet moves (only after >=1 legal move tried)
        if legal_tried >= 1 && !is_pv && !in_check && !is_noisy {
            if futility_prune {
                continue;
            }
            if depth == 1 && legal_tried >= 10 {
                continue;
            }
            if depth == 2 && legal_tried >= 16 {
                continue;
            }
        }

        ws.pseudo_tested += 1;
        if (ws.pseudo_tested & 7) == 0 && ws.check_budget() {
            return 0;
        }
        if let Some((next_board, delta)) = board.try_make_move(mv) {
            legal_tried += 1;
            ws.acc_updates += 1;
            if ws.check_budget() {
                return 0;
            }
            let (parent_slice, child_slice) = ws.acc.split_at_mut(ply + 1);
            update_accumulator_fused(&parent_slice[ply], &mut child_slice[0], &delta, weights);

            let mut score;

            if legal_tried == 1 {
                score = -negamax(
                    ws,
                    &next_board,
                    weights,
                    depth - 1,
                    ply + 1,
                    -beta,
                    -alpha,
                    true,
                );
            } else {
                // Late Move Reduction (LMR)
                let reduction = if depth >= 3 && legal_tried >= 4 && !in_check && !is_noisy {
                    1
                } else {
                    0
                };

                score = -negamax(
                    ws,
                    &next_board,
                    weights,
                    depth - 1 - reduction,
                    ply + 1,
                    -alpha - 1,
                    -alpha,
                    true,
                );

                if !ws.aborted && score > alpha && (reduction > 0 || is_pv) {
                    score = -negamax(
                        ws,
                        &next_board,
                        weights,
                        depth - 1,
                        ply + 1,
                        -beta,
                        -alpha,
                        true,
                    );
                }
            }

            if ws.aborted {
                return 0;
            }

            if score > best_score {
                best_score = score;
                best_move = mv;
                if score > alpha {
                    alpha = score;
                    if alpha >= beta {
                        if !is_noisy {
                            if ws.killers[ply][0] != mv {
                                ws.killers[ply][1] = ws.killers[ply][0];
                                ws.killers[ply][0] = mv;
                            }
                            let p = board.mailbox[move_from(mv)] as usize;
                            let bonus = (depth as i16) * (depth as i16);
                            let h = &mut ws.history[p][move_to(mv)];
                            *h = (*h).saturating_add(bonus).min(8_000);
                        }
                        break;
                    }
                }
            }
        }
    }

    if legal_tried == 0 {
        return if in_check {
            -MATE_SCORE + (ply as i32)
        } else {
            0
        };
    }

    // Store in Transposition Table
    let flag = if best_score <= orig_alpha {
        TT_UPPER
    } else if best_score >= beta {
        TT_LOWER
    } else {
        TT_EXACT
    };
    let mut store_score = best_score;
    if store_score > MATE_THRESHOLD {
        store_score += ply as i32;
    } else if store_score < -MATE_THRESHOLD {
        store_score -= ply as i32;
    }
    ws.tt[tt_idx] = TtEntry {
        key16,
        best_move,
        score: store_score.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        depth,
        flag,
    };

    best_score
}

/// Run CU-budgeted Iterative-Deepening search from the root position.
pub fn search_best_move(
    ws: &mut SearchWorkspace,
    root_board: &BoardState,
    root_acc: &Accumulator,
    weights: &NnueWeightsAccount,
    hash_history: &[u64; 32],
    history_len: usize,
    max_cu_budget: u64,
    max_depth: u8,
) -> SearchResult {
    ws.init_for_search(root_acc, hash_history, history_len, max_cu_budget);

    let count = root_board.generate_pseudo_moves(&mut ws.move_bufs[0], false);
    score_moves(ws, root_board, 0, count, 0);

    // Filter root moves to legal moves once so we always have a fallback move even under 0 CU headroom
    let mut legal_moves = [0u16; 256];
    let mut root_scores = [0i32; 256];
    let mut legal_count = 0usize;
    for i in 0..count {
        let mv = pick_next_move(ws, 0, i, count);
        if root_board.try_make_move(mv).is_some() {
            legal_moves[legal_count] = mv;
            root_scores[legal_count] = ws.score_bufs[0][i] as i32;
            legal_count += 1;
        }
    }

    if legal_count == 0 {
        return SearchResult {
            best_move: 0,
            score_cp: 0,
            depth: 0,
            nodes: 0,
            remaining_cus: max_cu_budget,
        };
    }

    let mut best_move = legal_moves[0];
    let mut best_score: i32 = 0;
    let mut reached_depth: u8 = 0;

    if legal_count == 1 {
        // Forced reply: evaluate quickly and save 99% of CUs!
        if let Some((next_b, delta)) = root_board.try_make_move(best_move) {
            let (p, c) = ws.acc.split_at_mut(1);
            update_accumulator_fused(&p[0], &mut c[0], &delta, weights);
            best_score = -evaluate(&ws.acc[1], next_b.side_to_move as usize, weights);
        }
        return SearchResult {
            best_move,
            score_cp: best_score.clamp(-30_000, 30_000) as i16,
            depth: 1,
            nodes: 1,
            remaining_cus: max_cu_budget.saturating_sub(estimated_used_cus(1, 0, 1, 1, 1)),
        };
    }

    let cap_depth = max_depth.min((MAX_PLY - 1) as u8);
    if ws.rep_base_len < ws.rep_stack.len() {
        ws.rep_stack[ws.rep_base_len] = root_board.zobrist;
    }

    for d in 1..=cap_depth {
        // Sort ALL root moves descending by previous iteration's exact scores (best_move guaranteed at 0)
        for i in 0..legal_count {
            if legal_moves[i] == best_move {
                root_scores[i] = INF + 10_000;
            }
        }
        for i in 0..legal_count {
            let mut best_j = i;
            for j in (i + 1)..legal_count {
                if root_scores[j] > root_scores[best_j] {
                    best_j = j;
                }
            }
            if best_j != i {
                legal_moves.swap(i, best_j);
                root_scores.swap(i, best_j);
            }
        }

        let mut alpha = -INF;
        let beta = INF;
        let mut iter_best_move = legal_moves[0];
        let mut iter_best_score = -INF;
        let mut finished_move_zero = false;

        for i in 0..legal_count {
            let mv = legal_moves[i];
            let (next_board, delta) = match root_board.try_make_move(mv) {
                Some(res) => res,
                None => continue,
            };

            ws.acc_updates += 1;
            if ws.check_budget() {
                break;
            }
            let (parent_slice, child_slice) = ws.acc.split_at_mut(1);
            update_accumulator_fused(&parent_slice[0], &mut child_slice[0], &delta, weights);

            let score = if i == 0 {
                -negamax(
                    ws,
                    &next_board,
                    weights,
                    (d as i8) - 1,
                    1,
                    -beta,
                    -alpha,
                    true,
                )
            } else {
                let mut s = -negamax(
                    ws,
                    &next_board,
                    weights,
                    (d as i8) - 1,
                    1,
                    -alpha - 1,
                    -alpha,
                    true,
                );
                if !ws.aborted && s > alpha {
                    s = -negamax(
                        ws,
                        &next_board,
                        weights,
                        (d as i8) - 1,
                        1,
                        -beta,
                        -alpha,
                        true,
                    );
                }
                s
            };

            if ws.aborted {
                break;
            }

            if i == 0 {
                finished_move_zero = true;
            }
            root_scores[i] = score;
            if score > iter_best_score {
                iter_best_score = score;
                iter_best_move = mv;
                if score > alpha {
                    alpha = score;
                }
            }
        }

        if !ws.aborted {
            best_move = iter_best_move;
            best_score = iter_best_score;
            reached_depth = d;
            if best_score > MATE_THRESHOLD || best_score < -MATE_THRESHOLD {
                break; // Forced checkmate already found!
            }
        } else {
            // Once move[0] was re-evaluated at depth `d`, `iter_best_move` fairly compares
            // move[0] against moves[1..k] at the SAME depth `d` (preventing 1-ply horizon blunders!).
            if finished_move_zero {
                best_move = iter_best_move;
                best_score = iter_best_score;
                reached_depth = d;
            }
            break;
        }
    }

    SearchResult {
        best_move,
        score_cp: best_score.clamp(-30_000, 30_000) as i16,
        depth: reached_depth,
        nodes: ws.nodes,
        remaining_cus: max_cu_budget.saturating_sub(estimated_used_cus(
            ws.nodes,
            ws.q_fast_leaves,
            ws.pseudo_tested,
            ws.acc_updates,
            ws.evals,
        )),
    }
}
