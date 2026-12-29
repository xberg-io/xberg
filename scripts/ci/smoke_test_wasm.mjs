#!/usr/bin/env node
// Instantiates the built wasm web bundle and extracts a text fixture. Importing
// the glue alone never instantiates the module.
//
// Usage: node smoke_test_wasm.mjs <pkg/web directory> [OCR PNG fixture]
import { readFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [directory, ocrFixture] = process.argv.slice(2);
if (!directory) {
  console.error("usage: smoke_test_wasm.mjs <pkg/web directory> [OCR PNG fixture]");
  process.exit(2);
}

let fetchAttempts = 0;
if (ocrFixture) {
  globalThis.fetch = async () => {
    fetchAttempts += 1;
    throw new Error("Network access is disabled during the bundled OCR smoke test");
  };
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

if (ocrFixture) {
  const page = wasm.WasmExtractInput.fromBytes(await readFile(ocrFixture), "image/png");
  const ocr = wasm.WasmOcrConfig.default();
  ocr.enabled = true;
  ocr.backend = "tesseract";
  ocr.language = ["eng"];
  const config = wasm.WasmExtractionConfig.default();
  config.ocr = ocr;

  const result = await wasm.extract(page, config);
  const text = result.results[0]?.content;
  const normalized = (text ?? "").toLowerCase().replace(/[^a-z]/g, "");
  if (!/^hellowor(?:l|ld)$/.test(normalized) || fetchAttempts !== 0) {
    console.error(`BUNDLED OCR SMOKE FAILED: got ${JSON.stringify(text)} with ${fetchAttempts} fetch attempts`);
    process.exit(1);
  }
  console.log(`BUNDLED OCR SMOKE PASSED: Tesseract eng read ${JSON.stringify(text)} without fetching a model`);
}
