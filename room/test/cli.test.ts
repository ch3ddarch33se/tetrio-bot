// `bun start` as a child process against the stand-in (test/child.ts): terminal commands, Ctrl-C mid-game, and the
// safeguard against a fault of bun's optimizing compiler (src/compiler.ts).
import "./compiler";
import { afterAll, expect, test } from "bun:test";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { optimizerOn } from "../src/compiler";
import { makeAccount } from "./server";

const TMP = mkdtempSync(join(process.env.ROOM_TMP ?? tmpdir(), "room-cli-"));
afterAll(() => rmSync(TMP, { recursive: true, force: true }));
const ROOM = resolve(import.meta.dir, "..");
/** What a child gets of the environment: not the switch these tests run with. */
const ENV = { PATH: process.env.PATH ?? "", HOME: process.env.HOME ?? "" };

function child(extra: string[], role = "bot", start = ["bun", "start", "--"]) {
  const a = makeAccount("standin-bot", role);
  const tokenFile = join(TMP, `token-${role}`);
  writeFileSync(tokenFile, a.token);
  chmodSync(tokenFile, 0o600);
  const log = join(TMP, `log-${role}-${Date.now()}.json`);
  const p = Bun.spawn([...start, "--room", "ABCD", "--token-file", tokenFile, ...extra], {
    cwd: ROOM,
    stdin: "pipe",
    stdout: "pipe",
    stderr: "pipe",
    env: {
      ...ENV,
      CARGO_NET_OFFLINE: "true",
      BUN_OPTIONS: "--preload=./test/child.ts", // reaches the program through `bun start` too
      STANDIN_ROLE: role,
      STANDIN_LOG: log
    }
  });
  let text = "";
  const reader = (async () => {
    const dec = new TextDecoder();
    for await (const chunk of p.stdout as any) text += dec.decode(chunk);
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
  const c = child(["--level", "train-b"], "user");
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
  const c = child(extra, "bot", start);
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
