//! The human layer's deliberate mistakes (`Profile::human`, NOTES.md §3.6): the bot knows its best root move and
//! decides to let a chance, a finishing blow or a good placement go; every deviation from the search's best move is
//! reported in `SearchInfo::missed`, at the configured rates of each kind of chance, in danger only at the levels that
//! say so and never where the chance would save the bot, the same for any scale of the weights, and as a function of
//! (seed, observation).

use std::sync::Arc;

use tb_bot::bot::{chance_missed, finish_missed, mistake_due, CHANCE_RUN, FINISH_RUN};
use tb_bot::{
    act_due, bot_seed, chance, frames_per_piece, run, Bot, Chance, Driver, Evaluator, Human,
    Incoming, Missed, Observation, OpponentView, Outcome, Pending, Profile, Profiles, Sim, State,
    Suggestion, WeightSets, Weights,
};
use tb_engine::config::Objective;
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

/// `p` with the deliberate layer set to (miss, for every kind of chance, mistake every, mistake size), no skimming
/// (`skimming` sets it) and nothing let go in danger.
fn with(p: Profile, miss: f32, every: u32, size: f32) -> Profile {
    Profile {
        human: Some(Human {
            miss,
            miss_four_lines: None,
            miss_t_spin: None,
            miss_spin: None,
            miss_in_danger: false,
            mistake_every: every,
            mistake_size: size,
            skim: 0.0,
            ..p.human.unwrap()
        }),
        ..p
    }
}

/// `p` with the rates of (four lines, T-spins and all clears, spins of other pieces).
fn rates(p: Profile, four_lines: f32, t_spin: f32, spin: f32) -> Profile {
    Profile {
        human: Some(Human {
            miss_four_lines: Some(four_lines),
            miss_t_spin: Some(t_spin),
            miss_spin: Some(spin),
            ..p.human.unwrap()
        }),
        ..p
    }
}

fn is_chance(o: &Outcome) -> bool {
    chance(&RuleConfig::default(), o).is_some()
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
    o.lines == 1 && o.spin == Spin::None && !o.pc && o.raw.total() == 0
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
                    out.push(d.observe(&m));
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
    /// The stack's height as a fraction of the field, before the move and after each root move.
    height: f32,
    heights: Vec<f32>,
    /// Garbage lines that may enter within the next two pieces, and the danger with them counted.
    due: u32,
    ahead: f32,
    best: usize,
    /// Index of the played root.
    played: usize,
}

fn ask(rules: &Arc<RuleConfig>, w: Weights, p: Profile, seed: u64, o: &Observation) -> Asked {
    let mut bot = Bot::new(Arc::clone(rules), w, p, seed);
    let s = bot.suggest(o, &mut || false).expect("a legal placement");
    let out = bot.last_search();
    let soon = 2 * frames_per_piece(p.pps);
    let sim = Sim::new(rules, o, frames_per_piece(p.pps), 0);
    let root = State::root(o);
    let (mut after, mut low, mut heights) = (Vec::new(), Vec::new(), Vec::new());
    let eval = Evaluator::new(rules);
    let bare = |st: &State| State {
        garbage: Pending::default(),
        ..st.clone()
    };
    let roots: Vec<_> = out
        .roots
        .iter()
        .map(|r| {
            let held = r.hold.then_some(o.current.piece);
            let st = bare(&sim.advance_search(&root, r.placement, held).0);
            after.push(covered(rules, &st));
            low.push(eval.danger(&w, &st, 0) < 0.5);
            heights.push(eval.stack_fraction(&st, 0));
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
        height: eval.stack_fraction(&bare(&root), 0),
        heights,
        due: root.garbage.active(root.frame + soon),
        ahead: eval.danger(&w, &root, soon),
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

/// What a chance is, on every root move of duels: four or more lines; a T-spin or a spin of another piece that
/// clears and sends; an all clear. A spin that sends nothing is none, whatever the piece, nor is a plain clear. In 40
/// Lines nothing is a chance, though the same locks occur.
#[test]
fn chances_are_what_the_rules_say() {
    let p = with(level("train-ss"), 0.3, 0, 0.5);
    let (rules, mut obs) = duel_positions(p, 1..4, 7_200);
    let w = shipped(&rules);
    // (all clears come at the start of a game: a board two lines from one)
    let mut near = obs[0].clone();
    near.board = Board::from_strings(&["XXXXXXXX..", "XXXXXXXX.."]);
    near.current = spawn_state(&rules, Piece::O);
    obs.push(near);
    let race = RuleConfig {
        objective: Objective::Lines(40),
        ..(*rules).clone()
    };
    let mut seen = [0u32; 7];
    for (k, o) in obs.iter().enumerate() {
        for (_, _, _, r) in ask(&rules, w, p, k as u64, o).roots {
            let spin = r.lines > 0 && r.spin != Spin::None;
            let (sends, t) = (r.raw.total() > 0, r.piece == Piece::T);
            let (i, want) = if r.lines >= 4 {
                (0, Some(Chance::FourLines))
            } else if spin && sends && t {
                (1, Some(Chance::TSpin))
            } else if r.pc {
                (2, Some(Chance::AllClear))
            } else if spin && sends {
                (3, Some(Chance::Spin))
            } else if spin {
                (if t { 4 } else { 5 }, None)
            } else if r.lines > 0 {
                (6, None)
            } else {
                assert_eq!(chance(&rules, &r), None, "{k}: {r:?}");
                continue;
            };
            seen[i] += 1;
            assert_eq!(chance(&rules, &r), want, "{k}: {r:?}");
            assert_eq!(chance(&race, &r), None, "{k}: {r:?}");
        }
    }
    println!("four lines, T-spins, all clears, spins, T-spins and spins worth nothing, plain clears: {seen:?}");
    assert!(seen.iter().all(|&n| n > 0), "{seen:?}");
}

/// A spin that sends nothing is played without a word at any rate: nothing drawn, nothing reported, no pause (its
/// time is the position's: the difficulty is not that of a chance).
#[test]
fn a_spin_that_sends_nothing_is_no_chance() {
    let base = with(level("train-b"), 0.0, 0, 0.5);
    let (rules, obs) = duel_positions(base, 1..9, 7_200);
    let w = shipped(&rules);
    let (mut met, mut quick) = (0, 0);
    for (k, o) in obs.iter().enumerate() {
        let a = ask(&rules, w, with(base, 1.0, 0, 0.5), k as u64, o);
        let best = &a.roots[a.best].3;
        if best.lines == 0 || best.spin == Spin::None || best.pc || best.raw.total() > 0 {
            continue;
        }
        met += 1;
        assert_eq!((a.played, a.s.info.missed), (a.best, None), "{k}");
        assert_eq!(a.s.info.chance, None, "{k}");
        quick += (a.s.info.difficulty.unwrap() < 1.0) as u32;
    }
    println!("{met} spins worth nothing, {quick} of them without the longest pause");
    assert!(met >= 20, "{met}");
    // (the others are close calls)
    assert!(quick as f64 >= 0.7 * met as f64, "{quick} of {met}");
}

/// Every kind of chance goes by its own rate, all clears by that of the T-spins. At rates 0 and 1 the kinds do not
/// touch each other; in between (over bot seeds, one decision per position) the share given up is the rate.
#[test]
fn each_kind_of_chance_has_its_own_rate() {
    let base = with(level("train-s"), 0.5, 0, 0.5);
    let (rules, mut obs) = duel_positions(base, 1..7, 7_200);
    let w = shipped(&rules);
    let mut near = obs[0].clone();
    near.board = Board::from_strings(&["XXXXXXXX..", "XXXXXXXX.."]);
    near.current = spawn_state(&rules, Piece::O);
    near.queue = vec![Piece::S, Piece::Z, Piece::S, Piece::L, Piece::J];
    obs.push(near);
    let index = |c: Chance| match c {
        Chance::FourLines => 0,
        Chance::TSpin | Chance::AllClear => 1,
        Chance::Spin => 2,
    };
    let (mut met, mut all_clears) = ([0u32; 3], 0);
    let (mut asked, mut given) = ([0u32; 3], [0u32; 3]);
    for (k, o) in obs.iter().enumerate() {
        let plain = ask(&rules, w, with(base, 0.0, 0, 0.5), k as u64, o);
        let Some(c) = plain.s.info.chance else {
            continue;
        };
        if plain.s.info.danger.max(plain.ahead) >= 0.5 || plain.s.info.kill || o.well_left {
            continue;
        }
        let i = index(c);
        met[i] += 1;
        all_clears += (c == Chance::AllClear) as u32;
        for only in 0..3 {
            let r = [0, 1, 2].map(|j| (j == only) as u32 as f32);
            let a = ask(&rules, w, rates(base, r[0], r[1], r[2]), k as u64, o);
            let missed = matches!(a.s.info.missed, Some(Missed::Chance { .. }));
            // (no other move may exist)
            assert!(!missed || i == only, "{k}: {c:?} given up at {r:?}");
            assert!(
                missed || i != only || a.s.info.missed.is_none(),
                "{k}: {c:?} at {r:?}"
            );
            if i == only && missed {
                let p = rates(base, 0.1, 0.35, 0.8);
                for seed in 0..12 {
                    asked[i] += 1;
                    let s = Bot::new(Arc::clone(&rules), w, p, 1_000 * k as u64 + seed)
                        .suggest(o, &mut || false)
                        .unwrap();
                    given[i] += matches!(s.info.missed, Some(Missed::Chance { .. })) as u32;
                }
            }
        }
    }
    println!("positions {met:?} ({all_clears} all clears), given up {given:?} of {asked:?} at 0.1, 0.35, 0.8");
    assert!(met.iter().all(|&n| n >= 15) && all_clears >= 1, "{met:?}");
    for (i, rate) in [0.1, 0.35, 0.8].into_iter().enumerate() {
        let (n, share) = (asked[i] as f64, given[i] as f64 / asked[i] as f64);
        let sd = (rate * (1.0 - rate) / n).sqrt();
        assert!(
            (share - rate).abs() <= 3.5 * sd,
            "{share:.3} for {rate} over {n}"
        );
    }
}

/// After four lines given up the next four lines on offer are taken: whole games, duels and alone, of a bot that
/// would give up every one (rate 1) never leave a well twice running, and give up every other one.
#[test]
fn an_open_well_is_never_left_twice_running() {
    let p = rates(with(level("train-b"), 0.0, 0, 0.5), 1.0, 0.0, 0.0);
    for (name, seats) in [("tetra-league-s2", 2), ("custom", 1)] {
        let rules = Arc::new(preset(name).unwrap());
        let w = shipped(&rules);
        let (mut offers, mut left) = (0, 0);
        for seed in 1..=10 {
            let mut m = Match::new(Arc::clone(&rules), seats, seed);
            let mut ds: Vec<Driver> = (0..seats)
                .map(|s| {
                    let bot = Bot::new(Arc::clone(&rules), w, p, bot_seed(seed, s));
                    Driver::new(bot, s, p.pps)
                })
                .collect();
            let mut before = vec![false; seats];
            run(&mut m, &mut ds, 14_400, &mut |seat, _, s, r| {
                if s.info.chance != Some(Chance::FourLines) {
                    return;
                }
                offers += 1;
                let refused = s.info.missed.is_some();
                assert!(
                    !(refused && before[seat]),
                    "{name} {seed}: left twice running"
                );
                // given up whenever the rules allow it: on a calm board, not in the middle of a kill
                let calm = s.info.danger < 0.3 && !s.info.kill && seats == 1;
                assert!(refused || before[seat] || !calm, "{name} {seed}: taken");
                assert_eq!(!refused, r.scored_lines >= 4, "{name} {seed}");
                left += refused as u32;
                before[seat] = refused;
            });
        }
        println!("{name}: {left} of {offers} open wells left");
        assert!(left >= 20 && offers >= 40, "{name}: {left} of {offers}");
    }
}

/// `o` with `lines` garbage lines that a lock `wait` frames from now or later lets in.
fn threatened(o: &Observation, lines: u16, wait: u32) -> Observation {
    let mut o = o.clone();
    o.incoming
        .insert(0, Incoming::ready_at(lines, o.frame + wait, 1));
    o
}

/// At every level garbage due within the next two pieces counts as danger. On calm positions where the bot gives a
/// chance up, skims or plays a weaker placement, enough garbage on its way in to put the stack in danger ends that: it
/// plays its best. A level that lets things go in danger does so there neither.
#[test]
fn garbage_about_to_come_in_ends_the_mistakes() {
    let base = skimming(with(level("train-b"), 1.0, 2, 0.8), 1.0);
    let careless = Profile {
        human: Some(Human {
            miss_in_danger: true,
            ..base.human.unwrap()
        }),
        ..base
    };
    let (rules, obs) = duel_positions(base, 1..5, 5_400);
    let w = shipped(&rules);
    let soon = 2 * frames_per_piece(base.pps);
    let (mut kinds, mut late) = ([0u32; 3], 0);
    for (k, o) in obs.iter().enumerate() {
        let a = ask(&rules, w, base, k as u64, o);
        let Some(missed) = a.s.info.missed.filter(|&m| m != Missed::Finish) else {
            continue;
        };
        // (the search's weights stay those of the stack alone: it prices the garbage itself)
        let lines = 14;
        // (it may come in at once, or only at the end of the two pieces)
        for (wait, p) in [(0, base), (0, careless), (soon, base), (soon, careless)] {
            let b = ask(&rules, w, p, k as u64, &threatened(o, lines, wait));
            assert!(b.ahead >= 0.5 && b.due >= lines as u32, "{k}");
            assert_eq!((b.played, b.s.info.missed), (b.best, None), "{k} {wait}");
        }
        kinds[match missed {
            Missed::Chance { .. } => 0,
            Missed::Placement { .. } => 1,
            _ => 2,
        }] += 1;
        // the same garbage due after the next two pieces does not count
        let c = ask(&rules, w, base, k as u64, &threatened(o, lines, soon + 1));
        late += c.s.info.missed.is_some() as u32;
    }
    println!(
        "chances, placements, skims ended by garbage: {kinds:?}; {late} not by garbage far off"
    );
    assert!(
        kinds.iter().all(|&n| n >= 10) && late >= 50,
        "{kinds:?} {late}"
    );
}

/// The levels that let things go in danger (`Human::miss_in_danger`): there too chances are given up and lines
/// skimmed, exactly where the stack is no higher after it than before, no garbage is about to come in and it is no
/// emergency; never a weaker placement, never a finishing blow. The other levels let nothing go in danger.
#[test]
fn some_levels_let_things_go_in_danger_where_it_does_no_harm() {
    let strict = skimming(with(level("train-c"), 1.0, 1, 0.8), 1.0);
    let careless = Profile {
        human: Some(Human {
            miss_in_danger: true,
            ..strict.human.unwrap()
        }),
        ..strict
    };
    let (rules, obs) = duel_positions(careless, 1..17, 10_800);
    let w = shipped(&rules);
    let (mut chances, mut skims, mut none, mut emergencies, mut due) = (0, 0, 0, 0, 0);
    let eval = Evaluator::new(&rules);
    for (k, o) in obs.iter().enumerate() {
        // (the danger of the stack alone, as `ask` reports it but for emergencies)
        let root = State {
            garbage: Pending::default(),
            ..State::root(o)
        };
        if eval.danger(&w, &root, 0) < 0.5 {
            continue;
        }
        let a = ask(&rules, w, careless, k as u64, o);
        let info = &a.s.info;
        assert!(info.danger >= 0.5, "{k}");
        let b = ask(&rules, w, strict, k as u64, o);
        assert_eq!((b.played, b.s.info.missed), (b.best, None), "{k}: strict");
        // (emergency defence reports danger 1 whatever the stack; there is garbage on the meter then)
        if a.due > 0 {
            due += 1;
            assert_eq!((a.played, info.missed), (a.best, None), "{k}: garbage due");
            continue;
        }
        emergencies += !o.incoming.is_empty() as u32;
        match info.missed {
            Some(Missed::Chance { .. }) => chances += 1,
            Some(Missed::Skim) => skims += 1,
            None => {
                none += 1;
                assert_eq!(a.played, a.best, "{k}");
                // a chance is taken there only when nothing else keeps the stack down (or the opponent is buried)
                let drawn = !info.kill && o.incoming.is_empty() && !o.well_left;
                if info.chance.is_some() && drawn && !buried(&rules, o) {
                    let other = (0..a.roots.len()).any(|i| {
                        a.roots[i].2 > -5e6 && !is_chance(&a.roots[i].3) && a.heights[i] <= a.height
                    });
                    assert!(!other, "{k}: {:?} taken", info.chance);
                }
            }
            m => panic!("{k}: {m:?} in danger"),
        }
        if info.missed.is_some() {
            assert!(a.heights[a.played] <= a.height, "{k}: a higher stack");
        }
    }
    println!(
        "in danger: {chances} chances given up, {skims} lines skimmed, {none} moves as planned ({emergencies} with \
         garbage further off), {due} with garbage about to come in"
    );
    assert!(chances >= 10 && skims >= 10 && none >= 50 && due >= 30);
}

/// A pause belongs to the position, not to what the bot does there. Whatever is let go, the difficulty is the one
/// of the same bot that lets nothing go, so are the time and the hover (moves of as many keys: the time leaves room
/// for them); with a T-spin or an all clear on offer it is the hardest.
#[test]
fn a_pause_tells_nothing_about_what_is_played() {
    let base = level("train-a");
    let sloppy = skimming(with(base, 1.0, 1, 0.8), 1.0);
    let exact = with(base, 0.0, 0, 0.8);
    let (rules, obs) = duel_positions(skimming(with(base, 0.3, 8, 0.8), 0.2), 1..9, 7_200);
    let w = shipped(&rules);
    let gap = |s: &Suggestion| {
        let at = s.key_times.as_ref().unwrap();
        at.len() > 1 && at[at.len() - 1] - at[at.len() - 2] >= s.time.unwrap() / 3
    };
    // chances (four lines, T-spins and all clears, spins), weaker placements, skims, finishing blows
    let (mut n, mut same, mut hard) = ([0u32; 6], 0, 0);
    for (k, o) in obs.iter().enumerate() {
        let a = ask(&rules, w, sloppy, k as u64, o);
        let b = ask(&rules, w, exact, k as u64, o);
        assert_eq!((b.played, b.s.info.missed), (b.best, None), "{k}");
        assert_eq!(
            a.s.info.difficulty, b.s.info.difficulty,
            "{k}: {:?}",
            a.s.info.missed
        );
        assert_eq!(a.s.info.chance, b.s.info.chance, "{k}");
        let look = matches!(b.s.info.chance, Some(Chance::TSpin | Chance::AllClear));
        if look {
            hard += 1;
            assert_eq!(b.s.info.difficulty, Some(1.0), "{k}");
        }
        let Some(m) = a.s.info.missed else { continue };
        n[match (m, b.s.info.chance) {
            (Missed::Finish, _) => 5,
            (Missed::Skim, _) => 4,
            (Missed::Placement { .. }, _) => 3,
            (_, Some(Chance::FourLines)) => 0,
            (_, Some(Chance::Spin)) => 2,
            _ => 1,
        }] += 1;
        if a.s.keys() == b.s.keys() {
            same += 1;
            assert_eq!(a.s.time, b.s.time, "{k}: {m:?}");
            assert_eq!(a.s.key_times, b.s.key_times, "{k}: {m:?}");
        }
        if b.s.info.difficulty == Some(1.0) && a.s.keys() > 1 && a.s.keys() < 6 {
            assert_eq!(gap(&a.s), gap(&b.s) || b.s.keys() == 1, "{k}: {m:?}");
        }
    }
    println!(
        "let go: four lines, T-spins and all clears, spins, placements, skims, blows {n:?}, {same} with as many keys \
         as the best move; {hard} T-spins and all clears on offer"
    );
    assert!(n[..5].iter().all(|&x| x >= 8) && n[5] >= 1, "{n:?}");
    assert!(same >= 50 && hard >= 30, "{same} {hard}");
}

/// While the bot goes for a finishing blow nothing else is let go. At every rate 1 but that of the blows (0) it
/// plays its best at every position with a kill on; at rate 1 for the blows too what it lets go there is only ever a
/// `Missed::Finish`.
#[test]
fn a_finishing_blow_is_given_up_only_as_one() {
    let mut chances = 0;
    let (mut kills, mut finishes) = (0, 0);
    for name in ["train-b", "train-ss"] {
        let all = skimming(with(level(name), 1.0, 1, 0.8), 1.0);
        let but_blows = Profile {
            human: Some(Human {
                miss: 0.0,
                miss_four_lines: Some(1.0),
                miss_t_spin: Some(1.0),
                miss_spin: Some(1.0),
                ..all.human.unwrap()
            }),
            ..all
        };
        let (rules, obs) = blow_positions(with(level(name), 0.3, 0, 0.5), 1..9);
        let w = shipped(&rules);
        for (k, o) in obs.iter().enumerate() {
            let a = ask(&rules, w, but_blows, k as u64, o);
            if !a.s.info.kill {
                continue;
            }
            kills += 1;
            chances += a.s.info.chance.is_some() as u32;
            assert_eq!((a.played, a.s.info.missed), (a.best, None), "{name} {k}");
            let b = ask(&rules, w, all, k as u64, o);
            assert!(
                matches!(b.s.info.missed, None | Some(Missed::Finish)),
                "{name} {k}: {:?}",
                b.s.info.missed
            );
            finishes += (b.s.info.missed == Some(Missed::Finish)) as u32;
        }
    }
    println!("{kills} blows ({chances} of them chances), {finishes} let go at rate 1");
    assert!(
        kills >= 40 && chances >= 15 && finishes >= 20,
        "{kills} {chances} {finishes}"
    );
}

/// In 40 Lines no chance exists and no line is skimmed (every line counts there): a training level that would give up
/// every chance and skim wherever it can reports nothing over whole races, though it scores some chances that count
/// elsewhere and passes lines it could clear.
#[test]
fn nothing_is_a_chance_in_40_lines() {
    let rules = Arc::new(preset("40l").unwrap());
    let w = shipped(&rules);
    let p = skimming(with(level("train-b"), 1.0, 0, 0.5), 1.0);
    let (mut fours, mut others) = (0, 0);
    for seed in 1..=16 {
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let mut d = [Driver::new(
            Bot::new(Arc::clone(&rules), w, p, bot_seed(seed, 0)),
            0,
            p.pps,
        )];
        run(&mut m, &mut d, 60_000, &mut |_, _, s, r| {
            assert_eq!((s.info.chance, s.info.missed), (None, None), "{seed}");
            fours += (r.scored_lines >= 4) as u32;
            others += (scored(r) && r.scored_lines < 4) as u32;
        });
        assert!(m.finished(), "{seed}");
    }
    println!("{fours} times four lines, {others} all clears and spins that send, none a chance");
    assert!(fours + others >= 5, "{fours} {others}");
}

/// Every deviation from the search's best root is reported in `missed` and every reported miss is a deviation,
/// of the kind it says; none while danger ≥ 0.5 (emergency defence reports danger 1), with the garbage due within the
/// next two pieces counted.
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
            assert_eq!(info.chance, chance(&rules, &best.3), "{name} {k}");
            if info.danger >= 0.5 || a.ahead >= 0.5 {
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
                }
            }
        }
    }
    println!("{chances} chances given up, {placements} weaker placements, {skims} skims");
    assert!(
        chances >= 20 && placements >= 20 && skims >= 20,
        "{chances} {placements} {skims}"
    );
}

/// With `miss` 0, `skim` 0 and `mistake_every` 0 the bot plays the search's best root every time and lets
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
        taken += a.s.info.chance.is_some() as u32;
        let a = ask(&rules, w, with(base, 1.0, 0, 0.5), k as u64, o);
        let blow = a.s.info.kill || a.s.info.missed == Some(Missed::Finish) || buried(&rules, o);
        // (an open well given up before is taken)
        let well = o.well_left && a.s.info.chance == Some(Chance::FourLines);
        let alternative = (0..a.roots.len())
            .any(|i| i != a.best && a.roots[i].2.is_finite() && !is_chance(&a.roots[i].3));
        if a.s.info.danger.max(a.ahead) < 0.5 && alternative && !blow && !well {
            assert!(
                !is_chance(&a.roots[a.played].3),
                "{k}: scored a chance at miss 1"
            );
            given += a.s.info.chance.is_some() as u32;
        }
    }
    println!("{taken} chances taken at miss 0, {given} given up at miss 1");
    assert!(taken >= 20 && given >= 20, "{taken} {given}");
}

/// The observed rates match the profile: chances given up at `miss` (within 3 standard deviations; one decision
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
        // (in danger, in the middle of a kill, against an opponent already buried and at a well left before nothing is
        // drawn)
        let drawn = info.danger.max(a.ahead) < 0.5 && !info.kill && !buried(&rules, o);
        let well = o.well_left && info.chance == Some(Chance::FourLines);
        if !drawn || well || info.missed == Some(Missed::Finish) {
            continue;
        }
        if info.chance.is_some() {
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

/// At a calm move whose best clears nothing, where a line to skim exists, it is skimmed at the rate `skim`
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
            // (going for a kill or against an opponent already buried the bot skims nothing)
            let best = &all.roots[all.best].3;
            let calm = all.s.info.danger.max(all.ahead) < 0.3 && !all.s.info.kill;
            if calm && !buried(&rules, o) && best.lines == 0 && !is_chance(best) {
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

/// The lock scored a chance (`chance` on the engine's lock result).
fn scored(r: &tb_engine::game::LockResult) -> bool {
    let spin = r.scored_lines > 0 && r.spin != Spin::None && r.raw_attack.total() > 0;
    r.pc || r.scored_lines >= 4 || spin
}

/// After a given-up chance the bot does not make up for it at once: its next two pieces score a chance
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

/// Plays `m` with `ds` up to `frames`: `on_lock` sees every lock with the observation the bot answered (a seat observes
/// at one frame it is due and locks at that one or a later one).
fn play_seen(
    m: &mut Match,
    ds: &mut [Driver],
    frames: u32,
    on_lock: &mut dyn FnMut(usize, &Observation, &Suggestion, &tb_engine::game::LockResult),
) {
    // the observations whose moves wait for their frame
    let mut waiting: Vec<Option<Observation>> = vec![None; ds.len()];
    while !m.finished() && m.frame() < frames {
        let f = m.frame();
        let due = |s: usize| ds[s].due(m) == Some(f) && m.game(s).current().is_some();
        let now: Vec<_> = (0..ds.len())
            .map(|s| due(s).then(|| ds[s].observe(m)))
            .collect();
        let locks = act_due(m, ds);
        for (s, now) in now.into_iter().enumerate() {
            let Some(now) = now else { continue };
            // (garbage that came in makes the seat observe again)
            let kept = waiting[s].take().filter(|o| o.board == now.board);
            match locks.iter().find(|l| l.0 == s) {
                Some((_, sug, r)) => on_lock(s, &kept.unwrap_or(now), sug, r),
                // (a kept move the match refused: the seat observes again at the next frame)
                None if kept.is_some() => {}
                None => waiting[s] = Some(now),
            }
        }
        m.advance_to(f + 1);
    }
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
        play_seen(&mut m, &mut ds, 200_000, &mut |_, o, s, _| {
            n += 1;
            let blow = s.info.kill || s.info.missed == Some(Missed::Finish);
            if blow || n % 25 == 0 {
                out.push(o.clone());
            }
        });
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

/// The garbage pending at the only opponent already reaches their need (`Sim::need`, whichever piece they spawn next):
/// they are out without another attack.
fn buried(rules: &RuleConfig, o: &Observation) -> bool {
    let foe = &o.opponents[0];
    let spawns = if foe.hold.is_none() { 1..3 } else { 1..2 };
    foe.pending >= Sim::new(rules, o, 1, 0).need(&foe.board, &foe.queue[spawns])
}

/// An opponent whom the garbage already on its way buries is not spared (NOTES.md §3.6). At every such position of
/// whole duels a bot that would let everything go plays its best move and reports nothing; so it does at the blows it
/// holds back once as many lines as the opponent needs are pending there. One line fewer, and the opponent is spared
/// again.
#[test]
fn an_opponent_already_buried_is_not_spared() {
    let (mut met, mut blows, mut held) = (0, 0, 0);
    for (name, seeds) in [("train-c", 1..11), ("train-s", 1..11), ("train-ss", 1..6)] {
        let all = skimming(with(level(name), 1.0, 1, 0.8), 1.0);
        let (rules, obs) = blow_positions(level(name), seeds);
        let w = shipped(&rules);
        for (k, o) in obs.iter().enumerate() {
            let a = ask(&rules, w, all, k as u64, o);
            if buried(&rules, o) {
                met += 1;
                blows += a.s.info.kill as u32;
                assert_eq!((a.played, a.s.info.missed), (a.best, None), "{name} {k}");
                continue;
            }
            if a.s.info.missed != Some(Missed::Finish) {
                continue;
            }
            // the same blow with ever more garbage on its way: held back until it is not needed any more
            let mut more = o.clone();
            while !buried(&rules, &more) {
                held += 1;
                let b = ask(&rules, w, all, k as u64, &more);
                assert_eq!(
                    b.s.info.missed,
                    Some(Missed::Finish),
                    "{name} {k}: {:?}",
                    more.opponents[0].pending
                );
                more.opponents[0].pending += 1;
            }
            let b = ask(&rules, w, all, k as u64, &more);
            assert_eq!(
                (b.played, b.s.info.missed),
                (b.best, None),
                "{name} {k}: buried"
            );
            blows += b.s.info.kill as u32;
        }
    }
    println!("{met} moves against an opponent already buried, {blows} blows on that are not needed, {held} held back");
    assert!(
        met >= 30 && blows >= 30 && held >= 30,
        "{met} {blows} {held}"
    );
}

/// The rule for a finishing blow (NOTES.md §3.6) on positions of duels in which the kill check finds one. While the
/// decision to let the opponent live holds, the bot plays another move than the same bot without mistakes, and one
/// that does not send the attack that puts the opponent out as far as the observation tells: with what is pending
/// there and what the move sends in their board, the next piece still spawns. `Missed::Finish` is reported for exactly
/// these moves: not when the decision is to go for the kill, not without a blow, not in danger, not against an opponent
/// who is already buried.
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
            let calm = a.s.info.danger.max(a.ahead) < 0.5;
            let lives = blow && calm && !buried(&rules, o) && finish_missed(seed, o.pieces, 0.5);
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
        "{spared} moves let the opponent live ({sent} of them sent lines), {taken} went for the kill, {quiet} without \
         a blow"
    );
    assert!(
        spared >= 30 && taken >= 30 && quiet >= 100,
        "{spared} {taken} {quiet}"
    );
}

/// The same rule over whole duels: the last attack before a knockout never carries the report, no move goes for the
/// kill while the decision holds (an opponent already buried ends it), and the bot does not play harder to make up for
/// it: the two pieces after a blow let go score a chance no more often than any two pieces of the level, and the next
/// answer, its time included, is that of a fresh bot which has not seen what was let go. (A blow that is on is plain
/// to see, taken or not: such pieces take a little less time than the others.)
#[test]
fn an_opponent_let_live_is_not_finished_at_once() {
    /// The blow was let go, lines sent, a chance scored, time in piece times, a blow was on.
    type Lock = (bool, u32, bool, f64, bool);
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let w = shipped(&rules);
    let eval = Evaluator::new(&rules);
    let (mut knockouts, mut spared) = (0, 0);
    // after a blow let go and after any other move: moves, with a chance in the next two pieces
    let (mut n, mut chances) = ([0u32; 2], [0u32; 2]);
    // the piece after a blow let go (no blow on any more, still one on) and the twenty before it: their mean times
    let (mut times, mut pieces, mut later) = ([[0.0f64; 2]; 2], [0u32; 2], 0);
    for name in ["train-s", "train-ss"] {
        let p = level(name);
        let miss = p.human.unwrap().miss;
        let fpp = frames_per_piece(p.pps) as f64;
        for seed in 1..=36 {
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
            let mut locks: [Vec<Lock>; 2] = Default::default();
            play_seen(&mut m, &mut ds, 200_000, &mut |seat, o, s, r| {
                let l = &mut locks[seat];
                if l.last().is_some_and(|x| x.0) {
                    later += 1;
                    let fresh = Bot::new(Arc::clone(&rules), w, p, bot_seed(seed, seat))
                        .suggest(o, &mut || false);
                    assert_eq!(
                        fresh.as_ref(),
                        Some(s),
                        "{name} {seed}: after a blow let go"
                    );
                }
                let holds =
                    finish_missed(bot_seed(seed, seat), l.len() as u32, miss) && !buried(&rules, o);
                let root = State::root(o);
                let ahead = eval.danger(&w, &root, 2 * frames_per_piece(p.pps));
                assert!(
                    !(s.info.kill && holds && s.info.danger.max(ahead) < 0.5),
                    "{name} {seed}: went for the kill at piece {}",
                    l.len()
                );
                let let_go = s.info.missed == Some(Missed::Finish);
                let time = s.time.unwrap() as f64 / fpp;
                l.push((
                    let_go,
                    r.sent.total(),
                    scored(r),
                    time,
                    let_go || s.info.kill,
                ));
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
                for (i, t) in l.windows(3).enumerate() {
                    let k = !t[0].0 as usize;
                    n[k] += 1;
                    chances[k] += (t[1].2 || t[2].2) as u32;
                    if t[0].0 {
                        let before = &l[i.saturating_sub(20)..i];
                        let mean = before.iter().map(|x| x.3).sum::<f64>() / before.len() as f64;
                        let on = t[1].4 as usize;
                        pieces[on] += 1;
                        times[on][0] += t[1].3;
                        times[on][1] += mean;
                    }
                }
            }
        }
    }
    let rate = |k: usize| chances[k] as f64 / n[k] as f64;
    let time = |on: usize, k: usize| times[on][k] / pieces[on] as f64;
    println!(
        "{knockouts} knockouts, {spared} moves let the opponent live; a chance in the next two pieces {:.3} after \
         them, {:.3} else; {pieces:?} next pieces without and with a blow on took {:.2} and {:.2} piece times, the \
         twenty before them {:.2} and {:.2}; {later} next pieces as a fresh bot plays them",
        rate(0),
        rate(1),
        time(0, 0),
        time(1, 0),
        time(0, 1),
        time(1, 1)
    );
    assert!(
        knockouts == 72 && spared >= 25 && later >= 20,
        "{knockouts} {spared} {later}"
    );
    let sd = (rate(1) * (1.0 - rate(1)) / n[0] as f64).sqrt();
    assert!(
        rate(0) <= rate(1) + 3.0 * sd,
        "{:.3} {:.3}",
        rate(0),
        rate(1)
    );
    assert!(
        time(0, 0) >= 0.75 * time(0, 1),
        "{:.2} {:.2}",
        time(0, 0),
        time(0, 1)
    );
}

/// The layer compares scores only as ratios, so the weights' scale does not matter. Multiplying every evaluation
/// weight by 8 is exact in floating point (a power of two): no decision, time or key time changes. Multiplying by 10
/// rounds the last bit of every score: a near tie may flip (at most 0.5 % of the placements) and a time may round to
/// the next frame. The one exception is a position in which every move tops out (the score of a loss is a constant).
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
    let (mut events, mut flips, mut lost) = (0, 0, 0);
    for (k, o) in obs.iter().enumerate() {
        let ask_with = |w: Weights| {
            Bot::new(Arc::clone(&rules), w, p, k as u64)
                .suggest(o, &mut || false)
                .unwrap()
        };
        let (a, b, c) = (ask_with(w), ask_with(scaled(8.0)), ask_with(scaled(10.0)));
        if a.info.score < -5e6 {
            // every move tops out: the score of a loss does not scale with the weights, so the choice may differ
            lost += 1;
            continue;
        }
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
        "{events} deliberate moves, {flips} flips of {} placements at 10 x the weights; {lost} lost positions left out",
        obs.len()
    );
    assert!(events >= 10 && lost <= 10, "{events} {lost}");
    assert!(
        flips as f64 <= 0.005 * obs.len() as f64,
        "{flips} of {}",
        obs.len()
    );
}

/// A custom profile with the human layer and a misdrop chance slips at the plain flat rate (no difficulty or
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
