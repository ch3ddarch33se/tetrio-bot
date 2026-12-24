// The link to the bot program: replies go to the request they answer, also when a round ends with a request open.
import { afterAll, expect, test } from "bun:test";
import { HANDLING } from "../src/keys";
import { buildStart, Reveals } from "../src/observe";
import { Game } from "@haelp/teto/classes";
import { startTbp, tbpBinary } from "../src/bot";
import { ROOT, bots, startBot } from "./helpers";
import { readyOptions, roomOptions } from "./options";

afterAll(() => bots.splice(0).forEach((b) => b.close()));

test("stop and rules while a suggestion is open: every reply reaches its own request", async () => {
  const player = { seed: 3, gameid: 1, username: "b", handling: { ...HANDLING } };
  const options = readyOptions(roomOptions("tetra league"), player);
  const e: any = Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }] as any);
  const reveals = new Reveals(options.nextcount);
  reveals.update(e);
  const start = buildStart(e, { options, reveals, opponents: [], senders: [2], targetedBy: 0 });
  const bot = await startBot();
  expect((await bot.rules({ tetrio_options: options, profile: "train-b" })).type).toBe("ready");
  for (let i = 0; i < 20; i++) {
    const s1 = bot.suggest(start); // the round ends while this is open
    bot.stop();
    const r = bot.rules({ tetrio_options: options, profile: "train-s" });
    const s2 = bot.suggest(start);
    expect((await s1).type).toBe("suggestion");
    expect((await r).type).toBe("ready");
    expect((await s2).type).toBe("suggestion");
    bot.stop();
  }
  // a refused start: its error, and nothing left over for the next request
  const bad = await bot.suggest({ ...start, queue: [] });
  expect(bad.type).toBe("error");
  expect((await bot.suggest(start)).type).toBe("suggestion");
  expect((await bot.rules({ tetrio_options: { usebombs: true }, profile: "train-b" })).type).toBe("error");
  expect((await bot.rules({ tetrio_options: options, profile: "train-b" })).type).toBe("ready");
});

test("a program that does not answer is stopped, and every open request hears that it ended", async () => {
  const start = Date.now();
  // answers the first message only, as a program that hangs in a search does
  const hangs = `const o = (x) => process.stdout.write(JSON.stringify(x) + "\\n"); o({ type: "info" }); for (;;);`;
  const bot = await startTbp([process.execPath, "-e", hangs], ROOT);
  const answers = Promise.all([bot.rules({}), bot.suggest({ type: "start" })]);
  expect((await answers).map((a) => a.reason)).toEqual(["exited", "exited"]);
  await bot.exited;
  expect(Date.now() - start).toBeLessThan(6_000);
  expect(() => process.kill(bot.pid, 0)).toThrow();
  // closing one that hangs leaves nothing behind either
  const other = await startTbp([process.execPath, "-e", hangs], ROOT);
  other.close();
  await other.exited;
  expect(() => process.kill(other.pid, 0)).toThrow();
}, 20_000);

test("no Rust to build the bot with: the message says what to install", async () => {
  const path = process.env.PATH;
  process.env.PATH = "/nowhere";
  try {
    await expect(tbpBinary("/nowhere", () => {})).rejects.toThrow("needs Rust: install it (https://rustup.rs)");
  } finally {
    process.env.PATH = path;
  }
});
