// Which room settings the bot plays. Every key it sends is worked out on the client library's engine, so it plays only
// settings that engine is shown to play as the game does: test/settings.test.ts plays games on it with every value
// below, alone and mixed, and our own engine (checked against real games, NOTES.md §2) must replay each of them
// exactly. Any other value of a setting that shapes play is a reason to sit out. A setting our importer does not know
// (crates/engine/src/tetrio.rs) is not in the table: the round is played with a warning (room.ts).
import { HANDLING } from "./keys";

/** The values a setting may have: a list, a range of numbers, or any (it has no effect while the others in the table
 *  keep to theirs). */
export type Allowed = readonly unknown[] | { min: number; max: number; step?: number } | "any";

const ON_OFF = [true, false];
const FRAMES = { min: 0, max: 1e9, step: 1 };
const SHARE = { min: 0, max: 1 };

/** Every setting the importer reads, in the order the reasons are looked for. */
export const PLAYED: Record<string, Allowed> = {
  // the library has no entry delays, no delayed garbage entry, no NRS / ARS / ASC rotation, no level gravity and no
  // Quick Play (its engine/index.ts)
  are: [0],
  lineclear_are: [0],
  garbageentry: ["instant"],
  garbageare: "any",
  garbagearebump: "any",
  garbagephase: [0],
  kickset: ["SRS+", "SRS", "SRS-X", "TETRA-X"],
  zenith: [false],
  zenith_mods: "any",
  zenith_expert: [false],
  zenith_doublehole: [false],
  zenith_volatile: [false],
  zenith_gravity: [false],
  zenith_messy: [false],
  zenith_allspin: [false],
  zenith_duo: [false],
  zenith_ally: "any",
  zenith_allyexpert: [false],
  zenith_isshadowedside: [false],
  TEMP_zenith_rng: [false],
  TEMP_zenith_grace: "any",
  levels: [false],
  startinglevel: "any",
  levelspeed: "any",
  levelstatic: "any",
  levelstaticspeed: "any",
  levelgbase: "any",
  levelgspeed: "any",
  room_handling: [false],
  room_handling_das: "any",
  room_handling_arr: "any",
  room_handling_sdf: "any",
  // it ends the game at the first top-out and starts with an empty board; I and O spawn a column off on odd widths
  stock: [0],
  infinite_stock: [false],
  map: [""],
  boardwidth: { min: 4, max: 20, step: 2 },
  boardheight: { min: 8, max: 40, step: 1 },
  boardbuffer: [20],
  objective_type: ["none"],
  objective_count: "any",
  objective_time: "any",
  mission_type: ["mission", "mission_free", "mission_versus", "mission_league"],
  // the queue and the hold
  bagtype: ["7-bag", "14-bag", "classic", "pairs", "total mayhem", "7+1-bag", "7+2-bag", "7+x-bag"],
  no_szo: [false],
  nextcount: { min: 1, max: 6, step: 1 },
  display_hold: ON_OFF,
  infinite_hold: ON_OFF,
  // the falling piece
  g: { min: 0, max: 40 },
  gincrease: SHARE,
  gmargin: FRAMES,
  gravitymay20g: ON_OFF,
  locktime: { min: 1, max: 600 },
  lockresets: { min: 0, max: 30, step: 1 },
  infinite_movement: ON_OFF,
  allow180: ON_OFF,
  allow_harddrop: ON_OFF,
  clutch: ON_OFF,
  nolockout: ON_OFF,
  // the attack
  spinbonuses: ["T-spins", "T-spins+", "all", "all+", "all-mini", "all-mini+", "mini-only", "handheld", "none"],
  combotable: ["multiplier", "none", "classic guideline", "modern guideline"],
  b2bchaining: ON_OFF,
  b2bcharging: ON_OFF,
  b2bcharge_at: { min: 0, max: 10, step: 1 },
  b2bcharge_base: { min: 0, max: 10, step: 1 },
  b2bextras: [false],
  allclears: ON_OFF,
  allclear_garbage: { min: 0, max: 100, step: 1 },
  allclear_b2b: { min: 0, max: 100, step: 1 },
  allclear_b2b_dupes: "any", // with `allclear_b2b` only: see `libraryLimit`
  allclear_b2b_sends: "any",
  allclear_charges: [false],
  // the garbage; the library does not model the target bonus, which acts with three or more players
  hasgarbage: ON_OFF,
  garbagemultiplier: { min: 0, max: 100 },
  garbageincrease: SHARE,
  garbagemargin: FRAMES,
  garbagecap: { min: 0, max: 100 },
  garbagecapincrease: SHARE,
  garbagecapmargin: FRAMES,
  garbagecapmax: { min: 0, max: 100 },
  garbageabsolutecap: [0],
  garbageattackcap: [0],
  garbagespeed: { min: 1, max: 600, step: 1 },
  garbageholesize: { min: 1, max: 4, step: 1 },
  garbageblocking: ["combo blocking"],
  garbagetargetbonus: ["none"],
  garbagespecialbonus: ON_OFF,
  garbagequeue: [false],
  garbagefavor: [0],
  messiness_change: SHARE,
  messiness_inner: SHARE,
  messiness_nosame: ON_OFF,
  messiness_center: ON_OFF,
  messiness_timeout: [0],
  roundmode: ["down", "rng"],
  openerphase: { min: 0, max: 1000, step: 1 },
  passthrough: ["zero", "limited", "consistent", "full"],
  receivemultiplier: [1],
  cancelmultiplier: [1],
  usebombs: [false],
  manual_allowed: ON_OFF,
  new_payback: ON_OFF,
  // our engine refuses other values itself
  version: "any",
  gameid: "any",
  shielded: "any",
  void_holes: [0],
  score: [0],
  can_undo: [false],
  masterlevels: [false],
  survivalmode: ["none"],
  tutorial: [false],
  usezenconfig: [false],
  zenlevels: [false],
  retryisclear: [false],
  topoutisclear: [false]
};

/** Plain words for the settings a room's host is likely to change. */
const WORDS: Record<string, string> = {
  are: "entry delay",
  lineclear_are: "line clear delay",
  garbageentry: "garbage entry",
  kickset: "rotation system",
  zenith: "Quick Play rules",
  levels: "level gravity",
  room_handling: "room handling",
  stock: "extra lives",
  infinite_stock: "endless lives",
  map: "a starting board",
  boardwidth: "board width",
  boardheight: "board height",
  garbageblocking: "garbage blocking",
  garbagetargetbonus: "targeting bonus",
  usebombs: "bombs",
  messiness_timeout: "garbage hole time limit",
  spinbonuses: "spin bonuses"
};

export function allows(allowed: Allowed, value: unknown): boolean {
  if (allowed === "any") return true;
  if (Array.isArray(allowed)) return allowed.includes(value);
  const { min, max, step } = allowed as { min: number; max: number; step?: number };
  return typeof value === "number" && value >= min && value <= max && (!step || value % step === 0);
}

/** Why the bot sits out under a room's options, or null. `lobby`: the options as the lobby shows them, which may lack
 *  some (the library's note on `room.options`, classes/room/index.ts); `game.ready` carries them all. */
export function libraryLimit(o: Record<string, any>, lobby = false): string | null {
  for (const [key, allowed] of Object.entries(PLAYED)) {
    const value = o[key];
    if (value === undefined || allows(allowed, value)) continue;
    const setting = `${key} ${String(value).slice(0, 20)}`;
    return WORDS[key] ? `${WORDS[key]} (${setting})` : setting;
  }
  // 20G begins above the board's height in the library and at it in the game (engine/index.ts #is20G `>`; src: TETR.IO
  // client Is20G `>=`, crates/engine/src/game.rs), with a held soft drop too: that is how a piece spawns when the last
  // one was locked without a hard drop
  const [g, height] = [o.g ?? 0, o.boardheight ?? 20];
  const falls = o.allow_harddrop === false ? [g, g * HANDLING.sdf] : [g];
  if (o.gravitymay20g !== false && falls.includes(height)) return `gravity (g ${g})`;
  // the library adds allclear_b2b instead of the clear's own B2B step and always sends (engine/index.ts #lock):
  // allclear_b2b_dupes false and allclear_b2b_sends true, which the server sets in rooms (NOTES.md §2.3)
  if ((o.allclear_b2b ?? 0) > 0) {
    const known = (k: string) => !lobby || o[k] !== undefined;
    if (known("allclear_b2b_dupes") && o.allclear_b2b_dupes !== false) return "allclear_b2b_dupes";
    if (known("allclear_b2b_sends") && o.allclear_b2b_sends !== true) return "allclear_b2b_sends off";
  }
  return null;
}
