//! Throughput of advance + static value + reward on mid-game states (single thread).
//! `cargo test --release -p tb-bot --test speed -- --ignored --nocapture`
mod common;

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use common::Rng;
use tb_bot::{Evaluator, Observation, Sim, State, Weights};
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts, Placement};
use tb_engine::presets::preset;

#[test]
#[ignore]
fn advance_and_eval_throughput() {
    for name in ["custom", "tetra-league-s2"] {
        measure(name);
    }
}

fn measure(name: &str) {
    let rules = Arc::new(preset(name).unwrap());
    let ev = Evaluator::new(&rules);
    let w = Weights::default();
    let mut rng = Rng::new(5);
    // Mid-game snapshots of greedy play under random incoming garbage: (observation, placements).
    let mut cases: Vec<(Observation, Vec<Placement>)> = Vec::new();
    let mut moves = Vec::new();
    for seed in 1..=40 {
        let mut game = Game::new(Arc::clone(&rules), seed);
        for ply in 0..80u32 {
            let frame = 60 + ply * 25;
            if rng.chance(0.2) {
                game.receive_garbage(1 + rng.below(5) as u16, 1, frame - rng.below(40) as u32);
            }
            let obs = Observation::from_game(&game, frame, vec![]);
            generate(
                game.board(),
                &rules,
                obs.current,
                GenOpts::default(),
                &mut moves,
            );
            let sim = Sim::new(&rules, &obs, 25, 0);
            let st = State::root(&obs);
            let Some(&best) = moves.iter().max_by(|&&a, &&b| {
                let s = |p| {
                    let (n, o) = sim.advance(&st, p, None);
                    ev.reward(&w, &o) + ev.value(&w, &n)
                };
                s(a).total_cmp(&s(b))
            }) else {
                break;
            };
            if (4..=14).contains(&game.board().stack_height()) {
                cases.push((obs, moves.clone()));
            }
            if game.lock(best.state, best.spin, frame, true).topout {
                break;
            }
        }
    }
    let sims: Vec<(Sim, State, &[Placement])> = cases
        .iter()
        .map(|(o, m)| (Sim::new(&rules, o, 25, 0), State::root(o), m.as_slice()))
        .collect();
    let per_round: usize = sims.iter().map(|s| s.2.len()).sum();
    let rounds = 40;
    let time = |f: &dyn Fn(&Sim, &State, Placement) -> f32| {
        let t = Instant::now();
        let mut acc = 0.0;
        for _ in 0..rounds {
            for (sim, st, ms) in &sims {
                for &p in *ms {
                    acc += f(sim, st, p);
                }
            }
        }
        black_box(acc);
        (rounds * per_round) as f64 / t.elapsed().as_secs_f64()
    };
    let full = time(&|sim, st, p| {
        let (n, o) = sim.advance(black_box(st), p, None);
        ev.reward(&w, &o) + ev.value(&w, &n)
    });
    let adv = time(&|sim, st, p| sim.advance(black_box(st), p, None).1.lines as f32);
    let val = time(&|_, st, _| ev.value(&w, black_box(st)));
    println!(
        "{name}: {} states, {per_round} placements per round: advance+reward+value {:.2} M/s, advance {:.2} M/s, value {:.2} M/s",
        sims.len(),
        full / 1e6,
        adv / 1e6,
        val / 1e6
    );
}
