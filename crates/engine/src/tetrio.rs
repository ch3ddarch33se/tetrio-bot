//! Import of TETR.IO's own game options — the `options` object of a replay, a room config, a mode's option set — into
//! `RuleConfig`, and of the player handling stored with them into `realtime::Handling`.
//!
//! Effective options = the client's engine defaults (OptionsList) + the given object: a v19 replay lists only the
//! values that differ from the defaults (NOTES.md §2.8). Every key is accounted for: rule options are mapped, options
//! without an effect on play (presentation, identity, network) are accepted, and unknown options, options of
//! features the engine does not implement set to anything but their default, and values our types cannot hold are
//! reported by name. Values are normalised as the client's `ValidateOptions` does (type check, `strict` range,
//! `min` / `max` clamp, `integer` floor) before they are mapped.
// src: TETR.IO client (tetrio.js 2026-12) OptionsList (defaults, min / max / integer / strict), ValidateOptions,
// SetOptions (handling normalisation, `shielded: false → 0`, `objective_count: null → 0`); NOTES.md §2.8

use std::collections::BTreeSet;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::board::BUFFER_ROWS;
use crate::config::*;
use crate::realtime::{self, InitialMode};
use crate::zenith;

/// The client's options version this engine models (OptionsList `version`). The client upgrades replays of older
/// versions with rules of its own before playing them (`replay.options.version < 19`), which we do not replicate.
// src: TETR.IO client replay loader (`if (e.replay.options.version < 19) …`), OptionsList `version: {default: A}`
pub const OPTIONS_VERSION: f64 = 19.0;

/// OptionsList `min` / `max` / `integer` / `strict` of one option.
#[derive(Clone, Copy, Default)]
struct Limits {
    min: Option<f64>,
    max: Option<f64>,
    integer: bool,
    strict: bool,
}

const FREE: Limits = Limits {
    min: None,
    max: None,
    integer: false,
    strict: false,
};

const fn int(min: Option<f64>, max: Option<f64>) -> Limits {
    Limits {
        min,
        max,
        integer: true,
        strict: false,
    }
}

const fn range(min: f64, max: f64) -> Limits {
    Limits {
        min: Some(min),
        max: Some(max),
        integer: false,
        strict: false,
    }
}

/// Options with no effect on play: presentation, identity, pre-game countdown, network / replay bookkeeping, the
/// player's handling (read by `Handling::from_tetrio_options`), and the deprecated options the client skips.
// src: TETR.IO client OptionsList (display_* / slot_* / zoominto / song / skins: rendering and sound; countdown /
// precountdown / prestart run before frame 0; latencymode / fulloffset / fullinterval: replay streaming; `inverted`
// only rotates the holder; `invisible` / `master_invisible` only hide the stack), ValidateOptions
// (`DeprecatedOptions` are skipped)
const NO_EFFECT: &[&str] = &[
    "version",
    "gameid",
    "seed",
    "seed_random",
    "anchorseed",
    "prestart",
    "precountdown",
    "countdown",
    "countdown_count",
    "countdown_interval",
    "inverted",
    "mission",
    "no_mission_sound",
    "objective_result",
    "zoominto",
    "noextrawidth",
    "stride",
    "pro",
    "pro_alert",
    "pro_retry",
    "can_retry",
    "slot_counter1",
    "slot_counter2",
    "slot_counter3",
    "slot_counter4",
    "slot_counter5",
    "slot_bar1",
    "slot_bar2",
    "absolute_lines",
    "display_zen",
    "display_username",
    "display_fire",
    "display_replay",
    "display_next",
    "display_shadow",
    "invisible",
    "master_invisible",
    "minoskin",
    "boardskin",
    "noreplay",
    "nosound",
    "bgmnoreset",
    "neverstopbgm",
    "song",
    "nosiren",
    "forfeit_time",
    "username",
    "latencymode",
    "fulloffset",
    "fullinterval",
    "fromretry",
    "handling",
    "garbagequadbonus",
    "garbagespinbonus",
    "garbageaspinbonus",
    // parameters of the features below that the engine does not implement: they only act when the feature is on,
    // and the feature switch itself is checked (survivalmode, void_holes, zenlevels)
    "survival_messiness",
    "survival_layer_amt",
    "survival_layer_non",
    "survival_layer_min",
    "survival_timer_itv",
    "survival_cap",
    "void_holes_hungryness",
    "zenlevel",
    "zenprogress",
];

/// Reads options in the client's normalisation and collects every problem.
struct Reader<'a> {
    map: &'a Map<String, Value>,
    read: BTreeSet<&'static str>,
    errors: Vec<String>,
}

impl<'a> Reader<'a> {
    fn get(&mut self, key: &'static str) -> Option<&'a Value> {
        self.read.insert(key);
        self.map.get(key)
    }

    fn mismatch(&mut self, key: &str, v: &Value, expected: &str) {
        self.errors.push(format!(
            "{key}: {v} has the wrong type (allowed: a {expected})"
        ));
    }

    /// A number option: type check, `strict` range, clamp to min / max (only when one of them is non-zero, as the
    /// client's `(min || max)` test), floor for `integer`.
    fn number(&mut self, key: &'static str, default: f64, lim: Limits) -> f64 {
        let Some(v) = self.get(key) else {
            return default;
        };
        let Some(mut x) = v.as_f64() else {
            self.mismatch(key, v, "number");
            return default;
        };
        let (lo, hi) = (
            lim.min.unwrap_or(f64::NEG_INFINITY),
            lim.max.unwrap_or(f64::INFINITY),
        );
        if lim.strict && (x < lo || x > hi) {
            self.errors
                .push(format!("{key}: {x} is out of range (allowed: {lo}..={hi})"));
            return default;
        }
        if lim.min.is_some_and(|m| m != 0.0) || lim.max.is_some_and(|m| m != 0.0) {
            x = x.clamp(lo, hi);
        }
        if lim.integer {
            x = x.floor();
        }
        x
    }

    /// A number option that our types store as a whole number in `0..=max`.
    fn whole(&mut self, key: &'static str, default: f64, lim: Limits, max: u32) -> u32 {
        let x = self.number(key, default, lim);
        if x.fract() != 0.0 || !(0.0..=max as f64).contains(&x) {
            self.errors.push(format!(
                "{key}: {x} is not supported (allowed: a whole number in 0..={max})"
            ));
            return default as u32;
        }
        x as u32
    }

    fn flag(&mut self, key: &'static str, default: bool) -> bool {
        match self.get(key) {
            None => default,
            Some(Value::Bool(b)) => *b,
            Some(v) => {
                self.mismatch(key, v, "boolean");
                default
            }
        }
    }

    fn text(&mut self, key: &'static str, default: &'static str) -> &'a str {
        match self.get(key) {
            None => default,
            Some(Value::String(s)) => s,
            Some(v) => {
                self.mismatch(key, v, "string");
                default
            }
        }
    }

    /// A string option mapped onto one of our enums by its serde name (TETR.IO's own strings).
    fn choice<T: DeserializeOwned>(&mut self, key: &'static str, default: T) -> T {
        let Some(v) = self.get(key) else {
            return default;
        };
        if !v.is_string() {
            self.mismatch(key, v, "string");
            return default;
        }
        serde_json::from_value(v.clone()).unwrap_or_else(|_| {
            self.errors
                .push(format!("{key}: {v} is not supported by the engine"));
            default
        })
    }

    /// An option of a feature the engine does not implement: only its default value is accepted.
    fn default_only(&mut self, key: &'static str, default: Value, feature: &str) {
        let Some(v) = self.get(key) else {
            return;
        };
        let same = match (v, &default) {
            (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
            _ => *v == default,
        };
        if !same {
            self.errors.push(format!(
                "{key}: {v} is not supported (allowed: {default}; {feature} is not implemented)"
            ));
        }
    }
}

impl RuleConfig {
    /// TETR.IO's options (the engine defaults of the official client + `options`) as a `RuleConfig`, or every
    /// unknown option, unsupported option and invalid value by name. See the module documentation.
    // src: TETR.IO client (tetrio.js 2026-12) OptionsList, ValidateOptions, SetOptions; NOTES.md §2.8 (defaults)
    pub fn from_tetrio_options(options: &Value) -> Result<RuleConfig, Vec<String>> {
        Self::import_tetrio(options, false).map(|(rules, _)| rules)
    }

    /// `from_tetrio_options` for the options of a live game, which may be newer than this importer: the rules and the
    /// names of the unknown options (sorted), which are left out. Unsupported options and invalid values are still
    /// errors.
    pub fn from_tetrio_options_ignoring_unknown(
        options: &Value,
    ) -> Result<(RuleConfig, Vec<String>), Vec<String>> {
        Self::import_tetrio(options, true)
    }

    fn import_tetrio(
        options: &Value,
        ignore_unknown: bool,
    ) -> Result<(RuleConfig, Vec<String>), Vec<String>> {
        let Some(map) = options.as_object() else {
            return Err(vec![format!("options: {options} is not an object")]);
        };
        let mut o = Reader {
            map,
            read: BTreeSet::new(),
            errors: Vec::new(),
        };

        let version = o.number("version", OPTIONS_VERSION, FREE);
        if version != OPTIONS_VERSION {
            o.errors.push(format!(
                "version: {version} is not supported (allowed: {OPTIONS_VERSION}; older replays are upgraded by the client)"
            ));
        }
        o.number(
            "gameid",
            0.0,
            Limits {
                strict: true,
                ..range(0.0, 8192.0)
            },
        );

        // Features the engine does not implement (NOTES.md §6).
        // src: TETR.IO client SetOptions (`shielded: false → 0`), OptionsList defaults
        if map.get("shielded") != Some(&Value::Bool(false)) {
            o.default_only("shielded", 0.into(), "delayed garbage start (shielded)");
        } else {
            o.get("shielded");
        }
        let buffer = o.number("boardbuffer", BUFFER_ROWS as f64, range(0.0, 100.0));
        if buffer != BUFFER_ROWS as f64 {
            o.errors.push(format!(
                "boardbuffer: {buffer} is not supported (allowed: {BUFFER_ROWS}; the buffer height is fixed)"
            ));
        }
        let void_holes = o.number("void_holes", 0.0, int(Some(0.0), Some(15.0)));
        if void_holes != 0.0 {
            o.errors.push(format!(
                "void_holes: {void_holes} is not supported (allowed: 0; void holes are not implemented)"
            ));
        }
        o.default_only("score", 0.into(), "a starting score");
        o.default_only("can_undo", false.into(), "undo");
        o.default_only("masterlevels", false.into(), "master levels");
        o.default_only("survivalmode", "none".into(), "survival garbage");
        o.default_only("tutorial", false.into(), "tutorial mode");
        o.default_only("usezenconfig", false.into(), "the zen panel config");
        o.default_only("zenlevels", false.into(), "zen leveling");
        o.default_only("retryisclear", false.into(), "retryisclear");
        o.default_only("topoutisclear", false.into(), "topoutisclear");
        // Quick Play (gamemode zenith / zenithex): `zenith` selects Mode::QuickPlay and `zenith_mods` the mods. The
        // server sends the mods' option changes as options (display_hold, garbageentry, receive / cancel multipliers,
        // spinbonuses, gincrease), so they are read like any option and `zenith::with_mods` is not applied. The client
        // tests a mod through its own flag (`zenith_expert`, …): each flag must agree with the list. A reversed mod
        // sets some of these flags too; the list decides then (reversed mods are refused by `validate`).
        // src: TETR.IO client OptionsList (zenith*, `zenith_mods: {default: [], allowed: fe.Mods}`), SetOptions
        // (`TEMP_zenith_grace && (zthm._targetingGrace = JSON.parse(TEMP_zenith_grace))`), AddPendingGarbage /
        // FightLines / ZenithManager (`setoptions.zenith_<mod>`); NOTES.md §2.9
        let quick_play = o.flag("zenith", false);
        let mut mods = Vec::new();
        match o.get("zenith_mods") {
            None => {}
            Some(Value::Array(list)) => {
                for m in list {
                    match serde_json::from_value::<ZenithMod>(m.clone()) {
                        Ok(m) => mods.push(m),
                        Err(_) => o
                            .errors
                            .push(format!("zenith_mods: {m} is not a Quick Play mod")),
                    }
                }
            }
            Some(v) => o.mismatch("zenith_mods", v, "list of mod names"),
        }
        for (key, m, reversed) in [
            (
                "zenith_expert",
                ZenithMod::Expert,
                ZenithMod::ExpertReversed,
            ),
            (
                "zenith_doublehole",
                ZenithMod::DoubleHole,
                ZenithMod::DoubleHoleReversed,
            ),
            (
                "zenith_volatile",
                ZenithMod::Volatile,
                ZenithMod::VolatileReversed,
            ),
            (
                "zenith_gravity",
                ZenithMod::Gravity,
                ZenithMod::GravityReversed,
            ),
            ("zenith_messy", ZenithMod::Messy, ZenithMod::MessyReversed),
            (
                "zenith_allspin",
                ZenithMod::AllSpin,
                ZenithMod::AllSpinReversed,
            ),
            ("zenith_duo", ZenithMod::Duo, ZenithMod::DuoReversed),
        ] {
            let flag = o.flag(key, false);
            if flag != mods.contains(&m) && !mods.contains(&reversed) {
                o.errors.push(format!(
                    "{key}: {flag} does not match zenith_mods (the client applies the mod through this flag)"
                ));
            }
        }
        o.default_only("zenith_ally", Value::Array(vec![]), "Duo");
        o.default_only("zenith_allyexpert", false.into(), "Duo");
        o.default_only("zenith_isshadowedside", false.into(), "Duo");
        o.default_only(
            "TEMP_zenith_rng",
            false.into(),
            "TEMP_zenith_rng (randomised test runs)",
        );
        // the targeting-grace decay table; "" keeps the client's built-in one, which the engine does not model
        let grace = o.text("TEMP_zenith_grace", "");
        if quick_play
            && serde_json::from_str::<Vec<f64>>(grace).ok().as_deref()
                != Some(&zenith::GRACE_DECAY[..])
        {
            o.errors.push(format!(
                "TEMP_zenith_grace: {grace:?} is not supported (allowed: {:?}, the live table the engine models)",
                zenith::GRACE_DECAY
            ));
        }
        let bag = o.choice("bagtype", BagType::Bag7);

        let mode = match o.text("mission_type", "mission") {
            _ if quick_play => Mode::QuickPlay,
            "mission" | "mission_free" => Mode::Solo,
            "mission_versus" | "mission_league" => Mode::Versus,
            other => {
                o.errors.push(format!(
                    "mission_type: \"{other}\" is not supported (allowed: mission, mission_free, mission_versus, mission_league)"
                ));
                Mode::Solo
            }
        };

        let objective = match o.text("objective_type", "none") {
            "none" => Objective::None,
            "lines" => {
                // src: TETR.IO client SetOptions (`null === objective_count && (objective_count = 0)`)
                let count = if map.get("objective_count") == Some(&Value::Null) {
                    o.get("objective_count");
                    0
                } else {
                    o.whole("objective_count", 0.0, FREE, u32::MAX)
                };
                Objective::Lines(count)
            }
            "timed" => {
                // objective_time is in milliseconds (Blitz: 120000 = 7200 frames, NOTES.md §2.6)
                let ms = o.number("objective_time", 0.0, FREE);
                let frames = ms * 60.0 / 1000.0;
                if frames.fract() != 0.0 || !(0.0..=u32::MAX as f64).contains(&frames) {
                    o.errors.push(format!(
                        "objective_time: {ms} is not supported (allowed: a whole number of frames, in ms)"
                    ));
                }
                Objective::Timed {
                    frames: frames as u32,
                }
            }
            other => {
                o.errors.push(format!(
                    "objective_type: \"{other}\" is not supported (allowed: none, lines, timed)"
                ));
                Objective::None
            }
        };
        // read even when the objective type does not use them (they have no effect then)
        o.get("objective_count");
        o.get("objective_time");

        let levels = o.flag("levels", false);
        let starting = o.whole("startinglevel", 1.0, FREE, u32::MAX);
        let level_speed = o.number("levelspeed", 1.0, FREE);
        let level_static = o.flag("levelstatic", false);
        let static_speed = o.whole("levelstaticspeed", 10.0, FREE, u32::MAX);
        let g_base = o.number("levelgbase", 0.8, FREE);
        let g_speed = o.number("levelgspeed", 0.007, FREE);

        let b2bcharging = o.flag("b2bcharging", false);
        let charge_at = o.whole("b2bcharge_at", 4.0, int(Some(0.0), Some(10.0)), 10) as u8;
        let charge_base = o.whole("b2bcharge_base", 0.0, int(Some(0.0), Some(10.0)), 10) as u8;
        let allclears = o.flag("allclears", true);
        let all_clear = AllClear {
            garbage: o.number("allclear_garbage", 10.0, int(Some(0.0), None)),
            b2b: o.whole("allclear_b2b", 0.0, int(Some(0.0), None), u8::MAX as u32) as u8,
            b2b_sends: o.flag("allclear_b2b_sends", false),
            b2b_dupes: o.flag("allclear_b2b_dupes", true),
            charges: o.flag("allclear_charges", false),
        };
        // B2bCharging: with charging off the all-clear charge uses the default threshold
        if !b2bcharging && all_clear.charges && charge_at != B2bCharging::default().at {
            o.errors.push(format!(
                "b2bcharge_at: {charge_at} is not supported with b2bcharging off and allclear_charges on (allowed: {})",
                B2bCharging::default().at
            ));
        }

        let room_handling = o.flag("room_handling", false);
        let room = Handling {
            das: o.number("room_handling_das", 10.0, FREE),
            arr: o.number("room_handling_arr", 2.0, FREE),
            sdf: o.number("room_handling_sdf", 6.0, FREE),
        };

        let garbage = GarbageRules {
            enabled: o.flag("hasgarbage", false),
            multiplier: Ramp::new(
                o.number("garbagemultiplier", 1.0, FREE),
                o.number("garbageincrease", 0.0, FREE),
                o.whole("garbagemargin", 0.0, FREE, u32::MAX),
            ),
            cap: Ramp::new(
                o.number("garbagecap", 8.0, FREE),
                o.number("garbagecapincrease", 0.0, FREE),
                o.whole("garbagecapmargin", 0.0, FREE, u32::MAX),
            ),
            cap_max: o.number("garbagecapmax", 40.0, FREE),
            absolute_cap: o.whole("garbageabsolutecap", 0.0, FREE, u16::MAX as u32) as u16,
            attack_cap: o.whole("garbageattackcap", 0.0, FREE, u16::MAX as u32) as u16,
            speed: o.whole("garbagespeed", 20.0, int(Some(1.0), None), u16::MAX as u32) as u16,
            hole_size: o.whole("garbageholesize", 1.0, FREE, u8::MAX as u32) as u8,
            messiness_change: o.number("messiness_change", 1.0, FREE),
            messiness_inner: o.number("messiness_inner", 0.0, FREE),
            messiness_nosame: o.flag("messiness_nosame", false),
            messiness_timeout: o.whole("messiness_timeout", 0.0, FREE, u32::MAX),
            messiness_center: o.flag("messiness_center", false),
            // not an option: the behaviour of the current client build
            cancel_reroll: true,
            entry: o.choice("garbageentry", GarbageEntry::Instant),
            entry_are: o.whole("garbageare", 5.0, int(Some(1.0), None), u16::MAX as u32) as u16,
            are_bump: o.whole(
                "garbagearebump",
                12.0,
                int(Some(0.0), None),
                u16::MAX as u32,
            ) as u16,
            phase: o.whole("garbagephase", 0.0, FREE, u16::MAX as u32) as u16,
            queue: o.flag("garbagequeue", false),
            blocking: o.choice("garbageblocking", GarbageBlocking::ComboBlocking),
            target_bonus: o.choice("garbagetargetbonus", TargetBonus::None),
            special_bonus: o.flag("garbagespecialbonus", false),
            rounding: o.choice("roundmode", Rounding::Down),
            opener_phase: o.whole("openerphase", 0.0, FREE, u16::MAX as u32) as u16,
            passthrough: o.choice("passthrough", Passthrough::Zero),
            receive_multiplier: o.number("receivemultiplier", 1.0, FREE),
            cancel_multiplier: o.number("cancelmultiplier", 1.0, FREE),
            favor: o.number("garbagefavor", 0.0, FREE),
            bombs: o.flag("usebombs", false),
        };

        let mut rules = RuleConfig {
            name: "tetrio".to_string(),
            mode,
            board_width: o.whole("boardwidth", 10.0, range(4.0, 100.0), u8::MAX as u32) as u8,
            board_height: o.whole("boardheight", 20.0, range(1.0, 100.0), u8::MAX as u32) as u8,
            bag,
            no_szo: o.flag("no_szo", false),
            kickset: o.choice("kickset", KickSet::SrsPlus),
            allow_180: o.flag("allow180", false),
            allow_hard_drop: o.flag("allow_harddrop", true),
            hold: o.flag("display_hold", true),
            infinite_hold: o.flag("infinite_hold", false),
            next_count: o.whole("nextcount", 5.0, int(Some(1.0), Some(6.0)), 6) as u8,
            gravity: Ramp::new(
                o.number("g", 0.02, FREE),
                o.number("gincrease", 0.0, FREE),
                o.whole("gmargin", 0.0, FREE, u32::MAX),
            ),
            gravity_may_20g: o.flag("gravitymay20g", true),
            lock_delay: Ramp::constant(o.number("locktime", 30.0, FREE)),
            lock_resets: o.whole("lockresets", 15.0, range(0.0, 30.0), 30) as u8,
            infinite_movement: o.flag("infinite_movement", false),
            are: o.whole("are", 0.0, FREE, u16::MAX as u32) as u16,
            line_clear_are: o.whole("lineclear_are", 0.0, FREE, u16::MAX as u32) as u16,
            spins: o.choice("spinbonuses", SpinRule::TSpins),
            combo_table: o.choice("combotable", ComboTable::Multiplier),
            b2b_chaining: o.flag("b2bchaining", false),
            b2b_charging: b2bcharging.then_some(B2bCharging {
                at: charge_at,
                base: charge_base,
            }),
            b2b_extras: o.flag("b2bextras", false),
            all_clear: allclears.then_some(all_clear),
            garbage,
            clutch: o.flag("clutch", true),
            lockout: !o.flag("nolockout", false),
            stock: o.whole("stock", 0.0, range(0.0, 10.0), 10) as u8,
            infinite_stock: o.flag("infinite_stock", false),
            objective,
            levels: levels.then_some(Levels {
                starting,
                speed: level_speed,
                fixed: level_static.then_some(static_speed),
                g_base,
                g_speed,
            }),
            zen: None,
            manual_targeting: o.flag("manual_allowed", true),
            new_payback: o.flag("new_payback", false),
            handling: room_handling.then_some(room),
            mods,
            map: o.text("map", "").to_string(),
        };

        // Quick Play recomputes messiness, hole centring, favor and phase per floor every frame, so the room's values
        // never act: they are read (and checked) above and replaced by the quick-play preset's, which `validate`
        // requires in mode quickplay.
        // src: TETR.IO client ZenithManager.Update (messiness_change / messiness_inner / messiness_center /
        // garbagefavor / garbagephase set from the floor every frame)
        if quick_play {
            let qp = crate::presets::preset("quick-play")
                .expect("the quick-play preset")
                .garbage;
            let g = &mut rules.garbage;
            g.messiness_change = qp.messiness_change;
            g.messiness_inner = qp.messiness_inner;
            g.messiness_center = qp.messiness_center;
            g.favor = qp.favor;
            g.phase = qp.phase;
        }
        let mut errors = o.errors;
        let mut ignored = Vec::new();
        for key in map.keys() {
            if !o.read.contains(key.as_str()) && !NO_EFFECT.contains(&key.as_str()) {
                if ignore_unknown {
                    ignored.push(key.clone());
                } else {
                    errors.push(format!("{key}: unknown option"));
                }
            }
        }
        if let Err(e) = rules.validate() {
            errors.extend(e);
        }
        if errors.is_empty() {
            Ok((rules, ignored))
        } else {
            Err(errors)
        }
    }
}

/// JavaScript truthiness of a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

impl realtime::Handling {
    /// The player handling stored in TETR.IO options (`options.handling`, interpreted with `options.version`), as the
    /// client reads it at game start; das / arr / sdf / dcd are clamped and floored later by `Controller::new`, as
    /// the client does. A handling object without `das` is refused (the client would use the local player's).
    // src: TETR.IO client SetOptions (`t = "das" in handling ? handling : local config`; `dcd: t.dcd || 0`,
    // `safelock: version >= 12 && t.safelock !== false`, `cancel: !!t.cancel`, `may20g: !(version >= 18) ||
    // t.may20g !== false`, `irs / ihs: ["off", "hold", "tap"].includes(x) ? x : "tap"`)
    pub fn from_tetrio_options(options: &Value) -> Result<realtime::Handling, Vec<String>> {
        let version = options
            .get("version")
            .and_then(Value::as_f64)
            .unwrap_or(OPTIONS_VERSION);
        let h = match options.get("handling") {
            Some(Value::Object(h)) if h.contains_key("das") => h,
            _ => {
                return Err(vec![
                    "handling: no das (the client would use the local player's handling)"
                        .to_string(),
                ])
            }
        };
        let mut errors = Vec::new();
        let mut num = |key: &str| match h.get(key).and_then(Value::as_f64) {
            Some(x) => x,
            None => {
                errors.push(format!(
                    "handling.{key}: {} is not a number",
                    h.get(key).unwrap_or(&Value::Null)
                ));
                0.0
            }
        };
        let (das, arr, sdf) = (num("das"), num("arr"), num("sdf"));
        let dcd = if truthy(h.get("dcd")) {
            num("dcd")
        } else {
            0.0
        };
        let mode = |key: &str| match h.get(key).and_then(Value::as_str) {
            Some("off") => InitialMode::Off,
            Some("hold") => InitialMode::Hold,
            _ => InitialMode::Tap,
        };
        const KEYS: [&str; 9] = [
            "das", "arr", "sdf", "dcd", "safelock", "cancel", "may20g", "irs", "ihs",
        ];
        for key in h.keys() {
            if !KEYS.contains(&key.as_str()) {
                errors.push(format!("handling.{key}: unknown handling option"));
            }
        }
        let handling = realtime::Handling {
            das,
            arr,
            sdf,
            dcd,
            safelock: version >= 12.0 && h.get("safelock") != Some(&Value::Bool(false)),
            cancel: truthy(h.get("cancel")),
            may20g: version < 18.0 || h.get("may20g") != Some(&Value::Bool(false)),
            irs: mode("irs"),
            ihs: mode("ihs"),
        };
        if errors.is_empty() {
            Ok(handling)
        } else {
            Err(errors)
        }
    }
}
