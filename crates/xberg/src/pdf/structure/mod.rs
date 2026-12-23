//! PDF-to-structure renderer using segment-level font analysis.
//!
//! Converts PDF documents into structured `InternalDocument` by analyzing xberg_native_pdf
//! text segments to reconstruct headings, paragraphs, inline formatting, and list items.

pub(crate) mod adapters;
mod assembly;
mod classify;
pub(crate) mod constants;
mod display_math;
pub(crate) mod geometry;
pub(crate) mod layout_classify;
pub(crate) mod layout_debug;
pub(crate) mod lines;
mod list_marker;
mod math_inline;
pub(crate) mod page_number;
mod paragraphs;
pub(crate) mod pipeline;
mod references;
pub(crate) mod regions;
pub(crate) mod table_grid;
mod text_repair;
pub(crate) mod types;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use assembly::assemble_single_page_document;
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(crate) use assembly::{LineInTables, lines_held_by_tables, printed_words_held, rect_is_covered_by_box};
#[allow(unused_imports)]
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use assembly::{assemble_internal_document, assemble_internal_document_ref};
pub(crate) use classify::is_math_operator;
pub(crate) use list_marker::is_bullet_glyph;
pub(crate) use paragraphs::text_ends_sentence;
pub(crate) use pipeline::SegmentStructureConfig;
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(crate) use pipeline::deduplicate_overlapping_tables_by;
#[cfg(any(test, feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use pipeline::extract_document_structure_from_segments;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use text_repair::ligature_letters;
