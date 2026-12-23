//! Realtime stepper: golden differential replays (tests/golden/realtime_*.json, triangle.js v4.2.8), hand-derived
//! scenarios for what the recordings do not exercise, and `Controls`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use tb_engine::game::{Game, GARBAGE_KIND};
use tb_engine::realtime::{self, Controller, Controls, InitialMode, Key, KeyEvent, LockRequest};
use tb_engine::{
    AllClear, B2bCharging, Board, GarbageEntry, Piece, Ramp, RuleConfig, Spin, TetrioRng,
};

// ---------------------------------------------------------------------------------------------------------------
// Golden replays
// ---------------------------------------------------------------------------------------------------------------

fn de<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// triangle `EngineInitializeParams` → our rules.
fn rules_from(p: &Value) -> RuleConfig {
    let ramp = |v: &Value| {
        Ramp::new(
            num(&v["value"]),
            num(&v["increase"]),
            num(&v["marginTime"]) as u32,
        )
    };
    let mut r = RuleConfig {
        board_width: num(&p["board"]["width"]) as u8,
        board_height: num(&p["board"]["height"]) as u8,
        kickset: de(&p["kickTable"]),
        bag: de(&p["queue"]["type"]),
        gravity: ramp(&p["gravity"]),
        // triangle has no ARE and no lockout (both TODO in engine/index.ts #lock / initiatePiece)
        are: 0,
        line_clear_are: 0,
        lockout: false,
        ..RuleConfig::default()
    };
    let o = &p["options"];
    r.stock = num(&o["stock"]) as u8;
    r.spins = de(&o["spinBonuses"]);
    r.combo_table = de(&o["comboTable"]);
    r.garbage.target_bonus = de(&o["garbageTargetBonus"]);
    r.clutch = o["clutch"] == true;
    r.garbage.blocking = de(&o["garbageBlocking"]);
    let g = &p["garbage"];
    r.garbage.enabled = true;
    r.garbage.entry = GarbageEntry::Instant;
    r.garbage.cap = ramp(&g["cap"]);
    r.garbage.cap_max = num(&g["cap"]["max"]);
    r.garbage.absolute_cap = num(&g["cap"]["absolute"]) as u16;
    let m = &g["messiness"];
    r.garbage.messiness_change = num(&m["change"]);
    r.garbage.messiness_inner = num(&m["within"]);
    r.garbage.messiness_nosame = m["nosame"] == true;
    r.garbage.messiness_timeout = num(&m["timeout"]) as u32;
    r.garbage.messiness_center = m["center"] == true;
    r.garbage.speed = num(&g["garbage"]["speed"]) as u16;
    r.garbage.hole_size = num(&g["garbage"]["holeSize"]) as u8;
    r.garbage.multiplier = ramp(&g["multiplier"]);
    r.garbage.rounding = de(&g["rounding"]);
    r.garbage.opener_phase = num(&g["openerPhase"]) as u16;
    r.garbage.special_bonus = g["specialBonus"] == true;
    // triangle adds `pc.b2b` instead of the clear's own +1 and always gives the B2B bonus: the client's options
    // with sends on and dupes off (as in tests/golden.rs)
    r.all_clear = (p["pc"] != false).then(|| AllClear {
        garbage: num(&p["pc"]["garbage"]),
        b2b: num(&p["pc"]["b2b"]) as u8,
        b2b_sends: true,
        b2b_dupes: false,
        charges: false,
    });
    r.b2b_chaining = p["b2b"]["chaining"] == true;
    r.b2b_charging = (p["b2b"]["charging"] != false).then(|| B2bCharging {
        at: num(&p["b2b"]["charging"]["at"]) as u8,
        base: num(&p["b2b"]["charging"]["base"]) as u8,
    });
    let mv = &p["misc"]["movement"];
    r.infinite_movement = mv["infinite"] == true;
    r.lock_resets = num(&mv["lockResets"]) as u8;
    r.lock_delay = Ramp::constant(num(&mv["lockTime"]));
    r.gravity_may_20g = mv["may20G"] == true;
    let al = &p["misc"]["allowed"];
    r.allow_180 = al["spin180"] == true;
    r.allow_hard_drop = al["hardDrop"] == true;
    r.hold = al["hold"] == true;
    r.infinite_hold = p["misc"]["infiniteHold"] == true;
    r.validate().unwrap();
    r
}

fn handling_from(h: &Value) -> realtime::Handling {
    realtime::Handling {
        das: num(&h["das"]),
        arr: num(&h["arr"]),
        sdf: num(&h["sdf"]),
        dcd: num(&h["dcd"]),
        safelock: h["safelock"] == true,
        cancel: h["cancel"] == true,
        may20g: h["may20g"] == true,
        irs: de(&h["irs"]),
        ihs: de(&h["ihs"]),
    }
}

/// JSON equality with numbers compared as f64 (the recordings print integral floats as integers).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        _ => a == b,
    }
}

fn sym(p: Piece) -> String {
    p.to_char().to_ascii_lowercase().to_string()
}

fn spin_name(s: Spin) -> &'static str {
    match s {
        Spin::None => "none",
        Spin::Mini => "mini",
        Spin::Full => "normal",
    }
}

/// Rows bottom-up, `.` empty, piece letters, `G` garbage, trailing empty rows trimmed (refgen encodeBoard).
fn board_rows(g: &Game) -> Vec<String> {
    let b = g.board();
    let mut rows: Vec<String> = (0..b.total_rows())
        .map(|y| {
            (0..b.width())
                .map(|x| match g.cell_kind(x, y) {
                    0 => '.',
                    GARBAGE_KIND => 'G',
                    k => Piece::from_index(k as usize - 1)
                        .unwrap()
                        .to_char()
                        .to_ascii_lowercase(),
                })
                .collect()
        })
        .collect();
    while rows.last().is_some_and(|r| r.chars().all(|c| c == '.')) {
        rows.pop();
    }
    rows
}

/// Mutable replay context of one trace: the engine side plus the bookkeeping triangle keeps in stats.
struct Replay {
    game: Game,
    ctl: Controller,
    /// triangle cid → our garbage item id, and back.
    ids: BTreeMap<u64, u32>,
    cids: BTreeMap<u32, u64>,
    received: u64,
    garbage_cleared: u64,
    tanked: u64,
}

impl Replay {
    fn new(t: &Value, handling: realtime::Handling) -> Replay {
        let rules = Arc::new(rules_from(&t["params"]));
        Replay {
            game: Game::new(Arc::clone(&rules), num(&t["seed"]) as u32),
            ctl: Controller::new(&rules, handling),
            ids: BTreeMap::new(),
            cids: BTreeMap::new(),
            received: 0,
            garbage_cleared: 0,
            tanked: 0,
        }
    }

    fn ige(&mut self, e: &Value) {
        let d = &e["data"]["data"];
        match e["data"]["type"].as_str().unwrap() {
            "interaction" => {
                let amount = num(&d["amt"]);
                let id = self.game.receive_unconfirmed(amount as u16, 0).unwrap();
                self.ids.insert(num(&d["iid"]) as u64, id);
                self.cids.insert(id, num(&d["iid"]) as u64);
                self.received += amount as u64;
            }
            "interaction_confirm" => {
                let id = self.ids[&(num(&d["iid"]) as u64)];
                self.game.confirm_garbage(id, num(&e["frame"]) as u32);
            }
            t => panic!("unexpected ige {t}"),
        }
    }

    /// Compares a recorded lock (refgen lockRec) with our state right after `Game::lock`; returns the first
    /// differing field.
    fn check_lock(
        &self,
        req: &LockRequest,
        res: &tb_engine::game::LockResult,
        l: &Value,
    ) -> Option<String> {
        let g = &self.game;
        let cs = g.combo_state();
        let mut diffs: Vec<String> = Vec::new();
        let mut cmp = |field: &str, ours: Value, theirs: &Value| {
            if !same(&ours, theirs) {
                diffs.push(format!("{field}: ours {ours} ref {theirs}"));
            }
        };
        cmp("lines", res.lines.into(), &l["lines"]);
        cmp("spin", spin_name(res.spin).into(), &l["spin"]);
        cmp(
            "garbageCleared",
            res.garbage_cleared.into(),
            &l["garbageCleared"],
        );
        cmp("raw", res.raw_attack.amounts().as_slice().into(), &l["raw"]);
        cmp("sent", res.sent.as_slice().into(), &l["sent"]);
        cmp("surge", res.surge.into(), &l["surge"]);
        let added: Value = if res.lines > 0 {
            false.into()
        } else {
            res.tanked
                .iter()
                .map(|t| {
                    Value::from(vec![
                        self.cids[&t.id],
                        t.column as u64,
                        1,
                        t.hole_size as u64,
                    ])
                })
                .collect::<Vec<_>>()
                .into()
        };
        cmp("added", added, &l["added"]);
        cmp("topout", res.topout.into(), &l["topout"]);
        let stats = vec![
            cs.b2b as i64,
            cs.combo as i64,
            g.pieces() as i64,
            g.lines() as i64,
            g.sent_total() as i64,
            g.attack_total() as i64,
            self.received as i64,
            self.garbage_cleared as i64,
        ];
        cmp("stats", stats.into(), &l["stats"]);
        cmp("board", board_rows(g).into(), &l["board"]);
        cmp("hold", g.hold_piece().map(sym).into(), &l["hold"]);
        let hold_locked = g.rules().hold && !g.is_dead() && !g.can_hold();
        cmp("holdLocked", hold_locked.into(), &l["holdLocked"]);
        cmp(
            "next",
            g.queue()[..7]
                .iter()
                .map(|&p| sym(p))
                .collect::<Vec<_>>()
                .into(),
            &l["next"],
        );
        // triangle's item frame: the confirm frame (travel end − speed), or MAX_SAFE_INTEGER − speed in flight
        let speed = g.rules().garbage.speed as u64;
        let q: Vec<Value> = g
            .garbage()
            .segments()
            .iter()
            .map(|i| {
                let frame = i
                    .hit_frame
                    .map_or((1u64 << 53) - 1 - speed, |h| h as u64 - speed);
                Value::from(vec![
                    Value::from(self.cids[&i.id]),
                    Value::from(i.amount),
                    Value::from(i.hole_size),
                    Value::from(frame),
                    Value::from(i.hit_frame.is_some()),
                ])
            })
            .collect();
        let ref_q: Vec<Value> = l["gq"]["q"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                let i = i.as_array().unwrap();
                Value::from(vec![
                    i[0].clone(),
                    i[2].clone(),
                    i[3].clone(),
                    i[4].clone(),
                    i[5].clone(),
                ])
            })
            .collect();
        cmp("gq.q", q.into(), &ref_q.into());
        let seed = TetrioRng::new(num(&l["gq"]["seed"]) as u32);
        if seed != g.garbage().rng() {
            diffs.push(format!(
                "gq.seed: ours {:?} ref {seed:?}",
                g.garbage().rng()
            ));
        }
        let mut cmp = |field: &str, ours: Value, theirs: &Value| {
            if !same(&ours, theirs) {
                diffs.push(format!("{field}: ours {ours} ref {theirs}"));
            }
        };
        cmp(
            "gq.lastColumn",
            g.garbage().last_column().into(),
            &l["gq"]["lastColumn"],
        );
        cmp(
            "gq.changed",
            g.garbage().has_changed_column().into(),
            &l["gq"]["changed"],
        );
        cmp("gq.sent", g.garbage().sent().into(), &l["gq"]["sent"]);
        cmp("gq.received", self.tanked.into(), &l["gq"]["received"]);
        cmp("frame", req.frame.into(), &l["frame"]);
        let d = l["dyn"].as_array().unwrap();
        cmp("dyn.gravity", g.gravity().into(), &d[0]);
        cmp("dyn.multiplier", g.multiplier().into(), &d[1]);
        cmp("dyn.cap", g.garbage_cap_value().into(), &d[2]);
        if !res.topout {
            let c = self.ctl.falling().unwrap();
            cmp(
                "falling",
                Value::from(vec![
                    sym(c.piece).into(),
                    Value::from(c.x),
                    Value::from(c.y),
                    Value::from(c.rot),
                ]),
                &l["falling"],
            );
        }
        (!diffs.is_empty()).then(|| diffs.join("; "))
    }
}

/// A recorded frame's key events and IGEs.
fn frame_events(i: usize, fr: &Value) -> (Vec<KeyEvent>, Vec<&Value>) {
    let mut keys = Vec::new();
    let mut iges = Vec::new();
    for e in fr["ev"].as_array().map_or(&[][..], |v| v) {
        match e["type"].as_str().unwrap() {
            "ige" => iges.push(e),
            ty => {
                assert!(
                    iges.is_empty(),
                    "frame {i}: key event after an IGE is not supported by this harness"
                );
                let d = &e["data"];
                keys.push(KeyEvent {
                    key: de(&d["key"]),
                    down: ty == "keydown",
                    subframe: num(&d["subframe"]),
                    hoisted: d["hoisted"] == true,
                });
            }
        }
    }
    (keys, iges)
}

/// Replays one trace; returns the first failure as "frame N: message".
fn replay_trace(t: &Value) -> Result<(usize, usize), String> {
    let mut r = Replay::new(t, handling_from(&t["params"]["handling"]));
    let init = &t["initial"];
    let c = r.game.current().unwrap();
    let ours = Value::from(vec![
        sym(c.piece).into(),
        Value::from(c.x),
        Value::from(c.y),
        Value::from(c.rot),
    ]);
    if !same(&ours, &init["falling"]) {
        return Err(format!(
            "initial falling: ours {ours} ref {}",
            init["falling"]
        ));
    }
    let next: Vec<String> = r.game.queue()[..7].iter().map(|&p| sym(p)).collect();
    if Value::from(next.clone()) != init["next"] {
        return Err(format!("initial next: ours {next:?} ref {}", init["next"]));
    }
    let mut locks = 0;
    let frames = t["frames"].as_array().unwrap();
    for (i, fr) in frames.iter().enumerate() {
        let err = |m: String| format!("frame {i}: {m}");
        let (keys, iges) = frame_events(i, fr);
        // triangle processes IGEs after the frame's key events and before the end-of-frame fall (#run, then
        // frame++ / #fall). IGEs only touch the garbage queue, so they are applied before the first lock of the
        // end-of-frame phase (`req.frame == i + 1`), or after the tick when there is none.
        let ref_locks = fr["locks"].as_array().map_or(&[][..], |v| v);
        let mut got = 0;
        let mut iges_done = false;
        let mut topout = false;
        let mut req = r.ctl.tick(&mut r.game, &keys);
        while let Some(q) = req {
            if q.frame == i as u32 + 1 && !iges_done {
                iges.iter().for_each(|e| r.ige(e));
                iges_done = true;
            }
            let res = r.game.lock(q.state, q.spin, q.frame, q.hard);
            r.garbage_cleared += res.garbage_cleared as u64;
            r.tanked += res.tanked.len() as u64;
            let Some(l) = ref_locks.get(got) else {
                return Err(err(format!("unexpected lock {q:?}")));
            };
            r.ctl.after_lock(&r.game, &res);
            if let Some(d) = r.check_lock(&q, &res, l) {
                return Err(err(format!("lock {got} ({q:?}): {d}")));
            }
            got += 1;
            locks += 1;
            topout |= res.topout;
            req = r.ctl.resume(&mut r.game);
        }
        if !iges_done {
            iges.iter().for_each(|e| r.ige(e));
        }
        if got != ref_locks.len() {
            return Err(err(format!("{got} locks, reference {}", ref_locks.len())));
        }
        if topout {
            // Game ends the game at block-out; triangle only flags it and the recording stops after this frame.
            return Ok((i + 1, locks));
        }
        let f = r
            .ctl
            .piece()
            .ok_or_else(|| err("no falling piece".into()))?;
        let rf = fr["fall"].as_array().unwrap();
        let fields: [(&str, Value, &Value); 6] = [
            ("symbol", sym(f.state.piece).into(), &rf[0]),
            ("x", f.state.x.into(), &rf[1]),
            ("y", f.y.into(), &rf[2]),
            ("rotation", f.state.rot.into(), &rf[3]),
            ("locking", f.locking.into(), &rf[4]),
            ("lockResets", f.lock_resets.into(), &rf[5]),
        ];
        for (name, ours, theirs) in fields {
            if !same(&ours, theirs) {
                return Err(err(format!("fall.{name}: ours {ours} ref {theirs}")));
            }
        }
    }
    Ok((frames.len(), locks))
}

/// The handling as the client normalises it at game start, written out here independently of `Controller::new`.
// src: TETR.IO client SetOptions `S.handling={arr:Math.floor(10*Math.max(0,Math.min(t.arr,5)))/10,das:Math.floor(10*
//      Math.max(1,Math.min(t.das,20)))/10,dcd:Math.floor(10*Math.max(0,Math.min(t.dcd||0,20)))/10,sdf:Math.floor(
//      Math.max(5,Math.min(t.sdf,41))),…}`
fn client_handling(h: realtime::Handling) -> realtime::Handling {
    let tenths = |v: f64, lo: f64, hi: f64| (10.0 * v.clamp(lo, hi)).floor() / 10.0;
    realtime::Handling {
        das: tenths(h.das, 1.0, 20.0),
        arr: tenths(h.arr, 0.0, 5.0),
        sdf: h.sdf.clamp(5.0, 41.0).floor(),
        dcd: tenths(h.dcd, 0.0, 20.0),
        ..h
    }
}

/// GOLDEN EXCEPTION (named predicate): triangle.js uses the handling it is given, the client clamps and floors it at
/// game start (source priority: client). A trace whose handling the client would change (h3: sdf 2 → 5) is not
/// compared with the recording; instead the controller must play its recorded inputs exactly as it plays them with
/// the client-normalised handling.
fn client_changes_handling(h: realtime::Handling) -> bool {
    client_handling(h) != h
}

/// Every lock request and the falling piece after every frame, replaying the trace's inputs with `handling`.
fn replay_states(t: &Value, handling: realtime::Handling) -> Vec<String> {
    let mut r = Replay::new(t, handling);
    let mut out = Vec::new();
    for (i, fr) in t["frames"].as_array().unwrap().iter().enumerate() {
        let (keys, iges) = frame_events(i, fr);
        let mut iges_done = false;
        let mut req = r.ctl.tick(&mut r.game, &keys);
        while let Some(q) = req {
            if q.frame == i as u32 + 1 && !iges_done {
                iges.iter().for_each(|e| r.ige(e));
                iges_done = true;
            }
            let res = r.game.lock(q.state, q.spin, q.frame, q.hard);
            r.ctl.after_lock(&r.game, &res);
            out.push(format!("frame {i}: {q:?}"));
            if res.topout {
                return out;
            }
            req = r.ctl.resume(&mut r.game);
        }
        if !iges_done {
            iges.iter().for_each(|e| r.ige(e));
        }
        out.push(format!("frame {i}: {:?}", r.ctl.piece()));
    }
    out
}

/// Replays every trace of a golden file; returns how many were covered by the handling exception.
fn golden(file: &str) -> usize {
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    let d: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut failures = Vec::new();
    let mut exceptions = 0;
    for t in d["traces"].as_array().unwrap() {
        let name = t["name"].as_str().unwrap();
        let h = handling_from(&t["params"]["handling"]);
        if client_changes_handling(h) {
            exceptions += 1;
            let ours = replay_states(t, h);
            let client = replay_states(t, client_handling(h));
            if let Some(i) =
                (0..ours.len().max(client.len())).find(|&i| ours.get(i) != client.get(i))
            {
                failures.push(format!(
                    "{file} {name}: handling {h:?} differs from the client-normalised one at {:?} vs {:?}",
                    ours.get(i),
                    client.get(i)
                ));
            }
            continue;
        }
        match replay_trace(t) {
            Ok((frames, locks)) => {
                assert_eq!(
                    frames,
                    t["frames"].as_array().unwrap().len(),
                    "{file} {name}"
                );
                assert_eq!(
                    locks as u64,
                    t["pieces"].as_u64().unwrap(),
                    "{file} {name}: lock count"
                );
            }
            Err(e) => failures.push(format!("{file} {name} {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    exceptions
}

#[test]
fn golden_realtime_1() {
    assert_eq!(
        golden("realtime_1.json"),
        1,
        "handling exception: rt3_g0.02_h3 only"
    );
}

#[test]
fn golden_realtime_2() {
    assert_eq!(
        golden("realtime_2.json"),
        1,
        "handling exception: rt9_g1_h3 only"
    );
}

#[test]
fn golden_realtime_3() {
    assert_eq!(
        golden("realtime_3.json"),
        1,
        "handling exception: rt15_g22_may20G_h3 only"
    );
}

#[test]
fn golden_realtime_4() {
    assert_eq!(
        golden("realtime_4.json"),
        1,
        "handling exception: rt21_g0.5_ramp_no20G_h3 only"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Hand-derived scenarios. Citations: triangle = ref triangle.js v4.2.8 src/engine/index.ts (line numbers); client =
// the TETR.IO client function of the same name. Expected values are worked out from those lines in the comments.
// Common setup: 10×20, SRS+, seed 501 (queue T L I S O J Z …), T spawns rot 0 at x = 3, y = 22.04 (triangle
// utils/tetromino constructor: x = floor(10/2 − 3/2) = 3, y = height + 2.04). T rot 0 cells relative to (x, y):
// (1,0) (0,−1) (1,−1) (2,−1), so it is 3 wide (wall at x = 7) and rests on the floor at y = 1.
// ---------------------------------------------------------------------------------------------------------------

const SEED: u32 = 501;

/// das 10, arr 2, sdf 6, dcd 0, every option off.
fn base_handling() -> realtime::Handling {
    realtime::Handling {
        das: 10.0,
        arr: 2.0,
        sdf: 6.0,
        dcd: 0.0,
        safelock: false,
        cancel: false,
        may20g: true,
        irs: InitialMode::Off,
        ihs: InitialMode::Off,
    }
}

fn rules_g(gravity: f64) -> RuleConfig {
    RuleConfig {
        gravity: Ramp::constant(gravity),
        ..RuleConfig::default()
    }
}

struct Sim {
    game: Game,
    ctl: Controller,
    /// Ticks run so far.
    ticks: u32,
}

impl Sim {
    fn new(rules: RuleConfig, handling: realtime::Handling) -> Sim {
        rules.validate().unwrap();
        let rules = Arc::new(rules);
        let game = Game::new(Arc::clone(&rules), SEED);
        assert_eq!(
            game.current().unwrap().piece,
            Piece::T,
            "seed {SEED} starts with T"
        );
        assert_eq!(
            &game.queue()[..2],
            &[Piece::L, Piece::I],
            "seed {SEED} continues L I"
        );
        Sim {
            game,
            ctl: Controller::new(&rules, handling),
            ticks: 0,
        }
    }

    /// One frame; every lock is applied to the game (lock → after_lock → resume) and returned.
    fn tick(&mut self, events: &[KeyEvent]) -> Vec<LockRequest> {
        let mut out = Vec::new();
        let mut req = self.ctl.tick(&mut self.game, events);
        while let Some(q) = req {
            let res = self.game.lock(q.state, q.spin, q.frame, q.hard);
            self.ctl.after_lock(&self.game, &res);
            out.push(q);
            req = self.ctl.resume(&mut self.game);
        }
        self.ticks += 1;
        out
    }

    /// Runs empty frames until `ticks` frames have run; panics on a lock.
    fn idle_until(&mut self, ticks: u32) {
        while self.ticks < ticks {
            let t = self.ticks;
            assert!(self.tick(&[]).is_empty(), "unexpected lock in tick {t}");
        }
    }

    fn x(&self) -> i8 {
        self.ctl.falling().expect("falling piece").x
    }

    fn y(&self) -> f64 {
        self.ctl.piece().expect("falling piece").y
    }
}

fn down(key: Key, subframe: f64) -> KeyEvent {
    KeyEvent {
        key,
        down: true,
        subframe,
        hoisted: false,
    }
}

fn up(key: Key, subframe: f64) -> KeyEvent {
    KeyEvent {
        key,
        down: false,
        subframe,
        hoisted: false,
    }
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

/// x after each tick, events per tick from `events(tick)`.
fn x_trace(sim: &mut Sim, ticks: u32, events: impl Fn(u32) -> Vec<KeyEvent>) -> Vec<i8> {
    (0..ticks)
        .map(|t| {
            assert!(
                sim.tick(&events(t)).is_empty(),
                "unexpected lock in tick {t}"
            );
            sim.x()
        })
        .collect()
}

// triangle #keydown 1665-1674 (#activateShift: das 0, arr = handling.arr, then one #__internal_shift), #processShift
// 1876-1900: arrDelta = max(0, d − max(0, das − s.das)); s.das = min(s.das + d, das); ARR 0 → board.width shifts.
// Right down at frame 0: x 3 → 4. Tick k ends with s.das = k + 1; in tick 9 das reaches 10 with arrDelta 0, s.arr =
// 0 ≥ arr 0 → 10 shifts, stopped by the wall at x = 7.
#[test]
fn das_charge_then_arr0_wall_slide() {
    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            arr: 0.0,
            ..base_handling()
        },
    );
    let xs = x_trace(&mut sim, 11, |t| {
        if t == 0 {
            vec![down(Key::Right, 0.0)]
        } else {
            vec![]
        }
    });
    assert_eq!(xs, [4, 4, 4, 4, 4, 4, 4, 4, 4, 7, 7]);
}

// Same lines with arr 2: #activateShift sets s.arr = 2, so tick 9 (das reached, arrDelta 0) shifts at once (x 5,
// s.arr 0); then +1 per frame → a shift every second tick: 11 (x 6), 13 (x 7, the wall).
#[test]
fn arr2_cadence() {
    let mut sim = Sim::new(rules_g(0.0), base_handling());
    let xs = x_trace(&mut sim, 15, |t| {
        if t == 0 {
            vec![down(Key::Right, 0.0)]
        } else {
            vec![]
        }
    });
    assert_eq!(xs, [4, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 6, 6, 7, 7]);
}

// DCD on a new piece: triangle initiatePiece 958 → #__internal_dcd 732-746 (STATE_WALL set and dcd > 0: s.das =
// min(s.das, das − dcd), s.arr = arr). arr 0, Right held: the T reaches x 7 in tick 9 and the failed shifts of ticks
// 9-11 keep STATE_WALL (#__internal_shift 1848-1870). Hard drop in tick 12: the L spawns at x 3 with s.das = 10 − 3
// = 7; ends of ticks 12, 13 charge to 8, 9; tick 14 reaches 10 → slide to x 7 (L is 3 wide). dcd 0: s.das stays 10,
// the L slides at the end of tick 12 already.
#[test]
fn dcd_after_new_piece() {
    for (dcd, expected) in [(3.0, [3, 3, 7]), (0.0, [7, 7, 7])] {
        let mut sim = Sim::new(
            rules_g(0.0),
            realtime::Handling {
                arr: 0.0,
                dcd,
                ..base_handling()
            },
        );
        let xs = x_trace(&mut sim, 12, |t| {
            if t == 0 {
                vec![down(Key::Right, 0.0)]
            } else {
                vec![]
            }
        });
        assert_eq!(xs[9..], [7, 7, 7], "dcd {dcd}");
        let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
        assert_eq!(locks.len(), 1);
        assert_eq!(
            locks[0].frame, 12,
            "a key-phase lock reports the frame before the increment"
        );
        assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
        let mut xs = vec![sim.x()];
        xs.extend(x_trace(&mut sim, 2, |_| vec![]));
        assert_eq!(xs, expected, "dcd {dcd}: L x after ticks 12-14");
    }
}

// DCD on a rotation: triangle #__internal_rotate 861 → #__internal_dcd. T at the wall (x 7, STATE_WALL from the
// failed ARR shifts); CCW in tick 12 → rot 3 in place (cells (1,0) (0,−1) (1,−1) (1,−2): 2 wide → wall at x 8),
// STATE_WALL still set → s.das = 7 → reaches 10 at the end of tick 14 → x 8. dcd 0 → x 8 at the end of tick 12.
#[test]
fn dcd_after_rotation() {
    for (dcd, expected) in [(3.0, [7, 7, 8]), (0.0, [8, 8, 8])] {
        let mut sim = Sim::new(
            rules_g(0.0),
            realtime::Handling {
                arr: 0.0,
                dcd,
                ..base_handling()
            },
        );
        x_trace(&mut sim, 12, |t| {
            if t == 0 {
                vec![down(Key::Right, 0.0)]
            } else {
                vec![]
            }
        });
        let xs = x_trace(&mut sim, 3, |t| {
            if t == 0 {
                vec![down(Key::RotateCcw, 0.0)]
            } else {
                vec![]
            }
        });
        assert_eq!(sim.ctl.falling().unwrap().rot, 3);
        assert_eq!(xs, expected, "dcd {dcd}: x after ticks 12-14");
    }
}

// Both directions held. triangle #activateShift 1818-1823 sets lastShift to the new key; #processShift 1877-1881
// only moves the key that is lastShift; #keyup 1749-1785: releasing Left makes Right lastShift again and, with
// `cancel`, resets Right to das 0 / arr = handling.arr.
// Right from frame 0: x 4 (ticks 0-8), 5 (9-10), 6 (11-12 would follow). Left down in tick 12: x 5, Right paused
// (its s.arr is 0 after the tick-11 shift). Left up in tick 15:
//   no cancel: Right keeps das 10, arr 0 → +1 per tick: shifts in ticks 16 (x 6) and 18 (x 7).
//   cancel: Right das 0 / arr 2 → das 10 again at the end of tick 24 (arrDelta 0, arr 2) → x 6; tick 26 → x 7.
#[test]
fn both_directions_held_with_and_without_cancel() {
    let events = |t: u32| match t {
        0 => vec![down(Key::Right, 0.0)],
        12 => vec![down(Key::Left, 0.0)],
        15 => vec![up(Key::Left, 0.0)],
        _ => vec![],
    };
    let mut sim = Sim::new(rules_g(0.0), base_handling());
    let xs = x_trace(&mut sim, 19, events);
    assert_eq!(
        xs,
        [4, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 6, 5, 5, 5, 5, 6, 6, 7]
    );

    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            cancel: true,
            ..base_handling()
        },
    );
    let xs = x_trace(&mut sim, 27, events);
    let mut expected = vec![4; 9];
    expected.extend([5, 5, 6]);
    expected.extend([5; 12]); // ticks 12-23
    expected.extend([6, 6, 7]); // ticks 24-26
    assert_eq!(xs, expected);
}

// Soft drop: triangle #fall 748-805: fall = gravity · sub; soft drop: sdf 41 → 400 · sub, else max(g · sdf · sub,
// 0.05 · sdf); moved in steps of ≤ 1 by #__internal_fall (694-719, y rounded to 1e-6).
// sdf 6, g 0.02: max(0.12, 0.3) = 0.3 per frame → y 21.74 after tick 0, 19.04 after tick 9.
// sdf 41: 400 → floor (y 1.04) in tick 0, and the failed fall adds the frame to `locking` (#__internal_lock 685).
#[test]
fn soft_drop_sdf6_vs_sdf41() {
    let mut sim = Sim::new(rules_g(0.02), base_handling());
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    assert!(approx(sim.y(), 21.74), "{}", sim.y());
    sim.idle_until(10);
    assert!(approx(sim.y(), 19.04), "{}", sim.y());
    assert_eq!(sim.ctl.falling().unwrap().y, 19);

    let mut sim = Sim::new(
        rules_g(0.02),
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    let f = sim.ctl.piece().unwrap();
    assert!(approx(f.y, 1.04), "{}", f.y);
    assert_eq!(f.state.y, 1);
    assert_eq!(f.locking, 1.0);
}

// Lock delay: #__internal_lock 685-692 locks when `locking > lockTime`. Grounded from tick 0 (g 0, sdf 41), locking =
// t + 1 after tick t, so the piece survives tick lockTime − 1 (locking = lockTime) and locks in tick lockTime,
// during the end-of-frame fall (frame already incremented: LockRequest.frame = lockTime + 1).
#[test]
fn lock_delay_expires_at_the_configured_frame() {
    for lock_time in [30.0, 18.0] {
        let rules = RuleConfig {
            lock_delay: Ramp::constant(lock_time),
            ..rules_g(0.0)
        };
        let mut sim = Sim::new(
            rules,
            realtime::Handling {
                sdf: 41.0,
                ..base_handling()
            },
        );
        assert!(sim.tick(&[down(Key::SoftDrop, 0.0)]).is_empty());
        sim.idle_until(lock_time as u32);
        assert_eq!(sim.ctl.piece().unwrap().locking, lock_time);
        let locks = sim.tick(&[]);
        assert_eq!(locks.len(), 1, "lock time {lock_time}");
        assert_eq!(locks[0].frame, lock_time as u32 + 1);
        assert!(!locks[0].hard);
        assert_eq!(locks[0].state.y, 1);
    }
}

/// Grounded T (sdf 41 from tick 0), then a Left / Right tap per tick from tick 1 (down at 0.1, up at 0.2).
fn tap(t: u32) -> Vec<KeyEvent> {
    match t {
        0 => vec![down(Key::SoftDrop, 0.0)],
        _ => {
            let k = if t % 2 == 1 { Key::Left } else { Key::Right };
            vec![down(k, 0.1), up(k, 0.2)]
        }
    }
}

// Lock resets: each successful shift does lockResets++ and, unless #shouldLock (668-673: !infinite && lockResets ≥
// limit), locking = 0 (#__internal_shift 1856-1867). Per tap tick: +0.1 (fall to 0.1), shift resets to 0, +0.1 (to
// 0.2), +0.8 (end) → locking 0.9, lockResets = tick. Tick 15: +0.1 → 1.0, the Left shift makes lockResets 15 =
// limit so locking is kept; the keyup's #processSubframe → #fall: #shouldLock and grounded → fall = 20 and
// forced lock (769-776) → #__internal_lock → lock in the key phase (frame 15), at x 2.
#[test]
fn lock_resets_exhausted_then_forced_lock() {
    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    for t in 0..15 {
        assert!(sim.tick(&tap(t)).is_empty(), "tick {t}");
        let f = sim.ctl.piece().unwrap();
        assert_eq!(f.lock_resets, t as u8, "tick {t}");
        if t > 0 {
            assert!(approx(f.locking, 0.9), "tick {t}: {}", f.locking);
        }
    }
    let locks = sim.tick(&tap(15));
    assert_eq!(locks.len(), 1);
    assert_eq!(
        (locks[0].frame, locks[0].hard, locks[0].state.x),
        (15, false, 2)
    );
}

// infinite_movement: #shouldLock is always false, so every shift resets locking; lockResets still counts to its
// 5-bit cap of 31 (client `lockresets<31&&lockresets++`). After the taps stop at locking 0.9, it locks when 0.9 + n >
// 30, n = 30: tick 70, end-of-frame (frame 71).
#[test]
fn infinite_movement_never_force_locks() {
    let rules = RuleConfig {
        infinite_movement: true,
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    for t in 0..41 {
        assert!(sim.tick(&tap(t)).is_empty(), "tick {t}");
    }
    let f = sim.ctl.piece().unwrap();
    assert_eq!(f.lock_resets, 31);
    assert!(approx(f.locking, 0.9));
    sim.idle_until(70);
    let locks = sim.tick(&[]);
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].frame, 71);
}

// Hard drop: triangle hardDrop 1365-1369 (slam, lock(true)) from #keydown 1740 after #processSubframe(0.3). Lock
// frame = 5 (key phase). g 0.02: ticks 0-4 move the T 22.04 → 22.02 → 22.00, which #__internal_fall 697 turns into
// 21.999999, → 21.979999 → 21.959999 → 21.939999. The L spawns at 22.04 and the end-of-frame #fall(0.7) moves it
// 0.014 → 22.026.
#[test]
fn hard_drop_lock_frame() {
    let mut sim = Sim::new(rules_g(0.02), base_handling());
    sim.idle_until(5);
    assert!(approx(sim.y(), 21.939999), "{}", sim.y());
    let locks = sim.tick(&[down(Key::HardDrop, 0.3)]);
    assert_eq!(locks.len(), 1);
    assert_eq!(
        (locks[0].frame, locks[0].hard, locks[0].state.y),
        (5, true, 1)
    );
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
    assert!(approx(sim.y(), 22.026), "{}", sim.y());
}

// Safelock: #fall 795 sets safeLock = 7 on a lock from #__internal_lock; client Fall decrements it at every call
// (`safelock>0&&safelock--`, triangle 750 has it as a TODO) and Harddrop is refused while it is > 0. The T locks
// in tick 30 (end of frame). Ticks 31-35 end at 6..2. Tick 36: the 0.5 subframe fall → 1, hard drop refused, end →
// 0. Tick 37: hard drop at 0.5 accepted (frame 37). With safelock off the first hard drop is accepted.
#[test]
fn safelock_refuses_hard_drop() {
    for safelock in [true, false] {
        let h = realtime::Handling {
            sdf: 41.0,
            safelock,
            ..base_handling()
        };
        let mut sim = Sim::new(rules_g(0.0), h);
        sim.tick(&[down(Key::SoftDrop, 0.0)]);
        sim.idle_until(30);
        assert_eq!(sim.tick(&[]).len(), 1, "lock-delay lock in tick 30");
        sim.idle_until(36);
        let first = sim.tick(&[down(Key::HardDrop, 0.5)]);
        if safelock {
            assert!(first.is_empty(), "refused in tick 36");
            let second = sim.tick(&[down(Key::HardDrop, 0.5)]);
            assert_eq!(second.len(), 1, "accepted in tick 37");
            assert_eq!((second[0].frame, second[0].hard), (37, true));
        } else {
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].frame, 36);
        }
    }
}

// Hold: triangle hold 1052-1065: refused when holdLocked (set by a hold unless infiniteHold, cleared by a lock).
// T held → L; second hold refused; hard drop → I; hold → T back, I held.
#[test]
fn hold_twice_refused() {
    for infinite_hold in [false, true] {
        let rules = RuleConfig {
            infinite_hold,
            ..rules_g(0.0)
        };
        let mut sim = Sim::new(rules, base_handling());
        sim.tick(&[down(Key::Hold, 0.0), up(Key::Hold, 0.5)]);
        assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
        assert_eq!(sim.game.hold_piece(), Some(Piece::T));
        sim.tick(&[down(Key::Hold, 0.0), up(Key::Hold, 0.5)]);
        if infinite_hold {
            assert_eq!(
                sim.ctl.falling().unwrap().piece,
                Piece::T,
                "infinite hold swaps back"
            );
            assert_eq!(sim.game.hold_piece(), Some(Piece::L));
            continue;
        }
        assert_eq!(
            sim.ctl.falling().unwrap().piece,
            Piece::L,
            "second hold refused"
        );
        assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
        assert_eq!(sim.ctl.falling().unwrap().piece, Piece::I);
        sim.tick(&[down(Key::Hold, 0.0)]);
        assert_eq!(sim.ctl.falling().unwrap().piece, Piece::T);
        assert_eq!(sim.game.hold_piece(), Some(Piece::I));
    }
}

// ARE: client FallingManager.Lock `s=n?lineclear_are:are; if(s) return wfm.WaitFrames(s,"are",{})`; WaitFrames
// targets frame + s and ExecuteWaitingFrames runs after the end-of-frame Fall when `target===frame`, calling
// Next. Hard drop in tick 0 (frame 0) with are 7 → target 7 → the L spawns at the end of tick 6, unmoved (the fall
// already ran). While asleep Harddrop is a no-op.
#[test]
fn are_delays_the_spawn() {
    let rules = RuleConfig {
        are: 7,
        line_clear_are: 12,
        ..rules_g(0.02)
    };
    let mut sim = Sim::new(rules, base_handling());
    assert_eq!(
        sim.tick(&[down(Key::HardDrop, 0.0), up(Key::HardDrop, 0.1)])
            .len(),
        1
    );
    for t in 1..6 {
        let ev = if t == 3 {
            vec![down(Key::HardDrop, 0.0)]
        } else {
            vec![]
        };
        assert!(sim.tick(&ev).is_empty());
        assert!(sim.ctl.falling().is_none(), "asleep after tick {t}");
    }
    sim.tick(&[]);
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
    assert!(approx(sim.y(), 22.04));
}

// Line-clear ARE: the T fills row 0's gap (columns 3-5) → 1 line → lineclear_are 12 → the L spawns in tick 11.
#[test]
fn line_clear_are_delays_the_spawn() {
    let rules = RuleConfig {
        are: 7,
        line_clear_are: 12,
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(rules, base_handling());
    sim.game.set_board(Board::from_strings(&["XXX...XXXX"]));
    assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
    sim.idle_until(11);
    assert!(sim.ctl.falling().is_none(), "asleep after tick 10");
    sim.tick(&[]);
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
}

// The game owns the ARE and the controller follows it (LockResult.spawn_delay, Game::advance_to). are 6, garbageare
// 7, 3 lines received at frame 0 (speed 20, phase 0) and ready when the T hard-drops in tick 25 (frame 25):
// - instant: ARE 6 and instant entry ⇒ the tank waits for the spawn (client ClearLines `nextwilltank`, "are" timer
//   `nextwilltank && TakeAllDamage(); Next()`): still pending after the lock; at frame 31 the lines enter, then the L
//   spawns, at the end of tick 30 (ExecuteWaitingFrames after the end-of-frame Fall);
// - delayed: tanked at the lock, ARE max(6, 3·7) = 21 (client FallingManager.Lock `s = max(s, lastreceivedcount ·
//   garbageare)`) ⇒ the lines enter at frames 32, 39, 46 and the L spawns at the end of tick 45.
#[test]
fn are_and_garbage_entry_follow_the_game() {
    for (entry, spawn_tick, delay) in [
        (GarbageEntry::Instant, 30, 6),
        (GarbageEntry::Delayed, 45, 21),
    ] {
        let mut rules = RuleConfig {
            are: 6,
            ..rules_g(0.0)
        };
        rules.garbage.entry = entry;
        rules.garbage.entry_are = 7;
        let mut sim = Sim::new(rules, base_handling());
        sim.game.receive_garbage(3, 1, 0);
        sim.idle_until(25);
        let req = sim
            .ctl
            .tick(&mut sim.game, &[down(Key::HardDrop, 0.0)])
            .unwrap();
        let res = sim.game.lock(req.state, req.spin, req.frame, req.hard);
        assert_eq!(res.spawn_delay, delay, "{entry:?}");
        sim.ctl.after_lock(&sim.game, &res);
        assert!(sim.ctl.resume(&mut sim.game).is_none());
        sim.ticks += 1;
        let pending = if entry == GarbageEntry::Instant { 3 } else { 0 };
        assert_eq!(
            sim.game.pending_garbage(),
            pending,
            "{entry:?}: after the lock"
        );
        sim.idle_until(spawn_tick);
        assert!(sim.ctl.falling().is_none(), "{entry:?}: asleep");
        assert!(sim.game.board().garbage_rows() < 3, "{entry:?}");
        sim.tick(&[]);
        assert_eq!(
            sim.ctl.falling().map(|f| f.piece),
            Some(Piece::L),
            "{entry:?}: spawned in tick {spawn_tick}"
        );
        assert_eq!(sim.game.board().garbage_rows(), 3, "{entry:?}");
        assert!(approx(sim.y(), 22.04), "{entry:?}: spawned after the fall");
    }
}

// During ARE: triangle #processShift 1891 returns while asleep only after charging das; #rotate / hold buffer IRS /
// IHS in tap mode (client Rotate `irs==="tap"`, hold 1053-1056), applied by initiatePiece 985-1000.
// are 7, hard drop in tick 0. (a) Right down in tick 1: das 1..6 by tick 6 (spawn), 10 at the end of tick 10 → arr
// 2 ≥ 2 → x 4 (without the ARE charge it would wait until tick 16). (b) CW in tick 2 → the L spawns in rot 1.
// (c) Hold in tick 2 → the L goes to hold at spawn and the I comes out.
#[test]
fn are_charges_das_and_buffers_irs_ihs() {
    let rules = RuleConfig {
        are: 7,
        ..rules_g(0.0)
    };
    let tap_mode = realtime::Handling {
        irs: InitialMode::Tap,
        ihs: InitialMode::Tap,
        ..base_handling()
    };
    let mut sim = Sim::new(rules.clone(), tap_mode);
    sim.tick(&[down(Key::HardDrop, 0.0)]);
    sim.tick(&[down(Key::Right, 0.0)]);
    sim.idle_until(6);
    assert!(sim.ctl.falling().is_none());
    let xs = x_trace(&mut sim, 5, |_| vec![]); // ticks 6..=10 (spawn at the end of tick 6)
    assert_eq!(xs, [3, 3, 3, 3, 4]);

    let mut sim = Sim::new(rules.clone(), tap_mode);
    sim.tick(&[down(Key::HardDrop, 0.0)]);
    sim.tick(&[]);
    sim.tick(&[down(Key::RotateCw, 0.0)]);
    sim.idle_until(7);
    let f = sim.ctl.falling().unwrap();
    assert_eq!((f.piece, f.rot), (Piece::L, 1));

    let mut sim = Sim::new(rules.clone(), tap_mode);
    sim.tick(&[down(Key::HardDrop, 0.0)]);
    sim.tick(&[]);
    sim.tick(&[down(Key::Hold, 0.0), up(Key::Hold, 0.5)]);
    sim.idle_until(7);
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::I);
    assert_eq!(sim.game.hold_piece(), Some(Piece::L));

    // irs off: the buffered tap is ignored.
    let mut sim = Sim::new(rules, base_handling());
    sim.tick(&[down(Key::HardDrop, 0.0)]);
    sim.tick(&[down(Key::RotateCw, 0.0)]);
    sim.idle_until(7);
    assert_eq!(sim.ctl.falling().unwrap().rot, 0);
}

// IRS hold mode: client Next reads the held rotation keys (`irs==="hold"`: ccw −1, cw +1, 180 +2). CCW held when
// the L spawns (no ARE) → the L comes out in rot 3.
#[test]
fn irs_hold_mode_reads_held_keys() {
    let h = realtime::Handling {
        irs: InitialMode::Hold,
        ..base_handling()
    };
    let mut sim = Sim::new(rules_g(0.0), h);
    sim.tick(&[down(Key::RotateCcw, 0.0)]);
    assert_eq!(sim.ctl.falling().unwrap().rot, 3);
    sim.tick(&[down(Key::HardDrop, 0.0)]);
    let f = sim.ctl.falling().unwrap();
    assert_eq!((f.piece, f.rot), (Piece::L, 3));
}

// 20G: client Is20G `gravity>=height&&may20G`, Next → SlamToFloor at spawn (triangle initiatePiece 1001-1003 with
// its `>`). g 22: on the floor before tick 0's fall, which then only adds locking 1. g exactly 20: the client's `>=`
// slams too (triangle's `>` would leave the piece at 22.04 − 20 = 2.04 after tick 0).
#[test]
fn twenty_g_spawn() {
    for g in [22.0, 20.0] {
        let mut sim = Sim::new(rules_g(g), base_handling());
        sim.tick(&[]);
        let f = sim.ctl.piece().unwrap();
        assert!(approx(f.y, 1.04), "g {g}: {}", f.y);
        assert_eq!(f.locking, 1.0, "g {g}");
    }
    let rules = RuleConfig {
        gravity_may_20g: false,
        ..rules_g(20.0)
    };
    let mut sim = Sim::new(rules, base_handling());
    sim.tick(&[]);
    assert!(approx(sim.y(), 2.04), "may20G off: plain 20-row fall");
}

// Spins. Board: blocks at (3,1) and (6,1). Tick 0: CW at 0 → T rot 1 (cells (1,0) (1,−1) (2,−1) (1,−2)) in
// place; sdf 41 from 0.5 → floor at y 2 (22.04 → 2.04). Tick 1: CCW → rot 0: in place blocked by (3,1), SRS+ "1→0"
// kick (+1,0) blocked by (6,1), kick (+1,−1) fits: (4,1), y = ceil(2.04) − 0.1 − 1 = 1.9 (triangle
// #__internal_rotate 830-840). #detectSpin (1252, corners 1315): centre (5,0), corners (4,1) free, (6,1) filled,
// (4,−1) (6,−1) out of bounds → 3 corners, 1 front → mini.
fn spin_setup() -> Sim {
    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.game
        .set_board(Board::from_strings(&["...X..X...", ".........."]));
    sim.tick(&[down(Key::RotateCw, 0.0), down(Key::SoftDrop, 0.5)]);
    let f = sim.ctl.piece().unwrap();
    assert_eq!((f.state.rot, f.state.x, f.state.y), (1, 3, 2));
    sim.tick(&[down(Key::RotateCcw, 0.0)]);
    let f = sim.ctl.piece().unwrap();
    assert_eq!((f.state.rot, f.state.x, f.state.y), (0, 4, 1));
    assert!(approx(f.y, 1.9), "{}", f.y);
    assert_eq!(f.spin, Spin::Mini);
    sim
}

// Kept: grounded, no successful fall or shift until the lock-delay lock (locking 1 after tick 1 → lock in tick 31).
#[test]
fn spin_kept_until_lock() {
    let mut sim = spin_setup();
    for t in 2..31 {
        assert!(sim.tick(&[]).is_empty(), "tick {t}");
        assert_eq!(sim.ctl.spin(), Spin::Mini, "tick {t}");
    }
    let locks = sim.tick(&[]);
    assert_eq!(locks.len(), 1);
    assert_eq!(
        (locks[0].spin, locks[0].frame, locks[0].hard),
        (Spin::Mini, 32, false)
    );
}

// Cancelled: client _InternalShift `ClearFlags(ROTATION_ALL|STATE_WALL)` on a successful shift (triangle's realtime
// #__internal_shift 1848-1870 does not reset lastSpin; the client wins). Left → rot 0 at (3,1) fits → no spin.
#[test]
fn spin_cancelled_by_shift() {
    let mut sim = spin_setup();
    sim.tick(&[down(Key::Left, 0.0), up(Key::Left, 0.1)]);
    assert_eq!(sim.x(), 3);
    assert_eq!(sim.ctl.spin(), Spin::None);
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!(locks[0].spin, Spin::None);
}

// A held piece starts with spin None: client Hold → Next, which builds a fresh falling piece (flags cleared). The
// mini T from spin_setup is held, the L comes out without a spin and locks without one.
#[test]
fn held_piece_starts_without_a_spin() {
    let mut sim = spin_setup();
    assert!(sim
        .tick(&[down(Key::Hold, 0.0), up(Key::Hold, 0.1)])
        .is_empty());
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
    assert_eq!(sim.ctl.spin(), Spin::None);
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!(
        (locks[0].state.piece, locks[0].spin),
        (Piece::L, Spin::None)
    );
}

// `stupid` has no reset exception: client _InternalShift `ClearFlags(ROTATION_ALL|STATE_WALL)` under every spin
// rule. spin_setup's board under `stupid`: the CCW rotation ends grounded at (4,1) → full (isStupidSpinPosition);
// Left → (3,1) → no spin.
#[test]
fn stupid_spin_cancelled_by_shift() {
    let rules = RuleConfig {
        spins: tb_engine::SpinRule::Stupid,
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.game
        .set_board(Board::from_strings(&["...X..X...", ".........."]));
    sim.tick(&[down(Key::RotateCw, 0.0), down(Key::SoftDrop, 0.5)]);
    sim.tick(&[down(Key::RotateCcw, 0.0)]);
    let f = sim.ctl.piece().unwrap();
    assert_eq!(
        (f.state.rot, f.state.x, f.state.y, f.spin),
        (0, 4, 1, Spin::Full)
    );
    sim.tick(&[down(Key::Left, 0.0), up(Key::Left, 0.1)]);
    assert_eq!(sim.x(), 3);
    assert_eq!(sim.ctl.spin(), Spin::None);
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!(locks[0].spin, Spin::None);
}

// Score rows (LockRequest.soft_rows / hard_rows), counted where the client adds score:
// - sdf 41, g 0: Fall adds SOFTDROP per row change while soft-dropping: 22.04 → 1.04 = 21 rows in tick 0;
// - hard drop from the spawn: Harddrop adds HARDDROP per successful _InternalFall(1): 22.04 → 1.04 = 21 rows;
// - 20G (g 22): SlamToFloor adds SOFTDROP per row only while soft drop is held, here at the I's spawn (soft drop
//   down since tick 1), so the I's lock carries its spawn slam; the L's slam (soft drop up) counts nothing.
#[test]
fn score_rows_follow_the_client() {
    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!((locks[0].soft_rows, locks[0].hard_rows), (21, 0));

    let mut sim = Sim::new(rules_g(0.0), base_handling());
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!((locks[0].soft_rows, locks[0].hard_rows), (0, 21));

    let mut sim = Sim::new(rules_g(22.0), base_handling());
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!((locks[0].soft_rows, locks[0].hard_rows), (0, 0), "T");
    let locks = sim.tick(&[down(Key::SoftDrop, 0.0), down(Key::HardDrop, 0.5)]);
    assert_eq!((locks[0].soft_rows, locks[0].hard_rows), (0, 0), "L");
    let slam = sim.game.entry().drop as u32;
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::I);
    assert!(slam > 0);
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!((locks[0].soft_rows, locks[0].hard_rows), (slam, 0), "I");
}

// The client scores soft-drop rows as they fall; the engine at the lock. pending_soft_rows is the difference while
// the piece falls (a game that ends before the lock still has the client's points): sdf 41, g 0, soft drop held in
// tick 0 drops the T 21 rows, which the hard drop in tick 1 carries to its lock.
// src: TETR.IO client Fall (`inputSoftdrop && (stats.score += SOFTDROP)` per row change)
#[test]
fn pending_soft_rows_are_the_unscored_rows_of_the_falling_piece() {
    let mut sim = Sim::new(
        rules_g(0.0),
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    assert_eq!(sim.ctl.pending_soft_rows(), 0);
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    assert_eq!(sim.ctl.pending_soft_rows(), 21);
    assert_eq!(sim.game.score(), 0);
    // soft drop released first, so the next piece does not fall in this tick
    let locks = sim.tick(&[up(Key::SoftDrop, 0.0), down(Key::HardDrop, 0.0)]);
    assert_eq!(locks[0].soft_rows, 21);
    assert_eq!(sim.ctl.pending_soft_rows(), 0);
}

// Controller::tick_events: the frame stops once after its key events, before the end-of-frame fall (client frame
// loop: `esm.Pull()` handles every event of the frame, then `ProcessAllShift`, `Fall`, …); resuming runs the rest
// exactly as `tick` does. A lock among the keys comes first.
#[test]
fn tick_events_stops_before_the_end_of_frame_fall() {
    let mut a = Sim::new(rules_g(0.5), base_handling());
    let mut b = Sim::new(rules_g(0.5), base_handling());
    a.idle_until(3);
    b.idle_until(3);
    let y = b.y();
    assert!(b.ctl.tick_events(&mut b.game, &[]).is_none());
    assert_eq!((b.y(), b.ctl.frame()), (y, 3));
    assert!(b.ctl.resume(&mut b.game).is_none());
    a.tick(&[]);
    assert!(b.y() < y);
    assert_eq!((b.y(), b.ctl.frame()), (a.y(), a.ctl.frame()));

    let q = b
        .ctl
        .tick_events(&mut b.game, &[down(Key::HardDrop, 0.0)])
        .expect("the hard drop locks first");
    let res = b.game.lock(q.state, q.spin, q.frame, q.hard);
    b.ctl.after_lock(&b.game, &res);
    let spawned = b.y();
    assert!(b.ctl.resume(&mut b.game).is_none());
    assert_eq!((b.y(), b.ctl.frame()), (spawned, 4));
    assert!(b.ctl.resume(&mut b.game).is_none());
    assert_eq!(a.tick(&[down(Key::HardDrop, 0.0)]), vec![q]);
    assert!(b.y() < spawned);
    assert_eq!((b.y(), b.ctl.frame()), (a.y(), a.ctl.frame()));
}

// Continuous entry: a line entering under a resting piece pushes it up one row (client ProcessGarbageARE →
// PushUpFallingIfNeeded `y += 1`, after the end-of-frame Fall); the controller follows the game's push
// (Entry.pushed). 3 lines received at frame 0, tanked by the T's lock in tick 25, enter at frames 30, 35, 40
// (entry_are 5); the L rests on the T from tick 26 (sdf 41).
#[test]
fn entering_lines_push_the_falling_piece_up() {
    let mut rules = RuleConfig {
        lock_delay: Ramp::constant(100.0),
        ..rules_g(0.0)
    };
    rules.garbage.entry = GarbageEntry::Continuous;
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.game.receive_garbage(3, 1, 0);
    sim.idle_until(25);
    assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
    assert!(sim.tick(&[down(Key::SoftDrop, 0.0)]).is_empty());
    let rest = sim.y();
    for t in 27..42 {
        assert!(sim.tick(&[]).is_empty(), "tick {t}");
        let rows = sim.game.board().garbage_rows();
        assert_eq!(rows, (t as usize).saturating_sub(24) / 5, "tick {t}");
        assert!(approx(sim.y(), rest + rows as f64), "tick {t}: {}", sim.y());
        assert_eq!(sim.ctl.falling(), sim.game.current(), "tick {t}");
        assert_eq!(sim.game.entry().pushed, rows as u32, "tick {t}");
    }
}

/// A board whose only block is a cell of the L's spawn state that neither its in-place CW rotation nor the I's
/// spawn state uses: the L blocks out at rot 0 but fits after IRS, and the I fits.
fn l_spawn_blocker(rules: &RuleConfig) -> Board {
    use tb_engine::piece::{cells, spawn_state};
    let abs = |s: tb_engine::PieceState| -> Vec<(i8, i8)> {
        cells(rules.kickset, s.piece, s.rot)
            .iter()
            .map(|&(dx, dy)| (s.x + dx, s.y + dy))
            .collect()
    };
    let l = spawn_state(rules, Piece::L);
    let cw = abs(tb_engine::PieceState { rot: 1, ..l });
    let i = abs(spawn_state(rules, Piece::I));
    let &(x, y) = abs(l)
        .iter()
        .find(|c| !cw.contains(c) && !i.contains(c))
        .expect("a blocking cell");
    let mut rows = vec![".........."; y as usize + 1];
    let row: String = (0..10).map(|c| if c == x { 'X' } else { '.' }).collect();
    rows[0] = &row;
    Board::from_strings(&rows)
}

// IRS / IHS at the end of ARE decide the block out: client Next(e, t = true from the "are" timer) skips the first
// ConsiderBlockout, applies IHS (Hold → Next) or IRS (Rotate), then `ConsiderBlockout ? lose`. The L's spawn is
// blocked (are 7, T hard-dropped in tick 0, board replaced in tick 1, buffer tapped in tick 2, spawn at the end
// of tick 6): IRS CW → the L in rot 1; IHS → the I; nothing buffered → block out (stock 0: game over).
#[test]
fn irs_and_ihs_at_are_end_avoid_the_block_out() {
    let rules = RuleConfig {
        are: 7,
        ..rules_g(0.0)
    };
    let tap_mode = realtime::Handling {
        irs: InitialMode::Tap,
        ihs: InitialMode::Tap,
        ..base_handling()
    };
    for key in [Some(Key::RotateCw), Some(Key::Hold), None] {
        let mut sim = Sim::new(rules.clone(), tap_mode);
        sim.tick(&[down(Key::HardDrop, 0.0)]);
        sim.game.set_board(l_spawn_blocker(&rules));
        sim.tick(&[]);
        sim.tick(&key.map(|k| vec![down(k, 0.0)]).unwrap_or_default());
        sim.idle_until(7);
        let got = sim.ctl.falling().map(|f| (f.piece, f.rot));
        let want = match key {
            Some(Key::RotateCw) => Some((Piece::L, 1)),
            Some(_) => Some((Piece::I, 0)),
            None => None,
        };
        assert_eq!(got, want, "{key:?}");
        assert_eq!(sim.game.is_dead(), key.is_none(), "{key:?}");
        assert_eq!(sim.ctl.falling(), sim.game.current(), "{key:?}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Handling normalisation and room handling (client game init; audit findings 1-3)
// ---------------------------------------------------------------------------------------------------------------

fn right_at_0(t: u32) -> Vec<KeyEvent> {
    if t == 0 {
        vec![down(Key::Right, 0.0)]
    } else {
        vec![]
    }
}

// Room handling replaces arr / das / sdf only: client init `this.options.room_handling&&(S.handling.arr=…,
// S.handling.das=…,S.handling.sdf=…)`; there is no room_handling_dcd (OptionsList: room_handling_arr/das/sdf).
// Player arr 2 dcd 3, room arr 0 dcd 0: the room's arr 0 applies, the player's dcd 3 stays, so the L after the hard
// drop behaves as in dcd_after_new_piece with dcd 3 (x 3, 3, 7 after ticks 12-14).
#[test]
fn room_handling_keeps_the_player_dcd() {
    let rules = RuleConfig {
        handling: Some(tb_engine::Handling {
            das: 10.0,
            arr: 0.0,
            sdf: 6.0,
        }),
        ..rules_g(0.0)
    };
    let h = realtime::Handling {
        dcd: 3.0,
        ..base_handling()
    };
    let mut sim = Sim::new(rules, h);
    let xs = x_trace(&mut sim, 12, right_at_0);
    assert_eq!(xs[9..], [7, 7, 7], "room arr 0 slides at das");
    assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
    let mut xs = vec![sim.x()];
    xs.extend(x_trace(&mut sim, 2, |_| vec![]));
    assert_eq!(xs, [3, 3, 7], "the player's dcd 3 delays the L");
}

// Room values are clamped and floored: client init `arr=floor(10*max(0,min(room_handling_arr,5)))/10`,
// `das=floor(10*max(1,min(room_handling_das,20)))/10`, `sdf=floor(max(5,min(room_handling_sdf,41)))`.
// (a) room sdf 100 → 41: client Fall soft drop `sdf==41 → 400*subframe`, so the T (22.04) reaches the floor (1.04) in
// the end-of-frame fall of tick 0 (sdf 100 unclamped: max(0.02·100, 0.05·100) = 5 rows → 17.04).
// (b) room das 0 → 1, arr 2 (client _ProcessShift: arrDelta = max(0, d − max(0, das − s.das)), s.das = min(s.das +
// d, das), shifts = floor(s.arr / arr)): tick 0 arrDelta 0, s.das 1, s.arr 2 → x 5 (s.arr 0); then +1 per tick → x 6
// in tick 2, 7 in tick 4. Unclamped das 0 would give arrDelta 1 in tick 0 (s.arr 3 → x 5, s.arr 1) → x 6 in tick 1.
#[test]
fn room_handling_is_clamped_and_floored() {
    let room = |das, arr, sdf| RuleConfig {
        handling: Some(tb_engine::Handling { das, arr, sdf }),
        ..rules_g(0.02)
    };
    let mut sim = Sim::new(room(10.0, 2.0, 100.0), base_handling());
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    assert!(approx(sim.y(), 1.04), "room sdf 100 → 41: {}", sim.y());

    let mut sim = Sim::new(
        RuleConfig {
            gravity: Ramp::constant(0.0),
            ..room(0.0, 2.0, 6.0)
        },
        base_handling(),
    );
    assert_eq!(x_trace(&mut sim, 5, right_at_0), [5, 5, 6, 6, 7]);
}

// The player's handling is normalised the same way: client SetOptions `S.handling={arr:floor(10*max(0,min(t.arr,
// 5)))/10, das:floor(10*max(1,min(t.das,20)))/10, dcd:floor(10*max(0,min(t.dcd||0,20)))/10, sdf:floor(max(5,min(t.sdf,
// 41))), …}`.
// (a) sdf 6.5 → 6: one frame of soft drop at g 0.02 falls max(0.02·6, 0.05·6) = 0.3 → 21.74 (6.5 would give 0.325).
// (b) sdf 50 → 41: floor in tick 0 (1.04).
// (c) das 9.05 → 9.0, arr 0: s.das reaches 9 at the end of tick 8 → slide to x 7 in tick 8 (9.05 → tick 9).
#[test]
fn player_handling_is_clamped_and_floored() {
    for (sdf, y) in [(6.5, 21.74), (50.0, 1.04)] {
        let h = realtime::Handling {
            sdf,
            ..base_handling()
        };
        let mut sim = Sim::new(rules_g(0.02), h);
        sim.tick(&[down(Key::SoftDrop, 0.0)]);
        assert!(approx(sim.y(), y), "sdf {sdf}: {}", sim.y());
    }
    let h = realtime::Handling {
        das: 9.05,
        arr: 0.0,
        ..base_handling()
    };
    let mut sim = Sim::new(rules_g(0.0), h);
    assert_eq!(
        x_trace(&mut sim, 10, right_at_0),
        [4, 4, 4, 4, 4, 4, 4, 4, 7, 7]
    );
}

// ---------------------------------------------------------------------------------------------------------------
// Spawn offsets (NRS / ARS additional_offsets)
// ---------------------------------------------------------------------------------------------------------------

// Client Next: `y = B − 2.04 + r` (r = GetPieceOffset(piece)[spawn rotation][1]) but `hy = B − 2`; _InternalFall
// refunds the reset budget when the new y passes hy (`a > hy` top-down) and sets `hy = ceil(a)`. ComputeKick adds
// the offset difference to y on every rotation, so hy lives in offset-included coordinates. NRS I spawns in rot 0
// with offset (0, 1): its offset-included y starts one row below hy, so the first fall (0.02) refunds the shift made
// at spawn. SRS+ (offset 0): 22.04 → 22.02 stays above hy (22), no refund.
// Tick 0: hard drop T → L; tick 1: hard drop L → I, Right → lock_resets 1; end-of-frame fall 0.02.
#[test]
fn spawn_offset_counts_toward_the_lowest_row() {
    for (kickset, resets) in [
        (tb_engine::KickSet::SrsPlus, 1),
        (tb_engine::KickSet::Nrs, 0),
    ] {
        let rules = RuleConfig {
            kickset,
            ..rules_g(0.02)
        };
        let mut sim = Sim::new(rules, base_handling());
        assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
        let ev = [down(Key::HardDrop, 0.0), down(Key::Right, 0.0)];
        assert_eq!(sim.tick(&ev).len(), 1);
        let f = sim.ctl.piece().unwrap();
        assert_eq!((f.state.piece, f.state.x), (Piece::I, 4), "{kickset:?}");
        assert!(approx(f.y, 22.02), "{kickset:?}: {}", f.y);
        assert_eq!(f.lock_resets, resets, "{kickset:?}");
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn controls_default_validates() {
    assert_eq!(Controls::default().validate(), Ok(()));
}

#[test]
fn controls_json_is_the_default() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../controls.json");
    let c: Controls = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(c, Controls::default());
    assert_eq!(c.validate(), Ok(()));
}

#[test]
fn controls_reject_unknown_fields() {
    assert!(serde_json::from_str::<Controls>(r#"{"keys":{},"handling":{},"extra":1}"#).is_err());
    assert!(serde_json::from_str::<Controls>(r#"{"handling":{"dass":1}}"#).is_err());
    assert!(serde_json::from_str::<Controls>(r#"{"keys":{"jump":["KeyJ"]}}"#).is_err());
}

#[test]
fn controls_validation_errors() {
    let mut c = Controls::default();
    c.keys.remove(&Key::Hold);
    c.keys.insert(Key::Rotate180, vec![]);
    assert_eq!(
        c.validate(),
        Err(vec![
            "keys.rotate180: no key bound (allowed: at least one key code)".to_string(),
            "keys.hold: no key bound (allowed: at least one key code)".to_string(),
        ])
    );

    let mut c = Controls::default();
    c.keys
        .get_mut(&Key::HardDrop)
        .unwrap()
        .push("ArrowLeft".into());
    assert_eq!(
        c.validate(),
        Err(vec![
            "keys.hardDrop: \"ArrowLeft\" is already bound to moveLeft (allowed: each key code once)".to_string()
        ])
    );

    for (field, bad, range) in [
        ("das", 0.5, "1..=20"),
        ("das", 21.0, "1..=20"),
        ("arr", -1.0, "0..=5"),
        ("arr", 6.0, "0..=5"),
        ("sdf", 4.0, "5..=41"),
        ("sdf", 42.0, "5..=41"),
        ("dcd", -1.0, "0..=20"),
        ("dcd", 21.0, "0..=20"),
        ("dcd", f64::NAN, "0..=20"),
    ] {
        let mut c = Controls::default();
        match field {
            "das" => c.handling.das = bad,
            "arr" => c.handling.arr = bad,
            "sdf" => c.handling.sdf = bad,
            _ => c.handling.dcd = bad,
        }
        assert_eq!(
            c.validate(),
            Err(vec![format!(
                "handling.{field}: {bad} is out of range (allowed: {range})"
            )]),
            "{field} = {bad}"
        );
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Lost lives, objectives and Zen movement options through the Controller
// ---------------------------------------------------------------------------------------------------------------

/// A pillar under the spawn area (columns 3..=6, rows 0..=20): the piece lands above the visible field and the next
/// one blocks out at spawn.
fn pillar() -> Board {
    Board::from_strings(&["...####..."; 21])
}

// IHS "hold" with the hold key down when the next spawn blocks out at its first check: Next set the flag, the block out
// toggled it off, the revive's Clean toggles it on, so the revived game starts with an initial hold although the key
// was released during the pause.
// src: TETR.IO client Next (`"hold"===ihs && inputHold && !n && (flags |= ACTION_IHS)`, first-check block out `flags
// ^= ACTION_IHS`), Clean (`flags ^= ACTION_IHS`), ReviveFromStockLoss
#[test]
fn held_ihs_at_a_block_out_holds_after_the_revive() {
    let rules = RuleConfig {
        stock: 1,
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            ihs: InitialMode::Hold,
            ..base_handling()
        },
    );
    // the T goes to hold, the L comes out; the hold key stays down
    sim.tick(&[down(Key::Hold, 0.0)]);
    assert_eq!(sim.ctl.falling().unwrap().piece, Piece::L);
    sim.game.set_board(pillar());
    let q = sim.game.queue()[..3].to_vec();
    assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
    assert!(sim.game.is_paused() && sim.ctl.falling().is_none());
    sim.tick(&[up(Key::Hold, 0.0)]);
    sim.idle_until(92);
    assert_eq!(sim.game.hold_piece(), Some(q[1]));
    assert_eq!(sim.ctl.falling().unwrap().piece, q[2]);
    assert_eq!(sim.ctl.falling(), sim.game.current());
}

// A hold tap during the revive pause is ignored (client InputManager._KeyDown handles rotations, hard drop and hold
// only `if (!t.pause)`), so it neither buffers an initial hold nor cancels the automatic one a lock out leads to
// (flag clear at the lock out, toggled on by the revive's Clean).
#[test]
fn hold_tap_during_the_revive_pause_is_ignored() {
    let rules = RuleConfig {
        stock: 1,
        lockout: true,
        ..rules_g(0.0)
    };
    let tap_mode = realtime::Handling {
        ihs: InitialMode::Tap,
        ..base_handling()
    };
    for tap in [false, true] {
        let mut sim = Sim::new(rules.clone(), tap_mode);
        sim.game.set_board(Board::from_strings(&["...####..."; 20]));
        let q = sim.game.queue()[..2].to_vec();
        assert_eq!(sim.tick(&[down(Key::HardDrop, 0.0)]).len(), 1);
        assert!(sim.game.is_paused());
        if tap {
            sim.tick(&[down(Key::Hold, 0.0), up(Key::Hold, 0.5)]);
        }
        sim.idle_until(92);
        assert_eq!(sim.game.hold_piece(), Some(q[0]), "tap {tap}");
        assert_eq!(sim.ctl.falling().unwrap().piece, q[1], "tap {tap}");
    }
}

/// T hard-dropped at its spawn columns completes the bottom row (columns 3..=5 open).
fn t_single_board() -> Board {
    Board::from_strings(&[".........#", "###...####"])
}

// A Lines objective reached by a hard drop at F: the lock spawns the next piece (no ARE), CheckObjectiveCleared ends
// the run at F + 1 (frame loop `Pull → AdvanceFrame → … → CheckObjectiveCleared`); the controller drops the piece.
#[test]
fn lines_objective_ends_through_the_controller() {
    let rules = RuleConfig {
        objective: tb_engine::Objective::Lines(1),
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(rules, base_handling());
    sim.game.set_board(t_single_board());
    let locks = sim.tick(&[down(Key::HardDrop, 0.0)]);
    assert_eq!((locks.len(), sim.game.lines()), (1, 1));
    assert_eq!(
        sim.game.outcome(),
        Some(tb_engine::game::Outcome::Cleared { frame: 1 })
    );
    assert!(sim.ctl.falling().is_none() && sim.game.current().is_none());
    sim.idle_until(20);
    assert!(sim.ctl.falling().is_none());
}

// A Timed objective ends the run in the middle of a piece (CheckObjectiveCleared at the frame the time is up).
#[test]
fn timed_objective_ends_mid_piece_through_the_controller() {
    let rules = RuleConfig {
        objective: tb_engine::Objective::Timed { frames: 10 },
        ..rules_g(0.02)
    };
    let mut sim = Sim::new(rules, base_handling());
    sim.idle_until(9);
    assert!(sim.ctl.falling().is_some());
    sim.idle_until(10);
    assert_eq!(
        sim.game.outcome(),
        Some(tb_engine::game::Outcome::Cleared { frame: 10 })
    );
    assert!(sim.ctl.falling().is_none());
    sim.idle_until(30);
    assert!(sim.ctl.falling().is_none());
}

// Zen "subzero": no gravity, infinite movement and a 999999999-frame lock delay (client UpdateZenGravity), so a piece
// soft-dropped to the floor never locks on its own.
#[test]
fn zen_subzero_never_auto_locks() {
    let mut rules = tb_engine::presets::preset("zen").unwrap();
    rules.zen = Some(tb_engine::Zen {
        gravity: tb_engine::ZenGravity::Subzero,
        leveling: true,
    });
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.tick(&[down(Key::SoftDrop, 0.0)]);
    sim.idle_until(400);
    assert_eq!(sim.ctl.falling().unwrap().y, 1);
    // shifts on the ground never force a lock either
    for t in 0..40u32 {
        let key = if t % 2 == 0 { Key::Left } else { Key::Right };
        assert!(sim.tick(&[down(key, 0.0), up(key, 0.5)]).is_empty());
    }
}

// A mode's frame hook can push the falling piece up between two ticks (Quick Play fatigue: client ZenithManager.Update
// `PushLine({column: [], pos: "gbd", position: "bottom"}), PushUpFallingIfNeeded()`, run after the frame's Fall). The
// next tick follows the game's push instead of writing the old position back. The T rests on the floor (sdf 41) when
// an unclearable row is pushed in under it.
#[test]
fn a_push_between_ticks_is_followed() {
    let rules = RuleConfig {
        lock_delay: Ramp::constant(100.0),
        ..rules_g(0.0)
    };
    let mut sim = Sim::new(
        rules,
        realtime::Handling {
            sdf: 41.0,
            ..base_handling()
        },
    );
    sim.idle_until(2);
    assert!(sim.tick(&[down(Key::SoftDrop, 0.0)]).is_empty());
    let rest = sim.y();
    assert_eq!(sim.ctl.falling().map(|f| f.y), Some(1));
    sim.game.push_unclearable_line(sim.ctl.frame());
    assert_eq!(sim.game.entry().pushed, 1);
    assert!(sim.tick(&[]).is_empty());
    assert!(approx(sim.y(), rest + 1.0), "{}", sim.y());
    assert_eq!(sim.ctl.falling(), sim.game.current());
    assert_eq!(sim.ctl.falling().map(|f| f.y), Some(2));
}

// The 20G checks read the effective gravity, which the gravity grace (`glock`) keeps at 0 while more than 180 frames
// of it are left (Quick Play Gravity reversed: gravity 20 and glock 240 from the first frame): a piece spawned then
// stays at the top, with or without soft drop held (sdf 6).
// src: TETR.IO client Is20G (`n = GetEffectiveGravity() >= boardheight`; soft drop: `(41 === sdf ||
// GetEffectiveGravity() * sdf >= boardheight) && (may20g || n && gravitymay20g)`), GetEffectiveGravity (`glock <= 0 ?
// g : glock <= 180 ? (1 − glock / 180) ** 2 * g : 0`)
#[test]
fn the_gravity_grace_holds_off_20g_at_spawn() {
    for soft in [false, true] {
        let mut sim = Sim::new(rules_g(20.0), base_handling());
        sim.game.set_glock(240.0);
        let mut keys = vec![down(Key::HardDrop, 0.0)];
        if soft {
            keys.insert(0, down(Key::SoftDrop, 0.0));
        }
        assert_eq!(sim.tick(&keys).len(), 1);
        let y = sim.ctl.falling().map(|f| f.y);
        assert!(y.is_some_and(|y| y >= 21), "soft drop {soft}: {y:?}");
        assert_eq!(sim.ctl.falling(), sim.game.current());
    }
}
