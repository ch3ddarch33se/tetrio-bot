//! `tetrio` importer on hand-written option objects: the client's defaults, the custom-room preset, value
//! normalisation, and the reporting of unknown / unsupported options. No replay data.

use serde_json::{json, Value};
use tb_engine::config::*;
use tb_engine::realtime::{Handling, InitialMode};
use tb_engine::tetrio::OPTIONS_VERSION;

fn import(options: Value) -> RuleConfig {
    RuleConfig::from_tetrio_options(&options).unwrap_or_else(|e| panic!("{options}: {e:?}"))
}

fn errors(options: Value) -> Vec<String> {
    match RuleConfig::from_tetrio_options(&options) {
        Ok(_) => panic!("{options} was accepted"),
        Err(e) => e,
    }
}

fn has(errors: &[String], prefix: &str) -> bool {
    errors.iter().any(|e| e.starts_with(prefix))
}

// src: TETR.IO client OptionsList engine defaults (NOTES.md §2.8)
#[test]
fn empty_options_are_the_client_engine_defaults() {
    let r = import(json!({}));
    assert_eq!(r.name, "tetrio");
    assert_eq!(r.mode, Mode::Solo);
    assert_eq!((r.board_width, r.board_height), (10, 20));
    assert_eq!(r.bag, BagType::Bag7);
    assert_eq!(r.kickset, KickSet::SrsPlus);
    assert!(!r.allow_180);
    assert!(r.hold && r.allow_hard_drop && r.clutch && r.lockout);
    assert_eq!(r.next_count, 5);
    assert_eq!(r.gravity, Ramp::constant(0.02));
    assert_eq!(r.lock_delay, Ramp::constant(30.0));
    assert_eq!(r.lock_resets, 15);
    assert_eq!(r.spins, SpinRule::TSpins);
    assert_eq!(r.combo_table, ComboTable::Multiplier);
    assert_eq!(r.b2b_charging, None);
    assert_eq!(
        r.all_clear,
        Some(AllClear {
            garbage: 10.0,
            b2b: 0,
            b2b_sends: false,
            b2b_dupes: true,
            charges: false,
        })
    );
    assert!(!r.garbage.enabled);
    assert_eq!(r.garbage.opener_phase, 0);
    assert!(!r.garbage.special_bonus);
    assert_eq!(r.garbage.speed, 20);
    assert_eq!(r.objective, Objective::None);
    assert_eq!(r.levels, None);
    assert_eq!(r.handling, None);
    assert!(r.manual_targeting);
}

// src: TETR.IO client room preset "default" + server additions (the values `RuleConfig::default` documents)
#[test]
fn custom_room_preset_maps_onto_the_default_rule_config() {
    let r = import(json!({
        "version": 19, "gameid": 3, "seed": 12345, "username": "x", "handling": {"das": 8},
        "display_next": true, "countdown": false,
        "mission_type": "mission_versus", "allow180": true,
        "g": 0.02, "gincrease": 0.0025, "gmargin": 3600,
        "spinbonuses": "all-mini+", "b2bcharging": true, "b2bcharge_base": 3,
        "allclear_garbage": 5, "allclear_b2b": 1, "allclear_b2b_sends": true, "allclear_b2b_dupes": false,
        "hasgarbage": true, "garbageincrease": 0.008, "garbagemargin": 10800,
        "garbagespecialbonus": true, "openerphase": 14, "nolockout": true, "manual_allowed": false,
    }));
    assert_eq!(
        r,
        RuleConfig {
            name: "tetrio".to_string(),
            ..RuleConfig::default()
        }
    );
}

#[test]
fn objectives_and_levels() {
    // Blitz: 120000 ms = 7200 frames
    let r = import(
        json!({"objective_type": "timed", "objective_time": 120000, "levels": true,
        "startinglevel": 3, "levelstatic": true, "levelstaticspeed": 7}),
    );
    assert_eq!(r.objective, Objective::Timed { frames: 7200 });
    let l = r.levels.unwrap();
    assert_eq!((l.starting, l.fixed, l.g_base), (3, Some(7), 0.8));
    // 40L; objective_count null means 0 (client SetOptions), which the engine's validation refuses
    assert_eq!(
        import(json!({"objective_type": "lines", "objective_count": 40})).objective,
        Objective::Lines(40)
    );
    assert!(has(
        &errors(json!({"objective_type": "lines", "objective_count": null})),
        "objective.lines: 0 is out of range"
    ));
    assert!(has(
        &errors(json!({"objective_type": "timed", "objective_time": 1001})),
        "objective_time:"
    ));
    assert!(has(
        &errors(json!({"objective_type": "race"})),
        "objective_type:"
    ));
}

// src: TETR.IO client ValidateOptions (clamp only when min or max is non-zero, floor for `integer`)
#[test]
fn values_are_normalised_like_the_client() {
    let r =
        import(json!({"nextcount": 9, "lockresets": 99, "garbagespeed": 0.5, "garbageare": 7.9}));
    assert_eq!(r.next_count, 6);
    assert_eq!(r.lock_resets, 30);
    assert_eq!(r.garbage.speed, 1);
    assert_eq!(r.garbage.entry_are, 7);
    // stock: min 0 / max 10, not integer: 2.5 cannot be held
    assert!(has(
        &errors(json!({"stock": 2.5})),
        "stock: 2.5 is not supported"
    ));
    assert_eq!(import(json!({"nextcount": 0})).next_count, 1);
    // strict range: gameid
    assert!(has(
        &errors(json!({"gameid": 9000})),
        "gameid: 9000 is out of range"
    ));
}

#[test]
fn shielded_false_is_zero() {
    import(json!({"shielded": false}));
    import(json!({"shielded": 0}));
    assert!(has(&errors(json!({"shielded": 3})), "shielded:"));
}

#[test]
fn room_handling() {
    let r = import(json!({"room_handling": true, "room_handling_das": 6, "room_handling_arr": 0}));
    assert_eq!(
        r.handling,
        Some(tb_engine::config::Handling {
            das: 6.0,
            arr: 0.0,
            sdf: 6.0
        })
    );
    assert_eq!(import(json!({"room_handling_das": 6})).handling, None);
}

#[test]
fn problems_are_reported_by_name() {
    let e = errors(
        json!({"frobnicate": 1, "allow180": "yes", "kickset": "SRS-Z", "version": 18,
        "can_undo": true, "TEMP_zenith_rng": true, "usebombs": true, "survivalmode": "messy", "boardbuffer": 30,
        "mission_type": "mission_zen"}),
    );
    for prefix in [
        "frobnicate: unknown option",
        "allow180: \"yes\" has the wrong type",
        "kickset: \"SRS-Z\" is not supported",
        "version: 18 is not supported",
        "can_undo: true is not supported",
        "TEMP_zenith_rng: true is not supported",
        "garbage.bombs: true is not supported",
        "survivalmode: \"messy\" is not supported",
        "boardbuffer: 30 is not supported",
        "mission_type: \"mission_zen\" is not supported",
    ] {
        assert!(has(&e, prefix), "{prefix} missing from {e:?}");
    }
    assert_eq!(e.len(), 10, "{e:?}");
    assert!(has(&errors(json!([])), "options: [] is not an object"));
    // options of a feature that is off, and deprecated options, are accepted
    import(
        json!({"no_szo": false, "survival_cap": 9, "garbagequadbonus": true, "zenith_mods": []}),
    );
    assert!(import(json!({"no_szo": true})).no_szo);
}

/// The option set a Quick Play server sends for a run without mods (NOTES.md §2.9).
fn quick_play_options() -> Value {
    json!({
        "version": 19, "seed": 7, "gameid": 5, "mission_type": "mission_versus", "zenith": true, "zenith_mods": [],
        "bagtype": "zenith", "spinbonuses": "all-mini+", "allow180": true, "b2bcharging": true,
        "allclear_garbage": 3, "allclear_b2b": 2, "allclear_b2b_dupes": false, "openerphase": 14,
        "roundmode": "rng", "passthrough": "full", "garbageentry": "continuous", "garbagecapmax": 8,
        "gincrease": 0.0005, "garbagemargin": 720000000, "hasgarbage": true, "messiness_change": 0.1,
        "messiness_inner": 0.04, "messiness_nosame": true, "nolockout": true, "manual_allowed": false,
        "noextrawidth": true, "TEMP_zenith_grace": "[0, 3.8, 3.0, 2.3, 1.7, 1.2, 0.8, 0.5, 0.5, 0.5, 0.2]",
    })
}

// src: NOTES.md §2.9 (the server's option set); TETR.IO client OptionsList zenith*, SetOptions (TEMP_zenith_grace)
#[test]
fn quick_play_options_are_the_quick_play_preset() {
    assert_eq!(
        import(quick_play_options()),
        RuleConfig {
            name: "tetrio".to_string(),
            ..tb_engine::presets::preset("quick-play").unwrap()
        }
    );
    // the options Quick Play recomputes per floor do not act: other values import as the preset's
    let mut o = quick_play_options();
    for (k, v) in [
        ("messiness_change", json!(0.5)),
        ("messiness_inner", json!(0.3)),
        ("messiness_center", json!(true)),
        ("garbagefavor", json!(20)),
        ("garbagephase", json!(40)),
    ] {
        o[k] = v;
    }
    assert_eq!(
        import(o),
        RuleConfig {
            name: "tetrio".to_string(),
            ..tb_engine::presets::preset("quick-play").unwrap()
        }
    );
}

// src: TETR.IO client OptionsList (`zenith_mods`, the `zenith_<mod>` flags the client tests), NOTES.md §2.9 (the mods'
// option changes arrive as options)
#[test]
fn quick_play_mods() {
    let mut o = quick_play_options();
    o["zenith_mods"] = json!(["expert", "volatile", "nohold"]);
    o["zenith_expert"] = true.into();
    o["zenith_volatile"] = true.into();
    o["receivemultiplier"] = 2.into();
    o["cancelmultiplier"] = 2.into();
    o["display_hold"] = false.into();
    let r = import(o.clone());
    assert_eq!(r.mode, Mode::QuickPlay);
    assert_eq!(
        r.mods,
        [ZenithMod::Expert, ZenithMod::Volatile, ZenithMod::NoHold]
    );
    // the options as sent: Expert's instant entry is not re-derived (this object keeps "continuous")
    assert_eq!(r.garbage.entry, GarbageEntry::Continuous);
    assert_eq!(
        (
            r.garbage.receive_multiplier,
            r.garbage.cancel_multiplier,
            r.hold
        ),
        (2.0, 2.0, false)
    );

    // every flag must agree with the list
    let mut bad = o.clone();
    bad["zenith_volatile"] = false.into();
    bad["zenith_messy"] = true.into();
    let e = errors(bad);
    assert!(
        has(&e, "zenith_volatile: false does not match zenith_mods"),
        "{e:?}"
    );
    assert!(
        has(&e, "zenith_messy: true does not match zenith_mods"),
        "{e:?}"
    );
    assert_eq!(e.len(), 2, "{e:?}");

    // Duo and Duo reversed are refused (validate); a reversed mod's flag is not checked (every other reversed mod is
    // implemented: All-Spin reversed arrives with `zenith_allspin: true`)
    let mut rev = quick_play_options();
    rev["zenith_mods"] = json!(["duo_reversed"]);
    let e = errors(rev);
    assert!(has(&e, "mods[0]: DuoReversed is not supported"), "{e:?}");
    assert_eq!(e.len(), 1, "{e:?}");
    let mut warlock = quick_play_options();
    warlock["zenith_mods"] = json!(["allspin_reversed"]);
    warlock["zenith_allspin"] = true.into();
    assert!(import(warlock).zenith_allspin());
    let mut tyrant = quick_play_options();
    tyrant["zenith_mods"] = json!(["expert_reversed"]);
    tyrant["zenith_expert"] = true.into();
    let r = RuleConfig::from_tetrio_options(&tyrant).unwrap();
    assert!(r.zenith_expert() && r.reversed());
    let mut duo = quick_play_options();
    duo["zenith_mods"] = json!(["duo"]);
    duo["zenith_duo"] = true.into();
    duo["zenith_ally"] = json!([1, 2]);
    let e = errors(duo);
    assert!(has(&e, "mods[0]: Duo is not supported"), "{e:?}");
    assert!(has(&e, "zenith_ally: [1,2] is not supported"), "{e:?}");

    let mut unknown = quick_play_options();
    unknown["zenith_mods"] = json!(["snowball"]);
    assert!(has(
        &errors(unknown),
        "zenith_mods: \"snowball\" is not a Quick Play mod"
    ));
}

// src: TETR.IO client SetOptions (`TEMP_zenith_grace && (_targetingGrace = JSON.parse(…))`, else the built-in
// table), PopulateBag "zenith" (`cancelstreak`, grown in every mode)
#[test]
fn quick_play_grace_table_and_bag() {
    for grace in ["", "[0, 4.8, 3.9, 2.1, 1.4, 1.3, 0.9, 0.6, 0.4, 0.3, 0.2]"] {
        let mut o = quick_play_options();
        o["TEMP_zenith_grace"] = grace.into();
        assert!(has(&errors(o), "TEMP_zenith_grace:"), "{grace}");
    }
    // without zenith the grace table has no effect; the zenith bag needs the Quick Play sickness
    let e = errors(json!({"bagtype": "zenith", "TEMP_zenith_grace": "[1]"}));
    assert!(
        has(
            &e,
            "bag: \"zenith\" is only allowed with mode \"quickplay\""
        ),
        "{e:?}"
    );
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(has(
        &errors(json!({"zenith_mods": ["messy"], "zenith_messy": true})),
        "mods: only allowed with mode \"quickplay\""
    ));
}

#[test]
fn b2b_charging_all_clear_charge_threshold() {
    let r = import(json!({"b2bcharging": true, "b2bcharge_at": 5, "b2bcharge_base": 2}));
    assert_eq!(r.b2b_charging, Some(B2bCharging { at: 5, base: 2 }));
    import(json!({"allclear_charges": true}));
    assert!(has(
        &errors(json!({"allclear_charges": true, "b2bcharge_at": 5})),
        "b2bcharge_at: 5 is not supported"
    ));
}

// src: TETR.IO client SetOptions handling normalisation
#[test]
fn handling_import() {
    let h = Handling::from_tetrio_options(&json!({"version": OPTIONS_VERSION, "handling": {
        "das": 7.5, "arr": 0, "sdf": 41, "safelock": false, "cancel": true, "may20g": false,
        "irs": "hold", "ihs": "off"}}))
    .unwrap();
    assert_eq!((h.das, h.arr, h.sdf, h.dcd), (7.5, 0.0, 41.0, 0.0));
    assert!(!h.safelock && h.cancel && !h.may20g);
    assert_eq!((h.irs, h.ihs), (InitialMode::Hold, InitialMode::Off));

    // defaults of the optional keys; dcd falsy = 0; unknown irs = tap
    let h = Handling::from_tetrio_options(&json!({"handling": {"das": 10, "arr": 2, "sdf": 6,
        "dcd": null, "irs": "both"}}))
    .unwrap();
    assert_eq!(h.dcd, 0.0);
    assert!(h.safelock && !h.cancel && h.may20g);
    assert_eq!((h.irs, h.ihs), (InitialMode::Tap, InitialMode::Tap));

    // before version 12 there is no safelock; before 18 soft drop may always reach 20G
    let h = Handling::from_tetrio_options(&json!({"version": 11, "handling": {"das": 10, "arr": 2,
        "sdf": 6, "dcd": 1, "safelock": true, "may20g": false}}))
    .unwrap();
    assert_eq!(h.dcd, 1.0);
    assert!(!h.safelock && h.may20g);

    let e = Handling::from_tetrio_options(&json!({"handling": {"arr": 2}})).unwrap_err();
    assert!(has(&e, "handling: no das"), "{e:?}");
    let e = Handling::from_tetrio_options(&json!({"handling": {"das": 10, "arr": "x", "sdf": 6,
        "turbo": 1}}))
    .unwrap_err();
    assert!(has(&e, "handling.arr: \"x\" is not a number"), "{e:?}");
    assert!(has(&e, "handling.turbo: unknown handling option"), "{e:?}");
}

// A starting map fills the bottom of the board, its first row highest: `_` empty, `#` a garbage cell (the row becomes a
// garbage row, wherever it is), a piece letter that piece's colour; whitespace is dropped and letters are lowercased.
// Queue / hold parts (`?`), perma cells (`@`), other characters, a length that is not a multiple of the width and a
// map taller than the board are refused by name.
// src: TETR.IO client LoadMap (`n.replace(/[\s\n\r]/g, "").toLowerCase().split("?")`, `a = T − n.length / W`, row
// `a + floor(s / W)`, `"_" ⇒ null, "#" ⇒ "gb", "@" ⇒ "gbd"`, otherwise the letter), game init (`options.map &&
// bm.LoadMap(options.map)`), RowHasGarbage
#[test]
fn starting_map() {
    use std::sync::Arc;
    use tb_engine::game::{Game, GARBAGE_KIND};
    let map = "##_####### \n __________\nZLOSIJt___";
    let r = import(json!({ "map": map }));
    assert_eq!(r.map, map);
    let g = Game::new(Arc::new(r), 1);
    let b = g.board();
    assert_eq!((b.row(0), b.row(1), b.row(2)), (0x7f, 0, 0x3ff & !(1 << 2)));
    assert_eq!(
        (b.garbage_mask(), b.garbage_rows(), b.stack_height()),
        (0b100, 1, 3)
    );
    let kinds: Vec<u8> = (0..10).map(|x| g.cell_kind(x, 0)).collect();
    assert_eq!(kinds, [1, 2, 3, 4, 5, 6, 7, 0, 0, 0]);
    assert_eq!((g.cell_kind(0, 2), g.cell_kind(2, 2)), (GARBAGE_KIND, 0));

    for (bad, prefix) in [
        (
            "##########?zl",
            "map: the queue and hold parts (\"?\") are not supported",
        ),
        (
            "@@@@@@@@@_",
            "map: '@' (a perma garbage cell) is not supported",
        ),
        ("#########x", "map: 'x' is not a map cell"),
        // (`Piece::from_char` reads '5' as the I5, which is no colour)
        ("#########5", "map: '5' is not a map cell"),
        (
            "#########",
            "map: 9 cells is not a multiple of the board width 10",
        ),
    ] {
        let e = errors(json!({ "map": bad }));
        assert!(has(&e, prefix), "{bad}: {e:?}");
    }
    let tall = "_________#".repeat(41);
    assert!(has(
        &errors(json!({ "map": tall })),
        "map: 41 rows do not fit the board (allowed: up to 40)"
    ));
}
