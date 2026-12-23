//! Named spin positions: hand-drawn boards plus the exact input sequence from spawn (SRS+).

use tb_engine::movement::{detect_spin, drop_to_floor, is_immobile, try_rotate, try_shift};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::{Board, KickSet, Piece, PieceState, RotDir, RuleConfig, Spin, SpinRule};

#[derive(Clone, Copy, Debug)]
enum In {
    L,
    R,
    DasL,
    DasR,
    Drop,
    Cw,
    Ccw,
    Flip,
}

fn mirror_input(i: In) -> In {
    match i {
        In::L => In::R,
        In::R => In::L,
        In::DasL => In::DasR,
        In::DasR => In::DasL,
        In::Cw => In::Ccw,
        In::Ccw => In::Cw,
        other => other,
    }
}

struct Outcome {
    state: PieceState,
    spin: Spin,
    kick_index: u8,
    fin_or_tst: bool,
}

/// Plays `inputs` from spawn. Every input must succeed. Spin is evaluated after each rotation and reset by any
/// successful move or drop (as the game does).
fn play(board: &Board, rules: &RuleConfig, piece: Piece, inputs: &[In]) -> Outcome {
    let mut s = spawn_state(rules, piece);
    let mut out = Outcome {
        state: s,
        spin: Spin::None,
        kick_index: 0,
        fin_or_tst: false,
    };
    for &i in inputs {
        let rot = match i {
            In::Cw => Some(RotDir::Cw),
            In::Ccw => Some(RotDir::Ccw),
            In::Flip => Some(RotDir::Flip),
            _ => None,
        };
        if let Some(dir) = rot {
            let r =
                try_rotate(board, rules, s, dir).unwrap_or_else(|| panic!("{i:?} failed at {s:?}"));
            s = r.state;
            out.spin = detect_spin(board, rules, s, r.fin_or_tst);
            out.kick_index = r.kick_index;
            out.fin_or_tst = r.fin_or_tst;
            continue;
        }
        let next = match i {
            In::L => try_shift(board, rules, s, -1),
            In::R => try_shift(board, rules, s, 1),
            In::DasL | In::DasR => {
                let dx = if matches!(i, In::DasL) { -1 } else { 1 };
                let mut t = try_shift(board, rules, s, dx);
                while let Some(n) = t.and_then(|n| try_shift(board, rules, n, dx)) {
                    t = Some(n);
                }
                t
            }
            _ => Some(drop_to_floor(board, rules, s)).filter(|t| *t != s),
        };
        s = next.unwrap_or_else(|| panic!("{i:?} failed at {s:?}"));
        out.spin = Spin::None;
    }
    out.state = s;
    out
}

/// Places the piece and returns the number of cleared lines.
fn lock(board: &Board, rules: &RuleConfig, s: PieceState) -> u8 {
    let mut b = board.clone();
    b.place(cells(rules.kickset, s.piece, s.rot), s.x, s.y);
    b.clear_lines().0
}

fn mirror(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|r| r.chars().rev().collect()).collect()
}

struct Case {
    name: &'static str,
    rows: &'static [&'static str],
    inputs: &'static [In],
    spin: Spin,
    lines: u8,
    kick_index: u8,
    fin_or_tst: bool,
    /// Also run the left-right mirror image (inputs mirrored).
    mirrored: bool,
}

fn run(case: &Case, rules: &RuleConfig) {
    let variants: Vec<(Vec<String>, Vec<In>)> = std::iter::once((
        case.rows.iter().map(|s| s.to_string()).collect(),
        case.inputs.to_vec(),
    ))
    .chain(case.mirrored.then(|| {
        (
            mirror(case.rows),
            case.inputs.iter().map(|&i| mirror_input(i)).collect(),
        )
    }))
    .collect();
    for (rows, inputs) in variants {
        let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
        let board = Board::from_strings(&refs);
        let o = play(&board, rules, Piece::T, &inputs);
        let name = format!("{} {:?}", case.name, inputs);
        assert_eq!(o.spin, case.spin, "{name}: spin");
        assert_eq!(o.kick_index, case.kick_index, "{name}: kick index");
        assert_eq!(o.fin_or_tst, case.fin_or_tst, "{name}: fin/tst flag");
        assert_eq!(lock(&board, rules, o.state), case.lines, "{name}: lines");
    }
}

use In::*;

const TSD: Case = Case {
    name: "TSD",
    rows: &[
        "####......", //
        "###...####",
        "####.#####",
    ],
    inputs: &[Cw, Drop, Cw],
    spin: Spin::Full,
    lines: 2,
    kick_index: 0,
    fin_or_tst: false,
    mirrored: false,
};

const TSS: Case = Case {
    name: "TSS",
    rows: &[
        "####......", //
        ".##...####",
        "####.#####",
    ],
    inputs: &[Cw, Drop, Cw],
    spin: Spin::Full,
    lines: 1,
    kick_index: 0,
    fin_or_tst: false,
    mirrored: false,
};

/// TST twist: 0→3 with kick (+1, +2); 4 corners.
const TST: Case = Case {
    name: "TST",
    rows: &[
        "....######", //
        ".....#####",
        "####.#####",
        "###..#####",
        "####.#####",
    ],
    inputs: &[DasL, Drop, R, R, Ccw],
    spin: Spin::Full,
    lines: 3,
    kick_index: 4,
    fin_or_tst: true,
    mirrored: true,
};

/// Fin TSD: 2→3 with kick (+1, +2); the corners alone say mini (top-left empty), the kick upgrades it.
const FIN: Case = Case {
    name: "Fin",
    rows: &[
        "...##.....", //
        ".....#####",
        ".....#####",
        "###..#####",
        "####.#####",
    ],
    inputs: &[Flip, DasL, Drop, R, R, Cw],
    spin: Spin::Full,
    lines: 2,
    kick_index: 4,
    fin_or_tst: true,
    mirrored: true,
};

/// Neo TSD: 0→1 with kick (−1, +2) under a one-cell roof.
const NEO: Case = Case {
    name: "Neo",
    rows: &[
        ".....#....", //
        "#####.....",
        ".####.####",
        "#####..###",
        "#####.####",
    ],
    inputs: &[DasR, L, Drop, L, Cw],
    spin: Spin::Full,
    lines: 2,
    kick_index: 4,
    fin_or_tst: true,
    mirrored: true,
};

/// Mini TSS against the wall: 0→1 kick (−1, 0); out-of-bounds corners count, top-right front corner empty.
const MINI_TSS_WALL: Case = Case {
    name: "mini TSS at wall",
    rows: &[
        "...#######", //
        ".#########",
    ],
    inputs: &[DasL, Drop, Cw],
    spin: Spin::Mini,
    lines: 1,
    kick_index: 1,
    fin_or_tst: false,
    mirrored: true,
};

/// Mini TSD next to the wall: 2→1 with kick (0, +2) (not a fin/TST kick), front corner top-right empty.
const MINI_TSD_WALL: Case = Case {
    name: "mini TSD at wall",
    rows: &[
        ".#........", //
        "..........",
        "#.........",
        "#..#######",
        "#.########",
    ],
    inputs: &[Flip, Drop, DasL, Ccw],
    spin: Spin::Mini,
    lines: 2,
    kick_index: 3,
    fin_or_tst: false,
    mirrored: true,
};

/// Control: the TSD slot without the overhang has only 2 corners after the final rotation.
const CONTROL_TWO_CORNERS: Case = Case {
    name: "control: 2 corners",
    rows: &[
        "###...####", //
        "####.#####",
    ],
    inputs: &[Cw, Drop, Cw],
    spin: Spin::None,
    lines: 2,
    kick_index: 0,
    fin_or_tst: false,
    mirrored: false,
};

/// Control: a rotation in the air (piece can still fall) is never a spin.
const CONTROL_AIR: Case = Case {
    name: "control: in the air",
    rows: &["####.#####"],
    inputs: &[Cw, Cw],
    spin: Spin::None,
    lines: 0,
    kick_index: 0,
    fin_or_tst: false,
    mirrored: false,
};

#[test]
fn named_t_spins_under_t_spins_rule() {
    // the default (custom room, SRS+, 180 allowed) with the T-spin rule
    let rules = RuleConfig {
        spins: SpinRule::TSpins,
        ..RuleConfig::default()
    };
    assert_eq!(rules.kickset, KickSet::SrsPlus);
    for c in [
        &TSD,
        &TSS,
        &TST,
        &FIN,
        &NEO,
        &MINI_TSS_WALL,
        &MINI_TSD_WALL,
        &CONTROL_TWO_CORNERS,
        &CONTROL_AIR,
    ] {
        run(c, &rules);
    }
}

#[test]
fn named_t_spins_are_the_same_under_all_mini_plus() {
    let rules = RuleConfig {
        spins: SpinRule::AllMiniPlus,
        ..RuleConfig::default()
    };
    for c in [
        &TSD,
        &TSS,
        &TST,
        &FIN,
        &NEO,
        &MINI_TSS_WALL,
        &MINI_TSD_WALL,
        &CONTROL_AIR,
    ] {
        run(c, &rules);
    }
}

#[test]
fn fin_kick_upgrades_mini_to_full() {
    let rules = RuleConfig::default();
    let board = Board::from_strings(FIN.rows);
    let o = play(&board, &rules, Piece::T, FIN.inputs);
    assert!(o.fin_or_tst);
    assert_eq!(detect_spin(&board, &rules, o.state, false), Spin::Mini);
    assert_eq!(detect_spin(&board, &rules, o.state, true), Spin::Full);
}

/// Expected result of an immobile, grounded non-T piece under each rule; `handheld` = its corner-rule result.
fn expected_immobile(rule: SpinRule, handheld: Spin) -> Spin {
    match rule {
        SpinRule::None | SpinRule::TSpins | SpinRule::TSpinsPlus => Spin::None,
        SpinRule::All | SpinRule::AllPlus | SpinRule::Stupid => Spin::Full,
        SpinRule::AllMini | SpinRule::AllMiniPlus | SpinRule::MiniOnly => Spin::Mini,
        SpinRule::Handheld => handheld,
    }
}

struct Immobile {
    piece: Piece,
    rows: &'static [&'static str],
    inputs: &'static [In],
    kick_index: u8,
    lines: u8,
    handheld: Spin,
}

const IMMOBILE: [Immobile; 5] = [
    // S triple: 0→3 kick (0, +2)
    Immobile {
        piece: Piece::S,
        rows: &["###..#####", "###.######", "###..#####", "####.#####"],
        inputs: &[Drop, Ccw],
        kick_index: 3,
        lines: 3,
        handheld: Spin::Full,
    },
    // Z triple: 0→1 kick (0, +2)
    Immobile {
        piece: Piece::Z,
        rows: &["####..####", "#####.####", "####..####", "####.#####"],
        inputs: &[Drop, Cw],
        kick_index: 3,
        lines: 3,
        handheld: Spin::Full,
    },
    // L double: 3→0 kick (−1, +1)
    Immobile {
        piece: Piece::L,
        rows: &["###..#####", "####.#####", "##...#####"],
        inputs: &[Ccw, Drop, Cw],
        kick_index: 2,
        lines: 2,
        handheld: Spin::Full,
    },
    // J single: 1→2 kick (+1, 0); only 2 corners occupied → handheld gives none
    Immobile {
        piece: Piece::J,
        rows: &["###..#####", "###...####", "###.#.####"],
        inputs: &[Cw, L, Drop, Cw],
        kick_index: 1,
        lines: 1,
        handheld: Spin::None,
    },
    // I single: vertical I in a well rotates ccw into the floor slot with kick (−1, +2); I has no corner table
    Immobile {
        piece: Piece::I,
        rows: &["###.######", "###.######", "###.######", "....######"],
        inputs: &[Cw, L, L, Drop, Ccw],
        kick_index: 3,
        lines: 1,
        handheld: Spin::None,
    },
];

#[test]
fn immobile_spins_under_all_ten_rules() {
    for case in &IMMOBILE {
        let board = Board::from_strings(case.rows);
        for rule in SpinRule::ALL {
            let rules = RuleConfig {
                spins: rule,
                ..RuleConfig::default()
            };
            let o = play(&board, &rules, case.piece, case.inputs);
            assert!(is_immobile(&board, &rules, o.state), "{:?}", case.piece);
            assert_eq!(o.kick_index, case.kick_index, "{:?}", case.piece);
            assert_eq!(
                o.spin,
                expected_immobile(rule, case.handheld),
                "{:?} under {rule:?}",
                case.piece
            );
            assert_eq!(
                lock(&board, &rules, o.state),
                case.lines,
                "{:?}",
                case.piece
            );
        }
    }
}

#[test]
fn t_rule_matrix_for_mini_tsd() {
    // Grounded T whose corner result is mini but which could still move up (not immobile):
    // every corner-based rule says mini (mini-only too: a T passing the corner rule is mini, TETR.IO client IsTSpin,
    // NOTES.md §2.2), stupid (grounded) says full.
    let board = Board::from_strings(MINI_TSD_WALL.rows);
    for rule in SpinRule::ALL {
        let rules = RuleConfig {
            spins: rule,
            ..RuleConfig::default()
        };
        let o = play(&board, &rules, Piece::T, MINI_TSD_WALL.inputs);
        assert!(!is_immobile(&board, &rules, o.state));
        let expected = match rule {
            SpinRule::None => Spin::None,
            SpinRule::Stupid => Spin::Full,
            _ => Spin::Mini,
        };
        assert_eq!(o.spin, expected, "{rule:?}");
    }
}

#[test]
fn t_in_two_corner_slot_differs_by_rule() {
    // Grounded but mobile T with 2 corners: only `stupid` calls it a spin.
    let board = Board::from_strings(CONTROL_TWO_CORNERS.rows);
    for rule in SpinRule::ALL {
        let rules = RuleConfig {
            spins: rule,
            ..RuleConfig::default()
        };
        let o = play(&board, &rules, Piece::T, CONTROL_TWO_CORNERS.inputs);
        let expected = if rule == SpinRule::Stupid {
            Spin::Full
        } else {
            Spin::None
        };
        assert_eq!(o.spin, expected, "{rule:?}");
    }
}
