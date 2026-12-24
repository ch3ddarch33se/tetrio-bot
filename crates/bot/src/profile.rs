//! Difficulty profiles (NOTES.md §3.6): the six built-in levels and the eight training levels.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use tb_engine::config::SpinRule;

use crate::bot::Chance;
use crate::search::MAX_PIECES;

/// How strong and how fast the bot plays. Search limits apply first; the error terms are applied to its choice.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Pieces per second the caller paces the bot to (the search estimates garbage timing from it).
    pub pps: f32,
    /// Thinking time per move in milliseconds: positive for a time-bound level (`nodes == 0`), else 0 (a
    /// node-bound search is deterministic and ignores the clock), which a node-bound level may leave out.
    #[serde(default)]
    pub think_ms: u32,
    /// Child evaluations per search: positive for a node-bound level, 0 for a time-bound one (`think_ms`).
    pub nodes: u32,
    /// Most states kept per search layer; 0 = unlimited.
    pub max_width: u32,
    /// Beam diversity: in every layer after the first, the best node of each of this many best root moves is
    /// expanded first (0 = off).
    pub diversity: u32,
    /// Most plies searched (the search goes at most as deep as the current piece plus the visible queue).
    pub max_depth: u8,
    /// Standard deviation of the Gaussian noise added to root move scores.
    pub eval_noise: f32,
    /// Softmax temperature for sampling among root moves; 0 = always the best.
    pub temperature: f32,
    /// Probability of replacing the choice by a neighbouring legal placement.
    pub misdrop: f32,
    /// Probability per move of inserting a redundant key pair into the suggestion's key presses
    /// (`Suggestion::wasted`); the wasted keys cost time before the next piece (`driver::frames_after_lock`).
    pub finesse_error: f32,
    /// Soft drop and spins allowed (false = rotations and shifts at spawn height, then hard drop, and no placement
    /// that scores a spin, under 20G too: `search::drop_spins`).
    pub spins: bool,
    /// Hold allowed.
    pub hold: bool,
    /// Opponent-aware kill check and target selection (NOTES.md §3.5).
    pub kill_logic: bool,
    /// Expected value over the unknown next piece at the leaves (bag-expectation tail; searches below 8 000 nodes
    /// skip it, see `search::MIN_TAIL_BUDGET`).
    pub speculate: bool,
    /// Human-like pace and deliberate mistakes (absent: one lock every `frames_after_lock` frames, no deliberate
    /// mistakes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<Human>,
}

/// How a level plays like a person (NOTES.md §3.6): each piece takes its own time (`Suggestion::time`), longer for
/// a harder decision (`bot::difficulty`; hardest with a T-spin or an all clear on offer, taken or not) and under
/// danger, and the bot sometimes lets a chance go on purpose (`SearchInfo::missed`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Human {
    /// Relative random variation of a piece's time: σ of its log-normal factor (mean 1).
    pub spread: f32,
    /// Extra time, in piece times, for the hardest decision (difficulty 1) over the easiest.
    pub hesitation: f32,
    /// The decision difficulty (`bot::difficulty`) that takes one piece time: the level's mean over calm play, fitted
    /// so that it averages its `pps` over the first two minutes of a round. Absent: `bot::MEAN_DIFFICULTY`. It holds
    /// under Tetra League's spin rule (all-mini+), under all-mini and mini-only, and wherever the class of the spin
    /// rule in force has none of its own below (`mean_difficulty_under`): the more placements are spins, the harder
    /// the decisions.
    #[serde(default = "mean_difficulty")]
    pub mean_difficulty: f32,
    /// `mean_difficulty` under T-spins and T-spins+. Absent: `mean_difficulty`, as for the next four.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_difficulty_t_spins: Option<f32>,
    /// Under all and all+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_difficulty_all_spins: Option<f32>,
    /// Under handheld.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_difficulty_handheld: Option<f32>,
    /// Under stupid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_difficulty_stupid: Option<f32>,
    /// Where nothing is a spin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_difficulty_no_spins: Option<f32>,
    /// Danger (`SearchInfo::danger`, 0 to 1) multiplies the piece's time by 1 + pressure × danger.
    pub pressure: f32,
    /// Slow wander of the speed over a game: the time × 1 + drift × n, n smooth noise in [−1, 1] over game time.
    pub drift: f32,
    /// Chance of letting a finishing blow go on purpose (`SearchInfo::missed`), and of giving up a scoring chance
    /// (`bot::Chance`) whose own rate below is absent; 0 = never.
    #[serde(default)]
    pub miss: f32,
    /// Chance of giving up four lines; the next four lines on offer are then taken (`Observation::well_left`).
    /// Absent: `miss`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miss_four_lines: Option<f32>,
    /// Chance of giving up a T-spin or an all clear. Absent: `miss`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miss_t_spin: Option<f32>,
    /// Chance of giving up a spin of another piece. Absent: `miss`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub miss_spin: Option<f32>,
    /// Scoring chances are given up and lines skimmed in danger (0.5 and above) too, when what is played instead
    /// leaves the stack no higher; not with garbage about to come in, nor in emergency defence. Absent: only on a
    /// calm board.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub miss_in_danger: bool,
    /// At most one deliberately weaker placement in every run of this many pieces (none when that piece has a chance
    /// on offer, no such spot, or danger); 0 = never.
    #[serde(default)]
    pub mistake_every: u32,
    /// How much weaker that placement is: its loss relative to the best move's lead over the median move (0..=1).
    #[serde(default)]
    pub mistake_size: f32,
    /// Chance per move of clearing one line early (a single that sends nothing) although the best move builds on
    /// without clearing; 0 = never. Never in 40 Lines.
    #[serde(default)]
    pub skim: f32,
}

impl Human {
    /// The chance of giving up a scoring chance of this kind on purpose.
    pub fn rate(&self, c: Chance) -> f32 {
        let own = match c {
            Chance::FourLines => self.miss_four_lines,
            Chance::TSpin | Chance::AllClear => self.miss_t_spin,
            Chance::Spin => self.miss_spin,
        };
        own.unwrap_or(self.miss)
    }

    /// The mean difficulty in force under a spin rule: that of its class, whose rules measured alike (NOTES.md §3.6).
    pub fn mean_difficulty_under(&self, spins: SpinRule) -> f32 {
        let own = match spins {
            SpinRule::AllMini | SpinRule::AllMiniPlus | SpinRule::MiniOnly => None,
            SpinRule::TSpins | SpinRule::TSpinsPlus => self.mean_difficulty_t_spins,
            SpinRule::All | SpinRule::AllPlus => self.mean_difficulty_all_spins,
            SpinRule::Handheld => self.mean_difficulty_handheld,
            SpinRule::Stupid => self.mean_difficulty_stupid,
            SpinRule::None => self.mean_difficulty_no_spins,
        };
        own.unwrap_or(self.mean_difficulty)
    }
}

impl Profile {
    /// Range checks, one message per bad field: `"pps: -1 is out of range (allowed: above 0, at most 60)"`; and a
    /// level is either node-bound or time-bound: exactly one of `nodes` and `think_ms` is positive (one message
    /// naming both).
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if (self.nodes > 0) == (self.think_ms > 0) {
            errors.push(format!(
                "nodes and think_ms: {} and {}, but exactly one of the two must be positive (nodes > 0: node-bound, \
                 think_ms > 0 with nodes 0: time-bound)",
                self.nodes, self.think_ms
            ));
        }
        let mut check = |ok: bool, field: &str, value: String, allowed: &str| {
            if !ok {
                errors.push(format!(
                    "{field}: {value} is out of range (allowed: {allowed})"
                ));
            }
        };
        check(
            self.pps > 0.0 && self.pps <= 60.0,
            "pps",
            self.pps.to_string(),
            "above 0, at most 60",
        );
        check(
            (1..=MAX_PIECES as u8).contains(&self.max_depth),
            "max_depth",
            self.max_depth.to_string(),
            &format!("1..={MAX_PIECES}"),
        );
        for (field, v) in [
            ("eval_noise", self.eval_noise),
            ("temperature", self.temperature),
        ] {
            check(
                v.is_finite() && v >= 0.0,
                field,
                v.to_string(),
                "finite, at least 0",
            );
        }
        for (field, v) in [
            ("misdrop", self.misdrop),
            ("finesse_error", self.finesse_error),
        ] {
            check((0.0..=1.0).contains(&v), field, v.to_string(), "0..=1");
        }
        if let Some(h) = self.human {
            for (field, v, max) in [
                ("human.spread", h.spread, 1.0),
                ("human.hesitation", h.hesitation, 2.0),
                ("human.mean_difficulty", h.mean_difficulty, 1.0),
                (
                    "human.mean_difficulty_t_spins",
                    h.mean_difficulty_t_spins.unwrap_or(0.0),
                    1.0,
                ),
                (
                    "human.mean_difficulty_all_spins",
                    h.mean_difficulty_all_spins.unwrap_or(0.0),
                    1.0,
                ),
                (
                    "human.mean_difficulty_handheld",
                    h.mean_difficulty_handheld.unwrap_or(0.0),
                    1.0,
                ),
                (
                    "human.mean_difficulty_stupid",
                    h.mean_difficulty_stupid.unwrap_or(0.0),
                    1.0,
                ),
                (
                    "human.mean_difficulty_no_spins",
                    h.mean_difficulty_no_spins.unwrap_or(0.0),
                    1.0,
                ),
                ("human.pressure", h.pressure, 3.0),
                ("human.drift", h.drift, 0.5),
                ("human.miss", h.miss, 1.0),
                (
                    "human.miss_four_lines",
                    h.miss_four_lines.unwrap_or(0.0),
                    1.0,
                ),
                ("human.miss_t_spin", h.miss_t_spin.unwrap_or(0.0), 1.0),
                ("human.miss_spin", h.miss_spin.unwrap_or(0.0), 1.0),
                ("human.mistake_size", h.mistake_size, 1.0),
                ("human.skim", h.skim, 1.0),
            ] {
                check(
                    (0.0..=max).contains(&v),
                    field,
                    v.to_string(),
                    &format!("0..={max}"),
                );
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// `nodes` and `think_ms` are one choice (node-bound or time-bound): a profile patch (TBP `rules.profile`, a bench
/// SPEC) that gives one of them and not the other sets the other to 0. `patch` is a JSON object of `Profile` fields.
pub fn budget_patch(patch: &mut serde_json::Map<String, serde_json::Value>) {
    for (given, other) in [("nodes", "think_ms"), ("think_ms", "nodes")] {
        if patch.contains_key(given) && !patch.contains_key(other) {
            patch.insert(other.to_string(), 0.into());
            return;
        }
    }
}

/// `profile.json`: profiles by level name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Profiles(pub BTreeMap<String, Profile>);

/// Level names: the six standard levels weakest first, then the eight training levels (with `human`) weakest first,
/// named after TETR.IO's letter ranks.
pub const LEVELS: [&str; 14] = [
    "beginner", "easy", "medium", "hard", "expert", "max", "train-d", "train-c", "train-b",
    "train-a", "train-s", "train-ss", "train-u", "train-x",
];

fn mean_difficulty() -> f32 {
    crate::bot::MEAN_DIFFICULTY as f32
}

/// What a training level lets go on purpose (`Human`), one row per level.
struct Lets {
    /// Rates: finishing blows, four lines, T-spins and all clears, spins of other pieces.
    miss: [f32; 4],
    in_danger: bool,
    /// Weaker placements: at most one in so many pieces, and how much weaker.
    weaker: (u32, f32),
    skim: f32,
}

/// A training level (NOTES.md §3.6): node-bound, spins and kill logic on, no accidents (no noise, no sampling, no
/// misdrops, no wasted keys), the human layer's pace and deliberate mistakes. Its PPS and strength aim at a TETR.IO
/// rank's average. `mean_difficulty`: Tetra League's, then under T-spins, all spins, handheld, stupid and no spins.
fn training(
    pps: f32,
    nodes: u32,
    max_width: u32,
    max_depth: u8,
    mean_difficulty: [f32; 6],
    lets: Lets,
) -> Profile {
    let [miss, four_lines, t_spin, spin] = lets.miss;
    let [league, t_spins, all_spins, handheld, stupid, no_spins] = mean_difficulty;
    Profile {
        pps,
        think_ms: 0,
        nodes,
        max_width,
        diversity: 4,
        max_depth,
        eval_noise: 0.0,
        temperature: 0.0,
        misdrop: 0.0,
        finesse_error: 0.0,
        spins: true,
        hold: true,
        kill_logic: true,
        speculate: nodes as u64 >= crate::search::MIN_TAIL_BUDGET,
        human: Some(Human {
            spread: 0.12,
            hesitation: 1.4,
            mean_difficulty: league,
            mean_difficulty_t_spins: Some(t_spins),
            mean_difficulty_all_spins: Some(all_spins),
            mean_difficulty_handheld: Some(handheld),
            mean_difficulty_stupid: Some(stupid),
            mean_difficulty_no_spins: Some(no_spins),
            pressure: 0.4,
            drift: 0.06,
            miss,
            miss_four_lines: Some(four_lines),
            miss_t_spin: Some(t_spin),
            miss_spin: Some(spin),
            miss_in_danger: lets.in_danger,
            mistake_every: lets.weaker.0,
            mistake_size: lets.weaker.1,
            skim: lets.skim,
        }),
    }
}

impl Profiles {
    /// The built-in levels. Each of the six standard levels roughly doubles the speed or search effort and divides
    /// the error terms; the first five are node-bound (no think time), `max` thinks 150 ms per move. The eight
    /// training levels (`training`) are calibrated on mirrored duels to the PPS and APM of a TETR.IO rank
    /// (NOTES.md §3.6).
    pub fn builtin() -> Self {
        let p = |pps,
                 think_ms,
                 nodes,
                 max_width,
                 max_depth,
                 eval_noise,
                 temperature,
                 misdrop,
                 finesse_error| Profile {
            pps,
            think_ms,
            nodes,
            max_width,
            diversity: 4,
            max_depth,
            eval_noise,
            temperature,
            misdrop,
            finesse_error,
            spins: true,
            hold: true,
            kill_logic: true,
            speculate: true,
            human: None,
        };
        let levels = [
            // beginner: 0.6 PPS, two plies over a handful of moves, noisy, misdrops, no spins (no soft drop), no
            // tactics. Measured solo (10 seeds × 300 pieces): 0.17 attack per piece, 4 of 10 games topped out.
            Profile {
                spins: false,
                kill_logic: false,
                speculate: false,
                ..p(0.6, 0, 300, 8, 2, 0.6, 0.1, 0.05, 0.3)
            },
            // easy: 1 PPS, three plies, noisy and loose, spins allowed. Solo: 0.41 attack per piece, no top outs.
            Profile {
                kill_logic: false,
                speculate: false,
                ..p(1.0, 0, 1_500, 24, 3, 0.5, 0.2, 0.04, 0.2)
            },
            // medium: 1.6 PPS, the visible queue, occasional mistakes, no kill logic, no speculation (its 6 000
            // nodes are below `search::MIN_TAIL_BUDGET`). Solo: 0.65 attack per piece.
            Profile {
                kill_logic: false,
                speculate: false,
                ..p(1.6, 0, 6_000, 64, 4, 0.4, 0.2, 0.015, 0.1)
            },
            // hard: 2.4 PPS, deeper and wider, rare mistakes, kill logic on. Solo: 0.94 attack per piece.
            p(2.4, 0, 25_000, 160, 6, 0.15, 0.05, 0.004, 0.04),
            // expert: 3.5 PPS, full queue plus speculation, near-perfect. Solo: 1.06 attack per piece (4 seeds).
            p(3.5, 0, 100_000, 400, 8, 0.05, 0.0, 0.001, 0.01),
            // max: 6 PPS, time-bound search at full width, no noise.
            p(6.0, 150, 0, 0, 12, 0.0, 0.0, 0.0, 0.0),
            // the training levels, rank D to X (calibration: NOTES.md §3.6): pps, nodes, width, depth, mean difficulty
            training(
                0.64,
                4_000,
                128,
                1,
                [0.374, 0.352, 0.38, 0.36, 0.519, 0.333],
                Lets {
                    miss: [0.77, 0.2, 0.85, 1.0],
                    in_danger: true,
                    weaker: (0, 1.0),
                    skim: 1.0,
                },
            ),
            training(
                0.87,
                4_000,
                128,
                2,
                [0.415, 0.364, 0.433, 0.399, 0.541, 0.337],
                Lets {
                    miss: [0.8, 0.15, 0.5, 1.0],
                    in_danger: true,
                    weaker: (20, 0.6),
                    skim: 1.0,
                },
            ),
            training(
                1.1,
                8_000,
                128,
                2,
                [0.46, 0.402, 0.485, 0.446, 0.592, 0.371],
                Lets {
                    miss: [0.53, 0.1, 0.45, 1.0],
                    in_danger: false,
                    weaker: (12, 1.0),
                    skim: 1.0,
                },
            ),
            training(
                1.32,
                8_000,
                128,
                2,
                [0.475, 0.413, 0.502, 0.454, 0.594, 0.377],
                Lets {
                    miss: [0.27, 0.05, 0.05, 0.85],
                    in_danger: false,
                    weaker: (12, 1.0),
                    skim: 0.8,
                },
            ),
            training(
                1.6,
                8_000,
                128,
                3,
                [0.52, 0.408, 0.561, 0.478, 0.63, 0.354],
                Lets {
                    miss: [0.27, 0.05, 0.05, 1.0],
                    in_danger: false,
                    weaker: (8, 1.0),
                    skim: 0.2,
                },
            ),
            training(
                2.0,
                8_000,
                64,
                3,
                [0.556, 0.408, 0.564, 0.495, 0.623, 0.335],
                Lets {
                    miss: [0.2, 0.05, 0.05, 0.9],
                    in_danger: false,
                    weaker: (16, 1.0),
                    skim: 0.0,
                },
            ),
            training(
                2.333,
                10_000,
                96,
                4,
                [0.568, 0.41, 0.612, 0.497, 0.676, 0.315],
                Lets {
                    miss: [0.15, 0.05, 0.05, 0.95],
                    in_danger: false,
                    weaker: (18, 1.0),
                    skim: 0.0,
                },
            ),
            training(
                2.86,
                16_000,
                128,
                5,
                [0.613, 0.426, 0.673, 0.59, 0.744, 0.304],
                Lets {
                    miss: [0.1, 0.05, 0.05, 1.0],
                    in_danger: false,
                    weaker: (20, 1.0),
                    skim: 0.0,
                },
            ),
        ];
        Profiles(LEVELS.iter().map(|n| n.to_string()).zip(levels).collect())
    }

    pub fn get(&self, level: &str) -> Option<&Profile> {
        self.0.get(level)
    }

    /// `Profile::validate` of every level, the messages prefixed with the level name (`"hard.pps: …"`).
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let errors: Vec<String> = self
            .0
            .iter()
            .filter_map(|(name, p)| p.validate().err().map(|e| (name, e)))
            .flat_map(|(name, e)| e.into_iter().map(move |m| format!("{name}.{m}")))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}
