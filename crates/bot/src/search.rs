//! Layered beam search (NOTES.md §3.2).
//!
//! Layer d holds the states after d pieces. A node is expanded by every `movegen::generate` placement of the piece it
//! plays next and, when hold is usable, of the hold alternative (the hold piece, or the piece after the next one when
//! the slot is empty — that consumes two pieces of the sequence, so every node carries its own queue cursor). Equal
//! states of a layer are merged through an open-addressing table keyed by a hash of the whole `State`, keeping the
//! higher accumulated reward (ties: the lower root move). The node budget is split evenly over the layers that are
//! still to come, so unused shares roll forward; within a layer the nodes are expanded best first until the share or
//! the width cap is used. The deterministic plies cover the current piece and the visible queue; one speculative ply
//! (the bag-expectation tail, for budgets of at least `MIN_TAIL_BUDGET`) then re-ranks the best leaves by the expected
//! best child over the first unknown piece. A child with a ready T-spin slot is valued after the spin when a T may
//! come next (quiescence, `Search::quiesce`).
//!
//! Transitions are `Sim::advance_search`: pending garbage enters a searched board only when it tops us out (in a
//! duel or Quick Play); otherwise it stays on the meter, where the evaluation prices it. Its hole columns are hidden
//! information, and boards built on a guessed column made the search dodge or fear lines that, once in, cost far
//! less (duels, NOTES.md §3.10).
//!
//! Children are stored compactly (no `State`); the state of a node is recomputed by one `Sim::advance_search` from
//! its parent's when the node is expanded or speculated on. All buffers live in `Search` and are reused between calls.

use tb_engine::movegen::{generate, GenOpts, Placement};
use tb_engine::movement::collides;
use tb_engine::piece::spawn_state;
use tb_engine::{Board, Piece, PieceState, Spin, BUFFER_ROWS, MAX_ROWS};

use crate::eval::Evaluator;
use crate::sim::{Outcome, Sim, State};
use crate::weights::Weights;

/// Most pieces of the known sequence (the current piece plus the visible queue) the search uses.
pub const MAX_PIECES: usize = 16;
/// Score of a state that tops out (plus a bonus per ply survived, so a later death is preferred).
pub(crate) const DEAD: f32 = -1.0e7;
const DEAD_PLY: f32 = 1.0e4;
/// Share of a node budget reserved for the bag-expectation tail.
const TAIL_SHARE: f64 = 0.15;
/// Smallest budget that runs the tail. One tail costs ≈ 7 pieces × their placements ≈ 500 evaluations, so below
/// this the reserve covers only one or two leaves and is better spent on the main layers (duels, NOTES.md
/// §3.2: no tail +38 Elo at 4 000 nodes, the tail +47 Elo at 16 000).
pub(crate) const MIN_TAIL_BUDGET: u64 = 8_000;
/// Time-bound searches run passes with node budgets FIRST_PASS, 2 × FIRST_PASS, … The first one always expands
/// the root; when the time runs out after that, its result covers the layers expanded so far (the last one partly,
/// as when a layer's node share runs out), so a move is ready within about one expansion of the budget …
const FIRST_PASS: u64 = 2_000;
/// … and, once a time-bound search has run out of time, the next one's second pass fills this share of the child
/// evaluations such a search makes (`Search::capacity`), so the passes do not have to double their way up to it. A
/// pass cut short leaves the result of the one before; with the capacity estimate below, 0.6 leaves 1–2% of the moves
/// at the first pass (measured on 20 ms duels).
const CAPACITY_SHARE: f64 = 0.6;
/// `out_of_time` is polled at least once per this many expansions, and at every expansion on the tallest matrix
/// (`MAX_ROWS` rows, board height 44), where `movegen::generate` takes the reference search: an expansion costs about
/// a hundred times as much there, so 64 of them would overrun the time by tens of milliseconds.
const POLL_EVERY: u32 = 64;
const NONE: u32 = u32::MAX;
/// Smallest part of a layer or of the tail's leaves that is put in order at a time.
const SORT_CHUNK: usize = 64;

/// Everything one search needs; built by the caller per move.
#[derive(Clone)]
pub struct Params<'a> {
    pub sim: &'a Sim<'a>,
    pub eval: &'a Evaluator,
    pub weights: &'a Weights,
    pub root: State,
    /// The falling piece at the root (its current position).
    pub start: PieceState,
    /// Known piece sequence: the current piece, then the visible queue (`len` entries are valid).
    pub seq: [Piece; MAX_PIECES],
    pub len: usize,
    /// Hold may be used at the root (rules, profile and the game's per-piece hold lock).
    pub hold_root: bool,
    /// Hold may be used after the first piece (rules and profile).
    pub hold: bool,
    /// The lock before the root cleared lines (`Observation::last_cleared`): the clutch may raise the piece a hold
    /// brings in at the root, as it raises every spawn after a clearing lock in the tree.
    pub last_cleared: bool,
    pub opts: GenOpts,
    /// Spin placements allowed (the profile's `spins`; `drop_spins`).
    pub spins: bool,
    /// Deterministic plies, at least 1 (capped by the known sequence).
    pub depth: usize,
    /// Most nodes expanded per layer; 0 = unlimited.
    pub max_width: usize,
    /// In every layer after the first, the best node of each of this many best root moves is expanded first.
    pub diversity: usize,
    /// Probability of each piece (`Piece as usize`) being the first unknown one.
    pub bag: [f32; 7],
    /// Run the bag-expectation tail.
    pub speculate: bool,
    /// Only the root moves this accepts (placement, and the piece put into hold for a hold move) are searched; None
    /// = all (the deliberate layer's restricted search, `bot::Roots::give_up`).
    pub root_filter: Option<&'a dyn Fn(Placement, Option<Piece>) -> bool>,
}

impl Params<'_> {
    /// The clutch raises a colliding spawn at the root (the piece a hold brings in): the lock before cleared lines
    /// and the clutch is on.
    pub(crate) fn root_clutch(&self) -> bool {
        self.last_cleared && self.sim.clutch(&self.root)
    }
}

/// A move at the root and the best final score of a leaf it leads to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootMove {
    pub hold: bool,
    pub placement: Placement,
    /// `-inf` when the search kept no leaf below this move.
    pub score: f32,
    pv_start: u32,
    pv_len: u8,
}

/// Result of a search.
#[derive(Clone, Debug, Default)]
pub struct Output {
    /// Root moves in generation order.
    pub roots: Vec<RootMove>,
    /// Index of the best root move (the first one with the highest score); meaningless when `roots` is empty.
    pub best: usize,
    /// Child evaluations of all passes.
    pub nodes: u64,
    /// `spike[d]`: most lines sent (after cancelling) by the locks of any line of at most `d` deterministic plies
    /// that does not top out, among the children the search generated (non-decreasing in `d`).
    pub spike: [u16; MAX_PIECES + 1],
    pvs: Vec<Placement>,
}

impl Output {
    /// Principal variation of root move `i`: its placement followed by the best line below it.
    pub fn pv(&self, i: usize) -> &[Placement] {
        let r = &self.roots[i];
        &self.pvs[r.pv_start as usize..r.pv_start as usize + r.pv_len as usize]
    }

    fn clear(&mut self) {
        self.roots.clear();
        self.pvs.clear();
        self.best = 0;
        self.spike = [0; MAX_PIECES + 1];
    }
}

#[derive(Clone, Copy, Debug)]
struct Node {
    key: u64,
    /// Global index of the parent node (the root node is index 0).
    parent: u32,
    /// Index into `Search::states` once expanded or speculated on.
    slot: u32,
    /// Σ decay^i × reward_i over the plies to this node.
    acc: f32,
    /// acc + decay^depth × value (the static value, or after a ready T-spin: `Search::quiesce`), or the dead score.
    score: f32,
    /// Index of the root move (position in layer 1).
    root: u16,
    /// Lines sent by the locks from the root to this node.
    attack: u16,
    placement: Placement,
    held: bool,
    /// No further deterministic ply: dead, out of known pieces or at the depth cap.
    leaf: bool,
    dead: bool,
    /// The lock cleared lines and the rules have clutch: the next spawn may be raised.
    clutch: bool,
}

/// Open-addressing table of node indices for one layer; `gen` stamps make clearing O(1).
#[derive(Default)]
struct Table {
    slots: Vec<(u32, u32)>,
    gen: u32,
    len: usize,
}

impl Table {
    fn clear(&mut self) {
        self.gen = self.gen.wrapping_add(1);
        if self.gen == 0 {
            self.slots.fill((0, 0));
            self.gen = 1;
        }
        self.len = 0;
    }

    /// `Ok(node)` stored under `key`, else `Err(slot)` for `put`.
    fn find(&mut self, key: u64, nodes: &[Node]) -> Result<u32, usize> {
        if (self.len + 1) * 2 > self.slots.len() {
            self.grow(nodes);
        }
        let mask = self.slots.len() - 1;
        let mut i = key as usize & mask;
        loop {
            let (gen, other) = self.slots[i];
            if gen != self.gen {
                return Err(i);
            }
            if nodes[other as usize].key == key {
                return Ok(other);
            }
            i = (i + 1) & mask;
        }
    }

    /// Stores node `idx` in the free `slot` returned by `find`.
    fn put(&mut self, slot: usize, idx: u32) {
        self.slots[slot] = (self.gen, idx);
        self.len += 1;
    }

    fn grow(&mut self, nodes: &[Node]) {
        let old = std::mem::take(&mut self.slots);
        self.slots = vec![(0, 0); (old.len() * 2).max(1024)];
        let gen = self.gen;
        self.gen = 1;
        self.len = 0;
        let mask = self.slots.len() - 1;
        for &(g, idx) in &old {
            if g == gen {
                let mut i = nodes[idx as usize].key as usize & mask;
                while self.slots[i].0 == self.gen {
                    i = (i + 1) & mask;
                }
                self.slots[i] = (self.gen, idx);
                self.len += 1;
            }
        }
    }
}

/// Reusable search buffers.
#[derive(Default)]
pub struct Search {
    nodes: Vec<Node>,
    /// Start of each layer in `nodes`, plus the end of the last one.
    layers: Vec<usize>,
    states: Vec<State>,
    table: Table,
    moves: Vec<Placement>,
    /// Nodes of a layer to expand, as (rank key, node).
    order: Vec<(u64, u32)>,
    /// Root moves already given a front place in `order` (beam diversity), and the reordered layer.
    seen: Vec<bool>,
    scratch: Vec<(u64, u32)>,
    /// Candidate leaves: (rank key of the static score, node, final score).
    cand: Vec<(u64, u32, f32)>,
    /// Best final score and leaf per root move.
    root_best: Vec<(f32, u32)>,
    decay: Vec<f32>,
    /// Most lines sent within d plies by a surviving child of the current pass (per layer d, not yet cumulative).
    spike: [u16; MAX_PIECES + 1],
    /// Child evaluations in the current pass / in all passes.
    evals: u64,
    total: u64,
    /// `evals` at which the layer being expanded has used its share.
    layer_end: u64,
    expansions: u32,
    /// A layer or the bag tail of the last pass used its whole share (a larger budget would grow the tree).
    saturated: bool,
    /// The clock cut the last (first, time-bound) pass after its root expansion: its output covers what was expanded.
    cut: bool,
    /// Child evaluations a time-bound search makes before it runs out of time, estimated from those that did
    /// (`learn`; 0: none yet).
    capacity: u64,
    out: Output,
    pass_out: Output,
}

/// splitmix64 finalizer.
fn mix(z: u64) -> u64 {
    let mut z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Hash of everything in a `State` that differs between nodes of one layer (`pieces` and `frame` do not).
fn state_key(s: &State) -> u64 {
    let scalars = s.queue_pos as u64
        | (s.hold.map_or(8, |p| p as u64) << 8)
        | ((s.b2b as u16 as u64) << 16)
        | ((s.combo as u16 as u64) << 32);
    // (garbage rows by position: on a starting map they need not be the bottom rows)
    let garbage = s.board.garbage_mask().wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut h = mix(s.board.hash() ^ mix(scalars) ^ garbage);
    h = mix(h ^ s.sent as u64 ^ ((s.garbage.consumed() as u64) << 32));
    h = mix(h ^ s.garbage.entering() as u64 ^ ((s.garbage.entered() as u64) << 16));
    h = mix(h ^ s.garbage_bonus.to_bits());
    for (amount, ready) in s.garbage.items() {
        h = mix(h ^ amount as u64 ^ ((ready as u64) << 16));
    }
    if let Some((lines, piece, spin)) = s.wounds.last_clear {
        h = mix(h ^ lines as u64 ^ (piece as u64) << 8 ^ (spin as u64) << 16);
    }
    // (wound lines by id: equal ids carry equal holes within a search)
    for (top, count, left) in s.wounds.runs_key() {
        h = mix(h ^ top as u64 ^ (count as u64) << 8 ^ (left as u16 as u64) << 32);
    }
    let flags = s.wounds.clutch_lost() as u64 | (s.wounds.blighted() as u64) << 1;
    if flags != 0 {
        h = mix(h ^ flags << 40);
    }
    h
}

/// Keeps only the placements without a spin (a profile without spins: under 20G every rotation that ends a
/// placement may be one, so leaving out soft drop is not enough), unless no such placement exists.
pub(crate) fn drop_spins(moves: &mut Vec<Placement>) {
    if moves.iter().any(|m| m.spin == Spin::None) {
        moves.retain(|m| m.spin == Spin::None);
    }
}

/// Sorts `v` lazily: puts `v[..need]` in its final ascending order by `key` (distinct keys), `*sorted` of them being
/// there already; at least doubles the sorted part each time, so a whole sort costs O(n log n) still.
fn sort_prefix<T, K: Ord>(
    v: &mut [T],
    sorted: &mut usize,
    need: usize,
    key: impl Fn(&T) -> K + Copy,
) {
    if need <= *sorted {
        return;
    }
    let end = need.max(2 * *sorted).max(SORT_CHUNK).min(v.len());
    let rest = &mut v[*sorted..];
    rest.select_nth_unstable_by_key(end - *sorted - 1, key);
    rest[..end - *sorted].sort_unstable_by_key(key);
    *sorted = end;
}

/// Sort key ordering by score descending (`f32::total_cmp`), then root move ascending.
fn rank(score: f32, root: u16) -> u64 {
    let b = score.to_bits();
    let ordered = if b >> 31 != 0 { !b } else { b | 1 << 31 };
    (!ordered as u64) << 32 | root as u64
}

/// Which of `budget` and `out_of_time` limits a pass (with the expansions between polls).
enum Limit<'f> {
    Nodes,
    /// Interrupted passes are discarded.
    Time(&'f mut dyn FnMut() -> bool, u32),
    /// The first pass of a time-bound search: never interrupted before the root expansion, and its interrupted
    /// result is kept (`cut`).
    FirstPass(&'f mut dyn FnMut() -> bool, u32),
}

impl Search {
    pub fn new() -> Self {
        Search::default()
    }

    /// The result of the last `run`.
    pub fn output(&self) -> &Output {
        &self.out
    }

    /// Runs a search: `nodes > 0` ⇒ exactly that many child evaluations at most (deterministic); `nodes == 0` ⇒
    /// passes with doubling node budgets until `out_of_time()` (polled every ≤ 64 expansions, see `POLL_EVERY`) or
    /// until a pass covers the whole tree, bag tail included; the result is that of the last completed pass, or of
    /// the first pass as far as it got (`FIRST_PASS`). After the first pass a time-bound search skips ahead to
    /// `CAPACITY_SHARE` of the `capacity` estimated by the earlier time-bound searches of this `Search`. `roots` is
    /// empty only when the root has no legal placement.
    pub fn run(
        &mut self,
        p: &Params,
        nodes: u32,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> &Output {
        self.total = 0;
        self.out.clear();
        if nodes > 0 {
            self.pass(p, nodes as u64, &mut Limit::Nodes);
            std::mem::swap(&mut self.out, &mut self.pass_out);
        } else {
            let rows = p.sim.rules().board_height as usize + BUFFER_ROWS;
            let every = if rows >= MAX_ROWS { 1 } else { POLL_EVERY };
            let mut budget = FIRST_PASS;
            loop {
                let mut limit = if budget == FIRST_PASS {
                    Limit::FirstPass(&mut *out_of_time, every)
                } else {
                    Limit::Time(&mut *out_of_time, every)
                };
                if !self.pass(p, budget, &mut limit) {
                    self.learn();
                    break;
                }
                std::mem::swap(&mut self.out, &mut self.pass_out);
                if self.cut {
                    self.learn();
                    break;
                }
                // A larger pass grows the tree when this one was cut short, or adds the bag tail when this one was
                // too small for it (a short known sequence is covered whole long before that).
                let grows = self.saturated || (p.speculate && !Self::speculates(p, budget));
                if !grows {
                    break;
                }
                if out_of_time() {
                    self.learn();
                    break;
                }
                let fits = (self.capacity as f64 * CAPACITY_SHARE) as u64;
                budget = (budget * 2).max(fits.saturating_sub(self.total));
            }
        }
        self.out.nodes = self.total;
        &self.out
    }

    /// A search of at most `nodes` child evaluations (as `run`) that also stops when `out_of_time()` (polled as in a
    /// time-bound pass); None if it did.
    pub fn run_until(
        &mut self,
        p: &Params,
        nodes: u32,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Option<&Output> {
        self.total = 0;
        self.out.clear();
        let rows = p.sim.rules().board_height as usize + BUFFER_ROWS;
        let every = if rows >= MAX_ROWS { 1 } else { POLL_EVERY };
        if !self.pass(p, nodes as u64, &mut Limit::Time(out_of_time, every)) {
            return None;
        }
        std::mem::swap(&mut self.out, &mut self.pass_out);
        self.out.nodes = self.total;
        Some(&self.out)
    }

    /// Updates `capacity` with the child evaluations of this search, which has run out of time: down to them at once
    /// (a smaller time budget or a slower stretch of the game must not cut many passes short), a quarter of the way
    /// up to them.
    fn learn(&mut self) {
        self.capacity = if self.capacity == 0 || self.total < self.capacity {
            self.total
        } else {
            self.capacity + (self.total - self.capacity) / 4
        };
    }

    /// One complete search with `budget` child evaluations into `pass_out`; false if `out_of_time` interrupted it.
    fn pass(&mut self, p: &Params, budget: u64, limit: &mut Limit) -> bool {
        let w = p.weights;
        self.decay.clear();
        self.decay
            .extend((0..=p.depth + 1).map(|d| w.reward_decay.powi(d as i32)));
        self.nodes.clear();
        self.states.clear();
        self.layers.clear();
        self.evals = 0;
        self.expansions = 0;
        self.cut = false;
        self.spike = [0; MAX_PIECES + 1];
        self.states.push(p.root.clone());
        self.nodes.push(Node {
            key: state_key(&p.root),
            parent: NONE,
            slot: 0,
            acc: 0.0,
            score: 0.0,
            root: 0,
            attack: 0,
            placement: Placement {
                state: p.start,
                spin: Spin::None,
            },
            held: false,
            leaf: false,
            dead: false,
            clutch: p.root_clutch(),
        });
        self.layers.extend([0, 1]);
        let tail = if Self::speculates(p, budget) {
            (budget as f64 * TAIL_SHARE) as u64
        } else {
            0
        };
        let main = (budget - tail).max(1);
        let ok = self.main_layers(p, main, limit)
            && if self.cut {
                self.finish(p, budget, &mut Limit::Nodes)
            } else {
                self.finish(p, budget, limit)
            };
        self.total += self.evals;
        let mut best = 0;
        for (out, &s) in self.pass_out.spike.iter_mut().zip(&self.spike) {
            best = best.max(s);
            *out = best;
        }
        ok
    }

    /// The pass runs the bag-expectation tail.
    fn speculates(p: &Params, budget: u64) -> bool {
        p.speculate && budget >= MIN_TAIL_BUDGET
    }

    /// Expands layers 0 .. depth−1; false if interrupted. Sets `saturated` when a layer used its whole share.
    fn main_layers(&mut self, p: &Params, main: u64, limit: &mut Limit) -> bool {
        self.saturated = false;
        for d in 0..p.depth {
            let (lo, hi) = (self.layers[d], self.layers[d + 1]);
            self.order.clear();
            let nodes = &self.nodes;
            self.order.extend(
                (lo..hi)
                    .filter(|&i| !nodes[i].leaf)
                    .map(|i| (rank(nodes[i].score, nodes[i].root), i as u32)),
            );
            if self.order.is_empty() {
                break;
            }
            // Only the nodes this layer reaches are put in order (best first; the keys are distinct).
            let mut sorted = 0;
            if d > 0 && p.diversity > 0 {
                // Beam diversity: the best node of each of the `diversity` best root moves goes first (stable), so
                // the root choice is not decided by the first layers alone.
                self.seen.clear();
                self.seen.resize(self.layers[2] - self.layers[1], false);
                self.scratch.clear();
                let mut k = 0;
                while self.scratch.len() < p.diversity && k < self.order.len() {
                    sort_prefix(&mut self.order, &mut sorted, k + 1, |&o| o);
                    let o = &mut self.order[k];
                    let r = self.nodes[o.1 as usize].root as usize;
                    if !self.seen[r] {
                        self.seen[r] = true;
                        self.scratch.push(*o);
                        o.1 = NONE;
                    }
                    k += 1;
                }
                self.scratch
                    .extend(self.order[..k].iter().filter(|o| o.1 != NONE));
                self.order[..k].copy_from_slice(&self.scratch);
            }
            let share = (main - self.evals.min(main)).div_ceil((p.depth - d) as u64);
            self.layer_end = self.evals + share;
            self.table.clear();
            let width = if p.max_width > 0 {
                p.max_width.min(self.order.len())
            } else {
                self.order.len()
            };
            for k in 0..width {
                if self.evals >= self.layer_end {
                    break;
                }
                if !self.poll(limit) {
                    if matches!(limit, Limit::FirstPass(..)) {
                        // keep what is expanded: this layer ends here
                        self.cut = true;
                        self.layers.push(self.nodes.len());
                        return true;
                    }
                    return false;
                }
                sort_prefix(&mut self.order, &mut sorted, k + 1, |&o| o);
                self.expand(p, self.order[k].1, d);
            }
            self.saturated |= self.evals >= self.layer_end;
            self.layers.push(self.nodes.len());
            if self.nodes.len() == hi {
                break;
            }
        }
        true
    }

    /// Counts an expansion; false when the time is up (polled every `every` expansions; a first pass always
    /// expands the root).
    fn poll(&mut self, limit: &mut Limit) -> bool {
        self.expansions += 1;
        match limit {
            Limit::Nodes => true,
            Limit::Time(f, every) => !self.expansions.is_multiple_of(*every) || !f(),
            Limit::FirstPass(f, every) => {
                self.expansions == 1 || !self.expansions.is_multiple_of(*every) || !f()
            }
        }
    }

    /// The state of node `n`, recomputed from its parent's and stored (once).
    fn materialise(&mut self, p: &Params, n: u32) -> State {
        let node = self.nodes[n as usize];
        if node.slot != NONE {
            return self.states[node.slot as usize].clone();
        }
        let parent = &self.states[self.nodes[node.parent as usize].slot as usize];
        let held = node.held.then(|| p.seq[parent.queue_pos as usize]);
        let st = p.sim.advance_search(parent, node.placement, held).0;
        self.nodes[n as usize].slot = self.states.len() as u32;
        self.states.push(st.clone());
        st
    }

    /// Spawn state of `piece` on `board`; clutch raises a colliding spawn row by row (as `Game`'s spawn). The
    /// falling piece's collision (`movement::collides`) counts the topmost matrix row as occupied, so a raised piece
    /// never enters it.
    pub(crate) fn spawn(p: &Params, board: &Board, piece: Piece, clutch: bool) -> PieceState {
        let rules = p.sim.rules();
        let mut s = spawn_state(rules, piece);
        // src: TETR.IO client Next, ConsiderBlockout, IsOccupied (as Game::consider_blockout)
        while clutch && (s.y as usize) < board.total_rows() && collides(board, rules, s) {
            s.y += 1;
        }
        s
    }

    /// The alternatives at a node: (piece to play, its start, the piece put into hold).
    fn options(
        p: &Params,
        st: &State,
        root: bool,
        clutch: bool,
        cur: Piece,
        next: Option<Piece>,
    ) -> [Option<(PieceState, Option<Piece>)>; 2] {
        let start = if root {
            p.start
        } else {
            Self::spawn(p, &st.board, cur, clutch)
        };
        let hold_ok = if root { p.hold_root } else { p.hold };
        // A hold into an empty slot plays the piece after `cur`; holding the same piece changes nothing.
        let alt = match st.hold {
            _ if !hold_ok => None,
            Some(h) if h == cur => None,
            Some(h) => Some(h),
            None => next,
        };
        // The game spawns the swapped-in piece fresh, raised by the clutch after a clearing lock (`Game::hold`).
        [
            Some((start, None)),
            alt.map(|a| (Self::spawn(p, &st.board, a, clutch), Some(cur))),
        ]
    }

    fn expand(&mut self, p: &Params, n: u32, d: usize) {
        let st = self.materialise(p, n);
        let q = st.queue_pos as usize;
        let next = (q + 1 < p.len).then(|| p.seq[q + 1]);
        let clutch = self.nodes[n as usize].clutch;
        let mut moves = std::mem::take(&mut self.moves);
        for (start, held) in Self::options(p, &st, d == 0, clutch, p.seq[q], next)
            .into_iter()
            .flatten()
        {
            generate(&st.board, p.sim.rules(), start, p.opts, &mut moves);
            if !p.spins {
                drop_spins(&mut moves);
            }
            for &pl in &moves {
                if self.evals >= self.layer_end {
                    break;
                }
                if d == 0 && p.root_filter.is_some_and(|f| !f(pl, held)) {
                    continue;
                }
                self.add_child(p, n, d, &st, pl, held);
            }
        }
        self.moves = moves;
    }

    /// Top-out after a lock whose next piece is at cursor `q`. Unknown pieces: any the bag may deal. The first one
    /// (`q == len`) comes from `p.bag`; the one after it (the tail's) too — a superset, as a 14-bag or a memoryless
    /// randomizer may repeat the drawn piece — or any piece when the first unknown one emptied the bag. Under the
    /// zenith bag either may be the I5 (`Sim::unknown_pieces`).
    fn dies(p: &Params, o: &Outcome, q: usize) -> bool {
        if q < p.len {
            return o.dies_if_next(p.seq[q]);
        }
        let fresh = q > p.len && p.bag.iter().filter(|&&b| b > 0.0).count() <= 1;
        Piece::ALL
            .iter()
            .any(|&x| (fresh || p.bag[x as usize] > 0.0) && o.dies_if_next(x))
            || (o.dies_if_next(Piece::I5) && p.sim.unknown_pieces().contains(&Piece::I5))
    }

    fn add_child(
        &mut self,
        p: &Params,
        parent: u32,
        d: usize,
        st: &State,
        pl: Placement,
        held: Option<Piece>,
    ) {
        let (s2, o) = p.sim.advance_search(st, pl, held);
        self.evals += 1;
        let room = self.layer_end.saturating_sub(self.evals);
        let pn = self.nodes[parent as usize];
        let acc = pn.acc + self.decay[d] * p.eval.reward(p.weights, &o);
        let q2 = s2.queue_pos as usize;
        let dead = Self::dies(p, &o, q2);
        let dead_score = DEAD + DEAD_PLY * (d + 1) as f32 + acc;
        let attack = pn
            .attack
            .saturating_add(o.attack().min(u16::MAX as u32) as u16);
        if !dead {
            self.spike[d + 1] = self.spike[d + 1].max(attack);
        }
        let idx = self.nodes.len() as u32;
        let mut new = Node {
            key: state_key(&s2),
            parent,
            slot: NONE,
            acc,
            score: dead_score,
            root: if d == 0 {
                (idx as usize - self.layers[d + 1]) as u16
            } else {
                pn.root
            },
            attack,
            placement: pl,
            held: held.is_some(),
            leaf: dead || q2 >= p.len || d + 1 >= p.depth,
            dead,
            clutch: o.lines > 0 && p.sim.clutch(&s2),
        };
        let slot = match self.table.find(new.key, &self.nodes) {
            Ok(old) => {
                let o = &mut self.nodes[old as usize];
                if new.acc > o.acc || (new.acc == o.acc && new.root < o.root) {
                    // Equal states have equal static values: reuse the stored one.
                    if !dead {
                        new.score = if o.dead {
                            let (v, n) = Self::quiesce(p, &s2, room);
                            self.evals += n;
                            acc + self.decay[d + 1] * v
                        } else {
                            acc + (o.score - o.acc)
                        };
                    }
                    // Root moves are numbered by their position in layer 1.
                    let root = if d == 0 { o.root } else { new.root };
                    *o = Node { root, ..new };
                }
                return;
            }
            Err(slot) => slot,
        };
        if !dead {
            let (v, n) = Self::quiesce(p, &s2, room);
            self.evals += n;
            new.score = acc + self.decay[d + 1] * v;
        }
        self.nodes.push(new);
        self.table.put(slot, idx);
    }

    /// Value of a child state (quiescence): its static value `v`, or, when a T-spin slot is ready (`t_slots`: the rows
    /// are complete but for the T's cells and the T reaches the slot), `v + p × (best − v)`, where `best` is the
    /// better of `v` and the spin's reward plus the value after it, and `p` the chance that a T is playable next: 1
    /// with a T in hold or next in the queue, else the bag's chance that the first unknown piece is a T. Also returns
    /// the extra evaluations (one per ready slot, at most `room`; counted in the budget).
    fn quiesce(p: &Params, st: &State, room: u64) -> (f32, u64) {
        // The spin is assumed to come by soft drop and a rotation into the slot: never with spins off (`drop_spins`)
        // or without soft drop, and not under 20G, where no time passes between the keys and the piece moves on the
        // surface (the path contract); there move generation at the next ply finds the spins that are reachable.
        if !p.spins || p.opts.no_soft_drop || p.opts.twenty_g {
            return (p.eval.value(p.weights, st), 0);
        }
        let (v, spins) = p.eval.value_and_t_spins(p.weights, st);
        if spins == [None; 2] {
            return (v, 0);
        }
        let q = st.queue_pos as usize;
        let p_t = if p.hold && st.hold == Some(Piece::T) {
            1.0
        } else if q < p.len {
            (p.seq[q] == Piece::T) as u8 as f32
        } else {
            p.bag[Piece::T as usize]
        };
        if p_t == 0.0 {
            return (v, 0);
        }
        let (mut best, mut n) = (v, 0);
        for pl in spins.into_iter().flatten().take(room as usize) {
            let (s2, o) = p.sim.advance_search(st, pl, None);
            n += 1;
            best = best.max(
                p.eval.reward(p.weights, &o)
                    + p.weights.reward_decay * p.eval.value(p.weights, &s2),
            );
        }
        (v + p_t * (best - v), n)
    }

    /// Picks the leaves, runs the tail and fills `pass_out`; false if interrupted.
    fn finish(&mut self, p: &Params, budget: u64, limit: &mut Limit) -> bool {
        let Some(deepest) = (1..self.layers.len() - 1)
            .rev()
            .find(|&l| self.layers[l] < self.layers[l + 1])
        else {
            self.pass_out.clear();
            return true;
        };
        self.cand.clear();
        for l in 1..=deepest {
            for i in self.layers[l]..self.layers[l + 1] {
                let n = &self.nodes[i];
                if l == deepest || n.leaf {
                    self.cand.push((rank(n.score, n.root), i as u32, n.score));
                }
            }
        }
        if Self::speculates(p, budget) && !self.cand.is_empty() {
            // Leaves without a tail get the mean correction of those with one, so all scores stay comparable.
            let (mut sum, mut count) = (0.0f64, 0u32);
            let mut sorted = 0;
            for k in 0..self.cand.len() {
                sort_prefix(&mut self.cand, &mut sorted, k + 1, |c| (c.0, c.1));
                let (_, n, static_score) = self.cand[k];
                if self.nodes[n as usize].dead {
                    continue;
                }
                if !self.poll(limit) {
                    return false;
                }
                let depth = self.depth_of(n);
                match self.tail(p, n, depth, budget) {
                    Some(t) => {
                        sum += (t - static_score) as f64;
                        count += 1;
                        self.cand[k].2 = t;
                    }
                    None => {
                        // the tail ran out of budget: a larger pass would cover more leaves
                        self.saturated = true;
                        let bias = if count > 0 {
                            (sum / count as f64) as f32
                        } else {
                            0.0
                        };
                        for c in &mut self.cand[k..] {
                            if !self.nodes[c.1 as usize].dead {
                                c.2 += bias;
                            }
                        }
                        break;
                    }
                }
            }
        }
        self.fill_output();
        true
    }

    fn depth_of(&self, n: u32) -> usize {
        self.layers.partition_point(|&s| s <= n as usize) - 1
    }

    /// Bag-expectation tail of leaf `n` (layer `d`): acc + decay^d × E[best (reward + decay × value) of the next
    /// piece, the hold piece allowed]; None when the budget ran out first.
    fn tail(&mut self, p: &Params, n: u32, d: usize, budget: u64) -> Option<f32> {
        let st = self.materialise(p, n);
        let node = self.nodes[n as usize];
        let q = st.queue_pos as usize;
        let known = q < p.len;
        let decay = p.weights.reward_decay;
        let mut expected = 0.0f32;
        let mut moves = std::mem::take(&mut self.moves);
        let mut complete = true;
        let pieces: &[Piece] = if known {
            std::slice::from_ref(&p.seq[q])
        } else {
            &Piece::ALL
        };
        // For an unknown piece the hold alternative plays the piece in hold whichever piece was drawn: only the piece
        // then left in hold differs, which nothing scored reads. Its best (and its evaluation count, charged again
        // to every piece that uses it) is computed once.
        let mut swapped: Option<(f32, u64)> = None;
        'pieces: for &piece in pieces {
            let prob = if known { 1.0 } else { p.bag[piece as usize] };
            if prob == 0.0 {
                continue;
            }
            let next = (known && q + 1 < p.len).then(|| p.seq[q + 1]);
            let mut best = DEAD;
            let options = Self::options(p, &st, false, node.clutch, piece, next);
            for (k, (start, held)) in options
                .into_iter()
                .enumerate()
                .filter_map(|(k, o)| Some((k, o?)))
            {
                let reuse = k == 1 && !known;
                if let Some((b, n)) = swapped.filter(|_| reuse) {
                    if self.evals + n > budget {
                        self.evals = budget;
                        complete = false;
                        break 'pieces;
                    }
                    self.evals += n;
                    best = best.max(b);
                    continue;
                }
                generate(&st.board, p.sim.rules(), start, p.opts, &mut moves);
                if !p.spins {
                    drop_spins(&mut moves);
                }
                let mut branch = DEAD;
                for &pl in &moves {
                    if self.evals >= budget {
                        complete = false;
                        break 'pieces;
                    }
                    let (s2, o) = p.sim.advance_search(&st, pl, held);
                    self.evals += 1;
                    let v = if Self::dies(p, &o, s2.queue_pos as usize) {
                        DEAD
                    } else {
                        decay * p.eval.value(p.weights, &s2)
                    };
                    branch = branch.max(p.eval.reward(p.weights, &o) + v);
                }
                if reuse {
                    swapped = Some((branch, moves.len() as u64));
                }
                best = best.max(branch);
            }
            expected += prob * best;
        }
        self.moves = moves;
        complete.then(|| node.acc + self.decay[d] * expected)
    }

    fn fill_output(&mut self) {
        let (lo, hi) = (self.layers[1], self.layers[2]);
        self.root_best.clear();
        self.root_best.resize(hi - lo, (f32::NEG_INFINITY, NONE));
        for &(_, n, score) in &self.cand {
            let r = &mut self.root_best[self.nodes[n as usize].root as usize];
            if score > r.0 || (score == r.0 && n < r.1) {
                *r = (score, n);
            }
        }
        let out = &mut self.pass_out;
        out.clear();
        for (i, &(score, leaf)) in self.root_best.iter().enumerate() {
            let node = &self.nodes[lo + i];
            let pv_start = out.pvs.len();
            let mut cur = leaf;
            while cur != NONE && cur != 0 {
                out.pvs.push(self.nodes[cur as usize].placement);
                cur = self.nodes[cur as usize].parent;
            }
            out.pvs[pv_start..].reverse();
            if leaf == NONE {
                out.pvs.push(node.placement);
            }
            out.roots.push(RootMove {
                hold: node.held,
                placement: node.placement,
                score,
                pv_start: pv_start as u32,
                pv_len: (out.pvs.len() - pv_start) as u8,
            });
            if score > out.roots[out.best].score {
                out.best = i;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tb_engine::attack::{ChunkList, EventList};
    use tb_engine::game::Game;
    use tb_engine::RuleConfig;

    use super::*;
    use crate::obs::{Observation, OpponentView};

    /// `Sim::advance_search` keeps garbage that would not top us out on the meter and reports the top-out otherwise
    /// (at most one living opponent; with more, or where attacks never cancel, it lets the garbage in as `advance`
    /// does).
    #[test]
    fn searched_garbage_stays_on_the_meter_unless_it_kills() {
        let rules = Arc::new(RuleConfig::default());
        for (stack, kills) in [(4, false), (15, true)] {
            let mut g = Game::new(Arc::clone(&rules), 1);
            let mut board = Board::new(rules.board_width, rules.board_height);
            for y in 0..stack {
                board.set_row(y, board.full_row() & !1, false);
            }
            g.set_board(board);
            g.receive_garbage(8, 1, 0);
            g.advance_to(40);
            let obs = Observation::from_game(&g, 40, vec![]);
            let sim = Sim::new(&rules, &obs, 20, 0);
            let root = State::root(&obs);
            assert_eq!(root.garbage.active(root.frame), 8);
            let mut moves = Vec::new();
            generate(
                &root.board,
                &rules,
                obs.current,
                GenOpts::default(),
                &mut moves,
            );
            let p = *moves
                .iter()
                .find(|p| sim.advance(&root, **p, None).1.lines == 0)
                .unwrap();
            let (entered, o) = sim.advance(&root, p, None);
            let (kept, k) = sim.advance_search(&root, p, None);
            assert_eq!(o.tanked, 8);
            assert_eq!(entered.board.garbage_rows(), 8);
            let dead = o.smashed || o.spawn_blocked != 0;
            assert_eq!(dead, kills, "stack {stack}");
            assert_eq!((k.tanked, k.entered), (0, 0));
            assert_eq!((k.smashed, k.spawn_blocked), (o.smashed, o.spawn_blocked));
            assert_eq!(kept.board.garbage_rows(), 0);
            assert_eq!(kept.garbage.total(), 8);
            assert_eq!(kept.garbage.active(kept.frame), 8);
            // against two living opponents the garbage enters as in `advance`
            let view = OpponentView::from_game(&g, 1, false, 3.0);
            let ffa = Observation::from_game(&g, 40, vec![view.clone(), view]);
            let sim = Sim::new(&rules, &ffa, 20, 0);
            let (s, o) = sim.advance(&root, p, None);
            let (searched, so) = sim.advance_search(&root, p, None);
            assert_eq!((so.tanked, so.entered), (o.tanked, o.entered));
            assert_eq!(searched.board.garbage_rows(), s.board.garbage_rows());
            // royale without opponent views (TBP's `opponents` is optional): a free-for-all, the garbage enters
            let royale = RuleConfig {
                mode: tb_engine::config::Mode::Royale,
                ..(*rules).clone()
            };
            let sim = Sim::new(&royale, &obs, 20, 0);
            let (searched, so) = sim.advance_search(&root, p, None);
            assert_eq!((so.tanked, so.entered), (o.tanked, o.entered));
            assert_eq!(searched.board.garbage_rows(), s.board.garbage_rows());
            // a versus observation without views: a duel unless two or more players target us
            let targeted = Observation {
                targeted_by: 2,
                ..obs.clone()
            };
            let sim = Sim::new(&rules, &targeted, 20, 0);
            let (searched, so) = sim.advance_search(&root, p, None);
            assert_eq!((so.tanked, so.entered), (o.tanked, o.entered));
            assert_eq!(searched.board.garbage_rows(), s.board.garbage_rows());
            let one = Observation {
                targeted_by: 1,
                ..obs.clone()
            };
            let sim = Sim::new(&rules, &one, 20, 0);
            assert_eq!(sim.advance_search(&root, p, None).0.board.garbage_rows(), 0);
            // where attacks never cancel garbage (blocking "none", classic) it enters in a duel too
            let mut never = (*rules).clone();
            never.garbage.blocking = tb_engine::config::GarbageBlocking::None;
            let duel =
                Observation::from_game(&g, 40, vec![OpponentView::from_game(&g, 1, false, 3.0)]);
            let sim = Sim::new(&never, &duel, 20, 0);
            let (s, o) = sim.advance(&root, p, None);
            let (searched, so) = sim.advance_search(&root, p, None);
            assert_eq!(o.tanked, 8);
            assert_eq!((so.tanked, so.entered), (o.tanked, o.entered));
            assert_eq!(searched.board.garbage_rows(), s.board.garbage_rows());
        }
    }

    /// After the first unknown piece, the death check covers every piece that may follow it.
    #[test]
    fn death_after_the_first_unknown_piece() {
        let rules = RuleConfig::default();
        let obs = Observation::from_game(&Game::new(Arc::new(rules.clone()), 1), 0, vec![]);
        let sim = Sim::new(&rules, &obs, 20, 0);
        let eval = Evaluator::new(&rules);
        let weights = Weights::default();
        let mut bag = [0.0; 7];
        bag[Piece::I as usize] = 1.0; // the bag in progress holds only an I
        let p = Params {
            sim: &sim,
            eval: &eval,
            weights: &weights,
            root: State::root(&obs),
            start: obs.current,
            seq: [obs.current.piece; MAX_PIECES],
            len: 1,
            hold_root: true,
            hold: true,
            last_cleared: obs.last_cleared,
            opts: GenOpts::default(),
            spins: true,
            depth: 1,
            max_width: 0,
            diversity: 0,
            bag,
            speculate: true,
            root_filter: None,
        };
        // Every spawn but the I's is blocked.
        let o = Outcome {
            piece: Piece::T,
            spin: Spin::None,
            lines: 0,
            garbage_cleared: 0,
            pc: false,
            raw: ChunkList::default(),
            sent: EventList::default(),
            cancelled: 0,
            tanked: 0,
            entered: 0,
            b2b_before: -1,
            b2b_after: -1,
            combo_before: -1,
            combo: -1,
            surge: 0,
            held: false,
            tuck: false,
            lockout: false,
            smashed: false,
            spawn_blocked: 0x7f & !(1 << Piece::I as u8),
            spawn_delay: 0,
        };
        // The first unknown piece is the I: it spawns.
        assert!(!Search::dies(&p, &o, 1));
        // The piece after it starts a new bag: any piece.
        assert!(Search::dies(&p, &o, 2));
        // With two pieces left, the one after the first unknown is one of them (or a repeat).
        let mut two = p.clone();
        two.bag[Piece::T as usize] = 0.5;
        two.bag[Piece::I as usize] = 0.5;
        assert!(Search::dies(&two, &o, 2));
        let only_i_blocked = Outcome {
            spawn_blocked: 1 << Piece::I as u8,
            ..o
        };
        assert!(Search::dies(&two, &only_i_blocked, 2));
        let only_s_blocked = Outcome {
            spawn_blocked: 1 << Piece::S as u8,
            ..o
        };
        assert!(!Search::dies(&two, &only_s_blocked, 2));
    }

    /// States that differ only in which rows are garbage (starting maps) are not merged: the newest garbage row's
    /// hole continues into the next lines and `garbage_cover` reads the rows.
    #[test]
    fn garbage_rows_are_keyed_by_position() {
        let state = |garbage_row: usize| {
            let mut b = Board::new(10, 20);
            b.set_row(0, 0b11_1111_1110, garbage_row == 0);
            b.set_row(1, 0b01_1111_1111, garbage_row == 1);
            State::new(b)
        };
        let (low, high) = (state(0), state(1));
        assert_eq!(low.board.rows(), high.board.rows());
        assert_eq!(low.board.garbage_rows(), high.board.garbage_rows());
        assert_ne!(state_key(&low), state_key(&high));
        assert_eq!(state_key(&low), state_key(&state(0)));
    }

    /// Under the zenith bag any unknown piece may be the I5 (dealt once per run, at a sickness of 40 or more, which
    /// the bot does not track): a blocked I5 spawn alone kills an unknown next piece there, and only there.
    #[test]
    fn an_unknown_piece_may_be_the_i5_under_the_zenith_bag() {
        let only_i5_blocked = Outcome {
            piece: Piece::T,
            spin: Spin::None,
            lines: 0,
            garbage_cleared: 0,
            pc: false,
            raw: ChunkList::default(),
            sent: EventList::default(),
            cancelled: 0,
            tanked: 0,
            entered: 0,
            b2b_before: -1,
            b2b_after: -1,
            combo_before: -1,
            combo: -1,
            surge: 0,
            held: false,
            tuck: false,
            lockout: false,
            smashed: false,
            spawn_blocked: 1 << Piece::I5 as u8,
            spawn_delay: 0,
        };
        for (rules, deals_i5) in [
            (tb_engine::presets::preset("quick-play").unwrap(), true),
            (RuleConfig::default(), false),
        ] {
            let obs = Observation::from_game(&Game::new(Arc::new(rules.clone()), 1), 0, vec![]);
            let sim = Sim::new(&rules, &obs, 20, 0);
            let eval = Evaluator::new(&rules);
            let weights = Weights::default();
            let mut seq = [obs.current.piece; MAX_PIECES];
            seq[1] = Piece::T;
            let p = Params {
                sim: &sim,
                eval: &eval,
                weights: &weights,
                root: State::root(&obs),
                start: obs.current,
                seq,
                len: 2,
                hold_root: true,
                hold: true,
                last_cleared: obs.last_cleared,
                opts: GenOpts::default(),
                spins: true,
                depth: 1,
                max_width: 0,
                diversity: 0,
                bag: [1.0 / 7.0; 7],
                speculate: true,
                root_filter: None,
            };
            assert!(!Search::dies(&p, &only_i5_blocked, 1), "{}", rules.name);
            assert_eq!(
                Search::dies(&p, &only_i5_blocked, 2),
                deals_i5,
                "{}",
                rules.name
            );
            assert_eq!(
                Search::dies(&p, &only_i5_blocked, 3),
                deals_i5,
                "{}",
                rules.name
            );
        }
    }

    /// The bag tail of a leaf whose next piece is known plays that piece, the I5 included: a depth-1 search whose
    /// tail plays the known I5 scores every root move as a depth-2 search without a tail.
    #[test]
    fn the_tail_plays_a_known_i5() {
        let rules = RuleConfig::default();
        let obs = Observation::from_game(&Game::new(Arc::new(rules.clone()), 1), 0, vec![]);
        let sim = Sim::new(&rules, &obs, 20, 0);
        let eval = Evaluator::new(&rules);
        let weights = Weights::default();
        let mut seq = [Piece::I5; MAX_PIECES];
        seq[0] = obs.current.piece;
        let p = Params {
            sim: &sim,
            eval: &eval,
            weights: &weights,
            root: State::root(&obs),
            start: obs.current,
            seq,
            len: 2,
            hold_root: false,
            hold: false,
            last_cleared: obs.last_cleared,
            opts: GenOpts::default(),
            spins: true,
            depth: 1,
            max_width: 0,
            diversity: 0,
            bag: [1.0 / 7.0; 7],
            speculate: true,
            root_filter: None,
        };
        let full = Params {
            depth: 2,
            speculate: false,
            ..p.clone()
        };
        let scores = |p: &Params| {
            let mut s = Search::new();
            let out = s.run(p, 1_000_000, &mut || false);
            out.roots.iter().map(|r| r.score).collect::<Vec<_>>()
        };
        let (tail, two) = (scores(&p), scores(&full));
        assert!(!tail.is_empty() && tail.len() == two.len());
        for (a, b) in tail.iter().zip(&two) {
            assert!(
                a.is_finite() && (a - b).abs() <= 1e-3 * b.abs().max(1.0),
                "{a} vs {b}"
            );
        }
    }
}
