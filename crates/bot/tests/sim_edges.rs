//! Sim and observation edge cases against the engine: Quick Play arrivals and windup parts, shielded segments, the
//! last delayed-entry line and the spawn, All-Spin reversed's twenty-line dupe and lost clutch.
mod common;

use std::sync::Arc;

use common::Rng;

use tb_bot::{Observation, Sim, State, ZenithView};
use tb_engine::config::{GarbageEntry, Rounding, RuleConfig, ZenithMod};
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts, Placement};
use tb_engine::movement::{collides, drop_to_floor};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_engine::zenith::with_mods;
use tb_engine::{Board, Piece, Spin};

fn moves(g: &Game) -> Vec<Placement> {
    let mut v = Vec::new();
    generate(
        g.board(),
        g.rules(),
        g.current().unwrap(),
        GenOpts::default(),
        &mut v,
    );
    v
}

/// `rows` rows filled except column 0, under an empty field.
fn well(rows: usize) -> Board {
    let mut v = vec![".........."; 20 - rows];
    v.extend(std::iter::repeat_n(".#########", rows));
    Board::from_strings(&v)
}

fn lines_cleared(g: &Game, p: &Placement) -> u8 {
    let mut b = g.board().clone();
    let cs = cells(g.rules().kickset, p.state.piece, p.state.rot);
    b.place(cs, p.state.x, p.state.y);
    b.clear_lines().0
}

/// A placement that clears four lines.
fn quad(g: &Game) -> Placement {
    moves(g)
        .into_iter()
        .find(|p| lines_cleared(g, p) == 4)
        .expect("a quad")
}

/// The lowest placement that keeps out of column 0 and clears nothing.
fn filler(g: &Game) -> Placement {
    let rules = g.rules();
    let cs = |p: &Placement| cells(rules.kickset, p.state.piece, p.state.rot);
    moves(g)
        .into_iter()
        .filter(|p| cs(p).iter().all(|&(dx, _)| p.state.x + dx > 0) && lines_cleared(g, p) == 0)
        .min_by_key(|p| cs(p).iter().map(|&(_, dy)| p.state.y + dy).max())
        .expect("a filler")
}

/// Seat `p` makes two quads on a fresh 8-row well, every lock at the current frame (one merged attack).
fn send_two_quads(m: &mut Match, p: usize) {
    m.game_mut(p).set_board(well(8));
    let mut quads = 0;
    while quads < 2 {
        let g = m.game(p);
        let pl = if g.current().unwrap().piece == Piece::I {
            quads += 1;
            quad(g)
        } else {
            filler(g)
        };
        m.lock(p, pl, true).unwrap();
    }
}

/// Seat 0 quads at the current frame: what the Sim predicts from `from_match` and what the match does.
fn quad_agrees(m: &Match) -> (Vec<u16>, u16) {
    let rules = m.rules().clone();
    let obs = Observation::from_match(m, 0);
    let sim = Sim::new(&rules, &obs, 25, 1);
    let p = quad(m.game(0));
    let (_, o) = sim.advance(&State::root(&obs), p, None);
    let r = m.clone().lock(0, p, true).unwrap();
    let ctx = format!("frame {}: {:?}", m.frame(), obs.incoming);
    assert_eq!(o.sent, r.sent, "{ctx}: sent");
    assert_eq!(o.cancelled, r.cancelled, "{ctx}: cancelled");
    (r.sent.as_slice().to_vec(), r.cancelled)
}

#[test]
fn quick_play_arrivals_show_their_ready_frame() {
    let rules = Arc::new(preset("quick-play").unwrap());
    let mut g = Game::new(Arc::clone(&rules), 1);
    g.advance_to(10);
    // queued at its arrival, then it travels and runs its phases
    g.receive_active(3, 1, 10, 150);
    let hit = 10 + rules.garbage.speed as u32;
    let i = Observation::from_game(&g, 11, vec![]).incoming;
    assert_eq!(
        (i.len(), i[0].hit_frame, i[0].ready_frame),
        (1, Some(hit), hit + 2 * 150)
    );
    // the lines enter on a lock at that frame, not before
    let lock = |frame: u32| {
        let mut g = g.clone();
        g.advance_to(frame);
        g.lock(filler(&g).state, filler(&g).spin, frame, true)
            .tanked
            .len()
    };
    assert_eq!((lock(hit + 299), lock(hit + 300)), (0, 3));
}

#[test]
fn windup_parts_join_the_meter_at_their_frame() {
    let mut r = preset("quick-play").unwrap();
    r.garbage.rounding = Rounding::Down;
    let rules = Arc::new(r);
    let seed = (1..)
        .find(|&s| {
            let mut m = Match::new(Arc::clone(&rules), 2, s);
            m.advance_to(1);
            m.game(1).current().map(|c| c.piece) == Some(Piece::I)
        })
        .unwrap();
    let mut m = Match::new(Arc::clone(&rules), 2, seed);
    m.advance_to(1);
    m.game_mut(0).set_board(well(4));
    // two merged attacks of 9 lines: the second windup waits for the end of the first one's window
    send_two_quads(&mut m, 1);
    m.advance_to(30);
    // the first windup's parts are all on their way: a quad cancels none of them
    let early = m.clone();
    let on_way = Observation::from_match(&early, 0).incoming;
    assert!(
        !on_way.is_empty() && on_way.iter().all(|i| i.windup),
        "{on_way:?}"
    );
    assert_eq!(quad_agrees(&early).1, 0);
    m.advance_to(40);
    send_two_quads(&mut m, 1);
    m.advance_to(80);
    let z = m.zenith(0).unwrap();
    let parts = z.windup_arrivals();
    // the second windup's parts follow the first one's after a gap (one part every 30 frames within a windup)
    let second = parts
        .windows(2)
        .position(|w| w[1].0 > w[0].0 + 30)
        .map(|k| k + 1)
        .expect("two windups");
    assert!(second >= 2 && parts.len() > second + 1, "{parts:?}");
    // undeferred, the second windup's first part would enter 60 frames after it arrived (by frame 80)
    assert!(parts[second].0 > 80 + 60, "deferred: {parts:?}");
    let obs = Observation::from_match(&m, 0);
    let shown: Vec<_> = obs.incoming.iter().filter(|i| i.windup).collect();
    assert_eq!(shown.len(), parts.len());
    let last = parts.last().unwrap().0;

    // Each part enters at its frame, travels and gets ready when the observation said.
    let mut later = m.clone();
    later.advance_to(last);
    let seen = Observation::from_match(&later, 0).incoming;
    let seen: Vec<_> = seen[seen.len() - parts.len()..].iter().collect();
    for (s, w) in seen.iter().zip(&shown) {
        assert!(!s.windup);
        assert_eq!((s.amount, s.ready_frame), (w.amount, w.ready_frame));
    }

    // A quad cancels only the parts already on the meter.
    for f in [
        parts[0].0 - 1,
        parts[0].0,
        parts[1].0 + 1,
        parts[second].0 - 1,
        last,
    ] {
        let mut at = m.clone();
        at.advance_to(f);
        let joined: u16 = Observation::from_match(&at, 0)
            .incoming
            .iter()
            .filter(|i| !i.windup)
            .map(|i| i.amount)
            .sum();
        let (sent, cancelled) = quad_agrees(&at);
        if sent.is_empty() {
            assert!(cancelled <= joined, "frame {f}: {cancelled} > {joined}");
        } else {
            assert_eq!(cancelled, joined, "frame {f}");
        }
    }
}

#[test]
fn shielded_segments_expire_at_their_hit() {
    let mut r = RuleConfig::default();
    r.garbage.absolute_cap = 1;
    r.garbage.opener_phase = 0;
    r.garbage.rounding = Rounding::Down;
    let rules = Arc::new(r);
    let seed = (1..)
        .find(|&s| Game::new(Arc::clone(&rules), s).queue()[0] == Piece::I)
        .unwrap();
    let mut g = Game::new(Arc::clone(&rules), seed);
    g.set_board(well(4));
    g.receive_garbage(1, 1, 100);
    g.receive_garbage(3, 1, 100); // beyond the absolute cap: shielded
    let hit = 100 + rules.garbage.speed as u32;
    g.advance_to(105);
    let obs = Observation::from_game(&g, 105, vec![]);
    assert!(obs.incoming[1].shielded);
    for fpp in [hit - 106, hit - 105, hit - 105 + 10] {
        let sim = Sim::new(&rules, &obs, fpp, 1);
        let mut game = g.clone();
        let p = filler(&game);
        let (st, _) = sim.advance(&State::root(&obs), p, None);
        game.lock(p.state, p.spin, 105, true);
        let p = quad(&game);
        let (_, o) = sim.advance(&st, p, None);
        game.advance_to(st.frame);
        let r = game.lock(p.state, p.spin, st.frame, true);
        let ctx = format!("second lock at {} (hit {hit})", st.frame);
        assert_eq!(o.sent, r.sent, "{ctx}: sent");
        assert_eq!(o.cancelled, r.cancelled, "{ctx}: cancelled");
        assert_eq!(r.cancelled, if st.frame < hit { 4 } else { 1 }, "{ctx}");
    }
}

#[test]
fn delayed_entry_last_line_enters_after_the_spawn() {
    let mut cases = [0usize; 2];
    for (are, lines) in [(6, 1), (6, 2), (20, 1), (20, 2), (14, 2)] {
        let mut r = RuleConfig::default();
        r.garbage.entry = GarbageEntry::Delayed;
        r.garbage.entry_are = 7;
        r.are = are;
        r.garbage.opener_phase = 0;
        r.garbage.rounding = Rounding::Down;
        let rules = Arc::new(r);
        for seed in 1..12u32 {
            for h in 12..24usize {
                // columns 3..=6 filled to height h
                let mut b = Board::new(10, 20);
                for y in 0..h as i8 {
                    for x in 3..7 {
                        b.place(&[(0, 0); 4], x, y);
                    }
                }
                let mut g = Game::new(Arc::clone(&rules), seed);
                g.set_board(b);
                if tb_engine::movement::collides(g.board(), &rules, g.current().unwrap()) {
                    continue;
                }
                g.receive_garbage(lines, 1, 0);
                g.advance_to(100);
                let obs = Observation::from_game(&g, 100, vec![]);
                let sim = Sim::new(&rules, &obs, 25, 1);
                let st = State::root(&obs);
                // a low lock away from the stack that clears nothing and tanks everything
                let Some(p) = moves(&g).into_iter().find(|p| {
                    let (_, o) = sim.advance(&st, *p, None);
                    let cs = cells(rules.kickset, p.state.piece, p.state.rot);
                    o.lines == 0
                        && o.tanked == lines
                        && cs.iter().all(|&(dx, dy)| {
                            let x = p.state.x + dx;
                            !(3..7).contains(&x) && p.state.y + dy < 8
                        })
                }) else {
                    continue;
                };
                let next = g.queue()[0];
                let (_, o) = sim.advance(&st, p, None);
                let mut placed = g.board().clone();
                placed.place(
                    cells(rules.kickset, p.state.piece, p.state.rot),
                    p.state.x,
                    p.state.y,
                );
                let need = sim.need(&placed, &[next]);
                let r = g.lock(p.state, p.spin, 100, true);
                g.advance_to(100 + r.spawn_delay + 1);
                let over = g.is_dead() || g.is_paused();
                let ctx =
                    format!("are {are}, {lines} lines, seed {seed}, height {h}, next {next:?}");
                assert_eq!(o.dies_if_next(next), over, "{ctx}: top out");
                assert_eq!(lines as u32 >= need, over, "{ctx}: need {need}");
                cases[over as usize] += 1;
            }
        }
    }
    assert!(cases[0] > 10 && cases[1] > 10, "{cases:?}");
}

#[test]
fn clutch_raises_the_piece_below_the_top_row() {
    let rules = Arc::new(RuleConfig {
        clutch: true,
        ..RuleConfig::default()
    });
    let seed = (1..)
        .find(|&s| Game::new(Arc::clone(&rules), s).current().unwrap().piece == Piece::O)
        .unwrap();
    let no_clutch = Arc::new(RuleConfig {
        clutch: false,
        ..(*rules).clone()
    });
    let rows = Board::new(10, 20).total_rows();
    let (mut cases, mut saved) = ([0usize; 2], 0);
    for h in rows - 6..=rows {
        // row 0 full but for columns 8 and 9; columns 3..=6 filled up to height h
        let mut b = Board::new(10, 20);
        for x in (0..8).filter(|x| !(3..7).contains(x)) {
            b.place(&[(0, 0); 4], x, 0);
        }
        for y in 0..h as i8 {
            for x in 3..7 {
                b.place(&[(0, 0); 4], x, y);
            }
        }
        let mut g = Game::new(Arc::clone(&rules), seed);
        g.set_board(b.clone());
        let obs = Observation::from_game(&g, 0, vec![]);
        let sim = Sim::new(&rules, &obs, 25, 1);
        // the O in columns 8 and 9, rows 0 and 1
        let mut p = moves(&Game::new(Arc::clone(&rules), seed))[0];
        let cs = cells(rules.kickset, Piece::O, p.state.rot);
        p.state.x = 8 - cs.iter().map(|c| c.0).min().unwrap();
        p.state.y = -cs.iter().map(|c| c.1).min().unwrap();
        let next = g.queue()[0];
        let (_, o) = sim.advance(&State::root(&obs), p, None);
        assert_eq!(o.lines, 1);
        let r = g.lock(p.state, p.spin, 0, true);
        g.advance_to(r.spawn_delay + 1);
        let over = g.is_dead() || g.is_paused();
        assert_eq!(o.dies_if_next(next), over, "height {h}, next {next:?}");
        cases[over as usize] += 1;
        // a clutch that an All-Spin reversed dupe turned off (the observation's flag) is no clutch
        let mut lost = obs.clone();
        lost.zenith = Some(ZenithView {
            clutch_lost: true,
            ..ZenithView::default()
        });
        let (_, o) = Sim::new(&rules, &lost, 25, 1).advance(&State::root(&lost), p, None);
        let mut g = Game::new(Arc::clone(&no_clutch), seed);
        g.set_board(b);
        let r = g.lock(p.state, p.spin, 0, true);
        g.advance_to(r.spawn_delay + 1);
        let over_lost = g.is_dead() || g.is_paused();
        assert_eq!(o.dies_if_next(next), over_lost, "clutch lost, height {h}");
        saved += (over_lost && !over) as usize;
    }
    assert!(
        cases[0] > 0 && cases[1] > 0 && saved > 0,
        "{cases:?}, {saved}"
    );
}

/// The current piece of `g` dropped flat (spawn rotation) at its spawn column onto `b` after the rows from `y` up
/// were emptied and row `y` filled but for that piece's lowest cells: a clear without a spin.
fn single_on(g: &Game, mut b: Board, y: usize) -> (Board, Placement) {
    let rules = g.rules();
    for r in y..b.total_rows() {
        b.set_row(r, 0, false);
    }
    let piece = g.current().unwrap().piece;
    let mut s = spawn_state(rules, piece);
    s.y = y as i8 + 4;
    let s = drop_to_floor(&b, rules, s);
    let cs = cells(rules.kickset, piece, s.rot);
    let low = cs.iter().map(|c| c.1).min().unwrap();
    let gap = cs
        .iter()
        .filter(|c| c.1 == low)
        .fold(0u32, |m, c| m | 1 << (s.x + c.0));
    assert_eq!((s.y + low) as usize, y);
    b.set_row(y, b.full_row() & !gap, false);
    let p = Placement {
        state: s,
        spin: Spin::None,
    };
    (b, p)
}

/// All-Spin reversed (The Warlock): a second clear without a spin is a dupe that pushes twenty wound lines and turns
/// the clutch off for good; a clear on top of the wound rows (above the visible field) then locks out. The chained
/// Sim state and a fresh observation agree with the game after every lock.
#[test]
fn the_warlock_dupe_pushes_twenty_wound_lines_and_loses_the_clutch() {
    let mut rules = with_mods(preset("quick-play").unwrap(), &[ZenithMod::AllSpinReversed]);
    rules.lockout = true;
    rules.garbage.enabled = false;
    let rules = Arc::new(rules);
    let mut g = Game::new(Arc::clone(&rules), 3);
    let obs = Observation::from_game(&g, 0, vec![]);
    let mut sim = Sim::new(&rules, &obs, 25, 1);
    let mut st = State::root(&obs);
    let mut wounds = 0;
    for (lock, y) in [0usize, 0, 20].into_iter().enumerate() {
        let (board, p) = single_on(&g, st.board.clone(), y);
        g.set_board(board.clone());
        st.board = board;
        let next = g.queue()[0];
        let frame = st.frame;
        let res = g.lock(p.state, p.spin, frame, true);
        let w = g.zenith().unwrap().wounds();
        for j in wounds..w.len() {
            sim.wound_holes[j] = w[w.len() - 1 - j].holes;
        }
        wounds = w.len();
        let (next_st, o) = sim.advance(&st, p, None);
        g.advance_to(next_st.frame);
        assert_eq!((o.lines, res.scored_lines), (1, 1), "lock {lock}");
        let over = g.is_dead();
        assert_eq!(o.dies_if_next(next), over, "lock {lock}");
        assert_eq!(over, lock == 2, "lock {lock}");
        assert_eq!(next_st.wounds.count(), wounds, "lock {lock}");
        assert_eq!(wounds, [0, 20, 40][lock], "lock {lock}");
        assert_eq!(next_st.wounds.clutch_lost(), lock > 0, "lock {lock}");
        assert_eq!(g.clutch(), lock == 0, "lock {lock}");
        if over {
            break;
        }
        assert_eq!(next_st.board, *g.board(), "lock {lock}");
        let obs = Observation::from_game(&g, next_st.frame, vec![]);
        let root = State::root(&obs);
        assert_eq!(root.wounds.clutch_lost(), next_st.wounds.clutch_lost());
        assert_eq!(
            Sim::new(&rules, &obs, 25, 1)
                .wound_lines(&root.wounds)
                .collect::<Vec<_>>(),
            sim.wound_lines(&next_st.wounds).collect::<Vec<_>>(),
            "lock {lock}"
        );
        st = next_st;
    }
}

/// `Sim::need` for the I5 against the engine's collision test: `need` garbage lines (holes away from the spawn
/// columns) make its spawn collide and one fewer do not. Its spawn cells include the I's, so it never needs more
/// lines than the I (an opponent's unknown next piece is never harder to kill for being the I5), and an unknown
/// piece under the zenith bag may be the I5 (the smallest count over all eight pieces).
#[test]
fn need_counts_the_i5_spawn() {
    let mut rng = Rng::new(5);
    let (mut fewer, mut checked) = (0, 0);
    for mods in [&[][..], &[ZenithMod::VolatileReversed]] {
        let rules = with_mods(preset("quick-play").unwrap(), mods);
        let g = Game::new(Arc::new(rules.clone()), 1);
        let obs = Observation::from_game(&g, 0, vec![]);
        let sim = Sim::new(&rules, &obs, 25, 1);
        let i5 = spawn_state(&rules, Piece::I5);
        let rows = Board::new(rules.board_width, rules.board_height).total_rows();
        for _ in 0..2000 {
            // random columns 1..=8 reaching up to a few rows above the spawn
            let mut b = Board::new(rules.board_width, rules.board_height);
            for x in 1..9 {
                let h = rng.below(i5.y as usize + 4);
                for y in 0..h {
                    b.set_row(y, b.row(y) | 1 << x, false);
                }
            }
            let need = sim.need(&b, &[Piece::I5]);
            let with_lines = |k: u32| {
                let mut c = b.clone();
                for _ in 0..k {
                    c.insert_garbage_row(1 << 0 | 1 << 9);
                }
                c
            };
            assert!(
                (need as usize) < rows && collides(&with_lines(need), &rules, i5),
                "{mods:?} need {need}"
            );
            assert!(
                need == 0 || !collides(&with_lines(need - 1), &rules, i5),
                "{mods:?} need {need}"
            );
            assert!(need <= sim.need(&b, &[Piece::I]));
            let each: Vec<u32> = Piece::ALL.iter().map(|&p| sim.need(&b, &[p])).collect();
            assert_eq!(sim.need(&b, &[]), need.min(*each.iter().min().unwrap()));
            fewer += (need < *each.iter().min().unwrap()) as u32;
            checked += 1;
        }
    }
    assert!(fewer > 50, "{fewer} of {checked}");
}

/// `Sim::need` on boards narrower than a spawn (4 and 5 columns, where the I5's spawn reaches past a wall): a spawn
/// cell outside the columns is blocked like any filled cell (the engine's `collides`), so such a piece needs no
/// garbage at all; for every piece, `need` full lines make its spawn collide and one fewer do not.
#[test]
fn need_treats_spawn_cells_outside_the_columns_as_blocked() {
    let mut rng = Rng::new(9);
    let mut walled = 0;
    for (w, h) in [(4, 8), (4, 20), (5, 13), (10, 20)] {
        let mut rules = preset("quick-play").unwrap();
        rules.board_width = w;
        rules.board_height = h;
        rules.validate().unwrap();
        let g = Game::new(Arc::new(rules.clone()), 1);
        let obs = Observation::from_game(&g, 0, vec![]);
        let sim = Sim::new(&rules, &obs, 25, 1);
        for _ in 0..300 {
            let mut b = Board::new(w, h);
            for x in 0..w as usize {
                for y in 0..rng.below(h as usize + 3) {
                    b.set_row(y, b.row(y) | 1 << x, false);
                }
            }
            for p in Piece::ALL.into_iter().chain([Piece::I5]) {
                let s = spawn_state(&rules, p);
                let need = sim.need(&b, &[p]);
                let with_lines = |k: u32| {
                    let mut c = b.clone();
                    for _ in 0..k {
                        c.insert_garbage_row(0);
                    }
                    c
                };
                assert!(
                    collides(&with_lines(need), &rules, s),
                    "{w}x{h} {p:?} need {need}"
                );
                assert!(
                    need == 0 || !collides(&with_lines(need - 1), &rules, s),
                    "{w}x{h} {p:?} need {need}"
                );
                walled += (need == 0 && collides(&Board::new(w, h), &rules, s)) as u32;
            }
        }
    }
    assert!(walled > 0, "no spawn reached past a wall");
}
