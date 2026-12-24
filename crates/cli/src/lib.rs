//! The bench harness's match runs on `versus::Match`, every seat played by `tb_bot::Driver`: 1v1 / N-player / Quick
//! Play matches (`play_match`, adjudicated after a frame limit) and 1-seat solo runs (`solo`), plus the parallel job
//! runner and the Wilson / Elo statistics. Shared by the `bench` binary and the tuner (`tb-tuner`). A node-bound side
//! plays deterministically; a time-bound side thinks on the real clock (`driver`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tb_bot::{
    act_due, bot_seed, frames_per_piece, human_floor, run, Bot, Chance, Driver, Missed, Profile,
    Profiles, Suggestion, WeightSets, Weights,
};
use tb_engine::config::Mode;
use tb_engine::game::{LockResult, Outcome};
use tb_engine::versus::Match;
use tb_engine::RuleConfig;
use tb_engine::{Piece, Spin};

/// A finished solo run: the match and what its locks did (Zen restarts the game's piece and line counters at every
/// zen level, so they are counted here).
pub struct Solo {
    pub m: Match,
    pub locks: u32,
    pub lines: u32,
    /// Lines cleared by quads (four or more lines scored without a spin).
    pub quad_lines: u32,
    /// Garbage lines sent to the bot.
    pub received: u32,
}

/// A 1-seat match on `rules` played by one bot until its objective is met, it tops out, or `pieces` locks; with
/// `lpm > 0`, attacks of `chunk` lines arrive at that many lines per minute.
pub fn solo(
    rules: &Arc<RuleConfig>,
    s: Side,
    seed: u32,
    pieces: u32,
    lpm: f32,
    chunk: u16,
) -> Solo {
    let mut m = Match::new(Arc::clone(rules), 1, seed);
    let mut d = [driver(rules, s, 0, seed)];
    // locks are at least `gap` frames apart (a human level's pieces vary, never below `human_floor`)
    let fpp = frames_per_piece(s.profile.pps);
    let gap = if s.profile.human.is_some() {
        human_floor(fpp)
    } else {
        fpp
    };
    let every = if lpm > 0.0 {
        assert!(chunk > 0, "survival needs --chunk >= 1");
        ((chunk as f32 * 3600.0 / lpm) as u32).max(1)
    } else {
        u32::MAX
    };
    let mut next = every;
    let (mut locks, mut lines, mut received, mut quad_lines) = (0u32, 0u32, 0u32, 0u32);
    while locks < pieces && !m.finished() {
        // `remaining` pieces take at least `gap × remaining` frames
        let by_pieces = m
            .frame()
            .saturating_add(gap.saturating_mul(pieces - locks))
            .saturating_sub(1);
        run(&mut m, &mut d, next.min(by_pieces), &mut |_, _, _, r| {
            locks += 1;
            lines += r.lines as u32;
            if source(r) == 2 {
                quad_lines += r.lines as u32;
            }
        });
        if d[0].due(&m).is_none() {
            break;
        }
        // (a chunk per pass: when they come faster than the pieces, `run` returns at once until all are in)
        if m.frame() > next {
            let now = m.frame();
            m.game_mut(0).receive_garbage(chunk, 1, now);
            received += chunk as u32;
            next = next.saturating_add(every);
        }
    }
    // the frame after the last lock decides the objective
    m.advance_to(m.frame() + 1);
    Solo {
        m,
        locks,
        lines,
        quad_lines,
        received,
    }
}

/// The kinds of lock attack is counted by (`Play::by_source`), in this order: a combo, B2B or surge line goes with
/// the clear that sent it.
pub const SOURCES: [&str; 5] = [
    "T-spins",
    "other spins",
    "quads",
    "all clears",
    "plain clears",
];

/// The kind of lock `r` is (an index into `SOURCES`): an all clear, else a T-spin or another spin that cleared
/// lines, else a quad (four or more lines scored), else a plain clear (or no clear).
pub fn source(r: &LockResult) -> usize {
    if r.pc {
        3
    } else if r.spin != Spin::None && r.scored_lines > 0 {
        if r.piece == Piece::T {
            0
        } else {
            1
        }
    } else if r.scored_lines >= 4 {
        2
    } else {
        4
    }
}

/// What one seat did in a match (`play_match`): the figures `bench duel` prints.
#[derive(Clone, Copy, Debug, Default)]
pub struct Play {
    /// Attack before cancelling (`LockResult::raw_attack`, TETR.IO's attack), in all and by `SOURCES`.
    pub raw: u32,
    pub by_source: [u32; 5],
    /// Garbage lines the seat cleared.
    pub garbage_cleared: u32,
    /// Frames of play: from the start to the seat's top out, or to the end of the match.
    pub frames: u32,
    /// T pieces placed, and those that cleared lines with a spin.
    pub t_pieces: u32,
    pub t_spins: u32,
    /// Locks that cleared lines, and those that cleared one.
    pub clears: u32,
    pub singles: u32,
    /// Moves whose best root was a scoring chance (`SearchInfo::chance`, human levels) and those of them given up, by
    /// `Chance::ALL`; weaker placements, skimmed lines and moves that let a finishing blow go (`SearchInfo::missed`).
    pub chances: [u32; 4],
    pub given_up: [u32; 4],
    pub weaker: u32,
    pub skims: u32,
    pub finishes: u32,
}

impl Play {
    /// Counts one lock of the seat.
    pub fn add(&mut self, s: &Suggestion, r: &LockResult) {
        let raw = r.raw_attack.total();
        self.raw += raw;
        self.by_source[source(r)] += raw;
        self.garbage_cleared += r.garbage_cleared as u32;
        if r.piece == Piece::T {
            self.t_pieces += 1;
            self.t_spins += (source(r) == 0) as u32;
        }
        self.clears += (r.lines > 0) as u32;
        self.singles += (r.lines == 1) as u32;
        let kind = Chance::ALL.iter().position(|&c| s.info.chance == Some(c));
        if let Some(k) = kind {
            self.chances[k] += 1;
            self.given_up[k] += matches!(s.info.missed, Some(Missed::Chance { .. })) as u32;
        }
        match s.info.missed {
            Some(Missed::Chance { .. }) => {}
            Some(Missed::Placement { .. }) => self.weaker += 1,
            Some(Missed::Skim) => self.skims += 1,
            Some(Missed::Finish) => self.finishes += 1,
            None => {}
        }
    }

    /// PPS, APM (attack before cancelling per minute) and VS (100 × (attack + garbage cleared) per second) over the
    /// seat's minutes of play, with its `pieces`.
    pub fn rates(&self, pieces: u64) -> [f64; 3] {
        let seconds = self.frames.max(1) as f64 / 60.0;
        [
            pieces as f64 / seconds,
            self.raw as f64 * 60.0 / seconds,
            100.0 * (self.raw + self.garbage_cleared) as f64 / seconds,
        ]
    }

    /// Sums of two records.
    pub fn merge(&mut self, o: &Play) {
        self.raw += o.raw;
        for (a, b) in self.by_source.iter_mut().zip(o.by_source) {
            *a += b;
        }
        self.garbage_cleared += o.garbage_cleared;
        self.frames += o.frames;
        self.t_pieces += o.t_pieces;
        self.t_spins += o.t_spins;
        self.clears += o.clears;
        self.singles += o.singles;
        for k in 0..self.chances.len() {
            self.chances[k] += o.chances[k];
            self.given_up[k] += o.given_up[k];
        }
        self.weaker += o.weaker;
        self.skims += o.skims;
        self.finishes += o.finishes;
    }
}

/// The workspace these tools were built from (`default_root` when the current directory is in no project).
pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The project root at or above `start`: the nearest directory whose Cargo.toml declares `[workspace]`.
pub fn find_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| {
            std::fs::read_to_string(dir.join("Cargo.toml"))
                .is_ok_and(|t| t.lines().any(|l| l.trim() == "[workspace]"))
        })
        .map(Path::to_path_buf)
}

/// The root `tbp` and `bench` use without `--root` (its `profile.json`, `weights.json`; bench writes its BENCH.md):
/// the project around the current directory, else the workspace these tools were built from.
pub fn default_root() -> PathBuf {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| find_root(&cwd))
        .unwrap_or_else(workspace)
}

/// The JSON value in `path`; errors name the file.
fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A configuration file read as the arena reads the same JSON (`tb_bot::de::parse_config`): objects only (the array
/// form serde also reads a struct from is refused); errors name the file and the path in it.
pub fn read_rules(path: &Path) -> Result<RuleConfig, String> {
    tb_bot::de::parse_config(&read_json(path)?, "").map_err(|e| format!("{}: {e}", path.display()))
}

/// One level from `path` (a file holding one profile object), validated.
pub fn read_profile(path: &Path) -> Result<Profile, String> {
    let p: Profile = tb_bot::de::parse_config(&read_json(path)?, "")
        .map_err(|e| format!("{}: {e}", path.display()))?;
    p.validate()
        .map_err(|e| format!("{}: {}", path.display(), e.join("; ")))?;
    Ok(p)
}

/// The level table: the built-in levels plus (replaced by) the levels of `file`, or of `root`'s `profile.json` when
/// no file is given and it exists, as the arena does. Every level read is validated; the file is read as the arena
/// reads it (objects only).
pub fn load_profiles(root: &Path, file: Option<&Path>) -> Result<Profiles, String> {
    let mut table = Profiles::builtin();
    let default = root.join("profile.json");
    let Some(path) = file.or_else(|| default.is_file().then_some(default.as_path())) else {
        return Ok(table);
    };
    let given = Profiles(
        tb_bot::de::parse_config::<BTreeMap<String, Profile>>(&read_json(path)?, "")
            .map_err(|e| format!("{}: {e}", path.display()))?,
    );
    given
        .validate()
        .map_err(|e| format!("{}: {}", path.display(), e.join("; ")))?;
    table.0.extend(given.0);
    Ok(table)
}

/// The weight sets of `file`, or of `root`'s `weights.json` when no file is given and it exists, else the built-in
/// seed weights. Read as the arena reads it: objects only, every weight a finite number (`WeightSets::validate`).
pub fn load_weights(root: &Path, file: Option<&Path>) -> Result<WeightSets, String> {
    let default = root.join("weights.json");
    let Some(path) = file.or_else(|| default.is_file().then_some(default.as_path())) else {
        return Ok(WeightSets::default());
    };
    let sets: WeightSets = tb_bot::de::parse_config(&read_json(path)?, "")
        .map_err(|e| format!("{}: {e}", path.display()))?;
    sets.validate()
        .map_err(|e| format!("{}: {}", path.display(), e.join("; ")))?;
    Ok(sets)
}

/// One bot configuration.
#[derive(Clone, Copy)]
pub struct Side {
    pub weights: Weights,
    pub profile: Profile,
}

/// `f(0..jobs)` on `threads` threads, results in job order; prints progress every `report` jobs.
pub fn parallel<T: Send>(
    jobs: usize,
    threads: usize,
    report: usize,
    f: impl Fn(usize) -> T + Sync,
) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let out = Mutex::new((0..jobs).map(|_| None).collect::<Vec<Option<T>>>());
    let done = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| loop {
                let j = next.fetch_add(1, Ordering::Relaxed);
                if j >= jobs {
                    break;
                }
                let r = f(j);
                out.lock().unwrap()[j] = Some(r);
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                if d.is_multiple_of(report.max(1)) {
                    eprintln!("  {d}/{jobs}");
                }
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.expect("job ran"))
        .collect()
}

/// The bot of seat `seat` in a match on piece seed `seed` (bot seed `tb_bot::bot_seed`). A node-bound side is
/// deterministic; a time-bound side (`nodes` 0) thinks its `think_ms` on the real clock (`Driver::timed`), so its
/// games depend on the machine and its load.
pub fn driver(rules: &Arc<RuleConfig>, s: Side, seat: usize, seed: u32) -> Driver {
    let bot = Bot::new(
        Arc::clone(rules),
        s.weights,
        s.profile,
        bot_seed(seed, seat),
    );
    Driver::timed(bot, seat, s.profile.pps)
}

/// One finished (or adjudicated) match.
pub struct MatchResult {
    /// Placement per seat, 1 = best; tied seats share the mean of their places.
    pub place: Vec<f64>,
    /// Share of first place per seat (1 / k for k seats tied for it).
    pub first: Vec<f64>,
    /// Seats still in play at the frame limit (placed by attack, then lower stack; Quick Play: by altitude).
    pub adjudicated: bool,
    pub attack: Vec<u32>,
    pub pieces: Vec<u32>,
    /// Moves searched with the kill overrides.
    pub kills: Vec<u32>,
    /// Quick Play: final altitude and floor.
    pub altitude: Vec<f64>,
    pub floor: Vec<u8>,
    /// The frame each seat topped out in.
    pub out: Vec<Option<u32>>,
    /// What each seat did.
    pub play: Vec<Play>,
}

/// Plays one match of `seats.len()` bots on piece seed `seed` frame by frame, locks at frames up to `frame_limit`:
/// until the match is decided, or in Quick Play until every run is over (the last survivor climbs on). All seats
/// due in a frame observe it, then lock in it (`tb_bot::act_due`), also after the match was decided in it.
/// Placement: the match's ranks, seats that topped out in the same frame tied (a double KO is a draw); seats still
/// in play at the limit by attack, then lower stack, equal keys tied; in Quick Play the final altitude.
pub fn play_match(
    rules: &Arc<RuleConfig>,
    seats: &[Side],
    seed: u32,
    frame_limit: u32,
) -> MatchResult {
    let n = seats.len();
    let quick_play = rules.mode == Mode::QuickPlay;
    let mut m = Match::new(Arc::clone(rules), n, seed);
    let mut ds: Vec<Driver> = seats
        .iter()
        .enumerate()
        .map(|(i, &s)| driver(rules, s, i, seed))
        .collect();
    let mut kills = vec![0; n];
    let mut play = vec![Play::default(); n];
    let mut out: Vec<Option<u32>> = vec![None; n];
    let note = |m: &Match, out: &mut Vec<Option<u32>>| {
        for (p, o) in out.iter_mut().enumerate() {
            if o.is_none() && m.game(p).outcome() == Some(Outcome::ToppedOut) {
                *o = Some(m.frame());
            }
        }
    };
    while let Some(next) = ds.iter().filter_map(|d| d.due(&m)).min() {
        if m.frame() > frame_limit || (m.finished() && !quick_play) {
            break;
        }
        if next == m.frame() {
            for (i, s, r) in act_due(&mut m, &mut ds) {
                kills[i] += s.info.kill as u32;
                play[i].add(&s, &r);
            }
            note(&m, &mut out);
        }
        m.advance_to(m.frame() + 1);
        note(&m, &mut out);
    }
    for (p, x) in play.iter_mut().enumerate() {
        x.frames = out[p].unwrap_or(m.frame());
    }
    let altitude: Vec<f64> = (0..n)
        .map(|p| m.zenith(p).map_or(0.0, |z| z.altitude()))
        .collect();
    // higher is better: topped out (by frame) < still in play (by attack, then lower stack) < ranked survivors
    let key = |p: usize| -> (u8, i64, i64) {
        let g = m.game(p);
        match (out[p], m.rank(p)) {
            (Some(f), _) => (0, f as i64, 0),
            (None, None) => (
                1,
                g.attack_total() as i64,
                -(g.board().stack_height() as i64),
            ),
            (None, Some(r)) => (2, -(r as i64), 0),
        }
    };
    let cmp = |a: usize, b: usize| {
        if quick_play {
            altitude[a].total_cmp(&altitude[b])
        } else {
            key(a).cmp(&key(b))
        }
    };
    let (mut place, mut first) = (vec![0.0; n], vec![0.0; n]);
    for p in 0..n {
        let better = (0..n).filter(|&q| cmp(q, p).is_gt()).count();
        let tied = (0..n).filter(|&q| q != p && cmp(q, p).is_eq()).count();
        place[p] = 1.0 + better as f64 + tied as f64 / 2.0;
        if better == 0 {
            first[p] = 1.0 / (tied + 1) as f64;
        }
    }
    MatchResult {
        place,
        first,
        adjudicated: if quick_play {
            (0..n).any(|p| m.game(p).outcome().is_none())
        } else {
            !m.finished()
        },
        attack: (0..n).map(|p| m.game(p).attack_total()).collect(),
        pieces: (0..n).map(|p| m.game(p).pieces()).collect(),
        kills,
        altitude,
        floor: (0..n)
            .map(|p| m.zenith(p).map_or(0, |z| z.floor()))
            .collect(),
        out,
        play,
    }
}

/// Wilson score interval (95%) of a proportion `p` over `n` trials.
pub fn wilson(p: f64, n: f64) -> (f64, f64) {
    let z = 1.96f64;
    let d = 1.0 + z * z / n;
    let c = (p + z * z / (2.0 * n)) / d;
    let h = z * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt() / d;
    (c - h, c + h)
}

pub fn elo(p: f64) -> f64 {
    let p = p.clamp(1e-4, 1.0 - 1e-4);
    -400.0 * (1.0 / p - 1.0).log10()
}

/// Last frame a lock may come at when the seats place at most `max_pieces` pieces at the slowest side's pace (the
/// first lock at frame 0).
pub fn frame_limit(sides: &[Side], max_pieces: u32) -> u32 {
    let fpp = sides
        .iter()
        .map(|s| frames_per_piece(s.profile.pps))
        .max()
        .unwrap_or(1);
    max_pieces.saturating_mul(fpp).saturating_sub(1)
}
