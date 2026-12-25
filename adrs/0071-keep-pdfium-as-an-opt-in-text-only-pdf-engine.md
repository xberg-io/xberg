---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0002"]
---

# Keep Pdfium as an opt-in, text-only PDF engine

## Context and Problem Statement

ADR-0002 makes the pure-Rust engine the default and keeps Pdfium selectable through `PdfConfig.backend`, without
recording why. The engine returns page text and Info-dictionary metadata only, and the published `pdfium-render`
crate replaces the vendored fork. Does the backend stay in 2.0?

## Considered Options

* Keep it as a documented text-only engine
* Remove the variant, the `pdf-pdfium` feature and the engine

## Decision Outcome

Chosen option: "Keep it as a documented text-only engine", because a caller can then read a file with a second
engine where the native engine reads it badly.

* No feature parity with the native engine is promised.
* The engine adds a `processing_warnings` entry for forced OCR, image extraction, layout, tables, annotations, form
  fields, hierarchy, reading order, vector geometry, plan regions, document structure, a non-plain output format and
  the content filter switches, and for pages without a text layer unless OCR is disabled.
* Other settings it does not apply, such as an OCR section that does not force OCR, captioning, QR codes, image
  classification and `images.include_page_rasters`, add no entry.
* Selecting it in a build without the engine is a validation error, never a fall back to the native engine.

### Consequences

* Good, because a caller has a second text extraction of a problem file without leaving the library.
* Bad, because a second code path and an optional run-time library, `libpdfium`, supplied by the caller, have to be
  supported.
* Bad, because builds without the engine reject the selection.

### Confirmation

* The module documentation of `crates/xberg/src/extractors/pdf/pdfium_engine.rs`.
* The tests in `crates/xberg/src/extractors/pdf/pdfium_engine/warnings.rs`.
* The Pdfium section of `docs-site/src/content/docs/getting-started/installation.mdx`.
