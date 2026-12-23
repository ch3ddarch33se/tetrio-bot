//! Realtime stepper: frame-exact human play on top of `Game` — DAS / ARR / DCD, soft drop, gravity with a
//! fractional y, lock delay with a reset budget, hard drop, hold, and the initial rotation / hold (IRS / IHS).
//!
//! Order of operations per frame (src: TETR.IO client (tetrio.js 2026-12) game loop step: `subframe=0, esm.Pull()
//! [key events], AdvanceFrame, ProcessAllShift, Fall, ProcessInterrupts, ExecuteWaitingFrames, …,
//! ProcessGarbageARE, …, g += gincrease/60`; triangle.js v4.2.8 engine/index.ts `tick` has the same first steps):
//! every key event first catches the piece up to its subframe (shift, then fall), then acts; after the events the
//! frame counter advances and the rest of the frame (`1 − subframe`) is shifted and fallen; finally the game runs the
//! frame's events (`Game::advance_to`: timers incl. the end of ARE with its deferred tank and spawn, garbage entry,
//! ramps) and the controller follows its current piece.
//!
//! Coordinates follow the engine (y up). TETR.IO's client stores y top-down; every ported formula is mirrored
//! (client `ceil(y)` ⇔ our `floor(y)`); triangle.js already uses this orientation.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::RuleConfig;
use crate::game::{Entry, Game, Initial, LockResult};
use crate::kicks_data::ADDITIONAL_OFFSETS;
use crate::movement::{
    collides, detect_spin, drop_to_floor, try_down, try_rotate, try_shift, RotDir, Rotated,
};
use crate::piece::{spawn_state, PieceState, Spin};

/// IRS / IHS mode (TETR.IO handling `irs` / `ihs`).
// src: TETR.IO client handling normalisation `irs:["off","hold","tap"].includes(t.irs)?t.irs:"tap"`
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InitialMode {
    Off,
    /// The rotation / hold keys held when the piece spawns apply to it.
    Hold,
    /// Rotation / hold presses during ARE are buffered and applied at spawn.
    #[default]
    Tap,
}

/// Player handling; das / arr / dcd in frames, sdf a gravity multiplier (41 = instant).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Handling {
    pub das: f64,
    pub arr: f64,
    pub sdf: f64,
    pub dcd: f64,
    /// After a lock-delay lock, hard drop is ignored for the next 7 fall steps.
    pub safelock: bool,
    /// Releasing one direction restarts the DAS of the other one.
    pub cancel: bool,
    /// Soft drop may reach 20G even when the rules' gravity does not.
    pub may20g: bool,
    pub irs: InitialMode,
    pub ihs: InitialMode,
}

impl Default for Handling {
    // src: TETR.IO client default config `handling:{arr:2,das:10,dcd:2,sdf:6,safelock:!0,cancel:!1,may20g:!0,
    //      irs:"tap",ihs:"tap"}` (the contract's dcd 0 / triangle's caller-supplied handling are overridden by the client)
    fn default() -> Self {
        Handling {
            das: 10.0,
            arr: 2.0,
            sdf: 6.0,
            dcd: 2.0,
            safelock: true,
            cancel: false,
            may20g: true,
            irs: InitialMode::Tap,
            ihs: InitialMode::Tap,
        }
    }
}

/// A game action key (TETR.IO replay key names).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Key {
    #[serde(rename = "moveLeft")]
    Left,
    #[serde(rename = "moveRight")]
    Right,
    #[serde(rename = "softDrop")]
    SoftDrop,
    #[serde(rename = "hardDrop")]
    HardDrop,
    #[serde(rename = "rotateCW")]
    RotateCw,
    #[serde(rename = "rotateCCW")]
    RotateCcw,
    #[serde(rename = "rotate180")]
    Rotate180,
    #[serde(rename = "hold")]
    Hold,
}

impl Key {
    pub const ALL: [Key; 8] = [
        Key::Left,
        Key::Right,
        Key::SoftDrop,
        Key::HardDrop,
        Key::RotateCw,
        Key::RotateCcw,
        Key::Rotate180,
        Key::Hold,
    ];

    /// The serde / TETR.IO name.
    pub fn name(self) -> &'static str {
        [
            "moveLeft",
            "moveRight",
            "softDrop",
            "hardDrop",
            "rotateCW",
            "rotateCCW",
            "rotate180",
            "hold",
        ][self as usize]
    }
}

/// A key press or release inside a frame, at `subframe` ∈ [0, 1) (non-decreasing within a frame).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyEvent {
    pub key: Key,
    pub down: bool,
    pub subframe: f64,
    /// Replay flag of a shift key that was already held when play started: it begins DAS-charged (das − dcd).
    // src: TETR.IO client _ActivateShift `e.das=t?n.handling.das-n.handling.dcd:0`
    #[serde(default)]
    pub hoisted: bool,
}

/// A lock the caller must perform: `Game::lock(state, spin, frame, hard)` (or `Match::lock_unchecked`), then
/// `Controller::after_lock` and `Controller::resume`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LockRequest {
    pub state: PieceState,
    pub spin: Spin,
    pub hard: bool,
    /// TETR.IO's frame counter at the lock: the frame being processed for key-event locks, one more for locks in
    /// the end-of-frame fall (the counter advances between the two phases). `Game::lock` expects exactly this.
    pub frame: u32,
    /// Rows soft-dropped and hard-dropped since the previous lock (a piece swapped out by hold included), for the
    /// score: TETR.IO adds `SOFTDROP` (1) per row a soft-dropping piece falls and `HARDDROP` (2) per hard-dropped
    /// row as they happen.
    // src: TETR.IO client Fall (row change with `inputSoftdrop`), SlamToFloor, Harddrop; constants.scoring
    pub soft_rows: u32,
    pub hard_rows: u32,
}

/// The falling piece.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Falling {
    /// `y` = floor of the fractional `y`.
    pub state: PieceState,
    /// TETR.IO `falling.location[1]` (rows, bottom-up).
    pub y: f64,
    /// Lock delay accumulated while grounded (frames).
    pub locking: f64,
    /// Moves and rotations counted against `lock_resets` (capped at 31).
    pub lock_resets: u8,
    /// Spin of the last successful rotation; cleared by a successful shift or a fall into a lower row.
    pub spin: Spin,
    rot_resets: u8,
    /// Lowest row reached so far (TETR.IO `hy`), measured like TETR.IO's y: box row minus the kickset's additional
    /// y offset of the current rotation. Reaching a new low refunds the reset budget.
    lowest_row: i32,
    rotations: u32,
    force_lock: bool,
}

impl Falling {
    /// `rows` rows up by the clutch (TETR.IO ConsiderBlockout `e.hy--, e.y--`).
    fn clutch(&mut self, rows: i8) {
        for _ in 0..rows {
            self.y += 1.0;
            self.state.y += 1;
            self.lowest_row += 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Shift {
    held: bool,
    das: f64,
    arr: f64,
}

/// Shift directions by index: 0 = left, 1 = right.
const DIRS: [i8; 2] = [-1, 1];

/// Where a suspended frame continues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Catch up to event `i`'s subframe, then handle it.
    Event(usize),
    /// Event `i`'s subframe is done; handle its key.
    Key(usize),
    EndOfFrame,
    /// The end-of-frame fall is done; the frame's events (`Game::advance_to`) remain.
    AfterFall,
}

/// The player's side of the game: keys, handling and the falling piece's fractional position and lock state. The
/// `Game` stays the only owner of the rules' state: its frame events spawn pieces (ARE, initial hold / rotation,
/// block out, clutch, 20G), enter garbage and push the falling piece up; the controller follows it.
#[derive(Clone, Debug)]
pub struct Controller {
    rules: RuleConfig,
    handling: Handling,
    frame: u32,
    subframe: f64,
    /// None while the game has no current piece (ARE, a lost life, game over) or a lock is pending.
    piece: Option<Falling>,
    /// `Game::entry().serial` and `.pushed` of `piece` as followed so far.
    serial: u32,
    pushed: u32,
    /// A `LockRequest` was returned and `after_lock` has not been called yet.
    locked: bool,
    shifts: [Shift; 2],
    last_shift: i8,
    soft_drop: bool,
    held_cw: bool,
    held_ccw: bool,
    held_180: bool,
    held_hold: bool,
    /// The last shift attempt hit a wall (TETR.IO STATE_WALL; consumed by DCD).
    wall: bool,
    /// Tap-mode initial rotation buffered while asleep (quarter turns clockwise). The IHS flag is the game's
    /// (`Initial::hold`).
    irs: u8,
    safe_lock: u8,
    soft_rows: u32,
    hard_rows: u32,
    events: Vec<KeyEvent>,
    resume: Option<Step>,
    /// `tick_events`: suspend the frame once its key events are done, before the end-of-frame fall.
    stop_before_fall: bool,
}

impl Controller {
    /// The handling is clamped and floored as TETR.IO does at game start; `rules.handling` (room-enforced)
    /// replaces the player's das / arr / sdf (rooms enforce no dcd).
    pub fn new(rules: &RuleConfig, handling: Handling) -> Self {
        let tenths = |v: f64, lo: f64, hi: f64| (10.0 * v.clamp(lo, hi)).floor() / 10.0;
        let sdf = |v: f64| v.clamp(5.0, 41.0).floor();
        // src: TETR.IO client SetOptions `S.handling={arr:Math.floor(10*Math.max(0,Math.min(t.arr,5)))/10,
        //      das:Math.floor(10*Math.max(1,Math.min(t.das,20)))/10,dcd:Math.floor(10*Math.max(0,Math.min(t.dcd||0,
        //      20)))/10,sdf:Math.floor(Math.max(5,Math.min(t.sdf,41))),…}`
        // `t.dcd||0`: NaN counts as 0 (NaN das / arr / sdf stay NaN, as in JS)
        let dcd = if handling.dcd.is_nan() {
            0.0
        } else {
            handling.dcd
        };
        let mut handling = Handling {
            das: tenths(handling.das, 1.0, 20.0),
            arr: tenths(handling.arr, 0.0, 5.0),
            sdf: sdf(handling.sdf),
            dcd: tenths(dcd, 0.0, 20.0),
            ..handling
        };
        // src: TETR.IO client game init `this.options.room_handling&&(S.handling.arr=Math.floor(10*Math.max(0,
        //      Math.min(room_handling_arr,5)))/10,S.handling.das=Math.floor(10*Math.max(1,Math.min(room_handling_das,
        //      20)))/10,S.handling.sdf=Math.floor(Math.max(5,Math.min(room_handling_sdf,41))))` (OptionsList has no
        //      room_handling_dcd)
        if let Some(room) = rules.handling {
            handling.das = tenths(room.das, 1.0, 20.0);
            handling.arr = tenths(room.arr, 0.0, 5.0);
            handling.sdf = sdf(room.sdf);
        }
        Controller {
            rules: rules.clone(),
            handling,
            frame: 0,
            subframe: 0.0,
            piece: None,
            serial: 0,
            pushed: 0,
            locked: false,
            shifts: [Shift::default(); 2],
            // src: client/triangle input state `lastshift: -1`
            last_shift: -1,
            soft_drop: false,
            held_cw: false,
            held_ccw: false,
            held_180: false,
            held_hold: false,
            wall: false,
            irs: 0,
            safe_lock: 0,
            soft_rows: 0,
            hard_rows: 0,
            events: Vec::new(),
            resume: None,
            stop_before_fall: false,
        }
    }

    /// Processes frame `frame()` with its key events, then runs the game's frame events (`Game::advance_to`) after
    /// the end-of-frame fall, as TETR.IO does. Holds are performed on `game`. Returns Some when the piece locks:
    /// the frame is then suspended — lock it, call `after_lock`, then `resume` (repeat while it returns Some).
    pub fn tick(&mut self, game: &mut Game, events: &[KeyEvent]) -> Option<LockRequest> {
        assert!(
            self.resume.is_none() && !self.locked,
            "tick() while a frame is suspended: lock, after_lock() and resume() first"
        );
        // src: client game loop `t.subframe=0` / triangle tick `this.subframe = 0`
        self.subframe = 0.0;
        // Normally a no-op (the previous tick ran this frame's events); picks up the game's first piece.
        self.advance(game);
        self.events.clear();
        self.events.extend_from_slice(events);
        self.run(game, Step::Event(0))
    }

    /// As `tick`, but the frame is also suspended once its key events are done, before the end-of-frame shift and
    /// fall: `tick` / `resume` return None there once (a lock among the keys comes first, as with `tick`), and the
    /// next `resume` runs the rest of the frame. A caller replaying the frame's other events (IGEs) applies the ones
    /// recorded after its last key at that point, as the client handles all of a frame's events before its fall.
    // src: TETR.IO client frame loop (`esm.Pull()` (keys and IGEs in recorded order), `esm.AdvanceFrame(),
    //      im.ProcessAllShift(), fm.Fall(), …`)
    pub fn tick_events(&mut self, game: &mut Game, events: &[KeyEvent]) -> Option<LockRequest> {
        self.stop_before_fall = true;
        self.tick(game, events)
    }

    /// Continues a frame suspended by a lock (after `after_lock`) or by `tick_events`.
    pub fn resume(&mut self, game: &mut Game) -> Option<LockRequest> {
        assert!(!self.locked, "resume() before after_lock()");
        let step = self
            .resume
            .take()
            .expect("resume() without a suspended frame");
        self.run(game, step)
    }

    /// The caller locked the piece (`lock` is what `Game::lock` returned). The game has spawned the next piece
    /// (`lock.spawn_delay` 0), or it spawns when `Game::advance_to` reaches the end of the ARE / delayed entry /
    /// revive; the controller picks it up then.
    pub fn after_lock(&mut self, game: &Game, lock: &LockResult) {
        assert!(self.locked, "after_lock() without a lock");
        self.locked = false;
        self.follow(game);
        debug_assert_eq!(
            game.current().is_some(),
            lock.spawn_delay == 0 && !game.is_dead(),
            "{lock:?}"
        );
    }

    /// Integer state for rendering (None during ARE / when dead).
    pub fn falling(&self) -> Option<PieceState> {
        self.piece.map(|f| f.state)
    }

    /// The falling piece with its fractional y and lock state.
    pub fn piece(&self) -> Option<&Falling> {
        self.piece.as_ref()
    }

    pub fn ghost(&self, game: &Game) -> Option<PieceState> {
        self.piece
            .map(|f| drop_to_floor(game.board(), &self.rules, f.state))
    }

    pub fn spin(&self) -> Spin {
        self.piece.map_or(Spin::None, |f| f.spin)
    }

    /// TETR.IO's frame counter: frames completed (the next `tick` processes this frame).
    pub fn frame(&self) -> u32 {
        self.frame
    }

    /// Soft-dropped rows of the falling piece that its `LockRequest` will carry (`soft_rows`). TETR.IO scores each
    /// row as it falls, the engine at the lock (`Game::credit_drops`): until then the client's score is ahead of
    /// `Game::score` by this many `scoring::SOFT_DROP` points.
    // src: TETR.IO client Fall / SlamToFloor (`inputSoftdrop && (stats.score += SOFTDROP)` per row)
    pub fn pending_soft_rows(&self) -> u32 {
        self.soft_rows
    }

    /// While `tick` / `resume` has returned a lock that is not resumed yet: Some(k) if it happened after the
    /// frame's first k key events were handled (while handling key k or catching up to its subframe), None if it
    /// happened in the end-of-frame fall (also None when no frame is suspended). TETR.IO handles a frame's other
    /// events (IGEs) in the same pass as its keys, in recorded order; a caller replaying them uses this to apply each
    /// one before or after the lock.
    // src: TETR.IO client EventStreamManager.Pull (`GetEventsAtFrame(frame).forEach(Emit)`, keys and IGEs in order)
    pub fn keys_handled(&self) -> Option<usize> {
        match self.resume? {
            // the lock came from key i − 1 (resume continues with event i)
            Step::Event(i) => Some(i - 1),
            // the lock came while catching up to event i's subframe
            Step::Key(i) => Some(i),
            Step::EndOfFrame | Step::AfterFall => None,
        }
    }

    fn run(&mut self, game: &mut Game, mut step: Step) -> Option<LockRequest> {
        loop {
            let lock = match step {
                Step::Event(i) if i < self.events.len() => {
                    step = Step::Key(i);
                    self.process_subframe(game, self.events[i].subframe)
                }
                Step::Event(_) => {
                    step = Step::EndOfFrame;
                    if std::mem::take(&mut self.stop_before_fall) {
                        self.resume = Some(step);
                        return None;
                    }
                    None
                }
                Step::Key(i) => {
                    step = Step::Event(i + 1);
                    let ev = self.events[i];
                    if ev.down {
                        self.key_down(game, ev)
                    } else {
                        self.key_up(ev);
                        None
                    }
                }
                Step::EndOfFrame => {
                    step = Step::AfterFall;
                    self.frame += 1;
                    let rest = 1.0 - self.subframe;
                    self.process_all_shift(game, rest);
                    self.fall(game, rest)
                }
                Step::AfterFall => {
                    // src: client game loop `…, Fall, ProcessInterrupts, ExecuteWaitingFrames, …, ProcessGarbageARE,
                    //      …, g += gincrease/60` (the "are" timer: `nextwilltank && TakeAllDamage(); Next(void 0, true)`)
                    self.advance(game);
                    return None;
                }
            };
            if lock.is_some() {
                self.resume = Some(step);
                return lock;
            }
        }
    }

    /// Runs the game's frame events up to `frame()` on the real piece position with the player's buffered initial
    /// actions, then follows the game.
    fn advance(&mut self, game: &mut Game) {
        self.follow_outside_pushes(game);
        if let Some(f) = self.piece {
            game.move_current(f.state);
        }
        game.set_initial(self.initial(game));
        game.advance_to(self.frame);
        self.follow(game);
    }

    /// What the next spawn applies: the tap-mode rotation buffer or in hold mode the rotation keys held now, the
    /// game's IHS flag with whether the hold key is held in hold mode, and whether the held soft drop is 20G.
    // src: client Next (`"hold"===irs`: ccw −1, cw +1, 180 +2; `"hold"===ihs&&inputHold&&!n`), Rotate / Hold while
    //      asleep (tap buffers), Is20G (the `inputSoftdrop` branch)
    fn initial(&self, game: &Game) -> Initial {
        let rotation = if self.handling.irs == InitialMode::Hold {
            (-(self.held_ccw as i8) + self.held_cw as i8 + 2 * self.held_180 as i8).rem_euclid(4)
                as u8
        } else {
            self.irs
        };
        Initial {
            rotation,
            hold: game.initial().hold,
            hold_held: self.handling.ihs == InitialMode::Hold && self.held_hold,
            twenty_g: self.soft_drop && self.is_20g(game),
        }
    }

    /// A mode's frame hook may push the falling piece up between two ticks, outside `advance` (Quick Play fatigue
    /// lines, `ZenithState::frame` → `Game::push_unclearable_line`), or cost the life when it cannot rise: follow the
    /// game before its position is handed back.
    // src: TETR.IO client ZenithManager.Update fatigue `"unclearable"` (`e.bm.PushLine({…, position: "bottom"}),
    //      e.fm.PushUpFallingIfNeeded()`), run in the frame loop after Fall
    fn follow_outside_pushes(&mut self, game: &Game) {
        if self.piece.is_some() && (game.current().is_none() || game.entry().pushed != self.pushed)
        {
            self.follow(game);
        }
    }

    /// Follows the game after a call that may have changed its current piece: a new piece, rows the piece was
    /// pushed up, or no piece (ARE, a lost life, game over).
    fn follow(&mut self, game: &Game) {
        // The mode may change the movement rules while the game runs (Zen gravity "subzero").
        // src: TETR.IO client zen manager UpdateZenGravity (`setoptions.infinite_movement`)
        self.rules.infinite_movement = game.infinite_movement();
        let e = game.entry();
        match game.current() {
            Some(cur) if e.serial != self.serial => self.pick_up(cur, e),
            Some(cur) => {
                let rows = e.pushed - self.pushed;
                let f = self.falling_mut();
                // src: TETR.IO client PushUpFallingIfNeeded (`falling.y -= 1`, hy unchanged)
                for _ in 0..rows {
                    f.y += 1.0;
                    f.state.y += 1;
                }
                debug_assert_eq!(f.state, cur);
                self.pushed = e.pushed;
            }
            None => {
                self.piece = None;
                // A lost life: the revive clears the buffered initial rotation (keys are ignored while paused); the
                // game toggles its IHS flag.
                // src: TETR.IO client ReviveFromStockLoss (`fm.Clean()`: `irs = 0`), _KeyDown (rotate / hold only
                //      `if (!t.pause)`)
                if game.is_paused() {
                    self.irs = 0;
                }
            }
        }
    }

    /// Takes over the piece the game just spawned (TETR.IO `Next`), retracing its entry on the fractional y.
    // src: client FallingManager.Next (`_InternalDCD()`, `y = B − 2.04 + oy`, `hy = B − 2`, flags / locking / resets /
    //      totalRotations cleared, then IHS / IRS `Rotate(irs, true)`, ConsiderBlockout, `Is20G() && SlamToFloor()`)
    fn pick_up(&mut self, cur: PieceState, e: Entry) {
        self.dcd();
        self.wall = false;
        self.irs = 0;
        self.serial = e.serial;
        self.pushed = e.pushed;
        let spawn = spawn_state(&self.rules, cur.piece);
        let mut f = Falling {
            state: spawn,
            // the client's centre row B − 2.04 for every piece: the box top `dy` rows above it (spawn.y)
            y: spawn.y as f64 + 0.04,
            locking: 0.0,
            lock_resets: 0,
            spin: Spin::None,
            rot_resets: 0,
            lowest_row: spawn.y as i32,
            rotations: 0,
            force_lock: false,
        };
        // The clutch raised the piece before the initial rotation (its source row) or after it.
        let before = e
            .rotation
            .map_or(e.clutch as i8, |(r, _)| r.state.y + r.dy - spawn.y);
        f.clutch(before);
        self.piece = Some(f);
        if let Some((r, spin)) = e.rotation {
            self.rotated(r, spin);
        }
        let rules = &self.rules;
        let f = self.piece.as_mut().expect("picked up");
        f.clutch(e.clutch as i8 - before);
        for _ in 0..e.drop {
            let y1 = fall_target(f.y, 1.0).0;
            f.fall_to(rules, y1);
        }
        if self.soft_drop {
            self.soft_rows += e.drop as u32;
        }
        let f = self.falling_mut();
        for _ in 0..e.pushed {
            f.y += 1.0;
            f.state.y += 1;
        }
        debug_assert_eq!(f.state, cur);
        debug_assert_eq!(f.state.y as f64, f.y.floor());
    }

    // src: client InputManager._ProcessSubframe / triangle #processSubframe
    fn process_subframe(&mut self, game: &mut Game, subframe: f64) -> Option<LockRequest> {
        if subframe <= self.subframe {
            return None;
        }
        let delta = subframe - self.subframe;
        self.process_all_shift(game, delta);
        let lock = self.fall(game, delta);
        self.subframe = subframe;
        lock
    }

    /// Rotation, hard drop and hold are ignored while a lost life is pending.
    // src: client InputManager._KeyDown (`if(!t.pause)switch(e.key){…}` around rotations, hard drop and hold) /
    //      triangle #keydown
    fn key_down(&mut self, game: &mut Game, ev: KeyEvent) -> Option<LockRequest> {
        let paused = game.is_paused();
        match ev.key {
            Key::Left | Key::Right => {
                self.activate_shift((ev.key == Key::Right) as usize, ev.hoisted);
                self.internal_shift(game);
            }
            Key::SoftDrop => self.soft_drop = true,
            Key::RotateCcw => {
                self.held_ccw = true;
                if !paused {
                    self.rotate(game, -1);
                }
            }
            Key::RotateCw => {
                self.held_cw = true;
                if !paused {
                    self.rotate(game, 1);
                }
            }
            Key::Rotate180 => {
                self.held_180 = true;
                if self.rules.allow_180 && !paused {
                    self.rotate(game, 2);
                }
            }
            Key::HardDrop => {
                if self.rules.allow_hard_drop && self.safe_lock == 0 && !paused {
                    return self.hard_drop(game);
                }
            }
            Key::Hold => {
                self.held_hold = true;
                if !paused {
                    self.hold(game);
                }
            }
        }
        None
    }

    // src: client InputManager._KeyUp / triangle #keyup
    fn key_up(&mut self, ev: KeyEvent) {
        match ev.key {
            Key::Left | Key::Right => {
                let i = (ev.key == Key::Right) as usize;
                let other = 1 - i;
                self.shifts[i].held = false;
                self.shifts[i].das = 0.0;
                if self.shifts[other].held {
                    self.last_shift = DIRS[other];
                }
                if self.handling.cancel {
                    self.shifts[other].arr = self.handling.arr;
                    self.shifts[other].das = 0.0;
                }
            }
            Key::SoftDrop => self.soft_drop = false,
            Key::RotateCcw => self.held_ccw = false,
            Key::RotateCw => self.held_cw = false,
            Key::Rotate180 => self.held_180 = false,
            Key::Hold => self.held_hold = false,
            Key::HardDrop => {}
        }
    }

    // src: client InputManager._ActivateShift / triangle #activateShift
    fn activate_shift(&mut self, i: usize, hoisted: bool) {
        let s = &mut self.shifts[i];
        s.held = true;
        s.das = if hoisted {
            self.handling.das - self.handling.dcd
        } else {
            0.0
        };
        s.arr = self.handling.arr;
        self.last_shift = DIRS[i];
    }

    // src: client InputManager.ProcessAllShift / triangle #processAllShift (left first)
    fn process_all_shift(&mut self, game: &mut Game, delta: f64) {
        self.process_shift(game, 0, delta);
        self.process_shift(game, 1, delta);
    }

    /// DAS charges even without a falling piece (ARE, a lost life); ARR only runs on one.
    // src: client InputManager._ProcessShift (`if(this.self.fm.IsSleep()||n.pause)return` after the DAS charge) /
    //      triangle #processShift
    fn process_shift(&mut self, game: &mut Game, i: usize, delta: f64) {
        let h = self.handling;
        let s = &mut self.shifts[i];
        if !s.held || self.last_shift != DIRS[i] {
            return;
        }
        let arr_delta = (delta - (h.das - s.das).max(0.0)).max(0.0);
        s.das = (s.das + delta).min(h.das);
        if s.das < h.das || self.piece.is_none() {
            return;
        }
        s.arr += arr_delta;
        if s.arr < h.arr {
            return;
        }
        let n = if h.arr == 0.0 {
            game.board().width()
        } else {
            (s.arr / h.arr).floor() as usize
        };
        s.arr -= h.arr * n as f64;
        for _ in 0..n {
            self.internal_shift(game);
        }
    }

    /// One cell in the direction of the latest shift key. A successful shift first opens the expired wounds.
    // src: client InputManager._InternalShift (`IsLegalAtPos(e.type, e.x + lastshift, e.y, e.r) ? (am.ProgressActors(),
    // e.x = e.x + lastshift, …)`) / triangle #__internal_shift
    fn internal_shift(&mut self, game: &mut Game) {
        let Some(mut f) = self.piece else {
            return;
        };
        match try_shift(game.board(), &self.rules, f.state, self.last_shift) {
            Some(s) => {
                game.open_expired_wounds();
                f.state = s;
                if f.lock_resets < 31 {
                    f.lock_resets += 1;
                }
                // `ClearFlags(ROTATION_ALL|STATE_WALL)`: the spin flags go with the rotation flags, under every spin
                // rule (`stupid` has no exception in the client).
                f.spin = Spin::None;
                self.wall = false;
                self.piece = Some(f);
                if self.is_20g(game) {
                    self.slam(game);
                }
                if !self.should_lock() {
                    self.falling_mut().locking = 0.0;
                }
            }
            None => self.wall = true,
        }
    }

    // src: client FallingManager._InternalDCD / triangle #__internal_dcd
    fn dcd(&mut self) {
        let h = self.handling;
        if !self.wall || h.dcd == 0.0 {
            return;
        }
        for s in &mut self.shifts {
            s.das = s.das.min(h.das - h.dcd);
            s.arr = h.arr;
        }
    }

    /// `amount` in quarter turns clockwise (−1 = ccw); without a falling piece a tap-mode initial rotation is
    /// buffered.
    // src: client FallingManager.Rotate (`IsSleep() ⇒ "tap"===irs && (irs = (irs + e) mod 4)`) + ComputeKick /
    //      triangle #rotate, #kick
    fn rotate(&mut self, game: &Game, amount: i8) {
        let Some(f) = self.piece else {
            if self.handling.irs == InitialMode::Tap {
                self.irs = (self.irs as i8 + amount).rem_euclid(4) as u8;
            }
            return;
        };
        let dir = match amount.rem_euclid(4) {
            1 => RotDir::Cw,
            2 => RotDir::Flip,
            _ => RotDir::Ccw,
        };
        let board = game.board();
        if let Some(r) = try_rotate(board, &self.rules, f.state, dir) {
            let spin = detect_spin(board, &self.rules, r.state, r.fin_or_tst);
            self.rotated(r, spin);
        }
    }

    /// Applies a successful rotation (a key's, or the initial rotation the game made at spawn) to the falling piece.
    // src: client ComputeKick (kicked y `Math.floor(n)+.1+r+u`, or `n+r+u` once totalRotations > lockresets + 15),
    //      _InternalRotate (`lockresets<31&&lockresets++, rotresets<63&&rotresets++`, IsTSpin, totalRotations++,
    //      _InternalDCD(), `ShouldLock()||(locking=0)`) / triangle #__internal_rotate
    fn rotated(&mut self, r: Rotated, spin: Spin) {
        let lock_resets = self.rules.lock_resets as u32;
        let infinite = self.rules.infinite_movement;
        let f = self.falling_mut();
        // In place: y unchanged. Kicked: from the row's top edge (client `floor(y)+.1+ky`, triangle
        // `ceil(y) - 0.1 - dy`), or from the exact y once the piece has rotated more than lock_resets + 15 times.
        if r.kick_index > 0 {
            f.y = if !infinite && f.rotations > lock_resets + 15 {
                f.y - r.dy as f64
            } else {
                f.y.ceil() - 0.1 - r.dy as f64
            };
        }
        f.state = r.state;
        debug_assert_eq!(f.state.y as f64, f.y.floor());
        if f.lock_resets < 31 {
            f.lock_resets += 1;
        }
        if f.rot_resets < 63 {
            f.rot_resets += 1;
        }
        f.spin = spin;
        f.rotations += 1;
        self.dcd();
        if !self.should_lock() {
            self.falling_mut().locking = 0.0;
        }
    }

    /// Without a falling piece an initial hold is buffered (tap mode); otherwise the game swaps the piece and the
    /// controller picks up the new one.
    // src: client FallingManager.Hold (`IsSleep() ⇒ "tap"===ihs && IHS flag`, `holdlocked || !display_hold ⇒
    //      return`, `Next(hold, t, true)`) / triangle hold
    fn hold(&mut self, game: &mut Game) {
        if self.piece.is_none() {
            if self.handling.ihs == InitialMode::Tap {
                game.set_initial(Initial {
                    hold: true,
                    ..game.initial()
                });
            }
            return;
        }
        game.set_initial(self.initial(game));
        if game.hold() {
            self.follow(game);
        }
    }

    // src: client FallingManager.Is20G (`>=`; triangle #is20G uses `>`, the client wins). It reads the effective
    // gravity, so the gravity grace (glock) holds 20G off: `n = this.GetEffectiveGravity() >= t`, soft drop
    // `(41 === sdf || this.GetEffectiveGravity() * sdf >= t) && (may20g || n && s)`
    fn is_20g(&self, game: &Game) -> bool {
        let g = game.effective_gravity();
        let h = self.rules.board_height as f64;
        let twenty = g >= h && self.rules.gravity_may_20g;
        if self.soft_drop {
            (self.handling.sdf == 41.0 || g * self.handling.sdf >= h)
                && (self.handling.may20g || twenty)
        } else {
            twenty
        }
    }

    // src: client FallingManager.ShouldLock / triangle #shouldLock
    fn should_lock(&self) -> bool {
        !self.rules.infinite_movement
            && self
                .piece
                .is_some_and(|f| f.lock_resets >= self.rules.lock_resets)
    }

    fn falling_mut(&mut self) -> &mut Falling {
        self.piece.as_mut().expect("active piece")
    }

    /// Gravity / soft drop for `subframe` of a frame; locks when grounded long enough. A fall into a lower row clears
    /// the spin (every spin rule) and scores a soft-drop row while soft drop is held.
    // src: client FallingManager.Fall (`safelock>0&&safelock--`; pause / sleep return; `Math.ceil(n)!==Math.ceil(
    //      this.piece.y)&&(flags&=~ROTATION_ALL, inputSoftdrop&&(score+=SOFTDROP))`) / triangle #fall
    fn fall(&mut self, game: &mut Game, subframe: f64) -> Option<LockRequest> {
        if self.safe_lock > 0 {
            self.safe_lock -= 1;
        }
        // pause / sleep (no falling piece)
        self.piece?;
        let h = self.handling;
        let limit = self.rules.lock_resets;
        // src: client Fall (`r = GetEffectiveGravity() × e`, then `glock -= e`)
        let mut fall = game.effective_gravity() * subframe;
        game.lower_glock(subframe);
        if self.soft_drop {
            if h.sdf == 41.0 {
                fall = 400.0 * subframe;
            } else {
                fall *= h.sdf;
                fall = fall.max(0.05 * h.sdf);
            }
        }
        let state = self.falling_mut().state;
        if self.should_lock() && try_down(game.board(), &self.rules, state).is_none() {
            fall = 20.0;
            self.falling_mut().force_lock = true;
        }
        let f = *self.falling_mut();
        // ShouldFallFaster
        if !self.rules.infinite_movement && f.rot_resets > limit + 15 {
            fall += 0.5 * subframe * (f.rot_resets as f64 - (limit as f64 + 15.0));
        }
        let mut left = fall;
        while left > 0.0 {
            let row = self.falling_mut().state.y;
            if !self.internal_fall(game, left.min(1.0)) {
                // _InternalLocking
                let lock_time = game.lock_delay().max(1.0);
                let f = self.falling_mut();
                f.locking += subframe;
                let force = f.force_lock;
                if f.locking > lock_time || force || self.should_lock() {
                    if h.safelock {
                        self.safe_lock = 7;
                    }
                    return Some(self.lock(game, false));
                }
                return None;
            }
            let f = self.falling_mut();
            if f.state.y != row {
                f.spin = Spin::None;
                if self.soft_drop {
                    self.soft_rows += 1;
                }
            }
            left -= left.min(1.0);
        }
        None
    }

    /// Moves down by `value` rows if both test positions are free.
    // src: client FallingManager._InternalFall / triangle #__internal_fall
    fn internal_fall(&mut self, game: &Game, value: f64) -> bool {
        let f = *self.falling_mut();
        let (y1, y2) = fall_target(f.y, value);
        let legal = |y: f64| {
            !collides(
                game.board(),
                &self.rules,
                PieceState {
                    y: y.floor() as i8,
                    ..f.state
                },
            )
        };
        if !legal(y1) || !legal(y2) {
            return false;
        }
        let rules = &self.rules;
        self.piece
            .as_mut()
            .expect("active piece")
            .fall_to(rules, y1);
        true
    }

    /// The soft-drop 20G slam after a shift, scoring every row while soft drop is held.
    // src: client FallingManager.SlamToFloor (`for(;this._InternalFall(1);)this.S.inputSoftdrop&&(score+=SOFTDROP)`)
    fn slam(&mut self, game: &Game) {
        while self.internal_fall(game, 1.0) {
            if self.soft_drop {
                self.soft_rows += 1;
            }
        }
    }

    // src: client FallingManager.Harddrop (`for(;;){if(!this._InternalFall(1))return …Lock(); score+=HARDDROP}`) /
    //      triangle hardDrop
    fn hard_drop(&mut self, game: &mut Game) -> Option<LockRequest> {
        self.piece?;
        while self.internal_fall(game, 1.0) {
            self.hard_rows += 1;
        }
        Some(self.lock(game, true))
    }

    /// Ends the piece. The next one may spawn inside `Game::lock` (no ARE), so the initial rotation / hold the
    /// player holds now are handed to the game first.
    fn lock(&mut self, game: &mut Game, hard: bool) -> LockRequest {
        let f = self.piece.take().expect("active piece");
        self.locked = true;
        game.set_initial(self.initial(game));
        LockRequest {
            state: f.state,
            spin: f.spin,
            hard,
            frame: self.frame,
            soft_rows: std::mem::take(&mut self.soft_rows),
            hard_rows: std::mem::take(&mut self.hard_rows),
        }
    }
}

/// TETR.IO `_InternalFall`'s two test positions for a fall of `value` rows: the new y (rounded to 1e-6, never
/// integral) and one row below the current y (nudged off an integer).
// src: client FallingManager._InternalFall / triangle #__internal_fall
fn fall_target(y: f64, value: f64) -> (f64, f64) {
    let mut y1 = js_round(1e6 * (y - value)) / 1e6;
    if y1 % 1.0 == 0.0 {
        y1 -= 1e-6;
    }
    let mut y2 = y - 1.0;
    if y2 % 1.0 == 0.0 {
        y2 += 2e-6;
    }
    (y1, y2)
}

impl Falling {
    /// Moves to the (legal) fractional `y1`; a new lowest row refunds the reset budget.
    // src: client FallingManager._InternalFall (`l<a&&(t.hy=Math.ceil(a))`, `(a>l||infinite_movement)&&(lockresets=0,
    //      rotresets=0)`)
    fn fall_to(&mut self, rules: &RuleConfig, y1: f64) {
        // TETR.IO's y includes the additional offset (Next: `y=B-2.04+r`, ComputeKick adds the offset change) while
        // `hy` starts at `B-2` without it, so the refund test runs on the offset-included y.
        let aoy = ADDITIONAL_OFFSETS[rules.kickset as usize][self.state.piece as usize]
            [(self.state.rot & 3) as usize]
            .1 as f64;
        let a = y1 - aoy;
        let lowest = self.lowest_row;
        if (lowest as f64) > a {
            self.lowest_row = a.floor() as i32;
        }
        self.y = y1;
        self.state.y = y1.floor() as i8;
        if a < lowest as f64 || rules.infinite_movement {
            self.lock_resets = 0;
            self.rot_resets = 0;
        }
    }
}

/// JavaScript `Math.round` (halves toward +∞), exact for |x| < 2^52.
fn js_round(x: f64) -> f64 {
    let c = x.ceil();
    if c - x > 0.5 {
        c - 1.0
    } else {
        c
    }
}

/// Key bindings (KeyboardEvent.code values per action) and handling, as stored in `controls.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Controls {
    pub keys: BTreeMap<Key, Vec<String>>,
    pub handling: Handling,
}

impl Default for Controls {
    // src: TETR.IO client control style "guideline" (tetrio.js preset `pt`, numpad binds omitted)
    fn default() -> Self {
        let bind = |key: Key, codes: &[&str]| (key, codes.iter().map(|c| c.to_string()).collect());
        Controls {
            keys: BTreeMap::from([
                bind(Key::Left, &["ArrowLeft"]),
                bind(Key::Right, &["ArrowRight"]),
                bind(Key::SoftDrop, &["ArrowDown"]),
                bind(Key::HardDrop, &["Space"]),
                bind(Key::RotateCw, &["ArrowUp", "KeyX"]),
                bind(Key::RotateCcw, &["ControlLeft", "KeyZ"]),
                bind(Key::Rotate180, &["KeyA"]),
                bind(Key::Hold, &["ShiftLeft", "KeyC"]),
            ]),
            handling: Handling::default(),
        }
    }
}

impl Controls {
    /// Every action bound, no key code bound twice, handling within TETR.IO's config limits.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut problems = Vec::new();
        for key in Key::ALL {
            if self.keys.get(&key).is_none_or(|codes| codes.is_empty()) {
                problems.push(format!(
                    "keys.{}: no key bound (allowed: at least one key code)",
                    key.name()
                ));
            }
        }
        let mut seen: BTreeMap<&str, Key> = BTreeMap::new();
        for (&key, codes) in &self.keys {
            for code in codes {
                if let Some(first) = seen.insert(code, key) {
                    problems.push(format!(
                        "keys.{}: \"{code}\" is already bound to {} (allowed: each key code once)",
                        key.name(),
                        first.name()
                    ));
                }
            }
        }
        // src: TETR.IO client handling clamps `arr:max(0,min(arr,5))`, `das:max(1,min(das,20))`,
        //      `dcd:max(0,min(dcd,20))`, `sdf:max(5,min(sdf,41))`
        let h = &self.handling;
        for (field, v, lo, hi) in [
            ("das", h.das, 1.0, 20.0),
            ("arr", h.arr, 0.0, 5.0),
            ("sdf", h.sdf, 5.0, 41.0),
            ("dcd", h.dcd, 0.0, 20.0),
        ] {
            if !(v >= lo && v <= hi) {
                problems.push(format!(
                    "handling.{field}: {v} is out of range (allowed: {lo}..={hi})"
                ));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }
}
