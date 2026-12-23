//! Board operations and Zobrist hashing.

use tb_engine::movement::{collides, drop_to_floor, try_rotate, try_shift};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::{Board, Piece, PieceState, RotDir, RuleConfig, TetrioRng, BUFFER_ROWS};

fn recomputed(b: &Board) -> u64 {
    let rows = b.to_strings();
    let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs).hash()
}

#[test]
fn geometry_and_occupied() {
    let b = Board::new(10, 20);
    assert_eq!(
        (b.width(), b.height(), b.total_rows()),
        (10, 20, 20 + BUFFER_ROWS)
    );
    assert!(b.is_empty());
    assert_eq!((b.stack_height(), b.garbage_rows(), b.hash()), (0, 0, 0));
    assert!(!b.occupied(0, 0) && !b.occupied(9, 39));
    for (x, y) in [(-1, 0), (10, 0), (0, -1), (0, 40)] {
        assert!(b.occupied(x, y), "({x},{y}) must be out of bounds");
    }
    // The falling piece never enters the topmost row (row 39), which the board itself holds like any other: the
    // client's falling y always has a fraction and IsOccupied refuses a cell at top-down y in (−1, 0)
    // (`s<0||s>=e.T||(s=Math.ceil(s),…)`).
    let s = PieceState {
        piece: Piece::I,
        rot: 0,
        x: 0,
        y: 39,
    };
    let r = RuleConfig::default();
    assert!(
        !collides(&b, &r, s),
        "I in rot 0 sits one row below its box top: row 38 is legal"
    );
    assert!(collides(&b, &r, PieceState { y: 40, ..s }));
    assert!(!b.collides(cells(r.kickset, Piece::I, 0), 0, 40));
}

#[test]
fn from_to_strings_round_trip() {
    let rows = [
        "....T.....", //
        "#..#######",
        "GGGG.GGGGG",
        "GGGGGGGG.G",
    ];
    let b = Board::from_strings(&rows);
    assert_eq!(b.garbage_rows(), 2);
    assert_eq!(b.stack_height(), 4);
    assert_eq!(b.row(0), 0b10_1111_1111);
    assert!(b.occupied(4, 3) && !b.occupied(3, 3));
    let out = b.to_strings();
    assert_eq!(out.len(), 20);
    assert_eq!(
        &out[16..],
        ["....#.....", "#..#######", "GGGG.GGGGG", "GGGGGGGG.G"]
    );
    let back: Vec<&str> = out.iter().map(|s| s.as_str()).collect();
    assert_eq!(Board::from_strings(&back), b);
}

#[test]
fn place_and_clear_lines() {
    let r = RuleConfig::default();
    let mut b = Board::from_strings(&[
        "#.........", //
        "######.###",
        "GGGGGG.GGG",
        "GGGGGG.GGG",
    ]);
    assert_eq!(b.garbage_rows(), 2);
    // Vertical I (rot 1, column x + 2) into column 6.
    let s = drop_to_floor(
        &b,
        &r,
        PieceState {
            piece: Piece::I,
            rot: 1,
            x: 4,
            y: 30,
        },
    );
    assert_eq!((s.x, s.y), (4, 3));
    b.place(cells(r.kickset, s.piece, s.rot), s.x, s.y);
    assert_eq!(b.hash(), recomputed(&b));
    assert_eq!(b.clear_lines(), (3, 2));
    assert_eq!(b.garbage_rows(), 0);
    assert_eq!(b.stack_height(), 1);
    assert_eq!(b.to_strings()[19], "#.....#...");
    assert_eq!(b.hash(), recomputed(&b));
    assert_eq!(b.clear_lines(), (0, 0));
}

#[test]
fn clear_keeps_rows_between_cleared_ones_and_counts_only_garbage_rows() {
    let mut b = Board::from_strings(&[
        "##########", //
        "#.........",
        "GGGGGGGGGG", // a garbage row whose hole was filled
        "GGGGG.GGGG",
    ]);
    assert_eq!(b.clear_lines(), (2, 1));
    assert_eq!(b.garbage_rows(), 1);
    assert_eq!(&b.to_strings()[18..], ["#.........", "GGGGG.GGGG"]);
    assert_eq!(b.hash(), recomputed(&b));
}

#[test]
fn clears_move_the_garbage_rows_above_them_and_keep_those_below() {
    // only plain rows from the cleared one up: the garbage rows below keep their place
    let mut b = Board::from_strings(&[
        "#.........", //
        "##########",
        "GGGG.GGGGG",
        "GGGGG.GGGG",
    ]);
    assert_eq!(b.clear_lines(), (1, 0));
    assert_eq!(b.garbage_mask(), 0b11);
    assert_eq!(
        &b.to_strings()[17..],
        ["#.........", "GGGG.GGGGG", "GGGGG.GGGG"]
    );
    assert_eq!(b.hash(), recomputed(&b));
    // a garbage row above the cleared one (a starting map) moves down with its row
    let mut b = Board::from_strings(&[
        "GGG.GGGGGG", //
        "##########",
        "#.........",
    ]);
    assert_eq!(b.clear_lines(), (1, 0));
    assert_eq!(b.garbage_mask(), 0b10);
    assert_eq!(&b.to_strings()[18..], ["GGG.GGGGGG", "#........."]);
    assert_eq!(b.hash(), recomputed(&b));
}

#[test]
fn insert_garbage_shifts_up_and_discards_overflow() {
    let mut b = Board::from_strings(&["#........#"]);
    b.insert_garbage(3, 1, 2);
    assert_eq!(b.garbage_rows(), 2);
    assert_eq!(
        &b.to_strings()[17..],
        ["#........#", "GGG.GGGGGG", "GGG.GGGGGG"]
    );
    assert_eq!(b.hash(), recomputed(&b));
    b.insert_garbage(8, 2, 1);
    assert_eq!(b.to_strings()[19], "GGGGGGGG..");
    // A hole that does not fit before the right wall continues left of its column (TETR.IO client PushLine).
    b.insert_garbage(9, 3, 1);
    assert_eq!(b.to_strings()[19], "GGGGGGG...");
    assert_eq!(b.garbage_rows(), 4);
    b.insert_garbage(0, 1, 0);
    assert_eq!(b.garbage_rows(), 4);
    // Overflow: everything pushed above the 40 total rows is discarded.
    let (r0, r1) = (b.row(0), b.row(1));
    b.insert_garbage(5, 1, 38);
    assert_eq!(b.garbage_rows(), 40);
    assert_eq!((b.row(38), b.row(39)), (r0, r1));
    assert_eq!(b.row(37), 0b11_1101_1111);
    assert_eq!(b.hash(), recomputed(&b));
    assert_eq!(b.clear_lines(), (0, 0));
}

#[test]
fn incremental_hash_equals_recomputed_after_random_play() {
    let r = RuleConfig::default();
    let mut rng = TetrioRng::new(2024);
    let mut b = Board::new(10, 20);
    let mut locks = 0;
    for _ in 0..3000 {
        let piece = Piece::ALL[(rng.next_float() * 7.0) as usize];
        let mut s = spawn_state(&r, piece);
        if collides(&b, &r, s) {
            b = Board::new(10, 20);
            continue;
        }
        for _ in 0..(rng.next_float() * 4.0) as usize {
            if let Some(t) = try_rotate(&b, &r, s, RotDir::Cw) {
                s = t.state;
            }
        }
        let dx = if rng.next_float() < 0.5 { -1 } else { 1 };
        for _ in 0..(rng.next_float() * 6.0) as usize {
            s = try_shift(&b, &r, s, dx).unwrap_or(s);
        }
        let s = drop_to_floor(&b, &r, s);
        b.place(cells(r.kickset, s.piece, s.rot), s.x, s.y);
        b.clear_lines();
        if rng.next_float() < 0.1 {
            b.insert_garbage(
                (rng.next_float() * 10.0) as u8,
                1,
                1 + (rng.next_float() * 3.0) as u8,
            );
        }
        assert_eq!(b.hash(), recomputed(&b));
        locks += 1;
    }
    assert!(locks > 2000);
}

#[test]
fn equal_boards_have_equal_hashes() {
    let r = RuleConfig::default();
    let o = |x| PieceState {
        piece: Piece::O,
        rot: 0,
        x,
        y: 1,
    };
    let mut a = Board::new(10, 20);
    let mut b = Board::new(10, 20);
    for x in [0, 2, 4] {
        a.place(cells(r.kickset, Piece::O, 0), o(x).x, o(x).y);
    }
    for x in [4, 0, 2] {
        b.place(cells(r.kickset, Piece::O, 0), o(x).x, o(x).y);
    }
    assert_eq!(a.hash(), b.hash());
    assert_eq!(a, b);
    // Different boards differ (with overwhelming probability).
    b.place(cells(r.kickset, Piece::O, 0), 6, 1);
    assert_ne!(a.hash(), b.hash());
    // Clearing the two full rows returns to the empty hash.
    b.place(cells(r.kickset, Piece::O, 0), 8, 1);
    assert_eq!(b.clear_lines(), (2, 0));
    assert_eq!(b.hash(), 0);
    assert!(b.is_empty());
}
