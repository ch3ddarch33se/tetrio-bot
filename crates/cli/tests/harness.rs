//! The bench harness (`tb_cli::solo`, `tb_cli::play_match`) on whole games.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tb_bot::{Profiles, Weights};
use tb_cli::{driver, solo, Side};
use tb_engine::presets::preset;
use tb_engine::versus::Match;

fn max_at(nodes: u32) -> Side {
    Side {
        weights: Weights::default(),
        profile: tb_bot::Profile {
            nodes,
            think_ms: 0,
            pps: 3.0,
            ..*Profiles::builtin().get("max").unwrap()
        },
    }
}

/// `classic` (memoryless randomizer, one preview, no hold) without garbage: the bot no longer builds a well that only
/// a run of Is could clear and tops out waiting for them (seeds 8 and 15 did, at 4 000 nodes).
#[test]
fn classic_free_play_does_not_top_out() {
    let rules = Arc::new(preset("classic").unwrap());
    let dead: Vec<u32> = (1..=40)
        .filter(|&seed| {
            solo(&rules, max_at(4_000), seed, 200, 0.0, 0)
                .m
                .game(0)
                .is_dead()
        })
        .collect();
    assert!(dead.is_empty(), "topped out on seeds {dead:?}");
}

/// A time-bound side (the `max` level, as `bench` plays `level=max` without `nodes=`) thinks on the real clock: every
/// move returns within its `think_ms` plus a tolerance of 100 ms (the search reads the clock between batches of
/// nodes; after it come the misdrop check and the key path), and the searches use their time (at least three
/// quarters of the moves think `think_ms` or longer, so this is no node budget).
#[test]
fn a_time_bound_side_thinks_its_think_ms() {
    const TOLERANCE: Duration = Duration::from_millis(100);
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let max = *Profiles::builtin().get("max").unwrap();
    assert_eq!(max.nodes, 0);
    let think = Duration::from_millis(max.think_ms as u64);
    let s = Side {
        weights: Weights::default(),
        profile: max,
    };
    let mut m = Match::new(Arc::clone(&rules), 2, 3);
    let mut ds = [driver(&rules, s, 0, 3), driver(&rules, s, 1, 3)];
    let mut times = Vec::new();
    while times.len() < 16 {
        let f = ds
            .iter()
            .filter_map(|d| d.due(&m))
            .min()
            .expect("a seat in play");
        m.advance_to(f);
        for d in ds.iter_mut() {
            if d.due(&m) != Some(f) {
                continue;
            }
            let t0 = Instant::now();
            let sug = d.think(&m).expect("a move");
            times.push(t0.elapsed());
            d.play(&mut m, &sug).expect("played");
        }
    }
    assert!(
        times.iter().all(|t| *t <= think + TOLERANCE),
        "moves took {times:?}"
    );
    let full = times.iter().filter(|t| **t >= think).count();
    assert!(full * 4 >= times.len() * 3, "moves took {times:?}");
}
