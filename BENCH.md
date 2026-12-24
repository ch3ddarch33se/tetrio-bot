# Benchmarks

Measured 2026-12-09 on an Apple M4 (10 cores: 4 performance, 6 efficiency), release build, on an idle machine: no
other build or benchmark ran, and the load average was below 2 (1.86–1.97) at the start of every timing run, which
ran one at a time. Weights: the shipped `weights.json` (default = the tetra-league-s2 run's set; classic,
quick-play, 40l, blitz and zen = their own sets; how they were chosen: TUNING.md, "Results of the 2026-12-08 runs").
Game results (attack, pieces, altitude, scores) are deterministic for a node budget and do not depend on the
machine. Time-bound rows — the level `max`, which thinks 150 ms per move on the real clock — and all throughput
figures vary from run to run.

## Summary

| what | result | command |
|---|---|---|
| placements per second (move generation, all 7 pieces, one thread) | 40.09M on the empty board, 34.36M on mid-game boards, 33.97M on garbage boards | `cargo run --release -p tb-cli --bin bench -- movegen` |
| sustained PPS per difficulty level (cap in brackets; the training levels' PPS is their pace in the first two minutes) | beginner 0.52 (0.6), easy 0.91 (1), medium 1.47 (1.6), hard 2.35 (2.4), expert 3.33 (3.5), max 6.00 (6); train-d 0.63 (0.64), train-c 0.88 (0.87), train-b 1.10 (1.1), train-a 1.34 (1.32), train-s 1.53 (1.6), train-ss 2.09 (2), train-u 2.25 (2.333), train-x 2.80 (2.86) | `cargo run --release -p tb-cli --bin bench -- levels` |
| 40-line time per level, at the level's own pace | beginner 216.3 s (2 of 5 runs unfinished), easy 117.0 s, medium 68.2 s, hard 43.6 s, expert 30.3 s, max 16.9 s (102.0 pieces); train-d 159.4 s, train-c 110.9 s, train-b 87.0 s, train-a 71.6 s, train-s 52.2 s, train-ss 40.2 s, train-u 34.5 s, train-x 30.4 s | same |
| attack per piece | 1.122 in Tetra League (`tetra-league-s2` duels, 4 000 nodes, 3 PPS); 0.953 in solo free play (8 000 nodes); per preset below | `cargo run --release -p tb-cli --bin bench -- duel --preset tetra-league-s2 --games 20 --threads 8 --nodes 4000 --pps 3`; `… bench -- solo --tests free --seeds 10 --threads 8 --nodes 8000 --pps 3` |

Strength against the hand-set seed weights is in TUNING.md, not here. The three sections between
`<!-- …:start -->` / `<!-- …:end -->` markers are rewritten by `bench movegen`, `bench bot` and `bench levels`;
the notes below each section are written by hand.

<!-- movegen:start -->
## Move generation

`cargo run --release -p tb-cli --bin bench -- movegen` — single thread, from the spawn state, rules = `RuleConfig::default()` (custom room: SRS+, all-mini+, 180 on, 10×20), `GenOpts::default()`. Board sets (fixed seed): the empty board; 200 mid-game boards from random playouts (greedy lowest placement, 25% random moves); 200 garbage boards (8–14 messy garbage lines + up to 10 greedy placements). Each figure is measured for at least 1 s.

| set | piece | fast calls/s | fast placements/s | reference calls/s | reference placements/s | speedup |
|---|---|---:|---:|---:|---:|---:|
| empty | Z | 1.76M | 29.98M | 8.8k | 149.1k | 201× |
| empty | L | 1.85M | 62.86M | 8.7k | 294.4k | 214× |
| empty | O | 1.78M | 15.98M | 8.1k | 73.1k | 219× |
| empty | S | 1.81M | 30.73M | 8.7k | 148.6k | 207× |
| empty | I | 1.59M | 27.09M | 8.8k | 148.9k | 182× |
| empty | J | 1.80M | 61.21M | 8.4k | 285.4k | 214× |
| empty | T | 1.58M | 53.70M | 7.8k | 265.0k | 203× |
| empty | all | 1.73M | 40.09M | 8.4k | 195.5k | 205× |
| mid-game | Z | 1.46M | 25.16M | 13.6k | 234.3k | 107× |
| mid-game | L | 1.48M | 51.26M | 13.5k | 468.1k | 109× |
| mid-game | O | 1.60M | 14.51M | 13.0k | 117.6k | 123× |
| mid-game | S | 1.46M | 25.25M | 13.7k | 237.8k | 106× |
| mid-game | I | 1.36M | 23.47M | 14.3k | 247.9k | 95× |
| mid-game | J | 1.50M | 52.08M | 13.5k | 467.8k | 111× |
| mid-game | T | 1.34M | 47.47M | 12.4k | 441.8k | 107× |
| mid-game | all | 1.45M | 34.36M | 13.4k | 317.6k | 108× |
| garbage | Z | 1.48M | 25.09M | 20.4k | 346.4k | 72× |
| garbage | L | 1.51M | 51.54M | 19.8k | 676.0k | 76× |
| garbage | O | 1.57M | 14.12M | 18.6k | 167.1k | 84× |
| garbage | S | 1.47M | 25.14M | 20.3k | 346.1k | 73× |
| garbage | I | 1.37M | 23.41M | 21.5k | 366.0k | 64× |
| garbage | J | 1.50M | 51.23M | 19.7k | 673.1k | 76× |
| garbage | T | 1.34M | 46.36M | 18.2k | 631.6k | 73× |
| garbage | all | 1.46M | 33.97M | 19.7k | 459.2k | 74× |

find_path: 99.7k paths/s (8278 targets = every placement of every piece on 50 mid-game boards, 2.87 inputs per path incl. the hard drop).

20G (`GenOpts { twenty_g: true, .. }`: the start slams to the floor, a shift slams, a rotation leaves the piece where its kick put it), same boards, all seven pieces combined:

| set | fast calls/s | fast placements/s | reference calls/s | reference placements/s | speedup | placements per call |
|---|---:|---:|---:|---:|---:|---:|
| empty 20G | 1.30M | 30.04M | 141.9k | 3.28M | 9× | 23.1 |
| mid-game 20G | 1.07M | 23.68M | 99.3k | 2.20M | 11× | 22.1 |
| garbage 20G | 1.08M | 24.24M | 111.0k | 2.50M | 10× | 22.5 |
<!-- movegen:end -->

**Conditions:** 2026-12-09, idle machine (load average 1.97 at the start), 85 s. Placements per call and the board
sets are fixed, so only the rates vary between runs. How the generator works: NOTES.md §2.10.

<!-- bot:start -->
## Bot

`cargo run --release -p tb-cli --bin bench -- bot` — single thread, preset `custom` (40L: preset `40l`), 1-seat `versus::Match` driven by `tb_bot::Driver`, profile = builtin `max` with a fixed node budget (6 PPS clock, unlimited width, speculation on), weights from `weights.json`.

Search speed over 60 positions of a solo match (every 5th of its first 300 moves); each figure is measured for at least 1 s:

| node budget | searches/s | child evaluations/s |
|---:|---:|---:|
| 2000 | 1275.0 | 2.55M |
| 20000 | 144.9 | 2.90M |
| 200000 | 13.3 | 2.65M |

Solo, 10 seeds × 300 pieces at 20 000 nodes (no garbage): attack per piece 1.010, lines per piece 0.396 (3000 pieces, 3029 attack, 1187 lines, 0 top outs).

40-line sprint (preset `40l`) at 20 000 nodes, weights `40l`, 10 seeds: pieces [104, 100, 104, 103, 100, 103, 100, 104, 100, 102]; mean 102.0, best 100, 0 unfinished.
<!-- bot:end -->

**Conditions:** 2026-12-09, idle machine (load average 1.94 at the start), 30 s. The solo and 40-line results are
deterministic; searches/s and child evaluations/s vary from run to run. The search: NOTES.md §3.2.

## Engine and lock-model throughput

Ignored tests, release build, run one at a time by name with `--ignored --nocapture`, 2026-12-09, idle machine
(load average 1.86 at the start of each).

| what | command | result |
|---|---|---:|
| 2-player `versus::Match`, random legal placements, events off | `cargo test -p tb-engine --release --test versus -- --ignored --nocapture throughput` | 59 316 locks/s (177 988 locks in 3 856 matches, 3.00 s) |
| Quick Play, 8 bots, random legal placements, 20 000 locks | `cargo test -p tb-engine --release --test zenith -- --ignored --nocapture quick_play_throughput` | 55 362 locks/s (20 002 locks, 99 matches, 0.361 s) |
| bot lock model, `custom`: advance + reward + value / advance / value | `cargo test --release -p tb-bot --test speed -- --ignored --nocapture` | 2.15 / 8.76 / 5.28 M/s |
| bot lock model, `tetra-league-s2` (all-mini+) | same | 2.18 / 9.10 / 5.31 M/s |

The lock model is measured on 826 mid-game states × all their placements (19 155 per round), with the built-in
`Weights::default()` (the hand-set seed; the weights do not change the work done). The lock model: NOTES.md §3.3.

<!-- levels:start -->
## Difficulty levels: compute per move, sustained PPS, 40L time

`cargo run --release -p tb-cli --bin bench -- levels --seeds 5` — single thread per search. Compute per move: `Bot::suggest` once on each of 60 positions of a solo match (`custom`, weights `custom`); a time-bound level thinks its `think_ms` on the real clock, so its row depends on this machine and its load. The game clock does not wait for a search: "p99 fits" says whether the 99th-percentile compute per move fits into one piece interval (`frames_per_piece(pps)` / 60 s) on this machine. Sustained PPS: pieces locked ÷ game seconds over paced solo runs of 3600 frames on `custom` (weights `custom`, seeds 1..=5, no garbage) as the harness paces a level: one lock every `frames_after_lock` frames, ⌈60 / pps⌉ plus the time of the keys a finesse error wasted (a level with the human layer: each piece its own time, its PPS the average, not a cap; NOTES.md §3.6); in parentheses the same runs with finesse_error 0. 40L: preset `40l`, weights `40l`, the same seeds, played at the level's pace; time = match frames / 60, mean of the finished runs.

| level | PPS cap | search | CPU per move (mean / p99) | p99 fits | nodes per move | sustained PPS (finesse_error 0) | 40L pieces (mean, best / worst) | 40L time |
|---|---:|---:|---:|:---:|---:|---:|---:|---:|
| beginner | 0.6 | 300 nodes | 0.12 / 0.37 ms | yes | 292 | 0.52 (0.60) | 110.7 (106 / 113), 2 unfinished | 216.3 s |
| easy | 1 | 1500 nodes | 0.68 / 2.73 ms | yes | 1487 | 0.91 (1.00) | 106.2 (102 / 118) | 117.0 s |
| medium | 1.6 | 6000 nodes | 2.64 / 6.82 ms | yes | 5942 | 1.47 (1.58) | 103.0 (101 / 108) | 68.2 s |
| hard | 2.4 | 25000 nodes | 10.81 / 20.44 ms | yes | 25000 | 2.35 (2.40) | 103.2 (101 / 105) | 43.6 s |
| expert | 3.5 | 100000 nodes | 41.11 / 64.51 ms | yes | 100000 | 3.33 (3.33) | 101.4 (100 / 104) | 30.3 s |
| max | 6 | 150 ms | 151.02 / 153.88 ms | yes | 339005 | 6.00 (6.00) | 102.0 (100 / 104) | 16.9 s |
| train-d | 0.64 | 4000 nodes | 0.05 / 0.17 ms | yes | 50 | 0.63 (0.63) | 104.6 (101 / 116) | 159.4 s |
| train-c | 0.87 | 4000 nodes | 0.83 / 3.18 ms | yes | 2244 | 0.88 (0.88) | 102.2 (101 / 103) | 110.9 s |
| train-b | 1.1 | 8000 nodes | 3.41 / 10.65 ms | yes | 8800 | 1.10 (1.10) | 103.2 (101 / 107) | 87.0 s |
| train-a | 1.32 | 8000 nodes | 3.38 / 10.85 ms | yes | 8667 | 1.34 (1.34) | 103.2 (101 / 107) | 71.6 s |
| train-s | 1.6 | 8000 nodes | 3.76 / 17.49 ms | yes | 8667 | 1.53 (1.53) | 103.0 (100 / 106) | 52.2 s |
| train-ss | 2 | 8000 nodes | 3.98 / 16.54 ms | yes | 8667 | 2.09 (2.09) | 102.6 (101 / 104) | 40.2 s |
| train-u | 2.333 | 10000 nodes | 4.76 / 20.95 ms | yes | 10833 | 2.25 (2.25) | 101.8 (100 / 103) | 34.5 s |
| train-x | 2.86 | 16000 nodes | 8.02 / 32.02 ms | yes | 17333 | 2.80 (2.80) | 101.6 (100 / 103) | 30.4 s |
<!-- levels:end -->

**Conditions:** 2026-12-24, `bench levels --seeds 5 --threads 1` on a machine with other work (load average 6.3 at the
start, 6.1 at the end; it lengthens the CPU times), 9 min 17 s, of which `max` took 358 s. The `max` row is time-bound
and varies from run to run (nodes per move, 40-line pieces); the other rows are deterministic except their CPU times,
and those of the five node-bound standard levels are the same as in the runs of 2026-12-09 and 2026-12-15. Every level
fits its piece interval at p99. `beginner` did not finish 2 of its 5 sprints: both topped out (`bench solo --preset 40l
--tests free,40l --a level=beginner --seeds 5 --seed 1 --pieces 1000` plays the same 5 games: 2 top outs, 121.4 pieces
per game); its 40-line figures are the mean of the other 3. The training levels (train-d … train-x) pace each piece by
its own time (NOTES.md §3.6): their `pps` is the pace of the first two minutes of calm play, and these runs, five first
minutes from an empty board, are within 5 % of it. train-d weighs only the piece in hand and the hold (50 nodes a move),
train-c the next piece too (2 244), both without the bag-expectation tail. Levels and their profile fields: NOTES.md
§3.6.

Free-play attack per level (`bench solo --tests free --seeds 3 --pieces 100 --threads 3 --a level=<level>`, each
level at its own node budget and pace, weights `default`): beginner 0.093, easy 0.580, medium 0.707, hard 0.813,
expert 0.850 (0 top outs). Head to head on `custom` at the levels' own budgets (`bench duel --preset custom --a
level=hard --b level=easy --games 20 --threads 8`): hard 1.000 [0.839, 1.000] (W20 D0 L0), attack/piece 0.855 /
0.517.

Training levels (2026-12-24), head to head on `tetra-league-s2` at the levels' own budgets and paces: `bench duel
--preset tetra-league-s2 --a level=<A> --b level=<B> --games <N> --threads 5 --max-pieces 20000 --seed <S>`. Against
themselves (A = B, S = 64000001), with the mean per match, in which every match counts once as in TETR.IO's averages of
a player's games, beside the figure over all minutes; in brackets against the average of the rank the level aims at
(NOTES.md §3.6; asked: PPS within 5 %, APM within 10 % per match). ± is the standard error over the N / 2 seeds:

| level | N | PPS per match | over all | APM per match | over all | VS per match | over all |
|---|---:|---:|---:|---:|---:|---:|---:|
| train-d | 3 000 | 0.692 ± 0.001 (-5.2 %) | 0.704 (-3.6 %) | 7.20 ± 0.07 (+4.8 %) | 7.72 (+12.4 %) | 16.08 ± 0.18 (+13.8 %) | 16.82 (+19.0 %) |
| train-c | 2 000 | 0.868 ± 0.001 (-2.5 %) | 0.878 (-1.3 %) | 12.50 ± 0.12 (-4.1 %) | 12.77 (-2.1 %) | 29.72 ± 0.31 (+8.9 %) | 30.63 (+12.3 %) |
| train-b | 1 200 | 1.076 ± 0.002 (-0.4 %) | 1.083 (+0.3 %) | 20.21 ± 0.24 (+2.8 %) | 20.92 (+6.5 %) | 46.95 ± 0.63 (+11.9 %) | 49.27 (+17.4 %) |
| train-a | 900 | 1.285 ± 0.002 (-0.4 %) | 1.288 (-0.2 %) | 28.16 ± 0.33 (-3.6 %) | 29.02 (-0.7 %) | 64.31 ± 0.89 (+2.8 %) | 67.48 (+7.8 %) |
| train-s | 800 | 1.593 ± 0.003 (-1.1 %) | 1.591 (-1.2 %) | 46.26 ± 0.60 (-3.1 %) | 47.88 (+0.3 %) | 97.66 ± 1.49 (-3.5 %) | 103.25 (+2.0 %) |
| train-ss | 800 | 2.053 ± 0.004 (+2.6 %) | 2.056 (+2.8 %) | 68.79 ± 0.85 (-7.4 %) | 71.21 (-4.1 %) | 140.72 ± 2.06 (-8.9 %) | 149.58 (-3.1 %) |
| train-u | 800 | 2.365 ± 0.004 (-1.0 %) | 2.375 (-0.6 %) | 97.59 ± 1.08 (-3.1 %) | 102.17 (+1.5 %) | 200.93 ± 2.68 (-2.8 %) | 215.58 (+4.3 %) |
| train-x | 800 | 2.868 ± 0.004 (-2.4 %) | 2.880 (-2.0 %) | 128.19 ± 1.24 (-9.1 %) | 134.35 (-4.8 %) | 262.95 ± 3.17 (-8.0 %) | 282.52 (-1.1 %) |

Outside its bound per match: train-d's PPS. Score of each level against the one below it (200 games each, S = 65000001):
train-c vs train-d 0.815 [0.755, 0.863], train-b vs train-c 0.845 [0.788, 0.889], train-a vs train-b 0.700 [0.633,
0.759], train-s vs train-a 0.805 [0.745, 0.854], train-ss vs train-s 0.825 [0.766, 0.871], train-u vs train-ss 0.815
[0.755, 0.863], train-x vs train-u 0.840 [0.783, 0.884]. Against the standard levels (40 games from seed 970001,
measured before buried opponents were no longer spared, NOTES.md §3.6): train-d vs beginner 0.925 [0.801, 0.974], vs
easy 0.000 [0.000, 0.088]; train-b vs easy 0.300 [0.181, 0.454], vs medium 0.000 [0.000, 0.088]; train-s vs medium 0.100
[0.040, 0.231], vs hard 0.000 [0.000, 0.088]; train-ss vs hard 0.000 [0.000, 0.088]; train-x vs hard 0.225 [0.123,
0.375], vs expert 0.000 [0.000, 0.088]. Calm solo games of 300 pieces (`custom`, no garbage; as `bench solo --preset
custom --tests free --pieces 300 --seeds <N> --a level=<level>` plays them): train-d 172 top outs in 4 000, train-c 14
in 2 000, train-b 2, train-a 3 and train-s 3 in 1 000, train-ss 4 in 2 000, train-u and train-x 0 in 300. PPS, APM, VS
and habits of each level: NOTES.md §3.6.

## Attack per piece per preset

Mirrored duels, the bot against itself: `bench duel --preset <p> --games 20 --threads 8 --nodes 4000 --pps 3`,
2026-12-09. Each preset plays its own weight set (`classic` its tuned set, every other preset here `default`).
Equal bots, so both sides send the same; the row shows the bot's play under each preset's rules. A match is
adjudicated when it reaches the frame of 1 000 piece intervals (presets with line-clear delays place fewer pieces by
then).

| preset | attack/piece | pieces/game | adjudicated at the cap | kill-mode moves | wall |
|---|---:|---:|---:|---:|---:|
| `custom` | 1.122 | 1000.0 | 20 / 20 | 0.00 % | 12 s |
| `tetra-league-s2` | 1.122 | 1000.0 | 20 / 20 | 0.00 % | 12 s |
| `tetra-league-s1` | 1.256 | 1000.0 | 20 / 20 | 0.00 % | 8 s |
| `classic` (no hold, 1 preview, NRS) | 0.496 | 93.3 | 0 / 20 (W7 D6 L7) | 0.59 % | 0 s |
| `enforced-delays` | 0.737 | 892.1 | 20 / 20 | 0.00 % | 7 s |
| `arcade` | 0.791 | 750.4 | 20 / 20 | 0.00 % | 6 s |
| `4wide` | 3.568 | 1000.0 | 20 / 20 | 0.00 % | 8 s |
| `quickplay-legacy` | 1.256 | 1000.0 | 20 / 20 | 0.00 % | 8 s |

`custom` and `tetra-league-s2` played identical games at this budget, as did `tetra-league-s1` and
`quickplay-legacy`: with the same set on both sides the games are mirrored games of identical bots, which never reach
either preset's garbage cap and in which gravity never changes a placement, so the rules that differ never come into
play. With different sets on the two sides the two presets play different games on the same seeds (2026-12-09):

```sh
target/release/bench duel --preset tetra-league-s1 --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 4000 --pps 3 --threads 8 --max-pieces 1000 --games 60 --seed 5150001   # A W34 D0 L26, 284.0 pieces per game
target/release/bench duel --preset quickplay-legacy --a level=max --b file=tuning/seed_weights.json,set=default,level=max --nodes 4000 --pps 3 --threads 8 --max-pieces 1000 --games 60 --seed 5150001   # A W36 D0 L24, 395.6 pieces per game
```

Other presets and budgets (details under "Strength"): `tetra-league-s2` at 8 000 nodes 1.203;
`custom` at 8 000 nodes against `level=hard` 1.227; `royale` 8-player FFA at 4 000 nodes 0.979; `quick-play` 4 bots
at 4 000 nodes 0.967; solo free play (`custom`, no garbage) 1.010 at 20 000 nodes, 0.953 at 8 000 nodes.

## Strength (`versus::Match` harness)

`bench duel | ffa | solo | quickplay` (crates/cli/src/bin/bench.rs): every seat is a `tb_bot::Driver` on one
`versus::Match` (real targeting, garbage travel, the match's ranks). A side is `level=<name>` (default `max`) with
its weights from `weights.json` for the preset (`default` when the preset has no set); its node budget and PPS are,
first to last, the side's own `nodes=` / `think_ms=` / `pps=`, `--nodes` / `--pps`, the level's own (a time-bound
level plays time-bound on the real clock, and the command prints that its results depend on the machine and its
load), else 4 000 nodes and 3 PPS. Every row below gives `--nodes` and `--pps` (or the levels' own budgets), so it is
deterministic. Matches are stepped frame by frame; seats that top out in the same frame tie (a double KO is a draw,
scored ½); matches still running at the cap (`--max-pieces`, default 1 000, piece intervals) are adjudicated
(attack, then lower stack; equal keys tie); Quick Play runs every seat until it tops out or `--max-frames` and places
by final altitude. The harness: NOTES.md §3.7; the search-design comparisons: NOTES.md §3.2; the kill logic:
NOTES.md §3.5; the shipped sets against the hand-set seed: TUNING.md, "Reproducing the headline from the shipped
files".

**Duels** (mirrored: each seed played twice with the seats swapped; 2026-12-09, 8 threads):

| preset, budget, games | A vs B | A score [95 %] | Elo [95 %] | adjudicated | attack/piece A / B | pieces/game | wall |
|---|---|---:|---:|---:|---:|---:|---:|
| `tetra-league-s2`, 8 000 nodes, 3 PPS, 200 — harness check | default vs default | 0.500 [0.431, 0.569] (W9 D182 L9) | −0 [−48, +48] | 182 | 1.203 / 1.203 | 926.7 | 192 s |
| `custom`, 8 000 nodes, 3 PPS, 400 | default vs `level=hard` | 0.680 [0.633, 0.724] (W272 D0 L128) | +131 [+95, +167] | 0 | 1.227 / 1.204 | 213.9 / 208.6 | 117 s |
| `custom`, levels' own budgets, 20 | `level=hard` vs `level=easy` | 1.000 [0.839, 1.000] (W20 D0 L0) | +1600 [+287, +1600] | 0 | 0.855 / 0.517 | 45.6 / 17.6 | 2 s |

Commands: `bench duel --preset tetra-league-s2 --games 200 --threads 8 --nodes 8000 --pps 3`; `bench duel --preset
custom --b level=hard --games 400 --threads 8 --nodes 8000 --pps 3`; `bench duel --preset custom --a level=hard --b
level=easy --games 20 --threads 8`. Default vs default is the harness check: every seat due in a frame observes it
before any locks, so the two seats of a mirrored game mostly play the same moves and run to the cap, adjudicated as
draws; the decisive games split 9–9 and the score is exactly 0.500.

**FFA**, harness check: `bench ffa --preset royale --players 8 --games 50 --threads 8 --nodes 4000 --pps 3`, sides A /
B both `default` on alternating seats, 2026-12-09, 94 s: mean placement A 4.52, B 4.48 (expected 4.50), wins A 28.5 /
B 21.5, attack/piece 0.979 / 0.979, pieces/seat 787.4 / 790.2, kill-mode moves 5.29 % / 5.32 %; 49 of 50 matches
were adjudicated at the cap: equal bots rarely finish an 8-player royale.

**Quick Play**, 4 bots per match with the `quick-play` set (under `doublehole_reversed` the hand-set seed, the set
that mod plays: TUNING.md *Quick Play mods*), preset `quick-play` (+ `--mods`), 3 PPS, 4 000 nodes,
36 000 frames (10 min): `bench quickplay --players 4 --games <n> [--mods <m>] --threads 8 --nodes 4000 --pps 3`,
2026-12-09.

| mods | games | mean final altitude | winner | mean floor | survival (frames) | attack/piece | matches with a run going at 10 min | wall |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| none | 20 | 3800.0 m | 4356.5 m | 10.00 | 32 615 | 0.967 | 20 | 51 s |
| expert | 5 | 2049.5 m | 2480.4 m | 9.85 | 31 082 | 0.951 | 5 | 24 s |
| nohold | 5 | 2845.0 m | 3624.8 m | 10.00 | 29 622 | 0.799 | 5 | 18 s |
| messy | 5 | 3457.3 m | 3949.7 m | 10.00 | 32 405 | 0.893 | 5 | 15 s |
| gravity | 5 | 3984.1 m | 4301.9 m | 10.00 | 34 098 | 0.968 | 5 | 16 s |
| volatile | 5 | 3217.9 m | 4604.1 m | 9.45 | 27 145 | 0.951 | 5 | 14 s |
| doublehole | 5 | 3181.6 m | 3778.4 m | 9.85 | 31 066 | 0.866 | 5 | 15 s |
| invisible | 5 | 3984.1 m | 4301.9 m | 10.00 | 34 098 | 0.968 | 5 | 16 s |
| allspin | 5 | 3455.1 m | 6680.5 m | 10.00 | 21 389 | 1.272 | 5 | 10 s |
| all eight | 5 | 1362.3 m | 4057.1 m | 5.80 | 15 581 | 1.078 | 5 | 8 s |
| expert + messy | 2 | 1916.0 m | 2121.2 m | 10.00 | 33 302 | 0.880 | 2 | 13 s |
| invisible reversed | 5 | 3611.9 m | 4503.7 m | 10.00 | 30 266 | 0.959 | 5 | 16 s |
| gravity reversed | 5 | 3476.4 m | 4126.7 m | 10.00 | 31 794 | 0.905 | 5 | 16 s |
| expert reversed | 5 | 619.7 m | 673.6 m | 5.45 | 35 347 | 0.933 | 5 | 16 s |
| allspin reversed | 10 | 2685.7 m | 6447.1 m | 9.00 | 16 882 | 1.225 | 10 | 20 s |
| doublehole reversed (hand-set seed) | 5 | 1072.9 m | 2027.9 m | 6.75 | 19 719 | 0.392 | 5 | 7 s |

Survival = the mean top-out frame (36 000 for runs still going). The last survivor climbs on after the others are out,
which is why the winner's altitude is far above the mean where seats top out early (`allspin`, all eight mods, `allspin`
reversed). `invisible` only hides the stack; it and `gravity` gave the same games as each other. The `doublehole
reversed` row was re-measured after that mod was pinned to the hand-set seed (load average 1.93 at the start); with the
`quick-play` set (`--a set=quick-play`) it gave 990.8 m, winner 1879.5 m, attack/piece 0.371. Mods and their rules:
NOTES.md §2.9. The `expert` row was measured on 2026-12-24, with four threads on a busy machine.

**Solo, preset objectives** (1-seat matches, 3 PPS, 8 000 nodes, 10 seeds; Blitz 20 seeds; 2026-12-09; free play and
survival on `custom` with the `default` set, 40L, Blitz and Zen on their presets with their own sets):

| test | result |
|---|---|
| free play, 500 pieces (`custom`) | attack/piece 0.953, lines/piece 0.398, 0 top outs |
| survival, 500 pieces, 40 lines/min in 4-line attacks (received 38.9/min) | attack/piece 1.127, lines/piece 0.530, 0 top outs |
| 40L (`40l`, weights `40l`) | mean 101.90 pieces, best 100, worst 104, 0 unfinished |
| Blitz (`blitz`, weights `blitz`) | mean score 738 861, median 740 256, 141.2 lines/game, 0 top outs |
| Zen (`zen`, weights `zen`, 500 pieces) | score 163 778, zen level 7.6, lines/piece 0.396 |
| `--tests 40l,blitz,zen --seeds 4` at 4 000 nodes | 40L mean 101.75 pieces (best 100, worst 103), Blitz mean 694 474 (median 687 881), Zen 158 416 (zen level 7.5) |

Commands: `bench solo --tests free,survival,40l,zen --seeds 10 --threads 8 --nodes 8000 --pps 3`; `bench solo
--tests blitz --seeds 20 --threads 8 --nodes 8000 --pps 3`; `bench solo --tests 40l,blitz,zen --seeds 4 --threads 8
--nodes 4000 --pps 3`. Every run took at most 12 s.

Tuner throughput (CPU seconds per game per preset and budget) is in TUNING.md.
