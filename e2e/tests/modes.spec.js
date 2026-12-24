// The four modes (NOTES.md §5): every mode × every preset in turbo, the scripted duel and FFA to the end
// (deterministic across two runs and, through cross/determinism.spec.js, across browsers), a Solo bot's 40L and
// Blitz to their end, each mode started from its tab, a realtime duel with bot workers, Human vs bot input,
// countdown and an idle human losing to the bot, FFA manual targeting by clicking a board, a best-of-N duel series.

import fs from 'node:fs';
import path from 'node:path';
import { test, expect, open, boards, frames, seat, PRESETS, hashFile } from './fixtures.js';

const MODES = { solo: 'Solo', duel: 'Duel', ffa: 'FFA', human: 'Human vs bot' };

/** Waits for the end of a turbo run (finished, stopped at maxframes) and returns the hook's state. */
async function settle(page, timeout = 60_000) {
  await page.waitForFunction(() => ['finished', 'stopped', 'failed'].includes(window.__arena.state), null, { timeout });
  return page.evaluate(() => ({
    state: window.__arena.state,
    finished: window.__arena.finished,
    frame: window.__arena.frame,
    ranks: window.__arena.ranks,
    winner: window.__arena.winner,
  }));
}

/** SHA-256 of the final snapshot's JSON. */
const snapshotHash = (page) =>
  page.evaluate(async () => {
    const bytes = new TextEncoder().encode(JSON.stringify(window.__arena.snapshot()));
    const d = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
    return [...d].map((b) => b.toString(16).padStart(2, '0')).join('');
  });

/** Leaves a final snapshot's hash for the cross-browser comparison (e2e/cross/determinism.spec.js). */
function keepHash(game, testInfo, hash) {
  const file = hashFile(testInfo, game, testInfo.project.name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, hash);
}

/** The smoke runs: every mode with its short URL (Solo's default player is you, idling in turbo), and Solo with a
 *  bot playing. */
const SMOKE = [
  { mode: 'solo', extra: '', seats: ['human'] },
  { mode: 'solo', extra: '&human=0', seats: ['bot'] },
  { mode: 'duel', extra: '', seats: ['bot', 'bot'] },
  { mode: 'ffa', extra: '', seats: Array(6).fill('bot') },
  { mode: 'human', extra: '', seats: ['human', 'bot'] },
];

for (const { mode, extra, seats } of SMOKE) {
  const label = MODES[mode];
  test.describe(`${label}${extra} smoke`, () => {
    for (const name of PRESETS) {
      test(`${mode}${extra} × ${name}: 600 turbo frames`, async ({ page }) => {
        await open(page, `?mode=${mode}&preset=${name}&autostart=1&turbo=1&nodes=300&maxframes=600&seed=7${extra}`);
        await page.waitForFunction(() => window.__arena.frame >= 600 || window.__arena.finished, null, { timeout: 60_000 });
        const end = await settle(page);
        expect(['finished', 'stopped']).toContain(end.state);
        if (end.state === 'stopped') expect(end.frame).toBe(600);
        else expect(end.frame).toBeLessThanOrEqual(600);
        await expect(page.locator('#tabs [aria-selected="true"]')).toHaveText(label);
        const snap = await page.evaluate(() => window.__arena.snapshot());
        expect(snap.frame).toBe(end.frame);
        expect(snap.seats.map((s) => s.kind)).toEqual(seats);
        for (const s of snap.seats) if (s.kind === 'bot') expect(s.stats.pieces, `seat ${s.name}`).toBeGreaterThan(0);
        expect(await boards(page)).toHaveLength(snap.seats.length);
      });
    }
  });
}

test('scripted duel: tetra-league-s2 to the end, the same game twice', async ({ page }, testInfo) => {
  const url = '?mode=duel&preset=tetra-league-s2&seed=11&turbo=1&nodes=1500&autostart=1';
  await open(page, url);
  const end = await settle(page);
  expect(end.finished).toBe(true);
  expect([...end.ranks].sort()).toEqual([1, 2]);
  expect(end.winner).toBe(end.ranks.indexOf(1));
  const list = await boards(page);
  expect(list).toHaveLength(2);
  for (const b of list) expect(b.cells, `seat ${b.seat} is drawn`).toBeGreaterThan(0);
  await expect(page.locator('#result')).toHaveText(`Bot ${'AB'[end.winner]} wins`);
  await expect(page.locator(`.view[data-seat="${end.winner}"] .ov .t`)).toHaveText('WINNER');
  const first = await snapshotHash(page);
  await open(page, url);
  await settle(page);
  expect(await snapshotHash(page)).toBe(first);
  keepHash('duel', testInfo, first);
});

test('scripted FFA: six bots in royale to the end', async ({ page }, testInfo) => {
  await open(page, '?mode=ffa&bots=6&preset=royale&seed=12&turbo=1&nodes=800&autostart=1');
  const end = await settle(page, 80_000);
  expect(end.finished).toBe(true);
  expect([...end.ranks].sort()).toEqual([1, 2, 3, 4, 5, 6]);
  expect(await page.locator('.view .ov .t', { hasText: 'KO' }).count()).toBe(5);
  keepHash('ffa', testInfo, await snapshotHash(page));
});

test('every mode starts from its tab and runs 300 turbo frames', async ({ page }) => {
  await open(page, '?preset=tetra-league-s2&seed=4&nodes=300&maxframes=300');
  const run = async (expectSeats) => {
    await page.locator('#start').click();
    const end = await settle(page);
    expect(['finished', 'stopped']).toContain(end.state);
    if (end.state === 'stopped') expect(end.frame).toBe(300);
    const snap = await page.evaluate(() => window.__arena.snapshot());
    expect(snap.seats.map((s) => s.kind)).toEqual(expectSeats);
    expect(snap.seats.every((s) => s.kind === 'human' || s.stats.pieces > 0)).toBe(true);
  };
  await page.getByRole('tab', { name: 'Solo' }).click();
  await page.locator('label', { hasText: 'Player' }).locator('select').selectOption('0');
  await page.locator('#turbo').check();
  await run(['bot']);
  await page.getByRole('tab', { name: 'Duel' }).click();
  await run(['bot', 'bot']);
  await page.getByRole('tab', { name: 'FFA' }).click();
  await page.locator('#bots').fill('4');
  await page.locator('#bots').dispatchEvent('change');
  await run(['bot', 'bot', 'bot', 'bot']);
  // Human vs bot has no turbo toggle; with the URL's turbo=1 it runs like the others (the human idles)
  await page.getByRole('tab', { name: 'Human vs bot' }).click();
  await expect(page.locator('#turbo-field')).toBeHidden();
  await open(page, '?mode=human&preset=tetra-league-s2&seed=4&nodes=300&maxframes=300&turbo=1');
  await run(['human', 'bot']);
});

test('realtime duel: the bots play through their workers for 300 frames', async ({ page }) => {
  const workers = [];
  page.on('worker', (w) => workers.push(w.url()));
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&pps=4&autostart=1&maxframes=300');
  const end = await settle(page, 30_000);
  // min(bots, cores − 1) bot workers ran the bots, and they end with the match
  const pool = await page.evaluate(() => Math.min(2, Math.max(1, (navigator.hardwareConcurrency || 2) - 1)));
  expect(workers).toEqual(Array(pool).fill(new URL('js/bot-worker.js', page.url()).href));
  await expect.poll(() => page.workers().length).toBe(0);
  expect(end.state).toBe('stopped');
  expect(end.frame).toBe(300);
  const snap = await page.evaluate(() => window.__arena.snapshot());
  // 4 PPS = a piece every 15 frames: about 20 each unless a suggestion came late
  for (const s of snap.seats) expect(s.stats.pieces).toBeGreaterThanOrEqual(8);
  for (const s of snap.seats) expect(s.kill).not.toBeNull();
});

test('Human vs bot: countdown, keyboard input and the R restart', async ({ page }) => {
  await open(page, '?mode=human&preset=tetra-league-s2&seed=3&profile=beginner');
  await page.locator('#start').click();
  await expect(page.locator('.view.big .ov.countdown .t')).toHaveText('3');
  await page.waitForFunction(() => window.__arena.running, null, { timeout: 10_000 });
  await frames(page, 2);
  const x0 = Math.min(...(await seat(page)).piece.cells.filter((_, i) => i % 2 === 0));
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => Math.min(...(await seat(page)).piece.cells.filter((_, i) => i % 2 === 0))).toBe(x0 - 1);
  const before = (await seat(page)).piece;
  await page.keyboard.press('ArrowUp');
  if (before.piece !== 'O') {
    await expect.poll(async () => (await seat(page)).piece.cells.join()).not.toBe(before.cells.join());
  }
  const { piece, ghost } = (await seat(page)).piece;
  await page.keyboard.press('Space');
  await expect.poll(async () => (await seat(page)).stats.pieces).toBe(1);
  // it locked where its ghost was
  const { board } = await seat(page);
  for (let i = 0; i < ghost.length; i += 2) expect(board[ghost[i + 1]][ghost[i]]).toBe(piece);
  expect((await seat(page, 1)).kind).toBe('bot');
  await page.keyboard.press('KeyR');
  await expect(page.locator('.view.big .ov.countdown .t')).toHaveText('3');
  expect((await seat(page)).stats.pieces).toBe(0);
});

test('FFA: you pick a strategy, or target a board by clicking it', async ({ page }) => {
  await open(page, '?mode=ffa&human=1&bots=4&preset=royale&seed=5&profile=beginner&autostart=1');
  const strategy = page.locator('#strategy');
  await expect(strategy.locator('option')).toHaveText(['even', 'elims', 'random', 'payback', 'manual']);
  await strategy.selectOption('payback');
  await expect.poll(async () => (await seat(page)).strategy).toBe('payback');
  await frames(page, 40); // strategy changes are 30 frames apart
  await page.locator('.view.small[data-seat="2"]').click();
  await expect.poll(async () => (await seat(page)).strategy).toEqual({ manual: 2 });
  await expect.poll(async () => (await seat(page)).targets).toEqual([2]);
  await expect(strategy).toHaveValue('manual');
  await expect(page.locator('#result')).toHaveText('Targeting Bot 3');
  await expect(page.locator('.view.small[data-seat="2"]')).toHaveClass(/targeted/);
  // a ruleset without manual targeting offers no manual choice
  await page.locator('#preset').selectOption('tetra-league-s2');
  await expect(page.locator('#strategy option')).toHaveText(['even', 'elims', 'random', 'payback']);
});

test('Duel best-of-N: the series goes on until a bot has N wins', async ({ page }) => {
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=20&turbo=1&nodes=300');
  await page.locator('#first-to').fill('2');
  await page.locator('#first-to').dispatchEvent('change');
  await expect(page.locator('#result')).toHaveText('Bot A 0 – 0 Bot B · first to 2');
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 60_000 });
  const s = await page.evaluate(() => window.__arena.series);
  expect(Math.max(...s.wins)).toBe(2);
  expect(s.game).toBe(s.wins[0] + s.wins[1]);
  await expect(page.locator('#result')).toHaveText(new RegExp(`^Bot ${'AB'[s.wins.indexOf(2)]} wins the series 2–[01]$`));
});

test('Duel best-of-N: the series goes on behind an open panel', async ({ page }) => {
  await page.clock.install({ time: 0 });
  await open(page, '?mode=duel&preset=tetra-league-s2&seed=20&turbo=1&nodes=300');
  await page.locator('#first-to').fill('9');
  await page.locator('#first-to').dispatchEvent('change');
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.state === 'finished', null, { timeout: 60_000 });
  // the panel opens in the pause between two games
  await page.clock.pauseAt((await page.evaluate(() => Date.now())) + 10);
  await page.locator('#open-controls').click();
  await page.clock.resume();
  await page.waitForFunction(() => window.__arena.series.game >= 3, null, { timeout: 30_000 });
  await expect(page.locator('#controls')).toBeVisible();
  const { wins } = await page.evaluate(() => window.__arena.series);
  expect(wins[0] + wins[1]).toBeGreaterThanOrEqual(2);
});

test('Solo bot 40L in turbo: it clears 40 lines and the game finishes', async ({ page }) => {
  await open(page, '?mode=solo&human=0&preset=40l&seed=7&turbo=1&nodes=300&autostart=1');
  const end = await settle(page);
  expect(end.finished).toBe(true);
  expect(end.ranks).toEqual([1]);
  const s = await seat(page);
  expect(s.kind).toBe('bot');
  expect(s.outcome).toBe('cleared');
  expect(s.stats.lines).toBe(40);
  expect(s.objective).toEqual({ kind: 'lines', target: 40, left: 0 });
  const big = page.locator('.view.big');
  await expect(big.locator('.ov .t')).toHaveText('CLEAR!');
  await expect(big.locator('[data-stat="lines"]')).toHaveText('40');
  await expect(big.locator('[data-objective="lines-left"]')).toHaveText('0');
});

test('Solo bot Blitz in turbo: it plays until the time limit', async ({ page }) => {
  await open(page, '?mode=solo&human=0&preset=blitz&seed=7&turbo=1&nodes=300&autostart=1');
  const end = await settle(page);
  expect(end.finished).toBe(true);
  const s = await seat(page);
  expect(s.outcome).toBe('cleared'); // not topped out
  expect(s.objective.kind).toBe('timed');
  expect(s.objective.left).toBe(0);
  expect(end.frame).toBe(s.objective.target); // 2:00 = 7200 frames
  expect(s.stats.lines).toBeGreaterThan(0);
  const big = page.locator('.view.big');
  await expect(big.locator('.ov .t')).toHaveText("TIME'S UP");
  await expect(big.locator('.ov .v')).toHaveText(s.stats.score.toLocaleString('en-US'));
  await expect(big.locator('[data-stat="time"]')).toHaveText('2:00.000');
});

test('Human vs bot: a human who never presses a key loses to the bot', async ({ page }) => {
  // turbo from the URL: the human seat gets no keys and its pieces only fall under gravity
  await open(page, '?mode=human&preset=tetra-league-s2&seed=7&turbo=1&nodes=300&autostart=1');
  const end = await settle(page);
  expect(end.finished).toBe(true);
  expect(end.winner).toBe(1);
  expect(end.ranks).toEqual([2, 1]);
  const [you, bot] = (await page.evaluate(() => window.__arena.snapshot())).seats;
  expect(you.kind).toBe('human');
  expect(you.alive).toBe(false);
  expect(you.ko_by).toBe(1);
  expect(you.stats.received).toBeGreaterThan(0);
  expect(bot.kind).toBe('bot');
  expect(bot.alive).toBe(true);
  await expect(page.locator('#result')).toHaveText('The bot wins by KO');
  await expect(page.locator('.view.big .ov .t')).toHaveText('KO');
  await expect(page.locator('.view.small .ov .t')).toHaveText('WINNER');
});
