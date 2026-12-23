import { E, KD } from "./ref";
import { PIECES, Rand, baseParams, decodeBoard, encodeBoard, makeEngine } from "./util";

const KICKSETS = ["SRS", "SRS+", "SRS-X", "TETRA-X", "none"];
const DIRS: [string, number][] = [
  ["cw", 1],
  ["ccw", -1],
  ["180", 2]
];
const LS_MODES = ["T-spins", "all-mini+", "handheld"];
const W = 10;
const H = 20;
const FULL = 40;
const BASE_CASES = 6;
const RANDOM_ATTEMPTS = 1500;
const TARGET_ATTEMPTS = 400;
const FRACS = [0.04, 0.9, 0.5, 0.04, 0.9, 0.999999, 0.3];

const states = (p: string) => E.tetrominoes[p].matrix.data as number[][][];

function cells(p: string, r: number, x: number, yf: number): [number, number][] {
  return states(p)[r].map((c) => [x + c[0], yf - c[1]] as [number, number]);
}

function kickList(ks: string, p: string, from: number, to: number): [number, number][] {
  const t = KD.kicks[ks];
  const id = `${from}${to}`;
  const key = `${p}_kicks`;
  return key in t ? t[key][id] : t.kicks[id];
}

function inBounds(c: [number, number]) {
  return c[0] >= 0 && c[0] < W && c[1] >= 0 && c[1] < FULL;
}

/** -2 = rotation fails, -1 = unkicked position legal, i >= 0 = kick index used */
function predict(
  ks: string,
  p: string,
  x: number,
  y: number,
  from: number,
  to: number,
  maxMove: boolean,
  board: any[][]
): number {
  const r = E.performKick(ks, p, [x, y], [0, 0], maxMove, states(p)[to], from, to, board);
  if (r === true) return -1;
  if (r === false) return -2;
  return r.index;
}

type Grid = boolean[][];
const emptyGrid = (): Grid => Array.from({ length: FULL }, () => new Array(W).fill(false));
const toRows = (g: Grid): string[] => {
  const rows = g.map((r) => r.map((b) => (b ? "G" : ".")).join(""));
  while (rows.length && /^\.*$/.test(rows[rows.length - 1])) rows.pop();
  return rows;
};

function startPos(rand: Rand, p: string, r0: number) {
  const st = states(p)[r0];
  const minbx = Math.min(...st.map((c) => c[0]));
  const maxbx = Math.max(...st.map((c) => c[0]));
  const maxby = Math.max(...st.map((c) => c[1]));
  const x = rand.range(-minbx, W - 1 - maxbx);
  const yf = maxby + (rand.chance(0.8) ? rand.int(5) : rand.int(14));
  const y = yf + rand.pick(FRACS);
  return { x, y, yf };
}

function noise(rand: Rand, g: Grid, avoid: Set<string>, x0: number, x1: number, y0: number, y1: number, d: number) {
  for (let y = Math.max(0, y0); y <= Math.min(FULL - 1, y1); y++)
    for (let x = Math.max(0, x0); x <= Math.min(W - 1, x1); x++)
      if (!avoid.has(`${x},${y}`) && rand.chance(d)) g[y][x] = true;
}

function randomCase(rand: Rand, p: string, r0: number) {
  const { x, y, yf } = startPos(rand, p, r0);
  const S = cells(p, r0, x, yf);
  const avoid = new Set(S.map((c) => `${c[0]},${c[1]}`));
  const g = emptyGrid();
  const d = rand.pick([0.15, 0.3, 0.45, 0.6, 0.75]);
  noise(rand, g, avoid, x - 3, x + 6, yf - 6, yf + 3, d);
  if (rand.chance(0.5)) noise(rand, g, avoid, 0, W - 1, 0, yf - 4, 0.8);
  const tr = rand.chance(0.12) ? 31 : 0;
  return { x, y, g, tr };
}

function targetedCase(rand: Rand, ks: string, p: string, r0: number, to: number, idx: number) {
  const kl = kickList(ks, p, r0, to);
  for (let a = 0; a < TARGET_ATTEMPTS; a++) {
    const { x, y, yf } = startPos(rand, p, r0);
    const maxMove = rand.chance(0.15);
    const S = cells(p, r0, x, yf);
    const sKey = new Set(S.map((c) => `${c[0]},${c[1]}`));
    const placements: [number, number][][] = [cells(p, to, x, yf)];
    for (let j = 0; j <= idx; j++) {
      const [dx, dy] = kl[j];
      const ny = maxMove ? y - dy : Math.ceil(y) - 0.1 - dy;
      placements.push(cells(p, to, x + dx, Math.floor(ny)));
    }
    const T = placements.pop()!;
    if (!T.every(inBounds)) continue;
    const tKey = new Set(T.map((c) => `${c[0]},${c[1]}`));
    const g = emptyGrid();
    let ok = true;
    for (const Q of placements) {
      if (!Q.every(inBounds)) continue;
      if (Q.some((c) => g[c[1]][c[0]])) continue;
      const cand = Q.filter((c) => !tKey.has(`${c[0]},${c[1]}`) && !sKey.has(`${c[0]},${c[1]}`));
      if (cand.length === 0) {
        ok = false;
        break;
      }
      const c = rand.pick(cand);
      g[c[1]][c[0]] = true;
    }
    if (!ok) continue;
    const avoid = new Set([...sKey, ...tKey]);
    noise(rand, g, avoid, x - 3, x + 6, yf - 6, yf + 3, rand.pick([0, 0.1, 0.25]));
    const board = decodeBoard(toRows(g), W, FULL);
    if (predict(ks, p, x, y, r0, to, maxMove, board) === idx) return { x, y, g, tr: maxMove ? 31 : 0 };
  }
  return null;
}

/** An index is unreachable if an earlier test placement only uses cells of the
 * start or target placement (those are necessarily empty), translation-invariant. */
function provablyUnreachable(ks: string, p: string, r0: number, to: number, idx: number) {
  const kl = kickList(ks, p, r0, to);
  const x = 3, yf = 12, y = 12.5;
  const key = (c: [number, number]) => `${c[0]},${c[1]}`;
  const S = new Set(cells(p, r0, x, yf).map(key));
  const T = new Set(cells(p, to, x + kl[idx][0], Math.floor(Math.ceil(y) - 0.1 - kl[idx][1])).map(key));
  const earlier = [cells(p, to, x, yf)];
  for (let j = 0; j < idx; j++)
    earlier.push(cells(p, to, x + kl[j][0], Math.floor(Math.ceil(y) - 0.1 - kl[j][1])));
  return earlier.some((Q) => Q.every((c) => S.has(key(c)) || T.has(key(c))));
}

export function genRotations() {
  const rand = new Rand(0xb0b);
  const out: any[] = [];
  const coverage: Record<string, any> = {};
  const params = baseParams(1);
  params.board = { width: W, height: H, buffer: FULL - H };

  for (const ks of KICKSETS) {
    const eng = makeEngine({ ...params, kickTable: ks });
    const cases: any[] = [];
    let total = 0;
    let covered = 0;
    const uncovered: any[] = [];
    const unreachable: any[] = [];

    const runCase = (p: string, r0: number, dir: string, amt: number, c: any) => {
      const rows = toRows(c.g);
      const rec: any = { p, r: r0, d: dir, x: c.x, y: c.y, tr: c.tr, board: rows, ls: {} };
      for (const mode of LS_MODES) {
        eng.gameOptions.spinBonuses = mode;
        eng.board.state = decodeBoard(rows, W, FULL);
        const f = new E.Tetromino({ symbol: p, initialRotation: r0, boardHeight: H, boardWidth: W });
        f.location = [c.x, c.y];
        f.totalRotations = c.tr;
        eng.falling = f;
        eng.lastSpin = null;
        eng.state = 0;
        const res =
          dir === "cw" ? eng.rotateCW() : dir === "ccw" ? eng.rotateCCW() : eng.rotate180();
        rec.ok = !!res;
        rec.nx = f.location[0];
        rec.ny = f.location[1];
        rec.nr = f.rotation;
        rec.ls[mode] = eng.lastSpin;
      }
      const to = (((r0 + amt) % 4) + 4) % 4;
      rec.k = predict(ks, p, c.x, c.y, r0, to, c.tr > 30, eng.board.state);
      if ((rec.k === -2) === rec.ok) throw new Error("predict/engine mismatch");
      cases.push(rec);
      return rec.k;
    };

    for (const p of PIECES)
      for (let r0 = 0; r0 < 4; r0++)
        for (const [dir, amt] of DIRS) {
          const to = (((r0 + amt) % 4) + 4) % 4;
          const kl = kickList(ks, p, r0, to);
          const hits = new Map<number, number>();
          let stored = 0;
          for (let a = 0; a < RANDOM_ATTEMPTS; a++) {
            const c = randomCase(rand, p, r0);
            const board = decodeBoard(toRows(c.g), W, FULL);
            const k = predict(ks, p, c.x, c.y, r0, to, c.tr > 30, board);
            const isNew = !hits.has(k);
            hits.set(k, (hits.get(k) ?? 0) + 1);
            if (stored < BASE_CASES || isNew) {
              runCase(p, r0, dir, amt, c);
              stored++;
            }
            if (stored >= BASE_CASES && kl.every((_, i) => hits.has(i)) && hits.has(-1) && hits.has(-2))
              break;
          }
          for (let i = 0; i < kl.length; i++) {
            total++;
            if (!hits.has(i)) {
              const c = targetedCase(rand, ks, p, r0, to, i);
              if (c) {
                runCase(p, r0, dir, amt, c);
                hits.set(i, 1);
              }
            }
            if (hits.has(i)) covered++;
            else if (provablyUnreachable(ks, p, r0, to, i)) unreachable.push(`${p}:${r0}${to}#${i}`);
            else uncovered.push(`${p}:${r0}${to}#${i}`);
          }
        }
    coverage[ks] = { kickEntries: total, covered, unreachable: unreachable.length, uncovered, unreachableList: unreachable };
    out.push({ kickset: ks, cases });
  }

  const nCases = out.reduce((a, b) => a + b.cases.length, 0);
  return {
    data: {
      meta: {
        board: { width: W, height: H, buffer: FULL - H },
        params,
        paramsNote: "engine params: `params` with kickTable = group.kickset; options.spinBonuses is set per mode before each call",
        spinModes: LS_MODES,
        cases: nCases,
        coverage,
        note:
          "Each case: piece p at rotation r, location [x, y] (raw y), falling.totalRotations=tr (31 => maxMovement kick mode), board rows from y=0 up ('G' filled). d = cw|ccw|180. Result: ok, nx, ny (raw), nr, k (-2 fail, -1 unkicked, else kick index), ls[mode] = engine.lastSpin after the call (null if rotation failed)."
      },
      groups: out
    },
    summary: `${nCases} cases; coverage ${Object.entries(coverage)
      .map(([k, v]: any) => `${k} ${v.covered}/${v.kickEntries - v.unreachable}(+${v.unreachable} unreachable)`)
      .join(", ")}`
  };
}
