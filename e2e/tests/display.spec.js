// What the boards show of the snapshot (arena/js/render.js; NOTES.md §5): the garbage meter's segments
// in their status colours, the "KILL n" badge, the B2B and surge counters, the lethal-incoming frame and the
// "targeted by n" badge. A scripted turbo game is scanned frame by frame in the page's own engine (the same seats,
// rules, bot configuration and node budget: the game is deterministic) for frames that show each of them; the page
// is then run to exactly that frame (maxframes) and its boards are read. Both games play the hand-set seed weight sets
// (`seedWeights`), so the frames found do not depend on which tuned sets the project ships. The shipped sets play
// the scripted duel and FFA to the end in modes.spec.js and every preset in presets.spec.js; the KILL badge is
// checked with the seed sets only (with the shipped `default` the seed-22 duel has no kill frame).

import { test, expect, open, seedWeights } from './fixtures.js';

/** The renderer's colours (render.js), by what they mean. */
const PALETTE = {
  travelling: [0x8a, 0x90, 0x9e],
  caution: [0xf4, 0xc1, 0x4d],
  danger: [0xf5, 0x84, 0x3a],
  ready: [0xff, 0x3d, 0x4a],
  entering: [0xd9, 0xdd, 0xe6],
  track: [0x15, 0x19, 0x24],
};
const BORDER = { lethal: [0xff, 0x3d, 0x4a], plain: [0x3a, 0x42, 0x56] };

const dist = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
const nearest = (rgb, palette) =>
  Object.entries(palette)
    .map(([k, c]) => [k, dist(c, rgb)])
    .sort((a, b) => a[1] - b[1])[0][0];
/** The meter colour a pixel shows: ready segments pulse (drawn at 40 %–100 % opacity over the track). */
const meterColour = (rgb) => {
  const track = PALETTE.track;
  const blends = (c) => Array.from({ length: 14 }, (_, k) => 0.35 + k * 0.05).map((a) => c.map((v, j) => a * v + (1 - a) * track[j]));
  return Object.entries(PALETTE)
    .map(([k, c]) => [k, k === 'track' ? dist(c, rgb) : Math.min(...blends(c).map((b) => dist(b, rgb)))])
    .sort((a, b) => a[1] - b[1])[0][0];
};

/**
 * What a frame should show on seat `s`: kill — a lethal spike planned; b2b — B2B ×1 or more and a surge charge;
 * ready / mixed — ready segments / segments of two statuses on the meter (nothing entering); lethal — lethal
 * garbage coming; tby — targeted by someone.
 */
const TESTS = {
  kill: (s) => s.kill?.kill === true,
  b2b: (s) => s.b2b >= 2 && s.surge > 0,
  ready: (s) => s.entering === 0 && s.garbage.some((g) => g.status === 'ready'),
  mixed: (s) => s.entering === 0 && new Set(s.garbage.map((g) => g.status)).size >= 2,
  lethal: (s) => s.lethal,
  tby: (s) => s.targeted_by > 0,
};
const passes = (snap, w) => snap.seats[w.seat].alive && TESTS[w.test](snap.seats[w.seat]);

/**
 * Plays the page's match (`__arena.seats`, the URL's preset, seed and nodes) in a second engine instance one frame
 * at a time and returns, per want {name, seat, test}, the first frame whose snapshot passes it (null if none does
 * before the end).
 */
function scan(page, { preset, seed, nodes, wants }) {
  const sources = Object.fromEntries(Object.entries(TESTS).map(([k, f]) => [k, f.toString()]));
  return page.evaluate(
    async ({ preset, seed, nodes, wants, sources }) => {
      const { load } = await import(new URL('js/wasm.js', location.href).href);
      const engine = await load();
      const read = async (f) => JSON.parse(await (await fetch(f)).text());
      const cfg = engine.call({ op: 'bot_config', profiles: await read('profile.json'), weights: await read('weights.json') });
      if (!cfg.ok) throw new Error(cfg.error);
      const rules = engine.call({ op: 'preset', name: preset }).rules;
      const made = engine.call({ op: 'match_new', rules, seed, seats: window.__arena.seats });
      if (!made.ok) throw new Error(made.error);
      // eslint-disable-next-line no-new-func
      const tests = Object.fromEntries(Object.entries(sources).map(([k, src]) => [k, new Function(`return ${src}`)()]));
      const found = Object.fromEntries(wants.map((w) => [w.name, null]));
      for (let f = 0; f < 20_000; f++) {
        const r = engine.call({ op: 'match_run', max_frames: 1, nodes });
        if (!r.ok) throw new Error(r.error);
        if (r.finished) break;
        for (const w of wants) {
          const s = r.snapshot.seats[w.seat];
          if (found[w.name] === null && s.alive && tests[w.test](s)) found[w.name] = r.frame;
        }
        if (Object.values(found).every((v) => v !== null)) break;
      }
      return found;
    },
    { preset, seed, nodes, wants, sources },
  );
}

/** Opens the page on `query` + `maxframes=frame`, runs it there and returns the snapshot. */
async function runTo(page, query, frame) {
  await open(page, `${query}&autostart=1&maxframes=${frame}`);
  await page.waitForFunction(() => ['stopped', 'finished', 'failed'].includes(window.__arena.state), null, {
    timeout: 60_000,
  });
  expect(await page.evaluate(() => window.__arena.state)).toBe('stopped');
  return page.evaluate(() => window.__arena.snapshot());
}

/** Per seat's board: the meter colour in the middle of each bar from the bottom (entering lines first, then the
 *  segments in order) and the matrix border colour. */
function meters(page, snap) {
  return page.evaluate(
    ({ snap }) =>
      snap.seats.map((seat, i) => {
        const c = document.querySelector(`.view[data-seat="${i}"] canvas.board`);
        const { cell, x0, y0, rows } = Object.fromEntries(Object.entries(c.dataset).map(([k, v]) => [k, Number(v)]));
        const copy = Object.assign(document.createElement('canvas'), { width: c.width, height: c.height });
        const g = copy.getContext('2d', { willReadFrequently: true });
        g.drawImage(c, 0, 0);
        const px = (x, y) => [...g.getImageData(Math.floor(x), Math.floor(y), 1, 1).data.slice(0, 3)];
        const bottom = y0 + rows * cell;
        const bars = [];
        let below = 0;
        const bar = (lines, what) => {
          if (below + lines / 2 < rows) bars.push({ what, rgb: px(x0 / 2, bottom - (below + lines / 2) * cell) });
          below += lines;
        };
        if (seat.entering > 0) bar(seat.entering, 'entering');
        for (const s of seat.garbage) bar(s.amount, s.status);
        return { bars, empty: px(x0 / 2, y0 + cell / 2), border: px(x0 - 1, y0 + rows * cell * 0.5) };
      }),
    { snap },
  );
}

// seed 22: a game that shows every feature below (seed 11 did until wasted finesse keys started to cost time, seed 5
// until the strength round's bot: in both, seat 0 never searched with the kill overrides any more)
const DUEL = '?mode=duel&preset=tetra-league-s2&seed=22&turbo=1&nodes=1500';

test('Duel: the default bots have kill logic; KILL badge, meter colours, B2B / surge and lethal frames', async ({ page }) => {
  await seedWeights(page);
  await open(page, DUEL);
  // Duel's default level is the weakest one with kill logic, for both bots
  const seats = await page.evaluate(() => window.__arena.seats);
  const levels = await page.evaluate(() => [...document.querySelector('#profile').options].map((o) => o.value));
  expect(seats.map((s) => s.profile.kill_logic)).toEqual([true, true]);
  expect(await page.locator('#profile').inputValue()).toBe(await page.locator('#profile-b').inputValue());
  expect(levels.indexOf(await page.locator('#profile').inputValue())).toBe(levels.indexOf('hard'));
  const wants = [
    { name: 'kill', seat: 0, test: 'kill' },
    { name: 'b2b0', seat: 0, test: 'b2b' },
    { name: 'b2b1', seat: 1, test: 'b2b' },
    { name: 'ready', seat: 0, test: 'ready' },
    { name: 'mixed', seat: 1, test: 'mixed' },
    { name: 'lethal', seat: 1, test: 'lethal' },
  ];
  const found = await scan(page, { preset: 'tetra-league-s2', seed: 22, nodes: 1500, wants });
  for (const [k, v] of Object.entries(found)) expect(v, `a frame with ${k}`).not.toBeNull();
  for (const frame of [...new Set(Object.values(found))].sort((a, b) => a - b)) {
    const snap = await runTo(page, DUEL, frame);
    expect(snap.frame).toBe(frame);
    for (const w of wants.filter((w) => found[w.name] === frame)) expect(passes(snap, w), w.name).toBe(true);
    const drawn = await meters(page, snap);
    for (const [i, s] of snap.seats.entries()) {
      const view = page.locator(`.view[data-seat="${i}"]`);
      // kill badge: on the attacker while its last search planned a lethal spike
      const out = !s.alive || s.outcome !== null;
      await expect(view.locator('.badge.kill')).toHaveText(s.kill?.kill && !out ? `KILL ${s.kill.spike}` : '');
      // B2B and surge: the big view's counters, the small view's foot
      if (i === 0) {
        await expect(view.locator('.counter.b2b')).toBeVisible({ visible: s.b2b >= 2 });
        if (s.b2b >= 2) await expect(view.locator('.counter.b2b .v')).toHaveText(`×${s.b2b - 1}`);
        await expect(view.locator('.counter.surge')).toBeVisible({ visible: s.surge > 0 });
        if (s.surge > 0) await expect(view.locator('.counter.surge .v')).toHaveText(String(s.surge));
      } else {
        await expect(view.locator('.foot .b2b')).toHaveText(s.b2b >= 2 ? `B2B×${s.b2b - 1}` : '');
        await expect(view.locator('.foot .surge')).toHaveText(s.surge > 0 ? `S${s.surge}` : '');
      }
      // lethal: the pulsing frame and the red matrix border
      if (s.lethal && !out) await expect(view).toHaveClass(/\blethal\b/);
      else await expect(view).not.toHaveClass(/\blethal\b/);
      expect(nearest(drawn[i].border, BORDER), `seat ${i} border at ${frame}`).toBe(s.lethal ? 'lethal' : 'plain');
      // the meter: one bar per segment, bottom-up, in its status colour; the track above it
      expect(drawn[i].bars.map((b) => meterColour(b.rgb)), `seat ${i} meter at ${frame}`).toEqual(
        drawn[i].bars.map((b) => b.what),
      );
      if (s.garbage.length === 0 && s.entering === 0) expect(meterColour(drawn[i].empty)).toBe('track');
    }
  }
});

const FFA = '?mode=ffa&bots=6&preset=royale&seed=12&turbo=1&nodes=800';

test('FFA: "targeted by n" badges, small boards\' meters and counters follow the snapshot', async ({ page }) => {
  await seedWeights(page);
  await open(page, FFA);
  const wants = [
    { name: 'tby', seat: 0, test: 'tby' },
    { name: 'tbySmall', seat: 3, test: 'tby' },
    { name: 'meter', seat: 2, test: 'ready' },
  ];
  const found = await scan(page, { preset: 'royale', seed: 12, nodes: 800, wants });
  for (const [k, v] of Object.entries(found)) expect(v, `a frame with ${k}`).not.toBeNull();
  for (const frame of [...new Set(Object.values(found))].sort((a, b) => a - b)) {
    const snap = await runTo(page, FFA, frame);
    for (const w of wants.filter((w) => found[w.name] === frame)) expect(passes(snap, w), w.name).toBe(true);
    const drawn = await meters(page, snap);
    let targeted = 0;
    for (const [i, s] of snap.seats.entries()) {
      const view = page.locator(`.view[data-seat="${i}"]`);
      const out = !s.alive || s.outcome !== null;
      await expect(view.locator('.badge.tby')).toHaveText(s.targeted_by > 0 && !out ? `◎ ${s.targeted_by}` : '');
      targeted += s.targeted_by > 0 && !out;
      if (out) continue;
      expect(drawn[i].bars.map((b) => meterColour(b.rgb)), `seat ${i} meter at ${frame}`).toEqual(
        drawn[i].bars.map((b) => b.what),
      );
    }
    expect(targeted).toBeGreaterThan(0);
  }
});
