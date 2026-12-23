//! Rules where the engine follows the official TETR.IO client rather than triangle.js (NOTES.md §2, the golden
//! exceptions of §1 "How each layer was verified"): kick-index spin upgrade, mini-only T, spawn column, ARS centre column, the chunk dispatch under
//! blocking "none", continuous / delayed entry, ARE, garbage smash, lock out and stock. Expected values are
//! derived by hand from the client functions named on each test.

use std::sync::Arc;

use tb_engine::game::{Game, Initial, LockResult, Outcome, REVIVE_DELAY};
use tb_engine::kicks::kick_list;
use tb_engine::movement::{detect_spin, drop_to_floor, is_immobile, try_rotate};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::*;

fn rules(kickset: KickSet, spins: SpinRule) -> RuleConfig {
    RuleConfig {
        kickset,
        spins,
        ..RuleConfig::default()
    }
}

fn t(rot: u8, x: i8, y: i8) -> PieceState {
    PieceState {
        piece: Piece::T,
        rot,
        x,
        y,
    }
}

/// A 180 whose 4th kick (0, −2) lifts the T two rows: the client upgrades the mini to a full spin (triangle's
/// hard-coded Fin/TST cases do not include it).
// src: TETR.IO client IsTSpin (`3 === falling.kick && (o = "normal")`), _InternalRotate (`kick = min(31, index)`;
// NOTES.md §2.2)
#[test]
fn fourth_kick_upgrades_a_180_spin() {
    let b = Board::from_strings(&[
        "...#......", // y5
        "..........",
        "...#.#....",
        ".....#....",
        "..........",
        "..........", // y0
    ]);
    let r = rules(KickSet::SrsPlus, SpinRule::TSpins);
    let k = try_rotate(&b, &r, t(3, 3, 3), RotDir::Flip).unwrap();
    assert_eq!(
        (k.state, k.kick_index, k.dx, k.dy, k.fin_or_tst),
        (t(1, 3, 5), 4, 0, -2, true)
    );
    // three corners, one front corner: mini by the corner rule, full through the upgrade
    assert_eq!(detect_spin(&b, &r, k.state, false), Spin::Mini);
    assert_eq!(detect_spin(&b, &r, k.state, k.fin_or_tst), Spin::Full);
}

/// The same for a clockwise rotation kicked up two rows by its 4th entry (1, −2); under mini-only the corner rule
/// makes it a mini (NOTES.md §2.2), the upgrade does not apply.
// src: TETR.IO client IsTSpin (NOTES.md §2.2)
#[test]
fn fourth_kick_upgrades_an_upward_cw_spin() {
    let b = Board::from_strings(&[
        "...#.#....", // y6
        "..#.......",
        ".....#....",
        "..#..#....",
        ".....#....",
        "..........",
        "..........", // y0
    ]);
    let r = rules(KickSet::SrsPlus, SpinRule::TSpins);
    let k = try_rotate(&b, &r, t(1, 2, 4), RotDir::Cw).unwrap();
    assert_eq!(
        (k.state, k.kick_index, k.dx, k.dy, k.fin_or_tst),
        (t(2, 3, 6), 4, 1, -2, true)
    );
    assert_eq!(detect_spin(&b, &r, k.state, k.fin_or_tst), Spin::Full);
    let mini_only = rules(KickSet::SrsPlus, SpinRule::MiniOnly);
    assert_eq!(
        detect_spin(&b, &mini_only, k.state, k.fin_or_tst),
        Spin::Mini
    );
    // A kick that is not the 4th entry never upgrades: the in-place rotation of the first case.
    let open = Board::new(10, 20);
    let k = try_rotate(&open, &r, t(0, 3, 5), RotDir::Cw).unwrap();
    assert_eq!((k.kick_index, k.fin_or_tst), (0, false));
}

/// mini-only: a T is mini when its corner rule passes (whatever its result) or when it is immobile; other pieces
/// only when immobile.
// src: TETR.IO client IsTSpin (NOTES.md §2.2)
#[test]
fn mini_only_t() {
    let r = rules(KickSet::SrsPlus, SpinRule::MiniOnly);
    // T rotation 2 at (0, 2): corners (0,2) (2,2) (0,0) occupied, (2,0) open; it can still move right
    let b = Board::from_strings(&[
        "#.#.......", // y2
        "..........",
        "#.........", // y0
    ]);
    let s = t(2, 0, 2);
    assert!(!b.collides(cells(r.kickset, Piece::T, 2), s.x, s.y));
    assert!(!is_immobile(&b, &r, s));
    assert_eq!(
        detect_spin(&b, &rules(KickSet::SrsPlus, SpinRule::TSpins), s, false),
        Spin::Mini
    );
    assert_eq!(detect_spin(&b, &r, s, false), Spin::Mini);
    // fewer than three corners and mobile: none; other pieces only count when immobile
    let open = Board::new(10, 20);
    assert_eq!(detect_spin(&open, &r, t(2, 3, 1), false), Spin::None);
    let i = PieceState {
        piece: Piece::I,
        ..t(0, 3, 0)
    };
    let i = drop_to_floor(&open, &r, i);
    assert_eq!(detect_spin(&open, &r, i, false), Spin::None);
}

/// Spawn column `ceil(W/2) − 1 − dx` (dx = 1, O: 0): equal to triangle on even widths, one further right for I
/// and O on odd widths.
// src: TETR.IO client Next (NOTES.md §2.1)
#[test]
fn spawn_column_on_odd_widths() {
    for (width, t_x, i_x, o_x) in [(9u8, 3, 3, 4), (10, 3, 3, 4), (11, 4, 4, 5), (4, 0, 0, 1)] {
        let r = RuleConfig {
            board_width: width,
            ..RuleConfig::default()
        };
        let x = |p| spawn_state(&r, p).x;
        assert_eq!(
            (x(Piece::T), x(Piece::I), x(Piece::O)),
            (t_x, i_x, o_x),
            "width {width}"
        );
    }
}

/// ARS centre-column rule: a kicked L/J/T rotation is refused when the first occupied cell of the 3×3 box around
/// the original centre (scanned top row first, left to right) is in the centre column; a side cell scanned
/// earlier allows it; rotations in place are never checked.
// src: TETR.IO client ComputeKick (`ARS.center_column`; NOTES.md §2.2)
#[test]
fn ars_centre_column() {
    let r = rules(KickSet::Ars, SpinRule::TSpins);
    // T rotation 2 at (3, 10): cells (3,9) (4,9) (5,9) (4,8), centre (4, 9). Rotation 3 in place needs (4, 10).
    let s = t(2, 3, 10);
    let box_rows = |top: &'static str| {
        let mut rows = vec![".........."; 11];
        rows[0] = top; // y10
        Board::from_strings(&rows)
    };
    let centre = box_rows("....#.....");
    // both kicks ((+1, 0), (−1, 0)) are free, but the centre cell above blocks them
    assert_eq!(try_rotate(&centre, &r, s, RotDir::Cw), None);
    // the same position under SRS kicks the rotation
    assert!(try_rotate(
        &centre,
        &rules(KickSet::Srs, SpinRule::TSpins),
        s,
        RotDir::Cw
    )
    .is_some());
    // a side cell scanned first ((3, 10)) allows the first kick
    let side = box_rows("...##.....");
    let k = try_rotate(&side, &r, s, RotDir::Cw).unwrap();
    assert_eq!((k.kick_index, k.state), (1, t(3, 4, 10)));
    // a rotation that fits in place is not checked
    let k = try_rotate(&centre, &r, s, RotDir::Flip).unwrap();
    assert_eq!((k.kick_index, k.state), (0, t(0, 3, 10)));
}

// ---------------------------------------------------------------------------------------------------------------
// Game scenarios

fn game(r: &RuleConfig, seed: u32) -> Game {
    Game::new(Arc::new(r.clone()), seed)
}

/// Hard-drops the current piece straight down at `frame`.
fn drop_now(g: &mut Game, frame: u32) -> LockResult {
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, frame, true)
}

/// The current piece at the bottom-left and a board whose `lines` bottom rows it completes (garbage rows if
/// `garbage`), plus one block at the right above them if `extra` (keeps the board non-empty).
fn clear_setup(g: &Game, lines: usize, garbage: bool, extra: bool) -> (PieceState, Board) {
    let p = g.current().unwrap().piece;
    let k = g.rules().kickset;
    let rot = (0..4)
        .find(|&r| {
            let ys: Vec<i8> = cells(k, p, r).iter().map(|c| c.1).collect();
            (ys.iter().max().unwrap() - ys.iter().min().unwrap() + 1) as usize >= lines
        })
        .unwrap();
    let cs = cells(k, p, rot);
    let s = PieceState {
        piece: p,
        rot,
        x: -cs.iter().map(|c| c.0).min().unwrap(),
        y: -cs.iter().map(|c| c.1).min().unwrap(),
    };
    let mut rows: Vec<String> = (0..lines)
        .map(|y| {
            (0..10)
                .map(|x| {
                    let piece = cs
                        .iter()
                        .any(|&(dx, dy)| (s.x + dx, s.y + dy) == (x, y as i8));
                    match (piece, garbage) {
                        (true, _) => '.',
                        (false, true) => 'G',
                        (false, false) => '#',
                    }
                })
                .collect()
        })
        .collect();
    if extra {
        rows.push(".........#".to_string());
    }
    let top_down: Vec<&str> = rows.iter().rev().map(String::as_str).collect();
    (s, Board::from_strings(&top_down))
}

/// Clears `lines` rows with the current piece (the board stays non-empty).
fn clear_now(g: &mut Game, lines: usize, garbage: bool, spin: Spin, frame: u32) -> LockResult {
    let (s, b) = clear_setup(g, lines, garbage, true);
    g.set_board(b);
    g.lock(s, spin, frame, true)
}

/// Under blocking "none" every chunk is sent without cancelling (surge parts, main attack, all clear) and the lock
/// tanks; under combo blocking the same chunks cancel.
// src: TETR.IO client AnnounceLines (surge `case "none": Offence`), AnnounceClear, end of AnnounceLines (NOTES.md §2.3)
#[test]
fn surge_and_all_clear_under_blocking_none() {
    let mut r = preset("tetra-league-s2").unwrap();
    r.garbage.blocking = GarbageBlocking::None;
    let mut g = game(&r, 2);
    // five spin singles: B2B 4 (client btb 5)
    for frame in 1..=5 {
        clear_now(&mut g, 1, false, Spin::Full, frame);
    }
    assert_eq!(
        g.combo_state(),
        attack::ComboState {
            b2b: 4,
            combo: 4,
            blighted: false
        }
    );
    g.receive_garbage(3, 1, 10);
    // a plain single breaks it: surge floor((5 − 4 + 3) × 1) = 4 → [1, 1, 2]; the single at combo 5 sends
    // floor(ln1p(5 × 1.25)) = 1; nothing is cancelled and the 3 lines enter
    let res = clear_now(&mut g, 1, false, Spin::None, 40);
    assert_eq!(res.sent.as_slice(), [1, 1, 2, 1]);
    assert_eq!((res.cancelled, res.tanked.len()), (0, 3));
    assert_eq!(g.pending_garbage(), 0);

    // all clear: the double's 1 and the all clear's 5 are sent, the pending 2 enter
    let all_clear = |blocking| {
        let mut r = preset("tetra-league-s2").unwrap();
        r.garbage.blocking = blocking;
        let rules = Arc::new(r);
        // an O completes two rows on its own
        let mut g = (1..)
            .map(|seed| Game::new(Arc::clone(&rules), seed))
            .find(|g| g.current().unwrap().piece == Piece::O)
            .unwrap();
        g.receive_garbage(2, 1, 0);
        let (s, b) = clear_setup(&g, 2, false, false);
        g.set_board(b);
        let res = g.lock(s, Spin::None, 50, true);
        assert!(res.pc);
        (
            res.sent.as_slice().to_vec(),
            res.cancelled,
            res.tanked.len(),
        )
    };
    assert_eq!(all_clear(GarbageBlocking::None), (vec![1, 5], 0, 2));
    // combo blocking: the double cancels 1 + 1 (opener phase), the all clear is sent in full, nothing enters
    assert_eq!(all_clear(GarbageBlocking::ComboBlocking), (vec![5], 2, 0));
}

/// Continuous entry: tanked lines roll in one per `entry_are` frames from `entry_are` frames after the tank;
/// lines still waiting can be cancelled; a blocked lock delays the next line by `are_bump`.
// src: TETR.IO client TakeAllDamage ("continuous"), ProcessGarbageARE, FightLines (garbageareentries first),
// ClearLines (`garbagearelockeduntil = max(…, frame + garbagearebump)`) (NOTES.md §2.4)
#[test]
fn continuous_entry_timeline() {
    let mut r = RuleConfig::default();
    r.garbage.entry = GarbageEntry::Continuous;
    r.garbage.opener_phase = 0;
    assert_eq!((r.garbage.entry_are, r.garbage.are_bump), (5, 12));
    let mut g = game(&r, 3);
    g.receive_garbage(4, 1, 0);
    let res = drop_now(&mut g, 50);
    assert_eq!(res.tanked.len(), 4);
    assert_eq!(g.board().garbage_rows(), 0);
    assert_eq!(
        (
            g.garbage().entering().len(),
            g.garbage().entry_locked_until()
        ),
        (4, 55)
    );
    for (frame, entered) in [(54, 0), (55, 1), (59, 1), (60, 2)] {
        g.advance_to(frame);
        assert_eq!(g.board().garbage_rows(), entered, "frame {frame}");
    }
    // a double at 61 cancels one waiting line (2 → 1) and, blocked, holds the rest until 61 + 12
    let res = clear_now(&mut g, 2, false, Spin::None, 61);
    assert_eq!(res.cancelled, 1);
    assert_eq!(
        (
            g.garbage().entering().len(),
            g.garbage().entry_locked_until()
        ),
        (1, 73)
    );
    g.advance_to(72);
    assert_eq!(g.garbage().entering().len(), 1);
    g.advance_to(73);
    assert_eq!(g.garbage().entering().len(), 0);
    assert_eq!(g.garbage().last_tank_time(), 73);
}

/// A line pushed in under the falling piece moves it up one row.
// src: TETR.IO client PushUpFallingIfNeeded (NOTES.md §2.6)
#[test]
fn entering_line_pushes_the_falling_piece_up() {
    let mut r = RuleConfig::default();
    r.garbage.entry = GarbageEntry::Continuous;
    let mut g = game(&r, 3);
    g.receive_garbage(1, 1, 0);
    drop_now(&mut g, 50);
    let cur = g.current().unwrap();
    let low = cur.y
        + cells(r.kickset, cur.piece, cur.rot)
            .iter()
            .map(|c| c.1)
            .min()
            .unwrap();
    // a stack up to the row below the piece (open at x = 9, far from the spawn columns)
    g.set_board(Board::from_strings(&vec!["#########."; low as usize]));
    g.advance_to(55);
    assert_eq!(g.board().garbage_rows(), 1);
    assert_eq!(
        g.current(),
        Some(PieceState {
            y: cur.y + 1,
            ..cur
        })
    );
    assert_eq!(g.entry().pushed, 1, "the push is reported for steppers");
}

/// The push that would lift the falling piece into the topmost matrix row tops out: the falling y always has a
/// fraction, so a cell in top-down row 0 sits at y in (−1, 0), which IsOccupied refuses (`s<0` before `Math.ceil`).
// src: TETR.IO client PushUpFallingIfNeeded (`if(!o(…,t.falling.y-1,…))return e.stm.LoseStockOrGameOver(…)`),
// IsOccupied `n<0||n>=e.W||(s<0||s>=e.T||(s=Math.ceil(s),…))`
#[test]
fn a_push_into_the_topmost_row_tops_out() {
    let mut r = RuleConfig::default();
    r.garbage.entry = GarbageEntry::Continuous;
    let mut g = game(&r, 3);
    g.receive_garbage(1, 1, 0);
    drop_now(&mut g, 50);
    let cur = g.current().unwrap();
    let dys: Vec<i8> = cells(r.kickset, cur.piece, cur.rot)
        .iter()
        .map(|c| c.1)
        .collect();
    let total = g.board().total_rows() as i8;
    // the piece's top cell in the row below the topmost, a stack up to the row below the piece (open at x = 9)
    let high = PieceState {
        y: total - 2 - dys.iter().max().unwrap(),
        ..cur
    };
    let low = high.y + dys.iter().min().unwrap();
    g.set_board(Board::from_strings(&vec!["#########."; low as usize]));
    g.move_current(high);
    g.advance_to(55);
    assert_eq!(g.entry().pushed, 0);
    assert_eq!(g.outcome(), Some(Outcome::ToppedOut));
}

/// A board whose only block is a cell of `next`'s spawn state that its in-place CW rotation, `after`'s spawn state
/// and the columns of the falling `cur` (which hard-drops past it) leave free; None if there is no such cell.
fn spawn_blocker(r: &RuleConfig, cur: PieceState, next: Piece, after: Piece) -> Option<Board> {
    let abs = |s: PieceState| -> Vec<(i8, i8)> {
        cells(r.kickset, s.piece, s.rot)
            .iter()
            .map(|&(dx, dy)| (s.x + dx, s.y + dy))
            .collect()
    };
    let n = spawn_state(r, next);
    let cw = abs(PieceState { rot: 1, ..n });
    let other = abs(spawn_state(r, after));
    let cur_cols: Vec<i8> = abs(cur).iter().map(|c| c.0).collect();
    let &(x, y) = abs(n)
        .iter()
        .find(|c| !cw.contains(c) && !other.contains(c) && !cur_cols.contains(&c.0))?;
    let row: String = (0..r.board_width as i8)
        .map(|c| if c == x { '#' } else { '.' })
        .collect();
    let mut rows = vec![".........."; y as usize + 1];
    rows[0] = &row;
    Some(Board::from_strings(&rows))
}

/// IRS / IHS and the block out. A spawn after ARE skips the first block-out check, applies the buffered hold or
/// rotation, then checks; a spawn without ARE (straight from the lock) checks first. The next piece's spawn is
/// blocked, its CW rotation is not: after ARE the initial rotation (or hold) saves it, without ARE it blocks out.
// src: TETR.IO client Next (`!t && ConsiderBlockout() ? lose : IHS ? Hold(!0, t) : (irs && Rotate(irs, !0),
// ConsiderBlockout() ? lose : …)`, t = called by the "are" timer), Hold (`Next(hold, t, !0)`)
#[test]
fn initial_rotation_and_hold_after_are_avoid_the_block_out() {
    for are in [7u16, 0] {
        for initial in [
            Initial {
                rotation: 1,
                ..Initial::default()
            },
            Initial {
                hold: true,
                ..Initial::default()
            },
        ] {
            let r = RuleConfig {
                are,
                ..RuleConfig::default()
            };
            // the first seed whose first three pieces allow such a block
            let (mut g, next, after, board) = (1..)
                .find_map(|seed| {
                    let g = game(&r, seed);
                    let (next, after) = (g.queue()[0], g.queue()[1]);
                    let b = spawn_blocker(&r, g.current().unwrap(), next, after)?;
                    Some((g, next, after, b))
                })
                .unwrap();
            g.set_board(board);
            if are == 0 {
                g.set_initial(initial);
            }
            let res = drop_now(&mut g, 50);
            let at = format!("are {are}, {initial:?}");
            if are == 0 {
                assert!(
                    res.topout && g.is_dead(),
                    "{at}: blocked out before IRS / IHS"
                );
                continue;
            }
            g.set_initial(initial);
            g.advance_to(57);
            assert!(!g.is_dead(), "{at}");
            let cur = g.current().unwrap();
            if initial.hold {
                assert_eq!(cur, spawn_state(&r, after), "{at}");
                assert_eq!((g.hold_piece(), g.can_hold()), (Some(next), false), "{at}");
            } else {
                let n = spawn_state(&r, next);
                assert_eq!(cur, PieceState { rot: 1, ..n }, "{at}");
                assert!(g.entry().rotation.is_some(), "{at}");
            }
        }
    }
}

/// Delayed entry: line k enters at `frame + entry_are·(k+1)` and the next piece waits for
/// `max(ARE, lines·entry_are)` frames.
// src: TETR.IO client TakeAllDamage ("delayed": WaitFrames), ClearLines (ARE `max(…, lastreceivedcount ×
// garbageare)`) (NOTES.md §2.4)
#[test]
fn delayed_entry_delays_the_spawn() {
    let mut r = RuleConfig::default();
    r.garbage.entry = GarbageEntry::Delayed;
    let mut g = game(&r, 3);
    g.receive_garbage(3, 1, 0);
    let res = drop_now(&mut g, 50);
    assert_eq!((res.tanked.len(), res.spawn_delay), (3, 15));
    let at: Vec<u32> = g.garbage().delayed().map(|(f, _)| f).collect();
    assert_eq!(at, [55, 60, 65]);
    assert_eq!((g.current(), g.spawn_frame()), (None, Some(65)));
    assert!(!g.can_hold() && !g.hold());
    for (frame, entered) in [(54, 0), (55, 1), (60, 2), (64, 2)] {
        g.advance_to(frame);
        assert_eq!(g.board().garbage_rows(), entered, "frame {frame}");
        assert!(g.current().is_none());
    }
    g.advance_to(65);
    assert_eq!(g.board().garbage_rows(), 3);
    assert!(g.current().is_some() && g.spawn_frame().is_none());
}

/// Instant entry with a non-zero ARE: the tank waits for the next spawn.
// src: TETR.IO client ClearLines (last statement: `nextwilltank` when ARE and instant entry), "are" timer
#[test]
fn instant_entry_tanks_at_the_spawn_after_are() {
    let r = RuleConfig {
        are: 7,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 3);
    g.receive_garbage(2, 1, 0);
    let res = drop_now(&mut g, 50);
    assert!(res.tanked.is_empty());
    assert_eq!((res.spawn_delay, g.spawn_frame()), (7, Some(57)));
    g.advance_to(56);
    assert_eq!((g.board().garbage_rows(), g.current()), (0, None));
    g.advance_to(57);
    assert_eq!(g.board().garbage_rows(), 2);
    assert!(g.current().is_some());
}

/// Garbage rows cleared by a lock restart the messiness-timeout clock.
// src: TETR.IO client AnnounceDownstack (`lasttanktime = frame`; NOTES.md §2.4)
#[test]
fn garbage_clear_sets_last_tank_time() {
    let mut g = game(&RuleConfig::default(), 4);
    clear_now(&mut g, 1, false, Spin::None, 70);
    assert_eq!(g.garbage().last_tank_time(), 0);
    clear_now(&mut g, 1, true, Spin::None, 77);
    assert_eq!(g.garbage().last_tank_time(), 77);
}

/// A pillar under the spawn area (columns 3..=6, rows 0..=20): the piece lands above the visible field and the
/// next one cannot spawn.
fn pillar() -> Board {
    Board::from_strings(&["...####..."; 21])
}

/// Stock: a top out with a life left pauses the game, and `REVIVE_DELAY` frames later the board and the pending
/// segments are emptied, B2B / combo / hold reset and the next piece spawns; without lives the game ends.
// src: TETR.IO client LoseStockOrGameOver, ReviveFromStockLoss, DestroyBoard (NOTES.md §2.6)
#[test]
fn stock_revive() {
    let r = RuleConfig {
        stock: 1,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 6);
    clear_now(&mut g, 2, false, Spin::Full, 10);
    assert!(g.combo_state().b2b >= 0);
    assert!(g.hold());
    g.set_board(pillar());
    let res = drop_now(&mut g, 100);
    assert!(res.topout && !g.is_dead());
    g.receive_garbage(3, 1, 100);
    assert_eq!(res.spawn_delay, REVIVE_DELAY);
    assert_eq!((g.current(), g.spawn_frame()), (None, Some(190)));
    assert_eq!((g.stock(), g.pending_garbage()), (1, 3));
    g.advance_to(189);
    assert!(g.current().is_none());
    g.advance_to(190);
    assert!(g.current().is_some());
    assert_eq!((g.stock(), g.pending_garbage()), (0, 0));
    assert!(g.board().is_empty());
    assert_eq!(g.combo_state(), attack::ComboState::default());
    assert_eq!(g.hold_piece(), None);
    // no life left: game over
    g.set_board(pillar());
    let res = drop_now(&mut g, 200);
    assert!(res.topout && g.is_dead() && res.spawn_delay == 0);
    assert_eq!(g.spawn_frame(), None);

    // infinite stock never runs out
    let r = RuleConfig {
        infinite_stock: true,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 6);
    for i in 0..3 {
        g.set_board(pillar());
        assert!(drop_now(&mut g, 1000 * i + 100).topout);
        g.advance_to(1000 * i + 190);
        assert!(g.current().is_some() && !g.is_dead());
    }
    assert_eq!(g.stock(), 0);
}

/// Lock out (lowest cell above the visible field) costs a life like a block out.
// src: TETR.IO client _InternalLockout, LoseStockOrGameOver (NOTES.md §2.6)
#[test]
fn lockout_with_stock() {
    let r = RuleConfig {
        lockout: true,
        stock: 1,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 6);
    g.set_board(Board::from_strings(&["...####..."; 20]));
    let res = drop_now(&mut g, 10);
    assert!(res.topout && !g.is_dead());
    assert_eq!(res.spawn_delay, REVIVE_DELAY);
    g.advance_to(100);
    assert!(g.current().is_some() && g.board().is_empty());
}

/// Garbage smash: a line arriving while the top row of the full matrix is filled tops out.
// src: TETR.IO client AreWeToppedYet (NOTES.md §2.6)
#[test]
fn garbage_smash() {
    let mut r = RuleConfig::default();
    r.garbage.entry = GarbageEntry::Delayed;
    let mut g = game(&r, 6);
    g.receive_garbage(1, 1, 0);
    drop_now(&mut g, 50);
    let mut rows = vec![".........."; BUFFER_ROWS + 20];
    rows[0] = "##########";
    g.set_board(Board::from_strings(&rows));
    g.advance_to(55);
    assert!(g.is_dead());
}

/// The lock-out board of `lockout_with_stock`: a hard-dropped piece lands entirely above the visible field.
fn lockout_stack() -> Board {
    Board::from_strings(&["...####..."; 20])
}

/// Every lock recomputes the deferred tank: a lock that blocks entry never tanks at its ARE end, even when an
/// earlier lock (here a lock out whose own "are" timer already ran during the pause) had set the flag.
// src: TETR.IO client ClearLines (`nextwilltank = !blocked` on every lock), "are" timer
// (`nextwilltank && TakeAllDamage()`)
#[test]
fn blocked_lock_after_a_lockout_does_not_tank() {
    let r = RuleConfig {
        lockout: true,
        stock: 1,
        are: 5,
        line_clear_are: 5,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 6);
    g.set_board(lockout_stack());
    assert!(drop_now(&mut g, 10).topout);
    g.advance_to(100);
    assert!(g.current().is_some() && g.board().is_empty());
    g.receive_garbage(4, 1, 101);
    // a single after the revive sends nothing; combo blocking: blocked, so no tank at its ARE end
    let res = clear_now(&mut g, 1, false, Spin::None, 131);
    assert_eq!(
        (res.sent.total(), res.cancelled, res.tanked.len()),
        (0, 0, 0)
    );
    g.advance_to(140);
    assert!(g.current().is_some());
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (4, 0));
}

/// A lock out still schedules its "are" timer: at the ARE end the deferred tank runs during the pause (onto the
/// board the revive then destroys, drawing the garbage RNG), and the next piece only comes with the revive.
// src: TETR.IO client Lock (`_InternalLockout(n)`, then `if (s) return WaitFrames(s, "are")`), "are" timer
// (`nextwilltank && TakeAllDamage(); Next()`), Next (`if (pause) return`), TakeAllDamage (no pause check)
#[test]
fn lockout_are_timer_tanks_during_the_pause() {
    let r = RuleConfig {
        lockout: true,
        stock: 1,
        are: 6,
        line_clear_are: 6,
        ..RuleConfig::default()
    };
    let mut g = game(&r, 6);
    g.receive_garbage(3, 1, 0);
    g.set_board(lockout_stack());
    let res = drop_now(&mut g, 30);
    assert!(res.topout && res.tanked.is_empty());
    g.advance_to(35);
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (3, 0));
    g.advance_to(36);
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (0, 3));
    assert_eq!(g.garbage().last_tank_time(), 36);
    assert!(g.garbage().last_column().is_some());
    assert_eq!((g.current(), g.spawn_frame()), (None, Some(120)));
    g.advance_to(120);
    assert!(g.current().is_some() && g.board().is_empty());
}

/// An ARE longer than the revive delay: the revive spawns a piece, then the lock's own "are" timer calls `Next`
/// again and replaces it with the following one. With an ARE of exactly `REVIVE_DELAY` the "are" timer (scheduled
/// after the revive, so it fires first) still finds the game paused: one spawn. (The lock out leaves the IHS flag
/// clear, so the revive toggles it on and its piece is held at once.)
// src: TETR.IO client LoseStockOrGameOver (`WaitFrames(90, "revive-from-stock-loss")`), Lock (`WaitFrames(s,
// "are")` after `_InternalLockout`), "are" timer (`Next(void 0, true)`), ExecuteWaitingFrames (newest first),
// ReviveFromStockLoss (`fm.Clean()`: `flags ^= ACTION_IHS`)
#[test]
fn are_longer_than_the_revive_spawns_again() {
    let lockout_game = |are: u16| {
        let r = RuleConfig {
            lockout: true,
            stock: 1,
            are,
            ..RuleConfig::default()
        };
        let mut g = game(&r, 6);
        g.set_board(lockout_stack());
        let following = g.queue()[..3].to_vec();
        assert!(drop_now(&mut g, 10).topout);
        (r, g, following)
    };
    let (r, mut g, following) = lockout_game(100);
    g.advance_to(100);
    assert_eq!(g.current(), Some(spawn_state(&r, following[1])));
    assert_eq!(g.hold_piece(), Some(following[0]));
    g.advance_to(109);
    assert_eq!(g.current(), Some(spawn_state(&r, following[1])));
    g.advance_to(110);
    assert_eq!(g.current(), Some(spawn_state(&r, following[2])));

    let (r, mut g, following) = lockout_game(REVIVE_DELAY as u16);
    g.advance_to(100);
    assert_eq!(g.current(), Some(spawn_state(&r, following[1])));
    assert_eq!(g.hold_piece(), Some(following[0]));
    assert_eq!(g.queue()[0], following[2]);
}

/// Continuous entry: a line that smashes is consumed, but the entry lock and the messiness-timeout clock are not
/// updated.
// src: TETR.IO client ProcessGarbageARE (`y() || (…, lasttanktime = frame, …, garbagearelockeduntil = frame +
// garbageare)`, y = AreWeToppedYet)
#[test]
fn continuous_entry_smash_keeps_the_entry_clock() {
    let mut r = RuleConfig {
        stock: 1,
        ..RuleConfig::default()
    };
    r.garbage.entry = GarbageEntry::Continuous;
    let mut g = game(&r, 6);
    g.receive_garbage(2, 1, 0);
    drop_now(&mut g, 50);
    assert_eq!(
        (
            g.garbage().entering().len(),
            g.garbage().entry_locked_until()
        ),
        (2, 55)
    );
    assert_eq!(g.garbage().last_tank_time(), 50);
    let mut rows = vec![".........."; BUFFER_ROWS + 20];
    rows[0] = "##########";
    g.set_board(Board::from_strings(&rows));
    g.advance_to(55);
    assert!(g.current().is_none() && !g.is_dead());
    assert_eq!(g.board().garbage_rows(), 0);
    assert_eq!(
        (
            g.garbage().entering().len(),
            g.garbage().entry_locked_until()
        ),
        (1, 55)
    );
    assert_eq!(g.garbage().last_tank_time(), 50);
}

/// ARS gives the I piece an empty kick table: a rotation that fails in place fails.
// src: TETR.IO client kicksets.ARS (`i_kicks` all empty), GetPieceKickset (`kickset_special: "i"` ⇒ `i_kicks`),
// ComputeKick (empty list ⇒ `return false`)
#[test]
fn ars_i_never_kicks() {
    for (from, to) in (0..4u8).flat_map(|a| (0..4u8).map(move |b| (a, b))) {
        assert!(kick_list(KickSet::Ars, Piece::I, from, to).is_empty());
    }
    let r = rules(KickSet::Ars, SpinRule::TSpins);
    let s = PieceState {
        piece: Piece::I,
        rot: 1,
        x: 7,
        y: 5,
    };
    let b = Board::new(10, 20);
    assert!(try_rotate(&b, &r, s, RotDir::Cw).is_none());
    assert!(try_rotate(&b, &r, s, RotDir::Ccw).is_none());
    // the general table still kicks the other pieces
    assert_eq!(kick_list(KickSet::Ars, Piece::T, 0, 1), &[(1, 0), (-1, 0)]);
}

/// ASC's I rotates about box cell (1, 1) (y down), i.e. the client's centre: from the spawn on an empty 10×20
/// board the three clockwise rotations land where the client's offsets put them.
// src: TETR.IO client kicksets.ASC `additional_offsets.i = [[0,0],[-1,0],[-1,-1],[0,-1]]`, Next (`x = ceil(W/2) −
// 1 + ox`, `y = B − 2.04 + oy`), ComputeKick (`[h, u] = [p − l, d − c]`)
#[test]
fn asc_i_rotates_about_the_client_pivot() {
    let r = rules(KickSet::Asc, SpinRule::TSpins);
    let b = Board::new(10, 20);
    let abs = |s: PieceState| -> Vec<(i8, i8)> {
        let mut v: Vec<(i8, i8)> = cells(r.kickset, s.piece, s.rot)
            .iter()
            .map(|&(dx, dy)| (s.x + dx, s.y + dy))
            .collect();
        v.sort();
        v
    };
    let mut s = spawn_state(&r, Piece::I);
    assert_eq!(abs(s), [(3, 21), (4, 21), (5, 21), (6, 21)]);
    let expected: [[(i8, i8); 4]; 3] = [
        [(4, 19), (4, 20), (4, 21), (4, 22)],
        [(2, 21), (3, 21), (4, 21), (5, 21)],
        [(4, 20), (4, 21), (4, 22), (4, 23)],
    ];
    for want in expected {
        let k = try_rotate(&b, &r, s, RotDir::Cw).unwrap();
        assert_eq!(k.kick_index, 0);
        s = k.state;
        assert_eq!(abs(s), want, "rot {}", s.rot);
    }
}

/// The initial-hold flag (TETR.IO `ACTION_IHS`) lives on the piece and survives a lost life through XORs: Next sets
/// it for a held hold key (`ihs` "hold") and consumes it for the initial hold; a block out at Next's first check
/// toggles it, and the revive's `Clean()` toggles it again before its Next. So a block out at the first check with the
/// flag clear revives without a hold, with the flag set (key held) revives with one; a block out at the second check
/// (spawn after ARE) or a lock out leaves the flag clear, and the revive starts with an automatic initial hold.
// src: TETR.IO client FallingManager.Next (`"hold"===ihs && inputHold && !n && (flags |= ACTION_IHS)`; first-check
// block out: `LoseStockOrGameOver(…), i.flags ^= ACTION_IHS, i.irs = 0`; `flags & ACTION_IHS ? (flags ^=
// ACTION_IHS, Hold(!0, t))`; the mask cleared by Next leaves ACTION_IHS), Clean (`flags ^= ACTION_IHS, irs = 0`),
// ReviveFromStockLoss (`hold = null, …, fm.Clean(), fm.Next()`)
#[test]
fn initial_hold_flag_across_a_lost_life() {
    // (ARE: the block out is at the first check without, at the second with; the flag at the top out; lock out
    // instead of block out) → the flag during the pause, and whether the revive holds
    let base = RuleConfig {
        stock: 1,
        ..RuleConfig::default()
    };
    for (are, flag, lockout, paused_flag, hold) in [
        (0, false, false, true, false),
        (0, true, false, false, true),
        (7, false, false, false, true),
        (0, false, true, false, true),
    ] {
        let r = RuleConfig {
            are,
            line_clear_are: are,
            lockout,
            ..base.clone()
        };
        let mut g = game(&r, 6);
        g.set_board(if lockout { lockout_stack() } else { pillar() });
        let q = g.queue()[..3].to_vec();
        g.set_initial(Initial {
            hold: flag,
            ..Initial::default()
        });
        assert!(drop_now(&mut g, 10).topout || are > 0);
        g.advance_to(10 + are as u32);
        assert!(g.is_paused() && !g.is_dead());
        assert_eq!(g.initial().hold, paused_flag, "flag while paused");
        g.advance_to(10 + are as u32 + REVIVE_DELAY);
        // a lock out keeps the next piece in the queue; a block out consumed it
        let first = if lockout { q[0] } else { q[1] };
        let after = if lockout { q[1] } else { q[2] };
        let at = format!("are {are}, flag {flag}, lockout {lockout}");
        assert!(g.board().is_empty(), "{at}");
        if hold {
            assert_eq!(g.hold_piece(), Some(first), "{at}");
            assert_eq!(g.current().unwrap().piece, after, "{at}");
        } else {
            assert_eq!(g.hold_piece(), None, "{at}");
            assert_eq!(g.current().unwrap().piece, first, "{at}");
        }
        assert!(!g.initial().hold, "{at}: consumed");
    }
    // without hold the flag is consumed and the revived piece plays on
    let r = RuleConfig {
        lockout: true,
        hold: false,
        ..base
    };
    let mut g = game(&r, 6);
    g.set_board(lockout_stack());
    let next = g.queue()[0];
    assert!(drop_now(&mut g, 10).topout);
    g.advance_to(10 + REVIVE_DELAY);
    assert_eq!((g.hold_piece(), g.current().unwrap().piece), (None, next));
    assert!(!g.initial().hold);
}

// With a line-clear ARE the client animates every cleared cell: one garbage-RNG float per cell (board width per
// cleared line) as the lines are removed, in any mode. Without it nothing is drawn.
// src: TETR.IO client ClearLines (`RemoveLinesFromStack(n, void 0, lineclear_are > 0)`), RemoveLinesFromStack (`if
// (i) for (i < n.length) for (o < W) { a = s · (|falling.x − o| / W) · (.8 + .4 · rngex.nextFloat());
// WaitFrames(…, "clearanim", …) }`; "clearanim" and "are_collapse" only draw)
#[test]
fn line_clear_are_draws_one_float_per_cleared_cell() {
    for are in [0, 10] {
        let r = RuleConfig {
            line_clear_are: are,
            ..RuleConfig::default()
        };
        let mut g = game(&r, 3);
        let mut expected = g.garbage().rng();
        let res = clear_now(&mut g, 2, false, Spin::None, 1);
        assert_eq!(res.lines, 2);
        for _ in 0..if are > 0 { 20 } else { 0 } {
            expected.next();
        }
        assert_eq!(g.garbage().rng(), expected, "lineclear_are {are}");
    }
}
