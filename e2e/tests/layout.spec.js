// The multi-board layout (FFA with you in seat 0 and realtime bots): one large board plus a grid of small ones, every
// board drawn, nothing overlapping, from 1280×720 down to 900 px wide and back while the game runs; canvases follow
// devicePixelRatio. Sixteen bots in turbo to the end: sixteen boards, fifteen KOs and a winner.

import { test, expect, open, boards, frames } from './fixtures.js';

function overlaps(a, b) {
  return a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
}

/** Every one of `n` boards drawn (`drawn`: 'ink' = piece colours, 'cells' = any matrix cell, dimmed ones too) at
 *  its CSS size in device pixels, none overlapping, nothing wider than the window. */
async function check(page, n, drawn = 'ink') {
  const list = await boards(page);
  expect(list.map((b) => b.seat).sort((x, y) => x - y)).toEqual([...Array(n).keys()]);
  for (const b of list) expect(b[drawn], `seat ${b.seat} is drawn`).toBeGreaterThan(0);
  const dpr = await page.evaluate(() => window.devicePixelRatio);
  for (const b of list) expect(b.width, `seat ${b.seat}'s backing store`).toBe(Math.round(b.cssWidth * dpr));
  for (let i = 0; i < list.length; i++) {
    for (let j = i + 1; j < list.length; j++) {
      expect(overlaps(list[i].rect, list[j].rect), `seats ${list[i].seat} and ${list[j].seat} overlap`).toBe(false);
    }
  }
  const width = await page.evaluate(() => document.documentElement.clientWidth);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
  for (const b of list) expect(b.rect.right).toBeLessThanOrEqual(width);
  return list;
}

for (const n of [2, 6, 16]) {
  test(`${n} seats: every board renders, no overlap, resizes down to 900 px`, async ({ page }) => {
    await open(page, `?mode=ffa&human=1&bots=${n}&preset=tetra-league-s2&seed=5&autostart=1`);
    await frames(page, 30);
    const big = await check(page, n);
    const focus = big.find((b) => b.seat === 0);
    for (const b of big) if (b.seat !== 0) expect(b.cssWidth).toBeLessThanOrEqual(focus.cssWidth);
    // at 1280×720 everything fits without scrolling
    expect(await page.evaluate(() => {
      const s = document.getElementById('stage');
      return s.scrollHeight <= s.clientHeight + 1 && s.scrollWidth <= s.clientWidth + 1;
    })).toBe(true);
    // targeting badges (versus: every seat targets someone)
    await expect(page.locator('.view.big .badge.tgt')).toHaveText(/^→ /);
    await page.setViewportSize({ width: 900, height: 720 });
    await frames(page, 10);
    const narrow = await check(page, n);
    expect(narrow.find((b) => b.seat === 0).cssWidth).toBeLessThanOrEqual(focus.cssWidth);
    await page.setViewportSize({ width: 1000, height: 600 });
    await frames(page, 10);
    const low = await check(page, n);
    expect(low.find((b) => b.seat === 0).cssWidth).toBeLessThan(focus.cssWidth);
    // and back: the boards grow to their first size again
    await page.setViewportSize({ width: 1280, height: 720 });
    await frames(page, 10);
    const again = await check(page, n);
    expect(again.map((b) => [b.seat, b.cssWidth])).toEqual(big.map((b) => [b.seat, b.cssWidth]));
    expect(await page.evaluate(() => window.__arena.state)).toBe('running');
  });
}

test('16 bots in turbo to the end: sixteen boards, fifteen KOs, one winner', async ({ page }) => {
  await open(page, '?mode=ffa&bots=16&preset=royale&seed=9&turbo=1&nodes=300&autostart=1');
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 80_000 });
  const { ranks, winner } = await page.evaluate(() => ({ ranks: window.__arena.ranks, winner: window.__arena.winner }));
  expect([...ranks].sort((a, b) => a - b)).toEqual([...Array(16)].map((_, i) => i + 1));
  expect(ranks[winner]).toBe(1);
  await check(page, 16, 'cells');
  await expect(page.locator('.view .ov .t', { hasText: 'KO' })).toHaveCount(15);
  await expect(page.locator(`.view[data-seat="${winner}"] .ov .t`)).toHaveText('WINNER');
  for (let i = 0; i < 16; i++) {
    await expect(page.locator(`.view[data-seat="${i}"] .ov .v`)).toHaveText(`#${ranks[i]}`);
  }
});

test('a KO shows on the board with its rank, the winner on the last one', async ({ page }) => {
  await open(page, '?mode=human&preset=tetra-league-s2&seed=5&autostart=1');
  while (!(await page.evaluate(() => window.__arena.finished))) {
    await page.keyboard.press('Space');
    await frames(page, 2);
  }
  await expect(page.locator('.view.big .ov .t')).toHaveText('KO');
  await expect(page.locator('.view.big .ov .v')).toHaveText('#2');
  await expect(page.locator('.view.small .ov .t')).toHaveText('WINNER');
  expect(await page.evaluate(() => [window.__arena.ranks, window.__arena.winner])).toEqual([[2, 1], 1]);
  await expect(page.locator('#result')).toHaveText('The bot wins by KO');
});

test.describe('high DPI', () => {
  test.use({ deviceScaleFactor: 2 });
  test('board canvases have device-pixel backing stores', async ({ page }) => {
    await open(page, '?mode=human&preset=40l&seed=5&autostart=1');
    await frames(page, 5);
    for (const b of await boards(page)) {
      expect(b.width).toBe(Math.round(b.cssWidth * 2));
      expect(b.ink).toBeGreaterThan(0);
    }
  });
});
