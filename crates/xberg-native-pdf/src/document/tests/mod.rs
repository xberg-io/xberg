//! Unit tests for [`super::super`].
//!
//! Split out of `document.rs` purely for file size: the parent was 28,713 lines
//! (1.2 MiB) and tripped the repository's 500 KiB file-safety limit. A child
//! module sees the parent's private items exactly as an inline `mod tests` did.
//! Further split into per-topic submodules here for the same reason: the flat
//! `tests.rs` grew to 8,362 lines and tripped `file-too-long`/`function-too-long`.
//! Shared fixtures and helpers used by more than one topic live in `common`. ~keep

pub(super) mod common;
pub(super) mod pdf_fixtures;

mod accent_composition;
mod annotations;
mod catalog;
mod columns;
mod comment_boundaries;
mod compressed_contents;
mod core;
mod escaped_placed_forms;
mod escaped_placed_page;
mod extract_api;
mod fonts;
mod form_bbox_clip;
mod form_budget;
mod form_cache_depth;
mod form_cache_nonpainting;
mod form_cache_page_context;
mod form_cache_pen_continuation;
mod form_font_scope;
mod form_image_cache;
mod form_state_isolation;
mod image_walk_budget;
mod images;
mod invisible_text;
mod key_value_rows;
mod object_end;
mod objects;
mod open;
mod page_pass_reuse;
mod page_tree_count;
mod page_tree_lookups;
mod page_tree_recovery;
mod pages;
mod paths;
mod placed_form_copies;
mod placed_form_size;
mod placed_form_verdicts;
mod placed_forms;
mod placed_visibility;
mod raw_span_cache;
mod reader_copies;
mod reading_order;
mod redaction;
mod revision_recovery;
mod sideways_order;
mod span_cache_actual_text;
mod span_postprocess;
mod spans_text;
mod spans_text_rtl;
mod stream_length;
mod table_mcid_ownership;
mod tables;
mod tex_operator_overlays;
mod text_assembly;
mod text_walk;
mod tracked_spacing;
mod tracked_spacing_carry;
mod vertical_cjk_selection;
