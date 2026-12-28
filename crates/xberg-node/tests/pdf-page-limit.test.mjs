import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";
import { fileURLToPath } from "node:url";

import * as xberg from "@xberg-io/xberg";

const fixture = new URL("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", import.meta.url);
const config = { ocrMode: { mode: "disabled" }, pages: { extractPages: false }, useCache: false };

async function pdfInput(pdfPageLimit) {
  return { kind: "bytes", bytes: await readFile(fixture), mimeType: "application/pdf", pdfPageLimit };
}

test("extractBatch applies the PDF page limit of an input", async () => {
  const output = await xberg.extractBatch([await pdfInput(2)], config);

  assert.deepEqual(output.errors ?? [], []);
  assert.equal(output.results.length, 1);
  const [document] = output.results;
  assert.equal(document.counts.pages, 3);
  assert.match(document.content, /First page body/);
  assert.doesNotMatch(document.content, /Last page body/);
  const warning = document.processingWarnings.find(({ source }) => source === "pdf_page_limit");
  assert.match(warning.message, /1 through 2/);
});

test("extractBatch refuses a page limit that is not a positive integer", async () => {
  for (const limit of [0, -1, 1.9, Infinity, NaN, 2 ** 63]) {
    const input = await pdfInput(limit);
    // N-API conversion failures throw synchronously and core validation rejects.
    await assert.rejects(
      async () => await xberg.extractBatch([input], config),
      /pdf_page_limit|integer field/,
      `limit ${limit}`,
    );
  }
});

test("extractBatchJson applies the PDF page limit of an input", async () => {
  const inputs = [{ kind: "uri", uri: fileURLToPath(fixture), pdf_page_limit: 1 }];

  const output = await xberg.extractBatchJson(JSON.stringify(inputs), config);

  assert.deepEqual(output.errors ?? [], []);
  assert.match(output.results[0].content, /First page body/);
  assert.doesNotMatch(output.results[0].content, /Last page body/);
});
