//! Native Elo Arena executing the EXACT on-chain Pinocchio v2 sBPF engine (`board.rs`, `nnue.rs`, `search.rs`)
//! across Effort Levels (`1 Tx`, `5 Tx`, `12 Tx`, `16 Tx`) against Stockfish 14.1 (`UCI_Elo 1500..2200`).

#![allow(dead_code, unexpected_cfgs)]

#[path = "../../program/src/board.rs"]
mod board;
#[path = "../../program/src/nnue.rs"]
mod nnue;
#[path = "../../program/src/search.rs"]
mod search;

use board::{
    move_from, move_is_promo, move_promo_piece, move_to, BoardState, Move, BLACK, KNIGHT,
    QUEEN, ROOK, STATUS_BLACK_WINS, STATUS_ONGOING, STATUS_WHITE_WINS, WHITE,
};
use nnue::{
    apply_move_delta_in_place, refresh_accumulator, Accumulator, NnueWeightsAccount,
    WEIGHTS_ACCOUNT_LEN, WEIGHTS_MAGIC,
};
use search::{
    begin_turn_search, run_search_chunk, EvalCacheEntry, HistoryTable, PersistentSearchState,
    SearchWorkspace, TtEntry, BOOK_DEPTH_FLAG, EVAL_CACHE_SIZE, MAX_PLY, TT_SIZE,
};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

const PLAY_MOVE_CU_BUDGET: u64 = 1_200_000;
const SEARCH_STEP_CU_BUDGET: u64 = 1_250_000;

fn sq_to_alg(sq: usize) -> String {
    format!("{}{}", (b'a' + (sq as u8 & 7)) as char, (b'1' + ((sq as u8) >> 3)) as char)
}

fn move_to_uci(mv: Move) -> String {
    let mut s = format!("{}{}", sq_to_alg(move_from(mv)), sq_to_alg(move_to(mv)));
    if move_is_promo(mv) {
        let ch = match move_promo_piece(mv) {
            KNIGHT => 'n',
            board::BISHOP => 'b',
            ROOK => 'r',
            _ => 'q',
        };
        s.push(ch);
    }
    s
}

fn parse_uci_sq(s: &str) -> u8 {
    let bytes = s.as_bytes();
    (bytes[1] - b'1') * 8 + (bytes[0] - b'a')
}

fn parse_promo(s: &str) -> u8 {
    if s.len() < 5 {
        return 0;
    }
    match s.as_bytes()[4] {
        b'n' | b'N' => KNIGHT as u8,
        b'b' | b'B' => board::BISHOP as u8,
        b'r' | b'R' => ROOK as u8,
        _ => QUEEN as u8,
    }
}

fn load_v2_weights(payload_path: &str, output_bias: i32) -> Box<NnueWeightsAccount> {
    let payload = fs::read(payload_path).expect("read v2 payload");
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

struct SimGame {
    board: BoardState,
    acc: Accumulator,
    acc_stack: [Accumulator; MAX_PLY + 1],
    eval_cache: [EvalCacheEntry; EVAL_CACHE_SIZE],
    hash_history: [u64; 32],
    history_len: usize,
    search: PersistentSearchState,
    history_table: HistoryTable,
    tt: [TtEntry; TT_SIZE],
}

impl SimGame {
    fn new_boxed(weights: &NnueWeightsAccount) -> Box<Self> {
        let mut g = Box::new(unsafe { core::mem::zeroed::<Self>() });
        g.board = BoardState::startpos();
        refresh_accumulator(&g.board, weights, &mut g.acc);
        g.hash_history[0] = g.board.zobrist;
        g.history_len = 1;
        g
    }

    fn push_hash(&mut self, z: u64) {
        if self.history_len < 32 {
            self.hash_history[self.history_len] = z;
            self.history_len += 1;
        } else {
            for i in 0..31 {
                self.hash_history[i] = self.hash_history[i + 1];
            }
            self.hash_history[31] = z;
        }
    }

    fn apply_uci(&mut self, uci: &str, weights: &NnueWeightsAccount) {
        let (mv, _, _) = self
            .board
            .find_legal_move(parse_uci_sq(&uci[0..2]), parse_uci_sq(&uci[2..4]), parse_promo(uci))
            .unwrap_or_else(|| panic!("Illegal move {}", uci));
        let us = self.board.side_to_move as usize;
        let ic = self.board.in_check(us);
        let pin = if ic { 0 } else { self.board.pinned_mask(us) };
        let prev_ksq = self.board.king_sq;
        let (nb, mdelta) = self.board.try_make_move_fast(mv, ic, pin).unwrap();
        self.board = nb;
        apply_move_delta_in_place(&mut self.acc, prev_ksq, &self.board, &mdelta, weights);
        if self.board.halfmove == 0 {
            self.history_len = 0;
        }
        self.push_hash(self.board.zobrist);
    }

    /// Runs the exact on-chain multi-tx turn (`begin_turn_search` + 1..effort_txs `run_search_chunk` calls).
    fn play_onchain_turn(
        &mut self,
        ws: &mut SearchWorkspace,
        weights: &NnueWeightsAccount,
        effort_txs: u8,
        seed: u64,
    ) -> (Move, u8, u32, u8) {
        if let Some(imm) = begin_turn_search(
            ws,
            &mut self.acc_stack,
            &self.board,
            &self.acc,
            weights,
            &self.tt,
            &mut self.history_table,
            &mut self.search,
            effort_txs,
            seed,
        ) {
            return (imm.best_move, imm.depth, imm.nodes, 1);
        }

        let mut done = run_search_chunk(
            ws,
            &mut self.acc_stack,
            &mut self.eval_cache,
            &self.board,
            &self.acc,
            weights,
            &self.hash_history,
            self.history_len,
            &mut self.tt,
            &mut self.history_table,
            &mut self.search,
            PLAY_MOVE_CU_BUDGET,
        );
        while !done {
            done = run_search_chunk(
                ws,
                &mut self.acc_stack,
                &mut self.eval_cache,
                &self.board,
                &self.acc,
                weights,
                &self.hash_history,
                self.history_len,
                &mut self.tt,
                &mut self.history_table,
                &mut self.search,
                SEARCH_STEP_CU_BUDGET,
            );
        }
        self.search.active = 0;
        (
            self.search.best_move,
            self.search.completed_depth.max(1),
            self.search.cum_nodes,
            self.search.txs_done,
        )
    }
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

fn classical_material(b: &BoardState) -> i32 {
    const VALS: [i32; 6] = [100, 320, 330, 500, 950, 0];
    let mut s = 0i32;
    for side in 0..2 {
        let sign = if side == WHITE { 1 } else { -1 };
        let mut bb = b.colors[side];
        while bb != 0 {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            s += sign * VALS[b.mailbox[sq] as usize];
        }
    }
    s
}

// 12 diverse 2-ply opening seeds (24 games per match: White & Black on each seed!)
static SEEDS: &[&[&str]] = &[
    &[],
    &["e2e4", "e7e5"],
    &["e2e4", "c7c5"],
    &["d2d4", "d7d5"],
    &["d2d4", "g8f6"],
    &["e2e4", "e7e6"],
    &["e2e4", "c7c6"],
    &["c2c4", "e7e5"],
    &["g1f3", "d7d5"],
    &["d2d4", "e7e6"],
    &["c2c4", "g8f6"],
    &["e2e4", "d7d5"],
];

struct SeriesResult {
    effort_txs: u8,
    sf_elo: u32,
    wins: u32,
    draws: u32,
    losses: u32,
    avg_search_depth: f64,
    avg_search_nodes: f64,
    book_hits_per_game: f64,
    avg_txs_per_move: f64,
    sample_win: String,
}

fn run_series(effort_txs: u8, sf_elo: u32, pass_seed: u64, weights: &NnueWeightsAccount) -> SeriesResult {
    let mut sf = StockfishProc::spawn(sf_elo);
    let mut ws = Box::new(unsafe { core::mem::zeroed::<SearchWorkspace>() });

    let mut wins = 0u32;
    let mut draws = 0u32;
    let mut losses = 0u32;
    let mut search_depth_sum = 0u64;
    let mut search_nodes_sum = 0u64;
    let mut search_turns = 0u64;
    let mut book_hits = 0u64;
    let mut total_txs = 0u64;
    let mut total_turns = 0u64;
    let mut sample_win = String::new();

    let total_games = (SEEDS.len() * 2) as f64;

    for (s_idx, &seed_moves) in SEEDS.iter().enumerate() {
        for &our_color in &[WHITE, BLACK] {
            sf.new_game();
            let mut game = SimGame::new_boxed(weights);
            let mut uci_hist: Vec<String> = Vec::with_capacity(180);
            let mut full_hashes: Vec<u64> = Vec::with_capacity(180);
            full_hashes.push(game.board.zobrist);

            for &sm in seed_moves {
                game.apply_uci(sm, weights);
                uci_hist.push(sm.to_string());
                full_hashes.push(game.board.zobrist);
            }

            let mut res_for_us = 0i32;
            for ply in 0..190u64 {
                let st = game.board.check_game_status();
                if st != STATUS_ONGOING {
                    res_for_us = match st {
                        STATUS_WHITE_WINS => if our_color == WHITE { 1 } else { -1 },
                        STATUS_BLACK_WINS => if our_color == BLACK { 1 } else { -1 },
                        _ => 0,
                    };
                    break;
                }
                if full_hashes.iter().filter(|&&h| h == game.board.zobrist).count() >= 3 {
                    res_for_us = 0;
                    break;
                }

                let stm = game.board.side_to_move as usize;
                let mv_uci = if stm == our_color {
                    let seed = (pass_seed << 32) ^ ((s_idx as u64) << 16) ^ (ply * 0x9E37_79B9);
                    let (mv, dep, nodes, txs) =
                        game.play_onchain_turn(&mut ws, weights, effort_txs, seed);
                    total_txs += txs as u64;
                    total_turns += 1;
                    if dep == BOOK_DEPTH_FLAG {
                        book_hits += 1;
                    } else {
                        search_depth_sum += dep as u64;
                        search_nodes_sum += nodes as u64;
                        search_turns += 1;
                    }
                    move_to_uci(mv)
                } else {
                    sf.best_move(&uci_hist, 30)
                };

                game.apply_uci(&mv_uci, weights);
                uci_hist.push(mv_uci);
                full_hashes.push(game.board.zobrist);
            }

            if game.board.check_game_status() == STATUS_ONGOING
                && full_hashes.iter().filter(|&&h| h == game.board.zobrist).count() < 3
            {
                let mat_w = classical_material(&game.board);
                let our_mat = if our_color == WHITE { mat_w } else { -mat_w };
                if our_mat >= 650 {
                    res_for_us = 1;
                } else if our_mat <= -650 {
                    res_for_us = -1;
                }
            }

            match res_for_us {
                1 => {
                    wins += 1;
                    if sample_win.is_empty() {
                        sample_win = format!(
                            "SolanaV2({}Tx,{}) beat SF{}: {}",
                            effort_txs,
                            if our_color == WHITE { "White" } else { "Black" },
                            sf_elo,
                            uci_hist.join(" ")
                        );
                    }
                }
                0 => draws += 1,
                _ => losses += 1,
            }
        }
    }

    SeriesResult {
        effort_txs,
        sf_elo,
        wins,
        draws,
        losses,
        avg_search_depth: search_depth_sum as f64 / (search_turns.max(1) as f64),
        avg_search_nodes: search_nodes_sum as f64 / (search_turns.max(1) as f64),
        book_hits_per_game: book_hits as f64 / total_games,
        avg_txs_per_move: total_txs as f64 / (total_turns.max(1) as f64),
        sample_win,
    }
}

fn solve_mle_elo(matches: &[&SeriesResult]) -> (f64, f64) {
    let mut best_elo = 1600.0f64;
    let mut best_ll = f64::NEG_INFINITY;
    for step in 10000..=27000 {
        let e = (step as f64) * 0.1;
        let mut ll = 0.0f64;
        for r in matches {
            let opp = r.sf_elo as f64;
            let p = 1.0 / (1.0 + 10.0f64.powf((opp - e) / 400.0));
            let s = (r.wins as f64) + 0.5 * (r.draws as f64);
            let n = (r.wins + r.draws + r.losses) as f64;
            ll += s * p.ln() + (n - s) * (1.0 - p).ln();
        }
        if ll > best_ll {
            best_ll = ll;
            best_elo = e;
        }
    }
    let k = 10.0f64.ln() / 400.0;
    let mut info = 0.0f64;
    for r in matches {
        let p = 1.0 / (1.0 + 10.0f64.powf((r.sf_elo as f64 - best_elo) / 400.0));
        let n = (r.wins + r.draws + r.losses) as f64;
        info += n * p * (1.0 - p) * k * k;
    }
    (best_elo, if info > 0.0 { 1.96 / info.sqrt() } else { 0.0 })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let payload_path = args
        .get(1)
        .map(|s| s.as_str())
        .unwrap_or("/home/ubuntu/solana/onchain_chess/weights/nnue_v2_weights.bin");
    let ob: i32 = args
        .get(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(704);
    let out_json = args
        .get(3)
        .map(|s| s.as_str())
        .unwrap_or("/home/ubuntu/solana/onchain_chess/weights/elo_benchmark_v2.json");

    let t0 = Instant::now();
    let weights = Arc::new(*load_v2_weights(payload_path, ob));

    // Benchmark Effort Levels in parallel across 48 CPU cores (2 passes x 24 games = 48 games per opponent = 576 games!)
    let pairs: Vec<(u8, u32)> = vec![
        (1, 1450),
        (1, 1650),
        (1, 1850),
        (4, 1750),
        (4, 1900),
        (4, 2050),
        (12, 1900),
        (12, 2050),
        (12, 2200),
        (48, 2050),
        (48, 2200),
        (48, 2300),
    ];

    let mut handles = Vec::with_capacity(pairs.len() * 2);
    for &(eff, elo) in &pairs {
        for pass in 0..2u64 {
            let w = Arc::clone(&weights);
            handles.push(thread::spawn(move || run_series(eff, elo, pass + 1, &w)));
        }
    }

    let raw_results: Vec<SeriesResult> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let mut results: Vec<SeriesResult> = Vec::with_capacity(pairs.len());
    for chunk in raw_results.chunks(2) {
        let a = &chunk[0];
        let b = &chunk[1];
        results.push(SeriesResult {
            effort_txs: a.effort_txs,
            sf_elo: a.sf_elo,
            wins: a.wins + b.wins,
            draws: a.draws + b.draws,
            losses: a.losses + b.losses,
            avg_search_depth: 0.5 * (a.avg_search_depth + b.avg_search_depth),
            avg_search_nodes: 0.5 * (a.avg_search_nodes + b.avg_search_nodes),
            book_hits_per_game: 0.5 * (a.book_hits_per_game + b.book_hits_per_game),
            avg_txs_per_move: 0.5 * (a.avg_txs_per_move + b.avg_txs_per_move),
            sample_win: if !a.sample_win.is_empty() { a.sample_win.clone() } else { b.sample_win.clone() },
        });
    }

    println!(
        "\n==================== SOLANA PURE ON-CHAIN v2 ELO GAUNTLET ({:.1}s) ====================",
        t0.elapsed().as_secs_f64()
    );
    println!(
        "{:<10} | {:<12} | {:>9} | {:>7} | {:>9} | {:>10} | {:>8}",
        "Effort", "Opponent", "W - D - L", "Score %", "Avg Depth", "Avg Nodes", "Avg Txs"
    );
    println!("{}", "-".repeat(80));
    for r in &results {
        let tot = (r.wins + r.draws + r.losses) as f64;
        let pct = ((r.wins as f64 + 0.5 * r.draws as f64) / tot) * 100.0;
        println!(
            "{:>2} Tx/Move | SF UCI {:<5} | {:>2}-{:>2}-{:<2}  | {:>6.1}% | {:>9.2} | {:>10.1} | {:>7.2}",
            r.effort_txs, r.sf_elo, r.wins, r.draws, r.losses, pct, r.avg_search_depth, r.avg_search_nodes, r.avg_txs_per_move
        );
    }
    println!("{}", "-".repeat(80));

    let mut tier_jsons = Vec::new();
    for eff in [1u8, 4u8, 12u8, 48u8] {
        let sub: Vec<&SeriesResult> = results.iter().filter(|r| r.effort_txs == eff).collect();
        let (mle, ci) = solve_mle_elo(&sub);
        println!(
            "Effort {:>2} Tx/Move -> Calibrated Stockfish UCI_Elo: {:.0} ± {:.0} (95% CI)",
            eff, mle, ci
        );
        let rows: Vec<String> = sub
            .iter()
            .map(|r| {
                let tot = (r.wins + r.draws + r.losses) as f64;
                let pct = ((r.wins as f64 + 0.5 * r.draws as f64) / tot) * 100.0;
                format!(
                    "        {{\"sf_uci_elo\": {}, \"wins\": {}, \"draws\": {}, \"losses\": {}, \"score_pct\": {:.1}, \"avg_depth\": {:.2}, \"avg_nodes\": {:.1}, \"avg_txs_per_move\": {:.2}, \"book_hits_per_game\": {:.2}, \"sample_win\": {:?}}}",
                    r.sf_elo, r.wins, r.draws, r.losses, pct, r.avg_search_depth, r.avg_search_nodes, r.avg_txs_per_move, r.book_hits_per_game, r.sample_win
                )
            })
            .collect();
        tier_jsons.push(format!(
            "    {{\"effort_txs\": {}, \"estimated_uci_elo\": {:.0}, \"ci95\": {:.0}, \"matches\": [\n{}\n    ]}}",
            eff,
            mle,
            ci,
            rows.join(",\n")
        ));
    }

    let json = format!("{{\n  \"tiers\": [\n{}\n  ]\n}}\n", tier_jsons.join(",\n"));
    fs::write(out_json, json).expect("write benchmark v2 json");
}
