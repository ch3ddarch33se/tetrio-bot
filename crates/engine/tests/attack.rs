//! Attack / B2B / surge / combo / all-clear tables for tetra-league-s2, tetra-league-s1 and custom.
//! Expected numbers are derived here by hand from the client's formulas (TETR.IO client AnnounceLines /
//! AnnounceClear, `constants.garbage`), not from the engine.

use tb_engine::attack::{
    base_attack, resolve, AttackEvents, AttackSink, Chunk, ChunkKind, Clear, ComboState,
};
use tb_engine::presets::preset;
use tb_engine::{
    AllClear, B2bCharging, ComboTable, GarbageBlocking, Piece, RuleConfig, Spin, SpinRule,
    TargetBonus,
};

fn rules(name: &str) -> RuleConfig {
    preset(name).unwrap()
}

fn base(r: &RuleConfig, lines: u8, spin: Spin, b2b: u32, combo: u32) -> f64 {
    base_attack(r, lines, spin, Piece::T, b2b, combo, 0).0
}

fn clear(piece: Piece, lines: u8, spin: Spin) -> Clear {
    Clear {
        piece,
        lines,
        spin,
        pc: false,
        garbage_cleared: 0,
    }
}

fn run(r: &RuleConfig, st: &mut ComboState, c: Clear, multiplier: f64) -> AttackEvents {
    let mut floor = |x: f64| x.floor() as u16;
    resolve(r, st, &mut 0.0, &c, multiplier, 0, &mut floor)
}

/// Non-zero chunk amounts in dispatch order.
fn amounts(ev: &AttackEvents) -> Vec<u16> {
    ev.chunks.amounts().as_slice().to_vec()
}

/// The B2B chaining bonus: floor(1 + ln1p(0.8 b)) + (b == 1 ? 0 : (1 + frac(ln1p(0.8 b))) / 3).
fn chain_bonus(b: u32) -> f64 {
    let l = (b as f64 * 0.8).ln_1p();
    (1.0 + l).floor() + if b == 1 { 0.0 } else { (1.0 + l.fract()) / 3.0 }
}

#[test]
fn base_table_without_bonuses() {
    for name in ["custom", "tetra-league-s1", "tetra-league-s2"] {
        let r = rules(name);
        let none = [0.0, 0.0, 1.0, 2.0, 4.0, 5.0, 6.0, 7.0];
        // NOTES.md §2.3: TSPIN_MINI_QUAD is 4; minis with 5+ lines use the spin value (TETR.IO client
        // `constants.garbage`)
        let mini = [0.0, 0.0, 1.0, 2.0, 4.0, 12.0, 14.0, 16.0];
        let full = [0.0, 2.0, 4.0, 6.0, 10.0, 12.0, 14.0, 16.0];
        for lines in 0..8u8 {
            let l = lines as usize;
            assert_eq!(
                base(&r, lines, Spin::None, 0, 0),
                none[l],
                "{name} {lines} lines"
            );
            assert_eq!(
                base(&r, lines, Spin::Mini, 0, 0),
                mini[l],
                "{name} mini {lines}"
            );
            assert_eq!(
                base(&r, lines, Spin::Full, 0, 0),
                full[l],
                "{name} spin {lines}"
            );
        }
    }
}

#[test]
fn handheld_halves_non_t_spins() {
    let r = RuleConfig {
        spins: SpinRule::Handheld,
        ..RuleConfig::default()
    };
    assert_eq!(base_attack(&r, 2, Spin::Full, Piece::S, 0, 0, 0).0, 2.0);
    assert_eq!(base_attack(&r, 2, Spin::Full, Piece::T, 0, 0, 0).0, 4.0);
    assert_eq!(base_attack(&r, 2, Spin::None, Piece::S, 0, 0, 0).0, 1.0);
    // Other rules never halve.
    assert_eq!(
        base_attack(&rules("custom"), 2, Spin::Full, Piece::S, 0, 0, 0).0,
        4.0
    );
}

#[test]
fn b2b_chaining_values() {
    let r = rules("tetra-league-s1");
    assert!(r.b2b_chaining);
    // Rounded values of the formula, computed by hand (ln 1.8, ln 2.6, ln 3.4, ln 7.4, ln 20.2).
    let hand = [
        (1, 1.0),
        (2, 1.651837),
        (3, 2.407925),
        (8, 3.333827),
        (24, 4.335228),
    ];
    for (b, want) in hand {
        let got = base(&r, 4, Spin::None, b, 0) - 4.0;
        assert!((got - want).abs() < 1e-6, "b2b {b}: {got} vs {want}");
        assert!((got - chain_bonus(b)).abs() < 1e-12, "b2b {b}");
    }
    // No bonus at b2b 0 or without lines.
    assert_eq!(base(&r, 4, Spin::None, 0, 0), 4.0);
    assert_eq!(base(&r, 0, Spin::Full, 5, 0), 0.0);
    // S2 and custom give a flat +1.
    for name in ["tetra-league-s2", "custom"] {
        for b in [1, 2, 3, 8, 24] {
            assert_eq!(base(&rules(name), 4, Spin::None, b, 0), 5.0);
            assert_eq!(base(&rules(name), 2, Spin::Full, b, 0), 5.0);
        }
    }
}

/// `b2b_extras`: the flat bonus is +2 for quads and spin doubles or more (minis count as spins), +1 otherwise;
/// chaining ignores it.
// src: TETR.IO client AnnounceLines (`b2bextras && (4 === s || s >= 2 && r)`)
#[test]
fn b2b_extras() {
    let mut r = RuleConfig {
        b2b_extras: true,
        ..RuleConfig::default()
    };
    assert_eq!(base(&r, 4, Spin::None, 1, 0), 4.0 + 2.0);
    assert_eq!(base(&r, 2, Spin::Full, 1, 0), 4.0 + 2.0);
    assert_eq!(base(&r, 2, Spin::Mini, 1, 0), 1.0 + 2.0);
    assert_eq!(base(&r, 1, Spin::Full, 1, 0), 2.0 + 1.0);
    assert_eq!(base(&r, 5, Spin::None, 1, 0), 5.0 + 1.0);
    r.b2b_chaining = true;
    assert_eq!(base(&r, 4, Spin::None, 2, 0), 4.0 + chain_bonus(2));
}

#[test]
fn multiplier_combo_with_log_floor() {
    let r = rules("tetra-league-s2");
    assert_eq!(r.combo_table, ComboTable::Multiplier);
    for combo in 1..20u32 {
        for (lines, spin, g0) in [
            (1, Spin::None, 0.0),
            (2, Spin::None, 1.0),
            (2, Spin::Full, 4.0),
        ] {
            let mut want: f64 = g0 * (1.0 + 0.25 * combo as f64);
            if combo > 1 {
                want = want.max((combo as f64 * 1.25).ln_1p());
            }
            let got = base(&r, lines, spin, 0, combo);
            assert!(
                (got - want).abs() < 1e-12,
                "combo {combo} lines {lines}: {got} vs {want}"
            );
        }
    }
    // Hand-checked points: singles send floor(ln1p(1.25 c)) from combo 2 on.
    assert_eq!(base(&r, 1, Spin::None, 0, 1), 0.0);
    assert!((base(&r, 1, Spin::None, 0, 2) - 1.252763).abs() < 1e-6);
    assert!((base(&r, 1, Spin::None, 0, 5) - 1.981001).abs() < 1e-6);
    assert!((base(&r, 1, Spin::None, 0, 8) - 2.397895).abs() < 1e-6);
    assert_eq!(base(&r, 2, Spin::None, 0, 3), 1.75); // 1.75 > ln1p(3.75) = 1.558
                                                     // Through resolve: combo 4 single (st.combo 3 -> 4): floor(ln 6) = 1.
    let mut st = ComboState {
        b2b: -1,
        combo: 3,
        blighted: false,
    };
    assert_eq!(
        amounts(&run(&r, &mut st, clear(Piece::L, 1, Spin::None), 1.0)),
        [1]
    );
    assert_eq!(st.combo, 4);
}

#[test]
fn guideline_combo_tables() {
    let classic = [0., 1., 1., 2., 2., 3., 3., 4., 4., 4., 5.];
    let modern = [0., 1., 1., 2., 2., 2., 3., 3., 3., 3., 3., 3., 4.];
    for (table, values) in [
        (ComboTable::ClassicGuideline, &classic[..]),
        (ComboTable::ModernGuideline, &modern[..]),
    ] {
        let r = RuleConfig {
            combo_table: table,
            ..RuleConfig::default()
        };
        for combo in 1..25u32 {
            let bonus = values[(combo as usize - 1).min(values.len() - 1)];
            assert_eq!(
                base(&r, 2, Spin::None, 0, combo),
                1.0 + bonus,
                "{table:?} {combo}"
            );
        }
        assert_eq!(base(&r, 2, Spin::None, 0, 0), 1.0);
    }
    let r = RuleConfig {
        combo_table: ComboTable::None,
        ..RuleConfig::default()
    };
    assert_eq!(base(&r, 2, Spin::None, 0, 9), 1.0);
    // NOTES.md §2.3: with no combo table the combo counter never moves (TETR.IO client `"none" !== combotable &&
    // combo++`).
    let mut st = ComboState::default();
    for _ in 0..3 {
        run(&r, &mut st, clear(Piece::O, 2, Spin::None), 1.0);
        assert_eq!(st.combo, -1);
    }
    // enforced-delays ships the classic table.
    assert_eq!(base(&rules("enforced-delays"), 1, Spin::None, 0, 11), 5.0);
}

#[test]
fn counters_follow_the_lock_rules() {
    let r = rules("custom");
    let mut st = ComboState::default();
    run(&r, &mut st, clear(Piece::I, 4, Spin::None), 1.0);
    assert_eq!(
        st,
        ComboState {
            b2b: 0,
            combo: 0,
            blighted: false
        }
    );
    let ev = run(&r, &mut st, clear(Piece::T, 2, Spin::Full), 1.0);
    assert_eq!(
        st,
        ComboState {
            b2b: 1,
            combo: 1,
            blighted: false
        }
    );
    // TSD 4 + B2B 1, x1.25 for combo 1 = 6.25 -> 6
    assert_eq!(amounts(&ev), [6]);
    // A mini counts as difficult.
    run(&r, &mut st, clear(Piece::T, 1, Spin::Mini), 1.0);
    assert_eq!(
        st,
        ComboState {
            b2b: 2,
            combo: 2,
            blighted: false
        }
    );
    // No lines: combo resets, b2b kept.
    let ev = run(&r, &mut st, clear(Piece::T, 0, Spin::Full), 1.0);
    assert_eq!(
        st,
        ComboState {
            b2b: 2,
            combo: -1,
            blighted: false
        }
    );
    assert!(ev.chunks.as_slice().is_empty() && ev.b2b_broken_from.is_none());
    // A plain clear breaks the chain (client btb 3 is not above b2bcharge_at 4: no surge).
    let ev = run(&r, &mut st, clear(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(
        st,
        ComboState {
            b2b: -1,
            combo: 0,
            blighted: false
        }
    );
    assert_eq!(ev.b2b_broken_from, Some(2));
    assert_eq!((ev.surge, amounts(&ev)), (0, vec![1]));
}

#[test]
fn s2_surge() {
    let r = rules("tetra-league-s2");
    // B2B x4 broken by a double: surge (4 - 4 + 3 + 1) = 4 split [1, 1, 2], then the double's own 1.
    let mut st = ComboState {
        b2b: 4,
        combo: -1,
        blighted: false,
    };
    let ev = run(&r, &mut st, clear(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(ev.surge, 4);
    assert_eq!(amounts(&ev), [1, 1, 2, 1]);
    let kinds: Vec<ChunkKind> = ev.chunks.as_slice().iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [
            ChunkKind::Surge,
            ChunkKind::Surge,
            ChunkKind::Surge,
            ChunkKind::Main
        ]
    );
    assert_eq!(ev.b2b_broken_from, Some(4));
    assert_eq!(st.b2b, -1);
    // B2B x3 broken: 3 + 1 > 4 fails, no surge.
    let mut st = ComboState {
        b2b: 3,
        combo: -1,
        blighted: false,
    };
    let ev = run(&r, &mut st, clear(Piece::O, 1, Spin::None), 1.0);
    assert_eq!((ev.surge, amounts(&ev)), (0, vec![]));
    // The single still fights (a 0-line chunk: the lock cleared lines).
    assert_eq!(
        ev.chunks.as_slice(),
        [Chunk {
            kind: ChunkKind::Main,
            amount: 0
        }]
    );
    // Larger chains and the multiplier: s = floor((b - 4 + 3 + 1) * m), parts round(s/3), round(s/3), rest.
    for (b, m) in [(5, 1.0), (10, 1.0), (10, 1.5), (17, 1.0), (30, 1.24)] {
        let mut st = ComboState {
            b2b: b,
            combo: -1,
            blighted: false,
        };
        let ev = run(&r, &mut st, clear(Piece::O, 1, Spin::None), m);
        let s = ((b as f64 - 4.0 + 3.0 + 1.0) * m).floor();
        let third = (s / 3.0).round();
        let parts: Vec<u16> = [third, third, s - 2.0 * third]
            .iter()
            .map(|&v| v as u16)
            .collect();
        assert_eq!(ev.surge as f64, s);
        let parts: Vec<u16> = parts.into_iter().filter(|&p| p > 0).collect();
        assert_eq!(amounts(&ev), parts, "b2b {b} x{m}");
    }
    // 10 -> [3, 3, 4]; 15 (x1.5) -> [5, 5, 5]
    let mut st = ComboState {
        b2b: 10,
        combo: -1,
        blighted: false,
    };
    assert_eq!(
        amounts(&run(&r, &mut st, clear(Piece::O, 1, Spin::None), 1.0)),
        [3, 3, 4]
    );
    // S1 and arcade never surge (charging off).
    for name in ["tetra-league-s1", "arcade"] {
        let mut st = ComboState {
            b2b: 10,
            combo: -1,
            blighted: false,
        };
        let ev = run(&rules(name), &mut st, clear(Piece::O, 1, Spin::None), 1.0);
        assert_eq!(ev.surge, 0);
    }
}

#[test]
fn all_clears() {
    let pc = |piece, lines, spin| Clear {
        pc: true,
        ..clear(piece, lines, spin)
    };
    // S2: all clear = 5 lines and +1 B2B instead of the usual +1.
    let r = rules("tetra-league-s2");
    let mut st = ComboState::default();
    let ev = run(&r, &mut st, pc(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(st.b2b, 0);
    assert_eq!(amounts(&ev), [1, 5]);
    assert_eq!(ev.chunks.as_slice()[1].kind, ChunkKind::AllClear);
    let mut st = ComboState {
        b2b: 2,
        combo: -1,
        blighted: false,
    };
    let ev = run(&r, &mut st, pc(Piece::I, 4, Spin::None), 1.0);
    assert_eq!(st.b2b, 3);
    assert_eq!(amounts(&ev), [5, 5]); // quad 4 + flat B2B 1, then the all clear
    let ev = run(
        &r,
        &mut ComboState::default(),
        pc(Piece::O, 2, Spin::None),
        1.5,
    );
    assert_eq!(amounts(&ev), [1, 7]); // floor(1.5), floor(7.5)
                                      // S1 / arcade: 10 lines and no B2B change; a plain all clear still breaks B2B.
    for name in ["tetra-league-s1", "arcade"] {
        let mut st = ComboState {
            b2b: 1,
            combo: -1,
            blighted: false,
        };
        let ev = run(&rules(name), &mut st, pc(Piece::O, 2, Spin::None), 1.0);
        assert_eq!(st.b2b, -1, "{name}");
        assert_eq!(amounts(&ev), [1, 10], "{name}");
    }
    // all_clear off: nothing extra.
    let r = RuleConfig {
        all_clear: None,
        ..RuleConfig::default()
    };
    let ev = run(
        &r,
        &mut ComboState::default(),
        pc(Piece::O, 2, Spin::None),
        1.0,
    );
    assert_eq!(amounts(&ev), [1]);
}

fn with_all_clear(b2b: u8, b2b_sends: bool, b2b_dupes: bool, charges: bool) -> RuleConfig {
    RuleConfig {
        all_clear: Some(AllClear {
            garbage: 0.0,
            b2b,
            b2b_sends,
            b2b_dupes,
            charges,
        }),
        ..RuleConfig::default()
    }
}

/// All-clear B2B options. `a` = B2B increment = all_clear.b2b + (quad or spin); without dupes
/// `a = max(all_clear.b2b, a − all_clear.b2b)`; with charges `a = max(a, at + 1 − btb)`; the B2B bonus needs
/// `sends || a != all_clear.b2b` (client btb = b2b + 1).
// src: TETR.IO client AnnounceLines (allclear_b2b, allclear_b2b_dupes, allclear_b2b_sends, allclear_charges)
#[test]
fn all_clear_b2b_options() {
    let pc = |piece, lines, spin| Clear {
        pc: true,
        ..clear(piece, lines, spin)
    };
    // quad all clear with all_clear.b2b 2: dupes ⇒ a = 2 + 1 = 3; no dupes ⇒ a = max(2, 3 − 2) = 2.
    let mut st = ComboState::default();
    run(
        &with_all_clear(2, true, true, false),
        &mut st,
        pc(Piece::I, 4, Spin::None),
        1.0,
    );
    assert_eq!(st.b2b, 2);
    let mut st = ComboState::default();
    run(
        &with_all_clear(2, true, false, false),
        &mut st,
        pc(Piece::I, 4, Spin::None),
        1.0,
    );
    assert_eq!(st.b2b, 1);
    // double all clear from btb 2 (b2b 1), all_clear.b2b 1: a = 1 → btb 3 > 1. With sends the double gets the
    // flat +1 (1 + 1 = 2), without sends `a == all_clear.b2b` withholds it.
    for (sends, want) in [(true, 2), (false, 1)] {
        let mut st = ComboState {
            b2b: 1,
            combo: -1,
            blighted: false,
        };
        let ev = run(
            &with_all_clear(1, sends, false, false),
            &mut st,
            pc(Piece::O, 2, Spin::None),
            1.0,
        );
        assert_eq!(st.b2b, 2);
        assert_eq!(amounts(&ev), [want], "sends {sends}");
    }
    // A quad all clear without sends: a = max(1, 2 − 1) = 1 = all_clear.b2b, so no bonus either.
    let mut st = ComboState {
        b2b: 1,
        combo: -1,
        blighted: false,
    };
    let ev = run(
        &with_all_clear(1, false, false, false),
        &mut st,
        pc(Piece::I, 4, Spin::None),
        1.0,
    );
    assert_eq!(amounts(&ev), [4]);
    // charges (charging {at 4, base 3}): an all clear from btb 0 jumps to at + 1 = 5 (b2b 4).
    let r = with_all_clear(1, true, false, true);
    assert_eq!(r.b2b_charging, Some(B2bCharging { at: 4, base: 3 }));
    let mut st = ComboState::default();
    run(&r, &mut st, pc(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(st.b2b, 4);
    // ... and from btb 7 it adds the plain increment.
    let mut st = ComboState {
        b2b: 6,
        combo: -1,
        blighted: false,
    };
    run(&r, &mut st, pc(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(st.b2b, 7);
}

#[test]
fn special_bonus() {
    let with_garbage = |piece, lines, spin| Clear {
        garbage_cleared: 1,
        ..clear(piece, lines, spin)
    };
    let s2 = rules("tetra-league-s2");
    let atk = |r: &RuleConfig, c| amounts(&run(r, &mut ComboState::default(), c, 1.0));
    assert_eq!(atk(&s2, with_garbage(Piece::T, 2, Spin::Full)), [5]);
    assert_eq!(atk(&s2, with_garbage(Piece::I, 4, Spin::None)), [5]);
    // A mini that sends nothing still sends the +1.
    assert_eq!(atk(&s2, with_garbage(Piece::T, 1, Spin::Mini)), [1]);
    // Not for plain clears or clears without garbage, and (NOTES.md §2.3, client `4 === lines || spin`) not for a plain
    // penta: 5 + 0.
    assert_eq!(atk(&s2, with_garbage(Piece::O, 2, Spin::None)), [1]);
    assert_eq!(atk(&s2, clear(Piece::T, 2, Spin::Full)), [4]);
    assert_eq!(atk(&s2, with_garbage(Piece::I, 5, Spin::None)), [5]);
    // S1 / arcade: off.
    for name in ["tetra-league-s1", "arcade"] {
        assert_eq!(
            atk(&rules(name), with_garbage(Piece::T, 2, Spin::Full)),
            [4]
        );
    }
    // The bonus is added after rounding: floor(4 * 1.3) + 1 = 6.
    let ev = run(
        &s2,
        &mut ComboState::default(),
        with_garbage(Piece::T, 2, Spin::Full),
        1.3,
    );
    assert_eq!(amounts(&ev), [6]);
}

/// The attack cap limits the main attack (special bonus included), not the surge or the all clear.
// src: TETR.IO client AnnounceLines (`garbageattackcap && (A = min(garbageattackcap, A))`)
#[test]
fn attack_cap() {
    let mut r = rules("tetra-league-s2");
    r.garbage.attack_cap = 3;
    let mut st = ComboState {
        b2b: 9,
        combo: -1,
        blighted: false,
    };
    // surge (10 − 4 + 3) = 9 → [3, 3, 3]; the double sends 1 (under the cap)
    let ev = run(&r, &mut st, clear(Piece::O, 2, Spin::None), 1.0);
    assert_eq!(amounts(&ev), [3, 3, 3, 1]);
    let with_garbage = Clear {
        garbage_cleared: 1,
        ..clear(Piece::T, 2, Spin::Full)
    };
    // TSD 4 + special 1 = 5 → 3
    let ev = run(&r, &mut ComboState::default(), with_garbage, 1.0);
    assert_eq!(amounts(&ev), [3]);
    // quad all clear: 4 → 3, the all clear's 5 stays
    let pc = Clear {
        pc: true,
        ..clear(Piece::I, 4, Spin::None)
    };
    let ev = run(&r, &mut ComboState::default(), pc, 1.0);
    assert_eq!(amounts(&ev), [3, 5]);
}

/// Records every rounding and every dispatched chunk with the bonus in effect.
#[derive(Default)]
struct Recorder {
    rounded: Vec<f64>,
    chunks: Vec<(Chunk, f64)>,
}

impl AttackSink for Recorder {
    fn round(&mut self, x: f64) -> u16 {
        self.rounded.push(x);
        x.floor() as u16
    }

    fn dispatch(&mut self, chunk: Chunk, garbage_bonus: f64) {
        self.chunks.push((chunk, garbage_bonus));
    }
}

/// Defensive target bonus: a line clear stores `e × multiplier` (after its surge parts were dispatched with
/// the old value); a lock without lines keeps it; the main attack and the all clear see the new value.
// src: TETR.IO client AnnounceLines (`garbagebonus = e × garbagemultiplier`), FightLines (NOTES.md §2.3)
#[test]
fn defensive_bonus_is_stored_and_dispatched() {
    let r = RuleConfig {
        garbage: tb_engine::GarbageRules {
            target_bonus: TargetBonus::Defensive,
            ..RuleConfig::default().garbage
        },
        ..RuleConfig::default()
    };
    let mut bonus = 0.0;
    let mut st = ComboState::default();
    let mut rec = Recorder::default();
    // 3 enemies (e = 3), multiplier 2: bonus 6; the double sends 1 × 2
    resolve(
        &r,
        &mut st,
        &mut bonus,
        &clear(Piece::O, 2, Spin::None),
        2.0,
        3,
        &mut rec,
    );
    assert_eq!(bonus, 6.0);
    assert_eq!(rec.chunks[0].1, 6.0);
    // no lines: kept
    resolve(
        &r,
        &mut st,
        &mut bonus,
        &clear(Piece::O, 0, Spin::None),
        1.0,
        1,
        &mut rec,
    );
    assert_eq!(bonus, 6.0);
    // B2B 5 broken by a single with 1 enemy: surge parts carry the old bonus, the main chunk the new 0
    st.b2b = 5;
    let mut rec = Recorder::default();
    resolve(
        &r,
        &mut st,
        &mut bonus,
        &clear(Piece::O, 1, Spin::None),
        1.0,
        1,
        &mut rec,
    );
    assert_eq!(bonus, 0.0);
    let seen: Vec<(ChunkKind, f64)> = rec.chunks.iter().map(|&(c, b)| (c.kind, b)).collect();
    assert_eq!(
        seen,
        [
            (ChunkKind::Surge, 6.0),
            (ChunkKind::Surge, 6.0),
            (ChunkKind::Surge, 6.0),
            (ChunkKind::Main, 0.0)
        ]
    );
}

/// `blocks_entry`: combo blocking with lines or attack; never under limited blocking or none.
// src: TETR.IO client end of AnnounceLines (NOTES.md §2.3)
#[test]
fn blocking_flag() {
    let mut r = RuleConfig::default();
    assert_eq!(r.garbage.blocking, GarbageBlocking::ComboBlocking);
    let lines = |r: &RuleConfig, n| {
        run(
            r,
            &mut ComboState::default(),
            clear(Piece::O, n, Spin::None),
            1.0,
        )
    };
    assert!(lines(&r, 1).blocks_entry);
    assert!(!lines(&r, 0).blocks_entry);
    for b in [GarbageBlocking::LimitedBlocking, GarbageBlocking::None] {
        r.garbage.blocking = b;
        assert!(!lines(&r, 2).blocks_entry, "{b:?}");
    }
}

#[test]
fn round_called_once_for_the_main_event() {
    // The main event goes through the game's rounding exactly once (the surge is floored, never rounded).
    let r = rules("tetra-league-s1");
    let mut rec = Recorder::default();
    let mut st = ComboState {
        b2b: 1,
        combo: 1,
        blighted: false,
    };
    resolve(
        &r,
        &mut st,
        &mut 0.0,
        &clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &mut rec,
    );
    // TSD 4 + chain bonus(2) = 5.65..., combo 2 multiplier 1.5
    assert_eq!(rec.rounded.len(), 1);
    assert!((rec.rounded[0] - (4.0 + chain_bonus(2)) * 1.5).abs() < 1e-12);
}

#[test]
fn target_bonus() {
    let mut r = rules("custom");
    let table = [
        (0, 0.0),
        (1, 0.0),
        (2, 1.0),
        (3, 3.0),
        (4, 5.0),
        (5, 7.0),
        (6, 9.0),
        (20, 9.0),
    ];
    for (enemies, bonus) in table {
        r.garbage.target_bonus = tb_engine::TargetBonus::Offensive;
        assert_eq!(
            base_attack(&r, 2, Spin::None, Piece::O, 0, 0, enemies),
            (1.0 + bonus, 0.0)
        );
        assert_eq!(
            base_attack(&r, 0, Spin::None, Piece::O, 0, 0, enemies),
            (0.0, 0.0)
        );
        r.garbage.target_bonus = tb_engine::TargetBonus::Defensive;
        assert_eq!(
            base_attack(&r, 2, Spin::None, Piece::O, 0, 0, enemies),
            (1.0, bonus)
        );
        r.garbage.target_bonus = tb_engine::TargetBonus::None;
        assert_eq!(
            base_attack(&r, 2, Spin::None, Piece::O, 0, 0, enemies),
            (1.0, 0.0)
        );
    }
}

/// Zero-line surge parts are not dispatched: each dispatched chunk is a FightLines call that spends the
/// cancel-only budgets (defensive bonus) again. Charging {at 4, base 0}: breaking btb 5 gives n = 5 − 4 + 0 = 1,
/// parts [round(1/3), round(1/3), 1 − 0] = [0, 0, 1]: one surge chunk; btb 6 gives n = 2, parts [1, 1, 0].
// src: TETR.IO client AnnounceLines (`s = [round(n/3), round(n/3), n − 2·round(n/3)]; for (const n of s) if (n)
// switch (garbageblocking) { … FightLines(n) … }`)
#[test]
fn zero_surge_parts_are_not_dispatched() {
    let r = RuleConfig {
        b2b_charging: Some(B2bCharging { at: 4, base: 0 }),
        garbage: tb_engine::GarbageRules {
            target_bonus: TargetBonus::Defensive,
            ..RuleConfig::default().garbage
        },
        ..RuleConfig::default()
    };
    for (b2b, want) in [(4i16, vec![1u16]), (5, vec![1, 1])] {
        let mut st = ComboState {
            b2b,
            combo: -1,
            blighted: false,
        };
        let mut rec = Recorder::default();
        let mut bonus = 3.0;
        let ev = resolve(
            &r,
            &mut st,
            &mut bonus,
            &clear(Piece::O, 1, Spin::None),
            1.0,
            3,
            &mut rec,
        );
        assert_eq!(
            ev.surge as usize,
            want.iter().map(|&x| x as usize).sum::<usize>()
        );
        let surges: Vec<(u16, f64)> = rec
            .chunks
            .iter()
            .filter(|(c, _)| c.kind == ChunkKind::Surge)
            .map(|&(c, b)| (c.amount, b))
            .collect();
        assert_eq!(
            surges,
            want.iter().map(|&a| (a, 3.0)).collect::<Vec<_>>(),
            "b2b {b2b}"
        );
    }
}
