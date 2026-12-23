import fs from "node:fs";
import path from "node:path";

import { E } from "./ref";

/** Fixed date so triangle picks the NEW GarbageQueue and the non-legacy opener phase. */
export const DATE_ISO = "2026-01-01T00:00:00.000Z";

export const PIECES = ["z", "l", "o", "s", "i", "j", "t"] as const;
export const SPIN_MODES = [
  "T-spins",
  "T-spins+",
  "all",
  "all+",
  "all-mini",
  "all-mini+",
  "mini-only",
  "handheld",
  "stupid",
  "none"
] as const;

/** Deterministic PRNG (mulberry32) used only by the generator to make choices. */
export class Rand {
  s: number;
  constructor(seed: number) {
    this.s = seed >>> 0;
  }
  next(): number {
    let t = (this.s = (this.s + 0x6d2b79f5) >>> 0);
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }
  int(n: number): number {
    return Math.floor(this.next() * n);
  }
  range(a: number, b: number): number {
    return a + this.int(b - a + 1);
  }
  chance(p: number): boolean {
    return this.next() < p;
  }
  pick<T>(a: readonly T[]): T {
    return a[this.int(a.length)];
  }
}

export function clone<T>(x: T): T {
  return JSON.parse(JSON.stringify(x));
}

export function mergeDeep(a: any, b: any): any {
  if (b === undefined) return a;
  if (b === null || typeof b !== "object" || Array.isArray(b)) return b;
  if (a === null || typeof a !== "object" || Array.isArray(a)) a = {};
  const out: any = { ...a };
  for (const k of Object.keys(b)) out[k] = mergeDeep(a[k], b[k]);
  return out;
}

/**
 * Base engine parameters (Tetra League season 2 style). All values are JSON
 * serialisable; misc.date is an ISO string and is converted to a Date by makeEngine.
 */
export function baseParams(seed: number): any {
  return {
    board: { width: 10, height: 20, buffer: 20 },
    kickTable: "SRS+",
    options: {
      spinBonuses: "all-mini+",
      comboTable: "multiplier",
      garbageTargetBonus: "none",
      clutch: true,
      garbageBlocking: "combo blocking",
      stock: 0
    },
    queue: { seed, type: "7-bag", minLength: 10 },
    garbage: {
      cap: { value: 8, marginTime: 0, increase: 0, absolute: 0, max: 40 },
      messiness: { change: 1, within: 0, nosame: true, timeout: 0, center: false },
      garbage: { speed: 20, holeSize: 1 },
      multiplier: { value: 1, increase: 0.008, marginTime: 10800 },
      bombs: false,
      seed,
      boardWidth: 10,
      rounding: "down",
      openerPhase: 14,
      specialBonus: true
    },
    gravity: { value: 0.02, increase: 0, marginTime: 0 },
    handling: {
      arr: 0,
      das: 6,
      dcd: 0,
      sdf: 41,
      safelock: false,
      cancel: false,
      may20g: true,
      irs: "off",
      ihs: "off"
    },
    pc: { garbage: 5, b2b: 1 },
    b2b: { chaining: false, charging: { at: 4, base: 3 } },
    misc: {
      movement: { infinite: false, lockResets: 15, lockTime: 30, may20G: true },
      allowed: { spin180: true, hardDrop: true, hold: true, undo: false, retry: false },
      infiniteHold: false,
      stride: false,
      date: DATE_ISO
    }
  };
}

export function makeEngine(params: any): any {
  const p = clone(params);
  p.misc.date = new Date(params.misc.date);
  return new E.Engine(p);
}

/** Board -> array of row strings from y=0 upward, trailing empty rows trimmed. */
export function encodeBoard(state: any[][]): string[] {
  const rows: string[] = [];
  for (const row of state) {
    let s = "";
    for (const t of row) {
      if (t === null) s += ".";
      else if (t.mino === "gb") s += "G";
      else if (t.mino === "bomb") s += "B";
      else s += t.mino;
    }
    rows.push(s);
  }
  while (rows.length && /^\.*$/.test(rows[rows.length - 1])) rows.pop();
  return rows;
}

/** Inverse of encodeBoard: rows bottom-up -> Tile[][] of full height. */
export function decodeBoard(rows: string[], width: number, fullHeight: number): any[][] {
  const state: any[][] = [];
  for (let y = 0; y < fullHeight; y++) {
    const r = rows[y] ?? "";
    const row: any[] = [];
    for (let x = 0; x < width; x++) {
      const c = r[x] ?? ".";
      if (c === ".") row.push(null);
      else if (c === "G" || c === "X") row.push({ mino: "gb", connections: 0 });
      else if (c === "B") row.push({ mino: "bomb", connections: 0 });
      else row.push({ mino: c, connections: 0 });
    }
    state.push(row);
  }
  return state;
}

/** [symbol, x, floor(y), rotation] */
export function fallRec(f: any): [string, number, number, number] {
  return [f.symbol, f.location[0], Math.floor(f.location[1]), f.rotation];
}

export function gqRec(gq: any) {
  return {
    q: gq.queue.map((g: any) => [g.cid, g.gameid, g.amount, g.size, g.frame, g.confirmed]),
    seed: gq.rng.seed,
    lastColumn: gq.lastColumn,
    changed: gq.hasChangedColumn,
    sent: gq.sent,
    received: gq.lastReceivedCount
  };
}

export function statsRec(s: any) {
  return [
    s.b2b,
    s.combo,
    s.pieces,
    s.lines,
    s.garbage.sent,
    s.garbage.attack,
    s.garbage.receive,
    s.garbage.cleared
  ];
}

export function dynRec(eng: any) {
  return [
    eng.dynamic.gravity.get(),
    eng.dynamic.garbageMultiplier.get(),
    eng.dynamic.garbageCap.get()
  ];
}

/** Full record of a lock (LockRes + post-lock engine state). */
export function lockRec(eng: any, res: any) {
  return {
    lines: res.lines,
    spin: res.spin,
    garbageCleared: res.garbageCleared,
    raw: res.rawGarbage.slice(),
    sent: res.garbage.slice(),
    surge: res.surge,
    added:
      res.garbageAdded === false
        ? false
        : res.garbageAdded.map((g: any) => [g.id, g.column, g.amount, g.size]),
    topout: res.topout,
    stats: statsRec(eng.stats),
    board: encodeBoard(eng.board.state),
    hold: eng.held,
    holdLocked: eng.holdLocked,
    next: Array.from(eng.queue as any[]).slice(0, 7),
    gq: gqRec(eng.garbageQueue),
    frame: eng.frame,
    dyn: dynRec(eng),
    falling: fallRec(eng.falling)
  };
}

export const OUT_DIR = process.env.REFGEN_OUT
  ? path.resolve(process.env.REFGEN_OUT)
  : path.resolve(import.meta.dir, "../../../crates/engine/tests/golden");

export function writeOut(name: string, data: any): { name: string; bytes: number } {
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const s = JSON.stringify(data);
  fs.writeFileSync(path.join(OUT_DIR, name), s);
  return { name, bytes: s.length };
}
