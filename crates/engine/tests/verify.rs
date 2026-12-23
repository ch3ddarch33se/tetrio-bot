//! Rule details the other test files leave open (found by mutation testing), and
//! differential fuzzes of `GarbageQueue` / `Game` against an independent port of the TETR.IO client's attack
//! manager (AddPendingGarbage, IncomingAttackHit, FightLines, Offence, TakeAllDamage, column reroll, AutoRound).

use std::sync::Arc;

use tb_engine::attack::{resolve, Clear, ComboState};
use tb_engine::game::Game;
use tb_engine::garbage::GarbageQueue;
use tb_engine::movement::{detect_spin, drop_to_floor};
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::{
    AllClear, Board, KickSet, Piece, PieceState, Ramp, Rounding, RuleConfig, Spin, SpinRule,
};

/// Board (10 wide, 20 high) with exactly the given cells occupied.
fn board_with(cells: &[(usize, usize)]) -> Board {
    let top = cells.iter().map(|c| c.1).max().unwrap_or(0) + 1;
    let rows: Vec<String> = (0..top)
        .rev()
        .map(|y| {
            (0..10)
                .map(|x| if cells.contains(&(x, y)) { '#' } else { '.' })
                .collect()
        })
        .collect();
    let refs: Vec<&str> = rows.iter().map(|s| s.as_str()).collect();
    Board::from_strings(&refs)
}

fn rules_with(spins: SpinRule) -> RuleConfig {
    RuleConfig {
        spins,
        ..RuleConfig::default()
    }
}

/// src: triangle.js v4.2.8 engine/index.ts #detectSpin — for `all` / `all-mini` the T result comes from the corner
/// rule alone ("none" is a truthy string), while the "+" rules and T-spins+ add an immobility mini.
#[test]
fn immobile_t_without_corners() {
    // SRS T, rotation 0 (flat side down): cells (1,0) (0,1) (1,1) (2,1) in the matrix (y down).
    assert_eq!(
        *cells(KickSet::SrsPlus, Piece::T, 0),
        [(1, 0), (0, -1), (1, -1), (2, -1)]
    );
    let s = PieceState {
        piece: Piece::T,
        rot: 0,
        x: 3,
        y: 5,
    };
    // Board cells: (4,5) (3,4) (4,4) (5,4). Block every direction without touching a corner
    // ((3,5) (5,5) (3,3) (5,3)): up (4,6), left (2,4), right (6,4), down (4,3).
    let b = board_with(&[(4, 6), (2, 4), (6, 4), (4, 3)]);
    for (rule, want) in [
        (SpinRule::None, Spin::None),
        (SpinRule::TSpins, Spin::None),
        (SpinRule::TSpinsPlus, Spin::Mini),
        (SpinRule::All, Spin::None),
        (SpinRule::AllMini, Spin::None),
        (SpinRule::AllPlus, Spin::Mini),
        (SpinRule::AllMiniPlus, Spin::Mini),
        (SpinRule::MiniOnly, Spin::Mini),
        (SpinRule::Handheld, Spin::None),
        (SpinRule::Stupid, Spin::Full),
    ] {
        assert_eq!(
            detect_spin(&b, &rules_with(rule), s, false),
            want,
            "{rule:?}"
        );
    }
}

/// src: triangle.js v4.2.8 engine/index.ts #detectSpinFromCorners — a piece that can still move down is never a
/// corner spin, even with three corners occupied.
#[test]
fn airborne_three_corner_t_is_not_a_spin() {
    // SRS T rotation 1 (pointing right): matrix cells (1,0) (1,1) (2,1) (1,2).
    let mut cs = cells(KickSet::SrsPlus, Piece::T, 1).to_vec();
    cs.sort();
    assert_eq!(cs, [(1, -2), (1, -1), (1, 0), (2, -1)]);
    let s = PieceState {
        piece: Piece::T,
        rot: 1,
        x: 3,
        y: 10,
    };
    // Corners (3,10) (5,10) (5,8) (3,8); occupy three of them, leaving (5,8) and everything below open.
    let air = board_with(&[(3, 10), (5, 10), (3, 8)]);
    for rule in SpinRule::ALL {
        assert_eq!(
            detect_spin(&air, &rules_with(rule), s, false),
            Spin::None,
            "{rule:?}"
        );
        assert_eq!(
            detect_spin(&air, &rules_with(rule), s, true),
            Spin::None,
            "{rule:?} fin"
        );
    }
    // Control: with (5,8) filled the piece is grounded and four corners make a full T-spin.
    let grounded = board_with(&[(3, 10), (5, 10), (3, 8), (5, 8)]);
    assert_eq!(
        detect_spin(&grounded, &rules_with(SpinRule::TSpins), s, false),
        Spin::Full
    );
}

/// The special bonus is added after rounding the multiplied attack: round(4 × 2) + 1 = 9, not (4 + 1) × 2.
// src: TETR.IO client AnnounceLines (`A = AutoRound(h × garbagemultiplier)`, then `+1`; NOTES.md §2.3)
#[test]
fn special_bonus_is_not_multiplied() {
    let r = preset("tetra-league-s2").unwrap();
    let mut st = ComboState::default();
    let clear = Clear {
        piece: Piece::I,
        lines: 4,
        spin: Spin::None,
        pc: false,
        garbage_cleared: 4,
    };
    let mut floor = |x: f64| x.floor() as u16;
    let ev = resolve(&r, &mut st, &mut 0.0, &clear, 2.0, 0, &mut floor);
    assert_eq!(ev.chunks.amounts().as_slice(), [9]);
}

const FULL: u32 = 0x3ff;

/// Rows (bottom-up bitmasks) that the piece at `s` completes, with its cells left open.
fn rows_completed_by(g: &Game, s: PieceState, lines: usize) -> Board {
    let mut rows = vec![FULL; lines];
    for &(dx, dy) in cells(g.rules().kickset, s.piece, s.rot) {
        let y = (s.y + dy) as usize;
        if y < lines {
            rows[y] &= !(1 << (s.x + dx));
        }
    }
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

/// The current piece as a vertical-ish state resting at the bottom-left, spanning at least two rows.
fn bottom_left_state(g: &Game) -> PieceState {
    let p = g.current().unwrap().piece;
    let k = g.rules().kickset;
    let rot = (0..4)
        .find(|&r| {
            let ys: Vec<i8> = cells(k, p, r).iter().map(|c| c.1).collect();
            ys.iter().max().unwrap() - ys.iter().min().unwrap() >= 1
        })
        .unwrap();
    let cs = cells(k, p, rot);
    PieceState {
        piece: p,
        rot,
        x: -cs.iter().map(|c| c.0).min().unwrap(),
        y: -cs.iter().map(|c| c.1).min().unwrap(),
    }
}

/// Places `n` pieces without clearing or attacking (board reset after each).
fn place_quietly(g: &mut Game, n: u32) {
    for _ in 0..n {
        let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
        g.lock(s, Spin::None, 1, true);
        g.set_board(Board::new(10, 20));
    }
}

/// The opener-phase test counts the placed piece itself: with opener phase 14 the 14th piece still cancels
/// double, the 15th does not.
// src: TETR.IO client ClearLines (`piecesplaced++` before AnnounceLines) and FightLines
// (`piecesplaced <= openerphase`; NOTES.md §2.4)
#[test]
fn opener_phase_boundary_in_game() {
    let r = Arc::new(preset("tetra-league-s2").unwrap());
    for (placed_before, pending_after) in [(13, 8), (14, 9)] {
        let mut g = Game::new(Arc::clone(&r), 5);
        place_quietly(&mut g, placed_before);
        assert_eq!(g.pieces(), placed_before);
        g.receive_garbage(10, 1, 0);
        let s = bottom_left_state(&g);
        let mut b = rows_completed_by(&g, s, 2);
        b.place(cells(r.kickset, Piece::O, 0), 8, 5); // keeps the board non-empty (no all clear)
        g.set_board(b);
        let res = g.lock(s, Spin::None, 1, true);
        assert_eq!(
            (res.lines, res.raw_attack.amounts().as_slice()),
            (2, &[1][..])
        );
        assert_eq!(
            g.pending_garbage(),
            pending_after,
            "{placed_before} placed before"
        );
    }
}

/// Every chunk goes through its own cancel call, so the queue's "sent" (opener-phase test) counts all of them
/// (triangle.js stops at the first chunk with a remainder and sends the rest unrecorded).
// src: TETR.IO client AnnounceLines / AnnounceClear (one FightLines per chunk) and Offence
// (`stats.garbage.sent += n`; NOTES.md §2.3)
#[test]
fn every_chunk_counts_as_sent_in_the_queue() {
    let r = Arc::new(RuleConfig {
        all_clear: Some(AllClear {
            garbage: 10.0,
            ..AllClear::default()
        }),
        ..preset("custom").unwrap()
    });
    // A first piece that can clear two rows on its own (not I).
    let mut g = (1..)
        .map(|seed| Game::new(Arc::clone(&r), seed))
        .find(|g| g.current().unwrap().piece != Piece::I)
        .unwrap();
    let s = bottom_left_state(&g);
    g.set_board(rows_completed_by(&g, s, 2));
    let res = g.lock(s, Spin::None, 1, true);
    assert!(res.pc);
    assert_eq!(res.raw_attack.amounts().as_slice(), [1, 10]); // double + all clear
    assert_eq!(res.sent.as_slice(), [1, 10]);
    assert_eq!(g.garbage().sent(), 11);
    assert_eq!(g.sent_total(), 11);
}

// ---------------------------------------------------------------------------------------------------------------
// Differential fuzzes against an independent port of the TETR.IO client's attack manager (tetrio.js 2026-12:
// AddPendingGarbage, IncomingAttackHit, FightLines, Offence, TakeAllDamage, column reroll a(), AutoRound; NOTES.md
// §2.4) for `phase` 0 and no queue mode (those are scenario-tested in garbage.rs). The RNG is re-implemented
// here with u64 arithmetic.

struct RefRng(u64);

impl RefRng {
    fn new(seed: u32) -> Self {
        let mut v = seed as u64 % 2147483647;
        if v == 0 {
            v += 2147483646;
        }
        RefRng(v)
    }
    fn next_float(&mut self) -> f64 {
        self.0 = self.0 * 16807 % 2147483647;
        (self.0 - 1) as f64 / 2147483646.0
    }
}

#[derive(Clone, Copy)]
struct Cfg {
    width: i64,
    hole: i64,
    change: f64,
    within: f64,
    nosame: bool,
    timeout: i64,
    center: bool,
    absolute: i64,
    speed: i64,
    opener: i64,
    rng_round: bool,
    receive_mult: f64,
    cancel_mult: f64,
}

struct Seg {
    hit: Option<i64>,
    amount: i64,
    id: u32,
    shielded: bool,
    active: bool,
}

struct RefQueue {
    o: Cfg,
    segs: Vec<Seg>,
    /// Frame the timers have been processed up to.
    now: i64,
    next_id: u32,
    last_tank_time: i64,
    last_column: Option<i64>,
    has_changed_column: bool,
    rng: RefRng,
    sent: i64,
}

impl RefQueue {
    fn new(o: Cfg, seed: u32) -> Self {
        RefQueue {
            o,
            segs: Vec::new(),
            now: 0,
            next_id: 0,
            last_tank_time: 0,
            last_column: None,
            has_changed_column: false,
            rng: RefRng::new(seed),
            sent: 0,
        }
    }

    fn pending(&self) -> i64 {
        self.segs
            .iter()
            .filter(|s| !s.shielded)
            .map(|s| s.amount)
            .sum()
    }

    // AutoRound
    fn round(&mut self, x: f64) -> i64 {
        let f = x.floor();
        if !self.o.rng_round || f == x {
            return f as i64;
        }
        f as i64 + (self.rng.next_float() < x - f) as i64
    }

    // AddPendingGarbage
    fn receive(&mut self, amount: i64, confirm: Option<i64>) -> Option<u32> {
        let mut amt = self.round(amount as f64 * self.o.receive_mult);
        let mut shielded = false;
        if self.o.absolute > 0 {
            let total: i64 = self.segs.iter().map(|s| s.amount).sum();
            if self.o.absolute <= total {
                shielded = true;
            } else if amt + total > self.o.absolute {
                amt = self.o.absolute - total;
            }
        }
        if amt <= 0 {
            return None;
        }
        self.next_id += 1;
        self.segs.push(Seg {
            hit: confirm.map(|c| c + self.o.speed),
            amount: amt,
            id: self.next_id,
            shielded,
            active: false,
        });
        Some(self.next_id)
    }

    // IncomingAttack
    fn confirm(&mut self, id: u32, frame: i64) -> bool {
        let speed = self.o.speed;
        match self.segs.iter_mut().find(|s| s.id == id) {
            Some(s) => {
                s.hit = Some(frame + speed);
                true
            }
            None => false,
        }
    }

    // IncomingAttackHit for every travel that ended by frame `t` (timers only run when time moves on)
    fn advance(&mut self, t: i64) {
        if t <= self.now {
            return;
        }
        self.now = t;
        self.segs
            .retain(|s| !(s.shielded && s.hit.is_some_and(|h| h <= t)));
        for s in &mut self.segs {
            if s.hit.is_some_and(|h| h <= t) {
                s.active = true;
            }
        }
    }

    fn reroll_column(&mut self) -> i64 {
        let column_width = (self.o.width - (self.o.hole - 1)).max(0);
        let cb = if self.o.center {
            (self.o.width as f64 / 5.0).round() // Math.round on a positive non-half value
        } else {
            0.0
        } as i64;
        let col = match self.last_column {
            Some(last) if self.o.nosame => {
                let mut c = cb
                    + (self.rng.next_float() * (column_width - 1 - 2 * cb) as f64).floor() as i64;
                if c >= last {
                    c += 1;
                }
                c
            }
            _ => cb + (self.rng.next_float() * (column_width - 2 * cb) as f64).floor() as i64,
        };
        self.last_column = Some(col);
        col
    }

    fn exhausted(&mut self) {
        if self.rng.next_float() < self.o.change {
            self.reroll_column();
            self.has_changed_column = true;
        }
    }

    // FightLines (no target bonus) + Offence; returns (sent, cancelled)
    fn fight(&mut self, n: i64, pieces: i64) -> (i64, i64) {
        let mut n = n;
        let mut i = self.round(self.o.cancel_mult * n as f64 - n as f64);
        if pieces <= self.o.opener && self.pending() >= self.sent {
            i += n;
        }
        let mut cancelled = 0;
        while (n > 0 || i > 0) && !self.segs.is_empty() {
            self.segs[0].amount -= 1;
            if self.segs[0].amount == 0 {
                self.segs.remove(0);
                self.exhausted();
            }
            if n > 0 {
                n -= 1;
            } else {
                i -= 1;
            }
            cancelled += 1;
        }
        if n >= 1 {
            self.sent += n;
            (n, cancelled)
        } else {
            (0, cancelled)
        }
    }

    // TakeAllDamage; returns (column, id) per line
    fn tank(&mut self, frame: i64, cap: i64) -> Vec<(i64, u32)> {
        let mut res = Vec::new();
        if !self.has_changed_column
            && self.o.timeout != 0
            && frame >= self.last_tank_time + self.o.timeout
        {
            self.reroll_column();
            self.has_changed_column = true;
        }
        let (ready, rest): (Vec<Seg>, Vec<Seg>) = std::mem::take(&mut self.segs)
            .into_iter()
            .partition(|s| s.active);
        self.segs = ready;
        let mut i = 0;
        while i < cap && !self.segs.is_empty() {
            self.segs[0].amount -= 1;
            let mut col = self.last_column;
            if (col.is_none() || self.rng.next_float() < self.o.within) && !self.has_changed_column
            {
                col = Some(self.reroll_column());
                self.has_changed_column = true;
            }
            res.push((col.unwrap(), self.segs[0].id));
            self.has_changed_column = false;
            if self.segs[0].amount <= 0 {
                self.segs.remove(0);
                self.exhausted();
            }
            i += 1;
        }
        self.segs.extend(rest);
        if !res.is_empty() {
            self.last_tank_time = frame;
        }
        res
    }
}

/// Small deterministic generator for the fuzz itself (independent of both queues).
struct Fuzz(u64);

impl Fuzz {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, v: &[T]) -> T {
        v[self.below(v.len() as u64) as usize]
    }
}

fn random_cfg(fz: &mut Fuzz, widths: &[i64]) -> Cfg {
    let width = fz.pick(widths);
    Cfg {
        width,
        hole: if width >= 6 {
            fz.pick(&[1, 1, 2, 3])
        } else {
            1
        },
        change: fz.pick(&[0.0, 0.25, 0.7, 1.0]),
        within: fz.pick(&[0.0, 0.3, 1.0]),
        nosame: fz.below(2) == 0,
        timeout: fz.pick(&[0, 0, 20, 45]),
        center: fz.below(3) == 0 && width >= 6,
        absolute: fz.pick(&[0, 0, 12]),
        speed: fz.pick(&[1, 20]),
        opener: fz.pick(&[0, 6, 14]),
        rng_round: fz.below(2) == 0,
        receive_mult: fz.pick(&[1.0, 1.0, 2.0, 1.5]),
        cancel_mult: fz.pick(&[1.0, 1.0, 2.0, 1.25]),
    }
}

fn rules_for(o: &Cfg) -> RuleConfig {
    let mut r = RuleConfig {
        board_width: o.width as u8,
        ..RuleConfig::default()
    };
    let g = &mut r.garbage;
    g.hole_size = o.hole as u8;
    g.messiness_change = o.change;
    g.messiness_inner = o.within;
    g.messiness_nosame = o.nosame;
    g.messiness_timeout = o.timeout as u32;
    g.messiness_center = o.center;
    g.absolute_cap = o.absolute as u16;
    g.speed = o.speed as u16;
    g.opener_phase = o.opener as u16;
    g.receive_multiplier = o.receive_mult;
    g.cancel_multiplier = o.cancel_mult;
    g.rounding = if o.rng_round {
        Rounding::Rng
    } else {
        Rounding::Down
    };
    assert!(r.validate().is_ok());
    r
}

/// Receive (confirmed or in flight), confirm, fight, offence and AutoRound on a standalone queue.
#[test]
fn garbage_queue_matches_an_independent_port_of_the_client() {
    let mut fz = Fuzz(0x9e37_79b9_7f4a_7c15);
    let mut fights = 0usize;
    for case in 0..400u32 {
        let o = random_cfg(&mut fz, &[4, 6, 7, 8, 9, 10, 10, 10, 13, 14, 24]);
        let r = rules_for(&o);
        let seed = 1 + case * 7919;
        let mut q = GarbageQueue::new(&r, seed);
        let mut rf = RefQueue::new(o, seed);
        let (mut frame, mut pieces, mut in_flight) = (0i64, 0i64, Vec::new());
        let b = Board::new(o.width as u8, 20);
        for step in 0..120 {
            frame += fz.below(16) as i64;
            match fz.below(6) {
                0 | 1 => {
                    let amount = fz.below(7) as u16;
                    let confirm = (fz.below(3) != 0).then_some(frame);
                    let id = q.receive(amount, 0, confirm.map(|c| c as u32));
                    assert_eq!(id, rf.receive(amount as i64, confirm));
                    if let (Some(id), None) = (id, confirm) {
                        in_flight.push(id);
                    }
                }
                2 if !in_flight.is_empty() => {
                    let id = in_flight.swap_remove(fz.below(in_flight.len() as u64) as usize);
                    assert_eq!(q.confirm(id, frame as u32), rf.confirm(id, frame));
                }
                2 | 3 => {
                    let amount = fz.below(6) as i64;
                    pieces += 1;
                    let f = q.fight(amount as u16, pieces as u32, 0.0, 1.0, frame as u32, &b);
                    assert_eq!(
                        (f.sent as i64, f.cancelled as i64),
                        rf.fight(amount, pieces),
                        "case {case} step {step}"
                    );
                    fights += 1;
                }
                4 => {
                    let n = fz.below(4) as i64;
                    assert_eq!(q.offence(n as u16) as i64, if n >= 1 { n } else { 0 });
                    rf.sent += if n >= 1 { n } else { 0 };
                }
                _ => {
                    let x = fz.below(400) as f64 / 37.0;
                    assert_eq!(q.round(x) as i64, rf.round(x));
                }
            }
            let got: Vec<(i64, bool)> = q
                .segments()
                .iter()
                .map(|s| (s.amount as i64, s.shielded))
                .collect();
            let want: Vec<(i64, bool)> = rf.segs.iter().map(|s| (s.amount, s.shielded)).collect();
            assert_eq!(got, want, "case {case} step {step}");
            assert_eq!(q.sent() as i64, rf.sent);
            assert_eq!(q.pending() as i64, rf.pending());
            assert_eq!(q.last_column().map(|c| c as i64), rf.last_column);
        }
    }
    assert!(fights > 10000, "{fights}");
}

/// Receives at random (also past) frames, confirms, and no-line locks (hard and soft) through `Game`: travel
/// ends, shield removal, tank order, cap, columns and the timeout reroll.
#[test]
fn game_tanks_match_an_independent_port_of_the_client() {
    let mut fz = Fuzz(0x2545_f491_4f6c_dd1d);
    let mut checked_lines = 0usize;
    for case in 0..300u32 {
        // width >= 6: a piece dropped on the empty board never completes a row
        let o = random_cfg(&mut fz, &[6, 7, 8, 9, 10, 10, 10, 13, 14, 24]);
        let cap = fz.pick(&[1i64, 3, 8, 15]); // (15 rows still leave room for the next spawn)
        let mut r = rules_for(&o);
        r.garbage.cap = Ramp::constant(cap as f64);
        let seed = 1 + case * 104_729;
        let mut g = Game::new(Arc::new(r), seed);
        let mut rf = RefQueue::new(o, seed);
        let (mut frame, mut in_flight) = (0i64, Vec::new());
        let empty = Board::new(o.width as u8, 20);
        for step in 0..120 {
            frame += fz.below(12) as i64;
            match fz.below(4) {
                0 => {
                    let amount = fz.below(7) as u16;
                    let at = (frame - fz.below(30) as i64).max(0);
                    let id = g.receive_garbage(amount, 0, at as u32);
                    assert_eq!(id, rf.receive(amount as i64, Some(at)));
                }
                1 if fz.below(2) == 0 => {
                    let amount = fz.below(5) as u16;
                    let id = g.receive_unconfirmed(amount, 0);
                    assert_eq!(id, rf.receive(amount as i64, None));
                    in_flight.extend(id);
                }
                1 if !in_flight.is_empty() => {
                    let id = in_flight.swap_remove(fz.below(in_flight.len() as u64) as usize);
                    assert_eq!(g.confirm_garbage(id, frame as u32), rf.confirm(id, frame));
                }
                _ => {
                    let hard = fz.below(3) != 0;
                    g.set_board(empty.clone());
                    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
                    let res = g.lock(s, Spin::None, frame as u32, hard);
                    rf.advance(if hard { frame } else { frame - 1 });
                    let want = rf.tank(frame, cap);
                    let got: Vec<(i64, u32)> =
                        res.tanked.iter().map(|l| (l.column as i64, l.id)).collect();
                    assert_eq!(got, want, "case {case} step {step}");
                    checked_lines += got.len();
                }
            }
            let got: Vec<(i64, bool)> = g
                .garbage()
                .segments()
                .iter()
                .map(|s| (s.amount as i64, s.shielded))
                .collect();
            let want: Vec<(i64, bool)> = rf.segs.iter().map(|s| (s.amount, s.shielded)).collect();
            assert_eq!(got, want, "case {case} step {step}");
        }
    }
    assert!(checked_lines > 5000, "{checked_lines}");
}
