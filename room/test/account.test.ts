// Rule 1 (bot account or nothing) and rule 3 (the token file); and that tests cannot reach a real host.
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, parseArgs, type Args } from "../src/main";
import {
  cause, checkBotAccount, DEFAULT_TOKEN_FILE, hideTokens, plain, readToken, StopError, tokenAccount
} from "../src/account";
import { allowedUrl, guardFetch } from "../src/net";
import { ROOT, TBP, bots } from "./helpers";
import { StandIn, makeAccount } from "./server";

const TMP = process.env.ROOM_TMP ?? tmpdir();
let dir = "";
let server: StandIn;
const out: string[] = [];
const logged: string[] = [];
const origLog = console.log;
const origErr = console.error;
const origWarn = console.warn;

beforeEach(() => {
  dir = mkdtempSync(join(TMP, "room-token-"));
  server = new StandIn();
  server.install();
  out.length = 0;
  logged.length = 0;
  console.log = console.error = console.warn = (...a: any[]) => void logged.push(a.map(String).join(" "));
});
afterEach(() => {
  console.log = origLog;
  console.error = origErr;
  console.warn = origWarn;
  server.restore();
  rmSync(dir, { recursive: true, force: true });
  for (const b of bots.splice(0)) b.close();
});

function tokenFile(token: string, mode = 0o600, name = "token") {
  const f = join(dir, name);
  writeFileSync(f, token + "\n");
  chmodSync(f, mode);
  return f;
}

const args = (tokenFile: string): Args => ({ room: "ABCD", host: false, level: "train-b", tokenFile });

async function attempt(role: string | null, ch?: Partial<import("./server").ChBehaviour>) {
  const a = role ? server.addAccount("standin-bot", role) : makeAccount("ghost", "user");
  if (ch) server.ch.set(a.id, { ...server.ch.get(a.id), ...ch });
  server.addRoom("ABCD");
  const c = await launch(args(tokenFile(a.token)), { root: ROOT, out: (l) => out.push(l), botCommand: [TBP] });
  const text = [...out, ...logged].join("\n");
  expect(text).not.toContain(a.token);
  for (const part of a.token.split(".")) expect(text).not.toContain(part);
  return { a, c };
}

/** No socket, no request to tetr.io, nothing but the one public-API question. */
function nothingSent() {
  expect(server.socketsOpened).toBe(0);
  expect(server.http.every((h) => h.startsWith("GET ch.tetr.io/api/users/"))).toBe(true);
  expect(server.fromClient).toEqual([]);
}

describe("account check", () => {
  for (const role of ["user", "anon", "banned", "halfmod", "Bot", "bots"]) {
    test(`role ${role}: no connection`, async () => {
      const { c } = await attempt(role);
      expect(c).toBeNull();
      nothingSent();
      expect(out.join("\n")).toContain("not marked as a bot");
    });
  }
  test("unknown account: no connection", async () => {
    const { c } = await attempt(null);
    expect(c).toBeNull();
    nothingSent();
    expect(out.join("\n")).toContain("does not know this account");
  });
  test("HTTP error: no connection", async () => {
    const { c } = await attempt("bot", { status: 500, body: { success: false } });
    expect(c).toBeNull();
    nothingSent();
    expect(out.join("\n")).toContain("answered 500");
  });
  test("network failure: no connection", async () => {
    const { c } = await attempt("bot", { fail: true });
    expect(c).toBeNull();
    nothingSent();
    expect(out.join("\n")).toContain("could not be reached");
  });
  test("an answer of another shape: no connection", async () => {
    const a = makeAccount("standin-bot", "bot");
    const bodies = [
      { success: true, data: { _id: "x", role: "bot" } },
      { success: true, data: { _id: a.id } },
      "bot",
      null
    ];
    for (const body of bodies) {
      server.ch.set(a.id, { body });
      await expect(checkBotAccount(a.id)).rejects.toBeInstanceOf(StopError);
    }
    nothingSent();
  });
  test("time-out: no connection", async () => {
    const a = makeAccount("standin-bot", "bot");
    server.ch.set(a.id, { delayMs: 5_000, body: { success: true, data: { _id: a.id, username: "b", role: "bot" } } });
    const t0 = Date.now();
    await expect(checkBotAccount(a.id, 100)).rejects.toThrow("did not answer in time");
    expect(Date.now() - t0).toBeLessThan(2_000);
    nothingSent();
  });
  test("the public API is asked without the token", async () => {
    await attempt("user");
    expect(server.violations).toEqual([]);
  });
  test("bot: signs in, joins, and the library files no report", async () => {
    const { c } = await attempt("bot");
    try {
      expect(c).not.toBeNull();
      expect(out.join("\n")).toContain("Joined room ABCD");
      expect(server.http.some((h) => h.includes("reports"))).toBe(false);
      expect(server.violations).toEqual([]);
    } finally {
      await c?.stop(0);
    }
  });
  test("the server says the account is not a bot after all: leaves at once", async () => {
    const a = server.addAccount("standin-bot", "user");
    server.ch.set(a.id, { body: { success: true, data: { _id: a.id, username: "standin-bot", role: "bot" } } });
    server.addRoom("ABCD");
    const c = await launch(args(tokenFile(a.token)), { root: ROOT, out: (l) => out.push(l), botCommand: [TBP] });
    expect(out.join("\n")).toContain("does not report this account as the bot account");
    expect(server.fromClient.map((m) => m.command)).not.toContain("room.join");
    // the library itself files its report on such a sign-in, before the connector can look (README.md says so)
    expect(server.violations).toEqual(["the library filed a report"]);
    await c?.finished;
  });
});

test("an unknown level stops before anything is asked", async () => {
  const a = server.addAccount("standin-bot", "bot");
  const c = await launch({ ...args(tokenFile(a.token)), level: "zz" }, { root: ROOT, out: (l) => out.push(l) });
  expect(c).toBeNull();
  expect(out.join("\n")).toContain('Unknown level "zz"');
  expect(server.http).toEqual([]);
});

describe("token file", () => {
  const good = makeAccount("standin-bot", "bot").token;
  test("missing", () => {
    expect(() => readToken(join(dir, "nope"), ROOT)).toThrow("No token file");
  });
  test("readable by others: refused with the chmod fix", () => {
    for (const mode of [0o644, 0o640, 0o604, 0o660]) {
      const f = tokenFile(good, mode);
      expect(() => readToken(f, ROOT)).toThrow(`chmod 600 '${f}'`);
    }
  });
  test("inside the project: refused", () => {
    const inside = join(ROOT, "room", "test", ".token-test");
    writeFileSync(inside, good);
    chmodSync(inside, 0o600);
    try {
      expect(() => readToken(inside, ROOT)).toThrow("inside the project");
    } finally {
      rmSync(inside);
    }
  });
  test("malformed: refused", () => {
    for (const t of ["", "abc", "a.b", "a.b.c.d", "a.%%%.c", `x.${Buffer.from("{}").toString("base64url")}.y`,
      `x.${Buffer.from('{"sub":"short"}').toString("base64url")}.y`]) {
      const f = tokenFile(t);
      let msg = "";
      try {
        readToken(f, ROOT);
      } catch (e: any) {
        msg = e.message;
      }
      expect(msg).toContain("does not hold a TETR.IO account token");
      if (t.length > 3) expect(msg).not.toContain(t);
    }
  });
  test("a good token: the id comes from the payload", () => {
    const a = makeAccount("standin-bot", "bot");
    expect(readToken(tokenFile(a.token), ROOT)).toEqual({ token: a.token, id: a.id });
    expect(tokenAccount(a.token)).toBe(a.id);
  });
  test("the token is never an argument, and never printed back", () => {
    expect(parseArgs(["--room", "ABCD", "--token", "x"])).toContain("never given on the command line");
    const cut = good.slice(0, 60);
    const wrong = [
      [good], ["--token", good], [`--token=${good}`], ["--room", good], ["--room", "ABCD", "--level", good],
      ["--room", "ABCD", "--token-file", good], ["--room", "ABCD", "--owner", good], [cut], ["--room", cut]
    ];
    for (const argv of wrong) {
      const answer = parseArgs(argv);
      expect(answer).toContain("never given on the command line: put it in the token file");
      expect(answer).not.toContain(good.slice(0, 20));
    }
  });
  test("a token in any line the program prints is hidden", async () => {
    expect(hideTokens(`Unknown level "${good}".`)).toBe('Unknown level "<token>".');
    expect(hideTokens(`a ${good} b ${good}`)).toBe("a <token> b <token>");
    expect(hideTokens(good.split(".").slice(1).join("."))).toBe("<token>"); // without its first part
    const round = "Round 1: won, series 1-0. PPS 1.23, APM 20.5, VS 40.1.";
    const lines = [round, DEFAULT_TOKEN_FILE, "https://tetr.io/#ABCD"];
    for (const line of lines) expect(hideTokens(line)).toBe(line);
    // as the token file's name, as a level, and typed or written in the chat later on
    await launch({ ...args(join(dir, good)) }, { root: ROOT, out: (l) => out.push(l) });
    expect(out.join("\n")).toContain("No token file at");
    const a = server.addAccount("standin-bot", "bot");
    server.addRoom("ABCD");
    const c = await launch({ ...args(tokenFile(a.token)), owner: "friend" }, {
      root: ROOT, out: (l) => out.push(l), botCommand: [TBP], chatGap: 1
    });
    try {
      c!.say((await c!.command(`level ${good}`, "terminal")) as string);
      server.say("ABCD", server.friend, `!level ${good}`);
      for (let i = 0; i < 200 && server.chats.length === 0; i++) await Bun.sleep(5);
      expect(server.chats.map((x) => x.content)).toEqual(['Unknown level "<token>".']);
    } finally {
      await c?.stop(0);
    }
    expect(out).toContain('Unknown level "<token>".');
    for (const part of good.split(".")) expect(out.join("\n")).not.toContain(part);
  });
  test("a link to a file inside the project counts as inside", () => {
    const inside = join(ROOT, "room", "test", ".token-test2");
    writeFileSync(inside, good);
    chmodSync(inside, 0o600);
    const link = join(dir, "link");
    require("node:fs").symlinkSync(inside, link);
    try {
      expect(() => readToken(link, ROOT)).toThrow("inside the project");
    } finally {
      rmSync(inside);
    }
  });
});

test("a room is named by its code or by its link", () => {
  const room = (v: string) => (parseArgs(["--room", v]) as Args).room;
  for (const v of ["ABCD", "#ABCD", "https://tetr.io/#ABCD", "tetr.io/#ABCD", "HTTPS://TETR.IO/#ABCD"]) {
    expect(room(v)).toBe("ABCD");
  }
  for (const v of ["https://tetr.io/", "https://example.com/#ABCD", "AB CD", "ABCD;ls", "https://tetr.io.evil/#ABCD"]) {
    expect(parseArgs(["--room", v])).toBe(`Not a room code or room link: ${v}`);
  }
});

test("a text of the server's cannot steer the terminal", () => {
  expect(plain("\u001b[2J\u001b[1;31mred\u001b[0m\r\nnext\u0007\u009b5m")).toBe("red\nnext5m");
  expect(plain(undefined)).toBe("");
});

test("the cause of a failed connection: no address, no query string, nothing like a token", () => {
  const { token } = makeAccount("somebody", "user");
  const opaque = "kJ4x0fQ9-aBcD_77zZpLm2";
  const failed = "WebSocket connection failed: Failed to connect";
  const cases: [string, string][] = [
    ["Connection error: WebSocket connection to 'wss://tetr.io/ribbon/abc' failed: Failed to connect", failed],
    [`Connection error: Error: WebSocket connection to 'wss://a.tetr.io/r?t=${token}' failed: Failed to connect\n at x`,
      failed],
    ["Connect error: Error: blocked: a.example is not a tetr.io host", "blocked: a.example is not a tetr.io host"],
    ["  [1] Error: connect ECONNREFUSED 104.20.1.2:443", "connect ECONNREFUSED"],
    [`Connection error: refused for ${token}`, "refused for"],
    [`Connection error: the server refused ${opaque}, protocol error`, "the server refused, protocol error"],
    [`Connection error: Expected 101 status code for /ribbon/abc?token=${opaque}&x=1`,
      "Expected 101 status code for /ribbon/abc"],
    ["Connection error: ERR_SSL_TLSV1_ALERT_PROTOCOL_VERSION", "ERR_SSL_TLSV1_ALERT_PROTOCOL_VERSION"],
    ["Connection error: \u001b[31mred\u0007", "red"],
    ["Connection error: Error\n    at connect (x.ts:1:2)", ""], // bun's `stack` after a garbage collection
    ["Aggregated Connect Errors:", ""],
    ["Connection error: ", ""]
  ];
  for (const [text, expected] of cases) {
    expect(cause(text)).toBe(expected);
    for (const secret of [...token.split("."), opaque, "://"]) expect(cause(text)).not.toContain(secret);
  }
  expect(cause("Connection error: " + "word ".repeat(100)).length).toBeLessThanOrEqual(200);
});

describe("no network", () => {
  test("a test that tries a real host fails", async () => {
    server.restore();
    await expect(fetch("https://ch.tetr.io/api/users/x")).rejects.toThrow("no network in tests");
    await expect(fetch("https://example.com/")).rejects.toThrow("no network in tests");
    expect(() => new (globalThis as any).WebSocket("wss://tetr.io/ribbon/x")).toThrow("no network in tests");
    server.install();
  });
  test("the stand-in refuses every other host and path", async () => {
    await expect(fetch("https://example.com/")).rejects.toThrow();
    await expect(fetch("https://tetr.io/api/unknown")).rejects.toThrow();
    expect(() => new (globalThis as any).WebSocket("wss://example.com/ribbon/standin")).toThrow();
    expect(server.violations.length).toBe(3);
    server.violations.length = 0;
  });
  test("the connector's guard lets only tetr.io through", async () => {
    expect(allowedUrl("https://tetr.io/api/x")).toBe(true);
    expect(allowedUrl("https://ch.tetr.io/api/x")).toBe(true);
    expect(allowedUrl("wss://spool.tetr.io/ribbon")).toBe(true);
    for (const u of ["https://registry.npmjs.org/@haelp/teto", "http://tetr.io/", "https://tetr.io.evil.example/",
      "https://eviltetr.io/", "file:///etc/passwd"]) {
      expect(allowedUrl(u)).toBe(false);
    }
    const seen: string[] = [];
    const f = guardFetch((async (u: any) => (seen.push(String(u)), new Response("{}"))) as any);
    await expect(f("https://registry.npmjs.org/@haelp/teto")).rejects.toThrow("blocked");
    await f("https://tetr.io/api/server/environment");
    expect(seen).toEqual(["https://tetr.io/api/server/environment"]);
  });
});

void mkdirSync;
