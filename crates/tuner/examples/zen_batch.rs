//! Measures one zen tuning batch as the tuner plays it (the θ+ / θ− of a new run's first iteration, `--seed 1`,
//! from the hand-set weights): per seed both sides' scores after the piece cap, the sign, top-outs (revives) and
//! zen levels, plus games per second. Used for the default `--games-per-iter` of zen (TUNING.md "Recommended runs").
//!
//! `cargo run --release -p tb-tuner --example zen_batch -- [games=16] [nodes=8000] [pieces=1000] [threads=3]`

use std::sync::Arc;
use std::time::Instant;

use tb_bot::{Profile, Profiles, Weights};
use tb_cli::{driver, parallel, solo, Side};
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_tuner::spsa::Space;
use tb_tuner::state::{weights, Settings, State};

/// One zen run driven lock by lock: (score, locks, top-outs, zen level).
fn run(rules: &Arc<tb_engine::RuleConfig>, s: Side, seed: u32, cap: u32) -> (u64, u32, u32, u32) {
    let mut m = Match::new(Arc::clone(rules), 1, seed);
    let mut d = driver(rules, s, 0, seed);
    let (mut locks, mut tops) = (0, 0);
    while locks < cap {
        let Some(f) = d.due(&m) else { break };
        if f > m.frame() {
            m.advance_to(f);
            continue;
        }
        if d.act(&mut m).is_none() {
            break;
        }
        locks += 1;
        tops += m.game(0).is_paused() as u32;
    }
    let g = m.game(0);
    (g.score(), locks, tops, g.zen_level())
}

fn main() {
    let a: Vec<u32> = std::env::args()
        .skip(1)
        .map(|v| v.parse().expect("a number"))
        .collect();
    let arg = |i: usize, d: u32| a.get(i).copied().unwrap_or(d);
    let (games, nodes, cap, threads) = (arg(0, 16), arg(1, 8000), arg(2, 1000), arg(3, 3));
    let rules = Arc::new(preset("zen").unwrap());
    let settings = Settings {
        preset: "zen".into(),
        players: 1,
        nodes,
        pps: 3.0,
        games,
        max_pieces: cap,
        a: 1.0,
        c: 1.0,
        stability: 50.0,
        validate_every: None,
        validate_games: 100,
        confirm_games: 400,
        seed: 1,
    };
    let mut st = State::new(settings.clone(), &Weights::default());
    let space = Space::weights();
    let delta = st.rng.signs(space.dim());
    let seeds: Vec<u32> = (0..games).map(|_| st.rng.seed()).collect();
    let [plus, minus] = space.perturb(&st.theta, &delta, settings.gains().c_k(1));
    let profile = Profile {
        nodes,
        think_ms: 0,
        pps: 3.0,
        ..*Profiles::builtin().get("max").unwrap()
    };
    let sides = [weights(&plus), weights(&minus)].map(|w| Side {
        weights: w,
        profile,
    });
    let t = Instant::now();
    let out = parallel(2 * seeds.len(), threads as usize, usize::MAX, |j| {
        run(&rules, sides[j % 2], seeds[j / 2], cap)
    });
    let secs = t.elapsed().as_secs_f64();
    // the harness's own run gives the same score
    let check = solo(&rules, sides[0], seeds[0], cap, 0.0, 0);
    assert_eq!((check.m.game(0).score(), check.locks), (out[0].0, out[0].1));
    println!("seed,score_plus,score_minus,sign,tops_plus,tops_minus,level_plus,level_minus");
    let mut signs = Vec::new();
    for (i, p) in out.chunks(2).enumerate() {
        let (x, y) = (p[0], p[1]);
        assert_eq!((x.1, y.1), (cap, cap));
        let sign = (x.0 as f64 - y.0 as f64).signum() * (x.0 != y.0) as u8 as f64;
        signs.push(sign);
        println!(
            "{},{},{},{sign},{},{},{},{}",
            seeds[i], x.0, y.0, x.2, y.2, x.3, y.3
        );
    }
    let n = signs.len() as f64;
    let mean = signs.iter().sum::<f64>() / n;
    let sd = (signs.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    let scores: Vec<f64> = out.iter().map(|o| o.0 as f64).collect();
    let ms = scores.iter().sum::<f64>() / scores.len() as f64;
    let ss =
        (scores.iter().map(|s| (s - ms).powi(2)).sum::<f64>() / (scores.len() as f64 - 1.0)).sqrt();
    let diffs: Vec<f64> = out
        .chunks(2)
        .map(|p| p[0].0 as f64 - p[1].0 as f64)
        .collect();
    let md = diffs.iter().sum::<f64>() / n;
    let sdd = (diffs.iter().map(|d| (d - md).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    println!(
        "games {games} ({} runs of {cap} pieces, {nodes} nodes, {threads} threads): {secs:.1} s wall, {:.3} games/s; \
         batch score {mean:+.3}, per-game sign sd {sd:.3} (batch sd {:.3}), ties {}; score mean {ms:.0} sd {ss:.0}, \
         paired difference sd {sdd:.0} (correlation {:+.2}); top-outs {}; zen levels {}..{}",
        2 * games,
        games as f64 / secs,
        sd / n.sqrt(),
        signs.iter().filter(|s| **s == 0.0).count(),
        1.0 - sdd * sdd / (2.0 * ss * ss),
        out.iter().map(|o| o.2).sum::<u32>(),
        out.iter().map(|o| o.3).min().unwrap(),
        out.iter().map(|o| o.3).max().unwrap()
    );
}
