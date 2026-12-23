// Keyboard → engine KeyEvents (NOTES.md §5). Binds map KeyboardEvent.code to engine keys (controls.keys); a key
// is down while any of its codes is held. Auto-repeat is ignored (DAS / ARR are the engine's job). Events carry the
// performance.now() time they happened at; the game loop turns them into per-frame subframes.

const MAX_SUBFRAME = 0.999999;
const SHIFT_KEYS = new Set(['moveLeft', 'moveRight']);

export class Input {
  /** 'off' (nothing is captured), 'hold' (countdown: track held keys only) or 'play' (queue events). */
  mode = 'off';
  #binds = new Map(); // code → key
  #held = new Map(); // key → Set of codes
  #queue = []; // {key, down, t, hoisted}

  /** `keys`: controls.keys ({key: [code, …]}). Releases everything held. */
  setBinds(keys) {
    this.releaseAll(performance.now());
    this.#binds.clear();
    for (const [key, codes] of Object.entries(keys)) for (const code of codes) this.#binds.set(code, key);
  }

  /** A key went down / up at time `t`. True if the code is bound and captured now (the caller prevents the
   *  browser's default action). */
  key(code, down, t) {
    const key = this.#binds.get(code);
    if (key === undefined || this.mode === 'off') return false;
    let codes = this.#held.get(key);
    if (!codes) this.#held.set(key, (codes = new Set()));
    if (down) {
      if (codes.has(code)) return true; // auto-repeat
      codes.add(code);
      if (codes.size === 1 && this.mode === 'play') this.#queue.push({ key, down: true, t, hoisted: false });
    } else {
      if (!codes.delete(code)) return true;
      if (codes.size === 0 && this.mode === 'play') this.#queue.push({ key, down: false, t, hoisted: false });
    }
    return true;
  }

  /** Releases every held key at time `t` (blur, pause). */
  releaseAll(t) {
    for (const [key, codes] of this.#held) {
      if (codes.size && this.mode === 'play') this.#queue.push({ key, down: false, t, hoisted: false });
      codes.clear();
    }
  }

  /** Play starts at `t`: the keys held during the countdown go down now (shifts begin DAS-charged). */
  hoist(t) {
    this.mode = 'play';
    for (const [key, codes] of this.#held) {
      if (codes.size) this.#queue.push({ key, down: true, t, hoisted: SHIFT_KEYS.has(key) });
    }
  }

  /** Forgets everything (new match). */
  reset() {
    this.mode = 'off';
    this.#queue.length = 0;
    for (const codes of this.#held.values()) codes.clear();
  }

  /** The KeyEvents of the frame [start, start + len): every queued event before its end, with
   *  subframe = (t − start) / len clamped to [0, 1) (late events, e.g. after a pause, land at 0). */
  drain(start, len) {
    const end = start + len;
    let n = 0;
    while (n < this.#queue.length && this.#queue[n].t < end) n++;
    if (n === 0) return null;
    const out = new Array(n);
    for (let i = 0; i < n; i++) {
      const e = this.#queue[i];
      const subframe = Math.min(MAX_SUBFRAME, Math.max(0, (e.t - start) / len));
      out[i] = e.hoisted ? { key: e.key, down: e.down, subframe, hoisted: true } : { key: e.key, down: e.down, subframe };
    }
    this.#queue.splice(0, n);
    return out;
  }
}
