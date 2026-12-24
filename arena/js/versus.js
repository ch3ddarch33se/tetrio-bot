// Human vs bot in words (NOTES.md §5): the four games the player switches between, what a ruleset's winner has to do
// (the engine's ranking, `versus::Match::rank`), how a round ended, what the bot let go on purpose, the level names.
// Plain functions of the rules and the snapshot; no page state.

/** The games of the Game picker, in the order "Change game every round" plays them. */
export const GAMES = [
  { preset: 'tetra-league-s2', label: 'Tetra League' },
  { preset: 'quick-play', label: 'Quick Play' },
  { preset: '40l', label: '40 Lines' },
  { preset: 'blitz', label: 'Blitz' },
];

/** What decides a two-seat match: 'height' (Quick Play), 'lines', 'score' (timed), 'none' (Zen) or 'ko'. */
function decider(rules) {
  if (rules.mode === 'quickplay') return 'height';
  if (rules.objective.lines) return 'lines';
  if (rules.objective.timed) return 'score';
  return rules.zen ? 'none' : 'ko';
}

/** Frames → `m:ss` and `digits` decimals. */
export function formatTime(frames, digits = 3) {
  const unit = 10 ** digits;
  const t = Math.round((frames / 60) * unit);
  const s = ((t % (60 * unit)) / unit).toFixed(digits);
  return `${Math.floor(t / (60 * unit))}:${s.padStart(digits ? digits + 3 : 2, '0')}`;
}

const number = (n) => n.toLocaleString('en-US');
const lines = (n) => `${number(n)} line${n === 1 ? '' : 's'}`;

/** Two heights in whole metres, or with the decimals it takes to tell them apart. */
function heights(a, b) {
  const digits = [0, 1, 2].find((d) => a.toFixed(d) !== b.toFixed(d)) ?? 0;
  return [a, b].map((m) => `${m.toFixed(digits)} m`);
}

/** The time of a timed objective in words: "2 minutes", "90 seconds". */
function duration(frames) {
  const s = Math.round(frames / 60);
  const [n, unit] = s % 60 === 0 ? [s / 60, 'minute'] : [s, 'second'];
  return `${n} ${unit}${n === 1 ? '' : 's'}`;
}

/** One line: what you have to do to win under `rules`. */
export function goalText(rules) {
  switch (decider(rules)) {
    case 'height':
      return 'Climb higher than the bot.';
    case 'lines':
      return `Clear ${lines(rules.objective.lines)} before the bot.`;
    case 'score':
      return `Score more than the bot in ${duration(rules.objective.timed.frames)}. Topping out loses.`;
    case 'none':
      return 'No winner here: play beside the bot.';
    default:
      return 'Knock the bot out.';
  }
}

/** Quick Play, one of the two is out and the other still climbs: "you" or "bot" (who is out), else null. */
export function climbingOn(snap, rules, you) {
  if (snap.finished || decider(rules) !== 'height') return null;
  const [me, bot] = [snap.seats[you], snap.seats[1 - you]];
  if (me.alive === bot.alive) return null;
  return me.alive ? 'bot' : 'you';
}

/** The goal line while one of the two still climbs (`climbingOn`): where it is and the height it has to beat; for you,
 *  what going on without the wait does. */
export function climbText(snap, you) {
  const [me, bot] = [snap.seats[you], snap.seats[1 - you]].map((s) => s.zenith.altitude);
  if (snap.seats[you].alive) {
    return `The bot is out at ${Math.ceil(bot)} m. You are at ${Math.floor(me)} m: climb past it.`;
  }
  const on = `The bot is at ${Math.floor(bot)} m. It has to pass your ${Math.ceil(me)} m.`;
  return `${on} Next round ends it with these heights.`;
}

/**
 * How a round ended, in the game's own terms: `{winner: seat | null, text}`. A round you end while the bot still
 * climbs to your height (`climbingOn`) goes to whoever is higher now.
 */
export function roundResult(snap, rules, you) {
  const by = decider(rules);
  const seats = snap.seats;
  let { winner } = snap;
  if (!snap.finished && climbingOn(snap, rules, you)) {
    winner = seats[you].zenith.altitude >= seats[1 - you].zenith.altitude ? you : 1 - you;
  }
  if (winner === null) {
    const equal = by === 'score' && seats[you].outcome === 'cleared';
    return { winner, text: equal ? `Draw · ${number(seats[you].stats.score)} points each` : 'Draw' };
  }
  const [w, l] = [seats[winner], seats[1 - winner]];
  const who = winner === you ? 'You win' : 'The bot wins';
  const loserOut = `${winner === you ? 'the bot' : 'you'} topped out`;
  let how;
  if (by === 'height') {
    const [a, b] = heights(w.zenith.altitude, l.zenith.altitude);
    how = `${a} to ${b}`;
  } else if (by === 'lines' && w.outcome === 'cleared') {
    how = `${lines(rules.objective.lines)} in ${formatTime(snap.frame, 1)}`;
  } else if (by === 'score' && l.outcome === 'cleared') {
    how = `${number(w.stats.score)} to ${number(l.stats.score)} points`;
  } else if (by === 'ko') {
    return { winner, text: `${who} by KO` };
  } else {
    how = loserOut;
  }
  return { winner, text: `${who} · ${how}` };
}

const CLEARS = ['', 'single', 'double', 'triple', 'quad'];

/** The note for something the bot let go on purpose (a suggestion's `move_info.missed`). */
export function missedText(m) {
  switch (m.what) {
    case 'chance': {
      if (m.all_clear) return 'Passed up an all clear';
      if (m.spin === 'none') return `Passed up a ${CLEARS[m.lines] || 'line clear'}`;
      const spin = `${m.piece}-spin${CLEARS[m.lines] ? ` ${CLEARS[m.lines]}` : ''}`;
      if (m.spin === 'mini') return `Passed up a mini ${spin}`;
      return `Passed up ${/^[ILOS]/.test(m.piece) ? 'an' : 'a'} ${spin}`;
    }
    case 'finish':
      return 'Let you live';
    case 'placement':
      return 'Placed it badly on purpose';
    case 'skim':
      return 'Cleared a line early';
    default:
      return 'Made a mistake on purpose';
  }
}

/** The TETR.IO League rank a training level plays like ("train-ss" → "SS"), or null for another level. */
export const rankOf = (level) => /^train-(d|c|b|a|s|ss|u|x)$/.exec(level)?.[1].toUpperCase() ?? null;
