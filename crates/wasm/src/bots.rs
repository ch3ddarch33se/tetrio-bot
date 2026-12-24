//! Bot seats: what `match_new` resolved for them, the `observe` message (a TBP `start` that a bot worker's
//! `tb_bot::tbp::Session` accepts), the moves a worker's suggestion turns into (`match_tick.moves`, TBP locations)
//! and the in-instance `tb_bot::Driver` that plays the seat in `match_run`; and the keys of its next move shown on the
//! snapshot's piece (`BotSeat::show_keys`).
//!
//! A TBP board has no full rows (`tb_bot::tbp`), so `observe` leaves out the full unclearable rows of Quick Play
//! (fatigue lines, closed wound lines) and a move is lifted back over those below it. A move is matched against the
//! match by its cells and spin (`Match::lock`); a spin the move generation lists under another spin of the same kind
//! is mapped as `tb_bot::Driver` maps the placements of `match_run` (`as_listed`), so both paths lock the same.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tb_bot::driver::{apply_strategy, strategy_at};
use tb_bot::tbp::{from_location, to_location, Location};
use tb_bot::{garbage_rows, Bot, Driver, Observation, Profile, SearchInfo, Suggestion, Weights};
use tb_engine::game::{Game, LockResult, GARBAGE_KIND};
use tb_engine::movegen::{generate, GenOpts, Input, Placement};
use tb_engine::movement::{collides, drop_to_floor, try_down, try_rotate, try_shift, RotDir};
use tb_engine::piece::cells;
use tb_engine::versus::{Match, MoveError, Strategy};
use tb_engine::{BagType, Piece, PieceState, RuleConfig, Spin};

/// A bot seat's player as `match_new` resolved it (`seats[i].profile`, `.weights`, `.pps`).
#[derive(Clone, Copy, Debug)]
pub struct BotSpec {
    /// The profile, `pps` replaced by the seat's own.
    pub profile: Profile,
    pub weights: Weights,
}

/// One entry of `match_tick.moves`: a worker's suggestion for a bot seat.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub seat: usize,
    /// Hold first (the placement is then of the piece that comes out of hold, or of the next piece).
    #[serde(default)]
    pub hold: bool,
    pub placement: TbpPlacement,
    /// Targeting strategy to set first; absent: derived from `info` as the bot derives it (`Suggestion::strategy`).
    #[serde(default)]
    pub strategy: Option<Strategy>,
    /// The suggestion's `move_info` (only `kill`, `spike`, `target` and `missed` are read).
    #[serde(default)]
    pub info: Option<MoveInfo>,
}

/// A TBP move: the location the suggestion names and its spin.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TbpPlacement {
    pub location: Location,
    pub spin: Spin,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MoveInfo {
    #[serde(default)]
    pub kill: bool,
    #[serde(default)]
    pub spike: u16,
    /// Index into the observation's opponents.
    #[serde(default)]
    pub target: Option<usize>,
    /// What the bot let go on purpose at this move (`tb_bot::tbp`), as the suggestion gives it.
    #[serde(default)]
    pub missed: Option<Value>,
}

/// What a seat let go on purpose, over its moves that carried a `missed` (snapshot `missed`). A finishing blow is let
/// go by one decision, move after move while it is on (`tb_bot`'s `finish_missed`): moves in a row that report it are
/// one.
#[derive(Clone, Debug, Serialize)]
pub struct LetGo {
    /// The last one, as the suggestion gave it.
    pub what: Value,
    /// Frame of that move (the first of them).
    pub frame: u32,
    /// How many in this match.
    pub count: u32,
    /// The seat's pieces after the last move that reported it.
    #[serde(skip)]
    pieces: u32,
}

/// One key a frontend presses for a move (TBP `move_info.inputs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyName {
    Hold,
    Left,
    Right,
    DasLeft,
    DasRight,
    Cw,
    Ccw,
    Flip,
    SoftDrop,
    SonicDrop,
    HardDrop,
}

impl KeyName {
    /// The movement (None: the hold).
    fn input(self) -> Option<Input> {
        Some(match self {
            KeyName::Hold => return None,
            KeyName::Left => Input::Left,
            KeyName::Right => Input::Right,
            KeyName::DasLeft => Input::DasLeft,
            KeyName::DasRight => Input::DasRight,
            KeyName::Cw => Input::Cw,
            KeyName::Ccw => Input::Ccw,
            KeyName::Flip => Input::Flip,
            KeyName::SoftDrop => Input::SoftDrop,
            KeyName::SonicDrop => Input::SonicDrop,
            KeyName::HardDrop => Input::HardDrop,
        })
    }
}

/// The keys of a seat's next move, drawn before the move is played (`show_keys`): display only.
pub struct Shown {
    /// The piece after each key: the match frame the key is pressed in and where the piece is then.
    steps: Vec<(u32, PieceState)>,
    /// The first step's hold: the hold slot and the queue after it.
    held: Option<Held>,
    /// Garbage rows on the board the keys were found for (`tb_bot::garbage_rows`).
    rows: u32,
}

pub struct Held {
    pub hold: Option<Piece>,
    pub locked: bool,
    pub queue: Vec<Piece>,
}

/// The kill check of a seat's last suggestion (snapshot `kill`).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Kill {
    /// The search found a lethal spike and plays for it.
    pub kill: bool,
    /// Largest attack it expects to land within 4 locks.
    pub spike: u16,
    /// Frame of the move.
    pub frame: u32,
}

impl Kill {
    fn of(info: &SearchInfo, frame: u32) -> Kill {
        Kill {
            kill: info.kill,
            spike: info.spike,
            frame,
        }
    }
}

/// What `observe` told the worker, for the move that answers it.
struct Observed {
    /// Garbage rows on the board then (`tb_bot::garbage_rows`).
    rows_in: u32,
    /// Board rows left out of the TBP board (full rows), bottom-up.
    removed: Vec<usize>,
    /// The move is played under 20G (`Observation::twenty_g`).
    twenty_g: bool,
}

/// TBP counters must stay below this (`tb_bot::tbp`).
const MAX_COUNTER: u32 = 1 << 30;

pub struct BotSeat {
    pub spec: BotSpec,
    seed: u64,
    /// `match_run`'s driver and the node budget it was built with.
    driver: Option<(u32, Driver)>,
    observed: Option<Observed>,
    pub kill: Option<Kill>,
    pub missed: Option<LetGo>,
    shown: Option<Shown>,
    moves: Vec<Placement>,
}

impl BotSeat {
    pub fn new(spec: BotSpec, seed: u64) -> BotSeat {
        BotSeat {
            spec,
            seed,
            driver: None,
            observed: None,
            kill: None,
            missed: None,
            shown: None,
            moves: Vec::new(),
        }
    }

    /// Builds `match_run`'s driver for a search of `nodes` child evaluations (None: the profile's), or keeps the one
    /// built for that budget. A rebuilt driver starts fresh (no pace stamp, no target memory).
    pub fn prepare(
        &mut self,
        rules: &Arc<RuleConfig>,
        seat: usize,
        nodes: Option<u32>,
    ) -> Result<(), String> {
        let n = nodes.unwrap_or(self.spec.profile.nodes);
        if n == 0 {
            return Err(format!(
                "seat {seat}: the profile is time-bound (nodes 0): give match_run a node budget (nodes)"
            ));
        }
        if self.driver.as_ref().is_none_or(|(k, _)| *k != n) {
            let profile = Profile {
                nodes: n,
                think_ms: 0,
                ..self.spec.profile
            };
            let bot = Bot::new(Arc::clone(rules), self.spec.weights, profile, self.seed);
            self.driver = Some((n, Driver::new(bot, seat, profile.pps)));
        }
        Ok(())
    }

    /// `match_run`: the driver's move if it is due at frame `f` (`Driver::due` / `Driver::think`), the match as it
    /// is before any seat moves at `f`.
    pub fn think(&mut self, m: &Match, f: u32) -> Option<Suggestion> {
        let (_, d) = self.driver.as_mut()?;
        if d.due(m)? > f {
            return None;
        }
        d.think(m)
    }

    /// `match_run`: plays the move `think` returned at frame `f` (`Driver::play`).
    pub fn drive(&mut self, m: &mut Match, f: u32, s: &Suggestion) -> Option<LockResult> {
        let (_, d) = self.driver.as_mut()?;
        let r = d.play(m, s)?;
        self.kill = Some(Kill::of(&s.info, f));
        Some(r)
    }

    /// The TBP `rules` message for this seat's worker session: the match's rules, the randomizer they announce,
    /// the resolved profile and weights (whole objects: they replace the session's) and the seat's bot seed (so the
    /// worker's bot is `match_run`'s).
    pub fn tbp_rules(&self, rules: &RuleConfig) -> Value {
        let mut msg = json!({
            "type": "rules", "ruleset": rules, "profile": self.spec.profile, "weights": self.spec.weights,
            "seed": self.seed,
        });
        if let Some(r) = randomizer(rules.bag) {
            msg["randomizer"] = json!(r);
        }
        msg
    }

    /// The bot's observation of `m` (`Observation::from_match`) as a TBP `start` message with this project's
    /// extensions (`tb_bot::tbp`: `frame`, `zenith.floor`, `last_cleared` (`Game::last_was_clear`, the clutch state of
    /// the hold piece's spawn), the meter with its phases, `entering`, `entry_locked_until`, `garbage_bonus`,
    /// `messiness`, and `twenty_g` and `current`, which override the session's own derivation, so the worker's
    /// `Bot::suggest` sees this observation), for a move played at match frame `frame`
    /// (default: now). The lock stamp, the garbage multiplier and the entry cap are read where that lock happens
    /// (`Observation::from_game` at the stamp: the frame, or the next one without hard drop); 20G as `Match::lock`
    /// will find it at `frame`: the gravity then, the gravity grace run down by the frames the piece waits (the
    /// match's Fall), which `Game::advance_to` alone does not do. Remembered for the move that answers it.
    pub fn observe(&mut self, m: &Match, seat: usize, frame: Option<u32>) -> Result<Value, String> {
        let mut obs = Observation::from_match(m, seat);
        let g = m.game(seat);
        if let Some(f) = frame {
            let stamp = f.saturating_add(!m.rules().allow_hard_drop as u32);
            if stamp >= MAX_COUNTER {
                return Err(format!("frame: {f} is out of range (allowed: below 2^30)"));
            }
            if stamp > obs.frame {
                let at = Observation::from_game(g, stamp, Vec::new());
                obs.frame = stamp;
                obs.multiplier = at.multiplier;
                obs.garbage_cap = at.garbage_cap;
                let mut then = g.clone();
                then.advance_to(f);
                then.lower_glock(f.saturating_sub(m.frame()) as f64);
                obs.twenty_g = m.rules().gravity_may_20g
                    && then.effective_gravity() >= g.board().height() as f64;
            }
        }
        let (board, removed) = tbp_board(g);
        let opponents: Vec<Value> = obs
            .opponents
            .iter()
            .map(|o| {
                json!({
                    "board": tbp_board(m.game(o.seat)).0, "hold": o.hold, "queue": o.queue,
                    "combo": (o.combo + 1).max(0), "b2b": o.b2b, "pending": o.pending, "alive": o.alive,
                    "targets_me": o.targets_me, "pps": o.pps,
                })
            })
            .collect();
        // where the piece is now (clutched, pushed up, dropped by 20G), lowered over the rows left out below it
        let mut current = obs.current;
        let low = cells(m.rules().kickset, current.piece, current.rot)
            .iter()
            .map(|&(_, dy)| current.y as i32 + dy as i32)
            .min()
            .unwrap_or(current.y as i32);
        current.y -= removed.iter().filter(|&&r| (r as i32) < low).count() as i8;
        let current = to_location(m.rules().kickset, current);
        let queue: Vec<Piece> = std::iter::once(obs.current.piece)
            .chain(obs.queue.iter().copied())
            .collect();
        let mut start = json!({
            "type": "start", "hold": obs.hold, "queue": queue, "combo": (obs.combo + 1).max(0),
            "back_to_back": obs.b2b >= 0, "board": board, "frame": obs.frame, "pieces": obs.pieces, "b2b": obs.b2b,
            "sent_total": obs.sent_total, "multiplier": obs.multiplier, "garbage_cap": obs.garbage_cap,
            "targeted_by": obs.targeted_by, "can_hold": obs.can_hold, "incoming": obs.incoming,
            "last_cleared": obs.last_cleared, "twenty_g": obs.twenty_g, "current": current, "opponents": opponents,
            "entering": obs.entering, "entry_locked_until": obs.entry_locked_until,
            "garbage_bonus": obs.garbage_bonus, "messiness": [obs.messiness.0, obs.messiness.1],
        });
        let named = |counts: [u8; 7]| -> Value {
            Piece::ALL
                .iter()
                .map(|&p| (p.to_char().to_string(), json!(counts[p as usize])))
                .collect::<serde_json::Map<_, _>>()
                .into()
        };
        match m.rules().bag {
            BagType::Bag7 => {
                let left: Vec<Piece> = Piece::ALL
                    .into_iter()
                    .filter(|&p| obs.bag[p as usize] > 0)
                    .collect();
                start["randomizer"] = json!({"type": "seven_bag", "bag_state": left});
            }
            BagType::Bag14 => {
                start["randomizer"] = json!({
                    "type": "general_bag", "current_bag": named(obs.bag), "filled_bag": named([2; 7]),
                });
            }
            _ => {}
        }
        if let Some(z) = &obs.zenith {
            let last_clear = z
                .last_clear
                .map(|(lines, piece, spin)| json!({"lines": lines, "type": piece, "spin": spin}));
            start["zenith"] = json!({
                "floor": z.floor, "last_clear": last_clear, "clutch_lost": z.clutch_lost, "blighted": z.blighted,
            });
        }
        self.observed = Some(Observed {
            rows_in: garbage_rows(g),
            removed,
            twenty_g: obs.twenty_g,
        });
        Ok(start)
    }

    /// Shows the seat's next move on its piece, key by key: key `inputs[i]` is pressed in match frame `at[i]`, so the
    /// snapshots after that frame draw the piece where the key left it. Display only: neither the match nor the move
    /// to come knows of it. The keys follow the path contract (`movegen::Input`) from where the piece is now, under
    /// the gravity the last `observe` found. Returns the piece after each key; an error (and nothing shown) if one
    /// cannot be pressed.
    pub fn show_keys(
        &mut self,
        g: &Game,
        inputs: &[KeyName],
        at: &[u32],
    ) -> Result<Vec<PieceState>, String> {
        self.shown = None;
        if inputs.len() != at.len() {
            return Err(format!(
                "at: {} frames for {} inputs",
                at.len(),
                inputs.len()
            ));
        }
        if at.windows(2).any(|w| w[0] > w[1]) {
            return Err("at: the frames must not decrease".into());
        }
        let twenty_g = self.observed.as_ref().is_some_and(|o| o.twenty_g);
        let (board, rules) = (g.board(), g.rules());
        let mut s = g.current().ok_or("no piece in play")?;
        if twenty_g {
            s = drop_to_floor(board, rules, s);
        }
        let mut held = None;
        let mut steps = Vec::with_capacity(inputs.len());
        for (i, (&key, &f)) in inputs.iter().zip(at).enumerate() {
            s = match key.input() {
                None => {
                    let mut after = g.clone();
                    if i > 0 || !after.hold() {
                        return Err(format!("inputs[{i}]: hold is not available"));
                    }
                    held = Some(Held {
                        hold: after.hold_piece(),
                        locked: !after.can_hold(),
                        queue: after.preview().to_vec(),
                    });
                    let s = after.current().ok_or("no piece after the hold")?;
                    if twenty_g {
                        drop_to_floor(board, rules, s)
                    } else {
                        s
                    }
                }
                Some(input) => press(g, s, input, twenty_g)
                    .ok_or_else(|| format!("inputs[{i}]: {input:?} is blocked"))?,
            };
            steps.push((f, s));
        }
        let out = steps.iter().map(|&(_, s)| s).collect();
        self.shown = Some(Shown {
            steps,
            held,
            rows: garbage_rows(g),
        });
        Ok(out)
    }

    /// Nothing is shown any more: the piece is drawn where it is.
    pub fn clear_shown(&mut self) {
        self.shown = None;
    }

    /// After a frame: garbage that entered the board since the keys were found makes them stale. The piece then stays
    /// where it was shown last until the keys of the new suggestion come (or, if that is inside the stack now, is
    /// drawn where it is).
    pub fn settle_shown(&mut self, g: &Game, frame: u32) {
        let rows = garbage_rows(g);
        if let Some(k) = self.shown.as_mut().filter(|k| k.rows != rows) {
            k.rows = rows;
            k.steps.retain(|&(f, _)| f < frame);
            if k.steps
                .last()
                .is_none_or(|&(_, s)| collides(g.board(), g.rules(), s))
            {
                self.shown = None;
            }
        }
    }

    /// The piece as shown at match frame `frame` and what the hold changed, if a key was pressed before it.
    pub fn shown(&self, frame: u32) -> Option<(PieceState, Option<&Held>)> {
        let k = self.shown.as_ref()?;
        let &(_, s) = k.steps.iter().rev().find(|&&(f, _)| f < frame)?;
        Some((s, k.held.as_ref()))
    }

    /// Plays a worker's move for seat `seat` at the match's frame: strategy, hold, then `Match::lock` (hard drop
    /// where the rules allow it). A placement that is illegal after garbage entered the board since the observation
    /// is tried once more, raised by the rows that entered; if that fails too, the error is the reason to report.
    /// The checks before the hold change nothing; a refused lock after a hold keeps the hold.
    pub fn play(
        &mut self,
        m: &mut Match,
        rules: &RuleConfig,
        seat: usize,
        mv: &Move,
    ) -> Result<LockResult, String> {
        let f = m.frame();
        let g = m.game(seat);
        let cur = g.current().ok_or("no piece in play")?;
        let loc = &mv.placement.location;
        let mut state = from_location(rules.kickset, loc).ok_or_else(|| {
            format!(
                "placement.location ({}, {}) is far outside the board",
                loc.x, loc.y
            )
        })?;
        let observed = self.observed.take();
        if let Some(o) = &observed {
            state.y = state.y.saturating_add(o.lift(rules, state));
        }
        let placed = if mv.hold {
            if !g.can_hold() {
                return Err("hold is not available".into());
            }
            g.hold_piece().unwrap_or(g.queue()[0])
        } else {
            cur.piece
        };
        if state.piece != placed {
            return Err(format!(
                "the piece to place is {}",
                crate::world::piece_name(placed)
            ));
        }
        let entered = observed
            .as_ref()
            .map_or(0, |o| garbage_rows(g).saturating_sub(o.rows_in));
        if let Some(s) = mv.strategy.or_else(|| {
            let i = mv.info.as_ref()?;
            strategy_at(m, seat, i.kill, i.target)
        }) {
            apply_strategy(m, seat, s);
        }
        if mv.hold {
            m.hold(seat);
        }
        let spin = mv.placement.spin;
        let mut lock = |m: &mut Match, state: PieceState| {
            let p = as_listed(m, seat, Placement { state, spin }, &mut self.moves);
            m.lock(seat, p, rules.allow_hard_drop)
        };
        let res = match lock(m, state) {
            Err(MoveError::Illegal) if entered > 0 => {
                let y = (state.y as i64 + entered as i64).clamp(i8::MIN as i64, i8::MAX as i64);
                lock(
                    m,
                    PieceState {
                        y: y as i8,
                        ..state
                    },
                )
            }
            r => r,
        }
        .map_err(|e| e.to_string())?;
        self.shown = None;
        self.kill = mv.info.as_ref().map(|i| Kill {
            kill: i.kill,
            spike: i.spike,
            frame: f,
        });
        if let Some(what) = mv.info.as_ref().and_then(|i| i.missed.clone()) {
            let pieces = m.game(seat).pieces();
            let finish = |w: &Value| w["what"] == "finish";
            match &mut self.missed {
                Some(l) if finish(&what) && finish(&l.what) && l.pieces + 1 == pieces => {
                    l.pieces = pieces
                }
                last => {
                    let count = last.as_ref().map_or(0, |l| l.count) + 1;
                    *last = Some(LetGo {
                        what,
                        frame: f,
                        count,
                        pieces,
                    });
                }
            }
        }
        Ok(res)
    }
}

impl Observed {
    /// Rows to raise a TBP placement by: the left-out rows at or below its lowest cell.
    fn lift(&self, rules: &RuleConfig, s: PieceState) -> i8 {
        let low = cells(rules.kickset, s.piece, s.rot)
            .iter()
            .map(|&(_, dy)| s.y as i32 + dy as i32)
            .min()
            .unwrap_or(s.y as i32);
        let mut y = low;
        for &r in &self.removed {
            if r as i32 <= y {
                y += 1;
            }
        }
        (y - low) as i8
    }
}

/// The piece after one key from `s` (the path contract, `movegen::Input`; the final drop included): None if the key
/// moves nothing.
fn press(g: &Game, s: PieceState, input: Input, twenty_g: bool) -> Option<PieceState> {
    let (board, rules) = (g.board(), g.rules());
    let slam = |s| {
        if twenty_g {
            drop_to_floor(board, rules, s)
        } else {
            s
        }
    };
    let turn = |dir| try_rotate(board, rules, s, dir).map(|r| r.state);
    match input {
        Input::Left => try_shift(board, rules, s, -1).map(slam),
        Input::Right => try_shift(board, rules, s, 1).map(slam),
        Input::DasLeft | Input::DasRight => {
            let dx = if input == Input::DasLeft { -1 } else { 1 };
            let mut t = slam(try_shift(board, rules, s, dx)?);
            while let Some(n) = try_shift(board, rules, t, dx) {
                t = slam(n);
            }
            Some(t)
        }
        Input::Cw => turn(RotDir::Cw),
        Input::Ccw => turn(RotDir::Ccw),
        Input::Flip => turn(RotDir::Flip),
        Input::SoftDrop => try_down(board, rules, s),
        Input::SonicDrop | Input::HardDrop => Some(drop_to_floor(board, rules, s)),
    }
}

/// The TBP randomizer a bag type announces (None: "unknown").
fn randomizer(bag: BagType) -> Option<&'static str> {
    match bag {
        BagType::Bag7 => Some("seven_bag"),
        BagType::Bag14 => Some("general_bag"),
        _ => None,
    }
}

/// A TBP board (rows bottom first up to the highest cell; `null` empty, the piece letter, `"G"` garbage) and the
/// full rows left out of it (bottom-up board indices).
fn tbp_board(g: &Game) -> (Value, Vec<usize>) {
    let b = g.board();
    let mut rows = Vec::new();
    let mut removed = Vec::new();
    for y in 0..b.stack_height() {
        let row: Vec<Value> = (0..b.width())
            .map(|x| match g.cell_kind(x, y) {
                0 => Value::Null,
                GARBAGE_KIND => json!("G"),
                k => Piece::from_index(k as usize - 1).map_or_else(|| json!("G"), |p| json!(p)),
            })
            .collect();
        if row.iter().all(|c| !c.is_null()) {
            removed.push(y);
        } else {
            rows.push(Value::Array(row));
        }
    }
    (Value::Array(rows), removed)
}

/// `p` as `Match::lock` lists it: the listed placement with the same cells and spin, else the one with the same
/// cells and a spin of the same kind (none / some), else `p` (`tb_bot::Driver::as_listed`, which plays
/// `match_run`'s moves, maps them the same way).
fn as_listed(m: &Match, seat: usize, p: Placement, moves: &mut Vec<Placement>) -> Placement {
    let (g, rules) = (m.game(seat), m.rules());
    let Some(cur) = g.current() else {
        return p;
    };
    let opts = GenOpts {
        twenty_g: rules.gravity_may_20g && g.effective_gravity() >= g.board().height() as f64,
        no_soft_drop: false,
    };
    generate(g.board(), rules, cur, opts, moves);
    let key = cell_key(rules, p.state);
    let same = |q: &&Placement| cell_key(rules, q.state) == key;
    let mut found = moves.iter().filter(same);
    let exact = found.clone().find(|q| q.spin == p.spin);
    let kind = || found.find(|q| (q.spin != Spin::None) == (p.spin != Spin::None));
    exact.or_else(kind).copied().unwrap_or(p)
}

/// The cells of a piece state, sorted.
fn cell_key(rules: &RuleConfig, s: PieceState) -> [(i8, i8); 5] {
    let mut c = [(i8::MAX, i8::MAX); 5];
    for (k, &(dx, dy)) in cells(rules.kickset, s.piece, s.rot).iter().enumerate() {
        c[k] = (s.x + dx, s.y + dy);
    }
    c.sort_unstable();
    c
}
