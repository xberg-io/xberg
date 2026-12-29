#!/usr/bin/env node
// V8 reports executable JS function ranges without a Vitest coverage plugin.
import { readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";

const [rawDir, reportPath] = process.argv.slice(2);
const requireFromE2E = createRequire(new URL("../../../e2e/wasm/package.json", import.meta.url));
const wrapper = realpathSync(requireFromE2E.resolve("@xberg-io/xberg-wasm"));
const built = new URL("../../../crates/xberg-wasm/pkg/nodejs/xberg_wasm.js", import.meta.url);
if (!readFileSync(wrapper).equals(readFileSync(built))) {
  throw new Error("Installed WASM Node wrapper differs from this suite's built wrapper");
}

const functions = new Map();
for (const name of readdirSync(rawDir)) {
  if (!name.startsWith("coverage-") || !name.endsWith(".json")) continue;

  const { result } = JSON.parse(readFileSync(join(rawDir, name), "utf8"));
  for (const script of result) {
    if (!script.url.startsWith("file:")) continue;
    const path = fileURLToPath(script.url);
    if (basename(path) !== basename(wrapper) || realpathSync(path) !== wrapper) continue;

    for (const { functionName, ranges } of script.functions) {
      const [{ startOffset, endOffset, count }] = ranges;
      // The anonymous range starting at zero represents the script's top-level body.
      if (!functionName && startOffset === 0) continue;
      const key = `${startOffset}:${endOffset}`;
      const covered = count > 0 || functions.get(key)?.covered === true;
      functions.set(key, { name: functionName, startOffset, endOffset, covered });
    }
  }
}

const entries = [...functions.values()].sort((a, b) => a.startOffset - b.startOffset || a.endOffset - b.endOffset);
const covered = entries.filter((entry) => entry.covered).length;
if (!covered) {
  console.error("No executed WASM Node wrapper functions in the V8 profile");
  process.exit(3);
}

const total = entries.length;
writeFileSync(
  reportPath,
  `${JSON.stringify({ file: basename(wrapper), covered, total, functions: entries }, null, 2)}\n`,
);
console.log("### WASM managed Node wrapper coverage\n");
console.log(`Wrapper function entry coverage: **${((100 * covered) / total).toFixed(1)}%** (${covered}/${total}).\n`);
console.log(`E2E outcome: ${process.env.WASM_E2E_OUTCOME || "not supplied"}.`);
console.log(
  "Scope: V8-reported JavaScript functions in the generated Node wrapper. " +
    "This function-entry metric excludes lines, the browser wrapper, and WebAssembly/Rust code.",
);
