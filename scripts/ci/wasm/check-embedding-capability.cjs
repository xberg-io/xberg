const { createRequire } = require("node:module");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");

let stage = "fixture";
try {
  const { input } = JSON.parse(readFileSync(process.argv[2], "utf8"));
  if (
    input.config.model.type !== "preset" ||
    input.config.model.name !== "fast" ||
    input.role !== "document" ||
    !Array.isArray(input.texts) ||
    input.texts.length !== 2
  ) {
    throw new Error();
  }
  stage = "load";
  const installed = createRequire(join(process.cwd(), "package.json"))("@xberg-io/xberg-wasm");
  stage = "config";
  const config = installed.WasmEmbeddingConfig.default();
  config.model = input.config.model;
  const role = installed.WasmEmbedRole.Document;
  if (typeof role !== "number") throw new Error();
  stage = "call";
  let failure;
  try {
    installed.embedTexts(input.texts, config, role);
  } catch (error) {
    failure = error;
  }
  stage = "assert";
  const expected =
    "Missing dependency: ONNX-backed embedding presets require the 'embeddings' feature. Rebuild with --features embeddings";
  if (!(failure instanceof Error) || failure.kind !== "MissingDependency" || failure.message !== expected) {
    throw new Error();
  }
  console.log("wasm_embedding_capability=ok");
} catch {
  console.error("wasm_embedding_capability=failed stage=" + stage);
  process.exitCode = 1;
}
