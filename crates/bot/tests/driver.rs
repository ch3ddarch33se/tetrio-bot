//! `driver`: bots playing whole `versus::Match`es, and targeting as a match strategy.
use std::sync::Arc;

use tb_bot::{
    apply_strategy, frames_after_lock, frames_per_piece, run, Bot, Driver, Observation, Profile,
    Profiles, Weights,
};
use tb_engine::config::{Ramp, RuleConfig, ZenithMod};
use tb_engine::presets::preset;
use tb_engine::versus::{Match, Strategy, STRATEGY_COOLDOWN};
use tb_engine::zenith::with_mods;
use tb_engine::Piece;

fn profile(nodes: u32, pps: f32) -> Profile {
    Profile {
        nodes,
        think_ms: 0,
        pps,
        ..*Profiles::builtin().get("max").unwrap()
    }
}

fn drivers(rules: &Arc<RuleConfig>, seats: usize, nodes: u32, pps: f32) -> Vec<Driver> {
    (0..seats)
        .map(|s| {
            let bot = Bot::new(
                Arc::clone(rules),
                Weights::default(),
                profile(nodes, pps),
                s as u64,
            );
            Driver::new(bot, s, pps)
        })
        .collect()
}

/// (rank, pieces, locks seen by `run`'s callback) per seat, and the match's final frame.
fn play(rules: &Arc<RuleConfig>, seats: usize, seed: u32) -> (Vec<(Option<u8>, u32, u32)>, u32) {
    let mut m = Match::new(Arc::clone(rules), seats, seed);
    let mut ds = drivers(rules, seats, 200, 4.0);
    let mut locks = vec![0; seats];
    run(&mut m, &mut ds, 200_000, &mut |seat, _, _, _| {
        locks[seat] += 1
    });
    let mut out = Vec::new();
    for (p, l) in locks.iter().enumerate() {
        out.push((m.rank(p), m.game(p).pieces(), *l));
    }
    assert!(m.finished(), "{seats} seats: the match did not finish");
    (out, m.frame())
}

#[test]
fn matches_run_to_completion_deterministically() {
    for (name, seats) in [("tetra-league-s2", 2), ("royale", 6)] {
        let rules = Arc::new(preset(name).unwrap());
        for seed in [1, 2] {
            let a = play(&rules, seats, seed);
            let b = play(&rules, seats, seed);
            assert_eq!(a, b, "{name} seed {seed}");
            let mut ranks: Vec<u8> = a.0.iter().map(|r| r.0.unwrap()).collect();
            ranks.sort_unstable();
            assert_eq!(ranks, (1..=seats as u8).collect::<Vec<_>>(), "{name}");
        }
    }
}

#[test]
fn strategy_follows_the_situation_and_the_cooldown() {
    // Manual targeting allowed: the bot names a seat.
    let rules = Arc::new(preset("royale").unwrap());
    assert!(rules.manual_targeting);
    let mut m = Match::new(Arc::clone(&rules), 4, 3);
    m.advance_to(1);
    let mut bot = Bot::new(Arc::clone(&rules), Weights::default(), profile(500, 3.0), 1);
    let obs = Observation::from_match(&m, 0);
    assert_eq!(obs.opponents.len(), 3);
    assert_eq!(
        obs.opponents.iter().map(|o| o.seat).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let s = bot.suggest(&obs, &mut || false).unwrap();
    let Some(Strategy::Manual(t)) = s.strategy else {
        panic!("{:?}", s.strategy);
    };
    assert!((1..4).contains(&t));
    assert!(apply_strategy(&mut m, 0, Strategy::Manual(t)));
    assert_eq!(m.targets(0), [t]);
    assert!(!apply_strategy(&mut m, 0, Strategy::Manual(t)), "unchanged");
    assert!(!apply_strategy(&mut m, 0, Strategy::Even), "cooldown");
    m.advance_to(1 + STRATEGY_COOLDOWN);
    assert!(apply_strategy(&mut m, 0, Strategy::Even));

    // Without manual targeting: Even, or Payback when two players target us.
    let mut r = preset("royale").unwrap();
    r.manual_targeting = false;
    let rules = Arc::new(r);
    let m = Match::new(Arc::clone(&rules), 4, 3);
    let mut bot = Bot::new(Arc::clone(&rules), Weights::default(), profile(500, 3.0), 1);
    let mut obs = Observation::from_match(&m, 0);
    for o in &mut obs.opponents {
        o.targets_me = false;
    }
    assert_eq!(
        bot.suggest(&obs, &mut || false).unwrap().strategy,
        Some(Strategy::Even)
    );
    obs.opponents[0].targets_me = true;
    obs.opponents[2].targets_me = true;
    assert_eq!(
        bot.suggest(&obs, &mut || false).unwrap().strategy,
        Some(Strategy::Payback)
    );
    // One opponent left: nothing to choose.
    obs.opponents[1].alive = false;
    obs.opponents[2].alive = false;
    assert_eq!(bot.suggest(&obs, &mut || false).unwrap().strategy, None);
    // Quick Play has no strategies.
    let qp = Arc::new(preset("quick-play").unwrap());
    let mut m = Match::new(Arc::clone(&qp), 4, 3);
    m.advance_to(1);
    let mut bot = Bot::new(Arc::clone(&qp), Weights::default(), profile(500, 3.0), 1);
    let obs = Observation::from_match(&m, 0);
    assert!(obs.zenith.is_some());
    assert_eq!(bot.suggest(&obs, &mut || false).unwrap().strategy, None);
}

/// Levels without spins search without soft drop, other levels misdrop; their placements must still lock in the
/// match, also across the onset of 20G (Quick Play Gravity reversed: gravity 20 held off by the gravity grace until
/// frame 241) and without hard drop (`classic`: the match refuses a hard drop, the driver soft-drops). The six
/// matches of a level that reach 20G must play at least 60 locks past its onset together (a weak level, which plays
/// no spin placement there, may top out soon after it), the others at least 40 locks each.
#[test]
fn suggested_placements_lock_in_the_match() {
    let mut twenty_g = preset("royale").unwrap();
    twenty_g.gravity = Ramp::new(0.02, 1.2, 0); // 20G from frame 1000
    twenty_g.name = "20G".to_string();
    let gravity_reversed = with_mods(preset("quick-play").unwrap(), &[ZenithMod::GravityReversed]);
    let rules = ["royale", "enforced-delays", "classic"].map(|n| preset(n).unwrap());
    assert!(!rules[2].allow_hard_drop);
    let onset = |rules: &RuleConfig| match rules.mode {
        tb_engine::config::Mode::QuickPlay => 241,
        _ => 1000,
    };
    let reaches_20g = |rules: &RuleConfig| {
        rules.name == "20G" || rules.mods.contains(&ZenithMod::GravityReversed)
    };
    for rules in rules.into_iter().chain([twenty_g, gravity_reversed]) {
        let rules = Arc::new(rules);
        let onset = onset(&rules);
        for level in ["beginner", "hard"] {
            let level = Profile {
                nodes: 300,
                pps: 3.0,
                ..*Profiles::builtin().get(level).unwrap()
            };
            let mut late_total = 0;
            for seed in 1..=6 {
                let mut m = Match::new(Arc::clone(&rules), 2, seed);
                let mut ds: Vec<Driver> = (0..2)
                    .map(|s| {
                        let bot =
                            Bot::new(Arc::clone(&rules), Weights::default(), level, seed as u64);
                        Driver::new(bot, s, 3.0)
                    })
                    .collect();
                let (mut late, mut locks) = (0, 0);
                run(&mut m, &mut ds, 6000, &mut |_, stamp, _, _| {
                    late += (stamp > onset) as u32;
                    locks += 1;
                });
                late_total += late;
                if rules.allow_hard_drop && !reaches_20g(&rules) {
                    assert!(locks >= 40, "{} seed {seed}: {locks} locks", rules.name);
                } else if !rules.allow_hard_drop {
                    // without hold and with one preview piece, a short duel: the match ends with a top-out
                    assert!(
                        m.finished() && m.frame() < 6000,
                        "{} seed {seed}",
                        rules.name
                    );
                }
            }
            if reaches_20g(&rules) {
                assert!(
                    late_total >= 60,
                    "{} spins {}: {late_total} locks past the 20G onset in 6 matches",
                    rules.name,
                    level.spins
                );
            }
        }
    }
}

#[test]
#[should_panic(expected = "node budget")]
fn time_bound_profiles_are_refused() {
    let rules = Arc::new(preset("custom").unwrap());
    let max = *Profiles::builtin().get("max").unwrap();
    assert_eq!(max.nodes, 0);
    Driver::new(Bot::new(rules, Weights::default(), max, 1), 0, 3.0);
}

/// Quick Play's zenith bag deals the I5 once the cancelling sickness reaches 40 (here by idling: the stale clock adds
/// 5 every 1800 frames); the drivers play it like any piece (`Match::lock` gets the match's own placement of its
/// five cells).
#[test]
fn the_i5_is_played_in_quick_play() {
    let rules = Arc::new(preset("quick-play").unwrap());
    let mut m = Match::new(Arc::clone(&rules), 2, 5);
    m.advance_to(14_400);
    let mut ds = drivers(&rules, 2, 300, 3.0);
    let mut i5 = [0; 2];
    run(&mut m, &mut ds, 14_400 + 40 * 20, &mut |seat, _, _, r| {
        i5[seat] += (r.piece == Piece::I5) as u32;
    });
    assert_eq!(i5, [1, 1]);
}

/// A level never plays faster than its PPS: one lock every ⌈60 / pps⌉ frames (expert 3.5 PPS: 18 frames = 3.33 PPS,
/// not 17 = 3.53), and exact divisors are not rounded up by float error.
#[test]
fn no_level_plays_faster_than_its_pps() {
    let levels = Profiles::builtin();
    for name in tb_bot::profile::LEVELS {
        let p = levels.get(name).unwrap();
        let fpp = frames_per_piece(p.pps);
        assert!(
            60.0 / fpp as f32 <= p.pps,
            "{name}: {fpp} frames per piece at {} PPS",
            p.pps
        );
        assert!(
            60.0 / (fpp - 1).max(1) as f32 > p.pps || fpp == 1,
            "{name}: {fpp} frames is slower than needed"
        );
    }
    for (pps, fpp) in [
        (3.5, 18),
        (2.4, 25),
        (6.0, 10),
        (1.6, 38),
        (0.6, 100),
        (1.0, 60),
        (60.0, 1),
        (100.0, 1),
    ] {
        assert_eq!(frames_per_piece(pps), fpp, "{pps} PPS");
    }
}

/// The pacing rule: every key of a move takes an equal share of the piece's frames and the keys a finesse error
/// wasted add theirs, charged before the next piece; nothing at an unlimited pace.
#[test]
fn frames_after_lock_charges_the_wasted_keys() {
    assert_eq!(frames_after_lock(20, 3, 0), 20);
    assert_eq!(frames_after_lock(20, 4, 2), 40);
    // ⌈20 × 2 / 3⌉ = 14
    assert_eq!(frames_after_lock(20, 5, 2), 34);
    assert_eq!(frames_after_lock(60, 9, 2), 78);
    assert_eq!(frames_after_lock(0, 4, 2), 0);
}

/// Wasted keys cost time: the same node-bound level locks fewer pieces in 1 800 frames with finesse_error 1 than
/// with 0, and in both runs every lock comes exactly when the rule puts it after the previous move (its keys and
/// wasted keys), so the runs lock exactly as many pieces as the rule predicts.
#[test]
fn finesse_errors_cost_time() {
    const FRAMES: u32 = 1_800;
    let rules = Arc::new(preset("custom").unwrap());
    let fpp = frames_per_piece(3.0);
    let solo = |finesse_error: f32| {
        let p = Profile {
            finesse_error,
            misdrop: 0.0,
            ..profile(300, 3.0)
        };
        let mut m = Match::new(Arc::clone(&rules), 1, 7);
        let bot = Bot::new(Arc::clone(&rules), Weights::default(), p, 7);
        let mut d = [Driver::new(bot, 0, p.pps)];
        let mut locks = Vec::new();
        run(&mut m, &mut d, FRAMES - 1, &mut |_, stamp, s, _| {
            locks.push((stamp, s.keys(), s.wasted))
        });
        assert_eq!(m.game(0).outcome(), None, "finesse_error {finesse_error}");
        locks
    };
    let (clean, sloppy) = (solo(0.0), solo(1.0));
    assert!(clean.iter().all(|l| l.2 == 0));
    let errors = sloppy.iter().filter(|l| l.2 > 0).count();
    assert!(errors > sloppy.len() / 2, "{errors} of {}", sloppy.len());
    assert!(
        sloppy.len() < clean.len(),
        "{} locks with errors, {} without",
        sloppy.len(),
        clean.len()
    );
    for locks in [&clean, &sloppy] {
        let mut at = 0;
        let mut predicted = Vec::new();
        for &(_, keys, wasted) in locks.iter() {
            predicted.push(at);
            at += frames_after_lock(fpp, keys, wasted);
        }
        assert!(at >= FRAMES, "the rule allows one more lock at frame {at}");
        let stamps: Vec<u32> = locks.iter().map(|l| l.0).collect();
        assert_eq!(stamps, predicted);
    }
    eprintln!(
        "{FRAMES} frames at 3 PPS: {} locks without finesse errors, {} with ({errors} errors)",
        clean.len(),
        sloppy.len()
    );
}

/// Quick Play on boards narrower than the I5 (4 columns): the max level's kill logic weighs every opponent's spawn
/// (`Sim::need` via `kill::check`), including spawns that reach past a wall, through whole four-seat matches.
#[test]
fn quick_play_runs_on_boards_narrower_than_a_spawn() {
    for (h, seed) in [(8, 1), (20, 2), (13, 3)] {
        let mut rules = preset("quick-play").unwrap();
        rules.board_width = 4;
        rules.board_height = h;
        rules.validate().unwrap();
        let rules = Arc::new(rules);
        let mut m = Match::new(Arc::clone(&rules), 4, seed);
        let mut ds = drivers(&rules, 4, 300, 3.0);
        let mut locks = 0;
        run(&mut m, &mut ds, 12_000, &mut |_, _, _, _| locks += 1);
        assert!(locks > 100, "4x{h}: {locks} locks");
    }
}
