//! Compile-time Zobrist key tables (splitmix64). `Board::hash` XORs the cell keys of occupied cells;
//! `Game::hash` XORs in the remaining keys below.

use crate::board::{MAX_ROWS, MAX_WIDTH};
use crate::piece::Piece;

/// b2b / combo values are clamped to `-1..=CLAMP_MAX` before hashing.
pub(crate) const CLAMP_MAX: i16 = 30;
/// Pending-garbage totals are clamped to `0..=PENDING_MAX`.
pub const PENDING_MAX: u32 = 40;
/// Number of upcoming queue slots that are hashed.
pub const QUEUE_SLOTS: usize = 7;

const fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

const fn keys<const N: usize>(stream: u64) -> [u64; N] {
    let mut state = stream.wrapping_mul(0xD1B5_4A32_D192_ED03);
    let mut out = [0u64; N];
    let mut i = 0;
    while i < N {
        out[i] = splitmix64(&mut state);
        i += 1;
    }
    out
}

const fn cell_table() -> [[u64; MAX_WIDTH]; MAX_ROWS] {
    let mut out = [[0u64; MAX_WIDTH]; MAX_ROWS];
    let mut state = 0x5EED_CE11_0000_0001u64;
    let mut y = 0;
    while y < MAX_ROWS {
        let mut x = 0;
        while x < MAX_WIDTH {
            out[y][x] = splitmix64(&mut state);
            x += 1;
        }
        y += 1;
    }
    out
}

const fn queue_table() -> [[u64; 8]; QUEUE_SLOTS] {
    let mut out = [[0u64; 8]; QUEUE_SLOTS];
    let mut s = 0;
    while s < QUEUE_SLOTS {
        out[s] = keys::<8>(100 + s as u64);
        s += 1;
    }
    out
}

static CELL: [[u64; MAX_WIDTH]; MAX_ROWS] = cell_table();
/// Index 8 = empty hold.
static HOLD: [u64; 9] = keys::<9>(1);
static HOLD_USED: [u64; 1] = keys::<1>(2);
static B2B: [u64; CLAMP_MAX as usize + 2] = keys::<{ CLAMP_MAX as usize + 2 }>(3);
static COMBO: [u64; CLAMP_MAX as usize + 2] = keys::<{ CLAMP_MAX as usize + 2 }>(4);
static CURRENT: [u64; 8] = keys::<8>(5);
static PENDING: [u64; PENDING_MAX as usize + 1] = keys::<{ PENDING_MAX as usize + 1 }>(6);
static QUEUE: [[u64; 8]; QUEUE_SLOTS] = queue_table();

#[inline]
pub fn cell_key(x: usize, y: usize) -> u64 {
    CELL[y][x]
}

pub(crate) fn hold_key(hold: Option<Piece>) -> u64 {
    HOLD[hold.map_or(8, |p| p as usize)]
}

/// 0 when the hold is still available.
pub fn hold_used_key(used: bool) -> u64 {
    if used {
        HOLD_USED[0]
    } else {
        0
    }
}

pub(crate) fn b2b_key(b2b: i16) -> u64 {
    B2B[(b2b.clamp(-1, CLAMP_MAX) + 1) as usize]
}

pub(crate) fn combo_key(combo: i16) -> u64 {
    COMBO[(combo.clamp(-1, CLAMP_MAX) + 1) as usize]
}

pub(crate) fn current_key(piece: Piece) -> u64 {
    CURRENT[piece as usize]
}

/// Key of `piece` in upcoming queue slot `slot` (< QUEUE_SLOTS).
pub(crate) fn queue_key(slot: usize, piece: Piece) -> u64 {
    QUEUE[slot][piece as usize]
}

pub(crate) fn pending_key(lines: u32) -> u64 {
    PENDING[lines.min(PENDING_MAX) as usize]
}

/// Everything but the board: XOR this with `Board::hash` for the full-state hash (`Game::hash`).
/// Only the first `QUEUE_SLOTS` queue entries are hashed.
pub fn state_key(
    current: Option<Piece>,
    hold: Option<Piece>,
    hold_used: bool,
    combo: crate::attack::ComboState,
    queue: &[Piece],
    pending: u32,
) -> u64 {
    let mut h = hold_key(hold)
        ^ hold_used_key(hold_used)
        ^ b2b_key(combo.b2b)
        ^ combo_key(combo.combo)
        ^ pending_key(pending);
    if let Some(p) = current {
        h ^= current_key(p);
    }
    for (slot, &p) in queue.iter().take(QUEUE_SLOTS).enumerate() {
        h ^= queue_key(slot, p);
    }
    h
}
