//! The bot front end (NOTES.md §3): observation → root state, the NOTES.md §3.5 mode decision (danger, emergency
//! defence, kill check, target), search, the difficulty layer of NOTES.md §3.6, and the inputs for the chosen
//! placement.

use std::sync::Arc;

use tb_engine::config::Mode;
use tb_engine::movegen::{find_path, generate, GenOpts, Input, Placement};
use tb_engine::movement::{drop_to_floor, try_shift};
use tb_engine::piece::cells;
use tb_engine::versus::Strategy;
use tb_engine::{Board, PieceState, RuleConfig, Spin};

use crate::driver::{frames_per_piece, human_floor};
use crate::eval::Evaluator;
use crate::fmath;
use crate::kill;
use crate::obs::Observation;
use crate::profile::{Human, Profile};
use crate::search::{drop_spins, Output, Params, Search};
use crate::sim::{stack_top, Pending, Sim, State};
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

/// Mean `difficulty` of the training levels' moves on a calm board (measured, NOTES.md §3.6): the human layer's
/// time and misdrop chance are centred on it, so that a level averages its `pps` and its `misdrop`.
pub const MEAN_DIFFICULTY: f64 = 0.28;

/// Frames a key press takes at least (20 keys per second): a piece's time is never below its keys' (`piece_frames`).
pub const KEY_FRAMES: u32 = 3;

/// Frames between the knots of the drift noise (`drift_noise`).
const DRIFT_FRAMES: u32 = 1_800;

/// What the bot knows about the move it chose, the inputs of `difficulty`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decision {
    /// Key presses of the path to the chosen placement (`find_path`, the final drop included; no hold, no wasted
    /// keys).
    pub keys: usize,
    /// The path tucks (a key after a soft or sonic drop) or the placement scores a spin.
    pub tuck: bool,
    /// The move holds.
    pub hold: bool,
    /// One of the placement's cells lies right over an empty cell (a new hole or overhang).
    pub covers: bool,
    /// Search scores of the chosen root move, of the best other root move (None: no other) and the median root move.
    pub chosen: f32,
    pub alternative: Option<f32>,
    pub median: f32,
}

/// Decision difficulty in [0, 1] (NOTES.md §3.6): a weighted sum of 0.25 × the keys beyond the first two (4 or more
/// count fully), 0.2 for a tuck or spin, 0.1 for a hold, 0.2 for a newly covered cell and 0.25 × closeness, where
/// closeness = 1 − (chosen − alternative) / (best of the two − median), clamped to [0, 1]: 0 when the chosen move is
/// as far above the best alternative as the best move is above the median one, 1 when the alternative scores as
/// well (or better: the noise or the temperature picked a worse move), 1 when every root move scores the same, 0
/// without an alternative. Score differences enter only as a ratio, so the weights' scale does not matter.
pub fn difficulty(d: &Decision) -> f32 {
    let extra = (d.keys.saturating_sub(2).min(4)) as f32 / 4.0;
    let close = match d.alternative {
        None => 0.0,
        Some(alt) if !(d.chosen.is_finite() && alt.is_finite()) => {
            if d.chosen.is_finite() {
                0.0
            } else {
                1.0
            }
        }
        Some(alt) => {
            let spread = d.chosen.max(alt) - d.median;
            if spread > 0.0 {
                1.0 - ((d.chosen - alt) / spread).clamp(0.0, 1.0)
            } else {
                1.0
            }
        }
    };
    (0.25 * extra
        + 0.2 * d.tuck as u8 as f32
        + 0.1 * d.hold as u8 as f32
        + 0.2 * d.covers as u8 as f32
        + 0.25 * close)
        .clamp(0.0, 1.0)
}

/// Draws of the jitter a piece's time may take to reach the floor (`piece_frames`).
const TIME_DRAWS: usize = 8;

/// A piece's time in frames with the human layer (NOTES.md §3.6): `fpp` × a log-normal factor of mean 1 (σ =
/// `spread`, `z()` a standard normal draw) × (1 − hesitation × `MEAN_DIFFICULTY` + hesitation × `d`) × (1 +
/// pressure × `danger`) × (1 + drift × `drift`), rounded, plus `KEY_FRAMES` per wasted key. A time below
/// `driver::human_floor(fpp)` draws the factor again (up to `TIME_DRAWS` draws, then the floor), so that no single
/// time piles up at the floor; at least `KEY_FRAMES` per key of the move (`keys`, the hold and the wasted keys
/// included).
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
    let think = (1.0 - hes * MEAN_DIFFICULTY + hes * d as f64).max(0.0);
    let base = fpp as f64
        * think
        * (1.0 + h.pressure as f64 * danger as f64)
        * (1.0 + h.drift as f64 * drift as f64);
    let floor = human_floor(fpp);
    let t = (0..TIME_DRAWS)
        .map(|_| (base * fmath::exp(spread * z() as f64 - spread * spread / 2.0)).round() as u32)
        .find(|&t| t >= floor)
        .unwrap_or(floor);
    t.saturating_add(wasted as u32 * KEY_FRAMES)
        .max(keys as u32 * KEY_FRAMES)
}

/// The misdrop chance with the human layer: `misdrop` × (1 + 2 `d`) / (1 + 2 `MEAN_DIFFICULTY`) × (1 + pressure ×
/// `danger`), at most 0.5.
pub fn misdrop_chance(misdrop: f32, h: &Human, d: f32, danger: f32) -> f64 {
    let scale = (1.0 + 2.0 * d as f64) / (1.0 + 2.0 * MEAN_DIFFICULTY);
    (misdrop as f64 * scale * (1.0 + h.pressure as f64 * danger as f64)).min(0.5)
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
                nodes: 0,
            }
        };
        self.target = verdict.target;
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
        let choice = if prof.temperature > 0.0 {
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
        let chosen = out.roots[choice];
        let mut pv = out.pv(choice).to_vec();
        let nodes = out.nodes + verdict.nodes;

        let start = if chosen.hold {
            let piece = obs.hold.unwrap_or_else(|| obs.queue[0]);
            Search::spawn(&params, &obs.board, piece, params.root_clutch())
        } else {
            obs.current
        };
        let mut placement = chosen.placement;
        // the human layer (NOTES.md §3.6): the decision's difficulty, from the intended move
        let mut path = None;
        let human = prof.human.map(|h| {
            let keys = find_path(&obs.board, rules, start, placement, opts)
                .expect("every generated placement has a path");
            let others = || {
                out.roots
                    .iter()
                    .enumerate()
                    .filter(move |&(i, _)| i != choice)
                    .map(|(_, r)| r.score)
            };
            let mut finite: Vec<f32> = out
                .roots
                .iter()
                .map(|r| r.score)
                .filter(|s| s.is_finite())
                .collect();
            finite.sort_by(f32::total_cmp);
            let d = difficulty(&Decision {
                keys: keys.len(),
                tuck: tucks(&keys) || placement.spin != Spin::None,
                hold: chosen.hold,
                covers: covers(rules, &obs.board, placement.state),
                chosen: chosen.score,
                alternative: others().reduce(f32::max),
                median: finite
                    .get(finite.len() / 2)
                    .copied()
                    .unwrap_or(chosen.score),
            });
            path = Some(keys);
            (h, d)
        });
        let misdrop = match &human {
            Some((h, d)) => rng.float() < misdrop_chance(prof.misdrop, h, *d, danger),
            None => rng.float() < prof.misdrop as f64,
        };
        if misdrop {
            generate(&obs.board, rules, start, opts, &mut self.moves);
            if !prof.spins {
                drop_spins(&mut self.moves);
            }
            if let Some(n) = neighbour(rules, &self.moves, placement, &mut rng) {
                placement = n;
                pv = vec![n];
            }
        }
        let mut inputs = match path {
            Some(p) if placement == chosen.placement => p,
            _ => find_path(&obs.board, rules, start, placement, opts)
                .expect("every generated placement has a path"),
        };
        let wasted = if rng.float() < prof.finesse_error as f64 {
            add_redundant_shift(rules, &obs.board, start, opts, &mut inputs)
        } else {
            0
        };
        // its own generator, so that the draws above are those of a level without the human layer
        let time = human.map(|(h, d)| {
            let mut r = Rng((self.seed ^ hash).rotate_left(29) ^ 0x6a09_e667_f3bc_c909);
            let keys = chosen.hold as usize + inputs.len();
            let drift = drift_noise(self.seed, obs.frame);
            piece_frames(
                &h,
                fpp,
                d,
                danger,
                drift,
                &mut || r.gaussian(),
                keys,
                wasted,
            )
        });
        Some(Suggestion {
            hold: chosen.hold,
            placement,
            inputs,
            wasted,
            time,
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
            },
        })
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
