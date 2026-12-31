---
id: fixture_wasm_format_pages_embedded_file
language: typescript
target: wasm
level: typecheck
requires: []
side_effect: server
---

A PDF placed in a Pages document is returned in the children of the result, beside the text of the document.

```typescript title="WebAssembly"
import init, { WasmExtractInput, extract } from "@xberg-io/xberg-wasm";

await init();

const url = "https://example.com/iwork/embedded.pages";
const result = await extract(WasmExtractInput.fromUri(url));
const document = result.results[0];

console.log(document.content);
console.log(document.children[0].path);
console.log(document.children[0].result.content);
```
