---
id: fixture_wasm_format_onenote
language: typescript
target: wasm
requires: []
side_effect: safe
---

Extract the current text of the pages in a OneNote section.

```typescript title="WebAssembly"
import init, { WasmExtractInput, extract } from "@xberg-io/xberg-wasm";

async function main() {
  await init();

  const response = await fetch("notes.one");
  const bytes = new Uint8Array(await response.arrayBuffer());
  const result = await extract(WasmExtractInput.fromBytes(bytes, "application/onenote"));
  console.log(result.results[0].content);
}

void main();
```
