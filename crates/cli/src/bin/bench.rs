//! Benchmarks (`bench` alone or with `--help` lists the commands and does nothing else):
//! - `bench movegen`, `bench bot` (or both: `bench movegen bot`): move generation and search speed; each rewrites its
//!   own marked part of BENCH.md (in the project root, `tb_cli::default_root`: the project around the current
//!   directory, else the workspace this binary was built from) and names that file before it starts;
//! - `bench levels [--seeds N] [--seed S] [--threads T] [--profiles FILE]`: for every level of the level table, the compute
//!   per move (`Bot::suggest` over 60 positions of a solo match on `custom`; time-bound levels think their
//!   `think_ms` on the real clock) and whether its p99 fits into one piece interval, the PPS it sustains (pieces
//!   locked ÷ game seconds over its own paced solo runs on `custom`, the time finesse errors waste included; also
//!   with finesse_error 0) and a 40-line sprint at its pace (preset `40l`, weights `40l`, `--seeds` seeds, default
//!   5); rewrites the "levels" section of BENCH.md.
//!
//! Strength harnesses on `versus::Match`, every seat played by `tb_bot::Driver` (print to stdout, BENCH.md untouched).
//! Matches are stepped frame by frame; seats that top out in the same frame tie (a double KO is a draw, scored ½),
//! seats still in play after `--max-pieces` pieces are adjudicated by attack, then lower stack (equal keys tie):
//! - `bench duel`: mirrored 1v1 matches (default preset `custom`), score (W + D/2) / N.
//! - `bench ffa`: N-player free-for-all, sides on alternating seats, mean placement (default preset `royale`,
//!   8 players).
//! - `bench solo`: 1-seat matches; free play and survival on `--preset`, 40L / Blitz / Zen on their presets with
//!   their objectives.
//! - `bench quickplay`: K bots in one Quick Play match (preset `quick-play` with `zenith::with_mods`), every run
//!   played until it tops out or `--max-frames`, placement by final altitude. Mods by their TETR.IO names; a
//!   reversed mod (`invisible_reversed`, `gravity_reversed`, `expert_reversed`) is played alone.
//!
//! SPEC = comma-separated `key=value`: `file=<weights.json>`, `set=<weight set>` (a set of that file; default: the
//! set the rules play, `WeightSets::for_rules`), `level=<level>` (default `max`), any `Profile` field (`nodes=8000`,
//! `max_depth=3`, `speculate=false`, …) or any `Weights` field (`tsd=2.5`; prefix `w.` for names both have:
//! `w.hold=-0.1`). Levels come from the built-in table plus `--profiles` (default: the root's `profile.json`;
//! `--root DIR` names the root, default `tb_cli::default_root`).
//! Search budget and PPS of a side: its SPEC's `nodes=` / `think_ms=` / `pps=`, else `--nodes` / `--pps`, else its
//! `level=`'s own, else 4 000 nodes at 3 PPS. A node-bound side (`nodes` > 0) is deterministic; a time-bound side
//! (a time-bound level such as `max` with no `nodes=` / `--nodes`, or `think_ms=`) thinks on the real clock, and
//! every command that plays it prints that its results depend on the machine and its load. Weights come from
//! `file=` or the root's `weights.json`; files are read as the arena reads them (objects, finite numbers). A bad option or value is reported on one line (exit 2).

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tb_bot::profile::budget_patch;
use tb_bot::profile::LEVELS;
use tb_bot::{frames_per_piece, run, Bot, Observation, Profile, Profiles, Weights};
use tb_cli::{
    default_root, driver, elo, frame_limit, load_profiles, load_weights, parallel, play_match,
    solo, wilson, Play, Side, SOURCES,
};
use tb_engine::config::ZenithMod;
use tb_engine::presets::{preset, preset_names};
use tb_engine::versus::{Match, MAX_PLAYERS};
use tb_engine::zenith::with_mods;

use tb_engine::movegen::{find_path, generate, generate_reference, GenOpts, Placement};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::{Board, Piece, PieceState, RuleConfig, TetrioRng};

const MIN_TIME: Duration = Duration::from_secs(1);

const USAGE: &str = "\
usage: bench movegen | bench bot       speed benchmarks; each rewrites its section of BENCH.md
       bench levels [--seeds N] [--seed S] [--threads T] [--profiles FILE]
                                       every level: compute per move, sustained PPS, 40L time (BENCH.md)
       bench duel [--a SPEC] [--b SPEC] [--games N] [--threads T] [--preset NAME] [--pps F] [--nodes N]
                  [--max-pieces P] [--seed S] [--profiles FILE]
       bench ffa [--a SPEC] [--b SPEC] [--players N] [--games N] [--threads T] [--preset NAME] [--pps F]
                 [--nodes N] [--max-pieces P] [--seed S] [--profiles FILE]
       bench solo [--a SPEC] [--seeds N] [--pieces P] [--lpm R] [--chunk C] [--tests free,survival,40l,blitz,zen]
                  [--threads T] [--preset NAME] [--pps F] [--nodes N] [--seed S] [--profiles FILE]
       bench quickplay [--a SPEC] [--players K] [--games N] [--mods m1+m2] [--threads T] [--pps F] [--nodes N]
                       [--max-frames F] [--seed S] [--profiles FILE]
--root DIR: the project whose profile.json / weights.json are read (default: the one around the current directory).
SPEC: comma-separated key=value: file=<weights.json>, set=<weight set>, level=<level>, any profile field
(nodes=8000) or weight (tsd=2.5; w.<name> for names both have). A time-bound level (max) with no nodes= / --nodes
thinks on the real clock: its results depend on the machine and its load. Details: crates/cli/src/bin/bench.rs.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let rest = args.get(1..).unwrap_or(&[]);
    let result = match args.first().map(String::as_str) {
        Some("duel") => Opts::parse(rest, "custom", 2).and_then(|o| duel(&o)),
        Some("ffa") => Opts::parse(rest, "royale", 8).and_then(|o| ffa(&o)),
        Some("solo") => Opts::parse(rest, "custom", 1).and_then(|o| solo_tests(&o)),
        Some("quickplay") => Opts::parse(rest, "quick-play", 4).and_then(|o| quickplay(&o)),
        Some("levels") => Opts::parse(rest, "custom", 1).and_then(|mut o| {
            if !rest.iter().any(|a| a == "--seeds") {
                o.seeds = 5;
            }
            levels(&o)
        }),
        _ => sections(&args),
    };
    if let Err(e) = result {
        eprintln!("bench: {e}\n{USAGE}");
        std::process::exit(2);
    }
}

fn sections(args: &[String]) -> Result<(), String> {
    if let Some(bad) = args
        .iter()
        .find(|a| !matches!(a.as_str(), "movegen" | "bot"))
    {
        return Err(if bad.starts_with('-') {
            format!("unknown option {bad}")
        } else {
            format!("unknown section {bad:?}")
        });
    }
    for s in args {
        announce(&default_root(), s);
        match s.as_str() {
            "movegen" => movegen(),
            _ => bot(),
        }
    }
    Ok(())
}

/// Says which file a benchmark will change, before it starts.
fn announce(root: &Path, name: &str) {
    println!(
        "{name}: will rewrite its section of {} when done",
        root.join("BENCH.md").display()
    );
}

/// Replaces the text between `<!-- {name}:start -->` and `<!-- {name}:end -->` in BENCH.md (appends the section
/// if the markers are missing; creates the file if needed).
fn write_section(root: &Path, name: &str, body: &str) {
    let (start, end) = (
        format!("<!-- {name}:start -->"),
        format!("<!-- {name}:end -->"),
    );
    let path = root.join("BENCH.md");
    let old = std::fs::read_to_string(&path).unwrap_or_else(|_| "# Benchmarks\n".to_string());
    let section = format!("{start}\n{body}{end}");
    let new = match (old.find(&start), old.find(&end)) {
        (Some(a), Some(b)) if a < b => format!("{}{section}{}", &old[..a], &old[b + end.len()..]),
        _ => format!("{}\n{section}\n", old.trim_end()),
    };
    std::fs::write(&path, new).expect("cannot write BENCH.md");
    println!("wrote section {name:?} of {}", path.display());
}

struct Rng(TetrioRng);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        (self.0.next_float() * n as f64) as usize
    }
    fn chance(&mut self, p: f64) -> bool {
        self.0.next_float() < p
    }
    fn piece(&mut self) -> Piece {
        Piece::ALL[self.below(7)]
    }
}

fn lock(board: &mut Board, rules: &RuleConfig, s: PieceState) {
    board.place(cells(rules.kickset, s.piece, s.rot), s.x, s.y);
    board.clear_lines();
}

/// Greedy policy: the placement whose highest cell is lowest (first in generation order on ties).
fn lowest(rules: &RuleConfig, placements: &[Placement]) -> Placement {
    *placements
        .iter()
        .min_by_key(|p| {
            let top = cells(rules.kickset, p.state.piece, p.state.rot)
                .iter()
                .map(|c| c.1)
                .max()
                .unwrap();
            p.state.y + top
        })
        .unwrap()
}

/// True if every piece can spawn.
fn playable(board: &Board, rules: &RuleConfig) -> bool {
    Piece::ALL.iter().all(|&p| {
        let s = spawn_state(rules, p);
        !board.collides(cells(rules.kickset, p, s.rot), s.x, s.y)
    })
}

/// Snapshots of random playouts: greedy lowest placement, with a random placement 25% of the time.
fn midgame_boards(rules: &RuleConfig, rng: &mut Rng, n: usize) -> Vec<Board> {
    let mut boards = Vec::new();
    let mut board = Board::new(rules.board_width, rules.board_height);
    let mut out = Vec::new();
    while boards.len() < n {
        generate(
            &board,
            rules,
            spawn_state(rules, rng.piece()),
            GenOpts::default(),
            &mut out,
        );
        if out.is_empty() || board.stack_height() > 14 {
            board = Board::new(rules.board_width, rules.board_height);
            continue;
        }
        let p = if rng.chance(0.25) {
            out[rng.below(out.len())]
        } else {
            lowest(rules, &out)
        };
        lock(&mut board, rules, p.state);
        if board.stack_height() >= 4 && rng.chance(0.1) && playable(&board, rules) {
            boards.push(board.clone());
        }
    }
    boards
}

/// 8–14 messy garbage lines, then up to 10 greedy placements on top.
fn garbage_boards(rules: &RuleConfig, rng: &mut Rng, n: usize) -> Vec<Board> {
    let mut boards = Vec::new();
    let mut out = Vec::new();
    while boards.len() < n {
        let mut board = Board::new(rules.board_width, rules.board_height);
        let mut col = rng.below(rules.board_width as usize);
        for _ in 0..8 + rng.below(7) {
            if rng.chance(0.4) {
                col = rng.below(rules.board_width as usize);
            }
            board.insert_garbage(col as u8, 1, 1);
        }
        for _ in 0..rng.below(11) {
            generate(
                &board,
                rules,
                spawn_state(rules, rng.piece()),
                GenOpts::default(),
                &mut out,
            );
            if out.is_empty() {
                break;
            }
            lock(&mut board, rules, lowest(rules, &out).state);
        }
        if playable(&board, rules) {
            boards.push(board.clone());
        }
    }
    boards
}

type GenFn = fn(&Board, &RuleConfig, PieceState, GenOpts, &mut Vec<Placement>);

/// (calls/s, placements/s) for one piece over a board set, at least MIN_TIME.
fn measure(
    gen: GenFn,
    boards: &[Board],
    rules: &RuleConfig,
    piece: Piece,
    opts: GenOpts,
) -> (f64, f64) {
    let start = spawn_state(rules, piece);
    let mut out = Vec::with_capacity(256);
    let (mut calls, mut placements) = (0u64, 0u64);
    let t0 = Instant::now();
    while t0.elapsed() < MIN_TIME {
        for _ in 0..(64 / boards.len()).max(1) {
            for b in boards {
                gen(black_box(b), rules, start, opts, &mut out);
                placements += black_box(&out).len() as u64;
                calls += 1;
            }
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    (calls as f64 / secs, placements as f64 / secs)
}

fn movegen() {
    let rules = RuleConfig::default();
    let mut rng = Rng(TetrioRng::new(20261206));
    let sets = [
        (
            "empty",
            vec![Board::new(rules.board_width, rules.board_height)],
        ),
        ("mid-game", midgame_boards(&rules, &mut rng, 200)),
        ("garbage", garbage_boards(&rules, &mut rng, 200)),
    ];
    let fmt = |v: f64| {
        if v >= 1e6 {
            format!("{:.2}M", v / 1e6)
        } else {
            format!("{:.1}k", v / 1e3)
        }
    };
    let mut md = String::from(
        "## Move generation\n\n\
         `cargo run --release -p tb-cli --bin bench -- movegen` — single thread, from the spawn state, rules = \
         `RuleConfig::default()` (custom room: SRS+, all-mini+, 180 on, 10×20), `GenOpts::default()`. \
         Board sets (fixed seed): the empty board; 200 mid-game boards from random playouts (greedy lowest \
         placement, 25% random moves); 200 garbage boards (8–14 messy garbage lines + up to 10 greedy placements). \
         Each figure is measured for at least 1 s.\n\n\
         | set | piece | fast calls/s | fast placements/s | reference calls/s | reference placements/s | speedup |\n\
         |---|---|---:|---:|---:|---:|---:|\n",
    );
    for (name, boards) in &sets {
        let (mut fast_total, mut ref_total) = ((0.0, 0.0), (0.0, 0.0));
        let mut rows = Vec::new();
        for piece in Piece::ALL {
            let fast = measure(generate, boards, &rules, piece, GenOpts::default());
            let slow = measure(
                generate_reference,
                boards,
                &rules,
                piece,
                GenOpts::default(),
            );
            // Overall = harmonic combination: time per call averaged over the seven pieces.
            fast_total.0 += 1.0 / fast.0;
            fast_total.1 += fast.1 / fast.0;
            ref_total.0 += 1.0 / slow.0;
            ref_total.1 += slow.1 / slow.0;
            rows.push((piece.to_char().to_string(), fast, slow));
        }
        let overall = |t: (f64, f64)| (7.0 / t.0, t.1 / t.0);
        rows.push(("all".to_string(), overall(fast_total), overall(ref_total)));
        for (piece, fast, slow) in rows {
            let line = format!(
                "| {name} | {piece} | {} | {} | {} | {} | {:.0}× |\n",
                fmt(fast.0),
                fmt(fast.1),
                fmt(slow.0),
                fmt(slow.1),
                fast.0 / slow.0
            );
            print!("{line}");
            md.push_str(&line);
        }
    }

    // find_path over every placement of every piece on the first 50 mid-game boards.
    let mut targets = Vec::new();
    let mut out = Vec::new();
    for b in &sets[1].1[..50] {
        for piece in Piece::ALL {
            let start = spawn_state(&rules, piece);
            generate(b, &rules, start, GenOpts::default(), &mut out);
            targets.extend(out.iter().map(|&p| (b, start, p)));
        }
    }
    let (mut paths, mut keys) = (0u64, 0u64);
    let t0 = Instant::now();
    while t0.elapsed() < MIN_TIME {
        for &(b, start, p) in &targets {
            let path = find_path(b, &rules, start, p, GenOpts::default())
                .expect("placement without a path");
            keys += path.len() as u64;
            paths += 1;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    let line = format!(
        "\nfind_path: {} paths/s ({} targets = every placement of every piece on 50 mid-game boards, {:.2} inputs per path incl. the hard drop).\n",
        fmt(paths as f64 / secs),
        targets.len(),
        keys as f64 / paths as f64
    );
    print!("{line}");
    md.push_str(&line);

    // 20G: the same boards and pieces, all pieces combined as above.
    let twenty_g = GenOpts {
        twenty_g: true,
        ..GenOpts::default()
    };
    md.push_str(
        "\n20G (`GenOpts { twenty_g: true, .. }`: the start slams to the floor, a shift slams, a rotation leaves the \
         piece where its kick put it), same boards, all seven pieces combined:\n\n\
         | set | fast calls/s | fast placements/s | reference calls/s | reference placements/s | speedup | placements per call |\n\
         |---|---:|---:|---:|---:|---:|---:|\n",
    );
    for (name, boards) in &sets {
        let (mut fast_total, mut ref_total) = ((0.0, 0.0), (0.0, 0.0));
        for piece in Piece::ALL {
            let fast = measure(generate, boards, &rules, piece, twenty_g);
            let slow = measure(generate_reference, boards, &rules, piece, twenty_g);
            fast_total.0 += 1.0 / fast.0;
            fast_total.1 += fast.1 / fast.0;
            ref_total.0 += 1.0 / slow.0;
            ref_total.1 += slow.1 / slow.0;
        }
        let (fast, slow) = (
            (7.0 / fast_total.0, fast_total.1 / fast_total.0),
            (7.0 / ref_total.0, ref_total.1 / ref_total.0),
        );
        let line = format!(
            "| {name} 20G | {} | {} | {} | {} | {:.0}× | {:.1} |\n",
            fmt(fast.0),
            fmt(fast.1),
            fmt(slow.0),
            fmt(slow.1),
            fast.0 / slow.0,
            fast.1 / fast.0
        );
        print!("{line}");
        md.push_str(&line);
    }
    write_section(&default_root(), "movegen", &md);
}

// ---------------------------------------------------------------------------------------------------------------
// Bot: search speed and solo strength.

/// The "max" profile with a fixed node budget (deterministic).
fn bot_profile(nodes: u32) -> Profile {
    Profile {
        nodes,
        think_ms: 0,
        ..*Profiles::builtin().get("max").expect("builtin max")
    }
}

fn weight_set(name: &str) -> Weights {
    load_weights(&default_root(), None)
        .unwrap_or_else(|e| panic!("{e}"))
        .get(name)
}

fn preset_rules(name: &str) -> Arc<RuleConfig> {
    Arc::new(preset(name).unwrap_or_else(|| panic!("unknown preset {name:?}")))
}

/// Every 5th position of the first 300 moves of a solo match on `rules` (seed 1).
fn solo_positions(rules: &Arc<RuleConfig>, s: Side) -> Vec<Observation> {
    let mut observations = Vec::new();
    let mut m = Match::new(Arc::clone(rules), 1, 1);
    let mut d = driver(rules, s, 0, 1);
    while m.game(0).pieces() < 300 {
        let Some(f) = d.due(&m) else { break };
        m.advance_to(f);
        if d.due(&m) != Some(m.frame()) {
            continue;
        }
        if m.game(0).pieces().is_multiple_of(5) {
            observations.push(Observation::from_match(&m, 0));
        }
        d.act(&mut m).expect("a move");
    }
    observations
}

fn bot() {
    let rules = preset_rules("custom");
    let weights = weight_set(&rules.name);
    let side = |nodes| Side {
        weights,
        profile: bot_profile(nodes),
    };
    let mut md = String::from(
        "## Bot\n\n\
         `cargo run --release -p tb-cli --bin bench -- bot` — single thread, preset `custom` (40L: preset `40l`), \
         1-seat `versus::Match` driven by `tb_bot::Driver`, profile = builtin `max` with a fixed node budget (6 PPS \
         clock, unlimited width, speculation on), weights from `weights.json`.\n\n",
    );

    // Child evaluations per second on observations of a solo match (every 5th of its first 300 positions).
    let observations = solo_positions(&rules, side(4_000));
    md.push_str(&format!(
        "Search speed over {} positions of a solo match (every 5th of its first 300 moves); \
         each figure is measured for at least 1 s:\n\n\
         | node budget | searches/s | child evaluations/s |\n|---:|---:|---:|\n",
        observations.len()
    ));
    for nodes in [2_000u32, 20_000, 200_000] {
        let mut bot = Bot::new(Arc::clone(&rules), weights, bot_profile(nodes), 7);
        let (mut searches, mut evals) = (0u64, 0u64);
        let t0 = Instant::now();
        'timed: loop {
            for obs in &observations {
                let s = bot.suggest(black_box(obs), &mut || false).expect("a move");
                evals += s.info.nodes;
                searches += 1;
                if t0.elapsed() >= MIN_TIME {
                    break 'timed;
                }
            }
        }
        let secs = t0.elapsed().as_secs_f64();
        let line = format!(
            "| {nodes} | {:.1} | {:.2}M |\n",
            searches as f64 / secs,
            evals as f64 / secs / 1e6
        );
        print!("{line}");
        md.push_str(&line);
    }

    // Solo attack: 10 seeds × 300 pieces at 20 000 nodes.
    let seeds: Vec<u32> = (1..=10).collect();
    let (mut attack, mut lines, mut pieces, mut deaths) = (0u64, 0u64, 0u64, 0);
    for &seed in &seeds {
        let r = solo(&rules, side(20_000), seed, 300, 0.0, 0);
        attack += r.m.game(0).attack_total() as u64;
        lines += r.lines as u64;
        pieces += r.locks as u64;
        deaths += r.m.game(0).is_dead() as u32;
    }
    let line = format!(
        "\nSolo, {} seeds × 300 pieces at 20 000 nodes (no garbage): attack per piece {:.3}, lines per piece {:.3} \
         ({pieces} pieces, {attack} attack, {lines} lines, {deaths} top outs).\n",
        seeds.len(),
        attack as f64 / pieces as f64,
        lines as f64 / pieces as f64,
    );
    print!("{line}");
    md.push_str(&line);

    // 40-line sprint: pieces to 40 lines (100 is the minimum), weights "40l".
    let sprint = preset_rules("40l");
    let counts: Vec<u32> = seeds
        .iter()
        .map(|&seed| {
            let s = Side {
                weights: weight_set("40l"),
                profile: bot_profile(20_000),
            };
            let r = solo(&sprint, s, seed, 1_000, 0.0, 0);
            if r.m.winner() == Some(0) {
                r.locks
            } else {
                u32::MAX
            }
        })
        .collect();
    let done: Vec<u32> = counts.iter().copied().filter(|&c| c != u32::MAX).collect();
    let line = format!(
        "\n40-line sprint (preset `40l`) at 20 000 nodes, weights `40l`, {} seeds: pieces {:?}; mean {:.1}, best {}, \
         {} unfinished.\n",
        seeds.len(),
        done,
        done.iter().sum::<u32>() as f64 / done.len().max(1) as f64,
        done.iter().min().copied().unwrap_or(0),
        counts.len() - done.len(),
    );
    print!("{line}");
    md.push_str(&line);
    write_section(&default_root(), "bot", &md);
}

// ---------------------------------------------------------------------------------------------------------------
// Strength harnesses on `versus::Match`, every seat driven by `tb_bot::Driver`.

/// Command-line options of `duel`, `ffa`, `solo`, `quickplay` and `levels`.
struct Opts {
    a: String,
    b: String,
    games: u32,
    players: usize,
    threads: usize,
    preset: String,
    /// `--pps` / `--nodes`: None = the SPEC's level's own values (see `side`).
    pps: Option<f32>,
    nodes: Option<u32>,
    max_pieces: u32,
    max_frames: u32,
    seed: u32,
    seeds: u32,
    pieces: u32,
    lpm: f32,
    chunk: u16,
    tests: Vec<String>,
    mods: String,
    /// The level table: built-in levels plus `--profiles` (default: the root's `profile.json`).
    profiles: Profiles,
    /// `--root`: the project whose `profile.json` and `weights.json` are read and whose BENCH.md `levels` rewrites
    /// (default `tb_cli::default_root`).
    root: PathBuf,
}

/// Solo tests of `bench solo --tests`.
const SOLO_TESTS: [&str; 5] = ["free", "survival", "40l", "blitz", "zen"];

/// Node budget and PPS of a side whose SPEC names no level (and `--nodes` / `--pps` are not given).
const DEFAULT_NODES: u32 = 4_000;
const DEFAULT_PPS: f32 = 3.0;

fn whole<T: std::str::FromStr>(flag: &str, v: &str) -> Result<T, String> {
    v.parse()
        .map_err(|_| format!("{flag} {v:?} is not a whole number in range"))
}

fn real(flag: &str, v: &str, min_exclusive: bool) -> Result<f32, String> {
    match v.parse::<f32>() {
        Ok(x) if x.is_finite() && (x > 0.0 || (!min_exclusive && x == 0.0)) => Ok(x),
        _ => Err(format!(
            "{flag} {v:?} must be a {} number",
            if min_exclusive {
                "positive"
            } else {
                "non-negative"
            }
        )),
    }
}

impl Opts {
    fn parse(args: &[String], preset: &str, players: usize) -> Result<Opts, String> {
        let mut o = Opts {
            a: String::new(),
            b: String::new(),
            games: 100,
            players,
            threads: 1,
            preset: preset.to_string(),
            pps: None,
            nodes: None,
            max_pieces: 1_000,
            max_frames: 36_000,
            seed: 1,
            seeds: 20,
            pieces: 500,
            lpm: 40.0,
            chunk: 4,
            tests: SOLO_TESTS.map(String::from).to_vec(),
            mods: String::new(),
            profiles: Profiles::builtin(),
            root: default_root(),
        };
        let mut profiles = None;
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            let known = [
                "--a",
                "--b",
                "--games",
                "--players",
                "--threads",
                "--preset",
                "--pps",
                "--nodes",
                "--max-pieces",
                "--max-frames",
                "--seed",
                "--seeds",
                "--pieces",
                "--lpm",
                "--chunk",
                "--tests",
                "--mods",
                "--profiles",
                "--root",
            ];
            if !known.contains(&flag.as_str()) {
                return Err(if flag.starts_with('-') {
                    format!("unknown option {flag}")
                } else {
                    format!("unexpected argument {flag:?}")
                });
            }
            let v = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
            let f = flag.as_str();
            match f {
                "--a" => o.a = v.clone(),
                "--b" => o.b = v.clone(),
                "--games" => o.games = whole(f, v)?,
                "--players" => o.players = whole(f, v)?,
                "--threads" => o.threads = whole(f, v)?,
                "--preset" => o.preset = v.clone(),
                "--pps" => o.pps = Some(real(f, v, true)?),
                "--nodes" => o.nodes = Some(whole(f, v)?),
                "--max-pieces" => o.max_pieces = whole(f, v)?,
                "--max-frames" => o.max_frames = whole(f, v)?,
                "--seed" => o.seed = whole(f, v)?,
                "--seeds" => o.seeds = whole(f, v)?,
                "--pieces" => o.pieces = whole(f, v)?,
                "--lpm" => o.lpm = real(f, v, false)?,
                "--chunk" => o.chunk = whole(f, v)?,
                "--tests" => o.tests = v.split(',').map(String::from).collect(),
                "--mods" => o.mods = v.clone(),
                "--root" => o.root = PathBuf::from(v),
                _ => profiles = Some(PathBuf::from(v)),
            }
        }
        if let Some(t) = o.tests.iter().find(|t| !SOLO_TESTS.contains(&t.as_str())) {
            return Err(format!(
                "unknown solo test {t:?} (known: {})",
                SOLO_TESTS.join(", ")
            ));
        }
        if o.nodes == Some(0) {
            return Err(
                "--nodes must be at least 1 (a time-bound side: a time-bound level, or think_ms= in its SPEC)"
                    .into(),
            );
        }
        if o.games < 1 || o.seeds < 1 || o.threads < 1 || o.max_pieces < 1 {
            return Err("--games, --seeds, --threads and --max-pieces must be at least 1".into());
        }
        if !(1..=MAX_PLAYERS).contains(&o.players) {
            return Err(format!("--players must be 1..={MAX_PLAYERS}"));
        }
        if o.tests.iter().any(|t| t == "survival") && o.lpm > 0.0 && o.chunk == 0 {
            return Err("survival needs --chunk >= 1".into());
        }
        o.profiles = load_profiles(&o.root, profiles.as_deref())?;
        o.rules()?;
        Ok(o)
    }

    fn rules(&self) -> Result<Arc<RuleConfig>, String> {
        let r = preset(&self.preset).ok_or_else(|| {
            format!(
                "unknown preset {:?} (known: {})",
                self.preset,
                preset_names().join(", ")
            )
        })?;
        let mut mods = Vec::new();
        for m in self.mods.split('+').filter(|m| !m.is_empty()) {
            let m: ZenithMod = serde_json::from_value(serde_json::Value::String(m.to_string()))
                .map_err(|_| format!("unknown mod {m:?}"))?;
            mods.push(m);
        }
        let r = if mods.is_empty() {
            r
        } else {
            with_mods(r, &mods)
        };
        r.validate()
            .map_err(|e| format!("invalid rules: {}", e.join("; ")))?;
        Ok(Arc::new(r))
    }
}

/// Parses a SPEC (see the module doc); `set` defaults to the set `rules` play (`WeightSets::for_rules`: the one named
/// like them, else `default`; the hand-set seed under a mod of `SEED_MODS`).
/// Search budget and PPS: the SPEC's `nodes=` / `think_ms=` / `pps=`, else `--nodes` / `--pps`,
/// else those of the SPEC's `level=` (a time-bound level stays time-bound), else `DEFAULT_NODES` / `DEFAULT_PPS`.
/// `nodes` and `think_ms` are one choice: giving one sets the other to 0 (`budget_patch`).
fn side(spec: &str, rules: &RuleConfig, o: &Opts) -> Result<Side, String> {
    let (mut file, mut set, mut level) = (None, None, None);
    let mut overrides = Vec::new();
    for tok in spec.split(',').filter(|t| !t.is_empty()) {
        let (k, v) = tok
            .split_once('=')
            .ok_or_else(|| format!("SPEC item {tok:?} is not key=value"))?;
        match k {
            "file" => file = Some(Path::new(v)),
            "set" => set = Some(v),
            "level" => level = Some(v),
            _ => overrides.push((k, v)),
        }
    }
    let sets = load_weights(&o.root, file)?;
    // an omitted set= takes the rules' set (`WeightSets::for_rules`); a named one must exist
    let mut weights = match set {
        None => sets.for_rules(rules),
        Some(set) => *sets.0.get(set).ok_or_else(|| {
            format!(
                "SPEC set {set:?}: no such weight set in {} (sets: {})",
                file.unwrap_or(&o.root.join("weights.json")).display(),
                sets.0.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        })?,
    };
    let name = level.unwrap_or("max");
    let own = *o.profiles.get(name).ok_or_else(|| {
        format!(
            "unknown level {name:?} (known: {})",
            o.profiles.0.keys().cloned().collect::<Vec<_>>().join(", ")
        )
    })?;
    let mut base = match level {
        Some(_) => own,
        None => Profile {
            nodes: DEFAULT_NODES,
            think_ms: 0,
            pps: DEFAULT_PPS,
            ..own
        },
    };
    if let Some(n) = o.nodes {
        (base.nodes, base.think_ms) = (n, 0);
    }
    base.pps = o.pps.unwrap_or(base.pps);
    let mut profile = serde_json::to_value(base).expect("profile serialises");
    let mut patch = serde_json::Map::new();
    for (k, v) in overrides {
        let weight = k.strip_prefix("w.").unwrap_or(k);
        if profile.get(k).is_some() {
            let v = serde_json::from_str(v).map_err(|_| format!("SPEC {k}: {v:?}"))?;
            patch.insert(k.to_string(), v);
        } else if let Some(i) = Weights::fields().iter().position(|f| f.0 == weight) {
            weights.set(
                i,
                v.parse()
                    .map_err(|_| format!("SPEC {k}: {v:?} is not a number"))?,
            );
        } else {
            return Err(format!(
                "SPEC key {k:?} is neither a Profile nor a Weights field"
            ));
        }
    }
    budget_patch(&mut patch);
    profile.as_object_mut().expect("an object").extend(patch);
    let profile: Profile =
        serde_json::from_value(profile).map_err(|e| format!("SPEC [{spec}]: {e}"))?;
    profile
        .validate()
        .map_err(|e| format!("SPEC [{spec}]: {}", e.join("; ")))?;
    Ok(Side { weights, profile })
}

/// `A=[spec] (nodes N, pps P)`, or `(think_ms T, pps P)` for a time-bound side.
fn describe(name: &str, spec: &str, s: &Side) -> String {
    let budget = if s.profile.nodes > 0 {
        format!("nodes {}", s.profile.nodes)
    } else {
        format!("think_ms {}", s.profile.think_ms)
    };
    format!("{name}=[{spec}] ({budget}, pps {})", s.profile.pps)
}

/// The line under a command's header for each time-bound side among `sides` (name, side).
fn note_time_bound(sides: &[(&str, &Side)]) {
    for (name, s) in sides.iter().filter(|(_, s)| s.profile.nodes == 0) {
        println!(
            "  {name} is time-bound ({} ms per move on the real clock): its results depend on this machine and its \
             load and are not reproducible",
            s.profile.think_ms
        );
    }
}

/// Mirrored 1v1 matches: job 2k plays seed k with A in seat 0, job 2k + 1 the same seed with the seats swapped.
fn duel(o: &Opts) -> Result<(), String> {
    let rules = o.rules()?;
    let sides = [side(&o.a, &rules, o)?, side(&o.b, &rules, o)?];
    let pairs = o.games.div_ceil(2) as usize;
    let limit = frame_limit(&sides, o.max_pieces);
    let t0 = Instant::now();
    let games = parallel(2 * pairs, o.threads, 50, |j| {
        let swap = j % 2 == 1;
        let seats = if swap { [sides[1], sides[0]] } else { sides };
        (
            swap,
            play_match(&rules, &seats, o.seed + (j / 2) as u32, limit),
        )
    });
    let (mut w, mut d, mut l, mut adj) = (0u32, 0u32, 0u32, 0u32);
    let (mut attack, mut pieces, mut kills) = ([0u64; 2], [0u64; 2], [0u64; 2]);
    let mut play = [Play::default(); 2];
    // per side its rates in every match, the two matches on one seed summed
    let mut rates = [vec![[0.0; 3]; pairs], vec![[0.0; 3]; pairs]];
    for (j, (swap, g)) in games.iter().enumerate() {
        // seat of side A
        let a = *swap as usize;
        match g.first[a] {
            1.0 => w += 1,
            0.0 => l += 1,
            _ => d += 1,
        }
        adj += g.adjudicated as u32;
        for side in 0..2 {
            let seat = side ^ a;
            attack[side] += g.attack[seat] as u64;
            pieces[side] += g.pieces[seat] as u64;
            kills[side] += g.kills[seat] as u64;
            play[side].merge(&g.play[seat]);
            let own = g.play[seat].rates(g.pieces[seat] as u64);
            for (sum, x) in rates[side][j / 2].iter_mut().zip(own) {
                *sum += x;
            }
        }
    }
    let n = games.len() as f64;
    let score = (w as f64 + d as f64 / 2.0) / n;
    let (lo, hi) = wilson(score, n);
    println!(
        "duel preset={} {} {}",
        o.preset,
        describe("A", &o.a, &sides[0]),
        describe("B", &o.b, &sides[1])
    );
    note_time_bound(&[("A", &sides[0]), ("B", &sides[1])]);
    println!(
        "  games {} (A W{w} D{d} L{l}, {adj} adjudicated): A score {:.3} [{:.3}, {:.3}], Elo {:+.0} [{:+.0}, {:+.0}]",
        games.len(),
        score,
        lo,
        hi,
        elo(score),
        elo(lo),
        elo(hi)
    );
    side_lines(&attack, &pieces, &kills, n);
    for (side, name) in ["A", "B"].iter().enumerate() {
        play_lines(name, &play[side], pieces[side]);
        per_match_line(&rates[side]);
    }
    println!("  {:.0} s", t0.elapsed().as_secs_f64());
    Ok(())
}

/// A side's PPS, APM and VS with every match counted once, as TETR.IO averages a player's games: pooled over all
/// minutes (`play_lines`) a marathon that no person plays weighs as much as a dozen usual matches. `sums`: per seed
/// the sums of the rates in its two mirrored matches. ±: standard error over the seeds (a level against itself plays
/// the same match twice).
fn per_match_line(sums: &[[f64; 3]]) {
    let n = sums.len() as f64;
    let figures: Vec<String> = ["PPS", "APM", "VS"]
        .iter()
        .enumerate()
        .map(|(k, name)| {
            let mean = sums.iter().map(|x| x[k] / 2.0).sum::<f64>() / n;
            let var = sums
                .iter()
                .map(|x| (x[k] / 2.0 - mean).powi(2))
                .sum::<f64>()
                / (n - 1.0);
            let digits = if k == 0 { 3 } else { 2 };
            if n > 1.0 {
                format!("{name} {mean:.digits$} ± {:.digits$}", (var / n).sqrt())
            } else {
                format!("{name} {mean:.digits$}")
            }
        })
        .collect();
    println!(
        "     per match: {} (every match counts once; the line above pools all minutes)",
        figures.join(", ")
    );
}

/// A side's play as TETR.IO counts it, over its minutes of play (each seat's own): PPS, APM and VS (`Play::rates`),
/// the share of the attack by the kind of lock that sent it, the T pieces that scored a T-spin, the clears of one
/// line; with the human layer the chances met and given up by kind, the weaker placements, the skims and the moves
/// that let a finishing blow go.
fn play_lines(name: &str, p: &Play, pieces: u64) {
    let [pps, apm, vs] = p.rates(pieces);
    let share = |x: u32| 100.0 * x as f64 / p.raw.max(1) as f64;
    let sources: Vec<String> = SOURCES
        .iter()
        .zip(p.by_source)
        .map(|(s, x)| format!("{s} {:.0}%", share(x)))
        .collect();
    println!(
        "  {name}: PPS {pps:.3}, APM {apm:.2}, VS {vs:.2}; attack: {}; T-spins {:.0}% of {} T pieces; singles {:.0}% \
         of {} clears",
        sources.join(", "),
        100.0 * p.t_spins as f64 / p.t_pieces.max(1) as f64,
        p.t_pieces,
        100.0 * p.singles as f64 / p.clears.max(1) as f64,
        p.clears
    );
    if p.chances.iter().sum::<u32>() + p.weaker + p.skims + p.finishes > 0 {
        // in the order of `Chance::ALL`
        let kinds: Vec<String> = ["four lines", "T-spins", "all clears", "other spins"]
            .iter()
            .zip(p.given_up.iter().zip(p.chances))
            .map(|(name, (given, of))| {
                let rate = 100.0 * *given as f64 / of.max(1) as f64;
                format!("{name} {given} of {of} ({rate:.0}%)")
            })
            .collect();
        println!(
            "     given up: {}; weaker placements {} ({:.1}% of pieces), skims {} ({:.1}%), finish let go {} moves",
            kinds.join(", "),
            p.weaker,
            100.0 * p.weaker as f64 / pieces.max(1) as f64,
            p.skims,
            100.0 * p.skims as f64 / pieces.max(1) as f64,
            p.finishes
        );
    }
}

fn side_lines(attack: &[u64; 2], pieces: &[u64; 2], kills: &[u64; 2], games: f64) {
    for (side, name) in ["A", "B"].iter().enumerate() {
        println!(
            "  {name}: attack/piece {:.3}, pieces/game {:.1}, kill-mode moves {:.2}%",
            attack[side] as f64 / pieces[side].max(1) as f64,
            pieces[side] as f64 / games,
            100.0 * kills[side] as f64 / pieces[side].max(1) as f64
        );
    }
}

/// N-player free-for-all: seat i plays side A when i + game is even, else B (every seat alternates).
fn ffa(o: &Opts) -> Result<(), String> {
    if o.players < 2 {
        return Err(format!(
            "ffa needs --players 2..={MAX_PLAYERS} (both sides play)"
        ));
    }
    let rules = o.rules()?;
    let sides = [side(&o.a, &rules, o)?, side(&o.b, &rules, o)?];
    let limit = frame_limit(&sides, o.max_pieces);
    let n = o.players;
    let side_of = |game: usize, seat: usize| (seat + game) % 2;
    let t0 = Instant::now();
    let games = parallel(o.games as usize, o.threads, 10, |j| {
        let seats: Vec<Side> = (0..n).map(|i| sides[side_of(j, i)]).collect();
        play_match(&rules, &seats, o.seed + j as u32, limit)
    });
    let (mut place, mut count, mut wins) = ([0f64; 2], [0u64; 2], [0f64; 2]);
    let (mut attack, mut pieces, mut kills) = ([0u64; 2], [0u64; 2], [0u64; 2]);
    let mut adj = 0;
    for (j, g) in games.iter().enumerate() {
        adj += g.adjudicated as u32;
        for seat in 0..n {
            let s = side_of(j, seat);
            place[s] += g.place[seat];
            count[s] += 1;
            wins[s] += g.first[seat];
            attack[s] += g.attack[seat] as u64;
            pieces[s] += g.pieces[seat] as u64;
            kills[s] += g.kills[seat] as u64;
        }
    }
    println!(
        "ffa preset={} players={n} {} {}",
        o.preset,
        describe("A", &o.a, &sides[0]),
        describe("B", &o.b, &sides[1])
    );
    note_time_bound(&[("A", &sides[0]), ("B", &sides[1])]);
    println!(
        "  games {} ({adj} adjudicated): mean placement A {:.2}, B {:.2} (expected {:.2}); wins A {:.1}, B {:.1}",
        games.len(),
        place[0] / count[0].max(1) as f64,
        place[1] / count[1].max(1) as f64,
        (n as f64 + 1.0) / 2.0,
        wins[0],
        wins[1]
    );
    let seats_per_side = [count[0] as f64, count[1] as f64];
    for (s, name) in ["A", "B"].iter().enumerate() {
        println!(
            "  {name}: attack/piece {:.3}, pieces/seat {:.1}, kill-mode moves {:.2}%",
            attack[s] as f64 / pieces[s].max(1) as f64,
            pieces[s] as f64 / seats_per_side[s].max(1.0),
            100.0 * kills[s] as f64 / pieces[s].max(1) as f64
        );
    }
    println!("  {:.0} s", t0.elapsed().as_secs_f64());
    Ok(())
}

/// K bots in one Quick Play match per game (mods from `--mods`): final altitude, floor, survival and placement by
/// final altitude.
fn quickplay(o: &Opts) -> Result<(), String> {
    let rules = o.rules()?;
    let a = side(&o.a, &rules, o)?;
    let n = o.players;
    let t0 = Instant::now();
    let games = parallel(o.games as usize, o.threads, 5, |j| {
        play_match(&rules, &vec![a; n], o.seed + j as u32, o.max_frames)
    });
    let seats = (games.len() * n) as f64;
    let alt: f64 = games.iter().flat_map(|g| g.altitude.iter()).sum();
    let floor: f64 = games
        .iter()
        .flat_map(|g| g.floor.iter())
        .map(|&f| f as f64)
        .sum();
    // frames until the top out (runs still going: the frame limit)
    let survival: f64 = games
        .iter()
        .flat_map(|g| g.out.iter())
        .map(|&f| f.unwrap_or(o.max_frames) as f64)
        .sum();
    let best = games
        .iter()
        .map(|g| g.altitude.iter().copied().fold(0.0, f64::max))
        .sum::<f64>();
    let pieces: u64 = games
        .iter()
        .flat_map(|g| g.pieces.iter())
        .map(|&p| p as u64)
        .sum();
    let attack: u64 = games
        .iter()
        .flat_map(|g| g.attack.iter())
        .map(|&p| p as u64)
        .sum();
    println!(
        "quickplay players={n} mods=[{}] {} max-frames={}",
        o.mods,
        describe("A", &o.a, &a),
        o.max_frames
    );
    note_time_bound(&[("A", &a)]);
    println!(
        "  games {}: mean final altitude {:.1} m (winner {:.1} m), mean floor {:.2}, survival {:.0} frames, \
         attack/piece {:.3}, {} with a run still going at the frame limit",
        games.len(),
        alt / seats,
        best / games.len() as f64,
        floor / seats,
        survival / seats,
        attack as f64 / pieces.max(1) as f64,
        games.iter().filter(|g| g.adjudicated).count()
    );
    println!("  {:.0} s", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Solo tests on 1-seat matches: free play and survival on `--preset`, 40L / Blitz / Zen on their presets.
fn solo_tests(o: &Opts) -> Result<(), String> {
    let seeds: Vec<u32> = (o.seed..o.seed + o.seeds).collect();
    let a = side(&o.a, &*o.rules()?, o)?;
    println!(
        "solo preset={} {} seeds={}",
        o.preset,
        describe("A", &o.a, &a),
        o.seeds
    );
    note_time_bound(&[("A", &a)]);
    for test in &o.tests {
        let test = test.as_str();
        let t0 = Instant::now();
        match test {
            "free" | "survival" => {
                let rules = o.rules()?;
                let s = side(&o.a, &rules, o)?;
                let lpm = if test == "survival" { o.lpm } else { 0.0 };
                let ms = parallel(seeds.len(), o.threads, usize::MAX, |k| {
                    solo(&rules, s, seeds[k], o.pieces, lpm, o.chunk)
                });
                let pieces: u64 = ms.iter().map(|r| r.locks as u64).sum();
                let attack: u64 = ms.iter().map(|r| r.m.game(0).attack_total() as u64).sum();
                let lines: u64 = ms.iter().map(|r| r.lines as u64).sum();
                let deaths = ms.iter().filter(|r| r.m.game(0).is_dead()).count();
                let minutes: f64 = ms.iter().map(|r| r.m.frame() as f64 / 3600.0).sum();
                let received: u32 = ms.iter().map(|r| r.received).sum();
                println!(
                    "  {test} ({} pieces{}): pieces {:.1}, attack/piece {:.3}, lines/piece {:.3}, PPS {:.3}, \
                     {deaths} top outs",
                    o.pieces,
                    if lpm > 0.0 {
                        format!(
                            ", {lpm} lines/min in chunks of {} (received {:.1}/min)",
                            o.chunk,
                            received as f64 / minutes
                        )
                    } else {
                        String::new()
                    },
                    pieces as f64 / ms.len() as f64,
                    attack as f64 / pieces.max(1) as f64,
                    lines as f64 / pieces.max(1) as f64,
                    pieces as f64 / (minutes * 60.0)
                );
            }
            "40l" => {
                let rules = preset_rules("40l");
                let s = side(&o.a, &rules, o)?;
                let ms = parallel(seeds.len(), o.threads, usize::MAX, |k| {
                    solo(&rules, s, seeds[k], 1_000, 0.0, 0)
                });
                let won: Vec<&tb_cli::Solo> =
                    ms.iter().filter(|r| r.m.winner() == Some(0)).collect();
                let done: Vec<u32> = won.iter().map(|r| r.locks).collect();
                let k = won.len().max(1) as f64;
                println!(
                    "  40l: mean {:.2} pieces, best {}, worst {}, {} unfinished; time {:.1} s, {:.0}% of lines by \
                     quads",
                    done.iter().sum::<u32>() as f64 / done.len().max(1) as f64,
                    done.iter().min().copied().unwrap_or(0),
                    done.iter().max().copied().unwrap_or(0),
                    ms.len() - done.len(),
                    won.iter().map(|r| r.m.frame() as f64 / 60.0).sum::<f64>() / k,
                    100.0 * won.iter().map(|r| r.quad_lines).sum::<u32>() as f64
                        / won.iter().map(|r| r.lines).sum::<u32>().max(1) as f64
                );
            }
            "blitz" => {
                let rules = preset_rules("blitz");
                let s = side(&o.a, &rules, o)?;
                let ms = parallel(seeds.len(), o.threads, usize::MAX, |k| {
                    solo(&rules, s, seeds[k], u32::MAX, 0.0, 0)
                });
                let mut scores: Vec<u64> = ms.iter().map(|r| r.m.game(0).score()).collect();
                scores.sort_unstable();
                let lines: u64 = ms.iter().map(|r| r.lines as u64).sum();
                println!(
                    "  blitz (2 min): mean score {:.0}, median {}, lines/game {:.1}, {} top outs",
                    scores.iter().sum::<u64>() as f64 / scores.len() as f64,
                    scores[scores.len() / 2],
                    lines as f64 / ms.len() as f64,
                    ms.iter().filter(|r| r.m.game(0).is_dead()).count()
                );
            }
            "zen" => {
                let rules = preset_rules("zen");
                let s = side(&o.a, &rules, o)?;
                let ms = parallel(seeds.len(), o.threads, usize::MAX, |k| {
                    solo(&rules, s, seeds[k], o.pieces, 0.0, 0)
                });
                let n = ms.len() as f64;
                let locks: u64 = ms.iter().map(|r| r.locks as u64).sum();
                println!(
                    "  zen ({} pieces): score {:.0}, zen level {:.1}, lines/piece {:.3}",
                    o.pieces,
                    ms.iter().map(|r| r.m.game(0).score() as f64).sum::<f64>() / n,
                    ms.iter()
                        .map(|r| r.m.game(0).zen_level() as f64)
                        .sum::<f64>()
                        / n,
                    ms.iter().map(|r| r.lines as f64).sum::<f64>() / locks.max(1) as f64
                );
            }
            other => unreachable!("solo test {other:?} passed Opts::parse"),
        }
        println!("    ({:.0} s)", t0.elapsed().as_secs_f64());
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// Levels: compute per move, sustained PPS and 40L time of every level of the level table.

/// One level's measurements.
struct LevelRow {
    name: String,
    profile: Profile,
    mean_ms: f64,
    p99_ms: f64,
    nodes: f64,
    /// Pieces locked ÷ game seconds over the paced solo runs (`paced_run`), as shipped and with finesse_error 0.
    sustained: f64,
    sustained_clean: f64,
    /// Mean pieces locked per paced run, as shipped and with finesse_error 0.
    locks: f64,
    locks_clean: f64,
    /// Pieces of the finished 40L runs; unfinished runs.
    pieces: Vec<u32>,
    unfinished: usize,
    /// Mean game seconds (match frames / 60) of the finished runs.
    seconds: f64,
}

/// Frames of one paced solo run of `bench levels` (60 game seconds).
const PACED_FRAMES: u32 = 3_600;

/// A paced solo run of `s` on `rules` (no garbage) for `PACED_FRAMES` frames or until it tops out, as the harness
/// plays it (`tb_cli::driver`: locks `frames_after_lock` apart, the time finesse errors waste included): (pieces
/// locked, game seconds played).
fn paced_run(rules: &Arc<RuleConfig>, s: Side, seed: u32) -> (u32, f64) {
    let mut m = Match::new(Arc::clone(rules), 1, seed);
    let mut d = [driver(rules, s, 0, seed)];
    let mut locks = 0;
    run(&mut m, &mut d, PACED_FRAMES - 1, &mut |_, _, _, _| {
        locks += 1
    });
    let frames = if m.game(0).outcome().is_some() {
        m.frame().min(PACED_FRAMES)
    } else {
        PACED_FRAMES
    };
    (locks, frames as f64 / 60.0)
}

/// Times `Bot::suggest` of `profile` over `positions` (one search each; a time-bound profile thinks its `think_ms`
/// on the real clock): (mean ms, p99 ms, mean nodes).
fn time_moves(
    rules: &Arc<RuleConfig>,
    weights: Weights,
    profile: Profile,
    positions: &[Observation],
) -> (f64, f64, f64) {
    let mut bot = Bot::new(Arc::clone(rules), weights, profile, 7);
    let budget = Duration::from_millis(profile.think_ms as u64);
    let (mut ms, mut nodes) = (Vec::new(), 0u64);
    for obs in positions {
        let t0 = Instant::now();
        let s = if profile.nodes == 0 {
            bot.suggest(black_box(obs), &mut || t0.elapsed() >= budget)
        } else {
            bot.suggest(black_box(obs), &mut || false)
        };
        ms.push(t0.elapsed().as_secs_f64() * 1e3);
        nodes += s.map_or(0, |s| s.info.nodes);
    }
    ms.sort_by(f64::total_cmp);
    let n = ms.len().max(1);
    let p99 = ms[(n * 99).div_ceil(100).max(1) - 1];
    (
        ms.iter().sum::<f64>() / n as f64,
        p99,
        nodes as f64 / n as f64,
    )
}

fn levels(o: &Opts) -> Result<(), String> {
    announce(&o.root, "levels");
    let custom = preset_rules("custom");
    let sprint = preset_rules("40l");
    let sets = load_weights(&o.root, None)?;
    let positions = solo_positions(
        &custom,
        Side {
            weights: sets.get("custom"),
            profile: bot_profile(4_000),
        },
    );
    let seeds: Vec<u32> = (o.seed..o.seed + o.seeds).collect();
    // the built-in order first, then any further level of the table
    let mut names: Vec<&String> = LEVELS
        .iter()
        .filter_map(|l| o.profiles.0.get_key_value(*l).map(|(k, _)| k))
        .collect();
    names.extend(
        o.profiles
            .0
            .keys()
            .filter(|k| !LEVELS.contains(&k.as_str())),
    );
    let mut rows = Vec::new();
    for name in names {
        let profile = o.profiles.0[name];
        let t0 = Instant::now();
        note_time_bound(&[(
            name,
            &Side {
                weights: sets.get("custom"),
                profile,
            },
        )]);
        let (mean_ms, p99_ms, nodes) = time_moves(&custom, sets.get("custom"), profile, &positions);
        // time-bound levels run one at a time (their searches are timed); node-bound ones in parallel
        let threads = if profile.nodes == 0 { 1 } else { o.threads };
        let paced = |finesse_error: f32| -> (f64, f64) {
            let s = Side {
                weights: sets.get("custom"),
                profile: Profile {
                    finesse_error,
                    ..profile
                },
            };
            let runs = parallel(seeds.len(), threads, usize::MAX, |k| {
                paced_run(&custom, s, seeds[k])
            });
            let locks: u32 = runs.iter().map(|r| r.0).sum();
            let seconds: f64 = runs.iter().map(|r| r.1).sum();
            (locks as f64 / seconds, locks as f64 / runs.len() as f64)
        };
        let (sustained, locks) = paced(profile.finesse_error);
        let (sustained_clean, locks_clean) = if profile.finesse_error > 0.0 {
            paced(0.0)
        } else {
            (sustained, locks)
        };
        let s = Side {
            weights: sets.get("40l"),
            profile,
        };
        let runs = parallel(seeds.len(), threads, usize::MAX, |k| {
            solo(&sprint, s, seeds[k], 1_000, 0.0, 0)
        });
        let done: Vec<&tb_cli::Solo> = runs.iter().filter(|r| r.m.winner() == Some(0)).collect();
        let seconds =
            done.iter().map(|r| r.m.frame() as f64 / 60.0).sum::<f64>() / done.len().max(1) as f64;
        let row = LevelRow {
            name: name.clone(),
            profile,
            mean_ms,
            p99_ms,
            nodes,
            sustained,
            sustained_clean,
            locks,
            locks_clean,
            pieces: done.iter().map(|r| r.locks).collect(),
            unfinished: runs.len() - done.len(),
            seconds,
        };
        println!(
            "{}: {:.2} ms per move (p99 {:.2} ms, {:.0} nodes, fits one piece interval: {}), sustained {:.3} PPS of \
             {} ({:.1} pieces per {PACED_FRAMES}-frame run; finesse_error 0: {:.3} PPS, {:.1} pieces), 40L {:?} \
             pieces, {} unfinished, {} ({:.0} s wall)",
            row.name,
            row.mean_ms,
            row.p99_ms,
            row.nodes,
            yes_no(fits(&row)),
            row.sustained,
            row.profile.pps,
            row.locks,
            row.sustained_clean,
            row.locks_clean,
            row.pieces,
            row.unfinished,
            if row.pieces.is_empty() {
                "—".to_string()
            } else {
                format!("{:.1} s", row.seconds)
            },
            t0.elapsed().as_secs_f64()
        );
        rows.push(row);
    }
    let mut md = format!(
        "## Difficulty levels: compute per move, sustained PPS, 40L time\n\n\
         `cargo run --release -p tb-cli --bin bench -- levels --seeds {}` — single thread per search. Compute per \
         move: `Bot::suggest` once on each of {} positions of a solo match (`custom`, weights `custom`); a \
         time-bound level thinks its `think_ms` on the real clock, so its row depends on this machine and its load. \
         The game clock does not wait for a search: \"p99 fits\" says whether the 99th-percentile compute per move \
         fits into one piece interval (`frames_per_piece(pps)` / 60 s) on this machine. Sustained PPS: pieces locked \
         ÷ game seconds over paced solo runs of {PACED_FRAMES} frames on `custom` (weights `custom`, seeds {}..={}, \
         no garbage) as the harness paces a level: one lock every `frames_after_lock` frames, ⌈60 / pps⌉ plus the \
         time of the keys a finesse error wasted (a level with the human layer: each piece its own time, its PPS \
         the average, not a cap; NOTES.md §3.6); in parentheses the same runs with finesse_error 0. 40L: preset \
         `40l`, weights `40l`, the same seeds, played at the level's pace; time = match frames / 60, mean of the \
         finished runs.\n\n\
         | level | PPS cap | search | CPU per move (mean / p99) | p99 fits | nodes per move | sustained PPS \
         (finesse_error 0) | 40L pieces (mean, best / worst) | 40L time |\n|---|---:|---:|---:|:---:|---:|---:|---:|---:|\n",
        o.seeds,
        positions.len(),
        seeds[0],
        seeds[seeds.len() - 1],
    );
    for r in &rows {
        let search = if r.profile.nodes == 0 {
            format!("{} ms", r.profile.think_ms)
        } else {
            format!("{} nodes", r.profile.nodes)
        };
        let (pieces, time) = if r.pieces.is_empty() {
            ("—".to_string(), "—".to_string())
        } else {
            (
                format!(
                    "{:.1} ({} / {})",
                    r.pieces.iter().sum::<u32>() as f64 / r.pieces.len() as f64,
                    r.pieces.iter().min().unwrap(),
                    r.pieces.iter().max().unwrap()
                ),
                format!("{:.1} s", r.seconds),
            )
        };
        let unfinished = if r.unfinished > 0 {
            format!(", {} unfinished", r.unfinished)
        } else {
            String::new()
        };
        md.push_str(&format!(
            "| {} | {} | {search} | {:.2} / {:.2} ms | {} | {:.0} | {:.2} ({:.2}) | {pieces}{unfinished} | {time} |\n",
            r.name,
            r.profile.pps,
            r.mean_ms,
            r.p99_ms,
            yes_no(fits(r)),
            r.nodes,
            r.sustained,
            r.sustained_clean
        ));
    }
    write_section(&o.root, "levels", &md);
    Ok(())
}

/// The level's p99 compute per move fits into one piece interval (`frames_per_piece(pps)` frames).
fn fits(r: &LevelRow) -> bool {
    r.p99_ms <= frames_per_piece(r.profile.pps) as f64 * 1000.0 / 60.0
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sides(nodes: u32) -> [Side; 2] {
        let o = Opts::parse(&["--nodes".to_string(), nodes.to_string()], "custom", 2).unwrap();
        [
            side("", &RuleConfig::default(), &o).unwrap(),
            side("", &RuleConfig::default(), &o).unwrap(),
        ]
    }

    #[test]
    fn piece_cap_is_exact() {
        let s = sides(200);
        let r = play_match(&preset_rules("custom"), &s, 1, frame_limit(&s, 40));
        assert!(r.adjudicated);
        assert_eq!(r.pieces, [40, 40]);
    }

    #[test]
    fn same_frame_top_outs_and_equal_keys_are_draws() {
        let rules = preset_rules("classic");
        let s = sides(300);
        let mut double = 0;
        for seed in 1..=20 {
            let r = play_match(&rules, &s, seed, frame_limit(&s, 1000));
            let both = r.out[0].is_some() && r.out[0] == r.out[1];
            assert_eq!(
                r.place == [1.5, 1.5],
                both,
                "seed {seed}: {:?} {:?}",
                r.place,
                r.out
            );
            if both {
                assert_eq!(r.first, [0.5, 0.5]);
                double += 1;
            }
        }
        assert!(double > 0);
        // identical bots in a mirrored position until the limit
        let r = play_match(&preset_rules("custom"), &s, 1, frame_limit(&s, 30));
        assert!(r.adjudicated);
        assert_eq!((r.place, r.first), (vec![1.5, 1.5], vec![0.5, 0.5]));
    }

    #[test]
    fn quick_play_runs_go_on_after_the_match_is_decided() {
        let o = Opts::parse(
            &["--mods", "expert+messy+volatile+allspin+doublehole"].map(String::from),
            "quick-play",
            3,
        )
        .unwrap();
        let a = side("nodes=200", &RuleConfig::default(), &o).unwrap();
        for seed in 1..=2 {
            let r = play_match(&o.rules().unwrap(), &[a; 3], seed, 30_000);
            assert!(
                r.out.iter().all(Option::is_some),
                "seed {seed}: {:?}",
                r.out
            );
            assert!(!r.adjudicated);
            for p in 0..3 {
                for q in 0..3 {
                    if r.altitude[p] > r.altitude[q] {
                        assert!(r.place[p] < r.place[q], "seed {seed}: {:?}", r.altitude);
                    }
                }
            }
        }
    }

    #[test]
    fn reversed_mods_are_played_alone() {
        for m in ZenithMod::IMPLEMENTED
            .into_iter()
            .filter(|m| m.is_reversed())
        {
            let name = serde_json::to_value(m).unwrap();
            let o = Opts::parse(
                &["--mods", name.as_str().unwrap()].map(String::from),
                "quick-play",
                2,
            )
            .unwrap();
            let a = side("nodes=200", &RuleConfig::default(), &o).unwrap();
            let r = play_match(&o.rules().unwrap(), &[a; 2], 1, 3_000);
            // (both seats play; some reversed mods top bots out early: Volatile reversed's 14-row field under tripled
            // garbage, All-Spin reversed's twenty wound lines per dupe)
            assert!(r.pieces.iter().all(|&p| p > 20), "{m:?}: {:?}", r.pieces);
            let mixed = format!("messy+{}", name.as_str().unwrap());
            let refused = Opts::parse(&["--mods", &mixed].map(String::from), "quick-play", 2);
            assert!(
                refused
                    .as_ref()
                    .is_err_and(|e| e.starts_with("invalid rules")),
                "{mixed}"
            );
        }
    }

    #[test]
    fn survival_delivers_every_chunk() {
        // a chunk every 12 frames, a piece every 20
        let s = sides(200)[0];
        let r = solo(&preset_rules("custom"), s, 1, 30, 1200.0, 4);
        let due = (r.m.frame() - 1) / 12;
        assert!(
            r.received >= 4 * due - 4 && r.received <= 4 * due + 4,
            "{} for {due}",
            r.received
        );
    }

    #[test]
    #[should_panic(expected = "chunk")]
    fn survival_needs_a_chunk() {
        solo(&preset_rules("custom"), sides(200)[0], 1, 30, 40.0, 0);
    }

    fn parse(args: &[&str]) -> Result<Opts, String> {
        Opts::parse(
            &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            "custom",
            2,
        )
    }

    #[test]
    fn bad_options_are_errors_not_panics() {
        for (args, msg) in [
            (vec!["--games"], "--games needs a value"),
            (vec!["--bogus"], "unknown option --bogus"),
            (vec!["--bogus", "1"], "unknown option --bogus"),
            (vec!["stray"], "unexpected argument \"stray\""),
            (
                vec!["--games", "x"],
                "--games \"x\" is not a whole number in range",
            ),
            (
                vec!["--games", "-3"],
                "--games \"-3\" is not a whole number in range",
            ),
            (
                vec!["--pps", "inf"],
                "--pps \"inf\" must be a positive number",
            ),
            (vec!["--pps", "0"], "--pps \"0\" must be a positive number"),
            (
                vec!["--lpm", "nan"],
                "--lpm \"nan\" must be a non-negative number",
            ),
            (
                vec!["--nodes", "0"],
                "--nodes must be at least 1 (a time-bound side: a time-bound level, or think_ms= in its SPEC)",
            ),
            (
                vec!["--tests", "free,sprint"],
                "unknown solo test \"sprint\" (known: free, survival, 40l, blitz, zen)",
            ),
            (vec!["--chunk", "0"], "survival needs --chunk >= 1"),
            (vec!["--mods", "speedy"], "unknown mod \"speedy\""),
        ] {
            assert_eq!(parse(&args).err().as_deref(), Some(msg), "{args:?}");
        }
        assert!(parse(&["--preset", "nope"])
            .err()
            .unwrap_or_default()
            .starts_with("unknown preset \"nope\""));
        let o = parse(&[]).unwrap();
        for (spec, msg) in [
            ("level=nope", "unknown level \"nope\""),
            ("nodes", "SPEC item \"nodes\" is not key=value"),
            (
                "colour=1",
                "SPEC key \"colour\" is neither a Profile nor a Weights field",
            ),
            ("pps=0", "SPEC [pps=0]: pps: 0 is out of range"),
            ("nodes=x", "SPEC nodes: \"x\""),
            ("file=/no/such/weights.json", "/no/such/weights.json: "),
        ] {
            let e = side(spec, &RuleConfig::default(), &o)
                .err()
                .unwrap_or_default();
            assert!(e.starts_with(msg), "{spec}: {e}");
        }
    }

    #[test]
    fn a_side_plays_its_preset_s_weights_and_its_level_s_budget() {
        /// The test's directory; it goes with the test, passed or failed.
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("tb bench sides {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = Dir(dir);
        let file = dir.0.join("weights.json");
        let mut tuned = Weights::default();
        tuned.set(0, tuned.get(0) + 1.0);
        std::fs::write(
            &file,
            serde_json::json!({"default": Weights::default(), "tetra-league-s2": tuned})
                .to_string(),
        )
        .unwrap();
        let f = file.to_str().unwrap();
        let o = parse(&["--preset", "tetra-league-s2"]).unwrap();
        // the preset's own set unless `set=` names another
        assert_eq!(
            side(&format!("file={f}"), &o.rules().unwrap(), &o)
                .unwrap()
                .weights,
            tuned
        );
        assert_eq!(
            side(&format!("file={f},set=default"), &o.rules().unwrap(), &o)
                .unwrap()
                .weights,
            Weights::default()
        );
        // Quick Play plays its own set, under Double Hole reversed the hand-set seed (`WeightSets::for_rules`)
        std::fs::write(
            &file,
            serde_json::json!({"default": Weights::default(), "quick-play": tuned}).to_string(),
        )
        .unwrap();
        let qp = parse(&["--preset", "quick-play"]).unwrap();
        let dhr = parse(&["--preset", "quick-play", "--mods", "doublehole_reversed"]).unwrap();
        assert_eq!(
            side(&format!("file={f}"), &qp.rules().unwrap(), &qp)
                .unwrap()
                .weights,
            tuned
        );
        assert_eq!(
            side(&format!("file={f}"), &dhr.rules().unwrap(), &dhr)
                .unwrap()
                .weights,
            Weights::default()
        );
        assert_eq!(
            side(
                &format!("file={f},set=quick-play"),
                &dhr.rules().unwrap(),
                &dhr
            )
            .unwrap()
            .weights,
            tuned
        );
        // a level brings its own budget and PPS; --nodes / --pps and the SPEC override them
        let hard = *Profiles::builtin().get("hard").unwrap();
        let s = side("level=hard", &RuleConfig::default(), &o)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.pps), (hard.nodes, hard.pps));
        let o2 = parse(&["--nodes", "500", "--pps", "2"]).unwrap();
        let s = side("level=hard", &RuleConfig::default(), &o2)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.pps), (500, 2.0));
        let s = side("level=hard,nodes=700", &RuleConfig::default(), &o2)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.pps), (700, 2.0));
        // no level: 4 000 nodes at 3 PPS (node-bound)
        let s = side("", &RuleConfig::default(), &o).unwrap().profile;
        assert_eq!(
            (s.nodes, s.think_ms, s.pps),
            (DEFAULT_NODES, 0, DEFAULT_PPS)
        );
        // the time-bound max level stays time-bound at its PPS; nodes= or --nodes make it node-bound
        let max = *Profiles::builtin().get("max").unwrap();
        let s = side("level=max", &RuleConfig::default(), &o)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.think_ms, s.pps), (0, max.think_ms, max.pps));
        let s = side("level=max,nodes=900", &RuleConfig::default(), &o)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.think_ms, s.pps), (900, 0, max.pps));
        let s = side("level=max", &RuleConfig::default(), &o2)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.think_ms, s.pps), (500, 0, 2.0));
        // think_ms= makes a node-bound level time-bound; both positive is refused
        let s = side("level=hard,think_ms=40", &RuleConfig::default(), &o)
            .unwrap()
            .profile;
        assert_eq!((s.nodes, s.think_ms), (0, 40));
        let Err(e) = side(
            "level=hard,nodes=700,think_ms=40",
            &RuleConfig::default(),
            &o,
        ) else {
            panic!("both positive was accepted");
        };
        assert!(
            e.contains(
                "nodes and think_ms: 700 and 40, but exactly one of the two must be positive"
            ),
            "{e}"
        );
        // levels come from --profiles
        let table = dir.0.join("profiles.json");
        let mut mine = hard;
        mine.nodes = 123;
        std::fs::write(&table, serde_json::json!({"mine": mine}).to_string()).unwrap();
        let o3 = parse(&["--profiles", table.to_str().unwrap()]).unwrap();
        assert_eq!(
            side("level=mine", &RuleConfig::default(), &o3)
                .unwrap()
                .profile
                .nodes,
            123
        );
    }
}
