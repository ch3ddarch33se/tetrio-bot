# room: the bot in TETR.IO custom rooms

`room/` signs in to TETR.IO with a bot account, joins a custom room (or hosts one) and plays there at one of the
project's levels. It uses the client library `@haelp/teto` 4.2.8 and the project's `tbp` program as the bot.

It was tested only against a local stand-in for the TETR.IO server (`test/server.ts`), never against tetr.io itself.
What the stand-in could not prove about the real server is listed in `NOTES.md` (§5b, *Assumptions*).

## A bot account, or nothing

TETR.IO allows automated play only with an account it has marked as a bot. The limits for bot accounts come from a
third-party document of 2022, https://github.com/lemoncove/tetrio-bot-docs, not from an official TETR.IO page. Ask
TETR.IO staff for a bot account before you use this program.

Before it connects, the program reads the account id from the token (locally) and asks TETR.IO's public API
(`https://ch.tetr.io/api/users/<id>`, without the token) for the account's role. It stops unless the role is exactly
`bot`; it also stops if the API cannot be reached, does not answer in 10 s, or answers in an unexpected way. After
signing in it checks the role the server reports once more. There is no option to skip these checks.

Note: the client library itself files a report to TETR.IO when an account that is not a bot signs in with it
(`src/classes/ribbon/index.ts`). The checks above run first, so this program never signs in with such an account.

## The token

1. Sign in to tetr.io as the bot account in a browser.
2. Open the browser's developer console on tetr.io and run `copy(localStorage.userToken)`: it copies the token. (The
   storage key comes from the third-party document above; it was not checked here.)
3. In a terminal (macOS): `mkdir -p ~/.config/tetrio-bot && pbpaste > ~/.config/tetrio-bot/token`
4. `chmod 600 ~/.config/tetrio-bot/token`, then copy something else so the token leaves the clipboard.

The program reads `~/.config/tetrio-bot/token`, or the file given with `--token-file`. It refuses a file that others
can read (and prints the `chmod` command that fixes it) and a file inside the project. It never prints the token, logs
it, or puts it in an error, an environment variable or a command line. It has no password sign-in.

## Start

Needs bun (https://bun.sh). The first start builds `target/release/tbp` if it is missing.

```sh
cd room
bun install --frozen-lockfile                      # once (or copy node_modules from tools/refgen)
bun start -- --room ABCD --level b                 # join room ABCD
bun start -- --host --level c --owner myname       # host a private room; prints its code
bun test                                           # the tests (no network; 18 minutes, matches run in real time)
```

Options: `--room <code>` or `--host`; `--level <level>` (default `b`); `--owner <name>`: the player whose chat
commands it accepts; `--token-file <file>`.

## Commands

Type them in the terminal, or let the `--owner` player send them in the room chat with a leading `!` (`!level c`).
Chat from anyone else is ignored. Replies to chat commands go to the chat, at most one line every 2 s.

| Command | What it does |
|---|---|
| `level <d\|c\|b\|a\|s\|ss\|u\|x>` | play at this level from the next round (any level of `profile.json` works too) |
| `game <preset>` | host only: league, league1, classic, arcade, delays, quickplay, 4wide, royale, bombs, default |
| `start` | start the game (host only) |
| `sit` / `play` | go to the spectators / back to the players |
| `leave` | leave the room and stop |
| `help` | list the commands |
| `quit` | stop (terminal only) |

Ctrl-C leaves the room and closes the connection.

## Levels

`d` … `x` stand for the levels `train-d` … `train-x` of `profile.json`, which play like people of the TETR.IO League
ranks D to X (main README, *Difficulty*). The level decides how long each piece takes, when its keys are pressed and
what the bot lets go on purpose. Any other level name of `profile.json` works too, for example `hard`.

## What it does each round

- It reads the round's options and tells the bot the rules. It prints one line about what is played, and one warning
  line naming options the engine does not know (they are ignored).
- It sits out (as a spectator) when the room uses something it cannot play, says why in the terminal and in one chat
  line, and comes back when the setting changes: entry delays (`are`, `lineclear_are`), delayed garbage entry, other
  rotation systems than SRS / SRS+ / SRS-X / TETRA-X, room handling, level gravity, Quick Play rules, bombs, and a few
  garbage options the library does not model (`classic`, `arcade`, `delays`, `royale` and `bombs` presets).
- It plans every piece's keys and plays them on a copy of the library's engine first; only a plan that ends in the
  bot's chosen cells is sent. A plan that fails (the piece would lock too early) is tried again with quicker keys,
  then the bot is asked again, then a plain drop is played.
- With three or more players it sets the bot's targeting: eliminations when it sees a finishing blow, else even.
- It spectates the opponents and gives the bot only what a player sees: the board, hold, the previews, the garbage
  bar and the opponents' boards; never the rest of the queue.
- After each round it prints the result and series score, PPS, APM, VS and what the bot let go, for example
  "Let go: 3 T-spins, 1 quad; 2 weak placements; 5 early line clears."
- If the bot program stops, it is restarted once per round; if it stops again the bot sits out.
- A lost connection is tried again at most 3 times, after growing pauses; then the program stops.

## What it does not do

No matchmaking, Tetra League or Quick Play queues; no public rooms of other types (a room that is not custom is left at
once); no password sign-in; no chat other than command replies and the sit-out line; no options the library does not
send. It uses the JSON transport only.
