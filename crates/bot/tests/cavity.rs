//! Spin-cavity soundness: every cavity the `spin_cavity` feature counts is a spin the search can play. On every board
//! where the feature is n > 0, some Z, L, S, J or I placement of movegen locks as a spin clearing at least n lines.
//! Also reports the recall (boards with such a spin that the feature sees).
mod common;

use std::sync::Arc;

use common::{board_from_rows, random_rows, Rng};
use tb_bot::{Evaluator, Observation, Sim, State, Weights};
use tb_engine::config::RuleConfig;
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::movement::collides;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::{Board, Piece, Spin};

/// Most lines any clearing non-T spin of movegen clears from a spawn of Z, L, S, J or I.
fn best_spin_clear(rules: &RuleConfig, board: &Board) -> u32 {
    let mut moves = Vec::new();
    let mut best = 0;
    for p in [Piece::Z, Piece::L, Piece::S, Piece::J, Piece::I] {
        let start = spawn_state(rules, p);
        if collides(board, rules, start) {
            continue;
        }
        generate(board, rules, start, GenOpts::default(), &mut moves);
        for m in moves.iter().filter(|m| m.spin != Spin::None) {
            let mut b = board.clone();
            b.place(cells(rules.kickset, p, m.state.rot), m.state.x, m.state.y);
            best = best.max(b.clear_lines().0 as u32);
        }
    }
    best
}

/// Boards from greedy one-ply play with the seed weights (which like spin cavities under all-mini+).
fn playout_boards(rules: &Arc<RuleConfig>, seed: u32, out: &mut Vec<Board>) {
    let mut game = Game::new(Arc::clone(rules), seed);
    let ev = Evaluator::new(rules);
    let w = Weights::default();
    let mut moves = Vec::new();
    for _ in 0..80 {
        let obs = Observation::from_game(&game, 0, vec![]);
        let sim = Sim::new(rules, &obs, 30, 0);
        let st = State::root(&obs);
        generate(
            game.board(),
            rules,
            obs.current,
            GenOpts::default(),
            &mut moves,
        );
        let Some(best) = moves.iter().copied().max_by(|a, b| {
            let score = |p| {
                let (n, o) = sim.advance(&st, p, None);
                ev.reward(&w, &o) + ev.value(&w, &n)
            };
            score(*a).total_cmp(&score(*b))
        }) else {
            return;
        };
        if game.lock(best.state, best.spin, 0, true).topout {
            return;
        }
        out.push(game.board().clone());
    }
}

#[test]
fn spin_cavity_is_a_reachable_spin() {
    let mut rng = Rng::new(5);
    // (boards, feature > 0, a clearing spin exists, both)
    let mut n = (0usize, 0usize, 0usize, 0usize);
    for w in [6usize, 10, 13] {
        let rules = Arc::new(RuleConfig {
            board_width: w as u8,
            ..preset("tetra-league-s2").unwrap()
        });
        let ev = Evaluator::new(&rules);
        let mut boards = Vec::new();
        for seed in 1..=12 {
            playout_boards(&rules, seed, &mut boards);
        }
        for _ in 0..600 {
            let max_h = 2 + rng.below(8);
            boards.push(board_from_rows(
                w as u8,
                20,
                &random_rows(&mut rng, w, max_h),
            ));
        }
        for b in &boards {
            let f = ev.features(&State::new(b.clone())).spin_cavity as u32;
            let truth = best_spin_clear(&rules, b);
            assert!(
                truth >= f,
                "spin_cavity {f}, best spin clear {truth} on\n{}",
                b.to_strings().join("\n")
            );
            n.0 += 1;
            n.1 += (f > 0) as usize;
            n.2 += (truth > 0) as usize;
            n.3 += (f > 0 && truth > 0) as usize;
        }
    }
    println!("spin cavities (boards, feature, spin exists, both): {n:?}");
    assert!(n.1 > 100, "too few cavities to test: {n:?}");
}

/// A J fits immobile under the overhang at column 7, but no rotation gets it there: no cavity.
#[test]
fn unreachable_cavity_is_not_counted() {
    let s2 = preset("tetra-league-s2").unwrap();
    let b = Board::from_strings(&[
        ".......#..", //
        "#......##.",
        "#####...##",
        "######.###",
    ]);
    assert_eq!(best_spin_clear(&s2, &b), 0);
    let f = Evaluator::new(&s2).features(&State::new(b));
    assert_eq!(f.spin_cavity, 0.0);
}
