---
id: fixture_wasm_format_djvu
language: typescript
target: wasm
requires: []
side_effect: safe
---

Extract the stored text layer of a DjVu page. Page images are not decoded.

```typescript title="WebAssembly"
import init, { WasmExtractInput, WasmExtractInputKind, WasmExtractionConfig, extract } from "@xberg-io/xberg-wasm";
async function main() {
  await init();
  const input: WasmExtractInput = (() => { const _u0 = WasmExtractInput.default(); _u0.bytes = Uint8Array.from([65, 84, 38, 84, 70, 79, 82, 77, 0, 0, 0, 92, 68, 74, 86, 85, 73, 78, 70, 79, 0, 0, 0, 10, 0, 64, 0, 80, 24, 0, 100, 0, 22, 1, 83, 106, 98, 122, 0, 0, 0, 4, 129, 251, 114, 223, 84, 88, 84, 122, 0, 0, 0, 50, 255, 255, 194, 137, 6, 224, 189, 5, 13, 60, 250, 124, 44, 107, 39, 236, 66, 111, 176, 130, 101, 249, 136, 159, 187, 181, 77, 120, 83, 166, 169, 66, 57, 253, 82, 158, 30, 245, 181, 9, 18, 80, 13, 61, 83, 98, 254, 15, 246, 65]); _u0.kind = WasmExtractInputKind.Bytes; _u0.mimeType = "image/vnd.djvu"; return _u0; })();
  const config: WasmExtractionConfig = (() => { const _u0 = WasmExtractionConfig.default(); return _u0; })();
  const result = await extract(input, config);
  console.log(result.results[0].content);
}

void main();
```
