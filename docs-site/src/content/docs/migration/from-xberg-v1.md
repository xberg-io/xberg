---
title: "Migrating from Xberg 1.x to 2.0"
description: Every breaking change in Xberg 2.0 with before and after code, starting with the changes that raise no error.
---

Most 2.0 changes fail loudly: a removed field or argument stops the code from compiling or raises an error. A few do
not. Read [Changes that raise no error](#changes-that-raise-no-error) first, then the sections for the parts of Xberg
you use.

## Contents

- [Changes that raise no error](#changes-that-raise-no-error)
- [Cargo feature names](#cargo-feature-names)
- Defaults: [output format](#output-format), [caching](#caching-is-off-by-default),
  [pages](#pages-are-returned-only-on-request)
- Configuration: [overrides](#configuration-overrides-merge), [config files](#config-files-and-discovery),
  [environment variables](#environment-variables), [time limits](#time-limits), [stricter values](#stricter-values),
  [thread limits](#thread-limits)
- OCR: [OCR mode](#ocr-mode), [PaddleOCR settings](#paddleocr-settings), [preprocessing and
  languages](#ocr-preprocessing-and-languages)
- Results: [metadata](#results-and-metadata), [tables](#tables), [coordinate
  frames](#coordinate-frames-and-table-boxes), [image bytes](#image-bytes-in-json), [ODT and ODP
  images](#odt-and-odp-image-bytes), [structured formats](#structured-formats-no-longer-repeat-the-document), [PDF
  annotations](#pdf-annotations-and-form-fields)
- Output: [JSON, HTML and format names](#output-and-rendering), [custom renderers](#custom-renderers)
- Features: [chunking](#chunking), [embeddings and reranking](#embeddings-and-reranking),
  [keywords](#keyword-extraction-limits), [redaction](#redaction), [LLM calls](#llm-calls), [structured
  extraction](#structured-extraction-and-split), [language and token reduction](#language-and-token-reduction),
  [models](#models)
- [Errors and security limits](#errors-and-security-limits)
- [CLI flags](#cli-flags)
- [Server and MCP](#server-and-mcp)
- Rust: [inputs and calls](#rust-inputs-and-calls), [OCR backends](#ocr-backends), [plugins and
  engine](#plugins-and-engine), [removed items](#removed-items), [moved items and
  signatures](#moved-items-and-signatures), [helper crates](#helper-crates),
  [`xberg-native-pdf`](#direct-users-of-xberg-native-pdf)
- Bindings: [Go module path](#go-module-path), [other bindings](#other-binding-changes)
- Deployment: [platforms](#platforms-and-onnx-runtime), [Helm chart and images](#helm-chart-and-images),
  [container health check and telemetry](#container-health-check-and-telemetry)
- [What keeps working](#what-keeps-working)

## Changes that raise no error

| Change                                                                        | Who is affected                                                                                                              | What happens                                                                                                           |
| ----------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------- |
| [Default output format](#output-format)                                       | Callers that do not set `output_format`                                                                                      | `content` is Markdown, not plain text                                                                                  |
| [Caching](#caching-is-off-by-default)                                         | Callers that do not set `use_cache`                                                                                          | Results are not cached                                                                                                 |
| [Removed OCR keys](#removed-ocr-keys-are-ignored-in-some-bindings)            | WebAssembly properties set from JavaScript, Ruby hashes, Elixir maps, and JSON read by the PHP, Java, Kotlin, C# or Go types | The key is ignored and OCR runs in automatic mode                                                                      |
| [PaddleOCR settings key](#paddleocr-settings)                                 | Node.js plain objects and the bindings that ignore removed OCR keys, with `paddle_ocr_config` or `paddleOcrConfig`           | The key is ignored and the default PaddleOCR settings are used                                                         |
| [Constructor argument order](#constructor-argument-order-php-and-webassembly) | PHP and WebAssembly code that passes constructor arguments by position                                                       | A value can land in a different argument                                                                               |
| [Image DPI fields](#image-dpi-fields-are-optional)                            | Configurations with an `images` block                                                                                        | A block without a DPI field no longer sets the OCR density; one with a DPI field still does, even at its default value |
| [`pages` is returned on request](#pages-are-returned-only-on-request)         | Code that reads `pages` without asking for them                                                                              | `pages` is unset                                                                                                       |
| [Environment variables](#environment-variables)                               | Deployments that set `XBERG_*` variables for a section the config file lacks, or use a renamed variable                      | The variable is ignored; a warning is logged for a missing section                                                     |
| [Element ids and source keys](#results-and-metadata)                          | Code that stores `element_id` or reads `metadata.additional["source_index"]`                                                 | Ids differ; the key is absent                                                                                          |
| [Language codes](#language-and-token-reduction)                               | Code that compares `detected_languages` of OCR results with codes such as `en`                                               | Codes are ISO 639-3                                                                                                    |
| [Chunk boundaries](#chunking)                                                 | Stored YAML or semantic chunk collections                                                                                    | Boundaries and counts can differ                                                                                       |
| [HTML class hooks](#output-and-rendering)                                     | Stylesheets for styled HTML                                                                                                  | Some selectors stop matching                                                                                           |
| [ODT and ODP images](#odt-and-odp-image-bytes)                                | Code that reads image bytes from ODT or ODP files                                                                            | `data` is empty unless image data was requested                                                                        |
| [Structured formats](#structured-formats-no-longer-repeat-the-document)       | Code that reads `flattened_fields` or per-path keys                                                                          | The metadata keys are gone                                                                                             |
| [Keyword limits](#keyword-extraction-limits)                                  | Keyword extraction from more than 4 MiB of text                                                                              | Keywords are scored from a sample                                                                                      |
| [Image bytes in JSON](#image-bytes-in-json)                                   | JSON clients that read `images[].data` or an input's `bytes` as an integer array, or use `data_base64`                       | `data` is a Base64 string; `data_base64` and `include_data_base64` are removed                                         |
| [Table header rows](#tables)                                                  | Tables without a header row                                                                                                  | Markdown has an empty header row                                                                                       |
| [Configuration overrides](#configuration-overrides-merge)                     | `--config-json`, REST, MCP and per-input overrides given as JSON                                                             | Keys of a section that the override does not name are kept                                                             |
| [Object merge](#structured-extraction-and-split)                              | Structured extraction with `MergeMode::ObjectMerge`                                                                          | A field keeps its first non-null value, not the last                                                                   |
| [Config discovery](#config-files-and-discovery)                               | Setups that rely on a config file in a parent directory                                                                      | The file can be skipped, and the defaults are used                                                                     |
| [MIME types](#results-and-metadata)                                           | Code that compares `mime_type` with an alias such as `text/xml`                                                              | The canonical type is returned                                                                                         |
| [RTF hidden text](#results-and-metadata)                                      | RTF files                                                                                                                    | Hidden text is extracted                                                                                               |
| [PPTX page numbers](#results-and-metadata)                                    | Decks with reordered slides                                                                                                  | Pages follow the slide list                                                                                            |
| [Table boxes](#coordinate-frames-and-table-boxes)                             | Code that reads `Table.bounding_box`                                                                                         | The box is in the page's coordinate frame                                                                              |
| [Post-processor errors](#errors-and-security-limits)                          | Custom post-processors that stop an extraction with an error                                                                 | The error can become a processing warning                                                                              |
| [MCP results](#mcp-clients)                                                   | MCP clients that read content from `structured_content`                                                                      | It holds no document content, and the text block is cut at 100,000 characters                                          |
| [PaddleOCR numbers](#paddleocr-settings)                                      | Configurations with a PaddleOCR number out of range                                                                          | The value is clamped                                                                                                   |
| [Element file name](#results-and-metadata)                                    | Code that reads the title from `ElementMetadata.filename`                                                                    | The title is not there                                                                                                 |
| [Raw blocks in HTML](#output-and-rendering)                                   | HTML output of documents that carry raw blocks                                                                               | The blocks are escaped                                                                                                 |
| [Embedding time limit](#embeddings-and-reranking)                             | Extraction that embeds chunks with a local or hosted model                                                                   | If a batch takes more than 60 seconds, the chunks get no vectors and a warning is added                                |
| [`batch` output](#cli-flags)                                                  | Scripts that read the output of `xberg batch` without `--format`                                                             | The output is text, not JSON                                                                                           |

### Removed OCR keys are ignored in some bindings

`force_ocr`, `force_ocr_pages`, `disable_ocr` and `ocr_strategy` are replaced by `ocr_mode`. Whether a leftover 1.x key
still works depends on what reads it:

| Input                                                                                                                | Leftover 1.x key                                                |
| -------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------- |
| JSON, TOML and YAML configuration files                                                                              | Still read                                                      |
| Rust: `serde` on `ExtractionConfig` and `FileExtractionConfig`                                                       | Still read                                                      |
| Python: `ExtractionConfig.from_json`                                                                                 | Still read                                                      |
| C, Zig, Swift and Dart: configuration from a JSON string                                                             | Still read                                                      |
| Python: keyword argument on the `ExtractionConfig` dataclass                                                         | `TypeError`                                                     |
| Fields and setters in compiled languages                                                                             | Compile error                                                   |
| Node.js: plain object                                                                                                | `Validation` error (code 1003) that names the key and `ocrMode` |
| WebAssembly: `config.forceOcr = true` on an instance                                                                 | **Ignored** in JavaScript, reported by TypeScript               |
| Ruby: hash, or keyword arguments of `ExtractionConfig.new`                                                           | **Ignored**                                                     |
| Elixir: map                                                                                                          | **Ignored**                                                     |
| PHP `ExtractionConfig::from_json`, Java and Kotlin JSON mapping, C# `ExtractionConfig.FromJson`, Go `json.Unmarshal` | **Ignored**                                                     |

An ignored `disable_ocr: true` means that OCR can run again. TypeScript reports an unknown key only for an object
literal that is assigned to the type directly, not behind `as ExtractionConfig` and not in JavaScript. Search your code
for all four names, in both spellings, before you upgrade:

```bash
grep -rnE 'force_?ocr|disable_?ocr|ocr_?strategy' -i .
```

Then replace each of them as shown in [OCR mode](#ocr-mode).

### Constructor argument order: PHP and WebAssembly

PHP and WebAssembly constructors take their arguments by position, required ones first. Fields that were added, removed
or made optional moved the arguments after them:

| Constructor                                                                           | Change                                                                                                                                                                                                                                                                                                                                                                                                                   |
| ------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ExtractionConfig`                                                                    | `forceOcr`, `ocrStrategy`, `disableOcr` (positions 4 to 6) became one `ocrMode` (position 4), and the later `forceOcrPages` and `concurrency` are gone. `extractionTimeoutSecs` is now a required argument, at position 5. `allowRawHtml` was added after `maxArchiveDepth`                                                                                                                                              |
| `FileExtractionConfig` (WebAssembly only)                                             | The four OCR arguments became one `ocrMode` (position 4), so the arguments after them move three positions earlier. `timeoutSecs` is now `extractionTimeoutSecs`                                                                                                                                                                                                                                                         |
| `ExtractionConfig` (PHP, WebAssembly, Java, Kotlin, Python)                           | A new image classification argument was inserted before the QR code one. Named arguments and the Java builder are not affected                                                                                                                                                                                                                                                                                           |
| `ImageExtractionConfig`                                                               | `includeDataBase64` is removed and `injectPlaceholders` is now argument 2. The order is `extractImages`, `injectPlaceholders`, `classify`, `includePageRasters`, `runOcrOnImages`, `ocrTextOnly`, `appendOcrText`, `outputFormat`, `svg` (WebAssembly only), `textLayerImagePolicy` (new), `targetDpi`, `maxImageDimension`, `autoAdjustDpi`, `minDpi`, `maxDpi`, `maxImagesPerPage`, `textLayerMaxImageDimension` (new) |
| `PdfConfig`                                                                           | `annotationsInContent` was added after `keepWhiteText`, so `passwords` and everything after it move by one                                                                                                                                                                                                                                                                                                               |
| `Table`                                                                               | `markdown` is removed, so `pageNumber` and `cellStyles` move one position earlier. `hasHeader` and `cellAnnotations` were added after `cellStyles`, so `boundingBox`, `tableId` and `columns` move one position later                                                                                                                                                                                                    |
| `KeywordConfig`                                                                       | `maxInputBytes` was added as argument 3                                                                                                                                                                                                                                                                                                                                                                                  |
| `LayoutDetectionConfig`                                                               | `rectifyPages` was added before `model`                                                                                                                                                                                                                                                                                                                                                                                  |
| `RedactionConfig`                                                                     | `countries` was added before `ner`                                                                                                                                                                                                                                                                                                                                                                                       |
| `SecurityLimits`                                                                      | `maxHtmlElements` was added before `maxPages`, so a `maxPages` value passed by position now sets `maxHtmlElements`                                                                                                                                                                                                                                                                                                       |
| `OcrConfig`                                                                           | `paddleOcrConfig` is gone, so `paddleOcrSettings` through `autoRotate` move one position earlier. `vlmEscalationMaxPages` was added before `vlmConfig`. In WebAssembly `tessdataBytes` is also gone, so `tessdataPath` and `tessdataModel` move one position earlier                                                                                                                                                     |
| `OcrPipelineStage`                                                                    | `paddleOcrConfig` is gone, so the arguments after it move one position earlier                                                                                                                                                                                                                                                                                                                                           |
| `ExtractedDocument`                                                                   | `outputFormatDowngraded` was added before `extractionMethod`, `pdfPageCoordinateFrames` and `ocrPageCoordinateFrames` were added before `elements`, and `djotContent` is removed                                                                                                                                                                                                                                         |
| `StructuredDataResult`                                                                | `textFields` and `flattened` are removed, and `textFieldCount` was added before `value`                                                                                                                                                                                                                                                                                                                                  |
| `EmbeddingConfig`, `SparseEmbeddingConfig`, `LateInteractionConfig`, `RerankerConfig` | `maxEmbedDurationSecs` or `maxRerankDurationSecs` became the required `embedTimeoutSecs` or `rerankTimeoutSecs`, directly after `showDownloadProgress`, so the arguments after that position moved                                                                                                                                                                                                                       |
| `TranscriptionConfig`                                                                 | `timeoutMs` is removed, and the required `transcriptionTimeoutSecs` is argument 4, before `allowNetwork`                                                                                                                                                                                                                                                                                                                 |
| `TranslationConfig`                                                                   | `maxSegmentChars` was added as argument 3, before `llm`                                                                                                                                                                                                                                                                                                                                                                  |
| `Metadata`                                                                            | `jsonSchema` and `error` are removed, so the arguments after them move earlier                                                                                                                                                                                                                                                                                                                                           |
| `TableDiff`                                                                           | `toIndex` is removed, so `cellChanges` is argument 2                                                                                                                                                                                                                                                                                                                                                                     |

In WebAssembly, start from the defaults and set properties instead. That does not depend on the order:

```typescript
// Before
const config = new WasmExtractionConfig(/* arguments by position */);

// After
const config = WasmExtractionConfig.default();
config.ocrMode = { mode: "force" };
```

In PHP, check every positional call against the new signature, or build the object with `from_json`, which uses names.

### Image DPI fields are optional

`target_dpi`, `min_dpi`, `max_dpi`, `max_image_dimension` and `auto_adjust_dpi` on `ImageExtractionConfig` can now be
unset, and they are unset by default. The values used for an unset field did not change: 300, 72, 600, 4096 and `true`.

What changed is when an `images` block sets the density at which PDF pages are rendered for OCR:

- **1.x:** any `images` block did, also one written only for `inject_placeholders`.
- **2.0:** only a block that sets at least one of the five fields does. Without one, a scanned page keeps its own
  density, as it does without an `images` block.

A field set to its default value counts as set. `target_dpi: 300` selects 300 DPI and takes precedence over the density
of the scan. This matters for configurations that were saved by 1.x with every default written out: remove the five
fields if you did not choose them.

```json
{ "images": { "inject_placeholders": false, "target_dpi": 300, "min_dpi": 72, "max_dpi": 600 } }
```

```json
{ "images": { "inject_placeholders": false } }
```

Code that reads these fields must handle the unset case: `Option` in Rust, `None` in Python, `undefined` in TypeScript,
a pointer in Go and a nullable type in Java and C#. In Rust, wrap the values:

```rust
// Before
let images = ImageExtractionConfig { target_dpi: 600, ..Default::default() };

// After
let images = ImageExtractionConfig { target_dpi: Some(600), ..Default::default() };
```

## Cargo feature names

Update Cargo manifests and build commands that select these features on the `xberg` crate.

| 1.x feature           | 2.0 feature                |
| --------------------- | -------------------------- |
| `tesseract-dynamic`   | `ocr-tesseract-dynamic`    |
| `bundle-tessdata-eng` | `ocr-tesseract-bundled-eng` |

These features select system Tesseract linking and bundled English training data, respectively.

## Output format

The default `output_format` is Markdown; it was plain text in 1.x. To keep plain text, set it:

```rust
use xberg::{ExtractionConfig, OutputFormat};

let config = ExtractionConfig { output_format: OutputFormat::Plain, ..Default::default() };
```

| Where                 | Plain text                                |
| --------------------- | ----------------------------------------- |
| Python                | `ExtractionConfig(output_format="plain")` |
| TypeScript            | `{ outputFormat: "plain" }`               |
| JSON and config files | `"output_format": "plain"`                |
| CLI                   | `--content-format plain`                  |
| Environment           | `XBERG_OUTPUT_FORMAT=plain`               |

`text` and `md` are still aliases of `plain` and `markdown`. A `layout` section with plain output is now a validation
error: remove `layout`, or choose another output format such as Markdown, Djot or HTML.

## Caching is off by default

`use_cache` defaults to `false`, so the library, `serve`, `mcp` and the API write no extraction or OCR cache unless you
ask for it:

```toml
use_cache = true
```

```rust
let config = ExtractionConfig { use_cache: true, ..Default::default() };
```

`XBERG_CACHE_ENABLED=true` does the same for `serve`, `mcp` and callers of `apply_env_overrides`. The CLI `extract` and
`batch` commands still cache unless the config file sets `use_cache`.

`cache_namespace` must be 1 to 128 ASCII letters, digits, `-`, `_` or `.`, and must not start with `.`. Anything else is
a validation error; 1.x turned the cache off.

`xberg cache stats` and `xberg cache clear` use the Xberg cache directory (`XBERG_CACHE_DIR`, else the platform cache
directory) instead of `./.xberg`. Pass `--cache-dir <BASE>` for another one.

## Pages are returned only on request

`pages` is returned only when `pages.extract_pages` is `true`. 1.x returned it for every paged format. Page counts and
page boundaries in the metadata are unchanged.

**Rust:**

```rust
use xberg::{ExtractionConfig, PageConfig};

let config = ExtractionConfig {
    pages: Some(PageConfig { extract_pages: true, ..Default::default() }),
    ..Default::default()
};
```

**Python:**

```python
from xberg import ExtractionConfig, PageConfig

config = ExtractionConfig(pages=PageConfig(extract_pages=True))
```

**TypeScript:**

```typescript
const config: ExtractionConfig = { pages: { extractPages: true } };
```

Chunking, element-based output, the PDF heading hierarchy, vector geometry and plan regions turn the setting on by
themselves.

## Configuration overrides merge

`--config-json` and the configuration of REST and MCP requests are merged into the configured sections (JSON Merge
Patch, RFC 7386). 1.x replaced each top-level section.

```bash
# config file: [ocr] backend = "paddle-ocr", language = "deu"
# 1.x replaced the whole ocr section; 2.0 keeps the backend and changes the language
xberg extract scan.pdf --config xberg.toml --config-json '{"ocr": {"language": "eng"}}'

# drop an inherited key with null
xberg extract scan.pdf --config xberg.toml --config-json '{"ocr": {"backend": null, "language": "eng"}}'
```

Send `null` for every inherited key or section you want to drop. `null` restores the default.

- Per-input overrides given as JSON (REST, MCP, CLI `--file-configs`) are merged over the batch configuration in the
  same way, except that a section set to `null` inherits it.
- A `FileExtractionConfig` built in Rust or a language binding still replaces a section as a whole.
- Every per-input override is validated after it is merged and before any input is extracted. One invalid override, or
  one that conflicts with a batch setting (plain output over a configured `layout` section, for example), fails the
  whole call with a validation error.
- A REST or MCP request cannot change the section that holds a configured LLM stage unless the operator sets
  `XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1`. Send `"vlm_config": null` inside `ocr` to drop a configured VLM stage.

## Config files and discovery

- Discovery stops after the first directory that contains `.git`, at your home directory, and before any directory that
  another user owns (Unix). Name a file outside these limits, for example a mounted file in a directory the container
  user does not own:

  ```bash
  xberg serve --config /etc/xberg/xberg.toml
  ```

- `serve` reads `[server]` and `mcp` reads `[mcp]` only from a file named with `--config`.
- A wrong type or unknown key in `[server]` or `[mcp]` is an error. 1.x started with the server defaults.

## Environment variables

| 1.x                                                                | 2.0                                                  |
| ------------------------------------------------------------------ | ---------------------------------------------------- |
| `XBERG_CHUNKING_MAX_CHARS`                                         | `XBERG_CHUNKING_MAX_SIZE`                            |
| `XBERG_CHUNKING_MAX_OVERLAP`                                       | `XBERG_CHUNKING_OVERLAP`                             |
| `XBERG_LAYOUT_PRESET`                                              | Removed: add a `[layout]` section or pass `--layout` |
| `XBERG_PDF_OXIDE_MAX_DECOMPRESS_MB`, `PDF_OXIDE_MAX_DECOMPRESS_MB` | `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB`                 |

The two old PDF decompression variables are ignored by every part of Xberg, including the CLI, the server and the
bindings. If you set one, set the new name instead.

A variable no longer creates the configuration section it belongs to. When the section is absent, the variable is
ignored with a warning. Add the section to the config file:

| Variables                                                                                                           | Section needed          |
| ------------------------------------------------------------------------------------------------------------------- | ----------------------- |
| `XBERG_OCR_LANGUAGE`, `XBERG_OCR_BACKEND`, `XBERG_OCR_MODEL_VERSION`, `XBERG_OCR_MODEL_TIER`, `XBERG_VLM_OCR_MODEL` | `ocr`                   |
| `XBERG_CHUNKING_*`                                                                                                  | `chunking`              |
| `XBERG_VLM_EMBEDDING_MODEL`, `XBERG_EMBEDDING_PLUGIN_NAME`                                                          | `chunking.embedding`    |
| `XBERG_TOKEN_REDUCTION_MODE`                                                                                        | `token_reduction`       |
| `XBERG_LLM_MODEL`                                                                                                   | `structured_extraction` |
| `XBERG_CSV_*`                                                                                                       | `csv`                   |

Without an `[ocr]` table, images embedded in documents are not OCRed, the PDF OCR fallback runs only for a PDF with no
native text, and layout detection does not guide OCR of image files. To restore this:

```toml
[ocr]
backend = "tesseract"
```

The Helm chart always sets `XBERG_OCR_LANGUAGE`, so `xberg.ocrLanguage` takes effect only with an `[ocr]` table in
`xberg.config`.

`serve`, `mcp`, `doctor` and `ExtractionConfig::apply_env_overrides` validate the configuration after applying the
variables, so an invalid combination now stops them. A built-in `XBERG_OUTPUT_FORMAT` name in the wrong case is an
error.

## Time limits

Every time limit is in whole seconds, `0` means no limit, `null` means the default, and a value above 604800 (seven
days) is rejected. In 1.x, `extraction_timeout_secs: 0` expired at once. Several fields are renamed without aliases:

| 1.x                                          | 2.0                                              |
| -------------------------------------------- | ------------------------------------------------ |
| per-input `timeout_secs`                     | `extraction_timeout_secs`                        |
| `max_embed_duration_secs`                    | `embed_timeout_secs`                             |
| `max_rerank_duration_secs`                   | `rerank_timeout_secs`                            |
| `transcription.timeout_ms = 600000`          | `transcription.transcription_timeout_secs = 600` |
| `"extraction_timeout_secs": null` (no limit) | `"extraction_timeout_secs": 0`                   |

In Rust these fields are `u64` instead of `Option<u64>`:

```rust
// Before
let config = ExtractionConfig { extraction_timeout_secs: Some(120), ..Default::default() };

// After
let config = ExtractionConfig { extraction_timeout_secs: 120, ..Default::default() };
```

The time limit covers URL fetches and crawls too: one that takes longer than `extraction_timeout_secs` (default 600
seconds) returns a timeout. For URLs that a batch fetches together, the limit covers each page's conversion and not the
shared fetch.

## Stricter values

- Enum values are matched exactly: `markdown` not `Markdown`, `latex_ocr` not `latexocr` or `latex-ocr`, `source` not
  `code`, `outputs` not `output`. An output format name that is not built in, including a differently cased one, is read
  as the name of a custom renderer.
- `TokenReductionOptions.mode` is the `ReductionLevel` enum and `TesseractConfig.output_format` is
  `TesseractOutputFormat`. Both use lowercase names only (`"off"`, not `"Off"`).
- `ImageExtractionConfig.max_image_dimension` is unsigned.
- `RegionKind` values are `figure`, `dense_table`, `complex_layout` and `caption`.
- `images.min_dpi` above `images.max_dpi` is a validation error.
- `url.crawl.browser.endpoint` in a build without the `url-ingestion-browser` feature is a validation error; 1.x ignored
  it. Remove it, or use the Core or Full Docker image.
- A zero `concurrency.max_threads`, `concurrency.max_concurrent_ocr`, `max_concurrent_extractions`, embedding, sparse or
  late-interaction `batch_size`, or `chunking.embedding.dimensions` is a validation error, as is an unknown
  `chunking.preset`.
- With `ocr.pipeline` set, `ocr.backend_options` may hold only `source_dpi` and `source_region_max_calls`. Move other
  keys to `ocr.pipeline.stages[].backend_options`.
- Candle OCR `backend_options` keys are snake_case (`cache_dir`, `hf_revision`, `model_path`, `model_id`, `full_page`,
  `layout_mode`, `enable_chart_understanding`).
- `--layout-table-model` and `--layout-formula-model` reject an unknown value.
- `str::parse` for `PiiCategory` and `EntityCategory` rejects a name that is not built in. 1.x returned `Custom`:

```rust
// Before
let category: PiiCategory = label.parse()?;

// After: a name that is not built in becomes Custom
let category = PiiCategory::from(label.to_string());
```

`EntityCategory::from` does the same for entity categories.

## Thread limits

`ExtractionConfig.concurrency` is removed, and API and MCP requests that send `concurrency` are rejected. Size the
process once before the first extraction, or set a budget per call:

```rust
// Before
let config = ExtractionConfig {
    concurrency: Some(ConcurrencyConfig { max_threads: Some(4), ..Default::default() }),
    ..Default::default()
};

// After: once per process
xberg::configure_runtime(&xberg::ConcurrencyConfig { max_threads: Some(4), ..Default::default() })?;

// or per call
let options = xberg::ExtractOptions::new().with_max_threads(4);
let result = xberg::extract_with_options(input, &config, &options).await?;
```

CLI flags and the `[concurrency]` section of CLI and server config files keep working. `ExtractionConfig::from_file`,
the other `from_*_file` loaders and `discover` reject that section.

On ONNX Runtime, every session in the process now computes on one shared thread pool sized by
`OrtSessionOptions::max_threads` at the first model load. The Sceptre backend option `concurrency.max_threads` no longer
caps Sceptre's inference threads; set `OrtSessionOptions::max_threads` before the first model load instead.

## OCR mode

One `ocr_mode` on `ExtractionConfig` and `FileExtractionConfig` replaces four switches:

| 1.x                                   | 2.0 (JSON)                                                     |
| ------------------------------------- | -------------------------------------------------------------- |
| nothing set                           | `"ocr_mode": {"mode": "auto"}` (default)                       |
| `"force_ocr": true`                   | `"ocr_mode": {"mode": "force"}`                                |
| `"force_ocr_pages": [1, 3]`           | `"ocr_mode": {"mode": "force_pages", "pages": [1, 3]}`         |
| `"disable_ocr": true`                 | `"ocr_mode": {"mode": "disabled"}`                             |
| `"ocr_strategy"` set to scanned pages | `"ocr_mode": {"mode": "scanned_pages", "min_confidence": 0.7}` |

**Rust:**

```rust
// Before
let config = ExtractionConfig { force_ocr: true, ..Default::default() };

// After
use xberg::{ExtractionConfig, OcrMode};

let config = ExtractionConfig { ocr_mode: OcrMode::Force, ..Default::default() };
let pages = ExtractionConfig { ocr_mode: OcrMode::ForcePages { pages: vec![1, 3] }, ..Default::default() };
let scans = ExtractionConfig { ocr_mode: OcrMode::ScannedPages { min_confidence: 0.7 }, ..Default::default() };
```

`OcrStrategy` is deprecated.

**Python:**

```python
# Before
config = ExtractionConfig(force_ocr=True)

# After
from xberg import ExtractionConfig, OcrMode

config = ExtractionConfig(ocr_mode="force")
pages = ExtractionConfig(ocr_mode=OcrMode({"mode": "force_pages", "pages": [1, 3]}))
scans = ExtractionConfig(ocr_mode=OcrMode({"mode": "scanned_pages", "min_confidence": 0.7}))
```

**TypeScript:**

```typescript
// Before
const config: ExtractionConfig = { disableOcr: true };

// After
const config: ExtractionConfig = { ocrMode: { mode: "disabled" } };
const pages: ExtractionConfig = { ocrMode: { mode: "force_pages", pages: [1, 3] } };
const scans: ExtractionConfig = { ocrMode: { mode: "scanned_pages", minConfidence: 0.7 } };
```

**Other languages** (forced OCR):

| Language            | 2.0                                                                                                                                                                          |
| ------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Go                  | `OcrModeForce{}`, `OcrModeForcePages{Pages: ...}`, `OcrModeScannedPages{MinConfidence: 0.7}` or `OcrModeDisabled{}` in the `OcrMode` field (an interface; `nil` means unset) |
| Java                | `.withOcrMode(new OcrMode.Force())` on the builder                                                                                                                           |
| Kotlin              | `OcrMode.Force`, `OcrMode.ForcePages(listOf(1, 3))`                                                                                                                          |
| C#                  | `OcrMode = new OcrMode.Force()`                                                                                                                                              |
| Ruby                | `{ 'ocr_mode' => { 'mode' => 'force' } }`                                                                                                                                    |
| Elixir              | `%{"ocr_mode" => %{"mode" => "force"}}`                                                                                                                                      |
| WebAssembly         | `config.ocrMode = { mode: "force" }`                                                                                                                                         |
| C, Zig, Swift, Dart | `{"ocr_mode": {"mode": "force"}}` in the configuration JSON                                                                                                                  |

Three rules differ from 1.x:

- A page list that contains page `0` is an error. 1.x logged a warning and ignored it.
- `ocr_mode` next to one of the four old keys is an error.
- A per-file `ocr_mode` replaces the batch mode as a whole.

Configuration is written with `ocr_mode`, so a file saved by 2.0 cannot be read back by 1.x. The CLI flags
`--force-ocr` and `--disable-ocr` and the `XBERG_DISABLE_OCR` variable still exist. `extract` and `batch` also accept
`--ocr-mode auto|scanned-pages|force|disabled`.

## Tesseract region replay limit

Move `source_region_max_calls` from a Tesseract stage's `backend_options` to `ocr.backend_options`. The limit applies
to the entire document. An explicit Tesseract stage rejects a non-null value for this key.

## PaddleOCR settings

`paddle_ocr_config` on `OcrConfig` and `OcrPipelineStage` is removed. Move its keys to `paddle_ocr_settings`, which is
typed. It accepts snake_case names only and rejects an unknown key, where the old field accepted camelCase and kept
unknown keys.

```json
{ "ocr": { "backend": "paddle-ocr", "paddle_ocr_config": { "modelTier": "medium" } } }
```

```json
{ "ocr": { "backend": "paddle-ocr", "paddle_ocr_settings": { "model_tier": "medium" } } }
```

**Python:**

```python
from xberg import OcrConfig, PaddleOcrConfig

config = OcrConfig(backend="paddle-ocr", paddle_ocr_settings=PaddleOcrConfig(model_tier="medium"))
```

**TypeScript** (the fields of the typed object are camelCase, as everywhere in this binding):

```typescript
const ocr: OcrConfig = { backend: "paddle-ocr", paddleOcrSettings: { modelTier: "medium" } };
```

A configuration file, REST or MCP request that still sets `paddle_ocr_config` is read with the 1.x leniency for the
whole 2.x series and sets `paddle_ocr_settings`, which wins when both are present. Node.js plain objects and the
bindings marked **Ignored** in [Removed OCR keys](#removed-ocr-keys-are-ignored-in-some-bindings) drop it without an
error.

PaddleOCR numbers outside their range are clamped when a configuration or request is read: thresholds and `drop_score`
0 to 1, `det_db_unclip_ratio` 1 to 3, `det_limit_side_len` 64 to 4096 (`0`, which meant no downscaling, now selects
4096), `rec_batch_num` 1 to 64 and `padding` 0 to 100.

## OCR preprocessing and languages

Image preprocessing is read by more than one backend, so it moved from `tesseract_config` to `ocr`. A pipeline stage can
set its own `preprocessing`.

```json
{ "ocr": { "tesseract_config": { "preprocessing": { "deskew": true } } } }
```

```json
{ "ocr": { "preprocessing": { "deskew": true } } }
```

JSON, TOML and YAML input still reads the old `preprocessing` key; when both are present, `ocr.preprocessing` wins. In
Rust, set `OcrConfig::preprocessing`.

Three settings are removed, and a configuration that sets one is a validation error:

| Removed                      | Use instead                                                                          |
| ---------------------------- | ------------------------------------------------------------------------------------ |
| `tesseract_config.language`  | `ocr.language`                                                                       |
| `tesseract_config.use_cache` | `use_cache`                                                                          |
| `preprocessing.auto_rotate`  | `ocr.auto_rotate` (still read inside the old `tesseract_config.preprocessing` block) |

Two inputs that 1.x tolerated are now errors:

- A language in `ocr.language` that the backend cannot read. PaddleOCR read it with its English model in 1.x. Tesseract
  model names are canonical; ISO 639 codes and English names are aliases.
- An unknown or wrongly typed `backend_options` key for a built-in backend.

## Results and metadata

`source_index`, `source_uri`, `source_kind` and `final_uri` moved from `metadata.additional` to `metadata.source`, also
in CLI JSON and JSONL:

```python
# Before
index = doc.metadata.additional["source_index"]

# After
index = doc.metadata.source.index  # also .uri, .kind and .final_uri
```

Other changes to results:

- In `uris` of URL results, `mailto:` links have the kind `Email`, links to a fragment have the kind `Anchor`, and
  relative and duplicate links are listed once, with the resolved address.
- ODP speaker notes and master-page text are ordinary paragraphs with a `role` attribute, no longer `raw_block` nodes
  with the format `odp-speaker-notes` or `odp-master-page`.
- An iWork package without any `.iwa` member, such as an unsupported layout, is a parsing error instead of an empty
  result.
- Element ids include the element's position, so all ids differ from 1.x.
- `ElementMetadata.filename` no longer holds the document title. Read `metadata.title`.
- `djot_content`, its structure types and `djot_content_to_djot` are removed. Djot output is unchanged.
- `Metadata.error`, `Metadata.json_schema` and `ErrorMetadata` are removed. Batch failures are in
  `ExtractionResult.errors`.
- `output_format_downgraded` is new: it is `true` when the requested format could not be returned and `content` holds
  plain text.
- MIME types are canonical: a declared alias such as `text/xml` or `video/webm` is returned as `application/xml` or
  `audio/webm`, and `supported_mime_types()` lists canonical types only. Compare with `canonical_mime_type(value)`.
  `SupportedFormat` has a new `aliases` field, and a type without a file extension has an empty `extension`.
- `created_at` and `modified_at` from PDF, office, RTF, HWPX, email, MSG, PST, markup, e-book and audio files are RFC 3339 or
  absent. Text that names no date is in `metadata.additional["source_date"]` or `["source_modified_date"]`.
- The GeoJSON summary moved from `metadata.additional.geojson_summary` to `metadata.format` (`format_type` `geojson`).
- `extraction_method` and keys that start with `xberg:` are no longer copied from a document into `metadata.additional`.
  LaTeX title, author and date are only in `metadata.title`, `created_by` and `created_at`.
- RTF text marked hidden is now extracted. Set `content_filter.include_hidden_text` to `false` to drop it. That setting
  also drops hidden PPTX slides and hidden spreadsheet sheets, and `include_comments: false` also drops RTF, PPTX,
  spreadsheet, ODT and ODP comments.
- PPTX slides follow the presentation's slide list, so page numbers of reordered decks change. PPTX Markdown tables are
  no longer padded to column width.
- In a diff, `metadata_changed` is a list of `MetadataChange { field, before, after }` (an added field has no `before`,
  a removed one no `after`), `TableDiff.to_index` is removed (use `from_index`) and `max_content_chars` counts
  characters.
- `detected_languages`, `chunks`, `elements`, `annotations`, `children`, `uris`, `revisions`, `llm_usage`, `entities`,
  `ocr_page_failures`, `detected_language_confidences`, `pdf_page_coordinate_frames`, `ocr_page_coordinate_frames`,
  `extracted_keywords`, `page_classifications`, `layout_regions`, `viewports`, `qr_codes`, `images`, `pages`,
  `ocr_elements` and the `boundaries` and `pages` of `PageStructure` are plain lists: replace `Option` handling with an
  empty check. JSON omits an empty list, `tables` included, and `null` for one of these fields
  no longer deserializes. A result no longer tells a step that found nothing from a step that did not run.
- The `metadata` of an element omits unset keys and an empty `additional` instead of writing `null` or `{}`. Treat an
  absent key as unset.
- Table cells of EPUB files and HTML emails have their white space collapsed and trimmed, and the tables carry
  `cell_annotations`.
- Two 1.x JSON keys are no longer read: `cleaned_text` of email results (use `content`) and `class` of layout regions
  (use `class_name`).

## Tables

`table_to_markdown` renders a table as Markdown from its cells, so the result is the same before and after a JSON round
trip. It replaces the stored `Table.markdown`, which is removed.

| Language                | Before                               | After                                                                      |
| ----------------------- | ------------------------------------ | -------------------------------------------------------------------------- |
| Rust                    | `table.markdown`                     | `xberg::table_to_markdown(&table)`                                         |
| Python                  | `table.markdown`                     | `table_to_markdown(table)`                                                 |
| TypeScript, WebAssembly | `table.markdown`                     | `tableToMarkdown(table)`                                                   |
| Go                      | `table.Markdown`                     | `xberg.TableToMarkdown(table)`, which also returns an error                |
| Java                    | `table.markdown()`                   | `Xberg.tableToMarkdown(table)`                                             |
| PHP                     | `$table->markdown`                   | `\Xberg\XbergApi::tableToMarkdown($table)`                                 |
| Elixir                  | `table.markdown`                     | `Xberg.table_to_markdown(table)`                                           |
| C#                      | `table.Markdown`                     | `XbergConverter.TableToMarkdown(table)`                                    |
| Kotlin                  | `table.markdown`                     | `Xberg.tableToMarkdown(table)`                                             |
| Ruby                    | `table.markdown`                     | `Xberg.table_to_markdown(table)`                                           |
| Dart                    | `table.markdown`                     | `await XbergBridge.tableToMarkdown(table)`                                 |
| Swift                   | `table.markdown`                     | `try tableToMarkdown(table: table)`                                        |
| C                       | `xberg_table_markdown(table)`        | `xberg_table_to_markdown(table)`; free the string with `xberg_free_string` |
| Zig                     | the `markdown` key of the table JSON | `xberg.table_to_markdown(table_json)`                                      |

`Table` has two new fields:

- `has_header` (default `true`) is `false` when the table is known to have no header row, as in CSV, Org, Typst, PDF,
  HTML, EPUB, HTML email, AsciiDoc, RST, DocBook, JATS, LaTeX `longtable`, ODT, ODP and PPTX tables without one. A PDF
  table with ruled lines and no header row now gets an empty header row in `content`.
- `cell_annotations` lists the equations, superscripts, subscripts, underlines and strikethroughs of single cells.

JSON written by 1.x can still be read; a missing `has_header` reads as `true`. Rust code that builds a `Table` must name
the new fields or use the defaults:

```rust
// Before: every field named
let table = Table { cells, markdown, page_number, bounding_box, table_id, cell_styles, columns };

// After
let table = Table { cells, page_number, ..Default::default() };
```

In Rust, `ExtractedDocument.tables` is `Vec<Arc<Table>>`, so tables are shared instead of copied. Build one with
`Arc::new`, change it with `Arc::make_mut`, take ownership with `Arc::unwrap_or_clone`, and write
`.map(|t| xberg::table_to_markdown(t))` where you passed `xberg::table_to_markdown` to `map`. Serializing
`&doc.tables` on its own needs the `rc` feature of `serde`.

## Coordinate frames and table boxes

Per-page coordinate frames are typed on the result, in addition to the keys in `metadata.additional` that 1.x
callers already read:

| Field                                          | Type                       | Contents                                                                                                                                                                                                           |
| ---------------------------------------------- | -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ExtractedDocument.ocr_page_coordinate_frames` | `OcrPageCoordinateFrame[]` | One processed-raster frame per OCR page with public elements: `page_number`, `width`, `height`, `unit: "pixel"`, `origin: "top_left"`                                                                              |
| `ExtractedDocument.pdf_page_coordinate_frames` | `PdfPageCoordinateFrame[]` | One raw MediaBox frame per PDF page with a usable MediaBox and valid or absent `/Rotate`: `page_number`, `origin_x`, `origin_y`, `width`, `height`, `unit: "point"`, `origin: "bottom_left"`, `clockwise_rotation` |

`metadata.additional.ocr_page_coordinate_frames` and `metadata.additional.pdf_page_coordinate_frames` keep the
same records through 2.0. A 1.x result that has only those keys still deserializes; the typed fields are `None`
until it passes through extraction, or are populated from the keys when a 1.x payload is fed to the pipeline.
PDF frames now cover every page with a usable MediaBox (except a page whose `/Rotate` is malformed, which is
omitted), not only pages that have hierarchy blocks.

`Table.bounding_box` always uses the page's coordinate frame:

- On PDF pages (native or OCR) it is in PDF points with a bottom-left origin in raw PDF user space. The
  `pdf_page_coordinate_frames` record gives the MediaBox origin (which can be non-zero or negative), extent and
  `/Rotate`. OCR tables are converted from raster pixels with both the MediaBox origin offset and the y-flip.
- On standalone image pages it is in processed-raster pixels with a top-left origin, matching `OcrElement`
  geometry and `ocr_page_coordinate_frames`.
- Formats without page geometry leave it unset.

```json
{
  "pdf_page_coordinate_frames": [
    {
      "page_number": 1,
      "origin_x": 10.0,
      "origin_y": -100.0,
      "width": 612.0,
      "height": 792.0,
      "unit": "point",
      "origin": "bottom_left",
      "clockwise_rotation": 0
    }
  ]
}
```

## Image bytes in JSON

`ExtractedImage.data` serializes as a standard padded Base64 string in JSON, and the deserializer still accepts
the 1.x integer-array shape for `data`. `ExtractedImage.data_base64` is removed, as is
`ImageExtractionConfig.include_data_base64`: every extracted image carries its bytes in `data`, serialized as Base64
when the result is JSON. Rust code and the bindings keep `data` as bytes.

**Before:**

```json
{ "data": [251, 255], "data_base64": "+/8=", "format": "png" }
```

**After:**

```json
{ "data": "+/8=", "format": "png" }
```

A 1.x config file that still sets `images.include_data_base64` is read with the key ignored.

`ExtractInput.bytes` is written as a Base64 string too. The integer array is still accepted on input; a client that
reads the field from serialized input must decode Base64.

## ODT and ODP image bytes

ODT and ODP return the bytes of embedded images only when image data is requested: with `images.extract_images`, OCR of
embedded images, captioning or QR code detection. Otherwise images are still listed, with empty `data`, and Markdown
links name the path inside the package (`Pictures/<file>`).

```json
{ "images": { "extract_images": true } }
```

## Structured formats no longer repeat the document

JSON, JSONL, YAML and TOML extraction no longer copies the document into `metadata.additional`. `flattened_fields` and
the text key for each path are gone. Read the values from `content`. `field_count`, `data_format` and the GeoJSON keys
are unchanged.

```python
# Before
name = doc.metadata.additional["user.name"]

# After: the value is in the text of the document
text = doc.content
```

In Rust, `StructuredDataResult.text_fields` became the count `text_field_count`, and `flattened` is removed:

```rust
// Before
let count = result.text_fields.len();

// After
let count = result.text_field_count;
```

## PDF annotations and form fields

`form_fields[].page` is now set for AcroForm fields. It was always null, so code that treats it as missing can change
its result. `PdfConfig.annotations_in_content` is new and defaults to `true`, which is the 1.x behavior. Set it to
`false` to get annotations only in `annotations`.

## Output and rendering

**Format names.** An unknown `output_format` name is now a validation error when extraction starts, instead of plain
text with a warning. Register a custom renderer before you extract with its name; loading a configuration does not check
it. A renderer that you put in place of a built-in (`replace_renderer` in Rust; unregister the name, then register, in
other languages) now takes effect for `markdown`, `html`, `djot`, `json` and `doctags`.

**JSON output.** List items are objects `{"text", "annotations", "body"}` instead of strings: read `items[i].text`. A
heading inside a list or blockquote is a `heading` node, table `headers` is empty when the table has no header row and
the table `caption` field is removed. The new fields `annotations`, `title_annotations` and `cell_annotations` must be
accepted by clients that reject unknown fields.

JSON image nodes have a new optional `ocr_text` field. DocTags footnote ids in JSON are `footnote-N`. A footnote or
comment key that two merged documents both define gets a numeric suffix.

**HTML output.**

- Raw blocks carried by the source document are escaped. Set `allow_raw_html = true` in the server's or your own
  configuration to write blocks that declare themselves HTML unchanged.
- A stylesheet that contains `<`, an unreadable `css_file` or an invalid `class_prefix` now fails the extraction instead
  of returning unstyled HTML.
- `StyledHtmlRenderer` is removed: set `ExtractionConfig::html_output`, which adds `kb-*` classes, a wrapper and CSS to
  the one HTML renderer.

Update stylesheets and scripts for styled output:

- `kb-page-break`, `kb-list-marker`, `kb-group`, `kb-comment-ref`, `data-slide` and `data-page` are gone.
- `kb-slide` is on the `<hr>` that starts a slide; `kb-figure` and `kb-figcaption` are on `<p>`.
- Formulas are `<span>` elements without `$$` delimiters: target `[data-math-style]`.
- `kb-admonition` is on `<div>` or `<blockquote>`; `kb-footnote`, `kb-comment` and `kb-citation` are on `<li>`; `kb-dt`
  and `kb-dd` are on `<p>`, and a definition description starts with `: `.
- Citations and comments are items of the footnote list at the end; footnote ids are `fn-<number>`.
- Images are referenced by name instead of inline data URIs. Enable image extraction to get the bytes.

## Custom renderers

A custom renderer now declares what its output keeps. In 1.x the pipeline rendered a probe document through it to find
out.

| Field of `RendererCapabilities` | Default | Meaning                                             |
| ------------------------------- | ------- | --------------------------------------------------- |
| `paragraph_text`                | `true`  | The output holds the text of paragraphs             |
| `picture_text`                  | `true`  | The output holds the OCR text of pictures           |
| `page_content`                  | `false` | The output is written from the content of the pages |

A renderer that keeps paragraph and picture text needs no declaration in Rust, Python, Node.js, Ruby, Elixir,
WebAssembly, PHP and C. One that leaves either out must say so, or the pages it receives now carry picture words:

```rust
fn capabilities(&self) -> RendererCapabilities {
    RendererCapabilities { picture_text: false, ..Default::default() }
}
```

WebAssembly and C return the declaration as a JSON string with snake_case keys, where a key left out takes its default:

```json
{ "picture_text": false }
```

In Java, Kotlin, Go, Dart, Swift and C#, add the `capabilities` method to every renderer.

## Chunking

```toml
# Before
[chunking]
max_characters = 1000
max_overlap = 200

# After
[chunking]
max_size = 1000
overlap = 200
```

The old keys, including `max_chars`, are still read. In Rust the field `max_characters` is now `max_size`; in Python use
`ChunkingConfig(max_size=...)` and in TypeScript `maxSize`.

- YAML and semantic chunk boundaries follow the configured sizer (characters or tokens), and a tokenizer that cannot be
  loaded is an error. Re-chunk and re-embed stored collections that must match.
- A semantic chunk is the exact source span `byte_start..byte_end`; overlap extends it backwards.
- Page numbers, heading paths and node ids of chunks come from the byte ranges the renderer records instead of a text
  search, so they can differ.
- `chunking::ChunkingProcessor` is removed. Set `ExtractionConfig.chunking`, with `chunker_type = "yaml"` for YAML.

## Embeddings and reranking

In Rust, `embed_texts` and `embed_multi_vector` take an `EmbedRole` as the last argument, which replaces `is_query` and
`embedding_query_prefix`. The async forms take it too. The blocking functions take texts and documents as `&[String]`:

```rust
// Before
let vectors = xberg::embed_texts(texts, &config)?;
let tokens = xberg::embed_multi_vector(queries, &late_config, true)?;
let ranked = xberg::rerank(query, documents, &rerank_config)?;

// After
let vectors = xberg::embed_texts(&texts, &config, xberg::EmbedRole::Raw)?;
let tokens = xberg::embed_multi_vector(&queries, &late_config, xberg::EmbedRole::Query)?;
let ranked = xberg::rerank(query, &documents, &rerank_config)?;
```

`Raw` embeds the text as given, as `embed_texts` did in 1.x. Pass `Query` or `Document` instead of adding a prefix
yourself. If you switch a collection built with the `multilingual` preset to `Document`, embed it again.

`embed_texts_async` takes `Vec<String>`. 1.x accepted a vector of any `AsRef<str>` type:

```rust
// Before
let vectors = xberg::embed_texts_async(vec!["first", "second"], &config).await?;

// After
let texts = vec!["first".to_string(), "second".to_string()];
let vectors = xberg::embed_texts_async(texts, &config, xberg::EmbedRole::Raw).await?;
```

- `embed_timeout_secs` and `rerank_timeout_secs` now limit local, static and hosted calls, not only plugin backends. The
  default is 60 seconds and `0` disables it. A standalone call returns `XbergError::Timeout`; during extraction a slow
  batch of chunks yields a warning instead of vectors. Raise the limit for large calls (CLI:
  `xberg embed --timeout-secs`).
- `embed_sparse`, `embed_multi_vector` and `rerank` reject `batch_size = 0`.
- The `colbert` and `gte-moderncolbert` late-interaction presets mark queries and documents with the tokens their models
  were trained with. Embed stored collections again.
- `EmbedError`, `SparseEmbedError`, `LateInteractionError` and `RerankError` have a `Deadline` variant.

## Keyword extraction limits

- Scoring reads at most `keywords.max_input_bytes` of text (default 4 MiB). Longer text is sampled evenly across the
  document, with a warning. Raise the limit to score all of it.
- `ngram_range.max` above 5 and `max_keywords` above 1000 are validation errors.

```python
from xberg import ExtractionConfig, KeywordConfig

config = ExtractionConfig(keywords=KeywordConfig(max_input_bytes=64 * 1024 * 1024))
```

## Redaction

An extraction that sets `redaction` now fails with a validation error when the redaction post-processor will not run
(`postprocessor.enabled = false`, `redaction` in `disabled_processors`, an `enabled_processors` list without it, or the
processor unregistered). Leave `redaction` unset to turn redaction off.

These are also errors now:

- a `redaction` section in a build without the `redaction` feature, or `redaction.ner` without `ner`;
- the person, organization or location category without `redaction.ner`;
- a custom term or pattern that cannot be compiled;
- a document beyond the block nesting depth limit.

A literal term without its own label is reported as category `custom` with `[CUSTOM_n]` tokens. Set a label to keep a
distinct category. In Rust, `From<String> for RedactionStrategy` is removed and parsing an unknown value is an error
instead of `Mask`:

```rust
// Before
let strategy = RedactionStrategy::from(name);

// After
let strategy: RedactionStrategy = name.parse()?;
```

`PiiCategory` has eight new variants: `NationalId`, `TaxId`, `SocialSecurityId`, `HealthInsuranceId`,
`IdentityDocument`, `PassportNumber`, `DriverLicense` and `VatId`. An exhaustive `match` on it, in Rust or in a
binding, needs arms for them. Rust struct literals of `RedactionFinding` and `PatternMatch` need the `country` and
`identifier` fields, and literals of `RedactionConfig` need `countries` or `..Default::default()`.

`redaction_report.findings` entries for fields other than `content` carry `surface`, and their offsets count within
that field. To get content offsets only, keep the entries without it. Rust struct literals of `RedactionFinding` must set
`surface`. Redacted values in structured fields are returned as strings.

## LLM calls

The default LLM client uses liter-llm 3.3. Named provider prefixes that previously fell back to
OpenAI can now direct requests and credentials to the named provider. Set `llm.base_url` and
supply the intended key if your requests must continue to reach a specific endpoint. Check the
upstream release notes for removed routes, provider aliases, and the changed default ports for
Docker Model Runner, Lemonade, and llama.cpp. [liter-llm 3.3.0 release notes](https://github.com/xberg-io/liter-llm/releases/tag/v3.3.0)

- A reply that does not match the requested JSON schema is an error, and so is a schema that does not compile.
- A reply cut off at the token limit is an error for translation, structured extraction, classification, LLM NER and
  `complete_with_json_schema`; summaries and VLM OCR keep the text and add a warning. Raise `llm.max_tokens` or lower
  `translation.max_segment_chars`.
- Default prompts send the instructions as a system message and the document as a user message between marker lines.
  Custom prompts are still sent as one user message.
- A custom `structured_extraction.prompt` must use `{{ content }}`, `page_classification.prompt_template` must use
  `{{ page_text }}`, and `chunk_classification.prompt_template` must use `{{ chunks }}`. A template without its
  variable is a validation error.
- The default template constants (`DEFAULT_CLASSIFICATION_TEMPLATE`, `DEFAULT_CHUNK_CLASSIFICATION_TEMPLATE`,
  `STRUCTURED_EXTRACTION_TEMPLATE`) no longer hold the document placeholder. If you built a custom prompt from one, add
  the variable.
- `summarize_with_llm` returns `(String, Option<LlmUsage>, bool)`; the flag reports truncation.

A custom Rust `LlmClient` now implements three transport methods; `complete_with_json_schema` is no longer part of the
trait. Delegate to `LiterLlmClient` for default behaviour:

```rust
async fn chat(&self, config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)>;
async fn embed(&self, config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)>;
async fn rerank(&self, config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)>;
```

For VLM OCR, a client that you provide receives `timeout_secs` unset.

A client set with `EngineBuilder::with_llm_client` receives all LLM requests of that engine's extractions. If it changes
the model or endpoint, set `ExtractionConfig::cache_namespace`, because the client is not part of a cache key.

## Structured extraction and split

- `MergeMode::ObjectMerge` keeps the first non-null value of a field (1.x kept the last), merges nested objects and
  concatenates arrays. `ObjectFirst` skips empty replies. A reply of the wrong JSON type is reported in
  `per_batch_errors`.
- `citations::fuse` no longer takes `element_metadata`, and `CitationSource::Extracted` is removed. Values are matched
  by words. An unmatched value is now `llm`; `none` means a null value.
- `pages_for_call*` take `bytes::Bytes`. `RasterizeOptions` is built with its `with_*` methods, limits one call to 500
  pages and 256 MiB of PNG, and `RasterizeError` needs a wildcard arm:

  ```rust
  // Before
  let pages = pages_for_call(&data, "application/pdf", mode, 150).await?;

  // After
  let pages = pages_for_call(Bytes::from(data), "application/pdf", mode, 150).await?;
  ```

- Structured extraction renders every frame of a multi-frame TIFF. `max_pages` applies to the frames, and a build
  without the `ocr` feature returns an error.
- `engine::parsed::ParsedDocument` is removed: call `pages_for_call_with_options` and keep the returned pages.
- With chunking on, the chunk `byte_start` and `byte_end` and `metadata.pages.boundaries` of a split segment index the
  segment's `content`. Remove offset arithmetic against the whole document.
- `boundaries_from_extraction_result` returns a `Result` and fails when the extraction result has no pages.

## Language and token reduction

- `detected_languages` holds ISO 639-3 codes, also for OCR results (`eng`, not the requested `en`).
- Token reduction no longer rewrites HTML, JSON, DocTags or custom output: you get reduced plain text and an
  `output_format` warning.
- `language_detection::LanguageDetector`, `TokenReductionConfig` and `TokenReducer` are no longer public. Use
  `ExtractionConfig.language_detection` and `ExtractionConfig.token_reduction`.
- Aggressive token reduction and extractive summaries can differ from 1.x: sentences are no longer split inside numbers
  or URLs and keep their punctuation.

```rust
// Before: with OCR requested as "en"
let english = doc.detected_languages.as_ref().is_some_and(|codes| codes.iter().any(|code| code == "en"));

// After
let english = doc.detected_languages.iter().any(|code| code == "eng");
```

To use language detection or token reduction from Rust, set them on the extraction config:

```rust
use xberg::{ExtractionConfig, LanguageDetectionConfig, ReductionLevel, TokenReductionOptions};

let config = ExtractionConfig {
    language_detection: Some(LanguageDetectionConfig::default()),
    token_reduction: Some(TokenReductionOptions { mode: ReductionLevel::Light, preserve_important_words: true }),
    ..Default::default()
};
```

## Models

```rust
// Before
let engine = WhisperEngine::load(&paths)?;
let backend = xberg::text::ner::gline::get_or_init_backend(None).await?;
xberg::embeddings::warm_model(&config.model, config.cache_dir.clone())?;

// After
let engine = WhisperEngine::load(&paths, None)?;
let backend = xberg::text::ner::get_or_init_backend(None, None, None).await?;
xberg::models::warm(xberg::models::WarmTarget::Embedding(&config))?;
```

A manifest entry names the upstream repository and revision beside the path:

```rust
// Before: `relative_path` was a path in the model cache
for entry in xberg::text::ner::manifest() {
    println!("{}", entry.relative_path);
}

// After
for entry in xberg::text::ner::manifest() {
    println!("{}@{}: {}", entry.repo, entry.revision, entry.relative_path);
}
```

- `XBERG_OFFLINE`, `HF_HUB_OFFLINE` and `HUGGINGFACE_HUB_OFFLINE` also stop Tesseract language data and formula model
  downloads. Download the files beforehand (`xberg cache warm` on a connected host).
- There is one manifest type, `xberg::ModelManifestEntry`, with `family`, `repo` and `revision`. `relative_path` is now
  the path inside the upstream repository, not a cache path, also in `GET /admin/cache/manifest`. The same file name can
  appear in more than one repository. `GlinerManifestEntry` is removed.
- `WhisperEngine::load` takes `Option<&AccelerationConfig>` as a second argument, and
  `WhisperModelError::HashVerificationUnavailable` is now `HashMismatch`.
- `text::ner::gline::get_or_init_backend` takes `(model, cache_dir, acceleration)`; pass `None` for the defaults.
- `embeddings::warm_model` is removed. Use `models::warm` or `embeddings::warm_embedding_config`.
- Exhaustive struct literals need the new fields: `model_file` and `revision` on the `Custom` model variants,
  `NerConfig::{acceleration, cache_dir}`, `EmbeddingConfig::dimensions`, `max_pages`, `max_images` and
  `TranslationConfig::max_segment_chars`.
- `transcription.language` is a Whisper (ISO 639-1) code such as `en` or `de`. Case and region subtags are ignored;
  values such as `deu`, `german` or `auto` are rejected. In Rust, `TranscriptionError` has a new `UnsupportedLanguage`
  variant.
- `EmbeddingModelType::Custom` has two more new fields, `pooling` and `additional_files`, and `dimensions` must match
  the model's output. Set `pooling = "cls"` for CLS-pooled models such as `BAAI/bge-small-en-v1.5`.
- `.m1v` and `.m2v` video-only files are not supported.
- A misspelled `XBERG_ORT_EP` is an error. Use `cpu`, `coreml`, `cuda`, `tensorrt` or `auto`, or unset it. A table
  model is no longer retried on CPU when an explicitly requested provider cannot be built; `auto` keeps the fallback.

## Errors and security limits

An AsciiDoc document whose expanded text exceeds `security_limits.max_content_size` is refused.

The error codes 1000 to 1017 keep their numbers. New are `registry_busy` 1018, `encrypted` 1019, `async_runtime` 1020,
`inference` 1021, `ocr_all_pages_failed` 1022 and `network` 1023. Some failures changed their kind:

| Failure                                       | 1.x                                            | 2.0                                                                                      |
| --------------------------------------------- | ---------------------------------------------- | ---------------------------------------------------------------------------------------- |
| URL fetch                                     | `Validation` (REST 400)                        | `Network` (502) or `Timeout` (504); a URL refused by the SSRF policy is `Security` (422) |
| Password-protected or encrypted office file   | Parsing, unsupported format or detection error | `Encrypted` (1019, REST 422)                                                             |
| Model engine or async runtime                 | `Plugin` or `Other`                            | `Inference` (1021) or `AsyncRuntime` (1020)                                              |
| Embedding or reranker plugin deadline         | `Plugin`                                       | `Timeout` (1014)                                                                         |
| OCR failed on every page                      | `plugin` (1008)                                | `ocr_all_pages_failed` (1022)                                                            |
| Invalid PaddleOCR model tier or script family |                                                | `Validation`                                                                             |

In `crawl` mode a start page that fails to load is still listed in `errors` with `error_type` `crawl` and code 1099. The
timeout message starts with `Timed out after`.

`XbergError` is `#[non_exhaustive]`, so a `match` needs a wildcard arm:

```rust
match error {
    XbergError::Validation { .. } => handle_config(),
    XbergError::Network { .. } | XbergError::Timeout { .. } => handle_fetch_or_timeout(),
    XbergError::Encrypted { .. } => ask_for_an_unprotected_file(),
    _ => handle_other(),
}
```

`ExtractionErrorItem.error_type` is the `ExtractionErrorType` enum. The serialized names are unchanged:

```rust
// Before
if item.error_type == "parsing" {
    skip(item);
}

// After
if item.error_type == xberg::ExtractionErrorType::Parsing {
    skip(item);
}
```

`xberg::layout::LayoutError` is `#[non_exhaustive]` too:

```rust
// Before
match error {
    // one arm for each variant
}

// After
match error {
    // the variants you handle
    _ => handle_other(),
}
```

`xberg::ocr::OcrError` is `#[non_exhaustive]` as well. Add a `_` arm to a `match` on it.

`PdfError` no longer converts from the errors of lopdf 0.45. The conversion from the lopdf version that Xberg depends on
remains.

**Post-processors.** An error from a post-processor becomes a processing warning unless the processor declares it fatal.
In 1.x the error variant decided: `Io`, `LockPoisoned` and `Plugin` errors failed the extraction. A custom Rust
processor that must stop the extraction says so:

```rust
fn failure_policy(&self) -> FailurePolicy {
    FailurePolicy::Fatal
}
```

**Security limits.** Documents that 1.x truncated, or whose large tables it returned, can now fail with
`XbergError::Security`. Raise the limit for input you trust:

```toml
[security_limits]
max_content_size = 209715200
max_table_cells = 500000
```

- ZIP-based documents (DOCX, ODT, ODP, PPTX, XLSX, ODS, HWPX, EPUB, iWork) read their parts under `max_content_size` per
  part and `max_archive_size` in total. EPUB members and iWork metadata keep their 16 MiB limit.
- A gzipped text file larger than `max_content_size` is rejected, as ZIP and TAR members are.
- `max_table_cells` applies to the finished tables of built-in formats. PDF and image documents are not held to it;
  spreadsheets and HWP skip with a warning; RST, AsciiDoc, Org and shapefiles cut the table with a warning.
- DOCX, HWPX and EPUB archive check failures are `Security` errors, not parsing or validation errors.
- `SecurityLimits` has a new field, `max_html_elements`. A struct literal without `..Default::default()` must name it.
- `SecurityError` is `#[non_exhaustive]` and has a `Cancelled` variant.
- The `extraction::docx::MAX_*` constants are removed. Use the fields of `SecurityLimits`.
- `?` no longer converts `serde_json`, `rmp_serde` or `calamine` errors into `XbergError`. Map them, for example with
  `.map_err(|e| XbergError::serialization_with_source(e.to_string(), e))`.

## CLI flags

On/off flags take no value. A `true` or `false` left after one is read as a document and rejected. When both
flags of a pair are given, the last one wins.

| 1.x                                                                         | 2.0                                                     |
| --------------------------------------------------------------------------- | ------------------------------------------------------- |
| `--ocr true`, `--ocr false`                                                 | `--ocr`, `--no-ocr`                                     |
| `--force-ocr true`, `--force-ocr false`                                     | `--force-ocr`, `--no-force-ocr`                         |
| `--disable-ocr true`, `--disable-ocr false`                                 | `--disable-ocr`, `--no-disable-ocr`                     |
| `--no-cache true`, `--no-cache false`                                       | `--no-cache`, `--cache`                                 |
| `--ocr-auto-rotate true`, `--ocr-auto-rotate false`                         | `--ocr-auto-rotate`, `--no-ocr-auto-rotate`             |
| `--ocr-no-cache true`, `--ocr-no-cache false`                               | `--ocr-no-cache`, `--ocr-cache`                         |
| `--chunk true`, `--chunk false`                                             | `--chunk`, `--no-chunk`                                 |
| `--include-structure true`, `--include-structure false`                     | `--include-structure`, `--no-include-structure`         |
| `--strict-parse true`, `--strict-parse false`                               | `--strict-parse`, `--no-strict-parse`                   |
| `--quality true`, `--quality false`                                         | `--quality`, `--no-quality`                             |
| `--detect-language true`, `--detect-language false`                         | `--detect-language`, `--no-detect-language`             |
| `--layout true`, `--layout false`                                           | `--layout`, `--no-layout`                               |
| `--extract-pages true`, `--extract-pages false`                             | `--extract-pages`, `--no-extract-pages`                 |
| `--page-markers true`, `--page-markers false`                               | `--page-markers`, `--no-page-markers`                   |
| `--extract-images true`, `--extract-images false`                           | `--extract-images`, `--no-extract-images`               |
| `--pdf-extract-images true`, `--pdf-extract-images false`                   | `--pdf-extract-images`, `--no-pdf-extract-images`       |
| `--pdf-extract-tables true`, `--pdf-extract-tables false`                   | `--pdf-extract-tables`, `--no-pdf-extract-tables`       |
| `--pdf-ocr-inline-images true`, `--pdf-ocr-inline-images false`             | `--pdf-ocr-inline-images`, `--no-pdf-ocr-inline-images` |
| `--pdf-extract-metadata true`, `--pdf-extract-metadata false`               | `--pdf-extract-metadata`, `--no-pdf-extract-metadata`   |
| `--output-format <FORMAT>`                                                  | `--content-format <FORMAT>`                             |
| `--api-key <KEY>`, `--vlm-api-key <KEY>`                                    | `--api-key-file <PATH>` or `XBERG_LLM_API_KEY`          |
| `embed --api-key <KEY>`                                                     | `embed --api-key-file <PATH>` or `XBERG_LLM_API_KEY`    |
| `embed --provider plugin --plugin <NAME>`                                   | Removed: use `--provider local` or `llm`                |
| `extract --output-dir <DIR>`, `batch --output-dir <DIR>` (extracted images) | `--image-dir <DIR>`                                     |
| `batch -o <DIR>`, `batch --output <DIR>`                                    | `batch --output-dir <DIR>`                              |

`batch` names each document's images `doc<N>_image_<i>.<ext>`, so documents no longer share file names.

`batch` now prints text by default, like `extract`. Pass `--format json` for the JSON output 1.x printed.

**Exit codes.** 1.x exited 1 for every failure other than a command-line parse error. 2.0 uses:

| Code | Meaning                                               |
| ---- | ----------------------------------------------------- |
| 0    | Success                                               |
| 1    | Extraction or another failure                         |
| 2    | Usage error                                           |
| 3    | Batch with some inputs failed and at least one result |
| 4    | Missing dependency or model                           |
| 5    | Invalid configuration                                 |

A script that tests for exit code 1 must handle the others; a test for a non-zero code still works. `doctor` exits 5 for
a failed configuration or `server.auth` check and 4 for any other failed check. It now also fails when a configured LLM
stage has no credential.

`extract --format json` no longer reports `stage_timings.ort_session_and_inference_ms`. Read
`stage_timings.first_parse_ms`.

A build without OCR support rejects a request that forces OCR with a validation error.

`--chunk-overlap` at or above the chunk size is an error instead of being replaced.

`--vlm-model`, or an `--ocr-backend` that a configured `ocr.pipeline` does not use exclusively, replaces the pipeline.

`--layout-table-model` and `--layout-formula-model` reject an unknown value instead of ignoring it or using a default.

## Server and MCP

### Routes

| 1.x                                                                                                | 2.0                                                     |
| -------------------------------------------------------------------------------------------------- | ------------------------------------------------------- |
| `/extract`, `/extract-async`, `/jobs/{job_id}`, `/detect`, `/formats`, `/version`, `/openapi.json` | The same path under `/v2`                               |
| `/info`                                                                                            | `/v2/version` (the type `api::InfoResponse` is removed) |
| `/cache/clear`, `/cache/warm`, `/cache/stats`, `/cache/manifest`                                   | Under `/admin/cache/`                                   |
| `/metrics`                                                                                         | `/admin/metrics`                                        |

The old paths answer `404`. `/health`, `/ready`, `/process` and `/v1/*` keep their paths.

The Docling and OpenWebUI routes (`/process`, `/v1/*`) and their Rust types need the `api-compat` cargo feature. The
published CLI binaries and container images have it; add it to your own builds:

```bash
cargo install xberg-cli --features api,api-compat
```

### Admin token

The cache and metrics routes, and the MCP `cache_clear` and `cache_warm` tools over HTTP, need `XBERG_ADMIN_TOKEN`,
sent as `Authorization: Bearer` or `X-Api-Key`. The API token is refused there, and until the admin token is set these
routes answer `403`, also on loopback. With the Helm chart, set `xberg.adminTokenSecret.name`. Update Prometheus:

```yaml
- job_name: xberg
  metrics_path: /admin/metrics
  authorization:
    credentials_file: /etc/prometheus/xberg-admin-token
```

### Error responses

```json
{ "error_type": "ValidationError", "message": "...", "status_code": 400 }
```

```json
{ "code": "validation", "message": "...", "request_id": "..." }
```

`code` is a snake_case identifier; `error_type`, `status_code` and `traceback` are gone. Take the status from the HTTP
response. A time limit answers 504, a security limit 422, a cancelled request 499, a missing dependency 501 and a failed
URL fetch 502; `PUT /process` and `POST /v1/convert/file` answered 500 for the first four. `POST /v2/extract` still
answers 200 and reports per-input failures in `errors`.

Over MCP, a document that cannot be parsed returns `-32001` instead of `-32700`, errors carry
`data: {"code": 1001, "error_type": "parsing"}`, and a failed URL fetch is `-32603` instead of `-32602`.

### Server limits

The server now bounds requests by default:

| Limit                           | Default     | Setting                                                                  |
| ------------------------------- | ----------- | ------------------------------------------------------------------------ |
| Time per request (`504`)        | 300 seconds | `request_timeout_secs`, `XBERG_REQUEST_TIMEOUT_SECS`; `0` removes it     |
| Inputs per request or MCP batch | 64          | `max_inputs_per_request`, `XBERG_MAX_INPUTS_PER_REQUEST`; `0` removes it |
| One multipart field (`413`)     | 100 MiB     | `max_multipart_field_bytes`, `XBERG_MAX_MULTIPART_FIELD_BYTES`           |
| One async job                   | 600 seconds | `job_timeout_secs`, `XBERG_JOB_TIMEOUT_SECS`                             |

The multipart field limit does not follow `XBERG_MAX_REQUEST_BODY_BYTES`: if you raised that one for larger uploads,
raise both. Multipart text fields must be valid UTF-8. Request headers must arrive within 30 seconds, which also closes
idle keep-alive connections, and shutdown waits at most 30 seconds for open connections.

```toml
[server]
request_timeout_secs = 900
max_inputs_per_request = 256
max_multipart_field_bytes = 209715200
job_timeout_secs = 1800
```

### Request settings

A REST or MCP request can no longer set settings that belong to the operator: file paths and model sources, hardware
acceleration, `cache_namespace`, and LLM cache, budget, rate limit, tracing and cost settings. Set them in the server's
config file.

Some settings can only be made stricter than the server's, among them `max_concurrent_extractions`, embedding timeouts,
`keywords.max_input_bytes`, the HTML size limits and the `url.crawl` limits. Where the server sets none, the default is
the bound (for example a 30 second crawl `request_timeout` and 50 MiB documents). When the server configures
`redaction`, a request may only restate it: remove `redaction` from requests or move the additions into the server
config.

The `url.crawl` credentials, custom headers and subdomain header allowlist of the server config are used only by the
operator's own process (CLI, MCP stdio). REST and MCP-HTTP callers send their own.

A followed URL on another origin than the URL input, or found in a non-URL input, is requested without
`url.crawl.auth` and `url.crawl.custom_headers`.

The HTTP API refuses unknown fields in the JSON extract and cache-warm bodies. A `format` other than `json` or `toon` is
an error.

A server config that sets no URL-following limit holds requests to the defaults: document URL depth 1, 100 document
URLs per result and 1,000 in total.

Docling form fields apply like the other request settings: `force_ocr=true` runs OCR, `force_ocr=false` overrides a
server-forced OCR mode, and an unsupported setting is an error.

### MCP clients

- Local paths and `file://` URIs must resolve inside a root: the roots a stdio client declares, else `XBERG_MCP_ROOTS`
  (separated like `PATH`) or `[mcp] roots`, else the working directory. A server started in `/` accepts no local input
  until a root is set.

  ```toml
  [mcp]
  roots = ["/srv/documents"]
  ```

- `extract` and `extract_batch` return document content only in the text block, cut at `max_output_chars` (default
  100,000, at most 1,000,000). `structured_content` carries metadata, `truncated` and `total_chars`. Check `truncated`:
  a cut text block is not valid JSON.

  ```json
  { "input": { "kind": "uri", "uri": "/srv/documents/report.pdf" }, "max_output_chars": 1000000 }
  ```

- `response_format` accepts only `json` or `toon`, in lower case.
- `extract` and `extract_batch` are no longer annotated read-only. In Rust, `ExtractParams` and `ExtractBatchParams`
  have a new `max_output_chars` field, and `response_format` is `Option<ResponseFormat>`.
- Over HTTP, `/mcp` has the REST limits: body size, request timeout and concurrent requests. Under load a call can get
  `server is busy; try again later` and should be retried.

### Rust server API

`api::serve(extraction, server)` and `api::router(extraction, server)` replace `serve`, `serve_default`,
`serve_with_config`, `serve_with_server_config`, `create_router` and their variants, and `ApiAuth`. Neither reads a
config file. `ServerConfig` holds every server setting; call `apply_env_overrides` to apply the `XBERG_*` variables:

```rust
// Before
xberg::api::serve_with_config("127.0.0.1", 8000, extraction).await?;

// After
let mut server = xberg::ServerConfig::default();
server.host = "127.0.0.1".to_string();
server.port = 8000;
server.apply_env_overrides()?;
xberg::api::serve(extraction, server).await?;
```

Rust code that builds `JobStatus` as a struct literal must set the new `error_code` field.

`router` returns a `Result`. Both fail when `XBERG_API_TOKEN` is set but was not applied.

## Rust inputs and calls

**Input bytes.** `ExtractInput.bytes` is `Option<bytes::Bytes>`:

```rust
// Before
let data: Option<Vec<u8>> = input.bytes;

// After
let data: Option<Vec<u8>> = input.bytes.map(Vec::from);
```

`input.bytes.as_deref()` reads the bytes without copying. Copy a borrowed non-static slice with
`Bytes::copy_from_slice`.

**Input JSON** rejects an unknown key. The keys are `kind`, `bytes`, `uri`, `mime_type`, `filename`, `config`,
`use_layout_for_markdown` and `pdf_page_limit`.

**Per-input options.** `ExtractInputWithOptions` and the `*_with_input_options*` functions are removed, also in the
bindings. The options are fields of `ExtractInput`:

```rust
// Before
let mut item = ExtractInputWithOptions::new(ExtractInput::from_uri("document.pdf"));
item.pdf_page_limit = Some(2);
let result = xberg::extract_batch_with_input_options(vec![item], &config).await?;

// After
let mut input = ExtractInput::from_uri("document.pdf");
input.pdf_page_limit = Some(2);
let result = xberg::extract_batch(vec![input], &config).await?;
```

The JSON form moves from `extract_batch_with_input_options_json` to `extract_batch_json`:

```json
[{ "input": { "kind": "uri", "uri": "a.pdf" }, "use_layout_for_markdown": true }]
```

```json
[{ "kind": "uri", "uri": "a.pdf", "use_layout_for_markdown": true }]
```

In Node.js, replace `extractBatchWithInputOptions([{ input, pdfPageLimit }], config)` with
`extractBatch([{ ...input, pdfPageLimit }], config)`, and `extractBatchWithInputOptionsJson` with `extractBatchJson`.

In Go, replace `ExtractBatchWithPageLimits` and `ExtractBatchWithInputOptions` with `ExtractBatch`, and set
`PdfPageLimit` and `UseLayoutForMarkdown` on `ExtractInput`.

**Cancellation and other per-call state.** `ExtractionConfig::cancel_token` is removed. Pass the token with the call:

```rust
// Before
let config = ExtractionConfig { cancel_token: Some(token.clone()), ..Default::default() };
let result = xberg::extract(input, &config).await?;

// After
let options = xberg::ExtractOptions::new().with_cancel(token.clone());
let result = xberg::extract_with_options(input, &ExtractionConfig::default(), &options).await?;
```

- `extract_batch_streaming` and `Engine::extract_with_layout_region_text` take `&ExtractOptions` as their last
  argument.
- `source_name`, `pdf_region_ocr_calls` and `archive_budget` are no longer fields of `ExtractionConfig`. Set
  `ExtractInput::filename` where you set `source_name`, and build literals with `..Default::default()`.
- A time limit no longer cancels your token. To detect a timeout, match `XbergError::Timeout`.

## OCR backends

Rust backends declare what they can do in `OcrBackend::capabilities`. Override only what differs from the default:

```rust
// Before
fn supports_table_detection(&self) -> bool {
    true
}

// After
fn capabilities(&self) -> OcrCapabilities {
    OcrCapabilities { table_detection: true, ..Default::default() }
}
```

| Host-language hook             | Field of `OcrCapabilities`  |
| ------------------------------ | --------------------------- |
| `supports_table_detection`     | `table_detection`           |
| `supports_document_processing` | `document_processing`       |
| `emits_structured_markdown`    | `emits_structured_markdown` |
| `confidence_semantics`         | `confidence_semantics`      |
| `page_orientation_handling`    | `page_orientation_handling` |

The five methods still compile and feed the default `capabilities()`. They are how a backend written in another
language declares its capabilities. On a built-in backend they return the defaults, so read `capabilities()`.

Rust backends can also opt into two routing capabilities, both of which default to `false`:

- Set `stock_tesseract_profile` if Xberg should choose Tesseract's page segmentation mode when the caller
  leaves it unset and apply the corresponding recovery reads.
- Set `deskews_raster` if the backend itself levels images when deskew is requested. PDF extraction then
  rejects a deskew request, including inherited `preprocessing.deskew`, because the leveled boxes cannot
  be mapped back to the original page. An explicit `backend_options.deskew = false` overrides that
  preprocessing setting.

The names `tesseract`, `paddle-ocr` (including `paddleocr`) and `sceptre` carry their legacy routing
defaults when used by a replacement. A replacement that declares `deskews_raster` follows the custom
backend deskew rule even under a built-in name.

`process_image_owned` takes `bytes::Bytes`; add the `bytes` crate to your dependencies:

```rust
// Before
async fn process_image_owned(&self, image_bytes: Arc<Vec<u8>>, config: &OcrConfig) -> Result<ExtractedDocument>;

// After
async fn process_image_owned(&self, image_bytes: Bytes, config: &OcrConfig) -> Result<ExtractedDocument>;
```

`process_rgb_pixels(Arc<OcrRaster>, &OcrConfig)` is new and has a default. PDF pages reach the built-in OCR backends as
RGB rasters; plugin backends still receive encoded image bytes.

`OcrConfig::tessdata_bytes` is `Option<TessdataBytes>` with `bytes::Bytes` values:

```rust
// Before
let ocr = OcrConfig { tessdata_bytes: Some(Arc::new(map_of_vec_u8)), ..Default::default() };

// After
let map = HashMap::from([("eng".to_string(), Bytes::from(data))]);
let ocr = OcrConfig { tessdata_bytes: Some(map.into()), ..Default::default() };
```

## Plugins and engine

**Rust plugin imports** now use `xberg::plugins` directly. Drop the `ocr_backend`, `post_processor`,
`embedding_backend`, `reranker_backend`, `tokenizer_backend` or `document_extractor` component from imports
of traits, types and functions. For example, use `xberg::plugins::{OcrBackend, register_ocr_backend}`.

**Registering under a used name** is now an error for OCR backends, renderers, document extractors, post-processors and
validators, built-ins such as `tesseract` or `markdown` included. In Rust use the matching `replace_*` function; in
other languages unregister the name first.

```rust
// Before: replaced the built-in
xberg::register_ocr_backend(my_tesseract)?;

// After
xberg::replace_ocr_backend(my_tesseract)?;
```

**Document extractors** have a new defaulted method, `InternalDocumentExtractor::extract_shared(Bytes, ..)`. Override it
only if you copied the byte slice.

**Cache backends** receive a `CacheKey` and can report a failed read:

```rust
// Before
async fn get(&self, key: &str) -> Option<Vec<u8>>;
async fn put(&self, key: &str, value: Vec<u8>, ttl: Option<Duration>);

// After
async fn get(&self, key: &CacheKey<'_>) -> Result<Option<Bytes>>;
async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, ttl: Option<Duration>);
```

Use `key.digest` where the string was used; `key.namespace` is `cache_namespace` and `key.max_age` the oldest entry the
read accepts. A read error is logged and treated as a cache miss. With `use_cache` on, an `Engine` without a backend of
your own now writes a disk cache, and an injected backend also receives local path inputs and one entry per input of a
batch. Pass `NoopCache` to keep an engine from caching.

**Engine.**

- Each in-memory model cache keeps at most two engines. Change that with `xberg::set_engine_cache_limits`; `None`
  removes the limit.
- The tower `ExtractionService`, its builder, layers and request types and `ApiState.extraction_service` are removed,
  and the `xberg.service` span is no longer emitted. Call `Engine::extract` or `extract_with_options`.
- `Engine::extract`, `extract_batch`, `extract_with_layout_pages`, `extract_with_external_redaction` and
  `split_and_extract` take `&ExtractOptions` as their last argument; pass `&ExtractOptions::default()` for none. The
  crate-root `extract*` functions keep both forms.
- `enrich` returns `EnrichError`, which carries the partly enriched document. `?` into `xberg::Result` still compiles;
  to match `XbergError` variants, match `error.source`.
- `run_pipeline_sync`, present in builds without `tokio-runtime` such as WebAssembly, is removed. Await `run_pipeline`.
- `xberg::cache::get_cache_metadata` and `clear_cache_directory` take the cache base directory as `&Path` and cover its
  `extraction` and `ocr` subdirectories.

## Removed items

| Removed                                                                                                                                        | Use instead                                                                                                                                                                                                                            |
| ---------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Feature `full-no-heic`                                                                                                                         | `full`, or `full-no-candle` to leave out the Candle OCR backends                                                                                                                                                                       |
| `glyph_drop_capture_layer`, `install_pdf_render_diagnostics`, `take_xberg_native_pdf_render_warnings`                                          | Nothing to install: read the warnings from the result, or from `PdfRenderSession::render_page_to_png_with_warnings` or `BoundedPdfRenderSession::render_page_to_png_with_warnings` (`render_pdf_page_to_png_with_limits` reports none) |
| `PdfDocument::page_count_u32`                                                                                                                  | `PdfDocument::page_count`                                                                                                                                                                                                              |
| `PdfDocument::open_from_bytes`                                                                                                                 | `PdfDocument::from_bytes`                                                                                                                                                                                                              |
| `edit_header`, `edit_footer`                                                                                                                   | `erase_header`, `erase_footer`                                                                                                                                                                                                         |
| `decompress_ccitt_group4`                                                                                                                      | `decompress_ccitt` with `CcittParams { k: -1, .. }`                                                                                                                                                                                    |
| `parse_content_stream_text_only`                                                                                                               | `parse_and_execute_text_only`                                                                                                                                                                                                          |
| `OcrLite`                                                                                                                                      | `PaddleOcrEngine`                                                                                                                                                                                                                      |
| `LayoutRegion::class()`, `LayoutDetection::class()`                                                                                            | The `class_name` field                                                                                                                                                                                                                 |
| `ConversionOptions::expand_ligatures`                                                                                                          | Nothing: it had no effect                                                                                                                                                                                                              |
| `DocumentStructure::node_rendered_offset`                                                                                                      | Nothing: it always returned `None`                                                                                                                                                                                                     |
| `PdfDocument::apply_intelligent_text_processing`, `converters::TextPostProcessor` (`xberg-native-pdf`)                                         | Nothing                                                                                                                                                                                                                                |
| `load_unicode_fallback_bytes`, `load_cjk_fallback_bytes` (`xberg-native-pdf`)                                                                  | Nothing                                                                                                                                                                                                                                |
| `search`, `api`, `fdf`, `redaction`, `parser_config` and other `xberg-native-pdf` items                                                        | See [Direct users of xberg-native-pdf](#direct-users-of-xberg-native-pdf)                                                                                                                                                              |
| `engine::seams::{ModelProvider, DefaultModelProvider, ModelId}`                                                                                | `xberg::layout::LayoutModelManager`                                                                                                                                                                                                    |
| `engine::seams::{StructuredPolicy, DefaultStructuredPolicy}`                                                                                   | `xberg::choose_call_mode`                                                                                                                                                                                                              |
| `engine::seams::{PresetResolver, CorePresetResolver}`                                                                                          | Nothing                                                                                                                                                                                                                                |
| `xberg::presets`, including the `generic_document` preset                                                                                      | Nothing: pass the schema and prompt to structured extraction                                                                                                                                                                           |
| The chunk-plan functions and types of `xberg::heuristics` (`analyze_document`, `calculate_chunk_plan`, `HeuristicsConfig` and related)         | Nothing: keep your own copy                                                                                                                                                                                                            |
| `StructuredInput::{text_coverage, embedded_image_count}`                                                                                       | Nothing                                                                                                                                                                                                                                |
| `xberg::model_cache`                                                                                                                           | `xberg::models::cache`                                                                                                                                                                                                                 |
| `xberg::ort_discovery`                                                                                                                         | `xberg::inference::discovery`                                                                                                                                                                                                          |
| `xberg::enrichment`                                                                                                                            | `xberg::enrich`                                                                                                                                                                                                                        |
| `PostProcessorConfig::{enabled_set, disabled_set}`                                                                                             | `enabled_processors`, `disabled_processors`                                                                                                                                                                                            |
| `Plugin::description`, `Plugin::author`, `PostProcessor::estimated_duration_ms`                                                                | Nothing                                                                                                                                                                                                                                |
| `utils::quality`, `text::string_utils`                                                                                                         | `text::quality`, `utils::string_utils`                                                                                                                                                                                                 |
| `utils::{string_pool, json_utils}`, `types::TableCell`, `PptxExtractionOptions.include_structure`                                              | Nothing (`include_document_structure` on `ExtractionConfig` replaces the last one)                                                                                                                                                     |
| `NodeContent::node_type_name`                                                                                                                  | `node_type_str`                                                                                                                                                                                                                        |
| `TextExtractionResult`, `XmlExtractionResult`, `PptxExtractionResult`, `PresentationHyperlink`, `types::serde_helpers`                         | Extraction returns `ExtractedDocument`                                                                                                                                                                                                 |
| `xberg::extraction::docx::theme`                                                                                                               | Nothing                                                                                                                                                                                                                                |
| `CandleOcrConfig`, `CandleModelId`                                                                                                             | The option struct of the backend: `TrocrBackendOptions`, `PaddleOcrVlBackendOptions`                                                                                                                                                   |
| `types::internal_builder::InternalDocumentBuilder`                                                                                             | `InternalDocument::new`, `InternalDocument::push_element` and `InternalElement::text` from `xberg::types::internal`                                                                                                                    |
| `Engine::extract_with_options`, `extract_batch_with_options`, the other `*_with_options` methods of `Engine`, `split_and_extract_with_options` | The same name without `_with_options`; pass `&ExtractOptions` last                                                                                                                                                                     |
| `chunking::ChunkingProcessor`                                                                                                                  | See [Chunking](#chunking)                                                                                                                                                                                                              |
| `language_detection::LanguageDetector`, `TokenReductionConfig`, `TokenReducer`                                                                 | See [Language and token reduction](#language-and-token-reduction)                                                                                                                                                                      |
| `StyledHtmlRenderer`                                                                                                                           | See [Output and rendering](#output-and-rendering)                                                                                                                                                                                      |
| `engine::parsed::ParsedDocument`                                                                                                               | See [Structured extraction and split](#structured-extraction-and-split)                                                                                                                                                                |
| `ExtractionService`, its builder, layers and request types, `run_pipeline_sync`                                                                | See [Plugins and engine](#plugins-and-engine)                                                                                                                                                                                          |
| `embeddings::warm_model`                                                                                                                       | See [Models](#models)                                                                                                                                                                                                                  |
| `extraction::docx::MAX_*`                                                                                                                      | See [Errors and security limits](#errors-and-security-limits)                                                                                                                                                                          |

## Moved items and signatures

The crate root exports an explicit list of types.

| 1.x                                                                                          | 2.0                                                                  |
| -------------------------------------------------------------------------------------------- | -------------------------------------------------------------------- |
| `xberg::internal::InternalDocument` and other `types` submodules at the root                 | `xberg::types::internal::InternalDocument`, `xberg::types::<module>` |
| `xberg::compare`                                                                             | `xberg::diff::compare`                                               |
| `xberg::ocr::validation::validate_language_code`                                             | `xberg::ocr::validate_language_code`                                 |
| `xberg::ocr::{types, cache, processor, utils}::X`                                            | `xberg::ocr::X`                                                      |
| `xberg::layout::{engine, models}::X`                                                         | The `xberg::layout` re-exports                                       |
| `xberg::text::classification`                                                                | `xberg::classification::llm`                                         |
| `xberg::local_classification`                                                                | `xberg::classification::local`                                       |
| `xberg::local_captioning`                                                                    | `xberg::captioning::local`                                           |
| `xberg::text::ner::NerBackend`                                                               | `xberg::NerBackend`                                                  |
| `xberg::text::ner::gline::{get_or_init_backend, GLINER_MODELS_REPO, GLINER_MODELS_REVISION}` | The same names in `xberg::text::ner`                                 |
| `xberg::text::ner::gline::DEFAULT_MODEL_NAME`                                                | `xberg::text::ner::default_model_name()`                             |
| `xberg::engine::structured::X`                                                               | `xberg::structured::X`                                               |
| `extractors::text::PlainTextExtractor.version()` as a version probe                          | `xberg::version()`                                                   |

`pdf::{bookmarks, structure, table_reconstruct}`, `layout::{engine, models, postprocessing, preprocessing, session}`,
`table_core` and most `ocr` submodules are no longer public.

- `merge_config_json`, `merge_file_override_json` and `build_config_from_json` return `xberg::Result`, and the config
  enums' `FromStr` returns `XbergError`. The message of a validation failure starts with `Validation error: `.
- `formula_recognition::ensure_models` and `ensure_models_in` return `xberg::Result`.
- `convert_internal_elements_to_elements` no longer takes a filename.
- `xberg::transcription::engine::parse_timestamped_segments` takes a third argument, `window_end_id`.
- `xberg::core::runtime::block_on_shared_runtime` takes no concurrency argument. Size the runtime with
  `configure_runtime`.
- In builds with an OCR feature, an `InternalDocument` literal without a `..` rest needs
  `ocr_word_lines: Vec::new()`.
- Result types and config sections for features your build lacks now exist in every build, so exhaustive literals and
  matches in reduced builds must cover them. Validation rejects a section whose feature is missing.
- Exhaustive `FileExtractionConfig` literals need the new per-input fields.
- A `match` on `FormatMetadata`, `NodeContent`, `AnnotationKind`, `ImageKind`, `ElementType`, `ChunkType`,
  `PiiCategory`, `EntityCategory`, `UriKind`, `RevisionKind`, `OutputFormat`, `TableModel`, `LayoutDetectionModel` or
  `OcrBackendType` needs a wildcard arm.
- In `xberg-native-pdf`, an exhaustive `match` on `ArtifactType` needs `UnpaintedLayout`, and `TextSpan` literals need
  the new fields `inferred_space_offsets`, `sheared` and `style`. Literals of its `Table` need `closed_box`, and
  literals of `FontInfo` need `has_explicit_base_encoding`.
- `SceptreWasmEngine::recognize` returns `SceptreOcrOutput`.

## Helper crates

These crates serve `xberg`; change code only if you depend on them directly.

- `xberg-tesseract`: `init_5` no longer takes a data length, `set_image_2` takes `&Pix`, `clone` is `try_clone` and
  `TessMonitor::new` returns a `Result`. Methods that `xberg` does not call are removed.

  ```rust
  // Before
  api.init_5(data, data.len() as i32, "eng", oem, &[])?;
  api.set_image_2(pix.as_ptr())?;

  // After
  api.init_5(data, "eng", oem, &[])?;
  api.set_image_2(&pix)?;
  ```

- `xberg-paddle-ocr`: replace the `detect*` variants with `detect_detailed(img, &options, should_stop)`. Of the
  `init_models*` functions, `init_models_with_dict`, `init_models_custom`, `init_models_with_dict_custom`,
  `init_models_from_memory` and `init_models_from_memory_custom` are removed: use `init_models`,
  `init_models_with_dict_on` or the `init_models_with_optional_classifier_*` loaders. `OcrError::Ort` is
  `OcrError::Inference`, `OcrError::Cancelled` is new, the enum is non-exhaustive, `DetailedOcrResult` has a new
  `omitted_regions` field and the `load-dynamic` feature is removed.
- `xberg-candle-ocr`: model internals and `ModelKind` are private or removed, `CandleOcrError` is non-exhaustive,
  `TrocrEngine` and `GlmOcrEngine` are built with `load`, which takes an artifact resolver that returns
  `Result<PathBuf, xberg_candle_ocr::artifacts::ResolveError>`; convert a `String` error with `.into()`.
  `CandleOcrOutput` has a new field, `truncated`.
- `xberg-gliner`: the ONNX `Gliner2` engine, its input and output name constants, the `decode` module,
  `from_local_with_device` and the `cuda` and `metal` features are removed, `GlinerError::Ort` is `Runtime`, the error
  enum is non-exhaustive, and `Gliner2Candle::extract_ner` returns `InputTooLong` for input over the encoder limit.
- `xberg-libwpd`: `WpdError` is non-exhaustive.
- `model2vec-rs`: `xberg` uses a vendored copy, `xberg-model2vec`. If you used the upstream crate directly and switch to
  the copy, import `xberg_model2vec`, pass a local directory to `StaticModel::from_pretrained` without a token, and do
  not expect a Hugging Face Hub download, a CLI or the `onig` and `local-only` features.

## Direct users of xberg-native-pdf

This section applies only if your Rust code depends on `xberg-native-pdf` itself. Semantic versioning now covers its
crate-root re-exports and the modules `content`, `diagnostics`, `document`, `elements`, `error`, `extractors`, `fonts`, `geometry`,
`layout`, `limits`, `object`, `optional_content`, `pipeline`, `rendering`, `structure`, `text` and `xfa`.

**Removed, without a replacement:**

- the modules `search`, `api`, `fdf` and `redaction`, and the redaction types that the crate root re-exported;
- the hierarchical and synthetic-structure extractors and `converters::whitespace::cleanup_markdown`;
- the crypto provider setter, the security policy and CBOM functions, and the certificate and write encryption handlers;
- the internal `recovery_tally` module and its re-export from `extractors`.
- `PdfDocument::open_with_config`.

**Image placement.** Pass the old bounding box, rotation in degrees, and matrix together as a `PdfImagePlacement`.
Import it from `xberg_native_pdf::extractors::images`:

```rust
// Before
let image = PdfImage::with_spatial(width, height, color_space, bits_per_component, data, bbox, rotation, matrix);

// After
use xberg_native_pdf::extractors::images::PdfImagePlacement;

let placement = PdfImagePlacement { bbox, rotation_degrees: rotation, matrix };
let image = PdfImage::with_spatial(width, height, color_space, bits_per_component, data, placement);
```

`PdfImage::with_bbox` still accepts the bounding box alone and uses zero rotation and the identity matrix.

**Resource limits.** The `parser_config` module and `set_max_ops_per_stream` are replaced by `ResourceLimits`, which
you set for each document when you open it:

```rust
// Before
set_max_ops_per_stream(Some(2_000_000));
let document = PdfDocument::from_bytes(data)?;

// After
use xberg_native_pdf::{PdfDocument, ResourceLimits};

let limits = ResourceLimits::default().with_max_operators(2_000_000);
let document = PdfDocument::from_bytes_with_limits(data, limits)?;
```

Every rendered page now has a canvas limit (`max_canvas_edge`, `max_canvas_pixels`). The
`XBERG_PDF_OXIDE_MAX_DECOMPRESS_MB` and `PDF_OXIDE_MAX_DECOMPRESS_MB` variables are no longer read; use
`XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB` or `max_decompressed_size`.

**Code changes.**

- The modules `annotation_types` and `config` are private. Import their types from the crate root, for example
  `xberg_native_pdf::AnnotationSubtype` and `xberg_native_pdf::ExtractionProfile`.
- The `annotations`, `outline` and `structured` modules are private. Import `Annotation`, `OutlineItem`,
  `StructuredPage` and their related types from the crate root.
- `Error` is `#[non_exhaustive]` and has the new variants `InvalidPageTree`, `LimitExceeded`, `NotPresent` and
  `Cancelled`. Add a wildcard arm to a `match` on it.
- `PdfDocument::source_bytes` is a method, not a field.
- `RenderOptions` has a new field, `font_source`, which selects where faces for non-embedded fonts come from. Start
  from `RenderOptions::default()` and set fields.
- After a successful `authenticate()`, `load_object` and `resolve_object` return stream data already decrypted. Remove
  your own decryption step, and load again any object you kept from before authentication.

## Go module path

Go requires the major version in the module path from version 2 on:

```go
// Before
import "github.com/xberg-io/xberg/packages/go"

// After
import "github.com/xberg-io/xberg/packages/go/v2"
```

```bash
go get github.com/xberg-io/xberg/packages/go/v2@latest
go run github.com/xberg-io/xberg/packages/go/v2/cmd/setup
```

## Other binding changes

| Binding | 1.x                                           | 2.0                                                           |
| ------- | --------------------------------------------- | ------------------------------------------------------------- |
| Elixir  | `Xberg.classify_chunks_owned(result, config)` | `Xberg.classify_chunks_owned(result: result, config: config)` |
| Dart    | `classifyChunksOwned(result, config)`         | `classifyChunksOwned(result, config: config)`                 |

In Python, the option classes take keyword arguments only: write `OcrConfig(backend="tesseract")`, not
`OcrConfig("tesseract")`.

In Node, Rust `u64` values such as byte counts are returned as `bigint`. Inputs take a `bigint` or a safe-integer
`number`.

In PHP and Dart, a negative value for an unsigned limit such as `max_archive_size` is an error. Omit the field to keep
the default.

In Go, `ExtractInput.Kind` is a pointer, and nil means the default. `ExtractInputFromBytes` and `ExtractInputFromURI`
set it.

Several fields of these configs are now optional: in TypeScript `llm`,
`minImageArea`, `definitions`, `batchSize`, `maxConcurrency`, `schema`, `schemaName` and `strict`; in Python `llm` and
`schema` can be `None`. `StructuredExtractionConfig.Schema` is `JsonElement?` in C#. In WebAssembly, the constructors of
`CaptioningConfig`, `ChunkClassificationConfig`, `ImageClassificationConfig` and `StructuredExtractionConfig` take
ownership of the `llm` handle you pass.

WebAssembly `XbergEngine.extract` takes plain config objects with snake_case keys. An unknown key, nested ones included,
is an error.

`txtai-xberg` `to_documents` returns `(id, data, None)`. Read the text from `data["text"]` instead of the second tuple
item; the metadata moved from the third item into `data`.

## Platforms and ONNX Runtime

- **Intel macOS** (`x86_64-apple-darwin`) is no longer supported. There is no Python wheel, CLI archive or Go library
  for it. The Rust features `macos-intel-target` (`xberg`) and `macos-intel` (`xberg-cli`) are removed. Apple Silicon is
  unchanged.
- **ONNX Runtime 1.24 or newer** is required if you load your own, through the `ort-dynamic` feature or
  `ORT_DYLIB_PATH`. The runtimes bundled with the packages, CLI archives and Docker images already fit.
- **HEIC, HEIF and AVIF** are decoded without a native library. `XBERG_LIBHEIF_PATH` is gone, the `heic-dynamic` feature
  is removed (use `heic`) and the `xberg-libheif` crate is no longer published.
- **`tree-sitter-wasm`, `enrichment`, `bedrock` and `coreml`** are removed from the features of the `xberg` crate. Use
  `tree-sitter` for `tree-sitter-wasm`, and drop the others: Bedrock routing is part of `liter-llm` on native targets, and
  CoreML is compiled in on macOS.
- **`xberg-cli` features:** replace `heic-dynamic` with `heic`, and `legacy-base` with `cli-base`.
- **`paddle-ocr-types`** is removed from the features of the `xberg` crate. It did nothing since 1.x, so delete it from your
  `features` list.
- **Rust 1.100.1** is the minimum supported Rust version.
- **Static pdfium linking** needs `PDFIUM_STATIC_LIB_PATH` at build time and the `static` feature on your own
  `pdfium-render = "0.9.8"` dependency. Setting `PDFIUM_DYNAMIC_LIB_PATH` at build time no longer links against the
  shared library; the variable is still read at run time. A statically linked build returns `MissingDependency` if
  the process bound pdfium before Xberg did.

## Helm chart and images

These changes affect deployments that use the Helm chart or the container images. See the
[Kubernetes guide](/guides/kubernetes/) for the full setup.

### The chart requires a token or an opt-out

The 1.5 server already refused to listen beyond loopback without authentication. The 2.0 chart now fails to render
instead of producing a pod that exits at startup. Create a Secret and name it:

```bash
kubectl create secret generic xberg-api-token --from-literal=token="$(openssl rand -hex 32)"
helm upgrade xberg oci://ghcr.io/xberg-io/charts/xberg --version 2.0.0 \
  --set xberg.apiTokenSecret.name=xberg-api-token
```

To run an open API, for example behind a trusted proxy, set `xberg.allowUnauthenticated=true`. A token or opt-out in
`extraEnv` also passes the check, as does a non-empty `envFrom`. The chart cannot read the keys behind `envFrom`, so
one of the referenced objects must provide `XBERG_API_TOKEN` or `XBERG_ALLOW_UNAUTHENTICATED`.

### Replica and cache combinations are rejected

The chart fails to render when:

- `cache.enabled` is `true`, `cache.accessModes` has no `ReadWriteMany`, and `replicaCount` is above 1 or
  `autoscaling.enabled` is `true`. Keep one replica, use `ReadWriteMany` storage, or set `cache.enabled=false`.
- `autoscaling.enabled` is `true` and `strategy.type` is `Recreate`, which is the default. Set
  `strategy.type=RollingUpdate`.

### Unknown values keys are rejected

A key that `values.schema.json` does not define now fails the render; 1.x ignored it. This covers misspelled keys and
`cache.seedFromImage`, which is removed: delete it from your values. Free-form maps such as `podAnnotations`,
`nodeSelector`, `affinity` and `resources` still take any key.

### The runtime user is 10001:10001

| What                 | 1.x                                     | 2.0           |
| -------------------- | --------------------------------------- | ------------- |
| Helm chart           | `1000:1000`                             | `10001:10001` |
| Core and Full images | A UID assigned when the image was built | `10001:10001` |
| CLI image            | `10001:10001`                           | `10001:10001` |

A cache volume or bind mount written under another UID needs its ownership changed once.

With the chart, the init container does this when `cache.enabled` and `cache.initChown` are both `true`, which is the
default. It follows `podSecurityContext`, so remove any `runAsUser`, `runAsGroup` or `fsGroup` override of `1000` from
your values. If you turned `cache.initChown` off and your storage does not apply `fsGroup`, or the chart does not
manage the volume, run this as root with the volume mounted at `/app/.xberg`:

```bash
chown -R 10001:10001 /app/.xberg
```

For a Docker volume, here one named `xberg-cache`:

```bash
docker run --rm --user 0 --entrypoint chown \
  -v xberg-cache:/app/.xberg \
  ghcr.io/xberg-io/xberg:latest -R 10001:10001 /app/.xberg
```

For a bind mount, run `chown -R 10001:10001` on the host directory.

### `-best` image tags

If you set `image.tag` to a tag that ends in `-best`, also set `ocr.tesseractModelSet=best`. The chart refuses the tag
with `fast`.

## Container health check and telemetry

The Core and Full images check `GET http://127.0.0.1:8000/health` instead of running `xberg --version`. A long-running
container that runs another command or serves another port reports unhealthy. Disable the check or set your own:

```bash
docker run --no-healthcheck ghcr.io/xberg-io/xberg:latest mcp
```

Telemetry names changed. Update dashboards and alerts. Log targets for `RUST_LOG` are unchanged.

| 1.x                                          | 2.0                          |
| -------------------------------------------- | ---------------------------- |
| `extractor.name`                             | `xberg.extractor.name`       |
| `content.size_bytes`                         | `xberg.document.size_bytes`  |
| `registry.mime_type`                         | `xberg.document.mime_type`   |
| `registry.found`                             | `xberg.registry.found`       |
| `cache.hit`, `cache.key`, `cache.size_bytes` | `xberg.cache.*`              |
| Spans `xberg::pdf::*`, `xberg::ocr::*`       | `xberg.pdf.*`, `xberg.ocr.*` |

`xberg.error.type` is now the error type identifier, such as `parsing`, `timeout` or `io`, and `error.message` is the
text the REST API reports.

## What keeps working

- Configuration files and JSON that the Rust core reads still accept the four 1.x OCR keys, `paddle_ocr_config` and the
  old chunking keys.
- Results serialized by 1.x with tables can still be read.
- Error codes 1000 to 1017 keep their numbers; a failure of OCR on every page moved to 1022.
