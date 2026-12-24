//! What the snapshot shows of a bot seat besides the match: its next move key by key (`show_keys`), what it let go on
//! purpose (`missed`), and the score of a human seat whose piece still falls when time is up.

use serde_json::{json, Value};
use tb_bot::tbp::{from_location, Location};
use tb_engine::piece::cells;
use tb_engine::presets::preset;
use tb_engine::{Objective, RuleConfig};
use tb_wasm::Api;

fn call(api: &mut Api, req: Value) -> Value {
    serde_json::from_str(&api.call(req.to_string().as_bytes())).expect("responses are JSON")
}

fn ok(api: &mut Api, req: Value) -> Value {
    let v = call(api, req.clone());
    assert_eq!(v["ok"], true, "{req}: {v}");
    v
}

/// A solo bot match and the bot's TBP session (in another instance, as a worker's).
struct Seat {
    api: Api,
    worker: Api,
}

impl Seat {
    fn new(rules: &RuleConfig, seed: u32, level: &str) -> Seat {
        let (mut api, mut worker) = (Api::new(), Api::new());
        let seats = [json!({"kind": "bot", "profile": level})];
        ok(
            &mut api,
            json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats}),
        );
        let msg = ok(&mut api, json!({"op": "tbp_rules", "seat": 0}))["msg"].clone();
        ok(&mut worker, json!({"op": "tbp", "msg": msg}));
        Seat { api, worker }
    }

    fn suggest(&mut self) -> Value {
        let start = ok(&mut self.api, json!({"op": "observe", "seat": 0}))["start"].clone();
        ok(&mut self.worker, json!({"op": "tbp", "msg": start}));
        ok(
            &mut self.worker,
            json!({"op": "tbp", "msg": {"type": "suggest"}}),
        )["out"][0]
            .clone()
    }

    fn tick(&mut self, s: Option<&Value>) -> Value {
        let moves: Vec<Value> = s
            .map(|s| {
                let mv = &s["moves"][0];
                json!({"seat": 0, "hold": mv["hold"], "info": s["move_info"],
                       "placement": {"location": mv["location"], "spin": mv["spin"]}})
            })
            .into_iter()
            .collect();
        let v = ok(&mut self.api, json!({"op": "match_tick", "moves": moves}));
        assert_eq!(v["rejected"], json!([]));
        v["snapshot"].clone()
    }
}

/// Cells as a sorted list of pairs.
fn sorted(flat: &Value) -> Vec<(i64, i64)> {
    let v: Vec<i64> = flat
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_i64().unwrap())
        .collect();
    let mut c: Vec<_> = v.chunks(2).map(|p| (p[0], p[1])).collect();
    c.sort_unstable();
    c
}

fn placed(rules: &RuleConfig, mv: &Value) -> Vec<(i64, i64)> {
    let loc: Location = serde_json::from_value(mv["location"].clone()).unwrap();
    let s = from_location(rules.kickset, &loc).unwrap();
    let mut c: Vec<_> = cells(rules.kickset, s.piece, s.rot)
        .iter()
        .map(|&(dx, dy)| ((s.x + dx) as i64, (s.y + dy) as i64))
        .collect();
    c.sort_unstable();
    c
}

/// Every key moves the shown piece in the frame after it is pressed, the last one to where the move locks; the held
/// piece goes to the hold slot; and the match is the one played without `show_keys`.
#[test]
fn the_keys_of_a_move_are_shown_one_by_one_and_change_nothing() {
    let mut twenty_g = preset("tetra-league-s2").unwrap();
    twenty_g.gravity.base = 20.0;
    for (rules, moves) in [
        (preset("tetra-league-s2").unwrap(), 60),
        (preset("quick-play").unwrap(), 60),
        (twenty_g, 40),
    ] {
        let mut shown = Seat::new(&rules, 5, "train-s");
        let mut plain = Seat::new(&rules, 5, "train-s");
        let mut snap = shown.tick(None);
        plain.tick(None);
        let (mut holds, mut turns) = (0, 0);
        for _ in 0..moves {
            let s = shown.suggest();
            assert_eq!(s, plain.suggest());
            let spawn = snap["seats"][0].clone();
            let inputs = s["move_info"]["inputs"].as_array().unwrap().clone();
            let f0 = snap["frame"].as_u64().unwrap();
            // the first key waits two frames, the others follow every three
            let at: Vec<u64> = (0..inputs.len() as u64).map(|i| f0 + 2 + 3 * i).collect();
            let r = ok(
                &mut shown.api,
                json!({"op": "show_keys", "seat": 0, "inputs": inputs, "at": at}),
            );
            let steps = r["cells"].as_array().unwrap();
            assert_eq!(steps.len(), inputs.len());
            assert_eq!(
                sorted(steps.last().unwrap()),
                placed(&rules, &s["moves"][0])
            );
            for f in f0.. {
                let last = f == *at.last().unwrap();
                snap = shown.tick(last.then_some(&s));
                let other = plain.tick(last.then_some(&s));
                if last {
                    assert_eq!(snap, other, "after the lock nothing is shown any more");
                    break;
                }
                let now = &snap["seats"][0];
                let pressed = at.iter().filter(|&&a| a <= f).count();
                if pressed == 0 {
                    assert_eq!(snap, other);
                    continue;
                }
                assert_eq!(now["piece"]["cells"], steps[pressed - 1]);
                let low = |c: &Value| sorted(c).iter().map(|p| p.1).min().unwrap();
                assert!(low(&now["piece"]["ghost"]) <= low(&now["piece"]["cells"]));
                turns += (now["piece"]["cells"] != spawn["piece"]["cells"]) as u32;
                if inputs[0] == "hold" {
                    holds += 1;
                    assert_eq!(now["hold"], spawn["piece"]["piece"]);
                    assert_eq!(now["hold_locked"], true);
                    let from_queue = spawn["hold"].is_null();
                    let next = if from_queue {
                        &spawn["queue"][0]
                    } else {
                        &spawn["hold"]
                    };
                    assert_eq!(&now["piece"]["piece"], next);
                    assert_eq!(now["queue"][0], spawn["queue"][from_queue as usize]);
                } else {
                    assert_eq!(
                        (&now["hold"], &now["queue"]),
                        (&spawn["hold"], &spawn["queue"])
                    );
                }
            }
            let hash = |s: &Seat| s.api.world().unwrap().game_match().full_hash();
            assert_eq!(hash(&shown), hash(&plain));
            if snap["seats"][0]["alive"] != true {
                break;
            }
        }
        assert!(
            holds > 0 && turns > 20,
            "{}: {holds} holds, {turns} moved",
            rules.name
        );
    }
}

#[test]
fn show_keys_refuses_what_cannot_be_pressed() {
    let mut s = Seat::new(&preset("tetra-league-s2").unwrap(), 5, "train-b");
    let mut err = |inputs: Value, at: Value| {
        let v = call(
            &mut s.api,
            json!({"op": "show_keys", "seat": 0, "inputs": inputs, "at": at}),
        );
        assert_eq!(v["ok"], false, "{v}");
        v["error"].as_str().unwrap().to_string()
    };
    assert_eq!(err(json!(["left"]), json!([])), "at: 0 frames for 1 inputs");
    assert_eq!(
        err(json!(["left", "cw"]), json!([5, 4])),
        "at: the frames must not decrease"
    );
    assert_eq!(
        err(json!(["das_left", "left"]), json!([1, 2])),
        "inputs[1]: Left is blocked"
    );
    assert_eq!(
        err(json!(["left", "hold"]), json!([1, 2])),
        "inputs[1]: hold is not available"
    );
    assert!(err(json!(["up"]), json!([1])).contains("unknown variant `up`"));
}

/// `missed`: exactly the moves whose `move_info` has one, the last of them as given, counted; kept over other moves.
#[test]
fn the_snapshot_counts_what_was_let_go() {
    let mut s = Seat::new(&preset("tetra-league-s2").unwrap(), 5, "train-d");
    let mut snap = s.tick(None);
    let (mut count, mut last) = (0, Value::Null);
    for _ in 0..80 {
        assert_eq!(snap["seats"][0]["missed"], last);
        let mv = s.suggest();
        let frame = snap["frame"].clone();
        snap = s.tick(Some(&mv));
        if let Some(what) = mv["move_info"].get("missed") {
            count += 1;
            last = json!({"what": what, "frame": frame, "count": count});
        }
        if snap["seats"][0]["alive"] != true {
            break;
        }
    }
    assert!(count > 0);
}

/// A finishing blow let go is one decision for as long as it is on, move after move: noted at its first move and
/// counted once. Every other kind is a decision of its own each time.
#[test]
fn a_finishing_blow_let_go_counts_once_while_it_is_on() {
    let mut s = Seat::new(&preset("tetra-league-s2").unwrap(), 5, "train-b");
    s.tick(None);
    let (finish, skim) = (json!({"what": "finish"}), json!({"what": "skim"}));
    let (mut count, mut last) = (0, Value::Null);
    for (what, new) in [
        (None, false),
        (Some(&finish), true),
        (Some(&finish), false),
        (Some(&finish), false),
        (None, false),
        (Some(&finish), true),
        (Some(&skim), true),
        (Some(&skim), true),
        (Some(&finish), true),
        (Some(&finish), false),
    ] {
        let mut mv = s.suggest();
        let info = mv["move_info"].as_object_mut().unwrap();
        info.remove("missed");
        if let Some(what) = what {
            info.insert("missed".into(), what.clone());
        }
        let snap = s.tick(Some(&mv));
        if new {
            count += 1;
            let frame = snap["frame"].as_u64().unwrap() - 1;
            last = json!({"what": what, "frame": frame, "count": count});
        }
        assert_eq!(snap["seats"][0]["missed"], last);
    }
}

/// Blitz against a player whose piece still falls when time is up: the soft-dropped rows the score shows are in the
/// score that is compared.
#[test]
fn rows_dropped_before_time_is_up_count_for_the_ranking() {
    let mut rules = preset("blitz").unwrap();
    rules.objective = Objective::Timed { frames: 60 };
    let mut api = Api::new();
    let seats = [json!({"kind": "human"}), json!({"kind": "human"})];
    ok(
        &mut api,
        json!({"op": "match_new", "rules": rules, "seed": 5, "seats": seats}),
    );
    let press = json!([{"seat": 1, "events": [{"key": "softDrop", "down": true, "subframe": 0}]}]);
    let mut v = Value::Null;
    for f in 0..60 {
        let inputs = if f == 50 { press.clone() } else { json!([]) };
        v = ok(&mut api, json!({"op": "match_tick", "inputs": inputs}));
    }
    let snap = &v["snapshot"];
    let score = |p: usize| snap["seats"][p]["stats"]["score"].as_u64().unwrap();
    assert!(score(1) > score(0), "{} {}", score(1), score(0));
    let m = api.world().unwrap().game_match();
    assert_eq!([m.game(0).score(), m.game(1).score()], [score(0), score(1)]);
    assert_eq!(
        (snap["finished"].clone(), snap["winner"].clone()),
        (json!(true), json!(1))
    );
}
