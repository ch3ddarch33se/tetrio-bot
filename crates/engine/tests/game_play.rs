//! Random play: determinism, Zobrist consistency and a 2,000-piece invariant fuzz per rule set.

use std::sync::Arc;

use tb_engine::attack::ComboState;
use tb_engine::game::{Game, LockResult, GARBAGE_KIND};
use tb_engine::movement::{detect_spin, drop_to_floor, try_down, try_rotate, try_shift};
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::{
    zobrist, Board, GarbageBlocking, PieceState, RotDir, Rounding, RuleConfig, Spin, SpinRule,
};

/// Test-side xorshift64* for choosing inputs.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) % n as u64) as u32
    }
}

/// Board evaluation (Yiyuan Lee's weights x100): height, lines, holes, bumpiness.
fn score(board: &Board, lines: u8) -> i32 {
    let (mut agg, mut holes, mut bump, mut last) = (0, 0, 0, None::<i32>);
    for x in 0..board.width() {
        let col: Vec<bool> = (0..board.total_rows())
            .map(|y| board.occupied(x as i32, y as i32))
            .collect();
        let h = col.iter().rposition(|&c| c).map_or(0, |y| y + 1) as i32;
        agg += h;
        holes += col[..h as usize].iter().filter(|&&c| !c).count() as i32;
        if let Some(l) = last {
            bump += (h - l).abs();
        }
        last = Some(h);
    }
    -51 * agg + 76 * lines as i32 - 36 * holes - 18 * bump
}

/// Hard-drop placements reachable by rotating at spawn, then shifting, plus one rotation on the floor (with the
/// spin it scores).
fn placements(b: &Board, r: &RuleConfig, spawn: PieceState) -> Vec<(PieceState, Spin)> {
    let mut out = Vec::new();
    let mut s = spawn;
    for _ in 0..4 {
        let mut t = s;
        while let Some(l) = try_shift(b, r, t, -1) {
            t = l;
        }
        loop {
            let d = drop_to_floor(b, r, t);
            out.push((d, Spin::None));
            for dir in [RotDir::Cw, RotDir::Ccw, RotDir::Flip] {
                if let Some(k) = try_rotate(b, r, d, dir) {
                    if try_down(b, r, k.state).is_none() {
                        out.push((k.state, detect_spin(b, r, k.state, k.fin_or_tst)));
                    }
                }
            }
            match try_shift(b, r, t, 1) {
                Some(n) => t = n,
                None => break,
            }
        }
        match try_rotate(b, r, s, RotDir::Cw) {
            Some(n) => s = n.state,
            None => break,
        }
    }
    out
}

/// One turn of a greedy player with random noise: maybe hold, maybe receive garbage, pick a placement and lock.
/// None when dead.
fn step(g: &mut Game, rng: &mut Rng, frame: &mut u32) -> Option<LockResult> {
    if rng.below(10) == 0 {
        g.hold();
    }
    if rng.below(8) == 0 {
        g.receive_garbage(1 + rng.below(4) as u16, 1, *frame);
    }
    let (s, spin) = {
        let (b, r) = (g.board(), g.rules());
        let cands = placements(b, r, g.current()?);
        if rng.below(20) == 0 {
            cands[rng.below(cands.len() as u32) as usize]
        } else {
            *cands
                .iter()
                .max_by_key(|(c, spin)| {
                    let mut after = b.clone();
                    after.place(cells(r.kickset, c.piece, c.rot), c.x, c.y);
                    let (lines, _) = after.clear_lines();
                    score(&after, lines)
                        + if *spin != Spin::None && lines > 0 {
                            300
                        } else {
                            0
                        }
                })
                .unwrap()
        }
    };
    *frame += 1 + rng.below(40);
    Some(g.lock(s, spin, *frame, true))
}

fn board_hash_recomputed(g: &Game) -> u64 {
    let b = g.board();
    let mut h = 0;
    for y in 0..b.total_rows() {
        for x in 0..b.width() {
            if b.occupied(x as i32, y as i32) {
                h ^= zobrist::cell_key(x, y);
            }
        }
    }
    h
}

fn full_hash_recomputed(g: &Game) -> u64 {
    board_hash_recomputed(g)
        ^ zobrist::state_key(
            g.current().map(|c| c.piece),
            g.hold_piece(),
            !g.can_hold() && g.rules().hold,
            g.combo_state(),
            g.queue(),
            g.garbage()
                .segments()
                .iter()
                .filter(|s| !s.shielded)
                .map(|s| s.amount as u32)
                .sum(),
        )
}

struct Totals {
    pieces: u32,
    lines: u32,
    attack: u32,
    sent: u32,
}

fn check(g: &Game, prev: ComboState, res: &LockResult, t: &Totals) {
    let r = g.rules();
    let b = g.board();
    let full = (1u32 << b.width()) - 1;
    for y in 0..b.total_rows() {
        assert_ne!(b.row(y), full, "full row {y} left");
        let mut garbage_cells = 0;
        for x in 0..b.width() {
            let k = g.cell_kind(x, y);
            assert_eq!(
                k != 0,
                b.occupied(x as i32, y as i32),
                "kind/board mismatch at ({x}, {y})"
            );
            garbage_cells += (k == GARBAGE_KIND) as u32;
        }
        if y < b.garbage_rows() {
            assert!(garbage_cells > 0, "garbage row {y} without garbage cells");
            assert!(b.row(y).count_ones() >= (b.width() - r.garbage.hole_size as usize) as u32);
        } else {
            assert_eq!(
                garbage_cells, 0,
                "garbage cell above the garbage rows at y = {y}"
            );
        }
    }
    // Counters: the lock result carries B2B and combo as they stand after the lock (NOTES.md §2.3).
    let cs = g.combo_state();
    assert_eq!((res.b2b, res.combo), (cs.b2b, cs.combo));
    if res.lines == 0 {
        assert_eq!(
            cs,
            ComboState {
                b2b: prev.b2b,
                combo: -1,
                blighted: false
            }
        );
        assert!(res.raw_attack.as_slice().is_empty() && res.cancelled == 0);
    } else {
        assert_eq!(cs.combo, prev.combo + 1);
        // B2B increment (TETR.IO client AnnounceLines; no rule set here uses all-clear charges)
        let ac = r.all_clear.filter(|_| res.pc);
        let ac_b2b = ac.map_or(0, |a| a.b2b as i16);
        let mut a = ac_b2b + (res.spin != Spin::None || res.lines >= 4) as i16;
        if ac.is_some_and(|a| !a.b2b_dupes) {
            a = ac_b2b.max(a - ac_b2b);
        }
        let want = if a > 0 { prev.b2b + a } else { -1 };
        assert_eq!(cs.b2b, want);
    }
    if res.surge > 0 {
        assert_eq!(cs.b2b, -1);
        assert!(prev.b2b >= r.b2b_charging.unwrap().at as i16);
    }
    assert!(res.sent.as_slice().iter().all(|&e| e > 0));
    assert!(res.sent.total() <= res.raw_attack.total());
    if r.garbage.blocking == GarbageBlocking::ComboBlocking && res.lines > 0 {
        assert!(res.tanked.is_empty());
    }
    assert!(res.tanked.len() as u32 <= g.garbage_cap());
    assert_eq!(res.topout, g.is_dead());
    assert_eq!(g.current().is_none(), g.is_dead());
    assert!(g.queue().len() >= 14);
    // Totals and hashes.
    assert_eq!(
        (g.pieces(), g.lines(), g.attack_total(), g.sent_total()),
        (t.pieces, t.lines, t.attack, t.sent)
    );
    let segments = g.garbage().segments();
    assert_eq!(
        g.pending_garbage(),
        segments
            .iter()
            .filter(|s| !s.shielded)
            .map(|s| s.amount as u32)
            .sum::<u32>()
    );
    if r.garbage.absolute_cap > 0 {
        // AddPendingGarbage clamps to the cap; segments received at the cap are shielded
        assert!(g.pending_garbage() <= r.garbage.absolute_cap as u32);
    }
    assert_eq!(b.hash(), board_hash_recomputed(g));
    if !g.is_dead() {
        assert_eq!(g.hash(), full_hash_recomputed(g));
    }
}

fn rule_sets() -> Vec<RuleConfig> {
    let mut messy = preset("tetra-league-s2").unwrap();
    messy.spins = SpinRule::Stupid; // every grounded rotation is a spin: long B2B chains and surges
    messy.garbage.hole_size = 2;
    messy.garbage.messiness_nosame = true;
    messy.garbage.messiness_center = true;
    messy.garbage.messiness_inner = 0.3;
    messy.garbage.messiness_change = 0.6;
    messy.garbage.messiness_timeout = 120;
    messy.garbage.rounding = Rounding::Rng;
    messy.garbage.blocking = GarbageBlocking::LimitedBlocking;
    messy.garbage.absolute_cap = 12;
    messy.all_clear = Some(tb_engine::AllClear {
        garbage: 3.0,
        b2b: 2,
        b2b_sends: false,
        b2b_dupes: true,
        charges: false,
    });
    let mut open = preset("custom").unwrap();
    open.garbage.blocking = GarbageBlocking::None;
    open.spins = SpinRule::AllPlus;
    open.lockout = true;
    open.infinite_hold = true;
    vec![
        preset("custom").unwrap(),
        preset("tetra-league-s1").unwrap(),
        preset("tetra-league-s2").unwrap(),
        preset("4wide").unwrap(),
        messy,
        open,
    ]
}

#[test]
fn fuzz_2000_pieces_invariants() {
    let mut total = [0u32; 8];
    for (i, rules) in rule_sets().into_iter().enumerate() {
        let rules = Arc::new(rules);
        let mut rng = Rng(0x9E37_79B9 + i as u64);
        let mut seed = 1000 * i as u32 + 1;
        let (mut placed, mut games, mut cleared, mut sent_any) = (0, 0, 0u32, false);
        // spin clears, surges, tanked lines, garbage lines cleared, cancelled lines, all clears, clutches, combo >= 3
        let mut seen = [0u32; 8];
        while placed < 2000 {
            let mut g = Game::new(Arc::clone(&rules), seed);
            seed += 1;
            games += 1;
            let mut frame = 0;
            let mut t = Totals {
                pieces: 0,
                lines: 0,
                attack: 0,
                sent: 0,
            };
            loop {
                let prev = g.combo_state();
                let Some(res) = step(&mut g, &mut rng, &mut frame) else {
                    break;
                };
                placed += 1;
                t.pieces += 1;
                t.lines += res.lines as u32;
                t.attack += res.raw_attack.total();
                t.sent += res.sent.total();
                cleared += res.lines as u32;
                sent_any |= !res.sent.is_empty();
                seen[0] += (res.spin != Spin::None && res.lines > 0) as u32;
                seen[1] += (res.surge > 0) as u32;
                seen[2] += res.tanked.len() as u32;
                seen[3] += res.garbage_cleared as u32;
                seen[4] += res.cancelled as u32;
                seen[5] += res.pc as u32;
                seen[6] += res.clutched as u32;
                seen[7] += (res.combo >= 3) as u32;
                check(&g, prev, &res, &t);
            }
        }
        assert!(
            cleared > 100,
            "rule set {i}: only {cleared} lines in {games} games"
        );
        assert!(sent_any, "rule set {i}");
        for (t, v) in total.iter_mut().zip(seen) {
            *t += v;
        }
    }
    // Every feature was exercised somewhere.
    assert!(total.iter().all(|&v| v > 0), "{total:?}");
}

#[test]
fn determinism_and_equal_hashes() {
    for rules in rule_sets() {
        let rules = Arc::new(rules);
        let mut a = Game::new(Arc::clone(&rules), 4242);
        let mut b = Game::new(Arc::clone(&rules), 4242);
        let (mut ra, mut rb) = (Rng(7), Rng(7));
        let (mut fa, mut fb) = (0, 0);
        for _ in 0..600 {
            let x = step(&mut a, &mut ra, &mut fa);
            let y = step(&mut b, &mut rb, &mut fb);
            assert_eq!(x, y);
            assert_eq!(a.hash(), b.hash());
            assert_eq!(a.full_hash(), b.full_hash());
            assert_eq!(a.board(), b.board());
            assert_eq!(a.garbage(), b.garbage());
            assert_eq!(a.queue(), b.queue());
            if x.is_none() {
                break;
            }
        }
        // A clone continues identically.
        let mut c = a.clone();
        let (mut rc, mut fc) = (Rng(99), fa);
        let mut ra = Rng(99);
        assert_eq!(
            step(&mut a, &mut ra, &mut fa),
            step(&mut c, &mut rc, &mut fc)
        );
        assert_eq!(a.hash(), c.hash());
    }
}

#[test]
fn different_seeds_diverge() {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let a = Game::new(Arc::clone(&rules), 1);
    let b = Game::new(Arc::clone(&rules), 2);
    assert_ne!(a.queue(), b.queue());
    assert_ne!(a.hash(), b.hash());
    // The garbage RNG is seeded by the game seed too: different hole columns.
    let columns = |seed| {
        let mut g = Game::new(Arc::clone(&rules), seed);
        let mut cols = Vec::new();
        for i in 0..10 {
            g.receive_garbage(1, 1, 0);
            g.set_board(Board::new(10, 20));
            let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
            cols.extend(
                g.lock(s, Spin::None, 100 + i, true)
                    .tanked
                    .iter()
                    .map(|l| l.column),
            );
        }
        cols
    };
    assert_eq!(columns(1).len(), 10);
    assert_ne!(columns(1), columns(2));
    assert_eq!(columns(3), columns(3));
}

#[test]
fn hash_tracks_state_changes() {
    let rules = Arc::new(preset("custom").unwrap());
    let mut g = Game::new(Arc::clone(&rules), 5);
    let h0 = g.hash();
    g.receive_garbage(3, 1, 0);
    let h1 = g.hash();
    assert_ne!(h0, h1);
    g.hold();
    assert_ne!(g.hash(), h1);
    // Same seed, same inputs, reached through a clone: equal.
    let mut fresh = Game::new(Arc::clone(&rules), 5);
    fresh.receive_garbage(3, 1, 0);
    fresh.hold();
    assert_eq!(fresh.hash(), g.hash());
    assert_eq!(fresh.full_hash(), g.full_hash());
}

/// `full_hash` tells apart games that `hash` (the decision state) does not: a later frame, the same pending total
/// split differently, another seed's RNGs, another piece position, another ruleset. Clones hash equal.
#[test]
fn full_hash_covers_the_whole_game() {
    let rules = Arc::new(preset("tetra-league-s2").unwrap());
    let fresh = Game::new(Arc::clone(&rules), 1);
    assert_eq!(fresh.full_hash(), fresh.clone().full_hash());
    let differ = |a: &Game, b: &Game, what: &str| {
        assert_eq!(a.hash(), b.hash(), "{what}: the decision hash ignores it");
        assert_ne!(a.full_hash(), b.full_hash(), "{what}");
    };
    // (1) the frame and its ramps
    let mut later = fresh.clone();
    later.advance_to(20_000);
    differ(&fresh, &later, "frame");
    // (2) 4 lines in one segment vs 2 + 2
    let (mut one, mut two) = (fresh.clone(), fresh.clone());
    one.receive_garbage(4, 1, 0);
    two.receive_garbage(2, 1, 0);
    two.receive_garbage(2, 1, 0);
    differ(&one, &two, "segments");
    // (3) another seed with the same first pieces and queue window
    let other = (2..5000)
        .map(|seed| Game::new(Arc::clone(&rules), seed))
        .find(|g| g.hash() == fresh.hash())
        .expect("a seed whose decision state equals seed 1's");
    differ(&fresh, &other, "seed");
    // (4) the current piece's position
    let mut moved = fresh.clone();
    let mut s = moved.current().unwrap();
    s.x -= 1;
    moved.move_current(s);
    differ(&fresh, &moved, "position");
    // (5) the ruleset
    let mut r = (*rules).clone();
    let c = r.garbage.messiness_change;
    r.garbage.messiness_change = if c > 0.5 { c - 0.25 } else { c + 0.25 };
    let changed = Game::new(Arc::new(r), 1);
    differ(&fresh, &changed, "rules");
}
