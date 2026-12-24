// A fault of JavaScriptCore, the engine of bun 1.3.11, without anything of ours: `bun test/stale-scope.js` (7 s; exit
// code 1 while the fault is there). cli.test.ts runs it the way `bun start` starts the program, where the fault must
// not show. After an `await` an async function may leave its inner functions with old values of its variables: a full
// garbage collection drops the code of a function that is not running once that code is 5 s old, the code is built
// again with new records of its scopes, and the optimizing compiler goes on trusting the old ones (NOTES.md §5b).
// Right with WAIT=1000 (the code is too young), with BUN_JSC_useDFGJIT=0 (no optimizing compiler) and with
// BUN_JSC_forceCodeBlockLiveness=1 (code is not dropped).
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const WAIT = Number(process.env.WAIT ?? 5500);

/** How many of 3 000 calls do not give `want`. The pauses let the compiler, which works in the background, finish. */
async function wrong(look, want) {
  let n = 0;
  for (let i = 1; i <= 3000; i++) {
    if (look() !== want) n++;
    if (i % 50 === 0) await sleep(0);
  }
  return n;
}

/** A function made in a loop after the wait: that of the second pass gets the variable of the first. */
async function madeInLoop() {
  let n = 0;
  for (let pass = 1; pass <= 2; pass++) {
    const mine = pass;
    if (pass === 1) await sleep(WAIT);
    n += await wrong(() => mine, pass);
  }
  return n;
}

/** A variable assigned after the wait: the function that reads it, made before, keeps the old value. */
async function assignedAgain() {
  let value = 1;
  const look = () => value;
  await sleep(WAIT);
  const n = await wrong(look, 1);
  value = 2;
  return n + (await wrong(look, 2));
}

setTimeout(() => Bun.gc(true), WAIT - 200); // while both wait; without it the moment is up to chance
const [a, b] = await Promise.all([madeInLoop(), assignedAgain()]);
console.log(`bun ${Bun.version}: wrong in ${a} of 6000 calls (made in a loop), in ${b} of 6000 (assigned again)`);
process.exit(a + b ? 1 : 0);
