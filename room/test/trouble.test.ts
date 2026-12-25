// When something goes wrong: moderators' messages, refusals, no seat, a lost connection, a bot program that hangs.
import { afterEach, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { BotLink } from "../src/bot";
import { launch } from "../src/main";
import type { Connector } from "../src/room";
import { ROOT, TBP, cellSet, cleanup, setup, sleep, startBot, until } from "./helpers";
import { EXPECTED, StandIn, makeAccount } from "./server";

let current: { server: StandIn; connector?: Connector } | null = null;
afterEach(async () => {
  if (current) await cleanup(current.server, current.connector);
  current = null;
});
function use(opts: Parameters<typeof setup>[0] = {}) {
  /** How the next starts of the bot program go, if not as usual. */
  const starts: (() => Promise<BotLink>)[] = [];
  const s = setup({ preset: "tetra league", startBot: () => (starts.shift() ?? startBot)(), ...opts });
  current = s;
  const room = () => s.server.rooms.get("ABCD")!;
  const push = (command: string, data?: any) => s.server.conns.forEach((c) => c.push(command, data));
  const said = (text: string) => s.out.some((l) => l.includes(text));
  const bracket = () => s.connector.room?.self?.bracket;
  const pieces = () => s.connector.player?.records.length ?? 0;
  const start = () => s.server.startGame(room());
  /** Garbage and the rival leave the bot alone. */
  const calm = () => Object.assign(s.server, { rivalHp: Infinity, garbageEvery: [1e9, 1e9] });
  return { ...s, starts, room, push, said, bracket, pieces, start, calm };
}
const sent = (server: StandIn, command: string) => server.fromClient.filter((m) => m.command === command);
/** A condition for `until`: `n` lines that start so were printed. Made here and not in the loop that waits for it: in
 *  bun 1.3.11 a function made after an `await` in a loop may see the variables of an earlier pass (NOTES.md §5b,
 *  test/stale-scope.js). */
const printed = (out: string[], start: string, n = 1) => () => out.filter((l) => l.startsWith(start)).length >= n;
const allExpected = (server: StandIn) => {
  expect(server.fromClient.map((m) => m.command).filter((c) => !EXPECTED.has(c))).toEqual([]);
  expect(server.violations).toEqual([]);
};

// ---- moderators

test("a moderator's warning: shown in full, the bot stops until the terminal says play", async () => {
  const { server, connector, out, push, said, bracket, pieces, start, calm } = use({ owner: "friend" });
  calm();
  await connector.connect();
  start();
  await until(() => pieces() >= 3, 30_000, "three pieces");
  push("staff.warn", { banid: "w1", msg: "Do not do that again.\nThe second line \u001b[31mmatters.\u0007" });
  await until(() => said("has warned"), 5_000, "the warning");
  expect(out).toContain(
    "A TETR.IO moderator has warned this account (warning w1):\nDo not do that again.\nThe second line matters."
  );
  expect(out).toContain('The bot has stopped playing. Read the warning; type "play" here if it may go on.');
  await until(() => bracket() === "spectator", 5_000, "among the spectators");
  const frames = () => sent(server, "game.replay").flatMap((m) => m.data.frames);
  const keys = () => frames().filter((f) => f.type === "keydown").length;
  await sleep(300);
  const pressed = keys();
  await sleep(1_500);
  expect(keys()).toBe(pressed);
  // the chat cannot overrule it, the settings do not either
  server.endGame();
  server.setOptions("ABCD", { nextcount: 4 });
  server.say("ABCD", server.friend, "!play");
  await until(() => server.chats.length > 0, 5_000, "the reply");
  expect(server.chats[0].content).toBe('The bot stopped after a warning: type "play" in its terminal.');
  expect(bracket()).toBe("spectator");
  expect(await connector.command("play", "terminal")).toBe("Playing.");
  expect(bracket()).toBe("player");
  allExpected(server);
}, 60_000);

test("a warning during the sign-in: shown, and the bot does not play", async () => {
  const { server, connector, said, bracket, start } = use();
  server.greeting = [["staff.warn", { banid: "w2", msg: "Read this first." }]];
  await connector.connect();
  expect(said("has warned this account (warning w2):\nRead this first.")).toBe(true);
  await until(() => bracket() === "spectator", 5_000, "among the spectators");
  start();
  await sleep(300);
  expect(connector.player).toBeNull();
});

test("silenced: shown, and nothing is written in the chat until it is lifted", async () => {
  const { server, connector, push, said } = use({ owner: "friend", chatGap: 10 });
  await connector.connect();
  const expires = new Date(Date.now() + 3_600_000).toISOString();
  connector.chat("before");
  await until(() => server.chats.length === 1, 5_000, "a chat line");
  push("staff.silence", { banid: "s1", message: "Too many lines.", expires });
  await until(() => said("has silenced this account (ban s1)"), 5_000, "the silence");
  expect(said(`until ${expires}:`)).toBe(true);
  expect(said("Too many lines.\nThe bot writes nothing in the chat until then.")).toBe(true);
  server.say("ABCD", server.friend, "!help");
  connector.chat("meanwhile");
  await sleep(200);
  push("staff.lift", "w1"); // another matter
  await until(() => said("has lifted the warning or ban w1."), 5_000, "the lift");
  connector.chat("still silent");
  await sleep(200);
  expect(server.chats.length).toBe(1);
  push("staff.lift", "s1");
  await until(() => said("has lifted the warning or ban s1."), 5_000, "the lift");
  connector.chat("after");
  await until(() => server.chats.length === 2, 5_000, "a chat line");
  expect(server.chats[1].content).toBe("after");
});

for (const command of ["kick", "nope"]) {
  test(`${command}: the reason is shown and the program stops`, async () => {
    const { server, connector, push, out } = use();
    await connector.connect();
    push(command, { reason: "You are not welcome." });
    const t0 = Date.now();
    expect(await connector.finished).toBe(1);
    expect(out.at(-1)).toBe("TETR.IO closed the connection: You are not welcome.");
    expect(Date.now() - t0).toBeLessThan(1_500);
    expect(sent(server, "room.leave")).toEqual([]);
    allExpected(server);
  });
}

test("refused at the sign-in: the reason, at once", async () => {
  const { server, connector } = use();
  server.greeting = [["nope", { reason: "This account is banned." }]];
  await expect(connector.connect()).rejects.toThrow("TETR.IO closed the connection: This account is banned.");
});

test("a token TETR.IO does not accept", async () => {
  const { server, connector } = use();
  server.refuse["server.authorize"] = null;
  const connecting = connector.connect();
  await until(() => sent(server, "server.authorize").length > 0, 5_000, "the sign-in");
  server.conns.forEach((c) => c.push("server.authorize", { success: false }));
  await expect(connecting).rejects.toThrow("TETR.IO did not accept the token.");
});

// ---- refusals

test("a join that TETR.IO refuses or does not answer ends with a message", async () => {
  for (const host of [false, true]) {
    const command = host ? "room.create" : "room.join";
    const failed = host ? "Could not create a room: " : "Could not join room ABCD: ";
    const cases: [{ type: string; msg: string } | null, string][] = [
      [{ type: "deny", msg: "This room does not allow bots." }, `${failed}This room does not allow bots.`],
      [{ type: "err", msg: "You are banned from this room." }, `${failed}You are banned from this room.`],
      [{ type: "warn", msg: "The server is busy." }, `${failed}TETR.IO did not answer.`],
      [null, `${failed}TETR.IO did not answer.`]
    ];
    for (const [answer, message] of cases) {
      const { server, connector, out } = use({ host, wait: { enter: 400 } });
      server.refuse[command] = answer;
      const t0 = Date.now();
      await expect(connector.connect()).rejects.toThrow(message);
      expect(Date.now() - t0).toBeLessThan(5_000);
      expect(out).toEqual(answer?.type === "warn" ? ["TETR.IO: The server is busy."] : []);
      await cleanup(server, connector);
      current = null;
    }
  }
}, 60_000);

test("refused commands answer with TETR.IO's own words, unanswered ones do not wait for ever", async () => {
  const { server, connector, out } = use({ host: true, wait: { answer: 300 } });
  await connector.connect();
  const words = { type: "err", msg: "You are doing that too often." };
  server.refuse = { "room.start": words, "room.setconfig": words, "room.bracket.switch": words };
  const say = (line: string) => connector.command(line, "terminal");
  expect(await say("start")).toBe("Not started: You are doing that too often.");
  expect(await say("game league")).toBe("The game was not changed: You are doing that too often.");
  expect(await say("sit")).toBe("Still among the players: You are doing that too often.");
  server.refuse = { "room.start": null, "room.bracket.switch": null };
  expect(await say("start")).toBe("Not started: TETR.IO did not answer.");
  expect(await say("sit")).toBe("Still among the players: TETR.IO did not answer.");
  server.refuse = {};
  expect(await say("sit")).toBe("Sitting out.");
  server.refuse = { "room.bracket.switch": words };
  expect(await say("play")).toBe("No seat among the players: You are doing that too often.");
  server.refuse = {};
  expect(await say("play")).toBe("Playing.");
  // names that every object has are no levels and no games
  for (const name of ["constructor", "toString", "__proto__"]) {
    expect(await say(`level ${name}`)).toBe(`Unknown level "${name}".`);
    expect(await say(`game ${name}`)).toStartWith(`Unknown game "${name}".`);
  }
  // a notification nobody waits for
  server.conns.forEach((c) => c.push("notify", "The server restarts in 5 minutes."));
  await until(() => out.includes("TETR.IO: The server restarts in 5 minutes."), 5_000, "the notification");
  allExpected(server);
});

// ---- the seat

test("no free seat on joining: said once, and taken when one is free", async () => {
  const { server, connector, out, room, bracket, start, pieces } = use();
  room().userLimit = 1;
  await connector.connect();
  const full = "The bot only watches: the room is full (1 of 1 players). It takes a free seat.";
  expect(out.at(-1)).toBe(full);
  server.setOptions("ABCD", {});
  await sleep(200);
  expect(out.filter((l) => l === full).length).toBe(1);
  expect(sent(server, "room.bracket.switch")).toEqual([]);
  // two seats now
  room().userLimit = 2;
  server.setOptions("ABCD", {});
  await until(() => bracket() === "player", 5_000, "the seat");
  await until(() => out.at(-1) === "The bot has a seat now.", 5_000, "the line");
  start();
  await until(() => pieces() >= 2, 30_000, "two pieces");
  allExpected(server);
}, 60_000);

test("a seat freed by a player who leaves; a seat TETR.IO refuses is asked for once", async () => {
  const { server, connector, out, room, bracket } = use();
  room().userLimit = 1;
  server.refuse["room.bracket.switch"] = { type: "err", msg: "Bots may not play here." };
  await connector.connect();
  server.goes("ABCD", server.rival);
  const line = 'The bot only watches: no seat among the players (Bots may not play here.). Type "play" to ask again.';
  await until(() => out.at(-1) === line, 5_000, "the refusal");
  for (let i = 0; i < 3; i++) server.setOptions("ABCD", {});
  await sleep(200);
  expect(sent(server, "room.bracket.switch").length).toBe(1);
  expect(out.filter((l) => l === line).length).toBe(1);
  server.refuse = {};
  expect(await connector.command("play", "terminal")).toBe("Playing.");
  expect(bracket()).toBe("player");
});

test("moved to the spectators by somebody else: it waits, and plays again when it is moved back", async () => {
  const { server, connector, bot, bracket, said, start, pieces } = use({ ft: 9 });
  const out = async () => {
    server.move("ABCD", bot, "spectator");
    await until(() => bracket() === "spectator", 5_000, "among the spectators");
  };
  await connector.connect();
  await out();
  await until(() => said("The bot was moved to the spectators."), 5_000, "the line");
  server.setOptions("ABCD", { nextcount: 4 });
  await sleep(200);
  expect(bracket()).toBe("spectator");
  // moved back: it stays
  server.move("ABCD", bot, "player");
  await until(() => said("The bot is among the players again"), 5_000, "the line");
  server.setOptions("ABCD", { nextcount: 5 });
  await sleep(200);
  expect(bracket()).toBe("player");
  // moved back and the round started at once: it plays that round
  await out();
  await sleep(50);
  server.move("ABCD", bot, "player");
  start();
  await until(() => pieces() >= 2, 30_000, "two pieces");
  server.endGame();
  // "play" asks for the seat, as before
  await out();
  expect(await connector.command("play", "terminal")).toBe("Playing.");
  expect(sent(server, "room.bracket.switch").length).toBe(1);
  expect(server.chats).toEqual([]);
  allExpected(server);
}, 60_000);

const ENTRY_DELAY = "entry delay (are 7) is not supported by the client library";
const WARNED = "a TETR.IO moderator has warned this account";
/** Reasons of the bot's own to sit out: the number of chat lines when it leaves, and the reason as the chat and the
 *  terminal hear it when somebody moves the bot back. */
const OWN = {
  settings: { lines: 1, chat: ENTRY_DELAY, terminal: ENTRY_DELAY },
  sit: { lines: 0, chat: "my owner told me to", terminal: 'it was told to ("sit"); "play" brings it back' },
  warning: { lines: 0, chat: WARNED, terminal: `${WARNED}; type "play" if it may go on` }
};
for (const [name, { lines, chat, terminal }] of Object.entries(OWN)) {
  test(`out for a reason of its own (${name}) and moved back: it leaves again, one chat line says why`, async () => {
    const { server, connector, bot, bracket, push, out, start } = use();
    await connector.connect();
    if (name === "settings") server.setOptions("ABCD", { are: 7 });
    else if (name === "warning") push("staff.warn", { banid: "w1", msg: "Stop." });
    else expect(await connector.command("sit", "terminal")).toBe("Sitting out.");
    await until(() => bracket() === "spectator", 5_000, "among the spectators");
    await until(() => server.chats.length === lines, 5_000, `${lines} chat lines`);
    await sleep(200);
    expect(server.chats.length).toBe(lines);
    const said = () => out.filter((l) => l === `Sitting out: ${terminal}.`).length;
    const before = said();
    const movedBack = async (n: number) => {
      server.move("ABCD", bot, "player");
      await until(() => said() === before + n, 5_000, `line ${n} in the terminal`);
      expect(bracket()).toBe("spectator");
      await until(() => server.chats.length === 1, 5_000, "the chat line");
      await sleep(200);
      expect(server.chats.map((c) => c.content)).toEqual([`I sit out: ${chat}.`]);
    };
    await movedBack(1);
    await movedBack(2);
    // moved back, and a round begins at once: it is not played, and the bot leaves after it
    server.move("ABCD", bot, "player");
    start();
    await sleep(300);
    expect(connector.player).toBeNull();
    server.endGame();
    server.setOptions("ABCD", {});
    await until(() => bracket() === "spectator", 5_000, "among the spectators after the round");
    if (name === "settings") server.setOptions("ABCD", { are: 0 });
    else expect(await connector.command("play", "terminal")).toBe("Playing.");
    await until(() => bracket() === "player", 5_000, "back in");
    await sleep(100);
    expect(bracket()).toBe("player");
    expect(server.chats.length).toBe(1);
    allExpected(server);
  }, 30_000);
}

test("`play` in a room with settings the bot cannot play answers with the reason", async () => {
  const { server, connector, bracket, out } = use({ owner: "friend" });
  await connector.connect();
  const why = `Sitting out: ${ENTRY_DELAY}.`;
  const play = () => connector.command("play", "terminal");
  server.setOptions("ABCD", { are: 7 });
  await until(() => bracket() === "spectator", 5_000, "sitting out");
  expect(await play()).toBe(why);
  // told to sit out before the settings changed: the same, and no seat is asked for
  await connector.command("sit", "terminal");
  expect(await play()).toBe(why);
  await sleep(200);
  expect(bracket()).toBe("spectator");
  const seats = sent(server, "room.bracket.switch").map((m) => m.data);
  expect(seats).not.toContain("player");
  // from the chat: the answer is there, once
  server.say("ABCD", server.friend, "!play");
  await until(() => server.chats.some((c) => c.content === why), 5_000, "the answer in the chat");
  await sleep(200);
  expect(server.chats.map((c) => c.content)).toEqual([why.replace("Sitting out", "I sit out"), why]);
  expect(out.filter((l) => l === why).length).toBe(1);
  // the user wants it to play: back in when it can
  server.setOptions("ABCD", { are: 0 });
  await until(() => bracket() === "player", 5_000, "back in");
  expect(await play()).toBe("Playing.");
  allExpected(server);
}, 30_000);

test("a moderator's warning that comes while `play` is being answered stays in force", async () => {
  const { server, connector, bracket, push, start } = use();
  await connector.connect();
  await connector.command("sit", "terminal");
  const bot = connector.bot!;
  const ask = bot.rules;
  bot.rules = async (m) => {
    push("staff.warn", { banid: "w3", msg: "Stop." }); // while the settings are looked at
    await sleep(50);
    return ask(m);
  };
  expect(await connector.command("play", "terminal")).toBe(`Sitting out: ${OWN.warning.terminal}.`);
  bot.rules = ask;
  server.setOptions("ABCD", {});
  await sleep(200);
  expect(bracket()).toBe("spectator");
  start();
  await sleep(200);
  expect(connector.player).toBeNull();
  expect(await connector.command("play", "terminal")).toBe("Playing.");
}, 30_000);

/** The stand-in keeps the requests for a seat (`asked`) until `answer` is called. */
function holdSeats(server: StandIn) {
  const asked: (() => void)[] = [];
  const handle = StandIn.prototype.handle;
  server.handle = (c, msg) => {
    if (msg.command === "room.bracket.switch") asked.push(() => handle.call(server, c, msg));
    else handle.call(server, c, msg);
  };
  const answer = () => {
    server.handle = handle;
    for (const f of asked.splice(0)) f();
  };
  return { asked, answer };
}
/** Where a typed `play` may have to wait; each returns it waiting there, and what lets it go on. */
const WAITS = {
  "for its turn, behind a check of the lobby": async ({ server, connector, bracket }: ReturnType<typeof use>) => {
    server.setOptions("ABCD", { are: 7 });
    await until(() => bracket() === "spectator", 5_000, "sitting out");
    const seats = holdSeats(server);
    server.setOptions("ABCD", { are: 0 });
    await until(() => seats.asked.length === 1, 5_000, "the check that asks for the seat");
    return { play: connector.command("play", "terminal"), go: seats.answer };
  },
  "for the bot program, which had stopped": async ({ connector, starts, said }: ReturnType<typeof use>) => {
    starts.push(() => Promise.reject(new Error("not this time")));
    process.kill(connector.bot!.pid, "SIGKILL");
    await until(() => said("The bot program stopped again: sitting out."), 5_000, "sitting out");
    let go!: () => void;
    const gate = new Promise<void>((r) => (go = r));
    starts.push(() => gate.then(startBot));
    return { play: connector.command("play", "terminal"), go };
  },
  "for its seat": async ({ server, connector }: ReturnType<typeof use>) => {
    await connector.command("sit", "terminal");
    const seats = holdSeats(server);
    const play = connector.command("play", "terminal");
    await until(() => seats.asked.length === 1, 5_000, "the request");
    return { play, go: seats.answer };
  }
};
for (const [where, waiting] of Object.entries(WAITS)) {
  for (const what of ["warning", "sit"] as const) {
    test(`${what} while \`play\` waits ${where}: the later one counts, and \`play\` says so`, async () => {
      const t = use();
      const { server, connector, push, said, bracket, start } = t;
      await connector.connect();
      const { play, go } = await waiting(t);
      if (what === "sit") void connector.command("sit", "terminal");
      else push("staff.warn", { banid: "w4", msg: "Stop." });
      await until(() => what === "sit" || said("has warned"), 5_000, "the warning");
      go();
      expect(await play).toBe(`Sitting out: ${OWN[what].terminal}.`);
      await sleep(200);
      expect(bracket()).toBe("spectator");
      server.setOptions("ABCD", {});
      await sleep(100);
      start();
      await sleep(100);
      expect(bracket()).toBe("spectator");
      expect(connector.player).toBeNull();
      expect(said("back in")).toBe(false);
      // typed after it: this one counts
      expect(await connector.command("play", "terminal")).toBe("Playing.");
      await sleep(100);
      expect(bracket()).toBe("player");
      allExpected(server);
    }, 30_000);
  }
}

for (const what of ["warning", "sit"] as const) {
  test(`\`play\` typed before TETR.IO has moved the bot out after ${what}: the later one counts`, async () => {
    const { server, connector, push, said, bracket } = use();
    await connector.connect();
    const seats = holdSeats(server);
    if (what === "sit") void connector.command("sit", "terminal");
    else push("staff.warn", { banid: "w5", msg: "Stop." });
    await until(() => seats.asked.length === 1, 5_000, "the request");
    const play = connector.command("play", "terminal");
    await sleep(50);
    seats.answer();
    expect(await play).toBe("Playing.");
    await sleep(200);
    expect(bracket()).toBe("player");
    expect(said("was moved to the spectators")).toBe(false);
    allExpected(server);
  });
}

test("`play` in a round whose room the bot can no longer play: no seat request before the round is over", async () => {
  const { server, connector, out, bracket, pieces, start, calm } = use({ ft: 9 });
  calm();
  await connector.connect();
  start();
  await until(() => pieces() >= 2, 30_000, "two pieces");
  server.setOptions("ABCD", { are: 7 });
  await sleep(100);
  expect(await connector.command("play", "terminal")).toBe(`Sitting out after this round: ${ENTRY_DELAY}.`);
  const before = pieces();
  await until(() => pieces() >= before + 2, 30_000, "two more pieces");
  expect(bracket()).toBe("player");
  expect(sent(server, "room.bracket.switch")).toEqual([]);
  expect(server.chats).toEqual([]);
  // after it: it leaves, and the setting is named
  server.endGame();
  server.setOptions("ABCD", {});
  await until(() => bracket() === "spectator", 5_000, "among the spectators");
  await until(() => out.at(-1) === `Sitting out: ${ENTRY_DELAY}.`, 5_000, "the reason");
  await until(() => server.chats.length === 1, 5_000, "the chat line");
  expect(server.chats[0].content).toBe(`I sit out: ${ENTRY_DELAY}.`);
  expect(sent(server, "room.bracket.switch").map((m) => m.data)).toEqual(["spectator"]);
  allExpected(server);
}, 60_000);

test("somebody comes and goes in mid-round: the bot program keeps the round's rules", async () => {
  const rules: any[] = [];
  const { server, connector, pieces, start, calm } = use({ hooks: { onRules: (o) => void rules.push(o) } });
  calm();
  await connector.connect();
  start();
  await until(() => pieces() >= 1, 30_000, "a piece");
  const bot = connector.bot!;
  let asked = 0;
  const ask = bot.rules;
  bot.rules = (m) => (asked++, ask(m));
  server.goes("ABCD", server.friend);
  server.setOptions("ABCD", {});
  await until(() => pieces() >= 4, 30_000, "three more pieces");
  expect(asked).toBe(0);
  expect(rules.length).toBe(1);
}, 60_000);

// ---- the bot program

test("a bot program that hangs is stopped and started again: in a round, and between two", async () => {
  const { connector, server, out, pieces, start, calm } = use({ ft: 9 });
  calm();
  await connector.connect();
  start();
  await until(() => pieces() >= 3, 30_000, "three pieces");
  process.kill(connector.bot!.pid, "SIGSTOP");
  const restarts = () => out.filter((l) => l === "The bot program stopped: restarting it.").length;
  await until(() => restarts() === 1, 10_000, "the restart");
  const n = pieces();
  await until(() => pieces() >= n + 3, 30_000, "three more pieces");
  server.endGame();
  await until(() => connector.player === null, 5_000, "the end of the round");
  process.kill(connector.bot!.pid, "SIGSTOP");
  start();
  await until(() => restarts() === 2, 10_000, "the second restart");
  await until(() => pieces() >= 2, 30_000, "pieces in the next round");
  expect(out.some((l) => l.includes("sitting out"))).toBe(false);
  allExpected(server);
}, 90_000);

test("it hangs twice in a round: the bot sits out", async () => {
  const { connector, server, out, pieces, start, calm, bracket } = use();
  const locked = (n: number) => () => pieces() >= n; // made before the waits, for the reason given at `printed`
  calm();
  await connector.connect();
  start();
  for (const line of ["The bot program stopped: restarting it.", "The bot program stopped again: sitting out."]) {
    await until(locked(pieces() + 2), 30_000, "two pieces");
    process.kill(connector.bot!.pid, "SIGSTOP");
    await until(printed(out, line), 10_000, line);
  }
  await until(() => bracket() === "spectator", 5_000, "among the spectators");
  server.endGame();
  expect(await connector.command("play", "terminal")).toBe("Playing.");
  start();
  await until(() => pieces() >= 2, 30_000, "pieces after play");
}, 90_000);

test("pieces that lock without a plan are reported after the round", async () => {
  const silent = async () => {
    const b = await startBot();
    return { ...b, suggest: () => new Promise(() => {}) } as BotLink;
  };
  const { connector, server, out, start, calm, room } = use({ startBot: silent });
  calm();
  room().options.g = 2;
  await connector.connect();
  start();
  await until(() => (connector.player?.unplanned ?? 0) >= 3, 30_000, "three locks");
  server.endGame();
  await until(() => connector.rounds.length === 1, 5_000, "the end of the round");
  expect(out.at(-1)).toMatch(/^Warning: 3 of its [34] pieces locked without a plan\.$/);
}, 60_000);

// ---- the end of a round

/** The rounds' lines, without the numbers. */
const results = (out: string[]) => out.filter((l) => l.includes("PPS")).map((l) => l.split(". PPS")[0]);

for (const advance of [true, false]) {
  test(`the winner is named with game.advance ${advance ? "before" : "left out of"} the score`, async () => {
    const { server, connector, out, start } = use({ ft: 3, level: "train-x" });
    server.rivalHp = 4;
    server.garbageEvery = [1e9, 1e9];
    server.advance = advance;
    await connector.connect();
    start();
    await until(() => out.some((l) => l.startsWith("Match over")), 90_000, "the match");
    expect(results(out)).toEqual([
      "Round 1: won, series 1-0",
      "Round 2: won, series 2-0",
      "Round 3: won, series 3-0"
    ]);
    expect(out.at(-1)).toBe("Match over: the bot won.");
  }, 120_000);
}

test("a round without a winner is closed after a moment, or when the next one begins", async () => {
  const { server, connector, out, pieces, start, calm, push } = use({ wait: { winner: 300 } });
  calm();
  await connector.connect();
  start();
  await until(() => pieces() >= 1, 30_000, "a piece");
  server.endGame();
  push("game.advance");
  await until(() => results(out).length === 1, 5_000, "the line");
  expect(results(out)).toEqual(["Round 1: ended, series 0-0"]);
  // its end was not heard at all
  start();
  await until(() => pieces() >= 1, 30_000, "a piece");
  server.endGame();
  start();
  await until(() => results(out).length === 2, 5_000, "the line");
  await until(() => pieces() >= 1, 30_000, "a piece of the third round");
  expect(results(out)[1]).toBe("Round 2: ended, series 0-0");
}, 90_000);

// ---- the connection

/** `launch` with a token file, as `bun start` does it. */
async function started(server: StandIn, reconnectPause: number) {
  current = { server };
  const a = server.addAccount("standin-bot", "bot");
  server.addRoom("ABCD", { preset: "tetra league" });
  server.install();
  const dir = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-lost-"));
  const tokenFile = join(dir, "token");
  writeFileSync(tokenFile, a.token);
  chmodSync(tokenFile, 0o600);
  const out: string[] = [];
  const c = await launch(
    { room: "ABCD", host: false, level: "train-s", tokenFile },
    { root: ROOT, out: (l) => out.push(l), botCommand: [TBP], reconnectPause }
  ).finally(() => rmSync(dir, { recursive: true }));
  current.connector = c!;
  return { connector: c!, out };
}

test("a connection lost for 2 seconds in mid-round: the keys of the gap are sent, the boards stay equal", async () => {
  const server = new StandIn();
  // back after 2 s: longer than the bot ever takes for a piece on purpose (98 frames at most in 12 000 pieces)
  const { connector, out } = await started(server, 1000);
  server.rivalHp = Infinity;
  server.startGame(server.rooms.get("ABCD")!);
  const pieces = () => connector.player?.locks.length ?? 0;
  const locked = (n: number) => () => pieces() >= n; // a plain function, for the reason given at `printed`
  await until(locked(4), 30_000, "four pieces");
  const { engine } = connector.client!.game!.self!;
  const gaps: { from: number; to: number }[] = [];
  for (let loss = 1; loss <= 2; loss++) {
    server.drop();
    const from = engine.frame;
    await until(printed(out, "Connected again", loss), 10_000, "the connection");
    gaps.push({ from, to: engine.frame });
    await until(locked(pieces() + 5), 30_000, "five more pieces");
  }
  expect(out.filter((l) => l === "The connection to TETR.IO is lost. The bot plays on and reconnects.").length).toBe(2);
  const mine = connector.player!.locks.slice();
  const theirs = server.game!.bot.locks.slice();
  const presses = server.game!.stream.filter((f) => f.type === "keydown");
  expect(server.game!.refused).toEqual([]);
  server.endGame();
  // it played on in each gap, and the server has it: keys, and a piece
  const during = (frames: { frame: number }[]) =>
    gaps.map(({ from, to }) => frames.filter((f) => f.frame > from && f.frame < to).length);
  expect(Math.min(...during(presses))).toBeGreaterThan(0);
  expect(Math.min(...during(theirs))).toBeGreaterThan(0);
  expect(mine.length).toBeGreaterThanOrEqual(16); // 4 + 1 + 5 + 1 + 5
  expect(theirs.length).toBeGreaterThanOrEqual(12);
  expect(theirs.map((l) => `${l.frame} ${cellSet(l.cells)} ${l.board.join("/")}`)).toEqual(
    mine.slice(0, theirs.length).map((l) => `${l.frame} ${cellSet(l.cells)} ${l.board.join("/")}`)
  );
  allExpected(server);
}, 90_000);

test("TETR.IO moves the bot to another worker while it joins: it joins and plays", async () => {
  const server = new StandIn();
  server.migrate = true;
  const { connector, out } = await started(server, 1000);
  expect(out).toContain("Joined room ABCD.");
  expect(server.socketsOpened).toBe(2);
  server.startGame(server.rooms.get("ABCD")!);
  await until(() => (connector.player?.locks.length ?? 0) >= 3, 30_000, "three pieces");
  allExpected(server);
}, 60_000);

test("no connection at the sign-in: tried again after a pause, not a dozen times in five seconds", async () => {
  const server = new StandIn();
  server.refuseSockets = true;
  const { connector, out } = await started(server, 1000);
  expect(connector).toBeNull();
  expect(out.at(-1)).toBe("Stopped: Failed to connect: Connection timeout"); // the library's limit: 5 s
  expect(server.socketsOpened).toBe(2);
  await sleep(1_500); // the next try was due 6 s after the first failed: none once the program has stopped
  expect(server.socketsOpened).toBe(2);
}, 30_000);

test("no connection at the sign-in: the cause is given, without the address and what is secret in it", async () => {
  const server = new StandIn();
  server.refuseSockets = true;
  const { token } = makeAccount("somebody", "user");
  server.socketError = `WebSocket connection to 'wss://tetr.io/ribbon/abc?token=${token}' failed: Failed to connect`;
  const { connector, out } = await started(server, 1000);
  expect(connector).toBeNull();
  const cause = "WebSocket connection failed: Failed to connect";
  expect(out.at(-1)).toBe(`Stopped: Failed to connect: Connection timeout (${cause})`);
}, 30_000);

test("no network at all: three tries, then the program stops with a message", async () => {
  const { server, connector, out } = use();
  await connector.connect();
  server.offline = true;
  const before = server.http.length;
  server.drop();
  expect(await connector.finished).toBe(1);
  expect(out.at(-1)).toBe("Stopping: the connection was lost and 3 tries to reconnect failed.");
  expect(server.http.length - before).toBe(3);
}, 60_000);
