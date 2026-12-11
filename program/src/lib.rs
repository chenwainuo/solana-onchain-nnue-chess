#![allow(unexpected_cfgs)]
#![cfg_attr(any(target_os = "solana", target_arch = "bpf"), no_std)]

pub mod board;
pub mod nnue;
pub mod search;

use board::{BoardState, Move, BLACK, STATUS_ONGOING, WHITE};
use nnue::{
    apply_delta_in_place, refresh_accumulator, Accumulator, NnueWeightsAccount, WEIGHTS_ACCOUNT_LEN,
    WEIGHTS_MAGIC,
};
use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};
use search::{search_best_move, SearchWorkspace};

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

pub const GAME_MAGIC: [u8; 8] = *b"CHESSGM\0";

// Instruction discriminators
pub const IX_INIT_WEIGHTS: u8 = 0;
pub const IX_WRITE_WEIGHTS: u8 = 1;
pub const IX_FINALIZE_WEIGHTS: u8 = 2;
pub const IX_INIT_GAME: u8 = 3;
pub const IX_PLAY_MOVE: u8 = 4;
pub const IX_UPDATE_SESSION: u8 = 5;
pub const IX_CLOSE_GAME: u8 = 6;
pub const IX_AI_STEP: u8 = 7; // Bot-vs-Bot mode: runs 1 full on-chain NNUE turn for current side_to_move!

// Custom error codes
pub const ERR_BAD_ACCOUNT_LEN: u32 = 1001;
pub const ERR_UNAUTHORIZED: u32 = 1002;
pub const ERR_SESSION_EXPIRED: u32 = 1003;
pub const ERR_WEIGHTS_LOCKED: u32 = 1004;
pub const ERR_WEIGHTS_INVALID: u32 = 1005;
pub const ERR_ILLEGAL_MOVE: u32 = 1006;
pub const ERR_GAME_OVER: u32 = 1007;

/// Zero-copy Game PDA / Account layout (`1,016` bytes).
#[repr(C, align(8))]
pub struct GameAccount {
    pub magic: [u8; 8],
    pub owner: [u8; 32],
    pub session_key: [u8; 32],
    pub weights_pubkey: [u8; 32],
    pub expires_at: i64,
    pub player_color: u8,
    pub status: u8,
    pub move_count: u16,
    pub last_player_move: Move,
    pub last_ai_move: Move,
    pub last_eval_cp: i16,
    pub last_depth: u8,
    pub history_len: u8,
    pub last_nodes: u32,
    pub board: BoardState,
    pub acc: Accumulator,
    pub hash_history: [u64; 32],
}

pub const GAME_ACCOUNT_LEN: usize = core::mem::size_of::<GameAccount>();

/// Target search budget (~1.14M calibrated CUs -> ~1.10M-1.28M actual CUs, leaving >120k safety headroom).
const DEFAULT_CU_BUDGET: u64 = 1_140_000;
const INIT_GAME_CU_BUDGET: u64 = 1_080_000;
const MAX_SEARCH_DEPTH: u8 = 10;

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
fn log_ai_telemetry(ai_move: u16, depth: u8, nodes: u32, eval_cp: i16, rem_cus: u64) {
    #[cfg(any(target_os = "solana", target_arch = "bpf"))]
    unsafe {
        pinocchio::syscalls::sol_log_64_(
            ai_move as u64,
            depth as u64,
            nodes as u64,
            eval_cp as i64 as u64,
            rem_cus,
        );
    }
    #[cfg(not(any(target_os = "solana", target_arch = "bpf")))]
    {
        let _ = (ai_move, depth, nodes, eval_cp, rem_cus);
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

fn execute_ai_turn(
    game: &mut GameAccount,
    weights: &NnueWeightsAccount,
    ws: &mut SearchWorkspace,
    max_depth: u8,
    cu_budget: u64,
) {
    let res = search_best_move(
        ws,
        &game.board,
        &game.acc,
        weights,
        &game.hash_history,
        game.history_len as usize,
        cu_budget,
        max_depth,
    );

    if res.best_move != 0 {
        if let Some((next_b, delta)) = game.board.try_make_move(res.best_move) {
            game.board = next_b;
            apply_delta_in_place(&mut game.acc, &delta, weights);
            if game.board.halfmove == 0 {
                game.history_len = 0;
            }
            push_history(game, game.board.zobrist);
            game.move_count = game.move_count.saturating_add(1);
            game.last_ai_move = res.best_move;
            game.last_eval_cp = res.score_cp;
            game.last_depth = res.depth;
            game.last_nodes = res.nodes;
            game.status = game.board.check_game_status();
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
            log_ai_telemetry(
                res.best_move,
                res.depth,
                res.nodes,
                res.score_cp,
                res.remaining_cus,
            );
        }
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
        // Accounts: [authority (signer), weights_acc (writable, owned by program_id)]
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
        // Writes directly into the raw weight region starting at byte 48 (`feature_bias` .. end).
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
        //   opening_from: u8 (0..63, or 255 to skip immediate opening move),
        //   opening_to: u8,
        //   opening_promo: u8
        // }
        // Accounts: [owner (signer), game_acc (writable), weights_acc (readonly)]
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

            game.player_color = player_color;
            game.status = STATUS_ONGOING;
            game.move_count = 0;
            game.last_player_move = 0;
            game.last_ai_move = 0;
            game.last_eval_cp = 0;
            game.last_depth = 0;
            game.history_len = 0;
            game.last_nodes = 0;
            game.board = BoardState::startpos();
            refresh_accumulator(&game.board, weights, &mut game.acc);
            push_history(game, game.board.zobrist);

            // Optional Move 1 right inside the single "Start Game" wallet signature!
            if player_color == WHITE as u8 && opening_from < 64 && opening_to < 64 {
                let (mv, next_b, delta) = game
                    .board
                    .find_legal_move(opening_from, opening_to, opening_promo)
                    .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;
                game.board = next_b;
                apply_delta_in_place(&mut game.acc, &delta, weights);
                if game.board.halfmove == 0 {
                    game.history_len = 0;
                }
                push_history(game, game.board.zobrist);
                game.move_count += 1;
                game.last_player_move = mv;
                game.status = game.board.check_game_status();
                if game.status == STATUS_ONGOING {
                    execute_ai_turn(game, weights, ws, MAX_SEARCH_DEPTH, INIT_GAME_CU_BUDGET);
                }
            } else if player_color == BLACK as u8 {
                execute_ai_turn(game, weights, ws, MAX_SEARCH_DEPTH, INIT_GAME_CU_BUDGET);
            }

            Ok(())
        }

        // 4: PlayMove { from_sq: u8, to_sq: u8, promo: u8, max_depth_override: u8 (0 = default) }
        // Accounts: [signer (owner OR session_key), game_acc (writable), weights_acc (readonly)]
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
            let max_depth = if ix.len() >= 5 && ix[4] > 0 {
                ix[4].min(MAX_SEARCH_DEPTH)
            } else {
                MAX_SEARCH_DEPTH
            };

            let (mv, next_b, delta) = game
                .board
                .find_legal_move(from_sq, to_sq, promo)
                .ok_or(ProgramError::Custom(ERR_ILLEGAL_MOVE))?;

            game.board = next_b;
            apply_delta_in_place(&mut game.acc, &delta, weights);
            if game.board.halfmove == 0 {
                game.history_len = 0;
            }
            push_history(game, game.board.zobrist);
            game.move_count = game.move_count.saturating_add(1);
            game.last_player_move = mv;
            game.status = game.board.check_game_status();

            if game.status == STATUS_ONGOING {
                execute_ai_turn(game, weights, ws, max_depth, DEFAULT_CU_BUDGET);
            }

            Ok(())
        }

        // 5: UpdateSession { new_session_key: [u8; 32], new_expires_at: i64 }
        // Accounts: [owner (signer), game_acc (writable)]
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

        // 6: CloseGame
        // Callable by EITHER `owner` OR `session_key` (0 wallet popups!),
        // strictly enforces 100% of rent refund goes ONLY to `game.owner`!
        // Accounts: [signer (owner OR session_key), game_acc (writable), owner_dest (writable)]
        IX_CLOSE_GAME => {
            if accounts.len() < 3 {
                return Err(ProgramError::NotEnoughAccountKeys);
            }
            let (first, rest) = accounts.split_at_mut(1);
            let signer = &first[0];
            let (second, third) = rest.split_at_mut(1);
            let game_acc = &mut second[0];
            let owner_dest = &mut third[0];

            if !game_acc.is_writable() || !owner_dest.is_writable() || !game_acc.owned_by(program_id)
            {
                return Err(ProgramError::IncorrectProgramId);
            }
            if game_acc.address() == owner_dest.address() {
                return Err(ProgramError::InvalidArgument);
            }

            {
                let g_bytes = unsafe { game_acc.borrow_unchecked_mut() };
                let game = unsafe { &*(g_bytes.as_ptr() as *const GameAccount) };
                if game.magic != GAME_MAGIC {
                    return Err(ProgramError::UninitializedAccount);
                }
                verify_player_or_session(signer, game)?;

                // CRITICAL SECURITY INVARIANT: session_key can NEVER redirect rent anywhere except `game.owner`!
                if owner_dest.address().as_ref() != &game.owner[..] {
                    return Err(ProgramError::Custom(ERR_UNAUTHORIZED));
                }
                g_bytes.fill(0);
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

        // 7: AiStep { max_depth_override: u8 (0 = default) }
        // Bot-vs-Bot mode! Signed silently by `session_key` (or `owner`) after the single Start tx.
        // Executes 1 full 1.25M-CU NNUE search & move for whichever color is currently to move!
        // Accounts: [signer (owner OR session_key), game_acc (writable), weights_acc (readonly)]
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

            let max_depth = if ix.len() >= 2 && ix[1] > 0 {
                ix[1].min(MAX_SEARCH_DEPTH)
            } else {
                MAX_SEARCH_DEPTH
            };

            execute_ai_turn(game, weights, ws, max_depth, DEFAULT_CU_BUDGET);
            Ok(())
        }

        _ => Err(ProgramError::InvalidInstructionData),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::BoardState;

    fn perft(board: &BoardState, depth: u8) -> u64 {
        if depth == 0 {
            return 1;
        }
        let mut moves = [0u16; 256];
        let n = board.generate_pseudo_moves(&mut moves, false);
        let mut nodes = 0u64;
        for i in 0..n {
            if let Some((next, _)) = board.try_make_move(moves[i]) {
                nodes += perft(&next, depth - 1);
            }
        }
        nodes
    }

    #[test]
    fn test_perft_startpos_and_incremental_nnue() {
        let start = BoardState::startpos();
        assert_eq!(perft(&start, 1), 20);
        assert_eq!(perft(&start, 2), 400);
        assert_eq!(perft(&start, 3), 8_902);
        assert_eq!(perft(&start, 4), 197_281);

        // Verify incremental NNUE accumulator exactly matches full refresh across moves & captures!
        let mut weights_box = Box::new(unsafe { core::mem::zeroed::<NnueWeightsAccount>() });
        weights_box.magic = WEIGHTS_MAGIC;
        weights_box.is_finalized = 1;
        weights_box.output_bias = 120;
        for f in 0..768 {
            for h in 0..128 {
                weights_box.feature_weights[f][h] = (((f * 17 + h * 31) % 97) as i16) - 48;
            }
        }
        for h in 0..128 {
            weights_box.feature_bias[h] = ((h * 7) as i16) - 30;
            weights_box.output_weights[h] = ((h * 5 % 41) as i16) - 20;
            weights_box.output_weights[128 + h] = -(((h * 5 % 41) as i16) - 20);
        }

        let mut acc_inc = Accumulator::zeroed();
        refresh_accumulator(&start, &weights_box, &mut acc_inc);

        let mut b = start;
        // Play 1. e4 e5 2. Nf3 Nc6 3. Bb5 a6 4. Bxc6 dxc6 5. O-O
        let seq: &[(u8, u8)] = &[
            (12, 28), // e2e4
            (52, 36), // e7e5
            (6, 21),  // g1f3
            (57, 42), // b8c6
            (5, 33),  // f1b5
            (48, 40), // a7a6
            (33, 42), // b5c6 (capture!)
            (51, 42), // d7c6 (recapture!)
            (4, 6),   // e1g1 (kingside castle!)
        ];
        for &(from, to) in seq {
            let (_, next_b, delta) = b.find_legal_move(from, to, 0).expect("legal move");
            apply_delta_in_place(&mut acc_inc, &delta, &weights_box);
            let mut acc_ref = Accumulator::zeroed();
            refresh_accumulator(&next_b, &weights_box, &mut acc_ref);
            assert_eq!(acc_inc.vals[0], acc_ref.vals[0]);
            assert_eq!(acc_inc.vals[1], acc_ref.vals[1]);
            assert_eq!(next_b.zobrist, next_b.compute_zobrist());
            b = next_b;
        }

        // Kiwipete Perft torture test (castling, en-passant, promotions, pins):
        // r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq -
        let kiwi = parse_fen_for_test("r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq -");
        assert_eq!(perft(&kiwi, 1), 48);
        assert_eq!(perft(&kiwi, 2), 2_039);
        assert_eq!(perft(&kiwi, 3), 97_862);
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
        let mut rank = 7i32;
        let mut file = 0i32;
        for ch in parts[0].chars() {
            if ch == '/' {
                rank -= 1;
                file = 0;
            } else if let Some(d) = ch.to_digit(10) {
                file += d as i32;
            } else {
                let sq = (rank * 8 + file) as usize;
                let color = if ch.is_uppercase() { WHITE } else { BLACK };
                let piece = match ch.to_ascii_lowercase() {
                    'p' => board::PAWN,
                    'n' => board::KNIGHT,
                    'b' => board::BISHOP,
                    'r' => board::ROOK,
                    'q' => board::QUEEN,
                    'k' => {
                        b.king_sq[color] = sq as u8;
                        board::KING
                    }
                    _ => panic!("bad fen char"),
                };
                b.pieces[piece] |= 1u64 << sq;
                b.colors[color] |= 1u64 << sq;
                b.mailbox[sq] = piece as u8;
                file += 1;
            }
        }
        if parts[1] == "b" {
            b.side_to_move = BLACK as u8;
        }
        for ch in parts[2].chars() {
            match ch {
                'K' => b.castling |= board::CASTLE_WK,
                'Q' => b.castling |= board::CASTLE_WQ,
                'k' => b.castling |= board::CASTLE_BK,
                'q' => b.castling |= board::CASTLE_BQ,
                _ => {}
            }
        }
        b.zobrist = b.compute_zobrist();
        b
    }
}
