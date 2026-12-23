import { landingHeight, score } from "./gen_games";
import { Rand, baseParams, fallRec, lockRec, makeEngine, mergeDeep } from "./util";

const FRAMES = 1600;

const HANDLINGS = [
  { das: 10, arr: 2, sdf: 6, dcd: 1, cancel: false, safelock: false, may20g: true, irs: "off", ihs: "off" },
  { das: 8, arr: 0, sdf: 41, dcd: 0, cancel: true, safelock: true, may20g: true, irs: "off", ihs: "off" },
  { das: 6, arr: 1, sdf: 20, dcd: 2, cancel: false, safelock: false, may20g: false, irs: "off", ihs: "off" },
  { das: 12, arr: 3, sdf: 2, dcd: 5, cancel: true, safelock: true, may20g: true, irs: "tap", ihs: "tap" },
  { das: 4.5, arr: 0.5, sdf: 41, dcd: 1.5, cancel: false, safelock: false, may20g: true, irs: "off", ihs: "off" },
  { das: 7, arr: 0, sdf: 10, dcd: 3, cancel: true, safelock: false, may20g: false, irs: "off", ihs: "off" }
];

const GRAVITIES = [
  { name: "g0.02", over: { gravity: { value: 0.02, increase: 0, marginTime: 0 } } },
  { name: "g1", over: { gravity: { value: 1, increase: 0, marginTime: 0 } } },
  { name: "g22_may20G", over: { gravity: { value: 22, increase: 0, marginTime: 0 }, misc: { movement: { may20G: true } } } },
  { name: "g0.5_ramp_no20G", over: { gravity: { value: 0.5, increase: 0.4, marginTime: 120 }, misc: { movement: { may20G: false } } } }
];

type Ev = { type: string; key: string; subframe: number; hoisted?: boolean };

function plan(sim: any, snap: any, rand: Rand) {
  // choose a target (rotation, x) with the games planner's one-ply evaluation on the direct API
  const width = sim.board.width;
  let best: any = null;
  const before = { b2b: snap.stats.b2b };
  for (const rot of [null, "rotateCW", "rotateCCW", "rotate180"]) {
    for (let dx = -width; dx <= width; dx++) {
      sim.fromSnapshot(snap);
      if (rot && !sim[rot]()) continue;
      let ok = true;
      for (let i = 0; i < Math.abs(dx) && ok; i++) ok = dx < 0 ? sim.moveLeft() : sim.moveRight();
      if (!ok) continue;
      const x = sim.falling.location[0];
      const r = sim.falling.rotation;
      const landing = landingHeight(sim);
      const res = sim.hardDrop();
      const sc = score(sim, res, before, width, landing, rand);
      if (!best || sc > best.sc) best = { sc, rot, x, r };
    }
  }
  return best ?? { rot: null, x: sim.falling.location[0], r: sim.falling.rotation };
}

function runTrace(idx: number, salt: number) {
  const hIdx = idx % HANDLINGS.length;
  const gIdx = Math.floor(idx / HANDLINGS.length) % GRAVITIES.length;
  const seed = 500 + idx;
  let params = mergeDeep(baseParams(seed), { handling: HANDLINGS[hIdx], ...GRAVITIES[gIdx].over });
  const withIGE = idx % 3 === 0;
  if (idx === 20) params = mergeDeep(params, { misc: { movement: { infinite: true } } });
  if (idx === 7) params = mergeDeep(params, { misc: { movement: { lockResets: 6, lockTime: 18 } } });
  if (idx === 22) params = mergeDeep(params, { misc: { allowed: { hold: false, spin180: false } } });
  if (idx === 23) params = mergeDeep(params, { misc: { allowed: { hardDrop: false } } });
  const main = makeEngine(params);
  const sim = makeEngine(params);
  const rand = new Rand(seed * 31 + salt * 977);
  const locks: any[] = [];
  main.events.on("falling.lock", (res: any) => {
    const r = lockRec(main, res);
    (r as any).pieceTime = res.pieceTime;
    (r as any).keys = res.keysPresses;
    locks.push(r);
  });

  const frames: any[] = [];
  const held = new Set<string>();
  let pendingUp: { key: string; at: number }[] = [];
  let cur: any = null; // controller state for the current piece
  let lastFalling: any = null;
  let iid = 1;
  const unconfirmed: number[] = [];
  let topout = false;
  const canHardDrop = params.misc.allowed.hardDrop;

  for (let f = 0; f < FRAMES && !topout; f++) {
    const evs: Ev[] = [];
    const press = (key: string, hoisted = false) => {
      evs.push({ type: "keydown", key, subframe: 0, ...(hoisted ? { hoisted: true } : {}) });
      held.add(key);
    };
    const release = (key: string) => {
      if (!held.has(key)) return;
      evs.push({ type: "keyup", key, subframe: 0 });
      held.delete(key);
    };
    const tap = (key: string, frames = rand.pick([0, 0, 1, 2])) => {
      if (held.has(key)) return;
      press(key);
      if (frames === 0) release(key);
      else pendingUp.push({ key, at: f + frames });
    };

    // scheduled key releases
    const due = pendingUp.filter((p) => p.at <= f);
    pendingUp = pendingUp.filter((p) => p.at > f);
    for (const p of due) release(p.key);

    if (main.falling !== lastFalling) {
      lastFalling = main.falling;
      const snap = main.snapshot();
      const t = plan(sim, snap, rand);
      cur = { t, wait: rand.range(0, 5), rotTries: 0, age: 0, stuck: 0, lastX: main.falling.location[0], drop: rand.next(), sdFrames: 0 };
      if (params.misc.allowed.hold && rand.chance(0.05)) cur.hold = true;
    }
    cur.age++;
    const fx = main.falling.location[0];
    if (cur.wait > 0) cur.wait--;
    else if (cur.hold) {
      tap("hold");
      cur.hold = false;
    } else if (main.falling.rotation !== cur.t.r && cur.rotTries < 4) {
      const d = (cur.t.r - main.falling.rotation + 4) % 4;
      const key = d === 1 ? "rotateCW" : d === 3 ? "rotateCCW" : params.misc.allowed.spin180 ? "rotate180" : "rotateCW";
      if (!held.has(key)) {
        tap(key);
        cur.rotTries++;
      }
    } else if (fx !== cur.t.x && cur.age < 120) {
      const dir = cur.t.x < fx ? "moveLeft" : "moveRight";
      const opp = dir === "moveLeft" ? "moveRight" : "moveLeft";
      const dist = Math.abs(cur.t.x - fx);
      if (held.has(opp)) release(opp);
      if (held.has(dir) && dist <= 1 && params.handling.arr > 0) release(dir);
      else if (!held.has(dir)) {
        if (dist >= 3 && rand.chance(0.7)) press(dir, rand.chance(0.05));
        else tap(dir, rand.pick([0, 0, 1]));
      }
      if (rand.chance(0.02)) tap(opp, 0);
      cur.stuck = fx === cur.lastX ? cur.stuck + 1 : 0;
      if (cur.stuck > 30) cur.t.x = fx;
    } else {
      for (const k of ["moveLeft", "moveRight"]) release(k);
      if (cur.drop < 0.65 || cur.age > 150) {
        if (canHardDrop) tap("hardDrop", 0);
        else if (!held.has("softDrop")) press("softDrop");
      } else if (cur.drop < 0.9) {
        if (!held.has("softDrop")) press("softDrop");
        cur.sdFrames++;
        if (cur.sdFrames > 6 + Math.floor(cur.drop * 30)) {
          release("softDrop");
          if (canHardDrop) tap("hardDrop", 0);
        }
      } else {
        // let gravity / lock delay do the work, with occasional extra rotation
        if (!held.has("softDrop")) press("softDrop");
        if (rand.chance(0.05)) tap(rand.pick(["rotateCW", "rotateCCW"]));
        if (cur.age > 90 && canHardDrop) tap("hardDrop", 0);
      }
    }
    cur.lastX = fx;
    if (rand.chance(0.004)) tap(rand.pick(["rotateCW", "rotateCCW", "rotate180"]));

    // assign increasing subframes
    const n = evs.length;
    if (n) {
      const slots = Array.from({ length: 10 }, (_, i) => i).sort(() => 0);
      const chosen: number[] = [];
      while (chosen.length < Math.min(n, 10)) {
        const s = rand.int(10);
        if (!chosen.includes(s)) chosen.push(s);
      }
      chosen.sort((a, b) => a - b);
      void slots;
      for (let i = 0; i < n; i++) evs[i].subframe = chosen[Math.min(i, chosen.length - 1)] / 10;
    }

    const replay: any[] = evs.map((e) => ({
      frame: main.frame,
      type: e.type,
      data: { key: e.key, subframe: e.subframe, ...(e.hoisted ? { hoisted: true } : {}) }
    }));
    if (withIGE) {
      if (rand.chance(0.005 * 0.7 ** salt)) {
        const amt = rand.pick([1, 1, 2, 2, 3, 4]);
        const id = iid++;
        replay.push({
          frame: main.frame,
          type: "ige",
          data: {
            id,
            frame: main.frame,
            type: "interaction",
            data: { type: "garbage", frame: main.frame, gameid: 2, iid: id, cid: id, ackiid: 0, amt, x: 0, y: 0, size: 1 }
          }
        });
        unconfirmed.push(id);
      }
      if (unconfirmed.length && rand.chance(0.05)) {
        const id = unconfirmed.shift()!;
        replay.push({
          frame: main.frame,
          type: "ige",
          data: { id: 1000 + id, frame: main.frame, type: "interaction_confirm", data: { type: "garbage", frame: main.frame, gameid: 2, iid: id, cid: id, ackiid: 0, amt: 0, x: 0, y: 0, size: 1 } }
        });
      }
    }

    const nLocks = locks.length;
    main.tick(replay);
    const fl = main.falling;
    const rec: any = { fall: [fl.symbol, fl.location[0], fl.location[1], fl.rotation, fl.locking, fl.lockResets] };
    if (replay.length) rec.ev = replay;
    if (locks.length > nLocks) {
      rec.locks = locks.slice(nLocks);
      if (rec.locks.some((l: any) => l.topout)) topout = true;
    }
    frames.push(rec);
  }
  return {
    name: `rt${idx}_${GRAVITIES[gIdx].name}_h${hIdx}`,
    seed,
    plannerSalt: salt,
    params,
    initial: null as any,
    frames,
    topout,
    pieces: main.stats.pieces
  };
}

export function genRealtime() {
  const traces: any[] = [];
  for (let i = 0; i < 24; i++) {
    let t = runTrace(i, 0);
    for (let s = 1; s < 16 && t.topout && t.frames.length < 1500; s++) {
      const u = runTrace(i, s);
      if (u.frames.length > t.frames.length) t = u;
    }
    const e = makeEngine(t.params);
    t.initial = { falling: fallRec(e.falling), y: e.falling.location[1], next: Array.from(e.queue as any[]).slice(0, 7) };
    traces.push(t);
  }
  const out: any[] = [];
  for (let k = 0; k < 4; k++) {
    const part = traces.slice(k * 6, k * 6 + 6);
    const nLocks = part.reduce((a, t) => a + t.frames.reduce((b: number, fr: any) => b + (fr.locks?.length ?? 0), 0), 0);
    out.push({
      file: `realtime_${k + 1}.json`,
      data: {
        meta: {
          note: "See tools/refgen/src/main.ts (realtime_*.json). For trace frames[i]: engine.tick(frames[i].ev ?? []) is called on a fresh Engine(params); fall = [symbol, x, raw y, rotation, locking, lockResets] after that tick; locks = falling.lock events fired during that tick.",
          traces: part.length
        },
        traces: part
      },
      summary: `${part.length} traces, ${part.reduce((a, t) => a + t.frames.length, 0)} frames, ${nLocks} locks, topouts ${part.filter((t) => t.topout).length}, min frames ${Math.min(...part.map((t) => t.frames.length))}`
    });
  }
  return out;
}
