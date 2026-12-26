// The arena page (NOTES.md §5): mode tabs and settings, URL parameters, keyboard routing, error banners and
// the test hook `window.__arena`.
//
// URL parameters: mode=solo|duel|ffa|human, preset=<name>, seed=<u32>, bots=<2..16> (FFA), profile=<level> (every
// bot), pps=<0.5..30>|max (every bot), nodes=<n> (every bot's search budget, realtime and turbo), turbo=1 (bot-only
// matches run as fast as they compute; honoured for any mode when given in the URL), autostart=1 (start at once, no
// countdown), human=0|1 (Solo: 0 = a bot plays; FFA: 1 = you play seat 0), maxframes=<n> (stop at that frame).
//
// Bot levels and weight sets: the built-in levels, replaced or extended by /profile.json, and the weight sets of
// /weights.json (both optional; an invalid file is reported in a banner and ignored). The default level is
// `info.default_level`, in Duel the weakest level with kill logic (its kill-shot indicators are part of the mode).
//
// Bot settings changed while a game or a series is under way (level, weights, seats, PPS in turbo) apply from the next
// game, with a notice; PPS applies at once to realtime bots, a new series length to the running series. Handling edited
// in the Controls panel applies from the next game too (the engine, as TETR.IO, fixes it at the start). Nothing changes
// a round of Human vs bot that only the bot still plays: PPS and rules then wait for the next round as well, and a
// length for the next series if the round may decide this one.
//
// Human vs bot (js/versus.js holds its words): the Game picker names one of four rulesets and nothing else, so the
// Rules select, the editor and the picker cannot disagree; the line under the settings shows the goal, the round's
// result and the series score, which runs on when the game changes. A round of Quick Play goes to the one that ends
// higher: if you are out and the bot climbs on, Start ("Next round") or R has the rest of its climb computed at once;
// if the bot is out and you are lower, Start ("Give up") ends the round as it stands.

import { load } from './wasm.js';
import { Game } from './game.js';
import { Input } from './input.js';
import { Renderer } from './render.js';
import { ControlsPanel, keepControls, loadControls, words } from './controls.js';
import { RuleEditor } from './editor.js';
import { GAMES, MORE_MINUTES, climbText, climbingOn, goalText, rankOf, roundResult } from './versus.js';

const $ = (id) => document.getElementById(id);

const DEFAULT_PRESET = '40l';
/** The level and ruleset Human vs bot starts with. */
const HUMAN_LEVEL = 'train-b';
const HUMAN_PRESET = GAMES[0].preset;
/** match_run's search budget when a bot's level is time-bound and no `nodes` was given (turbo must be exact). */
const TURBO_NODES = 20000;
/** How long a notice stays in the status line. */
const NOTICE_MS = 4000;
/** Pause between the games of a best-of-N series. */
const NEXT_GAME_MS = 1500;
/** The same against you: time to read the result (a countdown follows). */
const NEXT_ROUND_MS = 3000;
/** How long Start and R do nothing after a round that they ended: a second press belongs to the first. */
const SECOND_PRESS_MS = 1000;
/** The lengths of a Human vs bot series. */
const ROUNDS = [1, 3, 5, 7];
/** The PPS slider: 0 = the level's own, 1..60 = 0.5..30, 61 = max. */
const PPS_STEPS = 61;
const ppsOf = (step) => (step === 0 ? null : step === PPS_STEPS ? 'max' : step / 2);
const stepOf = (pps) => (pps === null ? 0 : pps === 'max' ? PPS_STEPS : Math.round(pps * 2));

const human = (name) => ({ kind: 'human', name });

/**
 * Modes (tabs): `seats(o, bot)` gives the match_new seats (`bot(k, name)`: a bot seat with bot settings `k`);
 * `fields` the settings it shows.
 */
const MODES = {
  solo: {
    label: 'Solo',
    fields: ['player', 'profile', 'weights', 'pps'],
    seats: (o, bot) => [o.human ? human('You') : bot(0, 'Bot')],
  },
  duel: {
    label: 'Duel',
    fields: ['profile', 'weights', 'profileB', 'weightsB', 'pps', 'firstTo'],
    seats: (o, bot) => [bot(0, 'Bot A'), bot(1, 'Bot B')],
  },
  ffa: {
    label: 'FFA',
    fields: ['bots', 'join', 'strategy', 'profile', 'weights', 'pps'],
    seats: (o, bot) => Array.from({ length: o.bots }, (_, i) => (i === 0 && o.human ? human('You') : bot(0, `Bot ${i + 1}`))),
  },
  human: {
    label: 'Human vs bot',
    fields: ['game', 'profile', 'weights', 'pps', 'rounds', 'rotate'],
    seats: (o, bot) => [human('You'), bot(0, 'Bot')],
  },
};

let game = null;

// ---- errors: every uncaught error, unhandled rejection and engine failure is kept and shown -------------------------

/** Best-of-N bookkeeping (Duel, Human vs bot): wins per seat; `over` once it is decided (always for a single game). */
const series = { firstTo: 1, wins: [0, 0], game: 1, over: true };

const arena = {
  ready: false,
  errors: [],
  get running() {
    return game?.state === 'running';
  },
  /** The match (Duel, Human vs bot: the whole best-of-N series) is over. */
  get finished() {
    return game?.state === 'finished' && series.over;
  },
  get state() {
    return game?.state ?? 'idle';
  },
  get frame() {
    return game?.frame ?? 0;
  },
  get ranks() {
    return game?.state === 'finished' ? game.snapshot.seats.map((s) => s.rank) : null;
  },
  get winner() {
    return game?.snapshot?.winner ?? null;
  },
  /** Bot moves the engine rejected in the current match (realtime bot workers). */
  get rejected() {
    return game?.rejected ?? 0;
  },
  /** Bot moves whose keys could not be shown in the current match. */
  get unshown() {
    return game?.unshown ?? 0;
  },
  /** Series score (wins per seat; Duel, Human vs bot). */
  get series() {
    return { firstTo: series.firstTo, wins: [...series.wins], game: series.game };
  },
  snapshot: () => game?.snapshot ?? null,
  /** The `match_new` seats of the current match (kind, name, profile, weights, pps, handling). */
  seats: [],
  start: () => {},
  pressKey: () => false,
};
window.__arena = arena;

let errorBanner = null;

function report(message) {
  arena.errors.push(message);
  if (!errorBanner) {
    errorBanner = banner('error', 'Error', '', () => {
      errorBanner = null;
    });
  }
  const text = errorBanner.querySelector('.text');
  text.append(`${text.childNodes.length > 2 ? '\n' : ''}${message}`);
}

/** An error's message and stack (Firefox and WebKit stacks do not repeat the message). */
function describe(x) {
  if (!(x instanceof Error)) return String(x);
  const head = `${x.name}: ${x.message}`;
  if (!x.stack) return head;
  return x.stack.includes(x.message) ? x.stack : `${head}\n${x.stack}`;
}

addEventListener('error', (e) => report(e.error ? describe(e.error) : e.message));
addEventListener('unhandledrejection', (e) => report(`unhandled rejection: ${describe(e.reason)}`));

/** A dismissible banner; `kind` error | config. */
function banner(kind, title, text, onDismiss) {
  const b = document.createElement('div');
  b.className = `banner ${kind}`;
  b.setAttribute('role', 'alert');
  const body = document.createElement('div');
  body.className = 'text';
  const t = document.createElement('span');
  t.className = 'title';
  t.textContent = title;
  body.append(t, text);
  const close = document.createElement('button');
  close.type = 'button';
  close.textContent = 'Dismiss';
  close.addEventListener('click', () => {
    b.remove();
    onDismiss?.();
  });
  b.append(body, close);
  $('banners').append(b);
  return b;
}

/**
 * /profile.json and /weights.json into the engine, in one `bot_config` (each call replaces the whole
 * configuration); a missing file is fine, a bad one a banner (and left out).
 */
async function loadBotConfig(engine) {
  const config = {};
  for (const [file, field] of [
    ['profile.json', 'profiles'],
    ['weights.json', 'weights'],
  ]) {
    let problem;
    try {
      const res = await fetch(file, { cache: 'no-store' });
      if (res.status === 404) continue;
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const value = JSON.parse(await res.text());
      const r = engine.call({ op: 'bot_config', [field]: value });
      if (r.ok) config[field] = value;
      else problem = r.error;
    } catch (e) {
      problem = e.message;
    }
    if (problem) banner('config', `${file} is invalid: playing with the built-in ${field}`, `${file}: ${problem}`);
  }
  return engine.call({ op: 'bot_config', ...config });
}

// ---- the page ------------------------------------------------------------------------------------------------------

async function main() {
  // Three waits (`await`) follow. Never let main() itself assign, after a wait, a variable it declared before it: in
  // Safari 26.2 the functions that read it may go on seeing the old value (NOTES.md §5b). Declare it after the last
  // wait, as `mode`, `rules` and `chosen` are, or keep the value in an object.
  const engine = await load();
  const info = engine.call({ op: 'info' });
  const presets = Object.fromEntries(info.presets.map((name) => [name, engine.call({ op: 'preset', name }).rules]));
  const params = new URLSearchParams(location.search);

  const loaded = await loadControls(engine, report);
  let controls = loaded.controls;
  let controlsSource = loaded.source;
  if (loaded.errors.length) {
    banner('config', 'controls.json is invalid: playing with the default controls', loaded.errors.join('\n'));
  }
  const bots = await loadBotConfig(engine);
  const levels = bots.levels;
  const defaultLevel = levels.includes(info.default_level) ? info.default_level : levels[0];
  const duelLevel = levels.find((l) => bots.profiles[l]?.kill_logic) ?? defaultLevel;

  const input = new Input();
  input.setBinds(controls.keys);
  const renderer = new Renderer($('stage'), $('focus'), $('others'), info.pieces);

  // ---- settings ---------------------------------------------------------------------------------------------------
  let mode = 'solo';
  let rules = presets[DEFAULT_PRESET] ?? presets[info.presets[0]];
  /** The ruleset you chose (URL, Game, Rules, editor), which goes with you from mode to mode; until then each mode
   *  starts with its own. */
  let chosen = null;
  const presetSelect = $('preset');
  const editedOption = new Option('', '__edited');
  presetSelect.append(...info.presets.map((n) => new Option(n, n)));
  presetSelect.value = rules.name in presets ? rules.name : info.presets[0];
  /** Bot and mode settings (`human`: Solo and FFA only; Human vs bot always has one, Duel never). */
  const opt = {
    human: { solo: true, ffa: false },
    bots: 6,
    profiles: [null, null], // null = the mode's default level
    weights: ['', ''], // '' = the set the rules play (WeightSets::for_rules in crates/bot/src/weights.rs)
    pps: null, // null = each level's own, a number, or 'max'
    firstTo: { duel: 1, human: 1 },
    rotate: false, // Human vs bot: the next game after every round
    mistakes: true, // Human vs bot: notes of what the bot let go on purpose
    strategy: 'even',
    target: null, // manual targeting: the seat picked by clicking its board
    turbo: false,
  };

  const want = (name, check, fallback) => {
    const v = params.get(name);
    if (v === null) return fallback;
    const out = check(v);
    if (out === undefined) {
      report(`URL parameter ${name}=${v} is invalid`);
      return fallback;
    }
    return out;
  };
  const uint = (min, max) => (v) => (/^\d+$/.test(v) && Number(v) >= min && Number(v) <= max ? Number(v) : undefined);
  const flag = (v) => (v === '0' || v === '1' ? v === '1' : undefined);
  mode = want('mode', (v) => (v in MODES ? v : undefined), mode);
  const presetName = want('preset', (v) => (v in presets ? v : undefined), null);
  if (presetName) {
    rules = chosen = presets[presetName];
    presetSelect.value = presetName;
  }
  const seedParam = want('seed', uint(0, 0xffffffff), null);
  if (seedParam !== null) $('seed').value = String(seedParam);
  opt.bots = want('bots', uint(2, Math.min(16, info.max_players)), opt.bots);
  const level = want('profile', (v) => (levels.includes(v) ? v : undefined), null);
  if (level) opt.profiles = [level, level];
  opt.pps = want('pps', (v) => (v === 'max' ? 'max' : Number(v) >= 0.5 && Number(v) <= 30 ? Number(v) : undefined), null);
  const nodes = want('nodes', uint(1, 10_000_000), null);
  const urlTurbo = want('turbo', flag, false);
  opt.turbo = urlTurbo;
  const humanParam = want('human', flag, null);
  if (humanParam !== null) opt.human = { solo: humanParam, ffa: humanParam };
  const maxFrames = want('maxframes', uint(1, 2 ** 32), Infinity);

  /** Does the current mode put a human in the match? */
  const hasHuman = () => mode === 'human' || opt.human[mode] === true;
  /** Bot settings `k`'s level (the mode's default unless one was chosen). */
  const levelOf = (k) =>
    opt.profiles[k] ??
    (mode === 'duel' ? duelLevel : mode === 'human' && levels.includes(HUMAN_LEVEL) ? HUMAN_LEVEL : defaultLevel);
  /** A game is under way (settings that need a new match wait for the next one). */
  const live = () => ['running', 'countdown', 'paused', 'skipping'].includes(game.state);

  /** Realtime frames per piece of a PPS (0 = as fast as it thinks), as `tb_bot::Driver` paces turbo: the fewest whole
   *  frames that keep the pace at or below pps (`tb_bot::frames_per_piece`). */
  const paceOf = (pps) => (pps === 'max' ? 0 : Math.max(1, Math.ceil((60 / pps) * (1 - 1e-6))));

  /** The resolved profile of a level (with `nodes` from the URL: node-bound, so no think time). */
  const profileOf = (lv) => (nodes === null ? bots.profiles[lv] : { ...bots.profiles[lv], nodes, think_ms: 0 });

  /** The match_new seats of the current mode, the realtime pace (frames per piece) of each bot seat and the
   *  match_run budget (`TURBO_NODES` when a level is time-bound and the URL gave none). */
  function seatSetup() {
    const pace = new Map();
    let timeBound = false;
    const bot = (k, name) => {
      const lv = levelOf(k);
      const p = profileOf(lv);
      const seat = { kind: 'bot', name, profile: nodes === null ? lv : p };
      if (opt.weights[k]) seat.weights = opt.weights[k];
      if (opt.pps !== null) seat.pps = opt.pps === 'max' ? 60 : opt.pps;
      pace.set(seat, paceOf(opt.pps ?? p.pps));
      timeBound ||= p.nodes === 0;
      return seat;
    };
    const seats = MODES[mode]
      .seats({ ...opt, human: hasHuman() }, bot)
      .map((s) => (s.kind === 'human' ? { ...s, handling: controls.handling } : s));
    return {
      seats,
      pace: seats.map((s) => pace.get(s) ?? 0),
      runNodes: nodes ?? (timeBound ? TURBO_NODES : undefined),
    };
  }

  // ---- mode settings controls -------------------------------------------------------------------------------------
  const field = (label, control, title) => {
    const l = document.createElement('label');
    l.className = 'field-inline';
    if (title) l.title = title;
    l.append(label, ...[control].flat());
    return l;
  };
  const select = (options, value, onChange) => {
    const s = document.createElement('select');
    s.append(...options.map(([v, text]) => new Option(text, v)));
    s.value = value;
    s.addEventListener('change', () => onChange(s.value));
    return s;
  };
  /** The level menu: a training level by the rank it plays like and its PPS; against you those come first. */
  const levelOptions = () => {
    const label = (l) => (rankOf(l) ? `Rank ${rankOf(l)} · ${Number(bots.profiles[l].pps.toFixed(2))} PPS` : l);
    const first = mode === 'human' ? levels.filter(rankOf) : [];
    return [...first, ...levels.filter((l) => !first.includes(l))].map((l) => [l, label(l)]);
  };
  const weightOptions = [['', 'auto'], ...bots.weight_sets.map((w) => [w, w])];
  const strategyOptions = () =>
    info.enums.strategies.filter((s) => s !== 'manual' || rules.manual_targeting).map((s) => [s, s]);
  const FIELDS = {
    player: () =>
      field(
        'Player',
        select(
          [
            ['1', 'You'],
            ['0', 'Bot'],
          ],
          opt.human.solo ? '1' : '0',
          (v) => {
            opt.human.solo = v === '1';
            rebuild();
          },
        ),
      ),
    join: () => {
      const c = document.createElement('input');
      c.type = 'checkbox';
      c.id = 'join';
      c.checked = opt.human.ffa;
      c.addEventListener('change', () => {
        opt.human.ffa = c.checked;
        rebuild();
      });
      return field('Play', c, 'you play seat 1');
    },
    game: () => {
      const other = ['', 'Other rules'];
      const s = select([...GAMES.map((g) => [g.preset, g.label]), other], gameNow(), (v) => {
        playRules(presets[v || OTHER_PRESET]);
        if (v === '') presetSelect.focus(); // the Rules menu decides
      });
      s.id = 'game';
      return field('Game', s);
    },
    rounds: () => {
      const s = select(ROUNDS.map((n) => [String(n), String(n)]), String(opt.firstTo.human), (v) => {
        opt.firstTo.human = Number(v);
        lengthChanged();
      });
      s.id = 'rounds';
      return field('First to', s, 'rounds to win');
    },
    rotate: () => {
      const c = document.createElement('input');
      c.type = 'checkbox';
      c.id = 'rotate';
      c.checked = opt.rotate;
      c.addEventListener('change', () => {
        opt.rotate = c.checked;
        rotateDue = c.checked && game.state === 'finished';
      });
      return field(c, 'Change game every round', GAMES.map((g) => g.label).join(', '));
    },
    bots: () => {
      const n = document.createElement('input');
      n.type = 'number';
      n.id = 'bots';
      n.min = '2';
      n.max = String(Math.min(16, info.max_players));
      n.value = String(opt.bots);
      n.style.width = '4em';
      n.addEventListener('change', () => {
        const v = Number(n.value);
        const ok = Number.isInteger(v) && v >= 2 && v <= Number(n.max);
        n.classList.toggle('invalid', !ok);
        if (!ok) return;
        opt.bots = v;
        changed();
      });
      return field('Seats', n);
    },
    strategy: () => {
      if (!hasHuman()) return null;
      const s = select(strategyOptions(), opt.strategy, (v) => {
        opt.strategy = v;
        opt.target = null;
        if (v !== 'manual') game.setStrategy(game.human, v);
        updateResult();
      });
      s.id = 'strategy';
      return field('Targeting', s);
    },
    profile: () => levelField(0, MODES[mode].fields.includes('profileB') ? 'Bot A' : 'Bot'),
    profileB: () => levelField(1, 'Bot B'),
    weights: () => weightField(0),
    weightsB: () => weightField(1),
    pps: () => {
      const r = document.createElement('input');
      r.type = 'range';
      r.id = 'pps';
      r.min = '0';
      r.max = String(PPS_STEPS);
      r.value = String(stepOf(opt.pps));
      const out = document.createElement('output');
      out.className = 'pps-value';
      const show = (p) => {
        out.textContent = p === null ? `${bots.profiles[levelOf(0)].pps} (level)` : String(p);
      };
      show(opt.pps); // the URL may give a value between the slider's steps
      r.addEventListener('input', () => show(ppsOf(Number(r.value))));
      r.addEventListener('change', () => {
        opt.pps = ppsOf(Number(r.value));
        if (!live() || botAlone()) return changed();
        game.setPace(seatSetup().pace); // realtime bots take the new pace at once
        if (game.turbo) showNotice('the new PPS applies to turbo from the next game (R or Reset)');
      });
      return field('PPS', [r, out], 'pieces per second (leftmost: the level’s own; rightmost: as fast as it thinks)');
    },
    firstTo: () => {
      const n = document.createElement('input');
      n.type = 'number';
      n.id = 'first-to';
      n.min = '1';
      n.max = '99';
      n.value = String(opt.firstTo.duel);
      n.style.width = '3.5em';
      n.addEventListener('change', () => {
        const v = Number(n.value);
        const ok = Number.isInteger(v) && v >= 1 && v <= 99;
        n.classList.toggle('invalid', !ok);
        if (!ok) return;
        opt.firstTo.duel = v;
        lengthChanged();
      });
      return field('First to', n);
    },
  };
  function levelField(k, label) {
    const s = select(levelOptions(), levelOf(k), (v) => {
      opt.profiles[k] = v;
      showFields(); // the PPS label names the level's
      changed();
    });
    s.id = k ? 'profile-b' : 'profile';
    return field(label, s);
  }
  function weightField(k) {
    const s = select(weightOptions, opt.weights[k], (v) => {
      opt.weights[k] = v;
      changed();
    });
    s.id = k ? 'weights-b' : 'weights';
    s.title = 'weight set (auto: the one named like the rules, else "default"; the hand-set seed under Double Hole reversed)';
    return field('Weights', s);
  }
  // fields that only make sense with a bot seat
  const BOT_FIELDS = new Set(['profile', 'weights', 'pps']);
  const turboBox = $('turbo');
  turboBox.checked = opt.turbo;
  turboBox.addEventListener('change', () => {
    opt.turbo = turboBox.checked;
    applyTurbo();
  });
  const applyTurbo = () => {
    game.turbo = opt.turbo && (!hasHuman() || urlTurbo);
    $('turbo-field').hidden = hasHuman();
  };

  // ---- the rules ----------------------------------------------------------------------------------------------------
  /** What "Other rules" of the Game picker starts with: the first preset that is none of its games. */
  const OTHER_PRESET = info.presets.find((n) => !GAMES.some((g) => g.preset === n));
  /** The Game picker's value: the game whose preset the rules are, '' for any other ruleset. */
  const gameNow = () => GAMES.find((g) => presets[g.preset] === rules)?.preset ?? '';
  /** The next game of the rotation is due at the next match (Human vs bot, "Change game every round"). */
  let rotateDue = false;

  /** The rules are `next` from now on: a preset, or edited rules. The Rules select follows, as the Game picker does. */
  function useRules(next) {
    const text = JSON.stringify(next);
    const preset = info.presets.find((n) => JSON.stringify(presets[n]) === text);
    rules = preset ? presets[preset] : next;
    rotateDue = false;
    if (preset) {
      editedOption.remove();
    } else {
      editedOption.textContent = `${next.name || 'custom'} (edited)`;
      presetSelect.append(editedOption);
    }
    presetSelect.value = preset ?? editedOption.value;
  }

  const showNotes = () => {
    $('mistakes-field').hidden = mode !== 'human';
    $('mistakes').checked = opt.mistakes;
    renderer.notes = mode === 'human' && opt.mistakes;
    renderer.draw();
  };
  $('mistakes').addEventListener('change', () => {
    opt.mistakes = $('mistakes').checked;
    showNotes();
  });

  /** Rebuilds the mode's settings controls. */
  function showFields() {
    const box = $('mode-settings');
    box.replaceChildren();
    for (const f of MODES[mode].fields) {
      if (BOT_FIELDS.has(f) && mode === 'solo' && hasHuman()) continue;
      const node = FIELDS[f]();
      if (node) box.append(node);
    }
  }

  /** Rebuilds the mode's settings controls and starts a new match. */
  function rebuild() {
    showFields();
    newGame();
  }

  /** You chose a ruleset: a new match with it. A series against you runs on: between two rounds, or while only the bot
   *  still plays one, the ruleset is the next round's; a round you still play starts again with new pieces, as with R
   *  (the first one starts the series over, as Reset does). */
  function playRules(next) {
    useRules(next);
    chosen = rules;
    showFields();
    if (!series.over && botAlone()) changed();
    else if (mode !== 'human' || !inSeries()) newGame();
    else if (game.state === 'finished') updateResult();
    else newGame(randomSeed(), true);
  }

  /** A bot setting changed: a new match now, or from the next game while a game or a series is under way. */
  function changed() {
    if (game.state === 'ready' && inSeries()) return void newGame(game.seed, true);
    if (!live() && !inSeries()) return void newGame();
    showNotice('the new settings apply from the next game (R or Reset)');
  }

  /** The length of the series changed: at once, unless someone has that many wins already or the round that only the
   *  bot still plays may decide the series. */
  function lengthChanged() {
    const n = opt.firstTo[mode];
    if (!live() && !inSeries()) return void newGame();
    if (n <= Math.max(...series.wins) || (matchPoint() && botAlone())) {
      return showNotice('the new length applies from the next series (Reset)');
    }
    series.firstTo = n;
    series.over = n <= 1;
    updateStatus();
    updateResult();
  }

  // ---- tabs ---------------------------------------------------------------------------------------------------------
  const tabs = $('tabs');
  for (const [id, m] of Object.entries(MODES)) {
    const b = document.createElement('button');
    b.type = 'button';
    b.setAttribute('role', 'tab');
    b.textContent = m.label;
    b.dataset.mode = id;
    b.addEventListener('click', () => selectMode(id));
    tabs.append(b);
  }
  function selectMode(id) {
    mode = id;
    document.body.dataset.mode = id;
    useRules(chosen ?? presets[id === 'human' ? HUMAN_PRESET : DEFAULT_PRESET] ?? presets[info.presets[0]]);
    // against you the result and the series score stand beside the goal
    const versus = id === 'human';
    $('versus').hidden = !versus;
    if (versus) $('versus').append($('result'), $('series'));
    else $('status').before($('result'), $('series'));
    showNotes();
    for (const b of tabs.children) b.setAttribute('aria-selected', String(b.dataset.mode === id));
    rebuild();
  }

  // ---- game ---------------------------------------------------------------------------------------------------------
  const status = $('status');
  let notice = '';
  let noticeTimer = 0;
  const updateStatus = () => {
    if (!game.snapshot) return void (status.textContent = '');
    const parts = [`seed ${game.seed}`, `frame ${game.frame}`];
    if (series.firstTo > 1) parts.push(`game ${series.game}`);
    if (notice) parts.push(notice);
    status.textContent = parts.join(' · ');
  };
  /** A message in the status line for a few seconds. */
  function showNotice(message) {
    notice = message;
    clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => {
      notice = '';
      updateStatus();
    }, NOTICE_MS);
    updateStatus();
  }
  const name = (i) => game.snapshot.seats[i]?.name ?? `Seat ${i + 1}`;
  const write = (e, text, cls = e.className) => {
    if (e.textContent !== text) e.textContent = text;
    if (e.className !== cls) e.className = cls;
  };
  /** Human vs bot: how the last round ended (`roundResult`), until the next one is under way. */
  let round = null;
  /** How you can end a Quick Play round that only one of the two still plays (`nextRound`): 'skip' (you are out: the
   *  bot's climb is computed at once), 'giveUp' (the bot is out, and higher than you), else null. */
  function wayOut() {
    if (mode !== 'human' || !['running', 'paused'].includes(game.state)) return null;
    const { snapshot: snap, human: you } = game;
    const out = climbingOn(snap, game.rules, you);
    if (out === 'you') return 'skip';
    return out && snap.seats[you].zenith.altitude < snap.seats[1 - you].zenith.altitude ? 'giveUp' : null;
  }
  const WAY_OUT = {
    skip: () => {
      const then = matchPoint() ? '' : ' Then the next round starts.';
      return ['Next round', `Finishes the bot’s climb at once.${then}`];
    },
    giveUp: () => ['Give up', 'Ends the round with the heights as they are: the bot wins it.'],
  };
  /** Only the bot still plays the round (Quick Play, you are out): the rest of its climb decides it, and what you set
   *  now is for after it. */
  const botAlone = () => game.state === 'skipping' || wayOut() === 'skip';
  /** One more win decides the series. */
  const matchPoint = () => series.firstTo > 1 && Math.max(...series.wins) === series.firstTo - 1;
  /** The Start button's label, and what it does when that is not plain. */
  function labelStart(text, hint = '') {
    write($('start'), text);
    if ($('start').title !== hint) $('start').title = hint;
  }

  /** Human vs bot: the goal (or the height still to beat), the last round, the series score, the Start button. */
  function updateVersus() {
    const { state, snapshot: snap, human: you } = game;
    if (!snap || you < 0) return;
    const over = state === 'finished';
    const climbing = !over && climbingOn(snap, game.rules, you);
    write($('goal'), climbing ? climbText(snap, you, state === 'skipping') : goalText(rules));
    if (state === 'running') round = null;
    const cls = !over ? 'last' : round?.winner === you ? 'win' : round?.winner === null ? '' : 'lost';
    write($('result'), round ? `${over ? '' : 'Last round: '}${round.text}` : '', `result ${cls}`);
    const [won, lost] = [series.wins[you], series.wins[1 - you]];
    const decided = series.firstTo > 1 && series.over;
    $('series').hidden = series.firstTo <= 1;
    write(
      $('series'),
      decided
        ? `${won > lost ? 'You win' : 'The bot wins'} the series ${Math.max(won, lost)}–${Math.min(won, lost)}`
        : `You ${won} – ${lost} Bot · first to ${series.firstTo}`,
      `series${decided ? (won > lost ? ' win' : ' lost') : ''}`,
    );
    const way = wayOut();
    if (way) labelStart(...WAY_OUT[way]());
    else labelStart(state === 'skipping' || (over && !series.over) ? 'Next round' : 'Start');
    $('start').disabled = (live() && !way) || settling !== 0;
  }

  /** The result line: the series score, the winner, or the human's targeting. */
  function updateResult() {
    if (mode === 'human') return updateVersus();
    const r = $('result');
    const snap = game.snapshot;
    let text = '';
    let cls = '';
    $('series').hidden = true;
    labelStart('Start');
    if (series.firstTo > 1 && snap) {
      text = `${name(0)} ${series.wins[0]} – ${series.wins[1]} ${name(1)} · first to ${series.firstTo}`;
      if (game.state === 'finished' && series.over) {
        text = `${name(series.wins[0] > series.wins[1] ? 0 : 1)} wins the series ${Math.max(...series.wins)}–${Math.min(...series.wins)}`;
        cls = 'win';
      }
    } else if (game.state === 'finished' && snap) {
      text = snap.winner === null ? 'No winner' : snap.seats.length > 1 ? `${name(snap.winner)} wins` : '';
      cls = 'win';
    }
    if (!text && hasHuman() && mode === 'ffa' && snap) {
      // what the engine applies, or the change waiting for the cooldown
      const pending = game.pendingStrategy(game.human);
      const st = pending ?? snap.seats[game.human].strategy;
      const choosing = opt.strategy === 'manual' && opt.target === null;
      const select = $('strategy');
      if (select && document.activeElement !== select) select.value = choosing || st.manual !== undefined ? 'manual' : st;
      if (st.manual !== undefined) text = `Targeting ${name(st.manual)}${pending ? ' …' : ''}`;
      else if (choosing) text = 'Click a board to target it';
    }
    write(r, text, `result ${cls}`);
  }
  const OVERLAYS = {
    ready: () => ({ t: 'READY', s: 'Start or R' }),
    countdown: (n) => ({ cls: 'countdown', t: String(n) }),
    paused: () => ({ t: 'PAUSED', s: 'Esc to resume' }),
    skipping: () => ({ t: 'FINISHING', s: 'the bot climbs on' }),
    stopped: () => ({ t: 'STOPPED', s: `frame ${game.frame}` }),
    failed: () => ({ cls: 'ko', t: 'ERROR', s: 'see the message above' }),
  };
  let nextGame = 0;
  game = new Game(engine, input, {
    frame: (snapshot) => {
      renderer.update(snapshot);
      updateStatus();
      updateResult();
    },
    progress: () => {
      updateStatus();
      updateResult();
    },
    state: (state, detail) => {
      if (state === 'finished') endOfGame();
      renderer.setOverlay(OVERLAYS[state]?.(detail) ?? null);
      $('start').disabled = live();
      $('pause').disabled = !live() || state === 'skipping';
      $('pause').textContent = state === 'paused' ? 'Resume' : 'Pause';
      updateStatus();
      updateResult();
    },
    error: report,
    notice: showNotice,
  });
  game.maxFrames = maxFrames;
  addEventListener('pagehide', () => game.dispose());

  /** A finished game of a series: count the win; the next game starts by itself until someone has `firstTo`. After a
   *  single one it does if you asked for the next round (`goOn`). */
  function endOfGame() {
    if (mode === 'human') {
      if (goOn) settle();
      round = roundResult(game.snapshot, game.rules, game.human);
      rotateDue = opt.rotate && rules === game.rules; // (else you chose the next one while the bot played on)
    }
    if (series.firstTo > 1) {
      const w = round ? round.winner : game.snapshot.winner;
      if (w !== null) series.wins[w]++;
      series.over = Math.max(...series.wins) >= series.firstTo;
      goOn = !series.over;
    }
    if (goOn) nextGame = setTimeout(next, mode === 'human' ? NEXT_ROUND_MS : NEXT_GAME_MS);
  }
  let goOn = false;
  /** Start or R has ended the round: the timer until they do something again. */
  let settling = 0;
  function settle() {
    settling = setTimeout(() => {
      settling = 0;
      updateResult();
    }, SECOND_PRESS_MS);
  }

  /** A series goes on: a game of it is over and nobody has won it yet. */
  const inSeries = () => !series.over && (series.game > 1 || game.state === 'finished');

  /** The next game of a running series, or a new series (or single game). One against you waits until no panel is open
   *  and the tab is in front. */
  function next() {
    waiting = mode === 'human' && (document.hidden || document.querySelector('dialog[open]') !== null);
    if (waiting) return;
    if (!series.over) {
      series.game++;
      if (newGame((game.seed + 1) >>> 0, true)) play(true);
      return;
    }
    const last = round;
    if (!newGame()) return;
    round = last;
    play(true);
  }
  let waiting = false;
  const comeBack = () => waiting && next();
  document.addEventListener('visibilitychange', comeBack);
  for (const d of document.querySelectorAll('dialog')) d.addEventListener('close', comeBack);

  /** Start and R (`key`) in Human vs bot, unless a game is ready: on to the next round of the series, or a new series;
   *  in the middle of a round of a series, that round again with new pieces (Reset starts a new series). A Quick Play
   *  round only one of the two still plays (`wayOut`): its result comes first, and the next round as after any round;
   *  giving up is for the button alone. */
  function nextRound(key) {
    if (game.state === 'skipping' || settling) return;
    const way = wayOut();
    if (way === 'skip') {
      goOn = true;
      game.skip(MORE_MINUTES * 60 * 60);
    } else if (way && !key) {
      settle();
      game.finish();
    } else if (series.over || game.state === 'finished') {
      next();
    } else if (newGame(randomSeed(), true)) {
      play(true);
    }
  }

  const randomSeed = () => crypto.getRandomValues(new Uint32Array(1))[0];

  /** The seed field: blank = a random u32; null (and the field marked) when it is not a u32. */
  function seed() {
    const f = $('seed');
    const v = f.value.trim();
    const ok = v === '' || (/^\d+$/.test(v) && Number(v) <= 0xffffffff);
    f.classList.toggle('invalid', !ok);
    f.title = ok ? 'blank = random' : 'the seed must be an integer 0..4294967295';
    if (!ok) return null;
    return v === '' ? randomSeed() : Number(v);
  }

  /**
   * A new match of the current mode (state ready). `s`: the seed (default: the field's); `keepSeries`: the next
   * game of a running series. False if it could not be made.
   */
  function newGame(s = seed(), keepSeries = false) {
    clearTimeout(nextGame);
    clearTimeout(settling);
    settling = 0;
    goOn = waiting = false;
    if (s === null) return false;
    if (mode === 'human' && rotateDue) {
      const i = GAMES.findIndex((g) => g.preset === gameNow());
      useRules(presets[GAMES[(i + 1) % GAMES.length].preset]);
      showFields();
    }
    if (!keepSeries) {
      round = null;
      series.firstTo = opt.firstTo[mode] ?? 1;
      series.wins = [0, 0];
      series.game = 1;
      series.over = series.firstTo <= 1;
    }
    const { seats, pace, runNodes } = seatSetup();
    try {
      game.newMatch({ rules, seed: s, seats, pace, runNodes });
    } catch (e) {
      report(e.message);
      return false;
    }
    arena.seats = structuredClone(seats);
    applyTurbo();
    if (game.human >= 0 && opt.strategy !== 'even' && opt.strategy !== 'manual') game.setStrategy(game.human, opt.strategy);
    if (opt.strategy === 'manual' && opt.target !== null && opt.target < seats.length) {
      game.setStrategy(game.human, { manual: opt.target });
    }
    renderer.setup(game.snapshot, rules, Math.max(0, game.human));
    renderer.setPickable(mode === 'ffa' && game.human >= 0 && rules.manual_targeting === true);
    renderer.update(game.snapshot);
    updateStatus();
    updateResult();
    return true;
  }

  // manual targeting: clicking another seat's board targets it (when the rules allow it)
  renderer.onPick = (i) => {
    if (game.human < 0 || i === game.human || !rules.manual_targeting) return;
    opt.strategy = 'manual';
    opt.target = i;
    const s = $('strategy');
    if (s) s.value = 'manual';
    game.setStrategy(game.human, { manual: i });
    updateResult();
  };

  function play(countdown) {
    if (game.state !== 'ready' && !newGame()) return;
    document.activeElement?.blur?.();
    game.start(countdown && game.human >= 0 && !game.turbo);
  }

  /** The Start button, and in Human vs bot R (`key`). */
  function start(key) {
    if (mode === 'human' && game.state !== 'ready') return nextRound(key);
    // a seed typed since the ready game was made is the seed of the game that starts (a series goes on with its own)
    const typed = $('seed').value.trim() !== '' && game.state === 'ready' && !inSeries();
    if (typed && seed() !== game.seed && !newGame()) return;
    play(true);
  }
  const restart = () => (mode === 'human' ? start(true) : newGame() && play(true));
  $('start').addEventListener('click', () => start(false));
  $('pause').addEventListener('click', () => game.togglePause());
  $('reset').addEventListener('click', () => newGame());
  $('settings').addEventListener('submit', (e) => e.preventDefault());
  $('seed').addEventListener('change', () => seed());
  presetSelect.addEventListener('change', () => {
    if (presetSelect.value !== editedOption.value) playRules(presets[presetSelect.value]);
  });

  // ---- rule editor and controls panel -----------------------------------------------------------------------------
  const editor = new RuleEditor($('editor'), engine, info, presets, (edited) => {
    playRules(edited);
    if (game.state === 'ready') play(true);
    else if (!series.over && (game.state === 'finished' || botAlone())) nextRound(false);
  });
  $('edit-rules').addEventListener('click', () => {
    game.pause();
    editor.open(rules);
  });
  const panel = new ControlsPanel($('controls'), engine, info, (edited) => {
    // the engine fixes a human seat's handling at the start of a game (as TETR.IO does)
    if (live() && game.human >= 0 && JSON.stringify(edited.handling) !== JSON.stringify(controls.handling)) {
      showNotice('the new handling applies from the next game (R or Reset); the key binds apply now');
    }
    controls = edited;
    keepControls(edited, report).then((source) => (controlsSource = source));
    input.setBinds(controls.keys);
    help();
  });
  $('open-controls').addEventListener('click', () => {
    game.pause();
    panel.open(controls, controlsSource);
  });

  const ARROWS = { ArrowLeft: '←', ArrowRight: '→', ArrowUp: '↑', ArrowDown: '↓' };
  const keyName = (code) =>
    ARROWS[code] ?? code.replace(/^(Key|Digit)/, '').replace(/(Left|Right)$/, '').replace(/^Control$/, 'Ctrl');
  function help() {
    const parts = Object.entries(controls.keys).map(([key, codes]) => [codes.map(keyName).join('/'), words(key)]);
    parts.push(['Esc', 'pause'], ['R', 'restart']);
    $('help').replaceChildren(
      ...parts.flatMap(([k, what], i) => {
        const kbd = document.createElement('kbd');
        kbd.textContent = k;
        return [i ? ' · ' : '', kbd, ` ${what[0].toLowerCase()}${what.slice(1)}`];
      }),
    );
  }
  help();

  // ---- keyboard -----------------------------------------------------------------------------------------------------
  /** One key event; true if the arena used it (the browser's default action is then prevented). */
  function route(code, down, repeat, modified) {
    if (input.key(code, down, performance.now())) return true;
    if (!down || repeat || modified) return false;
    if (code === 'Escape' && (game.state === 'running' || game.state === 'countdown' || game.state === 'paused')) {
      game.togglePause();
      return true;
    }
    if (code === 'KeyR') {
      restart();
      return true;
    }
    return false;
  }
  // Text fields keep their keys (Escape leaves them); a select keeps its keys only while no game is under way, so
  // that a strategy or setting chosen mid-game does not swallow the game keys.
  const typing = (t) =>
    t instanceof Element &&
    (t.closest('input:not([type="checkbox"]):not([type="range"]), textarea, [contenteditable]:not([contenteditable="false"])') ||
      (t.closest('select') && !live()));
  const onKey = (down) => (e) => {
    if (document.querySelector('dialog[open]')) return;
    if (typing(e.target)) {
      if (down && e.code === 'Escape' && e.target.matches('input')) e.target.blur();
      return;
    }
    if (e.isComposing) return;
    if (route(e.code, down, e.repeat, e.ctrlKey || e.metaKey || e.altKey)) e.preventDefault();
  };
  addEventListener('keydown', onKey(true));
  addEventListener('keyup', onKey(false));
  addEventListener('blur', () => input.releaseAll(performance.now()));

  arena.start = () => play(false);
  arena.pressKey = (code, down) => route(code, down, false, false);

  selectMode(mode);
  if (params.get('autostart') === '1') play(false);
  arena.ready = true;
}

main().catch((e) => report(`startup failed: ${describe(e)}`));
