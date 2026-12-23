import { explore } from "./gen_spins";
import { Rand, baseParams, fallRec, lockRec, makeEngine, mergeDeep } from "./util";

const MAX = Number.MAX_SAFE_INTEGER;

type Cfg = {
  file: string;
  name: string;
  over: any;
  seeds: number[];
  pieces?: number;
  garbageRate?: number;
  /** keep the game even if it tops out early (no planner retries) */
  allowEarlyTopout?: boolean;
};

const BAG_SPINS: Record<string, string> = {
  "14-bag": "handheld",
  pairs: "stupid",
  "total mayhem": "none",
  classic: "T-spins",
  "7+1-bag": "all",
  "7+2-bag": "all+",
  "7+x-bag": "mini-only"
};

export const GAME_CONFIGS: Cfg[] = [
  { file: "league", name: "tl_s2", over: {}, seeds: [11, 12, 13], pieces: 420 },
  { file: "league", name: "tl_s2_low_garbage", over: {}, seeds: [14, 15], pieces: 420, garbageRate: 0.02 },
  {
    file: "league",
    name: "tl_s1",
    over: {
      options: { spinBonuses: "T-spins" },
      b2b: { chaining: true, charging: false },
      pc: { garbage: 10, b2b: 0 },
      garbage: { openerPhase: 0, specialBonus: false, messiness: { nosame: false } }
    },
    seeds: [21, 22]
  },
  {
    file: "scoring",
    name: "classic_guideline",
    over: {
      options: { comboTable: "classic guideline", spinBonuses: "T-spins+" },
      b2b: { chaining: true, charging: false },
      garbage: { openerPhase: 0 }
    },
    seeds: [31, 32]
  },
  {
    file: "scoring",
    name: "modern_guideline",
    over: {
      options: { comboTable: "modern guideline", spinBonuses: "all" },
      b2b: { chaining: false, charging: false },
      pc: { garbage: 10, b2b: 0 }
    },
    seeds: [41, 42]
  },
  {
    file: "scoring",
    name: "rng_rounding_x1.3",
    over: {
      options: { spinBonuses: "all+" },
      garbage: { rounding: "rng", multiplier: { value: 1.3, increase: 0, marginTime: 0 } }
    },
    seeds: [51, 52]
  },
  {
    file: "garbage",
    name: "messy_hole2",
    over: {
      options: { spinBonuses: "all-mini" },
      garbage: { messiness: { change: 0.25, within: 0.25, nosame: false }, garbage: { holeSize: 2 } }
    },
    seeds: [61, 62],
    garbageRate: 0.12
  },
  {
    file: "garbage",
    name: "messy_timeout_center_capramp",
    over: {
      options: { spinBonuses: "mini-only" },
      garbage: {
        messiness: { change: 0.5, within: 0.1, nosame: true, timeout: 120, center: true },
        cap: { value: 4, increase: 0.5, marginTime: 600, absolute: 20, max: 12 },
        multiplier: { value: 1, increase: 0.05, marginTime: 1200 }
      }
    },
    seeds: [71, 72],
    garbageRate: 0.12
  },
  {
    file: "garbage",
    name: "flood_topout",
    over: { garbage: { cap: { value: 10 } } },
    seeds: [81],
    garbageRate: 0.6,
    allowEarlyTopout: true
  },
  ...Object.keys(BAG_SPINS).map(
    (b, i): Cfg => ({
      file: i < 4 ? "bags_a" : "bags_b",
      name: `bag_${b.replace(/ /g, "_")}`,
      over: { queue: { type: b }, options: { spinBonuses: BAG_SPINS[b] } },
      seeds: [100 + 2 * i, 101 + 2 * i],
      pieces: 310
    })
  ),
  ...["SRS", "SRS-X", "TETRA-X"].map(
    (k, i): Cfg => ({ file: "kicks", name: `kick_${k}`, over: { kickTable: k }, seeds: [200 + 2 * i, 201 + 2 * i] })
  ),
  { file: "variants", name: "no180", over: { misc: { allowed: { spin180: false } } }, seeds: [301, 302] },
  { file: "variants", name: "nohold", over: { misc: { allowed: { hold: false } } }, seeds: [303, 304] },
  { file: "variants", name: "infinite_hold", over: { misc: { infiniteHold: true } }, seeds: [305, 306] },
  {
    file: "variants",
    name: "board4x26",
    over: { board: { width: 4, height: 26 }, garbage: { boardWidth: 4 } },
    seeds: [307, 308],
    garbageRate: 0.05
  },
  {
    file: "variants",
    name: "board12",
    over: { board: { width: 12 }, garbage: { boardWidth: 12 } },
    seeds: [309, 310]
  },
  {
    file: "variants",
    name: "gravity_ramp_20g",
    over: { gravity: { value: 15, increase: 0.5, marginTime: 0 } },
    seeds: [311]
  }
];

function boardFeatures(state: any[][], width: number) {
  const hs = new Array(width).fill(0);
  let holes = 0;
  for (let x = 0; x < width; x++) {
    let top = 0;
    for (let y = state.length - 1; y >= 0; y--)
      if (state[y][x] !== null) {
        top = y + 1;
        break;
      }
    hs[x] = top;
    for (let y = 0; y < top; y++) if (state[y][x] === null) holes++;
  }
  let bump = 0;
  for (let x = 0; x + 1 < width; x++) bump += Math.abs(hs[x] - hs[x + 1]);
  const agg = hs.reduce((a, b) => a + b, 0);
  return { hs, holes, bump, agg, max: Math.max(...hs), empty: agg === 0 };
}

function candidates(rand: Rand, width: number, allow180: boolean, allowHold: boolean): string[][] {
  const out: string[][] = [];
  const rots = [[], ["rotateCW"], ["rotateCCW"], allow180 ? ["rotate180"] : ["rotateCW", "rotateCW"]];
  const holds = [[], ["hold"]]; // with hold disabled, "hold" is a failing no-op (exercises allowed.hold=false)
  const reach = Math.ceil(width / 2) + 1;
  const base: string[][] = [];
  for (const h of holds)
    for (const r of rots) {
      for (let s = -reach; s <= reach; s++) {
        const mv = new Array(Math.abs(s)).fill(s < 0 ? "moveLeft" : "moveRight");
        base.push([...h, ...r, ...mv]);
      }
      base.push([...h, ...r, "dasLeft"]);
      base.push([...h, ...r, "dasRight"]);
      if (rand.chance(0.3)) base.push([...h, ...r, "dasLeft", "moveRight"]);
    }
  out.push(...base);
  const extra = ["rotateCW", "rotateCCW", "moveLeft", "moveRight", ...(allow180 ? ["rotate180"] : [])];
  for (let k = 0; k < 110; k++) {
    const seq = [...rand.pick(base), "softDrop"];
    for (let j = rand.range(1, 3); j > 0; j--) seq.push(rand.pick(extra));
    if (rand.chance(0.3)) seq.push("softDrop", rand.pick(extra));
    out.push(seq);
  }
  if (allowHold && rand.chance(0.3)) out.push(["hold", "hold", ...rand.pick(base)]);
  return out;
}

/** El-Tetris style evaluation plus attack-oriented bonuses (only needs to be "semi-sensible"). */
export function score(eng: any, res: any, before: any, width: number, landing: number, rand: Rand) {
  if (res.topout) return -1e9;
  const st = eng.board.state as any[][];
  const f = boardFeatures(st, width);
  const occ = (x: number, y: number) => x < 0 || x >= width || y < 0 || st[y][x] !== null;
  let rowT = 0;
  let colT = 0;
  let wells = 0;
  for (let y = 0; y < f.max; y++) for (let x = 0; x <= width; x++) if (occ(x - 1, y) !== occ(x, y)) rowT++;
  const wellCol = width >= 10 ? width - 1 : -1;
  let wellFill = 0;
  if (wellCol >= 0) for (let y = 0; y < f.max; y++) if (st[y][wellCol] && st[y][wellCol].mino !== "gb") wellFill++;
  for (let x = 0; x < width; x++) {
    for (let y = 0; y < f.max; y++) if (occ(x, y) !== occ(x, y + 1)) colT++;
    if (x === wellCol) continue;
    let depth = 0;
    for (let y = f.max - 1; y >= 0; y--) {
      if (!occ(x, y) && occ(x - 1, y) && occ(x + 1, y)) wells += ++depth;
      else depth = 0;
    }
  }
  const attack = res.rawGarbage.reduce((a: number, b: number) => a + b, 0);
  let s =
    0.5 * (-4.5 * landing + 3.4 * res.lines - 3.2 * rowT - 9.3 * colT - 7.9 * f.holes - 3.4 * wells);
  s += attack * 2.5 - 6 * wellFill;
  if (res.lines > 0) {
    if (res.spin !== "none") s += 8 + 3 * res.lines;
    else if (res.lines >= 4) s += 15;
    else if (f.max < 12 && width >= 10 && res.garbageCleared === 0) s -= 40 + 5 * Math.max(0, before.b2b);
  }
  if (f.empty) s += 60;
  if (eng.stats.b2b > before.b2b && eng.stats.b2b > 0) s += 2;
  if (eng.stats.combo > 0 && width < 10) s += eng.stats.combo * 0.5;
  if (f.max > 12) s -= 2 * (f.max - 12) ** 2;
  return s + rand.next() * 4;
}

export function landingHeight(eng: any): number {
  const f = eng.falling;
  const st = eng.board.state as any[][];
  const cells = f.absoluteBlocks as [number, number][];
  let d = 0;
  const ok = (dd: number) =>
    cells.every(([x, y]) => y - dd >= 0 && y - dd < st.length && x >= 0 && x < st[0].length && st[y - dd][x] === null);
  while (ok(d + 1)) d++;
  return cells.reduce((a, c) => a + c[1] - d, 0) / cells.length;
}

export function playGame(cfg: Cfg, seed: number, salt: number) {
  const params = mergeDeep(baseParams(seed), cfg.over);
  const width = params.board.width;
  const main = makeEngine(params);
  const sim = makeEngine(params);
  const initial = { falling: fallRec(main.falling), next: Array.from(main.queue as any[]).slice(0, 7) };
  const rand = new Rand(seed * 7919 + 17 + salt * 104729);
  const ops: any[] = [];
  const allow180 = params.misc.allowed.spin180;
  const allowHold = params.misc.allowed.hold;
  const target = cfg.pieces ?? 330;
  const rate = (cfg.garbageRate ?? 0.07) * 0.6 ** salt;
  let cid = 1;
  const unconfirmed: any[] = [];
  const tally = { spins: 0, spinLines: 0, quads: 0, pcs: 0, surges: 0, maxB2B: -1, maxCombo: -1, tanked: 0, cancelled: 0, failedOps: 0 };
  let topout = false;

  for (let piece = 0; piece < target && !topout; piece++) {
    // incoming garbage
    const fMax = boardFeatures(main.board.state, width).max;
    let p = piece < 14 ? 0.15 : rate;
    if (fMax > params.board.height * 0.55) p *= 0.25;
    if (rand.chance(p)) {
      for (let j = rand.chance(0.3) ? 2 : 1; j > 0; j--) {
        const g = {
          frame: MAX - params.garbage.garbage.speed,
          amount: piece < 14 ? rand.pick([1, 2, 3]) : rand.pick([1, 1, 1, 2, 2, 2, 3, 3, 4, 4, 5, 6, 8]),
          size: params.garbage.garbage.holeSize,
          cid: cid++,
          gameid: rand.pick([1, 2]),
          confirmed: false
        };
        main.receiveGarbage({ ...g });
        ops.push({ op: "receive", ...g });
        unconfirmed.push(g);
      }
    }
    while (unconfirmed.length && rand.chance(0.6)) {
      const g = unconfirmed.shift();
      const ok = main.garbageQueue.confirm(g.cid, g.gameid, main.frame);
      ops.push({ op: "confirm", cid: g.cid, gameid: g.gameid, frame: main.frame, ok });
    }
    const n = rand.range(8, 70);
    for (let i = 0; i < n; i++) {
      main.frame++;
      main.dynamic.gravity.tick();
      main.dynamic.garbageMultiplier.tick();
      main.dynamic.garbageCap.tick();
    }
    ops.push({ op: "advance", n });

    // plan
    const snap = main.snapshot();
    const before = { b2b: main.stats.b2b };
    let best: string[] = [];
    let bestScore = -Infinity;
    const cands = candidates(rand, width, allow180, allowHold);
    if (width === 10 && params.board.height === 20) {
      // add BFS-found grounded rotations (spin candidates) for the current piece
      sim.fromSnapshot(snap);
      const f0 = sim.falling;
      const board = sim.board.state;
      const found = explore(sim, board, f0.symbol, 6, { x: f0.location[0], y: f0.location[1], r: f0.rotation })
        .filter((c) => c.op.startsWith("rotate") && c.grounded && (allow180 || !c.path.includes("rotate180")));
      const seen = new Set<string>();
      for (const c of found) {
        const k = `${c.to.x}|${Math.floor(c.to.y)}|${c.to.r}|${c.op}`;
        if (seen.has(k)) continue;
        seen.add(k);
        cands.push(c.path);
      }
    }
    for (const seq of cands) {
      sim.fromSnapshot(snap);
      for (const op of seq) sim[op]();
      const landing = landingHeight(sim);
      const res = sim.hardDrop();
      const sc = score(sim, res, before, width, landing, rand);
      if (sc > bestScore) {
        bestScore = sc;
        best = seq;
      }
    }

    // execute on the pristine engine
    for (const op of best) {
      const ok = !!main[op]();
      if (!ok) tally.failedOps++;
      ops.push({ op, ok, falling: fallRec(main.falling), lastSpin: main.lastSpin });
    }
    const res = main.hardDrop();
    const rec = lockRec(main, res);
    ops.push({ op: "hardDrop", lock: rec });
    if (res.spin !== "none") tally.spins++;
    if (res.spin !== "none" && res.lines > 0) tally.spinLines++;
    if (res.lines >= 4) tally.quads++;
    if (res.lines > 0 && rec.board.length === 0) tally.pcs++;
    if (res.surge > 0) tally.surges++;
    if (rec.added) tally.tanked += rec.added.length;
    tally.cancelled += res.rawGarbage.reduce((a: number, b: number) => a + b, 0) - res.garbage.reduce((a: number, b: number) => a + b, 0);
    tally.maxB2B = Math.max(tally.maxB2B, main.stats.b2b);
    tally.maxCombo = Math.max(tally.maxCombo, main.stats.combo);
    topout = res.topout;
  }
  return {
    name: cfg.name,
    seed,
    plannerSalt: salt,
    params,
    initial,
    pieces: main.stats.pieces,
    topout,
    tally,
    ops
  };
}

export function genGames() {
  const files = new Map<string, any[]>();
  for (const cfg of GAME_CONFIGS)
    for (const seed of cfg.seeds) {
      let g = playGame(cfg, seed, 0);
      for (let salt = 1; salt < 8 && !cfg.allowEarlyTopout && g.topout && g.pieces < 300; salt++) {
        const h = playGame(cfg, seed, salt);
        if (h.pieces > g.pieces) g = h;
      }
      if (!files.has(cfg.file)) files.set(cfg.file, []);
      files.get(cfg.file)!.push(g);
    }
  const out: any[] = [];
  for (const [file, games] of files) {
    const t = (k: string) => games.reduce((a, g) => a + g.tally[k], 0);
    out.push({
      file: `games_${file}.json`,
      data: {
        meta: {
          note: "See tools/refgen/src/main.ts (games_*.json). Ops are applied in order to a fresh Engine(params).",
          games: games.length
        },
        games
      },
      summary: `${games.length} games, ${games.reduce((a, g) => a + g.pieces, 0)} pieces, topouts ${games.filter((g) => g.topout).length}, spins+lines ${t("spinLines")}, quads ${t("quads")}, PCs ${t("pcs")}, surges ${t("surges")}, maxB2B ${Math.max(...games.map((g) => g.tally.maxB2B))}, maxCombo ${Math.max(...games.map((g) => g.tally.maxCombo))}, tanked ${t("tanked")}, cancelled ${t("cancelled")}`
    });
  }
  return out;
}
