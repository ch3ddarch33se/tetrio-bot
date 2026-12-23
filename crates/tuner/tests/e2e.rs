//! The tuner end to end on tiny budgets (200 nodes per move): one run per preset kind, bit-exact resume, thread-count
//! independence, the STOP file, the wall-clock cap, the stop criterion, mirrored seeding and the direction of the
//! update.

use std::path::{Path, PathBuf};

use tb_bot::{WeightSets, Weights};
use tb_engine::presets::preset;
use tb_tuner::games::Arena;
use tb_tuner::spsa::{Gains, Rng, Space};
use tb_tuner::state::{vector, Settings, State};
use tb_tuner::tune::run;

/// A fresh project root holding a copy of the workspace's weights.json.
fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let w = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../weights.json");
    std::fs::copy(w, dir.join("weights.json")).unwrap();
    dir
}

/// `args` split at whitespace outside single quotes (the project path, and so every temporary path, may contain
/// spaces: quote paths).
fn words(args: &str) -> Vec<String> {
    let (mut v, mut word, mut quoted, mut started) = (Vec::new(), String::new(), false, false);
    for c in args.chars() {
        match c {
            '\'' => (quoted, started) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if started {
                    v.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        v.push(word);
    }
    v
}

fn tune(root: &Path, args: &str) -> Result<State, String> {
    let mut v = words(args);
    v.extend(["--root".to_string(), root.display().to_string()]);
    run(&v)
}

const TINY: &str = "--iterations 2 --games-per-iter 2 --nodes 200 --threads 2 --validate-games 2 --confirm-games 2";

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// A 2-iteration run of `preset` (extra arguments `extra`) and its outputs.
fn tiny_run(name: &str, extra: &str, seats: usize) {
    let dir = root(&format!("tiny-{name}"));
    let st = tune(&dir, &format!("--preset {name} {TINY} {extra}")).unwrap();
    assert_eq!(st.k, 2);
    assert_eq!(st.settings.players, seats);
    assert_eq!(st.history.len(), 2);
    assert!(st.history.iter().all(|h| (-1.0..=1.0).contains(&h.score)));
    assert_eq!(st.stop.as_deref(), Some("iteration limit (2)"));
    // the final validation of the tuned weights against the start
    let v = st.validations.last().unwrap();
    assert_eq!((v.k, v.games), (2, 2));
    assert!(v.lo <= v.win_rate && v.win_rate <= v.hi);
    assert_eq!(v.mean_place.is_some(), seats > 2);
    // checkpoint = returned state; outputs in the root
    let out = dir.join("tuning/runs").join(name);
    assert_eq!(State::load(&out).unwrap(), st);
    let sets: WeightSets =
        serde_json::from_str(&std::fs::read_to_string(dir.join("weights.json")).unwrap()).unwrap();
    assert_eq!(vector(&sets.0[name]), st.theta);
    assert!(sets.0.contains_key("default"));
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(md.contains(&format!("<!-- tuning:{name}:start -->")));
    assert!(md.contains("Stop: iteration limit (2)."));
    let svg = std::fs::read_to_string(dir.join(format!("tuning/{name}.svg"))).unwrap();
    assert!(svg.starts_with("<svg") && svg.contains("<polyline") && svg.contains("<circle"));
    let csv = std::fs::read_to_string(out.join("log.csv")).unwrap();
    assert_eq!(
        csv.lines().filter(|l| l.starts_with("iteration,")).count(),
        2
    );
    assert_eq!(
        csv.lines().filter(|l| l.starts_with("validation,")).count(),
        st.validations.len()
    );
    assert!(std::fs::read_to_string(out.join("tune.log"))
        .unwrap()
        .contains("stopped after 2 iterations"));
}

#[test]
fn tiny_1v1_run() {
    tiny_run("tetra-league-s2", "--max-pieces 150", 2);
}

#[test]
fn tiny_n_player_run() {
    tiny_run("royale", "--max-pieces 100", 8);
}

#[test]
fn tiny_solo_run() {
    tiny_run("40l", "--max-pieces 300", 1);
}

#[test]
fn tiny_quick_play_run() {
    tiny_run("quick-play", "--max-pieces 100", 4);
}

/// Zen: 1 player by default, both sides play each seed for `--max-pieces` locks, the higher score wins.
#[test]
fn tiny_zen_run() {
    tiny_run("zen", "--max-pieces 40", 1);
}

/// A zen run interrupted after 2 iterations and resumed (another thread count) continues bit for bit: θ, both RNGs,
/// batch scores and periodic / confirmation validations; the interrupted session's final validation is the only
/// extra row. The finished run writes its weights.json member and TUNING.md section into its root.
#[test]
fn zen_resumes_bit_exactly() {
    let (dir, other) = (root("zen-resume"), root("zen-resume-whole"));
    let args = "--preset zen --games-per-iter 2 --nodes 200 --max-pieces 40 --threads 2 --validate-every 2 \
                --validate-games 2 --confirm-games 2";
    let whole = tune(&other, &format!("{args} --iterations 4")).unwrap();
    let b = dir.join("b");
    let first = tune(
        &dir,
        &format!("{args} --iterations 2 --out '{}'", b.display()),
    )
    .unwrap();
    assert_eq!((first.k, first.settings.players), (2, 1));
    let resumed = tune(
        &dir,
        &format!(
            "--resume --out '{}' --threads 3 --iterations 4",
            b.display()
        ),
    )
    .unwrap();
    assert_eq!(resumed.k, 4);
    assert_eq!(bits(&resumed.theta), bits(&whole.theta));
    assert_eq!((resumed.rng, resumed.val_rng), (whole.rng, whole.val_rng));
    let scores = |s: &State| -> Vec<(u32, u64, u64)> {
        s.history
            .iter()
            .map(|h| (h.k, h.score.to_bits(), h.step.to_bits()))
            .collect()
    };
    assert_eq!(scores(&resumed), scores(&whole));
    let mut without = resumed.validations.clone();
    let finals: Vec<usize> = (0..without.len())
        .filter(|&i| without[i].k == 2 && without[i].check.name() == "final")
        .collect();
    assert_eq!(
        finals.len(),
        1,
        "the interrupted session's final validation"
    );
    without.remove(finals[0]);
    assert_eq!(without, whole.validations);
    assert_eq!(State::load(&b).unwrap(), resumed);
    let sets: WeightSets =
        serde_json::from_str(&std::fs::read_to_string(dir.join("weights.json")).unwrap()).unwrap();
    assert_eq!(vector(&sets.0["zen"]), resumed.theta);
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(md.contains("<!-- tuning:zen:start -->") && md.contains("Stop: iteration limit (4)."));
}

/// The zen objective is deterministic for a seed: the same batch twice gives the same outcomes, and every run
/// is scored after exactly `--max-pieces` locks.
#[test]
fn the_zen_objective_is_deterministic() {
    let zen = preset("zen").unwrap();
    let arena = Arena::new(zen, 1, 200, 3.0, 50, 2).unwrap();
    let (w, b) = (Weights::default(), bad());
    let seeds = [3, 4, 5, 6];
    let one = arena.play([w, b], &seeds, &|| false).unwrap();
    let two = arena.play([w, b], &seeds, &|| false).unwrap();
    assert_eq!(one, two);
    assert_eq!(one.len(), 4);
    // identical sides on a seed play the same game: a draw
    let same = arena.play([w, w], &seeds, &|| false).unwrap();
    assert!(
        same.iter().all(|o| o.diff == 0.0 && o.share == 0.5),
        "{same:?}"
    );
}

#[test]
fn resume_continues_bit_exactly() {
    let (dir, other) = (root("resume"), root("resume-whole"));
    let args =
        "--preset tetra-league-s2 --games-per-iter 2 --nodes 200 --max-pieces 150 --threads 2 \
                --validate-every 2 --validate-games 2 --confirm-games 4";
    // (separate roots: a finished run writes its tuned set into weights.json, which a new run starts from)
    let whole = tune(&other, &format!("{args} --iterations 4")).unwrap();
    let b = dir.join("b");
    let first = tune(
        &dir,
        &format!("{args} --iterations 2 --out '{}'", b.display()),
    )
    .unwrap();
    assert_eq!(first.k, 2);
    assert_ne!(bits(&first.theta), bits(&whole.theta));
    // a changed setting is refused, an unchanged one and run controls are accepted
    let refused = tune(
        &dir,
        &format!("--resume --out '{}' --nodes 300", b.display()),
    );
    assert!(refused.unwrap_err().contains("nodes"));
    let resumed = tune(
        &dir,
        &format!(
            "--resume --out '{}' --nodes 200 --threads 3 --iterations 4",
            b.display()
        ),
    )
    .unwrap();
    assert_eq!(resumed.k, 4);
    assert_eq!(bits(&resumed.theta), bits(&whole.theta));
    assert_eq!(bits(&resumed.start), bits(&whole.start));
    assert_eq!(resumed.rng, whole.rng);
    let scores = |s: &State| -> Vec<(u32, u64, u64)> {
        s.history
            .iter()
            .map(|h| (h.k, h.score.to_bits(), h.step.to_bits()))
            .collect()
    };
    assert_eq!(scores(&resumed), scores(&whole));
    // the validations continue bit-exactly too: the interrupted session's final validation (k = 2) is the only
    // difference, it draws its seeds from its own stream
    assert_eq!(resumed.val_rng, whole.val_rng);
    let checks = |s: &State| -> Vec<(u32, &'static str)> {
        s.validations
            .iter()
            .map(|v| (v.k, v.check.name()))
            .collect()
    };
    // (whether a periodic check is followed by a confirmation depends on its games)
    let all = checks(&whole);
    for c in [(2, "periodic"), (4, "periodic"), (4, "final")] {
        assert!(all.contains(&c), "{all:?}");
    }
    assert!(!all.contains(&(2, "final")), "{all:?}");
    let got = checks(&resumed);
    let at = got
        .iter()
        .position(|&c| c == (2, "final"))
        .unwrap_or_else(|| panic!("{got:?}"));
    let mut expected = all.clone();
    expected.insert(at, (2, "final"));
    assert_eq!(got, expected);
    let mut without = resumed.validations.clone();
    without.remove(at);
    assert_eq!(without, whole.validations);
    // log.csv is the checkpoint's: one row per iteration and validation
    let csv = std::fs::read_to_string(b.join("log.csv")).unwrap();
    assert_eq!(
        csv.lines().filter(|l| l.starts_with("iteration,")).count(),
        4
    );
    assert_eq!(
        csv.lines().filter(|l| l.starts_with("validation,")).count(),
        got.len()
    );
    // a new run does not overwrite a checkpoint
    assert!(tune(&dir, &format!("{args} --out '{}'", b.display())).is_err());
}

/// A process killed after logging but before its checkpoint left rows that the resumed run plays again: log.csv
/// is rewritten from the checkpoint, so they do not stay twice.
#[test]
fn log_csv_follows_the_checkpoint() {
    let dir = root("csv");
    let out = dir.join("run");
    let args = format!(
        "--preset custom --games-per-iter 2 --nodes 200 --max-pieces 100 --validate-every 1 --validate-games 2 \
         --confirm-games 2 --out '{}'",
        out.display()
    );
    tune(&dir, &format!("{args} --iterations 1")).unwrap();
    let csv = out.join("log.csv");
    let text = std::fs::read_to_string(&csv).unwrap();
    // rows of an iteration 2 that never reached the checkpoint
    let mut stale = text.clone();
    for l in text.lines().skip(1) {
        stale += &l.replacen(",1,", ",2,", 1);
        stale.push('\n');
    }
    std::fs::write(&csv, stale).unwrap();
    let st = tune(
        &dir,
        &format!("--resume --out '{}' --iterations 2", out.display()),
    )
    .unwrap();
    let text = std::fs::read_to_string(&csv).unwrap();
    let rows = |kind: &str, k: u32| {
        text.lines()
            .filter(|l| l.starts_with(&format!("{kind},{k},")))
            .count()
    };
    assert_eq!((rows("iteration", 1), rows("iteration", 2)), (1, 1));
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("validation,"))
            .count(),
        st.validations.len()
    );
}

/// A validation of at least `--confirm-games` games at the stop iteration does not replace the final one: the
/// final validation is always played on its own fresh seeds.
#[test]
fn the_final_validation_is_always_fresh() {
    let dir = root("final");
    let st = tune(
        &dir,
        "--preset custom --games-per-iter 2 --nodes 200 --max-pieces 100 --validate-every 2 --validate-games 4 \
         --confirm-games 4 --iterations 2",
    )
    .unwrap();
    let checks: Vec<(u32, &str)> = st
        .validations
        .iter()
        .map(|v| (v.k, v.check.name()))
        .collect();
    // (the periodic check is confirmed when it reaches 75%; the confirmation does not stop a 4-game run either)
    assert!(
        checks == [(2, "periodic"), (2, "final")]
            || checks == [(2, "periodic"), (2, "confirmation"), (2, "final")],
        "{checks:?}"
    );
}

/// Weights that reward holes and height.
fn bad() -> Weights {
    Weights {
        holes: 3.0,
        height: 0.5,
        bumpiness: 0.5,
        ..Weights::default()
    }
}

/// The criterion end to end: a checkpoint whose start weights reward holes and height while θ is the hand-set set,
/// resumed with 400-game periodic checks. The first periodic check is far above 80% over 400 games but does not stop
/// the run: it triggers a 400-game confirmation on fresh seeds, which meets the stop (win rate ≥ 0.8), and the final
/// validation is still played on its own seeds before the tuned set is written. TUNING.md reports the final
/// validation and shows the confirmation next to it as the stopping sample.
#[test]
fn the_criterion_stops_the_run_and_a_fresh_final_follows() {
    let dir = root("criterion");
    let out = dir.join("run");
    std::fs::create_dir_all(&out).unwrap();
    let settings = Settings {
        preset: "custom".to_string(),
        players: 2,
        nodes: 200,
        pps: 3.0,
        games: 2,
        max_pieces: 150,
        a: 1.0,
        c: 1.0,
        stability: 50.0,
        validate_every: Some(1),
        validate_games: 400,
        confirm_games: 400,
        seed: 1,
    };
    let mut st = State::new(settings, &Weights::default());
    st.start = vector(&bad());
    st.save(&out).unwrap();
    let st = tune(
        &dir,
        &format!(
            "--resume --out '{}' --threads 4 --iterations 5",
            out.display()
        ),
    )
    .unwrap();
    assert_eq!(st.k, 1);
    assert!(st.stop.as_deref().unwrap().starts_with("criterion met"));
    let checks: Vec<(u32, &str, u32)> = st
        .validations
        .iter()
        .map(|v| (v.k, v.check.name(), v.games))
        .collect();
    assert_eq!(
        checks,
        [
            (1, "periodic", 400),
            (1, "confirmation", 400),
            (1, "final", 400)
        ]
    );
    assert!(
        st.validations.iter().all(|v| v.win_rate >= 0.8),
        "{:?}",
        st.validations
    );
    let sets: WeightSets =
        serde_json::from_str(&std::fs::read_to_string(dir.join("weights.json")).unwrap()).unwrap();
    assert_eq!(vector(&sets.0["custom"]), st.theta);
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(
        md.contains("Stop: criterion met")
            && md.contains("Final validation (iteration 1, fresh seeds")
            && md.contains("Stopping sample (confirmation after iteration 1")
            && md.contains("| 1 | confirmation (stopping sample) | 400 |"),
        "{md}"
    );
    // killed during that final validation: the checkpoint is the one written after iteration 1 (no final, no stop
    // recorded). Resuming it finishes the stopped run: the final validation alone, at the same iteration on the
    // same seeds, and the same weights.json as the uninterrupted run (no further tuning).
    let killed_root = root("criterion-killed");
    let killed = killed_root.join("run");
    std::fs::create_dir_all(&killed).unwrap();
    let mut cut = st.clone();
    assert_eq!(cut.validations.pop().unwrap().check.name(), "final");
    cut.stop = None;
    cut.save(&killed).unwrap();
    let resumed = tune(
        &killed_root,
        &format!(
            "--resume --out '{}' --threads 2 --iterations 5",
            killed.display()
        ),
    )
    .unwrap();
    assert_eq!(resumed.k, 1);
    assert_eq!(resumed.history, st.history);
    assert_eq!(resumed.validations, st.validations);
    assert_eq!(resumed.stop, st.stop);
    assert_eq!(bits(&resumed.theta), bits(&st.theta));
    assert_eq!((resumed.rng, resumed.val_rng), (st.rng, st.val_rng));
    assert_eq!(
        std::fs::read(killed_root.join("weights.json")).unwrap(),
        std::fs::read(dir.join("weights.json")).unwrap()
    );
}

/// The wall-clock cap holds the final validation too: a 3-second cap with a final validation far longer than
/// that ends within the cap plus the games in progress.
#[test]
fn the_wall_clock_cap_includes_the_final_validation() {
    let dir = root("cap");
    let t = std::time::Instant::now();
    let st = tune(
        &dir,
        "--preset tetra-league-s2 --minutes 0.05 --nodes 1000 --games-per-iter 2 --max-pieces 200 --threads 2 \
         --confirm-games 400",
    )
    .unwrap();
    let wall = t.elapsed().as_secs_f64();
    assert!(wall < 3.0 + 15.0, "{wall} s");
    assert!(st.stop.as_deref().unwrap().contains("wall-clock cap"));
}

#[test]
fn results_do_not_depend_on_the_thread_count() {
    let args =
        "--preset tetra-league-s2 --iterations 2 --games-per-iter 4 --nodes 200 --max-pieces 150 \
                --validate-every 1 --validate-games 4 --confirm-games 4";
    let one = tune(&root("threads-1"), &format!("{args} --threads 1")).unwrap();
    let four = tune(&root("threads-4"), &format!("{args} --threads 4")).unwrap();
    assert_eq!(bits(&one.theta), bits(&four.theta));
    let key = |s: &State| -> Vec<(u64, u64)> {
        s.history
            .iter()
            .map(|h| (h.score.to_bits(), h.step.to_bits()))
            .collect()
    };
    assert_eq!(key(&one), key(&four));
    assert_eq!(one.validations, four.validations);
    assert!(!one.validations.is_empty());
}

#[test]
fn a_stop_file_ends_the_run_between_iterations() {
    let dir = root("stop");
    let out = dir.join("run");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("STOP"), "").unwrap();
    let before = std::fs::read_to_string(dir.join("weights.json")).unwrap();
    let st = tune(
        &dir,
        &format!("--preset custom --nodes 200 --out '{}'", out.display()),
    )
    .unwrap();
    assert_eq!((st.k, st.stop.as_deref()), (0, Some("STOP file")));
    assert!(st.validations.is_empty());
    assert!(!out.join("STOP").exists());
    // nothing was tuned or validated: weights.json stays as it was
    assert_eq!(
        std::fs::read_to_string(dir.join("weights.json")).unwrap(),
        before
    );
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(md.contains("weights.json unchanged: no final validation"));
}

/// A batch asked to stop plays no further game: the seeds before the first incomplete one are returned (Err), all
/// of them when nothing stopped it (Ok).
#[test]
fn a_stopped_batch_keeps_the_complete_seeds() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let w = Weights::default();
    for (name, players, per_seed) in [("custom", 2, 2), ("40l", 1, 1)] {
        let arena = Arena::new(preset(name).unwrap(), players, 200, 3.0, 120, 1).unwrap();
        let asked = AtomicUsize::new(0);
        // games 0, 1 and 2 start, the 4th is refused: seed 1 is complete, seed 2 is not
        let cut = arena.play([w, w], &[11, 12, 13], &|| {
            asked.fetch_add(1, Ordering::Relaxed) >= 3
        });
        assert_eq!(cut.unwrap_err().len(), per_seed, "{name}");
        assert_eq!(asked.load(Ordering::Relaxed), 6);
        let whole = arena.play([w, w], &[11, 12, 13], &|| false).unwrap();
        assert_eq!(whole.len(), 3 * per_seed);
        assert_eq!(arena.play([w, w], &[11], &|| true), Err(vec![]));
    }
}

/// Identical sides on a seed and its mirror: the second game is the first with the seats swapped, so side 0's
/// results cancel exactly (1v1 and N-player).
#[test]
fn mirrored_games_cancel_for_identical_sides() {
    for (name, players) in [("custom", 2), ("royale", 4)] {
        let arena = Arena::new(preset(name).unwrap(), players, 200, 3.0, 120, 2).unwrap();
        let w = Weights::default();
        let out = arena.play([w, w], &[11, 12, 13], &|| false).unwrap();
        assert_eq!(out.len(), 6);
        for pair in out.chunks(2) {
            assert_eq!(pair[0].diff, -pair[1].diff, "{name}: {pair:?}");
            assert_eq!(pair[0].share + pair[1].share, 1.0, "{name}: {pair:?}");
        }
    }
}

/// θ+ = the hand-set weights, θ− = weights that reward holes and height: θ+ wins the batch and the update moves θ
/// toward θ+.
#[test]
fn a_winning_plus_side_pulls_theta_toward_it() {
    let arena = Arena::new(preset("tetra-league-s2").unwrap(), 2, 200, 3.0, 300, 2).unwrap();
    let (good, bad) = (Weights::default(), bad());
    let out = arena.play([good, bad], &[1, 2, 3, 4], &|| false).unwrap();
    let score = out.iter().map(|o| o.diff).sum::<f64>() / out.len() as f64;
    assert!(score >= 0.75, "{out:?}");
    // θ+ − θ− = 2·c_k·s∘Δ: the step a_k·score·s∘Δ points the same way
    let space = Space::weights();
    let delta = Rng(3).signs(space.dim());
    let theta = vector(&good);
    let g = Gains {
        a: 0.5,
        c: 1.0,
        stability: 50.0,
    };
    let [plus, minus] = space.perturb(&theta, &delta, g.c_k(1));
    let mut moved = theta.clone();
    space.update(&mut moved, &delta, g.a_k(1) * score);
    for i in 0..space.dim() {
        if plus[i] != minus[i] {
            assert_eq!(
                (moved[i] - theta[i]).signum(),
                (plus[i] - minus[i]).signum(),
                "{}",
                Weights::fields()[i].0
            );
        }
    }
}

/// A cut (wall-clock cap or STOP file) that falls in the confirmation called for by a periodic check: the iteration
/// and its periodic check are complete and kept, the partial confirmation is dropped, and the stop reason that goes
/// into tune.log and TUNING.md names what was interrupted. (Cut here after the batch's 2 games, the check's 8 and 4
/// confirmation games, one stop poll per game on one thread.)
#[test]
fn a_cut_confirmation_keeps_its_iteration_and_is_named() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tb_tuner::tune::{confirmation_cut, iterate, Cut};
    let settings = Settings {
        preset: "custom".to_string(),
        players: 2,
        nodes: 200,
        pps: 3.0,
        games: 2,
        max_pieces: 150,
        a: 1.0,
        c: 1.0,
        stability: 50.0,
        validate_every: Some(1),
        validate_games: 8,
        confirm_games: 400,
        seed: 1,
    };
    let mut st = State::new(settings, &Weights::default());
    st.start = vector(&bad());
    let arena = Arena::new(preset("custom").unwrap(), 2, 200, 3.0, 150, 1).unwrap();
    let asked = AtomicUsize::new(0);
    let r = iterate(&mut st, &arena, &Space::weights(), &|| {
        asked.fetch_add(1, Ordering::Relaxed) >= 2 + 8 + 4
    });
    let checks: Vec<(u32, &str, u32)> = st
        .validations
        .iter()
        .map(|v| (v.k, v.check.name(), v.games))
        .collect();
    assert_eq!(checks, [(1, "periodic", 8)]);
    let win_rate = st.validations[0].win_rate;
    assert!(win_rate >= 0.75, "{win_rate}");
    assert_eq!(
        r,
        Err(Cut::Confirmation {
            win_rate,
            played: 4,
            of: 400
        })
    );
    assert_eq!((st.k, st.history.len()), (1, 1));
    // the reason as the loop records it, in TUNING.md
    let dir = root("confirmation-cut");
    st.stop = Some(confirmation_cut(
        "wall-clock cap (1 min)",
        st.k,
        win_rate,
        4,
        400,
    ));
    tb_tuner::report::write_outputs(&dir, &st, 1).unwrap();
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(
        md.contains(
            "Stop: wall-clock cap (1 min), which interrupted the confirmation after iteration 1 (periodic check at \
             win rate"
        ) && md.contains("4 of 400 games played, not counted)"),
        "{md}"
    );
}

/// The loop's side of a cut confirmation: the wall-clock cap (3 s) lands in the 2 000-game confirmation that a
/// periodic check far above 75 % calls for (the start weights reward holes and height; on one thread the batch and
/// the check take about 0.1 s, the confirmation about 20 s). The iteration and its periodic check stay
/// in the checkpoint, the partial confirmation is dropped, and tune.log and TUNING.md name the interruption.
#[test]
fn the_loop_keeps_an_iteration_whose_confirmation_the_cap_cut() {
    let dir = root("confirmation-cut-run");
    let out = dir.join("run");
    std::fs::create_dir_all(&out).unwrap();
    let settings = Settings {
        preset: "custom".to_string(),
        players: 2,
        nodes: 200,
        pps: 3.0,
        games: 2,
        max_pieces: 150,
        a: 1.0,
        c: 1.0,
        stability: 50.0,
        validate_every: Some(1),
        validate_games: 8,
        confirm_games: 2000,
        seed: 1,
    };
    let mut st = State::new(settings, &Weights::default());
    st.start = vector(&bad());
    st.save(&out).unwrap();
    let t = std::time::Instant::now();
    let st = tune(
        &dir,
        &format!(
            "--resume --out '{}' --threads 1 --minutes 0.05",
            out.display()
        ),
    )
    .unwrap();
    let checks: Vec<(u32, &str, u32)> = st
        .validations
        .iter()
        .map(|v| (v.k, v.check.name(), v.games))
        .collect();
    assert_eq!(checks, [(1, "periodic", 8)], "{:?}", t.elapsed());
    assert_eq!((st.k, st.history.len()), (1, 1));
    assert_eq!(State::load(&out).unwrap(), st);
    let why = st.stop.as_deref().unwrap();
    assert!(
        why.starts_with(
            "wall-clock cap (0.05 min), which interrupted the confirmation after iteration 1 (periodic check at"
        ) && why.ends_with("of 2000 games played, not counted)"),
        "{why}"
    );
    let log = std::fs::read_to_string(out.join("tune.log")).unwrap();
    assert!(log.contains(why), "{log}");
    let md = std::fs::read_to_string(dir.join("TUNING.md")).unwrap();
    assert!(md.contains(&format!("Stop: {why}")), "{md}");
}

/// `--resume` of a run that has finished (its final validation complete at its last iteration, and the iteration
/// limit reached) plays nothing and changes nothing: no second final validation.
#[test]
fn resuming_a_finished_run_changes_nothing() {
    let dir = root("finished-resume");
    let out = dir.join("run");
    let st = tune(
        &dir,
        &format!("--preset custom {TINY} --out '{}'", out.display()),
    )
    .unwrap();
    assert_eq!(st.validations.last().unwrap().check.name(), "final");
    let files = ["run/state.json", "run/log.csv", "weights.json", "TUNING.md"];
    let before: Vec<Vec<u8>> = files
        .iter()
        .map(|f| std::fs::read(dir.join(f)).unwrap())
        .collect();
    let again = tune(
        &dir,
        &format!("--resume --out '{}' --iterations 2", out.display()),
    )
    .unwrap();
    assert_eq!(again, st);
    for (f, b) in files.iter().zip(&before) {
        assert!(&std::fs::read(dir.join(f)).unwrap() == b, "{f} changed");
    }
}

/// `--resume` with an `--out` directory that holds no checkpoint fails and creates nothing: neither the directory nor
/// a tune.log.
#[test]
fn a_failed_resume_creates_nothing() {
    let dir = root("failed-resume");
    let out = dir.join("missing").join("run");
    let err = tune(&dir, &format!("--resume --out '{}'", out.display())).unwrap_err();
    assert!(err.contains("state.json"), "{err}");
    assert!(
        !dir.join("missing").exists(),
        "--resume created {}",
        out.display()
    );
}
