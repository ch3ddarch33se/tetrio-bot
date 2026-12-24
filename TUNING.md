# Tuning

The `tune` binary (`crates/tuner`, package `tb-tuner`) tunes the bot's evaluation weights (`tb_bot::Weights`, 59
parameters, `score` included) per preset by SPSA self-play and writes the result into `weights.json` under the preset's key. Each
preset that has been tuned gets its own section below, written by the tuner between
`<!-- tuning:<preset>:start -->` / `<!-- tuning:<preset>:end -->` markers, with its curve plot in
`tuning/<preset>.svg`.

## Results of the 2026-12-08 runs

**In short.** Six runs tuned six presets from the hand-set seed weights. Five of them (`tetra-league-s2`, `classic`,
`royale`, `40l`, `blitz`) were ended by their wall-clock cap (NOTES.md §4) and did **not** meet the specification's
stop rule ("≥ 80% over ≥ 400 games", or +250 Elo). `quick-play` met the stop rule at iteration 50 with a fresh
400-game confirmation at 0.9375, but that figure is a pairwise altitude order in a same-piece race to the piece cap,
worth about 15% altitude, and the general `default` set scores the same against the seed there (*What the numbers
mean*). Every strength figure in this file is self-play on the local engine against the hand-set seed or another tuned
set: nothing was measured against other bots or human players, and the project has no adapter to TETR.IO's servers.
One use is pinned to the hand-set seed (2026-12-09): under Quick Play's Double Hole reversed mod both tuned sets lose
to the seed, so a game with that mod plays the seed (*Which set each preset plays*).

The whole tuning ran on 2026-12-08 from 14:09:04 to 20:07:39 (all six processes exited 0), on one 10-core Apple M4 (4
performance and 6 efficiency cores) with 10 threads in all: `tetra-league-s2` 4, `royale` 2, `quick-play` 2, `classic`
1, and `40l` then `blitz` one after the other on the last thread, all under `nice -n 15`. The runs used a frozen copy
of the release `tune` (md5 `2eae8f3f622b8a9d718ef734f9f0e9b8`) built from this tree. Every run started from the seed
set its preset played (`tuning/seed_weights.json`: `40l` and `blitz` their own, the others `default`) and was
validated against it, at the tuner's defaults (8 000 nodes per move, 3 PPS, 1 000-piece cap, 16 games per iteration,
seed 1) except the flags below.

Since then (`diff -r` of `crates/` and `arena/js/` against the tree the runs used) the code changed in six ways. The
engine's sources (`crates/engine/src`) and `crates/bot/src/sim.rs` changed in comments only (NOTES.md section numbers
in citations, a note on the O piece's kicks in `kicks.rs`, the header of `sim.rs`). The weight-set lookup gained
`WeightSets::for_rules` and `SEED_MODS` (`crates/bot/src/weights.rs`): unless a set is chosen by name, a game under
Quick Play's Double Hole reversed mod plays the hand-set seed (*Which set each preset plays*); its three callers use
it in place of `WeightSets::get(&rules.name)`: TBP's `rules` (`crates/bot/src/tbp.rs`), the arena's `match_new`
(`crates/wasm/src/lib.rs`) and `bench` (`crates/cli/src/bin/bench.rs`: a side without `set=` plays the set of the
game's rules, mods included, where it played the set named like `--preset` or the solo test), with doc comments in
`crates/cli/src/bin/tbp.rs` and `crates/wasm/src/lib.rs`. The tuner changed in its `--help` text and the handling of
a failed `--resume` (`crates/tuner/src/tune.rs`: it no longer leaves an empty directory), with its own tests of the
help text. The arena's **Start** button starts the game of a seed typed into the **Seed** field (`arena/js/main.js`,
with the weight-set menu's tooltip and a comment), and a bot worker answers a new `hello` message once loaded, or with
its error reply, the only report of a failed `tb.wasm` load (`arena/js/bot-worker.js`); until then its pool (`BotPool`
in `arena/js/game.js`) sends it nothing else, so that a worker still loading when its match ends is taken over by the
next pool or ends once loaded, not ended mid-load (NOTES.md §5). The rest are tests: `crates/bot/tests/files.rs` (the
weight files; the ignored provenance test below), `crates/tuner/src/report.rs` (its test of the `weights.json` update,
now independent of the shipped members), `crates/tuner/tests/e2e.rs` (the failed resume), `crates/bot/tests/tbp.rs`,
`crates/wasm/tests/bots.rs` and `bench.rs`'s own tests (the Double Hole reversed lookup), `crates/cli/tests/tbp.rs`
(its test of the workspace's `weights.json`, now independent of the shipped members), comments in
`crates/engine/tests`. The engine, the bot's search and evaluation and the tuner's game code are unchanged since the
runs.

The evidence ships with the project: each run's checkpoint and logs in `tuning/2026-12-08/<preset>/` (`state.json`,
`log.csv`, `tune.log`, unedited but for the root directory that a `tune.log` names, which is shortened here), the
curves `tuning/<preset>.svg`, the six runs' raw output `tuning/2026-12-08/weights.json` (its `default` member is still
the hand-set seed, because no run tunes `default`; its `tetra-league-s2` and `royale` members are those two runs'
sets), the hand-set seed `tuning/seed_weights.json`, and the per-preset sections at the end of this file, which the
tuner wrote (copied verbatim). The provenance test `weights_json_is_the_2026_12_08_result` in
`crates/bot/tests/files.rs` checks that `weights.json` is exactly that result: its six keys, each member equal value
for value to its source member in `tuning/2026-12-08/weights.json`. It is ignored, because the tuner's job is to
rewrite `weights.json` and a re-tune makes it fail; run it with
`cargo test -p tb-bot --test files -- --ignored weights_json_is_the_2026_12_08_result`. The default `cargo test`
checks only what holds for any tuned file: every weight file parses and validates, its keys are `default` or preset
names, an unknown name plays `default`, and the seed file's `default` is the built-in seed.

| run | seats | threads | cap | flags beyond the defaults | wall-clock | iterations | games (of them tuning) | what ended the run |
|---|---:|---:|---:|---|---:|---:|---:|---|
| `tetra-league-s2` | 2 | 4 | 360 min | — | 5:56:56 | 1 832 | 37 012 (29 312) | the wall-clock cap; the stop rule was not met (its two confirmations: 0.6525 at iteration 1025, 0.6225 at 1700) |
| `classic` | 2 | 1 | 360 min | `--stability 15` | 5:57:38 | 3 070 | 61 720 (49 120) | the wall-clock cap; the stop rule was not met (no periodic check reached 0.75, so no confirmation) |
| `royale` | 8 | 2 | 360 min | `--games-per-iter 8 --stability 10` | 4:53:14 | 99 | 1 292 (792) | the wall-clock cap, 67 min before it: one more iteration and the final validation no longer fitted; the stop rule was not met (one periodic check, 0.544) |
| `quick-play` | 4 | 2 | 360 min | `--games-per-iter 8 --stability 15` | 3:40:42 | 50 | 1 300 (400) | **the stop rule**: periodic check 0.9375 (100 games), then a fresh confirmation of 400 games at 0.9375 [0.909, 0.957] (≥ 80% over ≥ 400 games) |
| `40l` | 1 | 1 | 120 min | `--games-per-iter 64 --stability 10` | 1:57:50 | 122 | 10 108 (7 808) | the wall-clock cap; the stop rule was not met (best periodic check 0.650) |
| `blitz` | 1 | 1 | 240 min | `--games-per-iter 32 --stability 10` | 3:54:07 | 163 | 7 316 (5 216) | the wall-clock cap; the stop rule was not met: the periodic check at iteration 163 reached 0.800, its 400-game confirmation gave 0.695 |

Strength against the hand-set seed (`40l` and `blitz` against the seed's `40l` / `blitz`, the others against its
`default`). The final validation is the tuner's own (400 games on fresh seeds after the stop); the cross-checks were
played afterwards on fresh seeds by two independent measurers, one through `bench`, one through the tuner's game code;
"pooled" joins the final validation with them (for `royale` with the 100-game check only). 1v1 and solo figures are
win rates, `royale` and `quick-play` figures pairwise scores (*What the numbers mean*); brackets are 95% Wilson
intervals.

| run | final validation, 400 games | cross-check | pooled | shipped as |
|---|---|---|---|---|
| `tetra-league-s2` | 0.708 [0.661, 0.750], Elo +153 | 600 games 0.725 [0.688, 0.759] | 1 000 games 0.718 [0.689, 0.745], Elo +162 | **`default`** (no member `tetra-league-s2`) |
| `classic` | 0.660 [0.612, 0.705], +115 | 1 000 games 0.647 [0.617, 0.676] | 1 400 games 0.651 [0.625, 0.675], +108 | `classic` |
| `royale` (8 seats) | pairwise 0.566 [0.517, 0.613], +46; mean placement 4.24 of 8 | 100 games 0.5631 [0.4654, 0.6562]; 80 games 0.5763 [0.467, 0.679] | 500 games (final validation + the 100-game check) 0.5651 [0.5213, 0.6079], +45.5 | **not shipped**: `royale` plays `default` |
| `quick-play` (4 seats) | pairwise 0.929 [0.900, 0.951], +448; mean placement 1.64 of 4 | 200 games 0.9513 [0.912, 0.9735] | 600 games 0.9367 [0.9143, 0.9535], +468.0 | `quick-play` |
| `40l` | 0.631 [0.583, 0.677], +93 | 400 games 0.6075 [0.5588, 0.6541] | 800 games 0.6194 [0.5852, 0.6524], +84.6 | `40l` |
| `blitz` | 0.713 [0.666, 0.755], +158 | 400 games 0.68 [0.6328, 0.7238] | 800 games 0.6963 [0.6635, 0.7271], +144.1 | `blitz`, and `zen` as a copy |

The per-preset sections below were written by the tuner in the run root, where each run stored its set under its own
preset's key. In the shipped `weights.json` the `tetra-league-s2` run's set is the member **`default`**, and the
`royale` run's set is **not shipped**: it is kept only in `tuning/2026-12-08/weights.json` (member `royale`) and in
its checkpoint `tuning/2026-12-08/royale/state.json`.

### Which set each preset plays

A game plays the member of `weights.json` named exactly like its ruleset's `name`, else `default`, else the built-in
hand-set seed (`WeightSets::get` in `crates/bot/src/weights.rs`), in the arena (Weights menu on `auto`), `bench`, `tbp`
and as the tuner's start point. A preset edited in the rules editor keeps its name and therefore its set; an edited or
imported custom ruleset, a file without a name, any unknown name and an imported TETR.IO room config play `default`.
One exception, added on 2026-12-09 after the shipped sets were checked under each Quick Play mod: a ruleset with the
mod Double Hole reversed (`doublehole_reversed`, a reversed mod, so played alone) plays the hand-set seed (`Weights::default()`
= `default` of `tuning/seed_weights.json`), because both tuned sets that could play there lose to it (*Quick Play
mods* below). That is `WeightSets::for_rules` and `SEED_MODS` (`crates/bot/src/weights.rs`), used by the arena, `bench`
and `tbp`; a set chosen by name (Weights menu, `bench --a set=…`) is played as chosen. No preset is pinned to the
seed; the tuned sets were not edited.

| preset | set | why |
|---|---|---|
| `tetra-league-s2`, `tetra-league-s1`, `custom`, `enforced-delays`, `arcade`, `4wide`, `quickplay-legacy`, `royale`, and every edited, imported or unknown ruleset | `default` = the `tetra-league-s2` run's set | it beats the seed on its own preset (0.718 over 1 000 games), on every neighbouring preset but `arcade` (parity) and on all 24 custom-room variations measured (next table); in `royale` it does at least as well as the `royale` run's set (*Sets not shipped as tuned*) |
| `classic` | `classic` | the `default` set is not better than the seed there: 0.480 [0.431, 0.529] over 400 games; the `classic` run's set beats the seed 0.651 over 1 400 games and the `default` set 0.610 [0.561, 0.657] over 400 |
| `quick-play` | `quick-play` | it beats the `default` set 0.5900 [0.5208, 0.6558] over 200 games (4 seats) |
| `40l` | `40l` | its run (0.6194 over 800 games against the seed `40l`); the `default` set loses to it 0.150 [0.0931, 0.2328] over 100 games on `40l` |
| `blitz` | `blitz` | its run (0.6963 over 800 games against the seed `blitz`); the `default` set loses to it 0.080 [0.0411, 0.15] over 100 games on `blitz` |
| `zen` | `zen` = a value-for-value copy of `blitz` | no run of its own (*Zen*) |
| any ruleset with the mod `doublehole_reversed` (Quick Play) | the hand-set seed `default` | the `quick-play` set loses to it 0.4425 [0.400, 0.485] over 200 games and the `default` set 0.2825 [0.226, 0.339] over 100 (*Quick Play mods*) |

**The `default` set on other rulesets** (the `tetra-league-s2` run's set against the seed `default`, 1v1, 8 000 nodes):

| ruleset | games | win rate [95%] |
|---|---:|---|
| `tetra-league-s2` (pooled, above) | 1 000 | 0.718 [0.689, 0.745] |
| `custom` | 300 | 0.6767 [0.622, 0.727] |
| `tetra-league-s1` | 300 | 0.6067 [0.55, 0.66] |
| `quickplay-legacy` | 300 | 0.59 [0.534, 0.644] |
| `4wide` (176 of the 300 games adjudicated at the piece cap) | 300 | 0.56 [0.503, 0.615] |
| `enforced-delays` | 300 + 1 000 | 0.5333 [0.477, 0.589], then 0.569 [0.538, 0.599]; together 729 of 1 300 = 0.561 |
| `arcade` | 300 + 1 000 | 0.4967 [0.44, 0.553], then 0.518 [0.487, 0.549]; together 667 of 1 300 = 0.513: parity |
| `royale`, 8 seats (pairwise) | 400 | 0.5859 [0.5371, 0.6332] |
| `royale` rules with 4 seats (pairwise) | 100 | 0.5875 [0.4895, 0.679] |
| `quick-play`, 4 seats (pairwise) | 60 | 0.9375 |

Custom-room variations: preset `custom` with one rule changed, 300 games each (150 seeds, mirrored). The 22 one-change
variants — 20G; hold off; a 6-column board; the bags total mayhem, classic and 14-bag; one preview; fully messy and
fully clean garbage; the combo tables classic guideline, modern guideline and none; garbage multiplier 2; spins "all"
and T-spins only; the kick tables SRS and none; B2B chaining with surge off; garbage blocking none and limited
blocking; passthrough full; lock delay 8 frames at 1G — score from 0.5800 (T-spins only) to 0.7633 (fully clean
garbage), every 95% lower bound above 0.5, pooled 6 600 games 0.6567 [0.6451, 0.6680], Elo +112.7. The two lowest,
repeated on new seeds, over 600 games each: T-spins only 0.5917 [0.5519, 0.6303], 6 columns 0.5933 [0.5536, 0.6319].
Two combined variants: hold off + one preview + total mayhem 0.600 [0.5436, 0.6538]; 20G + all-spin + fully messy
garbage 0.700 [0.6459, 0.7491]. With blocking "none" both bots top out after a mean of 29 pieces and with multiplier 2
after 49, so those two rows measure an opener race. Not measured: the other bags, spin settings and kick tables, other
board heights, more than two players in a custom room.

### Other node budgets

The tuned sets against the seed away from the tuning budget of 8 000 nodes per move (cross-checks; games in brackets):

| set | lower budget | 8 000 nodes (pooled) | 32 000 nodes |
|---|---|---|---|
| `tetra-league-s2` (`default`) | 1 500 nodes: 0.5767 [0.52, 0.631] (300) | 0.718 | 0.605 [0.536, 0.67] (200) |
| `classic` | 1 500 nodes: 0.64 [0.584, 0.692] (300) | 0.651 | 0.6017 [0.545, 0.655] (300) |
| `royale` (pairwise, 8 seats) | 2 000 nodes: 0.5594 [0.434, 0.6776] (60) | 0.5651 | — |
| `quick-play` (pairwise, 4 seats) | 2 000 nodes: 0.9167 [0.8193, 0.9639] (60) | 0.9367 | — |
| `40l` | 2 000 nodes: 0.6075 [0.5384, 0.6725] (200) | 0.6194 | 0.57 [0.5007, 0.6367] (200) |
| `blitz` | 2 000 nodes: 0.715 [0.6488, 0.7731] (200) | 0.6963 | 0.655 [0.5868, 0.7174] (200) |

### Quick Play mods

The `quick-play` set against the hand-set seed `default` under Quick Play mods (4 seats, two per side, 8 000 nodes,
3 PPS, 1 000-piece cap; pairwise score with a 95% interval over the per-game scores). Cross-checks: messy + volatile
+ double hole 0.7042 [0.5792, 0.8045] and No Hold reversed (`nohold_reversed`) 0.6125 [0.486, 0.7254], 60 games each
(Wilson intervals). On 2026-12-09, one mod at a time, 40 games each unless noted, played with the tuner's game code
(the measurers' `xval` example, logs and per-game dumps kept outside the project; master seeds 8131 to 8143 for
`expert_reversed`, `nohold_reversed`, `messy_reversed`, `gravity_reversed`, `volatile_reversed`, `allspin_reversed`,
`expert`, `nohold`, `messy`, `gravity`, `volatile`, `doublehole`, `allspin` in that order):

| mod | pairwise [95%] | mod | pairwise [95%] |
|---|---|---|---|
| `expert` | 0.9125 [0.856, 0.970] | `expert_reversed` | 0.8875 [0.827, 0.948] |
| `nohold` | 0.9563 [0.914, 0.999] | `nohold_reversed` | 0.6125 [0.527, 0.698] |
| `messy` | 0.9313 [0.885, 0.978] | `messy_reversed` | 0.9437 [0.903, 0.985] |
| `gravity` | 0.9625 [0.929, 0.996] | `gravity_reversed` | 0.9688 [0.937, 1.000] |
| `volatile` | 0.7937 [0.703, 0.885] | `volatile_reversed` | 0.6062 [0.512, 0.701] |
| `doublehole` | 0.9688 [0.937, 1.000] | **`doublehole_reversed`**, 200 games | **0.4425 [0.400, 0.485]** |
| `allspin` | 0.6625 [0.570, 0.755] | `allspin_reversed` | 0.3937 [0.292, 0.496]; 200 games: 0.5062 [0.465, 0.548] |

`invisible` and `invisible_reversed` change rendering only. Under `doublehole_reversed` the seed wins on two
independent seed sets: 200 games above (master seed 8121; the tuner's coarser interval over W/D/L per game, as in
the tables above, is [0.375, 0.512]) and 160 games through `bench` (seeds 71 050 001 and up,
mean placement 2.70 against 2.30, pairwise 0.4016 [0.354, 0.450]; one auditor's run); the `default` set does worse
still (0.2825 [0.226, 0.339] over 100 games, master seed 8122; 2.96 against 2.04 over 160 `bench` games), so that mod
plays the seed. Under `allspin_reversed` the 40-game screen was below ½ but 200 games (master seed 8141) give parity,
and the `default` set scores 0.5825 [0.517, 0.648] over 100 games (8142) there: no pin. With `bench` (mean placement):

```sh
target/release/bench ffa --preset quick-play --mods doublehole_reversed --players 4 --a set=quick-play,level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --games 160 --seed 71050001
```


### Zen

`zen` had no run of its own (before the install it played the seed `default`; the seed file has no `zen` member). On
zen (both sides play the same seed alone; the higher score after exactly 1 000 locks wins): the tuned `blitz` set
against the seed `default` 0.765 [0.7016, 0.8184] over 200 games (mean score +3.6%), and against the `default` set
0.64 [0.5424, 0.7273] over 100 games (mean score 326 514 against 318 759); the seed `blitz` against the seed `default`
0.64 [0.5424, 0.7273] (100); the `default` set against the seed `default` 0.58 [0.4821, 0.672] (100). So `zen` plays
a value-for-value copy of the tuned `blitz` set (member `zen`).

### Sets not shipped as tuned

- **The `royale` run's set** is not shipped; `royale` plays `default`. Head to head it is not better than the `default`
  set: 0.4899 [0.4273, 0.5528] over 240 games at 8 seats and 0.4763 [0.4081, 0.5453] over 200 games with 4 seats.
  Against the seed the `default` set scores 0.5859 [0.5371, 0.6332] over 400 games at 8 seats (the `royale` set
  0.5651 over 500) and loses fewer seats than the seed (eliminated before the cap in 320 of those games: 504 of 1 280
  seats against the seed's 629 of 1 280), while the `royale` set loses more seats than the seed with 4 seats (120 of
  200 against 99 of 200, pairwise 0.555 [0.4574, 0.6486] over 100 games; the `default` set there 78 of 200 against
  101 of 200, 0.5875). The run had only 99 iterations. Its set stays reproducible from `tuning/2026-12-08/weights.json`
  (member `royale`) and its checkpoint.
- **The `tetra-league-s2` run's set** is shipped as `default`, not under its own name: a second copy could drift from
  it, and `tetra-league-s2` plays `default` anyway.
- **The hand-set seed** is no preset's set; it is the baseline in `tuning/seed_weights.json` and the built-in
  `Weights::default()` (unchanged), which the tools play when they find no `weights.json` and under Quick Play's
  Double Hole reversed mod (*Which set each preset plays*).
- The lowest score of a set against the seed where it plays is the `default` set's on `arcade`: 0.513 over 1 300
  games, parity. Under `doublehole_reversed` both tuned sets lost to the seed (*Quick Play mods*); that use plays the
  seed.

### What the numbers mean

- **1v1** (`tetra-league-s2`, `classic` and the other versus presets): win rate = (W + D/2) / N over mirrored seeds.
- **Solo** (`40l`, `blitz`, `zen`): the share of seeds on which the set's run is better than the seed's on the same
  pieces (fewer pieces to 40 lines, more points), ties ½. The absolute gains are small: `40l` 101.73 against 102.47
  mean pieces over 400 seeds, `blitz` +3.8% mean score over 400 seeds, `zen` +3.6% over 200.
- **Multi-player** (`royale`, `quick-play`): the tuner's *pairwise score*, the share of (tuned seat, seed seat) pairs in
  which the tuned seat placed better, ties ½. Its Elo (400·log10(p/(1 − p))) is computed from that share, so it is not
  a 1v1 Elo and not comparable with the 1v1 figures. In `royale` 94% of the 8-seat games reach the 1 000-piece cap and
  are placed by attack sent, then lower stack.
- **Quick Play** (`quick-play`, 4 seats): every seat gets the same piece sequence, the games run to the piece cap
  (`bench ffa` below: all 60 games adjudicated there; in one 70-game head-to-head 5 of 280 seats were eliminated) and
  the places go by final altitude. A small but steady edge therefore wins almost every pair: the pairwise 0.93 (Elo
  +448) stands for about 15% more altitude — one set on all four seats, mean final altitude 2 294.0 m against 1 999.3 m
  for the seed (+14.7%, 40 games each; 2 307.9 against 1 985.9 m in the headline check below) — and the Elo overstates
  the gap. The measurers found the same against the seed for the general `default` set: 0.9375 over 60 games at 4
  seats, and 0.9219 over 40 games at 8 seats (the `quick-play` set 0.9094). The `quick-play` set beats the `default`
  set 0.5900 over 200 games, with 2.0% more altitude (2 306.8 against 2 260.5 m over 140 of them). The repeated
  0.9375 and mean placement 1.625 are a quantised statistic, not reused seeds: with two seats per side, mean placement
  = 1.5 + 2·(1 − share).
- **Elo** everywhere is 400·log10(p/(1 − p)) of the score; the stopping sample (the confirmation that met the stop) is
  biased upward (*Validation* below), so quote the final validation or the pooled figure.

### Reproducing the headline from the shipped files

From the project root after `cargo build --release --workspace`; every command plays the shipped set (side A, the
preset's set by the rule above) against the hand-set seed (side B, from `tuning/seed_weights.json`). All are
node-bound and therefore reproducible bit for bit; the seeds (41 000 001 and up) were chosen for this check.

```sh
target/release/bench duel --preset tetra-league-s2 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 400 --seed 41000001
target/release/bench duel --preset classic --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 200 --seed 41010001
target/release/bench ffa --preset royale --players 8 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 60 --seed 41020001
target/release/bench ffa --preset quick-play --players 4 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-pieces 1000 --games 60 --seed 41030001
target/release/bench quickplay --players 4 --a level=max --nodes 8000 --pps 3 --threads 8 --max-frames 19999 --games 60 --seed 41040001
target/release/bench quickplay --players 4 --a file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --max-frames 19999 --games 60 --seed 41040001
target/release/bench solo --tests 40l --a level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41050001
target/release/bench solo --tests 40l --a file=tuning/seed_weights.json,set=40l,level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41050001
target/release/bench solo --tests blitz --a level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41060001
target/release/bench solo --tests blitz --a file=tuning/seed_weights.json,set=blitz,level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41060001
target/release/bench solo --tests zen --pieces 1000 --a level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41070001
target/release/bench solo --tests zen --pieces 1000 --a file=tuning/seed_weights.json,set=default,level=max --nodes 8000 --pps 3 --threads 8 --seeds 200 --seed 41070001
```

| preset | shipped set | result |
|---|---|---|
| `tetra-league-s2` | `default` | W269 D0 L131: A score 0.672 [0.625, 0.717], Elo +125; attack per piece 1.234 against 1.178 |
| `classic` | `classic` | W126 D1 L73: A score 0.632 [0.564, 0.696], Elo +94 |
| `royale`, 8 seats | `default` | mean placement 4.14 against 4.86 (expected 4.50); first places 40.0 against 20.0; 58 of 60 games adjudicated |
| `quick-play`, 4 seats | `quick-play` | mean placement 1.62 against 3.38 (expected 2.50); first places 57.0 against 3.0; all 60 games adjudicated by altitude |
| `quick-play`, one set on all 4 seats | `quick-play` / seed `default` | mean final altitude 2 307.9 m against 1 985.9 m (+16.2%) |
| `40l` | `40l` / seed `40l` | 101.67 against 102.57 mean pieces to 40 lines (best 100 / 100, worst 104 / 109) |
| `blitz` | `blitz` / seed `blitz` | mean score 729 033 against 706 116 (+3.2%) |
| `zen` | `zen` / seed `default` | score after 1 000 locks 327 684 against 314 776 (+4.1%) |

After the Double Hole reversed pin (a change to the weight-set lookup only), the `tetra-league-s2` line was played
again on fresh seeds (`--seed 81000001`, otherwise as above): W285 D0 L115, A score 0.713 [0.666, 0.755], Elo +158;
attack per piece 1.236 against 1.172.

`bench ffa` reports mean placement and first places, not the tuner's pairwise score; `bench solo` and `bench
quickplay` report means only, so these checks give no per-seed win rate for the solo modes.

### Curves at the cap, and continuing a run

Mean win rate of the periodic checks (100 games each, `tune.log`), in blocks of ten consecutive checks:

- `tetra-league-s2` was **still rising** when the cap ended it: 0.584 (iterations 25–250), 0.602, 0.630, 0.634, 0.671,
  0.684, and 0.704 over its last five checks (iterations 1625–1825). The run continued to iteration 2 250 showed no
  gain all the same (*2026-12-15*, below).
- `classic` rose slowly over its first 2 500 iterations (0.579 for iterations 25–250, 0.630 for 2275–2500), then
  levelled off (0.617, 0.616; its last two checks 0.710 and 0.670).
- `blitz`: 0.610 over its first ten checks, 0.700 over its last three — too few checks (13) to call a trend.
- `40l` was flat (0.593, then 0.599 over 19 checks); `royale` had one periodic check (0.544) in 99 iterations;
  `quick-play` stopped on the rule at its first check.

To continue the `tetra-league-s2` run from the project root, copy its checkpoint first (resuming in place rewrites the
shipped evidence in `tuning/2026-12-08/`) and give the minutes `<M>` to add:

```sh
mkdir -p tuning/runs && cp -R tuning/2026-12-08/tetra-league-s2 tuning/runs/ && nice -n 15 target/release/tune --resume --out tuning/runs/tetra-league-s2 --threads 4 --minutes <M>
```

It continues from iteration 1 832 exactly as an uninterrupted run would have and, like the original run, validates against the checkpoint's start
set, the hand-set seed `default`. It rewrites this file's `tetra-league-s2` section and `tuning/tetra-league-s2.svg`,
and when its final validation completes it writes the set into `weights.json` as a **new member `tetra-league-s2`**,
which then replaces `default` for that preset only (every other preset keeps playing `default`); to ship it as the
general set, move it to `default` by hand. `cargo test` stays green; only the ignored provenance test (*Results*)
then fails, as it should once `weights.json` is no longer the shipped result. The same holds for `royale` (it writes a
member `royale`).
The `quick-play` run cannot be continued: it has finished (criterion met, final validation complete), so `--resume`
reports "nothing to do" and changes nothing.

**2026-12-15: the `tetra-league-s2` run continued, no gain shown.** It ran from iteration 1 832 to 2 250 (45 800 games
in all); its checkpoint is `tuning/2026-12-15/tetra-league-s2/`. Its final validation against the hand-set seed gave
0.693 [0.646, 0.736] (the shipped set: 0.708 [0.661, 0.750]). Direct matches of the continued set against the shipped
`default`, 8 000 nodes a side, score [95 % interval]: `tetra-league-s2` 0.555 [0.506, 0.603] (W222 L178, seed 9150001)
and 0.482 [0.434, 0.531] (W193 L207, seed 9150999), pooled 0.519 over 800 games; `tetra-league-s1` 0.530 [0.461, 0.598]
(200 games), `custom` 0.475 [0.407, 0.544] (200), `enforced-delays` 0.535 [0.466, 0.603] (200), `arcade` 0.455 [0.387,
0.524] (200). The first match alone would have looked like a gain; the second did not repeat it. `weights.json` is
unchanged.

### New runs on the shipped tree, and tuning from the hand-set seed again

A new run from the project root (README, *Tuner*) starts from the set its preset plays now (its own member, else
`default`; `tune.rs`: `tb_cli::load_weights(&root, None)?.get(name)`) and is validated against that start set, not
against the hand-set seed. When its final validation adopts the set it writes a member named like the preset — for
`tetra-league-s2`, `royale` and the other presets without a member, a new member that replaces `default` for that
preset only — and rewrites the preset's section of this file and `tuning/<preset>.svg`. `cargo test` stays green; the
ignored provenance test (*Results*) then fails. To leave the project's files as shipped, a run can use a scratch root
instead: `--root` names a directory holding a `weights.json`; the checkpoint, the TUNING.md section and the curve go
there too. From the project root, with `<dir>` a scratch directory:

```sh
mkdir -p "<dir>" && cp weights.json "<dir>/weights.json" && nice -n 15 target/release/tune --root "<dir>" --preset tetra-league-s2 --threads 4 --minutes <M>
```

Such a run keeps its checkpoint in `<dir>/tuning/runs/<preset>/` (a file `STOP` there stops it). To resume it, give
`--root` again: `tune --resume --root "<dir>" --out "<dir>/tuning/runs/<preset>" --minutes <M>`. On `--resume` the
root is `--root`, else the project around the current directory, never the directory of `--out`: a resume without
`--root` writes its TUNING.md section, its curve and, once its final validation completes, its set into the project.

To tune from the hand-set seed again (as on 2026-12-08), give the run the seed file and the original run's flags (the
table above; here `classic`):

```sh
mkdir -p "<dir>" && cp tuning/seed_weights.json "<dir>/weights.json" && nice -n 15 target/release/tune --root "<dir>" --preset classic --stability 15 --threads 1 --minutes <M>
```

Such a run starts from the seed's set for the preset and repeats the original run's iterations exactly (same batch
scores; the thread count does not change results); only the wall-clock cap may end it at another iteration.

## Method

**Decision: SPSA** (simultaneous-perturbation stochastic approximation, Spall). With 59 parameters and a noisy,
expensive objective (a game result), SPSA needs two game batches per gradient estimate whatever the dimension, has a
convergence theory for noisy objectives, and runs as a fixed, deterministic loop that is easy to checkpoint. All
arithmetic is in units of each field's perturbation scale `s_i` (`Weights::fields()`), so one `a` and one `c` serve
fields of very different magnitude.

At iteration k ≥ 1: draw Δ ∈ {±1}^59, play a batch of games θ+ = θ + c_k·s∘Δ against θ− = θ − c_k·s∘Δ, and step
θ ← θ + a_k·score·s∘Δ with score ∈ [−1, 1] (positive when θ+ did better), a_k = a / (k + A)^0.602,
c_k = c / k^0.101. Fields with a valid range (probabilities and factors in [0, 1], non-negative thresholds and
factors; `Weights::bounds()` in `crates/bot/src/weights.rs`) are clamped after every step, and θ± are clamped too, so
only valid weights are ever played.

**Games.** Every seat is a `tb_bot::Driver` on a `versus::Match` through the bench harness (`tb_cli::play_match` /
`tb_cli::solo`, the same code `bench duel|ffa|solo|quickplay` runs): builtin `max` profile with a fixed node budget
per move (deterministic), the same PPS for every seat, adjudication after `--max-pieces` pieces exactly as the harness
does (topped-out seats by top-out frame, seats still in play by attack sent, then lower stack; Quick Play by final
altitude). Seeds come from the run's RNG; results are collected in job order, so they do not depend on the thread
count or on scheduling.

| preset kind | seats | one game | batch score |
|---|---|---|---|
| 1v1 (`Versus` presets, 2 players) | θ+ / θ− | every seed twice, seats swapped | (wins+ − wins−) / games, draws 0 |
| N-player (`royale`, or `--players N > 2`) | alternating θ+ / θ− | every seed twice, assignment rotated by one seat | mean over games of (mean placement θ− − mean placement θ+) / (N / 2) ∈ [−1, 1] |
| Quick Play (`quick-play`, default 4 seats) | alternating θ+ / θ− | every seed twice, rotated | the same, placement by final altitude after `--max-pieces` × 60/PPS frames |
| solo (`40l`: `Lines`, `blitz`: `Timed`, `zen`: score after the piece cap) | 1 | θ+ and θ− each play the seed alone | mean of sign(objective+ − objective−): fewer pieces to the line goal / more points by the time limit / more points after exactly `--max-pieces` locks (equal: 0); a run that does not reach its objective (tops out, misses the line goal within the piece cap, stops before the time limit or the piece cap) loses, two failed runs tie |

For two players the N-player formula reduces to the 1v1 one.

**Zen.** The `zen` preset (`presets::zen`) has no objective of its own (`Objective::None`): infinite stock, zen levels,
no lockout, no garbage. The tuner gives it one like Blitz's: both sides play the same seed alone for `--max-pieces`
locks (default 1 000) and the higher score wins, equal scores draw. The piece cap counts the locks the harness sees
(`tb_cli::Solo::locks`), not the game's `pieces()`: zen restarts the game's piece, line and garbage counters at every
zen level-up and at every revive (`Game::reset_stats`), so `pieces()` is well below the locks placed after the first
level (at 8 000 nodes a 1 000-piece run reaches zen level 10–12). *Decision on top-outs, from the engine:* in zen a
top-out is not the end of the run. `Game::lose_life` sees `infinite_stock` and pauses instead of ending the game; 90
frames later (`REVIVE_DELAY`) `Game::revive` empties the board and clears B2B, combo, hold and the stats, and play
goes on. The score, zen level and zen progress are kept, and `outcome()` stays `None`. The tuner therefore counts a
top-out only through what it costs in score: the lost stack, B2B chain and combo. There is no separate loss and no
lock-count penalty, because the pause costs frames, not pieces, and the run still gets its full `--max-pieces` locks.
A run that stops before the cap (the bot found no legal placement) has no score and loses, like a Blitz run that
stops before its time limit. In the measured batch below no run topped out.

**Validation.** The current θ plays the START weights (kept in the checkpoint) on fresh mirrored seeds:
`--validate-games` (default 100). Win rate = mean score in [0, 1] — (W + D/2)/N in 1v1, the share of won (tuned seat,
start seat) pairs in N-player games (also reported: the tuned seats' mean placement), better objective on the same
seed in solo (ties ½). Interval: 95% Wilson over the games; Elo = 400·log10(p/(1 − p)) of the win rate and of both
Wilson bounds. The two games of a mirrored pair are close to independent: measured on 400 1v1 games (θ+ vs θ−,
c = 2, 2 000 nodes) the within-pair correlation is +0.01 (design effect 1.01), and in N-player games the per-game
variance of the pairwise share is far below the binomial one (royale 8 seats: 0.050 against 0.245), so the Wilson
interval is right for 1v1 and conservative for N-player games.

- *When.* With `--validate-every V`: after every V-th iteration. By default: after the first iteration at which
  periodic checks and confirmations stay at most a fifth of the games played (final validations aside) — with 16
  games per iteration and 100-game checks that is every 25 iterations, and a 400-game confirmation postpones the
  next check by 100 iterations, so validation never costs more than 20% of the run.
- *Confirmation.* A periodic check at ≥ 75% triggers an immediate `--confirm-games` (default 400) confirmation on new
  seeds, whatever the size of the periodic check.
- *Stop criterion (the specification's).* The run stops when a confirmation of at least 400 games (whatever the
  flags) has a win rate of at least 0.80 (≥ 320 of 400), or an Elo of at least +250. The +250 Elo clause is a win
  rate of 0.808 and Elo is computed from the win rate, so a run that reaches +250 Elo has met the 80% clause already:
  the Elo clause never stops a run on its own (`tune --help` says so too). Only the confirmation is tested. The
  periodic check never stops a run, however large or good it is, and its games are not pooled into the confirmation.
  A final validation never stops a run either. Exact binomial probabilities (1v1 without draws, 100-game periodic
  checks, 400-game confirmations, the same true win rate at every check) that a set stops at one periodic check
  (P(check ≥ 75/100) × P(confirmation ≥ 320/400)) and within 5 / 20 / 50 checks:

  | true win rate | Elo | per check | 5 checks | 20 checks | 50 checks |
  |---:|---:|---:|---:|---:|---:|
  | 0.70 | +147 | 6.4·10⁻⁷ | 0.0003% | 0.001% | 0.003% |
  | 0.75 | +191 | 0.006 | 3.0% | 11% | 26% |
  | 0.77 | +210 | 0.061 | 27% | 72% | 96% |
  | 0.80 | +241 | 0.48 | 96% | 100% | 100% |
  | 0.82 | +263 | 0.84 | 100% | 100% | 100% |
  | 0.85 | +301 | 0.99 | 100% | 100% | 100% |

  **The stopping sample is biased upward.** The run is retested until one confirmation crosses 0.80, so the sample
  that stopped it is selected for being high. A set really at 77% stops within 20 checks 72% of the time, and its
  stopping confirmation then averages 0.808 (at a true 0.75: 0.806; at 0.80: 0.815). Do not quote the stopping
  sample as the tuned set's strength. **Quote the final validation**, which is played after the stop on 400 fresh
  seeds; its sd is about 0.02 at these win rates. A run that stops on the criterion with a final validation below
  0.80 has met the specification's stopping rule but has not shown 80%.

- *Final validation.* Whatever ended the loop, a final validation of `--confirm-games` games is played on seeds of its
  own (a stream per iteration, independent of the periodic and confirmation seeds), so the reported final numbers are
  not the sample that triggered the stop. The preset's section reports the final validation as the result, and shows
  the confirmation that met the criterion beside it, labelled "stopping sample" (also in its validation table). The
  tuned set goes into `weights.json` only after a final validation whose interval does not lie below ½; otherwise
  (or without a final validation, e.g. a stop before the first iteration) `weights.json` is left alone and the
  TUNING.md section says why.

**Stopping.** The loop ends at the criterion, at `--iterations K`, at a file `DIR/STOP`, or at `--minutes M`, a
wall-clock cap on the whole session including the final validation: an iteration (with its periodic check, if due)
starts only if it and the final validation fit in the remaining time at the session's measured seconds per game
(+25%). A STOP file, or a batch overrunning the time left for it, also cuts the batch short between games (games in
progress finish, no new one starts): the iteration is abandoned and the checkpoint stays at the one before, so
`--resume` replays it exactly. The final validation then runs until the cap; touching `DIR/STOP` again cuts it short
too. A final validation cut short reports the complete mirrored pairs it played (a prefix of its seeds, so not a
selection by game length) but changes nothing in `weights.json`: only a complete final validation (`--confirm-games`
games) can adopt the tuned set; `--resume --iterations <k>` of such a run plays it again in full. The overrun past the cap is at most the games in progress (one game per thread).

**Checkpoint and resume.** `DIR/state.json` is rewritten after every iteration (written to a temporary file, synced,
renamed, directory synced): settings (including a, c, A), start θ, θ (as f64 numbers, so every f32 reloads bit for
bit), k, both RNG states (Δ and batch seeds; periodic / confirmation seeds), total wall-clock, the per-iteration
history (k, batch score, |step| in scale units, wall seconds) and all validations. `--resume` continues from it and
produces the same θ sequence, batch scores and periodic / confirmation validations as an uninterrupted run (tested,
also with a different thread count); a session's final validation draws its own seeds, so the only trace of an
interruption is that extra `final` row. Resuming a run that has finished (its final validation complete, and the
criterion met or the `--iterations` limit reached) plays nothing and changes nothing. A run killed during the final validation that follows a criterion stop
leaves the checkpoint of its stopping iteration, whose last validation is the confirmation that met the stop:
`--resume` recognises it, does not tune further, and plays only that final validation (same iteration, same
seeds), so it writes the same `weights.json` as the uninterrupted run (tested). Settings flags given with `--resume` must match the checkpoint. `DIR/log.csv`
(one row per iteration and per validation) is rewritten from the checkpoint each time, so it always matches it;
`DIR/tune.log` is an append-only session log (it also notes abandoned iterations).

**Outputs.** On stop: the tuned set replaces the preset's key in `<root>/weights.json` (see *Final validation*; the
member is replaced in place or appended, every other key's text is untouched), this file's section for the preset is
(re)written, and `tuning/<preset>.svg` shows the validation win rates with their intervals and the batch-score moving
average against the iteration. Runs that share a root write these one at a time (an OS lock on `tuning/.lock`,
released also when a process dies) and replace each file atomically, so concurrent runs keep each other's keys and
sections and a reader never sees a partly written file. `<root>` = `--root`, else the nearest ancestor of the current
directory whose `Cargo.toml` declares `[workspace]` (`tb_cli::find_root`; unlike the arena, no `arena/` directory is
required and there is no fallback). stdout gets one line per iteration;
`DIR` defaults to `<root>/tuning/runs/<preset>` (ignored by `tuning/.gitignore`).

### Command line

```
tune --preset <name> [--players N] [--threads T=1] [--nodes N=8000] [--pps F=3] [--minutes M] [--iterations K]
     [--games-per-iter G=16] [--max-pieces P=1000] [--a A=1] [--c C=1] [--stability A=50] [--validate-every V=auto]
     [--validate-games N=100] [--confirm-games N=400] [--seed S=1] [--out DIR] [--root DIR] [--resume]
```

`--players` defaults to 2 (versus presets), 8 (`royale`), 4 (`quick-play`), 1 (solo: `40l`, `blitz`, `zen`); match
presets take 2–99. `--games-per-iter` defaults to 16 for every preset, `zen` included (see *Recommended runs*).
`--max-pieces` is the adjudication cap for matches, Quick Play's frame limit (× 60/PPS), the piece cap for 40L's line
goal and the exact length of a zen run. `tune --help` prints this usage with the solo objectives and the stop rule.
`--games-per-iter`, `--validate-games` and `--confirm-games` must be even for match presets (mirrored pairs; an
odd size is refused rather than rounded up). With no `--minutes` / `--iterations` the run goes
on until the criterion or a `STOP` file. A new run starts from `weights.json`'s set for the preset (falling back to
`default`). Validation sizes below 100 / 400 games are accepted for tests and smoke runs (the preset's section then
says it is not a tuning result), but only a confirmation of at least 400 games can stop a run. `--threads` does not change any result, so a run may be resumed with another count.

### Calibration of c and a

`c` (perturbation size in scale units) was measured on `tetra-league-s2`, 2 000 nodes, 3 PPS: for each c, 12 random
Δ, each played as two independent 16-game mirrored batches of θ+ vs θ− (the covariance of the two batch scores over Δ
is the part of the score that depends on Δ — the signal — the rest is game noise) plus 8 games of θ+ against the
start weights:

| c | score sd | signal variance | noise variance | signal share | θ+ vs start |
|---:|---:|---:|---:|---:|---:|
| 0.5 | 0.242 | 0.006 | 0.050 | 0.11 | 0.458 |
| 1 | 0.283 | 0.037 | 0.045 | 0.46 | 0.427 |
| 2 | 0.354 | 0.084 | 0.044 | 0.67 | 0.427 |

At c = 0.5 the score is almost pure noise. From c = 1 to 2 the signal variance grows 2.3× instead of 4×: the win
probability saturates and the estimate stops being a local gradient, while the perturbed bots are already about 50 Elo
weaker than the start (0.43). **Default c = 1**: the largest c in the linear range, signal about as large as the noise
of a 16-game batch.

`a` sets the step: per coordinate a_k·score (scale units). With A = 50 and ~1 000 iterations (a run of 6–7 hours at
8 000 nodes on 4 free cores, periodic validation included) Σa_k ≈ 28·a and √Σa_k² ≈ 1.0·a. The measured score sd is 0.28
and the signal variance 0.037 over the 58 fields of the time, i.e. a typical per-field gradient component of √(0.037/58)
≈ 0.025 per scale unit: the noise-driven random walk then spreads each field by ≈ 0.28·a scale units over the run, while
a typical true gradient moves it by ≈ 28·a·0.025 ≈ 0.7·a (a strong one ~2·a). **Default a = 1, A = 50** (A ≈ 5–10% of
the expected iterations): first steps of ≈ 0.02 scale units per field (stable), a drift of 1–2 scale units on the fields
that matter, noise spread ≈ 0.3 units. For much longer runs a can stay (the noise spread converges, the drift keeps
growing); raise A to ~10% of the expected iterations.

### Throughput

CPU seconds per game (Apple M4, release build). The 1 000–4 000-node columns are from the first measurements, the
8 000-node column from one-iteration probes on 7 December (user time over all games of the session, final validation
included; machine at load 37–63, so wall-clock rates were only 0.5–1.6 cores' worth with 4 threads):

| games | 1 000 nodes | 2 000 | 4 000 | 8 000 |
|---|---:|---:|---:|---:|
| 1v1 `tetra-league-s2` (392 / 454 / 523 / 537 pieces per seat) | 0.56 | 1.12 | 2.45 | 4.6 |
| 1v1 `custom` | | | | 4.6 |
| 8-seat `royale` FFA, 1 000-piece cap | | 6.3 | 13.2 | 28 |
| 4-seat `quick-play`, 1 000 pieces (20 000 frames) | | 4.8 | 8.8 | 17.8 |
| tuner solo game = two runs on one seed: `40l` / `blitz` | | | | 0.71 / 2.28 |
| tuner zen game = two 1 000-piece runs on one seed (`zen_batch`, 7 December, load 35–40) | | | | 10.1 |

Seconds per iteration on T free cores ≈ games per iteration × CPU seconds per game / T (the batch waits for its last
game: 98% efficiency at 4 threads on 16 duels). Results do not depend on T, so a run can be resumed with another
thread count when the machine gets busier or freer.

Searches below 8 000 nodes skip the bag-expectation tail (`search::MIN_TAIL_BUDGET`); at 8 000 nodes the 1v1 bot
sends 1.05 attack per piece against 0.91 at 4 000. Every deployed level from `hard` up searches with the tail (so do
the training levels from `train-b` up), so the default node budget is 8 000: the smallest budget that plays the same
search as the deployed bot.

### Smoke runs

7 December, release build, `nice -n 15`, 3 threads, `--minutes 3`, each on a scratch `--root` holding a copy of
`weights.json` (the workspace's `weights.json` stayed byte-identical: checked with `cmp`). The machine was at load
40–80, so wall-clock rates are about one core's worth.

- `tetra-league-s2`, defaults (8 000 nodes, 16 games, 1 000 pieces) with `--validate-every 1 --validate-games 4
  --confirm-games 8`: iteration 1 took 86.3 s (batch score +0.500, |step| 0.354, the same bits as the first
  iteration of every earlier smoke run), followed by a 4-game periodic check at 0.500. With no time left for another
  iteration plus the final validation at the measured pace, the loop stopped. The 8-game final validation came out
  at 0.125 [0.022, 0.471], so the weaker-set guard left the run root's `weights.json` unchanged and the section says
  why. 28 games, 1:51 wall-clock.
- `zen` with the defaults (8 000 nodes, 16 games, 1 000 pieces) and `--validate-every 1 --validate-games 8
  --confirm-games 8`: iteration 1 (batch score +0.625: 13–3, the same games as the measured batch below) took 186 s
  with its periodic check at load 82. The first iteration is not budgeted, so it overran the cap and the final
  validation got no time (a known limit: weights.json unchanged, "no final validation"). 24 games, 3:06.
- `zen` with `--max-pieces 250 --validate-every 2 --validate-games 8 --confirm-games 16`: three iterations of 28–51 s
  (scores +0.125, +1.000, +0.250), an 8-game periodic check at iteration 2 (0.125) and a 16-game final validation
  at iteration 3 (0.688 [0.444, 0.858], Elo +137). The zen member was appended to the run root's `weights.json`
  with the other members' text unchanged, and the TUNING.md section and SVG were written. 72 games, 2:23 (the
  loop stopped early because the next iteration and the final validation would not have fit in the cap).

At 8 000 nodes and the same seeds, 1 and 4 threads gave identical checkpoints (θ, both RNGs, scores, validations) for
a 1v1 and an 8-seat royale iteration. For zen the e2e tests check resume (bit for bit, with another thread count)
and determinism at 200 nodes.

### Recommended runs

From the workspace root, after `cargo build --release -p tb-tuner`. `<M>` is the wall-clock budget in minutes; it
includes the final 400-game validation (the run reserves time for it). `--threads` is the run's share of the machine
(at most 4 per run on a shared machine; results do not depend on it, so `touch tuning/runs/<preset>/STOP` and
`--resume` with another count rebalances). These commands tune the project itself: a finished run changes the shipped
`weights.json` (*New runs on the shipped tree, and tuning from the hand-set seed again*, under *Results*); add `--root`
with a copy to keep it. Iteration times below are those of the 2026-12-08 runs (console output for the batch alone,
`state.json` history for the average with periodic checks and confirmations), measured with all six runs sharing the
10 cores at the thread counts given; time per iteration scales about inversely with the thread count.

- `tetra-league-s2` 1v1: `nice -n 15 target/release/tune --preset tetra-league-s2 --threads 2 --minutes <M>` — the
  defaults (8 000 nodes, 16 games, a = c = 1, A = 50, validation by the one-fifth rule). The 2026-12-08 run at 4
  threads: 9.5 s per iteration for the batch, 11.6 s with its validations, 1 832 iterations in 6 h; at 2 threads
  about twice that. A = 50 suits runs of about 500–1 000 iterations, i.e. `<M>` of about 3–6.5 h at 2 threads; for a
  longer run raise `--stability` (the 2026-12-08 run kept A = 50 over 1 832 iterations).
- `custom` 1v1: `nice -n 15 target/release/tune --preset custom --threads 2 --minutes <M>` — the same settings and
  cost.
- `classic` 1v1 (no command of its own; the 2026-12-08 run used `--threads 1 --stability 15`): 5.6 s per iteration
  for the batch, 7.0 s with validations at 1 thread, 3 070 iterations in 6 h.
- `royale` 8-seat FFA: `nice -n 15 target/release/tune --preset royale --threads 2 --games-per-iter 8 --stability 30
  --minutes <M>` — a game costs 6× a duel but compares 16 seat pairs, so 8 games per iteration carry about the signal
  of 16 duels. The 2026-12-08 run (2 threads, `--stability 10`): 116 s per iteration for the batch, 129 s with its one
  periodic check, 99 iterations; its final 400-game validation took 80 min, so give `<M>` well above that. A = 30 is
  5–10% of the 300–600 iterations of a 10–20 h run at 2 threads.
- `quick-play` (4 seats, placement by altitude after 1 000 pieces): `nice -n 15 target/release/tune --preset
  quick-play --threads 2 --games-per-iter 8 --stability 30 --minutes <M>`. The 2026-12-08 run (2 threads,
  `--stability 15`): 89 s per iteration for the batch (187 s on average over its 50 iterations, the 100-game check and
  the 400-game confirmation at iteration 50 included); its final validation took 65 min.
- `40l`: `nice -n 15 target/release/tune --preset 40l --threads 1 --games-per-iter 64 --minutes <M>` — a solo game is
  one sign, so batches are larger. The 2026-12-08 run (1 thread, `--stability 10`): 45 s per iteration for the batch,
  56 s with validations, 122 iterations in 2 h.
- `blitz`: `nice -n 15 target/release/tune --preset blitz --threads 1 --games-per-iter 32 --minutes <M>`. The
  2026-12-08 run (1 thread, `--stability 10`): 63 s per iteration for the batch, 82 s with validations, 163
  iterations in 4 h.
- `zen` (score after exactly 1 000 locks, higher wins): `nice -n 15 target/release/tune --preset zen --threads 2
  --minutes <M>`. The defaults are 1 player and 16 games per iteration. About 81 s per iteration at 2 threads
  (10.1 CPU s per game: two 1 000-piece runs), so A = 50 suits runs of about 500 iterations, i.e. `<M>` of 10–12 h.
  The final 400-game validation takes about 34 min at 2 threads. *Why 16 games:* one measured batch, the first
  iteration of a new run (seed 1, 8 000 nodes, 3 threads, load 35–40, `cargo run --release -p tb-tuner --example
  zen_batch`), played 16 games in 74 s wall (0.215 games/s, 162 CPU s). There were no ties and no top-outs; scores
  ran from 232 000 to 319 000 (mean 276 000, sd 21 000, zen levels 10–12). The batch score was +0.625 (13–3) with
  a per-game sign sd of 0.81 around it. The shared seed removes little noise: the two sides' scores on a seed
  correlate at +0.32. 16 games give a batch noise variance of 0.81²/16 = 0.041, close to the 0.045 of the 1v1
  default for which a and c were calibrated; 8 games would double it, and 32 would double the cost for a 30%
  smaller sd. One batch shows that the noise is near the 1v1 level. It cannot show how large the average signal
  is, so a and c are the 1v1 calibration's.

Together these use 12 threads; on a machine shared with other work, lower the counts (every run keeps its results).
For a run expected to be much longer or shorter than the iteration counts above, set `--stability` to about 5–10% of
the expected iterations (`<M>` × 60 / seconds per iteration); it is fixed at the start of a run.

<!-- tuning:40l:start -->
## `40l`

Settings: 1 players, 8000 nodes per move, 3 PPS, 64 games per iteration (each seed played alone by both sides), piece cap 1000 (line goals and zen); a = 1, c = 1, A = 10; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 1 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 1:57:50, 122 iterations (final a_k = 0.0529, c_k = 0.6156), 10108 games played (7808 tuning, 2300 validation). Stop: wall-clock cap (120 min).

Final validation (iteration 122, fresh seeds, tuned against start): 400 games: win rate 0.631 [0.583, 0.677], Elo +93 [+58, +129].

weights.json: the tuned set is stored under `40l`.

![40l tuning curve](tuning/40l.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 7 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 13 | periodic | 100 | 0.545 | [0.448, 0.639] | +31 | [-37, +99] | – |
| 19 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 25 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 32 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 38 | periodic | 100 | 0.565 | [0.467, 0.658] | +45 | [-23, +114] | – |
| 44 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 50 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 57 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 63 | periodic | 100 | 0.585 | [0.487, 0.677] | +60 | [-9, +128] | – |
| 69 | periodic | 100 | 0.585 | [0.487, 0.677] | +60 | [-9, +128] | – |
| 75 | periodic | 100 | 0.575 | [0.477, 0.667] | +53 | [-16, +121] | – |
| 82 | periodic | 100 | 0.635 | [0.537, 0.723] | +96 | [+26, +166] | – |
| 88 | periodic | 100 | 0.605 | [0.507, 0.695] | +74 | [+5, +143] | – |
| 94 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 100 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 107 | periodic | 100 | 0.625 | [0.527, 0.714] | +89 | [+19, +159] | – |
| 113 | periodic | 100 | 0.545 | [0.448, 0.639] | +31 | [-37, +99] | – |
| 119 | periodic | 100 | 0.585 | [0.487, 0.677] | +60 | [-9, +128] | – |
| 122 | final | 400 | 0.631 | [0.583, 0.677] | +93 | [+58, +129] | – |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `clear1` | 0 | 0.626363 | +0.6264 | +1.57 |
| `overhangs` | -0.6 | -0.50199676 | +0.0980 | +0.65 |
| `pc_hint` | 0 | -0.15485242 | -0.1549 | -0.62 |
| `tanked` | -0.5 | -0.4078352 | +0.0922 | +0.61 |
| `covered` | -0.25 | -0.21368648 | +0.0363 | +0.61 |
| `clear2` | 0 | 0.17348528 | +0.1735 | +0.58 |
| `i_deps` | -1.5 | -1.3286917 | +0.1713 | +0.57 |
| `soft_drop` | -0.5 | -0.47195885 | +0.0280 | +0.56 |
| `b2b_level` | 0 | 0.08351811 | +0.0835 | +0.56 |
| `bumpiness` | -0.15 | -0.11700979 | +0.0330 | +0.55 |

<!-- tuning:40l:end -->

<!-- tuning:quick-play:start -->
## `quick-play`

Settings: 4 players, 8000 nodes per move, 3 PPS, 8 games per iteration (mirrored), adjudication after 1000 pieces; a = 1, c = 1, A = 15; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 2 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 3:40:42, 50 iterations (final a_k = 0.0810, c_k = 0.6736), 1300 games played (400 tuning, 900 validation). Stop: criterion met: confirmation of 400 games at win rate 0.938, Elo +470 (stop at a win rate of 0.8 or +250 Elo).

Final validation (iteration 50, fresh seeds, tuned against start): 400 games: win rate 0.929 [0.900, 0.951], Elo +448 [+382, +514], mean placement 1.64.

Stopping sample (confirmation after iteration 50, the sample that met the stop): 400 games: win rate 0.938 [0.909, 0.957], Elo +470 [+401, +540], mean placement 1.62. It is biased upward: confirmations are retested until one crosses the line, so the final validation above, on fresh seeds, is the number to quote.

weights.json: the tuned set is stored under `quick-play`.

![quick-play tuning curve](tuning/quick-play.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 50 | periodic | 100 | 0.938 | [0.872, 0.971] | +470 | [+333, +608] | 1.62 |
| 50 | confirmation (stopping sample) | 400 | 0.938 | [0.909, 0.957] | +470 | [+401, +540] | 1.62 |
| 50 | final | 400 | 0.929 | [0.900, 0.951] | +448 | [+382, +514] | 1.64 |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `attack` | 1 | 0.6991352 | -0.3009 | -1.50 |
| `cancel` | 0.8 | 0.5533764 | -0.2466 | -1.23 |
| `garbage_active` | -0.8 | -0.5746961 | +0.2253 | +1.13 |
| `b2b_level` | 0.5 | 0.66521835 | +0.1652 | +1.10 |
| `surge` | 0.4 | 0.5080021 | +0.1080 | +1.08 |
| `emergency_setup` | 0.3 | 0.39296573 | +0.0930 | +0.93 |
| `covered` | -0.25 | -0.19788124 | +0.0521 | +0.87 |
| `reward_decay` | 0.95 | 0.9670001 | +0.0170 | +0.85 |
| `tanked` | -0.5 | -0.38037738 | +0.1196 | +0.80 |
| `hold` | -0.02 | -0.035364307 | -0.0154 | -0.77 |

<!-- tuning:quick-play:end -->

<!-- tuning:royale:start -->
## `royale`

Settings: 8 players, 8000 nodes per move, 3 PPS, 8 games per iteration (mirrored), adjudication after 1000 pieces; a = 1, c = 1, A = 10; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 2 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 4:53:14, 99 iterations (final a_k = 0.0594, c_k = 0.6287), 1292 games played (792 tuning, 500 validation). Stop: wall-clock cap (360 min).

Final validation (iteration 99, fresh seeds, tuned against start): 400 games: win rate 0.566 [0.517, 0.613], Elo +46 [+12, +80], mean placement 4.24.

weights.json: the tuned set is stored under `royale`.

![royale tuning curve](tuning/royale.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 50 | periodic | 100 | 0.544 | [0.447, 0.639] | +31 | [-37, +99] | 4.32 |
| 99 | final | 400 | 0.566 | [0.517, 0.613] | +46 | [+12, +80] | 4.24 |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `row_transitions` | -0.12 | -0.14093445 | -0.0209 | -0.70 |
| `magnet` | 1 | 0.93424386 | -0.0658 | -0.66 |
| `target_hysteresis` | 2 | 2.2857037 | +0.2857 | +0.57 |
| `danger_span` | 0.35 | 0.32201076 | -0.0280 | -0.56 |
| `spin_cavity` | 1 | 1.139882 | +0.1399 | +0.56 |
| `garbage_travel` | -0.3 | -0.34168294 | -0.0417 | -0.52 |
| `bumpiness_sq` | -0.06 | -0.067538016 | -0.0075 | -0.50 |
| `attack` | 1 | 0.9060565 | -0.0939 | -0.47 |
| `surge` | 0.4 | 0.44657406 | +0.0466 | +0.47 |
| `kill_margin_far` | 4 | 3.5622115 | -0.4378 | -0.44 |

<!-- tuning:royale:end -->

<!-- tuning:blitz:start -->
## `blitz`

Settings: 1 players, 8000 nodes per move, 3 PPS, 32 games per iteration (each seed played alone by both sides), piece cap 1000 (line goals and zen); a = 1, c = 1, A = 10; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 1 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 3:54:07, 163 iterations (final a_k = 0.0449, c_k = 0.5978), 7316 games played (5216 tuning, 2100 validation). Stop: wall-clock cap (240 min).

Final validation (iteration 163, fresh seeds, tuned against start): 400 games: win rate 0.713 [0.666, 0.755], Elo +158 [+120, +195].

weights.json: the tuned set is stored under `blitz`.

![blitz tuning curve](tuning/blitz.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 13 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 25 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 38 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 50 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 63 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 75 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 88 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 100 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 113 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 125 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 138 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 150 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 163 | periodic | 100 | 0.800 | [0.711, 0.867] | +241 | [+157, +325] | – |
| 163 | confirmation | 400 | 0.695 | [0.648, 0.738] | +143 | [+106, +180] | – |
| 163 | final | 400 | 0.713 | [0.666, 0.755] | +158 | [+120, +195] | – |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `tsd` | 4 | 5.0544972 | +1.0545 | +1.76 |
| `height` | -0.35 | -0.27935854 | +0.0706 | +0.88 |
| `row_transitions` | -0.12 | -0.14561561 | -0.0256 | -0.85 |
| `clear4` | 4 | 3.5078888 | -0.4921 | -0.82 |
| `bumpiness` | -0.25 | -0.20942372 | +0.0406 | +0.68 |
| `tspin_mini` | -1 | -1.1982901 | -0.1983 | -0.66 |
| `emergency_clear` | 2 | 1.813314 | -0.1867 | -0.62 |
| `well_center` | -0.3 | -0.23857737 | +0.0614 | +0.61 |
| `tspin2` | 4 | 4.359223 | +0.3592 | +0.60 |
| `b2b_break` | -4 | -3.6520033 | +0.3480 | +0.58 |

<!-- tuning:blitz:end -->

<!-- tuning:tetra-league-s2:start -->
## `tetra-league-s2`

Settings: 2 players, 8000 nodes per move, 3 PPS, 16 games per iteration (mirrored), adjudication after 1000 pieces; a = 1, c = 1, A = 50; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 4 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 5:56:56, 1832 iterations (final a_k = 0.0107, c_k = 0.4682), 37012 games played (29312 tuning, 7700 validation). Stop: wall-clock cap (360 min).

Final validation (iteration 1832, fresh seeds, tuned against start): 400 games: win rate 0.708 [0.661, 0.750], Elo +153 [+116, +191].

weights.json: the tuned set is stored under `tetra-league-s2`.

![tetra-league-s2 tuning curve](tuning/tetra-league-s2.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 25 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 50 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 75 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 100 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 125 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 150 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 175 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 200 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 225 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 250 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 275 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 300 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 325 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 350 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 375 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 400 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 425 | periodic | 100 | 0.520 | [0.423, 0.615] | +14 | [-54, +82] | – |
| 450 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 475 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 500 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 525 | periodic | 100 | 0.730 | [0.636, 0.807] | +173 | [+97, +249] | – |
| 550 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 575 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 600 | periodic | 100 | 0.670 | [0.573, 0.754] | +123 | [+51, +195] | – |
| 625 | periodic | 100 | 0.510 | [0.413, 0.606] | +7 | [-61, +75] | – |
| 650 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 675 | periodic | 100 | 0.600 | [0.502, 0.691] | +70 | [+1, +139] | – |
| 700 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 725 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 750 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 775 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 800 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 825 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 850 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 875 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 900 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 925 | periodic | 100 | 0.710 | [0.615, 0.790] | +156 | [+81, +230] | – |
| 950 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 975 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 1000 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 1025 | periodic | 100 | 0.750 | [0.657, 0.825] | +191 | [+113, +269] | – |
| 1025 | confirmation | 400 | 0.652 | [0.605, 0.698] | +109 | [+74, +145] | – |
| 1150 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 1175 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 1200 | periodic | 100 | 0.720 | [0.625, 0.799] | +164 | [+89, +239] | – |
| 1225 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 1250 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 1275 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1300 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1325 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 1350 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 1375 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 1400 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1425 | periodic | 100 | 0.720 | [0.625, 0.799] | +164 | [+89, +239] | – |
| 1450 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 1475 | periodic | 100 | 0.720 | [0.625, 0.799] | +164 | [+89, +239] | – |
| 1500 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 1525 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1550 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 1575 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 1600 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 1625 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 1650 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 1675 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1700 | periodic | 100 | 0.780 | [0.689, 0.850] | +220 | [+138, +301] | – |
| 1700 | confirmation | 400 | 0.623 | [0.574, 0.669] | +87 | [+52, +122] | – |
| 1825 | periodic | 100 | 0.730 | [0.636, 0.807] | +173 | [+97, +249] | – |
| 1832 | final | 400 | 0.708 | [0.661, 0.750] | +153 | [+116, +191] | – |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `spin_cavity` | 1 | 1.4793712 | +0.4794 | +1.92 |
| `attack` | 1 | 0.7018396 | -0.2982 | -1.49 |
| `row_transitions` | -0.12 | -0.16125575 | -0.0413 | -1.38 |
| `tspin2` | 3 | 2.2108982 | -0.7891 | -1.32 |
| `reward_decay` | 0.95 | 0.9753876 | +0.0254 | +1.27 |
| `overhangs` | -0.6 | -0.41166073 | +0.1883 | +1.26 |
| `holes` | -2 | -2.4853017 | -0.4853 | -1.21 |
| `height_3q` | -0.8 | -0.5635545 | +0.2364 | +1.18 |
| `safe_height` | 0.45 | 0.5031679 | +0.0532 | +1.06 |
| `surge` | 0.4 | 0.4837569 | +0.0838 | +0.84 |

<!-- tuning:tetra-league-s2:end -->

<!-- tuning:classic:start -->
## `classic`

Settings: 2 players, 8000 nodes per move, 3 PPS, 16 games per iteration (mirrored), adjudication after 1000 pieces; a = 1, c = 1, A = 15; validation whenever it keeps validation at most a fifth of the games (100 games, confirmation and final 400 games); seed 1; 1 threads. The run stops at a confirmation (fresh seeds after a periodic check of at least 75%) of at least 400 games whose win rate is at least 0.8 or whose Elo is at least +250.

Wall-clock 5:57:38, 3070 iterations (final a_k = 0.0079, c_k = 0.4444), 61720 games played (49120 tuning, 12600 validation). Stop: wall-clock cap (360 min).

Final validation (iteration 3070, fresh seeds, tuned against start): 400 games: win rate 0.660 [0.612, 0.705], Elo +115 [+79, +151].

weights.json: the tuned set is stored under `classic`.

![classic tuning curve](tuning/classic.svg)

| iteration | check | games | win rate | 95% interval | Elo | Elo interval | mean placement |
|---:|---|---:|---:|---|---:|---|---:|
| 25 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 50 | periodic | 100 | 0.500 | [0.404, 0.596] | +0 | [-68, +68] | – |
| 75 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 100 | periodic | 100 | 0.575 | [0.477, 0.667] | +53 | [-16, +121] | – |
| 125 | periodic | 100 | 0.505 | [0.409, 0.601] | +3 | [-64, +71] | – |
| 150 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 175 | periodic | 100 | 0.515 | [0.418, 0.611] | +10 | [-57, +78] | – |
| 200 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 225 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 250 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 275 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 300 | periodic | 100 | 0.565 | [0.467, 0.658] | +45 | [-23, +114] | – |
| 325 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 350 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 375 | periodic | 100 | 0.535 | [0.438, 0.630] | +24 | [-43, +92] | – |
| 400 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 425 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 450 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 475 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 500 | periodic | 100 | 0.635 | [0.537, 0.723] | +96 | [+26, +166] | – |
| 525 | periodic | 100 | 0.615 | [0.517, 0.704] | +81 | [+12, +151] | – |
| 550 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 575 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 600 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 625 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 650 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 675 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 700 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 725 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 750 | periodic | 100 | 0.510 | [0.413, 0.606] | +7 | [-61, +75] | – |
| 775 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 800 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 825 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 850 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 875 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 900 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 925 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 950 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 975 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 1000 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 1025 | periodic | 100 | 0.600 | [0.502, 0.691] | +70 | [+1, +139] | – |
| 1050 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 1075 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 1100 | periodic | 100 | 0.605 | [0.507, 0.695] | +74 | [+5, +143] | – |
| 1125 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 1150 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 1175 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 1200 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 1225 | periodic | 100 | 0.510 | [0.413, 0.606] | +7 | [-61, +75] | – |
| 1250 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 1275 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 1300 | periodic | 100 | 0.720 | [0.625, 0.799] | +164 | [+89, +239] | – |
| 1325 | periodic | 100 | 0.675 | [0.578, 0.759] | +127 | [+55, +199] | – |
| 1350 | periodic | 100 | 0.670 | [0.573, 0.754] | +123 | [+51, +195] | – |
| 1375 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 1400 | periodic | 100 | 0.595 | [0.497, 0.686] | +67 | [-2, +136] | – |
| 1425 | periodic | 100 | 0.455 | [0.361, 0.552] | -31 | [-99, +37] | – |
| 1450 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 1475 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 1500 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 1525 | periodic | 100 | 0.545 | [0.448, 0.639] | +31 | [-37, +99] | – |
| 1550 | periodic | 100 | 0.665 | [0.568, 0.750] | +119 | [+47, +191] | – |
| 1575 | periodic | 100 | 0.625 | [0.527, 0.714] | +89 | [+19, +159] | – |
| 1600 | periodic | 100 | 0.710 | [0.615, 0.790] | +156 | [+81, +230] | – |
| 1625 | periodic | 100 | 0.490 | [0.394, 0.587] | -7 | [-75, +61] | – |
| 1650 | periodic | 100 | 0.710 | [0.615, 0.790] | +156 | [+81, +230] | – |
| 1675 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 1700 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 1725 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1750 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 1775 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 1800 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 1825 | periodic | 100 | 0.585 | [0.487, 0.677] | +60 | [-9, +128] | – |
| 1850 | periodic | 100 | 0.530 | [0.433, 0.625] | +21 | [-47, +89] | – |
| 1875 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 1900 | periodic | 100 | 0.515 | [0.418, 0.611] | +10 | [-57, +78] | – |
| 1925 | periodic | 100 | 0.700 | [0.604, 0.781] | +147 | [+73, +221] | – |
| 1950 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 1975 | periodic | 100 | 0.720 | [0.625, 0.799] | +164 | [+89, +239] | – |
| 2000 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 2025 | periodic | 100 | 0.635 | [0.537, 0.723] | +96 | [+26, +166] | – |
| 2050 | periodic | 100 | 0.520 | [0.423, 0.615] | +14 | [-54, +82] | – |
| 2075 | periodic | 100 | 0.560 | [0.462, 0.653] | +42 | [-26, +110] | – |
| 2100 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 2125 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 2150 | periodic | 100 | 0.680 | [0.583, 0.763] | +131 | [+58, +203] | – |
| 2175 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 2200 | periodic | 100 | 0.670 | [0.573, 0.754] | +123 | [+51, +195] | – |
| 2225 | periodic | 100 | 0.600 | [0.502, 0.691] | +70 | [+1, +139] | – |
| 2250 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 2275 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 2300 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 2325 | periodic | 100 | 0.710 | [0.615, 0.790] | +156 | [+81, +230] | – |
| 2350 | periodic | 100 | 0.620 | [0.522, 0.709] | +85 | [+15, +155] | – |
| 2375 | periodic | 100 | 0.650 | [0.553, 0.736] | +108 | [+37, +178] | – |
| 2400 | periodic | 100 | 0.740 | [0.646, 0.816] | +182 | [+105, +259] | – |
| 2425 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 2450 | periodic | 100 | 0.500 | [0.404, 0.596] | +0 | [-68, +68] | – |
| 2475 | periodic | 100 | 0.625 | [0.527, 0.714] | +89 | [+19, +159] | – |
| 2500 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 2525 | periodic | 100 | 0.640 | [0.542, 0.727] | +100 | [+30, +170] | – |
| 2550 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 2575 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 2600 | periodic | 100 | 0.660 | [0.563, 0.745] | +115 | [+44, +187] | – |
| 2625 | periodic | 100 | 0.625 | [0.527, 0.714] | +89 | [+19, +159] | – |
| 2650 | periodic | 100 | 0.605 | [0.507, 0.695] | +74 | [+5, +143] | – |
| 2675 | periodic | 100 | 0.600 | [0.502, 0.691] | +70 | [+1, +139] | – |
| 2700 | periodic | 100 | 0.570 | [0.472, 0.663] | +49 | [-19, +117] | – |
| 2725 | periodic | 100 | 0.550 | [0.452, 0.644] | +35 | [-33, +103] | – |
| 2750 | periodic | 100 | 0.595 | [0.497, 0.686] | +67 | [-2, +136] | – |
| 2775 | periodic | 100 | 0.625 | [0.527, 0.714] | +89 | [+19, +159] | – |
| 2800 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 2825 | periodic | 100 | 0.600 | [0.502, 0.691] | +70 | [+1, +139] | – |
| 2850 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 2875 | periodic | 100 | 0.580 | [0.482, 0.672] | +56 | [-12, +125] | – |
| 2900 | periodic | 100 | 0.630 | [0.532, 0.718] | +92 | [+22, +163] | – |
| 2925 | periodic | 100 | 0.610 | [0.512, 0.700] | +78 | [+8, +147] | – |
| 2950 | periodic | 100 | 0.690 | [0.594, 0.772] | +139 | [+66, +212] | – |
| 2975 | periodic | 100 | 0.590 | [0.492, 0.681] | +63 | [-6, +132] | – |
| 3000 | periodic | 100 | 0.635 | [0.537, 0.723] | +96 | [+26, +166] | – |
| 3025 | periodic | 100 | 0.710 | [0.615, 0.790] | +156 | [+81, +230] | – |
| 3050 | periodic | 100 | 0.670 | [0.573, 0.754] | +123 | [+51, +195] | – |
| 3070 | final | 400 | 0.660 | [0.612, 0.705] | +115 | [+79, +151] | – |

The 10 weights that moved most (in units of their perturbation scale):

| weight | start | tuned | change | change / scale |
|---|---:|---:|---:|---:|
| `bumpiness` | -0.25 | -0.14613903 | +0.1039 | +1.73 |
| `i_deps` | -1.5 | -2.0041397 | -0.5041 | -1.68 |
| `height_half` | -0.15 | -0.094981454 | +0.0550 | +1.38 |
| `overhangs` | -0.6 | -0.8046549 | -0.2047 | -1.36 |
| `kill_reach` | 10 | 7.51587 | -2.4841 | -1.24 |
| `holes` | -2 | -2.474782 | -0.4748 | -1.19 |
| `emergency_shape` | 1.8 | 1.4531113 | -0.3469 | -1.16 |
| `height_3q` | -0.8 | -0.62247145 | +0.1775 | +0.89 |
| `kill_decay` | 0.7 | 0.7428125 | +0.0428 | +0.86 |
| `emergency_pieces` | 2 | 1.1522908 | -0.8477 | -0.85 |

<!-- tuning:classic:end -->
