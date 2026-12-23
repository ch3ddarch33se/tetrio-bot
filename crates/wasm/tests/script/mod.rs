//! Scripted human play for the tests and the `api_script` example.
//! - `Planner`: picks a placement per piece with a greedy heuristic and turns it into key taps, one per frame
//!   (rotate clockwise, shift, then hard drop; a held soft drop where hard drop is not allowed). With
//!   `Style::hold_i5` it holds a five-cell I5 when one comes and takes it back out after the next piece.
//! - `Reference`: plays a match with a bare `Controller` + `Match` in the frame order `tb_wasm::world` documents,
//!   recording every frame's keys and events, so the same key trace can be replayed through the JSON API.
#![allow(dead_code)]

use std::sync::Arc;

use tb_engine::game::Game;
use tb_engine::movement::{collides, drop_to_floor};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::realtime::{Controller, Handling, Key, KeyEvent};
use tb_engine::versus::{Match, MatchEvent};
use tb_engine::{Board, Piece, PieceState, RuleConfig};

#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// Frames to wait after a piece appears before the first key.
    pub delay: u32,
    /// Keep the rightmost column open for multi-line clears.
    pub well: bool,
    /// Hold an I5 when it comes (hold empty), and take it out again once one more piece is placed.
    pub hold_i5: bool,
}

pub const STACKER: Style = Style {
    delay: 8,
    well: true,
    hold_i5: false,
};
pub const CLEARER: Style = Style {
    delay: 14,
    well: false,
    hold_i5: false,
};

pub struct Planner {
    style: Style,
    /// The entry serial and the piece the target was planned for (a hold changes the piece, not the serial).
    serial: (u32, Option<Piece>),
    target: (u8, i8),
    age: u32,
    soft: bool,
    /// Tap hold instead of placing this piece.
    hold: bool,
    /// `Game::pieces()` when the I5 was put in hold.
    held_at: Option<u32>,
}

fn key(key: Key, down: bool, subframe: f64) -> KeyEvent {
    KeyEvent {
        key,
        down,
        subframe,
        hoisted: false,
    }
}

fn tap(k: Key) -> [KeyEvent; 2] {
    [key(k, true, 0.0), key(k, false, 0.5)]
}

impl Planner {
    pub fn new(style: Style) -> Self {
        Planner {
            style,
            serial: (0, None),
            target: (0, 0),
            age: 0,
            soft: false,
            hold: false,
            held_at: None,
        }
    }

    /// This frame's keys for the seat (decided from the state after the previous frame).
    pub fn keys(&mut self, game: &Game, ctl: &Controller) -> Vec<KeyEvent> {
        let mut out = Vec::new();
        let Some(f) = ctl.piece() else {
            return out;
        };
        let serial = (game.entry().serial, Some(f.state.piece));
        if serial != self.serial {
            self.serial = serial;
            self.age = 0;
            self.target = plan(game, f.state.piece, self.style.well);
            if std::mem::take(&mut self.soft) {
                out.push(key(Key::SoftDrop, false, 0.0));
            }
            self.hold = self.style.hold_i5
                && game.can_hold()
                && match game.hold_piece() {
                    None => f.state.piece == Piece::I5,
                    Some(Piece::I5) => self.held_at.is_some_and(|n| game.pieces() > n),
                    Some(_) => false,
                };
        }
        self.age += 1;
        if self.age <= self.style.delay {
            return out;
        }
        if std::mem::take(&mut self.hold) {
            self.held_at = (f.state.piece == Piece::I5).then(|| game.pieces());
            out.extend(tap(Key::Hold));
            return out;
        }
        let (rot, x) = self.target;
        let s = f.state;
        let give_up = self.age > self.style.delay + 30;
        if give_up || (s.rot == rot && s.x == x) {
            if game.rules().allow_hard_drop {
                out.extend(tap(Key::HardDrop));
            } else if !self.soft {
                self.soft = true;
                out.push(key(Key::SoftDrop, true, 0.0));
            }
        } else if s.rot != rot {
            out.extend(tap(Key::RotateCw));
        } else if s.x < x {
            out.extend(tap(Key::Right));
        } else {
            out.extend(tap(Key::Left));
        }
        out
    }
}

/// Best `(rot, x)` for `piece` dropped straight down from the spawn row.
fn plan(game: &Game, piece: Piece, well: bool) -> (u8, i8) {
    let (rules, board) = (game.rules(), game.board());
    let spawn = spawn_state(rules, piece);
    let mut best = ((spawn.rot, spawn.x), f64::NEG_INFINITY);
    for rot in 0..4u8 {
        let cs = cells(rules.kickset, piece, rot);
        let lo = -cs.iter().map(|c| c.0).min().unwrap();
        let hi = board.width() as i8 - 1 - cs.iter().map(|c| c.0).max().unwrap();
        for x in lo..=hi {
            let s = PieceState {
                piece,
                rot,
                x,
                y: spawn.y,
            };
            if collides(board, rules, s) {
                continue;
            }
            let d = drop_to_floor(board, rules, s);
            let mut b = board.clone();
            b.place(cs, d.x, d.y);
            let (lines, _) = b.clear_lines();
            let score = eval(&b, lines, well);
            if score > best.1 {
                best = ((rot, x), score);
            }
        }
    }
    best.0
}

fn eval(b: &Board, lines: u8, well: bool) -> f64 {
    let w = b.width();
    let heights: Vec<usize> = (0..w)
        .map(|x| {
            (0..b.total_rows())
                .rev()
                .find(|&y| b.occupied(x as i32, y as i32))
                .map_or(0, |y| y + 1)
        })
        .collect();
    let holes: usize = (0..w)
        .map(|x| {
            (0..heights[x])
                .filter(|&y| !b.occupied(x as i32, y as i32))
                .count()
        })
        .sum();
    let agg: usize = heights.iter().sum();
    let bump: usize = heights.windows(2).map(|p| p[0].abs_diff(p[1])).sum();
    let max = *heights.iter().max().unwrap() as f64;
    let mut score = -0.5 * agg as f64 - 4.0 * holes as f64 - 0.3 * bump as f64 - 0.5 * max;
    if well {
        score += [0.0, -3.0, 2.0, 6.0, 20.0][lines.min(4) as usize];
        score -= 3.0 * heights[w - 1] as f64;
    } else {
        score += 4.0 * lines as f64;
    }
    score
}

/// A match driven directly through `Controller` + `Match`, keys from one `Planner` per seat.
pub struct Reference {
    pub m: Match,
    pub ctls: Vec<Controller>,
    planners: Vec<Planner>,
    /// Per frame: the keys of every seat.
    pub keys: Vec<Vec<Vec<KeyEvent>>>,
    /// Per frame: the match events.
    pub events: Vec<Vec<MatchEvent>>,
}

impl Reference {
    pub fn new(rules: &RuleConfig, seed: u32, styles: &[Style]) -> Self {
        let mut m = Match::new(Arc::new(rules.clone()), styles.len(), seed);
        m.record_events(true);
        Reference {
            m,
            ctls: styles
                .iter()
                .map(|_| Controller::new(rules, Handling::default()))
                .collect(),
            planners: styles.iter().map(|&s| Planner::new(s)).collect(),
            keys: Vec::new(),
            events: Vec::new(),
        }
    }

    /// One frame: keys from the state after the previous frame, then `deliver_next_frame`, every seat in play in
    /// seat order (`tick`; per lock `lock_unchecked`, `after_lock`, `resume` until the seat's game ends), then
    /// `advance_to(frame + 1)`. False (and nothing done) once the match is finished.
    pub fn step(&mut self) -> bool {
        if self.m.finished() {
            return false;
        }
        let n = self.m.players();
        let keys: Vec<Vec<KeyEvent>> = (0..n)
            .map(|p| {
                if self.m.alive(p) {
                    self.planners[p].keys(self.m.game(p), &self.ctls[p])
                } else {
                    Vec::new()
                }
            })
            .collect();
        let f = self.m.frame();
        self.m.deliver_next_frame();
        for (p, ctl) in self.ctls.iter_mut().enumerate() {
            if !self.m.alive(p) {
                continue;
            }
            let mut req = ctl.tick(self.m.game_mut(p), &keys[p]);
            while let Some(q) = req {
                let res = self.m.lock_unchecked(p, q);
                ctl.after_lock(self.m.game(p), &res);
                if !self.m.alive(p) {
                    break;
                }
                req = ctl.resume(self.m.game_mut(p));
            }
        }
        self.m.advance_to(f + 1);
        self.keys.push(keys);
        self.events.push(self.m.events());
        true
    }
}

/// The `match_tick` request for one frame's keys (seats without keys are left out).
pub fn tick_request(keys: &[Vec<KeyEvent>]) -> String {
    let inputs: Vec<serde_json::Value> = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| !k.is_empty())
        .map(|(seat, k)| serde_json::json!({"seat": seat, "events": k}))
        .collect();
    serde_json::json!({"op": "match_tick", "inputs": inputs}).to_string()
}

/// The `match_new` request for human seats with default handling.
pub fn match_new_request(rules: &RuleConfig, seed: u32, seats: usize) -> String {
    let seats: Vec<serde_json::Value> = (0..seats)
        .map(|i| serde_json::json!({"kind": "human", "name": format!("P{}", i + 1)}))
        .collect();
    serde_json::json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats, "events": true})
        .to_string()
}

/// Rules of the scripted versus game: Tetra League S2 with the opener phase off (attacks are not swallowed by its
/// cancel budget early on).
pub fn versus_rules() -> RuleConfig {
    let mut r = tb_engine::presets::preset("tetra-league-s2").unwrap();
    r.garbage.opener_phase = 0;
    r
}

pub const VERSUS_SEED: u32 = 4242;
pub const VERSUS_FRAMES: usize = 3000;

/// A starting map (TETR.IO's `map`: rows top to bottom, `_` empty, `#` garbage, a letter a coloured cell).
pub const MAP: &str = "I_____OO__ I____#OO## I#####_### I####_####";

/// The scripted 2-seat Quick Play games: (rules, seed, styles), each played to its KO (`Reference`): no mods, seven
/// mods, a reversed mod (Volatile reversed: a 14-row board) and a reversed mod from a starting map (Double Hole
/// reversed, as the server starts it: Damnation's refill, holes and blight).
pub fn quick_play_games() -> Vec<(RuleConfig, u32, [Style; 2])> {
    use tb_engine::ZenithMod::*;
    let qp = tb_engine::presets::preset("quick-play").unwrap();
    // every implemented non-reversed mod but Gravity (its gravity bumps are too fast for the scripted players)
    let mods = [
        Messy, AllSpin, Invisible, NoHold, DoubleHole, Volatile, Expert,
    ];
    let damnation = RuleConfig {
        map: MAP.to_string(),
        ..tb_engine::zenith::with_mods(qp.clone(), &[DoubleHoleReversed])
    };
    vec![
        (qp.clone(), 1, [STACKER, CLEARER]),
        (
            tb_engine::zenith::with_mods(qp.clone(), &mods),
            18,
            [STACKER, CLEARER],
        ),
        (
            tb_engine::zenith::with_mods(qp, &[VolatileReversed]),
            1,
            [STACKER, CLEARER],
        ),
        (damnation, 7, [STACKER, CLEARER]),
    ]
}

/// The scripted Quick Play game in which the zenith bag deals the I5 (cancelling sickness 40, reached by seat 1
/// cancelling seat 0's attacks): (rules, seed, styles). Both seats hold an I5 and take it out one piece later.
pub fn i5_game() -> (RuleConfig, u32, [Style; 2]) {
    let qp = tb_engine::presets::preset("quick-play").unwrap();
    let hold = |s: Style| Style { hold_i5: true, ..s };
    (qp, 31, [hold(STACKER), hold(CLEARER)])
}

/// Frames (after `match_tick` number `frame + 1`, i.e. `keys[..=frame]` played) at which a seat of the I5 game
/// first shows the I5 in its queue, in hold, falling after it left hold, and locked on the board.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct I5Marks {
    pub seat: usize,
    pub queue: usize,
    pub hold: usize,
    pub falling: usize,
    pub locked: usize,
}

/// Plays the I5 game until the I5 has been queued, held, taken out and locked. Returns the reference (its `keys`
/// end with the lock) and the marks.
pub fn play_i5_game() -> (Reference, I5Marks) {
    let (rules, seed, styles) = i5_game();
    let mut r = Reference::new(&rules, seed, &styles);
    let mut m = I5Marks::default();
    let mut pieces = 0;
    while r.step() {
        let f = r.keys.len() - 1;
        for p in 0..2 {
            let g = r.m.game(p);
            if m.queue == 0 && g.queue()[..rules.next_count as usize].contains(&Piece::I5) {
                (m.seat, m.queue) = (p, f);
            }
        }
        if m.queue == 0 {
            continue;
        }
        let g = r.m.game(m.seat);
        let falling = r.ctls[m.seat].piece().map(|f| f.state.piece);
        if m.hold == 0 && g.hold_piece() == Some(Piece::I5) {
            m.hold = f;
        } else if m.hold > 0 && m.falling == 0 && falling == Some(Piece::I5) {
            m.falling = f;
            pieces = g.pieces();
        } else if m.falling > 0 && g.pieces() > pieces {
            m.locked = f;
            return (r, m);
        }
    }
    panic!("the I5 game ended before its I5 was played: {m:?}");
}

/// The full request list of the example (and of the node test): every op, hostile requests, the scripted Quick Play
/// games (with and without mods), the bot requests (`bot_requests`), a scripted 2-seat versus game of
/// `VERSUS_FRAMES` frames (keys recorded by `Reference`), and the panic path last.
pub fn requests() -> Vec<String> {
    let rules = versus_rules();
    let mut out: Vec<String> = [
        r#"{"op":"info"}"#,
        r#"{"op":"preset","name":"40l"}"#,
        r#"{"op":"preset","name":"nope"}"#,
        r#"{"op":"validate_rules","rules":{"board_width":30,"garbage":{"speed":0}}}"#,
        r#"{"op":"validate_rules","rules":{"garbage":{"speed":"fast"}}}"#,
        r#"{"op":"import_tetrio","options":{"boardwidth":8,"garbagespeed":30}}"#,
        r#"{"op":"import_tetrio","options":{"nonsense":1}}"#,
        r#"{"op":"default_controls"}"#,
        r#"{"op":"validate_controls","controls":{"handling":{"das":25}}}"#,
        r#"{"op":"snapshot"}"#,
        r#"{"op":"match_tick"}"#,
        r#"{"op":"nope"}"#,
        r#"{"op":"#,
        r#"{"op":"match_new","rules":{},"seed":1,"seats":[]}"#,
        r#"{"op":"match_new","rules":{},"seed":1,"seats":[{"kind":"bot"}]}"#,
        r#"{"op":"match_new","rules":{"board_height":"tall"},"seed":1,"seats":[{"kind":"human"}]}"#,
        r#"{"op":"validate_rules","rules":{"mode":"quickplay","mods":["expert","duo","expert"]}}"#,
        r#"{"op":"with_mods","rules":{"mode":"quickplay"},"mods":["nohold","volatile"]}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for (rules, seed, styles) in quick_play_games() {
        out.push(match_new_request(&rules, seed, 2));
        let mut r = Reference::new(&rules, seed, &styles);
        while r.step() {
            out.push(tick_request(r.keys.last().unwrap()));
        }
    }
    out.extend(bot_requests());
    out.push(match_new_request(&rules, VERSUS_SEED, 2));
    out.push(r#"{"op":"match_tick","inputs":[{"seat":2,"events":[]}]}"#.to_string());
    out.push(
        r#"{"op":"match_tick","inputs":[{"seat":0,"events":[{"key":"jump","down":true,"subframe":0}]}]}"#
            .to_string(),
    );
    let mut r = Reference::new(&rules, VERSUS_SEED, &[STACKER, CLEARER]);
    while r.keys.len() < VERSUS_FRAMES && r.step() {
        out.push(tick_request(r.keys.last().unwrap()));
    }
    out.push(r#"{"op":"snapshot"}"#.to_string());
    out.push(r#"{"op":"debug_panic"}"#.to_string());
    out.push(r#"{"op":"snapshot"}"#.to_string());
    out.push(r#"{"op":"preset","name":"zen"}"#.to_string());
    out
}

/// A bot duel played the way the page's bot workers play it: `observe` → a `tbp` session per seat (its `rules`
/// message from `tbp_rules`, which carries the seat's bot seed, as the page's sessions get it) → `match_tick.moves`,
/// every move observed at the frame it is played. At a frame, every seat that has a piece in play and whose pace
/// allows a move (`tb_bot::frames_after_lock` frames after its last one, from the suggestion's keys and `wasted`, as
/// `tb_bot::Driver` paces it) is observed, then all of them move in seat order in one `match_tick`.
pub struct WorkerDuel {
    /// The exact requests, in order.
    pub requests: Vec<String>,
    /// Every move: (frame, seat, `{"hold", "location", "spin"}` of the suggestion).
    pub moves: Vec<(u32, usize, serde_json::Value)>,
    /// The TBP `rules` message of each seat's session (its ruleset, profile, weights and bot seed).
    pub rules_msgs: Vec<serde_json::Value>,
    /// The last `match_tick` response.
    pub last: serde_json::Value,
    /// Moves the match refused.
    pub rejected: usize,
    /// Observations under 20G, with a piece above its spawn (`current`), with lines on the meter.
    pub twenty_g: usize,
    pub raised: usize,
    pub meter: usize,
    /// Suggestions whose keys go on after a rotation without a hard drop (under 20G: the same-subframe placements).
    pub chords: usize,
    /// Keys the finesse errors of all suggestions wasted (`wasted` of the TBP suggestions).
    pub wasted: usize,
    /// The native instance, at the end of the duel.
    pub api: tb_wasm::Api,
}

/// `WorkerDuel` on `rules` with `seed`, both seats at `profile` (a TBP profile object with a node budget), until the
/// match ends or reaches `max_frames`.
pub fn worker_duel(
    rules: &RuleConfig,
    seed: u32,
    profile: &serde_json::Value,
    max_frames: u32,
) -> WorkerDuel {
    use serde_json::{json, Value};
    let mut d = WorkerDuel {
        requests: Vec::new(),
        moves: Vec::new(),
        rules_msgs: Vec::new(),
        last: Value::Null,
        rejected: 0,
        twenty_g: 0,
        raised: 0,
        meter: 0,
        chords: 0,
        wasted: 0,
        api: tb_wasm::Api::new(),
    };
    fn call(d: &mut WorkerDuel, req: Value) -> Value {
        d.requests.push(req.to_string());
        let r: Value = serde_json::from_str(&d.api.call(req.to_string().as_bytes())).unwrap();
        assert_eq!(r["ok"], true, "{req}: {r}");
        r
    }
    let seats = json!([{"kind": "bot", "profile": profile}, {"kind": "bot", "profile": profile}]);
    d.last = call(
        &mut d,
        json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats}),
    );
    let mut pace = [0u32; 2];
    for (seat, pace) in pace.iter_mut().enumerate() {
        let msg = call(&mut d, json!({"op": "tbp_rules", "seat": seat}))["msg"].clone();
        *pace = tb_bot::frames_per_piece(msg["profile"]["pps"].as_f64().unwrap() as f32);
        let r = call(&mut d, json!({"op": "tbp", "id": seat, "msg": msg}));
        assert_eq!(r["out"], json!([{"type": "ready"}]));
        d.rules_msgs.push(msg);
    }
    let mut last: [Option<u32>; 2] = [None; 2];
    let mut wait = [0u32; 2];
    while d.last["snapshot"]["finished"] != true {
        let m = d.api.world().unwrap().game_match();
        let f = m.frame();
        if f >= max_frames {
            break;
        }
        let due: Vec<usize> = (0..2)
            .filter(|&p| {
                let g = m.game(p);
                g.outcome().is_none()
                    && g.current().is_some()
                    && last[p].is_none_or(|l| f >= l + wait[p])
            })
            .collect();
        let mut moves = Vec::new();
        for &p in &due {
            let start =
                call(&mut d, json!({"op": "observe", "seat": p, "frame": f}))["start"].clone();
            d.twenty_g += (start["twenty_g"] == true) as usize;
            d.meter += (start["incoming"] != json!([])) as usize;
            let cur: tb_bot::tbp::Location =
                serde_json::from_value(start["current"].clone()).unwrap();
            let spawn = tb_engine::piece::spawn_state(rules, cur.piece);
            d.raised += (cur.y > tb_bot::tbp::to_location(rules.kickset, spawn).y) as usize;
            let r = call(&mut d, json!({"op": "tbp", "id": p, "msg": start}));
            assert_eq!(r["out"], json!([]), "frame {f} seat {p}");
            let r = call(
                &mut d,
                json!({"op": "tbp", "id": p, "msg": {"type": "suggest"}}),
            );
            let s = &r["out"][0];
            let keys: Vec<&str> = s["move_info"]["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            d.chords += keys
                .windows(2)
                .any(|w| ["cw", "ccw", "flip"].contains(&w[0]) && w[1] != "hard_drop")
                as usize;
            let wasted = s["wasted"].as_u64().unwrap() as u8;
            d.wasted += wasted as usize;
            wait[p] = tb_bot::frames_after_lock(pace[p], keys.len(), wasted);
            let mv = s["moves"]
                .get(0)
                .unwrap_or_else(|| panic!("frame {f} seat {p}: no move: {s}"))
                .clone();
            d.moves.push((
                f,
                p,
                json!({"hold": mv["hold"], "location": mv["location"], "spin": mv["spin"]}),
            ));
            moves.push(
                json!({"seat": p, "hold": mv["hold"], "info": s["move_info"],
                              "placement": {"location": mv["location"], "spin": mv["spin"]}}),
            );
        }
        d.last = call(&mut d, json!({"op": "match_tick", "moves": moves}));
        d.rejected += d.last["rejected"].as_array().unwrap().len();
        for p in due {
            last[p] = Some(f);
        }
    }
    d
}

/// The duels `worker_duel` plays in the tests and in the scripted request list: Tetra League, Quick Play with
/// Gravity reversed, Quick Play with Messy (a reversed mod is played alone, so the two cannot share a run), and a
/// custom ruleset at constant 20G; both seats at the `hard` level (kill logic on)
/// with `nodes` child evaluations per search.
pub fn worker_duel_rulesets() -> Vec<(RuleConfig, u32)> {
    let tl = tb_engine::presets::preset("tetra-league-s2").unwrap();
    let qp =
        |m| tb_engine::zenith::with_mods(tb_engine::presets::preset("quick-play").unwrap(), &[m]);
    let custom = RuleConfig {
        gravity: tb_engine::config::Ramp::constant(20.0),
        name: "custom 20G".to_string(),
        ..RuleConfig::default()
    };
    vec![
        (tl, 31),
        (qp(tb_engine::config::ZenithMod::GravityReversed), 32),
        (qp(tb_engine::config::ZenithMod::Messy), 34),
        (custom, 33),
    ]
}

/// A built-in level with a node budget (deterministic searches) and optionally another PPS, as a TBP profile object.
pub fn worker_duel_profile(level: &str, nodes: u32, pps: Option<f32>) -> serde_json::Value {
    let mut p = *tb_bot::Profiles::builtin().get(level).unwrap();
    p.nodes = nodes;
    p.pps = pps.unwrap_or(p.pps);
    serde_json::to_value(p).unwrap()
}

/// Bot requests: the workspace's weights.json and profile.json through `bot_config`, a duel and a 6-seat FFA run to
/// their ends through `match_run` slices, a 2-seat Quick Play match whose bots are played through `observe`,
/// `tbp_rules` and `tbp` sessions (as the page's workers do, but each move at once) for up to 400 frames, then two
/// `worker_duel`s to their ends (Tetra League, custom 20G) and one of the easy level (misdrops and finesse errors)
/// on Tetra League for 7 200 frames. The conversations are computed here with a native `Api`,
/// so the list holds the exact requests the page would send.
pub fn bot_requests() -> Vec<String> {
    use serde_json::{json, Value};
    let weights: Value = serde_json::from_str(include_str!("../../../../weights.json")).unwrap();
    let profiles: Value = serde_json::from_str(include_str!("../../../../profile.json")).unwrap();
    let mut out = vec![
        json!({"op": "bot_config", "weights": weights, "profiles": profiles}),
        json!({"op": "bot_config", "weights": {"default": {"holes": "many"}}}),
    ];
    let seats = |n: usize| -> Vec<Value> {
        (0..n)
            .map(|i| json!({"kind": "bot", "name": format!("B{}", i + 1)}))
            .collect()
    };
    // slices of 600 frames: the duel ends at frame 4718, the FFA at frame 8744 (seats observe each frame before
    // any of them moves, `tb_bot::act_due`; the default level's finesse errors cost time,
    // `tb_bot::frames_after_lock`); a finished match answers further slices at once
    for (name, n, seed, nodes, slices) in [
        ("tetra-league-s2", 2, 11, 1500, 20),
        ("royale", 6, 12, 800, 40),
    ] {
        let rules = tb_engine::presets::preset(name).unwrap();
        out.push(json!({"op": "match_new", "rules": rules, "seed": seed, "seats": seats(n)}));
        for _ in 0..slices {
            out.push(json!({"op": "match_run", "max_frames": 600, "nodes": nodes}));
        }
    }
    // the worker path: the requests and their answers from a native instance
    let mut api = tb_wasm::Api::new();
    let mut call = |out: &mut Vec<Value>, req: Value| -> Value {
        out.push(req.clone());
        serde_json::from_str(&api.call(req.to_string().as_bytes())).unwrap()
    };
    let rules = tb_engine::presets::preset("quick-play").unwrap();
    let qp_seats = json!([{"kind": "bot", "profile": "easy"}, {"kind": "bot", "profile": "medium", "pps": 3.0}]);
    call(
        &mut out,
        json!({"op": "match_new", "rules": rules, "seed": 5, "seats": qp_seats}),
    );
    for seat in 0..2 {
        let msg = call(&mut out, json!({"op": "tbp_rules", "seat": seat}))["msg"].clone();
        call(&mut out, json!({"op": "tbp", "id": seat, "msg": msg}));
    }
    let mut moves = Vec::new();
    for _ in 0..400 {
        let t = call(&mut out, json!({"op": "match_tick", "moves": moves}));
        if t["snapshot"]["finished"] == true {
            break;
        }
        moves = Vec::new();
        for seat in t["needs_move"].as_array().unwrap() {
            let start = call(&mut out, json!({"op": "observe", "seat": seat}))["start"].clone();
            call(&mut out, json!({"op": "tbp", "id": seat, "msg": start}));
            let s = call(
                &mut out,
                json!({"op": "tbp", "id": seat, "msg": {"type": "suggest"}}),
            );
            if let Some(m) = s["out"][0]["moves"].get(0) {
                moves.push(
                    json!({"seat": seat, "hold": m["hold"], "info": s["out"][0]["move_info"],
                                  "placement": {"location": m["location"], "spin": m["spin"]}}),
                );
            }
        }
    }
    call(
        &mut out,
        json!({"op": "tbp", "id": 0, "msg": {"type": "quit"}}),
    );
    let mut out: Vec<String> = out.iter().map(Value::to_string).collect();
    // two worker duels to their end (tests/bots.rs: each is the native bots' duel, move for move): Tetra League, and
    // the custom 20G ruleset
    let mut duels = worker_duel_rulesets();
    let (twenty_g, tl) = (duels.pop().unwrap(), duels.swap_remove(0));
    out.extend(
        worker_duel(
            &tl.0,
            tl.1,
            &worker_duel_profile("hard", 1_500, None),
            60_000,
        )
        .requests,
    );
    let fast = worker_duel_profile("easy", 400, Some(30.0));
    out.extend(worker_duel(&twenty_g.0, twenty_g.1, &fast, 60_000).requests);
    // the easy level as shipped (misdrops and finesse errors at its own budget and pace) for 7 200 frames
    let easy = serde_json::to_value(tb_bot::Profiles::builtin().get("easy").unwrap()).unwrap();
    out.extend(worker_duel(&tl.0, tl.1, &easy, 7_200).requests);
    out
}
