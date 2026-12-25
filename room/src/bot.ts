// The bot: the project's `tbp` program over stdio (one JSON message per line; protocol in crates/bot/src/tbp.rs).
import { existsSync } from "node:fs";
import { join } from "node:path";

export interface BotLink {
  /** Sends `rules`; the answer (`ready` or `error`). */
  rules(msg: object): Promise<any>;
  /** Sends `start` and `suggest`; the answer to `suggest` (or the error that refused the `start`). */
  suggest(start: object): Promise<any>;
  /** Ends the game in the bot's session (if one is in progress). */
  stop(): void;
  close(): void;
  /** Resolves when the program ends, by itself or stopped because it hung (`ANSWER_LIMIT`). */
  readonly exited: Promise<void>;
  readonly pid: number;
}

/** A program that has not answered after this long hangs (ms): it is stopped, and its requests answer as if it had
 *  ended by itself. A move takes a few ms to some hundred. */
export const ANSWER_LIMIT = 3000;
/** The same for its first message: the system may check a new program before it runs. */
const START_LIMIT = 15_000;

/** The `tbp` binary of the project, built when missing (cargo fetches the few crates of Cargo.lock if need be). */
export async function tbpBinary(root: string, log: (line: string) => void): Promise<string> {
  const bin = join(root, "target", "release", "tbp");
  if (existsSync(bin)) return bin;
  if (!Bun.which("cargo", { PATH: process.env.PATH ?? "" })) {
    throw new Error("The bot has to be built once, which needs Rust: install it (https://rustup.rs) and start again.");
  }
  log("Building the bot (cargo build --release --bin tbp), once...");
  const p = Bun.spawn(["cargo", "build", "--release", "-p", "tb-cli", "--bin", "tbp"], {
    cwd: root,
    stdout: "ignore",
    stderr: "inherit"
  });
  if ((await p.exited) !== 0 || !existsSync(bin)) throw new Error("Could not build the bot (see the cargo output).");
  return bin;
}

/** Starts `cmd` (the tbp program and its arguments) in `root` and waits for its `info` message. */
export async function startTbp(cmd: string[], root: string): Promise<BotLink> {
  const proc = Bun.spawn(cmd, { cwd: root, stdin: "pipe", stdout: "pipe", stderr: "pipe" });
  const waiting: ((line: any) => void)[] = [];
  const early: any[] = [];
  let swallow = 0;
  let inGame = false;
  let closed = false;
  const deliver = (msg: any) => {
    if (swallow > 0) {
      swallow--;
      return;
    }
    const w = waiting.shift();
    if (w) w(msg);
    else early.push(msg);
  };
  const exited = (async () => {
    const reader = proc.stdout.getReader();
    const decoder = new TextDecoder();
    let buf = "";
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let nl: number;
      while ((nl = buf.indexOf("\n")) >= 0) {
        const line = buf.slice(0, nl).trim();
        buf = buf.slice(nl + 1);
        if (!line) continue;
        try {
          deliver(JSON.parse(line));
        } catch {
          deliver({ type: "error", reason: "bad_output", detail: "the bot wrote a line that is not JSON" });
        }
      }
    }
    await proc.exited;
    closed = true;
    for (const w of waiting.splice(0)) w({ type: "error", reason: "exited", detail: "the bot program ended" });
  })();
  const next = (limit = ANSWER_LIMIT) =>
    new Promise<any>((resolve) => {
      if (closed) return resolve({ type: "error", reason: "exited", detail: "the bot program ended" });
      if (early.length) return resolve(early.shift());
      let timer = setTimeout(() => {
        // after a sleep of the computer the answer may be waiting to be read: one more turn
        timer = setTimeout(() => proc.kill("SIGKILL"), 100);
      }, limit);
      waiting.push((msg) => (clearTimeout(timer), resolve(msg)));
    });
  const write = (msg: object) => {
    if (closed) return;
    try {
      proc.stdin.write(JSON.stringify(msg) + "\n");
      proc.stdin.flush();
    } catch {
      /* the program ended; `exited` reports it */
    }
  };
  const info = await next(START_LIMIT);
  if (info?.type !== "info") {
    proc.kill();
    throw new Error(
      "The bot program did not start (no info message). If the Rust code is newer than target/release/tbp, " +
        "build it again: cargo build --release"
    );
  }
  // One request at a time: each waits for the reply to the one before, so `inGame` (a `start` was accepted and no
  // `stop` followed) is exact when `rules` or `stop` decide whether to send `stop` (an unneeded `stop` would be
  // answered with an error that no request expects).
  let chain: Promise<unknown> = Promise.resolve();
  const serial = <T>(f: () => Promise<T>): Promise<T> => {
    const p = chain.then(f, f);
    chain = p.catch(() => {});
    return p;
  };
  const link: BotLink = {
    rules(msg) {
      return serial(async () => {
        if (inGame) write({ type: "stop" });
        inGame = false;
        write({ type: "rules", ...msg });
        return next();
      });
    },
    suggest(start) {
      return serial(async () => {
        write(start);
        write({ type: "suggest" });
        const r = await next();
        // a refused `start` is answered with an error, and the `suggest` after it with one more message
        if (r?.type === "error" && r.reason !== "exited") {
          if (early.length) early.shift();
          else swallow++;
        } else if (r?.type === "suggestion") inGame = true;
        return r;
      });
    },
    stop() {
      void serial(async () => {
        if (inGame) write({ type: "stop" });
        inGame = false;
      });
    },
    close() {
      closed = true;
      proc.kill("SIGKILL"); // it has nothing to save, and one that hangs would outlive this program
    },
    exited,
    pid: proc.pid
  };
  return link;
}
