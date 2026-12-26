// The packed extension in a real Firefox: `sh extension/build.sh`, then `node --test extension/test.mjs`. It starts the
// Firefox of the browser tests (e2e/), without a window and with a throwaway profile. FIREFOX=<program> names another
// one. Do not name the Firefox you use while an update waits in it: every start installs the update, this one too.
// It is driven over Marionette, Firefox's built-in remote control (length-prefixed JSON on a local port).

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { connect } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { after, before, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const PLAYWRIGHT = '../e2e/node_modules/@playwright/test/index.mjs';
const FIREFOX = process.env.FIREFOX ?? (await import(PLAYWRIGHT)).firefox.executablePath();
const XPI = fileURLToPath(new URL('tetrio-bot.xpi', import.meta.url));
const { id: ID } = JSON.parse(readFileSync(new URL('manifest.json', import.meta.url))).browser_specific_settings.gecko;
const CSS_ID = `${ID.replace(/[^a-z0-9_-]/g, '_')}-browser-action`;
const PROFILE = mkdtempSync(path.join(tmpdir(), 'tetrio-bot-firefox-'));

let firefox, socket;
let last = 0;
const waiting = new Map();

/** One Marionette command; its answer, or the error it reports. */
function send(name, params = {}) {
  const text = Buffer.from(JSON.stringify([0, ++last, name, params]));
  socket.write(`${text.length}:`);
  socket.write(text);
  return new Promise((resolve, reject) => {
    waiting.set(last, { resolve, reject });
    setTimeout(() => reject(new Error(`${name}: no answer in 30 s`)), 30_000).unref(); // a page that hangs
  });
}

/** Runs `body` (a function's text) in the tab, or in Firefox's own window. */
const run = async (body, ...args) => (await send('WebDriver:ExecuteScript', { script: body, args, sandbox: null })).value;

async function until(what, check) {
  for (let i = 0; i < 200; i++) {
    const value = await check();
    if (value) return value;
    await sleep(50);
  }
  assert.fail(`waited 10 s for ${what}`);
}

const arena = (what) => run(`return window.__arena?.${what}`);
const ready = () => until('the page', () => arena('ready'));
const key = (value, ...types) =>
  send('WebDriver:PerformActions', { actions: [{ type: 'key', id: 'keys', actions: types.map((type) => ({ type, value })) }] });
const press = (value) => key(value, 'keyDown', 'keyUp');
const click = (selector) => run('document.querySelector(arguments[0]).click()', selector);
const tabs = () => send('WebDriver:GetWindowHandles');
const banners = () => run('return document.querySelector("#banners").textContent');
const source = () => run('return document.querySelector("#controls-source").textContent');

/** Presses the extension's button, which has to be in the toolbar itself, not in a menu; and only when Firefox has put
 *  background.js to sleep, as it does between two presses. */
async function toolbarButton() {
  const button = `#nav-bar #${CSS_ID} toolbarbutton`;
  await send('Marionette:SetContext', { value: 'chrome' });
  await until('the button', () => run('return !!document.querySelector(arguments[0])', button));
  const state = 'return WebExtensionPolicy.getByID(arguments[0]).extension.backgroundState';
  await until('background.js asleep', async () => (await run(state, ID)) === 'stopped');
  await click(button);
  await send('Marionette:SetContext', { value: 'content' });
}

before(async () => {
  // background.js sleeps after 0.2 s, not 30 s
  const prefs = 'user_pref("marionette.port", 0);\nuser_pref("extensions.background.idle.timeout", 200);\n';
  writeFileSync(path.join(PROFILE, 'user.js'), prefs);
  firefox = spawn(FIREFOX, ['-headless', '-no-remote', '-marionette', '-profile', PROFILE], {
    stdio: 'ignore',
    env: { ...process.env, MOZ_REMOTE_ALLOW_SYSTEM_ACCESS: '1' }, // to press the button in the toolbar
  });
  await once(firefox, 'spawn');
  const port = await until('Firefox', () => {
    const file = path.join(PROFILE, 'MarionetteActivePort');
    return existsSync(file) && Number(readFileSync(file, 'utf8'));
  });
  socket = connect(port, '127.0.0.1');
  let data = Buffer.alloc(0);
  socket.on('data', (chunk) => {
    data = Buffer.concat([data, chunk]);
    for (;;) {
      const colon = data.indexOf(':');
      const end = colon + 1 + Number(data.subarray(0, colon));
      if (colon < 0 || data.length < end) return;
      const message = JSON.parse(data.subarray(colon + 1, end));
      data = data.subarray(end);
      if (!Array.isArray(message)) continue; // the greeting
      const [, id, error, value] = message;
      if (error) waiting.get(id).reject(new Error(`${error.error}: ${error.message}`));
      else waiting.get(id).resolve(value);
      waiting.delete(id);
    }
  });
  await once(socket, 'connect');
  await send('WebDriver:NewSession');
  assert.equal((await send('Addon:Install', { path: XPI, temporary: true })).value, ID);
});

after(async () => {
  const gone = once(firefox, 'exit');
  if (socket) send('Marionette:Quit', { flags: ['eForceQuit'] }).catch(() => {});
  if ((await Promise.race([gone, sleep(5000, 'late')])) === 'late') firefox.kill('SIGKILL');
  socket?.destroy();
  rmSync(PROFILE, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
});

test('the toolbar button opens Human vs bot in a new tab, and a second press goes back to it', async () => {
  const [first] = await tabs();
  await toolbarButton();
  const tab = await until('the tab', async () => (await tabs()).find((h) => h !== first));
  await send('WebDriver:SwitchToWindow', { handle: first, focus: true });
  await toolbarButton();
  await send('WebDriver:SwitchToWindow', { handle: tab, focus: false });
  await until('the arena in front', () => run('return !document.hidden'));
  assert.deepEqual(await tabs(), [first, tab]);
  await ready();
  assert.match(await run('return location.href'), /^moz-extension:\/\/[0-9a-f-]+\/index\.html\?mode=human$/);
  assert.deepEqual(await arena('errors'), []);
  assert.match(await run('return document.querySelector("link[rel=icon]").href'), /icon\.svg$/);
});

test('levels, weights and keys are packed as they are in the project, and the page accepts them', async () => {
  for (const file of ['profile.json', 'weights.json', 'controls.json']) {
    const packed = await run('return fetch(arguments[0]).then((r) => r.text())', file);
    assert.equal(packed, readFileSync(new URL(`../${file}`, import.meta.url), 'utf8'), `${file}: build the extension again`);
  }
  assert.equal(await banners(), '');
});

test('a game: your keys and the bot both place pieces', async () => {
  await click('#start');
  await until('the start', () => arena('running'));
  await press(' ');
  const pieces = () => run('return window.__arena.snapshot().seats.map((s) => s.stats.pieces)');
  await until('two pieces each', async () => {
    const [you, bot] = await pieces();
    if (you < 2) await press(' ');
    return you >= 2 && bot >= 2;
  });
  assert.equal(await arena('rejected'), 0);
  assert.deepEqual(await arena('errors'), []);
});

test('a changed key is still there after a reload', async () => {
  await click('#open-controls');
  await click('button[data-bind="hardDrop"]');
  await press('j');
  await click('#controls-apply');
  await send('WebDriver:Refresh');
  await ready();
  assert.match(await run('return document.querySelector("#help").textContent'), /Space\/J hard drop/);
  await click('#open-controls');
  assert.equal(await source(), 'active: kept by the extension');
});

test('controls that cannot be kept, or no longer count, are reported', async () => {
  await run('browser.storage.local.set = () => Promise.reject(new Error("the disk is full"))');
  await click('#controls-apply');
  await until('the message', async () => /cannot keep these controls .*: the disk is full/.test(await banners()));
  await click('#open-controls');
  assert.equal(await source(), 'active: edited in this panel');
  await send('WebDriver:Refresh');
  await ready();
  assert.equal(await banners(), '');
  await run('return browser.storage.local.set({ controls: { keys: { hardDrop: 5 } } })');
  await send('WebDriver:Refresh');
  await ready();
  assert.match(await banners(), /cannot use the controls kept by the extension .*: .*hardDrop/);
  await click('#open-controls');
  assert.equal(await source(), 'active: controls.json');
  await click('#controls-apply');
  await send('WebDriver:Refresh');
  await ready();
  assert.equal(await banners(), '');
});

test('the extension may use its own storage and nothing else, and its page reaches no website', async () => {
  const { permissions, host_permissions, content_scripts } = await run('return browser.runtime.getManifest()');
  assert.deepEqual([permissions, host_permissions ?? [], content_scripts ?? []], [['storage'], [], []]);
  // the page's own policy has to stop it, before anything is sent
  const blocked = `const [done] = arguments;
    document.addEventListener('securitypolicyviolation', (e) => done(e.effectiveDirective + ' ' + e.blockedURI), { once: true });
    setTimeout(done, 3000, 'not stopped');
    fetch('https://website.invalid/').catch(() => {});`;
  const { value } = await send('WebDriver:ExecuteAsyncScript', { script: blocked, args: [], sandbox: null });
  assert.equal(value, 'connect-src https://website.invalid/');
});
