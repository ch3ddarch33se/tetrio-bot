# Changing the program later

To play, `START_HERE.md` is enough. This guide is for whoever changes the program. You need it most when TETR.IO changes something and the bot no longer gets into a room, or plays oddly in one.

A new room code is not such a change. Every room has its own code, and you give it at each start: `--room ABCD`.

## What is in this folder

| File | What it is for |
|---|---|
| `DEVELOPMENT.md` | This guide |
| `client-library-4.2.8.zip` | The library that talks to TETR.IO's servers, in the only version the bot was tested with, plus everything that version needs. Unpacked inside `room/`, it does the job of `bun install --frozen-lockfile`, in case that version can no longer be downloaded. It is also the old side when you compare a newer version |

Every step of the project's history is in git (`git log`). The tag `final` is the program as it was first handed out, `round1` the state before the rank levels and the TETR.IO rooms.

The reasons behind the code are in `NOTES.md` in the project folder: 1 sources, 2 rules of the game, 3 the bot, 4 the tuner, 5 the web page, 5b TETR.IO rooms, 6 open points, 7 building and testing. It has more than 2,700 lines, so search it for your topic. Most lines of code that look odd have their reason there.

## Map of the project folder

| Where | What |
|---|---|
| `crates/engine` | The rules of the game. `src/presets.rs` holds the 13 rule sets, `src/tetrio.rs` reads TETR.IO's room options |
| `crates/bot` | The bot: search, levels, mistakes on purpose |
| `crates/cli`, `crates/tuner` | The programs `arena`, `bench` and `tbp`; the self-training program `tune` |
| `crates/wasm`, `arena`, `e2e` | Engine and bot for the browser, the web page, the browser tests |
| `extension` | The web page packed as a Firefox extension |
| `room` | Everything that knows TETR.IO's servers |
| `tools/refgen` | Makes the reference files the engine is compared with, from the same library that `room` uses |
| `profile.json`, `weights.json`, `controls.json` | Levels, trained weights, keys |

In `room/src`, `main.ts` starts the program, `account.ts` checks the token and the bot account, `room.ts` signs in, joins, listens and takes commands, `limits.ts` lists the settings the bot plays, `games.ts` the games of the command `game`. `library.ts`, `compiler.ts` and `net.ts` stand guard: the right library version, a switch that bun needs, no address but `tetr.io`. In a round, `play.ts` leads, `observe.ts` describes what a player would see, `bot.ts` runs the bot program `tbp`, and `keys.ts` turns its answer into key presses. `garbage.ts` corrects two faults of the library.

## Checks

Work in a copy of the project folder. Run the checks for the part you are going to change once before you change it, so that you know they pass on your computer. All commands start in the project folder. The browser tests need Node.js as well (`README.md`, "Prerequisites").

| After a change in | Run | Takes about |
|---|---|---|
| Rules, bot, levels, tuner, page server | `cargo test --workspace` (670 pass, 6 are skipped on purpose) | 10 minutes |
| Any Rust file | `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` | 1 minute |
| `crates/engine`, `crates/bot`, `crates/wasm` | `sh arena/build.sh` puts the change into the web page, `cargo build --release` into the programs. `room` goes on using the old `tbp` until you do | 1 minute each |
| `room` | `cargo build --release -p tb-cli --bin tbp`, `sh arena/build.sh`, then `cd room && bun run test` (162 tests) | 30 minutes |
| The web page | `cd e2e && npm ci && npx playwright install` once, then `WORKERS=3 npm test` in `e2e`. Run nothing else meanwhile, it needs much memory | 15 minutes |
| The web page or `extension` | `sh extension/build.sh && node --test extension/test.mjs`. It uses the Firefox that the row above installs, not yours | half a minute |

For one file of the room tests: `bun run test test/account.test.ts`. `match.test.ts` alone takes 22 minutes, all the others together 7. Always type `bun run test`, never `bun test`: the first one sets the switch that bun needs. A test that fails can leave a bot program running; `pgrep -fl tbp` shows it.

The room tests need no internet and no account: they play against a stand-in for TETR.IO's server on your own computer (`room/test/server.ts`). It was written from the library's source code, never compared with the real server. Green tests therefore mean "fits the library". Whether it works on TETR.IO, only a private room shows, and nobody has tried that yet. `NOTES.md`, end of section 5b, lists what was assumed about the real server; that list is the first place to look when a first try fails.

## When TETR.IO changes something

TETR.IO's support page speaks of large changes planned for its code (read in December 2026), so expect this. Start the bot in a room of its own (`cd room`, then `bun start -- --host`) and read the last lines.

| What the program says | What it means | Go to |
|---|---|---|
| `The client library @haelp/teto … is not installed`, and `bun install --frozen-lockfile` cannot find that version any more | The version was withdrawn | Unpack `client-library-4.2.8.zip` inside `room/` |
| `Bun … did not switch its optimizing compiler off …` although you used `bun start` | Your bun is newer than the tested 1.3.11 and lacks a switch | `room/README.md`, "Start" |
| `Stopped: …`, `TETR.IO did not answer the sign-in.`, `TETR.IO closed the connection: …`, `The connection to TETR.IO ended (…).` | The words after the colon or in brackets are the reason. If it is not your internet connection, the server probably no longer understands library 4.2.8 | A |
| `TETR.IO did not accept the token.` | The token has expired or was copied wrongly. Save a new one (`START_HERE.md`, part 2). If a new one fails too | A |
| `The token file … does not hold a TETR.IO account token`, although it was copied correctly; `TETR.IO's API gave an unexpected answer.` | The token or the public account data have a new form | D |
| `The account … is not marked as a bot by TETR.IO` | No fault of the program. Only TETR.IO can change that | |
| `Sitting out: …`, `Round 3: cannot play (…)` | A room setting that the bot does not play | B |
| `Warning: options the engine does not know are ignored: …` | TETR.IO has a new room option | B |
| `Unknown game "…"` for a game that TETR.IO offers | A new game | C |
| `TETR.IO did not answer.` after a command, or anything else that used to work and now does not | TETR.IO has changed a message | A |
| It plays, but its pieces go to odd places, or many pieces are "locked without a plan" | Keys or rules have changed | A, then E |

### A. A new version of the library

The library is `@haelp/teto`, also called triangle.js (https://github.com/halp1/triangle). When TETR.IO changes its messages, the library has to follow first. Its versions and their dates: https://www.npmjs.com/package/@haelp/teto?activeTab=versions

On 25 December 2026 the newest was 4.2.9, five days old. Its source was compared with 4.2.8 but never run: same server messages, same room presets, both faults that `garbage.ts` corrects still there; new are pausing and saving a game, and several repairs in its engine.

1. Write the newest version into `room/package.json`, then run `cd room && bun install`. That updates `bun.lock` too, from which `room/src/library.ts` reads the version that must be installed.
2. Unpack `client-library-4.2.8.zip` into an empty folder and compare: `diff -r <that folder>/node_modules/@haelp/teto/src node_modules/@haelp/teto/src`. These parts matter to the bot:

   | In the library's `src` | What depends on it |
   |---|---|
   | `classes/client`, `classes/ribbon` (sign-in, connection) | `room/src/room.ts`: `#signIn`, `#hear`, `#keepFrames` |
   | `classes/room`, `classes/game` (rooms, rounds) | `room/src/room.ts`: `#listen` and the commands; `room/src/play.ts` |
   | `classes/room/presets.ts` (games) | `room/src/games.ts` |
   | `engine`, `engine/garbage` (the board) | `keys.ts`, `observe.ts`, `limits.ts`, `garbage.ts` in `room/src` |
   | `types/events` (names and contents of all messages) | everything above, and the stand-in server `room/test/server.ts`, which was written after it |

3. Look whether the two faults that `room/src/garbage.ts` corrects are still there: take the correction out of its test in `room/test/garbage.test.ts`. If the test fails without it, the fault is still there; put it back. If the library has repaired the fault, take the correction out everywhere: in `garbage.ts`, where it is called (`room/src/room.ts` and `room/test/server.ts`), and in the test.
4. Teach the stand-in server the changed messages: the list `EXPECTED` and the method `handle` in `room/test/server.ts`. If a message has a new name, search `room/src` and `room/test` for the old one; some tests name it too.
5. Run the quick tests first: `account`, `cli`, `games`, `garbage`, `room`, `trouble` (5 minutes together). One test in `cli.test.ts` names the version it expects (4.2.8) and, on purpose, a wrong one (4.2.9): put in the new version and any other. If the library has a new game, `games` fails: see part C. Then `settings` (half a minute): it plays games on the library's engine under every setting the bot accepts, and the project's own engine must arrive at the same board each time. That test finds changed rules. At the end run all of them.
6. Bring `tools/refgen` to the same version: `package.json`, `bun install`, the version's name in `src/ref.ts`. Then `bun run gen` (2 minutes), `bun run check`, and in the project folder `cargo test -p tb-engine --test golden --test realtime`. The files are in `crates/engine/tests/golden`. `data.json` always changes, because it names the version. If another file changes or a test fails, find out who is right, TETR.IO or the library (part E), before you keep the new files.
7. In the project folder, `grep -rnE '4[\\.]+2[\\.]+8' room/README.md room/test tools/refgen/src NOTES.md` finds the other places that name the old version.
8. Try it in a private room: `bun start -- --host`, first only the joining, then a round against your own account.

If no version of the library works with the new TETR.IO, wait for one, or replace the library. Only `room` would have to be rewritten then: the bot itself is the separate program `tbp`, which knows nothing about TETR.IO's servers and speaks a small text protocol (top of `crates/bot/src/tbp.rs`, `NOTES.md` 3.8).

### B. A new or changed room setting

The bot plays only settings under which the library and the project's own engine reach the same board. `PLAYED` in `room/src/limits.ts` lists them with their allowed values.

- **To allow another value,** try it first, in `room`: `ROOM_ALSO='{"are":[5]}' ROOM_KEYS=are bun run test test/settings.test.ts`. This example (an entry delay) fails, because the library has none: the output names the first moment at which the two boards differ. Leave such a value out, or the bot presses keys for a board it does not have. If the test passes, make sure that the setting mattered at all before you add the value to `PLAYED`: `stock` 3 (extra lives) passes too, although the library has no extra lives, only because no game in the test ends.
- **A new option that changes nothing in the game** (looks, sound): add its name to `NO_EFFECT` in `crates/engine/src/tetrio.rs`, and the warning is gone.
- **A new option that changes the game:** teach the engine the rule (part E), read the option in `import_tetrio` in the same file, add it to `PLAYED`, and run the test above.

### C. A new game or a new season

- **For the command `game` in a room:** the library must have the preset. Add its name to `GAMES` in `room/src/games.ts` and to the list in `room/README.md`. `DEFAULTS` needs every option that this game sets and another does not, or the other way round; for a season with the same options as the last one, nothing. Test: `bun run test test/games.test.ts`. Its first test counts pairs of games: with an eleventh game the 90 becomes 110, and the 45 below it the number that the test then prints.
- **For the web page:** write the rule set in `crates/engine/src/presets.rs` (copy the one that is closest), add it to `PRESETS` there (and raise the 13 in the type of that list), and to the list of names in `crates/engine/tests/config.rs`. It then appears under **Rules** by itself. To have it among the games of **Human vs bot**, add a line like the others to `GAMES` in `arena/js/versus.js` and to the same list in `e2e/tests/versus.spec.js`. Tests: `cargo test -p tb-engine --test config --test presets`, `cargo test -p tb-wasm --test api`, and the browser tests.
- **Weights:** a new rule set plays with the general ones. `target/release/tune --preset <name>` trains its own (`README.md`, "Tuner"); it takes hours.

### D. The token or the account check

All of it is in `room/src/account.ts`: `tokenAccount` expects three parts with dots between them; the middle one, decoded (base64url, then JSON), must name the account in `sub` (24 characters, `0` to `9` and `a` to `f`). `checkBotAccount` asks `https://ch.tetr.io/api/users/<number>` (described at https://tetr.io/about/api/). Test: `bun run test test/account.test.ts`. If TETR.IO's browser page keeps the token somewhere else, only the instructions change (`room/README.md`, `START_HERE.md`). The program may reach addresses of `tetr.io` only (`room/src/net.ts`).

### E. The rules of a game changed

Do not guess and do not simply trust the library. The order of trust is: recorded games, TETR.IO's own program (https://tetr.io/js/tetrio.js), its patch notes, the library, the wiki. Each rule in the code has a comment such as `// src: TETR.IO client TakeAllDamage`: search TETR.IO's program for that name and read what it does now.

Attack is in `crates/engine/src/attack.rs`, garbage in `garbage.rs`, Quick Play in `zenith.rs`, the numbers of each game in `presets.rs`. Write a test that fails, then change the rule.

The best proof is a game you have played: download its replay from TETR.IO (`.ttr` or `.ttrm`) into a folder outside the project and run

```bash
TETRIO_REPLAY_DIR=/path/to/replays cargo test -p tb-engine --test replay -- --nocapture
```

The engine plays the replay again key by key. The line `summary` must say `0 diverged`; otherwise the output names the first moment and value that differ.

### F. The levels no longer fit the ranks

The levels were fitted to the ranks' average speed and attack of December 2026. Today's are at https://ch.tetr.io/api/labs/league_ranks. A level is a block in `profile.json`: `pps` sets the speed, `nodes`, `max_width` and `max_depth` the strength, `human` the pauses and the mistakes on purpose (`README.md`, "Difficulty"). The same values are built in as `Profiles::builtin` in `crates/bot/src/profile.rs`; change both, a test compares them. After `cargo build --release`, measure with

```bash
target/release/bench duel --preset tetra-league-s2 --a level=train-b --b level=train-b --games 400
```

It takes about three minutes. The line `per match` shows the speed (PPS) and the attack per minute (APM), the two numbers to compare with the rank's averages.

For a level of your own you need none of this: a new block in `profile.json` is enough to play with it. Only the test that compares the two lists then fails, which does no harm.

## Finding out what happens in a room

There is no debug switch. To see every message from TETR.IO by name, add this as the first line of the function that listens to `client.ribbon.receive` in `room/src/room.ts`:

```ts
this.say(`< ${command}`);
```

Print names only. The contents of `session` and `server.authorize`, and everything in `this.cfg`, can hold the token. For the messages going out, do the same with `event` in `#keepFrames`, as the first line of the function that replaces `ribbon.emit`. Names that begin with `client.` are the library's own, not messages.

After a round the program says how many pieces "locked without a plan". A few under load do no harm; many mean that the bot sees another board than TETR.IO.

## What should stay as it is

- **Bot accounts only, custom rooms only.** TETR.IO allows automated play with an official bot account and nothing else. The check in `account.ts` protects your account and other players' games.
- **The Firefox extension reaches no website.** Its only permission is its own storage. An extension that presses the keys on TETR.IO was the first idea, and it was dropped: it would play from a normal account, which TETR.IO does not allow, against people who think they play a person.
- **The token** is never printed, never on a command line, never inside the project folder.
- **The bot sees what a player sees:** no hidden pieces, no seed (`room/src/observe.ts`, `crates/bot/src/obs.rs`).
- **Commands from the chat** only from the player named with `--owner`, and at most one chat line every two seconds.
- **Mistakes on purpose.** A rank level first finds its best move and then decides to pass it up. Never replace that by random slips. The six ordinary levels (`beginner` to `max`) must go on playing exactly as recorded in `crates/bot/tests/golden/levels.txt`; all of them but `max` do slip at random, and that is meant to be so.
- **`BUN_JSC_useDFGJIT=0`** in `room/package.json`: without it, bun may now and then read an old value of a variable (`NOTES.md` 5b).
- **`fixGarbageOrder` and `fixSentCount`** (`garbage.ts`, called in `room.ts` and in `room/test/server.ts`), until the library has repaired the faults.

## Known gaps

`NOTES.md` section 6 has the full list. The ones you are most likely to meet:

- The room part has never been connected to the real TETR.IO.
- On the web page a bot's piece does not fall while the bot waits. At Rank D and C it hangs at the top from about the fourth minute, and these two levels are slower there than in a room.
- Duo in Quick Play is missing, and bombs, special pieces and starting boards in rooms are not played.
- "Held back a finishing attack" is wrong now and then when garbage is just rising into the opponent's board.
- Safari itself was not tested, only the browser engine it uses.
- The Firefox extension was tried with Firefox 159 and 162, and never sent to Mozilla for signing.

## Sources

- The library and its source: https://github.com/halp1/triangle
- TETR.IO's page on bot accounts: https://tetr.io/about/support/
- TETR.IO's public API: https://tetr.io/about/api/
- How bots talk to TETR.IO, by other developers, from 2022: https://github.com/lemoncove/tetrio-bot-docs
- The protocol of the program `tbp`: https://github.com/tetris-bot-protocol/tbp-spec
- Where every rule comes from: `NOTES.md` section 1
