// Settings and their effect on play: controls.json's shape, key codes and handling (the shipped file included),
// the Controls panel's file errors and mid-game handling notice, partial rules from the editor, the PPS slider (at
// once for realtime bots), bot settings changed mid-game (from the next game) and per seat, realtime pacing against
// match_run (a training level's uneven pace too), FFA targeting through the cooldown, game keys after using a select,
// small and narrow windows, and realtime bots on a 20G level.

import fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import { test, expect, open, seat, frames, boards, bbox, seedWeights, DEFAULT_CONTROLS } from './fixtures.js';

const T_GAME = '?preset=40l&seed=3&autostart=1';
const piece = async (page) => bbox((await seat(page)).piece.cells);

/** Waits for the end of a run (finished, stopped at maxframes or failed) and returns the state. */
async function settle(page, timeout = 60_000) {
  await page.waitForFunction(() => ['finished', 'stopped', 'failed'].includes(window.__arena.state), null, { timeout });
  return page.evaluate(() => window.__arena.state);
}

/** Frames from pressing `code` (held) until seat 0's piece touches the right wall. */
const framesToWall = (page, code = 'ArrowRight') =>
  page.evaluate(async (code) => {
    const a = window.__arena;
    const right = () => Math.max(...a.snapshot().seats[0].piece.cells.filter((_, i) => i % 2 === 0));
    const f0 = a.frame;
    a.pressKey(code, true);
    while (right() < a.snapshot().width - 1) await new Promise(requestAnimationFrame);
    const n = a.frame - f0;
    a.pressKey(code, false);
    return n;
  }, code);

test.describe('controls.json', () => {
  test('a JSON array: the engine message in a banner, the app starts with the defaults', async ({ page }) => {
    await page.route('**/controls.json', (route) => route.fulfill({ json: [] }));
    await open(page, T_GAME);
    await expect(page.locator('.banner.config .text')).toContainText(
      'controls.json: invalid type: sequence, expected an object',
    );
    await frames(page, 2);
    const { x0 } = await piece(page);
    await page.keyboard.press('ArrowLeft');
    await expect.poll(async () => (await piece(page)).x0).toBe(x0 - 1);
    expect(await page.evaluate(() => window.__arena.seats[0].handling)).toEqual(DEFAULT_CONTROLS.handling);
  });

  test('a misspelled key code is refused with its name', async ({ page }) => {
    const keys = { ...DEFAULT_CONTROLS.keys, hold: ['Keyc'] };
    await page.route('**/controls.json', (route) => route.fulfill({ json: { ...DEFAULT_CONTROLS, keys } }));
    await open(page, T_GAME);
    await expect(page.locator('.banner.config .text')).toContainText('controls.json: keys.hold: "Keyc" is not a key code');
    await page.locator('#open-controls').click();
    await expect(page.locator('#controls-source')).toContainText('defaults');
  });

  test('its handling reaches the game: DAS 1 / ARR 0 reaches the wall at once, the defaults take DAS frames', async ({ page }) => {
    const fast = { ...DEFAULT_CONTROLS.handling, das: 1, arr: 0 };
    await page.route('**/controls.json', (route) => route.fulfill({ json: { ...DEFAULT_CONTROLS, handling: fast } }));
    await open(page, T_GAME);
    expect(await page.evaluate(() => window.__arena.seats[0].handling)).toEqual(fast);
    await frames(page, 2);
    expect(await framesToWall(page)).toBeLessThan(DEFAULT_CONTROLS.handling.das / 2);
  });

  test('the defaults: holding takes at least DAS frames', async ({ page }) => {
    await open(page, T_GAME);
    await frames(page, 2);
    expect(await framesToWall(page)).toBeGreaterThanOrEqual(DEFAULT_CONTROLS.handling.das);
  });
});

test.describe('the shipped controls.json', () => {
  test.use({ shippedControls: true });
  test('is valid and is what the game uses', async ({ page }) => {
    const shipped = JSON.parse(fs.readFileSync(fileURLToPath(new URL('../../controls.json', import.meta.url)), 'utf8'));
    await open(page, T_GAME);
    await expect(page.locator('.banner')).toHaveCount(0);
    expect(await page.evaluate(() => window.__arena.seats[0].handling)).toEqual(shipped.handling);
    await page.locator('#open-controls').click();
    await expect(page.locator('#controls-source')).toHaveText(/controls\.json/);
    await expect(page.locator('#controls-source')).not.toContainText('defaults');
  });
});

test('Controls panel: a refused file\'s error goes once the panel is edited', async ({ page }, testInfo) => {
  await open(page);
  await page.locator('#open-controls').click();
  const panel = page.locator('#controls');
  const file = testInfo.outputPath('bad.json');
  fs.writeFileSync(file, JSON.stringify({ handling: { das: 25 } }));
  await panel.locator('#controls-file').setInputFiles(file);
  await expect(panel.locator('#controls-errors')).toContainText('bad.json: handling.das: 25 is out of range');
  await panel.locator('[name="handling.das"]').fill('8');
  await expect(panel.locator('#controls-errors li')).toHaveCount(0);
  await expect(panel.locator('#controls-apply')).toBeEnabled();
});

test('Controls panel mid-game: new handling waits for the next game (with a notice), new binds apply now', async ({ page }) => {
  await open(page, T_GAME);
  await frames(page, 2);
  await page.locator('#open-controls').click();
  const panel = page.locator('#controls');
  await panel.locator('[name="handling.das"]').fill('4');
  await panel.locator('#controls-apply').click();
  await expect(page.locator('#status')).toContainText('the new handling applies from the next game');
  expect((await page.evaluate(() => window.__arena.seats[0].handling)).das).toBe(DEFAULT_CONTROLS.handling.das);
  await page.locator('#reset').click();
  expect((await page.evaluate(() => window.__arena.seats[0].handling)).das).toBe(4);
});

test('rule editor: partial rules are completed with the defaults and applied', async ({ page }) => {
  await open(page, '?preset=40l&seed=3');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  await editor.locator('#editor-json').fill('{"board_width": 6}');
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  await editor.locator('#editor-apply').click();
  await expect(editor).toBeHidden();
  await page.waitForFunction(() => window.__arena.state === 'running');
  await frames(page, 30);
  const s = await page.evaluate(() => window.__arena.snapshot());
  expect(s.width).toBe(6);
  expect(s.seats[0].queue.length).toBe(5); // next_count's default
  expect((await boards(page))[0].ink).toBeGreaterThan(0);
});

test('PPS slider: sets the realtime pace, and a change mid-game applies at once without a new match', async ({ page }) => {
  await open(page, '?mode=solo&human=0&preset=40l&seed=3&profile=easy&nodes=300');
  const slider = page.locator('#pps');
  await slider.fill('2'); // 1 PPS
  await expect(page.locator('.pps-value')).toHaveText('1');
  expect(await page.evaluate(() => window.__arena.seats[0].pps)).toBe(1);
  await page.evaluate(() => window.__arena.start());
  await page.waitForFunction(() => window.__arena.frame >= 180);
  const slow = (await seat(page)).stats.pieces;
  expect(slow).toBeGreaterThanOrEqual(2);
  expect(slow).toBeLessThanOrEqual(4);
  const f = await page.evaluate(() => window.__arena.frame);
  await slider.fill('61'); // as fast as it thinks
  await expect(page.locator('.pps-value')).toHaveText('max');
  // 8 more pieces within 60 frames (1 PPS would take 8 s); the frame goes on from the same match
  await page.waitForFunction((n) => window.__arena.snapshot().seats[0].stats.pieces >= n, slow + 8);
  const g = await page.evaluate(() => window.__arena.frame);
  expect(g).toBeGreaterThan(f);
  expect(g).toBeLessThan(f + 60);
});

test('bot settings: each Duel seat its own level and weights; a change mid-game applies from the next game', async ({ page }) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3');
  const levels = await page.locator('#profile option').evaluateAll((o) => o.map((x) => x.value));
  const sets = await page.locator('#weights-b option').evaluateAll((o) => o.map((x) => x.value).filter(Boolean));
  const a = await page.locator('#profile').inputValue();
  const b = levels.find((l) => l !== a);
  await page.locator('#profile-b').selectOption(b);
  await page.locator('#weights-b').selectOption(sets[0]);
  const used = () => page.evaluate(() => window.__arena.seats.map((s) => [s.profile, s.weights ?? null]));
  expect(await used()).toEqual([
    [a, null],
    [b, sets[0]],
  ]);
  // mid-game, once both bots have placed a piece (the game is under way, not just started): nothing restarts, the
  // notice says when it applies
  await page.evaluate(() => window.__arena.start());
  await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces >= 1));
  await frames(page, 30);
  const f = await page.evaluate(() => window.__arena.frame);
  await page.locator('#profile').selectOption(b);
  await expect(page.locator('#status')).toContainText('the new settings apply from the next game');
  await frames(page, 10);
  expect(await page.evaluate(() => window.__arena.frame)).toBeGreaterThan(f);
  expect((await used())[0]).toEqual([a, null]);
  await page.locator('#reset').click();
  expect(await used()).toEqual([
    [b, null],
    [b, sets[0]],
  ]);
});

/** Plays the match of `url` in turbo, then in realtime on a fake clock, and expects the same game: returns the
 *  turbo stats per seat. */
async function realtimeIsTurbo(page, url) {
  // the hand-set seed sets: a game that is still under way at its frame limit whatever tuned sets the project ships
  await seedWeights(page);
  await open(page, `${url}&turbo=1&autostart=1`);
  expect(await settle(page)).toBe('stopped');
  const stats = () => page.evaluate(() => window.__arena.snapshot().seats.map((s) => s.stats));
  const turbo = await stats();
  // Realtime, independent of the machine's load: the page's clock (requestAnimationFrame, performance.now) is
  // Playwright's and moves one animation frame (16 ms, at most one game frame) at a time, and every bot request is
  // answered before the next one (as e2e/arena-loop.test.mjs does in node; a request the pool holds until its worker
  // is up counts as the worker's hello, answered by its reply without a bot id: {up}, or the load error): the
  // realtime loop's pacing then plays the turbo game, lock for lock.
  await page.addInitScript(() => {
    window.__requests = 0;
    const Base = window.Worker;
    window.Worker = class extends Base {
      constructor(...args) {
        super(...args);
        this.addEventListener('message', (e) => {
          if (e.data?.seq !== undefined || e.data?.id === undefined) window.__requests--;
        });
      }
      postMessage(message, ...rest) {
        if (message?.seq !== undefined || message?.hello) window.__requests++;
        super.postMessage(message, ...rest);
      }
    };
  });
  await page.clock.install({ time: 0 });
  await open(page, url);
  await page.clock.pauseAt(10_000);
  await page.evaluate(() => window.__arena.start());
  const state = () => page.evaluate(() => (window.__requests > 0 ? 'waiting' : window.__arena.state));
  for (let step = 0; step < 2000; step++) {
    let s;
    while ((s = await state()) === 'waiting');
    if (s !== 'running') break;
    await page.clock.runFor(16);
  }
  expect(await page.evaluate(() => window.__arena.state)).toBe('stopped');
  expect(await page.evaluate(() => window.__arena.rejected)).toBe(0);
  expect(await stats()).toEqual(turbo);
  return turbo;
}

test('realtime pacing matches match_run: a duel at 3.5 PPS on a fake clock is the turbo game', async ({ page }) => {
  const turbo = await realtimeIsTurbo(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&nodes=300&pps=3.5&maxframes=600');
  // ⌈60 / 3.5⌉ = 18 frames a piece allow 34 pieces in 600 frames; easy's finesse errors (finesse_error 0.2) cost
  // their keys' time before the next piece (`tb_bot::frames_after_lock`), in turbo and in realtime alike: fewer
  for (const s of turbo) expect(s.pieces).toBeGreaterThanOrEqual(25);
  for (const s of turbo) expect(s.pieces).toBeLessThan(34);
});

test('realtime pacing of a training level matches match_run: each piece on its own time', async ({ page }) => {
  // train-ss: about 2 PPS on average, each piece taking its own time (`time` in its suggestions)
  const turbo = await realtimeIsTurbo(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=train-ss&nodes=300&maxframes=900');
  // 900 frames at an average of 30 frames a piece: about 30 pieces, never more than the 40 % floor allows
  for (const s of turbo) expect(s.pieces).toBeGreaterThanOrEqual(20);
  for (const s of turbo) expect(s.pieces).toBeLessThan(40);
  // the training levels are in the level menu, and their seats are bot seats
  const levels = await page.locator('#profile option').evaluateAll((o) => o.map((x) => x.value));
  expect(levels.slice(-8)).toEqual(['train-d', 'train-c', 'train-b', 'train-a', 'train-s', 'train-ss', 'train-u', 'train-x']);
  expect(await page.evaluate(() => window.__arena.seats.map((s) => [s.kind, s.profile.human !== undefined]))).toEqual([
    ['bot', true],
    ['bot', true],
  ]);
});

test('FFA targeting: a second click within the cooldown is applied once the cooldown ends', async ({ page }) => {
  await open(page, '?mode=ffa&human=1&bots=4&preset=royale&seed=3&autostart=1&pps=0.5');
  await frames(page, 40);
  await page.locator('.view.small[data-seat="2"]').click();
  await page.locator('.view.small[data-seat="3"]').click();
  await expect(page.locator('#result')).toHaveText(/^Targeting Bot 4/);
  await expect.poll(async () => (await seat(page)).strategy).toEqual({ manual: 3 });
  await expect(page.locator('#result')).toHaveText('Targeting Bot 4');
  await expect(page.locator('#strategy')).toHaveValue('manual');
  // the select twice in a row: the last choice wins
  await page.locator('#strategy').selectOption('payback');
  await page.locator('#strategy').selectOption('elims');
  await expect.poll(async () => (await seat(page)).strategy).toBe('elims');
  await expect(page.locator('#strategy')).toHaveValue('elims');
});

test('after choosing in a select mid-game, the game keys still play', async ({ page }) => {
  await open(page, '?mode=ffa&human=1&bots=3&preset=royale&seed=3&autostart=1&pps=0.5');
  await frames(page, 5);
  const strategy = page.locator('#strategy');
  await strategy.focus();
  await strategy.selectOption('elims');
  await expect(strategy).toBeFocused();
  const { x0 } = await piece(page);
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => (await piece(page)).x0).toBe(x0 - 1);
  await page.keyboard.press('Space');
  await expect.poll(async () => (await seat(page)).stats.pieces).toBe(1);
});

test.describe('small windows', () => {
  test('375×812: the settings wrap inside the window', async ({ page }) => {
    await page.setViewportSize({ width: 375, height: 812 });
    for (const mode of ['solo', 'duel', 'ffa', 'human']) {
      await open(page, `?mode=${mode}&preset=tetra-league-s2&seed=3`);
      const width = await page.evaluate(() => document.documentElement.clientWidth);
      expect(await page.evaluate(() => document.documentElement.scrollWidth), mode).toBeLessThanOrEqual(width);
      const rights = await page
        .locator('#settings select, #settings input, #settings button, #tabs button, #open-controls')
        .evaluateAll((els) => els.filter((e) => e.offsetParent).map((e) => e.getBoundingClientRect().right));
      for (const r of rights) expect(r, mode).toBeLessThanOrEqual(width);
    }
  });

  test('700×500 Duel: the opponent board keeps legible cells', async ({ page }) => {
    await page.setViewportSize({ width: 700, height: 500 });
    await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&autostart=1&turbo=1&nodes=300&maxframes=60');
    await settle(page);
    const cells = await page.locator('canvas.board').evaluateAll((cs) => cs.map((c) => Number(c.dataset.cell) / devicePixelRatio));
    expect(cells.length).toBe(2);
    for (const c of cells) expect(c).toBeGreaterThanOrEqual(5);
    const list = await boards(page);
    const width = await page.evaluate(() => document.documentElement.clientWidth);
    for (const b of list) expect(b.rect.right).toBeLessThanOrEqual(width);
  });
});

test.describe('device pixel ratio 2', () => {
  test.use({ deviceScaleFactor: 2 });
  test('16-seat FFA: the small boards of a row line up and the stage does not overflow', async ({ page }) => {
    await open(page, '?mode=ffa&bots=16&preset=royale&seed=9&autostart=1&turbo=1&nodes=300&maxframes=600');
    await settle(page);
    const tops = await page
      .locator('#others .view canvas.board')
      .evaluateAll((cs) => cs.map((c) => [Math.round(c.getBoundingClientRect().top), c.getBoundingClientRect().left]));
    // boards in one grid row share their top; rows are those tops
    const rows = new Map();
    for (const [t, l] of tops) rows.set(t, [...(rows.get(t) ?? []), l]);
    expect(rows.size).toBeLessThanOrEqual(5);
    expect([...rows.values()].flat().length).toBe(15);
    const heads = await page.locator('#others .view').evaluateAll((vs) => vs.map((v) => v.firstElementChild.getBoundingClientRect().height));
    expect(new Set(heads.map((h) => Math.round(h))).size).toBe(1);
    expect(await page.evaluate(() => {
      const s = document.getElementById('stage');
      return s.scrollHeight <= s.clientHeight + 1 && s.scrollWidth <= s.clientWidth + 1;
    })).toBe(true);
  });
});

test('realtime bots on a 20G level (levels starting at 20): they play without refused moves', async ({ page }) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&nodes=300&pps=3&maxframes=600');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  const json = editor.locator('#editor-json');
  const rules = JSON.parse(await json.inputValue());
  await json.fill(JSON.stringify({ ...rules, levels: { starting: 20 } }));
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  await editor.locator('#editor-apply').click();
  expect(await settle(page)).toBe('stopped');
  for (const s of (await page.evaluate(() => window.__arena.snapshot())).seats) expect(s.stats.pieces).toBeGreaterThanOrEqual(20);
});
