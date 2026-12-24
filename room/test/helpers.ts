// Shared test setup: the project root, the bot program, a connector wired to the stand-in.
import "./compiler";
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { startTbp, type BotLink } from "../src/bot";
import { Connector, type ConnectorConfig } from "../src/room";
import { StandIn, type Account } from "./server";

export const ROOT = resolve(import.meta.dir, "..", "..");
export const TBP = resolve(ROOT, "target", "release", "tbp");

if (!existsSync(TBP)) throw new Error(`build the bot first: cargo build --release --offline -p tb-cli --bin tbp`);

export const bots: BotLink[] = [];
export async function startBot(): Promise<BotLink> {
  const b = await startTbp([TBP], ROOT);
  bots.push(b);
  return b;
}

type SetupOptions = Partial<ConnectorConfig> & { preset?: string; ft?: number; roomType?: "custom" | "system" };
export function setup(opts: SetupOptions = {}) {
  const server = new StandIn();
  const bot = server.addAccount("standin-bot", "bot");
  const owner = server.friend;
  server.accounts.push(owner);
  server.addRoom("ABCD", { preset: opts.preset, ft: opts.ft, type: opts.roomType });
  server.install();
  const out: string[] = [];
  const connector = new Connector({
    token: bot.token,
    userId: bot.id,
    room: opts.host ? undefined : "ABCD",
    level: "train-b",
    root: ROOT,
    startBot,
    out: (l) => out.push(l),
    chatGap: 50,
    ...opts
  });
  return { server, bot, owner, out, connector };
}

export const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export async function until(cond: () => boolean, ms = 20_000, what = "condition") {
  const t0 = Date.now();
  while (!cond()) {
    if (Date.now() - t0 > ms) throw new Error(`timed out waiting for ${what}`);
    await sleep(5);
  }
}

/** Stops the connector first: a library client left running would reconnect through the next test's stand-in. */
export async function cleanup(server: StandIn, connector?: Connector | null) {
  await connector?.stop(0);
  server.restore();
  for (const b of bots.splice(0)) b.close();
}

export type { Account };

/** Cells as a sorted list, for comparing placements. */
export const cellSet = (cells: [number, number][] | undefined) =>
  (cells ?? []).map(([x, y]) => `${x},${y}`).sort().join(" ");
