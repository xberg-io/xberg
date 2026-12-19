#!/usr/bin/env node
// Times `extract` on in-memory bytes through the WASM package.
//
// usage: wasm-extract-timing.mjs PACKAGE_DIR [-n ROUNDS] FILE [FILE...]
//
// PACKAGE_DIR is a built or installed `@xberg-io/xberg-wasm` package (the directory holding its
// package.json). Each file is extracted once as a discarded warmup and then ROUNDS (default 5)
// times; the median is printed per file, with the input size.
import { readFile, stat } from "node:fs/promises";
import { basename, extname, join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const MIME_TYPES = {
  ".csv": "text/csv",
  ".docx": "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  ".html": "text/html",
  ".json": "application/json",
  ".md": "text/markdown",
  ".pdf": "application/pdf",
  ".txt": "text/plain",
  ".xlsx": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
};

function usage(message) {
  console.error(`${message}\nusage: wasm-extract-timing.mjs PACKAGE_DIR [-n ROUNDS] FILE [FILE...]`);
  process.exit(2);
}

const argv = process.argv.slice(2);
let rounds = 5;
const roundsAt = argv.indexOf("-n");
if (roundsAt !== -1) {
  rounds = Number(argv[roundsAt + 1]);
  argv.splice(roundsAt, 2);
}
if (!Number.isInteger(rounds) || rounds < 1) usage("ROUNDS must be a positive integer");
const [packageDir, ...files] = argv;
if (!packageDir || files.length === 0) usage("a package directory and at least one file are required");

const manifest = JSON.parse(await readFile(join(packageDir, "package.json"), "utf8"));
const rootExport = manifest.exports?.["."] ?? manifest.exports;
const entry =
  (typeof rootExport === "string"
    ? rootExport
    : (rootExport?.node?.import ?? rootExport?.node ?? rootExport?.import)) ??
  manifest.module ??
  manifest.main;
if (typeof entry !== "string") usage(`no ESM entry point in ${packageDir}/package.json`);
const entryPath = resolve(packageDir, entry);
const wasm = await import(pathToFileURL(entryPath).href);

// A `web` target build needs its module handed over; a Node build initialises on import.
if (typeof wasm.default === "function") {
  const wasmPath = entryPath.replace(/\.m?js$/, "_bg.wasm");
  await wasm.default({ module_or_path: await readFile(wasmPath) });
}

console.log("file\tbytes\tmedian_ms\tcontent_chars");
for (const file of files) {
  const mimeType = MIME_TYPES[extname(file).toLowerCase()];
  if (!mimeType) usage(`no MIME type for ${file}`);
  const { size } = await stat(file);
  const bytes = new Uint8Array(await readFile(file));
  const timings = [];
  let chars = 0;
  for (let round = 0; round <= rounds; round++) {
    const input = wasm.WasmExtractInput.fromBytes(bytes, mimeType, basename(file));
    const started = performance.now();
    const output = await wasm.extract(input);
    const elapsed = performance.now() - started;
    chars = output.results[0]?.content.length ?? 0;
    if (chars === 0) {
      console.error(`extraction produced no content: ${file}`);
      process.exit(1);
    }
    if (round > 0) timings.push(elapsed);
  }
  timings.sort((a, b) => a - b);
  const middle = Math.floor(timings.length / 2);
  const median = timings.length % 2 ? timings[middle] : (timings[middle - 1] + timings[middle]) / 2;
  console.log(`${file}\t${size}\t${median.toFixed(1)}\t${chars}`);
}
