// Uncaught errors, unhandled rejections and bad URL parameters land in __arena.errors and a dismissible banner.
// (These tests expect errors, so they use Playwright's plain `test`, not the failing fixture.)

import fs from 'node:fs';
import { test, expect } from '@playwright/test';
import { DEFAULT_CONTROLS } from './fixtures.js';

test.beforeEach(async ({ page }) => {
  await page.route('**/controls.json', (route) => route.fulfill({ json: DEFAULT_CONTROLS }));
});

test('uncaught errors and unhandled rejections are collected and shown', async ({ page }) => {
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  await page.goto('?preset=40l&seed=1');
  await page.waitForFunction(() => window.__arena?.ready === true);
  expect(await page.evaluate(() => window.__arena.errors)).toEqual([]);
  await expect(page.locator('.banner.error')).toHaveCount(0);
  await page.evaluate(() => {
    setTimeout(() => {
      throw new Error('boom from a timer');
    });
    Promise.reject(new Error('rejected on purpose'));
  });
  await expect.poll(() => page.evaluate(() => window.__arena.errors.length)).toBe(2);
  const errors = await page.evaluate(() => window.__arena.errors);
  expect(errors.some((e) => e.includes('boom from a timer'))).toBe(true);
  expect(errors.some((e) => e.startsWith('unhandled rejection: ') && e.includes('rejected on purpose'))).toBe(true);
  const banner = page.locator('.banner.error');
  await expect(banner).toHaveCount(1);
  await expect(banner).toContainText('boom from a timer');
  await expect(banner).toContainText('rejected on purpose');
  await banner.getByRole('button', { name: 'Dismiss' }).click();
  await expect(banner).toHaveCount(0);
  expect(pageErrors.some((m) => m.includes('boom from a timer'))).toBe(true);
});

test('a bad URL parameter is reported and the default is used', async ({ page }) => {
  await page.goto('?preset=nope&bots=1&seed=-3');
  await page.waitForFunction(() => window.__arena?.ready === true);
  expect(await page.evaluate(() => window.__arena.errors)).toEqual([
    'URL parameter preset=nope is invalid',
    'URL parameter seed=-3 is invalid',
    'URL parameter bots=1 is invalid',
  ]);
  await expect(page.locator('.banner.error')).toContainText('URL parameter preset=nope is invalid');
  await expect(page.locator('#preset')).toHaveValue('40l');
  expect(await page.evaluate(() => window.__arena.snapshot().seats.length)).toBe(1);
});

test('a profile.json level with both a node budget and a think time is reported, not played', async ({ page }) => {
  const shipped = JSON.parse(fs.readFileSync(new URL('../../profile.json', import.meta.url), 'utf8'));
  const profiles = { ...shipped, hard: { ...shipped.hard, think_ms: 100 } };
  await page.route('**/profile.json', (route) => route.fulfill({ json: profiles }));
  await page.goto('?preset=40l&seed=1');
  await page.waitForFunction(() => window.__arena?.ready === true);
  const banner = page.locator('.banner.config');
  await expect(banner).toHaveCount(1);
  await expect(banner).toContainText('profile.json is invalid: playing with the built-in profiles');
  await expect(banner).toContainText(
    'hard.nodes and think_ms: 25000 and 100, but exactly one of the two must be positive',
  );
});

// A bot worker that cannot load (its tb.wasm, or bot-worker.js itself): a live match fails with the error instead of
// waiting for ever; a match ended at once leaves no error; once the files load again, the next match plays.
for (const [file, error] of [
  ['tb.wasm', /^bot worker: \S*\/tb\.wasm: HTTP 404$/],
  ['bot-worker.js', /^bot worker: failed to load$/],
]) {
  test(`a bot worker whose ${file} cannot be loaded fails the match it plays, not one ended before`, async ({ page }) => {
    let requests = 0;
    let refused = 0;
    const pageErrors = [];
    page.on('pageerror', (e) => pageErrors.push(e.message));
    // workers made and not yet terminated (page.workers() does not list one whose script is still on its way)
    await page.addInitScript(() => {
      const ended = new WeakSet();
      window.__alive = 0;
      window.Worker = class extends Worker {
        constructor(...args) {
          super(...args);
          window.__alive++;
        }
        terminate() {
          if (!ended.has(this)) window.__alive--;
          ended.add(this);
          super.terminate();
        }
      };
    });
    // refused, except the first request of tb.wasm: the page's own engine
    await page.route(`**/${file}`, (route) => {
      if (++requests === 1 && file === 'tb.wasm') return route.continue();
      refused++;
      return route.fulfill({ status: 404, body: 'gone' });
    });
    await page.goto('?mode=duel&preset=tetra-league-s2&seed=3&profile=easy&pps=4');
    await page.waitForFunction(() => window.__arena?.ready === true);
    const errors = () => page.evaluate(() => window.__arena.errors);

    await page.evaluate(() => {
      document.querySelector('#start').click();
      document.querySelector('#reset').click();
    });
    await expect.poll(() => refused).toBeGreaterThan(0);
    await expect.poll(() => page.workers().length).toBe(0);
    await page.waitForTimeout(500);
    expect(await errors()).toEqual([]);
    await expect(page.locator('.banner.error')).toHaveCount(0);

    await page.locator('#start').click();
    await page.waitForFunction(() => window.__arena.state === 'failed');
    expect(await errors()).toEqual([expect.stringMatching(error)]);
    await expect(page.locator('.banner.error')).toContainText('bot worker: ');
    // the other worker may still be failing to load: once it has answered, the next match cannot take it over
    await page.waitForFunction(() => window.__alive === 0);

    await page.unroute(`**/${file}`);
    await page.locator('#reset').click();
    await page.locator('#start').click();
    await page.waitForFunction(() => window.__arena.snapshot().seats.every((s) => s.stats.pieces > 0));
    const pool = await page.evaluate(() => Math.min(2, Math.max(1, (navigator.hardwareConcurrency || 2) - 1)));
    await expect.poll(() => page.workers().length).toBe(pool);
    expect(await errors()).toHaveLength(1);
    // the failed load is reported once, by the worker's error reply, not also as an unhandled rejection
    expect(pageErrors).toEqual([]);
  });
}
