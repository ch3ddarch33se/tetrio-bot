//! `versus::Match`: attack routing, passthrough delivery, targeting (strategies, re-rolls, payback, death),
//! target bonus through `targeted_by`, KO credit, ranks, events, solo matches and a realtime seat.
//! Expected values are derived by hand from the client semantics cited per test (GT = garbage & targeting digest).

use std::sync::Arc;

use tb_engine::game::{Game, LockResult};
use tb_engine::movegen::{self, GenOpts, Placement};
use tb_engine::movement::drop_to_floor;
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::realtime::{Controller, Handling, Key, KeyEvent, LockRequest};
use tb_engine::versus::{Match, MatchEvent, MoveError, Strategy};
use tb_engine::zenith::with_mods;
use tb_engine::{
    Board, Passthrough, Piece, PieceState, RuleConfig, Spin, TargetBonus, TetrioRng, ZenithMod,
};

const FULL: u32 = 0x3ff;

/// Tetra League S2 with manual targeting allowed and no opener phase (its cancel-only budget would blur the
/// cancel counts below).
fn rules(f: impl FnOnce(&mut RuleConfig)) -> Arc<RuleConfig> {
    let mut r = preset("tetra-league-s2").unwrap();
    r.manual_targeting = true;
    r.garbage.opener_phase = 0;
    f(&mut r);
    Arc::new(r)
}

/// First seed whose games start with an I (every seat plays the same seed, so every seat's first piece is I).
fn i_seed(r: &Arc<RuleConfig>) -> u32 {
    (1..)
        .find(|&s| Game::new(Arc::clone(r), s).current().unwrap().piece == Piece::I)
        .unwrap()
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

/// Seat `p` clears `lines` rows with its current piece placed at the bottom-left (validated by `Match::lock`,
/// hard drop at `frame()`); a block above at x = 9 keeps the board from being cleared entirely.
fn clear(m: &mut Match, p: usize, lines: usize) -> LockResult {
    clear_with(m, p, lines, true)
}

/// `clear` locked by hard drop (`hard`) or by lock delay.
fn clear_with(m: &mut Match, p: usize, lines: usize, hard: bool) -> LockResult {
    let g = m.game(p);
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
    rows.push(1 << 9);
    m.game_mut(p).set_board(board(&rows));
    m.lock(
        p,
        Placement {
            state: s,
            spin: Spin::None,
        },
        hard,
    )
    .unwrap()
}

/// Seat `p` hard-drops its current piece straight down.
fn drop(m: &mut Match, p: usize) -> LockResult {
    let g = m.game(p);
    let s = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    m.lock(
        p,
        Placement {
            state: s,
            spin: Spin::None,
        },
        true,
    )
    .unwrap()
}

/// Seat `p` tops out: the stack is raised to just below its piece, which locks where it is (no clear, so no
/// clutch); the next piece then overlaps it at spawn (block out, no stock).
fn top_out(m: &mut Match, p: usize) -> LockResult {
    let res = stack_out(m, p);
    assert!(res.topout && m.game(p).is_dead());
    res
}

/// `top_out` without the check that the game is over (a life may be lost instead).
fn stack_out(m: &mut Match, p: usize) -> LockResult {
    let g = m.game(p);
    let cur = g.current().unwrap();
    let low = cells(g.rules().kickset, cur.piece, cur.rot)
        .iter()
        .map(|c| (cur.y + c.1) as usize)
        .min()
        .unwrap();
    m.game_mut(p).set_board(board(&vec![FULL & !(1 << 9); low]));
    let req = LockRequest {
        state: cur,
        spin: Spin::None,
        hard: true,
        frame: m.frame(),
        soft_rows: 0,
        hard_rows: 0,
    };
    m.lock_unchecked(p, req)
}

fn attacks(events: &[MatchEvent]) -> Vec<(u8, u8, u16, u32)> {
    events
        .iter()
        .filter_map(|e| match *e {
            MatchEvent::Attack {
                from,
                to,
                amount,
                frame,
            } => Some((from, to, amount, frame)),
            _ => None,
        })
        .collect()
}

// NOTES.md §2.7 (Offence: every target gets the full chunk), NOTES.md §2.7 (payback + new_payback targets every enemy;
// AddEnemy / RemoveEnemy keep only enemies).
#[test]
fn three_players_payback_targets_every_enemy_and_each_gets_the_full_attack() {
    let r = rules(|r| r.new_payback = true);
    let mut m = Match::new(Arc::clone(&r), 3, i_seed(&r));
    m.record_events(true);
    assert!(m.set_strategy(1, Strategy::Manual(0)));
    assert!(m.set_strategy(2, Strategy::Manual(0)));
    assert!(m.set_strategy(0, Strategy::Payback));
    assert_eq!(m.targets(0), &[1, 2]);
    assert_eq!(m.targeted_by(0), 2);
    m.events();

    // A quad sends 4 (TL S2 attack table, no B2B / combo yet); each target gets all 4 at once (zero passthrough).
    let res = clear(&mut m, 0, 4);
    assert_eq!(res.lines, 4);
    assert_eq!(res.sent.as_slice(), &[4]);
    assert_eq!(m.game(1).pending_garbage(), 4);
    assert_eq!(m.game(2).pending_garbage(), 4);
    // The sender's stats count the attack once.
    assert_eq!(m.game(0).sent_total(), 4);
    assert_eq!(attacks(&m.events()), [(0, 1, 4, 0), (0, 2, 4, 0)]);

    // RemoveEnemy: seat 1 stops targeting 0, so 0 drops it (after the 30-frame strategy cooldown).
    m.advance_to(30);
    assert!(m.set_strategy(1, Strategy::Manual(2)));
    assert_eq!(m.targets(0), &[2]);
    assert_eq!(m.targeted_by(0), 1);
    // AddEnemy: seat 1 targets 0 again and is appended.
    m.advance_to(60);
    assert!(m.set_strategy(1, Strategy::Manual(0)));
    assert_eq!(m.targets(0), &[2, 1]);
    // Payback with enemies never re-rolls (Update skips it): still both at the 300-frame re-roll.
    m.advance_to(400);
    assert_eq!(m.targets(0), &[2, 1]);
}

// NOTES.md §2.7 with 8 players: seven targets, each receives the whole chunk.
#[test]
fn eight_players_every_target_gets_the_full_amount() {
    let r = rules(|r| r.new_payback = true);
    let mut m = Match::new(Arc::clone(&r), 8, i_seed(&r));
    for p in 1..8 {
        assert!(m.set_strategy(p, Strategy::Manual(0)));
    }
    assert!(m.set_strategy(0, Strategy::Payback));
    assert_eq!(m.targets(0), &[1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(m.targeted_by(0), 7);
    let res = clear(&mut m, 0, 4);
    assert_eq!(res.sent.as_slice(), &[4]);
    for p in 1..8 {
        assert_eq!(m.game(p).pending_garbage(), 4, "seat {p}");
        assert_eq!(m.targets(p), &[0]);
    }
}

// NOTES.md §2.7: without new_payback, payback picks ONE of the players targeting it.
#[test]
fn payback_without_new_payback_picks_one_enemy() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 4, 7);
    assert!(m.set_strategy(1, Strategy::Manual(0)));
    assert!(m.set_strategy(2, Strategy::Manual(0)));
    assert!(m.set_strategy(3, Strategy::Manual(1)));
    assert!(m.set_strategy(0, Strategy::Payback));
    let t = m.targets(0);
    assert_eq!(t.len(), 1);
    assert!(t[0] == 1 || t[0] == 2, "{t:?}");
}

// NOTES.md §2.7: UpdateStrategy sets `interval = frame + 300`; Update re-picks exactly when `frame === interval`.
#[test]
fn targets_reroll_every_300_frames() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 3, 11);
    m.record_events(true);
    let target_events = |m: &mut Match| {
        m.events()
            .into_iter()
            .filter(|e| matches!(e, MatchEvent::Target { player: 0, .. }))
            .count()
    };
    assert!(m.set_strategy(0, Strategy::Random));
    target_events(&mut m);
    let mut changes = 0;
    for k in 1..=12u32 {
        m.advance_to(300 * k - 1);
        assert_eq!(
            target_events(&mut m),
            0,
            "no re-roll before frame {}",
            300 * k
        );
        let before = m.targets(0).to_vec();
        m.advance_to(300 * k);
        let n = target_events(&mut m);
        assert_eq!(n, (m.targets(0) != before.as_slice()) as usize);
        changes += n;
    }
    assert!(
        changes > 0,
        "Random over 2 candidates never changed in 12 re-rolls"
    );
    // Manual never re-rolls (Update returns early for IsManual).
    assert!(m.set_strategy(0, Strategy::Manual(2)));
    m.advance_to(300 * 20);
    assert_eq!(m.targets(0), &[2]);
}

// NOTES.md §2.7: SetStrategy refuses while `laststrategychange > frame` and sets it to frame + 30; manual only when
// allowed, never oneself.
#[test]
fn strategy_cooldown_and_manual_refusals() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 3, 5);
    assert!(!m.set_strategy(0, Strategy::Manual(0)), "oneself");
    assert!(!m.set_strategy(0, Strategy::Manual(3)), "no such seat");
    assert!(m.set_strategy(0, Strategy::Eliminations));
    assert_eq!(m.strategy(0), Strategy::Eliminations);
    assert!(!m.set_strategy(0, Strategy::Even));
    m.advance_to(29);
    assert!(!m.set_strategy(0, Strategy::Even));
    m.advance_to(30);
    assert!(m.set_strategy(0, Strategy::Even));
    assert_eq!(m.strategy(0), Strategy::Even);

    let no_manual = rules(|r| r.manual_targeting = false);
    let mut m = Match::new(no_manual, 3, 5);
    assert!(!m.set_strategy(0, Strategy::Manual(1)));
    assert!(m.set_strategy(0, Strategy::Payback));
}

// Two players always target each other (NOTES.md §2.7); in a 2-player match both are targeted by exactly one.
#[test]
fn two_players_target_each_other() {
    let r = rules(|_| {});
    let mut m = Match::new(r, 2, 3);
    assert_eq!(m.targets(0), &[1]);
    assert_eq!(m.targets(1), &[0]);
    assert_eq!((m.targeted_by(0), m.targeted_by(1)), (1, 1));
    assert!(m.set_strategy(0, Strategy::Random));
    m.advance_to(900);
    assert_eq!(m.targets(0), &[1]);
}

// NOTES.md §2.7 (full passthrough: invisible until arrival; RemovePlayer: a seat left without targets re-picks);
// an attack still travelling to a player who died is discarded, not redirected.
#[test]
fn retarget_on_death_and_attacks_to_the_dead_are_discarded() {
    let r = rules(|r| r.garbage.passthrough = Passthrough::Full);
    let mut m = Match::new(Arc::clone(&r), 3, i_seed(&r));
    m.record_events(true);
    assert!(m.set_strategy(0, Strategy::Manual(1)));
    assert_eq!(clear(&mut m, 0, 4).sent.as_slice(), &[4]);
    assert_eq!(m.game(1).pending_garbage(), 0, "invisible while travelling");

    m.advance_to(5);
    top_out(&mut m, 1);
    assert!(!m.alive(1));
    assert_eq!(m.rank(1), Some(3));
    assert_eq!(m.killer(1), None);
    // Manual(1) on a dead seat falls back; one other player left ⇒ that one.
    assert_eq!(m.targets(0), &[2]);
    assert_eq!(m.targets(2), &[0]);
    assert!(m.targets(1).is_empty());
    assert_eq!(
        (m.targeted_by(0), m.targeted_by(1), m.targeted_by(2)),
        (1, 0, 1)
    );

    m.advance_to(25);
    assert_eq!(m.game(1).pending_garbage(), 0, "discarded");
    assert_eq!(m.game(2).pending_garbage(), 0, "not redirected");

    top_out(&mut m, 2);
    assert_eq!(m.rank(2), Some(2));
    assert_eq!(m.rank(0), Some(1));
    assert!(m.finished());
    assert_eq!(m.winner(), Some(0));
    let ev = m.events();
    assert!(ev.contains(&MatchEvent::Ko {
        victim: 1,
        by: None
    }));
    let finishes: Vec<_> = ev
        .iter()
        .filter(|e| matches!(e, MatchEvent::Finish { .. }))
        .cloned()
        .collect();
    assert_eq!(
        finishes,
        [
            MatchEvent::Finish { player: 1, rank: 3 },
            MatchEvent::Finish { player: 2, rank: 2 },
            MatchEvent::Finish { player: 0, rank: 1 },
        ]
    );
}

// NOTES.md §2.7: zero passthrough queues the attack at once (cancellable while it travels 20 frames); full
// passthrough keeps it invisible until its travel ends, then it arrives active. The client's four modes differ
// only in the ack netting of attacks crossing in network transit (zero: both rules, limited: (a), consistent:
// (b), full: neither), which a local match has none of.
#[test]
fn passthrough_zero_is_cancellable_in_flight_full_is_not() {
    // DECISION (NOTES.md §2.7): zero ≡ limited (queued at once, cancellable while it travels) and
    // consistent ≡ full (invisible until the travel ends, then active).
    for mode in [
        Passthrough::Zero,
        Passthrough::Limited,
        Passthrough::Consistent,
        Passthrough::Full,
    ] {
        let r = rules(|r| r.garbage.passthrough = mode);
        let seed = i_seed(&r);
        let mut m = Match::new(Arc::clone(&r), 2, seed);
        clear(&mut m, 0, 4);
        if matches!(mode, Passthrough::Zero | Passthrough::Limited) {
            assert_eq!(m.game(1).pending_garbage(), 4, "{mode:?}");
            assert!(!m.game(1).garbage().segments()[0].active, "{mode:?}");
            m.advance_to(5);
            // Seat 1's own quad (4) cancels the 4 pending: nothing is sent back.
            let res = clear(&mut m, 1, 4);
            assert_eq!((res.cancelled, res.sent.total()), (4, 0), "{mode:?}");
            assert_eq!(m.game(1).pending_garbage(), 0, "{mode:?}");
            assert_eq!(m.game(0).pending_garbage(), 0, "{mode:?}");
            continue;
        }
        assert_eq!(m.game(1).pending_garbage(), 0, "{mode:?}");
        m.advance_to(5);
        // Nothing to cancel: the quad goes out in full.
        let res = clear(&mut m, 1, 4);
        assert_eq!((res.cancelled, res.sent.total()), (0, 4), "{mode:?}");
        m.advance_to(19);
        assert_eq!(m.game(1).pending_garbage(), 0, "{mode:?}");
        m.advance_to(20);
        assert_eq!(m.game(1).pending_garbage(), 4, "{mode:?}");
        let seg = m.game(1).garbage().segments()[0];
        assert!(seg.active && seg.sender == 0 && seg.amount == 4, "{mode:?}");
        m.advance_to(24);
        assert_eq!(m.game(0).pending_garbage(), 0, "{mode:?}");
        m.advance_to(25);
        assert_eq!(m.game(0).pending_garbage(), 4, "{mode:?}");
    }
}

// NOTES.md §2.3: `enemies.length` 2 ⇒ +1, 3 ⇒ +3; "offensive" adds it to the attack, "defensive" stores
// `garbagebonus = e × garbagemultiplier` as a cancel-only budget (FightLines, NOTES.md §2.3).
#[test]
fn targeted_by_feeds_the_target_bonus() {
    // Offensive, 3 players: seat 0 targeted by 2 ⇒ quad 4 + 1 = 5.
    let off = rules(|r| r.garbage.target_bonus = TargetBonus::Offensive);
    let seed = i_seed(&off);
    let mut m = Match::new(Arc::clone(&off), 3, seed);
    assert!(m.set_strategy(1, Strategy::Manual(0)));
    assert!(m.set_strategy(2, Strategy::Manual(0)));
    assert!(m.set_strategy(0, Strategy::Manual(1)));
    assert_eq!(m.targeted_by(0), 2);
    assert_eq!(clear(&mut m, 0, 4).sent.as_slice(), &[5]);
    assert_eq!(m.game(1).pending_garbage(), 5);

    // Offensive, 4 players: targeted by 3 ⇒ 4 + 3 = 7.
    let mut m = Match::new(Arc::clone(&off), 4, seed);
    for p in 1..4 {
        assert!(m.set_strategy(p, Strategy::Manual(0)));
    }
    assert!(m.set_strategy(0, Strategy::Manual(1)));
    assert_eq!(m.targeted_by(0), 3);
    assert_eq!(clear(&mut m, 0, 4).sent.as_slice(), &[7]);
    assert_eq!(m.game(1).pending_garbage(), 7);

    // Defensive, 4 players: seats 1..3 quad into seat 0 (12 pending); seat 0's quad stores 3 × 1 = 3 and cancels
    // 4 + 3 = 7, sending nothing; 5 stay pending.
    let def = rules(|r| r.garbage.target_bonus = TargetBonus::Defensive);
    let run = |r: &Arc<RuleConfig>| {
        let mut m = Match::new(Arc::clone(r), 4, seed);
        for p in 1..4 {
            assert!(m.set_strategy(p, Strategy::Manual(0)));
        }
        assert!(m.set_strategy(0, Strategy::Manual(1)));
        for p in 1..4 {
            clear(&mut m, p, 4);
        }
        assert_eq!(m.game(0).pending_garbage(), 12);
        let res = clear(&mut m, 0, 4);
        (m, res)
    };
    let (m, res) = run(&def);
    assert_eq!(m.game(0).garbage_bonus(), 3.0);
    assert_eq!((res.cancelled, res.sent.total()), (7, 0));
    assert_eq!(m.game(0).pending_garbage(), 5);
    // Without a target bonus the same quad only cancels its own 4.
    let (m, res) = run(&rules(|_| {}));
    assert_eq!((res.cancelled, res.sent.total()), (4, 0));
    assert_eq!(m.game(0).pending_garbage(), 8);
}

// KO credit: the last attacker (client IncomingAttack `killer.gameid = gameid`); here also the sender of the lines
// the victim tanked.
#[test]
fn ko_credit_goes_to_the_sender_of_tanked_garbage() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    m.record_events(true);
    clear(&mut m, 0, 4);
    m.advance_to(20);
    // The 4 lines are active at frame 20 (confirmed at 0 + speed 20); seat 1's non-clearing lock tanks them.
    let res = drop(&mut m, 1);
    assert_eq!(res.tanked.len(), 4);
    assert!(res.tanked.iter().all(|l| l.id == res.tanked[0].id));
    top_out(&mut m, 1);
    assert_eq!(m.killer(1), Some(0));
    let ev = m.events();
    assert!(ev.contains(&MatchEvent::Tank {
        player: 1,
        lines: 4
    }));
    assert!(ev.contains(&MatchEvent::Ko {
        victim: 1,
        by: Some(0)
    }));
    assert_eq!(m.winner(), Some(0));
    assert_eq!((m.rank(0), m.rank(1)), (Some(1), Some(2)));
}

// A scripted 1v1: both drop every piece straight down at spawn (no clears), seat 1 twice as often, so seat 1
// blocks out first; the outcome is fixed and replaying a clone gives the same event log.
#[test]
fn scripted_1v1_runs_to_a_fixed_winner() {
    let r = rules(|_| {});
    let mut m = Match::new(r, 2, 12345);
    m.record_events(true);
    let fork = m.clone();
    let play = |m: &mut Match| {
        let mut round = 0;
        while !m.finished() {
            round += 1;
            assert!(round < 200, "the match does not end");
            m.advance_to(m.frame() + 10);
            drop(m, 1);
            if round % 2 == 0 && m.alive(0) && !m.finished() {
                drop(m, 0);
            }
        }
        m.events()
    };
    let ev = play(&mut m);
    assert_eq!(m.winner(), Some(0));
    assert_eq!((m.rank(0), m.rank(1)), (Some(1), Some(2)));
    assert!(m.game(1).is_dead() && !m.game(0).is_dead());
    assert_eq!(m.killer(1), None);
    assert!(ev.contains(&MatchEvent::Ko {
        victim: 1,
        by: None
    }));
    let finishes: Vec<_> = ev
        .iter()
        .filter(|e| matches!(e, MatchEvent::Finish { .. }))
        .cloned()
        .collect();
    assert_eq!(
        finishes,
        [
            MatchEvent::Finish { player: 1, rank: 2 },
            MatchEvent::Finish { player: 0, rank: 1 },
        ]
    );
    let mut again = fork;
    assert_eq!(play(&mut again), ev);
    assert_eq!(again.game(0).hash(), m.game(0).hash());
    assert_eq!(again.game(1).pieces(), m.game(1).pieces());
}

// Solo: one seat, no targets or routing; the 40L objective ends the game with rank 1.
#[test]
fn solo_match_with_one_player() {
    let r = Arc::new(preset("40l").unwrap());
    let mut m = Match::new(r, 1, 9);
    assert!(m.targets(0).is_empty());
    assert_eq!(m.targeted_by(0), 0);
    assert!(!m.set_strategy(0, Strategy::Random));
    for k in 0..40 {
        assert_eq!(m.rank(0), None);
        m.advance_to(k);
        assert_eq!(clear(&mut m, 0, 1).lines, 1);
    }
    // The 40th line at frame 39 (hard drop): CheckObjectiveCleared sees it at frame 40.
    assert_eq!(m.game(0).outcome(), None);
    m.advance_to(40);
    assert_eq!(
        m.game(0).outcome(),
        Some(tb_engine::game::Outcome::Cleared { frame: 40 })
    );
    assert_eq!(m.rank(0), Some(1));
    assert!(m.finished());
    assert_eq!(m.winner(), Some(0));
    let p = Placement {
        state: PieceState {
            piece: Piece::T,
            rot: 0,
            x: 4,
            y: 0,
        },
        spin: Spin::None,
    };
    assert_eq!(m.lock(0, p, true), Err(MoveError::NoPiece));
}

#[test]
fn lock_rejects_unreachable_placements() {
    let r = rules(|_| {});
    let mut m = Match::new(r, 2, 4);
    let cur = m.game(0).current().unwrap();
    let floating = Placement {
        state: cur,
        spin: Spin::None,
    };
    assert_eq!(m.lock(0, floating, true), Err(MoveError::Illegal));
    assert_eq!(m.game(0).pieces(), 0);
}

// Events are recorded only while enabled; nothing is kept otherwise.
#[test]
fn events_off_by_default() {
    let r = rules(|_| {});
    let seed = i_seed(&r);
    let mut m = Match::new(Arc::clone(&r), 2, seed);
    clear(&mut m, 0, 4);
    assert!(m.events().is_empty());
    m.record_events(true);
    m.advance_to(20);
    drop(&mut m, 1);
    assert_eq!(
        m.events(),
        [MatchEvent::Tank {
            player: 1,
            lines: 4
        }]
    );
    m.record_events(false);
    m.advance_to(30);
    drop(&mut m, 0);
    assert!(m.events().is_empty());
}

// A realtime Controller drives seat 0 through `game_mut`; its lock goes through `lock_unchecked`, which credits
// the hard-drop rows (+2 each, NOTES.md §2.3) and routes the attack.
#[test]
fn controller_drives_a_seat() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 2, 21);
    let start = m.game(0).current().unwrap();
    let floor = drop_to_floor(m.game(0).board(), &r, start);
    let mut ctl = Controller::new(&r, Handling::default());
    let mut locks = 0;
    for t in 0..6 {
        let ev = if t == 0 {
            vec![KeyEvent {
                key: Key::HardDrop,
                down: true,
                subframe: 0.0,
                hoisted: false,
            }]
        } else {
            Vec::new()
        };
        let mut req = ctl.tick(m.game_mut(0), &ev);
        while let Some(q) = req {
            let res = m.lock_unchecked(0, q);
            ctl.after_lock(m.game(0), &res);
            locks += 1;
            req = ctl.resume(m.game_mut(0));
        }
        let f = m.game(0).frame();
        m.advance_to(f);
    }
    assert_eq!(locks, 1);
    assert_eq!(m.game(0).pieces(), 1);
    // The piece spawns at y = height + 2.04 (client Next) and the frame's key events run before its fall, so the
    // hard drop on the first frame falls start.y − floor.y rows.
    assert_eq!(m.game(0).score(), 2 * (start.y - floor.y) as u64);
    assert_eq!(m.game(1).pieces(), 0);
}

// A Controller seat runs frame() + 1's game events inside its tick, before advance_to(frame() + 1). With
// deliver_next_frame before the tick, a full-passthrough quad sent at frame 0 (garbagespeed 20) is active once the
// seat's game reaches frame 20, as for a seat the Match advances itself; without it, one frame late.
#[test]
fn deliver_next_frame_lets_a_controller_seat_receive_on_time() {
    let r = rules(|r| r.garbage.passthrough = Passthrough::Full);
    let seed = i_seed(&r);
    for deliver in [true, false] {
        let mut m = Match::new(Arc::clone(&r), 2, seed);
        clear(&mut m, 0, 4);
        let mut ctl = Controller::new(&r, Handling::default());
        while m.frame() < 20 {
            if deliver {
                m.deliver_next_frame();
            }
            assert!(ctl.tick(m.game_mut(1), &[]).is_none());
            let f = m.frame() + 1;
            m.advance_to(f);
        }
        assert_eq!(m.game(1).frame(), 20);
        let seg = m.game(1).garbage().segments()[0];
        assert_eq!(seg.active, deliver, "deliver_next_frame {deliver}");
    }
}

/// Throughput: locks per second of a 2-player Match with random legal placements, events off.
/// Run: `cargo test -p tb-engine --release --test versus -- --ignored --nocapture throughput`
#[test]
#[ignore]
fn throughput() {
    let r = rules(|_| {});
    let mut rng = TetrioRng::new(42);
    let mut out = Vec::new();
    let (mut locks, mut matches) = (0u64, 0u32);
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f64() < 3.0 {
        let mut m = Match::new(Arc::clone(&r), 2, 1000 + matches);
        matches += 1;
        while !m.finished() {
            let f = m.frame() + 8;
            m.advance_to(f);
            for p in 0..2 {
                let g = m.game(p);
                let Some(cur) = g.current() else { continue };
                let opts = GenOpts {
                    twenty_g: g.rules().gravity_may_20g && g.gravity() >= g.board().height() as f64,
                    no_soft_drop: false,
                };
                movegen::generate(g.board(), g.rules(), cur, opts, &mut out);
                let pick = out[(rng.next_float() * out.len() as f64) as usize];
                m.lock(p, pick, true).unwrap();
                locks += 1;
                if m.finished() {
                    break;
                }
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    println!(
        "throughput: {locks} locks in {matches} matches, {secs:.2} s = {:.0} locks/s",
        locks as f64 / secs
    );
}

// KO credit is the sender of the last attack the victim received (client IncomingAttack `killer.gameid = gameid`,
// run when the attack is confirmed, before any cancel or tank; the client's `fail` carries it and the `kev` handler
// awards the kill), and a stock revive keeps it (ReviveFromStockLoss / DestroyBoard leave `killer` alone).
#[test]
fn ko_credit_goes_to_the_last_attacker() {
    // Fully cancelled garbage still credits its sender.
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    m.record_events(true);
    clear(&mut m, 0, 4);
    assert_eq!(clear(&mut m, 1, 4).cancelled, 4);
    assert_eq!(m.game(1).pending_garbage(), 0);
    top_out(&mut m, 1);
    assert_eq!(m.killer(1), Some(0));
    assert!(m.events().contains(&MatchEvent::Ko {
        victim: 1,
        by: Some(0)
    }));

    // Seat 2 tanked seat 0's lines, then received seat 1's (still pending when it tops out): seat 1 gets the KO.
    let mut m = Match::new(Arc::clone(&r), 3, i_seed(&r));
    assert!(m.set_strategy(0, Strategy::Manual(2)));
    assert!(m.set_strategy(1, Strategy::Manual(2)));
    clear(&mut m, 0, 4);
    m.advance_to(20);
    assert_eq!(drop(&mut m, 2).tanked.len(), 4);
    clear(&mut m, 1, 4);
    assert_eq!(m.game(2).pending_garbage(), 4);
    top_out(&mut m, 2);
    assert_eq!(m.killer(2), Some(1));

    // A life lost before the lines arrived: after the revive the credit is still seat 0's.
    let r = rules(|r| r.stock = 1);
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    clear(&mut m, 0, 4);
    let res = stack_out(&mut m, 1);
    assert!(res.topout && !m.game(1).is_dead());
    m.advance_to(90);
    assert_eq!(
        m.game(1).pending_garbage(),
        0,
        "the revive emptied the queue"
    );
    top_out(&mut m, 1);
    assert_eq!(m.killer(1), Some(0));
}

// A lock by lock delay (`hard = false`) at match frame F is the end-of-frame Fall of frame F + 1: the client frame
// loop runs `Pull` (key events stamped F, after all of F's events) → `AdvanceFrame` → `Fall` → `ExecuteWaitingFrames`,
// so a gravity lock comes after F's events and before F + 1's. It is stamped F + 1 (its attack is confirmed then).
#[test]
fn lock_delay_lock_is_the_next_frames_fall() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    m.advance_to(10);
    clear_with(&mut m, 0, 4, false);
    assert_eq!(m.game(1).garbage().segments()[0].hit_frame, Some(31));
    // A hard drop at the same match frame is stamped 10.
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    m.advance_to(10);
    clear(&mut m, 0, 4);
    assert_eq!(m.game(1).garbage().segments()[0].hit_frame, Some(30));
    // The lines hit seat 1 at frame 20: a gravity lock at match frame 19 (the Fall of frame 20) comes before the hit,
    // a gravity lock at match frame 20 (the Fall of frame 21) after it.
    let mut m = Match::new(Arc::clone(&r), 2, i_seed(&r));
    clear(&mut m, 0, 4);
    let mut fork = m.clone();
    m.advance_to(19);
    let g = m.game(1);
    let floor = drop_to_floor(g.board(), g.rules(), g.current().unwrap());
    let place = Placement {
        state: floor,
        spin: Spin::None,
    };
    assert!(m.lock(1, place, false).unwrap().tanked.is_empty());
    fork.advance_to(20);
    assert_eq!(fork.lock(1, place, false).unwrap().tanked.len(), 4);
}

// The client scores HARDDROP only in Harddrop (`for(;;){if(!_InternalFall(1)) … Lock(); score += HARDDROP}`); a piece
// locked by lock delay came down by soft drop: +1 per row (NOTES.md §2.3).
#[test]
fn lock_delay_lock_scores_the_drop_as_soft_drop() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 1, 5);
    let g = m.game(0);
    let cur = g.current().unwrap();
    let floor = drop_to_floor(g.board(), g.rules(), cur);
    let place = Placement {
        state: floor,
        spin: Spin::None,
    };
    let mut hard = m.clone();
    m.lock(0, place, false).unwrap();
    assert_eq!(m.game(0).score(), (cur.y - floor.y) as u64);
    hard.lock(0, place, true).unwrap();
    assert_eq!(hard.game(0).score(), 2 * (cur.y - floor.y) as u64);
}

/// Seat 0's picks over `n` automatic re-rolls (every 300 frames), as frequencies per seat 1..=3.
fn pick_frequencies(m: &mut Match, n: u32) -> [f64; 3] {
    let mut counts = [0u32; 3];
    for k in 1..=n {
        m.advance_to(300 * k);
        let t = m.targets(0);
        assert_eq!(t.len(), 1);
        counts[t[0] as usize - 1] += 1;
    }
    counts.map(|c| c as f64 / n as f64)
}

/// Each frequency within 4.5 standard deviations of its probability (the draws are seeded, so this is exact
/// for a given engine; the tolerance only makes it independent of the particular RNG sequence).
fn assert_distribution(freq: [f64; 3], weights: [f64; 3], n: u32) {
    let total: f64 = weights.iter().sum();
    for k in 0..3 {
        let p = weights[k] / total;
        let sd = (p * (1.0 - p) / n as f64).sqrt();
        assert!(
            (freq[k] - p).abs() < 4.5 * sd,
            "seat {}: {} vs {p} ({freq:?})",
            k + 1,
            freq[k]
        );
    }
}

// DECISION (NOTES.md §2.7, targeting weights): Eliminations draws with weight (stack height + pending + 1)².
// Stack heights 2, 10, 18 and nothing pending: 3² : 11² : 19² = 9 : 121 : 361.
#[test]
fn eliminations_weights_by_stack_height() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 4, 1);
    for (p, h) in [(1, 2), (2, 10), (3, 18)] {
        m.game_mut(p).set_board(board(&vec![1; h]));
        assert_eq!(m.game(p).board().stack_height(), h);
    }
    assert!(m.set_strategy(0, Strategy::Eliminations));
    let n = 20_000;
    let freq = pick_frequencies(&mut m, n);
    assert_distribution(freq, [9.0, 121.0, 361.0], n);
}

// DECISION (NOTES.md §2.7, targeting weights): Even draws with weight 1 / (1 + players other than the picker
// already targeting the candidate). Seats 1 and 2 target 3, seat 3 targets 2: weights 1, 1/2, 1/3.
#[test]
fn even_weights_by_players_already_targeting() {
    let r = rules(|_| {});
    let mut m = Match::new(Arc::clone(&r), 4, 1);
    assert!(m.set_strategy(1, Strategy::Manual(3)));
    assert!(m.set_strategy(2, Strategy::Manual(3)));
    assert!(m.set_strategy(3, Strategy::Manual(2)));
    assert_eq!(m.strategy(0), Strategy::Even);
    let n = 20_000;
    let freq = pick_frequencies(&mut m, n);
    assert_distribution(freq, [1.0, 0.5, 1.0 / 3.0], n);
}

// src: TETR.IO client InputManager `case "hardDrop": if (!1 === allow_harddrop || …) return`: under "classic"
// (allow_harddrop 0) a bot lock must be a lock-delay lock.
#[test]
fn hard_lock_is_refused_without_hard_drop() {
    let r = Arc::new(preset("classic").unwrap());
    assert!(!r.allow_hard_drop);
    let mut m = Match::new(Arc::clone(&r), 2, 1);
    let mut out = Vec::new();
    let g = m.game(0);
    movegen::generate(
        g.board(),
        g.rules(),
        g.current().unwrap(),
        GenOpts::default(),
        &mut out,
    );
    assert_eq!(m.lock(0, out[0], true), Err(MoveError::HardDrop));
    assert!(m.game(0).current().is_some());
    let res = m.lock(0, out[0], false).unwrap();
    assert_eq!(res.lines, 0);
    assert_eq!(m.game(0).pieces(), 1);
}

// Match::lock takes a placement as `movegen::generate` lists it under any GenOpts: a listed state stands for its
// cells (the canonical rotation is the smallest one reached, which depends on the options). Here the I's vertical
// cells in column 0 are reached as rotation 3 without soft drop and also as rotation 1 with it, so the no-soft-drop
// list names `I rot 3 x -1 y 9` and the Match's own (soft drop allowed) list `I rot 1 x -2 y 9`: same cells, same
// spin, and the lock is legal.
#[test]
fn lock_accepts_a_listed_placement_of_other_options() {
    let r = Arc::new(RuleConfig {
        board_width: 5,
        board_height: 7,
        kickset: tb_engine::KickSet::Srs,
        spins: tb_engine::SpinRule::Handheld,
        allow_180: true,
        ..RuleConfig::default()
    });
    let seed = i_seed(&r);
    let board = || {
        let mut b = Board::new(5, 7);
        let rows = [
            ".#...", "#...#", "##.##", "####.", "####.", "###.#", ".####",
        ];
        for (y, row) in rows.iter().rev().enumerate() {
            let cells = row.bytes().enumerate().filter(|&(_, c)| c == b'#');
            b.set_row(y, cells.fold(0, |m, (x, _)| m | 1 << x), false);
        }
        b
    };
    let mut m = Match::new(Arc::clone(&r), 1, seed);
    m.game_mut(0).set_board(board());
    let g = m.game(0);
    let cur = g.current().unwrap();
    let rot3 = Placement {
        state: PieceState {
            piece: Piece::I,
            rot: 3,
            x: -1,
            y: 9,
        },
        spin: Spin::None,
    };
    let rot1 = Placement {
        state: PieceState {
            rot: 1,
            x: -2,
            ..rot3.state
        },
        ..rot3
    };
    let list = |opts| {
        let mut out = Vec::new();
        movegen::generate(g.board(), g.rules(), cur, opts, &mut out);
        out
    };
    let no_soft = list(GenOpts {
        twenty_g: false,
        no_soft_drop: true,
    });
    let default = list(GenOpts::default());
    assert!(no_soft.contains(&rot3) && !no_soft.contains(&rot1));
    assert!(default.contains(&rot1) && !default.contains(&rot3));
    m.lock(0, rot3, true).unwrap();
    let mut expected = board();
    expected.place(cells(r.kickset, Piece::I, 1), -2, 9);
    expected.clear_lines();
    assert_eq!(m.game(0).board().rows(), expected.rows());
    // the same cells with a spin they cannot lock with stay illegal
    let mut m2 = Match::new(Arc::clone(&r), 1, seed);
    m2.game_mut(0).set_board(board());
    let spun = Placement {
        spin: Spin::Mini,
        ..rot3
    };
    assert_eq!(m2.lock(0, spun, true), Err(MoveError::Illegal));
}

/// `n` seats on a preset, with the event log on.
fn ranked(name: &str, n: usize) -> Match {
    let mut m = Match::new(Arc::new(preset(name).unwrap()), n, 9);
    m.record_events(true);
    m
}

fn ranks(m: &Match) -> Vec<Option<u8>> {
    (0..m.players()).map(|p| m.rank(p)).collect()
}

fn altitude(m: &Match, p: usize) -> f64 {
    m.zenith(p).unwrap().altitude()
}

/// Quick Play: seat `p` clears a line every second until it is `above` m higher than every other seat.
fn climb(m: &mut Match, p: usize, above: f64) {
    while (0..m.players()).any(|q| q != p && altitude(m, p) < altitude(m, q) + above) {
        clear(m, p, 1);
        m.advance_to(m.frame() + 60);
    }
}

/// The (player, rank) pairs of the `Finish` events recorded since the last call.
fn finishes(m: &mut Match) -> Vec<(u8, u8)> {
    m.events()
        .iter()
        .filter_map(|e| match *e {
            MatchEvent::Finish { player, rank } => Some((player, rank)),
            _ => None,
        })
        .collect()
}

// DECISION (NOTES.md §2.7): a Quick Play match is won by the higher climb, not by the last survivor: the seat that is
// left plays on until it is above every seat that is out, or out itself.
#[test]
fn quick_play_is_won_by_the_higher_climb() {
    let mut m = ranked("quick-play", 2);
    climb(&mut m, 1, 30.0);
    top_out(&mut m, 1);
    let height = altitude(&m, 1);
    m.advance_to(m.frame() + 60);
    assert!(altitude(&m, 0) < height && m.alive(0));
    assert!(!m.finished(), "seat 0 can still climb past seat 1");
    assert_eq!((ranks(&m), m.winner()), (vec![None, None], None));
    top_out(&mut m, 0);
    assert_eq!(altitude(&m, 1), height, "a seat that is out climbs no more");
    assert!(m.finished());
    assert_eq!((ranks(&m), m.winner()), (vec![Some(2), Some(1)], Some(1)));
    assert_eq!(finishes(&mut m), [(0, 2), (1, 1)]);
}

#[test]
fn a_quick_play_survivor_wins_once_it_is_above_the_others() {
    let mut m = ranked("quick-play", 2);
    climb(&mut m, 1, 10.0);
    top_out(&mut m, 1);
    while !m.finished() {
        assert!(altitude(&m, 0) < altitude(&m, 1));
        m.advance_to(m.frame() + 1);
        assert!(m.frame() < 20_000);
    }
    assert!(m.alive(0) && altitude(&m, 0) >= altitude(&m, 1));
    assert_eq!((ranks(&m), m.winner()), (vec![Some(1), Some(2)], Some(0)));
    // a survivor that is already higher wins at once
    let mut m = ranked("quick-play", 2);
    climb(&mut m, 0, 10.0);
    top_out(&mut m, 1);
    assert_eq!((m.finished(), m.winner()), (true, Some(0)));
}

// Expert reversed is the one mod whose climb loses height, down to the start of its floor: there a survivor above the
// others may still end below them, and has won once its floor starts at their height or above it.
#[test]
fn a_quick_play_survivor_that_can_still_fall_has_not_won_yet() {
    let rules = with_mods(preset("quick-play").unwrap(), &[ZenithMod::ExpertReversed]);
    let mut m = Match::new(Arc::new(rules), 2, 9);
    let send = |m: &mut Match, p: usize| {
        clear(m, p, 1);
        m.advance_to(m.frame() + 5);
    };
    while altitude(&m, 1) < 10.0 {
        send(&mut m, 1);
    }
    top_out(&mut m, 1);
    let height = altitude(&m, 1);
    while altitude(&m, 0) < height + 2.0 {
        send(&mut m, 0);
    }
    assert_eq!((ranks(&m), m.finished()), (vec![None, None], false));
    while altitude(&m, 0) >= height {
        m.advance_to(m.frame() + 1);
    }
    let mut fallen = m.clone();
    top_out(&mut fallen, 0);
    assert_eq!(
        (ranks(&fallen), fallen.winner()),
        (vec![Some(2), Some(1)], Some(1))
    );
    // from floor 2 (50 m) on it cannot fall below them any more
    while !m.finished() {
        assert!(altitude(&m, 0) < 50.0);
        send(&mut m, 0);
    }
    assert!(m.alive(0) && altitude(&m, 0) >= 50.0);
    assert_eq!((ranks(&m), m.winner()), (vec![Some(1), Some(2)], Some(0)));
}

// Equal heights: the seat that stayed in longer; out together at the same height: a shared rank.
#[test]
fn equal_quick_play_climbs() {
    let mut m = ranked("quick-play", 2);
    m.advance_to(300);
    assert_eq!(altitude(&m, 0), altitude(&m, 1));
    top_out(&mut m, 0);
    assert_eq!((ranks(&m), m.winner()), (vec![Some(2), Some(1)], Some(1)));
    let mut m = ranked("quick-play", 3);
    m.advance_to(300);
    top_out(&mut m, 0);
    top_out(&mut m, 1);
    assert_eq!(
        (ranks(&m), m.winner()),
        (vec![Some(2), Some(2), Some(1)], Some(2))
    );
}

#[test]
fn quick_play_ranks_every_seat_by_height() {
    let mut m = ranked("quick-play", 4);
    climb(&mut m, 2, 20.0);
    climb(&mut m, 0, 20.0);
    top_out(&mut m, 0); // the highest is out first
    top_out(&mut m, 3);
    assert_eq!(ranks(&m), [None; 4]);
    top_out(&mut m, 2);
    assert_eq!(ranks(&m), [None; 4], "seat 1 is left, far below");
    top_out(&mut m, 1);
    // seats 1 and 3 never cleared a line; seat 1 stayed in as long (the same frame) at the same height
    assert_eq!(ranks(&m), [Some(1), Some(3), Some(2), Some(3)]);
    assert_eq!(m.winner(), Some(0));
}

// DECISION (NOTES.md §2.7): when time is up the higher score wins, whatever the seat order.
#[test]
fn a_blitz_match_is_won_by_the_higher_score() {
    let mut m = ranked("blitz", 2);
    clear(&mut m, 0, 1);
    clear(&mut m, 1, 1);
    m.advance_to(100);
    clear(&mut m, 1, 1);
    assert!(m.game(1).score() > m.game(0).score());
    m.advance_to(7199);
    assert_eq!((ranks(&m), m.finished()), (vec![None, None], false));
    m.advance_to(7200);
    assert_eq!((ranks(&m), m.winner()), (vec![Some(2), Some(1)], Some(1)));
    assert!(m.finished());
    assert_eq!(finishes(&mut m), [(0, 2), (1, 1)]);
}

#[test]
fn equal_blitz_scores_share_the_rank_and_nobody_wins() {
    let mut m = ranked("blitz", 3);
    clear(&mut m, 1, 1);
    m.advance_to(100);
    clear(&mut m, 2, 1);
    m.advance_to(7200);
    assert_eq!(m.game(1).score(), m.game(2).score());
    assert_eq!(ranks(&m), [Some(3), Some(1), Some(1)]);
    assert_eq!((m.finished(), m.winner()), (true, None));
}

#[test]
fn a_blitz_top_out_ranks_below_every_seat_that_played_on() {
    let mut m = ranked("blitz", 3);
    for _ in 0..3 {
        clear(&mut m, 0, 1);
        m.advance_to(m.frame() + 10);
    }
    top_out(&mut m, 0);
    assert_eq!(
        (ranks(&m), m.finished()),
        (vec![Some(3), None, None], false)
    );
    clear(&mut m, 2, 1);
    m.advance_to(7200);
    assert!(m.game(0).score() > m.game(2).score());
    assert_eq!(ranks(&m), [Some(3), Some(2), Some(1)]);
    // with one seat left nobody can pass it any more
    let mut m = ranked("blitz", 2);
    clear(&mut m, 0, 1);
    m.advance_to(10);
    top_out(&mut m, 0);
    assert_eq!((m.finished(), m.winner()), (true, Some(1)));
}

// 40 Lines: first to finish wins, a top out loses to a seat still in play; the match ends with one seat left to play.
#[test]
fn a_line_race_is_won_by_the_first_to_finish() {
    let mut m = ranked("40l", 3);
    for k in 0..40 {
        m.advance_to(k);
        clear(&mut m, 1, 1);
    }
    m.advance_to(40);
    assert_eq!(
        (ranks(&m), m.winner()),
        (vec![None, Some(1), None], Some(1))
    );
    assert!(!m.finished(), "two seats still race for second place");
    top_out(&mut m, 0);
    assert_eq!(ranks(&m), [Some(3), Some(1), Some(2)]);
    assert!(m.finished() && m.alive(2));
    let mut m = ranked("40l", 2);
    for k in 0..39 {
        m.advance_to(k);
        clear(&mut m, 0, 1);
    }
    top_out(&mut m, 0);
    assert_eq!((m.finished(), m.winner()), (true, Some(1)));
}
