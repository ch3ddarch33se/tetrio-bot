// One round on the bot's own board. The library calls `tick` once per frame (classes/game/self.ts) and waits for it,
// so it never waits for the bot: the bot's answer arrives between frames and is used at the next one.
//
// Per piece: the bot is asked shortly before the observation floor after the last lock (`ASK_AHEAD`; at once for a
// level without a human layer), with a fresh `start` (observe.ts); its keys are planned for the times it gives
// (keys.ts) and played on a copy first. If that copy does not end in the suggested cells (the piece lands and locks
// by itself first, or falls past a tuck), the same keys are tried from this frame on, as fast as the level presses
// keys, then all in this frame; then the bot is asked again from where the piece is (`current`), then the nearest
// plain drop the copy confirms is played. Keys are handed to the library one frame at a time, and every frame the
// live piece is compared with the plan's copy: a piece that left the plan (garbage, a lock by lock delay) voids it,
// held keys are released and the bot is asked again.
import type { BotLink } from "./bot";
import type { Cell } from "./pieces";
import { boardText, locationCells } from "./pieces";
import type { Input, KeyEvent, Plan } from "./keys";
import { checkPlan, inputFrames, locksAlone, pieceState, planKeys, plainDrops } from "./keys";
import { buildStart, Reveals, type OpponentSource } from "./observe";

/** `tb_bot::driver::frames_per_piece`. */
export const framesPerPiece = (pps: number) => Math.max(1, Math.ceil((60 / Math.max(pps, 0.01)) * (1 - 1e-6)));
/** `tb_bot::driver::human_floor`: a training level presses no key earlier than this after the last lock. */
export const humanFloor = (fpp: number) => Math.max(1, Math.ceil((2 * fpp) / 5));
/** `tb_bot::bot::KEY_FRAMES`: frames between two keys of a training level at least. */
const KEY_FRAMES = 3;
/** DECISION: a training level is asked this many frames before its floor, not at it as in the arena: its first key
 *  may be due at the floor, and the answer takes a few frames (NOTES.md §5b). Not at the lock: the bot counts how
 *  long the piece can wait from what it sees at the floor (`tb_bot::bot::self_lock_cap`). */
export const ASK_AHEAD = 5;

export interface Level {
  name: string;
  pps: number;
  human: boolean;
}

/** `move_info.missed` (crates/bot/src/tbp.rs): what the bot let go on purpose. */
export interface Missed {
  what: "chance" | "finish" | "placement" | "skim";
  piece?: string;
  lines?: number;
  spin?: string;
  all_clear?: boolean;
  loss?: number;
}

/** What happened to one piece (for the tests and the round's summary). */
export interface PieceRecord {
  piece: number;
  intended: Cell[];
  cells?: Cell[];
  lockFrame?: number;
  plannedLock: number;
  /** "asked" (as the bot timed it), "hurried" (the same keys from now on, `KEY_FRAMES` apart), "at once" (all in one
   *  frame, taps for held shifts), "again" (asked again), "plain" (a plain drop). */
  how: "asked" | "hurried" | "at once" | "again" | "plain";
  /** Frames the first key was later than the bot asked (its answer came late). */
  late: number;
  keyFrames: number[];
  askedFrames: number[];
  time?: number;
  missed?: Missed;
  start?: any;
  /** The TBP inputs played, and per input the frames it started later than planned for (keys.ts `Plan.late`). */
  inputs?: Input[];
  inputLate?: number[];
}

export interface RoundHooks {
  onStart?(start: any): void;
  onPiece?(rec: PieceRecord): void;
}

export class RoundPlayer {
  records: PieceRecord[] = [];
  firstPlanFailures = 0;
  voided = 0;
  /** Locks without a plan (a piece that locked by itself, or one the bot gave no keys for). */
  unplanned = 0;
  errors: string[] = [];
  /** Why first plans failed (the first 50). */
  failures: string[] = [];
  /** Every lock on the live engine: frame, cells, and the board after it (tests compare it with the server's). */
  locks: { frame: number; cells: Cell[]; board: string[] }[] = [];
  #pieces = 0;
  #lastLock = 0;
  /** The frame from which the bot is asked about the piece in play (null: not worked out yet). */
  #askFrom: number | null = null;
  #phase: "wait" | "asking" | "playing" | "done" = "wait";
  #ask = 0;
  #answer: { id: number; pieces: number; reply: any; again: boolean } | null = null;
  #plan: (Plan & { pending: KeyEvent[]; rec: PieceRecord }) | null = null;
  #held = new Set<string>();
  #again = false;
  #reveals: Reveals;
  /** What the bot knows of the last open well (`well_left`, crates/bot/src/tbp.rs): the piece it answered last, before
   *  that piece and after it. Goes with every position, for a program started anew in mid-round. */
  #well = { piece: -1, before: false, after: false };
  #lastLockCells: Cell[] | null = null;
  #nextcount: number;

  constructor(
    private engine: any,
    private options: Record<string, any>,
    private level: Level,
    private bot: () => BotLink | null,
    private opponents: () => OpponentSource[],
    private senders: number[],
    private onBotLost: () => void,
    private hooks: RoundHooks = {},
    /** Sets the targeting for the move about to be played: a finishing blow is on; the game id of its target. */
    private aim: (kill: boolean, target?: number) => void = () => {}
  ) {
    this.#nextcount = options.display_next === false ? 0 : options.nextcount;
    this.#reveals = new Reveals(this.#nextcount);
    this.#reveals.update(engine);
    engine.events.on("falling.new", () => this.#reveals.update(engine)); // after a hold: `falling.lock` has a lock's
    engine.events.on("falling.lock.pre", () => {
      this.#lastLock = engine.frame;
      this.#lastLockCells = engine.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]);
      this.locks.push({ frame: engine.frame, cells: this.#lastLockCells!, board: [] });
    });
    engine.events.on("falling.lock", () => {
      const l = this.locks.at(-1);
      if (l) l.board = boardText(engine.board.state);
      this.#reveals.update(engine);
    });
  }

  get fpp() {
    return framesPerPiece(this.level.pps);
  }

  /** Stops playing (the round is over); held keys are left to the library, which ends the game. */
  finish() {
    this.#phase = "done";
    this.#plan = null;
  }

  /** The bot program was replaced: ask again for the piece in play. */
  botRestarted() {
    if (this.#phase === "asking") this.#phase = "wait";
  }

  tick(frame: number): { keys: KeyEvent[] } {
    if (this.#phase === "done") return { keys: [] };
    const e = this.engine;
    const keys: KeyEvent[] = [];
    if (e.stats.pieces !== this.#pieces) this.#locked(frame, keys);
    this.#reveals.update(e);
    if (this.#plan) {
      const want = this.#plan.expected.get(frame);
      if (want !== undefined && want !== pieceState(e)) {
        this.voided++;
        this.#release(frame, keys);
        this.#plan = null;
        this.#phase = "wait";
      } else {
        const now = this.#plan.pending.filter((k) => k.frame === frame);
        this.#plan.pending = this.#plan.pending.filter((k) => k.frame !== frame);
        for (const k of now) {
          if (k.type === "keydown") this.#held.add(k.data.key);
          else this.#held.delete(k.data.key);
        }
        keys.push(...now);
      }
    }
    if (this.#phase === "wait") {
      this.#askFrom ??= this.level.human ? this.#askFrame() : frame;
      if (frame >= this.#askFrom) this.#askBot(false);
    }
    if (this.#phase === "asking" && this.#answer) {
      const a = this.#answer;
      this.#answer = null;
      if (a.id === this.#ask) {
        if (a.pieces !== e.stats.pieces) this.#phase = "wait";
        else this.#use(a.reply, a.again, frame, keys);
      }
    }
    return { keys };
  }

  /** `ASK_AHEAD` frames before the level's floor, or before the piece locks where it hangs if that is earlier (a
   *  stack at the spawn, a room with a short lock delay). */
  #askFrame(): number {
    const floor = this.#lastLock + humanFloor(this.fpp);
    return Math.min(floor, locksAlone(this.engine, floor) ?? floor) - ASK_AHEAD;
  }

  #askBot(again: boolean) {
    const bot = this.bot();
    if (!bot) return;
    const start = buildStart(this.engine, {
      options: this.options,
      reveals: this.#reveals,
      opponents: this.opponents(),
      senders: this.senders,
      // DECISION: 0 in a two-player round, as the arena's own 1v1 observation gives (versus::Match counts only
      // targets that strategies set); with more players one enemy while any is alive (the library does not track
      // the `targeted` IGEs)
      targetedBy: this.senders.length < 2 ? 0 : Math.min(1, this.opponents().filter((o) => o.alive).length)
    });
    const id = ++this.#ask;
    const pieces = this.engine.stats.pieces;
    const before = pieces === this.#well.piece ? this.#well.before : this.#well.after;
    if (this.level.human) start.well_left = before;
    this.hooks.onStart?.(start);
    const seen = this.opponents().filter((o) => o.live).map((o) => o.gameid); // `start.opponents`, in its order
    this.#phase = "asking";
    this.#again = again;
    bot.suggest(start).then((reply) => {
      if (reply?.type === "error" && reply.reason === "exited") {
        if (id === this.#ask) this.onBotLost();
        return;
      }
      if (reply?.move_info) this.#well = { piece: pieces, before, after: !!reply.move_info.well_left };
      this.#answer = { id, pieces, reply: { ...reply, start, target: seen[reply.move_info?.target] }, again };
    });
  }

  #use(reply: any, again: boolean, frame: number, keys: KeyEvent[]) {
    const e = this.engine;
    if (reply.type !== "suggestion") {
      this.errors.push(`${reply.reason}: ${reply.detail}`);
      return this.#playPlain(frame, keys, null, reply.start);
    }
    const move = reply.moves?.[0];
    if (!move) return this.#playPlain(frame, keys, null, reply.start);
    const intended = locationCells(move.location);
    const inputs: Input[] = reply.move_info?.inputs ?? [];
    // a level without a human layer gives no time: it plays at its pace (`frames_per_piece`)
    const timeFrames = typeof reply.time === "number" ? Math.round(reply.time * 0.06) : this.fpp;
    const { frames: askedAt, late } = inputFrames(this.#lastLock, frame, inputs.length, timeFrames, reply.key_times);
    const rec: PieceRecord = {
      piece: e.stats.pieces,
      intended,
      plannedLock: 0,
      how: again ? "again" : "asked",
      late,
      keyFrames: [],
      askedFrames: askedAt,
      time: typeof reply.time === "number" ? timeFrames : undefined,
      missed: reply.move_info?.missed,
      start: reply.start,
      inputs
    };
    const attempts: [PieceRecord["how"], number[]][] = [
      ["asked", askedAt],
      ["hurried", inputs.map((_, i) => frame + i * KEY_FRAMES)],
      ["at once", inputs.map(() => frame)]
    ];
    for (const [how, at] of attempts) {
      const plan = planKeys(e, inputs, at, how === "at once");
      const why = typeof plan === "string" ? plan : checkPlan(e, plan, intended);
      if (why === null) {
        rec.how = again ? "again" : how;
        this.aim(!!reply.move_info?.kill, reply.target);
        return this.#follow(plan as Plan, rec, frame, keys);
      }
      if (how === "asked" && !again) {
        this.firstPlanFailures++;
        if (this.failures.length < 50) {
          this.failures.push(`${inputs.join(",")} late ${late} at ${frame - this.#lastLock}: ${why}`);
        }
      }
    }
    if (!again) return this.#askBot(true);
    this.#playPlain(frame, keys, intended, reply.start, reply.move_info?.missed);
  }

  #playPlain(frame: number, keys: KeyEvent[], intended: Cell[] | null, start?: any, missed?: Missed) {
    const e = this.engine;
    const target = intended ?? e.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]);
    const plans = plainDrops(e, target, e.misc.allowed.hardDrop !== false);
    if (plans.length === 0) {
      this.errors.push("no plain drop confirmed");
      this.#phase = "playing";
      return;
    }
    const plan = plans[0];
    const rec: PieceRecord = {
      inputs: plan.inputs,
      piece: e.stats.pieces,
      intended: plan.cells,
      plannedLock: 0,
      how: "plain",
      late: 0,
      keyFrames: [],
      askedFrames: [],
      missed,
      start
    };
    this.#follow(plan, rec, frame, keys);
  }

  #follow(plan: Plan, rec: PieceRecord, frame: number, keys: KeyEvent[]) {
    rec.plannedLock = plan.lockFrame;
    rec.inputLate = plan.late;
    rec.keyFrames = plan.keys.filter((k) => k.type === "keydown").map((k) => k.frame);
    this.#plan = { ...plan, pending: plan.keys.filter((k) => k.frame > frame), rec };
    const now = plan.keys.filter((k) => k.frame === frame);
    for (const k of now) {
      if (k.type === "keydown") this.#held.add(k.data.key);
      else this.#held.delete(k.data.key);
    }
    keys.push(...now);
    this.#phase = "playing";
  }

  #release(frame: number, keys: KeyEvent[]) {
    for (const key of this.#held) keys.push({ type: "keyup", frame, data: { key, subframe: 0 } });
    this.#held.clear();
  }

  #locked(frame: number, keys: KeyEvent[]) {
    const e = this.engine;
    this.#pieces = e.stats.pieces;
    // hard drop off: the soft drop that led to the lock is still down
    this.#release(frame, keys);
    if (this.#plan) {
      const rec = this.#plan.rec;
      rec.lockFrame = this.#lastLock;
      rec.cells = this.#lastLockCells ?? undefined;
      this.records.push(rec);
      this.hooks.onPiece?.(rec);
    } else {
      this.unplanned++;
    }
    this.#plan = null;
    this.#phase = "wait";
    this.#askFrom = null;
  }
}
