//! The bot as a TBP program (protocol and extensions: `tb_bot::tbp`).
//!
//! `tbp [--preset <name> | --rules <file>] [--profile <name|file>] [--profiles <file>] [--weights <file>]
//! [--root <dir>] [--ws <port>]`
//! - default: line-delimited JSON over stdin/stdout (the `info` message first; exits on `quit` or end of input; a
//!   line that is not UTF-8 is answered with `error`);
//! - `--ws <port>`: a WebSocket server on 127.0.0.1:<port> (0 = any free port; the address goes to stderr), one
//!   session per connection, one JSON message per text or binary frame; browser pages may connect only from this
//!   machine (`Origin` http(s)://localhost, 127.0.0.1 or [::1], any port), other origins get 403;
//! - `--preset` / `--rules`: the ruleset a `rules` message without `"ruleset"` selects (default: custom);
//! - `--profile`: a level name or a file holding one profile object (default: `max`);
//! - `--profiles`: the level table, a `profile.json`-style file (default: the root's `profile.json`, if present);
//!   its levels replace or extend the built-in ones;
//! - `--weights`: a `weights.json`-style file (default: the root's `weights.json`, if present, else the built-in seed
//!   weights); a game uses the set named like its ruleset, else `default` (the hand-set seed under a mod of
//!   `tb_bot::weights::SEED_MODS`: `WeightSets::for_rules`);
//! - `--root`: the project root (default: the project around the current directory, else the workspace this binary
//!   was built from: `tb_cli::default_root`).
//!
//! Files are read as the arena reads them: JSON objects (not the array form of a struct), finite numbers.
//!
//! Each message may think for the profile's `think_ms` (time-bound profiles, `nodes = 0`).

use std::io::{BufRead, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tb_bot::tbp::{Config, Session};
use tb_bot::Profiles;
use tb_engine::presets;
use tb_engine::RuleConfig;
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::http::StatusCode;
use tungstenite::Message;

const USAGE: &str =
    "usage: tbp [--preset <name> | --rules <file>] [--profile <name|file>] [--profiles <file>] \
                     [--weights <file>] [--root <dir>] [--ws <port>]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    let (config, ws) = match parse_args(&args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("tbp: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    match ws {
        None => stdio(config),
        Some(port) => {
            let listener = match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("tbp: cannot listen on 127.0.0.1:{port}: {e}");
                    std::process::exit(1);
                }
            };
            match listener.local_addr() {
                Ok(a) => eprintln!("tbp: TBP over WebSocket at ws://{a}"),
                Err(e) => eprintln!("tbp: listening (address unknown: {e})"),
            }
            serve_ws(listener, config);
        }
    }
}

/// The session configuration and the WebSocket port, if any.
pub fn parse_args(args: &[String]) -> Result<(Config, Option<u16>), String> {
    let (mut preset, mut rules_file, mut level, mut profiles_file, mut weights_file, mut port) =
        (None, None, None, None, None, None);
    let mut root = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let slot = match flag.as_str() {
            "--preset" => &mut preset,
            "--rules" => &mut rules_file,
            "--profile" => &mut level,
            "--profiles" => &mut profiles_file,
            "--weights" => &mut weights_file,
            "--ws" => &mut port,
            "--root" => &mut root,
            f if f.starts_with('-') => return Err(format!("unknown option {f}")),
            f => return Err(format!("unexpected argument {f:?}")),
        };
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if slot.replace(value.as_str()).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    let rules = match (preset, rules_file) {
        (Some(_), Some(_)) => return Err("give one of --preset and --rules".into()),
        (Some(name), None) => presets::preset(name).ok_or_else(|| {
            format!(
                "unknown preset {name:?} (known: {})",
                presets::preset_names().join(", ")
            )
        })?,
        (None, Some(file)) => {
            let rules = tb_cli::read_rules(Path::new(file))?;
            rules
                .validate()
                .map_err(|p| format!("{file}: {}", p.join("; ")))?;
            rules
        }
        (None, None) => RuleConfig::default(),
    };
    let root = root.map_or_else(tb_cli::default_root, PathBuf::from);
    let profiles = tb_cli::load_profiles(&root, profiles_file.map(Path::new))?;
    let level = level.unwrap_or("max");
    let profile = match profiles.get(level) {
        Some(p) => *p,
        None if Path::new(level).is_file() => {
            tb_cli::read_profile(Path::new(level)).map_err(|e| {
                let several = std::fs::read_to_string(level)
                    .is_ok_and(|text| serde_json::from_str::<Profiles>(&text).is_ok());
                if several {
                    format!(
                        "{level} holds several levels: use --profiles {level} --profile <level>"
                    )
                } else {
                    e
                }
            })?
        }
        None => {
            return Err(format!(
                "--profile {level:?} is neither a level ({}) nor a file",
                profiles.0.keys().cloned().collect::<Vec<_>>().join(", ")
            ))
        }
    };
    let ws = match port {
        Some(p) => Some(p.parse().map_err(|_| format!("--ws {p:?} is not a port"))?),
        None => None,
    };
    let config = Config {
        rules,
        profile,
        profiles,
        weights: tb_cli::load_weights(&root, weights_file.map(Path::new))?,
        seed: 0,
    };
    Ok((config, ws))
}

/// One message through the session, thinking at most the profile's `think_ms`.
fn handle(session: &mut Session, msg: &[u8]) -> Vec<String> {
    let think = Duration::from_millis(session.profile().think_ms as u64);
    let t0 = Instant::now();
    session.handle_bytes(msg, &mut || t0.elapsed() >= think)
}

fn stdio(config: Config) {
    let mut session = Session::new(config);
    let mut out = std::io::stdout().lock();
    let mut emit = |lines: &[String]| -> std::io::Result<()> {
        for l in lines {
            writeln!(out, "{l}")?;
        }
        out.flush()
    };
    if emit(&[Session::info()]).is_err() {
        return;
    }
    let mut input = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                eprintln!("tbp: stdin: {e}");
                break;
            }
        }
        let msg = line.trim_ascii();
        if msg.is_empty() {
            continue;
        }
        if emit(&handle(&mut session, msg)).is_err() || session.quit_requested() {
            break;
        }
    }
}

/// Accepts WebSocket connections forever, one thread and one session each.
pub fn serve_ws(listener: TcpListener, config: Config) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let config = config.clone();
        std::thread::spawn(move || {
            if let Err(e) = ws_session(stream, config) {
                eprintln!("tbp: connection closed: {e}");
            }
        });
    }
}

fn ws_session(stream: TcpStream, config: Config) -> Result<(), String> {
    let mut ws =
        tungstenite::accept_hdr(stream, local_only).map_err(|e| format!("handshake: {e}"))?;
    let mut session = Session::new(config);
    ws.send(Message::text(Session::info()))
        .map_err(|e| e.to_string())?;
    loop {
        let replies = match ws.read() {
            Ok(Message::Text(text)) => handle(&mut session, text.as_bytes()),
            Ok(Message::Binary(bytes)) => handle(&mut session, &bytes),
            Ok(_) => continue,
            Err(tungstenite::Error::ConnectionClosed) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        for reply in replies {
            ws.send(Message::text(reply)).map_err(|e| e.to_string())?;
        }
        if session.quit_requested() {
            // Our close frame; the read loop sees the peer's answer and ends.
            ws.close(None).map_err(|e| e.to_string())?;
        }
    }
}

/// Handshake check: no `Origin` (not a browser) or a page served from this machine; otherwise 403, so that no web
/// site can drive the bot through the visitor's browser.
fn local_only(req: &Request, resp: Response) -> Result<Response, ErrorResponse> {
    match req.headers().get("origin").map(|o| o.to_str()) {
        None => Ok(resp),
        Some(Ok(origin)) if local_origin(origin) => Ok(resp),
        Some(_) => {
            let mut refusal =
                ErrorResponse::new(Some("cross-origin connections are refused".into()));
            *refusal.status_mut() = StatusCode::FORBIDDEN;
            Err(refusal)
        }
    }
}

/// `http(s)://` + localhost, 127.0.0.1 or [::1] + an optional port.
fn local_origin(origin: &str) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let (host, port) = match rest.strip_prefix("[::1]") {
        Some(port) => ("[::1]", port),
        None => rest.split_at(rest.find(':').unwrap_or(rest.len())),
    };
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
        && (port.is_empty()
            || port
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
}
