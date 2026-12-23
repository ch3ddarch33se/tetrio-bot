//! Sanity of the additional-offset sign convention (aox positive = right, aoy positive = down; NOTES.md §2.1):
//! NRS must reproduce NES piece positions, ARS must bottom-align its flat states, ASC's I and O must rotate
//! about one fixed block.

use std::collections::BTreeSet;

use tb_engine::piece::{cells, spawn_state};
use tb_engine::{KickSet, Piece, RuleConfig};

/// Cells in box coordinates (x right, y DOWN) for comparison with the usual hand-drawn tables.
fn box_cells(k: KickSet, p: Piece, rot: u8) -> BTreeSet<(i8, i8)> {
    cells(k, p, rot).iter().map(|&(dx, dy)| (dx, -dy)).collect()
}

fn rel(pivot: (i8, i8), cs: &[(i8, i8)]) -> BTreeSet<(i8, i8)> {
    cs.iter()
        .map(|&(x, y)| (pivot.0 + x, pivot.1 + y))
        .collect()
}

/// NES orientation tables (pivot-relative, y down), clockwise from NRS rotation 0.
#[test]
fn nrs_reproduces_nes_orientations() {
    use Piece::*;
    let pivot = |p: Piece| if p == I { (2, 2) } else { (2, 1) };
    type Orientations = [&'static [(i8, i8)]; 4];
    let nes: [(Piece, Orientations); 6] = [
        (
            T,
            [
                &[(0, -1), (-1, 0), (0, 0), (1, 0)],
                &[(0, -1), (0, 0), (1, 0), (0, 1)],
                &[(-1, 0), (0, 0), (1, 0), (0, 1)],
                &[(0, -1), (-1, 0), (0, 0), (0, 1)],
            ],
        ),
        (
            J,
            [
                &[(-1, -1), (-1, 0), (0, 0), (1, 0)],
                &[(0, -1), (1, -1), (0, 0), (0, 1)],
                &[(-1, 0), (0, 0), (1, 0), (1, 1)],
                &[(0, -1), (0, 0), (-1, 1), (0, 1)],
            ],
        ),
        (
            L,
            [
                &[(1, -1), (-1, 0), (0, 0), (1, 0)],
                &[(0, -1), (0, 0), (0, 1), (1, 1)],
                &[(-1, 0), (0, 0), (1, 0), (-1, 1)],
                &[(-1, -1), (0, -1), (0, 0), (0, 1)],
            ],
        ),
        (
            Z,
            [
                &[(-1, 0), (0, 0), (0, 1), (1, 1)],
                &[(1, -1), (0, 0), (1, 0), (0, 1)],
                &[(-1, 0), (0, 0), (0, 1), (1, 1)],
                &[(1, -1), (0, 0), (1, 0), (0, 1)],
            ],
        ),
        (
            S,
            [
                &[(0, 0), (1, 0), (-1, 1), (0, 1)],
                &[(0, -1), (0, 0), (1, 0), (1, 1)],
                &[(0, 0), (1, 0), (-1, 1), (0, 1)],
                &[(0, -1), (0, 0), (1, 0), (1, 1)],
            ],
        ),
        (
            I,
            [
                &[(-2, 0), (-1, 0), (0, 0), (1, 0)],
                &[(0, -2), (0, -1), (0, 0), (0, 1)],
                &[(-2, 0), (-1, 0), (0, 0), (1, 0)],
                &[(0, -2), (0, -1), (0, 0), (0, 1)],
            ],
        ),
    ];
    for (p, rots) in nes {
        for rot in 0..4u8 {
            assert_eq!(
                box_cells(KickSet::Nrs, p, rot),
                rel(pivot(p), rots[rot as usize]),
                "{p:?} rot {rot}"
            );
        }
    }
    // NES spawn: T/J/L flat side up (rotation 2), pivot in column 5 of a 10-wide field.
    let r = RuleConfig {
        kickset: KickSet::Nrs,
        ..RuleConfig::default()
    };
    for p in [T, J, L, Z, S, I] {
        let s = spawn_state(&r, p);
        assert_eq!(s.rot, if matches!(p, T | J | L) { 2 } else { 0 }, "{p:?}");
        assert_eq!(s.x + pivot(p).0, 5, "{p:?} pivot column");
    }
    assert_eq!(
        box_cells(KickSet::Nrs, O, 0),
        rel((0, 0), &[(0, 0), (1, 0), (0, 1), (1, 1)])
    );
}

#[test]
fn ars_bottom_aligns_flat_states_and_has_two_state_i_s_z() {
    use Piece::*;
    let bottom = |p, rot| {
        box_cells(KickSet::Ars, p, rot)
            .iter()
            .map(|c| c.1)
            .max()
            .unwrap()
    };
    for p in [T, J, L, S, Z] {
        assert_eq!(bottom(p, 0), 2, "{p:?} rot 0");
        assert_eq!(bottom(p, 2), 2, "{p:?} rot 2");
    }
    for p in [I, S, Z] {
        assert_eq!(
            box_cells(KickSet::Ars, p, 0),
            box_cells(KickSet::Ars, p, 2),
            "{p:?}"
        );
        assert_eq!(
            box_cells(KickSet::Ars, p, 1),
            box_cells(KickSet::Ars, p, 3),
            "{p:?}"
        );
    }
    let r = RuleConfig {
        kickset: KickSet::Ars,
        ..RuleConfig::default()
    };
    assert_eq!(spawn_state(&r, T).rot, 2);
}

#[test]
fn asc_i_and_o_rotate_about_one_fixed_block() {
    for p in [Piece::I, Piece::O] {
        let common = (1..4).fold(box_cells(KickSet::Asc, p, 0), |acc, rot| {
            acc.intersection(&box_cells(KickSet::Asc, p, rot))
                .copied()
                .collect()
        });
        assert_eq!(common.len(), 1, "{p:?}");
    }
    for p in [Piece::T, Piece::S, Piece::Z, Piece::L, Piece::J] {
        for rot in 0..4 {
            assert_eq!(cells(KickSet::Asc, p, rot), cells(KickSet::Srs, p, rot));
        }
    }
}

#[test]
fn srs_family_has_no_offsets() {
    for k in [
        KickSet::SrsPlus,
        KickSet::SrsX,
        KickSet::TetraX,
        KickSet::None,
    ] {
        for p in Piece::ALL {
            for rot in 0..4 {
                assert_eq!(cells(k, p, rot), cells(KickSet::Srs, p, rot));
            }
        }
    }
}
