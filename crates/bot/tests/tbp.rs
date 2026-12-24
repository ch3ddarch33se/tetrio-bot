//! TBP session (NOTES.md §3.8): location conversion against the spec's definition, full conversations
//! against a real `Game`, error paths and malformed input.
mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::{chimney_rows, execute_twenty_g, replay, same_cells, twenty_g, Rng};
use serde_json::{json, Value};
use tb_bot::profile::Profiles;
use tb_bot::sim::lock_frame;
use tb_bot::tbp::{from_location, to_location, Config, Location, Orientation, Session};
use tb_bot::{Bot, Incoming, Observation, OpponentView, Profile, WeightSets, Weights, ZenithView};
use tb_engine::config::{KickSet, Mode, Rounding, RuleConfig, ZenithMod};
use tb_engine::game::{Game, GARBAGE_KIND};
use tb_engine::movegen::{generate, GenOpts, Input};
use tb_engine::movement::{collides, drop_to_floor};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::presets::preset;
use tb_engine::versus::Match;
use tb_engine::zenith::with_mods;
use tb_engine::{Board, Piece, PieceState, Spin};

const KICKSETS: [KickSet; 8] = [
    KickSet::Srs,
    KickSet::SrsPlus,
    KickSet::SrsX,
    KickSet::TetraX,
    KickSet::Nrs,
    KickSet::Ars,
    KickSet::Asc,
    KickSet::None,
];

/// Cells of a TBP location, derived from the spec's wording: the north shape turned clockwise about its SRS true
/// rotation centre (a cell centre for J, L, S, T, Z; a cell corner for I and O), then the centre mino picked as
/// the spec names it. Doubled coordinates keep the half-cell centres integral. The I5 (extension) turns about its
/// middle mino.
fn spec_cells(loc: &Location) -> BTreeSet<(i32, i32)> {
    let (north, centre): (Vec<(i32, i32)>, (i32, i32)) = match loc.piece {
        Piece::T => (vec![(0, 0), (1, 0), (2, 0), (1, 1)], (2, 0)),
        Piece::L => (vec![(0, 0), (1, 0), (2, 0), (2, 1)], (2, 0)),
        Piece::J => (vec![(0, 0), (1, 0), (2, 0), (0, 1)], (2, 0)),
        Piece::S => (vec![(0, 0), (1, 0), (1, 1), (2, 1)], (2, 0)),
        Piece::Z => (vec![(0, 1), (1, 1), (1, 0), (2, 0)], (2, 0)),
        // The I's row is the upper middle row of its 4×4 box; the box centre is half a cell below and between.
        Piece::I => (vec![(0, 0), (1, 0), (2, 0), (3, 0)], (3, -1)),
        Piece::O => (vec![(0, 0), (1, 0), (0, 1), (1, 1)], (1, 1)),
        Piece::I5 => (vec![(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)], (4, 0)),
    };
    let r = loc.orientation as usize;
    let mut turned: Vec<(i32, i32)> = north
        .iter()
        .map(|&(x, y)| {
            let (mut dx, mut dy) = (2 * x - centre.0, 2 * y - centre.1);
            for _ in 0..r {
                (dx, dy) = (dy, -dx);
            }
            ((centre.0 + dx) / 2, (centre.1 + dy) / 2)
        })
        .collect();
    let pick = match loc.piece {
        Piece::I => {
            // middle-left / middle-top / middle-right / middle-bottom
            turned.sort_by_key(|&(x, y)| match r {
                0 => (x, 0),
                1 => (-y, 0),
                2 => (-x, 0),
                _ => (y, 0),
            });
            turned[1]
        }
        Piece::O => {
            // bottom-left / top-left / top-right / bottom-right
            let (sx, sy) = [(1, 1), (1, -1), (-1, -1), (-1, 1)][r];
            *turned
                .iter()
                .min_by_key(|&&(x, y)| (sx * x, sy * y))
                .unwrap()
        }
        _ => (centre.0 / 2, centre.1 / 2),
    };
    turned
        .iter()
        .map(|&(x, y)| (loc.x + x - pick.0, loc.y + y - pick.1))
        .collect()
}

fn our_cells(kickset: KickSet, s: PieceState) -> BTreeSet<(i32, i32)> {
    cells(kickset, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| (s.x as i32 + dx as i32, s.y as i32 + dy as i32))
        .collect()
}

#[test]
fn locations_follow_the_spec_for_every_kickset_piece_and_rotation() {
    let orientations = [
        Orientation::North,
        Orientation::East,
        Orientation::South,
        Orientation::West,
    ];
    let mut checked = 0;
    for k in KICKSETS {
        for piece in Piece::ALL.into_iter().chain([Piece::I5]) {
            for rot in 0..4u8 {
                for (x, y) in [(0, 0), (3, 10), (-2, 5), (7, 41)] {
                    let s = PieceState { piece, rot, x, y };
                    let loc = to_location(k, s);
                    assert_eq!(loc.piece, piece);
                    assert_eq!(loc.orientation, orientations[rot as usize]);
                    assert_eq!(
                        spec_cells(&loc),
                        our_cells(k, s),
                        "{k:?} {piece:?} rot {rot} at ({x}, {y}) -> {loc:?}"
                    );
                    assert_eq!(from_location(k, &loc), Some(s));
                    checked += 1;
                }
                for (x, y) in [(4, 20), (0, 0), (9, 1)] {
                    let loc = Location {
                        piece,
                        orientation: orientations[rot as usize],
                        x,
                        y,
                    };
                    let s = from_location(k, &loc).unwrap();
                    assert_eq!(s.rot, rot);
                    assert_eq!(our_cells(k, s), spec_cells(&loc), "{k:?} {loc:?}");
                }
            }
        }
    }
    assert_eq!(checked, 8 * 8 * 4 * 4);
    let far = Location {
        piece: Piece::T,
        orientation: Orientation::North,
        x: i32::MAX,
        y: 0,
    };
    assert_eq!(from_location(KickSet::Srs, &far), None);
}

#[test]
fn srs_pieces_spawn_north_at_x4() {
    // src: tbp-spec text/0000-mvp.md "pieces spawn in the North orientation at x=4"
    let rules = RuleConfig::default();
    for piece in Piece::ALL {
        let loc = to_location(rules.kickset, spawn_state(&rules, piece));
        assert_eq!(
            (loc.orientation, loc.x),
            (Orientation::North, 4),
            "{piece:?}"
        );
        assert_eq!(loc.y, 21, "{piece:?}");
    }
}

fn config(rules: RuleConfig) -> Config {
    Config {
        rules,
        profiles: Profiles::builtin(),
        profile: *Profiles::builtin().get("max").unwrap(),
        weights: WeightSets::default(),
        seed: 7,
    }
}

fn send(s: &mut Session, msg: &Value) -> Vec<Value> {
    s.handle(&msg.to_string(), &mut || false)
        .iter()
        .map(|r| serde_json::from_str(r).expect("replies are JSON"))
        .collect()
}

/// The single reply to `msg`.
fn one(s: &mut Session, msg: &Value) -> Value {
    let mut r = send(s, msg);
    assert_eq!(r.len(), 1, "{msg}: {r:?}");
    r.remove(0)
}

fn silent(s: &mut Session, msg: &Value) {
    assert_eq!(send(s, msg), Vec::<Value>::new(), "{msg}");
}

fn error_reason(s: &mut Session, msg: &Value) -> String {
    let r = one(s, msg);
    assert_eq!(r["type"], "error", "{msg}: {r}");
    assert!(r["detail"].as_str().is_some_and(|d| !d.is_empty()));
    r["reason"].as_str().unwrap().to_string()
}

/// TBP board of a game: rows bottom first, piece letters, "G" for garbage cells.
fn tbp_board(g: &Game) -> Value {
    let b = g.board();
    (0..b.total_rows())
        .map(|y| {
            (0..b.width())
                .map(|x| match g.cell_kind(x, y) {
                    0 => Value::Null,
                    GARBAGE_KIND => json!("G"),
                    k => json!(Piece::from_index(k as usize - 1).unwrap()),
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The `start` randomizer object for the randomizer `name` the rules announced.
fn randomizer_state(name: &str, left: [u8; 7]) -> Value {
    let named = |counts: [u8; 7]| -> Value {
        Piece::ALL
            .iter()
            .map(|&p| (p.to_char().to_string(), json!(counts[p as usize])))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    match name {
        "seven_bag" => json!({
            "type": "seven_bag",
            "bag_state": Piece::ALL.iter().filter(|&&p| left[p as usize] > 0).collect::<Vec<_>>(),
        }),
        "general_bag" => {
            json!({"type": "general_bag", "current_bag": named(left), "filled_bag": named([2; 7])})
        }
        _ => json!({"type": name}),
    }
}

fn opponent_json(g: &Game, v: &OpponentView) -> Value {
    json!({
        "board": tbp_board(g), "hold": v.hold, "queue": v.queue, "combo": v.combo + 1, "b2b": v.b2b,
        "pending": v.pending, "alive": v.alive, "targets_me": v.targets_me, "pps": v.pps,
    })
}

/// TBP queue of a game: current piece, then the visible previews.
fn tbp_queue(obs: &Observation) -> Vec<Piece> {
    std::iter::once(obs.current.piece)
        .chain(obs.queue.iter().copied())
        .collect()
}

fn start_msg(g: &Game, obs: &Observation, opponents: &[Value], randomizer: &str) -> Value {
    let mut m = json!({
        "type": "start", "hold": obs.hold, "queue": tbp_queue(obs), "combo": obs.combo + 1,
        "back_to_back": obs.b2b >= 0, "board": tbp_board(g),
        "randomizer": randomizer_state(randomizer, obs.bag),
        "frame": obs.frame, "pieces": obs.pieces, "b2b": obs.b2b, "sent_total": obs.sent_total,
        "multiplier": obs.multiplier, "garbage_cap": obs.garbage_cap, "can_hold": obs.can_hold,
        "last_cleared": obs.last_cleared, "incoming": obs.incoming, "opponents": opponents,
        "targeted_by": obs.targeted_by, "garbage_bonus": obs.garbage_bonus, "entering": obs.entering,
        "entry_locked_until": obs.entry_locked_until,
    });
    if let Some(z) = &obs.zenith {
        let last_clear = z
            .last_clear
            .map(|(lines, piece, spin)| json!({"lines": lines, "type": piece, "spin": spin}));
        m["zenith"] = json!({
            "floor": z.floor, "last_clear": last_clear, "clutch_lost": z.clutch_lost, "blighted": z.blighted,
        });
    }
    m
}

/// `expected` as a TBP session can know it, the rest taken from `got`: a TBP position has no hole columns of closed
/// wound lines (the session guesses them).
fn tbp_visible(mut expected: Observation, got: Option<&Observation>) -> Observation {
    if let (Some(e), Some(g)) = (
        expected.zenith.as_mut(),
        got.and_then(|g| g.zenith.as_ref()),
    ) {
        if e.wounds.len() == g.wounds.len() {
            for (w, &(holes, _)) in e.wounds.iter_mut().zip(&g.wounds) {
                w.0 = holes;
            }
        }
    }
    expected
}

/// Garbage rows that are not unclearable (fatigue or closed wound lines).
fn open_garbage_rows(b: &Board) -> u32 {
    (b.garbage_mask() & !b.unclearable_rows()).count_ones()
}

fn parse_inputs(v: &Value) -> (bool, Vec<Input>) {
    let names: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    let hold = names.first() == Some(&"hold");
    let inputs = names[hold as usize..]
        .iter()
        .map(|n| match *n {
            "left" => Input::Left,
            "right" => Input::Right,
            "das_left" => Input::DasLeft,
            "das_right" => Input::DasRight,
            "cw" => Input::Cw,
            "ccw" => Input::Ccw,
            "flip" => Input::Flip,
            "soft_drop" => Input::SoftDrop,
            "sonic_drop" => Input::SonicDrop,
            "hard_drop" => Input::HardDrop,
            other => panic!("unknown input {other}"),
        })
        .collect();
    (hold, inputs)
}

struct Case {
    name: &'static str,
    /// The `rules` message.
    rules_msg: Value,
    /// The randomizer it announces.
    randomizer: &'static str,
    /// The ruleset it should select.
    rules: RuleConfig,
    garbage: bool,
    opponent: bool,
    /// `play` also carries the meter and the opener counter (otherwise the session derives them).
    counters: bool,
    moves: usize,
    /// Quick Play states the conversation must meet (indexes of `zenith_seen` in `converse`).
    zenith_states: &'static [usize],
    /// Players targeting the bot (stated in `start` and `play`); with a defensive target bonus, 2 or more makes the
    /// bot's clears store a garbage bonus, which `play` must derive as the game does.
    targeted_by: u8,
}

/// Frames between locks in the conversations.
const FPP: u32 = 10;

/// Plays `case.moves` moves through a session and checks every step against a real `Game`: the session's position
/// equals `Observation::from_game`, every suggested move is a legal placement of the game, and its inputs replay to
/// exactly that placement. Returns every reply (for the determinism check).
fn converse(case: &Case, seed: u32) -> Vec<Value> {
    let rules = Arc::new(case.rules.clone());
    let mut s = Session::new(config(RuleConfig::default()));
    let mut log = vec![one(&mut s, &case.rules_msg)];
    assert_eq!(log[0], json!({"type": "ready"}), "{}", case.name);
    let mut rng = Rng::new(seed as u64);
    let mut game_seed = seed;
    let mut game = Game::new(rules.clone(), game_seed);
    game.set_targeted_by(case.targeted_by);
    let mut opp = case
        .opponent
        .then(|| Game::new(rules.clone(), seed ^ 0x5555));
    let mut frame = 0;
    let views = |opp: &Option<Game>| -> (Vec<OpponentView>, Vec<Value>) {
        opp.iter()
            .map(|o| {
                let v = OpponentView::from_game(o, 0, true, 2.0);
                let j = opponent_json(o, &v);
                (v, j)
            })
            .unzip()
    };
    // The conversations' meter carries amounts and ready frames only, except in Quick Play, whose meter has caution /
    // danger phases: there it is sent whole (hit frames, delays, phases) with every `play`
    let quick_play = rules.mode == Mode::QuickPlay;
    let expected = |game: &Game, frame: u32, opp: &Option<Game>| {
        let mut o = Observation::from_game(game, frame, views(opp).0);
        o.targeted_by = case.targeted_by;
        if !quick_play {
            for i in &mut o.incoming {
                *i = Incoming::ready_at(i.amount, i.ready_frame, i.sender);
            }
        }
        o
    };
    let mut obs = expected(&game, frame, &opp);
    silent(
        &mut s,
        &start_msg(&game, &obs, &views(&opp).1, case.randomizer),
    );
    let mut front_queue = tbp_queue(&obs);
    let mut buf = Vec::new();
    let (mut moves, mut holds, mut restarts, mut resyncs) = (0, 0, 0, 0);
    // Quick Play: positions with a dupe reference, with wound lines, blighted, with the clutch lost
    let mut zenith_seen = [0; 4];
    // positions with a stored defensive garbage bonus
    let mut bonus_seen = 0;
    while moves < case.moves {
        bonus_seen += (obs.garbage_bonus > 0.0) as u32;
        let ctx = format!("{} seed {seed} move {moves}", case.name);
        let got = s.observation();
        assert_eq!(
            got.as_ref(),
            Some(&tbp_visible(obs.clone(), got.as_ref())),
            "{ctx}"
        );
        if let Some(z) = &obs.zenith {
            for (n, seen) in zenith_seen.iter_mut().zip([
                z.last_clear.is_some(),
                !z.wounds.is_empty(),
                z.blighted,
                z.clutch_lost,
            ]) {
                *n += seen as u32;
            }
        }
        let reply = one(&mut s, &json!({"type": "suggest"}));
        assert_eq!(reply["type"], "suggestion", "{ctx}");
        log.push(reply.clone());
        let Some(mv) = reply["moves"].as_array().unwrap().first().cloned() else {
            panic!("{ctx}: the bot forfeited a live game");
        };
        let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
        let spin: Spin = serde_json::from_value(mv["spin"].clone()).unwrap();
        let hold = mv["hold"].as_bool().unwrap();
        let (input_hold, inputs) = parse_inputs(&reply["move_info"]["inputs"]);
        assert_eq!(hold, input_hold, "{ctx}");
        assert_eq!(
            reply["move_info"]["pv"][0],
            json!({"location": mv["location"], "spin": mv["spin"]}),
            "{ctx}"
        );
        let state = from_location(rules.kickset, &loc).unwrap();
        let hold_was_empty = game.hold_piece().is_none();
        let tg = twenty_g(&game, frame);
        let executed = tg.then(|| execute_twenty_g(&game, hold, &inputs).0);
        if hold {
            assert!(game.hold(), "{ctx}: the game refuses the hold");
            holds += 1;
        }
        let start = game.current().unwrap();
        generate(
            game.board(),
            &rules,
            start,
            GenOpts {
                twenty_g: tg,
                no_soft_drop: false,
            },
            &mut buf,
        );
        assert!(
            buf.iter()
                .any(|p| p.spin == spin && same_cells(&rules, p.state, state)),
            "{ctx}: {mv} is not a legal placement"
        );
        let (end, end_spin) = match executed {
            Some(req) => (req.state, req.spin),
            None => replay(game.board(), &rules, start, &inputs),
        };
        assert!(
            same_cells(&rules, end, state) && end_spin == spin,
            "{ctx}: inputs lock {end:?} {end_spin:?}"
        );
        let mut plain = game.board().clone();
        plain.place(cells(rules.kickset, end.piece, end.rot), end.x, end.y);
        plain.clear_lines();
        let result = game.lock(end, end_spin, frame, rules.allow_hard_drop);
        let lock_at = frame;
        moves += 1;
        // the next lock: FPP frames later, after the spawn (ARE), as the session estimates it
        frame += FPP.max(result.spawn_delay + !rules.allow_hard_drop as u32);
        let received = case.garbage && !game.is_dead() && rng.chance(0.3);
        if received {
            game.receive_garbage(1 + rng.below(4) as u16, 0, frame);
        }
        if let Some(o) = opp.as_mut().filter(|o| !o.is_dead()) {
            o.advance_to(lock_at);
            if let Some(c) = o.current() {
                o.lock(
                    drop_to_floor(o.board(), &rules, c),
                    Spin::None,
                    lock_at,
                    true,
                );
            }
        }
        if !game.is_dead() {
            game.advance_to(lock_frame(&rules, frame));
        }
        // garbage entered the board by the next lock: tanked, risen (continuous entry), Double Hole reversed's
        // refill, an opened wound line
        let entered = !game.is_dead()
            && (!result.tanked.is_empty()
                || open_garbage_rows(game.board()) > open_garbage_rows(&plain));
        // a TBP board cannot show closed wound lines: the frontend can only start a new game
        if game.is_dead() || (entered && game.board().unclearable_rows() != 0) {
            silent(&mut s, &json!({"type": "stop"}));
            game_seed += 1;
            restarts += 1;
            game = Game::new(rules.clone(), game_seed);
            game.set_targeted_by(case.targeted_by);
            frame = 0;
            game.advance_to(lock_frame(&rules, frame));
        }
        obs = expected(&game, frame, &opp);
        if game.pieces() == 0 || entered {
            // A new game, or garbage entered the board: the frontend sends the whole position.
            resyncs += (game.pieces() > 0) as u32;
            silent(
                &mut s,
                &start_msg(&game, &obs, &views(&opp).1, case.randomizer),
            );
            front_queue = tbp_queue(&obs);
            continue;
        }
        let mut play = json!({
            "type": "play", "move": mv, "frame": frame,
            "multiplier": obs.multiplier, "garbage_cap": obs.garbage_cap,
        });
        if received || case.counters || (quick_play && case.garbage) {
            play["incoming"] = json!(obs.incoming);
        }
        // Under `rounding: "rng"` the game rounds a fractional attack with its hidden garbage RNG (the session rounds
        // to nearest, the likelier outcome), so the frontend states the lines sent (tbp.rs module docs).
        if case.counters || rules.garbage.rounding == Rounding::Rng {
            play["sent_total"] = json!(obs.sent_total);
        }
        if opp.is_some() {
            play["opponents"] = json!(views(&opp).1);
        }
        if case.targeted_by > 0 {
            play["targeted_by"] = json!(case.targeted_by);
        }
        // continuous entry: lines still rising and the entry lock (`play` resets them)
        if obs.entering > 0 || obs.entry_locked_until > 0 {
            play["entering"] = json!(obs.entering);
            play["entry_locked_until"] = json!(obs.entry_locked_until);
        }
        silent(&mut s, &play);
        front_queue.drain(..if hold && hold_was_empty { 2 } else { 1 });
        let now = tbp_queue(&obs);
        assert!(now.starts_with(&front_queue), "{ctx}: queue");
        for &p in &now[front_queue.len()..] {
            silent(&mut s, &json!({"type": "new_piece", "piece": p}));
        }
        front_queue = now;
    }
    let got = s.observation();
    assert_eq!(
        got.as_ref(),
        Some(&tbp_visible(obs, got.as_ref())),
        "{} end",
        case.name
    );
    eprintln!(
        "{}: {moves} moves, {holds} holds, {restarts} restarts, {resyncs} garbage resyncs, Quick Play states \
         (dupe reference, wounds, blighted, clutch lost) {zenith_seen:?}, {bonus_seen} with a garbage bonus",
        case.name
    );
    // the session derived every stored bonus as the game did (compared above); the defensive case must meet some
    assert_eq!(
        bonus_seen > 0,
        case.rules.garbage.target_bonus == tb_engine::config::TargetBonus::Defensive
            && case.targeted_by >= 2,
        "{}: {bonus_seen} positions with a garbage bonus",
        case.name
    );
    assert!(
        case.zenith_states.iter().all(|&i| zenith_seen[i] > 0),
        "{}: {zenith_seen:?}",
        case.name
    );
    silent(&mut s, &json!({"type": "quit"}));
    assert!(s.quit_requested());
    log
}

fn obj(rules: Value) -> RuleConfig {
    serde_json::from_value(rules).unwrap()
}

fn cases() -> Vec<Case> {
    let profile = json!({"nodes": 1500, "think_ms": 0});
    let no_hold_14 = json!({"bag": "14-bag", "hold": false, "next_count": 3});
    let twenty_g = json!({
        "gravity": {"base": 30.0}, "infinite_hold": true, "bag": "total mayhem", "kickset": "SRS",
    });
    let quick_play = |m: &[ZenithMod]| with_mods(preset("quick-play").unwrap(), m);
    let defensive = json!({"garbage": {"target_bonus": "defensive"}});
    let warlock = quick_play(&[ZenithMod::AllSpinReversed]);
    let damnation = quick_play(&[ZenithMod::DoubleHoleReversed]);
    vec![
        Case {
            name: "custom",
            randomizer: "seven_bag",
            rules_msg: json!({"type": "rules", "randomizer": "seven_bag", "profile": profile}),
            rules: RuleConfig::default(),
            garbage: true,
            opponent: true,
            counters: true,
            moves: 60,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "tetra-league-s2",
            randomizer: "seven_bag",
            rules_msg: json!({"type": "rules", "randomizer": "seven_bag", "ruleset": "tetra-league-s2", "profile": "medium"}),
            rules: preset("tetra-league-s2").unwrap(),
            garbage: true,
            opponent: false,
            counters: false,
            moves: 60,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "14-bag, no hold",
            randomizer: "general_bag",
            rules_msg: json!({"type": "rules", "randomizer": "general_bag", "ruleset": no_hold_14, "profile": profile}),
            rules: obj(no_hold_14.clone()),
            garbage: true,
            opponent: false,
            counters: false,
            moves: 50,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "classic",
            randomizer: "unknown",
            rules_msg: json!({"type": "rules", "ruleset": "classic", "profile": profile}),
            rules: preset("classic").unwrap(),
            garbage: true,
            opponent: false,
            counters: false,
            moves: 40,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "arcade",
            randomizer: "seven_bag",
            rules_msg: json!({"type": "rules", "randomizer": "seven_bag", "ruleset": "arcade", "profile": profile, "weights": {"holes": -5.0}}),
            rules: preset("arcade").unwrap(),
            garbage: false,
            opponent: false,
            counters: false,
            moves: 40,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "20G, infinite hold",
            randomizer: "uniform",
            rules_msg: json!({"type": "rules", "randomizer": "uniform", "ruleset": twenty_g, "profile": profile}),
            rules: obj(twenty_g.clone()),
            garbage: false,
            opponent: false,
            counters: false,
            moves: 40,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "4wide",
            randomizer: "seven_bag",
            rules_msg: json!({"type": "rules", "randomizer": "seven_bag", "ruleset": "4wide", "profile": profile}),
            rules: preset("4wide").unwrap(),
            garbage: true,
            opponent: false,
            counters: false,
            moves: 40,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "defensive target bonus, targeted by 3",
            randomizer: "seven_bag",
            rules_msg: json!({"type": "rules", "randomizer": "seven_bag", "ruleset": defensive, "profile": profile}),
            rules: obj(defensive.clone()),
            garbage: true,
            opponent: true,
            counters: false,
            moves: 60,
            zenith_states: &[],
            targeted_by: 3,
        },
        // (Quick Play has no target bonus: the bonus stays 0 in the game and the session. Its phased meter goes
        // whole with every `play`, and so does `sent_total` (random rounding); the session derives everything else.)
        Case {
            name: "quick play, targeted by 3",
            randomizer: "unknown",
            rules_msg: json!({"type": "rules", "ruleset": "quick-play", "profile": profile}),
            rules: quick_play(&[]),
            garbage: true,
            opponent: false,
            counters: false,
            moves: 40,
            zenith_states: &[],
            targeted_by: 3,
        },
        Case {
            name: "quick play",
            randomizer: "unknown",
            rules_msg: json!({"type": "rules", "ruleset": "quick-play", "profile": profile}),
            rules: quick_play(&[]),
            garbage: false,
            opponent: false,
            counters: true,
            moves: 40,
            zenith_states: &[],
            targeted_by: 0,
        },
        Case {
            name: "quick play, All-Spin reversed",
            randomizer: "unknown",
            rules_msg: json!({"type": "rules", "ruleset": warlock, "profile": profile}),
            rules: warlock,
            garbage: false,
            opponent: false,
            counters: true,
            moves: 60,
            zenith_states: &[0],
            targeted_by: 0,
        },
        Case {
            name: "quick play, Double Hole reversed",
            randomizer: "unknown",
            rules_msg: json!({"type": "rules", "ruleset": damnation, "profile": profile}),
            rules: damnation,
            garbage: false,
            opponent: false,
            counters: true,
            moves: 60,
            zenith_states: &[],
            targeted_by: 0,
        },
    ]
}

#[test]
fn conversations_match_a_real_game() {
    let cases = cases();
    let total: usize = cases.iter().map(|c| c.moves).sum();
    assert!(total >= 200);
    for case in &cases {
        converse(case, 11);
    }
}

#[test]
fn conversations_are_deterministic() {
    let case = &cases()[0];
    assert_eq!(converse(case, 5), converse(case, 5));
}

/// A session with the default rules, a 7-bag randomizer and a fast profile, in a game with T current.
fn started() -> Session {
    let mut s = Session::new(config(RuleConfig::default()));
    one(
        &mut s,
        &json!({"type": "rules", "randomizer": "seven_bag", "profile": {"nodes": 300}}),
    );
    silent(&mut s, &start_json());
    s
}

fn empty_rows(n: usize) -> Vec<Value> {
    vec![json!(vec![Value::Null; 10]); n]
}

fn start_json() -> Value {
    json!({
        "type": "start", "hold": null, "queue": ["T", "I", "O"], "combo": 0, "back_to_back": false,
        "board": empty_rows(40), "randomizer": {"type": "seven_bag", "bag_state": ["S", "Z", "L", "J"]},
    })
}

/// T flat on the floor of an empty board (centre one row up).
fn t_floor_move() -> Value {
    json!({"location": {"type": "T", "orientation": "north", "x": 4, "y": 0}, "spin": "none"})
}

#[test]
fn malformed_messages_are_errors() {
    let mut s = Session::new(config(RuleConfig::default()));
    for bad in [
        "{",
        "",
        "[]",
        "42",
        "\"start\"",
        "{\"type\": 3}",
        "{\"kind\": \"start\"}",
    ] {
        let r: Vec<Value> = s
            .handle(bad, &mut || false)
            .iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect();
        assert_eq!(r.len(), 1, "{bad}");
        assert_eq!(
            (r[0]["type"].as_str(), r[0]["reason"].as_str()),
            (Some("error"), Some("invalid_message")),
            "{bad}"
        );
    }
    // src: tbp-spec text/0000-mvp.md "Messages with an unrecognized type should be ignored."
    silent(&mut s, &json!({"type": "hello", "x": 1}));
}

#[test]
fn out_of_order_messages_are_errors() {
    let mut s = Session::new(config(RuleConfig::default()));
    for m in [
        start_json(),
        json!({"type": "suggest"}),
        json!({"type": "play", "move": t_floor_move()}),
        json!({"type": "new_piece", "piece": "T"}),
        json!({"type": "stop"}),
    ] {
        assert_eq!(error_reason(&mut s, &m), "unexpected_message", "{m}");
    }
    one(&mut s, &json!({"type": "rules", "profile": {"nodes": 300}}));
    assert_eq!(
        error_reason(&mut s, &json!({"type": "suggest"})),
        "unexpected_message"
    );
    let mut s = started();
    assert_eq!(
        error_reason(&mut s, &json!({"type": "rules"})),
        "unexpected_message"
    );
    silent(&mut s, &json!({"type": "stop"}));
    assert_eq!(
        error_reason(&mut s, &json!({"type": "suggest"})),
        "unexpected_message"
    );
    assert_eq!(
        error_reason(&mut s, &json!({"type": "stop"})),
        "unexpected_message"
    );
    // After stop a new game starts without new rules; rules may change between games.
    silent(&mut s, &start_json());
    silent(&mut s, &json!({"type": "stop"}));
    assert_eq!(one(&mut s, &json!({"type": "rules"}))["type"], "ready");
}

#[test]
fn rejected_rules() {
    let mut s = Session::new(config(RuleConfig::default()));
    for (rules, reason) in [
        (json!({"ruleset": "no-such-preset"}), "unsupported_rules"),
        (json!({"ruleset": {"board_width": 99}}), "unsupported_rules"),
        (json!({"ruleset": {"no_such_rule": 1}}), "unsupported_rules"),
        // the client shows at most six previews
        (json!({"ruleset": {"next_count": 7}}), "unsupported_rules"),
        (json!({"ruleset": 5}), "unsupported_rules"),
        (json!({"profile": "godlike"}), "invalid_message"),
        (json!({"profile": {"nodez": 1}}), "invalid_message"),
        (json!({"profile": {"nodes": -1}}), "invalid_message"),
        (json!({"profile": 3}), "invalid_message"),
        // Profile::validate: out-of-range values are refused, not played.
        (json!({"profile": {"pps": -1.0}}), "invalid_message"),
        (json!({"profile": {"pps": 0.0}}), "invalid_message"),
        (json!({"profile": {"misdrop": 1.5}}), "invalid_message"),
        (
            json!({"profile": {"nodes": 0, "think_ms": 0}}),
            "invalid_message",
        ),
        // a level is node-bound or time-bound, not both
        (
            json!({"profile": {"nodes": 300, "think_ms": 50}}),
            "invalid_message",
        ),
        (
            json!({"weights": {"no_such_weight": 1.0}}),
            "invalid_message",
        ),
        (json!({"weights": [1.0]}), "invalid_message"),
        // a weight past the f32 range reads as infinity
        (json!({"weights": {"height": 1e300}}), "invalid_message"),
    ] {
        let mut m = rules.clone();
        m["type"] = json!("rules");
        assert_eq!(error_reason(&mut s, &m), reason, "{rules}");
        // A rejected rules message leaves no rules in force.
        assert_eq!(
            error_reason(&mut s, &start_json()),
            "unexpected_message",
            "{rules}"
        );
    }
    // An unknown randomizer name is "unknown" (spec), not an error.
    let r = one(
        &mut s,
        &json!({"type": "rules", "randomizer": "mystery", "profile": {"nodes": 300}}),
    );
    assert_eq!(r["type"], "ready");
    let mut start = start_json();
    start["randomizer"] = json!({"type": "unknown"});
    silent(&mut s, &start);
    assert_eq!(s.observation().unwrap().bag, [1; 7]);
}

#[test]
fn bad_positions_are_errors_and_change_nothing() {
    let mut s = started();
    let before = s.observation();
    let edit = |f: &dyn Fn(&mut Value)| {
        let mut m = start_json();
        f(&mut m);
        m
    };
    let row_with = |cells: Value| {
        let mut rows = empty_rows(40);
        rows[0] = cells;
        rows
    };
    let cases: Vec<(Value, &str)> = vec![
        (edit(&|m| m["queue"] = json!(["T", "X"])), "invalid_message"),
        (edit(&|m| m["queue"] = json!("TIO")), "invalid_message"),
        (
            edit(&|m| {
                m.as_object_mut().unwrap().remove("board");
            }),
            "invalid_message",
        ),
        (edit(&|m| m["combo"] = json!(-1)), "invalid_message"),
        (edit(&|m| m["combo"] = json!(20000)), "invalid_message"),
        (edit(&|m| m["b2b"] = json!(-2)), "invalid_message"),
        (edit(&|m| m["frame"] = json!(1u64 << 31)), "invalid_message"),
        (edit(&|m| m["pieces"] = json!(-3)), "invalid_message"),
        (edit(&|m| m["multiplier"] = json!(-1.0)), "invalid_message"),
        (
            edit(&|m| m["incoming"] = json!([{"amount": 3}])),
            "invalid_message",
        ),
        (
            edit(&|m| m["opponents"] = json!([{"board": [[null]]}])),
            "invalid_position",
        ),
        (
            edit(&|m| m["randomizer"] = json!({"type": "uniform"})),
            "invalid_message",
        ),
        (
            edit(&|m| m["randomizer"] = json!({"type": "seven_bag", "bag_state": ["S", "S"]})),
            "invalid_message",
        ),
        (
            edit(&|m| m["randomizer"] = json!({"type": "seven_bag", "bag_state": []})),
            "invalid_message",
        ),
        (
            edit(&|m| m["board"] = json!(row_with(json!(vec![Value::Null; 9])))),
            "invalid_position",
        ),
        (
            edit(&|m| m["board"] = json!(row_with(json!(vec!["G"; 10])))),
            "invalid_position",
        ),
        (
            edit(&|m| m["board"] = json!(row_with(json!(vec![1; 10])))),
            "invalid_message",
        ),
        (
            edit(&|m| {
                let mut rows = empty_rows(40);
                rows[39][0] = json!("T");
                m["board"] = json!(rows);
            }),
            "invalid_position",
        ),
        (
            edit(&|m| {
                let mut rows = empty_rows(60);
                rows[50][3] = json!("T");
                m["board"] = json!(rows);
            }),
            "invalid_position",
        ),
    ];
    for (m, reason) in cases {
        assert_eq!(error_reason(&mut s, &m), reason, "{m}");
        assert_eq!(s.observation(), before);
    }
    // Shorter boards and extra empty rows are fine; "G" rows at the bottom are garbage rows.
    let mut m = start_json();
    let mut rows = empty_rows(4);
    rows[0] = json!(["G", "G", null, "G", "G", "G", "G", "G", "G", "G"]);
    rows[1] = json!(["G", "G", "G", "G", "G", null, "G", "G", "G", "T"]);
    rows[2] = json!([null, "Z", "Z", null, null, null, "L", "L", null, null]);
    m["board"] = json!(rows);
    silent(&mut s, &m);
    // The same board built the engine's way (garbage pushed in, cells placed): rows, garbage rows and hash.
    let mut expect = tb_engine::Board::new(10, 20);
    expect.insert_garbage(5, 1, 1);
    expect.insert_garbage(2, 1, 1);
    expect.place(&[(1, 2), (2, 2), (6, 2), (7, 2)], 0, 0);
    assert_eq!(s.observation().unwrap().board, expect);
    assert_eq!(expect.garbage_rows(), 2);
    // An odd cell count (a padded group) still gets the exact hash.
    rows[3] = json!([null, null, null, null, null, null, null, "T", null, null]);
    m["board"] = json!(rows);
    silent(&mut s, &m);
    let expect =
        tb_engine::Board::from_strings(&[".......#..", ".##...##..", "GGGGG.GGGT", "GG.GGGGGGG"]);
    assert_eq!(s.observation().unwrap().board, expect);
    m["board"] = json!(empty_rows(60));
    silent(&mut s, &m);
}

#[test]
fn bad_moves_are_errors_and_change_nothing() {
    let mut s = started();
    let before = s.observation();
    let at = |piece: &str, o: &str, x: i64, y: i64| json!({"type": "play", "move": {"location": {"type": piece, "orientation": o, "x": x, "y": y}, "spin": "none"}});
    for (m, reason) in [
        (at("T", "north", 4, 5), "invalid_move"),  // floating
        (at("T", "north", 4, -1), "invalid_move"), // below the floor
        (at("T", "north", 0, 0), "invalid_move"),  // through the left wall
        (at("T", "north", i32::MAX as i64, 0), "invalid_move"),
        (at("S", "north", 4, 0), "invalid_move"), // neither current, hold nor next
        (at("T", "up", 4, 0), "invalid_message"),
        (at("T", "north", 1i64 << 40, 0), "invalid_message"),
        (at("Q", "north", 4, 0), "invalid_message"),
        (json!({"type": "play"}), "invalid_message"),
        (
            json!({"type": "play", "move": {"location": {"type": "T", "orientation": "north", "x": 4, "y": 0}, "spin": "double"}}),
            "invalid_message",
        ),
        (
            json!({"type": "play", "move": {"location": {"type": "T", "orientation": "north", "x": 4, "y": 0}, "spin": "none", "hold": true}}),
            "invalid_move",
        ),
        (
            json!({"type": "play", "move": t_floor_move(), "frame": -1}),
            "invalid_message",
        ),
        (
            json!({"type": "play", "move": t_floor_move(), "can_hold": "yes"}),
            "invalid_message",
        ),
        (
            json!({"type": "new_piece", "piece": "Q"}),
            "invalid_message",
        ),
        (json!({"type": "new_piece"}), "invalid_message"),
        (json!({"type": "new_piece", "piece": "T"}), "invalid_piece"), // not in the bag (S Z L J left)
    ] {
        assert_eq!(error_reason(&mut s, &m), reason, "{m}");
        assert_eq!(s.observation(), before, "{m}");
    }
    // Holding into the empty slot takes the next piece (I); the play then advances the queue by two.
    silent(
        &mut s,
        &json!({"type": "play", "move": {"location": {"type": "I", "orientation": "north", "x": 4, "y": 0}, "spin": "none"}}),
    );
    let obs = s.observation().unwrap();
    assert_eq!(
        (obs.current.piece, obs.hold, obs.queue.len()),
        (Piece::O, Some(Piece::T), 0)
    );
    assert_eq!((obs.pieces, obs.frame), (1, 60 / 6));
    // Hold is used up only within a piece: the next play may hold again (T back out).
    silent(
        &mut s,
        &json!({"type": "play", "move": {"location": {"type": "T", "orientation": "north", "x": 4, "y": 1}, "spin": "none"}}),
    );
    let obs = s.observation();
    assert_eq!(obs, None, "the queue is empty");
    assert_eq!(
        error_reason(&mut s, &json!({"type": "suggest"})),
        "invalid_position"
    );
    assert_eq!(
        error_reason(&mut s, &json!({"type": "play", "move": t_floor_move()})),
        "invalid_move"
    );
    for p in ["S", "Z"] {
        silent(&mut s, &json!({"type": "new_piece", "piece": p}));
    }
    let obs = s.observation().unwrap();
    assert_eq!(
        (obs.current.piece, obs.hold, obs.queue.clone()),
        (Piece::S, Some(Piece::O), vec![Piece::Z])
    );
    let mut bag = [0u8; 7];
    bag[Piece::L as usize] = 1;
    bag[Piece::J as usize] = 1;
    assert_eq!(obs.bag, bag);
    for p in ["L", "J"] {
        silent(&mut s, &json!({"type": "new_piece", "piece": p}));
    }
    assert_eq!(s.observation().unwrap().bag, [1; 7], "a fresh bag");
}

#[test]
fn line_clears_update_the_counters() {
    let mut s = Session::new(config(RuleConfig::default()));
    one(&mut s, &json!({"type": "rules", "profile": {"nodes": 300}}));
    // An I-shaped gap in column 9 of four rows; the I clears them (a quad) and keeps B2B.
    let row = json!(["G", "G", "G", "G", "G", "G", "G", "G", "G", null]);
    let mut rows = empty_rows(40);
    for r in rows.iter_mut().take(4) {
        *r = row.clone();
    }
    rows[4] = json!(["Z", "Z", null, null, null, null, null, null, null, null]);
    let mut m = start_json();
    m["board"] = json!(rows);
    m["queue"] = json!(["I", "T"]);
    m["combo"] = json!(2);
    m["back_to_back"] = json!(true);
    m["incoming"] = json!([{"amount": 2, "ready_frame": 0, "sender": 1}, {"amount": 20, "ready_frame": 100, "sender": 2}]);
    m.as_object_mut().unwrap().remove("randomizer");
    silent(&mut s, &m);
    let obs = s.observation().unwrap();
    assert_eq!((obs.b2b, obs.combo, obs.board.garbage_rows()), (0, 1, 4));
    let quad = json!({"type": "play", "move": {"location": {"type": "I", "orientation": "east", "x": 9, "y": 2}, "spin": "none"}});
    silent(&mut s, &quad);
    let obs = s.observation().unwrap();
    assert_eq!(obs.board.to_strings()[19], "##........");
    assert_eq!(obs.board.garbage_rows(), 0);
    assert_eq!((obs.b2b, obs.combo, obs.pieces), (1, 2, 1));
    // The quad's attack cancels the 2-line entry and part of the 20-line one, front first.
    assert_eq!(obs.incoming.len(), 1, "{:?}", obs.incoming);
    assert_eq!(obs.incoming[0].sender, 2);
    assert!(obs.incoming[0].amount < 20);
}

#[test]
fn forfeits_when_nothing_fits() {
    let mut s = Session::new(config(RuleConfig::default()));
    one(
        &mut s,
        &json!({"type": "rules", "profile": {"nodes": 300}, "ruleset": {"hold": false}}),
    );
    let mut rows = empty_rows(40);
    for (y, r) in rows.iter_mut().enumerate().take(38) {
        *r = json!(["G", "G", "G", "G", "G", "G", "G", "G", "G", "G"]);
        r[y % 10] = Value::Null;
    }
    let mut m = start_json();
    m["board"] = json!(rows);
    m.as_object_mut().unwrap().remove("randomizer");
    silent(&mut s, &m);
    let r = one(&mut s, &json!({"type": "suggest"}));
    assert_eq!(r, json!({"type": "suggestion", "moves": []}));
}

#[test]
fn info_and_profile() {
    let info: Value = serde_json::from_str(&Session::info()).unwrap();
    assert_eq!(info["type"], "info");
    assert_eq!(info["features"], json!(["randomizer", "move_info"]));
    let mut s = Session::new(config(RuleConfig::default()));
    assert_eq!(
        s.profile().think_ms,
        Profiles::builtin().get("max").unwrap().think_ms
    );
    one(&mut s, &json!({"type": "rules", "profile": "easy"}));
    assert_eq!(s.profile(), Profiles::builtin().get("easy").unwrap());
    one(
        &mut s,
        &json!({"type": "rules", "profile": {"think_ms": 9}}),
    );
    assert_eq!(s.profile().think_ms, 9);
    assert_eq!(s.profile().pps, Profiles::builtin().get("max").unwrap().pps);
    // nodes and think_ms are one choice: giving one of them sets the other to 0 (max is time-bound by default)
    one(&mut s, &json!({"type": "rules", "profile": {"nodes": 700}}));
    assert_eq!((s.profile().nodes, s.profile().think_ms), (700, 0));
    one(
        &mut s,
        &json!({"type": "rules", "profile": {"think_ms": 40}}),
    );
    assert_eq!((s.profile().nodes, s.profile().think_ms), (0, 40));
    // both positive: refused, in one line naming both fields and the rule
    let r = one(
        &mut s,
        &json!({"type": "rules", "profile": {"nodes": 700, "think_ms": 40}}),
    );
    assert_eq!(
        r["detail"],
        "profile.nodes and think_ms: 700 and 40, but exactly one of the two must be positive (nodes > 0: \
         node-bound, think_ms > 0 with nodes 0: time-bound)"
    );
}

/// Replaces one random node of `v` (or deletes an object key) with a hostile value.
fn mutate(v: &mut Value, rng: &mut Rng) {
    let pool = [
        Value::Null,
        json!(true),
        json!(-1),
        json!(0),
        json!(255),
        json!(65535),
        json!(1u64 << 40),
        json!(-1e300),
        json!(1e300),
        json!(0.5),
        json!(""),
        json!("T"),
        json!("G"),
        json!("north"),
        json!([]),
        json!({}),
        json!([[null]]),
        json!([{"amount": 65535, "ready_frame": 0}]),
    ];
    let children = match v {
        Value::Array(a) if !a.is_empty() => a.len(),
        Value::Object(o) if !o.is_empty() => o.len(),
        _ => 0,
    };
    if children == 0 || rng.chance(0.25) {
        *v = pool[rng.below(pool.len())].clone();
        return;
    }
    let i = rng.below(children);
    match v {
        Value::Array(a) => mutate(&mut a[i], rng),
        Value::Object(o) => {
            let key = o.keys().nth(i).unwrap().clone();
            if key != "type" && rng.chance(0.2) {
                o.remove(&key);
            } else {
                mutate(o.get_mut(&key).unwrap(), rng);
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn hostile_input_never_panics() {
    let mut rng = Rng::new(3);
    let valid = [
        json!({"type": "rules", "randomizer": "seven_bag", "profile": {"nodes": 200}}),
        start_json(),
        json!({"type": "suggest"}),
        json!({"type": "play", "move": t_floor_move(), "frame": 30, "incoming": [{"amount": 3, "ready_frame": 0}]}),
        json!({"type": "new_piece", "piece": "S"}),
        json!({"type": "stop"}),
    ];
    let mut replies = 0;
    for round in 0..3000 {
        let mut s = Session::new(config(RuleConfig::default()));
        // Every message valid but one hostile one somewhere in the sequence.
        let bad = rng.below(valid.len());
        for (i, m) in valid.iter().enumerate() {
            let mut m = m.clone();
            if i == bad {
                for _ in 0..1 + rng.below(3) {
                    mutate(&mut m, &mut rng);
                }
            }
            let mut text = m.to_string();
            if i == bad && rng.chance(0.1) {
                text.truncate(rng.below(text.len() + 1));
            }
            let mut polls = 0;
            for r in s.handle(&text, &mut || {
                polls += 1;
                polls > 20
            }) {
                let r: Value = serde_json::from_str(&r).unwrap();
                let ty = r["type"].as_str().unwrap();
                assert!(
                    ["ready", "suggestion", "error"].contains(&ty),
                    "round {round}: {r}"
                );
                replies += 1;
            }
        }
    }
    assert!(replies > 3000);
}

#[test]
fn huge_meters_are_capped() {
    let mut s = started();
    let mut m = start_json();
    m["incoming"] = json!([{"amount": 600, "ready_frame": 0}, {"amount": 9, "ready_frame": 0}]);
    m["garbage_cap"] = json!(1000);
    silent(&mut s, &m);
    let obs = s.observation().unwrap();
    assert_eq!(obs.incoming.len(), 1);
    assert_eq!(obs.incoming[0].amount, 255);
    assert_eq!(
        one(&mut s, &json!({"type": "suggest"}))["type"],
        "suggestion"
    );
    silent(&mut s, &json!({"type": "play", "move": t_floor_move()}));
    assert!(s.observation().unwrap().incoming.is_empty());
}

#[test]
fn unrecognised_randomizers_mean_unknown() {
    // src: tbp-spec text/0001-randomizer.md (absent or unrecognised values are treated as "unknown")
    let mut s = Session::new(config(RuleConfig::default()));
    let r = one(
        &mut s,
        &json!({"type": "rules", "randomizer": "foo_bag", "profile": {"nodes": 300}}),
    );
    assert_eq!(r["type"], "ready");
    let mut start = start_json();
    start["randomizer"] = json!({"type": "foo_bag", "anything": [1, 2]});
    silent(&mut s, &start);
    assert_eq!(s.observation().unwrap().bag, [1; 7]);
    assert_eq!(
        one(&mut s, &json!({"type": "suggest"}))["type"],
        "suggestion"
    );
}

/// TBP infers a hold from the type of the placed piece, so a hold into the empty slot followed by a piece of the
/// same type is suggested as the equivalent move without hold (same board); echoing it keeps bot and frontend in
/// step, and its inputs start from the current piece.
#[test]
fn same_type_holds_into_an_empty_slot_are_suggested_without_hold() {
    let rules = RuleConfig::default();
    let mut rng = Rng::new(31);
    let mut s = Session::new(config(rules.clone()));
    // A noisy level, so that holds of every kind come up.
    let r = one(
        &mut s,
        &json!({"type": "rules", "profile": {"nodes": 3000, "eval_noise": 2.0, "temperature": 1.0}}),
    );
    assert_eq!(r["type"], "ready");
    for case in 0..300 {
        let max_h = 1 + rng.below(8);
        let rows = common::random_rows(&mut rng, 10, max_h);
        let mut board: Vec<Value> = rows
            .iter()
            .map(|r| {
                (0..10)
                    .map(|x| {
                        if r >> x & 1 != 0 {
                            json!("X")
                        } else {
                            Value::Null
                        }
                    })
                    .collect()
            })
            .collect();
        board.resize(40, json!(vec![Value::Null; 10]));
        let p = rng.pick(&Piece::ALL);
        let mut queue = vec![p, p];
        queue.extend((0..4).map(|_| rng.pick(&Piece::ALL)));
        let start = json!({
            "type": "start", "hold": null, "queue": queue, "combo": 0, "back_to_back": false, "board": board,
        });
        silent(&mut s, &start);
        let obs = s.observation().unwrap();
        let reply = one(&mut s, &json!({"type": "suggest"}));
        let Some(mv) = reply["moves"].get(0) else {
            silent(&mut s, &json!({"type": "stop"}));
            continue;
        };
        let (input_hold, inputs) = parse_inputs(&reply["move_info"]["inputs"]);
        assert_eq!(mv["location"]["type"], json!(p), "case {case}: {reply}");
        assert_eq!(mv["hold"], json!(false), "case {case}: {reply}");
        assert!(!input_hold, "case {case}: {reply}");
        let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
        let target = from_location(rules.kickset, &loc).unwrap();
        let (end, _) = replay(&obs.board, &rules, obs.current, &inputs);
        assert!(same_cells(&rules, end, target), "case {case}: {reply}");
        // The frontend echoes the move (hold inferred: same type ⇒ no hold).
        silent(
            &mut s,
            &json!({"type": "play", "move": {"location": mv["location"], "spin": mv["spin"]}}),
        );
        let after = s.observation().unwrap();
        assert_eq!(after.hold, None, "case {case}");
        assert_eq!(after.current.piece, p, "case {case}");
        assert_eq!(after.queue, queue[2..], "case {case}");
        silent(&mut s, &json!({"type": "stop"}));
    }
}

/// Extension: the I5 is a piece like any other (location = its middle mino), played and suggested from the queue
/// and the hold slot under randomizers that do not count bags, and refused by bag states.
#[test]
fn the_i5_extension() {
    let rules = preset("quick-play").unwrap();
    let mut s = Session::new(config(rules.clone()));
    let r = one(
        &mut s,
        &json!({"type": "rules", "ruleset": "quick-play", "profile": {"nodes": 1000}}),
    );
    assert_eq!(r["type"], "ready");
    for (hold, queue) in [(None, vec!["I5", "T", "I"]), (Some("I5"), vec!["T", "O"])] {
        let start = json!({
            "type": "start", "hold": hold, "queue": queue, "combo": 0, "back_to_back": false,
            "board": empty_rows(40),
        });
        silent(&mut s, &start);
        silent(&mut s, &json!({"type": "new_piece", "piece": "I5"}));
        let obs = s.observation().unwrap();
        assert_eq!(*obs.queue.last().unwrap(), Piece::I5);
        let reply = one(&mut s, &json!({"type": "suggest"}));
        let mv = &reply["moves"][0];
        let (input_hold, inputs) = parse_inputs(&reply["move_info"]["inputs"]);
        let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
        let start_piece = if input_hold {
            spawn_state(&rules, obs.hold.unwrap_or(obs.queue[0]))
        } else {
            obs.current
        };
        let (end, _) = replay(&obs.board, &rules, start_piece, &inputs);
        assert!(
            same_cells(&rules, end, from_location(rules.kickset, &loc).unwrap()),
            "{reply}"
        );
        // play the I5 flat on the floor (from the queue or out of hold): its middle mino is the location
        let i5 = json!({"location": {"type": "I5", "orientation": "north", "x": 4, "y": 0}, "spin": "none"});
        silent(&mut s, &json!({"type": "play", "move": i5}));
        let after = s.observation().unwrap();
        assert_eq!(after.board.row(0), 0b11111 << 2, "{hold:?}");
        assert_eq!(after.hold, hold.map(|_| Piece::T), "{hold:?}");
        silent(&mut s, &json!({"type": "stop"}));
    }

    // a bag state counts the seven tetrominoes only
    let mut s = started();
    assert_eq!(
        error_reason(&mut s, &json!({"type": "new_piece", "piece": "I5"})),
        "invalid_piece"
    );
    assert_eq!(s.observation().unwrap().queue, [Piece::I, Piece::O]);
    silent(&mut s, &json!({"type": "stop"}));
    let mut start = start_json();
    start["randomizer"] = json!({"type": "seven_bag", "bag_state": ["S", "I5"]});
    assert_eq!(error_reason(&mut s, &start), "invalid_message");
    let mut s = Session::new(config(RuleConfig::default()));
    one(
        &mut s,
        &json!({"type": "rules", "randomizer": "general_bag", "profile": {"nodes": 300}}),
    );
    let mut start = start_json();
    start["randomizer"] = json!({
        "type": "general_bag", "current_bag": {"I5": 1, "T": 1}, "filled_bag": {"T": 1, "I": 1},
    });
    assert_eq!(error_reason(&mut s, &start), "invalid_message");
}

/// Quick Play's lock state outlives `play`: after a non-spin clear under All-Spin reversed, a second one is a dupe
/// (twenty wound lines, the clutch off), so the bot avoids it. `start` and `play` may state the state (`zenith`).
#[test]
fn quick_play_lock_state_carries_over_play() {
    let rules = with_mods(preset("quick-play").unwrap(), &[ZenithMod::AllSpinReversed]);
    let mut s = Session::new(config(rules.clone()));
    let r = one(
        &mut s,
        &json!({"type": "rules", "ruleset": rules, "profile": {"nodes": 4000, "think_ms": 0}}),
    );
    assert_eq!(r["type"], "ready", "{r}");
    // eight rows full except column 0
    let row: Vec<Value> = (0..10)
        .map(|x| if x == 0 { Value::Null } else { json!("G") })
        .collect();
    let start = json!({
        "type": "start", "hold": null, "queue": ["I", "I", "O", "O", "O", "O"], "combo": 0,
        "back_to_back": false, "board": vec![json!(row); 8],
    });
    silent(&mut s, &start);
    assert_eq!(s.observation().unwrap().zenith, Some(ZenithView::default()));
    let well =
        json!({"location": {"type": "I", "orientation": "east", "x": 0, "y": 2}, "spin": "none"});
    silent(&mut s, &json!({"type": "play", "move": well}));
    let obs = s.observation().unwrap();
    let reference = ZenithView {
        last_clear: Some((1, Piece::I, Spin::None)),
        ..ZenithView::default()
    };
    assert_eq!(obs.zenith.as_ref(), Some(&reference));
    assert_eq!(obs.board.row(0), 0b11_1111_1110);
    // the second I in the well would be a dupe: the bot clears nothing without a spin
    let reply = one(&mut s, &json!({"type": "suggest"}));
    let mv = &reply["moves"][0];
    let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
    let st = from_location(rules.kickset, &loc).unwrap();
    let mut b = obs.board.clone();
    b.place(cells(rules.kickset, st.piece, st.rot), st.x, st.y);
    let (lines, _) = b.clear_lines();
    assert!(lines == 0 || mv["spin"] != "none", "a dupe: {reply}");

    // the same state stated in `start`
    let mut restart = start.clone();
    restart["queue"] = json!(["I", "O", "O", "O", "O"]);
    restart["board"] = json!(vec![json!(row); 4]);
    restart["combo"] = json!(obs.combo + 1);
    restart["pieces"] = json!(obs.pieces);
    restart["frame"] = json!(obs.frame);
    restart["sent_total"] = json!(obs.sent_total);
    restart["last_cleared"] = json!(obs.last_cleared);
    restart["zenith"] = json!({"last_clear": {"lines": 1, "type": "I", "spin": "none"}});
    silent(&mut s, &json!({"type": "stop"}));
    silent(&mut s, &restart);
    assert_eq!(s.observation(), Some(obs.clone()));
    // the dupe pushes twenty wound lines and turns the clutch off, which the next spawn and the next suggestion see
    silent(&mut s, &json!({"type": "play", "move": well}));
    let after = s.observation().unwrap();
    let z = after.zenith.as_ref().unwrap();
    assert_eq!(z.wounds.len(), 20);
    assert!(z.wounds.iter().all(|&(_, left)| left == 5));
    assert!(z.clutch_lost && !z.blighted);
    assert_eq!(after.board.unclearable_rows(), (1 << 20) - 1);
    // `play` may state it too (here: a floor and the clutch back, which only a new run would do)
    silent(
        &mut s,
        &json!({"type": "play", "move": {"location": {"type": "O", "orientation": "north", "x": 0, "y": 20},
            "spin": "none"}, "zenith": {"floor": 3, "clutch_lost": false, "last_clear": null}}),
    );
    let z = s.observation().unwrap().zenith.unwrap();
    assert_eq!(
        (z.floor, z.clutch_lost, z.last_clear, z.wounds.len()),
        (3, false, None, 20)
    );

    // malformed or out-of-place `zenith` attributes are errors that change nothing
    let before = s.observation();
    let o =
        json!({"location": {"type": "O", "orientation": "north", "x": 2, "y": 20}, "spin": "none"});
    for bad in [
        json!({"floor": 11}),
        json!({"floor": -1}),
        json!({"last_clear": {"lines": 5, "type": "I", "spin": "none"}}),
        json!({"last_clear": {"lines": 0, "type": "T", "spin": "none"}}),
        json!({"last_clear": {"lines": 1, "type": "X", "spin": "none"}}),
        json!({"last_clear": {"lines": 1, "type": "I", "spin": "half"}}),
        json!({"last_clear": 3}),
        json!({"blighted": "yes"}),
        json!(7),
    ] {
        let msg = json!({"type": "play", "move": o, "zenith": bad});
        assert_eq!(error_reason(&mut s, &msg), "invalid_message", "{bad}");
        assert_eq!(s.observation(), before, "{bad}");
    }
    let mut s = started();
    let msg = json!({"type": "play", "move": t_floor_move(), "zenith": {"floor": 1}});
    assert_eq!(error_reason(&mut s, &msg), "invalid_message");
    silent(&mut s, &json!({"type": "stop"}));
    let mut start = start_json();
    start["zenith"] = json!({});
    assert_eq!(error_reason(&mut s, &start), "invalid_message");
}

/// A clutch-raised spawn stays out of the topmost row, as `Game` raises it (else the piece blocks out); after an
/// All-Spin reversed dupe (`zenith.clutch_lost`) there is no clutch.
#[test]
fn the_clutch_keeps_the_spawn_out_of_the_top_row_and_is_lost_to_a_dupe() {
    let cell = |filled: bool| if filled { json!("G") } else { Value::Null };
    // row 0 full but for column 0; columns 3..=6 filled up to row `top`
    let board = |top: usize| -> Vec<Value> {
        (0..=top)
            .map(|y| {
                json!((0..10)
                    .map(|x| cell(if y == 0 { x > 0 } else { (3..=6).contains(&x) }))
                    .collect::<Vec<_>>())
            })
            .collect()
    };
    let well =
        json!({"location": {"type": "I", "orientation": "east", "x": 0, "y": 2}, "spin": "none"});
    let warlock = with_mods(preset("quick-play").unwrap(), &[ZenithMod::AllSpinReversed]);
    for (rules, top, clutch_lost, raised) in [
        (RuleConfig::default(), 37, None, true),
        (RuleConfig::default(), 38, None, false),
        (warlock.clone(), 30, Some(false), true),
        (warlock, 30, Some(true), false),
    ] {
        let ctx = format!("{} top {top} clutch lost {clutch_lost:?}", rules.name);
        let mut s = Session::new(config(rules.clone()));
        let r = one(
            &mut s,
            &json!({"type": "rules", "ruleset": rules, "profile": {"nodes": 300}}),
        );
        assert_eq!(r["type"], "ready", "{ctx}: {r}");
        let mut start = json!({"type": "start", "hold": null, "queue": ["I", "T"], "combo": 0,
            "back_to_back": false, "board": board(top)});
        if let Some(lost) = clutch_lost {
            start["zenith"] = json!({"clutch_lost": lost});
        }
        silent(&mut s, &start);
        silent(&mut s, &json!({"type": "play", "move": well}));
        let t = spawn_state(&rules, Piece::T);
        let t_top = cells(rules.kickset, Piece::T, t.rot)
            .iter()
            .map(|&(_, dy)| dy)
            .max()
            .unwrap();
        let current = s.observation().unwrap().current;
        if raised {
            // the stack ends at row top − 1 after the clear: the T rests on it, its nub in row top + 1
            assert_eq!(current.y + t_top, top as i8 + 1, "{ctx}");
        } else {
            assert_eq!(current, t, "{ctx}");
            assert_eq!(
                one(&mut s, &json!({"type": "suggest"}))["moves"],
                json!([]),
                "{ctx}"
            );
        }
    }
}

/// Double Hole reversed: a clear that sends lines and clears garbage rows blights the next one, as in `Game::lock`.
#[test]
fn quick_play_blight_carries_over_play() {
    let rules = Arc::new(with_mods(
        preset("quick-play").unwrap(),
        &[ZenithMod::DoubleHoleReversed],
    ));
    let mut game = (0..)
        .map(|seed| Game::new(rules.clone(), seed))
        .find(|g| g.current().unwrap().piece == Piece::I)
        .unwrap();
    // four garbage rows open in column 0: the I's quad clears them
    let mut board = Board::new(rules.board_width, rules.board_height);
    board.insert_garbage(0, 1, 4);
    game.set_board(board);
    let obs = Observation::from_game(&game, 0, vec![]);
    let mut s = Session::new(config((*rules).clone()));
    one(
        &mut s,
        &json!({"type": "rules", "ruleset": *rules, "profile": {"nodes": 300}}),
    );
    silent(&mut s, &start_msg(&game, &obs, &[], "unknown"));
    assert_eq!(s.observation(), Some(obs));
    let well =
        json!({"location": {"type": "I", "orientation": "east", "x": 0, "y": 2}, "spin": "none"});
    silent(&mut s, &json!({"type": "play", "move": well}));
    let state = from_location(
        rules.kickset,
        &serde_json::from_value(well["location"].clone()).unwrap(),
    );
    let result = game.lock(state.unwrap(), Spin::None, 0, true);
    assert!(result.garbage_cleared == 4 && result.sent.total() > 0);
    let got = s.observation().unwrap();
    assert!(got.zenith.as_ref().unwrap().blighted);
    let expected = Observation::from_game(&game, got.frame, vec![]);
    assert_eq!(got.zenith, expected.zenith);
    // the refill: four garbage rows again (their holes are the session's guess)
    assert_eq!(got.board.garbage_rows(), 4);
    assert_eq!(game.board().garbage_rows(), 4);
}

/// The session's spawn after a clearing `play` against `Game` on short boards whose stacks reach the topmost matrix rows
/// (`common::chimney_rows`, half the time with a sparse highest row): the clutch raises the next piece through the
/// stack, never into the topmost row (closed to the falling piece), or the spawn stays blocked, and the session's
/// position equals the game's.
#[test]
fn clutch_spawns_match_the_game_near_the_matrix_top() {
    let short = |width: u8, height: u8, kickset: KickSet| RuleConfig {
        board_width: width,
        board_height: height,
        kickset,
        ..RuleConfig::default()
    };
    let mut rng = Rng::new(99);
    let (mut raised, mut high, mut blocked) = (0, 0, 0);
    for rules in [
        short(5, 2, KickSet::SrsPlus),
        short(4, 1, KickSet::Srs),
        short(6, 3, KickSet::Ars),
        short(10, 4, KickSet::SrsPlus),
    ] {
        let rules = Arc::new(rules);
        let total = rules.board_height as usize + tb_engine::BUFFER_ROWS;
        let mut s = Session::new(config((*rules).clone()));
        one(
            &mut s,
            &json!({"type": "rules", "ruleset": *rules, "profile": {"nodes": 300}}),
        );
        let mut moves = Vec::new();
        for k in 0..150u32 {
            let mut game = Game::new(Arc::clone(&rules), k + 1);
            // the TBP board's top row is empty
            let reach = total - 1 - rng.below(3);
            let mut rows = chimney_rows(&mut rng, &rules, reach, game.current().unwrap());
            if rng.chance(0.5) {
                // a sparse highest row over a dense one: a raised piece may fit only by entering the topmost row
                rows[reach - 1] &= 1 << rng.below(rules.board_width as usize);
            }
            let mut board = Board::new(rules.board_width, rules.board_height);
            for (y, &r) in rows.iter().enumerate() {
                board.set_row(y, r, false);
            }
            game.set_board(board);
            let obs = Observation::from_game(&game, 0, vec![]);
            silent(&mut s, &start_msg(&game, &obs, &[], "unknown"));
            // (the session reads the set board's cells as garbage rows: compare the cells)
            let got = s.observation().unwrap();
            assert_eq!(
                (got.board.rows(), got.current),
                (obs.board.rows(), obs.current),
                "stack {k}"
            );
            generate(
                game.board(),
                &rules,
                game.current().unwrap(),
                GenOpts::default(),
                &mut moves,
            );
            // the last clearing placement in the list
            let clearing = moves.iter().copied().rev().find(|p| {
                let mut g = game.clone();
                g.lock(p.state, p.spin, 0, true).lines > 0
            });
            let Some(p) = clearing else {
                silent(&mut s, &json!({"type": "stop"}));
                continue;
            };
            let mv = json!({"location": to_location(rules.kickset, p.state), "spin": p.spin});
            game.lock(p.state, p.spin, 0, true);
            silent(&mut s, &json!({"type": "play", "move": mv, "frame": 0}));
            let got = s.observation().unwrap();
            let ctx = format!("{} stack {k}", rules.name);
            assert_eq!(got.board.rows(), game.board().rows(), "{ctx}");
            if game.is_dead() {
                blocked += 1;
                // blocked out: the session keeps the colliding spawn (no placement from it)
                assert_eq!(got.current, spawn_state(&rules, got.current.piece), "{ctx}");
                assert!(collides(&got.board, &rules, got.current), "{ctx}");
            } else {
                let cur = game.current().unwrap();
                assert_eq!(got.current, cur, "{ctx}");
                raised += (game.entry().clutch > 0) as u32;
                let top_cell = cells(rules.kickset, cur.piece, cur.rot)
                    .iter()
                    .map(|&(_, dy)| cur.y as i32 + dy as i32)
                    .max()
                    .unwrap();
                high += (top_cell + 2 == total as i32) as u32;
            }
            silent(&mut s, &json!({"type": "stop"}));
        }
    }
    eprintln!("{raised} raised ({high} to the row below the top), {blocked} blocked");
    assert!(
        raised > 100 && high > 20 && blocked > 20,
        "{raised} {high} {blocked}"
    );
}

/// The session spawns at the floor exactly when the game does under 20G: gravity at least the board height
/// (`Is20G`), the threshold included.
#[test]
fn spawns_drop_at_twenty_g_from_the_board_height_on() {
    for (gravity, floor) in [(19.9, false), (20.0, true), (25.0, true)] {
        let rules = Arc::new(RuleConfig {
            gravity: tb_engine::config::Ramp::constant(gravity),
            ..RuleConfig::default()
        });
        let game = Game::new(Arc::clone(&rules), 3);
        let obs = Observation::from_game(&game, 0, vec![]);
        assert_eq!(obs.twenty_g, floor, "gravity {gravity}");
        let cur = game.current().unwrap();
        assert_eq!(cur == drop_to_floor(game.board(), &rules, cur), floor);
        let mut s = Session::new(config((*rules).clone()));
        one(
            &mut s,
            &json!({"type": "rules", "ruleset": *rules, "profile": {"nodes": 300}}),
        );
        silent(&mut s, &start_msg(&game, &obs, &[], "unknown"));
        assert_eq!(
            s.observation().unwrap().current,
            obs.current,
            "gravity {gravity}"
        );
    }
}

/// A session on each 20G ruleset (`common::twenty_g_rulesets`) plays whole games: the frontend keeps a real game (a
/// one-seat `Match`; in Quick Play its floors, the Gravity reversed gravity and the gravity grace), sends the whole
/// position before every `suggest` (with `"current"` when the clutch raised or rising lines pushed the piece), executes
/// the suggested key presses as the path contract says (20G: through the realtime Controller, `execute_twenty_g`;
/// during the grace: `replay`) and plays the move — every piece, raised or pushed ones included. The session's 20G must be
/// the game's, every move must be one `Match::lock` accepts and the keys must lock exactly it; garbage arrives until
/// the game ends in a top-out.
#[test]
fn twenty_g_sessions_play_legal_games_to_their_end() {
    const FPP: u32 = 20;
    for (name, rules) in common::twenty_g_rulesets() {
        let rules = Arc::new(rules);
        let hard = rules.allow_hard_drop;
        let mut s = Session::new(config((*rules).clone()));
        let ready = one(
            &mut s,
            &json!({"type": "rules", "randomizer": "seven_bag", "ruleset": *rules,
                    "profile": {"nodes": 1500, "think_ms": 0}}),
        );
        assert_eq!(ready["type"], "ready", "{name}: {ready}");
        let mut rng = Rng::new(77);
        let (mut moves, mut twenty_g_moves, mut chords, mut raised) = (0, 0, 0, 0);
        for game_no in 0..3u32 {
            let ctx = format!("{name} game {game_no}");
            let mut m = tb_engine::versus::Match::new(Arc::clone(&rules), 1, 40 + game_no);
            let mut last: Option<u32> = None;
            let mut ended = false;
            for _ in 0..3000 {
                // the next lock: FPP frames after the last one, the piece in play
                let due = last.map_or(0, |l| l + FPP);
                m.advance_to(due.max(m.frame()));
                while m.game(0).current().is_none() && !m.finished() {
                    m.advance_to(m.frame() + 1);
                }
                if m.finished() {
                    ended = true;
                    break;
                }
                let obs = Observation::from_match(&m, 0);
                silent(&mut s, &start_msg(m.game(0), &obs, &[], "seven_bag"));
                let seen = s.observation().unwrap();
                assert_eq!(seen.twenty_g, obs.twenty_g, "{ctx} frame {}", m.frame());
                // (a piece that spawned during the grace has not fallen in the Match yet: 20G slams it first)
                let slammed = |c| {
                    if obs.twenty_g {
                        drop_to_floor(&obs.board, &rules, c)
                    } else {
                        c
                    }
                };
                let entry = m.game(0).entry();
                if slammed(seen.current) != slammed(obs.current)
                    && (entry.clutch > 0 || entry.pushed > 0)
                {
                    // A piece the clutch raised or rising lines pushed up near the top: the session's spawn cannot
                    // know it (rising lines are not part of a TBP position), so the frontend states it in "current".
                    raised += 1;
                    let mut msg = start_msg(m.game(0), &obs, &[], "seven_bag");
                    msg["current"] = json!(to_location(rules.kickset, obs.current));
                    silent(&mut s, &msg);
                    let seen = s.observation().unwrap();
                    assert_eq!(seen.current, obs.current, "{ctx} frame {}", m.frame());
                }
                let seen = s.observation().unwrap();
                assert_eq!(
                    slammed(seen.current),
                    slammed(obs.current),
                    "{ctx} frame {}",
                    m.frame()
                );
                let reply = one(&mut s, &json!({"type": "suggest"}));
                let Some(mv) = reply["moves"].as_array().unwrap().first().cloned() else {
                    panic!("{ctx}: the bot forfeited a live game");
                };
                let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
                let spin: Spin = serde_json::from_value(mv["spin"].clone()).unwrap();
                let (hold, inputs) = parse_inputs(&reply["move_info"]["inputs"]);
                let state = from_location(rules.kickset, &loc).unwrap();
                let (end, end_spin) = if obs.twenty_g {
                    let (req, _) = execute_twenty_g(m.game(0), hold, &inputs);
                    twenty_g_moves += 1;
                    chords += inputs.windows(2).any(|w| {
                        matches!(w[0], Input::Cw | Input::Ccw | Input::Flip)
                            && w[1] != Input::HardDrop
                    }) as u32;
                    (req.state, req.spin)
                } else {
                    let mut g = m.game(0).clone();
                    if hold {
                        assert!(g.hold(), "{ctx}");
                    }
                    replay(g.board(), &rules, g.current().unwrap(), &inputs)
                };
                assert!(
                    same_cells(&rules, end, state) && end_spin == spin,
                    "{ctx}: {inputs:?} lock {end:?} {end_spin:?}, the move is {mv}"
                );
                if hold {
                    assert!(m.hold(0), "{ctx}");
                }
                m.lock(0, tb_engine::movegen::Placement { state, spin }, hard)
                    .unwrap_or_else(|e| panic!("{ctx}: Match::lock refuses {mv}: {e:?}"));
                last = Some(m.frame());
                moves += 1;
                // garbage, more and more of it
                if rng.chance(0.4) {
                    let amount = 1 + rng.below(1 + moves / 50) as u16;
                    let g = m.game_mut(0);
                    if rules.mode == Mode::QuickPlay {
                        let f = g.frame();
                        g.receive_active(amount, 1, f, 0);
                    } else {
                        let f = g.frame();
                        g.receive_garbage(amount, 0, f);
                    }
                }
            }
            assert!(
                ended && m.game(0).is_dead(),
                "{ctx}: the game did not end in a top-out"
            );
        }
        eprintln!(
            "{name}: {moves} moves, {twenty_g_moves} under 20G, {chords} with keys after a rotation, \
             {raised} raised or pushed pieces stated by \"current\""
        );
        assert!(
            twenty_g_moves > 100
                && chords > 0
                && (raised > 0) == (rules.mode == tb_engine::config::Mode::QuickPlay),
            "{name}"
        );
    }
}

/// The session's 20G flag is the engine's (`Observation::from_match`: the effective gravity at the lock against the
/// board height) for a frontend that sends `frame` and `zenith.floor`: frame by frame through the gravity grace of a
/// Quick Play run (240 frames from floor 1, the effective gravity ramping up), then over a game a bot plays up to
/// floor 3; on boards lower than 20, with the Gravity mod's floor bumps, and outside Quick Play.
#[test]
fn the_twenty_g_flag_follows_the_effective_gravity() {
    let qp = preset("quick-play").unwrap();
    let reversed = with_mods(qp.clone(), &[ZenithMod::GravityReversed]);
    let gravity_mod = |base: f64| {
        let mut r = with_mods(qp.clone(), &[ZenithMod::Gravity]);
        r.gravity.base = base;
        r
    };
    let cases = [
        ("Gravity reversed", reversed.clone(), true),
        (
            "Gravity reversed, 12 rows",
            RuleConfig {
                board_height: 12,
                ..reversed
            },
            true,
        ),
        // 20G from the end of the grace (the floor 1 bump), and from floor 2 (its bump) on
        ("Gravity, base 19.6", gravity_mod(19.6), true),
        ("Gravity, base 19.3", gravity_mod(19.3), true),
        ("quick play", qp.clone(), false),
        (
            "custom, gravity 12, 12 rows",
            RuleConfig {
                gravity: tb_engine::config::Ramp::constant(12.0),
                board_height: 12,
                ..RuleConfig::default()
            },
            true,
        ),
    ];
    for (name, rules, reaches) in cases {
        assert!(rules.validate().is_ok(), "{name}");
        let quick_play = rules.mode == tb_engine::config::Mode::QuickPlay;
        let mut s = Session::new(config(rules.clone()));
        let ready = one(&mut s, &json!({"type": "rules", "ruleset": rules}));
        assert_eq!(ready["type"], "ready", "{name}: {ready}");
        let rules = Arc::new(rules);
        let profile = Profile {
            nodes: 1000,
            ..*Profiles::builtin().get("max").unwrap()
        };
        let mut bot = Bot::new(Arc::clone(&rules), Weights::default(), profile, 1);
        let mut m = tb_engine::versus::Match::new(Arc::clone(&rules), 1, 5);
        let (mut checked, mut on, mut floor) = (0, 0, 0);
        let mut check = |m: &tb_engine::versus::Match| {
            let obs = Observation::from_match(m, 0);
            silent(&mut s, &start_msg(m.game(0), &obs, &[], "unknown"));
            assert_eq!(
                s.observation().unwrap().twenty_g,
                obs.twenty_g,
                "{name} frame {}: floor {:?}, effective gravity {}",
                m.frame(),
                obs.zenith.as_ref().map(|z| z.floor),
                m.game(0).effective_gravity()
            );
            obs
        };
        let mut count = |obs: &Observation| {
            checked += 1;
            on += obs.twenty_g as u32;
            obs.zenith.as_ref().map_or(0, |z| z.floor)
        };
        for f in 0..=300 {
            m.advance_to(f);
            floor = count(&check(&m));
        }
        for _ in 0..2_000 {
            if floor >= 3 || m.finished() {
                break;
            }
            m.advance_to(m.frame() + 20);
            while m.game(0).current().is_none() && !m.finished() {
                m.advance_to(m.frame() + 1);
            }
            if m.finished() {
                break;
            }
            let obs = check(&m);
            floor = count(&obs);
            let mv = bot.suggest(&obs, &mut || false).unwrap();
            if mv.hold {
                assert!(m.hold(0), "{name}");
            }
            m.lock(0, mv.placement, rules.allow_hard_drop).unwrap();
        }
        eprintln!("{name}: {checked} positions, {on} under 20G, floor {floor}");
        assert_eq!(on > 0, reaches, "{name}");
        assert!(floor >= 3 || !quick_play, "{name}: floor {floor}");
    }
}

/// The `twenty_g` attribute states the game's effective gravity (levels, Zen, Quick Play mods raise it above the
/// ruleset's ramp): the piece then spawns at the floor and the search plans 20G movement; `play` derives it again
/// from the ruleset unless the message states it.
#[test]
fn the_twenty_g_attribute_overrides_the_ruleset_s_gravity() {
    let rules = RuleConfig::default();
    let floor = |s: &Session| {
        let obs = s.observation().unwrap();
        (
            obs.twenty_g,
            obs.current == drop_to_floor(&obs.board, &rules, obs.current),
        )
    };
    let mut s = started();
    assert_eq!(floor(&s), (false, false));
    let mut msg = start_json();
    msg["twenty_g"] = json!(true);
    silent(&mut s, &msg);
    assert_eq!(floor(&s), (true, true));
    let r = one(&mut s, &json!({"type": "suggest"}));
    let mv = &r["moves"][0];
    let obs = s.observation().unwrap();
    let mut moves = Vec::new();
    let opts = GenOpts {
        twenty_g: true,
        no_soft_drop: false,
    };
    let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
    let from = if loc.piece == obs.current.piece {
        obs.current
    } else {
        drop_to_floor(&obs.board, &rules, spawn_state(&rules, loc.piece))
    };
    generate(&obs.board, &rules, from, opts, &mut moves);
    let state = from_location(rules.kickset, &loc).unwrap();
    assert!(
        moves.iter().any(|p| same_cells(&rules, p.state, state)),
        "{mv} is not a 20G placement"
    );
    silent(&mut s, &json!({"type": "play", "move": t_floor_move()}));
    assert_eq!(floor(&s), (false, false));
    silent(
        &mut s,
        &json!({"type": "play", "move": {"location": {"type": "I", "orientation": "north", "x": 1, "y": 1}, "spin": "none"}, "twenty_g": true}),
    );
    assert_eq!(floor(&s), (true, true));
    msg["twenty_g"] = json!(false);
    silent(&mut s, &msg);
    assert_eq!(floor(&s), (false, false));
}

/// The `current` attribute places the piece to place where the game has it (raised by the clutch, pushed up by
/// rising garbage) instead of at its spawn; a location for another piece or one that overlaps is refused and
/// changes nothing; `play` spawns the next piece again.
#[test]
fn the_current_attribute_places_the_falling_piece() {
    let rules = RuleConfig::default();
    let mut s = started();
    let spawned = s.observation().unwrap().current;
    let raised = PieceState {
        y: spawned.y + 2,
        ..spawned
    };
    let mut msg = start_json();
    msg["current"] = serde_json::to_value(to_location(rules.kickset, raised)).unwrap();
    silent(&mut s, &msg);
    assert_eq!(s.observation().unwrap().current, raised);
    let r = one(&mut s, &json!({"type": "suggest"}));
    assert!(!r["moves"].as_array().unwrap().is_empty(), "{r}");
    // the stack reaches over the spawn: without `current` nothing fits (no clutch after a start), with it the
    // piece is placed from where the game holds it
    let mut tall = start_json();
    let mut rows = vec![json!(["G", "G", "G", "G", null, "G", "G", "G", "G", "G"]); 22];
    rows.extend(empty_rows(18));
    tall["board"] = json!(rows);
    let before = s.observation();
    for (bad, piece) in [(spawned, "I"), (spawned, "T")] {
        let mut m = tall.clone();
        m["current"] = serde_json::to_value(to_location(rules.kickset, bad)).unwrap();
        m["current"]["type"] = json!(piece);
        assert_eq!(error_reason(&mut s, &m), "invalid_position", "{piece}");
        assert_eq!(s.observation(), before);
    }
    silent(&mut s, &tall);
    assert_eq!(one(&mut s, &json!({"type": "suggest"}))["moves"], json!([]));
    // the lowest raised state that fits
    let above = (1..8)
        .map(|k| PieceState {
            y: spawned.y + k,
            ..spawned
        })
        .find(|&a| {
            tall["current"] = serde_json::to_value(to_location(rules.kickset, a)).unwrap();
            send(&mut s, &tall).is_empty()
        })
        .expect("a raised T fits");
    assert!(above.y > spawned.y, "{above:?}");
    assert_eq!(s.observation().unwrap().current, above);
    let r = one(&mut s, &json!({"type": "suggest"}));
    let mv = r["moves"][0].clone();
    assert!(mv.is_object(), "{r}");
    silent(
        &mut s,
        &json!({"type": "play", "move": {"location": mv["location"], "spin": mv["spin"]}}),
    );
    assert_ne!(s.observation().map(|o| o.current), Some(above));
}

/// The garbage state a player sees, stated by the frontend: the meter's phases and flight (`hit_frame`, `delay`,
/// `phase`, `shielded`, `windup` per item), the lines still rising and the entry lock, the stored target bonus and
/// the messiness in effect reach the observation as stated; `play` resets the rising lines and the entry lock, keeps
/// the messiness and derives the bonus; out-of-range values are refused and change nothing.
#[test]
fn the_garbage_state_attributes_reach_the_observation() {
    let mut s = started();
    let base = s.observation().unwrap();
    assert_eq!(
        (base.entering, base.entry_locked_until, base.garbage_bonus),
        (0, 0, 0.0)
    );
    let rules = RuleConfig::default();
    assert_eq!(
        base.messiness,
        (
            rules.garbage.messiness_change,
            rules.garbage.messiness_inner
        )
    );
    let mut msg = start_json();
    msg["incoming"] = json!([
        {"amount": 3, "ready_frame": 300, "sender": 1, "hit_frame": 60, "delay": 120, "phase": "danger"},
        {"amount": 2, "ready_frame": 1_000_000, "sender": 1, "hit_frame": null, "windup": true},
        {"amount": 1, "ready_frame": 50},
        {"amount": 4, "ready_frame": 70, "shielded": true},
    ]);
    msg["entering"] = json!(2);
    msg["entry_locked_until"] = json!(44);
    msg["garbage_bonus"] = json!(1.5);
    msg["messiness"] = json!([0.85, 0.34]);
    silent(&mut s, &msg);
    let obs = s.observation().unwrap();
    let meter = [
        Incoming {
            hit_frame: Some(60),
            delay: 120,
            phase: tb_bot::Phase::Danger,
            ..Incoming::ready_at(3, 300, 1)
        },
        Incoming {
            hit_frame: None,
            windup: true,
            ..Incoming::ready_at(2, 1_000_000, 1)
        },
        Incoming::ready_at(1, 50, 0),
        Incoming {
            shielded: true,
            ..Incoming::ready_at(4, 70, 0)
        },
    ];
    assert_eq!(obs.incoming, meter);
    assert_eq!(
        (
            obs.entering,
            obs.entry_locked_until,
            obs.garbage_bonus,
            obs.messiness
        ),
        (2, 44, 1.5, (0.85, 0.34))
    );
    for (key, bad) in [
        // (above 1 is legal: tank messiness of high Messy reversed / All-Spin reversed floors)
        ("messiness", json!([-0.5, 0.1])),
        ("messiness", json!([0.1, f64::NAN])),
        ("messiness", json!([0.1])),
        ("garbage_bonus", json!(-1.0)),
        ("entry_locked_until", json!(1u32 << 30)),
        ("entering", json!(-1)),
    ] {
        let mut m = start_json();
        m[key] = bad.clone();
        assert_eq!(error_reason(&mut s, &m), "invalid_message", "{key}: {bad}");
        assert_eq!(s.observation().unwrap(), obs, "{key}: {bad}");
    }
    silent(&mut s, &json!({"type": "play", "move": t_floor_move()}));
    let next = s.observation().unwrap();
    assert_eq!((next.entering, next.entry_locked_until), (0, 0));
    assert_eq!(next.messiness, (0.85, 0.34));
}

/// `suggestion.wasted`: how many of `move_info.inputs` a finesse error added (a redundant shift pair before the
/// path), 0 without one; the move itself is the same.
#[test]
fn suggestions_report_the_keys_a_finesse_error_wasted() {
    let suggest = |finesse_error: f64| {
        let mut s = Session::new(config(RuleConfig::default()));
        let r = one(
            &mut s,
            &json!({"type": "rules", "profile": {"nodes": 300, "finesse_error": finesse_error}}),
        );
        assert_eq!(r["type"], "ready");
        silent(&mut s, &start_json());
        one(&mut s, &json!({"type": "suggest"}))
    };
    let keys = |r: &Value| -> Vec<String> {
        let v = r["move_info"]["inputs"].as_array().unwrap();
        v.iter()
            .map(|k| k.as_str().unwrap().to_string())
            .filter(|k| k != "hold")
            .collect()
    };
    let (clean, sloppy) = (suggest(0.0), suggest(1.0));
    assert_eq!(clean["moves"], sloppy["moves"]);
    assert_eq!(clean["wasted"], 0);
    assert_eq!(sloppy["wasted"], 2);
    let (a, b) = (keys(&clean), keys(&sloppy));
    assert_eq!(b[2..], a[..]);
    assert!(
        b[..2] == ["left", "right"] || b[..2] == ["right", "left"],
        "{b:?}"
    );
}

/// The pin of `WeightSets::for_rules` in TBP (TUNING.md *Which set each preset plays*): under Quick Play's mod
/// Double Hole reversed the bot plays the hand-set seed whatever member the weight sets hold for `quick-play`, from a
/// `rules` message's ruleset or from the session's own rules, and a `weights` patch merges onto the seed; without the
/// mod the member plays.
#[test]
fn double_hole_reversed_plays_the_hand_set_seed() {
    let tuned = Weights {
        height: 3.0,
        bumpiness: 3.0,
        ..Weights::default()
    };
    let member = WeightSets([("quick-play".to_string(), tuned)].into());
    let plain = preset("quick-play").unwrap();
    let modded = with_mods(plain.clone(), &[ZenithMod::DoubleHoleReversed]);
    // the first suggestion of a session: weight sets, its own rules, the message's ruleset, a weights patch
    let first = |sets: &WeightSets,
                 own: &RuleConfig,
                 ruleset: Option<&RuleConfig>,
                 patch: Value| {
        let mut s = Session::new(Config {
            weights: sets.clone(),
            ..config(own.clone())
        });
        let mut msg = json!({"type": "rules", "randomizer": "seven_bag", "profile": {"nodes": 2000, "think_ms": 0}});
        if let Some(r) = ruleset {
            msg["ruleset"] = json!(r);
        }
        if !patch.is_null() {
            msg["weights"] = patch;
        }
        assert_eq!(one(&mut s, &msg)["type"], "ready", "{msg}");
        silent(&mut s, &start_json());
        one(&mut s, &json!({"type": "suggest"}))["moves"][0].clone()
    };
    let seed = WeightSets::default();
    for rules in [&plain, &modded] {
        let (seed_move, tuned_move) = (
            first(&seed, rules, Some(rules), Value::Null),
            first(&seed, rules, Some(rules), json!(tuned)),
        );
        // the two sets choose different first moves here
        assert_ne!(seed_move, tuned_move);
        let expected = if rules.mods.is_empty() {
            &tuned_move
        } else {
            &seed_move
        };
        let default_rules = RuleConfig::default();
        assert_eq!(
            &first(&member, &default_rules, Some(rules), Value::Null),
            expected
        );
        assert_eq!(&first(&member, rules, None, Value::Null), expected);
        // a patch merges onto the set the ruleset plays (under the mod the seed): seed + this patch = `tuned`
        assert_eq!(
            first(
                &member,
                rules,
                Some(rules),
                json!({"height": 3.0, "bumpiness": 3.0})
            ),
            tuned_move
        );
    }
}

/// A room's options as TETR.IO sends them to a player (`tetra league` preset values), plus options of the game
/// that the importer does not know.
fn league_room_options() -> Value {
    serde_json::from_str(
        r#"{
        "version": 19, "seed": 1234, "bagtype": "7-bag", "spinbonuses": "all-mini+", "allow180": true,
        "kickset": "SRS+", "allow_harddrop": true, "display_next": true, "display_hold": true, "nextcount": 5,
        "are": 0, "lineclear_are": 0, "g": 0.02, "gincrease": 0.0035, "gmargin": 7200, "garbagemultiplier": 1,
        "garbageblocking": "combo blocking", "garbagemargin": 10800, "garbageincrease": 0.008, "locktime": 30,
        "garbagespeed": 20, "garbagecap": 8, "garbagecapincrease": 0, "garbagecapmax": 40, "manual_allowed": false,
        "b2bchaining": false, "b2bcharging": true, "combotable": "multiplier", "clutch": true, "passthrough": "zero",
        "nolockout": true, "boardwidth": 10, "boardheight": 20, "allclears": true, "usebombs": false,
        "username": "bot", "handling": {"das": 2, "arr": 0, "sdf": 20, "dcd": 0, "safelock": false,
            "cancel": false, "may20g": true, "irs": "off", "ihs": "off"}
        }"#,
    )
    .unwrap()
}

#[test]
fn tetrio_options_are_imported_like_the_engine_imports_them() {
    let options = league_room_options();
    let imported = RuleConfig::from_tetrio_options(&options).unwrap();
    let mut by_options = Session::new(config(RuleConfig::default()));
    let ready = one(
        &mut by_options,
        &json!({"type": "rules", "tetrio_options": options, "profile": {"nodes": 800, "think_ms": 0}}),
    );
    assert_eq!(ready, json!({"type": "ready", "ignored": []}));
    let mut by_ruleset = Session::new(config(RuleConfig::default()));
    let ready = one(
        &mut by_ruleset,
        &json!({"type": "rules", "ruleset": imported, "profile": {"nodes": 800, "think_ms": 0}}),
    );
    assert_eq!(ready, json!({"type": "ready"}));
    // the same rules play the same moves
    let start = json!({
        "type": "start", "hold": null, "queue": ["T", "I", "O", "S", "Z", "L", "J"], "combo": 0,
        "back_to_back": false, "board": empty_rows(40),
    });
    for s in [&mut by_options, &mut by_ruleset] {
        silent(s, &start);
    }
    for _ in 0..3 {
        let a = one(&mut by_options, &json!({"type": "suggest"}));
        let b = one(&mut by_ruleset, &json!({"type": "suggest"}));
        assert_eq!(a, b);
        assert!(a["moves"][0].is_object(), "{a}");
        let play = json!({"type": "play", "move": a["moves"][0]});
        silent(&mut by_options, &play);
        silent(&mut by_ruleset, &play);
    }
}

#[test]
fn unknown_tetrio_options_are_ignored_and_listed() {
    let mut options = league_room_options();
    options["no_such_option"] = json!(3);
    options["another_new_option"] = json!("x");
    let mut s = Session::new(config(RuleConfig::default()));
    let ready = one(&mut s, &json!({"type": "rules", "tetrio_options": options}));
    assert_eq!(ready["type"], "ready", "{ready}");
    assert_eq!(
        ready["ignored"],
        json!(["another_new_option", "no_such_option"])
    );
    silent(&mut s, &start_json());
    assert_eq!(
        one(&mut s, &json!({"type": "suggest"}))["type"],
        "suggestion"
    );
}

#[test]
fn unsupported_tetrio_options_are_refused_by_name() {
    let mut options = league_room_options();
    options["usebombs"] = json!(true);
    options["boardbuffer"] = json!(30);
    options["no_such_option"] = json!(1);
    let mut s = Session::new(config(RuleConfig::default()));
    let r = one(&mut s, &json!({"type": "rules", "tetrio_options": options}));
    assert_eq!(r["reason"], "unsupported_rules", "{r}");
    let detail = r["detail"].as_str().unwrap();
    assert!(detail.contains("boardbuffer"), "{detail}");
    assert!(detail.contains("bomb"), "{detail}");
    // an unknown option is not a reason to refuse
    assert!(!detail.contains("no_such_option"), "{detail}");
    // a refused rules message leaves no rules in force
    assert_eq!(error_reason(&mut s, &start_json()), "unexpected_message");
    for bad in [
        json!({"type": "rules", "tetrio_options": 5}),
        json!({"type": "rules", "tetrio_options": {}, "ruleset": "tetra-league-s2"}),
    ] {
        assert_eq!(error_reason(&mut s, &bad), "invalid_message", "{bad}");
    }
}

/// `move_info.missed` says what a training level let go on purpose, absent otherwise, and `key_times` (whole
/// milliseconds) has one entry per entry of `move_info.inputs`, the last one at `time`. A quad given up (`miss` 1),
/// a weaker placement (`mistake_every` 1, `mistake_size` 1: the median root move), a skimmed line (`skim` 1), a
/// finishing blow let go (`miss` 1 against an opponent our triple kills).
#[test]
fn tbp_reports_what_was_let_go_and_the_key_times() {
    let row = |s: &str| -> Value {
        json!(s
            .chars()
            .map(|c| (c == 'X').then_some("G"))
            .collect::<Vec<_>>())
    };
    let empty = || json!(vec![Value::Null; 10]);
    let board = |rows: &[&str]| -> Vec<Value> {
        let mut b: Vec<Value> = rows.iter().map(|r| row(r)).collect();
        b.resize_with(40, empty);
        b
    };
    let base = *Profiles::builtin().get("train-b").unwrap();
    let with = |miss: f32, every: u32| Profile {
        human: Some(tb_bot::Human {
            miss,
            miss_four_lines: None,
            miss_t_spin: None,
            miss_spin: None,
            mistake_every: every,
            mistake_size: 1.0,
            ..base.human.unwrap()
        }),
        ..base
    };
    let ask = |profile: Profile, start: Value| -> Value {
        let mut s = Session::new(Config {
            rules: RuleConfig::default(),
            profiles: Profiles::builtin(),
            profile,
            weights: WeightSets::default(),
            seed: 3,
        });
        let r = s.handle(
            &json!({"type": "rules", "profile": profile}).to_string(),
            &mut || false,
        );
        assert!(r[0].contains("ready"), "{r:?}");
        assert!(s.handle(&start.to_string(), &mut || false).is_empty());
        let r = s.handle(r#"{"type":"suggest"}"#, &mut || false);
        let v: Value = serde_json::from_str(&r[0]).unwrap();
        let at: Vec<u64> = serde_json::from_value(v["key_times"].clone()).unwrap();
        let inputs = v["move_info"]["inputs"].as_array().unwrap();
        assert_eq!(at.len(), inputs.len(), "{v}");
        assert_eq!(Some(at[at.len() - 1]), v["time"].as_u64(), "{v}");
        assert!(at.windows(2).all(|w| w[1] > w[0]), "{v}");
        v
    };
    // a quad ready in the right well, a garbage row below it (no all clear)
    let quad = board(&[
        "XXXXXXXX.X",
        "XXXXXXXXX.",
        "XXXXXXXXX.",
        "XXXXXXXXX.",
        "XXXXXXXXX.",
    ]);
    let start_with = |queue: [&str; 6], b: &Vec<Value>| {
        json!({"type": "start", "hold": null, "queue": queue, "combo": 0,
            "back_to_back": false, "board": b})
    };
    let start = |b: &Vec<Value>| start_with(["I", "O", "S", "Z", "L", "J"], b);
    let taken = ask(with(0.0, 0), start(&quad));
    assert!(taken["move_info"].get("missed").is_none(), "{taken}");
    let given = ask(with(1.0, 0), start(&quad));
    assert_eq!(
        given["move_info"]["missed"],
        json!({"what": "chance", "piece": "I", "lines": 4, "spin": "none", "all_clear": false}),
        "{given}"
    );
    assert_eq!(given["moves"][0]["location"]["type"], "I", "{given}");
    // a weaker placement on an empty board (never of the I): about the median root move's loss
    let weaker = ask(
        with(0.0, 1),
        start_with(["O", "L", "S", "Z", "I", "J"], &board(&[])),
    );
    let m = &weaker["move_info"]["missed"];
    assert_eq!(m["what"], "placement", "{weaker}");
    let loss = m["loss"].as_f64().unwrap();
    assert!((0.85..=1.15).contains(&loss), "{weaker}");
    assert!(
        ((loss * 100.0).round() - loss * 100.0).abs() < 1e-9,
        "two decimals: {weaker}"
    );
    // a line skimmed: one two-wide gap in the bottom row, a stack to build on beside it
    let ledge = board(&["XXXX..XXXX", "XXXX...XXX", "XX.......X"]);
    let skimming = |skim: f32| {
        let mut p = with(0.0, 0);
        p.human.as_mut().unwrap().skim = skim;
        ask(p, start_with(["O", "I", "S", "Z", "L", "J"], &ledge))
    };
    let built = skimming(0.0);
    assert!(built["move_info"].get("missed").is_none(), "{built}");
    let skimmed = skimming(1.0);
    assert_eq!(
        skimmed["move_info"]["missed"],
        json!({"what": "skim"}),
        "{skimmed}"
    );
    assert_ne!(skimmed["moves"], built["moves"]);
    // a finishing blow: our I in a three-row well sends 2 lines, enough against an opponent at 19 rows whose meter
    // holds 2 (tests/opponents.rs `takes_a_lethal_spike`)
    let well = |rows: usize| board(&vec!["XXXXXXXXX."; rows]);
    let blow = |miss: f32| {
        let mut st = json!({"type": "start", "hold": null, "queue": ["I", "S", "Z", "L", "J", "T"], "combo": 0,
            "back_to_back": true, "b2b": 2, "board": well(3), "frame": 100, "targeted_by": 1,
            "opponents": [{"board": well(19), "hold": null, "queue": ["O", "O", "O", "O", "O", "O"], "combo": 0,
                "back_to_back": false, "pending": 2, "alive": true, "targets_me": true, "pps": 3.0}]});
        st["frame"] = json!(100);
        ask(with(miss, 0), st)
    };
    let kill = blow(0.0);
    assert_eq!(kill["move_info"]["kill"], true, "{kill}");
    let spared = blow(1.0);
    assert_eq!(spared["move_info"]["kill"], false, "{spared}");
    assert_eq!(
        spared["move_info"]["missed"],
        json!({"what": "finish"}),
        "{spared}"
    );
    assert_ne!(spared["moves"], kill["moves"]);
}

/// The open well over TBP: a frontend that sends every position with its own `start` (the arena's worker, `room/`) gets
/// the moves of the `Driver` (turbo, the bench), though these depend on what the bot let go before: an open well given
/// up once is taken the next time. Asking again for the same piece changes nothing, and a new game starts afresh. A
/// session that takes over in mid-game (a bot program started anew) gives the same answers once it is told `well_left`.
#[test]
fn a_session_remembers_an_open_well_over_start_messages() {
    let rules = Arc::new(RuleConfig::default());
    let base = *Profiles::builtin().get("train-b").unwrap();
    let profile = Profile {
        human: Some(tb_bot::Human {
            miss_four_lines: Some(1.0),
            miss_t_spin: Some(0.0),
            miss_spin: Some(0.0),
            mistake_every: 0,
            skim: 0.0,
            ..base.human.unwrap()
        }),
        ..base
    };
    let session = || {
        let mut s = Session::new(config(RuleConfig::default()));
        let msg =
            json!({"type": "rules", "profile": profile, "seed": 5, "randomizer": "seven_bag"});
        assert_eq!(one(&mut s, &msg)["type"], "ready");
        s
    };
    let mut s = session();
    let w = WeightSets::default().for_rules(&rules);
    let (mut left, mut taken) = (0, 0);
    for seed in 1..=4 {
        let mut m = Match::new(Arc::clone(&rules), 1, seed);
        let bot = tb_bot::Bot::new(Arc::clone(&rules), w, profile, 5);
        let mut d = tb_bot::Driver::new(bot, 0, profile.pps);
        // the session's answer to the observation whose move waits for its frame
        let mut asked: Option<Value> = None;
        let (mut before, mut known) = (false, false);
        while m.game(0).pieces() < 200 {
            let Some(f) = d.due(&m) else { break };
            m.advance_to(f);
            if d.due(&m) != Some(m.frame()) || m.game(0).current().is_none() {
                continue;
            }
            if asked.is_none() {
                let start = start_msg(m.game(0), &d.observe(&m), &[], "seven_bag");
                silent(&mut s, &start);
                let first = one(&mut s, &json!({"type": "suggest"}));
                assert_eq!(
                    first,
                    one(&mut s, &json!({"type": "suggest"})),
                    "asked again"
                );
                silent(&mut s, &start);
                assert_eq!(
                    first,
                    one(&mut s, &json!({"type": "suggest"})),
                    "sent again"
                );
                let (mut other, mut told) = (session(), start);
                told["well_left"] = json!(known);
                silent(&mut other, &told);
                assert_eq!(
                    first,
                    one(&mut other, &json!({"type": "suggest"})),
                    "another session"
                );
                known = first["move_info"].get("well_left").is_some();
                asked = Some(first);
            }
            let Some(want) = d.think(&m) else { continue };
            let got = asked.take().unwrap();
            let at = format!("seed {seed} piece {}", m.game(0).pieces());
            let loc: Location =
                serde_json::from_value(got["moves"][0]["location"].clone()).unwrap();
            assert_eq!(
                spec_cells(&loc),
                our_cells(rules.kickset, want.placement.state),
                "{at}"
            );
            let missed = got["move_info"].get("missed").is_some();
            assert_eq!(missed, want.info.missed.is_some(), "{at}: {got}");
            if want.info.chance == Some(tb_bot::Chance::FourLines) {
                assert!(!(missed && before), "{at}: left twice running");
                assert_eq!(known, missed, "{at}: {got}");
                before = missed;
                left += missed as u32;
                taken += !missed as u32;
            }
            d.play(&mut m, &want);
        }
    }
    println!("{left} open wells left, {taken} taken");
    assert!(left >= 5 && taken >= 3, "{left} {taken}");
}

/// The same memory handed over in a `play` message (`"well_left"`): it is what the session then knows before that piece,
/// in place of its own memory, whether that came from a `start` or from its own last answer. The bot here lets every
/// four lines go that it may let go; told that the last ones were let go, it takes them.
#[test]
fn a_play_message_hands_over_the_open_well() {
    let base = *Profiles::builtin().get("train-b").unwrap();
    let profile = Profile {
        human: Some(tb_bot::Human {
            miss_four_lines: Some(1.0),
            miss_t_spin: Some(0.0),
            miss_spin: Some(0.0),
            mistake_every: 0,
            skim: 0.0,
            ..base.human.unwrap()
        }),
        ..base
    };
    // four rows with a well on the right; the slot holds an O
    let mut board = vec![json!(["G", "G", "G", "G", "G", "G", "G", "G", "G", null]); 4];
    board.extend(empty_rows(36));
    let ask = |s: &mut Session| one(s, &json!({"type": "suggest"}));
    // a session at piece 10 with these pieces to come, told `left` there; its answer
    let begin = |queue: Value, left: Option<bool>| {
        let mut s = Session::new(config(RuleConfig::default()));
        let rules = json!({"type": "rules", "profile": profile, "seed": 5});
        assert_eq!(one(&mut s, &rules)["type"], "ready");
        let mut start = json!({"type": "start", "hold": "O", "queue": queue, "combo": 0, "back_to_back": false,
            "board": board, "pieces": 10});
        if let Some(left) = left {
            start["well_left"] = json!(left);
        }
        silent(&mut s, &start);
        let first = ask(&mut s);
        (s, first)
    };
    // an O goes to the left (whatever it answered), which leaves the well open, and `left` is told with it; the answer
    // to the I that comes then
    let go_on = |mut s: Session, left: Option<bool>| {
        let o = json!({"type": "O", "orientation": "north", "x": 0, "y": 4});
        let mut play = json!({"type": "play", "move": {"location": o, "spin": "none"}});
        if let Some(left) = left {
            play["well_left"] = json!(left);
        }
        silent(&mut s, &play);
        ask(&mut s)
    };
    let let_go = |v: &Value| {
        let info = &v["move_info"];
        let missed = info["missed"]["what"] == "chance" && info["missed"]["lines"] == 4;
        assert_eq!(missed, info.get("well_left").is_some(), "{v}");
        missed
    };
    let takes_the_well = |v: &Value| {
        let to = &v["moves"][0]["location"];
        !let_go(v) && to["type"] == "I" && to["x"] == 9
    };

    // nothing is on offer at piece 10 (an O, and an O in the slot); told in `start`, the session still knows it a piece
    // later, but what `play` says counts instead
    let later = |left| begin(json!(["O", "I", "T", "S", "Z", "L"]), left).0;
    let (goes, takes) = (go_on(later(None), None), go_on(later(None), Some(true)));
    assert!(let_go(&goes), "{goes}");
    assert!(takes_the_well(&takes), "{takes}");
    assert_eq!(go_on(later(None), Some(false)), goes);
    assert_eq!(go_on(later(Some(true)), None), takes);
    assert_eq!(go_on(later(Some(true)), Some(false)), goes);

    // the well is let go at piece 10: the session remembers its own answer, unless `play` says otherwise
    let now = || {
        let (s, first) = begin(json!(["I", "I", "T", "S", "Z", "L"]), None);
        assert!(let_go(&first), "{first}");
        s
    };
    let own = go_on(now(), None);
    assert!(takes_the_well(&own), "{own}");
    assert_eq!(go_on(now(), Some(true)), own);
    let told = go_on(now(), Some(false));
    assert!(let_go(&told), "{told}");
}
