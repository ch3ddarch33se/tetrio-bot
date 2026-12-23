//! Kick tables, piece cells, spawn rotations and corner tables vs an independently parsed copy of triangle's
//! data (tests/fixtures/triangle_kickdata.json, dumped from triangle.js v4.2.8 src/engine/utils/kicks/data.ts), plus behavioural rotation tests.
//! Where the official client's data differs (`client_kicks`, `client_offsets`), the client value is asserted instead.

use std::collections::BTreeSet;

use serde_json::Value;
use tb_engine::kicks::{corner_table, kick_list};
use tb_engine::movement::try_rotate;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::{Board, KickSet, Piece, PieceState, RotDir, RuleConfig};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/triangle_kickdata.json")).unwrap()
}

fn kickset_name(k: KickSet) -> String {
    serde_json::to_value(k)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

fn lower(p: Piece) -> String {
    p.to_char().to_ascii_lowercase().to_string()
}

fn pairs(v: &Value) -> Vec<(i8, i8)> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_i64().unwrap() as i8, p[1].as_i64().unwrap() as i8))
        .collect()
}

/// The client's kick list / additional offsets where they differ from triangle's (None: triangle's value holds).
// src: TETR.IO client (tetrio.js 2026-12) kicksets.ARS.i_kicks (every list empty), kicksets.ASC.additional_offsets.i
fn client_kicks(k: KickSet, p: Piece) -> Option<Vec<(i8, i8)>> {
    (k == KickSet::Ars && p == Piece::I).then(Vec::new)
}

fn client_offsets(k: KickSet, p: Piece) -> Option<[(i8, i8); 4]> {
    (k == KickSet::Asc && p == Piece::I).then_some([(0, 0), (-1, 0), (-1, -1), (0, -1)])
}

fn rules(k: KickSet) -> RuleConfig {
    RuleConfig {
        kickset: k,
        allow_180: true,
        ..RuleConfig::default()
    }
}

#[test]
fn kick_tables_match_triangle_for_every_kickset_piece_and_transition() {
    let f = fixture();
    let mut checked = 0;
    for k in KickSet::ALL {
        let set = &f["kicksets"][kickset_name(k).as_str()];
        assert!(set.is_object(), "fixture lacks {k:?}");
        for p in Piece::ALL {
            let custom = format!("{}_kicks", lower(p));
            let table = if set.get(&custom).is_some() {
                &set[&custom]
            } else {
                &set["kicks"]
            };
            for from in 0..4u8 {
                for delta in [1u8, 3, 2] {
                    let to = (from + delta) % 4;
                    let id = format!("{from}{to}");
                    let triangle = table.get(&id).map(pairs).unwrap_or_default();
                    let expected = match client_kicks(k, p) {
                        Some(client) => {
                            assert_ne!(triangle, client, "{k:?} {p:?} {id}: triangle agrees");
                            client
                        }
                        None => triangle,
                    };
                    assert_eq!(
                        kick_list(k, p, from, to),
                        expected.as_slice(),
                        "{k:?} {p:?} {id}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 8 * 7 * 12);
}

#[test]
fn cells_are_matrix_plus_additional_offsets() {
    let f = fixture();
    for k in KickSet::ALL {
        let set = &f["kicksets"][kickset_name(k).as_str()];
        for p in Piece::ALL {
            let data = &f["pieces"][lower(p).as_str()]["data"];
            for rot in 0..4u8 {
                let (aox, aoy) = client_offsets(k, p).map_or_else(
                    || {
                        set["additional_offsets"]
                            .get(lower(p))
                            .map(|o| pairs(o)[rot as usize])
                            .unwrap_or((0, 0))
                    },
                    |client| client[rot as usize],
                );
                let expected: Vec<(i8, i8)> = pairs(&data[rot as usize])
                    .iter()
                    .map(|&(bx, by)| (bx + aox, -by - aoy))
                    .collect();
                assert_eq!(cells(k, p, rot).to_vec(), expected, "{k:?} {p:?} rot {rot}");
            }
        }
    }
}

#[test]
fn spawn_rotation_and_position_match_triangle() {
    let f = fixture();
    for k in KickSet::ALL {
        let set = &f["kicksets"][kickset_name(k).as_str()];
        for p in Piece::ALL {
            let rot = set["spawn_rotation"]
                .get(lower(p))
                .map_or(0, |v| v.as_u64().unwrap()) as u8;
            let w = f["pieces"][lower(p).as_str()]["w"].as_i64().unwrap();
            let s = spawn_state(&rules(k), p);
            // floor(10/2 − w/2), y = floor(20 + 2.04)
            let x = (10.0f64 / 2.0 - w as f64 / 2.0).floor() as i8;
            assert_eq!(
                s,
                PieceState {
                    piece: p,
                    rot,
                    x,
                    y: 22
                },
                "{k:?} {p:?}"
            );
        }
    }
    let wide = RuleConfig {
        board_width: 4,
        board_height: 26,
        ..RuleConfig::default()
    };
    assert_eq!(
        spawn_state(&wide, Piece::I),
        PieceState {
            piece: Piece::I,
            rot: 0,
            x: 0,
            y: 28
        }
    );
    assert_eq!(
        spawn_state(&wide, Piece::T),
        PieceState {
            piece: Piece::T,
            rot: 0,
            x: 0,
            y: 28
        }
    );
    assert_eq!(
        spawn_state(&wide, Piece::O),
        PieceState {
            piece: Piece::O,
            rot: 0,
            x: 1,
            y: 28
        }
    );
}

#[test]
fn corner_tables_match_triangle() {
    let f = fixture();
    for p in Piece::ALL {
        let Some(src) = f["cornerTable"].get(lower(p)) else {
            assert!(corner_table(p).is_none(), "{p:?}");
            continue;
        };
        let ours = corner_table(p).expect("missing corner table");
        for rot in 0..4 {
            for i in 0..4 {
                let e = src[rot][i].as_array().unwrap();
                let front = if e.len() > 2 {
                    (1 << e[2].as_u64().unwrap()) | (1 << e[3].as_u64().unwrap())
                } else {
                    0
                };
                let expected = (
                    e[0].as_i64().unwrap() as i8,
                    e[1].as_i64().unwrap() as i8,
                    front as u8,
                );
                assert_eq!(ours[rot][i], expected, "{p:?} rot {rot} corner {i}");
            }
        }
    }
}

/// A 12-wide board, 30 rows, filled everywhere except `holes`.
fn board_with_holes(holes: &BTreeSet<(i32, i32)>) -> Board {
    let rows: Vec<String> = (0..30)
        .rev()
        .map(|y| {
            (0..12)
                .map(|x| if holes.contains(&(x, y)) { '.' } else { '#' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs)
}

fn abs_cells(k: KickSet, s: PieceState) -> BTreeSet<(i32, i32)> {
    cells(k, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| (s.x as i32 + dx as i32, s.y as i32 + dy as i32))
        .collect()
}

/// For every kickset × piece × from × {cw, ccw, 180}: carve out exactly the cells of the j-th candidate position
/// (in place, then each kick); the rotation must pick exactly that candidate and report its kick index.
#[test]
fn every_kick_index_is_reachable() {
    let mut srs_plus_ti_hits = 0;
    for k in KickSet::ALL {
        let r = rules(k);
        for p in Piece::ALL {
            for from in 0..4u8 {
                for (dir, delta) in [(RotDir::Cw, 1u8), (RotDir::Ccw, 3), (RotDir::Flip, 2)] {
                    let to = (from + delta) % 4;
                    let s = PieceState {
                        piece: p,
                        rot: from,
                        x: 4,
                        y: 15,
                    };
                    let mut candidates = vec![(0i8, 0i8)];
                    candidates.extend_from_slice(kick_list(k, p, from, to));
                    for (j, &(dx, dy)) in candidates.iter().enumerate() {
                        // ARS L/J/T kicks also pass the centre-column rule (tests/rotation_systems.rs).
                        let centre_rule =
                            k == KickSet::Ars && matches!(p, Piece::L | Piece::J | Piece::T);
                        if candidates[..j].contains(&(dx, dy)) || (j > 0 && centre_rule) {
                            assert!(!(k == KickSet::SrsPlus && matches!(p, Piece::T | Piece::I)));
                            continue;
                        }
                        let target = PieceState {
                            rot: to,
                            x: s.x + dx,
                            y: s.y - dy,
                            ..s
                        };
                        let board = board_with_holes(&abs_cells(k, target));
                        let got = try_rotate(&board, &r, s, dir)
                            .unwrap_or_else(|| panic!("{k:?} {p:?} {from}->{to} #{j}"));
                        assert_eq!(got.state, target, "{k:?} {p:?} {from}->{to} #{j}");
                        assert_eq!((got.kick_index as usize, got.dx, got.dy), (j, dx, dy));
                        if k == KickSet::SrsPlus && matches!(p, Piece::T | Piece::I) {
                            srs_plus_ti_hits += 1;
                        }
                    }
                    let full = board_with_holes(&BTreeSet::new());
                    assert!(try_rotate(&full, &r, s, dir).is_none());
                }
            }
        }
    }
    // SRS+ T: 8 × 4 kicks (cw/ccw) + 4 × 5 kicks (180) + 12 in-place; I: 8 × 4 + 4 × 1 + 12.
    assert_eq!(srs_plus_ti_hits, (32 + 20 + 12) + (32 + 4 + 12));
}

#[test]
fn rotation_on_empty_board_is_in_place_and_180_needs_allow_180() {
    let b = Board::new(10, 20);
    let mut r = rules(KickSet::SrsPlus);
    let s = spawn_state(&r, Piece::T);
    let cw = try_rotate(&b, &r, s, RotDir::Cw).unwrap();
    assert_eq!(
        (cw.state.rot, cw.state.x, cw.state.y, cw.kick_index),
        (1, s.x, s.y, 0)
    );
    assert_eq!(try_rotate(&b, &r, s, RotDir::Ccw).unwrap().state.rot, 3);
    assert_eq!(try_rotate(&b, &r, s, RotDir::Flip).unwrap().state.rot, 2);
    r.allow_180 = false;
    assert!(try_rotate(&b, &r, s, RotDir::Flip).is_none());
}

#[test]
fn srs_plus_i_wall_kicks_on_a_real_board() {
    // Vertical I (rot 3, column x = box + 1 = 0) against the left wall rotating ccw to rot 2.
    let r = rules(KickSet::SrsPlus);
    let b = Board::new(10, 20);
    let s = PieceState {
        piece: Piece::I,
        rot: 3,
        x: -1,
        y: 10,
    };
    assert!(!tb_engine::movement::collides(&b, &r, s));
    let got = try_rotate(&b, &r, s, RotDir::Ccw).unwrap();
    // 3→2 SRS+ I kicks: [(1,0), (−2,0), (1,−2), (−2,1)]; in place → x −1..2 (OOB), (1,0) → x 0..3 fits.
    assert_eq!(
        (got.kick_index, got.state.x, got.state.y, got.state.rot),
        (1, 0, 10, 2)
    );
}

/// The I5's kicks, copied from the client: SRS, SRS+ and SRS-X define `i5_kicks` (the same quarter turns; 180 in place
/// under SRS and SRS+, SRS-X's own 180 lists), every other kickset falls back to its general `kicks`.
// src: TETR.IO client (tetrio.js 2026-12) kicksets.SRS / "SRS+" / "SRS-X" `i5_kicks: {"01": [[-2,0],[2,0],[-2,1],
// [2,-2]], 10: [[2,0],[-2,0],[2,-1],[-2,2]], 12: [[-2,0],[2,0],[-2,-2],[2,1]], 21: [[2,0],[-2,0],[2,2],[-2,-1]], 23:
// [[2,0],[-2,0],[2,-1],[-2,2]], 32: [[-2,0],[2,0],[-2,1],[2,-2]], 30: [[2,0],[-2,0],[2,2],[-2,-1]], "03": [[-2,0],
// [2,0],[-2,-2],[2,1]], "02": [], 13: [], 20: [], 31: []}` (SRS-X: "02": [[1,0],[2,0],[1,1],[2,1],[-1,0],[-2,0],
// [-1,1],[-2,1],[0,-1],[3,0],[-3,0]], 13: [[0,1],[0,2],[-1,1],[-1,2],[0,-1],[0,-2],[-1,-1],[-1,-2],[1,0],[0,3],
// [0,-3]], 20: [[-1,0],[-2,0],[-1,-1],[-2,-1],[1,0],[2,0],[1,-1],[2,-1],[0,1],[-3,0],[3,0]], 31: [[0,1],[0,2],[1,1],
// [1,2],[0,-1],[0,-2],[1,-1],[1,-2],[-1,0],[0,3],[0,-3]]); GetPieceKickset (`n[`${kickset_special}_kicks`] ??
// n.kicks`, `i5.kickset_special = "i5"`)
#[test]
fn i5_kicks_match_the_client_for_every_transition() {
    // ((from, to), kicks)
    type Entry<K> = ((u8, u8), K);
    let quarter: [Entry<[(i8, i8); 4]>; 8] = [
        ((0, 1), [(-2, 0), (2, 0), (-2, 1), (2, -2)]),
        ((1, 0), [(2, 0), (-2, 0), (2, -1), (-2, 2)]),
        ((1, 2), [(-2, 0), (2, 0), (-2, -2), (2, 1)]),
        ((2, 1), [(2, 0), (-2, 0), (2, 2), (-2, -1)]),
        ((2, 3), [(2, 0), (-2, 0), (2, -1), (-2, 2)]),
        ((3, 2), [(-2, 0), (2, 0), (-2, 1), (2, -2)]),
        ((3, 0), [(2, 0), (-2, 0), (2, 2), (-2, -1)]),
        ((0, 3), [(-2, 0), (2, 0), (-2, -2), (2, 1)]),
    ];
    let srs_x_180: [Entry<&[(i8, i8)]>; 4] = [
        (
            (0, 2),
            &[
                (1, 0),
                (2, 0),
                (1, 1),
                (2, 1),
                (-1, 0),
                (-2, 0),
                (-1, 1),
                (-2, 1),
                (0, -1),
                (3, 0),
                (-3, 0),
            ],
        ),
        (
            (1, 3),
            &[
                (0, 1),
                (0, 2),
                (-1, 1),
                (-1, 2),
                (0, -1),
                (0, -2),
                (-1, -1),
                (-1, -2),
                (1, 0),
                (0, 3),
                (0, -3),
            ],
        ),
        (
            (2, 0),
            &[
                (-1, 0),
                (-2, 0),
                (-1, -1),
                (-2, -1),
                (1, 0),
                (2, 0),
                (1, -1),
                (2, -1),
                (0, 1),
                (-3, 0),
                (3, 0),
            ],
        ),
        (
            (3, 1),
            &[
                (0, 1),
                (0, 2),
                (1, 1),
                (1, 2),
                (0, -1),
                (0, -2),
                (1, -1),
                (1, -2),
                (-1, 0),
                (0, 3),
                (0, -3),
            ],
        ),
    ];
    let mut checked = 0;
    for k in KickSet::ALL {
        let own = matches!(k, KickSet::Srs | KickSet::SrsPlus | KickSet::SrsX);
        for from in 0..4u8 {
            for delta in [1u8, 3, 2] {
                let to = (from + delta) % 4;
                let expected: Vec<(i8, i8)> = if !own {
                    kick_list(k, Piece::Z, from, to).to_vec()
                } else if delta == 2 {
                    if k == KickSet::SrsX {
                        srs_x_180
                            .iter()
                            .find(|e| e.0 == (from, to))
                            .unwrap()
                            .1
                            .to_vec()
                    } else {
                        Vec::new()
                    }
                } else {
                    quarter
                        .iter()
                        .find(|e| e.0 == (from, to))
                        .unwrap()
                        .1
                        .to_vec()
                };
                assert_eq!(
                    kick_list(k, Piece::I5, from, to),
                    expected.as_slice(),
                    "{k:?} {from}{to}"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 8 * 12);
    // no kickset gives the I5 a corner table
    assert!(corner_table(Piece::I5).is_none());
}

/// The I5's cells: a five-long bar through the centre of its 5×5 box, no additional offset in any kickset. It spawns
/// flat, centred like the I (the client's centre column `ceil(W/2) − 1`, the box 2 columns left and 2 rows above
/// the centre), on the I's row.
// src: TETR.IO client (tetrio.js 2026-12) `tetrominoes.i5.matrix` (`w: 5, h: 5, dx: 2, dy: 2`, data above), Next
// (`x = ceil(W/2) − 1 + offset`, `y = B − 2.04 + offset`), GetPieceOffset / GetPieceSpawnRotation (no i5 entries)
#[test]
fn i5_cells_and_spawn() {
    for k in KickSet::ALL {
        for rot in 0..4u8 {
            let expected: Vec<(i8, i8)> = if rot % 2 == 0 {
                (0..5).map(|x| (x, -2)).collect()
            } else {
                (0..5).rev().map(|y| (2, -y)).collect()
            };
            let mut got = cells(k, Piece::I5, rot).to_vec();
            got.sort();
            assert_eq!(got, expected, "{k:?} rot {rot}");
        }
        let s = spawn_state(&rules(k), Piece::I5);
        assert_eq!(
            s,
            PieceState {
                piece: Piece::I5,
                rot: 0,
                x: 2,
                y: 23
            },
            "{k:?}"
        );
        // the bar lies on the I's spawn row (21) and spans columns 2..=6, the I's 3..=6 plus one to the left
        let row = |p: Piece| {
            let s = spawn_state(&rules(k), p);
            abs_cells(k, s)
        };
        let i5 = row(Piece::I5);
        assert!(i5.iter().all(|&(_, y)| y == 21), "{k:?} {i5:?}");
        assert_eq!(i5.iter().map(|c| c.0).collect::<Vec<_>>(), [2, 3, 4, 5, 6]);
        if k != KickSet::Asc && k != KickSet::Ars && k != KickSet::Nrs {
            assert!(row(Piece::I).iter().all(|&(_, y)| y == 21));
        }
    }
    // odd width: centre column ceil(11/2) − 1 = 5, box x 3
    let odd = RuleConfig {
        board_width: 11,
        ..RuleConfig::default()
    };
    assert_eq!(spawn_state(&odd, Piece::I5).x, 3);
    assert_eq!(Piece::I5.cell_count(), 5);
    assert!(Piece::ALL.iter().all(|p| p.cell_count() == 4));
}

/// Every I5 kick index can be the one taken: carve exactly the j-th candidate's cells out of a full board.
#[test]
fn every_i5_kick_index_is_reachable() {
    for k in [KickSet::Srs, KickSet::SrsPlus, KickSet::SrsX] {
        let r = rules(k);
        for from in 0..4u8 {
            for (dir, delta) in [(RotDir::Cw, 1u8), (RotDir::Ccw, 3), (RotDir::Flip, 2)] {
                let to = (from + delta) % 4;
                let s = PieceState {
                    piece: Piece::I5,
                    rot: from,
                    x: 4,
                    y: 15,
                };
                let mut candidates = vec![(0i8, 0i8)];
                candidates.extend_from_slice(kick_list(k, Piece::I5, from, to));
                for (j, &(dx, dy)) in candidates.iter().enumerate() {
                    if candidates[..j].contains(&(dx, dy)) {
                        continue;
                    }
                    let target = PieceState {
                        rot: to,
                        x: s.x + dx,
                        y: s.y - dy,
                        ..s
                    };
                    let mut holes = abs_cells(k, s);
                    holes.extend(abs_cells(k, target));
                    let b = board_with_holes(&holes);
                    let got = try_rotate(&b, &r, s, dir);
                    // a candidate whose cells are those of an earlier one is never reached (rotations 0/2 and 1/3
                    // share their cells, so the in-place 180 always succeeds)
                    let earlier = candidates[..j].iter().position(|&(ex, ey)| {
                        abs_cells(
                            k,
                            PieceState {
                                rot: to,
                                x: s.x + ex,
                                y: s.y - ey,
                                ..s
                            },
                        )
                        .is_subset(&holes)
                    });
                    match earlier {
                        Some(e) => assert_eq!(got.unwrap().kick_index as usize, e),
                        None => {
                            let got = got.unwrap_or_else(|| panic!("{k:?} {from}{to} #{j}"));
                            assert_eq!((got.state, got.kick_index as usize), (target, j));
                        }
                    }
                }
            }
        }
    }
}
