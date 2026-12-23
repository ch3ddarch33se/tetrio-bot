// The engine's WebAssembly module behind one JSON call (crates/wasm, ABI in its lib.rs docs). Shared by the page
// and the bot workers: `const engine = await load(); engine.call({op: "info"})`.

const encoder = new TextEncoder();
const decoder = new TextDecoder();
const imports = { env: { now: () => performance.now() } };

/** Loads `tb.wasm` (default: next to this module's directory). */
export async function load(url = new URL('../tb.wasm', import.meta.url)) {
  let loaded;
  try {
    loaded = await WebAssembly.instantiateStreaming(fetch(url), imports);
  } catch {
    // instantiateStreaming needs the application/wasm type (Safari is strict): compile from the bytes instead.
    const res = await fetch(url);
    if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
    loaded = await WebAssembly.instantiate(await res.arrayBuffer(), imports);
  }
  const spare = await WebAssembly.instantiate(loaded.module, imports);
  return new Engine(loaded.module, loaded.instance, spare);
}

export class Engine {
  #module;
  #exports;
  #panicBuf;
  #spare;
  /** The last successful `bot_config` request (JSON text): replayed on the instance that replaces a trapped one. */
  #config = null;

  constructor(module, instance, spare) {
    this.#module = module;
    this.#spare = spare;
    this.#use(instance);
  }

  #use(instance) {
    this.#exports = instance.exports;
    this.#panicBuf = instance.exports.last_panic();
  }

  /** Request object → response object. */
  call(request) {
    return JSON.parse(this.callJson(JSON.stringify(request)));
  }

  /** Request JSON text → response JSON text, as the module wrote it. */
  callJson(text) {
    const out = this.#call(text);
    if (text.includes('"bot_config"') && out.startsWith('{"ok":true') && JSON.parse(text).op === 'bot_config') {
      this.#config = text;
    }
    return out;
  }

  #call(text) {
    const x = this.#exports;
    const bytes = encoder.encode(text);
    let out;
    try {
      const ptr = x.alloc(bytes.length);
      new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
      out = x.call(ptr, bytes.length);
      x.dealloc(ptr, bytes.length);
    } catch (e) {
      if (!(e instanceof WebAssembly.RuntimeError)) throw e;
      return JSON.stringify({ ok: false, error: this.#recover(e) });
    }
    const len = new DataView(x.memory.buffer).getUint32(out, true);
    const json = decoder.decode(new Uint8Array(x.memory.buffer, out + 4, len));
    x.dealloc(out, 4 + len);
    return json;
  }

  // A Rust panic aborts, i.e. traps. The trapped instance is never called again: the message the panic hook left
  // in its static buffer is read straight from memory, and a fresh instance (empty world) takes over.
  #recover(e) {
    const mem = this.#exports.memory.buffer;
    const len = new DataView(mem).getUint32(this.#panicBuf, true);
    const error = len
      ? `panic: ${decoder.decode(new Uint8Array(mem, this.#panicBuf + 4, len))}`
      : `wasm trap: ${e.message}`;
    this.#use(this.#spare ?? new WebAssembly.Instance(this.#module, imports));
    this.#spare = null;
    if (this.#config) this.#call(this.#config);
    WebAssembly.instantiate(this.#module, imports).then(
      (i) => { this.#spare ??= i; },
      () => {},
    );
    return error;
  }
}
