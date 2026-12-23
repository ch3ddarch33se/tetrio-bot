// Whole games and the game controls: top-out, a 40L played to the end by scripted keys, countdown, pause / resume
// (button and Escape), restart (R), seeds.

import { test, expect, open, seat, frames, boards, greedy } from './fixtures.js';

test('a short game played by hard drops ends in a top-out', async ({ page }) => {
  await open(page, '?preset=40l&seed=7&autostart=1');
  for (let i = 0; i < 60 && !(await page.evaluate(() => window.__arena.finished)); i++) {
    await page.keyboard.press('Space');
    await frames(page, 2);
  }
  expect(await page.evaluate(() => window.__arena.finished)).toBe(true);
  const s = await seat(page);
  expect(s.outcome).toBe('topped_out');
  expect(s.alive).toBe(false);
  const overlay = page.locator('.view.big .ov');
  await expect(overlay).toBeVisible();
  await expect(overlay.locator('.t')).toHaveText('TOPPED OUT');
  await expect(page.locator('#start')).toBeEnabled();
  const frame = await page.evaluate(() => window.__arena.frame);
  await page.waitForTimeout(200);
  expect(await page.evaluate(() => window.__arena.frame)).toBe(frame);
});

test('40L: scripted placements clear lines, and the game finishes with its time', async ({ page }) => {
  await open(page, '?preset=40l&seed=7&autostart=1');
  const stats = await page.evaluate(greedy, { frames: 200, w: 10 });
  expect(stats.pieces).toBeGreaterThan(20);
  expect(stats.lines).toBeGreaterThan(0);
  const big = page.locator('.view.big');
  await expect(big.locator('[data-stat="lines"]')).toHaveText(String((await seat(page)).stats.lines));
  await expect(big.locator('[data-objective="lines-left"]')).toHaveText(String(40 - (await seat(page)).stats.lines));
  // carry on to 40 lines
  await page.evaluate(greedy, { frames: 3000, w: 10 });
  const s = await seat(page);
  expect(s.outcome).toBe('cleared');
  expect(s.stats.lines).toBeGreaterThanOrEqual(40);
  expect(await page.evaluate(() => window.__arena.finished)).toBe(true);
  await expect(big.locator('.ov .t')).toHaveText('CLEAR!');
  await expect(big.locator('.ov .v')).toHaveText(/^\d+:\d\d\.\d{3}$/);
  await expect(big.locator('.ov .v')).toHaveText(await big.locator('[data-stat="time"]').textContent());
});

test('Start counts down 3-2-1, then the game runs', async ({ page }) => {
  await open(page, '?preset=40l&seed=7');
  const overlay = page.locator('.view.big .ov .t');
  await expect(overlay).toHaveText('READY');
  expect(await page.evaluate(() => window.__arena.frame)).toBe(0);
  await page.locator('#start').click();
  const seen = await page.evaluate(async () => {
    const out = [];
    while (window.__arena.state !== 'running') {
      const t = document.querySelector('.view.big .ov .t')?.textContent;
      if (t && out.at(-1) !== t) out.push(t);
      await new Promise(requestAnimationFrame);
    }
    return out;
  });
  expect(seen).toEqual(['3', '2', '1']);
  await expect(page.locator('.view.big .ov')).toBeHidden();
  await frames(page, 10);
  expect((await seat(page)).piece).not.toBeNull();
});

test('pause and resume with Escape and the button; R restarts with a countdown', async ({ page }) => {
  await open(page, '?preset=40l&seed=7&autostart=1');
  await frames(page, 30);
  await page.keyboard.press('Escape');
  await expect(page.locator('.view.big .ov .t')).toHaveText('PAUSED');
  expect(await page.evaluate(() => window.__arena.state)).toBe('paused');
  const paused = await page.evaluate(() => window.__arena.frame);
  await page.waitForTimeout(300);
  expect(await page.evaluate(() => window.__arena.frame)).toBe(paused);
  await expect(page.locator('#pause')).toHaveText('Resume');
  await page.keyboard.press('Escape');
  await frames(page, 10);
  expect(await page.evaluate(() => window.__arena.frame)).toBeGreaterThanOrEqual(paused + 10);
  await page.locator('#pause').click();
  expect(await page.evaluate(() => window.__arena.state)).toBe('paused');
  await page.locator('#pause').click();
  expect(await page.evaluate(() => window.__arena.state)).toBe('running');
  // restart: a new match of the same seed, after a countdown
  const queue = (await seat(page)).queue;
  await page.keyboard.press('Space');
  await page.keyboard.press('KeyR');
  await expect(page.locator('.view.big .ov .t')).toHaveText(/^[321]$/);
  expect(await page.evaluate(() => window.__arena.state)).toBe('countdown');
  expect(await page.evaluate(() => window.__arena.frame)).toBe(0);
  await page.waitForFunction(() => window.__arena.state === 'running');
  await frames(page, 2);
  const s = await seat(page);
  expect(s.stats.pieces).toBe(0);
  expect(s.queue.length).toBe(queue.length);
});

test('Reset makes a new match that waits for Start', async ({ page }) => {
  await open(page, '?preset=40l&seed=7&autostart=1');
  await frames(page, 20);
  await page.locator('#reset').click();
  expect(await page.evaluate(() => window.__arena.state)).toBe('ready');
  expect(await page.evaluate(() => window.__arena.frame)).toBe(0);
  await expect(page.locator('.view.big .ov .t')).toHaveText('READY');
});

test('the same seed gives the same pieces; another seed other pieces; blank is random', async ({ page }) => {
  const pieces = async (query) => {
    await open(page, query);
    await frames(page, 2);
    const s = await seat(page);
    return s.piece.piece + s.queue.join('');
  };
  const a = await pieces('?preset=40l&seed=4242&autostart=1');
  const b = await pieces('?preset=40l&seed=4242&autostart=1');
  const c = await pieces('?preset=40l&seed=4243&autostart=1');
  expect(a).toBe(b);
  expect(c).not.toBe(a);
  await open(page, '?preset=40l');
  await expect(page.locator('#seed')).toHaveValue('');
  await expect(page.locator('#status')).toHaveText(/^seed \d+ · frame 0$/);
  // the seed field takes effect on the next game
  await page.locator('#seed').fill('4242');
  await page.locator('#reset').click();
  await expect(page.locator('#status')).toHaveText('seed 4242 · frame 0');
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.state === 'running');
  await frames(page, 2);
  const s = await seat(page);
  expect(s.piece.piece + s.queue.join('')).toBe(a);
  // a bad seed is refused and marked
  await page.locator('#seed').fill('12x');
  await page.locator('#reset').click();
  await expect(page.locator('#seed')).toHaveClass(/invalid/);
  expect((await boards(page)).length).toBe(1);
});

test('a seed typed before Start is the seed of the game that starts', async ({ page }) => {
  await open(page, '?preset=40l');
  await expect(page.locator('#status')).toHaveText(/^seed \d+ · frame 0$/);
  const random = (await page.locator('#status').textContent()).split(' ')[1];
  const typed = random === '4242' ? '4243' : '4242';
  await page.locator('#seed').fill(typed);
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.state === 'running');
  await expect(page.locator('#status')).toHaveText(new RegExp(`^seed ${typed} · `));
});

test('the game pauses when the tab is hidden', async ({ page }) => {
  await open(page, '?preset=40l&seed=7&autostart=1');
  await frames(page, 5);
  await page.keyboard.down('ArrowLeft');
  await page.evaluate(() => {
    Object.defineProperty(document, 'hidden', { value: true, configurable: true });
    document.dispatchEvent(new Event('visibilitychange'));
  });
  expect(await page.evaluate(() => window.__arena.state)).toBe('paused');
  await expect(page.locator('.view.big .ov .t')).toHaveText('PAUSED');
  const frame = await page.evaluate(() => window.__arena.frame);
  await page.waitForTimeout(200);
  expect(await page.evaluate(() => window.__arena.frame)).toBe(frame);
  await page.keyboard.up('ArrowLeft');
});
