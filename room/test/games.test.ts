// `game <name>`: every game is the library's preset and nothing of the game before it.
import { afterEach, expect, test } from "bun:test";
import { roomConfigPresets } from "@haelp/teto/src/classes/room/presets.ts";
import { GAMES, gameSettings } from "../src/games";
import type { Connector } from "../src/room";
import { cleanup, setup, sleep, until } from "./helpers";
import { ENGINE_DEFAULTS, PRESETS, roomOptions } from "./options";
import { StandIn } from "./server";

let current: { server: StandIn; connector?: Connector } | null = null;
afterEach(async () => {
  if (current) await cleanup(current.server, current.connector);
  current = null;
});

type Items = { index: string; value: unknown }[];
const LISTED = roomConfigPresets as Record<string, Items>;
/** The settings of a room before any game: the client engine's defaults (test/options.ts), its own limit and music. */
const OWN = { userLimit: 10, gamebgm: "its own" };
const FRESH = {
  ...Object.fromEntries(Object.entries(ENGINE_DEFAULTS).map(([k, v]) => [`options.${k}`, v])),
  ...OWN
};
const after = (room: Record<string, unknown>, items: Items) => ({
  ...room,
  ...Object.fromEntries(items.map((i) => [i.index, i.value]))
});
/** The ordered pairs of games after which the second is not what it is alone in a fresh room. */
function leftovers(items: (preset: string) => Items) {
  const pairs = PRESETS.flatMap((a) => PRESETS.filter((b) => b !== a).map((b) => [a, b]));
  expect(pairs.length).toBe(90);
  return pairs.filter(([a, b]) => !Bun.deepEquals(after(after(FRESH, items(a)), items(b)), after(FRESH, items(b))));
}

test("all 90 ordered pairs of games: the second is the same as alone", () => {
  expect(Object.values(GAMES).sort()).toEqual([...PRESETS].sort());
  expect(leftovers((p) => gameSettings(p, OWN))).toEqual([]);
  // the presets as the library sends them leave something behind: this test sees it
  expect(leftovers((p) => LISTED[p]).length).toBe(45);
});

test("a game is its preset, and besides it only defaults of what other presets change", () => {
  const touched = new Set(PRESETS.flatMap((p) => LISTED[p].map((i) => i.index)));
  for (const preset of PRESETS) {
    const items = gameSettings(preset, OWN);
    expect(items.map((i) => i.index).sort()).toEqual([...touched].sort());
    const listed = new Set(LISTED[preset].map((i) => i.index));
    expect(items.filter((i) => listed.has(i.index))).toEqual(LISTED[preset] as any);
    for (const { index, value } of items) if (!listed.has(index)) expect([index, value]).toEqual([index, FRESH[index]]);
  }
  // a room whose limit and music are not known keeps them
  const unknown = gameSettings("classic", { userLimit: undefined, gamebgm: undefined }).map((i) => i.index);
  expect(unknown).not.toContain("userLimit");
  expect(unknown).not.toContain("gamebgm");
});

test("one game after another in a room: each playable one is played, the others say why not", async () => {
  const s = setup({ host: true });
  current = s;
  const { server, connector, out } = s;
  await connector.connect();
  const room = server.rooms.get(connector.room!.id)!;
  const seat = () => connector.room!.self!.bracket;
  const game = async (name: string) => void out.push(await connector.command(`game ${name}`, "terminal"));
  const why = "Sitting out: entry delay (are 6) is not supported by the client library.";
  const last = (...lines: string[]) =>
    until(() => Bun.deepEquals(out.slice(-lines.length), lines), 5_000, `${lines} at the end of\n${out.join("\n")}`);
  await game("royale");
  await last("Game set to 100 battle royale.", why);
  await until(() => seat() === "spectator", 5_000, "sitting out");
  expect(room.userLimit).toBe(100);
  // the same reason: said again
  await game("royale");
  await last("Game set to 100 battle royale.", why);
  await game("league");
  await last("Game set to tetra league.", "The settings are playable again: back in.");
  expect(seat()).toBe("player");
  expect(room.options).toEqual(roomOptions("tetra league"));
  expect(room.userLimit).toBe(2);
  // not league with other numbers, and the room has its own player limit again
  await game("quickplay");
  await last("Game set to quickplay.");
  expect(room.options).toEqual(roomOptions("quickplay"));
  expect(room.userLimit).toBe(10);
  // a limit that somebody set in between is the room's own from then on
  room.userLimit = 5;
  server.setOptions(room.id, {});
  await until(() => connector.room!.userLimit === 5, 5_000, "the new limit");
  await game("league1");
  expect(room.userLimit).toBe(2);
  await game("default");
  expect(room.userLimit).toBe(5);
  expect(room.options).toEqual(roomOptions("default"));
  await sleep(100);
  expect(seat()).toBe("player");
  expect(server.chats.length).toBe(1);
  expect(server.violations).toEqual([]);
}, 30_000);

test("an answer to `game` that comes too late, or a refusal: the room's own limit is still known", async () => {
  const s = setup({ host: true, wait: { answer: 200 } });
  current = s;
  const { server, connector } = s;
  await connector.connect();
  const room = server.rooms.get(connector.room!.id)!;
  const game = (name: string) => connector.command(`game ${name}`, "terminal");
  // league's limit is set, but the answer comes after the wait
  server.handle = (c, msg) => {
    const answer = () => StandIn.prototype.handle.call(server, c, msg);
    if (msg.command === "room.setconfig") setTimeout(answer, 300);
    else answer();
  };
  expect(await game("league")).toBe("The game was not changed: TETR.IO did not answer.");
  await until(() => connector.room!.userLimit === 2, 5_000, "league's limit");
  server.handle = StandIn.prototype.handle;
  expect(await game("quickplay")).toBe("Game set to quickplay.");
  expect(room.userLimit).toBe(10);
  // refused: league's limit stays in the room, and it is not the room's own either
  expect(await game("league")).toBe("Game set to tetra league.");
  server.refuse["room.setconfig"] = { type: "err", msg: "You are doing that too often." };
  expect(await game("quickplay")).toBe("The game was not changed: You are doing that too often.");
  expect(room.userLimit).toBe(2);
  server.refuse = {};
  expect(await game("quickplay")).toBe("Game set to quickplay.");
  expect(room.userLimit).toBe(10);
}, 30_000);

test("told to sit out: every `game` says so again", async () => {
  const s = setup({ host: true });
  current = s;
  const { connector, out } = s;
  await connector.connect();
  const why = 'Sitting out: it was told to ("sit"); "play" brings it back.';
  const lines = (n: number) => until(() => out.filter((l) => l === why).length === n, 5_000, `${n} times ${why}`);
  await connector.command("sit", "terminal");
  await connector.command("game league", "terminal");
  await lines(1);
  await connector.command("game quickplay", "terminal");
  await lines(2);
});
