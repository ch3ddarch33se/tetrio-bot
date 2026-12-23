//! RuleConfig serde, presets and validate().

use tb_engine::config::{Ramp, RampTracker};
use tb_engine::presets::{preset, preset_names};
use tb_engine::*;

#[test]
fn every_preset_round_trips_and_validates() {
    let names = preset_names();
    assert_eq!(
        names,
        [
            "custom",
            "tetra-league-s2",
            "tetra-league-s1",
            "classic",
            "enforced-delays",
            "arcade",
            "4wide",
            "quickplay-legacy",
            "royale",
            "quick-play",
            "40l",
            "blitz",
            "zen"
        ]
    );
    for name in names {
        let r = preset(name).unwrap();
        assert_eq!(r.name, name);
        r.validate().unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let json = serde_json::to_string_pretty(&r).unwrap();
        let back: RuleConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r, "{name}");
    }
    assert!(preset("nope").is_none());
    assert_eq!(preset("custom").unwrap(), RuleConfig::default());
}

#[test]
fn tetra_league_s2_preset_values() {
    let r = preset("tetra-league-s2").unwrap();
    assert_eq!(r.spins, SpinRule::AllMiniPlus);
    assert_eq!(r.kickset, KickSet::SrsPlus);
    assert!(r.allow_180 && !r.b2b_chaining && r.clutch && !r.lockout);
    assert_eq!(r.b2b_charging, Some(B2bCharging { at: 4, base: 3 }));
    // DECISION (NOTES.md §2.3): the server-injected sends / dupes values of TL replays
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
    assert!(!r.b2b_extras && !r.manual_targeting && r.objective == Objective::None);
    assert_eq!(r.gravity, Ramp::new(0.02, 0.0035, 7200));
    assert_eq!(r.combo_table, ComboTable::Multiplier);
    assert_eq!(r.next_count, 5);
    let g = &r.garbage;
    assert_eq!(
        (g.opener_phase, g.special_bonus, g.rounding),
        (14, true, Rounding::Down)
    );
    assert_eq!(
        (g.cap, g.cap_max, g.speed),
        (Ramp::new(8.0, 0.0, 0), 40.0, 20)
    );
    assert_eq!(g.multiplier, Ramp::new(1.0, 0.008, 10800));
    assert_eq!(g.passthrough, Passthrough::Zero);
    assert_eq!(
        (g.entry_are, g.are_bump, g.phase, g.queue),
        (5, 12, 0, false)
    );
    assert_eq!(
        (g.receive_multiplier, g.cancel_multiplier, g.favor),
        (1.0, 1.0, 0.0)
    );
    // custom = S2 with the slower gravity ramp (NOTES.md §2.8)
    let custom = preset("custom").unwrap();
    assert_eq!(custom.gravity, Ramp::new(0.02, 0.0025, 3600));
    assert_eq!(
        RuleConfig {
            name: custom.name.clone(),
            gravity: custom.gravity,
            ..r.clone()
        },
        custom
    );
    let s1 = preset("tetra-league-s1").unwrap();
    assert_eq!(
        (s1.spins, s1.b2b_chaining, s1.b2b_charging),
        (SpinRule::TSpins, true, None)
    );
    assert_eq!(
        s1.all_clear,
        Some(AllClear {
            garbage: 10.0,
            b2b: 0,
            b2b_sends: true,
            b2b_dupes: false,
            charges: false
        })
    );
    assert_eq!(
        (s1.garbage.opener_phase, s1.garbage.special_bonus),
        (0, false)
    );
}

#[test]
fn json_uses_tetrio_option_strings() {
    let r = preset("classic").unwrap();
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["kickset"], "NRS");
    assert_eq!(v["bag"], "classic");
    assert_eq!(v["spins"], "none");
    assert_eq!(v["combo_table"], "none");
    assert_eq!(v["garbage"]["blocking"], "none");
    assert_eq!(v["mode"], "versus");
    let v = serde_json::to_value(RuleConfig::default()).unwrap();
    assert_eq!(v["kickset"], "SRS+");
    assert_eq!(v["spins"], "all-mini+");
    assert_eq!(v["objective"], "none");
    assert_eq!(v["garbage"]["blocking"], "combo blocking");
    let all: Vec<String> = SpinRule::ALL
        .iter()
        .map(|s| {
            serde_json::to_value(s)
                .unwrap()
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(
        all,
        [
            "T-spins",
            "T-spins+",
            "all",
            "all+",
            "all-mini",
            "all-mini+",
            "mini-only",
            "handheld",
            "stupid",
            "none"
        ]
    );
}

#[test]
fn partial_json_aliases_and_unknown_fields() {
    let r: RuleConfig = serde_json::from_str(
        r#"{"kickset": "TETR-X", "bag": "7+x-bag", "mode": "solo", "objective": {"lines": 40},
            "garbage": {"hole_size": 2, "multiplier": {"base": 1.5}}}"#,
    )
    .unwrap();
    assert_eq!(r.kickset, KickSet::TetraX);
    assert_eq!(r.bag, BagType::Bag7PlusX);
    assert_eq!(r.mode, Mode::Solo);
    assert_eq!(r.objective, Objective::Lines(40));
    let blitz: RuleConfig =
        serde_json::from_str(r#"{"objective": {"timed": {"frames": 7200}}}"#).unwrap();
    assert_eq!(blitz.objective, Objective::Timed { frames: 7200 });
    assert_eq!(r.garbage.hole_size, 2);
    assert_eq!(r.garbage.multiplier, Ramp::new(1.5, 0.0, 0));
    assert_eq!(r.garbage.cap_max, 40.0); // untouched defaults survive
    assert_eq!(r.board_width, 10);
    assert_eq!(serde_json::to_value(KickSet::TetraX).unwrap(), "TETRA-X");

    let err = serde_json::from_str::<RuleConfig>(r#"{"board_widht": 10}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("board_widht"), "{err}");
    assert!(serde_json::from_str::<RuleConfig>(r#"{"garbage": {"speeed": 1}}"#).is_err());
    assert!(serde_json::from_str::<RuleConfig>(r#"{"spins": "all-spin"}"#).is_err());
    assert!(serde_json::from_str::<RuleConfig>(r#"{"objective": {"line": 40}}"#).is_err());
    assert!(serde_json::from_str::<RuleConfig>(r#"{"mode": "sprint"}"#).is_err());
    assert_eq!(serde_json::to_value(Mode::QuickPlay).unwrap(), "quickplay");
}

#[test]
fn validate_reports_every_problem_with_field_names() {
    let mut r = RuleConfig {
        board_width: 3,
        board_height: 45,
        next_count: 8,
        lock_resets: 31,
        stock: 11,
        ..RuleConfig::default()
    };
    r.lock_delay.base = 0.0;
    r.gravity.base = -1.0;
    r.b2b_charging = Some(B2bCharging { at: 11, base: 3 });
    r.all_clear = Some(AllClear {
        garbage: f64::NAN,
        ..AllClear::default()
    });
    r.objective = Objective::Lines(0);
    r.garbage.entry_are = 0;
    r.garbage.receive_multiplier = -1.0;
    r.garbage.hole_size = 0;
    r.garbage.messiness_change = 1.5;
    r.garbage.messiness_inner = -0.1;
    r.garbage.cap.increase = f64::INFINITY;
    r.garbage.bombs = true;
    r.handling = Some(Handling {
        das: -1.0,
        ..Handling::default()
    });
    let errs = r.validate().unwrap_err();
    let expect = [
        "board_width: 3 is out of range (allowed: 4..=24)",
        "board_height: 45 is out of range (allowed: 1..=44)",
        "next_count: 8 is out of range (allowed: 1..=6)",
        "gravity.base: -1 is invalid (allowed: a finite number >= 0)",
        "lock_delay.base: 0 is invalid (allowed: a finite number >= 1)",
        "lock_resets: 31 is out of range (allowed: 0..=30)",
        "stock: 11 is out of range (allowed: 0..=10)",
        "b2b_charging.at: 11 is out of range (allowed: 0..=10)",
        "all_clear.garbage: NaN is invalid (allowed: a whole number >= 0)",
        "objective.lines: 0 is out of range",
        "garbage.entry_are: 0 is out of range (allowed: 1..=65535)",
        "garbage.receive_multiplier: -1 is invalid (allowed: a finite number >= 0)",
        "garbage.cap.increase: inf is invalid (allowed: a finite number >= 0)",
        "garbage.hole_size: 0 is out of range (allowed: 1..=3)",
        "garbage.messiness_change: 1.5 is out of range (allowed: 0..=1)",
        "garbage.messiness_inner: -0.1 is out of range (allowed: 0..=1)",
        "garbage.bombs: true is not supported",
        "handling.das: -1 is invalid",
    ];
    for e in expect {
        assert!(
            errs.iter().any(|m| m.starts_with(e)),
            "missing {e:?} in {errs:#?}"
        );
    }
    assert_eq!(errs.len(), expect.len(), "{errs:#?}");
    assert!(RuleConfig {
        board_width: 24,
        board_height: 44,
        ..RuleConfig::default()
    }
    .validate()
    .is_ok());
}

#[test]
fn ramp_tracker_matches_repeated_addition_and_closed_form() {
    let ramp = Ramp::new(1.0, 0.008, 10800);
    let mut t = RampTracker::new(&ramp);
    assert_eq!(t.advance_to(&ramp, 10800), 1.0);
    let mut expected = 1.0f64;
    for _ in 0..600 {
        expected += 0.008 / 60.0;
    }
    assert_eq!(t.advance_to(&ramp, 11400), expected);
    assert_eq!(t.frame, 11400);
    assert!((ramp.at(11400) - expected).abs() < 1e-12);
    assert_eq!(ramp.at(5), 1.0);
    // Going backwards is a no-op.
    assert_eq!(t.advance_to(&ramp, 100), expected);
}

#[test]
fn piece_and_spin_basics() {
    assert_eq!(
        serde_json::to_string(&Piece::ALL).unwrap(),
        r#"["Z","L","O","S","I","J","T"]"#
    );
    assert_eq!(serde_json::from_str::<Piece>(r#""T""#).unwrap(), Piece::T);
    for (i, p) in Piece::ALL.into_iter().enumerate() {
        assert_eq!(p as usize, i);
        assert_eq!(Piece::from_index(i), Some(p));
        assert_eq!(Piece::from_char(p.to_char()), Some(p));
        assert_eq!(Piece::from_char(p.to_char().to_ascii_lowercase()), Some(p));
    }
    assert_eq!(Piece::from_index(7), None);
    assert_eq!(Piece::from_char('X'), None);
    // the I5 (Quick Play's five-cell I) follows the tetrominoes: serde name "I5", character '5'
    assert_eq!(Piece::I5 as usize, 7);
    assert_eq!(serde_json::to_string(&Piece::I5).unwrap(), r#""I5""#);
    assert_eq!(serde_json::from_str::<Piece>(r#""I5""#).unwrap(), Piece::I5);
    let queue = vec![Piece::I5, Piece::T, Piece::I];
    let json = serde_json::to_string(&queue).unwrap();
    assert_eq!(json, r#"["I5","T","I"]"#);
    assert_eq!(serde_json::from_str::<Vec<Piece>>(&json).unwrap(), queue);
    assert_eq!(
        (Piece::I5.to_char(), Piece::from_char('5')),
        ('5', Some(Piece::I5))
    );
    assert!(Spin::None < Spin::Mini && Spin::Mini < Spin::Full);
    assert_eq!(serde_json::to_string(&Spin::Full).unwrap(), r#""full""#);
}

/// 4wide keeps the room's all-clear B2B semantics: choosing a preset only pushes the options it lists
/// (`clearRoomConfig` just clears the UI's unsaved marks, `pushRoomConfigString` emits `room.setconfig` with the
/// listed keys), and the 4wide string lists no `allclear_b2b_sends` / `allclear_b2b_dupes`, so a fresh room keeps
/// the server's values (sends true, dupes false). DECISION (NOTES.md §2.3), not the OptionsList defaults.
// src: TETR.IO client (tetrio.js 2026-12) "game-presets" input handler, pushRoomConfigString, room preset "4wide"
#[test]
fn four_wide_keeps_the_room_all_clear_semantics() {
    let r = preset("4wide").unwrap();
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
    assert_eq!(
        AllClear::default(),
        AllClear {
            garbage: 10.0,
            b2b: 0,
            b2b_sends: false,
            b2b_dupes: true,
            charges: false
        }
    );
}

/// The zenith bag's extras and its I5 follow the cancelling sickness (`cancelstreak`), which the client grows in every
/// mode but the engine tracks only in Quick Play, so validate() refuses the zenith bag elsewhere.
// src: TETR.IO client PopulateBag case "zenith" (`o = t.cancelstreak`, `o >= 40 && !t.zenith.hasseenI5 && …
// n.unshift("i5")`), FightLines (`t.cancelstreak += p`, not gated by zenith), Lock (`75 === stalepieces &&
// (cancelstreak += 5)`)
#[test]
fn the_zenith_bag_needs_quick_play() {
    let r = RuleConfig {
        bag: BagType::Zenith,
        ..RuleConfig::default()
    };
    assert_eq!(
        r.validate(),
        Err(vec![
            "bag: \"zenith\" is only allowed with mode \"quickplay\" (the engine tracks the cancelling sickness \
             that drives its extras and its I5 only in Quick Play)"
                .to_string()
        ])
    );
    let qp = preset("quick-play").unwrap();
    assert_eq!((qp.bag, qp.validate()), (BagType::Zenith, Ok(())));
}

/// Falling ramps: the gravity, garbage multiplier and cap increases must be >= 0 (the custom-room UI minimum; a
/// negative gincrease drives gravity below 0 and the piece stops falling); the lock-delay ramp, an engine extension,
/// may fall (`Game::lock_delay` clamps it at 1).
#[test]
fn ramp_increases_may_not_fall_except_lock_delay() {
    let mut r = RuleConfig {
        gravity: Ramp::new(0.5, -60.0, 0),
        lock_delay: Ramp::new(30.0, -1.0, 0),
        ..RuleConfig::default()
    };
    r.garbage.multiplier.increase = -0.001;
    r.garbage.cap.increase = -1.0;
    let errs = r.validate().unwrap_err();
    assert_eq!(
        errs,
        [
            "gravity.increase: -60 is invalid (allowed: a finite number >= 0)",
            "garbage.multiplier.increase: -0.001 is invalid (allowed: a finite number >= 0)",
            "garbage.cap.increase: -1 is invalid (allowed: a finite number >= 0)",
        ]
    );
    r.lock_delay.increase = f64::NAN;
    assert!(r
        .validate()
        .unwrap_err()
        .contains(&"lock_delay.increase: NaN is invalid (allowed: a finite number)".to_string()));
}
