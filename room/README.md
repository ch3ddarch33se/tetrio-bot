# room: the bot in TETR.IO custom rooms

`room/` signs in to TETR.IO with a bot account, joins a custom room (or hosts one) and plays there at one of the
project's levels. It uses the client library `@haelp/teto` 4.2.8 and the project's `tbp` program as the bot.

It was tested only against a local stand-in for the TETR.IO server (`test/server.ts`), never against tetr.io itself.
What the stand-in could not prove about the real server is listed in `NOTES.md` (§5b, *Assumptions*).

## The first time, step by step

You need two TETR.IO accounts, your own and the bot account (next section), and two programs: bun (https://bun.sh) runs
the connector, Rust (https://rustup.rs) builds the bot. Each of the two pages shows one line to paste into a terminal.

1. Open a terminal (on a Mac: the app Terminal, in Applications, Utilities). Install bun and Rust, then open a new
   terminal window, so that it finds them.
2. Go to this folder: `cd ~/"Tetrio Bot/room"`. The quotation marks are needed because the folder's name has a space;
   if the project is somewhere else, type `cd `, drag the folder `room` onto the terminal and press Return.
3. Fetch the client library, once: `bun install --frozen-lockfile`. Without it, or with another version of it, the
   program names this command and stops: it never fetches the library by itself.
4. Save the bot account's token (section *The token*), once.
5. In TETR.IO, with your own account, make a room: MULTIPLAYER, CUSTOM GAME, a private room. Its code is what follows
   the `#` in its link: `https://tetr.io/#ABCD` is room ABCD.
6. In the terminal: `bun start -- --room ABCD --level b`. The first start builds the bot, which takes a minute; that
   build fetches the Rust packages it needs from crates.io (`Cargo.lock` names 34), once, unless they are cached. A
   bot that is already built is used as it is: after a change to the Rust code, run `cargo build --release` again.
   When the program says `Joined room ABCD.` the bot is in your room.
7. Press START in the room. After each round the terminal shows how the bot did.
8. To stop, press Ctrl-C in the terminal: the bot leaves the room. Closing the terminal's window does the same.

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

The token is what the browser keeps to stay signed in. Whoever has it can use the account: show it to nobody.

1. Sign in to https://tetr.io as the bot account in Chrome, Edge or Firefox: the steps with the console are written for
   these three. (A private window keeps your own account signed in.)
2. Open the browser's console on that page: Option-Command-J in Chrome and Edge, Option-Command-K in Firefox. At the
   first paste the browser may ask you to type `allow pasting`: type it by hand and press Return.
3. Enter `copy(localStorage.userToken)`: it copies the token. (The storage key comes from the third-party document
   above; it was not checked here.)
4. In the terminal (on a Mac): `(umask 077; mkdir -p ~/.config/tetrio-bot && pbpaste > ~/.config/tetrio-bot/token)`.
   It saves the token in a file that only you can read, from the start.
5. Then `pbcopy < /dev/null`, which takes the token out of the clipboard.

The program reads `~/.config/tetrio-bot/token`, or the file given with `--token-file`. It refuses a file that others
can read (and prints the `chmod` command that fixes it) and a file inside the project. It never prints the token, logs
it, or puts it in an error, an environment variable or a command line. A token typed by mistake after `bun start` is not
repeated; one typed before the word `start` is shown, by bun itself. The program has no password sign-in.

## Start

```sh
bun start -- --room ABCD --level b                 # join room ABCD (its link works too)
bun start -- --host --level c --owner myname       # host a private room; prints its code
```

Always use `bun start`: it also turns off a part of bun, its optimizing compiler, that on rare occasions makes mistakes,
which could lead to a wrong move in a real room. Started any other way, the program tells you so and stops. The mistake
is known and mended in bun's engine since September 2026 (https://github.com/oven-sh/WebKit/pull/657), but the compiler
stays off whatever version of bun you have, because that costs little.

If the program says that bun did not switch its optimizing compiler off although you used `bun start`, your version of
bun no longer has that switch. Install the version this was tested with, 1.3.11:
`curl -fsSL https://bun.com/install | bash -s "bun-v1.3.11"` (not tried here), then open a new terminal window.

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
| `sit` / `play` | go to the spectators / back to the players (or the reason why the bot cannot play here) |
| `leave` | leave the room and stop |
| `help` | list the commands |
| `quit` | stop (terminal only) |

Every `game` is complete: nothing of the game before it stays, nor what was set by hand, except the room's own player
limit and music. If the bot sits out, the terminal says why after each.

Ctrl-C leaves the room and closes the connection; so does closing the terminal's window.

## Levels

`d` … `x` stand for the levels `train-d` … `train-x` of `profile.json`, which play like people of the TETR.IO League
ranks D to X (main README, *Difficulty*). The level decides how long each piece takes, when its keys are pressed and
what the bot lets go on purpose. Any other level name of `profile.json` works too, for example `hard`.

## What it does each round

- It reads the round's options and tells the bot the rules. It prints one line about what is played, and one warning
  line naming options the engine does not know (they are ignored).
- It plays only settings for which the library was shown to play like the project's engine (`src/limits.ts`; the
  comparison is `test/settings.test.ts`). With any other it sits out as a spectator, says which setting is the reason
  in the terminal and in one chat line, and comes back when it changes. That concerns entry delays (`are`,
  `lineclear_are`), delayed garbage entry, other rotation systems than SRS / SRS+ / SRS-X / TETRA-X, extra lives,
  odd board widths, starting boards, garbage blocking other than combo blocking, room handling, level gravity, Quick
  Play rules, bombs and a few garbage options: the presets `classic`, `arcade`, `delays`, `royale` and `bombs`.
- It plans every piece's keys and plays them on a copy of the library's engine first; only a plan that ends in the
  bot's chosen cells is sent. A plan that fails (the piece would lock too early) is tried again with quicker keys,
  then the bot is asked again, then a plain drop is played.
- With three or more players it sets the bot's targeting: eliminations when it sees a finishing blow, else even.
- It spectates the opponents and gives the bot only what a player sees: the board, hold, the previews, the garbage
  bar and the opponents' boards; never the rest of the queue, the game's seed or anybody's name.
- After each round it prints the result and series score, PPS, APM, VS and what the bot let go, for example
  "Let go: 3 T-spins, 1 quad; 2 weak placements; 5 early line clears."
- If the bot program stops or does not answer for 3 s, it is started again, once per round; the second time the bot
  sits out. Pieces that lock without a plan are reported after the round.

## When something goes wrong

- **A moderator's warning** is shown in full, and the bot stops playing until you type `play` in the terminal. When the
  account is silenced, it writes nothing in the chat until that ends. If TETR.IO closes the connection, the reason is
  shown and the program stops.
- **What TETR.IO refuses** (joining, starting, a seat) is shown in its own words. A join without an answer ends after 10
  s, any other request after 5 s.
- **No seat**: in a full room the bot watches, says so, and takes the next free seat. If somebody moves it to the
  spectators, it stays there until it is moved back or you type `play`. When it sits out for a reason of its own
  (settings it cannot play, a moderator's warning, your `sit`), moving it back does not help: it leaves again and says
  why in the chat, once.
- **No connection**: the line `Stopped: ...` gives the cause as far as the library knows it.
- **A lost connection** is tried again at most 3 times, after growing pauses; then the program stops. In a round the bot
  plays on meanwhile and sends the missing keys when it is back. Whether TETR.IO accepts that was not tested.

## What it does not do

No matchmaking, Tetra League or Quick Play queues; no public rooms of other types (a room that is not custom is left at
once); no password sign-in; no chat other than command replies and why it sits out; no options the library does not
send. It uses the JSON transport only.

## Tests

`bun run test` in this folder, or `bun run test test/cli.test.ts` for one file. (`bun test` only tells you to use the
other command: the tests run like the bot, with the same part of bun off.) No network, about half an hour, because the
matches run in real time. It needs the bot and the arena's module: `cargo build --release -p tb-cli --bin tbp` and
`sh arena/build.sh` in the project's folder. What is still open is listed in `NOTES.md` (§6).
