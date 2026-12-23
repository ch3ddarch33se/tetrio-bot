//! Kick-table lookup and the spin corner table (data generated into `kicks_data.rs`).

use crate::config::KickSet;
use crate::kicks_data::{CORNER_TABLE, KICK_TABLES};
use crate::piece::Piece;

/// `[from][to]` → kick list of `(dx, dy)` with dy positive = DOWN (TETR.IO table coordinates).
pub(crate) type Kicks = [[&'static [(i8, i8)]; 4]; 4];

/// Per rotation, four corners `(dx, dy, front_rotations)`.
pub type CornerTable = [[(i8, i8, u8); 4]; 4];

pub struct KickTable {
    pub kicks: Kicks,
    pub i_kicks: Option<Kicks>,
    pub i5_kicks: Option<Kicks>,
}

/// Kicks tried after the in-place test, in order. Empty = in-place only.
// src: triangle.js v4.2.8 engine/utils/kicks/index.ts performKick (`<piece>_kicks` if present, else `kicks`);
// TETR.IO client (tetrio.js 2026-12) GetPieceKickset (`kickset_special ? n[`${kickset_special}_kicks`] ?? n.kicks :
// n.kicks`; `kickset_special` is "i" for the I and "i5" for the I5). The client looks the table up only when
// `!(disallow_kick && !allow_o_kick)`: of the engine's pieces only the O has `disallow_kick`, and only ASC sets
// `allow_o_kick`, so the O kicks under ASC alone. Here the O takes its kickset's general table everywhere, which plays
// the same: outside ASC its four rotation states have identical cells and no additional offsets, so the in-place test
// never fails and no kick is tried (NOTES.md §2.1).
#[inline]
pub fn kick_list(kickset: KickSet, piece: Piece, from: u8, to: u8) -> &'static [(i8, i8)] {
    let t = &KICK_TABLES[kickset as usize];
    let table = match (piece, &t.i_kicks, &t.i5_kicks) {
        (Piece::I, Some(i), _) | (Piece::I5, _, Some(i)) => i,
        _ => &t.kicks,
    };
    table[(from & 3) as usize][(to & 3) as usize]
}

/// Spin corner table: per rotation four `(dx, dy, front_rotations)`; the corner cell is
/// `(x + dx + 1, y − dy − 1)` relative to the matrix box (dy positive = down), and it is a front corner
/// in rotation r iff bit r of `front_rotations` is set (T only). None for I, O and I5.
// src: triangle.js v4.2.8 engine/utils/kicks/data.ts cornerTable
#[inline]
pub fn corner_table(piece: Piece) -> Option<&'static CornerTable> {
    CORNER_TABLE[piece as usize].as_ref()
}
