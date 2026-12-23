//! Bot seats through the JSON API: `match_run` (the bot crate's shared driver) to the end of a duel and a 6-seat
//! FFA, deterministic, and the same game `tb_bot::driver::run` plays; `match_tick` fed with the moves the same driver
//! chooses equals `match_run`; every preset with 1, 2 and 6 bots (Quick Play also with each implemented mod); the
//! worker path (`observe` → a `tbp` session → `match_tick.moves`) in a mixed human + bot match and under Quick Play's
//! rising garbage (the stale-placement retry); refusals.

mod script;

use std::sync::Arc;

use serde_json::{json, Value};
use tb_bot::tbp::to_location;
use tb_bot::{Bot, Driver, Observation, Profiles, WeightSets};
use tb_engine::versus::Match;
use tb_engine::{RuleConfig, ZenithMod};
use tb_wasm::Api;

use script::Planner;

fn call(api: &mut Api, req: &Value) -> Value {
    serde_json::from_str(&api.call(req.to_string().as_bytes())).expect("responses are JSON")
}

fn ok(api: &mut Api, req: Value) -> Value {
    let v = call(api, &req);
    assert_eq!(v["ok"], true, "{req}: {v}");
    v
}

fn err(api: &mut Api, req: Value) -> String {
    let v = call(api, &req);
    assert_eq!(v["ok"], false, "{req}: {v}");
    v["error"].as_str().unwrap().to_string()
}

fn preset(name: &str) -> RuleConfig {
    tb_engine::presets::preset(name).unwrap()
}

fn bots(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| json!({"kind": "bot", "name": format!("B{}", i + 1)}))
        .collect()
}

/// Runs a match of `seats` to its end through `match_run` slices of 600 frames at `nodes`; returns the last
/// response.
fn run_to_end(rules: &RuleConfig, seed: u32, seats: &[Value], nodes: u32) -> Value {
    let mut api = Api::new();
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats}),
    );
    for _ in 0..100 {
        let r = ok(
            &mut api,
            json!({"op": "match_run", "max_frames": 600, "nodes": nodes}),
        );
        if r["finished"] == true {
            return r;
        }
    }
    panic!("{} did not finish in 60000 frames", rules.name);
}

#[test]
fn a_duel_and_a_six_seat_ffa_run_to_the_end_deterministically() {
    for (name, n, seed, nodes) in [("tetra-league-s2", 2, 11, 1500), ("royale", 6, 12, 800)] {
        let rules = preset(name);
        let r = run_to_end(&rules, seed, &bots(n), nodes);
        let mut ranks: Vec<u64> = r["ranks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        ranks.sort();
        assert_eq!(ranks, (1..=n as u64).collect::<Vec<_>>(), "{name}");
        let snap = &r["snapshot"];
        let winner = snap["winner"].as_u64().unwrap() as usize;
        assert_eq!(snap["seats"][winner]["rank"], 1);
        assert_eq!(r["frame"], snap["frame"]);
        for s in snap["seats"].as_array().unwrap() {
            assert!(s["stats"]["pieces"].as_u64().unwrap() > 10, "{name}: {s}");
            assert!(
                s["kill"].is_object(),
                "{name}: the last suggestion's kill info"
            );
        }
        assert!(
            snap["seats"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["stats"]["sent"].as_u64().unwrap() > 0),
            "{name}: someone attacked"
        );
        assert_eq!(
            r,
            run_to_end(&rules, seed, &bots(n), nodes),
            "{name}: same seed, same game"
        );
    }
}

/// `match_new`'s bots as the test builds them itself: the default level with a node budget, the default weights
/// (no `bot_config`), seeded `tb_bot::bot_seed(seed, seat)`.
fn drivers(rules: &Arc<RuleConfig>, seed: u32, n: usize, nodes: u32) -> Vec<Driver> {
    let mut profile = *Profiles::builtin().get(tb_wasm::DEFAULT_LEVEL).unwrap();
    profile.nodes = nodes;
    let weights = WeightSets::default().get(&rules.name);
    (0..n)
        .map(|p| {
            let bot = Bot::new(
                Arc::clone(rules),
                weights,
                profile,
                tb_bot::bot_seed(seed, p),
            );
            Driver::new(bot, p, profile.pps)
        })
        .collect()
}

/// The arena's turbo switched off and on again mid-match: a training seat's kept move (`match_run`'s driver) is
/// not played after realtime moves (`match_tick.moves`) placed the seat's pieces meanwhile; the driver observes the
/// new position.
#[test]
fn match_run_after_match_tick_moves_observes_again() {
    let rules = Arc::new(preset("tetra-league-s2"));
    let profile = *Profiles::builtin().get("train-b").unwrap();
    let weights = WeightSets::default().get(&rules.name);
    let bot = |seed: u32, k: u64| {
        Bot::new(
            Arc::clone(&rules),
            weights,
            profile,
            tb_bot::bot_seed(seed, 0) ^ k,
        )
    };
    let tick = |api: &mut Api, moves: Value| {
        let r = ok(api, json!({"op": "match_tick", "moves": moves}));
        assert_eq!(r["rejected"], json!([]));
        r
    };
    for seed in 1..=6 {
        for stop in [70, 100, 130] {
            let mut api = Api::new();
            let seats = json!([{"kind": "bot", "profile": "train-b"}]);
            ok(
                &mut api,
                json!({"op": "match_new", "rules": *rules, "seed": seed, "seats": seats}),
            );
            ok(&mut api, json!({"op": "match_run", "max_frames": stop}));
            // realtime: another bot places the seat's next two pieces
            let mut other = bot(seed, 1);
            for _ in 0..2 {
                while !tick(&mut api, json!([]))["needs_move"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(0))
                {}
                let m = api.world().unwrap().game_match();
                let s = other
                    .suggest(&Observation::from_match(m, 0), &mut || false)
                    .unwrap();
                let loc = to_location(rules.kickset, s.placement.state);
                let mv = json!({"seat": 0, "hold": s.hold, "placement": {"location": loc, "spin": s.placement.spin}});
                tick(&mut api, json!([mv]));
            }
            for _ in 0..200 {
                tick(&mut api, json!([]));
            }
            // turbo again: the next lock is the move for the position now
            let m0 = api.world().unwrap().game_match().clone();
            assert!(m0.game(0).outcome().is_none() && m0.game(0).current().is_some());
            let fresh = bot(seed, 0)
                .suggest(&Observation::from_match(&m0, 0), &mut || false)
                .unwrap();
            let mut want = m0.clone();
            if fresh.hold {
                want.hold(0);
            }
            want.lock(0, fresh.placement, true).unwrap();
            for _ in 0..300 {
                if api.world().unwrap().game_match().game(0).pieces() > m0.game(0).pieces() {
                    break;
                }
                ok(&mut api, json!({"op": "match_run", "max_frames": 1}));
            }
            let g = api.world().unwrap().game_match().game(0);
            assert_eq!(
                g.pieces(),
                m0.game(0).pieces() + 1,
                "seed {seed} stop {stop}"
            );
            assert_eq!(
                (g.board(), g.hold_piece()),
                (want.game(0).board(), want.game(0).hold_piece()),
                "seed {seed} stop {stop}: not the move for the new position"
            );
        }
    }
}

/// The page sends no strategy, only the suggestion's `move_info`: the strategy derived from it at the move (after
/// the seats that moved earlier in the same frame) is the one the driver sets, so the games stay the same.
#[test]
fn match_tick_with_the_driver_s_moves_equals_match_run() {
    for (name, n, seed, explicit) in [
        ("tetra-league-s2", 2, 5, true),
        ("royale", 4, 6, true),
        ("quick-play", 3, 7, true),
        ("royale", 4, 6, false),
        ("royale", 6, 12, false),
    ] {
        let rules = Arc::new(preset(name));
        let nodes = 400;
        let mut api = Api::new();
        let new = json!({"op": "match_new", "rules": *rules, "seed": seed, "seats": bots(n)});
        ok(&mut api, new.clone());
        // the moves come from drivers playing a twin match in the same frame order (moves at F, then frame F + 1)
        let mut m = Match::new(Arc::clone(&rules), n, seed);
        let mut ds = drivers(&rules, seed, n, nodes);
        let mut last = Value::Null;
        let mut played = 0;
        while last["snapshot"]["finished"] != true && m.frame() < 20_000 {
            let f = m.frame();
            let mut moves = Vec::new();
            for (i, s, _) in tb_bot::act_due(&mut m, &mut ds) {
                let mut mv = json!({
                    "seat": ds[i].seat(), "hold": s.hold,
                    "placement": {"location": to_location(rules.kickset, s.placement.state), "spin": s.placement.spin},
                    "info": {"kill": s.info.kill, "spike": s.info.spike, "target": s.target},
                });
                if explicit {
                    // the strategy the driver set (or kept) with this move
                    mv["strategy"] = json!(m.strategy(ds[i].seat()));
                }
                moves.push(mv);
            }
            played += moves.len();
            m.deliver_next_frame();
            m.advance_to(f + 1);
            last = ok(&mut api, json!({"op": "match_tick", "moves": moves}));
            assert_eq!(last["rejected"], json!([]), "{name} frame {f}");
            let w = api.world().unwrap().game_match();
            for p in 0..n {
                assert_eq!(
                    (w.game(p).hash(), w.strategy(p)),
                    (m.game(p).hash(), m.strategy(p)),
                    "{name} frame {f} seat {p}"
                );
            }
        }
        assert!(played > 50, "{name}: {played} moves");
        let mut run = Api::new();
        ok(&mut run, new);
        let target = last["frame"].as_u64().unwrap() as u32;
        let r = ok(
            &mut run,
            json!({"op": "match_run", "max_frames": target, "nodes": nodes}),
        );
        assert_eq!(r["frame"], last["frame"], "{name}");
        assert_eq!(
            r["snapshot"], last["snapshot"],
            "{name}: match_run = match_tick with its moves"
        );
    }
}

#[test]
fn match_run_plays_the_game_tb_bot_driver_run_plays() {
    // the bench harness's loop (tb_bot::driver::run) on a bare Match with the same bots: same end, same boards
    for (name, n, seed, nodes) in [("tetra-league-s2", 2, 9, 300), ("royale", 5, 10, 200)] {
        let rules = Arc::new(preset(name));
        let mut m = Match::new(Arc::clone(&rules), n, seed);
        let mut ds = drivers(&rules, seed, n, nodes);
        tb_bot::driver::run(&mut m, &mut ds, 60_000, &mut |_, _, _, _| {});
        assert!(m.finished(), "{name}");
        let mut api = Api::new();
        ok(
            &mut api,
            json!({"op": "match_new", "rules": *rules, "seed": seed, "seats": bots(n)}),
        );
        let r = ok(
            &mut api,
            json!({"op": "match_run", "max_frames": 60_000, "nodes": nodes}),
        );
        assert_eq!(r["finished"], true, "{name}");
        // a match_run frame is "moves at F, then frame F + 1": a lock that ends the match at F ends the run at F + 1;
        // driver::run stops in the frame the match is decided in (a KO between locks included)
        let end = r["frame"].as_u64().unwrap() as u32;
        assert!(end <= m.frame() + 1, "{name}: {end} vs {}", m.frame());
        let w = api.world().unwrap().game_match();
        for p in 0..n {
            let (a, b) = (w.game(p), m.game(p));
            assert_eq!(w.rank(p), m.rank(p), "{name} seat {p}");
            assert_eq!(a.hash(), b.hash(), "{name} seat {p}");
            assert_eq!(
                (a.pieces(), a.lines(), a.sent_total(), a.tanked()),
                (b.pieces(), b.lines(), b.sent_total(), b.tanked()),
                "{name} seat {p}"
            );
        }
    }
}

#[test]
fn every_preset_runs_with_one_two_and_six_bots() {
    let mut rulesets: Vec<RuleConfig> = tb_engine::presets::preset_names()
        .iter()
        .map(|n| preset(n))
        .collect();
    for m in ZenithMod::IMPLEMENTED {
        rulesets.push(tb_engine::zenith::with_mods(preset("quick-play"), &[m]));
    }
    for rules in &rulesets {
        for n in [1, 2, 6] {
            let label = format!("{} {:?} × {n}", rules.name, rules.mods);
            let mut api = Api::new();
            ok(
                &mut api,
                json!({"op": "match_new", "rules": rules, "seed": 3, "seats": bots(n)}),
            );
            let r = ok(
                &mut api,
                json!({"op": "match_run", "max_frames": 600, "nodes": 150}),
            );
            let snap = &r["snapshot"];
            assert!(
                r["frame"] == 600 || r["finished"] == true,
                "{label}: {}",
                r["frame"]
            );
            for s in snap["seats"].as_array().unwrap() {
                assert!(
                    s["stats"]["pieces"].as_u64().unwrap() >= 3,
                    "{label}: {}",
                    s["stats"]
                );
            }
            if r["finished"] == false {
                // the slices continue where they stopped
                let more = ok(
                    &mut api,
                    json!({"op": "match_run", "max_frames": 10, "nodes": 150}),
                );
                assert!(more["frame"].as_u64().unwrap() <= 610, "{label}");
            }
        }
    }
}

/// A bot worker as the page runs one: a `tbp` session per bot id in its own instance.
struct Worker {
    api: Api,
}

impl Worker {
    fn new() -> Self {
        Worker { api: Api::new() }
    }

    fn rules(&mut self, id: usize, msg: &Value) {
        let r = ok(&mut self.api, json!({"op": "tbp", "id": id, "msg": msg}));
        assert_eq!(r["out"], json!([{"type": "ready"}]), "{msg}");
    }

    /// TBP `start` + `suggest`: the suggestion's move, move_info and wasted keys.
    fn suggest(&mut self, id: usize, start: &Value) -> Option<(Value, Value, u8)> {
        let r = ok(&mut self.api, json!({"op": "tbp", "id": id, "msg": start}));
        assert_eq!(r["out"], json!([]), "{start}");
        let r = ok(
            &mut self.api,
            json!({"op": "tbp", "id": id, "msg": {"type": "suggest"}}),
        );
        let s = &r["out"][0];
        assert_eq!(s["type"], "suggestion", "{s}");
        let mv = s["moves"].get(0)?.clone();
        Some((
            mv,
            s["move_info"].clone(),
            s["wasted"].as_u64().unwrap() as u8,
        ))
    }
}

/// What the page keeps per bot seat: the piece a suggestion is for and when it is due.
struct Plan {
    pieces: u64,
    due: u32,
    mv: Option<Value>,
    /// Frames from this move's lock to the next (`frames_after_lock`).
    wait: u32,
}

/// Plays a match the way the page's realtime loop (arena/js/game.js) does: human seats by a `Planner`, bot seats
/// by a `Worker`'s suggestions, each requested when the seat appears in `needs_move` with a new piece (observed
/// for the frame it will be played at) and played as `tb_bot::Driver` paces it, `frames_after_lock` frames after
/// the seat's last move (from that move's keys and wasted keys) and not before the piece is in play; a rejected move is asked for again, a suggestion without
/// a move fails the test (the page reports it as an error). `late`: extra frames seat 1's moves wait (rising
/// garbage may enter meanwhile). Only moves that waited while garbage entered may be rejected. Returns the last
/// response and the counts.
fn realtime(
    rules: &RuleConfig,
    seed: u32,
    seats: &[Value],
    frames: u32,
    late: u32,
) -> (Value, Counts) {
    let n = seats.len();
    let mut api = Api::new();
    let mut v = ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats}),
    );
    let mut worker = Worker::new();
    let mut pace = vec![0; n];
    for p in 0..n {
        if seats[p]["kind"] == "bot" {
            let msg = ok(&mut api, json!({"op": "tbp_rules", "seat": p}))["msg"].clone();
            let pps = msg["profile"]["pps"].as_f64().unwrap();
            pace[p] = tb_bot::frames_per_piece(pps as f32);
            worker.rules(p, &msg);
        }
    }
    let mut planners: Vec<Planner> = (0..n).map(|_| Planner::new(script::STACKER)).collect();
    let mut plans: Vec<Option<Plan>> = (0..n).map(|_| None).collect();
    let mut last: Vec<Option<u32>> = vec![None; n];
    let mut wait = vec![0u32; n];
    let mut needs: Vec<usize> = Vec::new();
    let mut c = Counts::default();
    let mut waited = vec![false; n];
    let rows = |s: &Value| s["stats"]["tanked"].as_u64().unwrap() - s["entering"].as_u64().unwrap();
    let mut rows_at = vec![0; n];
    for _ in 0..frames {
        if v["snapshot"]["finished"] == true {
            break;
        }
        let f = v["snapshot"]["frame"].as_u64().unwrap() as u32;
        let mut moves = Vec::new();
        let mut sent = Vec::new();
        for &p in &needs {
            let seat = &v["snapshot"]["seats"][p];
            let pieces = seat["stats"]["pieces"].as_u64().unwrap();
            if plans[p].as_ref().is_none_or(|pl| pl.pieces != pieces) {
                let due = last[p].map_or(f, |l| f.max(l + wait[p])) + if p == 1 { late } else { 0 };
                let start = ok(&mut api, json!({"op": "observe", "seat": p, "frame": due}))
                    ["start"]
                    .clone();
                c.raised += raised(rules, &start) as usize;
                c.twenty_g += (start["twenty_g"] == true) as usize;
                rows_at[p] = rows(seat);
                let (mv, info, wasted) = worker
                    .suggest(p, &start)
                    .unwrap_or_else(|| panic!("frame {f} seat {p}: no move for {start}"));
                let keys = info["inputs"].as_array().unwrap().len();
                let wait = tb_bot::frames_after_lock(pace[p], keys, wasted);
                let mv = json!({"seat": p, "hold": mv["hold"], "info": info,
                                "placement": {"location": mv["location"], "spin": mv["spin"]}});
                plans[p] = Some(Plan {
                    pieces,
                    due,
                    mv: Some(mv),
                    wait,
                });
            }
            let pl = plans[p].as_mut().unwrap();
            if pl.due <= f {
                if let Some(mv) = pl.mv.take() {
                    waited[p] = rows(seat) > rows_at[p];
                    c.stale += waited[p] as usize;
                    moves.push(mv);
                    sent.push(p);
                }
            }
        }
        let w = api.world().unwrap();
        let inputs: Vec<Value> = (0..n)
            .filter(|&p| seats[p]["kind"] == "human")
            .map(|p| {
                let keys = planners[p].keys(w.game_match().game(p), w.controller(p).unwrap());
                json!({"seat": p, "events": keys})
            })
            .collect();
        c.played += moves.len();
        v = ok(
            &mut api,
            json!({"op": "match_tick", "inputs": inputs, "moves": moves}),
        );
        for r in v["rejected"].as_array().unwrap() {
            let p = r["seat"].as_u64().unwrap() as usize;
            assert!(waited[p], "frame {f}: {r}");
            // (or the waiting piece's seat topped out under the garbage that entered)
            let out = v["snapshot"]["seats"][p]["outcome"] == "topped_out";
            assert!(
                r["reason"] == "placement not reachable for the current piece"
                    || r["reason"] == "no current piece" && out,
                "frame {f}: {r}"
            );
            plans[p] = None;
            sent.retain(|&q| q != p);
            c.rejected += 1;
        }
        for p in sent {
            last[p] = Some(f);
            wait[p] = plans[p].as_ref().unwrap().wait;
        }
        needs = v["needs_move"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_u64().unwrap() as usize)
            .collect();
    }
    (v, c)
}

/// The `start` message places the piece above where it spawns (clutched, or pushed up by rising garbage).
fn raised(rules: &RuleConfig, start: &Value) -> bool {
    let cur: tb_bot::tbp::Location = serde_json::from_value(start["current"].clone()).unwrap();
    let spawn = tb_engine::piece::spawn_state(rules, cur.piece);
    cur.y > to_location(rules.kickset, spawn).y
}

#[derive(Default, Debug)]
struct Counts {
    /// Moves sent.
    played: usize,
    /// Moves sent after garbage entered the board since their observation.
    stale: usize,
    /// Moves rejected.
    rejected: usize,
    /// Observations whose piece was above its spawn.
    raised: usize,
    /// Observations under 20G.
    twenty_g: usize,
}

#[test]
fn a_mixed_human_and_bot_match_through_workers() {
    let rules = preset("tetra-league-s2");
    let seats = [
        json!({"kind": "human", "name": "You"}),
        json!({"kind": "bot", "profile": "hard", "pps": 2.0}),
        json!({"kind": "bot", "profile": "easy"}),
    ];
    let (v, c) = realtime(&rules, 21, &seats, 3600, 0);
    let snap = &v["snapshot"];
    // Every bot piece went through the workers. (The hard bot decides the match early, at frame 1132: 52 moves.)
    let pieces = |p: usize| snap["seats"][p]["stats"]["pieces"].as_u64().unwrap();
    assert_eq!(c.played as u64, pieces(1) + pieces(2), "{c:?}");
    assert_eq!(c.rejected, 0, "{c:?}");
    for p in 0..3 {
        let s = &snap["seats"][p];
        assert!(
            s["stats"]["pieces"].as_u64().unwrap() >= 10,
            "seat {p}: {s}"
        );
    }
    assert_eq!(snap["seats"][0]["kind"], "human");
    assert_eq!(snap["seats"][1]["kind"], "bot");
    assert!(snap["seats"][1]["kill"].is_object());
    assert!(snap["seats"][0]["kill"].is_null());
    // the bot seats sent garbage and the human seat received some
    assert!(snap["seats"][0]["stats"]["received"].as_u64().unwrap() > 0);
}

#[test]
fn late_moves_over_rising_garbage_are_raised_and_played() {
    // Quick Play: lines enter while a piece waits; seat 1 plays each move 40 frames after it was due
    let rules = preset("quick-play");
    let seats = [
        json!({"kind": "bot", "profile": "hard", "pps": 3.0}),
        json!({"kind": "bot", "profile": "medium", "pps": 1.0}),
    ];
    let (_, c) = realtime(&rules, 4, &seats, 7200, 40);
    assert!(c.played > 60, "{c:?}");
    // most raised moves fit; one whose lowest cell now hangs over a garbage hole is rejected and asked again
    assert!(c.stale > c.rejected, "{c:?}");
}

/// The game's effective gravity is 20G while the ruleset's ramp is not (levels from level 20 on, Quick Play's
/// Gravity reversed): `observe` says so (`twenty_g`), so the workers plan 20G placements and none is refused.
#[test]
fn realtime_bots_plan_with_the_game_s_twenty_g() {
    let mut levels = preset("tetra-league-s2");
    levels.levels = Some(tb_engine::config::Levels {
        starting: 20,
        ..Default::default()
    });
    let reversed =
        tb_engine::zenith::with_mods(preset("quick-play"), &[ZenithMod::GravityReversed]);
    let seats = [
        json!({"kind": "bot", "profile": "easy", "pps": 3.0}),
        json!({"kind": "bot", "profile": "easy", "pps": 3.0}),
    ];
    for rules in [levels, reversed] {
        let (v, c) = realtime(&rules, 5, &seats, 3000, 0);
        assert!(c.twenty_g > c.played / 2, "{}: {c:?}", rules.name);
        assert_eq!(c.rejected, 0, "{}: {c:?}", rules.name);
        assert!(c.played > 50, "{}: {c:?}", rules.name);
        assert!(
            v["snapshot"]["seats"][0]["stats"]["pieces"]
                .as_u64()
                .unwrap()
                > 25,
            "{}",
            rules.name
        );
    }
}

/// A 16-bot FFA whose stacks reach the spawn rows: pieces the clutch raised are observed where they are
/// (`current`), every suggestion has a move and the match ends; without `current` the session spawns some such
/// pieces inside the stack and finds nothing (the realtime seats froze).
#[test]
fn realtime_bots_place_clutched_pieces_and_the_ffa_ends() {
    let rules = preset("royale");
    let seats: Vec<Value> = (0..16)
        .map(|_| json!({"kind": "bot", "profile": "beginner", "pps": 60.0}))
        .collect();
    let (v, c) = realtime(&rules, 9, &seats, 20_000, 0);
    assert_eq!(v["snapshot"]["finished"], true, "{c:?}");
    assert!(c.raised > 0, "{c:?}");
    // the same kind of positions, told without `current` (another seed: seed 9's turbo game raises one piece only,
    // and its spawn is free)
    let mut api = Api::new();
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 5, "seats": seats}),
    );
    let mut worker = Worker::new();
    for p in 0..16 {
        let msg = ok(&mut api, json!({"op": "tbp_rules", "seat": p}))["msg"].clone();
        worker.rules(p, &msg);
    }
    // every raised piece told with `current` gets a move; told without it, some are spawned inside the stack
    let mut found = Vec::new();
    for _ in 0..20_000 {
        ok(&mut api, json!({"op": "match_run", "max_frames": 1}));
        for p in 0..16 {
            let r = call(&mut api, &json!({"op": "observe", "seat": p}));
            let mut start = r["start"].clone();
            if r["ok"] != true || !raised(&rules, &start) {
                continue;
            }
            let with = worker.suggest(p, &start).is_some();
            start.as_object_mut().unwrap().remove("current");
            found.push((with, worker.suggest(p, &start).is_some()));
        }
    }
    assert!(found.iter().all(|f| f.0), "{found:?}");
    assert!(found.contains(&(true, false)), "{found:?}");
}

/// The duel `script::worker_duel` plays, played natively: the same seeds (match and bots), the same pacing
/// (`tb_bot::frames_after_lock` of each move's keys and wasted keys), every
/// due seat observed (`Observation::from_match`) before the seats move, `Bot::suggest` on that observation, then
/// hold and `Match::lock` in seat order, then the frame order of `tb_wasm::world`.
fn native_duel(
    rules: &RuleConfig,
    match_seed: u32,
    msgs: &[Value],
    max_frames: u32,
) -> (Vec<(u32, usize, Value)>, Match) {
    let seed = match_seed;
    let rules = Arc::new(rules.clone());
    let mut bots: Vec<Bot> = msgs
        .iter()
        .enumerate()
        .map(|(p, msg)| {
            let profile: tb_bot::Profile = serde_json::from_value(msg["profile"].clone()).unwrap();
            let weights: tb_bot::Weights = serde_json::from_value(msg["weights"].clone()).unwrap();
            let seed = msg["seed"].as_u64().unwrap();
            assert_eq!(seed, tb_bot::bot_seed(match_seed, p));
            Bot::new(Arc::clone(&rules), weights, profile, seed)
        })
        .collect();
    let pace: Vec<u32> = bots
        .iter()
        .map(|b| tb_bot::frames_per_piece(b.profile().pps))
        .collect();
    let mut m = Match::new(Arc::clone(&rules), 2, seed);
    let mut last: [Option<u32>; 2] = [None; 2];
    let mut wait = [0u32; 2];
    let mut moves = Vec::new();
    while !m.finished() && m.frame() < max_frames {
        let f = m.frame();
        let due: Vec<usize> = (0..2)
            .filter(|&p| {
                let g = m.game(p);
                g.outcome().is_none()
                    && g.current().is_some()
                    && last[p].is_none_or(|l| f >= l + wait[p])
            })
            .collect();
        let observed: Vec<(usize, Observation)> = due
            .iter()
            .map(|&p| (p, Observation::from_match(&m, p)))
            .collect();
        for (p, obs) in observed {
            let s = bots[p]
                .suggest(&obs, &mut || false)
                .unwrap_or_else(|| panic!("{} frame {f} seat {p}: no move", rules.name));
            moves.push((
                f,
                p,
                json!({"hold": s.hold, "location": to_location(rules.kickset, s.placement.state),
                       "spin": s.placement.spin}),
            ));
            if s.hold {
                assert!(m.hold(p));
            }
            m.lock(p, s.placement, rules.allow_hard_drop)
                .unwrap_or_else(|e| panic!("{} frame {f} seat {p}: {e:?}", rules.name));
            last[p] = Some(f);
            wait[p] = tb_bot::frames_after_lock(pace[p], s.keys(), s.wasted);
        }
        m.deliver_next_frame();
        m.advance_to(f + 1);
    }
    (moves, m)
}

/// A bot seat's suggestion through the page's worker path (`observe` → the worker's `tbp` session → `suggest`) is
/// `Bot::suggest` on the seat's observation: the same duel played natively and through the JSON API with the same
/// seeds is the same game, move for move, on Tetra League, on Quick Play with Gravity reversed, with Messy, and on a
/// custom 20G ruleset (the `observe` message's `frame`, `zenith.floor`, `last_cleared`, `twenty_g` and `current`).
/// `script::worker_duel` and `native_duel` of the same duel: no move rejected, the same moves at the same frames,
/// the same end. Returns the worker duel, the native moves and match.
fn same_duel(
    rules: &RuleConfig,
    seed: u32,
    profile: &Value,
    max_frames: u32,
) -> (script::WorkerDuel, Vec<(u32, usize, Value)>, Match) {
    let d = script::worker_duel(rules, seed, profile, max_frames);
    let (moves, m) = native_duel(rules, seed, &d.rules_msgs, max_frames);
    let name = &rules.name;
    assert_eq!(d.rejected, 0, "{name}");
    assert!(d.moves.len() > 60, "{name}: {} moves", d.moves.len());
    if let Some(i) = (0..d.moves.len().min(moves.len())).find(|&i| d.moves[i] != moves[i]) {
        panic!(
            "{name}: move {i} differs: worker {:?}, native {:?}",
            d.moves[i], moves[i]
        );
    }
    assert_eq!(d.moves.len(), moves.len(), "{name}");
    let w = d.api.world().unwrap().game_match();
    assert_eq!(w.frame(), m.frame(), "{name}");
    for p in 0..2 {
        assert_eq!(w.game(p).hash(), m.game(p).hash(), "{name} seat {p}");
        assert_eq!(w.rank(p), m.rank(p), "{name} seat {p}");
    }
    (d, moves, m)
}

#[test]
fn worker_duels_are_the_native_bot_s_duels_move_for_move() {
    const MAX_FRAMES: u32 = 7_200;
    let profile = script::worker_duel_profile("hard", 1_500, None);
    for (rules, seed) in script::worker_duel_rulesets() {
        let (d, moves, m) = same_duel(&rules, seed, &profile, MAX_FRAMES);
        let name = &rules.name;
        eprintln!(
            "{name} {:?}: {} moves ({} under 20G, {} raised, {} with a meter), finished {}, frame {}",
            rules.mods,
            moves.len(),
            d.twenty_g,
            d.raised,
            d.meter,
            m.finished(),
            m.frame()
        );
        let gravity_20 =
            rules.mods.contains(&ZenithMod::GravityReversed) || rules.name == "custom 20G";
        assert_eq!(d.twenty_g > moves.len() / 2, gravity_20, "{name}");
        assert!(d.meter > 20, "{name}");
    }
    // a level with misdrops and finesse errors at its own budget and pace (easy): the wasted keys delay the next
    // piece the same way on both paths
    let easy = *tb_bot::Profiles::builtin().get("easy").unwrap();
    assert!(easy.misdrop > 0.0 && easy.finesse_error > 0.0 && easy.nodes > 0);
    let (rules, seed) = script::worker_duel_rulesets().swap_remove(0);
    let (d, moves, m) = same_duel(
        &rules,
        seed,
        &serde_json::to_value(easy).unwrap(),
        MAX_FRAMES,
    );
    assert!(d.wasted > 0, "no finesse error in {} moves", moves.len());
    eprintln!(
        "{} easy: {} moves, {} wasted keys, frame {}",
        rules.name,
        moves.len(),
        d.wasted,
        m.frame()
    );
}

/// Every Quick Play mod's positions are accepted by a worker's session: Messy reversed and All-Spin reversed raise the
/// tank messiness above 1 on higher floors (`observe` sends it as `start.messiness`), which a session must take.
#[test]
fn worker_sessions_accept_every_quick_play_floor_s_messiness() {
    let mut above_one = 0;
    for m in ZenithMod::IMPLEMENTED {
        let rules = tb_engine::zenith::with_mods(preset("quick-play"), &[m]);
        let mut api = Api::new();
        ok(
            &mut api,
            json!({"op": "match_new", "rules": rules, "seed": 3, "seats": bots(2)}),
        );
        let msg = ok(&mut api, json!({"op": "tbp_rules", "seat": 0}))["msg"].clone();
        let mut worker = Worker::new();
        worker.rules(0, &msg);
        for _ in 0..12 {
            let r = ok(
                &mut api,
                json!({"op": "match_run", "max_frames": 600, "nodes": 300}),
            );
            if r["finished"] == true {
                break;
            }
            let o = call(&mut api, &json!({"op": "observe", "seat": 0}));
            if o["ok"] != true {
                continue; // no piece in play at this frame
            }
            let start = o["start"].clone();
            above_one += (start["messiness"][0].as_f64().unwrap() > 1.0) as u32;
            assert!(worker.suggest(0, &start).is_some(), "{m:?}: {start}");
        }
    }
    assert!(
        above_one > 0,
        "no floor with a messiness above 1 was reached"
    );
}

/// The realtime path (worker sessions set up by `tbp_rules`) and turbo (`match_run`) play the same game for the same
/// rules, seed and node-bound profile: one bot-seed convention (`tb_bot::bot_seed`) for both.
#[test]
fn worker_duels_are_match_run_s_duels() {
    let profile = script::worker_duel_profile("hard", 1_500, None);
    for (rules, seed) in script::worker_duel_rulesets() {
        let d = script::worker_duel(&rules, seed, &profile, 3_000);
        let frame = d.last["frame"].as_u64().unwrap();
        let mut api = Api::new();
        let seats =
            json!([{"kind": "bot", "profile": profile}, {"kind": "bot", "profile": profile}]);
        ok(
            &mut api,
            json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats}),
        );
        let r = ok(
            &mut api,
            json!({"op": "match_run", "max_frames": frame, "nodes": 1_500}),
        );
        assert_eq!(r["frame"].as_u64(), Some(frame), "{}", rules.name);
        let (w, t) = (
            d.api.world().unwrap().game_match(),
            api.world().unwrap().game_match(),
        );
        for p in 0..2 {
            assert_eq!(
                w.game(p).hash(),
                t.game(p).hash(),
                "{} seat {p}",
                rules.name
            );
            assert_eq!(
                w.game(p).pieces(),
                t.game(p).pieces(),
                "{} seat {p}",
                rules.name
            );
        }
    }
}

/// A duel on a custom 20G ruleset (constant gravity 20) runs to its end through the worker path and through
/// `match_run` without a rejected move: the workers' suggestions under 20G, the placements whose keys go on after a
/// rotation in the air on the same subframe included, are all legal for `Match::lock`.
#[test]
fn a_twenty_g_duel_runs_to_its_end_without_a_rejected_move() {
    let (rules, seed) = script::worker_duel_rulesets().pop().unwrap();
    assert_eq!(rules.name, "custom 20G");
    let profile = script::worker_duel_profile("easy", 400, Some(30.0));
    let d = script::worker_duel(&rules, seed, &profile, 60_000);
    assert_eq!(
        d.last["snapshot"]["finished"], true,
        "{:?}",
        d.last["frame"]
    );
    assert_eq!(d.rejected, 0);
    assert_eq!(d.twenty_g, d.moves.len());
    assert!(d.chords > 0, "{} moves, no chord", d.moves.len());
    eprintln!(
        "worker path: {} moves, {} chords, frame {}",
        d.moves.len(),
        d.chords,
        d.last["frame"]
    );
    let r = run_to_end(&rules, seed, &bots(2), 400);
    assert_eq!(r["finished"], true);
}

/// Weight sets on `auto` follow `WeightSets::for_rules`: Quick Play plays its member, but under the Double Hole
/// reversed mod the hand-set seed (`Weights::default()`, TUNING.md *Which set each preset plays*); an explicit set is
/// played as asked.
#[test]
fn double_hole_reversed_plays_the_hand_set_seed() {
    let mut api = Api::new();
    ok(
        &mut api,
        json!({"op": "bot_config", "weights": {"default": {"holes": -3.0}, "quick-play": {"attack": 2.0}}}),
    );
    let weights = |api: &mut Api, rules: &RuleConfig, seat: Value| -> tb_bot::Weights {
        ok(
            api,
            json!({"op": "match_new", "rules": rules, "seed": 1, "seats": [seat, {"kind": "human"}]}),
        );
        serde_json::from_value(
            ok(api, json!({"op": "tbp_rules", "seat": 0}))["msg"]["weights"].clone(),
        )
        .unwrap()
    };
    let qp = preset("quick-play");
    let dhr = tb_engine::zenith::with_mods(qp.clone(), &[ZenithMod::DoubleHoleReversed]);
    let auto = json!({"kind": "bot"});
    assert_eq!(weights(&mut api, &qp, auto.clone()).attack, 2.0);
    assert_eq!(weights(&mut api, &dhr, auto), tb_bot::Weights::default());
    let chosen = json!({"kind": "bot", "weights": "quick-play"});
    assert_eq!(weights(&mut api, &dhr, chosen).attack, 2.0);
}

#[test]
fn bot_requests_are_checked() {
    let mut api = Api::new();
    let rules = preset("tetra-league-s2");
    let new = |seats: Value| json!({"op": "match_new", "rules": rules, "seed": 1, "seats": seats});
    assert_eq!(
        err(&mut api, new(json!([{"kind": "bot", "profile": "godlike"}]))),
        "seats[0].profile: unknown level \"godlike\" (known: beginner, easy, medium, hard, expert, max, train-d, \
         train-c, train-b, train-a, train-s, train-ss, train-u, train-x)"
    );
    assert_eq!(
        err(&mut api, new(json!([{"kind": "bot", "weights": "nope"}]))),
        "seats[0].weights: unknown weight set \"nope\" (known: none)"
    );
    assert_eq!(
        err(&mut api, new(json!([{"kind": "bot", "pps": 0}]))),
        "seats[0].pps: 0 is out of range (allowed: a finite number > 0)"
    );
    // a weight past the f32 range (read as infinity) is refused with its field, as tbp, bench and tune refuse it
    assert_eq!(
        err(
            &mut api,
            new(json!([{"kind": "bot", "weights": {"height": 1e300}}]))
        ),
        "seats[0].weights.height: inf is not a finite number (allowed: |x| < 3.4e38)"
    );
    assert_eq!(
        err(
            &mut api,
            json!({"op": "bot_config", "weights": {"default": {"holes": -1e300}}})
        ),
        "weights.default.holes: -inf is not a finite number (allowed: |x| < 3.4e38)"
    );
    assert_eq!(
        err(&mut api, new(json!([{"kind": "human", "profile": "max"}]))),
        "seats[0].profile: only bot seats take a profile"
    );
    assert_eq!(
        err(&mut api, new(json!([{"kind": "bot", "handling": {}}]))),
        "seats[0].handling: bot seats take no handling"
    );
    assert!(err(
        &mut api,
        new(json!([{"kind": "bot", "weights": {"holes": "x"}}]))
    )
    .starts_with("seats[0].weights.holes: invalid type"));
    // a level is node-bound or time-bound: both positive is refused, naming the level and both fields
    let mut both = *tb_bot::Profiles::builtin().get("hard").unwrap();
    both.think_ms = 10;
    let rule = "exactly one of the two must be positive (nodes > 0: node-bound, think_ms > 0 with nodes 0: time-bound)";
    assert_eq!(
        err(
            &mut api,
            json!({"op": "bot_config", "profiles": {"hard": both}})
        ),
        format!("profiles.hard.nodes and think_ms: 25000 and 10, but {rule}")
    );
    assert_eq!(
        err(&mut api, new(json!([{"kind": "bot", "profile": both}]))),
        format!("seats[0].profile.nodes and think_ms: 25000 and 10, but {rule}")
    );
    // bot_config: weight sets by key, extra profiles
    let cfg = ok(
        &mut api,
        json!({"op": "bot_config", "weights": {"default": {"holes": -3.0}, "spiky": {"attack": 2.0}},
               "profiles": {"turbo": {"pps": 9.0, "think_ms": 0, "nodes": 50, "max_width": 8, "diversity": 0,
                 "max_depth": 2, "eval_noise": 0.0, "temperature": 0.0, "misdrop": 0.0, "finesse_error": 0.0,
                 "spins": true, "hold": true, "kill_logic": false, "speculate": false}}}),
    );
    assert_eq!(
        cfg["levels"],
        json!([
            "beginner",
            "easy",
            "medium",
            "hard",
            "expert",
            "max",
            "train-d",
            "train-c",
            "train-b",
            "train-a",
            "train-s",
            "train-ss",
            "train-u",
            "train-x",
            "turbo"
        ])
    );
    assert_eq!(cfg["weight_sets"], json!(["default", "spiky"]));
    ok(
        &mut api,
        new(
            json!([{"kind": "bot", "profile": "turbo", "weights": "spiky"}, {"kind": "human"}, {"kind": "bot", "profile": "max"}]),
        ),
    );
    let msg = ok(&mut api, json!({"op": "tbp_rules", "seat": 0}))["msg"].clone();
    assert_eq!(msg["profile"]["pps"], 9.0);
    assert_eq!(msg["weights"]["attack"], 2.0);
    assert_eq!(msg["randomizer"], "seven_bag");
    assert_eq!(msg["ruleset"]["name"], "tetra-league-s2");
    assert_eq!(
        err(&mut api, json!({"op": "tbp_rules", "seat": 1})),
        "seat 1 is not a bot seat"
    );
    assert_eq!(
        err(&mut api, json!({"op": "observe", "seat": 1})),
        "seat 1 is not a bot seat"
    );
    // time-bound profiles need a node budget in match_run
    assert_eq!(
        err(&mut api, json!({"op": "match_run", "max_frames": 10})),
        "seat 2: the profile is time-bound (nodes 0): give match_run a node budget (nodes)"
    );
    let t = ok(&mut api, json!({"op": "match_tick"}));
    assert_eq!(t["needs_move"], json!([0, 2]));
    assert_eq!(t["snapshot"]["seats"][0]["piece"]["lock"], 0.0);
    assert!(t["snapshot"]["seats"][0]["kill"].is_null());
    let mv = |seat: usize, hold: bool, loc: Value| json!({"seat": seat, "hold": hold, "placement": {"location": loc, "spin": "none"}});
    assert_eq!(
        err(
            &mut api,
            json!({"op": "match_tick", "moves": [mv(1, false, json!({"type": "T", "orientation": "north", "x": 4, "y": 0}))]})
        ),
        "moves[0].seat: seat 1 is not a bot seat"
    );
    assert_eq!(
        err(
            &mut api,
            json!({"op": "match_tick", "inputs": [{"seat": 0, "events": []}]})
        ),
        "inputs[0].seat: seat 0 is a bot seat"
    );
    // a move for another piece, or one that does not fit: rejected, the seat still needs a move
    let start = ok(&mut api, json!({"op": "observe", "seat": 0}))["start"].clone();
    let cur = start["queue"][0].as_str().unwrap().to_string();
    let other = if cur == "T" { "S" } else { "T" };
    let t = ok(
        &mut api,
        json!({"op": "match_tick", "moves": [
            mv(0, false, json!({"type": other, "orientation": "north", "x": 4, "y": 0})),
            mv(2, false, json!({"type": "I", "orientation": "north", "x": 4, "y": 30})),
        ]}),
    );
    let rejected = t["rejected"].as_array().unwrap();
    assert_eq!(
        rejected[0],
        json!({"seat": 0, "reason": format!("the piece to place is {cur}")})
    );
    assert_eq!(rejected[1]["seat"], 2);
    assert_eq!(t["needs_move"], json!([0, 2]));
    // the worker's own answer is played
    let mut w = Worker::new();
    w.rules(
        0,
        &ok(&mut api, json!({"op": "tbp_rules", "seat": 0}))["msg"],
    );
    let start = ok(&mut api, json!({"op": "observe", "seat": 0}))["start"].clone();
    let (m, info, _) = w.suggest(0, &start).unwrap();
    let t = ok(
        &mut api,
        json!({"op": "match_tick", "moves": [{"seat": 0, "hold": m["hold"], "info": info,
               "placement": {"location": m["location"], "spin": m["spin"]}}]}),
    );
    assert_eq!(t["rejected"], json!([]));
    assert_eq!(t["snapshot"]["seats"][0]["stats"]["pieces"], 1);
    assert!(t["snapshot"]["seats"][0]["kill"].is_object());
    // a TBP session ends with quit
    let r = ok(
        &mut w.api,
        json!({"op": "tbp", "id": 0, "msg": {"type": "quit"}}),
    );
    assert_eq!(r["out"], json!([]));
    let r = ok(
        &mut w.api,
        json!({"op": "tbp", "id": 0, "msg": "{\"type\":\"suggest\"}"}),
    );
    assert_eq!(r["out"][0]["reason"], "unexpected_message");
}

#[test]
fn info_lists_the_bot_levels() {
    let mut api = Api::new();
    let info = ok(&mut api, json!({"op": "info"}));
    assert_eq!(
        info["levels"],
        json!([
            "beginner",
            "easy",
            "medium",
            "hard",
            "expert",
            "max",
            "train-d",
            "train-c",
            "train-b",
            "train-a",
            "train-s",
            "train-ss",
            "train-u",
            "train-x"
        ])
    );
    assert_eq!(info["default_level"], "medium");
    assert_eq!(
        serde_json::from_value::<Profiles>(info["profiles"].clone()).unwrap(),
        Profiles::builtin()
    );
    assert_eq!(info["enums"]["seat_kinds"], json!(["human", "bot"]));
}

/// `observe {frame}`: the lock stamp (the next frame without hard drop), the multiplier and the entry cap are
/// those of the move played at that frame, as observing then would give them; a frame TBP cannot carry is refused.
#[test]
fn observe_reads_the_lock_at_the_frame_the_move_is_played() {
    for name in ["tetra-league-s2", "classic"] {
        let mut rules = preset(name);
        rules.garbage.multiplier = tb_engine::config::Ramp::new(1.0, 0.6, 30);
        rules.garbage.cap = tb_engine::config::Ramp::new(4.0, 3.0, 60);
        let new = json!({"op": "match_new", "rules": rules, "seed": 1, "seats": bots(2)});
        let mut api = Api::new();
        ok(&mut api, new.clone());
        let ahead =
            ok(&mut api, json!({"op": "observe", "seat": 0, "frame": 600}))["start"].clone();
        let hard = rules.allow_hard_drop;
        assert_eq!(ahead["frame"], if hard { 600 } else { 601 }, "{name}");
        for _ in 0..600 {
            ok(&mut api, json!({"op": "match_tick"}));
        }
        let now = ok(&mut api, json!({"op": "observe", "seat": 0}))["start"].clone();
        for k in [
            "frame",
            "multiplier",
            "garbage_cap",
            "twenty_g",
            "current",
            "board",
            "queue",
        ] {
            assert_eq!(ahead[k], now[k], "{name}: {k}");
        }
        assert!(now["multiplier"].as_f64().unwrap() > 1.0, "{name}: {now}");
        assert_eq!(
            err(
                &mut api,
                json!({"op": "observe", "seat": 0, "frame": 4_294_967_295u32})
            ),
            "frame: 4294967295 is out of range (allowed: below 2^30)"
        );
    }
}
