//! Difficulty profiles (NOTES.md §3.6): the six built-in levels and the three training levels.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    /// Human-like pace and mistakes (absent: one lock every `frames_after_lock` frames, a flat misdrop chance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<Human>,
}

/// How a level plays like a person (NOTES.md §3.6): each piece takes its own time (`Suggestion::time`), longer for
/// a harder decision (`bot::difficulty`) and under danger, and its misdrop chance follows the same difficulty.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Human {
    /// Relative random variation of a piece's time: σ of its log-normal factor (mean 1).
    pub spread: f32,
    /// Extra time, in piece times, for the hardest decision (difficulty 1) over the easiest.
    pub hesitation: f32,
    /// Danger (`SearchInfo::danger`, 0 to 1) multiplies the piece's time and the misdrop chance by
    /// 1 + pressure × danger.
    pub pressure: f32,
    /// Slow wander of the speed over a game: the time × 1 + drift × n, n smooth noise in [−1, 1] over game time.
    pub drift: f32,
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
                ("human.pressure", h.pressure, 3.0),
                ("human.drift", h.drift, 0.5),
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

/// Level names: the six standard levels weakest first, then the three training levels (with `human`) weakest first.
pub const LEVELS: [&str; 9] = [
    "beginner",
    "easy",
    "medium",
    "hard",
    "expert",
    "max",
    "train-easy",
    "train-medium",
    "train-hard",
];

impl Profiles {
    /// The built-in levels. Each of the six standard levels roughly doubles the speed or search effort and divides
    /// the error terms; the first five are node-bound (no think time), `max` thinks 150 ms per move. The three
    /// training levels are node-bound and play like a person (`human`).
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
        let human = |spread, hesitation, pressure, drift| {
            Some(Human {
                spread,
                hesitation,
                pressure,
                drift,
            })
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
            // train-easy: about 0.9 PPS on average, uneven, no spins, no tactics. Without spins it has no soft drop to
            // fill the holes its misdrops leave, so its pressure is low: at 1.0 its slips compounded in danger
            // (NOTES.md §3.6).
            Profile {
                spins: false,
                kill_logic: false,
                speculate: false,
                human: human(0.35, 1.0, 0.5, 0.15),
                ..p(0.9, 0, 3_000, 48, 4, 0.3, 0.1, 0.04, 0.15)
            },
            // train-medium: about 1.4 PPS, spins, no kill logic.
            Profile {
                kill_logic: false,
                speculate: false,
                human: human(0.3, 0.8, 0.8, 0.12),
                ..p(1.4, 0, 5_000, 64, 5, 0.25, 0.1, 0.025, 0.08)
            },
            // train-hard: about 2 PPS, spins and kill logic.
            Profile {
                human: human(0.25, 0.6, 0.6, 0.1),
                ..p(2.0, 0, 15_000, 120, 6, 0.15, 0.05, 0.015, 0.04)
            },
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
