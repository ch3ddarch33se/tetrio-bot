//! Evaluation weights (NOTES.md §3.4): one flat `f32` per parameter, serde with defaults so older
//! files keep loading, and a field table (name, perturbation scale) for the tuner.
//!
//! Units: a value of 1.0 is worth about one line of attack sent. Board features are scaled to a 10 × 20 board
//! (see `eval.rs`), so the same weights stay meaningful on other board sizes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tb_engine::{RuleConfig, ZenithMod};

/// Defines `Weights` (fields, `Default` = the hand-set seed) and the field tables from one list of
/// `doc / name: seed, tuner scale[, lower ..= upper];` entries (no bounds = unbounded).
macro_rules! weights {
    ($($(#[doc = $doc:literal])* $name:ident: $seed:expr, $scale:expr $(, $lo:literal ..= $hi:expr)?;)*) => {
        /// Linear evaluation weights plus the mode-switch parameters of NOTES.md §3.5. `Default` = the hand-set seed.
        #[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct Weights {
            $($(#[doc = $doc])* pub $name: f32,)*
        }

        impl Default for Weights {
            fn default() -> Self {
                Weights { $($name: $seed,)* }
            }
        }

        const FIELDS: &[(&str, f32)] = &[$((stringify!($name), $scale),)*];
        const BOUNDS: &[(f32, f32)] = &[$(bounds!($($lo, $hi)?),)*];

        impl Weights {
            /// Every parameter in declaration order: (serde name, perturbation scale for the tuner).
            pub fn fields() -> &'static [(&'static str, f32)] {
                FIELDS
            }

            /// The range every parameter of `fields()` must stay in (the tuner clamps to it; unbounded = ±infinity).
            pub fn bounds() -> &'static [(f32, f32)] {
                BOUNDS
            }

            /// Parameter `i` of `fields()`. Panics if `i` is out of range.
            pub fn get(&self, i: usize) -> f32 {
                [$(self.$name,)*][i]
            }

            /// Sets parameter `i` of `fields()`. Panics if `i` is out of range.
            pub fn set(&mut self, i: usize, v: f32) {
                *[$(&mut self.$name,)*][i] = v;
            }
        }
    };
}

/// The `(lower, upper)` bound of a `weights!` entry.
macro_rules! bounds {
    () => {
        (f32::NEG_INFINITY, f32::INFINITY)
    };
    ($lo:literal, $hi:expr) => {
        ($lo, $hi)
    };
}

weights! {
    // ---- static board value (eval::Features) ----
    /// Per row of the highest column.
    height: -0.35, 0.08;
    /// Per squared row of the spawn-column stack (plus active garbage) above half of the visible field.
    height_half: -0.15, 0.04;
    /// Per squared row of the spawn-column stack (plus active garbage) above three quarters of the visible field.
    height_3q: -0.8, 0.2;
    /// Per row of height difference between neighbouring columns (the well column skipped).
    bumpiness: -0.25, 0.06;
    /// Per squared row of height difference between neighbouring columns (the well column skipped).
    bumpiness_sq: -0.06, 0.015;
    /// Per covered empty cell not connected to the open sky (a closed hole).
    holes: -2.0, 0.4;
    /// Per covered empty cell, times its distance below the column top (capped at 6).
    covered: -0.25, 0.06;
    /// Per covered empty cell connected to the open sky (overhang, tuck or spin cavity).
    overhangs: -0.6, 0.15;
    /// Per filled/empty transition along the rows (walls count as filled).
    row_transitions: -0.12, 0.03;
    /// Per row of the well (rows full except the unique lowest column), capped at 5.
    well_depth: 0.35, 0.08;
    /// Distance of a well from the nearest wall (0 = at the wall, 1 = centre).
    well_center: -0.3, 0.1;
    /// Per column (other than the well) at least 3 rows below both neighbours.
    i_deps: -1.5, 0.3;
    /// Best T-spin double slot, by squared fill of the two rows it clears (1 = ready).
    tsd: 3.0, 0.6;
    /// Best T-spin triple slot, by squared fill of the three rows it clears (1 = ready).
    tst: 1.5, 0.4;
    /// Lines of the best clearing immobile fit of a non-T piece (rules where non-T spins score).
    spin_cavity: 1.0, 0.25;
    /// B2B chain alive.
    b2b_chain: 1.0, 0.25;
    /// ln(1 + B2B counter).
    b2b_level: 0.5, 0.15;
    /// Per line of surge that breaking the chain would release (B2B charging).
    surge: 0.4, 0.1;
    /// Per step of the running combo.
    combo: 0.6, 0.15;
    /// Per pending garbage line that would enter at the next non-clearing lock.
    garbage_active: -0.8, 0.2;
    /// Per pending garbage line still travelling.
    garbage_travel: -0.3, 0.08;
    /// Per garbage row on the board.
    garbage_rows: -0.2, 0.05;
    /// Per filled cell above the hole of the topmost garbage row.
    garbage_cover: -0.3, 0.08;
    /// Low clean board whose cell count allows a perfect clear.
    pc_hint: 1.0, 0.25;
    // ---- transition rewards (eval::Evaluator::reward) ----
    /// Per attack line sent (after cancelling).
    attack: 1.0, 0.2;
    /// Per pending garbage line cancelled.
    cancel: 0.8, 0.2;
    /// Single without spin.
    clear1: -2.0, 0.4;
    /// Double without spin.
    clear2: -1.5, 0.3;
    /// Triple without spin.
    clear3: -1.0, 0.3;
    /// Quad (or more lines) without spin.
    clear4: 3.0, 0.6;
    /// T-spin single.
    tspin1: 0.5, 0.3;
    /// T-spin double.
    tspin2: 3.0, 0.6;
    /// T-spin triple.
    tspin3: 4.0, 0.8;
    /// T-spin mini that clears lines.
    tspin_mini: -1.0, 0.3;
    /// Per line cleared by a non-T spin.
    spin_clear: 0.5, 0.2;
    /// Perfect clear.
    perfect_clear: 8.0, 1.5;
    /// Breaking a B2B chain.
    b2b_break: -3.0, 0.6;
    /// Per combo step after a clear.
    combo_step: 0.5, 0.15;
    /// T placed without spin and without clearing.
    wasted_t: -1.5, 0.3;
    /// Per garbage line that entered the board.
    tanked: -0.5, 0.15;
    /// Placement that needs soft drop or a last-moment rotation (time cost).
    soft_drop: -0.1, 0.05;
    /// Move that used hold.
    hold: -0.02, 0.02;
    /// Per garbage row cleared.
    garbage_clear: 0.4, 0.1;
    /// Per 1 000 points the lock scores (`Evaluator::score`, level 1); 0 = off (Blitz sets it).
    score: 0.0, 0.2;
    /// Per-ply decay of accumulated rewards in the search (1 = none).
    reward_decay: 0.95, 0.02, 0.0 ..= 1.0;
    // ---- mode switches (NOTES.md §3.5) ----
    /// Danger starts when the spawn-column stack plus soon-active garbage exceeds this fraction of the visible field
    /// (`Evaluator::danger`; `Bot::suggest` reads the stack alone).
    safe_height: 0.45, 0.05, 0.0 ..= 1.0;
    /// Fraction of the visible field over which danger ramps from 0 to 1.
    danger_span: 0.35, 0.05, 0.0 ..= 1.0;
    /// At danger 1: factor on cancel and garbage-clear rewards.
    emergency_clear: 2.0, 0.3, 0.0 ..= f32::INFINITY;
    /// At danger 1: factor on height, hole and garbage-pressure terms.
    emergency_shape: 1.8, 0.3, 0.0 ..= f32::INFINITY;
    /// At danger 1: factor on setup terms (T-slots, wells, B2B, burn penalties).
    emergency_setup: 0.3, 0.1, 0.0 ..= f32::INFINITY;
    /// Emergency defence: danger is 1 when the garbage entering over this many locks that clear nothing would top
    /// us out (rounded; 0 = off).
    emergency_pieces: 2.0, 1.0, 0.0 ..= f32::INFINITY;
    /// Danger floor while our stack is at least as high as every living opponent's, two or more of them alive (the
    /// stack that targeting gravitates to: `Eliminations`, and players without an attacker picking the highest);
    /// not in Quick Play (0 = off).
    magnet: 1.0, 0.1, 0.0 ..= 1.0;
    /// Kill check only for opponents whose need + margin − inflight is at most this many lines (0 = off).
    kill_reach: 10.0, 2.0, 0.0 ..= f32::INFINITY;
    /// Kill check only while our spawn-column stack plus soon-active garbage stays at or below this fraction of the
    /// visible field (and never in emergency defence): above it the normal or emergency weights apply.
    kill_safe_height: 0.7, 0.05, 0.0 ..= 1.0;
    /// Lethal when inflight + spike − defence >= need + this (lines).
    kill_margin: 1.0, 0.5, 0.0 ..= f32::INFINITY;
    /// Margin used instead when the kill needs more lines than one lock lets in.
    kill_margin_far: 4.0, 1.0, 0.0 ..= f32::INFINITY;
    /// Factor on the attack reward when lethal.
    kill_attack: 2.0, 0.3, 0.0 ..= f32::INFINITY;
    /// Reward decay used when lethal (immediacy).
    kill_decay: 0.7, 0.05, 0.0 ..= 1.0;
    /// Kill-score bonus that keeps the current target (multiplayer hysteresis).
    target_hysteresis: 2.0, 0.5, 0.0 ..= f32::INFINITY;
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

impl Weights {
    /// Root-level overrides (NOTES.md §3.5): blend toward the emergency set by `danger` ∈ [0, 1]; `emergency`
    /// (garbage about to top us out) = the full emergency set with the setup terms and burn penalties off, so setups
    /// cannot outweigh clearing and cancelling; when `kill`, raise attack and immediacy and stop valuing B2B
    /// preservation (surge release encouraged).
    pub fn for_mode(&self, danger: f32, emergency: bool, kill: bool) -> Weights {
        let mut w = *self;
        let d = if emergency {
            1.0
        } else {
            danger.clamp(0.0, 1.0)
        };
        let clear = lerp(1.0, self.emergency_clear, d);
        let shape = lerp(1.0, self.emergency_shape, d);
        let setup = if emergency {
            0.0
        } else {
            lerp(1.0, self.emergency_setup, d)
        };
        for v in [&mut w.cancel, &mut w.garbage_clear] {
            *v *= clear;
        }
        for v in [
            &mut w.height,
            &mut w.height_half,
            &mut w.height_3q,
            &mut w.holes,
            &mut w.covered,
            &mut w.garbage_active,
            &mut w.garbage_travel,
            &mut w.garbage_cover,
            &mut w.tanked,
        ] {
            *v *= shape;
        }
        for v in [
            &mut w.tsd,
            &mut w.tst,
            &mut w.spin_cavity,
            &mut w.well_depth,
            &mut w.b2b_chain,
            &mut w.b2b_level,
            &mut w.surge,
            &mut w.b2b_break,
            &mut w.clear1,
            &mut w.clear2,
            &mut w.clear3,
            &mut w.tspin_mini,
        ] {
            *v *= setup;
        }
        if kill {
            w.attack *= self.kill_attack;
            w.reward_decay = self.kill_decay;
            w.b2b_chain = 0.0;
            w.b2b_level = 0.0;
            w.surge = 0.0;
            w.b2b_break = 0.0;
        }
        w
    }
}

/// `weights.json`: weight sets by preset name; lookups fall back to `"default"`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WeightSets(pub BTreeMap<String, Weights>);

impl Weights {
    /// Every parameter is a finite number (a JSON number past the f32 range is read as infinity). Err: one message
    /// per bad field, e.g. `"height: inf is not a finite number (allowed: |x| < 3.4e38)"`.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let bad: Vec<String> = Self::fields()
            .iter()
            .enumerate()
            .filter(|&(i, _)| !self.get(i).is_finite())
            .map(|(i, (name, _))| {
                format!(
                    "{name}: {} is not a finite number (allowed: |x| < 3.4e38)",
                    self.get(i)
                )
            })
            .collect();
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad)
        }
    }
}

impl WeightSets {
    /// `Weights::validate` of every set, messages prefixed with the set's key (`"default.height: …"`).
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let bad: Vec<String> = self
            .0
            .iter()
            .flat_map(|(key, w)| {
                w.validate()
                    .err()
                    .unwrap_or_default()
                    .into_iter()
                    .map(move |m| format!("{key}.{m}"))
            })
            .collect();
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad)
        }
    }

    /// The set for `preset`, else the `"default"` set, else `Weights::default()`.
    pub fn get(&self, preset: &str) -> Weights {
        self.0
            .get(preset)
            .or_else(|| self.0.get("default"))
            .copied()
            .unwrap_or_default()
    }

    /// The set a game under `rules` plays unless one is chosen: `get(&rules.name)`, but the hand-set seed
    /// (`Weights::default()`) under a mod of `SEED_MODS`, where the tuned sets lose to it.
    pub fn for_rules(&self, rules: &RuleConfig) -> Weights {
        if rules.mods.iter().any(|m| SEED_MODS.contains(m)) {
            Weights::default()
        } else {
            self.get(&rules.name)
        }
    }
}

/// Quick Play mods under which the hand-set seed beats both tuned sets that could play there (`quick-play` and
/// `default`; TUNING.md *Which set each preset plays*).
pub const SEED_MODS: [ZenithMod; 1] = [ZenithMod::DoubleHoleReversed];
