//! Batches of games between two weight sets ("side 0" and "side 1") through the bench harness (`tb_cli`): every
//! seat a `tb_bot::Driver` on a `versus::Match` at a fixed node budget and PPS, adjudicated after a piece cap.
//! - Match presets (1v1, N-player, Quick Play): the sides take alternating seats and every seed is played twice, the
//!   second time with the seat assignment rotated by one (the sides swap seats).
//! - Solo presets: both sides play the same seed alone; the better objective wins (fewer pieces to the line goal
//!   (`Lines`, 40L), more points by the time limit (`Timed`, Blitz), more points after the piece cap (`None`, Zen)),
//!   a run that does not reach its objective (tops out, misses the line goal within the piece cap, stops before the
//!   time limit or the piece cap) loses. Zen cannot top out for good: with infinite stock a top-out revives the run
//!   on an empty board after `REVIVE_DELAY` frames with the score kept, so it counts only through the score it costs
//!   (lost board, B2B, combo and hold; no lock-count penalty, the pause takes frames, not pieces).
//!
//! A batch can be cut short between games (`Arena::play`'s `stop`): the games in progress finish, no new one starts.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tb_bot::{Profile, Profiles, Weights};
use tb_cli::{elo, frame_limit, parallel, play_match, solo, wilson, MatchResult, Side};
use tb_engine::config::{Mode, Objective};
use tb_engine::game::Outcome as GameOutcome;
use tb_engine::versus::MAX_PLAYERS;
use tb_engine::RuleConfig;

/// What a preset plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// `seats` bots in one match (1v1, free-for-all, Quick Play); placement from the harness.
    Match { seats: usize },
    /// 1-seat runs towards the preset's objective (`None`: the score after `--max-pieces` locks, Zen).
    Solo(Objective),
}

/// The default number of players of a preset: 2 (versus), 8 (royale), 4 (Quick Play), 1 (solo, Zen included).
pub fn default_players(rules: &RuleConfig) -> usize {
    match rules.mode {
        Mode::Versus => 2,
        Mode::Royale => 8,
        Mode::QuickPlay => 4,
        Mode::Solo => 1,
    }
}

/// The default games per iteration of a preset: `tune::ZEN_GAMES` for zen (and any solo preset scored after the
/// piece cap), else `tune::GAMES`.
pub fn default_games(rules: &RuleConfig) -> u32 {
    match (rules.mode, rules.objective) {
        (Mode::Solo, Objective::None) => crate::tune::ZEN_GAMES,
        _ => crate::tune::GAMES,
    }
}

impl Kind {
    pub fn new(rules: &RuleConfig, players: usize) -> Result<Kind, String> {
        match rules.mode {
            Mode::Solo if players != 1 => Err("solo presets are played by 1 player".to_string()),
            Mode::Solo => Ok(Kind::Solo(rules.objective)),
            _ if !(2..=MAX_PLAYERS).contains(&players) => Err(format!(
                "match presets need 2..={MAX_PLAYERS} players (a match holds at most {MAX_PLAYERS})"
            )),
            _ => Ok(Kind::Match { seats: players }),
        }
    }

    /// Seats per game.
    pub fn seats(&self) -> usize {
        match self {
            Kind::Match { seats } => *seats,
            Kind::Solo(_) => 1,
        }
    }

    /// Seeds needed for `games` games: matches play each seed twice (mirrored), solo runs once per side.
    pub fn seeds_for(&self, games: u32) -> usize {
        match self {
            Kind::Match { .. } => games.div_ceil(2) as usize,
            Kind::Solo(_) => games as usize,
        }
    }
}

/// Side 0's result in one game.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outcome {
    /// Matches: (mean placement of side 1 − mean placement of side 0) / (seats / 2) ∈ [−1, 1] (1v1: +1 win, −1
    /// loss, 0 draw); solo: the sign of side 0's objective advantage.
    pub diff: f64,
    /// Share of the (side 0 seat, side 1 seat) pairs in which side 0 placed better, ties ½ (1v1: 1 / ½ / 0); solo:
    /// 1 / ½ / 0.
    pub share: f64,
    /// Matches: mean placement of side 0's seats.
    pub place: Option<f64>,
}

/// Seat `i` plays side `(i + rotation) % 2`: alternating seats, `rotation` 1 = the mirrored game.
pub(crate) fn seat_sides(seats: usize, rotation: usize) -> Vec<usize> {
    (0..seats).map(|i| (i + rotation) % 2).collect()
}

/// Side 0's outcome in a match whose seats played `sides`.
pub(crate) fn match_outcome(r: &MatchResult, sides: &[usize]) -> Outcome {
    let of = |s: usize| -> Vec<f64> {
        (0..sides.len())
            .filter(|&i| sides[i] == s)
            .map(|i| r.place[i])
            .collect()
    };
    let (zero, one) = (of(0), of(1));
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut share = 0.0;
    for a in &zero {
        for b in &one {
            share += if a < b {
                1.0
            } else if a == b {
                0.5
            } else {
                0.0
            };
        }
    }
    Outcome {
        diff: (mean(&one) - mean(&zero)) / (sides.len() as f64 / 2.0),
        share: share / (zero.len() * one.len()) as f64,
        place: Some(mean(&zero)),
    }
}

/// A solo run's objective, higher is better; None unless the run reached it (the line goal within the piece cap,
/// the time limit alive, `cap` locks without an objective: Zen). The zen cap counts the locks the harness saw
/// (`Solo::locks`), not the game's piece counter, which restarts at every zen level and revive.
fn objective(o: Objective, r: &tb_cli::Solo, cap: u32) -> Option<f64> {
    let g = r.m.game(0);
    match o {
        Objective::None => (r.locks >= cap && g.outcome().is_none()).then(|| g.score() as f64),
        _ => matches!(g.outcome(), Some(GameOutcome::Cleared { .. })).then(|| match o {
            Objective::Lines(_) => -(r.locks as f64),
            _ => g.score() as f64,
        }),
    }
}

/// Side 0's outcome on one seed from both runs' objectives.
pub(crate) fn solo_outcome(zero: Option<f64>, one: Option<f64>) -> Outcome {
    let diff = match (zero, one) {
        (Some(a), Some(b)) => {
            if a > b {
                1.0
            } else if a < b {
                -1.0
            } else {
                0.0
            }
        }
        (Some(_), None) => 1.0,
        (None, Some(_)) => -1.0,
        (None, None) => 0.0,
    };
    Outcome {
        diff,
        share: (diff + 1.0) / 2.0,
        place: None,
    }
}

/// Plays batches for one preset.
pub struct Arena {
    pub rules: Arc<RuleConfig>,
    pub kind: Kind,
    /// The builtin `max` profile at the run's node budget and PPS (same for every seat).
    pub profile: Profile,
    pub max_pieces: u32,
    pub threads: usize,
}

impl Arena {
    pub fn new(
        rules: RuleConfig,
        players: usize,
        nodes: u32,
        pps: f32,
        max_pieces: u32,
        threads: usize,
    ) -> Result<Arena, String> {
        let kind = Kind::new(&rules, players)?;
        if nodes == 0 {
            return Err("--nodes must be positive (games are node-bounded)".to_string());
        }
        let profile = Profile {
            nodes,
            think_ms: 0,
            pps,
            ..*Profiles::builtin().get("max").expect("builtin max")
        };
        Ok(Arena {
            rules: Arc::new(rules),
            kind,
            profile,
            max_pieces,
            threads,
        })
    }

    /// Side 0 (`sides[0]`) against side 1 on `seeds`: matches give two games per seed (seed `k` = games 2k and
    /// 2k + 1, the second rotated), solo one per seed. Results in that order, independent of the thread count.
    /// `stop` is asked before every game (two per seed); once it says yes no game starts: Err holds the results of
    /// the seeds before the first one left incomplete.
    pub fn play(
        &self,
        sides: [Weights; 2],
        seeds: &[u32],
        stop: &(dyn Fn() -> bool + Sync),
    ) -> Result<Vec<Outcome>, Vec<Outcome>> {
        let side = |s: usize| Side {
            weights: sides[s],
            profile: self.profile,
        };
        // the seeds whose two jobs both ran, up to the first that did not
        fn complete<T>(jobs: Vec<Option<T>>) -> Vec<[T; 2]> {
            let mut it = jobs.into_iter();
            std::iter::from_fn(|| match (it.next()?, it.next()?) {
                (Some(a), Some(b)) => Some([a, b]),
                _ => None,
            })
            .collect()
        }
        let out: Vec<Outcome> = match self.kind {
            Kind::Match { seats } => {
                let limit = frame_limit(&[side(0), side(1)], self.max_pieces);
                let jobs = parallel(2 * seeds.len(), self.threads, usize::MAX, |j| {
                    (!stop()).then(|| {
                        let who = seat_sides(seats, j % 2);
                        let players: Vec<Side> = who.iter().map(|&s| side(s)).collect();
                        let r = play_match(&self.rules, &players, seeds[j / 2], limit);
                        match_outcome(&r, &who)
                    })
                });
                complete(jobs).into_iter().flatten().collect()
            }
            Kind::Solo(o) => {
                let cap = match o {
                    Objective::Lines(_) | Objective::None => self.max_pieces,
                    Objective::Timed { .. } => u32::MAX,
                };
                let jobs = parallel(2 * seeds.len(), self.threads, usize::MAX, |j| {
                    (!stop()).then(|| {
                        objective(
                            o,
                            &solo(&self.rules, side(j % 2), seeds[j / 2], cap, 0.0, 0),
                            cap,
                        )
                    })
                });
                complete(jobs)
                    .into_iter()
                    .map(|[a, b]| solo_outcome(a, b))
                    .collect()
            }
        };
        let per_seed = match self.kind {
            Kind::Match { .. } => 2,
            Kind::Solo(_) => 1,
        };
        if out.len() == per_seed * seeds.len() {
            Ok(out)
        } else {
            Err(out)
        }
    }
}

/// When a validation was played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Check {
    /// The regular check every `--validate-every` iterations.
    Periodic,
    /// The confirmation after a periodic check reached 75%.
    Confirm,
    /// At the end of a session, on seeds of its own (`State::final_rng`).
    Final,
}

impl Check {
    pub fn name(self) -> &'static str {
        match self {
            Check::Periodic => "periodic",
            Check::Confirm => "confirmation",
            Check::Final => "final",
        }
    }
}

/// The tuned weights (side 0) against the start weights.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Validation {
    /// Iteration after which it was played.
    pub k: u32,
    pub check: Check,
    pub games: u32,
    /// Mean `Outcome::share`: the score (W + D/2) / N in 1v1 and solo, the pairwise win rate in N-player games.
    pub win_rate: f64,
    /// 95% Wilson interval of the win rate over `games`.
    pub lo: f64,
    pub hi: f64,
    /// 400·log10(p / (1 − p)) of the win rate and of its interval bounds.
    pub elo: f64,
    pub elo_lo: f64,
    pub elo_hi: f64,
    /// Matches with more than 2 seats: mean placement of the tuned weights' seats.
    pub mean_place: Option<f64>,
}

impl Validation {
    /// From the outcomes of a batch (at least one).
    pub fn new(k: u32, check: Check, out: &[Outcome], seats: usize) -> Validation {
        let n = out.len() as f64;
        let win_rate = out.iter().map(|o| o.share).sum::<f64>() / n;
        let (lo, hi) = wilson(win_rate, n);
        let places: Vec<f64> = out.iter().filter_map(|o| o.place).collect();
        Validation {
            k,
            check,
            games: out.len() as u32,
            win_rate,
            lo,
            hi,
            // (+ 0.0: no "-0" at p = ½)
            elo: elo(win_rate) + 0.0,
            elo_lo: elo(lo),
            elo_hi: elo(hi),
            mean_place: (seats > 2 && !places.is_empty())
                .then(|| places.iter().sum::<f64>() / places.len() as f64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tb_engine::presets::preset;

    fn result(place: &[f64]) -> MatchResult {
        let n = place.len();
        MatchResult {
            place: place.to_vec(),
            first: vec![0.0; n],
            adjudicated: false,
            attack: vec![0; n],
            pieces: vec![0; n],
            kills: vec![0; n],
            altitude: vec![0.0; n],
            floor: vec![0; n],
            out: vec![None; n],
            play: vec![Default::default(); n],
        }
    }

    #[test]
    fn seats_alternate_and_the_mirror_swaps_them() {
        assert_eq!(seat_sides(2, 0), [0, 1]);
        assert_eq!(seat_sides(2, 1), [1, 0]);
        assert_eq!(seat_sides(5, 0), [0, 1, 0, 1, 0]);
        assert_eq!(seat_sides(5, 1), [1, 0, 1, 0, 1]);
        for n in 2..9 {
            let (a, b) = (seat_sides(n, 0), seat_sides(n, 1));
            assert!(a.iter().zip(&b).all(|(x, y)| x != y));
        }
    }

    #[test]
    fn outcomes_from_placements() {
        // 1v1: win, loss, draw
        let w = match_outcome(&result(&[1.0, 2.0]), &[0, 1]);
        assert_eq!((w.diff, w.share), (1.0, 1.0));
        let l = match_outcome(&result(&[1.0, 2.0]), &[1, 0]);
        assert_eq!((l.diff, l.share), (-1.0, 0.0));
        let d = match_outcome(&result(&[1.5, 1.5]), &[0, 1]);
        assert_eq!((d.diff, d.share), (0.0, 0.5));
        // 4 seats, side 0 takes places 1 and 2: the best possible result
        let best = match_outcome(&result(&[1.0, 3.0, 2.0, 4.0]), &[0, 1, 0, 1]);
        assert_eq!((best.diff, best.share, best.place), (1.0, 1.0, Some(1.5)));
        // places 1 and 4 against 2 and 3: even
        let even = match_outcome(&result(&[1.0, 2.0, 4.0, 3.0]), &[0, 1, 0, 1]);
        assert_eq!((even.diff, even.share), (0.0, 0.5));
        // 3 seats, side 0 on seats 0 and 2 places 1 and 3, side 1 places 2: pairs (1<2) (3>2)
        let odd = match_outcome(&result(&[1.0, 2.0, 3.0]), &[0, 1, 0]);
        assert_eq!(odd.share, 0.5);
        assert_eq!(odd.diff, 0.0);
        // solo: fewer pieces / more points win, a failed run loses, two failed runs tie
        assert_eq!(solo_outcome(Some(-100.0), Some(-102.0)).diff, 1.0);
        assert_eq!(solo_outcome(Some(5.0), Some(5.0)).share, 0.5);
        assert_eq!(solo_outcome(None, Some(-300.0)).diff, -1.0);
        assert_eq!(solo_outcome(Some(-300.0), None).diff, 1.0);
        assert_eq!(solo_outcome(None, None).diff, 0.0);
    }

    #[test]
    fn kinds_by_preset() {
        let p = |n: &str| preset(n).unwrap();
        let k = |n: &str| Kind::new(&p(n), default_players(&p(n)));
        assert_eq!(k("tetra-league-s2"), Ok(Kind::Match { seats: 2 }));
        assert_eq!(k("royale"), Ok(Kind::Match { seats: 8 }));
        assert_eq!(k("quick-play"), Ok(Kind::Match { seats: 4 }));
        assert_eq!(k("40l"), Ok(Kind::Solo(Objective::Lines(40))));
        assert!(matches!(
            k("blitz"),
            Ok(Kind::Solo(Objective::Timed { .. }))
        ));
        assert_eq!(k("zen"), Ok(Kind::Solo(Objective::None)));
        assert!(Kind::new(&p("zen"), 2).is_err());
        assert!(Kind::new(&p("custom"), 1).is_err());
        assert!(Kind::new(&p("40l"), 2).is_err());
        assert_eq!(Kind::Match { seats: 2 }.seeds_for(100), 50);
        assert_eq!(Kind::Solo(Objective::Lines(40)).seeds_for(100), 100);
    }

    #[test]
    fn a_match_holds_at_most_99_seats() {
        let royale = preset("royale").unwrap();
        assert_eq!(Kind::new(&royale, 99), Ok(Kind::Match { seats: 99 }));
        assert!(Kind::new(&royale, 100).unwrap_err().contains("99"));
    }

    /// A timed run counts only when it reached the time limit (here it stops after 5 pieces, alive).
    #[test]
    fn a_timed_run_that_stopped_early_has_no_objective() {
        let rules = Arc::new(preset("blitz").unwrap());
        let o = rules.objective;
        let side = Side {
            weights: Weights::default(),
            profile: Profile {
                nodes: 2000,
                ..*Profiles::builtin().get("max").unwrap()
            },
        };
        let short = solo(&rules, side, 7, 5, 0.0, 0);
        assert!(!short.m.game(0).is_dead());
        assert_eq!(objective(o, &short, u32::MAX), None);
        let full = solo(&rules, side, 7, u32::MAX, 0.0, 0);
        assert!(objective(o, &full, u32::MAX).is_some_and(|s| s > 0.0));
    }

    /// Zen never ends (infinite stock: a top-out revives on an empty board, the score stays) and restarts the
    /// game's piece and line counters at every zen level: a zen run is cut and scored after exactly the cap of locks
    /// the harness counts itself, across level-ups, and is deterministic for a seed.
    #[test]
    fn a_zen_run_is_scored_after_exactly_the_piece_cap() {
        let rules = Arc::new(preset("zen").unwrap());
        let side = Side {
            weights: Weights::default(),
            profile: Profile {
                nodes: 200,
                ..*Profiles::builtin().get("max").unwrap()
            },
        };
        let cap = 400;
        let r = solo(&rules, side, 5, cap, 0.0, 0);
        let g = r.m.game(0);
        assert_eq!(r.locks, cap);
        assert!(g.outcome().is_none() && !r.m.finished());
        assert!(g.zen_level() > 1, "level {}", g.zen_level());
        assert!(
            g.pieces() < cap,
            "the game's counter restarted at the level-up"
        );
        assert_eq!(objective(Objective::None, &r, cap), Some(g.score() as f64));
        let again = solo(&rules, side, 5, cap, 0.0, 0);
        assert_eq!(
            objective(Objective::None, &again, cap),
            Some(g.score() as f64)
        );
        // a run that ends before the cap (here: a cap the run was not given) has no objective
        assert_eq!(objective(Objective::None, &r, cap + 1), None);
    }

    /// Hand-computed: Wilson at z = 1.96 for p = 0.75, n = 100 is [0.65695, 0.82455]; Elo(0.75) = 400·log10 3 =
    /// 190.85, Elo(0.8) = 400·log10 4 = 240.82; p = 0.5, n = 8 gives [0.2152, 0.7848] and Elo ±225.
    #[test]
    fn validation_statistics() {
        let won = Outcome {
            diff: 1.0,
            share: 1.0,
            place: Some(1.0),
        };
        let lost = Outcome {
            diff: -1.0,
            share: 0.0,
            place: Some(2.0),
        };
        let out: Vec<Outcome> = (0..100)
            .map(|i| if i % 4 == 0 { lost } else { won })
            .collect();
        let v = Validation::new(3, Check::Periodic, &out, 2);
        assert_eq!((v.games, v.win_rate), (100, 0.75));
        assert!((v.lo - 0.65695).abs() < 5e-5, "{}", v.lo);
        assert!((v.hi - 0.82455).abs() < 5e-5, "{}", v.hi);
        assert!((v.elo - 190.85).abs() < 0.01, "{}", v.elo);
        assert!((v.elo_lo - 400.0 * (0.65695f64 / 0.34305).log10()).abs() < 0.1);
        assert_eq!(v.mean_place, None);
        assert!((elo(0.8) - 240.82).abs() < 0.01);
        let even: Vec<Outcome> = (0..8)
            .map(|i| if i % 2 == 0 { lost } else { won })
            .collect();
        let v = Validation::new(1, Check::Final, &even, 4);
        assert!((v.lo - 0.2152).abs() < 5e-5 && (v.hi - 0.7848).abs() < 5e-5);
        assert!((v.elo_hi - 225.0).abs() < 1.0 && (v.elo_lo + 225.0).abs() < 1.0);
        assert_eq!(v.mean_place, Some(1.5));
    }
}
