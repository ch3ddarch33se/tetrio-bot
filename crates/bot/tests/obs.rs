//! Observations carry visible information only.
mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::play;
use tb_bot::sim::lock_frame;
use tb_bot::{Bot, Observation, OpponentView, Profile, Profiles, Weights};
use tb_engine::config::{BagType, RuleConfig};
use tb_engine::game::Game;
use tb_engine::movegen::{generate, GenOpts};
use tb_engine::Piece;

/// Two games whose first bags (and so the visible part of the next few turns) are identical but whose seeds differ:
/// the later bags and the garbage-column RNG differ.
fn twin_games(rules: &Arc<RuleConfig>) -> (Game, Game) {
    let mut seen: BTreeMap<Vec<Piece>, u32> = BTreeMap::new();
    for seed in 1.. {
        let g = Game::new(Arc::clone(rules), seed);
        let first: Vec<Piece> = std::iter::once(g.current().unwrap().piece)
            .chain(g.queue()[..6].iter().copied())
            .collect();
        if let Some(&other) = seen.get(&first) {
            return (Game::new(Arc::clone(rules), other), g);
        }
        seen.insert(first, seed);
    }
    unreachable!()
}

#[test]
fn hidden_state_does_not_reach_the_observation() {
    let rules = Arc::new(RuleConfig {
        next_count: 3,
        ..RuleConfig::default()
    });
    let (mut a, mut b) = twin_games(&rules);
    let mut moves = Vec::new();
    for i in 0..3 {
        if i == 1 {
            // Visible on the meter, not yet active (frame 100 + speed 20 > the lock frames): never tanked here.
            a.receive_garbage(3, 1, 100);
            b.receive_garbage(3, 1, 100);
        }
        generate(
            a.board(),
            &rules,
            a.current().unwrap(),
            GenOpts::default(),
            &mut moves,
        );
        let p = moves[i * 7 % moves.len()];
        a.lock(p.state, p.spin, 101 + i as u32, true);
        b.lock(p.state, p.spin, 101 + i as u32, true);
    }
    // The hidden state differs: later bags and the garbage queue's RNG.
    assert_ne!(a.queue()[3..10], b.queue()[3..10]);
    assert_ne!(a.garbage(), b.garbage());
    let oa = Observation::from_game(&a, 104, vec![OpponentView::from_game(&b, 1, true, 2.0)]);
    let ob = Observation::from_game(&b, 104, vec![OpponentView::from_game(&a, 1, true, 2.0)]);
    assert_eq!(oa, ob);
    assert_eq!(oa.queue.len(), 3);
    assert_eq!(oa.bag, [1; 7], "the hidden part starts a new bag");
    assert_eq!(oa.incoming.len(), 1);
    assert_eq!(oa.incoming[0].amount, 3);
    assert_eq!(oa.incoming[0].ready_frame, 120);
    assert_eq!(oa.opponents[0].queue.len(), 4, "falling piece + previews");
    assert_eq!(oa.opponents[0].pending, 3);
}

#[test]
fn bag_counts_the_pieces_left_after_the_visible_queue() {
    let rules = Arc::new(RuleConfig::default()); // next 5
    let g = Game::new(Arc::clone(&rules), 12345);
    let o = Observation::from_game(&g, 0, vec![]);
    // current + 5 previews = 6 pieces of the first bag; the 7th is the only one left.
    let mut left = [1u8; 7];
    left[o.current.piece as usize] -= 1;
    for p in &o.queue {
        left[*p as usize] -= 1;
    }
    assert_eq!(o.bag, left);
    assert_eq!(o.bag.iter().sum::<u8>(), 1);
}

/// Two games whose first `visible` pieces (the falling piece and the previews) agree and whose next seven differ.
fn twins_beyond(rules: &Arc<RuleConfig>, visible: usize) -> (Game, Game) {
    let mut seen: BTreeMap<Vec<Piece>, Vec<u32>> = BTreeMap::new();
    for seed in 1.. {
        let g = Game::new(Arc::clone(rules), seed);
        let stream: Vec<Piece> = std::iter::once(g.current().unwrap().piece)
            .chain(g.queue().iter().copied())
            .collect();
        let others = seen.entry(stream[..visible].to_vec()).or_default();
        for &other in others.iter() {
            let o = Game::new(Arc::clone(rules), other);
            if o.queue()[visible - 1..visible + 6] != stream[visible..visible + 7] {
                return (o, g);
            }
        }
        others.push(seed);
    }
    unreachable!()
}

/// The bot sees `Game::preview` (the client's `nextcount` pieces) and nothing beyond, for every next count the client
/// allows (1, 3, 5, 6; 7 is refused by validate()): two games that differ only past the previews give equal
/// observations and suggestions. As a game goes on, `bag` (the unseen rest of the bag in progress, the search's
/// model for the hidden tail) equals a count made from the dealt and visible pieces alone, for 7-bag and 14-bag,
/// and the bot's suggestions with that tail stay legal and look no further ahead than the preview.
#[test]
fn the_bot_sees_the_preview_and_nothing_beyond() {
    assert!(RuleConfig {
        next_count: 7,
        ..RuleConfig::default()
    }
    .validate()
    .is_err());
    let profile = Profile {
        nodes: 9_000,
        speculate: true,
        ..*Profiles::builtin().get("max").unwrap()
    };
    for next_count in [1u8, 3, 5, 6] {
        let rules = Arc::new(RuleConfig {
            next_count,
            ..RuleConfig::default()
        });
        let n = next_count as usize;
        let (a, b) = twins_beyond(&rules, 1 + n);
        let oa = Observation::from_game(&a, 0, vec![OpponentView::from_game(&b, 1, true, 2.0)]);
        let ob = Observation::from_game(&b, 0, vec![OpponentView::from_game(&a, 1, true, 2.0)]);
        assert_eq!(oa, ob, "next {n}");
        assert_eq!(oa.queue, a.preview(), "next {n}");
        assert_eq!(oa.queue.len(), n, "next {n}");
        assert_eq!(oa.opponents[0].queue.len(), 1 + n, "next {n}");
        let suggest = |o: &Observation| {
            Bot::new(Arc::clone(&rules), Weights::default(), profile, 3)
                .suggest(o, &mut || false)
                .unwrap()
        };
        assert_eq!(suggest(&oa), suggest(&ob), "next {n}");

        for bag in [BagType::Bag7, BagType::Bag14] {
            let rules = Arc::new(RuleConfig {
                bag,
                ..(*rules).clone()
            });
            let size = if bag == BagType::Bag7 { 7 } else { 14 };
            let mut game = Game::new(Arc::clone(&rules), 17 + n as u32);
            // the piece stream as it was shown: index = stream position
            let mut stream: Vec<Piece> = vec![game.current().unwrap().piece];
            let mut frame = 0;
            // records the previews in `stream` (a hold into an empty slot shows one more piece)
            let show = |game: &Game, stream: &mut Vec<Piece>| {
                let dealt = game.dealt() as usize;
                for (i, &p) in game.preview().iter().enumerate() {
                    if dealt + i == stream.len() {
                        stream.push(p);
                    }
                    assert_eq!(stream[dealt + i], p);
                }
                assert_eq!(stream.len(), dealt + n);
            };
            for k in 0..30 {
                let ctx = format!("{bag:?} next {n} piece {k}");
                show(&game, &mut stream);
                // the hidden part starts at stream position dealt + n, inside its bag after `into` pieces
                let first_hidden = game.dealt() as usize + n;
                let into = first_hidden % size;
                let mut left = [(size / 7) as u8; 7];
                for &p in &stream[first_hidden - into..] {
                    left[p as usize] -= 1;
                }
                let obs = Observation::from_game(&game, frame, vec![]);
                assert_eq!(obs.queue, game.preview(), "{ctx}");
                assert_eq!(obs.bag, left, "{ctx}: bag");
                let mut s = Bot::new(Arc::clone(&rules), Weights::default(), profile, k)
                    .suggest(&obs, &mut || false)
                    .unwrap();
                assert!(s.info.pv.len() <= 1 + n, "{ctx}: pv {}", s.info.pv.len());
                if s.hold {
                    assert!(game.hold(), "{ctx}");
                    show(&game, &mut stream);
                    s.hold = false;
                }
                play(&mut game, &s, frame);
                if game.outcome().is_some() {
                    break;
                }
                frame += 20;
                game.advance_to(lock_frame(&rules, frame));
            }
        }
    }
}
