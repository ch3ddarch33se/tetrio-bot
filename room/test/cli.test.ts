// `bun start` as a child process against the stand-in (test/child.ts): terminal commands, the ways to end it, and what
// it does before it loads the client library: the safeguard against a fault of bun's optimizing compiler
// (src/compiler.ts), a missing library (src/library.ts), a token on the command line.
import "./compiler";
import { afterAll, expect, test } from "bun:test";
import { chmodSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { optimizerOn } from "../src/compiler";
import { makeAccount } from "./server";

const TMP = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-cli-"));
afterAll(() => rmSync(TMP, { recursive: true, force: true }));
const ROOM = resolve(import.meta.dir, "..");
/** What a child gets of the environment: not the switch these tests run with. */
const ENV = { PATH: process.env.PATH ?? "", HOME: process.env.HOME ?? "" };

interface ChildOptions {
  role?: string;
  start?: string[];
  /** The child gets a terminal of its own (`Bun.spawn`) instead of pipes. */
  terminal?: object;
  env?: Record<string, string>;
}

function child(
  extra: string[],
  { role = "bot", start = ["bun", "start", "--"], terminal, env }: ChildOptions = {}
) {
  const a = makeAccount("standin-bot", role);
  const tokenFile = join(TMP, `token-${role}`);
  writeFileSync(tokenFile, a.token);
  chmodSync(tokenFile, 0o600);
  const log = join(TMP, `log-${role}-${Date.now()}.json`);
  const p = Bun.spawn([...start, "--room", "ABCD", "--token-file", tokenFile, ...extra], {
    cwd: ROOM,
    ...((terminal ? { terminal } : { stdin: "pipe", stdout: "pipe", stderr: "pipe" }) as any),
    env: {
      ...ENV,
      CARGO_NET_OFFLINE: "true",
      BUN_OPTIONS: "--preload=./test/child.ts", // reaches the program through `bun start` too
      STANDIN_ROLE: role,
      STANDIN_LOG: log,
      ...env
    }
  });
  let text = "";
  const reader = (async () => {
    const dec = new TextDecoder();
    for await (const chunk of (p.stdout as any) ?? []) text += dec.decode(chunk);
  })();
  const waitFor = async (s: string, ms = 20_000) => {
    const t0 = Date.now();
    while (!text.includes(s)) {
      if (Date.now() - t0 > ms) throw new Error(`no "${s}" in:\n${text}`);
      await Bun.sleep(10);
    }
  };
  const type = (line: string) => {
    (p.stdin as any).write(line + "\n");
    (p.stdin as any).flush?.();
  };
  return { p, a, log, waitFor, type, text: () => text, reader };
}

test("terminal commands, then Ctrl-C leaves the room and closes the connection", async () => {
  const c = child(["--level", "train-b"]);
  await c.waitFor("Joined room ABCD.");
  c.type("help");
  await c.waitFor("Commands: level");
  c.type("level train-s");
  await c.waitFor("Level train-s from the next round.");
  c.type("level zz");
  await c.waitFor('Unknown level "zz".');
  c.type("game league");
  await c.waitFor("Only the room's host can change the game.");
  c.type("start");
  await c.waitFor("Only the room's host can start.");
  c.type("sit");
  await c.waitFor("Sitting out.");
  c.type("play");
  await c.waitFor("Playing.");
  c.type("frobnicate");
  await c.waitFor('Unknown command "frobnicate"');
  c.p.kill("SIGINT");
  const code = await c.p.exited;
  await c.reader;
  expect(c.text()).toContain("Ctrl-C: leaving the room.");
  expect(code).toBe(0);
  const log = JSON.parse(readFileSync(c.log, "utf8"));
  expect(log.commands).toContain("room.leave");
  expect(log.commands.indexOf("room.leave")).toBeGreaterThan(log.commands.indexOf("room.join"));
  expect(log.commands.filter((x: string) => x === "room.bracket.switch").length).toBe(2);
  expect(log.open).toBe(0);
  expect(log.violations).toEqual([]);
  expect(c.text()).not.toContain(c.a.token.split(".")[1]);
}, 60_000);

/** The connector has left the room and closed the connection, and its processes have ended. */
async function hasLeft(log: string) {
  let seen: any;
  for (const t0 = Date.now(); !seen; await Bun.sleep(10)) {
    try {
      seen = JSON.parse(readFileSync(log, "utf8")); // written at the program's end
    } catch {
      if (Date.now() - t0 > 10_000) throw new Error("the program ended without leaving, or did not end");
    }
  }
  const { commands, open, violations } = seen;
  expect(commands.slice(commands.indexOf("room.join") + 1)).toContain("room.leave");
  expect([open, violations]).toEqual([0, []]);
}

for (const [signal, line] of [["SIGTERM", "Stopped"], ["SIGHUP", "The terminal was closed"]] as const) {
  test(`${signal} leaves the room as Ctrl-C does`, async () => {
    const c = child(["--level", "train-b"]);
    await c.waitFor("Joined room ABCD.");
    c.p.kill(signal);
    expect(await c.p.exited).toBe(0);
    await c.reader;
    expect(c.text()).toContain(`${line}: leaving the room.`);
    await hasLeft(c.log);
  }, 60_000);
}

test("Ctrl-C while the bot signs in: it ends at once and closes the connection", async () => {
  const c = child(["--level", "train-b"], { env: { STANDIN_SILENT: "server.authorize" } });
  await c.waitFor("Not answered: server.authorize");
  c.p.kill("SIGINT");
  expect(await c.p.exited).toBe(0);
  await c.reader;
  expect(c.text()).toContain("Ctrl-C: leaving the room.");
  expect(c.text()).not.toContain("Stopped:");
  expect(JSON.parse(readFileSync(c.log, "utf8")).open).toBe(0);
}, 60_000);

test("closing the terminal's window leaves the room", async () => {
  let text = "";
  const terminal = { data: (_: unknown, chunk: Uint8Array) => void (text += new TextDecoder().decode(chunk)) };
  const c = child(["--level", "train-b"], { terminal });
  const t0 = Date.now();
  while (!text.includes("Joined room ABCD.") && Date.now() - t0 < 20_000) await Bun.sleep(10);
  expect(text).toContain("Joined room ABCD.");
  (c.p as any).terminal.close();
  await c.p.exited;
  await hasLeft(c.log);
}, 60_000);

test("quit from the terminal", async () => {
  const c = child(["--level", "train-b"]);
  await c.waitFor("Joined room ABCD.");
  c.type("quit");
  expect(await c.p.exited).toBe(0);
  const log = JSON.parse(readFileSync(c.log, "utf8"));
  expect(log.commands).toContain("room.leave");
  expect(log.open).toBe(0);
}, 60_000);

test("a user account: stops before connecting, exit code 1", async () => {
  const c = child(["--level", "train-b"], { role: "user" });
  expect(await c.p.exited).toBe(1);
  await c.reader;
  expect(c.text()).toContain("not marked as a bot");
  const log = JSON.parse(readFileSync(c.log, "utf8"));
  expect(log.commands).toEqual([]);
  expect(log.http).toEqual([`GET ch.tetr.io/api/users/${c.a.id}`]);
}, 60_000);

test("started the way `bun start` starts the program, the engine's fault does not show (stale-scope.js)", async () => {
  const { start } = JSON.parse(readFileSync(join(ROOM, "package.json"), "utf8")).scripts;
  const p = Bun.spawn(["sh", "-c", start.replace("src/main.ts", "test/stale-scope.js")], {
    cwd: ROOM,
    stdout: "pipe",
    env: ENV
  });
  expect(await new Response(p.stdout).text()).toContain("wrong in 0 of 6000 calls (made in a loop), in 0 of 6000");
  expect(await p.exited).toBe(0);
}, 60_000);

/** The program started by `start` prints one sentence and has read and opened nothing. */
async function refuses(start: string[], extra: string[], sentence: RegExp) {
  const c = child(extra, { start });
  expect(await c.p.exited).toBe(2);
  await c.reader;
  expect(c.text()).toMatch(sentence);
  const log = JSON.parse(readFileSync(c.log, "utf8"));
  expect(log.http).toEqual([]);
  expect(log.commands).toEqual([]);
}

test("started without the switch: one sentence that names `bun start`, nothing read or opened", async () => {
  const sentence = /^Start the bot .*"bun start -- --room ABCD --level b".*\.\n$/;
  await refuses(["bun", "src/main.ts"], [], sentence);
  // it would say so if it looked for the token
  await refuses(["bun", "src/main.ts"], ["--token-file", join(TMP, "missing")], sentence);
}, 60_000);

test("the switch is set but does not work: one sentence with bun's version, nothing read or opened", async () => {
  const sentence = /^Bun (\S+) did not switch its optimizing compiler off.*bun 1\.3\.11\).*room\/README\.md.*\.\n$/;
  const late = join(TMP, "env"); // bun reads such a file after its engine has started: too late
  writeFileSync(late, "BUN_JSC_useDFGJIT=0\n");
  await refuses(["bun", `--env-file=${late}`, "src/main.ts"], [], sentence);
  // these tests run with the switch: a bun that does not obey it, and a later one that cannot be asked
  expect(optimizerOn("start it so")).toBeNull();
  for (const compiles of [() => 0, null]) {
    expect(sentence.exec(optimizerOn("start it so", compiles as any) + "\n")?.[1]).toBe(Bun.version);
  }
}, 60_000);

/** Runs `cmd` in `cwd` where no request can leave this machine; what it printed (both streams) and its exit code. */
async function run(cmd: string[], cwd: string, env: Record<string, string> = {}) {
  const dead = "http://127.0.0.1:9";
  const proxies = { HTTP_PROXY: dead, HTTPS_PROXY: dead, ALL_PROXY: dead, NO_PROXY: "127.0.0.1" };
  const p = Bun.spawn(cmd, { cwd, stdout: "pipe", stderr: "pipe", env: { ...ENV, ...proxies, ...env } });
  const [out, err, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
  return { text: out + err, code };
}

/** The connector without its library, or with `version` of it. Bun may ask only a registry of this test, and finds no
 *  copy from an earlier installation. */
async function withLibrary(version: string | null, cmd: string[], folder = "room") {
  const asked: string[] = [];
  const registry = Bun.serve({
    port: 0,
    hostname: "127.0.0.1",
    fetch: (r) => (asked.push(new URL(r.url).pathname), new Response("{}", { status: 404 }))
  });
  const root = mkdtempSync(join(TMP, "project-"));
  const room = join(root, "room");
  for (const f of ["src", "package.json", "bun.lock", "bunfig.toml"]) {
    cpSync(join(ROOM, f), join(room, f), { recursive: true });
  }
  if (version) {
    const lib = join(room, "node_modules", "@haelp", "teto");
    mkdirSync(lib, { recursive: true });
    writeFileSync(join(lib, "package.json"), JSON.stringify({ name: "@haelp/teto", version }));
  }
  const home = { HOME: join(root, "home"), BUN_INSTALL_CACHE_DIR: join(root, "cache") };
  try {
    const r = await run(cmd, join(root, folder), { ...home, BUN_CONFIG_REGISTRY: registry.url.href });
    return { ...r, asked };
  } finally {
    await registry.stop(true);
  }
}

test("no client library, or another version: one sentence says how to fetch it, nothing is fetched", async () => {
  const start = ["bun", "start", "--", "--host"];
  const command = 'in the folder room, run "bun install --frozen-lockfile" \\(room/README.md, step 3\\)\\.\n$';
  const none = await withLibrary(null, start);
  expect(none.asked).toEqual([]);
  expect(none.text).toMatch(new RegExp(`^The client library @haelp/teto 4\\.2\\.8 is not installed: ${command}`));
  expect(none.code).toBe(2);
  const other = await withLibrary("4.2.9", start);
  expect(other.asked).toEqual([]);
  expect(other.text).toMatch(new RegExp(`^The client library @haelp/teto is here in version 4\\.2\\.9, .*${command}`));
  expect(other.code).toBe(2);
  // what loads the library without that check gets an error, and no copy fetched by bun (room/bunfig.toml)
  const unchecked = await withLibrary(null, ["bun", "src/room.ts"]);
  expect(unchecked.asked).toEqual([]);
  expect(unchecked.text).toContain("Cannot find module '@haelp/teto/");
  // from another folder bun does not read room/bunfig.toml, which forbids it to fetch: nothing asks for the library
  const plain = await withLibrary(null, ["bun", "room/src/main.ts", "--host"], ".");
  expect(plain.asked).toEqual([]);
  expect(plain.text).toMatch(/^Start the bot in the folder room .*\.\n$/);
  expect(plain.code).toBe(2);
}, 60_000);

test("a token typed on the command line appears nowhere in the output", async () => {
  const { token } = makeAccount("standin-bot", "bot");
  const typed = [["--token", token], [`--token=${token}`], [token], ["--room", "ABCD", "--level", token]];
  for (const args of typed) {
    for (const start of [["bun", "start", "--"], ["bun", "run", "start"]]) {
      const { text, code } = await run([...start, ...args], ROOM);
      for (const part of token.split(".")) expect(text).not.toContain(part);
      expect(text).toMatch(/^The token is never given on the command line: .*\.\n$/);
      expect(code).toBe(2);
    }
  }
}, 60_000);
