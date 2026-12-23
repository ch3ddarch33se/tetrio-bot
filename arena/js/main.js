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
// Bot settings changed while a game is under way (level, weights, seats, first-to, PPS in turbo) apply from the next
// game, with a notice; PPS applies at once to realtime bots. Handling edited in the Controls panel applies from the
// next game too (the engine, as TETR.IO, fixes it at the start).

import { load } from './wasm.js';
import { Game } from './game.js';
import { Input } from './input.js';
import { Renderer } from './render.js';
import { ControlsPanel, loadControls, words } from './controls.js';
import { RuleEditor } from './editor.js';

const $ = (id) => document.getElementById(id);

const DEFAULT_PRESET = '40l';
/** match_run's search budget when a bot's level is time-bound and no `nodes` was given (turbo must be exact). */
const TURBO_NODES = 20000;
/** How long a notice stays in the status line. */
const NOTICE_MS = 4000;
/** Pause between the games of a best-of-N series. */
const NEXT_GAME_MS = 1500;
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
    fields: ['profile', 'weights', 'pps'],
    seats: (o, bot) => [human('You'), bot(0, 'Bot')],
  },
};

let game = null;

// ---- errors: every uncaught error, unhandled rejection and engine failure is kept and shown -------------------------

/** Best-of-N bookkeeping (Duel): wins per seat; `over` once the series is decided (always for a single game). */
const series = { firstTo: 1, wins: [0, 0], game: 1, over: true };

const arena = {
  ready: false,
  errors: [],
  get running() {
    return game?.state === 'running';
  },
  /** The match (Duel: the whole best-of-N series) is over. */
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
  /** Duel series score (wins per seat). */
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
  const engine = await load();
  const info = engine.call({ op: 'info' });
  const presets = Object.fromEntries(info.presets.map((name) => [name, engine.call({ op: 'preset', name }).rules]));
  const params = new URLSearchParams(location.search);

  const loaded = await loadControls(engine);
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
    firstTo: 1,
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
    rules = presets[presetName];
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
  const levelOf = (k) => opt.profiles[k] ?? (mode === 'duel' ? duelLevel : defaultLevel);
  /** A game is under way (settings that need a new match wait for the next one). */
  const live = () => ['running', 'countdown', 'paused'].includes(game.state);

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
  const levelOptions = levels.map((l) => [l, l]);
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
        if (!live()) return void newGame();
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
      n.value = String(opt.firstTo);
      n.style.width = '3.5em';
      n.addEventListener('change', () => {
        const v = Number(n.value);
        const ok = Number.isInteger(v) && v >= 1 && v <= 99;
        n.classList.toggle('invalid', !ok);
        if (!ok) return;
        opt.firstTo = v;
        changed();
      });
      return field('First to', n);
    },
  };
  function levelField(k, label) {
    const s = select(levelOptions, levelOf(k), (v) => {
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

  /** A bot setting changed: a new match now, or from the next game while one is under way. */
  function changed() {
    if (!live()) return void newGame();
    showNotice('the new settings apply from the next game (R or Reset)');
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
  /** The result line: the series score, the winner, or the human's targeting. */
  function updateResult() {
    const r = $('result');
    const snap = game.snapshot;
    let text = '';
    let cls = '';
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
    if (r.textContent !== text) r.textContent = text;
    if (r.className !== `result ${cls}`) r.className = `result ${cls}`;
  }
  const OVERLAYS = {
    ready: () => ({ t: 'READY', s: 'Start or R' }),
    countdown: (n) => ({ cls: 'countdown', t: String(n) }),
    paused: () => ({ t: 'PAUSED', s: 'Esc to resume' }),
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
    state: (state, detail) => {
      if (state === 'finished') endOfGame();
      renderer.setOverlay(OVERLAYS[state]?.(detail) ?? null);
      const live = state === 'running' || state === 'countdown';
      $('start').disabled = live || state === 'paused';
      $('pause').disabled = !(live || state === 'paused');
      $('pause').textContent = state === 'paused' ? 'Resume' : 'Pause';
      updateStatus();
      updateResult();
    },
    error: report,
    notice: showNotice,
  });
  game.maxFrames = maxFrames;
  addEventListener('pagehide', () => game.dispose());

  /** A finished game of a series: count the win; the next game starts by itself until someone has `firstTo`. */
  function endOfGame() {
    if (series.firstTo <= 1) return;
    const w = game.snapshot.winner;
    if (w !== null) series.wins[w]++;
    series.over = Math.max(...series.wins) >= series.firstTo;
    if (series.over) return;
    const seed = (game.seed + 1) >>> 0;
    nextGame = setTimeout(() => {
      series.game++;
      if (newGame(seed, true)) play(false);
    }, NEXT_GAME_MS);
  }

  /** The seed field: blank = a random u32; null (and the field marked) when it is not a u32. */
  function seed() {
    const f = $('seed');
    const v = f.value.trim();
    const ok = v === '' || (/^\d+$/.test(v) && Number(v) <= 0xffffffff);
    f.classList.toggle('invalid', !ok);
    f.title = ok ? 'blank = random' : 'the seed must be an integer 0..4294967295';
    if (!ok) return null;
    return v === '' ? crypto.getRandomValues(new Uint32Array(1))[0] : Number(v);
  }

  /**
   * A new match of the current mode (state ready). `s`: the seed (default: the field's); `keepSeries`: the next
   * game of a running series. False if it could not be made.
   */
  function newGame(s = seed(), keepSeries = false) {
    clearTimeout(nextGame);
    if (s === null) return false;
    if (!keepSeries) {
      series.firstTo = mode === 'duel' ? opt.firstTo : 1;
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
    game.start(countdown && game.human >= 0);
  }

  const restart = () => newGame() && play(true);
  $('start').addEventListener('click', () => {
    // a seed typed since the ready game was made is the seed of the game that starts
    const typed = $('seed').value.trim() !== '' && game.state === 'ready';
    if (typed && seed() !== game.seed && !newGame()) return;
    play(true);
  });
  $('pause').addEventListener('click', () => game.togglePause());
  $('reset').addEventListener('click', () => newGame());
  $('settings').addEventListener('submit', (e) => e.preventDefault());
  $('seed').addEventListener('change', () => seed());
  presetSelect.addEventListener('change', () => {
    if (presetSelect.value === editedOption.value) return;
    editedOption.remove();
    rules = presets[presetSelect.value];
    rebuild(); // the targeting choices follow the rules
  });

  // ---- rule editor and controls panel -----------------------------------------------------------------------------
  const editor = new RuleEditor($('editor'), engine, info, presets, (edited) => {
    rules = edited;
    editedOption.textContent = `${edited.name || 'custom'} (edited)`;
    presetSelect.append(editedOption);
    presetSelect.value = editedOption.value;
    rebuild();
    play(true);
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
    controlsSource = 'edited in this panel';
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
