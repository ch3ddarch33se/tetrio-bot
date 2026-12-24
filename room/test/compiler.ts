// The tests run as `bun start` runs the program, without bun's optimizing compiler (src/compiler.ts), or not at all.
// `bunfig.toml` loads this before the first test. bun reads that file only when it is started in this folder, so the
// test files import this as well (most of them through helpers.ts).
import { optimizerOn } from "../src/compiler";

const why = optimizerOn(
  'Start the tests in the folder room with "bun run test": like the bot, they need a part of bun off.'
);
if (why) {
  console.error(why);
  process.exit(1); // after an error thrown here, bun would run the other test files
}
