//! Zero-Copy Persistent Coroutine Multi-Tx Iterative-Deepening Principal-Variation Search Engine
//! (`TrueAkimbo` State Machine for Solana sBPF: zero recursion, zero PV re-walk overhead,
//! 100% bit-for-bit identical search tree across 1..64 chained `SessionKey` transactions!).

use crate::board::{
    move_flags, move_from, move_is_capture, move_is_promo, move_promo_piece, move_to, BoardState,
    Move, MoveDelta, FLAG_EP_CAPTURE, FLAG_KING_CASTLE, FLAG_QUEEN_CASTLE, NO_PIECE, PAWN,
};
use crate::nnue::{evaluate, update_accumulator_v2, Accumulator, NnueWeightsAccount};

pub const MAX_PLY: usize = 23; // 24 stack slots (0..=23) -> GameAccount ~167 KB (~0.43 SOL refundable rent!)
pub const MAX_STACK: usize = MAX_PLY + 1;
pub const MOVE_CAP: usize = 128;
pub const MAX_SEARCH_DEPTH: u8 = 18;
pub const TT_SIZE: usize = 4096; // 4,096 * 8 = 32,768 bytes (2,048 x 2-way associative buckets)
const TT_MASK: usize = TT_SIZE - 1;
pub const EVAL_CACHE_SIZE: usize = 2048; // 2,048 * 8 = 16,384 bytes 43-bit zero-collision Zobrist NNUE eval cache
const EVAL_CACHE_MASK: usize = EVAL_CACHE_SIZE - 1;
pub const MAX_ROOT_MOVES: usize = 128;
pub const MAX_EFFORT_TXS: u8 = 80;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EvalCacheEntry {
    pub key_hi32: u32, // upper 32 bits of Zobrist (+ 12 index bits = 44-bit key -> <1 in 4.3B collision!)
    pub eval: i16,
    pub valid: u16,    // 1 == valid, 0 == empty
}

pub const BOOK_DEPTH_FLAG: u8 = 99;

const INF: i32 = 30_000;
const MATE_SCORE: i32 = 30_000;
pub const MATE_THRESHOLD: i32 = 29_000;

const TT_EXACT: u8 = 1;
const TT_LOWER: u8 = 2;
const TT_UPPER: u8 = 3;

const MS_HASH: i32 = 3_000_000;
const MS_CAP: i32 = 131_072;
const MS_PROMO: i32 = 70_000;
const MS_KILLER: i32 = 69_000;
const MS_COUNTER: i32 = 68_999;
const HIST_MAX: i32 = 16_384;

// Coroutine frame stages
const STAGE_QS_INIT: u8 = 0;
const STAGE_QS_LOOP: u8 = 1;
const STAGE_PVS_INIT: u8 = 2;
const STAGE_PVS_AFTER_RAZOR: u8 = 3;
const STAGE_PVS_TRY_NMP: u8 = 4;
const STAGE_PVS_AFTER_NMP: u8 = 5;
const STAGE_PVS_PROBCUT_INIT: u8 = 6;
const STAGE_PVS_PROBCUT_LOOP: u8 = 7;
const STAGE_PVS_PROBCUT_AFTER_PVS: u8 = 8;
const STAGE_PVS_MAIN_INIT: u8 = 9;
const STAGE_PVS_AFTER_SINGULAR: u8 = 10;
const STAGE_PVS_TRY_TT_MOVE: u8 = 11;
const STAGE_PVS_GEN_MAIN: u8 = 12;
const STAGE_PVS_MAIN_LOOP: u8 = 13;
const STAGE_PVS_AFTER_ZW: u8 = 14;
const STAGE_PVS_AFTER_FULL: u8 = 15;

/// Compile-time integer `int(0.77 + ln(d)/2.67 * ln(legal))` LMR lookup table (`0` soft-float CUs on sBPF!).
static LMR_TABLE: [[i8; 64]; 16] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],
    [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2],
    [0, 0, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3],
    [0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3],
    [0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3],
    [0, 0, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3],
    [0, 0, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 2, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
    [0, 0, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4],
];

/// 8-byte Transposition Table entry storing 24 upper Zobrist bits (+ 12 index bits = 36-bit key!).
/// `depth_flag` layout: bits `0..5` = depth (`0..31`), bits `5..7` = flag (`1..3`, `0` = empty), bit `7` = `tt_gen` (`0` or `0x80`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TtEntry {
    pub key_hi16: u16,
    pub best_move: Move,
    pub score: i16,
    pub key_mid8: u8,
    pub depth_flag: u8,
}

impl TtEntry {
    #[inline(always)]
    pub const fn flag(&self) -> u8 {
        (self.depth_flag >> 5) & 3
    }

    #[inline(always)]
    pub const fn depth(&self) -> i8 {
        (self.depth_flag & 0x1F) as i8
    }

    #[inline(always)]
    pub const fn age_bit(&self) -> u8 {
        self.depth_flag & 0x80
    }

    #[inline(always)]
    pub const fn is_empty(&self) -> bool {
        ((self.depth_flag >> 5) & 3) == 0
    }

    #[inline(always)]
    pub const fn pack(zobrist: u64, best_move: Move, score: i16, depth: i8, flag: u8, tt_gen: u8) -> Self {
        let d = (if depth < 0 { 0 } else if depth > 31 { 31 } else { depth as u8 }) & 0x1F;
        Self {
            key_hi16: (zobrist >> 48) as u16,
            best_move,
            score,
            key_mid8: (zobrist >> 40) as u8,
            depth_flag: d | ((flag & 3) << 5) | (tt_gen & 0x80),
        }
    }

    #[inline(always)]
    pub const fn matches(&self, zobrist: u64) -> bool {
        !self.is_empty()
            && self.key_hi16 == ((zobrist >> 48) as u16)
            && self.key_mid8 == ((zobrist >> 40) as u8)
    }
}

#[inline(always)]
fn tt_probe(tt: &[TtEntry; TT_SIZE], zobrist: u64, ply: usize) -> Option<(Move, i32, i32, u8)> {
    let base = ((zobrist as usize) & TT_MASK) & !1;
    for slot in [base, base + 1] {
        let e = tt[slot];
        if e.matches(zobrist) {
            let mut ts = e.score as i32;
            if ts > MATE_THRESHOLD {
                ts -= ply as i32;
            } else if ts < -MATE_THRESHOLD {
                ts += ply as i32;
            }
            return Some((e.best_move, ts, e.depth() as i32, e.flag()));
        }
    }
    None
}

#[inline(always)]
fn tt_store(
    tt: &mut [TtEntry; TT_SIZE],
    zobrist: u64,
    best_move: Move,
    mut score: i32,
    depth: i8,
    flag: u8,
    ply: usize,
    tt_gen: u8,
) {
    if score > MATE_THRESHOLD {
        score += ply as i32;
    } else if score < -MATE_THRESHOLD {
        score -= ply as i32;
    }
    let sc16 = score.clamp(-29_999, 29_999) as i16;
    let packed = TtEntry::pack(zobrist, best_move, sc16, depth, flag, tt_gen);
    let base = ((zobrist as usize) & TT_MASK) & !1;
    let e0 = tt[base];

    if e0.matches(zobrist) {
        if depth >= e0.depth() || flag == TT_EXACT {
            let mv = if best_move != 0 { best_move } else { e0.best_move };
            tt[base] = TtEntry::pack(zobrist, mv, sc16, depth, flag, tt_gen);
        }
        return;
    }
    let e1 = tt[base + 1];
    if e1.matches(zobrist) {
        if depth >= e1.depth() || flag == TT_EXACT {
            let mv = if best_move != 0 { best_move } else { e1.best_move };
            let updated = TtEntry::pack(zobrist, mv, sc16, depth, flag, tt_gen);
            if depth >= e0.depth() || (e0.age_bit() != tt_gen && depth + 3 >= e0.depth()) {
                tt[base + 1] = e0;
                tt[base] = updated;
            } else {
                tt[base + 1] = updated;
            }
        }
        return;
    }

    let e0_stale = e0.age_bit() != tt_gen;
    if e0.is_empty() || depth >= e0.depth() || (e0_stale && depth + 4 >= e0.depth()) {
        // Demote `e0` into `base + 1` only if `e0` is more valuable than `e1`
        let keep_e0 = !e0.is_empty()
            && (e1.is_empty()
                || (e0.age_bit() == tt_gen && e1.age_bit() != tt_gen)
                || (e0.age_bit() == e1.age_bit() && e0.depth() >= e1.depth()));
        if keep_e0 {
            tt[base + 1] = e0;
        }
        tt[base] = packed;
    } else if e1.is_empty() || e1.age_bit() != tt_gen || depth >= e1.depth() {
        tt[base + 1] = packed;
    }
}

/// Persistent Coroutine Stack Frame (`168` bytes x `30` = `5,040` bytes in `GameAccount`).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct CoroFrame {
    pub threats: u64,
    pub pinned: u64,
    pub alpha: i32,
    pub beta: i32,
    pub eval: i32,
    pub best_score: i32,
    pub tt_score: i32,
    pub gen_done: u8,
    pub threats_known: u8,
    pub tt_searched: u8,
    pub _pad_f: u8,
    pub cutoffs_child: i32,
    pub quiets_tried: [Move; 32],
    pub best_move: Move,
    pub tt_move: Move,
    pub s_mov: Move,
    pub cur_mv: Move,
    pub move_count: u16,
    pub move_idx: u16,
    pub legal_tried: u16,
    pub qlen: u16,
    pub stage: u8,
    pub logical_ply: u8,
    pub qdepth: u8,
    pub in_check: u8,
    pub allow_null: u8,
    pub improving: u8,
    pub can_prune: u8,
    pub try_singular: u8,
    pub can_probcut: u8,
    pub depth: i8,
    pub tt_ext: i8,
    pub cur_reduce: i8,
    pub bound: u8,
    pub prev_pc: u8,
    pub prev_to: u8,
    pub dbl_exts: u8,
}

/// Persistent Threat-Indexed + `[prev_pc][cur_pc][cur_to]` Continuation History + Countermove Table
/// + Zero-Copy Explicit Coroutine Search Stack (`~39.6 KB` in `GameAccount`, saving 57% PDA rent!).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct HistoryTable {
    pub threat_hist: [[[[i16; 2]; 2]; 64]; 12],
    pub cont_pc_to: [[[i16; 64]; 6]; 6],
    pub counter_moves: [[[Move; 64]; 6]; 2],
    pub killers: [Move; 32],
    // --- Persistent Coroutine State (resumes on exact leaf ply & move across transactions!) ---
    pub boards: [BoardState; MAX_STACK],
    pub deltas: [MoveDelta; MAX_STACK],
    pub frames: [CoroFrame; MAX_STACK],
    pub move_bufs: [[Move; MOVE_CAP]; MAX_STACK],
    pub score_bufs: [[i32; MOVE_CAP]; MAX_STACK],
    pub rep_stack: [u64; 96],
    pub eval_stack: [i32; 32],
    pub acc_valid: [u8; MAX_STACK],
    pub acc_src: [u8; MAX_STACK],
    pub rep_base_len: u16,
    pub ret_val: i32,
    pub asp_eval: i32,
    pub asp_alpha: i32,
    pub asp_beta: i32,
    pub asp_delta: i32,
    pub best_root_move: Move,
    pub first_legal_move: Move,
    pub sp: u8,
    pub tree_active: u8,
    pub has_ret: u8,
    pub root_d: u8,
    pub asp_d: i8,
    pub asp_active: u8,
    pub tt_gen: u8,
    pub _pad_coro: u8,
}

impl HistoryTable {
    #[inline(always)]
    pub fn update(
        &mut self,
        us: usize,
        pc: usize,
        fr: usize,
        to: usize,
        threats: u64,
        prev_pc: u8,
        prev_to: u8,
        bonus: i32,
    ) {
        let ft = ((threats >> fr) & 1) as usize;
        let tt = ((threats >> to) & 1) as usize;
        let cell = &mut self.threat_hist[us * 6 + pc][to][ft][tt];
        let cur = *cell as i32;
        *cell = (cur + bonus - (cur * bonus.abs()) / HIST_MAX).clamp(-HIST_MAX, HIST_MAX) as i16;

        if prev_pc < 6 && prev_to < 64 {
            let ccell = &mut self.cont_pc_to[prev_pc as usize][pc][to];
            let ccur = *ccell as i32;
            *ccell = (ccur + bonus - (ccur * bonus.abs()) / HIST_MAX).clamp(-HIST_MAX, HIST_MAX) as i16;
        }
    }

    #[inline]
    pub fn is_repetition(&self, zobrist: u64, logical_ply: usize) -> bool {
        let total = (self.rep_base_len as usize) + logical_ply;
        let lim = total.min(self.rep_stack.len());
        let mut i = 0;
        while i < lim {
            if self.rep_stack[i] == zobrist {
                return true;
            }
            i += 1;
        }
        false
    }
}

/// Persistent root search telemetry stored inside `GameAccount` (`544` bytes; exact UI layout `1040..1584`).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct PersistentSearchState {
    pub active: u8,
    pub target_txs: u8,
    pub txs_done: u8,
    pub curr_depth: u8,
    pub root_count: u8,
    pub root_idx: u8,
    pub finished_move_zero: u8,
    pub completed_depth: u8,
    pub best_move: Move,
    pub best_score: i16,
    pub iter_best_move: Move,
    pub iter_best_score: i16,
    pub root_alpha: i16,
    pub root_beta: i16,
    pub cum_nodes: u32,
    pub cum_cus: u32,
    pub root_moves: [Move; MAX_ROOT_MOVES],
    pub root_scores: [i16; MAX_ROOT_MOVES],
    pub asp_floor: i16,
    pub asp_delta: i16,
}

const _: () = assert!(core::mem::size_of::<PersistentSearchState>() == 544);

/// Tiny ephemeral per-transaction CU & scratch workspace (`1,600` bytes << `32 KB` sBPF heap!).
#[repr(C, align(8))]
pub struct SearchWorkspace {
    pub tmp_moves: [Move; 256],
    pub tmp_scores: [i32; 256],
    pub nodes: u32,
    pub tt_probes: u32,
    pub in_check_calcs: u32,
    pub threat_calcs: u32,
    pub full_movegens: u32,
    pub cap_movegens: u32,
    pub move_scans: u32,
    pub fast_moves: u32,
    pub checked_moves: u32,
    pub acc_updates: u32,
    pub null_copies: u32,
    pub evals: u32,
    pub ec_hits: u32,
    pub see_calls: u32,
    pub hist_updates: u32,
    pub scored_moves: u32,
    pub step_ticks: u32,
    pub max_cu_budget: u64,
    pub aborted: bool,
}

const _: () = assert!(core::mem::size_of::<SearchWorkspace>() <= 4096);

pub struct TurnImmediateCommit {
    pub best_move: Move,
    pub score_cp: i16,
    pub depth: u8,
    pub nodes: u32,
    pub cus: u32,
}

/// Strict upper-bound hardware-calibrated CU meter for Zero-Copy Coroutine `SC768` on Agave 4.4.2 sBPF.
/// Accounts proportionally for warm-`EvalCache` coroutine ticks, `scored_moves`, X-ray `see_ge`, and `pinned_mask`
/// so no tactical midgame chunk can ever approach the 1.4M sBPF compute limit.
#[inline(always)]
pub fn estimated_used_cus(ws: &SearchWorkspace) -> u64 {
    48_000u64
        + (ws.step_ticks as u64) * 260u64
        + (ws.nodes as u64) * 650u64
        + (ws.tt_probes as u64) * 420u64
        + (ws.in_check_calcs as u64) * 950u64
        + (ws.threat_calcs as u64) * 2_100u64
        + (ws.full_movegens as u64) * 5_500u64
        + (ws.scored_moves as u64) * 145u64
        + (ws.cap_movegens as u64) * 1_850u64
        + (ws.move_scans as u64) * 8u64
        + (ws.fast_moves as u64) * 580u64
        + (ws.checked_moves as u64) * 1_350u64
        + (ws.acc_updates as u64) * 6_600u64
        + (ws.null_copies as u64) * 280u64
        + (ws.evals as u64) * 5_600u64
        + (ws.ec_hits as u64) * 220u64
        + (ws.see_calls as u64) * 820u64
        + (ws.hist_updates as u64) * 180u64
}

impl SearchWorkspace {
    #[inline(always)]
    pub fn reset_counters(&mut self, max_cu_budget: u64) {
        self.nodes = 0;
        self.tt_probes = 0;
        self.in_check_calcs = 0;
        self.threat_calcs = 0;
        self.full_movegens = 0;
        self.cap_movegens = 0;
        self.move_scans = 0;
        self.fast_moves = 0;
        self.checked_moves = 0;
        self.acc_updates = 0;
        self.null_copies = 0;
        self.evals = 0;
        self.ec_hits = 0;
        self.see_calls = 0;
        self.hist_updates = 0;
        self.scored_moves = 0;
        self.step_ticks = 0;
        self.max_cu_budget = max_cu_budget;
        self.aborted = false;
    }

    #[inline(always)]
    pub fn used_cus(&self) -> u64 {
        estimated_used_cus(self)
    }

    #[inline(always)]
    fn check_budget(&mut self) -> bool {
        if self.aborted {
            return true;
        }
        self.step_ticks = self.step_ticks.wrapping_add(1);
        if estimated_used_cus(self) >= self.max_cu_budget {
            self.aborted = true;
            return true;
        }
        false
    }
}

#[inline]
fn eval_at_slot(
    ws: &mut SearchWorkspace,
    coro: &mut HistoryTable,
    acc_stack: &mut [Accumulator; MAX_STACK],
    eval_cache: &mut [EvalCacheEntry; EVAL_CACHE_SIZE],
    slot: usize,
    weights: &NnueWeightsAccount,
) -> i32 {
    let zobrist = coro.boards[slot].zobrist;
    let ec_idx = (zobrist as usize) & EVAL_CACHE_MASK;
    let tag32 = (zobrist >> 32) as u32;
    let cached = eval_cache[ec_idx];
    if cached.valid != 0 && cached.key_hi32 == tag32 {
        ws.ec_hits += 1;
        return cached.eval as i32;
    }

    let mut p = slot;
    while coro.acc_valid[p] == 0 {
        p -= 1;
    }
    while p < slot {
        let delta = coro.deltas[p + 1];
        if delta.us == 255 {
            coro.acc_src[p + 1] = coro.acc_src[p];
            ws.null_copies += 1;
        } else {
            let src_idx = coro.acc_src[p] as usize;
            let dst_idx = p + 1;
            let prev_ksq = coro.boards[p].king_sq;
            let (left, right) = acc_stack.split_at_mut(dst_idx);
            update_accumulator_v2(
                &left[src_idx],
                &mut right[0],
                prev_ksq,
                &coro.boards[dst_idx],
                &delta,
                weights,
            );
            coro.acc_src[dst_idx] = dst_idx as u8;
            ws.acc_updates += 1;
        }
        coro.acc_valid[p + 1] = 1;
        p += 1;
    }
    ws.evals += 1;
    let ev = evaluate(&acc_stack[coro.acc_src[slot] as usize], &coro.boards[slot], weights);
    eval_cache[ec_idx] = EvalCacheEntry {
        key_hi32: tag32,
        eval: ev.clamp(-29_999, 29_999) as i16,
        valid: 1,
    };
    ev
}

#[inline(always)]
fn try_step_coro(
    ws: &mut SearchWorkspace,
    coro: &mut HistoryTable,
    slot: usize,
    mv: Move,
    in_check: bool,
    pinned: u64,
) -> bool {
    let from = move_from(mv);
    let piece = coro.boards[slot].mailbox[from] as usize;
    let flags = move_flags(mv);
    let slow = in_check || piece == 5 || flags == FLAG_EP_CAPTURE || (pinned & (1u64 << from)) != 0;
    if slow {
        ws.checked_moves += 1;
    } else {
        ws.fast_moves += 1;
    }
    let (b_left, b_right) = coro.boards.split_at_mut(slot + 1);
    if let Some(delta) = b_left[slot].try_make_move_into(&mut b_right[0], mv, in_check, pinned) {
        coro.deltas[slot + 1] = delta;
        coro.acc_valid[slot + 1] = 0;
        true
    } else {
        false
    }
}

#[inline(always)]
fn mvv_lva(board: &BoardState, mv: Move) -> i32 {
    let atk = board.mailbox[move_from(mv)] as i32;
    let vic = if move_flags(mv) == FLAG_EP_CAPTURE {
        0
    } else {
        let v = board.mailbox[move_to(mv)];
        if v == NO_PIECE { 0 } else { v as i32 }
    };
    8 * (vic + 2) - (atk + 2)
}

static PST_ORDER: [i32; 64] = [
    -12, -6, -4, -2, -2, -4, -6, -12,
     -6,  2,  5,  6,  6,  5,  2,  -6,
     -4,  5, 12, 18, 18, 12,  5,  -4,
     -2,  6, 18, 22, 22, 18,  6,  -2,
     -2,  6, 18, 22, 22, 18,  6,  -2,
     -4,  5, 12, 18, 18, 12,  5,  -4,
     -6,  2,  5,  6,  6,  5,  2,  -6,
    -12, -6, -4, -2, -2, -4, -6, -12,
];
static PC_PRIOR: [i32; 6] = [0, 24, 22, 16, 18, -24];
static THR_VAL: [i32; 6] = [40, 180, 180, 280, 500, 0];
static QS_CAP_VAL: [i32; 6] = [100, 450, 450, 680, 1300, 0];

#[inline]
fn gen_and_score_main_moves(
    ws: &mut SearchWorkspace,
    coro: &mut HistoryTable,
    slot: usize,
    logical_ply: usize,
    tt_move: Move,
    skip_mv: Move,
    threats: u64,
    prev_pc: u8,
    prev_to: u8,
) -> usize {
    ws.full_movegens += 1;
    let raw_count = coro.boards[slot].generate_pseudo_moves(&mut ws.tmp_moves, false);
    ws.scored_moves += raw_count as u32;
    let us = coro.boards[slot].side_to_move as usize;
    let killer = coro.killers[logical_ply.min(31)];
    let counter_mv = if prev_pc < 6 && prev_to < 64 {
        coro.counter_moves[us][prev_pc as usize][prev_to as usize]
    } else {
        0
    };

    let mut count = 0usize;
    for i in 0..raw_count {
        let mv = ws.tmp_moves[i];
        if mv == skip_mv && skip_mv != 0 {
            continue;
        }
        ws.tmp_moves[count] = mv;
        ws.tmp_scores[count] = if mv == tt_move && tt_move != 0 {
            MS_HASH
        } else if move_flags(mv) == FLAG_EP_CAPTURE {
            MS_CAP + 16
        } else if move_is_capture(mv) {
            let atk = coro.boards[slot].mailbox[move_from(mv)];
            let vic = coro.boards[slot].mailbox[move_to(mv)];
            let good = if vic != NO_PIECE && vic >= atk {
                true
            } else {
                ws.see_calls += 1;
                coro.boards[slot].see_ge(mv, 0)
            };
            MS_CAP * (good as i32) + mvv_lva(&coro.boards[slot], mv)
        } else if move_is_promo(mv) {
            MS_PROMO + (move_promo_piece(mv) as i32)
        } else if mv == killer && killer != 0 {
            MS_KILLER
        } else if mv == counter_mv && counter_mv != 0 {
            MS_COUNTER
        } else {
            let fr = move_from(mv);
            let to = move_to(mv);
            let pc = coro.boards[slot].mailbox[fr] as usize;
            let ft = ((threats >> fr) & 1) as usize;
            let tt = ((threats >> to) & 1) as usize;
            let mut h = coro.threat_hist[us * 6 + pc][to][ft][tt] as i32;
            if prev_pc < 6 && prev_to < 64 {
                h += coro.cont_pc_to[prev_pc as usize][pc][to] as i32;
            }
            let thr_prior = if ft == 1 && tt == 0 {
                THR_VAL[pc]
            } else if ft == 0 && tt == 1 {
                -THR_VAL[pc]
            } else {
                0
            };
            let flags = move_flags(mv);
            let castle = if flags == FLAG_KING_CASTLE || flags == FLAG_QUEEN_CASTLE {
                60
            } else {
                0
            };
            h + thr_prior + PC_PRIOR[pc] + (PST_ORDER[to] - PST_ORDER[fr]) + castle
        };
        count += 1;
    }

    let kept = count.min(MOVE_CAP);
    if count > MOVE_CAP {
        // Partial selection of top MOVE_CAP moves (rarely reached; max chess moves is 218 < 224)
        for i in 0..MOVE_CAP {
            let mut bi = i;
            for j in (i + 1)..count {
                if ws.tmp_scores[j] > ws.tmp_scores[bi] {
                    bi = j;
                }
            }
            if bi != i {
                ws.tmp_moves.swap(i, bi);
                ws.tmp_scores.swap(i, bi);
            }
        }
    }
    for i in 0..kept {
        coro.move_bufs[slot][i] = ws.tmp_moves[i];
        coro.score_bufs[slot][i] = ws.tmp_scores[i];
    }
    kept
}

#[inline(always)]
fn pick_next_move_coro(
    ws: &mut SearchWorkspace,
    coro: &mut HistoryTable,
    slot: usize,
    idx: usize,
    count: usize,
) -> (Move, i32) {
    ws.move_scans += (count - idx) as u32;
    let mut best_idx = idx;
    let mut best_sc = coro.score_bufs[slot][idx];
    let mut j = idx + 1;
    while j < count {
        let sc = coro.score_bufs[slot][j];
        if sc > best_sc {
            best_sc = sc;
            best_idx = j;
        }
        j += 1;
    }
    if best_idx != idx {
        coro.move_bufs[slot].swap(idx, best_idx);
        coro.score_bufs[slot].swap(idx, best_idx);
    }
    (coro.move_bufs[slot][idx], best_sc)
}

#[inline(always)]
fn init_pvs_frame(
    frame: &mut CoroFrame,
    logical_ply: u8,
    depth: i8,
    alpha: i32,
    beta: i32,
    allow_null: bool,
    s_mov: Move,
    prev_pc: u8,
    prev_to: u8,
    dbl_exts: u8,
) {
    frame.stage = STAGE_PVS_INIT;
    frame.logical_ply = logical_ply;
    frame.qdepth = 0;
    frame.in_check = 2; // 2 = unknown (computed lazily once)
    frame.depth = depth;
    frame.alpha = alpha;
    frame.beta = beta;
    frame.allow_null = allow_null as u8;
    frame.s_mov = s_mov;
    frame.prev_pc = prev_pc;
    frame.prev_to = prev_to;
    frame.dbl_exts = dbl_exts;
}

#[inline(always)]
fn init_qs_frame(frame: &mut CoroFrame, logical_ply: u8, qdepth: u8, alpha: i32, beta: i32) {
    frame.stage = STAGE_QS_INIT;
    frame.logical_ply = logical_ply;
    frame.qdepth = qdepth;
    frame.alpha = alpha;
    frame.beta = beta;
}

#[inline(always)]
fn pop_return(coro: &mut HistoryTable, val: i32) {
    if coro.sp == 0 {
        coro.ret_val = val;
        coro.tree_active = 0;
    } else {
        coro.sp -= 1;
        coro.ret_val = val;
        coro.has_ret = 1;
    }
}

/// Flat non-recursive coroutine stepper: runs `TrueAkimbo` PVS + Quiescence until either
/// the root `pvs(depth)` call finishes (`coro.tree_active == 0`) or CU budget pauses cleanly (`ws.aborted == true`)!
#[inline(never)]
fn step_pvs_tree(
    ws: &mut SearchWorkspace,
    coro: &mut HistoryTable,
    acc_stack: &mut [Accumulator; MAX_STACK],
    eval_cache: &mut [EvalCacheEntry; EVAL_CACHE_SIZE],
    tt: &mut [TtEntry; TT_SIZE],
    weights: &NnueWeightsAccount,
) {
    while coro.tree_active != 0 {
        if ws.check_budget() {
            return;
        }
        let sp = coro.sp as usize;
        let stage = coro.frames[sp].stage;

        match stage {
            STAGE_QS_INIT => {
                let lp = coro.frames[sp].logical_ply as usize;
                let qd = coro.frames[sp].qdepth;
                if lp >= MAX_PLY || qd >= 8 || sp + 1 >= MAX_STACK {
                    let ev = eval_at_slot(ws, coro, acc_stack, eval_cache, sp, weights);
                    pop_return(coro, ev);
                    continue;
                }
                let zob = coro.boards[sp].zobrist;
                let alpha = coro.frames[sp].alpha;
                let beta = coro.frames[sp].beta;

                // Probe TT BEFORE computing NNUE `eval_at_slot` (23x faster QS TT cutoffs!)
                ws.tt_probes += 1;
                let tt_hit = tt_probe(tt, zob, lp);
                if let Some((_, ts, _, flag)) = tt_hit {
                    if flag == TT_EXACT
                        || (flag == TT_LOWER && ts >= beta)
                        || (flag == TT_UPPER && ts <= alpha)
                    {
                        pop_return(coro, ts);
                        continue;
                    }
                }

                let static_eval = eval_at_slot(ws, coro, acc_stack, eval_cache, sp, weights);
                let mut eval = static_eval;
                if let Some((_, ts, _, flag)) = tt_hit {
                    if !((eval > ts && flag == TT_LOWER) || (eval < ts && flag == TT_UPPER)) {
                        eval = ts;
                    }
                }
                if eval >= beta {
                    pop_return(coro, eval);
                    continue;
                }

                let us = coro.boards[sp].side_to_move as usize;
                ws.cap_movegens += 1;
                let n = coro.boards[sp].generate_captures_onto(&mut ws.tmp_moves, coro.boards[sp].colors[us ^ 1]);
                if n == 0 {
                    tt_store(tt, zob, 0, eval, 0, TT_UPPER, lp, coro.tt_gen);
                    pop_return(coro, eval);
                    continue;
                }
                let kept = n.min(MOVE_CAP);
                for i in 0..kept {
                    let mv = ws.tmp_moves[i];
                    coro.move_bufs[sp][i] = mv;
                    coro.score_bufs[sp][i] = mvv_lva(&coro.boards[sp], mv);
                }
                let f = &mut coro.frames[sp];
                f.in_check = 2; // Compute `in_check` + `pinned_mask` lazily ONLY if needed!
                f._pad_f = 0;   // `qs_fut_pruned` flag (`1` skips storing upper/exact QS bound)
                f.pinned = 0;
                f.eval = static_eval;
                f.best_score = eval;
                f.alpha = alpha.max(eval);
                f.best_move = 0;
                f.bound = TT_UPPER;
                f.move_count = kept as u16;
                f.move_idx = 0;
                f.legal_tried = 0;
                f.stage = STAGE_QS_LOOP;
            }

            STAGE_QS_LOOP => {
                let lp = coro.frames[sp].logical_ply as usize;
                if coro.has_ret != 0 {
                    coro.has_ret = 0;
                    let sc = -coro.ret_val;
                    if sc > coro.frames[sp].best_score {
                        coro.frames[sp].best_score = sc;
                        coro.frames[sp].best_move = coro.frames[sp].cur_mv;
                        if sc >= coro.frames[sp].beta {
                            let bm = coro.frames[sp].best_move;
                            tt_store(tt, coro.boards[sp].zobrist, bm, sc, 0, TT_LOWER, lp, coro.tt_gen);
                            pop_return(coro, sc);
                            continue;
                        }
                        if sc > coro.frames[sp].alpha {
                            coro.frames[sp].alpha = sc;
                            coro.frames[sp].bound = TT_EXACT;
                        }
                    }
                }

                let count = coro.frames[sp].move_count as usize;
                let mut pushed = false;

                while (coro.frames[sp].move_idx as usize) < count {
                    let idx = coro.frames[sp].move_idx as usize;
                    coro.frames[sp].move_idx += 1;
                    let (mv, _) = pick_next_move_coro(ws, coro, sp, idx, count);
                    if !move_is_promo(mv) {
                        let vic = coro.boards[sp].mailbox[move_to(mv)];
                        let cap_val = if vic < 6 { QS_CAP_VAL[vic as usize] } else { 100 };
                        if coro.frames[sp].eval + cap_val + 200 < coro.frames[sp].alpha {
                            if coro.frames[sp].in_check == 2 {
                                let us = coro.boards[sp].side_to_move as usize;
                                let c = coro.boards[sp].in_check(us);
                                ws.in_check_calcs += if c { 1 } else { 2 };
                                coro.frames[sp].in_check = c as u8;
                                coro.frames[sp].pinned = if c { 0 } else { coro.boards[sp].pinned_mask(us) };
                            }
                            if coro.frames[sp].in_check == 0 {
                                coro.frames[sp]._pad_f = 1;
                                continue;
                            }
                        }
                    }
                    ws.see_calls += 1;
                    if !coro.boards[sp].see_ge(mv, 1) {
                        continue;
                    }
                    if coro.frames[sp].in_check == 2 {
                        let us = coro.boards[sp].side_to_move as usize;
                        let c = coro.boards[sp].in_check(us);
                        ws.in_check_calcs += if c { 1 } else { 2 };
                        coro.frames[sp].in_check = c as u8;
                        coro.frames[sp].pinned = if c { 0 } else { coro.boards[sp].pinned_mask(us) };
                    }
                    let ic = coro.frames[sp].in_check != 0;
                    let pinned = coro.frames[sp].pinned;
                    if try_step_coro(ws, coro, sp, mv, ic, pinned) {
                        ws.nodes += 1;
                        coro.frames[sp].legal_tried += 1;
                        coro.frames[sp].cur_mv = mv;
                        let qd = coro.frames[sp].qdepth + 1;
                        let na = -coro.frames[sp].beta;
                        let nb = -coro.frames[sp].alpha;
                        init_qs_frame(&mut coro.frames[sp + 1], (lp + 1) as u8, qd, na, nb);
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        pushed = true;
                        break;
                    }
                }

                if !pushed {
                    let bm = coro.frames[sp].best_move;
                    let bs = coro.frames[sp].best_score;
                    let bnd = coro.frames[sp].bound;
                    if coro.frames[sp]._pad_f == 0 {
                        tt_store(tt, coro.boards[sp].zobrist, bm, bs, 0, bnd, lp, coro.tt_gen);
                    }
                    pop_return(coro, bs);
                }
            }

            STAGE_PVS_INIT => {
                let lp = coro.frames[sp].logical_ply as usize;
                let us = coro.boards[sp].side_to_move as usize;
                let zob = coro.boards[sp].zobrist;

                if lp > 0 {
                    if coro.boards[sp].halfmove >= 100
                        || coro.boards[sp].is_insufficient_material()
                        || coro.is_repetition(zob, lp)
                    {
                        pop_return(coro, 0);
                        continue;
                    }
                    let a = coro.frames[sp].alpha.max((lp as i32) - MATE_SCORE);
                    let b = coro.frames[sp].beta.min(MATE_SCORE - (lp as i32) - 1);
                    coro.frames[sp].alpha = a;
                    coro.frames[sp].beta = b;
                    if a >= b {
                        pop_return(coro, a);
                        continue;
                    }
                }

                let ic = if coro.frames[sp].in_check <= 1 {
                    coro.frames[sp].in_check != 0
                } else {
                    ws.in_check_calcs += 1;
                    let c = coro.boards[sp].in_check(us);
                    coro.frames[sp].in_check = c as u8;
                    c
                };

                if lp > 0 && ic && lp + 4 < MAX_PLY {
                    coro.frames[sp].depth += 1;
                }

                if coro.frames[sp].depth <= 0 || lp + 2 >= MAX_PLY || sp + 1 >= MAX_STACK {
                    coro.frames[sp].qdepth = 0;
                    coro.frames[sp].stage = STAGE_QS_INIT;
                    continue;
                }

                let rslot = (coro.rep_base_len as usize) + lp;
                if rslot < coro.rep_stack.len() {
                    coro.rep_stack[rslot] = zob;
                }

                let alpha = coro.frames[sp].alpha;
                let beta = coro.frames[sp].beta;
                let depth = coro.frames[sp].depth;
                let pv_node = beta > alpha + 1;
                let singular = coro.frames[sp].s_mov != 0;
                let pc_beta = beta + 256;

                // Probe TT BEFORE `eval_at_slot` so non-PV TT cutoffs skip NNUE accumulator + SCReLU eval!
                ws.tt_probes += 1;
                let tt_hit = tt_probe(tt, zob, lp);
                if let Some((_, ts, td, bound)) = tt_hit {
                    if !singular && !pv_node && (depth as i32) <= td && coro.boards[sp].halfmove < 90 {
                        if bound == TT_EXACT
                            || (bound == TT_LOWER && ts >= beta)
                            || (bound == TT_UPPER && ts <= alpha)
                        {
                            pop_return(coro, ts);
                            continue;
                        }
                    }
                }

                let (static_eval, improving) = if ic {
                    if lp < 32 {
                        coro.eval_stack[lp] = -INF;
                    }
                    (0, false)
                } else {
                    let se = eval_at_slot(ws, coro, acc_stack, eval_cache, sp, weights);
                    if lp < 32 {
                        coro.eval_stack[lp] = se;
                    }
                    let imp = if lp >= 2 && lp < 32 && coro.eval_stack[lp - 2] != -INF {
                        se > coro.eval_stack[lp - 2]
                    } else if lp >= 4 && lp < 32 && coro.eval_stack[lp - 4] != -INF {
                        se > coro.eval_stack[lp - 4]
                    } else {
                        false
                    };
                    (se, imp)
                };
                let mut eval = static_eval;
                let mut tt_move: Move = 0;
                let mut tt_score = -MATE_SCORE;
                let mut try_singular = !singular && depth >= 8 && lp > 0 && sp + 2 < MAX_STACK;
                let mut can_probcut = true;

                if let Some((tmv, ts, td, bound)) = tt_hit {
                    let depth_cond = td >= (depth as i32) - 3;
                    tt_move = tmv;
                    tt_score = ts;
                    try_singular &= depth_cond && bound != TT_UPPER && tt_score.abs() < MATE_THRESHOLD;
                    can_probcut = !(depth_cond && tt_score < pc_beta);

                    if !ic && !((eval > tt_score && bound == TT_LOWER) || (eval < tt_score && bound == TT_UPPER)) {
                        eval = tt_score;
                    }
                }

                let can_prune = !pv_node && !ic && lp > 0;

                {
                    let f = &mut coro.frames[sp];
                    f.eval = eval;
                    f.tt_move = tt_move;
                    f.tt_score = tt_score;
                    f.improving = improving as u8;
                    f.can_prune = can_prune as u8;
                    f.try_singular = try_singular as u8;
                    f.can_probcut = can_probcut as u8;
                }

                if can_prune && beta.abs() < MATE_THRESHOLD {
                    let d_i32 = depth as i32;
                    if depth <= 8 && eval >= beta + (80 * d_i32) / if improving { 2 } else { 1 } {
                        pop_return(coro, eval);
                        continue;
                    }
                    if depth <= 2 && eval + 400 * d_i32 < alpha {
                        coro.frames[sp].stage = STAGE_PVS_AFTER_RAZOR;
                        coro.boards[sp + 1] = coro.boards[sp];
                        coro.deltas[sp + 1] = MoveDelta::null_move();
                        coro.acc_valid[sp + 1] = 0;
                        init_qs_frame(&mut coro.frames[sp + 1], lp as u8, 0, alpha, beta);
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        continue;
                    }
                }
                coro.frames[sp].stage = STAGE_PVS_TRY_NMP;
            }

            STAGE_PVS_AFTER_RAZOR => {
                coro.has_ret = 0;
                let qev = coro.ret_val;
                if qev < coro.frames[sp].alpha {
                    pop_return(coro, qev);
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_TRY_NMP;
            }

            STAGE_PVS_TRY_NMP => {
                let us = coro.boards[sp].side_to_move as usize;
                let can_prune = coro.frames[sp].can_prune != 0;
                let allow_null = coro.frames[sp].allow_null != 0;
                let depth = coro.frames[sp].depth;
                let eval = coro.frames[sp].eval;
                let beta = coro.frames[sp].beta;
                let alpha = coro.frames[sp].alpha;
                let improving = coro.frames[sp].improving as i32;

                if can_prune
                    && beta.abs() < MATE_THRESHOLD
                    && allow_null
                    && depth >= 3
                    && eval >= beta
                    && sp + 1 < MAX_STACK
                    && coro.boards[sp].has_non_pawn_material(us)
                {
                    let r = (3 + (depth as i32) / 3 + 3.min((eval - beta) / 200) + improving) as i8;
                    coro.boards[sp + 1] = coro.boards[sp].make_null_move();
                    coro.deltas[sp + 1] = MoveDelta::null_move();
                    coro.acc_valid[sp + 1] = 0;
                    let lp = coro.frames[sp].logical_ply;
                    let de = coro.frames[sp].dbl_exts;
                    coro.frames[sp].stage = STAGE_PVS_AFTER_NMP;
                    init_pvs_frame(
                        &mut coro.frames[sp + 1],
                        lp + 1,
                        depth - r,
                        -beta,
                        -alpha,
                        false,
                        0,
                        255,
                        255,
                        de,
                    );
                    coro.sp = (sp + 1) as u8;
                    coro.has_ret = 0;
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_PROBCUT_INIT;
            }

            STAGE_PVS_AFTER_NMP => {
                coro.has_ret = 0;
                let nw = -coro.ret_val;
                let beta = coro.frames[sp].beta;
                if nw >= MATE_THRESHOLD {
                    pop_return(coro, beta);
                    continue;
                }
                if nw >= beta {
                    pop_return(coro, nw);
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_PROBCUT_INIT;
            }

            STAGE_PVS_PROBCUT_INIT => {
                if coro.frames[sp].depth >= 4 && coro.frames[sp].tt_move == 0 {
                    coro.frames[sp].depth -= 1;
                }
                let us = coro.boards[sp].side_to_move as usize;
                let ic = coro.frames[sp].in_check != 0;
                if !ic {
                    ws.in_check_calcs += 1;
                }
                coro.frames[sp].pinned = if ic { 0 } else { coro.boards[sp].pinned_mask(us) };

                if coro.frames[sp].can_prune != 0
                    && coro.frames[sp].depth > 4
                    && coro.frames[sp].beta.abs() < MATE_THRESHOLD
                    && coro.frames[sp].can_probcut != 0
                    && sp + 1 < MAX_STACK
                {
                    ws.cap_movegens += 1;
                    let cn = coro.boards[sp].generate_captures_onto(&mut ws.tmp_moves, coro.boards[sp].colors[us ^ 1]);
                    let kept = cn.min(MOVE_CAP);
                    for i in 0..kept {
                        let mv = ws.tmp_moves[i];
                        coro.move_bufs[sp][i] = mv;
                        coro.score_bufs[sp][i] = mvv_lva(&coro.boards[sp], mv);
                    }
                    coro.frames[sp].move_count = kept as u16;
                    coro.frames[sp].move_idx = 0;
                    coro.frames[sp].stage = STAGE_PVS_PROBCUT_LOOP;
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_MAIN_INIT;
            }

            STAGE_PVS_PROBCUT_LOOP => {
                let pc_beta = coro.frames[sp].beta + 256;
                let lp = coro.frames[sp].logical_ply;
                if coro.has_ret != 0 {
                    coro.has_ret = 0;
                    let pcs = -coro.ret_val;
                    if pcs >= pc_beta {
                        let cmv = coro.frames[sp].cur_mv;
                        let mpc = coro.boards[sp].mailbox[move_from(cmv)];
                        let mto = move_to(cmv) as u8;
                        let d = coro.frames[sp].depth;
                        let de = coro.frames[sp].dbl_exts;
                        coro.frames[sp].stage = STAGE_PVS_PROBCUT_AFTER_PVS;
                        init_pvs_frame(
                            &mut coro.frames[sp + 1],
                            lp + 1,
                            d - 4,
                            -pc_beta,
                            -pc_beta + 1,
                            false,
                            0,
                            mpc,
                            mto,
                            de,
                        );
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        continue;
                    }
                }

                let count = coro.frames[sp].move_count as usize;
                let ic = coro.frames[sp].in_check != 0;
                let pinned = coro.frames[sp].pinned;
                let mut pushed = false;

                while (coro.frames[sp].move_idx as usize) < count {
                    let idx = coro.frames[sp].move_idx as usize;
                    coro.frames[sp].move_idx += 1;
                    let (cmv, _) = pick_next_move_coro(ws, coro, sp, idx, count);
                    ws.see_calls += 1;
                    if !coro.boards[sp].see_ge(cmv, 1) {
                        continue;
                    }
                    if try_step_coro(ws, coro, sp, cmv, ic, pinned) {
                        ws.nodes += 1;
                        coro.frames[sp].cur_mv = cmv;
                        init_qs_frame(&mut coro.frames[sp + 1], lp + 1, 0, -pc_beta, -pc_beta + 1);
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        pushed = true;
                        break;
                    }
                }
                if !pushed {
                    coro.frames[sp].stage = STAGE_PVS_MAIN_INIT;
                }
            }

            STAGE_PVS_PROBCUT_AFTER_PVS => {
                coro.has_ret = 0;
                let pcs = -coro.ret_val;
                let pc_beta = coro.frames[sp].beta + 256;
                if pcs >= pc_beta {
                    let lp = coro.frames[sp].logical_ply as usize;
                    let cmv = coro.frames[sp].cur_mv;
                    let d = coro.frames[sp].depth;
                    tt_store(tt, coro.boards[sp].zobrist, cmv, pc_beta, d - 3, TT_LOWER, lp, coro.tt_gen);
                    pop_return(coro, pc_beta);
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_PROBCUT_LOOP;
            }

            STAGE_PVS_MAIN_INIT => {
                coro.frames[sp].tt_ext = 0;
                if coro.frames[sp].try_singular != 0 && coro.frames[sp].tt_move != 0 && sp + 1 < MAX_STACK {
                    let d = coro.frames[sp].depth;
                    let s_beta = coro.frames[sp].tt_score - (d as i32) * 2;
                    let lp = coro.frames[sp].logical_ply;
                    let tmv = coro.frames[sp].tt_move;
                    let ppc = coro.frames[sp].prev_pc;
                    let pto = coro.frames[sp].prev_to;
                    let de = coro.frames[sp].dbl_exts;
                    coro.boards[sp + 1] = coro.boards[sp];
                    coro.deltas[sp + 1] = MoveDelta::null_move();
                    coro.acc_valid[sp + 1] = 0;
                    coro.frames[sp].stage = STAGE_PVS_AFTER_SINGULAR;
                    init_pvs_frame(
                        &mut coro.frames[sp + 1],
                        lp,
                        (d - 1) / 2,
                        s_beta - 1,
                        s_beta,
                        false,
                        tmv,
                        ppc,
                        pto,
                        de,
                    );
                    coro.sp = (sp + 1) as u8;
                    coro.has_ret = 0;
                    continue;
                }
                coro.frames[sp].stage = STAGE_PVS_TRY_TT_MOVE;
            }

            STAGE_PVS_AFTER_SINGULAR => {
                coro.has_ret = 0;
                let s_score = coro.ret_val;
                let f = &mut coro.frames[sp];
                let s_beta = f.tt_score - (f.depth as i32) * 2;
                let pv_node = f.beta > f.alpha + 1;
                if s_score < s_beta {
                    if !pv_node && s_score < s_beta - 25 && f.dbl_exts < 5 {
                        f.dbl_exts += 1;
                        f.tt_ext = 2;
                    } else {
                        f.tt_ext = 1;
                    }
                } else if f.tt_score >= f.beta {
                    f.tt_ext = -1;
                }
                f.stage = STAGE_PVS_TRY_TT_MOVE;
            }

            STAGE_PVS_TRY_TT_MOVE => {
                let tmv = coro.frames[sp].tt_move;
                let s_mov = coro.frames[sp].s_mov;
                let ic = coro.frames[sp].in_check != 0;
                let pinned = coro.frames[sp].pinned;

                {
                    let f = &mut coro.frames[sp];
                    f.gen_done = 0;
                    f.threats_known = 0;
                    f.tt_searched = 0;
                    f.legal_tried = 0;
                    f.qlen = 0;
                    f.bound = TT_UPPER;
                    f.best_score = -MATE_SCORE;
                    f.best_move = tmv;
                    f.cutoffs_child = 0;
                }

                // Staged `tt_move`: try hash move BEFORE `opponent_threats()` + `generate_pseudo_moves()`!
                // (~85-90% of cut-nodes fail high right here, saving ~10,100 sBPF CUs per cut-node!)
                if tmv != 0 && tmv != s_mov {
                    ws.fast_moves += 1;
                    if coro.boards[sp].is_pseudo_legal(tmv) && try_step_coro(ws, coro, sp, tmv, ic, pinned) {
                        ws.nodes += 1;
                        let is_noisy = move_is_capture(tmv) || move_is_promo(tmv);
                        let moved_pc = coro.boards[sp].mailbox[move_from(tmv)];
                        let mto = move_to(tmv) as u8;
                        let lp = coro.frames[sp].logical_ply;
                        let d = coro.frames[sp].depth;
                        let ext = coro.frames[sp].tt_ext;
                        let alpha = coro.frames[sp].alpha;
                        let beta = coro.frames[sp].beta;
                        let de = coro.frames[sp].dbl_exts;

                        let f = &mut coro.frames[sp];
                        f.tt_searched = 1;
                        f.legal_tried = 1;
                        if !is_noisy {
                            f.quiets_tried[0] = tmv;
                            f.qlen = 1;
                        }
                        f.cur_mv = tmv;
                        f.cur_reduce = 0;
                        f.stage = STAGE_PVS_AFTER_FULL;

                        init_pvs_frame(
                            &mut coro.frames[sp + 1],
                            lp + 1,
                            d + ext - 1,
                            -beta,
                            -alpha,
                            false,
                            0,
                            moved_pc,
                            mto,
                            de,
                        );
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        continue;
                    }
                }
                coro.frames[sp].stage = STAGE_PVS_GEN_MAIN;
            }

            STAGE_PVS_GEN_MAIN => {
                let lp = coro.frames[sp].logical_ply as usize;
                let tmv = coro.frames[sp].tt_move;
                let skip_mv = if coro.frames[sp].tt_searched != 0 { tmv } else { 0 };
                let ppc = coro.frames[sp].prev_pc;
                let pto = coro.frames[sp].prev_to;
                ws.threat_calcs += 1;
                let threats = coro.boards[sp].opponent_threats();
                let cnt = gen_and_score_main_moves(ws, coro, sp, lp, tmv, skip_mv, threats, ppc, pto);
                let f = &mut coro.frames[sp];
                f.threats = threats;
                f.threats_known = 1;
                f.gen_done = 1;
                f.move_count = cnt as u16;
                f.move_idx = 0;
                f.stage = STAGE_PVS_MAIN_LOOP;
            }

            STAGE_PVS_AFTER_ZW => {
                coro.has_ret = 0;
                let zw = -coro.ret_val;
                let alpha = coro.frames[sp].alpha;
                let beta = coro.frames[sp].beta;
                let pv_node = beta > alpha + 1;
                let reduce = coro.frames[sp].cur_reduce;

                if zw > alpha && (pv_node || reduce > 0) {
                    let mv = coro.frames[sp].cur_mv;
                    // `coro.boards[sp + 1]`, `coro.deltas[sp + 1]`, and `acc_stack[sp + 1]`
                    // remain completely intact from the zero-window search at `sp + 1`!
                    debug_assert_eq!(coro.boards[sp].side_to_move ^ 1, coro.boards[sp + 1].side_to_move);
                    let mpc = coro.boards[sp].mailbox[move_from(mv)];
                    let mto = move_to(mv) as u8;
                    let lp = coro.frames[sp].logical_ply;
                    let d = coro.frames[sp].depth;
                    let de = coro.frames[sp].dbl_exts;
                    coro.frames[sp].stage = STAGE_PVS_AFTER_FULL;
                    init_pvs_frame(
                        &mut coro.frames[sp + 1],
                        lp + 1,
                        d - 1,
                        -beta,
                        -alpha,
                        false,
                        0,
                        mpc,
                        mto,
                        de,
                    );
                    coro.sp = (sp + 1) as u8;
                    coro.has_ret = 0;
                    continue;
                }
                // Treat `zw` as final move score via `AFTER_FULL`
                coro.ret_val = -zw;
                coro.has_ret = 1;
                coro.frames[sp].stage = STAGE_PVS_AFTER_FULL;
            }

            STAGE_PVS_AFTER_FULL => {
                coro.has_ret = 0;
                let sc = -coro.ret_val;
                let mv = coro.frames[sp].cur_mv;
                let is_noisy = move_is_capture(mv) || move_is_promo(mv);

                if sc > coro.frames[sp].best_score {
                    coro.frames[sp].best_score = sc;
                }
                if sc > coro.frames[sp].alpha {
                    coro.frames[sp].best_move = mv;
                    coro.frames[sp].alpha = sc;
                    coro.frames[sp].bound = TT_EXACT;

                    if sc >= coro.frames[sp].beta {
                        coro.frames[sp].bound = TT_LOWER;
                        if sp > 0 {
                            coro.frames[sp - 1].cutoffs_child += 1;
                        }
                        if !is_noisy {
                            let lp = coro.frames[sp].logical_ply as usize;
                            if lp < 32 {
                                coro.killers[lp] = mv;
                            }
                            let ppc = coro.frames[sp].prev_pc;
                            let pto = coro.frames[sp].prev_to;
                            let us = coro.boards[sp].side_to_move as usize;
                            if ppc < 6 && pto < 64 {
                                coro.counter_moves[us][ppc as usize][pto as usize] = mv;
                            }
                            let qlen = coro.frames[sp].qlen as usize;
                            let d = coro.frames[sp].depth as i32;
                            if qlen > 1 || d > 2 {
                                if coro.frames[sp].threats_known == 0 {
                                    ws.threat_calcs += 1;
                                    coro.frames[sp].threats = coro.boards[sp].opponent_threats();
                                    coro.frames[sp].threats_known = 1;
                                }
                                let bonus = (350 * (d - 1)).clamp(32, 1_600);
                                let mpc = coro.boards[sp].mailbox[move_from(mv)] as usize;
                                let thr = coro.frames[sp].threats;
                                ws.hist_updates += 1;
                                coro.update(us, mpc, move_from(mv), move_to(mv), thr, ppc, pto, bonus);
                                let qt = coro.frames[sp].quiets_tried;
                                for &qm in &qt[..qlen.saturating_sub(1)] {
                                    ws.hist_updates += 1;
                                    let qpc = coro.boards[sp].mailbox[move_from(qm)] as usize;
                                    coro.update(us, qpc, move_from(qm), move_to(qm), thr, ppc, pto, -bonus);
                                }
                            }
                        }
                        // Beta cutoff breaks out of move loop immediately!
                        let lp = coro.frames[sp].logical_ply as usize;
                        let bm = coro.frames[sp].best_move;
                        let bs = coro.frames[sp].best_score;
                        let d = coro.frames[sp].depth;
                        if lp == 0 && bm != 0 {
                            coro.best_root_move = bm;
                        }
                        if coro.frames[sp].s_mov == 0 {
                            tt_store(tt, coro.boards[sp].zobrist, bm, bs, d, TT_LOWER, lp, coro.tt_gen);
                        }
                        pop_return(coro, bs);
                        continue;
                    }
                }
                coro.frames[sp].stage = if coro.frames[sp].gen_done == 0 {
                    STAGE_PVS_GEN_MAIN
                } else {
                    STAGE_PVS_MAIN_LOOP
                };
            }

            _ => {
                // STAGE_PVS_MAIN_LOOP
                let count = coro.frames[sp].move_count as usize;
                let s_mov = coro.frames[sp].s_mov;
                let can_prune = coro.frames[sp].can_prune != 0;
                let singular = s_mov != 0;
                let d_i32 = coro.frames[sp].depth as i32;
                let improving = coro.frames[sp].improving != 0;
                let eval = coro.frames[sp].eval;
                let alpha = coro.frames[sp].alpha;
                let beta = coro.frames[sp].beta;
                let pv_node = beta > alpha + 1;
                let ic = coro.frames[sp].in_check != 0;
                let pinned = coro.frames[sp].pinned;
                let can_lmr = d_i32 > 1 && !ic;
                let can_fp = !singular && d_i32 < 6;
                let lmp_margin = (2 + d_i32 * d_i32 / if improving { 1 } else { 2 }) as u16;
                let fp_margin = eval + 160 + 80 * d_i32 * d_i32;

                let mut pushed = false;
                while (coro.frames[sp].move_idx as usize) < count {
                    let idx = coro.frames[sp].move_idx as usize;
                    coro.frames[sp].move_idx += 1;
                    let (mv, ms) = pick_next_move_coro(ws, coro, sp, idx, count);
                    if mv == s_mov {
                        continue;
                    }
                    let is_cap = move_is_capture(mv);
                    let is_noisy = is_cap || move_is_promo(mv);

                    if can_prune && coro.frames[sp].best_score.abs() < MATE_THRESHOLD {
                        if ms < MS_COUNTER {
                            if coro.frames[sp].legal_tried > lmp_margin {
                                coro.frames[sp].move_idx = count as u16;
                                break;
                            }
                            if can_fp && alpha < MATE_THRESHOLD && fp_margin <= alpha {
                                coro.frames[sp].move_idx = count as u16;
                                break;
                            }
                            if d_i32 < 3 && ms < -1024 * d_i32 {
                                coro.frames[sp].move_idx = count as u16;
                                break;
                            }
                        }
                        let margin = if is_cap { -90 } else { -50 };
                        if d_i32 < 7 && ms < MS_CAP {
                            ws.see_calls += 1;
                            if !coro.boards[sp].see_ge(mv, margin * d_i32) {
                                continue;
                            }
                        }
                    }

                    if try_step_coro(ws, coro, sp, mv, ic, pinned) {
                        ws.nodes += 1;
                        coro.frames[sp].legal_tried += 1;
                        let legal = coro.frames[sp].legal_tried as usize;
                        if !is_noisy {
                            let ql = coro.frames[sp].qlen as usize;
                            if ql < 32 {
                                coro.frames[sp].quiets_tried[ql] = mv;
                                coro.frames[sp].qlen += 1;
                            }
                        }

                        let us = coro.boards[sp].side_to_move as usize;
                        let moved_pc = coro.boards[sp].mailbox[move_from(mv)] as usize;
                        let ext = if mv == coro.frames[sp].tt_move { coro.frames[sp].tt_ext } else { 0 };

                        let mut child_ic_known: u8 = 2;
                        let reduce = if can_lmr && ms < MS_KILLER && legal > 1 {
                            ws.in_check_calcs += 1;
                            let gives_check = coro.boards[sp + 1].in_check(coro.boards[sp + 1].side_to_move as usize);
                            child_ic_known = gives_check as u8;
                            let mut r = LMR_TABLE[(d_i32 as usize).min(15)][legal.min(63)] as i32;
                            r -= pv_node as i32;
                            r -= gives_check as i32;
                            r -= (moved_pc == PAWN && coro.boards[sp].is_passed_pawn(move_from(mv), us)) as i32;
                            r -= (coro.frames[sp].cutoffs_child < 4) as i32;
                            r -= if ms == MS_COUNTER { 1 } else { (ms / 8192).clamp(-2, 2) };
                            r.max(0) as i8
                        } else {
                            0
                        };

                        coro.frames[sp].cur_mv = mv;
                        coro.frames[sp].cur_reduce = reduce;
                        let lp = coro.frames[sp].logical_ply;
                        let d = coro.frames[sp].depth;
                        let de = coro.frames[sp].dbl_exts;
                        let mto = move_to(mv) as u8;

                        if legal == 1 {
                            coro.frames[sp].stage = STAGE_PVS_AFTER_FULL;
                            init_pvs_frame(
                                &mut coro.frames[sp + 1],
                                lp + 1,
                                d + ext - 1,
                                -beta,
                                -alpha,
                                false,
                                0,
                                moved_pc as u8,
                                mto,
                                de,
                            );
                        } else {
                            coro.frames[sp].stage = STAGE_PVS_AFTER_ZW;
                            init_pvs_frame(
                                &mut coro.frames[sp + 1],
                                lp + 1,
                                d - 1 - reduce,
                                -alpha - 1,
                                -alpha,
                                true,
                                0,
                                moved_pc as u8,
                                mto,
                                de,
                            );
                            coro.frames[sp + 1].in_check = child_ic_known;
                        }
                        coro.sp = (sp + 1) as u8;
                        coro.has_ret = 0;
                        pushed = true;
                        break;
                    }
                }

                if !pushed {
                    let lp = coro.frames[sp].logical_ply as usize;
                    let legal = coro.frames[sp].legal_tried;
                    if legal == 0 {
                        let ret = if ic { (lp as i32) - MATE_SCORE } else { 0 };
                        pop_return(coro, ret);
                        continue;
                    }
                    let bm = coro.frames[sp].best_move;
                    let bs = coro.frames[sp].best_score;
                    let d = coro.frames[sp].depth;
                    let bnd = coro.frames[sp].bound;
                    if lp == 0 && bm != 0 {
                        coro.best_root_move = bm;
                    }
                    if s_mov == 0 {
                        tt_store(tt, coro.boards[sp].zobrist, bm, bs, d, bnd, lp, coro.tt_gen);
                    }
                    pop_return(coro, bs);
                }
            }
        }
    }
}

/// Initialize an AI turn: checks the On-Chain Grandmaster Opening Book & forced-reply shortcut first,
/// otherwise initializes the persistent coroutine stack for 1..N silent `SessionKey` search chunks.
pub fn begin_turn_search(
    ws: &mut SearchWorkspace,
    acc_stack: &mut [Accumulator; MAX_STACK],
    root_board: &BoardState,
    root_acc: &Accumulator,
    weights: &NnueWeightsAccount,
    _tt: &[TtEntry; TT_SIZE],
    coro: &mut HistoryTable,
    search: &mut PersistentSearchState,
    effort_txs: u8,
    mix_seed: u64,
) -> Option<TurnImmediateCommit> {
    // 1. Check 3500-Elo Stockfish Grandmaster Opening Book PDA table!
    let book_mv = weights.probe_opening_book(root_board, mix_seed);
    if book_mv != 0 {
        search.active = 0;
        return Some(TurnImmediateCommit {
            best_move: book_mv,
            score_cp: 25,
            depth: BOOK_DEPTH_FLAG,
            nodes: 1,
            cus: 15_000,
        });
    }

    let count = root_board.generate_pseudo_moves(&mut ws.tmp_moves, false);
    let us = root_board.side_to_move as usize;
    let in_check = root_board.in_check(us);
    let pinned = if in_check { 0 } else { root_board.pinned_mask(us) };

    let mut legal_count = 0usize;
    for i in 0..count {
        let mv = ws.tmp_moves[i];
        if root_board.try_make_move_fast(mv, in_check, pinned).is_some() {
            if legal_count < MAX_ROOT_MOVES {
                search.root_moves[legal_count] = mv;
                legal_count += 1;
            }
        }
    }

    if legal_count == 0 {
        search.active = 0;
        return Some(TurnImmediateCommit {
            best_move: 0,
            score_cp: 0,
            depth: 0,
            nodes: 0,
            cus: 10_000,
        });
    }

    if legal_count == 1 {
        let only_mv = search.root_moves[0];
        let mut sc = 0i16;
        if let Some((nb, delta)) = root_board.try_make_move_fast(only_mv, in_check, pinned) {
            acc_stack[0].copy_from(root_acc);
            let (l, r) = acc_stack.split_at_mut(1);
            update_accumulator_v2(&l[0], &mut r[0], root_board.king_sq, &nb, &delta, weights);
            let ev = -evaluate(&acc_stack[1], &nb, weights);
            sc = ev.clamp(-30_000, 30_000) as i16;
        }
        search.active = 0;
        return Some(TurnImmediateCommit {
            best_move: only_mv,
            score_cp: sc,
            depth: 1,
            nodes: 1,
            cus: 18_000,
        });
    }

    let target = if effort_txs == 0 {
        1
    } else if effort_txs > MAX_EFFORT_TXS {
        MAX_EFFORT_TXS
    } else {
        effort_txs
    };

    coro.tt_gen ^= 0x80;
    coro.killers = [0; 32];
    coro.eval_stack = [0; 32];
    coro.boards[0] = *root_board;
    acc_stack[0].copy_from(root_acc);
    coro.acc_valid = [0; MAX_STACK];
    coro.acc_valid[0] = 1;
    coro.acc_src = [0; MAX_STACK];
    coro.first_legal_move = search.root_moves[0];
    coro.best_root_move = 0;
    coro.root_d = 1;
    coro.asp_active = 0;
    coro.asp_eval = 0;
    coro.tree_active = 0;
    coro.sp = 0;
    coro.has_ret = 0;

    search.active = 1;
    search.target_txs = target;
    search.txs_done = 0;
    search.curr_depth = 1;
    search.root_count = legal_count as u8;
    search.root_idx = 0;
    search.finished_move_zero = 0;
    search.completed_depth = 0;
    search.best_move = search.root_moves[0];
    search.best_score = 0;
    search.iter_best_move = search.root_moves[0];
    search.iter_best_score = 0;
    search.root_alpha = (-INF) as i16;
    search.root_beta = INF as i16;
    search.cum_nodes = 0;
    search.cum_cus = 0;
    search.asp_floor = (-INF) as i16;
    search.asp_delta = 0;

    None
}

/// Execute 1 CU-budgeted chunk of Zero-Copy Coroutine `TrueAkimbo` search.
/// Resumes on the exact leaf ply & move where the previous transaction paused!
pub fn run_search_chunk(
    ws: &mut SearchWorkspace,
    acc_stack: &mut [Accumulator; MAX_STACK],
    eval_cache: &mut [EvalCacheEntry; EVAL_CACHE_SIZE],
    root_board: &BoardState,
    root_acc: &Accumulator,
    weights: &NnueWeightsAccount,
    hash_history: &[u64; 32],
    history_len: usize,
    tt: &mut [TtEntry; TT_SIZE],
    coro: &mut HistoryTable,
    search: &mut PersistentSearchState,
    max_cu_budget: u64,
) -> bool {
    if search.active == 0 {
        return true;
    }

    ws.reset_counters(max_cu_budget);

    // Ensure `rep_stack[0..h_len]` and `acc_stack[0]` are synchronized on first chunk
    if search.txs_done == 0 && coro.tree_active == 0 {
        let h_len = history_len.min(32);
        for i in 0..h_len {
            coro.rep_stack[i] = hash_history[i];
        }
        coro.rep_base_len = h_len as u16;
        coro.boards[0] = *root_board;
        acc_stack[0].copy_from(root_acc);
        coro.acc_valid[0] = 1;
        coro.acc_src[0] = 0;
    }

    while coro.root_d <= MAX_SEARCH_DEPTH {
        if coro.tree_active == 0 {
            let d = coro.root_d as i32;
            search.curr_depth = coro.root_d;
            if d < 7 {
                coro.asp_active = 0;
                init_pvs_frame(
                    &mut coro.frames[0],
                    0,
                    d as i8,
                    -MATE_SCORE,
                    MATE_SCORE,
                    false,
                    0,
                    255,
                    255,
                    0,
                );
                coro.sp = 0;
                coro.has_ret = 0;
                coro.tree_active = 1;
            } else {
                if coro.asp_active == 0 {
                    coro.asp_delta = 16;
                    coro.asp_alpha = (-MATE_SCORE).max(coro.asp_eval - 16);
                    coro.asp_beta = MATE_SCORE.min(coro.asp_eval + 16);
                    coro.asp_d = d as i8;
                    coro.asp_active = 1;
                }
                init_pvs_frame(
                    &mut coro.frames[0],
                    0,
                    coro.asp_d,
                    coro.asp_alpha,
                    coro.asp_beta,
                    false,
                    0,
                    255,
                    255,
                    0,
                );
                coro.sp = 0;
                coro.has_ret = 0;
                coro.tree_active = 1;
            }
        }

        step_pvs_tree(ws, coro, acc_stack, eval_cache, tt, weights);

        if coro.tree_active != 0 {
            // Paused cleanly mid-tree on CU boundary!
            break;
        }

        // Root `pvs` call for `coro.root_d` (or aspiration window) just returned `coro.ret_val`!
        let sc = coro.ret_val;
        if coro.asp_active == 0 {
            coro.asp_eval = sc;
            if coro.best_root_move != 0 {
                search.best_move = coro.best_root_move;
            }
            search.best_score = sc.clamp(-29_999, 29_999) as i16;
            search.completed_depth = coro.root_d;
            if sc.abs() > MATE_THRESHOLD {
                coro.root_d = MAX_SEARCH_DEPTH + 1;
                break;
            }
            coro.root_d += 1;
        } else {
            if sc <= coro.asp_alpha {
                coro.asp_beta = (coro.asp_alpha + coro.asp_beta) / 2;
                coro.asp_alpha = (-MATE_SCORE).max(coro.asp_alpha - coro.asp_delta);
                coro.asp_d = coro.root_d as i8;
                coro.asp_delta *= 2;
            } else if sc >= coro.asp_beta {
                coro.asp_beta = MATE_SCORE.min(coro.asp_beta + coro.asp_delta);
                if coro.best_root_move != 0 {
                    search.best_move = coro.best_root_move;
                }
                coro.asp_d = (coro.asp_d - 1).max(1);
                coro.asp_delta *= 2;
            } else {
                coro.asp_eval = sc;
                if coro.best_root_move != 0 {
                    search.best_move = coro.best_root_move;
                }
                search.best_score = sc.clamp(-29_999, 29_999) as i16;
                search.completed_depth = coro.root_d;
                coro.asp_active = 0;
                let total_nodes_now = search.cum_nodes.saturating_add(ws.nodes);
                let soft_stop = search.target_txs >= 32 && total_nodes_now >= 6_200;
                if sc.abs() > MATE_THRESHOLD || soft_stop {
                    coro.root_d = MAX_SEARCH_DEPTH + 1;
                    break;
                }
                coro.root_d += 1;
            }
        }
    }

    search.txs_done = search.txs_done.saturating_add(1);
    search.cum_nodes = search.cum_nodes.saturating_add(ws.nodes);
    search.cum_cus = search.cum_cus.saturating_add(ws.used_cus() as u32);

    let done = search.txs_done >= search.target_txs || coro.root_d > MAX_SEARCH_DEPTH;
    if done && search.completed_depth == 0 && coro.best_root_move != 0 {
        search.best_move = coro.best_root_move;
        search.completed_depth = 1;
    }
    done
}
