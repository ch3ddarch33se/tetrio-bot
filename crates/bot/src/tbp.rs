//! Tetris Bot Protocol (TBP) session: a pure state machine from frontend messages to bot messages, one JSON object
//! per message. No clock, threads or I/O: the caller moves the lines (stdio, WebSocket, Web
//! Worker) and supplies the think-time closure.
//!
//! # Protocol
//!
//! Standard TBP (`0000-mvp`): the bot sends `info` on launch (`Session::info`); the frontend sends `rules` (answer
//! `ready`, or `error` with reason `unsupported_rules`), `start`, `suggest` (answer `suggestion`), `play`,
//! `new_piece`, `stop` and `quit`. Messages of an unknown type are ignored, unknown attributes too.
//! Supported features (listed in `info`): `randomizer` (`0001`: `uniform`, `seven_bag`, `general_bag`, `unknown`)
//! and `move_info` (`0003`).
//!
//! - Queue: `start.queue[0]` is the piece to place, the rest are the previews. `play` removes the placed piece
//!   (two pieces when it held into an empty hold slot); `new_piece` appends one.
//! - Board: `start.board` lists rows bottom first, each `board_width` cells (`null` = empty, any string = filled,
//!   `"G"` = garbage). Rows may be omitted at the top; at most `board_height + 20` rows (40 for the standard 10×20
//!   field). No row may be full, and the highest of those rows must be empty. The bottom rows that contain a
//!   `"G"` cell count as garbage rows.
//! - Locations: `x`, `y` = the piece centre as the TBP spec defines it (SRS true rotation; I and O by their named
//!   mino), `y = 0` the bottom row; orientations `north`/`east`/`south`/`west` = rotation states 0/1/2/3 of the
//!   ruleset's kickset (every kickset uses the SRS shapes per rotation state; only the box position differs).
//!   See `to_location` / `from_location`.
//! - Counters: `combo` = consecutive clears so far (0 = none), `back_to_back` = the next difficult clear earns the
//!   B2B bonus.
//!
//! # Extensions
//!
//! - `rules` may carry `"ruleset"`: a `RuleConfig` JSON object (missing fields take the TETR.IO custom-room
//!   defaults) or an engine preset name such as `"tetra-league-s2"`; absent = the session's default ruleset.
//!   Or `"tetrio_options"` (not both): a TETR.IO game's options object (a room's, as the server sends it to a
//!   player), read by `RuleConfig::from_tetrio_options_ignoring_unknown`: `ready` then carries `"ignored"`, the
//!   names of the options the importer does not know (sorted; they are left out), and an option the engine does
//!   not support, or an invalid value, is `unsupported_rules` with each problem named in `detail`.
//!   `"profile"`: a level name (`"beginner"` … `"max"`, `"train-d"` … `"train-x"`) or an object whose fields
//!   replace those of the session's default profile (`nodes` and `think_ms` are one choice: an object that gives
//!   one of them and not the other sets the other to 0; a profile with both or neither positive is refused).
//!   `"weights"`: an object whose fields replace those of the ruleset's weight set (`weights.json` key = the
//!   ruleset's `name`, falling back to `"default"`). Unknown field names are an error. `"seed"`: the
//!   bot's random seed (an unsigned integer; default the session's), e.g. `tb_bot::bot_seed` of a match seat.
//! - `start` and `play` may carry the counters a TETR.IO player sees: `"frame"` (frame of the next lock),
//!   `"pieces"` (pieces placed so far), `"b2b"` (TETR.IO's B2B counter: −1 none, 0 after one difficult clear, …;
//!   overrides `back_to_back`), `"sent_total"` (lines sent so far as the opener-phase rule counts them),
//!   `"multiplier"` and `"garbage_cap"` (the garbage multiplier and per-lock entry cap at the next lock),
//!   `"twenty_g"` (bool: the game's effective gravity at the next lock is 20G, the piece spawns at the floor and the
//!   keys follow the 20G contract) and `"current"` (a location: where the piece to place, the first of `queue`, is
//!   now). Precedence: the session's own derivation is the default and an attribute the frontend sends overrides it.
//!   Without `"twenty_g"` the session computes the flag from the ruleset, `frame` and `zenith.floor` (see Quick Play
//!   below), which leaves out level gravity, Zen gravity and pauses of the grace countdown: a frontend that knows the
//!   game's effective gravity (the arena does) sends it. Without `"current"` the piece is at its spawn, raised by the
//!   clutch when `"last_cleared"` says so; a piece that rising garbage lines pushed up (continuous entry), or any
//!   other position the frontend knows, is stated with `"current"` (refused as `invalid_position` for another piece
//!   than `queue[0]` or one that overlaps). `play` derives both again unless it states them,
//!   `"targeted_by"`
//!   (players targeting us), `"can_hold"`, `"last_cleared"` (the last lock cleared lines: with the ruleset's clutch on,
//!   a spawn that collides, the piece in play and the one a hold brings in, is raised row by row until it fits),
//!   `"incoming"` (the garbage meter in queue order:
//!   `[{"amount", "ready_frame", "sender"}]`, `ready_frame` = first frame its lines may enter; only the first 255
//!   lines are kept, more is lethal on any board; optional per item, as `obs::Incoming`: `"hit_frame"` (default
//!   `ready_frame`, null while in flight), `"delay"` and `"phase"` (the meter's caution / danger timing and colour:
//!   `"sleeping"`, `"caution"`, `"danger"`, `"spawn"`; default 0, `"spawn"`), `"shielded"`, `"windup"`), the
//!   garbage state on screen `"entering"` (continuous entry: lines still rising), `"entry_locked_until"` (no line
//!   rises before this frame) — both 0 unless stated, `play` resets them —, `"garbage_bonus"` (the stored
//!   defensive target bonus; `play` derives it as `Game::lock` does: a clear under `target_bonus: "defensive"` with
//!   `targeted_by` ≥ 2 stores it, so `targeted_by` must be current; Quick Play has no target bonus, it stays 0)
//!   and `"messiness"` (`[change, inner]`, the hole-column chances in effect, e.g. of a Quick Play floor, any
//!   finite value from 0, 1 and more = always; default the ruleset's, kept by `play`), and `"opponents"`
//!   (`[{"board", "hold", "queue" (falling piece first), "combo", "back_to_back", "b2b", "pending", "alive",
//!   "targets_me", "pps"}]`, same conventions as `start`; a frontend sends them in every game of three or more
//!   players: the bot plays a free-for-all differently (pending garbage enters its searched boards, and its danger
//!   has a floor while its stack is the highest, weight `magnet`), and without views it takes a royale ruleset or
//!   `"targeted_by"` ≥ 2 for a free-for-all and anything else for a duel). Defaults in `start`: frame 0, nothing placed, sent or
//!   pending, multiplier and cap from the ruleset's ramps at the lock (`frame`, or `frame − 1` without hard drop),
//!   `can_hold` = the ruleset's `hold`, `last_cleared` false.
//!   Counters must stay below 2^30, `combo` and `b2b` at most 10 000.
//! - `play` advances the position by the lock rules (line clears, B2B, combo, attack, cancelling the meter,
//!   opener phase); each extension field present in `play` then replaces the derived value. Without `"frame"` the
//!   next lock is assumed `driver::frames_per_piece(pps)` frames later (`pps` of the profile); without `"multiplier"` / `"garbage_cap"`
//!   the ruleset's ramps at the new lock frame are used. The bot cannot see garbage hole columns: if a lock lets garbage
//!   into the board (Double Hole reversed's refill and an opening wound line included), the session's board holds
//!   its own guess, so a frontend sends a fresh `start` whenever garbage enters the board. Under continuous entry
//!   (Quick Play) lines already tanked but still rising and the entry lock are stated with `"entering"` and
//!   `"entry_locked_until"` (above), the piece they pushed up with `"current"`. `play` resets both and derives the
//!   meter from what it knows, without phase timing: a Quick Play frontend sends `"incoming"` (with its phases),
//!   `"entering"` and `"entry_locked_until"` with every `play`; then the derived counters (`garbage_bonus`, …) are
//!   the game's (`tests/tbp.rs`, conversations). Under `rounding: "rng"` (Quick Play) the game rounds a fractional
//!   attack up or down by its hidden garbage RNG, while `play` rounds to nearest (the likelier outcome), so the lines
//!   sent and `sent_total` may differ by the rounding: a frontend that knows them states `"sent_total"`.
//! - Pieces: `"I5"`, TETR.IO Quick Play's five-cell I (dealt once per run; the standard has no such piece), is
//!   accepted wherever a piece is: `queue`, `hold`, `new_piece`, moves, opponents' `queue`. Its location is its
//!   middle (third) mino, which it rotates about; the orientations are its rotation states as for the other pieces.
//!   A bag randomizer state (`seven_bag`, `general_bag`) counts the seven tetrominoes only: a `start` whose state
//!   lists the I5 is `invalid_message`, and `new_piece` with the I5 is `invalid_piece` while such a state is tracked;
//!   with `uniform` or `unknown` it is simply played. The bot names only pieces it was given, so a frontend without
//!   the extension never meets it.
//! - Quick Play (a ruleset of mode `"quick-play"`): the session keeps the lock state a player deduces from their
//!   own clears, as `Game::lock` derives it in `play`: All-Spin's dupe reference (the last clear or line-less spin)
//!   and wound lines, All-Spin reversed's lost clutch, Double Hole reversed's blight. `start` and `play` may carry
//!   `"zenith"`: `{"floor", "last_clear": {"lines", "type", "spin"} or null, "clutch_lost", "blighted"}` (`floor`
//!   0..=10, 0 = a game outside a run; `last_clear.lines` = the scored line count 0..=4, 0 only with a spin); the
//!   fields present replace the derived ones (`start`: floor 0, no last clear, clutch on, not blighted). It is
//!   `invalid_message` in other modes. A TBP board has no full rows, so it cannot describe fatigue lines or closed
//!   wound lines: `start` begins without them, and the session's own wound lines carry hole columns it guessed.
//!   The gravity of a run (floor 1 or more) is the mode's: the Gravity mod adds a bump at every floor, Gravity
//!   reversed sets gravity 20 from floor 1 (the ruleset's own gravity is 0), and the run's gravity grace holds the
//!   effective gravity at 0 up to frame 60, then ramps it up to the full gravity at frame 241 (`(1 − g/180)²` of it,
//!   g = 241 − frame frames of grace left). The session reads 20G from `frame` and `zenith.floor`, so a Quick Play
//!   frontend must send both in `start` and in `play` (or `"twenty_g"` itself): without `zenith.floor` (floor 0) it
//!   plans a Gravity reversed run as gravity 0, with keys that 20G cannot execute.
//! - Moves carry `"hold"` (bool). In `play` it overrides the TBP inference "hold iff the placed piece is not the
//!   current one", which cannot express holding a piece of the same type into an empty slot. `suggestion` never
//!   asks for such a hold: it suggests the same placement without hold (the board after it is the same), unless
//!   that placement cannot be reached from the current piece (a clutch-raised spawn).
//! - `suggestion` carries one move (the bot's choice; none when no placement is legal, i.e. the bot forfeits) and
//!   `move_info` = `{"nodes", "depth", "score", "kill", "danger", "spike", "target", "pv": [moves], "inputs":
//!   [...]}` (the bot's `SearchInfo`, the opponent index to target, and the key presses from spawn to lock:
//!   `"hold"` first when the move holds, then `"left"`, `"right"`, `"das_left"`, `"das_right"`, `"cw"`, `"ccw"`,
//!   `"flip"`, `"soft_drop"`, `"sonic_drop"`, `"hard_drop"`). The last one is `"hard_drop"`, or `"sonic_drop"` when the
//!   ruleset disables hard drop (the piece then locks by lock delay). The keys follow the path contract on
//!   `movegen::Input`. Without 20G: one after the other; the piece moves only by them (`"das_left"` /
//!   `"das_right"` slide to the wall, `"soft_drop"` = one row, `"sonic_drop"` = soft drop to the floor; at the end
//!   keep soft drop down until lock delay locks the piece). Below 20G the session plans so for any gravity, the
//!   ramp of a run's gravity grace included: send the keys at once, before gravity moves the piece. Under 20G (the
//!   effective gravity at the lock at least the board height; in a Quick Play run with Gravity reversed from frame
//!   241 on, earlier on boards lower than 20 rows): let a piece that is still in the air land first,
//!   then send `"hold"` and every key on one subframe, with no time passing between them — a rotation leaves the
//!   piece where its kick put it, possibly in the air, and the next key acts on it there; `"left"` / `"right"` move
//!   one cell and the piece slams to the floor; tap the key until blocked for `"das_left"` / `"das_right"` (taps
//!   beyond that change nothing, so tapping it board-width times always works);
//!   `"soft_drop"` never occurs; `"sonic_drop"` = hold soft drop until the piece has landed, then release it before
//!   the next key (at the end: release it once landed, and lock delay locks the piece). Sending each key on its own
//!   frame instead lets the piece fall between them and can lock it elsewhere. The names are stable.
//! - `suggestion` carries `"wasted"` (beside `moves`): how many of `move_info.inputs` a finesse error added (a
//!   redundant shift pair; 0 without one). A frontend that paces the bot charges their time before the next piece
//!   (`driver::frames_after_lock` over `inputs.length` keys); one that executes the keys itself ignores it. A
//!   suggestion without a move has no `"wasted"`.
//! - With a profile that has `"human"` (the training levels), `suggestion` also carries `"time"` beside
//!   `"wasted"`: this piece's own time in whole milliseconds (`Suggestion::time`, frames × 1000 / 60 rounded; the
//!   frames are round(time × 0.06)), measured from the last lock to this one; the wasted keys are inside it. A
//!   frontend that paces the bot plays the move no earlier than `time` after its last lock (and observes no earlier
//!   than `driver::human_floor` after it, `driver::Driver::due`) instead of charging `frames_after_lock`. Without
//!   `"human"` there is no `"time"`.
//! - With `"human"`, `suggestion` also carries `"key_times"` beside `"time"`: one entry per entry of
//!   `move_info.inputs` (the hold first), the whole milliseconds after the last lock at which that key is pressed
//!   (`Suggestion::key_times`; frames = round(ms × 0.06)): strictly increasing, at least 3 frames apart, the first
//!   not before `driver::human_floor`, the last equal to `"time"`. The piece waits, then moves key by key, and in a
//!   hard decision (`SearchInfo::difficulty` 1) it hovers before the drop. A frontend that animates the bot's piece
//!   or presses real keys follows them; the lock still comes at `"time"`.
//! - With `"human"`, `move_info` carries `"missed"` when the bot let something go on purpose at this move
//!   (`SearchInfo::missed`, NOTES.md §3.6), absent otherwise: `{"what": "chance", "piece": "T", "lines": 2, "spin":
//!   "full", "all_clear": false}` (its best move was four lines, an all clear or a spin that clears and sends a
//!   line, and it played another; piece and spin spelled as in moves, `lines` as the lock scores them), `{"what":
//!   "finish"}` (the kill check saw a finishing blow and it let the opponent live: another move than the one that goes
//!   for the kill, and one that finishes nobody as the boards stand), `{"what": "placement", "loss": 0.31}` (a
//!   deliberately weaker placement: (best − it) / (best − median root move) over the search scores, two decimals) or
//!   `{"what": "skim"}` (a single that sends nothing, cleared early where its best move cleared nothing; never in 40
//!   Lines). Nothing is let go while the lines pending at the opponent already put them out.
//! - Four lines are not let go twice running (`Observation::well_left`). The session remembers its own answers since
//!   `rules`, by the number of pieces placed, so a frontend that sends every position with its own `start` states
//!   `pieces`. `move_info` carries `"well_left": true` while the last four lines on offer were let go and none have
//!   been taken since, absent otherwise. A frontend that may go on in mid-game with another session, such as a bot
//!   program started anew, hands it back: `"well_left"` (bool) in `start` or `play` is what the session then knows
//!   before that piece (the value after the last answer for an earlier piece), in place of its own memory.
//! - `error` carries `"reason"` and a human-readable `"detail"`. Reasons: `unsupported_rules` (the rules message
//!   was rejected; send `rules` again), `invalid_message` (not JSON, no `type`, or a malformed or out-of-range
//!   attribute), `unexpected_message` (out of order: `start` before `ready`, `suggest`/`play`/`new_piece`/`stop`
//!   outside a game, `rules` during a game), `invalid_position` (a board the bot cannot represent, a queue
//!   without a piece to place), `invalid_move` (a `play` that does not fit the position) and `invalid_piece`
//!   (`new_piece` with a piece the randomizer state says cannot come). Apart from a rejected `rules`, a message
//!   answered with `error` changes nothing.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tb_engine::config::{KickSet, Mode, ZenithMod};
use tb_engine::movegen::{find_path, Input, Placement};
use tb_engine::movement::{collides, drop_to_floor, try_down};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets;
use tb_engine::versus::Strategy;
use tb_engine::zenith::GRAVITY_BUMPS;
use tb_engine::{Board, Piece, PieceState, RuleConfig, Spin};

use crate::bot::{gen_opts, Bot, Missed, Suggestion, KEY_FRAMES};
use crate::driver::frames_per_piece;
use crate::obs::{Incoming, Observation, OpponentView, Phase, WellMemory, ZenithView};
use crate::profile::{budget_patch, Profile, Profiles};
use crate::sim::{lock_frame, Sim, State};
use crate::weights::WeightSets;

/// Rotation states 0..4 by their TBP names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    North,
    East,
    South,
    West,
}

const ORIENTATIONS: [Orientation; 4] = [
    Orientation::North,
    Orientation::East,
    Orientation::South,
    Orientation::West,
];

/// A TBP piece location: the piece centre per the TBP spec, `y = 0` the bottom row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    #[serde(rename = "type")]
    pub piece: Piece,
    pub orientation: Orientation,
    pub x: i32,
    pub y: i32,
}

/// The cells of a TBP location relative to its centre (y up), from the spec: J, L, S, T, Z turn about their SRS
/// rotation centre (a cell); the I's centre is its middle-left / middle-top / middle-right / middle-bottom mino and
/// the O's its bottom-left / top-left / top-right / bottom-right mino for north / east / south / west. Extension: the
/// I5 turns about its middle mino.
// src: tbp-spec text/0000-mvp.md "A piece location"
fn spec_cells(piece: Piece, o: Orientation) -> Vec<(i32, i32)> {
    let r = o as usize;
    let north = match piece {
        Piece::I => {
            return [
                [(-1, 0), (0, 0), (1, 0), (2, 0)],
                [(0, 1), (0, 0), (0, -1), (0, -2)],
                [(-2, 0), (-1, 0), (0, 0), (1, 0)],
                [(0, 2), (0, 1), (0, 0), (0, -1)],
            ][r]
                .to_vec()
        }
        Piece::O => {
            return [
                [(0, 0), (1, 0), (0, 1), (1, 1)],
                [(0, 0), (1, 0), (0, -1), (1, -1)],
                [(0, 0), (-1, 0), (0, -1), (-1, -1)],
                [(0, 0), (-1, 0), (0, 1), (-1, 1)],
            ][r]
                .to_vec()
        }
        Piece::T => vec![(-1, 0), (0, 0), (1, 0), (0, 1)],
        Piece::L => vec![(-1, 0), (0, 0), (1, 0), (1, 1)],
        Piece::J => vec![(-1, 0), (0, 0), (1, 0), (-1, 1)],
        Piece::S => vec![(-1, 0), (0, 0), (0, 1), (1, 1)],
        Piece::Z => vec![(-1, 1), (0, 1), (0, 0), (1, 0)],
        Piece::I5 => vec![(-2, 0), (-1, 0), (0, 0), (1, 0), (2, 0)],
    };
    // Clockwise quarter turns about the centre: (x, y) → (y, −x).
    north
        .into_iter()
        .map(|c| (0..r).fold(c, |(x, y), _| (y, -x)))
        .collect()
}

/// TBP centre minus our `(x, y)` for a rotation state. Both cell tables are the same shape per rotation state, so
/// the offset is the difference of their lowest-then-leftmost cells.
fn centre_offset(kickset: KickSet, piece: Piece, rot: u8) -> (i32, i32) {
    let low = |c: &mut dyn Iterator<Item = (i32, i32)>| c.min_by_key(|&(x, y)| (y, x)).unwrap();
    let ours = cells(kickset, piece, rot);
    let (ox, oy) = low(&mut ours.iter().map(|&(x, y)| (x as i32, y as i32)));
    let spec = spec_cells(piece, ORIENTATIONS[(rot & 3) as usize]);
    let (sx, sy) = low(&mut spec.into_iter());
    (ox - sx, oy - sy)
}

/// Our top-left state → its TBP location.
pub fn to_location(kickset: KickSet, s: PieceState) -> Location {
    let (dx, dy) = centre_offset(kickset, s.piece, s.rot);
    Location {
        piece: s.piece,
        orientation: ORIENTATIONS[(s.rot & 3) as usize],
        x: s.x as i32 + dx,
        y: s.y as i32 + dy,
    }
}

/// A TBP location → our state with the same rotation state and cells; None when it is far outside any board.
pub fn from_location(kickset: KickSet, loc: &Location) -> Option<PieceState> {
    let rot = loc.orientation as u8;
    let (dx, dy) = centre_offset(kickset, loc.piece, rot);
    Some(PieceState {
        piece: loc.piece,
        rot,
        x: i8::try_from(loc.x as i64 - dx as i64).ok()?,
        y: i8::try_from(loc.y as i64 - dy as i64).ok()?,
    })
}

/// What a session starts from: the defaults that `rules` messages refine.
#[derive(Clone, Debug)]
pub struct Config {
    /// Ruleset when `rules` names none.
    pub rules: RuleConfig,
    /// Levels `rules.profile` may name.
    pub profiles: Profiles,
    /// Profile when `rules` names none; base of a profile object.
    pub profile: Profile,
    /// Weight sets by ruleset name.
    pub weights: WeightSets,
    pub seed: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Randomizer {
    Unknown,
    Uniform,
    SevenBag,
    GeneralBag,
}

/// Bag contents still to come after the queue, and the contents of a refilled bag (per `Piece as usize`).
#[derive(Clone, Copy)]
struct Bag {
    left: [u8; 7],
    full: [u8; 7],
}

/// Accepted rules: what the bot plays with.
struct Setup {
    rules: Arc<RuleConfig>,
    randomizer: Randomizer,
    profile: Profile,
    bot: Bot,
    /// The bot's seed (`"seed"`, default `Config::seed`).
    seed: u64,
}

/// The game being calculated, as the frontend described it.
#[derive(Clone)]
struct Position {
    board: Board,
    hold: Option<Piece>,
    can_hold: bool,
    /// Piece to place, then the previews.
    queue: Vec<Piece>,
    /// None for randomizers without a countable state.
    bag: Option<Bag>,
    b2b: i16,
    combo: i16,
    pieces: u32,
    frame: u32,
    multiplier: f64,
    garbage_cap: u32,
    /// The `twenty_g` attribute (None: the ruleset's gravity at `frame`).
    twenty_g: Option<bool>,
    /// The `current` attribute: where the piece to place is (None: where it spawns).
    current: Option<PieceState>,
    sent_total: u32,
    incoming: Vec<Incoming>,
    /// Continuous entry: lines rising into the board and the frame before which none rises (`"entering"`,
    /// `"entry_locked_until"`; 0 unless stated).
    entering: u16,
    entry_locked_until: u32,
    /// Stored defensive target bonus (`"garbage_bonus"`; derived by `play`).
    garbage_bonus: f64,
    /// Hole-column change chances per segment and per line (`"messiness"`; default: the ruleset's).
    messiness: (f64, f64),
    targeted_by: u8,
    opponents: Vec<OpponentView>,
    /// The last `play` cleared lines (clutch may raise the next spawn).
    last_cleared: bool,
    /// Quick Play's lock state (None in other modes): derived by `play`, stated by the `zenith` attribute.
    zenith: Option<ZenithView>,
}

struct Error {
    reason: &'static str,
    detail: String,
}

impl Error {
    fn to_json(&self) -> String {
        json!({"type": "error", "reason": self.reason, "detail": self.detail}).to_string()
    }
}

fn err<T>(reason: &'static str, detail: impl Into<String>) -> Result<T, Error> {
    Err(Error {
        reason,
        detail: detail.into(),
    })
}

fn invalid<T>(detail: impl Into<String>) -> Result<T, Error> {
    err("invalid_message", detail)
}

/// Deserializes a message or attribute; failures are `invalid_message`.
fn parse<T: DeserializeOwned>(v: Value) -> Result<T, Error> {
    serde_json::from_value(v).or_else(|e| invalid(e.to_string()))
}

const MAX_COUNTER: u32 = 1 << 30;
const MAX_CHAIN: i32 = 10_000;
/// Garbage-meter lines kept (front first). More is lethal on any board (at most 64 rows).
const MAX_METER: u16 = 255;

pub struct Session {
    config: Config,
    setup: Option<Setup>,
    position: Option<Position>,
    /// `Observation::well_left` from the bot's own answers since `rules` (a frontend may send every position with its
    /// own `start`), or as the frontend stated it.
    well: WellMemory,
    quit: bool,
}

impl Session {
    pub fn new(config: Config) -> Self {
        Session {
            config,
            setup: None,
            position: None,
            well: WellMemory::default(),
            quit: false,
        }
    }

    /// The `info` message a bot sends as soon as it is launched.
    pub fn info() -> String {
        json!({
            "type": "info",
            "name": "Tetrio Bot",
            "version": env!("CARGO_PKG_VERSION"),
            "author": "Tetrio Bot project",
            "features": ["randomizer", "move_info"],
        })
        .to_string()
    }

    /// The profile in force (the caller builds `out_of_time` from its `think_ms`).
    pub fn profile(&self) -> &Profile {
        self.setup
            .as_ref()
            .map_or(&self.config.profile, |s| &s.profile)
    }

    /// `quit` was received.
    pub fn quit_requested(&self) -> bool {
        self.quit
    }

    /// The position the bot would search from now (None outside a game or without a piece to place).
    pub fn observation(&self) -> Option<Observation> {
        let (setup, pos) = (self.setup.as_ref()?, self.position.as_ref()?);
        let &first = pos.queue.first()?;
        let rules = &setup.rules;
        let floor = pos.zenith.as_ref().map_or(0, |z| z.floor);
        let twenty_g = pos
            .twenty_g
            .unwrap_or_else(|| twenty_g(rules, pos.frame, floor));
        Some(Observation {
            board: pos.board.clone(),
            current: pos.current.unwrap_or_else(|| {
                spawn(
                    rules,
                    &pos.board,
                    first,
                    pos.last_cleared && clutch(rules, pos),
                    twenty_g,
                )
            }),
            hold: pos.hold,
            can_hold: pos.can_hold,
            queue: pos.queue[1..].to_vec(),
            bag: pos.bag.map_or([1; 7], |b| b.left),
            b2b: pos.b2b,
            combo: pos.combo,
            pieces: pos.pieces,
            frame: pos.frame,
            multiplier: pos.multiplier,
            garbage_cap: pos.garbage_cap,
            twenty_g,
            last_cleared: pos.last_cleared,
            sent_total: pos.sent_total,
            incoming: pos.incoming.clone(),
            entering: pos.entering,
            entry_locked_until: pos.entry_locked_until,
            garbage_bonus: pos.garbage_bonus,
            messiness: pos.messiness,
            targeted_by: pos.targeted_by,
            targets: Vec::new(),
            strategy: Strategy::default(),
            opponents: pos.opponents.clone(),
            zenith: pos.zenith.clone(),
            well_left: self.well.left(pos.pieces),
        })
    }

    /// Handles one frontend message and returns the bot's replies (each one JSON object). Never panics on bad
    /// input: malformed or out-of-order messages are answered with `error`.
    pub fn handle(&mut self, msg: &str, out_of_time: &mut dyn FnMut() -> bool) -> Vec<String> {
        match self.dispatch(msg, out_of_time) {
            Ok(replies) => replies.into_iter().map(|v| v.to_string()).collect(),
            Err(e) => vec![e.to_json()],
        }
    }

    /// `handle` for a message as the transport received it: bytes that are not UTF-8 get `invalid_message`.
    pub fn handle_bytes(
        &mut self,
        msg: &[u8],
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Vec<String> {
        match std::str::from_utf8(msg) {
            Ok(text) => self.handle(text, out_of_time),
            Err(e) => vec![Error {
                reason: "invalid_message",
                detail: format!("not UTF-8: {e}"),
            }
            .to_json()],
        }
    }

    fn dispatch(
        &mut self,
        msg: &str,
        out_of_time: &mut dyn FnMut() -> bool,
    ) -> Result<Vec<Value>, Error> {
        let v: Value =
            serde_json::from_str(msg).or_else(|e| invalid(format!("not a JSON value: {e}")))?;
        let Some(kind) = v.get("type").and_then(Value::as_str) else {
            return invalid("a message is an object with a string \"type\"");
        };
        match kind {
            "rules" => self.rules(v),
            "start" => self.start(v),
            "suggest" => self.suggest(out_of_time),
            "play" => self.play(v),
            "new_piece" => self.new_piece(v),
            "stop" => {
                self.game()?;
                self.position = None;
                Ok(vec![])
            }
            "quit" => {
                self.quit = true;
                Ok(vec![])
            }
            // src: tbp-spec text/0000-mvp.md "Messages with an unrecognized type should be ignored."
            _ => Ok(vec![]),
        }
    }

    fn game(&self) -> Result<(&Setup, &Position), Error> {
        match (&self.setup, &self.position) {
            (Some(s), Some(p)) => Ok((s, p)),
            _ => err(
                "unexpected_message",
                "no game in progress (send start first)",
            ),
        }
    }

    fn rules(&mut self, v: Value) -> Result<Vec<Value>, Error> {
        if self.position.is_some() {
            return err(
                "unexpected_message",
                "rules during a game (send stop first)",
            );
        }
        self.setup = None;
        #[derive(Deserialize)]
        struct Msg {
            randomizer: Option<Value>,
            ruleset: Option<Value>,
            tetrio_options: Option<Value>,
            profile: Option<Value>,
            weights: Option<Value>,
            seed: Option<u64>,
        }
        let m: Msg = parse(v)?;
        let unsupported = |detail: String| err("unsupported_rules", detail);
        let mut ignored = None;
        let rules = match (m.ruleset, m.tetrio_options) {
            (Some(_), Some(_)) => {
                return invalid("rules: give \"ruleset\" or \"tetrio_options\", not both")
            }
            (None, Some(options @ Value::Object(_))) => {
                match RuleConfig::from_tetrio_options_ignoring_unknown(&options) {
                    Ok((rules, unknown)) => {
                        ignored = Some(unknown);
                        rules
                    }
                    Err(problems) => return unsupported(problems.join("; ")),
                }
            }
            (None, Some(_)) => return invalid("tetrio_options: expected an object"),
            (ruleset, None) => match ruleset {
                None => self.config.rules.clone(),
                Some(Value::String(name)) => match presets::preset(&name) {
                    Some(r) => r,
                    None => {
                        return unsupported(format!(
                            "unknown preset {name:?} (known: {})",
                            presets::preset_names().join(", ")
                        ))
                    }
                },
                Some(obj @ Value::Object(_)) => match serde_json::from_value::<RuleConfig>(obj) {
                    Ok(r) => r,
                    Err(e) => return unsupported(format!("ruleset: {e}")),
                },
                Some(_) => {
                    return unsupported("ruleset: expected a preset name or an object".into())
                }
            },
        };
        if let Err(problems) = rules.validate() {
            return unsupported(problems.join("; "));
        }
        let profile = match m.profile {
            None => self.config.profile,
            Some(Value::String(name)) => match self.config.profiles.get(&name) {
                Some(p) => *p,
                None => return invalid(format!("unknown profile {name:?}")),
            },
            Some(mut patch) => {
                if let Value::Object(fields) = &mut patch {
                    budget_patch(fields);
                }
                merge(&self.config.profile, patch, "profile")?
            }
        };
        if let Err(e) = profile.validate() {
            let e: Vec<String> = e.iter().map(|m| format!("profile.{m}")).collect();
            return invalid(e.join("; "));
        }
        let mut weights = self.config.weights.for_rules(&rules);
        if let Some(patch) = m.weights {
            weights = merge(&weights, patch, "weights")?;
            if let Err(e) = weights.validate() {
                let e: Vec<String> = e.iter().map(|m| format!("weights.{m}")).collect();
                return invalid(e.join("; "));
            }
        }
        // src: tbp-spec text/0001-randomizer.md (absent or unrecognised values mean "unknown")
        let randomizer = match m.randomizer.as_ref().and_then(Value::as_str) {
            Some("uniform") => Randomizer::Uniform,
            Some("seven_bag") => Randomizer::SevenBag,
            Some("general_bag") => Randomizer::GeneralBag,
            _ => Randomizer::Unknown,
        };
        let rules = Arc::new(rules);
        let seed = m.seed.unwrap_or(self.config.seed);
        self.well = WellMemory::default();
        self.setup = Some(Setup {
            bot: Bot::new(rules.clone(), weights, profile, seed),
            rules,
            randomizer,
            profile,
            seed,
        });
        let mut ready = json!({"type": "ready"});
        if let Some(names) = ignored {
            ready["ignored"] = json!(names);
        }
        Ok(vec![ready])
    }

    fn start(&mut self, v: Value) -> Result<Vec<Value>, Error> {
        let Some(setup) = &self.setup else {
            return err("unexpected_message", "start before rules were accepted");
        };
        #[derive(Deserialize)]
        struct Msg {
            hold: Option<Piece>,
            queue: Vec<Piece>,
            combo: u32,
            back_to_back: bool,
            board: Vec<Vec<Option<String>>>,
            randomizer: Option<Value>,
            #[serde(flatten)]
            ext: Ext,
        }
        let m: Msg = parse(v)?;
        let well_left = m.ext.well_left;
        let rules = &setup.rules;
        let frame = m.ext.frame.unwrap_or(0);
        let mut pos = Position {
            board: parse_board(rules, &m.board)?,
            hold: m.hold,
            can_hold: rules.hold,
            queue: m.queue,
            bag: parse_bag(setup.randomizer, m.randomizer)?,
            b2b: chain(
                m.ext.b2b.unwrap_or(if m.back_to_back { 0 } else { -1 }),
                "b2b",
            )?,
            combo: chain(m.combo as i64 - 1, "combo")?,
            pieces: 0,
            frame,
            multiplier: multiplier_at(rules, frame),
            garbage_cap: cap_at(rules, frame),
            twenty_g: None,
            current: None,
            sent_total: 0,
            incoming: Vec::new(),
            entering: 0,
            entry_locked_until: 0,
            garbage_bonus: 0.0,
            messiness: (
                rules.garbage.messiness_change,
                rules.garbage.messiness_inner,
            ),
            targeted_by: 0,
            opponents: Vec::new(),
            last_cleared: false,
            zenith: (rules.mode == Mode::QuickPlay).then(ZenithView::default),
        };
        m.ext.apply(rules, &mut pos)?;
        self.go_to(pos, well_left);
        Ok(vec![])
    }

    fn suggest(&mut self, out_of_time: &mut dyn FnMut() -> bool) -> Result<Vec<Value>, Error> {
        self.game()?;
        let Some(obs) = self.observation() else {
            return err("invalid_position", "the queue is empty: no piece to place");
        };
        let setup = self.setup.as_mut().expect("checked by game()");
        let rules = &setup.rules;
        let reply = match setup.bot.suggest(&obs, out_of_time) {
            None => json!({"type": "suggestion", "moves": []}),
            Some(mut s) => {
                self.well.note(obs.pieces, &s);
                // TBP infers a hold from the placed piece's type, which cannot express a hold into the empty slot
                // followed by a piece of the same type; the same placement without hold leaves the same board.
                if s.hold && obs.hold.is_none() && obs.queue.first() == Some(&obs.current.piece) {
                    let opts = gen_opts(&setup.profile, &obs);
                    if let Some(inputs) =
                        find_path(&obs.board, rules, obs.current, s.placement, opts)
                    {
                        s.hold = false;
                        s.inputs = inputs;
                        // one press time per key still, the drop at `time` (the path from the current piece is
                        // the held-in piece's: the same type at the same spawn, so the hold's time is dropped)
                        if let Some(at) = &mut s.key_times {
                            let n = s.inputs.len();
                            while at.len() > n {
                                at.remove(0);
                            }
                            while at.len() < n {
                                at.insert(0, at[0].saturating_sub(KEY_FRAMES));
                            }
                        }
                    }
                }
                let mut msg = suggestion(rules.kickset, &s);
                if self.well.left(obs.pieces + 1) {
                    msg["move_info"]["well_left"] = json!(true);
                }
                msg
            }
        };
        Ok(vec![reply])
    }

    fn play(&mut self, v: Value) -> Result<Vec<Value>, Error> {
        let (setup, pos) = self.game()?;
        #[derive(Deserialize)]
        struct Move {
            location: Location,
            spin: Spin,
            hold: Option<bool>,
        }
        #[derive(Deserialize)]
        struct Msg {
            #[serde(rename = "move")]
            mv: Move,
            #[serde(flatten)]
            ext: Ext,
        }
        let m: Msg = parse(v)?;
        let rules = &setup.rules;
        let Some(obs) = self.observation() else {
            return err("invalid_move", "the queue is empty: no piece to place");
        };
        let loc = m.mv.location;
        let cur = obs.current.piece;
        // src: tbp-spec text/0000-mvp.md "Whether a hold was performed is inferred from the type of piece placed."
        let held = m.mv.hold.unwrap_or(loc.piece != cur);
        let placed = if held {
            if !pos.can_hold {
                return err("invalid_move", "hold is not available");
            }
            match pos.hold.or(obs.queue.first().copied()) {
                Some(p) => p,
                None => return err("invalid_move", "nothing to take out of hold"),
            }
        } else {
            cur
        };
        if loc.piece != placed {
            return err(
                "invalid_move",
                format!("the piece to place is {}", placed.to_char()),
            );
        }
        let state = match from_location(rules.kickset, &loc) {
            Some(s) if !collides(&pos.board, rules, s) => s,
            _ => return err("invalid_move", "the piece overlaps the stack or the walls"),
        };
        if try_down(&pos.board, rules, state).is_some() {
            return err("invalid_move", "the piece is not resting on the stack");
        }

        let fpp = frames_per_piece(setup.profile.pps);
        let sim = Sim::new(rules, &obs, fpp, setup.seed);
        let (st, out) = sim.advance(
            &State::root(&obs),
            Placement {
                state,
                spin: m.mv.spin,
            },
            held.then_some(cur),
        );
        let mut next = pos.clone();
        next.board = st.board;
        next.queue
            .drain(..if held && pos.hold.is_none() { 2 } else { 1 });
        if held {
            next.hold = Some(cur);
        }
        next.can_hold = rules.hold;
        next.b2b = st.b2b;
        next.combo = st.combo;
        next.pieces = st.pieces;
        next.sent_total = st.sent;
        next.frame = st.frame;
        next.garbage_bonus = st.garbage_bonus;
        next.entering = 0;
        next.entry_locked_until = 0;
        next.last_cleared = out.lines > 0;
        if let Some(z) = &mut next.zenith {
            let w = &st.wounds;
            z.last_clear = w.last_clear;
            z.wounds = sim
                .wound_lines(w)
                .map(|(holes, left)| (holes, left as i32))
                .collect();
            z.clutch_lost = w.clutch_lost();
            z.blighted = w.blighted();
        }
        consume(&mut next.incoming, out.cancelled);
        if out.tanked > 0 {
            // Entry takes the oldest lines first (stable by ready frame), as `Sim` does.
            next.incoming.sort_by_key(|i| i.ready_frame);
            consume(&mut next.incoming, out.tanked);
        }
        let well_left = m.ext.well_left;
        let frame = m.ext.frame.unwrap_or(next.frame);
        next.multiplier = multiplier_at(rules, frame);
        next.garbage_cap = cap_at(rules, frame);
        next.twenty_g = None;
        next.current = None;
        m.ext.apply(rules, &mut next)?;
        self.go_to(next, well_left);
        Ok(vec![])
    }

    /// The position of an accepted `start` or `play`, and the memory of the last open well if it states one.
    fn go_to(&mut self, pos: Position, well_left: Option<bool>) {
        if let Some(left) = well_left {
            self.well.state(pos.pieces, left);
        }
        self.position = Some(pos);
    }

    fn new_piece(&mut self, v: Value) -> Result<Vec<Value>, Error> {
        self.game()?;
        #[derive(Deserialize)]
        struct Msg {
            piece: Piece,
        }
        let m: Msg = parse(v)?;
        let pos = self.position.as_mut().expect("checked by game()");
        if let Some(bag) = &mut pos.bag {
            let Some(n) = bag.left.get_mut(m.piece as usize) else {
                return err("invalid_piece", "the I5 is not dealt from a bag");
            };
            if *n == 0 {
                return err(
                    "invalid_piece",
                    format!("{} is not left in the bag", m.piece.to_char()),
                );
            }
            *n -= 1;
            if bag.left == [0; 7] {
                bag.left = bag.full;
            }
        }
        pos.queue.push(m.piece);
        Ok(vec![])
    }
}

/// `start` / `play` extension attributes (see the module documentation).
#[derive(Deserialize)]
struct Ext {
    frame: Option<u32>,
    pieces: Option<u32>,
    b2b: Option<i64>,
    sent_total: Option<u32>,
    multiplier: Option<f64>,
    garbage_cap: Option<u32>,
    twenty_g: Option<bool>,
    current: Option<Location>,
    targeted_by: Option<u8>,
    can_hold: Option<bool>,
    last_cleared: Option<bool>,
    incoming: Option<Vec<IncomingMsg>>,
    entering: Option<u16>,
    entry_locked_until: Option<u32>,
    garbage_bonus: Option<f64>,
    messiness: Option<[f64; 2]>,
    opponents: Option<Vec<OpponentMsg>>,
    zenith: Option<ZenithMsg>,
    /// `Observation::well_left` (`WellMemory::state`; not part of the position).
    well_left: Option<bool>,
}

/// The `zenith` attribute: the fields present replace the session's.
#[derive(Deserialize)]
struct ZenithMsg {
    floor: Option<u8>,
    /// Absent: keep; null: none.
    #[serde(default, deserialize_with = "present")]
    last_clear: Option<Option<LastClearMsg>>,
    clutch_lost: Option<bool>,
    blighted: Option<bool>,
}

#[derive(Deserialize)]
struct LastClearMsg {
    lines: u8,
    #[serde(rename = "type")]
    piece: Piece,
    spin: Spin,
}

/// A field that is present (null included).
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct IncomingMsg {
    amount: u16,
    ready_frame: u32,
    #[serde(default)]
    sender: u8,
    /// Absent: `ready_frame`; null: still in flight.
    #[serde(default, deserialize_with = "present")]
    hit_frame: Option<Option<u32>>,
    #[serde(default)]
    delay: u16,
    #[serde(default)]
    phase: Phase,
    #[serde(default)]
    shielded: bool,
    #[serde(default)]
    windup: bool,
}

#[derive(Deserialize)]
struct OpponentMsg {
    board: Vec<Vec<Option<String>>>,
    #[serde(default)]
    hold: Option<Piece>,
    #[serde(default)]
    queue: Vec<Piece>,
    #[serde(default)]
    combo: u32,
    #[serde(default)]
    back_to_back: bool,
    b2b: Option<i64>,
    #[serde(default)]
    pending: u32,
    #[serde(default = "yes")]
    alive: bool,
    #[serde(default)]
    targets_me: bool,
    #[serde(default)]
    pps: f32,
}

fn yes() -> bool {
    true
}

impl Ext {
    /// Writes the attributes that are present into `pos` (after range checks).
    fn apply(self, rules: &RuleConfig, pos: &mut Position) -> Result<(), Error> {
        let counter = |v: Option<u32>, name: &str, old: u32| match v {
            Some(v) if v >= MAX_COUNTER => invalid(format!("{name}: {v} is out of range")),
            Some(v) => Ok(v),
            None => Ok(old),
        };
        pos.frame = counter(self.frame, "frame", pos.frame)?;
        pos.pieces = counter(self.pieces, "pieces", pos.pieces)?;
        pos.sent_total = counter(self.sent_total, "sent_total", pos.sent_total)?;
        if let Some(b) = self.b2b {
            pos.b2b = chain(b, "b2b")?;
        }
        if let Some(m) = self.multiplier {
            if !(m.is_finite() && m >= 0.0) {
                return invalid(format!("multiplier: {m} is out of range"));
            }
            pos.multiplier = m;
        }
        pos.garbage_cap = self.garbage_cap.unwrap_or(pos.garbage_cap);
        pos.twenty_g = self.twenty_g.or(pos.twenty_g);
        if let Some(loc) = self.current {
            let bad = |detail: String| err("invalid_position", format!("current: {detail}"));
            if pos.queue.first() != Some(&loc.piece) {
                return bad(match pos.queue.first() {
                    Some(p) => format!("the piece to place is {}", p.to_char()),
                    None => "the queue is empty".into(),
                });
            }
            match from_location(rules.kickset, &loc) {
                Some(s) if !collides(&pos.board, rules, s) => pos.current = Some(s),
                _ => return bad("the piece overlaps the stack or the walls".into()),
            }
        }
        pos.targeted_by = self.targeted_by.unwrap_or(pos.targeted_by);
        if let Some(h) = self.can_hold {
            pos.can_hold = h && rules.hold;
        }
        pos.last_cleared = self.last_cleared.unwrap_or(pos.last_cleared);
        if let Some(items) = self.incoming {
            let mut room = MAX_METER;
            pos.incoming = items
                .into_iter()
                .filter_map(|i| {
                    let amount = i.amount.min(room);
                    room -= amount;
                    (amount > 0).then_some(Incoming {
                        hit_frame: i.hit_frame.unwrap_or(Some(i.ready_frame)),
                        delay: i.delay,
                        phase: i.phase,
                        shielded: i.shielded,
                        windup: i.windup,
                        ..Incoming::ready_at(amount, i.ready_frame, i.sender)
                    })
                })
                .collect();
        }
        pos.entering = self.entering.unwrap_or(pos.entering);
        pos.entry_locked_until = counter(
            self.entry_locked_until,
            "entry_locked_until",
            pos.entry_locked_until,
        )?;
        if let Some(b) = self.garbage_bonus {
            if !(b.is_finite() && b >= 0.0) {
                return invalid(format!("garbage_bonus: {b} is out of range"));
            }
            pos.garbage_bonus = b;
        }
        if let Some([change, inner]) = self.messiness {
            // Chances, compared with a uniform draw in [0, 1): 1 or more is a certainty. Quick Play's tank
            // messiness exceeds 1 on high floors of Messy reversed and All-Spin reversed (the client's formula,
            // tb_engine::zenith::garbage_params), so any finite value from 0 is accepted.
            if !(change.is_finite() && change >= 0.0 && inner.is_finite() && inner >= 0.0) {
                return invalid(format!(
                    "messiness: [{change}, {inner}] is out of range (finite, at least 0)"
                ));
            }
            pos.messiness = (change, inner);
        }
        if let Some(opps) = self.opponents {
            pos.opponents = opps
                .into_iter()
                .enumerate()
                .map(|(seat, o)| {
                    Ok(OpponentView {
                        seat,
                        altitude: 0.0,
                        board: parse_board(rules, &o.board)?,
                        hold: o.hold,
                        queue: o.queue,
                        b2b: chain(o.b2b.unwrap_or(if o.back_to_back { 0 } else { -1 }), "b2b")?,
                        combo: chain(o.combo as i64 - 1, "combo")?,
                        pending: o.pending,
                        alive: o.alive,
                        targets_me: o.targets_me,
                        pps: o.pps,
                    })
                })
                .collect::<Result<_, Error>>()?;
        }
        if let Some(m) = self.zenith {
            let Some(z) = &mut pos.zenith else {
                return invalid("zenith: the ruleset is not Quick Play");
            };
            if let Some(f) = m.floor {
                if f > 10 {
                    return invalid(format!("zenith.floor: {f} is out of range (0..=10)"));
                }
                z.floor = f;
            }
            if let Some(c) = m.last_clear {
                z.last_clear = match c {
                    Some(c) if c.lines > 4 || (c.lines == 0 && c.spin == Spin::None) => {
                        return invalid(format!(
                            "zenith.last_clear: {} lines without a spin cannot be scored (1..=4, or 0..=4 \
                             with a spin)",
                            c.lines
                        ))
                    }
                    Some(c) => Some((c.lines, c.piece, c.spin)),
                    None => None,
                };
            }
            z.clutch_lost = m.clutch_lost.unwrap_or(z.clutch_lost);
            z.blighted = m.blighted.unwrap_or(z.blighted);
        }
        Ok(())
    }
}

/// The clutch is on in `pos`: the rules' clutch, unless an All-Spin reversed dupe turned it off (`Sim::clutch`).
fn clutch(rules: &RuleConfig, pos: &Position) -> bool {
    rules.clutch && !pos.zenith.as_ref().is_some_and(|z| z.clutch_lost)
}

/// A B2B or combo counter in our convention (−1 = none).
fn chain(v: i64, name: &str) -> Result<i16, Error> {
    if (-1..=MAX_CHAIN as i64).contains(&v) {
        Ok(v as i16)
    } else {
        invalid(format!("{name}: {v} is out of range"))
    }
}

/// The gravity is 20G at a lock stamped `frame` on Quick Play floor `floor` (0 = outside a run): the effective
/// gravity at the lock (as `Game::effective_gravity`) reaches the board height. The gravity is the ruleset's ramp, in a
/// Quick Play run plus the Gravity mod's bumps of every floor up to `floor`, or 20 with Gravity reversed. A run sets
/// the gravity grace (glock) to 240 frames as it enters floor 1 on its first frame, and every frame with a piece in
/// play runs it down by one (Quick Play has no ARE): at a lock on frame `f` it is `241 − f` (none from frame 241 on),
/// and the effective gravity is 0 while the grace exceeds 180 frames, then `(1 − glock / 180)²` of the gravity.
// src: TETR.IO client Is20G (`GetEffectiveGravity() >= boardheight && gravitymay20g`), GetEffectiveGravity,
// ZenithManager.Update (`zenith_gravity ? S.g += GravityBumps[a] : "gravity_reversed" === zenith_mods[0] && (S.g = 20)`
// at a floor change, glock 240 at floor 1), Fall (`glock -= e`) (as zenith::ZenithState::frame, Match::advance_to)
fn twenty_g(rules: &RuleConfig, frame: u32, floor: u8) -> bool {
    let at = lock_frame(rules, frame);
    let mut gravity = rules.gravity.at(at);
    let mut glock = 0.0;
    if rules.mode == Mode::QuickPlay && floor >= 1 {
        if rules.has_mod(ZenithMod::Gravity) {
            gravity += GRAVITY_BUMPS[1..=floor as usize].iter().sum::<f64>();
        } else if rules.reversed() && rules.mods[0] == ZenithMod::GravityReversed {
            gravity = 20.0;
        }
        glock = GRAVITY_GRACE_END.saturating_sub(at).min(240) as f64;
    }
    let effective = if glock > 180.0 {
        0.0
    } else {
        (1.0 - glock / 180.0).powi(2) * gravity
    };
    rules.gravity_may_20g && effective >= rules.board_height as f64
}

/// Quick Play: the first frame without gravity grace (`twenty_g`).
const GRAVITY_GRACE_END: u32 = 241;

/// Garbage multiplier of a lock at `frame` (read at `lock_frame`, as `Observation::multiplier`).
fn multiplier_at(rules: &RuleConfig, frame: u32) -> f64 {
    rules.garbage.multiplier.at(lock_frame(rules, frame))
}

/// Lines that may enter per lock at `frame`: floor(min(cap, cap_max)) read at `lock_frame`.
// src: triangle.js v4.2.8 engine/garbage/index.ts tank (as Game::garbage_cap)
fn cap_at(rules: &RuleConfig, frame: u32) -> u32 {
    let g = &rules.garbage;
    g.cap
        .at(lock_frame(rules, frame))
        .min(g.cap_max)
        .floor()
        .max(0.0) as u32
}

/// `base` with the fields of the JSON object `patch` replaced (unknown names are an error).
fn merge<T: Serialize + DeserializeOwned>(base: &T, patch: Value, what: &str) -> Result<T, Error> {
    let Value::Object(fields) = patch else {
        return invalid(format!("{what}: expected an object"));
    };
    let mut v = serde_json::to_value(base).expect("plain struct");
    let target = v.as_object_mut().expect("plain struct");
    target.extend(fields);
    serde_json::from_value(v).or_else(|e| invalid(format!("{what}: {e}")))
}

/// Removes `n` lines from the front of the meter.
fn consume(items: &mut Vec<Incoming>, mut n: u16) {
    while n > 0 && !items.is_empty() {
        let take = n.min(items[0].amount);
        items[0].amount -= take;
        n -= take;
        if items[0].amount == 0 {
            items.remove(0);
        }
    }
}

/// The spawned state of `piece`, as `Game`'s spawn: when it collides and `clutch` applies (a clearing lock with the
/// clutch on), raised row by row to the first state that fits (left colliding if none does: no placement, the bot
/// forfeits); dropped to the floor under 20G (the observation's `twenty_g`). Collision is the falling piece's
/// (`movement::collides`): the topmost matrix row counts as occupied, so a raised piece never enters it.
// src: TETR.IO client Next, ConsiderBlockout, IsOccupied, Is20G (as Game::next_piece / consider_blockout)
fn spawn(
    rules: &RuleConfig,
    board: &Board,
    piece: Piece,
    clutch: bool,
    twenty_g: bool,
) -> PieceState {
    let s0 = spawn_state(rules, piece);
    let mut s = s0;
    let mut fits = !collides(board, rules, s);
    while !fits && clutch && (s.y as usize) < board.total_rows() {
        s.y += 1;
        fits = !collides(board, rules, s);
    }
    if !fits {
        return s0;
    }
    if twenty_g {
        s = drop_to_floor(board, rules, s);
    }
    s
}

/// A TBP board (rows bottom first) as a `Board` of the ruleset's size.
fn parse_board(rules: &RuleConfig, rows: &[Vec<Option<String>>]) -> Result<Board, Error> {
    let bad = |detail: String| err("invalid_position", detail);
    let mut b = Board::new(rules.board_width, rules.board_height);
    let (width, total) = (b.width(), b.total_rows());
    let mut filled = Vec::new();
    let mut garbage = 0u8;
    for (y, row) in rows.iter().enumerate() {
        if row.len() != width {
            return bad(format!(
                "board row {y} has {} cells (expected {width})",
                row.len()
            ));
        }
        let xs: Vec<usize> = (0..width).filter(|&x| row[x].is_some()).collect();
        if xs.is_empty() {
            continue;
        }
        if y + 1 >= total {
            return bad(format!(
                "board row {y} is filled (only rows 0..{} may be)",
                total - 1
            ));
        }
        if xs.len() == width {
            return bad(format!("board row {y} is full"));
        }
        if garbage as usize == y && row.iter().any(|c| c.as_deref() == Some("G")) {
            garbage += 1;
        }
        filled.extend(xs.into_iter().map(|x| (x as i8, y as i8)));
    }
    // Empty garbage rows first, then the cells four at a time. `place` keeps the Zobrist hash by XOR, so padding a
    // short group by repeating a cell leaves the hash wrong; pushing in a full row recomputes it and clearing that
    // row restores both the rows and the garbage-row count (it is why the top row must be empty).
    b.insert_garbage(0, rules.board_width, garbage);
    for group in filled.chunks(4) {
        let at = |i: usize| group[i.min(group.len() - 1)];
        b.place(&[at(0), at(1), at(2), at(3)], 0, 0);
    }
    b.insert_garbage(0, 0, 1);
    b.clear_lines();
    Ok(b)
}

/// The randomizer state of a `start` message (spec `0001`).
fn parse_bag(kind: Randomizer, v: Option<Value>) -> Result<Option<Bag>, Error> {
    let expected = match kind {
        // src: tbp-spec text/0001-randomizer.md (an unrecognised randomizer is "unknown": its state is not read)
        Randomizer::Unknown => return Ok(None),
        Randomizer::Uniform => "uniform",
        Randomizer::SevenBag => "seven_bag",
        Randomizer::GeneralBag => "general_bag",
    };
    let Some(v) = v else {
        return Ok(None);
    };
    let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
    if ty != expected {
        return invalid(format!(
            "randomizer: type {ty:?} differs from the rules' {expected:?}"
        ));
    }
    let counts = |v: Value, what: &str| -> Result<[u8; 7], Error> {
        let map: std::collections::BTreeMap<Piece, u8> = parse(v)?;
        let mut c = [0u8; 7];
        for (p, n) in map {
            *bag_slot(&mut c, p)? = n;
        }
        if c == [0; 7] {
            return invalid(format!("randomizer: {what} is empty"));
        }
        Ok(c)
    };
    match kind {
        Randomizer::SevenBag => {
            #[derive(Deserialize)]
            struct S {
                bag_state: Vec<Piece>,
            }
            let s: S = parse(v)?;
            let mut left = [0u8; 7];
            for p in s.bag_state {
                *bag_slot(&mut left, p)? += 1;
            }
            if left == [0; 7] || left.iter().any(|&n| n > 1) {
                return invalid("randomizer: bag_state must list distinct pieces, at least one");
            }
            Ok(Some(Bag { left, full: [1; 7] }))
        }
        Randomizer::GeneralBag => {
            #[derive(Deserialize)]
            struct G {
                current_bag: Value,
                filled_bag: Value,
            }
            let g: G = parse(v)?;
            Ok(Some(Bag {
                left: counts(g.current_bag, "current_bag")?,
                full: counts(g.filled_bag, "filled_bag")?,
            }))
        }
        Randomizer::Uniform | Randomizer::Unknown => Ok(None),
    }
}

/// The count of tetromino `p` in a bag state; the I5 is never part of one.
fn bag_slot(counts: &mut [u8; 7], p: Piece) -> Result<&mut u8, Error> {
    match counts.get_mut(p as usize) {
        Some(n) => Ok(n),
        None => invalid("randomizer: a bag holds the seven tetrominoes only (not the I5)"),
    }
}

/// The TBP name of a key press. Stable: frontends match on these names; their meaning under 20G (same subframe,
/// `"sonic_drop"` held until landed) is the path contract's (module docs).
fn input_name(i: Input) -> &'static str {
    match i {
        Input::Left => "left",
        Input::Right => "right",
        Input::DasLeft => "das_left",
        Input::DasRight => "das_right",
        Input::Cw => "cw",
        Input::Ccw => "ccw",
        Input::Flip => "flip",
        Input::SoftDrop => "soft_drop",
        Input::SonicDrop => "sonic_drop",
        Input::HardDrop => "hard_drop",
    }
}

fn move_json(kickset: KickSet, p: &Placement) -> Value {
    json!({"location": to_location(kickset, p.state), "spin": p.spin})
}

/// The `suggestion` message. `move_info.inputs` are `Suggestion::inputs` by their stable names (`input_name`), after
/// `"hold"` when the move holds; how a frontend sends them, under 20G in particular, is in the module docs
/// (`suggestion`); `wasted` is `Suggestion::wasted`.
fn suggestion(kickset: KickSet, s: &Suggestion) -> Value {
    let mut mv = move_json(kickset, &s.placement);
    mv["hold"] = json!(s.hold);
    let inputs: Vec<&str> = s
        .hold
        .then_some("hold")
        .into_iter()
        .chain(s.inputs.iter().map(|&i| input_name(i)))
        .collect();
    let i = &s.info;
    let mut msg = json!({
        "type": "suggestion",
        "moves": [mv],
        "wasted": s.wasted,
        "move_info": {
            "nodes": i.nodes,
            "depth": i.depth,
            "score": i.score,
            "kill": i.kill,
            "danger": i.danger,
            "spike": i.spike,
            "target": s.target,
            "pv": i.pv.iter().map(|p| move_json(kickset, p)).collect::<Vec<_>>(),
            "inputs": inputs,
        },
    });
    if let Some(t) = s.time {
        msg["time"] = json!(time_ms(t));
    }
    if let Some(at) = &s.key_times {
        msg["key_times"] = json!(at.iter().map(|&f| time_ms(f)).collect::<Vec<_>>());
    }
    if let Some(m) = i.missed {
        msg["move_info"]["missed"] = missed_json(m);
    }
    msg
}

/// `move_info.missed`: what the bot let go on purpose (`SearchInfo::missed`), spin and piece spelled as in moves.
fn missed_json(m: Missed) -> Value {
    match m {
        Missed::Chance {
            piece,
            lines,
            spin,
            all_clear,
        } => {
            json!({"what": "chance", "piece": piece, "lines": lines, "spin": spin, "all_clear": all_clear})
        }
        Missed::Finish => json!({"what": "finish"}),
        // two decimals: the relative loss is a rough measure
        Missed::Placement { loss } => {
            json!({"what": "placement", "loss": (loss as f64 * 100.0).round() / 100.0})
        }
        Missed::Skim => json!({"what": "skim"}),
    }
}

/// A piece's time in frames as TBP's `"time"`: whole milliseconds (frames × 1000 / 60, rounded; a frontend recovers
/// the frames as round(ms × 0.06), exactly).
pub fn time_ms(frames: u32) -> u64 {
    (frames as u64 * 1000 + 30) / 60
}
