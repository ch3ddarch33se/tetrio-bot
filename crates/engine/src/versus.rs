//! N-player matches (1..=99 seats on the same piece seed), frame-based and deterministic: attack routing to the
//! targets, passthrough delivery, targeting strategies, KO credit, ranks and an optional event log.
// src: TETR.IO client (tetrio.js 2026-12) attack manager Offence (NOTES.md §2.7), targeting manager `de` (SetStrategy,
// UpdateStrategy, Update, SetTargets, AddEnemy, RemoveEnemy, RemovePlayer; NOTES.md §2.7), passthrough (NOTES.md §2.7).
// The server picks targets; its weights are unknown and decided here (NOTES.md §2.7). Quick Play seats also run a
// `zenith::ZenithState` every frame (NOTES.md §2.9).

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::config::{Mode, Objective, Passthrough, RuleConfig, ZenithMod};
use crate::game::{Game, LockResult, Outcome};
use crate::movegen::{self, GenOpts, Input, Placement};
use crate::movement::{drop_to_floor, try_down, try_rotate, try_shift, RotDir};
use crate::piece::{PieceState, Spin};
use crate::realtime::LockRequest;
use crate::rng::TetrioRng;
use crate::zenith::ZenithState;

/// Most seats in a match.
pub const MAX_PLAYERS: usize = 99;

/// Frames between automatic target re-rolls.
// src: TETR.IO client UpdateStrategy (`interval = frame + 300`), Update (`frame === interval`) (NOTES.md §2.7)
pub(crate) const RETARGET_FRAMES: u32 = 300;

/// Frames after a strategy change before the next one is accepted.
// src: TETR.IO client SetStrategy (`laststrategychange = frame + 30`) (NOTES.md §2.7)
pub const STRATEGY_COOLDOWN: u32 = 30;

/// Salt of the targeting RNG seed (the piece and garbage RNGs use the match seed itself).
const TARGET_SALT: u32 = 0x9E37_79B9;

/// Most targeting notifications one change may trigger (new_payback chains); see NOTES.md §2.7.
const NOTICE_BUDGET: usize = 64;

/// Targeting strategy (TETR.IO EVEN / ELIMINATION / RANDOM / PAYBACK / MANUAL).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    #[default]
    Even,
    #[serde(rename = "elims")]
    Eliminations,
    Random,
    Payback,
    /// Target this seat (only with `rules.manual_targeting`).
    Manual(u8),
}

/// Why `Match::lock` refused a placement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveError {
    /// No current piece: ARE, a pending revive, or the seat's game is over.
    NoPiece,
    /// No placement `movegen::generate_with_spin` finds for the current piece (with the match's gravity and the
    /// spin of its initial rotation, `Match::lock`) has the same cells and spin.
    Illegal,
    /// `hard = true` while the rules forbid hard drop (`allow_hard_drop` false).
    HardDrop,
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MoveError::NoPiece => "no current piece",
            MoveError::Illegal => "placement not reachable for the current piece",
            MoveError::HardDrop => "hard drop is disabled by the rules (allow_hard_drop is false)",
        })
    }
}

impl std::error::Error for MoveError {}

/// What happened, for a UI. Recorded only while `record_events(true)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum MatchEvent {
    /// An outgoing chunk sent to one target at `frame`.
    Attack {
        from: u8,
        to: u8,
        amount: u16,
        frame: u32,
    },
    /// Lines taken from the player's pending garbage (instant, continuous and delayed entry alike).
    Tank {
        player: u8,
        lines: u32,
    },
    /// A player topped out; `by` = sender of the last attack that arrived for it (`Match::killer`).
    Ko {
        victim: u8,
        by: Option<u8>,
    },
    Target {
        player: u8,
        targets: Vec<u8>,
    },
    Finish {
        player: u8,
        rank: u8,
    },
}

#[derive(Clone, Debug)]
struct Seat {
    game: Game,
    strategy: Strategy,
    targets: Vec<u8>,
    /// Frame of the next automatic re-roll; it fires only when the match is exactly at that frame.
    interval: u32,
    /// No strategy change is accepted before this frame.
    cooldown_until: u32,
    /// `game.tanked()` already reported.
    tanked_seen: u32,
    /// Frame the seat left play (topped out or cleared the objective).
    out: Option<u32>,
    rank: Option<u8>,
    killer: Option<u8>,
}

/// What decides a match of two or more seats (`Match::rank`).
#[derive(Clone, Copy, PartialEq)]
enum Decider {
    /// The order the seats leave play in: clearing the objective is better the earlier, topping out the later.
    Order,
    /// Timed objective: the score when time is up; a top out ranks below every seat that played on.
    Score,
    /// Quick Play: the final altitude, then the later exit.
    Altitude,
}

/// An attack that is invisible until its travel ends ("consistent" / "full" passthrough).
#[derive(Clone, Copy, Debug)]
struct Flight {
    from: u8,
    to: u8,
    amount: u16,
    sent: u32,
    /// Quick Play: the sender's altitude when it was sent (TETR.IO `zthalt`).
    altitude: f64,
}

/// Largest chunk a Quick Play attack is sent in.
// src: TETR.IO client attack manager zenith branch (each sent amount split into chunks of <= 4 per target; NOTES.md
// §2.9)
const ZENITH_CHUNK: u16 = 4;

/// Weight floor of a Quick Play target pick.
const MIN_TARGET_WEIGHT: f64 = 0.25;

/// Fixed-capacity seat list for target picks (no allocation).
struct Picks {
    buf: [(u8, f64); MAX_PLAYERS],
    len: usize,
}

impl Picks {
    fn new() -> Self {
        Picks {
            buf: [(0, 0.0); MAX_PLAYERS],
            len: 0,
        }
    }

    fn push(&mut self, seat: usize, weight: f64) {
        self.buf[self.len] = (seat as u8, weight);
        self.len += 1;
    }

    fn seats(&self) -> impl Iterator<Item = u8> + '_ {
        self.buf[..self.len].iter().map(|&(s, _)| s)
    }
}

/// A match of 1..=99 seats; every seat gets the same seed (same pieces, same garbage RNG). Clone it to fork.
#[derive(Clone, Debug)]
pub struct Match {
    rules: Arc<RuleConfig>,
    seats: Vec<Seat>,
    frame: u32,
    in_flight: Vec<Flight>,
    rng: TetrioRng,
    /// Next rank handed to a seat that clears its objective or survives; to a seat that tops out.
    top_rank: u8,
    bottom_rank: u8,
    /// None while event recording is off.
    events: Option<Vec<MatchEvent>>,
    /// Reused by `lock`.
    placements: Vec<Placement>,
    /// Pending targeting notifications `(seat, other, other now targets seat)`, processed by `settle`.
    notices: Vec<(u8, u8, bool)>,
    /// Quick Play: one run per seat (empty in other modes).
    zenith: Vec<ZenithState>,
}

impl Match {
    /// Every seat plays the same seed (TETR.IO). Targets are picked at frame 0. Event recording starts off.
    pub fn new(rules: Arc<RuleConfig>, players: usize, seed: u32) -> Self {
        assert!(
            (1..=MAX_PLAYERS).contains(&players),
            "players {players} out of range 1..={MAX_PLAYERS}"
        );
        let seats = (0..players)
            .map(|_| Seat {
                game: Game::new(Arc::clone(&rules), seed),
                strategy: Strategy::Even,
                targets: Vec::new(),
                interval: 0,
                cooldown_until: 0,
                tanked_seen: 0,
                out: None,
                rank: None,
                killer: None,
            })
            .collect();
        let zenith = if rules.mode == Mode::QuickPlay {
            (0..players).map(|_| ZenithState::new(&rules)).collect()
        } else {
            Vec::new()
        };
        let mut m = Match {
            rules,
            seats,
            frame: 0,
            in_flight: Vec::new(),
            rng: TetrioRng::new(seed ^ TARGET_SALT),
            top_rank: 1,
            bottom_rank: players as u8,
            events: None,
            placements: Vec::new(),
            notices: Vec::new(),
            zenith,
        };
        if m.strategies() {
            for p in 0..players {
                m.pick(p);
            }
            m.settle();
        }
        m
    }

    pub fn rules(&self) -> &RuleConfig {
        &self.rules
    }

    pub fn frame(&self) -> u32 {
        self.frame
    }

    pub fn players(&self) -> usize {
        self.seats.len()
    }

    pub fn game(&self, p: usize) -> &Game {
        &self.seats[p].game
    }

    /// For a realtime `Controller` driving seat `p` (`tick` / `resume` need the game). Locks must still go
    /// through `lock_unchecked` so the attack is routed.
    pub fn game_mut(&mut self, p: usize) -> &mut Game {
        &mut self.seats[p].game
    }

    /// Turns the event log on (empty) or off (discarded). Off by default: nothing is recorded or allocated.
    pub fn record_events(&mut self, on: bool) {
        match (on, self.events.is_some()) {
            (true, false) => self.events = Some(Vec::new()),
            (false, true) => self.events = None,
            _ => {}
        }
    }

    /// Drains the recorded events (empty while recording is off).
    pub fn events(&mut self) -> Vec<MatchEvent> {
        self.events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn emit(&mut self, e: MatchEvent) {
        if let Some(ev) = &mut self.events {
            ev.push(e);
        }
    }

    /// Solo (`Mode::Solo` or one seat): no targets and no attack routing.
    fn targeting(&self) -> bool {
        self.rules.mode != Mode::Solo && self.seats.len() > 1
    }

    /// Targets follow the strategies (every versus mode but Quick Play, where each attack picks its own target).
    fn strategies(&self) -> bool {
        self.targeting() && self.rules.mode != Mode::QuickPlay
    }

    /// Hash of the whole match state: every seat's `Game::full_hash` with its targeting state (strategy, targets,
    /// timers, rank, killer), the frame, the attacks in flight, the targeting RNG, the ranks still to hand out, the
    /// pending targeting notices and the Quick Play runs (altitude, floor, rank, climb, fatigue, …). Matches with
    /// equal full hashes play on identically under equal inputs (up to 64-bit collisions); event recording is left
    /// out. For checks and tests (it formats the whole match).
    pub fn full_hash(&self) -> u64 {
        let seats: Vec<_> = self
            .seats
            .iter()
            .map(|s| {
                let at = (
                    s.interval,
                    s.cooldown_until,
                    s.tanked_seen,
                    s.out,
                    s.rank,
                    s.killer,
                );
                (s.game.full_hash(), s.strategy, &s.targets, at)
            })
            .collect();
        crate::game::debug_digest(&(
            seats,
            self.frame,
            &self.in_flight,
            self.rng,
            (self.top_rank, self.bottom_rank),
            &self.notices,
            &self.zenith,
        ))
    }

    /// Seat `p`'s Quick Play run (None in other modes).
    pub fn zenith(&self, p: usize) -> Option<&ZenithState> {
        self.zenith.get(p)
    }

    /// Runs every frame up to `frame`, stopping at each frame where something happens: deliveries of attacks
    /// in flight are scheduled first, then every seat's game runs the frame (garbage, ARE, entry, objectives, the
    /// gravity grace of its fall), then seats that left play are ranked, then the targets due for a re-roll are
    /// picked. Quick Play steps every frame: after the games, each seat's run handles the chunks that arrived and
    /// its per-frame update.
    pub fn advance_to(&mut self, frame: u32) {
        while self.frame < frame {
            let f = if self.zenith.is_empty() {
                self.next_event().filter(|&f| f <= frame).unwrap_or(frame)
            } else {
                self.frame + 1
            };
            self.deliver_arrivals(f);
            for s in &mut self.seats {
                // A seat driven by a realtime Controller already ran this frame, its Fall included.
                let fall = s.game.frame() < f;
                s.game.advance_to(f);
                // The frame's Fall, which a match locking placements does not run otherwise: the gravity grace
                // runs down while a piece is in play (Quick Play sets it; the 20G checks read the effective
                // gravity).
                // src: TETR.IO client Fall (`glock > 0 && (glock -= e, …)`, after the frame's events and keys)
                if fall && s.game.current().is_some() {
                    s.game.lower_glock((f - self.frame) as f64);
                }
            }
            for (z, s) in self.zenith.iter_mut().zip(&mut self.seats) {
                z.frame(f, &mut s.game);
            }
            self.frame = f;
            self.after_change();
            self.retarget(f);
        }
    }

    /// Hands the attacks in flight that arrive at `frame() + 1` to their receivers now (consistent / full
    /// passthrough; a no-op otherwise). A seat driven by a realtime `Controller` runs frame `frame() + 1`'s game
    /// events inside its `tick`, before `advance_to(frame() + 1)`: call this before those ticks so the attack hits
    /// on time instead of one frame late (it is then visible, and cancellable, from the key events of `frame()` on).
    pub fn deliver_next_frame(&mut self) {
        self.deliver_arrivals(self.frame + 1);
    }

    /// The next frame after `frame()` with match or game work.
    fn next_event(&self) -> Option<u32> {
        let travel = self.flight_frames();
        let games = self.seats.iter().filter_map(|s| s.game.next_event());
        let flights = self.in_flight.iter().map(|f| f.sent + travel);
        let rerolls = self
            .seats
            .iter()
            .filter(|s| self.strategies() && s.interval > self.frame)
            .map(|s| s.interval);
        games
            .chain(flights)
            .chain(rerolls)
            .min()
            .map(|f| f.max(self.frame + 1))
    }

    pub fn hold(&mut self, p: usize) -> bool {
        self.seats[p].game.hold()
    }

    /// Locks seat `p`'s current piece at `placement` (as `movegen::generate_with_spin` lists it from `Game::current`
    /// and the spin of the piece's initial rotation, `Game::entry().rotation`, which is `movegen::generate`'s list
    /// when the piece made none; under any `GenOpts`: the placement is matched by its cells and spin, not by its
    /// canonical rotation) with `placement.spin`: the spin of the path's last rotation unless a shift followed it,
    /// or the initial rotation's for a path of only the final drop, kept by that drop (client Harddrop keeps it; a
    /// piece with a spin is grounded, so a soft drop to the floor does not move it either). The input path is
    /// `movegen::find_path_with_spin`'s from the same start (with the match's gravity: `GenOpts::twenty_g` when the
    /// effective gravity is 20G, no `no_soft_drop`); replaying it under the path contract (`movegen::Input`) credits
    /// what an executor sending it earns: the soft-drop score (+1 per row of `SoftDrop` / `SonicDrop`, a 20G
    /// `SonicDrop` included: the soft-drop key held while time passes) and the hard-drop score (+2 per row, from
    /// wherever the piece is, e.g. where a 20G rotation's kick left it); the 20G slams after the spawn and after
    /// shifts score nothing (the executor releases soft drop once a piece has landed, `movegen::Input`).
    /// `hard` = locked by hard drop, at `frame()`; else the piece is dropped by soft drop and locks by lock delay
    /// in the Fall of `frame() + 1` (see `Game::lock`): its final drop scores +1 per row and the seat's next lock
    /// should come at `frame() + 1` or later; `hard` is refused when the rules disable hard drop. The attack is
    /// routed to the targets.
    // src: TETR.IO client InputManager `case "hardDrop": if (!1 === allow_harddrop || 0 !== falling.safelock) return`
    // (without hard drop a piece only locks by lock delay)
    pub fn lock(
        &mut self,
        p: usize,
        placement: Placement,
        hard: bool,
    ) -> Result<LockResult, MoveError> {
        let game = &self.seats[p].game;
        let cur = game.current().ok_or(MoveError::NoPiece)?;
        let (board, rules) = (game.board(), game.rules());
        if hard && !rules.allow_hard_drop {
            return Err(MoveError::HardDrop);
        }
        // src: TETR.IO client Is20G (`GetEffectiveGravity() >= boardheight && gravitymay20g`), as `Game` spawns pieces
        let opts = GenOpts {
            twenty_g: rules.gravity_may_20g && game.effective_gravity() >= board.height() as f64,
            no_soft_drop: false,
        };
        // The piece carries the spin of its initial rotation (IRS), which push-ups keep.
        // src: TETR.IO client Next `0!==i.irs&&(this.Rotate(i.irs,!0),i.irs=0)` (_InternalRotate sets the spin),
        // PushUpFallingIfNeeded `t.falling.y-=1` (no flag change)
        let spin = game.entry().rotation.map_or(Spin::None, |(_, s)| s);
        movegen::generate_with_spin(board, rules, cur, spin, opts, &mut self.placements);
        // A listed state stands for its cells: the canonical rotation (the smallest one reached) depends on the
        // options the caller generated with, e.g. a rotation reached only by soft drop.
        let key = movegen::cell_key(rules, placement.state);
        let listed = self
            .placements
            .iter()
            .copied()
            .find(|p| p.spin == placement.spin && movegen::cell_key(rules, p.state) == key)
            .ok_or(MoveError::Illegal)?;
        let path = movegen::find_path_with_spin(board, rules, cur, spin, listed, opts)
            .expect("a generated placement has a path");
        let (state, soft_rows, hard_rows) = replay(game, cur, opts.twenty_g, hard, &path);
        Ok(self.lock_unchecked(
            p,
            LockRequest {
                state,
                spin: placement.spin,
                hard,
                // src: TETR.IO client frame loop (Fall runs after the frame's key events: a lock-delay lock at
                // the end of this frame's input is the next frame's Fall)
                frame: if hard { self.frame } else { self.frame + 1 },
                soft_rows,
                hard_rows,
            },
        ))
    }

    /// Locks a state the realtime `Controller` derived (`LockRequest` as `tick` / `resume` returned it: its
    /// frame, spin and drop rows are used as they are). Panics if seat `p` has no current piece or the state
    /// overlaps the board (`Game::lock`); no other legality check is made. The seat's game may
    /// be a frame ahead of `frame()` (the Controller runs its frame events); garbage arriving for it is then
    /// scheduled one frame late.
    pub fn lock_unchecked(&mut self, p: usize, req: LockRequest) -> LockResult {
        let game = &mut self.seats[p].game;
        game.credit_drops(req.soft_rows, req.hard_rows);
        let res = game.lock(req.state, req.spin, req.frame, req.hard);
        if let Some(z) = self.zenith.get_mut(p) {
            z.on_lock(&res);
        }
        if self.targeting() && !self.zenith.is_empty() {
            for &amount in res.sent.as_slice() {
                self.send_zenith(p, amount, req.frame);
            }
        } else if self.targeting() {
            for &amount in res.sent.as_slice() {
                for i in 0..self.seats[p].targets.len() {
                    let to = self.seats[p].targets[i] as usize;
                    self.send(p, to, amount, req.frame);
                }
            }
        }
        self.after_change();
        res
    }

    /// One chunk in full to one target (NOTES.md §2.7). "zero" / "limited": the receiver queues it at once and it can
    /// be cancelled while it travels; "consistent" / "full": it stays invisible until its travel ends, then arrives
    /// active (phases still apply). The client's ack netting only acts on attacks that cross in network transit,
    /// which a local match has none of, so zero ≡ limited and consistent ≡ full here (NOTES.md §2.7).
    // src: TETR.IO client Offence (`interaction` per target with the full amount), AddPendingGarbage (`active = cid
    // == null`), IncomingAttack / IncomingAttackHit (NOTES.md §2.7)
    fn send(&mut self, from: usize, to: usize, amount: u16, frame: u32) {
        if !self.alive(to) {
            return;
        }
        self.emit(MatchEvent::Attack {
            from: from as u8,
            to: to as u8,
            amount,
            frame,
        });
        match self.rules.garbage.passthrough {
            Passthrough::Zero | Passthrough::Limited => {
                self.seats[to]
                    .game
                    .receive_garbage(amount, from as u8, frame);
            }
            Passthrough::Consistent | Passthrough::Full => self.in_flight.push(Flight {
                from: from as u8,
                to: to as u8,
                amount,
                sent: frame,
                altitude: 0.0,
            }),
        }
    }

    /// Quick Play: one sent amount goes to one opponent in play, drawn with weight `max(0.25, targeting factor)`, in
    /// chunks of at most 4 lines, each carrying the sender's altitude; the server relays half of it (rounded down)
    /// from an Expert reversed player. DECISION (NOTES.md §2.9): the server's pick is unknown; Expert's extra weight is
    /// not modelled.
    // src: TETR.IO client attack manager zenith branch (`zthalt`, chunks <= 4; NOTES.md §2.9), Offence (server:
    // `let o = n; "expert_reversed" !== zenith_mods[0] && "duo_reversed" !== zenith_mods[0] || (o = Math.floor(o /
    // 2))`)
    fn send_zenith(&mut self, from: usize, amount: u16, frame: u32) {
        let mut c = Picks::new();
        for q in (0..self.seats.len()).filter(|&q| q != from && self.alive(q)) {
            c.push(q, self.zenith[q].targeting_factor().max(MIN_TARGET_WEIGHT));
        }
        if c.len == 0 {
            return;
        }
        let to = self.weighted(&c);
        let altitude = self.zenith[from].altitude();
        let halved = self.seats[from]
            .game
            .rules()
            .has_mod(ZenithMod::ExpertReversed);
        let mut left = if halved { amount / 2 } else { amount };
        while left > 0 {
            let chunk = left.min(ZENITH_CHUNK);
            left -= chunk;
            self.emit(MatchEvent::Attack {
                from: from as u8,
                to: to as u8,
                amount: chunk,
                frame,
            });
            self.in_flight.push(Flight {
                from: from as u8,
                to: to as u8,
                amount: chunk,
                sent: frame,
                altitude,
            });
        }
    }

    /// Frames between the send of an invisible attack and its hand-over to the receiver. Consistent / full
    /// passthrough: `garbage.speed`, the travel (the attack arrives confirmed at the send frame, active at its end).
    /// Quick Play: 0, the chunk is handed over at the next frame step after the send and travels in the receiver's
    /// queue (`ZenithState::receive` → `Game::receive_active`). DECISION (NOTES.md §2.9): the server's relay delay is
    /// unknown and taken as none.
    // src: TETR.IO client Offence (server: `elm.emit("interaction", {…, zthalt})` at the send), AddPendingGarbage →
    // u() → IncomingAttack (`WaitFrames(garbagespeed, "incoming-attack-hit")` after the receiver queued it)
    fn flight_frames(&self) -> u32 {
        if self.zenith.is_empty() {
            self.rules.garbage.speed as u32
        } else {
            0
        }
    }

    /// Hands the invisible attacks due at `f` (`flight_frames`) to their receivers; attacks to a player who died
    /// meanwhile are discarded.
    fn deliver_arrivals(&mut self, f: u32) {
        let travel = self.flight_frames();
        for k in 0..self.in_flight.len() {
            let fl = self.in_flight[k];
            let to = fl.to as usize;
            if fl.sent + travel <= f && self.alive(to) {
                let game = &mut self.seats[to].game;
                match self.zenith.get_mut(to) {
                    Some(z) => z.receive(fl.from, fl.amount, fl.altitude, f, game),
                    None => {
                        game.receive_garbage(fl.amount, fl.from, fl.sent);
                    }
                }
            }
        }
        self.in_flight.retain(|fl| fl.sent + travel > f);
    }

    /// After a lock or a frame step: Tank events, then seats that left play (in seat order) are ranked and
    /// removed from every target list.
    fn after_change(&mut self) {
        for p in 0..self.seats.len() {
            let tanked = self.seats[p].game.tanked();
            let new = tanked - self.seats[p].tanked_seen;
            self.seats[p].tanked_seen = tanked;
            if new > 0 {
                self.emit(MatchEvent::Tank {
                    player: p as u8,
                    lines: new,
                });
            }
        }
        let by = self.decider();
        let mut changed = false;
        for p in 0..self.seats.len() {
            if self.seats[p].out.is_some() || self.seats[p].rank.is_some() {
                continue;
            }
            let Some(outcome) = self.seats[p].game.outcome() else {
                continue;
            };
            self.seats[p].out = Some(self.frame);
            changed = true;
            match outcome {
                // KO credit: the sender of the last attack that arrived for the victim
                // src: TETR.IO client IncomingAttack (`killer.gameid`), GameOver (sends `killer`)
                Outcome::ToppedOut => {
                    let killer = self.seats[p].game.garbage().last_attacker();
                    self.seats[p].killer = killer;
                    // src: TETR.IO client ZenithManager.AwardKill (the KO credit's sender; NOTES.md §2.9)
                    if let Some(k) = killer.and_then(|k| self.zenith.get_mut(k as usize)) {
                        k.award_kill();
                    }
                    self.emit(MatchEvent::Ko {
                        victim: p as u8,
                        by: killer,
                    });
                    if by != Decider::Altitude {
                        let rank = self.bottom_rank;
                        self.bottom_rank -= 1;
                        self.set_rank(p, rank);
                    }
                }
                Outcome::Cleared { .. } if by == Decider::Order => {
                    let rank = self.top_rank;
                    self.top_rank += 1;
                    self.set_rank(p, rank);
                }
                Outcome::Cleared { .. } => {}
            }
            if self.strategies() {
                self.remove_player(p);
            }
        }
        // (a Quick Play survivor may pass the others at any frame, not only when a seat leaves play)
        if (changed || by == Decider::Altitude) && self.seats.len() > 1 {
            self.decide(by);
        }
        if changed && self.strategies() {
            self.settle();
        }
    }

    /// What ranks the seats (one seat alone has nothing to compare: `Order`).
    fn decider(&self) -> Decider {
        if self.seats.len() == 1 {
            Decider::Order
        } else if self.rules.mode == Mode::QuickPlay {
            Decider::Altitude
        } else if matches!(self.rules.objective, Objective::Timed { .. }) {
            Decider::Score
        } else {
            Decider::Order
        }
    }

    /// Ranks the seats still without a rank once the match is decided (`rank`): at most one seat is in play and it can
    /// no longer change the order.
    fn decide(&mut self, by: Decider) {
        let n = self.seats.len();
        if self.alive_count() > 1 || self.seats.iter().all(|s| s.rank.is_some()) {
            return;
        }
        let open: Vec<usize> = (0..n).filter(|&p| self.seats[p].rank.is_none()).collect();
        let last = (0..n).find(|&p| self.alive(p));
        let key = |p: usize| match by {
            Decider::Altitude => {
                let out = self.seats[p].out.unwrap_or(u32::MAX);
                (self.zenith[p].altitude(), out)
            }
            Decider::Score | Decider::Order => (self.seats[p].game.score() as f64, 0),
        };
        let above = |p: usize| open.iter().filter(|&&q| key(q) > key(p)).count();
        let decided = match (by, last) {
            // no seat that is out ends above it, however it goes on
            (Decider::Altitude, Some(p)) => {
                let least = self.zenith[p].least_final_altitude();
                open.iter()
                    .all(|&q| q == p || self.zenith[q].altitude() <= least)
            }
            // the others' time is up, the last one's not yet (it lost a life and waits for the revive)
            (Decider::Score, Some(_)) => open.len() == 1,
            _ => true,
        };
        if !decided {
            return;
        }
        let ranks: Vec<u8> = open
            .iter()
            .map(|&p| self.top_rank + above(p) as u8)
            .collect();
        for (p, rank) in open.into_iter().zip(ranks) {
            self.set_rank(p, rank);
        }
    }

    fn set_rank(&mut self, p: usize, rank: u8) {
        self.seats[p].rank = Some(rank);
        self.emit(MatchEvent::Finish {
            player: p as u8,
            rank,
        });
    }

    /// TETR.IO `RemovePlayer` on every other seat: the player leaves every target list, a seat left without targets
    /// re-picks; its own targets are dropped (its targets lose an enemy).
    // src: TETR.IO client RemovePlayer (`targets.length || UpdateStrategy()`) (NOTES.md §2.7)
    fn remove_player(&mut self, p: usize) {
        self.set_targets(p, &[]);
        for q in 0..self.seats.len() {
            let pos = self.seats[q].targets.iter().position(|&t| t as usize == p);
            if let Some(i) = pos {
                self.seats[q].targets.remove(i);
                if self.alive(q) {
                    self.emit_targets(q);
                    if self.seats[q].targets.is_empty() {
                        self.pick(q);
                    }
                }
            }
        }
    }

    /// Automatic re-rolls due at `f` (seat order), except Manual and new_payback Payback with an enemy.
    // src: TETR.IO client Update (`IsManual() || IsPayback() && new_payback && enemies.length || frame === interval
    // && UpdateStrategy()`) (NOTES.md §2.7)
    fn retarget(&mut self, f: u32) {
        if !self.strategies() {
            return;
        }
        let mut changed = false;
        for p in 0..self.seats.len() {
            let s = &self.seats[p];
            let skip = matches!(s.strategy, Strategy::Manual(_))
                || (s.strategy == Strategy::Payback
                    && self.rules.new_payback
                    && self.enemies(p) > 0);
            if self.alive(p) && !skip && s.interval == f {
                self.pick(p);
                changed = true;
            }
        }
        if changed {
            self.settle();
        }
    }

    /// Changes seat `p`'s strategy and re-picks its targets at once. Refused (false) during the 30-frame cooldown
    /// after the previous change, for `Manual` without `rules.manual_targeting` or naming an invalid seat, for a
    /// seat out of play and in solo matches.
    // src: TETR.IO client SetStrategy (`laststrategychange > frame` refuses; `UpdateStrategy`; `laststrategychange =
    // frame + 30`), manual_allowed (NOTES.md §2.7)
    pub fn set_strategy(&mut self, p: usize, s: Strategy) -> bool {
        if !self.strategies() || !self.alive(p) || self.seats[p].cooldown_until > self.frame {
            return false;
        }
        if let Strategy::Manual(i) = s {
            if !self.rules.manual_targeting || i as usize >= self.seats.len() || i as usize == p {
                return false;
            }
        }
        self.seats[p].strategy = s;
        self.pick(p);
        self.settle();
        self.seats[p].cooldown_until = self.frame + STRATEGY_COOLDOWN;
        true
    }

    pub fn strategy(&self, p: usize) -> Strategy {
        self.seats[p].strategy
    }

    /// Picks seat `p`'s targets as the room server would (TETR.IO `UpdateStrategy`): with one other player alive,
    /// that player; otherwise by strategy — Even: weighted, weight 1 / (1 + players already targeting the
    /// candidate, `p` excluded); Eliminations: weight (stack height + pending garbage + 1)²; Random: uniform;
    /// Payback: one random enemy (every enemy with `new_payback`), no enemy ⇒ Even; Manual(i): i while alive,
    /// else Even. The next automatic re-roll is 300 frames later. DECISION (NOTES.md §2.7): the server's weights are
    /// unknown.
    // src: TETR.IO client UpdateStrategy (`interval = frame + 300`), SetTargets (NOTES.md §2.7)
    fn pick(&mut self, p: usize) {
        let mut c = Picks::new();
        for q in (0..self.seats.len()).filter(|&q| q != p && self.alive(q)) {
            c.push(q, 1.0);
        }
        let mut out = Picks::new();
        if c.len == 1 {
            out.push(c.buf[0].0 as usize, 1.0);
        } else if c.len > 1 {
            match self.seats[p].strategy {
                Strategy::Manual(i) if self.alive(i as usize) && i as usize != p => {
                    out.push(i as usize, 1.0)
                }
                Strategy::Payback if self.enemies(p) > 0 => {
                    let mut e = Picks::new();
                    for q in c.seats().filter(|&q| self.targets_seat(q as usize, p)) {
                        e.push(q as usize, 1.0);
                    }
                    if self.rules.new_payback {
                        out = e;
                    } else {
                        let q = self.weighted(&e);
                        out.push(q, 1.0);
                    }
                }
                Strategy::Eliminations => {
                    for (q, w) in &mut c.buf[..c.len] {
                        let g = &self.seats[*q as usize].game;
                        let x = (g.board().stack_height() as u32 + g.pending_garbage() + 1) as f64;
                        *w = x * x;
                    }
                    let q = self.weighted(&c);
                    out.push(q, 1.0);
                }
                Strategy::Random => {
                    let q = self.weighted(&c);
                    out.push(q, 1.0);
                }
                // Even, Payback without enemies, Manual on a dead or invalid seat
                _ => {
                    for k in 0..c.len {
                        let q = c.buf[k].0 as usize;
                        let others = (0..self.seats.len())
                            .filter(|&r| r != p && self.targets_seat(r, q))
                            .count();
                        c.buf[k].1 = 1.0 / (1.0 + others as f64);
                    }
                    let q = self.weighted(&c);
                    out.push(q, 1.0);
                }
            }
        }
        self.seats[p].interval = self.frame + RETARGET_FRAMES;
        let mut targets = [0u8; MAX_PLAYERS];
        for (slot, q) in targets.iter_mut().zip(out.seats()) {
            *slot = q;
        }
        self.set_targets(p, &targets[..out.len]);
    }

    /// One candidate drawn from the targeting RNG with probability ∝ weight.
    fn weighted(&mut self, c: &Picks) -> usize {
        let total: f64 = c.buf[..c.len].iter().map(|&(_, w)| w).sum();
        let mut r = self.rng.next_float() * total;
        for &(q, w) in &c.buf[..c.len] {
            if r < w {
                return q as usize;
            }
            r -= w;
        }
        c.buf[c.len - 1].0 as usize
    }

    /// Replaces seat `p`'s targets; every seat gained or lost as a target is notified (`settle`).
    // src: TETR.IO client SetTargets (emits `target` per change; the room server turns them into enemy updates)
    fn set_targets(&mut self, p: usize, new: &[u8]) {
        if self.seats[p].targets.as_slice() == new {
            return;
        }
        for i in 0..self.seats[p].targets.len() {
            let t = self.seats[p].targets[i];
            if !new.contains(&t) {
                self.notices.push((t, p as u8, false));
            }
        }
        for &t in new {
            if !self.seats[p].targets.contains(&t) {
                self.notices.push((t, p as u8, true));
            }
        }
        self.seats[p].targets.clear();
        self.seats[p].targets.extend_from_slice(new);
        self.emit_targets(p);
    }

    fn emit_targets(&mut self, p: usize) {
        if self.events.is_some() {
            let targets = self.seats[p].targets.clone();
            self.emit(MatchEvent::Target {
                player: p as u8,
                targets,
            });
        }
    }

    /// Processes the enemy notifications (TETR.IO `AddEnemy` / `RemoveEnemy`, which only change the targets of a
    /// Payback seat under `new_payback`: it adds a new enemy and keeps only enemies; it drops a lost enemy and
    /// re-picks when left without targets), then tells every game how many players target it. A chain of changes
    /// stops after a fixed budget (NOTES.md §2.7).
    // src: TETR.IO client AddEnemy, RemoveEnemy (NOTES.md §2.7); target bonus `enemies.length` (NOTES.md §2.3)
    fn settle(&mut self) {
        let mut i = 0;
        while i < self.notices.len() && i < NOTICE_BUDGET * self.seats.len() {
            let (s, other, added) = self.notices[i];
            let (s, other) = (s as usize, other as usize);
            i += 1;
            let payback = self.seats[s].strategy == Strategy::Payback && self.rules.new_payback;
            if !payback || !self.alive(s) {
                continue;
            }
            if added {
                let mut next = [0u8; MAX_PLAYERS];
                let mut n = 0;
                for &t in self.seats[s].targets.iter().chain([other as u8].iter()) {
                    if self.targets_seat(t as usize, s) && !next[..n].contains(&t) {
                        next[n] = t;
                        n += 1;
                    }
                }
                self.set_targets(s, &next[..n]);
            } else if self.seats[s].targets.contains(&(other as u8)) {
                let mut next = [0u8; MAX_PLAYERS];
                let mut n = 0;
                for &t in self.seats[s]
                    .targets
                    .iter()
                    .filter(|&&t| t as usize != other)
                {
                    next[n] = t;
                    n += 1;
                }
                self.set_targets(s, &next[..n]);
                if n == 0 {
                    self.pick(s);
                }
            }
        }
        self.notices.clear();
        let mut count = [0u8; MAX_PLAYERS];
        for seat in self.seats.iter().filter(|s| s.game.outcome().is_none()) {
            for &t in &seat.targets {
                count[t as usize] += 1;
            }
        }
        for (seat, &n) in self.seats.iter_mut().zip(&count) {
            seat.game.set_targeted_by(n);
        }
    }

    /// Seat `q` is in play and targets `p`.
    fn targets_seat(&self, q: usize, p: usize) -> bool {
        self.alive(q) && self.seats[q].targets.contains(&(p as u8))
    }

    /// Number of players in play targeting `p` (TETR.IO `enemies.length`).
    fn enemies(&self, p: usize) -> usize {
        (0..self.seats.len())
            .filter(|&q| q != p && self.targets_seat(q, p))
            .count()
    }

    /// Seat `p`'s current targets (empty in solo matches and once it is out of play).
    pub fn targets(&self, p: usize) -> &[u8] {
        &self.seats[p].targets
    }

    /// Number of players in play targeting `p` (the `enemies` of the target bonus).
    pub fn targeted_by(&self, p: usize) -> u8 {
        self.enemies(p) as u8
    }

    /// Seat `p` is still playing (its game is neither topped out nor finished by its objective).
    pub fn alive(&self, p: usize) -> bool {
        self.seats[p].game.outcome().is_none()
    }

    pub(crate) fn alive_count(&self) -> usize {
        (0..self.seats.len()).filter(|&p| self.alive(p)).count()
    }

    /// Final placement, 1 = best; None while undecided. DECISION (NOTES.md §2.7) for two or more seats:
    /// - Quick Play: by final altitude, equal altitudes by the later exit (out in one frame: a shared rank). Decided
    ///   for all seats at once: when every seat is out, or one is left that cannot end below the others any more
    ///   (`ZenithState::least_final_altitude`).
    /// - Timed objective: a seat that tops out takes the worst free rank; when time is up the others rank by score,
    ///   equal scores sharing the rank.
    /// - Everything else: a seat that tops out takes the worst free rank, one that clears its objective the best.
    ///
    /// Outside Quick Play the last seat in play takes the best free rank as soon as it is alone (not while the
    /// scores of a timed match still have to be compared). Deaths in one step are ranked in seat order, so the
    /// higher seat index places better.
    pub fn rank(&self, p: usize) -> Option<u8> {
        self.seats[p].rank
    }

    /// KO credit of seat `p` once it topped out: the sender of the last attack that arrived for it (confirmed, or
    /// delivered already arrived), whether it was cancelled, tanked or still pending.
    pub fn killer(&self, p: usize) -> Option<u8> {
        self.seats[p].killer
    }

    /// Every seat has a rank.
    pub fn finished(&self) -> bool {
        self.seats.iter().all(|s| s.rank.is_some())
    }

    /// The rank-1 seat once decided: None when two seats share rank 1 (a draw), and for a seat alone that topped out.
    pub fn winner(&self) -> Option<usize> {
        let mut first = (0..self.seats.len()).filter(|&p| self.seats[p].rank == Some(1));
        let p = first.next().filter(|_| first.next().is_none())?;
        let cleared = matches!(self.seats[p].game.outcome(), Some(Outcome::Cleared { .. }));
        (self.seats.len() > 1 || cleared).then_some(p)
    }
}

/// Replays `path` (from `movegen::find_path`) from `start` under the path contract (`movegen::Input`): the final
/// state and the rows fallen by soft drop (`SoftDrop`, `SonicDrop`, and the final `HardDrop` when `hard` is false:
/// the piece is soft-dropped to the floor and left to lock) and by the final `HardDrop`. Under 20G the spawned piece
/// and every shifted one slam to the floor without score (the soft-drop key is up), a rotation leaves the piece
/// where its kick put it, and `SonicDrop` is the soft-drop key held while time passes: +1 per row, as at gravity 0.
// src: TETR.IO client Fall (`Math.ceil(n)!==Math.ceil(this.piece.y)&&(…,this.S.inputSoftdrop&&(this.S.stats.score+=
// this.self.cm.constants.scoring.SOFTDROP, …))` per row, the soft-drop key replacing gravity: `this.S.inputSoftdrop&&(
// this.S.handling.sdf==(n>=15?41:21)?r=(n>=15?400:20)*e:(r*=this.S.handling.sdf, …))`), SlamToFloor (`for(;this.
// _InternalFall(1);)this.S.inputSoftdrop&&(this.S.stats.score+=…SOFTDROP…)`), Harddrop (`HARDDROP` per row)
// (NOTES.md §2.3)
fn replay(
    game: &Game,
    start: PieceState,
    twenty_g: bool,
    hard_drop: bool,
    path: &[Input],
) -> (PieceState, u32, u32) {
    let (board, rules) = (game.board(), game.rules());
    let slam = |s: PieceState| {
        if twenty_g {
            drop_to_floor(board, rules, s)
        } else {
            s
        }
    };
    let ok = "find_path inputs replay";
    let (mut s, mut soft, mut hard) = (slam(start), 0, 0);
    for &input in path {
        s = match input {
            Input::Left => slam(try_shift(board, rules, s, -1).expect(ok)),
            Input::Right => slam(try_shift(board, rules, s, 1).expect(ok)),
            Input::DasLeft | Input::DasRight => {
                let dx = if input == Input::DasLeft { -1 } else { 1 };
                let mut t = slam(try_shift(board, rules, s, dx).expect(ok));
                while let Some(n) = try_shift(board, rules, t, dx) {
                    t = slam(n);
                }
                t
            }
            Input::Cw | Input::Ccw | Input::Flip => {
                let dir = match input {
                    Input::Cw => RotDir::Cw,
                    Input::Ccw => RotDir::Ccw,
                    _ => RotDir::Flip,
                };
                try_rotate(board, rules, s, dir).expect(ok).state
            }
            // gravity 0 only (no one-row step under 20G)
            Input::SoftDrop => {
                soft += 1;
                try_down(board, rules, s).expect(ok)
            }
            Input::SonicDrop | Input::HardDrop => {
                let f = drop_to_floor(board, rules, s);
                let rows = (s.y - f.y) as u32;
                if input == Input::HardDrop && hard_drop {
                    hard += rows;
                } else {
                    soft += rows;
                }
                f
            }
        };
    }
    (s, soft, hard)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two Quick Play matches whose seats' games hash equal but whose climbs differ play on differently; only
    /// `Match::full_hash` tells them apart.
    #[test]
    fn the_full_hash_covers_the_quick_play_climb() {
        let rules = Arc::new(crate::presets::preset("quick-play").expect("the preset"));
        let mut a = Match::new(rules, 2, 7);
        a.advance_to(300);
        let mut b = a.clone();
        assert_eq!(a.full_hash(), b.full_hash());
        b.zenith[0].give_bonus(150.0);
        assert_eq!(a.game(0).full_hash(), b.game(0).full_hash());
        assert_ne!(a.full_hash(), b.full_hash());
        a.advance_to(3000);
        b.advance_to(3000);
        assert_ne!(
            a.zenith(0).map(|z| z.floor()),
            b.zenith(0).map(|z| z.floor())
        );
    }
}
