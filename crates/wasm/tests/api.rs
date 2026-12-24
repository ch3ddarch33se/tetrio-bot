//! Every op of the JSON API: happy paths, hostile requests, every preset and every legal board size played with
//! scripted keys, determinism, the panic path and the snapshot's shape.

#[path = "script/mod.rs"]
mod script;

use std::collections::BTreeSet;

use serde_json::{json, Value};
use tb_engine::config::{
    BagType, ComboTable, GarbageBlocking, GarbageEntry, KickSet, Mode, Objective, Passthrough,
    Rounding, SpinRule, TargetBonus, ZenGravity, ZenithMod,
};
use tb_engine::presets::{preset, preset_names};
use tb_engine::realtime::{Controls, InitialMode, Key};
use tb_engine::versus::{Strategy, MAX_PLAYERS};
use tb_engine::{Piece, RuleConfig, BUFFER_ROWS, MAX_ROWS, MAX_WIDTH};
use tb_wasm::Api;

use script::Planner;

fn raw(api: &mut Api, req: &str) -> Value {
    serde_json::from_str(&api.call(req.as_bytes())).expect("every response is JSON")
}

fn ok(api: &mut Api, req: Value) -> Value {
    let v = raw(api, &req.to_string());
    assert_eq!(v["ok"], true, "{req}: {v}");
    v
}

fn err(api: &mut Api, req: &str) -> String {
    let v = raw(api, req);
    assert_eq!(v["ok"], false, "{req}: {v}");
    assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
    v["error"].as_str().unwrap().to_string()
}

/// The preset names as the `info` op lists them (every per-preset loop runs over this list).
fn info_presets() -> Vec<String> {
    let v = ok(&mut Api::new(), json!({"op": "info"}));
    let names: Vec<String> = serde_json::from_value(v["presets"].clone()).unwrap();
    assert!(names.iter().any(|n| n == "quick-play"), "{names:?}");
    names
}

fn seats(n: usize) -> Value {
    json!(vec![json!({"kind": "human"}); n])
}

fn names<T: serde::Serialize>(values: impl IntoIterator<Item = T>) -> Value {
    json!(values
        .into_iter()
        .map(|v| serde_json::to_value(v).unwrap())
        .collect::<Vec<_>>())
}

#[test]
fn info_lists_come_from_the_engine_serde_names() {
    let mut api = Api::new();
    let info = ok(&mut api, json!({"op": "info"}));
    assert_eq!(info["presets"], json!(preset_names()));
    assert_eq!(info["features"], json!(["import_tetrio"]));
    assert_eq!(info["max_players"], MAX_PLAYERS);
    let e = &info["enums"];
    // Every listed name parses back; the lists equal the serialized values where the engine enumerates them.
    assert_eq!(
        e["kicksets"],
        names(KickSet::ALL),
        "the TETR-X alias is not listed"
    );
    assert_eq!(e["spin_rules"], names(SpinRule::ALL));
    assert_eq!(e["keys"], names(Key::ALL));
    fn parses<T: serde::de::DeserializeOwned>(list: &Value) -> usize {
        let list = list.as_array().unwrap();
        for n in list {
            let unit = serde_json::from_value::<T>(n.clone()).is_ok();
            let other = serde_json::from_value::<T>(json!({ n.as_str().unwrap(): 1 })).is_ok()
                || serde_json::from_value::<T>(json!({ n.as_str().unwrap(): {"frames": 1} }))
                    .is_ok();
            assert!(unit || other, "{n}");
        }
        list.len()
    }
    assert_eq!(parses::<BagType>(&e["bag_types"]), 9);
    assert_eq!(parses::<ComboTable>(&e["combo_tables"]), 4);
    assert_eq!(parses::<GarbageBlocking>(&e["blocking_modes"]), 3);
    assert_eq!(parses::<Passthrough>(&e["passthrough_modes"]), 4);
    assert_eq!(parses::<Rounding>(&e["rounding_modes"]), 2);
    assert_eq!(parses::<GarbageEntry>(&e["entry_modes"]), 3);
    assert_eq!(parses::<TargetBonus>(&e["target_bonus_modes"]), 3);
    assert_eq!(parses::<Mode>(&e["modes"]), 4);
    assert_eq!(parses::<InitialMode>(&e["initial_modes"]), 3);
    assert_eq!(parses::<Objective>(&e["objective_kinds"]), 3);
    assert_eq!(parses::<ZenGravity>(&e["zen_gravity_modes"]), 6);
    assert_eq!(parses::<Strategy>(&e["strategies"]), 5);
    assert_eq!(
        e["strategies"],
        json!(["even", "elims", "random", "payback", "manual"])
    );
    assert_eq!(e["seat_kinds"], json!(["human", "bot"]));
    assert_eq!(parses::<Piece>(&e["pieces"]), 8);
    assert_eq!(
        e["pieces"],
        json!(["Z", "L", "O", "S", "I", "J", "T", "I5"])
    );
    // Quick Play mods: the implemented ones only (all 16 but Duo and Duo reversed), in the engine's serde names,
    // and which of them are reversed.
    assert_eq!(e["zenith_mods"], names(ZenithMod::IMPLEMENTED));
    assert_eq!(parses::<ZenithMod>(&e["zenith_mods"]), 16);
    assert_eq!(
        e["zenith_mods"],
        json!([
            "expert",
            "nohold",
            "messy",
            "gravity",
            "volatile",
            "doublehole",
            "invisible",
            "allspin",
            "invisible_reversed",
            "gravity_reversed",
            "expert_reversed",
            "volatile_reversed",
            "nohold_reversed",
            "allspin_reversed",
            "messy_reversed",
            "doublehole_reversed"
        ])
    );
    assert_eq!(
        e["reversed_mods"],
        names(
            ZenithMod::IMPLEMENTED
                .into_iter()
                .filter(|m| m.is_reversed())
        )
    );
    assert_eq!(e["reversed_mods"].as_array().unwrap().len(), 8);
    for m in e["reversed_mods"].as_array().unwrap() {
        assert!(m.as_str().unwrap().ends_with("_reversed"), "{m}");
    }
    assert!(e["modes"].as_array().unwrap().contains(&json!("quickplay")));
}

/// `info.pieces`: the spawn cells of every piece (the I5 included) under every kickset, as the engine has them.
#[test]
fn info_pieces_are_the_engine_spawn_shapes() {
    let info = ok(&mut Api::new(), json!({"op": "info"}));
    let pieces = info["pieces"].as_array().unwrap();
    assert_eq!(
        pieces
            .iter()
            .map(|p| p["piece"].clone())
            .collect::<Vec<_>>(),
        info["enums"]["pieces"].as_array().unwrap().clone()
    );
    for p in pieces {
        let piece: Piece = serde_json::from_value(p["piece"].clone()).unwrap();
        let color = if piece == Piece::I5 { Piece::I } else { piece };
        assert_eq!(p["color"], names([color])[0]);
        let spawn = p["spawn"].as_object().unwrap();
        assert_eq!(spawn.len(), KickSet::ALL.len());
        for k in KickSet::ALL {
            let rules = RuleConfig {
                kickset: k,
                ..RuleConfig::default()
            };
            let s = tb_engine::piece::spawn_state(&rules, piece);
            let cells: Vec<i8> = tb_engine::piece::cells(k, piece, s.rot)
                .iter()
                .flat_map(|&(x, y)| [x, y])
                .collect();
            let name = names([k])[0].as_str().unwrap().to_string();
            assert_eq!(spawn[&name], json!(cells), "{piece:?} {name}");
            assert_eq!(cells.len(), 2 * piece.cell_count());
        }
    }
    // the I5 spawns flat, five cells in a row
    let i5 = &pieces[7]["spawn"]["SRS+"];
    let ys: BTreeSet<i64> = i5
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .step_by(2)
        .map(|v| v.as_i64().unwrap())
        .collect();
    assert_eq!((i5.as_array().unwrap().len(), ys.len()), (10, 1), "{i5}");
}

#[test]
fn presets_rules_validation_and_import() {
    let mut api = Api::new();
    for name in info_presets() {
        let v = ok(&mut api, json!({"op": "preset", "name": name}));
        assert_eq!(
            v["rules"],
            serde_json::to_value(preset(&name).unwrap()).unwrap()
        );
        let v = ok(
            &mut api,
            json!({"op": "validate_rules", "rules": v["rules"]}),
        );
        assert_eq!(v["errors"], json!([]), "{name}");
    }
    assert!(err(&mut api, r#"{"op":"preset","name":"nope"}"#)
        .starts_with("unknown preset \"nope\" (allowed: custom, "));
    // the rules as the engine reads them: a partial object is filled in with the defaults
    let read = ok(
        &mut api,
        json!({"op": "validate_rules", "rules": {"board_width": 6}}),
    );
    assert_eq!(read["errors"], json!([]));
    let expect = RuleConfig {
        board_width: 6,
        ..RuleConfig::default()
    };
    assert_eq!(read["rules"], serde_json::to_value(expect).unwrap());
    // objects only: an array (serde's sequence form of a struct) is refused, at any depth
    for (rules, msg) in [
        (json!([]), "invalid type: sequence, expected an object"),
        (
            json!({"garbage": []}),
            "garbage: invalid type: sequence, expected an object",
        ),
        (
            json!({"garbage": {"cap": []}}),
            "garbage.cap: invalid type: sequence, expected an object",
        ),
    ] {
        let v = ok(&mut api, json!({"op": "validate_rules", "rules": rules}));
        assert_eq!(v["errors"], json!([msg]), "{rules}");
        assert_eq!(v["rules"], Value::Null);
        let e = err(
            &mut api,
            &json!({"op": "match_new", "rules": rules, "seed": 1, "seats": seats(1)}).to_string(),
        );
        let at = if msg.starts_with("invalid") {
            ": "
        } else {
            "."
        };
        assert_eq!(e, format!("rules{at}{msg}"));
    }
    assert_eq!(
        err(
            &mut api,
            &json!({"op": "match_new", "rules": {}, "seed": 1, "seats": [{"kind": "human", "handling": []}]})
                .to_string()
        ),
        "seats[0].handling: invalid type: sequence, expected an object"
    );
    let errors = |api: &mut Api, rules: Value| {
        ok(api, json!({"op": "validate_rules", "rules": rules}))["errors"].clone()
    };
    assert_eq!(
        errors(&mut api, json!({"board_width": 30, "next_count": 0})),
        json!([
            "board_width: 30 is out of range (allowed: 4..=24)",
            "next_count: 0 is out of range (allowed: 1..=6)"
        ])
    );
    assert_eq!(
        errors(&mut api, json!({"garbage": {"multiplier": {"base": "x"}}})),
        json!(["garbage.multiplier.base: invalid type: string \"x\", expected f64"])
    );
    assert_eq!(
        errors(&mut api, json!({"kickset": "SRS++"}))[0],
        "kickset: unknown variant `SRS++`, expected one of `SRS`, `SRS+`, `SRS-X`, `TETR-X`, `TETRA-X`, `NRS`, `ARS`, `ASC`, `none`"
    );
    assert!(errors(&mut api, json!({"garbage": {"nope": 1}}))[0]
        .as_str()
        .unwrap()
        .starts_with("garbage.nope: unknown field `nope`, expected one of `enabled`"));
    assert_eq!(
        errors(&mut api, json!({"objective": {"timed": {"frames": -5}}})),
        json!(["objective.timed.frames: invalid value: integer `-5`, expected u32"])
    );
    assert_eq!(
        errors(&mut api, json!(7)),
        json!(["invalid type: integer `7`, expected struct RuleConfig"])
    );
    // Partial objects take the defaults (the engine's serde: `#[serde(default)]`).
    assert_eq!(errors(&mut api, json!({})), json!([]));

    let v = ok(
        &mut api,
        json!({"op": "import_tetrio", "options": {"boardwidth": 8, "garbagespeed": 30}}),
    );
    let expected =
        RuleConfig::from_tetrio_options(&json!({"boardwidth": 8, "garbagespeed": 30})).unwrap();
    assert_eq!(v["rules"], serde_json::to_value(expected).unwrap());
    assert_eq!(v["errors"], json!([]));
    let v = ok(
        &mut api,
        json!({"op": "import_tetrio", "options": {"nonsense": 1}}),
    );
    assert_eq!(v["rules"], Value::Null);
    assert_eq!(v["errors"], json!(["nonsense: unknown option"]));
    let v = ok(&mut api, json!({"op": "import_tetrio", "options": [1]}));
    assert_eq!(v["errors"].as_array().unwrap().len(), 1);
    // The importer's own messages (an incomplete Quick Play option set is refused).
    let options = json!({"zenith_mods": ["expert"]});
    let v = ok(&mut api, json!({"op": "import_tetrio", "options": options}));
    assert_eq!(v["rules"], Value::Null);
    assert_eq!(
        v["errors"],
        json!(RuleConfig::from_tetrio_options(&options).unwrap_err())
    );
}

/// `rules.map`: imported from TETR.IO, validated by the engine, round-tripped unchanged, loaded at the bottom of
/// every board at frame 0.
#[test]
fn starting_maps_round_trip_and_load() {
    let mut api = Api::new();
    let map = "I_____OO__ I____#OO## I#####_### I####_####";
    let v = ok(
        &mut api,
        json!({"op": "import_tetrio", "options": {"map": map}}),
    );
    assert_eq!(v["errors"], json!([]));
    assert_eq!(v["rules"]["map"], map);
    let rules: RuleConfig = serde_json::from_value(v["rules"].clone()).unwrap();
    assert_eq!(rules.map, map);
    let back: Value = serde_json::to_value(&rules).unwrap();
    assert_eq!(back, v["rules"]);
    let errors = |api: &mut Api, rules: Value| {
        ok(api, json!({"op": "validate_rules", "rules": rules}))["errors"].clone()
    };
    assert_eq!(errors(&mut api, v["rules"].clone()), json!([]));
    // the engine's messages, unchanged
    for bad in [
        "abc",
        "__________?TSZ",
        "@_________",
        "x_________",
        "5_________",
    ] {
        let r = RuleConfig {
            map: bad.to_string(),
            ..RuleConfig::default()
        };
        let e = errors(&mut api, json!(r));
        assert_eq!(e, json!(r.validate().unwrap_err()), "{bad}");
        assert!(e[0].as_str().unwrap().starts_with("map: "), "{e}");
    }
    let tall = RuleConfig {
        map: "#########_".repeat(100),
        ..RuleConfig::default()
    };
    let e = errors(&mut api, json!(tall));
    assert_eq!(e, json!(tall.validate().unwrap_err()));
    assert!(e[0]
        .as_str()
        .unwrap()
        .starts_with("map: 100 rows do not fit the board"));
    let e = err(
        &mut api,
        &json!({"op": "match_new", "rules": {"map": "abc"}, "seed": 1, "seats": seats(1)})
            .to_string(),
    );
    assert_eq!(
        e,
        "rules.map: 3 cells is not a multiple of the board width 10 (the client ignores such a map)"
    );
    // every seat starts from the map (rows bottom-up: the map's last row first)
    let v = ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 5, "seats": seats(2)}),
    );
    for s in v["snapshot"]["seats"].as_array().unwrap() {
        assert_eq!(
            s["board"].as_array().unwrap()[..5],
            json!([
                "IGGGG.GGGG",
                "IGGGGG.GGG",
                "I....GOOGG",
                "I.....OO..",
                ".........."
            ])
            .as_array()
            .unwrap()[..]
        );
    }
    check_snapshot(&v["snapshot"], &rules, 2);
}

#[test]
fn quick_play_mods_are_validated_and_applied_by_the_engine() {
    let mut api = Api::new();
    let qp = preset("quick-play").unwrap();
    let errors = |api: &mut Api, rules: &RuleConfig| {
        ok(api, json!({"op": "validate_rules", "rules": rules}))["errors"].clone()
    };
    let expected = |rules: &RuleConfig| json!(rules.validate().err().unwrap_or_default());
    let with = |mods: Value| {
        let mut r = serde_json::to_value(&qp).unwrap();
        r["mods"] = mods;
        serde_json::from_value::<RuleConfig>(r).unwrap()
    };
    // every implemented mod alone, and all the non-reversed ones together
    for m in ZenithMod::IMPLEMENTED {
        assert_eq!(errors(&mut api, &with(json!([m]))), json!([]), "{m:?}");
    }
    let plain: Vec<ZenithMod> = ZenithMod::IMPLEMENTED
        .into_iter()
        .filter(|m| !m.is_reversed())
        .collect();
    assert_eq!(errors(&mut api, &with(json!(plain))), json!([]));
    // the engine's messages: duplicates, reversed mods and Duo, mods outside Quick Play, Quick Play without "full"
    let cases = [
        with(json!(["expert", "messy", "expert"])),
        with(json!(["expert_reversed", "duo", "allspin_reversed"])),
        RuleConfig {
            mods: vec![ZenithMod::Volatile],
            ..preset("tetra-league-s2").unwrap()
        },
    ];
    for rules in &cases {
        let e = errors(&mut api, rules);
        assert_eq!(e, expected(rules));
        assert!(!e.as_array().unwrap().is_empty());
    }
    assert_eq!(
        errors(&mut api, &cases[0]),
        json!(["mods[2]: Expert is listed twice (allowed: each mod once)"])
    );
    assert_eq!(
        errors(&mut api, &cases[1]),
        json!([
            "mods[0]: ExpertReversed is played alone (allowed: a reversed mod as the only mod)",
            "mods[1]: Duo is not supported (allowed: every mod but duo and duo_reversed; Duo, which pairs two players, is not implemented)",
            "mods[2]: AllSpinReversed is played alone (allowed: a reversed mod as the only mod)"
        ])
    );
    // a reversed mod alone is fine; the zenith bag outside Quick Play is refused
    for m in ZenithMod::IMPLEMENTED
        .into_iter()
        .filter(|m| m.is_reversed())
    {
        let r = tb_engine::zenith::with_mods(qp.clone(), &[m]);
        assert_eq!(errors(&mut api, &r), json!([]), "{m:?}");
    }
    let zenith_bag = RuleConfig {
        bag: BagType::Zenith,
        ..preset("tetra-league-s2").unwrap()
    };
    assert_eq!(
        errors(&mut api, &zenith_bag),
        json!(zenith_bag.validate().unwrap_err())
    );
    assert!(errors(&mut api, &zenith_bag)[0]
        .as_str()
        .unwrap()
        .starts_with("bag: \"zenith\" is only allowed with mode \"quickplay\""));
    assert_eq!(
        errors(&mut api, &cases[2]),
        json!(["mods: only allowed with mode \"quickplay\""])
    );
    let mut zero = qp.clone();
    zero.garbage.passthrough = Passthrough::Zero;
    assert_eq!(errors(&mut api, &zero), expected(&zero));
    assert!(errors(&mut api, &zero)[0]
        .as_str()
        .unwrap()
        .starts_with("garbage.passthrough: mode \"quickplay\" requires \"full\""));
    // shape errors name the path
    assert_eq!(
        ok(&mut api, json!({"op": "validate_rules", "rules": {"mods": ["fast"]}}))["errors"][0],
        "mods[0]: unknown variant `fast`, expected one of `expert`, `nohold`, `messy`, `gravity`, `volatile`, `doublehole`, `invisible`, `allspin`, `duo`, `expert_reversed`, `nohold_reversed`, `messy_reversed`, `gravity_reversed`, `volatile_reversed`, `doublehole_reversed`, `invisible_reversed`, `allspin_reversed`, `duo_reversed`"
    );
    // match_new refuses them the same way
    let e = err(
        &mut api,
        &json!({"op": "match_new", "rules": cases[0], "seed": 1, "seats": seats(2)}).to_string(),
    );
    assert_eq!(
        e,
        "rules.mods[2]: Expert is listed twice (allowed: each mod once)"
    );

    // with_mods: the engine's zenith::with_mods (mods plus the options they change)
    let mods = [ZenithMod::NoHold, ZenithMod::Expert, ZenithMod::Volatile];
    let v = ok(
        &mut api,
        json!({"op": "with_mods", "rules": qp, "mods": mods}),
    );
    let applied = tb_engine::zenith::with_mods(qp.clone(), &mods);
    assert_eq!(v["rules"], serde_json::to_value(&applied).unwrap());
    assert_eq!(v["rules"]["mods"], json!(["nohold", "expert", "volatile"]));
    assert_eq!(v["rules"]["hold"], false);
    assert_eq!(v["rules"]["garbage"]["entry"], "instant");
    assert_eq!(v["rules"]["garbage"]["receive_multiplier"], 2.0);
    assert_eq!(
        err(
            &mut api,
            &json!({"op": "with_mods", "rules": qp, "mods": ["nope"]}).to_string()
        ),
        "mods[0]: unknown variant `nope`, expected one of `expert`, `nohold`, `messy`, `gravity`, `volatile`, `doublehole`, `invisible`, `allspin`, `duo`, `expert_reversed`, `nohold_reversed`, `messy_reversed`, `gravity_reversed`, `volatile_reversed`, `doublehole_reversed`, `invisible_reversed`, `allspin_reversed`, `duo_reversed`"
    );
    assert_eq!(
        err(
            &mut api,
            &json!({"op": "with_mods", "rules": {"board_width": "x"}, "mods": []}).to_string()
        ),
        "rules.board_width: invalid type: string \"x\", expected u8"
    );
    assert_eq!(
        err(&mut api, r#"{"op":"with_mods","rules":{}}"#),
        "invalid request: missing field `mods`"
    );
}

#[test]
fn controls() {
    let mut api = Api::new();
    let v = ok(&mut api, json!({"op": "default_controls"}));
    assert_eq!(
        v["controls"],
        serde_json::to_value(Controls::default()).unwrap()
    );
    let check = |api: &mut Api, c: Value| {
        ok(api, json!({"op": "validate_controls", "controls": c}))["errors"].clone()
    };
    assert_eq!(check(&mut api, v["controls"].clone()), json!([]));
    assert_eq!(
        check(&mut api, json!({"handling": {"das": 25}})),
        json!(["handling.das: 25 is out of range (allowed: 1..=20)"])
    );
    assert_eq!(
        check(&mut api, json!({"keys": {"moveLeft": [3]}})),
        json!(["keys.moveLeft[0]: invalid type: integer `3`, expected a string"])
    );
    assert_eq!(
        check(&mut api, json!({"handling": {"irs": "always"}})),
        json!(["handling.irs: unknown variant `always`, expected one of `off`, `hold`, `tap`"])
    );
    let mut dup = v["controls"].clone();
    dup["keys"]["hold"] = json!(["Space"]);
    assert_eq!(
        check(&mut api, dup),
        json!(["keys.hold: \"Space\" is already bound to hardDrop (allowed: each key code once)"])
    );
    // names that are not KeyboardEvent.code values could never be pressed
    let mut typo = v["controls"].clone();
    typo["keys"]["moveLeft"] = json!(["Arrowleft", "not a key"]);
    let unknown = |code: &str| {
        format!(
            "keys.moveLeft: \"{code}\" is not a key code (allowed: KeyboardEvent.code names such as ArrowLeft, \
             KeyZ, Digit1, Space, ShiftLeft)"
        )
    };
    assert_eq!(
        check(&mut api, typo),
        json!([unknown("Arrowleft"), unknown("not a key")])
    );
    // a configuration is made of objects: serde's sequence form of a struct is refused
    assert_eq!(
        check(&mut api, json!([])),
        json!(["invalid type: sequence, expected an object"])
    );
    assert_eq!(
        check(&mut api, json!({"handling": []})),
        json!(["handling: invalid type: sequence, expected an object"])
    );
    // the controls as the engine reads them: missing fields are the defaults
    let read = ok(
        &mut api,
        json!({"op": "validate_controls", "controls": {"handling": {"das": 12}}}),
    );
    let mut expect = Controls::default();
    expect.handling.das = 12.0;
    assert_eq!(read["controls"], serde_json::to_value(expect).unwrap());
    let bad = ok(&mut api, json!({"op": "validate_controls", "controls": []}));
    assert_eq!(bad["controls"], Value::Null);
}

#[test]
fn hostile_requests_are_errors_and_change_nothing() {
    let mut api = Api::new();
    assert_eq!(
        api.call(b""),
        r#"{"ok":false,"error":"invalid JSON: EOF while parsing a value at line 1 column 0"}"#
    );
    assert!(err(&mut api, "{\"op\":").starts_with("invalid JSON: "));
    assert!(raw(&mut api, "x").is_object());
    let bytes = api.call(&[b'"', 0xff, b'"']);
    assert!(
        bytes.starts_with(r#"{"ok":false,"error":"invalid JSON: invalid unicode"#),
        "{bytes}"
    );
    assert_eq!(
        err(&mut api, r#"{"x":1}"#),
        "invalid request: missing field `op`"
    );
    assert!(err(&mut api, r#"{"op":"jump"}"#)
        .starts_with("invalid request: unknown variant `jump`, expected one of `info`"));
    assert_eq!(
        err(&mut api, r#"{"op":"info","x":1}"#),
        "invalid request: unknown field `x`, there are no fields"
    );
    assert_eq!(
        err(&mut api, r#"{"op":7}"#),
        "invalid request: invalid type: integer `7`, expected variant identifier"
    );
    assert_eq!(
        err(&mut api, r#"[]"#),
        "invalid request: missing field `op`"
    );
    assert_eq!(
        err(&mut api, r#"{"op":"snapshot"}"#),
        "no match (call match_new first)"
    );
    assert_eq!(
        err(&mut api, r#"{"op":"match_tick"}"#),
        "no match (call match_new first)"
    );
    let new = |rules: Value, seats: Value| {
        json!({"op": "match_new", "rules": rules, "seed": 1, "seats": seats}).to_string()
    };
    assert_eq!(
        err(&mut api, &new(json!({}), seats(0))),
        "seats: 0 seats (allowed: 1..=99)"
    );
    assert_eq!(
        err(&mut api, &new(json!({}), seats(100))),
        "seats: 100 seats (allowed: 1..=99)"
    );
    assert_eq!(
        err(
            &mut api,
            &new(json!({}), json!([{"kind": "human"}, {"kind": "robot"}]))
        ),
        "seats[1].kind: unknown variant `robot`, expected `human` or `bot`"
    );
    assert_eq!(
        err(
            &mut api,
            &new(json!({}), json!([{"kind": "human", "skill": "x"}]))
        ),
        "seats[0].skill: unknown field `skill`, expected one of `kind`, `handling`, `name`, `profile`, `weights`, `pps`"
    );
    assert_eq!(
        err(
            &mut api,
            &new(
                json!({}),
                json!([{"kind": "human", "handling": {"das": "x"}}])
            )
        ),
        "seats[0].handling.das: invalid type: string \"x\", expected f64"
    );
    assert_eq!(
        err(&mut api, &new(json!({"board_width": 3, "garbage": {"speed": 0}}), seats(1))),
        "rules.board_width: 3 is out of range (allowed: 4..=24); rules.garbage.speed: 0 is out of range (allowed: 1..=65535)"
    );
    assert_eq!(
        err(&mut api, &new(json!({"garbage": {"entry": "sometimes"}}), seats(1))),
        "rules.garbage.entry: unknown variant `sometimes`, expected one of `instant`, `continuous`, `delayed`"
    );
    assert_eq!(
        err(
            &mut api,
            r#"{"op":"match_new","rules":{},"seed":-1,"seats":[{"kind":"human"}]}"#
        ),
        "invalid request: invalid value: integer `-1`, expected u32"
    );

    // A failed match_new keeps the current match; a failed match_tick changes nothing.
    let rules = preset("tetra-league-s2").unwrap();
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 3, "seats": seats(2)}),
    );
    err(&mut api, &new(json!({"board_width": 99}), seats(1)));
    let before = api.call(br#"{"op":"snapshot"}"#);
    for (req, msg) in [
        (json!({"inputs": [{"seat": 2}]}), "inputs[0].seat: 2 is out of range (allowed: 0..=1)"),
        (json!({"inputs": [{"seat": 0}, {"seat": 0}]}), "inputs[1].seat: seat 0 appears twice"),
        (
            json!({"inputs": [{"seat": 1, "events": [{"key": "hardDrop", "down": true, "subframe": 1.0}]}]}),
            "inputs[0].events[0].subframe: 1 is out of range (allowed: 0 <= subframe < 1)",
        ),
        (
            json!({"inputs": [{"seat": 1, "events": [{"key": "hardDrop", "down": true, "subframe": -0.5}]}]}),
            "inputs[0].events[0].subframe: -0.5 is out of range (allowed: 0 <= subframe < 1)",
        ),
        (
            json!({"inputs": [{"seat": 0, "events": [{"key": "hardDrop", "down": "yes", "subframe": 0}]}]}),
            "inputs[0].events[0].down: invalid type: string \"yes\", expected a boolean",
        ),
        (json!({"inputs": {"seat": 0}}), "invalid request: invalid type: map, expected a sequence"),
        (json!({"strategy": [{"seat": 5, "strategy": "even"}]}), "strategy[0].seat: 5 is out of range (allowed: 0..=1)"),
        (
            json!({"strategy": [{"seat": 0, "strategy": "kind"}]}),
            "strategy[0].strategy: unknown variant `kind`, expected one of `even`, `elims`, `random`, `payback`, `manual`",
        ),
        (json!({"keys": []}), "invalid request: unknown field `keys`, expected one of `inputs`, `strategy`, `moves`"),
    ] {
        let mut req = req;
        req["op"] = json!("match_tick");
        assert_eq!(err(&mut api, &req.to_string()), msg, "{req}");
    }
    assert_eq!(api.call(br#"{"op":"snapshot"}"#), before);
}

#[test]
fn strategy_changes_and_their_refusals() {
    let mut api = Api::new();
    let mut rules = preset("royale").unwrap();
    rules.manual_targeting = false;
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 3, "seats": seats(3)}),
    );
    let tick = |api: &mut Api, s: Value| ok(api, json!({"op": "match_tick", "strategy": s}));
    let v = tick(
        &mut api,
        json!([{"seat": 0, "strategy": "elims"}, {"seat": 0, "strategy": "even"}, {"seat": 1, "strategy": {"manual": 0}}]),
    );
    assert_eq!(v["snapshot"]["seats"][0]["strategy"], "elims");
    assert_eq!(
        v["rejected"],
        json!([
            {"seat": 0, "reason": "strategy changes are refused for 30 frames after the last one"},
            {"seat": 1, "reason": "manual targeting is not allowed by the rules"}
        ])
    );
    for _ in 0..30 {
        tick(&mut api, json!([]));
    }
    let v = tick(&mut api, json!([{"seat": 0, "strategy": "payback"}]));
    assert_eq!(
        (
            v["rejected"].clone(),
            v["snapshot"]["seats"][0]["strategy"].clone()
        ),
        (json!([]), json!("payback"))
    );

    rules.manual_targeting = true;
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 3, "seats": seats(3)}),
    );
    let v = tick(
        &mut api,
        json!([{"seat": 1, "strategy": {"manual": 1}}, {"seat": 2, "strategy": {"manual": 0}}]),
    );
    assert_eq!(
        v["rejected"],
        json!([{"seat": 1, "reason": "manual target 1 is not another seat"}])
    );
    assert_eq!(v["snapshot"]["seats"][2]["strategy"], json!({"manual": 0}));
    assert_eq!(v["snapshot"]["seats"][2]["targets"], json!([0]));

    ok(
        &mut api,
        json!({"op": "match_new", "rules": preset("40l").unwrap(), "seed": 3, "seats": seats(1)}),
    );
    let v = tick(&mut api, json!([{"seat": 0, "strategy": "random"}]));
    assert_eq!(
        v["rejected"],
        json!([{"seat": 0, "reason": "no targeting in a solo match"}])
    );

    ok(
        &mut api,
        json!({"op": "match_new", "rules": preset("quick-play").unwrap(), "seed": 3, "seats": seats(3)}),
    );
    let v = tick(&mut api, json!([{"seat": 1, "strategy": "elims"}]));
    assert_eq!(
        v["rejected"],
        json!([{"seat": 1, "reason": "no targeting strategies in Quick Play (each attack draws its own target)"}])
    );
    assert_eq!(v["snapshot"]["seats"][1]["targets"], json!([]));
}

/// Plays `frames` frames (or until the match is finished) with one planner per seat reading the world; checks
/// every response's snapshot. Returns the last snapshot.
fn play(api: &mut Api, rules: &RuleConfig, seed: u32, n: usize, frames: usize) -> Value {
    let mut v = ok(
        api,
        json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats(n), "events": true}),
    );
    let mut planners: Vec<Planner> = (0..n)
        .map(|p| {
            Planner::new(if p % 2 == 0 {
                script::STACKER
            } else {
                script::CLEARER
            })
        })
        .collect();
    for f in 0..frames {
        let snap = &v["snapshot"];
        check_snapshot(snap, rules, n);
        if snap["finished"] == true {
            let e = err(api, r#"{"op":"match_tick"}"#);
            assert!(e.starts_with("the match is finished"), "{e}");
            break;
        }
        let w = api.world().unwrap();
        let keys: Vec<_> = (0..n)
            .map(|p| planners[p].keys(w.game_match().game(p), w.controller(p).unwrap()))
            .collect();
        v = ok(
            api,
            serde_json::from_str(&script::tick_request(&keys)).unwrap(),
        );
        assert_eq!(v["frame"], f + 1);
    }
    v["snapshot"].clone()
}

const SEAT_KEYS: [&str; 31] = [
    "alive",
    "b2b",
    "blighted",
    "board",
    "clear",
    "combo",
    "entering",
    "garbage",
    "hold",
    "hold_locked",
    "kill",
    "kind",
    "ko_by",
    "lethal",
    "level",
    "missed",
    "name",
    "objective",
    "outcome",
    "paused",
    "piece",
    "queue",
    "rank",
    "stats",
    "stock",
    "strategy",
    "surge",
    "targeted_by",
    "targets",
    "zen",
    "zenith",
];

fn keys(v: &Value) -> BTreeSet<&str> {
    v.as_object().unwrap().keys().map(|k| k.as_str()).collect()
}

/// Shape and invariants every snapshot must satisfy.
fn check_snapshot(s: &Value, rules: &RuleConfig, n: usize) {
    assert_eq!(
        keys(s),
        BTreeSet::from(["finished", "frame", "height", "seats", "width", "winner"])
    );
    assert_eq!(
        (s["width"].as_u64(), s["height"].as_u64()),
        (
            Some(rules.board_width as u64),
            Some(rules.board_height as u64)
        )
    );
    let seats = s["seats"].as_array().unwrap();
    assert_eq!(seats.len(), n);
    let (w, h) = (rules.board_width as i64, rules.board_height as usize);
    for seat in seats {
        assert_eq!(keys(seat), SEAT_KEYS.into_iter().collect(), "{seat}");
        let board = seat["board"].as_array().unwrap();
        assert!(board.len() >= h && board.len() <= h + BUFFER_ROWS);
        for row in board {
            let row = row.as_str().unwrap();
            assert_eq!(row.len() as i64, w);
            assert!(row.chars().all(|c| ".GUWZLOSIJT".contains(c)), "{row}");
        }
        let queue: Vec<Piece> = serde_json::from_value(seat["queue"].clone()).unwrap();
        assert_eq!(
            queue.len(),
            rules.next_count as usize,
            "the queue is cut at next_count"
        );
        if !seat["hold"].is_null() {
            serde_json::from_value::<Piece>(seat["hold"].clone()).unwrap();
        }
        assert!(seat["blighted"].is_boolean());
        assert_eq!(keys(&seat["stats"]).len(), 11);
        if !seat["piece"].is_null() {
            let p = &seat["piece"];
            assert_eq!(
                keys(p),
                BTreeSet::from(["cells", "ghost", "lock", "piece", "resets_left", "spin"])
            );
            let piece: Piece = serde_json::from_value(p["piece"].clone()).unwrap();
            let cells: Vec<i64> = serde_json::from_value(p["cells"].clone()).unwrap();
            let ghost: Vec<i64> = serde_json::from_value(p["ghost"].clone()).unwrap();
            assert_eq!(cells.len(), 2 * piece.cell_count(), "{p}");
            assert_eq!(ghost.len(), cells.len(), "{p}");
            for k in 0..piece.cell_count() {
                let (x, y, gx, gy) = (
                    cells[2 * k],
                    cells[2 * k + 1],
                    ghost[2 * k],
                    ghost[2 * k + 1],
                );
                assert!(
                    (0..w).contains(&x) && y >= 0 && y < (h + BUFFER_ROWS) as i64,
                    "{p}"
                );
                assert_eq!(gx, x);
                assert!(gy <= y && gy >= 0);
                let row = board.get(y as usize).and_then(|r| r.as_str()).unwrap_or("");
                assert!(
                    row.as_bytes().get(x as usize).is_none_or(|&c| c == b'.'),
                    "the piece overlaps the board"
                );
            }
            let lock = p["lock"].as_f64().unwrap();
            assert!((0.0..=1.0).contains(&lock));
        }
        for g in seat["garbage"].as_array().unwrap() {
            assert!(["travelling", "caution", "danger", "ready"]
                .contains(&g["status"].as_str().unwrap()));
        }
        assert_eq!(seat["alive"], seat["outcome"].is_null());
        let z = &seat["zenith"];
        assert_eq!(z.is_null(), rules.mode != Mode::QuickPlay, "{z}");
        if !z.is_null() {
            assert_eq!(
                keys(z),
                BTreeSet::from([
                    "altitude",
                    "bonus",
                    "danger",
                    "floor",
                    "floor_start",
                    "grace",
                    "next_floor",
                    "progress",
                    "rank",
                    "receive_multiplier",
                    "targeting_factor",
                    "windup",
                    "wounds"
                ])
            );
            let floor = z["floor"].as_u64().unwrap();
            assert!((1..=10).contains(&floor), "{z}");
            let alt = z["altitude"].as_f64().unwrap();
            assert!(alt >= z["floor_start"].as_f64().unwrap() - 1e-9, "{z}");
            if let Some(next) = z["next_floor"].as_f64() {
                // the floor follows the altitude one frame late (it is taken before the frame's climb)
                assert!(alt < next + 10.0, "{z}");
            }
            assert!(z["rank"].as_u64().unwrap() >= 1);
            assert!((0.0..1.0).contains(&z["progress"].as_f64().unwrap()), "{z}");
            assert!(z["grace"].as_u64().unwrap() <= 18);
            let w_rows = board
                .iter()
                .filter(|r| r.as_str().unwrap().contains('W'))
                .count();
            assert_eq!(w_rows, z["wounds"].as_array().unwrap().len(), "{seat}");
        }
    }
}

#[test]
fn every_preset_plays_600_frames_of_scripted_keys() {
    for name in info_presets() {
        let rules = preset(&name).unwrap();
        let n = match rules.mode {
            Mode::Solo => 1,
            Mode::Royale => 4,
            _ => 2,
        };
        let mut api = Api::new();
        let last = play(&mut api, &rules, 7, n, 600);
        let pieces: u64 = last["seats"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["stats"]["pieces"].as_u64().unwrap())
            .sum();
        assert!(pieces >= n as u64 * 5, "{name}: {pieces} pieces");
    }
}

#[test]
fn every_legal_board_size_plays() {
    let mut api = Api::new();
    for w in 4..=MAX_WIDTH as u8 {
        for h in 1..=(MAX_ROWS - BUFFER_ROWS) as u8 {
            let rules = RuleConfig {
                board_width: w,
                board_height: h,
                ..preset("tetra-league-s2").unwrap()
            };
            assert!(rules.validate().is_ok(), "{w}x{h}");
            play(&mut api, &rules, w as u32 * 100 + h as u32, 2, 90);
        }
    }
    let bad = json!({"board_width": MAX_WIDTH + 1, "board_height": MAX_ROWS - BUFFER_ROWS + 1});
    let e = err(
        &mut api,
        &json!({"op": "match_new", "rules": bad, "seed": 1, "seats": seats(1)}).to_string(),
    );
    assert_eq!(e, "rules.board_width: 25 is out of range (allowed: 4..=24); rules.board_height: 45 is out of range (allowed: 1..=44)");
}

#[test]
fn max_players_and_finished_matches() {
    let mut api = Api::new();
    let rules = preset("royale").unwrap();
    let last = play(&mut api, &rules, 11, MAX_PLAYERS, 30);
    assert_eq!(last["seats"].as_array().unwrap().len(), MAX_PLAYERS);
    // A solo game to its end: 40 lines cleared (rank 1, winner) and then no more ticks.
    let mut api = Api::new();
    let last = play(&mut api, &preset("40l").unwrap(), 9, 1, 20_000);
    assert_eq!(last["finished"], true);
    assert_eq!(last["winner"], 0);
    let seat = &last["seats"][0];
    assert_eq!(
        (seat["outcome"].clone(), seat["rank"].clone()),
        (json!("cleared"), json!(1))
    );
    assert_eq!(
        seat["objective"],
        json!({"kind": "lines", "target": 40, "left": 0})
    );
}

#[test]
fn deterministic_byte_identical_responses() {
    let requests = script::requests();
    let run = || {
        let mut api = Api::new();
        requests
            .iter()
            .map(|r| api.call(r.as_bytes()))
            .collect::<Vec<_>>()
    };
    let (a, b) = (run(), run());
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert_eq!(x, y, "response {i}");
    }
    // The scripted versus game was played to its end, garbage both ways.
    let last: Value = serde_json::from_str(&a[a.len() - 4]).unwrap();
    assert_eq!(last["snapshot"]["finished"], true);
    for s in last["snapshot"]["seats"].as_array().unwrap() {
        assert!(s["stats"]["lines"].as_u64() > Some(0) && s["stats"]["sent"].as_u64() > Some(0));
        assert!(
            s["stats"]["tanked"].as_u64() > Some(0) && s["stats"]["received"].as_u64() > Some(0)
        );
    }
    let shapes: BTreeSet<BTreeSet<&str>> = a
        .iter()
        .filter(|r| r.contains("\"snapshot\""))
        .flat_map(|r| {
            let v: Value = serde_json::from_str(r).unwrap();
            v["snapshot"]["seats"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    s.as_object()
                        .unwrap()
                        .keys()
                        .map(|k| SEAT_KEYS.iter().find(|&&n| n == k).copied().unwrap())
                        .collect()
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(shapes.len(), 1, "every seat object has the same keys");
}

/// A panic drops the world and the `tbp` sessions, as the wasm build loses its trapped instance; the bot
/// configuration stays (`arena/js/wasm.js` replays `bot_config` on the fresh instance).
#[test]
fn a_panic_keeps_the_bot_configuration_and_drops_the_sessions() {
    let mut api = Api::new();
    let mut extra = *tb_bot::Profiles::builtin().get("easy").unwrap();
    extra.nodes = 123;
    ok(
        &mut api,
        json!({"op": "bot_config", "profiles": {"custom": extra}, "weights": {"tl": {}}}),
    );
    ok(
        &mut api,
        json!({"op": "tbp", "id": 3, "msg": {"type": "rules", "profile": {"nodes": 100}}}),
    );
    let tl = preset("tetra-league-s2").unwrap();
    let new = json!({"op": "match_new", "rules": tl, "seed": 1,
                     "seats": [{"kind": "bot", "profile": "custom", "weights": "tl"}]});
    ok(&mut api, new.clone());
    let before = ok(&mut api, json!({"op": "tbp_rules", "seat": 0}));
    err(&mut api, r#"{"op":"debug_panic"}"#);
    ok(&mut api, new);
    assert_eq!(ok(&mut api, json!({"op": "tbp_rules", "seat": 0})), before);
    assert_eq!(before["msg"]["profile"]["nodes"], 123);
    let start = json!({"type": "start", "hold": null, "queue": ["T"], "combo": 0, "back_to_back": false,
                       "board": []});
    let out = ok(&mut api, json!({"op": "tbp", "id": 3, "msg": start}));
    assert_eq!(out["out"][0]["reason"], "unexpected_message", "{out}");
}

#[test]
fn a_panic_is_an_error_and_resets_the_world() {
    let mut api = Api::new();
    ok(
        &mut api,
        json!({"op": "match_new", "rules": {}, "seed": 1, "seats": seats(1)}),
    );
    let e = err(&mut api, r#"{"op":"debug_panic"}"#);
    assert!(
        e.starts_with("panic: debug_panic requested (at crates/wasm/src/lib.rs:"),
        "{e}"
    );
    assert_eq!(
        err(&mut api, r#"{"op":"snapshot"}"#),
        "no match (call match_new first)"
    );
    ok(
        &mut api,
        json!({"op": "match_new", "rules": {}, "seed": 1, "seats": seats(1)}),
    );
    ok(&mut api, json!({"op": "match_tick"}));
}

#[test]
fn snapshot_reports_clears_garbage_and_objectives() {
    // The scripted versus game: clear texts, attack routing and garbage statuses appear in the snapshots.
    let mut api = Api::new();
    let mut texts = BTreeSet::new();
    let mut statuses = BTreeSet::new();
    let mut lethal = false;
    let mut blighted = 0;
    let (mut b2b, mut surge) = (0, 0);
    for r in script::requests() {
        let v = raw(&mut api, &r);
        let Some(seats) = v["snapshot"]["seats"].as_array() else {
            continue;
        };
        for (p, s) in seats.iter().enumerate() {
            let g = api.world().unwrap().game_match().game(p);
            assert_eq!(s["blighted"], g.combo_state().blighted);
            // client counters: B2B ×(b2b − 1) from 2 on; surge = what breaking B2B now sends
            assert_eq!(s["b2b"], g.combo_state().b2b + 1);
            assert_eq!(s["combo"], g.combo_state().combo + 1);
            let expect = (g.surge_power() as f64 * g.multiplier()).floor() as u64;
            assert_eq!(s["surge"].as_u64(), Some(expect));
            b2b += (s["b2b"].as_i64().unwrap() >= 2) as u32;
            surge += (expect > 0) as u32;
            // a segment's status is its phase once it has arrived
            let segs = g.garbage().segments();
            assert_eq!(s["garbage"].as_array().unwrap().len(), segs.len());
            for (view, seg) in s["garbage"].as_array().unwrap().iter().zip(segs) {
                assert_eq!(view["amount"], seg.amount);
                let expect = match (seg.active, seg.status) {
                    (false, _) => "travelling",
                    (_, tb_engine::garbage::SegmentStatus::Danger) => "danger",
                    (_, tb_engine::garbage::SegmentStatus::Spawn) => "ready",
                    _ => "caution",
                };
                assert_eq!(view["status"], expect);
            }
            blighted += (s["blighted"] == true) as u32;
            if let Some(t) = s["clear"]["text"].as_str() {
                texts.insert(t.to_string());
            }
            for g in s["garbage"].as_array().unwrap() {
                statuses.insert(g["status"].as_str().unwrap().to_string());
            }
            lethal |= s["lethal"] == true;
        }
    }
    assert!(
        texts.contains("SINGLE") && texts.contains("DOUBLE"),
        "{texts:?}"
    );
    assert!(
        statuses.contains("travelling") && statuses.contains("ready"),
        "{statuses:?}"
    );
    assert!(lethal, "the losing seat saw lethal garbage coming");
    assert!(
        b2b > 0 && surge > 0,
        "B2B chains ({b2b}) and surge charge ({surge}) appear"
    );
    assert!(blighted > 0, "the Double Hole reversed game blights");

    // Blitz: time left; Zen: level and progress.
    let mut api = Api::new();
    let last = play(&mut api, &preset("blitz").unwrap(), 2, 1, 120);
    assert_eq!(
        last["seats"][0]["objective"],
        json!({"kind": "timed", "target": 7200, "left": 7080})
    );
    let last = play(&mut api, &preset("zen").unwrap(), 2, 1, 300);
    let zen = &last["seats"][0]["zen"];
    assert_eq!(zen["level"], 1);
    assert!(zen["progress"].as_f64().unwrap() > 0.0);
}

#[test]
fn a_falling_piece_s_soft_dropped_rows_count_in_the_score() {
    let mut api = Api::new();
    ok(
        &mut api,
        json!({"op": "match_new", "rules": preset("40l").unwrap(), "seed": 3, "seats": seats(1)}),
    );
    let key = |down: bool| json!({"op": "match_tick", "inputs": [{"seat": 0, "events": [{"key": "softDrop", "down": down, "subframe": 0}]}]});
    ok(&mut api, json!({"op": "match_tick"}));
    let mut v = ok(&mut api, key(true));
    for _ in 0..5 {
        v = ok(&mut api, json!({"op": "match_tick"}));
    }
    let w = api.world().unwrap();
    let rows = w.controller(0).unwrap().pending_soft_rows() as u64;
    let engine = w.game_match().game(0).score();
    assert!(rows > 0);
    assert_eq!(
        v["snapshot"]["seats"][0]["stats"]["score"],
        engine + tb_engine::scoring::SOFT_DROP * rows
    );
    // the lock credits the same rows to the engine's score: nothing is counted twice
    ok(&mut api, key(false));
    let v = ok(
        &mut api,
        json!({"op": "match_tick", "inputs": [{"seat": 0, "events": [{"key": "hardDrop", "down": true, "subframe": 0}]}]}),
    );
    let w = api.world().unwrap();
    assert_eq!(w.controller(0).unwrap().pending_soft_rows(), 0);
    assert_eq!(
        v["snapshot"]["seats"][0]["stats"]["score"],
        w.game_match().game(0).score()
    );
    assert!(w.game_match().game(0).score() >= engine + rows);
}

/// Quick Play: the snapshot shows each seat's run as the Match keeps it, and the fatigue rows (from 8 minutes on)
/// as unclearable cells.
#[test]
fn quick_play_snapshot_shows_the_run_and_the_fatigue_rows() {
    let rules = preset("quick-play").unwrap();
    let mut api = Api::new();
    let mut v = ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 99, "seats": seats(1)}),
    );
    let z = &v["snapshot"]["seats"][0]["zenith"];
    assert_eq!(
        (z["altitude"].clone(), z["floor"].clone(), z["rank"].clone()),
        (json!(0.0), json!(1), json!(1))
    );
    assert_eq!(
        (z["floor_start"].clone(), z["next_floor"].clone()),
        (json!(0.0), json!(50.0))
    );
    let mut planner = Planner::new(script::CLEARER);
    let mut last_alt = 0.0;
    let mut fatigue = 0;
    for f in 1..=28_840u32 {
        let w = api.world().unwrap();
        let keys = [planner.keys(w.game_match().game(0), w.controller(0).unwrap())];
        v = ok(
            &mut api,
            serde_json::from_str(&script::tick_request(&keys)).unwrap(),
        );
        let seat = &v["snapshot"]["seats"][0];
        assert_eq!(
            seat["alive"], true,
            "frame {f}: the scripted player survives"
        );
        if f % 600 != 0 && f < 28_790 {
            continue;
        }
        check_snapshot(&v["snapshot"], &rules, 1);
        let run = api.world().unwrap().game_match().zenith(0).unwrap();
        let z = &seat["zenith"];
        assert_eq!(z["altitude"], run.altitude());
        assert_eq!(z["floor"], run.floor());
        assert_eq!(z["rank"], run.rank().floor());
        assert_eq!(z["progress"], run.rank() - run.rank().floor());
        assert_eq!(z["targeting_factor"], run.targeting_factor());
        assert_eq!(z["receive_multiplier"], run.receive_multiplier());
        let alt = z["altitude"].as_f64().unwrap();
        assert!(alt > last_alt, "frame {f}: passive climb");
        last_alt = alt;
        fatigue = seat["board"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r.as_str().unwrap().chars().all(|c| c == 'U'))
            .count();
        let perma = api
            .world()
            .unwrap()
            .game_match()
            .game(0)
            .board()
            .perma_rows();
        assert_eq!(fatigue, perma.count_ones() as usize, "frame {f}");
        // fatigue lines at 28800 and 28830 (8 minutes)
        let expected = (f >= 28_800) as usize + (f >= 28_830) as usize;
        assert_eq!(fatigue, expected, "frame {f}");
    }
    assert_eq!(fatigue, 2);
    let z = &v["snapshot"]["seats"][0]["zenith"];
    assert!(z["floor"].as_u64().unwrap() >= 3, "{z}");
    assert!(
        z["targeting_factor"].as_f64().unwrap() >= 4.0,
        "+1 at 3 minutes: {z}"
    );
}

/// The five-cell I5 of the zenith bag, dealt in a scripted Quick Play game (`script::i5_game`: cancelling sickness
/// 40), appears in the snapshot as "I5" in the queue, in hold and as the falling piece (five cells and a
/// five-cell ghost), and locks where its ghost was, as five I cells.
#[test]
fn the_five_cell_piece_in_snapshots() {
    let (reference, m) = script::play_i5_game();
    let (rules, seed, _) = script::i5_game();
    let mut api = Api::new();
    ok(
        &mut api,
        serde_json::from_str(&script::match_new_request(&rules, seed, 2)).unwrap(),
    );
    let mut seen = BTreeSet::new();
    let mut ghost = Value::Null;
    let mut lines = Value::Null;
    for (f, keys) in reference.keys.iter().enumerate() {
        let v = ok(
            &mut api,
            serde_json::from_str(&script::tick_request(keys)).unwrap(),
        );
        if f < m.queue {
            continue;
        }
        check_snapshot(&v["snapshot"], &rules, 2);
        let seat = &v["snapshot"]["seats"][m.seat];
        let w = api.world().unwrap();
        let g = w.game_match().game(m.seat);
        assert_eq!(
            seat["queue"],
            names(&g.queue()[..rules.next_count as usize]),
            "frame {f}"
        );
        assert_eq!(seat["hold"], json!(g.hold_piece()), "frame {f}");
        if f == m.queue {
            assert!(
                seat["queue"].as_array().unwrap().contains(&json!("I5")),
                "{seat}"
            );
            seen.insert("queue");
        }
        if f == m.hold {
            assert_eq!(seat["hold"], "I5");
            seen.insert("hold");
        }
        if f == m.falling {
            let p = &seat["piece"];
            assert_eq!(p["piece"], "I5");
            let s = w.controller(m.seat).unwrap().piece().unwrap().state;
            let cells: Vec<i8> = tb_engine::piece::cells(rules.kickset, Piece::I5, s.rot)
                .iter()
                .flat_map(|&(dx, dy)| [s.x + dx, s.y + dy])
                .collect();
            assert_eq!(cells.len(), 10);
            assert_eq!(p["cells"], json!(cells));
            seen.insert("falling");
        }
        if seat["piece"]["piece"] == "I5" {
            assert_eq!(seat["piece"]["ghost"].as_array().unwrap().len(), 10);
            ghost = seat["piece"]["ghost"].clone();
            lines = seat["stats"]["lines"].clone();
        }
        if f == m.locked {
            let cleared = seat["stats"]["lines"].as_u64().unwrap() - lines.as_u64().unwrap();
            let ghost: Vec<usize> = serde_json::from_value(ghost.clone()).unwrap();
            if cleared == 0 {
                let board = seat["board"].as_array().unwrap();
                for c in ghost.chunks(2) {
                    assert_eq!(&board[c[1]].as_str().unwrap()[c[0]..=c[0]], "I", "{c:?}");
                }
            } else {
                // the clear text names the I5's clear
                let clear = &seat["clear"];
                assert_eq!(clear["piece"], "I5");
                assert_eq!(clear["lines"], cleared);
                assert_eq!(clear["frame"], f, "{clear}");
            }
            seen.insert("locked");
        }
    }
    assert_eq!(seen.len(), 4, "{seen:?}");
}
