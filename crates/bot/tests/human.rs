//! The human layer of the difficulty profiles (`Profile::human`, NOTES.md §3.6): levels without it play exactly as
//! they did before it existed (a recorded golden file), and the training levels' timing and mistakes.
mod common;

use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{json, Value};
use tb_bot::bot::{drift_noise, misdrop_chance, piece_frames, KEY_FRAMES, MEAN_DIFFICULTY};
use tb_bot::tbp::{Config, Session};
use tb_bot::{
    act_due, bot_seed, difficulty, frames_per_piece, human_floor, run, Bot, Decision, Driver,
    Human, Observation, Profile, Profiles, WeightSets, Weights,
};
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_engine::{Piece, PieceState, RuleConfig};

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

/// D1: without `human` every level plays exactly as before the human layer existed (same moves, lock frames, wasted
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

const TRAINING: [&str; 3] = ["train-easy", "train-medium", "train-hard"];

#[test]
fn human_fields_are_range_checked() {
    let base = level("train-medium");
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
    ] {
        assert_eq!(with(bad).validate(), Err(vec![msg.to_string()]));
    }
    let all = Human {
        spread: 2.0,
        hesitation: 3.0,
        pressure: 4.0,
        drift: 1.0,
    };
    assert_eq!(with(all).validate().unwrap_err().len(), 4);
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
    assert_eq!(
        v["human"],
        json!({"spread": h.spread, "hesitation": h.hesitation, "pressure": h.pressure, "drift": h.drift})
    );
    assert_eq!(serde_json::from_value::<Profile>(v.clone()).unwrap(), base);
    v["human"]["shyness"] = json!(1);
    assert!(serde_json::from_value::<Profile>(v.clone()).is_err());
    v["human"] = json!({"spread": 0.3});
    assert!(serde_json::from_value::<Profile>(v).is_err());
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
        chosen: scores.0,
        alternative: scores.1,
        median: scores.2,
    }
}

/// D2 on hand-made decisions: each term alone, the extremes, and independence from the scale of the scores.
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
        ((10.0, Some(10.0), 0.0), 0.25),
        ((4.0, Some(10.0), 0.0), 0.25), // the noise picked a worse move: torn
        ((3.0, Some(3.0), 3.0), 0.25),  // every move scores the same
        ((10.0, None, 10.0), 0.0),      // no alternative
        ((f32::NEG_INFINITY, Some(1.0), 0.0), 0.25),
        ((1.0, Some(f32::NEG_INFINITY), 0.0), 0.0),
    ] {
        assert_eq!(
            close(&decision(2, false, false, false, scores)),
            want,
            "{scores:?}"
        );
    }
    // the hardest decision
    assert_eq!(
        close(&decision(7, true, true, true, (2.0, Some(2.5), -1.0))),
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
                chosen: d.chosen * k,
                alternative: d.alternative.map(|a| a * k),
                median: d.median * k,
                ..d
            };
            assert!((difficulty(&scaled) - base).abs() < 1e-5, "{d:?} × {k}");
        }
    }
}

/// `piece_frames`: the floor and the keys' need, hesitation in piece times, danger and drift.
#[test]
fn piece_time_follows_difficulty_danger_and_drift() {
    let h = Human {
        spread: 0.3,
        hesitation: 0.8,
        pressure: 1.0,
        drift: 0.2,
    };
    let fpp = 43;
    let t = |d: f32, danger: f32, drift: f32, z: f32, keys: usize, wasted: u8| {
        piece_frames(&h, fpp, d, danger, drift, &mut || z, keys, wasted)
    };
    // the hardest decision takes `hesitation` piece times more than the easiest (z = σ / 2: no jitter)
    let z0 = h.spread / 2.0;
    let (easy, hard) = (t(0.0, 0.0, 0.0, z0, 2, 0), t(1.0, 0.0, 0.0, z0, 2, 0));
    assert!(
        (hard as f64 - easy as f64 - 0.8 * 43.0).abs() <= 1.0,
        "{easy} {hard}"
    );
    // an average decision on a calm board at the mean speed takes one piece time
    assert!((t(MEAN_DIFFICULTY as f32, 0.0, 0.0, z0, 2, 0) as i32 - 43).abs() <= 1);
    // danger and drift scale it
    let calm = t(0.5, 0.0, 0.0, z0, 2, 0);
    assert!((t(0.5, 1.0, 0.0, z0, 2, 0) as f64 - 2.0 * calm as f64).abs() <= 1.0);
    assert!((t(0.5, 0.0, 1.0, z0, 2, 0) as f64 - 1.2 * calm as f64).abs() <= 1.0);
    assert!((t(0.5, 0.0, -1.0, z0, 2, 0) as f64 - 0.8 * calm as f64).abs() <= 1.0);
    // wasted keys add their time; never below the floor or the keys' need
    assert_eq!(t(0.5, 0.0, 0.0, z0, 4, 2), calm + 2 * KEY_FRAMES);
    assert_eq!(t(0.0, 0.0, 0.0, -9.0, 2, 0), human_floor(fpp));
    assert_eq!(human_floor(43), 18);
    assert_eq!(t(0.0, 0.0, 0.0, -9.0, 9, 0), 9 * KEY_FRAMES);
    assert!(t(0.5, 0.0, 0.0, 2.0, 2, 0) > calm);
    // a time below the floor is drawn again (no pile-up at the floor); only a run of such draws clamps
    let mut draws = [-9.0, -9.0, z0].into_iter();
    let again = piece_frames(&h, fpp, 0.5, 0.0, 0.0, &mut || draws.next().unwrap(), 2, 0);
    assert_eq!(again, calm);
}

/// D4's chance: the level's misdrop scaled by difficulty and danger, averaging it at the mean difficulty on a calm
/// board, never above 0.5.
#[test]
fn misdrop_chance_follows_difficulty_and_danger() {
    let h = level("train-medium").human.unwrap();
    let p = |m: f32, d: f32, danger: f32| misdrop_chance(m, &h, d, danger);
    assert!((p(0.025, MEAN_DIFFICULTY as f32, 0.0) - 0.025).abs() < 1e-6);
    assert!(p(0.025, 0.0, 0.0) < p(0.025, 0.5, 0.0) && p(0.025, 0.5, 0.0) < p(0.025, 1.0, 0.0));
    assert!(p(0.025, 0.5, 1.0) > p(0.025, 0.5, 0.0));
    assert_eq!(p(0.0, 1.0, 1.0), 0.0);
    let wild = Human { pressure: 3.0, ..h };
    assert_eq!(misdrop_chance(1.0, &wild, 1.0, 1.0), 0.5);
    assert_eq!(misdrop_chance(0.3, &wild, 1.0, 1.0), 0.5);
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

/// Paced solo runs (`RuleConfig::default()`, no garbage, 3 600 frames, seeds 1–8): each piece's time and the lock
/// frames.
fn paced(profile: Profile) -> (Vec<(u32, usize)>, f64) {
    let rules = Arc::new(RuleConfig::default());
    let (mut times, mut locks, mut seconds) = (Vec::new(), 0, 0.0);
    for seed in 1..=8 {
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let bot = Bot::new(
            Arc::clone(&rules),
            Weights::default(),
            profile,
            bot_seed(seed, 0),
        );
        let mut d = [Driver::new(bot, 0, profile.pps)];
        run(&mut m, &mut d, 3_599, &mut |_, _, s, _| {
            times.push((s.time.expect("a human level's time"), s.keys()));
            locks += 1;
        });
        let f = if m.game(0).outcome().is_some() {
            m.frame().min(3_600)
        } else {
            3_600
        };
        seconds += f as f64 / 60.0;
    }
    (times, locks as f64 / seconds)
}

/// D3: a training level averages its `pps` on a calm board (within 10 %), its piece times are right-skewed (a long
/// tail of slow pieces), vary, and never go below the floor or the keys' need.
#[test]
fn training_levels_average_their_pps_with_uneven_pieces() {
    for name in TRAINING {
        let p = level(name);
        let fpp = frames_per_piece(p.pps);
        let (times, sustained) = paced(p);
        let mut t: Vec<f64> = times.iter().map(|&(t, _)| t as f64).collect();
        for &(time, keys) in &times {
            assert!(
                time >= human_floor(fpp) && time >= keys as u32 * KEY_FRAMES,
                "{name}: {time} for {keys} keys"
            );
        }
        // no pile-up at the floor: it is not much more frequent than the times just above it
        let count = |f: u32| times.iter().filter(|&&(t, _)| t == f).count() as f64;
        let floor = human_floor(fpp);
        let above = (1..=4).map(|k| count(floor + k)).sum::<f64>() / 4.0;
        assert!(
            count(floor) <= 1.5 * above + 2.0,
            "{name}: {} pieces at the floor, {above} at each time above",
            count(floor)
        );
        t.sort_by(f64::total_cmp);
        let n = t.len();
        let mean = t.iter().sum::<f64>() / n as f64;
        let sd = (t.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
        let (p10, median, p90) = (t[n / 10], t[n / 2], t[n * 9 / 10]);
        println!(
            "{name}: {sustained:.3} PPS sustained (pps {}), {n} pieces, time mean {mean:.1} median {median} p10 {p10} \
             p90 {p90} sd {sd:.1} frames (fpp {fpp})",
            p.pps
        );
        assert!(
            (sustained / p.pps as f64 - 1.0).abs() <= 0.1,
            "{name}: {sustained:.3} PPS"
        );
        assert!(
            mean > median && p90 - median > median - p10,
            "{name}: not right-skewed"
        );
        assert!(
            (0.2..=0.8).contains(&(sd / mean)),
            "{name}: sd {sd:.1} of {mean:.1}"
        );
    }
}

/// D4: over many positions a training level misdrops about its `misdrop` (0.7 to 1.35 of it: its moves' mean
/// difficulty is not exactly `MEAN_DIFFICULTY`, and a placement may have no neighbour), with the hand-set weights
/// and with the set the arena plays (`weights.json`), each misdrop a neighbouring legal placement of the move it meant
/// (the same level with misdrop 0).
#[test]
fn training_levels_misdrop_about_their_rate_to_neighbours() {
    let rules = Arc::new(RuleConfig::default());
    let shipped: WeightSets = serde_json::from_str(include_str!("../../../weights.json")).unwrap();
    for (set, w, seeds) in [
        ("hand-set", Weights::default(), 1..17),
        ("weights.json", shipped.for_rules(&rules), 17..29),
    ] {
        for name in ["train-easy", "train-medium"] {
            let p = level(name);
            let exact = Profile { misdrop: 0.0, ..p };
            let obs = positions(p, w, seeds.clone(), 3_600);
            let mut slips = 0;
            for (k, o) in obs.iter().enumerate() {
                let a = Bot::new(Arc::clone(&rules), w, exact, k as u64)
                    .suggest(o, &mut || false)
                    .unwrap();
                let b = Bot::new(Arc::clone(&rules), w, p, k as u64)
                    .suggest(o, &mut || false)
                    .unwrap();
                assert_eq!(a.hold, b.hold);
                if a.placement == b.placement {
                    continue;
                }
                slips += 1;
                let (sa, sb) = (a.placement.state, b.placement.state);
                let left = |s: PieceState| {
                    s.x as i32
                        + cells(rules.kickset, s.piece, s.rot)
                            .iter()
                            .map(|c| c.0 as i32)
                            .min()
                            .unwrap()
                };
                let dr = (sa.rot as i32 - sb.rot as i32).rem_euclid(4);
                assert_eq!(
                    (left(sa) - left(sb)).abs() + dr.min(4 - dr),
                    1,
                    "{name}: {sa:?} → {sb:?}"
                );
                let start = if b.hold {
                    spawn_state(&rules, o.hold.unwrap_or(o.queue[0]))
                } else {
                    o.current
                };
                let mut moves = Vec::new();
                generate(
                    &o.board,
                    &rules,
                    start,
                    GenOpts {
                        twenty_g: false,
                        no_soft_drop: !p.spins,
                    },
                    &mut moves,
                );
                assert!(moves.contains(&b.placement), "{name}: an illegal misdrop");
            }
            let rate = slips as f64 / obs.len() as f64;
            println!(
                "{name} ({set}): misdrop rate {rate:.4} over {} positions (misdrop {})",
                obs.len(),
                p.misdrop
            );
            assert!(
                (0.7 * p.misdrop as f64..=1.35 * p.misdrop as f64).contains(&rate),
                "{name} ({set}): {rate:.4}"
            );
        }
    }
}

/// D5: a human level's suggestion, its time included, is a function of (seed, observation): the same in any order of
/// calls and from a fresh bot; another seed times the pieces differently.
#[test]
fn human_suggestions_depend_on_seed_and_observation_only() {
    let rules = Arc::new(RuleConfig::default());
    let p = level("train-medium");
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
    }
    assert!(forward.iter().all(|s| s.as_ref().unwrap().time.is_some()));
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
    // without the human layer: no time
    let plain = Profile { human: None, ..p };
    let s =
        Bot::new(Arc::clone(&rules), Weights::default(), plain, 5).suggest(&obs[0], &mut || false);
    assert_eq!(s.unwrap().time, None);
}

/// One seat of the D6 reference: the pacing rule written from its statement, played beside the `Driver`.
struct Shadow {
    bot: Bot,
    /// Match frame of the last lock.
    last: Option<u32>,
    /// The observed move, the garbage rows then, and its frame.
    plan: Option<(tb_bot::Suggestion, u32, u32)>,
    retry: u32,
}

/// D6: the `Driver` (as `run` and the bench step it) paces a human level exactly as the rule says: observe at f0 =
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
            ..level("train-hard")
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
                    let o = Observation::from_match(&m, s);
                    if let Some(sug) = sh.bot.suggest(&o, &mut || false) {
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
    let p = level("train-medium");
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

/// D7: TBP's `suggestion` carries `time` (whole milliseconds, the frames recovered as round(ms × 0.06)) only with
/// the human layer.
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
    }
    for name in ["easy", "expert"] {
        assert!(suggest(name).get("time").is_none());
    }
}
