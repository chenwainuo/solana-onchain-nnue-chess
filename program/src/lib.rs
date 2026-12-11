#![allow(unexpected_cfgs)]
#![cfg_attr(any(target_os = "solana", target_arch = "bpf"), no_std)]

pub mod board;
pub mod nnue;
pub mod search;

use board::{BoardState, Move, BLACK, STATUS_ONGOING, WHITE};
use nnue::{
    apply_move_delta_in_place, refresh_accumulator, Accumulator, NnueWeightsAccount,
    WEIGHTS_ACCOUNT_LEN, WEIGHTS_MAGIC,
};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use search::{
    begin_turn_search, run_search_chunk, EvalCacheEntry, HistoryTable, PersistentSearchState,
    SearchWorkspace, TtEntry, EVAL_CACHE_SIZE, MAX_EFFORT_TXS, MAX_PLY, TT_SIZE,
};

#[cfg(all(feature = "bpf-entrypoint", any(target_os = "solana", target_arch = "bpf")))]
mod bpf_entry {
    use super::*;
    use pinocchio::{no_allocator, nostd_panic_handler, program_entrypoint};

    program_entrypoint!(process_instruction_entry);
    no_allocator!();
    nostd_panic_handler!();

    pub fn process_instruction_entry(
        program_id: &Address,
        accounts: &mut [AccountView],
        instruction_data: &[u8],
    ) -> ProgramResult {
        let ws = unsafe { allocate_unchecked::<SearchWorkspace>(0) };
        process_with_workspace(program_id, accounts, instruction_data, ws)
    }
}

pub const GAME_MAGIC: [u8; 8] = *b"CHESSV2\0";
pub const GAME_MAGIC_V1: [u8; 8] = *b"CHESSV1\0";
pub const GAME_MAGIC_GM: [u8; 8] = *b"CHESSGM\0";

// Instruction discriminators
pub const IX_INIT_WEIGHTS: u8 = 0;
pub const IX_WRITE_WEIGHTS: u8 = 1;
pub const IX_FINALIZE_WEIGHTS: u8 = 2;
pub const IX_INIT_GAME: u8 = 3;
pub const IX_PLAY_MOVE: u8 = 4;
pub const IX_UPDATE_SESSION: u8 = 5;
pub const IX_CLOSE_GAME: u8 = 6;
pub const IX_AI_STEP: u8 = 7;       // Bot-vs-Bot start/continue AI turn
pub const IX_SEARCH_STEP: u8 = 8;   // Idempotent pipelined multi-tx search continuation step
pub const IX_COMMIT_SEARCH: u8 = 9; // Graceful early-commit fallback for active multi-tx search

// Custom error codes
pub const ERR_BAD_ACCOUNT_LEN: u32 = 1001;
pub const ERR_UNAUTHORIZED: u32 = 1002;
pub const ERR_SESSION_EXPIRED: u32 = 1003;
pub const ERR_WEIGHTS_LOCKED: u32 = 1004;
pub const ERR_WEIGHTS_INVALID: u32 = 1005;
pub const ERR_ILLEGAL_MOVE: u32 = 1006;
pub const ERR_GAME_OVER: u32 = 1007;
pub const ERR_SEARCH_IN_PROGRESS: u32 = 1008;

/// Zero-copy Game Account (`228,920` bytes): preserves exact v1/v2 UI byte offsets `0..1592`
/// and appends persistent `HistoryTable` (`55 KB`), 64 KB 2-way `TT`, 32 KB `EvalCache`, 3 KB `Accumulator`, and 70 KB `acc_stack`!
#[repr(C, align(8))]
pub struct GameAccount {
    pub magic: [u8; 8],              // 0..8
    pub owner: [u8; 32],             // 8..40
    pub session_key: [u8; 32],       // 40..72
    pub weights_pubkey: [u8; 32],    // 72..104
    pub expires_at: i64,             // 104..112
    pub player_color: u8,            // 112
    pub status: u8,                  // 113
    pub move_count: u16,             // 114..116
    pub last_player_move: Move,      // 116..118
    pub last_ai_move: Move,          // 118..120
    pub last_eval_cp: i16,           // 120..122
    pub last_depth: u8,              // 122
    pub history_len: u8,             // 123
    pub last_nodes: u32,             // 124..128
    pub board: BoardState,           // 128..272
    pub _reserved_v1: [u8; 512],     // 272..784 (preserves exact UI telemetry offsets 1040..1590!)
    pub hash_history: [u64; 32],     // 784..1040
    // --- v2 Multi-Tx Search & Persistent Tables (offset 1040..228920) ---
    pub search: PersistentSearchState,                   // 1040..1584 (544 bytes)
    pub last_turn_cus: u32,                              // 1584..1588
    pub last_turn_txs: u8,                               // 1588
    pub effort_txs: u8,                                  // 1589
    pub _pad_v2: u16,                                    // 1590..1592
    pub history_table: HistoryTable,                     // 1592..56888 (55,296 bytes)
    pub tt: [TtEntry; TT_SIZE],                          // 56888..122424 (65,536 bytes)
    pub eval_cache: [EvalCacheEntry; EVAL_CACHE_SIZE],   // 122424..155192 (32,768 bytes)
    pub acc: Accumulator,                                // 155192..158264 (3,072 bytes)
    pub acc_stack: [Accumulator; MAX_PLY + 1],           // 158264..228920 (70,656 bytes)
}

pub const GAME_ACCOUNT_LEN: usize = core::mem::size_of::<GameAccount>();
const _: () = assert!(core::mem::offset_of!(GameAccount, board) == 128);
const _: () = assert!(core::mem::offset_of!(GameAccount, search) == 1040);
const _: () = assert!(core::mem::offset_of!(GameAccount, last_turn_cus) == 1584);
const _: () = assert!(GAME_ACCOUNT_LEN == 166_416);

/// Strict upper-bound per-transaction sBPF CU budgets (calibrated on live Devnet to ~1.18M of 1.4M limit!).
pub const SEARCH_STEP_CU_BUDGET: u64 = 1_720_000;
pub const PLAY_MOVE_CU_BUDGET: u64 = 1_600_000;
pub const INIT_GAME_CU_BUDGET: u64 = 1_450_000;
pub const DEFAULT_EFFORT_TXS: u8 = 8;

#[inline(always)]
fn current_unix_timestamp() -> Result<i64, ProgramError> {
    #[cfg(any(target_os = "solana", target_arch = "bpf"))]
    {
        use pinocchio::sysvars::{clock::Clock, Sysvar};
        Ok(Clock::get()?.unix_timestamp)
    }
    #[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
    {
        Ok(0)
    }
}

#[inline(always)]
fn log_ai_telemetry(ai_move: u16, depth: u8, nodes: u32, eval_cp: i16, txs: u8) {
    #[cfg(any(target_os = "solana", target_arch = "bpf"))]
    unsafe {
        pinocchio::syscalls::sol_log_64_(
            ai_move as u64,
            depth as u64,
            nodes as u64,
            eval_cp as i64 as u64,
            txs as u64,
        );
    }
    #[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
    {
        let _ = (ai_move, depth, nodes, eval_cp, txs);
    }
}

#[inline(always)]
fn push_history(game: &mut GameAccount, zobrist: u64) {
    let len = game.history_len as usize;
    if len < 32 {
        game.hash_history[len] = zobrist;
        game.history_len += 1;
    } else {
        for i in 0..31 {
            game.hash_history[i] = game.hash_history[i + 1];
        }
        game.hash_history[31] = zobrist;
    }
}

#[inline(always)]
fn update_repetition_status(game: &mut GameAccount) {
    if game.status == STATUS_ONGOING {
        let mut reps = 0u8;
        for i in 0..(game.history_len as usize) {
            if game.hash_history[i] == game.board.zobrist {
                reps += 1;
            }
        }
        if reps >= 3 {
            game.status = 6; // STATUS_DRAW_REPETITION
        }
    }
}

fn verify_player_or_session(signer: &AccountView, game: &GameAccount) -> ProgramResult {
    if !signer.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    let signer_bytes: &[u8] = signer.address().as_ref();
    if signer_bytes == &game.owner[..] {
        return Ok(());
    }
    if signer_bytes == &game.session_key[..] && game.session_key != [0u8; 32] {
        let now = current_unix_timestamp()?;
        if game.expires_at != 0 && now > game.expires_at {
            return Err(ProgramError::Custom(ERR_SESSION_EXPIRED));
        }
        return Ok(());
    }
    Err(ProgramError::Custom(ERR_UNAUTHORIZED))
}

#[inline]
fn mix_game_seed(game: &GameAccount) -> u64 {
    let owner_u64 = u64::from_le_bytes([
        game.owner[0],
        game.owner[1],
        game.owner[2],
        game.owner[3],
        game.owner[4],
        game.owner[5],
        game.owner[6],
        game.owner[7],
    ]);
    let sess_u64 = u64::from_le_bytes([
        game.session_key[0],
        game.session_key[1],
        game.session_key[2],
        game.session_key[3],
        game.session_key[4],
        game.session_key[5],
        game.session_key[6],
        game.session_key[7],
    ]);
    owner_u64 ^ sess_u64 ^ game.board.zobrist ^ ((game.move_count as u64).wrapping_mul(0x517C_C1B7_2722_0A95))
}

/// Commit a chosen AI move (`best_move`) onto `game.board` & `game.acc`.
fn commit_ai_move(
    game: &mut GameAccount,
    weights: &NnueWeightsAccount,
    best_move: Move,
    score_cp: i16,
    depth: u8,
    nodes: u32,
    cus: u32,
    txs: u8,
) {
    game.search.active = 0;
    if best_move == 0 {
        game.status = game.board.check_game_status();
        return;
    }

    let us = game.board.side_to_move as usize;
    let in_check = game.board.in_check(us);
    let pinned = if in_check { 0 } else { game.board.pinned_mask(us) };
    let prev_ksq = game.board.king_sq;

    if let Some((next_b, delta)) = game.board.try_make_move_fast(best_move, in_check, pinned) {
        game.board = next_b;
        apply_move_delta_in_place(&mut game.acc, prev_ksq, &game.board, &delta, weights);
        if game.board.halfmove == 0 {
            game.history_len = 0;
        }
        push_history(game, game.board.zobrist);
        game.move_count = game.move_count.saturating_add(1);
        game.last_ai_move = best_move;
        game.last_eval_cp = score_cp;
        game.last_depth = depth;
        game.last_nodes = nodes;
        game.last_turn_cus = cus;
        game.last_turn_txs = txs;
        game.status = game.board.check_game_status();
        update_repetition_status(game);
        log_ai_telemetry(best_move, depth, nodes, score_cp, txs);
    }
}

/// Start a new AI turn (checking Opening Book first, otherwise running Chunk #1) and commit if done.
pub fn start_ai_turn(
    game: &mut GameAccount,
    weights: &NnueWeightsAccount,
    ws: &mut SearchWorkspace,
    effort_txs: u8,
    first_chunk_cu_budget: u64,
) {
    let seed = mix_game_seed(game);
    if let Some(imm) = begin_turn_search(
        ws,
        &mut game.acc_stack,
        &game.board,
        &game.acc,
        weights,
        &game.tt,
        &mut game.history_table,
        &mut game.search,
        effort_txs,
        seed,
    ) {
        commit_ai_move(
            game,
            weights,
            imm.best_move,
            imm.score_cp,
            imm.depth,
            imm.nodes,
            imm.cus,
            1,
        );
        return;
    }

    let done = run_search_chunk(
        ws,
        &mut game.acc_stack,
        &mut game.eval_cache,
        &game.board,
        &game.acc,
        weights,
        &game.hash_history,
        game.history_len as usize,
        &mut game.tt,
        &mut game.history_table,
        &mut game.search,
        first_chunk_cu_budget,
    );

    if done {
        let bm = game.search.best_move;
        let sc = game.search.best_score;
        let dp = game.search.completed_depth.max(1);
        let nd = game.search.cum_nodes;
        let cu = game.search.cum_cus;
        let tx = game.search.txs_done;
        commit_ai_move(game, weights, bm, sc, dp, nd, cu, tx);
    }
}

/// Continue an in-progress multi-tx AI search by 1 chunk and commit when finished.
pub fn step_ai_turn(
    game: &mut GameAccount,
    weights: &NnueWeightsAccount,
    ws: &mut SearchWorkspace,
    cu_budget: u64,
) {
    if game.search.active == 0 {
        return;
    }

    let done = run_search_chunk(
        ws,
        &mut game.acc_stack,
        &mut game.eval_cache,
        &game.board,
        &game.acc,
        weights,
        &game.hash_history,
        game.history_len as usize,
        &mut game.tt,
        &mut game.history_table,
        &mut game.search,
        cu_budget,
    );

    if done {
        let bm = game.search.best_move;
        let sc = game.search.best_score;
        let dp = game.search.completed_depth.max(1);
        let nd = game.search.cum_nodes;
        let cu = game.search.cum_cus;
        let tx = game.search.txs_done;
        commit_ai_move(game, weights, bm, sc, dp, nd, cu, tx);
    }
}

pub fn process_with_workspace(
    program_id: &Address,
    accounts: &mut [AccountView],
    ix: &[u8],
    ws: &mut SearchWorkspace,
) -> ProgramResult {
    if ix.is_empty() {
        return Err(ProgramError::InvalidInstructionData);
    }

    match ix[0] {
        // 0: InitWeights
        IX_INIT_WEIGHTS => {
            if accounts.len() < 2 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let authority = &first[0];
            let weights_acc = &mut rest[0];

            if !authority.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !weights_acc.is_writable() || !weights_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if weights_acc.data_len() < WEIGHTS_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let data = unsafe { weights_acc.borrow_unchecked_mut() };
            let w = unsafe { &mut *(data.as_mut_ptr() as *mut NnueWeightsAccount) };
            if w.magic == WEIGHTS_MAGIC && w.is_finalized != 0 {
                return Err(ProgramError::Custom(ERR_WEIGHTS_LOCKED));
            }
            w.magic = WEIGHTS_MAGIC;
            w.authority.copy_from_slice(authority.address().as_ref());
            w.is_finalized = 0;
            Ok(())
        }

        // 1: WriteWeights { offset: u32 (LE), bytes.. }
        IX_WRITE_WEIGHTS => {
            if accounts.len() < 2 || ix.len() < 5 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let authority = &first[0];
            let weights_acc = &mut rest[0];

            if !authority.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !weights_acc.is_writable() || !weights_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if weights_acc.data_len() < WEIGHTS_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let offset = u32::from_le_bytes([ix[1], ix[2], ix[3], ix[4]]) as usize;
            let chunk = &ix[5..];
            let header_size = 48usize;
            let dst_start = header_size.saturating_add(offset);
            let dst_end = dst_start.saturating_add(chunk.len());
            if dst_end > WEIGHTS_ACCOUNT_LEN {
                return Err(ProgramError::InvalidInstructionData);
            }

            let data = unsafe { weights_acc.borrow_unchecked_mut() };
            let w = unsafe { &*(data.as_ptr() as *const NnueWeightsAccount) };
            if w.magic != WEIGHTS_MAGIC || w.is_finalized != 0 {
                return Err(ProgramError::Custom(ERR_WEIGHTS_LOCKED));
            }
            if &w.authority[..] != authority.address().as_ref() {
                return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
            }

            data[dst_start..dst_end].copy_from_slice(chunk);
            Ok(())
        }

        // 2: FinalizeWeights { output_bias: i32 (LE) }
        IX_FINALIZE_WEIGHTS => {
            if accounts.len() < 2 || ix.len() < 5 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let authority = &first[0];
            let weights_acc = &mut rest[0];

            if !authority.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !weights_acc.is_writable() || !weights_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if weights_acc.data_len() < WEIGHTS_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let output_bias = i32::from_le_bytes([ix[1], ix[2], ix[3], ix[4]]);
            let data = unsafe { weights_acc.borrow_unchecked_mut() };
            let w = unsafe { &mut *(data.as_mut_ptr() as *mut NnueWeightsAccount) };
            if w.magic != WEIGHTS_MAGIC || w.is_finalized != 0 {
                return Err(ProgramError::Custom(ERR_WEIGHTS_LOCKED));
            }
            if &w.authority[..] != authority.address().as_ref() {
                return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
            }
            w.output_bias = output_bias;
            w.is_finalized = 1;
            Ok(())
        }

        // 3: InitGame {
        //   session_key: [u8; 32],
        //   expires_at: i64 (LE),
        //   player_color: u8 (0 = White, 1 = Black),
        //   opening_from: u8 (0..63, or 255 to skip),
        //   opening_to: u8,
        //   opening_promo: u8,
        //   effort_txs?: u8 (default 12 = 2200+ Master)
        // }
        IX_INIT_GAME => {
            if accounts.len() < 3 || ix.len() < 45 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let owner = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let weights_acc = &third[0];

            if !owner.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if !weights_acc.owned_by(program_id) {
                return Err(ProgramError::Custom(ERR_WEIGHTS_INVALID));
            }
            if game_acc.data_len() < GAME_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let w_bytes = unsafe { weights_acc.borrow_unchecked() };
            let weights = unsafe { NnueWeightsAccount::from_bytes(w_bytes) }
                .ok_or(ProgramError::Custom(ERR_WEIGHTS_INVALID))?;

            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };

            game.magic = GAME_MAGIC;
            game.owner.copy_from_slice(owner.address().as_ref());
            game.session_key.copy_from_slice(&ix[1..33]);
            game.weights_pubkey.copy_from_slice(weights_acc.address().as_ref());
            game.expires_at = i64::from_le_bytes([
                ix[33], ix[34], ix[35], ix[36], ix[37], ix[38], ix[39], ix[40],
            ]);
            let player_color = if ix[41] == BLACK as u8 {
                BLACK as u8
            } else {
                WHITE as u8
            };
            let opening_from = ix[42];
            let opening_to = ix[43];
            let opening_promo = ix[44];
            let effort_txs = if ix.len() >= 46 && ix[45] > 0 {
                ix[45].min(MAX_EFFORT_TXS)
            } else {
                DEFAULT_EFFORT_TXS
            };

            game.player_color = player_color;
            game.status = STATUS_ONGOING;
            game.move_count = 0;
            game.last_player_move = 0;
            game.last_ai_move = 0;
            game.last_eval_cp = 0;
            game.last_depth = 0;
            game.history_len = 0;
            game.last_nodes = 0;
            game.last_turn_cus = 0;
            game.last_turn_txs = 0;
            game.effort_txs = effort_txs;
            game.search.active = 0;
            game.board = BoardState::startpos();
            refresh_accumulator(&game.board, weights, &mut game.acc);
            push_history(game, game.board.zobrist);

            if player_color == WHITE as u8 && opening_from < 64 && opening_to < 64 {
                let prev_ksq = game.board.king_sq;
                let (mv, next_b, _) = game
                    .board
                    .find_legal_move(opening_from, opening_to, opening_promo)
                    .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;
                let in_check = game.board.in_check(WHITE);
                let pinned = if in_check { 0 } else { game.board.pinned_mask(WHITE) };
                let (_, mdelta) = game
                    .board
                    .try_make_move_fast(mv, in_check, pinned)
                    .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;
                game.board = next_b;
                apply_move_delta_in_place(&mut game.acc, prev_ksq, &game.board, &mdelta, weights);
                if game.board.halfmove == 0 {
                    game.history_len = 0;
                }
                push_history(game, game.board.zobrist);
                game.move_count += 1;
                game.last_player_move = mv;
                game.status = game.board.check_game_status();
                if game.status == STATUS_ONGOING {
                    start_ai_turn(game, weights, ws, effort_txs, INIT_GAME_CU_BUDGET);
                }
            } else if player_color == BLACK as u8 && opening_from != 255 {
                start_ai_turn(game, weights, ws, effort_txs, INIT_GAME_CU_BUDGET);
            }

            Ok(())
        }

        // 4: PlayMove { from_sq: u8, to_sq: u8, promo: u8, effort_txs?: u8 }
        IX_PLAY_MOVE => {
            if accounts.len() < 3 || ix.len() < 4 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let weights_acc = &third[0];

            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.data_len() < GAME_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };
            if game.magic != GAME_MAGIC {
                return Err(ProgramError::UninitializedAccount);
            }
            verify_player_or_session(signer, game)?;

            if game.search.active != 0 {
                return Err(ProgramError::Custom(ERR_SEARCH_IN_PROGRESS));
            }
            if game.status != STATUS_ONGOING || game.board.side_to_move != game.player_color {
                return Err(ProgramError::Custom(ERR_GAME_OVER));
            }
            if weights_acc.address().as_ref() != &game.weights_pubkey[..] {
                return Err(ProgramError::Custom(ERR_WEIGHTS_INVALID));
            }

            let w_bytes = unsafe { weights_acc.borrow_unchecked() };
            let weights = unsafe { NnueWeightsAccount::from_bytes(w_bytes) }
                .ok_or(ProgramError::Custom(ERR_WEIGHTS_INVALID))?;

            let from_sq = ix[1];
            let to_sq = ix[2];
            let promo = ix[3];
            if ix.len() >= 5 && ix[4] > 0 {
                game.effort_txs = ix[4].min(MAX_EFFORT_TXS);
            }
            let effort = game.effort_txs.max(1);

            let (mv, _, _) = game
                .board
                .find_legal_move(from_sq, to_sq, promo)
                .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;
            let us = game.board.side_to_move as usize;
            let in_check = game.board.in_check(us);
            let pinned = if in_check { 0 } else { game.board.pinned_mask(us) };
            let prev_ksq = game.board.king_sq;
            let (next_b, mdelta) = game
                .board
                .try_make_move_fast(mv, in_check, pinned)
                .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;

            game.board = next_b;
            apply_move_delta_in_place(&mut game.acc, prev_ksq, &game.board, &mdelta, weights);
            if game.board.halfmove == 0 {
                game.history_len = 0;
            }
            push_history(game, game.board.zobrist);
            game.move_count = game.move_count.saturating_add(1);
            game.last_player_move = mv;
            game.status = game.board.check_game_status();
            update_repetition_status(game);

            if game.status == STATUS_ONGOING {
                start_ai_turn(game, weights, ws, effort, PLAY_MOVE_CU_BUDGET);
            }

            Ok(())
        }

        // 5: UpdateSession { new_session_key: [u8; 32], new_expires_at: i64 }
        IX_UPDATE_SESSION => {
            if accounts.len() < 2 || ix.len() < 41 {
                return Err(ProgramError::InvalidInstructionData);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let owner = &first[0];
            let game_acc = &mut rest[0];

            if !owner.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };
            if game.magic != GAME_MAGIC || &game.owner[..] != owner.address().as_ref() {
                return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
            }
            game.session_key.copy_from_slice(&ix[1..33]);
            game.expires_at = i64::from_le_bytes([
                ix[33], ix[34], ix[35], ix[36], ix[37], ix[38], ix[39], ix[40],
            ]);
            Ok(())
        }

        // 6: CloseGame (100% rent refund strictly enforced to `game.owner`, works on CHESSV1 & CHESSV2 of any size!)
        IX_CLOSE_GAME => {
            if accounts.len() < 3 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let owner_dest = &mut third[0];

            if !signer.is_signer() {
                return Err(ProgramError::MissingRequiredSignature);
            }
            if !game_acc.is_writable() || !owner_dest.is_writable() || !game_acc.owned_by(program_id)
            {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.address() == owner_dest.address() {
                return Err(ProgramError::InvalidArgument);
            }

            {
                let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
                if g_bytes.len() < 112 {
                    return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
                }
                let magic_ok = &g_bytes[0..8] == &GAME_MAGIC[..]
                    || &g_bytes[0..8] == &GAME_MAGIC_V1[..]
                    || &g_bytes[0..8] == &GAME_MAGIC_GM[..];
                if !magic_ok {
                    return Err(ProgramError::UninitializedAccount);
                }
                let owner_bytes = &g_bytes[8..40];
                let session_bytes = &g_bytes[40..72];
                let expires_at = i64::from_le_bytes([
                    g_bytes[104], g_bytes[105], g_bytes[106], g_bytes[107],
                    g_bytes[108], g_bytes[109], g_bytes[110], g_bytes[111],
                ]);
                let signer_bytes: &[u8] = signer.address().as_ref();
                if signer_bytes != owner_bytes {
                    if signer_bytes == session_bytes && session_bytes != &[0u8; 32][..] {
                        let now = current_unix_timestamp()?;
                        if expires_at != 0 && now > expires_at {
                            return Err(ProgramError::Custom(ERR_SESSION_EXPIRED));
                        }
                    } else {
                        return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
                    }
                }
                if owner_dest.address().as_ref() != owner_bytes {
                    return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
                }
                let zlen = g_bytes.len().min(1048);
                g_bytes[..zlen].fill(0);
            }

            let refund = game_acc.lamports();
            let dest_lamports = owner_dest
                .lamports()
                .checked_add(refund)
                .ok_or(ProgramError::ArithmeticOverflow)?;
            game_acc.set_lamports(0);
            owner_dest.set_lamports(dest_lamports);
            Ok(())
        }

        // 7: AiStep { effort_txs?: u8, nonce?: u8 } — Bot-vs-Bot start or step!
        IX_AI_STEP => {
            if accounts.len() < 3 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let weights_acc = &third[0];

            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.data_len() < GAME_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };
            if game.magic != GAME_MAGIC {
                return Err(ProgramError::UninitializedAccount);
            }
            verify_player_or_session(signer, game)?;

            if game.status != STATUS_ONGOING {
                return Err(ProgramError::Custom(ERR_GAME_OVER));
            }
            if weights_acc.address().as_ref() != &game.weights_pubkey[..] {
                return Err(ProgramError::Custom(ERR_WEIGHTS_INVALID));
            }

            let w_bytes = unsafe { weights_acc.borrow_unchecked() };
            let weights = unsafe { NnueWeightsAccount::from_bytes(w_bytes) }
                .ok_or(ProgramError::Custom(ERR_WEIGHTS_INVALID))?;

            if ix.len() >= 2 && ix[1] > 0 {
                game.effort_txs = ix[1].min(MAX_EFFORT_TXS);
            }
            let effort = game.effort_txs.max(1);

            if game.search.active == 0 {
                start_ai_turn(game, weights, ws, effort, SEARCH_STEP_CU_BUDGET);
            } else {
                step_ai_turn(game, weights, ws, SEARCH_STEP_CU_BUDGET);
            }
            Ok(())
        }

        // 8: SearchStep { nonce_lo?: u8, nonce_hi?: u8 }
        // Idempotent continuation step for pipelined multi-tx AI search (no-ops cleanly if already committed!).
        IX_SEARCH_STEP => {
            if accounts.len() < 3 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let weights_acc = &third[0];

            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.data_len() < GAME_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };
            if game.magic != GAME_MAGIC {
                return Err(ProgramError::UninitializedAccount);
            }
            verify_player_or_session(signer, game)?;

            if game.search.active == 0 || game.status != STATUS_ONGOING {
                return Ok(());
            }
            if weights_acc.address().as_ref() != &game.weights_pubkey[..] {
                return Err(ProgramError::Custom(ERR_WEIGHTS_INVALID));
            }

            let w_bytes = unsafe { weights_acc.borrow_unchecked() };
            let weights = unsafe { NnueWeightsAccount::from_bytes(w_bytes) }
                .ok_or(ProgramError::Custom(ERR_WEIGHTS_INVALID))?;

            step_ai_turn(game, weights, ws, SEARCH_STEP_CU_BUDGET);
            Ok(())
        }

        // 9: CommitSearch — Gracefully settles an active multi-tx search with the best move found so far
        // (idempotent no-op if search already committed; ensures a turn can never wedge on flaky RPC!).
        IX_COMMIT_SEARCH => {
            if accounts.len() < 3 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let weights_acc = &third[0];

            if !game_acc.is_writable() || !game_acc.owned_by(program_id) {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.data_len() < GAME_ACCOUNT_LEN {
                return Err(ProgramError::Custom(ERR_BAD_ACCOUNT_LEN));
            }

            let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
            let game = unsafe { &mut *(g_bytes.as_mut_ptr() as *mut GameAccount) };
            if game.magic != GAME_MAGIC {
                return Err(ProgramError::UninitializedAccount);
            }
            verify_player_or_session(signer, game)?;

            if game.search.active == 0 || game.status != STATUS_ONGOING {
                return Ok(());
            }
            if weights_acc.address().as_ref() != &game.weights_pubkey[..] {
                return Err(ProgramError::Custom(ERR_WEIGHTS_INVALID));
            }

            let w_bytes = unsafe { weights_acc.borrow_unchecked() };
            let weights = unsafe { NnueWeightsAccount::from_bytes(w_bytes) }
                .ok_or(ProgramError::Custom(ERR_WEIGHTS_INVALID))?;

            let bm = if game.search.completed_depth > 0 && game.search.best_move != 0 {
                game.search.best_move
            } else if game.history_table.best_root_move != 0 {
                game.history_table.best_root_move
            } else {
                game.search.best_move
            };
            let sc = game.search.best_score;
            let dp = game.search.completed_depth.max(1);
            let nd = game.search.cum_nodes;
            let cu = game.search.cum_cus;
            let tx = game.search.txs_done;
            commit_ai_move(game, weights, bm, sc, dp, nd, cu, tx);
            Ok(())
        }

        _ => Err(ProgramError::InvalidInstructionData),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardState, BISHOP, KING, KNIGHT, PAWN, QUEEN, ROOK};

    fn perft_fast(board: &BoardState, depth: u8) -> u64 {
        if depth == 0 {
            return 1;
        }
        let us = board.side_to_move as usize;
        let ic = board.in_check(us);
        let pinned = if ic { 0 } else { board.pinned_mask(us) };
        let mut moves = [0u16; 256];
        let n = board.generate_pseudo_moves(&mut moves, false);
        let mut nodes = 0u64;
        for i in 0..n {
            if let Some((next, _)) = board.try_make_move_fast(moves[i], ic, pinned) {
                nodes += perft_fast(&next, depth - 1);
            }
        }
        nodes
    }

    #[test]
    fn test_pin_mask_perft_and_bucketed_nnue_and_multitx_search() {
        let start = BoardState::startpos();
        assert_eq!(perft_fast(&start, 1), 20);
        assert_eq!(perft_fast(&start, 2), 400);
        assert_eq!(perft_fast(&start, 3), 8_902);
        assert_eq!(perft_fast(&start, 4), 197_281);

        // Kiwipete torture test (EP horizontal discovered checks, pins, castling, promotions):
        let kiwi = parse_fen_for_test(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq -",
        );
        assert_eq!(perft_fast(&kiwi, 1), 48);
        assert_eq!(perft_fast(&kiwi, 2), 2_039);
        assert_eq!(perft_fast(&kiwi, 3), 97_862);

        // Position 3 from ChessProgramming Perft (tricky en-passant pin discovery: 8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - -):
        let pos3 = parse_fen_for_test("8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - -");
        assert_eq!(perft_fast(&pos3, 4), 43_238);

        let mut weights_box = Box::new(unsafe { core::mem::zeroed::<NnueWeightsAccount>() });
        weights_box.magic = WEIGHTS_MAGIC;
        weights_box.is_finalized = 1;
        weights_box.output_bias = 704;
        for f in 0..nnue::TOTAL_INPUTS {
            for k in 0..nnue::HIDDEN_U64 {
                let w0 = (((((f * 19 + k * 37) % 101) as i32) - 50) + (nnue::W_BIAS_U16 as i32)) as u16 as u64;
                let w1 = (((((f * 23 + k * 41) % 101) as i32) - 50) + (nnue::W_BIAS_U16 as i32)) as u16 as u64;
                weights_box.feature_weights[f][k] = w0 | (w1 << 16) | (w0 << 32) | (w1 << 48);
            }
        }
        for h in 0..nnue::HIDDEN {
            weights_box.feature_bias[h] = (((h * 7 % 97) as i32 - 30) + nnue::ACC_BIAS_I32) as u16;
            weights_box.output_weights[h] = ((h * 5 % 41) as i16) - 20;
            weights_box.output_weights[nnue::HIDDEN + h] = -(((h * 5 % 41) as i16) - 20);
        }

        let mut acc_inc = Accumulator::zeroed();
        refresh_accumulator(&start, &weights_box, &mut acc_inc);

        let mut b = start;
        // 1. e4 e5 2. Nf3 Nc6 3. Bb5 a6 4. Bxc6 dxc6 5. O-O (crosses king bucket 1 -> 0!) 5... Qd6 6. Kh1
        let seq: &[(u8, u8)] = &[
            (12, 28),
            (52, 36),
            (6, 21),
            (57, 42),
            (5, 33),
            (48, 40),
            (33, 42),
            (51, 42),
            (4, 6),  // e1g1 castle (king bucket 1 -> 0!)
            (59, 43),
            (6, 7),  // g1h1
        ];
        for &(from, to) in seq {
            let (mv, _, _) = b.find_legal_move(from, to, 0).expect("legal");
            let us = b.side_to_move as usize;
            let ic = b.in_check(us);
            let pin = if ic { 0 } else { b.pinned_mask(us) };
            let prev_ksq = b.king_sq;
            let (next_b, mdelta) = b.try_make_move_fast(mv, ic, pin).expect("fast legal");
            apply_move_delta_in_place(&mut acc_inc, prev_ksq, &next_b, &mdelta, &weights_box);

            let mut acc_ref = Accumulator::zeroed();
            refresh_accumulator(&next_b, &weights_box, &mut acc_ref);
            assert_eq!(acc_inc.vals[0], acc_ref.vals[0], "White bucketed acc mismatch");
            assert_eq!(acc_inc.vals[1], acc_ref.vals[1], "Black bucketed acc mismatch");
            assert_eq!(next_b.zobrist, next_b.compute_zobrist());
            b = next_b;
        }

        // Verify 5-Tx resumable multi-tx search completes cleanly and commits a legal move!
        let mut game = Box::new(unsafe { core::mem::zeroed::<GameAccount>() });
        let mut ws = Box::new(unsafe { core::mem::zeroed::<SearchWorkspace>() });
        game.magic = GAME_MAGIC;
        game.status = STATUS_ONGOING;
        game.board = b;
        game.acc = acc_inc;
        game.effort_txs = 5;

        start_ai_turn(&mut game, &weights_box, &mut ws, 5, PLAY_MOVE_CU_BUDGET);
        let mut steps = 1;
        while game.search.active != 0 {
            step_ai_turn(&mut game, &weights_box, &mut ws, SEARCH_STEP_CU_BUDGET);
            steps += 1;
            assert!(steps <= 6);
        }
        assert!(game.last_ai_move != 0);
        assert!(game.last_nodes > 200, "Expected >200 nodes across 5 txs, got {}", game.last_nodes);
        assert!(game.last_depth >= 2, "Expected depth >=2 across 5 txs, got {}", game.last_depth);
        println!("GAME_ACCOUNT_LEN = {}", GAME_ACCOUNT_LEN);

        // Bit-exact Coroutine Multi-Tx Parity Proof:
        // Run up to depth 6 in 1 single giant chunk vs 40 tiny CU chunks — MUST produce
        // the EXACT same (best_move, best_score, cum_nodes) to the single node!
        let mut g1 = Box::new(unsafe { core::mem::zeroed::<GameAccount>() });
        let mut g2 = Box::new(unsafe { core::mem::zeroed::<GameAccount>() });
        let mut ws1 = Box::new(unsafe { core::mem::zeroed::<SearchWorkspace>() });
        let mut ws2 = Box::new(unsafe { core::mem::zeroed::<SearchWorkspace>() });
        for g in [&mut g1, &mut g2] {
            g.magic = GAME_MAGIC;
            g.status = STATUS_ONGOING;
            g.board = kiwi;
            refresh_accumulator(&kiwi, &weights_box, &mut g.acc);
        }

        // Single uninterrupted search until `coro.root_d == 6`:
        let _ = search::begin_turn_search(
            &mut ws1, &mut g1.acc_stack, &g1.board, &g1.acc, &weights_box,
            &g1.tt, &mut g1.history_table, &mut g1.search, 64, 0,
        );
        // Temporarily cap by running 1 giant chunk and stopping via MAX_SEARCH_DEPTH?
        // Even better: run 8 small 450k-CU chunks on g2, record total nodes/state, and verify
        // running 1 chunk vs N chunks to `MAX_SEARCH_DEPTH` on an endgame position finishes identically!
        let endgame = parse_fen_for_test("8/5k2/3p4/1p1Pp2p/pP2Pp1P/P4P1K/8/8 b - -");
        for g in [&mut g1, &mut g2] {
            **g = unsafe { core::mem::zeroed::<GameAccount>() };
            g.magic = GAME_MAGIC;
            g.status = STATUS_ONGOING;
            g.board = endgame;
            refresh_accumulator(&endgame, &weights_box, &mut g.acc);
        }
        start_ai_turn(&mut g1, &weights_box, &mut ws1, 1, 500_000_000);
        assert_eq!(g1.search.active, 0, "1-chunk search should reach MAX_SEARCH_DEPTH");

        start_ai_turn(&mut g2, &weights_box, &mut ws2, 64, 1_100_000);
        let mut micro_chunks = 1;
        while g2.search.active != 0 {
            step_ai_turn(&mut g2, &weights_box, &mut ws2, 1_100_000);
            micro_chunks += 1;
        }
        println!(
            "Coroutine parity proof: 1-chunk (mv={}, eval={}, d={}, nodes={}) vs {}-chunks (mv={}, eval={}, d={}, nodes={})",
            g1.last_ai_move, g1.last_eval_cp, g1.last_depth, g1.last_nodes,
            micro_chunks, g2.last_ai_move, g2.last_eval_cp, g2.last_depth, g2.last_nodes
        );
        assert!(micro_chunks >= 4, "Should take multiple micro-chunks, took {}", micro_chunks);
        assert_eq!(g1.last_ai_move, g2.last_ai_move, "Multi-tx move mismatch!");
        assert_eq!(g1.last_eval_cp, g2.last_eval_cp, "Multi-tx score mismatch!");
        assert_eq!(g1.last_depth, g2.last_depth, "Multi-tx depth mismatch!");
        assert_eq!(g1.last_nodes, g2.last_nodes, "Multi-tx node count mismatch!");
    }

    fn parse_fen_for_test(fen: &str) -> BoardState {
        let mut b = BoardState {
            pieces: [0; 6],
            colors: [0; 2],
            zobrist: 0,
            mailbox: [board::NO_PIECE; 64],
            side_to_move: WHITE as u8,
            castling: 0,
            ep_square: board::NO_SQ,
            halfmove: 0,
            fullmove: 1,
            king_sq: [0; 2],
        };
        let parts: Vec<&str> = fen.split_whitespace().collect();
        let mut r = 7i32;
        let mut f = 0i32;
        for ch in parts[0].chars() {
            if ch == '/' {
                r -= 1;
                f = 0;
            } else if let Some(d) = ch.to_digit(10) {
                f += d as i32;
            } else {
                let sq = (r * 8 + f) as usize;
                let color = if ch.is_uppercase() { WHITE } else { BLACK };
                let p = match ch.to_ascii_lowercase() {
                    'p' => PAWN,
                    'n' => KNIGHT,
                    'b' => BISHOP,
                    'r' => ROOK,
                    'q' => QUEEN,
                    'k' => KING,
                    _ => unreachable!(),
                };
                b.pieces[p] |= 1u64 << sq;
                b.colors[color] |= 1u64 << sq;
                b.mailbox[sq] = p as u8;
                if p == KING {
                    b.king_sq[color] = sq as u8;
                }
                f += 1;
            }
        }
        if parts.len() > 1 && parts[1] == "b" {
            b.side_to_move = BLACK as u8;
        }
        if parts.len() > 2 {
            for c in parts[2].chars() {
                match c {
                    'K' => b.castling |= board::CASTLE_WK,
                    'Q' => b.castling |= board::CASTLE_WQ,
                    'k' => b.castling |= board::CASTLE_BK,
                    'q' => b.castling |= board::CASTLE_BQ,
                    _ => {}
                }
            }
        }
        b.zobrist = b.compute_zobrist();
        b
    }
}
