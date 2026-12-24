//! What the bot sees (NOTES.md §3): exactly the information a human player has on screen or can deduce by
//! counting — never the hidden previews, the piece RNG or the garbage-column RNG.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};
use tb_engine::config::GarbageEntry;
use tb_engine::game::Game;
use tb_engine::garbage::{GarbageQueue, SegmentStatus};
use tb_engine::versus::{Match, Strategy};
use tb_engine::zenith::ZenithState;
use tb_engine::{Board, Piece, PieceState, Spin};

use crate::bot::{Chance, Suggestion};
use crate::sim::{self, NEVER};

/// Phase of a pending segment (the meter's colour).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Queue mode: waiting to become the head of the queue.
    Sleeping,
    Caution,
    Danger,
    #[default]
    Spawn,
}

impl From<SegmentStatus> for Phase {
    fn from(s: SegmentStatus) -> Self {
        match s {
            SegmentStatus::Sleeping => Phase::Sleeping,
            SegmentStatus::Caution => Phase::Caution,
            SegmentStatus::Danger => Phase::Danger,
            SegmentStatus::Spawn => Phase::Spawn,
        }
    }
}

/// One attack on the garbage meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incoming {
    pub amount: u16,
    /// First read frame (`sim::lock_frame`) at which a lock lets these lines in; `sim::NEVER` while that depends on
    /// the future (sleeping in queue mode, still in flight) or never comes (shielded).
    pub ready_frame: u32,
    pub sender: u8,
    /// Frame its travel ends; None while it is in flight (unconfirmed). A windup part: the frame it joins the
    /// meter (its travel starts then).
    #[serde(default)]
    pub hit_frame: Option<u32>,
    /// Frames per caution / danger phase.
    #[serde(default)]
    pub delay: u16,
    #[serde(default)]
    pub phase: Phase,
    /// Received beyond the absolute cap: absorbs cancels, never enters.
    #[serde(default)]
    pub shielded: bool,
    /// A Quick Play windup part on its way: it joins the back of the meter at `hit_frame`, cannot be cancelled
    /// before, and then travels and runs its phases like any arrival.
    #[serde(default)]
    pub windup: bool,
}

impl Incoming {
    /// An attack that is ready at `ready_frame` (no phases, not shielded).
    pub fn ready_at(amount: u16, ready_frame: u32, sender: u8) -> Self {
        Incoming {
            amount,
            ready_frame,
            sender,
            hit_frame: Some(ready_frame),
            delay: 0,
            phase: Phase::Spawn,
            shielded: false,
            windup: false,
        }
    }
}

/// Quick Play state on screen: the run's altitude, floor, Climb Speed and fatigue, the All-Spin wounds, and what a
/// player deduces from their own clears: All-Spin reversed's lost clutch and Double Hole reversed's blight.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZenithView {
    pub altitude: f64,
    pub floor: u8,
    /// Climb Speed rank.
    pub rank: f64,
    /// Altitude bonus still to be released.
    pub bonus: f64,
    pub promotion_fatigue: u32,
    /// All-Spin: lines, piece and spin of the last clear or line-less spin (the dupe reference).
    pub last_clear: Option<(u8, Piece, Spin)>,
    /// Closed wound lines bottom-up: (hole mask, non-dupe clears until they open).
    pub wounds: Vec<(u32, i32)>,
    /// All-Spin reversed: a dupe turned the rules' clutch off for the rest of the run.
    pub clutch_lost: bool,
    /// Double Hole reversed: the last clear that sent anything cleared garbage rows (the next clear sends 1.75 times
    /// as much, or one more line without garbage rows).
    pub blighted: bool,
}

impl ZenithView {
    fn from_game(g: &Game) -> Option<Self> {
        g.zenith().map(|z| ZenithView {
            last_clear: z.last_clear(),
            wounds: z
                .wounds()
                .iter()
                .map(|w| (w.holes, w.clears_left))
                .collect(),
            clutch_lost: g.rules().clutch && !g.clutch(),
            blighted: g.combo_state().blighted,
            ..ZenithView::default()
        })
    }

    fn with_run(mut self, z: &ZenithState) -> Self {
        self.altitude = z.altitude();
        self.floor = z.floor();
        self.rank = z.rank();
        self.bonus = z.bonus_remaining();
        self.promotion_fatigue = z.promotion_fatigue();
        self
    }
}

/// An opponent as seen on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct OpponentView {
    /// Seat in the match (index into the room's players).
    pub seat: usize,
    pub board: Board,
    pub hold: Option<Piece>,
    /// The falling piece (while alive) followed by the visible previews (`Game::preview`).
    pub queue: Vec<Piece>,
    pub b2b: i16,
    pub combo: i16,
    /// Lines on their garbage meter.
    pub pending: u32,
    pub alive: bool,
    pub targets_me: bool,
    pub pps: f32,
    /// Quick Play altitude (0 in other modes).
    pub altitude: f64,
}

impl OpponentView {
    pub fn from_game(g: &Game, seat: usize, targets_me: bool, pps: f32) -> Self {
        OpponentView {
            seat,
            board: g.board().clone(),
            hold: g.hold_piece(),
            queue: g
                .current()
                .map(|c| c.piece)
                .into_iter()
                .chain(g.preview().iter().copied())
                .collect(),
            b2b: g.combo_state().b2b,
            combo: g.combo_state().combo,
            pending: g.pending_garbage(),
            alive: g.outcome().is_none(),
            targets_me,
            pps,
            altitude: 0.0,
        }
    }
}

/// The bot's own view of its game. Any piece may be the I5 (Quick Play deals it once per run); `bag` counts the seven
/// tetrominoes only.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub board: Board,
    pub current: PieceState,
    pub hold: Option<Piece>,
    pub can_hold: bool,
    /// Visible previews only (`Game::preview`: the first `next_count` pieces of the queue).
    pub queue: Vec<Piece>,
    /// Per piece (`Piece as usize`): copies still to come in the bag in progress after the visible queue (a full bag
    /// when the hidden part starts a new one); all ones for randomizers whose contents cannot be counted.
    pub bag: [u8; 7],
    pub b2b: i16,
    pub combo: i16,
    /// Pieces placed so far.
    pub pieces: u32,
    /// The frame the next lock is stamped with (`Game::lock`'s `frame`).
    pub frame: u32,
    /// Garbage multiplier at the next lock (the timers at `sim::lock_frame(rules, frame)`).
    pub multiplier: f64,
    /// Garbage lines that may enter per lock at the next lock (same frame as `multiplier`).
    pub garbage_cap: u32,
    /// The next piece spawns at the floor (20G).
    pub twenty_g: bool,
    /// The last lock cleared lines: with the clutch on, a piece whose spawn collides (the one hold brings in too) is
    /// raised row by row until it fits (`Game::last_was_clear`).
    pub last_cleared: bool,
    /// Lines sent so far, as counted by the opener-phase rule.
    pub sent_total: u32,
    /// The garbage meter, in queue order.
    pub incoming: Vec<Incoming>,
    /// Continuous entry: lines taken from the meter that are still rising into the board.
    pub entering: u16,
    /// Continuous entry: no line rises before this frame (0 for the other entry modes).
    pub entry_locked_until: u32,
    /// Stored defensive target bonus.
    pub garbage_bonus: f64,
    /// Chances that a new hole column is drawn per tanked segment and per tanked line.
    pub messiness: (f64, f64),
    /// Players currently targeting us (`from_game` sets 0, the match fills it in).
    pub targeted_by: u8,
    /// Seats we target (empty outside a match).
    pub targets: Vec<u8>,
    pub strategy: Strategy,
    pub opponents: Vec<OpponentView>,
    /// Quick Play state (None in other modes).
    pub zenith: Option<ZenithView>,
    /// The bot's own past, as a player remembers it: it gave up the last four-line clear on offer on purpose and has
    /// taken none since. Only the bot's answers tell, so whoever plays the seat keeps it (`WellMemory`);
    /// `from_match` says false.
    pub well_left: bool,
}

/// What a seat's bot remembers of the last open well, for `Observation::well_left`: kept by `Driver` and by the TBP
/// session, by the number of the piece. A piece asked about again (garbage came in, a refused lock) starts from what
/// was known before it, and a new game (a lower number) from nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WellMemory {
    /// `Observation::pieces` of the last answer.
    piece: u32,
    before: bool,
    after: bool,
}

impl WellMemory {
    /// `Observation::well_left` for the piece numbered `piece`.
    pub fn left(&self, piece: u32) -> bool {
        match piece.cmp(&self.piece) {
            Ordering::Less => false,
            Ordering::Equal => self.before,
            Ordering::Greater => self.after,
        }
    }

    /// Takes over what a frontend says was known before the piece numbered `piece` (TBP `"well_left"`).
    pub fn state(&mut self, piece: u32, left: bool) {
        *self = WellMemory {
            piece,
            before: left,
            after: left,
        };
    }

    /// Notes the bot's answer for the piece numbered `piece`.
    pub fn note(&mut self, piece: u32, s: &Suggestion) {
        let before = self.left(piece);
        *self = WellMemory {
            piece,
            before,
            after: match s.info.chance {
                Some(Chance::FourLines) => s.info.missed.is_some(),
                _ => before,
            },
        };
    }
}

impl Observation {
    /// Reads only what a real player can see. `frame`: the stamp of the next lock (at or after the game's frame).
    /// Panics if `me` has no piece in play.
    pub fn from_game(me: &Game, frame: u32, opponents: Vec<OpponentView>) -> Self {
        let rules = me.rules();
        // The game's timers stop at its last event; read the ramps where the next lock will (what the HUD shows).
        let mut at_lock = me.clone();
        at_lock.advance_to(sim::lock_frame(rules, frame));
        let g = &rules.garbage;
        Observation {
            board: me.board().clone(),
            current: me
                .current()
                .expect("Observation::from_game: no piece in play"),
            hold: me.hold_piece(),
            can_hold: me.can_hold(),
            queue: me.preview().to_vec(),
            bag: me.bag_remaining().unwrap_or([1; 7]),
            b2b: me.combo_state().b2b,
            combo: me.combo_state().combo,
            pieces: me.pieces(),
            frame,
            multiplier: at_lock.multiplier(),
            garbage_cap: at_lock.garbage_cap(),
            // src: TETR.IO client Is20G (`GetEffectiveGravity() >= boardheight && gravitymay20g`), as Match::lock
            twenty_g: rules.gravity_may_20g
                && at_lock.effective_gravity() >= rules.board_height as f64,
            last_cleared: me.last_was_clear(),
            sent_total: me.garbage().sent(),
            incoming: meter(me.garbage(), me.frame()),
            entering: me.garbage().entering().len().min(u16::MAX as usize) as u16,
            entry_locked_until: if g.entry == GarbageEntry::Continuous {
                me.garbage().entry_locked_until()
            } else {
                0
            },
            garbage_bonus: me.garbage_bonus(),
            messiness: (g.messiness_change, g.messiness_inner),
            targeted_by: 0,
            targets: Vec::new(),
            strategy: Strategy::default(),
            opponents,
            zenith: ZenithView::from_game(me),
            well_left: false,
        }
    }

    /// Seat `seat`'s view of a match at its current frame, for a lock now (hard drop) or at the next frame (without
    /// hard drop, as `Match::lock`): its own game, who targets it and whom it targets, every other seat's visible
    /// state, and in Quick Play the run's altitude, floor, rank, bonus and fatigue (the opponents' altitudes too),
    /// the messiness of its floor and the wind-up parts on its way. Panics if the seat has no piece in play.
    pub fn from_match(m: &Match, seat: usize) -> Self {
        let rules = m.rules();
        let frame = m.frame() + !rules.allow_hard_drop as u32;
        let opponents = (0..m.players())
            .filter(|&q| q != seat)
            .map(|q| {
                let mut o = OpponentView::from_game(
                    m.game(q),
                    q,
                    m.targets(q).contains(&(seat as u8)),
                    0.0,
                );
                o.alive = m.alive(q);
                o.altitude = m.zenith(q).map_or(0.0, |z| z.altitude());
                o
            })
            .collect();
        let mut obs = Observation::from_game(m.game(seat), frame, opponents);
        obs.targeted_by = m.targeted_by(seat);
        obs.targets = m.targets(seat).to_vec();
        obs.strategy = m.strategy(seat);
        if let Some(z) = m.zenith(seat) {
            let p = m.game(seat).garbage().params();
            obs.messiness = (p.tank_messiness_change, p.tank_messiness_inner);
            // wind-up parts join the meter at their frame, then travel and run its phases as any arrival
            // (`Game::receive_active`)
            let travel = rules.garbage.speed as u32;
            for (at, amount, delay) in z.windup_arrivals() {
                obs.incoming.push(Incoming {
                    amount,
                    ready_frame: at + travel + 2 * delay as u32,
                    sender: u8::MAX,
                    hit_frame: Some(at),
                    delay,
                    phase: Phase::Caution,
                    shielded: false,
                    windup: true,
                });
            }
            obs.zenith = obs.zenith.map(|v| v.with_run(z));
        }
        obs
    }
}

/// The meter of a queue at frame `now`, each segment with the frame it gets ready (stepping a copy of the queue's
/// phase timers; `NEVER` for sleeping, in-flight and shielded segments). An active segment without a hit frame
/// (Quick Play's starting lines, `GarbageQueue::add_spawn_lines`) is reported with hit frame `now`.
fn meter(q: &GarbageQueue, now: u32) -> Vec<Incoming> {
    let segs = q.segments();
    let mut out: Vec<Incoming> = segs
        .iter()
        .map(|s| Incoming {
            amount: s.amount,
            // a ready segment outside queue mode got ready at the end of its phases after its travel
            ready_frame: match s.hit_frame {
                Some(hit) if s.is_ready() && !s.queued => (hit + 2 * s.delay as u32).min(now),
                _ if s.is_ready() => now,
                _ => NEVER,
            },
            sender: s.sender,
            hit_frame: s.hit_frame.or(s.active.then_some(now)),
            delay: s.delay,
            phase: s.status.into(),
            shielded: s.shielded,
            windup: false,
        })
        .collect();
    // travel over or confirmed: the phase timers run (or will once the travel ends)
    let pending = |s: &tb_engine::garbage::GarbageSegment| {
        !s.is_ready()
            && !s.shielded
            && (s.active || s.hit_frame.is_some())
            && s.status != SegmentStatus::Sleeping
    };
    let Some(last) = segs
        .iter()
        .filter(|s| pending(s))
        .map(|s| s.hit_frame.unwrap_or(now).max(now + 1) + 2 * s.delay as u32)
        .max()
    else {
        return out;
    };
    let mut copy = q.clone();
    for f in now + 1..=last {
        copy.advance_to(f);
        for s in copy.segments().iter().filter(|s| s.is_ready()) {
            if let Some(i) = segs.iter().position(|o| o.id == s.id && pending(o)) {
                out[i].ready_frame = out[i].ready_frame.min(f);
            }
        }
    }
    out
}
