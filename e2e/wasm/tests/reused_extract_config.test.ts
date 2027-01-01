import { extract, WasmExtractInput, WasmExtractionConfig } from "@xberg-io/xberg-wasm";
import { expect, it } from "vitest";

it("honors the same plain output config on both extractions of the same bytes", async () => {
  const bytes = new TextEncoder().encode("<p>Hello <strong>world</strong></p>");
  const input = WasmExtractInput.fromBytes(bytes, "text/html");
  const config = WasmExtractionConfig.default();
  config.outputFormat = "plain";
  config.useCache = false;

  try {
    for (const attempt of [1, 2]) {
      const result = await extract(input, config);
      const docs = result.results;
      try {
        expect(docs, `extraction ${attempt}`).toHaveLength(1);
        const [doc] = docs;
        expect(doc.content.trim(), `extraction ${attempt}`).toBe("Hello world");
        const metadata = doc.metadata;
        try {
          expect(metadata.outputFormat, `extraction ${attempt}`).toBe("plain");
        } finally {
          metadata.free();
        }
      } finally {
        for (const doc of docs) doc.free();
        result.free();
      }
    }
  } finally {
    config.free();
    input.free();
  }
});
