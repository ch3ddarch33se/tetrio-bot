// Golden fixture generator. Usage: bun run src/main.ts [group ...]
// Groups: data rotations spins games bags garbage damage realtime (default: all)
//
// Fixture formats and the reference's known limitations:
//
// # refgen: golden traces from triangle.js (TETR.IO engine port)
// Regenerate: `cd tools/refgen && bun install && bun run gen [group...]` (groups: data rotations spins games bags garbage damage realtime), then `bun run check` (replays every file on fresh engines, asserts all recorded outputs, sizes <= 4.2 MB). Output: `crates/engine/tests/golden/` (override with `REFGEN_OUT`). Output is deterministic (fixed seeds, own mulberry32 for choices, `misc.date = 2026-01-01T00:00:00Z` => new `GarbageQueue`, non-legacy opener phase). ~2 min; games dominate.
// Reference: `@haelp/teto@4.2.8` (`@haelp/teto/engine` + `dist/engine/utils/kicks/data.mjs` for cornerTable/spinbonusRules). Fallback: `TRIANGLE_SRC=/path/to/triangle bun run gen` imports `src/engine/index.ts` of a checkout (its deps such as chalk must resolve, e.g. symlink this node_modules into it). Both produce byte-identical fixtures except `data.json` meta.source.
//
// ## Conventions (all files, compact JSON)
// - Board = array of row strings, index 0 = y 0 (BOTTOM), char x = column x: `.` empty, `zlosijt` piece, `G` garbage, `B` bomb; trailing empty rows trimmed.
// - Piece cells: `(x + bx, floor(y) - by)` for `[bx,by]` in `tetrominoes[p].cells[rot]`. `falling` = `[symbol, x, floor(y), rot]`. Spawn: `x = floor(W/2 - w/2)`, `y = H + 2.04`, rot = `spawn_rotation[p] ?? 0`.
// - `params` = triangle `EngineInitializeParams` as JSON (`misc.date` is an ISO string -> `new Date`). Kick offsets `[dx,dy]` have dy pointing DOWN.
// - `stats` = `[b2b, combo, pieces, lines, garbage.sent, garbage.attack, garbage.receive, garbage.cleared]` (b2b/combo start at -1).
// - `gq` = `{q:[[cid,gameid,amount,size,frame,confirmed]], seed (RNG internal value), lastColumn, changed (hasChangedColumn), sent, received (lastReceivedCount)}`.
// - Lock record = `{lines, spin, garbageCleared, raw (LockRes.rawGarbage), sent (LockRes.garbage, after cancelling), surge, added (false if lines>0, else [[cid,column,amount,size]] per tanked row), topout, stats, board, hold, holdLocked, next (queue[0..7]), gq, frame, dyn:[gravity, garbageMultiplier, garbageCap], falling (newly spawned piece)}`, all taken right after the lock.
//
// ## Files
// - `data.json`: `{meta, kicktables{name:{kicks{"01":[[dx,dy]]..}, <p>_kicks, additional_offsets, spawn_rotation, allow_o_kick?, center_column?}}, tetrominoes{p:{w,h,dx,dy,cells[rot][[bx,by]]}}, cornerTable, spinbonusRules, garbageData}` (verbatim; colorMap/preview dropped).
// - `rotations.json`: `{meta{board, params, spinModes, cases, coverage{ks:{kickEntries, covered, unreachable, uncovered[], unreachableList[]}}}, groups:[{kickset, cases:[{p, r, d:"cw"|"ccw"|"180", x, y (raw), tr, board, ok, nx, ny (raw), nr, k, ls{mode: lastSpin|null}}]}]}`.
//   Setup per case and mode: engine from `meta.params` with `kickTable=kickset`, `options.spinBonuses=mode`, `board.state=board`, `falling = new Tetromino(p, rotation r)` at `[x,y]`, `totalRotations=tr` (31 => maxMovement kick path), `lastSpin=null`, `state=0`; then `rotateCW|rotateCCW|rotate180()`. `k`: -2 failed, -1 unkicked, else kick-list index. Every reachable kick entry is covered; `unreachable` = an earlier test only uses start/target cells (O never kicks, Z/S 180 etc.).
// - `spins.json`: `{meta{params, modes[10]}, cases:[{name, desc, kickTable, piece, board, start:[p,x,y,rot], inputs[], trace[[p,x,floor y,rot,raw y]], kicks[], modes{mode:{lastSpin[], lines, spin, garbageCleared, raw, sent, surge, stats, board}}}]}`.
//   Setup: `meta.params` + kickTable + spinBonuses=mode, board replaced, falling replaced by a fresh spawned `piece`; apply `inputs` (direct calls, last is hardDrop). `lastSpin[i]`/`trace[i]`/`kicks` (one per rotation input) after input i. Neo = r2 -> vertical with kick index 2; iso = vertical -> flat with an up-2 kick (named by kick signature).
// - `games_*.json`: `{meta, games:[{name, seed, plannerSalt, params, initial{falling, next}, pieces, topout, tally{...}, ops[]}]}`. Fresh `Engine(params)`, apply ops in order:
//   `{op:"receive", frame, amount, size, cid, gameid, confirmed}` -> `receiveGarbage({...})` (frame = MAX_SAFE_INTEGER - speed until confirmed); `{op:"confirm", cid, gameid, frame, ok}` -> `garbageQueue.confirm(cid, gameid, frame)`;
//   `{op:"advance", n}` -> n times: `frame++; dynamic.gravity.tick(); dynamic.garbageMultiplier.tick(); dynamic.garbageCap.tick()` (no fall/shift);
//   `{op:<moveLeft|moveRight|dasLeft|dasRight|softDrop|rotateCW|rotateCCW|rotate180|hold>, ok, falling, lastSpin}` -> direct call (ok = truthy return); `{op:"hardDrop", lock}` -> `hardDrop()`, lock record. Games stop at topout (>= 300 pieces unless `flood_topout`).
//   Configs: league (TL S2: all-mini+, b2b charging at 4 base 3, pc 5/1, opener 14, specialBonus, multiplier combos, cap 8/40, messiness 1/0/nosame, x1 +0.008 after 10800 f; TL S1), scoring (classic/modern guideline, rng rounding x1.3), garbage (change .25 within .25 hole 2; timeout/center/cap ramp/absolute cap; flood), bags_a/b (all 7 other bag types, varied spin modes), kicks (SRS, SRS-X, TETRA-X), variants (no180, nohold, infinite hold, 4x26, 12 wide, gravity ramp into 20G).
// - `bags.json`: `{meta, bags:[{type, seed, pieces:"140 chars"}], rng:[{seed, initial, next[10], floats[10], shuffle7, after}]}`. `pieces` = 140 x `Queue({seed,type,minLength:1}).shift()`; rng = `RNG(seed)` value, `next()` x10, fresh `nextFloat()` x10, fresh `shuffleArray([0..6])` and value after.
// - `garbage_queue.json`: `{meta, sequences:[{options, calls:[{op, args, out, state:gq}]}]}` on `new GarbageQueue(options)`: receive(...args) -> null; confirm(cid,gameid,frame) -> bool; cancel(amount, pieceCount, legacyOpener) -> `[send, [[cid,gameid,amount,size,frame,confirmed]]]` (3rd arg = `{openerPhase}`); tank(frame, cap, hard) -> `[[cid,column,amount,size,frame]]`; round(x) -> int.
// - `damage_calc.json`: `core[chaining F,T][comboTable none,multiplier,classic guideline,modern guideline][lines 0..7][spin none,mini,normal][b2b 0..40][combo 0..30]` = `garbageCalcV2(...).garbage` with targetBonus none, piece t (any spinBonuses) or any piece with all-mini+; `handheldNonT[..same..][spin mini,normal][..]` for a non-T piece with handheld. Full grid (x targetBonus none/normal/offensive/defensive x enemies 0..7 x piece x spinBonuses, 31.2M points) is verified exhaustively by the generator to equal: lines>0 && normal -> garbage = core + tb[enemies]; lines>0 && offensive|defensive -> bonus = tb[enemies]; else garbage = core, bonus 0 (`meta.targetBonusByEnemies`).
// - `realtime_*.json`: `{meta, traces:[{name, seed, plannerSalt, params, initial{falling, y, next}, frames:[{ev?, fall, locks?}], topout, pieces}]}`. For frame i: `engine.tick(ev ?? [])`; `ev` = Game.Replay.Frame list (`{frame, type:"keydown"|"keyup", data:{key, subframe (k/10, increasing), hoisted?}}` and `{type:"ige"}` interaction/interaction_confirm garbage); `fall = [symbol, x, raw y, rot, locking, lockResets]` after the tick; `locks` = lock records (+ `pieceTime`, `keys`) of `falling.lock` events fired in that tick. 24 traces x >= 1500 frames; handling sets incl. arr 0, sdf 41, dcd > 0, cancel on/off, safelock on/off, fractional das/arr, irs/ihs off|tap; gravity 0.02, 1, 22 with may20G, 0.5 ramp; plus infinite movement, lockResets 6/lockTime 18, no hold/180, hardDrop disallowed.
//
// ## Known reference limitations (triangle 4.2.8, reproduced as-is)
// - npm 4.2.8 differs from the GitHub tree (Board.insertGarbage splice index, reset of falling in init, kev IGE); no fixture is affected (verified via TRIANGLE_SRC).
// - Direct `rotate180()` ignores `misc.allowed.spin180` (only the keydown path checks); games with spin180=false never call it. Direct `hold()` does honour `allowed.hold`.
// - `additional_offsets` / ARS `center_column` are never applied (aox/aoy stay 0): NRS/ARS/ASC rotations are not covered. O never kicks, so no immobile-O spin case exists.
// - No ARE/line-clear delay, lockout/game-over/clutch counting are TODO in triangle: topout is only flagged in LockRes. `GarbageQueue.lastTankTime` is never updated, so `messiness.timeout` rerolls on every tank once frame >= timeout.
// - Rounding detail to mirror: `Math.round` (half toward +inf) in fall, and `Math.floor`; LegacyGarbageQueue is not covered. `stats.garbage.receive` only grows via IGE frames.
// - Games are planned with a second engine via snapshot/fromSnapshot; the recorded engine never restores snapshots.
import { REF_SOURCE } from "./ref";
import { writeOut } from "./util";

const groups: Record<string, () => Promise<{ file: string; data: any; summary?: string }[]>> = {
  data: async () => {
    const { genData } = await import("./gen_data");
    return [{ file: "data.json", data: genData() }];
  },
  rotations: async () => {
    const { genRotations } = await import("./gen_rotations");
    const r = genRotations();
    return [{ file: "rotations.json", data: r.data, summary: r.summary }];
  },
  spins: async () => {
    const { genSpins } = await import("./gen_spins");
    const r = genSpins();
    return [{ file: "spins.json", data: r.data, summary: r.summary }];
  },
  games: async () => {
    const { genGames } = await import("./gen_games");
    return genGames();
  },
  bags: async () => {
    const { genBags } = await import("./gen_bags");
    return [{ file: "bags.json", data: genBags() }];
  },
  garbage: async () => {
    const { genGarbageQueue } = await import("./gen_garbage");
    const r = genGarbageQueue();
    return [{ file: "garbage_queue.json", data: r.data, summary: r.summary }];
  },
  damage: async () => {
    const { genDamage } = await import("./gen_damage");
    const r = genDamage();
    return [{ file: "damage_calc.json", data: r.data, summary: r.summary }];
  },
  realtime: async () => {
    const { genRealtime } = await import("./gen_realtime");
    return genRealtime();
  }
};

const want = process.argv.slice(2);
const names = want.length ? want : Object.keys(groups);
console.log(`refgen: reference = ${REF_SOURCE}`);
for (const n of names) {
  if (!groups[n]) throw new Error(`unknown group ${n}`);
  const t0 = performance.now();
  const files = await groups[n]();
  for (const f of files) {
    const w = writeOut(f.file, f.data);
    console.log(
      `  ${w.name.padEnd(24)} ${(w.bytes / 1024).toFixed(0).padStart(6)} KiB  ${f.summary ?? ""}`
    );
  }
  console.log(`  [${n}] ${((performance.now() - t0) / 1000).toFixed(1)}s`);
}
