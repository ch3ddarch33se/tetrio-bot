// Whether the client library is installed, in the version that bun.lock pins: the only one the connector was tested
// with. main.ts asks before anything loads the library.
import { readFileSync } from "node:fs";
import { join } from "node:path";

const NAME = "@haelp/teto";

/** Null when it is, else the sentence to print instead of starting. `room` is the folder with bun.lock. */
export function libraryMissing(room: string): string | null {
  const pinned = /"@haelp\/teto@([^"]+)"/.exec(readFileSync(join(room, "bun.lock"), "utf8"))?.[1];
  let found: string | undefined;
  try {
    found = JSON.parse(readFileSync(join(room, "node_modules", NAME, "package.json"), "utf8")).version;
  } catch {
    // no such file: not installed
  }
  if (found !== undefined && found === pinned) return null;
  const what = found ? `is here in version ${found}, only ${pinned} is tested` : `${pinned} is not installed`;
  return (
    `The client library ${NAME} ${what}: in the folder room, run "bun install --frozen-lockfile" ` +
    `(room/README.md, step 3).`
  );
}
