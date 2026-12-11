//! Native harness using the EXACT on-chain sBPF source files (`board.rs`, `nnue.rs`, `search.rs`)
//! 1) `gen-data <akimbo_teacher.bin> <out_dataset.bin> <count>`
//! 2) `tournament <student_payload.bin> <output_bias> <out_json>`

#[path = "../../program/src/board.rs"]
mod board;
#[path = "../../program/src/nnue.rs"]
mod nnue;
#[path = "../../program/src/search.rs"]
mod search;

use board::{
    move_flags, move_from, move_is_capture, move_is_promo, move_promo_piece, move_to, BoardState,
    Move, BISHOP, BLACK, KING, KNIGHT, PAWN, QUEEN, ROOK, STATUS_BLACK_WINS, STATUS_ONGOING,
    STATUS_WHITE_WINS, WHITE,
};
use nnue::{
    apply_delta_in_place, refresh_accumulator, Accumulator, NnueWeightsAccount, WEIGHTS_ACCOUNT_LEN,
    WEIGHTS_MAGIC,
};
use search::{search_best_move, SearchWorkspace};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;

const DEFAULT_CU_BUDGET: u64 = 1_140_000;

const T_HIDDEN: usize = 1024;
const QA: i32 = 255;
const QB: i32 = 64;
const SCALE: i32 = 400;
static BUCKETS: [usize; 64] = [
    0, 0, 1, 1, 5, 5, 4, 4,
    2, 2, 2, 2, 6, 6, 6, 6,
    3, 3, 3, 3, 7, 7, 7, 7,
    3, 3, 3, 3, 7, 7, 7, 7,
    3, 3, 3, 3, 7, 7, 7, 7,
    3, 3, 3, 3, 7, 7, 7, 7,
    3, 3, 3, 3, 7, 7, 7, 7,
    3, 3, 3, 3, 7, 7, 7, 7,
];

struct AkimboTeacher {
    fw: Vec<[i16; T_HIDDEN]>,
    fb: [i16; T_HIDDEN],
    ow: [[i16; T_HIDDEN]; 2],
    ob: i16,
}

impl AkimboTeacher {
    fn load(path: &str) -> Self {
        let raw = fs::read(path).expect("read akimbo_teacher.bin");
        assert_eq!(raw.len(), 6_297_664);
        let mut fw = vec![[0i16; T_HIDDEN]; 768 * 4];
        let mut off = 0usize;
        for r in 0..(768 * 4) {
            for c in 0..T_HIDDEN {
                fw[r][c] = i16::from_le_bytes([raw[off], raw[off + 1]]);
                off += 2;
            }
        }
        let mut fb = [0i16; T_HIDDEN];
        for c in 0..T_HIDDEN {
            fb[c] = i16::from_le_bytes([raw[off], raw[off + 1]]);
            off += 2;
        }
        let mut ow = [[0i16; T_HIDDEN]; 2];
        for s in 0..2 {
            for c in 0..T_HIDDEN {
                ow[s][c] = i16::from_le_bytes([raw[off], raw[off + 1]]);
                off += 2;
            }
        }
        let ob = i16::from_le_bytes([raw[off], raw[off + 1]]);
        Self { fw, fb, ow, ob }
    }

    #[inline]
    fn feat(persp: usize, side: usize, piece: usize, sq: usize, ksq: usize) -> usize {
        let flip = if ksq % 8 > 3 { 7 } else { 0 };
        let ksq_m = if ksq % 8 > 3 { ksq ^ 7 } else { ksq };
        if persp == 0 {
            let b = BUCKETS[ksq_m];
            let c_off = if side == 0 { 0 } else { 384 };
            768 * b + c_off + 64 * piece + (sq ^ flip)
        } else {
            let b = BUCKETS[ksq_m ^ 56];
            let c_off = if side == 0 { 384 } else { 0 };
            768 * b + c_off + 64 * piece + (sq ^ flip ^ 56)
        }
    }

    fn eval(&self, board: &BoardState) -> i32 {
        let wksq = board.king_sq[WHITE] as usize;
        let bksq = board.king_sq[BLACK] as usize;
        let mut w_acc = [0i32; T_HIDDEN];
        let mut b_acc = [0i32; T_HIDDEN];
        for i in 0..T_HIDDEN {
            w_acc[i] = self.fb[i] as i32;
            b_acc[i] = self.fb[i] as i32;
        }
        for side in 0..2 {
            let mut bb = board.colors[side];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let pc = board.mailbox[sq] as usize;
                let rw = &self.fw[Self::feat(0, side, pc, sq, wksq)];
                let rb = &self.fw[Self::feat(1, side, pc, sq, bksq)];
                for i in 0..T_HIDDEN {
                    w_acc[i] += rw[i] as i32;
                    b_acc[i] += rb[i] as i32;
                }
            }
        }
        let stm = board.side_to_move as usize;
        let (us, them) = if stm == 0 { (&w_acc, &b_acc) } else { (&b_acc, &w_acc) };
        let mut sum: i64 = 0;
        for i in 0..T_HIDDEN {
            let u = us[i].clamp(0, QA) as i64;
            let t = them[i].clamp(0, QA) as i64;
            sum += u * u * (self.ow[0][i] as i64) + t * t * (self.ow[1][i] as i64);
        }
        (((sum / QA as i64) + self.ob as i64) * SCALE as i64 / ((QA * QB) as i64)) as i32
    }
}

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn gen_range(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
}

fn playout_weight(board: &BoardState, mv: Move) -> u32 {
    let from = move_from(mv);
    let to = move_to(mv);
    let flags = move_flags(mv);
    let piece = board.mailbox[from] as usize;
    let mut w = 10u32;
    if flags == 2 || flags == 3 {
        w += 140;
    }
    if move_is_capture(mv) {
        let victim = if flags == 5 { PAWN } else { board.mailbox[to] as usize };
        let vals = [100i32, 320, 330, 500, 950, 0];
        let diff = vals[victim] - vals[piece];
        if diff >= -30 {
            w += 120 + (diff as u32 / 4);
        } else {
            w += 8;
        }
    }
    let r = (to / 8) as i32;
    let f = (to % 8) as i32;
    let center_dist = (r - 3).abs().min((r - 4).abs()) + (f - 3).abs().min((f - 4).abs());
    if piece == PAWN || piece == KNIGHT || piece == BISHOP {
        w += ((4 - center_dist).max(0) as u32) * 14;
    }
    if piece == KING && flags < 2 && board.fullmove < 18 {
        w = 2;
    }
    w
}

fn gen_legal_dataset(teacher_path: &str, out_path: &str, target_count: usize) {
    let teacher = AkimboTeacher::load(teacher_path);
    let mut rng = Rng(0xC0FFEE_1234_5678);
    let mut out = Vec::with_capacity(target_count * 72);
    let mut collected = 0usize;
    let mut games = 0usize;

    while collected < target_count {
        let mut b = BoardState::startpos();
        games += 1;
        let max_plies = 18 + rng.gen_range(130);
        for ply in 0..max_plies {
            if b.check_game_status() != STATUS_ONGOING {
                break;
            }
            let mut buf = [0u16; 256];
            let n = b.generate_pseudo_moves(&mut buf, false);
            let mut legals = Vec::with_capacity(48);
            let mut weights = Vec::with_capacity(48);
            let mut total_w = 0u32;
            for i in 0..n {
                if let Some((nb, _)) = b.try_make_move(buf[i]) {
                    let w = if rng.gen_range(100) < 22 {
                        10
                    } else {
                        playout_weight(&b, buf[i])
                    };
                    total_w += w;
                    legals.push((buf[i], nb));
                    weights.push(w);
                }
            }
            if legals.is_empty() {
                break;
            }
            let mut pick = (rng.next_u64() as u32) % total_w;
            let mut chosen_idx = 0;
            for (idx, &w) in weights.iter().enumerate() {
                if pick < w {
                    chosen_idx = idx;
                    break;
                }
                pick -= w;
            }
            b = legals[chosen_idx].1;

            if ply >= 1 && (ply >= 4 || rng.gen_range(8) == 0) && !b.in_check(b.side_to_move as usize) {
                let score = teacher.eval(&b);
                let mut pcs = [0xFFFFu16; 32];
                let mut cnt = 0usize;
                for side in 0..2 {
                    let mut bb = b.colors[side];
                    while bb != 0 && cnt < 32 {
                        let sq = bb.trailing_zeros() as usize;
                        bb &= bb - 1;
                        let pc = b.mailbox[sq] as usize;
                        pcs[cnt] = ((side as u16) << 9) | ((pc as u16) << 6) | (sq as u16);
                        cnt += 1;
                    }
                }
                out.push(b.side_to_move);
                out.push(cnt as u8);
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&score.to_le_bytes());
                for k in 0..32 {
                    out.extend_from_slice(&pcs[k].to_le_bytes());
                }
                collected += 1;
                if collected >= target_count {
                    break;
                }
            }
        }
    }
    fs::write(out_path, &out).expect("write dataset");
    println!("Generated {} legal chess positions across {} games ({} bytes)", collected, games, out.len());
}

fn sq_to_alg(sq: usize) -> String {
    let f = (b'a' + (sq as u8 & 7)) as char;
    let r = (b'1' + ((sq as u8) >> 3)) as char;
    format!("{}{}", f, r)
}

fn move_to_uci(mv: Move) -> String {
    let mut s = format!("{}{}", sq_to_alg(move_from(mv)), sq_to_alg(move_to(mv)));
    if move_is_promo(mv) {
        let ch = match move_promo_piece(mv) {
            KNIGHT => 'n',
            BISHOP => 'b',
            ROOK => 'r',
            _ => 'q',
        };
        s.push(ch);
    }
    s
}

fn parse_uci_sq(s: &str) -> u8 {
    let bytes = s.as_bytes();
    let f = bytes[0] - b'a';
    let r = bytes[1] - b'1';
    r * 8 + f
}

fn parse_promo(s: &str) -> u8 {
    if s.len() < 5 {
        return 0;
    }
    match s.as_bytes()[4] {
        b'n' | b'N' => KNIGHT as u8,
        b'b' | b'B' => BISHOP as u8,
        b'r' | b'R' => ROOK as u8,
        _ => QUEEN as u8,
    }
}

fn load_student_weights(payload_path: &str, output_bias: i32) -> Box<NnueWeightsAccount> {
    let payload = fs::read(payload_path).expect("read student payload");
    assert_eq!(payload.len(), WEIGHTS_ACCOUNT_LEN - 48);
    let mut w = Box::new(unsafe { core::mem::zeroed::<NnueWeightsAccount>() });
    w.magic = WEIGHTS_MAGIC;
    w.is_finalized = 1;
    w.output_bias = output_bias;
    unsafe {
        let dst = (w.as_mut() as *mut NnueWeightsAccount as *mut u8).add(48);
        core::ptr::copy_nonoverlapping(payload.as_ptr(), dst, payload.len());
    }
    w
}

// =========================================================================
// CLASSICAL BASELINE BOTS + STOCKFISH UCI RUNNER FOR ELO GAUNTLET
// =========================================================================

fn classical_eval(b: &BoardState) -> i32 {
    const VALS: [i32; 6] = [100, 320, 330, 500, 920, 0];
    let mut score = 0i32;
    for side in 0..2 {
        let sign = if side == WHITE { 1 } else { -1 };
        let mut bb = b.colors[side];
        while bb != 0 {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            let pc = b.mailbox[sq] as usize;
            let r = (if side == WHITE { sq / 8 } else { 7 - (sq / 8) }) as i32;
            let f = (sq % 8) as i32;
            let center = 3 - ((f - 3).abs().min((f - 4).abs()) + (r - 3).abs().min((r - 4).abs()));
            let pst = match pc {
                PAWN => r * 8 + center * 4,
                KNIGHT | BISHOP => center * 10 + (if r > 0 { 10 } else { -10 }),
                ROOK => (if f == 3 || f == 4 { 8 } else { 0 }) + (if r == 6 { 20 } else { 0 }),
                QUEEN => center * 4,
                KING => if r == 0 && (f == 6 || f == 2) { 25 } else { -r * 8 },
                _ => 0,
            };
            score += sign * (VALS[pc] + pst);
        }
    }
    if b.side_to_move == WHITE as u8 { score } else { -score }
}

fn classical_negamax(b: &BoardState, depth: i8, mut alpha: i32, beta: i32) -> i32 {
    if depth <= 0 {
        return classical_eval(b);
    }
    let mut buf = [0u16; 256];
    let n = b.generate_pseudo_moves(&mut buf, false);
    let mut legal = 0;
    let mut best = -30_000;
    for i in 0..n {
        if let Some((nb, _)) = b.try_make_move(buf[i]) {
            legal += 1;
            let sc = -classical_negamax(&nb, depth - 1, -beta, -alpha);
            if sc > best {
                best = sc;
                if sc > alpha {
                    alpha = sc;
                    if alpha >= beta {
                        break;
                    }
                }
            }
        }
    }
    if legal == 0 {
        if b.in_check(b.side_to_move as usize) { -29_000 + (depth as i32) } else { 0 }
    } else {
        best
    }
}

fn pick_classical_move(b: &BoardState, depth: i8, rng: &mut Rng) -> Move {
    let mut buf = [0u16; 256];
    let n = b.generate_pseudo_moves(&mut buf, false);
    let mut legals = Vec::new();
    for i in 0..n {
        if let Some((nb, _)) = b.try_make_move(buf[i]) {
            legals.push((buf[i], nb));
        }
    }
    if depth == 0 {
        return legals[rng.gen_range(legals.len())].0;
    }
    let mut best_mv = legals[0].0;
    let mut best_sc = -30_000;
    for &(mv, ref nb) in &legals {
        let noise = (rng.gen_range(7) as i32) - 3;
        let sc = -classical_negamax(nb, depth - 1, -30_000, 30_000) + noise;
        if sc > best_sc {
            best_sc = sc;
            best_mv = mv;
        }
    }
    best_mv
}

struct StockfishProc {
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    _child: std::process::Child,
}

impl StockfishProc {
    fn spawn(uci_elo: u32) -> Self {
        let mut child = Command::new("/usr/games/stockfish")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn stockfish");
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());

        writeln!(
            stdin,
            "uci\nsetoption name Threads value 1\nsetoption name Hash value 16\nsetoption name UCI_LimitStrength value true\nsetoption name UCI_Elo value {}\nisready",
            uci_elo
        )
        .unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            stdout.read_line(&mut line).unwrap();
            if line.trim() == "readyok" {
                break;
            }
        }
        Self { stdin, stdout, _child: child }
    }

    fn new_game(&mut self) {
        writeln!(self.stdin, "ucinewgame\nisready").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            self.stdout.read_line(&mut line).unwrap();
            if line.trim() == "readyok" {
                break;
            }
        }
    }

    fn best_move(&mut self, uci_moves: &[String], movetime_ms: u32) -> String {
        if uci_moves.is_empty() {
            writeln!(self.stdin, "position startpos\ngo movetime {}", movetime_ms).unwrap();
        } else {
            writeln!(
                self.stdin,
                "position startpos moves {}\ngo movetime {}",
                uci_moves.join(" "),
                movetime_ms
            )
            .unwrap();
        }
        self.stdin.flush().unwrap();
        let mut line = String::new();
        loop {
            line.clear();
            self.stdout.read_line(&mut line).unwrap();
            if let Some(rest) = line.trim().strip_prefix("bestmove ") {
                return rest.split_whitespace().next().unwrap().to_string();
            }
        }
    }
}

impl Drop for StockfishProc {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self._child.wait();
    }
}

#[derive(Clone)]
enum OpponentSpec {
    Random,
    Greedy1Ply,
    Classical3Ply,
    StockfishElo(u32),
}

struct MatchSummary {
    name: String,
    anchor_elo: Option<f64>,
    wins: u32,
    draws: u32,
    losses: u32,
    avg_depth: f64,
    avg_nodes: f64,
    sample_game: String,
}

static OPENINGS: &[&[&str]] = &[
    &["e2e4", "e7e5", "g1f3", "b8c6"],
    &["e2e4", "c7c5", "g1f3", "d7d6"],
    &["d2d4", "d7d5", "c2c4", "e7e6"],
    &["d2d4", "g8f6", "c2c4", "g7g6"],
    &["e2e4", "e7e6", "d2d4", "d7d5"],
    &["e2e4", "c7c6", "d2d4", "d7d5"],
    &["c2c4", "e7e5", "b1c3", "g8f6"],
    &["g1f3", "d7d5", "g2g3", "g8f6"],
    &["e2e4", "e7e5", "f1c4", "g8f6"],
    &["d2d4", "d7d5", "c1f4", "g8f6"],
];

fn run_match_series(
    name: &str,
    anchor_elo: Option<f64>,
    spec: OpponentSpec,
    weights: &NnueWeightsAccount,
) -> MatchSummary {
    let mut sf = match spec {
        OpponentSpec::StockfishElo(elo) => Some(StockfishProc::spawn(elo)),
        _ => None,
    };
    let mut ws = Box::new(unsafe { core::mem::zeroed::<SearchWorkspace>() });
    let mut rng = Rng(0xACE0_2026 ^ (anchor_elo.unwrap_or(500.0) as u64));

    let mut wins = 0u32;
    let mut draws = 0u32;
    let mut losses = 0u32;
    let mut total_depth = 0u64;
    let mut total_nodes = 0u64;
    let mut our_moves = 0u64;
    let mut sample_game = String::new();

    for (op_idx, &opening) in OPENINGS.iter().enumerate() {
        for &our_color in &[WHITE, BLACK] {
            if let Some(ref mut s) = sf {
                s.new_game();
            }
            let mut b = BoardState::startpos();
            let mut acc = Accumulator::zeroed();
            refresh_accumulator(&b, weights, &mut acc);
            let mut uci_hist: Vec<String> = Vec::with_capacity(160);
            let mut hash_all: Vec<u64> = Vec::with_capacity(180);
            hash_all.push(b.zobrist);

            for &om in opening {
                let (_, nb, delta) = b
                    .find_legal_move(parse_uci_sq(&om[0..2]), parse_uci_sq(&om[2..4]), 0)
                    .unwrap();
                b = nb;
                apply_delta_in_place(&mut acc, &delta, weights);
                uci_hist.push(om.to_string());
                hash_all.push(b.zobrist);
            }

            let mut result_for_us: i32 = 0; // +1 win, 0 draw, -1 loss
            for _ply in 0..180 {
                let st = b.check_game_status();
                if st != STATUS_ONGOING {
                    result_for_us = match st {
                        STATUS_WHITE_WINS => if our_color == WHITE { 1 } else { -1 },
                        STATUS_BLACK_WINS => if our_color == BLACK { 1 } else { -1 },
                        _ => 0,
                    };
                    break;
                }
                // Threefold repetition check across whole game
                let reps = hash_all.iter().filter(|&&h| h == b.zobrist).count();
                if reps >= 3 {
                    result_for_us = 0;
                    break;
                }

                let stm = b.side_to_move as usize;
                let uci_mv = if stm == our_color {
                    let mut recent32 = [0u64; 32];
                    let take_n = hash_all.len().min(32);
                    for (k, &h) in hash_all[hash_all.len() - take_n..].iter().enumerate() {
                        recent32[k] = h;
                    }
                    ws.tt = [unsafe { core::mem::zeroed() }; search::TT_SIZE];
                    let res = search_best_move(
                        &mut ws,
                        &b,
                        &acc,
                        weights,
                        &recent32,
                        take_n,
                        DEFAULT_CU_BUDGET,
                        10,
                    );
                    total_depth += res.depth as u64;
                    total_nodes += res.nodes as u64;
                    our_moves += 1;
                    move_to_uci(res.best_move)
                } else {
                    match spec {
                        OpponentSpec::Random => move_to_uci(pick_classical_move(&b, 0, &mut rng)),
                        OpponentSpec::Greedy1Ply => move_to_uci(pick_classical_move(&b, 1, &mut rng)),
                        OpponentSpec::Classical3Ply => move_to_uci(pick_classical_move(&b, 3, &mut rng)),
                        OpponentSpec::StockfishElo(_) => sf.as_mut().unwrap().best_move(&uci_hist, 35),
                    }
                };

                let (_, nb, delta) = b
                    .find_legal_move(
                        parse_uci_sq(&uci_mv[0..2]),
                        parse_uci_sq(&uci_mv[2..4]),
                        parse_promo(&uci_mv),
                    )
                    .unwrap_or_else(|| panic!("Illegal move {} by side {}", uci_mv, stm));
                b = nb;
                apply_delta_in_place(&mut acc, &delta, weights);
                uci_hist.push(uci_mv);
                hash_all.push(b.zobrist);
            }

            // Adjudicate 180-ply cap only if decisive (> 600 cp classical material advantage), else draw
            if b.check_game_status() == STATUS_ONGOING
                && hash_all.iter().filter(|&&h| h == b.zobrist).count() < 3
            {
                let ce = classical_eval(&b) * (if b.side_to_move == WHITE as u8 { 1 } else { -1 });
                let our_ce = if our_color == WHITE { ce } else { -ce };
                if our_ce > 650 {
                    result_for_us = 1;
                } else if our_ce < -650 {
                    result_for_us = -1;
                }
            }

            match result_for_us {
                1 => {
                    wins += 1;
                    if sample_game.is_empty() && op_idx < 4 {
                        sample_game = format!(
                            "(SolanaBot={} WON): {}",
                            if our_color == WHITE { "White" } else { "Black" },
                            uci_hist.join(" ")
                        );
                    }
                }
                0 => draws += 1,
                _ => losses += 1,
            }
        }
    }

    MatchSummary {
        name: name.to_string(),
        anchor_elo,
        wins,
        draws,
        losses,
        avg_depth: total_depth as f64 / (our_moves.max(1) as f64),
        avg_nodes: total_nodes as f64 / (our_moves.max(1) as f64),
        sample_game,
    }
}

/// Maximum-Likelihood Elo Estimate across all calibrated anchor matches
fn solve_mle_elo(results: &[MatchSummary]) -> (f64, f64) {
    let anchored: Vec<&MatchSummary> = results.iter().filter(|r| r.anchor_elo.is_some()).collect();
    let mut best_elo = 1600.0f64;
    let mut best_ll = f64::NEG_INFINITY;

    for step in 8000..=26000 {
        let e = (step as f64) * 0.1;
        let mut ll = 0.0f64;
        for r in &anchored {
            let opp = r.anchor_elo.unwrap();
            let p = 1.0 / (1.0 + 10.0f64.powf((opp - e) / 400.0));
            let s_pts = (r.wins as f64) + 0.5 * (r.draws as f64);
            let n_pts = (r.wins + r.draws + r.losses) as f64;
            ll += s_pts * p.ln() + (n_pts - s_pts) * (1.0 - p).ln();
        }
        if ll > best_ll {
            best_ll = ll;
            best_elo = e;
        }
    }

    // Fisher information standard error -> 95% CI (1.96 * SE)
    let ln10_400 = (10.0f64.ln()) / 400.0;
    let mut info = 0.0f64;
    for r in &anchored {
        let opp = r.anchor_elo.unwrap();
        let p = 1.0 / (1.0 + 10.0f64.powf((opp - best_elo) / 400.0));
        let n_pts = (r.wins + r.draws + r.losses) as f64;
        info += n_pts * p * (1.0 - p) * ln10_400 * ln10_400;
    }
    let ci95 = if info > 0.0 { 1.96 / info.sqrt() } else { 0.0 };
    (best_elo, ci95)
}

fn run_tournament(payload_path: &str, output_bias: i32, out_json: &str) {
    let weights = Arc::new(*load_student_weights(payload_path, output_bias));
    let specs: Vec<(&'static str, Option<f64>, OpponentSpec)> = vec![
        ("Random Legal Mover", None, OpponentSpec::Random),
        ("Greedy Material+PST (1-Ply)", None, OpponentSpec::Greedy1Ply),
        ("Classical PeSTO Alpha-Beta (3-Ply)", None, OpponentSpec::Classical3Ply),
        ("Stockfish 14.1 (UCI_Elo 1350)", Some(1350.0), OpponentSpec::StockfishElo(1350)),
        ("Stockfish 14.1 (UCI_Elo 1550)", Some(1550.0), OpponentSpec::StockfishElo(1550)),
        ("Stockfish 14.1 (UCI_Elo 1750)", Some(1750.0), OpponentSpec::StockfishElo(1750)),
        ("Stockfish 14.1 (UCI_Elo 1950)", Some(1950.0), OpponentSpec::StockfishElo(1950)),
        ("Stockfish 14.1 (UCI_Elo 2150)", Some(2150.0), OpponentSpec::StockfishElo(2150)),
    ];

    let handles: Vec<_> = specs
        .into_iter()
        .map(|(name, anchor, spec)| {
            let w = Arc::clone(&weights);
            thread::spawn(move || run_match_series(name, anchor, spec, &w))
        })
        .collect();

    let results: Vec<MatchSummary> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let (mle_elo, ci95) = solve_mle_elo(&results);

    println!("\n================ SOLANA SINGLE-TX NNUE ELO GAUNTLET (160 GAMES) ================");
    println!("{:<36} | {:>9} | {:>7} | {:>9} | {:>10}", "Opponent", "W - D - L", "Score %", "Avg Depth", "Avg Nodes");
    println!("{}", "-".repeat(82));
    for r in &results {
        let total = (r.wins + r.draws + r.losses) as f64;
        let pct = ((r.wins as f64 + 0.5 * r.draws as f64) / total) * 100.0;
        println!(
            "{:<36} | {:>2}-{:>2}-{:<2}  | {:>6.1}% | {:>9.2} | {:>10.1}",
            r.name, r.wins, r.draws, r.losses, pct, r.avg_depth, r.avg_nodes
        );
    }
    println!("{}", "-".repeat(82));
    println!(
        "Calibrated Stockfish UCI_Elo Rating (MLE): {:.0} Elo (± {:.0} Elo, 95% CI)\n",
        mle_elo, ci95
    );

    let mut json_rows = Vec::new();
    for r in &results {
        let total = (r.wins + r.draws + r.losses) as f64;
        let pct = ((r.wins as f64 + 0.5 * r.draws as f64) / total) * 100.0;
        json_rows.push(format!(
            "    {{\"opponent\": \"{}\", \"anchor_elo\": {}, \"wins\": {}, \"draws\": {}, \"losses\": {}, \"score_pct\": {:.1}, \"avg_depth\": {:.2}, \"avg_nodes\": {:.1}, \"sample_win\": {:?}}}",
            r.name,
            r.anchor_elo.map(|x| format!("{:.0}", x)).unwrap_or_else(|| "null".to_string()),
            r.wins,
            r.draws,
            r.losses,
            pct,
            r.avg_depth,
            r.avg_nodes,
            r.sample_game
        ));
    }
    let json = format!(
        "{{\n  \"estimated_uci_elo\": {:.0},\n  \"ci95\": {:.0},\n  \"cu_budget\": {},\n  \"games_total\": {},\n  \"matches\": [\n{}\n  ]\n}}\n",
        mle_elo,
        ci95,
        DEFAULT_CU_BUDGET,
        results.iter().map(|r| r.wins + r.draws + r.losses).sum::<u32>(),
        json_rows.join(",\n")
    );
    fs::write(out_json, json).expect("write tournament json");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 5 && args[1] == "gen-data" {
        let count: usize = args[4].parse().unwrap();
        gen_legal_dataset(&args[2], &args[3], count);
    } else if args.len() >= 5 && args[1] == "tournament" {
        let ob: i32 = args[3].parse().unwrap();
        run_tournament(&args[2], ob, &args[4]);
    } else {
        eprintln!("Usage:\n  chess_arena gen-data <teacher.bin> <out.bin> <count>\n  chess_arena tournament <student_payload.bin> <output_bias> <out.json>");
        std::process::exit(1);
    }
}
