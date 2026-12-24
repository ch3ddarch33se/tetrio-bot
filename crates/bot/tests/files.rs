//! `weights.json` / `profile.json` at the project root, the weight files under `tuning/`, and the `Weights` field
//! table.
use std::collections::BTreeSet;

use tb_bot::profile::LEVELS;
use tb_bot::{Profile, Profiles, WeightSets, Weights};
use tb_engine::presets::preset_names;

/// Each shipped member of `weights.json` and the member of the tuning output `tuning/2026-12-08/weights.json` it was
/// copied from (TUNING.md): `default` is the tetra-league-s2 run's set, zen plays the blitz run's set.
const SHIPPED_FROM: [(&str, &str); 6] = [
    ("default", "tetra-league-s2"),
    ("40l", "40l"),
    ("blitz", "blitz"),
    ("quick-play", "quick-play"),
    ("classic", "classic"),
    ("zen", "blitz"),
];

/// A weights file of the project: parsed, every set valid, every key `default` or a preset name, an unknown name
/// playing the `default` set.
fn weight_file(name: &str, text: &str) -> WeightSets {
    let sets: WeightSets = serde_json::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(sets.validate(), Ok(()), "{name}");
    let presets = preset_names();
    for key in sets.0.keys() {
        assert!(
            key == "default" || presets.contains(&key.as_str()),
            "unknown {name} key {key}"
        );
    }
    assert_eq!(sets.get("no-such-preset"), sets.get("default"), "{name}");
    sets
}

fn shipped() -> WeightSets {
    weight_file("weights.json", include_str!("../../../weights.json"))
}

fn seed() -> WeightSets {
    weight_file(
        "tuning/seed_weights.json",
        include_str!("../../../tuning/seed_weights.json"),
    )
}

fn tuned() -> WeightSets {
    weight_file(
        "tuning/2026-12-08/weights.json",
        include_str!("../../../tuning/2026-12-08/weights.json"),
    )
}

/// Holds for any `weights.json` the tuner writes: nothing here depends on which sets the file holds or their values.
#[test]
fn weight_files_parse_and_validate() {
    shipped();
    tuned();
    assert_eq!(
        seed().get("default"),
        Weights::default(),
        "the seed's default set is the built-in seed"
    );
}

/// Provenance of the shipped `weights.json`: exactly the 2026-12-08 result (the six keys of `SHIPPED_FROM`, each
/// member equal value for value to its source member of `tuning/2026-12-08/weights.json`). Ignored because the
/// tuner's job is to rewrite `weights.json`: after a re-tune this check is expected to fail. Run it with
/// `cargo test -p tb-bot --test files -- --ignored weights_json_is_the_2026_12_08_result`.
#[test]
#[ignore = "provenance of the shipped weights.json (the 2026-12-08 result); expected to fail once the project is re-tuned"]
fn weights_json_is_the_2026_12_08_result() {
    let (shipped, tuned) = (shipped(), tuned());
    let why = "weights.json is no longer the 2026-12-08 result the project shipped with (expected after a re-tune: \
               this ignored test only checks the provenance of the shipped file; that run's output is \
               tuning/2026-12-08/weights.json)";
    let keys: BTreeSet<&str> = shipped.0.keys().map(|k| k.as_str()).collect();
    let expected: BTreeSet<&str> = SHIPPED_FROM.iter().map(|m| m.0).collect();
    assert_eq!(keys, expected, "{why}: its keys differ");
    let fields = |w: &Weights| serde_json::to_value(w).unwrap();
    for (key, source) in SHIPPED_FROM {
        let (got, want) = (fields(&shipped.0[key]), fields(&tuned.0[source]));
        let differ: Vec<String> = Weights::fields()
            .iter()
            .filter(|f| got[f.0] != want[f.0])
            .map(|f| format!("{} {} (2026-12-08: {})", f.0, got[f.0], want[f.0]))
            .collect();
        assert!(
            differ.is_empty(),
            "{why}: member {key} differs from member {source} there in {}",
            differ.join(", ")
        );
    }
    assert_ne!(shipped.get("40l"), shipped.get("default"), "{why}");
    assert_ne!(shipped.get("default"), Weights::default(), "{why}");
}

#[test]
fn profile_json_equals_the_builtin_levels() {
    let p: Profiles = serde_json::from_str(include_str!("../../../profile.json")).unwrap();
    assert_eq!(p, Profiles::builtin());
    let names: BTreeSet<&str> = p.0.keys().map(|k| k.as_str()).collect();
    assert_eq!(names, LEVELS.into_iter().collect());
    // Levels are ordered: the six standard ones faster, deeper, less noisy; the eight training ones (by rank,
    // NOTES.md §3.6) faster and searching no less.
    for (i, group) in [&LEVELS[..6], &LEVELS[6..]].into_iter().enumerate() {
        let levels: Vec<_> = group.iter().map(|l| p.get(l).unwrap()).collect();
        for w in levels.windows(2) {
            assert!(w[1].pps > w[0].pps && w[1].max_depth >= w[0].max_depth);
            // (`max` is time-bound: 0 nodes)
            assert!(w[1].nodes >= w[0].nodes || w[1].think_ms > 0);
            assert!(i == 1 || w[1].max_depth > w[0].max_depth);
            assert!(w[1].eval_noise < w[0].eval_noise || w[1].eval_noise == 0.0);
            assert!(w[1].misdrop < w[0].misdrop || w[1].misdrop == 0.0);
        }
    }
    // only the training levels play like a person
    for (i, l) in LEVELS.iter().enumerate() {
        assert_eq!(p.get(l).unwrap().human.is_some(), i >= 6, "{l}");
    }
    let max = p.get("max").unwrap();
    assert!(
        max.eval_noise == 0.0 && max.temperature == 0.0 && max.max_width == 0 && max.kill_logic
    );
}

/// A level is node-bound (`nodes` > 0) or time-bound (`think_ms` > 0 with `nodes` 0): exactly one of the two is
/// positive. A level with both or neither is refused in one message naming the level, the two fields and the rule.
#[test]
fn a_level_is_node_bound_or_time_bound() {
    let builtin = Profiles::builtin();
    assert_eq!(builtin.validate(), Ok(()));
    for l in LEVELS {
        let p = builtin.get(l).unwrap();
        assert!((p.nodes > 0) != (p.think_ms > 0), "{l}");
    }
    let hard = *builtin.get("hard").unwrap();
    let rule = "exactly one of the two must be positive (nodes > 0: node-bound, think_ms > 0 with nodes 0: time-bound)";
    for (nodes, think_ms) in [(25_000, 150), (0, 0)] {
        let p = Profile {
            nodes,
            think_ms,
            ..hard
        };
        let table = Profiles([("mine".to_string(), p)].into());
        assert_eq!(
            table.validate(),
            Err(vec![format!(
                "mine.nodes and think_ms: {nodes} and {think_ms}, but {rule}"
            )])
        );
    }
    for (nodes, think_ms) in [(1, 0), (0, 1)] {
        let p = Profile {
            nodes,
            think_ms,
            ..hard
        };
        assert_eq!(p.validate(), Ok(()), "{nodes} {think_ms}");
    }
}

#[test]
fn field_table_matches_serde_names_and_get_set() {
    let fields = Weights::fields();
    assert!(fields.len() <= 70, "{} parameters", fields.len());
    let json = serde_json::to_value(Weights::default()).unwrap();
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(|k| k.as_str())
        .collect();
    let names: BTreeSet<&str> = fields.iter().map(|f| f.0).collect();
    assert_eq!(names, keys.into_iter().collect());
    assert_eq!(names.len(), fields.len());
    let mut w = Weights::default();
    for (i, &(name, scale)) in fields.iter().enumerate() {
        assert!(scale > 0.0, "{name}");
        assert_eq!(w.get(i), json[name].as_f64().unwrap() as f32, "{name}");
        w.set(i, i as f32);
        assert_eq!(
            serde_json::to_value(w).unwrap()[name].as_f64().unwrap(),
            i as f64
        );
    }
    // Missing fields keep their seed, unknown ones are rejected.
    let partial: Weights = serde_json::from_str(r#"{"holes": -9.0}"#).unwrap();
    assert_eq!(
        partial,
        Weights {
            holes: -9.0,
            ..Weights::default()
        }
    );
    assert!(serde_json::from_str::<Weights>(r#"{"hole": -9.0}"#).is_err());
}

#[test]
fn mode_overrides() {
    let w = Weights::default();
    assert_eq!(w.for_mode(0.0, false, false), w);
    let e = w.for_mode(1.0, false, false);
    assert_eq!(e.holes, w.holes * w.emergency_shape);
    assert_eq!(e.cancel, w.cancel * w.emergency_clear);
    assert_eq!(e.tsd, w.tsd * w.emergency_setup);
    let x = w.for_mode(0.2, true, false);
    assert_eq!((x.holes, x.cancel), (e.holes, e.cancel));
    assert_eq!(
        (x.tsd, x.b2b_chain, x.clear1, x.b2b_break),
        (0.0, 0.0, 0.0, 0.0)
    );
    let k = w.for_mode(0.0, false, true);
    assert_eq!(k.attack, w.attack * w.kill_attack);
    assert_eq!(
        (k.b2b_break, k.surge, k.reward_decay),
        (0.0, 0.0, w.kill_decay)
    );
}

/// Quick Play under a mod of `SEED_MODS` (Double Hole reversed) plays the hand-set seed (both tuned sets lose to it
/// there: TUNING.md *Which set each preset plays*); without it, the set its name selects. Asserted against the
/// shipped files, whatever sets they hold, and against a constructed file whose members all differ from the seed.
#[test]
fn seed_mods_play_the_hand_set_seed() {
    let seed = seed().get("default");
    assert_eq!(seed, Weights::default());
    let other = |holes| Weights {
        holes,
        ..Weights::default()
    };
    let constructed = WeightSets(
        [
            ("default".to_string(), other(-11.5)),
            ("quick-play".to_string(), other(-12.5)),
        ]
        .into(),
    );
    let qp = tb_engine::presets::preset("quick-play").unwrap();
    for sets in [shipped(), constructed.clone()] {
        assert_eq!(sets.for_rules(&qp), sets.get("quick-play"));
        for m in tb_bot::weights::SEED_MODS {
            let modded = tb_engine::zenith::with_mods(qp.clone(), &[m]);
            assert_eq!(sets.for_rules(&modded), seed, "{m:?}");
        }
    }
    assert_eq!(constructed.for_rules(&qp), other(-12.5));
    assert_ne!(other(-12.5), seed);
    assert_eq!(
        tb_bot::weights::SEED_MODS,
        [tb_engine::ZenithMod::DoubleHoleReversed]
    );
}
