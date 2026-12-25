---
title: "Migrating from Xberg 1.x to 2.0"
description: Every breaking change in Xberg 2.0 with before and after code, starting with the changes that raise no error.
---

Most 2.0 changes fail loudly: a removed field or argument stops the code from compiling or raises an error. A few do
not. Read [Changes that raise no error](#changes-that-raise-no-error) first, then the sections for the parts of Xberg
you use.

## Changes that raise no error

| Change | Who is affected | What happens |
| --- | --- | --- |
| [Removed OCR keys](#removed-ocr-keys-are-ignored-in-some-bindings) | Node.js plain objects, WebAssembly properties set from JavaScript, Ruby hashes, Elixir maps, and JSON read by the PHP, Java, Kotlin, C# or Go types | The key is ignored and OCR runs in automatic mode |
| [Constructor argument order](#constructor-argument-order-php-and-webassembly) | PHP and WebAssembly code that passes constructor arguments by position | A value can land in a different argument |
| [Image DPI fields](#image-dpi-fields-are-optional) | Configurations with an `images` block | A block without a DPI field no longer sets the OCR density; one with a DPI field still does, even at its default value |
| [`pages` is returned on request](#pages-are-returned-only-on-request) | Code that reads `pages` without asking for them | `pages` is unset |
| [ODT and ODP images](#odt-and-odp-image-bytes) | Code that reads image bytes from ODT or ODP files | `data` is empty unless image data was requested |
| [Structured formats](#structured-formats-no-longer-repeat-the-document) | Code that reads `flattened_fields` or per-path keys | The metadata keys are gone |
| [Keyword limits](#keyword-extraction-limits) | Keyword extraction from more than 4 MiB of text | Keywords are scored from a sample |
| [Image bytes in JSON](#image-bytes-in-json) | JSON clients that read `images[].data` as an integer array or use `data_base64` | `data` is a Base64 string; `data_base64` and `include_data_base64` are removed |
| [Table header rows](#tables) | PDF tables with ruled lines and no header row | Markdown has an empty header row |

### Removed OCR keys are ignored in some bindings

`force_ocr`, `force_ocr_pages`, `disable_ocr` and `ocr_strategy` are replaced by `ocr_mode`. Whether a leftover 1.x key
still works depends on what reads it:

| Input | Leftover 1.x key |
| --- | --- |
| JSON, TOML and YAML configuration files | Still read |
| Rust: `serde` on `ExtractionConfig` and `FileExtractionConfig` | Still read |
| Python: `ExtractionConfig.from_json` | Still read |
| C, Zig, Swift and Dart: configuration from a JSON string | Still read |
| Python: keyword argument on the `ExtractionConfig` dataclass | `TypeError` |
| Fields and setters in compiled languages | Compile error |
| Node.js: plain object | **Ignored** |
| WebAssembly: `config.forceOcr = true` on an instance | **Ignored** in JavaScript, reported by TypeScript |
| Ruby: hash, or keyword arguments of `ExtractionConfig.new` | **Ignored** |
| Elixir: map | **Ignored** |
| PHP `ExtractionConfig::from_json`, Java and Kotlin JSON mapping, C# `ExtractionConfig.FromJson`, Go `json.Unmarshal` | **Ignored** |

An ignored `disableOcr: true` means that OCR can run again. TypeScript reports the unknown key only for an object
literal that is assigned to the type directly, not behind `as ExtractionConfig` and not in JavaScript. Search your code
for all four names, in both spellings, before you upgrade:

```bash
grep -rnE 'force_?ocr|disable_?ocr|ocr_?strategy' -i .
```

Then replace each of them as shown in [OCR mode](#ocr-mode).

### Constructor argument order: PHP and WebAssembly

PHP and WebAssembly constructors take their arguments by position, required ones first. Fields that were added, removed
or made optional moved the arguments after them:

| Constructor | Change |
| --- | --- |
| `ExtractionConfig` | `forceOcr`, `ocrStrategy`, `disableOcr` (positions 4 to 6) became one `ocrMode` (position 4), and the later `forceOcrPages` is gone |
| `FileExtractionConfig` (WebAssembly only) | The four OCR arguments became one `ocrMode` (position 4) |
| `ImageExtractionConfig` | `includeDataBase64` is removed, so `targetDpi`, `maxImageDimension`, `autoAdjustDpi`, `minDpi`, `maxDpi` and `maxImagesPerPage` move one position earlier |
| `PdfConfig` | `annotationsInContent` was added after `keepWhiteText`, so `passwords` and everything after it move by one |
| `Table` | `hasHeader` and `cellAnnotations` were added after `cellStyles`, so `boundingBox`, `tableId` and `columns` move by two |
| `OcrConfig`, `OcrPipelineStage` (PHP) | `paddleOcrConfig` is gone, so the optional arguments after it move by one |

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

## OCR mode

One `ocr_mode` on `ExtractionConfig` and `FileExtractionConfig` replaces four switches:

| 1.x | 2.0 (JSON) |
| --- | --- |
| nothing set | `"ocr_mode": {"mode": "auto"}` (default) |
| `"force_ocr": true` | `"ocr_mode": {"mode": "force"}` |
| `"force_ocr_pages": [1, 3]` | `"ocr_mode": {"mode": "force_pages", "pages": [1, 3]}` |
| `"disable_ocr": true` | `"ocr_mode": {"mode": "disabled"}` |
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

| Language | 2.0 |
| --- | --- |
| Go | `OcrModeForce{}`, `OcrModeForcePages{Pages: ...}`, `OcrModeScannedPages{MinConfidence: 0.7}` or `OcrModeDisabled{}` in the `OcrMode` field, which is a pointer |
| Java | `.withOcrMode(new OcrMode.Force())` on the builder |
| Kotlin | `OcrMode.Force`, `OcrMode.ForcePages(listOf(1, 3))` |
| C# | `OcrMode = new OcrMode.Force()` |
| Ruby | `{ 'ocr_mode' => { 'mode' => 'force' } }` |
| Elixir | `%{"ocr_mode" => %{"mode" => "force"}}` |
| WebAssembly | `config.ocrMode = { mode: "force" }` |
| C, Zig, Swift, Dart | `{"ocr_mode": {"mode": "force"}}` in the configuration JSON |

Three rules differ from 1.x:

- A page list that contains page `0` is an error. 1.x logged a warning and ignored it.
- `ocr_mode` next to one of the four old keys is an error.
- A per-file `ocr_mode` replaces the batch mode as a whole.

Configuration is written with `ocr_mode`, so a file saved by 2.0 cannot be read back by 1.x. The CLI flags
`--force-ocr` and `--disable-ocr` and the `XBERG_DISABLE_OCR` variable still exist.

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
whole 2.x series and sets `paddle_ocr_settings`, which wins when both are present. The bindings marked **Ignored** in
[Removed OCR keys](#removed-ocr-keys-are-ignored-in-some-bindings) drop it without an error.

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

In Rust, `boundaries_from_extraction_result` now returns a `Result` and fails when the extraction result has no pages.

## Tables

`table_to_markdown` renders a table as Markdown from its cells, so the result is the same before and after a JSON round
trip. It replaces the stored `Table.markdown`, which is removed.

| Language | Before | After |
| --- | --- | --- |
| Rust | `table.markdown` | `xberg::table_to_markdown(&table)` |
| Python | `table.markdown` | `table_to_markdown(table)` |
| TypeScript, WebAssembly | `table.markdown` | `tableToMarkdown(table)` |
| Go | `table.Markdown` | `xberg.TableToMarkdown(table)`, which also returns an error |
| Java | `table.markdown()` | `Xberg.tableToMarkdown(table)` |
| PHP | `$table->markdown` | `Xberg::tableToMarkdown($table)` |
| Elixir | `table.markdown` | `Xberg.table_to_markdown(table)` |

`Table` has two new fields:

- `has_header` (default `true`) is `false` when the table is known to have no header row, as in CSV, Org, Typst and PDF
  tables without one. A PDF table with ruled lines and no header row now gets an empty header row in `content`.
- `cell_annotations` lists the equations, superscripts, subscripts, underlines and strikethroughs of single cells.

JSON written by 1.x can still be read; a missing `has_header` reads as `true`. Rust code that builds a `Table` must name
the new fields or use the defaults:

```rust
// Before: every field named
let table = Table { cells, markdown, page_number, bounding_box, table_id, cell_styles, columns };

// After
let table = Table { cells, page_number, ..Default::default() };
```

## Coordinate frames and table boxes

Per-page coordinate frames are typed on the result, in addition to the keys in `metadata.additional` that 1.x
callers already read:

| Field | Type | Contents |
| --- | --- | --- |
| `ExtractedDocument.ocr_page_coordinate_frames` | `OcrPageCoordinateFrame[]` | One processed-raster frame per OCR page with public elements: `page_number`, `width`, `height`, `unit: "pixel"`, `origin: "top_left"` |
| `ExtractedDocument.pdf_page_coordinate_frames` | `PdfPageCoordinateFrame[]` | One raw MediaBox frame per PDF page with a usable MediaBox and valid or absent `/Rotate`: `page_number`, `origin_x`, `origin_y`, `width`, `height`, `unit: "point"`, `origin: "bottom_left"`, `clockwise_rotation` |

`metadata.additional.ocr_page_coordinate_frames` and `metadata.additional.pdf_page_coordinate_frames` keep the
same records through 2.0. A 1.x result that has only those keys still deserializes; the typed fields are `None`
until it passes through extraction, or are populated from the keys when a 1.x payload is fed to the pipeline.
PDF frames now cover every page with a usable MediaBox (except a page whose `/Rotate` is malformed, which is
omitted fail-closed), not only pages that have hierarchy blocks.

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
    { "page_number": 1, "origin_x": 10.0, "origin_y": -100.0, "width": 612.0, "height": 792.0,
      "unit": "point", "origin": "bottom_left", "clockwise_rotation": 0 }
  ]
}
```

## Keyword extraction limits

- Scoring reads at most `keywords.max_input_bytes` of text (default 4 MiB). Longer text is sampled evenly across the
  document, with a warning. Raise the limit to score all of it.
- `ngram_range.max` above 5 and `max_keywords` above 1000 are validation errors.

```python
from xberg import ExtractionConfig, KeywordConfig

config = ExtractionConfig(keywords=KeywordConfig(max_input_bytes=64 * 1024 * 1024))
```

## ODT and ODP image bytes

ODT and ODP return the bytes of embedded images only when image data is requested: with `images.extract_images`, OCR of
embedded images, captioning or QR code detection. Otherwise images are still listed, with empty `data`, and Markdown
links name the path inside the package (`Pictures/<file>`).

```json
{ "images": { "extract_images": true } }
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

## Structured formats no longer repeat the document

JSON, JSONL, YAML and TOML extraction no longer copies the document into `metadata.additional`. `flattened_fields` and
the text key for each path are gone. Read the values from `content`. `field_count`, `data_format` and the GeoJSON keys
are unchanged.

In Rust, `StructuredDataResult.text_fields` became the count `text_field_count`, and `flattened` is removed.

## PDF annotations and form fields

`form_fields[].page` is now set for AcroForm fields. It was always null, so code that treats it as missing can change
its result. `PdfConfig.annotations_in_content` is new and defaults to `true`, which is the 1.x behavior. Set it to
`false` to get annotations only in `annotations`.

## Custom renderers

A custom renderer now declares what its output keeps. In 1.x the pipeline rendered a probe document through it to find
out.

| Field of `RendererCapabilities` | Default | Meaning |
| --- | --- | --- |
| `paragraph_text` | `true` | The output holds the text of paragraphs |
| `picture_text` | `true` | The output holds the OCR text of pictures |
| `page_content` | `false` | The output is written from the content of the pages |

A renderer that keeps paragraph and picture text needs no declaration in Rust, Python, Node.js, Ruby, Elixir,
WebAssembly and C. One that leaves either out must say so, or the pages it receives now carry picture words:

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
```

## Platforms and ONNX Runtime

- **Intel macOS** (`x86_64-apple-darwin`) is no longer supported. There is no Python wheel, CLI archive or Go library for
  it. The Rust features `macos-intel-target` (`xberg`) and `macos-intel` (`xberg-cli`) are removed. Apple Silicon is
  unchanged.
- **ONNX Runtime 1.24 or newer** is required if you load your own, through the `ort-dynamic` feature or
  `ORT_DYLIB_PATH`. The runtimes bundled with the packages, CLI archives and Docker images already fit.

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

| What | 1.x | 2.0 |
| --- | --- | --- |
| Helm chart | `1000:1000` | `10001:10001` |
| Core and Full images | A UID assigned when the image was built | `10001:10001` |
| CLI image | `10001:10001` | `10001:10001` |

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

## Rust API

### Errors

`XbergError` is `#[non_exhaustive]`, so a `match` needs a wildcard arm. The codes 1000 to 1017 are unchanged.

```rust
match error {
    XbergError::Validation { .. } => handle_validation(),
    _ => handle_other(),
}
```

`PdfError` no longer converts from the errors of lopdf 0.45. The conversion from the lopdf version that Xberg depends on
remains.

### OCR backends

`OcrBackend::capabilities` replaces five methods. Override only what differs from the default:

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

| Removed method | Field of `OcrCapabilities` |
| --- | --- |
| `supports_table_detection` | `table_detection` |
| `supports_document_processing` | `document_processing` |
| `emits_structured_markdown` | `emits_structured_markdown` |
| `confidence_semantics` | `confidence_semantics` |
| `page_orientation_handling` | `page_orientation_handling` |

Backends written in another language keep working with the old method names.

### Cancellation

`ExtractionConfig::cancel_token` is deprecated and will be removed in 3.0. Pass the token with the call:

```rust
use xberg::cancellation::{CancellationToken, ExtractOptions};

let token = CancellationToken::new();
let options = ExtractOptions::new().with_cancel(token.clone());
```

`extract_with_options` and `extract_batch_with_options` take these options. If both tokens are set, the one in the
options is used.

### Engine

- `CacheBackend::get` returns `Result<Option<Bytes>>` instead of `Option<Vec<u8>>`. An error is logged and treated as a
  cache miss.
- `ModelProvider`, `DefaultModelProvider`, `ModelId`, `StructuredPolicy` and `DefaultStructuredPolicy` are removed from
  `xberg::engine::seams`. Use `xberg::layout::LayoutModelManager` and `xberg::choose_call_mode`.
- Each in-memory model cache keeps at most two engines. Change that with `xberg::set_engine_cache_limits`; `None` removes
  the limit.

```rust
// Before
async fn get(&self, key: &str) -> Option<Vec<u8>>;

// After
async fn get(&self, key: &str) -> Result<Option<Bytes>>;
```

### Removed items

| Removed | Use instead |
| --- | --- |
| Feature `full-no-heic` | `full`, or `full-no-candle` to leave out the Candle OCR backends |
| `PdfDocument::page_count_u32` | `PdfDocument::page_count` |
| `PdfDocument::open_from_bytes` | `PdfDocument::from_bytes` |
| `edit_header`, `edit_footer` | `erase_header`, `erase_footer` |
| `decompress_ccitt_group4` | `decompress_ccitt` with `CcittParams { k: -1, .. }` |
| `parse_content_stream_text_only` | `parse_and_execute_text_only` |
| `OcrLite` | `PaddleOcrEngine` |
| `LayoutRegion::class()`, `LayoutDetection::class()` | The `class_name` field |
| `ConversionOptions::expand_ligatures` | Nothing: it had no effect |
| `DocumentStructure::node_rendered_offset` | Nothing: it always returned `None` |

## What keeps working

- Configuration files and JSON that the Rust core reads still accept the four 1.x OCR keys.
- Results serialized by 1.x with tables can still be read.
- The `--output-format` flag of the CLI still works. Use `--content-format` in new code. Use
  `table_to_markdown` instead of the removed `Table.markdown`.
- Error codes 1000 to 1017 are unchanged.
