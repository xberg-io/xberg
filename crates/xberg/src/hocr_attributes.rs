//! hOCR element attribute keys shared across feature domains.
//!
//! These keys are written by the hOCR parser under `feature = "ocr"`, but read by
//! consumers that also compile for `ocr-wasm` and `ocr-pipeline` without `ocr`.
//! They live here, ungated, so those builds share the same literals instead of
//! duplicating them or importing the gated parser.

// Neither key is used by every feature combination (neither `ocr` nor the retry
// consumers may be enabled), so an unreferenced constant here is expected
// rather than dead. ~keep
#![allow(dead_code)]

/// Attribute key holding one average word font size (points) per physical
/// text line, comma-separated in the same order as the `\n`-separated lines
/// of the element's `text`. A line with no word reporting `x_fsize` is
/// rendered as an empty field so field position still lines up with `text`.
/// Lets a downstream consumer compute a line-level (not just paragraph-mean)
/// font size without carrying every word's bounding box.
pub(crate) const HOCR_LINE_FONT_SIZES_ATTRIBUTE: &str = "line_font_sizes";

/// Attribute key holding one line x-height (pixels, from `x_size`) per
/// physical text line, comma-separated in the same order as the
/// `\n`-separated lines of the element's `text`, with the same empty-field
/// alignment rule as [`HOCR_LINE_FONT_SIZES_ATTRIBUTE`].
pub(crate) const HOCR_LINE_X_HEIGHTS_ATTRIBUTE: &str = "line_x_heights";
