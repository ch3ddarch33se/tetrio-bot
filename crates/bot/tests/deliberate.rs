//! The human layer's deliberate mistakes (`Profile::human`, NOTES.md §3.6): the bot knows its best root move and
//! decides to let a chance, a finishing blow or a good placement go; every deviation from the search's best move is
//! reported in `SearchInfo::missed`, never one in danger, at the configured rates, the same for any scale of the
//! weights, and as a function of (seed, observation).

use std::sync::Arc;

use tb_bot::bot::{chance_missed, finish_missed, mistake_due, CHANCE_RUN, FINISH_RUN};
use tb_bot::{
    act_due, bot_seed, frames_per_piece, is_chance, run, Bot, Driver, Evaluator, Human, Missed,
    Observation, OpponentView, Outcome, Pending, Profile, Profiles, Sim, State, Suggestion,
    WeightSets, Weights,
};
use tb_engine::movement::collides;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_engine::{Board, Piece, PieceState, RuleConfig, Spin};

fn level(name: &str) -> Profile {
    *Profiles::builtin().get(name).unwrap()
}

fn shipped(rules: &RuleConfig) -> Weights {
    let sets: WeightSets = serde_json::from_str(include_str!("../../../weights.json")).unwrap();
    sets.for_rules(rules)
}

/// `p` with the deliberate layer set to (miss, mistake every, mistake size) and no skimming (`skimming` sets it).
fn with(p: Profile, miss: f32, every: u32, size: f32) -> Profile {
    Profile {
        human: Some(Human {
            miss,
            mistake_every: every,
            mistake_size: size,
            skim: 0.0,
            ..p.human.unwrap()
        }),
        ..p
    }
}

/// `p` with `skim`.
fn skimming(p: Profile, skim: f32) -> Profile {
    Profile {
        human: Some(Human {
            skim,
            ..p.human.unwrap()
        }),
        ..p
    }
}

/// A lock that may be skimmed: exactly one line without a spin, no all clear, no attack.
fn plain_single(o: &Outcome) -> bool {
    o.lines == 1 && !is_chance(o) && o.raw.total() == 0
}

/// Holes and overhangs of a board (as the layer counts covered cells).
fn covered(rules: &RuleConfig, st: &State) -> u16 {
    let f = Evaluator::new(rules).features(st);
    f.holes as u16 + f.overhangs as u16
}

/// Observations of `tetra-league-s2` duels between two bots of `profile` (shipped weights), seeds `seeds`, up to
/// `frames` frames: every observation a seat makes (its own position at a frame at which it is due).
fn duel_positions(
    profile: Profile,
    seeds: std::ops::Range<u32>,
    frames: u32,
) -> (Arc<RuleConfig>, Vec<Observation>) {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let w = shipped(&rules);
    let mut out = Vec::new();
    for seed in seeds {
        let mut m = Match::new(Arc::clone(&rules), 2, seed);
        let mut ds: Vec<Driver> = (0..2)
            .map(|s| {
                Driver::new(
                    Bot::new(Arc::clone(&rules), w, profile, bot_seed(seed, s)),
                    s,
                    profile.pps,
                )
            })
            .collect();
        while !m.finished() && m.frame() < frames {
            let f = m.frame();
            for (s, d) in ds.iter().enumerate() {
                if d.due(&m) == Some(f) && m.game(s).current().is_some() {
                    out.push(Observation::from_match(&m, s));
                }
            }
            act_due(&mut m, &mut ds);
            m.advance_to(f + 1);
        }
    }
    (rules, out)
}

/// The cells of a placement, sorted.
fn cells_of(rules: &RuleConfig, s: PieceState) -> Vec<(i32, i32)> {
    let mut c: Vec<(i32, i32)> = cells(rules.kickset, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| (s.x as i32 + dx as i32, s.y as i32 + dy as i32))
        .collect();
    c.sort_unstable();
    c
}

/// One question to a fresh bot, with what its search saw: the suggestion, the root moves' (hold, placement, score,
/// own lock's outcome) and the best root's index.
struct Asked {
    s: Suggestion,
    roots: Vec<(bool, tb_engine::movegen::Placement, f32, Outcome)>,
    /// Holes and overhangs before the move and after each root move.
    before: u16,
    after: Vec<u16>,
    /// The stack a root move leaves is out of danger (below 0.5).
    low: Vec<bool>,
    best: usize,
    /// Index of the played root.
    played: usize,
}

fn ask(rules: &Arc<RuleConfig>, w: Weights, p: Profile, seed: u64, o: &Observation) -> Asked {
    let mut bot = Bot::new(Arc::clone(rules), w, p, seed);
    let s = bot.suggest(o, &mut || false).expect("a legal placement");
    let out = bot.last_search();
    let sim = Sim::new(rules, o, frames_per_piece(p.pps), 0);
    let root = State::root(o);
    let (mut after, mut low) = (Vec::new(), Vec::new());
    let eval = Evaluator::new(rules);
    let roots: Vec<_> = out
        .roots
        .iter()
        .map(|r| {
            let held = r.hold.then_some(o.current.piece);
            let mut st = sim.advance_search(&root, r.placement, held).0;
            after.push(covered(rules, &st));
            st.garbage = Pending::default();
            low.push(eval.danger(&w, &st, 0) < 0.5);
            (
                r.hold,
                r.placement,
                r.score,
                sim.advance(&root, r.placement, held).1,
            )
        })
        .collect();
    let played = roots
        .iter()
        .position(|r| r.0 == s.hold && r.1 == s.placement)
        .expect("the played move is a root move");
    Asked {
        s,
        roots,
        before: covered(rules, &root),
        after,
        low,
        best: out.best,
        played,
    }
}

/// The median score of the root moves that survive (a death scores -1e7), as the layer takes it.
fn median(a: &Asked) -> f32 {
    let mut f: Vec<f32> = a.roots.iter().map(|r| r.2).filter(|&s| s > -5e6).collect();
    f.sort_by(f32::total_cmp);
    f[f.len() / 2]
}

/// A8: every deviation from the search's best root is reported in `missed` and every reported miss is a deviation,
/// of the kind it says; none while danger ≥ 0.5 (emergency defence reports danger 1).
#[test]
fn every_deviation_is_a_reported_deliberate_miss() {
    let (mut chances, mut placements, mut skims) = (0, 0, 0);
    for name in ["train-c", "train-s"] {
        let p = skimming(with(level(name), 0.5, 3, 0.8), 0.7);
        let (rules, obs) = duel_positions(p, 1..4, 5_400);
        let w = shipped(&rules);
        for (k, o) in obs.iter().enumerate() {
            let a = ask(&rules, w, p, k as u64, o);
            let (best, played) = (&a.roots[a.best], &a.roots[a.played]);
            let deviated = a.played != a.best;
            let info = &a.s.info;
            assert_eq!(info.chance, is_chance(&best.3), "{name} {k}");
            if info.danger >= 0.5 {
                assert!(
                    !deviated && info.missed.is_none(),
                    "{name} {k}: in danger {:?}",
                    info.missed
                );
            }
            match info.missed {
                None => assert!(!deviated, "{name} {k}: an unreported deviation"),
                // (`a_finishing_blow_let_go_is_really_let_go`)
                Some(Missed::Finish) => assert!(deviated, "{name} {k}: the move for the kill"),
                Some(Missed::Chance {
                    piece,
                    lines,
                    spin,
                    all_clear,
                }) => {
                    chances += 1;
                    assert!(
                        deviated && is_chance(&best.3) && !is_chance(&played.3),
                        "{name} {k}"
                    );
                    let o = &best.3;
                    assert_eq!(
                        (piece, lines, spin, all_clear),
                        (o.piece, o.lines, o.spin, o.pc),
                        "{name} {k}"
                    );
                    let elsewhere = |r: &(bool, tb_engine::movegen::Placement, f32, Outcome)| {
                        r.1.state.piece == best.1.state.piece
                            && cells_of(&rules, r.1.state) != cells_of(&rules, best.1.state)
                    };
                    // (the restricted search may find a root the main search left unscored)
                    let any_elsewhere = a.roots.iter().any(|r| !is_chance(&r.3) && elsewhere(r));
                    assert!(
                        elsewhere(played) || !any_elsewhere,
                        "{name} {k}: another piece although one existed"
                    );
                }
                Some(Missed::Placement { loss }) => {
                    placements += 1;
                    assert!(
                        deviated && !is_chance(&best.3) && !is_chance(&played.3),
                        "{name} {k}"
                    );
                    let want = (best.2 - played.2) / (best.2 - median(&a));
                    assert!(
                        (loss - want).abs() < 1e-4,
                        "{name} {k}: {loss} reported, {want}"
                    );
                    assert!((loss - 0.8).abs() <= 0.15 + 1e-6, "{name} {k}: {loss}");
                    assert!(
                        mistake_due(k as u64, o.pieces, 3),
                        "{name} {k}: not its run's piece"
                    );
                }
                Some(Missed::Skim) => {
                    skims += 1;
                    assert!(
                        deviated && best.3.lines == 0 && !is_chance(&best.3),
                        "{name} {k}"
                    );
                    assert!(plain_single(&played.3), "{name} {k}: {:?}", played.3);
                    assert!(
                        a.after[a.played] <= a.before,
                        "{name} {k}: a new covered cell"
                    );
                    // the best-scoring line there is that covers no new cell (and leaves the stack out of danger)
                    let better = (0..a.roots.len()).filter(|&i| {
                        a.roots[i].2 > played.2
                            && plain_single(&a.roots[i].3)
                            && a.after[i] <= a.before
                    });
                    assert_eq!(better.count(), 0, "{name} {k}: a better line to skim");
                    // a quick, easy move: no extra pause
                    assert!(
                        info.difficulty.unwrap() <= 0.75,
                        "{name} {k}: {:?}",
                        info.difficulty
                    );
                }
            }
            if info.missed.is_some_and(|m| m != Missed::Skim) {
                assert_eq!(info.difficulty, Some(1.0), "{name} {k}");
            }
        }
    }
    println!("{chances} chances given up, {placements} weaker placements, {skims} skims");
    assert!(
        chances >= 20 && placements >= 20 && skims >= 20,
        "{chances} {placements} {skims}"
    );
}

/// A8: with `miss` 0, `skim` 0 and `mistake_every` 0 the bot plays the search's best root every time and lets
/// nothing go; with `miss` 1 it never scores a chance on a calm board when another root exists.
#[test]
fn miss_0_plays_the_best_root_and_miss_1_never_takes_a_chance() {
    let base = level("train-b");
    let (rules, obs) = duel_positions(with(base, 0.5, 4, 0.5), 1..3, 5_400);
    let w = shipped(&rules);
    let (mut taken, mut given) = (0, 0);
    for (k, o) in obs.iter().enumerate() {
        let a = ask(&rules, w, with(base, 0.0, 0, 0.5), k as u64, o);
        assert_eq!(a.played, a.best, "{k}");
        assert_eq!(a.s.info.missed, None, "{k}");
        taken += a.s.info.chance as u32;
        let a = ask(&rules, w, with(base, 1.0, 0, 0.5), k as u64, o);
        let alternative = (0..a.roots.len())
            .any(|i| i != a.best && a.roots[i].2.is_finite() && !is_chance(&a.roots[i].3));
        if a.s.info.danger < 0.5 && alternative {
            assert!(
                !is_chance(&a.roots[a.played].3),
                "{k}: scored a chance at miss 1"
            );
            given += a.s.info.chance as u32;
        }
    }
    println!("{taken} chances taken at miss 0, {given} given up at miss 1");
    assert!(taken >= 20 && given >= 20, "{taken} {given}");
}

/// A8: the observed rates match the profile: chances given up at `miss` (within 3 standard deviations; one decision
/// per run of `CHANCE_RUN` pieces, here a bot seed per position), one weaker placement in every run of `mistake_every`
/// pieces (exactly one piece per run is due, and a due piece gets it exactly when a root fits), finishing blows let go
/// at `miss` per run. Skims: `skimmed_lines_match_the_profile`.
#[test]
fn deliberate_rates_match_the_profile() {
    for every in [1u32, 4, 10] {
        for seed in [0u64, 7, 99] {
            for run in 0..300u32 {
                let due = (run * every..(run + 1) * every)
                    .filter(|&n| mistake_due(seed, n, every))
                    .count();
                assert_eq!(due, 1, "every {every} seed {seed} run {run}");
            }
        }
    }
    assert!((0..1000).all(|n| !mistake_due(3, n, 0)));
    for (missed, run) in [
        (finish_missed as fn(u64, u32, f32) -> bool, FINISH_RUN),
        (chance_missed, CHANCE_RUN),
    ] {
        let rate = (0..20_000u64).filter(|&s| missed(s, 3, 0.3)).count() as f64 / 20_000.0;
        assert!((rate - 0.3).abs() < 0.015, "{rate}");
        // the decision holds over a run of pieces
        for seed in 0..50 {
            assert!((0..run).all(|n| missed(seed, 2 * run + n, 0.5) == missed(seed, 2 * run, 0.5)));
        }
        assert!((0..1000).all(|n| !missed(n, n as u32, 0.0) && missed(n, n as u32, 1.0)));
    }
    assert_ne!(
        (0..64)
            .map(|s| finish_missed(s, 0, 0.5))
            .collect::<Vec<_>>(),
        (0..64)
            .map(|s| chance_missed(s, 0, 0.5))
            .collect::<Vec<_>>()
    );

    let base = level("train-a");
    let (miss, every) = (0.3, 4);
    let p = with(base, miss, every, 1.0);
    let (rules, obs) = duel_positions(p, 1..4, 5_400);
    let w = shipped(&rules);
    let (mut eligible, mut given, mut quiet, mut due, mut weaker) = (0, 0, 0, 0, 0);
    for (k, o) in obs.iter().enumerate() {
        let a = ask(&rules, w, p, k as u64, o);
        let info = &a.s.info;
        if info.danger >= 0.5 || info.missed == Some(Missed::Finish) {
            continue;
        }
        if info.chance {
            let alternative = (0..a.roots.len())
                .any(|i| i != a.best && a.roots[i].2.is_finite() && !is_chance(&a.roots[i].3));
            if alternative {
                eligible += 1;
                given += matches!(info.missed, Some(Missed::Chance { .. })) as u32;
            }
        } else if mistake_due(k as u64, o.pieces, every) {
            due += 1;
            // the due piece goes to a weaker spot exactly when one fits: about the asked loss, no chance, no I, no new
            // covered cell, no stack in danger
            let (top, mid) = (a.roots[a.best].2, median(&a));
            let fits = (0..a.roots.len()).any(|i| {
                let r = &a.roots[i];
                let loss = (top - r.2) / (top - mid);
                i != a.best
                    && (loss - 1.0).abs() <= 0.15
                    && !is_chance(&r.3)
                    && r.3.piece != Piece::I
                    && a.after[i] <= a.before
                    && a.low[i]
            });
            let placed = matches!(info.missed, Some(Missed::Placement { .. }));
            assert_eq!(placed, top > mid && fits, "{k}");
            weaker += placed as u32;
            quiet += 1;
        } else {
            quiet += 1;
            assert_eq!(info.missed, None, "{k}");
        }
    }
    let rate = given as f64 / eligible as f64;
    let sd = (miss as f64 * (1.0 - miss as f64) / eligible as f64).sqrt();
    println!(
        "given up {given} of {eligible} chances ({rate:.3}, miss {miss}); {due} of {quiet} pieces due a weaker \
         placement (one in {every}), {weaker} got one"
    );
    assert!(eligible >= 50, "{eligible}");
    assert!(
        (rate - miss as f64).abs() <= 3.0 * sd,
        "{rate:.3} for miss {miss} over {eligible}"
    );
    let share = due as f64 / quiet as f64;
    let sd = (0.25 * 0.75 / quiet as f64).sqrt();
    assert!((share - 0.25).abs() <= 3.0 * sd, "{due} of {quiet}");
    assert!(weaker >= 40, "{weaker} of {due}");
}

/// A3b and A8: at a calm move whose best clears nothing, where a line to skim exists, it is skimmed at the rate `skim`
/// (within 3 standard deviations), always at `skim` 1 and never at 0; at every other move nothing changes.
#[test]
fn skimmed_lines_match_the_profile() {
    // two plies: a level that plans less far has more lines to skim
    let base = Profile {
        nodes: 2_000,
        max_width: 64,
        max_depth: 2,
        ..with(level("train-c"), 0.0, 0, 0.5)
    };
    let (rules, obs) = duel_positions(skimming(base, 0.4), 1..9, 5_400);
    let w = shipped(&rules);
    let (mut open, mut some) = (0, 0);
    for (k, o) in obs.iter().enumerate() {
        let ask_at = |skim: f32| ask(&rules, w, skimming(base, skim), k as u64, o);
        let (none, all, part) = (ask_at(0.0), ask_at(1.0), ask_at(0.4));
        assert_eq!((none.played, none.s.info.missed), (none.best, None), "{k}");
        if all.s.info.missed == Some(Missed::Skim) {
            open += 1;
            some += (part.s.info.missed == Some(Missed::Skim)) as u32;
        } else {
            assert_eq!(all.s, none.s, "{k}");
            assert_eq!(part.s, none.s, "{k}");
            // no line to skim was left standing on a calm board: each covers a cell or leaves a stack in danger
            let best = &all.roots[all.best].3;
            if all.s.info.danger < 0.3 && best.lines == 0 && !is_chance(best) {
                let line = (0..all.roots.len()).find(|&i| {
                    all.roots[i].2.is_finite()
                        && plain_single(&all.roots[i].3)
                        && all.after[i] <= all.before
                });
                assert_eq!(line, None, "{k}: a line that was not skimmed");
            }
        }
    }
    let rate = some as f64 / open as f64;
    let sd = (0.4 * 0.6 / open as f64).sqrt();
    println!("skimmed {some} of {open} open lines ({rate:.3}, skim 0.4)");
    assert!(open >= 40, "{open}");
    assert!((rate - 0.4).abs() <= 3.0 * sd, "{rate:.3} over {open}");
}

/// The lock scored a chance (`is_chance` on the engine's lock result).
fn scored(r: &tb_engine::game::LockResult) -> bool {
    r.pc || r.scored_lines >= 4 || (r.scored_lines > 0 && r.spin != Spin::None)
}

/// A3.1 and A8: after a given-up chance the bot does not make up for it at once: its next two pieces score a chance
/// in at most 15 % of the cases (duels of every training level, `miss` 0.5).
#[test]
fn a_given_up_chance_is_not_made_up_at_once() {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let w = shipped(&rules);
    let (mut misses, mut made_up) = (0, 0);
    for name in ["train-c", "train-b", "train-a", "train-s"] {
        let p = with(level(name), 0.5, 0, 0.5);
        for seed in 1..=4 {
            let mut m = Match::new(Arc::clone(&rules), 2, seed);
            let mut ds: Vec<Driver> = (0..2)
                .map(|s| {
                    Driver::new(
                        Bot::new(Arc::clone(&rules), w, p, bot_seed(seed, s)),
                        s,
                        p.pps,
                    )
                })
                .collect();
            let mut locks: [Vec<(bool, bool)>; 2] = Default::default();
            run(&mut m, &mut ds, 7_200, &mut |seat, _, s, r| {
                locks[seat].push((
                    matches!(s.info.missed, Some(Missed::Chance { .. })),
                    scored(r),
                ));
            });
            for l in &locks {
                for (i, &(missed, _)) in l.iter().enumerate() {
                    if missed && i + 2 < l.len() {
                        misses += 1;
                        made_up += (l[i + 1].1 || l[i + 2].1) as u32;
                    }
                }
            }
        }
    }
    let rate = made_up as f64 / misses as f64;
    println!("{made_up} of {misses} given-up chances made up within two pieces ({rate:.3})");
    assert!(misses >= 40, "{misses}");
    assert!(rate <= 0.15, "{rate:.3}");
}

/// The observations behind the moves of whole `tetra-league-s2` duels between two bots of `profile` (shipped weights):
/// those for which the kill check found a finishing blow, taken or let go, and of the others every 25th.
fn blow_positions(
    profile: Profile,
    seeds: std::ops::Range<u32>,
) -> (Arc<RuleConfig>, Vec<Observation>) {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let w = shipped(&rules);
    let (mut out, mut n) = (Vec::new(), 0);
    for seed in seeds {
        let mut m = Match::new(Arc::clone(&rules), 2, seed);
        let mut ds: Vec<Driver> = (0..2)
            .map(|s| {
                let bot = Bot::new(Arc::clone(&rules), w, profile, bot_seed(seed, s));
                Driver::new(bot, s, profile.pps)
            })
            .collect();
        // a seat observes at one frame it is due and locks at the next one
        let mut seen: [Option<Observation>; 2] = [None, None];
        while !m.finished() && m.frame() < 200_000 {
            let f = m.frame();
            let due = |s: usize| ds[s].due(&m) == Some(f) && m.game(s).current().is_some();
            let now = [0, 1].map(|s| due(s).then(|| Observation::from_match(&m, s)));
            let locks = act_due(&mut m, &mut ds);
            for (s, o) in now.into_iter().enumerate().filter(|(_, o)| o.is_some()) {
                let Some((_, sug, _)) = locks.iter().find(|l| l.0 == s) else {
                    seen[s] = o;
                    continue;
                };
                n += 1;
                let blow = sug.info.kill || sug.info.missed == Some(Missed::Finish);
                let o = seen[s].take().or(o);
                if blow || n % 25 == 0 {
                    out.extend(o);
                }
            }
            m.advance_to(f + 1);
        }
    }
    (rules, out)
}

/// The opponent's next piece (either of two while their hold is empty) finds no room to spawn once `lines` lines of
/// garbage are in their board: they are out.
fn out_after(rules: &RuleConfig, o: &OpponentView, lines: u32) -> bool {
    let (n, rows) = (lines as usize, o.board.total_rows());
    let mut b = Board::new(rules.board_width, rules.board_height);
    for y in 0..rows {
        let row = if y < n {
            b.full_row() & !1
        } else {
            o.board.rows()[y - n]
        };
        b.set_row(y, row, y < n);
    }
    let spawns = if o.hold.is_none() { 1..3 } else { 1..2 };
    o.queue[spawns]
        .iter()
        .any(|&p| collides(&b, rules, spawn_state(rules, p)))
}

/// The rule for a finishing blow (NOTES.md §3.6) on positions of duels in which the kill check finds one. While the
/// decision to let the opponent live holds, the bot plays another move than the same bot without mistakes, and one
/// that does not send the attack that puts the opponent out as far as the observation tells: with what is pending
/// there and what the move sends in their board, the next piece still spawns. `Missed::Finish` is reported for exactly
/// these moves: not when the decision is to go for the kill, not without a blow, not in danger.
#[test]
fn a_finishing_blow_let_go_is_really_let_go() {
    let (mut spared, mut sent, mut taken, mut quiet) = (0, 0, 0, 0);
    for (name, seeds) in [("train-c", 1..11), ("train-ss", 1..11)] {
        let p = level(name);
        let p = Profile {
            human: Some(Human {
                miss: 0.5,
                ..p.human.unwrap()
            }),
            ..p
        };
        let (rules, obs) = blow_positions(p, seeds);
        let w = shipped(&rules);
        // (three bots at a blow: their seeds draw different decisions)
        for (k, o) in obs
            .iter()
            .enumerate()
            .flat_map(|(k, o)| [(3 * k, o), (3 * k + 1, o), (3 * k + 2, o)])
        {
            let seed = k as u64;
            let free = ask(&rules, w, with(p, 0.0, 0, 0.5), seed, o);
            assert_eq!(
                (free.played, free.s.info.missed),
                (free.best, None),
                "{name} {k}"
            );
            let blow = free.s.info.kill;
            if !blow && k % 3 != 0 {
                continue;
            }
            let a = ask(&rules, w, p, seed, o);
            let lives = blow && a.s.info.danger < 0.5 && finish_missed(seed, o.pieces, 0.5);
            assert_eq!(
                a.s.info.missed == Some(Missed::Finish),
                lives,
                "{name} {k}: {:?}",
                a.s.info
            );
            assert_eq!(a.s.info.kill, blow && !lives, "{name} {k}");
            if !lives {
                taken += blow as u32;
                quiet += !blow as u32;
                continue;
            }
            spared += 1;
            let spot = |a: &Asked| {
                let s = a.s.placement.state;
                (s.piece, cells_of(&rules, s))
            };
            assert_ne!(
                spot(&a),
                spot(&free),
                "{name} {k}: the move of the bot without mistakes"
            );
            let attack = a.roots[a.played].3.attack();
            sent += (attack > 0) as u32;
            let foe = &o.opponents[0];
            assert!(
                attack == 0 || !out_after(&rules, foe, foe.pending + attack),
                "{name} {k}: {attack} lines put the opponent out"
            );
        }
    }
    println!(
        "{spared} moves let the opponent live ({sent} of them sent lines), {taken} went for the kill, {quiet} without a \
         blow"
    );
    assert!(
        spared >= 30 && taken >= 30 && quiet >= 100,
        "{spared} {taken} {quiet}"
    );
}

/// The same rule over whole duels: the last attack before a knockout never carries the report, no move goes for the kill
/// while the decision holds, and the bot does not play harder to make up for it: the two pieces after a blow let go score
/// a chance no more often than any two pieces of the level, and the next one takes no less time than the others.
#[test]
fn an_opponent_let_live_is_not_finished_at_once() {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let w = shipped(&rules);
    let (mut knockouts, mut spared) = (0, 0);
    // after a blow let go and after any other move: moves, with a chance in the next two pieces, next piece times
    let (mut n, mut chances, mut times) = ([0u32; 2], [0u32; 2], [0.0f64; 2]);
    for name in ["train-s", "train-ss"] {
        let p = level(name);
        let miss = p.human.unwrap().miss;
        let fpp = frames_per_piece(p.pps) as f64;
        for seed in 1..=10 {
            let mut m = Match::new(Arc::clone(&rules), 2, seed);
            let mut ds: Vec<Driver> = (0..2)
                .map(|s| {
                    Driver::new(
                        Bot::new(Arc::clone(&rules), w, p, bot_seed(seed, s)),
                        s,
                        p.pps,
                    )
                })
                .collect();
            // per lock: the blow was let go, lines sent, a chance scored, time in piece times
            let mut locks: [Vec<(bool, u32, bool, f64)>; 2] = Default::default();
            run(&mut m, &mut ds, 200_000, &mut |seat, _, s, r| {
                let l = &mut locks[seat];
                let holds = finish_missed(bot_seed(seed, seat), l.len() as u32, miss);
                assert!(
                    !(s.info.kill && holds && s.info.danger < 0.5),
                    "{name} {seed}: went for the kill at piece {}",
                    l.len()
                );
                let let_go = s.info.missed == Some(Missed::Finish);
                let time = s.time.unwrap() as f64 / fpp;
                l.push((let_go, r.sent.total(), scored(r), time));
            });
            assert!(m.finished(), "{name} {seed}");
            for (s, l) in locks.iter().enumerate() {
                if m.alive(s) {
                    knockouts += 1;
                    let last = l.iter().rev().find(|x| x.1 > 0).unwrap();
                    assert!(
                        !last.0,
                        "{name} {seed}: the last attack let the opponent live"
                    );
                }
                spared += l.iter().filter(|x| x.0).count();
                for t in l.windows(3) {
                    let k = !t[0].0 as usize;
                    n[k] += 1;
                    chances[k] += (t[1].2 || t[2].2) as u32;
                    times[k] += t[1].3;
                }
            }
        }
    }
    let rate = |k: usize| chances[k] as f64 / n[k] as f64;
    let time = |k: usize| times[k] / n[k] as f64;
    println!(
        "{knockouts} knockouts, {spared} moves let the opponent live; a chance in the next two pieces {:.3} after them, \
         {:.3} else; time of the next piece {:.2} and {:.2} piece times",
        rate(0),
        rate(1),
        time(0),
        time(1)
    );
    assert!(knockouts == 20 && spared >= 25, "{knockouts} {spared}");
    let sd = (rate(1) * (1.0 - rate(1)) / n[0] as f64).sqrt();
    assert!(
        rate(0) <= rate(1) + 3.0 * sd,
        "{:.3} {:.3}",
        rate(0),
        rate(1)
    );
    assert!(time(0) >= 0.95 * time(1), "{:.2} {:.2}", time(0), time(1));
}

/// A8: the layer compares scores only as ratios, so the weights' scale does not matter. Multiplying every evaluation
/// weight by 8 is exact in floating point (a power of two): no decision, time or key time changes. Multiplying by 10
/// rounds the last bit of every score: a near tie may flip (at most 0.5 % of the placements) and a time may round to
/// the next frame.
#[test]
fn the_scale_of_the_weights_does_not_matter() {
    let p = skimming(with(level("train-s"), 0.5, 3, 0.5), 0.5);
    let (rules, obs) = duel_positions(p, 1..5, 3_600);
    let w = shipped(&rules);
    let scaled = |k: f32| {
        let mut s = w;
        let last = Weights::fields()
            .iter()
            .position(|f| f.0 == "reward_decay")
            .unwrap();
        for i in 0..last {
            s.set(i, w.get(i) * k);
        }
        s
    };
    let (mut events, mut flips) = (0, 0);
    for (k, o) in obs.iter().enumerate() {
        let ask_with = |w: Weights| {
            Bot::new(Arc::clone(&rules), w, p, k as u64)
                .suggest(o, &mut || false)
                .unwrap()
        };
        let (a, b, c) = (ask_with(w), ask_with(scaled(8.0)), ask_with(scaled(10.0)));
        assert_eq!(
            (a.hold, a.placement, a.time, &a.key_times),
            (b.hold, b.placement, b.time, &b.key_times),
            "{k}"
        );
        assert_eq!(a.info.missed, b.info.missed, "{k}");
        events += a.info.missed.is_some() as u32;
        if (a.hold, a.placement) != (c.hold, c.placement) {
            flips += 1;
        } else {
            assert!(
                a.time.unwrap().abs_diff(c.time.unwrap()) <= 1,
                "{k}: {:?} {:?}",
                a.time,
                c.time
            );
        }
    }
    println!(
        "{events} deliberate moves, {flips} flips of {} placements at 10 x the weights",
        obs.len()
    );
    assert!(events >= 10, "{events}");
    assert!(
        flips as f64 <= 0.005 * obs.len() as f64,
        "{flips} of {}",
        obs.len()
    );
}

/// A2: a custom profile with the human layer and a misdrop chance slips at the plain flat rate (no difficulty or
/// danger scaling): over many calm positions the rate of placements other than the exact level's is the misdrop.
#[test]
fn a_human_profile_misdrops_at_the_flat_rate() {
    let base = with(level("train-b"), 0.0, 0, 0.5);
    let (rules, obs) = duel_positions(base, 1..4, 5_400);
    let w = shipped(&rules);
    let sloppy = Profile {
        misdrop: 0.2,
        ..base
    };
    let (mut n, mut slips) = (0, 0);
    for (k, o) in obs.iter().enumerate() {
        let a = Bot::new(Arc::clone(&rules), w, base, k as u64)
            .suggest(o, &mut || false)
            .unwrap();
        let b = Bot::new(Arc::clone(&rules), w, sloppy, k as u64)
            .suggest(o, &mut || false)
            .unwrap();
        n += 1;
        slips += (a.placement != b.placement) as u32;
    }
    let rate = slips as f64 / n as f64;
    println!("misdrop rate {rate:.3} over {n} positions (misdrop 0.2)");
    // nearly every placement has a neighbour
    assert!((0.16..=0.23).contains(&rate), "{rate:.3}");
}
