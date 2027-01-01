//! OCR execution and result processing.
//!
//! This module handles the core OCR execution logic, including image processing,
//! text extraction, and result formatting.

#[path = "execution/fragmented_tables.rs"]
mod fragmented_tables;
mod phrase_gaps;

#[path = "execution/primary_output.rs"]
mod primary_output;
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
#[path = "execution/segmentation_retry.rs"]
mod segmentation_retry;
#[cfg(all(test, feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) use segmentation_retry::merged_page_without_table;

#[cfg(feature = "pdf")]
use crate::ocr::hocr_parser::parse_hocr_without_proved_table_fragments;
#[cfg(feature = "pdf")]
use fragmented_tables::{MAX_FRAGMENTED_HOCR_INPUT_BYTES, MAX_FRAGMENTED_HOCR_WORDS};

#[path = "execution/recognition_orientation.rs"]
mod recognition_orientation;

#[cfg(feature = "pdf")]
#[path = "execution/dehyphenation.rs"]
mod dehyphenation;

#[cfg(feature = "pdf")]
#[path = "execution/full_scan_table.rs"]
mod full_scan_table;

mod hocr_receipt;
#[cfg(any(test, all(feature = "quality", feature = "pdf", not(target_arch = "wasm32"))))]
use hocr_receipt::filter_elements_covered_by_tables;
#[cfg(any(test, all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
pub(crate) use hocr_receipt::render_inline_ocr_table_content;
use hocr_receipt::{
    build_content_with_inline_tables, capture_retained_hocr_read, document_hocr_receipt, flatten_hocr_elements_to_text,
    inline_hocr_receipt, ocr_table_bbox, publish_hocr_table_rows,
};
#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) use hocr_receipt::{render_inline_ocr_table_content_with_occurrences, serialize_hocr_occurrences};

mod iterator_elements;
use iterator_elements::{
    extract_elements_via_iterator, insert_word_iterator_skipped_count_metadata, invalid_ratio_of_texts,
};

mod preprocessing_decision;
use preprocessing_decision::{
    PreparedOcrImage, RAW_IMAGE_SOURCE_DPI, known_full_page_scan_preprocessing, prepare_decided_ocr_image,
};
#[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) use preprocessing_decision::{light_page_foreground_mode, lower_mode_mask_has_text_structure};
pub(crate) use preprocessing_decision::{ocr_dpi_config, ocr_preprocessing_decision};

mod table_region;
use table_region::{TableRegion, has_semantic_ocr_table_content, is_small_aligned_value_grid, table_regions};

mod quantity_retry;
#[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
mod ruled_count_grid;
#[cfg(all(test, feature = "bundle-tessdata-eng"))]
use quantity_retry::MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE;
use quantity_retry::{
    QuantityRetryRegion, quantity_retry_candidate, quantity_retry_column_index, recover_blank_quantity_from_source,
    recover_blank_quantity_word,
};
#[cfg(test)]
use quantity_retry::{parse_retry_quantity, quantity_retry_region, source_retry_crop};

use super::ImageOcrPolicy;
use super::ReadRequest;
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
use super::api_pool::{RetryApiPools, RetryStage};
use super::api_pool::{TesseractApiLease, TesseractApiPool};
use super::config::apply_tesseract_variables;
use super::dictionary::WordDictionary;
use super::model_context::{ModelContext, ReadSelection};
use super::script_retry;
use super::validation::{
    TessdataEnv, resolve_all_installed_languages, resolve_tessdata_path_in, strip_control_characters,
    validate_language_and_traineddata,
};
use crate::core::config::ExtractionConfig;
/// GH#1630/GH#1621: the explicit-hint-then-embedded-PNG-density-then-`None` precedence is
/// defined once and shared with `extractors::image::normalize_image_bytes_for_ocr`.
use crate::extraction::image::resolve_known_source_dpi;
use crate::ocr::cache::OcrCache;
use crate::ocr::conversion::{TsvRow, tesseract_elements_with_lines, tsv_row_to_element};
use crate::ocr::error::OcrError;
use crate::ocr::hocr_parser::{
    DictionaryLineFilter, RetainedWordConfidenceStats, parse_hocr_preserving_rejected_table_words,
};
use crate::ocr::preprocessing::ReadObservations;
#[cfg(test)]
use crate::ocr::preprocessing::preprocess_pix;
#[cfg(test)]
use crate::ocr::preprocessing::should_invert_for_polarity;
use crate::ocr::table::has_table_grid;
#[cfg(feature = "pdf")]
use crate::ocr::table::post_process_table;
use crate::ocr::table::{RegionCells, accept_region_cells, word_region_bounds};
use crate::ocr::table::{
    TableWords, extract_table_words_from_tsv, orient_table_for_reading_order, reconstruct_table_with_columns,
    should_adopt_table_rebuild, table_to_markdown,
};
#[cfg(test)]
use crate::ocr::types::BatchItemResult;
use crate::ocr::types::TesseractConfig;
use crate::security::SecurityLimits;
#[cfg(any(feature = "pdf", test))]
use crate::types::OcrTableBoundingBox;
use crate::types::formats::RetainedHocrRead;
#[cfg(test)]
use crate::types::internal::ElementKind;
use crate::types::internal::InternalDocument;
use crate::types::{OcrExtractionResult, OcrTable};
use std::collections::HashMap;
use std::env;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use xberg_tesseract::{TessPageSegMode, TessPolyBlockType, TesseractAPI};

use crate::table_core::{
    HocrWord, MIN_TABLE_CANDIDATE_WORDS, detect_rows, drop_leading_caption_row, hocr_words_are_rtl, median_word_height,
    merge_disjoint_numeric_columns,
};
use crate::types::{OcrElement, OcrElementLevel};

#[cfg(auto_rotate)]
/// Rotate raw RGB image data by the given degrees (0, 90, 180, 270).
///
/// Returns the rotated pixel data and the new (width, height).
/// For 90° and 270° rotations, width and height are swapped.
fn rotate_rgb_image_data(data: &[u8], width: u32, height: u32, degrees: i32) -> (Vec<u8>, u32, u32) {
    let bpp = 3usize;
    let w = width as usize;
    let h = height as usize;

    match degrees {
        0 => (data.to_vec(), width, height),
        90 => {
            let new_w = h;
            let new_h = w;
            let mut out = vec![0u8; new_w * new_h * bpp];
            for y in 0..h {
                for x in 0..w {
                    let src_idx = (y * w + x) * bpp;
                    let dst_x = h - 1 - y;
                    let dst_y = x;
                    let dst_idx = (dst_y * new_w + dst_x) * bpp;
                    out[dst_idx..dst_idx + bpp].copy_from_slice(&data[src_idx..src_idx + bpp]);
                }
            }
            (out, new_w as u32, new_h as u32)
        }
        180 => {
            let mut out = vec![0u8; w * h * bpp];
            for y in 0..h {
                for x in 0..w {
                    let src_idx = (y * w + x) * bpp;
                    let dst_x = w - 1 - x;
                    let dst_y = h - 1 - y;
                    let dst_idx = (dst_y * w + dst_x) * bpp;
                    out[dst_idx..dst_idx + bpp].copy_from_slice(&data[src_idx..src_idx + bpp]);
                }
            }
            (out, width, height)
        }
        270 => {
            let new_w = h;
            let new_h = w;
            let mut out = vec![0u8; new_w * new_h * bpp];
            for y in 0..h {
                for x in 0..w {
                    let src_idx = (y * w + x) * bpp;
                    let dst_x = y;
                    let dst_y = w - 1 - x;
                    let dst_idx = (dst_y * new_w + dst_x) * bpp;
                    out[dst_idx..dst_idx + bpp].copy_from_slice(&data[src_idx..src_idx + bpp]);
                }
            }
            (out, new_w as u32, new_h as u32)
        }
        _ => {
            tracing::warn!("Unsupported rotation angle: {}°, skipping rotation", degrees);
            (data.to_vec(), width, height)
        }
    }
}

/// Parse Tesseract TSV output into structured OcrElements.
///
/// TSV format columns: level, page_num, block_num, par_num, line_num, word_num, left, top, width, height, conf, text
///
/// # Arguments
///
/// * `tsv_data` - Raw TSV output from Tesseract
/// * `min_confidence` - Minimum confidence threshold (0-100 scale)
/// * `page_number` - The true, 1-indexed page number of the source document this TSV came
///   from. Tesseract's own `page_num` TSV column is always `1` for a single-image call (see
///   `TesseractConfig::page_number`'s doc comment), so it is used only to build each
///   element's opaque `parent_id`, never as the returned elements' page number.
///
/// # Returns
///
/// One line element per text line, then the word elements. Tesseract's own line rows carry no
/// text or confidence, so each line is built from its words.
fn parse_tsv_to_elements(tsv_data: &str, min_confidence: f64, page_number: u32) -> Vec<OcrElement> {
    let mut words = Vec::new();

    for line in tsv_data.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 12 {
            continue;
        }

        let level = fields[0].parse::<i32>().unwrap_or(0);
        let page_num = fields[1].parse::<i32>().unwrap_or(1);
        let block_num = fields[2].parse::<i32>().unwrap_or(0);
        let par_num = fields[3].parse::<i32>().unwrap_or(0);
        let line_num = fields[4].parse::<i32>().unwrap_or(0);
        let word_num = fields[5].parse::<i32>().unwrap_or(0);
        let left = fields[6].parse::<u32>().unwrap_or(0);
        let top = fields[7].parse::<u32>().unwrap_or(0);
        let width = fields[8].parse::<u32>().unwrap_or(0);
        let height = fields[9].parse::<u32>().unwrap_or(0);
        let conf = fields[10].parse::<f64>().unwrap_or(-1.0);
        let text = fields[11].to_string();

        if conf < 0.0 || conf < min_confidence || text.trim().is_empty() {
            continue;
        }

        if level != 5 {
            continue;
        }

        let tsv_row = TsvRow {
            level,
            page_num,
            block_num,
            par_num,
            line_num,
            word_num,
            left,
            top,
            width,
            height,
            conf,
            text,
        };

        let mut element = tsv_row_to_element(&tsv_row);
        element.page_number = page_number;
        words.push(((page_num, block_num, par_num, line_num), element));
    }

    tesseract_elements_with_lines(words)
}

/// CI debug logging utility.
///
/// Logs debug messages when XBERG_CI_DEBUG environment variable is set.
fn log_ci_debug<F>(enabled: bool, stage: &str, details: F)
where
    F: FnOnce() -> String,
{
    if !enabled {
        return;
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    tracing::debug!(stage, timestamp = format!("{timestamp:.3}"), "{}", details());
}

#[cfg(not(target_arch = "wasm32"))]
fn native_ocr_stopped(token: &crate::cancellation::CancellationToken) -> bool {
    token.is_cancelled() || token.time_limit_reached()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn native_ocr_stop_check_observes_expired_deadline_without_stop_flag() {
    let token = crate::cancellation::CancellationToken::new();
    assert!(!native_ocr_stopped(&token));
    token.set_deadline(web_time::Instant::now());
    assert!(!token.stop_requested());
    assert!(!token.is_cancelled());
    assert!(native_ocr_stopped(&token));
}

pub(super) fn recognize_until_stop(api: &TesseractAPI) -> xberg_tesseract::Result<()> {
    let _span = tracing::trace_span!(target: "xberg::ocr", "xberg.ocr.recognize").entered();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(token) = crate::core::extractor::cacheability::ocr_stop_token() {
        let stopped = || native_ocr_stopped(&token);
        if stopped() {
            return Err(xberg_tesseract::TesseractError::OcrError);
        }
        let result = api.recognize_with_cancel(stopped);
        if stopped() {
            return Err(xberg_tesseract::TesseractError::OcrError);
        }
        return result;
    }
    api.recognize()
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "execution/hocr_occurrence_tests.rs"]
mod hocr_occurrence_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "execution/table_text_mark_tests.rs"]
mod table_text_mark_tests;

/// Minimum confidence for accepting orientation detection results.
///
/// Keep in sync with `doc_orientation::MIN_CONFIDENCE` (module is feature-gated,
/// this const is not): the PP-LCNet classifier reports correct 90°/270° rotations
/// on real documents at ~0.45, so a 0.5 cutoff rejects valid detections while
/// 0° false positives above 0.35 are rare.
const MIN_ORIENTATION_CONFIDENCE: f32 = 0.35;

#[cfg(auto_rotate)]
const _: () = assert!(MIN_ORIENTATION_CONFIDENCE == crate::doc_orientation::MIN_CONFIDENCE);

/// Whether the classifier's answer turns the page before recognition.
fn turns_page((degrees, confidence): (i32, f32)) -> bool {
    degrees != 0 && confidence > MIN_ORIENTATION_CONFIDENCE
}

/// Bytes per pixel of the RGB raster handed to Tesseract.
const RGB_BYTES_PER_PIXEL: u32 = 3;

/// Lowest source resolution Tesseract accepts; lower reported values are clamped up.
const MIN_SOURCE_DPI: i32 = 70;

#[cfg(test)]
mod reduced_jpeg_dpi_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod reduced_jpeg_memory_tests;

mod budgeted_downscale;
#[cfg(test)]
mod native_resize_admission_tests;
#[cfg(test)]
mod unknown_dpi_memory_tests;

mod dpi_workspace;
mod native_image_budget;

mod encoded_image;
pub(crate) use encoded_image::RgbPixels;

/// What one OCR read decodes from: an encoded image file, or an uncompressed RGB8 page that was
/// never encoded. The cache identity of each is distinct (see `blake3_hash_rgb8`).
#[derive(Clone, Copy)]
pub(crate) enum OcrSource<'a> {
    Encoded(&'a [u8]),
    Rgb(RgbPixels<'a>),
}

impl OcrSource<'_> {
    /// Bytes this read's own accounting holds for the source.
    ///
    /// An encoded image is held as its encoded bytes. A raw raster is the page the caller keeps for
    /// the whole batch (the pipeline reserves it, and the working copy made from it is charged where
    /// it is taken), so it is not charged again beside that copy: the PNG it replaces cost the read
    /// only its few encoded bytes, and charging the full uncompressed page here refused every 300 DPI
    /// letter page at the default limit and downscaled it to a fraction of its resolution. ~keep
    fn retained_len(&self) -> usize {
        match self {
            Self::Encoded(bytes) => bytes.len(),
            Self::Rgb(_) => 0,
        }
    }

    /// Size of the source as given, for diagnostics.
    fn byte_len(&self) -> usize {
        match self {
            Self::Encoded(bytes) => bytes.len(),
            Self::Rgb(raw) => raw.pixels.len(),
        }
    }

    fn cache_hash(&self) -> String {
        match self {
            Self::Encoded(bytes) => crate::cache::blake3_hash_bytes(bytes),
            Self::Rgb(raw) => crate::cache::blake3_hash_rgb8(raw.pixels, raw.width, raw.height),
        }
    }

    /// The encoded bytes, empty for a raw raster (it has no container metadata).
    fn encoded(&self) -> &[u8] {
        match self {
            Self::Encoded(bytes) => bytes,
            Self::Rgb(_) => &[],
        }
    }

    fn raw(&self) -> Option<RgbPixels<'_>> {
        match self {
            Self::Encoded(_) => None,
            Self::Rgb(raw) => Some(*raw),
        }
    }
}
#[cfg(test)]
use encoded_image::prepare_encoded_ocr_image;

/// Whether `auto_rotate` was requested by the caller but orientation detection
/// could not run because the `auto-rotate` build feature is not compiled in.
///
/// Extracted as a pure function, separate from the surrounding OCR pipeline and
/// its FFI calls, so the request-vs-availability logic is unit-testable without
/// a live Tesseract API instance (#309).
fn is_auto_rotate_requested_but_unavailable(auto_rotate_enabled: bool) -> bool {
    #[cfg(auto_rotate)]
    {
        let _ = auto_rotate_enabled;
        false
    }
    #[cfg(not(auto_rotate))]
    {
        auto_rotate_enabled
    }
}

const DICTIONARY_FILTERED_LINE_COUNT_KEY: &str = "dictionary_filtered_line_count";

/// Records the lines the dictionary filter judged noise and the ones of them kept for a numeral,
/// replacing any earlier counts; a zero count leaves its key out. ~keep
fn insert_dictionary_line_counts(
    metadata: &mut HashMap<String, serde_json::Value>,
    filtered: usize,
    kept_numeral: usize,
) {
    for (key, count) in [
        (DICTIONARY_FILTERED_LINE_COUNT_KEY, filtered),
        ("dictionary_kept_numeral_line_count", kept_numeral),
    ] {
        if count == 0 {
            metadata.remove(key);
        } else {
            metadata.insert(key.to_string(), serde_json::Value::Number(count.into()));
        }
    }
}

/// Parses the page again with the words of rejected table regions exempt from the dictionary filter.
/// When fewer lines are then judged noise than the count `metadata` holds from the first parse, returns
/// the new content and document and records the new line counts and word confidences in `metadata`;
/// otherwise leaves `metadata` as it was. The count is read from `metadata` so no caller passes it. ~keep
fn restore_rejected_table_words(
    hocr: &str,
    dictionary_filter: &DictionaryLineFilter<'_>,
    page_number: u32,
    rejected_regions: &[Vec<HocrWord>],
    metadata: &mut HashMap<String, serde_json::Value>,
) -> Option<(String, InternalDocument, u32)> {
    let restored = parse_hocr_preserving_rejected_table_words(hocr, dictionary_filter, page_number, rejected_regions);
    let first_filtered_line_count = metadata
        .get(DICTIONARY_FILTERED_LINE_COUNT_KEY)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if restored.dictionary_filtered_line_count as u64 >= first_filtered_line_count {
        return None;
    }
    let content = strip_control_characters(&flatten_hocr_elements_to_text(&restored.document.elements)).into_owned();
    insert_dictionary_line_counts(
        metadata,
        restored.dictionary_filtered_line_count,
        restored.dictionary_kept_numeral_line_count,
    );
    let word_count = insert_retained_word_confidence_metadata(metadata, &restored.retained_word_confidence_stats);
    Some((content, restored.document, word_count))
}

fn publish_word_count(metadata: &mut HashMap<String, serde_json::Value>, count: usize) -> u32 {
    metadata.insert(crate::types::metadata_keys::WORD_COUNT.to_owned(), count.into());
    u32::try_from(count).unwrap_or(u32::MAX)
}

pub(super) fn insert_retained_word_confidence_metadata(
    metadata: &mut HashMap<String, serde_json::Value>,
    stats: &RetainedWordConfidenceStats,
) -> u32 {
    for key in [
        "low_conf_word_count",
        "mean_text_conf",
        "median_word_conf",
        "p10_word_conf",
    ] {
        metadata.remove(key);
    }
    let count = publish_word_count(metadata, stats.word_count());
    metadata.insert(
        "low_conf_word_count".to_string(),
        serde_json::Value::Number(stats.low_confidence_word_count().into()),
    );
    if let Some(mean) = stats.mean() {
        metadata.insert("mean_text_conf".to_string(), serde_json::Value::Number(mean.into()));
    }
    if let Some(median) = stats.median() {
        metadata.insert("median_word_conf".to_string(), serde_json::Value::Number(median.into()));
    }
    if let Some(p10) = stats.p10() {
        metadata.insert("p10_word_conf".to_string(), serde_json::Value::Number(p10.into()));
    }
    count
}

fn retained_text_word_confidence_stats(
    content: &str,
    words: &[xberg_tesseract::WordData],
) -> RetainedWordConfidenceStats {
    let retained_tokens = content.split_whitespace().collect::<Vec<_>>();
    let mut retained_index = 0usize;
    let mut stats = RetainedWordConfidenceStats::default();
    for word in words {
        let cleaned = strip_control_characters(&word.text);
        let word_tokens = cleaned.split_whitespace().collect::<Vec<_>>();
        if word_tokens.is_empty() {
            continue;
        }
        let Some(next_retained_index) = find_token_sequence_end(&retained_tokens, retained_index, &word_tokens) else {
            break;
        };
        stats.record(f64::from(word.confidence));
        retained_index = next_retained_index;
    }
    stats
}

fn find_token_sequence_end(haystack: &[&str], start: usize, needle: &[&str]) -> Option<usize> {
    if needle.is_empty() {
        return Some(start);
    }

    let mut prefix_lengths = vec![0usize; needle.len()];
    for index in 1..needle.len() {
        let mut matched = prefix_lengths[index - 1];
        while matched > 0 && needle[index] != needle[matched] {
            matched = prefix_lengths[matched - 1];
        }
        if needle[index] == needle[matched] {
            matched += 1;
        }
        prefix_lengths[index] = matched;
    }

    let mut matched = 0usize;
    for (offset, token) in haystack[start..].iter().enumerate() {
        while matched > 0 && *token != needle[matched] {
            matched = prefix_lengths[matched - 1];
        }
        if *token == needle[matched] {
            matched += 1;
            if matched == needle.len() {
                return Some(start + offset + 1);
            }
        }
    }
    None
}

/// Resolve the `SecurityLimits` to apply when decoding an image for OCR.
///
/// `TesseractConfig::security_limits` wins because it is the only channel that survives
/// the `OcrBackend` trait boundary: a backend receives `&OcrConfig` and no
/// `ExtractionConfig`, so on every real backend route the `extraction_config` argument is
/// a synthetic value built here to carry `output_format` and nothing else (GH#1651). The
/// `extraction_config` fallback is retained for the direct/in-process call sites that do
/// pass a real one.
///
/// `None` on both means no configured limit reached this call, not that limits should be
/// waived — this falls back to the same default a configured caller gets when they never
/// set `security_limits` explicitly (GH#1554: `load_image_for_ocr` previously hardcoded
/// this default unconditionally, ignoring a caller's own configured, possibly higher,
/// limit). ~keep
/// A region's grid with the two cleanups that every reader of it depends on: the GH#1649
/// leading section-caption row dropped, then disjoint right-aligned numeric columns merged.
///
/// Extracted because the blank-quantity retry path rebuilt the grid with a bare
/// `reconstruct_table_with_columns` and silently discarded both, so any table that hit the
/// retry got its caption row back in row 0 and its amount columns un-merged -- and left
/// `column_positions` describing a grid that no longer existed. Both call sites must run all
/// three steps or neither. ~keep
fn reconstruct_cleaned_table(words: &[HocrWord], config: &TesseractConfig) -> (Vec<Vec<String>>, Vec<u32>) {
    let (table, column_positions, _) = reconstruct_cleaned_table_with_caption(words, config);
    (table, column_positions)
}

/// [`reconstruct_cleaned_table`] and whether a dropped leading caption row was removed from the cells.
fn reconstruct_cleaned_table_with_caption(
    words: &[HocrWord],
    config: &TesseractConfig,
) -> (Vec<Vec<String>>, Vec<u32>, bool) {
    // A sparse-text read admits a table through its own row proof, which takes the grid of the
    // boxes as read: a grid widened here would pass as a table without that proof. A single-block
    // read keeps its rows as text for the same reason. ~keep
    let keeps_boxes_as_read =
        config.psm == TessPageSegMode::PSM_SPARSE_TEXT as u8 || config.psm == TessPageSegMode::PSM_SINGLE_BLOCK as u8;
    let grid = |boxes: &[HocrWord]| {
        let (mut table, mut column_positions) =
            reconstruct_table_with_columns(boxes, config.table_column_threshold, config.table_row_threshold_ratio);
        let caption_dropped = drop_leading_caption_row(&mut table);
        merge_disjoint_numeric_columns(&mut table, &mut column_positions, median_word_height(words));
        (table, column_positions, caption_dropped)
    };
    let as_read = grid(words);
    if keeps_boxes_as_read {
        return as_read;
    }
    let widened = grid(&phrase_gaps::close_phrase_gaps(words));
    // Widening can turn two columns of prose into a grid that passes as a table. It may only tidy a
    // table the boxes as read already prove, or join the split labels of a grid whose other columns
    // all hold values: split labels alone make such a table read as running text. ~keep
    if phrase_gaps::labels_value_columns(&widened.0) || (proves_a_table(&as_read.0) && proves_a_table(&widened.0)) {
        widened
    } else {
        as_read
    }
}

/// Whether table detection accepts `grid`, before any proof that reads the page again.
fn proves_a_table(grid: &[Vec<String>]) -> bool {
    #[cfg(feature = "pdf")]
    {
        post_process_table(grid.to_vec(), false, false).is_some_and(|table| has_table_grid(&table))
    }
    #[cfg(not(feature = "pdf"))]
    {
        has_table_grid(grid)
    }
}

#[cfg(test)]
fn sort_ocr_line_words(words: &mut [HocrWord]) {
    let rtl_line = hocr_words_are_rtl(words.iter());
    words.sort_by(|a, b| {
        if rtl_line {
            b.left.cmp(&a.left)
        } else {
            a.left.cmp(&b.left)
        }
    });
    if rtl_line {
        script_retry::keep_left_to_right_phrases(words, |word| &word.text);
    }
}

fn sort_ocr_line_word_refs(words: &mut [&HocrWord]) {
    let rtl_line = hocr_words_are_rtl(words.iter().copied());
    words.sort_by(|a, b| {
        if rtl_line {
            b.left.cmp(&a.left)
        } else {
            a.left.cmp(&b.left)
        }
    });
    if rtl_line {
        script_retry::keep_left_to_right_phrases(words, |word| &word.text);
    }
}

fn security_limits_for_ocr(
    tesseract_config: &TesseractConfig,
    extraction_config: Option<&ExtractionConfig>,
) -> SecurityLimits {
    tesseract_config
        .security_limits
        .clone()
        .or_else(|| extraction_config.and_then(|config| config.security_limits.clone()))
        .unwrap_or_default()
}

/// The word table that table detection reads: the merged page's table when the second read changed
/// the page, otherwise the first read's table.
fn table_tsv(first_read: Option<String>, merged: Option<&script_retry::Merged>) -> Option<String> {
    match (first_read, merged) {
        (Some(_), Some(merged)) => Some(merged.tsv()),
        (first_read, _) => first_read,
    }
}

fn retry_with_tsv<T>(
    models: &ModelContext,
    cached_tsv: Option<&str>,
    read_tsv: impl FnOnce() -> Result<String, OcrError>,
    run: impl FnOnce(&str) -> Result<Option<T>, OcrError>,
) -> Option<T> {
    let outcome = match cached_tsv {
        Some(tsv) => run(tsv),
        None => read_tsv().and_then(|tsv| run(&tsv)),
    };
    match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            models.invalidate_retry(&error);
            None
        }
    }
}

fn finish_script_retry<T>(
    outcome: Option<T>,
    is_han: impl FnOnce(&T) -> bool,
    models: &ModelContext,
    config: &TesseractConfig,
) -> Option<T> {
    let outcome = outcome?;
    if crate::core::extractor::cacheability::ocr_stop_requested() {
        return None;
    }
    if is_han(&outcome) {
        // Khmer drift blocks the shared cache, even when the independent Han read is valid. ~keep
        models.khmer_retry_is_current(config);
        if !models.han_retry_is_current(config) {
            return None;
        }
    }
    (!crate::core::extractor::cacheability::ocr_stop_requested()).then_some(outcome)
}

/// The symbols of every word with an underscore, which table reconstruction reads to cut a mark
/// out of a word. Empty when Tesseract gives no result iterator or cannot read the symbols: the
/// cut then estimates each piece's box from its share of the word's characters. ~keep
fn underscore_word_symbols(api: &TesseractAPI) -> Vec<xberg_tesseract::WordSymbols> {
    match api
        .get_iterator()
        .and_then(|iterator| iterator.extract_word_symbols(|text| text.contains('_')))
    {
        Ok(words) => words,
        Err(error) => {
            tracing::debug!(
                target: "xberg::ocr::tables",
                %error,
                "Tesseract symbol boxes unavailable; underscore marks are cut by character share"
            );
            Vec::new()
        }
    }
}

#[cfg(auto_rotate)]
fn detect_rgb_orientation(
    image_data: &mut Vec<u8>,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
) -> crate::Result<(i32, f32)> {
    let expected_rgb_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel as usize));
    if expected_rgb_len != Some(image_data.len()) {
        return Err(crate::error::XbergError::Ocr {
            message: "auto_rotate: image buffer does not match dimensions".to_string(),
            source: None,
        });
    }

    let image = image::RgbImage::from_raw(width, height, std::mem::take(image_data))
        .expect("validated RGB buffer length must match dimensions");
    let acceleration = crate::doc_orientation::detector::scoped_orientation_acceleration();
    let result = crate::doc_orientation::detector::tesseract_detector(acceleration.as_ref()).detect(&image);
    *image_data = image.into_raw();
    result.map(|orientation| (orientation.degrees as i32, orientation.confidence))
}

#[cfg(auto_rotate)]
fn auto_rotate_rgb(
    image_data: &mut Vec<u8>,
    width: &mut u32,
    height: &mut u32,
    bytes_per_pixel: u32,
    ci_debug_enabled: bool,
) -> crate::Result<PageOrientation> {
    let (orient_deg, orient_conf) = detect_rgb_orientation(image_data, *width, *height, bytes_per_pixel)?;
    log_ci_debug(ci_debug_enabled, "orientation_detection", || {
        format!("orientation={}° confidence={:.2}", orient_deg, orient_conf)
    });

    let mut orientation = PageOrientation {
        detected: Some((orient_deg, orient_conf)),
        ..Default::default()
    };
    if turns_page((orient_deg, orient_conf)) {
        tracing::info!(
            "Auto-rotating image by {} degrees (confidence: {:.2})",
            orient_deg,
            orient_conf
        );

        let correction_deg = (360 - orient_deg).rem_euclid(360);
        let (rotated_data, new_width, new_height) = rotate_rgb_image_data(image_data, *width, *height, correction_deg);
        *image_data = rotated_data;
        *width = new_width;
        *height = new_height;
        orientation.backend_rotation =
            crate::ocr_receipt::OcrBackendRotation::from_applied_degrees(correction_deg as u32);

        log_ci_debug(ci_debug_enabled, "auto_rotate", || {
            format!("rotated={}° new_dimensions={}x{}", orient_deg, new_width, new_height)
        });
    } else {
        tracing::debug!(
            degrees = orient_deg,
            confidence = orient_conf,
            threshold = MIN_ORIENTATION_CONFIDENCE,
            "auto_rotate: keeping original orientation"
        );
    }
    Ok(orientation)
}

/// What the orientation stage did to a page.
#[derive(Default)]
struct PageOrientation {
    /// Degrees and confidence, when the detector ran.
    detected: Option<(i32, f32)>,
    backend_rotation: crate::ocr_receipt::OcrBackendRotation,
    /// `auto_rotate` was requested but this build cannot detect orientation.
    unavailable: bool,
    /// Detection failed, so the page was read as it is.
    failed: bool,
}

fn auto_rotate_requested(config: &TesseractConfig) -> bool {
    config.auto_rotate
}

/// The part of the result cache key naming the provider that was asked to detect orientation, so a
/// read is never served the rotation decision of another one. Empty for `auto`, which keeps the keys
/// of reads that name no provider.
#[cfg(auto_rotate)]
fn orientation_key_suffix(config: &TesseractConfig) -> String {
    use crate::core::config::acceleration::ExecutionProviderType;

    match crate::doc_orientation::detector::scoped_orientation_acceleration() {
        Some(acceleration) if auto_rotate_requested(config) && acceleration.provider != ExecutionProviderType::Auto => {
            format!(":orientation={:?}-{}", acceleration.provider, acceleration.device_id)
        }
        _ => String::new(),
    }
}

fn read_native_word_confidence_stats(api: &TesseractAPI, output_format: &str) -> Option<(i32, i32, usize, usize)> {
    if matches!(output_format, "markdown" | "text") {
        None
    } else {
        match api.all_word_confidences() {
            Ok(confidences) if !confidences.is_empty() => {
                let word_count = confidences.len();
                let low_conf_word_count = confidences.iter().filter(|&&c| c < 50).count();

                let mut sorted = confidences.clone();
                sorted.sort_unstable();
                let median_word_conf = if word_count % 2 == 0 {
                    (sorted[word_count / 2 - 1] + sorted[word_count / 2]) / 2
                } else {
                    sorted[word_count / 2]
                };

                let p10_idx = ((word_count as f64 - 1.0) * 0.1).floor() as usize;
                let p10_word_conf = sorted[p10_idx.min(word_count - 1)];

                Some((median_word_conf, p10_word_conf, word_count, low_conf_word_count))
            }
            Ok(_) => match api.mean_text_conf() {
                Ok(mean_conf) => Some((mean_conf, mean_conf, 0usize, 0usize)),
                Err(_) => None,
            },
            Err(_) => match api.mean_text_conf() {
                Ok(mean_conf) => Some((mean_conf, mean_conf, 0usize, 0usize)),
                Err(_) => None,
            },
        }
    }
}

mod primary_read_metadata;

/// Perform OCR on an image using Tesseract.
///
/// This function handles the complete OCR pipeline:
/// 1. Image loading and preprocessing
/// 2. Tesseract initialization and configuration
/// 3. Text recognition
/// 4. Output formatting (text, markdown, hOCR, or TSV)
/// 5. Optional table detection
///
/// # Arguments
///
/// * `image_bytes` - Raw image data
/// * `config` - OCR configuration
/// * `extraction_config` - Optional extraction config for output format (markdown vs djot)
///
/// # Returns
///
/// OCR extraction result containing text and optional tables
#[cfg(test)]
pub(super) fn perform_ocr(
    image_bytes: &[u8],
    config: &TesseractConfig,
    api_pool: &Arc<TesseractApiPool>,
    extraction_config: Option<&ExtractionConfig>,
    models: &ModelContext,
    policy: ImageOcrPolicy,
) -> Result<OcrExtractionResult, OcrError> {
    perform_ocr_source(
        OcrSource::Encoded(image_bytes),
        config,
        api_pool,
        extraction_config,
        models,
        policy,
        &ReadRequest::default(),
    )
}

pub(super) fn perform_ocr_source(
    source: OcrSource<'_>,
    config: &TesseractConfig,
    api_pool: &Arc<TesseractApiPool>,
    extraction_config: Option<&ExtractionConfig>,
    models: &ModelContext,
    policy: ImageOcrPolicy,
    read: &ReadRequest,
) -> Result<OcrExtractionResult, OcrError> {
    let ci_debug_enabled = env::var_os("XBERG_CI_DEBUG").is_some();
    log_ci_debug(ci_debug_enabled, "perform_ocr:start", || {
        format!(
            "bytes={} language={} output={} use_cache={}",
            source.byte_len(),
            config.language,
            config.output_format,
            config.use_cache
        )
    });

    let _span = tracing::debug_span!(target: "xberg::ocr", "xberg.ocr.tesseract_page",
        input_bytes = source.byte_len(),
        psm = config.psm,
        language = %config.language
    )
    .entered();
    let request = OcrRequest {
        source,
        config,
        api_pool,
        extraction_config,
        models,
        policy,
        ci_debug_enabled,
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        call_allowance: read.call_allowance.as_ref(),
        security_limits: security_limits_for_ocr(config, extraction_config),
        source_raster: std::sync::OnceLock::new(),
    };

    let mut image = request.prepare_page()?;
    request.validate_engine_environment()?;
    let api = request.acquire_engine()?;
    let dictionary = api.word_dictionary();

    let PageOrientation {
        detected: detected_orientation,
        backend_rotation,
        unavailable: auto_rotate_unavailable,
        failed: auto_rotate_failed,
    } = request.orient_page(&mut image);
    // An error is never cached, and the caller keeps the read it already has. ~keep
    if read.turned_page_only && !detected_orientation.is_some_and(turns_page) {
        let reason = if auto_rotate_failed {
            "the orientation of the page could not be detected"
        } else {
            super::UPRIGHT_PAGE_REFUSAL
        };
        return Err(OcrError::ProcessingFailed(reason.to_string()));
    }
    let (ocr_image_width, ocr_image_height) = (image.width, image.height);
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    let leader_raster = request.set_page_image(&api, &mut image)?;
    #[cfg(not(all(feature = "pdf", not(target_arch = "wasm32"))))]
    request.set_page_image(&api, &mut image)?;
    drop(std::mem::take(&mut image.data));

    let recognition = request.recognize(&api, image.source_dpi)?;
    trace_tesseract_orientation_signal(
        &api,
        config,
        read,
        (ocr_image_width, ocr_image_height),
        source.retained_len(),
        image.preprocessing.as_ref(),
        &request.security_limits,
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        request.call_allowance.is_some(),
        #[cfg(not(all(feature = "pdf", not(target_arch = "wasm32"))))]
        false,
    );
    let merged_read = recognition.merged_read();
    let vertical_read = crate::ocr::table::reads_vertical_script(&config.language)
        || (merged_read.is_some()
            && recognition
                .script_retry
                .as_ref()
                .is_some_and(script_retry::Outcome::is_vertical));
    let tsv_data_for_tables = recognition.tsv_data_for_tables.as_deref();
    let table_mark_symbols = match tsv_data_for_tables {
        Some(tsv) if config.enable_table_detection && !vertical_read && tsv.contains('_') => {
            underscore_word_symbols(&api)
        }
        _ => Vec::new(),
    };

    let capture_requested = read.capture_region_hocr;
    let capture_region_hocr = !config.use_cache && capture_requested;
    if capture_requested {
        tracing::trace!(capture_region_hocr, format = %config.output_format, merged = merged_read.is_some(),
            "hOCR region capture requested");
    }
    // Region receipts keep the exact selected hOCR bytes for later source replay. ~keep
    let observe_hyphens = cfg!(feature = "pdf") && config.known_full_page_scan && !capture_requested;

    let dictionary_filter = DictionaryLineFilter {
        is_valid_word: &|text| dictionary.is_valid_word(text),
        max_invalid_ratio: crate::ocr::hocr_parser::DEFAULT_DICT_INVALID_LINE_RATIO,
    };
    let primary_output::Output {
        raw_content,
        mime_type,
        hocr_document,
        hocr_for_tables,
        dictionary_filtered_line_count,
        dictionary_kept_numeral_line_count,
        retained_hocr_confidence_stats,
        retained_hocr_read,
        merged_tsv,
        #[cfg(feature = "pdf")]
        dehyphenation_words,
        #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
        merge_inputs,
    } = read_primary_output(
        &request,
        &api,
        &dictionary_filter,
        &recognition,
        image.source_dpi,
        primary_output::Request {
            api: &api,
            config,
            extraction_config,
            dictionary_filter: &dictionary_filter,
            merged_read,
            tsv_data_for_tables,
            security_limits: &request.security_limits,
            dimensions: (ocr_image_width, ocr_image_height),
            capture_region_hocr,
            observe_hyphens,
        },
    )?;

    let mut read_metadata = primary_read_metadata::build(primary_read_metadata::PrimaryRead {
        config,
        dimensions: (ocr_image_width, ocr_image_height),
        image_preprocessing: image.image_preprocessing,
        auto_rotate_unavailable,
        auto_rotate_failed,
        dictionary_line_counts: (dictionary_filtered_line_count, dictionary_kept_numeral_line_count),
        retained_hocr_confidence_stats: retained_hocr_confidence_stats.as_ref(),
        mean_text_conf: recognition.mean_text_conf,
        word_confidence_stats: recognition.word_confidence_stats,
        detected_orientation,
        backend_rotation,
    })?;
    if let Some(outcome) = recognition.script_retry.as_ref() {
        // After the first read's confidence metadata, so the merged page reports its own. ~keep
        read_metadata.word_count =
            script_retry::record(&mut read_metadata.values, outcome).or(read_metadata.word_count);
    }

    let script_merged = merged_read.is_some();
    let merged_tsv = merged_read.map(script_retry::Merged::tsv).or(merged_tsv);
    let (content, ocr_elements) = request.read_primary_text(
        &api,
        &dictionary,
        &raw_content,
        merged_tsv.as_deref().map(|tsv| (tsv, script_merged)),
        tsv_data_for_tables,
        &mut read_metadata,
    );
    let primary_read_metadata::ReadMetadata {
        values,
        mut receipt,
        mut word_count,
    } = read_metadata;
    let mut page = PageAssembly {
        content,
        mime_type,
        metadata: values,
        tables: Vec::new(),
        ocr_elements,
        hocr_document,
        retained_hocr_read,
    };

    let detected = if config.enable_table_detection && !vertical_read {
        request.detect_tables(
            TableDetection {
                api: &api,
                tsv_data: tsv_data_for_tables.expect("table detection requires the first read's word table"),
                table_mark_symbols: &table_mark_symbols,
                dimensions: (ocr_image_width, ocr_image_height),
                apply_pix_preprocessing: image.apply_pix_preprocessing,
                #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                scale_only_source: {
                    let may_deskew = image.apply_pix_preprocessing
                        && image.preprocessing.as_ref().is_some_and(|options| options.deskew);
                    #[cfg(feature = "tokio-runtime")]
                    let observed_unrotated =
                        crate::ocr::preprocessing::geometry_evidence::current_deskew_is_scale_only();
                    #[cfg(not(feature = "tokio-runtime"))]
                    let observed_unrotated = false;
                    !may_deskew || observed_unrotated
                },
                #[cfg(feature = "pdf")]
                content: &page.content,
                hocr_for_tables: hocr_for_tables.as_deref(),
                #[cfg(feature = "pdf")]
                hocr_document: page.hocr_document.as_ref(),
                dictionary_filtered_line_count,
                #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
                merged_first_filtered: merge_inputs.as_ref().is_some_and(|inputs| inputs.first_filtered),
                #[cfg(not(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32"))))]
                merged_first_filtered: false,
                #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                leader_raster: leader_raster.as_ref(),
            },
            &mut page.metadata,
        )?
    } else {
        if vertical_read {
            tracing::debug!(
                target: "xberg::ocr::tables",
                language = %config.language,
                "vertical-script read: text columns are not table columns; keeping the page as text"
            );
        }
        DetectedTables::empty()
    };
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    drop(leader_raster);

    page.tables = detected.tables;
    word_count = request
        .restore_rejected_regions(
            &mut page,
            &dictionary_filter,
            &detected.rejected_regions,
            hocr_for_tables.as_deref(),
        )
        .or(word_count);
    receipt.retained_word_count = crate::ocr_receipt::RetainedWordCount::Recorded(word_count);
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    let rebuilt_merge = !detected.fully_claimed
        && merge_inputs.as_ref().is_some_and(|inputs| {
            rebuild_merged_page(
                &mut page,
                inputs,
                &dictionary_filter,
                &detected.rejected_regions,
                &detected.mark_words,
            )
        });
    #[cfg(not(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32"))))]
    let rebuilt_merge = false;
    if !rebuilt_merge {
        request.publish_table_rows(
            &mut page,
            hocr_for_tables.as_deref(),
            detected.fully_claimed,
            dictionary_filtered_line_count,
            tsv_data_for_tables,
            &detected.mark_words,
        );
    }
    request.adopt_inline_tables(&mut page, tsv_data_for_tables);
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    if merge_inputs.is_some()
        && let Some(document) = page.hocr_document.as_mut()
    {
        segmentation_retry::drop_lines_without_table(document, &page.tables);
    }
    #[cfg(feature = "pdf")]
    request.join_scanned_wraps(
        &mut page,
        dehyphenation_words.as_deref(),
        (ocr_image_width, ocr_image_height),
        detected.fully_claimed,
        &raw_content,
    );
    request.verify_hocr_receipt(&mut page, (ocr_image_width, ocr_image_height), capture_region_hocr);

    drop(api);

    Ok(OcrExtractionResult {
        content: page.content,
        mime_type: page.mime_type,
        metadata: page.metadata,
        tables: page.tables,
        ocr_elements: page.ocr_elements,
        internal_document: page.hocr_document,
        raw_ocr_source_frame: image.raw_ocr_source_frame,
        retained_hocr_read: page.retained_hocr_read,
        read_receipt: Some(receipt),
    })
}

fn trace_tesseract_orientation_signal(
    api: &TesseractAPI,
    config: &TesseractConfig,
    read: &ReadRequest,
    dimensions: (u32, u32),
    retained_source_bytes: usize,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    security_limits: &SecurityLimits,
    call_allowance_attached: bool,
) {
    if env::var_os("XBERG_CI_TESSERACT_ORIENTATION_TRACE").is_none() {
        return;
    }
    let candidate = recognition_orientation::unanimous_orientation(api, dimensions, security_limits.max_iterations);
    let retry_bytes = u64::from(dimensions.0)
        .checked_mul(u64::from(dimensions.1))
        .and_then(|pixels| pixels.checked_mul(u64::from(RGB_BYTES_PER_PIXEL)));
    let known_peak =
        native_image_budget::known_phase_peak(dimensions.0, dimensions.1, retained_source_bytes, preprocessing)
            .ok()
            .flatten();
    let retry_peak = known_peak.and_then(|peak| retry_bytes.and_then(|extra| peak.checked_add(extra)));
    let retry_budget_fits = retry_peak.is_some_and(|peak| peak <= security_limits.max_content_size as u64);
    eprintln!(
        "xberg-tesseract-orientation-signal page={} model_feature={} model_requested={} turn_only={} psm={} output={} width={} height={} unanimous={} orientation={} retry_peak_bytes={} retry_budget_fits={} call_allowance_attached={}",
        config.page_number,
        cfg!(auto_rotate),
        config.auto_rotate,
        read.turned_page_only,
        config.psm,
        config.output_format,
        dimensions.0,
        dimensions.1,
        candidate.is_some(),
        candidate.map_or(-1, |orientation| orientation as i32),
        retry_peak.map_or_else(|| "unknown".to_string(), |peak| peak.to_string()),
        retry_budget_fits,
        call_allowance_attached,
    );
}

/// The inputs of one `perform_ocr` call: they stay fixed for every phase of the page.
struct OcrRequest<'a> {
    source: OcrSource<'a>,
    config: &'a TesseractConfig,
    api_pool: &'a Arc<TesseractApiPool>,
    extraction_config: Option<&'a ExtractionConfig>,
    models: &'a ModelContext,
    policy: ImageOcrPolicy,
    ci_debug_enabled: bool,
    security_limits: SecurityLimits,
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    call_allowance: Option<&'a crate::security::OcrCallAllowance>,
    /// The decoded source page, shared by retries that need original pixels.
    source_raster: std::sync::OnceLock<Option<image::RgbImage>>,
}

/// The default scan policy is eligible only when no preprocessing was requested.
fn automatic_faint_scan(
    config: &TesseractConfig,
    options: &crate::types::ImagePreprocessingConfig,
    source_dpi: i32,
) -> bool {
    config.known_full_page_scan
        && config.preprocessing.is_none()
        && config.tessdata_model == crate::core::config::TessdataModel::Fast
        && config.language == "eng"
        && options.binarization_method.eq_ignore_ascii_case("otsu")
        && !options.invert_colors
        && !options.denoise
        && !options.contrast_enhance
        && !options.normalize_shaded_rows
        && (75..=600).contains(&source_dpi)
}

impl OcrRequest<'_> {
    /// Prepare the raster Tesseract will recognize, under the request's security limits.
    fn prepare_page(&self) -> Result<PreparedOcrImage, OcrError> {
        let span = tracing::trace_span!(target: "xberg::ocr", "xberg.ocr.prepare",
            width = tracing::field::Empty,
            height = tracing::field::Empty,
            source_dpi = tracing::field::Empty,
            preprocessing = tracing::field::Empty
        );
        let _entered = span.enter();
        let images_config = self
            .extraction_config
            .and_then(|extraction_config| extraction_config.images.as_ref());
        encoded_image::prepare_source(
            (self.source.encoded(), self.source.raw()),
            &self.security_limits,
            self.config,
            images_config,
            self.ci_debug_enabled,
            self.policy == ImageOcrPolicy::BoundedInferredUpscale,
        )
        .map(|mut image| {
            image.source_dpi = image.source_dpi.max(MIN_SOURCE_DPI);
            span.record("width", image.width);
            span.record("height", image.height);
            span.record("source_dpi", image.source_dpi);
            span.record("preprocessing", image.apply_pix_preprocessing);
            image
        })
        .map_err(|error| OcrError::ImageProcessingFailed(error.to_string()))
    }

    /// Report the tessdata directory and engine version, and reject a language with no
    /// traineddata there.
    fn validate_engine_environment(&self) -> Result<(), OcrError> {
        let tessdata_path = &self.models.directory;

        log_ci_debug(self.ci_debug_enabled, "tessdata", || {
            let path_preview = env::var_os("PATH").map(|paths| {
                env::split_paths(&paths)
                    .take(6)
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let resolved_exists = !tessdata_path.is_empty() && std::path::Path::new(tessdata_path).exists();

            format!(
                "env={:?} resolved={} exists={} path_preview={:?}",
                env::var("TESSDATA_PREFIX").ok(),
                if tessdata_path.is_empty() {
                    "unset"
                } else {
                    tessdata_path
                },
                resolved_exists,
                path_preview
            )
        });

        log_ci_debug(self.ci_debug_enabled, "tesseract_version", || {
            format!("version={}", TesseractAPI::version())
        });

        validate_language_and_traineddata(&self.config.language, tessdata_path)
    }

    /// Take an engine for the page's language and configure it for this read.
    fn acquire_engine(&self) -> Result<TesseractApiLease, OcrError> {
        let config = self.config;
        let api = self.api_pool.checkout(self.models, &config.language, config.oem)?;

        log_ci_debug(self.ci_debug_enabled, "init", || {
            format!("language={} datapath='{}'", config.language, self.models.directory)
        });

        if self.ci_debug_enabled {
            match api.get_available_languages() {
                Ok(languages) => {
                    log_ci_debug(self.ci_debug_enabled, "available_languages", move || {
                        let preview = languages.iter().take(10).cloned().collect::<Vec<_>>();
                        format!("count={} preview={:?}", languages.len(), preview)
                    });
                }
                Err(err) => {
                    log_ci_debug(self.ci_debug_enabled, "available_languages_error", move || {
                        format!("error={:?}", err)
                    });
                }
            }
        }

        let psm_mode = TessPageSegMode::from_int(config.psm as i32);
        let psm_result = api.set_page_seg_mode(psm_mode);
        log_ci_debug(self.ci_debug_enabled, "set_psm", || match &psm_result {
            Ok(_) => format!("mode={}", config.psm),
            Err(err) => format!("error={:?}", err),
        });
        psm_result.map_err(|e| OcrError::InvalidConfiguration(format!("Failed to set PSM mode: {}", e)))?;

        apply_tesseract_variables(&api, config)?;
        Ok(api)
    }

    /// Rotate the raster to the detected orientation when `auto_rotate` is on, and report what
    /// happened.
    fn orient_page(&self, image: &mut PreparedOcrImage) -> PageOrientation {
        let config = self.config;
        #[cfg(not(auto_rotate))]
        let _ = image;
        // Only (degrees, confidence): the ONNX PP-LCNet orientation classifier used
        // here has no script-detection capability, unlike Tesseract's own
        // `DetectOrientationScript()`/OSD, which this crate does not call (#184).
        let mut orientation = PageOrientation::default();
        let auto_rotate_enabled = auto_rotate_requested(config);

        // Recorded into `metadata` below (once `metadata` exists) under the
        // `auto_rotate_unavailable` key, mirroring `pre_formatted` and
        // `word_iterator_skipped_count`: `OcrExtractionResult` has no dedicated
        // warnings field, so `TesseractBackend` reads this key back out and turns
        // it into a `ProcessingWarning` the caller actually sees (#309). Without
        // it, a user's explicit `auto_rotate = true` silently does nothing on a
        // build without the `auto-rotate` feature.
        orientation.unavailable = is_auto_rotate_requested_but_unavailable(auto_rotate_enabled);

        #[cfg(not(auto_rotate))]
        if auto_rotate_enabled {
            tracing::warn!(
                "auto_rotate requested but the `auto-rotate` feature is not compiled in; skipping orientation detection"
            );
        }

        #[cfg(auto_rotate)]
        if auto_rotate_enabled {
            match auto_rotate_rgb(
                &mut image.data,
                &mut image.width,
                &mut image.height,
                RGB_BYTES_PER_PIXEL,
                self.ci_debug_enabled,
            ) {
                Ok(applied) => orientation = applied,
                Err(error) => {
                    tracing::warn!(%error, "Orientation detection failed, proceeding without rotation");
                    orientation.failed = true;
                }
            }
        }

        orientation
    }

    /// Admit optional work only alongside the already admitted default scan raster.
    fn admit_faint_strokes(&self, image: &PreparedOcrImage, options: &crate::types::ImagePreprocessingConfig) -> bool {
        if !automatic_faint_scan(self.config, options, image.source_dpi) {
            return false;
        }
        let baseline =
            native_image_budget::known_phase_peak(image.width, image.height, self.source.retained_len(), Some(options))
                .ok()
                .flatten();
        let spare_capacity = image.data.capacity().saturating_sub(image.data.len()) as u64;
        let limit = self.security_limits.max_content_size as u64;
        let extra = crate::ocr::preprocessing::faint_strokes::extra_bytes(image.width, image.height);
        baseline
            .and_then(|peak| peak.checked_add(spare_capacity))
            .and_then(|peak| limit.checked_sub(peak))
            .zip(extra)
            .is_some_and(|(available, required)| required <= available)
            && self.models.is_pinned_fast_english()
    }

    /// Preprocess the page into the Leptonica image Tesseract reads, falling back to the raw
    /// raster whenever preprocessing fails.
    fn process_pix(&self, image: &mut PreparedOcrImage) -> Option<xberg_tesseract::Pix> {
        let preprocessing = image.preprocessing.as_ref()?;
        if !image.apply_pix_preprocessing {
            return None;
        }
        let _span =
            tracing::trace_span!(target: "xberg::ocr", "xberg.ocr.preprocess", width = image.width, height = image.height).entered();
        if self.admit_faint_strokes(image, preprocessing) {
            let result = crate::ocr::preprocessing::preprocess_rgb_with_faint_strokes(
                &image.data,
                image.width,
                image.height,
                preprocessing,
                image.source_dpi as u32,
            );
            return match result {
                Ok((processed, failed)) => {
                    if failed {
                        self.models.invalidate_preprocessing();
                    }
                    Some(processed)
                }
                Err(error) => {
                    self.models.invalidate_preprocessing();
                    tracing::debug!(%error, "Leptonica preprocessing failed; using raw image");
                    None
                }
            };
        }
        // A gray raster on the contrast policy takes the 8-bit route, which frees the RGB (the
        // workspace model's `known_gray_phase_peak`); anything else keeps the colour path. ~keep
        if native_image_budget::releases_source_rgb(preprocessing)
            && crate::ocr::preprocessing::rgb_is_gray(&image.data)
        {
            match crate::ocr::preprocessing::preprocess_gray_contrast(
                &mut image.data,
                image.width,
                image.height,
                preprocessing,
            ) {
                Ok(processed) => Some(processed),
                Err(error) => {
                    tracing::debug!(%error, "Leptonica gray preprocessing failed; using raw image");
                    None
                }
            }
        } else {
            match crate::ocr::preprocessing::preprocess_rgb(&image.data, image.width, image.height, preprocessing) {
                Ok(processed) => Some(processed),
                Err(error) => {
                    tracing::debug!(%error, "Leptonica preprocessing failed; using raw image");
                    None
                }
            }
        }
    }

    /// Hand the page raster to the engine, report its resolution, and return the leader raster the
    /// PDF full-scan table proof keeps when it can hold it.
    fn set_page_image(
        &self,
        api: &TesseractAPI,
        image: &mut PreparedOcrImage,
    ) -> Result<Option<xberg_tesseract::Pix>, OcrError> {
        let processed_pix = self.process_pix(image);
        if let Some(ref pix) = processed_pix {
            api.set_image_2(pix)
                .map_err(|error| OcrError::ProcessingFailed(format!("Failed to set preprocessed image: {error}")))?;
        } else {
            let raw_peak =
                native_image_budget::known_phase_peak(image.width, image.height, self.source.retained_len(), None)
                    .map_err(|error| OcrError::ImageProcessingFailed(error.to_string()))?;
            if raw_peak.is_some_and(|peak| peak > self.security_limits.max_content_size as u64) {
                return Err(OcrError::ImageProcessingFailed(format!(
                    "OCR raw image workspace exceeds security_limits.max_content_size ({} bytes). \
                     Raise security_limits.max_content_size",
                    self.security_limits.max_content_size,
                )));
            }
            let bytes_per_line = image.width * RGB_BYTES_PER_PIXEL;
            api.set_image(
                &image.data,
                image.width as i32,
                image.height as i32,
                RGB_BYTES_PER_PIXEL as i32,
                bytes_per_line as i32,
            )
            .map_err(|error| OcrError::ProcessingFailed(format!("Failed to set image: {error}")))?;
        }
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        let leader_raster = processed_pix.filter(|pix| {
            self.config.known_full_page_scan
                && self.config.psm == TessPageSegMode::PSM_SPARSE_TEXT as u8
                && self.config.enable_table_detection
                && self.config.output_format == "markdown"
                && full_scan_table::uses_default_table_thresholds(self.config)
                && full_scan_table::can_hold_leader_raster(
                    pix,
                    (image.width, image.height),
                    self.source.retained_len(),
                    image.preprocessing.as_ref(),
                    &self.security_limits,
                )
        });
        #[cfg(not(all(feature = "pdf", not(target_arch = "wasm32"))))]
        let leader_raster: Option<xberg_tesseract::Pix> = {
            drop(processed_pix);
            None
        };

        api.set_source_resolution(image.source_dpi)
            .map_err(|error| OcrError::ProcessingFailed(format!("Failed to set source resolution: {error}")))?;

        log_ci_debug(self.ci_debug_enabled, "set_image", || {
            format!(
                "width={} height={} bytes_per_pixel={} source_dpi={}",
                image.width, image.height, RGB_BYTES_PER_PIXEL, image.source_dpi
            )
        });

        Ok(leader_raster)
    }

    /// Recognize the page and report what the read and its optional script retry produced.
    fn recognize(&self, api: &TesseractAPI, source_dpi: i32) -> Result<Recognition, OcrError> {
        let config = self.config;
        #[cfg(all(test, feature = "pdf", feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]
        crate::ocr::tesseract_backend::read_counter::record_recognition(config);
        recognize_until_stop(api)
            .map_err(|e| OcrError::ProcessingFailed(format!("Failed to recognize text: {}", e)))?;

        let mean_text_conf = api.mean_text_conf().unwrap_or(-1);

        log_ci_debug(self.ci_debug_enabled, "recognize", || {
            format!("completed mean_text_conf={}", mean_text_conf)
        });

        let word_confidence_stats = read_native_word_confidence_stats(api, config.output_format.as_str());

        let mut tsv_data_for_tables = if config.enable_table_detection || config.output_format == "tsv" {
            Some(
                api.get_tsv_text(0)
                    .map_err(|e| OcrError::ProcessingFailed(format!("Failed to extract TSV: {}", e)))?,
            )
        } else {
            None
        };
        let script_retry = self.run_script_retry(api, mean_text_conf, source_dpi, tsv_data_for_tables.as_deref());
        tsv_data_for_tables = table_tsv(tsv_data_for_tables, merged_read(script_retry.as_ref()));

        Ok(Recognition {
            mean_text_conf,
            word_confidence_stats,
            tsv_data_for_tables,
            script_retry,
        })
    }

    /// Repeat the page with a script-specific model when the first read suggests the page is not in
    /// the configured language, unless an extraction stop arrived first.
    fn run_script_retry(
        &self,
        api: &TesseractAPI,
        mean_text_conf: i32,
        source_dpi: i32,
        first_read_tsv: Option<&str>,
    ) -> Option<script_retry::Outcome> {
        let config = self.config;
        if crate::core::extractor::cacheability::ocr_stop_requested() {
            return None;
        }
        let retry_models = self.models.retry_models(config, f64::from(mean_text_conf), || {
            script_retry::first_read_suggests_han(api, first_read_tsv)
                || script_retry::first_read_suggests_vertical_japanese(api, first_read_tsv, config)
        })?;
        let pass = script_retry::Pass {
            config,
            source_dpi,
            pool: self.api_pool.retry(),
        };
        retry_with_tsv(
            self.models,
            first_read_tsv,
            || {
                api.get_tsv_text(0).map_err(|error| {
                    OcrError::ProcessingFailed(format!("Failed to extract first-pass TSV for script retry: {error}"))
                })
            },
            |tsv| {
                script_retry::run(
                    api,
                    tsv,
                    &pass,
                    &retry_models,
                    || self.models.khmer_retry_is_current(config),
                    |model| {
                        if model == script_retry::VERTICAL_JAPANESE_MODEL {
                            self.models.vertical_retry_is_current(config)
                        } else {
                            finish_script_retry(Some(()), |_| true, self.models, config).is_some()
                        }
                    },
                    |model, error| {
                        if model == script_retry::KHMER_MODEL {
                            self.models.invalidate_khmer_cache(&error);
                        } else if model == script_retry::VERTICAL_JAPANESE_MODEL {
                            self.models.invalidate_vertical_cache(&error);
                        } else {
                            self.models.invalidate_han_cache(&error);
                        }
                    },
                )
            },
        )
    }

    /// Turn the first read's raw output into page text and OCR elements, recording the iterator
    /// counters in `metadata`. `merged` is the word table of a merged page and whether the script
    /// retry made it.
    fn read_primary_text(
        &self,
        api: &TesseractAPI,
        dictionary: &WordDictionary<'_>,
        raw_content: &str,
        merged: Option<(&str, bool)>,
        tsv_data_for_tables: Option<&str>,
        read_metadata: &mut primary_read_metadata::ReadMetadata,
    ) -> (String, Option<Vec<OcrElement>>) {
        let metadata = &mut read_metadata.values;
        let word_count = &mut read_metadata.word_count;
        let config = self.config;
        let merged_tsv = merged.map(|(tsv, _)| tsv);
        let script_merged = merged.is_some_and(|(_, script)| script);
        let content = strip_control_characters(raw_content).into_owned();
        let retained_text = (config.output_format == "text").then_some(content.as_str());
        let iterator_extraction = if script_merged {
            // The first engine holds only the first read; the merged elements come from the word
            // table below. ~keep
            Err(OcrError::ProcessingFailed(
                "merged read has no result iterator".to_string(),
            ))
        } else {
            extract_elements_via_iterator(
                api,
                dictionary,
                config.page_number,
                config.min_confidence,
                retained_text,
            )
        };
        let mut ocr_elements = None;
        if let Ok(extraction) = &iterator_extraction
            && let Some(stats) = extraction.retained_text_confidence_stats.as_ref()
        {
            *word_count = Some(insert_retained_word_confidence_metadata(metadata, stats));
        }
        match iterator_extraction {
            // The first engine holds only the first read of a merged page. ~keep
            Ok(extraction) if merged_tsv.is_none() && !extraction.elements.is_empty() => {
                #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                crate::ocr::preprocessing::geometry_evidence::record_word_inventory(
                    crate::ocr::preprocessing::geometry_evidence::WordInventory {
                        count: extraction.iterator_word_count,
                        skipped: extraction.skipped_words,
                    },
                );
                insert_word_iterator_skipped_count_metadata(metadata, extraction.skipped_words);
                if extraction.non_text_block_word_count > 0 {
                    metadata.insert(
                        "non_text_block_word_count".to_string(),
                        serde_json::Value::Number(extraction.non_text_block_word_count.into()),
                    );
                }
                if let Some(ratio) = extraction.dict_invalid_word_ratio {
                    metadata.insert(
                        crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY.to_string(),
                        serde_json::Value::Number(
                            serde_json::Number::from_f64(ratio).unwrap_or(serde_json::Number::from(0)),
                        ),
                    );
                }
                ocr_elements = Some(extraction.elements);
            }
            first_read => {
                if let Some(tsv_data) = merged_tsv.or(tsv_data_for_tables) {
                    let mut elements = parse_tsv_to_elements(tsv_data, config.min_confidence, config.page_number);
                    if !script_merged && merged_tsv.is_some() {
                        let first_read = first_read.map(|extraction| extraction.elements).unwrap_or_default();
                        iterator_elements::describe_merged_words(&mut elements, &first_read);
                    }
                    // The words of a page merged from two segmentations are more than the first read
                    // counted; the script retry records its own count. ~keep
                    if !script_merged && merged_tsv.is_some() && word_count.is_some() {
                        let words = elements.iter().filter(|element| element.level == OcrElementLevel::Word);
                        *word_count = Some(publish_word_count(metadata, words.count()));
                    }
                    // A page merged from two segmentations is still one engine's language, so its
                    // dictionary judges the merged words. ~keep
                    if !script_merged
                        && merged_tsv.is_some()
                        && let Some(ratio) = invalid_ratio_of_texts(
                            elements
                                .iter()
                                .filter(|element| element.level == OcrElementLevel::Word)
                                .map(|element| element.text.as_str()),
                            |text| dictionary.is_valid_word(text),
                        )
                        && let Some(ratio) = serde_json::Number::from_f64(ratio)
                    {
                        metadata.insert(
                            crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY.to_string(),
                            serde_json::Value::Number(ratio),
                        );
                    }
                    if !elements.is_empty() {
                        ocr_elements = Some(elements);
                    }
                }
            }
        }
        (content, ocr_elements)
    }

    /// Reconstruct the page's tables from its word table, recording the counts in `metadata`.
    fn detect_tables(
        &self,
        detection: TableDetection<'_>,
        metadata: &mut HashMap<String, serde_json::Value>,
    ) -> Result<DetectedTables, OcrError> {
        self.detect_tables_until(detection, metadata, &|| {
            crate::core::extractor::cacheability::ocr_stop_requested()
        })
    }

    /// [`Self::detect_tables`] with the stop decision injected, so a test can stop between table
    /// regions without racing a deadline. A stopped table phase returns whatever it finished and
    /// records that the page's remaining tables were omitted.
    fn detect_tables_until(
        &self,
        detection: TableDetection<'_>,
        metadata: &mut HashMap<String, serde_json::Value>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<DetectedTables, OcrError> {
        let config = self.config;
        let mut detected = DetectedTables::empty();
        let tsv_data = detection.tsv_data;
        let mut skipped_for_stop = false;

        let words = if stopped() {
            skipped_for_stop = true;
            TableWords {
                words: Vec::new(),
                read_boxes: Vec::new(),
            }
        } else {
            extract_table_words_from_tsv(tsv_data, config.table_min_confidence, detection.table_mark_symbols)?
        };

        let recognition_orientation::Oriented {
            tables: oriented,
            page_down,
            turned,
        } = if stopped() {
            skipped_for_stop = true;
            recognition_orientation::Oriented {
                tables: None,
                page_down: false,
                turned: false,
            }
        } else {
            recognition_orientation::tables(
                detection.api,
                tsv_data,
                &words,
                config,
                detection.dimensions,
                &self.security_limits,
            )
        };
        if page_down {
            metadata.insert(
                crate::ocr_metadata_keys::OCR_RECOGNITION_PAGE_DOWN_METADATA_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        if turned {
            metadata.insert(
                crate::ocr_metadata_keys::OCR_RECOGNITION_PAGE_TURNED_METADATA_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        let regions = if oriented.is_some() {
            Vec::new()
        } else if stopped() {
            skipped_for_stop = true;
            Vec::new()
        } else {
            table_regions(&words)
        };
        let single_region = regions.len() == 1;
        // The tables of a turned read are not built from the words of this read at their places. ~keep
        detected.text_not_of_region = oriented.is_some();
        detected.tables.extend(oriented.into_iter().flatten());
        for (region_index, region) in regions.into_iter().enumerate() {
            if stopped() {
                skipped_for_stop = true;
                break;
            }
            let outcome = self.build_region_table(
                region_index,
                region,
                &detection,
                single_region,
                &words.read_boxes,
                stopped,
            );
            detected.fully_claimed |= outcome.claims_page;
            if let Some(read_boxes) = outcome.rejected_boxes {
                detected.rejected_regions.push(read_boxes);
            }
            detected.mark_words.extend(outcome.mark_words);
            detected.text_not_of_region |= outcome.table.is_some() && outcome.text_not_of_region;
            detected.tables.extend(outcome.table);
            if outcome.stopped_during_recovery {
                skipped_for_stop = true;
                break;
            }
        }
        if detected.text_not_of_region {
            tracing::debug!(
                target: "xberg::ocr::tables",
                page = config.page_number,
                "OCR table cells can hold text that is not a word of their region; the tables record no words"
            );
            metadata.insert(
                crate::ocr_metadata_keys::OCR_TABLE_TEXT_NOT_OF_REGION_METADATA_KEY.to_string(),
                serde_json::Value::Bool(true),
            );
        }
        if skipped_for_stop {
            let stop_token = crate::core::extractor::cacheability::ocr_stop_token();
            if stop_token.as_ref().is_none_or(|token| token.time_limit_reached()) {
                if let Some(token) = stop_token {
                    token.note_stage_cut();
                }
                metadata.insert(
                    crate::ocr_metadata_keys::OCR_TABLE_DETECTION_STOPPED_METADATA_KEY.to_string(),
                    serde_json::Value::Number(config.page_number.into()),
                );
            }
        }

        // Real count, not hardcoded to at-most-one (#177): a page can contain
        // several independent tables separated by prose.
        metadata.insert(
            "table_count".to_string(),
            serde_json::Value::Number(detected.tables.len().into()),
        );
        metadata.insert(
            "tables_detected".to_string(),
            serde_json::Value::Number(detected.tables.len().into()),
        );
        if let Some(first) = detected.tables.first() {
            metadata.insert(
                "table_rows".to_string(),
                serde_json::Value::Number(first.cells.len().into()),
            );
            metadata.insert(
                "table_cols".to_string(),
                serde_json::Value::Number(first.cells.first().map_or(0, Vec::len).into()),
            );
        }
        Ok(detected)
    }

    /// Reconstruct one candidate table region into a table, or decide that it stays text.
    fn build_region_table(
        &self,
        region_index: usize,
        mut region: TableRegion,
        detection: &TableDetection<'_>,
        single_region: bool,
        page_read_boxes: &[HocrWord],
        stopped: &dyn Fn() -> bool,
    ) -> RegionOutcome {
        #[cfg(not(feature = "pdf"))]
        let _ = single_region;
        #[cfg(not(all(feature = "pdf", not(target_arch = "wasm32"))))]
        let _ = (page_read_boxes, stopped);
        let mut outcome = RegionOutcome::default();
        #[cfg(feature = "pdf")]
        if self.config.known_full_page_scan {
            region.detach_leading_prose(self.config.table_row_threshold_ratio);
        }
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        if self.policy == ImageOcrPolicy::ImplicitStandaloneSparseRows
            && !self.config.known_full_page_scan
            && full_scan_table::uses_default_table_thresholds(self.config)
            && let Some((header, labels)) = region.incomplete_grid_below_prose(self.config.table_row_threshold_ratio)
        {
            if single_region && detection.scale_only_source {
                let recovery_stopped = std::cell::Cell::new(false);
                let stop_recovery = || {
                    let observed = recovery_stopped.get() || stopped();
                    recovery_stopped.set(observed);
                    observed
                };
                outcome.table =
                    self.recover_ruled_counts(header, &labels, page_read_boxes, detection.dimensions, &stop_recovery);
                // Count cells come from crop reads and cannot certify ownership of the original words. ~keep
                outcome.text_not_of_region = outcome.table.is_some();
                // The worker can hit its deadline in decoding or an engine call that returned
                // no crop without invoking the table-phase callback itself. ~keep
                outcome.stopped_during_recovery = outcome.table.is_none() && stop_recovery();
            }
            tracing::debug!(
                target: "xberg::ocr::tables",
                region_index,
                ruled_counts_recovered = outcome.table.is_some(),
                "Preserving prose above the standalone table as text"
            );
            if (detection.dictionary_filtered_line_count > 0 && detection.hocr_for_tables.is_some())
                || detection.merged_first_filtered
            {
                outcome.rejected_boxes = Some(region.read_boxes);
            }
            return outcome;
        }
        let small_candidate = region.words.len() < MIN_TABLE_CANDIDATE_WORDS;
        let Some(mark_words) = self.keep_region_candidate(region_index, &mut region) else {
            return outcome;
        };
        let Some((table, took_second_read_word)) = self.reconstruct_region_table(region_index, &mut region, detection)
        else {
            return outcome;
        };
        // A below-minimum candidate must retain its two-by-two proof after reconstruction.
        if small_candidate
            && (table.len() != 2
                || table.iter().any(|row| row.len() != 2)
                || !is_small_aligned_value_grid(&region.words, self.config.table_row_threshold_ratio))
        {
            return outcome;
        }

        let mut claims_page = false;
        let mut of_whole_scan = false;
        let verdict = accept_region_cells(table, |table| {
            #[cfg(feature = "pdf")]
            let grid = self.prove_region_grid(table, &region, detection, single_region, small_candidate);
            #[cfg(not(feature = "pdf"))]
            let grid = RegionGrid {
                cells: Some(table),
                claims_page: false,
                of_whole_scan: false,
            };
            claims_page = grid.claims_page;
            of_whole_scan = grid.of_whole_scan;
            grid.cells
        });
        let cleaned = match verdict {
            RegionCells::Table(cells) => cells,
            RegionCells::Empty | RegionCells::Unproven => return outcome,
            RegionCells::NoGrid => {
                tracing::debug!(
                    target: "xberg::ocr::tables",
                    region_index,
                    "OCR table region has no row or column that relates two cells; keeping it as text"
                );
                if (detection.dictionary_filtered_line_count > 0 && detection.hocr_for_tables.is_some())
                    || detection.merged_first_filtered
                {
                    outcome.rejected_boxes = Some(region.read_boxes);
                }
                return outcome;
            }
        };

        let markdown_table = table_to_markdown(&cleaned);
        outcome.claims_page = claims_page;
        // The cleaning of a table can change the text of a word: a dash glyph becomes a hyphen, a sign
        // joins its number. The changed text could take the place of another word of the read.
        // A later step can add a dot leader of the same row to a cell. The record of the table is
        // made after that step, from the final cells, so it holds the leader or is not complete. ~keep
        let cleaning_changed_a_word = !recognition_orientation::exact_inventory(&region.words, &cleaned);
        outcome.text_not_of_region = took_second_read_word || of_whole_scan || cleaning_changed_a_word;
        outcome.mark_words = mark_words;
        outcome.table = Some(OcrTable {
            cells: cleaned,
            markdown: markdown_table,
            page_number: self.config.page_number,
            bounding_box: Some(region.bounding_box()),
        });
        outcome
    }

    /// Reconstruct a region's words into its oriented table, or `None` when it reads as no cells.
    fn reconstruct_region_table(
        &self,
        region_index: usize,
        region: &mut TableRegion,
        detection: &TableDetection<'_>,
    ) -> Option<(Vec<Vec<String>>, bool)> {
        let config = self.config;
        let (width, height) = detection.dimensions;
        let bounds = word_region_bounds(&region.words);
        let word_preview: String = region
            .words
            .iter()
            .take(12)
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(200)
            .collect();

        let (mut table, mut column_positions, mut caption_dropped) =
            reconstruct_cleaned_table_with_caption(&region.words, config);
        let retry_region = quantity_retry_candidate(&region.words, &table, &column_positions, config, (width, height));
        let recovered = self.recover_region_quantity(retry_region.as_ref(), detection);
        // A recovered quantity is a word of a second read. The lines of the first read do not hold it. ~keep
        let took_second_read_word = recovered.is_some();
        if let Some(recovered) = recovered {
            region.push(recovered);
            (table, column_positions, caption_dropped) = reconstruct_cleaned_table_with_caption(&region.words, config);
        }
        if caption_dropped {
            region.drop_leading_row(config.table_row_threshold_ratio);
        }
        orient_table_for_reading_order(&mut table, &mut column_positions, &region.words);
        tracing::debug!(
            target: "xberg::ocr::tables",
            region_index,
            word_count = region.words.len(),
            left = bounds.left,
            top = bounds.top,
            right = bounds.right,
            bottom = bounds.bottom,
            word_preview = %word_preview,
            raw_rows = table.len(),
            raw_cols = table.first().map_or(0, Vec::len),
            "OCR table region reconstructed"
        );

        (!table.is_empty() && !table[0].is_empty()).then_some((table, took_second_read_word))
    }

    /// Apply the region's size and semantic gates, keeping only regions worth reconstructing. A
    /// kept region returns the words dropped from it as marks.
    fn keep_region_candidate(&self, region_index: usize, region: &mut TableRegion) -> Option<Vec<HocrWord>> {
        let config = self.config;
        if region.words.len() < MIN_TABLE_CANDIDATE_WORDS
            && !is_small_aligned_value_grid(&region.words, config.table_row_threshold_ratio)
        {
            tracing::debug!(
                target: "xberg::ocr::tables",
                region_index,
                word_count = region.words.len(),
                min_required = MIN_TABLE_CANDIDATE_WORDS,
                "OCR table region skipped: below MIN_TABLE_CANDIDATE_WORDS"
            );
            return None;
        }
        // The minimum above counts every word Tesseract read, before shading marks are
        // dropped, so a dropped mark changes a table's cells but never whether a table is
        // attempted at all (GH#1858). ~keep
        let mark_words = region.drop_shading_marks(config.table_row_threshold_ratio);
        if config
            .preprocessing
            .as_ref()
            .is_some_and(|preprocessing| preprocessing.normalize_shaded_rows)
        {
            region.drop_normalized_band_edge_glyphs();
        }
        if !has_semantic_ocr_table_content(&region.words) {
            tracing::debug!(
                target: "xberg::ocr::tables",
                region_index,
                word_count = region.words.len(),
                "OCR table region skipped: insufficient semantic content"
            );
            return None;
        }
        Some(mark_words)
    }

    /// Recover a blank quantity cell the first read dropped, from the engine or the source raster.
    fn recover_region_quantity(
        &self,
        retry_region: Option<&QuantityRetryRegion>,
        detection: &TableDetection<'_>,
    ) -> Option<HocrWord> {
        let retry_region = retry_region?;
        let (width, height) = detection.dimensions;
        recover_blank_quantity_word(detection.api, self.config, Some(retry_region), width, height).or_else(|| {
            if !detection.apply_pix_preprocessing {
                return None;
            }
            recover_blank_quantity_from_source(
                || self.source_raster(),
                self.config,
                retry_region,
                width,
                height,
                self.api_pool.retry(),
                self.models,
            )
        })
    }

    fn source_raster(&self) -> Option<&image::RgbImage> {
        self.source_raster
            .get_or_init(|| match self.source {
                OcrSource::Encoded(bytes) => crate::extraction::image::load_image_for_ocr(bytes, &self.security_limits)
                    .ok()
                    .map(image::DynamicImage::into_rgb8),
                OcrSource::Rgb(raw) => {
                    // The working copy is admitted before it exists, as a decode is. ~keep
                    let copy = u64::try_from(raw.pixels.len()).unwrap_or(u64::MAX);
                    crate::extraction::image_decode::validate_image_live_bytes(
                        raw.width,
                        raw.height,
                        0,
                        copy,
                        &self.security_limits,
                    )
                    .ok()
                    .and_then(|()| image::RgbImage::from_raw(raw.width, raw.height, raw.pixels.to_vec()))
                }
            })
            .as_ref()
    }

    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    fn recover_ruled_counts(
        &self,
        header: [&HocrWord; 2],
        labels: &[&HocrWord],
        page_read_boxes: &[HocrWord],
        dimensions: (u32, u32),
        stopped: &dyn Fn() -> bool,
    ) -> Option<OcrTable> {
        if stopped()
            || self.config.auto_rotate
            || self.config.preprocessing.is_some()
            || !header[1].text.eq_ignore_ascii_case("count")
            || !ruled_count_grid::fits_cell_budget(labels.len(), self.security_limits.max_table_cells)
        {
            return None;
        }
        let source = self.source_raster()?;
        let grid = ruled_count_grid::CountGrid::prove(
            source,
            dimensions,
            ruled_count_grid::CountWords { header, labels },
            page_read_boxes,
            &self.security_limits,
            stopped,
        )?;
        let live_source = u64::try_from(source.as_raw().len()).ok()?;
        for crop in grid.crops.iter().flatten() {
            // Reserve the RGB crop and the engine's working pixels before either exists. ~keep
            crate::extraction::image_decode::validate_image_live_bytes(
                source.width(),
                source.height(),
                live_source,
                ruled_count_grid::area(*crop)?.checked_mul(7)?,
                &self.security_limits,
            )
            .ok()?;
        }
        let cells =
            quantity_retry::with_source_quantity_reader(self.config, self.api_pool.retry(), self.models, |api| {
                let mut cells = vec![vec![header[0].text.clone(), header[1].text.clone()]];
                for (label, crop) in labels.iter().zip(grid.crops) {
                    let value = if let Some(crop) = crop {
                        if stopped() || self.call_allowance.is_some_and(|allowance| !allowance.admit()) {
                            self.models.invalidate_preprocessing();
                            return None;
                        }
                        let patch = image::imageops::crop_imm(
                            source,
                            crop.left,
                            crop.top,
                            crop.right - crop.left,
                            crop.bottom - crop.top,
                        )
                        .to_image();
                        quantity_retry::read_source_number(
                            api,
                            self.config,
                            &patch,
                            quantity_retry::parse_retry_digits,
                        )?
                        .0
                    } else {
                        String::new()
                    };
                    cells.push(vec![label.text.clone(), value]);
                }
                Some(cells)
            })?;
        Some(OcrTable {
            markdown: table_to_markdown(&cells),
            cells,
            page_number: self.config.page_number,
            bounding_box: Some(grid.bounds),
        })
    }

    /// Prove a reconstructed table's grid from its words, keeping the post-processed cells when no
    /// proof holds.
    #[cfg(feature = "pdf")]
    fn prove_region_grid(
        &self,
        table: Vec<Vec<String>>,
        region: &TableRegion,
        detection: &TableDetection<'_>,
        single_region: bool,
        small_candidate: bool,
    ) -> RegionGrid {
        let cleaned = post_process_table(table, false, small_candidate);
        if small_candidate {
            return RegionGrid {
                cells: cleaned.filter(|cells| cells.len() == 2 && cells.iter().all(|row| row.len() == 2)),
                claims_page: false,
                of_whole_scan: false,
            };
        }
        let bbox = region.bounding_box();
        #[cfg(not(target_arch = "wasm32"))]
        let sparse = self.prove_sparse_region_grid(cleaned, &bbox, detection, single_region);
        #[cfg(target_arch = "wasm32")]
        let sparse = RegionGrid {
            cells: cleaned,
            claims_page: false,
            of_whole_scan: false,
        };
        if sparse.cells.is_some() {
            return sparse;
        }
        self.prove_scan_region_grid(&bbox, detection, single_region)
    }

    /// Prove a sparse-row grid from the first read's hOCR, when the page policy admits one.
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    fn prove_sparse_region_grid(
        &self,
        cleaned: Option<Vec<Vec<String>>>,
        bbox: &OcrTableBoundingBox,
        detection: &TableDetection<'_>,
        single_region: bool,
    ) -> RegionGrid {
        let config = self.config;
        let can_prove_sparse_grid = matches!(
            self.policy,
            ImageOcrPolicy::StandaloneSparseRows | ImageOcrPolicy::ImplicitStandaloneSparseRows
        ) && config.psm == TessPageSegMode::PSM_SPARSE_TEXT as u8
            && single_region
            && detection.dictionary_filtered_line_count == 0
            && full_scan_table::uses_default_table_thresholds(config);
        let recovered = if can_prove_sparse_grid {
            detection
                .hocr_for_tables
                .zip(detection.hocr_document)
                .and_then(|source| {
                    use full_scan_table::GridProof;

                    // Preserve the strict proof for explicit segmentation requests; only
                    // an automatically selected sparse mode admits an unreadable value. ~keep
                    let proof = match cleaned.as_deref() {
                        Some(merged_header) => GridProof::MergedHeader(merged_header),
                        None if self.policy == ImageOcrPolicy::ImplicitStandaloneSparseRows => GridProof::Standalone,
                        None => GridProof::Strict,
                    };
                    full_scan_table::recover_standalone(
                        detection.tsv_data,
                        detection.content,
                        bbox,
                        &self.security_limits,
                        source,
                        proof,
                    )
                })
        } else {
            None
        };
        RegionGrid {
            claims_page: recovered.is_some(),
            of_whole_scan: recovered.is_some(),
            cells: recovered.or(cleaned),
        }
    }

    /// Prove a whole-page grid from the word table and hOCR, including a dot-leader row.
    #[cfg(feature = "pdf")]
    fn prove_scan_region_grid(
        &self,
        bbox: &OcrTableBoundingBox,
        detection: &TableDetection<'_>,
        single_region: bool,
    ) -> RegionGrid {
        let config = self.config;
        let can_prove_scan_grid = config.known_full_page_scan
            && single_region
            && detection.dictionary_filtered_line_count == 0
            && detection.hocr_for_tables.is_some()
            && full_scan_table::uses_default_table_thresholds(config);
        if !can_prove_scan_grid {
            return RegionGrid {
                cells: None,
                claims_page: false,
                of_whole_scan: false,
            };
        }
        let tsv_data = detection.tsv_data;
        let stock = full_scan_table::recover(tsv_data, detection.content, bbox, &self.security_limits);
        #[cfg(not(target_arch = "wasm32"))]
        if stock.is_none()
            && let Some(raster) = detection.leader_raster
            && let Some(source) = detection.hocr_for_tables.zip(detection.hocr_document)
            && let Some(cells) = full_scan_table::recover_dot_leader_rows(
                tsv_data,
                detection.content,
                bbox,
                &self.security_limits,
                source,
                raster,
            )
        {
            return RegionGrid {
                cells: Some(cells),
                claims_page: true,
                of_whole_scan: true,
            };
        }
        RegionGrid {
            of_whole_scan: stock.is_some(),
            cells: stock,
            claims_page: false,
        }
    }

    /// Restore lines the dictionary filter rejected inside a table region when the region stayed
    /// text, since the filter has no say over them.
    fn restore_rejected_regions(
        &self,
        page: &mut PageAssembly,
        dictionary_filter: &DictionaryLineFilter<'_>,
        rejected_regions: &[Vec<HocrWord>],
        hocr_for_tables: Option<&str>,
    ) -> Option<u32> {
        // Restore supported lines before paragraphs are flattened or claimed by accepted tables. ~keep
        let hocr = hocr_for_tables.filter(|_| !rejected_regions.is_empty())?;
        let (content, document, word_count) = restore_rejected_table_words(
            hocr,
            dictionary_filter,
            self.config.page_number,
            rejected_regions,
            &mut page.metadata,
        )?;
        page.content = content;
        page.hocr_document = Some(document);
        Some(word_count)
    }

    /// Let accepted tables claim their rows in the hOCR document, or clear a document the tables
    /// fully cover.
    fn publish_table_rows(
        &self,
        page: &mut PageAssembly,
        hocr_for_tables: Option<&str>,
        fully_claimed: bool,
        dictionary_filtered_line_count: usize,
        tsv_data_for_tables: Option<&str>,
        mark_words: &[HocrWord],
    ) {
        if let Some(document) = page.hocr_document.as_mut().filter(|_| fully_claimed) {
            document.elements.clear();
            document.ocr_text_claimed_by_tables = true;
        } else if let Some(document) = page.hocr_document.as_mut() {
            // Reparse raw hOCR only if the initial dictionary pass kept every line. ~keep
            publish_hocr_table_rows(
                document,
                &mut page.tables,
                hocr_for_tables.filter(|_| dictionary_filtered_line_count == 0),
                tsv_data_for_tables,
                mark_words,
                self.config,
                self.policy,
                &self.security_limits,
            );
        }
    }

    /// Rebuild markdown content with the accepted tables inlined when the rebuild keeps the page's
    /// content.
    fn adopt_inline_tables(&self, page: &mut PageAssembly, tsv_data_for_tables: Option<&str>) {
        let config = self.config;
        let is_markdown_output = self
            .extraction_config
            .map(|c| c.output_format == crate::core::config::OutputFormat::Markdown)
            .unwrap_or(config.output_format == "markdown");

        if !page.tables.is_empty()
            && is_markdown_output
            && let Some(tsv_data) = tsv_data_for_tables
        {
            let rebuilt = build_content_with_inline_tables(tsv_data, &page.tables, config.table_min_confidence);
            if !rebuilt.is_empty() {
                if should_adopt_table_rebuild(&page.content, &rebuilt) {
                    if let Some(read) = page.retained_hocr_read.as_mut() {
                        read.inline_page =
                            inline_hocr_receipt(tsv_data, &page.tables, config.table_min_confidence, read)
                                .filter(|projection| projection.text == rebuilt);
                        tracing::trace!(
                            matched = read.inline_page.as_ref().map_or(0, |page| page.ranges.len()),
                            "verified inline OCR occurrence ranges"
                        );
                    }
                    page.content = rebuilt;
                    page.metadata.insert(
                        "pre_formatted".to_string(),
                        serde_json::Value::String("markdown".to_string()),
                    );
                } else {
                    tracing::warn!(
                        target: "xberg::ocr::tables",
                        original_word_count = page.content.split_whitespace().count(),
                        rebuilt_word_count = rebuilt.split_whitespace().count(),
                        "OCR markdown table rebuild dropped content relative to the original; keeping original content"
                    );
                }
            }
        }
    }

    /// Join paragraph-final scanned line wraps on a page no accepted table claimed.
    #[cfg(feature = "pdf")]
    fn join_scanned_wraps(
        &self,
        page: &mut PageAssembly,
        dehyphenation_words: Option<&[crate::ocr::hocr_parser::HocrWordOccurrence]>,
        dimensions: (u32, u32),
        fully_claimed: bool,
        raw_content: &str,
    ) {
        if page.tables.is_empty()
            && !fully_claimed
            && page.content == raw_content
            && let Some(words) = dehyphenation_words
            && let Some(doc) = page.hocr_document.as_mut()
            && let sparse = self.config.psm == TessPageSegMode::PSM_SPARSE_TEXT as u8
            && dehyphenation::may_join_scanned_wraps(&doc.elements, sparse)
            && page.content == flatten_hocr_elements_to_text(&doc.elements)
            && dehyphenation::join_scanned_wraps(&mut doc.elements, words, dimensions.0, sparse)
        {
            page.content = flatten_hocr_elements_to_text(&doc.elements);
        }
    }

    /// Keep the hOCR receipt only when it still describes the finished page, and report what a
    /// region capture saw.
    fn verify_hocr_receipt(&self, page: &mut PageAssembly, dimensions: (u32, u32), capture_region_hocr: bool) {
        if let Some(read) = page.retained_hocr_read.as_mut()
            && let Some(doc) = page.hocr_document.as_mut()
        {
            read.plain_document = document_hocr_receipt(read, doc);
            if let (Some(page), Some(document)) = (&read.inline_page, &read.plain_document) {
                tracing::trace!(
                    page_ranges = ?page.ranges, document_ranges = ?document.ranges,
                    document_bytes = document.text.len(),
                    "verified post-table plain OCR occurrence ranges"
                );
            }
        }
        if let Some(read) = page.retained_hocr_read.as_ref() {
            tracing::trace!(
                count = read.occurrences.len(),
                transcript_matches = read.transcript == page.content,
                owners_match =
                    page.hocr_document
                        .as_ref()
                        .is_some_and(|doc| read.matches(&read.transcript, read.dimensions, doc)),
                "checking OCR worker hOCR receipt"
            );
        }
        let captured_occurrences = page.retained_hocr_read.as_ref().map(|read| read.occurrences.len());
        let retained = page.retained_hocr_read.take().filter(|read| {
            read.inline_page
                .as_ref()
                .is_some_and(|projection| projection.text == page.content)
                || read.transcript == page.content
                    && page.hocr_document.as_ref().is_some_and(|doc| {
                        flatten_hocr_elements_to_text(&doc.elements) == read.transcript
                            && read.matches(&page.content, dimensions, doc)
                    })
        });
        page.retained_hocr_read = retained;

        if capture_region_hocr {
            tracing::trace!(
                ?captured_occurrences,
                retained = page.retained_hocr_read.is_some(),
                "hOCR region capture result"
            );
        }
    }
}

/// Merges the two reads of a poor page again once its tables are known: a line that the cells of a
/// single table hold leaves the lines of both reads, and the words of a rejected table region skip the
/// dictionary line filter, as they do on a single read. Returns whether the page took the rebuilt
/// document.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
fn rebuild_merged_page(
    page: &mut PageAssembly,
    inputs: &segmentation_retry::MergeInputs,
    dictionary_filter: &DictionaryLineFilter<'_>,
    rejected_regions: &[Vec<HocrWord>],
    mark_words: &[HocrWord],
) -> bool {
    let table = match page.tables.as_slice() {
        [table] => ocr_table_bbox(table).map(|bbox| (bbox, &table.cells)),
        _ => None,
    };
    let protected = crate::ocr::hocr_parser::protected_table_words(rejected_regions);
    if table.is_none() && protected.is_empty() {
        return false;
    }
    let Some((text, mut document)) = segmentation_retry::rebuild_with_table(
        inputs,
        dictionary_filter,
        table.as_ref().map(|(bbox, cells)| (bbox, cells.as_slice(), mark_words)),
        (!protected.is_empty()).then_some(&protected),
    ) else {
        return false;
    };
    // A single table claimed its lines when the merge was parsed. A claim on its box here would take
    // the lines that no cell holds. ~keep
    if table.is_none() {
        page.content = strip_control_characters(&text).into_owned();
        filter_elements_covered_by_tables(&mut document, &page.tables, false, mark_words);
    }
    page.hocr_document = Some(document);
    true
}

/// The first read's output, with the second read of a poor whole-page scan merged into it.
fn read_primary_output(
    request: &OcrRequest<'_>,
    api: &TesseractAPI,
    dictionary_filter: &DictionaryLineFilter<'_>,
    recognition: &Recognition,
    source_dpi: i32,
    read: primary_output::Request<'_>,
) -> Result<primary_output::Output, OcrError> {
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    let second_read = recognition.merged_read().is_none() && segmentation_retry::applies(request.config);
    let output = primary_output::read(read)?;
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    let mut output = output;
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    if second_read {
        let source = segmentation_retry::Source {
            api,
            config: request.config,
            models: request.models,
            pool: request.api_pool.retry(),
            source_dpi,
            table_tsv: recognition.tsv_data_for_tables.as_deref(),
            security_limits: &request.security_limits,
            dictionary_filter,
        };
        segmentation_retry::apply(&source, &mut output, recognition.mean_text_conf);
    }
    #[cfg(not(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32"))))]
    let _ = (request, api, dictionary_filter, recognition, source_dpi);
    Ok(output)
}

/// What the page's first read, and its optional script retry, produced.
struct Recognition {
    mean_text_conf: i32,
    word_confidence_stats: Option<primary_read_metadata::WordConfidenceStats>,
    tsv_data_for_tables: Option<String>,
    script_retry: Option<script_retry::Outcome>,
}

impl Recognition {
    /// The second read's word table, when it replaced the first read and changed the page.
    fn merged_read(&self) -> Option<&script_retry::Merged> {
        merged_read(self.script_retry.as_ref())
    }
}

/// The second read's word table, when it replaced the first read and changed the page.
fn merged_read(script_retry: Option<&script_retry::Outcome>) -> Option<&script_retry::Merged> {
    script_retry
        .filter(|outcome| outcome.replaces_primary())
        .map(|outcome| &outcome.merged)
        .filter(|merged| merged.changed())
}

/// The page under assembly: the post-recognition phases rewrite its text, tables and hOCR
/// document in place.
struct PageAssembly {
    content: String,
    mime_type: String,
    metadata: HashMap<String, serde_json::Value>,
    tables: Vec<OcrTable>,
    ocr_elements: Option<Vec<OcrElement>>,
    hocr_document: Option<InternalDocument>,
    retained_hocr_read: Option<RetainedHocrRead>,
}

/// The page and receipts the table phase reads while reconstructing its regions.
struct TableDetection<'a> {
    api: &'a TesseractAPI,
    tsv_data: &'a str,
    table_mark_symbols: &'a [xberg_tesseract::WordSymbols],
    dimensions: (u32, u32),
    apply_pix_preprocessing: bool,
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    scale_only_source: bool,
    #[cfg(feature = "pdf")]
    content: &'a str,
    hocr_for_tables: Option<&'a str>,
    #[cfg(feature = "pdf")]
    hocr_document: Option<&'a InternalDocument>,
    dictionary_filtered_line_count: usize,
    merged_first_filtered: bool,
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    leader_raster: Option<&'a xberg_tesseract::Pix>,
}

/// What the table phase produced for the page.
struct DetectedTables {
    tables: Vec<OcrTable>,
    rejected_regions: Vec<Vec<HocrWord>>,
    fully_claimed: bool,
    /// The words the mark filter dropped from the cells of `tables`. ~keep
    mark_words: Vec<HocrWord>,
    /// A cell of one of `tables` can hold a text that is not a word of its region in this read: a
    /// word of a second read, a grid of the whole scan, a table of a turned read, or a text that the
    /// cleaning of the table changed. ~keep
    text_not_of_region: bool,
}

impl DetectedTables {
    fn empty() -> Self {
        Self {
            tables: Vec::new(),
            rejected_regions: Vec::new(),
            fully_claimed: false,
            mark_words: Vec::new(),
            text_not_of_region: false,
        }
    }
}

/// The cells a region's grid proof accepted, and whether it accounts for the whole page's text.
struct RegionGrid {
    cells: Option<Vec<Vec<String>>>,
    claims_page: bool,
    /// The cells are a grid that was built again from the whole scan, not from the words of the region. ~keep
    of_whole_scan: bool,
}

/// What one candidate table region produced: a table, the words whose restoration it rejected, and
/// whether its grid proof claimed the whole page.
#[derive(Default)]
struct RegionOutcome {
    table: Option<OcrTable>,
    mark_words: Vec<HocrWord>,
    rejected_boxes: Option<Vec<HocrWord>>,
    claims_page: bool,
    stopped_during_recovery: bool,
    /// A cell of the table can hold a text that is not a word of its region. ~keep
    text_not_of_region: bool,
}

/// Process an image file and return OCR results.
///
/// # Arguments
///
/// * `file_path` - Path to image file
/// * `config` - OCR configuration
/// * `cache` - Cache instance
/// * `output_format` - Optional output format (Plain, Markdown, Djot) for proper mime_type handling
///
/// # Returns
///
/// OCR extraction result
pub(super) fn process_image_file_with_cache(
    file_path: &str,
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    request: &ReadRequest,
) -> Result<OcrExtractionResult, OcrError> {
    let image_bytes = std::fs::read(file_path)
        .map_err(|e| OcrError::IOError(format!("Failed to read file '{}': {}", file_path, e)))?;
    process_source_with_retry(
        OcrSource::Encoded(&image_bytes),
        config,
        cache,
        api_pool,
        output_format,
        ImageOcrPolicy::Default,
        request,
    )
}

/// Check if a language value is the "all" wildcard (case-insensitive).
pub(super) fn is_all_languages(lang: &str) -> bool {
    let lower = lang.to_ascii_lowercase();
    lower == "all" || lower == "*"
}

/// Resolve the "all"/"*" wildcard in a config's language field.
///
/// If the language is a wildcard, scans the tessdata directory for installed
/// languages and returns a new config with the resolved language string.
/// Otherwise returns `None`, indicating the original config should be used as-is.
fn resolve_config_language(config: &TesseractConfig) -> Result<Option<TesseractConfig>, OcrError> {
    resolve_config_language_in(config, &TessdataEnv::from_process().for_model(config.tessdata_model))
}

/// [`resolve_config_language`] with the tessdata environment given as an argument.
fn resolve_config_language_in(
    config: &TesseractConfig,
    tessdata_env: &TessdataEnv,
) -> Result<Option<TesseractConfig>, OcrError> {
    if is_all_languages(&config.language) {
        let bootstrap_langs = vec!["eng".to_string()];
        let tessdata_path = resolve_tessdata_path_in(&bootstrap_langs, config.tessdata_path.as_deref(), tessdata_env)?;
        // ~keep The list comes from this directory, so the outer key must have resolved the
        // wildcard to it; it is listed from the path recorded, so a retargeted link between the
        // two cannot make them disagree.
        let canonical = super::validation::canonical_tessdata_dir(&tessdata_path);
        ReadSelection::of(config).record_read(&["*"], &canonical);
        let resolved = resolve_all_installed_languages(&canonical)?;
        crate::core::extractor::cacheability::observe_wildcard_languages(&canonical, &resolved);
        let mut resolved_config = config.clone();
        resolved_config.language = resolved;
        Ok(Some(resolved_config))
    } else {
        Ok(None)
    }
}

/// Process an image and return OCR results, using cache if enabled.
///
/// Resolves the `"all"` / `"*"` language wildcard, then delegates to
/// [`process_image_resolved`] for caching and OCR execution.
///
/// # Arguments
///
/// * `image_bytes` - Raw image data
/// * `config` - OCR configuration
/// * `cache` - Cache instance
/// * `output_format` - Optional output format (Plain, Markdown, Djot) for proper mime_type handling
///
/// # Returns
///
/// OCR extraction result
#[cfg(test)]
pub(super) fn process_image_with_cache(
    image_bytes: &[u8],
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
) -> Result<OcrExtractionResult, OcrError> {
    process_image_with_cache_and_policy(
        image_bytes,
        config,
        cache,
        api_pool,
        output_format,
        ImageOcrPolicy::Default,
    )
}

#[cfg(test)]
pub(super) fn process_image_with_cache_and_policy(
    image_bytes: &[u8],
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
) -> Result<OcrExtractionResult, OcrError> {
    process_image_with_retry(image_bytes, config, cache, api_pool, output_format, policy, None)
}

#[cfg(test)]
pub(super) fn process_image_with_retry(
    image_bytes: &[u8],
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
    retry_threshold: Option<f64>,
) -> Result<OcrExtractionResult, OcrError> {
    process_source_with_retry(
        OcrSource::Encoded(image_bytes),
        config,
        cache,
        api_pool,
        output_format,
        policy,
        &ReadRequest {
            retry_threshold,
            ..Default::default()
        },
    )
}

pub(super) fn process_source_with_retry(
    image_bytes: OcrSource<'_>,
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
    request: &ReadRequest,
) -> Result<OcrExtractionResult, OcrError> {
    config.validate().map_err(OcrError::InvalidConfiguration)?;

    let resolved = if policy.requires_provisioned_models() {
        None
    } else {
        resolve_config_language(config)?
    };
    let wildcard = resolved.is_some();
    let config = resolved.as_ref().unwrap_or(config);

    process_source_resolved(
        image_bytes,
        config,
        cache,
        api_pool,
        output_format,
        policy,
        ModelRequest {
            read: request,
            wildcard,
        },
    )
}

/// How [`process_image_resolved`] resolves its models and reads: what the read asks for, and
/// whether the config's languages were expanded from a wildcard (`all`/`*`).
#[derive(Clone, Copy)]
struct ModelRequest<'a> {
    read: &'a ReadRequest,
    wildcard: bool,
}

/// Inner implementation operating on an already-resolved config.
///
/// Handles cache lookup, OCR execution, and cache storage. Callers are
/// responsible for validating and resolving wildcards in the config before
/// calling this function.
#[cfg(test)]
fn process_image_resolved(
    image_bytes: &[u8],
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
    request: ModelRequest<'_>,
) -> Result<OcrExtractionResult, OcrError> {
    process_source_resolved(
        OcrSource::Encoded(image_bytes),
        config,
        cache,
        api_pool,
        output_format,
        policy,
        request,
    )
}

fn process_source_resolved(
    image_bytes: OcrSource<'_>,
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
    request: ModelRequest<'_>,
) -> Result<OcrExtractionResult, OcrError> {
    // Hashing a page reads every byte of it, so it is done only when a result can be cached. ~keep
    let image_hash = if config.use_cache {
        image_bytes.cache_hash()
    } else {
        Default::default()
    };

    // Share one resolved model revision between cached output and its native handle. ~keep
    let models = if policy.requires_provisioned_models() {
        ModelContext::for_provisioned(config)?
    } else {
        let selection = ReadSelection::of(config);
        let selection = if request.wildcard {
            selection.expanded_from_wildcard()
        } else {
            selection
        };
        ModelContext::resolve_for(
            config,
            request.read.retry_threshold,
            request.read.khmer_retry,
            selection,
        )?
    };
    let mut config_str = models.result_key(config);
    config_str.push_str(match policy {
        ImageOcrPolicy::Default => "",
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        ImageOcrPolicy::ProvisionedModelsOnly => ":provisioned-models-only",
        ImageOcrPolicy::BoundedInferredUpscale => ":bounded-inferred-upscale",
        ImageOcrPolicy::StandaloneDotLeaderRows => ":standalone-dot-leader-rows",
        ImageOcrPolicy::StandaloneAutoTableRows => ":standalone-auto-table-rows",
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        ImageOcrPolicy::StandaloneSparseRows => ":standalone-sparse-rows",
        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
        ImageOcrPolicy::ImplicitStandaloneSparseRows => ":implicit-standalone-sparse-rows-count-grid",
    });
    #[cfg(auto_rotate)]
    config_str.push_str(&orientation_key_suffix(config));

    // `output_format` is part of the cache identity: it selects the renderer and
    // therefore the `content` and `mime_type` of the result. Omitting it served a
    // document cached as one format for a request for another (#205).
    // A read that counts only when the classifier turns the page cannot take an upright one from
    // the cache. ~keep
    if config.use_cache
        && !request.read.turned_page_only
        && let Some((cached_result, observations)) =
            cache.get_cached_read(&image_hash, "tesseract", &config_str, output_format.as_ref())?
        && models.if_result_current(config, || ()).is_some()
        && !crate::core::extractor::cacheability::ocr_stop_requested()
    {
        #[cfg(feature = "otel")]
        tracing::Span::current().record(crate::telemetry::conventions::CACHE_HIT, true);
        report_geometry(request.read, &observations);
        block_outer_cache_for_retry(&cached_result);
        return Ok(cached_result);
    }

    #[cfg(feature = "otel")]
    tracing::Span::current().record(crate::telemetry::conventions::CACHE_HIT, false);

    let extraction_config = output_format.as_ref().map(|fmt| ExtractionConfig {
        output_format: fmt.clone(),
        ..Default::default()
    });

    let (result, observations) = ReadObservations::recording(|| {
        perform_ocr_source(
            image_bytes,
            config,
            api_pool,
            extraction_config.as_ref(),
            &models,
            policy,
            request.read,
        )
    });
    report_geometry(request.read, &observations);
    let result = result?;

    // A failed detection can succeed next time, so its unrotated read is not kept. ~keep
    let orientation_failed = result
        .metadata
        .contains_key(crate::ocr_metadata_keys::OCR_ORIENTATION_FAILED_METADATA_KEY);
    if orientation_failed {
        crate::core::extractor::cacheability::block_outer_result_publication();
    }
    if config.use_cache && !orientation_failed && !crate::core::extractor::cacheability::ocr_stop_requested() {
        models.if_result_current(config, || {
            let cache = cache.clone();
            let result = result.clone();
            crate::core::extractor::cacheability::defer_ocr_cache_write(move || {
                let format = output_format.as_ref();
                let stored =
                    cache.set_cached_read(&image_hash, "tesseract", &config_str, format, &result, &observations);
                if let Err(error) = stored {
                    tracing::warn!(%error, "Failed to cache the OCR result; the next identical request will re-run OCR");
                }
            });
        });
    }

    block_outer_cache_for_retry(&result);
    Ok(result)
}

/// Tells the caller that asked for it what the read observed about its raster.
fn report_geometry(read: &ReadRequest, observations: &ReadObservations) {
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if let Some(geometry) = &read.geometry {
        geometry.absorb(observations);
    }
    #[cfg(not(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    let _ = (read, observations);
}

fn block_outer_cache_for_retry(result: &OcrExtractionResult) {
    if result.metadata.contains_key(script_retry::METADATA_KEY)
        || result
            .metadata
            .contains_key(crate::ocr_metadata_keys::OCR_ORIENTATION_FAILED_METADATA_KEY)
    {
        crate::core::extractor::cacheability::block_outer_result_publication();
    }
}

/// Process multiple image files in parallel using Rayon.
///
/// Validates and resolves the language wildcard once, then processes all files
/// in parallel using [`process_image_resolved`] directly (skipping redundant
/// per-image resolution).
///
/// Results are returned in the same order as the input file paths.
#[cfg(test)]
pub(super) fn process_image_files_batch(
    file_paths: Vec<String>,
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
) -> Vec<BatchItemResult> {
    #[cfg(not(target_arch = "wasm32"))]
    use rayon::prelude::*;

    #[cfg(not(target_arch = "wasm32"))]
    use crate::core::config::concurrency::ForkSafeCollect as _;

    if let Err(e) = config.validate().map_err(OcrError::InvalidConfiguration) {
        return file_paths
            .into_iter()
            .map(|path| BatchItemResult {
                file_path: path,
                success: false,
                result: None,
                error: Some(e.to_string()),
            })
            .collect();
    }

    let resolved = match resolve_config_language(config) {
        Ok(r) => r,
        Err(e) => {
            return file_paths
                .into_iter()
                .map(|path| BatchItemResult {
                    file_path: path,
                    success: false,
                    result: None,
                    error: Some(e.to_string()),
                })
                .collect();
        }
    };
    let wildcard = resolved.is_some();
    let config = resolved.as_ref().unwrap_or(config);

    #[cfg(not(target_arch = "wasm32"))]
    {
        file_paths
            .par_iter()
            .map(|path| {
                let image_bytes = match std::fs::read(path) {
                    Ok(b) => b,
                    Err(e) => {
                        return BatchItemResult {
                            file_path: path.clone(),
                            success: false,
                            result: None,
                            error: Some(
                                OcrError::IOError(format!("Failed to read file '{}': {}", path, e)).to_string(),
                            ),
                        };
                    }
                };
                match process_image_resolved(
                    &image_bytes,
                    config,
                    cache,
                    api_pool,
                    None,
                    ImageOcrPolicy::Default,
                    ModelRequest {
                        read: &ReadRequest::default(),
                        wildcard,
                    },
                ) {
                    Ok(result) => BatchItemResult {
                        file_path: path.clone(),
                        success: true,
                        result: Some(result),
                        error: None,
                    },
                    Err(e) => BatchItemResult {
                        file_path: path.clone(),
                        success: false,
                        result: None,
                        error: Some(e.to_string()),
                    },
                }
            })
            .fork_safe_collect()
    }
    #[cfg(target_arch = "wasm32")]
    {
        file_paths
            .iter()
            .map(|path| {
                let image_bytes = match std::fs::read(path) {
                    Ok(b) => b,
                    Err(e) => {
                        return BatchItemResult {
                            file_path: path.clone(),
                            success: false,
                            result: None,
                            error: Some(
                                OcrError::IOError(format!("Failed to read file '{}': {}", path, e)).to_string(),
                            ),
                        };
                    }
                };
                match process_image_resolved(
                    &image_bytes,
                    config,
                    cache,
                    api_pool,
                    None,
                    ImageOcrPolicy::Default,
                    ModelRequest {
                        read: &ReadRequest::default(),
                        wildcard,
                    },
                ) {
                    Ok(result) => BatchItemResult {
                        file_path: path.clone(),
                        success: true,
                        result: Some(result),
                        error: None,
                    },
                    Err(e) => BatchItemResult {
                        file_path: path.clone(),
                        success: false,
                        result: None,
                        error: Some(e.to_string()),
                    },
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
