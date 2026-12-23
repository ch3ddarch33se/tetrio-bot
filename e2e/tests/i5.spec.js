// The five-cell I5 drawn in NEXT, in HOLD, falling with its ghost and locked. The game is real: the scripted Quick
// Play game of crates/wasm/tests/script (`play_i5_game`: the zenith bag deals the I5 at cancelling sickness 40),
// written by `cargo run -p tb-wasm --example i5_script` (npm pretest) and replayed here tick by tick through the
// page's own tb.wasm; its snapshots go through the arena's Renderer.

import fs from 'node:fs';
import { test, expect, open } from './fixtures.js';

const SCRIPT = new URL('../.generated/i5.json', import.meta.url);

test('the I5 is drawn with five cells in NEXT, in HOLD, falling (and its ghost) and locked', async ({ page }) => {
  expect(fs.existsSync(SCRIPT), `${SCRIPT.pathname} (written by npm pretest)`).toBe(true);
  const script = JSON.parse(fs.readFileSync(SCRIPT, 'utf8'));
  await open(page, '?preset=quick-play&seed=1');
  const out = await page.evaluate(async (script) => {
    const { load } = await import('./js/wasm.js');
    const { Renderer } = await import('./js/render.js');
    const engine = await load();
    const info = engine.call({ op: 'info' });
    const { rules } = script.match_new;
    const m = script.marks;
    const box = document.createElement('div');
    box.style.cssText = 'position:fixed;inset:0;display:flex;background:#000;z-index:10';
    const focus = document.createElement('section');
    box.append(focus, document.createElement('section'));
    document.body.append(box);
    const r = new Renderer(box, focus, box.lastChild, info.pieces);
    r.setup(engine.call(script.match_new).snapshot, rules, m.seat);
    const pixels = (c) => {
      const copy = Object.assign(document.createElement('canvas'), { width: c.width, height: c.height });
      const g = copy.getContext('2d', { willReadFrequently: true });
      g.drawImage(c, 0, 0);
      return g.getImageData(0, 0, c.width, c.height).data;
    };
    // bounding box (and mean colour) of the drawn pixels of a canvas band [y0, y1)
    const bbox = (c, y0 = 0, y1 = c.height) => {
      const d = pixels(c);
      let [x0, x1, top, bottom, n] = [Infinity, -1, Infinity, -1, 0];
      const sum = [0, 0, 0];
      for (let y = y0; y < y1; y++) {
        for (let x = 0; x < c.width; x++) {
          const i = 4 * (y * c.width + x);
          if (d[i + 3] < 100) continue;
          [x0, x1, top, bottom] = [Math.min(x0, x), Math.max(x1, x), Math.min(top, y), Math.max(bottom, y)];
          for (let k = 0; k < 3; k++) sum[k] += d[i + k];
          n++;
        }
      }
      return { w: x1 - x0 + 1, h: bottom - top + 1, rgb: sum.map((v) => Math.round(v / n)) };
    };
    // the colour at the centre of board cells [x0, y0, …]
    const at = (cells) => {
      const c = focus.querySelector('canvas.board');
      const d = pixels(c);
      const { cell, x0, y0, rows } = c.dataset;
      const out = [];
      for (let i = 0; i < cells.length; i += 2) {
        const px = Number(x0) + cells[i] * cell + (cell >> 1);
        const py = Number(y0) + (rows - 1 - cells[i + 1]) * cell + (cell >> 1);
        const k = 4 * (py * c.width + px);
        out.push([d[k], d[k + 1], d[k + 2]]);
      }
      return out;
    };
    const res = { marks: m };
    let snap = null;
    let ghost = null; // the I5's ghost on the last frame before it locked: where it lands
    for (let f = 0; f <= m.locked; f++) {
      const t = engine.call(script.ticks[f]);
      if (!t.ok) throw new Error(`tick ${f}: ${t.error}`);
      snap = t.snapshot;
      const seat = snap.seats[m.seat];
      if (f === m.queue) {
        r.update(snap);
        const c = focus.querySelector('canvas.next');
        const slot = seat.queue.indexOf('I5');
        const h = c.height / seat.queue.length;
        res.queue = { queue: seat.queue, slot, box: bbox(c, Math.round(slot * h), Math.round((slot + 1) * h)) };
      }
      if (f === m.hold || f === m.falling - 1) {
        r.update(snap);
        res[f === m.hold ? 'hold' : 'unlocked'] = {
          hold: seat.hold,
          locked: seat.hold_locked,
          box: bbox(focus.querySelector('canvas.hold')),
        };
      }
      if (f === m.falling) {
        r.update(snap);
        const p = seat.piece;
        const xs = p.cells.filter((_, i) => i % 2 === 0);
        const row = p.cells[1];
        res.falling = {
          piece: p.piece,
          lock: p.lock,
          cells: p.cells,
          ghost: p.ghost,
          drawn: at(p.cells),
          shadow: at(p.ghost),
          beside: at([Math.min(...xs) - 1, row, Math.max(...xs) + 1, row].filter((v, i) => i % 2 || (v >= 0 && v < rules.board_width))),
          empty: at([0, snap.height - 1]),
        };
      }
      if (f === m.locked) {
        r.update(snap);
        res.locked = { lines: seat.stats.lines, clear: seat.clear, drawn: at(ghost) };
      }
      if (seat.piece?.piece === 'I5') [ghost, res.linesBefore] = [seat.piece.ghost, seat.stats.lines];
    }
    box.remove();
    return res;
  }, script);

  const cyan = ([r, g, b]) => b > 150 && g > 120 && r < 140;
  // NEXT: a flat five-cell bar in the I5's slot, in the I's colour
  expect(out.queue.queue).toContain('I5');
  expect(out.queue.box.w / out.queue.box.h).toBeGreaterThan(4.6);
  expect(out.queue.box.w / out.queue.box.h).toBeLessThan(5.4);
  expect(cyan(out.queue.box.rgb)).toBe(true);
  // HOLD: the same bar, grey while the hold is used up, in colour afterwards
  expect([out.hold.hold, out.hold.locked]).toEqual(['I5', true]);
  expect([out.unlocked.hold, out.unlocked.locked]).toEqual(['I5', false]);
  for (const h of [out.hold, out.unlocked]) {
    expect(h.box.w / h.box.h).toBeGreaterThan(4.6);
    expect(h.box.w / h.box.h).toBeLessThan(5.4);
  }
  expect(cyan(out.hold.box.rgb)).toBe(false);
  expect(cyan(out.unlocked.box.rgb)).toBe(true);
  // falling: five cells and a five-cell ghost, drawn where the snapshot puts them, nothing beside them
  const f = out.falling;
  expect(f.piece).toBe('I5');
  expect([f.cells.length, f.ghost.length]).toEqual([10, 10]);
  expect(f.lock).toBeLessThan(0.2);
  expect(f.drawn.every(cyan)).toBe(true);
  expect(f.beside.some(cyan)).toBe(false);
  expect(f.beside.length).toBeGreaterThan(0);
  for (const g of f.shadow) {
    expect(g[2]).toBeGreaterThan(f.empty[0][2] + 15); // a faint cyan over the empty matrix
    expect(cyan(g)).toBe(false);
  }
  // locked where its ghost was: five I cells (or, if it cleared lines, the clear names the I5)
  if (out.locked.lines === out.linesBefore) expect(out.locked.drawn.every(cyan)).toBe(true);
  else expect(out.locked.clear.piece).toBe('I5');
});
