// The rule editor: every preset exports and re-imports identically, form and JSON stay in sync, invalid values are
// reported next to their field and block Apply, Apply restarts the game with the edited rules, and a TETR.IO room
// config converts through import_tetrio.

import fs from 'node:fs';
import { test, expect, open, seat, frames, PRESETS } from './fixtures.js';

async function openEditor(page) {
  await page.locator('#edit-rules').click();
  const editor = page.locator('#editor');
  await expect(editor).toBeVisible();
  return editor;
}

const field = (editor, path) => editor.locator(`[data-input="${path}"]`);

for (const name of PRESETS) {
  test(`preset ${name}: export, re-import, identical JSON`, async ({ page }, testInfo) => {
    await open(page);
    const editor = await openEditor(page);
    await editor.locator('#editor-preset').selectOption(name);
    await expect(field(editor, 'name')).toHaveValue(name);
    await expect(editor.locator('#editor-errors li')).toHaveCount(0);
    const [download] = await Promise.all([page.waitForEvent('download'), editor.locator('#editor-export').click()]);
    expect(download.suggestedFilename()).toBe(`${name}.json`);
    const file = testInfo.outputPath(`${name}.json`);
    await download.saveAs(file);
    const text = fs.readFileSync(file, 'utf8');
    expect(JSON.parse(text).name).toBe(name);
    // load something else, then the exported file
    await editor.locator('#editor-preset').selectOption(name === PRESETS[0] ? PRESETS[1] : PRESETS[0]);
    await expect(editor.locator('#editor-json')).not.toHaveValue(text);
    await editor.locator('#editor-file').setInputFiles(file);
    await expect(editor.locator('#editor-json')).toHaveValue(text);
    await expect(field(editor, 'name')).toHaveValue(name);
    await expect(editor.locator('#editor-errors li')).toHaveCount(0);
    const [again] = await Promise.all([page.waitForEvent('download'), editor.locator('#editor-export').click()]);
    const second = testInfo.outputPath(`${name}.again.json`);
    await again.saveAs(second);
    expect(fs.readFileSync(second, 'utf8')).toBe(text);
  });
}

test('round trip of an edited preset: change fields, export, re-import, apply; an invalid file is refused', async ({ page }, testInfo) => {
  await open(page, '?seed=3');
  const editor = await openEditor(page);
  await editor.locator('#editor-preset').selectOption('tetra-league-s2');
  await field(editor, 'board_width').fill('8');
  await field(editor, 'garbage.cap.base').fill('6');
  await expect(editor.locator('#editor-errors li')).toHaveCount(0);
  const [download] = await Promise.all([page.waitForEvent('download'), editor.locator('#editor-export').click()]);
  const file = testInfo.outputPath('edited.json');
  await download.saveAs(file);
  const text = fs.readFileSync(file, 'utf8');
  const rules = JSON.parse(text);
  expect(rules.board_width).toBe(8);
  expect(rules.garbage.cap.base).toBe(6);
  // back to the unedited preset, then the exported file: the form and the JSON show the edits again
  await editor.locator('#editor-preset').selectOption('tetra-league-s2');
  await expect(field(editor, 'board_width')).toHaveValue('10');
  await editor.locator('#editor-file').setInputFiles(file);
  await expect(editor.locator('#editor-json')).toHaveValue(text);
  await expect(field(editor, 'board_width')).toHaveValue('8');
  await expect(field(editor, 'garbage.cap.base')).toHaveValue('6');
  await editor.locator('#editor-apply').click();
  await expect(editor).toBeHidden();
  await page.waitForFunction(() => window.__arena.state === 'running');
  expect(await page.evaluate(() => window.__arena.snapshot().width)).toBe(8);
  // a file with an invalid value: the engine's message, Apply disabled
  const bad = testInfo.outputPath('bad.json');
  fs.writeFileSync(bad, JSON.stringify({ ...rules, board_width: 99 }, null, 2));
  const again = await openEditor(page);
  await again.locator('#editor-file').setInputFiles(bad);
  await expect(again.locator('[data-path="board_width"] .err')).toHaveText('99 is out of range (allowed: 4..=24)');
  await expect(again.locator('#editor-errors')).toContainText('board_width: 99 is out of range (allowed: 4..=24)');
  await expect(again.locator('#editor-apply')).toBeDisabled();
});

test('a changed field is applied: board width 6 restarts the game on a 6-wide board', async ({ page }) => {
  await open(page, '?preset=40l&seed=3&autostart=1');
  await frames(page, 5);
  const editor = await openEditor(page);
  expect(await page.evaluate(() => window.__arena.state)).toBe('paused');
  await field(editor, 'board_width').fill('6');
  await expect(editor.locator('#editor-json')).toHaveValue(/"board_width": 6,/);
  await expect(editor.locator('#editor-apply')).toBeEnabled();
  await editor.locator('#editor-apply').click();
  await expect(editor).toBeHidden();
  await expect(page.locator('#preset option:checked')).toHaveText('40l (edited)');
  await page.waitForFunction(() => window.__arena.state === 'running');
  await frames(page, 2);
  const snap = await page.evaluate(() => window.__arena.snapshot());
  expect(snap.width).toBe(6);
  expect(snap.seats[0].board.every((row) => row.length === 6)).toBe(true);
  expect(Math.max(...snap.seats[0].piece.cells.filter((_, i) => i % 2 === 0))).toBeLessThan(6);
  // Reset keeps the edited rules; choosing a preset drops them
  await page.locator('#reset').click();
  expect(await page.evaluate(() => window.__arena.snapshot().width)).toBe(6);
  await page.locator('#preset').selectOption('40l');
  expect(await page.evaluate(() => window.__arena.snapshot().width)).toBe(10);
});

test('invalid values: the engine message next to the field, Apply disabled', async ({ page }) => {
  await open(page);
  const editor = await openEditor(page);
  const apply = editor.locator('#editor-apply');
  await field(editor, 'board_width').fill('99');
  await expect(editor.locator('[data-path="board_width"] .err')).toHaveText('99 is out of range (allowed: 4..=24)');
  await expect(field(editor, 'board_width')).toHaveClass(/invalid/);
  await expect(apply).toBeDisabled();
  await field(editor, 'board_width').fill('10');
  await expect(apply).toBeEnabled();
  // a nested field
  await field(editor, 'garbage.cap.base').fill('-1');
  await expect(editor.locator('[data-path="garbage.cap.base"] .err')).toHaveText(
    '-1 is invalid (allowed: a finite number >= 0)',
  );
  await expect(editor.locator('#editor-errors')).toContainText('garbage.cap.base: -1 is invalid');
  await expect(apply).toBeDisabled();
  await field(editor, 'garbage.cap.base').fill('8');
  await expect(apply).toBeEnabled();
  // broken JSON in the textarea
  const json = editor.locator('#editor-json');
  const text = await json.inputValue();
  await json.fill(text.slice(0, -3));
  await expect(editor.locator('#editor-errors')).toContainText('JSON:');
  await expect(apply).toBeDisabled();
  await expect(editor.locator('#editor-export')).toBeDisabled();
  await json.fill(text.replace('"board_height": 20', '"board_height": 22'));
  await expect(apply).toBeEnabled();
  await expect(field(editor, 'board_height')).toHaveValue('22');
});

test('enums, optional objects and data variants are edited through the form', async ({ page }) => {
  await open(page, '?preset=40l&seed=3');
  const editor = await openEditor(page);
  const json = async () => JSON.parse(await editor.locator('#editor-json').inputValue());
  await editor.locator('[data-path="garbage.passthrough"] select').selectOption('full');
  expect((await json()).garbage.passthrough).toBe('full');
  // levels: null in 40L, enabled from a preset's values
  const levels = editor.locator('fieldset[data-path="levels"] legend input[type="checkbox"]');
  await expect(levels).not.toBeChecked();
  await levels.check();
  expect((await json()).levels).not.toBeNull();
  await expect(field(editor, 'levels.starting')).toBeVisible();
  await levels.uncheck();
  expect((await json()).levels).toBeNull();
  // objective: lines 40 → timed (a data variant)
  await editor.locator('[data-path="objective"] select').selectOption('timed');
  expect(Object.keys((await json()).objective)).toEqual(['timed']);
  await field(editor, 'objective.timed.frames').fill('240');
  expect((await json()).objective).toEqual({ timed: { frames: 240 } });
  await expect(editor.locator('#editor-apply')).toBeEnabled();
  // applied: a 4-second timed game ends with its score
  await editor.locator('#editor-apply').click();
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 20_000 });
  const s = await seat(page);
  expect(s.outcome).toBe('cleared');
  await expect(page.locator('.view.big .ov .t')).toHaveText("TIME'S UP");
  await expect(page.locator('.view.big .ov .v')).toHaveText(String(s.stats.score));
});

test('TETR.IO room config import (with the engine messages)', async ({ page }) => {
  await open(page);
  const editor = await openEditor(page);
  await editor.locator('#tetrio summary').click();
  const input = editor.locator('#tetrio-json');
  await input.fill('{"boardwidth": 8, "foo": 1}');
  await editor.locator('#tetrio-convert').click();
  await expect(editor.locator('#tetrio-messages')).toHaveText('foo: unknown option');
  await expect(field(editor, 'board_width')).toHaveValue('10');
  await input.fill('{"boardwidth": 8, "boardheight": 22, "garbagespeed": 30, "passthrough": "full"}');
  await editor.locator('#tetrio-convert').click();
  await expect(editor.locator('#tetrio-messages')).toContainText('Imported');
  await expect(field(editor, 'board_width')).toHaveValue('8');
  await expect(field(editor, 'garbage.speed')).toHaveValue('30');
  await expect(editor.locator('[data-path="garbage.passthrough"] select')).toHaveValue('full');
  await editor.locator('#editor-apply').click();
  expect(await page.evaluate(() => [window.__arena.snapshot().width, window.__arena.snapshot().height])).toEqual([8, 22]);
});
