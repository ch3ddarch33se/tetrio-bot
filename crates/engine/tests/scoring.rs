//! Solo modes (NOTES.md §2.3, §2.6): score per lock, Blitz levels and gravity, 40L / Blitz objectives,
//! Zen progress, levels, gravity and revive, drop points via `Match::lock`, stats.
//! Expected values are computed by hand from the client formulas quoted per test.

use std::sync::Arc;

use tb_engine::attack::{Clear, ComboState};
use tb_engine::game::{Game, LockResult, Outcome, REVIVE_DELAY};
use tb_engine::movegen::Placement;
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::scoring::{
    apm, level_gravity, level_lines_needed, lock_points, pps, vs, zen_gravity, zen_progress,
};
use tb_engine::versus::Match;
use tb_engine::{AllClear, Board, Objective, Piece, PieceState, RuleConfig, Spin, Zen, ZenGravity};

const FULL: u32 = 0x3ff;

fn game(name: &str, seed: u32) -> Game {
    Game::new(Arc::new(preset(name).unwrap()), seed)
}

/// Bottom-up row bitmasks -> board (no garbage rows).
fn board(rows: &[u32]) -> Board {
    let strings: Vec<String> = rows
        .iter()
        .rev()
        .map(|&row| {
            (0..10)
                .map(|x| if row >> x & 1 != 0 { '#' } else { '.' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = strings.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs)
}

/// Clears `lines` rows with the current piece at the bottom-left, locked with `spin` at `frame`. With `block`, a
/// block above at x = 9 prevents an all clear; without it the rows hold nothing but the piece's gaps.
fn clear_now(
    g: &mut Game,
    lines: usize,
    spin: Spin,
    frame: u32,
    hard: bool,
    block: bool,
) -> LockResult {
    let (s, rows) = clear_rows(g, lines, block);
    g.set_board(board(&rows));
    g.lock(s, spin, frame, hard)
}

/// The placement and the bottom-up rows of `clear_now`.
fn clear_rows(g: &Game, lines: usize, block: bool) -> (PieceState, Vec<u32>) {
    let piece = g.current().unwrap().piece;
    let k = g.rules().kickset;
    let rot = (0..4)
        .find(|&r| {
            let ys: Vec<i8> = cells(k, piece, r).iter().map(|c| c.1).collect();
            (ys.iter().max().unwrap() - ys.iter().min().unwrap() + 1) as usize >= lines
        })
        .unwrap();
    let cs = cells(k, piece, rot);
    let s = PieceState {
        piece,
        rot,
        x: -cs.iter().map(|c| c.0).min().unwrap(),
        y: -cs.iter().map(|c| c.1).min().unwrap(),
    };
    let mut rows = vec![FULL; lines];
    for &(dx, dy) in cs {
        let y = (s.y + dy) as usize;
        if y < lines {
            rows[y] &= !(1 << (s.x + dx));
        }
    }
    if block {
        rows.push(1 << 9);
    }
    (s, rows)
}

/// Hard-drops the current piece straight down (no clear on an empty-enough board).
fn drop_now(g: &mut Game, frame: u32) -> LockResult {
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, frame, true)
}

fn cs(b2b: i16, combo: i16) -> ComboState {
    ComboState {
        b2b,
        combo,
        blighted: false,
    }
}

fn clr(lines: u8, spin: Spin, pc: bool) -> Clear {
    Clear {
        piece: Piece::T,
        lines,
        spin,
        pc,
        garbage_cleared: 0,
    }
}

// NOTES.md §2.3 (AnnounceLines): table, B2B ×1.5 when `(lines || a) && btb > 1 && u`, combo +50·(combo − 1) after
// the multiplier. Our counters are the client's minus one (client btb = b2b + 1, client combo = combo + 1).
#[test]
fn lock_points_follow_the_client_table() {
    let none = None;
    // single, first clear: 100
    assert_eq!(
        lock_points(none, &clr(1, Spin::None, false), cs(-1, -1), cs(-1, 0)),
        100
    );
    // T-spin double continuing B2B (client btb 1 → 2): 1200 × 1.5
    assert_eq!(
        lock_points(none, &clr(2, Spin::Full, false), cs(0, -1), cs(1, 0)),
        1800
    );
    // quad at client btb 4, client combo 4: 800 × 1.5 + 50 × 3
    assert_eq!(
        lock_points(none, &clr(4, Spin::None, false), cs(2, 2), cs(3, 3)),
        1350
    );
    // mini T-spin triple: 800; mini quad 1600
    assert_eq!(
        lock_points(none, &clr(3, Spin::Mini, false), cs(-1, -1), cs(0, 0)),
        800
    );
    assert_eq!(
        lock_points(none, &clr(4, Spin::Mini, false), cs(-1, -1), cs(0, 0)),
        1600
    );
    // no-line spins never get ×1.5 (no lines, a = 0): 400 and 100
    assert_eq!(
        lock_points(none, &clr(0, Spin::Full, false), cs(5, -1), cs(5, -1)),
        400
    );
    assert_eq!(
        lock_points(none, &clr(0, Spin::Mini, false), cs(5, -1), cs(5, -1)),
        100
    );
    assert_eq!(
        lock_points(none, &clr(0, Spin::None, false), cs(5, -1), cs(5, -1)),
        0
    );
    // penta 1200, 7 lines 1200 + 400·2; spin penta 3200 (minis included), spin 6 lines 3200 + 600
    assert_eq!(
        lock_points(none, &clr(5, Spin::None, false), cs(-1, -1), cs(-1, 0)),
        1200
    );
    assert_eq!(
        lock_points(none, &clr(7, Spin::None, false), cs(-1, -1), cs(-1, 0)),
        2000
    );
    assert_eq!(
        lock_points(none, &clr(5, Spin::Mini, false), cs(-1, -1), cs(0, 0)),
        3200
    );
    assert_eq!(
        lock_points(none, &clr(6, Spin::Full, false), cs(-1, -1), cs(0, 0)),
        3800
    );

    // `u = allclear_b2b_sends || !(allclear_b2b === a && allclear)`: an all-clear single whose only B2B reason is
    // the all clear (a = allclear_b2b = 1, client btb 1 → 2) gets no ×1.5 unless sends …
    let ac = AllClear {
        garbage: 5.0,
        b2b: 1,
        b2b_sends: false,
        b2b_dupes: false,
        charges: false,
    };
    let pc_single = clr(1, Spin::None, true);
    assert_eq!(lock_points(Some(&ac), &pc_single, cs(0, -1), cs(1, 0)), 100);
    let sends = AllClear {
        b2b_sends: true,
        ..ac
    };
    assert_eq!(
        lock_points(Some(&sends), &pc_single, cs(0, -1), cs(1, 0)),
        150
    );
    // … and an all-clear quad with dupes (a = 1 + 1 = 2 ≠ allclear_b2b) does: 800 × 1.5
    let dupes = AllClear {
        b2b_dupes: true,
        ..ac
    };
    let pc_quad = clr(4, Spin::None, true);
    assert_eq!(
        lock_points(Some(&dupes), &pc_quad, cs(0, -1), cs(2, 0)),
        1200
    );
}

// NOTES.md §2.6: the Blitz level table (levelspeed 0.42, levelgbase 0.65, levelgspeed 0.007), G to the printed digits.
#[test]
fn blitz_level_table() {
    let l = preset("blitz").unwrap().levels.unwrap();
    let needed = [
        3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 24, 26, 28, 30, 32, 34, 36, 38, 40, 42,
    ];
    let g = [
        "0.01667", "0.02592", "0.04120", "0.06697", "0.1113", "0.1894", "0.3299", "0.5885",
        "1.0754", "2.0142", "3.8687", "7.6234", "15.42", "32.03", "68.34", "149.9", "338", "786",
        "1879", "4629",
    ];
    let mut total = 0;
    for level in 1..=20u32 {
        let i = level as usize - 1;
        assert_eq!(level_lines_needed(&l, level), needed[i], "L{level}");
        total += needed[i];
        let printed: f64 = g[i].parse().unwrap();
        let decimals = g[i].split('.').nth(1).map_or(0, str::len);
        let tol = 0.5 * 10f64.powi(-(decimals as i32));
        let got = level_gravity(&l, level);
        assert!((got - printed).abs() <= tol, "L{level}: {got} vs {}", g[i]);
    }
    assert_eq!(total, 450);
    // exact cases: G(1) = 1/60, G(2) = 1/60/(0.65 − 0.007)
    assert_eq!(level_gravity(&l, 1), 1.0 / 60.0);
    assert_eq!(level_gravity(&l, 2), 1.0 / 60.0 / (0.65 - 0.007));
    // levelstatic: a fixed requirement
    let fixed = tb_engine::Levels {
        fixed: Some(10),
        ..l
    };
    assert_eq!(level_lines_needed(&fixed, 7), 10);
}

// TETR.IO client AnnounceLines (`levels && LevelLines(s)` first): leveling runs before scoring (a clear that levels up is scored at the new level), leftover lines
// carry over, the gravity follows the level, and every clear is × level.
#[test]
fn blitz_scripted_sequence() {
    let r = Arc::new(preset("blitz").unwrap());
    // pieces 3 and 5 make triples: not O
    let mut g = (1..)
        .map(|s| Game::new(Arc::clone(&r), s))
        .find(|g| g.queue()[2] != Piece::O && g.queue()[4] != Piece::O)
        .unwrap();
    assert_eq!((g.level(), g.level_progress()), (1, (0, 3)));
    assert_eq!(g.gravity(), 1.0 / 60.0);
    // 1. single, client combo 1: 100 × 1
    clear_now(&mut g, 1, Spin::None, 1, true, true);
    assert_eq!((g.score(), g.level_progress()), (100, (1, 3)));
    // 2. single, client combo 2: (100 + 50) × 1
    clear_now(&mut g, 1, Spin::None, 2, true, true);
    assert_eq!((g.score(), g.level_progress()), (250, (2, 3)));
    // 3. double: 4 lines ≥ 3 ⇒ level 2 (1 line carried, 5 needed); client combo 3: (300 + 100) × 2
    clear_now(&mut g, 2, Spin::None, 3, true, true);
    assert_eq!(
        (g.score(), g.level(), g.level_progress()),
        (1050, 2, (1, 5))
    );
    assert_eq!(g.gravity(), 1.0 / 60.0 / (0.65 - 0.007));
    // 4. triple, client combo 4: (500 + 150) × 2
    clear_now(&mut g, 3, Spin::None, 4, true, true);
    assert_eq!((g.score(), g.level_progress()), (2350, (4, 5)));
    // 5. no clear: combo resets, no points
    g.set_board(Board::new(10, 20));
    drop_now(&mut g, 5);
    assert_eq!(g.score(), 2350);
    // 6. triple: 7 ≥ 5 ⇒ level 3 (2 carried, 7 needed); combo 1: 500 × 3
    clear_now(&mut g, 3, Spin::None, 6, true, true);
    assert_eq!(
        (g.score(), g.level(), g.level_progress()),
        (3850, 3, (2, 7))
    );
    let base = 0.65 - 2.0 * 0.007;
    assert_eq!(g.gravity(), 1.0 / 60.0 / (base * base));
    // An all clear adds 3500 × level on top of the clear: the piece completes every row it occupies (I: a single,
    // anything else: a double), after a non-clearing drop that reset the combo: (100 or 300 + 3500) × 3.
    g.set_board(Board::new(10, 20));
    drop_now(&mut g, 7);
    let single = g.current().unwrap().piece == Piece::I;
    let res = clear_now(
        &mut g,
        if single { 1 } else { 2 },
        Spin::None,
        8,
        true,
        false,
    );
    assert!(res.pc);
    assert_eq!(
        g.score(),
        3850 + (if single { 100 } else { 300 } + 3500) * 3
    );
}

// NOTES.md §2.6 (CheckObjectiveCleared: `stats.lines >= 40`, overshoot allowed); a hard-drop lock at F is seen at
// F + 1, a gravity lock at F at F (frame loop Pull → … → CheckObjectiveCleared). The lock itself spawns the next piece
// first (client Lock → Next without ARE).
#[test]
fn forty_lines_ends_with_overshoot() {
    let mut g = game("40l", 3);
    for f in 1..=39 {
        assert_eq!(clear_now(&mut g, 1, Spin::None, f, true, true).lines, 1);
        assert_eq!(g.outcome(), None);
    }
    let res = clear_now(&mut g, 2, Spin::None, 40, true, true);
    assert_eq!((res.lines, res.spawn_delay), (2, 0));
    assert_eq!(g.lines(), 41);
    assert_eq!(g.outcome(), None);
    assert!(g.current().is_some());
    assert_eq!(g.next_event(), Some(41));
    g.advance_to(41);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 41 }));
    assert!(g.current().is_none() && !g.is_dead());
    assert_eq!(g.next_event(), None);
    g.advance_to(500);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 41 }));

    // A gravity (soft) lock ends the run on its own frame.
    let mut g = game("40l", 3);
    for f in 1..=39 {
        clear_now(&mut g, 1, Spin::None, f, true, true);
    }
    clear_now(&mut g, 1, Spin::None, 50, false, true);
    assert_eq!(g.outcome(), None);
    g.advance_to(50);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 50 }));
}

/// The last line's lock spawns the next piece before CheckObjectiveCleared runs: a block out of that spawn ends the
/// run as a top out (GameOver("topout") clears `playing`, and CheckObjectiveCleared needs it). With ARE the spawn
/// comes first only when its timer is due no later than the check: a hard drop at F with ARE 1 spawns in F + 1's
/// ExecuteWaitingFrames, before F + 1's CheckObjectiveCleared; with ARE 2 the run is cleared at F + 1.
// src: TETR.IO client Lock (`if (s) return WaitFrames(s, "are"); this.Next()`), Next → ConsiderBlockout →
// LoseStockOrGameOver → GameOver("topout"), CheckObjectiveCleared (`if (t.playing && objective_type)`), frame loop
// (`… ExecuteWaitingFrames … ProcessGarbageARE, CheckObjectiveCleared …`)
#[test]
fn lines_objective_spawn_block_out_tops_out() {
    for are in [0u16, 1, 2] {
        let mut r = preset("40l").unwrap();
        r.objective = Objective::Lines(1);
        r.are = are;
        r.line_clear_are = are;
        let mut g = Game::new(Arc::new(r), 3);
        // after the single, columns 3..=6 hold blocks up to the row below the top: no room for the clutch
        let (s, mut rows) = clear_rows(&g, 1, false);
        rows.resize(40, 0);
        for row in &mut rows[10..40] {
            *row |= 0b111_1000;
        }
        g.set_board(board(&rows));
        let res = g.lock(s, Spin::None, 5, true);
        assert_eq!(res.lines, 1);
        g.advance_to(10);
        let want = if are < 2 {
            Outcome::ToppedOut
        } else {
            Outcome::Cleared { frame: 6 }
        };
        assert_eq!(g.outcome(), Some(want), "are {are}");
    }
}

/// GameOver ignores a clear while a lost life is pending (`(!pause || force) && playing`); CheckObjectiveCleared runs
/// every frame, so the run is cleared on the revive frame (ReviveFromStockLoss in ExecuteWaitingFrames clears `pause`
/// before CheckObjectiveCleared).
// src: TETR.IO client gom.GameOver, CheckObjectiveCleared, ReviveFromStockLoss, frame loop
#[test]
fn objectives_wait_for_the_revive() {
    // Lines: the clearing piece locks out (all cells above the visible field, no clutch): cleared at the revive.
    let mut r = preset("40l").unwrap();
    r.objective = Objective::Lines(1);
    r.stock = 1;
    r.clutch = false;
    r.lockout = true;
    let r = Arc::new(r);
    let seed = (1..)
        .find(|&s| Game::new(Arc::clone(&r), s).current().unwrap().piece == Piece::I)
        .unwrap();
    let mut g = Game::new(Arc::clone(&r), seed);
    let mut rows = vec![FULL & !(1 << 9); 20];
    rows.push(FULL & !0b1111);
    g.set_board(board(&rows));
    // the flat I with its cells in row 20 (the first above the visible field), columns 0..=3
    let cs = cells(r.kickset, Piece::I, 0);
    assert!(cs.iter().all(|c| c.1 == cs[0].1));
    let i = PieceState {
        piece: Piece::I,
        rot: 0,
        x: -cs.iter().map(|c| c.0).min().unwrap(),
        y: 20 - cs[0].1,
    };
    let res = g.lock(i, Spin::None, 10, true);
    assert!(res.topout && res.lines == 1 && !g.is_dead());
    g.advance_to(99);
    assert_eq!(g.outcome(), None);
    g.advance_to(100);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 100 }));

    // Timed: a block out at frame 20 pauses the run past its end (50): cleared at the revive, frame 110.
    let mut r = preset("blitz").unwrap();
    r.objective = Objective::Timed { frames: 50 };
    r.stock = 1;
    r.clutch = false;
    let mut g = Game::new(Arc::new(r), 1);
    let cur = g.current().unwrap();
    let low = cells(g.rules().kickset, cur.piece, cur.rot)
        .iter()
        .map(|c| (cur.y + c.1) as usize)
        .min()
        .unwrap();
    g.set_board(board(&vec![FULL & !(1 << 9); low]));
    assert!(g.lock(cur, Spin::None, 20, true).topout);
    g.advance_to(109);
    assert_eq!(g.outcome(), None);
    assert!(g.is_paused());
    g.advance_to(110);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 110 }));
}

// NOTES.md §2.6: Blitz gravity bit for bit as V8 computes `1/60/Math.pow(max(1e-9, .65 − (L − 1)·.007), L − 1)` (values
// from node 26 for levels 1..=41; from level 42 on the result is clamped to 2^53 − 2).
#[test]
fn blitz_gravity_matches_v8_bit_for_bit() {
    const V8: [u64; 41] = [
        0x3f91111111111111,
        0x3f9a8ad0e3339fea,
        0x3fa518a158052858,
        0x3fb1251ce17fb7da,
        0x3fbc81620d3e3b28,
        0x3fc83f9755fc24e6,
        0x3fd51da4237aa75e,
        0x3fe2d4c7e5d842b7,
        0x3ff134b5492f1938,
        0x40001d1cc8cc7d1a,
        0x400ef32a8c7328f2,
        0x401e7e58e39d352d,
        0x402ed6719ba3b654,
        0x40400341f5ebe5e5,
        0x405116075d8dc271,
        0x4062bde667b82a60,
        0x4075252d9c6fddf7,
        0x40888d62892734e2,
        0x409d5b497e46afbb,
        0x40b215708f9d64c2,
        0x40c6f88363944bf2,
        0x40de1a91ab134a2c,
        0x40f45d87b3c87ecb,
        0x410c77c6a3765ece,
        0x4124925a0b9576ac,
        0x413ec353788404b6,
        0x4157d191445e97e5,
        0x41731cdf1f06c67a,
        0x418fd1126c7dc6ba,
        0x41ab7e8231bda697,
        0x41c8b09a6d4630e3,
        0x41e7101ac8d6b4f3,
        0x42066ea41a61e9a4,
        0x4226be51fd833e0b,
        0x4248102e7b30231b,
        0x426a99774a23bf41,
        0x428ec1dee879f22b,
        0x42b2a02376cc3cba,
        0x42d7a8c9b8da7c33,
        0x42ff90d5ccfced90,
        0x43262659e654e1b3,
    ];
    let l = preset("blitz").unwrap().levels.unwrap();
    for (k, &bits) in V8.iter().enumerate() {
        let level = k as u32 + 1;
        assert_eq!(level_gravity(&l, level).to_bits(), bits, "level {level}");
    }
    for level in 42..=130 {
        assert_eq!(level_gravity(&l, level), 9_007_199_254_740_990.0);
    }
    assert_eq!(level_gravity(&l, u32::MAX), 9_007_199_254_740_990.0);
}

// Zen gravity modes also set the movement options: subzero = infinite movement and a 999999999-frame lock delay,
// every other mode = no infinite movement and 30 frames (whatever the rules said).
// src: TETR.IO client zen manager UpdateZenGravity (`case "subzero": t.g = 0, infinite_movement = !0, locktime =
// 999999999`, every other case `infinite_movement = !1, locktime = 30`)
#[test]
fn zen_gravity_mode_sets_the_movement_options() {
    let mut r = preset("zen").unwrap();
    r.zen = Some(Zen {
        gravity: ZenGravity::Subzero,
        leveling: true,
    });
    let g = Game::new(Arc::new(r.clone()), 1);
    assert_eq!(
        (g.gravity(), g.lock_delay(), g.infinite_movement()),
        (0.0, 999_999_999.0, true)
    );
    r.zen = Some(Zen {
        gravity: ZenGravity::Off,
        leveling: true,
    });
    r.infinite_movement = true;
    let g = Game::new(Arc::new(r), 1);
    assert_eq!(
        (g.gravity(), g.lock_delay(), g.infinite_movement()),
        (0.0, 30.0, false)
    );
}

// NOTES.md §2.6: `frame × (1000/60) >= 120000` ⇒ the run ends at frame 7200.
#[test]
fn blitz_ends_at_frame_7200() {
    let mut g = game("blitz", 1);
    g.advance_to(7199);
    assert_eq!(g.outcome(), None);
    assert!(g.current().is_some());
    assert_eq!(g.next_event(), Some(7200));
    g.advance_to(7200);
    assert_eq!(g.outcome(), Some(Outcome::Cleared { frame: 7200 }));
    assert!(g.current().is_none());
    // A solo Match ranks it 1st.
    let mut m = Match::new(Arc::new(preset("blitz").unwrap()), 1, 1);
    m.advance_to(10_000);
    assert_eq!(m.frame(), 10_000);
    assert_eq!((m.rank(0), m.winner()), (Some(1), Some(0)));
}

// NOTES.md §2.3: hard drop +2 per row, soft drop +1 per row, never × level. `Match::lock` replays `find_path`.
#[test]
fn drop_points_via_match_lock() {
    let mut r = preset("blitz").unwrap();
    r.levels.as_mut().unwrap().starting = 3;
    let r = Arc::new(r);
    let o_seed = (1..)
        .find(|&s| Game::new(Arc::clone(&r), s).current().unwrap().piece == Piece::O)
        .unwrap();

    // Straight hard drop of the O from its spawn rows to the floor: 2 per row (level 3 ignored).
    let mut m = Match::new(Arc::clone(&r), 1, o_seed);
    assert_eq!(m.game(0).level(), 3);
    let cur = m.game(0).current().unwrap();
    let low = |s: PieceState| {
        cells(r.kickset, s.piece, s.rot)
            .iter()
            .map(|c| (s.y + c.1) as u64)
            .min()
            .unwrap()
    };
    let floor = drop_to_floor(m.game(0).board(), &r, cur);
    let p = Placement {
        state: floor,
        spin: Spin::None,
    };
    m.lock(0, p, true).unwrap();
    assert_eq!(m.game(0).score(), 2 * low(cur));

    // Tuck under a roof (row 2, x 0..=3): sonic drop at the spawn columns, then two steps left; the final hard drop
    // falls 0 rows. Score = rows soft-dropped = the spawn's lowest row.
    let mut m = Match::new(Arc::clone(&r), 1, o_seed);
    let cur = m.game(0).current().unwrap();
    let xs: Vec<i8> = cells(r.kickset, cur.piece, cur.rot)
        .iter()
        .map(|c| cur.x + c.0)
        .collect();
    assert_eq!((xs.iter().min(), xs.iter().max()), (Some(&4), Some(&5)));
    m.game_mut(0).set_board(board(&[0, 0, 0b1111]));
    let floor = drop_to_floor(m.game(0).board(), &r, cur);
    let tucked = PieceState {
        x: floor.x - 2,
        ..floor
    };
    let p = Placement {
        state: tucked,
        spin: Spin::None,
    };
    m.lock(0, p, true).unwrap();
    assert_eq!(m.game(0).score(), low(cur));
}

// NOTES.md §2.6: progress = Δscore / (1e4 + 1e4·(log2(level + 1) − 1)); gravity modes with E(0) = 0, E(1) = 1.
#[test]
fn zen_formulas() {
    assert_eq!(zen_progress(10_000.0, 1), 1.0);
    assert_eq!(zen_progress(20_000.0, 3), 1.0);
    assert!((zen_progress(10_000.0, 2) - 1.0 / 3f64.log2()).abs() < 1e-15);
    let close = |a: f64, b: f64| (a - b).abs() < 1e-12;
    assert!(close(zen_gravity(ZenGravity::Relaxed, 0.0), 0.015));
    assert!(close(zen_gravity(ZenGravity::Relaxed, 1.0), 0.05));
    assert!(close(zen_gravity(ZenGravity::Engaging, 0.0), 0.05));
    assert!(close(zen_gravity(ZenGravity::Engaging, 3.0), 0.25));
    assert!(close(zen_gravity(ZenGravity::Spicy, 0.0), 0.25));
    assert!(close(zen_gravity(ZenGravity::Spicy, 1.0), 2.5));
    assert_eq!(zen_gravity(ZenGravity::Static(20.0), 0.7), 20.0);
    assert_eq!(zen_gravity(ZenGravity::Subzero, 0.7), 0.0);
    assert_eq!(zen_gravity(ZenGravity::Off, 0.7), 0.0);
    // The easing (.78, .21, .86, .43) lies below the diagonal and rises monotonically.
    let mut last = 0.015;
    for i in 1..=20 {
        let p = i as f64 / 20.0;
        let g = zen_gravity(ZenGravity::Relaxed, p);
        assert!(g >= last, "p {p}");
        assert!(g <= 0.015 + 0.035 * p + 1e-9, "p {p}");
        last = g;
    }
}

// NOTES.md §2.6: every score gain (drops included) adds progress; after a lock with combo ≤ 2 (client) and progress ≥ 1
// the zen level rises: progress 0, stats reset, gravity retuned, garbage rows removed, B2B kept, score kept.
#[test]
fn zen_level_up() {
    let r = Arc::new(preset("zen").unwrap());
    let mut g = Game::new(Arc::clone(&r), 8);
    assert_eq!((g.zen_level(), g.zen_progress(), g.level()), (1, 0.0, 1));
    assert_eq!(g.gravity(), 0.015);
    // A spin single: 800 (× level 1, Zen keeps level 1), progress 0.08, B2B starts.
    clear_now(&mut g, 1, Spin::Full, 1, true, true);
    assert_eq!(g.score(), 800);
    assert!((g.zen_progress() - 0.08).abs() < 1e-15);
    assert_eq!(g.combo_state().b2b, 0);
    assert_eq!(
        g.gravity(),
        zen_gravity(ZenGravity::Relaxed, g.zen_progress())
    );
    assert!(g.gravity() > 0.015);
    // 4700 hard-dropped rows: +9400 points, progress 0.08 + 0.94 ≥ 1 — but the level only rises at a lock.
    g.credit_drops(0, 4700);
    assert_eq!(g.score(), 10_200);
    assert!(g.zen_progress() >= 1.0);
    assert_eq!(g.zen_level(), 1);
    // Three garbage rows (set_board renders every cell as garbage); the piece lands on them and the level-up
    // removes the three rows below it.
    g.set_board(board(&[FULL & !1, FULL & !2, FULL & !4]));
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    let landed: Vec<(i8, i8)> = cells(r.kickset, s.piece, s.rot)
        .iter()
        .map(|c| (s.x + c.0, s.y + c.1))
        .collect();
    assert_eq!(landed.iter().map(|c| c.1).min(), Some(3));
    g.lock(s, Spin::None, 2, true);
    assert_eq!((g.zen_level(), g.zen_progress()), (2, 0.0));
    assert_eq!((g.pieces(), g.lines()), (0, 0));
    assert_eq!(g.score(), 10_200);
    assert_eq!(g.combo_state().b2b, 0, "B2B kept");
    assert_eq!(g.gravity(), 0.015);
    for &(x, y) in &landed {
        assert!(
            g.board().occupied(x as i32, y as i32 - 3),
            "({x}, {y}) moved down 3"
        );
    }
    assert_eq!(
        (0..40).map(|y| g.board().row(y).count_ones()).sum::<u32>(),
        4
    );
    // Level 2: 10000 points are worth 1/log2(3) of a level.
    g.credit_drops(5000, 0);
    assert!((g.zen_progress() - 0.5 / 3f64.log2()).abs() < 1e-9);
}

// NOTES.md §2.6: infinite stock — a top out pauses 90 frames, then the board is emptied and play goes on; score and
// zen level / progress are kept, the stats reset.
#[test]
fn zen_revive() {
    let r = Arc::new(preset("zen").unwrap());
    let mut g = Game::new(Arc::clone(&r), 4);
    g.credit_drops(7, 0);
    let mut frame = 1;
    for _ in 0..3 {
        let cur = g.current().unwrap();
        let low = cells(r.kickset, cur.piece, cur.rot)
            .iter()
            .map(|c| (cur.y + c.1) as usize)
            .min()
            .unwrap();
        g.set_board(board(&vec![FULL & !(1 << 9); low]));
        let res = g.lock(cur, Spin::None, frame, true);
        assert!(res.topout && !g.is_dead());
        assert_eq!(res.spawn_delay, REVIVE_DELAY);
        assert_eq!(g.outcome(), None);
        g.advance_to(frame + REVIVE_DELAY);
        assert!(g.current().is_some());
        assert!(g.board().is_empty());
        assert_eq!((g.score(), g.zen_level()), (7, 1));
        assert!((g.zen_progress() - 7e-4).abs() < 1e-15);
        assert_eq!((g.pieces(), g.lines()), (0, 0));
        assert_eq!(g.combo_state(), ComboState::default());
        frame += REVIVE_DELAY + 1;
    }
}

// TETR.IO client Export: APM = attack / (frames / 3600 || 1), PPS = pieces / (frames / 60 || 1),
// VS = (attack + garbage cleared) / max(1, pieces) × pieces / max(1, frames / 60) × 100.
#[test]
fn stats_helpers() {
    assert_eq!(apm(10, 3600), 10.0);
    assert_eq!(apm(30, 1800), 60.0);
    assert_eq!(apm(5, 0), 5.0);
    assert_eq!(pps(120, 3600), 2.0);
    assert_eq!(pps(3, 0), 3.0);
    // (30 + 10) / 100 = 0.4; 100 / 50 s = 2; × 100
    assert!((vs(30, 10, 100, 3000) - 80.0).abs() < 1e-12);
    // 0 pieces: (1 + 0) / 1 × 0 / 1 × 100
    assert_eq!(vs(1, 0, 0, 0), 0.0);
    // 30 frames = 0.5 s ⇒ max(1, 0.5) = 1: (2 + 0) / 4 × 4 / 1 × 100
    assert_eq!(vs(2, 0, 4, 30), 200.0);
}

// 40L keeps level 1 (no `levels`): consecutive singles score 100, 150, 200 (NOTES.md §2.3).
#[test]
fn forty_lines_score_is_level_one() {
    let r: RuleConfig = preset("40l").unwrap();
    assert!(r.levels.is_none());
    let mut g = Game::new(Arc::new(r), 2);
    for f in 1..=3 {
        clear_now(&mut g, 1, Spin::None, f, true, true);
    }
    // 100, 100 + 50, 100 + 100
    assert_eq!(g.score(), 450);
    assert_eq!(g.level(), 1);
    assert_eq!(g.level_progress(), (0, 0));
}
