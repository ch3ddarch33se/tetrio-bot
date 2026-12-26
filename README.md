# Tetrio Bot

New here? `START_HERE.md` explains step by step how to set it up and play. To change the program, read
`development/DEVELOPMENT.md`.

A TETR.IO-rules Tetris engine (Rust, bitboards, every rule in one JSON `RuleConfig`), a bot (beam search, TBP protocol),
a self-play SPSA tuner, a browser arena running the engine and the bot as WebAssembly (also packed as a Firefox
extension, `extension/`), and `room/`, which plays TETR.IO custom rooms with a TETR.IO bot account (`room/README.md`;
tested against a local stand-in only). Every command runs from the project root; its path may contain spaces. More:
`NOTES.md` (rule sources and decisions, the bot's design, open items), `BENCH.md` (measurements), `TUNING.md` (tuner
method and results); every binary answers `--help`.

## Prerequisites

- Rust 1.94 or newer with the WebAssembly target: `rustup target add wasm32-unknown-unknown`. The first build fetches
  the Rust packages it needs from crates.io, once (`Cargo.lock` names 34).
- For the browser tests and the test of the Firefox extension only: Node.js with npm, and Playwright's browsers (once
  per machine: `cd e2e && npm ci && npx playwright install chromium firefox webkit`).
- For TETR.IO rooms only: bun, and before the first `bun start` step 3 of `room/README.md`, which fetches the client
  library, once. Nothing else is fetched unasked but those Rust packages, by the first build.

## Build and test

```sh
cargo build --release --workspace          # engine, bot, CLI (bench, tbp, arena), tuner (tune)
sh arena/build.sh                          # arena/tb.wasm (the arena server also does this when it is missing or stale)
cargo test --workspace                     # every Rust test (with TETRIO_REPLAY_DIR set, on real replays too)
TETRIO_REPLAY_DIR="/path/to/replays:/path/to/more" cargo test -p tb-engine --test replay -- --nocapture   # replays only
```

`TETRIO_REPLAY_DIR`: directories of real TETR.IO replays (`.ttr`, `.ttrm`; not in the project). The test prints one
verdict per player stream and a summary (`72 exact, 0 diverged, 2 skipped (26 files)` on the reference set).

## Arena (browser)

```sh
cargo run --release -p tb-cli --bin arena                # then open http://127.0.0.1:8080/
cargo run --release -p tb-cli --bin arena -- --port 0    # any free port (the URL is printed)
cargo run --release --manifest-path "<project>/Cargo.toml" -p tb-cli --bin arena   # from another directory
```

Options: `--root <dir>` (the project directory to serve; it must hold `arena/index.html`), `--host <addr>`,
`--port <n>`. The page is plain ES modules and fetches nothing from the network; the engine and the bot run as
WebAssembly (`crates/wasm`). The test hook is `window.__arena` (header of `arena/js/main.js`).

Chromium, Firefox and Safari (WebKit). The page has four tabs; every mode plays any preset chosen under **Rules**, with
**Start**, **Pause** (or Esc), **Reset** and an optional **Seed** (used by the next Start or Reset). R starts over; in a
series against the bot it deals new pieces or goes on to the next round. **Turbo** runs bot-only games at full speed.

- **Solo**: Player = You or Bot. Pick a solo preset (`40l`, `blitz`, `zen`) or any other; set the bot's level,
  weight set and **PPS** (leftmost step: the level's own PPS, rightmost: as fast as it thinks).
- **Duel**: Bot A vs Bot B, each with its own level and weights, a common PPS and **First to** N wins; garbage
  meters, B2B / surge and kill-shot indicators are drawn on the boards.
- **FFA**: **Seats** 2–16 bots with the preset's multiplayer targeting (`royale` is the 8-player preset); tick
  **Play** to take seat 1 yourself and choose your **Targeting** (`manual`: click an opponent's board).
- **Human vs bot**: pick a **Game** (Tetra League: knock the bot out; Quick Play: climb higher; 40 Lines: finish first;
  Blitz: score more; Other rules: whatever **Rules** says) and a level (the training levels `train-d` … `train-x` are
  named by the rank they play like). **First to** 1, 3, 5 or 7 rounds, **Change game every round** if you like. R or
  **Next round** goes on without the wait: if you are out in Quick Play and the bot still climbs, its climb is finished
  at once, and whoever ends higher has the round. If the bot is out and higher, **Give up** ends the round. **Show
  deliberate mistakes** notes beside the bot's board what it let go on purpose ("Held back a finishing attack").

Links can preset everything: `?mode=solo|duel|ffa|human&preset=<name>&bots=<2..16>&profile=<level>&pps=<0.5..30|max>`
`&nodes=<n>&seed=<n>&human=0|1&turbo=1&autostart=1&maxframes=<n>`; `profile`, `pps` and `nodes` apply to bot seats and
`human` defaults to 1 in Solo, e.g. `?mode=solo&human=0&preset=40l&profile=hard&pps=3&autostart=1` (a bot solo).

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
and the defaults are used. `profile.json` and `weights.json` are served and reported the same way.

## Firefox extension: `extension/`

The arena without its server: a button in Firefox's toolbar opens the page in a tab, at **Human vs bot**. It works
offline, keeps what you set under **Controls**, and needs Firefox 140 or newer.

```sh
sh extension/build.sh              # makes extension/tetrio-bot.xpi
node --test extension/test.mjs     # tries that file in Playwright's Firefox (Prerequisites), 15 seconds
```

**For now**, until you quit Firefox: open `about:debugging#/runtime/this-firefox`, press **Load Temporary Add-on** and
choose `extension/tetrio-bot.xpi`. Your keys are still there when you load it again.

**For good**, Mozilla has to sign the file, because Firefox keeps no unsigned extension. This is free and needs an
account there.

1. On https://addons.mozilla.org/developers/ press **Submit a New Add-on**, choose **On your own** and upload
   `extension/tetrio-bot.xpi`.
2. Asked about source code, say yes: `tb.wasm` is compiled from Rust. `git archive -o source.zip HEAD` packs the source
   as last committed (without git, take the ZIP from GitHub); it is built with `sh extension/build.sh`.
3. When Mozilla has signed it, download the file from **My Add-ons** and open it in Firefox.

Every further upload needs a higher `version` in `extension/manifest.json`. If Mozilla says that the `id` in that file
is taken, put in a new one: `uuidgen` makes one, and the braces around it stay.

Levels and weights are packed from `profile.json` and `weights.json`: after a change, build and load it again. The same
goes for `controls.json`, but only until you press **Apply** under **Controls** for the first time. From then on the
extension keeps your own keys, and a changed file comes in with **Load file…** and **Apply** there.

The extension cannot read or change any website, so it does not play on TETR.IO. That is what `room/` is for.

## Difficulty: `profile.json`

Six standard levels, weakest first, then eight training levels (the file holds the built-in values). Pick one: arena
menu (`profile=`), `tbp --profile`, TBP `rules.profile`, `bench --a level=`; a file: `--profiles`. Fields: `pps` (at
most 60), `nodes` (search budget per move) or `think_ms` (think time per move; one of the two is 0), `max_width` (0 =
unlimited), `max_depth` (1–16), `diversity`, `eval_noise`, `temperature`, `misdrop` (chance of a neighbouring
placement), `finesse_error` (chance of a wasted key pair), `spins`, `hold`, `kill_logic`, `speculate` (bag look-ahead),
`human`. Out-of-range values are refused, naming the field. Without `human`, `pps` caps the pace.

| level | PPS | nodes | depth | noise | misdrop | level (with kill logic) | PPS | nodes | depth | noise | misdrop |
|---|---:|---:|---:|---:|---:|---|---:|---:|---:|---:|---:|
| beginner | 0.6 | 300 | 2 | 0.6 | 5% | hard | 2.4 | 25 000 | 6 | 0.15 | 0.4% |
| easy | 1.0 | 1 500 | 3 | 0.5 | 4% | expert | 3.5 | 100 000 | 8 | 0.05 | 0.1% |
| medium | 1.6 | 6 000 | 4 | 0.4 | 1.5% | max | 6.0 | 150 ms | 12 | 0 | 0 |

A training level aims at the average speed (PPS) and attack (APM) of one TETR.IO League rank, D to X, not at that
rank's strength. Against itself, per match / over all minutes (the rank's average of 2026-12-16; NOTES.md §3.6):

| level | PPS | APM | level | PPS | APM |
|---|---:|---:|---|---:|---:|
| train-d | 0.69 / 0.70 (0.73) | 7.2 / 7.7 (6.9) | train-s | 1.59 / 1.59 (1.61) | 46.3 / 47.9 (47.7) |
| train-c | 0.87 / 0.88 (0.89) | 12.5 / 12.8 (13.0) | train-ss | 2.05 / 2.06 (2.00) | 68.8 / 71.2 (74.3) |
| train-b | 1.08 / 1.08 (1.08) | 20.2 / 20.9 (19.7) | train-u | 2.37 / 2.38 (2.39) | 97.6 / 102.2 (100.7) |
| train-a | 1.29 / 1.29 (1.29) | 28.2 / 29.0 (29.2) | train-x | 2.87 / 2.88 (2.94) | 128.2 / 134.4 (141.1) |

TETR.IO averages a player's games, so the mean per match counts: PPS within 5 %, APM within 10 % of the rank, but for
train-d's PPS (-5.2 %). `target/release/bench duel --preset tetra-league-s2 --a level=train-d --b level=train-d --games
3000 --max-pieces 20000 --seed 64000001` prints both (2 000 games at train-c, 1 200 at -b, 900 at -a, 800 from -s up).

The `human` object: worse play on purpose, pauses for a reason. Chances to let a clear go: `miss_four_lines` (never two
running, unless it lets you live), `miss_t_spin` (and all clears), `miss_spin` (other pieces), `miss` (kinds without a
rate). `miss` in `profile.json` is also how often a level lets you live when it could finish you (train-d 0.77, train-x
0.1), unless the garbage already on its way does: raise it for a softer opponent. `skim`: chance to clear a single line
early (never in 40 Lines). `mistake_every`: at most one piece in so many (0 = none) goes to a spot worse by
`mistake_size` (1 = an average move). In danger (a high stack, garbage due included) it plays its best; `miss_in_danger`
(train-d, -c) lets clears go there too if harmless. Easier: raise the chances or `skim`, lower `pps`; harder: the
opposite. T-spins are rare below train-a, as at those ranks: lower `miss_t_spin` for more (train-d at 0: 11, not 7 % of
its T pieces, and 22 to 26 % more attack per match). `pps` is the pace in Tetra League and calm play, over the first two
minutes (`mean_difficulty…`, one per class of spin rule, sets it; `spread`, `hesitation`, `pressure`, `drift` shape the
times). In 40 Lines the levels play 3 (train-d) to 31 % (train-ss) faster, as people do, because fewer decisions are
hard. Later gravity raises the pace. In the arena a bot's piece does not fall while the bot waits: at Rank D and C it
can be seen hanging at the top from about the fourth minute, and the bot gets more time there than the game would give.
In a TETR.IO room the game's gravity applies, and the two play faster late in a round (minutes four to six: Rank D 0.92,
1.14, 1.17 pieces a second against 0.69, 0.76, 0.82 in the arena; Rank C 1.08, 1.28, 1.42 against 0.92, 0.98, 1.03).

## Evaluation weights: `weights.json`

The sets tuned on 2026-12-08 (TUNING.md, *Results*): `default` (the `tetra-league-s2` run's set), `classic`,
`quick-play`, `40l`, `blitz`, `zen` (a copy of `blitz`). A game plays the set named like its ruleset's `name`, else
`default` (every other preset, custom, imported and nameless rulesets), else the built-in hand-set seed; an edited
preset keeps its name and set. Quick Play's Double Hole reversed mod always plays the seed (it wins there; TUNING.md).
The arena's **Weights** menu (`auto` = that rule) and `bench --a set=<key>` pick another. The file: `tbp --weights
<file>`, in `bench` a side's `file=<path>` (the seed sets: `tuning/seed_weights.json`); else `<root>/weights.json`, root
= `--root`, else the project around the current directory, else the one the tools were built from (no file: the seed). A
missing key keeps its seed value; an unknown one refuses the file (the arena then plays the seed, under a banner).

## Command line

```sh
cargo run --release -p tb-cli --bin bench -- movegen bot   # speed; rewrites their sections of BENCH.md (bench: help)
cargo run --release -p tb-cli --bin bench -- duel --games 20 --threads 4 --a level=hard --b level=easy
cargo run --release -p tb-cli --bin bench -- ffa --players 8 --games 4 --threads 4
cargo run --release -p tb-cli --bin bench -- solo --tests 40l,blitz,zen --seeds 4 --threads 4
cargo run --release -p tb-cli --bin bench -- quickplay --players 4 --games 2 --threads 4 --mods expert+messy
target/release/bench duel --preset tetra-league-s2 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 400 --seed 41000001   # shipped vs hand-set seed: W269 D0 L131, A score 0.672 [0.625, 0.717]
```

The headless matches print results to stdout. A side's SPEC (`--a`, `--b`) is `key=value,…`: `level=`, `set=`,
`file=`, any profile field (`nodes=20000`) or weight (`tsd=2.5`); `--nodes` and `--pps` apply to every side unless a
SPEC overrides them (default: the level's own values, else 4 000 nodes at 3 PPS).

TBP (Tetris Bot Protocol, one JSON message per line; the extensions, such as `time`, `key_times` and `move_info.missed`,
are documented at the top of `crates/bot/src/tbp.rs`). A frontend sends `opponents` in every game of three or more
players (the bot plays a free-for-all differently; without them only a royale ruleset or `targeted_by` ≥ 2 tells it),
and under Quick Play's random garbage rounding it states `sent_total` with each `play`:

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

A run starts from the set its preset plays now (its member of `weights.json`, else `default`) and is validated against
it; checkpoint and logs: `tuning/runs/<preset>/`. `--minutes` counts per session: on resume give what is left of the
cap (spent: `"seconds"` in `state.json`; the example resumes a 6-hour run after 4 hours); without `--minutes` or
`--iterations` a run goes on until the stop criterion or a STOP file. A checkpoint of other tuned weights (a bot update
added or removed one) is refused, naming the weight: start a new run in another `--out`. On stop the tuner rewrites the
preset's section of `TUNING.md` and `tuning/<preset>.svg` and, once a complete final validation adopts the set, writes
it into `weights.json` under the preset's key; a preset without a member of its own, such as `tetra-league-s2`, then
plays that instead of `default`, and only the ignored provenance test of the shipped files fails. `--root <dir>` tunes
in a scratch root holding a `weights.json` (`--resume` needs it again; never the directory of `--out`). More, also on
continuing a run and tuning from the seed: `TUNING.md`, `target/release/tune --help`.

## Browser tests (Playwright)

```sh
cd e2e && WORKERS=4 npm test                         # builds, then the node wasm test and Playwright on 3 browsers
cd e2e && npx playwright test --project=chromium     # one browser (needs the build of a previous npm test)
cd e2e && npm run test:wasm                          # the node tests of arena/tb.wasm only
```

`npm test` builds `tb.wasm`, the release server and the I5 fixture (`e2e/.generated/i5.json`), then runs the node tests
(NOTES.md §5) and Playwright with `WORKERS=<n>` in parallel. The arena's Rust side: `cargo test -p tb-wasm` and `cargo
test -p tb-cli --test arena`; the room connector: `cd room && bun run test` (`room/README.md`).

## License

MIT (`LICENSE`): anyone may use, change and share this project, also as part of something else, but has to keep the
notice that names its original creator, [ch3ddarCh33se](https://github.com/ch3ddarch33se). `THIRD_PARTY.md` names the
work of others in it. This project is not connected with TETR.IO.
