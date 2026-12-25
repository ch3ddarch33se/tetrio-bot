//! The `bench` binary's command line: `--help`, one-line errors (exit 2) instead of panics, what it writes, and the
//! figures of `bench duel`.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use tb_cli::{frame_limit, load_profiles, load_weights, play_match, workspace, Side};
use tb_engine::presets::preset;

#[test]
fn bench_help_and_errors_exit_cleanly() {
    let bench = env!("CARGO_BIN_EXE_bench");
    for help in ["--help", "-h"] {
        let out = Command::new(bench).args(["duel", help]).output().unwrap();
        assert!(out.status.success(), "{help}");
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: bench"));
    }
    for args in [
        &["duel", "--games"][..],
        &["duel", "--games", "many"],
        &["solo", "--a", "level=nope"],
        &["solo", "--tests", "sprint"],
        &["quickplay", "--mods", "messy+expert_reversed"],
        &["nosuch"],
        &["--bogus"],
        // out-of-range and degenerate values: one line, not a panic or a run that means nothing
        &["ffa", "--players", "100", "--games", "1", "--nodes", "50"],
        &[
            "quickplay",
            "--players",
            "100",
            "--games",
            "1",
            "--nodes",
            "50",
        ],
        &["ffa", "--players", "1", "--games", "1", "--nodes", "50"],
        &["duel", "--max-pieces", "0", "--games", "1", "--nodes", "50"],
        // a set= that names no weight set (an omitted set= takes the preset's, else `default`)
        &[
            "duel",
            "--games",
            "1",
            "--nodes",
            "50",
            "--max-pieces",
            "20",
            "--a",
            "set=nope",
        ],
    ] {
        let out = Command::new(bench).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.starts_with("bench: ") && !err.contains("panicked"),
            "{args:?}: {err}"
        );
    }
}

/// A side of a time-bound level (`max`) without `nodes=` plays time-bound, and the command says that its results
/// depend on the machine; with `nodes=` it is node-bound and two runs are identical.
#[test]
fn a_time_bound_level_plays_on_the_clock_and_nodes_make_it_reproducible() {
    let bench = env!("CARGO_BIN_EXE_bench");
    let duel = |a: &str| {
        let out = Command::new(bench)
            .args([
                "duel",
                "--a",
                a,
                "--b",
                a,
                "--games",
                "2",
                "--max-pieces",
                "12",
            ])
            .args(["--preset", "tetra-league-s2", "--threads", "1"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // every line but the last (the seconds it took)
        let text = String::from_utf8(out.stdout).unwrap();
        let lines: Vec<String> = text.lines().map(String::from).collect();
        lines[..lines.len() - 1].to_vec()
    };
    let timed = duel("level=max");
    assert!(
        timed[0].contains("A=[level=max] (think_ms 150, pps 6)"),
        "{timed:?}"
    );
    for name in ["A", "B"] {
        let note = format!(
            "  {name} is time-bound (150 ms per move on the real clock): its results depend on this machine and its \
             load and are not reproducible"
        );
        assert!(timed.contains(&note), "{timed:?}");
    }
    let a = duel("level=max,nodes=300");
    assert!(a[0].contains("(nodes 300, pps 6)"), "{a:?}");
    assert!(!a.iter().any(|l| l.contains("time-bound")), "{a:?}");
    assert_eq!(a, duel("level=max,nodes=300"));
}

/// `bench` alone prints its help and leaves BENCH.md alone; the speed benchmarks name the file they will change before
/// they start (they are stopped here right after).
#[test]
fn bench_alone_writes_nothing_and_the_speed_benchmarks_say_what_they_will_write() {
    let bench = env!("CARGO_BIN_EXE_bench");
    // a project of its own around the current directory: its BENCH.md is the one in question
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bench-alone");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    let file = dir.canonicalize().unwrap().join("BENCH.md");
    std::fs::write(&file, "mine\n").unwrap();
    let kept = || assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine\n");

    let out = Command::new(bench).current_dir(&dir).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: bench"));
    kept();
    for name in ["movegen", "bot"] {
        let mut child = Command::new(bench)
            .arg(name)
            .current_dir(&dir)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut first)
            .unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let want = format!(
            "{name}: will rewrite its section of {} when done\n",
            file.display()
        );
        assert_eq!(first, want);
        kept();
    }
}

/// `bench duel` gives a side's PPS, APM and VS twice: over all minutes of its matches, and as the mean of its matches,
/// each counted once (with the standard error over the seeds). Both are what the matches themselves say.
#[test]
fn duel_prints_the_mean_per_match_beside_the_pooled_figures() {
    let (games, max_pieces, seed) = (6u32, 400, 7);
    let names = ["train-d", "train-c"];
    let out = Command::new(env!("CARGO_BIN_EXE_bench"))
        .args(["duel", "--a", "level=train-d", "--b", "level=train-c"])
        .args(["--preset", "tetra-league-s2", "--games", &games.to_string()])
        .args(["--max-pieces", &max_pieces.to_string()])
        .args(["--seed", &seed.to_string(), "--threads", "2"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let (levels, sets) = (
        load_profiles(&workspace(), None).unwrap(),
        load_weights(&workspace(), None).unwrap(),
    );
    let sides = names.map(|n| Side {
        weights: sets.for_rules(&rules),
        profile: *levels.get(n).unwrap(),
    });
    let limit = frame_limit(&sides, max_pieces);
    // per side: pieces, attack, garbage cleared and minutes in all; its rates in every pair of matches
    let (mut all, mut pairs) = ([[0.0f64; 4]; 2], [vec![], vec![]]);
    for k in 0..games / 2 {
        let mut sum = [[0.0f64; 3]; 2];
        for swap in [0, 1] {
            let m = play_match(&rules, &[sides[swap], sides[1 - swap]], seed + k, limit);
            for side in 0..2 {
                let (p, n) = (&m.play[side ^ swap], m.pieces[side ^ swap] as f64);
                let own = [
                    n,
                    p.raw as f64,
                    p.garbage_cleared as f64,
                    p.frames as f64 / 3600.0,
                ];
                for (a, x) in all[side].iter_mut().zip(own) {
                    *a += x;
                }
                let [n, raw, cleared, minutes] = own;
                let vs = 100.0 * (raw + cleared) / (minutes * 60.0);
                for (s, x) in sum[side]
                    .iter_mut()
                    .zip([n / minutes / 60.0, raw / minutes, vs])
                {
                    *s += x / 2.0;
                }
            }
        }
        for side in 0..2 {
            pairs[side].push(sum[side]);
        }
    }
    for (side, name) in ["A", "B"].iter().enumerate() {
        let [n, raw, cleared, minutes] = all[side];
        let pooled = format!(
            "  {name}: PPS {:.3}, APM {:.2}, VS {:.2}; attack",
            n / minutes / 60.0,
            raw / minutes,
            100.0 * (raw + cleared) / (minutes * 60.0)
        );
        let [pps, apm, vs] = [0, 1, 2].map(|k| {
            let n = pairs[side].len() as f64;
            let mean = pairs[side].iter().map(|x: &[f64; 3]| x[k]).sum::<f64>() / n;
            let var = pairs[side]
                .iter()
                .map(|x| (x[k] - mean).powi(2))
                .sum::<f64>()
                / (n - 1.0);
            (mean, (var / n).sqrt())
        });
        let each = format!(
            "     per match: PPS {:.3} ± {:.3}, APM {:.2} ± {:.2}, VS {:.2} ± {:.2} (every match counts once",
            pps.0, pps.1, apm.0, apm.1, vs.0, vs.1
        );
        let at = text.lines().position(|l| l.starts_with(&pooled));
        let at = at.unwrap_or_else(|| panic!("no {pooled:?} in\n{text}"));
        let next = text.lines().skip(at + 1).find(|l| l.contains("per match"));
        assert!(
            next.is_some_and(|l| l.starts_with(&each)),
            "no {each:?} in\n{text}"
        );
    }
}
