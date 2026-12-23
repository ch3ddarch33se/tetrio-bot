//! Authoritative single-player state: board, queue, hold, counters, garbage, the lock procedure and the frame
//! events (garbage travel and phases, ARE, continuous / delayed garbage entry, stock revive).
// src: TETR.IO client (tetrio.js 2026-12) ClearLines, AnnounceLines, AnnounceClear, Next, ConsiderBlockout,
// _InternalLockout, LoseStockOrGameOver, ReviveFromStockLoss, ProcessGarbageARE, hold (NOTES.md §2.3, §2.4, §2.6);
// triangle.js v4.2.8 engine/index.ts where the two agree

use std::sync::Arc;

use crate::attack::{self, AttackSink, Chunk, ChunkList, Clear, ComboState, EventList};
use crate::bag::PieceQueue;
use crate::board::{Board, MAX_ROWS, MAX_WIDTH};
use crate::config::{
    BagType, GarbageBlocking, GarbageEntry, Mode, Objective, RampTracker, RuleConfig, ZenGravity,
    ZenithMod,
};
use crate::garbage::{
    Fight, FightList, GarbageField, GarbageParams, GarbageQueue, TankedLine, Timer,
};
use crate::movement::{
    collides, detect_spin, drop_to_floor, try_down, try_rotate, RotDir, Rotated,
};
use crate::piece::{cells, spawn_state, Piece, PieceState, Spin};
use crate::scoring;
use crate::zenith;
use crate::zobrist;

/// `cell_kind` value of a garbage cell.
pub const GARBAGE_KIND: u8 = 8;

/// Frames between losing a life and the revive.
// src: TETR.IO client LoseStockOrGameOver (`WaitFrames(90, "revive-from-stock-loss")`, NOTES.md §2.6)
pub const REVIVE_DELAY: u32 = 90;

type Kinds = [[u8; MAX_WIDTH]; MAX_ROWS];

/// Inserts a garbage-coloured row (`bits` filled) into `kinds` at `at`; rows from `at` up move up one.
fn insert_kinds_row(kinds: &mut Kinds, total: usize, width: usize, at: usize, bits: u32) {
    kinds.copy_within(at..total - 1, at + 1);
    for (x, k) in kinds[at][..width].iter_mut().enumerate() {
        *k = if bits >> x & 1 != 0 { GARBAGE_KIND } else { 0 };
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LockResult {
    pub piece: Piece,
    pub lines: u8,
    /// The line count the clear is scored with (attack, B2B, combo, awards, the `clears` stat): `lines`, except under
    /// All-Spin reversed, where a clear without a spin counts as a single, and in Quick Play, where a five-line clear
    /// (the I5) counts as four.
    // src: TETR.IO client AnnounceLines (`stats.lines += s` first, then `"allspin_reversed" === zenith_mods[0] && s
    // && !c && (s = 1)`, `t.setoptions.zenith && 5 === s && (s = 4)`)
    pub scored_lines: u8,
    pub spin: Spin,
    pub pc: bool,
    pub garbage_cleared: u8,
    /// Counters after this lock.
    pub b2b: i16,
    pub combo: i16,
    /// Outgoing chunks before cancelling, in dispatch order (surge parts, main attack, all clear).
    pub raw_attack: ChunkList,
    /// Lines actually sent, one entry per chunk that sent at least one line.
    pub sent: EventList,
    pub surge: u16,
    /// Pending lines removed by this lock's cancels (queue segments and continuous-entry lines).
    pub cancelled: u16,
    /// Per dispatched chunk, in order: lines cancelled and lines sent (empty without garbage).
    pub fights: FightList,
    /// Garbage lines tanked by this lock, in order. Instant entry: already on the board. Continuous entry: in
    /// `garbage().entering()`; delayed entry: in `garbage().delayed()`. Empty when the tank is deferred to the
    /// next spawn (instant entry with a non-zero ARE): those lines enter when `advance_to` reaches the spawn.
    pub tanked: Vec<TankedLine>,
    /// Frames until the next piece spawns: 0 = it spawned during this lock; otherwise `current()` is None until
    /// `advance_to` reaches `frame + spawn_delay` (ARE, delayed-entry piece delay, or `REVIVE_DELAY` after a
    /// lost life).
    pub spawn_delay: u32,
    /// This lock topped out: the game is over (`is_dead`) or a life was lost (`spawn_frame` = the revive).
    pub topout: bool,
    /// The next piece only fit after being raised (clutch).
    pub clutched: bool,
}

/// How a game ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The objective was reached (40 lines, the time limit) at `frame`.
    Cleared {
        frame: u32,
    },
    ToppedOut,
}

/// What the player has buffered for the next spawn: TETR.IO's initial rotation / hold (IRS / IHS) and a soft drop
/// that makes the new piece 20G. The realtime stepper sets it before every call that may spawn a piece; the spawn
/// (TETR.IO `Next`) consumes `rotation` and `hold`. Default: nothing (bots).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Initial {
    /// Quarter turns clockwise (0 none, 1 cw, 2 180, 3 ccw).
    pub rotation: u8,
    /// The IHS flag (TETR.IO `ACTION_IHS`): set by a hold tap while there is no piece (tap mode) or by `hold_held`
    /// at a spawn, consumed by the spawn's initial hold, and toggled (not cleared) by a block out at the first check
    /// and by the revive: a lost life with the flag clear makes the revived piece hold. Read it back with
    /// `Game::initial` to keep it.
    pub hold: bool,
    /// The hold key is down in "hold" IHS mode: every spawn that is not itself a hold sets `hold`.
    pub hold_held: bool,
    /// The held soft drop is 20G (TETR.IO `Is20G` with `inputSoftdrop`): the new piece drops to the floor at spawn.
    pub twenty_g: bool,
}

/// How the current piece entered (TETR.IO `Next`) and how frame events moved it since, for a stepper that tracks
/// the piece's fractional position. In spawn order: raised by the clutch, the initial rotation, raised by the
/// clutch (a spawn after ARE checks for a block out only after the initial rotation), dropped by 20G, pushed up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Counts spawns (initial and normal holds included): a new value means a new current piece.
    pub serial: u32,
    /// The initial rotation the piece made, with the spin it scored.
    pub rotation: Option<(Rotated, Spin)>,
    /// Rows the clutch raised it (before or after `rotation`: the rotation's source row tells which).
    pub clutch: u8,
    /// Rows it fell at spawn under 20G.
    pub drop: u8,
    /// Rows frame events pushed it up since (PushUpFallingIfNeeded).
    pub pushed: u32,
}

/// The board seen by the garbage queue: instant-entry lines go straight in.
struct Field<'a> {
    board: &'a mut Board,
    kinds: &'a mut Kinds,
    /// Quick Play: every pushed line opens the expired wounds.
    zenith: Option<&'a mut zenith::LockState>,
    /// A line arrived while the top row of the full matrix was filled.
    smashed: bool,
}

impl GarbageField for Field<'_> {
    fn board(&self) -> &Board {
        self.board
    }

    // src: TETR.IO client AreWeToppedYet (garbage smash: top row of the full matrix completely filled, NOTES.md §2.6)
    // and PushLine (nothing is pushed then; the line goes above the unclearable rows; a pushed line ends with
    // `am.ProgressActors()`)
    fn push_line(&mut self, line: TankedLine) {
        let full = (1u32 << self.board.width()) - 1;
        let total = self.board.total_rows();
        if self.board.row(total - 1) == full {
            self.smashed = true;
            return;
        }
        let holes = line.holes;
        let at = self.board.insert_garbage_row(holes);
        insert_kinds_row(self.kinds, total, self.board.width(), at, full & !holes);
        if let Some(z) = self.zenith.as_deref_mut() {
            open_wounds(self.board, self.kinds, z);
        }
    }
}

/// TETR.IO `ProgressActors` for the wound timers: every wound whose countdown ran out opens its holes and becomes an
/// ordinary garbage row.
// src: TETR.IO client ProgressActor "wound_timer" (`"clears"`: `amt <= 0` ⇒ the row flips, `"gb" → null, else →
// "gb"`; NOTES.md §2.9)
fn open_wounds(board: &mut Board, kinds: &mut Kinds, z: &mut zenith::LockState) {
    while let Some((k, holes)) = z.take_expired_wound() {
        let mut wounds = board.unclearable_rows() & !board.perma_rows();
        for _ in 0..k {
            wounds &= wounds - 1;
        }
        if wounds == 0 {
            continue;
        }
        let y = wounds.trailing_zeros() as usize;
        board.open_unclearable_row(y, holes);
        for (x, kind) in kinds[y][..board.width()].iter_mut().enumerate() {
            if holes >> x & 1 != 0 {
                *kind = 0;
            }
        }
    }
}

/// Sends a lock's chunks through the blocking mode's path as `attack::resolve` dispatches them.
// src: TETR.IO client end of AnnounceLines / AnnounceClear (`"none" === garbageblocking ? Offence : FightLines`)
struct Dispatch<'a> {
    garbage: &'a mut GarbageQueue,
    board: &'a Board,
    enabled: bool,
    fights: bool,
    pieces: u32,
    multiplier: f64,
    frame: u32,
    attack: u32,
    sent: EventList,
    cancelled: u16,
    /// Every chunk's outcome, in dispatch order.
    log: FightList,
}

impl AttackSink for Dispatch<'_> {
    fn round(&mut self, x: f64) -> u16 {
        self.garbage.round(x).clamp(0, u16::MAX as i32) as u16
    }

    fn dispatch(&mut self, chunk: Chunk, garbage_bonus: f64) {
        // FightLines and Offence both return at once without `hasgarbage`. FightLines counts the attack stat;
        // under "none" AnnounceLines counts it, garbage enabled or not.
        if self.fights && !self.enabled {
            return;
        }
        self.attack += chunk.amount as u32;
        if !self.enabled {
            return;
        }
        let f = if self.fights {
            self.garbage.fight(
                chunk.amount,
                self.pieces,
                garbage_bonus,
                self.multiplier,
                self.frame,
                self.board,
            )
        } else {
            Fight {
                sent: self.garbage.offence(chunk.amount),
                cancelled: 0,
            }
        };
        self.cancelled += f.cancelled;
        self.log.push(f);
        if f.sent > 0 {
            self.sent.push(f.sent);
        }
    }
}

#[derive(Clone, Debug)]
pub struct Game {
    rules: Arc<RuleConfig>,
    board: Board,
    /// Per-cell `cell_kind` values, kept in step with `board`.
    kinds: Kinds,
    queue: PieceQueue,
    /// Pieces taken from the queue so far (stream index of `queue()[0]`).
    dealt: u32,
    current: Option<PieceState>,
    hold: Option<Piece>,
    hold_locked: bool,
    combo: ComboState,
    /// Stored defensive target bonus (TETR.IO `garbagebonus`), already multiplied once.
    garbage_bonus: f64,
    garbage: GarbageQueue,
    targeted_by: u8,
    last_was_clear: bool,
    /// The tank of the last lock waits for the next spawn (TETR.IO `nextwilltank`).
    tank_at_spawn: bool,
    initial: Initial,
    entry: Entry,
    /// Frame the next piece spawns while there is no current piece (ARE or revive).
    spawn_at: Option<u32>,
    /// A life was lost; waiting for the revive (TETR.IO `paused`).
    paused: bool,
    dead: bool,
    stock: u8,
    pieces: u32,
    lines: u32,
    attack_total: u32,
    sent_total: u32,
    /// Garbage rows cleared (TETR.IO `stats.garbage.cleared`).
    garbage_cleared: u32,
    /// Garbage lines taken from the queue (instant, continuous and delayed entry alike).
    tanked: u32,
    score: u64,
    /// `stats.level` (1 without `levels`), with the lines toward the next level and the lines it needs.
    level: u32,
    level_lines: u32,
    level_lines_needed: u32,
    zen_level: u32,
    zen_progress: f64,
    /// The objective was reached at this frame: the game is over (not dead).
    finished: Option<u32>,
    frame: u32,
    gravity: RampTracker,
    multiplier: RampTracker,
    cap: RampTracker,
    /// Quick Play gravity grace (TETR.IO `glock`): frames of reduced gravity left.
    glock: f64,
    /// Lock delay set by the mode (Quick Play Gravity mod, Zen gravity), replacing `rules.lock_delay`.
    lock_delay: Option<f64>,
    /// `rules.infinite_movement`, or what the Zen gravity mode set.
    infinite_movement: bool,
    /// Quick Play: the zenith data the lock itself updates (cancelling sickness, All-Spin wounds).
    zenith: Option<zenith::LockState>,
    /// `rules.clutch`, until an All-Spin reversed dupe turns it off for good.
    clutch: bool,
}

impl Game {
    pub fn new(rules: Arc<RuleConfig>, seed: u32) -> Self {
        debug_assert!(rules.validate().is_ok(), "{:?}", rules.validate());
        let mut g = Game {
            board: Board::new(rules.board_width, rules.board_height),
            kinds: [[0; MAX_WIDTH]; MAX_ROWS],
            // src: the piece queue and the garbage queue use separate RNGs with the same seed; TETR.IO client game
            // init (`this.options.map && this.self.bm.LoadMap(this.options.map)`: a non-empty map populates the bag)
            queue: PieceQueue::new(rules.bag, seed, rules.no_szo, !rules.map.is_empty()),
            dealt: 0,
            current: None,
            hold: None,
            hold_locked: false,
            combo: ComboState::default(),
            garbage_bonus: 0.0,
            garbage: GarbageQueue::new(&rules, seed),
            targeted_by: 0,
            last_was_clear: false,
            tank_at_spawn: false,
            initial: Initial::default(),
            entry: Entry::default(),
            spawn_at: None,
            paused: false,
            dead: false,
            stock: rules.stock,
            pieces: 0,
            lines: 0,
            attack_total: 0,
            sent_total: 0,
            garbage_cleared: 0,
            tanked: 0,
            score: 0,
            level: 1,
            level_lines: 0,
            level_lines_needed: 0,
            zen_level: 1,
            zen_progress: 0.0,
            finished: None,
            frame: 0,
            gravity: RampTracker::new(&rules.gravity),
            multiplier: RampTracker::new(&rules.garbage.multiplier),
            cap: RampTracker::new(&rules.garbage.cap),
            glock: 0.0,
            lock_delay: None,
            infinite_movement: rules.infinite_movement,
            zenith: (rules.mode == Mode::QuickPlay).then(|| zenith::LockState::new(&rules)),
            clutch: rules.clutch,
            rules,
        };
        // src: TETR.IO client game init (`levels ? LevelLines(0, true, startinglevel) : level = startinglevel`),
        // UpdateFromZenConfig → UpdateZenGravity (zenlevel 1, zenprogress 0 for a fresh session)
        if let Some(l) = g.rules.levels {
            g.level = l.starting;
            g.level_lines_needed = scoring::level_lines_needed(&l, l.starting);
            g.gravity.value = scoring::level_gravity(&l, l.starting);
        }
        g.update_zen_gravity();
        // src: TETR.IO client game init (`SetupBoard()`, then `options.map && bm.LoadMap(options.map)`), see
        // `RuleConfig::map_rows`
        for (y, kinds) in g
            .rules
            .map_rows()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            let cells = (0..g.board.width()).fold(0u32, |r, x| r | ((kinds[x] != 0) as u32) << x);
            g.board.set_row(y, cells, kinds.contains(&GARBAGE_KIND));
            g.kinds[y] = kinds;
        }
        // src: TETR.IO client game init (`"invisible_reversed" === zenith_mods[0]` ⇒ three "spawn" lines, see
        // `GarbageQueue::add_spawn_lines`), before StartGame deals the first piece
        if g.rules.has_mod(ZenithMod::InvisibleReversed) {
            g.garbage.add_spawn_lines(3);
        }
        // src: TETR.IO client game init (`"allspin_reversed" === zenith_mods[0]` ⇒ the same with `t < 10`)
        if g.rules.has_mod(ZenithMod::AllSpinReversed) {
            g.garbage.add_spawn_lines(10);
        }
        // src: TETR.IO client game init (`"volatile_reversed" === zenith_mods[0]` ⇒ `garbageahead`, see
        // `GarbageQueue::draw_columns_ahead`)
        if g.rules.has_mod(ZenithMod::VolatileReversed) {
            g.garbage.draw_columns_ahead();
        }
        // src: TETR.IO client game init (`"nohold_reversed" === zenith_mods[0]` ⇒ `garbageside`, see
        // `GarbageQueue::draw_hole_side`)
        if g.rules.has_mod(ZenithMod::NoHoldReversed) {
            g.garbage.draw_hole_side();
        }
        g.next_piece(None, 0, false, false);
        g
    }

    pub fn rules(&self) -> &RuleConfig {
        &self.rules
    }

    pub fn board(&self) -> &Board {
        &self.board
    }

    /// Replaces the board (puzzles and tests); every filled cell renders as garbage (kind 8). The current
    /// piece is left as it is.
    pub fn set_board(&mut self, board: Board) {
        assert!(
            board.width() == self.board.width() && board.height() == self.board.height(),
            "set_board: dimensions differ from the rules"
        );
        for (y, row) in self.kinds.iter_mut().enumerate().take(board.total_rows()) {
            for (x, k) in row.iter_mut().enumerate().take(board.width()) {
                *k = if board.occupied(x as i32, y as i32) {
                    GARBAGE_KIND
                } else {
                    0
                };
            }
        }
        self.board = board;
    }

    /// The active piece; None during ARE, while a lost life is pending (see `spawn_frame`) and when dead.
    pub fn current(&self) -> Option<PieceState> {
        self.current
    }

    /// Moves the current piece to `s` (the same piece, at a legal position): a realtime stepper keeps the game's
    /// current piece where the player moved it, so frame events (PushUpFallingIfNeeded) act on the real piece.
    pub fn move_current(&mut self, s: PieceState) {
        debug_assert!(
            self.current.is_some_and(|c| c.piece == s.piece)
                && !collides(&self.board, &self.rules, s),
            "move_current({s:?}) with current {:?}",
            self.current
        );
        self.current = Some(s);
    }

    /// Sets what the player has buffered for the next spawn (see `Initial`).
    pub fn set_initial(&mut self, initial: Initial) {
        self.initial = initial;
    }

    /// What is buffered for the next spawn now (the IHS flag survives a lost life, see `Initial::hold`).
    pub fn initial(&self) -> Initial {
        self.initial
    }

    /// How the current piece (or the last one, while there is none) entered.
    pub fn entry(&self) -> Entry {
        self.entry
    }

    /// A life was lost and the revive is pending (`spawn_frame`): no piece, and no player input is accepted.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Frame the next piece spawns while there is no current piece (ARE, delayed entry, revive).
    pub fn spawn_frame(&self) -> Option<u32> {
        self.spawn_at
            .filter(|_| self.current.is_none() && !self.dead)
    }

    pub fn hold_piece(&self) -> Option<Piece> {
        self.hold
    }

    pub fn can_hold(&self) -> bool {
        self.current.is_some() && self.rules.hold && !self.hold_locked
    }

    /// Swaps the current piece with the hold slot (or the next piece if the slot is empty); the incoming
    /// piece spawns fresh (a block out there loses a life at `frame()`). Once per piece unless `infinite_hold`.
    // src: TETR.IO client hold (`Next(hold)`, then `hold = old`, `holdlocked = !infinite_hold`)
    pub fn hold(&mut self) -> bool {
        if !self.can_hold() {
            return false;
        }
        let cur = self
            .current
            .expect("can_hold implies a current piece")
            .piece;
        let from_hold = self.hold.replace(cur);
        self.next_piece(from_hold, self.frame, false, true);
        self.hold_locked = !self.rules.infinite_hold;
        true
    }

    /// Upcoming pieces, next first: the generated queue (at least 14; 6 for the zenith bag), hidden pieces included.
    /// What the player sees is `preview()`.
    pub fn queue(&self) -> &[Piece] {
        self.queue.pieces()
    }

    /// The visible next pieces: the first `next_count` of `queue()`.
    // src: TETR.IO client option `nextcount` (OptionsList `{default: 5, integer, min: 1, max: 6}`: the number of
    // next pieces shown)
    pub fn preview(&self) -> &[Piece] {
        let q = self.queue();
        &q[..(self.rules.next_count as usize).min(q.len())]
    }

    /// Pieces taken from the queue so far (the stream index of `queue()[0]`).
    pub fn dealt(&self) -> u32 {
        self.dealt
    }

    /// For 7-bag and 14-bag: per piece (indexed by `Piece as usize`), how many copies are still to come in the
    /// bag of the first hidden preview (`queue()[next_count]`), counting from that piece on. A full bag when the
    /// hidden part starts a fresh bag. None for the other bag types (their contents are not inferable). Assumes
    /// whole bags: with a starting `map` and `no_szo` the client rotates its first two generated bags together (14
    /// pieces under 7-bag, 28 under 14-bag), so while the hidden part is among them the counts can be wrong
    /// (NOTES.md §2.6, §6).
    pub fn bag_remaining(&self) -> Option<[u8; 7]> {
        let size = match self.rules.bag {
            BagType::Bag7 => 7,
            BagType::Bag14 => 14,
            _ => return None,
        };
        let k = self.rules.next_count as usize;
        let first_hidden = self.dealt as usize + k;
        let end = (first_hidden / size + 1) * size - self.dealt as usize;
        let mut counts = [0u8; 7];
        for &p in &self.queue()[k..end] {
            counts[p as usize] += 1;
        }
        Some(counts)
    }

    /// TETR.IO `Next`: `from_hold` or the next queued piece enters with the buffered initial hold / rotation
    /// (`Initial`; `by_hold` = the spawn of a hold, which a held hold key does not flag); nothing happens while a
    /// lost life is pending. The block-out check (with the clutch) runs before the initial hold / rotation and again
    /// after them, except for the spawn at the end of ARE (`after_are`), which only checks after them, so an initial
    /// hold or rotation can save it. Under 20G the piece then drops to the floor. Returns whether the piece was
    /// clutched.
    // src: TETR.IO client Next (`!t && ConsiderBlockout(i, n) ? LoseStockOrGameOver : IHS ? Hold(true, t) :
    // (irs && Rotate(irs, true), ConsiderBlockout(i, !t || n) ? LoseStockOrGameOver : Is20G() && SlamToFloor())`,
    // `t` = called by the "are" timer; first `"hold" === ihs && inputHold && !n && (flags |= ACTION_IHS)`, the
    // first block out `flags ^= ACTION_IHS, irs = 0`), Hold (`Next(hold, t, true)`, then `hold = old`, `holdlocked =
    // !infinite_hold`), Rotate (no allow180 check for the initial rotation); Is20G (`GetEffectiveGravity() >=
    // boardheight && gravitymay20g`, or the soft-drop variant: `Initial::twenty_g`; triangle.js #is20G uses `>`)
    fn next_piece(
        &mut self,
        from_hold: Option<Piece>,
        frame: u32,
        after_are: bool,
        by_hold: bool,
    ) -> bool {
        if self.paused || self.dead || self.finished.is_some() {
            return false;
        }
        if self.initial.hold_held && !by_hold {
            self.initial.hold = true;
        }
        let piece = from_hold.unwrap_or_else(|| {
            self.dealt += 1;
            if let Some(z) = &self.zenith {
                self.queue
                    .set_sickness(z.cancel_streak(), self.rules.zenith_volatile());
            }
            self.queue.pop()
        });
        self.hold_locked = false;
        self.entry = Entry {
            serial: self.entry.serial + 1,
            ..Entry::default()
        };
        let mut s = spawn_state(&self.rules, piece);
        // the block out clears the initial rotation and toggles the IHS flag
        if !after_are && !self.consider_blockout(&mut s) {
            self.initial.rotation = 0;
            self.initial.hold ^= true;
            self.lose_life(frame);
            return false;
        }
        // Hold refuses without `display_hold`; the engine then goes on with the initial rotation (NOTES.md §6).
        if std::mem::take(&mut self.initial.hold) && self.rules.hold {
            let from_hold = self.hold.replace(piece);
            let clutched = self.next_piece(from_hold, frame, after_are, true);
            self.hold_locked = !self.rules.infinite_hold;
            return clutched;
        }
        let rotation = std::mem::take(&mut self.initial.rotation) & 3;
        if rotation != 0 {
            let dir = [RotDir::Cw, RotDir::Flip, RotDir::Ccw][rotation as usize - 1];
            let r = if dir == RotDir::Flip && !self.rules.allow_180 {
                let any_180 = RuleConfig {
                    allow_180: true,
                    ..(*self.rules).clone()
                };
                try_rotate(&self.board, &any_180, s, dir)
            } else {
                try_rotate(&self.board, &self.rules, s, dir)
            };
            if let Some(r) = r {
                s = r.state;
                let spin = detect_spin(&self.board, &self.rules, s, r.fin_or_tst);
                self.entry.rotation = Some((r, spin));
            }
        }
        if !self.consider_blockout(&mut s) {
            self.lose_life(frame);
            return false;
        }
        if self.initial.twenty_g
            || (self.rules.gravity_may_20g
                && self.effective_gravity() >= self.board.height() as f64)
        {
            let floor = drop_to_floor(&self.board, &self.rules, s);
            self.entry.drop = (s.y - floor.y) as u8;
            s = floor;
        }
        self.current = Some(s);
        self.spawn_at = None;
        self.entry.clutch > 0
    }

    /// TETR.IO `ConsiderBlockout`: whether `s` fits, after raising it row by row (counted in `entry.clutch`) when
    /// it collides, the last lock cleared lines and `clutch` is on. False = block out.
    // src: TETR.IO client ConsiderBlockout (NOTES.md §2.6)
    fn consider_blockout(&mut self, s: &mut PieceState) -> bool {
        if !collides(&self.board, &self.rules, *s) {
            return true;
        }
        if !(self.last_was_clear && self.clutch) {
            return false;
        }
        // The raised piece keeps the spawn's .96 fraction (`y = B − 2.04 + oy`), so it never enters the topmost row
        // (`movement::collides`).
        // src: TETR.IO client ConsiderBlockout (`for (; e.y > 0;) { e.hy--, e.y--; IsLegalAtPos }`), Next, IsOccupied
        let mut t = *s;
        while (t.y as usize) < self.board.total_rows() {
            t.y += 1;
            if !collides(&self.board, &self.rules, t) {
                self.entry.clutch = (t.y - s.y) as u8;
                *s = t;
                return true;
            }
        }
        false
    }

    /// TETR.IO `LoseStockOrGameOver`: with stock left (or `infinite_stock`) the game pauses and revives
    /// `REVIVE_DELAY` frames later, otherwise it is over.
    // src: TETR.IO client LoseStockOrGameOver (NOTES.md §2.6)
    fn lose_life(&mut self, frame: u32) {
        if self.paused || self.dead || self.finished.is_some() {
            return;
        }
        self.current = None;
        if self.stock == 0 && !self.rules.infinite_stock {
            self.dead = true;
            self.spawn_at = None;
            return;
        }
        self.paused = true;
        self.spawn_at = Some(frame + REVIVE_DELAY);
        self.garbage.schedule(frame + REVIVE_DELAY, Timer::Revive);
    }

    /// Empties the board and the pending segments (entering and delayed lines stay), resets B2B and combo,
    /// clears hold, toggles the IHS flag, and spawns the next piece. The initial rotation is the caller's: a
    /// realtime stepper zeroes its tap buffer for the pause and hands over the held rotation keys, which `Next`
    /// reads again in "hold" IRS mode.
    // src: TETR.IO client ReviveFromStockLoss (`fm.Clean()`: `flags ^= ACTION_IHS, irs = 0`, then `fm.Next()`),
    // DestroyBoard (`impendingdamage = []`, board emptied, `am.DestroyAllActors()`: the wound timers) (NOTES.md §2.6)
    // NOTES.md §2.6)
    fn revive(&mut self, frame: u32) {
        if !self.rules.infinite_stock {
            self.stock -= 1;
        }
        self.board = Board::new(self.rules.board_width, self.rules.board_height);
        self.kinds = [[0; MAX_WIDTH]; MAX_ROWS];
        self.garbage.clear_segments();
        if let Some(z) = &mut self.zenith {
            z.destroy_board();
        }
        // src: TETR.IO client ReviveFromStockLoss (`zenlevels && (stats.lines = 0, …)`)
        if self.rules.zen.is_some() {
            self.reset_stats();
        }
        self.combo = ComboState::default();
        self.hold = None;
        self.hold_locked = false;
        self.paused = false;
        self.initial.hold ^= true;
        self.next_piece(None, frame, false, false);
    }

    /// Zen: the lines / pieces / garbage stats restart (score, zen level and progress stay).
    // src: TETR.IO client ZenLevelup / ReviveFromStockLoss (`stats.lines = 0, stats.piecesplaced = 0,
    // stats.garbage.sent = 0, stats.garbage.attack = 0, stats.garbage.cleared = 0`)
    fn reset_stats(&mut self) {
        self.lines = 0;
        self.pieces = 0;
        self.sent_total = 0;
        self.attack_total = 0;
        self.garbage_cleared = 0;
        self.garbage.reset_sent();
    }

    /// Locks the current piece at `s` with the spin detected after its last successful rotation.
    /// `frame` is the lock frame; `hard` = hard drop (bots always pass true). The game first advances to `frame`
    /// for hard drops and to `frame − 1` otherwise (TETR.IO runs key presses before the frame's events and
    /// gravity locks after them), so do not `advance_to` past that before locking; `s` must be legal on the
    /// board after that advance (garbage entering can push the current piece up). Panics if there is no current
    /// piece or `s` overlaps the board.
    // src: TETR.IO client ClearLines → AnnounceLines → AnnounceClear (NOTES.md §2.3); frame loop `esm.Pull()` (key events of
    // frame F run after all of frame F's events) → `AdvanceFrame()` → `Fall()` (a gravity lock at F runs before
    // F's timers, ProcessGarbageARE and ramps); both stamp the lock with frame F
    pub fn lock(&mut self, s: PieceState, spin: Spin, frame: u32, hard: bool) -> LockResult {
        self.advance_to(if hard { frame } else { frame.saturating_sub(1) });
        assert!(self.current.is_some(), "lock() without a current piece");
        debug_assert_eq!(
            self.current.map(|c| c.piece),
            Some(s.piece),
            "not the current piece"
        );
        // An overlapping lock would corrupt the board and its incremental hash: refused in every build.
        assert!(
            !collides(&self.board, &self.rules, s),
            "lock() at an illegal state {s:?}"
        );
        debug_assert!(
            try_down(&self.board, &self.rules, s).is_none(),
            "lock() at an airborne state {s:?}"
        );
        let rules = Arc::clone(&self.rules);
        let height = self.board.height() as i32;
        self.current = None;

        // 1. place and clear
        let cs = cells(rules.kickset, s.piece, s.rot);
        // src: TETR.IO client _InternalLockout: the lowest cell is above the visible field (NOTES.md §2.6)
        let above = cs.iter().all(|&(_, dy)| s.y as i32 + dy as i32 >= height);
        self.board.place(cs, s.x, s.y);
        // The board keeps the piece's colour: the I5 is drawn as an I.
        // src: TETR.IO client lock `t.board[m][u] = GetPieceColor(n)`, `tetrominoes_color.i5 = "i"` (the kicksets'
        // color_overrides give i5 the i's colour too)
        let kind = if s.piece == Piece::I5 {
            Piece::I
        } else {
            s.piece
        } as u8
            + 1;
        for &(dx, dy) in cs {
            self.kinds[(s.y + dy) as usize][(s.x + dx) as usize] = kind;
        }
        let full = (1u32 << self.board.width()) - 1;
        let total = self.board.total_rows();
        let unclearable = self.board.unclearable_rows();
        let mut w = 0;
        for y in 0..total {
            if self.board.row(y) != full || unclearable >> y & 1 != 0 {
                self.kinds[w] = self.kinds[y];
                w += 1;
            }
        }
        for row in &mut self.kinds[w..total] {
            *row = [0; MAX_WIDTH];
        }
        let (lines, garbage_cleared) = self.board.clear_lines();
        // src: TETR.IO client ClearLines (`RemoveLinesFromStack(n, void 0, lineclear_are > 0)` after
        // AnnounceDownstack, before AnnounceLines), see `GarbageQueue::clear_animation`
        if lines > 0 && rules.line_clear_are > 0 {
            self.garbage
                .clear_animation(lines as u32 * self.board.width() as u32);
        }
        let pc = self.board.all_clear();
        // NOTES.md §2.6 (src: TETR.IO client AnnounceDownstack)
        if garbage_cleared > 0 {
            self.garbage.touch(frame);
        }
        self.garbage_cleared += garbage_cleared as u32;
        // `piecesplaced` counts this piece before the opener-phase test
        self.pieces += 1;
        // src: TETR.IO client AnnounceLines (`stats.lines += s; levels && LevelLines(s)` with the real count, then
        // `"allspin_reversed" === zenith_mods[0]` ⇒ `s && !c && (s = 1)`, `c` = any spin, then `zenith && 5 === s &&
        // (s = 4)`: the I5's five-line clear is a quad; NOTES.md §2.9)
        let scored = if rules.has_mod(ZenithMod::AllSpinReversed) && lines > 0 && spin == Spin::None
        {
            1
        } else if rules.mode == Mode::QuickPlay && lines == 5 {
            4
        } else {
            lines
        };
        // Quick Play: sickness bookkeeping and All-Spin dupes / wounds before the attack (the wounds' columns draw
        // from the garbage RNG ahead of the attack's rounding)
        // src: TETR.IO client Lock (`stalepieces++`), AnnounceDownstack, AnnounceLines (NOTES.md §2.9; per wound
        // line `PushLine({column: floor(rngex × ColumnWidth()), position: "abovePerma", …})`, the column drawn even
        // when PushLine refuses a full matrix; `allspin_reversed && (setoptions.clutch = false)` on a dupe)
        if let Some(z) = &mut self.zenith {
            let info = zenith::LockInfo {
                state: s,
                spin,
                lines: scored,
                garbage_cleared,
                frame,
            };
            let wounds = z.on_lock(&info, &self.board, &self.kinds);
            if wounds > 0 && rules.has_mod(ZenithMod::AllSpinReversed) {
                self.clutch = false;
            }
            for _ in 0..wounds {
                let line = TankedLine {
                    column: self.garbage.random_column(),
                    hole_size: self.garbage.hole_size(),
                    id: 0,
                    holes: 0,
                };
                if self.board.row(total - 1) == full {
                    continue;
                }
                let line = self.garbage.shape_holes(line, &self.board);
                z.add_wound(line.holes);
                let at = self.board.insert_unclearable_row(false);
                insert_kinds_row(&mut self.kinds, total, self.board.width(), at, full);
                open_wounds(&mut self.board, &mut self.kinds, z);
            }
            z.clear_lines(scored);
        }
        // AnnounceLines starts with `stats.lines += s; levels && LevelLines(s)`: a clear that levels up is scored
        // with the new level
        if let Some(l) = rules.levels {
            self.level_lines += lines as u32;
            while self.level_lines >= self.level_lines_needed {
                self.level_lines -= self.level_lines_needed;
                // (saturating: `levels.starting` may be u32::MAX; the client's level is an unbounded number)
                self.level = self.level.saturating_add(1);
                self.gravity.value = scoring::level_gravity(&l, self.level);
                self.level_lines_needed = scoring::level_lines_needed(&l, self.level);
            }
        }

        // 2–8. counters, attack and its dispatch
        let clear = Clear {
            piece: s.piece,
            lines: scored,
            spin,
            pc,
            garbage_cleared,
        };
        let multiplier = self.multiplier.value;
        let before = self.combo;
        let mut sink = Dispatch {
            garbage: &mut self.garbage,
            board: &self.board,
            enabled: rules.garbage.enabled,
            fights: rules.garbage.blocking != GarbageBlocking::None,
            pieces: self.pieces,
            multiplier,
            frame,
            attack: 0,
            sent: EventList::default(),
            cancelled: 0,
            log: FightList::default(),
        };
        let atk = attack::resolve(
            &rules,
            &mut self.combo,
            &mut self.garbage_bonus,
            &clear,
            multiplier,
            self.targeted_by,
            &mut sink,
        );
        let (sent, cancelled, fights) = (sink.sent, sink.cancelled, sink.log);
        // src: TETR.IO client FightLines (`cancelstreak += p`), AnnounceClear (`cancelstreak += 3`)
        if let Some(z) = &mut self.zenith {
            z.after_attack(cancelled as u32, pc && rules.all_clear.is_some());
        }
        self.attack_total += sink.attack;
        self.sent_total += sent.total();
        self.lines += lines as u32;
        self.last_was_clear = lines > 0;

        // score: the clear × level, then the all clear × level (NOTES.md §2.3)
        // src: TETR.IO client AnnounceLines (`d *= level; score += d`), ClearLines (`allclears && AnnounceClear(AC)`)
        let points = scoring::lock_points(rules.all_clear.as_ref(), &clear, before, self.combo);
        self.add_score(points * self.level as u64);
        if pc && rules.all_clear.is_some() {
            self.add_score(scoring::ALL_CLEAR * self.level as u64);
        }

        // 7. a blocked lock delays continuous entry
        if atk.blocks_entry {
            self.garbage.bump(frame);
        }

        // 9. tank now, or when the next piece spawns. Every lock sets the flag anew (a blocked lock clears it).
        // src: TETR.IO client ClearLines (`nextwilltank = !blocked`, last statement: tank now unless ARE and
        // instant entry), "are" timer (`nextwilltank && TakeAllDamage()`); NOTES.md §2.4
        let mut spawn_delay = if lines > 0 {
            rules.line_clear_are
        } else {
            rules.are
        } as u32;
        let mut tanked = Vec::new();
        self.tank_at_spawn =
            !atk.blocks_entry && spawn_delay > 0 && rules.garbage.entry == GarbageEntry::Instant;
        if !atk.blocks_entry && !self.tank_at_spawn {
            self.tank(frame, &mut tanked);
        }
        if rules.garbage.entry == GarbageEntry::Delayed {
            spawn_delay = spawn_delay.max(tanked.len() as u32 * rules.garbage.entry_are as u32);
        }
        // Double Hole reversed: the board is refilled to four garbage rows (fatigue lines aside) after every lock,
        // with lines that are neither received nor tanked (a refused push is skipped)
        // src: TETR.IO client ClearLines (`… AnnounceOffensive(), zthm.AfterLineClear()` last), ZenithManager.
        // AfterLineClear (`e = 4 − CountGarbageLinesNoPerma(); for (t < e) PushLine({column: floor(rngex ×
        // ColumnWidth())})`)
        if rules.has_mod(ZenithMod::DoubleHoleReversed) {
            let missing = 4u32.saturating_sub(self.board.garbage_rows_no_perma());
            for _ in 0..missing {
                let line = TankedLine {
                    column: self.garbage.random_column(),
                    hole_size: self.garbage.hole_size(),
                    id: 0,
                    holes: 0,
                };
                let line = self.garbage.shape_holes(line, &self.board);
                let mut field = Field {
                    board: &mut self.board,
                    kinds: &mut self.kinds,
                    zenith: self.zenith.as_mut(),
                    smashed: false,
                };
                field.push_line(line);
            }
        }

        // 10. lock out, then the next piece. After a lock out the "are" timer is still scheduled: it runs the
        // deferred tank during the pause, and its `Next` is a no-op while paused (or spawns again after a revive
        // when the ARE outlasts REVIVE_DELAY).
        // src: TETR.IO client Lock (`_InternalLockout(n)`, then `if (s) return WaitFrames(s, "are")`, else
        // `Next()`), Next (`if (pause) return`)
        if rules.lockout && above && !(lines > 0 && self.clutch) {
            self.lose_life(frame);
        }
        // Zen: level up when the combo is at most 1 (client combo <= 2) and the progress is full, else retune the
        // gravity. The level-up is applied at once (the client's 10-second animation pause is not modelled).
        // src: TETR.IO client Lock (`zenlevels && (combo <= 2 && zenprogress >= 1 && ZenLevelup() ? return :
        // UpdateZenGravity())`), ZenLevelup (NOTES.md §2.5)
        if rules.zen.is_some() {
            if self.combo.combo <= 1 && self.zen_progress >= 1.0 {
                self.zen_level_up();
            } else {
                self.update_zen_gravity();
            }
        }
        // The objective is checked later in the frame loop (`run_frame`): the next piece spawns first.
        let mut clutched = false;
        if !self.dead {
            if spawn_delay == 0 {
                clutched = self.next_piece(None, frame, false, false);
            } else {
                if !self.paused {
                    self.spawn_at = Some(frame + spawn_delay);
                }
                self.garbage.schedule(frame + spawn_delay, Timer::Spawn);
            }
        }
        let topout = self.paused || self.dead;
        LockResult {
            piece: s.piece,
            lines,
            scored_lines: scored,
            spin,
            pc,
            garbage_cleared,
            b2b: self.combo.b2b,
            combo: self.combo.combo,
            raw_attack: atk.chunks,
            sent,
            surge: atk.surge,
            cancelled,
            fights,
            tanked,
            spawn_delay: if self.dead {
                0
            } else if self.paused {
                REVIVE_DELAY
            } else {
                spawn_delay
            },
            topout,
            clutched,
        }
    }

    /// TETR.IO `TakeAllDamage` with the current cap (nothing without `hasgarbage`); a garbage smash loses a life.
    fn tank(&mut self, frame: u32, out: &mut Vec<TankedLine>) {
        if !self.rules.garbage.enabled {
            return;
        }
        let cap = self.garbage_cap();
        let mut field = Field {
            board: &mut self.board,
            kinds: &mut self.kinds,
            zenith: self.zenith.as_mut(),
            smashed: false,
        };
        let before = out.len();
        self.garbage.tank(frame, cap, &mut field, out);
        let taken = (out.len() - before) as u32;
        self.tanked += taken;
        if field.smashed {
            self.lose_life(frame);
        }
        if let Some(z) = &mut self.zenith {
            let instant = self.rules.garbage.entry == GarbageEntry::Instant;
            z.tanked(frame, taken, if instant { taken } else { 0 });
        }
    }

    /// One continuous / delayed entry line: smash check, push, and the falling piece moves up one row if it
    /// overlaps (a second overlap tops out). Returns false if the line smashed (nothing was pushed).
    // src: TETR.IO client ProcessGarbageARE / "push-garbage-line" (AreWeToppedYet, PushLine,
    // PushUpFallingIfNeeded; NOTES.md §2.4)
    fn push_line(&mut self, line: TankedLine, frame: u32) -> bool {
        let line = self.garbage.shape_holes(line, &self.board);
        let mut field = Field {
            board: &mut self.board,
            kinds: &mut self.kinds,
            zenith: self.zenith.as_mut(),
            smashed: false,
        };
        field.push_line(line);
        if field.smashed {
            self.lose_life(frame);
            return false;
        }
        self.push_up_falling(frame);
        true
    }

    /// TETR.IO `PushUpFallingIfNeeded`: the falling piece moves up one row if it overlaps; a second overlap tops out.
    // src: TETR.IO client board manager f() (PushUpFallingIfNeeded)
    fn push_up_falling(&mut self, frame: u32) {
        if let Some(s) = self.current {
            if collides(&self.board, &self.rules, s) {
                let up = PieceState { y: s.y + 1, ..s };
                if collides(&self.board, &self.rules, up) {
                    self.lose_life(frame);
                } else {
                    self.current = Some(up);
                    self.entry.pushed += 1;
                }
            }
        }
    }

    /// Number of players currently targeting this player (`enemies` of the target bonus); default 0.
    pub fn set_targeted_by(&mut self, n: u8) {
        self.targeted_by = n;
    }

    /// Mode hook: garbage options that change while the game runs (Quick Play floors and grace).
    pub fn set_garbage_params(&mut self, p: &GarbageParams) {
        self.garbage.set_params(p);
    }

    /// Mode hook: TETR.IO `AutoRound` of a fractional amount with the garbage RNG ("rng" rounding draws).
    pub fn round_garbage(&mut self, x: f64) -> i32 {
        self.garbage.round(x)
    }

    /// Mode hook: an attack of `amount` lines (multipliers already applied) that arrives at `frame` without a
    /// confirmation (`GarbageQueue::receive_active`): queued at once, its travel of `garbage.speed` frames starts now
    /// and its caution / danger phases of `delay` frames after it. Returns the segment id (None without garbage, or
    /// when the absolute cap leaves nothing).
    pub fn receive_active(
        &mut self,
        amount: u16,
        sender: u8,
        frame: u32,
        delay: u16,
    ) -> Option<u32> {
        if !self.rules.garbage.enabled {
            return None;
        }
        self.garbage.receive_active(amount, sender, frame, delay)
    }

    /// Quick Play: opens the wound lines whose countdown ran out (TETR.IO `ProgressActors`, which the client also runs
    /// on every successful shift; a no-op in other modes).
    // src: TETR.IO client _InternalShift (`am.ProgressActors()` before the piece moves), ProgressActor "wound_timer"
    pub fn open_expired_wounds(&mut self) {
        if let Some(z) = &mut self.zenith {
            open_wounds(&mut self.board, &mut self.kinds, z);
        }
    }

    /// Mode hook: an unclearable full row of permanent garbage at the bottom (Quick Play fatigue); nothing when the
    /// top row of the matrix is filled. The falling piece is pushed up if it overlaps.
    // src: TETR.IO client ZenithManager.Update fatigue "unclearable" (`PushLine({column: [], pos: "gbd", position:
    // "bottom"})`, `PushUpFallingIfNeeded()`; NOTES.md §2.9), PushLine (`if (IsFull()) return false`, a pushed line
    // ends with `am.ProgressActors()`)
    pub fn push_unclearable_line(&mut self, frame: u32) {
        let full = (1u32 << self.board.width()) - 1;
        let total = self.board.total_rows();
        if self.board.row(total - 1) == full {
            return;
        }
        let at = self.board.insert_unclearable_row(true);
        insert_kinds_row(&mut self.kinds, total, self.board.width(), at, full);
        self.open_expired_wounds();
        self.push_up_falling(frame);
    }

    /// Quick Play's per-game zenith data (None in other modes).
    pub fn zenith(&self) -> Option<&zenith::LockState> {
        self.zenith.as_ref()
    }

    pub(crate) fn zenith_mut(&mut self) -> Option<&mut zenith::LockState> {
        self.zenith.as_mut()
    }

    /// Mode hook: sets the gravity grace (TETR.IO `glock`, frames).
    pub fn set_glock(&mut self, frames: f64) {
        self.glock = frames;
    }

    /// Gravity grace left (TETR.IO `glock`).
    pub fn glock(&self) -> f64 {
        self.glock
    }

    /// Gravity the falling piece feels: none while `glock > 180`, then `(1 − glock/180)²` of `gravity()`.
    // src: TETR.IO client GetEffectiveGravity (NOTES.md §2.9)
    pub fn effective_gravity(&self) -> f64 {
        if self.glock <= 0.0 {
            self.gravity.value
        } else if self.glock <= 180.0 {
            (1.0 - self.glock / 180.0).powi(2) * self.gravity.value
        } else {
            0.0
        }
    }

    /// The falling piece fell for `subframe` of a frame: the gravity grace runs down by as much.
    // src: TETR.IO client Fall (`glock > 0 && (glock -= e, glock < 0 && (glock = 0))`)
    pub fn lower_glock(&mut self, subframe: f64) {
        if self.glock > 0.0 {
            self.glock = (self.glock - subframe).max(0.0);
        }
    }

    /// Mode hook: adds to the current gravity (Quick Play Gravity mod floor bumps).
    pub fn add_gravity(&mut self, g: f64) {
        self.gravity.value += g;
    }

    /// Mode hook: replaces the gravity (Quick Play Gravity reversed: 20 from the first floor change).
    pub fn set_gravity(&mut self, g: f64) {
        self.gravity.value = g;
    }

    /// Mode hook: replaces the lock delay (Quick Play Gravity mod).
    pub fn set_lock_delay(&mut self, frames: f64) {
        self.lock_delay = Some(frames);
    }

    /// Infinite movement now: `rules.infinite_movement`, or the Zen gravity mode's (on for "subzero" only).
    pub fn infinite_movement(&self) -> bool {
        self.infinite_movement
    }

    /// Lock delay now (frames): the mode's override, else `rules.lock_delay` at `frame()`, at least 1.
    // The client's `locktime` is a constant option; its ramp is an engine extension whose increase may be negative,
    // clamped at the validated minimum of 1 (NOTES.md §2.1).
    pub fn lock_delay(&self) -> f64 {
        self.lock_delay
            .unwrap_or_else(|| self.rules.lock_delay.at(self.frame).max(1.0))
    }

    /// Receives an attack of `amount` lines confirmed at `frame`: its travel ends `speed` frames later (then its
    /// phases run). Returns the segment id; None when garbage is disabled or nothing was added (receive
    /// multiplier rounding to 0, absolute cap).
    pub fn receive_garbage(&mut self, amount: u16, sender: u8, frame: u32) -> Option<u32> {
        if !self.rules.garbage.enabled {
            return None;
        }
        self.garbage.receive(amount, sender, Some(frame))
    }

    /// Receives an attack that is still in flight: it can be cancelled at once but its travel only starts with
    /// `confirm_garbage`. Returns the segment id (None as for `receive_garbage`).
    // src: TETR.IO client AddPendingGarbage / IncomingAttack (triangle.js IGE "interaction" / "interaction_confirm")
    pub fn receive_unconfirmed(&mut self, amount: u16, sender: u8) -> Option<u32> {
        if !self.rules.garbage.enabled {
            return None;
        }
        self.garbage.receive(amount, sender, None)
    }

    /// Confirms an in-flight segment at `frame` (its travel ends `speed` frames later). False if it is no
    /// longer queued (fully cancelled).
    pub fn confirm_garbage(&mut self, id: u32, frame: u32) -> bool {
        self.garbage.confirm(id, frame)
    }

    pub fn garbage(&self) -> &GarbageQueue {
        &self.garbage
    }

    pub fn pending_garbage(&self) -> u32 {
        self.garbage.pending()
    }

    pub fn combo_state(&self) -> ComboState {
        self.combo
    }

    /// The clutch is on: `rules.clutch`, until an All-Spin reversed dupe turns it off for the rest of the game.
    pub fn clutch(&self) -> bool {
        self.clutch
    }

    /// The last lock cleared lines: a colliding spawn (hold included) is then raised when `clutch()` is on.
    // src: TETR.IO client ConsiderBlockout (`lastwasclear`), as consider_blockout
    pub fn last_was_clear(&self) -> bool {
        self.last_was_clear
    }

    /// Stored defensive target bonus (spent as a cancel-only budget by every fight until the next line clear).
    pub fn garbage_bonus(&self) -> f64 {
        self.garbage_bonus
    }

    /// Lives left.
    pub fn stock(&self) -> u8 {
        self.stock
    }

    /// Surge that breaking the chain now would release (before the multiplier); 0 without charging or while
    /// the chain is not above `at`.
    // src: TETR.IO client AnnounceLines (`btb > b2bcharge_at` ⇒ `btb − at + base`)
    pub fn surge_power(&self) -> u32 {
        let btb = self.combo.b2b as i32 + 1;
        self.rules.b2b_charging.map_or(0, |c| {
            if btb > c.at as i32 {
                (btb - c.at as i32 + c.base as i32) as u32
            } else {
                0
            }
        })
    }

    pub fn pieces(&self) -> u32 {
        self.pieces
    }

    pub fn lines(&self) -> u32 {
        self.lines
    }

    pub fn attack_total(&self) -> u32 {
        self.attack_total
    }

    pub fn sent_total(&self) -> u32 {
        self.sent_total
    }

    /// Frame the game has been advanced to.
    pub fn frame(&self) -> u32 {
        self.frame
    }

    /// Runs every frame up to `frame` (no-op if already there or past). Per frame, as the client: the timers
    /// due (garbage travel ends and phases, delayed-entry lines, ARE end with its deferred tank and the next
    /// piece, revive), newest first; then one continuous-entry line if due (not during ARE or a lost life);
    /// then the gravity / multiplier / cap ramps tick.
    // src: TETR.IO client frame loop (WaitFrames timers, ProcessGarbageARE) (NOTES.md §2.4)
    pub fn advance_to(&mut self, frame: u32) {
        while self.frame < frame {
            let next = self.next_event().filter(|&f| f <= frame);
            match next {
                Some(f) => {
                    self.tick_ramps(f - 1);
                    self.run_frame(f);
                    self.tick_ramps(f);
                }
                None => self.tick_ramps(frame),
            }
        }
    }

    /// The next frame after `frame()` with something to do (a garbage timer, an entry line, the end of ARE or of a
    /// revive pause, an expired wound's opening, the objective's check once it is reached); None when nothing is
    /// scheduled. Lives can only be
    /// lost at such frames or by a lock or a hold, so a driver may skip the frames in between.
    pub fn next_event(&self) -> Option<u32> {
        if self.dead || self.finished.is_some() {
            return None;
        }
        let entry = (!self.paused && self.current.is_some() && !self.garbage.entering().is_empty())
            .then(|| self.garbage.entry_locked_until());
        // an expired wound opens at the end of the next frame
        let wound = self
            .zenith
            .as_ref()
            .is_some_and(|z| z.has_expired_wound())
            .then_some(self.frame + 1);
        // (paused: the revive timer comes first, and the objective is checked again then)
        let deadline = match self.rules.objective {
            _ if self.paused => None,
            Objective::Timed { frames } => Some(frames),
            Objective::Lines(n) if self.lines >= n => Some(self.frame + 1),
            _ => None,
        };
        self.garbage
            .next_timer()
            .into_iter()
            .chain(entry)
            .chain(wound)
            .chain(deadline)
            .min()
            .map(|f| f.max(self.frame + 1))
    }

    fn run_frame(&mut self, f: u32) {
        let mut i = self.garbage.timer_count();
        while i > 0 {
            i -= 1;
            if let Some(t) = self.garbage.take_due(i, f) {
                self.fire(t, f);
            }
        }
        if !self.paused && !self.dead && self.current.is_some() {
            // src: TETR.IO client ProcessGarbageARE (`y() || (…, lasttanktime = frame, …, garbagearelockeduntil =
            // frame + garbageare)`): a smashed line is consumed without touching either clock
            if let Some(line) = self.garbage.pop_entry(f) {
                if self.push_line(line, f) {
                    self.garbage.entered(f);
                    if let Some(z) = &mut self.zenith {
                        z.line_entered(f);
                    }
                }
            }
        }
        // CheckObjectiveCleared runs every frame after the timers and the entry line (the spawn of a lock without
        // ARE, an ARE end or a revive comes first: a block out there loses before the clear), and only while
        // playing and not paused (`GameOver("clear")` without force), so a lost life defers it to the revive.
        // src: TETR.IO client frame loop (`Pull → AdvanceFrame → … → ExecuteWaitingFrames → ProcessGarbageARE →
        // CheckObjectiveCleared`), CheckObjectiveCleared (`lines`: `stats.lines >= objective_count`, NOTES.md §2.6:
        // overshoot allowed; `time`: `frame × (1000/60) >= objective_time`, Blitz 120000 ms = frame 7200, NOTES.md
        // §2.6), GameOver (`(!pause || force) && playing`)
        if !self.paused && !self.dead && self.finished.is_none() {
            let reached = match self.rules.objective {
                Objective::None => false,
                Objective::Lines(n) => self.lines >= n,
                Objective::Timed { frames } => f >= frames,
            };
            if reached {
                self.finish(f);
            }
        }
        // src: TETR.IO client frame loop (`… tm.Update(), am.ProgressActors(), …` near the end of every frame)
        self.open_expired_wounds();
    }

    /// The objective was reached: the game is over at `frame` (no piece, no further events).
    fn finish(&mut self, frame: u32) {
        self.finished = Some(frame);
        self.current = None;
        self.spawn_at = None;
    }

    /// Adds `points` to the score and, in Zen with leveling, the matching progress.
    // src: TETR.IO client (`score += d; zenlevels && (zenprogress += ScoreToZenProgress(d, zenlevel))` at every
    // score gain), zen manager ScoreToZenProgress (`leveling "off" ⇒ 0`)
    fn add_score(&mut self, points: u64) {
        self.score += points;
        if self.rules.zen.is_some_and(|z| z.leveling) {
            self.zen_progress += scoring::zen_progress(points as f64, self.zen_level);
        }
    }

    /// Zen gravity for the current progress, with the movement options the gravity mode sets: "subzero" gives
    /// infinite movement and a 999999999-frame lock delay, every other mode none and 30 frames (no-op outside Zen).
    // src: TETR.IO client zen manager UpdateZenGravity (`case "subzero": g = 0, setoptions.infinite_movement = !0,
    // setoptions.locktime = 999999999`; every other case `infinite_movement = !1, locktime = 30`; NOTES.md §2.5)
    fn update_zen_gravity(&mut self) {
        if let Some(z) = self.rules.zen {
            self.gravity.value = scoring::zen_gravity(z.gravity, self.zen_progress);
            let subzero = z.gravity == ZenGravity::Subzero;
            self.infinite_movement = subzero;
            self.lock_delay = Some(if subzero { 999_999_999.0 } else { 30.0 });
        }
    }

    /// Next zen level: progress 0, stats reset, gravity retuned, and every row holding garbage removed from the
    /// bottom; B2B is kept.
    // src: TETR.IO client ZenLevelup ("on": `zenlevel++, zenprogress = 0`, stats reset, `UpdateZenGravity()`, then
    // `board.pop(); board.unshift(empty)` once per row containing "gb"; NOTES.md §2.6)
    fn zen_level_up(&mut self) {
        self.zen_level += 1;
        self.zen_progress = 0.0;
        self.reset_stats();
        self.update_zen_gravity();
        let total = self.board.total_rows();
        let n = self.kinds[..total]
            .iter()
            .filter(|row| row.contains(&GARBAGE_KIND))
            .count();
        self.board.remove_bottom_rows(n);
        self.kinds.copy_within(n..total, 0);
        for row in &mut self.kinds[total - n..total] {
            *row = [0; MAX_WIDTH];
        }
    }

    /// Score for rows the current piece fell by soft drop (+1 each) and by hard drop (+2 each) before its lock,
    /// added row by row as the client does while the piece falls (Zen progress included). `Match` derives them;
    /// a realtime stepper passes `LockRequest::soft_rows` / `hard_rows`.
    // src: TETR.IO client Fall / SlamToFloor (`inputSoftdrop ⇒ score += SOFTDROP`), Harddrop (`score += HARDDROP`
    // per `_InternalFall(1)`) (NOTES.md §2.3)
    pub fn credit_drops(&mut self, soft_rows: u32, hard_rows: u32) {
        for _ in 0..soft_rows {
            self.add_score(scoring::SOFT_DROP);
        }
        for _ in 0..hard_rows {
            self.add_score(scoring::HARD_DROP);
        }
    }

    pub fn score(&self) -> u64 {
        self.score
    }

    /// `stats.level`: the Blitz-style level (`levels`), else 1.
    pub fn level(&self) -> u32 {
        self.level
    }

    /// Lines cleared toward the next level and the lines that level needs (both 0 without `levels`).
    pub fn level_progress(&self) -> (u32, u32) {
        (self.level_lines, self.level_lines_needed)
    }

    pub fn zen_level(&self) -> u32 {
        self.zen_level
    }

    pub fn zen_progress(&self) -> f64 {
        self.zen_progress
    }

    /// None while playing; the objective's clear frame, or a top out (no stock left).
    pub fn outcome(&self) -> Option<Outcome> {
        if self.dead {
            Some(Outcome::ToppedOut)
        } else {
            self.finished.map(|frame| Outcome::Cleared { frame })
        }
    }

    /// Garbage rows cleared so far (the VS statistic).
    pub fn garbage_cleared(&self) -> u32 {
        self.garbage_cleared
    }

    /// Garbage lines taken from the pending queue so far (they may still be entering).
    pub fn tanked(&self) -> u32 {
        self.tanked
    }

    fn fire(&mut self, t: Timer, f: u32) {
        match t {
            Timer::Hit(id) => self.garbage.hit(id, f),
            Timer::Status(id) => self.garbage.process_status(Some(id), f),
            // src: TETR.IO client "push-garbage-line" (`lasttanktime = frame` and the sickness −3 even after a smash)
            Timer::PushLine(line) => {
                self.push_line(line, f);
                self.garbage.touch(f);
                if let Some(z) = &mut self.zenith {
                    z.line_entered(f);
                }
            }
            // src: TETR.IO client "are" timer (`nextwilltank && TakeAllDamage(); Next(void 0, true)`): the flag is
            // read, not cleared (the next lock overwrites it)
            Timer::Spawn => {
                if self.tank_at_spawn {
                    self.tank(f, &mut Vec::new());
                }
                self.next_piece(None, f, true, false);
            }
            Timer::Revive => self.revive(f),
        }
    }

    fn tick_ramps(&mut self, frame: u32) {
        if frame > self.frame {
            self.gravity.advance_to(&self.rules.gravity, frame);
            self.multiplier
                .advance_to(&self.rules.garbage.multiplier, frame);
            self.cap.advance_to(&self.rules.garbage.cap, frame);
            self.frame = frame;
        }
    }

    pub fn multiplier(&self) -> f64 {
        self.multiplier.value
    }

    /// Lines that may enter per tank now: floor(min(cap, cap_max)).
    // src: TETR.IO client TakeAllDamage (NOTES.md §2.4)
    pub fn garbage_cap(&self) -> u32 {
        self.cap
            .value
            .min(self.rules.garbage.cap_max)
            .floor()
            .max(0.0) as u32
    }

    /// Garbage cap tracker value (before `cap_max` and flooring; see `garbage_cap`). A verification hook (golden
    /// and realtime tests).
    pub fn garbage_cap_value(&self) -> f64 {
        self.cap.value
    }

    pub fn gravity(&self) -> f64 {
        self.gravity.value
    }

    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// 0 empty, 1..=7 piece colour (`Piece as u8 + 1`; the I5 is drawn as an I), 8 garbage.
    pub fn cell_kind(&self, x: usize, y: usize) -> u8 {
        self.kinds[y][x]
    }

    /// Hash of the whole game state: `hash` (the Zobrist decision-state hash) mixed with a 64-bit FNV-1a digest of
    /// every field of the game in its `Debug` form — the ruleset, board and cell kinds, the queue with the piece RNG,
    /// the current piece's position and rotation, the garbage segments (amounts, columns, senders, timers, phase)
    /// with the garbage RNG, tanked lines still to enter, ramps, ARE / spawn / revive timers, stock, pause, stats,
    /// score, level, Zen and the game's own Quick Play state (wounds, clear streaks). Games with equal full hashes
    /// play on identically under equal inputs (up to 64-bit collisions) as long as the match around them is equal: in
    /// a `versus::Match` the climb of a Quick Play run (altitude, floor, rank), the attacks in flight and the
    /// targeting are the match's (`Match::full_hash`). It formats the whole game: for checks and tests, not for the
    /// search (`hash`).
    pub fn full_hash(&self) -> u64 {
        self.hash() ^ debug_digest(self)
    }

    /// Zobrist hash of the decision state a bot searches over, not of the whole game. Hashed: the board cells
    /// (`Board::hash`), the current piece's TYPE, hold, hold-used, B2B and combo (clamped, see `zobrist`), the first
    /// `zobrist::QUEUE_SLOTS` (7) queue pieces whatever `next_count` is, and the total of the pending segments
    /// (`pending_garbage()`, clamped at `zobrist::PENDING_MAX`). NOT hashed, so games that differ only in them hash
    /// equal although their futures may differ: the current piece's position and rotation; how the pending total is
    /// split into segments, their hole columns, senders, travel / phase state and timers; tanked lines still to enter
    /// (continuous / delayed entry); garbage colours and kinds; the piece and garbage RNG states; the frame, ramps
    /// (gravity, garbage multiplier and cap), ARE / spawn and revive timers, stock, pause; stats and score; level and
    /// Zen state; the Quick Play state (cancelling sickness, wounds, blight; NOTES.md §2.1). `full_hash` covers them all.
    pub fn hash(&self) -> u64 {
        self.board.hash()
            ^ zobrist::state_key(
                self.current.map(|c| c.piece),
                self.hold,
                self.hold_locked,
                self.combo,
                self.queue(),
                self.pending_garbage(),
            )
    }
}

/// A 64-bit FNV-1a digest of `v`'s `Debug` form, spread over all bits by the splitmix64 finaliser (the full hashes:
/// `Game::full_hash`, `Match::full_hash`).
pub(crate) fn debug_digest(v: &dyn std::fmt::Debug) -> u64 {
    use std::fmt::Write;
    struct Fnv(u64);
    impl Write for Fnv {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            for b in s.bytes() {
                self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
            Ok(())
        }
    }
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    write!(h, "{v:?}").expect("a value formats");
    let mut z = h.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
