//! Runs the scripted request list (`tests/script`: every op, hostile requests, a 2-seat human versus game, the
//! panic path) through the native `Api` and writes `{"requests": [...], "responses": [...]}` (JSON strings, byte
//! for byte) to the file given as the only argument, or to stdout. `e2e/wasm-api.test.mjs` replays the requests
//! through `arena/tb.wasm` and expects identical responses.
//!
//! `cargo run -p tb-wasm --example api_script -- <out.json>`

#[path = "../tests/script/mod.rs"]
mod script;

fn main() {
    let requests = script::requests();
    let mut api = tb_wasm::Api::new();
    let responses: Vec<String> = requests.iter().map(|r| api.call(r.as_bytes())).collect();
    let out = serde_json::json!({"requests": requests, "responses": responses}).to_string();
    match std::env::args().nth(1) {
        Some(path) => std::fs::write(&path, out).unwrap_or_else(|e| panic!("{path}: {e}")),
        None => println!("{out}"),
    }
}
