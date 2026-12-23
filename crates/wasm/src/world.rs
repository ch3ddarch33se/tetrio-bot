//! One match: the `versus::Match`, one driver per seat, the frame loop of `match_tick` and the render snapshot.
//!
//! # Frame order (`World::tick`, one call = one frame for every seat)
//! Let `F = Match::frame()` before the call. TETR.IO's loop iteration "F" handles the key events of frame F, then
//! advances its counter and runs the end-of-frame fall and the timers of frame F + 1; `realtime::Controller::tick`
//! does exactly that on its seat's `Game` (so a human seat's game is at F + 1 after its tick, while the `Match` is
//! still at F: the "one frame ahead" of a Controller seat). The order is:
//! 1. Strategy changes, in request order (`Match::set_strategy` at frame F; refusals go to `rejected`).
//! 2. Bot seats in seat order (see below): their moves, `Match::hold` / `Match::lock` at frame F.
//! 3. `Match::deliver_next_frame()`: consistent / full passthrough attacks that arrive at F + 1 are handed to their
//!    receivers now, so the Controller seats, which run frame F + 1's game events inside their tick, get them on time
//!    (without it they would hit one frame late). They are visible, and cancellable, from frame F's key events on.
//! 4. Human seats in seat order. A human seat in play: `Controller::tick(game, keys of frame F)`; for every lock it
//!    returns: `Match::lock_unchecked` (credits the drop score, routes the attack: zero / limited passthrough
//!    queues it on the targets at once, so a seat later in the order sees it before its own keys of frame F, an
//!    earlier seat after them), `Controller::after_lock`, and `Controller::resume` unless the lock topped the seat
//!    out (as `crates/engine/tests/replay.rs` stops at a death). A lock never clears an objective: the game's frame
//!    loop decides it (inside the tick, after the next piece spawned). Garbage from another seat thus reaches a seat's
//!    game as a replay IGE would: before its keys of frame F if the sender comes first in seat order (bot seats
//!    always do), after its frame (keys of F and timers of F + 1) otherwise. Its travel (`garbage.speed` ≥ 1 frames
//!    from the lock frame) then ends on time, except with speed 1 for a receiver earlier in seat order (one frame
//!    late).
//! 5. `Match::advance_to(F + 1)`: every game not yet at F + 1 runs that frame (bot seats, seats out of play), then
//!    (Quick Play) every seat's `ZenithState` merges the chunks that arrived and runs its per-frame update, then ranks
//!    and KOs are settled and due target re-rolls happen.
//!
//! Quick Play: attacks always travel ("full" passthrough), each to one target the Match draws; step 3 hands an
//! arriving chunk to the receiver's Zenith pipeline (`ZenithState::receive`) before its Controller runs frame F + 1,
//! as for a seat the Match advances itself.
//!
//! For one human seat this is the per-frame protocol of `tests/replay.rs` (`tick`, then `lock` / `after_lock` /
//! `resume` per lock), with `Match::lock_unchecked` in place of `Game::lock`.
//!
//! Bot seats (`Driver::Bot`) play at step 2, before `deliver_next_frame`, in seat order: `match_tick`'s moves
//! (a worker's suggestion, `bots::BotSeat::play`) or, in `match_run`, the in-instance `tb_bot::Driver` when its move
//! is due (`Driver::due`; every due seat's `Driver::think` before any `Driver::play`, as the workers observe before
//! their moves are played). Either way the move is `Match::hold` / `Match::lock` at frame F, on the Match's own
//! view of frame F (what `tb_bot::driver::run` gives its bots); the bot's game then runs frame F + 1 in
//! step 4. So for a bot seat the order is: strategy changes, its lock at F, the early hand-off of F + 1's arrivals,
//! the human seats' keys of F, frame F + 1.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tb_engine::game::{Game, LockResult, Outcome};
use tb_engine::garbage::SegmentStatus;
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::cells;
use tb_engine::realtime::{Controller, Handling, KeyEvent};
use tb_engine::versus::{Match, MatchEvent, Strategy};
use tb_engine::zenith::{LockState, Wound, ZenithState, FLOOR_DISTANCE};
use tb_engine::{scoring, Board, Mode, Objective, Piece, PieceState, RuleConfig, Spin};

use std::sync::Arc;

use crate::bots::{BotSeat, BotSpec, KeyName, Kill, LetGo, Move};

/// `seats[i].kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SeatKind {
    Human,
    Bot,
}

/// One entry of `match_new.seats`, as the request gives it.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatSpec {
    pub kind: SeatKind,
    /// Human seats: the player's handling (clamped as TETR.IO does; room handling overrides das / arr / sdf).
    #[serde(default)]
    pub handling: Option<Handling>,
    #[serde(default)]
    pub name: Option<String>,
    /// Bot seats: a level name (`info.levels`, or one `bot_config` added) or a whole `Profile` object.
    #[serde(default)]
    pub profile: Option<Value>,
    /// Bot seats: a weight-set key (`bot_config`) or a `Weights` object (missing fields take their defaults).
    #[serde(default)]
    pub weights: Option<Value>,
    /// Bot seats: pieces per second (replaces the profile's; `match_run` locks every `tb_bot::frames_per_piece(pps)` frames).
    #[serde(default)]
    pub pps: Option<f32>,
}

/// A seat ready to play (`match_new` resolved its profile and weights).
pub struct SeatSetup {
    pub name: Option<String>,
    pub player: Player,
}

pub enum Player {
    Human(Handling),
    Bot(Box<BotSpec>),
}

/// One entry of `match_tick.inputs`: the key events of this frame for a human seat.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub seat: usize,
    #[serde(default)]
    pub events: Vec<KeyEvent>,
}

/// One entry of `match_tick.strategy`.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyChange {
    pub seat: usize,
    pub strategy: Strategy,
}

#[derive(Clone, Debug, Serialize)]
pub struct Rejected {
    pub seat: usize,
    pub reason: String,
}

/// What drives a seat.
pub enum Driver {
    Human(Box<Controller>),
    Bot(Box<BotSeat>),
}

/// The last lock that cleared lines, spun or cleared the board (for the clear text).
#[derive(Clone, Debug, Serialize)]
pub struct Clear {
    /// "T-SPIN DOUBLE", "MINI S-SPIN", "QUAD", … named after `scored_lines` (the all clear is the separate
    /// `all_clear` flag).
    pub text: String,
    pub piece: Piece,
    /// Lines cleared.
    pub lines: u8,
    /// The line count the clear is scored with (`LockResult::scored_lines`: a Quick Play five-line clear is a quad,
    /// an All-Spin reversed clear without a spin a single).
    pub scored_lines: u8,
    pub spin: Spin,
    pub all_clear: bool,
    /// Client counters after the lock (`btb`, `combo`; 0 = none).
    pub b2b: i16,
    pub combo: i16,
    /// Surge released by this lock.
    pub surge: u16,
    /// Lines sent by this lock (after cancelling).
    pub sent: u32,
    /// Lock frame.
    pub frame: u32,
}

struct Seat {
    kind: SeatKind,
    name: Option<String>,
    driver: Driver,
    clear: Option<Clear>,
    /// Attack lines routed to this seat (`MatchEvent::Attack.to`).
    received: u32,
    /// Frame the seat left play (stats stop there).
    ended: Option<u32>,
}

/// One frame's result besides the snapshot.
pub struct Tick {
    pub events: Vec<MatchEvent>,
    pub rejected: Vec<Rejected>,
}

/// Where the bot seats' moves come from in a frame.
enum Bots<'a> {
    /// `match_tick.moves`.
    Given(&'a [Move]),
    /// The in-instance drivers (`match_run`).
    Driven,
}

/// A match and its seat drivers.
pub struct World {
    m: Match,
    rules: Arc<RuleConfig>,
    seats: Vec<Seat>,
    /// `match_new.events`: return the MatchEvents with every tick (they are always recorded for the stats).
    events: bool,
}

impl World {
    /// `rules` must be valid and `seats` within `1..=versus::MAX_PLAYERS` (the caller checks both). Bot seat `p`'s
    /// bot is seeded with `tb_bot::bot_seed(seed, p)`.
    pub fn new(rules: RuleConfig, seed: u32, seats: Vec<SeatSetup>, events: bool) -> World {
        let rules = Arc::new(rules);
        let mut m = Match::new(Arc::clone(&rules), seats.len(), seed);
        m.record_events(true);
        let seats = seats
            .into_iter()
            .enumerate()
            .map(|(p, s)| {
                let (kind, driver) = match s.player {
                    Player::Human(h) => (
                        SeatKind::Human,
                        Driver::Human(Box::new(Controller::new(&rules, h))),
                    ),
                    Player::Bot(spec) => (
                        SeatKind::Bot,
                        Driver::Bot(Box::new(BotSeat::new(*spec, tb_bot::bot_seed(seed, p)))),
                    ),
                };
                Seat {
                    kind,
                    name: s.name,
                    driver,
                    clear: None,
                    received: 0,
                    ended: None,
                }
            })
            .collect();
        World {
            m,
            rules,
            seats,
            events,
        }
    }

    /// The match (read-only: native drivers and tests).
    pub fn game_match(&self) -> &Match {
        &self.m
    }

    /// The Controller of a human seat.
    pub fn controller(&self, seat: usize) -> Option<&Controller> {
        match &self.seats.get(seat)?.driver {
            Driver::Human(c) => Some(c.as_ref()),
            Driver::Bot(_) => None,
        }
    }

    fn bot(&mut self, seat: usize) -> Result<&mut BotSeat, String> {
        let n = self.seats.len();
        match self.seats.get_mut(seat).map(|s| &mut s.driver) {
            Some(Driver::Bot(b)) => Ok(b),
            Some(Driver::Human(_)) => Err(format!("seat {seat} is not a bot seat")),
            None => Err(format!(
                "seat {seat} is out of range (allowed: 0..={})",
                n - 1
            )),
        }
    }

    /// Checks the whole request before anything changes.
    fn check(
        &self,
        inputs: &[Input],
        strategy: &[StrategyChange],
        moves: &[Move],
    ) -> Result<(), String> {
        if self.m.finished() {
            return Err(format!("the match is finished (frame {})", self.m.frame()));
        }
        let n = self.seats.len();
        let range = |what: String, seat: usize| {
            if seat >= n {
                Err(format!(
                    "{what}.seat: {seat} is out of range (allowed: 0..={})",
                    n - 1
                ))
            } else {
                Ok(())
            }
        };
        let mut seen = vec![false; n];
        for (i, inp) in inputs.iter().enumerate() {
            range(format!("inputs[{i}]"), inp.seat)?;
            if std::mem::replace(&mut seen[inp.seat], true) {
                return Err(format!("inputs[{i}].seat: seat {} appears twice", inp.seat));
            }
            if self.seats[inp.seat].kind != SeatKind::Human {
                return Err(format!("inputs[{i}].seat: seat {} is a bot seat", inp.seat));
            }
            for (j, e) in inp.events.iter().enumerate() {
                if !(0.0..1.0).contains(&e.subframe) {
                    return Err(format!(
                        "inputs[{i}].events[{j}].subframe: {} is out of range (allowed: 0 <= subframe < 1)",
                        e.subframe
                    ));
                }
            }
        }
        let mut seen = vec![false; n];
        for (i, mv) in moves.iter().enumerate() {
            range(format!("moves[{i}]"), mv.seat)?;
            if std::mem::replace(&mut seen[mv.seat], true) {
                return Err(format!("moves[{i}].seat: seat {} appears twice", mv.seat));
            }
            if self.seats[mv.seat].kind != SeatKind::Bot {
                return Err(format!(
                    "moves[{i}].seat: seat {} is not a bot seat",
                    mv.seat
                ));
            }
        }
        for (i, s) in strategy.iter().enumerate() {
            range(format!("strategy[{i}]"), s.seat)?;
        }
        Ok(())
    }

    /// Advances exactly one frame (see the module documentation for the order). Inputs of seats out of play are
    /// ignored; a bot move that cannot be played is reported in `rejected` (the seat stays in `needs_move`). Nothing
    /// changes on an error.
    pub fn tick(
        &mut self,
        inputs: &[Input],
        strategy: &[StrategyChange],
        moves: &[Move],
    ) -> Result<Tick, String> {
        self.check(inputs, strategy, moves)?;
        Ok(self.step(inputs, strategy, Bots::Given(moves)))
    }

    /// `match_run`: up to `max_frames` frames with every bot seat played by its in-instance driver at `nodes` child
    /// evaluations per search (None: each profile's own budget; time-bound profiles need one), human seats without
    /// keys. Stops early when the match is finished.
    pub fn run(&mut self, max_frames: u32, nodes: Option<u32>) -> Result<(), String> {
        for (p, s) in self.seats.iter_mut().enumerate() {
            if let Driver::Bot(b) = &mut s.driver {
                b.prepare(&self.rules, p, nodes)?;
                b.clear_shown();
            }
        }
        let end = self.m.frame().saturating_add(max_frames);
        while !self.m.finished() && self.m.frame() < end {
            self.step(&[], &[], Bots::Driven);
        }
        Ok(())
    }

    /// Bot seats that are in play with a piece out: they need a move (`match_tick.needs_move`).
    pub fn needs_move(&self) -> Vec<usize> {
        (0..self.seats.len())
            .filter(|&p| {
                self.seats[p].kind == SeatKind::Bot
                    && self.m.alive(p)
                    && self.m.game(p).current().is_some()
            })
            .collect()
    }

    /// `observe`: the TBP `start` message for bot seat `seat`'s worker (`bots::BotSeat::observe`).
    pub fn observe(&mut self, seat: usize, frame: Option<u32>) -> Result<Value, String> {
        self.bot(seat)?;
        if !self.m.alive(seat) || self.m.game(seat).current().is_none() {
            return Err(format!("seat {seat} has no piece in play"));
        }
        let Driver::Bot(b) = &mut self.seats[seat].driver else {
            unreachable!("checked by bot()")
        };
        b.observe(&self.m, seat, frame)
    }

    /// `show_keys`: bot seat `seat`'s next move drawn key by key (`bots::BotSeat::show_keys`). Returns the cells of
    /// the piece after each key.
    pub fn show_keys(
        &mut self,
        seat: usize,
        inputs: &[KeyName],
        at: &[u32],
    ) -> Result<Vec<Vec<i8>>, String> {
        self.bot(seat)?;
        let Driver::Bot(b) = &mut self.seats[seat].driver else {
            unreachable!("checked by bot()")
        };
        let g = self.m.game(seat);
        let steps = b.show_keys(g, inputs, at)?;
        Ok(steps.into_iter().map(|s| cell_list(g.rules(), s)).collect())
    }

    /// `tbp_rules`: the TBP `rules` message for bot seat `seat`'s worker.
    pub fn tbp_rules(&mut self, seat: usize) -> Result<Value, String> {
        let rules = Arc::clone(&self.rules);
        Ok(self.bot(seat)?.tbp_rules(&rules))
    }

    fn step(&mut self, inputs: &[Input], strategy: &[StrategyChange], bots: Bots) -> Tick {
        let f = self.m.frame();
        let mut rejected = Vec::new();
        for s in strategy {
            if !self.m.set_strategy(s.seat, s.strategy) {
                rejected.push(Rejected {
                    seat: s.seat,
                    reason: self.strategy_refusal(s.seat, s.strategy),
                });
            }
        }
        // match_run: every due bot observes frame F before any of them moves (`tb_bot::act_due`)
        let thoughts: Vec<_> = match bots {
            Bots::Driven => self
                .seats
                .iter_mut()
                .map(|seat| match &mut seat.driver {
                    Driver::Bot(b) => b.think(&self.m, f),
                    Driver::Human(_) => None,
                })
                .collect(),
            Bots::Given(_) => Vec::new(),
        };
        for (p, seat) in self.seats.iter_mut().enumerate() {
            let Driver::Bot(b) = &mut seat.driver else {
                continue;
            };
            let res = match bots {
                Bots::Driven => thoughts[p]
                    .as_ref()
                    .and_then(|s| b.drive(&mut self.m, f, s)),
                Bots::Given(moves) => match moves.iter().find(|mv| mv.seat == p) {
                    Some(mv) if self.m.alive(p) => match b.play(&mut self.m, &self.rules, p, mv) {
                        Ok(r) => Some(r),
                        Err(reason) => {
                            rejected.push(Rejected { seat: p, reason });
                            None
                        }
                    },
                    _ => None,
                },
            };
            if let Some(r) = res {
                note_lock(&mut seat.clear, &r, f);
            }
        }
        self.m.deliver_next_frame();
        let mut keys: Vec<&[KeyEvent]> = vec![&[]; self.seats.len()];
        for inp in inputs {
            keys[inp.seat] = &inp.events;
        }
        for (p, seat) in self.seats.iter_mut().enumerate() {
            if !self.m.alive(p) {
                continue;
            }
            if let Driver::Human(ctl) = &mut seat.driver {
                let mut req = ctl.tick(self.m.game_mut(p), keys[p]);
                while let Some(q) = req {
                    let res = self.m.lock_unchecked(p, q);
                    note_lock(&mut seat.clear, &res, q.frame);
                    ctl.after_lock(self.m.game(p), &res);
                    if !self.m.alive(p) {
                        break;
                    }
                    req = ctl.resume(self.m.game_mut(p));
                }
                // Time is up while the piece falls: the rows it was soft-dropped count, as the client scored them
                // when they fell (the engine does at a lock that no longer comes), before the scores are compared.
                if matches!(self.m.game(p).outcome(), Some(Outcome::Cleared { .. })) {
                    let rows = ctl.pending_soft_rows();
                    self.m.game_mut(p).credit_drops(rows, 0);
                }
            }
        }
        self.m.advance_to(f + 1);
        let events = self.m.events();
        for e in &events {
            if let MatchEvent::Attack { to, amount, .. } = *e {
                self.seats[to as usize].received += amount as u32;
            }
        }
        for (p, seat) in self.seats.iter_mut().enumerate() {
            if seat.ended.is_none() {
                seat.ended = match self.m.game(p).outcome() {
                    Some(Outcome::Cleared { frame }) => Some(frame),
                    Some(Outcome::ToppedOut) => Some(f),
                    None => None,
                };
            }
            if let Driver::Bot(b) = &mut seat.driver {
                b.settle_shown(self.m.game(p), f + 1);
            }
        }
        Tick {
            events: if self.events { events } else { Vec::new() },
            rejected,
        }
    }

    /// Why `Match::set_strategy` refused (its conditions, checked in its order).
    fn strategy_refusal(&self, p: usize, s: Strategy) -> String {
        let m = &self.m;
        if m.rules().mode == Mode::Solo || m.players() == 1 {
            return "no targeting in a solo match".into();
        }
        if m.rules().mode == Mode::QuickPlay {
            return "no targeting strategies in Quick Play (each attack draws its own target)"
                .into();
        }
        if !m.alive(p) {
            return "the seat is out of play".into();
        }
        if let Strategy::Manual(i) = s {
            if !m.rules().manual_targeting {
                return "manual targeting is not allowed by the rules".into();
            }
            if i as usize >= m.players() || i as usize == p {
                return format!("manual target {i} is not another seat");
            }
        }
        format!(
            "strategy changes are refused for {} frames after the last one",
            tb_engine::versus::STRATEGY_COOLDOWN
        )
    }

    pub fn snapshot(&self) -> Snapshot<'_> {
        let m = &self.m;
        let rules = m.rules();
        Snapshot {
            frame: m.frame(),
            width: rules.board_width,
            height: rules.board_height,
            finished: m.finished(),
            winner: m.winner(),
            seats: self
                .seats
                .iter()
                .enumerate()
                .map(|(p, s)| self.seat_view(p, s))
                .collect(),
        }
    }

    fn seat_view<'a>(&'a self, p: usize, seat: &'a Seat) -> SeatView<'a> {
        let m = &self.m;
        let g = m.game(p);
        let rules = g.rules();
        let alive = m.alive(p);
        let frames = seat.ended.unwrap_or(m.frame());
        // a bot places its piece at once when its move is due: until then it waits at its spawn position, or is drawn
        // where the keys shown so far have moved it
        let shown = match &seat.driver {
            Driver::Bot(b) if alive => b.shown(m.frame()),
            _ => None,
        };
        let held = shown.and_then(|(_, h)| h);
        let piece = match &seat.driver {
            Driver::Human(ctl) => ctl.piece().filter(|_| alive).map(|f| {
                let lock_time = g.lock_delay().max(1.0);
                PieceView {
                    piece: f.state.piece,
                    cells: cell_list(rules, f.state),
                    ghost: cell_list(rules, ctl.ghost(g).unwrap_or(f.state)),
                    lock: (f.locking / lock_time).clamp(0.0, 1.0),
                    resets_left: rules.lock_resets.saturating_sub(f.lock_resets),
                    spin: f.spin,
                }
            }),
            Driver::Bot(_) => shown
                .map(|(s, _)| s)
                .or(g.current())
                .filter(|_| alive)
                .map(|s| PieceView {
                    piece: s.piece,
                    cells: cell_list(rules, s),
                    ghost: cell_list(rules, drop_to_floor(g.board(), rules, s)),
                    lock: 0.0,
                    resets_left: rules.lock_resets,
                    spin: Spin::None,
                }),
        };
        let segments = g.garbage().segments();
        let entering = (g.garbage().entering().len() + g.garbage().delayed().count()) as u32;
        let ready: u32 = segments
            .iter()
            .filter(|s| s.is_ready() && !s.shielded)
            .map(|s| s.amount as u32)
            .sum();
        let incoming = ready.min(g.garbage_cap()) + entering;
        let room = g.board().height().saturating_sub(g.board().stack_height()) as u32;
        let cs = g.combo_state();
        // The client scores soft-dropped rows as they fall, the engine at the lock.
        let pending_score = match &seat.driver {
            Driver::Human(ctl) if alive => scoring::SOFT_DROP * ctl.pending_soft_rows() as u64,
            _ => 0,
        };
        SeatView {
            kind: seat.kind,
            name: seat.name.as_deref(),
            alive,
            rank: m.rank(p),
            ko_by: m.killer(p),
            outcome: g.outcome().map(|o| match o {
                Outcome::Cleared { .. } => "cleared",
                Outcome::ToppedOut => "topped_out",
            }),
            paused: g.is_paused(),
            stock: g.stock(),
            board: board_rows(g),
            piece,
            hold: held.map_or(g.hold_piece(), |h| h.hold),
            hold_locked: held.map_or(g.current().is_some() && rules.hold && !g.can_hold(), |h| {
                h.locked
            }),
            queue: held.map_or(g.preview(), |h| &h.queue),
            garbage: segments
                .iter()
                .map(|s| SegmentView {
                    amount: s.amount,
                    status: if !s.active {
                        "travelling"
                    } else {
                        match s.status {
                            SegmentStatus::Sleeping | SegmentStatus::Caution => "caution",
                            SegmentStatus::Danger => "danger",
                            SegmentStatus::Spawn => "ready",
                        }
                    },
                    shielded: s.shielded,
                    sender: s.sender,
                })
                .collect(),
            entering,
            lethal: alive && incoming > 0 && incoming >= room,
            b2b: cs.b2b + 1,
            combo: cs.combo + 1,
            blighted: cs.blighted,
            surge: (g.surge_power() as f64 * g.multiplier()).floor() as u32,
            stats: Stats {
                pieces: g.pieces(),
                lines: g.lines(),
                sent: g.sent_total(),
                attack: g.attack_total(),
                received: seat.received,
                tanked: g.tanked(),
                garbage_cleared: g.garbage_cleared(),
                score: g.score() + pending_score,
                apm: scoring::apm(g.attack_total(), frames),
                pps: scoring::pps(g.pieces(), frames),
                vs: scoring::vs(g.attack_total(), g.garbage_cleared(), g.pieces(), frames),
            },
            objective: match rules.objective {
                Objective::None => None,
                Objective::Lines(n) => Some(ObjectiveView {
                    kind: "lines",
                    target: n,
                    left: n.saturating_sub(g.lines()),
                }),
                Objective::Timed { frames: n } => Some(ObjectiveView {
                    kind: "timed",
                    target: n,
                    left: n.saturating_sub(frames),
                }),
            },
            level: {
                let (lines, needed) = g.level_progress();
                LevelView {
                    level: g.level(),
                    lines,
                    needed,
                }
            },
            zen: rules.zen.map(|_| ZenView {
                level: g.zen_level(),
                progress: g.zen_progress(),
            }),
            zenith: m.zenith(p).map(|z| zenith_view(z, g)),
            strategy: m.strategy(p),
            targets: m.targets(p),
            targeted_by: m.targeted_by(p),
            clear: seat.clear.as_ref(),
            kill: match &seat.driver {
                Driver::Bot(b) => b.kill,
                Driver::Human(_) => None,
            },
            missed: match &seat.driver {
                Driver::Bot(b) => b.missed.as_ref(),
                Driver::Human(_) => None,
            },
        }
    }
}

/// Records `res` as the seat's last clear if it cleared lines, spun or cleared the board.
fn note_lock(slot: &mut Option<Clear>, res: &LockResult, frame: u32) {
    if res.lines == 0 && res.spin == Spin::None && !res.pc {
        return;
    }
    const NAMES: [&str; 5] = ["", "SINGLE", "DOUBLE", "TRIPLE", "QUAD"];
    let lines = NAMES
        .get(res.scored_lines as usize)
        .map_or_else(|| format!("{} LINES", res.scored_lines), |s| s.to_string());
    let name = piece_name(res.piece);
    let spin = match res.spin {
        Spin::None => String::new(),
        Spin::Mini => format!("MINI {name}-SPIN"),
        Spin::Full => format!("{name}-SPIN"),
    };
    let text = [spin, lines]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    *slot = Some(Clear {
        text,
        piece: res.piece,
        lines: res.lines,
        scored_lines: res.scored_lines,
        spin: res.spin,
        all_clear: res.pc,
        b2b: res.b2b + 1,
        combo: res.combo + 1,
        surge: res.surge,
        sent: res.sent.total(),
        frame,
    });
}

/// Board cells as `[x0, y0, x1, y1, …]` (y = 0 is the bottom row): one pair per cell of the piece.
fn cell_list(rules: &RuleConfig, s: PieceState) -> Vec<i8> {
    cells(rules.kickset, s.piece, s.rot)
        .iter()
        .flat_map(|&(dx, dy)| [s.x + dx, s.y + dy])
        .collect()
}

/// The piece's serde name ("T", "I5").
pub fn piece_name(p: Piece) -> String {
    serde_json::to_value(p)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// The colour a piece's cells have on the board: its own, the I's for the I5 (as `Game::lock` stores them).
pub fn color(p: Piece) -> Piece {
    match p {
        Piece::I5 => Piece::I,
        p => p,
    }
}

/// Rows bottom-up (index = board y): the visible rows plus the buffer rows up to the highest cell; one char per
/// cell: the piece letter, `G` garbage, `U` unclearable (a Quick Play fatigue row, or a closed wound row), `W` the
/// cells of a closed wound row that open when its countdown ends, `.` empty.
fn board_rows(g: &Game) -> Vec<String> {
    let wounds = g.zenith().map_or(&[][..], LockState::wounds);
    rows(g.board(), |x, y| g.cell_kind(x, y), wounds)
}

/// `board_rows` from the board, its cell kinds and the wound list (bottom-up, one per closed wound row: the
/// unclearable rows that are not perma, as `zenith::LockState` keeps them).
fn rows(b: &Board, kind: impl Fn(usize, usize) -> u8, wounds: &[Wound]) -> Vec<String> {
    let unclearable = b.unclearable_rows();
    let wound_rows = unclearable & !b.perma_rows();
    let mut next_wound = wounds.iter();
    let mut out = Vec::new();
    for y in 0..b.height().max(b.stack_height()) {
        let holes = match wound_rows >> y & 1 {
            0 => 0,
            _ => next_wound.next().map_or(0, |w| w.holes),
        };
        let row = (0..b.width())
            .map(|x| match kind(x, y) {
                0 => '.',
                _ if holes >> x & 1 != 0 => 'W',
                _ if unclearable >> y & 1 != 0 => 'U',
                k @ 1..=7 => Piece::from_index(k as usize - 1).map_or('?', Piece::to_char),
                _ => 'G',
            })
            .collect();
        out.push(row);
    }
    out
}

/// What the Quick Play HUD shows of a seat's run.
fn zenith_view(z: &ZenithState, g: &Game) -> ZenithView {
    // The client shows the climb speed `rank + climb_points / (4·rank)`: whole rank and progress to the next one.
    let speed = z.rank();
    let floor = z.floor().max(1);
    let next = FLOOR_DISTANCE[floor as usize];
    ZenithView {
        altitude: z.altitude(),
        floor,
        floor_start: FLOOR_DISTANCE[floor as usize - 1],
        next_floor: next.is_finite().then_some(next),
        rank: speed.floor() as u32,
        progress: speed - speed.floor(),
        bonus: z.bonus_remaining(),
        targeting_factor: z.targeting_factor(),
        danger: z.danger(),
        grace: z.grace(),
        receive_multiplier: z.receive_multiplier(),
        windup: z
            .windup_parts()
            .into_iter()
            .map(|(frame, lines)| WindupView { frame, lines })
            .collect(),
        wounds: g
            .zenith()
            .map_or(&[][..], LockState::wounds)
            .iter()
            .map(|w| w.clears_left)
            .collect(),
    }
}

/// Everything a renderer reads. Every seat object has every key (null when it does not apply).
#[derive(Serialize)]
pub struct Snapshot<'a> {
    pub frame: u32,
    pub width: u8,
    pub height: u8,
    pub finished: bool,
    pub winner: Option<usize>,
    seats: Vec<SeatView<'a>>,
}

#[derive(Serialize)]
struct SeatView<'a> {
    kind: SeatKind,
    name: Option<&'a str>,
    alive: bool,
    rank: Option<u8>,
    ko_by: Option<u8>,
    outcome: Option<&'static str>,
    /// A life was lost; the revive is pending.
    paused: bool,
    stock: u8,
    board: Vec<String>,
    piece: Option<PieceView>,
    hold: Option<Piece>,
    hold_locked: bool,
    queue: &'a [Piece],
    garbage: Vec<SegmentView>,
    entering: u32,
    lethal: bool,
    b2b: i16,
    combo: i16,
    blighted: bool,
    surge: u32,
    stats: Stats,
    objective: Option<ObjectiveView>,
    level: LevelView,
    zen: Option<ZenView>,
    zenith: Option<ZenithView>,
    strategy: Strategy,
    targets: &'a [u8],
    targeted_by: u8,
    clear: Option<&'a Clear>,
    /// Bot seats: the kill check of the last move's search (null before the first move and for human seats).
    kill: Option<Kill>,
    /// Bot seats: what it let go on purpose, over `match_tick`'s moves (null before the first).
    missed: Option<&'a LetGo>,
}

#[derive(Serialize)]
struct PieceView {
    piece: Piece,
    cells: Vec<i8>,
    ghost: Vec<i8>,
    /// Lock delay used, 0..=1.
    lock: f64,
    resets_left: u8,
    spin: Spin,
}

#[derive(Serialize)]
struct SegmentView {
    amount: u16,
    status: &'static str,
    shielded: bool,
    sender: u8,
}

#[derive(Serialize)]
struct Stats {
    pieces: u32,
    lines: u32,
    sent: u32,
    attack: u32,
    received: u32,
    tanked: u32,
    garbage_cleared: u32,
    score: u64,
    apm: f64,
    pps: f64,
    vs: f64,
}

#[derive(Serialize)]
struct ObjectiveView {
    kind: &'static str,
    target: u32,
    left: u32,
}

#[derive(Serialize)]
struct LevelView {
    level: u32,
    lines: u32,
    needed: u32,
}

#[derive(Serialize)]
struct ZenView {
    level: u32,
    progress: f64,
}

/// One Quick Play run (`versus::Match::zenith`).
#[derive(Serialize)]
struct ZenithView {
    /// Metres.
    altitude: f64,
    /// 1..=10 (the engine's floor; 1 before the first frame).
    floor: u8,
    /// Altitude where this floor starts and where the next one starts (null on floor 10).
    floor_start: f64,
    next_floor: Option<f64>,
    /// Climb speed: whole rank and the progress to the next one (0..1).
    rank: u32,
    progress: f64,
    /// Bonus altitude still to be climbed.
    bonus: f64,
    targeting_factor: f64,
    /// The stack reaches the top five rows (targeting factor −1.5).
    danger: bool,
    /// Targeting grace (0..=18).
    grace: u32,
    /// Receive multiplier now (fatigue raises it).
    receive_multiplier: f64,
    /// Windup parts not in the garbage queue yet.
    windup: Vec<WindupView>,
    /// Clears left before each closed wound row opens, bottom-up (its `W` cells).
    wounds: Vec<i32>,
}

#[derive(Serialize)]
struct WindupView {
    frame: u32,
    lines: u16,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclearable_and_wound_rows_have_their_own_cell_kinds() {
        let mut b = Board::new(4, 4);
        // bottom-up: a fatigue row, a closed wound row with holes at x = 1 and 2, an ordinary garbage row
        b.insert_unclearable_row(true);
        b.insert_unclearable_row(false);
        b.insert_garbage_row(0b0001);
        let kind = |x: usize, y: usize| match (x, y) {
            (0, 2) => 0,
            (_, 0..=2) => tb_engine::game::GARBAGE_KIND,
            _ => 0,
        };
        let wounds = [Wound {
            holes: 0b0110,
            clears_left: 3,
        }];
        assert_eq!(rows(&b, kind, &wounds), ["UUUU", "UWWU", ".GGG", "...."]);
        // a wound row the list does not (yet) know shows as unclearable
        assert_eq!(rows(&b, kind, &[]), ["UUUU", "UUUU", ".GGG", "...."]);
    }

    /// Garbage that enters while the keys of a move are shown: the piece stays where it was shown last (the keys were
    /// found for another board), or is drawn where it is once the garbage has reached it.
    #[test]
    fn garbage_that_enters_stops_the_shown_piece() {
        for (first, stays) in [(KeyName::Left, true), (KeyName::HardDrop, false)] {
            let mut rules = tb_engine::presets::preset("tetra-league-s2").unwrap();
            rules.garbage.entry = tb_engine::GarbageEntry::Continuous;
            rules.garbage.speed = 1;
            let spec = BotSpec {
                profile: *tb_bot::Profiles::builtin().get("easy").unwrap(),
                weights: tb_bot::Weights::default(),
            };
            let seat = SeatSetup {
                name: None,
                player: Player::Bot(Box::new(spec)),
            };
            let mut w = World::new(rules, 5, vec![seat], false);
            w.m.game_mut(0).receive_garbage(4, 1, 0);
            for _ in 0..2 {
                w.tick(&[], &[], &[]).unwrap();
            }
            // the lock tanks the four lines, which then rise one by one under the next piece
            let g = w.m.game(0);
            let floor = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
            let location = tb_bot::tbp::to_location(g.rules().kickset, floor);
            let mv =
                serde_json::json!({"seat": 0, "placement": {"location": location, "spin": "none"}});
            let t = w
                .tick(&[], &[], &[serde_json::from_value(mv).unwrap()])
                .unwrap();
            assert!(t.rejected.is_empty(), "{:?}", t.rejected);
            let cells = |w: &World| w.seat_view(0, &w.seats[0]).piece.unwrap().cells;
            let rows = |w: &World| tb_bot::garbage_rows(w.m.game(0));
            let (f, spawn, before) = (w.m.frame(), cells(&w), rows(&w));
            assert!(before < 4);
            let steps = w
                .show_keys(0, &[first, KeyName::Right], &[f, f + 600])
                .unwrap();
            while rows(&w) == before {
                w.tick(&[], &[], &[]).unwrap();
                assert!(w.m.frame() < f + 600);
            }
            assert_ne!(steps[0], spawn);
            while w.m.frame() < f + 700 {
                w.tick(&[], &[], &[]).unwrap();
            }
            assert_eq!(rows(&w), 4);
            // (the second key is never shown)
            assert_eq!(cells(&w), if stays { &steps[0] } else { &spawn }.clone());
        }
    }
}
