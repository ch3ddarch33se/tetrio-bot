//! Evaluation features on hand-made boards, mirror invariance, robustness on every board size, rewards.
mod common;

use common::{board_from_rows, mirror_rows, random_rows, Rng};
use tb_bot::sim::Pending;
use tb_bot::{Evaluator, Features, Incoming, Outcome, State, Weights};
use tb_engine::attack::{ChunkList, EventList};
use tb_engine::config::{BagType, RuleConfig, SpinRule};
use tb_engine::presets::preset;
use tb_engine::{Board, Piece, Spin};

fn features(rules: &RuleConfig, rows_top_to_bottom: &[&str]) -> Features {
    Evaluator::new(rules).features(&State::new(Board::from_strings(rows_top_to_bottom)))
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-5
}

#[test]
fn shape_features_on_an_open_stack() {
    let f = features(
        &RuleConfig::default(),
        &[
            "#.........", //
            "##..#.....",
            "###.##..##",
        ],
    );
    // heights [3,2,1,0,2,1,0,0,1,1]; three lowest columns ⇒ no well
    let want = Features {
        height: 3.0,
        bumpiness: 8.0,     // 1+1+1+2+1+1+0+1+0
        bumpiness_sq: 10.0, // 1+1+1+4+1+1+0+1+0
        row_transitions: 10.0,
        ..Features::default()
    };
    assert_eq!(f, want);
}

/// The default rules with T-spins only (the default spin rule is all-mini+, which has immobile spins).
fn t_spins() -> RuleConfig {
    RuleConfig {
        spins: SpinRule::TSpins,
        ..RuleConfig::default()
    }
}

#[test]
fn tsd_slot_with_overhang() {
    let f = features(
        &t_spins(),
        &[
            "##........", //
            "#...######",
            "##.#######",
        ],
    );
    // heights [3,3,0,1,2,2,2,2,2,2]; well = column 2 (depth 1); (1,1) is covered but open to the slot
    let want = Features {
        height: 3.0,
        bumpiness: 3.0,    // [3,3,1,2,2,2,2,2,2]: 0+2+1
        bumpiness_sq: 5.0, // 0+4+1
        covered: 1.0,
        overhangs: 1.0,
        row_transitions: 6.0,
        well_depth: 1.0,
        well_center: 2.0 / 4.5,
        tsd: 1.0,
        ..Features::default()
    };
    assert_eq!(f, want);
    // Remove one cell of the cleared rows: near-ready, (16 − 1) / 16 squared.
    let g = features(
        &RuleConfig::default(),
        &[
            "##........", //
            "#...#####.",
            "##.#######",
        ],
    );
    assert!(close(g.tsd, (15.0f32 / 16.0).powi(2)), "{}", g.tsd);
    // No T-spin doubles under mini-only: no slot value.
    let rules = RuleConfig {
        spins: SpinRule::MiniOnly,
        ..RuleConfig::default()
    };
    assert_eq!(
        features(&rules, &["##........", "#...######", "##.#######"]).tsd,
        0.0
    );
}

#[test]
fn tst_slot() {
    // The roofed slot: T vertical in column 2 (rows 0..=2) with its nub at (1,1). A flat T kicked up-left from a
    // T dropped into columns 0..=1 enters at row 3 under the roof (2,4) and twists in with the (+1, −2) kick.
    let f = features(
        &RuleConfig::default(),
        &[
            "..#.......", //
            "...#......",
            "##.#######",
            "#..#######",
            "##.#######",
        ],
    );
    assert_eq!(f.tst, 1.0);
    assert_eq!(f.tsd, 0.0);
    // Mirrored.
    let f = features(
        &RuleConfig::default(),
        &[
            ".......#..", //
            "......#...",
            "#######.##",
            "#######..#",
            "#######.##",
        ],
    );
    assert_eq!(f.tst, 1.0);
    // Without the roof the T rotates in place above the slot and falls: no T-spin triple, no slot value.
    let f = features(
        &RuleConfig::default(),
        &[
            "##........", //
            "##.#######",
            "#..#######",
            "##.#######",
        ],
    );
    assert_eq!(f.tst, 0.0);
}

#[test]
fn holes_garbage_and_well() {
    let f = features(
        &RuleConfig::default(),
        &[
            "....#.....", //
            "G.GGGGGGGG",
            "GGGGGGGG.G",
        ],
    );
    // heights [2,1,2,2,3,2,2,2,2,2]: unique lowest column 1 is a well of depth 1 at distance 1 from the wall
    let want = Features {
        height: 3.0,
        bumpiness: 2.0,
        bumpiness_sq: 2.0,
        holes: 1.0,   // (8,0), closed
        covered: 1.0, // one row up to its column top
        row_transitions: 8.0,
        well_depth: 1.0,
        well_center: 1.0 / 4.5,
        garbage_rows: 2.0,
        ..Features::default()
    };
    assert_eq!(f, want);
    // A cell above the top garbage row's hole covers it.
    let g = features(
        &RuleConfig::default(),
        &[
            ".#..#.....", //
            "G.GGGGGGGG",
            "GGGGGGGG.G",
        ],
    );
    assert_eq!(g.garbage_cover, 1.0);
    assert_eq!(g.holes, 2.0);
}

#[test]
fn a_clean_garbage_column_counts_its_top_hole() {
    let rules = RuleConfig::default();
    let clean = features(
        &rules,
        &[
            "..#.......", //
            "GG.GGGGGGG",
            "GG.GGGGGGG",
            "GG.GGGGGGG",
        ],
    );
    assert_eq!(clean.holes, 1.0);
    assert_eq!(clean.covered, 1.0);
    assert_eq!(clean.garbage_rows, 3.0);
    // the same lines with three hole columns: three holes, each counted
    let messy = features(
        &rules,
        &[
            "..#..#.#..", //
            "GG.GGGGGGG",
            "GGGGG.GGGG",
            "GGGGGGG.GG",
        ],
    );
    assert_eq!(messy.holes, 3.0);
    assert_eq!(messy.covered, 1.0 + 2.0 + 3.0);
    // a hole under a non-garbage row's gap is an ordinary hole
    let stack = features(
        &rules,
        &[
            "..#.......", //
            "##.#######",
            "GG.GGGGGGG",
        ],
    );
    assert_eq!(stack.holes, 2.0);
}

/// Without a bag (classic, pairs, total mayhem) a clean garbage column counts one hole per four rows, as deep wells
/// count I-dependencies there: an I may not come for a long time. Classic's garbage never moves its hole
/// (messiness_change 0), so all its garbage is one column; counted as a single hole the bot lost its duels to the
/// pre-merge bot (0.428 over 1000 games; one hole per four rows: 0.515, NOTES.md §3.10).
#[test]
fn a_clean_garbage_column_without_a_bag_counts_a_hole_per_four_rows() {
    let mut rows = vec!["..#......."];
    rows.extend(["GG.GGGGGGG"; 9]);
    let column = |bag: BagType| {
        let rules = RuleConfig {
            bag,
            ..RuleConfig::default()
        };
        features(&rules, &rows)
    };
    for bag in [BagType::Classic, BagType::Pairs, BagType::TotalMayhem] {
        let f = column(bag);
        // rows 8 (the top), 4 and 0: ⌈9 / 4⌉ holes, covered by 1, 5 and 9 rows (capped at 6)
        assert_eq!((f.holes, f.covered), (3.0, 1.0 + 5.0 + 6.0), "{bag:?}");
    }
    for bag in [BagType::Bag7, BagType::Bag14, BagType::Bag7PlusX] {
        let f = column(bag);
        assert_eq!((f.holes, f.covered), (1.0, 1.0), "{bag:?}");
    }
    // a column of four rows: one I clears it, one hole under any bag
    let four = [
        "..#.......",
        "GG.GGGGGGG",
        "GG.GGGGGGG",
        "GG.GGGGGGG",
        "GG.GGGGGGG",
    ];
    let classic = RuleConfig {
        bag: BagType::Classic,
        ..RuleConfig::default()
    };
    assert_eq!(features(&classic, &four).holes, 1.0);
}

#[test]
fn deep_column_and_well_depth_cap() {
    let mut rows = vec!["#########."; 7];
    rows.insert(0, "#.#.......");
    let f = features(&RuleConfig::default(), &rows);
    // column 9: unique lowest, 7 rows full except it ⇒ depth capped at 5, at the wall
    assert_eq!(f.well_depth, 5.0);
    assert_eq!(f.well_center, 0.0);
    // column 1 (height 7) between columns of height 8: not 3 deeper; column 3 (7) next to 8 and 7: no
    assert_eq!(f.i_deps, 0.0);
    let g = features(
        &RuleConfig::default(),
        &[
            "##.#......", //
            "##.#......",
            "##.#......",
            "##.#.....#",
        ],
    );
    // column 2 is 4 below both neighbours; columns 4..=8 are the lowest (height 0, not unique ⇒ no well)
    assert_eq!(g.i_deps, 1.0);
}

/// Without a bag (classic, pairs, total mayhem) an I may not come for a long time: a well open more than one I deep
/// counts one I-dependency per further four rows, holes under the stack included. Bag randomizers deal the Is.
#[test]
fn deep_wells_are_i_dependencies_without_a_bag() {
    // column 9 open 13 rows below column 8, a hole at row 2 (the well_depth run stops there)
    let mut rows = vec!["#########."; 10];
    rows.push("####.####.");
    rows.extend(["#########."; 2]);
    let deps = |bag: BagType| {
        let rules = RuleConfig {
            bag,
            ..RuleConfig::default()
        };
        features(&rules, &rows).i_deps
    };
    for bag in [BagType::Classic, BagType::Pairs, BagType::TotalMayhem] {
        assert_eq!(deps(bag), 3.0, "{bag:?}"); // (13 − 1) / 4
    }
    for bag in [BagType::Bag7, BagType::Bag14, BagType::Bag7PlusX] {
        assert_eq!(deps(bag), 0.0, "{bag:?}");
    }
    // one I deep: no dependency beyond the well itself
    let shallow = vec!["#########."; 4];
    let classic = RuleConfig {
        bag: BagType::Classic,
        ..RuleConfig::default()
    };
    assert_eq!(features(&classic, &shallow).i_deps, 0.0);
}

#[test]
fn spin_cavity_only_under_immobile_spin_rules() {
    let rows = [
        "###.#.....", //
        "###..#####",
        "##..######",
    ];
    // S fits immobile at (2,0),(3,0),(3,1),(4,1) and would clear both rows, but no rotation enters it (movegen
    // agrees); an L rotated into (3,1),(4,1),(3,2),(3,3) is a spin clearing the middle row. (2,0) and (4,1) are
    // covered but open.
    let s2 = preset("tetra-league-s2").unwrap();
    let f = features(&s2, &rows);
    assert_eq!(f.spin_cavity, 1.0);
    assert_eq!((f.holes, f.overhangs), (0.0, 2.0));
    assert_eq!(features(&t_spins(), &rows).spin_cavity, 0.0);
}

#[test]
fn counters_garbage_and_pc() {
    let s2 = preset("tetra-league-s2").unwrap();
    let ev = Evaluator::new(&s2);
    let mut st = State::new(Board::new(10, 20));
    st.b2b = 5;
    st.combo = 2;
    st.frame = 200;
    st.garbage = Pending::from_incoming(
        &[Incoming::ready_at(3, 100, 0), Incoming::ready_at(2, 500, 0)],
        199,
        0,
        0,
    );
    let f = ev.features(&st);
    assert_eq!(f.b2b_chain, 1.0);
    assert!(close(f.b2b_level, 6f32.ln()));
    assert_eq!(f.surge, 5.0); // 5 − 4 + 3 + 1
    assert_eq!(f.combo, 2.0);
    assert_eq!((f.garbage_active, f.garbage_travel), (3.0, 2.0));
    // empty board: 2 rows hold 20 cells = 5 pieces
    assert_eq!(f.pc_hint, 1.0);
    // 3 cells on the floor: 40 − 3 and 20 − 3 are not multiples of 4, 30 − 3 neither … 10·r − 3 is odd: no
    let g = features(&s2, &["###......."]);
    assert_eq!(g.pc_hint, 0.0);
    let g = features(&s2, &["####......"]);
    assert_eq!(g.pc_hint, 1.0);
}

#[test]
fn danger_ramps_with_spawn_column_height_and_garbage() {
    let rules = RuleConfig::default();
    let ev = Evaluator::new(&rules);
    let w = Weights::default(); // safe 0.45, span 0.35 of 20 rows: 0 up to 9 rows, 1 from 16 rows
    let mut st = State::new(Board::from_strings(&["....#....."; 12]));
    assert!(close(ev.danger(&w, &st, 0), (12.0 / 20.0 - 0.45) / 0.35));
    st.garbage = Pending::from_incoming(&[Incoming::ready_at(4, 50, 0)], 0, 0, 0);
    assert!(close(ev.danger(&w, &st, 0), (12.0 / 20.0 - 0.45) / 0.35));
    assert!(close(ev.danger(&w, &st, 60), 1.0));
    // A tall column outside the spawn area is not a spawn danger.
    let side = State::new(Board::from_strings(&vec!["#........."; 18]));
    assert_eq!(ev.danger(&w, &side, 0), 0.0);
}

#[test]
fn features_are_mirror_invariant() {
    let mut rng = Rng::new(7);
    for rules in [RuleConfig::default(), preset("tetra-league-s2").unwrap()] {
        for w in [4usize, 7, 10, 13, 16] {
            let r = RuleConfig {
                board_width: w as u8,
                ..rules.clone()
            };
            let ev = Evaluator::new(&r);
            for _ in 0..300 {
                let max_h = 1 + rng.below(14);
                let grid = random_rows(&mut rng, w, max_h);
                let a = State::new(board_from_rows(w as u8, 20, &grid));
                let b = State::new(board_from_rows(w as u8, 20, &mirror_rows(&grid, w)));
                assert_eq!(
                    ev.features(&a),
                    ev.features(&b),
                    "{:?}",
                    a.board.to_strings()
                );
            }
        }
    }
    // Hand-made slots mirrored too.
    for rows in [
        ["##........", "#...######", "##.#######"],
        ["###.#.....", "###..#####", "##..######"],
    ] {
        let mirrored: Vec<String> = rows.iter().map(|r| r.chars().rev().collect()).collect();
        let m: Vec<&str> = mirrored.iter().map(|s| s.as_str()).collect();
        let s2 = preset("tetra-league-s2").unwrap();
        assert_eq!(features(&s2, &rows), features(&s2, &m));
    }
}

#[test]
fn no_panics_on_any_board_size() {
    let mut rng = Rng::new(11);
    for spins in [SpinRule::TSpins, SpinRule::AllMiniPlus] {
        for w in 4..=20u8 {
            for h in 4..=40u8 {
                let rules = RuleConfig {
                    board_width: w,
                    board_height: h,
                    spins,
                    ..RuleConfig::default()
                };
                let ev = Evaluator::new(&rules);
                let wt = Weights::default();
                for k in 0..6 {
                    // up to the full height, buffer included for the last ones
                    let max_h = match k {
                        0 => 0,
                        5 => h as usize + 17,
                        _ => rng.below(h as usize + 1),
                    };
                    let grid = random_rows(&mut rng, w as usize, max_h);
                    let st = State::new(board_from_rows(w, h, &grid));
                    let v = ev.value(&wt, &st);
                    assert!(v.is_finite(), "w {w} h {h}");
                    let d = ev.danger(&wt, &st, 30);
                    assert!((0.0..=1.0).contains(&d));
                }
            }
        }
    }
}

fn outcome(piece: Piece, spin: Spin, lines: u8) -> Outcome {
    Outcome {
        piece,
        spin,
        lines,
        garbage_cleared: 0,
        pc: false,
        raw: ChunkList::default(),
        sent: EventList::default(),
        cancelled: 0,
        tanked: 0,
        entered: 0,
        b2b_before: -1,
        b2b_after: -1,
        combo_before: -1,
        combo: -1,
        surge: 0,
        held: false,
        tuck: false,
        lockout: false,
        smashed: false,
        spawn_blocked: 0,
        spawn_delay: 0,
    }
}

#[test]
fn rewards() {
    let ev = Evaluator::new(&RuleConfig::default());
    let w = Weights::default();
    // TSD sending 4 after cancelling 1, continuing a combo of 1, with soft drop and hold.
    let mut o = outcome(Piece::T, Spin::Full, 2);
    o.sent.push(4);
    o.cancelled = 1;
    o.combo = 1;
    o.b2b_before = 0;
    o.b2b_after = 1;
    o.tuck = true;
    o.held = true;
    let want = 4.0 * w.attack + w.cancel + w.tspin2 + w.combo_step + w.soft_drop + w.hold;
    assert!(close(ev.reward(&w, &o), want));
    // Single that breaks B2B and tanks nothing.
    let mut o = outcome(Piece::L, Spin::None, 1);
    o.b2b_before = 3;
    o.combo = 0;
    assert!(close(ev.reward(&w, &o), w.clear1 + w.b2b_break));
    // Wasted T, tanked lines.
    let mut o = outcome(Piece::T, Spin::None, 0);
    o.tanked = 3;
    assert!(close(ev.reward(&w, &o), w.wasted_t + 3.0 * w.tanked));
    // Non-T spin clears, T mini, quads, perfect clears.
    assert!(close(
        ev.reward(&w, &outcome(Piece::S, Spin::Mini, 2)),
        2.0 * w.spin_clear
    ));
    assert!(close(
        ev.reward(&w, &outcome(Piece::T, Spin::Mini, 1)),
        w.tspin_mini
    ));
    let mut o = outcome(Piece::I, Spin::None, 4);
    o.pc = true;
    o.garbage_cleared = 2;
    assert!(close(
        ev.reward(&w, &o),
        w.clear4 + w.perfect_clear + 2.0 * w.garbage_clear
    ));
}

#[test]
fn value_is_linear_in_weights() {
    let rules = preset("tetra-league-s2").unwrap();
    let ev = Evaluator::new(&rules);
    let st = State::new(Board::from_strings(&[
        "##........",
        "#...######",
        "##.#######",
    ]));
    let f = ev.features(&st);
    let mut w = Weights::default();
    for i in 0..Weights::fields().len() {
        w.set(i, 0.0);
    }
    assert_eq!(ev.value(&w, &st), 0.0);
    w.holes = 1.0;
    w.tsd = 2.0;
    w.height = -0.5;
    assert!(close(
        ev.value(&w, &st),
        f.holes + 2.0 * f.tsd - 0.5 * f.height
    ));
}

/// Every feature weight scales exactly its feature (`value = Σ weight × feature`, matched by name), on a board tall
/// enough for the height-above-half and height-above-three-quarters terms.
#[test]
fn every_feature_weight_scales_its_feature() {
    let rules = preset("tetra-league-s2").unwrap();
    let ev = Evaluator::new(&rules);
    let mut rows = vec!["####.#####"; 16];
    rows.extend(["#.##..####", "##.#######"]);
    let st = State::new(Board::from_strings(&rows));
    let f = serde_json::to_value(ev.features(&st)).unwrap();
    let f = f.as_object().unwrap();
    assert!(f["height_half"].as_f64().unwrap() > 0.0 && f["height_3q"].as_f64().unwrap() > 0.0);
    let names: Vec<&str> = Weights::fields().iter().map(|(n, _)| *n).collect();
    let mut checked = 0;
    for (name, value) in f {
        let i = names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("feature {name} has no weight"));
        let mut w = Weights::default();
        for k in 0..names.len() {
            w.set(k, 0.0);
        }
        w.set(i, 1.5);
        let v = value.as_f64().unwrap() as f32;
        assert!(
            close(ev.value(&w, &st), 1.5 * v),
            "{name}: {} vs {v}",
            ev.value(&w, &st)
        );
        checked += 1;
    }
    assert_eq!(checked, 24);
}

/// T-spin single / triple rewards, and the danger ramp's span.
#[test]
fn tspin_rewards_and_the_danger_span() {
    let ev = Evaluator::new(&RuleConfig::default());
    let w = Weights {
        tspin1: 0.7,
        tspin3: 5.5,
        ..Weights::default()
    };
    assert!(close(ev.reward(&w, &outcome(Piece::T, Spin::Full, 1)), 0.7));
    assert!(close(ev.reward(&w, &outcome(Piece::T, Spin::Full, 3)), 5.5));
    // danger = clamp((stack fraction − safe_height) / danger_span)
    let st = State::new(Board::from_strings(&["#.########"; 12]));
    let frac = ev.stack_fraction(&st, 0);
    for span in [0.1, 0.35, 0.9] {
        let w = Weights {
            safe_height: 0.45,
            danger_span: span,
            ..Weights::default()
        };
        let want = ((frac - 0.45) / span).clamp(0.0, 1.0);
        assert!(close(ev.danger(&w, &st, 0), want), "span {span}");
    }
    assert!(frac > 0.5);
}

/// The danger feature reads the tetrominoes' spawn columns only, also under the zenith bag (the I5 adds column 2 in
/// Quick Play: a stack there is the search's death check, not danger).
#[test]
fn danger_reads_the_tetromino_spawn_columns() {
    let rules = preset("quick-play").unwrap();
    let eval = Evaluator::new(&rules);
    let w = Weights::default();
    let empty = Board::new(rules.board_width, rules.board_height);
    let column = |x: usize| {
        let mut b = empty.clone();
        for y in 0..22 {
            b.set_row(y, 1 << x, false);
        }
        State::new(b)
    };
    let base = eval.danger(&w, &State::new(empty.clone()), 0);
    for x in [0, 1, 2, 7, 8, 9] {
        assert_eq!(eval.danger(&w, &column(x), 0), base, "column {x}");
    }
    for x in 3..=6 {
        assert_eq!(eval.danger(&w, &column(x), 0), 1.0, "column {x}");
    }
}
