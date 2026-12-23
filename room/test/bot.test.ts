// The link to the bot program: replies go to the request they answer, also when a round ends with a request open.
import { afterAll, expect, test } from "bun:test";
import { HANDLING } from "../src/keys";
import { buildStart, Reveals } from "../src/observe";
import { Game } from "@haelp/teto/classes";
import { bots, startBot } from "./helpers";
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
  expect((await bot.rules({ tetrio_options: options, profile: "train-medium" })).type).toBe("ready");
  for (let i = 0; i < 20; i++) {
    const s1 = bot.suggest(start); // the round ends while this is open
    bot.stop();
    const r = bot.rules({ tetrio_options: options, profile: "train-hard" });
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
  expect((await bot.rules({ tetrio_options: { usebombs: true }, profile: "train-medium" })).type).toBe("error");
  expect((await bot.rules({ tetrio_options: options, profile: "train-medium" })).type).toBe("ready");
});
