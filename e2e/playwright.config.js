// Playwright end-to-end tests of the arena page (NOTES.md §5) on Chromium, Firefox and WebKit. The webServer is
// the already-built release arena binary (npm's "pretest" builds it and arena/tb.wasm), serving the workspace that
// contains this file, whatever the current directory (paths may contain spaces).

import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, devices } from '@playwright/test';

const root = fileURLToPath(new URL('..', import.meta.url));
const port = Number(process.env.ARENA_TEST_PORT || 47391);
const exe = path.join(process.env.CARGO_TARGET_DIR || path.join(root, 'target'), 'release', 'arena');
const quote = (s) => `'${s.replaceAll("'", "'\\''")}'`;

export default defineConfig({
  testDir: './tests',
  globalSetup: './global-setup.js',
  fullyParallel: true,
  workers: Number(process.env.WORKERS || 6),
  forbidOnly: true,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 15_000 },
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${port}/`,
    viewport: { width: 1280, height: 720 },
    acceptDownloads: true,
    trace: 'retain-on-failure',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'], viewport: { width: 1280, height: 720 } } },
    { name: 'firefox', use: { ...devices['Desktop Firefox'], viewport: { width: 1280, height: 720 } } },
    // no screen recording in WebKit's traces: its GPU process keeps every frame of it (1.4 GB after 20 s of one page,
    // 0.1 GB without), so the suite used up the memory and the swap space of a Mac with 16 GB (2026-12-24)
    {
      name: 'webkit',
      use: {
        ...devices['Desktop Safari'],
        viewport: { width: 1280, height: 720 },
        trace: { mode: 'retain-on-failure', screenshots: false },
      },
    },
    // compares what the three browsers computed (no browser of its own)
    { name: 'browsers-agree', testDir: './cross', dependencies: ['chromium', 'firefox', 'webkit'] },
  ],
  webServer: {
    command: `${quote(exe)} --root ${quote(root)} --port ${port}`,
    url: `http://127.0.0.1:${port}/`,
    reuseExistingServer: false,
    stdout: 'ignore',
    stderr: 'pipe',
    timeout: 30_000,
  },
});
