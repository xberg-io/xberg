```typescript title="TypeScript"
import { type ExtractionConfig, ExtractInputKind, extract } from "@xberg-io/xberg";

const config: ExtractionConfig = {
  ocrMode: { mode: "force" },
  ocr: {
    backend: "vlm",
    vlmConfig: {
      model: "openai/gpt-4o-mini",
    },
  },
};

const output = await extract({ kind: ExtractInputKind.Uri, uri: "scan.pdf" }, config);
console.log(output.results?.[0]?.content);
```
