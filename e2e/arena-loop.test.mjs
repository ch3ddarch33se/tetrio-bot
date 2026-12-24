// The arena's realtime loop itself (arena/js/game.js) with its real bot workers (arena/js/bot-worker.js, each on
// its own tb.wasm instance) on a fake 60 Hz clock, every worker reply arriving before the next animation frame:
// a node-bound bot match is the game `match_run` (tb_bot::Driver, the arena's turbo) plays, lock for lock and frame
// for frame, and a Quick Play round whose rest is computed at once (`Game.skip`) is the one played to its end at 60 Hz
// (NOTES.md §5). Run by `npm test` (needs arena/tb.wasm: arena/build.sh).

import { test, before } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const FRAME_MS = 1000 / 60;

// --- the browser globals game.js and bot-worker.js use
let clock = 0;
/** Milliseconds every look at the clock takes (0: the clock stands still but for the tests' own steps). */
let look = 0;
let raf = null;
Object.defineProperty(globalThis, 'performance', { value: { now: () => (clock += look) }, configurable: true });
globalThis.document = { hidden: false, addEventListener() {} };
globalThis.requestAnimationFrame = (cb) => {
  raf = cb;
  return 1;
};
globalThis.cancelAnimationFrame = () => {
  raf = null;
};
const httpFetch = globalThis.fetch;
globalThis.fetch = async (url) => {
  const u = new URL(url);
  if (u.protocol !== 'file:') return httpFetch(url);
  return new Response(fs.readFileSync(u), { headers: { 'content-type': 'application/wasm' } });
};
// a worker: a fresh instance of the bot-worker.js module (its own `load()`), messages delivered in posting order
globalThis.onmessage = null;
const inbox = [];
const workers = [];
/** Requests for a move wait here, if it is a list, until a test hands them on: the workers think. */
let thinking = null;
let imports = Promise.resolve();
globalThis.Worker = class {
  onmessage = null;
  handler;
  /** What the page posted before the worker's {up} (message keys). */
  beforeUp = [];
  up = false;
  constructor(url) {
    const n = workers.push(this) - 1;
    // one module at a time: each one's global `onmessage` is read before the next module sets its own
    this.handler = imports = imports.then(async () => {
      await import(`${url.href}?worker=${n}`);
      return globalThis.onmessage;
    });
  }
  postMessage(data) {
    if (!this.up) this.beforeUp.push(Object.keys(data).join());
    (thinking && data.start ? thinking : inbox).push([this, structuredClone(data)]);
  }
  terminate() {}
};

/** Delivers every message posted to a worker, and each reply to the page, before the next animation frame. */
async function deliver() {
  while (inbox.length) {
    const [w, data] = inbox.shift();
    const handler = await w.handler;
    globalThis.postMessage = (m) => {
      w.up ||= m.up === true;
      w.onmessage?.({ data: structuredClone(m) });
    };
    await handler({ data });
  }
}

let Game;
let load;

before(async () => {
  execFileSync('sh', [path.join(root, 'arena', 'build.sh')], { stdio: ['ignore', 'inherit', 'inherit'] });
  ({ Game } = await import('../arena/js/game.js'));
  ({ load } = await import('../arena/js/wasm.js'));
});

const wasmUrl = () => new URL('../arena/tb.wasm', import.meta.url);
const pieces = (snap) => snap.seats.map((s) => s.stats.pieces);
const seatStats = (snap) => snap.seats.map((s) => ({ ...s.stats, board: s.board.join('/'), outcome: s.outcome }));

/** Locks as [frame, seat, pieces] of a game played frame by frame by `step()`, which returns the new snapshot. */
function noteLocks(locks, before, after, frame) {
  after.forEach((n, seat) => n !== before[seat] && locks.push([frame, seat, n]));
}

/** The realtime game: game.js ticking once per animation frame, the workers answering in between. `endFirst`: a
 *  match is started and ended before any worker message is delivered, and the match is then made again.
 *  `onFrame(game)` runs before each animation frame, `onEngine` gets the engine first. */
async function realtime(rules, seed, seats, pace, maxFrames, endFirst, onFrame = () => {}, onEngine = () => {}) {
  const engine = await load(wasmUrl());
  onEngine(engine);
  const errors = [];
  const input = { mode: 'off', reset() {}, drain: () => null, releaseAll() {}, hoist() {} };
  const hooks = { frame() {}, state() {}, error: (m) => errors.push(m), notice() {} };
  const game = new Game(engine, input, hooks);
  game.maxFrames = maxFrames;
  game.newMatch({ rules, seed, seats, pace });
  if (endFirst) {
    game.start(false);
    game.newMatch({ rules, seed, seats, pace });
  }
  const t0 = clock;
  game.start(false);
  await deliver();
  const locks = [];
  for (let n = 1; raf; n++) {
    const f = game.frame;
    const before = pieces(game.snapshot);
    onFrame(game);
    // a whisker past the n-th frame boundary: exactly one tick per animation frame
    clock = t0 + n * FRAME_MS + 1e-3;
    const cb = raf;
    raf = null;
    cb();
    assert.equal(game.frame, f + 1, `one frame per animation frame (frame ${f}, state ${game.state})`);
    noteLocks(locks, before, pieces(game.snapshot), f);
    await deliver();
  }
  game.dispose();
  assert.deepEqual(errors, []);
  return { locks, frame: game.frame, finished: game.snapshot.finished, seats: seatStats(game.snapshot) };
}

/** The same match by match_run, one frame per call. */
async function turbo(rules, seed, seats, maxFrames) {
  const engine = await load(wasmUrl());
  let r = engine.call({ op: 'match_new', rules, seed, seats });
  assert.ok(r.ok, r.error);
  let snap = r.snapshot;
  const locks = [];
  while (!snap.finished && snap.frame < maxFrames) {
    const f = snap.frame;
    r = engine.call({ op: 'match_run', max_frames: 1 });
    assert.ok(r.ok, r.error);
    noteLocks(locks, pieces(snap), pieces(r.snapshot), f);
    snap = r.snapshot;
  }
  return { locks, frame: snap.frame, finished: snap.finished, seats: seatStats(snap) };
}

/**
 * What the player sees of a training bot (NOTES.md §5): in every frame its piece is where the keys pressed so far have
 * moved it, the last key falling into the frame the move locks in; and the snapshot's `missed` is the last suggestion
 * with one, counted. `game` is a realtime game's; the expected values come from the calls game.js makes.
 */
function watchSeat(engine, seat) {
  const seen = { plans: 0, moved: 0, missed: 0 };
  let plan = null;
  let missed = null;
  const call = engine.call.bind(engine);
  engine.call = (req, ...rest) => {
    const r = call(req, ...rest);
    if (req.op === 'show_keys' && req.seat === seat) {
      assert.ok(r.ok, r.error);
      plan = { at: req.at, cells: r.cells };
      seen.plans++;
    }
    if (req.op !== 'match_tick') return r;
    const s = r.snapshot.seats[seat];
    const f = r.snapshot.frame - 1; // the frame this tick played
    const move = req.moves?.find((m) => m.seat === seat);
    if (move && !r.rejected.some((x) => x.seat === seat)) {
      assert.equal(f, plan.at.at(-1), 'the move locks with its last key');
      plan = null;
      if (move.info.missed) missed = { what: move.info.missed, frame: f, count: ++seen.missed };
    } else if (plan && s.piece) {
      const i = plan.at.findLastIndex((a) => a <= f);
      if (i >= 0) {
        assert.deepEqual(s.piece.cells, plan.cells[i], `frame ${f}: key ${i}`);
        seen.moved++;
      }
    }
    assert.deepEqual(s.missed, missed);
    return r;
  };
  return seen;
}

test('the keys of a training bot are seen at their times, and what it let go is counted', async () => {
  const engine = await load(wasmUrl());
  const rules = engine.call({ op: 'preset', name: 'tetra-league-s2' }).rules;
  // (alone: no garbage, so no plan goes stale)
  const seats = [{ kind: 'bot', profile: 'train-b' }];
  assert.ok(engine.call({ op: 'match_new', rules, seed: 4, seats }).ok);
  const pace = [paceOf(engine.call({ op: 'tbp_rules', seat: 0 }).msg.profile.pps)];
  let seen;
  const rt = await realtime(rules, 4, seats, pace, 3600, false, undefined, (e) => (seen = watchSeat(e, 0)));
  assert.ok(seen.plans >= rt.locks.length && rt.locks.length > 20, JSON.stringify(seen));
  assert.ok(seen.moved > 2 * rt.locks.length, JSON.stringify(seen));
  assert.ok(seen.missed > 0, JSON.stringify(seen));
});

/** main.js's realtime pace of a PPS (tb_bot::frames_per_piece). */
const paceOf = (pps) => Math.max(1, Math.ceil((60 / pps) * (1 - 1e-6)));

async function sameGame(preset, n, level, seed, maxFrames, endFirst = false) {
  const engine = await load(wasmUrl());
  const rules = engine.call({ op: 'preset', name: preset }).rules;
  const seats = Array.from({ length: n }, () => ({ kind: 'bot', profile: level }));
  assert.ok(engine.call({ op: 'match_new', rules, seed, seats }).ok);
  const pace = seats.map((_, seat) => paceOf(engine.call({ op: 'tbp_rules', seat }).msg.profile.pps));
  const made = workers.length;
  const rt = await realtime(rules, seed, seats, pace, maxFrames, endFirst);
  if (endFirst) {
    // one pool: the ended match's workers, taken over; nothing but hello was posted to them before their "up"
    const pool = Math.min(n, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
    assert.deepEqual(workers.slice(made).map((w) => w.beforeUp), Array(pool).fill(['hello']));
  }
  const tu = await turbo(rules, seed, seats, maxFrames);
  const what = `${preset} ${n} seats, ${level.pps ? 'a level of its own' : level}, seed ${seed}`;
  assert.ok(tu.locks.length > 20, `${what}: ${tu.locks.length} locks`);
  const i = tu.locks.findIndex((l, k) => JSON.stringify(l) !== JSON.stringify(rt.locks[k]));
  assert.equal(i, -1, `${what}: lock ${i} is ${JSON.stringify(rt.locks[i])} realtime, ${JSON.stringify(tu.locks[i])} turbo`);
  assert.deepEqual(rt, tu, what);
}

for (const level of ['beginner', 'easy', 'medium']) {
  test(`a realtime duel of ${level} bots is the turbo game, lock for lock`, async () => {
    for (const seed of [1, 2, 3]) await sameGame('tetra-league-s2', 2, level, seed, 3600);
  });
}

// training levels pace each piece by its own time (`tb_bot::Driver::due`); in Quick Play garbage rises while a
// piece waits (seed 1: four times between a seat's observation and its move), and the seat observes again
for (const level of ['train-c', 'train-s']) {
  test(`a realtime duel of ${level} bots is the turbo game, lock for lock`, async () => {
    for (const seed of [1, 2]) await sameGame('tetra-league-s2', 2, level, seed, 3600);
  });
}

// four lines let go are taken the next time (`Observation::well_left`): the worker's session remembers its own answers,
// although it is asked again and again for the same piece (in these games one that forgets plays other moves)
test('a realtime duel of bots that let every other open well go is the turbo game, lock for lock', async () => {
  const b = (await profiles())['train-b'];
  const level = { ...b, human: { ...b.human, miss_four_lines: 1 } };
  for (const seed of [509, 510, 512]) await sameGame('tetra-league-s2', 2, level, seed, 3600);
});

test('a realtime Quick Play match of train-b bots is the turbo game, lock for lock', async () => {
  await sameGame('quick-play', 4, 'train-b', 1, 3600);
});

test('a realtime 4-bot free-for-all is the turbo game, lock for lock', async () => {
  await sameGame('royale', 4, 'easy', 5, 2400);
});

test('a realtime duel ended before its workers answer: the next match takes them over and is the turbo game', async () => {
  await sameGame('tetra-league-s2', 2, 'easy', 1, 3600, true);
});

test('training seats of a match begun at PPS max keep the new pace once the slider is moved to a value', async () => {
  const engine = await load(wasmUrl());
  const rules = engine.call({ op: 'preset', name: 'tetra-league-s2' }).rules;
  // main.js at "max": seat pps 60, pace 0
  const seats = [0, 1].map(() => ({ kind: 'bot', profile: 'train-b', pps: 60 }));
  const pace = paceOf(1.08);
  const switchAt = 300;
  const moveSlider = (g) => g.frame === switchAt && g.setPace([pace, pace]);
  const rt = await realtime(rules, 3, seats, [0, 0], 1500, false, moveSlider);
  for (const seat of [0, 1]) {
    const at = rt.locks.filter(([f, s]) => s === seat && f >= switchAt).map(([f]) => f);
    const gaps = at.slice(1).map((f, i) => f - at[i]);
    assert.ok(gaps.length > 15, `seat ${seat}: ${gaps.length} gaps`);
    // its suggestions' times are in frames of pps 60: it falls back to one lock per pace (and wasted keys)
    assert.ok(Math.min(...gaps) >= pace, `seat ${seat}: gaps ${gaps}`);
    const mean = gaps.reduce((a, b) => a + b) / gaps.length;
    assert.ok(mean < pace * 1.2, `seat ${seat}: mean gap ${mean}`);
  }
});

test('a bot asked again while it thinks gets the last of those requests, once it has answered', async () => {
  const engine = await load(wasmUrl());
  const rules = engine.call({ op: 'preset', name: 'quick-play' }).rules;
  const seats = [0, 1].map(() => ({ kind: 'bot', profile: 'train-b' }));
  const pace = paceOf(engine.call({ op: 'info' }).profiles['train-b'].pps);
  // per bot: the match as it was seen last (garbage that enters line by line has it asked again and again)
  const last = [];
  const watch = (e) => {
    const call = e.call.bind(e);
    e.call = (req) => {
      const r = call(req);
      if (req.op === 'observe') last[req.seat] = r.start;
      return r;
    };
  };
  const seen = new Set();
  const answer = ({ frame }) => {
    const bots = thinking.map(([, { id }]) => id);
    assert.equal(new Set(bots).size, bots.length, `frame ${frame}: two requests of one bot wait`);
    for (const [, data] of thinking) {
      if (!seen.has(data)) assert.deepEqual(data.start, last[data.id], `frame ${frame}: an old request was sent`);
      seen.add(data);
    }
    if (frame % 30 === 0) inbox.push(...thinking.splice(0)); // the bots answer twice a second only
  };
  thinking = [];
  try {
    await realtime(rules, 4, seats, [pace, pace], 1800, false, answer, watch);
  } finally {
    thinking = null;
  }
  assert.ok(seen.size > 50, `${seen.size} requests`);
});

// --- `Game.skip`: the rest of a Quick Play round you are out of, computed at once

const KEYS = {
  hold: 'hold', left: 'moveLeft', right: 'moveRight', das_left: 'moveLeft', das_right: 'moveRight',
  cw: 'rotateCW', ccw: 'rotateCCW', flip: 'rotate180', hard_drop: 'hardDrop',
};

/** Your keys, frame by frame (`keys`: frame → KeyEvents): `n` pieces, one every 12 frames, where a bot session of your
 *  own likes them, then hard drops until you are out. */
function you(engine, n, keys) {
  const tbp = (msg) => engine.call({ op: 'tbp', id: 0, msg }).out;
  let next = 0;
  return (snap) => {
    const s = snap.seats[0];
    const f = snap.frame;
    if (!s.piece || f < next) return;
    next = f + 12;
    let taps = ['hardDrop'];
    if (s.stats.pieces < n) {
      const board = s.board.map((row) => [...row].map((c) => (c === '.' ? null : c === 'U' || c === 'W' ? 'G' : c)));
      const queue = [s.piece.piece, ...s.queue];
      tbp({ type: 'start', hold: s.hold, queue, combo: s.combo, back_to_back: s.b2b > 0, board });
      const [{ move_info }] = tbp({ type: 'suggest' });
      tbp({ type: 'stop' });
      taps = move_info.inputs.flatMap((i) => Array(i.startsWith('das') ? 9 : 1).fill(KEYS[i]));
    }
    const at = (i) => i / (2 * taps.length);
    keys.set(f, taps.flatMap((key, i) => [true, false].map((down, j) => ({ key, down, subframe: at(2 * i + j) }))));
  };
}

/**
 * A round against a bot of `level` in game.js: you play `keys` (an empty map: it is filled as you play `n` pieces and
 * top out), and when you have been out for half a second the rest is skipped, `skip` frames at most (null: you wait).
 * Every look at the clock takes `ms`. Returns every lock and the final snapshot, the heights by frame, the frame you
 * left at (0: never) and what the page then posted to the worker.
 */
async function round(level, seed, keys, skip, { n = 120, ms = 0, runNodes } = {}) {
  const engine = await load(wasmUrl());
  const rules = engine.call({ op: 'preset', name: 'quick-play' }).rules;
  const seats = [{ kind: 'human' }, { kind: 'bot', profile: level }];
  assert.ok(engine.call({ op: 'match_new', rules, seed, seats }).ok);
  const { msg } = engine.call({ op: 'tbp_rules', seat: 1 });
  const coach = await load(wasmUrl());
  // (a level without spins drops every piece from above, which is all `you` can do)
  const flawless = { eval_noise: 0, temperature: 0, misdrop: 0, finesse_error: 0, spins: false };
  const profile = { ...coach.call({ op: 'info' }).profiles.medium, ...flawless };
  coach.call({ op: 'tbp', id: 0, msg: { ...msg, profile } });
  const play = keys.size ? () => {} : you(coach, n, keys);
  const seen = { locks: [], heights: [], left: 0, progress: 0, posted: [], errors: [] };
  const call = engine.call.bind(engine);
  engine.call = (req) => {
    const before = game.snapshot && pieces(game.snapshot);
    const r = call(req);
    if (req.op !== 'match_tick') return r;
    noteLocks(seen.locks, before, pieces(r.snapshot), r.frame - 1);
    seen.heights[r.frame] = r.snapshot.seats.map((s) => s.zenith.altitude);
    return r;
  };
  const input = { mode: 'off', reset() {}, drain: () => keys.get(game.frame) ?? null, releaseAll() {}, hoist() {} };
  const error = (m) => seen.errors.push(m);
  const game = new Game(engine, input, { frame() {}, state() {}, progress: () => seen.progress++, error, notice() {} });
  game.newMatch({ rules, seed, seats, pace: [0, paceOf(msg.profile.pps)], runNodes });
  const t0 = clock;
  let out = Infinity;
  look = ms;
  game.start(false);
  await deliver();
  for (let i = 1; raf; i++) {
    clock = t0 + i * FRAME_MS + 1e-3;
    if (!game.snapshot.seats[0].alive) out = Math.min(out, game.frame);
    if (!seen.left && game.frame >= out + 30) {
      seen.left = game.frame;
      if (skip !== null) game.skip(skip);
      seen.posted = inbox.map(([, data]) => data);
    }
    if (game.state === 'running') play(game.snapshot);
    const cb = raf;
    raf = null;
    cb?.();
    await deliver();
  }
  look = 0;
  game.dispose();
  assert.deepEqual(seen.errors, []);
  return { ...seen, state: game.state, snapshot: game.snapshot };
}

const SKIP = 15 * 60 * 60;

/** A round against `level` that you wait for: the first seed's in which the bot has more than ten locks left when you
 *  are out and `winner` wins; with its seed and your keys. */
async function waitedRound(level, winner, n) {
  for (let seed = 1; seed <= 20; seed++) {
    const keys = new Map();
    const r = await round(level, seed, keys, null, { n });
    const rest = r.locks.filter(([f, seat]) => r.left && seat === 1 && f >= r.left);
    if (r.snapshot.winner === winner && rest.length > 10) return { ...r, seed, keys };
  }
  return assert.fail('no such round');
}

const profiles = async () => (await load(wasmUrl())).call({ op: 'info' }).profiles;
/** A bot that misplaces every fifth piece: it tops out before it has climbed to you. */
const clumsy = async () => ({ ...(await profiles()).beginner, pps: 1, misdrop: 0.2 });

for (const [what, level, winner, n] of [
  ['train-b', () => 'train-b', 1, 120],
  ['medium', () => 'medium', 1, 120],
  ['a bot that tops out below you', clumsy, 0, 60],
]) {
  test(`a Quick Play round skipped is the round waited for, lock for lock: ${what}`, async () => {
    const bot = await level();
    const waited = await waitedRound(bot, winner, n);
    assert.equal(waited.snapshot.finished, true);
    // the second time on a clock that runs: slices of a few frames, each reported
    for (const ms of [0, 1]) {
      const skipped = await round(bot, waited.seed, waited.keys, SKIP, { ms });
      assert.equal(skipped.left, waited.left);
      assert.deepEqual(skipped.locks, waited.locks);
      assert.deepEqual(skipped.snapshot, waited.snapshot); // heights, winner, boards
      assert.equal(skipped.state, 'finished');
      if (ms) assert.ok(skipped.progress > 10, `${skipped.progress} reports`);
    }
  });
}

test('a skipped round still open at its limit ends there, undecided, with the heights of that frame', async () => {
  const waited = await waitedRound('train-b', 1, 120);
  const { state, snapshot, left } = await round('train-b', waited.seed, waited.keys, 200);
  assert.deepEqual([state, snapshot.finished, snapshot.winner, snapshot.frame], ['finished', false, null, left + 200]);
  assert.deepEqual(snapshot.seats.map((s) => s.zenith.altitude), waited.heights[left + 200]);
});

test('a level that thinks by the clock plays the skipped rest at the node budget of turbo', async () => {
  const bot = { ...(await profiles()).max, pps: 1 };
  assert.deepEqual([bot.nodes, bot.think_ms], [0, 150]);
  const r = await round(bot, 1, new Map(), SKIP, { n: 20, ms: 5, runNodes: 1000 });
  assert.deepEqual(r.posted.map((m) => Object.keys(m).join()), ['id,stop', 'id,rules']);
  assert.deepEqual([r.posted[1].rules.profile.nodes, r.posted[1].rules.profile.think_ms], [1000, 0]);
  assert.deepEqual([r.state, r.snapshot.finished], ['finished', true]);
});
