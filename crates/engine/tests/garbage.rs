//! Garbage queue: receive (receive multiplier, shielded absolute cap), cancelling (FightLines: opener phase,
//! cancel multiplier), tank order, messiness and its exact RNG call order, hole size, rounding. Expected values
//! are derived by hand from the TETR.IO client's attack manager (AddPendingGarbage, FightLines, TakeAllDamage,
//! column reroll, AutoRound; NOTES.md §2.4). Segments only become ready through the game's frame events, so the
//! tank tests drive a `Game`.

use std::sync::Arc;

use tb_engine::game::Game;
use tb_engine::garbage::{GarbageQueue, SegmentStatus, TankedLine};
use tb_engine::movement::drop_to_floor;
use tb_engine::presets::preset;
use tb_engine::{Board, Ramp, Rounding, RuleConfig, Spin, TetrioRng};

/// Custom rules with a cap high enough to tank everything at once.
fn rules() -> RuleConfig {
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(20000.0);
    r.garbage.cap_max = 20000.0;
    r
}

fn amounts(q: &GarbageQueue) -> Vec<u16> {
    q.segments().iter().map(|s| s.amount).collect()
}

fn empty() -> Board {
    Board::new(10, 20)
}

/// Clears the board and hard-drops the current piece at `frame` (no lines: nothing blocks the tank).
fn tank_now(g: &mut Game, frame: u32) -> Vec<TankedLine> {
    g.set_board(empty());
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    g.lock(s, Spin::None, frame, true).tanked
}

fn columns(lines: &[TankedLine]) -> Vec<u8> {
    lines.iter().map(|l| l.column).collect()
}

#[test]
fn receive_and_absolute_cap() {
    let mut r = rules();
    let mut q = GarbageQueue::new(&r, 1);
    assert_eq!(q.receive(0, 0, Some(0)), None);
    assert!(q.segments().is_empty());
    assert_eq!(q.receive(5, 0, Some(0)), Some(1));
    assert_eq!(q.receive(7, 0, None), Some(2));
    assert_eq!((q.pending(), amounts(&q)), (12, vec![5, 7]));
    assert_eq!(q.segments()[0].hit_frame, Some(20));
    assert_eq!(q.segments()[1].hit_frame, None);

    // AddPendingGarbage: clamp to `cap − total`; at or beyond the cap the segment is shielded (NOTES.md §2.4).
    r.garbage.absolute_cap = 8;
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(5, 0, Some(0));
    q.receive(5, 0, Some(0));
    assert_eq!(amounts(&q), [5, 3]);
    q.receive(4, 0, Some(0));
    assert_eq!(amounts(&q), [5, 3, 4]);
    assert_eq!(
        q.segments().iter().map(|s| s.shielded).collect::<Vec<_>>(),
        [false, false, true]
    );
    assert_eq!(q.pending(), 8);
    // The total counts shielded segments: a cancel of 5 leaves 3 + 4 = 7 < 8, so 1 more fits.
    q.fight(5, 100, 0.0, 1.0, 0, &empty());
    assert_eq!(amounts(&q), [3, 4]);
    q.receive(3, 0, Some(0));
    assert_eq!(amounts(&q), [3, 4, 1]);
}

/// A shielded segment absorbs cancels like any other, never enters, and disappears when its travel ends.
// src: TETR.IO client AddPendingGarbage (`shielded`), FightLines, IncomingAttackHit (NOTES.md §2.3, §2.4)
#[test]
fn shielded_segments() {
    let mut r = rules();
    r.garbage.absolute_cap = 4;
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(4, 0, Some(0));
    q.receive(3, 0, Some(0));
    assert!(q.segments()[1].shielded);
    // 6 lines cancel the 4 pending ones, then 2 of the shield; nothing is sent.
    let f = q.fight(6, 100, 0.0, 1.0, 0, &empty());
    assert_eq!((f.sent, f.cancelled, amounts(&q)), (0, 6, vec![1]));
    assert_eq!(q.pending(), 0);

    let mut g = Game::new(Arc::new(r), 1);
    g.receive_garbage(4, 1, 0);
    g.receive_garbage(3, 1, 0);
    assert_eq!((g.pending_garbage(), g.garbage().segments().len()), (4, 2));
    g.advance_to(19);
    assert_eq!(g.garbage().segments().len(), 2);
    g.advance_to(20);
    assert_eq!(g.garbage().segments().len(), 1);
    assert_eq!(tank_now(&mut g, 30).len(), 4);
    assert!(g.garbage().segments().is_empty());
}

#[test]
fn fight_front_first_and_sent_tracking() {
    let r = preset("tetra-league-s1").unwrap(); // no opener phase
    let mut q = GarbageQueue::new(&r, 1);
    let b = empty();
    q.receive(2, 0, Some(0));
    q.receive(3, 0, None);
    assert_eq!(q.fight(1, 50, 0.0, 1.0, 0, &b).sent, 0);
    assert_eq!(amounts(&q), [1, 3]);
    assert_eq!(q.fight(3, 50, 0.0, 1.0, 0, &b).sent, 0);
    assert_eq!(amounts(&q), [1]);
    let f = q.fight(4, 50, 0.0, 1.0, 0, &b);
    assert_eq!((f.sent, f.cancelled), (3, 1));
    assert!(q.segments().is_empty());
    assert_eq!(q.sent(), 3);
    // Offence counts every chunk sent.
    assert_eq!(q.fight(2, 50, 0.0, 1.0, 0, &b).sent, 2);
    assert_eq!(q.offence(4), 4);
    assert_eq!(q.offence(0), 0);
    assert_eq!(q.sent(), 9);
}

/// Opener phase: a cancel-only budget of `n` while `pieces placed (this one included) <= opener_phase` and
/// `pending >= sent so far`.
// src: TETR.IO client FightLines (`piecesplaced <= openerphase && pending() >= stats.garbage.sent`, NOTES.md §2.3)
#[test]
fn opener_phase_double_cancel() {
    let r = preset("tetra-league-s2").unwrap();
    assert_eq!(r.garbage.opener_phase, 14);
    let b = empty();
    // Piece 1: an attack of 2 cancels 4.
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(10, 0, Some(0));
    assert_eq!(q.fight(2, 1, 0.0, 1.0, 0, &b).sent, 0);
    assert_eq!(q.pending(), 6);
    // Still in the opener at piece 14 ...
    q.fight(1, 14, 0.0, 1.0, 0, &b);
    assert_eq!(q.pending(), 4);
    // ... but not at piece 15.
    q.fight(1, 15, 0.0, 1.0, 0, &b);
    assert_eq!(q.pending(), 3);
    // The budget never sends: an attack of 5 against 3 pending cancels 3 and sends 2.
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(3, 0, Some(0));
    assert_eq!(q.fight(5, 1, 0.0, 1.0, 0, &b).sent, 2);
    assert_eq!(q.sent(), 2);
    // The condition flips with pending vs sent: 1 pending < 2 sent, no budget.
    q.receive(1, 0, Some(0));
    let f = q.fight(1, 2, 0.0, 1.0, 0, &b);
    assert_eq!((f.sent, f.cancelled), (0, 1));
    // pending 4 >= sent 2: the budget is back (attack 1 cancels 2).
    q.receive(4, 0, Some(0));
    q.fight(1, 3, 0.0, 1.0, 0, &b);
    assert_eq!(q.pending(), 2);
    // S1: no opener phase.
    let mut q = GarbageQueue::new(&preset("tetra-league-s1").unwrap(), 1);
    q.receive(10, 0, Some(0));
    q.fight(2, 1, 0.0, 1.0, 0, &b);
    assert_eq!(q.pending(), 8);
}

/// receivemultiplier scales (and rounds) incoming attacks; cancelmultiplier adds a cancel-only budget of
/// `round(m·n − n)` (2× as in the Volatile mod).
// src: TETR.IO client AddPendingGarbage (`AutoRound(amt × receivemultiplier)`), FightLines (NOTES.md §2.3, §2.4)
#[test]
fn receive_and_cancel_multipliers() {
    let mut r = rules();
    r.garbage.opener_phase = 0;
    r.garbage.receive_multiplier = 2.0;
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(3, 0, Some(0));
    assert_eq!(amounts(&q), [6]);
    r.garbage.receive_multiplier = 1.5;
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(3, 0, Some(0)); // floor(4.5) under "down"
    assert_eq!(amounts(&q), [4]);

    r.garbage.receive_multiplier = 1.0;
    r.garbage.cancel_multiplier = 2.0;
    let b = empty();
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(10, 0, Some(0));
    // n = 3 plus a budget of 3
    let f = q.fight(3, 1, 0.0, 1.0, 0, &b);
    assert_eq!((f.sent, f.cancelled, q.pending()), (0, 6, 4));
    // 4 pending: n cancels 3, the budget 1 more; the rest of the budget is discarded
    let f = q.fight(3, 2, 0.0, 1.0, 0, &b);
    assert_eq!((f.sent, f.cancelled, q.pending()), (0, 4, 0));
    // the budget is spent after n, so it never reduces what is sent
    q.receive(2, 0, Some(0));
    let f = q.fight(3, 3, 0.0, 1.0, 0, &b);
    assert_eq!((f.sent, f.cancelled), (1, 2));
}

/// Ready segments enter in queue order (not by arrival frame); segments that are not ready keep their order
/// behind them.
// src: TETR.IO client TakeAllDamage (NOTES.md §2.4)
#[test]
fn tank_order_is_queue_order() {
    let mut g = Game::new(Arc::new(rules()), 7);
    let a = g.receive_garbage(2, 1, 50).unwrap();
    let b = g.receive_garbage(3, 1, 0).unwrap();
    let c = g.receive_garbage(1, 1, 100).unwrap();
    let ids: Vec<u32> = tank_now(&mut g, 70).iter().map(|l| l.id).collect();
    assert_eq!(ids, [a, a, b, b, b]);
    assert_eq!(amounts(g.garbage()), [1]);
    assert_eq!(g.garbage().segments()[0].id, c);

    let mut g = Game::new(Arc::new(rules()), 7);
    let late = g.receive_garbage(2, 1, 100).unwrap();
    let early = g.receive_garbage(3, 1, 0).unwrap();
    let ids: Vec<u32> = tank_now(&mut g, 70).iter().map(|l| l.id).collect();
    assert_eq!(ids, [early; 3]);
    assert_eq!(g.garbage().segments()[0].id, late);
}

/// Replays the client's RNG call order with an independent generator.
// src: TETR.IO client TakeAllDamage, FightLines, column reroll a() (NOTES.md §2.3, §2.4)
#[test]
fn exact_rng_call_order() {
    let r = rules(); // change 1, inner 0
    let mut g = Game::new(Arc::new(r.clone()), 4242);
    let mut rng = TetrioRng::new(4242);
    let col = |rng: &mut TetrioRng| (rng.next_float() * 10.0).floor() as u8;
    g.receive_garbage(3, 1, 0);
    g.receive_garbage(2, 1, 0);
    let got = tank_now(&mut g, 100);
    // line 1: no column yet -> reroll (draw 1), no "inner" draw
    let c1 = col(&mut rng);
    // lines 2, 3: inner draws (never < 0)
    rng.next_float();
    rng.next_float();
    // segment exhausted: change draw (< 1) and reroll
    rng.next_float();
    let c2 = col(&mut rng);
    // line 4: the inner draw still happens although the column just changed; line 5 likewise
    rng.next_float();
    rng.next_float();
    // segment exhausted: change draw + reroll
    rng.next_float();
    let _c3 = col(&mut rng);
    assert_eq!(columns(&got), [c1, c1, c1, c2, c2]);
    assert_eq!(g.garbage().rng(), rng);

    // Cancelling an exhausted segment also rolls: the next attack starts on a fresh column.
    let mut q = GarbageQueue::new(&r, 4242);
    let mut rng = TetrioRng::new(4242);
    q.receive(1, 0, Some(0));
    q.receive(1, 0, Some(0));
    q.fight(1, 100, 0.0, 1.0, 0, &empty());
    rng.next_float();
    let c4 = col(&mut rng);
    assert_eq!((q.last_column(), q.has_changed_column()), (Some(c4), true));
    assert_eq!(q.rng(), rng);
}

/// Client builds before the FightLines rework (`cancel_reroll` false) make no draw when a cancel empties a
/// segment: the RNG and the column stay untouched.
// src: TETR.IO client 2024-04-28 FightLines (`if (t.impendingdamage[0].amt--, !t.impendingdamage[0].amt) {
// t.impendingdamage.shift().queued && d() }`)
#[test]
fn cancel_without_reroll_draws_nothing() {
    let mut r = rules();
    r.garbage.cancel_reroll = false;
    let mut q = GarbageQueue::new(&r, 4242);
    q.receive(1, 0, Some(0));
    q.receive(1, 0, Some(0));
    let f = q.fight(1, 100, 0.0, 1.0, 0, &empty());
    assert_eq!((f.sent, f.cancelled, amounts(&q)), (0, 1, vec![1]));
    assert_eq!((q.last_column(), q.has_changed_column()), (None, false));
    assert_eq!(q.rng(), TetrioRng::new(4242));
}

#[test]
fn rounding_modes() {
    let r = rules();
    let mut down = GarbageQueue::new(&r, 1);
    assert_eq!(down.round(2.99), 2);
    let mut r2 = r.clone();
    r2.garbage.rounding = Rounding::Rng;
    let mut q = GarbageQueue::new(&r2, 99);
    let mut rng = TetrioRng::new(99);
    for x in [2.0f64, 2.5, 0.25, 7.0, 3.75, 1.5, 1.5, 1.5] {
        let want = if x.fract() == 0.0 {
            x as i32
        } else {
            x.floor() as i32 + (rng.next_float() < x.fract()) as i32
        };
        assert_eq!(q.round(x), want, "{x}");
    }
}

#[test]
fn messiness_statistics() {
    // change 1, inner 0: one column per attack, uniform over the 10 columns.
    let r = rules();
    let mut g = Game::new(Arc::new(r.clone()), 123);
    let mut counts = [0u32; 10];
    let n = 20000;
    for i in 0..n {
        g.receive_garbage(3, 1, 100 * i);
        let lines = tank_now(&mut g, 100 * i + 50);
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.column == lines[0].column));
        counts[lines[0].column as usize] += 1;
    }
    let expected = n as f64 / 10.0;
    let chi2: f64 = counts
        .iter()
        .map(|&c| (c as f64 - expected).powi(2) / expected)
        .sum();
    assert!(chi2 < 30.0, "columns not uniform: {counts:?}");

    // inner 1: every line rolls a new column (except right after a change).
    let mut r1 = r.clone();
    r1.garbage.messiness_inner = 1.0;
    r1.garbage.messiness_change = 0.0;
    let mut g = Game::new(Arc::new(r1), 5);
    g.receive_garbage(400, 1, 0);
    let cols = columns(&tank_now(&mut g, 100));
    assert_eq!(cols.len(), 400);
    let changes = cols.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(changes > 300, "{changes}");

    // change 0, inner 0: one column forever.
    let mut r0 = r.clone();
    r0.garbage.messiness_change = 0.0;
    let mut g = Game::new(Arc::new(r0.clone()), 5);
    let mut all = Vec::new();
    for i in 0..50 {
        g.receive_garbage(2, 1, 100 * i);
        all.extend(columns(&tank_now(&mut g, 100 * i + 50)));
    }
    assert_eq!(all.len(), 100);
    assert!(all.iter().all(|&c| c == all[0]));

    // inner 0.25: about a quarter of the lines inside one attack start a new column (1 - 1/10 of them differ).
    let mut rq = r0.clone();
    rq.garbage.messiness_inner = 0.25;
    let mut g = Game::new(Arc::new(rq), 77);
    g.receive_garbage(20000, 1, 0);
    let cols = columns(&tank_now(&mut g, 100));
    let frac = cols.windows(2).filter(|w| w[0] != w[1]).count() as f64 / 19999.0;
    assert!((frac - 0.25 * 0.9).abs() < 0.02, "{frac}");
}

/// Tanks `n` one-line attacks one per lock and returns their columns.
fn single_line_columns(r: RuleConfig, seed: u32, n: u32) -> Vec<u8> {
    let mut g = Game::new(Arc::new(r), seed);
    (0..n)
        .map(|i| {
            g.receive_garbage(1, 1, 100 * i);
            tank_now(&mut g, 100 * i + 50)[0].column
        })
        .collect()
}

#[test]
fn nosame_and_center() {
    let mut r = rules();
    r.garbage.messiness_nosame = true;
    let cols = single_line_columns(r, 31, 2000);
    assert!(cols.windows(2).all(|w| w[0] != w[1]));
    assert!((0..10).all(|c| cols.contains(&c)));

    // center: buffer round(10 / 5) = 2 on each side -> columns 2..=7.
    let mut r = rules();
    r.garbage.messiness_center = true;
    let mut seen = [false; 10];
    for c in single_line_columns(r, 31, 2000) {
        seen[c as usize] = true;
    }
    assert_eq!(
        seen,
        [false, false, true, true, true, true, true, true, false, false]
    );
}

#[test]
fn hole_size_two() {
    let mut r = rules();
    r.garbage.hole_size = 2;
    let mut seen = [false; 10];
    let mut g = Game::new(Arc::new(r), 8);
    for i in 0..2000 {
        g.receive_garbage(1, 1, 100 * i);
        let line = tank_now(&mut g, 100 * i + 50)[0];
        assert_eq!(line.hole_size, 2);
        seen[line.column as usize] = true;
        assert_eq!(g.board().row(0).count_ones(), 8);
    }
    // The hole [c, c + 2) must fit: c in 0..=8.
    assert_eq!(
        seen,
        [true, true, true, true, true, true, true, true, true, false]
    );
}

/// The timeout rerolls at the start of a tank when `messiness_timeout` frames passed since the last tank
/// (or garbage clear), unless the column was just rerolled.
// src: TETR.IO client TakeAllDamage (`!haschangedcolumn && messiness_timeout && frame >= lasttanktime + timeout`,
// `lasttanktime = frame`; NOTES.md §2.4)
#[test]
fn messiness_timeout_rerolls_after_a_quiet_period() {
    let mut r = rules();
    r.garbage.messiness_change = 0.0;
    r.garbage.messiness_timeout = 60;
    r.garbage.cap = Ramp::constant(1.0);
    let mut g = Game::new(Arc::new(r), 3);
    let mut rng = TetrioRng::new(3);
    let col = |rng: &mut TetrioRng| (rng.next_float() * 10.0).floor() as u8;
    g.receive_garbage(3, 1, 0);
    // frame 100 >= 0 + 60: timeout reroll (draw 1); the line keeps it (inner draw only).
    let got = tank_now(&mut g, 100);
    let c1 = col(&mut rng);
    rng.next_float();
    assert_eq!(columns(&got), [c1]);
    assert_eq!(g.garbage().last_tank_time(), 100);
    // frame 130 < 100 + 60: no reroll; inner draw only.
    let got = tank_now(&mut g, 130);
    rng.next_float();
    assert_eq!(columns(&got), [c1]);
    // frame 190 >= 130 + 60: reroll again.
    let got = tank_now(&mut g, 190);
    let c2 = col(&mut rng);
    rng.next_float();
    // the segment is exhausted: the change draw happens even with messiness_change 0
    rng.next_float();
    assert_eq!(columns(&got), [c2]);
    assert_eq!(g.garbage().rng(), rng);
}

/// Garbage phases: with `phase = P` a segment is caution for one phase after its travel, then danger, and can
/// enter from `confirm + speed + 2P`; `P = 0` enters right after the travel.
// src: TETR.IO client AddPendingGarbage / IncomingAttackHit / ProcessGarbageStatus (NOTES.md §2.4)
#[test]
fn garbage_phases() {
    let mut r = rules();
    r.garbage.phase = 30;
    let mut g = Game::new(Arc::new(r.clone()), 1);
    g.receive_garbage(2, 1, 0);
    let status = |g: &Game| {
        let s = g.garbage().segments()[0];
        (s.active, s.status)
    };
    assert_eq!(status(&g), (false, SegmentStatus::Caution));
    for (frame, want) in [
        (19, (false, SegmentStatus::Caution)),
        (20, (true, SegmentStatus::Caution)),
        (49, (true, SegmentStatus::Caution)),
        (50, (true, SegmentStatus::Danger)),
        (79, (true, SegmentStatus::Danger)),
    ] {
        g.advance_to(frame);
        assert_eq!(status(&g), want, "frame {frame}");
    }
    assert!(tank_now(&mut g, 79).is_empty());
    assert_eq!(tank_now(&mut g, 80).len(), 2);

    r.garbage.phase = 0;
    let mut g = Game::new(Arc::new(r), 1);
    g.receive_garbage(2, 1, 0);
    assert_eq!(status(&g), (false, SegmentStatus::Spawn));
    assert!(tank_now(&mut g, 19).is_empty());
    assert_eq!(tank_now(&mut g, 20).len(), 2);
}

/// Queue mode: only the head segment advances; the next one sleeps until it becomes the head (after the head
/// was tanked), so at most one segment enters per lock.
// src: TETR.IO client AddPendingGarbage (`queued`, "sleeping"), ProcessGarbageStatus, TakeAllDamage (NOTES.md §2.4)
#[test]
fn garbage_queue_mode() {
    let mut r = rules();
    r.garbage.queue = true;
    r.garbage.phase = 10;
    let mut g = Game::new(Arc::new(r.clone()), 1);
    g.receive_garbage(2, 1, 0);
    g.receive_garbage(3, 1, 0);
    let statuses = |g: &Game| -> Vec<SegmentStatus> {
        g.garbage().segments().iter().map(|s| s.status).collect()
    };
    assert_eq!(
        statuses(&g),
        [SegmentStatus::Caution, SegmentStatus::Sleeping]
    );
    // head: caution 20..30, danger 30..40, spawn at 40; the second keeps sleeping
    g.advance_to(40);
    assert_eq!(
        statuses(&g),
        [SegmentStatus::Spawn, SegmentStatus::Sleeping]
    );
    assert_eq!(tank_now(&mut g, 50).len(), 2);
    // the new head wakes at 50: caution, then danger at 60 (its first cycle passed at its travel end), spawn at 70
    assert_eq!(statuses(&g), [SegmentStatus::Caution]);
    assert!(tank_now(&mut g, 69).is_empty());
    assert_eq!(tank_now(&mut g, 70).len(), 3);

    // P = 0: the second segment becomes ready during the first one's tank but only enters on the next lock.
    r.garbage.phase = 0;
    let mut g = Game::new(Arc::new(r), 1);
    g.receive_garbage(2, 1, 0);
    g.receive_garbage(3, 1, 0);
    assert_eq!(tank_now(&mut g, 50).len(), 2);
    assert_eq!(statuses(&g), [SegmentStatus::Spawn]);
    assert_eq!(tank_now(&mut g, 51).len(), 3);
}

/// receivemultiplier below 1 shrinks attacks: "down" floors (4 × 0.5 = 2, 3 × 0.5 = 1.5 → 1, 1 × 0.5 → 0 and
/// nothing is queued), "rng" adds 1 with probability the fraction (one draw per attack with a fraction).
// src: TETR.IO client AddPendingGarbage (`AutoRound(amt × receivemultiplier)`), AutoRound (NOTES.md §2.4)
#[test]
fn receive_multiplier_below_one() {
    let mut r = rules();
    r.garbage.receive_multiplier = 0.5;
    let mut q = GarbageQueue::new(&r, 1);
    q.receive(4, 0, Some(0));
    q.receive(3, 0, Some(0));
    assert_eq!(q.receive(1, 0, Some(0)), None);
    assert_eq!(amounts(&q), [2, 1]);

    r.garbage.receive_multiplier = 0.3;
    r.garbage.rounding = Rounding::Rng;
    let mut q = GarbageQueue::new(&r, 11);
    let mut rng = TetrioRng::new(11);
    let mut want = Vec::new();
    for amount in [4u16, 1, 2, 10, 1, 1, 3] {
        let x = amount as f64 * 0.3;
        // AutoRound draws only when there is a fraction (10 × 0.3 is exactly 3.0 in doubles)
        let n = x.floor() as u16 + (x.fract() != 0.0 && rng.next_float() < x.fract()) as u16;
        let id = q.receive(amount, 0, Some(0));
        assert_eq!(q.rng(), rng, "{amount}");
        assert_eq!(id.is_some(), n > 0, "{amount}");
        if n > 0 {
            want.push(n);
        }
    }
    assert_eq!(amounts(&q), want);
    assert!(want.len() > 2 && want.contains(&1));
}

/// Unbounded multipliers pass validate() (the client has no maximum); the arithmetic saturates instead of
/// overflowing: AutoRound of 2147483647.5 under "rng" is i32::MAX whatever the draw, and a cancel multiplier of
/// 1e10 inside the opener phase gives a budget of i32::MAX.
#[test]
fn huge_multipliers_saturate() {
    let mut r = rules();
    r.garbage.rounding = Rounding::Rng;
    r.garbage.multiplier = Ramp::constant(2147483647.5);
    r.garbage.cancel_multiplier = 1e10;
    assert!(r.validate().is_ok());
    let mut q = GarbageQueue::new(&r, 5);
    for _ in 0..8 {
        assert_eq!(q.round(2147483647.5), i32::MAX);
    }
    assert_eq!(q.round(1e300), i32::MAX);
    q.receive(4, 0, Some(0));
    // opener phase (piece 1 <= 14, pending 4 >= sent 0): budget round(1e10·4 − 4) + 4
    let f = q.fight(4, 1, 0.0, 1.0, 0, &empty());
    assert_eq!((f.sent, f.cancelled, q.pending()), (0, 4, 0));
}

/// messiness_timeout u32::MAX (no client maximum) means "never": `frame − lasttanktime >= timeout` cannot hold,
/// and the sum of the client's form must not overflow.
// src: TETR.IO client TakeAllDamage (`frame >= lasttanktime + messiness_timeout`)
#[test]
fn messiness_timeout_never_fires_at_u32_max() {
    let mut r = rules();
    r.garbage.messiness_change = 0.0;
    r.garbage.messiness_timeout = u32::MAX;
    r.garbage.cap = Ramp::constant(1.0);
    let mut g = Game::new(Arc::new(r), 3);
    g.receive_garbage(2, 1, 0);
    let first = tank_now(&mut g, 30);
    assert_eq!(g.garbage().last_tank_time(), 30);
    let second = tank_now(&mut g, 60);
    assert_eq!(columns(&first), columns(&second));
}

const FULL: u32 = 0x3ff;

/// A fixed board for the column rerolls (lines pushed are dropped, so every reroll sees the same stacks).
struct Fixed(Board);

impl tb_engine::garbage::GarbageField for Fixed {
    fn board(&self) -> &Board {
        &self.0
    }

    fn push_line(&mut self, _: TankedLine) {}
}

/// The client's `garbagefavor` column reroll, ported from the attack manager a() (`0 !== garbagefavor` branch):
/// the lowest row with an empty cell gives the hole column `s` if it holds garbage ("gb"); each column scores its
/// stack height (`T − o` for its topmost cell at top-down row `o`) + 5·|i − s| + 0.1·rng (0.1·rng when empty);
/// sorted ascending, rank k weighs `max(0, 10 + f + k·((20 − 2(10 + f)) / 9))`, 0 for the last column with nosame
/// and for `col < round(W/5) || col >= ColumnWidth − round(W/5)` with centre; then `rng · total` picks the first
/// rank with a non-zero cumulative weight >= it.
fn client_favor_column(
    rng: &mut TetrioRng,
    b: &Board,
    favor: f64,
    nosame: bool,
    center: bool,
    last: Option<u8>,
    hole_size: u8,
) -> u8 {
    let w = b.width();
    let full = (1u32 << w) - 1;
    let mut s: i32 = -1;
    if let Some(y) = (0..b.total_rows()).find(|&y| b.row(y) != full) {
        if b.garbage_mask() >> y & 1 != 0 {
            s = (0..w).find(|&x| b.row(y) >> x & 1 == 0).unwrap() as i32;
        }
    }
    let mut cols: Vec<(u8, f64)> = (0..w)
        .map(
            |i| match (0..b.total_rows()).rev().find(|&y| b.row(y) >> i & 1 != 0) {
                Some(y) => {
                    let d = if s == -1 { 0 } else { (i as i32 - s).abs() };
                    (
                        i as u8,
                        (y + 1) as f64 + 5.0 * d as f64 + 0.1 * rng.next_float(),
                    )
                }
                None => (i as u8, 0.1 * rng.next_float()),
            },
        )
        .collect();
    cols.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
    let margin = (w as f64 / 5.0).round() as i32;
    let column_width = w as i32 - (hole_size as i32 - 1);
    let mut cum = Vec::new();
    let mut total = 0.0;
    for (k, &(c, _)) in cols.iter().enumerate() {
        let mut o: f64 = (10.0 + favor + k as f64 * ((20.0 - 2.0 * (10.0 + favor)) / 9.0)).max(0.0);
        if nosame && last == Some(c) {
            o = 0.0;
        }
        if center && ((c as i32) < margin || c as i32 >= column_width - margin) {
            o = 0.0;
        }
        cum.push(total + o);
        total += o;
    }
    let pick = rng.next_float() * total;
    (0..cols.len())
        .find(|&k| cum[k] != 0.0 && pick <= cum[k])
        .map_or(0, |k| cols[k].0)
}

/// `garbagefavor` rerolls against the client port above, on a board with a garbage row (hole at 3) and uneven
/// stacks. Each tank takes one segment of 6 lines with messiness_inner 1: the first line rerolls without an inner
/// draw (no column yet), every later one draws the inner float then rerolls; the emptied segment draws the change
/// float (messiness_change 0: no reroll).
// src: TETR.IO client attack manager a() (NOTES.md §2.7), TakeAllDamage (`null === r || rng < inner`,
// `!haschangedcolumn`)
#[test]
fn favor_reroll_matches_the_client() {
    let mut b = Board::new(10, 20);
    b.set_row(0, FULL & !(1 << 3), true);
    b.set_row(1, FULL & !(1 << 6), true);
    let heights = [7usize, 3, 0, 1, 12, 5, 2, 9, 4, 0];
    for (x, &h) in heights.iter().enumerate() {
        for y in 2..2 + h {
            let row = b.row(y);
            b.set_row(y, row | 1 << x, false);
        }
    }
    let mut picked = [0u32; 10];
    for favor in [-10.0, -3.0, 3.0, 10.0, 30.0, 50.0, 100.0] {
        for (nosame, center) in [(false, false), (true, false), (false, true), (true, true)] {
            for hole_size in [1u8, 2] {
                for seed in [1u32, 77, 4242] {
                    let mut r = rules();
                    r.garbage.favor = favor;
                    r.garbage.messiness_nosame = nosame;
                    r.garbage.messiness_center = center;
                    r.garbage.messiness_inner = 1.0;
                    r.garbage.messiness_change = 0.0;
                    r.garbage.hole_size = hole_size;
                    let mut q = GarbageQueue::new(&r, seed);
                    let mut rng = TetrioRng::new(seed);
                    let mut field = Fixed(b.clone());
                    let mut last = None;
                    for t in 0..4 {
                        q.receive(6, 0, Some(0));
                        q.advance_to(1000 * (t + 1));
                        let mut out = Vec::new();
                        q.tank(1000 * (t + 1), 6, &mut field, &mut out);
                        let mut want = Vec::new();
                        for k in 0..6 {
                            if last.is_some() {
                                assert!(rng.next_float() < 1.0);
                            }
                            let c = client_favor_column(
                                &mut rng, &b, favor, nosame, center, last, hole_size,
                            );
                            last = Some(c);
                            want.push(c);
                            if k == 5 {
                                rng.next_float();
                            }
                        }
                        let ctx = format!("favor {favor} nosame {nosame} center {center} hole {hole_size} seed {seed}");
                        assert_eq!(columns(&out), want, "{ctx}");
                        assert_eq!(q.rng(), rng, "{ctx}");
                        for &c in &want {
                            picked[c as usize] += 1;
                        }
                    }
                }
            }
        }
    }
    // the weights reach every column somewhere (the centre margin excludes 0, 1, 8 and 9 only with centre)
    assert!(picked.iter().all(|&n| n > 0), "{picked:?}");
}
