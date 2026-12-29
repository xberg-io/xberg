---
status: accepted
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0024"]
---

# Name Cargo features capability, backend, accelerator

## Context and Problem Statement

The features of `crates/xberg` follow several naming schemes. Execution providers are bare (`cuda`, `tensorrt`), Candle
acceleration is prefixed by the engine (`candle-mkl`), OCR engines come before the capability (`paddle-ocr`,
`candle-ocr`), and `ort`, `onnx` and `onnx-runtime` name the same runtime. 2.0.0 removed the 1.x aliases, including
`heic-dynamic`, which ADR-0024 kept, so the remaining names can change once, without new aliases. Which rule names
them?

## Considered Options

* Name every feature `<capability>[-<backend>][-<accelerator>]`
* Keep the current names and document them

## Decision Outcome

Chosen option: "Name every feature `<capability>[-<backend>][-<accelerator>]`", because a reader can then tell what a
feature adds and find its siblings by prefix.

The rule:

* The capability comes first: `ocr-paddle`, not `paddle-ocr`.
* The backend is the engine or linking mode. A model of a backend is part of it: `ocr-candle-trocr`.
* The accelerator comes last: `ocr-candle-cuda`.
* ONNX Runtime is spelled `ort`, also where a name said `onnx`.
* `-types` and `-presets` are reserved for the parts of a capability that need no inference engine, and `-target` for
  platform aggregates.

The rename is a separate change that updates every `cfg` attribute, manifest, workflow and document at once and keeps
no alias. The features of `xberg-cli` and the binding crates that forward a renamed feature take the new name.

| Old name                   | New name                        |
| -------------------------- | ------------------------------- |
| `paddle-ocr`               | `ocr-paddle`                    |
| `paddle-ocr-ort`           | `ocr-paddle-ort`                |
| `paddle-ocr-tract`         | `ocr-paddle-tract`              |
| `sceptre-ocr`              | `ocr-sceptre`                   |
| `sceptre-ocr-ort`          | `ocr-sceptre-ort`               |
| `sceptre-ocr-tract`        | `ocr-sceptre-tract`             |
| `sceptre-ocr-candle`       | `ocr-sceptre-candle`            |
| `sceptre-ocr-candle-metal` | `ocr-sceptre-candle-metal`      |
| `sceptre-ocr-candle-cuda`  | `ocr-sceptre-candle-cuda`       |
| `sceptre-wasm`             | `ocr-sceptre-wasm`              |
| `tesseract-dynamic`        | `ocr-tesseract-dynamic`         |
| `bundle-tessdata-eng`      | `ocr-tesseract-bundled-eng`     |
| `candle-ocr`               | `ocr-candle`                    |
| `candle-trocr`             | `ocr-candle-trocr`              |
| `candle-paddleocr-vl`      | `ocr-candle-paddleocr-vl`       |
| `candle-glm-ocr`           | `ocr-candle-glm`                |
| `candle-deepseek-ocr`      | `ocr-candle-deepseek`           |
| `candle-vlm-ocr`           | `ocr-candle-vlm`                |
| `candle-cuda`              | `ocr-candle-cuda`               |
| `candle-metal`             | `ocr-candle-metal`              |
| `candle-accelerate`        | `ocr-candle-accelerate`         |
| `candle-mkl`               | `ocr-candle-mkl`                |
| `cuda`                     | `ort-cuda`                      |
| `tensorrt`                 | `ort-tensorrt`                  |
| `onnx-runtime`             | `ort-models`                    |
| `layout-tract`             | `layout-detection-tract`        |
| `layout-types`             | `layout-detection-types`        |
| `ner-onnx`                 | `ner-ort`                       |
| `classification-onnx`      | `classification-ort`            |
| `classification-onnx-types`| `classification-ort-types`      |
| `captioning-onnx`          | `captioning-ort`                |
| `captioning-onnx-types`    | `captioning-ort-types`          |
| `static-embeddings`        | `embeddings-static`             |
| `embedding-presets`        | `embeddings-presets`            |
| `sparse-embedding-presets` | `sparse-embeddings-presets`     |
| `url-config-types`         | `url-ingestion-types`           |

Every other name already follows the rule, names an engine (`tract`, the `ort-*` linking modes), is an aggregate, or
is a build switch that adds no capability (`default`, `tokio-runtime`, `tower-service`, `simd-utf8`, `profiling`).

Features stay non-additive where two engines serve one capability:

* `ocr-paddle-ort` and `ocr-paddle-tract` are not to be enabled together, nor `layout-detection` and `layout-detection-tract`,
  nor `auto-rotate` and `auto-rotate-tract`.
* When `ocr-sceptre-ort` and `ocr-sceptre-tract` are both enabled, Sceptre defaults to ORT if no backend is selected.
  An explicit `backend_options.model.backend = "tract"` still selects Tract.

`ort-models` enables model loading independently of ONNX Runtime linking. Choose `ort-bundled` for the downloaded
prebuilt runtime, `ort-dynamic` for runtime loading, or provide a system runtime through the existing ORT library
settings. Other ORT features that already select a linking mode retain that behavior.

### Consequences

* Good, because related features sort together and the name states the engine.
* Bad, because every build that names a renamed feature breaks once at 2.0.0.
* Bad, because the non-additive features above remain.

### Confirmation

No check enforces the rule yet. The rename is complete when no old name in the table is left in
`crates/xberg/Cargo.toml`; `scripts/ci/check-feature-parity.py` and the lines of
`scripts/ci/rust/feature-matrix.txt` cover the aggregates and feature sets.
