//! Static file server for the browser arena. std::net only.
//!
//! `arena [--root <dir>] [--host <addr>] [--port <n>]`
//! - serves `<root>/arena/**` (`/` = `arena/index.html`, a directory = its `index.html`) plus `/weights.json`,
//!   `/profile.json` and `/controls.json` from `<root>`; GET and HEAD only; `Cache-Control: no-store`;
//! - `<root>` = the nearest ancestor of the current directory whose `Cargo.toml` has a `[workspace]` table and that
//!   has an `arena/` directory, else the workspace this binary was built from (so `cargo run --manifest-path …`
//!   works from anywhere);
//! - stops with an error when `<root>/arena/index.html` is missing;
//! - binds 127.0.0.1:8080 by default (`--port 0` = any free port) and prints the URL;
//! - one request per connection, at most `MAX_CONNECTIONS` at a time (503 beyond; a connection holds its slot
//!   from its accept until the server lets go of it, up to a second after its answer while the client still
//!   sends), the request head within `HEAD_DEADLINE` (408), the whole response within `RESPONSE_DEADLINE`; files
//!   are streamed;
//! - if `arena/tb.wasm` is missing, or older than a source it is built from (`WASM_INPUTS`), and `arena/build.sh`
//!   exists, runs `sh arena/build.sh` in `<root>` first and stops with an error if that fails.

use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: arena [--root <dir>] [--host <addr>] [--port <n>]";

/// Files served from the project root rather than `arena/`.
const ROOT_FILES: [&str; 3] = ["weights.json", "profile.json", "controls.json"];

/// What `arena/tb.wasm` is built from (relative to the root; directories are searched recursively).
const WASM_INPUTS: [&str; 5] = [
    "Cargo.toml",
    "Cargo.lock",
    "crates/wasm",
    "crates/engine",
    "crates/bot",
];

/// Longest request head read (request line and headers).
const MAX_HEAD: usize = 16 * 1024;
/// Connections served at once; more are answered 503 and closed.
pub const MAX_CONNECTIONS: usize = 64;
/// Time a client has to send its whole request head.
pub const HEAD_DEADLINE: Duration = Duration::from_secs(5);
/// Time a client has to take the whole response (each write also times out after this).
const RESPONSE_DEADLINE: Duration = Duration::from_secs(60);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return;
    }
    if let Err(e) = run(&args) {
        eprintln!("arena: {e}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let (mut root, mut host, mut port) = (None, "127.0.0.1".to_string(), 8080u16);
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        if !matches!(flag.as_str(), "--root" | "--host" | "--port") {
            return Err(if flag.starts_with('-') {
                format!("unknown option {flag}\n{USAGE}")
            } else {
                format!("unexpected argument {flag:?}\n{USAGE}")
            });
        }
        let value = it
            .next()
            .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))?;
        match flag.as_str() {
            "--root" => root = Some(PathBuf::from(value)),
            "--host" => host = value.clone(),
            "--port" => {
                port = value
                    .parse()
                    .map_err(|_| format!("--port {value:?} is not a port"))?
            }
            _ => unreachable!("{flag} was matched above"),
        }
    }
    let root = match root {
        Some(r) => r,
        None => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            default_root(&cwd, Path::new(env!("CARGO_MANIFEST_DIR"))).ok_or_else(|| {
                format!(
                    "no Cargo.toml with [workspace] above {} (use --root)",
                    cwd.display()
                )
            })?
        }
    };
    if !root.join("arena").join("index.html").is_file() {
        return Err(format!(
            "{} is missing: --root must be the project directory (the one holding arena/)",
            root.join("arena").join("index.html").display()
        ));
    }
    ensure_wasm(&root)?;
    let listener = TcpListener::bind((host.as_str(), port))
        .map_err(|e| format!("cannot listen on {host}:{port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    println!(
        "arena: http://{addr}/ (serving {})",
        root.join("arena").display()
    );
    serve(listener, root);
    Ok(())
}

pub use tb_cli::find_root;

/// The root served without `--root`: the nearest workspace above `cwd` that has an arena, else the workspace above
/// `built_from` (the binary's own crate).
pub fn default_root(cwd: &Path, built_from: &Path) -> Option<PathBuf> {
    find_root(cwd)
        .filter(|r| r.join("arena").is_dir())
        .or_else(|| find_root(built_from))
}

/// The newest modification time of a file at or under `path` (None if there is none).
fn newest(path: &Path) -> Option<std::time::SystemTime> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return meta.modified().ok();
    }
    std::fs::read_dir(path)
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| newest(&e.path()))
        .max()
}

/// Builds `arena/tb.wasm` with `arena/build.sh` when the module is missing or older than one of `WASM_INPUTS`, and
/// the script exists.
pub fn ensure_wasm(root: &Path) -> Result<(), String> {
    let wasm = root.join("arena/tb.wasm");
    let script = root.join("arena/build.sh");
    let built = std::fs::metadata(&wasm).and_then(|m| m.modified()).ok();
    let sources = WASM_INPUTS
        .iter()
        .filter_map(|p| newest(&root.join(p)))
        .max();
    let why = match (built, sources) {
        (None, _) => "is missing",
        (Some(b), Some(s)) if s > b => "is older than its sources",
        _ => return Ok(()),
    };
    if !script.is_file() {
        eprintln!(
            "arena: warning: {} {why} and there is no arena/build.sh",
            wasm.display()
        );
        return Ok(());
    }
    eprintln!("arena: arena/tb.wasm {why}; running arena/build.sh");
    let status = Command::new("sh")
        .arg("arena/build.sh")
        .current_dir(root)
        .status()
        .map_err(|e| format!("cannot run arena/build.sh: {e}"))?;
    if !status.success() {
        return Err(format!(
            "arena/build.sh failed ({status}); arena/tb.wasm was not built"
        ));
    }
    if !wasm.is_file() {
        return Err("arena/build.sh succeeded but did not produce arena/tb.wasm".into());
    }
    Ok(())
}

/// Serves connections forever, one thread each (at most `MAX_CONNECTIONS`).
pub fn serve(listener: TcpListener, root: PathBuf) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = reply(&mut stream, 503, "text/plain", Body::Bytes(b"busy\n"), true);
            linger(stream, Duration::from_millis(50));
            continue;
        }
        let (root, open) = (root.clone(), Arc::clone(&open));
        std::thread::spawn(move || {
            // A client that goes away mid-response is not an error worth reporting.
            let _ = respond(&mut stream, &root);
            linger(stream, Duration::from_secs(1));
            open.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// A response body: bytes, or a file of known length streamed from disk.
enum Body<'a> {
    Bytes(&'a [u8]),
    File(File, u64),
}

/// Ends the response and reads what the client still sends for up to `wait` before closing, so that unread request
/// bytes do not turn the close into a reset that destroys the response.
fn linger(stream: TcpStream, wait: Duration) {
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(wait));
    let mut buf = [0u8; 4096];
    let mut left = MAX_HEAD;
    while left > 0 {
        match (&stream).read(&mut buf) {
            Ok(n) if n > 0 => left = left.saturating_sub(n),
            _ => break,
        }
    }
}

/// Reads one request and answers it (the caller closes the connection).
fn respond(stream: &mut TcpStream, root: &Path) -> std::io::Result<()> {
    let t0 = Instant::now();
    stream.set_write_timeout(Some(RESPONSE_DEADLINE))?;
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    // The head ends at the first empty line (CR LF or a bare LF).
    while !(head.windows(2).any(|w| w == b"\n\n") || head.windows(3).any(|w| w == b"\n\r\n")) {
        if head.len() > MAX_HEAD {
            let text = Body::Bytes(b"request head too large\n");
            return reply(stream, 431, "text/plain", text, true);
        }
        let left = HEAD_DEADLINE.saturating_sub(t0.elapsed());
        if left.is_zero() {
            return reply(stream, 408, "text/plain", Body::Bytes(b"timeout\n"), true);
        }
        stream.set_read_timeout(Some(left))?;
        let n = match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        };
        head.extend_from_slice(&buf[..n]);
    }
    let line = head.split(|&b| b == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
    let bad = |stream: &mut TcpStream| {
        reply(
            stream,
            400,
            "text/plain",
            Body::Bytes(b"bad request\n"),
            true,
        )
    };
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return bad(stream);
    };
    if !version.starts_with("HTTP/1.") {
        return bad(stream);
    }
    let body = method == "GET";
    if !body && method != "HEAD" {
        let text = Body::Bytes(b"method not allowed\n");
        return reply(stream, 405, "text/plain", text, true);
    }
    let file = match resolve(root, target) {
        Ok(f) => f,
        Err(code) => {
            let text: &[u8] = if code == 400 {
                b"bad request\n"
            } else {
                b"not found\n"
            };
            return reply(stream, code, "text/plain", Body::Bytes(text), body);
        }
    };
    match File::open(&file).and_then(|f| Ok((f.metadata()?.len(), f))) {
        Ok((len, f)) => reply(stream, 200, content_type(&file), Body::File(f, len), body),
        Err(_) => reply(stream, 404, "text/plain", Body::Bytes(b"not found\n"), body),
    }
}

/// The file a request target names, or the status to answer with (400 for malformed or traversing paths, 404 for
/// anything not found inside the served directories).
fn resolve(root: &Path, target: &str) -> Result<PathBuf, u16> {
    // src: RFC 9112 §3.2.2 (absolute-form: the path follows the authority)
    let target = match target.split_once("://") {
        Some(("http" | "https", rest)) => rest.find('/').map_or("/", |i| &rest[i..]),
        Some(_) => return Err(400),
        None => target,
    };
    let path = target.split(['?', '#']).next().unwrap_or_default();
    let path = percent_decode(path).ok_or(400u16)?;
    if !path.starts_with('/') || path.contains(['\\', '\0']) {
        return Err(400);
    }
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.iter().any(|s| *s == "." || *s == "..") {
        return Err(400);
    }
    let (base, file) = match segments[..] {
        [name] if ROOT_FILES.contains(&name) => (root.to_path_buf(), root.join(name)),
        _ => {
            let base = root.join("arena");
            let mut file = segments.iter().fold(base.clone(), |p, s| p.join(s));
            if file.is_dir() {
                file.push("index.html");
            }
            (base, file)
        }
    };
    // Symbolic links must not lead outside the served directory.
    let (Ok(real), Ok(base)) = (file.canonicalize(), base.canonicalize()) else {
        return Err(404);
    };
    if real.starts_with(&base) && real.is_file() {
        Ok(real)
    } else {
        Err(404)
    }
}

/// `%XX` decoding; None for a bad escape or a result that is not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("wasm") => "application/wasm",
        Some("js" | "mjs") => "text/javascript",
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

fn reply(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    data: Body,
    body: bool,
) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        431 => "Request Header Fields Too Large",
        _ => "Service Unavailable",
    };
    let allow = if code == 405 {
        "Allow: GET, HEAD\r\n"
    } else {
        ""
    };
    let len = match &data {
        Body::Bytes(b) => b.len() as u64,
        Body::File(_, n) => *n,
    };
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {len}\r\n\
         Cache-Control: no-store\r\n{allow}Connection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    if body {
        match data {
            Body::Bytes(b) => stream.write_all(b)?,
            Body::File(f, n) => {
                let t0 = Instant::now();
                let mut f = f.take(n);
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let k = f.read(&mut buf)?;
                    if k == 0 {
                        break;
                    }
                    if t0.elapsed() > RESPONSE_DEADLINE {
                        return Err(std::io::ErrorKind::TimedOut.into());
                    }
                    stream.write_all(&buf[..k])?;
                }
            }
        }
    }
    stream.flush()
}
