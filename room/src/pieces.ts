// Pieces and boards between the client library's engine and TBP (crates/bot/src/tbp.rs).
// Library: `board.state[y][x]`, y = 0 the bottom row, cells null or {mino}; a falling piece's cells are
// (location x + bx, floor(location y) − by) for its rotation's blocks (library engine/utils/tetromino, the same
// formula as tools/refgen). TBP: rows bottom first, a location is the piece centre per the TBP spec.

export type Cell = [number, number];
export type Orientation = "north" | "east" | "south" | "west";
export const ORIENTATIONS: Orientation[] = ["north", "east", "south", "west"];

export interface Location {
  type: string;
  orientation: Orientation;
  x: number;
  y: number;
}

/** Cells of a TBP location relative to its centre (y up), as `spec_cells` in tbp.rs.
 *  src: tbp-spec text/0000-mvp.md "A piece location" */
export function specCells(piece: string, o: Orientation): Cell[] {
  const r = ORIENTATIONS.indexOf(o);
  switch (piece) {
    case "I":
      return (
        [
          [[-1, 0], [0, 0], [1, 0], [2, 0]],
          [[0, 1], [0, 0], [0, -1], [0, -2]],
          [[-2, 0], [-1, 0], [0, 0], [1, 0]],
          [[0, 2], [0, 1], [0, 0], [0, -1]]
        ] as Cell[][]
      )[r];
    case "O":
      return (
        [
          [[0, 0], [1, 0], [0, 1], [1, 1]],
          [[0, 0], [1, 0], [0, -1], [1, -1]],
          [[0, 0], [-1, 0], [0, -1], [-1, -1]],
          [[0, 0], [-1, 0], [0, 1], [-1, 1]]
        ] as Cell[][]
      )[r];
  }
  const north: Record<string, Cell[]> = {
    T: [[-1, 0], [0, 0], [1, 0], [0, 1]],
    L: [[-1, 0], [0, 0], [1, 0], [1, 1]],
    J: [[-1, 0], [0, 0], [1, 0], [-1, 1]],
    S: [[-1, 0], [0, 0], [0, 1], [1, 1]],
    Z: [[-1, 1], [0, 1], [0, 0], [1, 0]]
  };
  const cells = north[piece];
  if (!cells) throw new Error(`unknown piece ${piece}`);
  // clockwise quarter turns about the centre: (x, y) → (y, −x)
  return cells.map(([x, y]) => {
    for (let i = 0; i < r; i++) [x, y] = [y, -x];
    return [x, y] as Cell;
  });
}

/** Board cells of a TBP location. */
export function locationCells(loc: Location): Cell[] {
  return specCells(loc.type, loc.orientation).map(([dx, dy]) => [loc.x + dx, loc.y + dy] as Cell);
}

const low = (cells: Cell[]): Cell =>
  cells.reduce((a, b) => (b[1] < a[1] || (b[1] === a[1] && b[0] < a[0]) ? b : a));

/** The TBP location of a piece with these board cells in rotation state `rotation` (the shapes per rotation state
 *  are the SRS shapes in every kickset the connector plays, so the centre is found from the lowest-leftmost cell). */
export function cellsToLocation(piece: string, rotation: number, cells: Cell[]): Location {
  const orientation = ORIENTATIONS[((rotation % 4) + 4) % 4];
  const spec = specCells(piece, orientation);
  const [ox, oy] = low(cells);
  const [sx, sy] = low(spec);
  const loc = { type: piece, orientation, x: ox - sx, y: oy - sy };
  if (!sameCells(locationCells(loc), cells)) {
    throw new Error(`cells of ${piece} in rotation ${rotation} do not match the TBP shape`);
  }
  return loc;
}

export const cellKey = (cells: Cell[]) =>
  cells
    .map(([x, y]) => `${x},${y}`)
    .sort()
    .join(" ");

export const sameCells = (a: Cell[], b: Cell[]) => cellKey(a) === cellKey(b);

/** TBP piece letter of a library mino (lowercase letters). */
export const pieceLetter = (mino: string) => mino.toUpperCase();

/** The falling piece's board cells (y up). */
export function fallingCells(engine: any): Cell[] {
  return engine.falling.absoluteBlocks.map(([x, y]: Cell) => [x, y] as Cell);
}

/** The falling piece as a TBP location. */
export function fallingLocation(engine: any): Location {
  const f = engine.falling;
  return cellsToLocation(pieceLetter(f.symbol), f.rotation, fallingCells(engine));
}

/** A library board as TBP rows (bottom first) as the arena builds them (crates/wasm/src/bots.rs `tbp_board`): a
 *  piece letter per filled cell, "G" for garbage, up to the highest filled row, full rows left out (`removed`: their
 *  indices, for lowering the falling piece over them). */
export function tbpBoard(state: any[][]): { rows: (string | null)[][]; removed: number[] } {
  let top = state.length;
  while (top > 0 && state[top - 1].every((t: any) => t === null)) top--;
  const rows: (string | null)[][] = [];
  const removed: number[] = [];
  for (let y = 0; y < top; y++) {
    const row = state[y].map((t: any) =>
      t === null ? null : t.mino === "gb" || t.mino === "bomb" ? "G" : pieceLetter(t.mino)
    );
    if (row.every((c: any) => c !== null)) removed.push(y);
    else rows.push(row);
  }
  return { rows, removed };
}

/** Rows as strings, bottom first, empty rows at the top trimmed: for comparisons and logs. */
export function boardText(state: any[][]): string[] {
  const rows = state.map((row) =>
    row.map((t: any) => (t === null ? "." : t.mino === "gb" ? "G" : pieceLetter(t.mino)[0])).join("")
  );
  while (rows.length && /^\.*$/.test(rows[rows.length - 1])) rows.pop();
  return rows;
}
