//! Named rule presets. One flat function per preset; data copied from TETR.IO's room presets and solo modes.
// src: TETR.IO client (tetrio.js 2026-12) room presets `Vn` ("default", "tetra league", "tetra league (season 1)",
// "classic", "enforced delays", "arcade", "quickplay", "4wide", "100 battle royale"):
// options a room preset does not set keep RuleConfig::default() (the custom room) unless overridden below
// (NOTES.md §2.8). Solo modes (`gameModes["40l"]`, `gameModes.blitz`, `playZen`) start from the engine defaults
// (OptionsList, NOTES.md §2.8).

use crate::config::*;

type PresetFn = fn() -> RuleConfig;

const PRESETS: [(&str, PresetFn); 13] = [
    ("custom", custom),
    ("tetra-league-s2", tetra_league_s2),
    ("tetra-league-s1", tetra_league_s1),
    ("classic", classic),
    ("enforced-delays", enforced_delays),
    ("arcade", arcade),
    ("4wide", four_wide),
    ("quickplay-legacy", quickplay_legacy),
    ("royale", royale),
    ("quick-play", quick_play),
    ("40l", forty_lines),
    ("blitz", blitz),
    ("zen", zen),
];

pub fn preset(name: &str) -> Option<RuleConfig> {
    PRESETS.iter().find(|(n, _)| *n == name).map(|(_, f)| f())
}

pub fn preset_names() -> Vec<&'static str> {
    PRESETS.iter().map(|(n, _)| *n).collect()
}

/// All-clear options of a custom room. DECISION (NOTES.md §2.3): the server-added `allclear_b2b_sends: true` /
/// `allclear_b2b_dupes: false` seen in custom-room and Tetra League replays apply to every room preset:
/// choosing a preset only pushes the options its string lists, none of which lists these two.
// src: TETR.IO client "game-presets" input handler (`clearRoomConfig()` clears the UI's unsaved marks only, then
// `pushRoomConfigString(Vn[name])` emits `room.setconfig` with the listed keys)
fn room_all_clear(garbage: f64, b2b: u8) -> Option<AllClear> {
    Some(AllClear {
        garbage,
        b2b,
        b2b_sends: true,
        b2b_dupes: false,
        charges: false,
    })
}

/// The Season-1-style attack options most room presets share: no charging, no opener phase, no special bonus,
/// all clear 10 lines without B2B.
fn without_season_2(r: &mut RuleConfig) {
    r.b2b_charging = None;
    r.all_clear = room_all_clear(10.0, 0);
    r.garbage.opener_phase = 0;
    r.garbage.special_bonus = false;
}

/// preset `default` (TETR.IO custom room).
fn custom() -> RuleConfig {
    RuleConfig::default()
}

/// preset `tetra league` (Season 2): the custom-room default with faster gravity growth.
// src: TETR.IO client room preset "tetra league" (gincrease 0.0035, gmargin 7200); NOTES.md §2.8 (replays
// 2025-02, 2026-10)
fn tetra_league_s2() -> RuleConfig {
    RuleConfig {
        name: "tetra-league-s2".to_string(),
        gravity: Ramp::new(0.02, 0.0035, 7200),
        ..RuleConfig::default()
    }
}

/// preset `tetra league (season 1)`.
// src: TETR.IO client room preset "tetra league (season 1)"; NOTES.md §2.8 (replay 2024-05, full option dump)
fn tetra_league_s1() -> RuleConfig {
    let mut r = RuleConfig {
        name: "tetra-league-s1".to_string(),
        spins: SpinRule::TSpins,
        gravity: Ramp::new(0.02, 0.0035, 7200),
        b2b_chaining: true,
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r
}

/// preset `classic`.
fn classic() -> RuleConfig {
    let mut r = RuleConfig {
        name: "classic".to_string(),
        bag: BagType::Classic,
        spins: SpinRule::None,
        allow_180: false,
        kickset: KickSet::Nrs,
        allow_hard_drop: false,
        hold: false,
        next_count: 1,
        are: 12,
        line_clear_are: 18,
        handling: Some(Handling {
            das: 16.0,
            arr: 5.0,
            sdf: 6.0,
        }),
        gravity: Ramp::new(0.02, 0.0005, 3600),
        lock_delay: Ramp::constant(5.0),
        combo_table: ComboTable::None,
        clutch: false,
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r.all_clear = None;
    r.garbage.blocking = GarbageBlocking::None;
    r.garbage.multiplier = Ramp::new(1.0, 0.0, 10800);
    r.garbage.messiness_change = 0.0;
    r.garbage.messiness_inner = 0.0;
    r
}

/// preset `enforced delays`.
fn enforced_delays() -> RuleConfig {
    let mut r = RuleConfig {
        name: "enforced-delays".to_string(),
        spins: SpinRule::TSpins,
        allow_180: false,
        kickset: KickSet::Srs,
        are: 7,
        line_clear_are: 35,
        handling: Some(Handling {
            das: 9.0,
            arr: 2.0,
            sdf: 10.0,
        }),
        gravity: Ramp::new(0.02, 0.00125, 3600),
        combo_table: ComboTable::ClassicGuideline,
        clutch: false,
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r.garbage.blocking = GarbageBlocking::LimitedBlocking;
    r.garbage.multiplier = Ramp::new(1.0, 0.0, 0);
    r.garbage.speed = 10;
    r.garbage.cap = Ramp::new(100.0, 0.0, 0);
    r.garbage.cap_max = 100.0;
    r.garbage.entry = GarbageEntry::Instant;
    r.garbage.messiness_change = 0.25;
    r.garbage.messiness_inner = 0.25;
    r
}

/// preset `arcade`.
fn arcade() -> RuleConfig {
    let mut r = RuleConfig {
        name: "arcade".to_string(),
        spins: SpinRule::TSpins,
        allow_180: false,
        kickset: KickSet::Ars,
        next_count: 3,
        are: 27,
        line_clear_are: 25,
        handling: Some(Handling {
            das: 10.0,
            arr: 1.0,
            sdf: 20.0,
        }),
        lock_delay: Ramp::constant(18.0),
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r
}

/// preset `4wide`.
fn four_wide() -> RuleConfig {
    let mut r = RuleConfig {
        name: "4wide".to_string(),
        spins: SpinRule::Handheld,
        kickset: KickSet::SrsX,
        board_width: 4,
        board_height: 26,
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r.all_clear = room_all_clear(5.0, 1);
    r.garbage.cap = Ramp::new(4.0, 0.02, 0);
    r.garbage.cap_max = 8.0;
    r
}

/// preset `quickplay` (the room preset of the old Quick Play, before Zenith).
// src: TETR.IO client room preset "quickplay" (T-spins, g 0.05 +0.0025/s from frame 0, garbagecap 4 +0.033/s up to
// 10, b2bchaining 1, no charging / opener phase / special bonus, all clear 10 / 0; NOTES.md §2.8)
fn quickplay_legacy() -> RuleConfig {
    let mut r = RuleConfig {
        name: "quickplay-legacy".to_string(),
        spins: SpinRule::TSpins,
        gravity: Ramp::new(0.05, 0.0025, 0),
        b2b_chaining: true,
        ..RuleConfig::default()
    };
    without_season_2(&mut r);
    r.garbage.cap = Ramp::new(4.0, 0.033, 0);
    r.garbage.cap_max = 10.0;
    r
}

/// preset `100 battle royale`. DECISION (NOTES.md §2.7): `new_payback` on (the patch note ties "payback targets everyone
/// targeting you" to ROYALE; the option itself defaults to off), and no server-side "dynamic garbage" scaling.
// src: TETR.IO client room preset "100 battle royale" (NOTES.md §2.7)
fn royale() -> RuleConfig {
    let mut r = RuleConfig {
        name: "royale".to_string(),
        mode: Mode::Royale,
        allow_180: false,
        kickset: KickSet::Srs,
        next_count: 6,
        are: 6,
        line_clear_are: 25,
        handling: Some(Handling {
            das: 12.0,
            arr: 2.0,
            sdf: 6.0,
        }),
        gravity: Ramp::new(0.02, 0.003, 3600),
        manual_targeting: true,
        combo_table: ComboTable::ClassicGuideline,
        clutch: false,
        new_payback: true,
        ..RuleConfig::default()
    };
    let g = &mut r.garbage;
    g.cap = Ramp::new(100.0, 0.033, 0);
    g.cap_max = 100.0;
    g.queue = true;
    g.target_bonus = TargetBonus::Defensive;
    g.entry = GarbageEntry::Delayed;
    g.entry_are = 7;
    g.are_bump = 12;
    g.attack_cap = 20;
    g.absolute_cap = 12;
    g.messiness_change = 0.25;
    g.messiness_inner = 0.25;
    r
}

/// Quick Play 2 (Zenith Tower) without mods: the options the server sends for a run plus the client defaults for the
/// rest. Floors, garbage messiness / favor / phase, gravity grace and the rest of the run are `zenith::ZenithState`;
/// `zenith::with_mods` adds mods.
// src: REPLAY options of a Quick Play run without mods, 2026-12 (zenith, bagtype zenith, all-mini+, b2bcharging
// (at 4, base 0), allclear 3 / b2b 2 without sends or dupes, openerphase 14, roundmode rng, passthrough full,
// continuous entry, garbagecapmax 8, gincrease 0.0005, garbagemargin 720000000, messiness 0.1 / 0.04 / nosame,
// nolockout, manual_allowed false) and OptionsList defaults for the rest (g 0.02 from frame 0, garbagecap 8,
// multiplier 1, no special bonus) (NOTES.md §2.9); tests/tetrio.rs imports that option set onto this preset
fn quick_play() -> RuleConfig {
    let mut r = RuleConfig {
        name: "quick-play".to_string(),
        mode: Mode::QuickPlay,
        bag: BagType::Zenith,
        gravity: Ramp::new(0.02, 0.0005, 0),
        b2b_charging: Some(B2bCharging { at: 4, base: 0 }),
        all_clear: Some(AllClear {
            garbage: 3.0,
            b2b: 2,
            b2b_sends: false,
            b2b_dupes: false,
            charges: false,
        }),
        ..RuleConfig::default()
    };
    let g = &mut r.garbage;
    g.multiplier = Ramp::new(1.0, 0.0, 720_000_000);
    g.cap_max = 8.0;
    g.rounding = Rounding::Rng;
    g.passthrough = Passthrough::Full;
    g.entry = GarbageEntry::Continuous;
    g.messiness_change = 0.1;
    g.messiness_inner = 0.04;
    g.messiness_nosame = true;
    g.special_bonus = false;
    r
}

/// The engine defaults every solo mode starts from (OptionsList: T-spins, no 180, constant gravity 0.02, no
/// garbage, no B2B charging / opener phase / special bonus, all clear 10 with the OptionsList B2B semantics,
/// lockout on, manual targeting allowed).
// src: TETR.IO client OptionsList defaults (NOTES.md §2.8)
fn solo_defaults(name: &str) -> RuleConfig {
    RuleConfig {
        name: name.to_string(),
        mode: Mode::Solo,
        spins: SpinRule::TSpins,
        allow_180: false,
        gravity: Ramp::constant(0.02),
        b2b_charging: None,
        all_clear: Some(AllClear::default()),
        garbage: GarbageRules {
            enabled: false,
            multiplier: Ramp::constant(1.0),
            special_bonus: false,
            opener_phase: 0,
            ..GarbageRules::default()
        },
        lockout: true,
        manual_targeting: true,
        ..RuleConfig::default()
    }
}

/// 40 LINES: clear 40 lines (overshoot allowed).
// src: TETR.IO client gameModes["40l"] (allow180, spinbonuses all-mini+, g 0.02, objective lines 40, nolockout;
// NOTES.md §2.8)
fn forty_lines() -> RuleConfig {
    RuleConfig {
        allow_180: true,
        spins: SpinRule::AllMiniPlus,
        lockout: false,
        objective: Objective::Lines(40),
        ..solo_defaults("40l")
    }
}

/// BLITZ: two minutes (frame 7200), levels with Blitz speed and gravity, score × level.
// src: TETR.IO client gameModes.blitz (allow180, objective timed 120000 ms, levels, levelspeed 0.42, levelgbase 0.65,
// gravitymay20g false, nolockout; NOTES.md §2.6, §2.8)
fn blitz() -> RuleConfig {
    RuleConfig {
        allow_180: true,
        objective: Objective::Timed { frames: 7200 },
        levels: Some(Levels {
            speed: 0.42,
            g_base: 0.65,
            ..Levels::default()
        }),
        gravity_may_20g: false,
        lockout: false,
        ..solo_defaults("blitz")
    }
}

/// ZEN with the default zen panel (relaxed gravity, leveling on): infinite stock, Season-2 B2B / all-clear rules,
/// no garbage. The zen panel's spins / combo table / kickset / infinite hold defaults are applied here.
// src: TETR.IO client playZen (infinite_stock, zenlevels, nolockout, garbagemultiplier 1, b2bcharging with
// b2bcharge_at 4 / b2bcharge_base 3, allclear 5 / 1 / sends / no dupes / no charges, b2bextras off,
// garbagespecialbonus, clutch), zen config defaults (spins all-mini+, combotable multiplier, kickset SRS+,
// infinite_hold off, counters / garbagemode off ⇒ hasgarbage false; NOTES.md §2.6, §2.8)
fn zen() -> RuleConfig {
    let mut r = RuleConfig {
        allow_180: true,
        spins: SpinRule::AllMiniPlus,
        infinite_stock: true,
        lockout: false,
        b2b_charging: Some(B2bCharging { at: 4, base: 3 }),
        all_clear: room_all_clear(5.0, 1),
        zen: Some(Zen::default()),
        ..solo_defaults("zen")
    };
    r.garbage.special_bonus = true;
    r
}
