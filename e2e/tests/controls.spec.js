// controls.json: a bad file shows the engine's exact message and play falls back to the defaults; the Controls panel
// rebinds by key press, edits handling with live validation, exports, and loads the export back after a reload.

import fs from 'node:fs';
import { test, expect, open, seat, frames, DEFAULT_CONTROLS } from './fixtures.js';

const bad = () => ({ ...DEFAULT_CONTROLS, handling: { ...DEFAULT_CONTROLS.handling, das: 25 } });

test('an invalid controls.json: exact engine message in a banner, defaults for play', async ({ page }) => {
  await page.route('**/controls.json', (route) => route.fulfill({ json: bad() }));
  await open(page, '?preset=40l&seed=3&autostart=1');
  const banner = page.locator('.banner.config');
  await expect(banner).toBeVisible();
  await expect(banner.locator('.text')).toContainText(
    'controls.json: handling.das: 25 is out of range (allowed: 1..=20)',
  );
  // play works with the default binds
  await frames(page, 2);
  const x0 = Math.min(...(await seat(page)).piece.cells.filter((_, i) => i % 2 === 0));
  await page.keyboard.press('ArrowLeft');
  await expect.poll(async () => Math.min(...(await seat(page)).piece.cells.filter((_, i) => i % 2 === 0))).toBe(x0 - 1);
  // the panel shows the defaults in use
  await page.locator('#open-controls').click();
  await expect(page.locator('#controls')).toBeVisible();
  await expect(page.locator('#controls [name="handling.das"]')).toHaveValue(String(DEFAULT_CONTROLS.handling.das));
  await expect(page.locator('#controls-source')).toContainText('defaults');
  await page.locator('#controls [data-close]').first().click();
  await banner.getByRole('button', { name: 'Dismiss' }).click();
  await expect(banner).toHaveCount(0);
});

test('a controls.json that is not JSON is reported too', async ({ page }) => {
  await page.route('**/controls.json', (route) => route.fulfill({ body: '{"keys": ', contentType: 'application/json' }));
  await open(page);
  await expect(page.locator('.banner.config .text')).toContainText('controls.json: invalid JSON');
});

test('controls panel: rebind, edit, live validation, export, reload, load the file', async ({ page }, testInfo) => {
  await open(page, '?preset=40l&seed=3');
  await page.locator('#open-controls').click();
  const panel = page.locator('#controls');
  // rebind hard drop to Q by key press
  await panel.locator('button[data-bind="hardDrop"]').click();
  await expect(panel.locator('button[data-bind="hardDrop"]')).toHaveText(/press a key/);
  await page.keyboard.press('KeyQ');
  await expect(panel.locator('[data-path="keys.hardDrop"] .chip', { hasText: 'KeyQ' })).toHaveCount(1);
  // live validation with the engine's message next to the field
  const das = panel.locator('[name="handling.das"]');
  await das.fill('25');
  await expect(panel.locator('[data-path="handling.das"] .err')).toHaveText('25 is out of range (allowed: 1..=20)');
  await expect(panel.locator('#controls-apply')).toBeDisabled();
  await das.fill('8');
  await expect(panel.locator('#controls-errors li')).toHaveCount(0);
  await expect(panel.locator('#controls-apply')).toBeEnabled();
  // a code bound twice is refused
  await panel.locator('button[data-bind="hold"]').click();
  await page.keyboard.press('KeyQ');
  await expect(panel.locator('#controls-errors')).toContainText('keys.hold: "KeyQ" is already bound to hardDrop');
  await panel.locator('[data-path="keys.hold"] .chip', { hasText: 'KeyQ' }).getByRole('button').click();
  await expect(panel.locator('#controls-apply')).toBeEnabled();
  // export
  const [download] = await Promise.all([page.waitForEvent('download'), panel.locator('#controls-export').click()]);
  expect(download.suggestedFilename()).toBe('controls.json');
  const file = testInfo.outputPath('controls.json');
  await download.saveAs(file);
  const exported = JSON.parse(fs.readFileSync(file, 'utf8'));
  expect(exported.keys.hardDrop).toEqual([...DEFAULT_CONTROLS.keys.hardDrop, 'KeyQ']);
  expect(exported.handling).toEqual({ ...DEFAULT_CONTROLS.handling, das: 8 });
  // apply: Q hard-drops now
  await panel.locator('#controls-apply').click();
  await expect(panel).toBeHidden();
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.state === 'running');
  await page.keyboard.press('KeyQ');
  await expect.poll(async () => (await seat(page)).stats.pieces).toBe(1);
  // nothing is stored: after a reload the panel shows the defaults again, then loads the exported file
  await page.reload();
  await page.waitForFunction(() => window.__arena?.ready === true);
  await page.locator('#open-controls').click();
  await expect(das).toHaveValue(String(DEFAULT_CONTROLS.handling.das));
  await panel.locator('#controls-file').setInputFiles(file);
  await expect(das).toHaveValue('8');
  await expect(panel.locator('[data-path="keys.hardDrop"] .chip', { hasText: 'KeyQ' })).toHaveCount(1);
  await panel.locator('#controls-apply').click();
  await page.locator('#start').click();
  await page.waitForFunction(() => window.__arena.state === 'running');
  await page.keyboard.press('KeyQ');
  await expect.poll(async () => (await seat(page)).stats.pieces).toBe(1);
});

test('controls panel: a file with an error is refused with the message', async ({ page }, testInfo) => {
  await open(page);
  await page.locator('#open-controls').click();
  const file = testInfo.outputPath('bad.json');
  fs.writeFileSync(file, JSON.stringify(bad()));
  await page.locator('#controls-file').setInputFiles(file);
  await expect(page.locator('#controls-errors')).toContainText('bad.json: handling.das: 25 is out of range (allowed: 1..=20)');
  await expect(page.locator('#controls [name="handling.das"]')).toHaveValue(String(DEFAULT_CONTROLS.handling.das));
});
