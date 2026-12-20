import assert from "node:assert/strict";
import { createRequire } from "node:module";
import test from "node:test";

import * as esm from "@xberg-io/xberg";

const cjs = createRequire(import.meta.url)("@xberg-io/xberg");

const input = { kind: "bytes", bytes: Buffer.from("Hello"), mimeType: "text/plain" };
const calls = {
  extract: (xberg, config, perInput) => xberg.extract({ ...input, config: perInput }, config),
  extractBatch: (xberg, config, perInput) => xberg.extractBatch([input, { ...input, config: perInput }], config),
  extractBatchWithInputOptions: (xberg, config, perInput) =>
    xberg.extractBatchWithInputOptions([{ input }, { input: { ...input, config: perInput } }], config),
  extractWithExternalRedaction: (xberg, config, perInput) =>
    xberg.extractWithExternalRedaction({ ...input, config: perInput }, config, "[]"),
  extractWithLayoutPages: (xberg, config, perInput) =>
    xberg.extractWithLayoutPages({ ...input, config: perInput }, config, [1]),
};
const removed = { forceOcr: true, forceOcrPages: [1], disableOcr: true, ocrStrategy: { mode: "auto" } };

for (const [loader, xberg] of Object.entries({ cjs, esm })) {
  for (const [name, call] of Object.entries(calls)) {
    test(`${loader} ${name} rejects the OCR keys 2.0 removed`, async () => {
      for (const [key, value] of Object.entries(removed)) {
        const expected = { kind: "Validation", errorCode: 1003, message: new RegExp(`\`${key}\`.*\`ocrMode\``) };
        await assert.rejects(call(xberg, { [key]: value }), expected);
        await assert.rejects(call(xberg, {}, { [key]: value }), expected);
      }
    });
  }

  test(`${loader} extractBatchWithInputOptionsJson rejects the OCR keys 2.0 removed`, async () => {
    await assert.rejects(xberg.extractBatchWithInputOptionsJson("[]", { disableOcr: true }), /`disableOcr`/);
  });

  test(`${loader} accepts ocrMode and unset OCR keys`, async () => {
    const output = await xberg.extract(
      { ...input, config: { ocrMode: { mode: "auto" } } },
      { ocrMode: { mode: "disabled" }, disableOcr: undefined, useCache: false },
    );
    assert.equal(output.results[0].content, "Hello");
  });
}
