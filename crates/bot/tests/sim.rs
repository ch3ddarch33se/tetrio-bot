//! `Sim` details the differential test does not pin down: hole determinisation, meter merging, hold bookkeeping.
mod common;

use std::sync::Arc;

use tb_bot::sim::{Pending, MAX_INCOMING};
use tb_bot::{Incoming, Observation, Sim, State};
use tb_engine::config::{Ramp, RuleConfig};
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::{Board, Piece};

fn incoming(amounts: &[u16]) -> Vec<Incoming> {
    amounts
        .iter()
        .map(|&amount| Incoming::ready_at(amount, 0, 0))
        .collect()
}

fn obs_with(rules: &RuleConfig, board: Board, amounts: &[u16]) -> Observation {
    let mut o = Observation::from_game(&Game::new(Arc::new(rules.clone()), 1), 0, vec![]);
    o.board = board;
    o.incoming = incoming(amounts);
    o
}

#[test]
fn hole_columns_follow_messiness() {
    // No messiness: every line continues the hole of the newest garbage row.
    let mut rules = RuleConfig::default();
    rules.garbage.messiness_change = 0.0;
    rules.garbage.messiness_inner = 0.0;
    let mut board = Board::new(10, 20);
    board.insert_garbage(6, 1, 2);
    let sim = Sim::new(&rules, &obs_with(&rules, board.clone(), &[3, 4]), 30, 9);
    assert!(sim.holes.iter().all(|&h| h == 1 << 6));

    // A new column per attack, never the same one twice in a row, inside the centre band.
    rules.garbage.messiness_change = 1.0;
    rules.garbage.messiness_nosame = true;
    rules.garbage.messiness_center = true;
    let amounts = [2, 3, 1, 4, 2, 2, 3];
    for seed in 0..50 {
        let sim = Sim::new(&rules, &obs_with(&rules, board.clone(), &amounts), 30, seed);
        let cols: Vec<u32> = sim.holes.iter().map(|h| h.trailing_zeros()).collect();
        let mut k = 0;
        let mut prev = 6;
        for &a in &amounts {
            let c = cols[k];
            assert!(
                c != prev && (2..8).contains(&c),
                "seed {seed}: {:?}",
                &cols[..17]
            );
            assert!(cols[k..k + a as usize].iter().all(|&x| x == c));
            prev = c;
            k += a as usize;
        }
    }
}

#[test]
fn meter_entries_beyond_capacity_merge_where_it_is_exact() {
    // Ready frames 0, 10, …, 100; the first lock reads the meter at frame 35 or later, so the entries ready at 0, 10,
    // 20 and 30 are active at every lock and merge without changing anything. Travelling entries keep their own.
    let items: Vec<Incoming> = (0..MAX_INCOMING as u32 + 3)
        .map(|i| Incoming::ready_at(1 + i as u16, 10 * i, 0))
        .collect();
    let p = Pending::from_incoming(&items, 35, 0, 0);
    let v: Vec<_> = p.items().collect();
    assert_eq!(v.len(), MAX_INCOMING);
    assert_eq!(v[0], (1 + 2 + 3 + 4, 0));
    assert_eq!(
        v[1..],
        [
            (5, 40),
            (6, 50),
            (7, 60),
            (8, 70),
            (9, 80),
            (10, 90),
            (11, 100)
        ]
    );
    assert_eq!(
        p.total(),
        items.iter().map(|i| i.amount as u32).sum::<u32>()
    );
    assert_eq!(p.active(35), 1 + 2 + 3 + 4);

    // Too many travelling entries: the closest neighbours merge at the earlier ready frame (never later than real).
    let travelling: Vec<Incoming> = [100, 101, 130, 160, 190, 220, 250, 280, 310]
        .iter()
        .map(|&ready_frame| Incoming::ready_at(1, ready_frame, 0))
        .collect();
    let v: Vec<_> = Pending::from_incoming(&travelling, 0, 0, 0)
        .items()
        .collect();
    assert_eq!(v[..2], [(2, 100), (1, 130)]);
    assert_eq!(v.len(), MAX_INCOMING);
}

/// Every placement of `g`'s current piece, locked at `frame` by the game and advanced by the Sim from a fresh
/// observation, gives the same attack, cancel, tank and board (hole columns fed from the game).
fn agrees_with_game(g: &Game, frame: u32) -> usize {
    let rules = g.rules().clone();
    let obs = Observation::from_game(g, frame, vec![]);
    let mut sim = Sim::new(&rules, &obs, 30, 1);
    let st = State::root(&obs);
    let mut moves = Vec::new();
    generate(
        g.board(),
        &rules,
        g.current().unwrap(),
        GenOpts::default(),
        &mut moves,
    );
    for &p in &moves {
        let mut game = g.clone();
        let res = game.lock(p.state, p.spin, frame, rules.allow_hard_drop);
        for (j, t) in res.tanked.iter().enumerate() {
            sim.holes[j.min(sim.holes.len() - 1)] = g.board().hole_mask(t.column, t.hole_size);
        }
        let (next, o) = sim.advance(&st, p, None);
        let ctx = format!("frame {frame}, {:?}", p.state);
        assert_eq!(o.raw, res.raw_attack, "{ctx}: raw attack");
        assert_eq!(o.sent, res.sent, "{ctx}: sent");
        assert_eq!(o.cancelled, res.cancelled, "{ctx}: cancelled");
        assert_eq!(o.tanked as usize, res.tanked.len(), "{ctx}: tanked");
        assert_eq!(next.board, *game.board(), "{ctx}: board");
    }
    moves.len()
}

#[test]
fn root_multiplier_and_cap_are_read_at_the_lock() {
    // Four rows open in column 0 and an I: quads whose attack crosses an integer while the multiplier ramps.
    let quad_well = Board::from_strings(&["_#########"; 4]);
    let rules = Arc::new(RuleConfig::default());
    let mut g = common::game_with(&rules, quad_well.clone(), &[Piece::I]);
    // The game's trackers stopped at its last lock, one piece before the observation.
    g.advance_to(12_670);
    assert!(agrees_with_game(&g, 12_680) > 0);
    // A game whose trackers never moved (no lock yet).
    let g = common::game_with(&rules, quad_well.clone(), &[Piece::I]);
    assert!(agrees_with_game(&g, 20_166) > 0);

    // A ramping per-lock cap (the 4wide preset's): 4.997 at the trackers, 5.007 at the lock.
    for hard in [true, false] {
        let mut r = RuleConfig::default();
        r.garbage.cap = Ramp::new(4.0, 0.02, 0);
        r.garbage.cap_max = 8.0;
        r.allow_hard_drop = hard;
        let rules = Arc::new(r);
        let mut g = Game::new(Arc::clone(&rules), 3);
        g.receive_garbage(8, 1, 0);
        g.advance_to(2_990);
        // Without hard drop the engine reads the timers one frame before the lock frame.
        assert!(agrees_with_game(&g, if hard { 3_020 } else { 3_021 }) > 0);
    }
}

#[test]
fn active_meter_entries_beyond_capacity_still_enter() {
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(20.0);
    let rules = Arc::new(r);
    let mut g = Game::new(Arc::clone(&rules), 3);
    for frame in 0..11 {
        g.receive_garbage(1, 1, frame); // a combo: 11 one-line hits, all active by frame 100
    }
    g.receive_garbage(1, 1, 200); // still travelling
    let obs = Observation::from_game(&g, 100, vec![]);
    assert_eq!(
        Sim::new(&rules, &obs, 30, 1).entering(&State::root(&obs), 1),
        11
    );
    agrees_with_game(&g, 100);
}

#[test]
fn long_same_column_runs_enter_in_full() {
    // 260 lines with one hole column and a per-lock cap above them: the whole array fills with garbage.
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(400.0);
    r.garbage.cap_max = 400.0;
    r.garbage.messiness_change = 0.0;
    r.garbage.messiness_inner = 0.0;
    let rules = Arc::new(r);
    let mut g = Game::new(Arc::clone(&rules), 3);
    g.receive_garbage(260, 1, 0);
    agrees_with_game(&g, 100);

    // The largest meter an observation can hold, with an unbounded cap: no counter overflows.
    let mut r = RuleConfig::default();
    r.garbage.cap = Ramp::constant(1e9);
    r.garbage.cap_max = 1e9;
    let g = Game::new(Arc::new(r.clone()), 3);
    let mut obs = Observation::from_game(&g, 100, vec![]);
    obs.incoming = (0..3 * MAX_INCOMING)
        .map(|i| Incoming::ready_at(u16::MAX, i as u32, 0))
        .collect();
    let sim = Sim::new(&r, &obs, 30, 1);
    let st = State::root(&obs);
    let mut moves = Vec::new();
    generate(&obs.board, &r, obs.current, GenOpts::default(), &mut moves);
    let (next, o) = sim.advance(&st, moves[0], None);
    assert_eq!(o.tanked, u16::MAX);
    assert_eq!(next.garbage.total(), 0);
    assert_eq!(next.board.garbage_rows(), next.board.total_rows());
}

#[test]
fn hold_bookkeeping() {
    let rules = RuleConfig::default();
    let game = Game::new(Arc::new(rules.clone()), 3);
    let obs = Observation::from_game(&game, 0, vec![]);
    let sim = Sim::new(&rules, &obs, 30, 0);
    let st = State::root(&obs);
    let mut moves = Vec::new();
    let place = |st: &State, piece: Piece, held: Option<Piece>, moves: &mut Vec<_>| {
        let start = tb_engine::piece::spawn_state(&rules, piece);
        generate(&st.board, &rules, start, GenOpts::default(), moves);
        sim.advance(st, moves[0], held)
    };
    let (cur, next) = (obs.current.piece, obs.queue[0]);
    // Hold into the empty slot: the next piece is played, two pieces used up.
    let (a, o) = place(&st, next, Some(cur), &mut moves);
    assert_eq!((a.hold, a.queue_pos, o.held), (Some(cur), 2, true));
    // Hold again: the held piece comes back, one piece used up.
    let third = obs.queue[1];
    let (b, _) = place(&a, cur, Some(third), &mut moves);
    assert_eq!((b.hold, b.queue_pos), (Some(third), 3));
    // No hold.
    let (c, o) = place(&b, obs.queue[2], None, &mut moves);
    assert_eq!((c.hold, c.queue_pos, o.held), (Some(third), 4, false));
    assert_eq!(c.pieces, 3);
    assert_eq!(c.frame, 90);
}
