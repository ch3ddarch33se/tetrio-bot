// The round player alone on the library's engine, without a server: frame by frame, each answer of the bot used at
// the next frame (no clock). Pieces that would lock by themselves before the level's first key, and the targeting.
import { afterAll, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Game } from "@haelp/teto/classes";
import type { BotLink } from "../src/bot";
import { HANDLING } from "../src/keys";
import { Reveals } from "../src/observe";
import { RoundPlayer, framesPerPiece, humanFloor } from "../src/play";
import { levelTable } from "../src/room";
import { ROOT, bots, cellSet, startBot } from "./helpers";
import { readyOptions, roomOptions, type Options } from "./options";

afterAll(() => bots.splice(0).forEach((b) => b.close()));

interface Solo {
  seed?: number;
  level?: string;
  bot?: BotLink;
  change?: Options;
  opponents?: any[];
  prepare?: (engine: any) => void;
  aim?: (kill: boolean, target?: number) => void;
}

/** Plays until `pieces` pieces have locked (or the board is full); the engine, the player and the keys still down. */
async function solo(pieces: number, s: Solo) {
  const player = { seed: s.seed ?? 21, gameid: 1, username: "b", handling: { ...HANDLING } };
  const options = readyOptions({ ...roomOptions("tetra league"), ...s.change }, player);
  const e: any = Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }, { gameid: 3 }] as any);
  s.prepare?.(e);
  const name = s.level ?? "train-b";
  const level = { name, ...levelTable(ROOT)[name] };
  const real = s.bot ?? (await startBot());
  if (!s.bot) expect((await real.rules({ tetrio_options: options, profile: name })).type).toBe("ready");
  let open: Promise<any> | null = null;
  const link = { ...real, suggest: (start: any) => (open = real.suggest(start)) } as BotLink;
  const p = new RoundPlayer(e, options, level, () => link, () => s.opponents ?? [], [2, 3], () => {}, {}, s.aim);
  const down = new Set<string>();
  const tick = () => {
    const { keys } = p.tick(e.frame);
    for (const k of keys) k.type === "keydown" ? down.add(k.data.key) : down.delete(k.data.key);
    return keys;
  };
  while (p.locks.length < pieces && !e.toppedOut) {
    e.tick(tick());
    await open;
    open = null;
  }
  tick();
  return { p, level, down };
}

const played = (p: RoundPlayer) => {
  for (const r of p.records) expect(cellSet(r.cells)).toBe(cellSet(r.intended));
  expect(p.errors).toEqual([]);
  expect(p.unplanned).toBe(0);
  expect(p.voided).toBe(0);
};

test("a room with a short lock delay and 20G: every piece is played before it locks by itself", async () => {
  // 12 frames after the spawn, long before the floor of train-d (38 frames)
  const { p, level } = await solo(40, { level: "train-d", change: { g: 25, gincrease: 0, locktime: 12 } });
  expect(humanFloor(framesPerPiece(level.pps))).toBeGreaterThan(13);
  expect(p.records.length).toBe(40);
  played(p);
});

test("a piece that would lock before the bot's first key: the same keys earlier, their gaps kept", async () => {
  // the stack reaches the spawn (two free columns at the left), and the bot answers with times past the lock delay
  const prepare = (e: any) => {
    for (let y = 0; y < 20; y++) for (let x = 2; x < 10; x++) e.board.state[y][x] = { mino: "gb", connections: 0 };
  };
  const real = await startBot();
  const player = { seed: 21, gameid: 1, username: "b", handling: { ...HANDLING } };
  await real.rules({ tetrio_options: readyOptions(roomOptions("tetra league"), player), profile: "train-d" });
  const suggest = async (start: any) => {
    const r = await real.suggest(start);
    const key_times = r.move_info.inputs.map((_: any, i: number) => 1000 + 100 * i);
    return { ...r, time: key_times.at(-1), key_times };
  };
  const { p } = await solo(1, { level: "train-d", bot: { ...real, suggest } as BotLink, prepare });
  played(p);
  const [r] = p.records;
  expect(p.firstPlanFailures).toBe(1);
  expect(p.failures[0]).toContain("the piece locked before input 0");
  expect(r.how).toBe("hurried");
  expect(r.lockFrame).toBeLessThan(60);
  expect(r.keyFrames.length).toBeGreaterThan(1);
  for (let i = 1; i < r.keyFrames.length; i++) {
    expect(r.keyFrames[i] - r.keyFrames[i - 1]).toBeGreaterThanOrEqual(3);
  }
});

test("fast gravity: a held shift during which the piece would fall past a gap is tapped instead", async () => {
  // a wall of 19 rows between the piece and the left columns: the O stands on row 19 when the answer comes, and falls
  // three rows in the two frames a shift is held
  const prepare = (e: any) => {
    e.initiatePiece("o");
    for (let y = 0; y < 19; y++) e.board.state[y][2] = { mino: "gb", connections: 0 };
  };
  const suggest = async () => ({
    type: "suggestion",
    moves: [{ location: { type: "O", orientation: "north", x: 0, y: 0 }, spin: "none" }],
    move_info: { inputs: ["das_left", "hard_drop"] }
  });
  const bot = { ...(await startBot()), suggest } as unknown as BotLink;
  const { p } = await solo(1, { level: "x", bot, prepare, change: { g: 1.5, gincrease: 0 } });
  played(p);
  expect(p.failures.length).toBe(1);
  expect(p.records[0].how).toBe("at once");
  expect(cellSet(p.records[0].cells)).toBe("0,0 0,1 1,0 1,1");
});

test("hard drop off: every piece is placed by soft drop and lock delay, and no key stays down", async () => {
  const { p, down } = await solo(15, { level: "train-x", change: { allow_harddrop: false, g: 0.05 } });
  expect(p.records.length).toBe(15);
  played(p);
  expect(p.records.filter((r) => r.how === "plain").length).toBe(0);
  expect([...down]).toEqual([]);
}, 60_000);

test("no previews shown: the bag is told as a player sees it, also when two pieces appear in one frame", async () => {
  const player = { seed: 5, gameid: 1, username: "b", handling: { ...HANDLING } };
  const options = readyOptions({ ...roomOptions("tetra league"), display_next: false }, player);
  const engine = () => Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }] as any) as any;
  const full = engine();
  full.queue.minLength = 200;
  const deal: string[] = [full.falling.symbol, ...full.queue].map((p: string) => p.toUpperCase());
  const e = engine();
  const never = { suggest: () => new Promise(() => {}) } as unknown as BotLink;
  let starts = 0;
  const onStart = (start: any) => {
    starts++;
    const seen = Reveals.dealt(e);
    expect(start.queue).toEqual([deal[seen - 1]].map((p) => (e.held && start.queue[0] !== p ? start.queue[0] : p)));
    const bag = deal.slice(seen, Math.ceil(seen / 7) * 7);
    expect([...start.randomizer.bag_state].sort()).toEqual((bag.length ? bag : [..."ZLOSIJT"]).sort());
  };
  const level = { name: "hard", ...levelTable(ROOT).hard };
  const p = new RoundPlayer(e, options, level, () => never, () => [], [2], () => {}, { onStart });
  // drop, hold then drop, drop then hold, hold: each in one frame
  const moves = [["hardDrop"], ["hold", "hardDrop"], ["hardDrop", "hold"], ["hardDrop", "hardDrop"], ["hold"]];
  for (let n = 0; n < 25; n++) {
    p.tick(e.frame);
    const keys = moves[(n * 3 + (n >> 2)) % moves.length].flatMap((key, i) => [
      { type: "keydown", frame: e.frame, data: { key, subframe: i / 5 } },
      { type: "keyup", frame: e.frame, data: { key, subframe: i / 5 + 0.1 } }
    ]);
    e.tick(keys);
    e.board.state.forEach((row: any[]) => row.fill(null));
    for (let i = 0; i < 9; i++) (p.tick(e.frame), e.tick([]));
  }
  expect(e.held).not.toBeNull();
  expect(starts).toBeGreaterThan(20);
});

test("the targeting follows the suggestion: the kill flag and the target's game id", async () => {
  const real = await startBot();
  const calls: any[] = [];
  const options = readyOptions(roomOptions("tetra league"), { seed: 21, gameid: 1, username: "b", handling: {} });
  await real.rules({ tetrio_options: options, profile: "train-b" });
  let n = 0;
  const suggest = async (start: any) => {
    const r = await real.suggest(start);
    expect(start.opponents.length).toBe(2); // the one not spectated is left out
    n++;
    return { ...r, move_info: { ...r.move_info, kill: n === 2, target: n === 3 ? undefined : 1 } };
  };
  const engine: any = Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }] as any);
  const opponents = [7, 8, 9].map((gameid) => ({ gameid, engine, live: gameid !== 7, alive: true }));
  const aim = (...a: any[]) => calls.push(a);
  await solo(3, { bot: { ...real, suggest } as BotLink, opponents, aim });
  expect(calls).toEqual([[false, 9], [true, 9], [false, undefined]]);
});

test("a bot program started anew in mid-round plays on as the one before: it knows of the well let go", async () => {
  // a level that lets every open well go, but never two running: what a program knows shows at the next one
  const p = JSON.parse(readFileSync(join(ROOT, "profile.json"), "utf8"))["train-d"];
  const profile = { ...p, human: { ...p.human, miss_four_lines: 1, miss_t_spin: 0, miss_spin: 0 } };
  const options = readyOptions(roomOptions("tetra league"), { seed: 21, gameid: 1, username: "b", handling: {} });
  const rules = { tetrio_options: options, profile, seed: 4 };
  const program = async () => {
    const bot = await startBot();
    expect((await bot.rules(rules)).type).toBe("ready");
    return bot;
  };
  const one = await program(); // answers everything, by its own memory
  let bot = await program(); // replaced whenever it has let a well go
  let [replaced, spoiled, again] = [0, false, 0];
  const suggest = async (start: any) => {
    const reply = await bot.suggest(start);
    const { well_left, ...own } = start;
    expect(await one.suggest(own)).toEqual(reply);
    const m = reply.move_info.missed;
    if (m?.what !== "chance" || m.lines < 4) return reply;
    replaced++;
    bot.close();
    bot = await program();
    spoiled = !spoiled && replaced % 2 === 0;
    if (!spoiled) return reply;
    // a move no key reaches: the new program is asked about the same piece again, and lets the same well go again
    const [move] = reply.moves;
    return { ...reply, moves: [{ ...move, location: { ...move.location, y: move.location.y + 30 } }] };
  };
  for (let seed = 1; again < 3; seed++) {
    expect(seed).toBeLessThan(20);
    const { p } = await solo(300, { seed, level: "train-d", bot: { ...one, suggest } as BotLink });
    again += p.records.filter((r) => r.how === "again" && r.missed?.what === "chance" && r.missed.lines! >= 4).length;
  }
}, 60_000);
