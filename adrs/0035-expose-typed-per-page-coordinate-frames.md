---
status: accepted
date: 2026-12-20
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Expose typed per-page coordinate frames

## Context and Problem Statement

Per-page coordinate frames for PDF MediaBoxes and OCR processed rasters exist only as JSON
records in `Metadata::additional`, so typed Rust and generated-binding callers must parse
`serde_json::Value` to know which coordinate space a page's tables, hierarchy blocks, OCR
elements or vector geometry use. Table bounding boxes from OCR/raster routes also need to use
the same PDF page frame as native geometry, including a non-zero or negative MediaBox origin.

## Decision Drivers

* Typed, discoverable per-page geometry metadata in Rust and every generated binding.
* 1.x JSON shapes stay readable and 1.x consumers keep reading the additional keys through 2.0.
* Table boxes report one page frame regardless of the extraction route.
* The API stays minimal and preserves the distinction between the PDF page frame and OCR
  element raster-pixel frames.

## Considered Options

* Add two typed result-level arrays, `ocr_page_coordinate_frames` and
  `pdf_page_coordinate_frames`, dual-written to the existing additional keys, and convert OCR
  table boxes into the PDF page frame.
* Add a single optional frame field to `PageContent` or `PageInfo`.
* Keep only the JSON records in `Metadata::additional` and document their shape.

## Decision Outcome

Chosen option: "Add two typed result-level arrays", because it mirrors the existing keys
one-for-one, keeps frames available even when `pages` extraction is not requested, and avoids
ambiguity on an OCR'd PDF page where OCR element geometry (raster pixels) and page geometry
(PDF points) use different frames.

`OcrPageCoordinateFrame` and `PdfPageCoordinateFrame` become public typed records with
`CoordinateUnit`/`CoordinateOrigin` enums and the same JSON shapes as the 1.x additional
records. Both fields are `Option<Vec<...>>` with serde defaults; derivation backfills them from
legacy additional keys and always dual-writes the additional keys. PDF frames cover every page
with a usable MediaBox and valid or absent `/Rotate`. `Table::bounding_box` always uses the page
frame: raw PDF points bottom-left on PDF pages (applying MediaBox origin and y-flip for
OCR/raster routes) and processed-raster pixels top-left on standalone images.

### Consequences

* Good, because typed callers never parse JSON and 1.x readers keep the additional keys.
* Good, because OCR table boxes align with native tables and page geometry on non-origin
  MediaBoxes.
* Bad, because generated bindings need regeneration and `ExtractedDocument` gains two fields
  that Rust exhaustive struct literals must name or cover with `..Default::default()`.
* Bad, because OCR document element boxes in a mixed-route page with a non-origin MediaBox are
  not yet shifted by the MediaBox origin; only table boxes, formulas and frame records are.

### Confirmation

Unit tests pin the legacy JSON shapes, dual-write/backfill through derivation, PDF frame
extraction for non-origin MediaBoxes, rotations, CropBox and malformed `/Rotate`, OCR frame
ordering and acceptance, and table/recognized-table boxes converted into an offset MediaBox
frame.
