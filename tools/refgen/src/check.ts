// Loads every golden file back, sanity-checks counts and replays the recorded
// inputs on fresh reference engines, asserting that every recorded output matches.
import fs from "node:fs";
import path from "node:path";

import { E } from "./ref";
import { OUT_DIR, decodeBoard, fallRec, gqRec, lockRec, makeEngine, baseParams, statsRec, encodeBoard } from "./util";

const load = (f: string) => JSON.parse(fs.readFileSync(path.join(OUT_DIR, f), "utf8"));
const eq = (a: any, b: any, what: string) => {
  const x = JSON.stringify(a);
  const y = JSON.stringify(b);
  if (x !== y) throw new Error(`${what}: mismatch\n  got      ${x.slice(0, 400)}\n  expected ${y.slice(0, 400)}`);
};
const lines: string[] = [];
const ok = (s: string) => lines.push(s);

// A. data
{
  const d = load("data.json");
  eq(Object.keys(d.kicktables).sort(), ["ARS", "ASC", "NRS", "SRS", "SRS+", "SRS-X", "TETRA-X", "none"], "kicktables");
  eq(Object.keys(d.tetrominoes).length, 7, "tetrominoes");
  ok(`data.json: 8 kick tables, 7 tetrominoes`);
}

// B. rotations
{
  const d = load("rotations.json");
  let n = 0;
  for (const g of d.groups) {
    const eng = makeEngine({ ...baseParams(1), kickTable: g.kickset });
    for (const c of g.cases) {
      for (const mode of d.meta.spinModes) {
        eng.gameOptions.spinBonuses = mode;
        eng.board.state = decodeBoard(c.board, 10, 40);
        const f = new E.Tetromino({ symbol: c.p, initialRotation: c.r, boardHeight: 20, boardWidth: 10 });
        f.location = [c.x, c.y];
        f.totalRotations = c.tr;
        eng.falling = f;
        eng.lastSpin = null;
        eng.state = 0;
        const r = c.d === "cw" ? eng.rotateCW() : c.d === "ccw" ? eng.rotateCCW() : eng.rotate180();
        eq([!!r, f.location[0], f.location[1], f.rotation, eng.lastSpin], [c.ok, c.nx, c.ny, c.nr, c.ls[mode]], `rotation case ${n}`);
      }
      n++;
    }
  }
  eq(n, d.meta.cases, "rotation count");
  ok(`rotations.json: ${n} cases replayed`);
}

// C. spins
{
  const d = load("spins.json");
  for (const c of d.cases)
    for (const mode of d.meta.modes) {
      const p = baseParams(7);
      p.kickTable = c.kickTable;
      p.options.spinBonuses = mode;
      const e = makeEngine(p);
      e.board.state = decodeBoard(c.board, 10, 40);
      const f = new E.Tetromino({ symbol: c.piece, initialRotation: c.start[3], boardHeight: 20, boardWidth: 10 });
      f.location = [c.start[1], c.start[2]];
      e.falling = f;
      e.lastSpin = null;
      e.state = 0;
      const ls: any[] = [];
      let res: any;
      for (const op of c.inputs) {
        if (op === "hardDrop") res = e.hardDrop();
        else {
          e[op]();
          ls.push(e.lastSpin);
        }
      }
      const m = c.modes[mode];
      eq([ls, res.lines, res.spin, res.rawGarbage, res.garbage, statsRec(e.stats), encodeBoard(e.board.state)], [m.lastSpin, m.lines, m.spin, m.raw, m.sent, m.stats, m.board], `spin ${c.name}/${mode}`);
    }
  ok(`spins.json: ${d.cases.length} cases x ${d.meta.modes.length} modes replayed`);
}

// D. games
for (const file of fs.readdirSync(OUT_DIR).filter((f) => f.startsWith("games_")).sort()) {
  const d = load(file);
  let pieces = 0;
  let nOps = 0;
  for (const g of d.games) {
    const e = makeEngine(g.params);
    eq({ falling: fallRec(e.falling), next: Array.from(e.queue as any[]).slice(0, 7) }, g.initial, `${g.name} initial`);
    for (const o of g.ops) {
      nOps++;
      switch (o.op) {
        case "receive":
          e.receiveGarbage({ frame: o.frame, amount: o.amount, size: o.size, cid: o.cid, gameid: o.gameid, confirmed: o.confirmed });
          break;
        case "confirm":
          eq(e.garbageQueue.confirm(o.cid, o.gameid, o.frame), o.ok, `${g.name} confirm`);
          break;
        case "advance":
          for (let i = 0; i < o.n; i++) {
            e.frame++;
            e.dynamic.gravity.tick();
            e.dynamic.garbageMultiplier.tick();
            e.dynamic.garbageCap.tick();
          }
          break;
        case "hardDrop": {
          const res = e.hardDrop();
          eq(lockRec(e, res), o.lock, `${file} ${g.name}/${g.seed} piece ${pieces}`);
          pieces++;
          break;
        }
        default: {
          const r = !!e[o.op]();
          eq([r, fallRec(e.falling), e.lastSpin], [o.ok, o.falling, o.lastSpin], `${g.name} op ${o.op}`);
        }
      }
    }
    if (!g.topout && g.pieces < 300) throw new Error(`${g.name}: only ${g.pieces} pieces`);
  }
  ok(`${file}: ${d.games.length} games, ${pieces} pieces, ${nOps} ops replayed`);
}

// E. bags
{
  const d = load("bags.json");
  for (const b of d.bags) {
    const q = new E.Queue({ seed: b.seed, type: b.type, minLength: 1 });
    let s = "";
    for (let i = 0; i < 140; i++) s += q.shift();
    eq(s, b.pieces, `bag ${b.type}/${b.seed}`);
  }
  ok(`bags.json: ${d.bags.length} bag sequences, ${d.rng.length} rng seeds`);
}

// F. garbage queue
{
  const d = load("garbage_queue.json");
  let calls = 0;
  for (const s of d.sequences) {
    const gq = new E.GarbageQueue(JSON.parse(JSON.stringify(s.options)));
    for (const c of s.calls) {
      calls++;
      let out: any = null;
      if (c.op === "receive") gq.receive(...JSON.parse(JSON.stringify(c.args)));
      else if (c.op === "confirm") out = gq.confirm(...c.args);
      else if (c.op === "cancel") {
        const [send, cancelled] = gq.cancel(c.args[0], c.args[1], { openerPhase: c.args[2] });
        out = [send, cancelled.map((x: any) => [x.cid, x.gameid, x.amount, x.size, x.frame, x.confirmed])];
      } else if (c.op === "tank") out = gq.tank(...c.args).map((g: any) => [g.id, g.column, g.amount, g.size, g.frame]);
      else out = gq.round(c.args[0]);
      eq([out, gqRec(gq)], [c.out, c.state], `garbage call ${calls}`);
    }
  }
  eq(calls, d.meta.calls, "garbage call count");
  ok(`garbage_queue.json: ${d.sequences.length} sequences, ${calls} calls replayed`);
}

// G. damage (spot check 20000 random full-grid points)
{
  const d = load("damage_calc.json");
  const m = d.meta;
  let seed = 12345;
  const rnd = (n: number) => ((seed = (seed * 1103515245 + 12345) % 2147483648), seed % n);
  for (let i = 0; i < 20000; i++) {
    const ci = rnd(2), ti = rnd(4), li = rnd(8), si = rnd(3), b = rnd(41), c = rnd(31);
    const target = m.fullGrid.garbageTargetBonus[rnd(4)], en = rnd(8), piece = m.fullGrid.piece[rnd(2)], sb = m.fullGrid.spinBonuses[rnd(2)];
    const r = E.garbageCalcV2(
      { lines: m.dims.lines[li], spin: m.dims.spin[si], piece, b2b: b, combo: c, enemies: en },
      { spinBonuses: sb, comboTable: m.dims.comboTable[ti], garbageTargetBonus: target, b2b: { chaining: m.dims.chaining[ci], charging: false } }
    );
    const core = piece !== "t" && sb === "handheld" && si > 0 ? d.handheldNonT[ci][ti][li][si - 1][b][c] : d.core[ci][ti][li][si][b][c];
    const active = m.dims.lines[li] > 0 && target !== "none";
    const g = active && target === "normal" ? core + m.targetBonusByEnemies[en] : core;
    const bonus = active && target !== "normal" ? m.targetBonusByEnemies[en] : 0;
    eq([r.garbage, r.bonus], [g, bonus], `damage point ${i}`);
  }
  ok(`damage_calc.json: ${m.fullGrid.evaluated} grid points (20000 spot-checked)`);
}

// H. realtime
for (const file of fs.readdirSync(OUT_DIR).filter((f) => f.startsWith("realtime_")).sort()) {
  const d = load(file);
  let frames = 0;
  let locks = 0;
  for (const t of d.traces) {
    const e = makeEngine(t.params);
    const got: any[] = [];
    e.events.on("falling.lock", (res: any) => {
      const r: any = lockRec(e, res);
      r.pieceTime = res.pieceTime;
      r.keys = res.keysPresses;
      got.push(r);
    });
    for (const [i, fr] of t.frames.entries()) {
      const n = got.length;
      e.tick(JSON.parse(JSON.stringify(fr.ev ?? [])));
      const fl = e.falling;
      eq([fl.symbol, fl.location[0], fl.location[1], fl.rotation, fl.locking, fl.lockResets], fr.fall, `${t.name} frame ${i}`);
      eq(got.slice(n), fr.locks ?? [], `${t.name} frame ${i} locks`);
      locks += got.length - n;
      frames++;
    }
    if (t.frames.length < 1500) throw new Error(`${t.name}: only ${t.frames.length} frames`);
  }
  ok(`${file}: ${d.traces.length} traces, ${frames} frames, ${locks} locks replayed`);
}

for (const f of fs.readdirSync(OUT_DIR).sort()) {
  const size = fs.statSync(path.join(OUT_DIR, f)).size;
  if (size > 4.2 * 1024 * 1024) throw new Error(`${f} is ${size} bytes`);
}
console.log(lines.join("\n"));
console.log("check: OK");
