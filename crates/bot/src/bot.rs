//! The bot front end (NOTES.md §3): observation → root state, the NOTES.md §3.5 mode decision (danger, emergency
//! defence, kill check, target), search, the difficulty layer of NOTES.md §3.6 (noise and slips for the standard
//! levels; deliberate misses, pauses and key times for the human layer), and the inputs for the chosen placement.

use std::sync::Arc;

use tb_engine::config::{Mode, Objective};
use tb_engine::movegen::{find_path, generate, GenOpts, Input, Placement};
use tb_engine::movement::{drop_to_floor, try_shift};
use tb_engine::piece::cells;
use tb_engine::versus::Strategy;
use tb_engine::{Board, Piece, PieceState, RuleConfig, Spin};

use crate::driver::{frames_per_piece, human_floor};
use crate::eval::Evaluator;
use crate::fmath;
use crate::kill;
use crate::obs::Observation;
use crate::profile::{Human, Profile};
use crate::search::{drop_spins, Output, Params, RootMove, Search, DEAD};
use crate::sim::{stack_top, Outcome, Pending, Sim, State};
use crate::weights::Weights;

/// What the search saw and decided (reported with every suggestion).
#[derive(Clone, Debug, PartialEq)]
pub struct SearchInfo {
    /// Child evaluations.
    pub nodes: u64,
    /// Length of `pv`.
    pub depth: u8,
    /// Search score of the chosen root move (before the difficulty layer's noise).
    pub score: f32,
    /// The kill overrides of NOTES.md §3.5 were active.
    pub kill: bool,
    /// NOTES.md §3.5 danger ∈ [0, 1] the weights were blended with (1 in emergency defence).
    pub danger: f32,
    /// Largest attack the kill check expects to land within 4 locks (0 when no opponent was within reach).
    pub spike: u16,
    /// The chosen placement and the line the search expects to follow it.
    pub pv: Vec<Placement>,
    /// With `Profile::human`: the scoring chance on offer (`chance` of the search's best move), taken or not.
    pub chance: Option<Chance>,
    /// With `Profile::human`: what the bot let go on purpose at this move (NOTES.md §3.6); None when nothing.
    pub missed: Option<Missed>,
    /// With `Profile::human`: how hard the position is to decide, which the piece's time was drawn with (`difficulty`
    /// of the search's best move; 1 with a T-spin or an all clear on offer), whatever the bot then plays. None
    /// without it.
    pub difficulty: Option<f32>,
}

/// The kinds of scoring chance (`chance`, NOTES.md §3.6). Each has its own rate of being given up (`Human::rate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chance {
    /// Four or more lines, whatever else the lock is (an all clear of four lines too).
    FourLines,
    /// A T-spin, mini or full.
    TSpin,
    /// An all clear of fewer lines without a T-spin.
    AllClear,
    /// A spin of another piece.
    Spin,
}

impl Chance {
    pub const ALL: [Chance; 4] = [
        Chance::FourLines,
        Chance::TSpin,
        Chance::AllClear,
        Chance::Spin,
    ];
}

/// Something the bot let go on purpose (`Profile::human`, NOTES.md §3.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Missed {
    /// The search's best move was a scoring chance and the bot played another move: what that chance would have
    /// scored (the lines as the lock scores them).
    Chance {
        piece: Piece,
        lines: u8,
        spin: Spin,
        all_clear: bool,
    },
    /// The kill check found a finishing blow and the bot let the opponent live: it played another move than the one it
    /// goes for the kill with, one that finishes nobody (`kill::finishing_lines`). Never while the garbage on its way
    /// already buries the opponent (`kill::Verdict::buried`): then nothing at all is let go.
    Finish,
    /// A deliberately weaker placement: (best − it) / (best − median root), over the search scores.
    Placement { loss: f32 },
    /// A line cleared early (`Human::skim`): the search's best move cleared nothing and was no chance, and the bot
    /// cleared a single that sends nothing instead.
    Skim,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// Hold first; `placement` is then a placement of the piece that comes out of hold (or of the next piece when
    /// the hold slot is empty).
    pub hold: bool,
    pub placement: Placement,
    /// Key presses from the piece's position (after the hold, if any) to the lock (`movegen::find_path`: ending with
    /// `HardDrop`, or `SonicDrop` when the rules disable hard drop), to be sent as the path contract on
    /// `movegen::Input` says. Under 20G (`Observation::twenty_g`) the piece starts on the floor (one still in the air,
    /// e.g. spawned during a gravity grace, is let fall first), the hold and all keys go on one subframe with no time
    /// passing between them (`DasLeft` / `DasRight` tapped until blocked), and `SonicDrop` means: hold soft drop
    /// until the piece has landed, then release it before the next key.
    pub inputs: Vec<Input>,
    /// Keys of `inputs` that a finesse error added (`Profile::finesse_error`; 0 without one). They cost time before
    /// the next piece: `driver::frames_after_lock` (with `Profile::human`, `time` includes them).
    pub wasted: u8,
    /// With `Profile::human`: this piece's own time in frames, from the last lock to this one (`piece_frames`; the
    /// pacing rule is `driver::Driver::due`). None without it.
    pub time: Option<u32>,
    /// With `Profile::human`: for every key the frontend presses (the hold, if any, then `inputs`), the frame after
    /// the last lock at which it is pressed (`key_times`): strictly increasing, at least `KEY_FRAMES` apart, the
    /// first not before `driver::human_floor`, the last equal to `time`. None without it.
    pub key_times: Option<Vec<u32>>,
    /// Opponent to send to: an index into `Observation::opponents` (None without kill logic or a living opponent).
    pub target: Option<usize>,
    /// Targeting strategy for the match (`driver::apply_strategy`); None when it cannot matter (solo, Quick Play,
    /// at most one living opponent).
    pub strategy: Option<Strategy>,
    pub info: SearchInfo,
}

impl Suggestion {
    /// The keys a frontend presses for this move: the hold, if any, then `inputs` (TBP `move_info.inputs`).
    pub fn keys(&self) -> usize {
        self.hold as usize + self.inputs.len()
    }
}

/// splitmix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    fn float(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        (self.float() * n as f64) as usize
    }

    /// Standard normal (Marsaglia's polar method; `fmath::ln` and `sqrt` are bit-identical on every target).
    fn gaussian(&mut self) -> f32 {
        loop {
            let u = 2.0 * self.float() - 1.0;
            let v = 2.0 * self.float() - 1.0;
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                return (u * (-2.0 * fmath::ln(s) / s).sqrt()) as f32;
            }
        }
    }
}

/// Hash of everything in an observation the bot uses: the per-move random stream is a function of (seed,
/// observation), so a suggestion does not depend on earlier calls.
fn observation_hash(obs: &Observation) -> u64 {
    let mut h = Rng(obs.board.hash());
    let mut feed = |v: u64| {
        h.0 ^= v;
        h.next();
    };
    let c = obs.current;
    feed(
        c.piece as u64 | (c.rot as u64) << 8 | (c.x as u8 as u64) << 16 | (c.y as u8 as u64) << 24,
    );
    feed(obs.hold.map_or(7, |p| p as u64) | (obs.can_hold as u64) << 8);
    for &p in &obs.queue {
        feed(p as u64);
    }
    for &n in &obs.bag {
        feed(n as u64);
    }
    feed(obs.b2b as u16 as u64 | (obs.combo as u16 as u64) << 16 | (obs.pieces as u64) << 32);
    feed(obs.frame as u64 | (obs.sent_total as u64) << 32);
    feed(obs.multiplier.to_bits() ^ obs.garbage_cap as u64);
    for i in &obs.incoming {
        feed(i.amount as u64 | (i.ready_frame as u64) << 16 | (i.sender as u64) << 48);
    }
    feed(obs.targeted_by as u64);
    for o in &obs.opponents {
        feed(o.board.hash() ^ o.pending as u64);
        feed(
            o.hold.map_or(7, |p| p as u64)
                | (o.b2b as u16 as u64) << 8
                | (o.combo as u16 as u64) << 24,
        );
        feed(o.alive as u64 | (o.targets_me as u64) << 1 | (o.pps.to_bits() as u64) << 2);
        for &p in &o.queue {
            feed(p as u64);
        }
    }
    h.0
}

/// The mean `difficulty` of a human layer that does not state its own (`Human::mean_difficulty`): about the mean of
/// the training levels' moves on a calm board (NOTES.md §3.6).
pub const MEAN_DIFFICULTY: f64 = 0.36;

/// Frames between two key presses at least (20 keys per second): a piece's time leaves room for its keys
/// (`piece_frames`, `key_times`).
pub const KEY_FRAMES: u32 = 3;

/// Frames between the knots of the drift noise (`drift_noise`).
const DRIFT_FRAMES: u32 = 1_800;

/// Closeness (`difficulty`) from which the two best moves are as good as equal: a hard decision.
pub const CLOSE_CALL: f32 = 0.998;

/// What the search says about a position's best move, the inputs of `difficulty`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    /// Key presses of the path to the best placement (`find_path`, the final drop included; no hold).
    pub keys: usize,
    /// The path tucks (a key after a soft or sonic drop) or the placement scores a spin.
    pub tuck: bool,
    /// The move holds.
    pub hold: bool,
    /// One of the placement's cells lies right over an empty cell (a new hole or overhang).
    pub covers: bool,
    /// Search scores of the best root move, of the best other root move (None: no other) and the median root move that
    /// survives.
    pub best: f32,
    pub alternative: Option<f32>,
    pub median: f32,
}

/// Decision difficulty in [0, 1] (NOTES.md §3.6): 1 when the two best moves are as good as equal (closeness at least
/// `CLOSE_CALL`), else a weighted sum of 0.25 × the keys beyond the first two (4 or more count fully), 0.2 for a tuck
/// or spin, 0.1 for a hold, 0.2 for a newly covered cell and 0.25 × closeness, where closeness = 1 − (best −
/// alternative) / (best − median), clamped to [0, 1]: 0 when the best move is as far above the next best as above the
/// median one, 1 when the next best scores as well or every root move scores the same, 0 without an alternative. Score
/// differences enter only as a ratio, so the weights' scale does not matter.
pub fn difficulty(d: &Decision) -> f32 {
    let extra = (d.keys.saturating_sub(2).min(4)) as f32 / 4.0;
    let close = match d.alternative {
        None => 0.0,
        Some(alt) if !(d.best.is_finite() && alt.is_finite()) => (!d.best.is_finite()) as u8 as f32,
        Some(alt) => {
            let lead = d.best - d.median;
            if lead > 0.0 {
                1.0 - ((d.best - alt) / lead).clamp(0.0, 1.0)
            } else {
                1.0
            }
        }
    };
    if close >= CLOSE_CALL {
        return 1.0;
    }
    0.25 * extra
        + 0.2 * d.tuck as u8 as f32
        + 0.1 * d.hold as u8 as f32
        + 0.2 * d.covers as u8 as f32
        + 0.25 * close
}

/// Draws of the jitter a piece's time may take to reach its least time (`piece_frames`).
const TIME_DRAWS: usize = 8;

/// A piece's time in frames with the human layer (NOTES.md §3.6): `fpp` × a log-normal factor of mean 1 (σ =
/// `spread`, `z()` a standard normal draw) × (1 − hesitation × `mean_difficulty` + hesitation × `d`; `h` holds the
/// mean difficulty in force under the spin rule, `Human::mean_difficulty_under`) × (1 +
/// pressure × `danger`) × (1 + drift × `drift`), rounded, plus `KEY_FRAMES` per wasted key. Its least time leaves
/// room for the keys: `driver::human_floor(fpp)` + `KEY_FRAMES` per key after the first (`keys`: the hold and the
/// wasted keys included). A time below it, or below a piece's own edge up to 2 frames later, draws the factor again (up
/// to `TIME_DRAWS` draws); then the least time plus a small jitter (0 to 4 frames, most often 2): no single time piles
/// up, neither at the least time nor right after a sharp edge.
#[allow(clippy::too_many_arguments)]
pub fn piece_frames(
    h: &Human,
    fpp: u32,
    d: f32,
    danger: f32,
    drift: f32,
    z: &mut dyn FnMut() -> f32,
    keys: usize,
    wasted: u8,
) -> u32 {
    let spread = h.spread as f64;
    let hes = h.hesitation as f64;
    let think = (1.0 - hes * h.mean_difficulty as f64 + hes * d as f64).max(0.0);
    let base = fpp as f64
        * think
        * (1.0 + h.pressure as f64 * danger as f64)
        * (1.0 + h.drift as f64 * drift as f64);
    let least = human_floor(fpp) + KEY_FRAMES * (keys.max(1) as u32 - 1);
    let wasted = wasted as u32 * KEY_FRAMES;
    let edge = least + (z() + 1.0).round().clamp(0.0, 2.0) as u32;
    (0..TIME_DRAWS)
        .map(|_| {
            (base * fmath::exp(spread * z() as f64 - spread * spread / 2.0)).round() as u32 + wasted
        })
        .find(|&t| t >= edge)
        .unwrap_or_else(|| least + (z() + 2.0).round().clamp(0.0, 4.0) as u32)
}

/// The longest a human seat's piece may take (frames after the last lock; NOTES.md §3.6): a person does not let the
/// piece land and lock by itself while thinking. The observation comes `human_floor(fpp)` frames after the last
/// lock at the latest (later only when the piece spawns late or garbage makes the seat look again: the move is then
/// earlier than this assumes); from there the piece falls to its floor at the gravity of the observation's frame
/// and locks half a lock delay after landing at the latest. Never below the time the keys need.
pub fn self_lock_cap(rules: &RuleConfig, obs: &Observation, fpp: u32, keys: usize) -> u32 {
    let least = human_floor(fpp) + KEY_FRAMES * (keys.max(1) as u32 - 1);
    let fall = (obs.current.y as i32 - drop_to_floor(&obs.board, rules, obs.current).y as i32)
        .unsigned_abs();
    let g = if obs.twenty_g {
        f64::INFINITY
    } else {
        rules.gravity.at(obs.frame)
    };
    let lands = if g > 0.0 {
        fall as f64 / g
    } else {
        f64::INFINITY
    };
    let wait = lands + rules.lock_delay.at(obs.frame) / 2.0;
    let cap = human_floor(fpp) as f64 + wait.min(1e6);
    (cap as u32).max(least)
}

/// The press frames of a move's `keys` keys within its `time` (frames after the last lock; NOTES.md §3.6): the piece
/// waits, then the keys follow each other a steady gap apart, about a tenth of the piece time `fpp` (3 to 6
/// frames), a frame longer or shorter now and then (`z()` a standard normal draw per gap: beyond ±1.15), the last
/// at `time`. In a hard decision (`hover`: difficulty 1) the piece hovers before the drop: the last gap is at least a
/// third of `time`. Keys that do not fit after `floor` shrink the gaps, the hover first, never below `KEY_FRAMES`
/// (`piece_frames` leaves room for them).
pub fn key_times(
    time: u32,
    floor: u32,
    fpp: u32,
    keys: usize,
    hover: bool,
    z: &mut dyn FnMut() -> f32,
) -> Vec<u32> {
    let steady = (fpp as f64 / 10.0).round().clamp(3.0, 6.0) as u32;
    let mut gaps: Vec<u32> = (1..keys)
        .map(|_| {
            let v = z();
            (steady + (v > 1.15) as u32 - (v < -1.15) as u32).max(KEY_FRAMES)
        })
        .collect();
    if let (true, Some(last)) = (hover, gaps.last_mut()) {
        *last = (*last).max((time as f64 / 3.0).round() as u32);
    }
    let room = time.saturating_sub(floor);
    while gaps.iter().sum::<u32>() > room {
        // the largest gap, the last of equals (the hover first)
        let Some(i) = (0..gaps.len())
            .filter(|&i| gaps[i] > KEY_FRAMES)
            .max_by_key(|&i| gaps[i])
        else {
            break;
        };
        gaps[i] -= 1;
    }
    let mut at = time.saturating_sub(gaps.iter().sum::<u32>());
    let mut out = vec![at];
    for g in gaps {
        at += g;
        out.push(at);
    }
    out.truncate(keys);
    out
}

/// The scoring chance a lock is, if any (NOTES.md §3.6): four or more lines (as the lock scores them), else a T-spin,
/// else an all clear, else a spin of another piece. A spin is one when it clears lines and sends at least one line
/// (before cancelling): a spin that sends nothing is a plain clear. In 40 Lines nothing is a chance: attack is worth
/// nothing there.
pub fn chance(rules: &RuleConfig, o: &Outcome) -> Option<Chance> {
    let spin = o.spin != Spin::None && o.lines > 0 && o.raw.total() > 0;
    if matches!(rules.objective, Objective::Lines(_)) {
        None
    } else if o.lines >= 4 {
        Some(Chance::FourLines)
    } else if spin && o.piece == Piece::T {
        Some(Chance::TSpin)
    } else if o.pc {
        Some(Chance::AllClear)
    } else {
        spin.then_some(Chance::Spin)
    }
}

/// A generator keyed by (`seed`, `salt`, `k`): the deliberate layer's draws that hold over several pieces.
fn keyed(seed: u64, salt: u64, k: u64) -> Rng {
    Rng(seed ^ salt ^ k.wrapping_mul(0x9e37_79b9_7f4a_7c15))
}

/// The piece numbered `pieces` (pieces placed before it) is the one of its run of `every` pieces that goes to a
/// deliberately weaker spot (`Human::mistake_every`; 0 = never): one piece per run, drawn from (`seed`, run index).
pub fn mistake_due(seed: u64, pieces: u32, every: u32) -> bool {
    every > 0
        && keyed(seed, 0x2545_f491_4f6c_dd1d, (pieces / every) as u64).below(every as usize) as u32
            == pieces % every
}

/// Pieces a decision to let a finishing blow go holds for (`finish_missed`).
pub const FINISH_RUN: u32 = 7;

/// Pieces a decision to give up scoring chances holds for (`chance_missed`).
pub const CHANCE_RUN: u32 = 10;

/// A finishing blow is let go at piece `pieces` (`Human::miss`): one draw per run of `FINISH_RUN` pieces from
/// (`seed`, `pieces / FINISH_RUN`), so that the decision holds while the blow is on.
pub fn finish_missed(seed: u64, pieces: u32, miss: f32) -> bool {
    keyed(seed, 0x5851_f42d_4c95_7f2d, (pieces / FINISH_RUN) as u64).float() < miss as f64
}

/// Scoring chances of the rate `miss` are given up at piece `pieces` (`Human::rate`): one draw per run of `CHANCE_RUN`
/// pieces from (`seed`, `pieces / CHANCE_RUN`), so that a chance given up is not taken one or two pieces later while it
/// is still there (a chance often stays: a T-spin slot waits for the next T, the hold keeps the piece). All kinds
/// share the draw: a run in which a likelier chance is given up gives up the ones easier to miss too.
pub fn chance_missed(seed: u64, pieces: u32, miss: f32) -> bool {
    keyed(seed, 0x1405_7b7e_f767_814f, (pieces / CHANCE_RUN) as u64).float() < miss as f64
}

/// A line may be skimmed at this move (`Human::skim`): one draw per move, from (`seed`, the observation's `hash`).
fn skims(seed: u64, hash: u64, skim: f32) -> bool {
    keyed(seed ^ hash, 0x3c6e_f372_fe94_f82b, 0).float() < skim as f64
}

/// Smooth noise in [−1, 1] over game time: values uniform in [−1, 1] at knots every `DRIFT_FRAMES` frames, drawn from
/// `seed` and the knot's index, eased between them (smoothstep). A function of (seed, frame) only.
pub fn drift_noise(seed: u64, frame: u32) -> f32 {
    let knot = |i: u32| {
        let mut r =
            Rng(seed ^ 0xd1b5_4a32_d192_ed03 ^ (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        2.0 * r.float() - 1.0
    };
    let k = frame / DRIFT_FRAMES;
    let t = (frame % DRIFT_FRAMES) as f64 / DRIFT_FRAMES as f64;
    let s = t * t * (3.0 - 2.0 * t);
    (knot(k) * (1.0 - s) + knot(k + 1) * s) as f32
}

/// The cells of `s` on `board`: one of them lies right over an empty cell that is not the piece's own.
fn covers(rules: &RuleConfig, board: &Board, s: PieceState) -> bool {
    let c = cells(rules.kickset, s.piece, s.rot);
    let own = |x: i32, y: i32| {
        c.iter()
            .any(|&(dx, dy)| s.x as i32 + dx as i32 == x && s.y as i32 + dy as i32 == y)
    };
    c.iter().any(|&(dx, dy)| {
        let (x, y) = (s.x as i32 + dx as i32, s.y as i32 + dy as i32 - 1);
        y >= 0 && !board.occupied(x, y) && !own(x, y)
    })
}

/// A key after a soft or sonic drop: the path tucks.
fn tucks(inputs: &[Input]) -> bool {
    inputs
        .iter()
        .position(|&i| matches!(i, Input::SoftDrop | Input::SonicDrop))
        .is_some_and(|i| i + 1 < inputs.len())
}

pub struct Bot {
    rules: Arc<RuleConfig>,
    weights: Weights,
    profile: Profile,
    seed: u64,
    eval: Evaluator,
    search: Search,
    /// The deliberate layer's restricted searches (`give_up`), apart from `search` so that `last_search` stays the
    /// main one.
    second: Search,
    moves: Vec<Placement>,
    /// Target of the last suggestion (hysteresis), valid for `opponents` opponents.
    target: Option<usize>,
    opponents: usize,
}

impl Bot {
    pub fn new(rules: Arc<RuleConfig>, weights: Weights, profile: Profile, seed: u64) -> Self {
        Bot {
            eval: Evaluator::new(&rules),
            rules,
            weights,
            profile,
            seed,
            search: Search::new(),
            second: Search::new(),
            moves: Vec::new(),
            target: None,
            opponents: 0,
        }
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The main search of the last `suggest` (after the kill check's pre-passes): its root moves are the placements
    /// the bot considered, equal resulting states merged (`search`), when the node budget covered the first ply. An
    /// inspection hook for tests and tools.
    pub fn last_search(&self) -> &Output {
        self.search.output()
    }

    /// The move to play. Deterministic for a fixed (observation, weights, profile, seed) when `profile.nodes > 0`;
    /// time-bound (`out_of_time`) otherwise. None only when no legal placement exists. Only `target` depends on earlier
    /// calls (hysteresis, reset when the number of opponents changes), and in time-bound searches the pass sizes (from
    /// how far the last time-bound search got, `Search::run`).
    pub fn suggest(
        &mut self,
        obs: &Observation,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Option<Suggestion> {
        let rules = &*self.rules;
        let prof = self.profile;
        let hash = observation_hash(obs);
        let mut rng = Rng(self.seed ^ hash);
        let fpp = frames_per_piece(prof.pps);
        let sim = Sim::new(rules, obs, fpp, rng.next());
        let root = State::root(obs);
        let hold = rules.hold && prof.hold;
        let emergency = kill::emergency(&sim, &self.weights, &root, obs, hold);
        let danger = if emergency {
            1.0
        } else {
            // The stack alone: the search prices pending garbage itself (on the meter, or entering the searched boards
            // in a free-for-all, `Sim::advance_search`), and lines our next clears cancel must not switch the whole
            // search to the defensive weights. (Counting the meter here when the garbage enters the search: royale
            // with 8 seats, head-to-head 0.511 [0.455, 0.568], no gain; NOTES.md §3.10.)
            let stack = State {
                garbage: Pending::default(),
                ..root.clone()
            };
            let d = self.eval.danger(&self.weights, &stack, 0);
            if magnet(rules, obs) {
                d.max(self.weights.magnet)
            } else {
                d
            }
        };
        // Going for the kill only while our own stack is safe (`kill_safe_height`); targets are chosen anyway.
        let kill_safe =
            !emergency && self.eval.stack_fraction(&root, 2 * fpp) <= self.weights.kill_safe_height;
        let opts = gen_opts(&prof, obs);
        let (seq, len) = kill::sequence(obs.current.piece, &obs.queue);
        let total: u32 = obs.bag.iter().map(|&n| n as u32).sum();
        let bag = obs.bag.map(|n| {
            if total == 0 {
                1.0 / 7.0
            } else {
                n as f32 / total as f32
            }
        });
        let mut params = Params {
            sim: &sim,
            eval: &self.eval,
            weights: &self.weights,
            root,
            start: obs.current,
            seq,
            len,
            hold_root: hold && obs.can_hold,
            hold,
            last_cleared: obs.last_cleared,
            opts,
            spins: prof.spins,
            depth: (prof.max_depth.max(1) as usize).min(len),
            max_width: prof.max_width as usize,
            diversity: prof.diversity as usize,
            bag,
            speculate: prof.speculate,
            root_filter: None,
        };

        if obs.opponents.len() != self.opponents {
            self.opponents = obs.opponents.len();
            self.target = None;
        }
        let verdict = if prof.kill_logic {
            let attack_w = self.weights.for_mode(0.0, false, true);
            kill::check(
                &mut self.search,
                &params,
                obs,
                &self.weights,
                &attack_w,
                prof.pps,
                prof.nodes,
                self.target,
                kill_safe,
                out_of_time,
            )
        } else {
            kill::Verdict {
                kill: false,
                spike: 0,
                target: None,
                buried: false,
                nodes: 0,
            }
        };
        self.target = verdict.target;
        // The human layer's deliberate moves (NOTES.md §3.6): on a calm board, that is out of danger with the garbage
        // due within the next two pieces counted too, or the bot gives up the very clear that would save it from that
        // garbage. Below the higher ranks people also let things go in trouble (`Human::miss_in_danger`), but not
        // with garbage about to come in, nor in emergency defence.
        let soon = 2 * fpp;
        let calm =
            !emergency && danger.max(self.eval.danger(&self.weights, &params.root, soon)) < 0.5;
        let garbage_due = params
            .root
            .garbage
            .active(params.root.frame.saturating_add(soon))
            > 0;
        let in_trouble =
            !calm && !emergency && !garbage_due && prof.human.is_some_and(|h| h.miss_in_danger);
        let let_live = verdict.kill
            && calm
            && prof
                .human
                .is_some_and(|h| finish_missed(self.seed, obs.pieces, h.miss));
        // (a blow let go too: the main search finds the move that goes for the kill, the one not to play then)
        let weights = self.weights.for_mode(danger, emergency, verdict.kill);
        params.weights = &weights;
        let budget = if prof.nodes > 0 {
            prof.nodes - verdict.nodes as u32
        } else {
            0
        };
        let out = self.search.run(&params, budget, out_of_time);
        if out.roots.is_empty() {
            return None;
        }

        // Difficulty (NOTES.md §3.6): noise on the root scores, then softmax sampling or the best move.
        let mut scores: Vec<f32> = out.roots.iter().map(|r| r.score).collect();
        if prof.eval_noise > 0.0 {
            for s in scores.iter_mut().filter(|s| s.is_finite()) {
                *s += prof.eval_noise * rng.gaussian();
            }
        }
        let mut choice = if prof.temperature > 0.0 {
            let top = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let weight = |s: f32| fmath::exp(((s - top) / prof.temperature) as f64);
            let sum: f64 = scores.iter().map(|&s| weight(s)).sum();
            let mut x = rng.float() * sum;
            let mut pick = out.best;
            for (i, &s) in scores.iter().enumerate().filter(|(_, s)| s.is_finite()) {
                pick = i;
                x -= weight(s);
                if x < 0.0 {
                    break;
                }
            }
            pick
        } else {
            let mut best = 0;
            for (i, &s) in scores.iter().enumerate() {
                if s > scores[best] {
                    best = i;
                }
            }
            best
        };
        // the median root that survives: the fixed score of a death (`DEAD`) says nothing about how close the others
        // are
        let mut alive: Vec<f32> = out
            .roots
            .iter()
            .map(|r| r.score)
            .filter(|&s| s > DEAD / 2.0)
            .collect();
        alive.sort_by(f32::total_cmp);
        let median = alive.get(alive.len() / 2).copied();

        let mut on_offer = None;
        // a T-spin or an all clear is on offer: the hard decision, whether the bot takes it or not
        let mut hard = false;
        let mut missed = None;
        // a given-up chance or finishing blow: the move of the restricted search (`give_up`, `spare`), its line and its
        // nodes
        let mut given_up = None;
        let mut extra_nodes = 0;
        if prof.human.is_some() {
            let after: Vec<(State, Outcome)> = out
                .roots
                .iter()
                .map(|r| {
                    let held = r.hold.then_some(obs.current.piece);
                    sim.advance_search(&params.root, r.placement, held)
                })
                .collect();
            let best = out.best;
            let o = &after[best].1;
            on_offer = chance(rules, o);
            hard = on_offer == Some(Chance::TSpin) || (on_offer.is_some() && o.pc);
            let roots = Roots {
                rules,
                out,
                after: &after,
            };
            // a weaker placement and a skim cover no new cell: placements that cover cells pile up into a board the bot
            // no longer clears (calm solo games topped out by the dozen; NOTES.md §3.6)
            let covered = |st: &State| {
                let f = self.eval.features(st);
                f.holes + f.overhangs
            };
            // the stack alone, as a fraction of the field
            let height = |st: &State| {
                let stack = State {
                    garbage: Pending::default(),
                    ..st.clone()
                };
                self.eval.stack_fraction(&stack, 0)
            };
            let (cells_before, height_before) = (covered(&params.root), height(&params.root));
            // in trouble whatever is played instead leaves the stack no higher than it was
            let no_worse = |st: &State| !in_trouble || height(st) <= height_before;
            let safe = |st: &State| {
                let stack = State {
                    garbage: Pending::default(),
                    ..st.clone()
                };
                (in_trouble || self.eval.danger(&self.weights, &stack, 0) < 0.5)
                    && no_worse(st)
                    && covered(st) <= cells_before
            };
            // (nor is anything let go while garbage already on its way puts the opponent out: nobody is spared then)
            match prof
                .human
                .filter(|_| (calm || in_trouble) && !verdict.buried)
            {
                Some(_) if let_live => {
                    let quiet = self.weights.for_mode(danger, emergency, false);
                    let p = Params {
                        weights: &quiet,
                        ..params.clone()
                    };
                    let least = kill::finishing_lines(&sim, obs);
                    let other = spare(
                        &mut self.second,
                        &p,
                        out.roots[best],
                        least,
                        budget,
                        out_of_time,
                    );
                    if let Some((r, line, n)) = other {
                        given_up = Some((r, line));
                        extra_nodes = n;
                        missed = Some(Missed::Finish);
                    }
                }
                // going for the kill: that is one decision, no other mistake is made under it
                Some(_) if verdict.kill => {}
                Some(h) if on_offer.is_some() => {
                    // an open well given up once is taken the next time
                    let again = on_offer == Some(Chance::FourLines) && obs.well_left;
                    let rate = on_offer.map_or(0.0, |c| h.rate(c));
                    if !again && chance_missed(self.seed, obs.pieces, rate) {
                        let other = give_up(
                            &mut self.second,
                            &params,
                            out.roots[best],
                            no_worse,
                            budget,
                            out_of_time,
                        );
                        if let Some((r, line, n)) = other {
                            given_up = Some((r, line));
                            extra_nodes = n;
                            missed = Some(Missed::Chance {
                                piece: o.piece,
                                lines: o.lines,
                                spin: o.spin,
                                all_clear: o.pc,
                            });
                        }
                    }
                }
                Some(h) => {
                    let weaker = median
                        .filter(|_| calm && mistake_due(self.seed, obs.pieces, h.mistake_every))
                        .and_then(|m| roots.weaker(m, h.mistake_size, safe));
                    if let Some((j, loss)) = weaker {
                        choice = j;
                        missed = Some(Missed::Placement { loss });
                    } else if !matches!(rules.objective, Objective::Lines(_))
                        && after[best].1.lines == 0
                        && skims(self.seed, hash, h.skim)
                    {
                        // (in 40 Lines every line counts: a line cleared early is no waste there)
                        if let Some(j) = roots.single(safe) {
                            choice = j;
                            missed = Some(Missed::Skim);
                        }
                    }
                }
                None => {}
            }
        }
        let verdict = kill::Verdict {
            kill: verdict.kill && missed != Some(Missed::Finish),
            ..verdict
        };
        let (chosen, mut pv) = match given_up {
            Some((r, line)) => (r, line),
            None => (out.roots[choice], out.pv(choice).to_vec()),
        };
        let nodes = out.nodes + verdict.nodes + extra_nodes;

        let start_of = |r: &RootMove| {
            if r.hold {
                let piece = obs.hold.unwrap_or_else(|| obs.queue[0]);
                Search::spawn(&params, &obs.board, piece, params.root_clutch())
            } else {
                obs.current
            }
        };
        let start = start_of(&chosen);
        let mut placement = chosen.placement;
        // The human layer (NOTES.md §3.6): how hard the position is to decide, from the search's best move whatever is
        // played, so that a pause never tells what the bot does next. Four lines and a finishing blow have no pause of
        // their own: they are plain to see.
        let human = prof.human.map(|h| {
            let h = Human {
                mean_difficulty: h.mean_difficulty_under(rules.spins),
                ..h
            };
            if hard {
                return (h, 1.0);
            }
            let best = out.roots[out.best];
            let keys = find_path(&obs.board, rules, start_of(&best), best.placement, opts)
                .expect("every generated placement has a path");
            let others = out.roots.iter().enumerate().filter(|&(i, _)| i != out.best);
            let d = difficulty(&Decision {
                keys: keys.len(),
                tuck: tucks(&keys) || best.placement.spin != Spin::None,
                hold: best.hold,
                covers: covers(rules, &obs.board, best.placement.state),
                best: best.score,
                alternative: others.map(|(_, r)| r.score).reduce(f32::max),
                median: median.unwrap_or(best.score),
            });
            (h, d)
        });
        if rng.float() < prof.misdrop as f64 {
            generate(&obs.board, rules, start, opts, &mut self.moves);
            if !prof.spins {
                drop_spins(&mut self.moves);
            }
            if let Some(n) = neighbour(rules, &self.moves, placement, &mut rng) {
                placement = n;
                pv = vec![n];
            }
        }
        let mut inputs = find_path(&obs.board, rules, start, placement, opts)
            .expect("every generated placement has a path");
        let wasted = if rng.float() < prof.finesse_error as f64 {
            add_redundant_shift(rules, &obs.board, start, opts, &mut inputs)
        } else {
            0
        };
        // its own generator, so that the draws above are those of a level without the human layer
        let timing = human.map(|(h, d)| {
            let mut r = Rng((self.seed ^ hash).rotate_left(29) ^ 0x6a09_e667_f3bc_c909);
            let keys = chosen.hold as usize + inputs.len();
            let drift = drift_noise(self.seed, obs.frame);
            let time = piece_frames(
                &h,
                fpp,
                d,
                danger,
                drift,
                &mut || r.gaussian(),
                keys,
                wasted,
            )
            .min(self_lock_cap(rules, obs, fpp, keys));
            let at = key_times(time, human_floor(fpp), fpp, keys, d >= 1.0, &mut || {
                r.gaussian()
            });
            (time, at)
        });
        let (time, key_times) = timing.unzip();
        let difficulty = human.map(|(_, d)| d);
        Some(Suggestion {
            hold: chosen.hold,
            placement,
            inputs,
            wasted,
            time,
            key_times,
            target: verdict.target,
            strategy: strategy(rules, obs, &verdict),
            info: SearchInfo {
                nodes,
                depth: pv.len() as u8,
                score: chosen.score,
                kill: verdict.kill,
                danger,
                spike: verdict.spike,
                pv,
                chance: on_offer,
                missed,
                difficulty,
            },
        })
    }
}

/// The cells a placement covers, sorted.
fn cells_of(rules: &RuleConfig, s: PieceState) -> Vec<(i32, i32)> {
    let mut c: Vec<(i32, i32)> = cells(rules.kickset, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| (s.x as i32 + dx as i32, s.y as i32 + dy as i32))
        .collect();
    c.sort_unstable();
    c
}

/// A move of a restricted search with its line and the nodes searched for it.
type Other = (RootMove, Vec<Placement>, u64);

/// The move that gives up the chance of the best root `best` (NOTES.md §3.6): the best of the root moves that put the
/// same piece somewhere else, are no chance themselves and leave a stack that is `fine`, else (none playable) of those
/// of any piece (`restricted`). None: every other root move is a chance, not `fine` or dies.
fn give_up(
    search: &mut Search,
    params: &Params,
    best: RootMove,
    fine: impl Fn(&State) -> bool,
    budget: u32,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Option<Other> {
    let rules = params.sim.rules();
    let spot = cells_of(rules, best.placement.state);
    let plain = |pl: Placement, held: Option<Piece>| {
        let (st, o) = params.sim.advance_search(&params.root, pl, held);
        chance(rules, &o).is_none() && fine(&st)
    };
    let elsewhere = |pl: Placement, held: Option<Piece>| {
        pl.state.piece == best.placement.state.piece
            && cells_of(rules, pl.state) != spot
            && plain(pl, held)
    };
    restricted(search, params, [&elsewhere, &plain], budget, out_of_time)
}

/// The move that lets an opponent live (NOTES.md §3.6): the best of the root moves that differ from `best`, the move
/// that goes for the kill (another piece or other cells), and send fewer than `least` lines (`kill::finishing_lines`);
/// among them those that are no chance, when one is playable (`restricted`). None: no such move, or it dies.
fn spare(
    search: &mut Search,
    params: &Params,
    best: RootMove,
    least: u32,
    budget: u32,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Option<Other> {
    let rules = params.sim.rules();
    let spot = cells_of(rules, best.placement.state);
    let spares = |pl: Placement, held: Option<Piece>| {
        let o = params.sim.advance_search(&params.root, pl, held).1;
        let differs =
            pl.state.piece != best.placement.state.piece || cells_of(rules, pl.state) != spot;
        (differs && o.attack() < least).then_some(o)
    };
    let quiet = |pl: Placement, held: Option<Piece>| {
        spares(pl, held).is_some_and(|o| chance(rules, &o).is_none())
    };
    let any = |pl: Placement, held: Option<Piece>| spares(pl, held).is_some();
    restricted(search, params, [&quiet, &any], budget, out_of_time)
}

/// A search of `budget` nodes over the root moves the first filter accepts, else (none playable) those the second
/// accepts: of its root moves that survive the best-scoring one whose principal variation scores no chance in its next
/// two plies (the bot does not make up for a miss at once), else its best.
fn restricted(
    search: &mut Search,
    params: &Params,
    filters: [&dyn Fn(Placement, Option<Piece>) -> bool; 2],
    budget: u32,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Option<Other> {
    let mut nodes = 0;
    for filter in filters {
        let p = Params {
            root_filter: Some(filter),
            ..params.clone()
        };
        let out = search.run(&p, budget, out_of_time);
        nodes += out.nodes;
        let mut order: Vec<usize> = (0..out.roots.len())
            .filter(|&i| out.roots[i].score > DEAD / 2.0)
            .collect();
        order.sort_by(|&a, &b| {
            out.roots[b]
                .score
                .total_cmp(&out.roots[a].score)
                .then(a.cmp(&b))
        });
        let quiet = order.iter().copied().find(|&i| !pv_scores(params, out, i));
        if let Some(i) = quiet.or(order.first().copied()) {
            return Some((out.roots[i], out.pv(i).to_vec(), nodes));
        }
    }
    None
}

/// The principal variation of root `i` of `out` scores a chance in its next two plies (after the root's own lock),
/// replayed with the search's transition.
fn pv_scores(params: &Params, out: &Output, i: usize) -> bool {
    let sim = params.sim;
    let pv = out.pv(i);
    let held = out.roots[i].hold.then_some(params.seq[0]);
    let mut st = sim.advance_search(&params.root, pv[0], held).0;
    for &p in pv.iter().skip(1).take(2) {
        let q = st.queue_pos as usize;
        if q >= params.len {
            break;
        }
        // a placement of another piece than the one due used hold
        let due = params.seq[q];
        let (next, o) = sim.advance_search(&st, p, (p.state.piece != due).then_some(due));
        if chance(sim.rules(), &o).is_some() {
            return true;
        }
        st = next;
    }
    false
}

/// The root moves of a search with the state and outcome of each one's own lock (the search's transition,
/// `Sim::advance_search`): the deliberately weaker placement and the line to skim (NOTES.md §3.6).
struct Roots<'a> {
    rules: &'a RuleConfig,
    out: &'a Output,
    after: &'a [(State, Outcome)],
}

impl Roots<'_> {
    /// A deliberately weaker placement: among the roots with a finite score that are no chance and place no I (an I
    /// put elsewhere wrecks the stack built for it: calm solo games topped out about twice as often), the one whose
    /// relative loss (best − it) / (best − `median`) is nearest to `size` and within 0.15 of it, whose resulting
    /// state is `safe`. (root, relative loss); None when no root qualifies or every root scores alike.
    fn weaker(
        &self,
        median: f32,
        size: f32,
        safe: impl Fn(&State) -> bool,
    ) -> Option<(usize, f32)> {
        let roots = &self.out.roots;
        let top = roots[self.out.best].score;
        let lead = top - median;
        if lead <= 0.0 {
            return None;
        }
        let mut near: Vec<(f32, usize, f32)> = (0..roots.len())
            .filter(|&i| {
                i != self.out.best
                    && roots[i].score.is_finite()
                    && chance(self.rules, &self.after[i].1).is_none()
                    && self.after[i].1.piece != Piece::I
            })
            .map(|i| {
                let loss = (top - roots[i].score) / lead;
                ((loss - size).abs(), i, loss)
            })
            .filter(|&(dist, _, _)| dist <= 0.15)
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        near.into_iter()
            .find(|&(_, i, _)| safe(&self.after[i].0))
            .map(|(_, i, loss)| (i, loss))
    }

    /// A line to skim: the best-scoring root (the first of equals) whose own lock clears exactly one line without a
    /// spin, is no chance and sends no attack, and whose resulting state is `safe`.
    fn single(&self, safe: impl Fn(&State) -> bool) -> Option<usize> {
        let roots = &self.out.roots;
        let mut plain: Vec<usize> = (0..roots.len())
            .filter(|&i| {
                let o = &self.after[i].1;
                roots[i].score.is_finite()
                    && o.lines == 1
                    && o.spin == Spin::None
                    && !o.pc
                    && o.raw.total() == 0
            })
            .collect();
        plain.sort_by(|&a, &b| roots[b].score.total_cmp(&roots[a].score).then(a.cmp(&b)));
        plain.into_iter().find(|&i| safe(&self.after[i].0))
    }
}

/// The targeting strategy for the situation the kill check sees: `Manual` on its target where the rules allow it;
/// otherwise `Eliminations` (weighted toward high stacks and full meters) when a kill is on, `Payback` when two or
/// more players target us, else `Even`. `Random` is never better than `Even` here (same expected spread, more
/// variance). None in Quick Play (no strategies) and with at most one living opponent (it is the target anyway).
// src: TETR.IO client SetStrategy / UpdateStrategy (strategies and their target weights, as versus::Match::pick;
// NOTES.md §2.7)
fn strategy(rules: &RuleConfig, obs: &Observation, v: &kill::Verdict) -> Option<Strategy> {
    let alive = obs.opponents.iter().filter(|o| o.alive).count();
    if alive < 2 || rules.mode == Mode::QuickPlay {
        return None;
    }
    if let Some(i) = v.target.filter(|_| rules.manual_targeting) {
        return Some(Strategy::Manual(obs.opponents[i].seat as u8));
    }
    let attackers = obs
        .opponents
        .iter()
        .filter(|o| o.alive && o.targets_me)
        .count();
    Some(if v.kill {
        Strategy::Eliminations
    } else if attackers >= 2 {
        Strategy::Payback
    } else {
        Strategy::Even
    })
}

/// Our stack is at least as high as every living opponent's, with two or more of them alive: the stack that
/// targeting gravitates to (`Eliminations`, and players without an attacker picking the highest stack). Never in
/// Quick Play, where each attack picks its target by climb, not by stack.
fn magnet(rules: &RuleConfig, obs: &Observation) -> bool {
    let mut alive = obs.opponents.iter().filter(|o| o.alive);
    let ours = stack_top(&obs.board);
    rules.mode != Mode::QuickPlay
        && alive.clone().nth(1).is_some()
        && alive.all(|o| stack_top(&o.board) <= ours)
}

/// Move generation options of a profile for an observation: 20G as the observation says, no soft drop for levels
/// that play without spins (which the search also keeps from spin placements, `search::drop_spins`).
pub(crate) fn gen_opts(prof: &Profile, obs: &Observation) -> GenOpts {
    GenOpts {
        twenty_g: obs.twenty_g,
        no_soft_drop: !prof.spins,
    }
}

/// A uniformly chosen placement of `moves` next to `p` (other cells): the same rotation one column over, or the
/// same column one rotation over (column = leftmost cell).
fn neighbour(
    rules: &RuleConfig,
    moves: &[Placement],
    p: Placement,
    rng: &mut Rng,
) -> Option<Placement> {
    let left = |s: PieceState| {
        s.x as i32
            + cells(rules.kickset, s.piece, s.rot)
                .iter()
                .map(|c| c.0 as i32)
                .min()
                .unwrap_or(0)
    };
    let (x0, r0) = (left(p.state), p.state.rot as i32);
    let near = |m: &&Placement| {
        let dx = (left(m.state) - x0).abs();
        let dr = (m.state.rot as i32 - r0).rem_euclid(4);
        dx + dr.min(4 - dr) == 1
    };
    let count = moves.iter().filter(near).count();
    (count > 0).then(|| *moves.iter().filter(near).nth(rng.below(count)).unwrap())
}

/// Prepends a shift and its reverse when that round trip leaves the piece exactly where it started (under 20G each
/// shift moves one cell at the piece's height and then slams, as the path contract says; the start is slammed too),
/// so the path still locks the same placement. Returns the keys added (2, or 0 when neither round trip exists).
fn add_redundant_shift(
    rules: &RuleConfig,
    board: &Board,
    start: PieceState,
    opts: GenOpts,
    inputs: &mut Vec<Input>,
) -> u8 {
    let fall = |s: PieceState| {
        if opts.twenty_g {
            drop_to_floor(board, rules, s)
        } else {
            s
        }
    };
    let s0 = fall(start);
    for (dx, pair) in [
        (-1, [Input::Left, Input::Right]),
        (1, [Input::Right, Input::Left]),
    ] {
        let back = try_shift(board, rules, s0, dx)
            .map(fall)
            .and_then(|s| try_shift(board, rules, s, -dx))
            .map(fall);
        if back == Some(s0) {
            inputs.splice(0..0, pair);
            return 2;
        }
    }
    0
}
