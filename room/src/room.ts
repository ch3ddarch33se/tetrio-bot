// The connector: signs in with the bot account (after account.ts confirmed it), joins or hosts one custom room and
// plays there at the chosen level. Commands come from the terminal and, with a leading "!", from the room chat of
// one named player (`owner`); any other chat is ignored, never run, evaluated or passed on.
// The client class without the package's entry point: that one asks registry.npmjs.org for a newer version on import.
import { Client } from "@haelp/teto/src/classes/client/index.ts";
import { GarbageQueue } from "@haelp/teto/src/engine/garbage/index.ts";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import type { BotLink } from "./bot";
import { HANDLING } from "./keys";
import type { OpponentSource } from "./observe";
import { RoundPlayer, type Level, type RoundHooks } from "./play";
import { fixGarbageOrder } from "./garbage";

fixGarbageOrder(GarbageQueue);

/** `game <name>`: the library's room presets (classes/room/presets.ts). */
export const GAMES: Record<string, string> = {
  league: "tetra league",
  league1: "tetra league (season 1)",
  classic: "classic",
  arcade: "arcade",
  delays: "enforced delays",
  quickplay: "quickplay",
  "4wide": "4wide",
  royale: "100 battle royale",
  bombs: "bombs",
  default: "default"
};

const KICKSETS = ["SRS", "SRS+", "SRS-X", "TETRA-X"];

/** Settings the client library's engine does not play like the game (its engine/index.ts: no entry delays, no
 *  delayed garbage entry, no NRS / ARS / ASC rotation, no level gravity, no Quick Play; refgen notes in
 *  tools/refgen/src/main.ts). Keys sent from its prediction would land elsewhere on the server, so the bot sits out.
 *  Null when the library models every setting. */
export function libraryLimit(o: Record<string, any>): string | null {
  const on = (k: string, dflt: any) => o[k] !== undefined && o[k] !== dflt;
  if (on("are", 0)) return `entry delay (are ${o.are})`;
  if (on("lineclear_are", 0)) return `line clear delay (lineclear_are ${o.lineclear_are})`;
  if (on("garbageentry", "instant")) return `garbage entry "${o.garbageentry}"`;
  if (o.kickset !== undefined && !KICKSETS.includes(o.kickset)) return `rotation system ${o.kickset}`;
  if (on("zenith", false)) return "Quick Play rules";
  if (on("levels", false)) return "level gravity (levels)";
  if (on("room_handling", false)) return "room handling";
  if (on("b2bextras", false)) return "b2bextras";
  if (on("garbagefavor", 0)) return "garbagefavor";
  if (on("garbagephase", 0)) return "garbagephase";
  if (on("garbageattackcap", 0)) return "garbageattackcap";
  if (on("receivemultiplier", 1)) return "receivemultiplier";
  if (on("cancelmultiplier", 1)) return "cancelmultiplier";
  if (on("allclear_charges", false)) return "allclear_charges";
  // the library adds allclear_b2b instead of the clear's own B2B step and always sends (engine/index.ts #lock):
  // allclear_b2b_dupes false and allclear_b2b_sends true, which the server sets in rooms (NOTES.md §2.3)
  if ((o.allclear_b2b ?? 0) > 0 && o.allclear_b2b_dupes !== false) return "allclear_b2b_dupes";
  if ((o.allclear_b2b ?? 0) > 0 && o.allclear_b2b_sends !== true) return "allclear_b2b_sends off";
  return null;
}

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
    if (table[candidate]) return { name: candidate, ...table[candidate] };
  }
  return null;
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
  #sitReason: string | null = null;
  #sitByUs = false;
  #restartsThisRound = 0;
  #chatQueue: string[] = [];
  #chatTimer: any = null;
  #lastChat = 0;
  #wins = new Map<string, number>();
  #roundNo = 0;
  #ready: { options: any } | null = null;
  #started: any = null;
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

  /** Signs in, starts the bot and enters the room. Throws (with a message for the user) when it cannot. */
  async connect() {
    const { cfg } = this;
    this.bot = await cfg.startBot();
    this.#watchBot();
    const client = await Client.create({
      token: cfg.token,
      game: { handling: { ...HANDLING }, spectatingStrategy: "instant" },
      ribbon: { transport: "json", logging: "none" }
    } as any);
    this.client = client;
    if (client.user.role !== "bot" || client.user.id !== cfg.userId) {
      await this.stop(1, "TETR.IO does not report this account as the bot account that was checked; stopping.");
      return;
    }
    client.on("client.dead", () => {
      if (!this.#stopping) void this.stop(1, "The connection to TETR.IO ended.");
    });
    const room = cfg.host ? await client.rooms.create("private") : await client.rooms.join(cfg.room!);
    if (room.type !== "custom") {
      await this.#leave();
      const why = `Room ${room.id} is not a custom room (type "${room.type}"). The bot plays custom rooms only.`;
      await this.stop(1, why);
      return;
    }
    this.#listen(client);
    this.say(cfg.host ? `Hosting room ${room.id}. Share this code: ${room.id}` : `Joined room ${room.id}.`);
    this.say(`Level ${this.level.name}. Type "help" for commands.`);
    await this.#checkLobby();
  }

  say(line: string) {
    this.cfg.out(line);
  }

  /** One chat line, at most one per `chatGap` ms; lines beyond five waiting are dropped. */
  chat(line: string) {
    if (this.#chatQueue.length >= 5) return;
    this.#chatQueue.push(line.slice(0, 200));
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
    client.on("game.ready", (data: any) => void this.#gameReady(data));
    client.on("client.game.round.start", ([setTick, engine]: any) => this.#roundStart(setTick, engine));
    // the library: game.replay.end (this player topped out) → client.game.over "finish"; game.score / game.end →
    // client.game.round.end (winner); game.abort, leaving → client.game.over. The summary waits for the winner.
    client.on("client.game.over", (o: any) => {
      this.player?.finish();
      if (o?.reason !== "finish") this.#roundOver(null);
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

  /** In the lobby: sit out while the room's settings are ones the bot cannot play, come back when they change. */
  async #checkLobby() {
    const room = this.room;
    if (!room || room.state !== "lobby" || !this.bot) return;
    const reason = await this.#unsupported(room.options);
    if (reason && this.#selfBracket() === "player") {
      this.#sitReason = reason;
      this.#sitByUs = true;
      await room.switch("spectator").catch(() => {});
      this.say(`Sitting out: ${reason}.`);
      this.chat(`I sit out: ${reason}.`);
    } else if (!reason && this.#sitReason) {
      this.#sitReason = null;
      if (this.#sitByUs && this.#selfBracket() === "spectator") {
        await room.switch("player").catch(() => {});
        this.say("The settings are playable again: back in.");
      }
      this.#sitByUs = false;
    }
  }

  /** Why the bot cannot play these options, or null. */
  async #unsupported(options: Record<string, any>): Promise<string | null> {
    const limit = libraryLimit(options);
    if (limit) return `${limit} is not supported by the client library`;
    const r = await this.bot!.rules({ tetrio_options: options, profile: this.level.name });
    if (r?.type === "ready") return null;
    return r?.detail ? `the engine does not support: ${r.detail}` : "the bot refused the rules";
  }

  async #gameReady(data: any) {
    const me = data?.players?.find((p: any) => p.userid === this.cfg.userId);
    if (!me || !this.bot) return;
    this.#roundNo++;
    if (this.#next) {
      this.level = this.#next;
      this.#next = null;
    }
    this.#restartsThisRound = 0;
    const o = me.options;
    const limit = libraryLimit(o);
    const reply = limit ? null : await this.bot.rules({ tetrio_options: o, profile: this.level.name });
    this.cfg.hooks?.onRules?.(o, reply);
    if (limit || reply?.type !== "ready") {
      const why = limit
        ? `${limit} is not supported by the client library`
        : `the engine does not support: ${reply?.detail}`;
      this.#sitReason = why;
      this.say(`Round ${this.#roundNo}: cannot play (${why}); sitting out from the next round.`);
      this.chat(`I sit out: ${why}.`);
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
    this.#ready = { options: o };
    this.#begin();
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
    if (!game?.self || !ready || !engine || game.self.engine !== engine) return;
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
        alive: p.state !== 2 || !p.engine.toppedOut
      }));
    const player = new RoundPlayer(
      engine,
      ready.options,
      this.level,
      () => this.bot,
      views,
      senders,
      () => void this.#botLost(),
      this.cfg.hooks
    );
    this.player = player;
    if (opponents.length) {
      game.spectate(opponents.map((p: any) => p.gameid))?.catch?.(() => {});
    }
  }

  #roundOver(winner: string | null) {
    const p = this.player;
    if (!p) return;
    this.player = null;
    p.finish();
    this.bot?.stop();
    const summary = this.#summary(p, winner);
    this.rounds.push({ summary, player: p });
    this.say(summary);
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

  async #botLost() {
    if (this.#stopping) return;
    if (this.#restartsThisRound >= 1) {
      this.bot = null;
      this.player?.finish();
      this.#sitReason = "the bot program stopped twice";
      this.#sitByUs = false;
      this.say("The bot program stopped again: sitting out. Type \"play\" to try again.");
      this.chat("My bot program stopped; I sit out.");
      await this.room?.switch("spectator").catch(() => {});
      return;
    }
    this.#restartsThisRound++;
    this.say("The bot program stopped: restarting it.");
    try {
      this.bot = await this.cfg.startBot();
      this.#watchBot();
      const o = this.client?.game?.self?.options;
      if (o) await this.bot.rules({ tetrio_options: o, profile: this.level.name });
      this.player?.botRestarted();
    } catch {
      this.bot = null;
      await this.#botLost();
    }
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
        const preset = GAMES[arg.toLowerCase()];
        if (!preset) return `Unknown game "${arg}". Games: ${Object.keys(GAMES).join(", ")}.`;
        if (!room?.isHost) return "Only the room's host can change the game.";
        if (room.state !== "lobby") return "Wait for the round to end.";
        await room.usePreset(preset as any);
        return `Game set to ${preset}.`;
      }
      case "start":
        if (!room?.isHost) return "Only the room's host can start.";
        await room.start().catch(() => {});
        return "Starting.";
      case "sit":
        this.#sitByUs = false;
        await room?.switch("spectator").catch(() => {});
        return "Sitting out.";
      case "play":
        if (!this.bot) {
          this.bot = await this.cfg.startBot();
          this.#watchBot();
        }
        this.#sitReason = null;
        await room?.switch("player").catch(() => {});
        return "Playing.";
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
    if (!room) return;
    await Promise.race([room.leave().catch(() => {}), new Promise((r) => setTimeout(r, 2000))]);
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
    this.cfg.closeSockets?.();
    this.bot?.close();
    this.#done(code);
  }
}

/** "Let go: 3 T-spins, 1 quad; 2 weak placements." from the moves' `move_info.missed` (R2 part A). */
export function letGo(p: RoundPlayer): string {
  const counts = new Map<string, number>();
  let weak = 0;
  let finishes = 0;
  for (const r of p.records) {
    const m = r.missed;
    if (!m) continue;
    if (m.what === "placement") weak++;
    else if (m.what === "finish") finishes++;
    else {
      const kind = m.all_clear
        ? "all clear"
        : m.spin && m.spin !== "none"
          ? m.piece === "T"
            ? "T-spin"
            : "spin"
          : m.lines === 4
            ? "quad"
            : `${m.lines}-line clear`;
      counts.set(kind, (counts.get(kind) ?? 0) + 1);
    }
  }
  const chances = [...counts.entries()].map(([k, n]) => `${n} ${n === 1 ? k : `${k}s`}`);
  if (finishes) chances.push(`${finishes} ${finishes === 1 ? "finish" : "finishes"}`);
  const parts = [chances.join(", "), weak ? `${weak} weak placement${weak === 1 ? "" : "s"}` : ""].filter(Boolean);
  return parts.length ? `Let go: ${parts.join("; ")}.` : "Let go: nothing.";
}
