//! The search's state transition (NOTES.md §3.2): place → clear → Quick Play wounds → attack (each chunk
//! fighting the meter) → tank (instant, deferred to the spawn, continuous or delayed entry), mirroring `Game::lock`
//! and the frames up to the next lock on a compact state without heap data.
//!
//! ENGINE COUPLING: this is the only module of the bot library that uses the engine's attack, garbage and lock
//! machinery (`attack::resolve`, `AttackSink`, the segment phases, blocking / opener / cap / travel / entry rules,
//! the All-Spin wounds). When the engine's lock pipeline changes, adapt this file (and keep `tests/sim_diff.rs`
//! green).
//!
//! Quick Play rules inside a lock: the scored line count (`LockResult::scored_lines`: All-Spin reversed scores a
//! clear without a spin as a single, a five-line I5 clear scores as a quad), the All-Spin and All-Spin reversed dupe
//! rules (one wound line, or twenty and the clutch off for good), Double Hole reversed's blight (through
//! `attack::resolve`) and its refill to four garbage rows after every lock; the reversed mods' option changes (board
//! height, ARE, entry, spins, cap, hold) come with the `RuleConfig`. The I5 is placed, cleared and spawn-checked like
//! any piece (`cells` gives its five cells).
//!
//! Approximations (none of them changes what a lock sends, cancels or lets in for the information the bot has):
//! - "rng" rounding rounds to nearest (the engine draws from the hidden garbage RNG; nearest is its likelier outcome).
//! - Holes of lines that enter after the root are drawn from a search-local RNG (`Sim::holes`): columns with the
//!   messiness chances and `nosame` / `center` (`determinise`; wound lines: uniform columns), shaped as the engine
//!   shapes them (Double Hole's second hole, No Hold reversed's adjacent pair with a side drawn
//!   at random, Double Hole reversed's six or seven holes); Quick Play's `garbagefavor` height ranking and Volatile
//!   reversed's column drawn one ahead are not modelled.
//! - Quick Play fatigue rows, garbage arriving after the root, and the cancelling sickness (extra zenith-bag pieces,
//!   the I5 among them, larger attacks received later; never what a lock sends) are not modelled.
//! - A lost life (stock, Zen) counts as a death.

use tb_engine::attack::{self, AttackSink, Chunk, ChunkList, Clear, ComboState, EventList};
use tb_engine::config::{
    BagType, GarbageBlocking, GarbageEntry, Mode, Rounding, RuleConfig, TargetBonus, ZenithMod,
};
use tb_engine::movegen::Placement;
use tb_engine::movement::collides;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::zenith::garbage_params;
use tb_engine::{Board, Piece, PieceState, Spin, TetrioRng, MAX_ROWS, MAX_WIDTH};

use crate::obs::{Incoming, Observation, Phase};

/// Garbage-meter segments a `State` tracks; further segments are merged.
pub const MAX_INCOMING: usize = 8;
/// Lines entering the board with their own determinised hole; later lines reuse the last one.
pub(crate) const MAX_HOLE_LINES: usize = 64;
/// All-Spin wound lines a `State` tracks: every row of the largest board, so none is ever dropped.
pub(crate) const MAX_WOUNDS: usize = MAX_ROWS;
/// Runs of wound lines sharing a countdown that a `State` tracks. A new line starts at `5 + floor` (at most 15) and
/// every countdown falls by one per non-dupe clear, so the countdowns never rise from a line to the one above it:
/// 15 runs, plus one where the root's lines meet the ones pushed since, cover every reachable state.
const MAX_WOUND_RUNS: usize = 16;
/// Wound lines an All-Spin dupe pushes; All-Spin reversed (The Warlock) pushes twenty.
// src: TETR.IO client AnnounceLines (`n = allspin_reversed ? 20 : 1`)
const WARLOCK_WOUNDS: u8 = 20;
/// Double Hole reversed (Damnation) refills the board to this many garbage rows after every lock.
// src: TETR.IO client ZenithManager.AfterLineClear (`e = 4 − CountGarbageLinesNoPerma()`)
const DAMNATION_ROWS: u32 = 4;
/// A frame that never comes (sleeping, in-flight or shielded segments).
pub const NEVER: u32 = u32::MAX;

/// One pending segment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Segment {
    amount: u16,
    /// Travel end (`NEVER` while in flight); a windup part: the frame it joins the meter.
    hit: u32,
    /// First read frame a lock can let it in (`NEVER`: sleeping, in flight or shielded).
    ready: u32,
    /// Frames per caution / danger phase.
    delay: u16,
    sleeping: bool,
    shielded: bool,
    /// A Quick Play windup part: joins the back of the meter at `hit` (then travels like any arrival).
    windup: bool,
}

impl Segment {
    /// On the meter at read frame `frame` (a windup part joins it at `hit`).
    fn joined(&self, frame: u32) -> bool {
        !self.windup || self.hit <= frame
    }
}

/// Pending garbage: the meter's segments in queue order and the continuous-entry lines still rising.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Pending {
    seg: [Segment; MAX_INCOMING],
    len: u8,
    /// Continuous entry: tanked lines still rising.
    entering: u16,
    /// Continuous entry: no line rises before this frame.
    entry_at: u32,
    /// Lines that entered the board since the root (indexes `Sim::holes`; the root's rising lines come first).
    entered: u16,
    /// Lines removed from the meter since the root (cancelled or tanked).
    consumed: u16,
}

impl Pending {
    /// The meter of an observation. Beyond `MAX_INCOMING` segments the two neighbours whose ready frames (counted
    /// from `now`) are closest merge at the earlier frame: exact when both are ready or equally ready, otherwise
    /// the merged lines are assumed to arrive early, never late.
    pub fn from_incoming(items: &[Incoming], now: u32, entering: u16, entry_at: u32) -> Self {
        let mut seg = [Segment::default(); MAX_INCOMING + 1];
        let mut n = 0;
        for i in items.iter().filter(|i| i.amount > 0) {
            seg[n] = Segment {
                amount: i.amount,
                hit: i.hit_frame.unwrap_or(NEVER),
                ready: if i.shielded { NEVER } else { i.ready_frame },
                delay: i.delay,
                sleeping: i.phase == Phase::Sleeping,
                shielded: i.shielded,
                windup: i.windup,
            };
            n += 1;
            if n > MAX_INCOMING {
                let cost = |j: usize| {
                    let gap = seg[j].ready.max(now).abs_diff(seg[j + 1].ready.max(now));
                    (seg[j].amount.checked_add(seg[j + 1].amount).is_none(), gap)
                };
                let j = (0..MAX_INCOMING).min_by_key(|&j| cost(j)).unwrap_or(0);
                let b = seg[j + 1];
                let a = &mut seg[j];
                a.amount = a.amount.saturating_add(b.amount);
                a.ready = a.ready.min(b.ready);
                a.hit = a.hit.min(b.hit);
                a.sleeping &= b.sleeping;
                a.shielded &= b.shielded;
                a.windup &= b.windup;
                seg.copy_within(j + 2.., j + 1);
                n -= 1;
            }
        }
        let mut p = Pending {
            len: n as u8,
            entering,
            entry_at,
            ..Pending::default()
        };
        p.seg.copy_from_slice(&seg[..MAX_INCOMING]);
        p
    }

    fn segs(&self) -> &[Segment] {
        &self.seg[..self.len as usize]
    }

    /// (amount, ready frame) per segment, front first (shielded segments have ready frame `NEVER`).
    pub fn items(&self) -> impl Iterator<Item = (u16, u32)> + '_ {
        self.segs().iter().map(|s| (s.amount, s.ready))
    }

    /// Lines that can still enter: the rising lines and the segments that are not shielded (windup parts
    /// included).
    pub fn total(&self) -> u32 {
        self.entering as u32
            + self
                .segs()
                .iter()
                .filter(|s| !s.shielded)
                .map(|s| s.amount as u32)
                .sum::<u32>()
    }

    /// Lines that a lock at read frame `frame` could let in (ignoring the per-lock cap), rising lines included.
    pub fn active(&self, frame: u32) -> u32 {
        self.entering as u32
            + self
                .segs()
                .iter()
                .filter(|s| s.ready <= frame)
                .map(|s| s.amount as u32)
                .sum::<u32>()
    }

    /// Continuous entry: tanked lines still rising.
    pub fn entering(&self) -> u16 {
        self.entering
    }

    /// Lines removed from the meter since the root.
    pub fn consumed(&self) -> u16 {
        self.consumed
    }

    /// Lines that entered the board since the root.
    pub fn entered(&self) -> u16 {
        self.entered
    }

    /// TETR.IO `GetPendingGarbageCount` at read frame `frame`: segments on the meter that are not shielded (in
    /// flight included).
    fn pending(&self, frame: u32) -> u32 {
        self.segs()
            .iter()
            .filter(|s| !s.shielded && s.joined(frame))
            .map(|s| s.amount as u32)
            .sum()
    }

    /// Shielded segments are dropped when their travel ends (by read frame `frame`).
    // src: TETR.IO client IncomingAttackHit (as GarbageQueue::hit)
    fn expire(&mut self, frame: u32) {
        let mut k = 0;
        while k < self.len as usize {
            if self.seg[k].shielded && self.seg[k].hit <= frame {
                self.remove(k);
            } else {
                k += 1;
            }
        }
    }

    /// Removes segment `i`.
    fn remove(&mut self, i: usize) {
        let n = self.len as usize;
        self.seg.copy_within(i + 1..n, i);
        self.len -= 1;
    }

    /// Queue mode: a sleeping head starts its phases at `frame` (its travel may still run; its ready frame follows
    /// the engine's caution → danger → spawn steps).
    // src: TETR.IO client ProcessGarbageStatus (NOTES.md §2.4), as GarbageQueue::process_status
    fn promote(&mut self, frame: u32) {
        if self.len == 0 || !self.seg[0].sleeping {
            return;
        }
        let h = &mut self.seg[0];
        h.sleeping = false;
        let d = h.delay as u32;
        if !h.shielded {
            h.ready = if h.hit == NEVER {
                NEVER
            } else if h.hit <= frame {
                frame + 2 * d
            } else {
                h.hit.max(frame + d)
            };
        }
    }
}

/// Consecutive wound lines with one countdown, bottom-up. Line ids: the root's lines are numbered from the top (0 =
/// the highest), the k-th line pushed since the root is `MAX_WOUNDS + k`; a run's lines are `top .. top + count`,
/// the highest id at the bottom (a push goes below the older lines).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct WoundRun {
    /// Non-dupe clears until the lines open.
    left: i16,
    count: u8,
    top: u8,
}

/// The Quick Play state a lock updates beyond the board and the counters: the All-Spin dupe reference, the closed
/// wound lines (bottom-up; their hole masks are the `Sim`'s, see `Sim::wound_lines`), the clutch an All-Spin
/// reversed dupe turned off, and Double Hole reversed's blight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Wounds {
    pub last_clear: Option<(u8, Piece, Spin)>,
    runs: [WoundRun; MAX_WOUND_RUNS],
    len: u8,
    /// Wound lines pushed since the root (indexes `Sim::wound_holes`).
    made: u8,
    clutch_lost: bool,
    blighted: bool,
}

impl Wounds {
    /// The All-Spin state of an observation: `wounds` = (hole mask, non-dupe clears left) bottom-up, as
    /// `ZenithView::wounds`. Only the countdowns are kept here; `Sim::new` reads the hole masks from the same
    /// observation.
    pub fn new(last_clear: Option<(u8, Piece, Spin)>, wounds: &[(u32, i32)]) -> Self {
        let mut w = Wounds {
            last_clear,
            ..Wounds::default()
        };
        let n = wounds.len().min(MAX_WOUNDS);
        for (i, &(_, left)) in wounds[..n].iter().enumerate() {
            let left = left.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            let id = (n - 1 - i) as u8;
            let k = w.len as usize;
            if k > 0 && (w.runs[k - 1].left == left || k == MAX_WOUND_RUNS) {
                // (a run that would not fit joins the one below: never reached, see MAX_WOUND_RUNS)
                let r = &mut w.runs[k - 1];
                r.top = id;
                r.count += 1;
            } else {
                w.runs[k] = WoundRun {
                    left,
                    count: 1,
                    top: id,
                };
                w.len += 1;
            }
        }
        w
    }

    /// Closed wound lines.
    pub fn count(&self) -> usize {
        self.runs().iter().map(|r| r.count as usize).sum()
    }

    /// All-Spin reversed: a dupe turned the clutch off for the rest of the game.
    pub fn clutch_lost(&self) -> bool {
        self.clutch_lost
    }

    /// Double Hole reversed: the last clear that sent anything cleared garbage rows (`ComboState::blighted`).
    pub fn blighted(&self) -> bool {
        self.blighted
    }

    fn runs(&self) -> &[WoundRun] {
        &self.runs[..self.len as usize]
    }

    /// The wound runs bottom-up as (top line id, lines, countdown), for state hashing.
    pub(crate) fn runs_key(&self) -> impl Iterator<Item = (u8, u8, i16)> + '_ {
        self.runs().iter().map(|r| (r.top, r.count, r.left))
    }

    /// Pushes a line with `left` clears to go below the others.
    fn push(&mut self, left: i16) {
        let id = (MAX_WOUNDS + self.made as usize).min(u8::MAX as usize) as u8;
        self.made = self.made.saturating_add(1);
        let k = self.len as usize;
        if k > 0 {
            let r = &mut self.runs[0];
            // (a run that would not fit joins the bottom one: never reached, see MAX_WOUND_RUNS)
            if (r.left == left && r.top as usize + r.count as usize == id as usize)
                || k == MAX_WOUND_RUNS
            {
                r.count += 1;
                return;
            }
        }
        self.runs.copy_within(0..k, 1);
        self.runs[0] = WoundRun {
            left,
            count: 1,
            top: id,
        };
        self.len += 1;
    }

    /// Removes the lowest line whose countdown ran out: (its index among the wound lines, bottom-up; its id).
    fn take_expired(&mut self) -> Option<(usize, u8)> {
        let g = self.runs().iter().position(|r| r.left <= 0)?;
        let below = self.runs[..g].iter().map(|r| r.count as usize).sum();
        let r = &mut self.runs[g];
        r.count -= 1;
        let id = r.top + r.count;
        if r.count == 0 {
            let n = self.len as usize;
            self.runs.copy_within(g + 1..n, g);
            self.len -= 1;
        }
        Some((below, id))
    }
}

/// A search node's game state after some locks. No heap data; cloning is a copy.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub board: Board,
    pub hold: Option<Piece>,
    /// Index of the piece to play next in the search's piece sequence (the root's current piece is 0; a hold into an
    /// empty slot uses up one extra piece).
    pub queue_pos: u8,
    pub b2b: i16,
    pub combo: i16,
    /// Pieces placed in the game so far (opener phase).
    pub pieces: u32,
    /// Lines sent so far as counted by the opener-phase rule.
    pub sent: u32,
    /// Estimated frame of the next lock (its stamp: `Game::lock`'s `frame`).
    pub frame: u32,
    /// Stored defensive target bonus (TETR.IO `garbagebonus`).
    pub garbage_bonus: f64,
    pub garbage: Pending,
    pub wounds: Wounds,
}

impl State {
    /// A fresh game on `board`: no hold, no chains, nothing pending, frame 0.
    pub fn new(board: Board) -> Self {
        let c = ComboState::default();
        State {
            board,
            hold: None,
            queue_pos: 0,
            b2b: c.b2b,
            combo: c.combo,
            pieces: 0,
            sent: 0,
            frame: 0,
            garbage_bonus: 0.0,
            garbage: Pending::default(),
            wounds: Wounds::default(),
        }
    }

    /// The search root; the next lock is assumed to happen at `obs.frame`.
    pub fn root(obs: &Observation) -> Self {
        let wounds = obs
            .zenith
            .as_ref()
            .map_or_else(Wounds::default, |z| Wounds {
                clutch_lost: z.clutch_lost,
                blighted: z.blighted,
                ..Wounds::new(z.last_clear, &z.wounds)
            });
        State {
            board: obs.board.clone(),
            hold: obs.hold,
            queue_pos: 0,
            b2b: obs.b2b,
            combo: obs.combo,
            pieces: obs.pieces,
            sent: obs.sent_total,
            frame: obs.frame,
            garbage_bonus: obs.garbage_bonus,
            garbage: Pending::from_incoming(
                &obs.incoming,
                obs.frame.saturating_sub(1),
                obs.entering,
                obs.entry_locked_until,
            ),
            wounds,
        }
    }
}

/// Everything rewards need about one lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub piece: Piece,
    pub spin: Spin,
    /// Lines cleared as the lock scores them (`LockResult::scored_lines`): the cleared lines, except a clear without a
    /// spin under All-Spin reversed (1) and a five-line clear in Quick Play (4). 0 exactly when nothing was cleared.
    pub lines: u8,
    pub garbage_cleared: u8,
    /// All clear (unclearable rows count as empty).
    pub pc: bool,
    /// Chunks before cancelling (surge parts, main attack, all clear), as `LockResult::raw_attack`.
    pub raw: ChunkList,
    /// Lines sent after cancelling, one entry per chunk that sent at least one line.
    pub sent: EventList,
    /// Pending lines removed (meter segments and rising lines).
    pub cancelled: u16,
    /// Garbage lines taken from the meter (now or at the next spawn; continuous / delayed lines enter later).
    pub tanked: u16,
    /// Lines that entered the board before the next lock (instant, delayed and risen continuous lines, Double Hole
    /// reversed's refill).
    pub entered: u16,
    pub b2b_before: i16,
    pub b2b_after: i16,
    pub combo_before: i16,
    pub combo: i16,
    /// Surge released by breaking the chain (before the 3-way split), 0 if none.
    pub surge: u16,
    /// The move used hold.
    pub held: bool,
    /// Needs soft drop or a last-moment rotation (not a straight drop from above).
    pub tuck: bool,
    /// Lock out: the piece locked entirely above the visible field.
    pub lockout: bool,
    /// A garbage line arrived while the top row of the matrix was filled (garbage smash).
    pub smashed: bool,
    /// Bit `p as u8` set: piece `p` cannot spawn after this lock (block out if it comes next or is held in). The I5's
    /// bit is computed only when the search may meet it (`Sim::new`).
    pub spawn_blocked: u8,
    /// Frames from this lock to the next spawn (ARE, delayed entry).
    pub spawn_delay: u32,
}

impl Outcome {
    /// Lines sent.
    pub fn attack(&self) -> u32 {
        self.sent.total()
    }

    /// The game is over (or a life is lost) after this lock if `next` is the piece that spawns.
    pub fn dies_if_next(&self, next: Piece) -> bool {
        self.lockout || self.smashed || self.spawn_blocked >> next as u8 & 1 != 0
    }
}

/// How a pushed line's holes are shaped beyond its column (as the engine's `GarbageQueue::shape_holes`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum HoleRule {
    Plain,
    /// Double Hole: with chance ½ a second hole in another column.
    DoubleHole,
    /// No Hold reversed (Asceticism): the column's neighbour on the current side (inward at a wall); the side changes
    /// with chance `side_change` per line.
    Asceticism {
        side_change: f64,
    },
    /// Double Hole reversed (Damnation): 7 (chance ½) or 6 random holes instead of the column.
    Damnation,
}

/// Per-search transition context: the rules, the root's garbage numbers and the determinised holes.
#[derive(Clone, Debug)]
pub struct Sim<'a> {
    rules: &'a RuleConfig,
    enemies: u8,
    frames_per_piece: u32,
    /// Read frame of the root lock; the root's multiplier and cap are exact there.
    root_now: u32,
    root_multiplier: f64,
    root_cap: u32,
    /// Spawn states by `Piece as usize` (the I5 last).
    spawns: [PieceState; 8],
    /// Spawns the top-out check covers: the seven tetrominoes, and the I5 when the search may meet it (the zenith bag
    /// deals it, or it is in the observation's current piece, hold or queue).
    n_spawns: usize,
    /// Lowest row any covered spawn cell occupies: a stack below it cannot block a spawn.
    spawn_floor: usize,
    /// Quick Play floor (wound countdown `5 + floor`), All-Spin.
    floor: u8,
    quick_play: bool,
    /// The All-Spin dupe rules (All-Spin or All-Spin reversed).
    allspin: bool,
    /// All-Spin reversed (The Warlock).
    warlock: bool,
    /// Double Hole reversed (Damnation).
    damnation: bool,
    hole_rule: HoleRule,
    /// `advance_search` keeps garbage on the meter (at most one living opponent, or Quick Play), where attacks may
    /// cancel it (not under blocking "none"). An observation without opponent views (TBP leaves them optional) counts
    /// as a free-for-all in a royale or when two or more players target us (`targeted_by`), as a duel otherwise.
    debt: bool,
    /// Hole mask of the k-th line entering the board since the root (k = `Pending::entered`). `new` draws them
    /// following the ruleset's messiness; a caller that knows the real holes may overwrite them.
    pub holes: [u32; MAX_HOLE_LINES],
    /// Hole mask of the k-th All-Spin wound line pushed since the root (later ones reuse the last); all 0 when the
    /// rules have no wounds.
    pub wound_holes: [u32; MAX_WOUNDS],
    /// Hole masks of the root's wound lines, by id (`Wounds::new`: 0 = the highest).
    root_wound_holes: [u32; MAX_WOUNDS],
}

/// The engine's chunk dispatch on the search state (`Game::lock`'s `Dispatch`).
struct Dispatch<'s, 'a> {
    sim: &'s Sim<'a>,
    garbage: &'s mut Pending,
    sent_total: &'s mut u32,
    pieces: u32,
    multiplier: f64,
    /// Lock stamp.
    now: u32,
    /// Read frame of the lock (`lock_frame`).
    read: u32,
    sent: EventList,
    cancelled: u16,
}

impl AttackSink for Dispatch<'_, '_> {
    fn round(&mut self, x: f64) -> u16 {
        self.sim.round(x).clamp(0, u16::MAX as i32) as u16
    }

    fn dispatch(&mut self, chunk: Chunk, garbage_bonus: f64) {
        let g = &self.sim.rules.garbage;
        if !g.enabled {
            return;
        }
        let sent = if g.blocking == GarbageBlocking::None {
            chunk.amount
        } else {
            self.fight(chunk.amount, garbage_bonus)
        };
        if sent >= 1 {
            *self.sent_total += sent as u32;
            self.sent.push(sent);
        }
    }
}

impl Dispatch<'_, '_> {
    /// TETR.IO `FightLines`: `n` and a cancel-only budget (defensive bonus, cancel multiplier, opener phase) cancel
    /// the rising lines, then the segments on the meter front to back; returns what is left to send.
    // src: TETR.IO client FightLines (NOTES.md §2.3), as GarbageQueue::fight
    fn fight(&mut self, n: u16, garbage_bonus: f64) -> u16 {
        let g = &self.sim.rules.garbage;
        let mut n = n as i32;
        let mut budget = 0;
        if g.target_bonus == TargetBonus::Defensive {
            budget += self.sim.round(garbage_bonus * self.multiplier);
        }
        budget += self.sim.round(g.cancel_multiplier * n as f64 - n as f64);
        if self.pieces <= g.opener_phase as u32
            && self.garbage.pending(self.read) >= *self.sent_total
        {
            budget += n;
        }
        let p = &mut *self.garbage;
        while (n > 0 || budget > 0) && (p.entering > 0 || p.len > 0 && p.seg[0].joined(self.read)) {
            if p.entering > 0 {
                p.entering -= 1;
            } else {
                p.seg[0].amount -= 1;
                if p.seg[0].amount == 0 {
                    p.remove(0);
                    if g.queue {
                        p.promote(self.now);
                    }
                }
                p.consumed = p.consumed.saturating_add(1);
            }
            if n > 0 {
                n -= 1;
            } else {
                budget -= 1;
            }
            self.cancelled = self.cancelled.saturating_add(1);
        }
        n.max(0) as u16
    }
}

impl<'a> Sim<'a> {
    /// `frames_per_piece`: estimated frames between locks (60 / pps). `seed` drives the determinised holes only.
    pub fn new(rules: &'a RuleConfig, obs: &Observation, frames_per_piece: u32, seed: u64) -> Self {
        let mut spawns = [spawn_state(rules, Piece::I5); 8];
        for p in Piece::ALL {
            spawns[p as usize] = spawn_state(rules, p);
        }
        let i5 = Piece::I5;
        let n_spawns = if rules.bag == BagType::Zenith
            || obs.current.piece == i5
            || obs.hold == Some(i5)
            || obs.queue.contains(&i5)
        {
            8
        } else {
            7
        };
        let spawn_floor = spawns[..n_spawns]
            .iter()
            .flat_map(|s| {
                cells(rules.kickset, s.piece, s.rot)
                    .iter()
                    .map(move |&(_, dy)| (s.y as i32 + dy as i32).max(0) as usize)
            })
            .min()
            .unwrap_or(0);
        let floor = obs.zenith.as_ref().map_or(0, |z| z.floor);
        let hole_rule = if rules.has_mod(ZenithMod::DoubleHole) {
            HoleRule::DoubleHole
        } else if rules.has_mod(ZenithMod::NoHoldReversed) {
            HoleRule::Asceticism {
                side_change: garbage_params(rules, floor, 0).hole_side_change,
            }
        } else if rules.has_mod(ZenithMod::DoubleHoleReversed) {
            HoleRule::Damnation
        } else {
            HoleRule::Plain
        };
        let mut root_wound_holes = [0; MAX_WOUNDS];
        if let Some(z) = &obs.zenith {
            // the ids of `Wounds::new`
            let n = z.wounds.len().min(MAX_WOUNDS);
            for (i, &(holes, _)) in z.wounds[..n].iter().enumerate() {
                root_wound_holes[n - 1 - i] = holes;
            }
        }
        let mut sim = Sim {
            rules,
            enemies: obs.targeted_by,
            frames_per_piece,
            root_now: lock_frame(rules, obs.frame),
            root_multiplier: obs.multiplier,
            root_cap: obs.garbage_cap,
            spawns,
            n_spawns,
            spawn_floor,
            floor,
            quick_play: rules.mode == Mode::QuickPlay,
            allspin: rules.zenith_allspin(),
            warlock: rules.has_mod(ZenithMod::AllSpinReversed),
            damnation: rules.has_mod(ZenithMod::DoubleHoleReversed),
            hole_rule,
            // (blocking "none", classic: attacks never cancel, the garbage comes in; the meter kept it in duels and the
            // bot lost them to the pre-merge bot, NOTES.md §3.10)
            debt: rules.garbage.blocking != GarbageBlocking::None
                && (rules.mode == Mode::QuickPlay
                    || if obs.opponents.is_empty() {
                        // (no views: a royale, or two or more players targeting us, is a free-for-all)
                        rules.mode != Mode::Royale && obs.targeted_by < 2
                    } else {
                        obs.opponents.iter().filter(|o| o.alive).count() <= 1
                    }),
            holes: [0; MAX_HOLE_LINES],
            wound_holes: [0; MAX_WOUNDS],
            root_wound_holes,
        };
        sim.determinise(obs, seed);
        sim
    }

    pub fn rules(&self) -> &RuleConfig {
        self.rules
    }

    pub fn frames_per_piece(&self) -> u32 {
        self.frames_per_piece
    }

    /// The pieces a piece not yet seen may be: the seven tetrominoes, and the I5 under the zenith bag (it starts a
    /// bag once per run at a cancelling sickness of 40 or more, neither of which the bot tracks).
    pub(crate) fn unknown_pieces(&self) -> &'static [Piece] {
        const WITH_I5: [Piece; 8] = {
            let mut all = [Piece::I5; 8];
            let mut i = 0;
            while i < 7 {
                all[i] = Piece::ALL[i];
                i += 1;
            }
            all
        };
        if self.rules.bag == BagType::Zenith {
            &WITH_I5
        } else {
            &Piece::ALL
        }
    }

    /// The clutch is on in `st`: the rules' clutch, unless an All-Spin reversed dupe turned it off.
    pub fn clutch(&self, st: &State) -> bool {
        self.rules.clutch && !st.wounds.clutch_lost
    }

    /// The closed wound lines of `w` (a state of this search), bottom-up: (hole mask, non-dupe clears left).
    pub fn wound_lines<'w>(&'w self, w: &'w Wounds) -> impl Iterator<Item = (u32, i16)> + 'w {
        w.runs().iter().flat_map(move |r| {
            (0..r.count)
                .rev()
                .map(move |j| (self.wound_hole(r.top + j), r.left))
        })
    }

    /// Hole mask of the wound line with id `id` (see `WoundRun`).
    fn wound_hole(&self, id: u8) -> u32 {
        match (id as usize).checked_sub(MAX_WOUNDS) {
            None => self.root_wound_holes[id as usize],
            Some(k) => self.wound_holes[k.min(MAX_WOUNDS - 1)],
        }
    }

    /// Holes for the root's rising and pending lines, drawn from a search-local RNG with the messiness in effect: a
    /// new column per segment with probability `messiness_change`, per line inside a segment with `messiness_inner`,
    /// continuing from the hole of the newest garbage row on the board; later lines keep the last column. Wound lines
    /// (All-Spin only) get uniform columns. Every line is then shaped by the ruleset's hole rule. The real garbage RNG is hidden
    /// information.
    fn determinise(&mut self, obs: &Observation, seed: u64) {
        let mut rng = TetrioRng::new(seed as u32 ^ (seed >> 32) as u32);
        let (change, inner) = obs.messiness;
        let b = &obs.board;
        let newest = (64 - b.unclearable_rows().leading_zeros()) as usize;
        let mut last = (b.garbage_mask() >> newest & 1 != 0 && b.row(newest) != b.full_row())
            .then(|| (!b.row(newest) & b.full_row()).trailing_zeros() as u8);
        // (the hidden `garbageside` of No Hold reversed, a coin flip at the start)
        let mut side = match self.hole_rule {
            HoleRule::Asceticism { .. } => (rng.next_float() < 0.5) as u8,
            _ => 0,
        };
        let mut holes = [0; MAX_HOLE_LINES];
        let mut k = 0;
        let runs = std::iter::once(obs.entering).chain(obs.incoming.iter().map(|i| i.amount));
        for amount in runs {
            for j in 0..amount {
                if k == MAX_HOLE_LINES {
                    break;
                }
                let p = if j == 0 { change } else { inner };
                if last.is_none() || rng.next_float() < p {
                    last = Some(self.pick_column(&mut rng, last));
                }
                holes[k] = self.shape(&mut rng, &mut side, b, last.unwrap_or(0));
                k += 1;
            }
        }
        for h in &mut holes[k..] {
            *h = self.shape(&mut rng, &mut side, b, last.unwrap_or(0));
        }
        self.holes = holes;
        let size = self.rules.garbage.hole_size;
        let column_width = (self.rules.board_width - (size - 1)) as f64;
        if !self.allspin {
            return;
        }
        let mut wound_holes = [0; MAX_WOUNDS];
        for h in &mut wound_holes {
            let column = (rng.next_float() * column_width) as u8;
            *h = self.shape(&mut rng, &mut side, b, column);
        }
        self.wound_holes = wound_holes;
    }

    /// The holes of a line with hole column `column` as it is pushed: `hole_size` columns, reshaped by the hole rule.
    // src: TETR.IO client PushLine (as GarbageQueue::shape_holes)
    fn shape(&self, rng: &mut TetrioRng, side: &mut u8, b: &Board, column: u8) -> u32 {
        let size = self.rules.garbage.hole_size;
        let width = self.rules.board_width;
        let column_width = width - (size - 1);
        let mut holes = b.hole_mask(column, size);
        match self.hole_rule {
            HoleRule::Plain => {}
            HoleRule::DoubleHole => {
                if rng.next_float() < 0.5 {
                    let n = (rng.next_float() * (column_width - 1) as f64) as u8;
                    holes |= 1 << if n >= column { n + 1 } else { n };
                }
            }
            HoleRule::Damnation => {
                let n = if rng.next_float() < 0.5 { 7 } else { 6 };
                let mut columns: [u8; MAX_WIDTH] = std::array::from_fn(|x| x as u8);
                let columns = &mut columns[..width as usize];
                rng.shuffle(columns);
                holes = columns.iter().rev().take(n).fold(0, |m, &c| m | 1 << c);
            }
            HoleRule::Asceticism { side_change } => {
                if rng.next_float() < side_change {
                    *side ^= 1;
                }
                let second = if column == 0 {
                    1
                } else if column == column_width - 1 {
                    column - 1
                } else if *side == 1 {
                    column + 1
                } else {
                    column - 1
                };
                holes |= 1 << second;
            }
        }
        holes
    }

    // src: TETR.IO client attack manager a() (uniform branch, own RNG), as GarbageQueue::reroll
    fn pick_column(&self, rng: &mut TetrioRng, last: Option<u8>) -> u8 {
        let g = &self.rules.garbage;
        let width = self.rules.board_width as i32;
        let w = (width - (g.hole_size as i32 - 1)).max(1);
        let cb = if g.messiness_center {
            (width as f64 / 5.0).round() as i32
        } else {
            0
        };
        let span = (w - 2 * cb).max(1);
        let col = match last {
            Some(l) if g.messiness_nosame && span > 1 => {
                let c = cb + (rng.next_float() * (span - 1) as f64) as i32;
                if c >= l as i32 {
                    c + 1
                } else {
                    c
                }
            }
            _ => cb + (rng.next_float() * span as f64) as i32,
        };
        col as u8
    }

    /// Garbage lines that make the next spawn on `board` collide. `next`: the pieces that may spawn after the next
    /// lock, one of which the player picks (the largest count over them); empty = unknown, any piece may come (the
    /// smallest count over `unknown_pieces`). A piece needs the fewest lines that push a column top into one of its spawn
    /// cells; under delayed entry one more when the last of them would enter with the spawn (it only pushes the
    /// piece up). Clutch never helps: garbage enters only on locks that clear nothing.
    // src: TETR.IO client Next, ConsiderBlockout, PushLine, PushUpFallingIfNeeded
    pub fn need(&self, board: &Board, next: &[Piece]) -> u32 {
        let top = stack_top(board);
        let rows = board.rows();
        // A column outside the board is a wall: a spawn cell there collides on any board (the engine's `occupied`),
        // so that piece needs no lines (the I5 on boards narrower than five columns).
        let height = |x: i32| {
            if !(0..board.width() as i32).contains(&x) {
                return i32::MAX;
            }
            (0..top)
                .rev()
                .find(|&y| rows[y] >> x & 1 != 0)
                .map_or(0, |y| y as i32 + 1)
        };
        let piece = |p: Piece| {
            let s = self.spawns[p as usize];
            cells(self.rules.kickset, p, s.rot)
                .iter()
                .map(|&(dx, dy)| {
                    let (x, y) = (s.x as i32 + dx as i32, s.y as i32 + dy as i32);
                    (y + 1 - height(x)).max(0) as u32
                })
                .min()
                .unwrap_or(0)
        };
        let n = if next.is_empty() {
            self.unknown_pieces()
                .iter()
                .map(|&p| piece(p))
                .min()
                .unwrap_or(0)
        } else {
            next.iter().map(|&p| piece(p)).max().unwrap_or(0)
        };
        let g = &self.rules.garbage;
        let with_spawn = n * g.entry_are as u32 >= self.rules.are as u32;
        n + (g.entry == GarbageEntry::Delayed && n > 0 && with_spawn) as u32
    }

    /// Garbage lines that enter over `locks` consecutive locks from `st` that clear nothing (rising lines first, then
    /// the ready segments, at most the per-lock cap each; one lock every `frames_per_piece` frames).
    pub fn entering(&self, st: &State, locks: u32) -> u32 {
        if locks == 0 {
            return 0;
        }
        let mut g = st.garbage;
        let mut total = g.entering as u32;
        for i in 0..locks {
            let now = lock_frame(self.rules, st.frame + i * self.frames_per_piece);
            let mut n = 0;
            let cap = self.cap(now);
            while n < cap {
                let Some(k) = g.segs().iter().position(|s| s.ready <= now) else {
                    break;
                };
                g.seg[k].amount -= 1;
                if g.seg[k].amount == 0 {
                    g.remove(k);
                    if self.rules.garbage.queue {
                        g.promote(now + 1);
                    }
                }
                n += 1;
            }
            total += n;
        }
        total
    }

    /// Frames from sending an attack until the receiver's next lock can let it in (travel, then the caution and
    /// danger phases).
    pub fn travel(&self) -> u32 {
        let g = &self.rules.garbage;
        g.speed as u32 + 2 * g.phase as u32
    }

    /// Lines that may enter per lock now.
    pub fn entry_cap(&self) -> u32 {
        self.root_cap
    }

    /// Pending lines one line of attack removes from the meter of a player who has placed `pieces` pieces: 0 when
    /// attacks never cancel (blocking "none"), the cancel multiplier otherwise, one more in the opener phase (its
    /// free cancel; assumes its `pending >= sent` condition holds).
    // src: TETR.IO client FightLines (NOTES.md §2.3)
    pub fn cancel_factor(&self, pieces: u32) -> u32 {
        let g = &self.rules.garbage;
        if g.blocking == GarbageBlocking::None {
            0
        } else {
            g.cancel_multiplier.round().max(1.0) as u32 + (pieces < g.opener_phase as u32) as u32
        }
    }

    /// Garbage multiplier at read frame `frame` (exact at the root, ramped from there).
    fn multiplier(&self, frame: u32) -> f64 {
        let r = &self.rules.garbage.multiplier;
        if r.increase == 0.0 || frame == self.root_now {
            self.root_multiplier
        } else {
            self.root_multiplier + r.at(frame) - r.at(self.root_now)
        }
    }

    /// Lines that may enter per tank at read frame `frame`.
    // src: TETR.IO client TakeAllDamage (`floor(min(cap, cap_max))`), as Game::garbage_cap
    fn cap(&self, frame: u32) -> u32 {
        let g = &self.rules.garbage;
        if g.cap.increase == 0.0 || frame == self.root_now {
            self.root_cap
        } else {
            g.cap.at(frame).min(g.cap_max).floor().max(0.0) as u32
        }
    }

    /// "down" ⇒ floor; "rng" ⇒ nearest. The engine rounds up with probability equal to the fraction, drawn from the
    /// hidden garbage RNG; nearest is its more likely outcome.
    fn round(&self, x: f64) -> i32 {
        match self.rules.garbage.rounding {
            Rounding::Down => x.floor() as i32,
            Rounding::Rng => (x + 0.5).floor() as i32,
        }
    }

    /// Locks `p` on `st` and returns the state at the next lock and what happened. `held`: the move used hold and put
    /// this piece (the current one) into the hold slot; `p` is then the old hold piece, or the next piece when the
    /// slot was empty. `p` must be a legal grounded placement (e.g. from `movegen::generate`).
    // src: TETR.IO client Lock → ClearLines → AnnounceLines → AnnounceClear (as tb_engine::game::Game::lock), the
    // frame loop up to the next lock (ARE, deferred tank, ProcessGarbageARE, push-garbage-line)
    pub fn advance(&self, st: &State, p: Placement, held: Option<Piece>) -> (State, Outcome) {
        let mut s = st.clone();
        let o = self.lock(&mut s, p, held, true);
        (s, o)
    }

    /// The search's transition: `advance`, except that garbage the lock lets in stays on the meter unless it tops
    /// us out (the outcome then reports the top-out of `advance`). The hidden hole columns of pending lines are not
    /// guessed: the evaluation prices lines on the meter instead (`garbage_active`, `garbage_travel` and the
    /// effective height), and the lines are tested again at every later lock that clears nothing. Against two or
    /// more living opponents outside Quick Play the garbage enters as in `advance`: there it arrives faster than it
    /// can be cancelled and survival decides the placement (royale with 8 seats, NOTES.md §3.10), in a
    /// free-for-all observation without opponent views, and where attacks never cancel garbage (`debt`).
    pub fn advance_search(
        &self,
        st: &State,
        p: Placement,
        held: Option<Piece>,
    ) -> (State, Outcome) {
        let mut s = st.clone();
        let o = self.lock(&mut s, p, held, true);
        if o.tanked == 0 || !self.debt {
            return (s, o);
        }
        s.clone_from(st);
        let mut kept = self.lock(&mut s, p, held, false);
        kept.spawn_blocked = o.spawn_blocked;
        kept.smashed = o.smashed;
        (s, kept)
    }

    /// `advance` in place: `s` becomes the state at the next lock. `entry`: garbage may enter at this lock (false: it
    /// stays on the meter).
    fn lock(&self, s: &mut State, p: Placement, held: Option<Piece>, entry: bool) -> Outcome {
        let rules = self.rules;
        let g = &rules.garbage;
        let PieceState { piece, rot, x, y } = p.state;
        let cs = cells(rules.kickset, piece, rot);
        let height = s.board.height() as i32;
        let above = cs.iter().all(|&(_, dy)| y as i32 + dy as i32 >= height);
        let top = stack_top(&s.board);
        let tuck = p.spin != Spin::None || !straight_drop(&s.board, top, cs, x, y);
        let stamp = s.frame;
        let (b2b_before, combo_before) = (s.b2b, s.combo);
        let read = lock_frame(rules, stamp);

        // 1. place and clear, Quick Play wounds
        s.garbage.expire(read);
        s.board.place(cs, x, y);
        // (`clear_lines` looks for a full row in the whole array: none can be above the stack and the piece)
        let filled = top.max(
            cs.iter()
                .map(|&(_, dy)| (y + dy) as usize + 1)
                .max()
                .unwrap_or(0),
        );
        let (lines, garbage_cleared) = if s.board.rows()[..filled].contains(&s.board.full_row()) {
            s.board.clear_lines()
        } else {
            (0, 0)
        };
        let pc = lines > 0 && s.board.all_clear();
        s.pieces += 1;
        let scored = self.scored_lines(lines, p.spin);
        if self.allspin {
            self.wound_lock(s, piece, p.spin, scored);
        }

        // 2–8. counters, attack and its dispatch
        let mut counters = ComboState {
            b2b: s.b2b,
            combo: s.combo,
            blighted: s.wounds.blighted,
        };
        let clear = Clear {
            piece,
            lines: scored,
            spin: p.spin,
            pc,
            garbage_cleared,
        };
        let mut sink = Dispatch {
            sim: self,
            garbage: &mut s.garbage,
            sent_total: &mut s.sent,
            pieces: s.pieces,
            multiplier: self.multiplier(read),
            now: stamp,
            read,
            sent: EventList::default(),
            cancelled: 0,
        };
        let atk = attack::resolve(
            rules,
            &mut counters,
            &mut s.garbage_bonus,
            &clear,
            sink.multiplier,
            self.enemies,
            &mut sink,
        );
        let (sent, cancelled) = (sink.sent, sink.cancelled);
        s.wounds.blighted = counters.blighted;
        if atk.blocks_entry {
            s.garbage.entry_at = s.garbage.entry_at.max(stamp + g.are_bump as u32);
        }

        // 9. tank now or at the spawn; the frames up to the next lock
        let mut spawn_delay = if lines > 0 {
            rules.line_clear_are
        } else {
            rules.are
        } as u32;
        let tank = g.enabled && !atk.blocks_entry && entry;
        let deferred = tank && spawn_delay > 0 && g.entry == GarbageEntry::Instant;
        let entered_before = s.garbage.entered;
        let mut smashed = false;
        let mut tanked = 0;
        if tank && !deferred {
            tanked = self.tank(s, read, stamp, stamp, |seg| seg.ready <= read, &mut smashed);
        }
        if g.entry == GarbageEntry::Delayed {
            spawn_delay = spawn_delay.max(tanked as u32 * g.entry_are as u32);
        }
        if self.damnation {
            self.refill(s);
        }
        // expired wounds open at the end of the frame (an instant push opened them already)
        if self.allspin {
            self.open_wounds(&mut s.board, &mut s.wounds);
        }
        if deferred {
            // The "are" timer at `at` fires after the older phase timers of that frame: a segment whose last step
            // was scheduled by the lock's frame or earlier is not ready yet.
            let at = stamp + spawn_delay;
            let ready = |seg: &Segment| {
                seg.ready < at
                    || (seg.ready == at
                        && seg.delay > 0
                        && seg.ready != seg.hit
                        && seg.ready - seg.delay as u32 > read)
            };
            tanked = self.tank(s, at - 1, at, stamp, ready, &mut smashed);
        }
        // Delayed entry: line k is due `entry_are · k` after the lock; the last one is due with the spawn, whose
        // timer is newer and fires first, so it pushes the piece in play up like a rising line.
        let (mut delayed, mut risen) = (0, 0);
        if g.entry == GarbageEntry::Delayed && tanked > 0 {
            risen = (tanked as u32 * g.entry_are as u32 == spawn_delay) as u16;
            delayed = tanked - risen;
        }
        while delayed > 0 {
            self.push_line(s, &mut smashed);
            delayed -= 1;
        }
        let soft = !rules.allow_hard_drop as u32;
        let next = stamp + self.frames_per_piece.max(spawn_delay + soft);
        // continuous entry: one line per due frame while a piece is in play, from the spawn to the next lock
        if g.entry == GarbageEntry::Continuous && s.garbage.entering > 0 {
            let first = if spawn_delay > 0 {
                stamp + spawn_delay
            } else {
                read + 1
            };
            let mut f = s.garbage.entry_at.max(first);
            while s.garbage.entering > 0 && f <= next - soft {
                s.garbage.entering -= 1;
                risen += 1;
                s.garbage.entry_at = f + g.entry_are as u32;
                f = s.garbage.entry_at.max(f + 1);
            }
        }

        // 10. lock out, hold bookkeeping, the next spawn
        let clutch = lines > 0 && self.clutch(s);
        let lockout = rules.lockout && above && !clutch;
        let spawn_blocked = self.spawn_blocked(s, clutch, risen, &mut smashed);
        s.b2b = counters.b2b;
        s.combo = counters.combo;
        s.frame = next;
        s.queue_pos += 1;
        if let Some(cur) = held {
            if s.hold.is_none() {
                s.queue_pos += 1;
            }
            s.hold = Some(cur);
        }
        Outcome {
            piece,
            spin: p.spin,
            lines: scored,
            garbage_cleared,
            pc,
            raw: atk.chunks,
            sent,
            cancelled,
            tanked,
            entered: s.garbage.entered - entered_before,
            b2b_before,
            b2b_after: s.b2b,
            combo_before,
            combo: s.combo,
            surge: atk.surge,
            held: held.is_some(),
            tuck,
            lockout,
            smashed,
            spawn_blocked,
            spawn_delay,
        }
    }

    /// The line count a clear of `lines` lines is scored with (`LockResult::scored_lines`).
    // src: TETR.IO client AnnounceLines (`"allspin_reversed" === zenith_mods[0] && s && !c && (s = 1)`, `zenith && 5 ===
    // s && (s = 4)`; as Game::lock)
    fn scored_lines(&self, lines: u8, spin: Spin) -> u8 {
        if !self.quick_play {
            lines
        } else if self.warlock && lines > 0 && spin == Spin::None {
            1
        } else if lines == 5 {
            4
        } else {
            lines
        }
    }

    /// All-Spin: the dupe check on the scored line count (a dupe pushes closed wound lines above the perma rows, one,
    /// or twenty under All-Spin reversed, which also turns the clutch off; nothing is pushed while the top row is
    /// full), then the countdown of every wound for a clear that is not a dupe.
    // src: TETR.IO client AnnounceLines, ClearLines (as zenith::LockState::on_lock / clear_lines and Game::lock;
    // NOTES.md §2.9, §3.3)
    fn wound_lock(&self, s: &mut State, piece: Piece, spin: Spin, lines: u8) {
        let w = &mut s.wounds;
        let mut dupe = false;
        if lines > 0 || spin != Spin::None {
            let warlock = self.warlock;
            dupe = w.last_clear.is_some_and(|(l, p, sp)| {
                if warlock {
                    (sp == Spin::None && spin == Spin::None)
                        || (l == lines && sp != Spin::None && spin != Spin::None)
                } else {
                    l == lines
                        && ((sp == Spin::None && spin == Spin::None) || (sp == spin && p == piece))
                }
            });
            w.last_clear = Some((lines, piece, spin));
            if dupe {
                w.clutch_lost |= warlock;
                let n = if warlock { WARLOCK_WOUNDS } else { 1 };
                let top = s.board.total_rows() - 1;
                for _ in 0..n {
                    if s.board.row(top) == s.board.full_row() {
                        break;
                    }
                    s.board.insert_unclearable_row(false);
                    w.push(5 + self.floor as i16);
                }
            }
        }
        if lines > 0 && !dupe {
            for r in &mut w.runs[..w.len as usize] {
                r.left -= 1;
            }
        }
    }

    /// Every wound whose countdown ran out opens its holes (TETR.IO `ProgressActors`).
    // src: TETR.IO client ProgressActor "wound_timer" (as game.rs open_wounds)
    fn open_wounds(&self, board: &mut Board, w: &mut Wounds) {
        while let Some((k, id)) = w.take_expired() {
            let mut rows = board.unclearable_rows() & !board.perma_rows();
            for _ in 0..k {
                rows &= rows.wrapping_sub(1);
            }
            if rows != 0 {
                board.open_unclearable_row(rows.trailing_zeros() as usize, self.wound_hole(id));
            }
        }
    }

    /// Double Hole reversed: lines enter (with the next determinised holes) until the board holds four garbage rows
    /// besides the fatigue lines; a line that meets a filled top row is not pushed (no smash).
    // src: TETR.IO client ZenithManager.AfterLineClear (as Game::lock)
    // (out of line: inlined into `advance`, it cost every other rule set 5-9 % of `advance` throughput)
    #[inline(never)]
    fn refill(&self, s: &mut State) {
        let top = s.board.total_rows() - 1;
        for _ in 0..DAMNATION_ROWS.saturating_sub(s.board.garbage_rows_no_perma()) {
            if s.board.row(top) == s.board.full_row() {
                continue;
            }
            let k = s.garbage.entered;
            s.garbage.entered = k.saturating_add(1);
            s.board
                .insert_garbage_row(self.holes[(k as usize).min(MAX_HOLE_LINES - 1)]);
            self.open_wounds(&mut s.board, &mut s.wounds);
        }
    }

    /// One line enters the board above the unclearable rows with the next determinised hole; nothing when the top
    /// row of the matrix is filled (garbage smash).
    // src: TETR.IO client AreWeToppedYet, PushLine (as game.rs Field::push_line)
    fn push_line(&self, s: &mut State, smashed: &mut bool) {
        let top = s.board.total_rows() - 1;
        let k = s.garbage.entered;
        s.garbage.entered = k.saturating_add(1);
        if s.board.row(top) == s.board.full_row() {
            *smashed = true;
            return;
        }
        s.board
            .insert_garbage_row(self.holes[(k as usize).min(MAX_HOLE_LINES - 1)]);
        self.open_wounds(&mut s.board, &mut s.wounds);
    }

    /// TETR.IO `TakeAllDamage` at frame `frame` with the cap at read frame `now`: up to the cap of lines from the
    /// `ready` segments, in queue order. Instant entry pushes them at once; continuous entry queues them (`entry_at`
    /// from `stamp + entry_are`); delayed entry counts them (the caller pushes them before the spawn). Returns the
    /// count.
    // src: TETR.IO client TakeAllDamage (NOTES.md §2.4), as GarbageQueue::tank
    fn tank(
        &self,
        s: &mut State,
        now: u32,
        frame: u32,
        stamp: u32,
        ready: impl Fn(&Segment) -> bool,
        smashed: &mut bool,
    ) -> u16 {
        let g = &self.rules.garbage;
        let cap = self.cap(now);
        // segments that are not ready wait behind the ready ones, in their order
        let mut r = 0;
        for k in 0..s.garbage.len as usize {
            if ready(&s.garbage.seg[k]) {
                s.garbage.seg[r..=k].rotate_right(1);
                r += 1;
            }
        }
        let (mut tanked, mut emptied) = (0u16, false);
        while (tanked as u32) < cap && r > 0 {
            s.garbage.seg[0].amount -= 1;
            if s.garbage.seg[0].amount == 0 {
                s.garbage.remove(0);
                r -= 1;
                emptied = true;
            }
            s.garbage.consumed = s.garbage.consumed.saturating_add(1);
            tanked = tanked.saturating_add(1);
            match g.entry {
                GarbageEntry::Instant => self.push_line(s, smashed),
                GarbageEntry::Continuous => {
                    s.garbage.entering = s.garbage.entering.saturating_add(1);
                    s.garbage.entry_at = s.garbage.entry_at.max(stamp + g.entry_are as u32);
                }
                GarbageEntry::Delayed => {}
            }
        }
        if emptied && g.queue {
            s.garbage.promote(frame);
        }
        tanked
    }

    /// Pieces whose spawn collides after this lock (clutch raises the piece when the lock cleared lines); with
    /// `risen` lines entering after the spawn (rising continuous lines, the last delayed line), a piece pushed up
    /// that still collides tops out too. Collision is the falling piece's (`movement::collides`, as in `Game`): the
    /// topmost matrix row counts as occupied, so a raise or push-up into it is a top-out. Applies the risen lines to
    /// `s.board`.
    // src: TETR.IO client Next, ConsiderBlockout, ProcessGarbageARE, PushUpFallingIfNeeded, IsOccupied (as Game)
    fn spawn_blocked(&self, s: &mut State, clutch: bool, risen: u16, smashed: &mut bool) -> u8 {
        let before = (stack_top(&s.board) > self.spawn_floor.saturating_sub(risen as usize))
            .then(|| s.board.clone());
        for _ in 0..risen {
            self.push_line(s, smashed);
        }
        let Some(board) = before else {
            return 0;
        };
        let first = s.garbage.entered - risen;
        let mut mask = 0;
        for (i, &spawn) in self.spawns[..self.n_spawns].iter().enumerate() {
            let mut p = spawn;
            let mut ok = !collides(&board, self.rules, p);
            while !ok && clutch && (p.y as usize) < board.total_rows() {
                p.y += 1;
                ok = !collides(&board, self.rules, p);
            }
            if ok && risen > 0 {
                let mut b = board.clone();
                for k in 0..risen {
                    b.insert_garbage_row(
                        self.holes[((first + k) as usize).min(MAX_HOLE_LINES - 1)],
                    );
                    if collides(&b, self.rules, p) {
                        p.y += 1;
                        ok = !collides(&b, self.rules, p);
                        if !ok {
                            break;
                        }
                    }
                }
            }
            if !ok {
                mask |= 1 << i;
            }
        }
        mask
    }
}

/// The frame a lock stamped `frame` reads the garbage meter and the ramps at: `frame` for hard drops, `frame − 1`
/// otherwise (the engine runs key presses before the frame's events and gravity locks after them).
// src: TETR.IO client frame loop (as Game::lock)
pub fn lock_frame(rules: &RuleConfig, frame: u32) -> u32 {
    if rules.allow_hard_drop {
        frame
    } else {
        frame.saturating_sub(1)
    }
}

/// `Board::stack_height`, skipping empty rows 8 at a time from the top of the field (not of the whole array).
pub(crate) fn stack_top(board: &Board) -> usize {
    let rows = board.rows();
    let mut y = board.total_rows();
    while y >= 8 && rows[y - 8..y].iter().fold(0, |a, &r| a | r) == 0 {
        y -= 8;
    }
    while y > 0 && rows[y - 1] == 0 {
        y -= 1;
    }
    y
}

/// The piece at `(x, y)` can be reached by dropping it straight down from above (nothing above any of its cells).
/// `top` = the stack height of `board`.
fn straight_drop(board: &Board, top: usize, cs: &[(i8, i8)], x: i8, y: i8) -> bool {
    cs.iter().all(|&(dx, dy)| {
        let col = (x + dx) as usize;
        ((y + dy) as usize + 1..top).all(|r| board.row(r) >> col & 1 == 0)
    })
}
