// Garbage enters in the order it arrived, also when the confirms came in another order, and every part of an attack
// counts as sent (src/garbage.ts).
import "./compiler";
import { expect, test } from "bun:test";
import { GarbageQueue } from "@haelp/teto/src/engine/garbage/index.ts";
import { Engine } from "@haelp/teto/engine";
import { Game } from "@haelp/teto/classes";
import { fixGarbageOrder, fixSentCount } from "../src/garbage";
import { HANDLING } from "../src/keys";
import { readyOptions, roomOptions } from "./options";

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

test("the opener phase compares with every part of an attack sent", () => {
  fixSentCount(Engine);
  const player = { seed: 5, gameid: 1, username: "b", handling: { ...HANDLING } };
  const e: any = Game.createEngine(readyOptions(roomOptions("tetra league"), player), 1, [{ gameid: 2 }] as any);
  // the bottom rows as given ("x" full), an O dropped from the spawn
  const drop = (...rows: string[]) => {
    rows.forEach((r, y) => {
      e.board.state[y] = [...r].map((c) => (c === "x" ? { mino: "z", connections: 0 } : null));
    });
    e.initiatePiece("o");
    const key = (type: string, subframe: number) => ({ type, frame: e.frame, data: { key: "hardDrop", subframe } });
    e.tick([key("keydown", 0), key("keyup", 0.1)]);
  };
  drop("xxxx..xxxx", "xxxx..xxxx"); // a double and an all clear: two parts
  const sent = e.stats.garbage.sent;
  expect(sent).toBeGreaterThan(5);
  // fewer lines wait than were sent: the next clear cancels its own lines only (twice as many if only the first
  // part had counted)
  e.receiveGarbage({ frame: e.frame, amount: 4, size: 1, cid: 1, gameid: 2, confirmed: true });
  drop("xxxx..xxxx", "xxxx..xxxx", "xxx...xxxx");
  const lines = e.stats.garbage.attack - sent;
  expect(lines).toBeGreaterThan(0);
  expect(4 - e.garbageQueue.queue[0].amount).toBe(lines);
});
