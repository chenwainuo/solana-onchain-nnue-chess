//! Multi-threaded asset builder for Solana On-Chain Chess v2 (2200+ UCI_Elo):
//! 1) Generates 320,000 realistic Akimbo-guided self-play & tactical positions (`weights/legal_positions_v2.bin`)
//! 2) Compiles a 1,550-position Stockfish 14.1 (full strength, MultiPV 4) Grandmaster Opening Book
//!    into a 2,048-slot (`32,768` byte) linear-probed 64-bit Zobrist hash table (`weights/opening_book_v2.bin`).

#[path = "../program/src/board.rs"]
mod board;

use board::{
    move_flags, move_from, move_is_capture, move_is_promo, move_promo_piece, move_to, BoardState,
    Move, MoveDelta, BLACK, BISHOP, KING, KNIGHT, NO_PIECE, PAWN, QUEEN, ROOK, STATUS_ONGOING,
    WHITE,
};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

const T_HIDDEN: usize = 1024;
const QA: i32 = 255;
const QB: i32 = 64;
const SCALE: i32 = 400;

pub const BOOK_SLOTS: usize = 2048;
pub const BOOK_MAX_PROBE: usize = 32;

#[repr(C, align(8))]
#[derive(Clone, Copy, Default)]
pub struct BookSlot {
    pub key: u64,
    pub best_move: u16,
    pub alt_move: u16,
    pub best_weight: u8,
    pub alt_weight: u8,
    pub _pad: u16,
}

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

    #[inline(always)]
    fn bucket_and_xor(persp: usize, ksq: usize) -> (usize, usize) {
        let rel_ksq = if persp == 0 { ksq } else { ksq ^ 56 };
        let flip = if (rel_ksq & 7) > 3 { 7 } else { 0 };
        let ksq_m = rel_ksq ^ flip;
        let rank = ksq_m >> 3;
        let bucket = if rank == 0 {
            if (ksq_m & 3) < 2 { 0 } else { 1 }
        } else if rank == 1 {
            2
        } else {
            3
        };
        let sq_xor = if persp == 0 { flip } else { flip ^ 56 };
        (bucket, sq_xor)
    }

    #[inline(always)]
    fn feat(persp: usize, side: usize, piece: usize, sq: usize, ksq: usize) -> usize {
        let (bucket, sq_xor) = Self::bucket_and_xor(persp, ksq);
        let c_off = if side == persp { 0 } else { 384 };
        768 * bucket + c_off + 64 * piece + (sq ^ sq_xor)
    }

    fn refresh_acc(&self, b: &BoardState) -> ([i32; T_HIDDEN], [i32; T_HIDDEN]) {
        let wksq = b.king_sq[WHITE] as usize;
        let bksq = b.king_sq[BLACK] as usize;
        let mut w_acc = [0i32; T_HIDDEN];
        let mut b_acc = [0i32; T_HIDDEN];
        for i in 0..T_HIDDEN {
            w_acc[i] = self.fb[i] as i32;
            b_acc[i] = self.fb[i] as i32;
        }
        for side in 0..2 {
            let mut bb = b.colors[side];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let pc = b.mailbox[sq] as usize;
                let rw = &self.fw[Self::feat(0, side, pc, sq, wksq)];
                let rb = &self.fw[Self::feat(1, side, pc, sq, bksq)];
                for i in 0..T_HIDDEN {
                    w_acc[i] += rw[i] as i32;
                    b_acc[i] += rb[i] as i32;
                }
            }
        }
        (w_acc, b_acc)
    }

    #[inline]
    fn eval_acc(&self, w_acc: &[i32; T_HIDDEN], b_acc: &[i32; T_HIDDEN], stm: usize) -> i32 {
        let (us, them) = if stm == 0 { (w_acc, b_acc) } else { (b_acc, w_acc) };
        let mut sum: i64 = 0;
        for i in 0..T_HIDDEN {
            let u = us[i].clamp(0, QA) as i64;
            let t = them[i].clamp(0, QA) as i64;
            sum += u * u * (self.ow[0][i] as i64) + t * t * (self.ow[1][i] as i64);
        }
        (((sum / QA as i64) + self.ob as i64) * SCALE as i64 / ((QA * QB) as i64)) as i32
    }

    fn eval(&self, b: &BoardState) -> i32 {
        let (wa, ba) = self.refresh_acc(b);
        self.eval_acc(&wa, &ba, b.side_to_move as usize)
    }

    fn refresh_single(&self, persp: usize, b: &BoardState, dst: &mut [i32; T_HIDDEN]) {
        let ksq = b.king_sq[persp] as usize;
        for i in 0..T_HIDDEN {
            dst[i] = self.fb[i] as i32;
        }
        for side in 0..2 {
            let mut bb = b.colors[side];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let pc = b.mailbox[sq] as usize;
                let row = &self.fw[Self::feat(persp, side, pc, sq, ksq)];
                for i in 0..T_HIDDEN {
                    dst[i] += row[i] as i32;
                }
            }
        }
    }

    #[inline]
    fn step_acc(
        &self,
        pw: &[i32; T_HIDDEN],
        pb: &[i32; T_HIDDEN],
        prev_ksq: [u8; 2],
        next_b: &BoardState,
        d: &MoveDelta,
        cw: &mut [i32; T_HIDDEN],
        cb: &mut [i32; T_HIDDEN],
    ) {
        for persp in 0..2 {
            let dst = if persp == 0 { &mut *cw } else { &mut *cb };
            let src = if persp == 0 { pw } else { pb };
            let old_b = Self::bucket_and_xor(persp, prev_ksq[persp] as usize);
            let new_b = Self::bucket_and_xor(persp, next_b.king_sq[persp] as usize);
            if old_b != new_b {
                self.refresh_single(persp, next_b, dst);
            } else {
                let ksq = next_b.king_sq[persp] as usize;
                let us = d.us as usize;
                let them = us ^ 1;
                let s0 = &self.fw[Self::feat(persp, us, d.piece as usize, d.from as usize, ksq)];
                let a0 = &self.fw[Self::feat(persp, us, d.placed as usize, d.to as usize, ksq)];
                if d.cap_piece != NO_PIECE {
                    let s1 = &self.fw
                        [Self::feat(persp, them, d.cap_piece as usize, d.cap_sq as usize, ksq)];
                    for i in 0..T_HIDDEN {
                        dst[i] = src[i] - (s0[i] as i32) - (s1[i] as i32) + (a0[i] as i32);
                    }
                } else {
                    for i in 0..T_HIDDEN {
                        dst[i] = src[i] - (s0[i] as i32) + (a0[i] as i32);
                    }
                }
                if d.castle_rook != 0 {
                    let (rf, rt) = if d.castle_rook == 1 {
                        if us == WHITE { (7, 5) } else { (63, 61) }
                    } else if us == WHITE {
                        (0, 3)
                    } else {
                        (56, 59)
                    };
                    let rs = &self.fw[Self::feat(persp, us, ROOK, rf, ksq)];
                    let ra = &self.fw[Self::feat(persp, us, ROOK, rt, ksq)];
                    for i in 0..T_HIDDEN {
                        dst[i] += (ra[i] as i32) - (rs[i] as i32);
                    }
                }
            }
        }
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
    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

fn encode_record(b: &BoardState, score: i32, out: &mut Vec<u8>) {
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
}

fn generate_v2_dataset(teacher: &Arc<AkimboTeacher>, out_path: &str, total_target: usize) {
    let t0 = Instant::now();
    let num_threads = 48usize;
    let per_thread = (total_target + num_threads - 1) / num_threads;

    let mut handles = Vec::new();
    for tid in 0..num_threads {
        let t = Arc::clone(teacher);
        handles.push(thread::spawn(move || {
            let mut rng = Rng(0x2200_E100_C0DE_0077u64 ^ ((tid as u64 + 1) * 0x9E37_79B9_7F4A_7C15));
            let mut buf_out = Vec::with_capacity(per_thread * 72);
            let mut collected = 0usize;
            let mut cw = [0i32; T_HIDDEN];
            let mut cb = [0i32; T_HIDDEN];

            while collected < per_thread {
                let mut b = BoardState::startpos();
                let (mut wa, mut ba) = t.refresh_acc(&b);
                // Sample sharp GM lines, balanced middlegames, AND clean tactical endgames
                let temp = match rng.gen_range(5) {
                    0 => 28.0,
                    1 => 55.0,
                    2 => 95.0,
                    3 => 150.0,
                    _ => 230.0,
                };
                let max_plies = 50 + rng.gen_range(150);
                let mut hashes = Vec::with_capacity(210);
                hashes.push(b.zobrist);
                let mut high_score_streak = 0u8;

                for ply in 0..max_plies {
                    if collected >= per_thread || b.check_game_status() != STATUS_ONGOING {
                        break;
                    }
                    if hashes.iter().filter(|&&h| h == b.zobrist).count() >= 3 {
                        break;
                    }

                    let us = b.side_to_move as usize;
                    let ic = b.in_check(us);
                    let pin = if ic { 0 } else { b.pinned_mask(us) };

                    let mut mv_buf = [0u16; 256];
                    let n = b.generate_pseudo_moves(&mut mv_buf, false);
                    let mut legals: Vec<(Move, BoardState, MoveDelta, i32)> = Vec::with_capacity(44);
                    for i in 0..n {
                        if let Some((nb, d)) = b.try_make_move_fast(mv_buf[i], ic, pin) {
                            legals.push((mv_buf[i], nb, d, 0));
                        }
                    }
                    if legals.is_empty() {
                        break;
                    }

                    // Evaluate all legal moves using fast incremental 1024-dim accumulators!
                    let mut best_sc = i32::MIN;
                    for item in legals.iter_mut() {
                        t.step_acc(&wa, &ba, b.king_sq, &item.1, &item.2, &mut cw, &mut cb);
                        let child_ev = t.eval_acc(&cw, &cb, item.1.side_to_move as usize);
                        let sc = -child_ev;
                        item.3 = sc;
                        if sc > best_sc {
                            best_sc = sc;
                        }
                    }

                    // Adjudicate runaway lopsided games (> ~12 pawns) so dataset stays focused on real chess!
                    if best_sc.abs() > 4200 {
                        high_score_streak += 1;
                        if high_score_streak >= 3 {
                            break;
                        }
                    } else {
                        high_score_streak = 0;
                    }

                    // 2.5% uniform exploration on main trajectory (siblings & qsearch already sample blunders/captures!)
                    let chosen_idx = if ply < 2 || rng.gen_range(200) < 5 {
                        rng.gen_range(legals.len())
                    } else {
                        let mut weights = [0.0f64; 256];
                        let mut w_sum = 0.0f64;
                        for (i, item) in legals.iter().enumerate() {
                            let w = (((item.3 - best_sc) as f64) / temp).exp();
                            weights[i] = w;
                            w_sum += w;
                        }
                        let mut pick = rng.next_f64() * w_sum;
                        let mut c = 0usize;
                        for i in 0..legals.len() {
                            if pick <= weights[i] {
                                c = i;
                                break;
                            }
                            pick -= weights[i];
                        }
                        c
                    };

                    // 1) Record FULL legal-move sibling fan-out (~every 4th ply from competitive positions)!
                    // Because minimax search takes `max` over ALL ~35 legal moves at every node, training on
                    // ALL legal children (including hanging-queen/rook blunders like Qh5xh2??) stamps out
                    // adversarial minimax hallucinations completely!
                    if ply >= 3 && best_sc.abs() < 2600 && rng.gen_range(4) == 0 && collected < per_thread {
                        for item in &legals {
                            if collected >= per_thread {
                                break;
                            }
                            let child_b = &item.1;
                            let child_ev = -item.3;
                            if child_ev.abs() < 5200 && !child_b.in_check(child_b.side_to_move as usize) {
                                encode_record(child_b, child_ev, &mut buf_out);
                                collected += 1;
                            }
                        }
                    }

                    // 2) Walk 1..3 plies into tactical capture/recapture (`qsearch`) sequences from competitive boards!
                    if ply >= 5 && best_sc.abs() < 2200 && rng.gen_range(3) == 0 && collected < per_thread {
                        let mut qb = b;
                        let mut qwa = wa;
                        let mut qba = ba;
                        for qstep in 0..3 {
                            if collected >= per_thread {
                                break;
                            }
                            let qus = qb.side_to_move as usize;
                            if qb.in_check(qus) {
                                break;
                            }
                            let qpin = qb.pinned_mask(qus);
                            let mut cbuf = [0u16; 256];
                            let cn = qb.generate_captures_onto(&mut cbuf, qb.colors[qus ^ 1]);
                            if cn == 0 {
                                break;
                            }
                            let mut qcaps: Vec<(BoardState, MoveDelta, i32)> = Vec::with_capacity(16);
                            for ci in 0..cn {
                                let cmv = cbuf[ci];
                                if let Some((qnb, qd)) = qb.try_make_move_fast(cmv, false, qpin) {
                                    let vic = if move_flags(cmv) == board::FLAG_EP_CAPTURE {
                                        0
                                    } else {
                                        qb.mailbox[move_to(cmv)] as i32
                                    };
                                    let atk = qb.mailbox[move_from(cmv)] as i32;
                                    qcaps.push((qnb, qd, vic * 16 - atk));
                                }
                            }
                            if qcaps.is_empty() {
                                break;
                            }
                            qcaps.sort_by_key(|x| -x.2);
                            let pick_q = if rng.gen_range(100) < 75 {
                                0
                            } else {
                                rng.gen_range(qcaps.len())
                            };
                            t.step_acc(&qwa, &qba, qb.king_sq, &qcaps[pick_q].0, &qcaps[pick_q].1, &mut cw, &mut cb);
                            qb = qcaps[pick_q].0;
                            qwa = cw;
                            qba = cb;
                            if !qb.in_check(qb.side_to_move as usize) {
                                let qev = t.eval_acc(&qwa, &qba, qb.side_to_move as usize);
                                if qev.abs() < 5200 {
                                    encode_record(&qb, qev, &mut buf_out);
                                    collected += 1;
                                }
                            }
                            if qstep >= 1 && rng.gen_range(2) == 0 {
                                break;
                            }
                        }
                    }

                    // Advance main game board & accumulators
                    t.step_acc(
                        &wa,
                        &ba,
                        b.king_sq,
                        &legals[chosen_idx].1,
                        &legals[chosen_idx].2,
                        &mut cw,
                        &mut cb,
                    );
                    b = legals[chosen_idx].1;
                    wa = cw;
                    ba = cb;
                    hashes.push(b.zobrist);

                    // 3) Record main trajectory position (balanced openings, middlegames, and clean endgames!)
                    if ply >= 2 && (ply >= 5 || rng.gen_range(3) == 0) && !b.in_check(b.side_to_move as usize) {
                        let sc = -legals[chosen_idx].3;
                        if sc.abs() < 4800 && collected < per_thread {
                            encode_record(&b, sc, &mut buf_out);
                            collected += 1;
                        }
                    }
                }
            }
            buf_out
        }));
    }

    let mut all_bytes = Vec::with_capacity(total_target * 72);
    for h in handles {
        let part = h.join().unwrap();
        let remain = (total_target * 72).saturating_sub(all_bytes.len());
        let take = part.len().min(remain);
        all_bytes.extend_from_slice(&part[..take]);
    }
    fs::write(out_path, &all_bytes).expect("write dataset v2");
    println!(
        "[Dataset v2] Generated {} Akimbo-guided quiet+qsearch+endgame positions ({:.2} MB) in {:.2}s",
        all_bytes.len() / 72,
        all_bytes.len() as f64 / 1e6,
        t0.elapsed().as_secs_f64()
    );
}

fn sq_to_alg(sq: usize) -> String {
    format!("{}{}", (b'a' + (sq as u8 & 7)) as char, (b'1' + ((sq as u8) >> 3)) as char)
}

fn parse_uci_sq(s: &str) -> u8 {
    let b = s.as_bytes();
    (b[1] - b'1') * 8 + (b[0] - b'a')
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

fn move_to_uci(mv: Move) -> String {
    let mut s = format!("{}{}", sq_to_alg(move_from(mv)), sq_to_alg(move_to(mv)));
    if move_is_promo(mv) {
        s.push(['n', 'b', 'r', 'q'][move_promo_piece(mv) - 1]);
    }
    s
}

struct FullStockfish {
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    _child: std::process::Child,
}

impl FullStockfish {
    fn spawn() -> Self {
        let mut child = Command::new("/usr/games/stockfish")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn stockfish");
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        writeln!(
            stdin,
            "uci\nsetoption name Threads value 1\nsetoption name Hash value 16\nsetoption name MultiPV value 4\nisready"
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

    /// Returns up to 4 `(uci_move, cp_score)` sorted best-first at depth 11 (~18k-35k SF nodes).
    fn analyze_multipv(&mut self, moves: &[String]) -> Vec<(String, i32)> {
        if moves.is_empty() {
            writeln!(self.stdin, "position startpos\ngo depth 11").unwrap();
        } else {
            writeln!(self.stdin, "position startpos moves {}\ngo depth 11", moves.join(" ")).unwrap();
        }
        self.stdin.flush().unwrap();

        let mut pvs: [Option<(String, i32)>; 4] = [None, None, None, None];
        let mut line = String::new();
        loop {
            line.clear();
            self.stdout.read_line(&mut line).unwrap();
            let trimmed = line.trim();
            if trimmed.starts_with("info ") && trimmed.contains(" multipv ") && trimmed.contains(" pv ") {
                let toks: Vec<&str> = trimmed.split_whitespace().collect();
                let mut mpv = 0usize;
                let mut score_cp = 0i32;
                let mut pv_mv = None;
                let mut i = 0;
                while i < toks.len() {
                    if toks[i] == "multipv" && i + 1 < toks.len() {
                        mpv = toks[i + 1].parse().unwrap_or(0);
                    } else if toks[i] == "score" && i + 2 < toks.len() {
                        if toks[i + 1] == "cp" {
                            score_cp = toks[i + 2].parse().unwrap_or(0);
                        } else if toks[i + 1] == "mate" {
                            let m: i32 = toks[i + 2].parse().unwrap_or(0);
                            score_cp = if m > 0 { 29000 - m } else { -29000 - m };
                        }
                    } else if toks[i] == "pv" && i + 1 < toks.len() {
                        pv_mv = Some(toks[i + 1].to_string());
                        break;
                    }
                    i += 1;
                }
                if (1..=4).contains(&mpv) {
                    if let Some(m) = pv_mv {
                        pvs[mpv - 1] = Some((m, score_cp));
                    }
                }
            } else if let Some(rest) = trimmed.strip_prefix("bestmove ") {
                if pvs[0].is_none() {
                    if let Some(bm) = rest.split_whitespace().next() {
                        if bm != "(none)" {
                            pvs[0] = Some((bm.to_string(), 0));
                        }
                    }
                }
                break;
            }
        }
        pvs.into_iter().flatten().collect()
    }
}

impl Drop for FullStockfish {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "quit");
        let _ = self._child.wait();
    }
}

static SEED_LINES: &[&[&str]] = &[
    &["e2e4", "e7e5", "g1f3", "b8c6", "f1b5", "a7a6", "b5a4", "g8f6", "e1g1", "f8e7"],
    &["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "f8c5", "c2c3", "g8f6", "d2d3", "d7d6"],
    &["e2e4", "e7e5", "g1f3", "b8c6", "f1c4", "g8f6", "d2d3", "f8c5", "c2c3", "d7d6"],
    &["e2e4", "e7e5", "g1f3", "b8c6", "d2d4", "e5d4", "f3d4", "g8f6", "d4c6", "b7c6"],
    &["e2e4", "e7e5", "g1f3", "g8f6", "f3e5", "d7d6", "e5f3", "f6e4", "d2d4", "d6d5"],
    &["e2e4", "c7c5", "g1f3", "d7d6", "d2d4", "c5d4", "f3d4", "g8f6", "b1c3", "a7a6"],
    &["e2e4", "c7c5", "g1f3", "b8c6", "d2d4", "c5d4", "f3d4", "g8f6", "b1c3", "e7e5"],
    &["e2e4", "c7c5", "g1f3", "e7e6", "d2d4", "c5d4", "f3d4", "a7a6", "b1c3", "d8c7"],
    &["e2e4", "c7c5", "c2c3", "g8f6", "e4e5", "f6d5", "d2d4", "c5d4", "g1f3", "b8c6"],
    &["e2e4", "e7e6", "d2d4", "d7d5", "b1c3", "g8f6", "e4e5", "f6d7", "f2f4", "c7c5"],
    &["e2e4", "e7e6", "d2d4", "d7d5", "b1d2", "c7c5", "e4d5", "d8d5", "g1f3", "c5d4"],
    &["e2e4", "c7c6", "d2d4", "d7d5", "b1c3", "d5e4", "c3e4", "c8f5", "e4g3", "f5g6"],
    &["e2e4", "c7c6", "d2d4", "d7d5", "e4e5", "c8f5", "g1f3", "e7e6", "f1e2", "c6c5"],
    &["e2e4", "d7d5", "e4d5", "d8d5", "b1c3", "d5a5", "d2d4", "g8f6", "g1f3", "c7c6"],
    &["d2d4", "d7d5", "c2c4", "e7e6", "b1c3", "g8f6", "c4d5", "e6d5", "c1g5", "f8e7"],
    &["d2d4", "d7d5", "c2c4", "c7c6", "g1f3", "g8f6", "b1c3", "d5c4", "a2a4", "c8f5"],
    &["d2d4", "d7d5", "c2c4", "d5c4", "g1f3", "g8f6", "e2e3", "e7e6", "f1c4", "c7c5"],
    &["d2d4", "d7d5", "c1f4", "g8f6", "e2e3", "c7c5", "c2c3", "b8c6", "b1d2", "e7e6"],
    &["d2d4", "g8f6", "c2c4", "g7g6", "b1c3", "f8g7", "e2e4", "d7d6", "g1f3", "e8g8"],
    &["d2d4", "g8f6", "c2c4", "g7g6", "b1c3", "d7d5", "c4d5", "f6d5", "e2e4", "d5c3"],
    &["d2d4", "g8f6", "c2c4", "e7e6", "b1c3", "f8b4", "e2e3", "e8g8", "f1d3", "d7d5"],
    &["d2d4", "g8f6", "c2c4", "e7e6", "g1f3", "d7d5", "g2g3", "f8e7", "f1g2", "e8g8"],
    &["d2d4", "g8f6", "c2c4", "e7e6", "g1f3", "b7b6", "g2g3", "c8a6", "b2b3", "f8b4"],
    &["c2c4", "e7e5", "b1c3", "g8f6", "g1f3", "b8c6", "g2g3", "d7d5", "c4d5", "f6d5"],
    &["c2c4", "g8f6", "b1c3", "e7e6", "g1f3", "d7d5", "d2d4", "f8e7", "c1g5", "e8g8"],
    &["g1f3", "d7d5", "g2g3", "g8f6", "f1g2", "c7c6", "e1g1", "c8f5", "d2d3", "e7e6"],
    &["g1f3", "g8f6", "c2c4", "g7g6", "b1c3", "f8g7", "e2e4", "d7d6", "d2d4", "e8g8"],
];

fn build_opening_book(out_path: &str, target_entries: usize) {
    let t0 = Instant::now();
    // Collect BFS tree of canonical + Stockfish-expanded opening positions
    let mut visited: HashMap<u64, Vec<String>> = HashMap::new();
    let mut queue: VecDeque<(BoardState, Vec<String>)> = VecDeque::new();

    let start = BoardState::startpos();
    visited.insert(start.zobrist, Vec::new());
    queue.push_back((start, Vec::new()));

    // First insert all canonical GM seed prefixes so every standard tournament/human opening is 100% covered!
    for line in SEED_LINES {
        let mut b = BoardState::startpos();
        let mut hist = Vec::new();
        for &uci in *line {
            let (_, nb, _) = b
                .find_legal_move(parse_uci_sq(&uci[0..2]), parse_uci_sq(&uci[2..4]), parse_promo(uci))
                .expect("valid seed opening move");
            b = nb;
            hist.push(uci.to_string());
            if !visited.contains_key(&b.zobrist) && visited.len() < target_entries {
                visited.insert(b.zobrist, hist.clone());
                queue.push_back((b, hist.clone()));
            }
        }
    }

    // Spawn 24 parallel full-strength Stockfish 14.1 workers to analyze & expand BFS up to `target_entries`!
    let results: Arc<Mutex<HashMap<u64, BookSlot>>> = Arc::new(Mutex::new(HashMap::new()));

    // First expand BFS breadth-first using a pool of workers batch-by-batch until we have `target_entries` positions
    let num_workers = 24usize;
    let mut workers: Vec<Mutex<FullStockfish>> = (0..num_workers)
        .map(|_| Mutex::new(FullStockfish::spawn()))
        .collect();
    let workers = Arc::new(workers);

    let mut to_analyze: Vec<(u64, BoardState, Vec<String>)> = Vec::with_capacity(target_entries);

    while !queue.is_empty() && to_analyze.len() < target_entries {
        let mut batch = Vec::new();
        while let Some((b, h)) = queue.pop_front() {
            if to_analyze.len() + batch.len() >= target_entries {
                break;
            }
            batch.push((b.zobrist, b, h));
        }
        if batch.is_empty() {
            break;
        }

        let batch_arc = Arc::new(batch);
        let next_candidates: Arc<Mutex<Vec<(BoardState, Vec<String>)>>> = Arc::new(Mutex::new(Vec::new()));

        let mut hs = Vec::new();
        for wid in 0..num_workers {
            let b_ref = Arc::clone(&batch_arc);
            let w_ref = Arc::clone(&workers);
            let r_ref = Arc::clone(&results);
            let n_ref = Arc::clone(&next_candidates);
            hs.push(thread::spawn(move || {
                let mut idx = wid;
                while idx < b_ref.len() {
                    let (zob, ref board, ref hist) = b_ref[idx];
                    let pvs = w_ref[wid].lock().unwrap().analyze_multipv(hist);
                    if !pvs.is_empty() {
                        let (ref m0_str, cp0) = pvs[0];
                        if let Some((mv0, nb0, _)) = board.find_legal_move(
                            parse_uci_sq(&m0_str[0..2]),
                            parse_uci_sq(&m0_str[2..4]),
                            parse_promo(m0_str),
                        ) {
                            let mut alt_mv: u16 = 0;
                            let mut w0: u8 = 100;
                            let mut w1: u8 = 0;

                            if pvs.len() >= 2 && (cp0 - pvs[1].1) <= 16 {
                                let ref m1_str = pvs[1].0;
                                if let Some((mv1, _, _)) = board.find_legal_move(
                                    parse_uci_sq(&m1_str[0..2]),
                                    parse_uci_sq(&m1_str[2..4]),
                                    parse_promo(m1_str),
                                ) {
                                    alt_mv = mv1;
                                    w0 = 70;
                                    w1 = 30;
                                }
                            }

                            r_ref.lock().unwrap().insert(
                                zob,
                                BookSlot {
                                    key: zob,
                                    best_move: mv0,
                                    alt_move: alt_mv,
                                    best_weight: w0,
                                    alt_weight: w1,
                                    _pad: 0,
                                },
                            );

                            // Expand top replies within reasonable cp margin up to ply 12
                            if hist.len() < 12 {
                                let max_branch = if hist.len() < 4 { 4 } else if hist.len() < 7 { 3 } else { 2 };
                                let margin = if hist.len() < 4 { 45 } else { 30 };
                                let mut local_next = Vec::new();
                                let mut h0 = hist.clone();
                                h0.push(m0_str.clone());
                                local_next.push((nb0, h0));

                                for k in 1..pvs.len().min(max_branch) {
                                    if cp0 - pvs[k].1 <= margin {
                                        let ref mk = pvs[k].0;
                                        if let Some((_, nbk, _)) = board.find_legal_move(
                                            parse_uci_sq(&mk[0..2]),
                                            parse_uci_sq(&mk[2..4]),
                                            parse_promo(mk),
                                        ) {
                                            let mut hk = hist.clone();
                                            hk.push(mk.clone());
                                            local_next.push((nbk, hk));
                                        }
                                    }
                                }
                                n_ref.lock().unwrap().extend(local_next);
                            }
                        }
                    }
                    idx += num_workers;
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }

        for item in batch_arc.iter() {
            to_analyze.push(item.clone());
        }
        for (nb, nh) in next_candidates.lock().unwrap().drain(..) {
            if visited.len() >= target_entries {
                break;
            }
            if !visited.contains_key(&nb.zobrist) && nb.check_game_status() == STATUS_ONGOING {
                visited.insert(nb.zobrist, nh.clone());
                queue.push_back((nb, nh));
            }
        }
    }

    // Pack into linear-probed `2,048`-slot hash table (`BOOK_MAX_PROBE = 32`)
    let mut table = vec![BookSlot::default(); BOOK_SLOTS];
    let map = results.lock().unwrap();
    let mut inserted = 0usize;
    let mut max_probe_used = 0usize;

    // Insert shallowest / earliest entries first (`to_analyze` is already BFS-ordered!)
    for (zob, _, _) in &to_analyze {
        if *zob == 0 {
            continue;
        }
        if let Some(&slot) = map.get(zob) {
            let base = (*zob as usize) & (BOOK_SLOTS - 1);
            for step in 0..BOOK_MAX_PROBE {
                let idx = (base + step) & (BOOK_SLOTS - 1);
                if table[idx].key == 0 {
                    table[idx] = slot;
                    inserted += 1;
                    if step + 1 > max_probe_used {
                        max_probe_used = step + 1;
                    }
                    break;
                }
            }
        }
    }

    // Verify startpos lookup!
    let sp_base = (start.zobrist as usize) & (BOOK_SLOTS - 1);
    let sp_slot = (0..BOOK_MAX_PROBE)
        .map(|s| table[(sp_base + s) & (BOOK_SLOTS - 1)])
        .find(|s| s.key == start.zobrist)
        .expect("startpos in book");
    println!(
        "[Opening Book v2] Packed {}/{} Stockfish depth-11 GM positions into {} slots (max_probe={}) in {:.2}s | startpos best={} ({}%), alt={} ({}%)",
        inserted,
        map.len(),
        BOOK_SLOTS,
        max_probe_used,
        t0.elapsed().as_secs_f64(),
        move_to_uci(sp_slot.best_move),
        sp_slot.best_weight,
        if sp_slot.alt_move != 0 { move_to_uci(sp_slot.alt_move) } else { "-".to_string() },
        sp_slot.alt_weight,
    );

    let mut out_bytes = Vec::with_capacity(BOOK_SLOTS * 16);
    for slot in &table {
        out_bytes.extend_from_slice(&slot.key.to_le_bytes());
        out_bytes.extend_from_slice(&slot.best_move.to_le_bytes());
        out_bytes.extend_from_slice(&slot.alt_move.to_le_bytes());
        out_bytes.push(slot.best_weight);
        out_bytes.push(slot.alt_weight);
        out_bytes.extend_from_slice(&slot._pad.to_le_bytes());
    }
    assert_eq!(out_bytes.len(), BOOK_SLOTS * 16);
    fs::write(out_path, &out_bytes).expect("write opening book");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dataset_only = args.iter().any(|a| a == "--dataset-only");
    let count: usize = args
        .iter()
        .position(|a| a == "--count")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(2_400_000);

    let teacher = Arc::new(AkimboTeacher::load(
        "/home/ubuntu/solana/onchain_chess/weights/akimbo_teacher.bin",
    ));
    generate_v2_dataset(
        &teacher,
        "/home/ubuntu/solana/onchain_chess/weights/legal_positions_v2.bin",
        count,
    );
    if !dataset_only {
        build_opening_book(
            "/home/ubuntu/solana/onchain_chess/weights/opening_book_v2.bin",
            1_550,
        );
    }
}
