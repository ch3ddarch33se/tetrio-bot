//! The arena's static file server on an ephemeral port over a temporary project: MIME types, HEAD, 404, 405, the
//! root JSON files, directory traversal (plain and encoded), the project-root search and the wasm build step.

#[allow(dead_code)]
#[path = "../src/bin/arena.rs"]
mod arena;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};

/// A fresh empty directory under cargo's per-target temporary directory.
fn temp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

/// A project with an arena, the three root JSON files and a file outside the arena that must stay private.
fn project(name: &str) -> PathBuf {
    let root = temp_dir(name);
    write(&root, "Cargo.toml", b"[workspace]\nmembers = []\n");
    write(&root, "secret.txt", b"SECRET");
    write(&root, "weights.json", b"{\"default\": {}}");
    write(&root, "profile.json", b"{}");
    write(&root, "controls.json", b"{\"keys\": {}}");
    write(&root, "arena/index.html", b"<!doctype html>index");
    write(&root, "arena/app.js", b"export {};");
    write(&root, "arena/worker.mjs", b"export {};");
    write(&root, "arena/style.css", b"body{}");
    write(&root, "arena/tb.wasm", b"\0asm\x01\0\0\0");
    write(&root, "arena/icon.svg", b"<svg/>");
    write(&root, "arena/logo.png", b"\x89PNG");
    write(&root, "arena/data/table.json", b"[1]");
    write(&root, "arena/data/blob.bin", b"\x01\x02");
    write(&root, "arena/sub/index.html", b"sub index");
    write(&root, "arena/with space.css", b"a{}");
    root
}

fn start(root: PathBuf) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || arena::serve(listener, root));
    addr
}

struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Sends a request and reads the whole response (the server closes the connection).
fn request(addr: SocketAddr, method: &str, target: &str) -> Response {
    raw_request(
        addr,
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes(),
    )
}

fn raw_request(addr: SocketAddr, request: &[u8]) -> Response {
    let mut s = TcpStream::connect(addr).unwrap();
    s.write_all(request).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|l| {
            let (n, v) = l.split_once(": ").unwrap();
            (n.to_string(), v.to_string())
        })
        .collect();
    Response {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

#[test]
fn serves_files_with_their_types() {
    let root = project("arena-files");
    let addr = start(root.clone());
    for (target, file, ty) in [
        ("/", "arena/index.html", "text/html"),
        ("/index.html", "arena/index.html", "text/html"),
        ("/app.js", "arena/app.js", "text/javascript"),
        ("/worker.mjs", "arena/worker.mjs", "text/javascript"),
        ("/style.css", "arena/style.css", "text/css"),
        ("/tb.wasm", "arena/tb.wasm", "application/wasm"),
        ("/icon.svg", "arena/icon.svg", "image/svg+xml"),
        ("/logo.png", "arena/logo.png", "image/png"),
        (
            "/data/table.json",
            "arena/data/table.json",
            "application/json",
        ),
        (
            "/data/blob.bin",
            "arena/data/blob.bin",
            "application/octet-stream",
        ),
        ("/sub/", "arena/sub/index.html", "text/html"),
        ("/sub", "arena/sub/index.html", "text/html"),
        (
            "/with%20space.css?v=3#top",
            "arena/with space.css",
            "text/css",
        ),
        ("/weights.json", "weights.json", "application/json"),
        ("/profile.json", "profile.json", "application/json"),
        ("/controls.json", "controls.json", "application/json"),
    ] {
        let r = request(addr, "GET", target);
        let data = std::fs::read(root.join(file)).unwrap();
        assert_eq!(r.status, 200, "{target}");
        assert_eq!(r.header("Content-Type"), Some(ty), "{target}");
        assert_eq!(
            r.header("Content-Length"),
            Some(data.len().to_string().as_str())
        );
        assert_eq!(r.header("Cache-Control"), Some("no-store"), "{target}");
        assert_eq!(r.body, data, "{target}");
    }
}

#[test]
fn head_404_405_and_bad_requests() {
    let addr = start(project("arena-methods"));
    let r = request(addr, "HEAD", "/tb.wasm");
    assert_eq!(r.status, 200);
    assert_eq!(r.header("Content-Type"), Some("application/wasm"));
    assert_eq!(r.header("Content-Length"), Some("8"));
    assert!(r.body.is_empty());
    for target in [
        "/missing.js",
        "/data/missing.json",
        "/data",
        "/arena/index.html",
    ] {
        let r = request(addr, "GET", target);
        assert_eq!(r.status, 404, "{target}");
        assert_eq!(r.header("Cache-Control"), Some("no-store"));
    }
    assert!(request(addr, "HEAD", "/missing").body.is_empty());
    for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
        let r = request(addr, method, "/index.html");
        assert_eq!(r.status, 405, "{method}");
        assert_eq!(r.header("Allow"), Some("GET, HEAD"));
    }
    assert_eq!(request(addr, "GET", "/%zz").status, 400);
    assert_eq!(request(addr, "GET", "/%ff%fe").status, 400);
    assert_eq!(request(addr, "GET", "index.html").status, 400);
}

#[test]
fn lf_line_ends_and_absolute_targets() {
    let root = project("arena-forms");
    let addr = start(root.clone());
    let app = std::fs::read(root.join("arena/app.js")).unwrap();
    // src: RFC 9112 §2.2 (a bare LF may end a line), §3.2.2 (absolute-form targets must be accepted)
    let r = raw_request(addr, b"GET /app.js HTTP/1.1\nHost: localhost\n\n");
    assert_eq!((r.status, &r.body), (200, &app));
    for target in [
        "http://127.0.0.1/app.js",
        "http://localhost:8080/app.js?x=1",
    ] {
        let r = request(addr, "GET", target);
        assert_eq!((r.status, &r.body), (200, &app), "{target}");
    }
    assert_eq!(request(addr, "GET", "http://localhost").status, 200);
    assert_eq!(request(addr, "GET", "ftp://localhost/app.js").status, 400);
}

#[test]
fn slow_clients_are_bounded() {
    let addr = start(project("arena-slow"));
    // A request head that trickles in is cut off after its deadline (408), however often bytes arrive.
    let mut slow = TcpStream::connect(addr).unwrap();
    slow.write_all(b"GET / HT").unwrap();
    let t0 = std::time::Instant::now();
    let mut raw = Vec::new();
    let reader = {
        let mut s = slow.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = s.read_to_end(&mut raw);
            raw
        })
    };
    while !reader.is_finished() && t0.elapsed().as_secs() < 30 {
        let _ = slow.write_all(b"T");
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let raw = reader.join().unwrap();
    assert!(t0.elapsed().as_secs() < 15, "{:?}", t0.elapsed());
    assert!(
        raw.starts_with(b"HTTP/1.1 408"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    // The connection limit, on a server of its own: a client still lingering after its answer (the slow one above,
    // for up to a second) holds a slot until it lets go, so on the first server the count would race with it.
    // Idle connections beyond the limit are refused at once (503), in accept order: the first MAX_CONNECTIONS hold
    // the slots, every later one is answered 503 by the accept loop. Once those answers are in, all idle connections
    // have been accepted, so a request now is refused too, unless an idle slot timed out before it was accepted
    // (HEAD_DEADLINE after its accept, so not before t0 + HEAD_DEADLINE: checked, not assumed).
    let addr = start(project("arena-slow-limit"));
    let n = arena::MAX_CONNECTIONS + 16;
    let t0 = std::time::Instant::now();
    let mut idle: Vec<TcpStream> = (0..n).map(|_| TcpStream::connect(addr).unwrap()).collect();
    let answer = |s: &mut TcpStream| {
        s.set_read_timeout(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let mut raw = Vec::new();
        let _ = s.read_to_end(&mut raw);
        String::from_utf8_lossy(&raw).into_owned()
    };
    for (i, s) in idle.iter_mut().enumerate().skip(arena::MAX_CONNECTIONS) {
        let r = answer(s);
        assert!(r.starts_with("HTTP/1.1 503"), "connection {i}: {r}");
    }
    let r = request(addr, "GET", "/");
    let elapsed = t0.elapsed();
    assert!(
        elapsed < arena::HEAD_DEADLINE,
        "the test stalled for {elapsed:?}: idle slots may have timed out, nothing is proven"
    );
    assert_eq!(r.status, 503);
    // The slots are held, not lost: every idle connection is cut off at its deadline (408), and then the server
    // serves again.
    for (i, s) in idle.iter_mut().enumerate().take(arena::MAX_CONNECTIONS) {
        let mut probe = [0u8; 1];
        s.set_nonblocking(true).unwrap();
        if t0.elapsed() < arena::HEAD_DEADLINE {
            assert!(
                s.peek(&mut probe).is_err(),
                "connection {i} was answered early"
            );
        }
        s.set_nonblocking(false).unwrap();
        let r = answer(s);
        assert!(r.starts_with("HTTP/1.1 408"), "connection {i}: {r}");
    }
    drop(idle);
    let t1 = std::time::Instant::now();
    while request(addr, "GET", "/").status != 200 {
        assert!(t1.elapsed().as_secs() < 10, "the slots were not released");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn no_directory_traversal() {
    let root = project("arena-traversal");
    // A symbolic link inside the arena that points outside it.
    std::os::unix::fs::symlink(root.join("secret.txt"), root.join("arena/link.txt")).unwrap();
    // A root file that is a symbolic link out of the project.
    let outside = temp_dir("arena-traversal-outside");
    write(&outside, "profile.json", b"SECRET");
    std::fs::remove_file(root.join("profile.json")).unwrap();
    std::os::unix::fs::symlink(outside.join("profile.json"), root.join("profile.json")).unwrap();
    let addr = start(root);
    for target in [
        "/../secret.txt",
        "/../../secret.txt",
        "/sub/../../secret.txt",
        "/%2e%2e/secret.txt",
        "/%2E%2E%2Fsecret.txt",
        "/sub/..%2f..%2fsecret.txt",
        "/%2e%2e%5csecret.txt",
        "/..\\secret.txt",
        "/.%2e/secret.txt",
        "/./index.html",
        "/secret.txt",
        "/Cargo.toml",
        "/link.txt",
        "/secret.txt%00.html",
        "//secret.txt",
        "/profile.json",
    ] {
        let r = request(addr, "GET", target);
        assert!(r.status == 400 || r.status == 404, "{target}: {}", r.status);
        assert!(!r.body.windows(6).any(|w| w == b"SECRET"), "{target}");
    }
}

#[test]
fn finds_the_workspace_root() {
    let dir = temp_dir("arena-root-search");
    write(
        &dir,
        "Cargo.toml",
        b"[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(&dir, "crates/a/Cargo.toml", b"[package]\nname = \"a\"\n");
    let deep = dir.join("crates/a/src/bin");
    std::fs::create_dir_all(&deep).unwrap();
    assert_eq!(arena::find_root(&deep), Some(dir.clone()));
    assert_eq!(arena::find_root(&dir), Some(dir));
}

#[test]
fn builds_a_missing_wasm_module() {
    let root = temp_dir("arena-build-ok");
    write(&root, "arena/build.sh", b"printf 'built' > arena/tb.wasm\n");
    assert_eq!(arena::ensure_wasm(&root), Ok(()));
    assert_eq!(std::fs::read(root.join("arena/tb.wasm")).unwrap(), b"built");
    // Present: the script is not run again.
    write(&root, "arena/build.sh", b"exit 1\n");
    assert_eq!(arena::ensure_wasm(&root), Ok(()));

    let root = temp_dir("arena-build-fails");
    write(&root, "arena/build.sh", b"exit 3\n");
    let e = arena::ensure_wasm(&root).unwrap_err();
    assert!(
        e.contains("arena/build.sh failed") && e.contains('3'),
        "{e}"
    );

    let root = temp_dir("arena-build-nothing");
    write(&root, "arena/build.sh", b"true\n");
    let e = arena::ensure_wasm(&root).unwrap_err();
    assert!(e.contains("did not produce"), "{e}");

    // No script: serve anyway (with a warning).
    let root = temp_dir("arena-build-none");
    std::fs::create_dir_all(root.join("arena")).unwrap();
    assert_eq!(arena::ensure_wasm(&root), Ok(()));
}

/// Sets a file's modification time to `secs` seconds after the epoch.
fn touch(path: &Path, secs: u64) {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

#[test]
fn rebuilds_a_wasm_module_older_than_its_sources() {
    let root = temp_dir("arena-build-stale");
    write(&root, "arena/build.sh", b"printf 'new' > arena/tb.wasm\n");
    write(&root, "arena/tb.wasm", b"old");
    write(&root, "crates/engine/src/lib.rs", b"// engine");
    write(&root, "crates/cli/src/main.rs", b"// not an input");
    touch(&root.join("crates/engine/src/lib.rs"), 1_000);
    touch(&root.join("crates/cli/src/main.rs"), 9_000);
    touch(&root.join("arena/tb.wasm"), 2_000);
    // Newer than every input: kept (a newer file elsewhere does not count).
    assert_eq!(arena::ensure_wasm(&root), Ok(()));
    assert_eq!(std::fs::read(root.join("arena/tb.wasm")).unwrap(), b"old");
    // A source edited after the build: rebuilt.
    touch(&root.join("crates/engine/src/lib.rs"), 3_000);
    assert_eq!(arena::ensure_wasm(&root), Ok(()));
    assert_eq!(std::fs::read(root.join("arena/tb.wasm")).unwrap(), b"new");
    // Stale and the build fails: an error, not the old module.
    touch(&root.join("arena/tb.wasm"), 2_000);
    write(&root, "arena/build.sh", b"exit 4\n");
    let e = arena::ensure_wasm(&root).unwrap_err();
    assert!(e.contains("arena/build.sh failed"), "{e}");
}

#[test]
fn without_root_falls_back_to_the_workspace_it_was_built_from() {
    let built = temp_dir("arena-root-built");
    write(&built, "Cargo.toml", b"[workspace]\n");
    write(&built, "arena/index.html", b"x");
    write(&built, "crates/cli/Cargo.toml", b"[package]\n");
    let crate_dir = built.join("crates/cli");
    // Outside any workspace (cargo's temporary directory is inside this workspace: use the system's).
    let outside =
        std::env::temp_dir().join(format!("tb-arena-root-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).unwrap();
    if arena::find_root(&outside).is_none() {
        assert_eq!(
            arena::default_root(&outside, &crate_dir),
            Some(built.clone())
        );
    }
    let _ = std::fs::remove_dir_all(&outside);
    // Inside another workspace without an arena: the built one too.
    let other = temp_dir("arena-root-other");
    write(&other, "Cargo.toml", b"[workspace]\n");
    assert_eq!(arena::default_root(&other, &crate_dir), Some(built.clone()));
    // Inside a workspace with an arena: that one.
    let mine = temp_dir("arena-root-mine");
    write(&mine, "Cargo.toml", b"[workspace]\n");
    write(&mine, "arena/index.html", b"x");
    std::fs::create_dir_all(mine.join("sub dir")).unwrap();
    assert_eq!(
        arena::default_root(&mine.join("sub dir"), &crate_dir),
        Some(mine)
    );
}

#[test]
fn binary_prints_its_url() {
    let root = project("arena-binary");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_arena"))
        .args(["--root", root.to_str().unwrap(), "--port", "0"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut line = Vec::new();
    let mut byte = [0u8];
    while out.read(&mut byte).unwrap() == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    let line = String::from_utf8(line).unwrap();
    let url = line
        .strip_prefix("arena: http://")
        .and_then(|r| r.split('/').next())
        .unwrap_or_else(|| panic!("{line}"));
    let addr: SocketAddr = url.parse().unwrap();
    assert!(addr.ip().is_loopback());
    assert_eq!(request(addr, "GET", "/").status, 200);
    child.kill().unwrap();
    child.wait().unwrap();
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_arena"))
        .args(["--port", "x"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}

/// One-line errors and a non-zero exit, never a server: unknown flags (whatever follows them), stray words, and a
/// root without `arena/index.html`.
#[test]
fn binary_refuses_bad_arguments_and_roots() {
    let empty = std::env::temp_dir().join(format!("tb arena empty {}", std::process::id()));
    std::fs::create_dir_all(empty.join("arena")).unwrap();
    for (args, msg) in [
        (vec!["--bogus"], "arena: unknown option --bogus".to_string()),
        (vec!["--bogus", "x"], "arena: unknown option --bogus".to_string()),
        (vec!["extra"], "arena: unexpected argument \"extra\"".to_string()),
        (
            vec!["--root", empty.to_str().unwrap(), "--port", "0"],
            format!(
                "arena: {} is missing: --root must be the project directory (the one holding arena/)",
                empty.join("arena").join("index.html").display()
            ),
        ),
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_arena"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(err.lines().next(), Some(msg.as_str()), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    std::fs::remove_dir_all(&empty).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_arena"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: arena"));
}
