// One round on the bot's own board. The library calls `tick` once per frame (classes/game/self.ts) and waits for it,
// so it never waits for the bot: the bot's answer arrives between frames and is used at the next one.
//
// Per piece: after the lock the bot is asked once the observation floor has passed (`tb_bot::human_floor`, as the
// arena's Driver::due does for levels with a human layer; at once otherwise), with a fresh `start` (observe.ts);
// its keys are planned for the times it gives (keys.ts) and played on a copy first. If that copy does not end in the
// suggested cells, the same keys are tried pulled forward to now, then the bot is asked again from where the piece
// is (`current`), then the nearest plain drop the copy confirms is played. Keys are handed to the library one frame
// at a time, and every frame the live piece is compared with the plan's copy: a piece that left the plan (garbage,
// a lock by lock delay) voids it, held keys are released and the bot is asked again.
import type { BotLink } from "./bot";
import type { Cell } from "./pieces";
import { boardText, locationCells } from "./pieces";
import type { Input, KeyEvent, Plan } from "./keys";
import { checkPlan, inputFrames, pieceState, planKeys, plainDrops } from "./keys";
import { buildStart, Reveals, type OpponentSource } from "./observe";

/** `tb_bot::driver::frames_per_piece`. */
export const framesPerPiece = (pps: number) => Math.max(1, Math.ceil((60 / Math.max(pps, 0.01)) * (1 - 1e-6)));
/** `tb_bot::driver::human_floor`. */
export const humanFloor = (fpp: number) => Math.max(1, Math.ceil((2 * fpp) / 5));

export interface Level {
  name: string;
  pps: number;
  human: boolean;
}

export interface Missed {
  what: "chance" | "finish" | "placement";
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
  /** "asked" (as the bot timed it), "forward" (pulled forward), "again" (asked again), "plain" (plain drop). */
  how: "asked" | "forward" | "again" | "plain";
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
  #phase: "wait" | "asking" | "playing" | "done" = "wait";
  #ask = 0;
  #answer: { id: number; pieces: number; reply: any; again: boolean } | null = null;
  #plan: (Plan & { pending: KeyEvent[]; rec: PieceRecord }) | null = null;
  #held = new Set<string>();
  #again = false;
  #reveals: Reveals;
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
    private hooks: RoundHooks = {}
  ) {
    this.#nextcount = options.display_next === false ? 0 : options.nextcount;
    this.#reveals = new Reveals(this.#nextcount);
    this.#reveals.update(engine);
    engine.events.on("falling.lock.pre", () => {
      this.#lastLock = engine.frame;
      this.#lastLockCells = engine.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]);
      this.locks.push({ frame: engine.frame, cells: this.#lastLockCells!, board: [] });
    });
    engine.events.on("falling.lock", () => {
      const l = this.locks.at(-1);
      if (l) l.board = boardText(engine.board.state);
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
    if (e.stats.pieces !== this.#pieces) this.#locked();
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
    if (this.#phase === "wait" && frame >= this.#lastLock + (this.level.human ? humanFloor(this.fpp) : 0)) {
      this.#askBot(false);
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
    this.hooks.onStart?.(start);
    const id = ++this.#ask;
    const pieces = this.engine.stats.pieces;
    this.#phase = "asking";
    this.#again = again;
    bot.suggest(start).then((reply) => {
      if (reply?.type === "error" && reply.reason === "exited") {
        if (id === this.#ask) this.onBotLost();
        return;
      }
      this.#answer = { id, pieces, reply: { ...reply, start }, again };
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
    let plan = planKeys(e, inputs, askedAt);
    let ok = typeof plan !== "string" && checkPlan(e, plan, intended) === null;
    if (!ok && !again) {
      this.firstPlanFailures++;
      if (this.failures.length < 50) {
        const why = typeof plan === "string" ? plan : checkPlan(e, plan, intended);
        this.failures.push(`${inputs.join(",")} late ${late} at ${frame - this.#lastLock}: ${why}`);
      }
    }
    if (!ok) {
      plan = planKeys(e, inputs, inputs.map(() => frame));
      ok = typeof plan !== "string" && checkPlan(e, plan, intended) === null;
      rec.how = again ? "again" : "forward";
    }
    if (!ok) {
      if (!again) return this.#askBot(true);
      return this.#playPlain(frame, keys, intended, reply.start, reply.move_info?.missed);
    }
    this.#follow(plan as Plan, rec, frame, keys);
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

  #locked() {
    const e = this.engine;
    this.#pieces = e.stats.pieces;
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
  }
}
