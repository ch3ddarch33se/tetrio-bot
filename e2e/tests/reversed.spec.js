// Quick Play with each reversed mod (the list comes from info: `enums.reversed_mods`), chosen in the rule editor and
// played; and starting maps edited as text in the rule editor, checked by the engine, round-tripped through export
// and import, and drawn on the board from frame 0.

import fs from 'node:fs';
import { test, expect, open, seat, REVERSED_MODS } from './fixtures.js';

/** Runs in the page: hard drops `n` pieces spread over the board (shifted −4, −2, 0, 2, 4 columns in turn), any
 *  gravity. Returns the frame and the seat's piece count. */
async function spread(n) {
  const a = window.__arena;
  const tap = (code) => {
    a.pressKey(code, true);
    a.pressKey(code, false);
  };
  const next = () => new Promise(requestAnimationFrame);
  for (let i = 0; i < n && a.state === 'running'; i++) {
    const pieces = a.snapshot().seats[0].stats.pieces;
    const f = a.frame;
    while (a.state === 'running' && a.frame < f + 4) await next();
    const shift = [-4, -2, 0, 2, 4][i % 5];
    for (let k = 0; k < Math.abs(shift); k++) tap(shift < 0 ? 'ArrowLeft' : 'ArrowRight');
    tap('Space');
    while (a.state === 'running' && a.snapshot().seats[0].stats.pieces === pieces) await next();
  }
  return { frame: a.frame, pieces: a.snapshot().seats[0].stats.pieces };
}

test('the reversed mods list comes from info', () => {
  expect(REVERSED_MODS).toHaveLength(8);
});

for (const mod of REVERSED_MODS) {
  test(`Quick Play with ${mod} starts and runs`, async ({ page }) => {
    await open(page, '?preset=quick-play&seed=5');
    await page.locator('#edit-rules').click();
    const editor = page.locator('#editor');
    const mods = editor.locator('fieldset[data-path="mods"]');
    await expect(mods.locator(`label[data-mod="${mod}"]`)).toHaveAttribute('data-reversed', '');
    await mods.locator(`label[data-mod="${mod}"]`).click();
    const rules = JSON.parse(await editor.locator('#editor-json').inputValue());
    expect(rules.mods).toEqual([mod]);
    await expect(editor.locator('#editor-errors li')).toHaveCount(0);
    await editor.locator('#editor-apply').click();
    await page.waitForFunction(() => window.__arena.state === 'running', null, { timeout: 10_000 });
    const run = await page.evaluate(spread, 12);
    expect(run.pieces).toBeGreaterThanOrEqual(10);
    const snap = await page.evaluate(() => window.__arena.snapshot());
    expect(snap.frame).toBeGreaterThanOrEqual(40);
    expect([snap.width, snap.height]).toEqual([rules.board_width, rules.board_height]);
    const s = snap.seats[0];
    expect(s.zenith).not.toBeNull();
    expect(s.stats.pieces).toBeGreaterThan(0);
    // the board is drawn with the rules' rows (Volatile reversed: 14)
    const rows = await page.locator('.view.big canvas.board').evaluate((c) => Number(c.dataset.rows));
    expect(rows).toBe(rules.board_height);
    if (mod === 'volatile_reversed') expect(rows).toBe(14);
  });
}

test('a reversed mod with another mod: the engine refuses it and the editor shows why', async ({ page }) => {
  await open(page, '?preset=quick-play&seed=5');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  const mods = editor.locator('fieldset[data-path="mods"]');
  await mods.locator('label[data-mod="expert"]').click();
  await mods.locator('label[data-mod="gravity_reversed"]').click();
  expect(JSON.parse(await editor.locator('#editor-json').inputValue()).mods).toEqual(['expert', 'gravity_reversed']);
  await expect(mods.locator('.err')).toHaveText('GravityReversed is played alone (allowed: a reversed mod as the only mod)');
  await expect(mods.locator('label[data-mod="gravity_reversed"]')).toHaveClass(/invalid/);
  await expect(editor.locator('#editor-apply')).toBeDisabled();
  await mods.locator('label[data-mod="expert"]').click();
  await expect(mods.locator('.err')).toHaveText('');
  await expect(editor.locator('#editor-apply')).toBeEnabled();
});

const MAP = 'I_____OO__I____#OO##I#####_###I####_####';

test('the rule editor edits a starting map as text and round-trips it; the board starts from it', async ({ page }, testInfo) => {
  await open(page, '?preset=tetra-league-s2&seed=3');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  const json = async () => JSON.parse(await editor.locator('#editor-json').inputValue());
  const map = editor.locator('fieldset[data-path="map"]');
  const area = map.locator('textarea');
  await expect(area).toHaveValue('');
  // the engine's messages, shown next to the field
  await area.fill('abc');
  expect((await json()).map).toBe('abc');
  await expect(map.locator('.err')).toHaveText('3 cells is not a multiple of the board width 10 (the client ignores such a map)');
  await expect(area).toHaveClass(/invalid/);
  await expect(editor.locator('#editor-apply')).toBeDisabled();
  await area.fill('@_________');
  await expect(map.locator('.err')).toHaveText("'@' (a perma garbage cell) is not supported (allowed: _, #, z l o s i j t)");
  await area.fill(MAP);
  await expect(map.locator('.err')).toHaveText('');
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  expect((await json()).map).toBe(MAP);
  // one board row per line: the text area is as wide as ten characters
  const lines = await area.evaluate((a) => Math.round(a.scrollHeight / parseFloat(getComputedStyle(a).lineHeight)));
  expect(lines).toBeGreaterThanOrEqual(4);
  // export, load another preset, re-import: the same JSON and the same map text
  const [download] = await Promise.all([page.waitForEvent('download'), editor.locator('#editor-export').click()]);
  const file = testInfo.outputPath('map.json');
  await download.saveAs(file);
  const text = fs.readFileSync(file, 'utf8');
  expect(JSON.parse(text).map).toBe(MAP);
  await editor.locator('#editor-preset').selectOption('tetra-league-s2');
  await expect(area).toHaveValue('');
  await editor.locator('#editor-file').setInputFiles(file);
  await expect(editor.locator('#editor-json')).toHaveValue(text);
  await expect(area).toHaveValue(MAP);
  // the raw JSON edits the same field
  await editor.locator('#editor-json').fill(text.replace(MAP, 'x'.repeat(10)));
  await expect(map.locator('.err')).toHaveText("'x' is not a map cell (allowed: _, #, z l o s i j t)");
  await editor.locator('#editor-json').fill(text);
  await expect(area).toHaveValue(MAP);
  // applied: both boards start from the map (bottom row first) and draw it
  await editor.locator('#editor-apply').click();
  await expect(page.locator('#preset option:checked')).toHaveText('tetra-league-s2 (edited)');
  const s = await seat(page);
  expect(s.board.slice(0, 5)).toEqual(['IGGGG.GGGG', 'IGGGGG.GGG', 'I....GOOGG', 'I.....OO..', '..........']);
  const drawn = await page.locator('.view.big canvas.board').evaluate((c) => {
    const copy = Object.assign(document.createElement('canvas'), { width: c.width, height: c.height });
    const g = copy.getContext('2d', { willReadFrequently: true });
    g.drawImage(c, 0, 0);
    const { cell, x0, y0, rows } = c.dataset;
    const px = (x, y) => [...g.getImageData(Number(x0) + x * cell + (cell >> 1), Number(y0) + (rows - 1 - y) * cell + (cell >> 1), 1, 1).data];
    return { i: px(0, 0), o: px(6, 3), g: px(1, 0), empty: px(5, 0) };
  });
  const sat = ([r, g, b]) => Math.max(r, g, b) - Math.min(r, g, b);
  expect(drawn.i[2]).toBeGreaterThan(150); // I: cyan
  expect(drawn.o[0]).toBeGreaterThan(150); // O: yellow
  expect(drawn.o[2]).toBeLessThan(150);
  expect(sat(drawn.g)).toBeLessThan(40); // garbage: grey
  expect(drawn.g[0]).toBeGreaterThan(60);
  expect(Math.max(...drawn.empty.slice(0, 3))).toBeLessThan(40); // the hole stays empty
});
