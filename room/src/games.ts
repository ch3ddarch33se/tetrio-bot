// `game <name>`: the library's room presets (src/classes/room/presets.ts), made complete. A preset lists only some of
// the options and the library sends only those (`Room.usePreset`): the rest would stay as the game before left them.
import { roomConfigPresets } from "@haelp/teto/src/classes/room/presets.ts";

/** The names of the command and the library's presets. */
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

type Value = string | number | boolean;

/** The default of every option that some preset lists and another does not, by where the library's source (the
 *  package's folder src) has it. */
const DEFAULTS: Record<string, Value> = {
  // classes/room/presets.ts, "tetra league (season 1)": league without the rules that these options brought
  "options.b2bcharging": false,
  "options.allclear_garbage": 10,
  "options.allclear_b2b": 0,
  "options.openerphase": 0,
  "options.garbagespecialbonus": false,
  "options.roundmode": "down",
  // the same file, "enforced delays"
  "options.garbageentry": "instant",
  // the same file, "classic"
  "options.messiness_inner": 0,
  // engine/garbage/index.ts, constructor of `GarbageQueue`: 0 is no cap
  "options.garbageabsolutecap": 0,
  // DECISION: of the others the source has only names and types (types/game.ts). These are the defaults of TETR.IO's
  // own list of options, as our engine reads it (crates/engine/src/tetrio.rs, NOTES.md §2.8); that list has the same
  // values for all the options above
  "options.messiness_change": 1,
  "options.garbagequeue": false,
  "options.garbagetargetbonus": "none",
  "options.garbageare": 5,
  "options.garbageattackcap": 0
};

/** What the room has besides options that some games change: the player limit and the music. They have no default: a
 *  game that does not set them gives the room its own back. */
export const ROOM_SETTINGS = ["userLimit", "gamebgm"] as const;
export type RoomSettings = Partial<Record<(typeof ROOM_SETTINGS)[number], Value>>;

/** All that `game` sends for a preset: what the preset lists, and of everything that other presets list the default,
 *  or the room's `own` value (left out if it is not known). */
export function gameSettings(preset: string, own: RoomSettings): { index: string; value: Value }[] {
  const listed = (roomConfigPresets as Record<string, { index: string; value: Value }[]>)[preset];
  const rest = Object.entries({ ...DEFAULTS, ...own })
    .filter(([index, value]) => value !== undefined && !listed.some((i) => i.index === index))
    .map(([index, value]) => ({ index, value }));
  return [...listed, ...rest];
}
