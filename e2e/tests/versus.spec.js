// Human vs bot (NOTES.md §5): the Game picker and the Rules select in step, the goal line, how each of the four games
// ends (the right winner, in the game's words), the ways to end a Quick Play round without the wait, the series and the
// change of game, the bot's piece moving key by key, the notes of what it let go on purpose, no layout shift, the
// keyboard. No test depends on how strong a level is: the bot is slowed down or sped up by its PPS, and the rules are
// shortened in the editor.

import { readFileSync } from 'node:fs';
import { test, expect, open, frames, seat, greedy, steppedClock } from './fixtures.js';

const GAMES = [
  ['tetra-league-s2', 'Tetra League', 'Knock the bot out.'],
  ['quick-play', 'Quick Play', 'Climb higher than the bot.'],
  ['40l', '40 Lines', 'Clear 40 lines before the bot.'],
  ['blitz', 'Blitz', 'Score more than the bot in 2 minutes. Topping out loses.'],
];
/** A bot that plays a piece every two seconds, and one that plays 30 a second. */
const SLOW = 'profile=beginner&pps=0.5&nodes=100';
const FAST = 'profile=easy&pps=30&nodes=100';

/** The result of a Quick Play round: both heights, and the reason where they read the same. */
const HEIGHTS =
  /^(You win|The bot wins) · [\d.]+ m to [\d.]+ m( \((by less than 1 cm|(it|you) stayed in longer)\))?$/;

const state = (page) => page.evaluate(() => window.__arena.state);
const result = (page) => page.locator('#result');

/** Changes the rules in the editor (`change`: its body, given the rules `r`) and applies them, which starts a game. */
async function editRules(page, change) {
  await page.locator('#edit-rules').click();
  const json = page.locator('#editor-json');
  const rules = JSON.parse(await json.inputValue());
  new Function('r', change)(rules);
  await json.fill(JSON.stringify(rules));
  await expect(page.locator('#editor-errors li')).toHaveCount(0);
  await page.locator('#editor-apply').click();
}

const running = (page) => page.waitForFunction(() => window.__arena.running, null, { timeout: 10_000 });

/** Hard drops until you top out (runs in the page). */
async function drops() {
  const a = window.__arena;
  while (a.state === 'running' && a.snapshot().seats[0].alive) {
    a.pressKey('Space', true);
    a.pressKey('Space', false);
    await new Promise(requestAnimationFrame);
  }
}
const topOut = (page) => page.evaluate(drops);

/** Some three seconds of play in Quick Play that put you ten metres and more above a slow bot, then you top out. */
async function climbAndTopOut(page) {
  await page.evaluate(greedy, { frames: 200, w: 10 });
  await topOut(page);
}

/** On a stepped clock: runs `script` (its promise) in the page, step by step until it is done. */
async function stepThrough(page, step, script) {
  await page.evaluate(`window.__done = false; (${script}).then(() => (window.__done = true)); 0`);
  while (!(await page.evaluate(() => window.__done))) await step();
}

const countdown = (page) => page.locator('.view.big .ov.countdown .t');
const heights = (page) => page.evaluate(() => window.__arena.snapshot().seats.map((s) => s.zenith.altitude));

/**
 * A Tetra League series to 3 whose first round you lost, on Playwright's page clock, which stands still from then on:
 * the pause before the next round lasts until the test moves the clock (`page.clock.runFor`).
 */
async function lostRound(page) {
  await page.clock.install({ time: 0 });
  await open(page, `?mode=human&preset=tetra-league-s2&seed=5&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  await page.evaluate(() => window.__arena.start());
  await topOut(page);
  await page.clock.pauseAt((await page.evaluate(() => Date.now())) + 100);
  await expect(page.locator('#series')).toHaveText('You 0 – 1 Bot · first to 3');
  expect(await state(page)).toBe('finished');
}

test('every game has its goal, and Game, Rules and the URL stay in step', async ({ page }) => {
  await open(page, '?mode=human&seed=1');
  const [game, rules, goal] = ['#game', '#preset', '#goal'].map((id) => page.locator(id));
  // the defaults: Tetra League against the rank-B level, one round, notes on
  await expect(game).toHaveValue('tetra-league-s2');
  await expect(page.locator('#profile')).toHaveValue('train-b');
  await expect(page.locator('#rounds')).toHaveValue('1');
  await expect(page.locator('#mistakes')).toBeChecked();
  await expect(page.locator('#rotate')).not.toBeChecked();
  await expect(game.locator('option')).toHaveText([...GAMES.map((g) => g[1]), 'Other rules']);
  for (const [preset, , text] of GAMES) {
    await game.selectOption(preset);
    await expect(rules).toHaveValue(preset);
    await expect(goal).toHaveText(text);
  }
  for (const [preset, , text] of GAMES) {
    await rules.selectOption(preset);
    await expect(game).toHaveValue(preset);
    await expect(goal).toHaveText(text);
  }
  await rules.selectOption('royale');
  await expect(game).toHaveValue('');
  await expect(goal).toHaveText('Knock the bot out.');
  // "Other rules" hands over to the Rules select
  await game.selectOption('blitz');
  await game.selectOption('');
  await expect(rules).toHaveValue('custom');
  await expect(rules).toBeFocused();
  // edited rules are other rules, with their own goal; rules edited back to a preset are that preset
  await game.selectOption('40l');
  await editRules(page, 'r.objective.lines = 7');
  await expect(rules).toHaveValue('__edited');
  await expect(game).toHaveValue('');
  await expect(goal).toHaveText('Clear 7 lines before the bot.');
  await editRules(page, 'r.objective.lines = 40');
  await expect(rules).toHaveValue('40l');
  await expect(game).toHaveValue('40l');
  // a ruleset you chose goes with you to the other modes
  await page.getByRole('tab', { name: 'Solo' }).click();
  await expect(rules).toHaveValue('40l');
  for (const [preset] of GAMES) {
    await open(page, `?mode=human&preset=${preset}&profile=train-s`);
    await expect(game).toHaveValue(preset);
    await expect(rules).toHaveValue(preset);
    await expect(page.locator('#profile')).toHaveValue('train-s');
  }
});

test('the modes keep their own ruleset until one is chosen', async ({ page }) => {
  await open(page);
  await expect(page.locator('#preset')).toHaveValue('40l');
  await page.getByRole('tab', { name: 'Human vs bot' }).click();
  await expect(page.locator('#preset')).toHaveValue('tetra-league-s2');
  await page.getByRole('tab', { name: 'Solo' }).click();
  await expect(page.locator('#preset')).toHaveValue('40l');
});

test('the level menu shows the training levels first, by rank and PPS', async ({ page }) => {
  await open(page, '?mode=human');
  const options = await page.locator('#profile option').evaluateAll((o) => o.map((x) => [x.value, x.textContent]));
  const ranks = ['d', 'c', 'b', 'a', 's', 'ss', 'u', 'x'];
  expect(options.slice(0, 8).map((o) => o[0])).toEqual(ranks.map((r) => `train-${r}`));
  options.slice(0, 8).forEach(([, text], i) => {
    expect(text).toMatch(new RegExp(`^Rank ${ranks[i].toUpperCase()} · \\d+(\\.\\d+)? PPS$`));
  });
  expect(options.length).toBeGreaterThan(8);
  for (const [value, text] of options.slice(8)) expect(text).toBe(value);
});

test('Tetra League: you top out and the bot wins by KO', async ({ page }) => {
  await open(page, `?mode=human&preset=tetra-league-s2&seed=5&autostart=1&${SLOW}`);
  await topOut(page);
  await expect(result(page)).toHaveText('The bot wins by KO');
  await expect(page.locator('.view.big .ov .t')).toHaveText('KO');
  await expect(page.locator('.view.small .ov .t')).toHaveText('WINNER');
  expect(await page.evaluate(() => window.__arena.winner)).toBe(1);
});

test('Quick Play: out and higher, the bot climbs on, and Next round finishes that at once', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&autostart=1&${SLOW}`);
  await climbAndTopOut(page);
  expect(await state(page)).toBe('running');
  const [you, bot] = await heights(page);
  expect(you).toBeGreaterThan(bot);
  const start = page.locator('#start');
  const beat = `It has to pass your ${you.toFixed(1)} m\\. Next round finishes its climb at once\\.`;
  await expect(page.locator('#goal')).toHaveText(new RegExp(`^The bot is at \\d+\\.\\d m\\. ${beat}$`));
  await expect(start).toHaveText('Next round');
  await expect(start).toHaveAttribute('title', 'Finishes the bot’s climb at once. Then the next round starts.');
  await start.click();
  // the round is played to its end: the bot is out too, or it is as high as you
  await expect(result(page)).toHaveText(HEIGHTS);
  const { finished, winner, seats } = await page.evaluate(() => window.__arena.snapshot());
  expect([finished, seats[0].zenith.altitude]).toEqual([true, you]);
  expect(winner).toBe(seats[1].zenith.altitude >= you ? 1 : 0);
  expect(seats[1].alive).toBe(winner === 1);
  await expect(result(page)).toHaveText(winner === 1 ? /^The bot wins/ : /^You win/);
  // you asked for the next round: it comes after a single game too
  await expect(countdown(page)).toHaveText('3', { timeout: 10_000 });
  await expect(result(page)).toHaveText(/^Last round: (You win|The bot wins) · /);
  expect((await seat(page)).stats.pieces).toBe(0);
});

test('Quick Play: a height reads the same wherever the page shows it', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&autostart=1&${SLOW}`);
  await climbAndTopOut(page);
  /** Both heights, and those the page shows: in the goal line, on each board and in the bot's footer (one frame's). */
  const look = () =>
    page.evaluate(() => {
      const shown = (q) => document.querySelector(q).textContent.match(/\d[\d.]* m\b/g);
      return {
        heights: window.__arena.snapshot().seats.map((s) => s.zenith.altitude),
        goal: shown('#goal'),
        you: [shown('.view.big [data-objective="altitude"]'), shown('.view.big .ov')].flat(),
        bot: [shown('.view.small .ov'), shown('.view.small .foot')].flat(),
        result: shown('#result'),
      };
    });
  const metres = (m, digits = 1) => `${m.toFixed(digits)} m`;
  const climbing = await look();
  const [you, bot] = climbing.heights.map((m) => metres(m));
  expect(climbing).toMatchObject({ goal: [bot, you], you: [you, you], bot: [null, bot], result: null });
  await page.locator('#start').click();
  await expect(result(page)).toHaveText(HEIGHTS);
  // the result: two decimals for heights closer than 0.1 m, the winner's first
  const end = await look();
  const at = end.heights.map((m) => metres(m));
  const digits = Math.abs(end.heights[0] - end.heights[1]) < 0.1 ? 2 : 1;
  const both = [...end.heights].sort((a, b) => b - a).map((m) => metres(m, digits));
  expect(end).toMatchObject({ goal: null, you: [at[0], at[0]], bot: [at[1], at[1]], result: both });
});

/**
 * The first round of a Quick Play series to 3 on a stepped clock: you play some seconds and top out higher than the
 * bot, then `end(step)` brings the round to its end. Returns the result line, the frame you were out at and the last
 * snapshot.
 */
async function steppedRound(page, level, end) {
  const step = await steppedClock(page, `?mode=human&preset=quick-play&seed=3&profile=${level}`);
  await page.locator('#rounds').selectOption('3');
  // the clock's animation frames come at multiples of 16 ms: a start 5 ms after one, so that the end of a game
  // frame (50/3 ms) never meets one and every step is the same game frame in every such round
  await page.clock.runFor(21 - (await page.evaluate(() => performance.now() % 16)));
  await page.evaluate(() => window.__arena.start());
  await stepThrough(page, step, `(${greedy})({ frames: 150, w: 10 }).then(${drops})`);
  expect(await state(page)).toBe('running');
  const out = await page.evaluate(() => window.__arena.frame);
  await end(step);
  await expect(result(page)).toHaveText(HEIGHTS);
  const said = await result(page).textContent();
  return { said, out, ...(await page.evaluate(() => window.__arena.snapshot())) };
}
const pressNext = (page) => page.locator('#start').click();

for (const level of ['train-b', 'medium']) {
  test(`Quick Play: a round you skip ends as the round you wait for (${level})`, async ({ page }) => {
    test.setTimeout(120_000);
    const waited = await steppedRound(page, level, async (step) => {
      while ((await step()) === 'running');
    });
    const skipped = await steppedRound(page, level, () => pressNext(page));
    expect(skipped).toEqual(waited);
    expect(waited.frame - waited.out).toBeGreaterThan(120);
  });
}

test('Quick Play: nothing you set changes a round that only the bot still plays', async ({ page }) => {
  test.setTimeout(120_000);
  const left = await steppedRound(page, 'train-b', () => pressNext(page));
  const goal = page.locator('#goal');
  const touched = await steppedRound(page, 'train-b', async (step) => {
    // while it climbs before your eyes: another game, 30 PPS, another level
    const climbs =
      /^The bot is at \d+\.\d m\. It has to pass your \d+\.\d m\. Next round finishes its climb at once\.$/;
    await page.locator('#game').selectOption('blitz');
    await expect(page.locator('#status')).toContainText('the new settings apply from the next game');
    await page.locator('#pps').fill('60');
    await page.locator('#profile').selectOption('train-x');
    expect(await state(page)).toBe('running');
    for (let i = 0; i < 60; i++) await step();
    await expect(goal).toHaveText(climbs);
    // and while the rest is computed (all in one task, before it is done): half a piece a second, another game
    const during = await page.evaluate(() => {
      const set = (q, value) => {
        document.querySelector(q).value = value;
        document.querySelector(q).dispatchEvent(new Event('change', { bubbles: true }));
      };
      document.querySelector('#start').click();
      const was = window.__arena.state;
      set('#pps', '1');
      set('#game', '40l');
      return [was, window.__arena.state];
    });
    expect(during).toEqual(['skipping', 'skipping']);
  });
  expect(touched).toEqual(left);
  // it is the next round's: the game chosen last, at the pace chosen last
  await expect(page.locator('#series')).toHaveText(/^You (1 – 0|0 – 1) Bot · first to 3$/);
  await expect(goal).toHaveText('Clear 40 lines before the bot.');
  await page.clock.runFor(3100);
  await expect(countdown(page)).toHaveText('3');
  expect((await seat(page)).objective.kind).toBe('lines');
  const bot = await page.evaluate(() => window.__arena.seats[1]);
  expect([bot.profile, bot.pps]).toEqual(['train-x', 0.5]);
  await expect(page.locator('#series')).toHaveText(/^You (1 – 0|0 – 1) Bot · first to 3$/);
});

test('Quick Play: while the rest is computed the page says so, draws none of it and can be used', async ({ page }) => {
  // the bot's moves are let through one by one from the moment `__held` is a list
  await page.addInitScript(() => {
    window.__held = null;
    const Base = window.Worker;
    window.Worker = class extends Base {
      set onmessage(f) {
        super.onmessage = (e) => (window.__held && e.data.seq ? window.__held.push(() => f(e)) : f(e));
      }
    };
  });
  await open(page, `?mode=human&preset=quick-play&seed=3&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  await page.evaluate(() => window.__arena.start());
  await climbAndTopOut(page);
  const [you] = await heights(page);
  const places = () =>
    page.evaluate(() =>
      ['#start', '#versus', '.view.big', '.view.small'].map((q) =>
        JSON.stringify(document.querySelector(q).getBoundingClientRect()),
      ),
    );
  const before = await places();
  await page.evaluate(() => (window.__held = []));
  await page.locator('#start').click();
  const move = async () => {
    await page.waitForFunction(() => window.__held.length > 0);
    await page.evaluate(() => window.__held.shift()());
  };
  const letGo = () =>
    page.evaluate(() => {
      const held = window.__held;
      window.__held = null;
      held.forEach((f) => f());
    });
  await move();
  expect(await state(page)).toBe('skipping');
  await expect(page.locator('.view.big .ov .t')).toHaveText('FINISHING');
  const pass = `It has to pass your ${you.toFixed(1)} m\\.`;
  const goal = new RegExp(`^Finishing the bot’s climb: \\d+\\.\\d m\\. ${pass}$`);
  await expect(page.locator('#goal')).toHaveText(goal);
  await expect(page.locator('#start')).toHaveText('Next round');
  await expect(page.locator('#start')).toBeDisabled();
  await expect(page.locator('#pause')).toBeDisabled();
  expect(await places()).toEqual(before);
  // the frames run on, and the line below the settings with them; the bot's board stays as you left it
  const picture = () => page.evaluate(() => document.querySelector('.view.small canvas.board').toDataURL());
  await page.waitForTimeout(300); // (the flash of its last lock)
  const frame = () => page.evaluate(() => window.__arena.frame);
  const [board, was] = [await picture(), await frame()];
  while ((await frame()) < was + 100) await move();
  await expect(page.locator('#status')).toContainText(`frame ${await frame()}`);
  expect(await picture()).toBe(board);
  // R and Esc have nothing to add; a panel opens, and the next round waits for it to close
  await page.keyboard.press('KeyR');
  await page.keyboard.press('Escape');
  expect(await state(page)).toBe('skipping');
  await page.locator('#open-controls').click();
  await letGo();
  await expect(page.locator('#series')).toHaveText(/^You (1 – 0|0 – 1) Bot · first to 3$/);
  expect(await picture()).not.toBe(board);
  await page.waitForTimeout(3300);
  expect(await state(page)).toBe('finished');
  await page.locator('#controls [data-close]').first().click();
  await expect(countdown(page)).toHaveText('3');
  // Reset ends it halfway
  await running(page);
  await climbAndTopOut(page);
  await page.evaluate(() => (window.__held = []));
  await page.locator('#start').click();
  await move();
  expect(await state(page)).toBe('skipping');
  await page.locator('#reset').click();
  expect(await state(page)).toBe('ready');
  await expect(page.locator('#goal')).toHaveText('Climb higher than the bot.');
  await expect(page.locator('#series')).toHaveText('You 0 – 0 Bot · first to 3');
});

test('Quick Play: undecided after 15 more minutes, the heights decide and the result says so', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  // (one second stands in for the fifteen minutes, in which every bot gets there or tops out)
  await page.evaluate(async () => {
    const { Game } = await import('/js/game.js');
    const { skip } = Game.prototype;
    Game.prototype.skip = function (frames) {
      window.__skip = { frames, from: this.frame };
      skip.call(this, 60);
    };
  });
  await page.evaluate(() => window.__arena.start());
  await climbAndTopOut(page);
  await page.keyboard.press('KeyR');
  await expect(result(page)).toHaveText(/^You win · [\d.]+ m to [\d.]+ m \(stopped after 15 more minutes\)$/);
  const { skip, snapshot } = await page.evaluate(() => ({ skip: window.__skip, snapshot: window.__arena.snapshot() }));
  expect(skip.frames).toBe(15 * 60 * 60);
  expect([snapshot.frame, snapshot.finished]).toEqual([skip.from + 60, false]);
  await expect(page.locator('#series')).toHaveText('You 1 – 0 Bot · first to 3');
  await expect(countdown(page)).toHaveText('3', { timeout: 10_000 });
});

test('Quick Play: the bot is out and higher: give up, climb past it, or R for new pieces', async ({ page }) => {
  test.setTimeout(120_000);
  // a quick and careless level: it is out within seconds, some metres above a player who does nothing
  const shipped = JSON.parse(readFileSync(new URL('../../profile.json', import.meta.url), 'utf8'));
  const clumsy = { ...shipped.beginner, nodes: 100, misdrop: 0.25 };
  await page.route('**/profile.json', (route) => route.fulfill({ json: { ...shipped, clumsy } }));
  const step = await steppedClock(page, '?mode=human&preset=quick-play&seed=7&profile=clumsy&pps=20');
  await page.locator('#rounds').selectOption('3');
  const start = page.locator('#start');
  const series = page.locator('#series');
  const botOut = async () => {
    while ((await step()) === 'countdown');
    await expect(start).toBeDisabled();
    while ((await seat(page, 1)).alive) await step();
    await expect(page.locator('#goal')).toHaveText(
      /^The bot is out at \d+\.\d m\. You are at \d+\.\d m: climb past it\. Give up ends the round here\.$/,
    );
    await expect(start).toHaveText('Give up');
    await expect(start).toBeEnabled();
  };
  await page.evaluate(() => window.__arena.start());
  await botOut();
  await expect(start).toHaveAttribute('title', 'Ends the round with the heights as they are: the bot wins it.');
  await start.click();
  const [you, bot] = await heights(page);
  expect(you).toBeLessThan(bot);
  expect((await seat(page)).alive).toBe(true);
  await expect(result(page)).toHaveText(HEIGHTS);
  await expect(result(page)).toHaveText(/^The bot wins/);
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await expect(start).toHaveText('Next round');
  await expect(start).toHaveAttribute('title', '');
  // (a second press belongs to the first)
  await page.keyboard.press('KeyR');
  expect(await state(page)).toBe('finished');
  // the next round starts as after any round; you climb past the bot and have won
  await page.clock.runFor(3100);
  await expect(countdown(page)).toHaveText('3');
  await botOut();
  await stepThrough(page, step, `(${greedy})({ frames: 1200, w: 10 })`);
  await expect(result(page)).toHaveText(HEIGHTS);
  await expect(result(page)).toHaveText(/^You win/);
  await expect(series).toHaveText('You 1 – 1 Bot · first to 3');
  // R gives nothing up: it starts the round again
  await page.keyboard.press('KeyR');
  await botOut();
  await page.keyboard.press('KeyR');
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 1 – 1 Bot · first to 3');
  expect(await page.evaluate(() => window.__arena.series.game)).toBe(3);
});

test('Quick Play: the bot that climbs past you wins, and not before', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&autostart=1&${FAST}`);
  await topOut(page);
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 60_000 });
  const [you, bot] = (await page.evaluate(() => window.__arena.snapshot())).seats;
  expect(you.alive).toBe(false);
  expect(bot.zenith.altitude).toBeGreaterThan(you.zenith.altitude);
  await expect(result(page)).toHaveText(HEIGHTS);
  await expect(result(page)).toHaveText(/^The bot wins/);
  await expect(page.locator('.view.big .ov .v')).toHaveText(/ m$/);
  await expect(page.locator('.view.small .ov .t')).toHaveText('WINNER');
});

test('40 Lines: the first to clear the lines wins, with the time', async ({ page }) => {
  await open(page, `?mode=human&preset=40l&seed=7&${FAST}`);
  await editRules(page, 'r.objective.lines = 2');
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 30_000 });
  await expect(result(page)).toHaveText(/^The bot wins · 2 lines in 0:\d\d\.\d$/);
  await expect(page.locator('.view.big .ov .s')).toHaveText('2 lines left');
  // you, against a bot that needs twenty seconds for the ten pieces of four lines
  await open(page, `?mode=human&preset=40l&seed=7&${SLOW}`);
  await editRules(page, 'r.objective.lines = 4');
  await running(page);
  await page.evaluate(greedy, { frames: 1100, w: 10 });
  const end = await page.evaluate(() => ({ winner: window.__arena.winner, seats: window.__arena.snapshot().seats }));
  expect(end.winner).toBe(0);
  expect(end.seats[0].outcome).toBe('cleared');
  await expect(result(page)).toHaveText(/^You win · 4 lines in 0:\d\d\.\d$/);
  await expect(page.locator('.view.big .ov .t')).toHaveText('WINNER');
});

test('Blitz: the higher score wins when time is up, whichever seat has it', async ({ page }) => {
  const play = async (bot, change) => {
    await open(page, `?mode=human&preset=blitz&seed=7&${bot}`);
    await editRules(page, change);
    await running(page);
  };
  await play(FAST, 'r.objective.timed.frames = 240');
  await expect(page.locator('#goal')).toHaveText('Score more than the bot in 4 seconds. Topping out loses.');
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 20_000 });
  let snap = await page.evaluate(() => window.__arena.snapshot());
  const points = (i) => snap.seats[i].stats.score.toLocaleString('en-US');
  expect(snap.winner).toBe(1);
  await expect(result(page)).toHaveText(`The bot wins · ${points(1)} to ${points(0)} points`);
  await play(SLOW, 'r.objective.timed.frames = 240');
  for (let i = 0; i < 5; i++) {
    await page.keyboard.press('Space');
    await frames(page, 2);
  }
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 20_000 });
  snap = await page.evaluate(() => window.__arena.snapshot());
  expect(snap.winner).toBe(0);
  await expect(result(page)).toHaveText(`You win · ${points(0)} to ${points(1)} points`);
});

test('the words for every other end of a round, and for every kind of mistake', async ({ page }) => {
  await open(page, '?mode=human');
  const said = await page.evaluate(async () => {
    const { roundResult, missedText, formatTime } = await import('/js/versus.js');
    const engine = await (await import('/js/wasm.js')).load();
    const rules = (name) => engine.call({ op: 'preset', name }).rules;
    const s = (outcome, score, altitude = 0) => ({
      outcome,
      alive: outcome === null,
      stats: { score },
      zenith: { altitude },
    });
    const end = (name, winner, a, b, frame = 0) =>
      roundResult({ finished: true, winner, frame, seats: [a, b] }, rules(name), 0);
    const missed = (piece, lines, spin, all_clear = false) =>
      missedText({ what: 'chance', piece, lines, spin, all_clear });
    return {
      rounds: [
        end('tetra-league-s2', 0, s(null, 0), s('topped_out', 0)),
        end('tetra-league-s2', null, s('topped_out', 0), s('topped_out', 0)),
        end('quick-play', 0, s('topped_out', 0, 812.4), s('topped_out', 0, 640.2)),
        end('quick-play', 0, s('topped_out', 0, 812.4), s('topped_out', 0, 812.3)),
        // closer than 0.1 m: with two decimals
        end('quick-play', 1, s('topped_out', 0, 812.31), s('topped_out', 0, 812.38)),
        // the bot passed you, and the round was over; you topped out a hair above it
        end('quick-play', 1, s('topped_out', 0, 86.001), s(null, 0, 86.004)),
        end('quick-play', 0, s('topped_out', 0, 86.004), s('topped_out', 0, 86.001)),
        // equal heights: the later exit
        end('quick-play', 1, s('topped_out', 0, 1.2), s(null, 0, 1.2)),
        end('quick-play', 0, s(null, 0, 1.2), s('topped_out', 0, 1.2)),
        end('40l', 0, s('cleared', 0), s(null, 0), 4344),
        end('40l', 0, s(null, 0), s('topped_out', 0)),
        end('blitz', 0, s('cleared', 48210), s('cleared', 39870)),
        end('blitz', 1, s('topped_out', 90000), s(null, 10)),
        end('blitz', null, s('cleared', 1500), s('cleared', 1500)),
      ],
      missed: [
        missed('T', 2, 'full'),
        missed('T', 1, 'mini'),
        missed('S', 2, 'full'),
        missed('I', 4, 'none'),
        missed('I', 4, 'none', true),
        missedText({ what: 'finish' }),
        missedText({ what: 'placement', loss: 3 }),
        missedText({ what: 'skim' }),
      ],
      time: [formatTime(3599.9, 1), formatTime(4344, 1), formatTime(61)],
    };
  });
  expect(said.rounds.map((r) => r.winner)).toEqual([0, null, 0, 0, 1, 1, 0, 1, 0, 0, 0, 0, 1, null]);
  expect(said.rounds.map((r) => r.text)).toEqual([
    'You win by KO',
    'Draw',
    'You win · 812.4 m to 640.2 m',
    'You win · 812.4 m to 812.3 m',
    'The bot wins · 812.38 m to 812.31 m',
    'The bot wins · 86.00 m to 86.00 m (by less than 1 cm)',
    'You win · 86.00 m to 86.00 m (by less than 1 cm)',
    'The bot wins · 1.20 m to 1.20 m (it stayed in longer)',
    'You win · 1.20 m to 1.20 m (you stayed in longer)',
    'You win · 40 lines in 1:12.4',
    'You win · the bot topped out',
    'You win · 48,210 to 39,870 points',
    'The bot wins · you topped out',
    'Draw · 1,500 points each',
  ]);
  expect(said.missed).toEqual([
    'Passed up a T-spin double',
    'Passed up a mini T-spin single',
    'Passed up an S-spin double',
    'Passed up a quad',
    'Passed up an all clear',
    'Held back a finishing attack',
    'Placed it badly on purpose',
    'Cleared a line early',
  ]);
  expect(said.time).toEqual(['1:00.0', '1:12.4', '0:01.017']);
});

test('Quick Play in words: who has to do what, and who has a round that ended undecided', async ({ page }) => {
  await open(page, '?mode=human');
  const said = await page.evaluate(async () => {
    const { climbText, roundResult } = await import('/js/versus.js');
    const engine = await (await import('/js/wasm.js')).load();
    const { rules } = engine.call({ op: 'preset', name: 'quick-play' });
    const snap = (you, bot, out) => ({
      finished: false,
      winner: null,
      seats: [you, bot].map((altitude, i) => ({ alive: out !== i, zenith: { altitude } })),
    });
    const goal = (you, bot, out, skipping = false) => climbText(snap(you, bot, out), 0, skipping);
    const end = (you, bot, out) => roundResult(snap(you, bot, out), rules, 0);
    return {
      goals: [
        goal(812.3, 640.9, 0),
        goal(812.3, 655.1, 0, true),
        goal(640.9, 812.3, 1),
        // Expert reversed: a climb sinks again, so the one above has not won yet
        goal(812.3, 815.2, 0),
        goal(812.3, 815.2, 0, true),
        goal(815.2, 812.3, 1),
      ],
      ends: [
        end(640.9, 812.3, 1),
        end(812.3, 640.9, 0),
        end(812.3, 815.2, 0),
        end(812.3, 812.3, 0),
        end(812.3, 812.3, 1),
      ],
    };
  });
  expect(said.goals).toEqual([
    'The bot is at 640.9 m. It has to pass your 812.3 m. Next round finishes its climb at once.',
    'Finishing the bot’s climb: 655.1 m. It has to pass your 812.3 m.',
    'The bot is out at 812.3 m. You are at 640.9 m: climb past it. Give up ends the round here.',
    'The bot is at 815.2 m. It has to stay above your 812.3 m. Next round finishes its climb at once.',
    'Finishing the bot’s climb: 815.2 m. It has to stay above your 812.3 m.',
    'The bot is out at 812.3 m. You are at 815.2 m: stay above it.',
  ]);
  expect(said.ends).toEqual([
    { winner: 1, text: 'The bot wins · 812.3 m to 640.9 m' },
    { winner: 0, text: 'You win · 812.3 m to 640.9 m (stopped after 15 more minutes)' },
    { winner: 1, text: 'The bot wins · 815.2 m to 812.3 m (stopped after 15 more minutes)' },
    // equal heights: the later to leave play, which is the one still climbing
    { winner: 1, text: 'The bot wins · 812.30 m to 812.30 m (it stayed in longer, stopped after 15 more minutes)' },
    { winner: 0, text: 'You win · 812.30 m to 812.30 m (you stayed in longer)' },
  ]);
});

test('a series: the score, the change of game after every round, the end and a new series', async ({ page }) => {
  await open(page, `?mode=human&preset=tetra-league-s2&seed=5&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  await page.locator('#rotate').check();
  const series = page.locator('#series');
  await expect(series).toHaveText('You 0 – 0 Bot · first to 3');
  await page.evaluate(() => window.__arena.start());
  // lost by topping out, in every game: the score runs across them
  await topOut(page);
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await expect(page.locator('#game')).toHaveValue('tetra-league-s2');
  // the next round comes by itself, with the next game and a countdown; the last result stays until it runs
  await expect(page.locator('.view.big .ov.countdown')).toBeVisible({ timeout: 10_000 });
  await expect(page.locator('#game')).toHaveValue('quick-play');
  await expect(page.locator('#goal')).toHaveText('Climb higher than the bot.');
  await expect(result(page)).toHaveText('Last round: The bot wins by KO');
  await running(page);
  await expect(result(page)).toHaveText('');
  // Quick Play: out as high as the bot is, which stays in longer; R goes on without the pause
  await topOut(page);
  await expect(result(page)).toHaveText(HEIGHTS);
  await expect(result(page)).toHaveText(/^The bot wins/);
  await expect(series).toHaveText('You 0 – 2 Bot · first to 3');
  await expect(page.locator('#game')).toHaveValue('quick-play');
  await page.keyboard.press('KeyR');
  await expect(page.locator('#game')).toHaveValue('40l');
  await running(page);
  await topOut(page);
  await expect(result(page)).toHaveText('The bot wins · you topped out');
  await expect(series).toHaveText('The bot wins the series 3–0');
});

test('first to 1 with a change of game: Start plays the next game', async ({ page }) => {
  await open(page, `?mode=human&preset=blitz&seed=5&${SLOW}`);
  await page.locator('#rotate').check();
  await page.evaluate(() => window.__arena.start());
  await topOut(page);
  await expect(page.locator('#series')).toBeHidden();
  await page.locator('#start').click();
  await expect(page.locator('#game')).toHaveValue('tetra-league-s2');
  await expect(page.locator('.view.big .ov.countdown .t')).toHaveText('3');
  // and a decided series says who won it
  await page.locator('#rotate').uncheck();
  await page.locator('#rounds').selectOption('3');
  await page.locator('#reset').click();
  await page.evaluate(() => window.__arena.start());
  for (let i = 1; i < 3; i++) {
    await topOut(page);
    await page.keyboard.press('KeyR');
    await running(page);
  }
  await topOut(page);
  await expect(page.locator('#series')).toHaveText('The bot wins the series 3–0');
  expect(await page.evaluate(() => window.__arena.finished)).toBe(true);
  await expect(page.locator('#start')).toHaveText('Start');
  await page.locator('#start').click();
  await expect(page.locator('#series')).toHaveText('You 0 – 0 Bot · first to 3');
});

test('R in a round of a series starts it again with new pieces and keeps the score', async ({ page }) => {
  await open(page, `?mode=human&preset=tetra-league-s2&seed=5&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  const series = page.locator('#series');
  /** Before a round's first frame: its seed as the status line shows it, its first pieces, the score. */
  const deal = async () => ({
    seed: /^seed (\d+) · frame 0\b/.exec(await page.locator('#status').textContent())[1],
    pieces: (await seat(page)).queue.join(''),
    series: await page.evaluate(() => window.__arena.series),
  });
  const first = await deal();
  expect(first.seed).toBe('5');
  // the first round, too: the typed seed is the one it began with
  await page.evaluate(() => window.__arena.start());
  await page.keyboard.press('KeyR');
  await expect(countdown(page)).toHaveText('3');
  const again = await deal();
  expect(again.seed).not.toBe(first.seed);
  expect(again.series).toEqual({ firstTo: 3, wins: [0, 0], game: 1 });
  await running(page);
  await topOut(page);
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await page.keyboard.press('KeyR');
  // the second round goes on from the seed of the first; R in it deals others, each time
  const second = await deal();
  expect(second.seed).toBe(String((Number(again.seed) + 1) % 2 ** 32));
  const seeds = new Set([first.seed, again.seed, second.seed]);
  const deals = new Set([second.pieces]);
  for (let i = 0; i < 3; i++) {
    await running(page);
    await page.keyboard.press('KeyR');
    await expect(countdown(page)).toHaveText('3');
    const { seed, pieces, series } = await deal();
    expect(series).toEqual({ firstTo: 3, wins: [0, 1], game: 2 });
    seeds.add(seed);
    deals.add(pieces);
  }
  expect(seeds.size).toBe(6);
  expect(deals.size).toBeGreaterThan(1);
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  // a single game starts over on the typed seed, as in the other modes; Reset starts a new series
  await page.locator('#reset').click();
  await expect(series).toHaveText('You 0 – 0 Bot · first to 3');
  await page.locator('#rounds').selectOption('1');
  await page.evaluate(() => window.__arena.start());
  await page.keyboard.press('KeyR');
  await expect(countdown(page)).toHaveText('3');
  expect(await deal()).toMatchObject({ seed: '5', pieces: first.pieces });
});

test('a series decided by finishing a Quick Play round stops there and says who won it', async ({ page }) => {
  test.setTimeout(120_000);
  await open(page, '?mode=human&preset=quick-play&seed=3&profile=easy&pps=2&nodes=100');
  await page.locator('#rounds').selectOption('3');
  const [start, series, status] = ['#start', '#series', '#status'].map((id) => page.locator(id));
  const wins = () => page.evaluate(() => window.__arena.series.wins);
  const seed = async () => /^seed (\d+) /.exec(await status.textContent())[1];
  await page.evaluate(() => window.__arena.start());
  for (let round = 1; Math.max(...(await wins())) < 3; round++) {
    await running(page);
    await climbAndTopOut(page);
    const [was, before] = [await seed(), await wins()];
    // no other pieces for a round that is as good as lost, whichever menu you try
    await page.locator('#game').selectOption('40l');
    await page.locator('#preset').selectOption('quick-play');
    expect([await state(page), await seed()]).toEqual(['running', was]);
    // the hint promises a next round only where one comes; a longer series does not take back what the round decides
    const last = Math.max(...before) === 2;
    const hint = `Finishes the bot’s climb at once.${last ? '' : ' Then the next round starts.'}`;
    await expect(start).toHaveAttribute('title', hint);
    if (last) {
      await page.locator('#rounds').selectOption('5');
      await expect(status).toContainText('the new length applies from the next series (Reset)');
    }
    // rules applied in the editor are the next round's too, and go on to it as the button does
    if (round === 2) {
      await page.locator('#edit-rules').click();
      await page.locator('#editor-apply').click();
    }
    // a second press comes when the result is there: it does nothing
    await page.evaluate(async () => {
      const button = document.querySelector('#start');
      if (window.__arena.state === 'running') button.click();
      while (window.__arena.state === 'skipping') await new Promise(requestAnimationFrame);
      button.click();
      window.__arena.pressKey('KeyR', true);
    });
    expect([await state(page), await seed()]).toEqual(['finished', was]);
    await expect(result(page)).toHaveText(HEIGHTS);
    const after = await wins();
    expect(after[0] + after[1]).toBe(before[0] + before[1] + 1);
    // the next one does: on to the next round without the pause
    if (Math.max(...after) < 3) await start.click();
  }
  const [you, bot] = await wins();
  await expect(series).toHaveText(you > bot ? `You win the series 3–${bot}` : `The bot wins the series 3–${you}`);
  await expect(result(page)).toHaveText(you > bot ? /^You win · / : /^The bot wins · /);
  await page.waitForTimeout(3300);
  expect(await page.evaluate(() => [window.__arena.state, window.__arena.finished])).toEqual(['finished', true]);
  await expect(start).toHaveText('Start');
  // and the next Start begins a new series, of the length chosen last
  await start.click();
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 0 – 0 Bot · first to 5');
});

test('the next round waits while a panel is open and starts with its countdown when it closes', async ({ page }) => {
  await lostRound(page);
  await page.locator('#open-controls').click();
  await page.clock.runFor(8000);
  expect(await state(page)).toBe('finished');
  await page.locator('#controls [name="handling.das"]').fill('4');
  await page.locator('#controls-apply').click();
  await expect(countdown(page)).toHaveText('3');
  await expect(page.locator('#series')).toHaveText('You 0 – 1 Bot · first to 3');
  expect(await page.evaluate(() => window.__arena.seats[0].handling.das)).toBe(4);
  await page.clock.runFor(3100);
  expect(await state(page)).toBe('running');
});

test('the next round waits while the tab is hidden and starts with its countdown on return', async ({ page }) => {
  await lostRound(page);
  const hide = (hidden) =>
    page.evaluate((hidden) => {
      Object.defineProperty(document, 'hidden', { get: () => hidden, configurable: true });
      document.dispatchEvent(new Event('visibilitychange'));
    }, hidden);
  await hide(true);
  await page.clock.runFor(8000);
  expect(await state(page)).toBe('finished');
  await hide(false);
  await expect(countdown(page)).toHaveText('3');
  await expect(page.locator('#series')).toHaveText('You 0 – 1 Bot · first to 3');
});

test('bot settings changed between two rounds are the next round’s, and the series runs on', async ({ page }) => {
  await lostRound(page);
  const series = page.locator('#series');
  const notice = page.locator('#status');
  await page.locator('#profile').selectOption('train-c');
  await expect(notice).toContainText('the new settings apply from the next game');
  await page.locator('#pps').fill('4'); // 2 PPS
  await page.locator('#weights').selectOption({ index: 1 });
  expect(await state(page)).toBe('finished');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await page.clock.runFor(3100);
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  const { pps, weights } = await page.evaluate(() => window.__arena.seats[1]);
  expect([pps, weights]).toEqual([2, await page.locator('#weights').inputValue()]);
  await expect(page.locator('#profile')).toHaveValue('train-c');
});

test('a series runs on with a game you pick, between two rounds and in one', async ({ page }) => {
  await lostRound(page);
  const series = page.locator('#series');
  // between two rounds: the next round plays it
  await page.locator('#game').selectOption('blitz');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await expect(result(page)).toHaveText('The bot wins by KO');
  await page.clock.runFor(3100);
  await expect(countdown(page)).toHaveText('3');
  expect((await seat(page)).objective.kind).toBe('timed');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await page.clock.runFor(3100);
  expect(await state(page)).toBe('running');
  // in a round: that round is played again in the new game, with new pieces (picking a game and then the last one again
  // is no way to play the same ones), and Start does not ask for the typed seed
  await page.locator('#seed').fill('77');
  const seedNow = async () => /^seed (\d+) /.exec(await page.locator('#status').textContent())[1];
  const was = await seedNow();
  await page.locator('#preset').selectOption('40l');
  expect(await state(page)).toBe('ready');
  expect(['77', was]).not.toContain(await seedNow());
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await page.locator('#start').click();
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  expect((await seat(page)).objective.kind).toBe('lines');
  // rules applied in the editor too
  await editRules(page, 'r.objective.lines = 7');
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 3');
  await expect(page.locator('#goal')).toHaveText('Clear 7 lines before the bot.');
  // Reset is what starts a new one
  await page.locator('#reset').click();
  await expect(series).toHaveText('You 0 – 0 Bot · first to 3');
});

test('a new length applies to the running series, unless someone has that many wins already', async ({ page }) => {
  await lostRound(page);
  const series = page.locator('#series');
  const rounds = page.locator('#rounds');
  await rounds.selectOption('5');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 5');
  await page.clock.runFor(6200);
  expect(await state(page)).toBe('running');
  await rounds.selectOption('7');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 7');
  await rounds.selectOption('1');
  await expect(series).toHaveText('You 0 – 1 Bot · first to 7');
  await expect(page.locator('#status')).toContainText('the new length applies from the next series (Reset)');
  await page.locator('#reset').click();
  await expect(series).toBeHidden();
});

test('a change of game every round leaves the other modes their own ruleset', async ({ page }) => {
  await open(page, `?${SLOW}`);
  await page.getByRole('tab', { name: 'Human vs bot' }).click();
  await page.locator('#rotate').check();
  await page.evaluate(() => window.__arena.start());
  await topOut(page);
  await page.keyboard.press('KeyR');
  await expect(page.locator('#preset')).toHaveValue('quick-play');
  await page.getByRole('tab', { name: 'Solo' }).click();
  await expect(page.locator('#preset')).toHaveValue('40l');
});

test('the bot moves its piece key by key and notes what it let go, on a stepped clock', async ({ page }) => {
  test.setTimeout(240_000);
  const { missedText } = await import('../../arena/js/versus.js');
  const look = () =>
    page.evaluate(() => {
      const s = window.__arena.snapshot();
      const { piece, missed, stats } = s.seats[1];
      const note = document.querySelector('.view[data-seat="1"] .note');
      return {
        frame: s.frame,
        pieces: stats.pieces,
        cells: piece?.cells.join(),
        missed,
        note: note.classList.contains('show') ? note.textContent : null,
        count: document.querySelector('.view[data-seat="1"] .let-go').textContent,
        stage: JSON.stringify([...document.querySelectorAll('canvas.board')].map((c) => c.getBoundingClientRect())),
      };
    });
  // ten seconds of Tetra League on one seed after the other until three of them have had a note: no single seed has to
  // (with the bot of 2026-12-24 all but one of the first 30 seeds have)
  let noted = 0;
  for (let seed = 1; noted < 3; seed++) {
    expect(seed, `${noted} of the first ${seed - 1} seeds had a note`).toBeLessThanOrEqual(8);
    const url = `?mode=human&preset=tetra-league-s2&seed=${seed}&profile=train-b&maxframes=600`;
    const step = await steppedClock(page, url);
    await page.evaluate(() => window.__arena.start());
    let last = await look();
    const { stage } = last;
    const places = [new Set()];
    while ((await step()) === 'running') {
      const now = await look();
      const at = `seed ${seed}, frame ${now.frame}`;
      if (now.pieces > last.pieces) places.push(new Set());
      if (now.cells) places.at(-1).add(now.cells);
      const due = now.missed && now.frame - now.missed.frame <= 120;
      expect(now.note, at).toBe(due ? missedText(now.missed.what) : null);
      const count = now.missed?.count;
      expect(now.count, at).toBe(count ? `${count} mistake${count === 1 ? '' : 's'}` : '');
      expect(now.stage, `${at}: nothing moves`).toBe(stage);
      last = now;
    }
    if (last.missed) noted++;
    // most pieces are seen in more places than where they spawn
    const moved = places.slice(0, -1).filter((p) => p.size > 1).length;
    expect(moved, `seed ${seed}`).toBeGreaterThan((places.length - 1) / 2);
    expect(await page.evaluate(() => [window.__arena.unshown, window.__arena.rejected])).toEqual([0, 0]);
  }
});

test('a level without a human layer keeps its piece at the spawn until it locks', async ({ page }) => {
  const step = await steppedClock(page, '?mode=human&preset=40l&seed=4&profile=beginner&pps=2&nodes=100&maxframes=240');
  await page.evaluate(() => window.__arena.start());
  const seen = new Map();
  while ((await step()) === 'running') {
    const s = await seat(page, 1);
    const at = seen.get(s.stats.pieces) ?? new Set();
    seen.set(s.stats.pieces, at.add(s.piece?.cells.join()));
    expect(s.missed).toBeNull();
  }
  expect(seen.size).toBeGreaterThan(4);
  for (const at of seen.values()) expect(at.size).toBe(1);
});

test('the notes can be turned off, and that is remembered in every mode', async ({ page }) => {
  const step = await steppedClock(page, '?mode=human&preset=tetra-league-s2&seed=2&profile=train-b&maxframes=1800');
  await page.evaluate(() => window.__arena.start());
  const note = page.locator('.view[data-seat="1"] .note');
  while (!(await seat(page, 1)).missed) expect(await step()).toBe('running');
  const count = page.locator('.view[data-seat="1"] .let-go');
  await expect(note).toHaveClass(/show/);
  await expect(count).toHaveText('1 mistake');
  await page.locator('#mistakes').uncheck();
  await expect(note).not.toHaveClass(/show/);
  await expect(count).toHaveText('');
  await page.locator('#mistakes').check();
  await expect(note).toHaveClass(/show/);
  await expect(count).toHaveText('1 mistake');
  await page.locator('#mistakes').uncheck();
  await page.getByRole('tab', { name: 'Duel' }).click();
  await expect(page.locator('#mistakes')).toBeHidden();
  await page.getByRole('tab', { name: 'Human vs bot' }).click();
  await expect(page.locator('#mistakes')).not.toBeChecked();
});

test('Duel and FFA show neither notes nor counts, for any bot', async ({ page }) => {
  for (const mode of ['duel', 'ffa']) {
    const step = await steppedClock(page, `?mode=${mode}&preset=tetra-league-s2&seed=2&profile=train-b&maxframes=1800`);
    await page.evaluate(() => window.__arena.start());
    const letGo = () => page.evaluate(() => window.__arena.snapshot().seats.map((s) => s.missed !== null));
    while (!(await letGo()).slice(1).includes(true)) expect(await step()).toBe('running');
    expect((await page.locator('.let-go').allTextContents()).join(''), mode).toBe('');
    await expect(page.locator('.note.show')).toHaveCount(0);
  }
});

test('the game keys reach the game whatever setting was used last', async ({ page }) => {
  await open(page, `?mode=human&preset=40l&seed=3&${SLOW}`);
  await page.locator('#start').click();
  await running(page);
  const drops = async (setting) => {
    const before = (await seat(page)).stats.pieces;
    await page.keyboard.press('Space');
    await expect.poll(async () => (await seat(page)).stats.pieces, { message: setting }).toBe(before + 1);
    await frames(page, 2);
  };
  await drops('Start');
  await page.locator('#rounds').selectOption('5');
  await drops('First to');
  for (const id of ['#rotate', '#mistakes']) {
    const checked = await page.locator(id).isChecked();
    await page.locator(id).click();
    await drops(id);
    expect(await page.locator(id).isChecked()).toBe(!checked);
  }
});

test.describe('at 1280 × 720', () => {
  test.use({ viewport: { width: 1280, height: 720 } });
  for (const [preset, label] of GAMES) {
    test(`${label}: both boards fit, and a round's start and end move nothing`, async ({ page }) => {
      await open(page, `?mode=human&preset=${preset}&seed=5&${SLOW}`);
      await page.locator('#rounds').selectOption('3');
      const places = () =>
        page.evaluate(() =>
          ['#settings', '#start', '#pause', '#versus', '#stage', '.view.big', '.view.small'].map((q) => {
            const r = document.querySelector(q).getBoundingClientRect();
            return [q, r.left, r.top, r.right, r.bottom].map((v) => (typeof v === 'number' ? Math.round(v) : v));
          }),
        );
      const before = await places();
      for (const [q, left, top, right, bottom] of before) {
        expect(left, q).toBeGreaterThanOrEqual(0);
        expect(top, q).toBeGreaterThanOrEqual(0);
        expect(right, q).toBeLessThanOrEqual(1280);
        expect(bottom, q).toBeLessThanOrEqual(720);
      }
      const overflow = () =>
        page.evaluate(() => {
          const s = document.querySelector('#stage');
          return [s.scrollWidth - s.clientWidth, s.scrollHeight - s.clientHeight];
        });
      expect(await overflow()).toEqual([0, 0]);
      await page.evaluate(() => window.__arena.start());
      await frames(page, 5);
      expect(await places()).toEqual(before);
      await topOut(page);
      expect(await places()).toEqual(before);
      await expect(result(page)).not.toHaveText('');
      expect(await places()).toEqual(before);
      expect(await overflow()).toEqual([0, 0]);
    });
  }
});

test('in a low window the bot’s board stays beside yours', async ({ page }) => {
  for (const [width, height] of [[1280, 600], [1280, 520], [960, 600], [900, 700]]) {
    await page.setViewportSize({ width, height });
    for (const preset of ['tetra-league-s2', 'quick-play']) {
      await open(page, `?mode=human&preset=${preset}&seed=5`);
      const [you, bot, stage] = await page.evaluate(() =>
        ['.view.big', '.view.small', '#stage'].map((q) => document.querySelector(q).getBoundingClientRect().toJSON()),
      );
      const what = `${preset} at ${width} × ${height}`;
      expect(bot.left, what).toBeGreaterThanOrEqual(you.right);
      expect(bot.top, what).toBe(you.top);
      expect(bot.bottom, what).toBeLessThanOrEqual(stage.bottom);
    }
  }
});
