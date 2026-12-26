import { readFileSync } from "node:fs";
import { extractBatch, WasmExtractInput, WasmExtractionConfig } from "@xberg-io/xberg-wasm";
import { expect, it } from "vitest";

const pdf = () =>
  readFileSync(new URL("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf", import.meta.url));

const config = () => {
  const value = WasmExtractionConfig.default();
  value.ocrMode = { mode: "disabled" };
  value.useCache = false;
  return value;
};

it("refuses a page limit that is not a positive page count", async () => {
  for (const limit of [0n, -1n, 2n ** 32n]) {
    const input = WasmExtractInput.fromBytes(pdf(), "application/pdf");
    input.pdfPageLimit = limit;
    await expect(extractBatch([input], config())).rejects.toThrow(/pdf_page_limit/);
  }
});

it("applies a BigInt page limit during extraction", async () => {
  const limited = WasmExtractInput.fromBytes(pdf(), "application/pdf");
  limited.pdfPageLimit = 2n;
  const unlimited = WasmExtractInput.fromBytes(pdf(), "application/pdf");

  const result = await extractBatch([limited, unlimited], config());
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
