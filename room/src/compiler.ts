// The program and its tests run without the optimizing compiler of bun's JavaScript engine: with it, a function may
// now and then read an old value of a variable (NOTES.md §5b). The switch is BUN_JSC_useDFGJIT=0 in package.json; the
// engine reads it when bun starts, before any code of ours, so this file can only look whether it was set.
import { numberOfDFGCompiles } from "bun:jsc";

/** Whether the optimizing compiler is off. The engine itself is asked, not the environment: a variable in a `.env` file
 *  is in `process.env` too, but comes too late to switch anything. */
export function optimizerOff(): boolean {
  const once = () => 0;
  once();
  // never optimized after one call: any count but 0 is what the engine answers when the compiler is off (a million)
  return numberOfDFGCompiles(once) > 0;
}
