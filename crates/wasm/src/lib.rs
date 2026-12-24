//! tb-wasm: the engine behind one JSON call, for the browser arena (NOTES.md §5). Built as `arena/tb.wasm`
//! (`arena/build.sh`); the same `Api` is an rlib for native tests and examples.
//!
//! # ABI (wasm32 only; no wasm-bindgen)
//! - `alloc(len) -> ptr`, `dealloc(ptr, len)`: byte buffers in the module's memory (`memory` export).
//! - `call(ptr, len) -> out`: UTF-8 JSON request in (the caller keeps and frees its buffer); returns a buffer
//!   `[u32 LE length][UTF-8 JSON]` that the caller frees with `dealloc(out, 4 + length)`.
//! - `last_panic() -> ptr`: address of a static `[u32 LE length][UTF-8 message]` buffer the panic hook fills.
//! - Import `env.now() -> f64` (milliseconds, `performance.now()`): the think time of time-bound TBP sessions.
//!
//! # Panics
//! The wasm build uses `panic = "abort"`: the stable `wasm32-unknown-unknown` std is prebuilt that way, and
//! unwinding would need a nightly `-Zbuild-std` with wasm exception handling. A panic therefore traps; the trapped
//! instance may hold half-updated state (an open `RefCell` borrow, the shadow stack pointer) and is not used again.
//! The panic hook first copies the message into the static `last_panic` buffer; `arena/js/wasm.js` catches the
//! trap, reads the message straight from memory (no call into the trapped instance), switches to a fresh instance
//! of the same module, replays the last successful `bot_config` on it and returns
//! `{"ok":false,"error":"panic: <message>"}`; the match and the `tbp` sessions are lost, the bot configuration
//! (`profile.json`, `weights.json`) is kept, the page goes on. Natively (`Api::call`) the same panic is caught with
//! `catch_unwind` and the world and the sessions are dropped the same way (the configuration stays), with the same
//! error, so both builds behave alike.
//!
//! # Requests (`{"op": …}`) and responses (`{"ok": true, …}` or `{"ok": false, "error": "…"}`)
//! Engine types cross the boundary as their own serde representation (`RuleConfig`, `Controls`, `Handling`,
//! `KeyEvent`, `Strategy`, `MatchEvent`, `Piece`, `Spin`). Unknown fields are refused; errors in engine values name
//! the offending path (`"rules.garbage.speed: invalid type: string \"x\", expected u16"`).
//! - `info` → `{versions: {api, wasm}, presets, features: ["import_tetrio"], max_players, enums: {kicksets,
//!   bag_types, spin_rules, combo_tables, blocking_modes, passthrough_modes, rounding_modes, entry_modes,
//!   target_bonus_modes, strategies, modes, objective_kinds, zen_gravity_modes, initial_modes, keys, seat_kinds,
//!   pieces, zenith_mods, reversed_mods}, pieces: [{piece, color, spawn: {<kickset>: [x0,y0,…]}}]}`; every list is
//!   read from the engine type's own `Deserialize` impl (`tb_bot::de::variants`), except `zenith_mods`
//!   (`ZenithMod::IMPLEMENTED`: all 16 mods but Duo and Duo reversed) and `reversed_mods` (those of them that
//!   `ZenithMod::is_reversed`, played alone). `pieces` (in `enums.pieces` order, the I5 included) gives each piece's
//!   cells in its spawn state for every kickset (`piece::cells` of `piece::spawn_state`: offsets from the state's
//!   corner, x right, y up) and the board colour it locks with (`color`: the I5 locks as an I). `levels`,
//!   `default_level`, `profiles`: the built-in bot levels.
//! - `preset {name}` → `{rules}`.
//! - `validate_rules {rules}` → `{errors, rules}`: the first JSON shape error with its path, else
//!   `RuleConfig::validate` (Quick Play mods included: duplicates, reversed mods, Duo, mods outside Quick Play);
//!   `rules` = the rules as the engine reads them (missing fields filled in with their defaults), null after a shape
//!   error. Configuration objects (rules, controls, handling, profiles, weights) must be JSON objects: the array
//!   form serde also accepts for a struct is refused (`tb_bot::de::parse_config`).
//! - `with_mods {rules, mods}` → `{rules}`: `zenith::with_mods` (the mods and the options the server changes for
//!   them, e.g. No Hold turns hold off); not validated.
//! - `import_tetrio {options}` → `{rules, errors}`: `RuleConfig::from_tetrio_options`; `rules` is null when it
//!   refuses (every unknown option, unsupported feature and bad value is listed in `errors`).
//! - `default_controls` → `{controls}`; `validate_controls {controls}` → `{errors, controls}` (shape, then
//!   `Controls::validate` and key names that are not `KeyboardEvent.code` values (`codes`); paths relative to the
//!   controls object, e.g. `"handling.das: 25 is out of range …"`); `controls` as the engine reads them (null
//!   after a shape error).
//! - `match_new {rules, seed, seats: [{kind: "human", handling?, name?} | {kind: "bot", profile?, weights?, pps?,
//!   name?}], events?}` → `{snapshot}`; replaces the current match. `events: true` makes `match_tick` return the
//!   `MatchEvent`s. A bot's `profile` is a level name (`info.levels`, or one `bot_config` added) or a whole `Profile`
//!   object (default `DEFAULT_LEVEL`); `weights` a weight-set key (`bot_config`) or a `Weights` object (default:
//!   `WeightSets::for_rules`: the set named like the rules, else `"default"`, else the built-in weights; the
//!   built-in hand-set seed under a mod of `tb_bot::weights::SEED_MODS`); `pps` replaces the profile's.
//! - `match_tick {inputs?: [{seat, events: [KeyEvent]}], strategy?: [{seat, strategy}], moves?: [{seat, hold,
//!   placement: {location: {type, orientation, x, y}, spin}, strategy?, info?: {kill, spike, target, missed?}}]}` →
//!   `{frame, events, rejected: [{seat, reason}], needs_move: [seat], snapshot}`: exactly one frame (`world` module
//!   docs give the order). `inputs` are for human seats, `moves` for bot seats: a TBP move as a worker's
//!   suggestion names it (`bots` module docs: the stale-placement retry, the strategy derived from `info`).
//!   `needs_move` = bot seats in play with a piece out. Nothing changes on an error; a finished match refuses
//!   further ticks.
//! - `match_run {max_frames, nodes?}` → `{frame, finished, ranks: [rank | null], snapshot}`: up to `max_frames`
//!   frames with every bot seat played by its in-instance `tb_bot::Driver` at `nodes` child evaluations per search
//!   (deterministic; default each profile's budget, which time-bound profiles lack), human seats idle.
//! - `observe {seat, frame?}` → `{start}`: the bot seat's `Observation::from_match` as the TBP `start` message
//!   (with `tb_bot::tbp`'s extensions, `last_cleared`, `twenty_g` and `current` included) for its worker's session,
//!   whose suggestion is then `Bot::suggest` on that observation (`tests/bots.rs`); `frame` = the
//!   match frame the move will be played at (`match_tick`; below 2^30, default now).
//! - `show_keys {seat, inputs, at}` → `{cells: [[x0,y0,…]]}`: the bot seat's next move shown key by key on the
//!   snapshot's `piece` (and `hold`, `queue`): `inputs` are the suggestion's `move_info.inputs`, `at` the match frame
//!   each is pressed in, `cells` the piece after each. Display only; it ends with the seat's next lock, a new
//!   `show_keys` or `match_run` (`bots::BotSeat::show_keys`).
//! - `tbp_rules {seat}` → `{msg}`: the TBP `rules` message for a bot seat's worker session (ruleset, randomizer,
//!   the seat's resolved profile and weights).
//! - `tbp {id?, msg}` → `{out: [message]}`: one `tb_bot::tbp::Session` per id in this instance (a bot worker's);
//!   `msg` is a message object or its JSON text; `quit` ends the session. Time-bound profiles think `think_ms` by
//!   `env.now()`.
//! - `bot_config {profiles?, weights?}` → `{levels, profiles, weight_sets}`: the profile table (the built-in levels
//!   plus or replaced by `profiles`, i.e. `profile.json`) and the weight sets (`weights.json`) for later
//!   `match_new` seats and `tbp` sessions.
//! - `snapshot` → `{snapshot}` (`world::Snapshot`: the only thing the renderer reads). A debugging and test op: the
//!   arena reads the snapshots that `match_new` / `match_tick` return.
//! - `debug_panic` panics on purpose: a test hook for the panic path above (`e2e/wasm-api.test.mjs`), not used by
//!   the arena.
//!
//! # Snapshot
//! `{frame, width, height, finished, winner, seats: [seat]}`, every seat with every key: `kind, name, alive, rank,
//! ko_by, outcome (null|"cleared"|"topped_out"), paused (lost life, revive pending), stock, board (rows bottom-up,
//! index = y; visible rows + buffer rows up to the highest cell; one char per cell: piece letter, G garbage, U
//! unclearable (Quick Play fatigue rows and closed wound rows), W the cells of a closed wound row that open when
//! its countdown ends, . empty; a starting map's cells are there from frame 0), piece (human seats: {piece, cells,
//! ghost: [x0,y0,x1,y1,…] (one pair per cell: 4, or 5 for the I5), lock 0..1, resets_left, spin} or null),
//! hold, hold_locked, queue ([piece], cut at rules.next_count), garbage: [{amount, status:
//! travelling|caution|danger|ready, shielded, sender}], entering (lines tanked but not on the board yet), lethal
//! (ready garbage up to the cap + entering lines ≥ rows left below the top), b2b, combo (client counters, 0 =
//! none), blighted (Double Hole reversed: the next clear sends 1.75×, `attack::ComboState::blighted`), surge
//! (floor(Game::surge_power × garbage multiplier): what breaking B2B now releases), stats: {pieces,
//! lines, sent, attack, received, tanked, garbage_cleared, score (+ the soft-dropped rows of a human seat's falling
//! piece, which the client scores as they fall and the engine at the lock), apm, pps, vs}, objective: {kind:
//! lines|timed, target, left} or null, level: {level, lines, needed}, zen: {level, progress} or null, zenith (Quick
//! Play: {altitude, floor, floor_start, next_floor, rank, progress, bonus, targeting_factor, danger, grace,
//! receive_multiplier, windup: [{frame, lines}], wounds: [clears left]}) or null, strategy, targets, targeted_by,
//! clear: {text, piece, lines, scored_lines, spin, all_clear, b2b, combo, surge, sent, frame} or null, kill (bot
//! seats: the last move's kill check {kill, spike, frame}) or null, missed (bot seats: what `match_tick`'s moves let go
//! on purpose: {what: the last `info.missed`, frame: that move's, count}; moves in a row that let a finishing blow go
//! are one, at the first's frame) or null`. A bot seat's `piece` is its current piece where it spawned, or where
//! `show_keys` has moved it (lock 0), with the ghost below it.

mod bots;
mod codes;
pub mod world;

use std::panic::{self, AssertUnwindSafe};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use tb_engine::config::{
    BagType, ComboTable, GarbageBlocking, GarbageEntry, KickSet, Mode, Objective, Passthrough,
    Rounding, SpinRule, TargetBonus, ZenGravity, ZenithMod,
};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::{preset, preset_names};
use tb_engine::realtime::{Controls, InitialMode, Key};

use tb_bot::profile::LEVELS;
use tb_bot::tbp::{Config, Session};
use tb_bot::{Profile, Profiles, WeightSets, Weights};
use tb_engine::versus::{Strategy, MAX_PLAYERS};
use tb_engine::{Piece, RuleConfig};

use bots::{BotSpec, KeyName, Move};
use tb_bot::de::{objects_only, parse, parse_config, variants};
use world::{Input, Player, SeatKind, SeatSetup, SeatSpec, StrategyChange, World};

/// Version of this JSON API.
pub(crate) const API_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    // Variants without fields are empty structs so that unknown fields are refused for them too.
    Info {},
    Preset {
        name: String,
    },
    ValidateRules {
        rules: Value,
    },
    WithMods {
        rules: Value,
        mods: Value,
    },
    ImportTetrio {
        options: Value,
    },
    DefaultControls {},
    ValidateControls {
        controls: Value,
    },
    MatchNew {
        rules: Value,
        seed: u32,
        seats: Vec<Value>,
        #[serde(default)]
        events: bool,
    },
    MatchTick {
        #[serde(default)]
        inputs: Vec<Value>,
        #[serde(default)]
        strategy: Vec<Value>,
        #[serde(default)]
        moves: Vec<Value>,
    },
    MatchRun {
        max_frames: u32,
        #[serde(default)]
        nodes: Option<u32>,
    },
    Observe {
        seat: usize,
        #[serde(default)]
        frame: Option<u32>,
    },
    ShowKeys {
        seat: usize,
        inputs: Vec<KeyName>,
        at: Vec<u32>,
    },
    TbpRules {
        seat: usize,
    },
    Tbp {
        #[serde(default)]
        id: u32,
        msg: Value,
    },
    BotConfig {
        #[serde(default)]
        profiles: Option<Value>,
        #[serde(default)]
        weights: Option<Value>,
    },
    Snapshot {},
    DebugPanic {},
}

/// The level a bot seat or TBP session plays when none is named.
pub const DEFAULT_LEVEL: &str = "medium";

/// One instance = one world: at most one match, the bot configuration and the TBP sessions of a bot worker.
pub struct Api {
    world: Option<World>,
    /// Built-in levels plus `bot_config.profiles`.
    profiles: Profiles,
    /// `bot_config.weights` (default: none, i.e. `Weights::default()` for every ruleset).
    weights: WeightSets,
    /// `tbp` sessions by id.
    sessions: BTreeMap<u32, Session>,
}

impl Default for Api {
    fn default() -> Self {
        Api::new()
    }
}

impl Api {
    pub fn new() -> Self {
        install_panic_hook();
        Api {
            world: None,
            profiles: Profiles::builtin(),
            weights: WeightSets::default(),
            sessions: BTreeMap::new(),
        }
    }

    pub fn world(&self) -> Option<&World> {
        self.world.as_ref()
    }

    /// One request (UTF-8 JSON) → one response (JSON). Never panics: a panic drops the world and the `tbp`
    /// sessions (see the module documentation) and is returned as an error.
    pub fn call(&mut self, request: &[u8]) -> String {
        match panic::catch_unwind(AssertUnwindSafe(|| self.handle(request))) {
            Ok(Ok(body)) => body,
            Ok(Err(e)) => error(&e),
            Err(payload) => {
                self.world = None;
                self.sessions.clear();
                let msg = LAST_PANIC
                    .with(|m| m.borrow_mut().take())
                    .unwrap_or_else(|| payload_text(payload.as_ref()));
                error(&format!("panic: {msg}"))
            }
        }
    }

    fn handle(&mut self, request: &[u8]) -> Result<String, String> {
        let v: Value = serde_json::from_slice(request).map_err(|e| format!("invalid JSON: {e}"))?;
        let req: Request =
            serde_json::from_value(v).map_err(|e| format!("invalid request: {e}"))?;
        match req {
            Request::Info {} => ok(&info()),
            Request::Preset { name } => match preset(&name) {
                Some(rules) => ok(&Rules { rules: &rules }),
                None => Err(format!(
                    "unknown preset {name:?} (allowed: {})",
                    preset_names().join(", ")
                )),
            },
            Request::ValidateRules { rules } => {
                let (errors, rules) = match parse_config::<RuleConfig>(&rules, "") {
                    Ok(r) => (r.validate().err().unwrap_or_default(), Some(r)),
                    Err(e) => (vec![e], None),
                };
                ok(&CheckedRules { errors, rules })
            }
            Request::WithMods { rules, mods } => {
                let rules: RuleConfig = parse_config(&rules, "rules")?;
                let mods: Vec<ZenithMod> = parse(&mods, "mods")?;
                ok(&Rules {
                    rules: &tb_engine::zenith::with_mods(rules, &mods),
                })
            }
            Request::ImportTetrio { options } => {
                let (rules, errors) = match RuleConfig::from_tetrio_options(&options) {
                    Ok(r) => (Some(r), Vec::new()),
                    Err(e) => (None, e),
                };
                ok(&Imported { rules, errors })
            }
            Request::DefaultControls {} => ok(&ControlsOut {
                controls: &Controls::default(),
            }),
            Request::ValidateControls { controls } => {
                let (errors, controls) = match parse_config::<Controls>(&controls, "") {
                    Ok(c) => {
                        let mut errors = c.validate().err().unwrap_or_default();
                        errors.extend(codes::unknown(&c));
                        (errors, Some(c))
                    }
                    Err(e) => (vec![e], None),
                };
                ok(&CheckedControls { errors, controls })
            }
            Request::MatchNew {
                rules,
                seed,
                seats,
                events,
            } => {
                let rules: RuleConfig = parse_config(&rules, "rules")?;
                if let Err(es) = rules.validate() {
                    let es: Vec<String> = es.iter().map(|e| format!("rules.{e}")).collect();
                    return Err(es.join("; "));
                }
                if !(1..=MAX_PLAYERS).contains(&seats.len()) {
                    return Err(format!(
                        "seats: {} seats (allowed: 1..={MAX_PLAYERS})",
                        seats.len()
                    ));
                }
                let seats = seats
                    .iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let path = format!("seats[{i}]");
                        let spec = parse::<SeatSpec>(s, &path)?;
                        if let Some(h) = &spec.handling {
                            let back = serde_json::to_value(h).map_err(|e| e.to_string())?;
                            objects_only(&s["handling"], &back, &format!("{path}.handling"))?;
                        }
                        self.seat_setup(spec, &rules, &path)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let world = World::new(rules, seed, seats, events);
                let out = ok(&SnapshotOut {
                    snapshot: world.snapshot(),
                });
                self.world = Some(world);
                out
            }
            Request::MatchTick {
                inputs,
                strategy,
                moves,
            } => {
                let inputs = parse_list::<Input>(&inputs, "inputs")?;
                let strategy = parse_list::<StrategyChange>(&strategy, "strategy")?;
                let moves = parse_list::<Move>(&moves, "moves")?;
                let world = self.world.as_mut().ok_or(NO_MATCH)?;
                let t = world.tick(&inputs, &strategy, &moves)?;
                ok(&Ticked {
                    frame: world.game_match().frame(),
                    events: &t.events,
                    rejected: &t.rejected,
                    needs_move: world.needs_move(),
                    snapshot: world.snapshot(),
                })
            }
            Request::MatchRun { max_frames, nodes } => {
                let world = self.world.as_mut().ok_or(NO_MATCH)?;
                world.run(max_frames, nodes)?;
                let m = world.game_match();
                ok(&Ran {
                    frame: m.frame(),
                    finished: m.finished(),
                    ranks: (0..m.players()).map(|p| m.rank(p)).collect(),
                    snapshot: world.snapshot(),
                })
            }
            Request::Observe { seat, frame } => {
                let world = self.world.as_mut().ok_or(NO_MATCH)?;
                ok(&Observed {
                    start: world.observe(seat, frame)?,
                })
            }
            Request::ShowKeys { seat, inputs, at } => {
                let world = self.world.as_mut().ok_or(NO_MATCH)?;
                ok(&ShownKeys {
                    cells: world.show_keys(seat, &inputs, &at)?,
                })
            }
            Request::TbpRules { seat } => {
                let world = self.world.as_mut().ok_or(NO_MATCH)?;
                ok(&Msg {
                    msg: world.tbp_rules(seat)?,
                })
            }
            Request::Tbp { id, msg } => {
                let text = match msg {
                    Value::String(s) => s,
                    v => v.to_string(),
                };
                let (profiles, weights) = (&self.profiles, &self.weights);
                let session = self.sessions.entry(id).or_insert_with(|| {
                    Session::new(Config {
                        rules: RuleConfig::default(),
                        profiles: profiles.clone(),
                        profile: *profiles.get(DEFAULT_LEVEL).expect("a built-in level"),
                        weights: weights.clone(),
                        seed: id as u64,
                    })
                });
                // time-bound profiles (nodes 0) think for think_ms; node budgets ignore the clock
                let (think, t0) = (session.profile().think_ms as f64, now_ms());
                let out = session.handle(&text, &mut || now_ms() - t0 >= think);
                if session.quit_requested() {
                    self.sessions.remove(&id);
                }
                ok(&TbpOut {
                    out: out
                        .iter()
                        .map(|r| {
                            serde_json::from_str(r).unwrap_or_else(|_| Value::from(r.as_str()))
                        })
                        .collect(),
                })
            }
            Request::BotConfig { profiles, weights } => {
                let mut table = Profiles::builtin();
                if let Some(p) = profiles {
                    let given =
                        Profiles(parse_config::<BTreeMap<String, Profile>>(&p, "profiles")?);
                    given.validate().map_err(|e| {
                        e.iter()
                            .map(|m| format!("profiles.{m}"))
                            .collect::<Vec<_>>()
                            .join("; ")
                    })?;
                    table.0.extend(given.0);
                }
                let sets = match weights {
                    Some(w) => parse_config::<WeightSets>(&w, "weights")?,
                    None => WeightSets::default(),
                };
                sets.validate().map_err(|e| {
                    e.iter()
                        .map(|m| format!("weights.{m}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                })?;
                self.profiles = table;
                self.weights = sets;
                ok(&BotConfigOut {
                    levels: self.levels(),
                    profiles: &self.profiles.0,
                    weight_sets: self.weights.0.keys().map(String::as_str).collect(),
                })
            }
            Request::Snapshot {} => ok(&SnapshotOut {
                snapshot: self.world.as_ref().ok_or(NO_MATCH)?.snapshot(),
            }),
            Request::DebugPanic {} => panic!("debug_panic requested"),
        }
    }
}

const NO_MATCH: &str = "no match (call match_new first)";

impl Api {
    /// The built-in levels weakest first, then the other profile names.
    fn levels(&self) -> Vec<&str> {
        let extra = self.profiles.0.keys().map(String::as_str);
        LEVELS
            .iter()
            .copied()
            .chain(extra.filter(|n| !LEVELS.contains(n)))
            .collect()
    }

    /// A seat of `match_new`: a human seat takes only `handling` and `name`; a bot seat's `profile` (a level name or
    /// a `Profile` object; default `DEFAULT_LEVEL`), `weights` (a weight-set key or a `Weights` object; default
    /// `WeightSets::for_rules`) and `pps` (> 0, replaces the profile's) are resolved here.
    fn seat_setup(&self, s: SeatSpec, rules: &RuleConfig, path: &str) -> Result<SeatSetup, String> {
        let player = match s.kind {
            SeatKind::Human => {
                for (field, given) in [
                    ("profile", s.profile.is_some()),
                    ("weights", s.weights.is_some()),
                    ("pps", s.pps.is_some()),
                ] {
                    if given {
                        return Err(format!("{path}.{field}: only bot seats take a {field}"));
                    }
                }
                Player::Human(s.handling.unwrap_or_default())
            }
            SeatKind::Bot => {
                if s.handling.is_some() {
                    return Err(format!("{path}.handling: bot seats take no handling"));
                }
                let mut profile = match s.profile {
                    None => *self.profiles.get(DEFAULT_LEVEL).expect("a built-in level"),
                    Some(Value::String(name)) => *self.profiles.get(&name).ok_or_else(|| {
                        format!(
                            "{path}.profile: unknown level {name:?} (known: {})",
                            self.levels().join(", ")
                        )
                    })?,
                    Some(v) => parse_config::<Profile>(&v, &format!("{path}.profile"))?,
                };
                let weights = match s.weights {
                    None => self.weights.for_rules(rules),
                    Some(Value::String(key)) => *self.weights.0.get(&key).ok_or_else(|| {
                        let known: Vec<&str> = self.weights.0.keys().map(String::as_str).collect();
                        format!(
                            "{path}.weights: unknown weight set {key:?} (known: {})",
                            if known.is_empty() {
                                "none".to_string()
                            } else {
                                known.join(", ")
                            }
                        )
                    })?,
                    Some(v) => {
                        let w = parse_config::<Weights>(&v, &format!("{path}.weights"))?;
                        w.validate().map_err(|e| {
                            e.iter()
                                .map(|m| format!("{path}.weights.{m}"))
                                .collect::<Vec<_>>()
                                .join("; ")
                        })?;
                        w
                    }
                };
                if let Some(pps) = s.pps {
                    if !(pps.is_finite() && pps > 0.0) {
                        return Err(format!(
                            "{path}.pps: {pps} is out of range (allowed: a finite number > 0)"
                        ));
                    }
                    profile.pps = pps;
                }
                profile.validate().map_err(|e| {
                    e.iter()
                        .map(|m| format!("{path}.profile.{m}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                })?;
                Player::Bot(Box::new(BotSpec { profile, weights }))
            }
        };
        Ok(SeatSetup {
            name: s.name,
            player,
        })
    }
}

/// Milliseconds on a monotonic clock: `env.now()` (`performance.now()`) in the wasm build. Only the think time of
/// time-bound TBP sessions reads it.
fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        #[link(wasm_import_module = "env")]
        extern "C" {
            fn now() -> f64;
        }
        // SAFETY: an import without arguments or memory access (arena/js/wasm.js passes performance.now).
        unsafe { now() }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START
            .get_or_init(std::time::Instant::now)
            .elapsed()
            .as_secs_f64()
            * 1000.0
    }
}

fn parse_list<T: serde::de::DeserializeOwned>(
    items: &[Value],
    path: &str,
) -> Result<Vec<T>, String> {
    items
        .iter()
        .enumerate()
        .map(|(i, v)| parse(v, &format!("{path}[{i}]")))
        .collect()
}

/// `{"ok":true, …body's fields}`.
fn ok<T: Serialize>(body: &T) -> Result<String, String> {
    let s = serde_json::to_string(body).map_err(|e| format!("response: {e}"))?;
    Ok(match s.strip_prefix('{').filter(|r| *r != "}") {
        Some(rest) => format!("{{\"ok\":true,{rest}"),
        None => "{\"ok\":true}".to_string(),
    })
}

/// `{"ok":false,"error":msg}` (the key order `arena/js/wasm.js` also uses for a trap).
fn error(msg: &str) -> String {
    #[derive(Serialize)]
    struct Failure<'a> {
        ok: bool,
        error: &'a str,
    }
    serde_json::to_string(&Failure {
        ok: false,
        error: msg,
    })
    .expect("a struct of a bool and a str")
}

#[derive(Serialize)]
struct Rules<'a> {
    rules: &'a RuleConfig,
}

/// `validate_rules`: the errors, and the rules as the engine reads them (every field; null on a shape error).
#[derive(Serialize)]
struct CheckedRules {
    errors: Vec<String>,
    rules: Option<RuleConfig>,
}

/// `validate_controls`: the errors, and the controls as the engine reads them (null on a shape error).
#[derive(Serialize)]
struct CheckedControls {
    errors: Vec<String>,
    controls: Option<Controls>,
}

#[derive(Serialize)]
struct Imported {
    rules: Option<RuleConfig>,
    errors: Vec<String>,
}

#[derive(Serialize)]
struct ControlsOut<'a> {
    controls: &'a Controls,
}

#[derive(Serialize)]
struct SnapshotOut<'a> {
    snapshot: world::Snapshot<'a>,
}

#[derive(Serialize)]
struct Ticked<'a> {
    frame: u32,
    events: &'a [tb_engine::versus::MatchEvent],
    rejected: &'a [world::Rejected],
    needs_move: Vec<usize>,
    snapshot: world::Snapshot<'a>,
}

#[derive(Serialize)]
struct Ran<'a> {
    frame: u32,
    finished: bool,
    ranks: Vec<Option<u8>>,
    snapshot: world::Snapshot<'a>,
}

#[derive(Serialize)]
struct Observed {
    start: Value,
}

#[derive(Serialize)]
struct ShownKeys {
    cells: Vec<Vec<i8>>,
}

#[derive(Serialize)]
struct Msg {
    msg: Value,
}

#[derive(Serialize)]
struct TbpOut {
    out: Vec<Value>,
}

#[derive(Serialize)]
struct BotConfigOut<'a> {
    levels: Vec<&'a str>,
    profiles: &'a BTreeMap<String, Profile>,
    weight_sets: Vec<&'a str>,
}

#[derive(Serialize)]
struct Info {
    versions: Versions,
    presets: Vec<&'static str>,
    features: [&'static str; 1],
    max_players: usize,
    enums: Enums,
    pieces: Vec<PieceInfo>,
    /// Built-in bot levels (`tb_bot::profile::LEVELS`), the default one, and their profiles.
    levels: [&'static str; LEVELS.len()],
    default_level: &'static str,
    profiles: Profiles,
}

/// A piece as the previews draw it.
#[derive(Serialize)]
struct PieceInfo {
    piece: Piece,
    /// The colour of its cells on the board (the snapshot's board letter).
    color: Piece,
    /// Kickset name → cells of the spawn state, `[x0, y0, …]` relative to the state's corner (y up).
    spawn: std::collections::BTreeMap<&'static str, Vec<i8>>,
}

#[derive(Serialize)]
struct Versions {
    api: u32,
    wasm: &'static str,
}

type Names = Vec<&'static str>;

#[derive(Serialize)]
struct Enums {
    kicksets: Names,
    bag_types: Names,
    spin_rules: Names,
    combo_tables: Names,
    blocking_modes: Names,
    passthrough_modes: Names,
    rounding_modes: Names,
    entry_modes: Names,
    target_bonus_modes: Names,
    strategies: Names,
    modes: Names,
    objective_kinds: Names,
    zen_gravity_modes: Names,
    initial_modes: Names,
    keys: Names,
    seat_kinds: Names,
    pieces: Names,
    zenith_mods: &'static [ZenithMod],
    reversed_mods: Vec<ZenithMod>,
}

fn info() -> Info {
    Info {
        versions: Versions {
            api: API_VERSION,
            wasm: env!("CARGO_PKG_VERSION"),
        },
        presets: preset_names(),
        features: ["import_tetrio"],
        max_players: MAX_PLAYERS,
        enums: Enums {
            kicksets: variants::<KickSet>(),
            bag_types: variants::<BagType>(),
            spin_rules: variants::<SpinRule>(),
            combo_tables: variants::<ComboTable>(),
            blocking_modes: variants::<GarbageBlocking>(),
            passthrough_modes: variants::<Passthrough>(),
            rounding_modes: variants::<Rounding>(),
            entry_modes: variants::<GarbageEntry>(),
            target_bonus_modes: variants::<TargetBonus>(),
            strategies: variants::<Strategy>(),
            modes: variants::<Mode>(),
            objective_kinds: variants::<Objective>(),
            zen_gravity_modes: variants::<ZenGravity>(),
            initial_modes: variants::<InitialMode>(),
            keys: variants::<Key>(),
            seat_kinds: variants::<SeatKind>(),
            pieces: variants::<Piece>(),
            zenith_mods: &ZenithMod::IMPLEMENTED,
            reversed_mods: ZenithMod::IMPLEMENTED
                .into_iter()
                .filter(|m| m.is_reversed())
                .collect(),
        },
        pieces: piece_info(),
        levels: LEVELS,
        default_level: DEFAULT_LEVEL,
        profiles: Profiles::builtin(),
    }
}

/// `info.pieces`: every piece's spawn cells under every kickset.
fn piece_info() -> Vec<PieceInfo> {
    let value = |name: &str| Value::from(name);
    let kicksets: Vec<(&'static str, KickSet)> = variants::<KickSet>()
        .into_iter()
        .map(|n| (n, serde_json::from_value(value(n)).expect("a KickSet name")))
        .collect();
    variants::<Piece>()
        .into_iter()
        .map(|n| {
            let piece: Piece = serde_json::from_value(value(n)).expect("a Piece name");
            let spawn = kicksets
                .iter()
                .map(|&(name, kickset)| {
                    let rules = RuleConfig {
                        kickset,
                        ..RuleConfig::default()
                    };
                    let rot = spawn_state(&rules, piece).rot;
                    let flat = cells(kickset, piece, rot)
                        .iter()
                        .flat_map(|&(x, y)| [x, y])
                        .collect();
                    (name, flat)
                })
                .collect();
            PieceInfo {
                piece,
                color: world::color(piece),
                spawn,
            }
        })
        .collect()
}

std::thread_local! {
    /// Native: the message of the last panic on this thread (taken by `Api::call`).
    static LAST_PANIC: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn payload_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string())
}

/// Stores every panic's message with its location: in `LAST_PANIC` (native, then the previous hook prints it as
/// usual) and in the wasm `last_panic` buffer.
fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            let mut msg = payload_text(info.payload());
            if let Some(l) = info.location() {
                msg = format!("{msg} (at {}:{})", l.file(), l.line());
            }
            #[cfg(target_arch = "wasm32")]
            abi::store_panic(&msg);
            LAST_PANIC.with(|m| *m.borrow_mut() = Some(msg));
            #[cfg(not(target_arch = "wasm32"))]
            previous(info);
        }));
    });
}

#[cfg(target_arch = "wasm32")]
mod abi {
    use std::cell::{RefCell, UnsafeCell};

    use super::Api;

    std::thread_local! {
        static API: RefCell<Api> = RefCell::new(Api::new());
    }

    const PANIC_CAP: usize = 4092;

    #[repr(C)]
    struct PanicBuf {
        len: u32,
        bytes: [u8; PANIC_CAP],
    }

    /// Written only by the panic hook; wasm32-unknown-unknown is single-threaded.
    struct Shared(UnsafeCell<PanicBuf>);
    unsafe impl Sync for Shared {}

    static PANIC: Shared = Shared(UnsafeCell::new(PanicBuf {
        len: 0,
        bytes: [0; PANIC_CAP],
    }));

    pub(super) fn store_panic(msg: &str) {
        let mut n = msg.len().min(PANIC_CAP);
        while !msg.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: single-threaded; nothing else holds a reference into the buffer (JS reads it as raw memory).
        let buf = unsafe { &mut *PANIC.0.get() };
        buf.bytes[..n].copy_from_slice(&msg.as_bytes()[..n]);
        buf.len = n as u32;
    }

    #[no_mangle]
    pub extern "C" fn last_panic() -> *const u8 {
        PANIC.0.get() as *const u8
    }

    #[no_mangle]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
    }

    /// # Safety
    /// `ptr` / `len` must come from `alloc(len)` or be a `call` result `(out, 4 + length)`, freed once.
    #[no_mangle]
    pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
    }

    /// # Safety
    /// `ptr` must point to `len` readable bytes.
    #[no_mangle]
    pub unsafe extern "C" fn call(ptr: *const u8, len: usize) -> *mut u8 {
        let input = std::slice::from_raw_parts(ptr, len);
        let out = API.with(|api| api.borrow_mut().call(input));
        let mut buf = Vec::with_capacity(4 + out.len());
        buf.extend_from_slice(&(out.len() as u32).to_le_bytes());
        buf.extend_from_slice(out.as_bytes());
        Box::into_raw(buf.into_boxed_slice()) as *mut u8
    }
}
