//! Unit tests for [`super`].
//!
//! Split out of `extractors/text.rs` for file size: the parent was 16,288 lines
//! (673 KiB), over the repository's 500 KiB file-safety limit. A child module sees
//! the parent's private items exactly as the inline module did. ~keep

mod advance_and_monospace;
mod artifact_and_dedup;
mod color_fallbacks_and_state;
mod color_spaces;
mod columns_and_ordering;
mod config_and_merging;
mod extraction_and_rotation;
pub(super) use extraction_and_rotation::create_test_font;
mod font_name_sharing;
mod ink_extent;
mod leading_offset;
mod letter_spacing;
mod ligature_decode;
mod ligature_glyph;
mod ocr_layer_rows;
mod ocr_layer_words;
mod pen_continuation;
mod primary_lead_classification;
mod primary_page_text;
mod primary_tracked_gaps;
mod redraw;
mod run_continuation_bounds;
mod script_gap_merge;
mod small_caps_fold;
mod space_span_weight;
mod stretched_text;
mod style_marks;
mod style_redraw;
mod tc_word_gaps;
mod tj_array_scans;
mod tracking_word_gaps;
mod turned_runs;
mod turned_text_matrix_extents;
pub(in crate::extractors::text) mod utf8_cmap_advance;
mod walked_stack;
