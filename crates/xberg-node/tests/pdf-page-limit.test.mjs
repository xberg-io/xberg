import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import xberg from "../index.js";
import { extractBatchWithInputOptions } from "../index.mjs";

const fixture = new URL("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", import.meta.url);

test("extractBatchWithInputOptions applies a PDF page limit and rejects invalid values", async () => {
  const input = {
    kind: xberg.ExtractInputKind.Bytes,
    bytes: await readFile(fixture),
    mimeType: "application/pdf",
  };
  const config = { disableOcr: true, pages: { extractPages: false }, useCache: false };

  const output = await xberg.extractBatchWithInputOptions([{ input, pdfPageLimit: 2 }], config);
  assert.deepEqual(output.errors ?? [], []);
  assert.equal(output.results?.length, 1);
  const [document] = output.results;
  assert.equal(document.counts.pages, 3);
  assert.match(document.content, /First page body/);
  assert.doesNotMatch(document.content, /Last page body/);
  assert.ok(document.processingWarnings.some(({ source }) => source === "pdf_page_limit"));

  await assert.rejects(xberg.extractBatchWithInputOptions([{ input, pdfPageLimit: -1 }], config), /pdf_page_limit/);
  for (const pdfPageLimit of [1.9, Infinity, NaN, 2 ** 63]) {
    await assert.rejects(xberg.extractBatchWithInputOptions([{ input, pdfPageLimit }], config), /pdf_page_limit/);
    await assert.rejects(extractBatchWithInputOptions([{ input, pdfPageLimit }], config), /pdf_page_limit/);
  }
});
