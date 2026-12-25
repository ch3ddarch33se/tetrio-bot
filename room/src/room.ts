// The connector: signs in with the bot account (after account.ts confirmed it), joins or hosts one custom room and
// plays there at the chosen level. Commands come from the terminal and, with a leading "!", from the room chat of
// one named player (`owner`); any other chat is ignored, never run, evaluated or passed on. What TETR.IO itself says
// (notifications, moderators' messages, the reason of a disconnect) is printed.
// The client class without the package's entry point: that one asks registry.npmjs.org for a newer version on import.
import { Client } from "@haelp/teto/src/classes/client/index.ts";
import { Ribbon } from "@haelp/teto/src/classes/ribbon/index.ts";
import { Engine } from "@haelp/teto/src/engine/index.ts";
import { GarbageQueue } from "@haelp/teto/src/engine/garbage/index.ts";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { cause, hideTokens, plain } from "./account";
import type { BotLink } from "./bot";
import { GAMES, gameSettings, ROOM_SETTINGS, type RoomSettings } from "./games";
import { HANDLING } from "./keys";
import { libraryLimit } from "./limits";
import { GAVE_UP, RECONNECTS } from "./net";
import type { OpponentSource } from "./observe";
import { RoundPlayer, type Level, type PieceRecord, type RoundHooks } from "./play";
import { fixGarbageOrder, fixSentCount } from "./garbage";

fixGarbageOrder(GarbageQueue);
fixSentCount(Engine);

/** Level names: the project's `profile.json` (the `tbp` program reads the same file); `d`…`x` stand for
 *  `train-d`…`train-x`. */
export function levelTable(root: string): Record<string, { pps: number; human: boolean }> {
  const table: Record<string, any> = JSON.parse(readFileSync(join(root, "profile.json"), "utf8"));
  const out: Record<string, { pps: number; human: boolean }> = {};
  for (const [name, p] of Object.entries(table)) out[name] = { pps: Number(p.pps), human: !!p.human };
  return out;
}

export function resolveLevel(name: string, table: Record<string, { pps: number; human: boolean }>): Level | null {
  const n = name.toLowerCase();
  for (const candidate of [n, `train-${n}`]) {
    if (Object.hasOwn(table, candidate)) return { name: candidate, ...table[candidate] };
  }
  return null;
}

/** The library's targeting strategies, as `self.target` takes them. */
export type Target = { strategy: "even" | "elims" } | { strategy: "manual"; target: number };

/** The targeting of a move, by the arena's rule (`tb_bot::driver::strategy_at`): nothing with fewer than two living
 *  opponents; the bot's target where the room allows manual targeting; else eliminations while a finishing blow is
 *  on, else even. The arena's third case (payback when two or more target the bot) needs to know who targets it:
 *  the library does not keep that (classes/game/self.ts: "targeted" is a TODO). */
export function targetFor(kill: boolean, target: number | undefined, living: number, manual: boolean): Target | null {
  if (living < 2) return null;
  if (manual && target !== undefined) return { strategy: "manual", target };
  return { strategy: kill ? "elims" : "even" };
}

/** src: TETR.IO client SetStrategy (NOTES.md §2.7): a change within 30 frames of the last one is refused. */
const TARGET_COOLDOWN = 30;

/** How long the bot waits for TETR.IO (ms): signing in, entering a room, any other request; and for a round's winner
 *  after the round's end. */
const WAIT = { signIn: 20_000, enter: 10_000, answer: 5_000, winner: 1_000 };

const pause = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** A round's options as the bot program gets them: without the game's seed, from which the hidden pieces follow, and
 *  without the player's name and number. Nothing that a player does not see goes there. */
const shown = ({ seed: _, username: __, gameid: ___, ...options }: Record<string, any>) => options;

/** Why the client library cannot play the lobby's options, or null. */
const libraryReason = (options: Record<string, any>) => {
  const limit = libraryLimit(options, true);
  return limit ? `${limit} is not supported by the client library` : null;
};

const firstLine = (e: any) => String(e?.message ?? e).split("\n")[0];
/** The server's own words in an error of the library's ("[wrap a -> b] words\nTrace: …", classes/client/index.ts). */
const serverWords = (e: any) => /^\[wrap [^\]]*\] ([\s\S]*?)(?:\nTrace:|$)/.exec(e?.message)?.[1] ?? firstLine(e);

/** The bot is out of the game. */
interface Away {
  /** What brings it back besides the command "play": settings it can play; somebody who moves it back to the players,
   *  when somebody had moved it out; nothing else, when the reason is its own and no other player's to end. */
  until: "playable" | "moved" | "play";
  /** Why, for the terminal ("Sitting out: …") and for the chat ("I sit out: …"). */
  reason: string;
  chat: string;
  /** It has been a spectator since: when it is a player now, somebody has moved it back. */
  left: boolean;
}

export interface ConnectorConfig {
  token: string;
  userId: string;
  room?: string;
  host?: boolean;
  level: string;
  owner?: string;
  root: string;
  /** Starts the bot program. */
  startBot: () => Promise<BotLink>;
  out: (line: string) => void;
  /** Closes what the library left open, after it shut down (main.ts: the socket guard). */
  closeSockets?: () => void;
  /** Chat lines: at most one per this many ms. */
  chatGap?: number;
  /** Other waiting times than `WAIT` (tests). */
  wait?: Partial<typeof WAIT>;
  hooks?: RoundHooks & { onRound?(p: RoundPlayer, summary: string): void; onRules?(options: any, reply: any): void };
}

export class Connector {
  client: Client | null = null;
  bot: BotLink | null = null;
  player: RoundPlayer | null = null;
  rounds: { summary: string; player: RoundPlayer }[] = [];
  level: Level;
  #next: Level | null = null;
  #levels: Record<string, { pps: number; human: boolean }>;
  #away: Away | null = null;
  /** The bot has had a seat among the players: without one it was moved, or sits out. */
  #seated = false;
  /** What was said last about a missing seat, and the number of players at which TETR.IO refused one. */
  #seatLine = "";
  #seatRefused = -1;
  /** A moderator warned the account: only the terminal lets the bot play again. */
  #warned = false;
  /** The account may not write in the chat until then (ms); `id` is what lifts it. */
  #silence: { id: string; until: number } | null = null;
  /** The reason the terminal was told last (it hears each new one), and those the chat was told (each once, until the
   *  bot is back in the game). */
  #sitLine: string | null = null;
  #told = new Set<string>();
  /** The room's own player limit and music, and what `game` sent: the last that TETR.IO confirmed and all since then,
   *  which may be set although the answer was late. A limit that is in none of them is the room's own. */
  #own: RoomSettings = {};
  #sent: Record<string, unknown>[] = [];
  /** `game.ready` was refused under these room options: the lobby may not show the option that is the reason. */
  #refused: { options: string; why: string } | null = null;
  #lobby: Promise<void> = Promise.resolve();
  /** The last request of "sit" or a warning to leave the players. "play" waits for its end: until TETR.IO has answered,
   *  the room shows the bot among them. */
  #leaving: Promise<unknown> = Promise.resolve();
  #restartsThisRound = 0;
  #restarting: Promise<void> | null = null;
  #chatQueue: string[] = [];
  #chatTimer: any = null;
  #lastChat = 0;
  #wins = new Map<string, number>();
  #roundNo = 0;
  /** Game ids of this round's players who are out, as the server reported them. */
  #out = new Set<number>();
  /** DECISION: a new random seed for the bot every round. It draws its deliberate mistakes and the wander of its pace
   *  from its seed, the piece number and the frame; with the program's constant seed every round would repeat them
   *  at the same pieces. Not the game's seed, which no player sees. */
  #seed = 0;
  #ready: { options: any; gameid: number } | null = null;
  #started: any = null;
  /** The round is over; its summary waits for the winner. */
  #overTimer: any = null;
  /** Requests waiting for an answer: each is told when TETR.IO refuses something. */
  #asking = new Set<(why: string) => void>();
  /** TETR.IO closed the connection, for this reason. */
  #closed: string | null = null;
  /** Why the first connection did not come about (account.ts `cause`). */
  #cause = "";
  /** Called with the reason when the connection has ended for good. */
  #dead: (why: string) => void = () => {};
  #stopping = false;
  #done!: (code: number) => void;
  readonly finished: Promise<number>;

  constructor(private cfg: ConnectorConfig) {
    this.#levels = levelTable(cfg.root);
    const level = resolveLevel(cfg.level, this.#levels);
    if (!level) throw new Error(`Unknown level "${cfg.level}". Levels: ${Object.keys(this.#levels).join(", ")}.`);
    this.level = level;
    this.finished = new Promise((r) => (this.#done = r));
  }

  get room() {
    return this.client?.room ?? null;
  }

  get #wait() {
    return { ...WAIT, ...this.cfg.wait };
  }

  /** Signs in, starts the bot and enters the room. Throws (with a message for the user) when it cannot. */
  async connect() {
    const { cfg } = this;
    this.bot = await cfg.startBot();
    this.#watchBot();
    const client = await this.#signIn();
    if (this.#stopping) return void (await client.destroy().catch(() => {}));
    this.client = client;
    this.#keepFrames(client.ribbon);
    if (client.user.role !== "bot" || client.user.id !== cfg.userId) {
      await this.stop(1, "TETR.IO does not report this account as the bot account that was checked; stopping.");
      return;
    }
    let room: any;
    const entering = cfg.host ? client.rooms.create("private") : client.rooms.join(cfg.room!);
    const why = await this.#ask(entering.then((r) => (room = r)), this.#wait.enter);
    if (this.#stopping) return;
    if (why !== null) throw new Error(`Could not ${cfg.host ? "create a room" : `join room ${cfg.room}`}: ${why}`);
    if (room.type !== "custom") {
      await this.#leave();
      const type = `Room ${room.id} is not a custom room (type "${room.type}"). The bot plays custom rooms only.`;
      await this.stop(1, type);
      return;
    }
    this.#listen(client);
    this.say(cfg.host ? `Hosting room ${room.id}. Share this code: ${room.id}` : `Joined room ${room.id}.`);
    this.say(`Level ${this.level.name}. Type "help" for commands.`);
    await this.#checkLobby();
  }

  /** `Client.create` with a listener on the connection from its first message on: the client is handed over only after
   *  the sign-in, and a moderator's warning or a refusal may come before. */
  async #signIn(): Promise<Client> {
    const create = Ribbon.create;
    (Ribbon as any).create = async (options: any) => {
      const ribbon = await create.call(Ribbon, options);
      this.#hear(ribbon);
      return ribbon;
    };
    let timer: any;
    try {
      const signedIn = Client.create({
        token: this.cfg.token,
        game: { handling: { ...HANDLING }, spectatingStrategy: "instant" },
        ribbon: { transport: "json", logging: "none" }
      } as any).catch((e) => {
        throw new Error(this.#cause ? `${firstLine(e)} (${this.#cause})` : firstLine(e));
      });
      const failed = new Promise<never>((_, reject) => {
        this.#dead = (why) => reject(new Error(why));
        const late = () => reject(new Error("TETR.IO did not answer the sign-in."));
        timer = setTimeout(late, this.#wait.signIn);
      });
      return await Promise.race([signedIn, failed]);
    } finally {
      clearTimeout(timer);
      Ribbon.create = create;
      this.#dead = (why) => void this.stop(1, why);
    }
  }

  /** What TETR.IO says about the account and the connection. The library logs it and cannot be asked to log only that:
   *  `logging` is "none", and this prints it (classes/ribbon/index.ts #runMessage). */
  #hear(ribbon: Ribbon) {
    const on = (event: string, f: (data: any) => void) => ribbon.emitter.on(event as any, f);
    // why the first connection fails: `Client.create` ends with "Connection timeout" whatever the cause
    on("client.ribbon.error", (text) => (this.#cause ||= cause(text)));
    on("notify", (n) => {
      const text = plain(typeof n === "string" ? n : n?.msg);
      const refusal = n?.type === "err" || n?.type === "deny";
      if (refusal && this.#asking.size) for (const refuse of this.#asking) refuse(text || "TETR.IO refuses it.");
      else if (text) this.say(`TETR.IO: ${text}`);
    });
    on("staff.warn", (d) => {
      this.#warned = true;
      this.say(`A TETR.IO moderator has warned this account (warning ${plain(d?.banid)}):\n${plain(d?.msg)}`);
      this.say('The bot has stopped playing. Read the warning; type "play" here if it may go on.');
      const why = "a TETR.IO moderator has warned this account";
      void this.#halt(`${why}; type "play" if it may go on`, why);
    });
    on("staff.silence", (d) => {
      const until = Date.parse(d?.expires);
      this.#silence = { id: String(d?.banid), until: Number.isNaN(until) ? Infinity : until };
      this.#chatQueue = [];
      this.say(`A TETR.IO moderator has silenced this account (ban ${plain(d?.banid)}) until ${plain(d?.expires)}:`);
      this.say(`${plain(d?.message)}\nThe bot writes nothing in the chat until then.`);
    });
    on("staff.lift", (id) => {
      if (this.#silence?.id === String(id)) this.#silence = null;
      this.say(`A TETR.IO moderator has lifted the warning or ban ${plain(id)}.`);
    });
    // the library reports the end of the connection before it hands over the message that says why
    on("client.ribbon.receive", ({ command, data }) => {
      if (command === "kick" || command === "nope") this.#closed = plain(data?.reason);
      if (command === "server.authorize" && !data?.success) this.#dead("TETR.IO did not accept the token.");
    });
    on("client.dead", (why) => {
      if (this.#stopping) return;
      const ended = `The connection to TETR.IO ended (${plain(why)}).`;
      this.#dead(this.#closed === null ? ended : `TETR.IO closed the connection: ${this.#closed || "no reason given"}`);
    });
    // no network: a try to reconnect fails before a socket is opened, where the socket guard (net.ts) cannot count it
    let failed = 0;
    on("session", () => (failed = 0));
    on("client.fail", () => {
      if (++failed === RECONNECTS) this.#dead(`Stopping: ${GAVE_UP}.`);
    });
  }

  /** What the library sends while its socket is down is lost: the JSON transport keeps nothing to send again
   *  (classes/ribbon/index.ts #pipe), and the server's game would lack the keys of that time. The bot's frames are
   *  kept here instead and sent in order when the session is resumed. */
  #keepFrames(ribbon: Ribbon) {
    const emit = ribbon.emit.bind(ribbon) as (event: string, ...data: any[]) => void;
    const kept: any[] = [];
    (ribbon as any).emit = (event: string, ...data: any[]) => {
      const down = () => (ribbon.snapshot().flags & Ribbon.FLAGS.CONNECTING) !== 0;
      if (event !== "game.replay" || (kept.length === 0 && !down())) return emit(event, ...data);
      if (kept.push(data[0]) === 1) this.say("The connection to TETR.IO is lost. The bot plays on and reconnects.");
    };
    ribbon.emitter.on("session", () => {
      if (kept.length === 0) return;
      const game = this.client?.game?.self?.gameid;
      for (const frames of kept.splice(0)) if (frames.gameid === game) emit("game.replay", frames);
      this.say("Connected again: the keys played meanwhile are sent.");
    });
  }

  /** Waits `ms` at most for TETR.IO's answer to a request. Null when it came, else why not, in the server's own words
   *  if it sent any: the library waits for ever and fails only on a notification of type "err"
   *  (classes/client/index.ts wrap). */
  async #ask(request: Promise<unknown>, ms = this.#wait.answer): Promise<string | null> {
    let timer: any;
    let refuse!: (why: string) => void;
    const refused = new Promise<string>((r) => (refuse = r));
    this.#asking.add(refuse);
    const why = await Promise.race([
      request.then(() => null, serverWords),
      refused,
      new Promise<string>((r) => (timer = setTimeout(() => r("TETR.IO did not answer."), ms))),
      this.finished.then(() => "the connector has stopped.")
    ]);
    clearTimeout(timer);
    this.#asking.delete(refuse);
    return why === null ? null : plain(why);
  }

  say(line: string) {
    this.cfg.out(line);
  }

  /** One chat line, at most one per `chatGap` ms; lines beyond five waiting are dropped, all while silenced. */
  chat(line: string) {
    if (this.#chatQueue.length >= 5 || Date.now() < (this.#silence?.until ?? 0)) return;
    this.#chatQueue.push(hideTokens(line).slice(0, 200));
    this.#pumpChat();
  }

  #pumpChat() {
    if (this.#chatTimer || this.#chatQueue.length === 0) return;
    const gap = this.cfg.chatGap ?? 2000;
    const wait = Math.max(0, this.#lastChat + gap - Date.now());
    this.#chatTimer = setTimeout(() => {
      this.#chatTimer = null;
      const line = this.#chatQueue.shift();
      if (line !== undefined && this.room && !this.#stopping) {
        this.#lastChat = Date.now();
        this.room.chat(line).catch(() => {});
      }
      this.#pumpChat();
    }, wait);
  }

  #listen(client: Client) {
    client.on("room.chat", (item: any) => {
      const owner = this.cfg.owner?.toLowerCase();
      if (!owner || item?.system) return;
      if (String(item?.user?.username ?? "").toLowerCase() !== owner) return;
      const text = String(item.content ?? "");
      if (!text.startsWith("!")) return;
      void this.command(text.slice(1), "chat").then((reply) => reply && this.chat(reply));
    });
    client.on("room.update", () => void this.#checkLobby());
    client.on("client.room.players", () => void this.#checkLobby());
    client.on("game.ready", (data: any) => {
      // the last round is over, whether its end was heard (a lost connection) or its winner still awaited
      this.#roundOver(null);
      this.#out.clear();
      void this.#gameReady(data);
    });
    // a player who leaves does not top out in the frames the library replays
    client.on("game.replay.end", (data: any) => void this.#out.add(data?.gameid));
    client.on("client.game.round.start", ([setTick, engine]: any) => this.#roundStart(setTick, engine));
    // the library: game.replay.end (this player topped out) → client.game.over "finish"; game.advance → "end", with
    // the winner in the game.score or game.end that follows; game.score / game.end → client.game.round.end (winner);
    // game.abort, leaving → client.game.over
    client.on("client.game.over", (o: any) => {
      this.player?.finish();
      if (o?.reason === "end") this.#overTimer ??= setTimeout(() => this.#roundOver(null), this.#wait.winner);
      else if (o?.reason !== "finish") this.#roundOver(null);
    });
    client.on("client.game.round.end", (winner: any) => {
      if (winner) this.#wins.set(winner, (this.#wins.get(winner) ?? 0) + 1);
      this.#roundOver(winner ?? null);
    });
    client.on("client.game.end", (data: any) => {
      const me = data.players?.find((p: any) => p.id === this.cfg.userId);
      if (me) this.say(`Match over: ${me.won ? "the bot won" : "the bot lost"}.`);
      this.#wins.clear();
    });
    client.on("room.kick", () => void this.stop(0, "The bot was removed from the room."));
  }

  #selfBracket(): string | null {
    return this.room?.players?.find((p: any) => p._id === this.cfg.userId)?.bracket ?? null;
  }

  /** One at a time: the checks of the lobby and the command "play". */
  #inTurn<T>(f: () => Promise<T>): Promise<T> {
    const done = this.#lobby.then(f);
    this.#lobby = done.then(() => {}, () => {});
    return done;
  }

  /** The bot's seat, and in the lobby the room's settings. Updates come in bursts. */
  #checkLobby(): Promise<void> {
    const check = async () => {
      await pause(0); // the answer to a command that waited for the same message is printed first
      await this.#checkOnce();
    };
    return this.#inTurn(check).catch(() => {});
  }

  /** Never in a round, whatever the room's state says: the bot program has its rules then. */
  #inLobby() {
    return this.room?.state === "lobby" && !this.client?.game;
  }

  /** In the lobby: sits out while the room's settings are ones the bot cannot play, comes back when they change. */
  async #checkOnce() {
    const room = this.room;
    if (!room) return;
    const lobby = this.#inLobby();
    if (this.#away?.until === "moved" && this.#selfBracket() === "player") {
      this.#back();
      this.say("The bot is among the players again.");
    }
    const away = this.#away;
    if (away && this.#selfBracket() !== "player") away.left = true;
    if (away && away.until !== "playable") {
      if (lobby && away.until === "play") await this.#leaveSeat(away);
      return this.#sayWhy();
    }
    if (!this.bot) return;
    if (lobby) {
      const refused = this.#refused?.options === JSON.stringify(room.options) ? this.#refused.why : null;
      const reason = refused ?? (await this.#unsupported(room.options));
      if (this.#away !== away) return; // "sit" or a warning meanwhile
      if (reason) return this.#sitOut(reason);
      if (away) {
        this.#back();
        const seated = this.#selfBracket() === "player";
        if (this.#seated && !seated && (await this.#switch("player")) === null) {
          if (!this.#away) this.say("The settings are playable again: back in."); // no "sit" or warning meanwhile
          return;
        }
        this.#seated = false;
      }
    }
    await this.#checkSeat(room, lobby);
  }

  /** Out of the game while the room has settings the bot cannot play. */
  async #sitOut(reason: string) {
    const first = this.#away === null;
    if (first) this.#seated = this.#selfBracket() === "player";
    const away = (this.#away ??= { until: "playable", reason, chat: reason, left: false });
    away.reason = away.chat = reason;
    await this.#leaveSeat(away);
    this.#sayWhy();
    if (first) this.#tell(reason);
  }

  /** Leaves the players, if the bot is among them. When somebody has moved it back there, the terminal is told again
   *  why it leaves, and the chat, if it was not told yet. */
  async #leaveSeat(away: Away) {
    if (this.#selfBracket() !== "player") return;
    if ((await this.#switch("spectator")) !== null || !away.left) return;
    this.#sitLine = null;
    this.#tell(away.chat);
  }

  /** Out of the game, as the terminal has just been told in other words. */
  #goAway(until: Away["until"], reason: string, chat = reason) {
    this.#away = { until, reason, chat, left: false };
    this.#sitLine = reason;
    this.#seated = false;
  }

  /** In the game again: the next reason to sit out is told anew. */
  #back() {
    this.#away = this.#sitLine = null;
    this.#told.clear();
  }

  #sayWhy() {
    const reason = this.#away?.reason ?? null;
    if (reason !== null && reason !== this.#sitLine) this.say(`Sitting out: ${reason}.`);
    this.#sitLine = reason;
  }

  #tell(reason: string) {
    if (this.#told.has(reason)) return;
    this.#told.add(reason);
    this.chat(`I sit out: ${reason}.`);
  }

  /** A room without a free seat puts the bot among the spectators: it says so and takes a seat when one is free. It
   *  does not come back by itself when somebody else moved it there. */
  async #checkSeat(room: any, lobby: boolean) {
    const bracket = this.#selfBracket();
    if (this.#away) return;
    if (bracket === "player") {
      if (this.#seatLine) this.say("The bot has a seat now.");
      this.#seated = true;
      this.#seatLine = "";
      this.#seatRefused = -1;
    }
    if (bracket !== "spectator") return;
    if (this.#seated) {
      this.#goAway("moved", 'it was moved to the spectators; "play" asks for its seat again');
      this.say('The bot was moved to the spectators. It plays again when it is moved back; "play" asks for its seat.');
      return;
    }
    const players = room.players.filter((p: any) => p.bracket === "player").length;
    const full = room.userLimit > 0 && players >= room.userLimit;
    let line = "The bot only watches: a round is running. It takes a seat after it.";
    if (full) {
      line = `The bot only watches: the room is full (${players} of ${room.userLimit} players). It takes a free seat.`;
    } else if (lobby) {
      if (this.#seatRefused === players) return;
      const why = await this.#switch("player");
      if (why === null) {
        this.#seatLine ||= "seat";
        return this.#checkSeat(room, lobby);
      }
      this.#seatRefused = players;
      line = `The bot only watches: no seat among the players (${why}). Type "play" to ask again.`;
    }
    if (line === this.#seatLine) return;
    this.#seatLine = line;
    this.say(line);
  }

  /** Moves the bot to a bracket. Null when it is there, else why not. */
  async #switch(bracket: "player" | "spectator"): Promise<string | null> {
    const room = this.room;
    if (!room) return "the bot is in no room.";
    const why = await this.#ask(room.switch(bracket));
    // the library takes any player's move for the answer (classes/room/index.ts switch)
    for (let n = 0; why === null && this.#selfBracket() !== bracket; n++) {
      if (n >= 20 || !this.room) return "TETR.IO did not move it.";
      await pause(50);
    }
    return why;
  }

  /** Out of the game until the user types "play" in the terminal. */
  async #halt(reason: string, chat: string) {
    this.#goAway("play", reason, chat);
    this.player?.finish();
    await (this.#leaving = this.#switch("spectator"));
  }

  /** The command "play": back into the game, or why not. `asked` is what kept the bot out when it was typed: a
   *  warning, "sit" or a stopped bot program that came later, while it waited, stays in force. */
  async #play(from: "terminal" | "chat", asked: Away | null): Promise<string> {
    await this.#leaving;
    const room = this.room;
    if (!room) return "The bot is in no room.";
    const away = this.#away;
    if (away !== asked && away?.until === "play") return `Sitting out: ${away.reason}.`;
    this.#warned = false;
    this.#refused = null; // the lobby may not show what was changed: the next round will tell
    // in a round only the library is asked: the bot program has the round's rules
    const before = away?.until === "playable" ? away.reason : null;
    const reason = this.#inLobby() ? await this.#unsupported(room.options) : (libraryReason(room.options) ?? before);
    if (this.#away !== away) return `Sitting out: ${this.#away?.reason}.`; // a warning or "sit" meanwhile
    this.#away = null;
    this.#seated = false;
    this.#seatRefused = -1;
    if (reason && !this.#inLobby() && this.#selfBracket() === "player") {
      return `Sitting out after this round: ${reason}.`; // the check after it leaves the seat and names the setting
    }
    if (reason) {
      // the answer says it where the command came from
      if (from === "terminal") this.#sitLine = reason;
      else this.#told.add(reason);
      await this.#sitOut(reason);
      this.#seated = true; // it takes its seat when they are playable
      return `Sitting out: ${reason}.`;
    }
    this.#back();
    const why = await this.#switch("player");
    const stopped = this.#away as Away | null;
    if (stopped) return `Sitting out: ${stopped.reason}.`; // as above; the next check leaves the seat
    if (why !== null) return `No seat among the players: ${why}`;
    this.#seated = true;
    return "Playing.";
  }

  /** Why the bot cannot play the lobby's options, or null. */
  async #unsupported(options: Record<string, any>): Promise<string | null> {
    const limit = libraryReason(options);
    if (limit) return limit;
    const r = await this.bot!.rules({ tetrio_options: shown(options), profile: this.level.name });
    if (r?.type === "ready" || r?.reason === "exited") return null;
    return r?.detail ? `the engine does not support: ${r.detail}` : "the bot refused the rules";
  }

  async #gameReady(data: any) {
    const me = data?.players?.find((p: any) => p.userid === this.cfg.userId);
    if (!me || !this.bot || this.#away?.until === "play") return;
    this.#roundNo++;
    if (this.#next) {
      this.level = this.#next;
      this.#next = null;
    }
    this.#restartsThisRound = 0;
    const o = me.options;
    const limit = libraryLimit(o);
    this.#seed = crypto.getRandomValues(new Uint32Array(1))[0];
    let reply = limit ? null : await this.#roundRules(o);
    if (reply?.reason === "exited") {
      // it ended or hung between the rounds: the next one starts with a new one, or the bot sits out
      await this.#botLost();
      if (!this.bot) return;
      reply = await this.#roundRules(o);
    }
    this.cfg.hooks?.onRules?.(o, reply);
    if (limit || reply?.type !== "ready") {
      const why = limit
        ? `${limit} is not supported by the client library`
        : `the engine does not support: ${reply?.detail}`;
      this.#refused = { options: JSON.stringify(this.room?.options), why };
      this.say(`Round ${this.#roundNo}: cannot play (${why}); sitting out from the next round.`);
      this.#tell(why);
      return;
    }
    // `presets` names the room's preset (it is shown below); every other unknown option gets the warning
    const ignored = (reply.ignored ?? []).filter((k: string) => k !== "presets");
    if (ignored.length) this.say(`Warning: options the engine does not know are ignored: ${ignored.join(", ")}.`);
    const players = data.players.length;
    this.say(
      `Round ${this.#roundNo}: ${o.presets ?? "custom"} rules (${o.kickset}, ${o.spinbonuses}, ` +
        `${o.nextcount} previews, ${players} players), level ${this.level.name}.`
    );
    this.#ready = { options: o, gameid: me.gameid };
    this.#begin();
  }

  #roundRules(options: any): Promise<any> {
    return this.bot!.rules({ tetrio_options: shown(options), profile: this.level.name, seed: this.#seed });
  }

  #roundStart(setTick: (f: any) => void, engine: any) {
    // the bot's answer to `rules` may come after the countdown: play from the frame both are there
    this.#started = engine;
    setTick(({ frame }: any) => this.player?.tick(frame) ?? {});
    this.#begin();
  }

  #begin() {
    const game = this.client?.game;
    const ready = this.#ready;
    const engine = this.#started;
    if (!game?.self || !ready || !engine || this.#away?.until === "play") return;
    if (game.self.engine !== engine || game.self.gameid !== ready.gameid) return; // one of them is the last round's
    this.#ready = null;
    this.#started = null;
    const opponents = game.opponents;
    const senders = [...game.rawPlayers]
      .sort((a: any, b: any) => a.naturalorder - b.naturalorder)
      .map((p: any) => p.gameid)
      .filter((id: number) => id !== game.self!.gameid);
    const views = (): OpponentSource[] =>
      opponents.map((p: any) => ({
        gameid: p.gameid,
        engine: p.engine,
        live: p.state === 2,
        alive: !this.#out.has(p.gameid) && !p.engine.toppedOut
      }));
    const self = game.self;
    let changed = -TARGET_COOLDOWN;
    const aim = (kill: boolean, target?: number) => {
      const living = views().filter((o) => o.alive).length;
      const t = targetFor(kill, target, living, !!ready.options.manual_allowed);
      if (!t || !self.canTarget || engine.frame - changed < TARGET_COOLDOWN) return;
      if (JSON.stringify(t) === JSON.stringify(self.target)) return;
      changed = engine.frame;
      self.target = t;
    };
    const player = new RoundPlayer(
      engine,
      ready.options,
      this.level,
      () => this.bot,
      views,
      senders,
      () => void this.#botLost(),
      this.cfg.hooks,
      aim
    );
    this.player = player;
    if (opponents.length) {
      game.spectate(opponents.map((p: any) => p.gameid))?.catch?.(() => {});
    }
  }

  #roundOver(winner: string | null) {
    clearTimeout(this.#overTimer);
    this.#overTimer = null;
    const p = this.player;
    if (!p) return;
    this.player = null;
    p.finish();
    this.bot?.stop();
    const summary = this.#summary(p, winner);
    this.rounds.push({ summary, player: p });
    this.say(summary);
    if (p.unplanned > 0) {
      const why = p.errors.length ? ` (${p.errors[0]})` : "";
      this.say(`Warning: ${p.unplanned} of its ${p.locks.length} pieces locked without a plan${why}.`);
    }
    this.cfg.hooks?.onRound?.(p, summary);
  }

  #summary(p: RoundPlayer, winner: string | null): string {
    const e = (p as any).engine;
    const secs = Math.max(1 / 60, e.frame / 60);
    const attack = e.stats.garbage.attack;
    const pps = e.stats.pieces / secs;
    const apm = (attack / secs) * 60;
    const vs = ((attack + e.stats.garbage.cleared) / secs) * 100;
    const me = this.cfg.userId;
    const mine = this.#wins.get(me) ?? 0;
    const theirs = [...this.#wins.entries()].filter(([k]) => k !== me).reduce((n, [, v]) => n + v, 0);
    const result = winner === me ? "won" : winner || e.toppedOut ? "lost" : "ended";
    return (
      `Round ${this.#roundNo}: ${result}, series ${mine}-${theirs}. ` +
      `PPS ${pps.toFixed(2)}, APM ${apm.toFixed(1)}, VS ${vs.toFixed(1)}. ${letGo(p)}`
    );
  }

  /** The bot program ended, or hung and was stopped (bot.ts): it is started again once per round, then the bot sits
   *  out. One restart at a time: the program's end and a request left open by it both lead here. */
  #botLost(): Promise<void> {
    return (this.#restarting ??= this.#restart().finally(() => (this.#restarting = null)));
  }

  async #restart() {
    if (this.#stopping) return;
    if (this.#restartsThisRound++ < 1) {
      this.say("The bot program stopped: restarting it.");
      try {
        this.bot = await this.cfg.startBot();
        this.#watchBot();
        const o = this.client?.game?.self?.options;
        const reply = o ? await this.#roundRules(o) : null;
        if (reply?.reason !== "exited") return this.player?.botRestarted();
      } catch {
        /* sits out below */
      }
    }
    this.bot = null;
    this.say('The bot program stopped again: sitting out. Type "play" to try again.');
    this.chat("My bot program stopped; I sit out.");
    const why = "my bot program stopped";
    this.#told.add(why);
    await this.#halt('the bot program stopped; "play" starts it again', why);
  }

  #watchBot() {
    const bot = this.bot!;
    bot.exited.then(() => {
      if (this.bot === bot && !this.#stopping && !this.player) {
        // between rounds: start it again before the next one
        void this.#botLost();
      }
    });
  }

  /** Runs one command; the reply line (for the terminal or the chat). */
  async command(text: string, from: "terminal" | "chat"): Promise<string> {
    return this.#command(text, from).catch((e) => `That did not work: ${plain(firstLine(e))}`);
  }

  async #command(text: string, from: "terminal" | "chat"): Promise<string> {
    const [name, ...args] = text.trim().split(/\s+/);
    const arg = args.join(" ");
    const room = this.room;
    switch ((name ?? "").toLowerCase()) {
      case "help":
        return (
          "Commands: level <d|c|b|a|s|ss|u|x or a level name>, game <" + Object.keys(GAMES).join("|") +
          "> (host only), start (host only), sit, play, leave" + (from === "terminal" ? ", quit." : ".")
        );
      case "level": {
        const level = resolveLevel(arg, this.#levels);
        if (!level) return `Unknown level "${arg}".`;
        this.#next = level;
        return `Level ${level.name} from the next round.`;
      }
      case "game": {
        const preset = Object.hasOwn(GAMES, arg.toLowerCase()) ? GAMES[arg.toLowerCase()] : null;
        if (!preset) return `Unknown game "${arg}". Games: ${Object.keys(GAMES).join(", ")}.`;
        if (!room?.isHost) return "Only the room's host can change the game.";
        if (room.state !== "lobby") return "Wait for the round to end.";
        for (const key of ROOM_SETTINGS) if (!this.#sent.some((g) => g[key] === room[key])) this.#own[key] = room[key];
        const settings = gameSettings(preset, this.#own);
        const sent = Object.fromEntries(settings.map((i) => [i.index, i.value]));
        this.#sent.push(sent);
        const why = await this.#ask(room.update(...(settings as any[])));
        if (why === null) this.#sent = [sent];
        // the terminal is told again why the bot sits out, if it does
        this.#sitLine = null;
        void this.#checkLobby();
        return why === null ? `Game set to ${preset}.` : `The game was not changed: ${why}`;
      }
      case "start": {
        if (!room?.isHost) return "Only the room's host can start.";
        const why = await this.#ask(room.start());
        return why === null ? "Starting." : `Not started: ${why}`;
      }
      case "sit": {
        this.#goAway("play", 'it was told to ("sit"); "play" brings it back', "my owner told me to");
        const why = await (this.#leaving = this.#switch("spectator"));
        return why === null ? "Sitting out." : `Still among the players: ${why}`;
      }
      case "play": {
        if (this.#warned && from === "chat") return 'The bot stopped after a warning: type "play" in its terminal.';
        const asked = this.#away;
        if (!this.bot) {
          this.bot = await this.cfg.startBot();
          this.#watchBot();
        }
        return this.#inTurn(() => this.#play(from, asked));
      }
      case "leave":
        void this.stop(0, "Leaving the room.");
        return "Bye.";
      case "quit":
        if (from !== "terminal") return "";
        void this.stop(0, "Quitting.");
        return "Bye.";
      default:
        return from === "terminal" ? `Unknown command "${name}". Type "help".` : "";
    }
  }

  async #leave() {
    const room = this.room;
    if (!room || this.#closed !== null) return;
    await Promise.race([room.leave().catch(() => {}), pause(2000)]);
  }

  /** Leaves the room, closes the connection and the bot. */
  async stop(code: number, why?: string) {
    if (this.#stopping) return;
    this.#stopping = true;
    if (why) this.say(why);
    this.player?.finish();
    clearTimeout(this.#chatTimer);
    await this.#leave();
    await this.client?.destroy().catch(() => {});
    clearTimeout(this.#overTimer);
    this.cfg.closeSockets?.();
    this.bot?.close();
    this.#done(code);
  }
}

/** "Let go: 3 T-spins, 1 quad, 1 finishing attack; 2 weak placements; 5 early line clears." from the moves'
 *  `move_info.missed`. A finishing blow is let go by one decision, move after move while it is on: moves in a row that
 *  report it count once (as in the arena). */
export function letGo(p: { records: Pick<PieceRecord, "piece" | "missed">[] }): string {
  const counts = new Map<string, number>();
  const count = (kind: string) => counts.set(kind, (counts.get(kind) ?? 0) + 1);
  const list = (kinds: string[]) =>
    kinds.flatMap((k) => {
      const n = counts.get(k);
      return n ? [`${n} ${k}${n === 1 ? "" : "s"}`] : [];
    });
  let finish = NaN; // the piece of the last move that let a finishing blow go
  for (const { piece, missed: m } of p.records) {
    if (!m) continue;
    if (m.what === "placement") count("weak placement");
    else if (m.what === "skim") count("early line clear");
    else if (m.what === "finish") {
      if (piece !== finish + 1) count("finishing attack");
      finish = piece;
    } else if (m.all_clear) count("all clear");
    else if (m.spin && m.spin !== "none") count(m.piece === "T" ? "T-spin" : "spin");
    else count(m.lines === 4 ? "quad" : `${m.lines}-line clear`);
  }
  const others = ["weak placement", "early line clear"];
  const chances = list([...counts.keys()].filter((k) => !others.includes(k)));
  const parts = [chances.join(", "), ...list(others)].filter(Boolean);
  return parts.length ? `Let go: ${parts.join("; ")}.` : "Let go: nothing.";
}
