//! Tetromino identities, piece states and per-kickset cell tables.

use serde::{Deserialize, Serialize};

use crate::config::{KickSet, RuleConfig};
use crate::kicks_data::{ADDITIONAL_OFFSETS, MATRIX, MATRIX_CENTRE, MATRIX_I5, SPAWN_ROTATION};

/// The seven tetrominoes in TETR.IO's bag order, so RNG indices map directly, then the five-cell I5 that Quick
/// Play's zenith bag deals once per run (serde name "I5").
// src: triangle.js v4.2.8 engine/queue/rng/bag7.ts; TETR.IO client (tetrio.js 2026-12) `tetrominoes.i5`, PopulateBag
// case "zenith"
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Piece {
    Z,
    L,
    O,
    S,
    I,
    J,
    T,
    I5,
}

impl Piece {
    /// The seven tetrominoes in bag order (not the I5).
    pub const ALL: [Piece; 7] = [
        Piece::Z,
        Piece::L,
        Piece::O,
        Piece::S,
        Piece::I,
        Piece::J,
        Piece::T,
    ];

    /// The tetromino with this bag index (0..7).
    pub fn from_index(i: usize) -> Option<Piece> {
        Piece::ALL.get(i).copied()
    }

    /// One character per piece: the tetromino's letter, '5' for the I5.
    pub fn to_char(self) -> char {
        b"ZLOSIJT5"[self as usize] as char
    }

    /// Inverse of `to_char`; letters in upper or lower case.
    pub fn from_char(c: char) -> Option<Piece> {
        if c == '5' {
            return Some(Piece::I5);
        }
        Piece::ALL
            .into_iter()
            .find(|p| p.to_char() == c.to_ascii_uppercase())
    }

    /// Cells of the piece: 4, or 5 for the I5.
    #[inline]
    pub fn cell_count(self) -> usize {
        if self == Piece::I5 {
            5
        } else {
            4
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum Spin {
    #[default]
    None,
    Mini,
    Full,
}

/// `(x, y)` is the top-left corner of the piece's matrix box (TETR.IO `falling.location`, y floored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PieceState {
    pub piece: Piece,
    pub rot: u8,
    pub x: i8,
    pub y: i8,
}

/// Five slots per rotation; the tetrominoes use the first four.
type CellTable = [[[[(i8, i8); 5]; 4]; 8]; 8];

/// Board-space cell offsets `(bx + aox, −by − aoy)` with the kickset's additional offsets baked in.
/// Sign convention for `additional_offsets` (a decision, NOTES.md §2.1): aox positive = right, aoy positive = down.
const fn build_cells() -> CellTable {
    let mut out = [[[[(0i8, 0i8); 5]; 4]; 8]; 8];
    let mut k = 0;
    while k < 8 {
        let mut p = 0;
        while p < 8 {
            let mut r = 0;
            while r < 4 {
                let (aox, aoy) = ADDITIONAL_OFFSETS[k][p][r];
                let mut c = 0;
                while c < 4 + (p == Piece::I5 as usize) as usize {
                    let (bx, by) = if p == Piece::I5 as usize {
                        MATRIX_I5[r][c]
                    } else {
                        MATRIX[p][r][c]
                    };
                    out[k][p][r][c] = (bx + aox, -by - aoy);
                    c += 1;
                }
                r += 1;
            }
            p += 1;
        }
        k += 1;
    }
    out
}

static CELLS: CellTable = build_cells();

/// Cell offsets relative to the state's `(x, y)`: cell = `(x + dx, y + dy)`; `piece.cell_count()` of them.
/// `dy <= 0` except for ASC's I piece in rotation 3, whose offset lifts it one row above the box.
#[inline]
pub fn cells(kickset: KickSet, piece: Piece, rot: u8) -> &'static [(i8, i8)] {
    &CELLS[kickset as usize][piece as usize][(rot & 3) as usize][..piece.cell_count()]
}

/// `cells()` as a fixed-size array, for hot loops that the compiler should unroll; `N` must equal
/// `piece.cell_count()` (checked in debug builds).
#[inline(always)]
pub(crate) fn cells_n<const N: usize>(
    kickset: KickSet,
    piece: Piece,
    rot: u8,
) -> &'static [(i8, i8); N] {
    debug_assert_eq!(N, piece.cell_count());
    CELLS[kickset as usize][piece as usize][(rot & 3) as usize]
        .first_chunk::<N>()
        .expect("at most five cells")
}

/// The state a freshly spawned piece occupies.
// src: TETR.IO client (tetrio.js 2026-12) Next: centre column `ceil(W/2) − 1` (+ the rotation's offset, which `cells()`
// already bakes in) and centre row `B − 2.04` (top-down), the box `dx` columns left of and `dy` rows above the
// centre (`MATRIX_CENTRE`: dx 1 for Z L S I J T, 0 for O (NOTES.md §2.1), 2 for the I5; dy 1, 2 for the I5). Equal to
// triangle's floor(W/2 − matrix.w/2) on even widths; I and O differ on odd widths.
// src: triangle.js v4.2.8 engine/utils/tetromino/index.ts constructor (y = height + 2.04, floored; rotation = spawn_rotation)
pub fn spawn_state(rules: &RuleConfig, piece: Piece) -> PieceState {
    let w = rules.board_width as i8;
    let (dx, dy) = MATRIX_CENTRE[piece as usize];
    PieceState {
        piece,
        rot: SPAWN_ROTATION[rules.kickset as usize][piece as usize],
        x: (w + 1) / 2 - 1 - dx,
        y: rules.board_height as i8 + 1 + dy,
    }
}
