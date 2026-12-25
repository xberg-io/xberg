```typescript title="TypeScript"
import { type ExtractionConfig, ExtractInputKind, extract } from "@xberg-io/xberg";

const config: ExtractionConfig = {
  tokenReduction: {
    mode: "Moderate",
    preserveImportantWords: true,
  },
};

const output = await extract({ kind: ExtractInputKind.Uri, uri: "document.pdf" }, config);
console.log(output.results?.[0]?.content);
```
