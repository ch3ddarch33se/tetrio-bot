//! `Bot::suggest` and the search (NOTES.md §3.2): determinism, node budget, legality of every
//! suggestion on a real `Game`, forced tactics, the hold cursor, and the difficulty layer.
mod common;

use std::sync::Arc;

use common::{board_from_rows, game_before_i5, game_with, play, random_rows, twenty_g, Rng};
use tb_bot::sim::lock_frame;
use tb_bot::{Bot, Observation, Profile, Profiles, Sim, State, Suggestion, Weights};
use tb_engine::config::*;
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::{Board, Piece, PieceState, Spin};

/// Frames per lock used by the tests' games.
const FPP: u32 = 20;

/// The "max" level with a node budget and no difficulty noise.
fn exact(nodes: u32) -> Profile {
    Profile {
        nodes,
        ..*Profiles::builtin().get("max").unwrap()
    }
}

fn level(name: &str, nodes: u32) -> Profile {
    let p = *Profiles::builtin().get(name).unwrap();
    Profile {
        nodes: if p.nodes == 0 { nodes } else { p.nodes },
        ..p
    }
}

fn bot(rules: &Arc<RuleConfig>, profile: Profile, seed: u64) -> Bot {
    Bot::new(Arc::clone(rules), Weights::default(), profile, seed)
}

fn suggest(bot: &mut Bot, game: &Game) -> Option<Suggestion> {
    let obs = Observation::from_game(game, game.pieces() * FPP, Vec::new());
    bot.suggest(&obs, &mut || false)
}

/// Random mid-game position: random rows, a random seed, sometimes pending garbage and a held piece.
fn random_position(rng: &mut Rng, rules: &Arc<RuleConfig>) -> Game {
    let mut g = random_board(rng, rules);
    if rng.chance(0.3) {
        g.receive_garbage(1 + rng.below(5) as u16, 0, 0);
    }
    g
}

/// Random rows, a random seed, sometimes a held piece.
fn random_board(rng: &mut Rng, rules: &Arc<RuleConfig>) -> Game {
    let w = rules.board_width as usize;
    let rows = random_rows(rng, w, (rules.board_height as usize / 2).max(2));
    let mut g = Game::new(Arc::clone(rules), rng.next() as u32);
    g.set_board(board_from_rows(
        rules.board_width,
        rules.board_height,
        &rows,
    ));
    if rules.hold && rng.chance(0.5) {
        g.hold();
    }
    g
}

#[test]
fn determinism() {
    let mut rng = Rng::new(7);
    let rules = Arc::new(RuleConfig::default());
    let profile = exact(2_000);
    for i in 0..200 {
        let g = random_position(&mut rng, &rules);
        let obs = Observation::from_game(&g, 100 + i, Vec::new());
        let mut a = bot(&rules, profile, i as u64);
        let mut b = bot(&rules, profile, i as u64);
        let sa = a.suggest(&obs, &mut || false);
        assert_eq!(sa, b.suggest(&obs, &mut || false), "position {i}");
        // A suggestion does not depend on earlier calls.
        assert_eq!(sa, a.suggest(&obs, &mut || false), "position {i}, repeated");
        assert!(sa.is_some());
    }
}

#[test]
fn node_budget_is_exact_and_never_exceeded() {
    let rules = Arc::new(RuleConfig::default());
    let mut rng = Rng::new(3);
    for k in 0..6 {
        // A full hold slot: every ply uses one piece, so the last deterministic layer is not cut short by nodes
        // that ran out of known pieces (with an empty slot those leave too few nodes to spend the budget on).
        let mut g = random_position(&mut rng, &rules);
        if g.hold_piece().is_none() {
            g.hold();
        }
        for nodes in [1, 37, 500, 4_000, 30_000] {
            for speculate in [false, true] {
                let p = Profile {
                    speculate,
                    ..exact(nodes)
                };
                let s = suggest(&mut bot(&rules, p, k), &g).unwrap();
                assert_eq!(
                    s.info.nodes, nodes as u64,
                    "position {k}, {nodes} nodes, speculate {speculate}"
                );
            }
        }
    }
    // A tree smaller than the budget: 4 wide, no previews, no hold.
    let small = Arc::new(RuleConfig {
        board_width: 4,
        next_count: 1,
        hold: false,
        ..RuleConfig::default()
    });
    let g = Game::new(Arc::clone(&small), 5);
    let mut obs = Observation::from_game(&g, 0, Vec::new());
    obs.queue.clear();
    let s = bot(&small, exact(1_000_000), 1)
        .suggest(&obs, &mut || false)
        .unwrap();
    assert!(s.info.nodes > 0 && s.info.nodes < 1_000, "{}", s.info.nodes);
}

#[test]
fn time_bound_search_stops_when_told() {
    let rules = Arc::new(RuleConfig::default());
    let mut g = Game::new(Arc::clone(&rules), 9);
    let mut b = bot(&rules, exact(0), 1);
    let mut first = bot(&rules, exact(2_000), 1);
    for budget_polls in [0, 1, 5, 40] {
        let mut polls = 0;
        let obs = Observation::from_game(&g, 0, Vec::new());
        let s = b
            .suggest(&obs, &mut || {
                polls += 1;
                polls > budget_polls
            })
            .unwrap();
        // The first pass (2 000 nodes) stops only at a poll (every 64 expansions on this board) after the root
        // expansion; when it completes and there is no time left, its result is the answer.
        let f = first.suggest(&obs, &mut || false).unwrap();
        if budget_polls == 0 {
            assert!(s.info.nodes <= f.info.nodes);
            if s.info.nodes == f.info.nodes {
                assert_eq!(s, f);
            }
        } else {
            assert!(s.info.nodes >= f.info.nodes);
        }
        play(&mut g, &s, 0);
    }
}

/// A time-bound search out of time from the start still answers, after about one expansion past the root, on the
/// tallest matrix (44 rows, where every expansion is polled) with opponents (the kill pre-pass is clocked too). It
/// used to complete a 2 000-node first pass and 4 000-node pre-pass beams whatever the clock said.
#[test]
fn a_time_bound_search_out_of_time_answers_after_the_root() {
    use tb_engine::versus::Match;
    for (width, seats, preset_name) in [(24, 2, "tetra-league-s2"), (10, 4, "royale")] {
        let mut r = preset(preset_name).unwrap();
        r.board_width = width;
        r.board_height = 44;
        r.garbage.hole_size = 1;
        let rules = Arc::new(r);
        let mut m = Match::new(Arc::clone(&rules), seats, 3);
        // a few frames in, every seat with a piece
        m.advance_to(10);
        let obs = Observation::from_match(&m, 0);
        let mut b = bot(&rules, Profiles::builtin().get("max").copied().unwrap(), 1);
        let s = b.suggest(&obs, &mut || true).expect("a move");
        // (a complete first pass is 2 000 nodes; the root and one more expansion are a few hundred here)
        assert!(
            s.info.nodes < 1_000,
            "{preset_name} {width}x44: {} nodes",
            s.info.nodes
        );
        // the answer is legal on the real game
        let mut g = m.game(0).clone();
        play(&mut g, &s, 0);
    }
}

/// With an empty hold slot and a short known sequence the first 2 000-node pass covers the deterministic tree, which
/// never "saturates"; the time-bound search must still go on to the passes with the bag tail (8 000 nodes and up) while
/// there is time (it used to stop after the first pass).
#[test]
fn time_bound_search_continues_with_an_empty_hold_slot() {
    let rules = Arc::new(RuleConfig::default());
    for (seed, previews) in (1..6).zip([5, 3, 2, 1, 0]) {
        let g = Game::new(Arc::clone(&rules), seed);
        assert!(g.hold_piece().is_none());
        let mut obs = Observation::from_game(&g, 0, Vec::new());
        obs.queue.truncate(previews);
        let mut polls = 0;
        let timed = bot(&rules, exact(0), 1)
            .suggest(&obs, &mut || {
                polls += 1;
                polls > 400
            })
            .unwrap();
        let tail_pass = bot(&rules, exact(8_000), 1)
            .suggest(&obs, &mut || false)
            .unwrap();
        assert!(
            timed.info.nodes >= tail_pass.info.nodes,
            "{previews} previews: {} nodes, one 8 000-node pass uses {}",
            timed.info.nodes,
            tail_pass.info.nodes
        );
    }
}

/// After a time-bound search ran out of time, the next one skips the doubling: its second pass fills 60% of the child
/// evaluations that search made. Given as much time (polls) again, it answers as one pass of that size. With less
/// time, the estimate falls at once to what the shorter search made.
#[test]
fn time_bound_search_sizes_its_second_pass_from_the_last_one() {
    let rules = Arc::new(RuleConfig::default());
    let g = Game::new(Arc::clone(&rules), 3);
    let obs = Observation::from_game(&g, 0, Vec::new());
    let polls = |n: u32| {
        let mut k = 0;
        move || {
            k += 1;
            k > n
        }
    };
    let mut timed = bot(&rules, exact(0), 1);
    let first = timed.suggest(&obs, &mut polls(30)).unwrap();
    let pass = (first.info.nodes as f64 * 0.6) as u32 - 2_000;
    assert!(pass > 16_000, "{}", first.info.nodes);
    let second = timed.suggest(&obs, &mut polls(30)).unwrap();
    let one = bot(&rules, exact(pass), 1)
        .suggest(&obs, &mut || false)
        .unwrap();
    let answer = |s: &Suggestion| (s.hold, s.placement, s.info.score, s.info.pv.clone());
    assert_eq!(answer(&second), answer(&one));
    assert!(second.info.nodes > 2_000 + pass as u64);

    let short = timed.suggest(&obs, &mut polls(10)).unwrap();
    assert!(short.info.nodes < first.info.nodes);
    let pass = (short.info.nodes as f64 * 0.6) as u32 - 2_000;
    let third = timed.suggest(&obs, &mut polls(10)).unwrap();
    let one = bot(&rules, exact(pass), 1)
        .suggest(&obs, &mut || false)
        .unwrap();
    assert_eq!(answer(&third), answer(&one));
}

/// Rule sets for the legality test.
fn legality_configs() -> Vec<(&'static str, RuleConfig)> {
    let base = RuleConfig::default();
    vec![
        ("custom", base.clone()),
        (
            "no hold",
            RuleConfig {
                hold: false,
                ..base.clone()
            },
        ),
        (
            "no 180",
            RuleConfig {
                allow_180: false,
                ..base.clone()
            },
        ),
        (
            "infinite hold",
            RuleConfig {
                infinite_hold: true,
                ..base.clone()
            },
        ),
        (
            "20G",
            RuleConfig {
                gravity: Ramp::constant(30.0),
                ..base.clone()
            },
        ),
        (
            "tiny 5x8",
            RuleConfig {
                board_width: 5,
                board_height: 8,
                ..base.clone()
            },
        ),
        ("classic (no hard drop, NRS)", preset("classic").unwrap()),
        ("arcade (ARS)", preset("arcade").unwrap()),
        ("4wide (handheld)", preset("4wide").unwrap()),
        ("tetra-league-s2", preset("tetra-league-s2").unwrap()),
    ]
}

#[test]
fn every_suggestion_is_legal() {
    let mut rng = Rng::new(11);
    let mut positions = 0;
    for (ci, (name, rules)) in legality_configs().into_iter().enumerate() {
        let rules = Arc::new(rules);
        let mut game = Game::new(Arc::clone(&rules), ci as u32 + 1);
        for k in 0..50u32 {
            // Vary the profile: spins off, misdrops and finesse errors exercise the other input paths.
            let profile = Profile {
                spins: k % 3 != 0,
                misdrop: if k % 4 == 1 { 0.5 } else { 0.0 },
                finesse_error: if k % 5 == 2 { 1.0 } else { 0.0 },
                ..exact(600)
            };
            if k % 6 == 3 {
                game.receive_garbage(1 + rng.below(4) as u16, 0, game.pieces() * FPP);
            }
            // the next lock: one piece every FPP frames, after the spawn (ARE); a new game after a top out
            let frame = loop {
                if game.outcome().is_some() || game.is_paused() {
                    game = Game::new(Arc::clone(&rules), rng.next() as u32);
                }
                let mut frame = game.pieces() * FPP;
                if let Some(spawn) = game.spawn_frame() {
                    frame = frame.max(spawn + 1);
                }
                game.advance_to(lock_frame(&rules, frame));
                if game.current().is_some() {
                    break frame;
                }
            };
            let obs = Observation::from_game(&game, frame, Vec::new());
            let s = bot(&rules, profile, k as u64).suggest(&obs, &mut || false);
            let mut moves = Vec::new();
            let opts = GenOpts {
                twenty_g: obs.twenty_g,
                no_soft_drop: !profile.spins,
            };
            generate(
                game.board(),
                &rules,
                game.current().unwrap(),
                opts,
                &mut moves,
            );
            let s = s.unwrap_or_else(|| panic!("{name}: None with {} placements", moves.len()));
            if s.hold {
                assert!(rules.hold && obs.can_hold, "{name}: hold not allowed");
            }
            play(&mut game, &s, frame);
            positions += 1;
        }
    }
    assert!(positions >= 500);
}

/// The I5 flows through the search wherever it is: next in the queue, in play, in the hold slot (held in), and
/// in Quick Play with All-Spin (its spins score) and All-Spin reversed (its clears score as singles). Every
/// suggestion is a movegen placement whose inputs replay to it.
#[test]
fn suggestions_with_the_i5_are_legal() {
    let mut rng = Rng::new(5);
    let (mut locks, mut i5_locks, mut held_i5) = (0, 0, 0);
    for mods in [
        &[][..],
        &[ZenithMod::AllSpin],
        &[ZenithMod::AllSpinReversed],
    ] {
        let (before, f0) = game_before_i5(mods);
        let rules = Arc::new(before.rules().clone());
        for k in 0..12u32 {
            let mut game = before.clone();
            let rows = random_rows(&mut rng, 10, 3 + k as usize % 8);
            game.set_board(board_from_rows(10, 20, &rows));
            let profile = Profile {
                spins: k % 2 == 0,
                ..exact(1500)
            };
            let mut frame = f0;
            for _ in 0..3 {
                if k % 3 == 1 && game.current().unwrap().piece == Piece::I5 {
                    assert!(game.hold(), "the I5 goes into hold");
                    held_i5 += 1;
                }
                let obs = Observation::from_game(&game, frame, Vec::new());
                let s = bot(&rules, profile, k as u64)
                    .suggest(&obs, &mut || false)
                    .expect("a legal placement");
                let r = play(&mut game, &s, frame);
                locks += 1;
                i5_locks += (r.piece == Piece::I5) as usize;
                if game.outcome().is_some() {
                    break;
                }
                frame += FPP;
                if let Some(spawn) = game.spawn_frame() {
                    frame = frame.max(spawn + 1);
                }
                game.advance_to(lock_frame(&rules, frame));
            }
        }
    }
    assert!(
        locks >= 90 && i5_locks >= 20 && held_i5 >= 5,
        "{locks} locks, {i5_locks} I5 locks, {held_i5} I5 holds"
    );
}

#[test]
fn none_only_without_a_legal_placement() {
    let rules = Arc::new(RuleConfig::default());
    let g = Game::new(Arc::clone(&rules), 1);
    let mut obs = Observation::from_game(&g, 0, Vec::new());
    // Fill the spawn area: the current piece collides; with the hold also blocked there is nothing to play.
    let mut board = obs.board;
    for y in 20..26 {
        board.place(&[(0, 0), (1, 0), (2, 0), (3, 0)], 3, y);
    }
    obs.board = board;
    let mut b = bot(&rules, exact(1_000), 1);
    assert!(b.suggest(&obs, &mut || false).is_none());
    obs.can_hold = false;
    assert!(b.suggest(&obs, &mut || false).is_none());
    // One open spot is enough.
    obs.board = Board::new(10, 20);
    assert!(b.suggest(&obs, &mut || false).is_some());
}

/// Plays up to `n` suggestions; returns every lock result.
fn play_n(game: &mut Game, b: &mut Bot, n: usize) -> Vec<tb_engine::game::LockResult> {
    let mut out = Vec::new();
    for _ in 0..n {
        if game.is_dead() {
            break;
        }
        let frame = game.pieces() * FPP;
        let s = suggest(b, game).unwrap();
        out.push(play(game, &s, frame));
    }
    out
}

#[test]
fn finds_a_ready_tsd_with_the_t_next() {
    let rules = Arc::new(RuleConfig::default());
    let board = Board::from_strings(&["XXX.......", "XX...XXXXX", "XXX.XXXXXX"]);
    for first in [Piece::O, Piece::S, Piece::L] {
        let mut g = game_with(&rules, board.clone(), &[first, Piece::T]);
        let locks = play_n(&mut g, &mut bot(&rules, exact(20_000), 1), 2);
        assert!(
            locks
                .iter()
                .any(|l| l.piece == Piece::T && l.spin == Spin::Full && l.lines == 2),
            "first {first:?}: {:?}",
            locks
                .iter()
                .map(|l| (l.piece, l.spin, l.lines))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn finds_a_perfect_clear_within_two_pieces() {
    let rules = Arc::new(RuleConfig::default());
    // An L (flat, nub down) and a J (flat, nub down) side by side clear both rows; with [L, S, J] the S goes to hold.
    let board = Board::from_strings(&["......XXXX", ".XXXX.XXXX"]);
    for pieces in [
        &[Piece::L, Piece::J][..],
        &[Piece::J, Piece::L],
        &[Piece::L, Piece::S, Piece::J],
    ] {
        let mut g = game_with(&rules, board.clone(), pieces);
        let locks = play_n(&mut g, &mut bot(&rules, exact(20_000), 1), 2);
        assert!(locks.iter().any(|l| l.pc), "{pieces:?}");
    }
}

#[test]
fn takes_the_quad_with_the_i_in_hold() {
    let rules = Arc::new(RuleConfig::default());
    let board = Board::from_strings(&["XXXXXXXXX."; 4]);
    for next in [Piece::S, Piece::O, Piece::T] {
        let mut g = game_with(&rules, board.clone(), &[Piece::I, next]);
        assert!(g.hold());
        let locks = play_n(&mut g, &mut bot(&rules, exact(20_000), 1), 2);
        assert!(
            locks.iter().any(|l| l.piece == Piece::I && l.lines == 4),
            "next {next:?}"
        );
    }
}

#[test]
fn cancels_lethal_garbage_instead_of_stacking() {
    let rules = Arc::new(RuleConfig::default());
    // 14 rows with a well: anything but the I in the well lets 8 lines in and blocks the spawn.
    let board = Board::from_strings(&["XXXXXXXXX."; 14]);
    for first in [Piece::O, Piece::Z, Piece::T] {
        let mut g = game_with(&rules, board.clone(), &[first, Piece::I]);
        g.receive_garbage(10, 0, 0);
        let frame = 100;
        let obs = Observation::from_game(&g, frame, Vec::new());
        let s = bot(&rules, exact(20_000), 1)
            .suggest(&obs, &mut || false)
            .unwrap();
        assert!(s.info.danger > 0.9, "danger {}", s.info.danger);
        let l = play(&mut g, &s, frame);
        // the quad cancels 4, and as much again for free in the opener phase
        assert!(
            l.lines == 4 && l.cancelled == 8 && !g.is_dead(),
            "first {first:?}: {l:?}"
        );
    }
}

#[test]
fn digs_through_cheese() {
    let rules = Arc::new(RuleConfig::default());
    let mut rng = Rng::new(5);
    for seed in 1..=3 {
        let mut board = Board::new(10, 20);
        let mut last = 10;
        for _ in 0..9 {
            let mut col = rng.below(10);
            while col == last {
                col = rng.below(10);
            }
            last = col;
            board.insert_garbage(col as u8, 1, 1);
        }
        let mut g = Game::new(Arc::clone(&rules), seed);
        g.set_board(board);
        let locks = play_n(&mut g, &mut bot(&rules, exact(10_000), seed as u64), 60);
        let dug: u32 = locks.iter().map(|l| l.garbage_cleared as u32).sum();
        println!(
            "seed {seed}: {dug} of 9 garbage rows cleared in {} pieces",
            locks.len()
        );
        assert!(
            !g.is_dead() && dug >= 8,
            "seed {seed}: {dug} garbage rows cleared"
        );
    }
}

/// Replays the principal variation on a copy of the game (no garbage, so the boards agree): each step is the
/// current piece (or, after a hold, the piece that comes out) and a movegen placement of it.
fn check_pv(game: &Game, s: &Suggestion) -> usize {
    let rules = game.rules().clone();
    let mut g = game.clone();
    let mut holds = 0;
    for (i, &p) in s.info.pv.iter().enumerate() {
        let frame = g.pieces() * FPP;
        let hold = if i == 0 {
            s.hold
        } else {
            g.current().unwrap().piece != p.state.piece
        };
        if hold {
            assert!(g.hold(), "pv step {i}: hold refused");
            holds += 1;
        }
        let cur = g.current().unwrap();
        assert_eq!(cur.piece, p.state.piece, "pv step {i}");
        let mut moves = Vec::new();
        let opts = GenOpts {
            twenty_g: twenty_g(&g, frame),
            no_soft_drop: false,
        };
        generate(g.board(), &rules, cur, opts, &mut moves);
        assert!(moves.contains(&p), "pv step {i}: {p:?} not legal");
        g.lock(p.state, p.spin, frame, rules.allow_hard_drop);
        assert!(!g.is_dead() || i + 1 == s.info.pv.len());
    }
    holds
}

#[test]
fn hold_cursor_follows_the_rules() {
    let mut rng = Rng::new(21);
    for (name, rules, pre_hold) in [
        ("hold empty", RuleConfig::default(), false),
        ("hold full, used", RuleConfig::default(), true),
        (
            "hold disabled",
            RuleConfig {
                hold: false,
                ..RuleConfig::default()
            },
            false,
        ),
        (
            "infinite hold, used",
            RuleConfig {
                infinite_hold: true,
                ..RuleConfig::default()
            },
            true,
        ),
    ] {
        let rules = Arc::new(rules);
        let (mut holds, mut root_holds) = (0, 0);
        for k in 0..40 {
            let mut g = random_board(&mut rng, &rules);
            if pre_hold && g.can_hold() {
                g.hold();
            }
            let obs = Observation::from_game(&g, 0, Vec::new());
            let s = bot(&rules, exact(8_000), k)
                .suggest(&obs, &mut || false)
                .unwrap();
            assert!(s.info.pv.len() <= 1 + rules.next_count as usize, "{name}");
            assert!(!s.hold || obs.can_hold, "{name}: hold while locked");
            root_holds += s.hold as u32;
            holds += check_pv(&g, &s);
        }
        match name {
            "hold disabled" => assert_eq!(holds, 0),
            "hold full, used" => assert_eq!(root_holds, 0),
            _ => assert!(holds > 0, "{name}: the search never holds"),
        }
        if name == "infinite hold, used" {
            assert!(root_holds > 0, "infinite hold allows a second hold");
        }
    }
}

/// Attack per piece over fixed seeds.
fn attack_per_piece(profile: Profile, seeds: std::ops::Range<u32>, pieces: usize) -> f64 {
    let rules = Arc::new(RuleConfig::default());
    let (mut attack, mut placed) = (0u32, 0u32);
    for seed in seeds {
        let mut g = Game::new(Arc::clone(&rules), seed);
        let mut b = bot(&rules, profile, seed as u64);
        play_n(&mut g, &mut b, pieces);
        attack += g.attack_total();
        placed += g.pieces();
    }
    attack as f64 / placed as f64
}

#[test]
fn beginner_is_weaker_than_max() {
    let weak = attack_per_piece(level("beginner", 0), 1..5, 120);
    let strong = attack_per_piece(level("max", 20_000), 1..5, 120);
    println!("attack per piece: beginner {weak:.3}, max (20 000 nodes) {strong:.3}");
    assert!(
        weak + 0.25 < strong,
        "beginner {weak:.3} vs max {strong:.3}"
    );
}

#[test]
fn misdrop_rate_matches_the_profile() {
    let rules = Arc::new(RuleConfig::default());
    let mut rng = Rng::new(31);
    let (mut differ, n) = (0, 400);
    for k in 0..n {
        let g = random_position(&mut rng, &rules);
        let obs = Observation::from_game(&g, 0, Vec::new());
        let sloppy = Profile {
            misdrop: 0.25,
            ..exact(400)
        };
        let a = bot(&rules, exact(400), k)
            .suggest(&obs, &mut || false)
            .unwrap();
        let b = bot(&rules, sloppy, k).suggest(&obs, &mut || false).unwrap();
        assert_eq!(a.hold, b.hold);
        differ += (a.placement != b.placement) as u32;
    }
    // 3σ around 0.25 for n = 400 is ±0.065.
    let rate = differ as f64 / n as f64;
    println!("misdrop rate {rate:.3} (profile 0.25, n = {n})");
    assert!((0.185..=0.315).contains(&rate), "misdrop rate {rate}");
}

/// The tallest matrix validate() accepts (height 44: 64 rows), where `movegen::generate` takes the reference search
/// (about 100 times slower than the flood fill below that height). Node-bound searches spend exactly their budget and
/// are deterministic; a time-bound search polls its clock at every expansion there, so it stops one expansion after
/// the time is up (64 expansions overran a 150 ms think time by up to 28 ms); every suggestion locks in the game.
#[test]
fn searches_on_the_tallest_matrix() {
    let rules = Arc::new(RuleConfig {
        board_height: 44,
        ..RuleConfig::default()
    });
    let mut rng = Rng::new(44);
    let mut moves = Vec::new();
    for k in 0..3u32 {
        let mut g = random_position(&mut rng, &rules);
        if g.hold_piece().is_none() {
            g.hold();
        }
        let obs = Observation::from_game(&g, 0, Vec::new());
        for nodes in [1, 37, 500, 4_000] {
            for speculate in [false, true] {
                let p = Profile {
                    speculate,
                    ..exact(nodes)
                };
                let s = bot(&rules, p, k as u64).suggest(&obs, &mut || false);
                assert_eq!(s, bot(&rules, p, k as u64).suggest(&obs, &mut || false));
                assert_eq!(s.unwrap().info.nodes, nodes as u64, "position {k}");
            }
        }
        // time is up from the second poll on: the first pass (2 000 nodes) and one more expansion at most
        let mut polls = 0;
        let timed = bot(&rules, exact(0), 1)
            .suggest(&obs, &mut || {
                polls += 1;
                polls > 1
            })
            .unwrap();
        let first = bot(&rules, exact(2_000), 1)
            .suggest(&obs, &mut || false)
            .unwrap();
        let start = g.current().unwrap();
        generate(g.board(), &rules, start, GenOpts::default(), &mut moves);
        let one_expansion = 2 * moves.len() as u64 + 50;
        assert!(
            timed.info.nodes <= first.info.nodes + one_expansion,
            "position {k}: {} nodes, the first pass {}",
            timed.info.nodes,
            first.info.nodes
        );
        play(&mut g, &timed, 0);
    }
    // a whole game on the tall matrix, the clock included
    let mut g = Game::new(Arc::clone(&rules), 5);
    let max = *Profiles::builtin().get("max").unwrap();
    for i in 0..5 {
        let frame = i * FPP;
        g.advance_to(lock_frame(&rules, frame));
        let obs = Observation::from_game(&g, frame, Vec::new());
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(max.think_ms as u64);
        let s = bot(&rules, max, 1)
            .suggest(&obs, &mut || std::time::Instant::now() >= deadline)
            .unwrap();
        play(&mut g, &s, frame);
    }
}

/// After a clearing lock the clutch raises a piece whose spawn collides (`Game::hold` too): the search's hold
/// alternative at the root starts where `Game::hold` puts the piece, so its root moves are exactly the placements
/// `movegen::generate` lists from there (equal resulting states merged), at gravity 0 and under 20G, and a chosen
/// hold plays through `play` (the game's hold, the inputs from the raised start).
#[test]
fn the_root_hold_alternative_starts_where_the_clutch_raises_it() {
    for gravity in [0.0, 20.0] {
        let rules = Arc::new(RuleConfig {
            gravity: Ramp::constant(gravity),
            ..RuleConfig::default()
        });
        assert!(rules.clutch && rules.hold);
        let abs = |s: PieceState| -> Vec<(i32, i32)> {
            cells(rules.kickset, s.piece, s.rot)
                .iter()
                .map(|&(dx, dy)| (s.x as i32 + dx as i32, s.y as i32 + dy as i32))
                .collect()
        };
        let (mut cases, mut held) = (0, 0);
        for seed in 1u32.. {
            if cases == 8 {
                break;
            }
            assert!(seed < 500, "gravity {gravity}: {cases} cases");
            // A goes into hold, B clears the bottom row, C is in play; a cell above the field blocks A's spawn
            // (not C's) after the clear.
            let mut g = Game::new(Arc::clone(&rules), seed);
            let a = g.current().unwrap().piece;
            assert!(g.hold());
            let b = g.current().unwrap().piece;
            let c = g.queue()[0];
            let (sa, sc) = (abs(spawn_state(&rules, a)), abs(spawn_state(&rules, c)));
            let Some(&(bx, by)) = sa.iter().find(|p| !sc.contains(p)) else {
                continue;
            };
            let empty = Board::new(rules.board_width, rules.board_height);
            let sb = drop_to_floor(&empty, &rules, spawn_state(&rules, b));
            let mut board = empty.clone();
            let gap = abs(sb)
                .iter()
                .filter(|p| p.1 == 0)
                .fold(0u32, |m, p| m | 1 << p.0);
            board.set_row(0, board.full_row() & !gap, false);
            board.set_row(by as usize + 1, 1 << bx, false);
            g.set_board(board);
            assert_eq!(g.lock(sb, Spin::None, 0, true).lines, 1, "seed {seed}");
            if g.current().is_none() {
                g.advance_to(g.spawn_frame().unwrap());
            }
            let cur = g.current().unwrap();
            assert_eq!(cur.piece, c);
            let mut h = g.clone();
            assert!(h.hold() && h.entry().clutch > 0, "seed {seed}");
            cases += 1;

            let frame = g.frame();
            let obs = Observation::from_game(&g, frame, Vec::new());
            assert_eq!(obs.twenty_g, gravity == 20.0);
            let mut bt = bot(&rules, exact(8_000), seed as u64);
            let s = bt.suggest(&obs, &mut || false).unwrap();
            let opts = GenOpts {
                twenty_g: obs.twenty_g,
                no_soft_drop: false,
            };
            let mut list = Vec::new();
            generate(h.board(), &rules, h.current().unwrap(), opts, &mut list);
            assert!(!list.is_empty(), "seed {seed}");
            let out = bt.last_search();
            let sim = Sim::new(&rules, &obs, FPP, 0);
            let root = State::root(&obs);
            let after = |p| sim.advance(&root, p, Some(cur.piece)).0;
            let ctx = format!(
                "gravity {gravity} seed {seed}: {:?} raised by {}",
                h.current(),
                h.entry().clutch
            );
            for r in out.roots.iter().filter(|r| r.hold) {
                assert!(
                    list.contains(&r.placement),
                    "{ctx}: root move {r:?} is not listed"
                );
            }
            for &p in &list {
                assert!(
                    out.roots
                        .iter()
                        .any(|r| r.hold && (r.placement == p || after(r.placement) == after(p))),
                    "{ctx}: {p:?} is listed but not considered"
                );
            }
            if s.hold {
                held += 1;
                play(&mut g, &s, frame);
            }
        }
        eprintln!("gravity {gravity}: {cases} cases, {held} holds chosen");
    }
}
