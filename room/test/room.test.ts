// Rule 2 (custom rooms only), rule 4 (reconnects, chat pace, leaving), sitting out, commands, bot failures.
import { afterEach, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { BotLink } from "../src/bot";
import { libraryLimit } from "../src/limits";
import { launch } from "../src/main";
import { Connector, letGo, targetFor } from "../src/room";
import { ROOT, TBP, bots, cellSet, cleanup, setup, sleep, startBot, until } from "./helpers";
import { EXPECTED, StandIn, makeAccount } from "./server";

let current: { server: StandIn; connector?: Connector } | null = null;
afterEach(async () => {
  if (current) await cleanup(current.server, current.connector);
  current = null;
});
function use(s: ReturnType<typeof setup>) {
  current = s;
  return s;
}
const commands = (server: StandIn) => server.fromClient.map((m) => m.command);
const roomCommands = (server: StandIn) => commands(server).filter((c) => c.startsWith("room."));
const allExpected = (server: StandIn) => {
  expect(commands(server).filter((c) => !EXPECTED.has(c))).toEqual([]);
  expect(server.violations).toEqual([]);
};

test("a room that is not custom is left at once", async () => {
  const { server, connector, out } = use(setup({ roomType: "system" }));
  await connector.connect();
  expect(await connector.finished).toBe(1);
  expect(out.join("\n")).toContain('Room ABCD is not a custom room (type "system")');
  expect(roomCommands(server)).toEqual(["room.join", "room.leave"]);
  expect(server.conns.size).toBe(0);
  allExpected(server);
});

test("a room that does not exist: stops with the server's message", async () => {
  const { server, connector } = use(setup({ room: "NOPE" }));
  await expect(connector.connect()).rejects.toThrow("no such room");
  allExpected(server);
});

test("unsupported settings: sits out, says why once, comes back when they change", async () => {
  const s = use(setup({ owner: "friend" }));
  const { server, connector, out } = s;
  server.rooms.get("ABCD")!.options.are = 7;
  await connector.connect();
  await until(() => server.chats.length >= 1, 5_000, "the chat line");
  expect(out.join("\n")).toContain("Sitting out: entry delay (are 7) is not supported by the client library.");
  const line = "I sit out: entry delay (are 7) is not supported by the client library.";
  expect(server.chats.map((c) => c.content)).toEqual([line]);
  expect(connector.room!.self!.bracket).toBe("spectator");
  // another reason: said in the terminal, not in the chat again
  server.setOptions("ABCD", { are: 0, boardbuffer: 30 });
  await sleep(200);
  expect(connector.room!.self!.bracket).toBe("spectator");
  expect(out.at(-1)).toBe("Sitting out: boardbuffer 30 is not supported by the client library.");
  // one that only the engine refuses
  server.setOptions("ABCD", { boardbuffer: 20, shielded: true });
  await sleep(200);
  expect(connector.room!.self!.bracket).toBe("spectator");
  expect(out.at(-1)).toStartWith("Sitting out: the engine does not support: shielded: true");
  server.setOptions("ABCD", { shielded: false });
  await until(() => connector.room!.self!.bracket === "player", 5_000, "back in");
  expect(out.join("\n")).toContain("The settings are playable again: back in.");
  // the same settings again: no second message
  server.setOptions("ABCD", { boardbuffer: 20 });
  await sleep(200);
  expect(server.chats.length).toBe(1);
  allExpected(server);
});

test("an option the lobby does not show: refused at the round's start, one chat line, out from then on", async () => {
  const { server, connector, out } = use(setup({ preset: "tetra league" }));
  // options the lobby leaves out are no reason to sit out, whatever `game.ready` will say
  server.hiddenOptions = ["allclear_b2b_dupes", "allclear_b2b_sends", "are"];
  const options = server.rooms.get("ABCD")!.options;
  expect(options.allclear_b2b).toBeGreaterThan(0);
  options.are = 7;
  await connector.connect();
  await sleep(100);
  expect(connector.room!.options.are).toBeUndefined();
  expect(connector.room!.self!.bracket).toBe("player");
  server.startGame(server.rooms.get("ABCD")!);
  const why = "entry delay (are 7) is not supported by the client library";
  await until(() => out.some((l) => l.startsWith("Round 1:")), 5_000, "the round's line");
  expect(out).toContain(`Round 1: cannot play (${why}); sitting out from the next round.`);
  server.endGame();
  server.setOptions("ABCD", {});
  await until(() => connector.room!.self!.bracket === "spectator", 5_000, "sitting out");
  expect(out).toContain(`Sitting out: ${why}.`);
  server.setOptions("ABCD", {});
  await sleep(300);
  expect(server.chats.map((c) => c.content)).toEqual([`I sit out: ${why}.`]);
  // other settings: back in
  server.setOptions("ABCD", { are: 0, nextcount: 4 });
  await until(() => connector.room!.self!.bracket === "player", 5_000, "back in");
  allExpected(server);
});

test("targeting: the arena's rule, with three or more players only", () => {
  expect(targetFor(true, 5, 1, true)).toBeNull();
  expect(targetFor(false, 5, 2, true)).toEqual({ strategy: "manual", target: 5 });
  expect(targetFor(false, 5, 2, false)).toEqual({ strategy: "even" });
  expect(targetFor(true, 5, 2, false)).toEqual({ strategy: "elims" });
  expect(targetFor(true, undefined, 3, true)).toEqual({ strategy: "elims" });
});

test("three players: the targeting is sent when a finishing blow is on, a player who left is out", async () => {
  // every third suggestion says a finishing blow is on
  let n = 0;
  const startKilling = async (): Promise<BotLink> => {
    const b = await startBot();
    const suggest = async (s: any) => {
      const r = await b.suggest(s);
      return r.move_info ? { ...r, move_info: { ...r.move_info, kill: n++ % 3 === 2 } } : r;
    };
    return { ...b, suggest };
  };
  const starts: any[] = [];
  const hooks = { onStart: (s: any) => void starts.push(s) };
  const { server, connector } = use(setup({ preset: "tetra league", startBot: startKilling, level: "x", hooks }));
  server.idle = [makeAccount("idle", "user")];
  server.rivalHp = Infinity;
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  const pieces = () => connector.player?.records.length ?? 0;
  await until(() => pieces() >= 12, 60_000, "twelve pieces");
  const last = () => starts.at(-1).opponents.map((o: any) => o.alive);
  expect(starts[0].targeted_by).toBe(1);
  expect(last()).toEqual([true, true]);
  const strategies = () =>
    server.fromClient
      .filter((m) => m.command === "game.replay")
      .flatMap((m) => m.data.frames.filter((f: any) => f.type === "strategy" || f.type === "manual_target"));
  const sent = strategies();
  // the library's codes (classes/game/self.ts): 0 even (its own first message), 1 eliminations
  expect(sent.map((f: any) => f.data).slice(0, 4)).toEqual([0, 1, 0, 1]);
  for (let i = 1; i < sent.length; i++) expect(sent[i].frame - sent[i - 1].frame).toBeGreaterThanOrEqual(30);
  // the third player leaves: one opponent is left, nothing to choose
  server.dropIdle(0);
  const before = pieces();
  await until(() => pieces() >= before + 2, 30_000, "two more pieces");
  expect(last()).toEqual([true, false]);
  const n2 = strategies().length;
  const now = pieces();
  await until(() => pieces() >= now + 8, 30_000, "eight more pieces");
  expect(strategies().length).toBe(n2);
  server.endGame();
  allExpected(server);
}, 120_000);

test("what the bot let go: chances by kind, a finishing blow over several pieces once", () => {
  const spin = { what: "chance", piece: "T", lines: 2, spin: "full", all_clear: false };
  const finish = { what: "finish" };
  const missed: Record<number, any> = {
    1: spin, 3: spin, 4: { ...spin, spin: "mini" }, 5: { ...spin, piece: "I", lines: 4, spin: "none" },
    7: { what: "placement", loss: 0.3 }, 8: { what: "placement", loss: 0.1 },
    10: finish, 11: finish, 12: finish, 14: finish,
    20: { what: "skim" }, 21: { what: "skim" }, 23: { ...spin, all_clear: true }
  };
  const records = Array.from({ length: 30 }, (_, piece) => ({ piece, missed: missed[piece] }));
  expect(letGo({ records })).toBe(
    "Let go: 3 T-spins, 1 quad, 2 finishing attacks, 1 all clear; 2 weak placements; 2 early line clears."
  );
  expect(letGo({ records: records.slice(20, 21) })).toBe("Let go: 1 early line clear.");
  expect(letGo({ records: records.slice(24) })).toBe("Let go: nothing.");
});

test("each library limit is named", async () => {
  const cases: [Record<string, any>, string][] = [
    [{ are: 7 }, "entry delay (are 7)"],
    [{ lineclear_are: 30 }, "line clear delay (lineclear_are 30)"],
    [{ garbageentry: "delayed" }, "garbage entry (garbageentry delayed)"],
    [{ kickset: "NRS" }, "rotation system (kickset NRS)"],
    [{ kickset: "ASC" }, "rotation system (kickset ASC)"],
    [{ zenith: true }, "Quick Play rules (zenith true)"],
    [{ levels: true }, "level gravity (levels true)"],
    [{ room_handling: true }, "room handling (room_handling true)"],
    [{ stock: 2 }, "extra lives (stock 2)"],
    [{ boardwidth: 9 }, "board width (boardwidth 9)"],
    [{ map: "####" }, "a starting board (map ####)"],
    [{ garbageblocking: "none" }, "garbage blocking (garbageblocking none)"],
    [{ g: 20 }, "gravity (g 20)"],
    [{ g: 1, allow_harddrop: false }, "gravity (g 1)"]
  ];
  for (const [o, why] of cases) {
    expect(libraryLimit(o)).toBe(why);
    expect(libraryLimit(o, true)).toBe(why);
  }
  // left out of the lobby's options: no reason yet; the server's own value or none in `game.ready`: one
  expect(libraryLimit({ allclear_b2b: 1 }, true)).toBeNull();
  expect(libraryLimit({ allclear_b2b: 1 })).toBe("allclear_b2b_dupes");
  expect(libraryLimit({ allclear_b2b: 1, allclear_b2b_dupes: true }, true)).toBe("allclear_b2b_dupes");
  expect(libraryLimit({ allclear_b2b: 1, allclear_b2b_dupes: false, allclear_b2b_sends: true })).toBeNull();
  expect(libraryLimit({ are: 0, kickset: "SRS+", garbageentry: "instant", room_handling: false })).toBeNull();
  expect(libraryLimit({ g: 20, gravitymay20g: false, unheard_of: 1 })).toBeNull();
});

test("unknown options: one warning line, and the round is played", async () => {
  const { server, connector, out } = use(setup({ preset: "tetra league", level: "x" }));
  server.rooms.get("ABCD")!.options.newfangled_rule = 3;
  server.rivalHp = 4;
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => connector.rounds.length >= 1, 60_000, "a round");
  const warnings = out.filter((l) => l.startsWith("Warning:"));
  expect(warnings).toEqual(["Warning: options the engine does not know are ignored: newfangled_rule."]);
  expect(out.some((l) => l.startsWith("Round 1: tetra league rules (SRS+"))).toBe(true);
  allExpected(server);
}, 90_000);

test("commands from the owner's chat; the same text from anyone else does nothing", async () => {
  const { server, connector, out } = use(setup({ owner: "friend", host: true, chatGap: 20 }));
  await connector.connect();
  const id = connector.room!.id;
  server.rooms.get(id)!.players.push(server.playerEntry(server.friend, "spectator"));
  const replies = async (n: number) => {
    await until(() => server.chats.filter((c) => c.user === "standin-bot").length >= n, 5_000, `${n} replies`);
    return server.chats.filter((c) => c.user === "standin-bot").map((c) => c.content);
  };
  // another player: nothing happens
  const before = server.fromClient.length;
  for (const t of ["!level train-s", "!game classic", "!start", "!sit", "!leave", "!quit", "!help"]) {
    server.say(id, server.rival, t);
  }
  server.say(id, server.friend, "level train-s"); // no "!": just chat
  await sleep(300);
  expect(server.fromClient.slice(before).map((m) => m.command).filter((c) => c.startsWith("room."))).toEqual([]);
  expect(server.chats).toEqual([]);
  // the owner
  server.say(id, server.friend, "!help");
  expect((await replies(1))[0]).toStartWith("Commands: level");
  expect((await replies(1))[0]).not.toContain("quit");
  server.say(id, server.friend, "!level train-s");
  expect((await replies(2))[1]).toBe("Level train-s from the next round.");
  server.say(id, server.friend, "!level zz");
  expect((await replies(3))[2]).toBe('Unknown level "zz".');
  server.say(id, server.friend, "!game classic");
  expect((await replies(4))[3]).toBe("Game set to classic.");
  expect(server.rooms.get(id)!.options.are).toBeGreaterThan(0);
  // classic has entry delays: the bot sits out on its own
  await until(() => connector.room!.self!.bracket === "spectator", 5_000, "sitting out");
  server.say(id, server.friend, "!game league");
  await until(() => connector.room!.self!.bracket === "player", 5_000, "back in");
  server.say(id, server.friend, "!quit");
  server.say(id, server.friend, "!sit");
  await until(() => connector.room!.self!.bracket === "spectator", 5_000, "sit");
  server.say(id, server.friend, "!play");
  await until(() => connector.room!.self!.bracket === "player", 5_000, "play");
  server.say(id, server.friend, "!start");
  await until(() => server.game !== null, 5_000, "the game");
  await until(() => connector.player !== null, 5_000, "playing");
  expect(connector.level.name).toBe("train-s");
  server.endGame();
  server.say(id, server.friend, "!leave");
  expect(await connector.finished).toBe(0);
  const all = await replies(0);
  expect(all).toContain("Game set to tetra league.");
  expect(all).not.toContain("Bye."); // the room is left before the reply could be sent
  expect(commands(server)).toContain("room.leave");
  expect(out.join("\n")).toContain("Leaving the room.");
  allExpected(server);
}, 60_000);

test("terminal commands as a guest: host-only ones are refused", async () => {
  const { server, connector } = use(setup({}));
  await connector.connect();
  expect(await connector.command("game league", "terminal")).toBe("Only the room's host can change the game.");
  expect(await connector.command("start", "terminal")).toBe("Only the room's host can start.");
  expect(await connector.command("game nope", "terminal")).toContain('Unknown game "nope"');
  for (const l of ["d", "c", "b", "a", "s", "ss", "u", "x"]) {
    expect(await connector.command(`level ${l}`, "terminal")).toBe(`Level train-${l} from the next round.`);
  }
  expect(await connector.command("level Train-X", "terminal")).toBe("Level train-x from the next round.");
  expect(await connector.command("level hard", "terminal")).toBe("Level hard from the next round.");
  expect(await connector.command("level zz", "terminal")).toContain('Unknown level "zz"');
  expect(await connector.command("sit", "terminal")).toBe("Sitting out.");
  expect(await connector.command("play", "terminal")).toBe("Playing.");
  expect(await connector.command("quit", "chat")).toBe("");
  expect(await connector.command("nonsense", "chat")).toBe("");
  expect(roomCommands(server).filter((c) => c === "room.setconfig" || c === "room.start")).toEqual([]);
  expect(await connector.command("quit", "terminal")).toBe("Bye.");
  expect(await connector.finished).toBe(0);
  allExpected(server);
});

test("at most one chat line per gap", async () => {
  const { server, connector } = use(setup({ owner: "friend", chatGap: 2000 }));
  await connector.connect();
  for (let i = 0; i < 8; i++) connector.chat(`line ${i}`);
  await until(() => server.chats.length >= 3, 10_000, "three lines");
  const at = server.chats.map((c) => c.at);
  for (let i = 1; i < at.length; i++) expect(at[i] - at[i - 1]).toBeGreaterThanOrEqual(1990);
  await sleep(500);
  expect(server.chats.length).toBe(3);
}, 30_000);

test("leaving mid-game (Ctrl-C): leaves the room and closes the connection", async () => {
  const { server, connector, out } = use(setup({ preset: "tetra league" }));
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => (connector.player?.records.length ?? 0) >= 5, 30_000, "five pieces");
  await connector.stop(0, "Ctrl-C: leaving the room.");
  expect(commands(server)).toContain("room.leave");
  expect(server.conns.size).toBe(0);
  expect(out).toContain("Ctrl-C: leaving the room.");
  allExpected(server);
}, 60_000);

test("the bot program dies: restarted once, then the bot sits out", async () => {
  const { server, connector, out } = use(setup({ preset: "tetra league" }));
  server.rivalHp = 1000;
  server.garbageEvery = [100000, 100000];
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => (connector.player?.records.length ?? 0) >= 3, 30_000, "three pieces");
  process.kill(connector.bot!.pid, "SIGKILL");
  await until(() => out.some((l) => l.includes("restarting it")), 10_000, "restart");
  const n = connector.player!.records.length;
  await until(() => connector.player!.records.length >= n + 3, 30_000, "three more pieces");
  process.kill(connector.bot!.pid, "SIGKILL");
  await until(() => out.some((l) => l.includes("stopped again: sitting out")), 10_000, "sitting out");
  await until(() => connector.room!.self!.bracket === "spectator", 5_000, "spectator");
  await until(() => server.chats.length > 0, 5_000, "the chat line");
  expect(server.chats.at(-1)?.content).toBe("My bot program stopped; I sit out.");
  allExpected(server);
}, 90_000);

test("a new seed for the bot every round, the same one after a restart, never the game's", async () => {
  const rules: any[] = [];
  const recording = async (): Promise<BotLink> => {
    const b = await startBot();
    return { ...b, rules: (m: any) => (rules.push(m), b.rules(m)) };
  };
  const seeds = () => rules.filter((m) => m.seed !== undefined).map((m) => m.seed); // the lobby checks have none
  const { server, connector, out } = use(setup({ preset: "tetra league", ft: 9, startBot: recording }));
  server.rivalHp = Infinity;
  server.garbageEvery = [1e9, 1e9];
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => (connector.player?.records.length ?? 0) >= 1, 30_000, "a piece");
  process.kill(connector.bot!.pid, "SIGKILL");
  await until(() => seeds().length === 2, 10_000, "the restarted bot's rules");
  expect(seeds()[1]).toBe(seeds()[0]);
  server.endGame();
  await until(() => connector.room!.state === "lobby", 5_000, "the lobby");
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => out.some((l) => l.startsWith("Round 2:")), 10_000, "the second round");
  expect(seeds().length).toBe(3);
  expect(seeds()[2]).not.toBe(seeds()[0]);
  const ready = server.toClient.filter((m) => m.command === "game.ready");
  const games = ready.flatMap((m) => m.data.players.map((p: any) => p.options.seed));
  expect(games.length).toBe(4);
  for (const seed of seeds()) expect(games).not.toContain(seed);
  allExpected(server);
}, 90_000);

test("a slow bot: its keys come late, every placement is still the intended one", async () => {
  const slow = async (): Promise<BotLink> => {
    const b = await startBot();
    const suggest = async (s: any) => (await sleep(400), b.suggest(s));
    return { ...b, pid: b.pid, exited: b.exited, suggest } as BotLink;
  };
  const { server, connector } = use(setup({ preset: "tetra league", startBot: slow }));
  server.rivalHp = 1000;
  await connector.connect();
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => (connector.player?.records.length ?? 0) >= 12, 60_000, "twelve pieces");
  const p = connector.player!;
  const recs = p.records.slice();
  server.endGame();
  expect(recs.filter((r) => r.late > 0).length).toBeGreaterThan(3);
  for (const r of recs) expect(cellSet(r.cells)).toBe(cellSet(r.intended));
  expect(server.rounds.length + (server.game ? 1 : 0)).toBeGreaterThanOrEqual(0);
  allExpected(server);
}, 90_000);

test("a lost connection: three tries with growing pauses, then stop", async () => {
  const server = new StandIn();
  current = { server };
  const a = server.addAccount("standin-bot", "bot");
  server.addRoom("ABCD");
  server.install();
  const dir = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-rc-"));
  const f = join(dir, "token");
  writeFileSync(f, a.token);
  chmodSync(f, 0o600);
  const out: string[] = [];
  const c = await launch(
    { room: "ABCD", host: false, level: "train-b", tokenFile: f },
    { root: ROOT, out: (l) => out.push(l), botCommand: [TBP], reconnectPause: 100 }
  ).finally(() => rmSync(dir, { recursive: true }));
  expect(c).not.toBeNull();
  current.connector = c!;
  // one loss that heals: the library resumes the session
  const opened = server.socketsOpened;
  server.drop();
  const sent = server.fromClient.length;
  await until(() => server.fromClient.slice(sent).some((m) => m.command === "packets"), 10_000, "a resumed session");
  expect(server.socketsOpened).toBe(opened + 1);
  await sleep(100);
  // a loss that does not heal
  server.refuseSockets = true;
  const t0 = Date.now();
  const before = server.socketsOpened;
  server.drop();
  expect(await c!.finished).toBe(1);
  const took = Date.now() - t0;
  expect(server.socketsOpened - before).toBe(3);
  expect(took).toBeGreaterThanOrEqual(1400); // pauses of 0.2, 0.6, 1.4 s (×100 ms units)
  expect(out.join("\n")).toContain("tries to reconnect failed");
  const http = server.http.length;
  await sleep(1500);
  expect(server.socketsOpened - before).toBe(3);
  expect(server.http.length).toBe(http); // nothing after the stop
}, 60_000);

void bots;
