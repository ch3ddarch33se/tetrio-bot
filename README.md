# Tetrio Bot

A TETR.IO-rules Tetris engine (Rust, bitboards, every rule in one JSON `RuleConfig`), a bot (beam search, TBP protocol),
a self-play SPSA tuner, a browser arena running the engine and the bot as WebAssembly, and `room/`, which plays TETR.IO
custom rooms with a TETR.IO bot account (`room/README.md`; tested against a local stand-in only). Every command runs
from the project root; its path may contain spaces. More: `NOTES.md` (rule sources and decisions, the bot's design, open
items), `BENCH.md` (measurements), `TUNING.md` (tuner method and results); every binary answers `--help`.

## Prerequisites

- Rust 1.94 or newer with the WebAssembly target: `rustup target add wasm32-unknown-unknown`.
- For the browser tests only: Node.js with npm, and Playwright's browsers (once per machine:
  `cd e2e && npm ci && npx playwright install chromium firefox webkit`).

## Build and test

```sh
cargo build --release --workspace          # engine, bot, CLI (bench, tbp, arena), tuner (tune)
sh arena/build.sh                          # arena/tb.wasm (the arena server also does this when it is stale)
cargo test --workspace                     # every Rust test (the real-replay test checks nothing without:)
TETRIO_REPLAY_DIR="/path/to/replays:/path/to/more" cargo test --workspace
TETRIO_REPLAY_DIR="/path/to/replays" cargo test -p tb-engine --test replay -- --nocapture   # replays only
```

`TETRIO_REPLAY_DIR` lists directories of real TETR.IO replays (`.ttr` / `.ttrm`, kept outside the project), separated
by `:`; without it the replay test checks nothing (its "skipped" line shows with `--nocapture`). With it the test
prints one verdict per player stream, then the summary line (`72 exact, 0 diverged, 2 skipped (26 files)` on the
reference set), and writes the same to `TETRIO_REPLAY_LOG` (default: a temp-dir file).

## Arena (browser)

```sh
cargo run --release -p tb-cli --bin arena                # then open http://127.0.0.1:8080/
cargo run --release -p tb-cli --bin arena -- --port 0    # any free port (the URL is printed)
cargo run --release --manifest-path "<project>/Cargo.toml" -p tb-cli --bin arena   # from another directory
```

Options: `--root <dir>` (the project directory to serve; it must hold `arena/index.html`), `--host <addr>`,
`--port <n>`. The server rebuilds a missing or stale `arena/tb.wasm` (`arena/build.sh`). The page is plain ES modules
with no build step and fetches nothing from the network; the engine and the bot run as WebAssembly (`crates/wasm`).
The test hook is `window.__arena` (header of `arena/js/main.js`).

Chromium, Firefox and Safari (WebKit). The page has four tabs; every mode plays any preset chosen under **Rules**,
with **Start**, **Pause** (or Esc), **Reset** (or R) and an optional **Seed** (used by the next Start or Reset).
**Turbo** runs bot-only games at full speed.

- **Solo**: Player = You or Bot. Pick a solo preset (`40l`, `blitz`, `zen`) or any other; set the bot's level,
  weight set and **PPS** (leftmost step: the level's own PPS, rightmost: as fast as it thinks).
- **Duel**: Bot A vs Bot B, each with its own level and weights, a common PPS and **First to** N wins; garbage
  meters, B2B / surge and kill-shot indicators are drawn on the boards.
- **FFA**: **Seats** 2–16 bots with the preset's multiplayer targeting (`royale` is the 8-player preset); tick
  **Play** to take seat 1 yourself and choose your **Targeting** (`manual`: click an opponent's board; until then
  your seat keeps its previous targeting, `even` at first).
- **Human vs bot**: you against one bot (level, weights, PPS).

Links can preset everything: `?mode=solo|duel|ffa|human&preset=<name>&bots=<2..16>&profile=<level>&pps=<0.5..30|max>`
`&nodes=<n>&seed=<n>&human=0|1&turbo=1&autostart=1&maxframes=<n>`; `profile`, `pps` and `nodes` apply to bot seats and
`human` defaults to 1 in Solo, e.g. `?mode=solo&human=0&preset=40l&profile=hard&pps=3&autostart=1` (a bot solo) or
`http://127.0.0.1:8080/?mode=ffa&bots=8&preset=royale&profile=hard&autostart=1`.

**Rules editor** (**Edit rules**): **Load preset** fills the form; edit fields in the form or the raw JSON;
**Import…** reads a `RuleConfig` JSON file, **Export** downloads one, **Import TETR.IO room config** converts a room's
`options` object. Errors from the engine appear next to their field and disable **Apply**.

**Controls** (`controls.json` at the project root, also editable in the **Controls** panel, which can load and export
the file): key codes are `KeyboardEvent.code` values, several per action; handling in frames (DAS, ARR, DCD) and SDF
as a gravity factor (41 = instant).

```json
{
  "keys": { "moveLeft": ["ArrowLeft"], "moveRight": ["ArrowRight"], "softDrop": ["ArrowDown"],
            "hardDrop": ["Space"], "rotateCW": ["ArrowUp", "KeyX"], "rotateCCW": ["ControlLeft", "KeyZ"],
            "rotate180": ["KeyA"], "hold": ["ShiftLeft", "KeyC"] },
  "handling": { "das": 10, "arr": 2, "sdf": 6, "dcd": 2, "safelock": true, "cancel": false, "may20g": true,
                "irs": "tap", "ihs": "tap" }
}
```

A missing `keys` object or a missing `handling` field takes these defaults; a `keys` object that is given must bind
all eight actions. Limits: DAS 1–20, ARR 0–5, SDF 5–41, DCD 0–20; `irs` / `ihs` are `off`, `tap` or `hold`. An invalid
file is reported in a banner, one line per error (`controls.json: handling.das: 30 is out of range (allowed: 1..=20)`),
and the defaults are used.

`profile.json` and `weights.json` are served the same way (invalid ones are reported and ignored).

## Difficulty: `profile.json`

Six levels, weakest first: `beginner` … `max`, then three training levels (the file holds the built-in values; edit a
level or add one). Fields: `pps` (at most 60), `nodes` (search budget per move), `think_ms` (think time per move),
`max_width` (0 = unlimited), `max_depth` (1–16), `diversity`, `eval_noise`, `temperature`, `misdrop`, `finesse_error`,
`spins` (off = no spin placements), `hold`, `kill_logic`, `speculate` (bag look-ahead, from 8 000 nodes or time-bound),
`human` (optional). Out-of-range values are refused, naming the field. A level is node-bound (`nodes` > 0, reproducible)
or time-bound (`nodes` 0, `think_ms` > 0), never both or neither (the arena shows such an error in a banner and plays
the built-in levels). `misdrop` is the chance per move of a random neighbouring legal placement instead of the chosen
one; `finesse_error` the chance of a redundant key pair, whose keys cost time before the next piece (TBP: `wasted`).
Without `human` PPS caps the pace, at least ⌈60 / PPS⌉ frames between locks (the arena's PPS stat is TETR.IO's).

`human` (`{"spread", "hesitation", "pressure", "drift"}`) plays like a person: each piece takes its own time, quick
for obvious moves and longer for hard ones (many keys, a tuck or spin, a hold, a covered cell, a close call),
`hesitation` piece times more for the hardest, `spread` its random variation, ×(1 + `pressure` × danger) in danger,
`drift` a slow wander; `pps` is then the average on a calm board, not a cap (one piece may take 40 % of ⌈60 / PPS⌉
frames), and misdrops come more on hard moves and in danger (mean `misdrop`). TBP: `time` (ms). NOTES.md §3.6.

| level | PPS | nodes | depth | noise | misdrop | spins | kill logic | human |
|---|---:|---:|---:|---:|---:|---|---|---|
| beginner | 0.6 | 300 | 2 | 0.6 | 5% | no | no | no |
| easy | 1.0 | 1 500 | 3 | 0.5 | 4% | yes | no | no |
| medium | 1.6 | 6 000 | 4 | 0.4 | 1.5% | yes | no | no |
| hard | 2.4 | 25 000 | 6 | 0.15 | 0.4% | yes | yes | no |
| expert | 3.5 | 100 000 | 8 | 0.05 | 0.1% | yes | yes | no |
| max | 6.0 | 150 ms | 12 | 0 | 0 | yes | yes | no |
| train-easy | 0.9 | 3 000 | 4 | 0.3 | 4% | no | no | yes |
| train-medium | 1.4 | 5 000 | 5 | 0.25 | 2.5% | yes | no | yes |
| train-hard | 2.0 | 15 000 | 6 | 0.15 | 1.5% | yes | yes | yes |

The training levels are practice opponents between the standard ones: in duels beginner < train-easy < easy <
train-medium < medium < train-hard < hard. Choose a level in the arena's level menu (`profile=` in the URL), with
`--profile <level>` for `tbp`, `"profile"` in TBP `rules`, or `--a level=<level>` in `bench` (the level's own budget
and `pps`; a time-bound level thinks on the real clock, `--a level=max,nodes=20000` is reproducible). `tbp` and
`bench` read this `profile.json` (`--profiles <file>`, `--root <dir>`); `bench levels` measures every level (BENCH.md).

## Evaluation weights: `weights.json`

The sets tuned on 2026-12-08 (TUNING.md, *Results*): `default` (the `tetra-league-s2` run's set), `classic`,
`quick-play`, `40l`, `blitz`, `zen` (a copy of `blitz`). A game plays the set named like its ruleset's `name`, else
`default`, else the built-in seed: every other preset, edited or imported custom rulesets, nameless files, unknown
names and imported TETR.IO room configs play `default`; an edited preset keeps its name and set. Under Quick Play's
Double Hole reversed mod every game plays the hand-set seed (the tuned sets lose to it there; TUNING.md). The arena's
**Weights** menu (`auto` = that rule) and `bench --a set=<key>` / `file=<path>` pick another (vs the hand-set seed
sets, `tuning/seed_weights.json`: the last `bench` line below). The file: `tbp --weights <file>`, in `bench` a side's
`file=<path>`; else `<root>/weights.json`, root = `--root`, else the project around the current directory, else the
workspace the tools were built from; with no `weights.json` there, the built-in hand-set seed. A missing key keeps its
seed value; an unknown key refuses the whole file, naming it (the tools stop; the arena plays the built-in weights
under a banner).

## Command line

```sh
cargo run --release -p tb-cli --bin bench -- movegen bot   # benchmarks; rewrites their sections of BENCH.md
cargo run --release -p tb-cli --bin bench -- duel --games 20 --threads 4 --preset tetra-league-s2 --nodes 8000
cargo run --release -p tb-cli --bin bench -- duel --games 20 --a level=hard --b level=easy
cargo run --release -p tb-cli --bin bench -- ffa --players 8 --games 4 --threads 4
cargo run --release -p tb-cli --bin bench -- solo --tests 40l,blitz,zen --seeds 4 --threads 4
cargo run --release -p tb-cli --bin bench -- quickplay --players 4 --games 2 --threads 4 --mods expert+messy
target/release/bench duel --preset tetra-league-s2 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 400 --seed 41000001   # shipped vs hand-set seed: W269 D0 L131, A score 0.672 [0.625, 0.717]
```

The headless matches print results to stdout. A side's SPEC (`--a`, `--b`) is `key=value,…`: `level=`, `set=`,
`file=`, any profile field (`nodes=20000`) or weight (`tsd=2.5`); `--nodes` and `--pps` apply to every side unless a
SPEC overrides them (default: the level's own values, else 4 000 nodes at 3 PPS); `bench --help` lists the options. A
`duel` with one SPEC on both sides (the first `duel` line) checks the harness, not strength: both bots get the same
pieces and garbage and see each frame before either locks, so they play the same game move for move.

TBP (Tetris Bot Protocol, one JSON message per line; the extensions are documented at the top of
`crates/bot/src/tbp.rs`). A frontend sends `opponents` in every game of three or more players (the bot plays a
free-for-all differently; without them only a royale ruleset or `targeted_by` ≥ 2 tells it), and under Quick Play's
random garbage rounding it states `sent_total` with each `play`:

```sh
printf '%s\n' '{"type":"rules"}' \
  '{"type":"start","hold":null,"queue":["T","I","O","L","J","S"],"combo":0,"back_to_back":false,"board":[]}' \
  '{"type":"suggest"}' '{"type":"quit"}' |
  cargo run --release -p tb-cli --bin tbp -- --preset tetra-league-s2 --profile hard
cargo run --release -p tb-cli --bin tbp -- --ws 9000   # WebSocket: ws://127.0.0.1:9000
cd room && bun start -- --room ABCD --level b          # a TETR.IO custom room (bun, bot account): room/README.md
```

## Tuner

```sh
nice -n 15 target/release/tune --preset tetra-league-s2 --threads 2 --minutes 360   # start
touch tuning/runs/tetra-league-s2/STOP   # stop; the final validation follows (touch again to cut it: weights.json unchanged)
nice -n 15 target/release/tune --resume --out tuning/runs/tetra-league-s2 --threads 2 --minutes 120   # resume
```

A run starts from the set its preset plays now (its member of `weights.json`, else `default`; not the hand-set seed)
and is validated against it; checkpoint and logs: `tuning/runs/<preset>/`. `--minutes` counts per session: on resume
give what is left of the cap (spent: `"seconds"` in `state.json`; the example resumes a 6-hour run after 4 hours);
without `--minutes` or `--iterations` a run goes on until the stop criterion or a STOP file. A checkpoint written for
another set of tuned weights (a bot update adding or removing a weight) is refused, naming the weight (start a new run
in another `--out`). On stop the tuner rewrites the preset's section of `TUNING.md` and `tuning/<preset>.svg`
(replacing the 2026-12-08 ones) and, once a complete final validation adopts the set, writes it into `weights.json`
under the preset's key: for a preset without a member of its own, such as `tetra-league-s2` and `royale`, a new member
that this preset then plays instead of `default`. `cargo test` stays green; only the ignored provenance test of the
shipped files then fails (TUNING.md, *Results*). `--root <dir>` tunes in a scratch root holding a `weights.json`
(`--resume` needs `--root` again, never the directory of `--out`). Continuing a 2026-12-08 run, tuning from the
hand-set seed again, presets, flags, the stop rule and recommended runs: `TUNING.md` and `target/release/tune --help`.

## Browser tests (Playwright)

```sh
cd e2e && WORKERS=4 npm test                         # builds, then the node wasm test and Playwright on 3 browsers
cd e2e && npx playwright test --project=chromium     # one browser (needs the build of a previous npm test)
cd e2e && npm run test:wasm                          # the node tests of arena/tb.wasm only
```

`npm test` builds `tb.wasm`, the release server and the I5 fixture (`e2e/.generated/i5.json`) first, then runs the
node tests (`wasm-api.test.mjs`, `arena-loop.test.mjs`; NOTES.md §5) and the Playwright suite (`WORKERS=<n>` sets the
parallelism). The Rust side of the arena: `cargo test -p tb-wasm` and `cargo test -p tb-cli --test arena`.
