//! The bot under 20G and the path contract (`movegen::Input`): on a custom ruleset whose gravity equals the board
//! height and on Quick Play with Gravity reversed (gravity 20 from the first floor), bots play two-seat matches and
//! every 20G position is checked: the placements the bot considered are exactly `movegen::generate`'s (the piece in
//! play, and the piece hold brings in), its choice — misdrops and finesse errors included — is accepted by
//! `Match::lock` with the same cells and spin, and its key presses, executed through the realtime Controller as the
//! contract says, lock exactly that placement with the score `Match::lock` credits. No position carries an initial
//! rotation: the bot never uses IRS.
mod common;

use std::sync::Arc;

use common::{execute_twenty_g, same_cells, twenty_g_rulesets};
use tb_bot::{Bot, Observation, Profile, Profiles, Sim, State, Weights};
use tb_engine::movegen::{find_path, generate, GenOpts, Input, Placement};
use tb_engine::movement::{drop_to_floor, try_down, try_rotate, try_shift};
use tb_engine::versus::Match;
use tb_engine::{Board, PieceState, RotDir, RuleConfig};

#[derive(Debug, Default)]
struct Stats {
    positions: usize,
    holds: usize,
    /// Placements other than the search's best root move (misdrops, noise, sampling).
    other_than_best: usize,
    /// Paths with the finesse error's redundant shift pair in front.
    finesse_errors: usize,
    /// Paths that act on a piece a rotation left in the air (reachable only under the contract's same-subframe keys
    /// or by a `SonicDrop` between rotations).
    chords: usize,
    /// Paths with a `SonicDrop` before the final drop.
    mid_sonic: usize,
    spins: usize,
    /// Considered placements (root moves before merging).
    considered: usize,
    topouts: usize,
}

/// Whether some input of a 20G `path` other than `SonicDrop` / `HardDrop` acts on the piece where a rotation left it
/// in the air.
fn acts_in_the_air(b: &Board, rules: &RuleConfig, start: PieceState, path: &[Input]) -> bool {
    let mut s = drop_to_floor(b, rules, start);
    let mut airborne = false;
    for &k in path {
        if airborne && !matches!(k, Input::SonicDrop | Input::HardDrop) {
            return true;
        }
        airborne = false;
        match k {
            Input::Left | Input::Right | Input::DasLeft | Input::DasRight => {
                let dx = if matches!(k, Input::Left | Input::DasLeft) {
                    -1
                } else {
                    1
                };
                while let Some(t) = try_shift(b, rules, s, dx) {
                    s = drop_to_floor(b, rules, t);
                    if matches!(k, Input::Left | Input::Right) {
                        break;
                    }
                }
            }
            Input::Cw | Input::Ccw | Input::Flip => {
                let dir = match k {
                    Input::Cw => RotDir::Cw,
                    Input::Ccw => RotDir::Ccw,
                    _ => RotDir::Flip,
                };
                s = try_rotate(b, rules, s, dir).unwrap().state;
                airborne = try_down(b, rules, s).is_some();
            }
            _ => s = drop_to_floor(b, rules, s),
        }
    }
    false
}

/// Checks one position of seat `seat` (its piece in play, 20G) as the module docs say and returns the move to play.
fn check_position(
    m: &Match,
    seat: usize,
    bot: &mut Bot,
    stats: &mut Stats,
    ctx: &str,
) -> Option<(bool, Placement)> {
    let g = m.game(seat);
    let rules = g.rules().clone();
    let hard = rules.allow_hard_drop;
    assert!(g.entry().rotation.is_none(), "{ctx}: an initial rotation");
    let obs = Observation::from_match(m, seat);
    let opts = GenOpts {
        twenty_g: rules.gravity_may_20g && g.effective_gravity() >= g.board().height() as f64,
        no_soft_drop: false,
    };
    assert_eq!(obs.twenty_g, opts.twenty_g, "{ctx}");
    let prof = *bot.profile();
    let s = bot.suggest(&obs, &mut || false);
    if !opts.twenty_g {
        return s.map(|s| (s.hold, s.placement));
    }
    // The placements Match::lock lists: the piece in play, and the piece a hold brings in where the bot may hold
    // (holding the same piece changes nothing, so the bot skips it).
    let cur = g.current().unwrap();
    let mut lists = vec![(false, g.clone(), Vec::new())];
    if rules.hold && prof.hold && obs.can_hold && obs.hold != Some(cur.piece) {
        let mut h = g.clone();
        assert!(h.hold(), "{ctx}");
        if h.current().is_some() {
            lists.push((true, h, Vec::new()));
        }
    }
    for (_, game, list) in &mut lists {
        generate(game.board(), &rules, game.current().unwrap(), opts, list);
        // a level without spins plays no spin placement while another one exists
        if !prof.spins && list.iter().any(|p| p.spin == tb_engine::Spin::None) {
            list.retain(|p| p.spin == tb_engine::Spin::None);
        }
    }
    let Some(s) = s else {
        assert!(lists.iter().all(|l| l.2.is_empty()), "{ctx}: no suggestion");
        return None;
    };
    // The search's root moves are the listed placements, equal resulting states merged.
    let out = bot.last_search();
    let sim = Sim::new(&rules, &obs, 20, 0);
    let root = State::root(&obs);
    let after = |hold: bool, p: Placement| sim.advance(&root, p, hold.then_some(cur.piece)).0;
    for r in &out.roots {
        let list = &lists
            .iter()
            .find(|l| l.0 == r.hold)
            .expect("a hold the bot may not make")
            .2;
        assert!(
            list.contains(&r.placement),
            "{ctx}: root move {r:?} is not listed"
        );
    }
    for (hold, _, list) in &lists {
        for &p in list {
            assert!(
                out.roots.iter().any(|r| r.hold == *hold
                    && (r.placement == p || after(*hold, r.placement) == after(*hold, p))),
                "{ctx}: {p:?} (hold {hold}) is listed but not considered"
            );
        }
        stats.considered += list.len();
    }

    // The choice: listed, accepted by Match::lock with its cells and spin.
    let list = &lists
        .iter()
        .find(|l| l.0 == s.hold)
        .expect("a hold the bot may not make");
    assert!(
        list.2.contains(&s.placement),
        "{ctx}: {:?} is not listed",
        s.placement
    );
    let mut m2 = m.clone();
    if s.hold {
        assert!(m2.hold(seat), "{ctx}");
    }
    let res = m2
        .lock(seat, s.placement, hard)
        .unwrap_or_else(|e| panic!("{ctx}: Match::lock refuses {:?}: {e:?}", s.placement));
    assert_eq!(res.spin, s.placement.spin, "{ctx}");

    // The inputs through the Controller: that placement, that spin, the score Match::lock credits.
    let (req, mut spawned) = execute_twenty_g(g, s.hold, &s.inputs);
    assert!(
        same_cells(&rules, req.state, s.placement.state) && req.spin == s.placement.spin,
        "{ctx}: {:?} locks {:?} {:?}, suggested {:?}",
        s.inputs,
        req.state,
        req.spin,
        s.placement
    );
    spawned.credit_drops(req.soft_rows, req.hard_rows);
    spawned.lock(
        req.state,
        req.spin,
        if hard { m.frame() } else { m.frame() + 1 },
        hard,
    );
    assert_eq!(
        spawned.score(),
        m2.game(seat).score(),
        "{ctx}: score of {:?}",
        s.inputs
    );
    assert_eq!(
        spawned.board().rows(),
        m2.game(seat).board().rows(),
        "{ctx}: board"
    );

    let start = list.1.current().unwrap();
    let shortest = find_path(list.1.board(), &rules, start, s.placement, opts).unwrap();
    stats.positions += 1;
    stats.holds += s.hold as usize;
    stats.other_than_best += (s.placement != out.roots[out.best].placement) as usize;
    stats.finesse_errors += (s.inputs.len() == shortest.len() + 2) as usize;
    stats.chords += acts_in_the_air(list.1.board(), &rules, start, &s.inputs) as usize;
    stats.mid_sonic += s.inputs[..s.inputs.len() - 1].contains(&Input::SonicDrop) as usize;
    stats.spins += (s.placement.spin != tb_engine::Spin::None) as usize;
    Some((s.hold, s.placement))
}

/// Two-seat matches on `rules` until `want` 20G positions were checked; the seats play `profiles` in turn (node
/// budgets that cover the first ply), one lock every 20 frames.
fn play_matches(name: &str, rules: RuleConfig, profiles: &[Profile], want: usize) -> Stats {
    let rules = Arc::new(rules);
    let hard = rules.allow_hard_drop;
    let fpp = 20;
    let mut stats = Stats::default();
    for mi in 0u32.. {
        if stats.positions >= want {
            break;
        }
        assert!(mi < 400, "{name}: {stats:?}");
        let mut m = Match::new(Arc::clone(&rules), 2, 1 + mi);
        let mut bots: Vec<Bot> = (0..2)
            .map(|s| {
                let p = profiles[(2 * mi as usize + s) % profiles.len()];
                Bot::new(
                    Arc::clone(&rules),
                    Weights::default(),
                    p,
                    (mi * 2 + s as u32) as u64,
                )
            })
            .collect();
        let mut last = [None::<u32>; 2];
        let mut stuck = [false; 2];
        while !m.finished() && m.frame() < 20_000 {
            let due = |m: &Match, s: usize, last: [Option<u32>; 2], stuck: [bool; 2]| {
                let g = m.game(s);
                if stuck[s] || g.outcome().is_some() {
                    return None;
                }
                let spawn = match g.current() {
                    Some(_) => m.frame(),
                    None => g.spawn_frame()?,
                };
                Some(spawn.max(last[s].map_or(0, |l| (l + fpp).saturating_sub(!hard as u32))))
            };
            let Some(f) = (0..2).filter_map(|s| due(&m, s, last, stuck)).min() else {
                break;
            };
            if f > m.frame() {
                m.advance_to(f);
                continue;
            }
            for seat in 0..2 {
                if due(&m, seat, last, stuck) != Some(m.frame()) || m.game(seat).current().is_none()
                {
                    continue;
                }
                let ctx = format!("{name} match {mi} seat {seat} frame {}", m.frame());
                match check_position(&m, seat, &mut bots[seat], &mut stats, &ctx) {
                    Some((hold, p)) => {
                        if hold {
                            assert!(m.hold(seat), "{ctx}");
                        }
                        let r = m
                            .lock(seat, p, hard)
                            .unwrap_or_else(|e| panic!("{ctx}: {e:?}"));
                        stats.topouts += r.topout as usize;
                        last[seat] = Some(m.frame());
                    }
                    None => stuck[seat] = true,
                }
            }
        }
    }
    eprintln!("{name}: {stats:?}");
    stats
}

fn profiles() -> Vec<Profile> {
    let level = |name: &str| Profile {
        nodes: 2500,
        pps: 3.0,
        ..*Profiles::builtin().get(name).unwrap()
    };
    vec![
        level("max"),
        // the finesse-error and misdrop model on every move
        Profile {
            finesse_error: 1.0,
            ..level("hard")
        },
        Profile {
            misdrop: 0.5,
            finesse_error: 0.5,
            ..level("easy")
        },
        // no spins: no soft drop (under 20G that changes nothing) and no spin placement
        Profile {
            spins: false,
            ..level("medium")
        },
    ]
}

/// (i) and (iii) on both 20G rulesets, at least 2 000 positions each.
#[test]
fn twenty_g_suggestions_are_listed_lock_in_the_match_and_execute_through_the_controller() {
    for (name, rules) in twenty_g_rulesets() {
        let s = play_matches(name, rules, &profiles(), 2000);
        assert!(
            s.holds > 100
                && s.other_than_best > 30
                && s.finesse_errors > 200
                && s.chords > 0
                && s.mid_sonic > 0
                && s.spins > 0
                && s.topouts > 0,
            "{name}: {s:?}"
        );
    }
}

/// A level without spins scores no spin under 20G either (where every placement a rotation ends may be one): solo
/// games on the custom 20G ruleset, where the same level with spins on does spin.
#[test]
fn no_spins_under_twenty_g_without_spin_usage() {
    let (_, rules) = twenty_g_rulesets().into_iter().next().unwrap();
    let rules = Arc::new(rules);
    let spins = |on: bool| {
        let prof = Profile {
            nodes: 2000,
            spins: on,
            ..*Profiles::builtin().get("max").unwrap()
        };
        let mut count = 0;
        for seed in 1..=3u32 {
            let mut g = tb_engine::game::Game::new(Arc::clone(&rules), seed);
            let mut bot = Bot::new(Arc::clone(&rules), Weights::default(), prof, seed as u64);
            for _ in 0..150 {
                let mut frame = g.pieces() * 20;
                if let Some(s) = g.spawn_frame() {
                    frame = frame.max(s + 1);
                }
                g.advance_to(tb_bot::sim::lock_frame(&rules, frame));
                if g.outcome().is_some() || g.current().is_none() {
                    break;
                }
                let obs = Observation::from_game(&g, frame, Vec::new());
                let Some(s) = bot.suggest(&obs, &mut || false) else {
                    break;
                };
                count += (common::play(&mut g, &s, frame).spin != tb_engine::Spin::None) as u32;
            }
        }
        count
    };
    assert!(spins(true) > 0);
    assert_eq!(spins(false), 0);
}
