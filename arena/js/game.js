// The match loop (NOTES.md §5). Realtime: a fixed 60 Hz timestep on requestAnimationFrame with an accumulator.
// Frame F covers the wall-clock interval [start + F·T, start + (F+1)·T); it runs once that interval is over, with
// the key events that happened in it (subframe = position inside the interval). At most 5 frames are caught up per
// animation frame (the rest of a backlog is dropped); the game pauses when the tab is hidden.
//
// Bot seats in realtime: when a bot seat shows a new piece (`needs_move`, and when play starts for the first pieces)
// the page asks a bot worker for a move (`observe` → the worker's TBP session) and plays it (`match_tick.moves`) as
// `tb_bot::Driver` (turbo) paces it: `framesAfterLock` after the frame of its last move (`pace` = ⌈60 / pps⌉ frames,
// plus the time of the keys a finesse error wasted in that move), never before the piece is in play and never before
// the suggestion arrived ("max": as soon as it arrives). A level with a human layer (its suggestions carry `time`, the
// piece's own time) is paced as `tb_bot::Driver::due` paces it: it observes `humanFloor` after its last move and plays
// `time` after it (scaled by a pace changed since the match began; in a match begun at "max" it is paced as other
// levels once the pace is set), and between the two only garbage entering its board makes it observe again. The request
// goes out early, so the worker thinks while the seat waits; when the move's frame comes the seat is observed again,
// and if the match changed meanwhile (an opponent's lock, the garbage meter, the falling piece) the suggestion is
// asked for again, so the move answers the match as it stands at its frame, as turbo's does: with replies that arrive
// in time a node-bound game is the turbo game (e2e/arena-loop.test.mjs), except that a level with kill logic among
// three or more seats may aim elsewhere (NOTES.md §5). If garbage enters the seat's board while it waits, the
// suggestion is asked for again; a rejected move too (more than MAX_REJECTS in a row is an error). A bot has one
// request at a time: of those made while it still thinks only the last is sent, once it has answered. A suggestion
// without a move (the bot sees no legal placement) is an error. A bot worker (`BotPool`) serves one match; one that
// still loads when its match ends is taken over by the next match's pool, or ends once loaded.
//
// A human level's piece is seen moving: its suggestion's keys are handed to the engine with their frames (`show_keys`,
// `key_times`), which draws the seat's piece where they have moved it so far. Display only: the move is played whole at
// its frame, as for every other level.
//
// Strategy changes (the human seat's targeting) are sent until the engine applies them: one refused for the
// 30-frame cooldown after the previous change is sent again each frame; any other refusal drops it with a notice.
//
// Turbo: repeated `match_run` slices (the in-instance bots at a fixed node budget, deterministic) with a repaint
// between them, the slice sized to about TURBO_MS of work per animation frame.
//
// `skip`: the rest of a match that only bots still play, at once and undrawn. It is the game they would have played at
// 60 Hz, lock for lock (e2e/arena-loop.test.mjs): the same frames and the same moves, but a frame runs as soon as no
// move that may be due in it is still being thought of. The workers do the thinking; the page's thread runs the frames
// in between, in slices of at most SKIP_MS, so it goes on painting and answering.

const FRAME_MS = 1000 / 60;
const MAX_STEPS = 5;
const COUNTDOWN_MS = 3000;
const TURBO_MS = 20;
const SKIP_MS = 8;
const MAX_REJECTS = 8;

/** Frames from a bot seat's lock to its next one (`tb_bot::frames_after_lock`): the move had `keys` key presses
 *  (TBP `move_info.inputs`), `wasted` of them added by a finesse error (the suggestion's `wasted`); every key takes
 *  an equal share of the `pace` frames and the wasted keys add theirs. Pace 0 ("max"): no wait. */
const framesAfterLock = (pace, keys, wasted) => pace + Math.ceil((pace * wasted) / (keys - wasted));

/** The earliest frame after a bot seat's lock at which a seat with a human layer observes its next piece
 *  (`tb_bot::human_floor`): 40 % of the `pace`, rounded up, at least 1. */
const humanFloor = (pace) => Math.max(1, Math.ceil((2 * pace) / 5));

/** Bot workers that still load and belong to no pool (their match ended before they answered): the next pool's. */
const loading = [];

/** Workers for the bot seats of one match: `min(bots, max(1, cores − 1))`, bots multiplexed by id (= seat). A new
 *  worker gets {hello}; the pool's messages to it are held until it answers {up}. */
class BotPool {
  /** Per worker: {w, held (its messages until "up", then null), answered (an event has come from it)}. */
  #workers;

  /** `onReply(message)` gets every worker reply; `onError(message)` worker failures. */
  constructor(bots, onReply, onError) {
    const n = Math.min(bots, Math.max(1, (navigator.hardwareConcurrency || 2) - 1));
    this.#workers = Array.from({ length: n }, () => {
      let w = loading.pop();
      if (!w) {
        w = new Worker(new URL('./bot-worker.js', import.meta.url), { type: 'module' });
        w.postMessage({ hello: true });
      }
      const slot = { w, held: [], answered: false };
      w.onmessage = ({ data }) => {
        slot.answered = true;
        if (!data.up) return onReply(data);
        for (const m of slot.held ?? []) w.postMessage(m); // a second "up" finds nothing held
        slot.held = null;
      };
      w.onerror = (e) => {
        slot.answered = true;
        e.preventDefault();
        onError(`bot worker: ${e.message || 'failed to load'}`);
      };
      w.onmessageerror = () => {
        slot.answered = true;
        onError('bot worker: a message could not be read');
      };
      return slot;
    });
  }

  post(id, message) {
    const slot = this.#workers[id % this.#workers.length];
    if (slot.held) slot.held.push({ id, ...message });
    else slot.w.postMessage({ id, ...message });
  }

  terminate() {
    // A worker that has not answered yet still loads: ending it would cancel its requests (WebKit and Firefox report
    // them as failed) and now and then crashes WebKit's page process (NOTES.md §5). It has been sent nothing but
    // hello: the next pool takes it over, and if none has when it answers, it ends then, unheard.
    for (const { w, answered } of this.#workers) {
      if (answered) {
        w.terminate();
      } else {
        loading.push(w);
        const end = () => {
          const i = loading.indexOf(w);
          if (i >= 0) loading.splice(i, 1);
          w.terminate();
        };
        w.onmessage = w.onmessageerror = end;
        w.onerror = (e) => {
          e.preventDefault();
          end();
        };
      }
    }
    this.#workers = [];
  }
}

/**
 * States: idle (no match) → ready → countdown → running ⇄ paused → finished | stopped (maxframes) | failed; `skip`
 * leads from running or paused through skipping to the end.
 * `hooks`: {frame(snapshot): draw it, progress(): skipping goes on (once per animation frame; nothing to draw),
 * state(state, detail), error(message), notice(message)}.
 */
export class Game {
  state = 'idle';
  /** The ruleset of the match. */
  rules = null;
  snapshot = null;
  seed = 0;
  maxFrames = Infinity;
  /** Bot-only matches may run in turbo (`match_run`); read at every animation frame. */
  turbo = false;
  /** Bot moves the engine rejected in this match (each one asked for again). */
  rejected = 0;
  /** Moves whose keys the engine could not show (played all the same). */
  unshown = 0;
  #engine;
  #input;
  #hooks;
  #raf = 0;
  #simTime = 0;
  #countdownAt = 0;
  #count = 0;
  #pausedFrom = null;
  #human = -1;
  /** Per bot seat: {seat, pace (frames per piece, 0 = max), pace0 (the pace the match began with), piece, spawn, last
   *  (frame of its last move), lastKeys and lastWasted (that move's keys and wasted keys), human (its suggestions carry
   *  `time`), obs (the frame to observe at), at (the frame the request observed), due (the move's frame), rows, seq,
   *  start (the request's observation, JSON), early (asked before the observation's frame), asked (the request has no
   *  answer yet), held (the last request made since, sent after that answer), move, keys and wasted (the waiting
   *  move's), retry, rejects}. */
  #bots = [];
  #pool = null;
  /** Strategy changes not applied yet: seat → strategy. */
  #strategy = new Map();
  #slice = 30;
  #runNodes;
  /** The frame `skip` ends at. */
  #skipEnd = Infinity;
  /** Request numbers, unique over the page's life (a reply never answers a later request or match). */
  #seq = 0;

  constructor(engine, input, hooks) {
    this.#engine = engine;
    this.#input = input;
    this.#hooks = hooks;
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) this.pause();
    });
  }

  get frame() {
    return this.snapshot ? this.snapshot.frame : 0;
  }

  /** The seat the keyboard drives (-1: none). */
  get human() {
    return this.#human;
  }

  /**
   * A new match (replaces the current one); the game waits in `ready`. `pace[seat]`: a bot seat's frames per piece
   * (0 = as fast as it thinks); `runNodes`: turbo's search budget for every bot (default: each profile's).
   * Throws on an engine error.
   */
  newMatch({ rules, seed, seats, pace = [], runNodes }) {
    this.#stopLoop();
    this.#stopBots();
    const res = this.#engine.call({ op: 'match_new', rules, seed, seats });
    if (!res.ok) throw new Error(`match_new: ${res.error}`);
    this.rules = rules;
    this.seed = seed;
    this.#runNodes = runNodes;
    this.#human = seats.findIndex((s) => s.kind === 'human'); // the keyboard drives the first human seat
    this.#bots = seats.flatMap((s, seat) =>
      s.kind === 'bot'
        ? [{
            seat, pace: pace[seat] ?? 0, pace0: pace[seat] ?? 0, piece: -1, spawn: 0, last: null, lastKeys: 1,
            lastWasted: 0, human: false, obs: 0, at: 0, due: 0, rows: 0, seq: 0, start: null, early: false,
            asked: false, held: null, move: null, keys: 1, wasted: 0, retry: false, rejects: 0,
          }]
        : [],
    );
    this.#strategy = new Map();
    this.#skipEnd = Infinity;
    this.rejected = this.unshown = 0;
    this.snapshot = res.snapshot;
    this.#input.reset();
    this.#setState('ready');
    this.#hooks.frame(this.snapshot);
  }

  /** ready → countdown (3-2-1) or straight to running. */
  start(countdown = true) {
    if (this.state !== 'ready') return;
    if (countdown) this.#beginCountdown(performance.now());
    else this.#beginPlay(performance.now());
    if (this.state !== 'failed') this.#startLoop();
  }

  pause() {
    if (this.state !== 'running' && this.state !== 'countdown') return;
    this.#input.releaseAll(performance.now());
    this.#input.mode = 'off';
    this.#pausedFrom = this.state;
    this.#stopLoop();
    this.#setState('paused');
  }

  resume() {
    if (this.state !== 'paused') return;
    if (this.#pausedFrom === 'countdown') this.#beginCountdown(performance.now());
    else this.#beginPlay(performance.now());
    if (this.state !== 'failed') this.#startLoop();
  }

  togglePause() {
    if (this.state === 'paused') this.resume();
    else this.pause();
  }

  /** Ends the match where it stands (state finished; its snapshot may have no winner). */
  finish() {
    if (this.state === 'running' || this.state === 'paused') this.#end('finished');
  }

  /**
   * Computes the rest of a match that only bots still play (state skipping, see the top): to its end, or for `frames`
   * frames (finished then too, its snapshot undecided).
   */
  skip(frames) {
    if (this.state !== 'running' && this.state !== 'paused') return;
    this.#skipEnd = this.frame + frames;
    this.#input.mode = 'off';
    // a level that thinks by the clock would take about as long as the wait: turbo's budget for the rest of its game
    for (const { seat } of this.#bots) {
      const { msg } = this.#engine.call({ op: 'tbp_rules', seat });
      if (msg.profile.nodes > 0) continue;
      this.#pool?.post(seat, { stop: true });
      this.#pool?.post(seat, { rules: { ...msg, profile: { ...msg.profile, nodes: this.#runNodes, think_ms: 0 } } });
    }
    this.#setState('skipping');
    this.#startLoop();
    this.#skip();
  }

  /** A strategy change for `seat`, sent from the next frame on until the engine applies it (see the top). */
  setStrategy(seat, strategy) {
    this.#strategy.set(seat, strategy);
  }

  /** The strategy change for `seat` still waiting to be applied, or undefined. */
  pendingStrategy(seat) {
    return this.#strategy.get(seat);
  }

  /** New realtime paces (frames per piece, 0 = max) for the bot seats; waiting moves are planned again. */
  setPace(pace) {
    for (const b of this.#bots) {
      b.pace = pace[b.seat] ?? b.pace;
      b.retry = true;
    }
  }

  /** Ends the match's workers and loop (page teardown, mode switch). */
  dispose() {
    this.#stopLoop();
    this.#stopBots();
  }

  #beginCountdown(t) {
    this.#countdownAt = t;
    this.#count = 3;
    this.#input.mode = 'hold';
    this.#setState('countdown', 3);
  }

  #beginPlay(t) {
    this.#simTime = t;
    this.#input.hoist(t);
    this.#setState('running');
    // realtime bots: the first pieces are in play at the match's first frame, as turbo plays them
    if (!this.turbo && this.frame === 0) {
      const seats = this.snapshot.seats;
      this.#schedule(this.#bots.map((b) => b.seat).filter((p) => seats[p].alive && seats[p].piece));
    }
  }

  #setState(state, detail) {
    this.state = state;
    this.#hooks.state(state, detail);
  }

  #startLoop() {
    if (!this.#raf) this.#raf = requestAnimationFrame(this.#loop);
  }

  #stopLoop() {
    if (this.#raf) cancelAnimationFrame(this.#raf);
    this.#raf = 0;
  }

  #stopBots() {
    this.#pool?.terminate();
    this.#pool = null;
  }

  #loop = () => {
    this.#raf = requestAnimationFrame(this.#loop);
    const now = performance.now();
    if (this.state === 'countdown') {
      const left = COUNTDOWN_MS - (now - this.#countdownAt);
      if (left > 0) {
        const n = Math.ceil(left / 1000);
        if (n !== this.#count) this.#setState('countdown', (this.#count = n));
        return;
      }
      this.#beginPlay(this.#countdownAt + COUNTDOWN_MS);
    }
    if (this.state === 'skipping') {
      this.#skip();
      if (this.state === 'skipping') this.#hooks.progress();
      return;
    }
    if (this.state !== 'running') return;
    if (this.turbo) {
      this.#run(now);
      this.#simTime = now;
    } else {
      let steps = 0;
      while (now - this.#simTime >= FRAME_MS && steps < MAX_STEPS && this.state === 'running') {
        this.#tick();
        this.#simTime += FRAME_MS;
        steps++;
      }
      if (now - this.#simTime >= FRAME_MS) this.#simTime = now; // drop the backlog
    }
    if (this.state === 'running') this.#hooks.frame(this.snapshot);
  };

  #fail(message) {
    this.#stopLoop();
    this.#stopBots();
    this.#input.mode = 'off';
    this.#hooks.error(message);
    this.#setState('failed');
  }

  /** One slice of `skip`: frames, until one has to wait for a bot's move. */
  #skip() {
    const t0 = performance.now();
    const thinking = () => this.#bots.some((b) => b.asked && b.at <= this.frame);
    while (this.state === 'skipping' && !thinking() && performance.now() - t0 < SKIP_MS) this.#tick();
  }

  /** Turbo: one `match_run` slice, sized so that it takes about TURBO_MS. */
  #run(t0) {
    const max = Math.max(1, Math.min(this.#slice, this.maxFrames - this.frame));
    const res = this.#engine.call({ op: 'match_run', max_frames: max, nodes: this.#runNodes });
    if (!res.ok) return this.#fail(`match_run: ${res.error}`);
    const ms = Math.max(0.5, performance.now() - t0);
    this.#slice = Math.max(1, Math.min(600, Math.round((this.#slice * TURBO_MS) / ms)));
    this.snapshot = res.snapshot;
    // realtime bots start over from the new position
    for (const b of this.#bots) {
      b.piece = -1;
      b.last = null;
      b.move = null;
      b.asked = false;
      b.held = null;
      b.seq = ++this.#seq;
    }
    this.#afterFrame(res.frame);
  }

  #tick() {
    const f = this.frame;
    const req = { op: 'match_tick' };
    const events = this.#input.drain(this.#simTime, FRAME_MS);
    if (events && this.#human >= 0) req.inputs = [{ seat: this.#human, events }];
    const moves = [];
    const moved = [];
    for (const b of this.#bots) {
      if (b.move && f >= b.due) {
        moves.push(b.move);
        moved.push(b);
        b.move = null;
      }
    }
    if (moves.length) req.moves = moves;
    const seats = this.snapshot.seats;
    const strategy = [...this.#strategy]
      .filter(([seat, st]) => JSON.stringify(seats[seat]?.strategy) !== JSON.stringify(st))
      .map(([seat, st]) => ({ seat, strategy: st }));
    if (strategy.length) req.strategy = strategy;
    const res = this.#engine.call(req);
    if (!res.ok) return this.#fail(`match_tick: ${res.error}`);
    this.snapshot = res.snapshot;
    for (const r of res.rejected) {
      const b = this.#bots.find((x) => x.seat === r.seat);
      if (!b) {
        if (r.reason.startsWith('strategy changes are refused for')) continue; // sent again next frame
        this.#strategy.delete(r.seat);
        this.#hooks.notice(r.reason);
      } else {
        this.rejected++;
        if (++b.rejects > MAX_REJECTS) {
          return this.#fail(`bot seat ${r.seat}: ${b.rejects} moves in a row rejected (${r.reason})`);
        }
        b.retry = true;
      }
    }
    for (const b of moved) {
      if (res.rejected.some((r) => r.seat === b.seat)) continue;
      b.last = f;
      b.lastKeys = b.keys;
      b.lastWasted = b.wasted;
    }
    for (const [seat, st] of this.#strategy) {
      if (JSON.stringify(res.snapshot.seats[seat]?.strategy) === JSON.stringify(st)) this.#strategy.delete(seat);
    }
    this.#schedule(res.needs_move);
    this.#afterFrame(res.frame);
  }

  #afterFrame(frame) {
    if (this.snapshot.finished || frame >= this.#skipEnd) this.#end('finished');
    else if (frame >= this.maxFrames) this.#end('stopped');
  }

  /** Asks for the moves of bot seats that show a new piece (or need a new suggestion, or whose request was made
   *  before the move's frame, which has come). */
  #schedule(needs) {
    const snap = this.snapshot;
    for (const b of this.#bots) {
      if (!needs.includes(b.seat)) continue;
      const s = snap.seats[b.seat];
      const rows = s.stats.tanked - s.entering;
      if (b.piece !== s.stats.pieces) {
        b.piece = s.stats.pieces;
        b.spawn = snap.frame;
        b.rejects = 0;
        this.#ask(b, rows);
      } else if (b.retry || b.rows !== rows) {
        this.#ask(b, rows); // a rejected move, or garbage entered while the move waited
      } else if (b.early && snap.frame >= b.obs) {
        this.#ask(b, rows, b.start); // the observation's frame: asked again only if the match changed since the request
      }
    }
  }

  /** Asks bot `b` for its move, unless the observation is `sent` (the request already made stands). */
  #ask(b, rows, sent) {
    // a match begun at "max" (pace0 0): the times are in frames of that pace and mean nothing at a new one, so a
    // human seat is paced by the plain rule until the next match
    const wait = b.human && b.pace0 ? humanFloor(b.pace) : framesAfterLock(b.pace, b.lastKeys, b.lastWasted);
    b.obs = b.pace && b.last !== null ? Math.max(b.spawn, b.last + wait) : b.spawn;
    const frame = Math.max(b.obs, this.frame);
    b.early = frame > this.frame;
    const res = this.#engine.call({ op: 'observe', seat: b.seat, frame });
    if (!res.ok) return this.#fail(`observe: ${res.error}`);
    const start = JSON.stringify(res.start);
    if (start === sent) return;
    b.at = b.due = frame;
    b.rows = rows;
    b.retry = false;
    b.move = null;
    b.start = start;
    if (!this.#pool && !this.#newPool()) return;
    b.seq = ++this.#seq;
    const request = { seq: b.seq, start: res.start };
    if (b.asked) b.held = request;
    else this.#pool.post(b.seat, request);
    b.asked = true;
  }

  /** The workers, each bot's session opened with its TBP `rules`. False (and failed) on an engine error. */
  #newPool() {
    const msgs = [];
    for (const b of this.#bots) {
      const res = this.#engine.call({ op: 'tbp_rules', seat: b.seat });
      if (!res.ok) {
        this.#fail(`tbp_rules: ${res.error}`);
        return false;
      }
      msgs.push(res.msg);
    }
    // messages of a pool already torn down are dropped
    const pool = new BotPool(
      this.#bots.length,
      (m) => this.#pool === pool && this.#reply(m),
      (e) => this.#pool === pool && this.#fail(e),
    );
    this.#bots.forEach((b, i) => pool.post(b.seat, { rules: msgs[i] }));
    this.#pool = pool;
    return true;
  }

  /** A worker's reply: the suggestion for the bot's current request (older ones are dropped). */
  #reply({ id, seq, suggestion, error }) {
    if (error) return this.#fail(error);
    const b = this.#bots.find((x) => x.seat === id);
    if (b?.held && suggestion) {
      this.#pool.post(id, b.held);
      b.held = null;
      return;
    }
    if (!b || seq !== b.seq || !suggestion) return;
    const mv = suggestion.moves[0];
    if (!mv) return this.#fail(`bot seat ${id}: the bot found no legal placement for its piece`);
    const { kill, spike, target, inputs, missed } = suggestion.move_info;
    b.asked = false;
    b.keys = inputs.length;
    b.wasted = suggestion.wasted;
    b.human = suggestion.time !== undefined;
    // the piece's own time, in frames of the pace the match began with (TBP `time` is whole ms: round(ms × 0.06))
    if (b.human && b.pace && b.pace0) {
      const frame = (ms) => (b.last ?? 0) + Math.round((Math.round(ms * 0.06) * b.pace) / b.pace0);
      b.due = Math.max(b.at, frame(suggestion.time));
      const at = suggestion.key_times.map(frame);
      if (!this.#engine.call({ op: 'show_keys', seat: id, inputs, at }).ok) this.unshown++;
    }
    b.move = {
      seat: id,
      hold: mv.hold,
      placement: { location: mv.location, spin: mv.spin },
      info: { kill, spike, target, missed },
    };
    if (this.state === 'skipping') this.#skip();
  }

  #end(state) {
    this.#stopLoop();
    this.#stopBots();
    this.#input.mode = 'off';
    this.#setState(state);
    this.#hooks.frame(this.snapshot);
  }
}
