// The real arena/tb.wasm, loaded through arena/js/wasm.js over HTTP from the arena server exactly as the page
// loads it, answers every request of the native scripted run (crates/wasm/examples/api_script.rs) byte for byte.
// Run from anywhere: node --test e2e/wasm-api.test.mjs (builds the module, the example and the server first).

import { test, before, after } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { load } from '../arena/js/wasm.js';

const root = fileURLToPath(new URL('..', import.meta.url));
const targetDir = process.env.CARGO_TARGET_DIR || path.join(root, 'target');
const exe = process.platform === 'win32' ? '.exe' : '';

let server;
let base;
let script;

function cargo(...args) {
  execFileSync('cargo', args, { cwd: root, stdio: ['ignore', 'inherit', 'inherit'] });
}

before(async () => {
  execFileSync('sh', [path.join(root, 'arena', 'build.sh')], { stdio: ['ignore', 'inherit', 'inherit'] });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tb-wasm-'));
  try {
    const out = path.join(dir, 'script.json');
    // the test profile (opt-level 2): the bots' searches take minutes unoptimised; results are the same
    cargo('run', '--quiet', '--profile', 'test', '-p', 'tb-wasm', '--example', 'api_script', '--', out);
    script = JSON.parse(fs.readFileSync(out, 'utf8'));
  } finally {
    fs.rmSync(dir, { recursive: true }); // 64 MB
  }
  cargo('build', '--quiet', '-p', 'tb-cli', '--bin', 'arena');
  server = spawn(path.join(targetDir, 'debug', `arena${exe}`), ['--root', root, '--port', '0'], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  let text = '';
  for await (const chunk of server.stdout) {
    text += chunk;
    const m = text.match(/http:\/\/\S+\//);
    if (m) {
      base = m[0];
      break;
    }
  }
  assert.ok(base, `the arena server printed no URL: ${text}`);
});

after(async () => {
  if (server && server.exitCode === null) {
    server.kill();
    await once(server, 'exit');
  }
});

test('loads with instantiateStreaming (application/wasm) and with the ArrayBuffer fallback', async () => {
  const res = await fetch(new URL('tb.wasm', base));
  assert.equal(res.headers.get('content-type'), 'application/wasm');
  const bytes = Buffer.from(await res.arrayBuffer());
  const streamed = await load(new URL('tb.wasm', base));
  // A data: URL with a non-wasm MIME type makes instantiateStreaming fail, so this takes the fallback path.
  const fallback = await load(`data:application/octet-stream;base64,${bytes.toString('base64')}`);
  for (const engine of [streamed, fallback]) {
    assert.equal(engine.callJson('{"op":"info"}'), script.responses[0]);
  }
});

test('every op works through the wasm module', async () => {
  const engine = await load(new URL('tb.wasm', base));
  const info = engine.call({ op: 'info' });
  assert.equal(info.ok, true);
  assert.ok(info.features.includes('import_tetrio'));
  assert.deepEqual(info.enums.seat_kinds, ['human', 'bot']);
  const ranks = ['d', 'c', 'b', 'a', 's', 'ss', 'u', 'x'].map((r) => `train-${r}`);
  assert.deepEqual(info.levels, ['beginner', 'easy', 'medium', 'hard', 'expert', 'max', ...ranks]);
  assert.ok(info.presets.includes('quick-play'));
  const plain = ['expert', 'nohold', 'messy', 'gravity', 'volatile', 'doublehole', 'invisible', 'allspin'];
  assert.deepEqual([...info.enums.zenith_mods].sort(), [...plain, ...plain.map((m) => `${m}_reversed`)].sort());
  assert.deepEqual([...info.enums.reversed_mods].sort(), plain.map((m) => `${m}_reversed`).sort());
  assert.deepEqual(info.enums.pieces, ['Z', 'L', 'O', 'S', 'I', 'J', 'T', 'I5']);
  const i5 = info.pieces.find((p) => p.piece === 'I5');
  assert.equal(i5.color, 'I');
  for (const k of info.enums.kicksets) assert.equal(i5.spawn[k].length, 10, k);
  for (const name of info.presets) {
    const { ok, rules } = engine.call({ op: 'preset', name });
    assert.ok(ok, name);
    // a valid ruleset comes back as it went in (normalized: nothing to add)
    assert.deepEqual(engine.call({ op: 'validate_rules', rules }), { ok: true, errors: [], rules });
    const seats = rules.mode === 'solo' ? 1 : 2;
    const made = engine.call({ op: 'match_new', rules, seed: 7, seats: Array(seats).fill({ kind: 'human' }) });
    assert.ok(made.ok, `${name}: ${made.error}`);
    const t = engine.call({
      op: 'match_tick',
      inputs: [{ seat: 0, events: [{ key: 'hardDrop', down: true, subframe: 0 }] }],
    });
    assert.ok(t.ok, `${name}: ${t.error}`);
    assert.equal(t.snapshot.seats[0].stats.pieces, rules.allow_hard_drop ? 1 : 0, name);
    assert.deepEqual(engine.call({ op: 'snapshot' }).snapshot, t.snapshot);
  }
  const imported = engine.call({ op: 'import_tetrio', options: { boardheight: 24 } });
  assert.equal(imported.rules.board_height, 24);
  const controls = engine.call({ op: 'default_controls' }).controls;
  assert.deepEqual(engine.call({ op: 'validate_controls', controls }), { ok: true, errors: [], controls });
  // partial objects are completed with the defaults; non-objects are refused
  assert.deepEqual(engine.call({ op: 'validate_rules', rules: {} }).rules, engine.call({ op: 'preset', name: 'custom' }).rules);
  assert.deepEqual(engine.call({ op: 'validate_controls', controls: {} }).controls, controls);
  for (const bad of [[], 7, 'x']) {
    assert.equal(engine.call({ op: 'validate_rules', rules: bad }).rules, null);
    assert.equal(engine.call({ op: 'validate_controls', controls: bad }).controls, null);
  }
  controls.handling.das = 25;
  assert.deepEqual(engine.call({ op: 'validate_controls', controls }).errors, [
    'handling.das: 25 is out of range (allowed: 1..=20)',
  ]);
});

test('the scripted game and the hostile requests match the native build byte for byte', async () => {
  const engine = await load(new URL('tb.wasm', base));
  assert.equal(script.requests.length, script.responses.length);
  const ticks = script.requests.filter((r) => r.includes('"match_tick"')).length;
  assert.ok(ticks > 1000, `${ticks} ticks`);
  for (let i = 0; i < script.requests.length; i++) {
    const got = engine.callJson(script.requests[i]);
    if (got !== script.responses[i]) {
      assert.equal(got, script.responses[i], `request ${i}: ${script.requests[i].slice(0, 200)}`);
    }
  }
  const final = JSON.parse(script.responses.at(-4)).snapshot;
  assert.ok(final.finished);
  assert.ok(final.seats.every((s) => s.stats.lines > 0 && s.stats.sent > 0 && s.stats.tanked > 0));
  // the Quick Play games (Zenith runs, floats included) are part of it
  const zenith = script.responses.filter((r) => r.includes('"zenith":{"altitude"'));
  assert.ok(zenith.length > 1000, `${zenith.length} Quick Play responses`);
  // a bot duel and a 6-seat FFA played to their ends by match_run, identical final snapshots
  const ends = script.responses
    .filter((r) => r.includes('"ranks":'))
    .map((r) => JSON.parse(r))
    .filter((r) => r.finished);
  for (const n of [2, 6]) {
    const end = ends.find((r) => r.ranks.length === n);
    assert.ok(end, `a finished ${n}-seat match_run`);
    assert.deepEqual([...end.ranks].sort(), Array.from({ length: n }, (_, i) => i + 1));
    assert.ok(end.snapshot.seats.every((s) => s.kind === 'bot' && s.stats.pieces > 10));
  }
  // the worker path: observe, tbp_rules and tbp sessions, moves through match_tick
  const tbp = script.requests.filter((r) => r.includes('"op":"tbp"')).length;
  assert.ok(tbp > 100, `${tbp} tbp requests`);
  const moved = script.requests.filter((r) => r.includes('"moves":[{')).length;
  assert.ok(moved > 50, `${moved} ticks with bot moves`);
});

test('a panic traps, is reported, and the next call runs on a fresh instance', async () => {
  const engine = await load(new URL('tb.wasm', base));
  assert.ok(engine.call({ op: 'match_new', rules: {}, seed: 1, seats: [{ kind: 'human' }] }).ok);
  const r = engine.call({ op: 'debug_panic' });
  assert.equal(r.ok, false);
  assert.match(r.error, /^panic: debug_panic requested \(at crates\/wasm\/src\/lib\.rs:\d+\)$/);
  assert.equal(engine.call({ op: 'snapshot' }).error, 'no match (call match_new first)');
  for (let k = 0; k < 3; k++) assert.equal(engine.call({ op: 'debug_panic' }).ok, false);
  assert.equal(engine.callJson('{"op":"info"}'), script.responses[0]);
});

test('the bot configuration (profile.json, weights.json) survives a panic', async () => {
  const engine = await load(new URL('tb.wasm', base));
  const read = (f) => JSON.parse(fs.readFileSync(path.join(root, f), 'utf8'));
  assert.ok(engine.call({ op: 'bot_config', profiles: read('profile.json'), weights: read('weights.json') }).ok);
  const rules = engine.call({ op: 'preset', name: '40l' }).rules;
  const seats = [{ kind: 'bot', weights: 'default' }, { kind: 'bot' }];
  const rulesMsgs = () => {
    const made = engine.call({ op: 'match_new', rules, seed: 1, seats });
    assert.ok(made.ok, made.error);
    return [0, 1].map((seat) => engine.call({ op: 'tbp_rules', seat }).msg);
  };
  const before = rulesMsgs();
  assert.equal(engine.call({ op: 'debug_panic' }).ok, false);
  assert.deepEqual(rulesMsgs(), before);
  assert.equal(engine.call({ op: 'debug_panic' }).ok, false);
  assert.deepEqual(rulesMsgs(), before);
});

// README "Evaluation weights": a missing key keeps the seed value, an unknown key refuses the whole file (the
// previous configuration stays; the page then plays the built-in weights and shows a banner).
test('a weight set may leave keys out but not name unknown ones', async () => {
  const engine = await load(new URL('tb.wasm', base));
  const rules = engine.call({ op: 'preset', name: 'tetra-league-s2' }).rules;
  const weightsOf = (sets) => {
    assert.ok(engine.call({ op: 'bot_config', weights: sets }).ok);
    assert.ok(engine.call({ op: 'match_new', rules, seed: 1, seats: [{ kind: 'bot' }] }).ok);
    return engine.call({ op: 'tbp_rules', seat: 0 }).msg.weights;
  };
  const seed = weightsOf({});
  assert.equal(seed.score, 0);
  const partial = weightsOf({ default: { holes: -3 } });
  assert.deepEqual(partial, { ...seed, holes: -3 });
  for (const sets of [{ default: { holes: -3, nope: 1 } }, { blitz: { scores: 1 } }]) {
    const r = engine.call({ op: 'bot_config', weights: sets });
    assert.equal(r.ok, false);
    assert.match(r.error, /unknown field `(nope|scores)`/);
  }
  assert.ok(engine.call({ op: 'match_new', rules, seed: 1, seats: [{ kind: 'bot' }] }).ok);
  assert.deepEqual(engine.call({ op: 'tbp_rules', seat: 0 }).msg.weights, partial);
});

test('cost of one match_tick + snapshot (1, 2, 16 seats)', async () => {
  const engine = await load(new URL('tb.wasm', base));
  const rules = engine.call({ op: 'preset', name: 'tetra-league-s2' }).rules;
  rules.stock = 10; // keep every seat playing for the whole measurement
  const keys = ['moveLeft', 'moveRight', 'rotateCW', 'hardDrop'];
  let seed = 1;
  const random = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648;
  const report = {};
  for (const seats of [1, 2, 16]) {
    engine.call({ op: 'match_new', rules, seed: 3, seats: Array(seats).fill({ kind: 'human' }) });
    const requests = [];
    for (let f = 0; f < 600; f++) {
      const inputs = [];
      for (let s = 0; s < seats; s++) {
        const r = random();
        if (r < 0.3) {
          const key = r < 0.02 ? keys[3] : keys[Math.floor(r * 10) % 3];
          inputs.push({ seat: s, events: [{ key, down: true, subframe: 0 }, { key, down: false, subframe: 0.5 }] });
        }
      }
      requests.push(JSON.stringify({ op: 'match_tick', inputs }));
    }
    let wasm = 0;
    let parse = 0;
    for (const req of requests) {
      const t0 = performance.now();
      const text = engine.callJson(req);
      const t1 = performance.now();
      assert.equal(JSON.parse(text).ok, true, text.slice(0, 200));
      parse += performance.now() - t1;
      wasm += t1 - t0;
    }
    const us = (ms) => Math.round((ms * 1000) / requests.length);
    report[seats] = { call_us: us(wasm), json_parse_us: us(parse) };
  }
  console.log(`match_tick + snapshot under node (600 frames each): ${JSON.stringify(report)}`);
});
