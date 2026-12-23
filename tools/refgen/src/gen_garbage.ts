import { E } from "./ref";
import { Rand, clone, gqRec } from "./util";

const SEQUENCES = 48;
const MAX = Number.MAX_SAFE_INTEGER;

function randomOptions(rand: Rand, i: number) {
  const holeSize = rand.pick([1, 1, 1, 2, 3]);
  return {
    cap: {
      value: 8,
      marginTime: 0,
      increase: 0,
      absolute: rand.pick([0, 0, 12, 30]),
      max: rand.pick([40, 40, 6])
    },
    messiness: {
      change: rand.pick([0, 0.25, 0.5, 1, 1]),
      within: rand.pick([0, 0, 0.25, 0.5, 1]),
      nosame: rand.chance(0.5),
      timeout: rand.pick([0, 0, 0, 60]),
      center: rand.chance(0.25)
    },
    garbage: { speed: rand.pick([20, 20, 10, 0]), holeSize },
    multiplier: { value: 1, increase: 0, marginTime: 0 },
    bombs: false,
    seed: rand.pick([1, 2, 12345, 2147483646, 987654321]) + i,
    boardWidth: rand.pick([10, 10, 10, 4, 12]),
    rounding: rand.pick(["down", "rng"]),
    openerPhase: rand.pick([0, 14]),
    specialBonus: false
  };
}

export function genGarbageQueue() {
  const rand = new Rand(0x9a7b);
  const sequences: any[] = [];
  let totalCalls = 0;
  for (let s = 0; s < SEQUENCES; s++) {
    const options = randomOptions(rand, s);
    const gq = new E.GarbageQueue(clone(options));
    let frame = 0;
    let cid = 1;
    const calls: any[] = [];
    const n = rand.range(60, 120);
    for (let k = 0; k < n; k++) {
      frame += rand.pick([0, 0, 1, 5, 10, 20, 30]);
      const r = rand.next();
      let call: any;
      if (r < 0.3) {
        const items: any[] = [];
        for (let j = rand.range(1, 3); j > 0; j--) {
          const confirmed = rand.chance(0.5);
          items.push({
            frame: confirmed ? frame : MAX - options.garbage.speed,
            amount: rand.chance(0.1) ? 0 : rand.range(1, 10),
            size: options.garbage.holeSize,
            cid: cid++,
            gameid: rand.pick([1, 2]),
            confirmed
          });
        }
        gq.receive(...clone(items));
        call = { op: "receive", args: items, out: null };
      } else if (r < 0.45) {
        const id = rand.chance(0.9) ? rand.range(Math.max(1, cid - 6), cid) : 9999;
        const gameid = rand.pick([1, 2]);
        call = { op: "confirm", args: [id, gameid, frame], out: gq.confirm(id, gameid, frame) };
      } else if (r < 0.65) {
        const amount = rand.range(1, 10);
        const pieces = rand.range(0, 30);
        const legacy = rand.chance(0.2);
        const [send, cancelled] = gq.cancel(amount, pieces, { openerPhase: legacy });
        call = {
          op: "cancel",
          args: [amount, pieces, legacy],
          out: [send, cancelled.map((c: any) => [c.cid, c.gameid, c.amount, c.size, c.frame, c.confirmed])]
        };
      } else if (r < 0.9) {
        const cap = rand.pick([8, 8, 4, 12, 8.4, 40]);
        const hard = rand.chance(0.8);
        const out = gq.tank(frame, cap, hard);
        call = {
          op: "tank",
          args: [frame, cap, hard],
          out: out.map((g: any) => [g.id, g.column, g.amount, g.size, g.frame])
        };
      } else {
        const amount = rand.pick([0, 1, 2.5, 3.3, 4.75, 1.2999999999999998, 7, 0.1]);
        call = { op: "round", args: [amount], out: gq.round(amount) };
      }
      call.state = gqRec(gq);
      calls.push(call);
    }
    totalCalls += calls.length;
    sequences.push({ options, calls });
  }
  return {
    data: {
      meta: {
        note:
          "Each sequence: new GarbageQueue(options) then calls in order. receive(...args); confirm(cid, gameid, frame) -> bool; cancel(amount, pieceCount, {openerPhase: legacyFlag}) -> [send, cancelled[[cid,gameid,amount,size,frame,confirmed]]]; tank(frame, cap, hard) -> [[id(cid),column,amount,size,frame]]; round(amount) -> int. state after each call: q=[[cid,gameid,amount,size,frame,confirmed]], seed=rng internal value, lastColumn, changed=hasChangedColumn, sent, received=lastReceivedCount. options.cap.absolute 0 means unlimited (MAX_SAFE_INTEGER).",
        sequences: SEQUENCES,
        calls: totalCalls
      },
      sequences
    },
    summary: `${SEQUENCES} sequences, ${totalCalls} calls`
  };
}
