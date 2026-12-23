// Every preset the engine reports (info, fetched in the global setup) loads in Solo and runs 300 frames.

import { test, expect, open, boards, PRESETS } from './fixtures.js';

test('the preset list comes from the live info op', () => {
  expect(PRESETS.length).toBeGreaterThan(0);
  expect(PRESETS).toContain('40l');
  expect(PRESETS).toContain('quick-play');
});

for (const name of PRESETS) {
  test(`preset ${name}: loads in Solo and runs 300 frames`, async ({ page }) => {
    await open(page, `?mode=solo&preset=${encodeURIComponent(name)}&seed=7&autostart=1&maxframes=300`);
    await expect(page.locator('#preset')).toHaveValue(name);
    await expect(page.locator('#tabs [aria-selected="true"]')).toHaveText('Solo');
    await page.waitForFunction(() => window.__arena.frame >= 300 || window.__arena.finished);
    const snap = await page.evaluate(() => window.__arena.snapshot());
    expect(snap.seats).toHaveLength(1);
    expect(snap.frame).toBe(300);
    expect(snap.seats[0].alive).toBe(true);
    expect(await page.evaluate(() => window.__arena.state)).toBe('stopped');
    const [board] = await boards(page);
    expect(board.ink).toBeGreaterThan(0);
    // the objective, timer, score and level the preset has
    const big = page.locator('.view.big');
    await expect(big.locator('[data-stat="time"]')).toHaveText('0:05.000');
    const o = snap.seats[0].objective;
    if (o?.kind === 'lines') await expect(big.locator('[data-objective="lines-left"]')).toHaveText(String(o.target));
    if (o?.kind === 'timed') await expect(big.locator('[data-objective="time-left"]')).toHaveText(/^\d+:\d\d\.\d\d$/);
    if (o?.kind === 'timed') expect(o.left).toBe(o.target - 300);
    if (snap.seats[0].zen) await expect(big.locator('[data-objective="zen-level"]')).toHaveText('1');
    const z = snap.seats[0].zenith;
    if (z) await expect(big.locator('[data-objective="altitude"]')).toHaveText(`${z.altitude.toFixed(1)} m`);
    if (z) await expect(big.locator('[data-objective="floor"]')).toHaveText(String(z.floor));
    const solo = await page.evaluate(() => document.querySelector('[data-stat="score"]').hidden === false);
    expect(solo).toBe(snap.seats[0].objective !== null || snap.seats[0].zen !== null);
  });
}
