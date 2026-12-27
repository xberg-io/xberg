import assert from "node:assert/strict";
import { createRequire } from "node:module";
import test from "node:test";

const require = createRequire(import.meta.url);
const xberg = require("@xberg-io/xberg");

test("a u64 above 2^53 crosses into Rust and back unchanged", async () => {
  const extractionDurationMs = 2n ** 60n + 1n;
  const document = {
    content: "plain text",
    mimeType: "text/plain",
    metadata: { extractionDurationMs },
  };

  const redacted = await xberg.redactExternal(document, {}, "[]");

  assert.equal(redacted.metadata.extractionDurationMs, extractionDurationMs);
});
