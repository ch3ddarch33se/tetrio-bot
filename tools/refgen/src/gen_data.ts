import { E, KD, REF_SOURCE } from "./ref";
import { PIECES } from "./util";

export function genData() {
  const kicktables: Record<string, any> = {};
  for (const name of Object.keys(KD.kicks)) {
    const t = KD.kicks[name];
    const out: Record<string, any> = {};
    for (const k of Object.keys(t)) {
      if (k === "colorMap" || k === "preview_overrides") continue;
      out[k] = t[k];
    }
    kicktables[name] = out;
  }

  const tetrominoes: Record<string, any> = {};
  for (const p of PIECES) {
    const m = E.tetrominoes[p].matrix;
    tetrominoes[p] = {
      w: m.w,
      h: m.h,
      dx: m.dx,
      dy: m.dy,
      cells: m.data.map((rot: number[][]) => rot.map((c) => [c[0], c[1]]))
    };
  }

  return {
    meta: {
      source: REF_SOURCE,
      note:
        "Static data dumped verbatim from triangle.js. Kick offsets are [dx, dy] with dy pointing DOWN (engine: newY = y - dy). Tetromino cells are [bx, by]; absolute cell = (x + bx, floor(y) - by). Spawn: x = floor(width/2 - w/2), y = height + 2.04, rotation = spawn_rotation[piece] ?? 0."
    },
    kicktables,
    tetrominoes,
    cornerTable: KD.cornerTable,
    spinbonusRules: KD.spinbonusRules,
    garbageData: E.garbageData
  };
}
