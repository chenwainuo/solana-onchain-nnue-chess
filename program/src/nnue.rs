//! Zero-copy `(768 -> 768)x2 -> 1` Biased-Unmasked 64-bit `u16x4` SWAR SCReLU NNUE
//! (MIT-licensed `jw1912/akimbo` commit `98ccad42f3`, `QA = 181`, `QB = 64`, `SCALE = 400`,
//! 1-instruction `add64`/`sub64` across 4 lanes with zero cross-lane carry/borrow,
//! zero king-bucket refreshes, 4-lane bit-14 ReLU-sparsity skip, material phase scaling)
//! + 2,048-slot Stockfish 14.1 Grandmaster Zobrist Opening Book for Solana sBPF.

use crate::board::{
    BoardState, FastBitScan, Move, MoveDelta, BISHOP, BLACK, KNIGHT, NO_PIECE, QUEEN, ROOK, WHITE,
};

pub const HIDDEN: usize = 768;
pub const HIDDEN_U64: usize = HIDDEN / 4; // 192 x u64 (4 x biased u16 per 64-bit sBPF register)
pub const TOTAL_INPUTS: usize = 768;

pub const BOOK_SLOTS: usize = 2048;
pub const BOOK_MAX_PROBE: usize = 32;

pub const QA: i64 = 181;
pub const QB: i64 = 64;
pub const SCALE: i64 = 400;

pub const ACC_BIAS_I32: i32 = 16_383; // 0x3FFF per u16 lane -> bit 14 (0x4000) is 1 iff acc > 0!
pub const W_BIAS_U16: u16 = 1_024;    // 0x0400 per u16 lane
pub const W_BIAS_U64: u64 = 0x0400_0400_0400_0400;
const POS_BIT_MASK: u64 = 0x4000_4000_4000_4000;

pub const WEIGHTS_MAGIC: [u8; 8] = *b"NNUEV2S7";

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Accumulator {
    pub vals: [[u16; HIDDEN]; 2],
}

impl Accumulator {
    #[inline(always)]
    pub const fn zeroed() -> Self {
        Self {
            vals: [[0u16; HIDDEN]; 2],
        }
    }

    #[inline(always)]
    pub fn copy_from(&mut self, other: &Self) {
        let src = other.as_u64_planes();
        let dst = self.as_u64_planes_mut();
        for s in 0..2 {
            for k in 0..HIDDEN_U64 {
                dst[s][k] = src[s][k];
            }
        }
    }

    #[inline(always)]
    fn as_u64_planes(&self) -> &[[u64; HIDDEN_U64]; 2] {
        unsafe { &*(self.vals.as_ptr() as *const [[u64; HIDDEN_U64]; 2]) }
    }

    #[inline(always)]
    fn as_u64_planes_mut(&mut self) -> &mut [[u64; HIDDEN_U64]; 2] {
        unsafe { &mut *(self.vals.as_mut_ptr() as *mut [[u64; HIDDEN_U64]; 2]) }
    }
}

/// 16-byte on-chain Grandmaster Opening Book hash table slot (full 64-bit Zobrist key).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct BookSlot {
    pub key: u64,
    pub best_move: u16,
    pub alt_move: u16,
    pub best_weight: u8,
    pub alt_weight: u8,
    pub _pad: u16,
}

/// Zero-copy account layout for `(768 -> 768)x2 -> 1` Biased-SWAR SCReLU + GM Opening Book (`1,217,072` bytes).
#[repr(C, align(8))]
pub struct NnueWeightsAccount {
    pub magic: [u8; 8],
    pub authority: [u8; 32],
    pub is_finalized: u8,
    pub _pad: [u8; 3],
    pub output_bias: i32,
    // --- Payload offset 48..1217072 ---
    pub feature_bias: [u16; HIDDEN],                        // 48..1584 (fb + 16384)
    pub output_weights: [i16; HIDDEN * 2],                  // 1584..4656
    pub book: [BookSlot; BOOK_SLOTS],                       // 4656..37424
    pub feature_weights: [[u64; HIDDEN_U64]; TOTAL_INPUTS], // 37424..1217072 (4 x (fw + 1024) u16 per u64)
}

pub const WEIGHTS_ACCOUNT_LEN: usize = core::mem::size_of::<NnueWeightsAccount>();
const _: () = assert!(WEIGHTS_ACCOUNT_LEN == 1_217_072);
const _: () = assert!(core::mem::offset_of!(NnueWeightsAccount, feature_bias) == 48);
const _: () = assert!(core::mem::offset_of!(NnueWeightsAccount, output_weights) == 1584);
const _: () = assert!(core::mem::offset_of!(NnueWeightsAccount, book) == 4656);
const _: () = assert!(core::mem::offset_of!(NnueWeightsAccount, feature_weights) == 37_424);

impl NnueWeightsAccount {
    #[inline(always)]
    pub unsafe fn from_bytes(bytes: &[u8]) -> Option<&Self> {
        if bytes.len() < WEIGHTS_ACCOUNT_LEN {
            return None;
        }
        let ptr = bytes.as_ptr();
        if (ptr as usize) & 7 != 0 {
            return None;
        }
        let acc = &*(ptr as *const Self);
        if acc.magic != WEIGHTS_MAGIC || acc.is_finalized == 0 {
            return None;
        }
        Some(acc)
    }

    #[inline(always)]
    unsafe fn row_u64(&self, feat: usize) -> &[u64; HIDDEN_U64] {
        self.feature_weights.get_unchecked(feat)
    }

    /// O(1) linear-probed lookup in the on-chain Stockfish Grandmaster Opening Book.
    pub fn probe_opening_book(&self, board: &BoardState, mix_seed: u64) -> Move {
        let zob = board.zobrist;
        if zob == 0 {
            return 0;
        }
        let base = (zob as usize) & (BOOK_SLOTS - 1);
        for step in 0..BOOK_MAX_PROBE {
            let slot = &self.book[(base + step) & (BOOK_SLOTS - 1)];
            if slot.key == 0 {
                return 0;
            }
            if slot.key == zob {
                if slot.alt_move != 0 && slot.alt_weight > 0 {
                    let roll =
                        ((mix_seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize % 100) as u8;
                    if roll < slot.alt_weight && board.try_make_move(slot.alt_move).is_some() {
                        return slot.alt_move;
                    }
                }
                if slot.best_move != 0 && board.try_make_move(slot.best_move).is_some() {
                    return slot.best_move;
                }
                return 0;
            }
        }
        0
    }
}

/// Perspective feature index (`persp`: `0 = WHITE`, `1 = BLACK`): `384 * rel_color + 64 * piece + rel_sq`.
#[inline(always)]
pub const fn feature_idx(persp: usize, piece_color: usize, piece: usize, sq: usize) -> usize {
    let rel_color = piece_color ^ persp;
    let rel_sq = if persp == WHITE { sq } else { sq ^ 56 };
    384 * rel_color + 64 * piece + rel_sq
}

/// Refresh a single perspective's accumulator (`WHITE` or `BLACK`) from scratch using 1-op unmasked `add64`.
pub fn refresh_side(
    persp: usize,
    board: &BoardState,
    weights: &NnueWeightsAccount,
    acc: &mut Accumulator,
) {
    let dst = &mut acc.as_u64_planes_mut()[persp];
    unsafe {
        let fb_u64 = &*(weights.feature_bias.as_ptr() as *const [u64; HIDDEN_U64]);
        for k in 0..HIDDEN_U64 {
            dst[k] = fb_u64[k];
        }
    }

    let mut piece_cnt: u64 = 0;
    for color in 0..2 {
        let mut bb = board.colors[color];
        while bb != 0 {
            let sq = bb.fast_ctz();
            bb &= bb - 1;
            piece_cnt += 1;
            let piece = board.mailbox[sq] as usize;
            let feat = feature_idx(persp, color, piece, sq);
            unsafe {
                let row = weights.row_u64(feat);
                for k in 0..HIDDEN_U64 {
                    dst[k] = dst[k].wrapping_add(row[k]);
                }
            }
        }
    }

    if piece_cnt > 0 {
        let corr = piece_cnt.wrapping_mul(W_BIAS_U64);
        for k in 0..HIDDEN_U64 {
            dst[k] = dst[k].wrapping_sub(corr);
        }
    }
}

/// Recompute both White and Black accumulators from scratch.
pub fn refresh_accumulator(
    board: &BoardState,
    weights: &NnueWeightsAccount,
    acc: &mut Accumulator,
) {
    refresh_side(WHITE, board, weights, acc);
    refresh_side(BLACK, board, weights, acc);
}

#[inline(always)]
fn update_single_side_delta(
    persp: usize,
    parent: &Accumulator,
    child: &mut Accumulator,
    delta: &MoveDelta,
    weights: &NnueWeightsAccount,
) {
    let us = delta.us as usize;
    let them = us ^ 1;
    let p = &parent.as_u64_planes()[persp];
    let c = &mut child.as_u64_planes_mut()[persp];

    let sub0 = feature_idx(persp, us, delta.piece as usize, delta.from as usize);
    let add0 = feature_idx(persp, us, delta.placed as usize, delta.to as usize);

    unsafe {
        let r_s0 = weights.row_u64(sub0);
        let r_a0 = weights.row_u64(add0);
        if delta.cap_piece != NO_PIECE {
            let sub1 = feature_idx(persp, them, delta.cap_piece as usize, delta.cap_sq as usize);
            let r_s1 = weights.row_u64(sub1);
            let mut k = 0usize;
            while k < HIDDEN_U64 {
                c[k] = p[k].wrapping_add(r_a0[k]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k]).wrapping_sub(r_s1[k]);
                c[k + 1] = p[k + 1].wrapping_add(r_a0[k + 1]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 1]).wrapping_sub(r_s1[k + 1]);
                c[k + 2] = p[k + 2].wrapping_add(r_a0[k + 2]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 2]).wrapping_sub(r_s1[k + 2]);
                c[k + 3] = p[k + 3].wrapping_add(r_a0[k + 3]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 3]).wrapping_sub(r_s1[k + 3]);
                c[k + 4] = p[k + 4].wrapping_add(r_a0[k + 4]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 4]).wrapping_sub(r_s1[k + 4]);
                c[k + 5] = p[k + 5].wrapping_add(r_a0[k + 5]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 5]).wrapping_sub(r_s1[k + 5]);
                c[k + 6] = p[k + 6].wrapping_add(r_a0[k + 6]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 6]).wrapping_sub(r_s1[k + 6]);
                c[k + 7] = p[k + 7].wrapping_add(r_a0[k + 7]).wrapping_add(W_BIAS_U64).wrapping_sub(r_s0[k + 7]).wrapping_sub(r_s1[k + 7]);
                k += 8;
            }
        } else if delta.castle_rook != 0 {
            let (r_from, r_to) = if delta.castle_rook == 1 {
                if us == WHITE { (7, 5) } else { (63, 61) }
            } else if us == WHITE {
                (0, 3)
            } else {
                (56, 59)
            };
            let r_rs = weights.row_u64(feature_idx(persp, us, ROOK, r_from));
            let r_ra = weights.row_u64(feature_idx(persp, us, ROOK, r_to));
            for k in 0..HIDDEN_U64 {
                c[k] = p[k]
                    .wrapping_add(r_a0[k])
                    .wrapping_add(r_ra[k])
                    .wrapping_sub(r_s0[k])
                    .wrapping_sub(r_rs[k]);
            }
        } else {
            let mut k = 0usize;
            while k < HIDDEN_U64 {
                c[k] = p[k].wrapping_add(r_a0[k]).wrapping_sub(r_s0[k]);
                c[k + 1] = p[k + 1].wrapping_add(r_a0[k + 1]).wrapping_sub(r_s0[k + 1]);
                c[k + 2] = p[k + 2].wrapping_add(r_a0[k + 2]).wrapping_sub(r_s0[k + 2]);
                c[k + 3] = p[k + 3].wrapping_add(r_a0[k + 3]).wrapping_sub(r_s0[k + 3]);
                c[k + 4] = p[k + 4].wrapping_add(r_a0[k + 4]).wrapping_sub(r_s0[k + 4]);
                c[k + 5] = p[k + 5].wrapping_add(r_a0[k + 5]).wrapping_sub(r_s0[k + 5]);
                c[k + 6] = p[k + 6].wrapping_add(r_a0[k + 6]).wrapping_sub(r_s0[k + 6]);
                c[k + 7] = p[k + 7].wrapping_add(r_a0[k + 7]).wrapping_sub(r_s0[k + 7]);
                k += 8;
            }
        }
    }
}

/// Fused single-pass 1-instruction `add64`/`sub64` SWAR Copy+Update (`0` masks, `0` king refreshes!).
#[inline]
pub fn update_accumulator_v2(
    parent: &Accumulator,
    child: &mut Accumulator,
    _prev_king_sq: [u8; 2],
    _next_board: &BoardState,
    delta: &MoveDelta,
    weights: &NnueWeightsAccount,
) {
    if delta.us == 255 {
        child.copy_from(parent);
        return;
    }
    update_single_side_delta(WHITE, parent, child, delta, weights);
    update_single_side_delta(BLACK, parent, child, delta, weights);
}

/// Update `acc` in-place without allocating an `Accumulator` temporary on the 4 KB sBPF stack!
#[inline(never)]
pub fn apply_move_delta_in_place(
    acc: &mut Accumulator,
    _prev_king_sq: [u8; 2],
    _next_board: &BoardState,
    delta: &MoveDelta,
    weights: &NnueWeightsAccount,
) {
    if delta.us == 255 {
        return;
    }
    let us = delta.us as usize;
    let them = us ^ 1;

    for persp in 0..2usize {
        let dst = &mut acc.as_u64_planes_mut()[persp];
        let sub0 = feature_idx(persp, us, delta.piece as usize, delta.from as usize);
        let add0 = feature_idx(persp, us, delta.placed as usize, delta.to as usize);
        unsafe {
            let r_s0 = weights.row_u64(sub0);
            let r_a0 = weights.row_u64(add0);
            if delta.cap_piece != NO_PIECE {
                let sub1 =
                    feature_idx(persp, them, delta.cap_piece as usize, delta.cap_sq as usize);
                let r_s1 = weights.row_u64(sub1);
                for k in 0..HIDDEN_U64 {
                    dst[k] = dst[k]
                        .wrapping_add(r_a0[k])
                        .wrapping_add(W_BIAS_U64)
                        .wrapping_sub(r_s0[k])
                        .wrapping_sub(r_s1[k]);
                }
            } else if delta.castle_rook != 0 {
                let (r_from, r_to) = if delta.castle_rook == 1 {
                    if us == WHITE { (7, 5) } else { (63, 61) }
                } else if us == WHITE {
                    (0, 3)
                } else {
                    (56, 59)
                };
                let r_rs = weights.row_u64(feature_idx(persp, us, ROOK, r_from));
                let r_ra = weights.row_u64(feature_idx(persp, us, ROOK, r_to));
                for k in 0..HIDDEN_U64 {
                    dst[k] = dst[k]
                        .wrapping_add(r_a0[k])
                        .wrapping_add(r_ra[k])
                        .wrapping_sub(r_s0[k])
                        .wrapping_sub(r_rs[k]);
                }
            } else {
                for k in 0..HIDDEN_U64 {
                    dst[k] = dst[k].wrapping_add(r_a0[k]).wrapping_sub(r_s0[k]);
                }
            }
        }
    }
}

#[inline(always)]
unsafe fn dot_screlu_pack(pack: u64, mask: u64, ow_u64_ptr: *const u64, k: usize) -> i64 {
    let pos_bits = pack & mask;
    if pos_bits == 0 {
        return 0;
    }
    const BIAS64: i64 = 16_383;
    const QA64: i64 = 181;
    let ow_pack = *ow_u64_ptr.add(k);
    let mut s: i64 = 0;
    if (pos_bits & 0x0000_0000_0000_4000) != 0 {
        let x0 = ((pack & 0xFFFF) as i64) - BIAS64;
        let c = if x0 > QA64 { QA64 } else { x0 };
        s += (c * c) * ((ow_pack as i16) as i64);
    }
    if (pos_bits & 0x0000_0000_4000_0000) != 0 {
        let x1 = (((pack >> 16) & 0xFFFF) as i64) - BIAS64;
        let c = if x1 > QA64 { QA64 } else { x1 };
        s += (c * c) * (((ow_pack >> 16) as i16) as i64);
    }
    if (pos_bits & 0x0000_4000_0000_0000) != 0 {
        let x2 = (((pack >> 32) & 0xFFFF) as i64) - BIAS64;
        let c = if x2 > QA64 { QA64 } else { x2 };
        s += (c * c) * (((ow_pack >> 32) as i16) as i64);
    }
    if (pos_bits >> 62) != 0 {
        let x3 = ((pack >> 48) as i64) - BIAS64;
        let c = if x3 > QA64 { QA64 } else { x3 };
        s += (c * c) * (((ow_pack >> 48) as i16) as i64);
    }
    s
}

#[inline(always)]
unsafe fn dot_screlu_192(planes_ptr: *const u64, ow_u64_ptr: *const u64) -> i64 {
    let mask = core::hint::black_box(POS_BIT_MASK);
    let mut sum: i64 = 0;
    let mut k = 0usize;
    while k < HIDDEN_U64 {
        let p0 = *planes_ptr.add(k);
        let p1 = *planes_ptr.add(k + 1);
        let p2 = *planes_ptr.add(k + 2);
        let p3 = *planes_ptr.add(k + 3);
        if ((p0 | p1 | p2 | p3) & mask) != 0 {
            sum += dot_screlu_pack(p0, mask, ow_u64_ptr, k);
            sum += dot_screlu_pack(p1, mask, ow_u64_ptr, k + 1);
            sum += dot_screlu_pack(p2, mask, ow_u64_ptr, k + 2);
            sum += dot_screlu_pack(p3, mask, ow_u64_ptr, k + 3);
        }
        k += 4;
    }
    sum
}

/// Evaluate the board from `board.side_to_move`'s perspective using 4-lane ReLU-sparsity skipping
/// and Akimbo's exact material phase scaling (`raw_ev * (700 + mat / 32) / 1024`).
#[inline]
pub fn evaluate(acc: &Accumulator, board: &BoardState, weights: &NnueWeightsAccount) -> i32 {
    let stm = board.side_to_move as usize;
    let planes = acc.as_u64_planes();
    let us_ptr = planes[stm].as_ptr();
    let th_ptr = planes[stm ^ 1].as_ptr();
    let ow_us_ptr = weights.output_weights.as_ptr() as *const u64;
    let ow_th_ptr = unsafe { ow_us_ptr.add(HIDDEN_U64) };

    let sum = unsafe { dot_screlu_192(us_ptr, ow_us_ptr) + dot_screlu_192(th_ptr, ow_th_ptr) };
    let raw_ev = (((sum / QA) + (weights.output_bias as i64)) * SCALE / (QA * QB)) as i32;

    let mut mat = 0i32;
    let mut nb = board.pieces[KNIGHT] | board.pieces[BISHOP];
    while nb != 0 {
        nb &= nb - 1;
        mat += 450;
    }
    let mut rk = board.pieces[ROOK];
    while rk != 0 {
        rk &= rk - 1;
        mat += 650;
    }
    let mut qn = board.pieces[QUEEN];
    while qn != 0 {
        qn &= qn - 1;
        mat += 1_250;
    }
    (raw_ev * (700 + mat / 32)) >> 10
}
