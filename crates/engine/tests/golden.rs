//! Golden differential tests: every fixture in tests/golden/ (generated from triangle.js v4.2.8, see
//! tools/refgen/src/main.ts) is replayed through the engine and every recorded value is compared.
//! realtime_*.json belongs to the realtime stepper's own tests.
//!
//! The engine follows the official TETR.IO client where triangle.js differs (NOTES.md §1). Golden exceptions
//! (named predicates below, never silent filtering; where practical the client value is asserted instead):
//! (a) `timeout_reroll_differs`: the messiness-timeout reroll (triangle never updates `lastTankTime`, skips empty
//!     queues and ignores `has_changed_column`); a replay may stop matching only at a tank it predicts.
//! (b) `within_one_ulp`: raw f64 attack values may differ by one ulp (bun's libm log1p vs the engine's fdlibm port).
//! (c) `offensive_adds_to_attack`: TargetBonus::Offensive is compared with triangle's "normal" target bonus.
//! (d) `absolute_cap_shields`: an attack received at the absolute cap is a shielded segment (client), not dropped;
//!     the shielded segment is asserted and the queue sequence ends there.
//! (e) `tank_order_differs`: the client tanks ready segments in queue order instead of sorting by frame; the
//!     client order is asserted and the sequence ends at the first mismatch.
//! (f) `reconfirms_arrived`: re-confirming an arrived segment does not delay it in the client; the sequence may
//!     end at the next mismatching tank.
//! (g) `mini_quad_is_four`: a mini spin quad has base 4; asserted against triangle's plain clear of equal base.
//! (h), (i) `triangle_spin` / `client_spin_differs`: the mini→full upgrade (4th kick entry) and mini-only T rules;
//!     the client's spin is checked at every rotation, fixtures are compared and locked with triangle's spin.
//! (j) `triangle_sent`: the client's queue counts every sent chunk; games compare triangle's count and assert the
//!     client's, and may stop matching only at a lock in the opener phase where the two counts differ.
//! (k) `client_kicks` / `client_offsets`: kick data where the client differs from triangle's data.ts (ARS: the I piece has empty
//!     `i_kicks`; ASC: `additional_offsets.i`); the client value is asserted, and triangle's must differ from it.
//! (l) `triangle_keeps_stupid_spin`: under `stupid` triangle keeps `lastSpin` through a successful movement, the
//!     client clears it; fixtures are compared and locked with triangle's spin, and the steps are counted.

use std::collections::BTreeSet;
use std::fmt::Debug;
use std::path::Path;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tb_engine::attack::base_attack;
use tb_engine::bag::PieceQueue;
use tb_engine::game::Game;
use tb_engine::garbage::{GarbageField, GarbageQueue, GarbageSegment, TankedLine};
use tb_engine::kicks::{corner_table, kick_list};
use tb_engine::kicks_data::{ADDITIONAL_OFFSETS, MATRIX, SPAWN_ROTATION};

/// Matrix box width (`matrix.w`) per piece, checked against the fixtures. The engine does not use it: the spawn
/// column follows the client formula in `piece::spawn_state`, which does not depend on it.
const MATRIX_W: [u8; 8] = [3, 3, 2, 3, 4, 3, 3, 5];
use tb_engine::movement::{
    detect_spin, drop_to_floor, is_immobile, try_down, try_rotate, try_shift,
};
use tb_engine::piece::{cells, spawn_state};
use tb_engine::*;

// ---------------------------------------------------------------------------------------------------------------
// Fixture access

fn load(file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{file}: {e}"))
}

fn u(v: &Value) -> u64 {
    v.as_u64()
        .unwrap_or_else(|| panic!("expected an unsigned integer, got {v}"))
}

fn int(v: &Value) -> i64 {
    v.as_i64()
        .unwrap_or_else(|| panic!("expected an integer, got {v}"))
}

fn f(v: &Value) -> f64 {
    v.as_f64()
        .unwrap_or_else(|| panic!("expected a number, got {v}"))
}

fn b(v: &Value) -> bool {
    v.as_bool()
        .unwrap_or_else(|| panic!("expected a bool, got {v}"))
}

fn st(v: &Value) -> &str {
    v.as_str()
        .unwrap_or_else(|| panic!("expected a string, got {v}"))
}

fn arr(v: &Value) -> &[Value] {
    v.as_array()
        .unwrap_or_else(|| panic!("expected an array, got {v}"))
}

fn de<T: DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
}

/// A JS seed as the engine's u32 seed. TETR.IO's RNG only uses `seed % 2147483647` (JS remainder, `<= 0` ⇒
/// `+ 2147483646`), so seeds outside u32 (negative or >= 2^32, present in bags.json) map to that state, on which
/// `TetrioRng::new` is the identity.
// src: triangle.js v4.2.8 engine/utils/rng/index.ts RNG constructor
fn js_seed(v: &Value) -> u32 {
    let seed = int(v);
    u32::try_from(seed).unwrap_or_else(|_| {
        let r = seed % 2147483647;
        (if r <= 0 { r + 2147483646 } else { r }) as u32
    })
}

fn piece(v: &Value) -> Piece {
    let s = st(v);
    Piece::from_char(s.chars().next().unwrap_or(' '))
        .filter(|_| s.len() == 1)
        .unwrap_or_else(|| panic!("not a tetromino: {v}"))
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

/// triangle `lastSpin`: null until a successful rotation, then the detected spin.
fn last_spin_json(s: Option<Spin>) -> Value {
    s.map_or(Value::Null, |s| json!(spin_name(s)))
}

/// `[symbol, x, floor(y), rot]` (README `falling`).
fn state_json(s: PieceState) -> Value {
    json!([sym(s.piece), s.x, s.y, s.rot])
}

/// Golden exception (b): bun (JSC, macOS libm) computed the goldens' `Math.log1p`; the engine ports fdlibm (V8),
/// which differs by one ulp on a few inputs (NOTES.md §1 golden exception (b), §2.3). Only raw f64 attack values use this.
fn within_one_ulp(expected: f64, got: f64) -> bool {
    expected == got
        || (expected.is_sign_positive() == got.is_sign_positive()
            && expected.to_bits().abs_diff(got.to_bits()) <= 1)
}

/// Golden exceptions (h), (i): triangle's spin for a successful rotation `r` from rotation `from`. The engine
/// follows the client, which differs from triangle in two rules; replays compare the fixtures with this value
/// and lock with it, after `client_spin_differs` checked the engine's own value.
/// (h) mini→full upgrade: triangle upgrades on four hard-coded (from, to, kick) cases, the client on the 4th entry
///     of the kick list for any rotation (TETR.IO client IsTSpin `3 === falling.kick`, _InternalRotate; NOTES.md §2.2);
/// (i) mini-only: triangle tests immobility only, the client also makes a T mini when its corner rule passes
///     (TETR.IO client IsTSpin; NOTES.md §2.2).
// src: triangle.js v4.2.8 engine/index.ts #isTSpinKick, #detectSpin
fn triangle_spin(board: &Board, rules: &RuleConfig, from: u8, r: &Rotated) -> Spin {
    if rules.spins == SpinRule::MiniOnly {
        return if is_immobile(board, rules, r.state) {
            Spin::Mini
        } else {
            Spin::None
        };
    }
    let fin = matches!(
        (from, r.state.rot, r.dx, r.dy),
        (0 | 2, 3, 1, 2) | (0 | 2, 1, -1, 2)
    );
    detect_spin(board, rules, r.state, fin)
}

/// Golden exception (l): true under `stupid`, where triangle keeps `lastSpin` through a successful shift, soft drop,
/// hard drop or 20G fall of at least one row. The client clears the spin flags on every shift and on every row
/// change of a fall under every spin rule; the engine follows it (movegen, realtime). Consulted at exactly those
/// trace steps, through `triangle_moved`.
// src: triangle.js v4.2.8 engine/index.ts moveLeft/moveRight/softDrop/hardDrop (`lastSpin` kept under "stupid");
// TETR.IO client (tetrio.js 2026-12) _InternalShift `ClearFlags(N.ROTATION_ALL|N.STATE_WALL)`, Fall
// `Math.ceil(n)!==Math.ceil(this.piece.y)&&(this.piece.flags&=~N.ROTATION_ALL)`
fn triangle_keeps_stupid_spin(rules: &RuleConfig) -> bool {
    rules.spins == SpinRule::Stupid
}

/// triangle's `lastSpin` after a successful movement: cleared, except under exception (l), which `kept` counts.
// src: triangle.js v4.2.8 engine/index.ts moveLeft..hardDrop, #__internal_fall
fn triangle_moved(rules: &RuleConfig, last_spin: &mut Option<Spin>, kept: &mut u32) {
    if triangle_keeps_stupid_spin(rules) {
        *kept += 1;
    } else {
        *last_spin = None;
    }
}

/// Whether the engine's (client) spin differs from triangle's; panics unless the difference is one of the
/// exceptions (h) or (i) in the client's direction.
fn client_spin_differs(at: &str, rules: &RuleConfig, r: &Rotated, tri: Spin, client: Spin) -> bool {
    if tri == client {
        return false;
    }
    let upgrade = rules.spins != SpinRule::MiniOnly
        && ((tri, client) == (Spin::Mini, Spin::Full)) == (r.kick_index == 4)
        && matches!(
            (tri, client),
            (Spin::Mini, Spin::Full) | (Spin::Full, Spin::Mini)
        );
    let mini_only = rules.spins == SpinRule::MiniOnly
        && r.state.piece == Piece::T
        && (tri, client) == (Spin::None, Spin::Mini);
    assert!(
        upgrade || mini_only,
        "{at}: engine spin {client:?} vs triangle {tri:?} is not a client-rule difference"
    );
    true
}

/// Mismatches of one fixture file; the test fails listing the first 40 of them.
struct Diffs {
    fixture: &'static str,
    count: usize,
    shown: Vec<String>,
}

impl Diffs {
    fn new(fixture: &'static str) -> Self {
        Diffs {
            fixture,
            count: 0,
            shown: Vec::new(),
        }
    }

    fn fail(&mut self, msg: String) {
        self.count += 1;
        if self.shown.len() < 40 {
            self.shown.push(format!("{}: {msg}", self.fixture));
        }
    }

    fn eq<T: PartialEq + Debug>(&mut self, at: &str, field: &str, expected: T, got: T) -> bool {
        let same = expected == got;
        if !same {
            self.fail(format!("{at}: {field}: expected {expected:?}, got {got:?}"));
        }
        same
    }

    fn finish(self) {
        assert!(
            self.count == 0,
            "{} mismatches in {} (first {}):\n{}",
            self.count,
            self.fixture,
            self.shown.len(),
            self.shown.join("\n")
        );
    }
}

/// Field comparisons of one op; the first op with mismatches ends a game replay (the states diverge after it).
#[derive(Default)]
struct Fields(Vec<String>);

impl Fields {
    fn eq<T: PartialEq + Debug>(&mut self, field: &str, expected: T, got: T) {
        if expected != got {
            self.0
                .push(format!("{field}: expected {expected:?}, got {got:?}"));
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Fixture params -> engine rules and boards

/// triangle `EngineInitializeParams` (README `params`) as a RuleConfig. Fields the integer engine does not model
/// (player handling, realtime-only flags) are ignored; values the engine cannot represent fail loudly.
fn rules_from_params(p: &Value) -> RuleConfig {
    let ramp = |v: &Value| {
        Ramp::new(
            f(&v["value"]),
            f(&v["increase"]),
            u(&v["marginTime"]) as u32,
        )
    };
    let (o, g, m) = (&p["options"], &p["garbage"], &p["misc"]);
    let width = u(&p["board"]["width"]) as u8;
    assert_eq!(
        u(&p["board"]["buffer"]) as usize,
        BUFFER_ROWS,
        "board.buffer"
    );
    assert_eq!(u(&g["boardWidth"]) as u8, width, "garbage.boardWidth");
    // misc.date >= 2025-02-16 selects the non-legacy opener phase (src: engine/index.ts #lock cancel call).
    assert!(
        st(&m["date"]) >= "2025-02-16",
        "legacy opener-phase fixtures are not supported"
    );
    let mess = &g["messiness"];
    let rules = RuleConfig {
        board_width: width,
        board_height: u(&p["board"]["height"]) as u8,
        bag: de(&p["queue"]["type"]),
        kickset: de(&p["kickTable"]),
        allow_180: b(&m["allowed"]["spin180"]),
        allow_hard_drop: b(&m["allowed"]["hardDrop"]),
        hold: b(&m["allowed"]["hold"]),
        infinite_hold: b(&m["infiniteHold"]),
        gravity: ramp(&p["gravity"]),
        gravity_may_20g: b(&m["movement"]["may20G"]),
        lock_delay: Ramp::constant(f(&m["movement"]["lockTime"])),
        lock_resets: u(&m["movement"]["lockResets"]) as u8,
        infinite_movement: b(&m["movement"]["infinite"]),
        // triangle has no ARE and no lockout (both TODO in engine/index.ts #lock / initiatePiece)
        are: 0,
        line_clear_are: 0,
        lockout: false,
        spins: de(&o["spinBonuses"]),
        combo_table: de(&o["comboTable"]),
        b2b_chaining: b(&p["b2b"]["chaining"]),
        b2b_charging: match &p["b2b"]["charging"] {
            Value::Bool(false) => None,
            c => Some(B2bCharging {
                at: u(&c["at"]) as u8,
                base: u(&c["base"]) as u8,
            }),
        },
        all_clear: match &p["pc"] {
            Value::Bool(false) => None,
            // triangle adds `pc.b2b` instead of the clear's own +1 and always gives the B2B bonus: the client's
            // options with sends on and dupes off (TETR.IO client AnnounceLines)
            pc => Some(AllClear {
                garbage: f(&pc["garbage"]),
                b2b: u(&pc["b2b"]) as u8,
                b2b_sends: true,
                b2b_dupes: false,
                charges: false,
            }),
        },
        clutch: b(&o["clutch"]),
        stock: u(&o["stock"]) as u8,
        garbage: GarbageRules {
            enabled: true,
            multiplier: ramp(&g["multiplier"]),
            cap: ramp(&g["cap"]),
            cap_max: f(&g["cap"]["max"]),
            absolute_cap: u(&g["cap"]["absolute"]) as u16,
            speed: u(&g["garbage"]["speed"]) as u16,
            hole_size: u(&g["garbage"]["holeSize"]) as u8,
            messiness_change: f(&mess["change"]),
            messiness_inner: f(&mess["within"]),
            messiness_nosame: b(&mess["nosame"]),
            messiness_timeout: u(&mess["timeout"]) as u32,
            messiness_center: b(&mess["center"]),
            entry: GarbageEntry::Instant,
            blocking: de(&o["garbageBlocking"]),
            target_bonus: de(&o["garbageTargetBonus"]),
            special_bonus: b(&g["specialBonus"]),
            rounding: de(&g["rounding"]),
            opener_phase: u(&g["openerPhase"]) as u16,
            bombs: b(&g["bombs"]),
            ..GarbageRules::default()
        },
        ..RuleConfig::default()
    };
    rules
        .validate()
        .unwrap_or_else(|e| panic!("unsupported params: {e:?}"));
    rules
}

/// Board from fixture rows (index 0 = bottom, 'G' = garbage cell). The engine keeps garbage rows at the bottom
/// (a counter), triangle tags cells: the bottom run of rows that contain 'G' become garbage rows, every other
/// cell is a plain block (only matters if a lock clears such a row; no fixture does).
fn fixture_board(rows: &[Value], width: u8, height: u8) -> Board {
    let rows: Vec<&str> = rows.iter().map(st).collect();
    let garbage_run = rows.iter().take_while(|r| r.contains('G')).count();
    let top_down: Vec<String> = rows
        .iter()
        .enumerate()
        .rev()
        .map(|(y, r)| {
            if y < garbage_run {
                r.to_string()
            } else {
                r.replace('G', "#")
            }
        })
        .collect();
    let refs: Vec<&str> = top_down.iter().map(String::as_str).collect();
    let board = Board::from_strings(&refs);
    assert_eq!(
        (board.width(), board.height()),
        (width as usize, height as usize),
        "fixture board size"
    );
    board
}

/// README board rendering of the game's board (rows from the bottom, trailing empty rows trimmed).
fn board_rows(g: &Game) -> Vec<String> {
    const KIND: [char; 9] = ['.', 'z', 'l', 'o', 's', 'i', 'j', 't', 'G'];
    let board = g.board();
    let mut rows: Vec<String> = (0..board.total_rows())
        .map(|y| {
            (0..board.width())
                .map(|x| KIND[g.cell_kind(x, y) as usize])
                .collect()
        })
        .collect();
    while rows.last().is_some_and(|r| r.bytes().all(|c| c == b'.')) {
        rows.pop();
    }
    rows
}

fn rows_json(v: &Value) -> Vec<String> {
    arr(v).iter().map(|r| st(r).to_string()).collect()
}

/// triangle `stats` = [b2b, combo, pieces, lines, garbage.sent, garbage.attack, garbage.receive, garbage.cleared].
/// `garbage.receive` only grows through IGE frames (README), which no lock fixture uses: always 0.
fn stats_json(g: &Game, garbage_cleared_total: u32) -> Value {
    let c = g.combo_state();
    json!([
        c.b2b,
        c.combo,
        g.pieces(),
        g.lines(),
        g.sent_total(),
        g.attack_total(),
        0,
        garbage_cleared_total
    ])
}

/// TETR.IO's in-flight frame: MAX_SAFE_INTEGER − speed (the engine keeps `hit_frame` None).
// src: triangle.js v4.2.8 engine/index.ts IGE "interaction"
fn unconfirmed_frame(speed: u16) -> u64 {
    (1u64 << 53) - 1 - speed as u64
}

/// The fixture (cid, gameid) of an engine segment id (ids are handed out from 1).
fn key(ids: &[(u64, u64)], id: u32) -> (u64, u64) {
    ids[id as usize - 1]
}

/// triangle's item frame: the confirm frame (travel end − speed), or the in-flight marker.
fn item_frame(s: &GarbageSegment, speed: u16) -> u64 {
    s.hit_frame
        .map_or(unconfirmed_frame(speed), |h| (h - speed as u32) as u64)
}

/// README `gq.q` entries `[cid, gameid, amount, size, frame, confirmed]`.
fn queue_json(q: &GarbageQueue, ids: &[(u64, u64)], speed: u16) -> Value {
    q.segments()
        .iter()
        .map(|s| {
            let (cid, gameid) = key(ids, s.id);
            let frame = item_frame(s, speed);
            json!([
                cid,
                gameid,
                s.amount,
                s.hole_size,
                frame,
                s.hit_frame.is_some()
            ])
        })
        .collect()
}

/// Compares a README `gq` object. `received` = lines tanked so far (triangle's `lastReceivedCount`, which the
/// engine never resets; it is not a rule, so the replay counts the tanked lines itself).
fn compare_gq(
    fl: &mut Fields,
    gq: &Value,
    q: &GarbageQueue,
    ids: &[(u64, u64)],
    speed: u16,
    received: u64,
    sent: u32,
) {
    fl.eq("gq.q", &gq["q"], &queue_json(q, ids, speed));
    fl.eq("gq.seed", TetrioRng::new(u(&gq["seed"]) as u32), q.rng());
    fl.eq("gq.lastColumn", &gq["lastColumn"], &json!(q.last_column()));
    fl.eq("gq.changed", &gq["changed"], &json!(q.has_changed_column()));
    fl.eq("gq.sent", &gq["sent"], &json!(sent));
    fl.eq("gq.received", &gq["received"], &json!(received));
}

// ---------------------------------------------------------------------------------------------------------------
// data.json

/// (k) The client's kick list / additional offsets where they differ from triangle's data: Some for the affected
/// kickset and piece, None elsewhere (triangle's value is compared).
// src: TETR.IO client (tetrio.js 2026-12) kicksets.ARS.i_kicks (every list empty), GetPieceKickset
// (`kickset_special: "i"` ⇒ `i_kicks`); kicksets.ASC.additional_offsets.i
fn client_kicks(ks: KickSet, p: Piece) -> Option<Vec<(i8, i8)>> {
    (ks == KickSet::Ars && p == Piece::I).then(Vec::new)
}

fn client_offsets(ks: KickSet, p: Piece) -> Option<[(i8, i8); 4]> {
    (ks == KickSet::Asc && p == Piece::I).then_some([(0, 0), (-1, 0), (-1, -1), (0, -1)])
}

/// Pieces whose rotations may score a spin per rule (triangle spinbonusRules `types`, restricted to tetrominoes),
/// as encoded in movement.rs `detect_spin`: T-only rules, the corner rule for handheld (pieces with a corner
/// table), every piece otherwise.
fn spin_pieces(rule: SpinRule) -> BTreeSet<Piece> {
    Piece::ALL
        .into_iter()
        .filter(|&p| match rule {
            SpinRule::None => false,
            SpinRule::TSpins | SpinRule::TSpinsPlus => p == Piece::T,
            SpinRule::Handheld => corner_table(p).is_some(),
            _ => true,
        })
        .collect()
}

#[test]
fn golden_data() {
    let d = load("data.json");
    let mut diffs = Diffs::new("data.json");
    let tet = &d["tetrominoes"];
    for p in Piece::ALL {
        let t = &tet[sym(p)];
        let at = format!("tetrominoes.{}", sym(p));
        diffs.eq(&at, "w", u(&t["w"]) as u8, MATRIX_W[p as usize]);
        for rot in 0..4 {
            let expected: BTreeSet<(i8, i8)> = arr(&t["cells"][rot])
                .iter()
                .map(|c| (int(&c[0]) as i8, int(&c[1]) as i8))
                .collect();
            let got: BTreeSet<(i8, i8)> = MATRIX[p as usize][rot].iter().copied().collect();
            diffs.eq(&format!("{at} rot {rot}"), "cells", expected, got);
        }
    }

    let tables = d["kicktables"].as_object().expect("kicktables");
    assert_eq!(tables.len(), KickSet::ALL.len(), "kickset count");
    for (name, kt) in tables {
        let ks: KickSet = de(&json!(name));
        for key in kt.as_object().expect("kick table").keys() {
            // `<special piece>_kicks` (i1, i2, i3, l3, i5, oo) are not tetrominoes; `center_column` (ARS) and
            // `allow_o_kick` (ASC) are never read by triangle (the limitations at the top of tools/refgen/src/main.ts; the client adds the centre column, NOTES.md §2.1).
            assert!(
                key == "kicks"
                    || key.ends_with("_kicks")
                    || [
                        "additional_offsets",
                        "spawn_rotation",
                        "center_column",
                        "allow_o_kick"
                    ]
                    .contains(&key.as_str()),
                "data.json kicktables.{name}: unknown key {key}"
            );
        }
        for p in Piece::ALL {
            let s = sym(p);
            // src: engine/utils/kicks/index.ts performKick (`<piece>_kicks` if present, else `kicks`)
            let table = match &kt[format!("{s}_kicks")] {
                Value::Null => &kt["kicks"],
                custom => custom,
            };
            for (from, to) in (0..4u8).flat_map(|a| (0..4u8).map(move |b| (a, b))) {
                if from == to {
                    continue;
                }
                let id = format!("{from}{to}");
                let mut expected: Vec<(i8, i8)> = table.get(&id).map_or(vec![], |l| {
                    arr(l)
                        .iter()
                        .map(|k| (int(&k[0]) as i8, int(&k[1]) as i8))
                        .collect()
                });
                if let Some(client) = client_kicks(ks, p) {
                    assert_ne!(expected, client, "(k) {name}.{s} {id}: triangle agrees");
                    expected = client;
                }
                diffs.eq(
                    &format!("kicktables.{name}.{s} {id}"),
                    "kicks",
                    expected,
                    kick_list(ks, p, from, to).to_vec(),
                );
            }
            let spawn = kt["spawn_rotation"].get(&s).map_or(0, |r| u(r) as u8);
            diffs.eq(
                &format!("kicktables.{name}.spawn_rotation"),
                &s,
                spawn,
                SPAWN_ROTATION[ks as usize][p as usize],
            );
            let client_ao = client_offsets(ks, p);
            let mut offsets_differ = client_ao.is_none();
            for rot in 0..4u8 {
                let mut ao = match &kt["additional_offsets"][&s] {
                    Value::Null => (0, 0),
                    v => (
                        int(&v[rot as usize][0]) as i8,
                        int(&v[rot as usize][1]) as i8,
                    ),
                };
                if let Some(client) = client_ao {
                    offsets_differ |= ao != client[rot as usize];
                    ao = client[rot as usize];
                }
                let at = format!("kicktables.{name}.additional_offsets.{s} rot {rot}");
                diffs.eq(
                    &at,
                    "offset",
                    ao,
                    ADDITIONAL_OFFSETS[ks as usize][p as usize][rot as usize],
                );
                // cells() bakes the offsets in: (bx + aox, −by − aoy) (sign convention: NOTES.md §2.1)
                let expected: BTreeSet<(i8, i8)> = arr(&tet[&s]["cells"][rot as usize])
                    .iter()
                    .map(|c| (int(&c[0]) as i8 + ao.0, -(int(&c[1]) as i8) - ao.1))
                    .collect();
                let got: BTreeSet<(i8, i8)> = cells(ks, p, rot).iter().copied().collect();
                diffs.eq(&at, "cells()", expected, got);
            }
            assert!(offsets_differ, "(k) {name}.{s} offsets: triangle agrees");
        }
    }

    for p in Piece::ALL {
        let at = format!("cornerTable.{}", sym(p));
        let expected = d["cornerTable"].get(sym(p)).map(|t| {
            arr(t)
                .iter()
                .map(|corners| {
                    arr(corners)
                        .iter()
                        .map(|c| {
                            // T entries carry the two rotations for which the corner is a front corner
                            let fronts = arr(c)[2..].iter().fold(0u8, |m, r| m | 1 << u(r));
                            (int(&c[0]) as i8, int(&c[1]) as i8, fronts)
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        });
        let got = corner_table(p).map(|t| t.iter().map(|r| r.to_vec()).collect::<Vec<_>>());
        diffs.eq(&at, "table", expected, got);
    }

    let rules = d["spinbonusRules"].as_object().expect("spinbonusRules");
    assert_eq!(rules.len(), SpinRule::ALL.len(), "spin rule count");
    for (name, r) in rules {
        let rule: SpinRule = de(&json!(name));
        let names = |v: &Value| -> BTreeSet<String> {
            v.as_array().map_or(BTreeSet::new(), |a| {
                a.iter().map(|x| st(x).to_string()).collect()
            })
        };
        let tetrominoes: BTreeSet<String> = Piece::ALL.into_iter().map(sym).collect();
        let types: BTreeSet<Piece> = names(&r["types"])
            .intersection(&tetrominoes)
            .map(|s| piece(&json!(s)))
            .collect();
        diffs.eq(
            &format!("spinbonusRules.{name}"),
            "types",
            types,
            spin_pieces(rule),
        );
        if rule != SpinRule::None {
            // movement.rs corner_spin: only T can score a mini from the corner rule
            diffs.eq(
                &format!("spinbonusRules.{name}"),
                "types_mini",
                names(&r["types_mini"]),
                BTreeSet::from(["t".to_string()]),
            );
        }
    }

    golden_garbage_data(&d["garbageData"], &mut diffs);
    diffs.finish();
}

/// triangle damageCalc `garbageData` against `base_attack`.
fn golden_garbage_data(gd: &Value, diffs: &mut Diffs) {
    let plain = RuleConfig {
        spins: SpinRule::TSpins,
        b2b_chaining: false,
        combo_table: ComboTable::None,
        ..RuleConfig::default()
    };
    let atk = |r: &RuleConfig, lines: u8, spin: Spin, b2b: u32, combo: u32| {
        base_attack(r, lines, spin, Piece::T, b2b, combo, 0).0
    };
    let table = [
        ("single", 1, Spin::None),
        ("double", 2, Spin::None),
        ("triple", 3, Spin::None),
        ("quad", 4, Spin::None),
        ("penta", 5, Spin::None),
        ("tspinMini", 0, Spin::Mini),
        ("tspin", 0, Spin::Full),
        ("tspinMiniSingle", 1, Spin::Mini),
        ("tspinSingle", 1, Spin::Full),
        ("tspinMiniDouble", 2, Spin::Mini),
        ("tspinMiniTriple", 3, Spin::Mini),
        ("tspinDouble", 2, Spin::Full),
        ("tspinTriple", 3, Spin::Full),
        ("tspinQuad", 4, Spin::Full),
        ("tspinPenta", 5, Spin::Full),
    ];
    for (key, lines, spin) in table {
        diffs.eq(
            "garbageData",
            key,
            f(&gd[key]),
            atk(&plain, lines, spin, 0, 0),
        );
    }
    let single = f(&gd["single"]);
    let bb = f(&gd["backtobackBonus"]);
    diffs.eq(
        "garbageData",
        "backtobackBonus",
        single + bb,
        atk(&plain, 1, Spin::None, 1, 0),
    );
    // The log terms, evaluated with the fixture's constants and the platform's ln_1p (within one ulp, exception b).
    let chain = RuleConfig {
        b2b_chaining: true,
        ..plain.clone()
    };
    let log = f(&gd["backtobackBonusLog"]);
    for b2b in 1..=40u32 {
        let l = (b2b as f64 * log).ln_1p();
        let frac = if b2b == 1 { 0.0 } else { (1.0 + l % 1.0) / 3.0 };
        let expected = single + bb * ((1.0 + l).floor() + frac);
        let got = atk(&chain, 1, Spin::None, b2b, 0);
        if !within_one_ulp(expected, got) {
            diffs.fail(format!(
                "garbageData: backtobackBonusLog at b2b {b2b}: expected {expected}, got {got}"
            ));
        }
    }
    let multiplier = RuleConfig {
        combo_table: ComboTable::Multiplier,
        ..plain.clone()
    };
    let double = f(&gd["double"]);
    let bonus = f(&gd["comboBonus"]);
    diffs.eq(
        "garbageData",
        "comboBonus",
        double * (1.0 + bonus),
        atk(&multiplier, 2, Spin::None, 0, 1),
    );
    let (minifier, minifier_log) = (f(&gd["comboMinifier"]), f(&gd["comboMinifierLog"]));
    for combo in 2..=30u32 {
        // a single (0 lines of attack) is lifted to the log floor
        let expected = (minifier * combo as f64 * minifier_log).ln_1p();
        let got = atk(&multiplier, 1, Spin::None, 0, combo);
        if !within_one_ulp(expected, got) {
            diffs.fail(format!(
                "garbageData: comboMinifierLog at combo {combo}: expected {expected}, got {got}"
            ));
        }
    }
    for (name, values) in gd["comboTable"].as_object().expect("comboTable") {
        let r = RuleConfig {
            combo_table: de(&json!(name)),
            ..plain.clone()
        };
        let values: Vec<f64> = arr(values).iter().map(f).collect();
        for combo in 1..=values.len() as u32 + 2 {
            let expected = values[(combo as usize - 1).min(values.len() - 1)];
            diffs.eq(
                &format!("garbageData.comboTable.{name}"),
                &format!("combo {combo}"),
                expected,
                atk(&r, 0, Spin::None, 0, combo),
            );
        }
    }
    diffs.eq(
        "garbageData",
        "allClear",
        f(&gd["allClear"]),
        AllClear::default().garbage,
    );
}

// ---------------------------------------------------------------------------------------------------------------
// rotations.json

#[test]
fn golden_rotations() {
    let d = load("rotations.json");
    let meta = &d["meta"];
    let base = rules_from_params(&meta["params"]);
    let modes: Vec<SpinRule> = arr(&meta["spinModes"]).iter().map(de).collect();
    // src: engine/index.ts #kick: maxMovement = !infinite && totalRotations > lockResets + 15
    let max_movement_after = base.lock_resets as u64 + 15;
    let mut diffs = Diffs::new("rotations.json");
    let mut cases = 0;
    let mut differs = 0;
    for group in arr(&d["groups"]) {
        let rules = RuleConfig {
            kickset: de(&group["kickset"]),
            // direct rotate180() ignores misc.allowed.spin180 (README limitations)
            allow_180: true,
            ..base.clone()
        };
        for (ci, c) in arr(&group["cases"]).iter().enumerate() {
            cases += 1;
            let at = format!(
                "{} case {ci} ({} r{} {})",
                st(&group["kickset"]),
                st(&c["p"]),
                u(&c["r"]),
                st(&c["d"])
            );
            let y = f(&c["y"]);
            // performKick tests floor(ceil(y) − 0.1 − dy) on the normal path: equal to floor(y) − dy, the engine's
            // integer grid, unless y is integral (maxMovement tests floor(y − dy)).
            assert!(
                u(&c["tr"]) > max_movement_after || y.fract() != 0.0,
                "{at}: integral y outside the integer-grid model"
            );
            let board = fixture_board(arr(&c["board"]), rules.board_width, rules.board_height);
            let s = PieceState {
                piece: piece(&c["p"]),
                rot: u(&c["r"]) as u8,
                x: int(&c["x"]) as i8,
                y: y.floor() as i8,
            };
            let dir = match st(&c["d"]) {
                "cw" => RotDir::Cw,
                "ccw" => RotDir::Ccw,
                _ => RotDir::Flip,
            };
            let res = try_rotate(&board, &rules, s, dir);
            diffs.eq(&at, "ok", b(&c["ok"]), res.is_some());
            let k = res.map_or(-2, |r| r.kick_index as i64 - 1);
            diffs.eq(&at, "k", int(&c["k"]), k);
            if let Some(r) = res {
                let expected = (int(&c["nx"]), f(&c["ny"]).floor() as i64, u(&c["nr"]));
                diffs.eq(
                    &at,
                    "nx/ny/nr",
                    expected,
                    (r.state.x as i64, r.state.y as i64, r.state.rot as u64),
                );
            }
            for &mode in &modes {
                let rules = RuleConfig {
                    spins: mode,
                    ..rules.clone()
                };
                let got = res.map(|r| {
                    let client = detect_spin(&board, &rules, r.state, r.fin_or_tst);
                    let tri = triangle_spin(&board, &rules, s.rot, &r);
                    differs += client_spin_differs(&at, &rules, &r, tri, client) as usize;
                    tri
                });
                diffs.eq(
                    &at,
                    &format!("ls[{mode:?}]"),
                    &c["ls"][spin_rule_name(mode)],
                    &last_spin_json(got),
                );
            }
        }
    }
    assert_eq!(cases, u(&meta["cases"]), "rotations.json case count");
    diffs.finish();
    eprintln!("rotations.json: {differs} spins where the client rule differs (exceptions h, i)");
}

fn spin_rule_name(rule: SpinRule) -> String {
    st(&serde_json::to_value(rule).expect("serialize")).to_string()
}

// ---------------------------------------------------------------------------------------------------------------
// spins.json

/// A game whose first piece is `p`. The spins fixture replaces triangle's falling piece by a fresh `p`; Game has
/// no such setter, so the seed is chosen instead (the queue is not part of any recorded field, and with "down"
/// rounding the garbage RNG is never drawn).
fn game_starting_with(rules: &Arc<RuleConfig>, p: Piece) -> Game {
    assert_eq!(rules.garbage.rounding, Rounding::Down);
    (1..)
        .map(|seed| Game::new(Arc::clone(rules), seed))
        .find(|g| g.current().map(|c| c.piece) == Some(p))
        .expect("some seed deals p first")
}

#[test]
fn golden_spins() {
    let d = load("spins.json");
    let meta = &d["meta"];
    let base = rules_from_params(&meta["params"]);
    let mut diffs = Diffs::new("spins.json");
    let mut kept = 0u32;
    for c in arr(&d["cases"]) {
        let name = st(&c["name"]);
        let modes = arr(&meta["modes"]);
        assert_eq!(
            c["modes"].as_object().map(|m| m.len()),
            Some(modes.len()),
            "{name}: modes"
        );
        for mode_v in modes {
            let mode: SpinRule = de(mode_v);
            let rules = Arc::new(RuleConfig {
                kickset: de(&c["kickTable"]),
                spins: mode,
                ..base.clone()
            });
            let rec = &c["modes"][st(mode_v)];
            let at = |i: usize| format!("{name} [{}] input {i}", st(mode_v));
            let mut g = game_starting_with(&rules, piece(&c["piece"]));
            g.set_board(fixture_board(
                arr(&c["board"]),
                rules.board_width,
                rules.board_height,
            ));
            let mut s = g.current().expect("alive");
            let start = arr(&c["start"]);
            let expected_start = json!([start[0], start[1], f(&start[2]).floor() as i64, start[3]]);
            diffs.eq(name, "start", &expected_start, &state_json(s));
            let mut last_spin: Option<Spin> = None;
            let mut kicks = Vec::new();
            let inputs = arr(&c["inputs"]);
            for (i, input) in inputs.iter().enumerate() {
                let board = g.board();
                match st(input) {
                    "hardDrop" => {
                        assert_eq!(i, inputs.len() - 1, "{name}: hardDrop must be last");
                        let landed = drop_to_floor(board, &rules, s);
                        if landed != s {
                            triangle_moved(&rules, &mut last_spin, &mut kept);
                        }
                        s = landed;
                        break;
                    }
                    "moveLeft" | "moveRight" | "softDrop" => {
                        let moved = match st(input) {
                            "moveLeft" => try_shift(board, &rules, s, -1),
                            "moveRight" => try_shift(board, &rules, s, 1),
                            _ => {
                                try_down(board, &rules, s).map(|_| drop_to_floor(board, &rules, s))
                            }
                        };
                        if let Some(t) = moved {
                            s = t;
                            triangle_moved(&rules, &mut last_spin, &mut kept);
                        }
                    }
                    rot => {
                        let dir = match rot {
                            "rotateCW" => RotDir::Cw,
                            "rotateCCW" => RotDir::Ccw,
                            "rotate180" => RotDir::Flip,
                            other => panic!("{name}: unknown input {other}"),
                        };
                        let r = try_rotate(board, &rules, s, dir);
                        kicks.push(r.map_or(-2, |r| r.kick_index as i64 - 1));
                        if let Some(r) = r {
                            let tri = triangle_spin(board, &rules, s.rot, &r);
                            s = r.state;
                            let client = detect_spin(board, &rules, s, r.fin_or_tst);
                            client_spin_differs(&at(i), &rules, &r, tri, client);
                            last_spin = Some(tri);
                        }
                    }
                }
                let t = arr(&c["trace"][i]);
                diffs.eq(&at(i), "trace", json!(t[..4]), state_json(s));
                diffs.eq(
                    &at(i),
                    "lastSpin",
                    &rec["lastSpin"][i],
                    &last_spin_json(last_spin),
                );
            }
            let expected_kicks: Vec<i64> = arr(&c["kicks"]).iter().map(int).collect();
            diffs.eq(name, "kicks", expected_kicks, kicks);
            let res = g.lock(s, last_spin.unwrap_or(Spin::None), 0, true);
            let at = format!("{name} [{}] lock", st(mode_v));
            diffs.eq(&at, "lines", u(&rec["lines"]), res.lines as u64);
            diffs.eq(&at, "spin", st(&rec["spin"]), spin_name(res.spin));
            diffs.eq(
                &at,
                "garbageCleared",
                u(&rec["garbageCleared"]),
                res.garbage_cleared as u64,
            );
            diffs.eq(
                &at,
                "raw",
                &rec["raw"],
                &json!(res.raw_attack.amounts().as_slice()),
            );
            diffs.eq(&at, "sent", &rec["sent"], &json!(res.sent.as_slice()));
            diffs.eq(&at, "surge", u(&rec["surge"]), res.surge as u64);
            diffs.eq(
                &at,
                "stats",
                &rec["stats"],
                &stats_json(&g, res.garbage_cleared as u32),
            );
            diffs.eq(&at, "board", rows_json(&rec["board"]), board_rows(&g));
        }
    }
    // exception (l) must be exercised: the fixture has `stupid` cases that move after a spin
    assert!(kept > 0, "spins.json: exception (l) never applied");
    eprintln!("spins.json: exception (l) kept triangle's spin at {kept} steps");
    diffs.finish();
}

// ---------------------------------------------------------------------------------------------------------------
// bags.json

#[test]
fn golden_bags() {
    let d = load("bags.json");
    let mut diffs = Diffs::new("bags.json");
    for bag in arr(&d["bags"]) {
        let kind: BagType = de(&bag["type"]);
        let seed = js_seed(&bag["seed"]);
        let expected = st(&bag["pieces"]);
        let mut q = PieceQueue::new(kind, seed, false, false);
        let got: String = (0..expected.len()).map(|_| sym(q.pop())).collect();
        diffs.eq(&format!("{kind:?} seed {seed}"), "pieces", expected, &got);
    }
    for r in arr(&d["rng"]) {
        let seed = js_seed(&r["seed"]);
        let at = format!("rng seed {seed}");
        // TetrioRng::new is the identity on a valid internal state (1..=2147483646), so it doubles as a state probe.
        let state = |v: &Value| TetrioRng::new(u32::try_from(u(v)).expect("u32 state"));
        let mut rng = TetrioRng::new(seed);
        diffs.eq(&at, "initial", state(&r["initial"]), rng);
        let next: Vec<u64> = (0..10).map(|_| rng.next() as u64).collect();
        diffs.eq(
            &at,
            "next",
            arr(&r["next"]).iter().map(u).collect::<Vec<_>>(),
            next,
        );
        let mut rng = TetrioRng::new(seed);
        let floats: Vec<f64> = (0..10).map(|_| rng.next_float()).collect();
        diffs.eq(
            &at,
            "floats",
            arr(&r["floats"]).iter().map(f).collect::<Vec<_>>(),
            floats,
        );
        let mut rng = TetrioRng::new(seed);
        let mut items: Vec<u64> = (0..7).collect();
        rng.shuffle(&mut items);
        diffs.eq(
            &at,
            "shuffle7",
            arr(&r["shuffle7"]).iter().map(u).collect::<Vec<_>>(),
            items,
        );
        diffs.eq(&at, "after", state(&r["after"]), rng);
    }
    diffs.finish();
}

// ---------------------------------------------------------------------------------------------------------------
// garbage_queue.json

/// Rules carrying a garbage_queue.json `options` object (the queue reads board width and the garbage section).
fn queue_rules(o: &Value) -> RuleConfig {
    let mess = &o["messiness"];
    RuleConfig {
        board_width: u(&o["boardWidth"]) as u8,
        garbage: GarbageRules {
            cap: Ramp::new(
                f(&o["cap"]["value"]),
                f(&o["cap"]["increase"]),
                u(&o["cap"]["marginTime"]) as u32,
            ),
            cap_max: f(&o["cap"]["max"]),
            absolute_cap: u(&o["cap"]["absolute"]) as u16,
            speed: u(&o["garbage"]["speed"]) as u16,
            hole_size: u(&o["garbage"]["holeSize"]) as u8,
            messiness_change: f(&mess["change"]),
            messiness_inner: f(&mess["within"]),
            messiness_nosame: b(&mess["nosame"]),
            messiness_timeout: u(&mess["timeout"]) as u32,
            messiness_center: b(&mess["center"]),
            rounding: de(&o["rounding"]),
            opener_phase: u(&o["openerPhase"]) as u16,
            special_bonus: b(&o["specialBonus"]),
            bombs: b(&o["bombs"]),
            multiplier: Ramp::new(
                f(&o["multiplier"]["value"]),
                f(&o["multiplier"]["increase"]),
                u(&o["multiplier"]["marginTime"]) as u32,
            ),
            ..GarbageRules::default()
        },
        ..RuleConfig::default()
    }
}

/// The queue replay has no board: favor is 0 in every fixture and instant lines are reported by `tank`.
struct NoBoard(Board);

impl GarbageField for NoBoard {
    fn board(&self) -> &Board {
        &self.0
    }

    fn push_line(&mut self, _: TankedLine) {}
}

/// Golden exception (d): triangle trims an attack received at or beyond the absolute cap away; the client adds it
/// as a shielded segment (it absorbs cancels and is dropped when its travel ends). Below the cap both clamp the
/// attack to `cap − total`.
// src: TETR.IO client AddPendingGarbage (`garbageabsolutecap <= total ⇒ shielded`, NOTES.md §2.4)
fn absolute_cap_shields(absolute_cap: u16, q: &GarbageQueue) -> bool {
    let total: u32 = q.segments().iter().map(|s| s.amount as u32).sum();
    absolute_cap > 0 && absolute_cap as u32 <= total
}

/// Golden exception (f): triangle's `confirm` of an item that already arrived restarts its travel; in the client a
/// segment whose travel ended stays active (IncomingAttackHit only ever sets `active = true`), so it can still
/// enter at the next tank. Real games never confirm an attack twice.
// src: TETR.IO client IncomingAttack / IncomingAttackHit (NOTES.md §2.4); triangle.js engine/garbage/index.ts confirm
fn reconfirms_arrived(before: &[GarbageSegment], id: Option<u32>) -> bool {
    before.iter().any(|s| Some(s.id) == id && s.active)
}

/// Golden exception (e): triangle stable-sorts the queue by confirm frame and tanks until the first item that is
/// not ready; the client tanks the ready segments in queue order and keeps the others behind them, in order. The
/// two agree whenever the queue is already in frame order.
// src: TETR.IO client TakeAllDamage (NOTES.md §2.4); triangle.js v4.2.8 engine/garbage/index.ts tank (sort)
fn tank_order_differs(before: &[GarbageSegment], speed: u16) -> bool {
    before
        .windows(2)
        .any(|w| item_frame(&w[0], speed) > item_frame(&w[1], speed))
}

#[test]
fn golden_garbage_queue() {
    let d = load("garbage_queue.json");
    let mut diffs = Diffs::new("garbage_queue.json");
    let calls: usize = arr(&d["sequences"])
        .iter()
        .map(|s| arr(&s["calls"]).len())
        .sum();
    assert_eq!(
        calls as u64,
        u(&d["meta"]["calls"]),
        "garbage_queue.json call count"
    );
    let mut exceptions = [0usize; 4];
    'seq: for (si, seq) in arr(&d["sequences"]).iter().enumerate() {
        let o = &seq["options"];
        let rules = queue_rules(o);
        let speed = rules.garbage.speed;
        let mut q = GarbageQueue::new(&rules, u32::try_from(u(&o["seed"])).expect("u32 seed"));
        let mut field = NoBoard(Board::new(rules.board_width, rules.board_height));
        let mut ids: Vec<(u64, u64)> = Vec::new();
        let mut received = 0u64;
        let mut reconfirmed = false;
        for (ci, call) in arr(&seq["calls"]).iter().enumerate() {
            let args = arr(&call["args"]);
            let op = st(&call["op"]);
            let before = q.segments().to_vec();
            let mut fl = Fields::default();
            let mut diverges = false;
            let mut order_differs = false;
            match op {
                "receive" => {
                    for a in args {
                        let confirmed = b(&a["confirmed"]);
                        let confirm = if confirmed {
                            Some(u32::try_from(u(&a["frame"])).expect("u32 frame"))
                        } else {
                            assert_eq!(u(&a["frame"]), unconfirmed_frame(speed), "in-flight frame");
                            None
                        };
                        assert_eq!(u(&a["size"]), rules.garbage.hole_size as u64, "hole size");
                        let amount = u(&a["amount"]) as u16;
                        let shields =
                            amount > 0 && absolute_cap_shields(rules.garbage.absolute_cap, &q);
                        if let Some(id) = q.receive(amount, u(&a["gameid"]) as u8, confirm) {
                            assert_eq!(id as usize, ids.len() + 1, "sequential segment ids");
                            ids.push((u(&a["cid"]), u(&a["gameid"])));
                        }
                        if shields {
                            // exception (d): assert the client's shielded segment; the states differ from here on
                            let s = q.segments().last().expect("shielded segment");
                            assert!(s.shielded && s.amount == amount, "sequence {si} call {ci}");
                            assert_eq!(q.pending(), rules.garbage.absolute_cap as u32);
                            exceptions[0] += 1;
                            continue 'seq;
                        }
                    }
                }
                "confirm" => {
                    let key = (u(&args[0]), u(&args[1]));
                    let frame = u32::try_from(u(&args[2])).expect("u32 frame");
                    let id = confirm_id(&before, &ids, key);
                    reconfirmed |= reconfirms_arrived(&before, id);
                    let got = id.is_some_and(|id| q.confirm(id, frame));
                    fl.eq("out", b(&call["out"]), got);
                }
                "cancel" => {
                    // triangle's opener test `pieceCount + 1 <= openerPhase` (pieces before this one; legacy:
                    // `<= openerPhase − 1`, i.e. one piece later) is the client's `piecesplaced <= openerphase`
                    // with this piece counted (src: engine/garbage/index.ts cancel; TETR.IO client FightLines)
                    let legacy = args.get(2).is_some_and(b);
                    let pieces = u(&args[1]) as u32 + 1 + legacy as u32;
                    let send = q
                        .fight(u(&args[0]) as u16, pieces, 0.0, 1.0, 0, &field.0)
                        .sent;
                    let out = arr(&call["out"]);
                    fl.eq("out.send", u(&out[0]), send as u64);
                    fl.eq(
                        "out.cancelled",
                        &out[1],
                        &cancelled_json(&before, q.segments(), &ids, speed),
                    );
                }
                "tank" => {
                    let frame = u32::try_from(u(&args[0])).expect("u32 frame");
                    let max = f(&args[1]).min(rules.garbage.cap_max).floor() as u32;
                    let hard = b(&args[2]);
                    diverges = timeout_reroll_differs(
                        rules.garbage.messiness_timeout,
                        frame,
                        &q,
                        before.is_empty(),
                    );
                    order_differs = tank_order_differs(&before, speed);
                    // src: TETR.IO client IncomingAttackHit at confirm + speed; triangle's `hard` nuance
                    q.advance_to(if hard { frame } else { frame.saturating_sub(1) });
                    let ready: Vec<u32> = q
                        .segments()
                        .iter()
                        .filter(|s| s.is_ready())
                        .flat_map(|s| std::iter::repeat_n(s.id, s.amount as usize))
                        .take(max as usize)
                        .collect();
                    let mut lines = Vec::new();
                    q.tank(frame, max, &mut field, &mut lines);
                    received += lines.len() as u64;
                    let got: Vec<Value> = lines
                        .iter()
                        .map(|l| {
                            let item = before
                                .iter()
                                .find(|s| s.id == l.id)
                                .expect("tanked from a queued segment");
                            json!([
                                key(&ids, l.id).0,
                                l.column,
                                1,
                                l.hole_size,
                                item_frame(item, speed)
                            ])
                        })
                        .collect();
                    fl.eq("out", &call["out"], &json!(got));
                    if order_differs {
                        // exception (e): the client order (ready segments in queue order, the rest behind)
                        let tanked: Vec<u32> = lines.iter().map(|l| l.id).collect();
                        assert_eq!(tanked, ready, "sequence {si} call {ci}");
                        let mut ready_first = before.clone();
                        ready_first.sort_by_key(|s| {
                            !q.segments().iter().any(|a| a.id == s.id && a.is_ready())
                        });
                        let left: Vec<u32> = q.segments().iter().map(|s| s.id).collect();
                        let want: Vec<u32> = ready_first
                            .iter()
                            .map(|s| s.id)
                            .filter(|id| left.contains(id))
                            .collect();
                        assert_eq!(left, want, "sequence {si} call {ci}");
                    }
                }
                "round" => {
                    fl.eq("out", u(&call["out"]), q.round(f(&args[0])) as u64);
                }
                other => panic!("garbage_queue.json: unknown op {other}"),
            }
            compare_gq(&mut fl, &call["state"], &q, &ids, speed, received, q.sent());
            // A sequence may stop matching only at a tank one of these exceptions predicts. A predicted tank can
            // still match (e.g. on a 2-column field the timeout reroll is forced and both orders draw the RNG
            // equally often); the observable state is then identical and the replay continues.
            let excused = [false, order_differs, diverges, op == "tank" && reconfirmed];
            if let Some(k) = (1..4).find(|&k| excused[k]).filter(|_| !fl.0.is_empty()) {
                exceptions[k] += 1;
                continue 'seq;
            }
            if !fl.0.is_empty() {
                for m in fl.0 {
                    diffs.fail(format!("sequence {si} call {ci} ({op}): {m}"));
                }
                continue 'seq;
            }
        }
    }
    diffs.finish();
    eprintln!(
        "garbage_queue.json sequences ended by exceptions (shield, tank order, timeout, reconfirm): {exceptions:?}"
    );
}

/// The engine id `confirm` must be called with for a fixture (cid, gameid): triangle confirms the first queued item
/// with that pair; when none is queued, the newest segment ever received with it (the engine must then answer
/// false).
// src: triangle.js v4.2.8 engine/garbage/index.ts confirm
fn confirm_id(queued: &[GarbageSegment], ids: &[(u64, u64)], k: (u64, u64)) -> Option<u32> {
    queued
        .iter()
        .map(|s| s.id)
        .find(|&id| key(ids, id) == k)
        .or_else(|| ids.iter().rposition(|&x| x == k).map(|i| i as u32 + 1))
}

/// triangle cancel's second result: per run of lines taken from the front, `{...item, amount: taken}`, merged
/// while consecutive lines come from the same cid. Cancelling only ever takes from the front, so the run lengths
/// follow from the queue before and after.
fn cancelled_json(
    before: &[GarbageSegment],
    after: &[GarbageSegment],
    ids: &[(u64, u64)],
    speed: u16,
) -> Value {
    let total = |q: &[GarbageSegment]| q.iter().map(|s| s.amount as u32).sum::<u32>();
    let mut left = total(before) - total(after);
    let mut out: Vec<Value> = Vec::new();
    for s in before {
        if left == 0 {
            break;
        }
        let taken = left.min(s.amount as u32);
        left -= taken;
        let (cid, gameid) = key(ids, s.id);
        match out.last_mut() {
            Some(last) if last[0] == json!(cid) => last[2] = json!(u(&last[2]) + taken as u64),
            _ => out.push(json!([
                cid,
                gameid,
                taken,
                s.hole_size,
                item_frame(s, speed),
                s.hit_frame.is_some()
            ])),
        }
    }
    Value::Array(out)
}

// ---------------------------------------------------------------------------------------------------------------
// damage_calc.json

/// Golden exception (c): with target bonus "offensive" the engine adds the bonus to the attack (TETR.IO
/// client AnnounceLines / Offence `garbagetargetbonus`; NOTES.md §1 "How each layer was verified" (golden exceptions), §2.7). triangle compares against "normal" (not a TETR.IO
/// option) and returns "offensive" separately, so the engine's Offensive is checked against triangle's "normal".
fn offensive_adds_to_attack(target: TargetBonus) -> &'static str {
    match target {
        TargetBonus::None => "none",
        TargetBonus::Offensive => "normal",
        TargetBonus::Defensive => "defensive",
    }
}

/// Golden exception (g): a mini spin quad has base 4 in the client (`TSPIN_MINI_QUAD: 4`), 10 in triangle (the
/// full-spin value). Every later step (B2B without `b2b_extras`, combo, target bonus) ignores the spin, so the
/// client value is triangle's value for the plain clear with the same base: the quad row (4), or for a handheld
/// non-T piece the halved base 2, which is the plain triple row. Returns the line count of the plain (no spin)
/// clear whose triangle value the cell must equal.
// src: TETR.IO client `constants.garbage` (NOTES.md §2.3); triangle.js v4.2.8 utils/damageCalc garbageCalcV2
fn mini_quad_is_four(lines: u8, spin: Spin, handheld_non_t: bool) -> Option<u8> {
    (lines == 4 && spin == Spin::Mini).then_some(if handheld_non_t { 3 } else { 4 })
}

#[test]
fn golden_damage_calc() {
    let d = load("damage_calc.json");
    let meta = &d["meta"];
    let dims = &meta["dims"];
    let tables: Vec<ComboTable> = arr(&dims["comboTable"]).iter().map(de).collect();
    let chaining: Vec<bool> = arr(&dims["chaining"]).iter().map(b).collect();
    let spins = [Spin::None, Spin::Mini, Spin::Full];
    assert_eq!(
        arr(&dims["spin"]),
        ["none", "mini", "normal"].map(|s| json!(s))
    );
    let lines: Vec<u8> = arr(&dims["lines"]).iter().map(|v| u(v) as u8).collect();
    let b2bs: Vec<u32> = arr(&dims["b2b"]).iter().map(|v| u(v) as u32).collect();
    let combos: Vec<u32> = arr(&dims["combo"]).iter().map(|v| u(v) as u32).collect();
    let bonus_by_enemies: Vec<f64> = arr(&meta["targetBonusByEnemies"]).iter().map(f).collect();
    let mut diffs = Diffs::new("damage_calc.json");
    for (ci, &chain) in chaining.iter().enumerate() {
        for (ti, &table) in tables.iter().enumerate() {
            let configs: Vec<(RuleConfig, TargetBonus)> =
                [SpinRule::AllMiniPlus, SpinRule::Handheld]
                    .into_iter()
                    .flat_map(|spins| {
                        [
                            TargetBonus::None,
                            TargetBonus::Offensive,
                            TargetBonus::Defensive,
                        ]
                        .map(|target| {
                            let mut r = RuleConfig {
                                spins,
                                b2b_chaining: chain,
                                combo_table: table,
                                ..RuleConfig::default()
                            };
                            r.garbage.target_bonus = target;
                            (r, target)
                        })
                    })
                    .collect();
            for (li, &n) in lines.iter().enumerate() {
                for (si, &spin) in spins.iter().enumerate() {
                    for (bi, &b2b) in b2bs.iter().enumerate() {
                        for (ki, &combo) in combos.iter().enumerate() {
                            let core = f(&d["core"][ci][ti][li][si][bi][ki]);
                            for (rules, target) in &configs {
                                for p in [Piece::T, Piece::I] {
                                    let handheld_non_t = rules.spins == SpinRule::Handheld
                                        && p != Piece::T
                                        && spin != Spin::None;
                                    let plain = match mini_quad_is_four(n, spin, handheld_non_t) {
                                        Some(cl) => {
                                            let cli = lines
                                                .iter()
                                                .position(|&l| l == cl)
                                                .expect("lines dim");
                                            // spin index 0 = "none"
                                            f(&d["core"][ci][ti][cli][0][bi][ki])
                                        }
                                        None if handheld_non_t => {
                                            f(&d["handheldNonT"][ci][ti][li][si - 1][bi][ki])
                                        }
                                        None => core,
                                    };
                                    for (enemies, &tb) in bonus_by_enemies.iter().enumerate() {
                                        // README reconstruction rule of the full grid
                                        let expected =
                                            match (n > 0, offensive_adds_to_attack(*target)) {
                                                (true, "normal") => (plain + tb, 0.0),
                                                (true, "defensive") => (plain, tb),
                                                _ => (plain, 0.0),
                                            };
                                        let got = base_attack(
                                            rules,
                                            n,
                                            spin,
                                            p,
                                            b2b,
                                            combo,
                                            enemies as u8,
                                        );
                                        if !within_one_ulp(expected.0, got.0) || expected.1 != got.1
                                        {
                                            diffs.fail(format!(
                                                "chaining {chain} {table:?} lines {n} {spin:?} b2b {b2b} combo {combo} \
                                                 {:?} piece {p:?} target {target:?} enemies {enemies}: expected \
                                                 {expected:?}, got {got:?}",
                                                rules.spins
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    diffs.finish();
}

// ---------------------------------------------------------------------------------------------------------------
// games_*.json

const GAME_FILES: [&str; 7] = [
    "games_bags_a.json",
    "games_bags_b.json",
    "games_garbage.json",
    "games_kicks.json",
    "games_league.json",
    "games_scoring.json",
    "games_variants.json",
];

#[test]
fn golden_fixture_list_is_complete() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let replayed = [
        "data.json",
        "rotations.json",
        "spins.json",
        "bags.json",
        "garbage_queue.json",
        "damage_calc.json",
    ];
    for entry in std::fs::read_dir(&dir).expect("tests/golden") {
        let name = entry
            .expect("dir entry")
            .file_name()
            .into_string()
            .expect("utf-8 name");
        assert!(
            !name.ends_with(".json")
                || name.starts_with("realtime_")
                || replayed.contains(&name.as_str())
                || GAME_FILES.contains(&name.as_str()),
            "{name} is not replayed by tests/golden.rs"
        );
    }
}

/// Golden exception (a): the messiness-timeout reroll at the start of a tank. triangle never updates `lastTankTime`
/// (README limitations), skips the check on an empty queue and ignores `has_changed_column`; the client sets
/// `lasttanktime` on every tank and garbage clear and rerolls only `!haschangedcolumn` (NOTES.md §2.4). This predicate
/// (on the queue state before the tank) says whether the two decide differently.
// src: TETR.IO client TakeAllDamage, AnnounceDownstack (NOTES.md §2.4); triangle.js v4.2.8 engine/garbage/index.ts tank
fn timeout_reroll_differs(timeout: u32, frame: u32, q: &GarbageQueue, queue_empty: bool) -> bool {
    let triangle = !queue_empty && timeout > 0 && frame >= timeout;
    let client = !q.has_changed_column() && timeout > 0 && frame >= q.last_tank_time() + timeout;
    triangle != client
}

enum Replayed {
    Complete,
    /// Diverged at a lock exactly where the named exception predicted.
    Diverged(&'static str),
}

/// Golden exception (j): triangle's lock passes the chunks through `cancel` only until the first one with a
/// remainder (combo / limited blocking) and records only that remainder in the queue's `sent`; the client fights
/// (or, under "none", offences) every chunk, and each sent line counts. Returns triangle's increment.
// src: TETR.IO client AnnounceLines / AnnounceClear, Offence (NOTES.md §2.3); triangle.js v4.2.8 engine/index.ts #lock
fn triangle_sent(rules: &RuleConfig, res: &tb_engine::game::LockResult) -> u32 {
    if res.lines > 0 && rules.garbage.blocking != GarbageBlocking::None {
        res.sent.as_slice().first().map_or(0, |&s| s as u32)
    } else {
        0
    }
}

/// Replays one game; Err names the fixture, game, op index and every mismatching field.
fn replay_game(file: &str, gi: usize, gm: &Value) -> Result<Replayed, String> {
    let name = st(&gm["name"]);
    let ctx = |oi: Option<usize>, op: &str| match oi {
        Some(oi) => format!("{file} game {gi} ({name}) op {oi} {op}"),
        None => format!("{file} game {gi} ({name}) {op}"),
    };
    let report = |at: String, fl: Fields| Err(format!("{at}: {}", fl.0.join("; ")));
    let params = &gm["params"];
    let rules = Arc::new(rules_from_params(params));
    let seed = u32::try_from(u(&gm["seed"])).expect("u32 seed");
    // the engine seeds the piece queue and the garbage queue with the same seed
    assert_eq!(
        (u(&params["queue"]["seed"]), u(&params["garbage"]["seed"])),
        (seed as u64, seed as u64)
    );
    let speed = rules.garbage.speed;
    let mut g = Game::new(Arc::clone(&rules), seed);
    let mut kept = 0u32;

    let mut fl = Fields::default();
    let cur0 = g.current().expect("alive at start");
    fl.eq(
        "initial.falling",
        &gm["initial"]["falling"],
        &state_json(cur0),
    );
    let next: Vec<String> = g.queue()[..7].iter().map(|&p| sym(p)).collect();
    fl.eq("initial.next", &gm["initial"]["next"], &json!(next));
    if !fl.0.is_empty() {
        return report(ctx(None, "initial"), fl);
    }

    let mut cur = cur0;
    let mut last_spin: Option<Spin> = None;
    let mut frame = 0u32;
    let mut ids: Vec<(u64, u64)> = Vec::new();
    let mut cleared_total = 0u32;
    let mut received = 0u64;
    let mut topped_out = false;
    let (mut tri_sent, mut client_sent) = (0u32, 0u32);
    for (oi, o) in arr(&gm["ops"]).iter().enumerate() {
        let op = st(&o["op"]);
        assert!(!topped_out, "{}: op after top out", ctx(Some(oi), op));
        let mut fl = Fields::default();
        let ok = match op {
            "receive" => {
                assert!(
                    !b(&o["confirmed"]),
                    "{}: confirmed receive",
                    ctx(Some(oi), op)
                );
                assert_eq!(
                    u(&o["size"]),
                    rules.garbage.hole_size as u64,
                    "{}: size",
                    ctx(Some(oi), op)
                );
                let id = g
                    .receive_unconfirmed(u(&o["amount"]) as u16, u(&o["gameid"]) as u8)
                    .expect("garbage enabled");
                assert_eq!(id as usize, ids.len() + 1, "sequential garbage ids");
                ids.push((u(&o["cid"]), u(&o["gameid"])));
                continue;
            }
            "confirm" => {
                let key = (u(&o["cid"]), u(&o["gameid"]));
                let frame = u32::try_from(u(&o["frame"])).expect("u32 frame");
                let id = confirm_id(g.garbage().segments(), &ids, key);
                fl.eq(
                    "ok",
                    b(&o["ok"]),
                    id.is_some_and(|id| g.confirm_garbage(id, frame)),
                );
                if !fl.0.is_empty() {
                    return report(ctx(Some(oi), op), fl);
                }
                continue;
            }
            "advance" => {
                // frame++ and the three dynamic values tick n times (README)
                frame += u(&o["n"]) as u32;
                g.advance_to(frame);
                continue;
            }
            "moveLeft" | "moveRight" | "dasLeft" | "dasRight" | "softDrop" => {
                let board = g.board();
                let step = |s| match op {
                    "moveLeft" | "dasLeft" => try_shift(board, &rules, s, -1),
                    "moveRight" | "dasRight" => try_shift(board, &rules, s, 1),
                    _ => try_down(board, &rules, s),
                };
                // src: engine/utils/tetromino/index.ts moveX (one cell), dasX / softDrop (to the wall / floor)
                let repeat = !op.starts_with("move");
                let mut moved = false;
                while let Some(t) = step(cur) {
                    cur = t;
                    moved = true;
                    if !repeat {
                        break;
                    }
                }
                if moved {
                    triangle_moved(&rules, &mut last_spin, &mut kept);
                }
                moved
            }
            "rotateCW" | "rotateCCW" | "rotate180" => {
                let dir = match op {
                    "rotateCW" => RotDir::Cw,
                    "rotateCCW" => RotDir::Ccw,
                    _ => RotDir::Flip,
                };
                let r = try_rotate(g.board(), &rules, cur, dir);
                if let Some(r) = r {
                    let tri = triangle_spin(g.board(), &rules, cur.rot, &r);
                    cur = r.state;
                    let client = detect_spin(g.board(), &rules, cur, r.fin_or_tst);
                    client_spin_differs(&ctx(Some(oi), op), &rules, &r, tri, client);
                    last_spin = Some(tri);
                }
                r.is_some()
            }
            "hold" => {
                let ok = g.hold();
                if ok {
                    cur = g
                        .current()
                        .ok_or_else(|| format!("{}: engine died on hold", ctx(Some(oi), op)))?;
                    // hold keeps lastSpin (src: engine/index.ts hold / initiatePiece); only the 20G slam's
                    // #__internal_fall clears it
                    if cur.y < spawn_state(&rules, cur.piece).y {
                        triangle_moved(&rules, &mut last_spin, &mut kept);
                    }
                }
                ok
            }
            "hardDrop" => {
                let landed = drop_to_floor(g.board(), &rules, cur);
                // src: engine/index.ts hardDrop -> #__internal_fall clears lastSpin when the piece falls
                if landed != cur {
                    triangle_moved(&rules, &mut last_spin, &mut kept);
                }
                let next_piece = g.queue()[0];
                let timeout_differs = timeout_reroll_differs(
                    rules.garbage.messiness_timeout,
                    frame,
                    g.garbage(),
                    g.garbage().segments().is_empty(),
                );
                // exception (j): while the opener phase lasts, a different "sent" count can change a cancel
                let opener_differs = tri_sent != client_sent
                    && g.pieces() < rules.garbage.opener_phase as u32
                    && !g.garbage().segments().is_empty();
                let res = g.lock(landed, last_spin.unwrap_or(Spin::None), frame, true);
                let diverges = if res.lines == 0 && timeout_differs {
                    Some("timeout reroll (a)")
                } else if res.lines > 0 && opener_differs {
                    Some("per-chunk sent (j)")
                } else {
                    None
                };
                cleared_total += res.garbage_cleared as u32;
                received += res.tanked.len() as u64;
                let l = &o["lock"];
                fl.eq("lines", &l["lines"], &json!(res.lines));
                fl.eq("spin", st(&l["spin"]), spin_name(res.spin));
                fl.eq(
                    "garbageCleared",
                    &l["garbageCleared"],
                    &json!(res.garbage_cleared),
                );
                fl.eq(
                    "raw",
                    &l["raw"],
                    &json!(res.raw_attack.amounts().as_slice()),
                );
                fl.eq("sent", &l["sent"], &json!(res.sent.as_slice()));
                fl.eq("surge", &l["surge"], &json!(res.surge));
                let added = if res.lines > 0 {
                    json!(false)
                } else {
                    res.tanked
                        .iter()
                        .map(|t| json!([key(&ids, t.id).0, t.column, 1, t.hole_size]))
                        .collect()
                };
                fl.eq("added", &l["added"], &added);
                fl.eq("topout", &l["topout"], &json!(res.topout));
                fl.eq("stats", &l["stats"], &stats_json(&g, cleared_total));
                fl.eq("board", rows_json(&l["board"]), board_rows(&g));
                fl.eq("hold", &l["hold"], &json!(g.hold_piece().map(sym)));
                if rules.hold && !g.is_dead() {
                    fl.eq("holdLocked", b(&l["holdLocked"]), !g.can_hold());
                }
                let next: Vec<String> = g.queue()[..7].iter().map(|&p| sym(p)).collect();
                fl.eq("next", &l["next"], &json!(next));
                // exception (j): the client's queue counts every chunk sent
                client_sent += res.sent.total();
                assert_eq!(g.garbage().sent(), client_sent, "{}", ctx(Some(oi), op));
                tri_sent += triangle_sent(&rules, &res);
                compare_gq(
                    &mut fl,
                    &l["gq"],
                    g.garbage(),
                    &ids,
                    speed,
                    received,
                    tri_sent,
                );
                fl.eq(
                    "frame",
                    (u(&l["frame"]), u(&l["frame"])),
                    (frame as u64, g.frame() as u64),
                );
                let dynamic: Vec<f64> = arr(&l["dyn"]).iter().map(f).collect();
                fl.eq(
                    "dyn",
                    dynamic,
                    vec![g.gravity(), g.multiplier(), g.garbage_cap_value()],
                );
                // On a block out triangle leaves the new piece at its spawn state (initiatePiece, #considerBlockout).
                let falling = g
                    .current()
                    .unwrap_or_else(|| spawn_state(&rules, next_piece));
                fl.eq("falling", &l["falling"], &state_json(falling));
                if let Some(exception) = diverges.filter(|_| !fl.0.is_empty()) {
                    // the replay may stop matching only at a lock an exception predicts
                    return Ok(Replayed::Diverged(exception));
                }
                last_spin = None;
                topped_out = res.topout;
                if let Some(c) = g.current() {
                    cur = c;
                }
                if !fl.0.is_empty() {
                    return report(ctx(Some(oi), op), fl);
                }
                continue;
            }
            other => panic!("{}: unknown op", ctx(Some(oi), other)),
        };
        fl.eq("ok", b(&o["ok"]), ok);
        fl.eq("falling", &o["falling"], &state_json(cur));
        fl.eq("lastSpin", &o["lastSpin"], &last_spin_json(last_spin));
        if !fl.0.is_empty() {
            return report(ctx(Some(oi), op), fl);
        }
    }
    if kept > 0 {
        eprintln!(
            "{}: exception (l) kept triangle's spin at {kept} steps",
            ctx(None, "end")
        );
    }
    let mut fl = Fields::default();
    fl.eq("topout", b(&gm["topout"]), g.is_dead());
    fl.eq("pieces", u(&gm["pieces"]), g.pieces() as u64);
    if !fl.0.is_empty() {
        return report(ctx(None, "end"), fl);
    }
    Ok(Replayed::Complete)
}

fn replay_games(file: &'static str) {
    let d = load(file);
    let games = arr(&d["games"]);
    assert_eq!(
        games.len() as u64,
        u(&d["meta"]["games"]),
        "{file}: game count"
    );
    let mut failures = Vec::new();
    for (gi, gm) in games.iter().enumerate() {
        match replay_game(file, gi, gm) {
            Ok(Replayed::Complete) => {}
            Ok(Replayed::Diverged(exception)) => {
                eprintln!("{file} game {gi}: replay ended by exception {exception}")
            }
            Err(e) => failures.push(e),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} games differ:\n{}",
        failures.len(),
        games.len(),
        failures.join("\n")
    );
}

#[test]
fn golden_games_bags_a() {
    replay_games("games_bags_a.json");
}

#[test]
fn golden_games_bags_b() {
    replay_games("games_bags_b.json");
}

#[test]
fn golden_games_garbage() {
    replay_games("games_garbage.json");
}

#[test]
fn golden_games_kicks() {
    replay_games("games_kicks.json");
}

#[test]
fn golden_games_league() {
    replay_games("games_league.json");
}

#[test]
fn golden_games_scoring() {
    replay_games("games_scoring.json");
}

#[test]
fn golden_games_variants() {
    replay_games("games_variants.json");
}
