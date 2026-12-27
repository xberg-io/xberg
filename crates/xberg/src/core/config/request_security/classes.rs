//! The class of every setting a REST or MCP caller can send.
//!
//! Keys are JSON pointers into an `ExtractionConfig` or `FileExtractionConfig`; `*` stands for an
//! array index. A new config field needs a row here: `class_tests` fails until it has one. When in
//! doubt, the class is [`FieldClass::OperatorOwned`].

use std::sync::LazyLock;

use FieldClass::{CallerAllowed, FixedWhenConfigured, LlmGated, OperatorOwned, TightenOnly};

use super::{FORBIDDEN_LLM_FIELDS, LLM_LOCATIONS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldClass {
    /// The caller may set it to any valid value.
    CallerAllowed,
    /// Only the server's config may set it; a non-null caller value is refused.
    OperatorOwned,
    /// Part of an LLM stage, which a remote caller may change only with the operator's opt-in.
    LlmGated,
    /// The caller may only make it stricter than the operator's value.
    TightenOnly,
    /// A request may set it while the server's config has no `redaction`, and may otherwise
    /// only restate the server's value. A per-input override may only restate the `redaction`
    /// its request runs with, whether the server or the request set it, and may set it when
    /// neither did. `postprocessor` settings that would keep that redaction from running are
    /// replaced with the request's.
    FixedWhenConfigured,
}

/// The OCR engine selections: the `ocr` section and each pipeline stage.
const OCR_ENGINES: &[&str] = &["/ocr", "/ocr/pipeline/stages/*"];

/// The LLM config of a pipeline stage, which has no fixed [`LLM_LOCATIONS`] pointer.
pub(super) const STAGE_LLM_LOCATION: &str = "/ocr/pipeline/stages/*/vlm_config";

/// Objects with caller-chosen keys, or owned by a dependency, that are classified as one value.
/// An [`FieldClass::OperatorOwned`] row is one value too, whatever it holds, and needs no entry.
#[cfg(test)]
pub(super) const OPEN_SUBTREES: &[&str] = &[
    "/structured_extraction/schema",
    "/ocr/backend_options",
    "/ocr/pipeline/stages/*/backend_options",
    #[cfg(feature = "url-ingestion-types")]
    "/url/crawl/custom_headers",
    // A tagged credential for the target site, defined by the crawler. ~keep
    #[cfg(feature = "url-ingestion-types")]
    "/url/crawl/auth",
];

/// Operator-owned settings that a caller may restate: `check_caller_tessdata_model` compares them
/// with the operator's config instead of refusing every value.
pub(super) const CHECKED_AGAINST_OPERATOR: &[&str] = &["/tessdata_model", "/ocr/tessdata_model"];

/// Refused keys of an OCR engine selection that are not config struct fields, relative to it.
/// `backend_options` is parsed by the backend, which accepts the dashed aliases too (candle OCR)
/// and a nested `model` section (Sceptre). The device and accelerator keys select hardware, as
/// `acceleration` does.
pub(super) const EXTRA_REJECTED: &[&str] = &[
    "/tesseract_config/tessdata_path",
    "/backend_options/cache_dir",
    "/backend_options/cache-dir",
    "/backend_options/model_path",
    "/backend_options/model-path",
    "/backend_options/model_id",
    "/backend_options/model-id",
    "/backend_options/hf_revision",
    "/backend_options/hf-revision",
    "/backend_options/revision",
    "/backend_options/security_limits",
    "/backend_options/device",
    "/backend_options/model/detector_path",
    "/backend_options/model/recognizer_path",
    "/backend_options/model/cache_dir",
    "/backend_options/model/registry_owner",
    "/backend_options/model/accelerator",
];

/// Fields of an LLM config besides [`FORBIDDEN_LLM_FIELDS`], relative to it.
const LLM_FIELDS: &[(&str, FieldClass)] = &[
    ("/cache", OperatorOwned),
    ("/budget", OperatorOwned),
    ("/rate_limit", OperatorOwned),
    ("/tracing", OperatorOwned),
    ("/cost_tracking", OperatorOwned),
    ("/cooldown_secs", OperatorOwned),
    ("/health_check_secs", OperatorOwned),
    ("/model", LlmGated),
    ("/timeout_secs", LlmGated),
    ("/max_retries", LlmGated),
    ("/temperature", LlmGated),
    ("/max_tokens", LlmGated),
    ("/top_p", LlmGated),
    ("/stop", LlmGated),
    ("/seed", LlmGated),
    ("/presence_penalty", LlmGated),
    ("/frequency_penalty", LlmGated),
    ("/reasoning_effort", LlmGated),
    ("/extra_body", LlmGated),
    ("/max_concurrency", LlmGated),
    ("/max_response_bytes", LlmGated),
];

/// Fields of an OCR engine selection, relative to it.
const OCR_ENGINE_FIELDS: &[(&str, FieldClass)] = &[
    ("/backend", CallerAllowed),
    ("/language", CallerAllowed),
    ("/backend_options", CallerAllowed),
    ("/tesseract_config/psm", CallerAllowed),
    ("/tesseract_config/output_format", CallerAllowed),
    ("/tesseract_config/oem", CallerAllowed),
    ("/tesseract_config/min_confidence", CallerAllowed),
    ("/tesseract_config/enable_table_detection", CallerAllowed),
    ("/tesseract_config/table_min_confidence", CallerAllowed),
    ("/tesseract_config/table_column_threshold", CallerAllowed),
    ("/tesseract_config/table_row_threshold_ratio", CallerAllowed),
    ("/tesseract_config/classify_use_pre_adapted_templates", CallerAllowed),
    ("/tesseract_config/language_model_ngram_on", CallerAllowed),
    ("/tesseract_config/tessedit_dont_blkrej_good_wds", CallerAllowed),
    ("/tesseract_config/tessedit_dont_rowrej_good_wds", CallerAllowed),
    ("/tesseract_config/tessedit_enable_dict_correction", CallerAllowed),
    ("/tesseract_config/tessedit_char_whitelist", CallerAllowed),
    ("/tesseract_config/tessedit_char_blacklist", CallerAllowed),
    ("/tesseract_config/tessedit_use_primary_params_model", CallerAllowed),
    ("/tesseract_config/textord_space_size_is_variable", CallerAllowed),
    ("/tesseract_config/thresholding_method", CallerAllowed),
    ("/preprocessing/target_dpi", CallerAllowed),
    ("/preprocessing/deskew", CallerAllowed),
    ("/preprocessing/denoise", CallerAllowed),
    ("/preprocessing/contrast_enhance", CallerAllowed),
    ("/preprocessing/binarization_method", CallerAllowed),
    ("/preprocessing/invert_colors", CallerAllowed),
    ("/preprocessing/normalize_shaded_rows", CallerAllowed),
    ("/preprocessing/skip_upscale", CallerAllowed),
    ("/paddle_ocr_settings/cache_dir", OperatorOwned),
    ("/paddle_ocr_settings/language", CallerAllowed),
    ("/paddle_ocr_settings/use_angle_cls", CallerAllowed),
    ("/paddle_ocr_settings/enable_table_detection", CallerAllowed),
    ("/paddle_ocr_settings/det_db_thresh", CallerAllowed),
    ("/paddle_ocr_settings/det_db_box_thresh", CallerAllowed),
    ("/paddle_ocr_settings/det_db_unclip_ratio", CallerAllowed),
    ("/paddle_ocr_settings/det_limit_side_len", CallerAllowed),
    ("/paddle_ocr_settings/rec_batch_num", CallerAllowed),
    ("/paddle_ocr_settings/padding", CallerAllowed),
    ("/paddle_ocr_settings/drop_score", CallerAllowed),
    ("/paddle_ocr_settings/model_tier", CallerAllowed),
    ("/paddle_ocr_settings/model_version", CallerAllowed),
    ("/paddle_ocr_settings/inference_backend", CallerAllowed),
];

const FIELDS: &[(&str, FieldClass)] = &[
    ("/mime_detection_policy", CallerAllowed),
    ("/use_cache", CallerAllowed),
    ("/enable_quality_processing", CallerAllowed),
    ("/ocr_mode/mode", CallerAllowed),
    ("/ocr_mode/min_confidence", CallerAllowed),
    ("/ocr_mode/pages", CallerAllowed),
    ("/ocr_switches/force_ocr", CallerAllowed),
    ("/ocr_switches/force_ocr_pages", CallerAllowed),
    ("/ocr_switches/disable_ocr", CallerAllowed),
    ("/ocr_switches/ocr_strategy/mode", CallerAllowed),
    ("/ocr_switches/ocr_strategy/min_confidence", CallerAllowed),
    ("/force_ocr", CallerAllowed),
    ("/force_ocr_pages", CallerAllowed),
    ("/disable_ocr", CallerAllowed),
    ("/ocr_strategy/mode", CallerAllowed),
    ("/ocr_strategy/min_confidence", CallerAllowed),
    ("/ocr_near_empty_fallback", CallerAllowed),
    ("/ocr_scanned_page_quality_gate", CallerAllowed),
    ("/ocr_embedded_images", CallerAllowed),
    ("/tessdata_model", OperatorOwned),
    ("/ocr/enabled", CallerAllowed),
    ("/ocr/output_format", CallerAllowed),
    ("/ocr/auto_rotate", CallerAllowed),
    ("/ocr/vlm_escalation_max_pages", CallerAllowed),
    ("/ocr/vlm_prompt", CallerAllowed),
    ("/ocr/numeric_repair", CallerAllowed),
    ("/ocr/image_paddle_fallback", CallerAllowed),
    ("/ocr/element_config/include_elements", CallerAllowed),
    ("/ocr/element_config/min_level", CallerAllowed),
    ("/ocr/element_config/min_confidence", CallerAllowed),
    ("/ocr/element_config/build_hierarchy", CallerAllowed),
    ("/ocr/vlm_fallback/mode", CallerAllowed),
    ("/ocr/vlm_fallback/quality_threshold", CallerAllowed),
    ("/ocr/tessdata_path", OperatorOwned),
    ("/ocr/tessdata_model", OperatorOwned),
    ("/ocr/quality_thresholds/min_total_non_whitespace", CallerAllowed),
    ("/ocr/quality_thresholds/min_non_whitespace_per_page", CallerAllowed),
    ("/ocr/quality_thresholds/min_meaningful_word_len", CallerAllowed),
    ("/ocr/quality_thresholds/min_meaningful_words", CallerAllowed),
    ("/ocr/quality_thresholds/min_alnum_ratio", CallerAllowed),
    ("/ocr/quality_thresholds/min_garbage_chars", CallerAllowed),
    ("/ocr/quality_thresholds/max_fragmented_word_ratio", CallerAllowed),
    ("/ocr/quality_thresholds/critical_fragmented_word_ratio", CallerAllowed),
    (
        "/ocr/quality_thresholds/max_ocr_output_fragmented_word_ratio",
        CallerAllowed,
    ),
    ("/ocr/quality_thresholds/min_ocr_mean_confidence", CallerAllowed),
    ("/ocr/quality_thresholds/min_words_for_ocr_output_check", CallerAllowed),
    (
        "/ocr/quality_thresholds/max_ocr_output_dict_invalid_word_ratio",
        CallerAllowed,
    ),
    ("/ocr/quality_thresholds/discard_suspected_ocr_noise", CallerAllowed),
    ("/ocr/quality_thresholds/prune_symbol_noise_lines", CallerAllowed),
    ("/ocr/quality_thresholds/min_avg_word_length", CallerAllowed),
    ("/ocr/quality_thresholds/min_words_for_avg_length_check", CallerAllowed),
    ("/ocr/quality_thresholds/min_consecutive_repeat_ratio", CallerAllowed),
    ("/ocr/quality_thresholds/min_words_for_repeat_check", CallerAllowed),
    ("/ocr/quality_thresholds/substantive_min_chars", CallerAllowed),
    ("/ocr/quality_thresholds/non_text_min_chars", CallerAllowed),
    ("/ocr/quality_thresholds/alnum_ws_ratio_threshold", CallerAllowed),
    ("/ocr/quality_thresholds/pipeline_min_quality", CallerAllowed),
    ("/ocr/quality_thresholds/min_undecodable_ratio", CallerAllowed),
    ("/ocr/quality_thresholds/enable_provenance_ocr_routing", CallerAllowed),
    ("/ocr/quality_thresholds/min_provenance_fallback_ratio", CallerAllowed),
    ("/ocr/quality_thresholds/enable_plausibility_ocr_routing", CallerAllowed),
    (
        "/ocr/quality_thresholds/min_reliable_language_chunk_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_total_non_whitespace",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_non_whitespace_per_page",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_meaningful_word_len",
        CallerAllowed,
    ),
    ("/ocr/pipeline/quality_thresholds/min_meaningful_words", CallerAllowed),
    ("/ocr/pipeline/quality_thresholds/min_alnum_ratio", CallerAllowed),
    ("/ocr/pipeline/quality_thresholds/min_garbage_chars", CallerAllowed),
    (
        "/ocr/pipeline/quality_thresholds/max_fragmented_word_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/critical_fragmented_word_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/max_ocr_output_fragmented_word_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_ocr_mean_confidence",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_words_for_ocr_output_check",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/max_ocr_output_dict_invalid_word_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/discard_suspected_ocr_noise",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/prune_symbol_noise_lines",
        CallerAllowed,
    ),
    ("/ocr/pipeline/quality_thresholds/min_avg_word_length", CallerAllowed),
    (
        "/ocr/pipeline/quality_thresholds/min_words_for_avg_length_check",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_consecutive_repeat_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_words_for_repeat_check",
        CallerAllowed,
    ),
    ("/ocr/pipeline/quality_thresholds/substantive_min_chars", CallerAllowed),
    ("/ocr/pipeline/quality_thresholds/non_text_min_chars", CallerAllowed),
    (
        "/ocr/pipeline/quality_thresholds/alnum_ws_ratio_threshold",
        CallerAllowed,
    ),
    ("/ocr/pipeline/quality_thresholds/pipeline_min_quality", CallerAllowed),
    ("/ocr/pipeline/quality_thresholds/min_undecodable_ratio", CallerAllowed),
    (
        "/ocr/pipeline/quality_thresholds/enable_provenance_ocr_routing",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_provenance_fallback_ratio",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/enable_plausibility_ocr_routing",
        CallerAllowed,
    ),
    (
        "/ocr/pipeline/quality_thresholds/min_reliable_language_chunk_ratio",
        CallerAllowed,
    ),
    ("/ocr/pipeline/stages/*/priority", CallerAllowed),
    ("/chunking/max_size", CallerAllowed),
    ("/chunking/overlap", CallerAllowed),
    ("/chunking/trim", CallerAllowed),
    ("/chunking/chunker_type", CallerAllowed),
    ("/chunking/preset", CallerAllowed),
    ("/chunking/topic_threshold", CallerAllowed),
    ("/chunking/table_chunking", CallerAllowed),
    ("/chunking/sizing/type", CallerAllowed),
    #[cfg(feature = "chunking-tokenizers")]
    ("/chunking/sizing/model", OperatorOwned),
    #[cfg(feature = "chunking-tokenizers")]
    ("/chunking/sizing/cache_dir", OperatorOwned),
    ("/chunking/embedding/normalize", CallerAllowed),
    ("/chunking/embedding/batch_size", CallerAllowed),
    ("/chunking/embedding/show_download_progress", CallerAllowed),
    ("/chunking/embedding/max_sequence_length", CallerAllowed),
    ("/chunking/embedding/dimensions", CallerAllowed),
    ("/chunking/embedding/model/type", CallerAllowed),
    ("/chunking/embedding/model/name", CallerAllowed),
    ("/chunking/embedding/cache_dir", OperatorOwned),
    ("/chunking/embedding/model/model_id", OperatorOwned),
    ("/chunking/embedding/model/model_file", OperatorOwned),
    ("/chunking/embedding/model/revision", OperatorOwned),
    ("/chunking/embedding/model/pooling", OperatorOwned),
    ("/chunking/embedding/model/additional_files", OperatorOwned),
    ("/chunking/embedding/model/dimensions", OperatorOwned),
    ("/chunking/embedding/acceleration/provider", OperatorOwned),
    ("/chunking/embedding/acceleration/device_id", OperatorOwned),
    ("/chunking/embedding/embed_timeout_secs", TightenOnly),
    ("/chunking/sparse_embedding/batch_size", CallerAllowed),
    ("/chunking/sparse_embedding/max_length", CallerAllowed),
    ("/chunking/sparse_embedding/show_download_progress", CallerAllowed),
    ("/chunking/sparse_embedding/model/type", CallerAllowed),
    ("/chunking/sparse_embedding/model/name", CallerAllowed),
    ("/chunking/sparse_embedding/model/max_length", CallerAllowed),
    ("/chunking/sparse_embedding/cache_dir", OperatorOwned),
    ("/chunking/sparse_embedding/model/model_id", OperatorOwned),
    ("/chunking/sparse_embedding/model/model_file", OperatorOwned),
    ("/chunking/sparse_embedding/model/additional_files", OperatorOwned),
    ("/chunking/sparse_embedding/model/revision", OperatorOwned),
    ("/chunking/sparse_embedding/acceleration/provider", OperatorOwned),
    ("/chunking/sparse_embedding/acceleration/device_id", OperatorOwned),
    ("/chunking/sparse_embedding/embed_timeout_secs", TightenOnly),
    ("/chunking/late_interaction/batch_size", CallerAllowed),
    ("/chunking/late_interaction/max_length", CallerAllowed),
    ("/chunking/late_interaction/show_download_progress", CallerAllowed),
    ("/chunking/late_interaction/model/type", CallerAllowed),
    ("/chunking/late_interaction/model/name", CallerAllowed),
    ("/chunking/late_interaction/model/max_length", CallerAllowed),
    ("/chunking/late_interaction/query_max_length", CallerAllowed),
    ("/chunking/late_interaction/cache_dir", OperatorOwned),
    ("/chunking/late_interaction/model/model_id", OperatorOwned),
    ("/chunking/late_interaction/model/model_file", OperatorOwned),
    ("/chunking/late_interaction/model/additional_files", OperatorOwned),
    ("/chunking/late_interaction/model/revision", OperatorOwned),
    ("/chunking/late_interaction/acceleration/provider", OperatorOwned),
    ("/chunking/late_interaction/acceleration/device_id", OperatorOwned),
    ("/chunking/late_interaction/embed_timeout_secs", TightenOnly),
    ("/content_filter/include_headers", CallerAllowed),
    ("/content_filter/include_footers", CallerAllowed),
    ("/content_filter/include_footnotes", CallerAllowed),
    ("/content_filter/strip_repeating_text", CallerAllowed),
    ("/content_filter/include_watermarks", CallerAllowed),
    ("/content_filter/include_hidden_text", CallerAllowed),
    ("/content_filter/include_comments", CallerAllowed),
    ("/images/extract_images", CallerAllowed),
    ("/images/target_dpi", CallerAllowed),
    ("/images/max_image_dimension", CallerAllowed),
    ("/images/inject_placeholders", CallerAllowed),
    ("/images/auto_adjust_dpi", CallerAllowed),
    ("/images/min_dpi", CallerAllowed),
    ("/images/max_dpi", CallerAllowed),
    ("/images/max_images_per_page", CallerAllowed),
    ("/images/classify", CallerAllowed),
    ("/images/include_page_rasters", CallerAllowed),
    ("/images/run_ocr_on_images", CallerAllowed),
    ("/images/ocr_text_only", CallerAllowed),
    ("/images/append_ocr_text", CallerAllowed),
    ("/images/output_format/type", CallerAllowed),
    ("/images/output_format/quality", CallerAllowed),
    ("/images/text_layer_image_policy", CallerAllowed),
    ("/images/text_layer_max_image_dimension", CallerAllowed),
    #[cfg(feature = "svg")]
    ("/images/svg/sanitize", TightenOnly),
    #[cfg(feature = "svg")]
    ("/images/svg/render_dpi", CallerAllowed),
    ("/pdf_options/extract_images", CallerAllowed),
    ("/pdf_options/extract_tables", CallerAllowed),
    ("/pdf_options/passwords", CallerAllowed),
    ("/pdf_options/extract_metadata", CallerAllowed),
    ("/pdf_options/hierarchy/enabled", CallerAllowed),
    ("/pdf_options/hierarchy/k_clusters", CallerAllowed),
    ("/pdf_options/hierarchy/include_bbox", CallerAllowed),
    ("/pdf_options/extract_annotations", CallerAllowed),
    ("/pdf_options/top_margin_fraction", CallerAllowed),
    ("/pdf_options/bottom_margin_fraction", CallerAllowed),
    ("/pdf_options/allow_single_column_tables", CallerAllowed),
    ("/pdf_options/ocr_inline_images", CallerAllowed),
    ("/pdf_options/extract_form_fields", CallerAllowed),
    ("/pdf_options/reading_order", CallerAllowed),
    ("/pdf_options/backend", CallerAllowed),
    ("/pdf_options/extract_vector_geometry", CallerAllowed),
    ("/pdf_options/plan_regions/enabled", CallerAllowed),
    ("/pdf_options/plan_regions/snap_tolerance", CallerAllowed),
    ("/pdf_options/plan_regions/gap_tolerance", CallerAllowed),
    ("/pdf_options/plan_regions/max_segments", TightenOnly),
    ("/pdf_options/keep_white_text", CallerAllowed),
    ("/pdf_options/annotations_in_content", CallerAllowed),
    ("/token_reduction/mode", CallerAllowed),
    ("/token_reduction/preserve_important_words", CallerAllowed),
    ("/language_detection/enabled", CallerAllowed),
    ("/language_detection/min_confidence", CallerAllowed),
    ("/language_detection/detect_multiple", CallerAllowed),
    ("/pages/extract_pages", CallerAllowed),
    ("/pages/insert_page_markers", CallerAllowed),
    ("/pages/marker_format", CallerAllowed),
    ("/pages/keep_native_content", CallerAllowed),
    ("/keywords/algorithm", CallerAllowed),
    ("/keywords/max_keywords", CallerAllowed),
    ("/keywords/max_input_bytes", TightenOnly),
    ("/keywords/min_score", CallerAllowed),
    ("/keywords/ngram_range/min", CallerAllowed),
    ("/keywords/ngram_range/max", CallerAllowed),
    ("/keywords/language", CallerAllowed),
    ("/keywords/yake_params/window_size", CallerAllowed),
    ("/keywords/rake_params/min_word_length", CallerAllowed),
    ("/keywords/rake_params/max_words_per_phrase", CallerAllowed),
    ("/postprocessor/enabled", CallerAllowed),
    ("/postprocessor/enabled_processors", CallerAllowed),
    ("/postprocessor/disabled_processors", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/heading_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/list_indent_type", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/list_indent_width", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/bullets", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/strong_em_symbol", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/escape_asterisks", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/escape_underscores", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/escape_misc", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/escape_ascii", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/code_language", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/autolinks", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/expand_abbreviations", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/include_blockquote_citations", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/default_title", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/br_in_tables", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/compact_tables", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/highlight_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/extract_metadata", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/whitespace_mode", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/strip_newlines", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/wrap", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/wrap_width", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/convert_as_inline", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/sub_symbol", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/sup_symbol", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/newline_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/code_block_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/keep_inline_images_in", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/preprocessing/enabled", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/preprocessing/preset", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/preprocessing/remove_navigation", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/preprocessing/remove_forms", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/encoding", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/debug", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/strip_tags", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/preserve_tags", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/skip_images", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/inline_data_media", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/hidden_content", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/url_escape_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/link_style", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/output_format", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/include_document_structure", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/extract_images", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/max_image_size", TightenOnly),
    #[cfg(feature = "html")]
    ("/html_options/max_input_size", TightenOnly),
    #[cfg(feature = "html")]
    ("/html_options/capture_svg", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/infer_dimensions", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/max_depth", TightenOnly),
    #[cfg(feature = "html")]
    ("/html_options/exclude_selectors", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/data_as_elements", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/tier_strategy", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/base_url", CallerAllowed),
    #[cfg(feature = "html")]
    ("/html_options/underline_symbol", CallerAllowed),
    ("/html_output/css", CallerAllowed),
    ("/html_output/theme", CallerAllowed),
    ("/html_output/class_prefix", CallerAllowed),
    ("/html_output/embed_css", CallerAllowed),
    ("/html_output/css_file", OperatorOwned),
    ("/extraction_timeout_secs", TightenOnly),
    ("/max_concurrent_extractions", TightenOnly),
    ("/max_embedded_file_bytes", TightenOnly),
    ("/max_archive_depth", TightenOnly),
    ("/result_format", CallerAllowed),
    ("/output_format", CallerAllowed),
    ("/escape_markdown", CallerAllowed),
    ("/table_anchors", CallerAllowed),
    ("/jupyter_cell_rendering", CallerAllowed),
    ("/apply_notebook_cell_tags", CallerAllowed),
    ("/security_limits/max_archive_size", TightenOnly),
    ("/security_limits/max_compression_ratio", TightenOnly),
    ("/security_limits/max_files_in_archive", TightenOnly),
    ("/security_limits/max_nesting_depth", TightenOnly),
    ("/security_limits/max_entity_length", TightenOnly),
    ("/security_limits/max_content_size", TightenOnly),
    ("/security_limits/max_iterations", TightenOnly),
    ("/security_limits/max_xml_depth", TightenOnly),
    ("/security_limits/max_table_cells", TightenOnly),
    ("/security_limits/max_pages", TightenOnly),
    ("/security_limits/max_html_elements", TightenOnly),
    ("/layout/strategy", CallerAllowed),
    ("/layout/confidence_threshold", CallerAllowed),
    ("/layout/apply_heuristics", CallerAllowed),
    ("/layout/table_model", CallerAllowed),
    ("/layout/formula_model", CallerAllowed),
    ("/layout/table_overlap_preference", CallerAllowed),
    ("/layout/enable_chart_understanding", CallerAllowed),
    ("/layout/rectify_pages", CallerAllowed),
    ("/layout/model", CallerAllowed),
    ("/layout/auto_graphics_pages", CallerAllowed),
    ("/layout/vlm_regions/tables", CallerAllowed),
    ("/layout/vlm_regions/figures", CallerAllowed),
    ("/layout/vlm_regions/table_prompt", CallerAllowed),
    ("/layout/vlm_regions/formula_prompt", CallerAllowed),
    ("/layout/acceleration/provider", OperatorOwned),
    ("/layout/acceleration/device_id", OperatorOwned),
    ("/transcription/enabled", CallerAllowed),
    ("/transcription/model", CallerAllowed),
    ("/transcription/language", CallerAllowed),
    ("/transcription/timestamps", CallerAllowed),
    ("/transcription/max_duration_ms", TightenOnly),
    ("/transcription/max_bytes", TightenOnly),
    ("/transcription/transcription_timeout_secs", TightenOnly),
    ("/transcription/allow_network", TightenOnly),
    ("/transcription/verify_hash", TightenOnly),
    ("/transcription/model_cache_dir", OperatorOwned),
    ("/use_layout_for_markdown", CallerAllowed),
    ("/include_document_structure", CallerAllowed),
    ("/strict_parse", CallerAllowed),
    ("/cache_ttl_secs", CallerAllowed),
    ("/acceleration/provider", OperatorOwned),
    ("/acceleration/device_id", OperatorOwned),
    ("/cache_namespace", OperatorOwned),
    ("/allow_raw_html", OperatorOwned),
    ("/email/msg_fallback_codepage", CallerAllowed),
    ("/csv/delimiter", CallerAllowed),
    ("/csv/comment_prefixes", CallerAllowed),
    ("/geojson/include_full_coordinates", CallerAllowed),
    ("/url/mode", CallerAllowed),
    ("/url/document_url_pattern", CallerAllowed),
    ("/url/max_document_urls_per_result", TightenOnly),
    ("/url/max_total_urls", TightenOnly),
    ("/url/allow_local_file_inputs", TightenOnly),
    ("/url/allow_file_uris", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/crawl_strategy", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content_filter", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/bm25_query", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/bm25_threshold", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/soft_http_errors", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/user_agent", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/stay_on_domain", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/allow_subdomains", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/include_paths", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/exclude_paths", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/path_patterns_match_query", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/path_patterns_match_url", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/dedup_include_query", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/strip_tracking_params", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/tracking_params", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/custom_headers", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/subdomain_header_allowlist", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/retry_codes", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/retry_initial_delay_ms", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/retry_max_delay_ms", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/rate_limit_jitter_ratio", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/cookies_enabled", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/auth", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/remove_tags", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/map_search", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/download_assets", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/asset_types", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/user_agents", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/capture_screenshot", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/follow_document_urls", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/download_documents", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/document_mime_types", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/document_content_encoding", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/output_format", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/preprocessing_preset", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/remove_navigation", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/remove_forms", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/strip_tags", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/preserve_tags", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/exclude_selectors", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/skip_images", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/max_depth", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/wrap", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/wrap_width", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/include_document_structure", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/extract_metadata", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/strip_newlines", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/bullets", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/list_indent_width", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/strong_em_symbol", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/compact_tables", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/keep_inline_images_in", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/keep_hidden", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/expand_abbreviations", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/escape_misc", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/escape_asterisks", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/content/include_icon_labels", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/mode", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/backend", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/wait", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/wait_selector", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/extra_wait", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/block_url_patterns", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/robots_user_agent", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/capture_network_events", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/scroll_containers", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/dom_quiet_window", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/dom_quiet_cap", CallerAllowed),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_depth", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_pages", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_links_per_page", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_concurrent", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_body_size", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_asset_size", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/map_limit", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/document_max_size", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/document_url_depth", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/request_timeout", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/retry_count", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/rate_limit_ms", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/respect_robots_txt", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/timeout", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/overall_timeout", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/shutdown_timeout", TightenOnly),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/ssrf", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/ssrf_deny_private_explicit", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/max_redirects", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/danger_accept_invalid_certs", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/proxy", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/proxy", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/endpoint", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/chrome_path", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/chrome_args", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/private_pipe", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/eval_script", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser/session_affinity", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/browser_profile", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/save_browser_profile", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/document_output_dir", OperatorOwned),
    #[cfg(feature = "url-ingestion-types")]
    ("/url/crawl/warc_output", OperatorOwned),
    ("/tree_sitter/cache_dir", OperatorOwned),
    ("/tree_sitter/enabled", CallerAllowed),
    ("/tree_sitter/languages", CallerAllowed),
    ("/tree_sitter/groups", CallerAllowed),
    ("/tree_sitter/process/structure", CallerAllowed),
    ("/tree_sitter/process/imports", CallerAllowed),
    ("/tree_sitter/process/exports", CallerAllowed),
    ("/tree_sitter/process/comments", CallerAllowed),
    ("/tree_sitter/process/docstrings", CallerAllowed),
    ("/tree_sitter/process/symbols", CallerAllowed),
    ("/tree_sitter/process/diagnostics", CallerAllowed),
    ("/tree_sitter/process/data_extraction", CallerAllowed),
    ("/tree_sitter/process/chunk_max_size", CallerAllowed),
    ("/tree_sitter/process/content_mode", CallerAllowed),
    ("/structured_extraction/schema", CallerAllowed),
    ("/structured_extraction/schema_name", CallerAllowed),
    ("/structured_extraction/schema_description", CallerAllowed),
    ("/structured_extraction/strict", CallerAllowed),
    ("/structured_extraction/prompt", CallerAllowed),
    ("/ner/backend", CallerAllowed),
    ("/ner/categories", CallerAllowed),
    ("/ner/custom_labels", CallerAllowed),
    ("/ner/model", OperatorOwned),
    ("/ner/cache_dir", OperatorOwned),
    ("/ner/acceleration/provider", OperatorOwned),
    ("/ner/acceleration/device_id", OperatorOwned),
    ("/redaction/categories", FixedWhenConfigured),
    ("/redaction/strategy", FixedWhenConfigured),
    ("/redaction/preserve_offsets", FixedWhenConfigured),
    ("/redaction/custom_terms/*/label", FixedWhenConfigured),
    ("/redaction/custom_terms/*/value", FixedWhenConfigured),
    ("/redaction/custom_terms/*/case_sensitive", FixedWhenConfigured),
    ("/redaction/custom_patterns/*/label", FixedWhenConfigured),
    ("/redaction/custom_patterns/*/pattern", FixedWhenConfigured),
    ("/redaction/custom_patterns/*/case_sensitive", FixedWhenConfigured),
    ("/redaction/findings/*/label", FixedWhenConfigured),
    ("/redaction/findings/*/text", FixedWhenConfigured),
    ("/redaction/findings/*/start", FixedWhenConfigured),
    ("/redaction/findings/*/end", FixedWhenConfigured),
    ("/redaction/findings/*/score", FixedWhenConfigured),
    ("/redaction/min_score", FixedWhenConfigured),
    ("/redaction/findings_offset_encoding", FixedWhenConfigured),
    ("/redaction/countries", FixedWhenConfigured),
    ("/redaction/findings_path", OperatorOwned),
    ("/redaction/ner/backend", FixedWhenConfigured),
    ("/redaction/ner/categories", FixedWhenConfigured),
    ("/redaction/ner/custom_labels", FixedWhenConfigured),
    ("/redaction/ner/model", OperatorOwned),
    ("/redaction/ner/cache_dir", OperatorOwned),
    ("/redaction/ner/acceleration/provider", OperatorOwned),
    ("/redaction/ner/acceleration/device_id", OperatorOwned),
    ("/summarization/strategy", CallerAllowed),
    ("/summarization/max_tokens", CallerAllowed),
    ("/translation/target_lang", CallerAllowed),
    ("/translation/source_lang", CallerAllowed),
    ("/translation/preserve_markup", CallerAllowed),
    ("/translation/max_segment_chars", OperatorOwned),
    ("/page_classification/prompt_template", CallerAllowed),
    ("/page_classification/labels", CallerAllowed),
    ("/page_classification/multi_label", CallerAllowed),
    ("/page_classification/max_pages", TightenOnly),
    ("/chunk_classification/prompt_template", CallerAllowed),
    ("/chunk_classification/definitions/*/label", CallerAllowed),
    ("/chunk_classification/definitions/*/description", CallerAllowed),
    ("/chunk_classification/batch_size", CallerAllowed),
    ("/chunk_classification/max_concurrency", CallerAllowed),
    ("/captioning/prompt", CallerAllowed),
    ("/captioning/min_image_area", CallerAllowed),
    ("/captioning/alt_text", CallerAllowed),
    ("/captioning/max_images", TightenOnly),
    ("/image_classification/labels", CallerAllowed),
    ("/image_classification/prompt", CallerAllowed),
    ("/image_classification/min_image_area", CallerAllowed),
    ("/image_classification/classify_below_confidence", CallerAllowed),
    ("/qr_codes", CallerAllowed),
    ("/spreadsheet_options/final_view", CallerAllowed),
];

/// Every row of the table.
pub(super) static FIELD_CLASSES: LazyLock<Vec<(String, FieldClass)>> = LazyLock::new(|| {
    let mut table: Vec<(String, FieldClass)> = FIELDS
        .iter()
        .map(|&(pointer, class)| (pointer.to_string(), class))
        .collect();
    for engine in OCR_ENGINES {
        for &(field, class) in OCR_ENGINE_FIELDS {
            table.push((format!("{engine}{field}"), class));
        }
    }
    for location in llm_locations() {
        for field in FORBIDDEN_LLM_FIELDS {
            table.push((format!("{location}/{field}"), OperatorOwned));
        }
        for &(field, class) in LLM_FIELDS {
            table.push((format!("{location}{field}"), class));
        }
    }
    table
});

/// The pointers at which any non-null caller value is refused.
pub(super) static REJECTED: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut rejected: Vec<String> = FIELD_CLASSES
        .iter()
        .filter(|(pointer, class)| *class == OperatorOwned && !CHECKED_AGAINST_OPERATOR.contains(&pointer.as_str()))
        .map(|(pointer, _)| pointer.clone())
        .collect();
    for engine in OCR_ENGINES {
        rejected.extend(EXTRA_REJECTED.iter().map(|field| format!("{engine}{field}")));
    }
    rejected
});

/// Every place an LLM config can sit.
pub(super) fn llm_locations() -> impl Iterator<Item = &'static str> {
    LLM_LOCATIONS
        .iter()
        .map(|&(pointer, _)| pointer)
        .chain([STAGE_LLM_LOCATION])
}
