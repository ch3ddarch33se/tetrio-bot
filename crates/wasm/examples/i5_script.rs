//! Writes the scripted Quick Play game in which the zenith bag deals the five-cell I5 (`tests/script`:
//! `play_i5_game`) as JSON for the Playwright test that draws it: `{"match_new": <request>, "ticks": [<match_tick
//! request>, …], "marks": {seat, queue, hold, falling, locked}}`. Mark `m` is the index of the tick after which the
//! I5 is first in the seat's queue, in hold, falling again and locked. The file is the only argument.
//!
//! `cargo run -p tb-wasm --example i5_script -- <out.json>`

#[path = "../tests/script/mod.rs"]
mod script;

use serde_json::Value;

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: i5_script <out.json>");
    let (r, marks) = script::play_i5_game();
    let (rules, seed, styles) = script::i5_game();
    let parse = |s: String| serde_json::from_str::<Value>(&s).expect("a request is JSON");
    let out = serde_json::json!({
        "match_new": parse(script::match_new_request(&rules, seed, styles.len())),
        "ticks": r.keys.iter().map(|k| parse(script::tick_request(k))).collect::<Vec<_>>(),
        "marks": marks,
    });
    if let Some(dir) = std::path::Path::new(&path).parent() {
        std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    }
    std::fs::write(&path, out.to_string()).unwrap_or_else(|e| panic!("{path}: {e}"));
}
