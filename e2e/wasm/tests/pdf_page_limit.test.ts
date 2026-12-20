import { readFileSync } from "node:fs";
import {
  extractBatchWithInputOptions,
  WasmExtractInput,
  WasmExtractInputWithOptions,
  WasmExtractionConfig,
} from "@xberg-io/xberg-wasm";
import { expect, it } from "vitest";

it("checks the original BigInt before a PDF page limit enters WebAssembly", () => {
  const options = new WasmExtractInputWithOptions(undefined, undefined, 2n);
  try {
    for (const limit of [0n, -1n, 2n ** 32n, 2n ** 64n + 1n, 1n - 2n ** 64n]) {
      expect(() => new WasmExtractInputWithOptions(undefined, undefined, limit)).toThrow(/pdf_page_limit/);
      expect(() => {
        options.pdfPageLimit = limit;
      }).toThrow(/pdf_page_limit/);
      expect(options.pdfPageLimit).toBe(2n);
    }
    options.pdfPageLimit = undefined;
    expect(options.pdfPageLimit).toBeUndefined();
  } finally {
    options.free();
  }
});

it("applies a BigInt page limit during extraction", async () => {
  const bytes = readFileSync(new URL("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", import.meta.url));
  const input = WasmExtractInput.fromBytes(bytes, "application/pdf");
  const fullInput = WasmExtractInput.fromBytes(bytes, "application/pdf");
  const config = WasmExtractionConfig.default();
  config.ocrMode = { mode: "disabled" };
  config.useCache = false;
  const limited = new WasmExtractInputWithOptions(input, undefined, 2n);
  const unlimited = new WasmExtractInputWithOptions(fullInput);

  const result = await extractBatchWithInputOptions([limited, unlimited], config);
  const docs = result.results;
  try {
    expect(docs).toHaveLength(2);
    expect(docs[0].content).toContain("First page body");
    expect(docs[0].content).not.toContain("Last page body");
    expect(docs[1].content).toContain("Last page body");
  } finally {
    for (const doc of docs) doc.free();
    result.free();
  }
});
