// Two places where the library's garbage differs from TETR.IO's. Both were found by the Rust replay of stand-in rounds
// (our engine replays recorded games of real players exactly, NOTES.md "Real-replay verification"); opponents would
// see another board than the bot.
//
// 1. The order in which waiting garbage enters the board. The library's queue takes garbage in the order it was
// confirmed: `tank` sorts the queue by confirm frame. TETR.IO takes the ready segments in the order they arrived, and
// the segments that are not ready wait behind them in their order. src: TETR.IO client TakeAllDamage, as
// crates/engine/src/garbage.rs `tank` (checked against recorded games there). The two orders differ when confirms
// come out of order, which the library itself causes: it holds a confirm back until the sender's replay reaches its
// frame (classes/game/self.ts `#defer`), and lets a later confirm through at once when the sender lags more than
// 200 frames. The holes would come in other columns.
//
// 2. The lines sent so far, which decide whether a clear of the opener phase cancels twice (pending >= sent). An
// attack may have several parts (a B2B surge, the clear, an all clear). The library offers them to its queue one by
// one and stops at the first that is not cancelled whole (engine/index.ts #lock), so the parts after it are sent but
// not counted. src: TETR.IO client FightLines / Offence count every part, as `fight` and `offence` in
// crates/engine/src/garbage.rs; the library itself takes the count from the server's `stats.garbage.sent` when it
// joins a running game (classes/game/index.ts).

/** Makes `GarbageQueue.tank` take ready garbage in arrival order (once per class). */
export function fixGarbageOrder(cls: { prototype: any }) {
  const proto = cls.prototype;
  if (proto.__arrivalOrder) return;
  const tank = proto.tank;
  proto.tank = function (this: any, frame: number, cap: number, hard: boolean) {
    // the library's own readiness test (`item.frame + speed > (hard ? frame : frame - 1)` means not ready)
    const limit = hard ? frame : frame - 1;
    const speed = this.options.garbage.speed;
    const ready = (g: { frame: number }) => g.frame + speed <= limit;
    const order: any[] = [...this.queue.filter(ready), ...this.queue.filter((g: any) => !ready(g))];
    order.sort = function () {
      return this; // keep this order: `tank` sorts by confirm frame first
    };
    this.queue = order;
    try {
      return tank.call(this, frame, cap, hard);
    } finally {
      this.queue = [...this.queue];
    }
  };
  proto.__arrivalOrder = true;
}

/** Makes an engine count every part of an attack as sent (once per class). */
export function fixSentCount(cls: { prototype: any }) {
  const proto = cls.prototype;
  if (proto.__countsSent) return;
  const tick = proto.tick;
  proto.tick = function (this: any, frames: any[]) {
    const res = tick.call(this, frames);
    this.garbageQueue.sent = this.stats.garbage.sent; // the sum of all parts
    return res;
  };
  proto.__countsSent = true;
}
