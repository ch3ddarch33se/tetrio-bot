// Garbage enters in the order it arrived (src/garbage.ts), also when the confirms came in another order.
import { expect, test } from "bun:test";
import { GarbageQueue } from "@haelp/teto/src/engine/garbage/index.ts";
import { fixGarbageOrder } from "../src/garbage";

const params = {
  cap: { value: 8, marginTime: 0, increase: 0, absolute: 0, max: 40 },
  messiness: { change: 1, within: 0, nosame: false, timeout: 0, center: false },
  garbage: { speed: 20, holeSize: 1 },
  multiplier: { value: 1, increase: 0, marginTime: 0 },
  bombs: false,
  seed: 7,
  boardWidth: 10,
  rounding: "down" as const,
  openerPhase: 0,
  specialBonus: false
};

function tankOrder() {
  const q = new GarbageQueue(params);
  const waiting = Number.MAX_SAFE_INTEGER - 20; // an interaction not confirmed yet (engine/index.ts)
  q.receive({ frame: waiting, amount: 2, size: 1, cid: 1, gameid: 2, confirmed: false });
  q.receive({ frame: waiting, amount: 2, size: 1, cid: 2, gameid: 2, confirmed: false });
  q.receive({ frame: waiting, amount: 2, size: 1, cid: 3, gameid: 2, confirmed: false });
  q.confirm(3, 2, 10); // the third attack's confirm came first
  q.confirm(1, 2, 30);
  return q.tank(100, 8, false).map((g) => g.id);
}

test("ready garbage in arrival order, garbage not confirmed waits", () => {
  // the library as published takes confirm order (unless src/room.ts, loaded by another test file, fixed it already)
  if (!(GarbageQueue.prototype as any).__arrivalOrder) expect(tankOrder()).toEqual([3, 3, 1, 1]);
  fixGarbageOrder(GarbageQueue);
  expect(tankOrder()).toEqual([1, 1, 3, 3]);
});
