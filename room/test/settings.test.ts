// The settings the bot plays (src/limits.ts), shown by comparison: games on the client library's engine under each
// value the table allows, alone and mixed, with holds, tucks, spins and an opponent's garbage; our own engine replays
// every one of them (crates/engine/tests/replay.rs, a `full` snapshot after every lock) and must agree in all.
// ROOM_SETTINGS (default 1) is the number of games per value; with n of them n × 60 games mix the settings. To try a
// value before it gets into the table: ROOM_ALSO (JSON, `{"stock": [3]}`) adds it whatever the table says, ROOM_KEYS
// (`stock,map`) plays these settings only.
import { expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Game } from "@haelp/teto/classes";
import { getFullFrame } from "@haelp/teto/src/classes/game/utils.ts";
import { HANDLING, copyEngine, planKeys, type Input, type KeyEvent } from "../src/keys";
import { PLAYED, allows, libraryLimit } from "../src/limits";
import { ROOT } from "./helpers";
import { readyOptions, roomOptions, type Options } from "./options";
import { Rng, fullGame } from "./server";

const GAMES = Number(process.env.ROOM_SETTINGS ?? 1);
const ALSO: Record<string, unknown[]> = JSON.parse(process.env.ROOM_ALSO ?? "{}");
const KEYS = process.env.ROOM_KEYS?.split(",") ?? Object.keys(PLAYED);
const PIECES = 45;

/** Values between the ends of the table's ranges (the ends are tried too, where a game can be played with them). */
const BETWEEN: Record<string, unknown[]> = {
  boardwidth: [6, 8, 10, 12],
  boardheight: [12, 20, 28],
  nextcount: [3],
  g: [0.05, 0.3, 1, 5, 19.5, 20.5],
  gincrease: [0.0035, 0.05],
  gmargin: [0, 600],
  locktime: [5, 10, 15, 60],
  lockresets: [5, 15],
  b2bcharge_at: [1, 8],
  b2bcharge_base: [3],
  allclear_garbage: [3, 20],
  allclear_b2b: [1, 4],
  garbagemultiplier: [0.5, 1.7, 2.5],
  garbageincrease: [0.008, 0.05],
  garbagemargin: [0, 300],
  garbagecap: [1, 4, 8],
  garbagecapincrease: [0.05],
  garbagecapmargin: [300],
  garbagecapmax: [6, 40],
  garbagespeed: [10, 20, 60],
  garbageholesize: [2, 3],
  messiness_change: [0.25],
  messiness_inner: [0.3],
  openerphase: [7, 20]
};

/** What to try for a setting: every value of a list, both ends of a range and some between. */
function samples(key: string): unknown[] {
  const allowed = PLAYED[key];
  const own = allowed === "any" ? [] : Array.isArray(allowed) ? allowed : [];
  const range = allowed !== "any" && !Array.isArray(allowed) ? (allowed as { min: number; max: number }) : null;
  return [...own, ...(range ? [range.min, ...(BETWEEN[key] ?? []), range.max] : []), ...(ALSO[key] ?? [])];
}

/** A room as the server gives it to its players: with garbage (test/options.ts `readyOptions`). */
const roomWith = (preset: string): Options => ({ ...roomOptions(preset), hasgarbage: true });

const drops = (o: Options): Input => (o.allow_harddrop === false ? "sonic_drop" : "hard_drop");

/** One game: greedy drops, one in eight pieces a random walk with tucks, spins and holds, and an opponent's garbage
 *  that acknowledges what was sent to it. The events of a replay file. */
function play(room: Options, seed: number) {
  const rng = new Rng(seed);
  const [gameid, rival] = [101, 202];
  const player = { seed: seed * 7919 + 13, gameid, username: "x", handling: { ...HANDLING } };
  const o: Options = { ...readyOptions(room, player), hasgarbage: room.hasgarbage };
  delete o.presets;
  const e: any = Game.createEngine(o as any, gameid, [{ gameid }, { gameid: rival }] as any);
  const events: any[] = [{ frame: 0, type: "start", data: {} }, getFullFrame(o as any)];
  let topout = false;
  // what ends the game, and the library leaves to the server: a spawn into full cells (after a hold too), and without
  // `nolockout` a lock above the field (src: TETR.IO client _InternalLockout, crates/engine/src/game.rs)
  let above = false;
  e.events.on("falling.lock.pre", () => {
    above = e.falling.absoluteBlocks.every(([, y]: number[]) => y >= o.boardheight);
  });
  e.events.on("falling.lock", ({ lines }: any) => (topout ||= !o.nolockout && above && !(lines > 0 && o.clutch)));
  e.events.on("falling.new", () => (topout ||= e.toppedOut));
  let [iid, id] = [0, 1];
  const confirms: { at: number; ige: any }[] = [];
  const [pause, size] = [rng.int(10, 130), rng.int(1, 8)]; // the rival: from a trickle to more than fits
  let attack = rng.int(20, 160);
  let end = -1;
  const step = (keys: KeyEvent[] = []) => {
    const f = e.frame;
    const iges: any[] = f === 0 ? [{ id: id++, frame: 0, type: "target", data: { targets: [rival] } }] : [];
    while (confirms.length && confirms[0].at <= f) iges.push(confirms.shift()!.ige);
    if (o.hasgarbage && f >= attack) {
      attack = f + rng.int(pause >> 1, pause * 2);
      iid++;
      const data = {
        type: "garbage", frame: Math.max(0, f - rng.int(0, 5)), gameid: rival, iid, cid: iid,
        ackiid: Math.max(0, e.igeHandler.snapshot().iid - rng.int(0, 3)), amt: rng.int(1, size), x: 0, y: 0,
        size: o.garbageholesize ?? 1
      };
      iges.push({ id: id++, frame: f, type: "interaction", data });
      const at = f + (rng.next() < 0.2 ? rng.int(40, 80) : rng.int(0, 15));
      confirms.push({ at, ige: { id: id++, frame: f, type: "interaction_confirm", data } });
      confirms.sort((a, b) => a.at - b.at);
    }
    const now = [...iges.map((data) => ({ frame: f, type: "ige", data })), ...keys];
    const n = e.stats.pieces;
    e.tick(now);
    events.push(...now);
    if (topout) end = f;
    else if (e.stats.pieces !== n) events.push({ frame: e.frame, type: "full", data: { game: fullGame(e) } });
  };
  let last = -1;
  while (e.stats.pieces < PIECES && end < 0 && e.frame < 20_000) {
    for (let i = rng.int(0, 8); i > 0 && end < 0; i--) step();
    if (end >= 0) break;
    if (e.stats.pieces === last) {
      step();
      continue;
    }
    last = e.stats.pieces;
    const keys = (rng.next() < 0.125 && walk(e, o, rng)) || greedy(e, o, rng);
    while (keys && keys.length && end < 0) step(keys.splice(0, keys.filter((k) => k.frame === e.frame).length));
  }
  const reason = end >= 0 ? "topout" : "winner";
  events.push({ frame: end >= 0 ? end : e.frame, type: "end", data: { gameoverreason: reason } });
  events.sort((a, b) => a.frame - b.frame);
  // without garbage there is no attack; the library counts one all the same
  const garbage = { ...e.stats.garbage, ...(o.hasgarbage ? {} : { sent: 0, attack: 0 }) };
  const stats = { lines: e.stats.lines, piecesplaced: e.stats.pieces, garbage };
  return {
    id: `settings-${seed}`, gamemode: "custom", ts: "2026-12-24T00:00:00.000Z", version: 1,
    users: [{ id: "a", username: "x" }],
    replay: { frames: end >= 0 ? end : e.frame, events, options: o, results: { gameoverreason: reason, stats } }
  };
}

function walk(e: any, o: Options, rng: Rng): KeyEvent[] | null {
  const pool: Input[] = ["left", "right", "cw", "ccw", "das_left", "das_right", "soft_drop", "sonic_drop"];
  if (o.allow180) pool.push("flip");
  const inputs: Input[] = rng.next() < 0.3 ? ["hold"] : [];
  for (let i = rng.int(1, 6); i > 0; i--) inputs.push(pool[rng.int(0, pool.length - 1)]);
  inputs.push(drops(o));
  const plan = planKeys(e, inputs, inputs.map((_, i) => e.frame + 1 + i * rng.int(0, 3)));
  return typeof plan === "string" ? null : plan.keys;
}

/** The drop with the best board after it (lines, holes, bumps, height). */
function greedy(e: any, o: Options, rng: Rng): KeyEvent[] | null {
  const { state: board, width } = e.board;
  const free = (cells: number[][]) => cells.every(([x, y]) => x >= 0 && x < width && y >= 0 && board[y]?.[x] === null);
  const found: { inputs: Input[]; score: number }[] = [];
  for (const rot of [[], ["cw"], ["ccw"]] as Input[][]) {
    const c = copyEngine(e);
    const key = rot[0] === "cw" ? "rotateCW" : "rotateCCW";
    const press = (type: string, subframe: number) => ({ type, frame: c.frame, data: { key, subframe } });
    if (rot.length) c.tick([press("keydown", 0), press("keyup", 0.1)]);
    for (const dir of [-1, 1]) {
      let cells: number[][] = c.falling.absoluteBlocks.map(([x, y]: number[]) => [x, y]);
      for (let n = 0; free(cells); n++, cells = cells.map(([x, y]) => [x + dir, y])) {
        let at = cells;
        for (let down = at; free(down); down = at.map(([x, y]) => [x, y - 1])) at = down;
        const inputs = [...rot, ...Array(n).fill(dir < 0 ? "left" : "right"), drops(o)] as Input[];
        found.push({ inputs, score: cost(board, width, at) + rng.next() * 0.01 });
      }
    }
  }
  found.sort((a, b) => a.score - b.score);
  for (const { inputs } of found.slice(0, 6)) {
    const plan = planKeys(e, inputs, inputs.map(() => e.frame));
    if (typeof plan !== "string") return plan.keys;
  }
  return null;
}

function cost(board: any[][], width: number, at: number[][]) {
  const full = (x: number, y: number) => board[y][x] !== null || at.some(([a, b]) => a === x && b === y);
  const rows = board.map((_, y) => Array.from({ length: width }, (_, x) => full(x, y)));
  const kept = rows.filter((r) => !r.every(Boolean));
  let [holes, bumps, sum, before] = [0, 0, 0, -1];
  for (let x = 0; x < width; x++) {
    const h = kept.findLastIndex((r) => r[x]) + 1;
    for (let y = 0; y < h; y++) if (!kept[y][x]) holes++;
    if (before >= 0) bumps += Math.abs(h - before);
    before = h;
    sum += h;
  }
  return -0.76 * (rows.length - kept.length) + 0.72 * holes + 0.18 * bumps + 0.26 * sum;
}

/** Replays the games with our engine; the names of those that differ, with the first difference. */
async function replayed(games: { name: string; file: object }[]): Promise<string[]> {
  const dir = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-settings-"));
  try {
    const names = games.map((g, i) => {
      const name = `g${String(i).padStart(5, "0")}.ttr`;
      writeFileSync(join(dir, name), JSON.stringify(g.file));
      return name;
    });
    const log = join(dir, "replay.log");
    const p = Bun.spawn(["cargo", "test", "--offline", "-q", "-p", "tb-engine", "--test", "replay"], {
      cwd: ROOT,
      env: { ...process.env, TETRIO_REPLAY_DIR: dir, TETRIO_REPLAY_LOG: log },
      stdout: "ignore",
      stderr: "ignore"
    });
    await p.exited;
    const verdicts = readFileSync(log, "utf8").split("\n").filter((l) => l.startsWith("file "));
    expect(verdicts.length).toBe(names.length);
    return verdicts.flatMap((v) => {
      const game = games[Number(/^file (\d+)/.exec(v)![1])];
      return /: exact\b/.test(v) ? [] : [`${game.name}: ${v.replace(/^file \d+ /, "").slice(0, 200)}`];
    });
  } finally {
    rmSync(dir, { recursive: true }); // about 85 kB a game
  }
}

test("the table has every setting the importer reads", () => {
  const source = readFileSync(join(ROOT, "crates", "engine", "src", "tetrio.rs"), "utf8");
  const read = [...source.matchAll(/\bo\s*\.(?:flag|number|whole|choice|text|get|default_only)\(\s*"(\w+)"/g)];
  const mods = [...source.matchAll(/"(zenith_\w+)",?\s*ZenithMod::/g)];
  const names = new Set([...read, ...mods].map((m) => m[1]));
  expect(names.size).toBeGreaterThan(100);
  expect([...names].filter((n) => !Object.hasOwn(PLAYED, n))).toEqual([]);
  expect(Object.keys(PLAYED).filter((n) => !names.has(n))).toEqual([]);
});

test("settings the library plays differently are refused", () => {
  // found by these comparisons (review of 2026-12-23): the library's engine and ours part under each of them
  const known: Options = {
    boardwidth: [5, 7, 9, 11], messiness_timeout: [60, 180], stock: [1, 3], infinite_stock: [true], no_szo: [true],
    map: ["_".repeat(10) + "######_###"], garbageblocking: ["none", "limited blocking"], spinbonuses: ["stupid"],
    g: [20]
  };
  const base = roomOptions("tetra league");
  expect(libraryLimit(base)).toBeNull();
  for (const [key, values] of Object.entries(known)) {
    for (const v of values) expect(libraryLimit({ ...base, [key]: v })).toContain(`${key} ${String(v).slice(0, 20)}`);
  }
  expect(libraryLimit({ ...base, g: 1, allow_harddrop: false })).toBe("gravity (g 1)");
  expect(libraryLimit({ ...base, g: 1 })).toBeNull();
});

test("every value the table allows: the library's engine and ours play the same game", async () => {
  const base = roomWith("tetra league");
  const games: { name: string; file: object }[] = [];
  const all = KEYS.map((key) => ({ key, values: samples(key) })).filter((s) => s.values.length > 0);
  for (const { key, values } of all) {
    for (const v of values) {
      const room = { ...base, [key]: v };
      if (!ALSO[key]?.includes(v)) expect(allows(PLAYED[key], v)).toBe(true);
      for (let n = 0; n < GAMES; n++) games.push({ name: `${key} ${v}`, file: play(room, games.length + 1) });
    }
  }
  const single = games.length;
  const rng = new Rng(5);
  const pick = <T>(a: T[]) => a[rng.int(0, a.length - 1)];
  for (let n = 0; n < 60 * GAMES; n++) {
    const preset = pick(["tetra league", "tetra league (season 1)", "default", "quickplay", "4wide"]);
    const room = roomWith(preset);
    const changed = Array.from({ length: rng.int(2, 6) }, () => {
      const { key, values } = pick(all);
      room[key] = pick(values as any[]);
      return `${key} ${room[key]}`;
    });
    if (libraryLimit(room) !== null) continue;
    games.push({ name: `${preset}, ${changed.join(", ")}`, file: play(room, 5000 + n) });
  }
  const differ = await replayed(games);
  console.log(`settings: ${single} games with one value, ${games.length - single} mixed, ${differ.length} differ`);
  expect(differ).toEqual([]);
}, 1_200_000);
