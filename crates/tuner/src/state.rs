//! The run's settings and its checkpoint `DIR/state.json`, written after every iteration (`write_atomic`).
//! Weight vectors are stored by field name as f64 numbers: every f32 is exactly an f64, so they reload bit for bit.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tb_bot::Weights;

use crate::games::Validation;
use crate::spsa::{Gains, Rng};

/// Everything that determines the θ sequence (fixed for the run; `--resume` refuses different values).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub preset: String,
    pub players: usize,
    pub nodes: u32,
    pub pps: f32,
    /// Games per iteration (matches: mirrored pairs, so even).
    pub games: u32,
    pub max_pieces: u32,
    pub a: f64,
    pub c: f64,
    pub stability: f64,
    /// Iterations between periodic checks; None: whenever periodic checks and confirmations stay at most a fifth of
    /// the games played (`tune::validation_due`).
    pub validate_every: Option<u32>,
    pub validate_games: u32,
    pub confirm_games: u32,
    pub seed: u64,
}

impl Settings {
    pub fn gains(&self) -> Gains {
        Gains {
            a: self.a,
            c: self.c,
            stability: self.stability,
        }
    }
}

/// One SPSA iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Iteration {
    pub k: u32,
    /// Batch score of θ+ against θ− ∈ [−1, 1].
    pub score: f64,
    /// Length of the applied step in scale units.
    pub step: f64,
    /// Wall-clock seconds of the iteration (with its validations).
    pub seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub settings: Settings,
    /// The weights the run began with.
    #[serde(with = "named")]
    pub start: Vec<f32>,
    #[serde(with = "named")]
    pub theta: Vec<f32>,
    /// Iterations done.
    pub k: u32,
    /// Δ and the batch seeds.
    pub rng: Rng,
    /// Periodic and confirmation seeds (final validations use `final_rng`).
    pub val_rng: Rng,
    /// Wall-clock seconds over all sessions.
    pub seconds: f64,
    pub history: Vec<Iteration>,
    pub validations: Vec<Validation>,
    /// Why the run stopped last (None while it runs).
    pub stop: Option<String>,
}

/// θ as `Weights`.
pub fn weights(theta: &[f32]) -> Weights {
    let mut w = Weights::default();
    for (i, &v) in theta.iter().enumerate() {
        w.set(i, v);
    }
    w
}

/// `Weights` as θ (in `Weights::fields()` order).
pub fn vector(w: &Weights) -> Vec<f32> {
    (0..Weights::fields().len()).map(|i| w.get(i)).collect()
}

impl State {
    pub fn new(settings: Settings, start: &Weights) -> State {
        let seed = settings.seed;
        State {
            settings,
            start: vector(start),
            theta: vector(start),
            k: 0,
            rng: Rng(seed),
            val_rng: Rng(seed ^ 0x5641_4C49_4441_5445),
            seconds: 0.0,
            history: Vec::new(),
            validations: Vec::new(),
            stop: None,
        }
    }

    /// The seeds of a final validation after iteration `k`: a SplitMix64 stream of its own, 2^32 draws after the
    /// one of `k − 1`. Final validations thus leave `val_rng` (and with it every later periodic check and
    /// confirmation) as an uninterrupted run has it, and two at the same `k` play the same games.
    pub fn final_rng(&self, k: u32) -> Rng {
        Rng((self.settings.seed ^ 0x4649_4E41_4C5F_5345)
            .wrapping_add(((k as u64) << 32).wrapping_mul(0x9E37_79B9_7F4A_7C15)))
    }

    /// Writes `dir/state.json` (`write_atomic`).
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        write_atomic(&dir.join("state.json"), &text)
    }

    pub fn load(dir: &Path) -> Result<State, String> {
        let path = dir.join("state.json");
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Replaces the file at `path` by `text` whole or not at all: written to `<path>.tmp`, synced, renamed over `path`,
/// then the directory synced, so that readers and a crash (also of the machine) see the old text or the new one.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let mut name = path.file_name().expect("a file path").to_os_string();
    name.push(".tmp");
    let tmp = dir.join(name);
    let mut f = File::create(&tmp).map_err(err)?;
    f.write_all(text.as_bytes()).map_err(err)?;
    f.sync_all().map_err(err)?;
    std::fs::rename(&tmp, path).map_err(err)?;
    File::open(dir).and_then(|d| d.sync_all()).map_err(err)
}

/// A weight vector as `{"field": value}` with every `Weights` field.
mod named {
    use super::*;

    /// Why a weight is missing or unknown: the tuned vector changed since the checkpoint was written.
    const STALE: &str = " (the checkpoint was written for another set of tuned weights: start a new run in another \
        --out directory)";
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[f32], s: S) -> Result<S::Ok, S::Error> {
        let names = Weights::fields().iter().map(|f| f.0.to_string());
        let map: BTreeMap<String, f64> = names.zip(v.iter().map(|&x| x as f64)).collect();
        map.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f32>, D::Error> {
        use serde::de::Error;
        let mut map = BTreeMap::<String, f64>::deserialize(d)?;
        let v = Weights::fields()
            .iter()
            .map(|f| {
                let x = map
                    .remove(f.0)
                    .ok_or_else(|| D::Error::custom(format!("weight {:?} missing{STALE}", f.0)))?;
                if x as f32 as f64 != x {
                    return Err(D::Error::custom(format!(
                        "weight {:?} = {x} is not an f32",
                        f.0
                    )));
                }
                Ok(x as f32)
            })
            .collect::<Result<Vec<f32>, D::Error>>()?;
        match map.keys().next() {
            Some(k) => Err(D::Error::custom(format!("unknown weight {k:?}{STALE}"))),
            None => Ok(v),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::Check;

    #[test]
    fn checkpoint_round_trip_is_exact() {
        let settings = Settings {
            preset: "tetra-league-s2".to_string(),
            players: 2,
            nodes: 4000,
            pps: 3.0,
            games: 16,
            max_pieces: 1000,
            a: 0.3,
            c: 1.0,
            stability: 50.0,
            validate_every: Some(25),
            validate_games: 100,
            confirm_games: 400,
            seed: u64::MAX - 12345,
        };
        let mut st = State::new(settings, &Weights::default());
        // awkward values: shortest decimal forms that are hard to parse back as f32 directly
        for (i, t) in st.theta.iter_mut().enumerate() {
            *t =
                f32::from_bits(0x3E99_999A + 7919 * i as u32) * if i % 3 == 0 { -1.0 } else { 1.0 };
        }
        st.k = 7;
        st.rng.next_u64();
        st.seconds = 12.345678901234567;
        st.history.push(Iteration {
            k: 7,
            score: 0.1875,
            step: 0.123456789012345,
            seconds: 1.0 / 3.0,
        });
        st.validations.push(Validation {
            k: 7,
            check: Check::Confirm,
            games: 400,
            win_rate: 0.7725,
            lo: 0.1 + 0.2,
            hi: 0.9,
            elo: 213.4,
            elo_lo: -1.0e-300,
            elo_hi: 1600.0,
            mean_place: Some(2.25),
        });
        st.stop = Some("STOP file".to_string());
        let dir = std::env::temp_dir().join(format!("tb-tuner-{}-state", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        st.save(&dir).unwrap();
        let back = State::load(&dir).unwrap();
        assert_eq!(back, st);
        // automatic validation spacing round-trips as well
        st.settings.validate_every = None;
        st.save(&dir).unwrap();
        assert_eq!(State::load(&dir).unwrap(), st);
        st.settings.validate_every = Some(25);
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&back.theta), bits(&st.theta));
        assert!(!dir.join("state.json.tmp").exists());
        // a missing weight is refused
        let text = std::fs::read_to_string(dir.join("state.json")).unwrap();
        let broken = text.replacen("\"attack\":", "\"atack\":", 2);
        assert!(serde_json::from_str::<State>(&broken).is_err());
        // a checkpoint of an older vector (without `magnet`) is refused with the reason, never misread
        let old = text.replace("\"magnet\":", "\"old_magnet\":");
        std::fs::write(dir.join("state.json"), old).unwrap();
        let e = State::load(&dir).unwrap_err();
        assert!(e.contains("weight \"magnet\" missing"), "{e}");
        assert!(e.contains("start a new run"), "{e}");
    }
}
