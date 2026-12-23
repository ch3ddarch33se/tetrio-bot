//! Presets: every preset validates and round-trips; the room presets added for versus are compared option by option
//! with the client's room preset strings, the solo modes with the client's mode definitions (NOTES.md §2.8).

use std::collections::BTreeMap;

use tb_engine::config::Ramp;
use tb_engine::presets::{preset, preset_names};
use tb_engine::*;

#[test]
fn every_preset_validates_and_round_trips() {
    let names = preset_names();
    for n in ["quickplay-legacy", "royale", "40l", "blitz", "zen"] {
        assert!(names.contains(&n), "{n} missing");
    }
    for name in names {
        let r = preset(name).unwrap();
        assert_eq!(r.name, name);
        r.validate().unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let back: RuleConfig = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r, "{name}");
    }
}

// TETR.IO client room presets `Vn["100 battle royale"]` and `Vn.quickplay` (NOTES.md §2.7, §2.8),
// verbatim.
const ROYALE: &str = "options.presets=100 battle royale;match.modename=BATTLE ROYALE;match.gamemode=royale;userLimit=100;match.ft=1;match.wb=1;match.gp=0;options.stock=0;options.bagtype=7-bag;options.spinbonuses=all-mini+;options.allow180=0;options.kickset=SRS;options.allow_harddrop=1;options.display_next=1;options.display_hold=1;options.nextcount=6;options.display_shadow=1;options.are=6;options.lineclear_are=25;options.room_handling=1;options.room_handling_arr=2;options.room_handling_das=12;options.room_handling_sdf=6;options.g=0.02;options.gincrease=0.003;options.gmargin=3600;options.garbagemultiplier=1;options.garbageblocking=combo blocking;options.garbagemargin=10800;options.garbagecapmargin=0;options.garbageincrease=0.008;options.locktime=30;options.garbagespeed=20;options.garbagecap=100;options.garbagecapincrease=0.033;options.garbagecapmax=100;options.manual_allowed=1;options.b2bchaining=0;options.combotable=classic guideline;options.clutch=0;options.passthrough=zero;options.nolockout=1;options.boardwidth=10;options.boardheight=20;options.allclears=1;options.garbagequeue=1;options.garbagetargetbonus=defensive;options.garbageentry=delayed;options.garbageare=7;options.garbagearebump=12;options.garbageattackcap=20;options.garbageabsolutecap=12;options.messiness_change=0.25;options.messiness_inner=0.25;options.usebombs=0;options.openerphase=14;options.b2bcharging=1;options.allclear_garbage=5;options.allclear_b2b=1;options.roundmode=down;options.garbagespecialbonus=1";
const QUICKPLAY: &str = "options.presets=quickplay;match.modename=VERSUS;match.gamemode=versus;match.ft=1;match.wb=1;match.gp=0;options.stock=0;options.bagtype=7-bag;options.spinbonuses=T-spins;options.allow180=1;options.kickset=SRS+;options.allow_harddrop=1;options.display_next=1;options.display_hold=1;options.nextcount=5;options.display_shadow=1;options.are=0;options.lineclear_are=0;options.room_handling=0;options.room_handling_arr=2;options.room_handling_das=10;options.room_handling_sdf=6;options.g=0.05;options.gincrease=0.0025;options.gmargin=0;options.garbagemultiplier=1;options.garbageblocking=combo blocking;options.garbagemargin=10800;options.garbagecapmargin=0;options.garbageincrease=0.008;options.locktime=30;options.garbagespeed=20;options.garbagecap=4;options.garbagecapincrease=0.033;options.garbagecapmax=10;options.manual_allowed=0;options.b2bchaining=1;options.combotable=multiplier;options.clutch=1;options.passthrough=zero;options.nolockout=1;options.boardwidth=10;options.boardheight=20;options.allclears=1;options.usebombs=0;options.openerphase=0;options.b2bcharging=0;options.allclear_garbage=10;options.allclear_b2b=0;options.roundmode=down;options.garbagespecialbonus=0";

/// Keys of a preset string that carry no rule (UI, room or match settings).
const NOT_RULES: [&str; 8] = [
    "presets",
    "match.modename",
    "match.ft",
    "match.wb",
    "match.gp",
    "userLimit",
    "display_next",
    "display_shadow",
];

fn name<T: serde::Serialize>(x: &T) -> String {
    serde_json::to_value(x)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

fn flag(b: bool) -> String {
    (b as u8).to_string()
}

/// The config as the client's option keys and string values.
fn client_view(r: &RuleConfig) -> BTreeMap<&'static str, String> {
    let g = &r.garbage;
    let mode = match r.mode {
        Mode::Royale => "royale",
        _ => "versus",
    };
    let mut v: BTreeMap<&'static str, String> = [
        ("match.gamemode", mode.to_string()),
        ("stock", r.stock.to_string()),
        ("bagtype", name(&r.bag)),
        ("spinbonuses", name(&r.spins)),
        ("allow180", flag(r.allow_180)),
        ("kickset", name(&r.kickset)),
        ("allow_harddrop", flag(r.allow_hard_drop)),
        ("display_hold", flag(r.hold)),
        ("nextcount", r.next_count.to_string()),
        ("are", r.are.to_string()),
        ("lineclear_are", r.line_clear_are.to_string()),
        ("room_handling", flag(r.handling.is_some())),
        ("g", r.gravity.base.to_string()),
        ("gincrease", r.gravity.increase.to_string()),
        ("gmargin", r.gravity.margin.to_string()),
        ("garbagemultiplier", g.multiplier.base.to_string()),
        ("garbageincrease", g.multiplier.increase.to_string()),
        ("garbagemargin", g.multiplier.margin.to_string()),
        ("garbageblocking", name(&g.blocking)),
        ("locktime", r.lock_delay.base.to_string()),
        ("garbagespeed", g.speed.to_string()),
        ("garbagecap", g.cap.base.to_string()),
        ("garbagecapincrease", g.cap.increase.to_string()),
        ("garbagecapmargin", g.cap.margin.to_string()),
        ("garbagecapmax", g.cap_max.to_string()),
        ("manual_allowed", flag(r.manual_targeting)),
        ("b2bchaining", flag(r.b2b_chaining)),
        ("combotable", name(&r.combo_table)),
        ("clutch", flag(r.clutch)),
        ("passthrough", name(&g.passthrough)),
        ("nolockout", flag(!r.lockout)),
        ("boardwidth", r.board_width.to_string()),
        ("boardheight", r.board_height.to_string()),
        ("allclears", flag(r.all_clear.is_some())),
        ("garbagequeue", flag(g.queue)),
        ("garbagetargetbonus", name(&g.target_bonus)),
        ("garbageentry", name(&g.entry)),
        ("garbageare", g.entry_are.to_string()),
        ("garbagearebump", g.are_bump.to_string()),
        ("garbageattackcap", g.attack_cap.to_string()),
        ("garbageabsolutecap", g.absolute_cap.to_string()),
        ("messiness_change", g.messiness_change.to_string()),
        ("messiness_inner", g.messiness_inner.to_string()),
        ("usebombs", flag(g.bombs)),
        ("openerphase", g.opener_phase.to_string()),
        ("b2bcharging", flag(r.b2b_charging.is_some())),
        ("roundmode", name(&g.rounding)),
        ("garbagespecialbonus", flag(g.special_bonus)),
    ]
    .into_iter()
    .collect();
    if let Some(h) = r.handling {
        v.insert("room_handling_arr", h.arr.to_string());
        v.insert("room_handling_das", h.das.to_string());
        v.insert("room_handling_sdf", h.sdf.to_string());
    }
    if let Some(ac) = r.all_clear {
        v.insert("allclear_garbage", ac.garbage.to_string());
        v.insert("allclear_b2b", ac.b2b.to_string());
    }
    v
}

/// Every rule option of the preset string equals the config's value; none is left unmapped.
fn check_against(r: &RuleConfig, client: &str) {
    let view = client_view(r);
    for kv in client.split(';') {
        let (k, val) = kv.split_once('=').unwrap();
        let k = k.strip_prefix("options.").unwrap_or(k);
        if NOT_RULES.contains(&k) || (k.starts_with("room_handling_") && r.handling.is_none()) {
            continue;
        }
        let ours = view
            .get(k)
            .unwrap_or_else(|| panic!("{}: option {k} not mapped", r.name));
        assert_eq!(ours, val, "{}: option {k}", r.name);
    }
}

#[test]
fn royale_matches_the_client_preset() {
    let r = preset("royale").unwrap();
    check_against(&r, ROYALE);
    assert_eq!(r.mode, Mode::Royale);
    // DECISION (NOTES.md §2.7): payback targets everyone targeting you in royale.
    assert!(r.new_payback);
    // b2bcharging=1 without at / base: the engine defaults (4, 3); all clear sends / dupes as the custom room.
    assert_eq!(r.b2b_charging, Some(B2bCharging { at: 4, base: 3 }));
    let ac = r.all_clear.unwrap();
    assert!(ac.b2b_sends && !ac.b2b_dupes && !ac.charges);
}

#[test]
fn quickplay_legacy_matches_the_client_preset() {
    let r = preset("quickplay-legacy").unwrap();
    check_against(&r, QUICKPLAY);
    assert_eq!(r.mode, Mode::Versus);
    assert!(!r.new_payback);
    assert_eq!(r.gravity, Ramp::new(0.05, 0.0025, 0));
}

// NOTES.md §2.8: gameModes["40l"] = engine defaults + allow180, all-mini+, g 0.02, nolockout, lines 40.
#[test]
fn forty_lines_values() {
    let r = preset("40l").unwrap();
    assert_eq!(r.mode, Mode::Solo);
    assert_eq!(r.objective, Objective::Lines(40));
    assert!(r.allow_180 && !r.lockout && r.clutch && r.hold && !r.infinite_hold);
    assert_eq!(r.spins, SpinRule::AllMiniPlus);
    assert_eq!(r.gravity, Ramp::constant(0.02));
    assert_eq!(r.lock_delay.base, 30.0);
    assert_eq!(r.lock_resets, 15);
    assert_eq!((r.are, r.line_clear_are, r.next_count), (0, 0, 5));
    assert_eq!(
        (r.kickset, r.bag, r.combo_table),
        (KickSet::SrsPlus, BagType::Bag7, ComboTable::Multiplier)
    );
    assert_eq!((r.board_width, r.board_height), (10, 20));
    assert!(!r.garbage.enabled && r.all_clear.is_some());
    assert!(r.levels.is_none() && r.zen.is_none() && !r.infinite_stock);
}

// NOTES.md §2.6: gameModes.blitz = engine defaults + allow180, timed 120000 ms, levels (speed 0.42, gbase 0.65),
// gravitymay20g off, nolockout; T-spins, levelgspeed 0.007 and starting level 1 by default.
#[test]
fn blitz_values() {
    let r = preset("blitz").unwrap();
    assert_eq!(r.mode, Mode::Solo);
    assert_eq!(r.objective, Objective::Timed { frames: 7200 });
    assert_eq!(
        r.levels,
        Some(Levels {
            starting: 1,
            speed: 0.42,
            fixed: None,
            g_base: 0.65,
            g_speed: 0.007,
        })
    );
    assert!(r.allow_180 && !r.lockout && !r.gravity_may_20g && r.clutch);
    assert_eq!(r.spins, SpinRule::TSpins);
    assert_eq!(r.lock_delay.base, 30.0);
    assert!(!r.garbage.enabled && r.zen.is_none());
}

// NOTES.md §2.6: playZen + the zen panel defaults.
#[test]
fn zen_values() {
    let r = preset("zen").unwrap();
    assert_eq!(r.mode, Mode::Solo);
    assert_eq!(r.objective, Objective::None);
    assert_eq!(
        r.zen,
        Some(Zen {
            gravity: ZenGravity::Relaxed,
            leveling: true
        })
    );
    assert!(r.infinite_stock && r.allow_180 && !r.lockout && r.clutch && !r.infinite_hold);
    assert_eq!(
        (r.spins, r.combo_table, r.kickset),
        (
            SpinRule::AllMiniPlus,
            ComboTable::Multiplier,
            KickSet::SrsPlus
        )
    );
    assert_eq!(r.b2b_charging, Some(B2bCharging { at: 4, base: 3 }));
    assert_eq!(
        r.all_clear,
        Some(AllClear {
            garbage: 5.0,
            b2b: 1,
            b2b_sends: true,
            b2b_dupes: false,
            charges: false
        })
    );
    assert!(!r.b2b_extras && r.garbage.special_bonus && !r.garbage.enabled);
    assert_eq!(r.garbage.multiplier, Ramp::constant(1.0));
    assert!(r.levels.is_none());
}

// The comparison is not vacuous: royale's config against the quickplay string fails on the first differing option.
#[test]
#[should_panic(expected = "option")]
fn the_preset_check_detects_a_mismatch() {
    check_against(&preset("royale").unwrap(), QUICKPLAY);
}
