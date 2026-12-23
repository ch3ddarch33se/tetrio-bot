//! Static evaluation of a `State` and transition rewards of an `Outcome` (NOTES.md §3.4), both linear in
//! `Weights`. Features come from column heights and row bitboards; nothing allocates.
//!
//! Scaling: heights are expressed in rows of a 20-row field (`× 20 / board_height`) and per-column sums in columns
//! of a 10-wide field (`× 10 / board_width`); danger thresholds are fractions of the visible field, i.e. relative to
//! the spawn area just above it. Counts of cells (holes, overhangs, transitions) are not scaled.
//!
//! Covered cells: a covered empty cell 4-connected (through empty cells) to the open sky is an *overhang* — a tuck,
//! T-slot or spin cavity a piece may still reach — and is weighted separately from a closed *hole*. Under spin rules
//! in which immobile non-T pieces score (`all`, `all+`, `all-mini`, `all-mini+`, `mini-only`) the cavities get an
//! extra positive feature, `spin_cavity`: the lines cleared by the best immobile fit of a Z/L/S/J/I piece (any
//! orientation) that the piece can enter by a rotation as its last move (`Evaluator::spin_enters`). T-slots have
//! their own detectors (`tsd`, `tst`).
//!
//! Garbage columns: lines of one attack share their hole column, and once the top one is dug out the column below is a
//! well that clears a line per cell. So in a run of garbage lines whose holes line up only the top hole counts (as a
//! hole or overhang, and towards `covered`); the cells under it count nothing.

use serde::Serialize;
use tb_engine::attack::{Clear, ComboState};
use tb_engine::config::{AllClear, BagType, KickSet, RuleConfig, SpinRule};
use tb_engine::kicks::kick_list;
use tb_engine::movegen::Placement;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::scoring;
use tb_engine::{Piece, PieceState, Spin, MAX_ROWS, MAX_WIDTH};

use crate::fmath;
use crate::sim::{stack_top, Outcome, State};
use crate::weights::Weights;

/// Coveredness counts at most this many rows above a covered cell.
const COVER_CAP: i32 = 6;
/// Well depth is counted up to this many rows.
const WELL_CAP: u32 = 5;
/// A perfect clear is considered within this many rows.
const PC_ROWS: usize = 4;
/// Covered rows above the lowest one that spin cavities are searched around.
const CAVITY_ROWS: usize = 8;
/// Distinct orientations of Z, L, S, J, I.
const MAX_SHAPES: usize = 14;
/// The pieces whose immobile fits score as spin cavities.
const CAVITY_PIECES: [Piece; 5] = [Piece::Z, Piece::L, Piece::S, Piece::J, Piece::I];

/// Static features of a state; `value = Σ weight × feature` (field names = the `Weights` fields).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Features {
    pub height: f32,
    pub height_half: f32,
    pub height_3q: f32,
    pub bumpiness: f32,
    pub bumpiness_sq: f32,
    pub holes: f32,
    pub covered: f32,
    pub overhangs: f32,
    pub row_transitions: f32,
    pub well_depth: f32,
    pub well_center: f32,
    pub i_deps: f32,
    pub tsd: f32,
    pub tst: f32,
    pub spin_cavity: f32,
    pub b2b_chain: f32,
    pub b2b_level: f32,
    pub surge: f32,
    pub combo: f32,
    pub garbage_active: f32,
    pub garbage_travel: f32,
    pub garbage_rows: f32,
    pub garbage_cover: f32,
    pub pc_hint: f32,
}

impl Features {
    pub(crate) fn dot(&self, w: &Weights) -> f32 {
        w.height * self.height
            + w.height_half * self.height_half
            + w.height_3q * self.height_3q
            + w.bumpiness * self.bumpiness
            + w.bumpiness_sq * self.bumpiness_sq
            + w.holes * self.holes
            + w.covered * self.covered
            + w.overhangs * self.overhangs
            + w.row_transitions * self.row_transitions
            + w.well_depth * self.well_depth
            + w.well_center * self.well_center
            + w.i_deps * self.i_deps
            + w.tsd * self.tsd
            + w.tst * self.tst
            + w.spin_cavity * self.spin_cavity
            + w.b2b_chain * self.b2b_chain
            + w.b2b_level * self.b2b_level
            + w.surge * self.surge
            + w.combo * self.combo
            + w.garbage_active * self.garbage_active
            + w.garbage_travel * self.garbage_travel
            + w.garbage_rows * self.garbage_rows
            + w.garbage_cover * self.garbage_cover
            + w.pc_hint * self.pc_hint
    }
}

/// One orientation of a piece: cells `(dx >= 0, dy <= 0)` relative to its top-left, as bit masks per row offset.
#[derive(Clone, Copy, Debug, Default)]
struct Shape {
    /// `rows[k]` = the cells in row `y − k` (bit dx).
    rows: [u32; 4],
    /// Number of rows spanned.
    height: u8,
}

/// A cavity shape's row that can fill a run of empty cells: the row `row` of shape `shape` is the run shifted left
/// by `shift`.
#[derive(Clone, Copy, Debug, Default)]
struct Fit {
    shape: u8,
    row: u8,
    shift: u8,
}

/// Per-ruleset evaluation context (cheap to build; build once per search).
#[derive(Clone, Debug)]
pub struct Evaluator {
    width: usize,
    height: usize,
    total_rows: usize,
    full: u32,
    /// Heights are multiplied by this (rows of a 20-row field).
    h_scale: f32,
    /// Per-column sums are multiplied by this (columns of a 10-wide field).
    w_scale: f32,
    /// Columns any spawn cell occupies, made mirror-symmetric.
    spawn_cols: u32,
    /// T-spin slots are detected (T can score Full spins and rotates about its centre cell).
    t_slots: bool,
    /// The ruleset's all clear (scored by `scoring::lock_points`).
    all_clear: Option<AllClear>,
    /// TST slots too (the T kicks of `SRS_T_KICKS`, which the TST entry relies on).
    tst: bool,
    /// Spin cavities are scored (`spin_cavity`).
    cavities: bool,
    /// The cavity shapes: their rows packed 32 bits apart (bits `32 k + dx` = `Shape::rows[k]`), and their heights.
    cells: [u128; MAX_SHAPES],
    heights: [u8; MAX_SHAPES],
    /// The shape rows that are one run of cells, by run length: `fits[runs[n]..runs[n + 1]]` are those of `n` cells
    /// (1..=4).
    fits: [Fit; MAX_SHAPES * 4],
    runs: [u8; 6],
    kickset: KickSet,
    allow_180: bool,
    /// B2B charging (at, base).
    charging: Option<(i32, i32)>,
    /// The randomizer deals an I within a bounded number of pieces (every bag type built on a 7-bag). Classic, pairs
    /// and total mayhem do not: there a well open deeper than one I clears needs further Is that may not come for a
    /// long time, so every four rows of it beyond the first count as an I-dependency (`features`).
    i_bounded: bool,
}

/// Rows one I clears.
const I_ROWS: usize = 4;

/// SRS T kicks after the in-place test (TETR.IO coordinates, dy positive = down) for 0→3, 1→0, 0→1, 3→0: the
/// rotations a TST entry uses (`Evaluator::t_slots`).
// src: triangle.js v4.2.8 engine/utils/kicks/data.ts SRS kicks
const SRS_T_KICKS: [[(i8, i8); 4]; 4] = [
    [(1, 0), (1, -1), (0, 2), (1, 2)],
    [(1, 0), (1, 1), (0, -2), (1, -2)],
    [(-1, 0), (-1, -1), (0, 2), (-1, 2)],
    [(-1, 0), (-1, 1), (0, -2), (-1, -2)],
];

fn mirror(mask: u32, width: usize) -> u32 {
    mask.reverse_bits() >> (32 - width)
}

impl Evaluator {
    pub fn new(rules: &RuleConfig) -> Self {
        let width = rules.board_width as usize;
        let height = rules.board_height as usize;
        // The tetrominoes' spawns only: the I5's (Quick Play, at most once per run) adds columns 2 and 7, which would
        // weigh on every position of a run; its top-out is the search's death check (`Search::dies`).
        let mut spawn_cols = 0u32;
        for p in Piece::ALL {
            let s = spawn_state(rules, p);
            for &(dx, _) in cells(rules.kickset, p, s.rot) {
                let x = s.x as i32 + dx as i32;
                if (0..width as i32).contains(&x) {
                    spawn_cols |= 1 << x;
                }
            }
        }
        spawn_cols |= mirror(spawn_cols, width);
        // T rotating about the box centre (1, −1) in every orientation: the slot geometry below holds.
        let t_centred = (0..4).all(|r| cells(rules.kickset, Piece::T, r).contains(&(1, -1)));
        let t_full = !matches!(rules.spins, SpinRule::None | SpinRule::MiniOnly);
        let srs_t = [(0, 3), (1, 0), (0, 1), (3, 0)]
            .iter()
            .zip(&SRS_T_KICKS)
            .all(|(&(from, to), want)| kick_list(rules.kickset, Piece::T, from, to) == want);
        let cavities = matches!(
            rules.spins,
            SpinRule::All
                | SpinRule::AllPlus
                | SpinRule::AllMini
                | SpinRule::AllMiniPlus
                | SpinRule::MiniOnly
        );
        let mut shapes = [Shape::default(); MAX_SHAPES];
        let mut n_shapes = 0;
        if cavities {
            for p in CAVITY_PIECES {
                for r in 0..4 {
                    let s = shape(cells(rules.kickset, p, r)).0;
                    if !shapes[..n_shapes].iter().any(|o| o.rows == s.rows) {
                        shapes[n_shapes] = s;
                        n_shapes += 1;
                    }
                }
            }
        }
        let (mut cells, mut heights) = ([0; MAX_SHAPES], [0; MAX_SHAPES]);
        for (i, sh) in shapes[..n_shapes].iter().enumerate() {
            cells[i] = lanes(sh.rows);
            heights[i] = sh.height;
        }
        let mut fits = [Fit::default(); MAX_SHAPES * 4];
        let (mut runs, mut count) = ([0u8; 6], 0);
        for (n, start) in runs.iter_mut().enumerate() {
            *start = count as u8;
            for (i, sh) in shapes[..n_shapes].iter().enumerate() {
                for k in 0..sh.height as usize {
                    let m = sh.rows[k];
                    let run = m >> m.trailing_zeros();
                    if n > 0 && run & (run + 1) == 0 && run.count_ones() as usize == n {
                        fits[count] = Fit {
                            shape: i as u8,
                            row: k as u8,
                            shift: m.trailing_zeros() as u8,
                        };
                        count += 1;
                    }
                }
            }
        }
        Evaluator {
            width,
            height,
            total_rows: height + tb_engine::BUFFER_ROWS,
            full: (1u32 << width) - 1,
            h_scale: 20.0 / height as f32,
            w_scale: 10.0 / width as f32,
            spawn_cols,
            t_slots: t_centred && t_full,
            all_clear: rules.all_clear,
            tst: t_centred && t_full && srs_t,
            cavities,
            cells,
            heights,
            fits,
            runs,
            kickset: rules.kickset,
            allow_180: rules.allow_180,
            charging: rules.b2b_charging.map(|c| (c.at as i32, c.base as i32)),
            // src: triangle.js v4.2.8 engine/queue/rng/classic.ts, pairs.ts, random.ts ("total mayhem"): any gap
            // between two Is is possible, as in tb_engine::bag::Bag::next_into
            i_bounded: !matches!(
                rules.bag,
                BagType::Classic | BagType::Pairs | BagType::TotalMayhem
            ),
        }
    }

    /// Static value of `st`.
    pub fn value(&self, w: &Weights, st: &State) -> f32 {
        self.features(st).dot(w)
    }

    /// Static value of `st` and the Full T-spin placements of its ready TSD and TST slots (rows complete but for the
    /// T cells; see `t_slots`), the first found of each kind.
    pub fn value_and_t_spins(&self, w: &Weights, st: &State) -> (f32, [Option<Placement>; 2]) {
        let (f, spins) = self.scan(st);
        (f.dot(w), spins)
    }

    /// Points the engine scores for one lock at level 1 (the clear and the all clear; drops not counted).
    // src: TETR.IO client AnnounceLines, AnnounceClear (as Game::lock: `scoring::lock_points` + `ALL_CLEAR`)
    pub fn score(&self, o: &Outcome) -> u64 {
        let clear = Clear {
            piece: o.piece,
            lines: o.lines,
            spin: o.spin,
            pc: o.pc,
            garbage_cleared: o.garbage_cleared,
        };
        let counters = |b2b, combo| ComboState {
            b2b,
            combo,
            ..ComboState::default()
        };
        let points = scoring::lock_points(
            self.all_clear.as_ref(),
            &clear,
            counters(o.b2b_before, o.combo_before),
            counters(o.b2b_after, o.combo),
        );
        let ac = if o.pc && self.all_clear.is_some() {
            scoring::ALL_CLEAR
        } else {
            0
        };
        points + ac
    }

    /// Transition reward of one lock.
    pub fn reward(&self, w: &Weights, o: &Outcome) -> f32 {
        let mut r = w.attack * o.attack() as f32
            + w.cancel * o.cancelled as f32
            + w.tanked * o.tanked as f32
            + w.garbage_clear * o.garbage_cleared as f32;
        if w.score != 0.0 {
            r += w.score * self.score(o) as f32 / 1000.0;
        }
        let t = o.piece == Piece::T;
        if o.lines > 0 {
            let n = o.lines as usize;
            r += match (t, o.spin) {
                (_, Spin::None) => [w.clear1, w.clear2, w.clear3, w.clear4][n.min(4) - 1],
                (true, Spin::Full) => [w.tspin1, w.tspin2, w.tspin3][n.min(3) - 1],
                (true, Spin::Mini) => w.tspin_mini,
                (false, _) => w.spin_clear * n as f32,
            };
            if o.pc {
                r += w.perfect_clear;
            }
            if o.combo > 0 {
                r += w.combo_step * o.combo as f32;
            }
        } else if t && o.spin == Spin::None {
            r += w.wasted_t;
        }
        if o.b2b_before >= 0 && o.b2b_after < 0 {
            r += w.b2b_break;
        }
        if o.tuck {
            r += w.soft_drop;
        }
        if o.held {
            r += w.hold;
        }
        r
    }

    /// NOTES.md §3.5 danger ∈ [0, 1]: spawn-column stack height plus the garbage active within `horizon` frames after
    /// the next lock, against `safe_height` / `danger_span` (fractions of the visible field).
    pub fn danger(&self, w: &Weights, st: &State, horizon: u32) -> f32 {
        ((self.stack_fraction(st, horizon) - w.safe_height) / w.danger_span.max(1e-6))
            .clamp(0.0, 1.0)
    }

    /// Spawn-column stack height plus the garbage active within `horizon` frames after the next lock, as a fraction
    /// of the visible field (`danger`, and the kill check's `kill_safe_height`).
    pub fn stack_fraction(&self, st: &State, horizon: u32) -> f32 {
        let rows = st.board.rows();
        let top = stack_top(&st.board);
        let h = (0..top)
            .rev()
            .find(|&y| rows[y] & self.spawn_cols != 0)
            .map_or(0, |y| y + 1);
        let h = h as f32 + st.garbage.active(st.frame.saturating_add(horizon)) as f32;
        h / self.height as f32
    }

    pub fn features(&self, st: &State) -> Features {
        self.scan(st).0
    }

    /// Features and the ready T-spin placements of `value_and_t_spins`.
    fn scan(&self, st: &State) -> (Features, [Option<Placement>; 2]) {
        let b = &st.board;
        let rows = b.rows();
        let (w, full) = (self.width, self.full);
        let top = stack_top(b);
        let mut f = Features::default();

        // Column heights (a column's top cell: filled with nothing filled above it), covered cells (empty with a
        // filled cell above), row transitions, the spawn columns' height, the lowest columns; one pass down from the
        // top. The highest column is `top` high.
        let mut h = [0usize; MAX_WIDTH];
        let mut covered = [0u32; MAX_ROWS];
        let mut above = 0u32;
        let (mut lo, mut hi) = (usize::MAX, 0);
        let (mut transitions, mut spawn_h) = (0, 0);
        // the columns reached last and the row they top out at
        let (mut lowest, mut min_h) = (0u32, 0);
        for y in (0..top).rev() {
            let new = rows[y] & !above;
            let mut n = new;
            while n != 0 {
                h[n.trailing_zeros() as usize] = y + 1;
                n &= n - 1;
            }
            let c = !rows[y] & full & above;
            covered[y] = c;
            if c != 0 {
                lo = y;
                hi = hi.max(y);
            }
            above |= rows[y];
            if new != 0 && above == full {
                (lowest, min_h) = (new, y + 1);
            }
            if spawn_h == 0 && rows[y] & self.spawn_cols != 0 {
                spawn_h = y + 1;
            }
            let t = (rows[y] << 1) | 1 | (1 << (w + 1));
            transitions += ((t ^ (t >> 1)) & ((1u32 << (w + 1)) - 1)).count_ones();
        }
        if above != full {
            lowest = !above & full;
        }
        // (counts are summed as integers: exact, and no chain of float additions)
        f.row_transitions = transitions as f32;
        let max_h = top;

        // Holes vs overhangs: flood the empty cells from the sky (4-connected) over the covered band.
        if lo != usize::MAX {
            let mut reach = [0u32; MAX_ROWS];
            reach[hi + 1] = !rows[hi + 1] & full;
            for y in lo..=hi {
                let e = !rows[y] & full;
                reach[y] = spread(e & !covered[y], e);
            }
            // (reach only grows: once every covered cell is reached, the rest of the flood changes nothing read)
            let mut changed = (lo..=hi).any(|y| covered[y] & !reach[y] != 0);
            while changed {
                changed = false;
                for y in (lo..=hi).rev() {
                    let e = !rows[y] & full;
                    let below = if y > lo { reach[y - 1] } else { 0 };
                    let m = spread(reach[y] | ((reach[y + 1] | below) & e), e);
                    if m != reach[y] {
                        reach[y] = m;
                        changed = true;
                    }
                }
            }
            let garbage = b.garbage_mask();
            let (mut holes, mut overhangs, mut cover) = (0, 0, 0);
            // per column: rows of a clean column below its last counted hole
            let mut run = [0usize; MAX_WIDTH];
            for y in (lo..=hi).rev() {
                // A garbage line's hole under the same hole of the garbage line above: one clean column. Without a
                // bag (classic, pairs, total mayhem) one hole per I_ROWS rows of it, as deep wells count
                // I-dependencies there (NOTES.md §3.10).
                let clean = if garbage >> y & 1 != 0 && garbage >> (y + 1) & 1 != 0 {
                    covered[y] & !rows[y + 1]
                } else {
                    0
                };
                let mut cov = covered[y] & !clean;
                if !self.i_bounded {
                    let mut c = covered[y];
                    while c != 0 {
                        let x = c.trailing_zeros() as usize;
                        if clean >> x & 1 == 0 {
                            run[x] = 0;
                        } else {
                            run[x] += 1;
                            if run[x].is_multiple_of(I_ROWS) {
                                cov |= 1 << x;
                            }
                        }
                        c &= c - 1;
                    }
                }
                holes += (cov & !reach[y]).count_ones();
                overhangs += (cov & reach[y]).count_ones();
                let mut c = cov;
                while c != 0 {
                    let x = c.trailing_zeros() as usize;
                    cover += (h[x] as i32 - 1 - y as i32).min(COVER_CAP);
                    c &= c - 1;
                }
            }
            f.holes = holes as f32;
            f.overhangs = overhangs as f32;
            f.covered = cover as f32;
            if self.cavities {
                f.spin_cavity =
                    self.best_cavity(rows, &h, &covered, &reach, lo, hi.min(lo + CAVITY_ROWS))
                        as f32;
            }
        }

        // Heights, danger, bumpiness and the well.
        let hs = self.h_scale;
        f.height = max_h as f32 * hs;
        let eff = spawn_h as f32 + st.garbage.active(st.frame) as f32;
        let half = ((eff - self.height as f32 / 2.0).max(0.0)) * hs;
        let three_q = ((eff - self.height as f32 * 0.75).max(0.0)) * hs;
        f.height_half = half * half;
        f.height_3q = three_q * three_q;
        let well = (lowest.count_ones() == 1).then(|| lowest.trailing_zeros() as usize);
        // Bumpiness over all neighbouring columns, the well's two pairs then replaced by the pair across it; I
        // dependencies but the well.
        let (mut bump, mut bump_sq, mut i_deps) = (0, 0, 0);
        for x in 0..w {
            let hx = h[x];
            if x > 0 {
                let d = hx.abs_diff(h[x - 1]);
                bump += d;
                bump_sq += d * d;
            }
            let l = if x == 0 { usize::MAX } else { h[x - 1] };
            let r = if x + 1 == w { usize::MAX } else { h[x + 1] };
            if l.min(r) >= hx + 3 && Some(x) != well {
                i_deps += 1;
            }
        }
        if let Some(c) = well {
            let d = |a: usize, b: usize| h[a].abs_diff(h[b]);
            let (left, right) = (c.checked_sub(1), (c + 1 < w).then_some(c + 1));
            for n in [left, right].into_iter().flatten() {
                bump -= d(c, n);
                bump_sq -= d(c, n) * d(c, n);
            }
            if let (Some(l), Some(r)) = (left, right) {
                bump += d(l, r);
                bump_sq += d(l, r) * d(l, r);
            }
        }
        f.bumpiness = bump as f32 * self.w_scale;
        f.bumpiness_sq = bump_sq as f32 * self.w_scale;
        f.i_deps = i_deps as f32;
        if let Some(c) = well {
            let bit = 1u32 << c;
            let depth = (min_h..self.total_rows)
                .take_while(|&y| rows[y] == full & !bit)
                .take(WELL_CAP as usize)
                .count();
            if depth > 0 {
                f.well_depth = depth as f32;
                f.well_center = c.min(w - 1 - c) as f32 / ((w - 1) as f32 / 2.0);
            }
            if !self.i_bounded {
                // The well's depth below its lower neighbour (holes under the stack included): every further I it
                // needs is an I-dependency that no bag guarantees.
                let l = if c == 0 { usize::MAX } else { h[c - 1] };
                let r = if c + 1 == w { usize::MAX } else { h[c + 1] };
                let open = l.min(r) - h[c];
                f.i_deps += (open.saturating_sub(1) / I_ROWS) as f32;
            }
        }

        // T-slots.
        let mut spins = [None; 2];
        if self.t_slots && max_h <= self.height {
            let (tsd, tst, ready) = self.t_slots(rows, &h);
            f.tsd = tsd * tsd;
            f.tst = tst * tst;
            spins = ready.map(|r| {
                r.map(|state| Placement {
                    state,
                    spin: Spin::Full,
                })
            });
        }

        // Counters and garbage.
        if st.b2b >= 0 {
            f.b2b_chain = 1.0;
            f.b2b_level = fmath::ln(1.0 + st.b2b as f64) as f32;
        }
        if let Some((at, base)) = self.charging {
            // src: triangle.js v4.2.8 engine/index.ts #lock (surge when the broken chain's b2b + 1 > at)
            if st.b2b as i32 + 1 > at {
                f.surge = (st.b2b as i32 - at + base + 1) as f32;
            }
        }
        f.combo = st.combo.max(0) as f32;
        let active = st.garbage.active(st.frame);
        f.garbage_active = active as f32;
        f.garbage_travel = (st.garbage.total() - active) as f32;
        let g = b.garbage_mask();
        f.garbage_rows = g.count_ones() as f32;
        if g != 0 {
            // the highest garbage row (the newest line; a starting map may leave other rows between)
            let y = 63 - g.leading_zeros() as usize;
            let hole = !rows[y] & full;
            f.garbage_cover = (y + 1..top)
                .map(|y| (rows[y] & hole).count_ones())
                .sum::<u32>() as f32;
        }
        if lo == usize::MAX && max_h <= PC_ROWS && {
            let cells: usize = rows[..max_h].iter().map(|r| r.count_ones() as usize).sum();
            (max_h.max(1)..=PC_ROWS).any(|r| (w * r - cells).is_multiple_of(4))
        } {
            f.pc_hint = 1.0;
        }
        (f, spins)
    }

    /// Best TSD and TST slot fill fractions (1 = the rows are complete except the T cells). Both detectors only
    /// accept slots a T can reach by a fixed sequence of moves, so "ready" means a Full T-spin placement exists.
    ///
    /// TSD (overhang on the left; the right one is mirrored), centre `(c, y)`, T pointing down: `h[c] < y` (column
    /// `c` may be open further down), `h[c+1] = y`, `h[c−1] >= y + 2`, `(c−1, y)` empty with `(c−1, y−1)` and
    /// `(c−1, y+1)` filled. A T dropped in orientation 1 (3) down column `c` lands on `(c+1, y−1)` with its centre at
    /// `(c, y)` and rotates in place into the slot with three corners filled, both front corners included: a Full
    /// T-spin clearing rows `y − 1` and `y` when they are complete but for the T's cells.
    ///
    /// TST (nub on the left; mirrored), T vertical with its centre at `(c, y)` and its nub in `(c−1, y)`: column `c`
    /// empty at `y − 1 ..= y + 2` under a roof at `(c, y + 3)` and resting on `(c, y − 2)` or the floor; `(c−1, y ± 1)`
    /// and column `c+1` at `y − 1 ..= y + 1` filled; column `c−1` open above `y + 1` (`h[c−1] = y + 2`). A flat T
    /// (orientation 0) at centre `(c−1, y + 2)` rotates to orientation 3: in place and the first three SRS kicks are
    /// blocked by `(c−1, y + 1)`, the roof and `(c−1, y − 1)`, the fourth, (+1, −2), lands in the slot with four
    /// corners filled. The flat T gets there by sliding right from centre `(c−2, y + 2)` after a straight drop
    /// (columns `c−3`, `c−2` no higher than `y + 2`), or by the (+1, −1) kick of a T dropped in orientation 1 into
    /// column `c−2` (`h[c−2] = y + 2`) when the in-place 1→0 rotation is blocked at `(c−3, y + 3)` (or the wall).
    fn t_slots(&self, rows: &[u32], h: &[usize; MAX_WIDTH]) -> (f32, f32, [Option<PieceState>; 2]) {
        let w = self.width;
        let occ = |x: usize, y: usize| rows[y] >> x & 1 != 0;
        let need_tsd = 2 * w as u32 - 4;
        let need_tst = 3 * w as u32 - 4;
        // The T's final state with its centre at `(c, y)` (the box's centre cell is (1, −1)).
        let t_at = |rot: u8, c: usize, y: usize| PieceState {
            piece: Piece::T,
            rot,
            x: c as i8 - 1,
            y: y as i8 + 1,
        };
        let (mut tsd, mut tst) = (0u32, 0u32);
        let mut ready = [None; 2];
        for c in 1..w - 1 {
            for (side, open) in [(c - 1, c + 1), (c + 1, c - 1)] {
                let y = h[open];
                // `(side, y + 1)` filled needs `h[side] >= y + 2`: a cheap filter for most columns.
                if h[side] >= y + 2
                    && y >= 1
                    && h[c] < y
                    && !occ(side, y)
                    && occ(side, y - 1)
                    && occ(side, y + 1)
                {
                    let n = rows[y - 1].count_ones() + rows[y].count_ones();
                    tsd = tsd.max(n);
                    if n == need_tsd && ready[0].is_none() {
                        ready[0] = Some(t_at(2, c, y));
                    }
                }
                // TST with its nub in column `side`: `c` covered at least 2 rows above it (a cheap filter first).
                if self.tst
                    && h[side] >= 3
                    && h[c] >= h[side] + 2
                    && self.tst_enters(rows, h, c, side)
                {
                    let y = h[side] - 2;
                    let n = (y - 1..=y + 1).map(|r| rows[r].count_ones()).sum();
                    tst = tst.max(n);
                    if n == need_tst && ready[1].is_none() {
                        // nub on the left: orientation 3, on the right: 1
                        ready[1] = Some(t_at(if side < c { 3 } else { 1 }, c, y));
                    }
                }
            }
        }
        (
            tsd as f32 / need_tsd as f32,
            tst as f32 / need_tst as f32,
            ready,
        )
    }

    /// The TST slot of `t_slots` with its T column `c` (not at a wall) and its nub in the neighbouring column `nub`
    /// (`h[nub] >= 3`): slot shape and one of the two entries.
    fn tst_enters(&self, rows: &[u32], h: &[usize; MAX_WIDTH], c: usize, nub: usize) -> bool {
        let w = self.width;
        let occ = |x: usize, y: usize| rows[y] >> x & 1 != 0;
        // Columns `k` steps from `c` away from the wall, in bounds.
        let at = |k: isize| {
            let x = c as isize + k * (nub as isize - c as isize);
            (0..w as isize).contains(&x).then_some(x as usize)
        };
        let wall = 2 * c - nub;
        let Some(entry) = at(2) else {
            return false;
        };
        let y = h[nub] - 2;
        let slot = occ(c, y + 3)
            && (y - 1..=y + 2).all(|r| !occ(c, r))
            && (y == 1 || occ(c, y - 2))
            && !occ(nub, y)
            && occ(nub, y - 1)
            && (y - 1..=y + 1).all(|r| occ(wall, r));
        slot && match at(3) {
            Some(far) => {
                h[entry] <= y + 2 && h[far] <= y + 2 || h[entry] == y + 2 && occ(far, y + 3)
            }
            None => h[entry] == y + 2,
        }
    }

    /// Most lines cleared by an immobile fit of a cavity shape that clears a row in `lo − 3 ..= hi + 3` (the band
    /// around the covered cells) and that its piece enters by a rotation (`spin_enters`). A clearing fit fills every
    /// empty cell of a cleared row, which must therefore be one run of at most 4 cells, none of them in a closed hole;
    /// the run pins the shape's position: one candidate per (row, shape, shape row). Such a fit can never shift
    /// sideways (the filled cells or the walls at both ends of the run block it), so immobile means blocked above and
    /// below.
    fn best_cavity(
        &self,
        rows: &[u32],
        h: &[usize; MAX_WIDTH],
        covered: &[u32],
        reach: &[u32],
        lo: usize,
        hi: usize,
    ) -> u32 {
        let full = self.full;
        let total = self.total_rows;
        // Rows `y − 3 ..= y` packed as `Fit::cells` (lane k = row y − k): the matrix with out of bounds filled, and the
        // covered cells.
        // Out of bounds counts as filled (the walls too, in the windows).
        let walls = !full;
        let row_at = |y: usize| if y < total { rows[y] | walls } else { u32::MAX };
        let mut best = 0;
        for r in lo.saturating_sub(3)..=(hi + 3).min(total - 1) {
            let e = !rows[r] & full;
            if e == 0 {
                continue;
            }
            let run = e >> e.trailing_zeros();
            if run > 15 || run & (run + 1) != 0 || e & covered[r] & !reach[r] != 0 {
                continue;
            }
            // Rows y − 3 ..= y packed as `Fit::cells` (lane k = row y − k): win[j] the matrix at y = r − 1 + j, cov[j]
            // the covered cells at y = r + j (a fit's top row y is r + Fit::row; it must be free at y and blocked at
            // y ± 1).
            let mut win = [0u128; 6];
            let mut cov = [0u128; 4];
            for y in r.saturating_sub(4)..r {
                win[0] = win[0] << 32 | (rows[y] | walls) as u128;
                cov[0] = cov[0] << 32 | covered[y] as u128;
            }
            if r < 4 {
                // (rows below the floor: filled, never covered)
                win[0] |= u128::MAX << (32 * r);
            }
            for j in 1..6 {
                win[j] = win[j - 1] << 32 | row_at(r + j - 1) as u128;
            }
            cov[0] = win_cov(cov[0], covered, r, total);
            for j in 1..4 {
                cov[j] = win_cov(cov[j - 1], covered, r + j, total);
            }
            let n = run.count_ones() as usize;
            for f in &self.fits[self.runs[n] as usize..self.runs[n + 1] as usize] {
                // (a fit clears at most the rows it spans)
                let x = e.trailing_zeros() as i32 - f.shift as i32;
                let height = self.heights[f.shape as usize];
                if height as u32 <= best || x < 0 {
                    continue;
                }
                let m = self.cells[f.shape as usize] << x;
                let k = f.row as usize;
                // Below the top row a fit must cover an empty cell with a filled one above it: otherwise every column
                // above the shape is open and it can move up.
                if win[k + 1] & m == 0
                    && (r + k + 1 >= total || cov[k] & m != 0)
                    && win[k + 2] & m != 0
                    && win[k] & m != 0
                {
                    let u = win[k + 1] | m;
                    let lines = (0..height as usize)
                        .filter(|&j| (u >> (32 * j)) as u32 == u32::MAX)
                        .count() as u32;
                    if lines > best
                        && self.cavity_enters(rows, h, f.shape as usize, x, (r + k) as i32)
                    {
                        best = lines;
                    }
                }
            }
        }
        best
    }

    /// Some piece whose cells form cavity shape `i` at `(x, y)` (left column, top row) enters it by a rotation
    /// (`spin_enters`; the pieces and rotations of a shape are found again here, which is rare: only for a fit that
    /// would raise the best count).
    fn cavity_enters(
        &self,
        rows: &[u32],
        h: &[usize; MAX_WIDTH],
        i: usize,
        x: i32,
        y: i32,
    ) -> bool {
        CAVITY_PIECES.into_iter().any(|p| {
            (0..4).any(|r| {
                let (s, dx, dy) = shape(cells(self.kickset, p, r));
                lanes(s.rows) == self.cells[i]
                    && self.spin_enters(rows, h, p, r, x - dx as i32, y - dy as i32)
            })
        })
    }

    /// Piece `piece` reaches the free state `(rot, x, y)` by a rotation as its last move: from some orientation, a
    /// rotation the rules allow (180 only with `allow_180`) whose first free test position (in place, then the kicks
    /// in order) is this state, starting from a free position a straight drop reaches (no filled cell above any of
    /// its cells) or one shift away from one. (ARS's centre-column rule for kicked L/J rotations is not modelled.)
    fn spin_enters(
        &self,
        rows: &[u32],
        h: &[usize; MAX_WIDTH],
        piece: Piece,
        rot: u8,
        x: i32,
        y: i32,
    ) -> bool {
        let (w, total) = (self.width as i32, self.total_rows as i32);
        let free = |r: u8, x: i32, y: i32| {
            cells(self.kickset, piece, r).iter().all(|&(dx, dy)| {
                let (cx, cy) = (x + dx as i32, y + dy as i32);
                (0..w).contains(&cx) && (0..total).contains(&cy) && rows[cy as usize] >> cx & 1 == 0
            })
        };
        let dropped = |r: u8, x: i32, y: i32| {
            cells(self.kickset, piece, r)
                .iter()
                .all(|&(dx, dy)| y + dy as i32 >= h[(x + dx as i32) as usize] as i32)
        };
        let reached = |r: u8, x: i32, y: i32| {
            free(r, x, y)
                && (dropped(r, x, y)
                    || [-1, 1]
                        .iter()
                        .any(|&s| free(r, x + s, y) && dropped(r, x + s, y)))
        };
        (1..4u8).any(|delta| {
            let from = (rot + 4 - delta) & 3;
            if delta == 2 && !self.allow_180 {
                return false;
            }
            let tests =
                || std::iter::once(&(0, 0)).chain(kick_list(self.kickset, piece, from, rot));
            tests().enumerate().any(|(i, &(kx, ky))| {
                // the rotation from `(x − kx, y + ky)` ends here when every earlier test is blocked
                let (sx, sy) = (x - kx as i32, y + ky as i32);
                reached(from, sx, sy)
                    && tests()
                        .take(i)
                        .all(|&(ex, ey)| !free(rot, sx + ex as i32, sy - ey as i32))
            })
        })
    }
}

/// `w` (a window of covered rows, lane k = row y − k) moved up to row `y`.
fn win_cov(w: u128, covered: &[u32], y: usize, total: usize) -> u128 {
    w << 32 | if y < total { covered[y] as u128 } else { 0 }
}

/// Four row masks packed 32 bits apart (bits `32 k + x` = `m[k]` bit x).
fn lanes(m: [u32; 4]) -> u128 {
    (0..4).fold(0, |a, k| a | (m[k] as u128) << (32 * k))
}

/// Grows `m` along runs of `e` (horizontal flood within one row): every run of `e` holding a bit of `m`, in O(1).
/// Adding the seeds to `e` carries out of each seeded run into the bit just above it; the same on the bit-reversed
/// masks marks the bit just below; above − 2 × below is then the run itself. Everything is shifted up one bit so a
/// run starting at column 0 still has a bit below it (widths ≤ 24).
fn spread(m: u32, e: u32) -> u32 {
    let (m, e) = ((m & e) << 1, e << 1);
    let above = e.wrapping_add(m) & !e;
    let (re, rm) = (e.reverse_bits(), m.reverse_bits());
    let below = (re.wrapping_add(rm) & !re).reverse_bits();
    (above - (below << 1)) >> 1
}

/// A tetromino orientation normalised to `dx >= 0` and top row 0, and the cell offsets of its left column and top
/// row.
fn shape(cs: &[(i8, i8)]) -> (Shape, i8, i8) {
    let min_dx = cs.iter().map(|c| c.0).min().unwrap_or(0);
    let max_dy = cs.iter().map(|c| c.1).max().unwrap_or(0);
    let mut s = Shape::default();
    for &(dx, dy) in cs {
        let k = (max_dy - dy) as usize;
        s.rows[k] |= 1 << (dx - min_dx);
        s.height = s.height.max(k as u8 + 1);
    }
    (s, min_dx, max_dy)
}

#[cfg(test)]
mod tests {
    use super::spread;

    /// The O(1) run fill equals the iterated neighbour flood on every 12-bit pair.
    #[test]
    fn spread_matches_flood() {
        for e in (0u32..1 << 12).chain([0xff_ffff, 0x80_0001, 0xff_fffe, 0x7f_ffff]) {
            for m in [
                0u32,
                1,
                0x801,
                0x0f0,
                0x555,
                0xaaa,
                0x924,
                e,
                !e & 0xfff,
                0x400,
                0x80_0000,
                0xff_ffff,
            ] {
                let mut f = m & e;
                loop {
                    let n = (f | (f << 1) | (f >> 1)) & e;
                    if n == f {
                        break;
                    }
                    f = n;
                }
                assert_eq!(spread(m, e), f, "m={m:#x} e={e:#x}");
            }
        }
    }
}
