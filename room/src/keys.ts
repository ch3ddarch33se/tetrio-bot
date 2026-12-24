// From a TBP suggestion to key events for the client library's game loop (classes/game/self.ts): every plan is
// built and then played again on a copy of the library's engine (gravity, lock delay, kicks included) before a key
// is handed over, and it must end in the intended cells.
//
// Handling (sent at sign-in, `HANDLING`): arr 0 so that a held shift reaches the wall at once after das; das 2 frames
// so that `das_left` / `das_right` end within the shortest gap between keys (3 frames, `KEY_FRAMES`); a tap is held
// 0.1 frame, far below das, so it moves one cell; dcd 0 and cancel off so that no shift is cut or carried over; sdf
// 20: the library's engine moves a soft-dropped piece by max(gravity × sdf × t, 0.05 × sdf) rows per fall step
// (engine/index.ts #fall), so a soft drop held for one subframe step falls exactly one row while gravity is at most
// 0.5 (the TBP "soft_drop"), and a sonic drop is a few such steps per frame (9 rows a frame). With sdf 41 a soft
// drop always falls to the floor and the one-row "soft_drop" of tucks and spins could not be played at all; with
// sdf 40 every step falls 2 rows. safelock off (it blocks a hard drop for 7 frames after a lock); irs / ihs off so
// that no key held at a spawn rotates or holds the new piece.
import type { Cell } from "./pieces";
import { sameCells } from "./pieces";

export const HANDLING = {
  arr: 0,
  das: 2,
  dcd: 0,
  sdf: 20,
  safelock: false,
  cancel: false,
  may20g: true,
  irs: "off",
  ihs: "off"
} as const;

export type Input =
  | "hold"
  | "left"
  | "right"
  | "das_left"
  | "das_right"
  | "cw"
  | "ccw"
  | "flip"
  | "soft_drop"
  | "sonic_drop"
  | "hard_drop";

const KEY: Record<Input, string> = {
  hold: "hold",
  left: "moveLeft",
  right: "moveRight",
  das_left: "moveLeft",
  das_right: "moveRight",
  cw: "rotateCW",
  ccw: "rotateCCW",
  flip: "rotate180",
  soft_drop: "softDrop",
  sonic_drop: "softDrop",
  hard_drop: "hardDrop"
};

export const INPUTS = Object.keys(KEY) as Input[];

export interface KeyEvent {
  type: "keydown" | "keyup";
  frame: number;
  data: { key: string; subframe: number };
}

export interface Plan {
  /** Sorted by frame; within a frame in the order they run. */
  keys: KeyEvent[];
  /** The frame in which the piece locks. */
  lockFrame: number;
  /** The cells it locks in (y up). */
  cells: Cell[];
  /** The falling piece at the start of each frame from now to the lock (`pieceState`): a live engine that differs
   *  from it has left the plan. */
  expected: Map<number, string>;
  /** Per input: frames later than asked. */
  late: number[];
}

/** A copy of the library engine in the same state (the library's `clone` copies only the configuration). */
export function copyEngine(engine: any): any {
  const c = engine.clone();
  c.fromSnapshot(engine.snapshot());
  return c;
}

/** What a plan expects of the falling piece at the start of a frame. */
export function pieceState(e: any): string {
  const f = e.falling;
  return `${e.stats.pieces}:${f.symbol}:${f.location[0]}:${Math.floor(f.location[1])}:${f.rotation}:${e.held}`;
}

/** The frame in which the piece in play locks with no key pressed, if that is before frame `limit`. */
export function locksAlone(engine: any, limit: number): number | null {
  const sim = copyEngine(engine);
  const locks = watchLocks(sim);
  while (sim.frame < limit && locks.length === 0) sim.tick([]);
  return locks[0]?.frame ?? null;
}

/** The falling piece cannot move by (dx, dy). */
const blocked = (e: any, dx: number, dy: number) => {
  const f = e.falling;
  const free = ([x, y]: Cell) => {
    const row = e.board.state[y];
    return y >= 0 && x >= 0 && x < e.board.width && row !== undefined && row[x] === null;
  };
  return !f.absoluteAt({ x: f.location[0] + dx, y: f.location[1] + dy }).every(free);
};

const round1 = (s: number) => Math.round(s * 10) / 10;

/** Locks of a simulated engine: the frame and the cells of the piece that locked (read before the next spawns). */
function watchLocks(e: any): { frame: number; cells: Cell[] }[] {
  const locks: { frame: number; cells: Cell[] }[] = [];
  e.events.on("falling.lock.pre", () => {
    locks.push({ frame: e.frame, cells: e.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]) });
  });
  return locks;
}

/** Builds the key events of `inputs`, input i pressed no earlier than frame `at[i]` (absolute; the copy starts at
 *  `engine.frame`), by playing them on a copy: a shift held for das is released once the piece stands at the wall
 *  (`taps`: single taps to the wall instead, which take no frames and give gravity no time), a soft drop step is one
 *  subframe, a sonic drop repeats steps until the piece stands on the floor (and, as the last input when hard drop is
 *  off, stays down until the piece locks). Returns the plan or why it cannot be. */
export function planKeys(engine: any, inputs: Input[], at: number[], taps = false): Plan | string {
  const maxFrames = 600;
  const sim = copyEngine(engine);
  const locks = watchLocks(sim);
  const start = sim.frame;
  const expected = new Map<number, string>([[start, pieceState(sim)]]);
  const keys: KeyEvent[] = [];
  let frameKeys: KeyEvent[] = [];
  let sub = 0;
  const late: number[] = [];
  const commit = () => {
    sim.tick(frameKeys);
    keys.push(...frameKeys);
    frameKeys = [];
    sub = 0;
    if (locks.length === 0) expected.set(sim.frame, pieceState(sim));
  };
  const press = (type: KeyEvent["type"], key: string, subframe: number) =>
    frameKeys.push({ type, frame: sim.frame, data: { key, subframe: round1(subframe) } });
  const preview = (gravity = true) => {
    const c = copyEngine(sim);
    if (!gravity) c.dynamic.gravity.set(0);
    c.tick(frameKeys);
    return c;
  };
  const tap = (key: string) => {
    if (sub > 0.8) commit();
    press("keydown", key, sub);
    press("keyup", key, sub + 0.1);
    sub = round1(sub + 0.1);
  };
  for (let i = 0; i < inputs.length; i++) {
    const input = inputs[i];
    const key = KEY[input];
    if (!key) return `unknown input ${input}`;
    while (sim.frame < at[i]) commit();
    if (locks.length > 0) return `the piece locked before input ${i} (${input})`;
    late.push(Math.max(0, sim.frame - at[i]));
    if (sim.frame - start > maxFrames) return "the plan is too long";
    const last = i === inputs.length - 1;
    switch (input) {
      case "das_left":
      case "das_right": {
        const dx = input === "das_left" ? -1 : 1;
        if (taps) {
          for (let n = 0; n < sim.board.width && !blocked(preview(false), dx, 0); n++) tap(key);
          break;
        }
        if (sub > 0.8) commit();
        press("keydown", key, sub);
        let held = 0;
        do {
          commit();
          if (locks.length > 0) return `the piece locked while ${input} was held`;
          if (++held > 60) return `${input} did not reach the wall`;
        } while (!blocked(sim, dx, 0));
        press("keyup", key, 0);
        sub = 0;
        break;
      }
      case "sonic_drop": {
        if (last) {
          // hard drop is off: soft drop stays down until lock delay locks the piece, released right after
          if (sub > 0.8) commit();
          press("keydown", key, sub);
          let held = 0;
          while (locks.length === 0) {
            commit();
            if (++held > maxFrames) return "the piece did not lock";
          }
          press("keyup", key, 0);
          commit();
          break;
        }
        let steps = 0;
        while (!blocked(preview(), 0, -1)) {
          tap(key);
          if (++steps > 200) return "sonic drop did not reach the floor";
        }
        // the next input acts on the piece where it stands at the end of this frame
        commit();
        if (locks.length > 0) return "the piece locked during the sonic drop";
        break;
      }
      case "hard_drop":
        tap(key);
        commit();
        break;
      default:
        tap(key);
    }
  }
  if (frameKeys.length > 0) commit();
  if (locks.length !== 1) return locks.length === 0 ? "the keys do not lock the piece" : "more than one lock";
  return { keys, lockFrame: locks[0].frame, cells: locks[0].cells, expected, late };
}

/** Plays `plan` alone on a fresh copy of `engine`: no lock before its lock frame, the lock in `intended`, every key
 *  released by the frame after the lock. Null when it holds, else why not. */
export function checkPlan(engine: any, plan: Plan, intended: Cell[]): string | null {
  const sim = copyEngine(engine);
  const locks = watchLocks(sim);
  const byFrame = new Map<number, KeyEvent[]>();
  const down = new Set<string>();
  for (const k of plan.keys) {
    if (k.frame < sim.frame) return `a key before the current frame (${k.frame})`;
    if (!(k.data.subframe >= 0 && k.data.subframe < 1)) return `subframe ${k.data.subframe} out of range`;
    byFrame.set(k.frame, [...(byFrame.get(k.frame) ?? []), k]);
    if (k.type === "keydown") down.add(k.data.key);
    else down.delete(k.data.key);
  }
  if (down.size > 0) return `keys left down: ${[...down].join(", ")}`;
  const lastKey = plan.keys.length ? plan.keys[plan.keys.length - 1].frame : sim.frame;
  if (lastKey > plan.lockFrame + 1) return "a key after the lock";
  // a lock by lock delay is recorded with the next frame's number (`tick` counts the frame before the piece falls)
  while (sim.frame <= plan.lockFrame && locks.length === 0) sim.tick(byFrame.get(sim.frame) ?? []);
  if (locks.length !== 1) return locks.length === 0 ? "no lock" : "more than one lock";
  if (locks[0].frame !== plan.lockFrame) return `locked at frame ${locks[0].frame}, not ${plan.lockFrame}`;
  if (!sameCells(locks[0].cells, intended)) return "locked in other cells";
  return null;
}

/** Absolute frames for the inputs of a suggestion. `keyTimes`: ms after the last lock, one per input, as the training
 *  levels give them. The standard levels give none: evenly spaced keys that end at the piece's time, a tenth of it
 *  (3..6 frames) apart. Moved later as a whole when the first is already past. */
export function inputFrames(
  lastLock: number,
  now: number,
  count: number,
  timeFrames: number,
  keyTimes?: number[]
): { frames: number[]; late: number } {
  let rel: number[];
  if (keyTimes && keyTimes.length === count) {
    rel = keyTimes.map((ms) => Math.round(ms * 0.06));
  } else {
    const gap = Math.min(6, Math.max(3, Math.round(timeFrames / 10)));
    rel = Array.from({ length: count }, (_, i) => Math.max(0, timeFrames - (count - 1 - i) * gap));
  }
  const abs = rel.map((r) => lastLock + r);
  const late = count ? Math.max(0, now - abs[0]) : 0;
  return { frames: abs.map((f) => f + late), late };
}

/** Plain drops from where the piece is now: a rotation, taps to a column, the drop; every one that the copy
 *  confirms, nearest to `intended` first. */
export function plainDrops(engine: any, intended: Cell[], hardDrop: boolean): (Plan & { inputs: Input[] })[] {
  const now = engine.frame;
  const drop: Input = hardDrop ? "hard_drop" : "sonic_drop";
  const rotations: Input[][] = [[], ["cw"], ["flip"], ["ccw"]];
  const out: { plan: Plan & { inputs: Input[] }; d: number }[] = [];
  const width = engine.board.width;
  for (const rot of rotations) {
    for (let dx = -width; dx <= width; dx++) {
      const shifts: Input[] = Array(Math.abs(dx)).fill(dx < 0 ? "left" : "right");
      const inputs = [...rot, ...shifts, drop];
      const plan = planKeys(engine, inputs, inputs.map(() => now));
      if (typeof plan === "string") continue;
      if (checkPlan(engine, plan, plan.cells) !== null) continue;
      if (out.some((o) => sameCells(o.plan.cells, plan.cells))) continue;
      out.push({ plan: { ...plan, inputs }, d: cellDistance(plan.cells, intended) });
    }
  }
  return out.sort((a, b) => a.d - b.d).map((o) => o.plan);
}

function cellDistance(a: Cell[], b: Cell[]): number {
  const s = (c: Cell[]) => [...c].sort((p, q) => p[1] - q[1] || p[0] - q[0]);
  const [x, y] = [s(a), s(b)];
  let d = 0;
  for (let i = 0; i < Math.min(x.length, y.length); i++) d += Math.abs(x[i][0] - y[i][0]) + Math.abs(x[i][1] - y[i][1]);
  return d;
}
