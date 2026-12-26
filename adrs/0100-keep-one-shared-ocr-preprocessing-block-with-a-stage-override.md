---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep one shared OCR preprocessing block with a stage override

## Context and Problem Statement

Image preprocessing sat under `tesseract_config`, although other backends read it too. The OCR language, the
result cache switch and page rotation each had a second setting inside the same block. Where does each live?

## Considered Options

* Keep preprocessing under `tesseract_config`
* One preprocessing block per backend
* One block on `OcrConfig`, with a per-stage override

## Decision Outcome

Chosen option: "One block on `OcrConfig`, with a per-stage override", because it is read by more than one backend
and then has one place.

* `ocr.preprocessing` is the shared block; `OcrPipelineStage.preprocessing` replaces it for one stage.
* The 1.x `tesseract_config.preprocessing` block is still read from files, JSON and override patches when the new
  key is absent. A 1.x `preprocessing.auto_rotate: true` sets `ocr.auto_rotate` when that is unset; on a Tesseract
  pipeline stage it is an error, because a stage has no rotation setting.
* Page rotation is `ocr.auto_rotate` only, the language is `ocr.language` or a stage's `language` only, and the
  cache switches are `ExtractionConfig.use_cache` and a backend's `use_cache` option only.

### Consequences

* Good, because each setting exists once.
* Bad, because the binding types lose fields.
* Bad, because `tesseract_config.language` and `tesseract_config.use_cache` are no longer accepted.

### Confirmation

* The legacy-load tests in `crates/xberg/src/core/config/ocr.rs` and `crates/xberg/src/core/config/merge.rs`.
* `rg effective_tesseract_language crates/xberg/src` finds nothing.
