// Human vs bot (NOTES.md §5): the Game picker and the Rules select in step, the goal line, how each of the four games
// ends (the right winner, in the game's words), the series and the change of game, the bot's piece moving key by key,
// the notes of what it let go on purpose, no layout shift, the keyboard. No test depends on how strong a level is:
// the bot is slowed down or sped up by its PPS, and the rules are shortened in the editor.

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

/** Hard drops until you top out. */
async function topOut(page) {
  await page.evaluate(async () => {
    const a = window.__arena;
    while (a.state === 'running' && a.snapshot().seats[0].alive) {
      a.pressKey('Space', true);
      a.pressKey('Space', false);
      await new Promise(requestAnimationFrame);
    }
  });
}

const countdown = (page) => page.locator('.view.big .ov.countdown .t');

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

test('Quick Play: out and higher, you see what the bot has to beat and can go on at once', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&autostart=1&${SLOW}`);
  // ten seconds of play put you ahead of a bot that places five pieces in them
  await page.evaluate(greedy, { frames: 600, w: 10 });
  await topOut(page);
  expect(await state(page)).toBe('running');
  const heights = () => page.evaluate(() => window.__arena.snapshot().seats.map((s) => s.zenith.altitude));
  const [you, bot] = await heights();
  expect(you).toBeGreaterThan(bot);
  await expect(page.locator('#goal')).toHaveText(
    new RegExp(
      `^The bot is at \\d+ m\\. It has to pass your ${Math.ceil(you)} m\\. Next round ends it with these heights\\.$`,
    ),
  );
  await expect(page.locator('#start')).toHaveText('Next round');
  await expect(page.locator('#start')).toBeEnabled();
  await page.locator('#start').click();
  await expect(page.locator('.view.big .ov.countdown .t')).toHaveText('3');
  await expect(result(page)).toHaveText(/^Last round: You win · [\d.]+ m to [\d.]+ m$/);
  expect((await seat(page)).stats.pieces).toBe(0);
});

test('Quick Play: the bot that climbs past you wins, and not before', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&autostart=1&${FAST}`);
  await topOut(page);
  await page.waitForFunction(() => window.__arena.finished, null, { timeout: 60_000 });
  const [you, bot] = (await page.evaluate(() => window.__arena.snapshot())).seats;
  expect(you.alive).toBe(false);
  expect(bot.zenith.altitude).toBeGreaterThan(you.zenith.altitude);
  await expect(result(page)).toHaveText(/^The bot wins · [\d.]+ m to [\d.]+ m$/);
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
        end('quick-play', 1, s('topped_out', 0, 812.31), s('topped_out', 0, 812.38)),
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
  expect(said.rounds.map((r) => r.winner)).toEqual([0, null, 0, 1, 0, 0, 0, 1, null]);
  expect(said.rounds.map((r) => r.text)).toEqual([
    'You win by KO',
    'Draw',
    'You win · 812 m to 640 m',
    'The bot wins · 812.4 m to 812.3 m',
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
    'Let you live',
    'Placed it badly on purpose',
    'Cleared a line early',
  ]);
  expect(said.time).toEqual(['1:00.0', '1:12.4', '0:01.017']);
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
  // Quick Play: out, whoever is higher when you go on has the round
  await topOut(page);
  await page.keyboard.press('KeyR');
  await expect(page.locator('#game')).toHaveValue('40l');
  const youWon = /You win/.test(await result(page).textContent());
  await expect(series).toHaveText(`You ${youWon ? '1 – 1' : '0 – 2'} Bot · first to 3`);
  await running(page);
  await topOut(page);
  await expect(result(page)).toHaveText('The bot wins · you topped out');
  await expect(series).toHaveText(youWon ? 'You 1 – 2 Bot · first to 3' : 'The bot wins the series 3–0');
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

test('R in the middle of a round of a series plays that round again', async ({ page }) => {
  await open(page, `?mode=human&preset=tetra-league-s2&seed=5&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  await page.evaluate(() => window.__arena.start());
  await topOut(page);
  await page.keyboard.press('KeyR');
  await running(page);
  const was = await page.evaluate(() => window.__arena.series.game);
  await page.keyboard.press('KeyR');
  await expect(page.locator('#series')).toHaveText('You 0 – 1 Bot · first to 3');
  expect(await page.evaluate(() => window.__arena.series.game)).toBe(was);
  await page.locator('#reset').click();
  await expect(page.locator('#series')).toHaveText('You 0 – 0 Bot · first to 3');
});

test('a series decided by ending a Quick Play round stops there and says who won it', async ({ page }) => {
  await open(page, `?mode=human&preset=quick-play&seed=3&${SLOW}`);
  await page.locator('#rounds').selectOption('3');
  const series = page.locator('#series');
  await page.evaluate(() => window.__arena.start());
  for (const won of [1, 2, 3]) {
    await running(page);
    await page.evaluate(greedy, { frames: 100, w: 10 });
    await topOut(page);
    await page.locator('#start').click();
    if (won < 3) await expect(series).toHaveText(`You ${won} – 0 Bot · first to 3`);
  }
  await expect(series).toHaveText('You win the series 3–0');
  await expect(result(page)).toHaveText(/^You win · [\d.]+ m to [\d.]+ m$/);
  expect(await page.evaluate(() => [window.__arena.state, window.__arena.finished])).toEqual(['finished', true]);
  await expect(page.locator('#start')).toHaveText('Start');
  // and the next Start begins a new series
  await page.locator('#start').click();
  await expect(countdown(page)).toHaveText('3');
  await expect(series).toHaveText('You 0 – 0 Bot · first to 3');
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
  // in a round: that round is played again in the new game, and Start does not ask for the typed seed
  await page.locator('#seed').fill('77');
  await page.locator('#preset').selectOption('40l');
  expect(await state(page)).toBe('ready');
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
  test.setTimeout(120_000);
  const step = await steppedClock(page, '?mode=human&preset=40l&seed=4&profile=train-d&maxframes=900');
  const { missedText } = await import('../../arena/js/versus.js');
  await page.evaluate(() => window.__arena.start());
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
  let last = await look();
  const { stage } = last;
  const places = [new Set()];
  let notes = 0;
  while ((await step()) === 'running') {
    const now = await look();
    if (now.pieces > last.pieces) places.push(new Set());
    if (now.cells) places.at(-1).add(now.cells);
    const due = now.missed && now.frame - now.missed.frame <= 120;
    expect(now.note, `frame ${now.frame}`).toBe(due ? missedText(now.missed.what) : null);
    if (now.missed) {
      expect(now.count).toBe(`${now.missed.count} mistake${now.missed.count === 1 ? '' : 's'}`);
      notes = now.missed.count;
    }
    expect(now.stage, `frame ${now.frame}: nothing moves`).toBe(stage);
    last = now;
  }
  expect(notes).toBeGreaterThan(0);
  // most pieces are seen in more places than where they spawn
  const moved = places.slice(0, -1).filter((p) => p.size > 1).length;
  expect(moved).toBeGreaterThan((places.length - 1) / 2);
  expect(await page.evaluate(() => [window.__arena.unshown, window.__arena.rejected])).toEqual([0, 0]);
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
  const step = await steppedClock(page, '?mode=human&preset=40l&seed=4&profile=train-d&maxframes=1800');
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
    const step = await steppedClock(page, `?mode=${mode}&preset=40l&seed=4&profile=train-d&maxframes=1800`);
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
      if (preset === 'quick-play') await page.keyboard.press('KeyR');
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
