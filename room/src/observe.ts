// The TBP `start` of the piece in play, built from what a player of the room sees: the board, the hold, the falling
// piece and as many previews as the room shows (`nextcount`), the garbage meter, the counters on screen, and the
// opponents' boards. The library's engine knows the rest of the queue: it is never read beyond `nextcount`. The bag
// state is what a player who watched every preview since the start can tell (`Reveals`). Field by field the
// reference is `observe` in crates/wasm/src/bots.rs (tests: test/observe.test.ts).
import { fallingCells, fallingLocation, pieceLetter, tbpBoard } from "./pieces";

/** `sim::NEVER` (crates/bot/src/sim.rs): a garbage segment still in flight has no ready frame yet. */
export const NEVER = 4294967295;
const BAG7 = ["Z", "L", "O", "S", "I", "J", "T"];

/** Every piece a player has seen in this game, in the order they were dealt: the first falling piece, then each
 *  preview as it came into view, or without previews each falling piece as it appears. */
export class Reveals {
  seen: string[] = [];

  constructor(private nextcount: number) {}

  /** Pieces dealt from the queue so far: one per lock, the first piece, and one more once something was held. */
  static dealt(engine: any): number {
    return engine.stats.pieces + 1 + (engine.held ? 1 : 0);
  }

  /** Records the pieces now in view. Once a frame, and at every new falling piece: two may appear in one frame. */
  update(engine: any) {
    const visible = [engine.falling.symbol, ...engine.queue.slice(0, this.nextcount)].map(pieceLetter);
    if (this.seen.length === 0) {
      // the first piece of the game is in play (or was held), the previews follow
      this.seen = engine.held ? [pieceLetter(engine.held), ...visible] : visible;
      return;
    }
    const total = Reveals.dealt(engine) + this.nextcount;
    for (let n = this.seen.length; n < total; n++) this.seen.push(visible[visible.length - (total - n)]);
  }

  /** TBP `randomizer` for a 7-bag: the pieces of the current bag still to come after the last preview. */
  sevenBag(): { type: "seven_bag"; bag_state: string[] } {
    const inBag = this.seen.length % 7;
    const current = this.seen.slice(this.seen.length - inBag);
    return { type: "seven_bag", bag_state: BAG7.filter((p) => !current.includes(p)) };
  }
}

export interface OpponentSource {
  gameid: number;
  engine: any;
  /** Spectated and live. */
  live: boolean;
  alive: boolean;
}

/** One opponent as TBP's `opponents` item. */
function opponentView(o: OpponentSource, nextcount: number): any {
  const e = o.engine;
  const b2b = e.stats.b2b;
  return {
    board: tbpBoard(e.board.state).rows,
    hold: e.held ? pieceLetter(e.held) : null,
    queue: [e.falling.symbol, ...e.queue.slice(0, nextcount)].map(pieceLetter),
    combo: Math.max(0, e.stats.combo + 1),
    back_to_back: b2b >= 0,
    b2b,
    pending: e.garbageQueue.queue.reduce((n: number, g: any) => n + g.amount, 0),
    alive: o.alive,
    targets_me: true,
    pps: e.frame > 0 ? Math.round((e.stats.pieces / (e.frame / 60)) * 1000) / 1000 : 0
  };
}

export interface StartContext {
  options: Record<string, any>;
  reveals: Reveals;
  opponents: OpponentSource[];
  /** Senders in a stable order (TBP `sender` is an index). */
  senders: number[];
  targetedBy: number;
}

/** The TBP `start` message for the piece in play. */
export function buildStart(engine: any, ctx: StartContext): any {
  const o = ctx.options;
  const nextcount = o.display_next === false ? 0 : o.nextcount;
  const speed = o.garbagespeed;
  const incoming = engine.garbageQueue.queue.map((g: any) => {
    // confirmed: its travel started at `frame` and ends `garbagespeed` frames later (library GarbageQueue.tank:
    // `item.frame + speed > frame` holds it back); unconfirmed: still in flight
    const ready = g.confirmed ? g.frame + speed : NEVER;
    return {
      amount: g.amount,
      ready_frame: ready,
      sender: Math.max(0, ctx.senders.indexOf(g.gameid)),
      hit_frame: g.confirmed ? ready : null
    };
  });
  const b2b = engine.stats.b2b;
  // the falling piece, lowered over the full rows left out below it (as the arena's `observe`)
  const board = tbpBoard(engine.board.state);
  const current = fallingLocation(engine);
  const low = Math.min(...fallingCells(engine).map(([, y]) => y));
  current.y -= board.removed.filter((r) => r < low).length;
  const start: any = {
    type: "start",
    hold: engine.held ? pieceLetter(engine.held) : null,
    queue: [engine.falling.symbol, ...engine.queue.slice(0, nextcount)].map(pieceLetter),
    combo: Math.max(0, engine.stats.combo + 1),
    back_to_back: b2b >= 0,
    board: board.rows,
    frame: engine.frame,
    pieces: engine.stats.pieces,
    b2b,
    sent_total: engine.stats.garbage.sent,
    multiplier: engine.dynamic.garbageMultiplier.get(),
    garbage_cap: Math.floor(engine.dynamic.garbageCap.get()),
    targeted_by: ctx.targetedBy,
    can_hold: o.display_hold !== false && !engine.holdLocked,
    incoming,
    last_cleared: !!engine.lastWasClear,
    twenty_g: engine.dynamic.gravity.get() >= engine.board.height && !!engine.misc.movement.may20G,
    current,
    opponents: ctx.opponents.filter((p) => p.live).map((p) => opponentView(p, nextcount))
  };
  if (o.bagtype === "7-bag") start.randomizer = ctx.reveals.sevenBag();
  return start;
}
