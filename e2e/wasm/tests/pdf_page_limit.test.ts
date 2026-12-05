import { WasmExtractInputWithOptions } from "@xberg-io/xberg-wasm";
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
