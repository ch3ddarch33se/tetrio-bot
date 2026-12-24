// `bun start -- --room ABCD --level b` or `bun start -- --host`: see room/README.md.
import { createInterface } from "node:readline";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { checkBotAccount, DEFAULT_TOKEN_FILE, hideTokens, readToken, StopError } from "./account";
import { startTbp, tbpBinary } from "./bot";
import { optimizerOn } from "./compiler";
import { libraryMissing } from "./library";
import { guardFetch, guardSocket } from "./net";
import type { Connector } from "./room"; // the type only: room.ts loads the client library, `launch` loads room.ts

const USAGE = `Usage: bun start -- (--room <code> | --host) [--level <level>] [--owner <name>] [--token-file <file>]
  --room <code>      join this custom room (its code, or its link https://tetr.io/#CODE)
  --host             create a private room and print its code
  --level <level>    d, c, b, a, s, ss, u, x or any level of profile.json (default b)
  --owner <name>     accept commands from this player's room chat ("!level c")
  --token-file <f>   the bot account's token (default ${DEFAULT_TOKEN_FILE})`;

/** Printed instead of starting when bun was started without the switch (compiler.ts). */
const NEEDS_START =
  'Start the bot in the folder room with "bun start -- --room ABCD --level b": ' +
  "that turns off a part of bun that can make rare mistakes.";

export interface Args {
  room?: string;
  host: boolean;
  level: string;
  owner?: string;
  tokenFile: string;
}

export function parseArgs(argv: string[]): Args | string {
  if (argv.some((v) => /^--token(=|$)/.test(v) || hideTokens(v) !== v)) {
    return (
      'The token is never given on the command line: put it in the token file (room/README.md, "The token"). If you ' +
      "typed it just now, delete that line from your terminal's history."
    );
  }
  const a: Args = { host: false, level: "b", tokenFile: DEFAULT_TOKEN_FILE };
  for (let i = 0; i < argv.length; i++) {
    const flag = argv[i];
    const value = () => {
      const v = argv[++i];
      if (v === undefined || v.startsWith("--")) throw new Error(`${flag} needs a value`);
      return v;
    };
    try {
      switch (flag) {
        case "--room": {
          const v = value();
          a.room = /^(?:(?:https?:\/\/)?tetr\.io\/)?#?([a-z0-9]{1,16})$/i.exec(v)?.[1];
          if (!a.room) return `Not a room code or room link: ${v}`;
          break;
        }
        case "--host":
          a.host = true;
          break;
        case "--level":
          a.level = value();
          break;
        case "--owner":
          a.owner = value();
          break;
        case "--token-file":
          a.tokenFile = value();
          break;
        case "-h":
        case "--help":
          return USAGE;
        default:
          return `Unknown option ${flag}.\n${USAGE}`;
      }
    } catch (e: any) {
      return e.message;
    }
  }
  if (!a.room === !a.host) return `Give --room <code> or --host.\n${USAGE}`;
  return a;
}

export interface RunDeps {
  root: string;
  out: (line: string) => void;
  /** The bot program's command; built when missing (by default). */
  botCommand?: string[];
  /** Pause unit of the reconnect guard (ms). */
  reconnectPause?: number;
  chatGap?: number;
  /** Is given the connector before it connects. */
  created?: (c: Connector) => void;
}

/** Checks the token and the account, then signs in and enters the room. Null when it stopped before connecting. */
export async function launch(args: Args, deps: RunDeps): Promise<Connector | null> {
  const { root } = deps;
  const out = (line: string) => deps.out(hideTokens(line));
  // in an object, not a variable: a function made before a wait may miss what is assigned after it (NOTES.md §5b)
  const run: { connector?: Connector } = {};
  let closed = false;
  globalThis.fetch = guardFetch(globalThis.fetch, () => closed);
  const Guarded = guardSocket(
    globalThis.WebSocket,
    (why) => void run.connector?.stop(1, `Stopping: ${why}.`),
    deps.reconnectPause
  );
  globalThis.WebSocket = Guarded;
  try {
    const { Connector, levelTable, resolveLevel } = await import("./room");
    if (!resolveLevel(args.level, levelTable(root))) {
      throw new StopError(`Unknown level "${args.level}". Levels: ${Object.keys(levelTable(root)).join(", ")}.`);
    }
    const { token, id } = readToken(args.tokenFile, root);
    const { username } = await checkBotAccount(id);
    out(`TETR.IO confirms ${username} as a bot account.`);
    const cmd = deps.botCommand ?? [await tbpBinary(root, out)];
    run.connector = new Connector({
      token,
      userId: id,
      room: args.room,
      host: args.host,
      level: args.level,
      owner: args.owner,
      root,
      startBot: () => startTbp(cmd, root),
      out,
      chatGap: deps.chatGap,
      closeSockets: () => {
        closed = true;
        Guarded.closeAll();
      }
    });
    deps.created?.(run.connector);
    await run.connector.connect();
    return run.connector;
  } catch (e: any) {
    // a library error may quote a request: only its first line is shown
    out(e instanceof StopError ? e.message : `Stopped: ${String(e?.message ?? e).split("\n")[0]}`);
    await run.connector?.stop(1);
    return null;
  }
}

async function main(): Promise<number> {
  const why = optimizerOn(NEEDS_START);
  if (why) {
    console.log(why);
    return 2;
  }
  const args = parseArgs(process.argv.slice(2));
  const out = (line: string) => console.log(hideTokens(line));
  if (typeof args === "string") {
    out(args);
    return 2;
  }
  const room = resolve(dirname(fileURLToPath(import.meta.url)), "..");
  const missing = libraryMissing(room);
  if (missing) {
    out(missing);
    return 2;
  }
  let end!: (code: number) => void;
  const ended = new Promise<number>((r) => (end = r));
  const leaveOn = (c: Connector, signal: string, why: string) =>
    process.on(signal, () => void c.stop(0, `${why}: leaving the room.`));
  const created = (c: Connector) => {
    // from here on, and not only when `launch` has returned: a signal may come while the bot enters the room
    leaveOn(c, "SIGINT", "Ctrl-C");
    leaveOn(c, "SIGTERM", "Stopped");
    leaveOn(c, "SIGHUP", "The terminal was closed");
    void c.finished.then(end);
  };
  const c = await Promise.race([launch(args, { root: resolve(room, ".."), out, created }), ended]);
  if (c === null) return 1;
  if (typeof c === "number") return c;
  const rl = createInterface({ input: process.stdin });
  rl.on("line", (line) => {
    if (line.trim()) void c.command(line, "terminal").then((reply) => reply && out(reply));
  });
  const code = await c.finished;
  rl.close();
  return code;
}

if (import.meta.main) process.exit(await main());
