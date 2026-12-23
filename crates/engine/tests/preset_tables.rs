//! Attack / B2B / surge / combo / all-clear / cancelling tables run through each shipped preset that tests/attack.rs
//! (custom, tetra-league-s2, tetra-league-s1) does not cover: classic, enforced-delays, arcade, 4wide,
//! quickplay-legacy, royale, quick-play, 40l, blitz, zen. Expected values are derived by hand from the preset's
//! rule values and the client's formulas (AnnounceLines / AnnounceClear, `constants.garbage`, FightLines /
//! Offence), never from the engine: base clears 0/1/2/4, spins 2/4/6, minis 0/1/2; B2B flat +1 (chaining
//! `floor(1 + ln1p(0.8b)) + …`); combo "multiplier" `×(1 + 0.25c)` then `max(ln1p(1.25c), ·)` from combo 2,
//! "classic guideline" `+[0,1,1,2,2,3,3,4,4,4,5][c − 1]`, "none" never counts; surge `floor((btb − at + base) ·
//! m)` in parts `[round(n/3), round(n/3), rest]`, zero parts skipped; all clear `allclear_b2b` with dupes / sends.

use std::sync::Arc;

use tb_engine::attack::{resolve, AttackSink, Chunk, ChunkKind, Clear, ComboState};
use tb_engine::game::{Game, LockResult};
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::{Board, Piece, PieceState, RuleConfig, Spin};

/// Floors like "down" rounding and records every value rounded and every chunk with the bonus in effect.
#[derive(Default)]
struct Recorder {
    rounded: Vec<f64>,
    chunks: Vec<(ChunkKind, u16, f64)>,
}

impl AttackSink for Recorder {
    fn round(&mut self, x: f64) -> u16 {
        self.rounded.push(x);
        x.floor() as u16
    }

    fn dispatch(&mut self, chunk: Chunk, garbage_bonus: f64) {
        self.chunks.push((chunk.kind, chunk.amount, garbage_bonus));
    }
}

fn st(b2b: i16, combo: i16) -> ComboState {
    ComboState {
        b2b,
        combo,
        blighted: false,
    }
}

fn clear(piece: Piece, lines: u8, spin: Spin) -> Clear {
    Clear {
        piece,
        lines,
        spin,
        pc: false,
        garbage_cleared: 0,
    }
}

fn pc(piece: Piece, lines: u8) -> Clear {
    Clear {
        pc: true,
        ..clear(piece, lines, Spin::None)
    }
}

use ChunkKind::{AllClear as A, Main as M, Surge as S};

/// One lock through `resolve`: the values rounded (main attack, all clear) within 1e-9, the dispatched chunks,
/// and the counters after it.
#[allow(clippy::too_many_arguments)]
fn check(
    r: &RuleConfig,
    s: &mut ComboState,
    c: Clear,
    multiplier: f64,
    enemies: u8,
    rounded: &[f64],
    chunks: &[(ChunkKind, u16)],
    after: (i16, i16),
) -> Recorder {
    let mut rec = Recorder::default();
    let mut bonus = 0.0;
    resolve(r, s, &mut bonus, &c, multiplier, enemies, &mut rec);
    let ctx = format!("{} {c:?}", r.name);
    assert_eq!(rec.rounded.len(), rounded.len(), "{ctx}: {:?}", rec.rounded);
    for (got, want) in rec.rounded.iter().zip(rounded) {
        assert!(
            (got - want).abs() < 1e-9,
            "{ctx}: {:?} vs {rounded:?}",
            rec.rounded
        );
    }
    let got: Vec<(ChunkKind, u16)> = rec.chunks.iter().map(|&(k, a, _)| (k, a)).collect();
    assert_eq!(got, chunks, "{ctx}");
    assert_eq!((s.b2b, s.combo), after, "{ctx}");
    rec
}

fn rules(name: &str) -> RuleConfig {
    preset(name).unwrap()
}

/// Locks the current piece at the bottom-left so that it completes `lines` rows (the rest of those rows filled; one
/// block above at the right edge keeps it from being an all clear), as a hard drop when the rules allow it.
fn clear_lines(g: &mut Game, lines: usize, frame: u32) -> LockResult {
    let (w, h) = (g.board().width(), g.board().height());
    let full = (1u32 << w) - 1;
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
    let mut b = Board::new(w as u8, h as u8);
    for y in 0..lines {
        let own = cs
            .iter()
            .filter(|c| (s.y + c.1) as usize == y)
            .fold(0, |m, c| m | 1u32 << (s.x + c.0));
        b.set_row(y, full & !own, false);
    }
    b.set_row(lines + 4, 1 << (w - 1), false);
    g.set_board(b);
    let hard = g.rules().allow_hard_drop;
    g.lock(s, Spin::None, frame, hard)
}

fn game(r: &RuleConfig) -> Game {
    Game::new(Arc::new(r.clone()), 1)
}

// classic: combo table "none", no B2B charging, no all clear, flat B2B +1, blocking "none" (Offence: never cancels,
// tanks on every lock).
#[test]
fn classic() {
    let r = rules("classic");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::O, 2, Spin::None),
        1.0,
        0,
        &[1.0],
        &[(M, 1)],
        (-1, -1),
    );
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[4.0],
        &[(M, 4)],
        (0, -1),
    );
    // B2B flat +1 and no combo bonus (the counter never moves)
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[5.0],
        &[(M, 5)],
        (1, -1),
    );
    // a single breaks the chain: no surge
    let ev = check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[0.0],
        &[(M, 0)],
        (-1, -1),
    );
    assert!(ev.chunks.iter().all(|c| c.0 != S));
    check(
        &r,
        &mut s,
        clear(Piece::I, 3, Spin::None),
        1.0,
        0,
        &[2.0],
        &[(M, 2)],
        (-1, -1),
    );
    // no all-clear bonus
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[4.0],
        &[(M, 4)],
        (0, -1),
    );

    // blocking "none": 3 pending are not cancelled by the double (1 sent), and they tank at the next spawn
    let mut g = game(&r);
    g.receive_garbage(3, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!((res.cancelled, res.sent.as_slice()), (0, &[1u16][..]));
    assert_eq!(g.pending_garbage(), 3);
    g.advance_to(30 + res.spawn_delay);
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (0, 3));
}

// enforced-delays: classic guideline combo table, T-spins, no charging, all clear 10 lines with allclear_b2b 0,
// limited blocking (cancels, never blocks entry), no opener phase.
#[test]
fn enforced_delays() {
    let r = rules("enforced-delays");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[4.0],
        &[(M, 4)],
        (0, 0),
    );
    // TST 6 + B2B 1; combo 1 adds table[0] = 0
    check(
        &r,
        &mut s,
        clear(Piece::T, 3, Spin::Full),
        1.0,
        0,
        &[7.0],
        &[(M, 7)],
        (1, 1),
    );
    // single 0 + table[1] = 1; the chain breaks without surge
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[1.0],
        &[(M, 1)],
        (-1, 2),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 2, Spin::None),
        1.0,
        0,
        &[2.0],
        &[(M, 2)],
        (-1, 3),
    );
    check(
        &r,
        &mut s,
        clear(Piece::L, 2, Spin::None),
        1.0,
        0,
        &[3.0],
        &[(M, 3)],
        (-1, 4),
    );
    // quad all clear: 4 + table[4] = 2; B2B +1 (allclear_b2b 0), no bonus at btb 1; all clear 10
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[6.0, 10.0],
        &[(M, 6), (A, 10)],
        (0, 5),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 0, Spin::None),
        1.0,
        0,
        &[0.0],
        &[],
        (0, -1),
    );

    // limited blocking: 6 pending, the double cancels 1, the other 5 tank at the next spawn
    let mut g = game(&r);
    g.receive_garbage(6, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!((res.cancelled, res.sent.total()), (1, 0));
    assert_eq!(g.pending_garbage(), 5);
    g.advance_to(30 + res.spawn_delay);
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (0, 5));
}

// arcade: T-spins, combo "multiplier", no charging, all clear 10 / allclear_b2b 0, combo blocking, no opener phase.
#[test]
fn arcade() {
    let r = rules("arcade");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 1, Spin::Full),
        1.0,
        0,
        &[2.0],
        &[(M, 2)],
        (0, 0),
    );
    // TSD 4 + 1, × 1.25
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[6.25],
        &[(M, 6)],
        (1, 1),
    );
    // single at combo 2: max(ln1p(2.5), 0)
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[3.5f64.ln()],
        &[(M, 1)],
        (-1, 2),
    );
    // quad all clear at combo 3: 4 × 1.75; all clear 10
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[7.0, 10.0],
        &[(M, 7), (A, 10)],
        (0, 3),
    );

    // combo blocking: 3 pending, the double cancels 1; the clear blocks entry, 2 stay pending
    let mut g = game(&r);
    g.receive_garbage(3, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!((res.cancelled, res.sent.total()), (1, 0));
    g.advance_to(30 + res.spawn_delay);
    assert_eq!((g.pending_garbage(), g.board().garbage_rows()), (2, 0));
}

// 4wide: handheld (non-T spins halved), all clear 5 / allclear_b2b 1 (sends, no dupes), no charging, no opener.
#[test]
fn four_wide() {
    let r = rules("4wide");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::S, 2, Spin::Full),
        1.0,
        0,
        &[2.0],
        &[(M, 2)],
        (0, 0),
    );
    // the T is not halved: 4 + 1, × 1.25
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[6.25],
        &[(M, 6)],
        (1, 1),
    );
    // double all clear: a = max(1, 1 − 1) = 1 ⇒ btb 3, sends ⇒ +1: (1 + 1) × 1.5 = 3; all clear 5
    check(
        &r,
        &mut s,
        pc(Piece::I, 2),
        1.0,
        0,
        &[3.0, 5.0],
        &[(M, 3), (A, 5)],
        (2, 2),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[4.75f64.ln()],
        &[(M, 1)],
        (-1, 3),
    );

    let mut g = game(&r);
    assert_eq!(g.board().width(), 4);
    g.receive_garbage(3, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!(
        (res.cancelled, res.sent.total(), g.pending_garbage()),
        (1, 0, 2)
    );
}

// quickplay-legacy: B2B chaining, T-spins, no charging, garbage cap 4 + 0.033/s up to 10, no opener phase.
#[test]
fn quickplay_legacy() {
    let r = rules("quickplay-legacy");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[4.0],
        &[(M, 4)],
        (0, 0),
    );
    // chain bonus at b2b 1: floor(1 + ln 1.8) = 1
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[6.25],
        &[(M, 6)],
        (1, 1),
    );
    // b2b 2: floor(1 + ln 2.6) + (1 + frac(ln 2.6)) / 3 = 1 + 1.955511 / 3; (4 + 1.651837) × 1.5
    let chain2 = 1.0 + (1.0 + 2.6f64.ln().fract()) / 3.0;
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[(4.0 + chain2) * 1.5],
        &[(M, 8)],
        (2, 2),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[4.75f64.ln()],
        &[(M, 1)],
        (-1, 3),
    );

    let mut g = game(&r);
    assert_eq!(g.garbage_cap(), 4);
    g.advance_to(3600); // 4 + 0.033 · 60 = 5.98
    assert_eq!(g.garbage_cap(), 5);
    g.advance_to(60000);
    assert_eq!(g.garbage_cap(), 10);
    let mut g = game(&r);
    g.receive_garbage(3, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!(
        (res.cancelled, res.sent.total(), g.pending_garbage()),
        (1, 0, 2)
    );
}

// royale: classic guideline combo, charging {4, 3}, all clear 5 / 1, special bonus, attack cap 20, defensive
// target bonus (cancel-only, stored as `e × multiplier` before the main chunk), opener phase 14.
#[test]
fn royale() {
    let r = rules("royale");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        3,
        &[4.0],
        &[(M, 4)],
        (0, 0),
    );
    // TST 6 + 1, combo table[0] = 0, special +1 after rounding (garbage cleared)
    let tst = Clear {
        garbage_cleared: 1,
        ..clear(Piece::T, 3, Spin::Full)
    };
    check(&r, &mut s, tst, 1.0, 1, &[7.0], &[(M, 8)], (1, 1));
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[6.0],
        &[(M, 6)],
        (2, 2),
    );
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[6.0],
        &[(M, 6)],
        (3, 3),
    );
    check(
        &r,
        &mut s,
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[7.0],
        &[(M, 7)],
        (4, 4),
    );
    // btb 5 broken: surge 5 − 4 + 3 = 4 → [1, 1, 2] with the old bonus (0); the double 1 + table[4] = 2 with the new
    // bonus (2 targeting players: 1)
    let rec = check(
        &r,
        &mut s,
        clear(Piece::O, 2, Spin::None),
        1.0,
        2,
        &[3.0],
        &[(S, 1), (S, 1), (S, 2), (M, 3)],
        (-1, 5),
    );
    let bonuses: Vec<f64> = rec.chunks.iter().map(|c| c.2).collect();
    assert_eq!(bonuses, [0.0, 0.0, 0.0, 1.0]);
    // attack cap 20 after the special bonus: (6 + 1 + table[9] = 4) × 2 = 22, + 1 = 23 → 20
    let mut s = st(10, 9);
    check(&r, &mut s, tst, 2.0, 0, &[22.0], &[(M, 20)], (11, 10));
    // quad all clear: a = max(1, 2 − 1) = 1, no bonus at btb 1; all clear 5
    check(
        &r,
        &mut ComboState::default(),
        pc(Piece::I, 4),
        1.0,
        0,
        &[4.0, 5.0],
        &[(M, 4), (A, 5)],
        (0, 0),
    );

    // cancelling: 10 pending, 3 players targeting (bonus 3); the double cancels n = 1, the bonus 3 and the opener
    // phase's n again (first piece, pending 10 >= sent 0): 5
    let mut g = game(&r);
    g.set_targeted_by(3);
    g.receive_garbage(10, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!(
        (res.cancelled, res.sent.total(), g.pending_garbage()),
        (5, 0, 5)
    );
}

// quick-play: charging {4, 0}, all clear 3 / allclear_b2b 2 without sends or dupes, combo "multiplier", the Quick
// Play single +1 (a non-spin single that starts a combo), no special bonus, opener phase 14.
#[test]
fn quick_play() {
    let r = rules("quick-play");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[1.0],
        &[(M, 1)],
        (-1, 0),
    );
    // a single that continues the combo: no +1
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[0.0],
        &[(M, 0)],
        (-1, 1),
    );
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Full),
        1.0,
        0,
        &[6.0],
        &[(M, 6)],
        (0, 2),
    );
    // btb 5 broken: surge 5 − 4 + 0 = 1 → parts [0, 0, 1]: one chunk
    let mut s = st(4, -1);
    check(
        &r,
        &mut s,
        clear(Piece::O, 2, Spin::None),
        1.0,
        0,
        &[1.0],
        &[(S, 1), (M, 1)],
        (-1, 0),
    );
    // quad all clear: a = max(2, 3 − 2) = 2 = allclear_b2b and no sends ⇒ no B2B bonus; all clear 3
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[4.0, 3.0],
        &[(M, 4), (A, 3)],
        (1, 0),
    );
    let mut s = st(1, -1);
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[4.0, 3.0],
        &[(M, 4), (A, 3)],
        (3, 0),
    );
    // a plain quad at btb 5 earns the flat +1
    check(
        &r,
        &mut st(3, -1),
        clear(Piece::I, 4, Spin::None),
        1.0,
        0,
        &[5.0],
        &[(M, 5)],
        (4, 0),
    );

    // cancelling: 4 pending; the double (1) cancels n and the opener phase's n again
    let mut g = game(&r);
    g.receive_garbage(4, 1, 0);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!(
        (res.cancelled, res.sent.total(), g.pending_garbage()),
        (2, 0, 2)
    );
}

/// Solo presets have no garbage (`hasgarbage` off): nothing is received, FightLines returns at once (no attack
/// stat), the chunks are still computed.
fn solo_has_no_garbage(r: &RuleConfig) {
    let mut g = game(r);
    assert_eq!(g.receive_garbage(4, 1, 0), None);
    let res = clear_lines(&mut g, 2, 30);
    assert_eq!(res.raw_attack.total(), 1);
    assert!(res.sent.as_slice().is_empty() && res.fights.as_slice().is_empty());
    assert_eq!((g.attack_total(), g.pending_garbage()), (0, 0));
}

// 40l: all-mini+, no charging, all clear 10 / allclear_b2b 0 with dupes and without sends, combo "multiplier".
#[test]
fn forty_lines() {
    let r = rules("40l");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 1, Spin::Mini),
        1.0,
        0,
        &[0.0],
        &[(M, 0)],
        (0, 0),
    );
    // mini double 1 + 1, × 1.25
    check(
        &r,
        &mut s,
        clear(Piece::T, 2, Spin::Mini),
        1.0,
        0,
        &[2.5],
        &[(M, 2)],
        (1, 1),
    );
    // quad all clear: a = 1 ≠ allclear_b2b 0 ⇒ the bonus counts: (4 + 1) × 1.5; all clear 10
    check(
        &r,
        &mut s,
        pc(Piece::I, 4),
        1.0,
        0,
        &[7.5, 10.0],
        &[(M, 7), (A, 10)],
        (2, 2),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 2, Spin::None),
        1.0,
        0,
        &[1.75],
        &[(M, 1)],
        (-1, 3),
    );
    solo_has_no_garbage(&r);
}

// blitz: T-spins, no charging, all clear 10 / 0 (dupes, no sends).
#[test]
fn blitz() {
    let r = rules("blitz");
    let mut s = ComboState::default();
    check(
        &r,
        &mut s,
        clear(Piece::T, 1, Spin::Full),
        1.0,
        0,
        &[2.0],
        &[(M, 2)],
        (0, 0),
    );
    check(
        &r,
        &mut s,
        clear(Piece::T, 1, Spin::Mini),
        1.0,
        0,
        &[1.25],
        &[(M, 1)],
        (1, 1),
    );
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[3.5f64.ln()],
        &[(M, 1)],
        (-1, 2),
    );
    // double all clear from btb 0: a = 0 = allclear_b2b, no sends: no B2B; all clear 10
    check(
        &r,
        &mut ComboState::default(),
        pc(Piece::O, 2),
        1.0,
        0,
        &[1.0, 10.0],
        &[(M, 1), (A, 10)],
        (-1, 0),
    );
    solo_has_no_garbage(&r);
}

// zen: all-mini+, charging {4, 3}, all clear 5 / 1 (sends, no dupes), special bonus.
#[test]
fn zen() {
    let r = rules("zen");
    let mut s = st(4, -1);
    check(
        &r,
        &mut s,
        clear(Piece::O, 1, Spin::None),
        1.0,
        0,
        &[0.0],
        &[(S, 1), (S, 1), (S, 2), (M, 0)],
        (-1, 0),
    );
    check(
        &r,
        &mut ComboState::default(),
        pc(Piece::I, 4),
        1.0,
        0,
        &[4.0, 5.0],
        &[(M, 4), (A, 5)],
        (0, 0),
    );
    let tsd = Clear {
        garbage_cleared: 1,
        ..clear(Piece::T, 2, Spin::Full)
    };
    // (4 + 1) × 1.25 = 6.25 → 6, + 1 special
    check(&r, &mut st(0, 0), tsd, 1.0, 0, &[6.25], &[(M, 7)], (1, 1));
    solo_has_no_garbage(&r);
}
