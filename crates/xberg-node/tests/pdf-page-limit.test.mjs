import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import test from "node:test";
import { fileURLToPath } from "node:url";

import esm, { extractBatchWithInputOptions, extractBatchWithInputOptionsJson } from "@xberg-io/xberg";

const require = createRequire(import.meta.url);
const xberg = require("@xberg-io/xberg");

const fixture = new URL("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", import.meta.url);

test("extractBatchWithInputOptions applies a PDF page limit and rejects invalid values", async () => {
  const input = {
    kind: xberg.ExtractInputKind.Bytes,
    bytes: await readFile(fixture),
    mimeType: "application/pdf",
  };
  const config = { ocrMode: { mode: "disabled" }, pages: { extractPages: false }, useCache: false };

  let reads = 0;
  const options = {
    input,
    get pdfPageLimit() {
      return ++reads === 1 ? 2 : 1.9;
    },
  };
  const output = await xberg.extractBatchWithInputOptions([options], config);
  assert.equal(reads, 1);
  assert.deepEqual(output.errors ?? [], []);
  assert.equal(output.results?.length, 1);
  const [document] = output.results;
  assert.equal(document.counts.pages, 3);
  assert.match(document.content, /First page body/);
  assert.doesNotMatch(document.content, /Last page body/);
  const warning = document.processingWarnings.find(({ source }) => source === "pdf_page_limit");
  assert.match(warning.message, /1 through 2/);

  const validationError = { name: "Error", code: "GenericFailure", kind: "Validation", errorCode: 1003 };
  assert.equal(esm.extractBatchWithInputOptions, extractBatchWithInputOptions);
  for (const pdfPageLimit of [0, -1, 1.9, Infinity, NaN, 2 ** 63, -(2 ** 64)]) {
    const expected = { ...validationError, message: /pdf_page_limit/ };
    await assert.rejects(xberg.extractBatchWithInputOptions([{ input, pdfPageLimit }], config), expected);
    await assert.rejects(extractBatchWithInputOptions([{ input, pdfPageLimit }], config), expected);
  }
});

test("typed options can retain inherited input and layout getters", async () => {
  const bytes = await readFile(fixture);
  const options = Object.create({
    get input() {
      return { kind: xberg.ExtractInputKind.Bytes, bytes, mimeType: "application/pdf" };
    },
    get useLayoutForMarkdown() {
      return false;
    },
  });
  options.pdfPageLimit = 2;

  const result = await extractBatchWithInputOptions([options], { ocrMode: { mode: "disabled" }, useCache: false });
  assert.deepEqual(result.errors ?? [], []);
  assert.match(result.results[0].content, /First page body/);
  assert.doesNotMatch(result.results[0].content, /Last page body/);
});

test("typed options ignore unrelated getters when no page limit is set", async () => {
  const options = {
    input: { kind: xberg.ExtractInputKind.Bytes, bytes: Buffer.from("Hello"), mimeType: "text/plain" },
    get auxiliary() {
      throw new Error("unexpected access to auxiliary");
    },
  };
  const result = await extractBatchWithInputOptions([options], { useCache: false });
  assert.deepEqual(result.errors ?? [], []);
  assert.equal(result.results[0].content, "Hello");
});

test("forwards future binding fields without evaluating other getters", async (t) => {
  class Options {
    #value = "future value";
    get futureField() {
      return this.#value;
    }
    get auxiliary() {
      throw new Error("unexpected access to auxiliary");
    }
  }
  const options = new Options();
  let reads = 0;
  Object.defineProperty(options, "pdfPageLimit", { get: () => ++reads });
  Object.freeze(options);
  t.mock.method(require("../index.js"), "extractBatchWithInputOptions", async ([forwarded]) => {
    assert.equal(forwarded.futureField, "future value");
    assert.equal(forwarded.pdfPageLimit, 1);
  });
  await extractBatchWithInputOptions([options], {});
  assert.equal(reads, 1);
});

test("legacy argument conversion errors are synchronous", () => {
  for (const extract of [xberg.extractBatchWithInputOptions, extractBatchWithInputOptions]) {
    assert.throws(() => extract([{ input: { kind: "invalid" } }], {}), { code: "InvalidArg" });
  }
});

test("JSON inputs validate the page limit before extraction", async () => {
  const input = { kind: "uri", uri: fileURLToPath(fixture) };
  const config = { ocrMode: { mode: "disabled" }, useCache: false };
  const withLimit = (pdf_page_limit) => JSON.stringify([{ input, pdf_page_limit }]);
  const result = await extractBatchWithInputOptionsJson(withLimit(1), config);
  assert.deepEqual(result.errors ?? [], []);
  assert.match(result.results[0].content, /First page body/);
  assert.doesNotMatch(result.results[0].content, /Last page body/);
  for (const limit of [0, -1, 1.9, 2 ** 63]) {
    await assert.rejects(
      xberg.extractBatchWithInputOptionsJson(withLimit(limit), config),
      /pdf_page_limit|Invalid batch inputs/,
    );
  }
});
