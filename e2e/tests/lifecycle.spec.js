// The game lifecycle with bot seats: pause / resume / reset of a realtime match (its bot workers) and of a turbo one,
// and switching modes while a game runs: the old match's workers end and none of its frames shows up afterwards;
// a match ended right after Start, while its workers still load, cancels none of their requests, the next match
// takes them over and plays; 20 such matches of 16 bots never leave more workers alive than one pool; the tests' own
// stepped clock goes on after a match that stops while a bot still thinks.
// Workers are counted by the browser (Playwright's page.workers()), and in one test by the page as well.

import { test, expect, open, boards, frames, steppedClock } from './fixtures.js';

const hook = (page) =>
  page.evaluate(() => ({
    state: window.__arena.state,
    frame: window.__arena.frame,
    pieces: window.__arena.snapshot().seats.map((s) => s.stats.pieces),
  }));

/** The page's pool size for `bots` bot seats (NOTES.md §5). */
const poolSize = (page, bots) => page.evaluate((n) => Math.min(n, Math.max(1, (navigator.hardwareConcurrency || 2) - 1)), bots);

/**
 * Watches the page's animation frames for `ms`: every one must show a match in state `state` at frame 0 with `seats`
 * seats, in the snapshot, the status line and the boards (a late frame of an earlier match would show up here).
 */
async function staysFresh(page, { seats, state = 'ready', ms = 500 }) {
  const seen = await page.evaluate(async (ms) => {
    const out = new Set();
    for (const t0 = performance.now(); performance.now() - t0 < ms; ) {
      await new Promise(requestAnimationFrame);
      const a = window.__arena;
      const status = document.getElementById('status').textContent.replace(/^seed \d+ · /, '');
      out.add(JSON.stringify([a.state, a.frame, a.snapshot().frame, a.snapshot().seats.length, status, document.querySelectorAll('.view').length]));
    }
    return [...out].map((s) => JSON.parse(s));
  }, ms);
  expect(seen).toEqual([[state, 0, 0, seats, 'frame 0', seats]]);
}

test('realtime duel: pause, resume and reset; the workers live as long as the match', async ({ page }) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&pps=4&autostart=1');
  await frames(page, 60);
  const pool = await poolSize(page, 2);
  await expect.poll(() => page.workers().length).toBe(pool);
  // a bot's first move waits for its worker to load, which no frame count bounds on a busy machine
  await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces > 0));

  await page.locator('#pause').click();
  await expect(page.locator('.view.big .ov .t')).toHaveText('PAUSED');
  await expect(page.locator('#pause')).toHaveText('Resume');
  const paused = await hook(page);
  expect(paused.state).toBe('paused');
  await page.waitForTimeout(400);
  expect(await hook(page)).toEqual(paused); // no frame and no bot move while paused
  expect(page.workers()).toHaveLength(pool);

  await page.locator('#pause').click();
  expect((await hook(page)).state).toBe('running');
  await frames(page, 60);
  const resumed = await hook(page);
  expect(resumed.frame).toBeGreaterThanOrEqual(paused.frame + 60);
  for (let i = 0; i < 2; i++) expect(resumed.pieces[i]).toBeGreaterThan(paused.pieces[i]);

  // Escape pauses a bot-only match too
  await page.keyboard.press('Escape');
  expect((await hook(page)).state).toBe('paused');
  await page.keyboard.press('Escape');
  expect((await hook(page)).state).toBe('running');

  await page.locator('#reset').click();
  await expect(page.locator('.view.big .ov .t')).toHaveText('READY');
  await expect.poll(() => page.workers().length).toBe(0);
  await staysFresh(page, { seats: 2 });
  expect((await hook(page)).pieces).toEqual([0, 0]);

  await page.locator('#start').click();
  await frames(page, 60);
  await expect.poll(() => page.workers().length).toBe(pool);
  await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces > 0));
});

test('realtime duel: Reset, R or a mode switch right after Start; workers that still load are taken over, the next match plays', async ({
  page,
}) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&pps=4');
  // the page has read controls.json; with any route left, Playwright intercepts every request, and Firefox then
  // reports almost none of the cancelled worker requests it reports without one
  await page.unroute('**/controls.json');
  // Start, then end the match `ms` later (timed in the page: the runner's own latency would miss the window in which
  // the new workers still fetch bot-worker.js, wasm.js and tb.wasm; Firefox's is about 10–100 ms)
  const startThenEnd = (ms, how) =>
    page.evaluate(
      async ([ms, how]) => {
        const click = (sel) => document.querySelector(sel).click();
        const wait = () => new Promise((resolve) => setTimeout(resolve, ms));
        click('#start');
        await wait();
        if (how === 'reset') click('#reset');
        else if (how === 'R') {
          // R ends the match and starts the next one at once: that one is ended by Reset
          for (const type of ['keydown', 'keyup']) dispatchEvent(new KeyboardEvent(type, { code: 'KeyR', key: 'r' }));
          await wait();
          click('#reset');
        } else {
          click('[role="tab"][data-mode="ffa"]');
          click('#start');
          await wait();
          click('[role="tab"][data-mode="duel"]');
        }
        return [window.__arena.state, window.__arena.snapshot().seats.length];
      },
      [ms, how],
    );
  for (const ms of [0, 10, 20, 35, 50, 75]) {
    for (const how of ['reset', 'R', 'mode']) {
      expect(await startThenEnd(ms, how), `${how} after ${ms} ms`).toEqual(['ready', 2]);
    }
  }

  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces >= 2));
  const before = await hook(page);
  await frames(page, 30);
  const after = await hook(page);
  expect(after.state).toBe('running');
  expect(after.frame).toBeGreaterThanOrEqual(before.frame + 30);
  // an ended match's workers that still loaded were taken over by a later pool or ended once loaded (NOTES.md §5)
  await expect.poll(() => page.workers().length).toBe(await poolSize(page, 2));
});

test('realtime 16-bot free-for-all: Reset, R or a tab switch within 100 ms of Start, 20 times; the page never has more bot workers alive than the pool, the next match plays', async ({
  page,
}) => {
  // counts in the page the workers made and not yet terminated, and the largest number of them
  await page.addInitScript(() => {
    const count = (window.__workerCount = { alive: 0, max: 0 });
    const ended = new WeakSet();
    window.Worker = class extends Worker {
      constructor(...args) {
        super(...args);
        count.max = Math.max(count.max, ++count.alive);
      }
      terminate() {
        if (!ended.has(this)) count.alive--;
        ended.add(this);
        super.terminate();
      }
    };
  });
  await open(page, '?mode=ffa&bots=16&human=0&preset=royale&seed=9&profile=easy&pps=4');
  await page.unroute('**/controls.json'); // as in the duel test above
  const delays = [0, 5, 10, 15, 20, 25, 30, 40, 50, 60, 70, 80, 90, 100, 0, 3, 8, 45, 65, 85];
  for (const [i, ms] of delays.entries()) {
    const how = ['reset', 'R', 'tab'][i % 3];
    const end = await page.evaluate(
      async ([ms, how]) => {
        const click = (sel) => document.querySelector(sel).click();
        const wait = () => new Promise((resolve) => setTimeout(resolve, ms));
        click('#start');
        await wait();
        if (how === 'reset') click('#reset');
        else if (how === 'R') {
          for (const type of ['keydown', 'keyup']) dispatchEvent(new KeyboardEvent(type, { code: 'KeyR', key: 'r' }));
          await wait();
          click('#reset');
        } else {
          click('[role="tab"][data-mode="duel"]');
          click('[role="tab"][data-mode="ffa"]');
        }
        return [window.__arena.state, window.__arena.snapshot().seats.length];
      },
      [ms, how],
    );
    expect(end, `${how} after ${ms} ms`).toEqual(['ready', 16]);
  }

  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces > 0));
  expect((await hook(page)).state).toBe('running');
  const pool = await poolSize(page, 16);
  const most = await page.evaluate(() => window.__workerCount.max);
  expect(most, 'the most bot workers alive at once').toBeLessThanOrEqual(pool);
  await expect.poll(() => page.workers().length).toBe(pool);
});

test('turbo: pause, resume and reset stop and restart the match_run slices', async ({ page }) => {
  // a Zen bot never finishes; a large node budget keeps each slice short
  await open(page, '?mode=solo&human=0&preset=zen&seed=3&turbo=1&nodes=3000&autostart=1');
  await page.waitForFunction(() => window.__arena.frame >= 120);
  await page.locator('#pause').click();
  const paused = await hook(page);
  expect(paused.state).toBe('paused');
  await page.waitForTimeout(400);
  expect(await hook(page)).toEqual(paused);
  await page.locator('#pause').click();
  await page.waitForFunction((f) => window.__arena.frame >= f + 120, paused.frame); // (Zen counts pieces per level)
  expect((await hook(page)).state).toBe('running');
  await page.locator('#reset').click();
  await staysFresh(page, { seats: 1 });
  expect(page.workers()).toHaveLength(0); // turbo bots play in the page's own instance
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.frame >= 60);
  expect((await hook(page)).state).toBe('running');
});

test('switching modes while a game runs: the old workers end, no frame of the old match shows up', async ({ page }) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&pps=4&autostart=1');
  await frames(page, 60);
  await expect.poll(() => page.workers().length).toBe(await poolSize(page, 2));

  // Duel (realtime, two workers) → FFA: a new six-bot match waits for Start
  await page.getByRole('tab', { name: 'FFA' }).click();
  await expect.poll(() => page.workers().length).toBe(0);
  await staysFresh(page, { seats: 6 });
  expect((await hook(page)).pieces).toEqual(Array(6).fill(0));

  await page.locator('#start').click();
  await frames(page, 60);
  const six = await poolSize(page, 6);
  await expect.poll(() => page.workers().length).toBe(six);
  expect(Math.min(...(await hook(page)).pieces)).toBeGreaterThan(0);

  // FFA (running) → Human vs bot, started: the countdown, then the switch → Solo during the countdown
  await page.getByRole('tab', { name: 'Human vs bot' }).click();
  await expect.poll(() => page.workers().length).toBe(0);
  await staysFresh(page, { seats: 2 });
  await page.locator('#start').click();
  await expect(page.locator('.view.big .ov.countdown .t')).toHaveText('3');
  await page.getByRole('tab', { name: 'Solo' }).click();
  await staysFresh(page, { seats: 1, ms: 3500 }); // longer than the rest of the countdown would have lasted
  await expect(page.locator('.view.big .ov .t')).toHaveText('READY');

  // Solo bot in turbo (running) → Duel: the turbo loop stops with the old match
  await page.locator('label', { hasText: 'Player' }).locator('select').selectOption('0');
  await page.locator('#turbo').check();
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.frame >= 60);
  await page.getByRole('tab', { name: 'Duel' }).click();
  await staysFresh(page, { seats: 2 });
  expect(await boards(page)).toHaveLength(2);
  expect(page.workers()).toHaveLength(0);

  // and the new mode still plays: the duel runs in turbo (the toggle stays on) to 300 frames
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.frame >= 300 || window.__arena.finished);
  const end = await hook(page);
  expect(end.pieces.every((p) => p > 0)).toBe(true);
});

test('the stepped clock goes on after a match that stops while a bot still thinks', async ({ page }) => {
  // `hard` on seed 6: a bot is asked for a move in the last of 600 frames, and its worker ends before it has answered
  const step = await steppedClock(page, '?mode=duel&preset=tetra-league-s2&seed=6&profile=hard&maxframes=600');
  await page.evaluate(() => {
    const { terminate } = window.Worker.prototype;
    window.Worker.prototype.terminate = function () {
      window.__left ??= window.__requests;
      terminate.call(this);
    };
  });
  const play = async () => {
    await page.evaluate(() => window.__arena.start());
    while ((await step()) === 'running');
    return page.evaluate(() => [window.__arena.state, window.__arena.snapshot()]);
  };
  const [state, snapshot] = await play();
  expect([state, snapshot.frame]).toEqual(['stopped', 600]);
  expect(await page.evaluate(() => window.__left), 'requests open at the stop').toBeGreaterThan(0);
  // Start deals the same seed again: the same game, no answer late
  expect(await play()).toEqual([state, snapshot]);
});
