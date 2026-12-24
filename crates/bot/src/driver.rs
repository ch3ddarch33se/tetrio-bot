//! Plays seats of a `versus::Match` with bots: observe → suggest → strategy, hold and lock, one lock every
//! `frames_after_lock` frames (`frames_per_piece(pps)`, plus the time of the keys a finesse error wasted) and never
//! before the piece is in play; a level with `Profile::human` paces each piece by its own time instead
//! (`Driver::due`). The seats due in a frame all observe it before any of them moves (`act_due`). Used by the bench
//! harness, the tuner and the arena's turbo bots; single-threaded, deterministic and wasm-safe like the rest of the
//! library.

use tb_engine::config::Mode;
use tb_engine::game::{Game, LockResult};
use tb_engine::movegen::{generate, GenOpts, Placement};
use tb_engine::piece::cells;
use tb_engine::versus::{Match, Strategy};
use tb_engine::{Piece, PieceState, RuleConfig, Spin};

use crate::bot::{Bot, Suggestion};
use crate::obs::{Observation, WellMemory};

/// Frames between two locks at `pps` pieces per second: the fewest whole frames that keep the pace at or below
/// `pps` (at least 1; a pace below 0.01 counts as 0.01). The bench harness, the tuner, the arena and the search's
/// garbage timing all use it.
pub fn frames_per_piece(pps: f32) -> u32 {
    let exact = 60.0 / pps.max(0.01) as f64;
    // (the relative slack keeps exact divisors such as 60 / 2.4 = 25 from rounding up through f32 error)
    (exact * (1.0 - 1e-6)).ceil().max(1.0) as u32
}

/// Frames from a lock to the seat's next lock (the pacing rule of `Driver`, mirrored by the arena's realtime loop,
/// arena/js/game.js): the move just locked had `keys` key presses (`Suggestion::keys`), `wasted` of them added by a
/// finesse error (`Suggestion::wasted`). Every key takes an equal share of the piece's `fpp` frames
/// (`frames_per_piece`) and the wasted keys add theirs: `fpp + ⌈fpp × wasted / (keys − wasted)⌉` (`keys − wasted` ≥ 1:
/// the drop key). The lock that carried the error is not delayed; the time is charged before the next piece. No
/// penalty at an unlimited pace (`fpp` 0, the arena's "max").
pub fn frames_after_lock(fpp: u32, keys: usize, wasted: u8) -> u32 {
    let (keys, wasted) = (keys as u64, wasted as u64);
    assert!(
        keys > wasted,
        "a move has at least one key besides the wasted ones"
    );
    let extra = (fpp as u64 * wasted).div_ceil(keys - wasted);
    fpp.saturating_add(extra.min(u32::MAX as u64) as u32)
}

/// The least time of a piece with `Profile::human`, in frames: 40 % of `fpp` (`frames_per_piece`), rounded up, at
/// least 1. A human seat observes no earlier than this after its last lock (`Driver::due`).
pub fn human_floor(fpp: u32) -> u32 {
    (2 * fpp).div_ceil(5).max(1)
}

/// Garbage rows on a seat's board: lines tanked that finished entering (the arena's `stats.tanked − entering`).
pub fn garbage_rows(g: &Game) -> u32 {
    let entering = (g.garbage().entering().len() + g.garbage().delayed().count()) as u32;
    g.tanked().saturating_sub(entering)
}

/// The bot seed of seat `seat` in a match on piece seed `seed`: the one convention of the bench harness and the
/// tuner (`tb_cli`), the arena's turbo bots (`match_run`) and its worker sessions (`tbp_rules` carries it), so a
/// (rules, seed, weights, node-bound profile) plays the same game on all three.
pub fn bot_seed(seed: u32, seat: usize) -> u64 {
    (seed as u64) << 8 | seat as u64
}

/// One bot seat.
pub struct Driver {
    bot: Bot,
    seat: usize,
    frames_per_piece: u32,
    /// Stamp of the last lock.
    last: Option<u32>,
    /// Frames from the last lock to the next (`frames_after_lock` of the last move).
    wait: u32,
    /// Stamp of the move `think` returned and `play` has not played yet.
    thought: Option<u32>,
    /// The bot found no legal placement: the seat no longer acts.
    stuck: bool,
    /// Think time per move on the real clock (`Driver::timed` with a time-bound profile).
    think: Option<std::time::Duration>,
    moves: Vec<Placement>,
    /// With `Profile::human`: the move observed and not played yet.
    pending: Option<Pending>,
    /// With `Profile::human`: the seat observes no earlier than this frame (the one after a refused lock).
    retry: u32,
    /// `Observation::well_left` from the bot's own answers.
    well: WellMemory,
}

/// A human seat's move between its observation and its frame.
struct Pending {
    s: Suggestion,
    /// `Seen::of` the seat at the observation.
    seen: Seen,
    /// Match frame to play it at.
    at: u32,
}

/// What a kept move depends on besides the falling piece: the pieces the seat has placed, its hold and the garbage
/// rows on its board (`garbage_rows`).
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    pieces: u32,
    hold: Option<Piece>,
    can_hold: bool,
    rows: u32,
}

impl Seen {
    fn of(g: &Game) -> Self {
        Seen {
            pieces: g.pieces(),
            hold: g.hold_piece(),
            can_hold: g.can_hold(),
            rows: garbage_rows(g),
        }
    }
}

impl Driver {
    /// A bot for seat `seat`, locking every `frames_per_piece(pps)` frames. Panics if the bot's profile is time-bound
    /// (`nodes == 0`): the driver has no clock, its searches are bounded by nodes.
    pub fn new(bot: Bot, seat: usize, pps: f32) -> Self {
        assert!(
            bot.profile().nodes > 0,
            "Driver: the bot's profile must have a node budget (nodes > 0)"
        );
        Driver {
            bot,
            seat,
            frames_per_piece: frames_per_piece(pps),
            last: None,
            wait: 0,
            thought: None,
            stuck: false,
            think: None,
            moves: Vec::new(),
            pending: None,
            retry: 0,
            well: WellMemory::default(),
        }
    }

    /// As `new`, but a time-bound profile (`nodes == 0`) is allowed: each search then thinks the profile's
    /// `think_ms` on the real clock (as over TBP), so its games depend on the machine. For measurements only.
    pub fn timed(bot: Bot, seat: usize, pps: f32) -> Self {
        let p = *bot.profile();
        let think = (p.nodes == 0).then(|| std::time::Duration::from_millis(p.think_ms as u64));
        Driver {
            bot,
            seat,
            frames_per_piece: frames_per_piece(pps),
            last: None,
            wait: 0,
            thought: None,
            stuck: false,
            think,
            moves: Vec::new(),
            pending: None,
            retry: 0,
            well: WellMemory::default(),
        }
    }

    pub fn seat(&self) -> usize {
        self.seat
    }

    /// What the bot sees of the match now (`Observation::from_match`, with what it remembers of its own moves): the
    /// observation `think` asks it about. Panics if the seat has no piece in play.
    pub fn observe(&self, m: &Match) -> Observation {
        let mut obs = Observation::from_match(m, self.seat);
        obs.well_left = self.well.left(obs.pieces);
        obs
    }

    /// The match frame at which this seat acts next. Without `Profile::human` it observes and locks then
    /// (`Match::lock` at that frame): `frames_after_lock` after the last lock's stamp and not before the piece is in
    /// play (ARE, revive). With it (NOTES.md §3.6), the seat observes at f0 = max(spawn, last lock +
    /// `human_floor`) and plays at f1 = max(f0, last lock + the suggestion's `time`) (the first piece counts from
    /// frame 0); if garbage enters its board between f0 and f1 (or its piece or hold changes some other way: a lock
    /// by lock delay, another player moving for it) it observes again at that frame and plays no earlier than then
    /// (f1 from the new suggestion); a refused lock (the piece fell out of reach meanwhile) observes again
    /// at the next frame. The wasted keys are part of `time`. None once the seat is out of play or stuck.
    pub fn due(&self, m: &Match) -> Option<u32> {
        let g = m.game(self.seat);
        if self.stuck || g.outcome().is_some() {
            return None;
        }
        // without hard drop the lock is stamped at the next frame
        let soft = !m.rules().allow_hard_drop as u32;
        let spawn = match g.current() {
            Some(_) => m.frame(),
            None => g.spawn_frame()?,
        };
        if self.human() {
            if let Some(p) = self.pending.as_ref().filter(|_| !self.interrupted(m)) {
                return Some(p.at.max(m.frame()));
            }
            let floor = self.last.map_or(0, |l| {
                (l + human_floor(self.frames_per_piece)).saturating_sub(soft)
            });
            return Some(spawn.max(floor).max(self.retry));
        }
        let pace = self
            .last
            .map_or(0, |l| (l + self.wait).saturating_sub(soft));
        Some(spawn.max(pace))
    }

    fn human(&self) -> bool {
        self.bot.profile().human.is_some()
    }

    /// A human seat's observed move is void: garbage entered its board since the observation, or another player
    /// moved for the seat (the arena's realtime bots between turbo slices: `Seen`).
    fn interrupted(&self, m: &Match) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| Seen::of(m.game(self.seat)) != p.seen)
    }

    /// Observes the match and asks the bot for this seat's move, leaving the match as it is. None when the seat has
    /// no piece in play or the bot found no legal placement (the seat is then stuck). With `Profile::human` the move
    /// is kept until its frame (`due`): the call returns it at that frame, observes only when no valid move is kept,
    /// and returns None while the kept move waits.
    pub fn think(&mut self, m: &Match) -> Option<Suggestion> {
        let g = m.game(self.seat);
        if self.stuck || g.outcome().is_some() || g.current().is_none() {
            return None;
        }
        if self.human() && !self.interrupted(m) {
            if let Some(p) = &self.pending {
                return (p.at <= m.frame()).then(|| p.s.clone());
            }
        }
        let obs = self.observe(m);
        let s = match self.think {
            Some(budget) => {
                let t0 = std::time::Instant::now();
                self.bot.suggest(&obs, &mut || t0.elapsed() >= budget)
            }
            None => self.bot.suggest(&obs, &mut || false),
        };
        let Some(s) = s else {
            self.stuck = true;
            return None;
        };
        self.well.note(obs.pieces, &s);
        self.thought = Some(obs.frame);
        if let Some(t) = s.time {
            let soft = !m.rules().allow_hard_drop as u32;
            let base = self.last.map_or(0, |l| l.saturating_sub(soft));
            let at = m.frame().max(base + t);
            self.pending = Some(Pending {
                s: s.clone(),
                seen: Seen::of(g),
                at,
            });
            return (at == m.frame()).then_some(s);
        }
        Some(s)
    }

    /// Plays `s`, which `think` returned at this frame: sets the strategy of its kill check as the match stands now
    /// (`strategy_at`, `apply_strategy`), holds and locks. None when the seat has no piece in play any more.
    pub fn play(&mut self, m: &mut Match, s: &Suggestion) -> Option<LockResult> {
        let g = m.game(self.seat);
        let stamp = self.thought.take()?;
        if g.outcome().is_some() || g.current().is_none() {
            return None;
        }
        if self.human() {
            return self.play_human(m, s);
        }
        if let Some(st) = strategy_at(m, self.seat, s.info.kill, s.target) {
            apply_strategy(m, self.seat, st);
        }
        if s.hold {
            m.hold(self.seat);
        }
        // without hard drop the match refuses `hard` (MoveError::HardDrop): the piece is soft-dropped and locks by
        // lock delay at the next frame
        let hard = m.rules().allow_hard_drop;
        let placement = self.as_listed(m, s.placement);
        let r = m
            .lock(self.seat, placement, hard)
            .expect("a suggested placement is legal");
        self.last = Some(stamp);
        self.wait = frames_after_lock(self.frames_per_piece, s.keys(), s.wasted);
        Some(r)
    }

    /// `play` with `Profile::human`, at the kept move's frame: as `play`, but a lock the match refuses (the piece
    /// fell out of the placement's reach since the observation) is not played, and the seat observes again at the
    /// next frame. A hold before the refused lock stays done, as in the arena.
    fn play_human(&mut self, m: &mut Match, s: &Suggestion) -> Option<LockResult> {
        self.pending = None;
        if let Some(st) = strategy_at(m, self.seat, s.info.kill, s.target) {
            apply_strategy(m, self.seat, st);
        }
        if s.hold {
            m.hold(self.seat);
        }
        let hard = m.rules().allow_hard_drop;
        let placement = self.as_listed(m, s.placement);
        match m.lock(self.seat, placement, hard) {
            Ok(r) => {
                self.last = Some(m.frame() + !hard as u32);
                Some(r)
            }
            Err(_) => {
                self.retry = m.frame() + 1;
                None
            }
        }
    }

    /// `think`, then `play` at once (with `Profile::human`: None while the observed move waits for its frame).
    pub fn act(&mut self, m: &mut Match) -> Option<(Suggestion, LockResult)> {
        let s = self.think(m)?;
        let r = self.play(m, &s)?;
        Some((s, r))
    }

    /// `p` as `Match::lock` lists it. `Match::lock` accepts a placement whose cells and spin are in the list it
    /// generates (soft drop allowed, the match's gravity), whatever rotation names the cells; that list keeps one
    /// spin of each kind (none, the best other) per cell set, so a placement the bot found without soft drop (levels
    /// without spins) may carry a spin the list replaces by a better one of the same kind.
    fn as_listed(&mut self, m: &Match, p: Placement) -> Placement {
        let (g, rules) = (m.game(self.seat), m.rules());
        let Some(cur) = g.current() else {
            return p;
        };
        // src: TETR.IO client Is20G (`GetEffectiveGravity() >= boardheight`), as Match::lock
        let opts = GenOpts {
            twenty_g: rules.gravity_may_20g && g.effective_gravity() >= g.board().height() as f64,
            no_soft_drop: false,
        };
        generate(g.board(), rules, cur, opts, &mut self.moves);
        let key = cell_key(rules, p.state);
        let same = |q: &&Placement| cell_key(rules, q.state) == key;
        let mut found = self.moves.iter().filter(same);
        let exact = found.clone().find(|q| q.spin == p.spin);
        let spin = || found.find(|q| (q.spin != Spin::None) == (p.spin != Spin::None));
        exact.or_else(spin).copied().unwrap_or(p)
    }
}

/// The cells of a piece state (four, or five for the I5), sorted.
fn cell_key(rules: &RuleConfig, s: PieceState) -> [(i8, i8); 5] {
    let mut c = [(i8::MAX, i8::MAX); 5];
    for (k, &(dx, dy)) in cells(rules.kickset, s.piece, s.rot).iter().enumerate() {
        c[k] = (s.x + dx, s.y + dy);
    }
    c.sort_unstable();
    c
}

/// The targeting strategy of a move with kill check verdict `kill` and `target` (an index into the other seats in
/// seat order, as `Observation::opponents` lists them), read from the match as it is when the move is played (seats
/// that moved earlier in the same frame may have changed their targets; the arena derives it the same way from a
/// worker's `move_info`): `Manual` on the target where the rules allow it; otherwise `Eliminations` while a kill is
/// on, `Payback` when two or more living players target us, else `Even`. None in Quick Play and with at most one
/// living opponent (the bot's own reading of its observation: `Suggestion::strategy`).
// src: NOTES.md §2.7 (strategies and their target weights, as versus::Match::pick)
pub fn strategy_at(m: &Match, seat: usize, kill: bool, target: Option<usize>) -> Option<Strategy> {
    let rules = m.rules();
    let others: Vec<usize> = (0..m.players()).filter(|&q| q != seat).collect();
    let alive = others.iter().filter(|&&q| m.alive(q)).count();
    if alive < 2 || rules.mode == Mode::QuickPlay {
        return None;
    }
    if let Some(i) = target.filter(|_| rules.manual_targeting) {
        return others.get(i).map(|&q| Strategy::Manual(q as u8));
    }
    let attackers = others
        .iter()
        .filter(|&&q| m.alive(q) && m.targets(q).contains(&(seat as u8)))
        .count();
    Some(if kill {
        Strategy::Eliminations
    } else if attackers >= 2 {
        Strategy::Payback
    } else {
        Strategy::Even
    })
}

/// Sets seat `seat`'s strategy if it differs from the current one; false when unchanged or refused (the 30-frame
/// cooldown after the last change, `Manual` without manual targeting, solo and Quick Play matches).
pub fn apply_strategy(m: &mut Match, seat: usize, s: Strategy) -> bool {
    m.strategy(seat) != s && m.set_strategy(seat, s)
}

/// Moves every seat of `drivers` that is due at the match's frame, as the arena's bots move (realtime and turbo):
/// all of them observe the match first (`think`), then they play in the order of `drivers`. Returns (index into
/// `drivers`, suggestion, result) per lock.
pub fn act_due(m: &mut Match, drivers: &mut [Driver]) -> Vec<(usize, Suggestion, LockResult)> {
    let f = m.frame();
    let thoughts: Vec<(usize, Suggestion)> = drivers
        .iter_mut()
        .enumerate()
        .filter(|(_, d)| d.due(m) == Some(f))
        .filter_map(|(i, d)| d.think(m).map(|s| (i, s)))
        .collect();
    thoughts
        .into_iter()
        .filter_map(|(i, s)| drivers[i].play(m, &s).map(|r| (i, s, r)))
        .collect()
}

/// Runs `m` with `drivers` (one per bot seat; other seats must be driven elsewhere) until the match is finished, no
/// driver can act any more, or the frame passes `frame_limit`. Each step advances to the earliest due frame, or to the
/// frame the match is decided in if that comes first (a top-out between locks) or garbage voids a human seat's
/// observed move (`Driver::due`), and moves every seat due then (`act_due`). `on_lock` sees each lock: (seat, lock
/// stamp, suggestion, result).
pub fn run(
    m: &mut Match,
    drivers: &mut [Driver],
    frame_limit: u32,
    on_lock: &mut dyn FnMut(usize, u32, &Suggestion, &LockResult),
) {
    while !m.finished() && m.frame() <= frame_limit {
        let Some(f) = drivers.iter().filter_map(|d| d.due(m)).min() else {
            break;
        };
        if f > m.frame() {
            while m.frame() < f && !m.finished() {
                m.advance_to(m.frame() + 1);
                // garbage voided a human seat's observed move: it observes again now
                if drivers.iter().any(|d| d.interrupted(m)) {
                    break;
                }
            }
            continue;
        }
        for (i, s, r) in act_due(m, drivers) {
            let d = &drivers[i];
            on_lock(d.seat, d.last.unwrap_or(0), &s, &r);
        }
    }
}
