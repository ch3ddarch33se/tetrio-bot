import { E } from "./ref";

const LINES = [0, 1, 2, 3, 4, 5, 6, 7];
const SPINS = ["none", "mini", "normal"];
const B2B = Array.from({ length: 41 }, (_, i) => i);
const COMBO = Array.from({ length: 31 }, (_, i) => i);
const TABLES = ["none", "multiplier", "classic guideline", "modern guideline"];
const CHAINING = [false, true];
const TARGET = ["none", "normal", "offensive", "defensive"];
const ENEMIES = [0, 1, 2, 3, 4, 5, 6, 7];
const PIECES = ["t", "i"];
const SPINBONUS = ["handheld", "all-mini+"];

/**
 * Evaluates garbageCalcV2 over the full grid, verifies that the target-bonus and
 * (piece, spinBonuses) dimensions are separable exactly as stated in the meta, and
 * stores the remaining core grid. The verification makes the compression lossless.
 */
export function genDamage() {
  const calc = (lines: number, spin: string, b2b: number, combo: number, table: string, chaining: boolean, target: string, enemies: number, piece: string, sb: string) =>
    E.garbageCalcV2(
      { lines, spin, piece, b2b, combo, enemies },
      { spinBonuses: sb, comboTable: table, garbageTargetBonus: target, b2b: { chaining, charging: false } }
    );

  // core[chaining][table][lines][spin][b2b][combo]: piece "t" (any spinBonuses) or spinBonuses != "handheld"
  // handheldNonT[chaining][table][lines][spin-1][b2b][combo]: non-T piece with "handheld", spin in {mini, normal}
  const grid = (piece: string, spins: string[]) =>
    CHAINING.map((ch) =>
      TABLES.map((tb) =>
        LINES.map((l) =>
          spins.map((sp) => B2B.map((b) => COMBO.map((c) => calc(l, sp, b, c, tb, ch, "none", 0, piece, "handheld").garbage)))
        )
      )
    );
  const core = grid("t", SPINS);
  const handheldNonT = grid("i", SPINS.slice(1));
  const lookup = (variant: number, ci: number, ti: number, li: number, si: number, b: number, c: number) =>
    variant === 1 && si > 0 ? handheldNonT[ci][ti][li][si - 1][b][c] : core[ci][ti][li][si][b][c];

  const targetBonus = (e: number) => [0, 0, 1, 3, 5, 7, 9, 9][e];
  let checked = 0;
  for (const [ci, ch] of CHAINING.entries())
    for (const [ti, tb] of TABLES.entries())
      for (const [li, l] of LINES.entries())
        for (const [si, sp] of SPINS.entries())
          for (const b of B2B)
            for (const c of COMBO)
              for (const piece of PIECES)
                for (const sb of SPINBONUS) {
                  const variant = piece !== "t" && sb === "handheld" ? 1 : 0;
                  const g0 = lookup(variant, ci, ti, li, si, b, c);
                  for (const target of TARGET)
                    for (const e of ENEMIES) {
                      const r = calc(l, sp, b, c, tb, ch, target, e, piece, sb);
                      checked++;
                      const active = l > 0 && target !== "none";
                      const eg = active && target === "normal" ? g0 + targetBonus(e) : g0;
                      const eb = active && target !== "normal" ? targetBonus(e) : 0;
                      if (r.garbage !== eg || r.bonus !== eb)
                        throw new Error(`damage grid not separable at ${[l, sp, b, c, tb, ch, target, e, piece, sb]}`);
                    }
                }

  return {
    data: {
      meta: {
        function: "garbageCalcV2({lines, spin, piece, b2b, combo, enemies}, {spinBonuses, comboTable, garbageTargetBonus, b2b: {chaining, charging: false}})",
        index:
          "core[chaining][comboTable][lines][spin][b2b][combo] = result.garbage (garbageTargetBonus 'none') for piece 't' (any spinBonuses) and for any piece with spinBonuses 'all-mini+'. handheldNonT[chaining][comboTable][lines][spin-1][b2b][combo] = same for a non-T piece with spinBonuses 'handheld' and spin in {mini, normal}; for spin 'none' the non-T handheld value equals core.",
        dims: { chaining: CHAINING, comboTable: TABLES, lines: LINES, spin: SPINS, b2b: B2B, combo: COMBO },
        fullGrid: { garbageTargetBonus: TARGET, enemies: ENEMIES, piece: PIECES, spinBonuses: SPINBONUS, evaluated: checked },
        targetBonusByEnemies: ENEMIES.map(targetBonus),
        reconstruction:
          "For every point of the full grid (verified exhaustively by the generator): if lines > 0 and target == 'normal': garbage = core + targetBonusByEnemies[enemies] (f64 add), bonus = 0; if lines > 0 and target in {offensive, defensive}: garbage = core, bonus = targetBonusByEnemies[enemies]; otherwise garbage = core, bonus = 0."
      },
      core,
      handheldNonT
    },
    summary: `${checked} grid points verified; ${2 * 4 * 8 * 5 * 41 * 31} stored values`
  };
}
