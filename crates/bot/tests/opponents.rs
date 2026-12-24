//! Opponent-aware logic (NOTES.md §3.5) on constructed positions: the kill check (lethal spike taken, B2B
//! kept otherwise, opponent defence, per-lock cap), emergency defence, and target selection.
mod common;

use std::sync::Arc;

use common::{game_with, play};
use tb_bot::{Bot, Observation, OpponentView, Profile, Profiles, Suggestion, Weights};
use tb_engine::config::{Ramp, RuleConfig};
use tb_engine::game::Game;
use tb_engine::{Board, Piece};

const FRAME: u32 = 100;

/// The "max" level with a node budget and no difficulty noise (kill logic on).
fn exact(nodes: u32) -> Profile {
    Profile {
        nodes,
        ..*Profiles::builtin().get("max").unwrap()
    }
}

/// `rows` rows full except the right column, on a 10 × 20 field.
fn well(rows: usize) -> Board {
    Board::from_strings(&vec!["XXXXXXXXX."; rows])
}

fn opponent(board: Board, queue: &[Piece], pending: u32, targets_me: bool) -> OpponentView {
    OpponentView {
        seat: 0,
        board,
        hold: None,
        queue: queue.to_vec(),
        b2b: -1,
        combo: -1,
        pending,
        alive: true,
        targets_me,
        pps: 3.0,
        altitude: 0.0,
    }
}

/// Only O pieces: nothing fits a one-wide well, so the opponent cannot clear.
const OS: [Piece; 6] = [Piece::O; 6];

/// Our side: three rows with a well and the I in play (no other I among the previews: it is the first piece of the
/// bag), a live B2B chain. The I in the well is a triple: 2 lines sent, the chain broken.
fn triple_position(rules: &Arc<RuleConfig>) -> Game {
    game_with(rules, well(3), &[Piece::I])
}

fn suggest_vs(
    rules: &Arc<RuleConfig>,
    g: &Game,
    profile: Profile,
    opponents: Vec<OpponentView>,
) -> Suggestion {
    suggest_vs_with(rules, g, profile, opponents, Weights::default())
}

fn suggest_vs_with(
    rules: &Arc<RuleConfig>,
    g: &Game,
    profile: Profile,
    opponents: Vec<OpponentView>,
    w: Weights,
) -> Suggestion {
    let mut obs = Observation::from_game(g, FRAME, opponents);
    obs.b2b = 2;
    obs.targeted_by = 1;
    Bot::new(Arc::clone(rules), w, profile, 1)
        .suggest(&obs, &mut || false)
        .unwrap()
}

/// `kill_margin` is the lines a lethal spike must send beyond the need: the triple's spike (2 lines over 2 on the
/// meter against a need of 3) is lethal at margin 1, not at margin 2.
#[test]
fn the_kill_margin_decides_the_lethal_spike() {
    let rules = Arc::new(RuleConfig::default());
    let g = triple_position(&rules);
    let opp = || vec![opponent(well(19), &OS, 2, true)];
    for (margin, kill) in [(0.0, true), (1.0, true), (2.0, false)] {
        let w = Weights {
            kill_margin: margin,
            ..Weights::default()
        };
        let s = suggest_vs_with(&rules, &g, exact(10_000), opp(), w);
        assert_eq!(s.info.kill, kill, "kill_margin {margin}: {:?}", s.info);
    }
}

/// `kill_margin_far` replaces `kill_margin` when the need exceeds the per-lock entry cap (2 here, need 3): the
/// default 4 refuses the triple's spike, 1 or less takes it; `kill_margin` no longer matters.
#[test]
fn the_far_margin_applies_beyond_the_entry_cap() {
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(2.0);
    let rules = Arc::new(r);
    let g = triple_position(&rules);
    let opp = || vec![opponent(well(19), &OS, 2, true)];
    for (far, near, kill) in [
        (4.0, 0.0, false),
        (1.0, 9.0, true),
        (0.0, 1.0, true),
        (2.0, 0.0, false),
    ] {
        let w = Weights {
            kill_margin_far: far,
            kill_margin: near,
            ..Weights::default()
        };
        let s = suggest_vs_with(&rules, &g, exact(10_000), opp(), w);
        assert_eq!(s.info.kill, kill, "far {far} near {near}: {:?}", s.info);
    }
}

#[test]
fn takes_a_lethal_spike() {
    let rules = Arc::new(RuleConfig::default());
    let mut g = triple_position(&rules);
    // 19 rows: 3 garbage lines block their O spawn; 2 are on their meter, our triple sends the rest + margin 1.
    let opp = opponent(well(19), &OS, 2, true);
    let s = suggest_vs(&rules, &g, exact(10_000), vec![opp]);
    assert!(s.info.kill, "{:?}", s.info);
    assert!(s.info.spike >= 2, "{:?}", s.info);
    assert_eq!(s.target, Some(0));
    let l = play(&mut g, &s, FRAME);
    assert_eq!((l.piece, l.lines), (Piece::I, 3), "{l:?}");
}

/// `train-s` with `miss`, 10 000 nodes, no weaker placements and no skims.
fn sparing(miss: f32) -> Profile {
    let base = *Profiles::builtin().get("train-s").unwrap();
    Profile {
        nodes: 10_000,
        human: Some(tb_bot::Human {
            miss,
            mistake_every: 0,
            skim: 0.0,
            ..base.human.unwrap()
        }),
        ..base
    }
}

/// A3.2: a training level lets the same lethal spike go with probability `miss`: it plays another move than the triple,
/// one that sends nothing here, and `SearchInfo::missed` says so; at `miss` 0 it takes the blow like any level with kill
/// logic.
#[test]
fn a_training_level_may_let_a_finishing_blow_go() {
    let rules = Arc::new(RuleConfig::default());
    let g = triple_position(&rules);
    let opp = || vec![opponent(well(19), &OS, 2, true)];
    let taken = suggest_vs(&rules, &g, sparing(0.0), opp());
    assert!(
        taken.info.kill && taken.info.missed.is_none(),
        "{:?}",
        taken.info
    );
    let l = play(&mut g.clone(), &taken, FRAME);
    assert_eq!((l.piece, l.lines), (Piece::I, 3), "{l:?}");
    let s = suggest_vs(&rules, &g, sparing(1.0), opp());
    assert!(!s.info.kill, "{:?}", s.info);
    assert_eq!(s.info.missed, Some(tb_bot::Missed::Finish));
    // L6: a blow is plain to see, and the bot takes as long for it either way
    assert!(s.info.difficulty < Some(1.0), "{:?}", s.info);
    assert_eq!(s.info.difficulty, taken.info.difficulty);
    assert_eq!(s.target, Some(0), "the target is still chosen");
    let l = play(&mut g.clone(), &s, FRAME);
    assert_eq!((l.lines, l.raw_attack.total()), (0, 0), "{l:?}");
}

/// A move that would finish the opponent as well is no way to let them live: in a combo every single sends lines, one
/// line is enough here, and the O and (through hold) the L clear one each. The bot clears nothing.
#[test]
fn a_spared_opponent_is_not_finished_by_another_move() {
    let rules = Arc::new(RuleConfig::default());
    let g = game_with(
        &rules,
        Board::from_strings(&["XXXXXXXX.."]),
        &[Piece::O, Piece::L],
    );
    let mut obs = Observation::from_game(&g, FRAME, vec![opponent(well(19), &OS, 2, true)]);
    obs.combo = 6;
    obs.targeted_by = 1;
    let mut bot = Bot::new(Arc::clone(&rules), Weights::default(), sparing(1.0), 1);
    let s = bot.suggest(&obs, &mut || false).unwrap();
    assert_eq!(s.info.missed, Some(tb_bot::Missed::Finish), "{:?}", s.info);
    let sim = tb_bot::Sim::new(&rules, &obs, 20, 0);
    let root = tb_bot::State::root(&obs);
    let sends = |hold: bool, p| sim.advance(&root, p, hold.then_some(Piece::O)).1.attack();
    let finishing: Vec<Piece> = bot
        .last_search()
        .roots
        .iter()
        .filter(|r| sends(r.hold, r.placement) > 0)
        .map(|r| r.placement.state.piece)
        .collect();
    assert!(
        finishing.contains(&Piece::O) && finishing.contains(&Piece::L),
        "{finishing:?}"
    );
    assert_eq!(sends(s.hold, s.placement), 0);
}

/// No other move exists: under 20G without hold the O falls into a pit four rows deep, and its double is the blow. A
/// bot that would let the opponent live then plays its best and reports nothing.
#[test]
fn the_only_move_is_played_even_if_it_finishes() {
    let rules = Arc::new(RuleConfig {
        hold: false,
        ..RuleConfig::default()
    });
    let pit = Board::from_strings(&["XXXX..XXXX"; 4]);
    let g = game_with(&rules, pit, &[Piece::O]);
    let mut obs = Observation::from_game(&g, FRAME, vec![opponent(well(19), &OS, 3, true)]);
    obs.twenty_g = true;
    obs.targeted_by = 1;
    let w = Weights {
        kill_margin: 0.0,
        ..Weights::default()
    };
    let ask = |miss| {
        let mut bot = Bot::new(Arc::clone(&rules), w, sparing(miss), 1);
        let s = bot.suggest(&obs, &mut || false).unwrap();
        assert_eq!(bot.last_search().roots.len(), 1, "one placement");
        s
    };
    let (free, only) = (ask(0.0), ask(1.0));
    assert!(free.info.kill, "{:?}", free.info);
    assert_eq!(only, free);
    assert_eq!(only.info.missed, None);
}

/// The same lethal spike with our own stack at 17 of 20 rows (above `kill_safe_height`): no kill mode, the target
/// is still chosen. With the threshold raised to the whole field the kill is taken again.
#[test]
fn no_kill_above_our_safety_threshold() {
    let rules = Arc::new(RuleConfig::default());
    let mut rows = vec!["XXXXXXXX.."; 14];
    rows.extend(["XXXXXXXXX."; 3]);
    let g = game_with(&rules, Board::from_strings(&rows), &[Piece::I]);
    let opp = || opponent(well(19), &OS, 2, true);
    let s = suggest_vs(&rules, &g, exact(10_000), vec![opp()]);
    assert!(!s.info.kill, "{:?}", s.info);
    assert_eq!(s.info.spike, 0, "{:?}", s.info);
    assert_eq!(s.target, Some(0));
    let mut obs = Observation::from_game(&g, FRAME, vec![opp()]);
    obs.b2b = 2;
    obs.targeted_by = 1;
    let w = Weights {
        kill_safe_height: 1.0,
        ..Weights::default()
    };
    let s = Bot::new(Arc::clone(&rules), w, exact(10_000), 1)
        .suggest(&obs, &mut || false)
        .unwrap();
    assert!(s.info.kill, "{:?}", s.info);
}

#[test]
fn tiny_budgets_are_not_exceeded() {
    // An opponent already dead on inflight alone (threshold below 0) would get a defence beam; with budgets below
    // one pre-pass share there is no budget for it, and the search must still spend at most `nodes` evaluations.
    let rules = Arc::new(RuleConfig::default());
    let g = triple_position(&rules);
    let mut queue = OS;
    queue[0] = Piece::I;
    for nodes in 1..=12 {
        let s = suggest_vs(
            &rules,
            &g,
            exact(nodes),
            vec![opponent(well(19), &queue, 12, true)],
        );
        assert!(s.info.nodes <= nodes as u64, "{nodes}: {:?}", s.info);
    }
}

#[test]
fn unknown_next_piece_needs_every_spawn_blocked() {
    // Their column 6 stands 16 high: 6 more lines block an I spawn, every other piece needs 22. With 7 lines on their
    // meter the kill is certain only when the I is known to come next.
    let rules = Arc::new(RuleConfig::default());
    let tower = Board::from_strings(&["......X..."; 16]);
    for (queue, lethal) in [
        (&[Piece::O, Piece::I][..], true),
        (&[Piece::O][..], false),
        (&[Piece::O, Piece::O][..], false),
    ] {
        let g = triple_position(&rules);
        let s = suggest_vs(
            &rules,
            &g,
            exact(10_000),
            vec![opponent(tower.clone(), queue, 7, true)],
        );
        assert_eq!(s.info.kill, lethal, "{queue:?}: {:?}", s.info);
    }
}

#[test]
fn keeps_b2b_when_not_lethal() {
    let rules = Arc::new(RuleConfig::default());
    // Out of reach (need 14 > kill_reach), or kill logic off: no kill mode, the I does not break the chain.
    let cases = [
        (opponent(well(8), &OS, 2, true), exact(10_000)),
        (
            opponent(well(19), &OS, 2, true),
            Profile {
                kill_logic: false,
                ..exact(10_000)
            },
        ),
    ];
    for (i, (opp, profile)) in cases.into_iter().enumerate() {
        let mut g = triple_position(&rules);
        let s = suggest_vs(&rules, &g, profile, vec![opp]);
        assert!(!s.info.kill && s.info.spike == 0, "case {i}: {:?}", s.info);
        let l = play(&mut g, &s, FRAME);
        assert_eq!(l.lines, 0, "case {i}: {l:?}");
    }
}

#[test]
fn no_kill_when_the_opponent_can_cancel() {
    let rules = Arc::new(RuleConfig::default());
    let mut g = triple_position(&rules);
    // Same board, but their I is in play: a quad cancels our triple and their meter.
    let mut queue = OS;
    queue[0] = Piece::I;
    let s = suggest_vs(
        &rules,
        &g,
        exact(10_000),
        vec![opponent(well(19), &queue, 2, true)],
    );
    assert!(!s.info.kill && s.info.spike >= 2, "{:?}", s.info);
    assert_eq!(s.target, Some(0));
    assert_eq!(play(&mut g, &s, FRAME).lines, 0);
}

#[test]
fn no_kill_when_the_cap_lets_too_few_lines_in() {
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(2.0);
    let rules = Arc::new(r);
    let mut g = triple_position(&rules);
    // They need 3 lines but only 2 enter per lock: the far margin applies and the triple is not enough.
    let s = suggest_vs(
        &rules,
        &g,
        exact(10_000),
        vec![opponent(well(19), &OS, 2, true)],
    );
    assert!(!s.info.kill, "{:?}", s.info);
    assert_eq!(play(&mut g, &s, FRAME).lines, 0);
}

/// Weights whose danger ramp never fires and that value T-spin setups very highly: only the emergency trigger can
/// put the bot into defence.
fn setup_lover(emergency_pieces: f32) -> Weights {
    Weights {
        safe_height: 5.0,
        tsd: 30.0,
        tst: 30.0,
        emergency_pieces,
        ..Weights::default()
    }
}

#[test]
fn emergency_defence_cancels_instead_of_building() {
    let rules = Arc::new(RuleConfig::default());
    // 14 rows with a well: their 10 active lines enter 8 per lock, and 8 block our spawn. Building with the T (or
    // anything but the I in the well) dies; hold the T and quad: 4 cancelled and 4 more for free in the opener phase,
    // 2 left, 4 rows lower.
    let mut g = game_with(&rules, well(14), &[Piece::T, Piece::I]);
    g.receive_garbage(10, 1, 0);
    let obs = Observation::from_game(&g, FRAME, Vec::new());
    let s = Bot::new(Arc::clone(&rules), setup_lover(3.0), exact(10_000), 1)
        .suggest(&obs, &mut || false)
        .unwrap();
    assert_eq!(s.info.danger, 1.0, "{:?}", s.info);
    let l = play(&mut g, &s, FRAME);
    assert!(
        l.piece == Piece::I && l.lines == 4 && l.cancelled == 8 && !g.is_dead(),
        "{l:?}"
    );
}

#[test]
fn emergency_counts_the_per_lock_cap() {
    let rules = Arc::new(RuleConfig::default());
    // 13 rows: 9 lines block the spawn; 10 active lines enter 8 + 2, so it takes two locks that clear nothing.
    let mut g = game_with(&rules, well(13), &[Piece::T, Piece::I]);
    g.receive_garbage(10, 1, 0);
    let obs = Observation::from_game(&g, FRAME, Vec::new());
    for (locks, danger) in [(0.0, 0.0), (1.0, 0.0), (2.0, 1.0), (3.0, 1.0)] {
        let s = Bot::new(Arc::clone(&rules), setup_lover(locks), exact(2_000), 1)
            .suggest(&obs, &mut || false)
            .unwrap();
        assert_eq!(s.info.danger, danger, "emergency_pieces {locks}");
    }
}

/// Target chosen by a bot that keeps its hysteresis between the calls.
fn targets(rules: &Arc<RuleConfig>, calls: Vec<Vec<OpponentView>>) -> Vec<Option<usize>> {
    targets_with(rules, calls, Weights::default())
}

fn targets_with(
    rules: &Arc<RuleConfig>,
    calls: Vec<Vec<OpponentView>>,
    w: Weights,
) -> Vec<Option<usize>> {
    let g = game_with(rules, well(3), &[]);
    let mut bot = Bot::new(Arc::clone(rules), w, exact(2_000), 1);
    calls
        .into_iter()
        .map(|opps| {
            let obs = Observation::from_game(&g, FRAME, opps);
            bot.suggest(&obs, &mut || false).unwrap().target
        })
        .collect()
}

#[test]
fn target_prefers_the_highest_kill_score() {
    let rules = Arc::new(RuleConfig::default());
    let g = triple_position(&rules);
    // Both are lethal for the triple; the second has more on its meter (higher kill score).
    let opps = vec![
        opponent(well(8), &OS, 0, true),
        opponent(well(19), &OS, 2, false),
        opponent(well(19), &OS, 4, false),
    ];
    let s = suggest_vs(&rules, &g, exact(10_000), opps);
    assert!(s.info.kill);
    assert_eq!(s.target, Some(2));
}

#[test]
fn target_prefers_players_targeting_us_then_the_highest_stack() {
    let rules = Arc::new(RuleConfig::default());
    let t = targets(
        &rules,
        vec![
            vec![
                opponent(well(12), &OS, 0, false),
                opponent(well(4), &OS, 0, true),
            ],
            vec![
                opponent(well(4), &OS, 0, false),
                opponent(well(12), &OS, 0, false),
                opponent(well(6), &OS, 0, false),
            ],
        ],
    );
    assert_eq!(t, [Some(1), Some(1)]);
}

#[test]
fn target_hysteresis_and_reset() {
    let rules = Arc::new(RuleConfig::default());
    let two = |a, b| {
        vec![
            opponent(well(a), &OS, 0, false),
            opponent(well(b), &OS, 0, false),
        ]
    };
    let mut three = two(11, 12);
    three.push(opponent(well(2), &OS, 0, false));
    let t = targets(
        &rules,
        vec![
            two(10, 11), // highest stack
            two(12, 11), // within the hysteresis bonus (2 rows): kept
            two(14, 11), // beyond it: switch
            two(11, 12), // kept again
            three,       // a new opponent set: no bonus for the old target
        ],
    );
    assert_eq!(t, [Some(1), Some(1), Some(0), Some(0), Some(1)]);
    let t = targets(&rules, vec![two(11, 12), two(12, 11)]);
    assert_eq!(t, [Some(1), Some(1)]);
    // the bonus is `target_hysteresis` rows: without it the higher stack wins at once, with 4 a 3-row lead is kept
    let calls = || vec![two(11, 12), two(12, 11), two(14, 11)];
    let w = |h| Weights {
        target_hysteresis: h,
        ..Weights::default()
    };
    assert_eq!(
        targets_with(&rules, calls(), w(0.0)),
        [Some(1), Some(0), Some(0)]
    );
    assert_eq!(
        targets_with(&rules, calls(), w(4.0)),
        [Some(1), Some(1), Some(1)]
    );
}

#[test]
fn dead_opponents_are_ignored() {
    let rules = Arc::new(RuleConfig::default());
    let g = triple_position(&rules);
    let mut dead = opponent(well(19), &OS, 4, true);
    dead.alive = false;
    let s = suggest_vs(
        &rules,
        &g,
        exact(10_000),
        vec![dead.clone(), opponent(well(5), &OS, 0, false)],
    );
    assert_eq!(s.target, Some(1));
    assert!(!s.info.kill);
    let s = suggest_vs(&rules, &g, exact(10_000), vec![dead]);
    assert_eq!((s.target, s.info.kill), (None, false));
}

#[test]
fn highest_stack_among_three_or_more_plays_safe() {
    let rules = Arc::new(RuleConfig::default());
    let g = game_with(&rules, well(3), &[Piece::I]);
    let danger = |opps: Vec<OpponentView>| suggest_vs(&rules, &g, exact(2_000), opps).info.danger;
    let low = || opponent(well(2), &OS, 0, false);
    // Our 3 rows are far below the danger threshold: danger 0 unless we are the highest of three or more players.
    assert_eq!(danger(vec![low(), low()]), Weights::default().magnet);
    assert_eq!(
        danger(vec![low(), opponent(well(3), &OS, 0, false)]),
        Weights::default().magnet
    );
    assert_eq!(danger(vec![low(), opponent(well(4), &OS, 0, false)]), 0.0);
    assert_eq!(danger(vec![low()]), 0.0, "1v1");
    let mut dead = opponent(well(4), &OS, 0, false);
    dead.alive = false;
    assert_eq!(danger(vec![low(), dead]), 0.0, "one living opponent");
}
