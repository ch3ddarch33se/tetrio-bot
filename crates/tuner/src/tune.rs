//! The `tune` command: argument parsing, the SPSA loop with periodic validation, checkpoints, stopping and the
//! outputs (see `USAGE`).

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tb_engine::presets::{preset, preset_names};
use tb_engine::RuleConfig;

use crate::games::{default_games, default_players, Arena, Check, Kind, Validation};
use crate::report::{adopt, csv, games_played, write_outputs};
use crate::spsa::{Rng, Space};
use crate::state::{weights, write_atomic, Iteration, Settings, State};

pub const USAGE: &str = "usage: tune --preset <name> [--players N] [--threads T=1] [--nodes N=8000] [--pps F=3] \
[--minutes M] [--iterations K] [--games-per-iter G=16] [--max-pieces P=1000] [--a A=1] [--c C=1] \
[--stability A=50] [--validate-every V=auto] [--validate-games N=100] [--confirm-games N=400] [--seed S=1] \
[--out DIR] [--root DIR] [--resume]
games: node-bound (the builtin max level's settings with --nodes child evaluations per search, never its think
  time), so every game is deterministic and a run is reproducible and resumable on any machine.
presets: every shipped preset. --players defaults to 2 (versus presets), 8 (royale), 4 (quick-play), 1 (solo: 40l,
  blitz, zen). Solo games: both sides play the same seed alone; 40l: fewer pieces to 40 lines within --max-pieces;
  blitz: more points in 2 minutes; zen: more points after exactly --max-pieces locks (equal scores draw, a top-out
  revives with the score kept), default --games-per-iter 16 for zen as for the others.
stop: a confirmation (--confirm-games fresh games after a periodic check of at least 75%) of at least 400 games with
  a win rate of at least 0.80 or an Elo of at least +250 (Elo is computed from the win rate: +250 Elo is a win rate
  of 0.808, so a run that reaches it has met the 80% clause already: the Elo clause never stops a run on its own);
  periodic checks never stop a run. Then, and at any other stop (--iterations, --minutes cap including the final
  validation, DIR/STOP; a cut confirmation is dropped and named in the stop reason), a final validation of
  --confirm-games games on fresh seeds is played; it is the reported result. A run resumed after it met the stop
  plays only that final validation. The tuned set is written into weights.json after a complete final validation
  unless its 95% interval lies wholly below 1/2, so a small --confirm-games can adopt a set not shown better than
  the start set.
--root DIR: the directory holding weights.json (the start set; the tuned set is written into it), where TUNING.md,
  tuning/<preset>.svg and the default --out go; default: the project around the current directory. --resume takes
  its root from --root again (not from --out): resume a run made with --root R with --root R --out DIR.
--out DIR: the checkpoint directory (state.json, log.csv, tune.log; a file STOP there stops the run), default
  <root>/tuning/runs/<preset>; a relative path is relative to the current directory.
match presets play mirrored pairs: --games-per-iter, --validate-games and --confirm-games must be even.";

/// Defaults (see TUNING.md "Method" for the calibration of a and c).
pub(crate) const NODES: u32 = 8_000;
pub const PPS: f32 = 3.0;
pub const GAMES: u32 = 16;
/// Zen's games per iteration (one game = one seed played by both sides for `--max-pieces` locks). One measured
/// batch at the defaults (8 000 nodes, 1 000 pieces): per-game sign sd 0.81 around the batch mean, so 16 games give
/// a noise variance of 0.041 per batch, the 1v1 default's 0.045 that a and c were calibrated on (TUNING.md).
pub const ZEN_GAMES: u32 = 16;
pub const MAX_PIECES: u32 = 1_000;
pub const A: f64 = 1.0;
pub const C: f64 = 1.0;
pub(crate) const STABILITY: f64 = 50.0;
pub const VALIDATE_GAMES: u32 = 100;
pub(crate) const CONFIRM_GAMES: u32 = 400;
/// The contract's stop: a confirmation (the fresh sample played after a periodic check of at least `CONFIRM_AT`) of
/// at least `STOP_GAMES` games, whatever the flags, whose win rate is at least `STOP_WIN_RATE` or whose Elo is at
/// least `STOP_ELO`. A periodic check never stops a run and is not pooled into the confirmation; a final validation
/// never stops one either. The stopping sample is biased upward (it is retested until it crosses the line), so the
/// number to quote is the final validation on fresh seeds (TUNING.md "Validation").
pub const STOP_GAMES: u32 = 400;
pub const STOP_WIN_RATE: f64 = 0.8;
pub const STOP_ELO: f64 = 250.0;
/// A periodic validation at this win rate is confirmed at once.
pub(crate) const CONFIRM_AT: f64 = 0.75;
/// Largest `--minutes` (about two years).
const MAX_MINUTES: f64 = 1e6;

/// Margin on the time estimates that keep the next iteration and the final validation within `--minutes`.
const MARGIN: f64 = 1.25;

/// Numbers that may be NaN or infinite (floats) and those that cannot (integers).
trait Finite {
    fn finite(&self) -> bool;
}

impl Finite for f64 {
    fn finite(&self) -> bool {
        self.is_finite()
    }
}

impl Finite for f32 {
    fn finite(&self) -> bool {
        self.is_finite()
    }
}

macro_rules! always_finite {
    ($($t:ty),*) => {$(impl Finite for $t { fn finite(&self) -> bool { true } })*};
}
always_finite!(u32, u64, usize);

/// Command-line arguments; the `Settings` ones are optional so that `--resume` can tell which were given.
#[derive(Default)]
pub struct Args {
    pub preset: Option<String>,
    pub players: Option<usize>,
    pub nodes: Option<u32>,
    pub pps: Option<f32>,
    pub games: Option<u32>,
    pub max_pieces: Option<u32>,
    pub a: Option<f64>,
    pub c: Option<f64>,
    pub stability: Option<f64>,
    pub validate_every: Option<u32>,
    pub validate_games: Option<u32>,
    pub confirm_games: Option<u32>,
    pub seed: Option<u64>,
    pub threads: usize,
    pub minutes: Option<f64>,
    pub iterations: Option<u32>,
    pub out: Option<PathBuf>,
    pub root: Option<PathBuf>,
    pub resume: bool,
}

impl Args {
    pub fn parse(args: &[String]) -> Result<Args, String> {
        let mut a = Args {
            threads: 1,
            ..Args::default()
        };
        let mut it = args.iter();
        while let Some(flag) = it.next() {
            if flag == "--resume" {
                a.resume = true;
                continue;
            }
            const VALUED: [&str; 18] = [
                "--preset",
                "--players",
                "--threads",
                "--nodes",
                "--pps",
                "--minutes",
                "--iterations",
                "--games-per-iter",
                "--max-pieces",
                "--a",
                "--c",
                "--stability",
                "--validate-every",
                "--validate-games",
                "--confirm-games",
                "--seed",
                "--out",
                "--root",
            ];
            if !VALUED.contains(&flag.as_str()) {
                return Err(if flag.starts_with('-') {
                    format!("unknown option {flag}\n{USAGE}")
                } else {
                    format!("unexpected argument {flag:?}\n{USAGE}")
                });
            }
            let v = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
            fn num<T: std::str::FromStr + Finite>(flag: &str, v: &str) -> Result<T, String> {
                v.parse()
                    .ok()
                    .filter(Finite::finite)
                    .ok_or_else(|| format!("{flag}: bad value {v:?}"))
            }
            match flag.as_str() {
                "--preset" => a.preset = Some(v.clone()),
                "--players" => a.players = Some(num(flag, v)?),
                "--threads" => {
                    a.threads = num(flag, v)?;
                    if a.threads < 1 {
                        return Err("--threads must be at least 1".into());
                    }
                }
                "--nodes" => a.nodes = Some(num(flag, v)?),
                "--pps" => a.pps = Some(num(flag, v)?),
                "--minutes" => {
                    a.minutes = Some(
                        num(flag, v)
                            .ok()
                            // (a cap past about two years would overflow the clock arithmetic)
                            .filter(|&m: &f64| m > 0.0 && m <= MAX_MINUTES)
                            .ok_or(
                                "--minutes must be a positive number of minutes, at most 1000000",
                            )?,
                    )
                }
                "--iterations" => {
                    a.iterations = Some(num(flag, v)?);
                    if a.iterations == Some(0) {
                        return Err("--iterations must be at least 1".into());
                    }
                }
                "--games-per-iter" => a.games = Some(num(flag, v)?),
                "--max-pieces" => a.max_pieces = Some(num(flag, v)?),
                "--a" => a.a = Some(num(flag, v)?),
                "--c" => a.c = Some(num(flag, v)?),
                "--stability" => a.stability = Some(num(flag, v)?),
                "--validate-every" => a.validate_every = Some(num(flag, v)?),
                "--validate-games" => a.validate_games = Some(num(flag, v)?),
                "--confirm-games" => a.confirm_games = Some(num(flag, v)?),
                "--seed" => a.seed = Some(num(flag, v)?),
                "--out" => a.out = Some(PathBuf::from(v)),
                "--root" => a.root = Some(PathBuf::from(v)),
                _ => unreachable!("{flag} is in VALUED"),
            }
        }
        Ok(a)
    }

    /// The settings of a new run on `rules`: given values, else the defaults.
    fn settings(&self, preset: &str, rules: &RuleConfig) -> Settings {
        Settings {
            preset: preset.to_string(),
            players: self.players.unwrap_or(default_players(rules)),
            nodes: self.nodes.unwrap_or(NODES),
            pps: self.pps.unwrap_or(PPS),
            games: self.games.unwrap_or(default_games(rules)),
            max_pieces: self.max_pieces.unwrap_or(MAX_PIECES),
            a: self.a.unwrap_or(A),
            c: self.c.unwrap_or(C),
            stability: self.stability.unwrap_or(STABILITY),
            validate_every: self.validate_every,
            validate_games: self.validate_games.unwrap_or(VALIDATE_GAMES),
            confirm_games: self.confirm_games.unwrap_or(CONFIRM_GAMES),
            seed: self.seed.unwrap_or(1),
        }
    }

    /// The given settings that differ from a checkpoint's.
    fn conflicts(&self, s: &Settings) -> Vec<String> {
        let mut out = Vec::new();
        macro_rules! check {
            ($($field:ident),*) => {$(
                if let Some(v) = &self.$field {
                    if *v != s.$field {
                        out.push(format!("{} {:?} (checkpoint: {:?})", stringify!($field), v, s.$field));
                    }
                }
            )*};
        }
        check!(
            preset,
            players,
            nodes,
            pps,
            games,
            max_pieces,
            a,
            c,
            stability,
            validate_games,
            confirm_games,
            seed
        );
        if let Some(v) = self.validate_every {
            if Some(v) != s.validate_every {
                out.push(format!(
                    "validate_every {v} (checkpoint: {:?})",
                    s.validate_every
                ));
            }
        }
        out
    }
}

fn check_settings(s: &Settings, kind: Kind) -> Result<(), String> {
    let mut errors = Vec::new();
    if s.games == 0 || (matches!(kind, Kind::Match { .. }) && s.games % 2 == 1) {
        errors.push("--games-per-iter must be positive (and even for matches: mirrored pairs)");
    }
    if matches!(kind, Kind::Match { .. }) && (s.validate_games % 2 == 1 || s.confirm_games % 2 == 1)
    {
        errors
            .push("--validate-games and --confirm-games must be even for matches (mirrored pairs)");
    }
    if s.pps.is_nan() || s.pps <= 0.0 {
        errors.push("--pps must be positive");
    }
    if !(s.a > 0.0 && s.c > 0.0 && s.stability >= 0.0) {
        errors.push("--a and --c must be positive, --stability non-negative");
    }
    if s.validate_every == Some(0)
        || s.validate_games == 0
        || s.confirm_games == 0
        || s.max_pieces == 0
    {
        errors.push(
            "--validate-every, --validate-games, --confirm-games and --max-pieces must be positive",
        );
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Appends to `DIR/tune.log`.
struct Log(File);

impl Log {
    fn open(dir: &Path) -> Result<Log, String> {
        let p = dir.join("tune.log");
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .map(Log)
            .map_err(|e| format!("{}: {e}", p.display()))
    }

    fn line(&mut self, s: &str) {
        let _ = writeln!(self.0, "{s}");
    }

    fn validation(&mut self, v: &Validation) {
        self.line(&format!(
            "  validation after iteration {} ({}): {} games, win rate {:.4} [{:.4}, {:.4}], Elo {:+.1} [{:+.1}, \
             {:+.1}]{}",
            v.k,
            v.check.name(),
            v.games,
            v.win_rate,
            v.lo,
            v.hi,
            v.elo,
            v.elo_lo,
            v.elo_hi,
            v.mean_place
                .map_or(String::new(), |p| format!(", mean placement {p:.3}"))
        ));
    }
}

/// The checkpoint and the log.csv made from it.
fn checkpoint(st: &State, out: &Path) -> Result<(), String> {
    st.save(out)?;
    write_atomic(&out.join("log.csv"), &csv(st))
}

/// Whether the periodic check follows iteration `k`: every `--validate-every` iterations, or by default as soon as
/// periodic checks and confirmations (final validations aside) stay at most a fifth of the games played with it.
pub fn validation_due(st: &State, k: u32) -> bool {
    let s = &st.settings;
    match s.validate_every {
        Some(v) => k.is_multiple_of(v),
        None => {
            let checks: u64 = st
                .validations
                .iter()
                .filter(|v| v.check != Check::Final)
                .map(|v| v.games as u64)
                .sum();
            4 * (checks + s.validate_games as u64) <= k as u64 * s.games as u64
        }
    }
}

fn draw(rng: &mut Rng, n: usize) -> Vec<u32> {
    (0..n).map(|_| rng.seed()).collect()
}

/// The current θ against the start weights on `seeds` (Err: cut short by `stop`, with the games played before if
/// any).
fn validate(
    st: &State,
    arena: &Arena,
    seeds: &[u32],
    check: Check,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<Validation, Option<Validation>> {
    let v = |out: Vec<_>| Validation::new(st.k, check, &out, arena.kind.seats());
    arena
        .play([weights(&st.theta), weights(&st.start)], seeds, stop)
        .map(v)
        .map_err(|out| (!out.is_empty()).then(|| v(out)))
}

/// What a cut (STOP file or wall-clock cap) interrupted in `iterate`.
#[derive(Debug, PartialEq)]
pub enum Cut {
    /// The batch or the periodic check: the iteration is abandoned (`st` is partly advanced).
    Iteration,
    /// The confirmation called for by the iteration's periodic check: the iteration and the check are complete and
    /// kept in `st`; `played` of `of` confirmation games were played (and are dropped).
    Confirmation { win_rate: f64, played: u32, of: u32 },
}

/// One SPSA iteration: Δ, the batch θ+ vs θ−, the update, then the periodic check and its confirmation when due.
/// Ok(whether a validation met the stop), or Err(what `stop` cut short).
pub fn iterate(
    st: &mut State,
    arena: &Arena,
    space: &Space,
    stop: &(dyn Fn() -> bool + Sync),
) -> Result<bool, Cut> {
    let t = Instant::now();
    let s = st.settings.clone();
    st.k += 1;
    let (k, g) = (st.k, s.gains());
    let delta = st.rng.signs(space.dim());
    let seeds = draw(&mut st.rng, arena.kind.seeds_for(s.games));
    let [plus, minus] = space.perturb(&st.theta, &delta, g.c_k(k));
    let out = arena
        .play([weights(&plus), weights(&minus)], &seeds, stop)
        .map_err(|_| Cut::Iteration)?;
    let score = out.iter().map(|o| o.diff).sum::<f64>() / out.len() as f64;
    let step = space.update(&mut st.theta, &delta, g.a_k(k) * score);
    let mut met = Ok(false);
    if validation_due(st, k) {
        let seeds = draw(&mut st.val_rng, arena.kind.seeds_for(s.validate_games));
        let v = validate(st, arena, &seeds, Check::Periodic, stop).map_err(|_| Cut::Iteration)?;
        let (confirm, win_rate) = (confirms(&v), v.win_rate);
        st.validations.push(v);
        if confirm {
            let seeds = draw(&mut st.val_rng, arena.kind.seeds_for(s.confirm_games));
            met = match validate(st, arena, &seeds, Check::Confirm, stop) {
                Ok(c) => {
                    let m = meets_stop(&c);
                    st.validations.push(c);
                    Ok(m)
                }
                Err(partial) => Err(Cut::Confirmation {
                    win_rate,
                    played: partial.map_or(0, |v| v.games),
                    of: s.confirm_games,
                }),
            };
        }
    }
    let seconds = t.elapsed().as_secs_f64();
    st.seconds += seconds;
    st.history.push(Iteration {
        k,
        score,
        step,
        seconds,
    });
    met
}

/// The stop reason when `why` (the STOP file or the cap) cut the confirmation after iteration `k`.
pub fn confirmation_cut(why: &str, k: u32, win_rate: f64, played: u32, of: u32) -> String {
    format!(
        "{why}, which interrupted the confirmation after iteration {k} (periodic check at win rate {win_rate:.3}; \
         {played} of {of} games played, not counted)"
    )
}

/// Whether a validation is a periodic check that calls for a confirmation (at least `CONFIRM_AT`).
pub fn confirms(v: &Validation) -> bool {
    v.check == Check::Periodic && v.win_rate >= CONFIRM_AT
}

/// Whether a validation stops the run: a confirmation of at least `STOP_GAMES` games at a win rate of at least
/// `STOP_WIN_RATE` or an Elo of at least `STOP_ELO` (a tolerance of 1e-9 absorbs the rounding of win rates that are
/// sums of non-dyadic pairwise shares, e.g. sixths with 5 seats).
pub fn meets_stop(v: &Validation) -> bool {
    v.check == Check::Confirm
        && v.games >= STOP_GAMES
        && (v.win_rate >= STOP_WIN_RATE - 1e-9 || v.elo >= STOP_ELO - 1e-9)
}

/// The stop reason of a run stopped by `v` (`meets_stop`).
pub fn criterion(v: &Validation) -> String {
    format!(
        "criterion met: confirmation of {} games at win rate {:.3}, Elo {:+.0} (stop at a win rate of \
         {STOP_WIN_RATE} or {STOP_ELO:+} Elo)",
        v.games, v.win_rate, v.elo
    )
}

/// Some(the stop reason) when the checkpoint `st` belongs to a run that met the criterion and has no final
/// validation yet: its last validation is a confirmation after its last iteration that meets the stop. The loop
/// checkpoints an iteration before it stops on it, so a process killed during the final validation that follows (or
/// a final cut before its first game) leaves such a checkpoint; `--resume` then plays only that final validation.
pub(crate) fn criterion_met(st: &State) -> Option<String> {
    st.validations
        .last()
        .filter(|v| v.k == st.k && meets_stop(v))
        .map(criterion)
}

/// Whether the checkpoint `st` belongs to a run with nothing left to do under `--iterations` `limit`: it stopped,
/// its last validation is a complete final validation at its last iteration, and it stopped on the criterion or has
/// reached the limit. (A run stopped by a STOP file or the cap tunes on when resumed; a final validation cut short
/// is played again.)
fn finished(st: &State, limit: Option<u32>) -> bool {
    let complete = st.validations.last().is_some_and(|v| {
        v.check == Check::Final && v.k == st.k && v.games >= st.settings.confirm_games
    });
    let stopped = st
        .stop
        .as_deref()
        .is_some_and(|s| s.starts_with("criterion met"))
        || limit.is_some_and(|n| st.k >= n);
    complete && st.stop.is_some() && stopped
}

fn short(v: &Validation) -> String {
    format!(
        " | val {} {:.3} [{:.3}, {:.3}] Elo {:+.0}",
        v.games, v.win_rate, v.lo, v.hi, v.elo
    )
}

/// Seconds per game in this session, for the cap's estimates.
#[derive(Default)]
struct Pace {
    seconds: f64,
    games: u64,
}

impl Pace {
    /// `games` games at the session's pace with the margin; zero before the first iteration.
    fn time(&self, games: u32) -> Duration {
        if self.games == 0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(MARGIN * self.seconds * games as f64 / self.games as f64)
        }
    }
}

/// Runs `tune` with command-line `args`; returns the final state.
///
/// The loop stops at the criterion, at `--iterations`, at a `DIR/STOP` file, or before an iteration that (with its
/// periodic check when due) would not leave time for the final validation within `--minutes`. A STOP file or the
/// cap also cut a batch short between games: the iteration is then abandoned (the checkpoint stays at the one
/// before, so `--resume` replays it). The estimate does not count a confirmation (it is played only after a periodic
/// check of at least `CONFIRM_AT`): the cap is a stop condition of its own, and a confirmation it (or a STOP file)
/// cuts short is dropped while its iteration and periodic check are kept; the stop reason, in tune.log and
/// TUNING.md, says so (`confirmation_cut`). Then the final validation (`--confirm-games` games on its own seeds) is played
/// until the cap or a new STOP file, and the outputs are written.
pub fn run(args: &[String]) -> Result<State, String> {
    let args = Args::parse(args)?;
    let root = match &args.root {
        Some(r) => r.clone(),
        None => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            tb_cli::find_root(&cwd).ok_or_else(|| {
                format!(
                    "no Cargo.toml with [workspace] above {} (use --root)",
                    cwd.display()
                )
            })?
        }
    };
    let out = match (&args.out, &args.preset) {
        (Some(o), _) => o.clone(),
        (None, Some(p)) => root.join("tuning").join("runs").join(p),
        (None, None) => return Err(format!("--preset or --out is required\n{USAGE}")),
    };
    // a resume reads the checkpoint before anything is created, so a failed one leaves no directory behind
    let mut st = if args.resume {
        let st = State::load(&out)?;
        let conflicts = args.conflicts(&st.settings);
        if !conflicts.is_empty() {
            return Err(format!(
                "--resume: settings differ from the checkpoint: {}",
                conflicts.join(", ")
            ));
        }
        st
    } else {
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        if out.join("state.json").exists() {
            return Err(format!(
                "{} holds a run already: use --resume or another --out",
                out.display()
            ));
        }
        let name = args.preset.as_deref().expect("--preset (checked above)");
        let rules = preset(name).ok_or_else(|| {
            format!(
                "unknown preset {name:?}; presets: {}",
                preset_names().join(", ")
            )
        })?;
        let start = tb_cli::load_weights(&root, None)?.get(name);
        State::new(args.settings(name, &rules), &start)
    };
    if args.resume && finished(&st, args.iterations) {
        println!(
            "{}: the run in {} has finished ({}) and its final validation is complete: nothing to do",
            st.settings.preset,
            out.display(),
            st.stop.as_deref().unwrap_or_default()
        );
        return Ok(st);
    }
    let s = st.settings.clone();
    let rules = preset(&s.preset).ok_or_else(|| format!("unknown preset {:?}", s.preset))?;
    let arena = Arena::new(rules, s.players, s.nodes, s.pps, s.max_pieces, args.threads)?;
    check_settings(&s, arena.kind)?;
    let space = Space::weights();
    let mut log = Log::open(&out)?;
    log.line(&format!(
        "{} k={} threads={} minutes={:?} iterations={:?} root={} settings={}",
        if args.resume { "resume" } else { "start" },
        st.k,
        args.threads,
        args.minutes,
        args.iterations,
        root.display(),
        serde_json::to_string(&s).map_err(|e| e.to_string())?
    ));
    st.stop = None;
    let session = Instant::now();
    let deadline = args
        .minutes
        .map(|m| session + Duration::from_secs_f64(m.max(0.0) * 60.0));
    let cap = || format!("wall-clock cap ({} min)", args.minutes.unwrap_or_default());
    let stop_file = out.join("STOP");
    let mut pace = Pace::default();
    let reason = loop {
        if let Some(why) = criterion_met(&st) {
            break why;
        }
        if stop_file.exists() {
            break "STOP file".to_string();
        }
        if let Some(n) = args.iterations {
            if st.k >= n {
                break format!("iteration limit ({n})");
            }
        }
        // the next iteration (with its periodic check if due) and the final validation have to fit in the cap
        let final_time = pace.time(s.confirm_games);
        let work = s.games
            + if validation_due(&st, st.k + 1) {
                s.validate_games
            } else {
                0
            };
        if deadline.is_some_and(|d| Instant::now() + pace.time(work) + final_time >= d) {
            break cap();
        }
        let until = deadline.map(|d| d.checked_sub(final_time).unwrap_or(session));
        let cut = || stop_file.exists() || until.is_some_and(|u| Instant::now() >= u);
        let (before, validations) = (st.clone(), st.validations.len());
        let why = || {
            if stop_file.exists() {
                "STOP file".to_string()
            } else {
                cap()
            }
        };
        let (met, interrupted) = match iterate(&mut st, &arena, &space, &cut) {
            Ok(met) => (met, None),
            Err(Cut::Iteration) => {
                st = before;
                let why = why();
                log.line(&format!(
                    "iteration {} abandoned ({why}); the checkpoint stays at iteration {}",
                    st.k + 1,
                    st.k
                ));
                break why;
            }
            Err(Cut::Confirmation {
                win_rate,
                played,
                of,
            }) => (
                false,
                Some(confirmation_cut(&why(), st.k, win_rate, played, of)),
            ),
        };
        let it = st.history.last().expect("an iteration").clone();
        let new = &st.validations[validations..];
        pace.seconds += it.seconds;
        pace.games += s.games as u64 + new.iter().map(|v| v.games as u64).sum::<u64>();
        checkpoint(&st, &out)?;
        let g = s.gains();
        log.line(&format!(
            "iteration {} a_k {:.5} c_k {:.5} score {:+.4} step {:.4} {:.1} s",
            it.k,
            g.a_k(it.k),
            g.c_k(it.k),
            it.score,
            it.step,
            it.seconds
        ));
        let mut line = format!(
            "{} k {} score {:+.3} |step| {:.3} ({} games",
            s.preset, it.k, it.score, it.step, s.games
        );
        for v in new {
            log.validation(v);
            line += &short(v);
        }
        println!("{line}, {:.1} s)", it.seconds);
        if let Some(why) = interrupted {
            log.line(&format!("  {why}"));
            break why;
        }
        if met {
            break criterion(
                st.validations
                    .last()
                    .expect("the validation that met the stop"),
            );
        }
    };
    let _ = std::fs::remove_file(&stop_file);
    if st.k > 0 {
        let t = Instant::now();
        let seeds = draw(
            &mut st.final_rng(st.k),
            arena.kind.seeds_for(s.confirm_games),
        );
        let cut = || stop_file.exists() || deadline.is_some_and(|d| Instant::now() >= d);
        match validate(&st, &arena, &seeds, Check::Final, &cut) {
            Ok(v) | Err(Some(v)) => {
                log.validation(&v);
                st.validations.push(v);
            }
            Err(None) => log.line("  final validation: cut short before a game was played"),
        }
        st.seconds += t.elapsed().as_secs_f64();
        let _ = std::fs::remove_file(&stop_file);
    }
    st.stop = Some(reason.clone());
    checkpoint(&st, &out)?;
    write_outputs(&root, &st, args.threads)?;
    let (tuning, validation) = games_played(&st);
    let summary = format!(
        "{} stopped after {} iterations ({reason}); {} games; {}; {}, TUNING.md, tuning/{}.svg",
        s.preset,
        st.k,
        tuning + validation,
        st.validations
            .last()
            .filter(|v| v.check == Check::Final && v.k == st.k)
            .map_or("no final validation".to_string(), |v| format!(
                "final{}",
                &short(v)[6..]
            )),
        match adopt(&st) {
            Ok(()) => format!(
                "wrote {} [{}]",
                root.join("weights.json").display(),
                s.preset
            ),
            Err(why) => format!("weights.json unchanged: {why}"),
        },
        s.preset
    );
    log.line(&summary);
    println!("{summary}");
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::Outcome;
    use tb_bot::Weights;
    use tb_cli::elo;

    /// `games` games of which the first `won` were won, played as a `check`.
    fn checked(check: Check, games: u32, won: u32) -> Validation {
        let o = |s: f64| Outcome {
            diff: 2.0 * s - 1.0,
            share: s,
            place: None,
        };
        let out: Vec<Outcome> = (0..games)
            .map(|i| o(if i < won { 1.0 } else { 0.0 }))
            .collect();
        Validation::new(1, check, &out, 2)
    }

    /// A confirmation of `games` games of which the first `won` were won.
    fn validation(games: u32, won: u32) -> Validation {
        checked(Check::Confirm, games, won)
    }

    fn parse(args: &str) -> Result<Args, String> {
        Args::parse(
            &args
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
    }

    /// --minutes is a positive number up to 1 000 000 (about two years); --threads and --iterations are at least 1;
    /// other floats are finite; a flag is recognised before its value is taken.
    #[test]
    fn bad_values_and_flags_are_refused_on_one_line() {
        for m in ["inf", "nan", "0", "-5", "-0", "x", "1e300", "1000001"] {
            assert_eq!(
                parse(&format!("--preset custom --minutes {m}"))
                    .err()
                    .as_deref(),
                Some("--minutes must be a positive number of minutes, at most 1000000"),
                "{m}"
            );
        }
        assert_eq!(parse("--minutes 0.5").unwrap().minutes, Some(0.5));
        assert_eq!(parse("--minutes 1000000").unwrap().minutes, Some(1e6));
        for (args, msg) in [
            ("--threads 0", "--threads must be at least 1"),
            ("--iterations 0", "--iterations must be at least 1"),
            ("--pps inf", "--pps: bad value \"inf\""),
            ("--a nan", "--a: bad value \"nan\""),
            ("--games-per-iter -2", "--games-per-iter: bad value \"-2\""),
            ("--minutes", "--minutes needs a value"),
        ] {
            assert_eq!(parse(args).err().as_deref(), Some(msg), "{args}");
        }
        for (args, msg) in [
            ("--bogus", "unknown option --bogus"),
            ("--preset custom --bogus", "unknown option --bogus"),
            ("extra", "unexpected argument \"extra\""),
        ] {
            let e = parse(args).err().unwrap_or_default();
            assert_eq!(e.lines().next(), Some(msg), "{args}");
        }
        assert!(parse("--resume --preset custom").unwrap().resume);
    }

    /// The contract's stop: a confirmation of at least 400 games (whatever the flags) at a win rate of at least 80%
    /// (320 of 400 stops, 319 does not) or at +250 Elo or more. Only a confirmation stops: a periodic check or a final
    /// validation never does, however large and however good.
    #[test]
    fn the_stop_is_80_percent_or_250_elo_on_a_400_game_confirmation() {
        assert!(!meets_stop(&validation(100, 100)));
        assert!(!meets_stop(&validation(399, 399)));
        assert!(!meets_stop(&validation(400, 319)));
        assert!(meets_stop(&validation(400, 320)));
        assert!(meets_stop(&validation(400, 336)));
        assert!(meets_stop(&validation(1000, 800)));
        assert!(!meets_stop(&validation(1000, 799)));
        assert!(!meets_stop(&checked(Check::Periodic, 400, 400)));
        assert!(!meets_stop(&checked(Check::Final, 400, 400)));
        // the Elo clause as coded, on a pair that cannot occur (Elo is computed from the win rate, and a win rate under
        // 80% is under +241 Elo, so the Elo clause implies the 80% clause and never stops a run on its own); and
        // 80% stops although it is under +250 Elo
        let elo_only = Validation {
            win_rate: 0.79,
            elo: 250.0,
            ..validation(400, 316)
        };
        assert!(meets_stop(&elo_only));
        assert!(!meets_stop(&Validation {
            elo: 249.9,
            ..elo_only
        }));
        assert!(elo(0.8) < 250.0 && meets_stop(&validation(400, 320)));
        // win rates that are 0.8 only up to rounding (pairwise shares of 5 seats are sixths) still stop
        let sixths = Validation {
            win_rate: 0.8 - 1e-12,
            ..validation(400, 320)
        };
        assert!(meets_stop(&sixths));
    }

    /// By default periodic checks and confirmations stay at most a fifth of the games: with 16 games per iteration
    /// and 100-game checks one every 25 iterations; a 400-game confirmation postpones the next check until the
    /// share is back (iteration 25 + 400·4/16 + 25 = 150); final validations do not count. `--validate-every` is
    /// followed as given.
    #[test]
    fn default_validation_keeps_to_a_fifth_of_the_games() {
        let settings =
            Args::default().settings("tetra-league-s2", &preset("tetra-league-s2").unwrap());
        assert_eq!((settings.games, settings.validate_every), (16, None));
        let st = |every: Option<u32>, validations: &[(u32, Check, u32)]| {
            let settings = Settings {
                validate_every: every,
                ..settings.clone()
            };
            let mut st = State::new(settings, &Weights::default());
            st.validations = validations
                .iter()
                .map(|&(k, check, games)| Validation {
                    k,
                    check,
                    games,
                    ..validation(1, 1)
                })
                .collect();
            st
        };
        let due = |st: &State| (1..=400).find(|&k| validation_due(st, k));
        assert_eq!(due(&st(None, &[])), Some(25));
        assert_eq!(due(&st(None, &[(25, Check::Periodic, 100)])), Some(50));
        let confirmed = st(
            None,
            &[(25, Check::Periodic, 100), (25, Check::Confirm, 400)],
        );
        assert_eq!(due(&confirmed), Some(150));
        let finals = st(None, &[(25, Check::Periodic, 100), (30, Check::Final, 400)]);
        assert_eq!(due(&finals), Some(50));
        let every = st(Some(3), &[(25, Check::Confirm, 400)]);
        assert_eq!(
            (1..=10)
                .filter(|&k| validation_due(&every, k))
                .collect::<Vec<_>>(),
            [3, 6, 9]
        );
    }

    /// Zen is tunable with 1 player and 16 games per iteration by default, and --help says so and states the
    /// contract's stop.
    #[test]
    fn zen_defaults_and_help() {
        let zen = Args::default().settings("zen", &preset("zen").unwrap());
        assert_eq!((zen.players, zen.games), (1, ZEN_GAMES));
        assert_eq!(ZEN_GAMES, 16);
        assert!(USAGE.contains("zen: more points after exactly --max-pieces locks"));
        assert!(USAGE.contains("games: node-bound"));
        assert!(USAGE.contains("default --games-per-iter 16 for zen"));
        assert!(USAGE.contains(
            "at least 400 games with\n  a win rate of at least 0.80 or an Elo of at least +250"
        ));
        assert!(!USAGE.contains("lower bound"));
        // a run at +250 Elo has met the 80% clause already, and --help says so
        assert!(USAGE.contains(
            "+250 Elo is a win rate\n  of 0.808, so a run that reaches it has met the 80% clause already: the \
             Elo clause never stops a run on its own"
        ));
        assert!(elo(0.8) < STOP_ELO && elo(0.808) < STOP_ELO && elo(0.8084) > STOP_ELO);
    }

    /// --help explains --root (also needed on --resume), --out and the adoption rule.
    #[test]
    fn help_explains_root_out_and_adoption() {
        assert!(USAGE.contains("--root DIR: the directory holding weights.json"));
        assert!(USAGE.contains("--resume takes\n  its root from --root again"));
        assert!(USAGE.contains("--out DIR: the checkpoint directory"));
        assert!(USAGE.contains("can adopt a set not shown better"));
    }

    /// Match presets play validations as mirrored pairs, so odd periodic and confirmation sizes are refused (as an
    /// odd --games-per-iter is) instead of being rounded up behind the report's back; solo presets take any size.
    #[test]
    fn odd_validation_sizes_are_refused_for_matches() {
        let s = Args::default().settings("custom", &preset("custom").unwrap());
        let one_v_one = Kind::Match { seats: 2 };
        assert!(check_settings(&s, one_v_one).is_ok());
        for odd in [
            Settings {
                confirm_games: 399,
                ..s.clone()
            },
            Settings {
                validate_games: 99,
                ..s.clone()
            },
        ] {
            let e = check_settings(&odd, one_v_one).unwrap_err();
            assert!(e.contains("even"), "{e}");
            assert!(check_settings(&odd, Kind::Solo(tb_engine::config::Objective::None)).is_ok());
        }
    }

    /// A checkpoint whose last validation is a confirmation after its last iteration that meets the stop belongs to
    /// a run that met the criterion and lost its final validation (killed during it): it gives the same stop reason
    /// as the uninterrupted run. Any other checkpoint gives none.
    #[test]
    fn a_met_criterion_is_read_back_from_the_checkpoint() {
        let mut st = State::new(
            Args::default().settings("custom", &preset("custom").unwrap()),
            &Weights::default(),
        );
        st.k = 1;
        st.validations = vec![checked(Check::Periodic, 100, 80), validation(400, 320)];
        assert_eq!(criterion_met(&st), Some(criterion(&validation(400, 320))));
        assert!(criterion(&validation(400, 320))
            .starts_with("criterion met: confirmation of 400 games"));
        // not met, not the last iteration's, or already followed by the final validation: none
        st.validations[1] = validation(400, 319);
        assert_eq!(criterion_met(&st), None);
        st.validations[1] = validation(400, 320);
        st.k = 2;
        assert_eq!(criterion_met(&st), None);
        st.k = 1;
        st.validations.push(checked(Check::Final, 400, 300));
        assert_eq!(criterion_met(&st), None);
    }

    /// The final validation's seeds: the same at the same iteration, different from one iteration to the next and
    /// from the periodic checks'.
    #[test]
    fn final_validations_have_seeds_of_their_own() {
        let st = State::new(
            Args::default().settings("custom", &preset("custom").unwrap()),
            &Weights::default(),
        );
        let seeds = |mut r: Rng| draw(&mut r, 200);
        assert_eq!(seeds(st.final_rng(7)), seeds(st.final_rng(7)));
        let (a, b, v) = (
            seeds(st.final_rng(7)),
            seeds(st.final_rng(8)),
            seeds(st.val_rng),
        );
        assert!(a.iter().all(|x| !b.contains(x) && !v.contains(x)));
    }
}
