// Shared fixture: every test fails on a console error or warning, an uncaught page error, a failed request, an HTTP
// error response (Firefox reports a 404 neither as a console error nor as a failed request) or a non-empty
// `__arena.errors`. /controls.json is served as the engine's defaults unless a test routes it itself or opts out
// with `test.use({ shippedControls: true })` (then the workspace's own file is served), so the rest of the suite
// does not depend on the workspace's controls.json.

import { readFileSync } from 'node:fs';
import path from 'node:path';
import { test as base, expect } from '@playwright/test';

export { expect };

export const PRESETS = JSON.parse(process.env.ARENA_PRESETS ?? '[]');
export const REVERSED_MODS = JSON.parse(process.env.ARENA_REVERSED_MODS ?? '[]');
export const DEFAULT_CONTROLS = JSON.parse(process.env.ARENA_DEFAULT_CONTROLS ?? 'null');
/**
 * The file holding a scripted game's final-snapshot hash in one browser: under the project's output directory
 * (test-results, which Playwright empties at the start of every run), shared by all projects.
 */
export const hashFile = (testInfo, game, browser) => path.join(testInfo.project.outputDir, 'hashes', `${game}.${browser}`);

export const test = base.extend({
  shippedControls: [false, { option: true }],
  page: async ({ page, shippedControls }, use) => {
    const problems = [];
    page.on('console', (m) => {
      if (m.type() === 'error' || m.type() === 'warning') problems.push(`console.${m.type()}: ${m.text()}`);
    });
    page.on('pageerror', (e) => problems.push(`pageerror: ${e.stack || e.message}`));
    page.on('requestfailed', (r) => problems.push(`requestfailed: ${r.url()} (${r.failure()?.errorText})`));
    page.on('response', (r) => {
      if (r.status() >= 400 && !r.url().startsWith('data:')) problems.push(`HTTP ${r.status()}: ${r.url()}`);
    });
    if (!shippedControls) await page.route('**/controls.json', (route) => route.fulfill({ json: DEFAULT_CONTROLS }));
    await use(page);
    const errors = page.isClosed() ? [] : await page.evaluate(() => window.__arena?.errors ?? []);
    expect(problems, 'console errors / warnings, page errors, failed requests').toEqual([]);
    expect(errors, '__arena.errors').toEqual([]);
  },
});

/** The hand-set seed weight sets (tuning/seed_weights.json, the sets every tuned set is measured against). */
export const SEED_WEIGHTS = JSON.parse(readFileSync(new URL('../../tuning/seed_weights.json', import.meta.url), 'utf8'));

/**
 * Serves the hand-set seed sets as /weights.json (call before `open`): a test whose scripted game must not depend on
 * which tuned sets the project ships plays the seed sets.
 */
export const seedWeights = (page) => page.route('**/weights.json', (route) => route.fulfill({ json: SEED_WEIGHTS }));

/** Loads the arena with a query string and waits for `__arena.ready`. */
export async function open(page, query = '') {
  await page.goto(query);
  await page.waitForFunction(() => window.__arena?.ready === true);
}

/**
 * Opens `url` on a clock that only the test moves, independent of the machine's load: the page's clock
 * (requestAnimationFrame, performance.now) is Playwright's, and every bot request is answered before the next step (as
 * e2e/arena-loop.test.mjs does in node; a request the pool holds until its worker is up counts as the worker's hello,
 * answered by its reply without a bot id: {up}, or the load error). The requests of a worker that is ended are over,
 * and a match that is finished or stopped waits for none. Returns the step: one animation frame (16 ms, at most one
 * game frame), which resolves to the arena's state after it.
 */
export async function steppedClock(page, url) {
  await page.addInitScript(() => {
    window.__requests = 0;
    const Base = window.Worker;
    window.Worker = class extends Base {
      #open = 0;
      constructor(...args) {
        super(...args);
        this.addEventListener('message', (e) => {
          if (e.data?.seq !== undefined || e.data?.id === undefined) this.#count(-1);
        });
      }
      postMessage(message, ...rest) {
        if (message?.seq !== undefined || message?.hello) this.#count(1);
        super.postMessage(message, ...rest);
      }
      terminate() {
        this.#count(-this.#open);
        super.terminate();
      }
      #count(n) {
        this.#open += n;
        window.__requests += n;
      }
    };
  });
  await page.clock.install({ time: 0 });
  await open(page, url);
  await page.clock.pauseAt(10_000);
  const settled = () => {
    const { state } = window.__arena;
    return window.__requests > 0 && state !== 'finished' && state !== 'stopped' ? null : state;
  };
  const state = async () => {
    let s;
    while ((s = await page.evaluate(settled)) === null);
    return s;
  };
  return async () => {
    await state();
    await page.clock.runFor(16);
    return state();
  };
}

/** Seat `i` of the current snapshot. */
export const seat = (page, i = 0) => page.evaluate((i) => window.__arena.snapshot().seats[i], i);

/** Waits until `n` more frames have run (or the game has ended). */
export async function frames(page, n) {
  const target = (await page.evaluate(() => window.__arena.frame)) + n;
  await page.waitForFunction(
    (t) => window.__arena.frame >= t || ['finished', 'stopped', 'failed'].includes(window.__arena.state),
    target,
  );
}

/** Bounding box (in board cells) of a piece's cells [x0, y0, …]. */
export function bbox(cells) {
  const xs = cells.filter((_, i) => i % 2 === 0);
  const ys = cells.filter((_, i) => i % 2 === 1);
  return { x0: Math.min(...xs), x1: Math.max(...xs), y0: Math.min(...ys), y1: Math.max(...ys) };
}

/** Per board canvas: its seat, size, the number of strongly coloured (piece) pixels and of filled matrix cells. */
export function boards(page) {
  return page.evaluate(() =>
    [...document.querySelectorAll('.view')].map((v) => {
      const c = v.querySelector('canvas.board');
      // read a copy, so the page's own canvas never becomes a readback canvas
      const copy = Object.assign(document.createElement('canvas'), { width: c.width, height: c.height });
      const g = copy.getContext('2d', { willReadFrequently: true });
      g.drawImage(c, 0, 0);
      const d = g.getImageData(0, 0, c.width, c.height).data;
      let ink = 0;
      for (let i = 0; i < d.length; i += 4) {
        if (d[i + 3] > 200 && Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 60) ink++;
      }
      // matrix cells drawn (any colour, dimmed boards and garbage included): their centre is brighter than the matrix
      const { cell, x0, y0, rows } = Object.fromEntries(Object.entries(c.dataset).map(([k, v]) => [k, Number(v)]));
      let cells = 0;
      for (let y = 0; y < rows; y++) {
        for (let x = 0; x0 + (x + 1) * cell <= c.width; x++) {
          const i = 4 * (Math.floor(y0 + (y + 0.5) * cell) * c.width + Math.floor(x0 + (x + 0.5) * cell));
          if (Math.max(d[i], d[i + 1], d[i + 2]) > 40) cells++;
        }
      }
      const r = v.getBoundingClientRect();
      return {
        seat: Number(v.dataset.seat),
        ink,
        cells,
        width: c.width,
        height: c.height,
        cssWidth: c.getBoundingClientRect().width,
        rect: { left: r.left, top: r.top, right: r.right, bottom: r.bottom },
      };
    }),
  );
}

/**
 * Runs in the page: plays seat 0 with key presses through `__arena.pressKey` (default binds), placing each piece
 * where a small greedy evaluation likes it (rotation shapes are learnt by rotating the first piece of each kind).
 * Stops after `frames` frames or when the game is over. Returns the seat's stats.
 */
export async function greedy({ frames, w }) {
  const a = window.__arena;
  const ROTATE = [[], ['ArrowUp'], ['KeyA'], ['KeyZ']];
  const UNDO = [[], ['KeyZ'], ['KeyA'], ['ArrowUp']];
  const tap = (codes) => {
    for (const c of codes) {
      a.pressKey(c, true);
      a.pressKey(c, false);
    }
  };
  const until = (ok) =>
    new Promise((resolve) => {
      const t = () => (ok() || a.state !== 'running' ? resolve() : requestAnimationFrame(t));
      requestAnimationFrame(t);
    });
  const corner = (p) => {
    let x = Infinity;
    let y = Infinity;
    for (let i = 0; i < p.cells.length; i += 2) {
      x = Math.min(x, p.cells[i]);
      y = Math.min(y, p.cells[i + 1]);
    }
    return [x, y];
  };
  const evaluate = (rows, placed) => {
    const h = Math.max(rows.length, ...placed.map(([, y]) => y + 1));
    const grid = [];
    for (let y = 0; y < h; y++) grid.push([...(rows[y] ?? '.'.repeat(w))].map((ch) => ch !== '.'));
    for (const [x, y] of placed) grid[y][x] = true;
    const full = grid.filter((r) => r.every(Boolean)).length;
    const rest = grid.filter((r) => !r.every(Boolean));
    let holes = 0;
    const heights = [];
    for (let x = 0; x < w; x++) {
      let top = -1;
      for (let y = rest.length - 1; y >= 0; y--) if (rest[y][x]) { top = y; break; }
      heights.push(top + 1);
      for (let y = 0; y < top; y++) if (!rest[y][x]) holes++;
    }
    const sum = heights.reduce((s, v) => s + v, 0);
    const bump = heights.slice(1).reduce((s, v, i) => s + Math.abs(v - heights[i]), 0);
    return full * 3 - holes * 7 - sum * 0.5 - bump * 0.35;
  };
  const shapes = {};
  const end = a.frame + frames;
  while (a.frame < end && a.state === 'running') {
    const s = a.snapshot().seats[0];
    const p = s.piece;
    if (!p) {
      const f = a.frame;
      await until(() => a.frame > f);
      continue;
    }
    const [ox, oy] = corner(p);
    if (!shapes[p.piece]) {
      const learnt = [[]];
      for (let i = 0; i < p.cells.length; i += 2) learnt[0].push([p.cells[i] - ox, p.cells[i + 1] - oy]);
      for (const r of [1, 2, 3]) {
        let f = a.frame;
        tap(ROTATE[r]);
        await until(() => a.frame >= f + 3);
        const q = a.snapshot().seats[0].piece;
        learnt[r] = [];
        for (let i = 0; i < q.cells.length; i += 2) learnt[r].push([q.cells[i] - ox, q.cells[i + 1] - oy]);
        f = a.frame;
        tap(UNDO[r]);
        await until(() => a.frame >= f + 3);
      }
      shapes[p.piece] = learnt;
      continue;
    }
    const rows = s.board;
    const filled = (x, y) => y < rows.length && rows[y][x] !== '.';
    let best = null;
    shapes[p.piece].forEach((rel, r) => {
      for (let dx = -w; dx <= w; dx++) {
        const c = rel.map(([x, y]) => [x + ox + dx, y + oy]);
        if (c.some(([x]) => x < 0 || x >= w)) continue;
        let k = 0;
        while (c.every(([x, y]) => y - k - 1 >= 0 && !filled(x, y - k - 1))) k++;
        const score = evaluate(rows, c.map(([x, y]) => [x, y - k]));
        if (!best || score > best.score) best = { score, r, dx };
      }
    });
    const pieces = s.stats.pieces;
    tap([...ROTATE[best.r], ...Array(Math.abs(best.dx)).fill(best.dx < 0 ? 'ArrowLeft' : 'ArrowRight'), 'Space']);
    await until(() => a.snapshot().seats[0].stats.pieces > pieces);
  }
  return a.snapshot().seats[0].stats;
}
