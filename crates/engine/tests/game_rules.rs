//! Game rules: clutch / block out / lockout, hold, blocking modes, cancelling (opener phase, target bonus),
//! special bonus, ramps, cell kinds and bag inference.

use std::sync::Arc;

use tb_engine::game::{Game, LockResult, GARBAGE_KIND};
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::{
    BagType, Board, GarbageBlocking, Piece, PieceState, RuleConfig, Spin, TargetBonus,
};

const FULL: u32 = 0x3ff;

/// First seed whose game starts with `current` and whose next piece satisfies `next`.
fn game_where(r: &RuleConfig, current: Piece, next: impl Fn(Piece) -> bool) -> Game {
    let rules = Arc::new(r.clone());
    (1..)
        .map(|seed| Game::new(Arc::clone(&rules), seed))
        .find(|g| g.current().unwrap().piece == current && next(g.queue()[0]))
        .unwrap()
}

fn game(r: &RuleConfig, seed: u32) -> Game {
    Game::new(Arc::new(r.clone()), seed)
}

/// Bottom-up row bitmasks -> board; the lowest `garbage` rows are garbage rows.
fn board(rows: &[u32], garbage: usize) -> Board {
    let strings: Vec<String> = rows
        .iter()
        .enumerate()
        .rev()
        .map(|(y, &row)| {
            let fill = if y < garbage { 'G' } else { '#' };
            (0..10)
                .map(|x| if row >> x & 1 != 0 { fill } else { '.' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = strings.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs)
}

/// A state of the current piece at the bottom-left corner whose rows 0..lines are completed by the piece
/// (returned as bitmasks with the piece's cells left open).
fn clear_setup(g: &Game, lines: usize) -> (PieceState, Vec<u32>) {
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
    let mut rows = vec![FULL; lines];
    for &(dx, dy) in cs {
        let y = (s.y + dy) as usize;
        if y < lines {
            rows[y] &= !(1 << (s.x + dx));
        }
    }
    (s, rows)
}

/// Clears `lines` rows with the current piece (one extra block at the right keeps the board non-empty).
fn clear_now(g: &mut Game, lines: usize, garbage: bool, spin: Spin, frame: u32) -> LockResult {
    let (s, mut rows) = clear_setup(g, lines);
    rows.push(1 << 9);
    g.set_board(board(&rows, if garbage { lines } else { 0 }));
    g.lock(s, spin, frame, true)
}

/// Hard-drops the current piece straight down from its spawn state.
fn drop_now(g: &mut Game, frame: u32) -> LockResult {
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, frame, true)
}

#[test]
fn clutch_raises_after_a_clear() {
    let r = preset("custom").unwrap();
    assert!(r.clutch);
    // Pillar at x = 4..=5 up to row 22: after the single clear it reaches row 21, where every piece spawns.
    let scenario = |r: &RuleConfig, clear: bool, top: usize| {
        let mut g = game_where(r, Piece::T, |n| n != Piece::I);
        let (s, mut rows) = clear_setup(&g, 1);
        if !clear {
            rows[0] &= !(1 << 9);
        }
        rows.resize(top + 1, 0);
        for row in &mut rows[1..] {
            *row |= 0b11 << 4;
        }
        g.set_board(board(&rows, 0));
        let next = g.queue()[0];
        let res = g.lock(s, Spin::None, 1, true);
        (g, res, next)
    };
    let (g, res, next) = scenario(&r, true, 22);
    assert_eq!(res.lines, 1);
    assert!(res.clutched && !res.topout && !g.is_dead());
    let cur = g.current().unwrap();
    assert_eq!(
        cur,
        PieceState {
            y: spawn_state(&r, next).y + 1,
            ..spawn_state(&r, next)
        }
    );

    // No line cleared: block out.
    let (g, res, _) = scenario(&r, false, 22);
    assert!(res.topout && !res.clutched && g.is_dead() && g.current().is_none());
    // Clutch disabled: block out even after a clear.
    let no_clutch = RuleConfig {
        clutch: false,
        ..r.clone()
    };
    let (g, res, _) = scenario(&no_clutch, true, 22);
    assert!(res.topout && g.is_dead());
    // No room below the top of the buffer: dead.
    let (g, res, _) = scenario(&r, true, 39);
    assert!(res.topout && !res.clutched && g.is_dead());
    // The clutch never reaches the topmost buffer row: the client's raised y keeps its .96 fraction, and a cell at
    // top-down y −0.04 is out of bounds (IsOccupied tests `s < 0` before `ceil`). Pillar up to row 37 after the
    // clear: every non-I spawn rotation needs row 39, so this is a block out; one row lower it clutches.
    // src: TETR.IO client ConsiderBlockout (`for (; e.y > 0;) { e.y--; IsLegalAtPos }`), Next (`y = B − 2.04 +
    // oy`), IsOccupied
    let (g, res, _) = scenario(&r, true, 38);
    assert!(res.topout && !res.clutched && g.is_dead());
    let (g, res, _) = scenario(&r, true, 37);
    assert!(res.clutched && !res.topout && !g.is_dead());
    let top = |s: PieceState| {
        s.y + cells(r.kickset, s.piece, s.rot)
            .iter()
            .map(|c| c.1)
            .max()
            .unwrap()
    };
    assert_eq!(top(g.current().unwrap()), 38);
}

#[test]
fn lockout() {
    // An O landing on a pillar at x = 8..=9 (rows 0..=19) locks entirely above the visible field.
    let scenario = |lockout: bool, clutch: bool, clear: bool| {
        let r = RuleConfig {
            lockout,
            clutch,
            ..RuleConfig::default()
        };
        let mut g = game_where(&r, Piece::O, |_| true);
        let mut rows = vec![0b11 << 8; 20];
        if clear {
            rows.push(0xff); // row 20, x = 0..=7: completed by the O
        }
        g.set_board(board(&rows, 0));
        let cs = cells(r.kickset, Piece::O, 0);
        let s = PieceState {
            piece: Piece::O,
            rot: 0,
            x: 8 - cs.iter().map(|c| c.0).min().unwrap(),
            y: 20 - cs.iter().map(|c| c.1).min().unwrap(),
        };
        let res = g.lock(s, Spin::None, 1, true);
        assert_eq!(res.lines, clear as u8);
        res.topout
    };
    assert!(scenario(true, true, false));
    assert!(!scenario(false, true, false));
    // Clearing lines saves the piece only with clutch on.
    assert!(!scenario(true, true, true));
    assert!(scenario(true, false, true));
}

#[test]
fn hold_rules() {
    let r = RuleConfig::default();
    let mut g = game(&r, 11);
    let first = g.current().unwrap().piece;
    let q: Vec<Piece> = g.queue()[..3].to_vec();
    assert!(g.can_hold() && g.hold_piece().is_none());
    let h0 = g.hash();
    assert!(g.hold());
    assert_eq!(g.hold_piece(), Some(first));
    assert_eq!(g.current().unwrap(), spawn_state(&r, q[0]));
    assert_eq!(g.queue()[..2], q[1..3]);
    assert!(!g.can_hold() && !g.hold());
    assert_ne!(g.hash(), h0);
    drop_now(&mut g, 1);
    assert!(g.can_hold());
    // Swap: the held piece comes back fresh at its spawn state, the queue is untouched.
    let cur = g.current().unwrap().piece;
    let before: Vec<Piece> = g.queue().to_vec();
    assert!(g.hold());
    assert_eq!(g.current().unwrap(), spawn_state(&r, first));
    assert_eq!(g.hold_piece(), Some(cur));
    assert_eq!(g.queue(), &before[..]);

    // Infinite hold: swap back and forth.
    let inf = RuleConfig {
        infinite_hold: true,
        ..r.clone()
    };
    let mut g = game(&inf, 11);
    assert!(g.hold() && g.hold());
    assert!(g.can_hold());
    assert_eq!(g.hold_piece(), Some(q[0]));
    assert_eq!(g.current().unwrap().piece, first);

    // Hold disabled.
    let off = RuleConfig {
        hold: false,
        ..r.clone()
    };
    let mut g = game(&off, 11);
    assert!(!g.can_hold() && !g.hold());

    // A hold that spawns into the stack blocks out (no clutch: the last lock cleared nothing).
    let mut g = game(&r, 11);
    let mut rows = vec![0u32; 23];
    for row in &mut rows[1..] {
        *row = 0b11 << 4;
    }
    g.set_board(board(&rows, 0));
    assert!(g.hold());
    assert!(g.is_dead() && g.current().is_none() && !g.can_hold());
}

#[test]
fn combo_blocking() {
    let r = preset("custom").unwrap();
    assert_eq!(r.garbage.blocking, GarbageBlocking::ComboBlocking);
    let mut g = game(&r, 3);
    g.receive_garbage(4, 1, 0);
    // A single (0 attack) blocks entry; nothing cancelled.
    let res = clear_now(&mut g, 1, false, Spin::None, 100);
    assert_eq!(
        (res.cancelled, res.tanked.len(), g.pending_garbage()),
        (0, 0, 4)
    );
    // A double cancels 1, plus 1 more in the opener phase (2 pieces placed <= 14, pending 4 >= sent 0), and
    // blocks (TETR.IO client FightLines, NOTES.md §2.3).
    let res = clear_now(&mut g, 2, false, Spin::None, 101);
    assert_eq!(
        (res.cancelled, res.sent.as_slice(), res.tanked.len()),
        (2, &[][..], 0)
    );
    // A piece that clears nothing lets it in.
    g.set_board(Board::new(10, 20));
    let res = drop_now(&mut g, 102);
    assert_eq!(res.tanked.len(), 2);
    assert_eq!(g.board().garbage_rows(), 2);
    assert_eq!(g.pending_garbage(), 0);
}

#[test]
fn limited_and_no_blocking() {
    let mut r = preset("custom").unwrap();
    r.garbage.blocking = GarbageBlocking::LimitedBlocking;
    let mut g = game(&r, 3);
    g.receive_garbage(4, 1, 0);
    // A clear without attack does not block.
    let res = clear_now(&mut g, 1, false, Spin::None, 100);
    assert_eq!(res.tanked.len(), 4);
    // A clear with attack cancels (1 + 1 opener-phase line) but never blocks: the rest enters
    // (TETR.IO client end of AnnounceLines: "limited blocking" returns false; NOTES.md §2.3).
    g.receive_garbage(4, 1, 0);
    let res = clear_now(&mut g, 2, false, Spin::None, 101);
    assert_eq!(
        (res.cancelled, res.tanked.len(), g.pending_garbage()),
        (2, 2, 0)
    );

    r.garbage.blocking = GarbageBlocking::None;
    let mut g = game(&r, 3);
    g.receive_garbage(4, 1, 0);
    let res = clear_now(&mut g, 2, false, Spin::None, 100);
    assert_eq!(res.sent.as_slice(), [1]);
    assert_eq!(
        (res.cancelled, res.tanked.len(), g.pending_garbage()),
        (0, 4, 0)
    );
}

#[test]
fn cap_per_lock_and_travel_delay() {
    let r = preset("custom").unwrap();
    assert_eq!((r.garbage.cap.base, r.garbage.speed), (8.0, 20));
    let mut g = game(&r, 5);
    g.receive_garbage(12, 1, 100);
    assert_eq!(drop_now(&mut g, 119).tanked.len(), 0); // 100 + 20 > 119
    assert_eq!(drop_now(&mut g, 120).tanked.len(), 8);
    assert_eq!(drop_now(&mut g, 121).tanked.len(), 4);
    // Soft locks see frame - 1.
    let mut g = game(&r, 5);
    g.receive_garbage(2, 1, 100);
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    assert!(g.lock(s, Spin::None, 120, false).tanked.is_empty());
    assert_eq!(g.frame(), 119);
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    assert_eq!(g.lock(s, Spin::None, 121, false).tanked.len(), 2);
}

#[test]
fn opener_phase_in_game() {
    let r = preset("tetra-league-s2").unwrap();
    let mut g = game(&r, 9);
    g.receive_garbage(6, 1, 0);
    let res = clear_now(&mut g, 2, false, Spin::None, 50);
    assert_eq!(res.raw_attack.amounts().as_slice(), [1]);
    assert_eq!((res.cancelled, res.sent.as_slice()), (2, &[][..]));
    assert_eq!(g.pending_garbage(), 4);
    assert_eq!((g.attack_total(), g.sent_total()), (1, 0));
}

#[test]
fn special_bonus_in_game() {
    let r = preset("tetra-league-s2").unwrap();
    let mut g = game(&r, 9);
    let res = clear_now(&mut g, 2, true, Spin::Full, 50);
    assert_eq!(res.garbage_cleared, 2);
    assert_eq!(res.sent.as_slice(), [5]); // spin double 4 + 1
    let mut g = game(&r, 9);
    let res = clear_now(&mut g, 2, false, Spin::Full, 50);
    assert_eq!(res.sent.as_slice(), [4]);
}

#[test]
fn all_clear_in_game() {
    let r = preset("tetra-league-s2").unwrap();
    let mut g = game_where(&r, Piece::O, |_| true);
    let (s, rows) = clear_setup(&g, 2);
    g.set_board(board(&rows, 0));
    let res = g.lock(s, Spin::None, 50, true);
    assert!(res.pc && g.board().is_empty());
    assert_eq!(res.sent.as_slice(), [1, 5]);
    assert_eq!(res.b2b, 0);
}

#[test]
fn target_bonus_in_game() {
    let mut r = preset("custom").unwrap();
    r.garbage.opener_phase = 0;
    let mut sent_with = |bonus: TargetBonus| {
        r.garbage.target_bonus = bonus;
        let mut g = game(&r, 9);
        g.set_targeted_by(3); // bonus 3
        g.receive_garbage(3, 1, 0);
        let res = clear_now(&mut g, 2, false, Spin::None, 50);
        (res.sent.as_slice().to_vec(), g.pending_garbage())
    };
    // Defensive: the double's 1 line cancels first, then the stored bonus 3 is a cancel-only budget: all 3
    // pending lines go, nothing is sent (TETR.IO client FightLines: `n` before `i`, NOTES.md §2.3).
    assert_eq!(sent_with(TargetBonus::Defensive), (vec![], 0));
    // Offensive: 1 + 3 = 4 cancels 3, sends 1.
    assert_eq!(sent_with(TargetBonus::Offensive), (vec![1], 0));
    assert_eq!(sent_with(TargetBonus::None), (vec![], 2));
    // The stored bonus survives a lock without lines and is recomputed by the next clear.
    r.garbage.target_bonus = TargetBonus::Defensive;
    let mut g = game(&r, 9);
    g.set_targeted_by(3);
    clear_now(&mut g, 1, false, Spin::None, 50);
    assert_eq!(g.garbage_bonus(), 3.0);
    g.set_board(Board::new(10, 20));
    drop_now(&mut g, 51);
    assert_eq!(g.garbage_bonus(), 3.0);
    g.set_targeted_by(1);
    clear_now(&mut g, 1, false, Spin::None, 52);
    assert_eq!(g.garbage_bonus(), 0.0);
}

#[test]
fn ramps() {
    let r = preset("tetra-league-s2").unwrap();
    let mut g = game(&r, 1);
    g.advance_to(10800);
    assert_eq!(g.multiplier(), 1.0);
    let mut want = 1.0f64;
    for _ in 0..3750 {
        want += 0.008 / 60.0;
    }
    g.advance_to(10800 + 3750);
    assert_eq!(g.multiplier(), want);
    assert!((want - 1.5).abs() < 1e-9);
    assert!((r.garbage.multiplier.at(10800 + 3750) - want).abs() < 1e-9);
    // A TSD now sends floor(4 * m).
    let res = clear_now(&mut g, 2, false, Spin::Full, 14550);
    assert_eq!(res.sent.as_slice(), [(4.0 * want).floor() as u16]);
    // Gravity ramp: 0.02 + 0.0035/s after 7200 frames.
    assert!((g.gravity() - (0.02 + (14550.0 - 7200.0) * 0.0035 / 60.0)).abs() < 1e-9);

    // Cap ramp (4wide: 4 + 0.02/s, max 8).
    let r = preset("4wide").unwrap();
    let mut g = game(&r, 1);
    assert_eq!(g.garbage_cap(), 4);
    g.advance_to(6030); // 4 + 6030 * 0.02 / 60 = 6.01
    assert_eq!(g.garbage_cap(), 6);
    g.advance_to(60000);
    assert_eq!(g.garbage_cap(), 8);
}

#[test]
fn cell_kinds() {
    let r = RuleConfig::default();
    let mut g = game(&r, 21);
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    let piece = s.piece;
    g.receive_garbage(2, 1, 0);
    g.lock(s, Spin::None, 100, true);
    let b = g.board();
    assert_eq!(b.garbage_rows(), 2);
    let mut piece_cells = 0;
    for y in 0..b.total_rows() {
        for x in 0..10 {
            let k = g.cell_kind(x, y);
            assert_eq!(k != 0, b.occupied(x as i32, y as i32), "({x}, {y})");
            if y < 2 {
                assert!(k == 0 || k == GARBAGE_KIND);
            } else if k != 0 {
                assert_eq!(k, piece as u8 + 1);
                piece_cells += 1;
            }
        }
    }
    assert_eq!(piece_cells, 4);
}

#[test]
fn bag_remaining() {
    // every next count the client allows (OptionsList `nextcount` 1..=6): the hidden part starts after them
    for (bag, size, next_count) in [7, 14]
        .into_iter()
        .flat_map(|size| (1..=6u8).map(move |n| (size, n)))
        .map(|(size, n)| {
            let bag = if size == 7 {
                BagType::Bag7
            } else {
                BagType::Bag14
            };
            (bag, size as usize, n)
        })
    {
        let r = RuleConfig {
            bag,
            next_count,
            ..RuleConfig::default()
        };
        let k = r.next_count as usize;
        let mut g = game(&r, 77);
        assert_eq!(g.preview(), &g.queue()[..k]);
        let mut history: Vec<Piece> = vec![g.current().unwrap().piece];
        for _ in 0..40 {
            // history = every piece dealt so far, in order; then the visible previews.
            let mut seen = history.clone();
            seen.extend_from_slice(&g.queue()[..k]);
            let in_bag = seen.len() % size;
            let rem = g.bag_remaining().unwrap();
            let total: usize = rem.iter().map(|&c| c as usize).sum();
            assert_eq!(total, size - in_bag);
            let mut counts = [0usize; 7];
            for &p in &seen[seen.len() - in_bag..] {
                counts[p as usize] += 1;
            }
            for p in 0..7 {
                assert_eq!(counts[p] + rem[p] as usize, size / 7);
            }
            if g.hold_piece().is_none() && history.len() % 5 == 3 {
                g.hold();
                history.push(*seen.get(history.len()).unwrap());
            } else {
                g.set_board(Board::new(10, 20));
                drop_now(&mut g, 1);
                history.push(g.current().unwrap().piece);
            }
        }
    }
    let r = RuleConfig {
        bag: BagType::Classic,
        ..RuleConfig::default()
    };
    assert!(game(&r, 1).bag_remaining().is_none());
}

#[test]
fn in_flight_garbage() {
    let r = preset("custom").unwrap();
    let mut g = game(&r, 4);
    let id = g.receive_unconfirmed(3, 1).unwrap();
    assert_eq!(g.pending_garbage(), 3);
    // Never enters before it is confirmed ...
    assert!(drop_now(&mut g, 1000).tanked.is_empty());
    // ... but can be cancelled: a double removes 1 + 1 (opener phase).
    let res = clear_now(&mut g, 2, false, Spin::None, 1001);
    assert_eq!((res.cancelled, g.pending_garbage()), (2, 1));
    assert!(g.confirm_garbage(id, 1010));
    g.set_board(Board::new(10, 20));
    assert!(drop_now(&mut g, 1029).tanked.is_empty()); // 1010 + 20 > 1029
    assert_eq!(drop_now(&mut g, 1030).tanked.len(), 1);
    assert!(!g.confirm_garbage(id, 1040)); // gone
                                           // Confirmed items enter before in-flight ones received earlier.
    let late = g.receive_unconfirmed(2, 1).unwrap();
    g.receive_garbage(1, 1, 1040);
    assert_eq!(drop_now(&mut g, 1100).tanked.len(), 1);
    assert!(g.confirm_garbage(late, 1100));
    // Disabled garbage ignores both kinds.
    let mut off = r.clone();
    off.garbage.enabled = false;
    let mut g = game(&off, 4);
    assert!(g.receive_unconfirmed(3, 1).is_none());
    g.receive_garbage(3, 1, 0);
    assert_eq!(g.pending_garbage(), 0);
}

#[test]
fn twenty_g_spawns_on_the_floor() {
    let r = RuleConfig {
        gravity: tb_engine::Ramp::constant(21.0),
        ..RuleConfig::default()
    };
    let mut g = game(&r, 8);
    // The tracker starts at 21 > height 20: even the first piece lands at once.
    let cur = g.current().unwrap();
    assert_eq!(
        cur,
        drop_to_floor(g.board(), g.rules(), spawn_state(&r, cur.piece))
    );
    drop_now(&mut g, 1);
    let cur = g.current().unwrap();
    assert_eq!(
        cur,
        drop_to_floor(g.board(), g.rules(), spawn_state(&r, cur.piece))
    );
    assert!(g.hold());
    let cur = g.current().unwrap();
    assert_eq!(
        cur,
        drop_to_floor(g.board(), g.rules(), spawn_state(&r, cur.piece))
    );
    // Exactly the board height is 20G (TETR.IO client Is20G: `gravity >= boardheight`; triangle.js uses `>`).
    let r20 = RuleConfig {
        gravity: tb_engine::Ramp::constant(20.0),
        ..RuleConfig::default()
    };
    let g = game(&r20, 8);
    let cur = g.current().unwrap();
    assert_eq!(
        cur,
        drop_to_floor(g.board(), g.rules(), spawn_state(&r20, cur.piece))
    );
    // Just below it, or with gravity_may_20g off, the piece spawns in place.
    for r in [
        RuleConfig {
            gravity: tb_engine::Ramp::constant(19.99),
            ..RuleConfig::default()
        },
        RuleConfig {
            gravity_may_20g: false,
            ..r.clone()
        },
    ] {
        let g = game(&r, 8);
        let cur = g.current().unwrap();
        assert_eq!(cur, spawn_state(&r, cur.piece));
    }
}

/// With a starting map the client's LoadMap first fills the bag to at least seven pieces, then game init populates it
/// once more, so `no_szo` rotates over both: a leading S/Z/O moves to the end of the second bag (classic: of the
/// fourteenth piece). Without `no_szo` the map changes nothing in the order; the zenith bag starts with two bags.
// src: TETR.IO client LoadMap (`for (t.bag.unshift.apply(t.bag, o ?? []); t.bag.length < 7;) e.bam.PopulateBag()`),
// game init (`this.options.map && this.self.bm.LoadMap(this.options.map)`, …, `this.self.bam.PopulateBag(); const n =
// this.S.bag; if (this.options.no_szo && n.length) { … for (let t = 0; t < n.length && e.has(n[0]); t++)
// n.push(n.shift()) }`), PullFromBag (zenith: refills while fewer than 6 are queued)
#[test]
fn a_map_and_no_szo_rotate_over_the_bags_load_map_leaves() {
    use tb_engine::bag::Bag;
    let szo = |p: Piece| matches!(p, Piece::S | Piece::Z | Piece::O);
    // (bag type, pieces in the bag when no_szo rotates it: LoadMap's chunks up to >= 7, plus one)
    for (kind, first) in [
        (BagType::Bag7, 14),
        (BagType::Bag14, 28),
        (BagType::Pairs, 18),
        (BagType::Bag7Plus1, 16),
        (BagType::Classic, 14),
    ] {
        let mut rotated = 0;
        for seed in 1..100 {
            let mut plain = Vec::new();
            let mut bag = Bag::new(kind, seed);
            while plain.len() < first + 14 {
                bag.next_into(&mut plain);
            }
            for no_szo in [false, true] {
                let r = RuleConfig {
                    bag: kind,
                    no_szo,
                    map: "#########_".to_string(),
                    ..RuleConfig::default()
                };
                let g = game(&r, seed);
                let got: Vec<Piece> = std::iter::once(g.current().unwrap().piece)
                    .chain(g.queue().iter().copied())
                    .collect();
                let mut want = plain.clone();
                let k = if no_szo {
                    plain[..first].iter().take_while(|&&p| szo(p)).count()
                } else {
                    0
                };
                want[..first].rotate_left(k % first);
                let n = got.len().min(first + 14);
                assert_eq!(got[..n], want[..n], "{kind:?} seed {seed} no_szo {no_szo}");
                rotated += (k > 0) as u32;
            }
        }
        assert!(rotated > 0, "{kind:?}: no seed starts with S/Z/O");
    }
    let mut r = preset("quick-play").unwrap();
    let plain = game(&r, 3).queue().len();
    r.map = "#########_".to_string();
    assert_eq!((plain, game(&r, 3).queue().len()), (6, 13));
}

/// The lock-delay ramp (an engine extension: the client's `locktime` is constant): `base + increase / 60` per frame
/// after `margin`, clamped at 1. 30 − 0.5 · (3600 − 600) / 60 = 5 at frame 3600; 30 − 0.5 · 6600 / 60 = −25 → 1 at
/// frame 7200.
#[test]
fn lock_delay_ramp() {
    let r = RuleConfig {
        lock_delay: tb_engine::Ramp::new(30.0, -0.5, 600),
        ..RuleConfig::default()
    };
    assert!(r.validate().is_ok());
    let mut g = game(&r, 1);
    assert_eq!(g.lock_delay(), 30.0);
    g.advance_to(600);
    assert_eq!(g.lock_delay(), 30.0);
    g.advance_to(3600);
    assert!((g.lock_delay() - 5.0).abs() < 1e-9, "{}", g.lock_delay());
    g.advance_to(7200);
    assert_eq!(g.lock_delay(), 1.0);
}

/// Two games that differ only in whether hold was used this piece (infinite hold leaves it unused) must hash
/// differently: the hold-used key is part of `Game::hash`.
#[test]
fn hash_includes_hold_used() {
    let plain = RuleConfig::default();
    let infinite = RuleConfig {
        infinite_hold: true,
        ..RuleConfig::default()
    };
    let (mut a, mut b) = (game(&plain, 5), game(&infinite, 5));
    assert_eq!(a.hash(), b.hash());
    assert!(a.hold() && b.hold());
    assert_eq!(
        (a.current(), a.hold_piece(), a.queue()),
        (b.current(), b.hold_piece(), b.queue())
    );
    assert_eq!(a.board().hash(), b.board().hash());
    assert!(!a.can_hold() && b.can_hold());
    assert_ne!(a.hash(), b.hash());
    assert_eq!(
        a.hash() ^ b.hash(),
        tb_engine::zobrist::hold_used_key(true) ^ tb_engine::zobrist::hold_used_key(false)
    );
}

/// An overlapping lock would toggle the Zobrist keys of occupied cells off; it is refused in every build.
#[test]
#[should_panic(expected = "lock() at an illegal state")]
fn overlapping_lock_panics() {
    let mut g = game(&RuleConfig::default(), 3);
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, 1, true);
    let mut t = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    // the next piece pushed into the first one's cells
    t.y = s.y;
    t.x = s.x;
    t.rot = s.rot;
    g.lock(t, Spin::None, 2, true);
}

/// `levels.starting` may be any u32 (the client has no limit): the level saturates instead of overflowing, and the
/// level gravity of a huge exponent is computed at once (1/60 / g_base^(level − 1) underflows to 0).
// src: TETR.IO client LevelLines (`level++` while lines >= needed; `g = min(MAX_SAFE_INTEGER − 1, 1/60/pow(…))`)
#[test]
fn huge_starting_level() {
    let r = RuleConfig {
        levels: Some(tb_engine::Levels {
            starting: u32::MAX,
            fixed: Some(1),
            g_base: 1e300,
            ..tb_engine::Levels::default()
        }),
        ..RuleConfig::default()
    };
    assert!(r.validate().is_ok());
    let t = std::time::Instant::now();
    let mut g = game(&r, 1);
    assert!(t.elapsed().as_secs_f64() < 0.5, "{:?}", t.elapsed());
    assert_eq!((g.level(), g.gravity()), (u32::MAX, 0.0));
    let res = clear_now(&mut g, 1, false, Spin::None, 1);
    assert_eq!(res.lines, 1);
    assert_eq!(g.level(), u32::MAX);
}
