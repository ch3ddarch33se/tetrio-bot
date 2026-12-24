// Whole matches against the stand-in's scripted rival (it plays and sends garbage), at four levels and in every
// preset the connector plays. Per piece: the placement is the one the bot chose; the server's own replay of the
// bot's frames locks the same cells into the same board; no key is refused. Every round is also written as a TETR.IO
// replay file, which `crates/engine/tests/replay.rs` replays with our engine (`full` snapshot after every lock).
// Then calm matches (no garbage): the pieces per second of the level (`profile.json`).
// ROOM_PIECES (default 30) is the target per level and preset, ROOM_CALM (default 300) the pieces of a calm match and
// ROOM_CALM_LEVELS (default train-x, the quickest) its levels: real time, so the long run (5 000 pieces and every
// level's pace, NOTES.md §5b) is several processes, each with its own ROOM_OUT. ROOM_SPEED (default 1) runs the clock
// that many times faster (the bot's answers then arrive more frames late: no pace check). ROOM_OUT is a folder in which
// the replay files and the totals stay; without it the files are gone when they have been replayed.
import { afterAll, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { BotLink } from "../src/bot";
import type { RoundPlayer } from "../src/play";
import { levelTable } from "../src/room";
import { ROOT, cellSet, cleanup, setup, startBot, until } from "./helpers";
import { EXPECTED, type RoundRecord } from "./server";

const PIECES = Number(process.env.ROOM_PIECES ?? 30);
const CALM = Number(process.env.ROOM_CALM ?? 300);
const SPEED = Number(process.env.ROOM_SPEED ?? 1);
const names = (v: string) => v.split(",").filter(Boolean);
const LEVELS = names(process.env.ROOM_LEVELS ?? "train-d,train-b,train-s,train-x");
const CALM_LEVELS = names(process.env.ROOM_CALM_LEVELS ?? "train-x");
const PRESETS = names(
  process.env.ROOM_PRESETS ?? "tetra league,tetra league (season 1),default,quickplay,4wide,default without hard drop"
);
/** Other rooms than a preset's: the preset and what is changed. `slow`: a piece locks by lock delay, later than the
 *  level asks. */
const VARIANTS: Record<string, { preset: string; change: Record<string, any>; slow?: boolean }> = {
  "default without hard drop": { preset: "default", change: { allow_harddrop: false }, slow: true }
};
const OUT = process.env.ROOM_OUT;
if (OUT) mkdirSync(OUT, { recursive: true });

/** Runs the clock `k` times faster for the library and the stand-in (both read `performance.now`). */
function speedUp(k: number) {
  const real = performance.now.bind(performance);
  if (k === 1) return () => {};
  const t0 = real();
  (performance as any).now = () => t0 + (real() - t0) * k;
  return () => void ((performance as any).now = real);
}

interface Totals {
  pieces: number;
  asked: number;
  firstPlanFailures: number;
  hurried: number;
  atOnce: number;
  again: number;
  plain: number;
  unplanned: number;
  voided: number;
  wrong: number;
  serverMismatch: number;
  refused: number;
  rounds: number;
  wins: number;
  softDrops: number;
  inputs: number;
  lateInputs: number;
  timedPieces: number;
  askedFrames: number;
  playedFrames: number;
  lateAnswers: number;
  /** Frames the late answers were late, summed. */
  lateFrames: number;
  unsent: number;
  /** The bot's answer times (ms). */
  answers: number[];
  mismatches: string[];
}
const totals: Record<string, Totals> = {};
const replays: { name: string; text: string }[] = [];
const failures: string[] = [];

function zero(): Totals {
  return {
    pieces: 0, asked: 0, firstPlanFailures: 0, hurried: 0, atOnce: 0, again: 0, plain: 0, unplanned: 0, voided: 0,
    wrong: 0, serverMismatch: 0, refused: 0, rounds: 0, wins: 0, softDrops: 0, inputs: 0, lateInputs: 0,
    timedPieces: 0, askedFrames: 0, playedFrames: 0, lateAnswers: 0, lateFrames: 0, unsent: 0, answers: [],
    mismatches: []
  };
}

/** The bot program, its answer times noted in `ms`. */
const timed = (ms: number[]) => async (): Promise<BotLink> => {
  const bot = await startBot();
  const suggest = async (start: any) => {
    const t0 = performance.now();
    const reply = await bot.suggest(start);
    ms.push(performance.now() - t0);
    return reply;
  };
  return { ...bot, suggest };
};

function answerTimes(ms: number[]) {
  const sorted = [...ms].sort((x, y) => x - y);
  const q = (p: number) => sorted[Math.min(ms.length - 1, Math.floor(p * ms.length))].toFixed(0);
  return ms.length ? `answers ms p50 ${q(0.5)} p99 ${q(0.99)}` : "";
}

/** A TETR.IO replay (`.ttr`, version 1) of the bot's stream as the stand-in received it (see replay.rs docs). */
function ttr(r: RoundRecord, ignored: string[]) {
  const options: Record<string, any> = {};
  for (const [k, v] of Object.entries(r.bot.options)) if (!ignored.includes(k)) options[k] = v;
  const e = r.bot.engine;
  const reason = r.winner === "rival" ? "topout" : "winner";
  const events = r.stream
    .filter((f) => ["start", "full", "keydown", "keyup", "ige"].includes(f.type) && f.frame <= r.endFrame)
    .map((f) => (f.type === "full" && f.data?.synthetic ? { ...f, data: { game: f.data.game } } : f));
  events.push({ frame: r.endFrame, type: "end", data: { gameoverreason: reason } });
  events.sort((a, b) => a.frame - b.frame);
  return {
    id: `standin-${r.round}`,
    gamemode: "custom",
    ts: "2026-12-15T00:00:00.000Z",
    users: [{ id: r.bot.userid, username: "standin-bot" }],
    version: 1,
    replay: {
      frames: r.endFrame,
      events,
      options,
      results: {
        gameoverreason: reason,
        stats: {
          lines: e.stats.lines,
          piecesplaced: e.stats.pieces,
          garbage: { sent: e.stats.garbage.sent, attack: e.stats.garbage.attack, cleared: e.stats.garbage.cleared }
        }
      }
    }
  };
}

function account(t: Totals, p: RoundPlayer, r: RoundRecord | undefined, timed = true) {
  t.rounds++;
  t.pieces += p.locks.length;
  t.firstPlanFailures += p.firstPlanFailures;
  t.unplanned += p.unplanned;
  t.voided += p.voided;
  let prevLock: number | null = null;
  for (const rec of p.records) {
    if (rec.how !== "plain" || rec.time !== undefined) t.asked++;
    if (rec.how === "hurried") t.hurried++;
    if (rec.how === "at once") t.atOnce++;
    if (rec.how === "again") t.again++;
    if (rec.how === "plain") t.plain++;
    if (cellSet(rec.cells) !== cellSet(rec.intended)) t.wrong++;
    for (const i of rec.inputs ?? []) {
      t.inputs++;
      if (i === "soft_drop") t.softDrops++;
    }
    if (rec.how === "asked") t.lateInputs += (rec.inputLate ?? []).filter((l) => l > 1).length;
    if (rec.how !== "plain" && rec.how !== "again" && rec.late > 0) {
      t.lateAnswers++;
      t.lateFrames += rec.late;
    }
    // pace: frames from the previous lock to this one, against the time the bot asked for
    if (timed && rec.how === "asked" && rec.time !== undefined && prevLock !== null && rec.lockFrame !== undefined) {
      t.timedPieces++;
      t.askedFrames += rec.time;
      t.playedFrames += rec.lockFrame - prevLock;
    }
    prevLock = rec.lockFrame ?? null;
  }
  if (!r) return;
  if (r.winner === "bot") t.wins++;
  t.refused += r.refused.length;
  // the server replays the frames it received: the client may lock a few more pieces before it hears that the round
  // is over, never fewer
  const theirs = r.bot.locks;
  const n = Math.min(theirs.length, p.locks.length);
  t.unsent += p.locks.length - n;
  if (theirs.length > p.locks.length) {
    t.serverMismatch++;
    t.mismatches.push(`round ${r.round}: server ${theirs.length} locks, client ${p.locks.length}`);
  }
  for (let i = 0; i < n; i++) {
    const cells = cellSet(theirs[i].cells) !== cellSet(p.locks[i].cells);
    if (cells || theirs[i].board.join("/") !== p.locks[i].board.join("/")) {
      t.serverMismatch++;
      t.mismatches.push(
        `round ${r.round} lock ${i} frame ${p.locks[i].frame}/${theirs[i].frame}: ${cells ? "cells" : "board"}` +
          ` client ${p.locks[i].board.slice(0, 3).join("/")} server ${theirs[i].board.slice(0, 3).join("/")}`
      );
      break;
    }
  }
}

for (const preset of PRESETS) {
  for (const level of LEVELS) {
    test(`${preset} at ${level}: whole matches, ${PIECES}+ pieces`, async () => {
      const key = `${preset} / ${level}`;
      const t = (totals[key] = zero());
      let ignored: string[] = [];
      const variant = VARIANTS[preset];
      const s = setup({
        preset: variant?.preset ?? preset,
        ft: 99,
        level,
        startBot: timed(t.answers),
        hooks: { onRules: (_o, reply) => (ignored = reply?.ignored ?? []) }
      });
      const { server, connector, out } = s;
      Object.assign(server.rooms.get("ABCD")!.options, variant?.change);
      server.seed = 1 + PRESETS.indexOf(preset) * 10 + LEVELS.indexOf(level);
      server.rivalHp = 60;
      // the lowest level gets more garbage, so that some rounds end with the bot topped out
      server.garbageEvery = level === "train-d" ? [60, 200] : [90, 360];
      server.garbageSize = level === "train-d" ? [2, 6] : [1, 5];
      const slow = speedUp(SPEED);
      try {
        await connector.connect();
        server.startGame(server.rooms.get("ABCD")!);
        const done = () => connector.rounds.reduce((n, r) => n + r.player.locks.length, 0) >= PIECES;
        await until(done, (PIECES * 3_000) / SPEED + 60_000, `${PIECES} pieces`).catch((e) => {
          console.log(out.slice(-12).join("\n"), server.rounds.length, connector.player?.errors);
          throw e;
        });
        const rounds = server.rounds.slice();
        server.endGame();
        connector.rounds.forEach((cr, i) => account(t, cr.player, rounds[i], !variant?.slow));
        failures.push(...connector.rounds.flatMap((r) => r.player.failures).slice(0, 30).map((f) => `${key}: ${f}`));
        for (const r of rounds) {
          const name = `${key.replace(/[^a-z0-9]+/gi, "-")}-${r.round}.ttr`;
          replays.push({ name, text: JSON.stringify(ttr(r, ignored)) });
        }
        const bad = server.fromClient.map((m) => m.command).filter((c) => !EXPECTED.has(c));
        expect(bad).toEqual([]);
        expect(server.violations).toEqual([]);
        expect(t.wrong).toBe(0);
        expect(t.serverMismatch).toBe(0);
        expect(t.refused).toBe(0);
        expect(t.unplanned).toBe(0);
        expect(out.filter((l) => l.startsWith("Round ") && l.includes("PPS")).length).toBe(connector.rounds.length);
      } finally {
        slow();
        await cleanup(server, connector);
      }
    }, (PIECES * 3_000) / SPEED + 120_000);
  }
}

test("our engine replays every round the stand-in recorded (crates/engine/tests/replay.rs)", async () => {
  if (replays.length === 0) return;
  const dir = OUT ?? mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-replays-"));
  try {
    for (const { name, text } of replays) writeFileSync(join(dir, name), text);
    if (process.env.ROOM_RUST_REPLAY === "0") return;
    const log = join(dir, "replay.log");
    const p = Bun.spawn(["cargo", "test", "--offline", "-q", "-p", "tb-engine", "--test", "replay"], {
      cwd: ROOT,
      env: { ...process.env, TETRIO_REPLAY_DIR: dir, TETRIO_REPLAY_LOG: log },
      stdout: "pipe",
      stderr: "pipe"
    });
    const code = await p.exited;
    const text = await Bun.file(log).text().catch(() => "");
    const lines = text.split("\n").filter(Boolean);
    const verdicts = lines.filter((l) => l.startsWith("file "));
    const exact = verdicts.filter((l) => /: exact\b/.test(l)).length;
    console.log(`Rust replay: ${exact} exact of ${verdicts.length} verdicts (${replays.length} files)`);
    if (code !== 0 || exact !== replays.length) {
      console.log(verdicts.filter((l) => !/: exact\b/.test(l)).slice(0, 10).join("\n"));
      console.log((await new Response(p.stderr).text()).split("\n").slice(-15).join("\n"));
    }
    expect(code).toBe(0);
    expect(exact).toBe(replays.length);
  } finally {
    if (!OUT) rmSync(dir, { recursive: true });
  }
}, 900_000);

test("every piece takes the time the bot gave it (within 5 % over all), every input within a frame", () => {
  if (SPEED !== 1) return;
  let asked = 0;
  let played = 0;
  let late = 0;
  if (PRESETS.every((p) => VARIANTS[p]?.slow)) return;
  for (const t of Object.values(totals)) {
    asked += t.askedFrames;
    played += t.playedFrames;
    late += t.lateInputs;
  }
  expect(asked).toBeGreaterThan(0);
  expect(Math.abs(played / asked - 1)).toBeLessThan(0.05);
  expect(late).toBe(0);
});

for (const level of CALM_LEVELS) {
  test(`${level} in a calm match: the level's pieces per second (${CALM} pieces)`, async () => {
    if (SPEED !== 1) return;
    const answers: number[] = [];
    const { server, connector } = setup({ preset: "tetra league", ft: 99, level, startBot: timed(answers) });
    server.seed = 77;
    server.rivalHp = Infinity;
    server.garbageEvery = [1e9, 1e9];
    try {
      await connector.connect();
      server.startGame(server.rooms.get("ABCD")!);
      const players = () => [...connector.rounds.map((r) => r.player), ...(connector.player ? [connector.player] : [])];
      const pieces = () => players().reduce((n, p) => n + p.locks.length, 0);
      await until(() => pieces() >= CALM, CALM * 3_000 + 60_000, `${CALM} pieces`);
      const times = players().flatMap((p) => p.locks.map((l, i) => l.frame - (p.locks[i - 1]?.frame ?? 0)));
      server.endGame();
      const mean = times.reduce((n, t) => n + t, 0) / times.length;
      const sd = Math.sqrt(times.reduce((n, t) => n + (t - mean) ** 2, 0) / times.length);
      const error = sd / mean / Math.sqrt(times.length);
      const want = levelTable(ROOT)[level].pps;
      const off = 60 / mean / want - 1;
      calm.push(
        `calm ${level}: ${(60 / mean).toFixed(3)} PPS over ${times.length} pieces, ${(100 * off).toFixed(1)} % from ` +
          `${want} (standard error ${(100 * error).toFixed(1)} %); ${answerTimes(answers)}`
      );
      expect(Math.abs(off)).toBeLessThan(0.05 + 2 * error); // the sample's own scatter comes on top of the 5 %
    } finally {
      await cleanup(server, connector);
    }
  }, CALM * 3_000 + 120_000);
}
const calm: string[] = [];

afterAll(() => {
  const all = zero();
  console.log(`\nspeed ${SPEED}${OUT ? `, replays in ${OUT}` : ""}`);
  for (const [k, t] of Object.entries(totals)) {
    for (const f of Object.keys(all) as (keyof Totals)[]) if (typeof t[f] === "number") (all as any)[f] += t[f];
    all.mismatches.push(...t.mismatches.map((m) => `${k}: ${m}`));
    all.answers.push(...t.answers);
    const pace = t.askedFrames ? ((t.playedFrames / t.askedFrames - 1) * 100).toFixed(1) : "-";
    console.log(
      `${k.padEnd(40)} rounds ${t.rounds} (won ${t.wins}) pieces ${t.pieces}` +
        ` first-plan failures ${t.firstPlanFailures}` +
        ` (hurried ${t.hurried}, at once ${t.atOnce}, again ${t.again}, plain ${t.plain}) unplanned ${t.unplanned}` +
        ` voided ${t.voided} pace ${pace}% late inputs ${t.lateInputs}` +
        ` late answers ${t.lateAnswers} (${t.lateFrames} frames); ${answerTimes(t.answers)}`
    );
  }
  const rate = all.asked ? ((100 * all.firstPlanFailures) / all.asked).toFixed(2) : "-";
  const pace = all.askedFrames ? ((all.playedFrames / all.askedFrames - 1) * 100).toFixed(2) : "-";
  console.log(
    `TOTAL pieces ${all.pieces} asked ${all.asked} first-plan failures ${all.firstPlanFailures} (${rate}%)` +
      ` hurried ${all.hurried} at once ${all.atOnce} again ${all.again} plain ${all.plain}` +
      ` unplanned ${all.unplanned} voided ${all.voided}` +
      ` wrong ${all.wrong} server mismatches ${all.serverMismatch} refused ${all.refused}` +
      ` soft drops ${all.softDrops}/${all.inputs} inputs; pace ${pace}% over ${all.timedPieces} pieces;` +
      ` inputs more than a frame late ${all.lateInputs}; late answers ${all.lateAnswers} (${all.lateFrames} frames);` +
      ` ${answerTimes(all.answers)}`
  );
  if (calm.length) console.log(calm.join("\n"));
  if (all.mismatches.length) console.log(all.mismatches.slice(0, 20).join("\n"));
  if (process.env.ROOM_SHOW_FAILURES) console.log(failures.slice(0, 40).join("\n"));
  if (!OUT) return;
  const brief = (t: Totals) => ({ ...t, answers: answerTimes(t.answers) });
  const byKey = Object.fromEntries(Object.entries(totals).map(([k, t]) => [k, brief(t)]));
  const report = { speed: SPEED, totals: byKey, all: brief(all), calm };
  writeFileSync(join(OUT, "totals.json"), JSON.stringify(report, null, 1));
});
