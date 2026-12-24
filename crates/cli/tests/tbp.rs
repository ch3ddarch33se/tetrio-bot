//! The `tbp` binary: an in-process WebSocket round trip on an ephemeral port (one session per connection) and the
//! stdio transport of the built binary.

#[allow(dead_code)]
#[path = "../src/bin/tbp.rs"]
mod tbp;

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tb_bot::tbp::Config;
use tb_bot::{Profiles, WeightSets};
use tb_engine::RuleConfig;
use tungstenite::Message;

fn config() -> Config {
    Config {
        rules: RuleConfig::default(),
        profiles: Profiles::builtin(),
        profile: *Profiles::builtin().get("max").unwrap(),
        weights: WeightSets::default(),
        seed: 1,
    }
}

fn start_msg() -> Value {
    let mut board = vec![json!(vec![Value::Null; 10]); 40];
    board[0] = json!(["G", "G", "G", "G", null, "G", "G", "G", "G", "G"]);
    json!({
        "type": "start", "hold": null, "queue": ["T", "I", "O", "L", "J", "S"], "combo": 0,
        "back_to_back": false, "board": board,
        "randomizer": {"type": "seven_bag", "bag_state": ["Z"]},
    })
}

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

fn recv(ws: &mut Ws) -> Value {
    match ws.read().unwrap() {
        Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
        other => panic!("unexpected frame {other:?}"),
    }
}

fn send(ws: &mut Ws, v: &Value) {
    ws.send(Message::text(v.to_string())).unwrap();
}

#[test]
fn websocket_round_trip() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || tbp::serve_ws(listener, config()));
    let url = format!("ws://{addr}");

    let (mut a, _) = tungstenite::connect(&url).unwrap();
    let (mut b, _) = tungstenite::connect(&url).unwrap();
    for ws in [&mut a, &mut b] {
        assert_eq!(recv(ws)["type"], "info");
    }
    send(
        &mut a,
        &json!({"type": "rules", "randomizer": "seven_bag", "profile": {"nodes": 2000}}),
    );
    assert_eq!(recv(&mut a), json!({"type": "ready"}));
    // The second connection is a separate session: it has no rules yet.
    send(&mut b, &json!({"type": "suggest"}));
    assert_eq!(recv(&mut b)["reason"], "unexpected_message");
    send(&mut b, &json!({"type": "rules", "profile": "nope"}));
    assert_eq!(recv(&mut b)["reason"], "invalid_message");

    send(&mut a, &start_msg());
    send(&mut a, &json!({"type": "suggest"}));
    let s = recv(&mut a);
    assert_eq!(s["type"], "suggestion");
    assert_eq!(s["move_info"]["nodes"], 2000);
    let mv = s["moves"][0].clone();
    assert!(mv["location"]["x"].is_i64(), "{s}");
    send(&mut a, &json!({"type": "play", "move": mv}));
    send(&mut a, &json!({"type": "new_piece", "piece": "Z"}));
    send(&mut a, &json!({"type": "suggest"}));
    assert_eq!(recv(&mut a)["type"], "suggestion");
    a.send(Message::text("not json")).unwrap();
    assert_eq!(recv(&mut a)["reason"], "invalid_message");
    send(&mut a, &json!({"type": "stop"}));
    send(&mut a, &json!({"type": "quit"}));
    // The server closes the connection after quit.
    match a.read() {
        Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) => {}
        other => panic!("unexpected after quit: {other:?}"),
    }
    // The other session is unaffected.
    send(&mut b, &json!({"type": "rules"}));
    assert_eq!(recv(&mut b), json!({"type": "ready"}));
    b.close(None).unwrap();
}

#[test]
fn websocket_refuses_foreign_origins() {
    use tungstenite::client::IntoClientRequest;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || tbp::serve_ws(listener, config()));
    let connect = |origin: &str| {
        let mut req = format!("ws://{addr}").into_client_request().unwrap();
        req.headers_mut().insert("Origin", origin.parse().unwrap());
        tungstenite::connect(req)
    };
    for bad in [
        "https://evil.example",
        "http://127.0.0.1.evil.example",
        "http://localhost.evil.example:80",
        "null",
        "http://localhost:80x",
    ] {
        match connect(bad) {
            Err(tungstenite::Error::Http(r)) => assert_eq!(r.status(), 403, "{bad}"),
            other => panic!("{bad}: {:?}", other.map(|_| ())),
        }
    }
    for good in [
        "http://127.0.0.1:8080",
        "http://localhost",
        "https://[::1]:9000",
    ] {
        let (mut ws, _) = connect(good).unwrap_or_else(|e| panic!("{good}: {e}"));
        assert_eq!(recv(&mut ws)["type"], "info", "{good}");
        ws.close(None).unwrap();
    }
}

#[test]
fn websocket_binary_frames_are_messages() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || tbp::serve_ws(listener, config()));
    let (mut ws, _) = tungstenite::connect(format!("ws://{addr}")).unwrap();
    assert_eq!(recv(&mut ws)["type"], "info");
    ws.send(Message::binary(
        json!({"type": "rules"}).to_string().into_bytes(),
    ))
    .unwrap();
    assert_eq!(recv(&mut ws), json!({"type": "ready"}));
    ws.send(Message::binary(b"{\"type\": \"\xff\"}".to_vec()))
        .unwrap();
    assert_eq!(recv(&mut ws)["reason"], "invalid_message");
    ws.close(None).unwrap();
}

#[test]
fn stdio_conversation() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tbp"))
        .args(["--preset", "tetra-league-s2", "--profile", "medium"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = || {
        let mut l = String::new();
        output.read_line(&mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()
    };
    assert_eq!(line()["type"], "info");
    for m in [
        json!({"type": "rules", "randomizer": "seven_bag"}),
        start_msg(),
        json!({"type": "suggest"}),
    ] {
        writeln!(input, "{m}").unwrap();
    }
    writeln!(input).unwrap();
    writeln!(input, "{{\"type\": \"suggest\"").unwrap();
    // A line that is not UTF-8 (and CR LF line ends) is answered like any malformed message.
    input.write_all(b"{\"type\": \"x\xff\"}\r\n").unwrap();
    writeln!(input, "{}", json!({"type": "suggest"})).unwrap();
    writeln!(input, "{}", json!({"type": "quit"})).unwrap();
    assert_eq!(line(), json!({"type": "ready"}));
    let s = line();
    assert_eq!(s["type"], "suggestion");
    // "medium" has a fixed node budget.
    assert_eq!(s["move_info"]["nodes"], 6000);
    assert_eq!(line()["reason"], "invalid_message");
    assert_eq!(line()["reason"], "invalid_message");
    assert_eq!(line()["type"], "suggestion");
    assert!(child.wait().unwrap().success(), "exits on quit");
}

#[test]
fn stdio_rejects_bad_options() {
    for args in [
        vec!["--preset", "nope"],
        vec!["--preset", "custom", "--rules", "x.json"],
        vec!["--profile", "no-such-level-or-file"],
        vec!["--ws", "port"],
        vec!["--weights"],
        vec!["--colour", "blue"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_tbp"))
            .args(&args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}

/// The first stderr line of `tbp args` and its exit code.
fn tbp_error(args: &[&str]) -> (String, Option<i32>) {
    let out = Command::new(env!("CARGO_BIN_EXE_tbp"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    (
        err.lines().next().unwrap_or("").to_string(),
        out.status.code(),
    )
}

#[test]
fn unknown_flags_are_named_whatever_follows() {
    for (args, msg) in [
        (vec!["--bogus"], "tbp: unknown option --bogus"),
        (vec!["--bogus", "x"], "tbp: unknown option --bogus"),
        (vec!["extra"], "tbp: unexpected argument \"extra\""),
        (
            vec!["--profile", "max", "--bogus"],
            "tbp: unknown option --bogus",
        ),
        (vec!["--weights"], "tbp: --weights needs a value"),
    ] {
        assert_eq!(tbp_error(&args), (msg.to_string(), Some(2)), "{args:?}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_tbp"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: tbp"));
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// A fresh scratch directory for one test, under cargo's per-target temporary directory.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tb tbp {name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn levels_come_from_the_profile_table() {
    let dir = scratch("levels");
    let table = dir.join("profiles.json");
    let mut hard = *Profiles::builtin().get("beginner").unwrap();
    hard.nodes = 321;
    std::fs::write(
        &table,
        json!({"hard": hard, "custom-level": hard}).to_string(),
    )
    .unwrap();
    let t = table.to_str().unwrap();
    // --profiles before or after --profile
    for a in [
        args(&["--profiles", t, "--profile", "hard"]),
        args(&["--profile", "custom-level", "--profiles", t]),
    ] {
        let (config, _) = tbp::parse_args(&a).unwrap();
        assert_eq!(config.profile, hard, "{a:?}");
        assert_eq!(config.profiles.get("max"), Profiles::builtin().get("max"));
    }
    // a multi-level file given as one profile
    let err = tbp::parse_args(&args(&["--profile", t])).unwrap_err();
    assert!(err.contains("holds several levels"), "{err}");
    // the workspace's profile.json is the default table (the shipped file equals the built-in levels)
    let (config, _) = tbp::parse_args(&args(&["--profile", "hard"])).unwrap();
    assert_eq!(config.profile, *Profiles::builtin().get("hard").unwrap());
    // invalid levels are refused, whichever way they come
    let mut bad = hard;
    bad.pps = 0.0;
    std::fs::write(&table, json!({"hard": bad}).to_string()).unwrap();
    let err = tbp::parse_args(&args(&["--profiles", t])).unwrap_err();
    assert!(err.contains("hard.pps"), "{err}");
    let one = dir.join("one.json");
    std::fs::write(&one, json!(bad).to_string()).unwrap();
    let err = tbp::parse_args(&args(&["--profile", one.to_str().unwrap()])).unwrap_err();
    assert!(err.contains("pps"), "{err}");
    // a level is node-bound or time-bound: both positive is refused in one line naming the level and both fields
    let mut both = hard;
    both.think_ms = 100;
    std::fs::write(&table, json!({"hard": both}).to_string()).unwrap();
    let err = tbp::parse_args(&args(&["--profiles", t])).unwrap_err();
    assert!(
        err.contains(
            "hard.nodes and think_ms: 321 and 100, but exactly one of the two must be positive"
        ) && !err.contains('\n'),
        "{err}"
    );
    std::fs::write(&one, json!(both).to_string()).unwrap();
    let err = tbp::parse_args(&args(&["--profile", one.to_str().unwrap()])).unwrap_err();
    assert!(err.contains("nodes and think_ms: 321 and 100"), "{err}");
    // bench reads the same table
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_bench"))
        .args(["solo", "--profiles", t])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("hard.nodes and think_ms: 321 and 100"),
        "{err}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The level table and the weight sets come from the project root's profile.json and weights.json: `--root`, by
/// default the project around the current directory (a Cargo.toml with `[workspace]`). A level or a weight changed
/// there is what tbp and bench play.
#[test]
fn the_root_s_profile_and_weights_are_the_defaults() {
    let dir = scratch("root");
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    let mut hard = *Profiles::builtin().get("hard").unwrap();
    hard.nodes = 321;
    std::fs::write(
        dir.join("profile.json"),
        json!({ "hard": hard }).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join("weights.json"),
        json!({"default": {"height": 0.125}}).to_string(),
    )
    .unwrap();
    let root = dir.to_str().unwrap();
    let (config, _) = tbp::parse_args(&args(&["--root", root, "--profile", "hard"])).unwrap();
    assert_eq!(config.profile, hard);
    assert_eq!(config.weights.get("custom").height, 0.125);
    let out = Command::new(env!("CARGO_BIN_EXE_bench"))
        .current_dir(&dir)
        .args([
            "duel",
            "--a",
            "level=hard",
            "--games",
            "1",
            "--max-pieces",
            "1",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("A=[level=hard] (nodes 321,"),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Configuration files are JSON objects with finite numbers, as in the arena (`bot_config`): the array form serde
/// also reads a struct from, and a number past the f32 range (read as infinity), are refused on one line naming the
/// file and the value's path.
#[test]
fn configuration_files_are_objects_with_finite_numbers() {
    let dir = scratch("formats");
    let file = |name: &str, v: Value| {
        let p = dir.join(name);
        std::fs::write(&p, v.to_string()).unwrap();
        p.to_str().unwrap().to_string()
    };
    let all: Vec<f32> = (0..tb_bot::Weights::fields().len())
        .map(|i| tb_bot::Weights::default().get(i))
        .collect();
    for (flag, path, msg) in [
        (
            "--weights",
            file("short.json", json!({"default": [1, 2, 3]})),
            "default: invalid type: sequence, expected an object",
        ),
        (
            "--weights",
            file("whole.json", json!({ "default": all })),
            "default: invalid type: sequence, expected an object",
        ),
        (
            "--weights",
            file("huge.json", json!({"default": {"height": 1e300}})),
            "default.height: inf is not a finite number",
        ),
        (
            "--profiles",
            file("level.json", json!({"hard": [300]})),
            "hard: invalid",
        ),
        ("--profile", file("one.json", json!([300])), "invalid"),
    ] {
        let err = tbp::parse_args(&args(&[flag, &path])).unwrap_err();
        assert!(
            err.starts_with(&path) && err.contains(msg) && !err.contains('\n'),
            "{flag} {path}: {err}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Without flags tbp plays the workspace's weights.json, whatever sets it holds (a re-tune adds or replaces members;
/// that a root's file is read rather than the built-in seed is checked on a constructed root above).
#[test]
fn the_workspace_weights_are_the_default() {
    let (config, _) = tbp::parse_args(&[]).unwrap();
    let shipped: WeightSets = serde_json::from_str(
        &std::fs::read_to_string(tb_cli::workspace().join("weights.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(config.weights, shipped);
}

/// README "Evaluation weights": a set may leave keys out (they keep the seed value, so `score` stays 0 = off
/// outside `blitz`); a key the bot does not know refuses the whole file, naming the key.
#[test]
fn a_weight_set_may_leave_keys_out_but_not_name_unknown_ones() {
    let dir = scratch("weights");
    let file = |name: &str, text: &str| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_str().unwrap().to_string()
    };
    let partial = file(
        "partial.json",
        r#"{"default": {"holes": -3.0}, "blitz": {"score": 2.0}}"#,
    );
    let (config, _) = tbp::parse_args(&["--weights".into(), partial]).unwrap();
    let seed = tb_bot::Weights::default();
    let tl = config.weights.get("tetra-league-s2");
    assert_eq!(tl.holes, -3.0);
    assert_eq!(tl.score, 0.0);
    assert_eq!(
        tb_bot::Weights {
            holes: seed.holes,
            ..tl
        },
        seed
    );
    let blitz = config.weights.get("blitz");
    assert_eq!((blitz.score, blitz.holes), (2.0, seed.holes));
    for text in [
        r#"{"default": {"holes": -3.0, "nope": 1.0}}"#,
        r#"{"blitz": {"scores": 1.0}}"#,
    ] {
        let bad = file("bad.json", text);
        let err = tb_cli::load_weights(&dir, Some(std::path::Path::new(&bad))).unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
        let Err(err) = tbp::parse_args(&["--weights".into(), bad]) else {
            panic!("tbp accepted an unknown weight key");
        };
        assert!(err.contains("unknown field"), "{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
