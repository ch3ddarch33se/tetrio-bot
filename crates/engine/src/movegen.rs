//! Move generation (NOTES.md §2.10): every placement reachable from a start state. `generate` is a
//! bit-parallel flood fill over column bitboards; `generate_reference` is a plain breadth-first search over
//! `movement::try_*` that serves as its oracle; `find_path` returns a shortest input sequence for a placement, to be
//! sent as the path contract on `Input` says (under 20G its inputs share a subframe).
//!
//! Spin bookkeeping follows the TETR.IO client (tetrio.js 2026-12), under every spin rule (`stupid` included):
//! - a successful rotation sets the spin `movement::detect_spin` gives at its target, with its own 4th-kick flag
//!   (`_InternalRotate`: `const c=this.self.rbm.IsTSpin();if(c?l.flags|=N.ROTATION_SPIN|("mini"===c&&
//!   N.ROTATION_MINI)`);
//! - a successful shift clears it (`_InternalShift`: `this.self.fm.ClearFlags(N.ROTATION_ALL|N.STATE_WALL)`), and
//!   so does a fall into a lower row by gravity or soft drop, a 20G `SonicDrop` included (`Fall`:
//!   `Math.ceil(n)!==Math.ceil(this.piece.y)&&(this.piece.flags&=~N.ROTATION_ALL, …)`);
//! - the hard drop keeps it (`Harddrop`: `for(…;;){if(!this._InternalFall(1))return …,this._InternalLocking(1),
//!   this.Lock(); this.S.stats.score+=…HARDDROP …}` never touches the flags), as does the 20G slam after a shift
//!   (`SlamToFloor`: `for(;this._InternalFall(1);) …`).
//!
//! Every spin rule's detection requires the piece to be grounded at the rotation's target (`IsTSpin`: the corner
//! test starts `if(e.bm.IsLegalAtPos(t.falling.type,t.falling.x,t.falling.y+1,t.falling.r))return!1`, the
//! immobility test includes `y+1`, `stupid` is `!e.bm.IsLegalAtPos(…,t.falling.y+1,…)`; y grows downwards), so a
//! state that carries a spin cannot fall: the spin the piece locks with is the spin of the last rotation if no
//! shift followed it, whichever way the piece then comes down. Under 20G a rotation's kick can leave the piece in the
//! air, and the next key of the same subframe acts on it there (`Input`); such a state has no spin.
//! tests/movegen.rs checks all of this against the realtime `Controller`, chords of same-subframe keys included.
//!
//! Not modelled: lock delay and its resets (forced locks); gravity between 0 and 20G (pieces move only by the
//! inputs; `GenOpts::twenty_g` is the only gravity), and so under 20G the positions where keys sent on different
//! subframes of one frame catch the piece part-way down (client Fall moves it `GetEffectiveGravity()*e` rows in a
//! step of `e` frames: they depend on the gravity value and the timing).
//!
//! The initial rotation at spawn (IRS) is not an input of a path: the key is pressed before the piece exists, while
//! it sleeps in ARE (tap mode) or held as Next runs (hold mode), and Next applies it through Rotate at the spawn
//! height, before the 20G slam (`0!==i.irs&&(this.Rotate(i.irs,!0),i.irs=0), … this.Is20G()&&this.SlamToFloor()`),
//! so it scores a spin like any rotation (_InternalRotate `const c=this.self.rbm.IsTSpin();if(c?l.flags|=
//! N.ROTATION_SPIN|…`). A caller that uses IRS passes the piece Next made, already turned (and slammed), as the start
//! (`Game::current`) and the spin that rotation scored (`Game::entry().rotation`) to `generate_with_spin`,
//! `generate_reference_with_spin` and `find_path_with_spin`, as `Match::lock` does: a hard drop keeps that spin
//! (a spin needs a grounded piece, so the slam does not move it, and `_InternalFall` touches only `STATE_FLOOR`).
//!
//! The topmost matrix row is a wall for the falling piece (`movement::collides`), so no listed state has a cell
//! there.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::board::{Board, MAX_WIDTH};
use crate::config::{KickSet, RuleConfig, SpinRule};
use crate::kicks::{corner_table, kick_list};
use crate::kicks_data::ADDITIONAL_OFFSETS;
use crate::movement::{self, RotDir};
use crate::piece::{cells, cells_n, Piece, PieceState, Spin};

/// A lock position and the spin it locks with. `state` is canonical: the smallest rotation among the reachable
/// states that occupy the same cells.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Placement {
    pub state: PieceState,
    pub spin: Spin,
}

/// One input of a path (`find_path`). `DasLeft`/`DasRight` move until blocked (at least one cell), `SoftDrop` moves
/// down one cell, `SonicDrop` moves down until blocked (at least one cell); a successful shift or drop clears the
/// spin.
///
/// The path contract, what an executor of `find_path`'s output must do (tests/movegen.rs plays every listed
/// placement this way through the realtime `Controller`):
/// - The start is the piece as the path finds it (`Game::current`), with the spin it already carries: none for
///   `find_path`, `start_spin` for `find_path_with_spin` (an initial rotation's, module docs). A path whose only
///   input is the final drop locks with that spin.
/// - Gravity 0 (`GenOpts::twenty_g` false): the inputs in order; the piece moves only by them.
/// - 20G: the start (`find_path`'s `start`) slams to the floor, as Next does at spawn. Consecutive inputs act without
///   time passing between them: send their key events on one subframe (client `_ProcessSubframe(e){if(e<=this.S.
///   subframe)return; … this.ProcessAllShift(t),this.self.fm.Fall(t)…}` runs no fall between them). A rotation
///   leaves the piece where its kick put it, in the air or not (_InternalRotate does not slam). `Left` / `Right` move
///   one cell at the piece's height and are followed by the slam (_InternalShift `…this.options.version>=17&&this.
///   self.fm.Is20G()&&this.self.fm.SlamToFloor()`); `DasLeft` / `DasRight` repeat that until blocked (tap the key
///   until it is blocked). `SoftDrop` does not occur. `SonicDrop` is the one input that lets time pass: hold the
///   soft-drop key until the piece has landed (a fall deeper than the rows one step covers takes more than one
///   frame), release it before the next input; a fall into a lower row clears the spin (Fall). `HardDrop` drops and locks from where the piece
///   is. "Rotate, land, rotate" is written `Cw, SonicDrop, Cw`; `Cw, Cw` and `Cw, Left` act on the piece where the
///   first rotation left it.
/// - Without hard drop the path ends with `SonicDrop` and the piece locks by lock delay. Under 20G release the
///   soft-drop key once the piece has landed: gravity keeps lock delay running (client Fall `let r=this.
///   GetEffectiveGravity()*e` is positive, so its loop reaches `if(!this._InternalFall(Math.min(1,t)))return void(
///   this._InternalLocking(e)&&(…this.Lock()))`), and the next piece then spawns with the key up. At gravity 0 keep
///   it down until the piece locks: with the key up `r` is 0, the loop does not run and the piece never locks.
/// - Score (`versus::Match::lock` credits exactly this): `SoftDrop` and `SonicDrop` score `SOFTDROP` per row fallen
///   with the soft-drop key held (Fall `…this.S.inputSoftdrop&&(this.S.stats.score+=…SOFTDROP…)` per row); the final
///   `HardDrop` scores `HARDDROP` per row when it is sent as a hard drop (`Match::lock`'s `hard`), and `SOFTDROP` per
///   row when it is sent as `SonicDrop` and left to lock delay (`hard` false). The 20G slams after the spawn and after
///   shifts happen with the soft-drop key up and score nothing (SlamToFloor `this.S.inputSoftdrop&&(this.S.stats.
///   score+=…SOFTDROP…)`). Not covered: with hard drop disabled at gravity 0 and no ARE (Lock calls Next inside that
///   Fall) the key is still down when the next piece spawns; with SDF 41 and may20g handling that piece is 20G
///   (Is20G's soft-drop variant) and its spawn slam scores `SOFTDROP` per row, which `Match::lock` does not credit
///   (its seats spawn as with the key up).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Input {
    Left,
    Right,
    DasLeft,
    DasRight,
    Cw,
    Ccw,
    Flip,
    SoftDrop,
    SonicDrop,
    /// Drops to the floor and locks, keeping the spin of the state it starts from (client `Harddrop` never clears
    /// `ROTATION_ALL`; a state with a spin is grounded, see the module docs).
    HardDrop,
}

/// `twenty_g`: 20G gravity (client Is20G `GetEffectiveGravity()>=boardheight&&gravitymay20g`): the start slams to
/// the floor, and the inputs follow the 20G path contract (`Input`): no time passes between them except in a
/// `SonicDrop`, a shift is followed by the slam, a rotation leaves the piece where its kick put it, so a second
/// rotation or a shift can act on it in the air. The model has two cases only: no time passes, or the piece has
/// landed. Keys sent on different subframes of one frame can also catch the piece part-way down; those positions
/// depend on the gravity value and the timing (client Fall `let r=this.GetEffectiveGravity()*e`) and are not
/// modelled.
/// `no_soft_drop`: no downward action except the final hard drop; under 20G it changes nothing, since there the
/// piece comes down whenever time passes (`SonicDrop` stays available; an executor may let gravity do it, which
/// scores no soft-drop rows).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct GenOpts {
    pub twenty_g: bool,
    pub no_soft_drop: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// Reference search and find_path: breadth-first over (state, spin the piece would lock with right now).

type Node = (PieceState, Spin);

/// Falls to the floor: `SonicDrop` (under 20G: time passing) or the 20G slam at the start; a fall into a lower row
/// clears the spin.
// src: TETR.IO client (tetrio.js 2026-12) Fall: `Math.ceil(n)!==Math.ceil(this.piece.y)&&(this.piece.flags&=
// ~N.ROTATION_ALL, …)` under every spin rule (`stupid` has no exception)
fn fall(board: &Board, rules: &RuleConfig, (s, spin): Node) -> Node {
    let f = movement::drop_to_floor(board, rules, s);
    if f == s {
        (s, spin)
    } else {
        (f, Spin::None)
    }
}

/// The lock: falls to the floor keeping the spin. Without hard drop the piece is soft-dropped (`fall`) and locks by
/// lock delay; that lock is the same, because a node with a spin is grounded (module docs).
// src: TETR.IO client (tetrio.js 2026-12) Harddrop: `for(…;;){if(!this._InternalFall(1))return …,
// this._InternalLocking(1),this.Lock(); this.S.stats.score+=…HARDDROP …}` (no flag change)
fn hard_drop(board: &Board, rules: &RuleConfig, (s, spin): Node) -> Node {
    (movement::drop_to_floor(board, rules, s), spin)
}

/// One input from `(s, spin)` (not `HardDrop`, which locks); None if it fails. Under 20G, as the path contract
/// (`Input`) says: a shift is followed by the slam, a rotation leaves the piece where its kick put it, there is no
/// one-row `SoftDrop`, and `SonicDrop` is time passing.
fn apply(
    board: &Board,
    rules: &RuleConfig,
    opts: GenOpts,
    (s, spin): Node,
    input: Input,
) -> Option<Node> {
    // A rotation sets the spin of its target and moves nothing else: under 20G too the piece stays where the kick
    // put it until time passes or a shift slams it.
    // src: TETR.IO client (tetrio.js 2026-12) _InternalRotate (moves to the kicked position, no SlamToFloor: its only
    // callers are Next and _InternalShift), `_ProcessSubframe(e){if(e<=this.S.subframe)return; … this.self.fm.
    // Fall(t)…}` (no fall between key events of one subframe)
    let rotate = |dir| {
        let r = movement::try_rotate(board, rules, s, dir)?;
        Some((
            r.state,
            movement::detect_spin(board, rules, r.state, r.fin_or_tst),
        ))
    };
    // A successful shift or soft drop clears the spin under every rule (src: TETR.IO client (tetrio.js 2026-12)
    // _InternalShift `this.self.fm.ClearFlags(N.ROTATION_ALL|N.STATE_WALL)`, Fall: see `fall`).
    let moved = |t: PieceState| (t, Spin::None);
    let n = match input {
        Input::Left => moved(movement::try_shift(board, rules, s, -1)?),
        Input::Right => moved(movement::try_shift(board, rules, s, 1)?),
        Input::DasLeft | Input::DasRight => {
            let step = if input == Input::DasLeft {
                Input::Left
            } else {
                Input::Right
            };
            let mut cur = apply(board, rules, opts, (s, spin), step)?;
            while let Some(next) = apply(board, rules, opts, cur, step) {
                cur = next;
            }
            return Some(cur);
        }
        Input::Cw => rotate(RotDir::Cw)?,
        Input::Ccw => rotate(RotDir::Ccw)?,
        Input::Flip => rotate(RotDir::Flip)?,
        // Under 20G the soft-drop key moves the piece only while time passes, 400 rows per frame at SDF 41: no
        // one-row step (partial falls are not modelled, see `GenOpts`).
        // src: TETR.IO client (tetrio.js 2026-12) Fall `let r=this.GetEffectiveGravity()*e; … this.S.inputSoftdrop&&(
        // this.S.handling.sdf==(n>=15?41:21)?r=(n>=15?400:20)*e:…)`
        Input::SoftDrop if opts.twenty_g => return None,
        Input::SoftDrop => moved(movement::try_down(board, rules, s)?),
        Input::SonicDrop => {
            movement::try_down(board, rules, s)?;
            fall(board, rules, (s, spin))
        }
        Input::HardDrop => unreachable!("HardDrop locks the piece"),
    };
    // Under 20G a successful shift is followed by the slam (which keeps the flags: none are left after a shift).
    // src: TETR.IO client (tetrio.js 2026-12) _InternalShift `…e.x=e.x+this.S.lastshift, …, this.self.fm.ClearFlags(
    // N.ROTATION_ALL|N.STATE_WALL), …, this.options.version>=17&&this.self.fm.Is20G()&&this.self.fm.SlamToFloor()`
    Some(
        if opts.twenty_g && matches!(input, Input::Left | Input::Right) {
            moved(movement::drop_to_floor(board, rules, n.0))
        } else {
            n
        },
    )
}

/// The first node: `start` with `start_spin` if it is grounded (`generate_with_spin`), under 20G slammed to the
/// floor.
fn start_node(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    start_spin: Spin,
    opts: GenOpts,
) -> Option<Node> {
    if movement::collides(board, rules, start) {
        return None;
    }
    let spin = if movement::try_down(board, rules, start).is_none() {
        start_spin
    } else {
        Spin::None
    };
    let n = (start, spin);
    Some(if opts.twenty_g {
        fall(board, rules, n)
    } else {
        n
    })
}

/// The occupied cells, sorted (a four-cell piece leaves the last slot at `i16::MAX`): equal keys = the same
/// placement. Widened to i16 so that any caller-supplied state (`find_path`'s target, `Match::lock`'s placement)
/// has a key.
pub(crate) fn cell_key(rules: &RuleConfig, s: PieceState) -> [(i16, i16); 5] {
    let mut c = [(i16::MAX, i16::MAX); 5];
    for (k, &(dx, dy)) in cells(rules.kickset, s.piece, s.rot).iter().enumerate() {
        c[k] = (
            i16::from(s.x) + i16::from(dx),
            i16::from(s.y) + i16::from(dy),
        );
    }
    c.sort_unstable();
    c
}

/// The oracle: breadth-first search over the atomic actions, then a hard drop (which keeps the spin) from every
/// reachable node.
pub fn generate_reference(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    opts: GenOpts,
    out: &mut Vec<Placement>,
) {
    generate_reference_with_spin(board, rules, start, Spin::None, opts, out);
}

/// `generate_reference` from a start that already carries `start_spin` (as `generate_with_spin`).
pub fn generate_reference_with_spin(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    start_spin: Spin,
    opts: GenOpts,
    out: &mut Vec<Placement>,
) {
    out.clear();
    let Some(first) = start_node(board, rules, start, start_spin, opts) else {
        return;
    };
    let mut actions = vec![
        Input::Left,
        Input::Right,
        Input::Cw,
        Input::Ccw,
        Input::Flip,
    ];
    if opts.twenty_g {
        actions.push(Input::SonicDrop);
    } else if !opts.no_soft_drop {
        actions.push(Input::SoftDrop);
    }
    let mut seen = HashSet::from([first]);
    let mut queue = VecDeque::from([first]);
    while let Some(n) = queue.pop_front() {
        for &input in &actions {
            if let Some(m) = apply(board, rules, opts, n, input) {
                if seen.insert(m) {
                    queue.push_back(m);
                }
            }
        }
    }
    // Per cell set: (canonical state, locks with None, best non-None spin).
    let mut by_cells = BTreeMap::new();
    for &n in &seen {
        let (s, spin) = hard_drop(board, rules, n);
        let e = by_cells
            .entry(cell_key(rules, s))
            .or_insert((s, false, Spin::None));
        if s.rot < e.0.rot {
            e.0 = s;
        }
        if spin == Spin::None {
            e.1 = true;
        } else {
            e.2 = e.2.max(spin);
        }
    }
    for (state, none, best) in by_cells.into_values() {
        if none {
            out.push(Placement {
                state,
                spin: Spin::None,
            });
        }
        if best != Spin::None {
            out.push(Placement { state, spin: best });
        }
    }
    out.sort_unstable_by_key(|p| (p.state.rot, p.state.x, p.state.y, p.spin));
}

/// A minimum-length input sequence from `start` that locks `target` (same cells, same spin), to be sent as the path
/// contract on `Input` says. Its length counts every `Input` once, the final one included (a `DasLeft` is one input
/// however far it slides, a 20G `SonicDrop` one however far the piece falls). It ends with `HardDrop`, or with
/// `SonicDrop` when hard drop is disabled (the piece then locks by lock delay). Ties are broken by the fixed input
/// order Left, Right, DasLeft, DasRight, Cw, Ccw, Flip, SoftDrop, SonicDrop (breadth-first, first found).
pub fn find_path(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    target: Placement,
    opts: GenOpts,
) -> Option<Vec<Input>> {
    find_path_with_spin(board, rules, start, Spin::None, target, opts)
}

/// `find_path` from a start that already carries `start_spin` (as `generate_with_spin`); with `Spin::None` this is
/// `find_path`.
pub fn find_path_with_spin(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    start_spin: Spin,
    target: Placement,
    opts: GenOpts,
) -> Option<Vec<Input>> {
    if target.state.piece != start.piece {
        return None;
    }
    let first = start_node(board, rules, start, start_spin, opts)?;
    let goal = cell_key(rules, target.state);
    let inputs: Vec<Input> = [
        Input::Left,
        Input::Right,
        Input::DasLeft,
        Input::DasRight,
        Input::Cw,
        Input::Ccw,
        Input::Flip,
        Input::SoftDrop,
        Input::SonicDrop,
    ]
    .into_iter()
    .filter(|&i| match i {
        Input::Flip => rules.allow_180,
        Input::SoftDrop => !opts.no_soft_drop && !opts.twenty_g,
        Input::SonicDrop => !opts.no_soft_drop || opts.twenty_g,
        _ => true,
    })
    .collect();
    let mut parent: HashMap<Node, (Node, Input)> = HashMap::new();
    let mut queue = VecDeque::from([first]);
    while let Some(n) = queue.pop_front() {
        let (s, spin) = hard_drop(board, rules, n);
        if spin == target.spin && cell_key(rules, s) == goal {
            let mut path = vec![if rules.allow_hard_drop {
                Input::HardDrop
            } else {
                Input::SonicDrop
            }];
            let mut cur = n;
            while cur != first {
                let (prev, input) = parent[&cur];
                path.push(input);
                cur = prev;
            }
            path.reverse();
            return Some(path);
        }
        for &input in &inputs {
            if let Some(m) = apply(board, rules, opts, n, input) {
                if m != first && !parent.contains_key(&m) {
                    parent.insert(m, (n, input));
                    queue.push_back(m);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------------------------
// Fast path: flood fill over per-(rotation, column) u64 bitsets, bit y = the state with that y.

/// Column index = x + XOFF. Piece cells span dx −1..=4 (kicks_data; the I5's 0..=4), so states have x in −2..=width
/// and their neighbours' indices lie in 1..width + 6; kick targets outside a rotation's in-bounds range are skipped.
/// `Flood<NX>` is instantiated for NX = 16 (width <= 10) and NX = MAX_WIDTH + 8: zeroing the state arrays is a
/// noticeable part of a call, so the common 10-wide board uses the small one.
const XOFF: i32 = 4;
/// Padding below row 0 in `Flood::cols`; cell and corner offsets reach at most 4 rows down.
const PAD: i32 = 8;
/// Every rotation of every piece has a cell at most this many rows below its box top (I and I5 flat in rows 2;
/// tests/movegen.rs `box_top_is_at_most_two_rows_above_a_cell`). The falling piece's highest row is
/// `total_rows() - 2` (the topmost row is a wall, `movement::collides`), so a state's box top is at most
/// `total_rows() - 2 + TOP_GAP`.
const TOP_GAP: usize = 2;

/// Every placement reachable from `start`; same output as `generate_reference`.
pub fn generate(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    opts: GenOpts,
    out: &mut Vec<Placement>,
) {
    generate_with_spin(board, rules, start, Spin::None, opts, out);
}

/// `generate` from a start that already carries `start_spin`: the spin its initial rotation scored
/// (`Game::entry().rotation`, module docs). Locking the start where it is (a path of only the final drop) keeps that
/// spin; any input that moves or turns the piece replaces it. A spin needs a grounded piece, so `start_spin` counts
/// only if `start` cannot fall (otherwise it is ignored). With `Spin::None` this is `generate`.
// src: TETR.IO client (tetrio.js 2026-12) Next `0!==i.irs&&(this.Rotate(i.irs,!0),i.irs=0)`, _InternalRotate
// `const c=this.self.rbm.IsTSpin();if(c?l.flags|=N.ROTATION_SPIN|("mini"===c&&N.ROTATION_MINI)…`, _InternalFall
// `t.flags&=~N.STATE_FLOOR` (the only flag the slam and the hard drop touch)
pub fn generate_with_spin(
    board: &Board,
    rules: &RuleConfig,
    start: PieceState,
    start_spin: Spin,
    opts: GenOpts,
    out: &mut Vec<Placement>,
) {
    out.clear();
    if movement::collides(board, rules, start) {
        return;
    }
    // The flood fill keeps a state as bit y (its box top) of a u64, which holds every state while the box top
    // cannot pass row 63: up to 63 matrix rows (height 43). The tallest matrix validate() accepts (height 44, 64
    // rows; no preset comes near) takes the reference search instead: exact, about 100× slower there, and the
    // standard sizes keep their code untouched. The alternatives cost more than one rare height is worth: a
    // per-rotation y origin (bit = lowest cell row, which always fits) adds a shift to every rotation of every
    // board, and u128 masks for tall matrices make the whole fill generic over the mask type.
    if board.total_rows() - 2 + TOP_GAP >= u64::BITS as usize {
        return generate_reference_with_spin(board, rules, start, start_spin, opts, out);
    }
    if board.width() + 6 <= 16 {
        Flood::<16>::run(board, rules, start, start_spin, opts, out);
    } else {
        Flood::<{ MAX_WIDTH + 8 }>::run(board, rules, start, start_spin, opts, out);
    }
}

/// `Flood::seen` kinds during the fill: how a position was entered.
const MOVED: usize = 0; // by a shift or a downward movement, or the start: locks with spin None
const ROT: usize = 1; // by a rotation that did not use the 4th kick entry
const ROT4: usize = 2; // by a rotation that used the 4th kick entry (NOTES.md §2.2 mini→full upgrade)

struct Flood<const NX: usize> {
    piece: Piece,
    /// Board columns, flattened index xi: bit y + PAD = cell (x, y) occupied; out of bounds (also below the floor)
    /// and the topmost row read as occupied. Spin corners are read up to 5 columns right of a state's index, hence 2·NX columns.
    cols: [[u128; NX]; 2],
    /// Bit y = the piece at (rot, x, y) collides.
    coll: [[u64; NX]; 4],
    /// In-bounds column indices per rotation: lo..hi.
    lo: [usize; 4],
    hi: [usize; 4],
    /// Per rotation: the cells' minimum (dx, dy) and their shape as a 5×5 bitmap relative to it (bit dx + 5·dy).
    shapes: [(i32, i32, u32); 4],
    /// Kick lists per (from rotation, direction cw / ccw / 180).
    kicks: [[&'static [(i8, i8)]; 3]; 4],
    /// ARS's centre-column rule applies (L, J, T).
    ars_centre: bool,
    /// `seen[kind][r][xi]`, kinds MOVED / ROT / ROT4; `emit` overwrites it with placement masks indexed by
    /// `Spin as usize`.
    seen: [[[u64; NX]; 4]; 3],
    /// Reached but not yet expanded; `dirty` bit r·NX + xi ⇔ `todo[r][xi] != 0`.
    todo: [[u64; NX]; 4],
    dirty: u128,
}

/// Bit y = cell (x, y + dy) of the padded column.
#[inline]
fn column_at(col: u128, dy: i32) -> u64 {
    (col >> (PAD + dy)) as u64
}

/// Free positions resting on something.
#[inline]
fn grounded(coll: u64) -> u64 {
    !coll & (coll << 1 | 1)
}

/// `seed` (a subset of `free`) plus every position below a seed connected to it through `free`. Bit-reversed this
/// is an upward fill: adding the seeds to `free` clears each free run from its lowest seed up and carries out of
/// the run, so the changed bits of the run are exactly the fill (higher seeds are put back by `| s`).
#[inline]
fn fill_down(seed: u64, free: u64) -> u64 {
    let (s, f) = (seed.reverse_bits(), free.reverse_bits());
    (((f.wrapping_add(s) ^ f) & f) | s).reverse_bits()
}

/// Moves bit y to bit y + dy (bits shifted out are dropped).
#[inline]
fn shift_y(m: u64, dy: i32) -> u64 {
    (m << dy.max(0)) >> (-dy).max(0)
}

impl<const NX: usize> Flood<NX> {
    fn run(
        board: &Board,
        rules: &RuleConfig,
        start: PieceState,
        start_spin: Spin,
        opts: GenOpts,
        out: &mut Vec<Placement>,
    ) {
        let mut f = Self::new(board, rules, start.piece);
        let (r0, x0, s0) = (
            (start.rot & 3) as usize,
            (start.x as i32 + XOFF) as usize,
            1u64 << start.y,
        );
        // The start's own spin counts if it is grounded (`start_node`); such a start does not fall.
        let spin0 = if s0 & grounded(f.coll[r0][x0]) != 0 {
            start_spin
        } else {
            Spin::None
        };
        // The options are compile-time parameters of the inner loop.
        match (opts.twenty_g, opts.no_soft_drop) {
            (false, false) => f.fill::<false, false>(rules, r0, x0, s0, spin0),
            (false, true) => f.fill::<false, true>(rules, r0, x0, s0, spin0),
            (true, _) => f.fill::<true, false>(rules, r0, x0, s0, spin0),
        }
        f.emit(rules, opts, (r0, x0, s0, spin0), out);
    }

    // Inlined so that the large state is built in place (moving it showed up as a memmove in profiles).
    #[inline(always)]
    fn new(board: &Board, rules: &RuleConfig, piece: Piece) -> Self {
        let mut f = Flood {
            piece,
            cols: [[u128::MAX; NX]; 2],
            coll: [[u64::MAX; NX]; 4],
            lo: [0; 4],
            hi: [0; 4],
            shapes: [(0, 0, 0); 4],
            kicks: [[&[]; 3]; 4],
            ars_centre: rules.kickset == KickSet::Ars
                && matches!(piece, Piece::L | Piece::J | Piece::T),
            seen: [[[0; NX]; 4]; 3],
            todo: [[0; NX]; 4],
            dirty: 0,
        };
        let w = board.width();
        let total = board.total_rows();
        let flat = f.cols.as_flattened_mut();
        // the topmost row reads as occupied (`movement::collides`)
        let empty = u128::MAX << (total as i32 - 1 + PAD) | ((1 << PAD) - 1);
        flat[XOFF as usize..XOFF as usize + w].fill(empty);
        for (y, &row) in board.rows()[..total].iter().enumerate() {
            let mut bits = row;
            while bits != 0 {
                flat[XOFF as usize + bits.trailing_zeros() as usize] |= 1 << (y as i32 + PAD);
                bits &= bits - 1;
            }
        }
        for r in 0..4 {
            for (d, delta) in [1, 3, 2].into_iter().enumerate() {
                f.kicks[r][d] = kick_list(rules.kickset, piece, r as u8, (r as u8 + delta) & 3);
            }
        }
        // A fixed cell count keeps the per-column fold unrolled for the tetrominoes.
        if piece == Piece::I5 {
            f.build_coll::<5>(rules.kickset, w);
        } else {
            f.build_coll::<4>(rules.kickset, w);
        }
        f
    }

    /// The collision masks, column ranges and shapes of every rotation; `N` = the piece's cell count.
    #[inline(always)]
    fn build_coll<const N: usize>(&mut self, kickset: KickSet, w: usize) {
        for r in 0..4 {
            let cs = cells_n::<N>(kickset, self.piece, r as u8);
            let min_dx = cs.iter().map(|c| c.0 as i32).min().unwrap();
            let max_dx = cs.iter().map(|c| c.0 as i32).max().unwrap();
            let min_dy = cs.iter().map(|c| c.1 as i32).min().unwrap();
            let bits = cs.iter().fold(0u32, |b, &(dx, dy)| {
                b | 1 << ((dx as i32 - min_dx) + 5 * (dy as i32 - min_dy))
            });
            self.shapes[r] = (min_dx, min_dy, bits);
            self.lo[r] = (XOFF - min_dx) as usize;
            self.hi[r] = (XOFF + w as i32 - max_dx) as usize;
            for xi in self.lo[r]..self.hi[r] {
                self.coll[r][xi] = cs.iter().fold(0, |acc, &(dx, dy)| {
                    acc | column_at(
                        self.cols.as_flattened()[(xi as i32 + dx as i32) as usize],
                        dy as i32,
                    )
                });
            }
        }
    }

    /// Positions reached so far at (r, xi).
    #[inline]
    fn reached(&self, r: usize, xi: usize) -> u64 {
        self.seen[MOVED][r][xi] | self.seen[ROT][r][xi] | self.seen[ROT4][r][xi]
    }

    /// Records positions `t` entered as `kind` and queues the new ones for expansion. A position is expanded once
    /// whatever its kinds: movement does not depend on them, and every movement resets the spin.
    #[inline]
    fn mark(&mut self, kind: usize, r: usize, xi: usize, t: u64) {
        let new = t & !self.reached(r, xi);
        self.seen[kind][r][xi] |= t;
        if new != 0 {
            self.todo[r][xi] |= new;
            self.dirty |= 1 << (r * NX + xi);
        }
    }

    /// Where the positions `t` come to rest after falling.
    #[inline]
    fn landing(&self, r: usize, xi: usize, t: u64) -> u64 {
        let c = self.coll[r][xi];
        fill_down(t, !c) & grounded(c)
    }

    /// Positions `t` entered by a rotation (`kind` ROT or ROT4). Under 20G the piece stays where the kick put it
    /// (`apply`): a position in the air is expanded like any other (a shift from it slams, a rotation from it kicks
    /// on its own), and time passing (SonicDrop, or the lock) lands it without a spin (detection needs a grounded
    /// piece, so it had none; `emit` lists grounded positions only).
    #[inline]
    fn enter_by_rotation<const TWENTY_G: bool>(
        &mut self,
        r: usize,
        xi: usize,
        t: u64,
        kind: usize,
    ) {
        self.mark(kind, r, xi, t);
        if TWENTY_G {
            let air = t & !grounded(self.coll[r][xi]);
            let landed = self.landing(r, xi, air);
            self.mark(MOVED, r, xi, landed);
        }
    }

    /// Source positions in column xi whose kicks ARS's centre-column rule rejects: the first occupied cell of the
    /// 3×3 box around the centre `(x + 1, y − 1)` of the offset-free box, scanned in the listed order (dy down), is
    /// in the centre column. The rule does not depend on the kick, so such a position can only rotate in place.
    // src: TETR.IO client (tetrio.js 2026-12) ComputeKick center_column (NOTES.md §2.1), as
    // movement::centre_column_allows
    fn centre_blocked(&self, xi: usize) -> u64 {
        const ORDER: [(i32, i32); 9] = [
            (-1, -1),
            (0, -1),
            (1, -1),
            (-1, 0),
            (0, 0),
            (1, 0),
            (-1, 1),
            (0, 1),
            (1, 1),
        ];
        let (mut seen, mut blocked) = (0, 0);
        for (dx, dy) in ORDER {
            let o = column_at(
                self.cols.as_flattened()[(xi as i32 + 1 + dx) as usize],
                -1 - dy,
            );
            if dx == 0 {
                blocked |= o & !seen;
            }
            seen |= o;
        }
        blocked
    }

    /// Rotates the positions `src` at (r, xi) in the first `dirs` directions (cw, ccw, 180) with exact kick priority:
    /// a position takes the first legal entry, in place first.
    // src: triangle.js v4.2.8 engine/utils/kicks/index.ts performKick
    #[inline(always)]
    fn rotate<const TWENTY_G: bool>(&mut self, r: usize, xi: usize, src: u64, dirs: usize) {
        let kickable = if self.ars_centre {
            src & !self.centre_blocked(xi)
        } else {
            src
        };
        for (d, delta) in [1, 3, 2].into_iter().enumerate().take(dirs) {
            let to = (r + delta) & 3;
            let in_place = src & !self.coll[to][xi];
            if in_place != 0 {
                self.enter_by_rotation::<TWENTY_G>(to, xi, in_place, ROT);
            }
            let mut rem = kickable & !in_place;
            for (i, &(kx, ky)) in self.kicks[r][d].iter().enumerate() {
                if rem == 0 {
                    break;
                }
                // Outside the board's columns everything collides, beyond the array too.
                let xt = xi.wrapping_add(kx as usize);
                let Some(&c) = self.coll[to].get(xt) else {
                    continue;
                };
                let ok = rem & shift_y(!c, ky as i32);
                if ok != 0 {
                    rem &= !ok;
                    // src: TETR.IO client (tetrio.js 2026-12) IsTSpin `3===falling.kick` (NOTES.md §2.2: 4th entry)
                    let kind = if i == 3 { ROT4 } else { ROT };
                    self.enter_by_rotation::<TWENTY_G>(to, xt, shift_y(ok, -(ky as i32)), kind);
                }
            }
        }
    }

    /// Flood fill from the start: bit `s0` of (r0, x0), carrying `spin0` (`run`). Under 20G a position is grounded unless a rotation entered it, and only time passing
    /// moves the piece down (whether or not the soft-drop key is used), so `NO_SOFT_DROP` is moot there.
    fn fill<const TWENTY_G: bool, const NO_SOFT_DROP: bool>(
        &mut self,
        rules: &RuleConfig,
        r0: usize,
        x0: usize,
        mut s0: u64,
        spin0: Spin,
    ) {
        if TWENTY_G {
            s0 = self.landing(r0, x0, s0);
        }
        if spin0 == Spin::None {
            self.mark(MOVED, r0, x0, s0);
        } else {
            // A start that carries a spin is queued for expansion but not marked: it locks with that spin
            // (`emit`), and also without one only if a movement reaches it again.
            self.todo[r0][x0] = s0;
            self.dirty = 1 << (r0 * NX + x0);
        }
        let dirs = if rules.allow_180 { 3 } else { 2 };
        while self.dirty != 0 {
            let i = self.dirty.trailing_zeros() as usize;
            self.dirty &= self.dirty - 1;
            let (r, xi) = (i / NX, i % NX);
            let mut src = std::mem::take(&mut self.todo[r][xi]);
            if !TWENTY_G && !NO_SOFT_DROP {
                let free = !self.coll[r][xi];
                let below = fill_down((src >> 1) & free, free);
                src |= below & !self.reached(r, xi);
                self.seen[MOVED][r][xi] |= below;
            }
            for xt in [xi - 1, xi + 1] {
                let mut t = src & !self.coll[r][xt];
                if t != 0 {
                    if TWENTY_G {
                        t = self.landing(r, xt, t);
                    }
                    self.mark(MOVED, r, xt, t);
                }
            }
            self.rotate::<TWENTY_G>(r, xi, src, dirs);
        }
    }

    /// (full, mini) spin masks for grounded states at (r, xi) entered by a rotation with the given 4th-kick flag
    /// (only grounded states are masked: every rule's detection needs a grounded piece).
    // src: NOTES.md §2.2 (the per-SpinRule table), mirrored from movement::detect_spin
    fn spin_masks(&self, rules: &RuleConfig, r: usize, xi: usize, kick4: bool) -> (u64, u64) {
        let c = self.coll[r][xi];
        let im = self.coll[r][xi - 1] & self.coll[r][xi + 1] & (c >> 1 | 1 << 63);
        let is_t = self.piece == Piece::T;
        // Corner rule (T, or every piece with a corner table under `handheld`): ≥ 3 of 4 corners occupied;
        // a T is full when both front corners are occupied or the 4th kick was used.
        let (mut three, mut front) = (0, 0);
        match corner_table(self.piece) {
            Some(table) if is_t || rules.spins == SpinRule::Handheld => {
                let (aox, aoy) = ADDITIONAL_OFFSETS[rules.kickset as usize][self.piece as usize][r];
                let mut m = [0u64; 4];
                front = u64::MAX;
                for (k, &(cdx, cdy, front_rots)) in table[r].iter().enumerate() {
                    let col = self.cols.as_flattened()
                        [(xi as i32 + aox as i32 + cdx as i32 + 1) as usize];
                    m[k] = column_at(col, -(aoy as i32) - cdy as i32 - 1);
                    if front_rots >> r & 1 != 0 {
                        front &= m[k];
                    }
                }
                three = (m[0] & m[1] & (m[2] | m[3])) | (m[2] & m[3] & (m[0] | m[1]));
            }
            _ => {}
        }
        let corners = if is_t {
            let full = three & (front | if kick4 { u64::MAX } else { 0 });
            (full, three & !full)
        } else {
            (three, 0)
        };
        let plus = (corners.0, (corners.1 | im) & !corners.0);
        match rules.spins {
            SpinRule::None => (0, 0),
            SpinRule::TSpins if is_t => corners,
            SpinRule::TSpinsPlus if is_t => plus,
            SpinRule::TSpins | SpinRule::TSpinsPlus => (0, 0),
            SpinRule::All | SpinRule::AllMini if is_t => corners,
            SpinRule::AllPlus | SpinRule::AllMiniPlus if is_t => plus,
            SpinRule::All | SpinRule::AllPlus => (im, 0),
            SpinRule::AllMini | SpinRule::AllMiniPlus => (0, im),
            SpinRule::MiniOnly if is_t => (0, three | im),
            SpinRule::MiniOnly => (0, im),
            SpinRule::Handheld => corners,
            // Every grounded state (the only ones masked) is a spin.
            // src: triangle.js v4.2.8 engine/utils/tetromino/index.ts isStupidSpinPosition, as movement::detect_spin
            SpinRule::Stupid => (u64::MAX, 0),
        }
    }

    /// Writes the placements. `start`: (r, xi, bit, spin) of the start; a spin it carries (`fill`) is its own
    /// placement.
    // The loops index several parallel arrays by (r, xi).
    #[allow(clippy::needless_range_loop)]
    fn emit(
        &mut self,
        rules: &RuleConfig,
        opts: GenOpts,
        start: (usize, usize, u64, Spin),
        out: &mut Vec<Placement>,
    ) {
        let can_spin = match rules.spins {
            SpinRule::None => false,
            SpinRule::TSpins | SpinRule::TSpinsPlus => self.piece == Piece::T,
            SpinRule::Handheld => corner_table(self.piece).is_some(),
            _ => true,
        };
        // Placement masks, written over `seen` column by column: seen[Spin as usize] = states locking with it. A
        // hard drop keeps the spin, but only grounded states have one (module docs), so a state that can still fall
        // locks without a spin where it lands: by soft drop that landing is itself reached (MOVED), without soft
        // drop it is added here.
        for r in 0..4 {
            for xi in self.lo[r]..self.hi[r] {
                let g = grounded(self.coll[r][xi]);
                let mut none = self.seen[MOVED][r][xi] & g;
                if opts.no_soft_drop {
                    none |= self.landing(r, xi, self.reached(r, xi) & !g);
                }
                let (mut mini, mut full) = (0, 0);
                for (kind, kick4) in [(ROT, false), (ROT4, true)] {
                    let set = self.seen[kind][r][xi] & g;
                    if set == 0 {
                        continue;
                    }
                    let (f, m) = if can_spin {
                        self.spin_masks(rules, r, xi, kick4)
                    } else {
                        (0, 0)
                    };
                    full |= set & f;
                    mini |= set & m;
                    none |= set & !(f | m);
                }
                self.seen[Spin::None as usize][r][xi] = none;
                self.seen[Spin::Mini as usize][r][xi] = mini;
                self.seen[Spin::Full as usize][r][xi] = full;
            }
        }
        let (r0, x0, s0, spin0) = start;
        if spin0 != Spin::None {
            self.seen[spin0 as usize][r0][x0] |= s0;
        }

        // Same cells in two rotations: merge into the smallest rotation that has the position.
        let shapes = self.shapes;
        let sets = &mut self.seen;
        for hi in 1..4 {
            for lo in 0..hi {
                if shapes[hi].2 != shapes[lo].2 {
                    continue;
                }
                // (hi, x, y) ≡ (lo, x + ox, y + oy)
                let (ox, oy) = (shapes[hi].0 - shapes[lo].0, shapes[hi].1 - shapes[lo].1);
                for xh in self.lo[hi]..self.hi[hi] {
                    let xl = (xh as i32 + ox) as usize;
                    let any_l = sets[0][lo][xl] | sets[1][lo][xl] | sets[2][lo][xl];
                    let any_h = sets[0][hi][xh] | sets[1][hi][xh] | sets[2][hi][xh];
                    let m = shift_y(any_h, oy) & any_l;
                    if m == 0 {
                        continue;
                    }
                    let back = shift_y(m, -oy);
                    for set in sets.iter_mut() {
                        set[lo][xl] |= shift_y(set[hi][xh], oy) & m;
                        set[hi][xh] &= !back;
                    }
                }
            }
        }

        for r in 0..4 {
            for xi in self.lo[r]..self.hi[r] {
                let [n, m, f] = [sets[0][r][xi], sets[1][r][xi], sets[2][r][xi]];
                let m = m & !f;
                let mut all = n | m | f;
                while all != 0 {
                    let y = all.trailing_zeros();
                    all &= all - 1;
                    for (mask, spin) in [(n, Spin::None), (m, Spin::Mini), (f, Spin::Full)] {
                        if mask >> y & 1 != 0 {
                            let state = PieceState {
                                piece: self.piece,
                                rot: r as u8,
                                x: (xi as i32 - XOFF) as i8,
                                y: y as i8,
                            };
                            out.push(Placement { state, spin });
                        }
                    }
                }
            }
        }
    }
}
