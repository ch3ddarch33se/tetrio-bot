# Tetrio Bot

This folder holds a Tetris bot that plays by the rules of TETR.IO, the online Tetris game. It is a training partner: you pick a TETR.IO rank, and it plays at about that rank's average speed and attack. It works out its best move first, takes longer over hard decisions, and sometimes passes the best move up on purpose, so you get real openings to use. At these rank levels every mistake is a choice, never a random slip.

You can use it in three ways:

- **In your browser:** play against it on your own computer, in Firefox also as an extension.
- **In a TETR.IO custom room:** it plays against you or your friends there. This needs a TETR.IO bot account.
- **From the command line:** let bots play each other, plug the bot into another Tetris program, or let it train itself.

## Set it up once

It was made and tested on a Mac with an Apple chip. An Intel Mac, Linux, or Windows through WSL may work, but nobody has tried.

1. Get the project folder, which is the one this file is in. On its GitHub page, press **Code**, then **Download ZIP**, and unpack the file (on a Mac, double-click it). Put the folder wherever you like.
2. Install Rust: copy the line that https://rustup.rs shows (it begins with `curl`), paste it into a terminal (on a Mac, the app Terminal), press Return when it asks how to proceed, then open a new terminal window. If something later complains about `cc` or a linker, run `xcode-select --install` on a Mac, or install GCC on Linux.
3. Run `rustup target add wasm32-unknown-unknown`.
4. Go to the project folder: type `cd` and a space, drag the project folder onto the terminal window, press Return. Every new terminal window needs this step again.

## 1. Play against it in your browser

```bash
cargo run --release -p tb-cli --bin arena
```

The first start takes a few minutes: it downloads 34 free code packages and builds the program. After that it needs no internet. When the terminal shows an address, open http://127.0.0.1:8080/ in your browser. Leave the terminal window open; Ctrl-C there stops the program. If it says "cannot listen", another program uses that address: run `cargo run --release -p tb-cli --bin arena -- --port 0` instead and open the address it prints.

Click **Human vs bot**, choose a **Game** and a level under **Bot**, and press **Start**. To win a round, knock the bot out (Tetra League), climb higher than it does (Quick Play), clear 40 lines first (40 Lines) or score more in two minutes (Blitz). **First to** sets how many rounds win the match, and **Change game every round** goes through all four games. When the bot passes something up on purpose, a note beside its board says what, for example "Held back a finishing attack".

The arrow keys move and turn the piece, Space drops it, C holds it, Esc pauses and R starts over. **Controls** lists all keys and changes them, but only until you reload the page (the Firefox extension below keeps them). To keep your changes, press **Export** there and move the downloaded `controls.json` into the project folder, over the old one.

The other tabs are **Solo** (practise alone, or watch the bot), **Duel** (bot against bot) and **FFA** (2 to 16 players, all against all; tick **Play** to join in). **Edit rules** changes any rule.

**Levels.** Rank D to Rank X play at about the average speed and attack of TETR.IO's ranks, from about 0.7 pieces per second and 7 lines of attack a minute (D) to about 2.9 pieces and 130 lines (X). They do not copy a rank's win rate, so start at your own rank, or at D if you have none, and move up or down from there. `beginner`, `easy`, `medium`, `hard`, `expert` and `max` are ordinary computer opponents. All but `max` also make random mistakes; `max` is the strongest.

To change a level, open `profile.json` in the project folder with a text editor, save your change and reload the page. In that file the ranks are called `train-d` to `train-x`. A lower `pps` (pieces per second) makes a level slower. A higher `miss` (0 to 1, in the level's `human` part) makes it spare you more often when it could finish you. For a level of your own, copy a whole level and give the copy a new name; it then appears under **Bot**. If the file has a mistake, the page names it and uses the built-in levels until you fix it.

**As a Firefox extension.** Firefox can also hold the same page itself: a button in the toolbar opens it, without a terminal window, and it remembers the keys you set. Run `sh extension/build.sh` in the project folder. Then open `about:debugging#/runtime/this-firefox` in Firefox (version 140 or newer), press **Load Temporary Add-on** and choose the file `tetrio-bot.xpi` in the folder `extension`. It stays until you quit Firefox. `README.md`, "Firefox extension", says how to keep it for good. The extension plays on its own page only, never on TETR.IO.

## 2. Bring it into a TETR.IO custom room

You need a **bot account** of your own: a second TETR.IO account that TETR.IO's staff have marked as a bot. The program refuses every other account, because playing by program on a normal one breaks TETR.IO's rules. In December 2026 TETR.IO's support page said that new developers cannot get a bot account at the moment. Without one, only parts 1 and 3 are for you.

1. Install bun with the line from https://bun.sh (tested with version 1.3.11), open a new terminal window, go to the project folder and type `cd room`.
2. Once, download the library that talks to TETR.IO: `bun install --frozen-lockfile`
3. Once, save the bot account's token, which is what keeps it signed in. It works like a password, so show it to nobody. In a private window of Chrome or Edge, sign in to https://tetr.io with the bot account's name and password and open the console (Option-Command-J on a Mac, Ctrl-Shift-J elsewhere). Enter `copy(localStorage.userToken)`; if the browser refuses the paste, type `allow pasting` first. Then run the line below in the terminal. It saves the token outside the project folder, so handing the folder on does not hand on the account, and it empties the clipboard.

```bash
(umask 077; mkdir -p ~/.config/tetrio-bot && pbpaste > ~/.config/tetrio-bot/token) && pbcopy < /dev/null
```

On Linux, run `(umask 077; mkdir -p ~/.config/tetrio-bot && cat > ~/.config/tetrio-bot/token)` instead, paste the token, press Return, then Ctrl-D. This way of getting the token comes from other people's guide and was not tried here, so suspect it first if the program says that the file does not hold a token.

4. On TETR.IO, with your own account, make a private custom game. Its room code is what follows the `#` in its link. Every new room has a new code.
5. Start the bot with that code, a level (`d`, `c`, `b`, `a`, `s`, `ss`, `u` or `x`, the ranks of part 1) and your own TETR.IO name:

```bash
bun start -- --room ABCD --level b --owner yourname
```

When it says "Joined room ABCD.", press START in the room. While it runs, you can type these commands in the terminal: `level c` (change the level from the next round), `sit` (watch), `play` (join in again), `leave` (leave the room and stop) and `help`. They also work in the room's chat with a `!` in front, but only for the player named after `--owner`.

The bot can also make the room: with `--host` instead of `--room ABCD` it opens one and prints the code for you to join. In a room it hosts, `game league`, `game quickplay` or `game 4wide` switches the game, and `start` starts it.

If a room has settings the bot cannot handle, it sits out and says why. This part was tested only against a simulated TETR.IO server, never the real one, so try it with just you and the bot before you invite friends.

## 3. Use it from the command line

Bot against bot, 20 games:

```bash
cargo run --release -p tb-cli --bin bench -- duel --games 20 --threads 4 --a level=hard --b level=easy
```

As the bot of another Tetris program, if that program supports the Tetris Bot Protocol (TBP). The two exchange one JSON message per line over standard input and output. `README.md` has a short example, and the top of `crates/bot/src/tbp.rs` describes every message:

```bash
cargo run --release -p tb-cli --bin tbp -- --preset tetra-league-s2 --profile hard
```

Training, in which the bot looks for better play by itself for up to six hours. At the end it may write new values into `weights.json`, so keep a copy of that file:

```bash
cargo run --release -p tb-tuner --bin tune -- --preset tetra-league-s2 --threads 2 --minutes 360
```

To stop the training early, run this in a second terminal window, from the project folder:

```bash
touch tuning/runs/tetra-league-s2/STOP
```

It then plays a last test of a few minutes. To skip that, run the same line again during the test; `weights.json` then stays as it was. To continue the training another day, add `--resume` at the end of its command. It then trains for up to six more hours; for less, lower the 360 minutes.

A check of the rules, the bot and the tools on your computer, about ten minutes:

```bash
cargo test --workspace
```

To see all options of a program, put `-- --help` after its name, as in `cargo run --release -p tb-cli --bin bench -- --help`.

## Good to know

- Its strength was only ever measured bot against bot, never against people.
- In the browser, the bot's piece does not fall while the bot waits. At Rank D and C you can see it hang at the top from about the fourth minute of a round. That is a known limit, not a crash. In a TETR.IO room pieces always fall, so these two levels speed up there late in a round.
- `arena/` holds the web page, `room/` the TETR.IO connection, `crates/` the Rust code, `weights.json` how the bot judges a position, `e2e/` tests of the web page, `tuning/` records of past training.
- In the project folder, `README.md` and `room/README.md` tell more about everything above. `NOTES.md` says why things are the way they are.
- You may use, change and share this project, as long as you keep the notice that names its original creator, ch3ddarCh33se (the file `LICENSE`).
- The folder `development` next to this file is for whoever changes the program later, for example when TETR.IO changes something and the bot no longer gets into a room. You do not need it to play.
