//! Zero-copy `(768 -> 128)x2 -> 1` SCReLU Quantized NNUE evaluation
//! with 64-bit SWAR (`4 x i16` per sBPF register) accumulator updates and ReLU-sparsity skipping.

use crate::board::{feature_idx_black, feature_idx_white, BoardState, FeatureDelta, BLACK, WHITE};

pub const HIDDEN: usize = 128;
pub const HIDDEN_U64: usize = HIDDEN / 4; // 32 x u64 (4 x i16 per 64-bit sBPF register)
pub const INPUTS: usize = 768;

pub const QA: i32 = 255;
pub const QB: i32 = 64;
pub const SCALE: i32 = 400;

pub const WEIGHTS_MAGIC: [u8; 8] = *b"NNUE768\0";

const SWAR_LO_MASK: u64 = 0x7FFF_7FFF_7FFF_7FFF;
const SWAR_HI_MASK: u64 = 0x8000_8000_8000_8000;

/// Exact 4-lane `i16::wrapping_add` inside a single 64-bit sBPF register (zero cross-lane carry).
#[inline(always)]
pub const fn swar_add_i16x4(a: u64, b: u64) -> u64 {
    ((a & SWAR_LO_MASK).wrapping_add(b & SWAR_LO_MASK)) ^ ((a ^ b) & SWAR_HI_MASK)
}

/// Exact 4-lane `i16::wrapping_sub` inside a single 64-bit sBPF register (zero cross-lane borrow).
#[inline(always)]
pub const fn swar_sub_i16x4(a: u64, b: u64) -> u64 {
    ((a | SWAR_HI_MASK).wrapping_sub(b & SWAR_LO_MASK)) ^ ((a ^ !b) & SWAR_HI_MASK)
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct Accumulator {
    pub vals: [[i16; HIDDEN]; 2],
}

impl Accumulator {
    #[inline(always)]
    pub const fn zeroed() -> Self {
        Self {
            vals: [[0i16; HIDDEN]; 2],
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

/// Zero-copy account layout for on-chain NNUE weights (`197,424` bytes = ~192.8 KB).
#[repr(C, align(8))]
pub struct NnueWeightsAccount {
    pub magic: [u8; 8],
    pub authority: [u8; 32],
    pub is_finalized: u8,
    pub _pad: [u8; 3],
    pub output_bias: i32,
    pub feature_bias: [i16; HIDDEN],
    pub output_weights: [i16; HIDDEN * 2],
    pub feature_weights: [[i16; HIDDEN]; INPUTS],
}

pub const WEIGHTS_ACCOUNT_LEN: usize = core::mem::size_of::<NnueWeightsAccount>();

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
        &*(self.feature_weights.get_unchecked(feat).as_ptr() as *const [u64; HIDDEN_U64])
    }
}

/// Recompute both White and Black accumulators from scratch using 4-lane SWAR (called once on `InitGame`).
pub fn refresh_accumulator(board: &BoardState, weights: &NnueWeightsAccount, acc: &mut Accumulator) {
    acc.vals[WHITE] = weights.feature_bias;
    acc.vals[BLACK] = weights.feature_bias;
    let dst = acc.as_u64_planes_mut();

    for color in 0..2 {
        let mut bb = board.colors[color];
        while bb != 0 {
            let sq = bb.trailing_zeros() as usize;
            bb &= bb - 1;
            let piece = board.mailbox[sq] as usize;
            let fw = feature_idx_white(color, piece, sq) as usize;
            let fb = feature_idx_black(color, piece, sq) as usize;
            unsafe {
                let row_w = weights.row_u64(fw);
                let row_b = weights.row_u64(fb);
                for k in 0..HIDDEN_U64 {
                    dst[WHITE][k] = swar_add_i16x4(dst[WHITE][k], row_w[k]);
                    dst[BLACK][k] = swar_add_i16x4(dst[BLACK][k], row_b[k]);
                }
            }
        }
    }
}

/// Fused 64-bit SWAR single-pass Copy+Update of `parent` accumulator into `child` accumulator.
/// Processes 4 `i16` neurons per `u64` load/store (32 iterations instead of 128 -> ~4x fewer memory ops).
#[inline]
pub fn update_accumulator_fused(
    parent: &Accumulator,
    child: &mut Accumulator,
    delta: &FeatureDelta,
    weights: &NnueWeightsAccount,
) {
    let p = parent.as_u64_planes();
    let c = child.as_u64_planes_mut();

    match (delta.num_subs, delta.num_adds) {
        (1, 1) => unsafe {
            let sw0 = weights.row_u64(delta.subs_w[0] as usize);
            let aw0 = weights.row_u64(delta.adds_w[0] as usize);
            let sb0 = weights.row_u64(delta.subs_b[0] as usize);
            let ab0 = weights.row_u64(delta.adds_b[0] as usize);
            for k in 0..HIDDEN_U64 {
                c[WHITE][k] = swar_add_i16x4(swar_sub_i16x4(p[WHITE][k], sw0[k]), aw0[k]);
                c[BLACK][k] = swar_add_i16x4(swar_sub_i16x4(p[BLACK][k], sb0[k]), ab0[k]);
            }
        },
        (2, 1) => unsafe {
            let sw0 = weights.row_u64(delta.subs_w[0] as usize);
            let sw1 = weights.row_u64(delta.subs_w[1] as usize);
            let aw0 = weights.row_u64(delta.adds_w[0] as usize);
            let sb0 = weights.row_u64(delta.subs_b[0] as usize);
            let sb1 = weights.row_u64(delta.subs_b[1] as usize);
            let ab0 = weights.row_u64(delta.adds_b[0] as usize);
            for k in 0..HIDDEN_U64 {
                let w_tmp = swar_sub_i16x4(swar_sub_i16x4(p[WHITE][k], sw0[k]), sw1[k]);
                c[WHITE][k] = swar_add_i16x4(w_tmp, aw0[k]);
                let b_tmp = swar_sub_i16x4(swar_sub_i16x4(p[BLACK][k], sb0[k]), sb1[k]);
                c[BLACK][k] = swar_add_i16x4(b_tmp, ab0[k]);
            }
        },
        (2, 2) => unsafe {
            let sw0 = weights.row_u64(delta.subs_w[0] as usize);
            let sw1 = weights.row_u64(delta.subs_w[1] as usize);
            let aw0 = weights.row_u64(delta.adds_w[0] as usize);
            let aw1 = weights.row_u64(delta.adds_w[1] as usize);
            let sb0 = weights.row_u64(delta.subs_b[0] as usize);
            let sb1 = weights.row_u64(delta.subs_b[1] as usize);
            let ab0 = weights.row_u64(delta.adds_b[0] as usize);
            let ab1 = weights.row_u64(delta.adds_b[1] as usize);
            for k in 0..HIDDEN_U64 {
                let w_tmp = swar_sub_i16x4(swar_sub_i16x4(p[WHITE][k], sw0[k]), sw1[k]);
                c[WHITE][k] = swar_add_i16x4(swar_add_i16x4(w_tmp, aw0[k]), aw1[k]);
                let b_tmp = swar_sub_i16x4(swar_sub_i16x4(p[BLACK][k], sb0[k]), sb1[k]);
                c[BLACK][k] = swar_add_i16x4(swar_add_i16x4(b_tmp, ab0[k]), ab1[k]);
            }
        },
        _ => {
            *child = *parent;
            apply_delta_in_place(child, delta, weights);
        }
    }
}

/// Update an accumulator in place using 4-lane SWAR.
#[inline]
pub fn apply_delta_in_place(
    acc: &mut Accumulator,
    delta: &FeatureDelta,
    weights: &NnueWeightsAccount,
) {
    let dst = acc.as_u64_planes_mut();
    unsafe {
        for s in 0..(delta.num_subs as usize) {
            let sw = weights.row_u64(delta.subs_w[s] as usize);
            let sb = weights.row_u64(delta.subs_b[s] as usize);
            for k in 0..HIDDEN_U64 {
                dst[WHITE][k] = swar_sub_i16x4(dst[WHITE][k], sw[k]);
                dst[BLACK][k] = swar_sub_i16x4(dst[BLACK][k], sb[k]);
            }
        }
        for a in 0..(delta.num_adds as usize) {
            let aw = weights.row_u64(delta.adds_w[a] as usize);
            let ab = weights.row_u64(delta.adds_b[a] as usize);
            for k in 0..HIDDEN_U64 {
                dst[WHITE][k] = swar_add_i16x4(dst[WHITE][k], aw[k]);
                dst[BLACK][k] = swar_add_i16x4(dst[BLACK][k], ab[k]);
            }
        }
    }
}

#[inline(always)]
unsafe fn dot_screlu_sparse_128(
    planes_u64: &[u64; HIDDEN_U64],
    ow_ptr: *const i16,
) -> i64 {
    let mut sum: i64 = 0;
    for k in 0..HIDDEN_U64 {
        let pack = *planes_u64.get_unchecked(k);
        // Fast 4-neuron skip: if all 4 sign bits are set (all 4 i16s < 0) or pack == 0, ReLU output is 0!
        if pack == 0 || (pack & SWAR_HI_MASK) == SWAR_HI_MASK {
            continue;
        }
        let base = k * 4;
        let x0 = pack as i16;
        if x0 > 0 {
            let c = if x0 > 255 { 255i64 } else { x0 as i64 };
            sum += c * c * (*ow_ptr.add(base) as i64);
        }
        let x1 = (pack >> 16) as i16;
        if x1 > 0 {
            let c = if x1 > 255 { 255i64 } else { x1 as i64 };
            sum += c * c * (*ow_ptr.add(base + 1) as i64);
        }
        let x2 = (pack >> 32) as i16;
        if x2 > 0 {
            let c = if x2 > 255 { 255i64 } else { x2 as i64 };
            sum += c * c * (*ow_ptr.add(base + 2) as i64);
        }
        let x3 = (pack >> 48) as i16;
        if x3 > 0 {
            let c = if x3 > 255 { 255i64 } else { x3 as i64 };
            sum += c * c * (*ow_ptr.add(base + 3) as i64);
        }
    }
    sum
}

/// Evaluate the board from `side_to_move`'s perspective using 4-lane ReLU-sparsity skipping.
#[inline]
pub fn evaluate(acc: &Accumulator, side_to_move: usize, weights: &NnueWeightsAccount) -> i32 {
    let planes = acc.as_u64_planes();
    let sum = unsafe {
        let ow_ptr = weights.output_weights.as_ptr();
        dot_screlu_sparse_128(&planes[side_to_move], ow_ptr)
            + dot_screlu_sparse_128(&planes[side_to_move ^ 1], ow_ptr.add(HIDDEN))
    };

    let unsquared = (sum / (QA as i64)) + (weights.output_bias as i64);
    ((unsquared * (SCALE as i64)) / ((QA * QB) as i64)) as i32
}
