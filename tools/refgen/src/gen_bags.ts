import { E } from "./ref";

const TYPES = ["7-bag", "14-bag", "classic", "pairs", "total mayhem", "7+1-bag", "7+2-bag", "7+x-bag"];
const SEEDS = [0, 1, 2147483646, 2147483647, 9876543210123];
const RNG_SEEDS = [0, 1, 2, 16807, 2147483646, 2147483647, 2147483648, 9876543210123, -1, -2147483647];

export function genBags() {
  const bags: any[] = [];
  for (const type of TYPES)
    for (const seed of SEEDS) {
      const q = new E.Queue({ seed, type, minLength: 1 });
      const pieces: string[] = [];
      for (let i = 0; i < 140; i++) pieces.push(q.shift());
      bags.push({ type, seed, pieces: pieces.join("") });
    }
  const rng: any[] = [];
  for (const seed of RNG_SEEDS) {
    const a = new E.RNG(seed);
    const initial = a.seed;
    const next: number[] = [];
    for (let i = 0; i < 10; i++) next.push(a.next());
    const b = new E.RNG(seed);
    const floats: number[] = [];
    for (let i = 0; i < 10; i++) floats.push(b.nextFloat());
    const c = new E.RNG(seed);
    const shuffled = c.shuffleArray([0, 1, 2, 3, 4, 5, 6]);
    rng.push({ seed, initial, next, floats, shuffle7: shuffled, after: c.seed });
  }
  return {
    meta: {
      note: "pieces = first 140 pieces returned by Queue.shift() (lowercase symbols concatenated). rng: RNG(seed) internal value after construction, first 10 next() values, first 10 nextFloat() values (fresh RNG), shuffleArray([0..6]) on a fresh RNG and the RNG value afterwards.",
      types: TYPES,
      seeds: SEEDS
    },
    bags,
    rng
  };
}
