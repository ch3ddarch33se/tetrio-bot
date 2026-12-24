// Quick Play (Zenith): the solo run and its HUD (altitude, floor, climb speed), a multi-seat match exchanging garbage
// through the Zenith pipeline (FFA: you and two bots), the mods in the rule editor, and the unclearable / wound cells.

import fs from 'node:fs';
import { test, expect, open, seat, greedy } from './fixtures.js';

const FLOORS = ['HALL OF BEGINNINGS', 'THE HOTEL', 'THE CASINO', 'THE ARENA', 'THE MUSEUM'];

test('Quick Play solo runs; the HUD shows altitude, floor and climb speed', async ({ page }) => {
  await open(page, '?preset=quick-play&seed=7&autostart=1&maxframes=420');
  await expect(page.locator('#preset')).toHaveValue('quick-play');
  const stats = await page.evaluate(greedy, { frames: 600, w: 10 });
  expect(stats.lines).toBeGreaterThan(0);
  expect(await page.evaluate(() => [window.__arena.state, window.__arena.frame])).toEqual(['stopped', 420]);
  const z = (await seat(page)).zenith;
  expect(z.altitude).toBeGreaterThan(0);
  expect(z.floor).toBeGreaterThanOrEqual(1);
  const big = page.locator('.view.big');
  await expect(big.locator('[data-objective="altitude"]')).toHaveText(`${z.altitude.toFixed(1)} m`);
  await expect(big.locator('[data-objective="floor"]')).toHaveText(String(z.floor));
  await expect(big.locator('.objective .sub')).toHaveText(FLOORS[z.floor - 1]);
  await expect(big.locator('[data-objective="climb-speed"]')).toHaveText(String(z.rank));
  // Quick Play shows no score (a versus mode); Time is the run's clock
  await expect(big.locator('[data-stat="score"]')).toBeHidden();
  await expect(big.locator('[data-stat="time"]')).toHaveText('0:07.000');
});

test('Quick Play solo topped out: altitude and floor on the result', async ({ page }) => {
  await open(page, '?preset=quick-play&seed=7&autostart=1');
  while (!(await page.evaluate(() => window.__arena.finished))) {
    await page.keyboard.press('Space');
    await page.waitForTimeout(20);
  }
  const s = await seat(page);
  expect(s.outcome).toBe('topped_out');
  const ov = page.locator('.view.big .ov');
  await expect(ov.locator('.t')).toHaveText('TOPPED OUT');
  await expect(ov.locator('.v')).toHaveText(`${s.zenith.altitude.toFixed(1)} m`);
  await expect(ov.locator('.s')).toHaveText(FLOORS[s.zenith.floor - 1]);
});

test('FFA Quick Play: attacks go through the Zenith pipeline to the other seats', async ({ page }) => {
  await open(page, '?mode=ffa&human=1&bots=3&preset=quick-play&seed=9&autostart=1');
  await page.evaluate(greedy, { frames: 400, w: 10 });
  const snap = await page.evaluate(() => window.__arena.snapshot());
  expect(snap.seats).toHaveLength(3);
  expect(snap.seats[0].stats.sent).toBeGreaterThan(0);
  const others = snap.seats.slice(1);
  expect(others.reduce((n, s) => n + s.stats.received, 0)).toBeGreaterThan(0);
  // grace is granted when an attack leaves the receive pipeline for the garbage queue
  expect(others.some((s) => s.zenith.grace > 0)).toBe(true);
  for (const s of snap.seats) expect(s.targets).toEqual([]);
  // the small boards show each seat's altitude and floor
  await expect(page.locator('.view.small .foot .alt').first()).toHaveText(/^\d+\.\d m F\d+$/);
});

test('the rule editor edits Quick Play mods through the engine and round-trips them', async ({ page }, testInfo) => {
  await open(page, '?preset=quick-play&seed=3');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  const json = async () => JSON.parse(await editor.locator('#editor-json').inputValue());
  const mods = editor.locator('fieldset[data-path="mods"]');
  await expect(mods.locator('input[data-mod]')).toHaveCount(16);
  await expect(mods.locator('label[data-reversed]')).toHaveCount(8);
  for (const m of await mods.locator('label[data-reversed]').evaluateAll((ls) => ls.map((l) => l.dataset.mod))) {
    expect(m).toMatch(/_reversed$/);
  }
  await mods.locator('label[data-mod="expert"]').click();
  await mods.locator('label[data-mod="nohold"]').click();
  // the engine's with_mods: the mods and the options they change
  let r = await json();
  expect(r.mods).toEqual(['expert', 'nohold']);
  expect(r.hold).toBe(false);
  expect(r.garbage.entry).toBe('instant');
  await mods.locator('label[data-mod="expert"]').click();
  r = await json();
  expect(r.mods).toEqual(['nohold']);
  await mods.locator('label[data-mod="volatile"]').click();
  expect((await json()).mods).toEqual(['nohold', 'volatile']);
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  // export, load another preset, re-import: the same JSON and the same boxes
  const [download] = await Promise.all([page.waitForEvent('download'), editor.locator('#editor-export').click()]);
  const file = testInfo.outputPath('mods.json');
  await download.saveAs(file);
  const text = fs.readFileSync(file, 'utf8');
  await editor.locator('#editor-preset').selectOption('quick-play');
  expect((await json()).mods).toEqual([]);
  await editor.locator('#editor-file').setInputFiles(file);
  await expect(editor.locator('#editor-json')).toHaveValue(text);
  for (const m of ['nohold', 'volatile']) await expect(mods.locator(`input[data-mod="${m}"]`)).toBeChecked();
  await expect(mods.locator('input[data-mod="expert"]')).not.toBeChecked();
  // the engine's messages: a mod listed twice, mods outside Quick Play
  const area = editor.locator('#editor-json');
  await area.fill(text.replace('"mods": [\n    "nohold",', '"mods": [\n    "volatile",\n    "nohold",'));
  await expect(mods.locator('.err')).toHaveText('Volatile is listed twice (allowed: each mod once)');
  await expect(mods.locator('label[data-mod="volatile"]')).toHaveClass(/invalid/);
  await expect(editor.locator('#editor-apply')).toBeDisabled();
  await mods.locator('label[data-mod="volatile"]').click();
  expect((await json()).mods).toEqual(['nohold']);
  await editor.locator('[data-path="mode"] select').selectOption('versus');
  await expect(mods.locator('.err')).toHaveText('only allowed with mode "quickplay"');
  await expect(editor.locator('#editor-apply')).toBeDisabled();
  await editor.locator('[data-path="mode"] select').selectOption('quickplay');
  await expect(editor.locator('#editor-apply')).toBeEnabled();
  // applied: a Quick Play run without hold
  await editor.locator('#editor-apply').click();
  await expect(page.locator('#preset option:checked')).toHaveText('quick-play (edited)');
  await page.waitForFunction(() => window.__arena.state === 'running');
  await page.keyboard.press('KeyC');
  await page.waitForTimeout(100);
  const s = await seat(page);
  expect(s.hold).toBeNull();
  expect(s.zenith).not.toBeNull();
});

test('unclearable rows and wound cells are drawn apart from ordinary garbage', async ({ page }) => {
  await open(page, '?preset=quick-play&seed=7');
  const colours = await page.evaluate(async () => {
    const { Renderer } = await import('./js/render.js');
    const { load } = await import('./js/wasm.js');
    const { pieces } = (await load()).call({ op: 'info' });
    const base = window.__arena.snapshot();
    const rules = {
      board_width: 10, board_height: 20, next_count: 5, mode: 'quickplay', mods: [], levels: null, kickset: 'SRS+',
    };
    const box = document.createElement('div');
    box.style.cssText = 'position:fixed;inset:0;display:flex;background:#000;z-index:10';
    const focus = document.createElement('section');
    box.append(focus, document.createElement('section'));
    document.body.append(box);
    const r = new Renderer(box, focus, box.lastChild, pieces);
    const out = {};
    for (const ch of ['G', 'U', 'W']) {
      const snap = structuredClone(base);
      const s = snap.seats[0];
      s.board = Array.from({ length: 20 }, () => ch.repeat(10));
      s.piece = null;
      s.zenith.wounds = ch === 'W' ? Array(20).fill(3) : [];
      r.setup(snap, rules);
      r.update(snap);
      const c = focus.querySelector('canvas.board');
      const copy = Object.assign(document.createElement('canvas'), { width: c.width, height: c.height });
      const g = copy.getContext('2d', { willReadFrequently: true });
      g.drawImage(c, 0, 0);
      const d = g.getImageData(0, 0, c.width, c.height).data;
      const sum = [0, 0, 0];
      for (let i = 0; i < d.length; i += 4) for (let k = 0; k < 3; k++) sum[k] += d[i + k];
      out[ch] = sum.map((v) => v / (d.length / 4));
    }
    box.remove();
    return out;
  });
  const diff = (a, b) => Math.max(...a.map((v, i) => Math.abs(v - b[i])));
  expect(diff(colours.U, colours.G)).toBeGreaterThan(15);
  expect(diff(colours.W, colours.G)).toBeGreaterThan(5);
  expect(diff(colours.W, colours.U)).toBeGreaterThan(15);
});
