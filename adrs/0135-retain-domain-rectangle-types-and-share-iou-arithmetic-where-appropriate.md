---
status: proposed
date: 2026-12-27
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Retain domain rectangle types and share IoU arithmetic where appropriate

## Context and Problem Statement

The PDF, layout, rendering and diagram pipelines use several rectangle types. The #5073 audit
proposes converting them to `xberg_native_pdf::geometry::Rect` and sharing intersection-over-union
(IoU) arithmetic. The existing types carry different coordinate conventions and have different
feature and public API boundaries. A single rectangle representation would leave those distinctions
implicit unless callers also converted their coordinate frames.

## Considered Options

* Convert all rectangles to the native PDF rectangle and use a single IoU implementation.
* Retain domain rectangle types, share arithmetic where the inputs have the same meaning, and
  convert coordinates explicitly at domain boundaries.

## Decision Outcome

Chosen option: "Retain domain rectangle types and share arithmetic where the inputs have the same
meaning", because rectangle coordinates alone do not identify their units or origin.

* `crates/xberg/src/pdf/structure/geometry.rs` orders the vertical endpoints as `y_min <= y_max` and supports
  either top-down or bottom-up coordinates. Callers must compare rectangles in the same frame.
* `crates/xberg-native-pdf/src/geometry/mod.rs` defines a document-space rectangle using
  top-left x/y and width/height. Its crate is an optional dependency enabled by
  `pdf-native` in `crates/xberg/Cargo.toml`. Layout and SVG code can be built without it.
* `crates/xberg/src/layout/types.rs` describes original-image pixel corners, while
  `crates/xberg/src/layout/models/tatr.rs` describes crop-pixel corners. Converting between
  these frames requires the crop offset. `crates/xberg/src/extraction/diagram/mod.rs` uses
  canvas coordinates, and `crates/xberg/src/rendering/pdf/layout.rs` stores drawing
  positions and dimensions.
* Public `types::BoundingBox` stores f64 corners in the producer's coordinate frame. Paired
  GLM OCR formula boxes, for example, put top-left image coordinates directly into `y0`
  and `y1`. Preserve the existing public forms of `BoundingBox`, `HierarchicalBoundingBox`
  and `OcrTableBoundingBox`.
* With `layout-types` enabled, use `layout::types::iou_from_areas` for intersection and
  rectangle areas in the same frame. It handles an empty union and supports f32 and f64.
  Consumers that build without `layout-types` need an overlap helper available in their
  own feature set. The mask-based
  `iou_at_least` in `ocr/caption_grid_paint.rs` compares occupied pixel sets with an integer
  percentage threshold. It measures overlap of ink masks, which can differ from overlap of
  their enclosing rectangles.
* `pdf/table_reconstruct.rs` names its synthetic native-word confidence
  `NATIVE_WORD_CONFIDENCE`. Keep that value unchanged in geometry work.

### Consequences

* Good, because coordinate transformations remain explicit and features without the native PDF
  dependency can retain their own geometry.
* Good, because shared area arithmetic can be used without changing public bounding-box shapes.
* Bad, because domain adapters and some rectangle operations remain. Future conversions need
  coverage for units, origin, offsets and degenerate bounds.

### Confirmation

`crates/xberg/src/layout/types.rs` contains `overlapping_boxes_share_a_seventh_of_their_union`
and `an_empty_union_is_no_overlap` for rectangle IoU and empty unions.
`crates/xberg/src/ocr/caption_grid_paint.rs` computes mask intersection and union from pixel
counts. ADR-0035 documents the PDF page and OCR raster frames and the MediaBox conversions
that must remain distinct. The #5073 verification command is
`cargo test -p xberg --features pdf,layout-detection --lib pdf::structure`.
