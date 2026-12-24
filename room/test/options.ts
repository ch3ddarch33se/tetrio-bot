// Game options for the stand-in server. A room starts from the client engine's defaults (the defaults the engine's
// importer reads, crates/engine/src/tetrio.rs, = TETR.IO's OptionsList) and a room preset pushes its listed options
// on top, as `Room.usePreset` does (`room.setconfig` items `options.<key>`, library classes/room/presets.ts).
// The server sends a player the room's options plus seed, gameid, username and the player's handling
// (`game.ready` players[].options, library types/game.ts ReadyOptions). Not the real server's option set.
import { roomConfigPresets } from "@haelp/teto/src/classes/room/presets.ts";

export type Options = Record<string, any>;

export const ENGINE_DEFAULTS: Options = {
  version: 19,
  seed_random: false,
  allclear_b2b: 0,
  allclear_b2b_dupes: true,
  allclear_b2b_sends: false,
  allclear_charges: false,
  allclear_garbage: 10,
  allclears: true,
  allow180: false,
  allow_harddrop: true,
  are: 0,
  b2bchaining: false,
  b2bcharge_at: 4,
  b2bcharge_base: 0,
  b2bcharging: false,
  b2bextras: false,
  bagtype: "7-bag",
  boardheight: 20,
  boardwidth: 10,
  can_retry: false,
  can_undo: false,
  clutch: true,
  combotable: "multiplier",
  countdown: false,
  countdown_count: 3,
  countdown_interval: 1000,
  display_hold: true,
  display_next: true,
  display_shadow: true,
  g: 0.02,
  garbageabsolutecap: 0,
  garbageare: 5,
  garbageattackcap: 0,
  garbageblocking: "combo blocking",
  garbagecap: 8,
  garbagecapincrease: 0,
  garbagecapmargin: 0,
  garbagecapmax: 40,
  garbageentry: "instant",
  garbageholesize: 1,
  garbageincrease: 0,
  garbagemargin: 0,
  garbagemultiplier: 1,
  garbagephase: 0,
  garbagequeue: false,
  garbagespecialbonus: false,
  garbagespeed: 20,
  garbagetargetbonus: "none",
  gincrease: 0,
  gmargin: 0,
  gravitymay20g: true,
  hasgarbage: false,
  infinite_hold: false,
  infinite_movement: false,
  kickset: "SRS+",
  lineclear_are: 0,
  locktime: 30,
  lockresets: 15,
  manual_allowed: true,
  messiness_center: false,
  messiness_change: 1,
  messiness_inner: 0,
  messiness_nosame: false,
  messiness_timeout: 0,
  new_payback: false,
  nextcount: 5,
  nolockout: false,
  openerphase: 0,
  passthrough: "zero",
  precountdown: 0,
  prestart: 0,
  room_handling: false,
  room_handling_arr: 2,
  room_handling_das: 10,
  room_handling_sdf: 6,
  roundmode: "down",
  spinbonuses: "T-spins",
  stock: 0,
  stride: false,
  usebombs: false
};

export const PRESETS = Object.keys(roomConfigPresets);

/** The room options of a fresh room with `preset` applied (`options.*` items only). */
export function roomOptions(preset: string = "default"): Options {
  const items = (roomConfigPresets as Record<string, { index: string; value: any }[]>)[preset];
  if (!items) throw new Error(`no preset ${preset}`);
  const out: Options = { ...ENGINE_DEFAULTS };
  for (const { index, value } of items) {
    if (index.startsWith("options.")) out[index.slice(8)] = value;
  }
  // assumption: the server adds allclear_b2b_sends true / allclear_b2b_dupes false to every room and its options
  // show them (NOTES.md §2.3 DECISION, seen in custom-room and Tetra League replays; engine presets.rs)
  return { ...out, allclear_b2b_sends: true, allclear_b2b_dupes: false };
}

/** The options the server sends one player for one game (types/game.ts ReadyOptions). */
export function readyOptions(
  room: Options,
  player: { seed: number; gameid: number; username: string; handling: Options }
): Options {
  // assumption: a versus room's players get hasgarbage true (types/game.ts ReadyOptions has the key; the importer's
  // default, the client's single-player default, is false)
  return { ...room, hasgarbage: true, ...player };
}
