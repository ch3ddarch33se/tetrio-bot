// A duel on a custom 20G ruleset (the rule editor's gravity set to 20), played to its end by the realtime bot
// workers: every suggestion is legal under 20G (no move rejected), the same-subframe placements included.

import { test, expect, open } from './fixtures.js';

test('realtime duel on a custom 20G ruleset runs to its end without a rejected move', async ({ page }) => {
  await open(page, '?mode=duel&preset=custom&seed=8&profile=easy&pps=30&nodes=400');
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  const json = editor.locator('#editor-json');
  const rules = JSON.parse(await json.inputValue());
  rules.gravity = { base: 20, increase: 0, margin: 0 };
  expect(rules.gravity_may_20g).toBe(true);
  await json.fill(JSON.stringify(rules, null, 2));
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  await editor.locator('#editor-apply').click();
  await expect(page.locator('#preset')).toHaveValue('__edited');
  await page.waitForFunction(() => window.__arena.state === 'running', null, { timeout: 10_000 });
  await page.waitForFunction(() => ['finished', 'failed'].includes(window.__arena.state), null, { timeout: 75_000 });
  const end = await page.evaluate(() => ({
    state: window.__arena.state,
    finished: window.__arena.finished,
    rejected: window.__arena.rejected,
    errors: window.__arena.errors,
    seats: window.__arena.seats.map((s) => s.kind),
  }));
  expect(end).toEqual({ state: 'finished', finished: true, rejected: 0, errors: [], seats: ['bot', 'bot'] });
  const snap = await page.evaluate(() => window.__arena.snapshot());
  expect([...snap.seats.map((s) => s.rank)].sort()).toEqual([1, 2]);
  for (const s of snap.seats) expect(s.stats.pieces).toBeGreaterThan(20);
});
