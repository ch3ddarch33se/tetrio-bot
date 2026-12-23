// The order in which waiting garbage enters the board.
//
// The library's queue takes garbage in the order it was confirmed: `tank` sorts the queue by confirm frame. TETR.IO
// takes the ready segments in the order they arrived, and the segments that are not ready wait behind them in their
// order. src: TETR.IO client TakeAllDamage, as crates/engine/src/garbage.rs `tank` (checked against recorded
// games there). The two orders differ when confirms come out of order, which the library itself causes: it holds
// a confirm back until the sender's replay reaches its frame (classes/game/self.ts `#defer`), and lets a later
// confirm through at once when the sender lags more than 200 frames. Found by the Rust replay of stand-in rounds:
// holes in other columns than TETR.IO's engine puts them, so opponents would see another board than the bot.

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
