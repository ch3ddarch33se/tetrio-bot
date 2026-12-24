// What the connector lets the client library reach, and how often it may reconnect. The library opens its sockets
// with the global `WebSocket` and reconnects by itself (classes/ribbon/index.ts: on every close, after 5 + 100 × n
// ms, up to 20 times). The guard below replaces the global so that only tetr.io hosts are reached and so that a lost
// connection, or a first one that fails, is tried again at most three times, the k-th try no sooner than 2, 6, 14 s
// (× `pause`) after the connection was lost; then the connector stops (`onGiveUp`). A try that a library time-out
// cancels before it was made does not count; a socket that opens ends the outage.

export const ALLOWED_HOST = /^([a-z0-9-]+\.)*tetr\.io$/;

export function allowedUrl(url: string): boolean {
  try {
    const u = new URL(url);
    return ["https:", "wss:"].includes(u.protocol) && ALLOWED_HOST.test(u.hostname);
  } catch {
    return false;
  }
}

/** A `fetch` that refuses every host but tetr.io's, and everything once `closed()` (the library keeps retrying for a
 *  while after it was shut down: classes/ribbon/index.ts #connect asks for the ribbon endpoint each time). */
export function guardFetch(inner: typeof fetch, closed: () => boolean = () => false): typeof fetch {
  const f = (input: any, init?: any) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    if (!allowedUrl(url)) return Promise.reject(new Error(`blocked: ${new URL(url).hostname} is not a tetr.io host`));
    if (closed()) return Promise.reject(new Error("blocked: the connector has stopped"));
    return inner(input, init);
  };
  return f as typeof fetch;
}

export const RECONNECTS = 3;
export const GAVE_UP = `the connection was lost and ${RECONNECTS} tries to reconnect failed`;

/** A `WebSocket` class for the library: tetr.io hosts only, at most `RECONNECTS` tries per lost connection. */
export function guardSocket(Inner: any, onGiveUp: (why: string) => void, pause = 1000): any {
  const live = new Set<any>();
  let first = true;
  let lostAt: number | null = null;
  let tries = 0;
  let gaveUp = false;
  const deadline = (k: number) => (lostAt ?? 0) + pause * (2 ** (k + 1) - 2);
  return class Guarded {
    /** Closes every socket still open (after the library's own shutdown) and allows no new one. */
    static closeAll() {
      gaveUp = true;
      for (const g of [...live]) g.close(1000);
    }
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = 0;
    binaryType = "arraybuffer";
    onopen: ((e: any) => void) | null = null;
    onmessage: ((e: any) => void) | null = null;
    onerror: ((e: any) => void) | null = null;
    onclose: ((e: any) => void) | null = null;
    #ws: any = null;
    #timer: any = null;

    constructor(url: string, protocols?: any) {
      if (!allowedUrl(url)) throw new Error(`blocked: ${url.split("/")[2]} is not a tetr.io host`);
      if (gaveUp) throw new Error("the connector stopped reconnecting");
      if (first) {
        first = false;
        this.#open(url, protocols, 0);
        return;
      }
      lostAt ??= Date.now();
      if (tries >= RECONNECTS) {
        gaveUp = true;
        queueMicrotask(() => onGiveUp(GAVE_UP));
        throw new Error("too many reconnects");
      }
      this.#open(url, protocols, Math.max(0, deadline(tries + 1) - Date.now()), true);
    }

    #open(url: string, protocols: any, wait: number, retry = false) {
      const go = () => {
        this.#timer = null;
        if (gaveUp) return; // the connector stopped while this try was waiting
        if (retry) tries++;
        const ws = protocols === undefined ? new Inner(url) : new Inner(url, protocols);
        this.#ws = ws;
        live.add(this);
        ws.binaryType = this.binaryType;
        ws.onopen = (e: any) => {
          lostAt = null;
          tries = 0;
          this.readyState = 1;
          this.onopen?.(e);
        };
        ws.onmessage = (e: any) => this.onmessage?.(e);
        ws.onerror = (e: any) => this.onerror?.(e);
        ws.onclose = (e: any) => {
          live.delete(this);
          this.readyState = 3;
          lostAt ??= Date.now();
          this.onclose?.(e);
        };
      };
      if (wait > 0) this.#timer = setTimeout(go, wait);
      else go();
    }

    send(data: any) {
      if (this.readyState === 1) this.#ws.send(data);
    }

    close(code?: number, reason?: string) {
      if (this.#timer) {
        // a try that was not made yet: nothing to close, and it does not count
        clearTimeout(this.#timer);
        this.#timer = null;
        this.readyState = 3;
        return;
      }
      this.readyState = this.#ws ? 2 : 3;
      this.#ws?.close(code, reason);
    }
  };
}
