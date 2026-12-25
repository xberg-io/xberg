#!/usr/bin/env node
// Instantiates the built wasm web bundle and extracts a text fixture. Importing
// the glue alone never instantiates the module.
//
// Usage: node smoke_test_wasm.mjs <pkg/web directory>
import { readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";

const directory = process.argv[2];
if (!directory) {
  console.error("usage: smoke_test_wasm.mjs <pkg/web directory>");
  process.exit(2);
}

const expected = "XBERG WASM SMOKE 490";
const wasm = await import(pathToFileURL(path.resolve(directory, "xberg_wasm.js")).href);
await wasm.default({ module_or_path: await readFile(path.join(directory, "xberg_wasm_bg.wasm")) });
const input = wasm.WasmExtractInput.fromBytes(new TextEncoder().encode(expected), "text/plain");
const output = await wasm.extract(input, undefined);
const content = output.results[0]?.content;
if (!content?.includes(expected)) {
  console.error(`SMOKE TEST FAILED: ${JSON.stringify(expected)} not found in ${JSON.stringify(content)}`);
  process.exit(1);
}
console.log(`SMOKE TEST PASSED: found ${JSON.stringify(expected)} in extracted content`);
