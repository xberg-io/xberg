---
title: "Architecture"
---

Xberg is a document extraction library with a Rust core and native bindings for Python,
TypeScript, Ruby, and more. The core handles all the expensive work (PDF parsing, OCR, text
processing) and exposes it through thin language-specific wrappers. Your code calls directly
into compiled Rust. No subprocesses, no serialization, no IPC overhead.

---

## Design Principles

Three ideas shape how Xberg is built:

1. **Rust does the heavy lifting.** Every performance-critical operation runs as native Rust code - compiled, optimized, and fast.
2. **Plugins cross language boundaries.** A Python OCR backend can register itself with the
   Rust core and participate in the extraction pipeline as a first-class citizen.
3. **Minimize data copying.** Data passes across FFI boundaries using zero-copy techniques
   wherever possible. When a Python plugin receives file bytes, it gets a buffer protocol view
   into Rust-owned memory, not a copy.

---

## System Layers

```mermaid
flowchart TB
    subgraph your_code ["Your Code"]
        Python["Python"]
        Node["TypeScript\nNode.js"]
        Wasm["TypeScript\nWASM"]
        Ruby["Ruby"]
    end

    subgraph bridges ["FFI Bridges"]
        PyO3["PyO3"]
        NAPI["NAPI-RS"]
        WB["wasm-bindgen"]
        Magnus["Magnus"]
    end

    subgraph engine ["Rust Core"]
        Core["xberg\ncrate"]
    end

    Python --> PyO3
    Node --> NAPI
    Wasm --> WB
    Ruby --> Magnus

    PyO3 --> Core
    NAPI --> Core
    WB --> Core
    Magnus --> Core

    style Core fill:#e1f5ff,stroke:#0288d1
    style PyO3 fill:#ffe1e1,stroke:#c62828
    style NAPI fill:#ffe1e1,stroke:#c62828
    style WB fill:#fff3e0,stroke:#ef6c00
    style Magnus fill:#ffe1e1,stroke:#c62828
```

Your code sits at the top. It calls into a bridge layer that translates types between your
language and Rust. The bridge forwards the call to the Rust core, which does the actual
extraction, OCR, and text processing. Results come back through the same bridge.

### TypeScript: Native vs Wasm

There are two TypeScript packages because server and browser environments have fundamentally
different constraints:

- **`@xberg-io/xberg`** (native) - compiled via NAPI-RS. Maximum performance on Node.js,
  Bun, and Deno. Requires a platform-specific native binary.
- **`@xberg-io/xberg-wasm`** (WebAssembly) - compiled via wasm-bindgen. Runs in browsers,
  Cloudflare Workers, Vercel Edge, and any JavaScript runtime. About 60-80% of native
  speed, but zero native dependencies.

Rule of thumb: use native on servers, Wasm in browsers and edge runtimes. See the [Installation Guide](/getting-started/installation/#typescript) for setup.

---

## Rust Core Structure

The core crate (`crates/xberg`) is organized into modules with clear responsibilities:

```mermaid
flowchart LR
    subgraph crate ["xberg crate"]
        Core["core/\nOrchestration\nPipeline entry points"]
        Plugins["plugins/\nTrait definitions\nRegistries"]
        Extractors["extractors/\nMIME → handler\nmapping"]
        Extraction["extraction/\nPDF · Excel · Email\nHTML · XML · Text"]
        OCR["ocr/\nTesseract\nTable detection"]
        Text["text/\nToken reduction\nQuality scoring"]
        Types["types/\nExtractionResult · ExtractedDocument\nMetadata · Chunk"]
        Error["error/\nXbergError"]
    end

    Core --> Plugins
    Core --> Extractors
    Extractors --> Extraction
    Extractors --> Plugins
    Extraction --> OCR
    Extraction --> Text
    Core --> Types
    Core --> Error

    style Core fill:#bbdefb,stroke:#1565c0
    style Plugins fill:#c8e6c9,stroke:#2e7d32
    style Extraction fill:#fff9c4,stroke:#f9a825
    style Extractors fill:#ffccbc,stroke:#d84315
```

| Module          | Responsibility                                                                                                                                                                                                          |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **core/**       | Main entry points (`extract`, `extract_batch`), MIME detection, config loading, pipeline orchestration                                                                                                                  |
| **plugins/**    | Plugin trait definitions (`DocumentExtractor`, `OcrBackend`, `PostProcessor`, `Validator`, `Renderer`) and the registry system (ExtractorRegistry, OcrRegistry, ValidatorRegistry, ProcessorRegistry, RendererRegistry) |
| **extractors/** | Maps MIME types to the correct extractor implementation and registers them with the plugin system                                                                                                                       |
| **extraction/** | Format-specific extraction logic - PDF via xberg-native-pdf, Excel via calamine, email parsing, and so on.                                                                                                              |
| **ocr/**        | OCR orchestration - Tesseract bindings, HOCR parsing, table detection                                                                                                                                                   |
| **text/**       | Text processing utilities - token reduction, quality scoring, string manipulation                                                                                                                                       |
| **types/**      | Shared data structures: `ExtractionResult`, `ExtractedDocument`, `Metadata`, `Chunk`, and friends                                                                                                                       |
| **error/**      | Centralized error handling with the `XbergError` enum                                                                                                                                                                   |

---

## Rendering Pipeline

After extraction, the raw internal document representation is passed through the
**RendererRegistry** to produce the final output in the requested content format. Xberg
uses a comrak-based AST bridge for GFM Markdown and HTML5 rendering, ensuring high-fidelity
output with full table, heading, and list support.

```mermaid
flowchart LR
    Extractor["Extractor"] --> Result["ExtractedDocument"]
    Result --> RR["RendererRegistry"]
    RR --> GFM["GFM Markdown"]
    RR --> HTML["HTML5"]
    RR --> Djot["Djot"]
    RR --> Plain["Plain Text"]
    RR --> Custom["Custom Renderer"]

    style RR fill:#c8e6c9,stroke:#2e7d32
    style ID fill:#bbdefb,stroke:#1565c0
```

The RendererRegistry selects the appropriate renderer based on the requested content format
(`--content-format`). Built-in renderers cover Markdown (GFM via comrak), HTML5 (also via
comrak), Djot, and plain text. Custom renderers can be registered through the plugin system
to support additional output formats.

---

## Reranking

Reranking is a query-time operation separate from the extraction pipeline. After retrieving
candidate documents (typically from a vector database), reranking uses cross-encoder models
to jointly score (query, document) pairs and reorder by relevance.

Reranking is not part of extraction — it sits downstream for RAG workflows. The `rerank()`
API accepts a query and list of documents, runs them through a RerankerBackend (preset ONNX
model, custom HuggingFace model, LLM API, or plugin), and returns sorted `RerankedDocument`
results with scores.

The RerankerRegistry manages backends by name (e.g., `"fast"`, `"my-llama-reranker"`), allowing
runtime registration and selection. See [Reranking Concepts](/guides/reranking/) for preset details.

---

## Why Rust?

**Speed.** Rust compiles to native machine code with LLVM optimizations. PDF parsing uses
xberg-native-pdf — a pure-Rust library with no system-library overhead. Text processing uses SIMD
instructions to handle multiple characters per CPU cycle. Batch extraction runs on all CPU
cores through Tokio's async runtime.

**Safety.** Rust's type system and ownership model catch entire categories of bugs at
compile time. No null pointer exceptions, no data races, no buffer overflows, no
use-after-free. If it compiles, those runtime errors can't happen.

**Real concurrency.** Unlike Python (limited by the GIL), Rust executes on all available
cores simultaneously. Tokio's work-stealing scheduler distributes async tasks efficiently.
File I/O is non-blocking, so threads never stall waiting on disk.

For detailed performance analysis, see [Performance](/guides/development/#performance).

---

## Using Xberg from Rust

The Rust core is a standalone library. You don't need Python or Node.js to use it:

```rust title="main.rs"
use xberg::{extract, ExtractInput, ExtractionConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig::default();
    let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
    if let Some(document) = output.results.first() {
        println!("Extracted: {}", document.content);
    }
    Ok(())
}
```

This makes Xberg a fit for Rust-native applications, command-line tools, high-performance
API servers, and embedded systems where Python or Node.js aren't practical.

---

## What to Read Next

- [Extraction Pipeline](/concepts/extraction-pipeline/) - how files flow through the system stage by stage
- [Plugin System](/concepts/plugin-system/) - extending Xberg with custom extractors, OCR backends, and processors
- [Performance](/guides/development/#performance) - why Rust matters for extraction performance
- [Creating Plugins](/guides/plugins/) - step-by-step plugin development guide
