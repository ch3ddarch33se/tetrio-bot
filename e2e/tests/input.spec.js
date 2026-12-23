// Human input through real keyboard events (default binds): moves, rotations, soft / hard drop, hold, DAS, and
// keys that must not reach the game (typing in the seed field, keys held through a blur).

import { test, expect, open, seat, frames, bbox } from './fixtures.js';

// 40L, seed 3: the first piece is a T (spawn: flat side down, bump up), gravity 0.02 G.
const T_GAME = '?preset=40l&seed=3&autostart=1';

async function piece(page) {
  const p = (await seat(page)).piece;
  return { ...p, box: bbox(p.cells) };
}

test('left / right move the piece one cell per press', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const start = (await piece(page)).box.x0;
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => (await piece(page)).box.x0).toBe(start - 1);
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await expect.poll(async () => (await piece(page)).box.x0).toBe(start + 1);
});

test('rotate CW / CCW / 180 change the T as SRS says', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const spawn = await piece(page);
  expect(spawn.piece).toBe('T');
  expect(spawn.box.x1 - spawn.box.x0).toBe(2); // 3 wide, 2 tall
  await page.keyboard.press('ArrowUp'); // rotate CW: 2 wide, 3 tall, bump to the right
  await expect.poll(async () => (await piece(page)).box.y1 - (await piece(page)).box.y0).toBe(2);
  const cw = await piece(page);
  expect(cw.box.x1 - cw.box.x0).toBe(1);
  expect(cw.box.x0).toBe(spawn.box.x0 + 1);
  await page.keyboard.press('KeyZ'); // rotate CCW: back to spawn
  await expect.poll(async () => (await piece(page)).box.x1 - (await piece(page)).box.x0).toBe(2);
  await page.keyboard.press('KeyA'); // rotate 180: flat side up, bump down
  await expect
    .poll(async () => {
      const p = await piece(page);
      return p.cells.filter((v, i) => i % 2 === 1 && v === p.box.y0).length;
    })
    .toBe(1);
  expect((await piece(page)).piece).toBe('T');
});

test('soft drop falls faster than gravity, hard drop locks at the bottom', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const before = await piece(page);
  const f0 = await page.evaluate(() => window.__arena.frame);
  await page.keyboard.down('ArrowDown');
  await page.waitForTimeout(700);
  await page.keyboard.up('ArrowDown');
  const after = await piece(page);
  const elapsed = (await page.evaluate(() => window.__arena.frame)) - f0;
  // gravity 0.02 G alone moves the piece elapsed / 50 rows; soft drop (sdf 6) six times that
  expect(before.box.y0 - after.box.y0).toBeGreaterThanOrEqual(Math.max(3, Math.floor((elapsed * 0.12) / 2)));
  await page.keyboard.press('Space');
  await expect.poll(async () => (await seat(page)).stats.pieces).toBe(1);
  const s = await seat(page);
  const cells = s.board.join('').replaceAll('.', '');
  expect(cells).toBe('TTTT');
  expect(s.board[0].includes('T')).toBe(true);
  await expect(page.locator('.view.big [data-stat="pieces"]')).toHaveText('1');
});

test('hold swaps the piece and locks until the next one', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const s0 = await seat(page);
  expect(s0.hold).toBeNull();
  await page.keyboard.press('KeyC');
  await expect.poll(async () => (await seat(page)).hold).toBe('T');
  const s1 = await seat(page);
  expect(s1.piece.piece).toBe(s0.queue[0]);
  expect(s1.hold_locked).toBe(true);
  await page.keyboard.press('KeyC'); // refused while locked
  await frames(page, 3);
  expect((await seat(page)).piece.piece).toBe(s0.queue[0]);
  await page.keyboard.press('Space');
  await expect.poll(async () => (await seat(page)).hold_locked).toBe(false);
});

test('holding a direction auto-shifts to the wall (DAS)', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const width = await page.evaluate(() => window.__arena.snapshot().width);
  await page.keyboard.down('ArrowRight');
  await page.waitForTimeout(450);
  await expect.poll(async () => (await piece(page)).box.x1).toBe(width - 1);
  await page.keyboard.up('ArrowRight');
  await page.keyboard.down('ArrowLeft');
  await expect.poll(async () => (await piece(page)).box.x0).toBe(0);
  await page.keyboard.up('ArrowLeft');
});

test('typing in the seed field never moves the piece', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const before = await piece(page);
  await page.locator('#seed').focus();
  for (const k of ['ArrowLeft', 'ArrowLeft', 'Space', 'KeyC', 'ArrowUp']) await page.keyboard.press(k);
  await frames(page, 5);
  const after = await piece(page);
  expect(after.box.x0).toBe(before.box.x0);
  expect(after.piece).toBe('T');
  expect((await seat(page)).stats.pieces).toBe(0);
  expect(await page.evaluate(() => window.__arena.state)).toBe('running');
});

test('a blur releases the held keys (no auto-shift afterwards)', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  const start = (await piece(page)).box.x0;
  await page.keyboard.down('ArrowLeft');
  // blur as soon as the first shift shows, long before DAS (10 frames) would start repeating
  await page.evaluate(async (start) => {
    const x0 = () => Math.min(...window.__arena.snapshot().seats[0].piece.cells.filter((_, i) => i % 2 === 0));
    while (x0() !== start - 1) await new Promise(requestAnimationFrame);
    window.dispatchEvent(new Event('blur'));
  }, start);
  await page.waitForTimeout(500); // well past DAS (10 frames)
  expect((await piece(page)).box.x0).toBe(start - 1);
  await page.keyboard.up('ArrowLeft');
});
