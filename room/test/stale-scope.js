// A fault of bun 1.3.11 (JavaScriptCore), without anything of ours: `bun test/stale-scope.js` (7 s, not part of
// `bun test`). A function made in the second pass of a loop answers with the first pass's variable. It takes an async
// function that waits in the first pass, after that pass's variable was made and before the function that uses it is:
// after 5 s the garbage collector drops the code of a function that is not running. The code is built again with a
// new record of the scope; the old one still says "made only once", and the optimizing compiler relies on it
// (NOTES.md §5b).
// Right with BUN_JSC_useDFGJIT=0 (no optimizing compiler), with BUN_JSC_forceCodeBlockLiveness=1 (code is not dropped),
// with WAIT=1000, or when a plain function makes the inner function. Exit code 1 while the fault is there.
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const WAIT = Number(process.env.WAIT ?? 5500);
let wrong = 0;

async function main() {
  for (let pass = 1; pass <= 2; pass++) {
    const mine = pass;
    if (pass === 1) {
      setTimeout(() => Bun.gc(true), WAIT - 200); // while `main` waits; without this line it is up to chance
      await sleep(WAIT);
    }
    const look = () => mine;
    for (let i = 1; i <= 3000; i++) {
      if (look() !== pass) wrong++;
      if (i % 50 === 0) await sleep(0); // the compiler works in the background
    }
  }
}

await main();
console.log(`bun ${Bun.version}: ${wrong} of 6000 calls gave the variable of another pass`);
process.exit(wrong ? 1 : 0);
