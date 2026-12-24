// The pace of every training level as the connector plays it: pieces per second within 5 % of the level's
// (`profile.json`), over rounds of two minutes without garbage, under Tetra League's settings, where every piece's
// spin counts, and under the library's `default` ones, where only T-spins do: the bot's times depend on what counts
// (`mean_difficulty…`). Offline, on the library's engine, frame by frame: the bot's answers take no frames, so the load
// of the machine does not count, and the same seeds give the same games. ROOM_PACE (default 1000) is the number of
// pieces per level and preset. The same in real time through the whole connector, at the quickest level:
// test/match.test.ts.
import { afterAll, expect, test } from "bun:test";
import { Game } from "@haelp/teto/classes";
import type { BotLink } from "../src/bot";
import { HANDLING } from "../src/keys";
import { RoundPlayer } from "../src/play";
import { levelTable } from "../src/room";
import { ROOT, bots, startBot } from "./helpers";
import { readyOptions, roomOptions } from "./options";

const PIECES = Number(process.env.ROOM_PACE ?? 1000);
const ROUND = 2 * 60 * 60;
const TABLE = levelTable(ROOT);
const LEVELS = Object.keys(TABLE).filter((n) => n.startsWith("train-"));
/** The room presets, and the spins that count there. */
const SPINS = { "tetra league": "all-mini+", default: "T-spins" };
const lines: string[] = [];
afterAll(() => {
  bots.splice(0).forEach((b) => b.close());
  console.log(lines.join("\n"));
});

for (const [preset, name] of Object.keys(SPINS).flatMap((p) => LEVELS.map((n) => [p, n]))) {
  test(`${name}: the level's pieces per second, ${preset}`, async () => {
    const level = { name, ...TABLE[name] };
    const bot = await startBot();
    let [pieces, frames, asked, played, timed] = [0, 0, 0, 0, 0];
    for (let round = 1; pieces < PIECES; round++) {
      const player = { seed: 7919 * round, gameid: 1, username: "b", handling: { ...HANDLING } };
      const options = readyOptions(roomOptions(preset), player);
      expect(options.spinbonuses).toBe(SPINS[preset as keyof typeof SPINS]);
      const e: any = Game.createEngine(options as any, 1, [{ gameid: 1 }, { gameid: 2 }] as any);
      // made before the wait: functions made after it may read the variables of an earlier round (NOTES.md §5b)
      let open: Promise<any> | null = null;
      const link = { ...bot, suggest: (start: any) => (open = bot.suggest(start)) } as BotLink;
      const p = new RoundPlayer(e, options, level, () => link, () => [], [2], () => {});
      expect((await bot.rules({ tetrio_options: options, profile: name, seed: round })).type).toBe("ready");
      while (e.frame < ROUND && !e.toppedOut) {
        e.tick(p.tick(e.frame).keys);
        await open;
        open = null;
      }
      pieces += e.stats.pieces;
      frames += e.frame;
      p.records.forEach((r, i, all) => {
        if (r.time === undefined || r.lockFrame === undefined || i === 0) return;
        timed++;
        asked += r.time;
        played += r.lockFrame - all[i - 1].lockFrame!;
      });
      bot.stop();
    }
    const pps = pieces / (frames / 60);
    const off = pps / level.pps - 1;
    const percent = (x: number) => `${(100 * x).toFixed(1)} %`;
    lines.push(
      `pace ${name}, ${preset}: ${pps.toFixed(3)} pieces per second over ${pieces} pieces, ${percent(off)} from ` +
        `${level.pps}; ${percent(played / asked - 1)} from the bot's own times over ${timed} pieces`
    );
    expect(Math.abs(off)).toBeLessThan(0.05);
  }, PIECES * 200 + 60_000);
}
