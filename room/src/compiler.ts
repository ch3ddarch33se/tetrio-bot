// The program and its tests run without the optimizing compiler of bun's JavaScript engine: with it, a function may
// now and then read an old value of a variable (NOTES.md §5b). The switch is BUN_JSC_useDFGJIT=0 in package.json; the
// engine reads it when bun starts, before any code of ours, so this file can only look whether it worked.
import * as jsc from "bun:jsc"; // the whole module: naming an export that a later bun lacks would be a syntax error

/** The version the program and its tests were run with. */
const TESTED = "1.3.11";

/** Whether the optimizing compiler is off. The engine itself is asked, not the environment: a variable in a `.env` file
 *  is in `process.env` too, but comes too late to switch anything. False if the engine cannot be asked (`compiles`, a
 *  test aid of bun, is missing). */
function off(compiles: ((f: () => unknown) => number) | undefined): boolean {
  const once = () => 0;
  once();
  // never optimized after one call: any count but 0 is what the engine answers when the compiler is off (a million)
  return typeof compiles === "function" && compiles(once) > 0;
}

/** Null when the optimizing compiler is off; else what to print instead of running: `start`, how to start it, when the
 *  switch was not set, and when it was, that this bun does not obey it. */
export function optimizerOn(start: string, compiles = (jsc as any).numberOfDFGCompiles): string | null {
  if (off(compiles)) return null;
  if (process.env.BUN_JSC_useDFGJIT !== "0") return start;
  return (
    `Bun ${Bun.version} did not switch its optimizing compiler off, which can make rare mistakes ` +
    `(tested with bun ${TESTED}): see room/README.md, "Start".`
  );
}
