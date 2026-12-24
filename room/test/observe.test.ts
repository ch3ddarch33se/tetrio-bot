// What the bot receives. (1) Every `start` the connector builds from the client library's engine equals the one our
// own engine builds for the same game (the arena's `observe`, arena/tb.wasm): the bot seat of a wasm match is played
// with the same placements at the same frames. (2) The hidden queue: changing the pieces beyond the previews and the
// randomizer's state changes nothing in a `start`. (3) Every line that the bot program is sent in a room: nothing a
// player does not see, no game seed, and nobody's name or number.
import { afterAll, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Game } from "@haelp/teto/classes";
import { Engine as Wasm } from "../../arena/js/wasm.js";
import { HANDLING, checkPlan, copyEngine, planKeys } from "../src/keys";
import { buildStart, Reveals } from "../src/observe";
import { locationCells } from "../src/pieces";
import { framesPerPiece, humanFloor } from "../src/play";
import { startTbp } from "../src/bot";
import { ROOT, TBP, bots, cleanup, setup, startBot, until } from "./helpers";
import { readyOptions, roomOptions, type Options } from "./options";
import { makeAccount } from "./server";

afterAll(() => bots.splice(0).forEach((b) => b.close()));

async function wasm() {
  const imports = { env: { now: () => performance.now() } };
  const bytes = readFileSync(join(ROOT, "arena", "tb.wasm"));
  const { module, instance } = await WebAssembly.instantiate(bytes, imports);
  const spare = await WebAssembly.instantiate(module, imports);
  return new Wasm(module, instance, spare);
}

/** Plays `pieces` pieces of a two-player game with the real bot (the second seat idle) on the library's engine and,
 *  in step, on a wasm match; `check(libStart, wasmStart)` per piece. */
async function playBoth(g: (typeof GAMES)[number], pieces: number, check: (a: any, b: any) => void) {
  const { preset, level, seed, change } = g;
  const player = { seed, gameid: 1, username: "b", handling: { ...HANDLING } };
  const options = readyOptions({ ...roomOptions(preset), ...change }, player);
  const players = [{ gameid: 1 }, { gameid: 2 }] as any;
  const e: any = Game.createEngine(options as any, 1, players);
  const w = await wasm();
  const imported = w.call({ op: "import_tetrio", options: { ...options, presets: undefined } });
  expect(imported.errors ?? []).toEqual([]);
  const made = w.call({ op: "match_new", rules: imported.rules, seed, seats: [{ kind: "bot" }, { kind: "human" }] });
  expect(made.ok).toBe(true);
  const bot = await startBot();
  const rules = await bot.rules({ tetrio_options: options, profile: level });
  expect(rules.type).toBe("ready");
  const profile = JSON.parse(readFileSync(join(ROOT, "profile.json"), "utf8"))[level];
  const floor = profile.human ? humanFloor(framesPerPiece(profile.pps)) : 0;
  const reveals = new Reveals(options.nextcount);
  let lastLock = 0;
  let compared = 0;
  let wasmFrame = 0;
  const wasmTo = (frame: number) => {
    while (wasmFrame < frame) {
      const r = w.call({ op: "match_tick" });
      if (!r.ok) throw new Error(r.error);
      wasmFrame = r.frame;
    }
  };
  for (let n = 0; n < pieces && !e.toppedOut; n++) {
    const at = lastLock + floor;
    while (e.frame < at) e.tick([]);
    wasmTo(e.frame);
    reveals.update(e);
    const mine = buildStart(e, { options, reveals, opponents: [], senders: [2], targetedBy: TARGETED });
    const theirs = w.call({ op: "observe", seat: 0 });
    if (!theirs.ok) throw new Error(theirs.error);
    check(mine, theirs.start);
    compared++;
    const reply = await bot.suggest(mine);
    expect(reply.type).toBe("suggestion");
    const move = reply.moves[0];
    const inputs = reply.move_info.inputs;
    const plan: any = planKeys(e, inputs, inputs.map(() => e.frame));
    expect(typeof plan).not.toBe("string");
    expect(checkPlan(e, plan, locationCells(move.location))).toBeNull();
    // the library: keys up to the lock; wasm: the same placement as a move in the lock frame
    while (e.frame < plan.lockFrame) e.tick(plan.keys.filter((k: any) => k.frame === e.frame));
    wasmTo(plan.lockFrame);
    const hold = inputs.includes("hold");
    const placement = { location: move.location, spin: move.spin };
    const r = w.call({ op: "match_tick", moves: [{ seat: 0, hold, placement }] });
    if (!r.ok) throw new Error(r.error);
    expect(r.rejected).toEqual([]);
    wasmFrame = r.frame;
    e.tick(plan.keys.filter((k: any) => k.frame === e.frame));
    lastLock = plan.lockFrame;
    expect(e.stats.pieces).toBe(n + 1);
  }
  bot.close();
  return compared;
}

// every field but `opponents` (the idle seat receives the bot's attacks in the wasm match only) and `current`'s y
const FIELDS = ["hold", "queue", "combo", "back_to_back", "board", "pieces", "b2b", "sent_total", "multiplier",
  "garbage_cap", "can_hold", "incoming", "last_cleared", "twenty_g", "frame", "randomizer", "targeted_by"];
const canon = (v: any): string =>
  v && typeof v === "object" && !Array.isArray(v)
    ? `{${Object.keys(v).sort().map((k) => `${k}:${canon(v[k])}`).join(",")}}`
    : Array.isArray(v) ? `[${v.map(canon).join(",")}]` : JSON.stringify(v);

const differences: Record<string, number> = {};
/** A two-player round: no enemy counted (play.ts, the arena's 1v1 observation). */
const TARGETED = 0;
/** Gravity, the garbage multiplier and the garbage cap start to grow after 5 seconds, not after minutes. */
const GROWING = {
  gmargin: 300, gincrease: 0.0035, garbagemargin: 300, garbageincrease: 0.008, garbagecapmargin: 300,
  garbagecapincrease: 0.01, garbagecapmax: 20
};
const GAMES: { preset: string; level: string; seed: number; change?: Options }[] = [
  { preset: "tetra league", level: "train-s", seed: 11 },
  { preset: "tetra league", level: "train-b", seed: 12, change: GROWING },
  { preset: "tetra league (season 1)", level: "train-d", seed: 13 },
  { preset: "default", level: "train-x", seed: 14 },
  { preset: "quickplay", level: "train-b", seed: 15 },
  { preset: "4wide", level: "train-s", seed: 16 }
];
test("every start equals our engine's observation (five presets, four levels, 40 pieces each)", async () => {
  let n = 0;
  for (const game of GAMES) {
    n += await playBoth(game, 40, (a, b) => {
      // `current`: the arena's bot seat is placed, not played, so its piece does not fall before the move; in a
      // room it falls under gravity, and the connector says where it is: the same piece, column and rotation, at
      // most the rows gravity can have moved it lower
      const c1 = a.current;
      const c2 = b.current;
      const fell = c2.y - c1.y;
      if (c1.type !== c2.type || c1.orientation !== c2.orientation || c1.x !== c2.x || fell < 0 || fell > 2) {
        differences.current = (differences.current ?? 0) + 1;
        if (differences.current === 1) console.log(`current: ours ${canon(c1)} wasm ${canon(c2)}`);
      }
      for (const f of FIELDS) {
        if (canon(a[f]) !== canon(b[f])) {
          differences[f] = (differences[f] ?? 0) + 1;
          if (differences[f] === 1) {
            const show = (v: any) =>
              f === "board" ? `${v.length} rows, top ${JSON.stringify(v.slice(-2))}` : JSON.stringify(v);
            console.log(`first difference in ${f} (piece ${a.pieces}): ours ${show(a[f])} wasm ${show(b[f])}`);
          }
        }
      }
    });
  }
  expect(differences).toEqual({});
  expect(n).toBe(40 * GAMES.length);
}, 120_000);

test("the hidden queue: pieces beyond the previews and the randomizer change nothing the bot receives", async () => {
  const player = { seed: 5, gameid: 1, username: "b", handling: { ...HANDLING } };
  const options = readyOptions(roomOptions("tetra league"), player);
  const e: any = Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }] as any);
  const bot = await startBot();
  await bot.rules({ tetrio_options: options, profile: "train-b" });
  const reveals = new Reveals(options.nextcount);
  let checked = 0;
  for (let n = 0; n < 120 && !e.toppedOut; n++) {
    reveals.update(e);
    const start = buildStart(e, { options, reveals, opponents: [], senders: [2], targetedBy: 1 });
    // the same state with another hidden queue: every piece after the previews replaced, the bag's rng reseeded
    const other = copyEngine(e);
    const q = other.queue;
    const shown = options.nextcount;
    for (let i = shown; i < q.length; i++) q[i] = q[i] === "i" ? "o" : "i";
    q.bag = new q.bag.constructor(999 + n);
    const start2 = buildStart(other, { options, reveals, opponents: [], senders: [2], targetedBy: 1 });
    expect(JSON.stringify(start2)).toBe(JSON.stringify(start));
    expect(start.queue.length).toBeLessThanOrEqual(1 + shown);
    checked++;
    const reply = await bot.suggest(start);
    const inputs = reply.move_info.inputs;
    const plan: any = planKeys(e, inputs, inputs.map(() => e.frame));
    while (e.stats.pieces === n) e.tick(plan.keys.filter((k: any) => k.frame === e.frame));
    if (n % 7 === 3) e.receiveGarbage({ frame: e.frame, amount: 2, size: 1, cid: n, gameid: 2, confirmed: true });
  }
  bot.close();
  expect(checked).toBe(120);
}, 60_000);

/** Every key and every value in `v`, however deep. */
function* inside(v: unknown): Generator<unknown> {
  if (v && typeof v === "object") {
    for (const [k, x] of Object.entries(v)) {
      if (!Array.isArray(v)) yield k;
      yield* inside(x);
    }
  } else yield v;
}

test("every message to the bot program in a room: no game seed, no name, no account or game number", async () => {
  const dir = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-lines-"));
  const log = join(dir, "lines");
  // the program with everything that is written to it kept in a file
  const kept = () => startTbp(["sh", "-c", 'tee -a "$0" | "$1"', log, TBP], ROOT);
  const { server, connector } = setup({ preset: "tetra league", ft: 9, level: "x", startBot: kept });
  try {
    server.idle = [makeAccount("idler", "user")]; // three players: the bot chooses a target
    server.rivalHp = Infinity;
    const room = server.rooms.get("ABCD")!;
    const pieces = () => connector.player?.records.length ?? 0;
    const ended = () => connector.player === null;
    await connector.connect();
    server.startGame(room);
    await until(() => pieces() >= 12, 60_000, "twelve pieces");
    server.endGame();
    await until(ended, 5_000, "the end of the round");
    server.startGame(room);
    await until(() => pieces() >= 2, 30_000, "the second round");
    const players = server.toClient.filter((m) => m.command === "game.ready").flatMap((m) => m.data.players);
    expect(players.length).toBe(6);
    const seeds = players.map((p: any) => p.options.seed);
    const hidden = new Set([...seeds, ...players.flatMap((p: any) => [p.userid, p.options.username])]);
    const lines = readFileSync(log, "utf8").trim().split("\n").map((l) => JSON.parse(l));
    expect([...new Set(lines.map((m) => m.type))].sort()).toEqual(["rules", "start", "stop", "suggest"]);
    let own = 0;
    for (const { seed, ...line } of lines) {
      // the bot's own seed, a new random one every round (NOTES.md §5b), is the only one, and only in `rules`
      if (seed !== undefined) {
        own++;
        expect(line.type).toBe("rules");
        expect(hidden).not.toContain(seed);
      }
      for (const x of inside(line)) {
        expect(["seed", "username", "userid", "gameid", "_id", "id"]).not.toContain(x as any);
        expect(hidden).not.toContain(x);
      }
    }
    expect(own).toBe(2);
    expect(server.violations).toEqual([]);
  } finally {
    await cleanup(server, connector);
    rmSync(dir, { recursive: true, force: true });
  }
}, 120_000);
