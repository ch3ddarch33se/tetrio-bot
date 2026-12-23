import { E, KD } from "./ref";
import {
  Rand,
  SPIN_MODES,
  baseParams,
  decodeBoard,
  encodeBoard,
  fallRec,
  makeEngine,
  statsRec
} from "./util";

const W = 10;
const H = 20;
const FULL = 40;
const OPS = ["moveLeft", "moveRight", "softDrop", "rotateCW", "rotateCCW", "rotate180"] as const;
const ROT_AMT: Record<string, number> = { rotateCW: 1, rotateCCW: -1, rotate180: 2 };

type St = { x: number; y: number; r: number };
type Cand = {
  parent: St;
  op: string;
  to: St;
  path: string[];
  kick: number | null; // kick index (-1 unkicked) for rotations
  fromR: number;
  grounded: boolean;
};

function setFalling(eng: any, p: string, s: St) {
  const f = new E.Tetromino({
    symbol: p,
    initialRotation: s.r,
    boardHeight: H,
    boardWidth: W
  });
  f.location = [s.x, s.y];
  eng.falling = f;
  eng.lastSpin = null;
  eng.state = 0;
}

function spawn(eng: any, p: string): St {
  const r = eng.kickTable.spawn_rotation[p] ?? 0;
  const f = new E.Tetromino({ symbol: p, initialRotation: r, boardHeight: H, boardWidth: W });
  return { x: f.location[0], y: f.location[1], r };
}

const keyOf = (s: St) => `${s.x}|${s.y}|${s.r}`;

function legalAt(board: any[][], p: string, s: St, dy = 0) {
  const st = E.tetrominoes[p].matrix.data[s.r];
  const yf = Math.floor(s.y) + dy;
  for (const c of st) {
    const x = s.x + c[0];
    const y = yf - c[1];
    if (x < 0 || x >= W || y < 0 || y >= FULL || board[y][x]) return false;
  }
  return true;
}

/** BFS over direct-call inputs from spawn; returns every edge as a candidate. */
export function explore(eng: any, board: any[][], p: string, maxDepth = 9, from?: St): Cand[] {
  const start = from ?? spawn(eng, p);
  const seen = new Map<string, string[]>();
  seen.set(keyOf(start), []);
  let frontier: St[] = [start];
  const cands: Cand[] = [];
  for (let d = 0; d < maxDepth && frontier.length; d++) {
    const next: St[] = [];
    for (const s of frontier) {
      const path = seen.get(keyOf(s))!;
      for (const op of OPS) {
        eng.board.state = board;
        setFalling(eng, p, s);
        let kick: number | null = null;
        if (op in ROT_AMT) {
          const to = (((s.r + ROT_AMT[op]) % 4) + 4) % 4;
          const k = E.performKick(
            eng.kickTableName,
            p,
            [s.x, s.y],
            [0, 0],
            false,
            eng.falling.states[to],
            s.r,
            to,
            board
          );
          kick = k === true ? -1 : k === false ? null : k.index;
        }
        if (!eng[op]()) continue;
        const f = eng.falling;
        const t: St = { x: f.location[0], y: f.location[1], r: f.rotation };
        const npath = [...path, op];
        cands.push({
          parent: s,
          op,
          to: t,
          path: npath,
          kick,
          fromR: s.r,
          grounded: !legalAt(board, p, t, -1)
        });
        if (!seen.has(keyOf(t))) {
          seen.set(keyOf(t), npath);
          next.push(t);
        }
      }
    }
    frontier = next;
  }
  return cands;
}

/** Evaluate the final op + hardDrop under a spin mode (lastSpin only depends on the last op). */
function evalCand(eng: any, board: any[][], p: string, c: Cand, mode: string) {
  eng.gameOptions.spinBonuses = mode;
  eng.board.state = board.map((r) => r.slice());
  setFalling(eng, p, c.parent);
  eng[c.op]();
  const res = eng.hardDrop();
  return { spin: res.spin as string, lines: res.lines as number };
}

function tCorners(board: any[][], s: St) {
  const occ = (x: number, y: number) =>
    x < 0 || y < 0 || x >= W || y >= FULL || board[y][x] !== null;
  const yf = Math.floor(s.y);
  let corners = 0;
  let front = 0;
  for (const t of KD.cornerTable.t[s.r]) {
    if (occ(s.x + t[0] + 1, yf - t[1] - 1)) {
      corners++;
      if (s.r === t[2] || s.r === t[3]) front++;
    }
  }
  return { corners, front };
}

type Spec = {
  name: string;
  desc: string;
  piece: string;
  kickTable?: string;
  board?: string[]; // top-down rows
  random?: { rows: [number, number]; density: [number, number]; tries: number; noiseOnly?: boolean };
  /** top-down rows; 'G' filled, '.' empty, '?' random (p=0.4); mirrored on odd tries */
  template?: { rows: string[]; tries: number };
  pre: (c: Cand, board: any[][]) => boolean;
  post?: (rT: any, rA: any, c: Cand, board: any[][]) => boolean;
  prefer?: "short" | "long";
};

const isRot = (c: Cand) => c.op in ROT_AMT;
const vertical = (r: number) => r === 1 || r === 3;

const SPECS: Spec[] = [
  {
    name: "tsd",
    desc: "T-spin double: T dropped vertical into a TSD slot then rotated into the slot (3 corners, both front corners)",
    piece: "t",
    board: ["GGGG......", "GGG...GGGG", "GGGG.GGGGG"],
    pre: (c) => isRot(c) && c.to.r === 2 && c.grounded,
    post: (rT) => rT.spin === "normal" && rT.lines === 2
  },
  {
    name: "tst",
    desc: "T-spin triple (twist): T slid under the overhang, rotated CW from spawn orientation using kick index 3 (the 5th SRS test) into the vertical TST slot",
    piece: "t",
    board: ["GGGG......", "GGG.......", "GGG.GGGGGG", "GGG..GGGGG", "GGG.GGGGGG"],
    pre: (c) => isRot(c) && c.fromR === 0 && c.kick === 3,
    post: (rT) => rT.spin === "normal" && rT.lines === 3
  },
  {
    name: "fin",
    desc: "T-spin fin: rotation from the flat-down state (r=2) using kick index 3 (+-1, down 2) into a vertical slot",
    piece: "t",
    template: {
      rows: ["??????????", "???GG?????", "??...?????", "GGG..G????", "GGG..GGGGG", "GGGG.GGGGG"],
      tries: 3000
    },
    pre: (c) => isRot(c) && c.fromR === 2 && c.kick === 3 && c.grounded,
    post: (rT) => rT.spin === "normal" && rT.lines >= 1
  },
  {
    name: "neo",
    desc: "T-spin neo (by kick signature): rotation from the flat-down state (r=2) into a vertical orientation using kick index 2 (straight down 2, no upgrade)",
    piece: "t",
    random: { rows: [4, 7], density: [0.6, 0.85], tries: 20000 },
    pre: (c) => isRot(c) && c.fromR === 2 && vertical(c.to.r) && c.kick === 2 && c.grounded,
    post: (rT) => rT.spin !== "none" && rT.lines >= 1
  },
  {
    name: "iso",
    desc: "T-spin iso (by kick signature): rotation from a vertical orientation into a flat one using an 'up 2' kick (index 2 or 3)",
    piece: "t",
    random: { rows: [4, 7], density: [0.6, 0.85], tries: 30000, noiseOnly: true },
    pre: (c) =>
      isRot(c) && vertical(c.fromR) && !vertical(c.to.r) && (c.kick === 2 || c.kick === 3) && c.to.y > c.parent.y + 1 && c.grounded,
    post: (rT) => rT.spin !== "none" && rT.lines >= 1
  },
  {
    name: "mini_to_full_upgrade",
    desc: "Fin/TST kick (index 3 with |dx|=1, down 2) where the corner rule alone gives a mini; triangle upgrades it to a full spin",
    piece: "t",
    random: { rows: [4, 7], density: [0.6, 0.85], tries: 8000 },
    pre: (c, b) => {
      if (!isRot(c) || c.kick !== 3 || !vertical(c.to.r)) return false;
      if (!(c.fromR === 0 || c.fromR === 2)) return false;
      const { corners, front } = tCorners(b, c.to);
      return corners >= 3 && front !== 2 && c.grounded;
    },
    post: (rT) => rT.spin === "normal"
  },
  {
    name: "tspin_mini_single",
    desc: "T-spin mini single (3 corners, front corners != 2)",
    piece: "t",
    random: { rows: [3, 6], density: [0.6, 0.85], tries: 4000 },
    pre: (c) => isRot(c) && c.grounded,
    post: (rT) => rT.spin === "mini" && rT.lines === 1
  },
  {
    name: "tspin_mini_double",
    desc: "T-spin mini double (vertical T, both back corners and one front corner filled)",
    piece: "t",
    template: {
      rows: ["??????????", "??????????", "G..???????", "G..GGGGGGG", "G.GGGGGGGG"],
      tries: 3000
    },
    pre: (c) => isRot(c) && c.grounded,
    post: (rT) => rT.spin === "mini" && rT.lines === 2
  },
  {
    name: "tspin_zero",
    desc: "T-spin with no lines",
    piece: "t",
    board: ["GGGG......", "GGG...GGG.", "GGGG.GGGG."],
    pre: (c) => isRot(c) && c.to.r === 2 && c.grounded,
    post: (rT) => rT.spin === "normal" && rT.lines === 0
  },
  ...(["s", "z", "l", "j", "i"] as const).map(
    (p): Spec => ({
      name: `immobile_${p}`,
      desc: `Immobile ${p.toUpperCase()}-spin with a line clear (all-spin modes)`,
      piece: p,
      random: { rows: [3, 6], density: [0.65, 0.85], tries: 6000 },
      pre: (c) => isRot(c) && c.grounded && c.kick !== null && c.kick >= 0,
      post: (_rT, rA) => rA.spin === "mini" && rA.lines >= 1
    })
  ),
  {
    name: "t_180_spin",
    desc: "T-spin performed with a 180 rotation",
    piece: "t",
    random: { rows: [3, 6], density: [0.6, 0.85], tries: 6000 },
    pre: (c) => c.op === "rotate180" && c.grounded && c.kick !== null && c.kick >= 0,
    post: (rT) => rT.spin !== "none" && rT.lines >= 1
  },
  {
    name: "nont_180_spin",
    desc: "Non-T immobile spin performed with a 180 rotation",
    piece: "j",
    random: { rows: [3, 6], density: [0.6, 0.85], tries: 6000 },
    pre: (c) => c.op === "rotate180" && c.grounded,
    post: (_rT, rA) => rA.spin === "mini" && rA.lines >= 1
  },
  {
    name: "control_slide_in",
    desc: "Control: T reaches the TSD slot position by a move/drop (no final rotation) -> no spin",
    piece: "t",
    board: ["GGG.......", "GGG...GGGG", "GGGG.GGGGG"],
    pre: (c) => !isRot(c) && c.to.r === 2 && c.grounded,
    post: (rT) => rT.lines === 2
  },
  {
    name: "control_rotate_then_move",
    desc: "Control: T rotated in the air above an open TSD-shaped slot, then hard dropped into it -> no spin",
    piece: "t",
    board: ["GGG.......", "GGG...GGGG", "GGGG.GGGGG"],
    pre: (c) => isRot(c) && !c.grounded,
    post: (rT, rA) => rT.spin === "none" && rA.spin === "none" && rT.lines === 2
  },
  {
    name: "control_two_corners",
    desc: "Control: grounded T rotation with fewer than 3 corners",
    piece: "t",
    board: ["..........", "GGGG..GGGG"],
    pre: (c, b) => isRot(c) && c.grounded && tCorners(b, c.to).corners < 3,
    post: (rT) => rT.spin === "none"
  },
  {
    name: "control_mobile_s",
    desc: "Control: grounded S rotation that is not immobile",
    piece: "s",
    board: ["..........", "GGGG..GGGG"],
    pre: (c) => isRot(c) && c.grounded,
    post: (_rT, rA) => rA.spin === "none"
  }
];

function randomBoard(rand: Rand, rows: [number, number], density: [number, number], noiseOnly = false): string[] {
  if (!noiseOnly && rand.chance(0.6)) return stackBoard(rand, rows);
  const n = rand.range(rows[0], rows[1]);
  const out: string[] = [];
  for (let y = 0; y < n; y++) {
    const d = density[0] + (density[1] - density[0]) * rand.next();
    const top = y >= n - 2 ? d * 0.6 : d;
    let r = "";
    for (let x = 0; x < W; x++) r += rand.chance(top) ? "G" : ".";
    if (!r.includes(".")) {
      const h = rand.int(W);
      r = r.slice(0, h) + "." + r.slice(h + 1);
    }
    out.push(r);
  }
  return out; // bottom-up
}

/** Column-height stack with a few holes and overhangs (spin-friendly). */
function stackBoard(rand: Rand, rows: [number, number]): string[] {
  const n = rand.range(rows[0], rows[1]);
  const g: boolean[][] = Array.from({ length: n + 2 }, () => new Array(W).fill(false));
  const hs: number[] = [];
  for (let x = 0; x < W; x++) hs.push(rand.range(Math.max(0, n - 3), n));
  hs[rand.int(W)] = rand.int(3);
  for (let x = 0; x < W; x++) for (let y = 0; y < hs[x]; y++) g[y][x] = !rand.chance(0.12);
  for (let k = rand.range(1, 4); k > 0; k--) {
    const x = rand.int(W);
    const y = Math.min(n + 1, hs[x] + rand.range(1, 2));
    g[y][x] = true;
    if (rand.chance(0.5) && x + 1 < W) g[y][x + 1] = true;
  }
  const out = g.map((r) => r.map((b) => (b ? "G" : ".")).join(""));
  for (let y = 0; y < out.length; y++)
    if (!out[y].includes(".")) {
      const h = rand.int(W);
      out[y] = out[y].slice(0, h) + "." + out[y].slice(h + 1);
    }
  return out;
}

export function genSpins() {
  const rand = new Rand(0x5e1);
  const cases: any[] = [];
  const missing: string[] = [];
  const only = process.env.SPIN_ONLY?.split(",");
  for (const spec of SPECS) {
    if (only && !only.includes(spec.name)) continue;
    const t0 = performance.now();
    const kickTable = spec.kickTable ?? "SRS+";
    const params = baseParams(7);
    params.kickTable = kickTable;
    const eng = makeEngine(params);
    let found: { rows: string[]; cand: Cand } | null = null;
    const tries = spec.board ? 1 : spec.template ? spec.template.tries : spec.random!.tries;
    for (let t = 0; t < tries && !found; t++) {
      const rows = spec.board
        ? spec.board.slice().reverse()
        : spec.template
          ? spec.template.rows
              .map((r) => (t % 2 ? r.split("").reverse().join("") : r))
              .map((r) => r.replace(/\?/g, () => (rand.chance(0.4) ? "G" : ".")))
              .reverse()
          : randomBoard(rand, spec.random!.rows, spec.random!.density, spec.random!.noiseOnly);
      const board = decodeBoard(rows, W, FULL);
      const cands = explore(eng, board, spec.piece).filter((c) => spec.pre(c, board));
      cands.sort((a, b) => a.path.length - b.path.length);
      for (const c of cands) {
        const rT = evalCand(eng, board, spec.piece, c, "T-spins");
        const rA = evalCand(eng, board, spec.piece, c, "all-mini+");
        if (!spec.post || spec.post(rT, rA, c, board)) {
          found = { rows, cand: c };
          break;
        }
      }
    }
    if (process.env.SPIN_ONLY) console.log(spec.name, !!found, ((performance.now() - t0) / 1000).toFixed(1));
    if (!found) {
      missing.push(spec.name);
      continue;
    }
    const inputs = [...found.cand.path, "hardDrop"];
    const rec: any = {
      name: spec.name,
      desc: spec.desc,
      kickTable,
      piece: spec.piece,
      board: found.rows,
      inputs,
      modes: {}
    };
    for (const mode of SPIN_MODES) {
      const p = baseParams(7);
      p.kickTable = kickTable;
      p.options.spinBonuses = mode;
      const e = makeEngine(p);
      e.board.state = decodeBoard(found.rows, W, FULL);
      const s0 = spawn(e, spec.piece);
      setFalling(e, spec.piece, s0);
      if (!rec.start) rec.start = [spec.piece, s0.x, s0.y, s0.r];
      const ls: any[] = [];
      const trace: any[] = [];
      const kicks: any[] = [];
      let res: any = null;
      for (const op of inputs) {
        if (op === "hardDrop") {
          res = e.hardDrop();
          break;
        }
        if (op in ROT_AMT) {
          const f = e.falling;
          const to = (((f.rotation + ROT_AMT[op]) % 4) + 4) % 4;
          const k = E.performKick(e.kickTableName, f.symbol, f.location, [0, 0], false, f.states[to], f.rotation, to, e.board.state);
          kicks.push(k === true ? -1 : k === false ? -2 : k.index);
        }
        const ok = e[op]();
        if (!ok) throw new Error(`${spec.name}: op ${op} failed on replay`);
        ls.push(e.lastSpin);
        trace.push([...fallRec(e.falling), e.falling.location[1]]);
      }
      rec.trace ??= trace;
      rec.kicks ??= kicks;
      rec.modes[mode] = {
        lastSpin: ls,
        lines: res.lines,
        spin: res.spin,
        garbageCleared: res.garbageCleared,
        raw: res.rawGarbage,
        sent: res.garbage,
        surge: res.surge,
        stats: statsRec(e.stats),
        board: encodeBoard(e.board.state)
      };
    }
    cases.push(rec);
  }
  return {
    data: {
      meta: {
        board: { width: W, height: H, buffer: FULL - H },
        params: baseParams(7),
        paramsNote: "engine params for every case: `params` with kickTable = case.kickTable and options.spinBonuses = mode",
        modes: SPIN_MODES,
        missing,
        note:
          "Engine state: fresh engine, board replaced by `board` (rows from y=0 up, 'G' = garbage cell), falling piece replaced by a newly spawned `piece` (start = [piece, x, raw y, rotation]). `inputs` are direct-call engine methods. trace[i] = [piece, x, floor(y), rot, raw y] after inputs[i]; kicks = kick index per rotation input (-1 unkicked). modes[m].lastSpin[i] = engine.lastSpin after inputs[i]; the other fields come from the final hardDrop LockRes."
      },
      cases
    },
    summary: `${cases.length} cases x ${SPIN_MODES.length} modes${missing.length ? "; MISSING " + missing.join(",") : ""}`
  };
}
