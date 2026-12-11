//! Compact bitboard chess representation and legal move generator optimized for Solana sBPF.

pub const WHITE: usize = 0;
pub const BLACK: usize = 1;

pub const PAWN: usize = 0;
pub const KNIGHT: usize = 1;
pub const BISHOP: usize = 2;
pub const ROOK: usize = 3;
pub const QUEEN: usize = 4;
pub const KING: usize = 5;
pub const NO_PIECE: u8 = 255;
pub const NO_SQ: u8 = 64;

// Castling bit flags
pub const CASTLE_WK: u8 = 1;
pub const CASTLE_WQ: u8 = 2;
pub const CASTLE_BK: u8 = 4;
pub const CASTLE_BQ: u8 = 8;

// Move encoding (16-bit):
// bits 0..6:   from square (0..63)
// bits 6..12:  to square (0..63)
// bits 12..16: flags
//   0 = quiet
//   1 = double pawn push
//   2 = king castle
//   3 = queen castle
//   4 = capture
//   5 = en-passant capture
//   8 = promo knight, 9 = promo bishop, 10 = promo rook, 11 = promo queen
//   12 = capture promo knight, 13 = capture promo bishop, 14 = capture promo rook, 15 = capture promo queen
pub type Move = u16;

pub const FLAG_QUIET: u16 = 0;
pub const FLAG_DOUBLE_PAWN: u16 = 1;
pub const FLAG_KING_CASTLE: u16 = 2;
pub const FLAG_QUEEN_CASTLE: u16 = 3;
pub const FLAG_CAPTURE: u16 = 4;
pub const FLAG_EP_CAPTURE: u16 = 5;
pub const FLAG_PROMO_N: u16 = 8;
pub const FLAG_PROMO_B: u16 = 9;
pub const FLAG_PROMO_R: u16 = 10;
pub const FLAG_PROMO_Q: u16 = 11;
pub const FLAG_CAP_PROMO_N: u16 = 12;
pub const FLAG_CAP_PROMO_B: u16 = 13;
pub const FLAG_CAP_PROMO_R: u16 = 14;
pub const FLAG_CAP_PROMO_Q: u16 = 15;

#[inline(always)]
pub const fn encode_move(from: u8, to: u8, flags: u16) -> Move {
    (from as u16) | ((to as u16) << 6) | (flags << 12)
}

#[inline(always)]
pub const fn move_from(mv: Move) -> usize {
    (mv & 0x3F) as usize
}

#[inline(always)]
pub const fn move_to(mv: Move) -> usize {
    ((mv >> 6) & 0x3F) as usize
}

#[inline(always)]
pub const fn move_flags(mv: Move) -> u16 {
    mv >> 12
}

#[inline(always)]
pub const fn move_is_capture(mv: Move) -> bool {
    (mv >> 12) & 4 != 0
}

#[inline(always)]
pub const fn move_is_promo(mv: Move) -> bool {
    (mv >> 12) & 8 != 0
}

#[inline(always)]
pub const fn move_promo_piece(mv: Move) -> usize {
    (((mv >> 12) & 3) as usize) + KNIGHT
}

// Game status codes
pub const STATUS_ONGOING: u8 = 0;
pub const STATUS_WHITE_WINS: u8 = 1;
pub const STATUS_BLACK_WINS: u8 = 2;
pub const STATUS_DRAW_STALEMATE: u8 = 3;
pub const STATUS_DRAW_FIFTY_MOVE: u8 = 4;
pub const STATUS_DRAW_INSUFFICIENT: u8 = 5;

/// Incremental NNUE 768-feature changes produced by a single chess move.
#[derive(Clone, Copy)]
pub struct FeatureDelta {
    pub num_subs: u8,
    pub num_adds: u8,
    pub subs_w: [u16; 2],
    pub subs_b: [u16; 2],
    pub adds_w: [u16; 2],
    pub adds_b: [u16; 2],
}

impl FeatureDelta {
    #[inline(always)]
    pub const fn new() -> Self {
        Self {
            num_subs: 0,
            num_adds: 0,
            subs_w: [0; 2],
            subs_b: [0; 2],
            adds_w: [0; 2],
            adds_b: [0; 2],
        }
    }

    #[inline(always)]
    pub fn push_sub(&mut self, color: usize, piece: usize, sq: usize) {
        let idx = self.num_subs as usize;
        self.subs_w[idx] = feature_idx_white(color, piece, sq);
        self.subs_b[idx] = feature_idx_black(color, piece, sq);
        self.num_subs += 1;
    }

    #[inline(always)]
    pub fn push_add(&mut self, color: usize, piece: usize, sq: usize) {
        let idx = self.num_adds as usize;
        self.adds_w[idx] = feature_idx_white(color, piece, sq);
        self.adds_b[idx] = feature_idx_black(color, piece, sq);
        self.num_adds += 1;
    }
}

#[inline(always)]
pub const fn feature_idx_white(color: usize, piece: usize, sq: usize) -> u16 {
    (color * 384 + piece * 64 + sq) as u16
}

#[inline(always)]
pub const fn feature_idx_black(color: usize, piece: usize, sq: usize) -> u16 {
    ((1 - color) * 384 + piece * 64 + (sq ^ 56)) as u16
}

/// Compact 88-byte board state (zero-copy friendly, Copy in ~11 u64 registers).
#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct BoardState {
    pub pieces: [u64; 6],
    pub colors: [u64; 2],
    pub zobrist: u64,
    pub mailbox: [u8; 64], // piece_type (0..5) or NO_PIECE (255) for O(1) lookup!
    pub side_to_move: u8,
    pub castling: u8,
    pub ep_square: u8,
    pub halfmove: u8,
    pub fullmove: u16,
    pub king_sq: [u8; 2],
}

// Precomputed attack and Zobrist tables in .rodata
const DIR_N: usize = 0;
const DIR_NE: usize = 1;
const DIR_E: usize = 2;
const DIR_NW: usize = 3;
const DIR_S: usize = 4;
const DIR_SW: usize = 5;
const DIR_W: usize = 6;
const DIR_SE: usize = 7;

struct AttackTables {
    knight: [u64; 64],
    king: [u64; 64],
    pawn: [[u64; 64]; 2],
    rays: [[u64; 64]; 8],
    castling_mask: [u8; 64],
}

static TABLES: AttackTables = build_attack_tables();

const fn build_attack_tables() -> AttackTables {
    let mut knight = [0u64; 64];
    let mut king = [0u64; 64];
    let mut pawn = [[0u64; 64]; 2];
    let mut rays = [[0u64; 64]; 8];
    let mut castling_mask = [0x0Fu8; 64];

    castling_mask[0] = !CASTLE_WQ & 0x0F;
    castling_mask[4] = !(CASTLE_WK | CASTLE_WQ) & 0x0F;
    castling_mask[7] = !CASTLE_WK & 0x0F;
    castling_mask[56] = !CASTLE_BQ & 0x0F;
    castling_mask[60] = !(CASTLE_BK | CASTLE_BQ) & 0x0F;
    castling_mask[63] = !CASTLE_BK & 0x0F;

    let mut sq = 0usize;
    while sq < 64 {
        let r = (sq / 8) as i32;
        let f = (sq % 8) as i32;

        // Knight offsets
        let k_dr = [-2, -2, -1, -1, 1, 1, 2, 2];
        let k_df = [-1, 1, -2, 2, -2, 2, -1, 1];
        let mut i = 0;
        while i < 8 {
            let nr = r + k_dr[i];
            let nf = f + k_df[i];
            if nr >= 0 && nr < 8 && nf >= 0 && nf < 8 {
                knight[sq] |= 1u64 << (nr * 8 + nf);
            }
            i += 1;
        }

        // King offsets
        let kg_dr = [-1, -1, -1, 0, 0, 1, 1, 1];
        let kg_df = [-1, 0, 1, -1, 1, -1, 0, 1];
        let mut j = 0;
        while j < 8 {
            let nr = r + kg_dr[j];
            let nf = f + kg_df[j];
            if nr >= 0 && nr < 8 && nf >= 0 && nf < 8 {
                king[sq] |= 1u64 << (nr * 8 + nf);
            }
            j += 1;
        }

        // Pawn attacks
        if r + 1 < 8 {
            if f - 1 >= 0 {
                pawn[WHITE][sq] |= 1u64 << ((r + 1) * 8 + (f - 1));
            }
            if f + 1 < 8 {
                pawn[WHITE][sq] |= 1u64 << ((r + 1) * 8 + (f + 1));
            }
        }
        if r - 1 >= 0 {
            if f - 1 >= 0 {
                pawn[BLACK][sq] |= 1u64 << ((r - 1) * 8 + (f - 1));
            }
            if f + 1 < 8 {
                pawn[BLACK][sq] |= 1u64 << ((r - 1) * 8 + (f + 1));
            }
        }

        // Positive rays: N (0,+1), NE (+1,+1), E (+1,0), NW (-1,+1) -> strictly increasing sq index!
        // Wait: N is (+1 rank, 0 file) = +8; NE is (+1 rank, +1 file) = +9;
        // E is (0 rank, +1 file) = +1; NW is (+1 rank, -1 file) = +7! All > 0!
        let ray_dr = [1, 1, 0, 1, -1, -1, 0, -1];
        let ray_df = [0, 1, 1, -1, 0, -1, -1, 1];
        let mut d = 0;
        while d < 8 {
            let mut nr = r + ray_dr[d];
            let mut nf = f + ray_df[d];
            while nr >= 0 && nr < 8 && nf >= 0 && nf < 8 {
                rays[d][sq] |= 1u64 << (nr * 8 + nf);
                nr += ray_dr[d];
                nf += ray_df[d];
            }
            d += 1;
        }

        sq += 1;
    }

    AttackTables {
        knight,
        king,
        pawn,
        rays,
        castling_mask,
    }
}

struct ZobristKeys {
    piece_sq: [[[u64; 64]; 6]; 2],
    side: u64,
    castling: [u64; 16],
    ep_file: [u64; 8],
}

static ZOBRIST: ZobristKeys = build_zobrist();

const fn xorshift64(mut s: u64) -> (u64, u64) {
    s ^= s << 13;
    s ^= s >> 7;
    s ^= s << 17;
    (s, s.wrapping_mul(0x2545F4914F6CDD1D))
}

const fn build_zobrist() -> ZobristKeys {
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut piece_sq = [[[0u64; 64]; 6]; 2];
    let mut c = 0;
    while c < 2 {
        let mut p = 0;
        while p < 6 {
            let mut sq = 0;
            while sq < 64 {
                let (ns, val) = xorshift64(seed);
                seed = ns;
                piece_sq[c][p][sq] = val;
                sq += 1;
            }
            p += 1;
        }
        c += 1;
    }
    let (ns, side) = xorshift64(seed);
    seed = ns;
    let mut castling = [0u64; 16];
    let mut i = 0;
    while i < 16 {
        let (ns2, val) = xorshift64(seed);
        seed = ns2;
        castling[i] = val;
        i += 1;
    }
    let mut ep_file = [0u64; 8];
    let mut f = 0;
    while f < 8 {
        let (ns2, val) = xorshift64(seed);
        seed = ns2;
        ep_file[f] = val;
        f += 1;
    }
    ZobristKeys {
        piece_sq,
        side,
        castling,
        ep_file,
    }
}

#[inline(always)]
fn pos_ray(dir: usize, sq: usize, occ: u64) -> u64 {
    let attacks = TABLES.rays[dir][sq];
    let blockers = attacks & occ;
    if blockers != 0 {
        let first = blockers.trailing_zeros() as usize;
        attacks ^ TABLES.rays[dir][first]
    } else {
        attacks
    }
}

#[inline(always)]
fn neg_ray(dir: usize, sq: usize, occ: u64) -> u64 {
    let attacks = TABLES.rays[dir][sq];
    let blockers = attacks & occ;
    if blockers != 0 {
        let first = 63 - (blockers.leading_zeros() as usize);
        attacks ^ TABLES.rays[dir][first]
    } else {
        attacks
    }
}

#[inline(always)]
pub fn bishop_attacks(sq: usize, occ: u64) -> u64 {
    pos_ray(DIR_NE, sq, occ)
        | pos_ray(DIR_NW, sq, occ)
        | neg_ray(DIR_SW, sq, occ)
        | neg_ray(DIR_SE, sq, occ)
}

#[inline(always)]
pub fn rook_attacks(sq: usize, occ: u64) -> u64 {
    pos_ray(DIR_N, sq, occ)
        | pos_ray(DIR_E, sq, occ)
        | neg_ray(DIR_S, sq, occ)
        | neg_ray(DIR_W, sq, occ)
}

impl BoardState {
    pub fn startpos() -> Self {
        let mut b = Self {
            pieces: [
                0x00FF_0000_0000_FF00, // Pawns
                0x4200_0000_0000_0042, // Knights
                0x2400_0000_0000_0024, // Bishops
                0x8100_0000_0000_0081, // Rooks
                0x0800_0000_0000_0008, // Queens
                0x1000_0000_0000_0010, // Kings
            ],
            colors: [
                0x0000_0000_0000_FFFF, // White
                0xFFFF_0000_0000_0000, // Black
            ],
            zobrist: 0,
            mailbox: [NO_PIECE; 64],
            side_to_move: WHITE as u8,
            castling: CASTLE_WK | CASTLE_WQ | CASTLE_BK | CASTLE_BQ,
            ep_square: NO_SQ,
            halfmove: 0,
            fullmove: 1,
            king_sq: [4, 60],
        };
        for p in 0..6 {
            let mut bb = b.pieces[p];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                b.mailbox[sq] = p as u8;
            }
        }
        b.zobrist = b.compute_zobrist();
        b
    }

    pub fn compute_zobrist(&self) -> u64 {
        let mut h = 0u64;
        for c in 0..2 {
            let mut bb = self.colors[c];
            while bb != 0 {
                let sq = bb.trailing_zeros() as usize;
                bb &= bb - 1;
                let p = self.mailbox[sq] as usize;
                h ^= ZOBRIST.piece_sq[c][p][sq];
            }
        }
        if self.side_to_move == BLACK as u8 {
            h ^= ZOBRIST.side;
        }
        h ^= ZOBRIST.castling[(self.castling & 0x0F) as usize];
        if self.ep_square < 64 {
            h ^= ZOBRIST.ep_file[(self.ep_square & 7) as usize];
        }
        h
    }

    #[inline(always)]
    pub fn occ(&self) -> u64 {
        self.colors[WHITE] | self.colors[BLACK]
    }

    #[inline(always)]
    pub fn is_attacked_by_pawn(&self, sq: usize, by_color: usize) -> bool {
        (TABLES.pawn[by_color ^ 1][sq] & self.pieces[PAWN] & self.colors[by_color]) != 0
    }

    /// Ultra-fast capture & promotion generator for Quiescence Search targeting only `target_bb`
    /// (enemy pieces valuable enough to beat delta pruning). Returns in ~10 CUs when empty!
    pub fn generate_captures_onto(&self, out: &mut [Move; 256], target_bb: u64) -> usize {
        let us = self.side_to_move as usize;
        let us_bb = self.colors[us];
        let pawns = self.pieces[PAWN] & us_bb;
        let promo_mask = if us == WHITE {
            0x00FF_0000_0000_0000u64
        } else {
            0x0000_0000_0000_FF00u64
        };
        if target_bb == 0 && (pawns & promo_mask) == 0 && self.ep_square >= 64 {
            return 0;
        }
        let occ = us_bb | self.colors[us ^ 1];
        let empty = !occ;
        let mut count = 0usize;

        // 1. Pawns
        if us == WHITE {
            let promo_pawns = pawns & promo_mask;
            let non_promo = pawns ^ promo_pawns;
            if promo_pawns != 0 {
                let mut push = (promo_pawns << 8) & empty;
                while push != 0 {
                    let to = push.trailing_zeros() as u8;
                    push &= push - 1;
                    out[count] = encode_move(to - 8, to, FLAG_PROMO_Q);
                    count += 1;
                }
                let mut cap_l = ((promo_pawns & !0x0101_0101_0101_0101) << 7) & self.colors[BLACK];
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    out[count] = encode_move(to - 7, to, FLAG_CAP_PROMO_Q);
                    count += 1;
                }
                let mut cap_r = ((promo_pawns & !0x8080_8080_8080_8080) << 9) & self.colors[BLACK];
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    out[count] = encode_move(to - 9, to, FLAG_CAP_PROMO_Q);
                    count += 1;
                }
            }
            if target_bb != 0 {
                let mut cap_l = ((non_promo & !0x0101_0101_0101_0101) << 7) & target_bb;
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    out[count] = encode_move(to - 7, to, FLAG_CAPTURE);
                    count += 1;
                }
                let mut cap_r = ((non_promo & !0x8080_8080_8080_8080) << 9) & target_bb;
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    out[count] = encode_move(to - 9, to, FLAG_CAPTURE);
                    count += 1;
                }
            }
            if self.ep_square < 64 {
                let ep = self.ep_square as usize;
                let mut att = TABLES.pawn[BLACK][ep] & non_promo;
                while att != 0 {
                    let from = att.trailing_zeros() as u8;
                    att &= att - 1;
                    out[count] = encode_move(from, ep as u8, FLAG_EP_CAPTURE);
                    count += 1;
                }
            }
        } else {
            let promo_pawns = pawns & promo_mask;
            let non_promo = pawns ^ promo_pawns;
            if promo_pawns != 0 {
                let mut push = (promo_pawns >> 8) & empty;
                while push != 0 {
                    let to = push.trailing_zeros() as u8;
                    push &= push - 1;
                    out[count] = encode_move(to + 8, to, FLAG_PROMO_Q);
                    count += 1;
                }
                let mut cap_l = ((promo_pawns & !0x0101_0101_0101_0101) >> 9) & self.colors[WHITE];
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    out[count] = encode_move(to + 9, to, FLAG_CAP_PROMO_Q);
                    count += 1;
                }
                let mut cap_r = ((promo_pawns & !0x8080_8080_8080_8080) >> 7) & self.colors[WHITE];
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    out[count] = encode_move(to + 7, to, FLAG_CAP_PROMO_Q);
                    count += 1;
                }
            }
            if target_bb != 0 {
                let mut cap_l = ((non_promo & !0x0101_0101_0101_0101) >> 9) & target_bb;
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    out[count] = encode_move(to + 9, to, FLAG_CAPTURE);
                    count += 1;
                }
                let mut cap_r = ((non_promo & !0x8080_8080_8080_8080) >> 7) & target_bb;
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    out[count] = encode_move(to + 7, to, FLAG_CAPTURE);
                    count += 1;
                }
            }
            if self.ep_square < 64 {
                let ep = self.ep_square as usize;
                let mut att = TABLES.pawn[WHITE][ep] & non_promo;
                while att != 0 {
                    let from = att.trailing_zeros() as u8;
                    att &= att - 1;
                    out[count] = encode_move(from, ep as u8, FLAG_EP_CAPTURE);
                    count += 1;
                }
            }
        }

        if target_bb == 0 {
            return count;
        }

        let mut knights = self.pieces[KNIGHT] & us_bb;
        while knights != 0 {
            let from = knights.trailing_zeros() as usize;
            knights &= knights - 1;
            let mut caps = TABLES.knight[from] & target_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
        }

        let mut bishops = self.pieces[BISHOP] & us_bb;
        while bishops != 0 {
            let from = bishops.trailing_zeros() as usize;
            bishops &= bishops - 1;
            let mut caps = bishop_attacks(from, occ) & target_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
        }

        let mut rooks = self.pieces[ROOK] & us_bb;
        while rooks != 0 {
            let from = rooks.trailing_zeros() as usize;
            rooks &= rooks - 1;
            let mut caps = rook_attacks(from, occ) & target_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
        }

        let mut queens = self.pieces[QUEEN] & us_bb;
        while queens != 0 {
            let from = queens.trailing_zeros() as usize;
            queens &= queens - 1;
            let mut caps = (bishop_attacks(from, occ) | rook_attacks(from, occ)) & target_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
        }

        let k_from = self.king_sq[us] as usize;
        let mut k_caps = TABLES.king[k_from] & target_bb;
        while k_caps != 0 {
            let to = k_caps.trailing_zeros() as u8;
            k_caps &= k_caps - 1;
            out[count] = encode_move(k_from as u8, to, FLAG_CAPTURE);
            count += 1;
        }

        count
    }

    #[inline(always)]
    pub fn is_square_attacked(&self, sq: usize, by_color: usize) -> bool {
        let enemy = self.colors[by_color];
        if (TABLES.knight[sq] & self.pieces[KNIGHT] & enemy) != 0 {
            return true;
        }
        if (TABLES.pawn[by_color ^ 1][sq] & self.pieces[PAWN] & enemy) != 0 {
            return true;
        }
        if (TABLES.king[sq] & self.pieces[KING] & enemy) != 0 {
            return true;
        }
        let occ = self.occ();
        let bq = (self.pieces[BISHOP] | self.pieces[QUEEN]) & enemy;
        if bq != 0 && (bishop_attacks(sq, occ) & bq) != 0 {
            return true;
        }
        let rq = (self.pieces[ROOK] | self.pieces[QUEEN]) & enemy;
        if rq != 0 && (rook_attacks(sq, occ) & rq) != 0 {
            return true;
        }
        false
    }

    #[inline(always)]
    pub fn in_check(&self, color: usize) -> bool {
        self.is_square_attacked(self.king_sq[color] as usize, color ^ 1)
    }

    #[inline(always)]
    pub fn has_non_pawn_material(&self, color: usize) -> bool {
        let own = self.colors[color];
        (own & !(self.pieces[PAWN] | self.pieces[KING])) != 0
    }

    pub fn is_insufficient_material(&self) -> bool {
        if (self.pieces[PAWN] | self.pieces[ROOK] | self.pieces[QUEEN]) != 0 {
            return false;
        }
        let minors = self.pieces[KNIGHT] | self.pieces[BISHOP];
        minors.count_ones() <= 1
    }

    /// Generate pseudo-legal moves into `out` (either all moves, or noisy moves only for quiescence).
    pub fn generate_pseudo_moves(&self, out: &mut [Move; 256], captures_only: bool) -> usize {
        let us = self.side_to_move as usize;
        let them = us ^ 1;
        let us_bb = self.colors[us];
        let them_bb = self.colors[them];
        let occ = us_bb | them_bb;
        let empty = !occ;
        let mut count = 0usize;

        // 1. Pawns
        let pawns = self.pieces[PAWN] & us_bb;
        if us == WHITE {
            let promo_pawns = pawns & 0x00FF_0000_0000_0000;
            let non_promo = pawns ^ promo_pawns;

            // Promotions (push + captures)
            if promo_pawns != 0 {
                let mut push = (promo_pawns << 8) & empty;
                while push != 0 {
                    let to = push.trailing_zeros() as u8;
                    push &= push - 1;
                    let from = to - 8;
                    out[count] = encode_move(from, to, FLAG_PROMO_Q);
                    count += 1;
                    if !captures_only {
                        out[count] = encode_move(from, to, FLAG_PROMO_N);
                        out[count + 1] = encode_move(from, to, FLAG_PROMO_R);
                        out[count + 2] = encode_move(from, to, FLAG_PROMO_B);
                        count += 3;
                    }
                }
                let mut cap_l = ((promo_pawns & !0x0101_0101_0101_0101) << 7) & them_bb;
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    let from = to - 7;
                    out[count] = encode_move(from, to, FLAG_CAP_PROMO_Q);
                    out[count + 1] = encode_move(from, to, FLAG_CAP_PROMO_N);
                    out[count + 2] = encode_move(from, to, FLAG_CAP_PROMO_R);
                    out[count + 3] = encode_move(from, to, FLAG_CAP_PROMO_B);
                    count += 4;
                }
                let mut cap_r = ((promo_pawns & !0x8080_8080_8080_8080) << 9) & them_bb;
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    let from = to - 9;
                    out[count] = encode_move(from, to, FLAG_CAP_PROMO_Q);
                    out[count + 1] = encode_move(from, to, FLAG_CAP_PROMO_N);
                    out[count + 2] = encode_move(from, to, FLAG_CAP_PROMO_R);
                    out[count + 3] = encode_move(from, to, FLAG_CAP_PROMO_B);
                    count += 4;
                }
            }

            // Captures
            let mut cap_l = ((non_promo & !0x0101_0101_0101_0101) << 7) & them_bb;
            while cap_l != 0 {
                let to = cap_l.trailing_zeros() as u8;
                cap_l &= cap_l - 1;
                out[count] = encode_move(to - 7, to, FLAG_CAPTURE);
                count += 1;
            }
            let mut cap_r = ((non_promo & !0x8080_8080_8080_8080) << 9) & them_bb;
            while cap_r != 0 {
                let to = cap_r.trailing_zeros() as u8;
                cap_r &= cap_r - 1;
                out[count] = encode_move(to - 9, to, FLAG_CAPTURE);
                count += 1;
            }

            // En-passant
            if self.ep_square < 64 {
                let ep = self.ep_square as usize;
                let attackers = TABLES.pawn[BLACK][ep] & non_promo;
                let mut att = attackers;
                while att != 0 {
                    let from = att.trailing_zeros() as u8;
                    att &= att - 1;
                    out[count] = encode_move(from, ep as u8, FLAG_EP_CAPTURE);
                    count += 1;
                }
            }

            // Quiet pushes
            if !captures_only {
                let single = (non_promo << 8) & empty;
                let mut dbl = ((single & 0x0000_0000_00FF_0000) << 8) & empty;
                let mut s = single;
                while s != 0 {
                    let to = s.trailing_zeros() as u8;
                    s &= s - 1;
                    out[count] = encode_move(to - 8, to, FLAG_QUIET);
                    count += 1;
                }
                while dbl != 0 {
                    let to = dbl.trailing_zeros() as u8;
                    dbl &= dbl - 1;
                    out[count] = encode_move(to - 16, to, FLAG_DOUBLE_PAWN);
                    count += 1;
                }
            }
        } else {
            // BLACK pawns
            let promo_pawns = pawns & 0x0000_0000_0000_FF00;
            let non_promo = pawns ^ promo_pawns;

            if promo_pawns != 0 {
                let mut push = (promo_pawns >> 8) & empty;
                while push != 0 {
                    let to = push.trailing_zeros() as u8;
                    push &= push - 1;
                    let from = to + 8;
                    out[count] = encode_move(from, to, FLAG_PROMO_Q);
                    count += 1;
                    if !captures_only {
                        out[count] = encode_move(from, to, FLAG_PROMO_N);
                        out[count + 1] = encode_move(from, to, FLAG_PROMO_R);
                        out[count + 2] = encode_move(from, to, FLAG_PROMO_B);
                        count += 3;
                    }
                }
                let mut cap_l = ((promo_pawns & !0x0101_0101_0101_0101) >> 9) & them_bb;
                while cap_l != 0 {
                    let to = cap_l.trailing_zeros() as u8;
                    cap_l &= cap_l - 1;
                    let from = to + 9;
                    out[count] = encode_move(from, to, FLAG_CAP_PROMO_Q);
                    out[count + 1] = encode_move(from, to, FLAG_CAP_PROMO_N);
                    out[count + 2] = encode_move(from, to, FLAG_CAP_PROMO_R);
                    out[count + 3] = encode_move(from, to, FLAG_CAP_PROMO_B);
                    count += 4;
                }
                let mut cap_r = ((promo_pawns & !0x8080_8080_8080_8080) >> 7) & them_bb;
                while cap_r != 0 {
                    let to = cap_r.trailing_zeros() as u8;
                    cap_r &= cap_r - 1;
                    let from = to + 7;
                    out[count] = encode_move(from, to, FLAG_CAP_PROMO_Q);
                    out[count + 1] = encode_move(from, to, FLAG_CAP_PROMO_N);
                    out[count + 2] = encode_move(from, to, FLAG_CAP_PROMO_R);
                    out[count + 3] = encode_move(from, to, FLAG_CAP_PROMO_B);
                    count += 4;
                }
            }

            let mut cap_l = ((non_promo & !0x0101_0101_0101_0101) >> 9) & them_bb;
            while cap_l != 0 {
                let to = cap_l.trailing_zeros() as u8;
                cap_l &= cap_l - 1;
                out[count] = encode_move(to + 9, to, FLAG_CAPTURE);
                count += 1;
            }
            let mut cap_r = ((non_promo & !0x8080_8080_8080_8080) >> 7) & them_bb;
            while cap_r != 0 {
                let to = cap_r.trailing_zeros() as u8;
                cap_r &= cap_r - 1;
                out[count] = encode_move(to + 7, to, FLAG_CAPTURE);
                count += 1;
            }

            if self.ep_square < 64 {
                let ep = self.ep_square as usize;
                let attackers = TABLES.pawn[WHITE][ep] & non_promo;
                let mut att = attackers;
                while att != 0 {
                    let from = att.trailing_zeros() as u8;
                    att &= att - 1;
                    out[count] = encode_move(from, ep as u8, FLAG_EP_CAPTURE);
                    count += 1;
                }
            }

            if !captures_only {
                let single = (non_promo >> 8) & empty;
                let mut dbl = ((single & 0x0000_FF00_0000_0000) >> 8) & empty;
                let mut s = single;
                while s != 0 {
                    let to = s.trailing_zeros() as u8;
                    s &= s - 1;
                    out[count] = encode_move(to + 8, to, FLAG_QUIET);
                    count += 1;
                }
                while dbl != 0 {
                    let to = dbl.trailing_zeros() as u8;
                    dbl &= dbl - 1;
                    out[count] = encode_move(to + 16, to, FLAG_DOUBLE_PAWN);
                    count += 1;
                }
            }
        }

        // 2. Knights
        let mut knights = self.pieces[KNIGHT] & us_bb;
        while knights != 0 {
            let from = knights.trailing_zeros() as usize;
            knights &= knights - 1;
            let att = TABLES.knight[from];
            let mut caps = att & them_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
            if !captures_only {
                let mut quiets = att & empty;
                while quiets != 0 {
                    let to = quiets.trailing_zeros() as u8;
                    quiets &= quiets - 1;
                    out[count] = encode_move(from as u8, to, FLAG_QUIET);
                    count += 1;
                }
            }
        }

        // 3. Bishops + Queens (diagonal) & Rooks + Queens (orthogonal)
        let mut bishops = self.pieces[BISHOP] & us_bb;
        while bishops != 0 {
            let from = bishops.trailing_zeros() as usize;
            bishops &= bishops - 1;
            let att = bishop_attacks(from, occ);
            let mut caps = att & them_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
            if !captures_only {
                let mut quiets = att & empty;
                while quiets != 0 {
                    let to = quiets.trailing_zeros() as u8;
                    quiets &= quiets - 1;
                    out[count] = encode_move(from as u8, to, FLAG_QUIET);
                    count += 1;
                }
            }
        }

        let mut rooks = self.pieces[ROOK] & us_bb;
        while rooks != 0 {
            let from = rooks.trailing_zeros() as usize;
            rooks &= rooks - 1;
            let att = rook_attacks(from, occ);
            let mut caps = att & them_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
            if !captures_only {
                let mut quiets = att & empty;
                while quiets != 0 {
                    let to = quiets.trailing_zeros() as u8;
                    quiets &= quiets - 1;
                    out[count] = encode_move(from as u8, to, FLAG_QUIET);
                    count += 1;
                }
            }
        }

        let mut queens = self.pieces[QUEEN] & us_bb;
        while queens != 0 {
            let from = queens.trailing_zeros() as usize;
            queens &= queens - 1;
            let att = bishop_attacks(from, occ) | rook_attacks(from, occ);
            let mut caps = att & them_bb;
            while caps != 0 {
                let to = caps.trailing_zeros() as u8;
                caps &= caps - 1;
                out[count] = encode_move(from as u8, to, FLAG_CAPTURE);
                count += 1;
            }
            if !captures_only {
                let mut quiets = att & empty;
                while quiets != 0 {
                    let to = quiets.trailing_zeros() as u8;
                    quiets &= quiets - 1;
                    out[count] = encode_move(from as u8, to, FLAG_QUIET);
                    count += 1;
                }
            }
        }

        // 4. King + Castling
        let k_from = self.king_sq[us] as usize;
        let k_att = TABLES.king[k_from];
        let mut k_caps = k_att & them_bb;
        while k_caps != 0 {
            let to = k_caps.trailing_zeros() as u8;
            k_caps &= k_caps - 1;
            out[count] = encode_move(k_from as u8, to, FLAG_CAPTURE);
            count += 1;
        }
        if !captures_only {
            let mut k_quiets = k_att & empty;
            while k_quiets != 0 {
                let to = k_quiets.trailing_zeros() as u8;
                k_quiets &= k_quiets - 1;
                out[count] = encode_move(k_from as u8, to, FLAG_QUIET);
                count += 1;
            }

            if us == WHITE {
                if (self.castling & CASTLE_WK) != 0
                    && (occ & 0x60) == 0
                    && !self.is_square_attacked(4, BLACK)
                    && !self.is_square_attacked(5, BLACK)
                    && !self.is_square_attacked(6, BLACK)
                {
                    out[count] = encode_move(4, 6, FLAG_KING_CASTLE);
                    count += 1;
                }
                if (self.castling & CASTLE_WQ) != 0
                    && (occ & 0x0E) == 0
                    && !self.is_square_attacked(4, BLACK)
                    && !self.is_square_attacked(3, BLACK)
                    && !self.is_square_attacked(2, BLACK)
                {
                    out[count] = encode_move(4, 2, FLAG_QUEEN_CASTLE);
                    count += 1;
                }
            } else {
                if (self.castling & CASTLE_BK) != 0
                    && (occ & (0x60u64 << 56)) == 0
                    && !self.is_square_attacked(60, WHITE)
                    && !self.is_square_attacked(61, WHITE)
                    && !self.is_square_attacked(62, WHITE)
                {
                    out[count] = encode_move(60, 62, FLAG_KING_CASTLE);
                    count += 1;
                }
                if (self.castling & CASTLE_BQ) != 0
                    && (occ & (0x0Eu64 << 56)) == 0
                    && !self.is_square_attacked(60, WHITE)
                    && !self.is_square_attacked(59, WHITE)
                    && !self.is_square_attacked(58, WHITE)
                {
                    out[count] = encode_move(60, 58, FLAG_QUEEN_CASTLE);
                    count += 1;
                }
            }
        }

        count
    }

    /// Apply a move onto a copied board (`Copy-Make`). Returns `Some((new_board, delta))` if legal,
    /// or `None` if the move leaves the moving side's King in check.
    #[inline]
    pub fn try_make_move(&self, mv: Move) -> Option<(Self, FeatureDelta)> {
        let mut next = *self;
        let mut delta = FeatureDelta::new();

        let us = next.side_to_move as usize;
        let them = us ^ 1;
        let from = move_from(mv);
        let to = move_to(mv);
        let flags = move_flags(mv);
        let piece = next.mailbox[from] as usize;

        // Clear old ep hash
        if next.ep_square < 64 {
            next.zobrist ^= ZOBRIST.ep_file[(next.ep_square & 7) as usize];
            next.ep_square = NO_SQ;
        }
        // Clear old castling hash
        next.zobrist ^= ZOBRIST.castling[(next.castling & 0x0F) as usize];

        let from_bit = 1u64 << from;
        let to_bit = 1u64 << to;

        // Remove moving piece from `from`
        next.pieces[piece] ^= from_bit;
        next.colors[us] ^= from_bit;
        next.mailbox[from] = NO_PIECE;
        next.zobrist ^= ZOBRIST.piece_sq[us][piece][from];
        delta.push_sub(us, piece, from);

        next.halfmove = next.halfmove.saturating_add(1);
        if piece == PAWN {
            next.halfmove = 0;
        }

        // Handle captures
        if flags == FLAG_EP_CAPTURE {
            let cap_sq = if us == WHITE { to - 8 } else { to + 8 };
            let cap_bit = 1u64 << cap_sq;
            next.pieces[PAWN] ^= cap_bit;
            next.colors[them] ^= cap_bit;
            next.mailbox[cap_sq] = NO_PIECE;
            next.zobrist ^= ZOBRIST.piece_sq[them][PAWN][cap_sq];
            delta.push_sub(them, PAWN, cap_sq);
        } else if (flags & 4) != 0 {
            let cap_piece = next.mailbox[to] as usize;
            next.pieces[cap_piece] ^= to_bit;
            next.colors[them] ^= to_bit;
            next.zobrist ^= ZOBRIST.piece_sq[them][cap_piece][to];
            delta.push_sub(them, cap_piece, to);
            next.halfmove = 0;
        }

        // Place arriving piece (or promoted piece) at `to`
        let placed_piece = if (flags & 8) != 0 {
            move_promo_piece(mv)
        } else {
            piece
        };
        next.pieces[placed_piece] |= to_bit;
        next.colors[us] |= to_bit;
        next.mailbox[to] = placed_piece as u8;
        next.zobrist ^= ZOBRIST.piece_sq[us][placed_piece][to];
        delta.push_add(us, placed_piece, to);

        if piece == KING {
            next.king_sq[us] = to as u8;
            if flags == FLAG_KING_CASTLE {
                let (r_from, r_to) = if us == WHITE { (7, 5) } else { (63, 61) };
                let r_mask = (1u64 << r_from) | (1u64 << r_to);
                next.pieces[ROOK] ^= r_mask;
                next.colors[us] ^= r_mask;
                next.mailbox[r_from] = NO_PIECE;
                next.mailbox[r_to] = ROOK as u8;
                next.zobrist ^= ZOBRIST.piece_sq[us][ROOK][r_from] ^ ZOBRIST.piece_sq[us][ROOK][r_to];
                delta.push_sub(us, ROOK, r_from);
                delta.push_add(us, ROOK, r_to);
            } else if flags == FLAG_QUEEN_CASTLE {
                let (r_from, r_to) = if us == WHITE { (0, 3) } else { (56, 59) };
                let r_mask = (1u64 << r_from) | (1u64 << r_to);
                next.pieces[ROOK] ^= r_mask;
                next.colors[us] ^= r_mask;
                next.mailbox[r_from] = NO_PIECE;
                next.mailbox[r_to] = ROOK as u8;
                next.zobrist ^= ZOBRIST.piece_sq[us][ROOK][r_from] ^ ZOBRIST.piece_sq[us][ROOK][r_to];
                delta.push_sub(us, ROOK, r_from);
                delta.push_add(us, ROOK, r_to);
            }
        }

        // Check legality: moving side's king cannot be left in check!
        if next.is_square_attacked(next.king_sq[us] as usize, them) {
            return None;
        }

        // Update castling & ep square
        next.castling &= TABLES.castling_mask[from] & TABLES.castling_mask[to];
        next.zobrist ^= ZOBRIST.castling[(next.castling & 0x0F) as usize];

        if flags == FLAG_DOUBLE_PAWN {
            let ep = if us == WHITE { from + 8 } else { from - 8 };
            next.ep_square = ep as u8;
            next.zobrist ^= ZOBRIST.ep_file[ep & 7];
        }

        next.side_to_move = them as u8;
        next.zobrist ^= ZOBRIST.side;
        if us == BLACK {
            next.fullmove = next.fullmove.saturating_add(1);
        }

        Some((next, delta))
    }

    /// Make a Null Move (pass turn for Null-Move Pruning). Caller must ensure `!in_check`.
    #[inline(always)]
    pub fn make_null_move(&self) -> Self {
        let mut next = *self;
        if next.ep_square < 64 {
            next.zobrist ^= ZOBRIST.ep_file[(next.ep_square & 7) as usize];
            next.ep_square = NO_SQ;
        }
        next.side_to_move ^= 1;
        next.zobrist ^= ZOBRIST.side;
        next
    }

    /// Match a user's `(from_sq, to_sq, promo_piece)` input against legal moves and return the encoded `Move`.
    /// `promo_piece`: 0 for non-promotion (or auto-queen), or KNIGHT..=QUEEN (1..=4).
    pub fn find_legal_move(&self, from_sq: u8, to_sq: u8, promo_piece: u8) -> Option<(Move, Self, FeatureDelta)> {
        let mut buf = [0u16; 256];
        let n = self.generate_pseudo_moves(&mut buf, false);
        let want_promo = if promo_piece >= KNIGHT as u8 && promo_piece <= QUEEN as u8 {
            promo_piece as usize
        } else {
            QUEEN
        };
        for i in 0..n {
            let mv = buf[i];
            if move_from(mv) == from_sq as usize && move_to(mv) == to_sq as usize {
                if move_is_promo(mv) && move_promo_piece(mv) != want_promo {
                    continue;
                }
                if let Some((next, delta)) = self.try_make_move(mv) {
                    return Some((mv, next, delta));
                }
            }
        }
        None
    }

    /// Evaluate terminal game status for `self` (before `side_to_move` moves).
    pub fn check_game_status(&self) -> u8 {
        if self.halfmove >= 100 {
            return STATUS_DRAW_FIFTY_MOVE;
        }
        if self.is_insufficient_material() {
            return STATUS_DRAW_INSUFFICIENT;
        }
        let mut buf = [0u16; 256];
        let n = self.generate_pseudo_moves(&mut buf, false);
        for i in 0..n {
            if self.try_make_move(buf[i]).is_some() {
                return STATUS_ONGOING;
            }
        }
        if self.in_check(self.side_to_move as usize) {
            if self.side_to_move == WHITE as u8 {
                STATUS_BLACK_WINS
            } else {
                STATUS_WHITE_WINS
            }
        } else {
            STATUS_DRAW_STALEMATE
        }
    }
}
