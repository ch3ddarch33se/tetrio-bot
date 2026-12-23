// Loads the reference engine (triangle.js) either from the pinned npm package
// "@haelp/teto" (default) or from a source checkout given by TRIANGLE_SRC.
import path from "node:path";
import { fileURLToPath } from "node:url";

const SRC = process.env.TRIANGLE_SRC;

let engineMod: any;
let dataMod: any;
let source: string;

if (SRC) {
  const root = path.resolve(SRC);
  engineMod = await import(path.join(root, "src/engine/index.ts"));
  dataMod = await import(path.join(root, "src/engine/utils/kicks/data.ts"));
  source = "TRIANGLE_SRC";
} else {
  engineMod = await import("@haelp/teto/engine");
  // cornerTable / spinbonusRules are not re-exported by the package entry;
  // load the compiled data module that sits next to it.
  const entry = import.meta.resolve("@haelp/teto/engine");
  const dir = path.dirname(fileURLToPath(entry));
  dataMod = await import(path.join(dir, "utils/kicks/data.mjs"));
  source = "@haelp/teto@4.2.8";
}

export const E = engineMod;
export const KD = dataMod as {
  kicks: Record<string, any>;
  cornerTable: Record<string, any>;
  spinbonusRules: Record<string, any>;
};
export const REF_SOURCE = source;
