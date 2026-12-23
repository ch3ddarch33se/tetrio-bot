//! The `bench` binary's command line: `--help`, and one-line errors (exit 2) instead of panics.

use std::process::Command;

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
