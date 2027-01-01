<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://cdn.jsdelivr.net/gh/xberg-io/assets@v1/banner/readme-banner-dark.svg">
    <img alt="Xberg" width="420" src="https://cdn.jsdelivr.net/gh/xberg-io/assets@v1/banner/readme-banner-light.svg">
  </picture>
</p>

# Xberg

[![Built with alef](https://img.shields.io/badge/built%20with-alef%20%D7%90-007ec6)](https://github.com/xberg-io/alef)

[![Rust](https://img.shields.io/crates/v/xberg?label=Rust&color=007ec6)](https://crates.io/crates/xberg)
[![Python](https://img.shields.io/pypi/v/xberg?label=Python&color=007ec6)](https://pypi.org/project/xberg/)
[![TypeScript](https://img.shields.io/npm/v/@xberg-io/xberg?label=TypeScript&color=007ec6)](https://www.npmjs.com/package/@xberg-io/xberg)
[![WASM](https://img.shields.io/npm/v/@xberg-io/xberg-wasm?label=WASM&color=007ec6)](https://www.npmjs.com/package/@xberg-io/xberg-wasm)
[![Ruby](https://img.shields.io/gem/v/xberg?label=Ruby&color=007ec6)](https://rubygems.org/gems/xberg)
[![Java](https://img.shields.io/maven-central/v/io.xberg/xberg?label=Java&color=007ec6)](https://central.sonatype.com/artifact/io.xberg/xberg)
[![Go](https://img.shields.io/github/v/tag/xberg-io/xberg?label=Go&color=007ec6)](https://github.com/xberg-io/xberg/tree/main/packages/go)
[![C#](https://img.shields.io/nuget/v/Xberg?label=C%23&color=007ec6)](https://www.nuget.org/packages/Xberg/)

[![Docker](https://img.shields.io/badge/Docker-ghcr.io-007ec6?logo=docker&logoColor=white)](https://github.com/xberg-io/xberg/pkgs/container/xberg)
[![Helm chart](https://img.shields.io/badge/Helm-chart-007ec6?logo=helm&logoColor=white)](https://docs.xberg.io/guides/kubernetes/)

[![License: MIT](https://img.shields.io/badge/License-MIT-007ec6)](https://www.opensource.org/licenses/MIT)
[![Documentation](https://img.shields.io/badge/Docs-xberg-007ec6)](https://xberg.io/)
[![Hugging Face](https://img.shields.io/badge/Hugging%20Face-Xberg-007ec6)](https://huggingface.co/xberg-io)
[![Discord](https://img.shields.io/badge/Discord-Chat-007ec6)](https://discord.gg/xt9WY3GnKR)

High-performance document intelligence library for Rust. Extract text, metadata, transcripts, and structured information from PDFs, Office documents, images, audio/video, and 141 formats.

This is the core Rust library that powers the Python, TypeScript, and Ruby bindings.

> **Version {{ version }}**

## Installation

```toml
[dependencies]
xberg = { version = "{{ version }}", features = ["pdf"] }
tokio = { version = "1", features = ["rt", "macros"] }
```

The default features do not include PDF, Office, Excel, email, HTML or archive support. Enable the feature for each
format you read, or `full` for all of them. Extracted `content` is Markdown unless you set
`output_format: OutputFormat::Plain`.

Xberg uses a pure-Rust PDF backend (`xberg-native-pdf`) — no PDFium, no system libraries, and no
linking configuration required. For the full list of Cargo feature flags, see the
[Xberg documentation](https://docs.xberg.io).

## System Requirements

### ONNX Runtime

Features that run ONNX models, such as `embeddings`, `reranker` and `layout-detection`, download a prebuilt ONNX
Runtime at build time, so there is nothing to install. With the `ort-dynamic` feature Xberg loads ONNX Runtime at run
time instead: supply version 1.24 or newer, for example through `ORT_DYLIB_PATH`.

## Quick Start

```rust
use xberg::{extract, ExtractInput, ExtractionConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig::default();
    let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
    let document = &output.results[0];
    println!("{}", document.content);
    Ok(())
}
```

### Async Extraction

```rust
use xberg::{extract, ExtractInput, ExtractionConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig::default();
    let output = extract(ExtractInput::from_uri("document.pdf"), &config).await?;
    let document = &output.results[0];
    println!("{}", document.content);
    Ok(())
}
```

### Batch Processing

```rust
use xberg::{extract_batch, ExtractInput, ExtractionConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig::default();
    let inputs = vec![
        ExtractInput::from_uri("doc1.pdf"),
        ExtractInput::from_uri("doc2.pdf"),
        ExtractInput::from_uri("doc3.pdf"),
    ];
    let output = extract_batch(inputs, &config).await?;

    for document in output.results {
        println!("{}", document.content);
    }
    Ok(())
}
```

### MIME Detection Policy

`ExtractionConfig::mime_detection_policy` defaults to `MimeDetectionPolicy::PreferContent`. Use
`TrustExtension` to skip content sniffing when the filename has a supported extension, or `ContentOnly` to ignore
filename extensions. A specific explicit `ExtractInput::mime_type` remains authoritative; `application/octet-stream`
is treated as a generic placeholder and falls back to policy-based detection. A `FileExtractionConfig` override can
select a different policy for one batch item. Because uploaded and downloaded filenames are
attacker-controlled, use `TrustExtension` only for trusted sources; a misleading extension can otherwise route content
to the wrong extractor.

## OCR with Table Extraction

This example needs `features = ["pdf", "ocr"]`.

```rust
use xberg::{extract, ExtractInput, ExtractionConfig, OcrConfig, TesseractConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            tesseract_config: Some(TesseractConfig {
                enable_table_detection: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = extract(ExtractInput::from_uri("invoice.pdf"), &config).await?;
    let document = &output.results[0];

    for table in &document.tables {
        println!("{}", xberg::table_to_markdown(table));
    }
    Ok(())
}
```

## Password-Protected PDFs

```rust
use xberg::{extract, ExtractInput, ExtractionConfig, PdfConfig};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            passwords: Some(vec!["password1".to_string(), "password2".to_string()]),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = extract(ExtractInput::from_uri("protected.pdf"), &config).await?;
    let document = &output.results[0];
    Ok(())
}
```

## Extract from Bytes

```rust
use xberg::{extract, ExtractInput, ExtractionConfig};
use std::fs;

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let data = fs::read("document.pdf")?;
    let config = ExtractionConfig::default();
    let input = ExtractInput::from_bytes(data, "application/pdf", Some("document.pdf".to_string()));
    let output = extract(input, &config).await?;
    let document = &output.results[0];
    println!("{}", document.content);
    Ok(())
}
```

## Code Intelligence

Xberg integrates [tree-sitter-language-pack](https://docs.tree-sitter-language-pack.xberg.io) to parse and analyze source code files. The upstream pack provides **587 grammars** for programming languages, markup, and data formats. When you extract a source code file, Xberg automatically detects the language and produces structured analysis including functions, classes, imports, exports, symbols, diagnostics, and semantic code chunks.

The full analysis is in the `code_intelligence` field as a JSON value. The source chunks are also typed, in
`metadata.format` as `FormatMetadata::Code`; they are produced only when `chunk_max_size` is set.

```rust
use xberg::{
    extract, ExtractInput, ExtractionConfig, FormatMetadata, TreeSitterConfig, TreeSitterProcessConfig,
};

#[tokio::main]
async fn main() -> xberg::Result<()> {
    let config = ExtractionConfig {
        tree_sitter: Some(TreeSitterConfig {
            process: TreeSitterProcessConfig {
                structure: true,
                imports: true,
                exports: true,
                comments: true,
                docstrings: true,
                chunk_max_size: Some(2000),
                ..Default::default()
            },
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = extract(ExtractInput::from_uri("app.py"), &config).await?;
    let document = &output.results[0];

    if let Some(analysis) = &document.code_intelligence {
        println!("Language: {}", analysis["language"]);
        println!("Structure: {}", analysis["structure"]);
        println!("Imports: {}", analysis["imports"]);
    }

    if let Some(FormatMetadata::Code(code)) = &document.metadata.format {
        for chunk in &code.chunks {
            println!("Bytes {}..{} in {:?}", chunk.byte_start, chunk.byte_end, chunk.context_path);
        }
    }

    Ok(())
}
```

Requires the `tree-sitter` feature flag (included in `full`). See the [Xberg docs](https://docs.xberg.io/) for configuration details and examples in all languages.

## Features

The crate uses feature flags for optional functionality:

```toml
[dependencies]
xberg = { version = "{{ version }}", features = ["pdf", "excel", "ocr"] }
```

### Available Features

| Feature              | Description                | Binary Size |
| -------------------- | -------------------------- | ----------- |
| `pdf`                | PDF extraction (pure Rust) | +2MB        |
| `excel`              | Excel/spreadsheet parsing  | +3MB        |
| `office`             | DOCX, PPTX extraction      | +1MB        |
| `email`              | EML, MSG extraction        | +500KB      |
| `html`               | HTML to markdown           | +1MB        |
| `xml`                | XML streaming parser       | +500KB      |
| `archives`           | ZIP, TAR, 7Z extraction    | +2MB        |
| `ocr`                | OCR with Tesseract         | +5MB        |
| `language-detection` | Language detection         | +100KB      |
| `chunking`           | Text chunking              | +200KB      |
| `quality`            | Text quality processing    | +500KB      |

### Feature Bundles

```toml
xberg = { version = "{{ version }}", features = ["full"] }
# Or one of these bundles instead:
# xberg = { version = "{{ version }}", features = ["server"] }
# xberg = { version = "{{ version }}", features = ["cli"] }
```

## PDF Support

Xberg uses **xberg-native-pdf** — a pure-Rust PDF library with no system dependencies.
Enable PDF extraction with the `pdf` feature:

```toml
[dependencies]
xberg = { version = "{{ version }}", features = ["pdf"] }
```

No native libraries required. Works on all platforms including musl, Docker, and WASM.

## Patched `sysinfo` is not part of the published crate

This repository builds with a patched copy of `sysinfo` 0.39, which Xberg pulls in through `hf-hub` (model downloads).
Cargo applies `[patch.crates-io]` only to the workspace that declares it, so a project that depends on `xberg` from
crates.io gets upstream `sysinfo` without these two fixes:

- on iOS, upstream 0.39 uses network APIs that iOS does not provide
- on Linux, upstream 0.39 misses some cgroup memory limits, which are used to size download buffers

To get both fixes, copy [`vendored/sysinfo`](https://github.com/xberg-io/xberg/tree/main/vendored/sysinfo) into your
project and patch it in your workspace manifest:

```toml
[patch.crates-io]
sysinfo = { path = "vendored/sysinfo" }
```

## Documentation

**[API Documentation](https://docs.rs/xberg)** – Complete API reference with examples

**[https://docs.xberg.io](https://docs.xberg.io)** – User guide and tutorials

## License

MIT License (MIT) - see [LICENSE](../../LICENSE) for details.
