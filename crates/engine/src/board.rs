//! Row-bitboard playfield. `y = 0` is the bottom row; bit x of `rows[y]` is cell (x, y).

use crate::zobrist;

/// Hidden rows above the visible field.
// src: triangle.js v4.2.8 classes/game/index.ts createEngine ("there's always a buffer of 20")
pub const BUFFER_ROWS: usize = 20;
pub const MAX_ROWS: usize = 64;
pub const MAX_WIDTH: usize = 24;

/// Garbage rows (bit y = row y): rows holding a garbage cell (TETR.IO "gb" or "gbd"). Every inserted line is one; a
/// starting map may put them anywhere. Rows that line clears skip: Quick Play fatigue lines (TETR.IO "gbd" rows,
/// `perma`) and All-Spin wound lines (unclearable but not perma), both garbage rows.
// src: TETR.IO client board manager RowHasGarbage (`some(e => ["gb", "gbd"].includes(e))`), GetFullLines (rows
// holding "gbd" never clear), PushLine positions "bottom" / "abovePerma" / "aboveUnclearable", LoadMap (`"#" ⇒
// "gb"`) (NOTES.md §2.9)
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Board {
    rows: [u32; MAX_ROWS],
    width: u8,
    height: u8,
    garbage: u64,
    unclearable: u64,
    perma: u64,
    hash: u64,
}

impl Board {
    pub fn new(width: u8, height: u8) -> Self {
        assert!(
            (1..=MAX_WIDTH).contains(&(width as usize)),
            "board width {width} out of range"
        );
        assert!(
            height as usize + BUFFER_ROWS <= MAX_ROWS,
            "board height {height} out of range"
        );
        Board {
            rows: [0; MAX_ROWS],
            width,
            height,
            garbage: 0,
            unclearable: 0,
            perma: 0,
            hash: 0,
        }
    }

    pub fn width(&self) -> usize {
        self.width as usize
    }

    pub fn height(&self) -> usize {
        self.height as usize
    }

    pub fn total_rows(&self) -> usize {
        self.height as usize + BUFFER_ROWS
    }

    pub fn row(&self, y: usize) -> u32 {
        self.rows[y]
    }

    /// Only the first `total_rows()` entries are meaningful (the rest are always 0).
    pub fn rows(&self) -> &[u32] {
        &self.rows
    }

    pub fn full_row(&self) -> u32 {
        (1u32 << self.width) - 1
    }

    /// Out of bounds counts as occupied.
    // src: triangle.js v4.2.8 engine/board/index.ts occupied
    #[inline]
    pub fn occupied(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.total_rows() as i32 {
            return true;
        }
        self.rows[y as usize] >> x & 1 != 0
    }

    /// True if any cell `(x + dx, y + dy)` is occupied or out of bounds.
    // src: triangle.js v4.2.8 engine/utils/kicks/index.ts legal
    #[inline]
    pub fn collides(&self, cells: &[(i8, i8)], x: i8, y: i8) -> bool {
        cells
            .iter()
            .any(|&(dx, dy)| self.occupied(x as i32 + dx as i32, y as i32 + dy as i32))
    }

    /// Writes the cells. The position must be legal (checked in debug builds).
    pub fn place(&mut self, cells: &[(i8, i8)], x: i8, y: i8) {
        debug_assert!(
            !self.collides(cells, x, y),
            "place() at an illegal position"
        );
        for &(dx, dy) in cells {
            let (cx, cy) = ((x + dx) as usize, (y + dy) as usize);
            self.rows[cy] |= 1 << cx;
            self.hash ^= zobrist::cell_key(cx, cy);
        }
    }

    /// Removes full rows (everything above shifts down); unclearable rows stay. Returns (lines cleared, cleared rows
    /// that were garbage rows).
    // src: triangle.js v4.2.8 engine/board/index.ts clearLines; TETR.IO client GetFullLines (no "gbd" cell)
    pub fn clear_lines(&mut self) -> (u8, u8) {
        let full = self.full_row();
        let total = self.total_rows();
        let clears = |r: usize| self.rows[r] == full && self.unclearable >> r & 1 == 0;
        let Some(first) = (0..total).find(|&r| clears(r)) else {
            return (0, 0);
        };
        self.hash ^= rows_hash(&self.rows[first..total], first);
        let below = (1u64 << first) - 1;
        if (self.unclearable | self.perma | self.garbage) & !below == 0 {
            // Fast path, same result: nothing but plain rows from `first` up, so the masks keep their bits (all below
            // `first`) and no garbage row is cleared.
            let mut w = first;
            for r in first..total {
                let row = self.rows[r];
                if row != full {
                    self.rows[w] = row;
                    w += 1;
                }
            }
            self.rows[w..total].fill(0);
            self.hash ^= rows_hash(&self.rows[first..total], first);
            return ((total - w) as u8, 0);
        }
        let (mut lines, mut garbage) = (0u8, 0u8);
        let (mut unclearable, mut perma, mut garbage_rows) = (
            self.unclearable & below,
            self.perma & below,
            self.garbage & below,
        );
        let mut w = first;
        for r in first..total {
            let row = self.rows[r];
            if row == full && self.unclearable >> r & 1 == 0 {
                lines += 1;
                garbage += (self.garbage >> r & 1) as u8;
            } else {
                self.rows[w] = row;
                unclearable |= (self.unclearable >> r & 1) << w;
                perma |= (self.perma >> r & 1) << w;
                garbage_rows |= (self.garbage >> r & 1) << w;
                w += 1;
            }
        }
        self.rows[w..total].fill(0);
        self.unclearable = unclearable;
        self.perma = perma;
        self.garbage = garbage_rows;
        self.hash ^= rows_hash(&self.rows[first..total], first);
        (lines, garbage)
    }

    /// Inserts `lines` garbage rows above the highest unclearable row (at the bottom without one), each full except a
    /// `hole_size`-wide hole at `column` (shifted left so it fits inside the board); rows pushed above the top are
    /// discarded.
    // src: triangle.js v4.2.8 engine/board/index.ts insertGarbage (row shifting); TETR.IO client PushLine (default
    // position "aboveUnclearable")
    pub fn insert_garbage(&mut self, column: u8, hole_size: u8, lines: u8) {
        let holes = self.hole_mask(column, hole_size);
        for _ in 0..(lines as usize).min(self.total_rows()) {
            self.insert_garbage_row(holes);
        }
    }

    /// The hole cells of a garbage line: `size` columns from `column`; what does not fit before the right wall
    /// continues left of `column`.
    // src: TETR.IO client (tetrio.js 2026-12) PushLine (hole set: `o = t + (o + 1) >= W ? -1 : …`)
    pub fn hole_mask(&self, column: u8, size: u8) -> u32 {
        let w = self.width as u32;
        let (column, size) = ((column as u32).min(w), (size as u32).min(w));
        let right = size.min(w - column);
        let start = column - (size - right).min(column);
        (((1u64 << size) - 1) << start) as u32
    }

    /// One garbage row (full except `holes`) above the highest unclearable row; returns its index.
    // src: TETR.IO client PushLine (position "aboveUnclearable": above HighestLineOfUnclearables)
    pub fn insert_garbage_row(&mut self, holes: u32) -> usize {
        let at = (64 - self.unclearable.leading_zeros()) as usize;
        self.insert_row(at, self.full_row() & !holes, false, false)
    }

    /// One full unclearable row: a fatigue line (`perma`, inserted at the bottom) or a closed wound line (inserted
    /// above the highest perma row; `open_unclearable_row` opens its holes later); returns its index.
    // src: TETR.IO client PushLine (position "bottom" for `unclearable` fatigue events, "abovePerma" for wounds:
    // above HighestLineOfPerma; a wound's hole cells are "gb" (neg), the others "gbd" (pos): no empty cell)
    pub fn insert_unclearable_row(&mut self, perma: bool) -> usize {
        let at = if perma {
            0
        } else {
            (64 - self.perma.leading_zeros()) as usize
        };
        self.insert_row(at, self.full_row(), true, perma)
    }

    /// Turns unclearable row `y` into an ordinary garbage row with `holes` emptied (a wound line running out).
    // src: TETR.IO client ProgressActor "wound_timer" (`"gb" → null, else → "gb"` across the row)
    pub fn open_unclearable_row(&mut self, y: usize, holes: u32) {
        debug_assert!(self.unclearable >> y & 1 != 0, "row {y} is not unclearable");
        self.unclearable &= !(1 << y);
        self.perma &= !(1 << y);
        let mut gone = self.rows[y] & holes;
        while gone != 0 {
            self.hash ^= zobrist::cell_key(gone.trailing_zeros() as usize, y);
            gone &= gone - 1;
        }
        self.rows[y] &= !holes;
    }

    /// Unclearable rows (bit y = row y).
    pub fn unclearable_rows(&self) -> u64 {
        self.unclearable
    }

    /// Perma (fatigue) rows, a subset of `unclearable_rows`.
    pub fn perma_rows(&self) -> u64 {
        self.perma
    }

    /// Inserts `row` at index `at` (garbage block); rows from `at` up move up one, the top row is discarded. Returns
    /// the index used (`at`, at most the top row).
    fn insert_row(&mut self, at: usize, row: u32, unclearable: bool, perma: bool) -> usize {
        let total = self.total_rows();
        let at = at.min(total - 1);
        let all = u64::MAX >> (64 - total);
        let shift = |m: u64| {
            let low = m & ((1u64 << at) - 1);
            (low | (m & !low) << 1) & all
        };
        self.rows.copy_within(at..total - 1, at + 1);
        self.rows[at] = row;
        self.unclearable = shift(self.unclearable) | (unclearable as u64) << at;
        self.perma = shift(self.perma) | (perma as u64) << at;
        self.garbage = shift(self.garbage) | 1 << at;
        self.hash = rows_hash(&self.rows[..total], 0);
        at
    }

    /// Removes the bottom `n` rows; everything above shifts down (Zen level-up).
    // src: TETR.IO client ZenLevelup (`board.pop(); board.unshift(empty row)` once per row holding garbage)
    pub fn remove_bottom_rows(&mut self, n: usize) {
        let total = self.total_rows();
        let n = n.min(total);
        self.rows.copy_within(n..total, 0);
        self.rows[total - n..total].fill(0);
        self.unclearable = self.unclearable.checked_shr(n as u32).unwrap_or(0);
        self.perma = self.perma.checked_shr(n as u32).unwrap_or(0);
        self.garbage = self.garbage.checked_shr(n as u32).unwrap_or(0);
        self.hash = rows_hash(&self.rows[..total], 0);
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().all(|&r| r == 0)
    }

    /// All clear: every row that is not unclearable is empty.
    // src: TETR.IO client IsEmptyWithUnclearable (rows of null / "gbd" only, or of "gb" / "gbd" only) and
    // IsEmptyWithPerma (the same without unclearable rows)
    pub fn all_clear(&self) -> bool {
        (0..self.total_rows()).all(|y| self.rows[y] == 0 || self.unclearable >> y & 1 != 0)
    }

    /// Number of garbage rows.
    pub fn garbage_rows(&self) -> usize {
        self.garbage.count_ones() as usize
    }

    /// Garbage rows (bit y = row y).
    pub fn garbage_mask(&self) -> u64 {
        self.garbage
    }

    /// Rows holding an ordinary garbage cell (TETR.IO "gb"): the garbage rows but the fatigue lines, whose cells are
    /// all "gbd". A closed wound line counts (its hole cells are "gb").
    // src: TETR.IO client CountGarbageLinesNoPerma (`board[s].some(e => "gb" === e)`), PushLine (fatigue `pos: "gbd"`,
    // `column: []`; wound `pos: "gbd", neg: "gb"`)
    pub fn garbage_rows_no_perma(&self) -> u32 {
        (self.garbage & !self.perma).count_ones()
    }

    /// Writes row `y` (a starting map): `cells` filled, a garbage row when `garbage`. Not for unclearable rows.
    pub fn set_row(&mut self, y: usize, cells: u32, garbage: bool) {
        assert!(
            y < self.total_rows() && cells <= self.full_row(),
            "set_row({y}, {cells:#x})"
        );
        let mut changed = self.rows[y] ^ cells;
        while changed != 0 {
            self.hash ^= zobrist::cell_key(changed.trailing_zeros() as usize, y);
            changed &= changed - 1;
        }
        self.rows[y] = cells;
        self.garbage = self.garbage & !(1 << y) | (garbage as u64) << y;
    }

    /// Highest occupied row + 1 (0 for an empty board).
    pub fn stack_height(&self) -> usize {
        self.rows.iter().rposition(|&r| r != 0).map_or(0, |y| y + 1)
    }

    /// Zobrist hash of the occupied cells.
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Test helper. Rows are given top to bottom and fill the bottom of a height-20 board; width = string length.
    /// '.' or ' ' = empty, 'G' = garbage cell (rows containing one become garbage rows), anything else = filled.
    pub fn from_strings(rows_top_to_bottom: &[&str]) -> Self {
        let width = rows_top_to_bottom.first().map_or(10, |r| r.chars().count());
        let mut b = Board::new(width as u8, 20);
        assert!(rows_top_to_bottom.len() <= b.total_rows(), "too many rows");
        for (y, s) in rows_top_to_bottom.iter().rev().enumerate() {
            assert_eq!(s.chars().count(), width, "row {y} has a different width");
            let mut row = 0u32;
            for (x, c) in s.chars().enumerate() {
                if c != '.' && c != ' ' {
                    row |= 1 << x;
                }
            }
            b.rows[y] = row;
            b.garbage |= (s.contains('G') as u64) << y;
        }
        b.hash = rows_hash(&b.rows[..b.total_rows()], 0);
        b
    }

    /// Rows top to bottom from max(stack height, visible height) down to row 0: '.' empty, 'G' a cell in a
    /// garbage row, '#' any other cell. Inverse of `from_strings` for height-20 boards. For tests and debugging.
    pub fn to_strings(&self) -> Vec<String> {
        let top = self.stack_height().max(self.height());
        (0..top)
            .rev()
            .map(|y| {
                let fill = if self.garbage >> y & 1 != 0 { 'G' } else { '#' };
                (0..self.width())
                    .map(|x| {
                        if self.rows[y] >> x & 1 != 0 {
                            fill
                        } else {
                            '.'
                        }
                    })
                    .collect()
            })
            .collect()
    }
}

/// XOR of the cell keys of `rows`, where `rows[0]` is board row `y0`.
fn rows_hash(rows: &[u32], y0: usize) -> u64 {
    let mut h = 0;
    for (i, &row) in rows.iter().enumerate() {
        let mut bits = row;
        while bits != 0 {
            h ^= zobrist::cell_key(bits.trailing_zeros() as usize, y0 + i);
            bits &= bits - 1;
        }
    }
    h
}
