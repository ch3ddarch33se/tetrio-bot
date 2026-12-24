// A local stand-in for TETR.IO, in the test process: it replaces `fetch` and `WebSocket` and answers only the
// requests and messages the client library (@haelp/teto 4.2.8) makes, shaped after the library's own types and
// handlers (src/types/events/in|out, src/utils/api, classes/ribbon, room, game). It is NOT the real server: every
// message is derived from what the library sends and expects, never observed from tetr.io.
// - HTTP: ch.tetr.io/api/users/<id> (JSON, per-account behaviour set by the test), tetr.io/api/server/environment,
//   users/me, server/ribbon (theorypack, `utils/api/core.ts`); any other URL or host fails the test.
// - Ribbon (JSON transport): new → session; server.authorize → server.authorize; ping; session resume; room.join /
//   create / leave / chat.send / setconfig / start / abort / bracket.switch; game.replay (frames, replayed on a second
//   engine per player); game.scope.start / end (spectating: "early" state + the frames so far + every new batch).
// - Games: the bot against a scripted rival played on the server: the rival places pieces by plain drops (its keys
//   are relayed like a player's frames) and sends garbage on a seeded schedule (interaction + interaction_confirm
//   IGEs, `types/game.ts` IGEs). The bot's attacks reach the rival as IGEs in its frames. A round ends when one side
//   tops out (a piece spawns into full cells) or the rival has taken `rivalHp` lines; a match is first to `ft`.
import { Engine, GarbageQueue } from "@haelp/teto/engine";
import { Game } from "@haelp/teto/classes";
import { pack } from "@haelp/teto/utils";
import { copyEngine, planKeys, HANDLING, type Input } from "../src/keys";
import { boardText, type Cell } from "../src/pieces";
import { readyOptions, roomOptions, type Options } from "./options";
import { offlineFetch, OfflineWebSocket } from "./preload";
import { fixGarbageOrder, fixSentCount } from "../src/garbage";

// the stand-in plays as TETR.IO does (src/garbage.ts)
fixGarbageOrder(GarbageQueue);
fixSentCount(Engine);

export interface Account {
  id: string;
  username: string;
  role: string;
  token: string;
}

/** A made-up account; the same name gives the same id and token. */
export function makeAccount(username: string, role: string): Account {
  const id = new Bun.CryptoHasher("sha1").update(username).digest("hex").slice(0, 24);
  const b64 = (o: object) => Buffer.from(JSON.stringify(o)).toString("base64url");
  const token = `${b64({ alg: "HS256", typ: "JWT" })}.${b64({ sub: id, iat: 1700000000 })}.c2lnbmF0dXJlLXN0YW5kaW4`;
  return { id, username, role, token };
}

/** How ch.tetr.io answers for one account id. */
export interface ChBehaviour {
  status?: number;
  body?: any;
  delayMs?: number;
  fail?: boolean;
}

/** Commands the library may send (classes/ribbon, room, game; types/events/out). */
export const EXPECTED = new Set([
  "new",
  "session",
  "packets",
  "server.authorize",
  "social.presence",
  "social.notification.ack",
  "ping",
  "die",
  "room.join",
  "room.create",
  "room.leave",
  "room.chat.send",
  "room.setconfig",
  "room.start",
  "room.abort",
  "room.bracket.switch",
  "game.replay",
  "game.scope.start",
  "game.scope.end"
]);

const KEYS = ["moveLeft", "moveRight", "softDrop", "rotateCW", "rotateCCW", "rotate180", "hardDrop", "hold"];

interface SeatState {
  userid: string;
  username: string;
  gameid: number;
  options: Options;
  engine: any;
  history: any[];
  provisioned: number;
  alive: boolean;
  held: Set<string>;
  locks: { frame: number; cells: Cell[]; board: string[] }[];
  sentTo: number;
  /** A piece spawned into full cells, after a lock or a hold: the game is over (the library's engine plays on). */
  out: boolean;
}

export interface RoundRecord {
  round: number;
  options: Options;
  bot: SeatState;
  rival: SeatState;
  winner: "bot" | "rival" | null;
  endFrame: number;
  /** The bot's stream: every frame it sent, and a `full` snapshot after each lock (for the Rust replay). */
  stream: any[];
  refused: string[];
}

export interface RoomState {
  id: string;
  type: "custom" | "system";
  owner: string;
  creator: string;
  players: any[];
  options: Options;
  state: "lobby" | "ingame";
  userLimit: number;
  match: { gamemode: string; modename: string; ft: number; wb: number; gp: number; record_replays: boolean };
  wins: Map<string, number>;
}

export class Rng {
  constructor(private s: number) {}
  next() {
    let t = (this.s = (this.s + 0x6d2b79f5) >>> 0);
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }
  int(a: number, b: number) {
    return a + Math.floor(this.next() * (b - a + 1));
  }
}

class Conn {
  readyState = 0;
  binaryType = "arraybuffer";
  onopen: any = null;
  onmessage: any = null;
  onerror: any = null;
  onclose: any = null;
  account: Account | null = null;
  scoped = new Set<number>();
  constructor(
    public server: StandIn,
    public url: string
  ) {}
  send(data: any) {
    if (this.readyState !== 1) return;
    const text = typeof data === "string" ? data : Buffer.from(data).toString("utf8");
    let msg: any;
    try {
      msg = JSON.parse(text);
    } catch {
      this.server.violations.push("a message that is not JSON");
      return;
    }
    queueMicrotask(() => this.server.handle(this, msg));
  }
  push(command: string, data?: any) {
    if (this.readyState !== 1) return;
    this.server.toClient.push({ command, data });
    const text = JSON.stringify(data === undefined ? { command } : { command, data });
    queueMicrotask(() => this.readyState === 1 && this.onmessage?.({ data: text }));
  }
  close(code = 1000) {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.server.conns.delete(this);
    queueMicrotask(() => this.onclose?.({ code }));
  }
}

export class StandIn {
  accounts: Account[] = [];
  ch = new Map<string, ChBehaviour>();
  http: string[] = [];
  violations: string[] = [];
  fromClient: { command: string; data: any }[] = [];
  toClient: { command: string; data: any }[] = [];
  conns = new Set<Conn>();
  socketsOpened = 0;
  refuseSockets = false;
  /** With `refuseSockets`: the text of the error event that bun gives before the close. */
  socketError: string | null = null;
  /** No network at all: requests fail, sockets do not open. */
  offline = false;
  /** A join moves the client to another worker first (`server.migrate`), where the session goes on. */
  migrate = false;
  #joining: RoomState | null = null;
  /** Messages sent before the answer to the sign-in. */
  greeting: [command: string, data: any][] = [];
  /** Commands answered with this notification instead, or with nothing (null). */
  refuse: Record<string, { type: string; msg: string } | null> = {};
  /** `game.advance` before `game.score` and `game.end`, as the library's replay recorder expects it
   *  (classes/room/index.ts: it closes a round there, and needs the game that the other two remove). */
  advance = true;
  /** Options the lobby's messages leave out (`game.ready` has them all), as the library says TETR.IO does. */
  hiddenOptions: string[] = [];
  rooms = new Map<string, RoomState>();
  rounds: RoundRecord[] = [];
  chats: { at: number; user: string; content: string }[] = [];
  /** Settings for games. */
  rivalHp = 40;
  garbageEvery: [number, number] = [150, 420];
  garbageSize: [number, number] = [1, 4];
  seed = 1;
  pausesMs = 0;
  rival = makeAccount("rival", "user");
  friend = makeAccount("friend", "user");
  /** More players of the game: they are there and do nothing (no frames, no garbage). */
  idle: Account[] = [];
  #game: {
    room: RoomState;
    round: number;
    bot: SeatState;
    rival: SeatState;
    idle: SeatState[];
    conn: Conn;
    start: number;
    rng: Rng;
    nextGarbage: number;
    iid: number;
    igeId: Map<number, number>;
    rivalPlan: { keys: any[] } | null;
    rivalNext: number;
    stream: any[];
    refused: string[];
    timer: any;
    over: boolean;
    pendingRival: any[];
  } | null = null;
  #saved: { fetch: any; ws: any } | null = null;

  addAccount(username: string, role: string): Account {
    const a = makeAccount(username, role);
    this.accounts.push(a);
    this.ch.set(a.id, { body: { success: true, data: { _id: a.id, username, role } } });
    return a;
  }

  addRoom(
    id: string,
    opts: { type?: "custom" | "system"; preset?: string; ft?: number; owner?: Account; userLimit?: number } = {}
  ) {
    const owner = opts.owner ?? this.friend;
    const room: RoomState = {
      id,
      type: opts.type ?? "custom",
      owner: owner.id,
      creator: owner.id,
      players: [this.playerEntry(this.friend, "spectator"), this.playerEntry(this.rival, "player")],
      options: roomOptions(opts.preset ?? "default"),
      state: "lobby",
      userLimit: opts.userLimit ?? 10,
      match: {
        gamemode: "versus",
        modename: "VERSUS",
        ft: opts.ft ?? 1,
        wb: 1,
        gp: 0,
        record_replays: false
      },
      wins: new Map()
    };
    this.rooms.set(id, room);
    return room;
  }

  playerEntry(a: Account, bracket: string) {
    return {
      _id: a.id,
      username: a.username,
      anon: false,
      bot: a.role === "bot",
      role: a.role,
      xp: 0,
      record: { games: 0, wins: 0, streak: 0 },
      bracket,
      supporter: false,
      country: null,
      ready: true
    };
  }

  // ---- installing the fakes

  install() {
    this.#saved = { fetch: globalThis.fetch, ws: (globalThis as any).WebSocket };
    globalThis.fetch = this.fetch as any;
    const server = this;
    (globalThis as any).WebSocket = class {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      constructor(url: string) {
        return server.connect(url) as any;
      }
    };
  }

  restore() {
    globalThis.fetch = offlineFetch;
    (globalThis as any).WebSocket = OfflineWebSocket;
    this.endGame();
    for (const c of [...this.conns]) c.close();
  }

  fetch = async (input: any, init?: any): Promise<Response> => {
    const url = new URL(typeof input === "string" ? input : (input?.url ?? String(input)));
    const method = (init?.method ?? "GET").toUpperCase();
    this.http.push(`${method} ${url.hostname}${url.pathname}`);
    if (this.offline) throw new TypeError("fetch failed");
    if (url.hostname === "ch.tetr.io") {
      const m = /^\/api\/users\/([^/]+)$/.exec(url.pathname);
      if (!m || method !== "GET") return this.refuseHttp(url);
      if (init?.headers?.Authorization) this.violations.push("a token was sent to ch.tetr.io");
      const b = this.ch.get(m[1]) ?? { body: { success: false, error: { msg: "No such user!" } } };
      if (b.delayMs) {
        await new Promise((resolve, reject) => {
          const t = setTimeout(resolve, b.delayMs);
          init?.signal?.addEventListener("abort", () => {
            clearTimeout(t);
            reject(new DOMException("aborted", "AbortError"));
          });
        });
      }
      if (b.fail) throw new TypeError("fetch failed");
      return new Response(JSON.stringify(b.body ?? {}), {
        status: b.status ?? 200,
        headers: { "content-type": "application/json" }
      });
    }
    if (url.hostname !== "tetr.io") return this.refuseHttp(url);
    const auth = String(init?.headers?.Authorization ?? "");
    const account = this.accounts.find((a) => auth === `Bearer ${a.token}`);
    const tp = (body: any, status = 200) =>
      new Response(pack.pack(body), { status, headers: { "content-type": "application/vnd.osk.theorypack" } });
    switch (`${method} ${url.pathname}`) {
      case "GET /api/server/environment":
        return tp({
          success: true,
          stats: { players: 1, users: 1, gamesplayed: 0, gametime: 0 },
          signature: { mode: "standin" },
          vx: "standin"
        });
      case "GET /api/users/me":
        if (!account) return tp({ success: false, error: { msg: "not signed in" } });
        return tp({
          success: true,
          user: { _id: account.id, username: account.username, role: account.role, banlist: [], bannedstatus: "ok" }
        });
      case "GET /api/server/ribbon":
        return tp({ success: true, endpoint: "/ribbon/standin", spools: null });
      case "POST /api/reports/submit":
        this.violations.push("the library filed a report");
        return tp({ success: true });
    }
    return this.refuseHttp(url);
  };

  refuseHttp(url: URL): never {
    this.violations.push(`request to ${url.hostname}${url.pathname}`);
    throw new TypeError(`stand-in: no route to ${url.hostname}${url.pathname}`);
  }

  connect(url: string) {
    const u = new URL(url);
    if (u.protocol !== "wss:" || u.hostname !== "tetr.io" || !/^\/ribbon\/standin2?$/.test(u.pathname)) {
      this.violations.push(`socket to ${u.hostname}${u.pathname}`);
      throw new Error(`stand-in: no socket at ${url}`);
    }
    const c = new Conn(this, url);
    this.socketsOpened++;
    if (this.refuseSockets || this.offline) {
      setTimeout(() => {
        // made here, as bun does: a garbage collection before the first look at `stack` takes the message out of it
        const error = this.socketError && new Error(this.socketError);
        if (error) c.onerror?.(new ErrorEvent("error", { message: error.message, error }));
        c.close(1006);
      }, 1);
      return c;
    }
    this.conns.add(c);
    setTimeout(() => {
      if (c.readyState !== 0) return;
      c.readyState = 1;
      c.onopen?.({});
    }, 1);
    return c;
  }

  /** Cuts every connection (code 1006, "ribbon lost"). */
  drop() {
    for (const c of [...this.conns]) c.close(1006);
  }

  // ---- ribbon messages

  handle(c: Conn, msg: any) {
    const { command, data } = msg ?? {};
    this.fromClient.push({ command, data });
    if (!EXPECTED.has(command)) this.violations.push(`unexpected command ${command}`);
    if (Object.hasOwn(this.refuse, command)) {
      const no = this.refuse[command];
      if (no) c.push("notify", no);
      return;
    }
    switch (command) {
      case "new":
        return c.push("session", { ribbonid: "standin-ribbon", tokenid: "standin-token" });
      case "session":
        // a resumed session: the running game goes on over the new connection. Assumption: nothing is sent again
        c.account = this.accounts.find((a) => a.id === this.lastAccount) ?? null;
        if (this.#game && this.#game.conn.account?.id === c.account?.id) {
          c.scoped = this.#game.conn.scoped;
          this.#game.conn = c;
        }
        c.push("session", { ribbonid: "standin-ribbon", tokenid: "standin-token" });
        if (this.#joining) {
          c.push("server.migrated", {});
          this.enter(c, this.#joining);
          this.#joining = null;
        }
        return;
      case "server.authorize": {
        const a = this.accounts.find((x) => x.token === data?.token);
        if (!a) return c.push("server.authorize", { success: false });
        c.account = a;
        this.lastAccount = a.id;
        for (const [name, content] of this.greeting) c.push(name, content);
        return c.push("server.authorize", {
          success: true,
          maintenance: false,
          worker: { name: "standin", flag: "XX" },
          social: { total_online: 1, notifications: [], presences: {}, relationships: [] }
        });
      }
      case "die":
        // assumption: the server closes the connection after "die" (the library's destroy waits for the close)
        return c.close(1000);
      case "ping":
        return c.push("ping", { recvid: data?.recvid ?? 0 });
      case "room.join": {
        const room = this.rooms.get(String(data));
        if (!room) return c.push("notify", { type: "err", msg: "no such room" });
        if (this.migrate) {
          this.#joining = room;
          return c.push("server.migrate", { endpoint: "/ribbon/standin2", name: "standin2", flag: "XX" });
        }
        return this.enter(c, room);
      }
      case "room.create": {
        const id = "HOST" + (this.rooms.size + 1);
        const room = this.addRoom(id, { owner: c.account! });
        room.players = [this.playerEntry(this.rival, "player")];
        return this.enter(c, room);
      }
      case "room.leave":
        for (const room of this.rooms.values()) room.players = room.players.filter((p) => p._id !== c.account?.id);
        return c.push("room.leave", "left");
      case "room.chat.send": {
        const room = this.roomOf(c);
        this.chats.push({ at: Date.now(), user: c.account!.username, content: data?.content });
        const user = { username: c.account!.username, _id: c.account!.id, role: c.account!.role };
        if (room) c.push("room.chat", { content: data.content, user, system: false });
        return;
      }
      case "room.setconfig": {
        const room = this.roomOf(c);
        if (!room || room.owner !== c.account?.id) return c.push("notify", { type: "err", msg: "not the host" });
        for (const { index, value } of data) {
          if (index === "userLimit") room.userLimit = Number(value);
          if (!String(index).startsWith("options.")) continue;
          const key = String(index).slice(8);
          const old = room.options[key];
          room.options[key] =
            typeof old === "number" ? Number(value) : typeof old === "boolean" ? value === 1 || value === true : value;
        }
        return c.push("room.update", this.roomUpdate(room));
      }
      case "room.bracket.switch": {
        const room = this.roomOf(c);
        const p = room?.players.find((x) => x._id === c.account?.id);
        if (!p) return;
        if (data === "player" && p.bracket !== data && this.isFull(room)) {
          return c.push("notify", { type: "err", msg: "the room is full" });
        }
        p.bracket = data;
        return c.push("room.update.bracket", { uid: p._id, bracket: data });
      }
      case "room.start": {
        const room = this.roomOf(c);
        if (!room || room.owner !== c.account?.id) return c.push("notify", { type: "err", msg: "not the host" });
        return this.startGame(room);
      }
      case "room.abort":
        return this.endGame();
      case "game.replay":
        return this.botFrames(c, data);
      case "game.scope.start":
        return this.scope(c, data);
      case "game.scope.end":
        c.scoped.delete(data);
        return;
    }
  }

  lastAccount = "";

  roomOf(c: Conn) {
    return [...this.rooms.values()].find((r) => r.players.some((p) => p._id === c.account?.id));
  }

  isFull(room: RoomState) {
    return room.players.filter((p) => p.bracket === "player").length >= room.userLimit;
  }

  /** Assumption: whoever joins a full room watches. */
  enter(c: Conn, room: RoomState) {
    if (!room.players.some((p) => p._id === c.account!.id)) {
      room.players.push(this.playerEntry(c.account!, this.isFull(room) ? "spectator" : "player"));
    }
    c.push("room.join", { id: room.id, banner: null, silent: false });
    c.push("room.update", this.roomUpdate(room));
  }

  roomUpdate(room: RoomState) {
    return {
      id: room.id,
      public: false,
      name: `room ${room.id}`,
      name_safe: `room ${room.id}`,
      type: room.type,
      owner: room.owner,
      creator: room.creator,
      state: room.state,
      topic: {},
      info: {},
      auto: { enabled: false, status: "needsplayers", time: 0, maxtime: 0 },
      autoStart: 0,
      allowAnonymous: true,
      allowUnranked: true,
      allowQueued: true,
      allowBots: true,
      userRankLimit: "z",
      useBestRankAsLimit: false,
      userLimit: room.userLimit,
      allowChat: true,
      options: Object.fromEntries(Object.entries(room.options).filter(([k]) => !this.hiddenOptions.includes(k))),
      match: room.match,
      players: room.players.map((p) => ({ ...p })),
      lobbybg: null,
      lobbybgm: "",
      gamebgm: "",
      forceRequireXPToChat: false,
      bgmList: [],
      constants: {}
    };
  }

  /** A chat line from a scripted user of the room. */
  say(roomId: string, who: Account, content: string) {
    const room = this.rooms.get(roomId)!;
    for (const c of this.conns) {
      if (room.players.some((p) => p._id === c.account?.id)) {
        c.push("room.chat", { content, user: { username: who.username, _id: who.id, role: who.role }, system: false });
      }
    }
  }

  /** Changes room options as the host would (`room.setconfig`). */
  setOptions(roomId: string, changes: Options) {
    const room = this.rooms.get(roomId)!;
    Object.assign(room.options, changes);
    this.tellRoom(room, "room.update", this.roomUpdate(room));
  }

  /** The host moves a player to a bracket. */
  move(roomId: string, who: Account, bracket: "player" | "spectator") {
    const room = this.rooms.get(roomId)!;
    room.players.find((p) => p._id === who.id)!.bracket = bracket;
    this.tellRoom(room, "room.update.bracket", { uid: who.id, bracket });
  }

  /** A player leaves the room. */
  goes(roomId: string, who: Account) {
    const room = this.rooms.get(roomId)!;
    room.players = room.players.filter((p) => p._id !== who.id);
    this.tellRoom(room, "room.player.remove", who.id);
  }

  tellRoom(room: RoomState, command: string, data: any) {
    for (const c of this.conns) {
      if (room.players.some((p) => p._id === c.account?.id)) c.push(command, data);
    }
  }

  // ---- games

  startGame(room: RoomState, isNew = true) {
    const conn = [...this.conns].find((c) => room.players.some((p) => p._id === c.account?.id));
    const botEntry = room.players.find((p) => p._id === conn?.account?.id);
    if (!conn || !botEntry) return;
    const rivalEntry = room.players.find((p) => p._id === this.rival.id && p.bracket === "player");
    const round = this.rounds.length + 1;
    const seat = (a: Account, gameid: number, handling: Options): SeatState => {
      const options = readyOptions(room.options, {
        seed: this.seed * 7919 + round * 104729 + gameid,
        gameid,
        username: a.username,
        handling
      });
      return {
        userid: a.id,
        username: a.username,
        gameid,
        options,
        engine: null,
        history: [],
        provisioned: 0,
        alive: true,
        held: new Set(),
        locks: [],
        sentTo: 0,
        out: false
      };
    };
    const players = [];
    const handling = { ...HANDLING };
    // game ids are new every round (late frames of the last round then name a game that is over)
    const bot = seat(conn.account!, round * 2 + 1, handling);
    if (botEntry.bracket === "player") players.push(bot);
    const rival = seat(this.rival, round * 2 + 2, { ...HANDLING });
    if (rivalEntry) players.push(rival);
    const idle = this.idle.map((a, i) => seat(a, 9000 + round * 10 + i, { ...HANDLING }));
    players.push(...idle);
    if (!players.includes(bot)) return;
    room.state = "ingame";
    const raw = players.map((p, i) => ({
      gameid: p.gameid,
      userid: p.userid,
      options: p.options,
      alive: true,
      naturalorder: i
    }));
    for (const p of players) {
      p.engine = Game.createEngine(p.options as any, p.gameid, raw as any);
      watchLocks(p);
    }
    conn.push("game.ready", { players: raw, isNew });
    conn.push("game.start");
    const g = {
      room,
      round,
      bot,
      rival,
      idle,
      conn,
      // the clock starts when the client's does: after the countdown (classes/game/self.ts init)
      start:
        performance.now() +
        bot.options.countdown_count * bot.options.countdown_interval +
        bot.options.precountdown +
        bot.options.prestart,
      rng: new Rng(this.seed * 31 + round),
      nextGarbage: 0,
      iid: 0,
      igeId: new Map<number, number>(),
      rivalPlan: null,
      rivalNext: 30,
      stream: [] as any[],
      refused: [] as string[],
      timer: null as any,
      over: false,
      pendingRival: [] as any[]
    };
    g.nextGarbage = g.rng.int(...this.garbageEvery);
    this.#game = g;
    g.timer = setInterval(() => this.serverTick(), 2);
  }

  /** The frame the server's clock has reached in the running game. */
  serverFrame() {
    return this.#game ? Math.max(0, Math.floor((performance.now() - this.#game.start) * 0.06)) : 0;
  }

  serverTick() {
    const g = this.#game;
    if (!g || g.over) return;
    const target = this.serverFrame();
    const rv = g.rival;
    if (rv.engine) {
      const e = rv.engine;
      const batch: any[] = [];
      while (e.frame < target && !g.over) {
        const frame = e.frame;
        const events: any[] = g.pendingRival.splice(0).map((ige) => ({ frame, type: "ige", data: ige }));
        if (frame === 0) events.unshift({ frame: 0, type: "start", data: {} });
        if (!g.rivalPlan && frame >= g.rivalNext) g.rivalPlan = this.rivalMove(e);
        if (g.rivalPlan) {
          const now = g.rivalPlan.keys.filter((k: any) => k.frame === frame);
          g.rivalPlan.keys = g.rivalPlan.keys.filter((k: any) => k.frame !== frame);
          events.push(...now);
        }
        const pieces = e.stats.pieces;
        e.tick(events);
        rv.history.push(...events);
        batch.push(...events);
        if (rv.out) return this.finishRound("bot");
        if (e.stats.pieces !== pieces) {
          g.rivalPlan = null;
          g.rivalNext = e.frame + 40;
        }
        if (e.frame % 12 === 0) {
          this.relay(rv, batch.splice(0), e.frame);
        }
        // the scripted attack on the bot
        if (g.bot && frame >= g.nextGarbage) {
          g.nextGarbage = frame + g.rng.int(...this.garbageEvery);
          this.sendGarbage(g.rival, g.bot, g.rng.int(...this.garbageSize), frame);
        }
      }
      if (rv.engine.stats.garbage.receive >= this.rivalHp) return this.finishRound("bot");
    }
  }

  /** The rival's next piece: the plain drop that keeps its stack lowest (then with fewest covered holes), keyed a
   *  few frames from now. It is worked out on the board, not by planning every drop: the rival thinks in the same
   *  process as the connector, whose frames must not wait for it. */
  rivalMove(e: any): { keys: any[] } | null {
    const board = e.board.state;
    const free = (cells: Cell[]) =>
      cells.every(([x, y]) => y >= 0 && x >= 0 && x < e.board.width && board[y] !== undefined && board[y][x] === null);
    const drops: { inputs: Input[]; score: number }[] = [];
    for (const rot of [[], ["cw"], ["flip"], ["ccw"]] as Input[][]) {
      const c = copyEngine(e);
      const key = { cw: "rotateCW", flip: "rotate180", ccw: "rotateCCW" }[rot[0] as "cw"];
      const press = (type: string, subframe: number) => ({ type, frame: c.frame, data: { key, subframe } });
      if (key) c.tick([press("keydown", 0), press("keyup", 0.1)]);
      for (const dir of [-1, 1]) {
        let cells: Cell[] = c.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]);
        for (let n = 0; free(cells); n++, cells = cells.map(([x, y]) => [x + dir, y])) {
          let at = cells;
          for (let down = at; free(down); down = at.map(([x, y]) => [x, y - 1])) at = down;
          let holes = 0;
          for (const [x, y] of at) {
            for (let yy = y - 1; yy >= 0 && !at.some(([cx, cy]) => cx === x && cy === yy); yy--) {
              if (board[yy][x] === null) holes++;
              else break;
            }
          }
          const shifts: Input[] = Array(n).fill(dir < 0 ? "left" : "right");
          const score = Math.max(...at.map(([, y]) => y)) * 4 + holes * 3;
          drops.push({ inputs: [...rot, ...shifts, "hard_drop"], score });
        }
      }
    }
    drops.sort((a, b) => a.score - b.score);
    for (const { inputs } of drops) {
      const plan = planKeys(e, inputs, inputs.map(() => e.frame + 6));
      if (typeof plan !== "string") return { keys: plan.keys };
    }
    return null;
  }

  sendGarbage(from: SeatState, to: SeatState, amount: number, senderFrame: number) {
    const g = this.#game!;
    // iids count the sender's own sends (the library's IGEHandler.send)
    const iid = ++from.sentTo;
    const data = {
      type: "garbage",
      frame: senderFrame,
      gameid: from.gameid,
      iid,
      cid: iid,
      ackiid: 0,
      amt: amount,
      x: 0,
      y: 0,
      size: 1
    };
    if (to === g.bot) {
      const id = (g.igeId.get(to.gameid) ?? 0) + 1;
      g.igeId.set(to.gameid, id + 1);
      g.conn.push("game.replay.ige", {
        gameid: to.gameid,
        iges: [
          { id, frame: senderFrame, type: "interaction", data },
          { id: id + 1, frame: senderFrame, type: "interaction_confirm", data }
        ]
      });
    } else {
      const id = (g.igeId.get(to.gameid) ?? 0) + 1;
      g.igeId.set(to.gameid, id + 1);
      g.pendingRival.push(
        { id, frame: senderFrame, type: "interaction", data },
        { id: id + 1, frame: senderFrame, type: "interaction_confirm", data }
      );
    }
  }

  relay(seat: SeatState, frames: any[], provisioned: number) {
    const g = this.#game;
    if (!g) return;
    if (g.conn.scoped.has(seat.gameid)) g.conn.push("game.replay", { gameid: seat.gameid, provisioned, frames });
  }

  scope(c: Conn, gameid: number) {
    const g = this.#game;
    if (!g) return;
    const seat = [g.bot, g.rival, ...g.idle].find((s) => s.gameid === gameid);
    if (!seat?.engine) return;
    c.scoped.add(gameid);
    c.push("game.replay.state", { gameid, data: "early" });
    const frames = seat.history.filter((f) => f.frame < seat.engine.frame);
    c.push("game.replay", { gameid, provisioned: seat.engine.frame, frames });
  }

  /** An idle player leaves the running game. */
  dropIdle(i: number) {
    const g = this.#game!;
    const data = { gameoverreason: "disconnect", killer: { gameid: null, type: "sizzle" } };
    g.conn.push("game.replay.end", { gameid: g.idle[i].gameid, data });
  }

  /** The bot's frames: checked key by key, replayed on the server's engine for the bot, relayed to spectators. */
  botFrames(c: Conn, data: any) {
    const g = this.#game;
    if (!g || g.over || data?.gameid !== g.bot.gameid) return;
    const s = g.bot;
    const frames: any[] = data.frames ?? [];
    const provisioned = Number(data.provisioned);
    for (const f of frames) {
      g.stream.push(f);
      if (f.type === "keydown" || f.type === "keyup") {
        const k = f.data?.key;
        const sub = f.data?.subframe;
        let why = "";
        if (!KEYS.includes(k)) why = `key ${k}`;
        else if (!(f.frame >= s.provisioned && f.frame < provisioned)) {
          why = `frame ${f.frame} outside ${s.provisioned}..${provisioned}`;
        }
        else if (!(sub >= 0 && sub < 1) || Math.round(sub * 10) !== sub * 10) why = `subframe ${sub}`;
        else if (f.type === "keydown" && s.held.has(k)) why = `${k} pressed twice`;
        else if (f.type === "keyup" && !s.held.has(k)) why = `${k} released while up`;
        if (why) g.refused.push(`frame ${f.frame}: ${why}`);
        if (f.type === "keydown") s.held.add(k);
        else s.held.delete(k);
      }
    }
    // replay: frames up to `provisioned`
    const byFrame = new Map<number, any[]>();
    for (const f of frames) byFrame.set(f.frame, [...(byFrame.get(f.frame) ?? []), f]);
    const e = s.engine;
    while (e.frame < provisioned && !g.over) {
      const frame = e.frame;
      const evs = (byFrame.get(frame) ?? []).filter((f: any) => ["keydown", "keyup", "ige"].includes(f.type));
      const pieces = e.stats.pieces;
      const sent = e.stats.garbage.sent;
      e.tick(evs);
      if (s.out) return this.finishRound("rival", frame);
      if (e.stats.pieces !== pieces) {
        g.stream.push({ frame: e.frame, type: "full", data: { game: fullGame(e), synthetic: true } });
        const add = e.stats.garbage.sent - sent;
        if (add > 0) this.sendGarbage(s, g.rival, add, frame);
      }
    }
    s.provisioned = provisioned;
    s.history.push(...frames);
  }

  /** `botEnd`: the frame the bot topped out in; by default the frame its stream reached. */
  finishRound(winner: "bot" | "rival", botEnd?: number) {
    const g = this.#game;
    if (!g || g.over) return;
    g.over = true;
    clearInterval(g.timer);
    const loser = winner === "bot" ? g.rival : g.bot;
    const endFrame = botEnd ?? g.bot.engine.frame;
    this.rounds.push({
      round: g.round,
      options: g.bot.options,
      bot: g.bot,
      rival: g.rival,
      winner,
      endFrame,
      stream: g.stream,
      refused: g.refused
    });
    const room = g.room;
    const winnerId = winner === "bot" ? g.bot.userid : g.rival.userid;
    room.wins.set(winnerId, (room.wins.get(winnerId) ?? 0) + 1);
    const entry = (s: SeatState, i: number) => ({
      id: s.userid,
      username: s.username,
      active: true,
      naturalorder: i,
      shadows: [],
      shadowedBy: [null, null],
      alive: s !== loser,
      lifetime: Math.round((s.engine.frame / 60) * 1000),
      wins: room.wins.get(s.userid) ?? 0,
      stats: {
        apm: 0,
        pps: 0,
        vsscore: 0,
        garbagesent: s.engine.stats.garbage.sent,
        garbagereceived: 0,
        kills: 0,
        altitude: 0,
        rank: 0,
        targetingfactor: 0,
        targetinggrace: 0,
        btb: 0,
        revives: 0
      }
    });
    const board = [entry(g.bot, 0), entry(g.rival, 1)].sort((a, b) => Number(b.alive) - Number(a.alive));
    g.conn.push("game.replay.end", {
      gameid: loser.gameid,
      data: { gameoverreason: "topout", killer: { gameid: (loser === g.bot ? g.rival : g.bot).gameid, type: "sizzle" } }
    });
    const done = Math.max(...room.wins.values()) >= room.match.ft;
    const rb = { type: "elimination", options: { ft: room.match.ft, wb: 1, gp: 0 }, leaderboard: board };
    const match = { gamemode: "versus", modename: "VERSUS", rb, rrb: null };
    if (this.advance) g.conn.push("game.advance");
    if (!done) {
      g.conn.push("game.score", { scoreboard: board, match });
      room.state = "ingame";
      this.#game = null;
      setTimeout(() => this.startGame(room, false), 20);
    } else {
      g.conn.push("game.end", { leaderboard: board, scoreboard: board, xpPerUser: 0, winners: [board[0]] });
      room.state = "lobby";
      room.wins.clear();
      this.#game = null;
      g.conn.push("room.update", this.roomUpdate(room));
    }
  }

  /** The host aborts the game. */
  endGame() {
    const g = this.#game;
    if (!g) return;
    g.over = true;
    clearInterval(g.timer);
    this.#game = null;
    g.room.state = "lobby";
    g.conn.push("game.abort");
    g.conn.push("room.update", this.roomUpdate(g.room));
  }

  get game() {
    return this.#game;
  }
}

function watchLocks(s: SeatState) {
  const e = s.engine;
  e.events.on("falling.lock.pre", () => {
    s.locks.push({ frame: e.frame, cells: e.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y]), board: [] });
  });
  e.events.on("falling.lock", () => {
    const l = s.locks.at(-1);
    if (l) l.board = boardText(e.board.state);
  });
  e.events.on("falling.new", () => (s.out ||= e.toppedOut));
}

/** The client's `full` game object (types/game.ts Replay.Frames.Full; the inverse of Game.snapshotFromState):
 *  board top-down with "gb" for garbage, the queue, hold, the falling piece with y counted from the top. */
export function fullGame(e: any) {
  const h = e.board.height + 20;
  return {
    board: [...e.board.state].reverse().map((row: any[]) => row.map((t) => (t === null ? null : t.mino))),
    bag: e.queue.slice(0, 14),
    hold: { piece: e.held, locked: e.holdLocked },
    falling: {
      type: e.falling.symbol,
      // the library's x is the piece box's left column, the client's the box centre (MATRIX_CENTRE dx: O 0, else 1)
      x: e.falling.location[0] + (e.falling.symbol === "o" ? 0 : 1),
      y: h - e.falling.location[1],
      r: e.falling.rotation,
      locking: e.falling.locking,
      lockresets: e.falling.lockResets
    }
  };
}

export { Engine };
