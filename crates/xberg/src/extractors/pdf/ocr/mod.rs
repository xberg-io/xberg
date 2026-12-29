//! OCR functionality for PDF extraction.
//!
//! Handles text quality evaluation, OCR fallback decision logic, and OCR processing.
//!
//! Split into topical submodules: [`scoring`] (native-text/OCR-output quality evaluation and
//! the skip/fallback gate), [`plausibility`] (language/dictionary-plausibility detection for
//! wrong-mapped text layers, issue #1696), [`rendering`] (PDF page rasterization and
//! image-XObject recovery), [`document`] (bbox/geometry transforms and assembling OCR output
//! into page documents, including merging OCR pages back into a natively-extracted document),
//! and [`pipeline`] (the top-level mixed-OCR and per-page pipeline orchestrators). Items used
//! across submodule boundaries are `pub(super)`; items already reachable from outside `ocr`
//! keep their original visibility and are re-exported here so external call sites are
//! unaffected by the split. Unit tests live in `tests.rs`, `recognition_noise_tests.rs`,
//! `numeric_repair_tests.rs`, and `plausibility_tests.rs`, not inline here.

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod cache_policy;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) use cache_policy::resolve_ocr_config;

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod caption_conversion;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "../../../ocr/caption_grid_proof.rs"]
mod caption_grid_proof;
#[cfg(all(
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod column_retry;
#[cfg(all(
    feature = "ocr",
    feature = "layout-detection",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod column_selection;
mod document;
#[cfg(all(feature = "ocr", feature = "quality", not(target_arch = "wasm32")))]
pub(crate) use document::restored_row_budget;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod half_turn;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) use document::join_run_pages;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod markdown;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use markdown::strip_embedded_gfm_tables;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod hidden_layer;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) use hidden_layer::embedded_gap_placement;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use hidden_layer::preview_byte_limit;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) use hidden_layer::{PageAdmission, VisibleRasterProof};
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod layer_token_recovery;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod native_word_coverage;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use native_word_coverage::{
    native_margin_layer_covered, native_margin_row_visibility, native_page_layer_covered, native_regions_covered,
};
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod number_recovery;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
mod orientation_retry;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) use orientation_retry::recognition_retry_eligible;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) mod read_reuse;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use document::{apply_ocr_page_replacements, remap_relationships};
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) use pipeline::extract_mixed_ocr_native_with_probe_reads;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use pipeline::read_rendered_page;
#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod page_permits;
mod pipeline;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) use pipeline::render_mixed_plain_pages;
#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    any(paddle_ocr, all(feature = "ocr", not(target_arch = "wasm32")))
))]
pub(super) use pipeline::uses_default_ocr_pipeline;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(in crate::extractors::pdf) use pipeline::{TIME_LIMIT_UNREAD_PAGE_ERROR, report_native_page_recovery};
mod plausibility;
mod rendering;
mod scoring;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) mod stage_model_inputs;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod symbol_noise_background;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) mod symbol_noise_lines;
#[cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod tall_geometry;
#[cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod tall_source;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod vlm_escalation;
#[cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) use tall_source::try_replace_standalone;
#[cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(super) use tall_source::with_document_region_ocr_budget;

#[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use pipeline::HiddenLayerProbeLayout;
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(super) use pipeline::probe_incomplete_hidden_layers;
#[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use pipeline::{PreparedLayoutInputs, prepare_layout_inputs_for_pages};

#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    feature = "pdf",
    feature = "formula-recognition"
))]
pub(super) use pipeline::MixedFormulaLayout;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) use pipeline::MixedOcrRun;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use plausibility::{PlausibilityScan, scan_text_plausibility};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use scoring::{
    OcrGateOutcome, apply_flagged_pages, evaluate_ocr_skip_gate, evaluate_per_page_ocr, native_layer_is_clean,
};

// ~keep The standalone-image extractor builds the same `PageContent.ocr_confidence` summary
// from its own single OCR run (#1568), so these three leave `ocr` rather than staying
// `pub(super)`. They are pure readers/builders with no PDF dependency of their own.
#[cfg(feature = "ocr")]
pub(crate) use scoring::{mean_text_conf_of, page_ocr_confidence, word_count_of};

// ~keep GH#1789's numeric-token repair has the same "no PDF dependency" shape as the three
// above: `extractors::image`'s standalone OCR route needs it too (the issue's own reproduction
// runs against a bare PNG, not a PDF), gated the same way `page_ocr_confidence` already is
// there (`all(feature = "ocr", feature = "pdf")`, since this module tree only exists under
// `feature = "pdf"`).
#[cfg(feature = "ocr")]
pub(crate) use scoring::{ocr_content_is_repairable_prose, repair_ocr_decimal_comma_tokens, repair_ocr_numeric_tokens};

// ~keep The standalone-image PaddleOCR fallback judges its candidate with the same text-quality
// score a PDF pipeline stage must clear.
#[cfg(any(
    all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")),
    all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32"))
))]
#[allow(unused_imports)]
pub(crate) use scoring::compute_quality_score;
#[cfg(all(test, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
#[allow(unused_imports)]
pub(crate) use scoring::is_ocr_recognition_noise;

// ~keep These three are reachable only from `extractors::pdf`'s own `#[cfg(test)]` unit tests,
// so a non-test build of this crate never exercises the re-export itself (the underlying items
// are not dead code -- `scoring` uses `NativeTextStats` and `evaluate_native_text_for_ocr`
// internally too, and `OcrFallbackDecision` is `pub`). `#[allow(unused_imports)]` documents that
// on purpose rather than leaving an unexplained warning suppression.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[allow(unused_imports)]
pub(crate) use scoring::{NativeTextStats, OcrFallbackDecision, evaluate_native_text_for_ocr};

// ~keep Consumed only by `extractors::pdf::layout_runner`'s own tests, which additionally
// require `feature = "layout-detection"`; a `test, ocr, pdf` build without it compiles this
// re-export with no reader. `#[allow(unused_imports)]` documents that on purpose.
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
#[allow(unused_imports)]
pub(crate) use rendering::render_selected_pages_for_ocr;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use document::{
    band_layers, boundaries_after_replacements, clean_native_page_layers, merge_ocr_pages_into_internal_document,
    merge_page_segmentation_modes, merge_source_strip_frames, merge_structured_ocr_pages_into_internal_document,
    valid_page_boundary,
};

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(in crate::extractors::pdf) use document::native_preservation_is_automatic;

#[cfg(all(paddle_ocr, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(crate) use pipeline::extract_full_document_ocr_pipeline_per_page;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
#[allow(unused_imports)]
pub(crate) use pipeline::extract_mixed_ocr_native_with_single_block_pages;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(crate) use pipeline::{
    NativeKeptPages, extract_mixed_ocr_native_with_band_pages, extract_mixed_ocr_native_with_layout_pages,
    failed_run_page_failures, layers_without_refused, route_level_ocr_page_failures,
};
// ~keep Must match the definition's own gate in `pipeline.rs`; `#[cfg(test)]` alone left
// this import unresolved on every leg without an OCR feature (GH#1951). The definition is
// dead on an `ocr-pipeline`-only test leg, so the re-export is unused there.
#[cfg(all(
    paddle_ocr,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
pub(crate) use pipeline::accepted_single_page_first_pass;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
#[allow(unused_imports)]
pub(crate) use pipeline::extract_with_ocr;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use pipeline::{
    OcrRunResult, PageOcrHints, apply_numeric_repair_to_whole_document_ocr,
    extract_with_ocr_with_page_hints_and_evidence, numeric_repair_enabled, run_ocr_pipeline,
};

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use pipeline::estimate_png_encode_page_peak_bytes;
#[cfg(feature = "ocr")]
pub(crate) use vlm_escalation::for_frame;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) use vlm_escalation::with_document_vlm_escalation_budget;
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(crate) use vlm_escalation::{region_budget, region_refusal_warning};

#[cfg(all(test, feature = "ocr"))]
mod cache_policy_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf", feature = "tokio-runtime"))]
mod call_budget_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
mod failed_page_record_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod ligature_space_tests;
#[cfg(all(test, feature = "ocr"))]
mod lost_glyph_route_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod numeric_repair_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
mod page_failure_cause_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod photo_layer_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod plausibility_tests;
#[cfg(all(test, feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod proven_read_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod recognition_noise_tests;
#[cfg(all(test, feature = "ocr", feature = "tokio-runtime"))]
mod security_limits_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
mod vlm_escalation_route_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod vlm_escalation_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
fn run_on_ocr_test_stack<F: std::future::Future<Output = ()>>(
    stack_bytes: usize,
    test: impl FnOnce() -> F + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(stack_bytes)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build OCR test runtime")
                .block_on(test())
        })
        .expect("spawn OCR test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[cfg(all(test, feature = "ocr"))]
mod tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(crate) use tests::tests::build_minimal_two_page_pdf_with_sizes;

#[cfg(all(test, feature = "tokio-runtime", any(feature = "ocr", feature = "ocr-pipeline")))]
mod raw_transcript_tests;

#[cfg(all(test, feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod combined_rotation_tests;

#[cfg(all(test, feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
mod reopen_password_tests;

#[cfg(all(test, feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
mod batch_metadata_tests;

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
#[allow(unused_imports)]
pub(crate) use pipeline::extract_with_ocr_with_page_hints;
