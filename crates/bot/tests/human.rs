//! The human layer of the difficulty profiles (`Profile::human`, NOTES.md §3.6): levels without it play exactly as
//! they did before it existed (a recorded golden file), and the training levels' timing and key times. Their
//! deliberate mistakes: tests/deliberate.rs.
mod common;

use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{json, Value};
use tb_bot::bot::{drift_noise, key_times, piece_frames, CLOSE_CALL, KEY_FRAMES, MEAN_DIFFICULTY};
use tb_bot::tbp::{Config, Session};
use tb_bot::{
    act_due, bot_seed, difficulty, frames_per_piece, human_floor, run, Bot, Chance, Decision,
    Driver, Human, Observation, Profile, Profiles, WeightSets, Weights, WellMemory,
};
use tb_engine::config::SpinRule;
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_engine::{Piece, RuleConfig};

/// A level as the golden record plays it: node-bound (`max` at 20 000 nodes, the arena's turbo budget).
fn node_bound(level: &str) -> Profile {
    let p = *Profiles::builtin().get(level).unwrap();
    if p.nodes > 0 {
        p
    } else {
        Profile {
            nodes: 20_000,
            think_ms: 0,
            ..p
        }
    }
}

/// One match of `seats` bots of `profile` (bot seeds `bot_seed`), locks up to `frames`: one line per lock, "seat
/// stamp hold piece rot x y spin wasted keys".
fn game(rules: RuleConfig, seats: usize, seed: u32, profile: Profile, frames: u32) -> String {
    let rules = Arc::new(rules);
    let mut m = Match::new(Arc::clone(&rules), seats, seed);
    let mut ds: Vec<Driver> = (0..seats)
        .map(|s| {
            let bot = Bot::new(
                Arc::clone(&rules),
                Weights::default(),
                profile,
                bot_seed(seed, s),
            );
            Driver::new(bot, s, profile.pps)
        })
        .collect();
    let mut out = String::new();
    run(&mut m, &mut ds, frames, &mut |seat, stamp, s, _| {
        let p = s.placement;
        writeln!(
            out,
            "{seat} {stamp} {} {:?} {} {} {} {:?} {} {}",
            s.hold as u8,
            p.state.piece,
            p.state.rot,
            p.state.x,
            p.state.y,
            p.spin,
            s.wasted,
            s.keys()
        )
        .unwrap();
    });
    out
}

/// A TBP session at `profile` placing 30 pieces of a fixed shuffled sequence from an empty board: every
/// `suggestion` message, as sent.
fn conversation(profile: Profile, seed: u64) -> String {
    let mut rng = common::Rng::new(seed);
    let mut seq: Vec<Piece> = Vec::new();
    while seq.len() < 40 {
        let mut bag = Piece::ALL.to_vec();
        for i in (1..bag.len()).rev() {
            bag.swap(i, rng.below(i + 1));
        }
        seq.extend(bag);
    }
    let mut s = Session::new(Config {
        rules: RuleConfig::default(),
        profiles: Profiles::builtin(),
        profile,
        weights: WeightSets::default(),
        seed: 7,
    });
    let send = |s: &mut Session, msg: Value| s.handle(&msg.to_string(), &mut || false);
    let r = send(
        &mut s,
        json!({"type": "rules", "profile": profile, "seed": seed}),
    );
    assert!(r[0].contains("ready"), "{r:?}");
    let board = vec![json!(vec![Value::Null; 10]); 40];
    let start = json!({"type": "start", "hold": null, "queue": seq[..6], "combo": 0, "back_to_back": false,
        "board": board});
    assert!(send(&mut s, start).is_empty());
    let mut out = String::new();
    for next in &seq[6..36] {
        let r = send(&mut s, json!({"type": "suggest"}));
        let v: Value = serde_json::from_str(&r[0]).unwrap();
        writeln!(out, "{}", r[0]).unwrap();
        let mv = v["moves"][0].clone();
        assert!(!mv.is_null(), "{}", r[0]);
        assert!(send(&mut s, json!({"type": "play", "move": mv})).is_empty());
        assert!(send(&mut s, json!({"type": "new_piece", "piece": next})).is_empty());
    }
    out
}

/// The record of the six built-in levels (node-bound): `tetra-league-s2` duels (900 frames) and solo runs on the
/// default rules (1 200 frames), seeds 1–3, and a TBP conversation per level.
fn record() -> String {
    let mut out = String::new();
    for level in ["beginner", "easy", "medium", "hard", "expert", "max"] {
        let p = node_bound(level);
        for seed in 1..=3 {
            writeln!(out, "# {level} duel seed {seed}").unwrap();
            out += &game(preset("tetra-league-s2").unwrap(), 2, seed, p, 900);
            writeln!(out, "# {level} solo seed {seed}").unwrap();
            out += &game(RuleConfig::default(), 1, seed, p, 1_200);
        }
        writeln!(out, "# {level} tbp").unwrap();
        out += &conversation(p, 11);
    }
    out
}

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/levels.txt");

/// Without `human` every level plays exactly as before the human layer existed (same moves, lock frames, wasted
/// keys and TBP messages). `TB_WRITE_GOLDEN=1` rewrites the record (only ever from the code before a change).
#[test]
fn levels_without_human_play_as_recorded() {
    let got = record();
    if std::env::var_os("TB_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(std::path::Path::new(GOLDEN).parent().unwrap()).unwrap();
        std::fs::write(GOLDEN, &got).unwrap();
        return;
    }
    let want = std::fs::read_to_string(GOLDEN).expect("the golden record");
    if let Some((i, (a, b))) = want
        .lines()
        .zip(got.lines())
        .enumerate()
        .find(|(_, (a, b))| a != b)
    {
        panic!("line {}: recorded\n{a}\nnow\n{b}", i + 1);
    }
    assert_eq!(want.lines().count(), got.lines().count());
}

fn level(name: &str) -> Profile {
    *Profiles::builtin().get(name).unwrap()
}

const TRAINING: [&str; 8] = [
    "train-d", "train-c", "train-b", "train-a", "train-s", "train-ss", "train-u", "train-x",
];

/// How often a training level gives up each kind of chance stays within its bounds: four lines seldom at
/// any level (nobody leaves an open well again and again), T-spins seldom from `train-a` up (below, people mostly do
/// not see them), spins of other pieces freely; only the two lowest levels let things go in danger too.
#[test]
fn training_levels_give_up_chances_within_their_bounds() {
    let bounds = [
        ("train-d", 0.3, 1.0),
        ("train-c", 0.15, 1.0),
        ("train-b", 0.1, 1.0),
        ("train-a", 0.05, 0.35),
        ("train-s", 0.05, 0.25),
        ("train-ss", 0.05, 0.15),
        ("train-u", 0.05, 0.15),
        ("train-x", 0.05, 0.15),
    ];
    assert_eq!(bounds.map(|b| b.0), TRAINING);
    for (name, four_lines, t_spin) in bounds {
        let h = level(name).human.unwrap();
        // every rate is stated, none falls back to that of the finishing blows
        assert!(h.miss_four_lines.is_some() && h.miss_t_spin.is_some() && h.miss_spin.is_some());
        assert!(h.rate(Chance::FourLines) <= four_lines, "{name}: {h:?}");
        assert!(h.rate(Chance::TSpin) <= t_spin, "{name}: {h:?}");
        assert_eq!(h.rate(Chance::AllClear), h.rate(Chance::TSpin), "{name}");
        assert_eq!(
            h.miss_in_danger,
            ["train-d", "train-c"].contains(&name),
            "{name}"
        );
    }
}

/// No accidents at a training level (no noise, no sampling, no misdrops, no wasted keys), spins and kill
/// logic on, a small random part of the time; the six standard levels keep their error terms and have no human
/// layer.
#[test]
fn training_levels_make_no_accidents() {
    assert_eq!(&tb_bot::profile::LEVELS[6..], &TRAINING);
    for name in TRAINING {
        let p = level(name);
        assert_eq!(
            (p.eval_noise, p.temperature, p.misdrop, p.finesse_error),
            (0.0, 0.0, 0.0, 0.0),
            "{name}"
        );
        assert!(p.spins && p.kill_logic && p.hold && p.nodes > 0, "{name}");
        let h = p.human.unwrap_or_else(|| panic!("{name}: no human layer"));
        assert!(h.spread <= 0.15 && h.drift <= 0.08, "{name}: {h:?}");
        assert!(h.miss > 0.0 && h.miss <= 0.8, "{name}: {h:?}");
        // a weaker placement at most every fourth piece (0: none)
        assert!(
            h.mistake_every == 0 || h.mistake_every >= 4,
            "{name}: {h:?}"
        );
    }
    for name in ["beginner", "easy", "medium", "hard", "expert"] {
        let p = level(name);
        assert!(
            p.human.is_none() && p.misdrop > 0.0 && p.eval_noise > 0.0,
            "{name}"
        );
    }
    // the levels get faster rank by rank
    let pps: Vec<f32> = TRAINING.iter().map(|n| level(n).pps).collect();
    assert!(pps.windows(2).all(|w| w[0] < w[1]), "{pps:?}");
}

#[test]
fn human_fields_are_range_checked() {
    let base = level("train-b");
    let h = base.human.unwrap();
    let with = |h: Human| Profile {
        human: Some(h),
        ..base
    };
    assert_eq!(base.validate(), Ok(()));
    for (bad, msg) in [
        (
            Human { spread: 1.5, ..h },
            "human.spread: 1.5 is out of range (allowed: 0..=1)",
        ),
        (
            Human {
                hesitation: -0.1,
                ..h
            },
            "human.hesitation: -0.1 is out of range (allowed: 0..=2)",
        ),
        (
            Human {
                pressure: f32::NAN,
                ..h
            },
            "human.pressure: NaN is out of range (allowed: 0..=3)",
        ),
        (
            Human { drift: 0.6, ..h },
            "human.drift: 0.6 is out of range (allowed: 0..=0.5)",
        ),
        (
            Human { miss: 1.5, ..h },
            "human.miss: 1.5 is out of range (allowed: 0..=1)",
        ),
        (
            Human {
                mistake_size: -0.5,
                ..h
            },
            "human.mistake_size: -0.5 is out of range (allowed: 0..=1)",
        ),
        (
            Human { skim: 1.1, ..h },
            "human.skim: 1.1 is out of range (allowed: 0..=1)",
        ),
        (
            Human {
                miss_four_lines: Some(1.5),
                ..h
            },
            "human.miss_four_lines: 1.5 is out of range (allowed: 0..=1)",
        ),
        (
            Human {
                miss_t_spin: Some(-0.5),
                ..h
            },
            "human.miss_t_spin: -0.5 is out of range (allowed: 0..=1)",
        ),
        (
            Human {
                miss_spin: Some(f32::NAN),
                ..h
            },
            "human.miss_spin: NaN is out of range (allowed: 0..=1)",
        ),
    ] {
        assert_eq!(with(bad).validate(), Err(vec![msg.to_string()]));
    }
    let all = Human {
        spread: 2.0,
        hesitation: 3.0,
        mean_difficulty: 1.5,
        mean_difficulty_t_spins: Some(1.5),
        mean_difficulty_all_spins: Some(1.5),
        mean_difficulty_handheld: Some(1.5),
        mean_difficulty_stupid: Some(1.5),
        mean_difficulty_no_spins: Some(1.5),
        pressure: 4.0,
        drift: 1.0,
        miss: 2.0,
        miss_four_lines: Some(2.0),
        miss_t_spin: Some(2.0),
        miss_spin: Some(2.0),
        miss_in_danger: true,
        mistake_every: 3,
        mistake_size: 2.0,
        skim: 2.0,
    };
    assert_eq!(with(all).validate().unwrap_err().len(), 16);
    let table = Profiles([("mine".to_string(), with(Human { drift: 0.6, ..h }))].into());
    assert_eq!(
        table.validate(),
        Err(vec![
            "mine.human.drift: 0.6 is out of range (allowed: 0..=0.5)".to_string()
        ])
    );
    // absent by default and left out when serialized; an object of exactly these numbers
    let hard = serde_json::to_value(level("hard")).unwrap();
    assert!(hard.get("human").is_none(), "{hard}");
    let mut v = serde_json::to_value(base).unwrap();
    // (`miss_in_danger` only where it is set)
    assert_eq!(
        v["human"],
        json!({"spread": h.spread, "hesitation": h.hesitation, "mean_difficulty": h.mean_difficulty,
            "mean_difficulty_t_spins": h.mean_difficulty_t_spins,
            "mean_difficulty_all_spins": h.mean_difficulty_all_spins,
            "mean_difficulty_handheld": h.mean_difficulty_handheld,
            "mean_difficulty_stupid": h.mean_difficulty_stupid,
            "mean_difficulty_no_spins": h.mean_difficulty_no_spins,
            "pressure": h.pressure, "drift": h.drift, "miss": h.miss, "miss_four_lines": h.miss_four_lines,
            "miss_t_spin": h.miss_t_spin, "miss_spin": h.miss_spin, "mistake_every": h.mistake_every,
            "mistake_size": h.mistake_size, "skim": h.skim})
    );
    assert_eq!(serde_json::from_value::<Profile>(v.clone()).unwrap(), base);
    let c = serde_json::to_value(level("train-c")).unwrap();
    assert_eq!(c["human"]["miss_in_danger"], json!(true));
    assert_eq!(
        serde_json::from_value::<Profile>(c).unwrap(),
        level("train-c")
    );
    v["human"]["shyness"] = json!(1);
    assert!(serde_json::from_value::<Profile>(v.clone()).is_err());
    v["human"] = json!({"spread": 0.3});
    assert!(serde_json::from_value::<Profile>(v.clone()).is_err());
    // the deliberate mistakes and the mean difficulty may be left out (a layer written before them: no deliberate
    // mistakes, the common mean difficulty)
    v["human"] = json!({"spread": 0.1, "hesitation": 1, "pressure": 0.5, "drift": 0.05});
    let old = serde_json::from_value::<Profile>(v.clone())
        .unwrap()
        .human
        .unwrap();
    assert_eq!(
        (old.miss, old.mistake_every, old.mistake_size, old.skim),
        (0.0, 0, 0.0, 0.0)
    );
    assert_eq!(old.mean_difficulty, MEAN_DIFFICULTY as f32);
    v["human"]["mistake_every"] = json!(-1);
    assert!(serde_json::from_value::<Profile>(v).is_err());
}

/// A profile file written before the rates by kind (one `miss` for everything) loads as it did and plays as with
/// all rates set to that `miss`; nothing is let go in danger.
#[test]
fn a_profile_with_one_miss_rate_plays_as_before() {
    let old: Profile = serde_json::from_value(json!({
        "pps": 1.337, "nodes": 8000, "max_width": 128, "diversity": 4, "max_depth": 2, "eval_noise": 0.0,
        "temperature": 0.0, "misdrop": 0.0, "finesse_error": 0.0, "spins": true, "hold": true, "kill_logic": true,
        "speculate": true, "human": {"spread": 0.12, "hesitation": 1.4, "mean_difficulty": 0.449, "pressure": 0.4,
            "drift": 0.06, "miss": 0.27, "mistake_every": 12, "mistake_size": 1.0, "skim": 0.8}
    }))
    .unwrap();
    assert_eq!(old.validate(), Ok(()));
    let h = old.human.unwrap();
    assert_eq!(
        (
            h.miss_four_lines,
            h.miss_t_spin,
            h.miss_spin,
            h.miss_in_danger
        ),
        (None, None, None, false)
    );
    for c in [
        Chance::FourLines,
        Chance::TSpin,
        Chance::AllClear,
        Chance::Spin,
    ] {
        assert_eq!(h.rate(c), 0.27);
    }
    // written back as it was read
    let v = serde_json::to_value(old).unwrap();
    assert!(v["human"].get("miss_spin").is_none(), "{v}");
    let all = Profile {
        human: Some(Human {
            miss_four_lines: Some(0.27),
            miss_t_spin: Some(0.27),
            miss_spin: Some(0.27),
            ..h
        }),
        ..old
    };
    let rules = || preset("tetra-league-s2").unwrap();
    for seed in 1..=3 {
        assert_eq!(
            game(rules(), 2, seed, old, 5_400),
            game(rules(), 2, seed, all, 5_400)
        );
    }
}

/// One mean difficulty per class of spin rule. A profile with the one value for all of them (written before the
/// classes) still loads and plays as it did, whatever counts as a spin; under Tetra League's rules a level with the
/// others plays every piece like one without them.
#[test]
fn each_class_of_spin_rules_has_its_own_mean_difficulty() {
    let own = |k: usize| (k + 1) as f32 / 10.0;
    let h = Human {
        mean_difficulty: own(0),
        mean_difficulty_t_spins: Some(own(1)),
        mean_difficulty_all_spins: Some(own(2)),
        mean_difficulty_handheld: Some(own(3)),
        mean_difficulty_stupid: Some(own(4)),
        mean_difficulty_no_spins: Some(own(5)),
        ..level("train-b").human.unwrap()
    };
    let mut rules = Vec::new();
    for (k, class) in SPIN_CLASSES.iter().enumerate() {
        for &r in *class {
            assert_eq!(h.mean_difficulty_under(r), own(k), "{r:?}");
            rules.push(r);
        }
    }
    assert_eq!(rules.len(), SpinRule::ALL.len());
    assert!(SpinRule::ALL.iter().all(|r| rules.contains(r)));
    let league = preset("tetra-league-s2").unwrap();
    let t_spins = RuleConfig {
        spins: SpinRule::TSpins,
        ..league.clone()
    };
    for name in ["train-c", "train-ss"] {
        let p = level(name);
        let mut v = serde_json::to_value(p).unwrap();
        let human = v["human"].as_object_mut().unwrap();
        human.retain(|k, _| !k.starts_with("mean_difficulty_"));
        let old: Profile = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(old.validate(), Ok(()));
        assert_eq!(
            serde_json::to_value(old).unwrap(),
            v,
            "written back as read"
        );
        let h = old.human.unwrap();
        for r in SpinRule::ALL {
            assert_eq!(h.mean_difficulty_under(r), h.mean_difficulty);
        }
        // the same as with that value written out for every class
        let all = Profile {
            human: Some(Human {
                mean_difficulty_t_spins: Some(h.mean_difficulty),
                mean_difficulty_all_spins: Some(h.mean_difficulty),
                mean_difficulty_handheld: Some(h.mean_difficulty),
                mean_difficulty_stupid: Some(h.mean_difficulty),
                mean_difficulty_no_spins: Some(h.mean_difficulty),
                ..h
            }),
            ..old
        };
        for seed in 1..=2 {
            let play = |rules: &RuleConfig, p| game(rules.clone(), 2, seed, p, 5_400);
            assert_eq!(play(&t_spins, old), play(&t_spins, all), "{name} {seed}");
            assert_eq!(play(&league, old), play(&league, p), "{name} {seed}");
            assert_ne!(play(&t_spins, old), play(&t_spins, p), "{name} {seed}");
        }
    }
}

fn decision(
    keys: usize,
    tuck: bool,
    hold: bool,
    covers: bool,
    scores: (f32, Option<f32>, f32),
) -> Decision {
    Decision {
        keys,
        tuck,
        hold,
        covers,
        best: scores.0,
        alternative: scores.1,
        median: scores.2,
    }
}

/// `difficulty` of hand-made decisions: each term alone, the extremes, and independence from the scale of the scores;
/// a decision the search finds close is as hard as they get.
#[test]
fn difficulty_of_hand_made_decisions() {
    let clear = (10.0, Some(0.0), 0.0);
    let close = |d: &Decision| difficulty(d);
    // an obvious move: one or two keys, nothing tucked, held or covered, far ahead of the alternative
    assert_eq!(close(&decision(1, false, false, false, clear)), 0.0);
    assert_eq!(close(&decision(2, false, false, false, clear)), 0.0);
    // keys beyond the first two, up to 4 of them
    for (keys, want) in [(3, 0.0625), (4, 0.125), (6, 0.25), (12, 0.25)] {
        assert_eq!(
            close(&decision(keys, false, false, false, clear)),
            want,
            "{keys} keys"
        );
    }
    assert_eq!(close(&decision(2, true, false, false, clear)), 0.2);
    assert_eq!(close(&decision(2, false, true, false, clear)), 0.1);
    assert_eq!(close(&decision(2, false, false, true, clear)), 0.2);
    // closeness: the gap to the alternative against the best move's lead over the median
    for (scores, want) in [
        ((10.0, Some(5.0), 0.0), 0.125),
        ((10.0, Some(9.0), 0.0), 0.225),
        ((10.0, Some(10.0), 0.0), 1.0), // two moves as good as each other
        ((10.0, Some(9.99), 0.0), 1.0),
        ((3.0, Some(3.0), 3.0), 1.0), // every move scores the same
        ((10.0, None, 10.0), 0.0),    // no alternative
        ((f32::NEG_INFINITY, Some(f32::NEG_INFINITY), 0.0), 1.0),
        ((1.0, Some(f32::NEG_INFINITY), 0.0), 0.0),
    ] {
        assert_eq!(
            close(&decision(2, false, false, false, scores)),
            want,
            "{scores:?}"
        );
    }
    // the edge of a close call: just below it closeness counts like the other terms
    let lead = |c: f32| (1.0, Some(c), 0.0);
    assert_eq!(
        close(&decision(2, false, false, false, lead(CLOSE_CALL))),
        1.0
    );
    let d = close(&decision(2, false, false, false, lead(CLOSE_CALL - 0.001)));
    assert!((d - 0.25).abs() < 0.001, "{d}");
    // everything at once
    assert_eq!(
        close(&decision(7, true, true, true, (2.0, Some(2.0), -1.0))),
        1.0
    );
    // the weights' scale does not matter
    for d in [
        decision(3, false, true, false, (-4.0, Some(-5.0), -9.0)),
        decision(5, true, false, true, (12.5, Some(11.0), 3.0)),
        decision(2, false, false, false, (0.7, Some(0.1), -0.2)),
    ] {
        let base = difficulty(&d);
        assert!((0.0..=1.0).contains(&base));
        for k in [0.01f32, 3.0, 1000.0] {
            let scaled = Decision {
                best: d.best * k,
                alternative: d.alternative.map(|a| a * k),
                median: d.median * k,
                ..d
            };
            assert!((difficulty(&scaled) - base).abs() < 1e-5, "{d:?} × {k}");
        }
    }
}

/// `piece_frames`: the least time and the keys' room, hesitation in piece times, danger and drift.
#[test]
fn piece_time_follows_difficulty_danger_and_drift() {
    let h = Human {
        spread: 0.12,
        hesitation: 1.4,
        mean_difficulty: 0.35,
        pressure: 1.0,
        drift: 0.08,
        ..level("train-b").human.unwrap()
    };
    let fpp = 43;
    let t = |d: f32, danger: f32, drift: f32, z: f32, keys: usize, wasted: u8| {
        piece_frames(&h, fpp, d, danger, drift, &mut || z, keys, wasted)
    };
    // the hardest decision takes `hesitation` piece times more than the easiest (z = σ / 2: no jitter)
    let z0 = h.spread / 2.0;
    let (easy, hard) = (t(0.0, 0.0, 0.0, z0, 2, 0), t(1.0, 0.0, 0.0, z0, 2, 0));
    assert!(
        (hard as f64 - easy as f64 - 1.4 * 43.0).abs() <= 1.0,
        "{easy} {hard}"
    );
    // an average decision on a calm board at the mean speed takes one piece time
    assert!((t(0.35, 0.0, 0.0, z0, 2, 0) as i32 - 43).abs() <= 1);
    // danger and drift scale it
    let calm = t(0.5, 0.0, 0.0, z0, 2, 0);
    assert!((t(0.5, 1.0, 0.0, z0, 2, 0) as f64 - 2.0 * calm as f64).abs() <= 1.0);
    assert!((t(0.5, 0.0, 1.0, z0, 2, 0) as f64 - 1.08 * calm as f64).abs() <= 1.0);
    assert!((t(0.5, 0.0, -1.0, z0, 2, 0) as f64 - 0.92 * calm as f64).abs() <= 1.0);
    // wasted keys add their time
    assert_eq!(t(0.5, 0.0, 0.0, z0, 4, 2), calm + 2 * KEY_FRAMES);
    // the least time: the floor plus room for every key after the first; below it a small jitter (z = −9: none)
    assert_eq!(human_floor(43), 18);
    assert_eq!(t(0.0, 0.0, 0.0, -9.0, 1, 0), 18);
    assert_eq!(t(0.0, 0.0, 0.0, -9.0, 2, 0), 18 + KEY_FRAMES);
    assert_eq!(t(0.0, 0.0, 0.0, -9.0, 9, 0), 18 + 8 * KEY_FRAMES);
    assert!(t(0.5, 0.0, 0.0, 2.0, 2, 0) > calm);
    // (the first draw sets the piece's edge, 0 to 2 frames after the least time: here 0)
    // a time below it is drawn again; only a run of such draws falls back to the least time plus 0 to 4 frames
    let mut draws = [-9.0, -9.0, -9.0, z0].into_iter();
    let again = piece_frames(&h, fpp, 0.5, 0.0, 0.0, &mut || draws.next().unwrap(), 2, 0);
    assert_eq!(again, calm);
    let least = 18 + 11 * KEY_FRAMES;
    for (jitter, want) in [(-3.0, 0), (-0.6, 1), (0.0, 2), (0.6, 3), (3.0, 4)] {
        let mut draws = std::iter::repeat_n(-9.0, 9).chain([jitter]);
        let t = piece_frames(&h, fpp, 0.0, 0.0, 0.0, &mut || draws.next().unwrap(), 12, 0);
        assert_eq!(t, least + want, "jitter draw {jitter}");
    }
}

/// `key_times` of hand-made moves: the keys come at the end of the piece's time a steady gap apart (a tenth of the
/// piece time, 3 to 6 frames), the drop at `time`; a frame more or less on an outlying draw; in a hard decision the
/// piece hovers a third of its time before the drop when there is room; keys that do not fit shrink the gaps, never
/// below 3 frames, never before the floor.
#[test]
fn key_times_of_hand_made_moves() {
    let calm =
        |time, fpp, keys, hover| key_times(time, human_floor(fpp), fpp, keys, hover, &mut || 0.0);
    assert_eq!(calm(43, 43, 4, false), vec![31, 35, 39, 43]);
    assert_eq!(calm(43, 43, 1, false), vec![43]);
    assert_eq!(calm(43, 43, 0, false), Vec::<u32>::new());
    // the gap is a tenth of the piece time, at least 3 and at most 6 frames
    assert_eq!(calm(25, 20, 3, false), vec![19, 22, 25]);
    assert_eq!(calm(120, 82, 3, false), vec![108, 114, 120]);
    // outlying draws: a frame more or less
    let mut z = [2.0f32, -2.0, 0.5].into_iter();
    assert_eq!(
        key_times(43, 18, 43, 4, false, &mut || z.next().unwrap()),
        vec![31, 36, 39, 43]
    );
    // hover: a third of the time before the drop
    assert_eq!(calm(60, 43, 4, true), vec![32, 36, 40, 60]);
    // no room: the hover shrinks first, then the gaps, down to 3 frames
    assert_eq!(calm(30, 43, 4, true), vec![18, 22, 26, 30]);
    assert_eq!(calm(27, 43, 4, false), vec![18, 21, 24, 27]);
    assert_eq!(
        calm(18 + 3 * 8, 43, 9, false),
        (0..9).map(|k| 18 + 3 * k).collect::<Vec<_>>()
    );
    for (time, fpp, keys, hover) in [
        (50, 20, 7, true),
        (21, 20, 5, false),
        (200, 82, 12, true),
        (9, 20, 1, true),
    ] {
        let at = calm(time, fpp, keys, hover);
        assert_eq!(at.len(), keys);
        assert_eq!(*at.last().unwrap(), time);
        assert!(at[0] >= human_floor(fpp), "{at:?}");
        assert!(at.windows(2).all(|w| w[1] >= w[0] + KEY_FRAMES), "{at:?}");
    }
}

/// The smooth drift noise: in [−1, 1], a function of (seed, frame), slow, different per seed.
#[test]
fn drift_is_smooth_noise_of_the_seed() {
    for seed in [0u64, 1, 0x1234_5678_9abc] {
        let n: Vec<f32> = (0..36_000).map(|f| drift_noise(seed, f)).collect();
        assert!(n.iter().all(|v| (-1.0..=1.0).contains(v)));
        assert!(n.windows(2).all(|w| (w[1] - w[0]).abs() <= 0.002));
        let (lo, hi) = n
            .iter()
            .fold((1.0f32, -1.0f32), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(hi - lo > 0.5, "seed {seed}: {lo}..{hi}");
        assert_eq!(n[1234], drift_noise(seed, 1234));
    }
    assert_ne!(drift_noise(1, 5_000), drift_noise(2, 5_000));
}

/// Observations of solo runs at `profile` and `weights` on the default rules (seeds `seeds`, `frames` frames each):
/// one per frame at which its driver acts.
fn positions(
    profile: Profile,
    weights: Weights,
    seeds: std::ops::Range<u32>,
    frames: u32,
) -> Vec<Observation> {
    let rules = Arc::new(RuleConfig::default());
    let mut out = Vec::new();
    for seed in seeds {
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let bot = Bot::new(Arc::clone(&rules), weights, profile, bot_seed(seed, 0));
        let mut d = [Driver::new(bot, 0, profile.pps)];
        while let Some(f) = d[0].due(&m) {
            if f > frames {
                break;
            }
            m.advance_to(f);
            if d[0].due(&m) == Some(m.frame()) {
                out.push(Observation::from_match(&m, 0));
                act_due(&mut m, &mut d);
            }
        }
    }
    out
}

/// One piece of a paced run.
struct Piece_ {
    /// The lock's frame, the bot's time for the piece, its keys and their times.
    frame: u32,
    time: u32,
    keys: usize,
    at: Vec<u32>,
    d: f32,
    danger: f32,
    /// A T-spin or an all clear was on offer.
    look: bool,
    /// Something was let go on purpose.
    let_go: bool,
}

/// The first two minutes of a round, in frames.
const TWO_MINUTES: u32 = 7_200;

/// Solo runs of 300 pieces on a calm board (`RuleConfig::default()`, the default custom-room rules, with the shipped
/// weights, no garbage, seeds `seeds`): every piece, and the pace in pieces per second over the first two minutes and
/// over all 300 pieces.
fn paced(profile: Profile, seeds: std::ops::Range<u32>) -> (Vec<Piece_>, f64, f64) {
    solos(profile, &[RuleConfig::default().spins], seeds, u32::MAX)
}

/// The same under these spin rules in turn, each run over once the clock reaches `until`.
fn solos(
    profile: Profile,
    spins: &[SpinRule],
    seeds: std::ops::Range<u32>,
    until: u32,
) -> (Vec<Piece_>, f64, f64) {
    let mut pieces: Vec<Piece_> = Vec::new();
    let (mut early, mut first, mut whole) = (0u32, 0u32, 0u32);
    for (&spins, seed) in spins.iter().cycle().zip(seeds) {
        let rules = Arc::new(RuleConfig {
            spins,
            ..RuleConfig::default()
        });
        let w = shipped().for_rules(&rules);
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let bot = Bot::new(Arc::clone(&rules), w, profile, bot_seed(seed, 0));
        let mut d = [Driver::new(bot, 0, profile.pps)];
        let (mut n, mut last) = (0, 0);
        while n < 300 && last < until {
            let Some(f) = d[0].due(&m) else { break };
            m.advance_to(f);
            if d[0].due(&m) != Some(m.frame()) {
                continue;
            }
            for (_, s, _) in act_due(&mut m, &mut d) {
                (n, last) = (n + 1, m.frame());
                early += (last < TWO_MINUTES) as u32;
                let look = matches!(s.info.chance, Some(Chance::TSpin | Chance::AllClear));
                pieces.push(Piece_ {
                    frame: last,
                    time: s.time.expect("a human level's time"),
                    keys: s.keys(),
                    at: s.key_times.clone().expect("a human level's key times"),
                    d: s.info.difficulty.expect("a human level's difficulty"),
                    danger: s.info.danger,
                    look,
                    let_go: s.info.missed.is_some(),
                });
            }
        }
        first += last.min(TWO_MINUTES);
        whole += last;
    }
    let pace = |n: u32, frames: u32| n as f64 * 60.0 / frames as f64;
    let n = pieces.len() as u32;
    (pieces, pace(early, first), pace(n, whole))
}

fn shipped() -> WeightSets {
    serde_json::from_str(include_str!("../../../weights.json")).unwrap()
}

/// What the slow pieces of a run (slower than 1.75 x the normal piece time) are.
struct Slow {
    n: usize,
    /// Without a reason: difficulty below 0.5, danger below 0.3 and no T-spin or all clear on offer.
    reasonless: usize,
    /// Pieces at which something was let go on purpose.
    let_go: usize,
    /// (slow, all) of the T-spins and all clears on offer on a calm board, taken and given up.
    taken: (usize, usize),
    given: (usize, usize),
}

/// What the times of `pieces` of level `name` must be like: they leave room for the keys, whose times follow the rule
/// (NOTES.md §3.6, *Key times*); of the slow pieces at least 97 % have a reason (`slack` pieces are allowed in a small
/// sample); no frame count holding at least `min_count` pieces holds more than twice its neighbours' mean share (fewer
/// pieces are sampling noise).
fn pauses_have_a_reason(name: &str, pieces: &[Piece_], min_count: f64, slack: f64) -> Slow {
    let p = level(name);
    let fpp = frames_per_piece(p.pps);
    let floor = human_floor(fpp);
    for x in pieces {
        assert!(
            x.time >= floor + KEY_FRAMES * (x.keys as u32 - 1),
            "{name}: {} frames for {} keys",
            x.time,
            x.keys
        );
        assert_eq!(x.at.len(), x.keys, "{name}");
        assert_eq!(*x.at.last().unwrap(), x.time, "{name}: {:?}", x.at);
        assert!(x.at[0] >= floor, "{name}: {:?}", x.at);
        assert!(
            x.at.windows(2).all(|w| w[1] >= w[0] + KEY_FRAMES),
            "{name}: {:?}",
            x.at
        );
    }
    let slow = |x: &&Piece_| x.time as f64 > 1.75 * 60.0 / p.pps as f64;
    let of = |given: bool| {
        let v = || {
            let calm = |x: &&Piece_| x.look && x.danger < 0.5 && x.let_go == given;
            pieces.iter().filter(calm)
        };
        (v().filter(slow).count(), v().count())
    };
    let r = Slow {
        n: pieces.iter().filter(slow).count(),
        reasonless: pieces
            .iter()
            .filter(slow)
            .filter(|x| x.d < 0.5 && x.danger < 0.3 && !x.look)
            .count(),
        let_go: pieces.iter().filter(slow).filter(|x| x.let_go).count(),
        taken: of(false),
        given: of(true),
    };
    assert!(
        r.reasonless as f64 <= (0.03 * r.n as f64).max(slack),
        "{name}: {} of {} slow pieces without a reason",
        r.reasonless,
        r.n
    );
    let count = |t: u32| pieces.iter().filter(|x| x.time == t).count() as f64;
    let top = pieces.iter().map(|x| x.time).max().unwrap();
    for t in 1..=top {
        let c = count(t);
        if c >= min_count {
            let around = (count(t - 1) + count(t + 1)) / 2.0;
            assert!(
                c <= 2.0 * around,
                "{name}: {c} pieces at {t} frames, {around} around it"
            );
        }
    }
    r
}

/// `pps` is a level's pace in the first two minutes of a round under the default custom-room rules, a calm board
/// before gravity forces the piece (within 5 %). Its pieces vary, slow pieces have a reason, and every time leaves
/// room for its keys. A sample at the level's own budget (8 games of 300 pieces); the acceptance over 20 000
/// pieces per level is `pauses_have_a_reason_over_20_000_pieces` (ignored by default).
#[test]
fn training_levels_keep_their_pps_for_two_minutes_with_reasoned_pauses() {
    let check = |name: &str| {
        let p = level(name);
        let fpp = frames_per_piece(p.pps);
        let (pieces, early, whole) = paced(p, 1..9);
        let slow = pauses_have_a_reason(name, &pieces, 50.0, 2.0);
        let mut t: Vec<f64> = pieces
            .iter()
            .filter(|x| x.frame < TWO_MINUTES)
            .map(|x| x.time as f64)
            .collect();
        t.sort_by(f64::total_cmp);
        let n = t.len();
        let mean = t.iter().sum::<f64>() / n as f64;
        let sd = (t.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
        let d = pieces.iter().map(|x| x.d as f64).sum::<f64>() / pieces.len() as f64;
        println!(
            "{name}: {early:.3} PPS in the first two minutes (pps {}), {whole:.3} over 300 pieces; {n} pieces, time \
             mean {mean:.1} median {} p10 {} p90 {} sd {sd:.1} frames (fpp {fpp}), mean difficulty {d:.3}, {} slow \
             pieces, {} without a reason",
            p.pps,
            t[n / 2],
            t[n / 10],
            t[n * 9 / 10],
            slow.n,
            slow.reasonless
        );
        assert!(
            (early / p.pps as f64 - 1.0).abs() <= 0.05,
            "{name}: {early:.3} PPS"
        );
        assert!(
            (0.1..=0.8).contains(&(sd / mean)),
            "{name}: sd {sd:.1} of {mean:.1}"
        );
    };
    for levels in TRAINING.chunks(4) {
        std::thread::scope(|s| {
            for &name in levels {
                s.spawn(move || check(name));
            }
        });
    }
}

/// The spin rules by the class whose mean difficulty they share (`Human::mean_difficulty_under`), Tetra League's first.
const SPIN_CLASSES: [&[SpinRule]; 6] = [
    &[SpinRule::AllMiniPlus, SpinRule::AllMini, SpinRule::MiniOnly],
    &[SpinRule::TSpins, SpinRule::TSpinsPlus],
    &[SpinRule::All, SpinRule::AllPlus],
    &[SpinRule::Handheld],
    &[SpinRule::Stupid],
    &[SpinRule::None],
];

/// `pps` is a level's pace in the first two minutes of calm play under every spin rule, not only under Tetra League's
/// (`training_levels_keep_their_pps_for_two_minutes_with_reasoned_pauses`): within 5 % at all eight levels for each
/// class of spin rules. 10 games each, 4 from train-s up, the rules of a class in turn.
#[test]
fn pps_is_the_pace_of_the_first_two_minutes_under_every_spin_rule() {
    let classes = &SPIN_CLASSES[1..];
    let off: Vec<Vec<(&str, f64)>> = std::thread::scope(|s| {
        let run: Vec<_> = classes
            .iter()
            .map(|class| {
                s.spawn(move || {
                    let pace = |(k, name): (usize, &&'static str)| {
                        let p = level(name);
                        let seeds = 101..if k < 4 { 111 } else { 105 };
                        let (_, early, _) = solos(p, class, seeds, TWO_MINUTES);
                        (*name, 100.0 * (early / p.pps as f64 - 1.0))
                    };
                    TRAINING.iter().enumerate().map(pace).collect()
                })
            })
            .collect();
        run.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut wrong = Vec::new();
    for (class, levels) in classes.iter().zip(off) {
        println!("{class:?}: {levels:+.1?} % off");
        wrong.extend(
            levels
                .into_iter()
                .filter(|x| x.1.abs() > 5.0)
                .map(|x| (class[0], x)),
        );
    }
    assert!(wrong.is_empty(), "{wrong:+.1?}");
}

/// The same over at least 20 000 pieces per level at its own budget: the pace of the first two
/// minutes; slow pieces with a reason; a T-spin or an all clear on offer makes the bot stop as often when it takes it
/// as when it gives it up (within 3 standard errors); from `train-b` up at most 60 % of the slow pieces are ones at
/// which something is let go. Slow (minutes in release): `cargo test --release -p tb-bot --test human -- --ignored
/// --nocapture pauses_have`.
#[test]
#[ignore]
fn pauses_have_a_reason_over_20_000_pieces() {
    for levels in TRAINING.chunks(4) {
        std::thread::scope(|s| {
            for &name in levels {
                s.spawn(move || {
                    let p = level(name);
                    let (pieces, early, whole) = paced(p, 1001..1073);
                    let slow = pauses_have_a_reason(name, &pieces, 100.0, 0.0);
                    let share = |(a, b): (usize, usize)| a as f64 / b.max(1) as f64;
                    let (taken, given) = (share(slow.taken), share(slow.given));
                    let let_go = share((slow.let_go, slow.n));
                    println!(
                        "{name}: {} pieces, {early:.3} PPS in the first two minutes (pps {}), {whole:.3} over 300 \
                         pieces; {} slower than 1.75 x {:.1} frames, {} of them without a reason, {:.0} % deliberate; \
                         T-spins and all clears on offer: slow {:.1} % of {} taken, {:.1} % of {} given up",
                        pieces.len(),
                        p.pps,
                        slow.n,
                        60.0 / p.pps,
                        slow.reasonless,
                        100.0 * let_go,
                        100.0 * taken,
                        slow.taken.1,
                        100.0 * given,
                        slow.given.1
                    );
                    assert!(pieces.len() >= 20_000, "{name}");
                    assert!((early / p.pps as f64 - 1.0).abs() <= 0.05, "{name}: {early:.3} PPS");
                    let all = share((slow.taken.0 + slow.given.0, slow.taken.1 + slow.given.1));
                    let se = |n: usize| all * (1.0 - all) / n.max(1) as f64;
                    let error = (se(slow.taken.1) + se(slow.given.1)).sqrt();
                    assert!((taken - given).abs() <= 3.0 * error, "{name}: {taken:.3} {given:.3}");
                    let low = ["train-d", "train-c"].contains(&name);
                    assert!(low || let_go <= 0.6, "{name}: {let_go:.2} of the slow pieces deliberate");
                });
            }
        });
    }
}

/// A human level's suggestion, its time included, is a function of (seed, observation): the same in any order of
/// calls and from a fresh bot; another seed times the pieces differently.
#[test]
fn human_suggestions_depend_on_seed_and_observation_only() {
    let rules = Arc::new(RuleConfig::default());
    let p = level("train-b");
    let obs = positions(p, Weights::default(), 1..3, 1_200);
    let bot = |seed| Bot::new(Arc::clone(&rules), Weights::default(), p, seed);
    let (mut a, mut b) = (bot(5), bot(5));
    let forward: Vec<_> = obs.iter().map(|o| a.suggest(o, &mut || false)).collect();
    let mut backward: Vec<_> = obs
        .iter()
        .rev()
        .map(|o| b.suggest(o, &mut || false))
        .collect();
    backward.reverse();
    assert_eq!(forward, backward);
    for (o, s) in obs.iter().zip(&forward).step_by(7) {
        assert_eq!(&bot(5).suggest(o, &mut || false), s);
        // the same question again
        assert_eq!(&a.suggest(o, &mut || false), s);
    }
    assert!(forward.iter().all(|s| {
        let s = s.as_ref().unwrap();
        s.time.is_some() && s.key_times.is_some() && s.info.difficulty.is_some()
    }));
    let other: Vec<_> = obs
        .iter()
        .map(|o| bot(6).suggest(o, &mut || false).unwrap().time)
        .collect();
    assert_ne!(
        other,
        forward
            .iter()
            .map(|s| s.as_ref().unwrap().time)
            .collect::<Vec<_>>()
    );
    // without the human layer: no time, no key times, nothing let go
    let plain = Profile { human: None, ..p };
    let s = Bot::new(Arc::clone(&rules), Weights::default(), plain, 5)
        .suggest(&obs[0], &mut || false)
        .unwrap();
    assert_eq!(
        (s.time, s.key_times, s.info.missed, s.info.difficulty),
        (None, None, None, None)
    );
}

/// One seat of the reference: the pacing rule written from its statement, played beside the `Driver`.
struct Shadow {
    bot: Bot,
    /// Match frame of the last lock.
    last: Option<u32>,
    /// The observed move, the garbage rows then, and its frame.
    plan: Option<(tb_bot::Suggestion, u32, u32)>,
    retry: u32,
    well: WellMemory,
}

/// The `Driver` (as `run` and the bench step it) paces a human level exactly as the rule says: observe at f0 =
/// max(spawn, last lock + floor), play at f1 = max(f0, last lock + time), observe again when garbage enters the
/// board between them and play no earlier than then. Checked frame by frame against a reference on duels and on
/// Quick Play (continuous garbage entry, where lines rise while a piece waits), for every seat, and `run` gives
/// the same locks.
#[test]
fn human_seats_pace_by_the_rule_and_observe_again_on_garbage() {
    let mut interrupts = 0;
    for (name, seats, seed, frames) in [
        ("tetra-league-s2", 2, 1, 3_000),
        ("quick-play", 4, 3, 3_600),
        ("quick-play", 4, 8, 3_600),
        ("quick-play", 6, 5, 3_600),
    ] {
        let rules = Arc::new(preset(name).unwrap());
        assert!(rules.allow_hard_drop);
        let p = Profile {
            nodes: 600,
            ..level("train-s")
        };
        let fpp = frames_per_piece(p.pps);
        let bot = |s: usize| Bot::new(Arc::clone(&rules), Weights::default(), p, bot_seed(seed, s));
        let mut m = Match::new(Arc::clone(&rules), seats, seed);
        let mut ds: Vec<Driver> = (0..seats).map(|s| Driver::new(bot(s), s, p.pps)).collect();
        let mut shadow: Vec<Shadow> = (0..seats)
            .map(|s| Shadow {
                bot: bot(s),
                last: None,
                plan: None,
                retry: 0,
                well: WellMemory::default(),
            })
            .collect();
        let mut locks = Vec::new();
        while !m.finished() && m.frame() < frames {
            let f = m.frame();
            // observe: every seat before any of them moves
            for (s, sh) in shadow.iter_mut().enumerate() {
                let g = m.game(s);
                if !m.alive(s) || g.current().is_none() {
                    continue;
                }
                let rows = tb_bot::garbage_rows(g);
                let fresh = match &sh.plan {
                    None => f >= sh.last.map_or(0, |l| l + human_floor(fpp)).max(sh.retry),
                    Some((_, r, _)) => *r != rows,
                };
                if fresh {
                    interrupts += sh.plan.is_some() as u32;
                    let mut o = Observation::from_match(&m, s);
                    o.well_left = sh.well.left(o.pieces);
                    if let Some(sug) = sh.bot.suggest(&o, &mut || false) {
                        sh.well.note(o.pieces, &sug);
                        let at = f.max(sh.last.unwrap_or(0) + sug.time.unwrap());
                        sh.plan = Some((sug, rows, at));
                    }
                }
            }
            let played = act_due(&mut m, &mut ds);
            for (s, sh) in shadow.iter_mut().enumerate() {
                let lock = played.iter().find(|(i, _, _)| *i == s);
                match sh.plan.take() {
                    Some((want, _, at)) if at == f => match lock {
                        Some((_, got, _)) => {
                            assert_eq!(got, &want, "{name} seed {seed} seat {s} frame {f}");
                            sh.last = Some(f);
                            locks.push((s, f, got.placement));
                        }
                        // the match refused the lock: observe again at the next frame
                        None => sh.retry = f + 1,
                    },
                    plan => {
                        assert!(
                            lock.is_none(),
                            "{name} seed {seed} seat {s}: a lock at frame {f}, planned {:?}",
                            plan.map(|p| p.2)
                        );
                        sh.plan = plan;
                    }
                }
            }
            m.advance_to(f + 1);
        }
        assert!(locks.len() > 40, "{name}: {} locks", locks.len());
        // `run` plays the same locks
        let mut m = Match::new(Arc::clone(&rules), seats, seed);
        let mut ds: Vec<Driver> = (0..seats).map(|s| Driver::new(bot(s), s, p.pps)).collect();
        let mut again = Vec::new();
        run(&mut m, &mut ds, frames - 1, &mut |s, stamp, sug, _| {
            again.push((s, stamp, sug.placement))
        });
        assert_eq!(again, locks, "{name} seed {seed}");
    }
    println!("{interrupts} observations voided by garbage");
    assert!(
        interrupts > 0,
        "no garbage entered a board while a move waited"
    );
}

/// A human seat's kept move is for the position it observed: when someone else plays the seat's pieces meanwhile (the
/// arena's realtime workers through `match_tick` while turbo is off, then turbo again), the driver observes the new
/// position instead of replaying the old move (or its hold).
#[test]
fn a_kept_move_is_dropped_when_others_play_the_seat() {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let p = level("train-b");
    for seed in 1..=12 {
        let bot = |k| {
            Bot::new(
                Arc::clone(&rules),
                Weights::default(),
                p,
                bot_seed(seed, 0) ^ k,
            )
        };
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let mut d = Driver::new(bot(0), 0, p.pps);
        // play until the driver keeps a move that waits for its frame
        loop {
            let f = d.due(&m).unwrap();
            m.advance_to(f);
            match d.think(&m) {
                Some(s) => {
                    d.play(&mut m, &s);
                }
                None => break,
            }
        }
        assert!(d.due(&m).unwrap() > m.frame(), "seed {seed}");
        // another bot plays the seat's next two pieces
        let mut other = bot(1);
        for _ in 0..2 {
            while m.game(0).current().is_none() {
                m.advance_to(m.frame() + 1);
            }
            let s = other
                .suggest(&Observation::from_match(&m, 0), &mut || false)
                .unwrap();
            if s.hold {
                m.hold(0);
            }
            m.lock(0, s.placement, true)
                .expect("a suggested placement is legal");
            m.advance_to(m.frame() + 1);
        }
        m.advance_to(m.frame() + 200);
        assert!(m.game(0).outcome().is_none(), "seed {seed}");
        let f = d.due(&m).unwrap();
        m.advance_to(f);
        let fresh = bot(0).suggest(&Observation::from_match(&m, 0), &mut || false);
        let s = match d.think(&m) {
            Some(s) => s,
            // the new move waits for its own frame
            None => {
                let f = d.due(&m).unwrap();
                assert!(f > m.frame(), "seed {seed}");
                m.advance_to(f);
                d.think(&m).expect("the kept move at its frame")
            }
        };
        assert_eq!(Some(s), fresh, "seed {seed}: the move for the old position");
    }
}

/// TBP's `suggestion` carries `time` and `key_times` (whole milliseconds, the frames recovered as
/// round(ms × 0.06); one per entry of `move_info.inputs`, the last one `time`) only with the human layer.
#[test]
fn tbp_reports_the_time_with_the_human_layer_only() {
    for f in 0..100_000u32 {
        assert_eq!((tb_bot::tbp::time_ms(f) as f64 * 0.06).round() as u32, f);
    }
    let suggest = |profile: &str| {
        let mut s = Session::new(Config {
            rules: RuleConfig::default(),
            profiles: Profiles::builtin(),
            profile: level("hard"),
            weights: WeightSets::default(),
            seed: 7,
        });
        let r = s.handle(
            &json!({"type": "rules", "profile": profile}).to_string(),
            &mut || false,
        );
        assert!(r[0].contains("ready"), "{r:?}");
        let board = vec![json!(vec![Value::Null; 10]); 40];
        let start = json!({"type": "start", "hold": null, "queue": ["T", "I", "O", "L", "J", "S"], "combo": 0,
            "back_to_back": false, "board": board});
        assert!(s.handle(&start.to_string(), &mut || false).is_empty());
        let r = s.handle(r#"{"type":"suggest"}"#, &mut || false);
        serde_json::from_str::<Value>(&r[0]).unwrap()
    };
    for name in TRAINING {
        let v = suggest(name);
        let ms = v["time"].as_u64().unwrap_or_else(|| panic!("{name}: {v}"));
        let frames = (ms as f64 * 0.06).round() as u32;
        assert!(
            frames >= human_floor(frames_per_piece(level(name).pps)),
            "{name}: {ms} ms"
        );
        assert!(v["wasted"].is_u64());
        let at: Vec<u64> = serde_json::from_value(v["key_times"].clone()).unwrap();
        assert_eq!(
            at.len(),
            v["move_info"]["inputs"].as_array().unwrap().len(),
            "{name}: {v}"
        );
        assert_eq!(*at.last().unwrap(), ms, "{name}: {v}");
        let f: Vec<u32> = at
            .iter()
            .map(|&ms| (ms as f64 * 0.06).round() as u32)
            .collect();
        assert!(
            f.windows(2).all(|w| w[1] >= w[0] + KEY_FRAMES),
            "{name}: {v}"
        );
    }
    for name in ["easy", "expert"] {
        let v = suggest(name);
        assert!(
            v.get("time").is_none() && v.get("key_times").is_none(),
            "{v}"
        );
        assert!(v["move_info"].get("missed").is_none(), "{v}");
    }
}
