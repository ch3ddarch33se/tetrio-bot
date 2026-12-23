// NOTES.md §5: with turbo=1&nodes=N&seed=S a game is bit-identical across browsers. Runs after the three browser
// projects (its project depends on them): the scripted duel and FFA of tests/modes.spec.js left the SHA-256 of their
// final snapshot per browser under test-results/hashes; all three must be equal.

import fs from 'node:fs';
import { test, expect } from '@playwright/test';
import { hashFile } from '../tests/fixtures.js';

for (const game of ['duel', 'ffa']) {
  test(`the scripted ${game} ends in the same snapshot in Chromium, Firefox and WebKit`, ({}, testInfo) => {
    const hashes = Object.fromEntries(
      ['chromium', 'firefox', 'webkit'].map((b) => [b, fs.readFileSync(hashFile(testInfo, game, b), 'utf8')]),
    );
    expect(hashes.chromium).toMatch(/^[0-9a-f]{64}$/);
    expect(hashes.firefox).toBe(hashes.chromium);
    expect(hashes.webkit).toBe(hashes.chromium);
  });
}
