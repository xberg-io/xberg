//! OCR execution and result processing.
//!
//! This module handles the core OCR execution logic, including image processing,
//! text extraction, and result formatting.

#[path = "execution/fragmented_tables.rs"]
mod fragmented_tables;

#[path = "execution/primary_output.rs"]
mod primary_output;
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
#[path = "execution/segmentation_retry.rs"]
mod segmentation_retry;

use fragmented_tables::{
    FragmentedTablePolicy, RetainedTableLeaders, apply_fragmented_reconciliation, reconcile_fragmented_hocr_table_rows,
    reconcile_retained_table_leaders,
};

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

use super::ImageOcrPolicy;
use super::api_pool::{RetryApiPools, RetryStage, TesseractApiLease, TesseractApiPool};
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
use crate::extractors::security::SecurityLimits;
use crate::image::normalize_image_dpi_owned;
use crate::ocr::cache::OcrCache;
use crate::ocr::conversion::{TsvRow, iterator_word_to_element, tesseract_elements_with_lines, tsv_row_to_element};
use crate::ocr::error::OcrError;
use crate::ocr::hocr_parser::{
    DictionaryLineFilter, RetainedWordConfidenceStats, parse_hocr_preserving_rejected_table_words,
    parse_hocr_without_claimed_table_rows,
};
use crate::ocr::preprocessing::ReadObservations;
#[cfg(test)]
use crate::ocr::preprocessing::preprocess_pix;
#[cfg(test)]
use crate::ocr::preprocessing::should_invert_for_polarity;
use crate::ocr::table::has_table_grid;
#[cfg(feature = "pdf")]
use crate::ocr::table::post_process_table;
use crate::ocr::table::{
    TableWords, drop_document_elements_claimed_by_tables, drop_document_elements_matching_table_rows,
    element_center_within_table, extract_table_words_from_tsv, extract_words_from_tsv, orient_table_for_reading_order,
    reconstruct_table_with_columns, shading_mark_keep_mask, should_adopt_table_rebuild, table_retains_region_words,
    table_to_markdown,
};
#[cfg(test)]
use crate::ocr::types::BatchItemResult;
use crate::ocr::types::TesseractConfig;
use crate::types::extraction::BoundingBox;
use crate::types::formats::RetainedHocrRead;
use crate::types::internal::{ElementKind, InternalDocument};
use crate::types::{OcrExtractionResult, OcrTable, OcrTableBoundingBox};
use std::collections::HashMap;
use std::env;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use xberg_tesseract::{TessPageSegMode, TessPolyBlockType, TesseractAPI};

use crate::table_core::{
    HocrWord, MIN_TABLE_CANDIDATE_WORDS, cluster_word_indices_into_table_regions, detect_rows,
    drop_leading_caption_row, hocr_words_are_rtl, median_word_height, merge_disjoint_numeric_columns,
};
use crate::types::OcrElement;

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

const MIN_QUANTITY_COLUMN_SUPPORT: usize = 2;
const MAX_RETRY_QUANTITY_DIGITS: usize = 8;
const MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE: f64 = 50.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QuantityRetryRegion {
    row: usize,
    column: usize,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    word_left: u32,
    word_top: u32,
    word_width: u32,
    word_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QuantityRetryColumn {
    index: usize,
    left: u32,
    right: u32,
    median_height: u32,
    word_width: u32,
    cell_left: u32,
    cell_right: u32,
}

fn nearest_position_index(positions: &[u32], value: u32) -> Option<usize> {
    if positions.is_empty() {
        return None;
    }
    match positions.binary_search(&value) {
        Ok(index) => Some(index),
        Err(0) => Some(0),
        Err(index) if index == positions.len() => Some(index - 1),
        Err(index) => {
            let left = index - 1;
            Some(if positions[left].abs_diff(value) <= positions[index].abs_diff(value) {
                left
            } else {
                index
            })
        }
    }
}

/// Retry only an empty cell in a literal `QTY` column supported by at least two recognized
/// integer quantities. The retry reads pixels from that cell; it never derives a value from
/// prices or totals, so an intentionally blank quantity remains blank. ~keep
fn quantity_retry_region(
    words: &[HocrWord],
    quantity_column: usize,
    blank_row: usize,
    row_positions: &[u32],
    column_positions: &[u32],
    image_width: u32,
    image_height: u32,
) -> Option<QuantityRetryRegion> {
    if blank_row >= row_positions.len() || quantity_column >= column_positions.len() {
        return None;
    }
    let column = quantity_retry_column(words, column_positions, quantity_column, image_width);
    retry_region_for_row(words, blank_row, column, row_positions, image_width, image_height)
}

fn quantity_retry_column_index(table: &[Vec<String>]) -> Option<(usize, usize)> {
    let quantity_column = table
        .first()?
        .iter()
        .position(|header| header.trim().eq_ignore_ascii_case("qty"))?;
    let mut support = 0usize;
    let mut blank_row = None;
    for (row_index, row) in table.iter().enumerate().skip(1) {
        let quantity = row.get(quantity_column)?.trim();
        if quantity.is_empty() {
            if blank_row.replace(row_index).is_some() {
                return None;
            }
        } else if quantity.bytes().all(|byte| byte.is_ascii_digit()) {
            support += 1;
        } else {
            return None;
        }
    }
    (support >= MIN_QUANTITY_COLUMN_SUPPORT).then_some((quantity_column, blank_row?))
}

/// The blank quantity cell a table candidate can re-read, when its rows and columns line up.
fn quantity_retry_candidate(
    words: &[HocrWord],
    table: &[Vec<String>],
    column_positions: &[u32],
    config: &TesseractConfig,
    dimensions: (u32, u32),
) -> Option<QuantityRetryRegion> {
    let (quantity_column, blank_row) = quantity_retry_column_index(table)?;
    let row_positions = detect_rows(words, config.table_row_threshold_ratio);
    if row_positions.len() != table.len() {
        return None;
    }
    quantity_retry_region(
        words,
        quantity_column,
        blank_row,
        &row_positions,
        column_positions,
        dimensions.0,
        dimensions.1,
    )
}

fn quantity_retry_column(
    words: &[HocrWord],
    column_positions: &[u32],
    index: usize,
    image_width: u32,
) -> QuantityRetryColumn {
    let (left, right, median_height, word_width) = quantity_column_geometry(words, column_positions, index);
    let (cell_left, cell_right) = cell_axis_bounds(column_positions, index, image_width);
    QuantityRetryColumn {
        index,
        left,
        right,
        median_height,
        word_width,
        cell_left,
        cell_right,
    }
}

fn quantity_column_geometry(words: &[HocrWord], column_positions: &[u32], index: usize) -> (u32, u32, u32, u32) {
    let mean_height = nonzero_mean(words.iter().map(|word| word.height), 1);
    let mut left = None;
    let mut right = None;
    let mut width_sum = 0u64;
    let mut width_count = 0u64;
    for word in words {
        if nearest_position_index(column_positions, word.left) != Some(index) {
            continue;
        }
        left = Some(left.map_or(word.left, |current: u32| current.min(word.left)));
        let word_right = word.left.saturating_add(word.width);
        right = Some(right.map_or(word_right, |current: u32| current.max(word_right)));
        if word.width > 0 {
            width_sum += u64::from(word.width);
            width_count += 1;
        }
    }
    let left = left.unwrap_or(column_positions[index]);
    let right = right.unwrap_or(column_positions[index].saturating_add(mean_height));
    let word_width = width_sum
        .checked_div(width_count)
        .map_or(mean_height, |mean| u32::try_from(mean).unwrap_or(u32::MAX));
    (left, right, mean_height, word_width)
}

fn nonzero_mean(values: impl Iterator<Item = u32>, fallback: u32) -> u32 {
    let (sum, count) = values
        .filter(|&value| value > 0)
        .fold((0u64, 0u64), |(sum, count), value| (sum + u64::from(value), count + 1));
    sum.checked_div(count)
        .map_or(fallback, |mean| u32::try_from(mean).unwrap_or(u32::MAX))
}

fn cell_axis_bounds(positions: &[u32], index: usize, limit: u32) -> (u32, u32) {
    let midpoint = |left: u32, right: u32| u32::try_from((u64::from(left) + u64::from(right)) / 2).unwrap_or(limit);
    let lower = index
        .checked_sub(1)
        .map_or(0, |left| midpoint(positions[left], positions[index]));
    let upper = positions
        .get(index + 1)
        .map_or(limit, |&right| midpoint(positions[index], right));
    (lower.min(limit), upper.min(limit))
}

fn retry_region_for_row(
    words: &[HocrWord],
    row: usize,
    column: QuantityRetryColumn,
    row_positions: &[u32],
    image_width: u32,
    image_height: u32,
) -> Option<QuantityRetryRegion> {
    let mut row_top = None;
    let mut row_bottom = None;
    for word in words {
        if nearest_position_index(row_positions, word.y_center() as u32) != Some(row) {
            continue;
        }
        row_top = Some(row_top.map_or(word.top, |current: u32| current.min(word.top)));
        let word_bottom = word.top.saturating_add(word.height);
        row_bottom = Some(row_bottom.map_or(word_bottom, |current: u32| current.max(word_bottom)));
    }
    let row_top = row_top?;
    let row_bottom = row_bottom?;
    let horizontal_padding = column.median_height;
    let vertical_padding = column.median_height / 2;
    let (row_cell_top, row_cell_bottom) = cell_axis_bounds(row_positions, row, image_height);
    let left = column.left.saturating_sub(horizontal_padding).max(column.cell_left);
    let right = column
        .right
        .saturating_add(horizontal_padding)
        .min(image_width)
        .min(column.cell_right);
    let top = row_top.saturating_sub(vertical_padding).max(row_cell_top);
    let bottom = row_bottom
        .saturating_add(vertical_padding)
        .min(image_height)
        .min(row_cell_bottom);
    if right <= left || bottom <= top {
        return None;
    }
    Some(QuantityRetryRegion {
        row,
        column: column.index,
        left,
        top,
        width: right - left,
        height: bottom - top,
        word_left: column.left,
        word_top: row_positions[row].saturating_sub(column.median_height / 2),
        word_width: column.word_width,
        word_height: column.median_height,
    })
}

fn parse_retry_quantity(text: &str) -> Option<&str> {
    let quantity = text.trim();
    (!quantity.is_empty()
        && quantity.len() <= MAX_RETRY_QUANTITY_DIGITS
        && quantity.bytes().all(|byte| byte.is_ascii_digit())
        && quantity.bytes().any(|byte| byte != b'0'))
    .then_some(quantity)
}

fn recover_blank_quantity_word(
    api: &TesseractAPI,
    config: &TesseractConfig,
    region: Option<&QuantityRetryRegion>,
    image_width: u32,
    image_height: u32,
) -> Option<HocrWord> {
    let region = region?;
    if api.set_page_seg_mode(TessPageSegMode::PSM_SINGLE_LINE).is_err() {
        return None;
    }
    let recovered = recognize_quantity_region(api, config, region);
    let _ = api.set_rectangle(
        0,
        0,
        i32::try_from(image_width).unwrap_or(i32::MAX),
        i32::try_from(image_height).unwrap_or(i32::MAX),
    );
    let _ = api.set_page_seg_mode(TessPageSegMode::from_int(config.psm as i32));
    recovered
}

fn source_retry_crop(
    region: &QuantityRetryRegion,
    processed_width: u32,
    processed_height: u32,
    source_width: u32,
    source_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if processed_width == 0 || processed_height == 0 || source_width == 0 || source_height == 0 {
        return None;
    }
    let scale = |coordinate: u32, source: u32, processed: u32, round_up: bool| {
        let numerator = u64::from(coordinate) * u64::from(source);
        let denominator = u64::from(processed);
        let offset = if round_up { denominator - 1 } else { 0 };
        u32::try_from((numerator + offset) / denominator)
            .ok()
            .map(|value| value.min(source))
    };
    let left = scale(region.left, source_width, processed_width, false)?;
    let top = scale(region.top, source_height, processed_height, false)?;
    let right = scale(
        region.left.saturating_add(region.width),
        source_width,
        processed_width,
        true,
    )?;
    let bottom = scale(
        region.top.saturating_add(region.height),
        source_height,
        processed_height,
        true,
    )?;
    (right > left && bottom > top).then_some((left, top, right - left, bottom - top))
}

fn recover_blank_quantity_from_source<'a>(
    load_source: impl FnOnce() -> Option<&'a image::RgbImage>,
    config: &TesseractConfig,
    region: &QuantityRetryRegion,
    processed_width: u32,
    processed_height: u32,
    retry_engines: &RetryApiPools,
    models: &ModelContext,
) -> Option<HocrWord> {
    if config.auto_rotate
        || config
            .preprocessing
            .as_ref()
            .is_some_and(|preprocessing| preprocessing.auto_rotate)
    {
        return None;
    }
    // ~keep DPI normalization is scale-only; optional deskew can shift glyphs slightly, so the
    // mapped crop is bounded to the missing cell and accepts only a high-confidence integer.
    let source = load_source()?;
    let (left, top, width, height) = source_retry_crop(
        region,
        processed_width,
        processed_height,
        source.width(),
        source.height(),
    )?;
    let crop = image::imageops::crop_imm(source, left, top, width, height).to_image();
    let languages: Vec<String> = config.language.split('+').map(str::to_owned).collect();
    let model_set = script_retry::ModelSet::snapshot(models.directory.clone(), &languages, false).ok()?;
    retry_engines
        .with_engine(RetryStage::Quantity, &model_set, config.oem, |api| {
            Ok(read_source_quantity(api, config, region, &crop))
        })
        .ok()
        .flatten()
}

fn read_source_quantity(
    api: &TesseractAPI,
    config: &TesseractConfig,
    region: &QuantityRetryRegion,
    crop: &image::RgbImage,
) -> Option<HocrWord> {
    let (width, height) = crop.dimensions();
    api.set_page_seg_mode(TessPageSegMode::PSM_SINGLE_LINE).ok()?;
    api.set_image(
        crop.as_raw(),
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
        3,
        i32::try_from(width.checked_mul(3)?).ok()?,
    )
    .ok()?;
    recognize_until_stop(api).ok()?;
    let text = api.get_utf8_text().ok()?;
    let quantity = parse_retry_quantity(&text)?;
    let confidence = f64::from(api.mean_text_conf().ok()?);
    if confidence < config.table_min_confidence.max(MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE) {
        return None;
    }
    Some(HocrWord {
        text: quantity.to_string(),
        left: region.word_left,
        top: region.word_top,
        width: region.word_width,
        height: region.word_height,
        confidence,
    })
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

fn recognize_quantity_region(
    api: &TesseractAPI,
    config: &TesseractConfig,
    region: &QuantityRetryRegion,
) -> Option<HocrWord> {
    let left = i32::try_from(region.left).ok()?;
    let top = i32::try_from(region.top).ok()?;
    let width = i32::try_from(region.width).ok()?;
    let height = i32::try_from(region.height).ok()?;
    api.set_rectangle(left, top, width, height).ok()?;
    recognize_until_stop(api).ok()?;
    let text = api.get_utf8_text().ok()?;
    let quantity = parse_retry_quantity(&text)?;
    let confidence = api.mean_text_conf().unwrap_or(-1);
    if f64::from(confidence) < config.table_min_confidence {
        return None;
    }
    Some(HocrWord {
        text: quantity.to_string(),
        left: region.word_left,
        top: region.word_top,
        width: region.word_width,
        height: region.word_height,
        confidence: f64::from(confidence),
    })
}

/// The words of one table region, each with the box Tesseract read for it at the same index.
struct TableRegion {
    words: Vec<HocrWord>,
    read_boxes: Vec<HocrWord>,
}

/// A table needs at least two words with a letter or number. This rejects punctuation-only scan
/// fragments while retaining their words in the surrounding OCR text. ~keep
fn has_semantic_ocr_table_content(words: &[HocrWord]) -> bool {
    words
        .iter()
        .filter(|word| word.text.chars().any(char::is_alphanumeric))
        .take(2)
        .count()
        == 2
}

impl TableRegion {
    fn push(&mut self, word: HocrWord) {
        self.read_boxes.push(word.clone());
        self.words.push(word);
    }

    /// Drop the shading marks Tesseract read as words, from `words` and `read_boxes` together.
    ///
    /// The decision reads `read_boxes`, not `words`: `words` may already have been moved onto its
    /// row's line band, which pulls a mark's height towards the row median and hides it from the
    /// filter. Filtering both vectors with one mask keeps the same-index invariant `bounding_box`
    /// relies on. ~keep
    fn drop_shading_marks(&mut self, row_threshold_ratio: f64) {
        let keep = shading_mark_keep_mask(&self.read_boxes, row_threshold_ratio);
        debug_assert_eq!(
            self.words.len(),
            self.read_boxes.len(),
            "TableRegion vectors must stay parallel"
        );
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
    }

    /// Remove the frame strokes produced by normalized shaded bands when Tesseract reads them as
    /// leading `[` glyphs or outer-edge `|` words. Requiring repeated bracket-prefixed alphabetic
    /// words at the same left edge distinguishes this raster artifact from real bracketed content;
    /// the caller additionally gates it on shaded-row normalization. ~keep
    fn drop_normalized_band_edge_glyphs(&mut self) {
        if self.read_boxes.len() < 2 {
            return;
        }
        let left = self.read_boxes.iter().map(|word| word.left).min().unwrap_or(0);
        let right = self
            .read_boxes
            .iter()
            .map(|word| word.left.saturating_add(word.width))
            .max()
            .unwrap_or(0);
        let edge_tolerance = median_word_height(&self.read_boxes).max(1);
        let is_bracket_prefix = |word: &HocrWord| {
            word.left <= left.saturating_add(edge_tolerance)
                && word
                    .text
                    .strip_prefix('[')
                    .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|character| character.is_alphabetic()))
        };
        if self.read_boxes.iter().filter(|word| is_bracket_prefix(word)).count() < 2 {
            return;
        }

        let keep: Vec<bool> = self
            .read_boxes
            .iter()
            .map(|word| {
                let word_right = word.left.saturating_add(word.width);
                word.text != "|"
                    || !(word.left <= left.saturating_add(edge_tolerance)
                        || word_right.saturating_add(edge_tolerance) >= right)
            })
            .collect();
        for (word, read_box) in self.words.iter_mut().zip(&mut self.read_boxes) {
            if is_bracket_prefix(read_box) {
                word.text.remove(0);
                read_box.text.remove(0);
            }
        }
        self.words = std::mem::take(&mut self.words)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
        self.read_boxes = std::mem::take(&mut self.read_boxes)
            .into_iter()
            .zip(&keep)
            .filter(|(_, keep)| **keep)
            .map(|(word, _)| word)
            .collect();
    }

    /// The box around the words as Tesseract read them, underscore marks included. The text
    /// outside the table is picked by the centres of the same boxes, so every word of the table
    /// falls inside it. ~keep
    fn bounding_box(&self) -> OcrTableBoundingBox {
        OcrTableBoundingBox {
            left: self.read_boxes.iter().map(|w| w.left).min().unwrap_or(0),
            top: self.read_boxes.iter().map(|w| w.top).min().unwrap_or(0),
            right: self.read_boxes.iter().map(|w| w.left + w.width).max().unwrap_or(0),
            bottom: self.read_boxes.iter().map(|w| w.top + w.height).max().unwrap_or(0),
        }
    }
}

/// Split the table words into vertically separated regions, one table each.
fn table_regions(table_words: &TableWords) -> Vec<TableRegion> {
    cluster_word_indices_into_table_regions(&table_words.words)
        .into_iter()
        .map(|indices| TableRegion {
            words: indices.iter().map(|&i| table_words.words[i].clone()).collect(),
            read_boxes: indices.iter().map(|&i| table_words.read_boxes[i].clone()).collect(),
        })
        .collect()
}

/// Build content with OCR tables inlined at their correct vertical positions.
///
/// Parses TSV word positions to separate table words from non-table words,
/// groups non-table words into lines and paragraphs, then interleaves
/// paragraphs and table markdown sorted by Y-position.
fn build_content_with_inline_tables(tsv_data: &str, tables: &[OcrTable], min_confidence: f64) -> String {
    let words = match extract_words_from_tsv(tsv_data, min_confidence) {
        Ok(w) => w,
        Err(_) => return String::new(),
    };

    render_inline_ocr_table_content(&words, tables, None)
}

fn inline_hocr_receipt(
    tsv: &str,
    tables: &[OcrTable],
    min_confidence: f64,
    read: &crate::types::formats::RetainedHocrRead,
) -> Option<crate::types::formats::RetainedHocrProjection> {
    let words = extract_words_from_tsv(tsv, min_confidence).ok()?;
    if words.len() > 1024 {
        return None;
    }
    let mut emitted = Vec::new();
    let text = render_inline_ocr_table_content_impl(
        &words,
        tables,
        None,
        Some(&mut |id, range| {
            emitted.push((id, range));
        }),
    );
    if text.len() > 16 * 1024 {
        return None;
    }
    let key = |word: &HocrWord| {
        Some([
            word.left,
            word.top,
            word.left.checked_add(word.width)?,
            word.top.checked_add(word.height)?,
        ])
    };
    let mut ranges = Vec::new();
    for occurrence in &read.occurrences {
        let Some(token) = read.transcript.get(occurrence.transcript_bytes.clone()) else {
            continue;
        };
        let matches = |word: &HocrWord| word.text == token && key(word) == Some(occurrence.bounds);
        let mut candidates = words.iter().enumerate().filter(|(_, word)| matches(word));
        let Some((id, _)) = candidates.next() else { continue };
        if candidates.next().is_some()
            || read.occurrences.iter().any(|other| {
                other.id != occurrence.id
                    && other.bounds == occurrence.bounds
                    && read.transcript.get(other.transcript_bytes.clone()) == Some(token)
            })
        {
            continue;
        }
        let mut projections = emitted.iter().filter(|(word, _)| *word == id);
        if let Some((_, range)) = projections.next()
            && projections.next().is_none()
            && text.get(range.clone()) == Some(token)
        {
            ranges.push((occurrence.id, range.clone()));
        }
    }
    (!ranges.is_empty()).then_some(crate::types::formats::RetainedHocrProjection { text, ranges })
}

type InlineOcrOwner<'a> = &'a mut dyn FnMut(std::ops::Range<usize>, Option<(u32, u32)>);

pub(crate) fn render_inline_ocr_table_content(
    words: &[HocrWord],
    tables: &[OcrTable],
    observe: Option<InlineOcrOwner<'_>>,
) -> String {
    render_inline_ocr_table_content_impl(words, tables, observe, None)
}

type InlineOcrOccurrence<'a> = &'a mut dyn FnMut(usize, std::ops::Range<usize>);

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn render_inline_ocr_table_content_with_occurrences(
    words: &[HocrWord],
    tables: &[OcrTable],
    observe: InlineOcrOccurrence<'_>,
) -> String {
    render_inline_ocr_table_content_impl(words, tables, None, Some(observe))
}

fn observe_inline_word_occurrences<'a>(
    mut offset: usize,
    lines: impl Iterator<Item = &'a [&'a HocrWord]>,
    ids: &std::collections::HashMap<*const HocrWord, usize>,
    observer: &mut dyn FnMut(usize, std::ops::Range<usize>),
) {
    for (line_index, words) in lines.enumerate() {
        offset += usize::from(line_index != 0);
        for (word_index, &word) in words.iter().enumerate() {
            offset += usize::from(
                word_index != 0
                    && !crate::table_core::word_spacing::hocr_words_join_without_space(words[word_index - 1], word),
            );
            let end = offset + word.text.len();
            if let Some(&id) = ids.get(&std::ptr::from_ref(word)) {
                observer(id, offset..end);
            }
            offset = end;
        }
    }
}

/// Separators here must match the offsets [`observe_inline_word_occurrences`] reports. ~keep
fn join_inline_line_words(words: &[&HocrWord]) -> String {
    let mut text = String::new();
    for (index, word) in words.iter().enumerate() {
        if index != 0 && !crate::table_core::word_spacing::hocr_words_join_without_space(words[index - 1], word) {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    text
}

fn render_inline_ocr_table_content_impl(
    words: &[HocrWord],
    tables: &[OcrTable],
    mut observe: Option<InlineOcrOwner<'_>>,
    mut observe_occurrence: Option<InlineOcrOccurrence<'_>>,
) -> String {
    if words.is_empty() {
        return String::new();
    }

    let occurrence_ids = observe_occurrence.as_ref().map(|_| {
        words
            .iter()
            .enumerate()
            .map(|(id, word)| (std::ptr::from_ref(word), id))
            .collect::<std::collections::HashMap<_, _>>()
    });
    let table_bboxes: Vec<_> = tables.iter().filter_map(|t| t.bounding_box.as_ref()).collect();

    let mut non_table_words = Vec::new();
    for word in words {
        let in_table = table_bboxes.iter().any(|bbox| {
            let word_cx = word.left + word.width / 2;
            let word_cy = word.top + word.height / 2;
            word_cx >= bbox.left && word_cx <= bbox.right && word_cy >= bbox.top && word_cy <= bbox.bottom
        });
        if !in_table {
            non_table_words.push(word);
        }
    }

    if non_table_words.is_empty() && tables.is_empty() {
        return String::new();
    }

    let mut sorted_words = non_table_words;
    sorted_words.sort_by_key(|word| word.top + word.height / 2);

    let avg_height = if sorted_words.is_empty() {
        20
    } else {
        let total_h: u32 = sorted_words.iter().map(|w| w.height).sum();
        (total_h / sorted_words.len() as u32).max(1)
    };
    let line_threshold = avg_height / 2;

    struct TextLine<'a> {
        y_center: u32,
        y_sum: u64,
        words: Vec<&'a HocrWord>,
    }

    let mut lines: Vec<TextLine> = Vec::new();
    for word in sorted_words {
        let word_y = word.top + word.height / 2;
        if let Some(last_line) = lines.last_mut()
            && word_y.abs_diff(last_line.y_center) <= line_threshold
        {
            last_line.words.push(word);
            last_line.y_sum += word_y as u64;
            last_line.y_center = (last_line.y_sum / last_line.words.len() as u64) as u32;
            continue;
        }
        lines.push(TextLine {
            y_center: word_y,
            y_sum: word_y as u64,
            words: vec![word],
        });
    }
    for line in &mut lines {
        sort_ocr_line_word_refs(&mut line.words);
    }

    let paragraph_gap = avg_height * 2;

    struct Paragraph {
        y_start: u32,
        text: String,
        source_lines: std::ops::Range<usize>,
    }

    let mut paragraphs: Vec<Paragraph> = Vec::new();
    for (source_index, line) in lines.iter().enumerate() {
        if let Some(last_para) = paragraphs.last_mut() {
            let last_y = last_para.y_start;
            if line.y_center.saturating_sub(last_y) <= paragraph_gap {
                last_para.text.push('\n');
                last_para.text.push_str(&join_inline_line_words(&line.words));
                last_para.y_start = line.y_center;
                last_para.source_lines.end = source_index + 1;
                continue;
            }
        }
        paragraphs.push(Paragraph {
            y_start: line.y_center,
            source_lines: source_index..source_index + 1,
            text: join_inline_line_words(&line.words),
        });
    }

    enum ContentElement<'a> {
        Paragraph {
            y: u32,
            text: String,
            lines: std::ops::Range<usize>,
            source_lines: std::ops::Range<usize>,
        },
        Table {
            y: u32,
            markdown: &'a str,
            bottom: Option<u32>,
        },
    }

    let mut elements: Vec<ContentElement> = Vec::new();

    {
        let mut para_idx = 0;
        let mut line_idx = 0;
        for para in &paragraphs {
            let line_count = para.text.matches('\n').count() + 1;
            let first_y = if line_idx < lines.len() {
                lines[line_idx].y_center
            } else {
                para.y_start
            };
            elements.push(ContentElement::Paragraph {
                y: first_y,
                text: para.text.clone(),
                lines: line_idx..line_idx + line_count,
                source_lines: para.source_lines.clone(),
            });
            line_idx += line_count;
            para_idx += 1;
        }
        let _ = para_idx;
    }

    for table in tables {
        if let Some(ref bbox) = table.bounding_box {
            elements.push(ContentElement::Table {
                y: bbox.top,
                bottom: Some(bbox.bottom),
                markdown: &table.markdown,
            });
        } else {
            elements.push(ContentElement::Table {
                y: u32::MAX,
                bottom: None,
                markdown: &table.markdown,
            });
        }
    }

    elements.sort_by_key(|e| match e {
        ContentElement::Paragraph { y, .. } => *y,
        ContentElement::Table { y, .. } => *y,
    });

    let mut output = String::new();
    for elem in &elements {
        let text = match elem {
            ContentElement::Paragraph { text, .. } => text.as_str(),
            ContentElement::Table { markdown, .. } => markdown,
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        let start = output.len();
        output.push_str(trimmed);
        if let (Some(observer), Some(ids), ContentElement::Paragraph { source_lines, .. }) =
            (observe_occurrence.as_mut(), &occurrence_ids, elem)
            && let Some(source) = lines.get(source_lines.clone())
            && trimmed == text
            && source
                .iter()
                .flat_map(|line| &line.words)
                .all(|word| !word.text.is_empty() && !word.text.chars().any(char::is_whitespace))
        {
            observe_inline_word_occurrences(
                start,
                source.iter().map(|line| line.words.as_slice()),
                ids,
                &mut **observer,
            );
        }
        if let Some(observer) = observe.as_mut() {
            let band = match elem {
                ContentElement::Paragraph { lines: owned, .. } => lines.get(owned.clone()).and_then(|owned_lines| {
                    let mut words = owned_lines.iter().flat_map(|line| line.words.iter());
                    let first = words.next()?;
                    words.try_fold(
                        (first.top, first.top.checked_add(first.height)?),
                        |(top, bottom), word| Some((top.min(word.top), bottom.max(word.top.checked_add(word.height)?))),
                    )
                }),
                ContentElement::Table { y, bottom, .. } => bottom.map(|bottom| (*y, bottom)),
            };
            observer(start..output.len(), band);
        }
    }

    output
}

/// Flatten hOCR-derived paragraph elements to unformatted text, joined by
/// blank lines (#185).
///
/// This used to also promote large-font, short, single-line paragraphs to
/// `## ` markdown headings using the average `x_fsize` captured per
/// paragraph by `hocr_parser::parse_hocr_to_internal_document`. That baked
/// markdown syntax directly into `OcrExtractionResult::content`, which is
/// consumed unrendered by callers that expect `Plain` output (e.g. the
/// `flat_ocr_page_document` fallback in `extractors/pdf/ocr.rs`), leaking
/// `## ` into supposedly-plain text. It also duplicated the document-global
/// structure pipeline, which classifies headings from the same `x_fsize`
/// attribute across the whole document and is strictly better informed than
/// a single page's local heuristic. That pipeline (driven by
/// `hocr_document`/`internal_document`, not this string) is now the sole
/// owner of heading detection for routes that have it; this function only
/// flattens text. The standalone-image path, which has no structure
/// pipeline behind it, keeps its own font-size-based heading promotion in
/// `extractors/image.rs`, expressed as real `Heading` elements rather than
/// pre-escaped markdown text.
fn flatten_hocr_elements_to_text(elements: &[crate::types::internal::InternalElement]) -> String {
    serialize_hocr_elements(elements, |_, _| {})
}

fn serialize_hocr_elements(
    elements: &[crate::types::internal::InternalElement],
    mut observe: impl FnMut(usize, usize),
) -> String {
    let mut output = String::new();
    for (index, element) in elements.iter().enumerate() {
        if matches!(element.kind, ElementKind::PageBreak) || element.text.is_empty() {
            continue;
        }
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        observe(index, output.len());
        output.push_str(&element.text);
    }
    output
}

fn capture_retained_hocr_read(
    elements: &[crate::types::internal::InternalElement],
    occurrences: Vec<crate::ocr::hocr_parser::HocrWordOccurrence>,
    dimensions: (u32, u32),
) -> Option<crate::types::formats::RetainedHocrRead> {
    use crate::types::formats::{RetainedHocrOccurrence, RetainedHocrRead};
    if occurrences.is_empty() || dimensions.0 == 0 || dimensions.1 == 0 {
        return None;
    }
    let mut starts = vec![None; elements.len()];
    let transcript = serialize_hocr_elements(elements, |index, start| starts[index] = Some(start));
    if transcript.len() > 16 * 1024 {
        return None;
    }
    let occurrences = occurrences
        .into_iter()
        .map(|word| {
            let index = usize::try_from(word.element).ok()?;
            let start = starts.get(index).copied().flatten()?;
            let element = elements.get(index)?;
            let transcript_bytes = start.checked_add(word.bytes.start)?..start.checked_add(word.bytes.end)?;
            let [left, top, right, bottom] = word.bounds;
            if left >= right
                || top >= bottom
                || right > dimensions.0
                || bottom > dimensions.1
                || transcript.get(transcript_bytes.clone())? != element.text.get(word.bytes.clone())?
            {
                return None;
            }
            Some(RetainedHocrOccurrence {
                id: word.id,
                element: element.id.clone(),
                element_bytes: word.bytes,
                owner_bytes: start..start.checked_add(element.text.len())?,
                owner_bounds: element.bbox,
                transcript_bytes,
                bounds: word.bounds,
            })
        })
        .collect::<Option<_>>()?;
    Some(RetainedHocrRead {
        transcript,
        dimensions,
        occurrences,
        inline_page: None,
        plain_document: None,
    })
}

fn document_hocr_receipt(
    read: &crate::types::formats::RetainedHocrRead,
    doc: &mut InternalDocument,
) -> Option<crate::types::formats::RetainedHocrProjection> {
    let page = read.inline_page.as_ref();
    let rendering = crate::rendering::render_plain_with_spans(doc);
    if rendering.text.len() > 16 * 1024 || doc.elements.len() > 1024 {
        return None;
    }
    let mut ranges = Vec::new();
    for occurrence in &read.occurrences {
        if page.is_some_and(|page| !page.ranges.iter().any(|(id, _)| *id == occurrence.id)) {
            continue;
        }
        let Some(bounds) = occurrence.owner_bounds.as_ref() else {
            continue;
        };
        let owner = read.transcript.get(occurrence.owner_bytes.clone())?;
        let matches = |index: usize| {
            let element = &doc.elements[index];
            element.bbox.as_ref().is_some_and(|actual| {
                (actual.x0, actual.y0, actual.x1, actual.y1) == (bounds.x0, bounds.y0, bounds.x1, bounds.y1)
            }) && element.text == owner
        };
        let mut owners = (0..doc.elements.len()).filter(|&index| matches(index));
        let Some(index) = owners.next() else { continue };
        if owners.next().is_some()
            || read.occurrences.iter().any(|other| {
                other.owner_bytes != occurrence.owner_bytes
                    && read.transcript.get(other.owner_bytes.clone()) == Some(owner)
                    && other.owner_bounds.as_ref().is_some_and(|other| {
                        (other.x0, other.y0, other.x1, other.y1) == (bounds.x0, bounds.y0, bounds.x1, bounds.y1)
                    })
            })
        {
            continue;
        }
        let Some((start, end)) = rendering.spans.by_element[index] else {
            continue;
        };
        let end = end.min(rendering.spans.body_end);
        if rendering.text.get(start..end).map(str::trim_end) != Some(owner) {
            continue;
        }
        let range =
            start.checked_add(occurrence.element_bytes.start)?..start.checked_add(occurrence.element_bytes.end)?;
        if range.end <= end && rendering.text.get(range.clone()) == owner.get(occurrence.element_bytes.clone()) {
            ranges.push((occurrence.id, range));
            doc.elements[index]
                .ocr_source_spans
                .push(crate::types::internal::OcrSourceSpan {
                    owner: occurrence.element.clone(),
                    occurrence: occurrence.id,
                    replacement: None,
                    insertion: None,
                    panel_order: None,
                    source: occurrence.element_bytes.clone(),
                    destination: occurrence.element_bytes.start,
                });
        }
    }
    (!ranges.is_empty()).then_some(crate::types::formats::RetainedHocrProjection {
        text: rendering.text,
        ranges,
    })
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) fn serialize_hocr_occurrences(
    hocr: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    expected: &str,
) -> Option<Vec<crate::ocr::hocr_parser::HocrWordOccurrence>> {
    let (parsed, receipts) = crate::ocr::hocr_parser::parse_hocr_with_occurrences(hocr, dictionary_filter, page_offset);
    let mut starts = vec![None; parsed.document.elements.len()];
    let replay = serialize_hocr_elements(&parsed.document.elements, |index, start| starts[index] = Some(start));
    if replay != expected {
        return None;
    }
    let mut receipts = receipts?;
    for receipt in &mut receipts {
        let index = usize::try_from(receipt.element).ok()?;
        let offset = starts.get(index).copied().flatten()?;
        let element = parsed.document.elements.get(index)?;
        let local = element.text.get(receipt.bytes.clone())?;
        let bytes = offset.checked_add(receipt.bytes.start)?..offset.checked_add(receipt.bytes.end)?;
        if replay.get(bytes.clone())? != local {
            return None;
        }
        receipt.bytes = bytes;
    }
    Some(receipts)
}

#[cfg(all(test, feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "execution/hocr_occurrence_tests.rs"]
mod hocr_occurrence_tests;

/// Tesseract's call into [`drop_document_elements_claimed_by_tables`] (#1571). `hocr_document` is parsed from the raw
/// hOCR before table detection runs, and `build_content_with_inline_tables` repairs only the `content`
/// string (and is skipped for Plain/Djot output), so the element tree needs this regardless of
/// `output_format`. ~keep
fn filter_elements_covered_by_tables(document: &mut InternalDocument, tables: &[OcrTable], ignore_marks: bool) {
    drop_document_elements_claimed_by_tables(
        document,
        tables
            .iter()
            .filter_map(|table| Some((ocr_table_bbox(table)?, table.cells.as_slice()))),
        ignore_marks,
    )
}

fn publish_hocr_table_rows(
    document: &mut InternalDocument,
    tables: &mut [OcrTable],
    hocr: Option<&str>,
    tsv: Option<&str>,
    config: &TesseractConfig,
    policy: ImageOcrPolicy,
    limits: &SecurityLimits,
) {
    let leader_aware = matches!(
        policy,
        ImageOcrPolicy::StandaloneAutoTableRows | ImageOcrPolicy::StandaloneDotLeaderRows
    ) || (config.known_full_page_scan && config.psm == TessPageSegMode::PSM_SINGLE_BLOCK as u8);
    if let Some(leaders) = hocr
        .zip(tsv)
        .filter(|_| leader_aware)
        .and_then(|(hocr, tsv)| reconcile_retained_table_leaders(hocr, document, tables, tsv, config, limits))
    {
        // An exact-only match cannot resolve which physical row owned the table slot.
        if let RetainedTableLeaders::Reconciled(reconciled) = leaders {
            *document = *reconciled;
            claim_rows_left_by_proof(document, tables);
        }
        return;
    }

    let allow_dot_leader = policy == ImageOcrPolicy::StandaloneDotLeaderRows;
    let reconciled = hocr.and_then(|hocr| {
        tsv.and_then(|tsv| {
            reconcile_fragmented_hocr_table_rows(
                hocr,
                document,
                tables,
                tsv,
                FragmentedTablePolicy {
                    config,
                    allow_dot_leader,
                },
                limits,
            )
        })
        .or_else(|| {
            reconcile_grouped_hocr_table_rows(hocr, document, tables, config.page_number, allow_dot_leader)
                .map(|document| (document, Vec::new()))
        })
    });
    if let Some((reconciled, bounds)) = reconciled {
        if apply_fragmented_reconciliation(document, tables, reconciled, bounds) && leader_aware {
            claim_rows_left_by_proof(document, tables);
        }
    } else {
        filter_elements_covered_by_tables(document, tables, leader_aware);
    }
}

/// Claim the rows a leader-aware proof could not match out of the document it returned. The proof
/// leaves those lines deliberately, so only a row match may remove one; the table's rectangle must
/// not claim every line its centre falls in (#2503).
fn claim_rows_left_by_proof(document: &mut InternalDocument, tables: &[OcrTable]) {
    if !document.elements.iter().any(|element| !element.text.trim().is_empty()) {
        return;
    }
    drop_document_elements_matching_table_rows(
        document,
        tables
            .iter()
            .filter_map(|table| Some((ocr_table_bbox(table)?, table.cells.as_slice()))),
        true,
    );
}

fn ocr_table_bbox(table: &OcrTable) -> Option<BoundingBox> {
    let bbox = table.bounding_box.as_ref()?;
    Some(BoundingBox {
        x0: f64::from(bbox.left),
        y0: f64::from(bbox.top),
        x1: f64::from(bbox.right),
        y1: f64::from(bbox.bottom),
    })
}

fn reconcile_grouped_hocr_table_rows(
    hocr: &str,
    document: &InternalDocument,
    tables: &[OcrTable],
    page_number: u32,
    ignore_marks: bool,
) -> Option<InternalDocument> {
    let [table] = tables else {
        return None;
    };
    let bbox = ocr_table_bbox(table)?;
    let groups_table_lines = document
        .elements
        .iter()
        .any(|element| element.text.trim().contains('\n') && element_center_within_table(element, &bbox));
    if !groups_table_lines || table_retains_region_words(&document.elements, &bbox, &table.cells) {
        return None;
    }
    Some(parse_hocr_without_claimed_table_rows(
        hocr,
        page_number,
        &bbox,
        &table.cells,
        ignore_marks,
    ))
}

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

/// Source resolution assumed when OCR receives the original image unchanged and the caller did
/// not tell us what resolution it really is.
///
/// Only a fallback. `TesseractConfig::source_dpi`, when the caller knows the true value, takes
/// precedence — see [`prepare_decided_ocr_image`].
const RAW_IMAGE_SOURCE_DPI: i32 = 72;
/// Source resolution retained when explicit DPI normalization fails.
const PREPROCESSING_FALLBACK_SOURCE_DPI: i32 = 300;
/// Pixel stride used by phase-sensitive classifier regression fixtures.
#[cfg(test)]
const DEFAULT_PREPROCESSING_SAMPLE_STRIDE: usize = 4;
/// Minimum normalized mean luminance for automatic document-page preprocessing.
const CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD: f64 = 0.90;
/// Normalized luminance of the paper of a plain white page; a paper level above it is never read
/// as ink, so a white page keeps the historical split exactly.
const CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD: f64 = 0.90;
/// Minimum summed RGB channel value equivalent to the light-pixel threshold.
const CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD: u16 =
    (CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD * RGB_CHANNEL_MAX * RGB_CHANNEL_COUNT as f64).ceil() as u16;
/// Minimum paper-coloured fraction for automatic document-page preprocessing.
const CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD: f64 = 0.80;
/// Half-width, in grey levels, of the band below a raster's paper level that is still paper.
///
/// Absorbs glyph anti-aliasing, JPEG blocking and scanner noise: the edge of the paper is not one
/// exact level but a ramp down from the bulk of it.
const CLEAN_PAGE_PAPER_BAND_LEVELS: usize = 12;
/// Share of the lightest pixels taken as the raster's paper level.
///
/// The paper is the bulk of the lightest pixels, not the maximum: one specular spot or a stray
/// bright pixel is not paper, while a page keeps at least this share within its paper level.
const CLEAN_PAGE_PAPER_TOP_SHARE: f64 = 0.15;
/// Darkest normalized luminance a raster's paper bulk may have and still count as paper.
///
/// Lightly tinted and aged paper sits below the 90% near-white level — the #3337 tinted scans are
/// 214,224,238, 88% of the channel range — while a photographed page in shade (75%) and a photo's
/// background both stay below this floor and keep their raw pixels.
const CLEAN_PAGE_MIN_PAPER_LUMINANCE: f64 = 0.80;
/// Minimum separation between background and foreground luminance modes. ~keep
const CLEAN_PAGE_MIN_FOREGROUND_CONTRAST: f64 = 0.20;
/// Minimum image fraction required before a lower foreground mode counts as significant. ~keep
const CLEAN_PAGE_DARK_PIXEL_FRACTION_THRESHOLD: f64 = 0.005;
/// Minimum population required for the lower foreground mode on small rasters. ~keep
const CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD: usize = 8;
/// Largest share of the raster that ink may cover on a page whose paper level is dominant.
///
/// A page of text inks 1-11% of its pixels; the shaded and graphic controls ink 18% or more, and
/// for those the page mean and the ink colour decide. Reading the paper level from the raster
/// (#3337) makes foreground mean ink on a tinted page, where the old fixed near-white split made
/// the tint itself the foreground, so sparse ink is the tint-independent page signal.
const CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION: f64 = 0.15;
const CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_NUMERATOR: usize = 3;
const CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_DENOMINATOR: usize = 4;
const CLEAN_PAGE_TEXT_COMPONENT_MIN_NARROW_ASPECT_RATIO: usize = 3;
/// Largest spread between the RGB channels of dark ink that still counts as neutral: black, slate, brown-black. ~keep
/// Coloured graphics have ink far above it; scan noise on black stays below it. The photo-title check keeps its own
/// limit: it asks whether a background is near white, not what hue the ink has.
const INK_NEUTRAL_CHANNEL_SPREAD: u8 = 40;
/// Maximum value of an 8-bit RGB channel.
const RGB_CHANNEL_MAX: f64 = u8::MAX as f64;
/// Number of channels in an RGB pixel.
const RGB_CHANNEL_COUNT: usize = 3;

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

/// The preprocessing that OCR applies to this raster, or `None` when the raster passes through
/// unchanged. The one place that decides it; the default check scans every pixel.
pub(crate) fn ocr_preprocessing_decision<'a>(
    rgb_data: &[u8],
    width: u32,
    height: u32,
    preprocessing: Option<&'a crate::types::ImagePreprocessingConfig>,
    known_full_page_scan: bool,
    tessdata_model: crate::core::config::TessdataModel,
) -> Option<std::borrow::Cow<'a, crate::types::ImagePreprocessingConfig>> {
    match preprocessing {
        Some(preprocessing) => Some(std::borrow::Cow::Borrowed(preprocessing)),
        None if known_full_page_scan => Some(std::borrow::Cow::Owned(known_full_page_scan_preprocessing(
            tessdata_model,
        ))),
        None if should_apply_default_preprocessing(rgb_data, width, height) => {
            Some(std::borrow::Cow::Owned(page_preprocessing(tessdata_model)))
        }
        None => None,
    }
}

/// The preprocessing a page-like raster gets when the caller selected none.
///
/// The best model reads the contrast-enhanced grayscale page better than its Otsu binarization;
/// the fast model does not. Measured with build 1ffe8f20c8, psm 11, deskew off, on the 48 OCR
/// benchmark fixtures both models read under all three policies: best TF1 Otsu .670, no
/// binarization .684, no binarization with contrast .697 (financial_table_1 .863 -> .997,
/// balance_sheet_1 .625 -> .974, ocr_image.* about +.08, docling_scanned .664 -> .701;
/// rtl_hebrew_scanned .880 -> .839); fast Otsu .666, no binarization .665. Of the two unbinarized
/// policies only the contrast one has a native workspace model (`native_image_budget`). ~keep
fn page_preprocessing(tessdata_model: crate::core::config::TessdataModel) -> crate::types::ImagePreprocessingConfig {
    match tessdata_model {
        crate::core::config::TessdataModel::Best => crate::types::ImagePreprocessingConfig {
            binarization_method: "none".into(),
            // Configuration validation rejects deskew without binarization.
            deskew: false,
            contrast_enhance: true,
            ..Default::default()
        },
        crate::core::config::TessdataModel::Fast => Default::default(),
    }
}

/// Whether a known full-page scan read with the fast model and no caller-selected preprocessing is
/// binarized; the best model takes [`page_preprocessing`].
///
/// Measured with build 1ffe8f20c8 on the 12 English OCR benchmark PDFs, explicit Otsu against
/// explicit no binarization (deskew off in both; deskew changed no score): TF1 rose on 8
/// (docling_scanned .667 -> .745, nougat_009 .857 -> .909, nougat_005 .925 -> .953, nougat_012
/// .987 -> .995), fell on nougat_001 (.960 -> .953), and SF1 fell on 6 (docling .156 -> .092,
/// multi_page .079 -> .026). No page property measured (source ppi, paper level, mid-tone
/// share, colour) separates nougat_001 from the gains. Flipping this also needs a native
/// workspace model for unbinarized, uncontrasted preprocessing (`native_image_budget` has
/// none, so such a policy cannot qualify a reduced JPEG or a budgeted upscale) and a
/// `TESSERACT_RESULT_SCHEMA_VERSION` bump. ~keep
const KNOWN_FULL_PAGE_SCAN_BINARIZES: bool = true;

/// The preprocessing a known full-page scan gets when the caller selected none.
fn known_full_page_scan_preprocessing(
    tessdata_model: crate::core::config::TessdataModel,
) -> crate::types::ImagePreprocessingConfig {
    if tessdata_model == crate::core::config::TessdataModel::Best {
        return page_preprocessing(tessdata_model);
    }
    if KNOWN_FULL_PAGE_SCAN_BINARIZES {
        return Default::default();
    }
    // Configuration validation rejects deskew without binarization.
    crate::types::ImagePreprocessingConfig {
        binarization_method: "none".into(),
        deskew: false,
        ..Default::default()
    }
}

/// `target_dpi` always comes from the (Tesseract-specific) `preprocessing` config, which takes
/// precedence when explicitly set. The dimension/auto-adjust limits have no home in
/// `ImagePreprocessingConfig`, so they come from the real `ImageExtractionConfig` when the caller
/// has one, instead of being silently defaulted (issue #209).
pub(crate) fn ocr_dpi_config(
    preprocessing: &crate::types::ImagePreprocessingConfig,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> crate::types::ImageDpiConfig {
    crate::types::ImageDpiConfig {
        target_dpi: preprocessing.target_dpi,
        skip_upscale: preprocessing.skip_upscale,
        ..images_config.map(Into::into).unwrap_or_default()
    }
}

struct PreparedOcrImage {
    data: Vec<u8>,
    width: u32,
    height: u32,
    source_dpi: i32,
    apply_pix_preprocessing: bool,
    raw_ocr_source_frame: Option<crate::types::formats::RawOcrSourceFrame>,
    preprocessing: Option<crate::types::ImagePreprocessingConfig>,
    image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
}

/// Prepare the raster Tesseract will recognize, and report the resolution it should be told.
///
/// `known_source_dpi` is the true resolution of `rgb_data` when the caller knows it (the PDF OCR
/// route derives it from the render, and [`resolve_known_source_dpi`] also reads it from PNG
/// density metadata), and `None` when it genuinely does not (raw images handed in by a user).
/// Both branches below honour it: the unpreprocessed branch reports it verbatim instead of the
/// [`RAW_IMAGE_SOURCE_DPI`] assumption, and the preprocessed branch feeds it to DPI normalization
/// so the resize scales from the real resolution.
///
/// `known_full_page_scan` is the PDF OCR route's own scan-detection density check result, when
/// the caller knows it (`TesseractConfig::known_full_page_scan`); `false` for every caller that
/// does not, including bare images handed in by a user. When `true`, the default preprocessing
/// path is taken unconditionally instead of deferring to [`should_apply_default_preprocessing`]'s
/// pixel-brightness heuristic -- a known scan page must not skip the default resample,
/// binarisation and deskew just because shaded table rows or a grey background read as dark
/// (GH#1894). The heuristic remains the only signal for a caller with no scan-detection result of
/// its own.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn prepare_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
    known_full_page_scan: bool,
) -> PreparedOcrImage {
    let preprocessing = ocr_preprocessing_decision(
        &rgb_data,
        width,
        height,
        preprocessing,
        known_full_page_scan,
        crate::core::config::TessdataModel::Fast,
    );
    prepare_decided_ocr_image(
        rgb_data,
        width,
        height,
        preprocessing.as_deref(),
        images_config,
        ci_debug_enabled,
        known_source_dpi,
    )
}

fn prepare_decided_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
) -> PreparedOcrImage {
    let Some(preprocessing) = preprocessing else {
        return PreparedOcrImage {
            data: rgb_data,
            width,
            height,
            // The image is passed through untouched, so its resolution is whatever the caller
            // says it is; 72 remains the assumption only when nobody knows.
            source_dpi: known_source_dpi.map_or(RAW_IMAGE_SOURCE_DPI, |dpi| dpi.round() as i32),
            apply_pix_preprocessing: false,
            raw_ocr_source_frame: None,
            preprocessing: None,
            image_preprocessing: None,
        };
    };
    prepare_preprocessed_ocr_image(
        rgb_data,
        width,
        height,
        preprocessing,
        images_config,
        ci_debug_enabled,
        known_source_dpi,
    )
}

/// The channel sum at or above which a pixel of this raster counts as paper, or `None` when the
/// raster holds no paper bulk.
///
/// The paper is the bulk of the lightest pixels ([`CLEAN_PAGE_PAPER_TOP_SHARE`]); its lower edge is
/// the paper/ink split. A plain white page's edge sits at or above the historical
/// [`CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD`], which then remains the split, so white pages keep the
/// exact behaviour they had. A darker paper, a tint for instance, lowers the split until the tint
/// counts as paper while the ink still does not.
fn paper_channel_sum_floor(rgb_data: &[u8], pixel_count: usize) -> Option<u16> {
    let mut luminance_histogram = [0usize; u8::MAX as usize + 1];
    for pixel in rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0 {
        let channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
        luminance_histogram[usize::from(((channel_sum + 1) / RGB_CHANNEL_COUNT as u16) as u8)] += 1;
    }

    let top_pixels = (pixel_count as f64 * CLEAN_PAGE_PAPER_TOP_SHARE).ceil() as usize;
    let mut lighter_pixels = 0usize;
    let mut paper_level = None;
    for level in (0..=usize::from(u8::MAX)).rev() {
        lighter_pixels += luminance_histogram[level];
        if lighter_pixels >= top_pixels {
            paper_level = Some(level);
            break;
        }
    }
    let paper_level = paper_level?;
    if (paper_level as f64) < CLEAN_PAGE_MIN_PAPER_LUMINANCE * RGB_CHANNEL_MAX {
        return None;
    }
    let paper_edge = paper_level.saturating_sub(CLEAN_PAGE_PAPER_BAND_LEVELS);
    let paper_edge_sum = u16::try_from(paper_edge).ok()?.saturating_mul(RGB_CHANNEL_COUNT as u16);
    Some(paper_edge_sum.min(CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD))
}

/// Classify bright, page-like RGB images that benefit from the default OCR preprocessing path.
///
/// "Page-like" means one dominant paper level covering most of the raster: white for a plain scan,
/// a light tint for a shaded or aged one. The paper level is measured from the raster instead of
/// compared with a fixed near-white value, so a tinted table page still takes the default
/// preprocessing — and with it the glyph-height DPI resample — instead of reaching the backend at
/// its own low resolution with 9 px digits (#3337, following the low-ppi picture case of #2503).
fn should_apply_default_preprocessing(rgb_data: &[u8], width: u32, height: u32) -> bool {
    let Some(pixel_count) = (width as usize).checked_mul(height as usize) else {
        return false;
    };
    let Some(expected_len) = pixel_count.checked_mul(RGB_CHANNEL_COUNT) else {
        return false;
    };
    if pixel_count == 0 || rgb_data.len() != expected_len {
        return false;
    }

    let Some(light_channel_floor) = paper_channel_sum_floor(rgb_data, pixel_count) else {
        return false;
    };

    let mut channel_sum = 0u128;
    let mut light_channel_sum = 0u128;
    let mut foreground_channel_sum = 0u128;
    let mut light_pixels = 0usize;
    let mut foreground_pixels = 0usize;
    let mut foreground_histogram = [0usize; 256];
    let mut foreground_by_darkest = [0usize; 256];
    let mut coloured_by_darkest = [0usize; 256];

    for pixel in rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0 {
        let pixel_channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
        channel_sum += u128::from(pixel_channel_sum);
        if pixel_channel_sum >= light_channel_floor {
            light_channel_sum += u128::from(pixel_channel_sum);
            light_pixels += 1;
        } else {
            foreground_channel_sum += u128::from(pixel_channel_sum);
            foreground_pixels += 1;
            foreground_histogram[((pixel_channel_sum + 1) / RGB_CHANNEL_COUNT as u16) as usize] += 1;
            let darkest = pixel[0].min(pixel[1]).min(pixel[2]);
            let spread = pixel[0].max(pixel[1]).max(pixel[2]) - darkest;
            foreground_by_darkest[usize::from(darkest)] += 1;
            coloured_by_darkest[usize::from(darkest)] += usize::from(spread > INK_NEUTRAL_CHANNEL_SPREAD);
        }
    }
    let pixel_count_f64 = pixel_count as f64;
    let max_pixel_channel_sum = RGB_CHANNEL_MAX * RGB_CHANNEL_COUNT as f64;
    let bright_mean =
        channel_sum as f64 / (pixel_count_f64 * max_pixel_channel_sum) >= CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD;
    if light_pixels as f64 / pixel_count_f64 < CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD {
        return false;
    }
    if foreground_pixels == 0 {
        return true;
    }

    let background_luminance = light_channel_sum as f64 / (light_pixels as f64 * max_pixel_channel_sum);
    let foreground_luminance = foreground_channel_sum as f64 / (foreground_pixels as f64 * max_pixel_channel_sum);
    let strong_contrast = background_luminance - foreground_luminance >= CLEAN_PAGE_MIN_FOREGROUND_CONTRAST;
    if bright_mean && strong_contrast {
        return true;
    }
    if !bright_mean && !strong_contrast {
        return false;
    }

    // Dense dark glyphs can lower the page mean on a light background. Confirm text structure. ~keep
    let paper_luminance_floor = (light_channel_floor / RGB_CHANNEL_COUNT as u16) as u8;
    let Some((lower_mode_max, ink_pixels)) = ink_split(
        &foreground_histogram,
        foreground_pixels,
        pixel_count,
        bright_mean,
        paper_luminance_floor,
    ) else {
        return false;
    };
    // A dark mean from mostly coloured ink is a graphic, not dense text; it keeps its raw pixels. ~keep
    if !bright_mean && ink_is_coloured(&foreground_by_darkest, &coloured_by_darkest, lower_mode_max) {
        return false;
    }
    lower_mode_has_text_structure(
        rgb_data,
        width as usize,
        height as usize,
        lower_mode_max,
        ink_pixels,
        (!bright_mean).then_some(foreground_pixels),
    )
}

/// The dark-mean lane's ink/shading split: the highest foreground luminance that is ink, and the
/// number of pixels the split covers.
///
/// The lower mode separates ink from pale shading *inside* the foreground. A tinted page has no
/// shading — its paper is no longer foreground (#3337) — so the whole foreground is ink, and
/// sparse ink (a heading, a half-filled form, 9 px digits) can miss both the lower mode's share of
/// the page and its population. That substitute arm is bounded by [`CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION`]
/// and by the caller's ink-colour and text-structure checks, so it needs only a minimal ink count.
///
/// The returned count is the population of the mask
/// [`lower_mode_has_text_structure`] builds for this split, not the foreground count: the mask
/// selects foreground pixels by luminance bin, and the bins at the paper edge are narrower.
fn ink_split(
    foreground_histogram: &[usize; 256],
    foreground_pixels: usize,
    pixel_count: usize,
    bright_mean: bool,
    paper_luminance_floor: u8,
) -> Option<(u8, usize)> {
    let lower_mode = foreground_lower_mode(foreground_histogram).filter(|(_, lower_mode_pixels)| {
        *lower_mode_pixels >= CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD
            && *lower_mode_pixels as f64 >= CLEAN_PAGE_DARK_PIXEL_FRACTION_THRESHOLD * pixel_count as f64
    });
    if lower_mode.is_some() {
        return lower_mode;
    }
    let sparse_foreground = foreground_pixels as f64 <= CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION * pixel_count as f64;
    if bright_mean || !sparse_foreground {
        return None;
    }
    let ink_pixels: usize = foreground_histogram[..=usize::from(paper_luminance_floor)].iter().sum();
    (ink_pixels >= CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD).then_some((paper_luminance_floor, ink_pixels))
}

/// More than half of the ink is coloured. Ink is every foreground pixel whose darkest channel is in the lower mode.
/// Pure blue text has a channel mean of 85, so the lower mode can leave it out, but its darkest channel is 0, as for
/// black ink. Pale shading keeps a high darkest channel and stays out of the ink. ~keep
fn ink_is_coloured(
    foreground_by_darkest: &[usize; 256],
    coloured_by_darkest: &[usize; 256],
    lower_mode_max: u8,
) -> bool {
    let ink_bins = ..=usize::from(lower_mode_max);
    let ink: usize = foreground_by_darkest[ink_bins].iter().sum();
    let coloured_ink: usize = coloured_by_darkest[ink_bins].iter().sum();
    coloured_ink * 2 > ink
}

/// The lower foreground mode of a raster with a light ground, or `None`.
///
/// The fixed near-white split here is deliberate and is not the paper level
/// [`should_apply_default_preprocessing`] measures. This asks whether a raster has a light ground
/// at all, because the hidden-text-layer check compares OCR words against a visibly light page;
/// the preprocessing decision must also accept tinted paper, which answers `None` here and keeps
/// the hidden-layer route it had.
#[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn light_page_foreground_mode(histogram: &[usize; 256]) -> Option<u8> {
    let light_threshold = (CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD * RGB_CHANNEL_MAX).ceil() as usize;
    let light: usize = histogram[light_threshold..].iter().sum();
    let pixels: usize = histogram.iter().sum();
    if (light as f64) < pixels as f64 * CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD {
        return None;
    }
    foreground_lower_mode(histogram).map(|(threshold, _)| threshold)
}

fn foreground_lower_mode(histogram: &[usize; 256]) -> Option<(u8, usize)> {
    let total_count: usize = histogram.iter().sum();
    let total_weight: u128 = histogram
        .iter()
        .enumerate()
        .map(|(value, count)| value as u128 * *count as u128)
        .sum();
    let mut lower_count = 0usize;
    let mut lower_weight = 0u128;
    let mut best: Option<(f64, u8, usize, f64, f64)> = None;

    for (threshold, &count) in histogram.iter().enumerate().take(u8::MAX as usize) {
        lower_count += count;
        lower_weight += threshold as u128 * count as u128;
        let upper_count = total_count - lower_count;
        if lower_count == 0 || upper_count == 0 {
            continue;
        }
        let lower_mean = lower_weight as f64 / lower_count as f64;
        let upper_mean = (total_weight - lower_weight) as f64 / upper_count as f64;
        let separation = upper_mean - lower_mean;
        let between_class_variance = lower_count as f64 * upper_count as f64 * separation * separation;
        if best
            .as_ref()
            .is_none_or(|(variance, ..)| between_class_variance > *variance)
        {
            best = Some((
                between_class_variance,
                threshold as u8,
                lower_count,
                lower_mean,
                upper_mean,
            ));
        }
    }

    let (_, threshold, lower_count, lower_mean, upper_mean) = best?;
    ((upper_mean - lower_mean) / RGB_CHANNEL_MAX >= CLEAN_PAGE_MIN_FOREGROUND_CONTRAST)
        .then_some((threshold, lower_count))
}

fn lower_mode_has_text_structure(
    rgb_data: &[u8],
    width: usize,
    height: usize,
    lower_mode_max: u8,
    lower_mode_pixels: usize,
    dense_foreground_pixels: Option<usize>,
) -> bool {
    if width.checked_mul(height) != Some(rgb_data.len() / RGB_CHANNEL_COUNT) {
        return false;
    }
    let lower_mode_mask: Vec<bool> = rgb_data
        .as_chunks::<RGB_CHANNEL_COUNT>()
        .0
        .iter()
        .map(|pixel| {
            let channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
            (channel_sum + 1) / RGB_CHANNEL_COUNT as u16 <= u16::from(lower_mode_max)
        })
        .collect();
    // A filled panel also passes the legacy narrow-glyph exemption. In the new
    // dark-mean lane, open glyph shapes must explain the foreground instead. ~keep
    mask_has_text_structure(
        &lower_mode_mask,
        width,
        height,
        dense_foreground_pixels.unwrap_or(lower_mode_pixels),
        dense_foreground_pixels.is_some(),
    )
}

#[cfg(any(test, all(feature = "pdf", not(target_arch = "wasm32"))))]
pub(crate) fn lower_mode_mask_has_text_structure(
    lower_mode_mask: &[bool],
    width: usize,
    height: usize,
    lower_mode_pixels: usize,
) -> bool {
    mask_has_text_structure(lower_mode_mask, width, height, lower_mode_pixels, false)
}

fn mask_has_text_structure(
    lower_mode_mask: &[bool],
    width: usize,
    height: usize,
    foreground_pixels: usize,
    require_dense_text: bool,
) -> bool {
    let Some(pixel_count) = width.checked_mul(height) else {
        return false;
    };
    if lower_mode_mask.len() != pixel_count {
        return false;
    }

    let mut visited = vec![false; pixel_count];
    let mut component_stack = Vec::new();
    let mut structured_pixels = 0usize;
    let mut largest_structured_component = 0usize;
    for start in 0..pixel_count {
        if !lower_mode_mask[start] || visited[start] {
            continue;
        }
        let component_pixels = structured_component_size(
            lower_mode_mask,
            &mut visited,
            &mut component_stack,
            start,
            (width, height),
            !require_dense_text,
        );
        let Some(total) = structured_pixels.checked_add(component_pixels) else {
            return false;
        };
        structured_pixels = total;
        largest_structured_component = largest_structured_component.max(component_pixels);
    }
    let minimum_pixels = foreground_pixels.div_ceil(2);
    structured_pixels >= minimum_pixels && (!require_dense_text || largest_structured_component < minimum_pixels)
}

fn structured_component_size(
    mask: &[bool],
    visited: &mut [bool],
    stack: &mut Vec<usize>,
    start: usize,
    dimensions: (usize, usize),
    allow_narrow_components: bool,
) -> usize {
    let (width, height) = dimensions;
    stack.clear();
    stack.push(start);
    visited[start] = true;
    let (mut min_x, mut max_x) = (start % width, start % width);
    let (mut min_y, mut max_y) = (start / width, start / width);
    let mut size = 0usize;

    while let Some(index) = stack.pop() {
        let Some(next_size) = size.checked_add(1) else {
            return 0;
        };
        size = next_size;
        let x = index % width;
        let y = index / width;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        let left = x.checked_sub(1).and_then(|_| index.checked_sub(1));
        let right = x
            .checked_add(1)
            .filter(|next_x| *next_x < width)
            .and_then(|_| index.checked_add(1));
        let above = y.checked_sub(1).and_then(|_| index.checked_sub(width));
        let below = y
            .checked_add(1)
            .filter(|next_y| *next_y < height)
            .and_then(|_| index.checked_add(width));
        let neighbors = [left, right, above, below];
        for neighbor in neighbors.into_iter().flatten() {
            if mask[neighbor] && !visited[neighbor] {
                visited[neighbor] = true;
                stack.push(neighbor);
            }
        }
    }

    if component_is_text_like(size, min_x, max_x, min_y, max_y, allow_narrow_components) {
        size
    } else {
        0
    }
}

fn component_is_text_like(
    size: usize,
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    allow_narrow_components: bool,
) -> bool {
    if min_x >= max_x || min_y >= max_y {
        return false;
    }
    let component_width = max_x - min_x + 1;
    let component_height = max_y - min_y + 1;
    let Some(area) = component_width.checked_mul(component_height) else {
        return false;
    };
    let Some(scaled_size) = size.checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_DENOMINATOR) else {
        return false;
    };
    let Some(maximum_fill) = area.checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_NUMERATOR) else {
        return false;
    };
    let short_side = component_width.min(component_height);
    let long_side = component_width.max(component_height);
    let is_narrow = short_side
        .checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MIN_NARROW_ASPECT_RATIO)
        .is_some_and(|minimum_long_side| long_side >= minimum_long_side);
    scaled_size <= maximum_fill || (allow_narrow_components && is_narrow)
}

fn prepare_preprocessed_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: &crate::types::ImagePreprocessingConfig,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
) -> PreparedOcrImage {
    let dpi_config = ocr_dpi_config(preprocessing, images_config);
    // `known_source_dpi` is the whole point of this parameter: passing `None` here makes
    // `normalize_image_dpi_owned` guess the resolution from the text size (72 DPI when it finds
    // none), which on a page rendered at 150 inflates the
    // scale factor to `target_dpi / 72` and drives a Letter page into the `max_image_dimension`
    // clamp — 6x the pixels of the correct resize, carrying no more information, and reported to
    // Tesseract as roughly half the raster's real `scan_res`.
    match normalize_image_dpi_owned(rgb_data, width as usize, height as usize, &dpi_config, known_source_dpi) {
        Ok(result) => {
            let normalized_width = result.dimensions.0 as u32;
            let normalized_height = result.dimensions.1 as u32;
            let source_dpi = result.metadata.final_dpi;
            log_ci_debug(ci_debug_enabled, "dpi_normalization", || {
                format!(
                    "original={}x{} normalized={}x{} target_dpi={} final_dpi={} resized={}",
                    width,
                    height,
                    normalized_width,
                    normalized_height,
                    result.metadata.target_dpi,
                    source_dpi,
                    !result.metadata.skipped_resize
                )
            });
            PreparedOcrImage {
                data: result.rgb_data,
                width: normalized_width,
                height: normalized_height,
                source_dpi,
                apply_pix_preprocessing: true,
                raw_ocr_source_frame: None,
                preprocessing: Some(preprocessing.clone()),
                image_preprocessing: Some(result.metadata),
            }
        }
        Err((error, data)) => {
            tracing::warn!("DPI normalization failed, using original image: {}", error);
            PreparedOcrImage {
                data,
                width,
                height,
                // The image comes back unresized here, so its resolution is still the source
                // one. The 300 fallback is a guess for when there is nothing better.
                source_dpi: known_source_dpi.map_or(PREPROCESSING_FALLBACK_SOURCE_DPI, |dpi| dpi.round() as i32),
                apply_pix_preprocessing: true,
                raw_ocr_source_frame: None,
                preprocessing: Some(preprocessing.clone()),
                image_preprocessing: None,
            }
        }
    }
}

/// Check whether a center point (x, y) lies within a bounding box.
fn point_in_bbox(x: i32, y: i32, left: i32, top: i32, right: i32, bottom: i32) -> bool {
    x >= left && x <= right && y >= top && y <= bottom
}

/// Result of [`extract_elements_via_iterator`]: the extracted elements plus
/// counters distinguishing "nothing to extract" from "extraction degraded"
/// (#192, #180).
struct IteratorExtractionResult {
    elements: Vec<OcrElement>,
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    iterator_word_count: usize,
    retained_text_confidence_stats: Option<RetainedWordConfidenceStats>,
    /// Words the Tesseract result iterator itself failed to extract
    /// (null pointer / invalid parameter / invalid UTF-8 per word), per
    /// `ResultIterator::extract_all_words` (#192).
    skipped_words: usize,
    /// Words whose parent block is a non-flowing-text type (noise, an
    /// embedded image region, or a ruling line) that are now retained in
    /// `elements` instead of being silently dropped (#180).
    non_text_block_word_count: usize,
    /// Fraction of this page's dictionary-checkable words that Tesseract's own DAWG
    /// dictionary (`TesseractAPI::is_valid_word`) rejects as not-a-word. See
    /// [`dictionary_invalid_word_ratio`] for what counts as checkable and why `None`
    /// (rather than `0.0`) means "too few checkable words to be meaningful".
    dict_invalid_word_ratio: Option<f64>,
}

/// Minimum letters a word must have before Tesseract's dictionary lookup is meaningful.
/// Digits, single letters, and punctuation are never in the DAWG dictionary regardless of
/// legitimacy, so scoring them would bias the ratio toward "invalid" on output OCR read
/// perfectly correctly.
const MIN_WORD_LEN_FOR_DICT_CHECK: usize = 3;

/// Minimum number of dictionary-checkable words on a page before
/// [`dictionary_invalid_word_ratio`] reports a ratio at all, mirroring the same
/// conservatism as `OcrQualityThresholds::min_words_for_ocr_output_check`: a short page
/// (a signature block, an exhibit title) does not carry enough checkable words for the
/// ratio to mean anything.
const MIN_DICT_CANDIDATES_FOR_RATIO: usize = 5;

/// Fraction of a page's alphabetic, dictionary-checkable words that Tesseract's own
/// dictionary rejects as not-a-word.
///
/// This is the dictionary-validity supplement to the recognition-noise gate
/// (`is_ocr_recognition_noise` in `extractors::pdf::ocr`): a page of scanned line art
/// noise ("LAAALDLI", "AEA") is read by Tesseract with confident-looking output, so
/// per-word OCR confidence and the fragmented-word-ratio heuristic do not always catch
/// it — but few of its "words" are real dictionary words. `TesseractAPI::is_valid_word`
/// is Tesseract's own DAWG dictionary lookup, and is only usable while the `TesseractAPI`
/// handle that performed this page's OCR is still open (the dictionary lives inside that
/// engine instance) — callers must call this before the API is dropped.
///
/// Returns `None`, never `0.0`, when there are too few dictionary-checkable words to make
/// a ratio meaningful: a `0.0` here would read as "every word is valid" to a caller that
/// cannot tell "no evidence" from "good evidence", and this signal is a veto input, so
/// that conflation would suppress real content.
fn dictionary_invalid_word_ratio(dictionary: &WordDictionary<'_>, words: &[xberg_tesseract::WordData]) -> Option<f64> {
    invalid_word_ratio_from(words, |text| dictionary.is_valid_word(text))
}

/// Pure core of [`dictionary_invalid_word_ratio`], taking dictionary lookup as an injected
/// function (`Some(true)` valid, `Some(false)` invalid, `None` lookup failed / skip) so it
/// is unit-testable without a live `TesseractAPI` handle.
fn invalid_word_ratio_from(
    words: &[xberg_tesseract::WordData],
    is_valid: impl Fn(&str) -> Option<bool>,
) -> Option<f64> {
    let mut candidates = 0usize;
    let mut invalid = 0usize;
    for word in words {
        let text = word.text.trim();
        if text.chars().count() < MIN_WORD_LEN_FOR_DICT_CHECK || !text.chars().all(|c| c.is_alphabetic()) {
            continue;
        }
        match is_valid(text) {
            Some(true) => candidates += 1,
            Some(false) => {
                candidates += 1;
                invalid += 1;
            }
            None => {}
        }
    }
    if candidates < MIN_DICT_CANDIDATES_FOR_RATIO {
        return None;
    }
    Some(invalid as f64 / candidates as f64)
}

/// Block types that historically caused a word to be dropped entirely from
/// `ocr_elements`. Words in these blocks are now retained (tagged with their
/// `block_type` via `iterator_word_to_element`) so text baked into figures,
/// chart axis labels, pull-out captions, and ruling-line regions is not lost
/// from OCR output (#180). Kept as a named set purely to identify and count
/// them for the `non_text_block_word_count` signal.
const NON_TEXT_BLOCK_TYPES: [TessPolyBlockType; 6] = [
    TessPolyBlockType::PT_NOISE,
    TessPolyBlockType::PT_FLOWING_IMAGE,
    TessPolyBlockType::PT_HEADING_IMAGE,
    TessPolyBlockType::PT_PULLOUT_IMAGE,
    TessPolyBlockType::PT_HORZ_LINE,
    TessPolyBlockType::PT_VERT_LINE,
];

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

/// Inserts the `word_iterator_skipped_count` metadata key only when at least one
/// word was actually skipped by the Tesseract result iterator, so callers can use
/// the key's absence (rather than a `0` value) as the "clean extraction" signal.
///
/// Extracted as its own function, separate from the surrounding OCR pipeline, so
/// the presence/absence and exact-value behaviour is unit-testable without a live
/// Tesseract API instance (#192).
fn insert_word_iterator_skipped_count_metadata(
    metadata: &mut HashMap<String, serde_json::Value>,
    skipped_words: usize,
) {
    if skipped_words > 0 {
        metadata.insert(
            "word_iterator_skipped_count".to_string(),
            serde_json::Value::Number(skipped_words.into()),
        );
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
) -> Option<(String, InternalDocument)> {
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
    insert_retained_word_confidence_metadata(metadata, &restored.retained_word_confidence_stats);
    Some((content, restored.document))
}

pub(super) fn insert_retained_word_confidence_metadata(
    metadata: &mut HashMap<String, serde_json::Value>,
    stats: &RetainedWordConfidenceStats,
) {
    for key in [
        "word_count",
        "low_conf_word_count",
        "mean_text_conf",
        "median_word_conf",
        "p10_word_conf",
    ] {
        metadata.remove(key);
    }
    metadata.insert(
        "word_count".to_string(),
        serde_json::Value::Number(stats.word_count().into()),
    );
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

/// Extract OcrElements via Tesseract's iterator APIs with rich metadata.
///
/// Uses ResultIterator for word-level text, bounding boxes, confidence, and font
/// attributes, plus PageIterator for block type and paragraph info. This replaces
/// TSV-based extraction with significantly richer metadata.
fn extract_elements_via_iterator(
    api: &TesseractAPI,
    dictionary: &WordDictionary<'_>,
    page_number: u32,
    min_confidence: f64,
    retained_text: Option<&str>,
) -> Result<IteratorExtractionResult, OcrError> {
    let empty = || IteratorExtractionResult {
        elements: Vec::new(),
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        iterator_word_count: 0,
        retained_text_confidence_stats: None,
        skipped_words: 0,
        non_text_block_word_count: 0,
        dict_invalid_word_ratio: None,
    };

    let page_iter = match api.get_page_iterator() {
        Ok(iter) => iter,
        Err(e) => {
            tracing::warn!(error = %e, "Tesseract page iterator unavailable; falling back to TSV-based OCR element extraction");
            return Ok(empty());
        }
    };

    let blocks = match page_iter.extract_all_blocks() {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!(error = %e, "Failed to extract Tesseract page blocks; falling back to TSV-based OCR element extraction");
            return Ok(empty());
        }
    };

    let paragraph_extraction = match page_iter.extract_all_paragraphs() {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "Failed to extract Tesseract page paragraphs; falling back to TSV-based OCR element extraction");
            return Ok(empty());
        }
    };

    if paragraph_extraction.skipped_no_para_info > 0 || paragraph_extraction.skipped_no_bbox > 0 {
        tracing::warn!(
            skipped_no_para_info = paragraph_extraction.skipped_no_para_info,
            skipped_no_bbox = paragraph_extraction.skipped_no_bbox,
            extracted_paragraphs = paragraph_extraction.paragraphs.len(),
            "Tesseract declined to describe some paragraphs; their words lose the is_crown, \
             is_list_item and justification metadata"
        );
    }

    let paragraphs = paragraph_extraction.paragraphs;

    let result_iter = match api.get_iterator() {
        Ok(iter) => iter,
        Err(e) => {
            tracing::warn!(error = %e, "Tesseract result iterator unavailable; falling back to TSV-based OCR element extraction");
            return Ok(empty());
        }
    };

    let (word_extraction, line_starts) = match result_iter.extract_all_words_with_line_starts() {
        Ok(words) => words,
        Err(e) => {
            tracing::warn!(error = %e, "Tesseract result iterator failed; falling back to TSV-based OCR element extraction");
            return Ok(empty());
        }
    };

    if word_extraction.skipped > 0 {
        tracing::warn!(
            skipped_words = word_extraction.skipped,
            extracted_words = word_extraction.words.len(),
            "Tesseract result iterator failed to extract some words (null pointer, invalid \
             parameter, or invalid UTF-8); they were dropped from OCR output"
        );
    }

    let dict_invalid_word_ratio = dictionary_invalid_word_ratio(dictionary, &word_extraction.words);
    let retained_text_confidence_stats =
        retained_text.map(|content| retained_text_word_confidence_stats(content, &word_extraction.words));

    let mut words = Vec::new();
    let mut non_text_block_word_count = 0usize;
    let mut line_index = 0usize;

    for (word, &starts_line) in word_extraction.words.iter().zip(&line_starts) {
        line_index += usize::from(starts_line);
        if (word.confidence as f64) < min_confidence {
            continue;
        }

        if word.text.trim().is_empty() {
            continue;
        }

        let cx = (word.left + word.right) / 2;
        let cy = (word.top + word.bottom) / 2;

        let parent_block = blocks
            .iter()
            .find(|b| point_in_bbox(cx, cy, b.left, b.top, b.right, b.bottom));

        let block_type = parent_block.map(|b| b.block_type);

        if let Some(bt) = block_type
            && NON_TEXT_BLOCK_TYPES.contains(&bt)
        {
            non_text_block_word_count += 1;
        }

        let para_info = paragraphs
            .iter()
            .find(|p| point_in_bbox(cx, cy, p.left, p.top, p.right, p.bottom));

        let element = iterator_word_to_element(word, block_type, para_info, page_number);
        words.push((line_index, element));
    }

    Ok(IteratorExtractionResult {
        elements: tesseract_elements_with_lines(words),
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        iterator_word_count: word_extraction.words.len(),
        retained_text_confidence_stats,
        skipped_words: word_extraction.skipped,
        non_text_block_word_count,
        dict_invalid_word_ratio,
    })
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
    let (mut table, mut column_positions) =
        reconstruct_table_with_columns(words, config.table_column_threshold, config.table_row_threshold_ratio);
    drop_leading_caption_row(&mut table);
    merge_disjoint_numeric_columns(&mut table, &mut column_positions, median_word_height(words));
    (table, column_positions)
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
) -> crate::Result<(i32, f32)> {
    let (orient_deg, orient_conf) = detect_rgb_orientation(image_data, *width, *height, bytes_per_pixel)?;
    log_ci_debug(ci_debug_enabled, "orientation_detection", || {
        format!("orientation={}° confidence={:.2}", orient_deg, orient_conf)
    });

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
    Ok((orient_deg, orient_conf))
}

/// What the orientation stage did to a page.
#[derive(Default)]
struct PageOrientation {
    /// Degrees and confidence, when the detector ran.
    detected: Option<(i32, f32)>,
    /// `auto_rotate` was requested but this build cannot detect orientation.
    unavailable: bool,
    /// Detection failed, so the page was read as it is.
    failed: bool,
}

fn auto_rotate_requested(config: &TesseractConfig) -> bool {
    config.preprocessing.as_ref().is_some_and(|p| p.auto_rotate) || config.auto_rotate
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
    )
}

pub(super) fn perform_ocr_source(
    source: OcrSource<'_>,
    config: &TesseractConfig,
    api_pool: &Arc<TesseractApiPool>,
    extraction_config: Option<&ExtractionConfig>,
    models: &ModelContext,
    policy: ImageOcrPolicy,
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
        security_limits: security_limits_for_ocr(config, extraction_config),
        source_raster: std::sync::OnceLock::new(),
    };

    let mut image = request.prepare_page()?;
    request.validate_engine_environment()?;
    let api = request.acquire_engine()?;
    let dictionary = api.word_dictionary();

    let PageOrientation {
        detected: detected_orientation,
        unavailable: auto_rotate_unavailable,
        failed: auto_rotate_failed,
    } = request.orient_page(&mut image);
    // An error is never cached, and the caller keeps the read it already has. ~keep
    if super::TURNED_PAGE_ONLY.try_with(|only| *only).unwrap_or(false) && !detected_orientation.is_some_and(turns_page)
    {
        return Err(OcrError::ProcessingFailed(
            "the page is upright, so it is not read a second time".to_string(),
        ));
    }
    let (ocr_image_width, ocr_image_height) = (image.width, image.height);
    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    let leader_raster = request.set_page_image(&api, &mut image)?;
    #[cfg(not(all(feature = "pdf", not(target_arch = "wasm32"))))]
    request.set_page_image(&api, &mut image)?;
    drop(std::mem::take(&mut image.data));

    let recognition = request.recognize(&api, image.source_dpi)?;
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

    let capture_requested = super::CAPTURE_REGION_HOCR
        .try_with(|&requested| requested)
        .unwrap_or(false);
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

    let mut metadata = primary_read_metadata::build(primary_read_metadata::PrimaryRead {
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
    })?;
    if let Some(outcome) = recognition.script_retry.as_ref() {
        // After the first read's confidence metadata, so the merged page reports its own. ~keep
        script_retry::record(&mut metadata, outcome);
    }

    let (content, ocr_elements) = request.read_primary_text(
        &api,
        &dictionary,
        &raw_content,
        merged_read,
        tsv_data_for_tables,
        &mut metadata,
    );
    let mut page = PageAssembly {
        content,
        mime_type,
        metadata,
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
    request.restore_rejected_regions(
        &mut page,
        &dictionary_filter,
        &detected.rejected_regions,
        hocr_for_tables.as_deref(),
    );
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    let rebuilt_merge = !detected.fully_claimed
        && merge_inputs.as_ref().is_some_and(|inputs| {
            rebuild_merged_page(&mut page, inputs, &dictionary_filter, &detected.rejected_regions)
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
        );
    }
    request.adopt_inline_tables(&mut page, tsv_data_for_tables);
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
    })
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
    /// The decoded source page, read once for every blank-quantity retry on the page.
    source_raster: std::sync::OnceLock<Option<image::RgbImage>>,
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
                Ok(detected) => orientation.detected = Some(detected),
                Err(error) => {
                    tracing::warn!(%error, "Orientation detection failed, proceeding without rotation");
                    orientation.failed = true;
                }
            }
        }

        orientation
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
    /// counters in `metadata`.
    fn read_primary_text(
        &self,
        api: &TesseractAPI,
        dictionary: &WordDictionary<'_>,
        raw_content: &str,
        merged_read: Option<&script_retry::Merged>,
        tsv_data_for_tables: Option<&str>,
        metadata: &mut HashMap<String, serde_json::Value>,
    ) -> (String, Option<Vec<OcrElement>>) {
        let config = self.config;
        let content = strip_control_characters(raw_content).into_owned();
        let retained_text = (config.output_format == "text").then_some(content.as_str());
        let iterator_extraction = if merged_read.is_some() {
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
            insert_retained_word_confidence_metadata(metadata, stats);
        }
        match iterator_extraction {
            Ok(extraction) if !extraction.elements.is_empty() => {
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
            _ => {
                let merged_tsv = merged_read.map(|merged| merged.tsv());
                if let Some(tsv_data) = merged_tsv.as_deref().or(tsv_data_for_tables) {
                    let elements = parse_tsv_to_elements(tsv_data, config.min_confidence, config.page_number);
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
        detected.tables.extend(oriented.into_iter().flatten());
        for (region_index, region) in regions.into_iter().enumerate() {
            if stopped() {
                skipped_for_stop = true;
                break;
            }
            let outcome = self.build_region_table(region_index, region, &detection, single_region);
            detected.fully_claimed |= outcome.claims_page;
            if let Some(read_boxes) = outcome.rejected_boxes {
                detected.rejected_regions.push(read_boxes);
            }
            detected.tables.extend(outcome.table);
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
    ) -> RegionOutcome {
        #[cfg(not(feature = "pdf"))]
        let _ = single_region;
        let mut outcome = RegionOutcome::default();
        if !self.keep_region_candidate(region_index, &mut region) {
            return outcome;
        }
        let Some(table) = self.reconstruct_region_table(region_index, &mut region, detection) else {
            return outcome;
        };

        #[cfg(feature = "pdf")]
        let grid = self.prove_region_grid(table, &region, detection, single_region);
        #[cfg(not(feature = "pdf"))]
        let grid = RegionGrid {
            cells: Some(table),
            claims_page: false,
        };
        let Some(cleaned) = grid.cells else {
            return outcome;
        };
        if !has_table_grid(&cleaned) {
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

        let markdown_table = table_to_markdown(&cleaned);
        outcome.claims_page = grid.claims_page;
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
    ) -> Option<Vec<Vec<String>>> {
        let config = self.config;
        let (width, height) = detection.dimensions;
        let region_left = region.words.iter().map(|w| w.left).min().unwrap_or(0);
        let region_top = region.words.iter().map(|w| w.top).min().unwrap_or(0);
        let region_right = region.words.iter().map(|w| w.left + w.width).max().unwrap_or(0);
        let region_bottom = region.words.iter().map(|w| w.top + w.height).max().unwrap_or(0);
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

        let (mut table, mut column_positions) = reconstruct_cleaned_table(&region.words, config);
        let retry_region = quantity_retry_candidate(&region.words, &table, &column_positions, config, (width, height));
        if let Some(recovered) = self.recover_region_quantity(retry_region.as_ref(), detection) {
            region.push(recovered);
            (table, column_positions) = reconstruct_cleaned_table(&region.words, config);
        }
        orient_table_for_reading_order(&mut table, &mut column_positions, &region.words);
        tracing::debug!(
            target: "xberg::ocr::tables",
            region_index,
            word_count = region.words.len(),
            left = region_left,
            top = region_top,
            right = region_right,
            bottom = region_bottom,
            word_preview = %word_preview,
            raw_rows = table.len(),
            raw_cols = table.first().map_or(0, Vec::len),
            "OCR table region reconstructed"
        );

        (!table.is_empty() && !table[0].is_empty()).then_some(table)
    }

    /// Apply the region's size and semantic gates, keeping only regions worth reconstructing.
    fn keep_region_candidate(&self, region_index: usize, region: &mut TableRegion) -> bool {
        let config = self.config;
        if region.words.len() < MIN_TABLE_CANDIDATE_WORDS {
            tracing::debug!(
                target: "xberg::ocr::tables",
                region_index,
                word_count = region.words.len(),
                min_required = MIN_TABLE_CANDIDATE_WORDS,
                "OCR table region skipped: below MIN_TABLE_CANDIDATE_WORDS"
            );
            return false;
        }
        // The minimum above counts every word Tesseract read, before shading marks are
        // dropped, so a dropped mark changes a table's cells but never whether a table is
        // attempted at all (GH#1858). ~keep
        region.drop_shading_marks(config.table_row_threshold_ratio);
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
            return false;
        }
        true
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
                || {
                    self.source_raster
                        .get_or_init(|| match self.source {
                            OcrSource::Encoded(bytes) => {
                                crate::extraction::image::load_image_for_ocr(bytes, &self.security_limits)
                                    .ok()
                                    .map(image::DynamicImage::into_rgb8)
                            }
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
                },
                self.config,
                retry_region,
                width,
                height,
                self.api_pool.retry(),
                self.models,
            )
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
    ) -> RegionGrid {
        let bbox = region.bounding_box();
        let cleaned = post_process_table(table, false, false);
        #[cfg(not(target_arch = "wasm32"))]
        let sparse = self.prove_sparse_region_grid(cleaned, &bbox, detection, single_region);
        #[cfg(target_arch = "wasm32")]
        let sparse = RegionGrid {
            cells: cleaned,
            claims_page: false,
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
            };
        }
        RegionGrid {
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
    ) {
        // Restore supported lines before paragraphs are flattened or claimed by accepted tables. ~keep
        if let Some(hocr) = hocr_for_tables.filter(|_| !rejected_regions.is_empty())
            && let Some((restored_content, document)) = restore_rejected_table_words(
                hocr,
                dictionary_filter,
                self.config.page_number,
                rejected_regions,
                &mut page.metadata,
            )
        {
            page.content = restored_content;
            page.hocr_document = Some(document);
        }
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
        table.as_ref().map(|(bbox, cells)| (bbox, cells.as_slice())),
        (!protected.is_empty()).then_some(&protected),
    ) else {
        return false;
    };
    // A single table claimed its lines when the merge was parsed. A claim on its box here would take
    // the lines that no cell holds. ~keep
    if table.is_none() {
        page.content = strip_control_characters(&text).into_owned();
        filter_elements_covered_by_tables(&mut document, &page.tables, false);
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
}

impl DetectedTables {
    fn empty() -> Self {
        Self {
            tables: Vec::new(),
            rejected_regions: Vec::new(),
            fully_claimed: false,
        }
    }
}

/// The cells a region's grid proof accepted, and whether it accounts for the whole page's text.
struct RegionGrid {
    cells: Option<Vec<Vec<String>>>,
    claims_page: bool,
}

/// What one candidate table region produced: a table, the words whose restoration it rejected, and
/// whether its grid proof claimed the whole page.
#[derive(Default)]
struct RegionOutcome {
    table: Option<OcrTable>,
    rejected_boxes: Option<Vec<HocrWord>>,
    claims_page: bool,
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
    retry_threshold: Option<f64>,
) -> Result<OcrExtractionResult, OcrError> {
    let image_bytes = std::fs::read(file_path)
        .map_err(|e| OcrError::IOError(format!("Failed to read file '{}': {}", file_path, e)))?;
    process_image_with_retry(
        &image_bytes,
        config,
        cache,
        api_pool,
        output_format,
        ImageOcrPolicy::Default,
        retry_threshold,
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
        retry_threshold,
    )
}

pub(super) fn process_source_with_retry(
    image_bytes: OcrSource<'_>,
    config: &TesseractConfig,
    cache: &OcrCache,
    api_pool: &Arc<TesseractApiPool>,
    output_format: Option<crate::core::config::OutputFormat>,
    policy: ImageOcrPolicy,
    retry_threshold: Option<f64>,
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
            retry_threshold,
            wildcard,
        },
    )
}

/// How [`process_image_resolved`] resolves its models: the script-retry threshold, and whether
/// the config's languages were expanded from a wildcard (`all`/`*`).
#[derive(Clone, Copy)]
struct ModelRequest {
    retry_threshold: Option<f64>,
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
    request: ModelRequest,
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
    request: ModelRequest,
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
        ModelContext::resolve_for(config, request.retry_threshold, selection)?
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
        ImageOcrPolicy::ImplicitStandaloneSparseRows => ":implicit-standalone-sparse-rows",
    });
    #[cfg(auto_rotate)]
    config_str.push_str(&orientation_key_suffix(config));

    // `output_format` is part of the cache identity: it selects the renderer and
    // therefore the `content` and `mime_type` of the result. Omitting it served a
    // document cached as one format for a request for another (#205).
    // A read that counts only when the classifier turns the page cannot take an upright one from
    // the cache. ~keep
    if config.use_cache
        && !super::TURNED_PAGE_ONLY.try_with(|only| *only).unwrap_or(false)
        && let Some((cached_result, observations)) =
            cache.get_cached_read(&image_hash, "tesseract", &config_str, output_format.as_ref())?
        && models.if_result_current(config, || ()).is_some()
        && !crate::core::extractor::cacheability::ocr_stop_requested()
    {
        #[cfg(feature = "otel")]
        tracing::Span::current().record(crate::telemetry::conventions::CACHE_HIT, true);
        observations.replay();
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
        )
    });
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
                        retry_threshold: None,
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
                        retry_threshold: None,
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
mod tests {
    use super::*;
    use crate::ocr::hocr_parser::{
        HOCR_FONT_SIZE_ATTRIBUTE, parse_hocr_to_internal_document_with_page_offset_and_stats,
    };
    use crate::table_core::cluster_words_into_table_regions;
    use serial_test::serial;
    use tempfile::tempdir;

    #[test]
    fn known_full_page_scan_preprocessing_is_a_valid_policy_for_dark_and_bright_scans() {
        use crate::core::config::TessdataModel;
        for model in [TessdataModel::Fast, TessdataModel::Best] {
            let policy = known_full_page_scan_preprocessing(model);
            crate::core::config_validation::validate_image_preprocessing_config(&policy)
                .expect("valid known-scan policy");
            for pixel in [20_u8, 245] {
                let rgb = vec![pixel; 4 * 4 * 3];
                let decided =
                    ocr_preprocessing_decision(&rgb, 4, 4, None, true, model).expect("a known scan is preprocessed");
                assert_eq!(
                    (
                        decided.binarization_method.as_str(),
                        decided.deskew,
                        decided.contrast_enhance,
                        decided.target_dpi
                    ),
                    (
                        policy.binarization_method.as_str(),
                        policy.deskew,
                        policy.contrast_enhance,
                        policy.target_dpi
                    ),
                    "{model}"
                );
            }
        }
    }

    /// The best model reads the contrast-enhanced grayscale page; the fast model keeps Otsu. ~keep
    #[test]
    fn default_page_preprocessing_binarizes_only_for_the_fast_model() {
        use crate::core::config::TessdataModel;
        let mut page = vec![u8::MAX; 80 * 20 * RGB_CHANNEL_COUNT];
        for row in page.as_chunks_mut::<{ 80 * RGB_CHANNEL_COUNT }>().0 {
            row[..4 * RGB_CHANNEL_COUNT].fill(0);
        }
        assert!(should_apply_default_preprocessing(&page, 80, 20));
        let policy = |model, known_full_page_scan| {
            let decided = ocr_preprocessing_decision(&page, 80, 20, None, known_full_page_scan, model)
                .expect("a page-like raster is preprocessed")
                .into_owned();
            crate::core::config_validation::validate_image_preprocessing_config(&decided).expect("valid policy");
            (
                decided.binarization_method,
                decided.deskew,
                decided.contrast_enhance,
                decided.target_dpi,
            )
        };
        let otsu = ("otsu".to_string(), true, false, 300);
        let grayscale = ("none".to_string(), false, true, 300);
        assert_eq!(policy(TessdataModel::Fast, false), otsu);
        assert_eq!(policy(TessdataModel::Fast, true), otsu);
        assert_eq!(policy(TessdataModel::Best, false), grayscale);
        assert_eq!(policy(TessdataModel::Best, true), grayscale);
    }

    #[test]
    fn best_model_page_preprocessing_has_a_native_workspace_model() {
        let policy = page_preprocessing(crate::core::config::TessdataModel::Best);
        assert!(native_image_budget::releases_source_rgb(&policy));
        assert!(
            native_image_budget::known_phase_peak(2480, 3508, 1024, Some(&policy))
                .expect("addressable dimensions")
                .is_some()
        );
    }

    #[test]
    fn caller_selected_preprocessing_is_kept_for_either_model() {
        use crate::core::config::TessdataModel;
        let selected = crate::types::ImagePreprocessingConfig::default();
        let rgb = vec![245_u8; 4 * 4 * 3];
        for model in [TessdataModel::Fast, TessdataModel::Best] {
            let decided = ocr_preprocessing_decision(&rgb, 4, 4, Some(&selected), true, model).expect("selected");
            assert!(matches!(decided, std::borrow::Cow::Borrowed(_)), "{model}");
            assert_eq!(decided.binarization_method, "otsu", "{model}");
        }
    }

    /// The hOCR page and the TSV table of a list of words (text, left, top, width, height, TSV line), each
    /// word on its own hOCR line, as a sparse-text read gives.
    pub(in crate::ocr::processor::execution) fn word_table_markup<'a>(
        words: impl IntoIterator<Item = (&'a str, u32, u32, u32, u32, usize)>,
    ) -> (String, String) {
        let mut hocr = r#"<div class="ocr_page" title="ppageno 0">"#.to_owned();
        let mut tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n"
            .to_owned();
        for (text, left, top, width, height, line) in words {
            let (right, bottom) = (left + width, top + height);
            hocr.push_str(r#"<p class="ocr_par"><span class="ocr_line">"#);
            hocr.push_str(&format!(
                r#"<span class="ocrx_word" title="bbox {left} {top} {right} {bottom}">{text}</span></span></p>"#
            ));
            tsv.push_str(&format!(
                "5\t1\t1\t1\t{line}\t1\t{left}\t{top}\t{width}\t{height}\t90\t{text}\n"
            ));
        }
        hocr.push_str("</div>");
        (hocr, tsv)
    }

    #[test]
    fn ocr_line_sort_uses_each_lines_direction_and_preserves_identifiers() {
        let word = |text: &str, left| HocrWord {
            text: text.to_string(),
            left,
            top: 0,
            width: 40,
            height: 20,
            confidence: 95.0,
        };
        let mut rtl = vec![word("כמות", 100), word("REQ-2026-104", 200), word("מצב", 300)];
        let mut ltr = vec![word("world", 300), word("שלום", 200), word("hello", 100)];
        let mut numeric = vec![word("42", 300), word("17", 100), word("09", 200)];
        let mut rtl_with_url = vec![
            word("https://example.test/a/very/long/resource-name", 100),
            word("الحالة", 300),
        ];
        let mut rtl_edge_tie = vec![word("status", 100), word("الحالة", 300)];
        let mut ltr_edge_tie = vec![word("الحالة", 100), word("status", 300)];

        sort_ocr_line_words(&mut rtl);
        sort_ocr_line_words(&mut ltr);
        sort_ocr_line_words(&mut numeric);
        sort_ocr_line_words(&mut rtl_with_url);
        sort_ocr_line_words(&mut rtl_edge_tie);
        sort_ocr_line_words(&mut ltr_edge_tie);

        assert_eq!(
            rtl.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["מצב", "REQ-2026-104", "כמות"]
        );
        assert_eq!(
            ltr.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["hello", "שלום", "world"]
        );
        assert_eq!(
            numeric.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["17", "09", "42"]
        );
        assert_eq!(
            rtl_with_url.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["الحالة", "https://example.test/a/very/long/resource-name"]
        );
        assert_eq!(
            rtl_edge_tie.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["الحالة", "status"]
        );
        assert_eq!(
            ltr_edge_tie.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["الحالة", "status"]
        );
    }

    #[test]
    fn inline_content_groups_y_jitter_before_per_line_direction_sorting() {
        let tsv = format!(
            "{TSV_HEADER}\
5\t1\t1\t1\t1\t1\t100\t103\t60\t20\t90\tالثاني\n\
5\t1\t1\t1\t1\t2\t300\t100\t60\t20\t90\tالأول\n\
5\t1\t1\t1\t2\t1\t300\t203\t60\t20\t90\tworld\n\
5\t1\t1\t1\t2\t2\t100\t200\t60\t20\t90\thello\n"
        );

        let content = build_content_with_inline_tables(&tsv, &[], 0.0);

        assert_eq!(content, "الأول الثاني\n\nhello world");
    }

    #[test]
    fn rtl_table_geometry_stays_ascending_until_final_presentation() {
        let word = |text: &str, left, top| HocrWord {
            text: text.to_string(),
            left,
            top,
            width: 40,
            height: 20,
            confidence: 95.0,
        };
        let words = vec![
            word("כמות", 100, 0),
            word("קוד", 200, 0),
            word("מצב", 300, 0),
            word("42", 100, 60),
            word("REQ-2026-104", 200, 60),
            word("מוכן", 300, 60),
        ];
        let (mut table, mut positions) = reconstruct_cleaned_table(&words, &TesseractConfig::default());

        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));

        orient_table_for_reading_order(&mut table, &mut positions, &words);

        assert_eq!(table[0], ["מצב", "קוד", "כמות"]);
        assert!(positions.windows(2).all(|pair| pair[0] > pair[1]));
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    fn recover_quantity_from_image(image: &image::RgbImage) -> Option<HocrWord> {
        let tessdata = tempfile::tempdir().expect("temporary tessdata directory must be created");
        std::fs::write(
            tessdata.path().join("eng.traineddata"),
            xberg_tesseract::bundled_eng_traineddata().expect("English tessdata must be bundled for this test"),
        )
        .expect("bundled English tessdata must be materialized");
        let api = xberg_tesseract::TesseractAPI::new().expect("Tesseract API must initialize");
        api.init(
            tessdata.path().to_str().expect("temporary tessdata path must be UTF-8"),
            "eng",
        )
        .expect("English tessdata must initialize");
        api.set_page_seg_mode(TessPageSegMode::PSM_SPARSE_TEXT)
            .expect("sparse page segmentation mode must apply");
        api.set_image(
            image.as_raw(),
            image.width() as i32,
            image.height() as i32,
            3,
            (image.width() * 3) as i32,
        )
        .expect("quantity image must load");
        api.recognize().expect("initial sparse recognition must complete");
        let config = TesseractConfig {
            psm: TessPageSegMode::PSM_SPARSE_TEXT as u8,
            ..TesseractConfig::default()
        };
        let region = QuantityRetryRegion {
            row: 0,
            column: 0,
            left: 0,
            top: 0,
            width: image.width(),
            height: image.height(),
            word_left: 0,
            word_top: 0,
            word_width: image.width(),
            word_height: image.height(),
        };
        recover_blank_quantity_word(&api, &config, Some(&region), image.width(), image.height())
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    fn isolated_quantity_image() -> image::RgbImage {
        image::load_from_memory(include_bytes!("../../../test_data/ocr/isolated_quantity_cell.png"))
            .expect("embedded quantity PNG must load")
            .into_rgb8()
    }

    #[test]
    #[cfg(feature = "bundle-tessdata-eng")]
    fn blank_quantity_retry_recognizes_single_and_multi_digit_cells() {
        let single_digit = isolated_quantity_image();
        let recovered = recover_quantity_from_image(&single_digit).expect("isolated quantity must be recovered");
        assert_eq!(recovered.text, "5");

        let digit = image::imageops::crop_imm(&single_digit, 106, 25, 24, 36).to_image();
        let mut multi_digit = image::RgbImage::from_pixel(170, 91, image::Rgb([255, 255, 255]));
        for left in [45_i64, 69, 93] {
            image::imageops::overlay(&mut multi_digit, &digit, left, 25);
        }
        let recovered = recover_quantity_from_image(&multi_digit).expect("multi-digit quantity must be recovered");
        assert_eq!(recovered.text, "555");
    }

    #[test]
    fn source_retry_crop_maps_processed_cell_into_original_pixels() {
        let region = QuantityRetryRegion {
            row: 3,
            column: 1,
            left: 1_662,
            top: 1_828,
            width: 164,
            height: 81,
            word_left: 1_699,
            word_top: 1_850,
            word_width: 73,
            word_height: 37,
        };
        assert_eq!(
            source_retry_crop(&region, 3_200, 4_089, 1_800, 2_300),
            Some((934, 1_028, 94, 46))
        );
        assert_eq!(source_retry_crop(&region, 0, 4_089, 1_800, 2_300), None);
    }

    #[test]
    #[cfg(feature = "bundle-tessdata-eng")]
    fn source_quantity_retry_reads_native_pixels_and_rejects_blank_pixels() {
        let tessdata = tempfile::tempdir().expect("temporary tessdata directory");
        std::fs::write(
            tessdata.path().join("eng.traineddata"),
            xberg_tesseract::bundled_eng_traineddata().expect("bundled English tessdata"),
        )
        .expect("write tessdata");
        let path = tessdata.path().to_str().expect("UTF-8 tessdata path");
        let models = ModelContext::for_path(path.to_owned(), 6).expect("model context");
        let pool = TesseractApiPool::new();
        let engines = pool.retry();
        let limits = SecurityLimits::default();
        let decode = |bytes: &[u8]| {
            crate::extraction::image::load_image_for_ocr(bytes, &limits)
                .expect("decodable source")
                .into_rgb8()
        };
        let region = QuantityRetryRegion {
            row: 0,
            column: 0,
            left: 180,
            top: 30,
            width: 120,
            height: 120,
            word_left: 212,
            word_top: 50,
            word_width: 48,
            word_height: 72,
        };
        let source = include_bytes!("../../../test_data/ocr/isolated_quantity_cell.png");
        let raster = decode(source);
        let config = TesseractConfig::default();
        let recovered =
            recover_blank_quantity_from_source(|| Some(&raster), &config, &region, 340, 182, engines, &models)
                .expect("native crop recovers the digit");
        assert_eq!(recovered.text, "5");
        assert!(recovered.confidence >= MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE);

        for oem in [0, 2] {
            let unavailable = TesseractConfig { oem, ..config.clone() };
            assert!(
                recover_blank_quantity_from_source(
                    || Some(&raster),
                    &unavailable,
                    &region,
                    340,
                    182,
                    engines,
                    &models,
                )
                .is_none(),
                "source retry must honor unavailable engine mode {oem}"
            );
        }
        for oem in [1, 3] {
            let supported = TesseractConfig { oem, ..config.clone() };
            assert_eq!(
                recover_blank_quantity_from_source(|| Some(&raster), &supported, &region, 340, 182, engines, &models,)
                    .expect("supported source retry mode")
                    .text,
                "5"
            );
        }

        let mut rotated_config = config.clone();
        rotated_config.preprocessing = Some(crate::types::ImagePreprocessingConfig {
            auto_rotate: true,
            ..Default::default()
        });
        assert!(
            recover_blank_quantity_from_source(|| Some(&raster), &rotated_config, &region, 340, 182, engines, &models,)
                .is_none(),
            "source coordinates must not be reused after auto-rotation"
        );

        let mut strict_config = config.clone();
        strict_config.table_min_confidence = recovered.confidence + 1.0;
        assert!(
            recover_blank_quantity_from_source(|| Some(&raster), &strict_config, &region, 340, 182, engines, &models,)
                .is_none(),
            "a digit below the configured confidence threshold must stay blank"
        );

        let blank = image::RgbImage::from_pixel(170, 91, image::Rgb([255, 255, 255]));
        let mut blank_png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(blank)
            .write_to(&mut blank_png, image::ImageFormat::Png)
            .expect("encode blank PNG");
        let blank_raster = decode(blank_png.get_ref());
        assert!(
            recover_blank_quantity_from_source(|| Some(&blank_raster), &config, &region, 340, 182, engines, &models,)
                .is_none(),
            "a blank quantity must remain blank"
        );
    }

    #[test]
    fn parse_tsv_to_elements_yields_lines_at_the_default_element_level() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   1\t1\t0\t0\t0\t0\t0\t0\t200\t100\t-1\t\n\
                   2\t1\t1\t0\t0\t0\t10\t5\t60\t35\t-1\t\n\
                   3\t1\t1\t1\t0\t0\t10\t5\t60\t35\t-1\t\n\
                   4\t1\t1\t1\t1\t0\t10\t5\t60\t12\t-1\t\n\
                   5\t1\t1\t1\t1\t1\t10\t5\t20\t10\t90\tTotal\n\
                   5\t1\t1\t1\t1\t2\t40\t7\t30\t10\t60\tdue\n\
                   4\t1\t1\t1\t2\t0\t10\t30\t20\t10\t-1\t\n\
                   5\t1\t1\t1\t2\t1\t10\t30\t20\t10\t80\t42\n";
        let default_level = crate::types::OcrElementConfig {
            include_elements: true,
            ..Default::default()
        };

        let elements = parse_tsv_to_elements(tsv, 0.0, 4);
        let selected = default_level.select_elements(&elements);

        assert_eq!(
            selected.iter().map(|element| element.text.as_str()).collect::<Vec<_>>(),
            ["Total due", "42"]
        );
        assert!(selected.iter().all(|element| element.page_number == 4));
        assert_eq!(
            elements
                .iter()
                .filter(|element| element.level == crate::types::OcrElementLevel::Word)
                .count(),
            3
        );
    }

    fn confidence_word(text: &str, confidence: f32) -> xberg_tesseract::WordData {
        xberg_tesseract::WordData {
            text: text.to_string(),
            right: 10,
            bottom: 10,
            confidence,
            ..Default::default()
        }
    }

    #[test]
    fn should_publish_only_retained_hocr_word_confidence_metadata() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="x_wconf 20">CLEAR</span>
                    <span class="ocrx_word" title="x_wconf 90">WORDS</span>
                </span>
                <span class="ocr_line">
                    <span class="ocrx_word" title="x_wconf 0">OWATS</span>
                    <span class="ocrx_word" title="x_wconf 0">DNDEVET</span>
                </span>
            </p>
        </div>"#;
        let is_valid_word = |word: &str| Some(matches!(word, "CLEAR" | "WORDS"));
        let filter = DictionaryLineFilter {
            is_valid_word: &is_valid_word,
            max_invalid_ratio: crate::ocr::hocr_parser::DEFAULT_DICT_INVALID_LINE_RATIO,
        };
        let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
        let mut metadata = HashMap::new();

        insert_retained_word_confidence_metadata(&mut metadata, &result.retained_word_confidence_stats);

        assert_eq!(flatten_hocr_elements_to_text(&result.document.elements), "CLEAR WORDS");
        assert_eq!(metadata.get("word_count"), Some(&serde_json::json!(2)));
        assert_eq!(metadata.get("mean_text_conf"), Some(&serde_json::json!(55)));
        assert_eq!(metadata.get("median_word_conf"), Some(&serde_json::json!(55)));
        assert_eq!(metadata.get("p10_word_conf"), Some(&serde_json::json!(20)));
        assert_eq!(metadata.get("low_conf_word_count"), Some(&serde_json::json!(1)));
        assert_eq!(metadata.len(), 5);
    }

    /// GH#1554 regression: `perform_ocr` must use the caller's `ExtractionConfig.security_limits`
    /// rather than always decoding under `SecurityLimits::default()`, which silently refused
    /// ordinary high-DPI scans a caller had explicitly configured a higher limit to permit.
    #[test]
    fn should_use_configured_security_limits_when_extraction_config_present() {
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 200 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = security_limits_for_ocr(&TesseractConfig::default(), Some(&config));

        assert_eq!(resolved.max_content_size, 200 * 1024 * 1024);
    }

    /// `None` (no `ExtractionConfig` reached the call) must fall back to
    /// `SecurityLimits::default()`, not to an unbounded/disabled check.
    #[test]
    fn should_fall_back_to_default_security_limits_when_extraction_config_absent() {
        let resolved = security_limits_for_ocr(&TesseractConfig::default(), None);

        assert_eq!(resolved.max_content_size, SecurityLimits::default().max_content_size);
    }

    /// GH#1651. The two tests above only ever exercised this helper directly, which is why
    /// they stayed green while every real backend route decoded under the default: a
    /// backend gets `&OcrConfig` and no `ExtractionConfig`, so the only value that can
    /// reach here from a caller is the one `config_to_tesseract` copies onto
    /// `TesseractConfig`. That value must therefore win. ~keep
    #[test]
    fn should_prefer_the_tesseract_config_limits_over_the_extraction_config_limits() {
        let tesseract_config = TesseractConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 300 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extraction_config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 200 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = security_limits_for_ocr(&tesseract_config, Some(&extraction_config));

        assert_eq!(resolved.max_content_size, 300 * 1024 * 1024);
    }

    /// A backend route supplies a synthetic `ExtractionConfig` carrying only `output_format`,
    /// so the caller's limits arrive solely on `TesseractConfig` and must still be honoured. ~keep
    #[test]
    fn should_use_the_tesseract_config_limits_when_no_extraction_config_is_present() {
        let tesseract_config = TesseractConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 300 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };

        let resolved = security_limits_for_ocr(&tesseract_config, None);

        assert_eq!(resolved.max_content_size, 300 * 1024 * 1024);
    }

    #[test]
    fn should_omit_hocr_confidence_quantiles_when_every_word_is_rejected() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="x_wconf 10">OWATS</span>
                    <span class="ocrx_word" title="x_wconf 90">DNDEVET</span>
                </span>
            </p>
        </div>"#;
        let always_invalid = |_: &str| Some(false);
        let filter = DictionaryLineFilter {
            is_valid_word: &always_invalid,
            max_invalid_ratio: crate::ocr::hocr_parser::DEFAULT_DICT_INVALID_LINE_RATIO,
        };
        let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
        let mut metadata = HashMap::new();

        insert_retained_word_confidence_metadata(&mut metadata, &result.retained_word_confidence_stats);

        assert!(flatten_hocr_elements_to_text(&result.document.elements).is_empty());
        assert_eq!(metadata.get("word_count"), Some(&serde_json::json!(0)));
        assert_eq!(metadata.get("low_conf_word_count"), Some(&serde_json::json!(0)));
        assert!(!metadata.contains_key("mean_text_conf"));
        assert!(!metadata.contains_key("median_word_conf"));
        assert!(!metadata.contains_key("p10_word_conf"));
        assert_eq!(metadata.len(), 2);
    }

    #[test]
    fn should_publish_zero_text_confidence_words_when_every_iterator_word_is_filtered() {
        let words = [confidence_word("\u{001f}", 95.0)];
        let stats = retained_text_word_confidence_stats("", &words);
        let mut metadata = HashMap::from([
            ("word_count".to_string(), serde_json::json!(1)),
            ("low_conf_word_count".to_string(), serde_json::json!(0)),
            ("mean_text_conf".to_string(), serde_json::json!(95)),
            ("median_word_conf".to_string(), serde_json::json!(95)),
            ("p10_word_conf".to_string(), serde_json::json!(95)),
        ]);

        insert_retained_word_confidence_metadata(&mut metadata, &stats);

        assert_eq!(metadata.get("word_count"), Some(&serde_json::json!(0)));
        assert_eq!(metadata.get("low_conf_word_count"), Some(&serde_json::json!(0)));
        assert!(!metadata.contains_key("mean_text_conf"));
        assert!(!metadata.contains_key("median_word_conf"));
        assert!(!metadata.contains_key("p10_word_conf"));
    }

    #[test]
    fn should_publish_only_partially_retained_text_word_confidences() {
        let words = [
            confidence_word("RETAINED", 20.0),
            confidence_word("\u{001f}", 95.0),
            confidence_word("WORDS", 90.0),
        ];
        let stats = retained_text_word_confidence_stats("RETAINED WORDS", &words);
        let mut metadata = HashMap::from([
            ("word_count".to_string(), serde_json::json!(3)),
            ("low_conf_word_count".to_string(), serde_json::json!(1)),
            ("mean_text_conf".to_string(), serde_json::json!(68)),
            ("median_word_conf".to_string(), serde_json::json!(90)),
            ("p10_word_conf".to_string(), serde_json::json!(20)),
        ]);

        insert_retained_word_confidence_metadata(&mut metadata, &stats);

        assert_eq!(metadata.get("word_count"), Some(&serde_json::json!(2)));
        assert_eq!(metadata.get("mean_text_conf"), Some(&serde_json::json!(55)));
        assert_eq!(metadata.get("median_word_conf"), Some(&serde_json::json!(55)));
        assert_eq!(metadata.get("p10_word_conf"), Some(&serde_json::json!(20)));
        assert_eq!(metadata.get("low_conf_word_count"), Some(&serde_json::json!(1)));
    }

    #[test]
    fn should_align_words_after_a_retained_iterator_gap() {
        let words = [confidence_word("FIRST", 10.0), confidence_word("LAST", 90.0)];

        let stats = retained_text_word_confidence_stats("FIRST OMITTED LAST", &words);

        assert_eq!(stats.word_count(), 2);
        assert_eq!(stats.mean(), Some(50));
        assert_eq!(stats.median(), Some(50));
        assert_eq!(stats.p10(), Some(10));
        assert_eq!(stats.low_confidence_word_count(), 1);
    }

    #[test]
    fn should_align_repeated_words_without_losing_later_words() {
        let words = [confidence_word("A", 20.0), confidence_word("B", 80.0)];

        let stats = retained_text_word_confidence_stats("A A B", &words);

        assert_eq!(stats.word_count(), 2);
        assert_eq!(stats.mean(), Some(50));
        assert_eq!(stats.median(), Some(50));
        assert_eq!(stats.p10(), Some(20));
        assert_eq!(stats.low_confidence_word_count(), 1);
    }

    #[test]
    fn should_align_punctuation_and_unicode_exactly() {
        let words = [
            confidence_word("Hello,", 60.0),
            confidence_word("Gr\u{00fc}\u{00df}e", 70.0),
            confidence_word("\u{4e16}\u{754c}!", 80.0),
        ];

        let stats = retained_text_word_confidence_stats("Hello, Gr\u{00fc}\u{00df}e \u{4e16}\u{754c}!", &words);

        assert_eq!(stats.word_count(), 3);
        assert_eq!(stats.mean(), Some(70));
        assert_eq!(stats.median(), Some(70));
        assert_eq!(stats.p10(), Some(60));
        assert_eq!(stats.low_confidence_word_count(), 0);
    }

    #[test]
    fn should_align_multi_token_words_across_whitespace_variants() {
        let words = [confidence_word("ALPHA\tBETA", 75.0), confidence_word("GAMMA", 85.0)];

        let stats = retained_text_word_confidence_stats("ALPHA  \n BETA\r\nGAMMA", &words);

        assert_eq!(stats.word_count(), 2);
        assert_eq!(stats.mean(), Some(80));
        assert_eq!(stats.median(), Some(80));
        assert_eq!(stats.p10(), Some(75));
        assert_eq!(stats.low_confidence_word_count(), 0);
    }

    /// Exact count: a known number of skipped words must produce exactly the
    /// matching `word_iterator_skipped_count` value, not just a truthy presence
    /// (#192 — catches off-by-one or double-counting regressions).
    #[test]
    fn should_insert_exact_skipped_count_when_words_were_skipped() {
        let mut metadata = HashMap::new();

        insert_word_iterator_skipped_count_metadata(&mut metadata, 3);

        assert_eq!(
            metadata.get("word_iterator_skipped_count"),
            Some(&serde_json::Value::Number(3.into()))
        );
    }

    /// When nothing was skipped, the metadata key must be entirely ABSENT, not
    /// present with a value of `0` — callers rely on key absence as the
    /// clean-extraction signal (#192).
    #[test]
    fn should_omit_skipped_count_key_when_nothing_was_skipped() {
        let mut metadata = HashMap::new();

        insert_word_iterator_skipped_count_metadata(&mut metadata, 0);

        assert!(
            !metadata.contains_key("word_iterator_skipped_count"),
            "key must be absent, not present with value 0"
        );
        assert!(metadata.is_empty());
    }

    /// When `auto_rotate` is not requested, the flag must be `false`
    /// regardless of which build compiled this test (#309).
    #[test]
    fn should_report_auto_rotate_available_when_not_requested() {
        assert!(!is_auto_rotate_requested_but_unavailable(false));
    }

    /// When `auto_rotate` is requested, the flag reflects whether *this* build
    /// has the `auto-rotate` feature compiled in — `true` (unavailable) on a
    /// build without it, `false` (available) on a build with it (#309).
    #[test]
    fn should_report_auto_rotate_unavailable_only_without_the_feature() {
        assert_eq!(is_auto_rotate_requested_but_unavailable(true), cfg!(not(auto_rotate)));
    }

    fn dict_word(text: &str) -> xberg_tesseract::WordData {
        xberg_tesseract::WordData {
            text: text.to_string(),
            confidence: 95.0,
            ..Default::default()
        }
    }

    /// A page dominated by non-dictionary "words" (the LAAALDLI-style noise a scanned
    /// drawing produces) must report a HIGH invalid ratio, not `None` and not a low one.
    #[test]
    fn should_report_high_ratio_when_most_words_are_dictionary_invalid() {
        let words = ["LAAALDLI", "sky", "AEA", "ails", "Bri", "ENT", "FRONT", "ELEVATION"].map(dict_word);
        // Mirror the ordinance_2197 page-13 evidence: only FRONT/ELEVATION are real words.
        let is_valid = |text: &str| Some(matches!(text, "FRONT" | "ELEVATION"));

        let ratio = invalid_word_ratio_from(&words, is_valid).expect("enough candidates to score");

        assert_eq!(
            ratio, 0.75,
            "6 of 8 candidates are dictionary-invalid, expected exactly 0.75"
        );
    }

    /// A page of genuine prose (all real dictionary words) must report a LOW invalid
    /// ratio, not one indistinguishable from the noise case above.
    #[test]
    fn should_report_low_ratio_when_all_words_are_dictionary_valid() {
        let words = ["EXHIBIT", "PLANT", "LIST", "DATE", "November", "Nineteen"].map(dict_word);
        let is_valid = |_: &str| Some(true);

        let ratio = invalid_word_ratio_from(&words, is_valid).expect("enough candidates to score");

        assert_eq!(ratio, 0.0, "an all-valid page must score exactly 0.0, not merely 'low'");
    }

    /// Words below `MIN_WORD_LEN_FOR_DICT_CHECK` or containing non-alphabetic characters
    /// (numbers, punctuation) are never dictionary words regardless of legitimacy, so they
    /// must not count as candidates at all -- scoring them would bias real content toward
    /// "invalid".
    #[test]
    fn should_exclude_short_and_non_alphabetic_words_from_candidates() {
        let words = ["12", "a", "Bo", "3.14", "PLANT", "LIST", "DATE", "November", "Nineteen"].map(dict_word);
        let is_valid = |_: &str| Some(true);

        let ratio = invalid_word_ratio_from(&words, is_valid).expect("enough candidates to score");

        assert_eq!(
            ratio, 0.0,
            "only the 5 alphabetic 3+ char words should count as candidates"
        );
    }

    /// Too few dictionary-checkable words must yield `None`, never `0.0` -- a page this
    /// short is not evidence that "every word is valid".
    #[test]
    fn should_return_none_when_too_few_candidates() {
        let words = ["PLANT", "LIST"].map(dict_word);
        let is_valid = |_: &str| Some(true);

        assert_eq!(
            invalid_word_ratio_from(&words, is_valid),
            None,
            "fewer than MIN_DICT_CANDIDATES_FOR_RATIO checkable words must not produce a ratio"
        );
    }

    /// A failed dictionary lookup must be excluded from both the numerator and the
    /// denominator, not silently counted as invalid (which would bias the ratio) or as
    /// valid (which would hide real noise).
    #[test]
    fn should_exclude_failed_lookups_from_candidates() {
        let words = ["PLANT", "LIST", "DATE", "November", "Nineteen", "BROKEN"].map(dict_word);
        let is_valid = |text: &str| if text == "BROKEN" { None } else { Some(true) };

        let ratio = invalid_word_ratio_from(&words, is_valid).expect("enough candidates to score");

        assert_eq!(ratio, 0.0, "the failed lookup must not count as invalid");
    }

    fn word_at(left: u32, top: u32, width: u32, height: u32, text: &str) -> crate::table_core::HocrWord {
        crate::table_core::HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height,
            confidence: 95.0,
        }
    }

    /// An invented scanned table: a label column and four right-aligned amount columns. Each
    /// amount column holds long values (`12,345`), short values (`85`) and nil dashes, so its
    /// tokens' left edges fall into two groups by digit width, and the drift fold has to join
    /// them back into one column. `junk` replaces the nil dash of `Item 6` in `Column A` with an
    /// OCR misread that holds a letter. `second_header_row` adds a `Year N` label under each column
    /// header, as a two-row scanned header band has.
    #[cfg(feature = "pdf")]
    fn split_amount_table_words(junk: Option<&str>, second_header_row: bool) -> Vec<crate::table_core::HocrWord> {
        const CHAR_WIDTH: u32 = 15;
        const HEIGHT: u32 = 25;
        const RIGHT_EDGES: [u32; 4] = [700, 920, 1140, 1360];
        let first_data_row = if second_header_row { 2 } else { 1 };
        let row_top = |row: u32| 200 + row * 45;
        let right_aligned = |right: u32, row: u32, text: &str| {
            let width = CHAR_WIDTH * text.chars().count() as u32;
            word_at(right - width, row_top(row), width, HEIGHT, text)
        };
        let mut words = vec![word_at(100, row_top(0), 60, HEIGHT, "Item")];
        for (column, right) in ["A", "B", "C", "D"].into_iter().zip(RIGHT_EDGES) {
            words.push(word_at(right - 115, row_top(0), 90, HEIGHT, "Column"));
            words.push(right_aligned(right, 0, column));
            if second_header_row {
                words.push(word_at(right - 90, row_top(1), 60, HEIGHT, "Year"));
                words.push(right_aligned(right, 1, &(right / 220 - 2).to_string()));
            }
        }
        let long = [
            "12,345", "20,118", "31,902", "47,260", "58,431", "63,077", "71,594", "86,213",
        ];
        for row in 1..=12u32 {
            let top = row + first_data_row - 1;
            words.push(word_at(100, row_top(top), 60, HEIGHT, "Item"));
            words.push(word_at(170, row_top(top), CHAR_WIDTH * 2, HEIGHT, &row.to_string()));
            for (column, right) in RIGHT_EDGES.into_iter().enumerate() {
                let text = match row {
                    3 => "85".to_string(),
                    9 => "40".to_string(),
                    6 if column == 0 => junk.unwrap_or("-").to_string(),
                    6 | 12 => "-".to_string(),
                    _ => long[(row as usize + column) % long.len()].to_string(),
                };
                words.push(right_aligned(right, top, &text));
            }
        }
        words
    }

    /// An invented scanned table whose header labels read as text and are wider than the amounts
    /// under them: `Period 1` to `Period 4` over seven-character amounts (`112,345`), two-character
    /// amounts and nil dashes. Each label starts more than the threshold left of the long amounts,
    /// so it forms a header-only track, and the long amounts' left edges sit nearer that track than
    /// the short amounts'. ~keep
    #[cfg(feature = "pdf")]
    fn wide_label_table_words() -> Vec<crate::table_core::HocrWord> {
        const CHAR_WIDTH: u32 = 15;
        const HEIGHT: u32 = 25;
        const RIGHT_EDGES: [u32; 4] = [700, 920, 1140, 1360];
        let row_top = |row: u32| 200 + row * 45;
        let right_aligned = |right: u32, row: u32, text: &str| {
            let width = CHAR_WIDTH * text.chars().count() as u32;
            word_at(right - width, row_top(row), width, HEIGHT, text)
        };
        let mut words = vec![word_at(100, row_top(0), 60, HEIGHT, "Item")];
        for (period, right) in RIGHT_EDGES.into_iter().enumerate() {
            words.push(word_at(
                right - 165,
                row_top(0),
                165,
                HEIGHT,
                &format!("Period {}", period + 1),
            ));
        }
        let long = [
            "112,345", "120,118", "131,902", "147,260", "158,431", "163,077", "171,594", "186,213",
        ];
        for row in 1..=12u32 {
            words.push(word_at(100, row_top(row), 60, HEIGHT, "Item"));
            words.push(word_at(170, row_top(row), CHAR_WIDTH * 2, HEIGHT, &row.to_string()));
            for (column, right) in RIGHT_EDGES.into_iter().enumerate() {
                let text = match row {
                    3 => "85".to_string(),
                    9 => "40".to_string(),
                    6 | 12 => "-".to_string(),
                    _ => long[(row as usize + column) % long.len()].to_string(),
                };
                words.push(right_aligned(right, row, &text));
            }
        }
        words
    }

    /// A header label wider than its amounts formed a header-only track that never folded, the
    /// column's long amounts followed its left edge, the short amounts were left in a headerless
    /// track that failed the sparse-column check, and the whole table was dropped.
    ///
    /// TEST HONESTY: without the fix the grid has 9 columns for 5 on the page and is rejected. ~keep
    #[cfg(feature = "pdf")]
    #[test]
    fn a_header_label_wider_than_its_amounts_keeps_the_table() {
        let (grid, kept) = ocr_route_table(&wide_label_table_words());
        let kept = kept.unwrap_or_else(|| {
            panic!(
                "the table is dropped; its grid has {} columns for 5 on the page: {grid:?}",
                grid[0].len()
            )
        });
        assert_eq!(grid[0].len(), 5, "one column per label: {grid:?}");
        for value in [
            "112,345", "120,118", "131,902", "147,260", "158,431", "163,077", "171,594", "186,213", "85", "40",
        ] {
            assert!(
                kept.iter().flatten().any(|cell| cell.contains(value)),
                "value {value} is lost: {kept:?}"
            );
        }
        for period in ["Period 1", "Period 2", "Period 3", "Period 4"] {
            assert!(
                kept[0].iter().any(|cell| cell == period),
                "header {period} is not in the header row: {:?}",
                kept[0]
            );
        }
    }

    /// The OCR table route on `words`: the region's cleaned grid, then the table cleanup that
    /// keeps or rejects it.
    #[cfg(feature = "pdf")]
    fn ocr_route_table(words: &[crate::table_core::HocrWord]) -> (Vec<Vec<String>>, Option<Vec<Vec<String>>>) {
        let (grid, _) = reconstruct_cleaned_table(words, &TesseractConfig::default());
        let kept = post_process_table(grid.clone(), false, false);
        (grid, kept)
    }

    /// xberg-io/xberg#1952: one OCR junk cell with a letter stopped the right-aligned fold, the
    /// split amount track failed the sparse-column check, and the whole table was dropped.
    ///
    /// TEST HONESTY: without the fix the grid has 6 columns for 5 on the page, `Column A` split in
    /// two with `["Item 6", "", "a", "-", "-", "-"]`, and the table is rejected.
    #[cfg(feature = "pdf")]
    #[test]
    fn issue_1952_split_amount_column_with_one_junk_cell_keeps_the_table() {
        let (clean_grid, clean) = ocr_route_table(&split_amount_table_words(None, false));
        assert_eq!(
            clean_grid[0].len(),
            5,
            "control: the fold joins every amount column: {clean_grid:?}"
        );
        assert!(clean.is_some(), "control: the clean table is kept: {clean_grid:?}");

        let (grid, kept) = ocr_route_table(&split_amount_table_words(Some("a"), false));
        assert_table_kept_with_every_value(&grid, kept);
    }

    /// xberg-io/xberg#1952: the labels of a second header row counted as data tokens, so no
    /// amount column read as values, none folded, and the table was dropped.
    ///
    /// TEST HONESTY: without the fix the grid has 9 columns for 5 on the page and is rejected.
    #[cfg(feature = "pdf")]
    #[test]
    fn issue_1952_split_amount_column_under_a_two_row_header_keeps_the_table() {
        let (grid, kept) = ocr_route_table(&split_amount_table_words(None, true));
        assert_table_kept_with_every_value(&grid, kept);
    }

    #[cfg(feature = "pdf")]
    fn assert_table_kept_with_every_value(grid: &[Vec<String>], kept: Option<Vec<Vec<String>>>) {
        let kept = kept.unwrap_or_else(|| {
            panic!(
                "the table is dropped; its grid has {} columns for 5 on the page: {grid:?}",
                grid[0].len()
            )
        });
        for value in [
            "12,345", "20,118", "31,902", "47,260", "58,431", "63,077", "71,594", "86,213", "85", "40",
        ] {
            assert!(
                kept.iter().flatten().any(|cell| cell.contains(value)),
                "value {value} is lost: {kept:?}"
            );
        }
    }

    /// Builds a grid of `rows * cols` words starting at `(left, top)`, each
    /// cell `40x20` pixels, simulating one table's worth of OCR words.
    fn table_grid_words(left: u32, top: u32, rows: u32, cols: u32) -> Vec<crate::table_core::HocrWord> {
        let mut words = Vec::new();
        for row in 0..rows {
            for col in 0..cols {
                words.push(word_at(
                    left + col * 60,
                    top + row * 30,
                    40,
                    20,
                    &format!("r{row}c{col}"),
                ));
            }
        }
        words
    }

    /// A row of `values` grid words plus one tall low-confidence `=` mark between the first two.
    fn value_row_with_a_mark(values: u32) -> Vec<crate::table_core::HocrWord> {
        let mut words = table_grid_words(0, 100, 1, values);
        words.push(crate::table_core::HocrWord {
            confidence: 10.0,
            ..word_at(45, 88, 10, 45, "=")
        });
        words
    }

    #[test]
    fn a_region_counts_its_words_before_its_marks_are_dropped() {
        let at_minimum = value_row_with_a_mark(MIN_TABLE_CANDIDATE_WORDS as u32 - 1);
        assert_eq!(
            at_minimum.len(),
            MIN_TABLE_CANDIDATE_WORDS,
            "the mark is what brings this region up to the minimum, which is the point of the test"
        );

        let mut region = TableRegion {
            words: at_minimum.clone(),
            read_boxes: at_minimum,
        };
        region.drop_shading_marks(0.5);

        assert_eq!(region.words.len(), MIN_TABLE_CANDIDATE_WORDS - 1, "the mark is dropped");
        assert_eq!(
            region.read_boxes.len(),
            region.words.len(),
            "both vectors stay parallel"
        );
        assert!(region.words.iter().all(|word| word.text != "="));
    }

    #[test]
    fn punctuation_only_footer_is_not_an_ocr_table_candidate() {
        let words = vec![
            word_at(461, 2494, 44, 24, "["),
            word_at(915, 2494, 37, 25, "『"),
            word_at(1390, 2494, 63, 25, "!"),
            word_at(1993, 2494, 78, 25, "|"),
            word_at(461, 2519, 37, 6, "|"),
            word_at(749, 2519, 81, 6, "|"),
            word_at(915, 2518, 37, 7, "ー"),
            word_at(2088, 2519, 78, 6, "|"),
        ];

        assert!(!has_semantic_ocr_table_content(&words));
    }

    #[test]
    fn numeric_symbol_heavy_grid_is_an_ocr_table_candidate() {
        let words = vec![
            word_at(100, 100, 30, 20, "$"),
            word_at(200, 100, 30, 20, "%"),
            word_at(300, 100, 40, 20, "Q1"),
            word_at(400, 100, 40, 20, "Q2"),
            word_at(100, 140, 30, 20, "¥"),
            word_at(200, 140, 30, 20, "—"),
            word_at(300, 140, 70, 20, "1,200"),
            word_at(400, 140, 50, 20, "12%"),
        ];

        assert!(has_semantic_ocr_table_content(&words));
    }

    /// The line-row pass (GH#1834) rewrites each word's box onto its row's band but leaves
    /// `read_boxes` as Tesseract read them. A mark whose normalised box matches the row must still
    /// be dropped, or GH#1858's filter silently stops firing whenever GH#1834 runs ahead of it.
    /// Keyed on `words` instead, this region keeps the `=` and the two values glue into one cell.
    #[test]
    fn a_mark_normalised_onto_its_row_band_is_still_dropped() {
        let words = value_row_with_a_mark(MIN_TABLE_CANDIDATE_WORDS as u32 - 1);
        let read_boxes = words.clone();
        let band_top = words.iter().map(|word| word.top).min().expect("the row has words");
        let band_height = words.iter().map(|word| word.height).max().expect("the row has words");
        let normalised: Vec<_> = words
            .into_iter()
            .map(|word| crate::table_core::HocrWord {
                top: band_top,
                height: band_height,
                ..word
            })
            .collect();
        assert!(
            normalised.iter().all(|word| word.height == band_height),
            "the normalisation must erase the height anomaly, or this proves nothing"
        );

        let mut region = TableRegion {
            words: normalised,
            read_boxes,
        };
        region.drop_shading_marks(0.5);

        assert!(
            region.words.iter().all(|word| word.text != "="),
            "the mark must be dropped on its read box, not its normalised one: {:?}",
            region.words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(
            region.read_boxes.len(),
            region.words.len(),
            "both vectors stay parallel"
        );
    }

    #[test]
    fn normalized_band_frame_glyphs_are_removed_from_table_edges() {
        let words = vec![
            word_at(95, 100, 3, 20, "|"),
            word_at(100, 100, 70, 20, "[TOTAL"),
            word_at(300, 100, 60, 20, "1,000"),
            word_at(700, 100, 3, 20, "|"),
            word_at(100, 140, 70, 20, "[TOTAL"),
            word_at(300, 140, 60, 20, "2,000"),
            word_at(700, 140, 3, 20, "|"),
        ];
        let mut region = TableRegion {
            read_boxes: words.clone(),
            words,
        };

        region.drop_normalized_band_edge_glyphs();

        let texts: Vec<&str> = region.words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, ["TOTAL", "1,000", "TOTAL", "2,000"]);
        assert_eq!(region.read_boxes.len(), region.words.len());
    }

    #[test]
    fn one_bracketed_label_does_not_license_edge_glyph_cleanup() {
        let words = vec![
            word_at(100, 100, 90, 20, "[Pending]"),
            word_at(300, 100, 60, 20, "1,000"),
            word_at(700, 100, 3, 20, "|"),
            word_at(100, 140, 70, 20, "Account"),
            word_at(300, 140, 60, 20, "2,000"),
        ];
        let mut region = TableRegion {
            read_boxes: words.clone(),
            words,
        };

        region.drop_normalized_band_edge_glyphs();

        let texts: Vec<&str> = region.words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(texts, ["[Pending]", "1,000", "|", "Account", "2,000"]);
        assert_eq!(region.read_boxes.len(), region.words.len());
    }

    #[test]
    fn cluster_words_into_table_regions_separates_two_distant_tables() {
        // Two 3x3 grids of words (9 words each) far apart vertically: a real
        // page with two independent tables separated by a paragraph of prose.
        let mut words = table_grid_words(0, 0, 3, 3);
        words.extend(table_grid_words(0, 1000, 3, 3));

        let regions = cluster_words_into_table_regions(&words);

        assert_eq!(regions.len(), 2, "two spatially distant grids should form two regions");
        assert_eq!(regions[0].len(), 9);
        assert_eq!(regions[1].len(), 9);
    }

    #[test]
    fn cluster_words_into_table_regions_does_not_merge_a_distant_small_fragment() {
        let mut words = table_grid_words(0, 0, 2, 3);
        words.extend(table_grid_words(0, 10_000, 1, 2));

        let regions = cluster_words_into_table_regions(&words);

        assert_eq!(regions.len(), 2, "distance must bound aligned-fragment merging");
        assert_eq!(regions[0].len(), 6);
        assert_eq!(regions[1].len(), 2);
    }

    #[test]
    fn cluster_words_into_table_regions_keeps_one_table_as_a_single_region() {
        let words = table_grid_words(0, 0, 4, 3);

        let regions = cluster_words_into_table_regions(&words);

        assert_eq!(
            regions.len(),
            1,
            "a single table's own row gaps must not be split into regions"
        );
        assert_eq!(regions[0].len(), 12);
    }

    #[test]
    fn cluster_words_into_table_regions_empty_input_yields_no_regions() {
        assert!(cluster_words_into_table_regions(&[]).is_empty());
    }

    /// A four-column invoice whose rows are spaced widely enough to exceed the region gap
    /// threshold: the header forms one region and every line item becomes a one-row region of
    /// four words, below `MIN_TABLE_CANDIDATE_WORDS`, which the table branch then drops. After
    /// GH#1957 the aligned fragments attach to the header region instead of being discarded.
    fn widely_spaced_invoice_words() -> Vec<crate::table_core::HocrWord> {
        let columns = [100_u32, 500, 800, 1100];
        let mut words = Vec::new();
        for (text, column) in ["DESCRIPTION", "QTY", "UNIT", "LINE"].into_iter().zip(columns) {
            words.push(word_at(column, 100, 80, 30, text));
        }
        for (row, item) in ["Widget", "Gadget", "Doohickey"].into_iter().enumerate() {
            let top = 300 + row as u32 * 300;
            words.push(word_at(columns[0], top, 80, 30, item));
            words.push(word_at(columns[1], top, 40, 30, "10"));
            words.push(word_at(columns[2], top, 60, 30, "5.00"));
            words.push(word_at(columns[3], top, 80, 30, "50.00"));
        }
        words
    }

    #[test]
    fn cluster_words_into_table_regions_keeps_wide_aligned_rows_with_their_table() {
        let words = widely_spaced_invoice_words();

        let regions = cluster_words_into_table_regions(&words);

        assert_eq!(
            regions.len(),
            1,
            "the aligned line items must not become separate, dropped regions: {:?}",
            regions.iter().map(|region| region.len()).collect::<Vec<_>>()
        );
        assert_eq!(regions[0].len(), words.len());
    }

    /// GH#1957 end to end through the region the table branch reconstructs: the widely spaced
    /// invoice keeps its header and all three line items instead of only the header.
    #[test]
    fn widely_spaced_invoice_reconstructs_every_line_item() {
        let words = widely_spaced_invoice_words();
        let region = crate::table_core::cluster_words_into_table_regions(&words)
            .into_iter()
            .next()
            .expect("one region");

        let (table, _columns) = reconstruct_cleaned_table(&region, &TesseractConfig::default());

        assert_eq!(table.len(), 4, "header plus three line items: {table:?}");
        for item in ["Widget", "Gadget", "Doohickey"] {
            assert!(
                table.iter().flatten().any(|cell| cell.contains(item)),
                "{item} was lost: {table:?}"
            );
        }
        assert_eq!(
            table.iter().flatten().filter(|cell| cell.as_str() == "10").count(),
            3,
            "every line item's quantity must survive: {table:?}"
        );
    }

    fn invoice_rows_with_full_sized_fragments() -> Vec<crate::table_core::HocrWord> {
        let row = |top, values: &[(u32, u32, &str)]| {
            values
                .iter()
                .map(|&(left, width, text)| word_at(left, top, width, 20, text))
                .collect::<Vec<_>>()
        };
        let mut words = row(
            775,
            &[
                (157, 173, "DESCRIPTION"),
                (956, 50, "QTY"),
                (1179, 59, "UNIT"),
                (1248, 76, "PRICE"),
                (1498, 55, "LINE"),
                (1563, 80, "TOTAL"),
            ],
        );
        words.extend(row(
            857,
            &[
                (158, 113, "Widget"),
                (281, 77, "Premium"),
                (367, 116, "Blend"),
                (494, 77, "Large"),
                (978, 28, "10"),
                (1241, 84, "$45.00"),
                (1543, 100, "$450.00"),
            ],
        ));
        words.extend(row(
            949,
            &[
                (157, 150, "Cups"),
                (317, 65, "with"),
                (391, 17, "&"),
                (417, 50, "Lids"),
                (961, 45, "200"),
                (1256, 69, "$1.20"),
                (1543, 100, "$240.00"),
            ],
        ));
        words.extend(row(
            1041,
            &[
                (157, 107, "Cleaning"),
                (274, 88, "Tablets"),
                (993, 13, "5"),
                (1241, 84, "$18.50"),
                (1559, 84, "$92.50"),
            ],
        ));
        words
    }

    #[test]
    fn invoice_full_sized_rows_keep_four_columns_and_every_quantity() {
        let words = invoice_rows_with_full_sized_fragments();
        let regions = cluster_words_into_table_regions(&words);
        assert_eq!(regions.len(), 1, "one invoice table must stay one region: {regions:?}");

        let (grid, _) = reconstruct_cleaned_table(&regions[0], &TesseractConfig::default());
        assert_eq!(grid.len(), 4, "header and three item rows: {grid:?}");
        assert_eq!(grid[0], ["DESCRIPTION", "QTY", "UNIT PRICE", "LINE TOTAL"]);
        assert_eq!(grid[1][1], "10");
        assert_eq!(grid[2][1], "200");
        assert_eq!(grid[3], ["Cleaning Tablets", "5", "$18.50", "$92.50"]);
    }

    #[test]
    fn nearby_aligned_complete_tables_remain_separate() {
        let mut words = table_grid_words(100, 100, 2, 4);
        words.extend(table_grid_words(100, 270, 2, 4));

        let regions = cluster_words_into_table_regions(&words);
        assert_eq!(regions.len(), 2, "a table-sized gap separates two complete grids");
        assert_eq!(regions[0].len(), 8);
        assert_eq!(regions[1].len(), 8);
    }

    #[test]
    fn adjacent_aligned_tables_with_repeated_headers_remain_separate() {
        let mut first = invoice_rows_with_full_sized_fragments();
        first.truncate(13);
        let mut second = first.clone();
        for word in &mut second {
            word.top += 172;
        }
        first.extend(second);

        let regions = cluster_words_into_table_regions(&first);
        assert_eq!(regions.len(), 2, "a new header begins a separate aligned table");
        assert_eq!(regions[0].len(), 13);
        assert_eq!(regions[1].len(), 13);
    }

    const TSV_HEADER: &str =
        "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n";

    /// The last row's label is two words on one Tesseract line, and shading stretched the first
    /// word's box down past the table. Its row takes the line's typical box, so a bounding box
    /// built from those boxes ends above the centre of the stretched word as Tesseract read it,
    /// and the text rebuild printed that word a second time below the table.
    #[test]
    fn a_stretched_edge_row_word_is_inside_its_table_and_prints_once() {
        let tsv = format!(
            "{TSV_HEADER}\
5\t1\t1\t1\t1\t1\t100\t120\t90\t26\t90\tAlpha\n\
5\t1\t2\t1\t1\t1\t600\t120\t60\t26\t90\t10\n\
5\t1\t3\t1\t1\t1\t800\t120\t60\t26\t90\t20\n\
5\t1\t4\t1\t1\t1\t100\t170\t90\t26\t90\tBravo\n\
5\t1\t5\t1\t1\t1\t600\t170\t60\t26\t90\t30\n\
5\t1\t6\t1\t1\t1\t800\t170\t60\t26\t90\t40\n\
5\t1\t7\t1\t1\t1\t100\t220\t100\t62\t90\tCharlie\n\
5\t1\t7\t1\t1\t2\t210\t220\t80\t26\t90\tTail\n\
5\t1\t8\t1\t1\t1\t600\t220\t60\t26\t90\t50\n\
5\t1\t9\t1\t1\t1\t800\t220\t60\t26\t90\t60\n"
        );
        let words = extract_table_words_from_tsv(&tsv, 0.0, &[]).unwrap();
        let regions = table_regions(&words);
        assert_eq!(regions.len(), 1);
        let region = &regions[0];
        let cells = reconstruct_table_with_columns(&region.words, 20, 0.5).0;
        let tables = [OcrTable {
            markdown: table_to_markdown(&cells),
            cells,
            page_number: 1,
            bounding_box: Some(region.bounding_box()),
        }];

        let content = build_content_with_inline_tables(&tsv, &tables, 0.0);

        assert!(content.contains("Charlie Tail"), "the label shares its row: {content}");
        assert_eq!(
            content.matches("Charlie").count(),
            1,
            "the stretched word prints once, in the table: {content}"
        );
    }

    /// A last-column value arrives with a long underscore mark fused on. The table cuts the mark
    /// off, but the text rebuild reads the whole word, whose centre sits right of the value. The
    /// bounding box covers the whole word, so the value prints once, in the table.
    #[test]
    fn an_edge_value_cut_from_its_underscore_mark_prints_once() {
        let tsv = format!(
            "{TSV_HEADER}\
5\t1\t1\t1\t1\t1\t100\t120\t90\t26\t90\tAlpha\n\
5\t1\t2\t1\t1\t1\t600\t120\t60\t26\t90\t10\n\
5\t1\t3\t1\t1\t1\t800\t120\t60\t26\t90\t20\n\
5\t1\t4\t1\t1\t1\t100\t170\t90\t26\t90\tBravo\n\
5\t1\t5\t1\t1\t1\t600\t170\t60\t26\t90\t30\n\
5\t1\t6\t1\t1\t1\t800\t170\t320\t26\t90\t47______________\n\
5\t1\t7\t1\t1\t1\t100\t220\t90\t26\t90\tCharlie\n\
5\t1\t8\t1\t1\t1\t600\t220\t60\t26\t90\t50\n\
5\t1\t9\t1\t1\t1\t800\t220\t60\t26\t90\t60\n"
        );
        let words = extract_table_words_from_tsv(&tsv, 0.0, &[]).unwrap();
        let regions = table_regions(&words);
        assert_eq!(regions.len(), 1);
        let region = &regions[0];
        let cells = reconstruct_table_with_columns(&region.words, 20, 0.5).0;
        let tables = [OcrTable {
            markdown: table_to_markdown(&cells),
            cells,
            page_number: 1,
            bounding_box: Some(region.bounding_box()),
        }];

        let content = build_content_with_inline_tables(&tsv, &tables, 0.0);

        assert!(
            tables[0].cells.iter().flatten().any(|cell| cell == "47"),
            "the value sits in its table cell: {:?}",
            tables[0].cells
        );
        assert_eq!(
            content.matches("47").count(),
            1,
            "the value prints once, in the table: {content}"
        );
    }

    #[test]
    fn a_word_pushed_onto_a_table_region_widens_its_bounding_box() {
        let mut region = TableRegion {
            words: table_grid_words(0, 0, 2, 2),
            read_boxes: table_grid_words(0, 0, 2, 2),
        };
        let before = region.bounding_box();
        let below = HocrWord {
            text: "7".to_string(),
            left: before.left,
            top: before.bottom + 40,
            width: 10,
            height: 10,
            confidence: 90.0,
        };

        region.push(below.clone());

        assert_eq!(region.bounding_box().bottom, below.top + below.height);
        assert_eq!(region.words.len(), region.read_boxes.len());
    }

    /// TSV of two complete tables, one above the other, separated by a gap that keeps them in
    /// distinct candidate regions.
    #[cfg(not(target_arch = "wasm32"))]
    fn two_separated_table_tsv() -> String {
        let mut tsv = TSV_HEADER.to_string();
        let rows = [
            ["Item", "Qty", "Amount"],
            ["Apple", "1", "10"],
            ["Banana", "2", "20"],
            ["Cherry", "3", "30"],
        ];
        let mut line = 1usize;
        for (table_index, top) in [100u32, 500].into_iter().enumerate() {
            for (row_index, cells) in rows.iter().enumerate() {
                for (column_index, text) in cells.iter().enumerate() {
                    tsv.push_str(&format!(
                        "5\t1\t{}\t1\t{line}\t{}\t{}\t{}\t60\t20\t90\t{text}\n",
                        table_index + 1,
                        column_index + 1,
                        100 + u32::try_from(column_index).expect("small column") * 150,
                        top + u32::try_from(row_index).expect("small row") * 30,
                    ));
                }
                line += 1;
            }
        }
        tsv
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn test_ocr_request<'a>(
        api_pool: &'a Arc<TesseractApiPool>,
        models: &'a ModelContext,
        config: &'a TesseractConfig,
    ) -> OcrRequest<'a> {
        OcrRequest {
            source: OcrSource::Encoded(&[]),
            config,
            api_pool,
            extraction_config: None,
            models,
            policy: ImageOcrPolicy::Default,
            ci_debug_enabled: false,
            security_limits: SecurityLimits::default(),
            source_raster: std::sync::OnceLock::new(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn stopped_table_detection_skips_the_words_and_records_the_partial_page() {
        use crate::core::extractor::cacheability;
        use crate::ocr_metadata_keys::OCR_TABLE_DETECTION_STOPPED_METADATA_KEY;

        let api = TesseractAPI::new().expect("Tesseract API must initialize without models");
        let config = TesseractConfig {
            page_number: 7,
            ..TesseractConfig::default()
        };
        let pool = Arc::new(TesseractApiPool::new());
        let models = ModelContext::for_path(String::new(), 6).expect("model context");
        let request = test_ocr_request(&pool, &models, &config);
        let token = crate::cancellation::CancellationToken::new();
        token.request_stop();
        let tsv = two_separated_table_tsv();
        let mut metadata = HashMap::new();
        let detected = cacheability::with_ocr_cancellation(Some(&token), async {
            request
                .detect_tables(
                    TableDetection {
                        api: &api,
                        tsv_data: &tsv,
                        table_mark_symbols: &[],
                        dimensions: (800, 800),
                        apply_pix_preprocessing: false,
                        #[cfg(feature = "pdf")]
                        content: "",
                        hocr_for_tables: None,
                        #[cfg(feature = "pdf")]
                        hocr_document: None,
                        dictionary_filtered_line_count: 0,
                        merged_first_filtered: false,
                        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                        leader_raster: None,
                    },
                    &mut metadata,
                )
                .expect("a stop is not an error")
        })
        .await;

        assert!(detected.tables.is_empty(), "stopped table work must yield no table");
        assert_eq!(metadata.get("table_count"), Some(&serde_json::json!(0)));
        assert_eq!(
            metadata.get(OCR_TABLE_DETECTION_STOPPED_METADATA_KEY),
            Some(&serde_json::json!(7))
        );
        assert!(
            token.result_is_partial(),
            "a stopped table phase must keep the result out of caches"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn table_detection_stops_between_regions() {
        use crate::core::extractor::cacheability;
        use crate::ocr_metadata_keys::OCR_TABLE_DETECTION_STOPPED_METADATA_KEY;

        let api = TesseractAPI::new().expect("Tesseract API must initialize without models");
        let config = TesseractConfig::default();
        let pool = Arc::new(TesseractApiPool::new());
        let models = ModelContext::for_path(String::new(), 6).expect("model context");
        let request = test_ocr_request(&pool, &models, &config);
        let tsv = two_separated_table_tsv();
        let mut metadata = HashMap::new();
        let checks = std::cell::Cell::new(0usize);
        // Calls 1-4 are the words, orientation and first-region checks; call 5 is the second region.
        let stopped = || {
            checks.set(checks.get() + 1);
            checks.get() > 4
        };
        let detected = cacheability::scope(async {
            request
                .detect_tables_until(
                    TableDetection {
                        api: &api,
                        tsv_data: &tsv,
                        table_mark_symbols: &[],
                        dimensions: (800, 800),
                        apply_pix_preprocessing: false,
                        #[cfg(feature = "pdf")]
                        content: "",
                        hocr_for_tables: None,
                        #[cfg(feature = "pdf")]
                        hocr_document: None,
                        dictionary_filtered_line_count: 0,
                        merged_first_filtered: false,
                        #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
                        leader_raster: None,
                    },
                    &mut metadata,
                    &stopped,
                )
                .expect("a stop is not an error")
        })
        .await;

        assert_eq!(checks.get(), 5, "the second region must be the stop point");
        assert_eq!(detected.tables.len(), 1, "the first region finished before the stop");
        assert_eq!(metadata.get("table_count"), Some(&serde_json::json!(1)));
        assert_eq!(
            metadata.get(OCR_TABLE_DETECTION_STOPPED_METADATA_KEY),
            Some(&serde_json::json!(1))
        );
    }

    fn text_element_with_font_size(text: &str, font_size: Option<f64>) -> crate::types::internal::InternalElement {
        let mut elem = crate::types::internal::InternalElement::text(
            ElementKind::OcrText {
                level: crate::types::OcrElementLevel::Block,
            },
            text,
            0,
        );
        if let Some(size) = font_size {
            elem.attributes
                .get_or_insert_with(Default::default)
                .insert(HOCR_FONT_SIZE_ATTRIBUTE.to_string(), size.to_string());
        }
        elem
    }

    #[test]
    fn flatten_hocr_elements_to_text_never_bakes_heading_syntax_regardless_of_font_size() {
        // Regression test for the `Plain`-format markdown leak: a large-font,
        // short, single-line paragraph used to be promoted to a `## ` heading
        // right in this string, and `OcrExtractionResult::content` (built
        // from this string) is consumed unrendered by some callers, so the
        // markdown syntax leaked into `Plain` output. This must fail against
        // the old behavior, which produced
        // "## Chapter One\n\nBody text at normal size." instead.
        let elements = vec![
            text_element_with_font_size("Chapter One", Some(28.0)),
            text_element_with_font_size("Body text at normal size.", Some(12.0)),
        ];

        let flattened = flatten_hocr_elements_to_text(&elements);

        assert_eq!(flattened, "Chapter One\n\nBody text at normal size.");
        assert!(
            !flattened.contains('#'),
            "flattened OCR text must contain no markdown heading syntax: {flattened:?}"
        );
    }

    fn paragraph_with_bbox(text: &str, x0: f64, y0: f64, x1: f64, y1: f64) -> crate::types::internal::InternalElement {
        let mut elem = crate::types::internal::InternalElement::text(ElementKind::Paragraph, text, 0);
        elem.bbox = Some(crate::types::extraction::BoundingBox { x0, y0, x1, y1 });
        elem
    }

    /// A table at a bbox whose cells are given explicitly, because `filter_elements_covered_by_tables`
    /// now decides per table whether its cells kept the covered lines' words (#1884), so the cells are
    /// part of every case's input and not incidental filler. ~keep
    fn table_at_with_cells(left: u32, top: u32, right: u32, bottom: u32, cells: Vec<Vec<String>>) -> OcrTable {
        OcrTable {
            markdown: table_to_markdown(&cells),
            cells,
            page_number: 1,
            bounding_box: Some(OcrTableBoundingBox {
                left,
                top,
                right,
                bottom,
            }),
        }
    }

    /// One row of cells from whitespace-separated text, for tables that must retain a paragraph's words.
    fn cells_of(text: &str) -> Vec<Vec<String>> {
        vec![text.split_whitespace().map(str::to_string).collect()]
    }

    #[test]
    fn filter_elements_covered_by_tables_keeps_paragraph_adjacent_to_table() {
        // Precision guard (#1571): a paragraph that merely overlaps a table's bbox edge,
        // with its centre outside the bbox, must survive -- the word-centre rule must not
        // over-delete prose that sits next to (not inside) a table.
        let mut document = InternalDocument::new("pdf");
        document.elements = vec![
            paragraph_with_bbox("Vehicle Maintenance Guide", 10.0, 0.0, 90.0, 15.0),
            paragraph_with_bbox("Apple 50 10 00", 10.0, 50.0, 90.0, 70.0),
        ];
        let tables = vec![table_at_with_cells(0, 40, 100, 140, cells_of("Apple 50 10 00"))];

        filter_elements_covered_by_tables(&mut document, &tables, false);

        assert_eq!(
            document.elements.len(),
            1,
            "only the paragraph centred inside the table bbox should be dropped"
        );
        assert_eq!(document.elements[0].text, "Vehicle Maintenance Guide");
        assert!(
            !document.ocr_text_claimed_by_tables,
            "the page keeps text outside the table"
        );
    }

    #[test]
    fn flatten_hocr_elements_to_text_leaves_content_unchanged_without_font_sizes() {
        let elements = vec![
            text_element_with_font_size("First paragraph.", None),
            text_element_with_font_size("Second paragraph.", None),
        ];

        let markdown = flatten_hocr_elements_to_text(&elements);

        assert_eq!(markdown, "First paragraph.\n\nSecond paragraph.");
    }

    #[test]
    fn test_is_all_languages() {
        assert!(is_all_languages("all"));
        assert!(is_all_languages("ALL"));
        assert!(is_all_languages("All"));
        assert!(is_all_languages("*"));
        assert!(!is_all_languages("eng"));
        assert!(!is_all_languages("eng+fra"));
        assert!(!is_all_languages(""));
    }

    #[test]
    fn test_resolve_config_language_passthrough() {
        let config = TesseractConfig {
            language: "eng".to_string(),
            ..TesseractConfig::default()
        };
        let resolved = resolve_config_language(&config).unwrap();
        assert!(resolved.is_none(), "non-wildcard should return None (no clone)");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_wildcard_expanded_from_another_directory_than_the_key_recorded_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let keyed = tempdir().unwrap();
        let fallback = tempdir().unwrap();
        for root in [&keyed, &fallback] {
            std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
            std::fs::write(root.path().join("deu.traineddata"), b"one german model").unwrap();
        }
        // ~keep The fallback directory is the configured directory's next search directory, given
        // as TESSDATA_PREFIX, so no process environment is changed.
        let prefix = fallback.path().to_str().unwrap().to_owned();
        let env = TessdataEnv::from_lookup(|name| match name {
            "TESSDATA_PREFIX" => Some(prefix.clone()),
            "XBERG_TESSDATA_SYSTEM_PATHS" => Some("0".to_owned()),
            _ => None,
        });
        let expand = |selected: &tempfile::TempDir| {
            let config = TesseractConfig {
                language: "all".to_string(),
                tessdata_path: Some(selected.path().to_path_buf()),
                ..TesseractConfig::default()
            };
            let resolved = resolve_config_language_in(&config, &env).unwrap().unwrap();
            assert_eq!(resolved.language, "deu+eng");
        };
        let english = keyed.path().join("eng.traineddata");

        cacheability::scope(async {
            // ~keep Both directories are keyed, so only the configured selection's own binding
            // can tell the read is from the wrong one.
            assert!(key_for_tests(keyed.path(), &["all"]));
            assert!(key_for_tests(fallback.path(), &["all"]));
            // ~keep The configured directory stops serving English, so the expansion falls back.
            std::fs::remove_file(&english).unwrap();
            expand(&keyed);
            std::fs::write(&english, b"one english model").unwrap();
            assert!(
                !cacheability::can_publish_outer_result(),
                "a list expanded from another directory than its selection keyed must not be published"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(keyed.path(), &["all"]));
            assert!(key_for_tests(fallback.path(), &["all"]));
            expand(&keyed);
            expand(&fallback);
            assert!(
                cacheability::can_publish_outer_result(),
                "lists expanded from the directories their selections keyed still publish"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_pack_added_and_removed_between_the_key_and_the_wildcard_expansion_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests, cacheability};

        let root = tempdir().unwrap();
        std::fs::write(root.path().join("eng.traineddata"), b"one english model").unwrap();
        let german = root.path().join("deu.traineddata");
        let env = TessdataEnv::from_lookup(|name| match name {
            "XBERG_TESSDATA_SYSTEM_PATHS" => Some("0".to_owned()),
            _ => None,
        });
        let expand = || {
            let config = TesseractConfig {
                language: "all".to_string(),
                tessdata_path: Some(root.path().to_path_buf()),
                ..TesseractConfig::default()
            };
            resolve_config_language_in(&config, &env).unwrap().unwrap().language
        };

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["all"]));
            std::fs::write(&german, b"one german model").unwrap();
            assert_eq!(expand(), "deu+eng");
            std::fs::remove_file(&german).unwrap();
            assert!(key_for_tests(root.path(), &["all"]));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read with a pack the key never listed must not be published under its key"
            );
        })
        .await;

        cacheability::scope(async {
            assert!(key_for_tests(root.path(), &["all"]));
            assert_eq!(expand(), "eng");
            assert!(key_for_tests(root.path(), &["all"]));
            assert!(
                cacheability::can_publish_outer_result(),
                "a list expanded as the key listed it still publishes"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn packs_added_and_removed_after_an_unserved_wildcard_key_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests_in, cacheability};

        let root = tempdir().unwrap();
        std::fs::write(root.path().join("deu.traineddata"), b"one german model").unwrap();
        let added = ["eng", "fra"].map(|name| root.path().join(format!("{name}.traineddata")));
        let cache = tempdir().unwrap();
        let cache_dir = cache.path().to_str().unwrap().to_owned();
        let env = TessdataEnv::from_lookup(|name| match name {
            "XBERG_CACHE_DIR" => Some(cache_dir.clone()),
            "XBERG_TESSDATA_SYSTEM_PATHS" => Some("0".to_owned()),
            _ => None,
        });
        let config = TesseractConfig {
            language: "all".to_string(),
            tessdata_path: Some(root.path().to_path_buf()),
            ..TesseractConfig::default()
        };

        cacheability::scope(async {
            // ~keep No directory serves English yet, so the key is the unserved one.
            assert!(key_for_tests_in(root.path(), &["all"], &env));
            for pack in &added {
                std::fs::write(pack, b"a model added meanwhile").unwrap();
            }
            let resolved = resolve_config_language_in(&config, &env).unwrap().unwrap();
            assert_eq!(resolved.language, "deu+eng+fra");
            for pack in &added {
                std::fs::remove_file(pack).unwrap();
            }
            assert!(key_for_tests_in(root.path(), &["all"], &env));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read with packs the unserved key never listed must not be published under its key"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_directory_created_and_removed_after_an_unserved_wildcard_key_cannot_publish() {
        use crate::core::extractor::{cache_context::key_for_tests_in, cacheability};

        let root = tempdir().unwrap();
        let models = root.path().join("models");
        let cache = tempdir().unwrap();
        let cache_dir = cache.path().to_str().unwrap().to_owned();
        let env = TessdataEnv::from_lookup(|name| match name {
            "XBERG_CACHE_DIR" => Some(cache_dir.clone()),
            "XBERG_TESSDATA_SYSTEM_PATHS" => Some("0".to_owned()),
            _ => None,
        });
        let config = TesseractConfig {
            language: "all".to_string(),
            tessdata_path: Some(models.clone()),
            ..TesseractConfig::default()
        };

        cacheability::scope(async {
            // ~keep The configured directory does not exist yet, so the key is the unserved one.
            assert!(key_for_tests_in(&models, &["all"], &env));
            std::fs::create_dir(&models).unwrap();
            for name in ["eng", "deu"] {
                std::fs::write(models.join(format!("{name}.traineddata")), b"a model added meanwhile").unwrap();
            }
            let resolved = resolve_config_language_in(&config, &env).unwrap().unwrap();
            assert_eq!(resolved.language, "deu+eng");
            std::fs::remove_dir_all(&models).unwrap();
            assert!(key_for_tests_in(&models, &["all"], &env));
            assert!(
                !cacheability::can_publish_outer_result(),
                "text read from a directory the key saw absent must not be published under its key"
            );
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn a_wildcard_image_read_records_its_primary_read_under_the_wildcard() {
        use crate::core::extractor::cacheability;

        let models = tempdir().unwrap();
        for name in ["eng", "deu"] {
            std::fs::write(models.path().join(format!("{name}.traineddata")), b"a model").unwrap();
        }
        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let config = TesseractConfig {
            language: "all".to_string(),
            tessdata_path: Some(models.path().to_path_buf()),
            ..TesseractConfig::default()
        };

        cacheability::scope(async {
            // ~keep The models resolve before the image is decoded, so bytes that are no image
            // still record the read and then fail without starting an engine.
            let result = process_image_with_retry(
                b"not an image",
                &config,
                &cache,
                &TesseractApiPool::new(),
                None,
                ImageOcrPolicy::Default,
                None,
            );
            assert!(result.is_err());
            assert_eq!(
                cacheability::primary_read_lists_for_tests(),
                ["*"],
                "the expanded list is read under the wildcard the key binds, not under itself"
            );
        })
        .await;
    }

    #[test]
    fn test_compute_image_hash_deterministic() {
        let image_bytes = vec![1, 2, 3, 4, 5];

        let hash1 = crate::cache::blake3_hash_bytes(&image_bytes);
        let hash2 = crate::cache::blake3_hash_bytes(&image_bytes);

        assert_eq!(hash1, hash2);
        assert_eq!(hash1.len(), 32);
    }

    #[test]
    fn test_compute_image_hash_different_data() {
        let image_bytes1 = vec![1, 2, 3, 4, 5];
        let image_bytes2 = vec![5, 4, 3, 2, 1];

        let hash1 = crate::cache::blake3_hash_bytes(&image_bytes1);
        let hash2 = crate::cache::blake3_hash_bytes(&image_bytes2);

        assert_ne!(hash1, hash2);
    }

    fn invoice_word(text: &str, left: u32, top: u32, width: u32) -> crate::table_core::HocrWord {
        crate::table_core::HocrWord {
            text: text.to_string(),
            left,
            top,
            width,
            height: 40,
            confidence: 95.0,
        }
    }

    fn invoice_words() -> Vec<crate::table_core::HocrWord> {
        vec![
            invoice_word("DESCRIPTION", 279, 100, 250),
            invoice_word("QTY", 1_699, 100, 90),
            invoice_word("UNIT PRICE", 2_096, 100, 258),
            invoice_word("LINE TOTAL", 2_663, 100, 258),
            invoice_word("Espresso Beans", 279, 200, 400),
            invoice_word("10", 1_740, 200, 48),
            invoice_word("$45.00", 2_206, 200, 150),
            invoice_word("$450.00", 2_744, 200, 175),
            invoice_word("Cups", 279, 300, 100),
            invoice_word("200", 1_709, 300, 75),
            invoice_word("$1.20", 2_233, 300, 125),
            invoice_word("$240.00", 2_744, 300, 175),
            invoice_word("Cleaning Tablets", 279, 400, 360),
            invoice_word("$18.50", 2_206, 400, 150),
            invoice_word("$92.50", 2_772, 400, 150),
        ]
    }

    #[test]
    fn blank_quantity_retry_is_bounded_to_the_missing_quantity_cell() {
        let words = invoice_words();
        let table = vec![
            vec!["DESCRIPTION", "QTY", "UNIT PRICE", "LINE TOTAL"],
            vec!["Espresso Beans", "10", "$45.00", "$450.00"],
            vec!["Cups", "200", "$1.20", "$240.00"],
            vec!["Cleaning Tablets", "", "$18.50", "$92.50"],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect::<Vec<Vec<String>>>();

        let (quantity_column, blank_row) =
            quantity_retry_column_index(&table).expect("fixture qualifies for one retry");
        let region = quantity_retry_region(
            &words,
            quantity_column,
            blank_row,
            &[120, 220, 320, 420],
            &[279, 1_709, 2_219, 2_744],
            3_200,
            4_089,
        )
        .expect("captured invoice has one bounded retry region");

        assert_eq!(region.row, 3);
        assert_eq!(region.column, 1);
        assert_eq!((region.left, region.top), (1_659, 380));
        assert_eq!((region.width, region.height), (170, 80));
    }

    #[test]
    fn reconstructed_invoice_table_keeps_the_blank_quantity_crop() {
        let words = invoice_words();
        let config = TesseractConfig::default();
        let (table, column_positions) = reconstruct_cleaned_table(&words, &config);

        let region = quantity_retry_candidate(&words, &table, &column_positions, &config, (3_200, 4_089))
            .expect("the reconstructed invoice keeps one bounded retry region");

        assert_eq!((region.row, region.column), (3, 1));
        assert_eq!((region.left, region.top), (1_659, 380));
        assert_eq!((region.width, region.height), (170, 80));
    }

    #[test]
    fn quantity_retry_candidate_requires_one_detected_row_per_table_row() {
        let words = vec![
            invoice_word("DESCRIPTION", 279, 100, 250),
            invoice_word("QTY", 1_699, 100, 90),
            invoice_word("Espresso Beans", 279, 200, 400),
            invoice_word("10", 1_740, 200, 48),
            invoice_word("Cups", 279, 300, 100),
            invoice_word("200", 1_709, 300, 75),
            invoice_word("Cleaning Tablets", 279, 400, 360),
        ];
        let table = vec![
            vec!["DESCRIPTION", "QTY"],
            vec!["Espresso Beans", "10"],
            vec!["Cups", "200"],
            vec!["Cleaning Tablets", ""],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect::<Vec<Vec<String>>>();
        let column_positions = [279, 1_709];
        let config = TesseractConfig::default();

        let region = quantity_retry_candidate(&words, &table, &column_positions, &config, (3_200, 4_089))
            .expect("four detected word rows match four table rows");
        assert_eq!((region.row, region.column), (3, 1));

        let mut extra_row = words.clone();
        extra_row.push(invoice_word("Total", 279, 500, 100));
        assert!(
            quantity_retry_candidate(&extra_row, &table, &column_positions, &config, (3_200, 4_089)).is_none(),
            "a fifth detected row must not retry a four-row table"
        );
        assert!(
            quantity_retry_candidate(
                &words[..words.len() - 1],
                &table,
                &column_positions,
                &config,
                (3_200, 4_089)
            )
            .is_none(),
            "a table row with no detected words must not retry"
        );
    }

    #[test]
    fn blank_quantity_retry_requires_two_recognized_quantity_rows() {
        let table = vec![
            vec!["DESCRIPTION", "QTY", "UNIT PRICE", "LINE TOTAL"],
            vec!["Espresso Beans", "10", "$45.00", "$450.00"],
            vec!["Cleaning Tablets", "", "$18.50", "$92.50"],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect::<Vec<Vec<String>>>();

        assert!(quantity_retry_column_index(&table).is_none());
    }

    #[test]
    fn blank_quantity_retry_skips_tables_with_multiple_blank_quantities() {
        let table = vec![
            vec!["DESCRIPTION", "QTY", "PRICE"],
            vec!["Item A", "10", "$10.00"],
            vec!["Item B", "20", "$20.00"],
            vec!["Shipping", "", "$25.00"],
            vec!["Tax", "", "$5.00"],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect::<Vec<Vec<String>>>();

        assert!(quantity_retry_column_index(&table).is_none());
    }

    #[test]
    fn blank_quantity_retry_clamps_crop_to_adjacent_cells() {
        let words = vec![
            invoice_word("DESCRIPTION", 100, 100, 160),
            invoice_word("QTY", 500, 100, 40),
            invoice_word("PRICE", 560, 100, 90),
            invoice_word("Item A", 100, 180, 100),
            invoice_word("10", 500, 180, 40),
            invoice_word("$10", 560, 180, 60),
            invoice_word("Missing", 100, 210, 120),
            invoice_word("$5", 560, 210, 50),
            invoice_word("Item B", 100, 240, 100),
            invoice_word("20", 500, 240, 40),
            invoice_word("$20", 560, 240, 60),
        ];
        let table = vec![
            vec!["DESCRIPTION", "QTY", "PRICE"],
            vec!["Item A", "10", "$10"],
            vec!["Missing", "", "$5"],
            vec!["Item B", "20", "$20"],
        ]
        .into_iter()
        .map(|row| row.into_iter().map(str::to_string).collect())
        .collect::<Vec<Vec<String>>>();
        let (quantity_column, blank_row) =
            quantity_retry_column_index(&table).expect("fixture qualifies for one retry");

        let region = quantity_retry_region(
            &words,
            quantity_column,
            blank_row,
            &[120, 200, 230, 260],
            &[100, 500, 560],
            800,
            600,
        )
        .expect("tight table has one bounded retry region");

        assert_eq!((region.left, region.top), (460, 215));
        assert_eq!((region.width, region.height), (70, 30));
    }

    #[test]
    fn non_quantity_table_does_not_enter_retry_geometry() {
        let table = vec![
            vec!["NAME".to_string(), "PRICE".to_string()],
            vec!["Item A".to_string(), "$10".to_string()],
            vec!["Item B".to_string(), "$20".to_string()],
        ];

        assert!(quantity_retry_column_index(&table).is_none());
    }

    #[test]
    fn quantity_retry_text_accepts_only_a_short_positive_integer() {
        assert_eq!(parse_retry_quantity(" 5\n"), Some("5"));
        assert_eq!(parse_retry_quantity("200"), Some("200"));
        assert_eq!(parse_retry_quantity(""), None);
        assert_eq!(parse_retry_quantity("$5"), None);
        assert_eq!(parse_retry_quantity("5.0"), None);
        assert_eq!(parse_retry_quantity("000000000"), None);
    }

    #[test]
    fn test_log_ci_debug_disabled() {
        log_ci_debug(false, "test_stage", || "test message".to_string());
    }

    #[test]
    fn test_log_ci_debug_enabled() {
        log_ci_debug(true, "test_stage", || "test message".to_string());
    }

    #[test]
    fn test_process_image_file_nonexistent() {
        let temp_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let config = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            use_cache: false,
            ..TesseractConfig::default()
        };

        let api_pool = TesseractApiPool::new();
        let result = process_image_file_with_cache("/nonexistent/file.png", &config, &cache, &api_pool, None, None);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Failed to read file"));
    }

    #[test]
    fn test_process_image_invalid_image_data() {
        let temp_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();
        let config = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            use_cache: false,
            ..TesseractConfig::default()
        };

        let invalid_data = vec![0, 1, 2, 3, 4];
        let api_pool = TesseractApiPool::new();
        let result = process_image_with_cache(&invalid_data, &config, &cache, &api_pool, None);

        assert!(result.is_err());
    }

    /// The restore of a rejected table's words records the counts of its own parse: a noisy line kept
    /// for its numeral outside the table stays counted as kept, so the warnings do not call it removed.
    #[test]
    fn restore_rejected_table_words_records_the_kept_numeral_line_count_of_the_new_parse() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par">
            <span class="ocr_line">
                <span class="ocrx_word" title="bbox 10 10 100 40; x_wconf 90">RIGHT</span>
                <span class="ocrx_word" title="bbox 110 10 260 40; x_wconf 80">ELEVATION</span>
            </span>
            <span class="ocr_line">
                <span class="ocrx_word" title="bbox 10 50 100 80; x_wconf 70">OWATS</span>
                <span class="ocrx_word" title="bbox 110 50 220 80; x_wconf 60">DNDEVET</span>
            </span>
            <span class="ocr_line">
                <span class="ocrx_word" title="bbox 10 90 100 120; x_wconf 40">QZVRT</span>
                <span class="ocrx_word" title="bbox 110 90 220 120; x_wconf 30">PLMKR</span>
                <span class="ocrx_word" title="bbox 230 90 320 120; x_wconf 50">2024</span>
            </span>
        </p></div>"#;
        let valid = |word: &str| Some(matches!(word, "RIGHT" | "ELEVATION"));
        let filter = DictionaryLineFilter {
            is_valid_word: &valid,
            max_invalid_ratio: 0.6,
        };
        let first = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
        assert_eq!(
            (
                first.dictionary_filtered_line_count,
                first.dictionary_kept_numeral_line_count
            ),
            (2, 1)
        );
        let rejected_word = |text: &str, left, width| HocrWord {
            text: text.to_owned(),
            left,
            top: 50,
            width,
            height: 30,
            confidence: 90.0,
        };
        let rejected = [vec![rejected_word("OWATS", 10, 90), rejected_word("DNDEVET", 110, 110)]];
        let mut metadata = HashMap::new();
        // The first parse is seeded with no kept line, so only the restored parse can supply the count of 1.
        insert_dictionary_line_counts(&mut metadata, 2, 0);
        assert!(!metadata.contains_key("dictionary_kept_numeral_line_count"));
        insert_retained_word_confidence_metadata(&mut metadata, &first.retained_word_confidence_stats);
        assert_eq!(metadata.get("word_count"), Some(&serde_json::json!(5)));

        let (content, _) = restore_rejected_table_words(hocr, &filter, 1, &rejected, &mut metadata)
            .expect("the restore judges one line fewer as noise");

        assert_eq!(content, "RIGHT ELEVATION\nOWATS DNDEVET\nQZVRT PLMKR 2024");
        assert_eq!(
            metadata.get("dictionary_filtered_line_count"),
            Some(&serde_json::json!(1))
        );
        assert_eq!(
            metadata.get("dictionary_kept_numeral_line_count"),
            Some(&serde_json::json!(1))
        );
        // The restore recorded 1 as the count of the page, so a second restore finds no line to win back.
        assert!(restore_rejected_table_words(hocr, &filter, 1, &rejected, &mut metadata).is_none());
        // The restored parse carries the confidence of all seven words, not the five of the first parse.
        for (key, expected) in [
            ("word_count", 7),
            ("low_conf_word_count", 2),
            ("mean_text_conf", 60),
            ("median_word_conf", 60),
            ("p10_word_conf", 30),
        ] {
            assert_eq!(metadata.get(key), Some(&serde_json::json!(expected)), "{key}");
        }
    }

    /// Builds a tiny valid PNG so `process_image_with_cache` runs Tesseract on real
    /// (if content-free) image bytes instead of erroring out on invalid data.
    fn tiny_test_png_bytes() -> Vec<u8> {
        use image::{ImageBuffer, ImageFormat, Rgb, RgbImage};
        use std::io::Cursor;

        let img: RgbImage = ImageBuffer::from_pixel(32, 32, Rgb([255, 255, 255]));
        let mut bytes: Vec<u8> = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).unwrap();
        bytes
    }

    fn corpus_image(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/images")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("corpus image {name}: {e}"))
    }

    fn ocr_markdown(language: &str, image: &str) -> OcrExtractionResult {
        let config = TesseractConfig {
            language: language.to_string(),
            output_format: "markdown".to_string(),
            enable_table_detection: false,
            use_cache: false,
            ..TesseractConfig::default()
        };
        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        process_image_with_cache(&corpus_image(image), &config, &cache, &TesseractApiPool::new(), None)
            .expect("OCR must succeed")
    }

    fn han_letters(text: &str) -> usize {
        text.chars().filter(|c| ('\u{4e00}'..='\u{9fff}').contains(c)).count()
    }

    fn read_with_retry_settings(
        retry: bool,
        table_detection: bool,
        pool: &Arc<TesseractApiPool>,
    ) -> OcrExtractionResult {
        let config = TesseractConfig {
            language: "eng".to_string(),
            output_format: "markdown".to_string(),
            enable_table_detection: table_detection,
            use_cache: false,
            ..TesseractConfig::default()
        };
        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        process_image_with_retry(
            &corpus_image("chi_sim_image.jpeg"),
            &config,
            &cache,
            pool,
            None,
            ImageOcrPolicy::Default,
            retry.then_some(75.0),
        )
        .expect("OCR must succeed")
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn khmer_failure_keeps_the_validated_han_result_and_blocks_cache() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let models = ModelContext::for_path("unused".into(), 3).unwrap();
            let config = TesseractConfig::default();
            assert!(models.if_result_current(&config, || ()).is_some());
            assert!(cacheability::can_publish_outer_result());
            models.invalidate_khmer_cache(&OcrError::TesseractInitializationFailed(
                "injected Khmer init failure".into(),
            ));
            let han = finish_script_retry(Some("Han result"), |_| true, &models, &config);
            assert_eq!(han, Some("Han result"));
            assert!(
                models
                    .if_result_current(&config, || panic!("invalidated result reached cache"))
                    .is_none()
            );
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn khmer_post_read_drift_keeps_validated_han_and_blocks_cache() {
        use crate::core::extractor::cacheability;

        cacheability::scope(async {
            let root = tempfile::tempdir().unwrap();
            for name in ["eng", "osd", "chi_sim", "khm"] {
                std::fs::write(root.path().join(format!("{name}.traineddata")), name).unwrap();
            }
            script_retry::MIXED_PDF_KHMER_RETRY.sync_scope(true, || {
                let config = TesseractConfig {
                    psm: 3,
                    tessdata_path: Some(root.path().into()),
                    ..Default::default()
                };
                let models = ModelContext::resolve_with_retry(&config, Some(75.0)).unwrap();
                assert!(models.retry_models(&config, 30.0, || true).is_some());
                assert!(models.if_result_current(&config, || ()).is_some());
                std::fs::write(root.path().join("khm.traineddata"), b"changed").unwrap();
                assert_eq!(
                    finish_script_retry(Some("Han result"), |_| true, &models, &config),
                    Some("Han result")
                );
                assert!(models.if_result_current(&config, || ()).is_none());
                assert!(!cacheability::can_publish_outer_result());
                std::fs::write(root.path().join("chi_sim.traineddata"), b"changed").unwrap();
                assert_eq!(
                    finish_script_retry(Some("Han result"), |_| true, &models, &config),
                    None
                );
            });
        })
        .await;
    }

    #[test]
    fn retry_tsv_failure_keeps_the_first_read_and_bypasses_cache() {
        let models = ModelContext::for_path("unused".into(), 3).unwrap();
        let first_read = "first pass text";
        let retried = retry_with_tsv(
            &models,
            None,
            || Err(OcrError::ProcessingFailed("injected retry TSV failure".into())),
            |_| panic!("retry cannot run without first-pass TSV"),
        );
        assert_eq!(retried.unwrap_or(first_read), first_read);
        assert!(models.if_current(|| ()).is_none());
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    #[serial]
    fn non_han_read_skips_osd_and_caches_with_unusable_retry_models() {
        let tessdata = tempdir().unwrap();
        let eng = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
        std::fs::write(tessdata.path().join("eng.traineddata"), eng).unwrap();
        for model in ["osd", "chi_sim"] {
            std::fs::write(tessdata.path().join(format!("{model}.traineddata")), b"invalid model").unwrap();
        }

        let config = TesseractConfig {
            tessdata_path: Some(tessdata.path().into()),
            ..Default::default()
        };
        let cache_dir = tempdir().unwrap();
        let baseline_cache = OcrCache::new(Some(cache_dir.path().join("baseline"))).unwrap();
        let retry_cache = OcrCache::new(Some(cache_dir.path().join("retry"))).unwrap();
        let pool = TesseractApiPool::new();
        let image = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr_dot_leader_2503/clean_table.png"
        ));
        let read = |cache, threshold| {
            process_image_with_retry(image, &config, cache, &pool, None, ImageOcrPolicy::Default, threshold)
                .expect("OCR must return the first pass")
        };

        let first = read(&baseline_cache, None);
        assert!(!first.content.is_empty() || !first.tables.is_empty());
        assert_eq!(baseline_cache.get_stats().unwrap().total_files, 1);
        let fallback = read(&retry_cache, Some(101.0));
        assert_eq!(
            serde_json::to_value(fallback).unwrap(),
            serde_json::to_value(first).unwrap()
        );
        assert_eq!(retry_cache.get_stats().unwrap().total_files, 1);
    }

    #[tokio::test]
    async fn retry_cache_hit_blocks_outer_publication_under_an_unchanged_key() {
        use crate::core::extractor::{cache_context, cacheability};

        let root = tempdir().unwrap();
        let language = "xberg_retry_publication_fixture";
        let config = TesseractConfig {
            language: language.into(),
            tessdata_path: Some(root.path().into()),
            psm: 3,
            use_cache: true,
            ..Default::default()
        };
        let outer_config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig {
                language: vec![language.into()],
                tessdata_path: config.tessdata_path.clone(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let dependencies = [cache_context::CacheDependency::for_config(
            &outer_config,
            Some("image/png"),
        )];
        let snapshot = || cache_context::fingerprint(&dependencies, None);

        for model in [language, "osd"] {
            std::fs::write(root.path().join(format!("{model}.traineddata")), model).unwrap();
        }
        // ~keep Outside the operation: a model that comes and goes within one is an observed change.
        let missing = snapshot().await.unwrap();
        assert!(missing.as_ref().is_some_and(|context| !context.is_empty()));
        std::fs::write(root.path().join("chi_sim.traineddata"), "chi_sim").unwrap();

        cacheability::scope(async {
            let before = snapshot().await.unwrap();
            assert!(before.is_some(), "the Han retry models are keyed, not bypassed");
            assert_ne!(before, missing);

            let threshold = Some(75.0);
            let models = ModelContext::resolve_with_retry(&config, threshold).unwrap();
            let cache = OcrCache::new(Some(root.path().join("results"))).unwrap();
            // A miss would try to decode these bytes and fail. ~keep
            let image = b"inner cache fixture, not an image";
            let cached = OcrExtractionResult {
                content: "汉字".into(),
                mime_type: "text/plain".into(),
                metadata: HashMap::from([(
                    script_retry::METADATA_KEY.into(),
                    serde_json::json!({"model": "chi_sim"}),
                )]),
                tables: vec![],
                ocr_elements: None,
                internal_document: None,
                raw_ocr_source_frame: None,
                retained_hocr_read: None,
            };
            cache
                .set_cached_result(
                    &crate::cache::blake3_hash_bytes(image),
                    "tesseract",
                    &models.result_key(&config),
                    None,
                    &cached,
                )
                .unwrap();
            let read = tokio::task::spawn_blocking(cacheability::blocking(move || {
                process_image_with_retry(
                    image,
                    &config,
                    &cache,
                    &TesseractApiPool::new(),
                    None,
                    ImageOcrPolicy::Default,
                    threshold,
                )
            }))
            .await
            .unwrap()
            .unwrap();
            assert_eq!(read.content, cached.content);
            assert_eq!(read.metadata, cached.metadata);

            assert_eq!(snapshot().await.unwrap(), before);
            assert!(cacheability::is_cacheable(), "only outer publication is blocked");
            assert!(!cacheability::can_publish_outer_result());

            std::fs::remove_file(root.path().join("chi_sim.traineddata")).unwrap();
            assert_eq!(snapshot().await.unwrap(), missing);
            assert!(
                !cacheability::is_cacheable(),
                "the Han models the request observed were removed during it"
            );
        })
        .await;
        assert!(cacheability::can_publish_outer_result());
    }

    #[test]
    fn retry_reuses_table_tsv_without_a_second_native_read() {
        let models = ModelContext::for_path("unused".into(), 3).unwrap();
        let outcome = retry_with_tsv(
            &models,
            Some("first pass TSV"),
            || panic!("table TSV is already available"),
            |tsv| Ok(Some(tsv.to_owned())),
        );
        assert_eq!(outcome.as_deref(), Some("first pass TSV"));
    }

    #[test]
    fn table_detection_reads_the_merged_page_only_when_the_page_changed() {
        let word = |text: &str| script_retry::TsvWord {
            line_key: (1, 1, 1),
            left: 10,
            top: 10,
            width: 40,
            height: 20,
            conf: 90.0,
            text: text.to_string(),
        };
        let merged = script_retry::Merged {
            lines: vec![vec![word("汉字")]],
            admitted: 1,
            ..Default::default()
        };
        let first = Some("first read table".to_string());

        let with_merge = table_tsv(first.clone(), Some(&merged)).expect("a table");
        assert!(
            with_merge.contains("汉字"),
            "the merged words feed table detection: {with_merge}"
        );
        assert!(!with_merge.contains("first read table"));
        assert_eq!(
            table_tsv(first.clone(), None),
            first,
            "no merge keeps the first read's table"
        );
        assert_eq!(table_tsv(None, Some(&merged)), None, "no table asked for, none made");
    }

    /// Whether a searched tessdata directory holds each of `models`. Prints a SKIP line naming the
    /// missing ones, or fails instead when the `require` variable is set.
    fn installed_models(test: &str, models: &[&str], require: &str) -> bool {
        let directories = super::super::validation::tessdata_search_dirs(
            None,
            &super::super::validation::TessdataEnv::from_process(),
        );
        let missing: Vec<String> = models
            .iter()
            .map(|model| format!("{model}.traineddata"))
            .filter(|file| {
                !directories
                    .iter()
                    .any(|dir| std::path::Path::new(dir).join(file).is_file())
            })
            .collect();
        if missing.is_empty() {
            return true;
        }
        assert!(
            std::env::var_os(require).is_none(),
            "{test} requires {}",
            missing.join(", ")
        );
        eprintln!("SKIP {test}: {} not installed", missing.join(", "));
        false
    }

    fn vertical_japanese_fixture(name: &str) -> Option<Vec<u8>> {
        let models = super::super::validation::tessdata_search_dirs(
            None,
            &super::super::validation::TessdataEnv::from_process(),
        );
        let has_model = models
            .iter()
            .any(|dir| std::path::Path::new(dir).join("jpn_vert.traineddata").is_file());
        let bytes = crate::utils::read_test_fixture(name);
        if std::env::var_os("XBERG_REQUIRE_VERTICAL_JAPANESE_FIXTURES").is_some() {
            assert!(has_model, "qualification requires jpn_vert.traineddata");
            assert!(bytes.is_some(), "qualification requires fixture {name}");
        }
        if !has_model || bytes.is_none() {
            eprintln!("SKIP vertical Japanese test: jpn_vert.traineddata or fixture {name} unavailable");
        }
        bytes.filter(|_| has_model)
    }

    #[test]
    #[serial]
    fn vertical_japanese_snapshot_failure_and_drift_preserve_horizontal_han() {
        let Some(image) = crate::utils::read_test_fixture("images/chi_sim_image.jpeg") else {
            assert!(std::env::var_os("XBERG_REQUIRE_VERTICAL_JAPANESE_FIXTURES").is_none());
            return;
        };
        let root = tempdir().unwrap();
        let directories = super::super::validation::tessdata_search_dirs(
            None,
            &super::super::validation::TessdataEnv::from_process(),
        );
        for name in ["eng", "osd", "chi_sim"] {
            let filename = format!("{name}.traineddata");
            let Some(model) = directories
                .iter()
                .map(|dir| std::path::Path::new(dir).join(&filename))
                .find(|p| p.is_file())
            else {
                assert!(
                    std::env::var_os("XBERG_REQUIRE_VERTICAL_JAPANESE_FIXTURES").is_none(),
                    "missing {filename}"
                );
                return;
            };
            std::fs::copy(model, root.path().join(filename)).unwrap();
        }
        let vertical = root.path().join("jpn_vert.traineddata");
        let config = TesseractConfig {
            tessdata_path: Some(root.path().into()),
            psm: 3,
            use_cache: true,
            ..Default::default()
        };
        std::fs::write(&vertical, b"initial snapshot").unwrap();
        let captured = ModelContext::resolve_with_retry(&config, Some(75.0)).unwrap();
        assert!(captured.vertical_retry_is_current(&config));
        std::fs::write(&vertical, b"drifted snapshot").unwrap();
        super::super::model_context::make_unreadable(&vertical);
        let fresh = ModelContext::resolve_with_retry(&config, Some(75.0)).unwrap();
        let pool = TesseractApiPool::new();
        for models in [captured, fresh] {
            let result = perform_ocr(&image, &config, &pool, None, &models, ImageOcrPolicy::Default).unwrap();
            assert_eq!(result.metadata[script_retry::METADATA_KEY]["model"], "chi_sim");
            assert!(han_letters(&result.content) > 0, "{:?}", result.content);
            assert!(
                models.if_result_current(&config, || ()).is_none(),
                "unreadable model must block caching"
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn mixed_vertical_japanese_preserves_the_horizontal_heading() {
        let Some(vertical) = vertical_japanese_fixture("images/ndl_meiji_vertical_03.jpg") else {
            return;
        };
        // Linux CI tessdata with jpn_vert and osd but no chi_sim reads 膨盤 for 胎盤 here. ~keep
        if !installed_models(
            "mixed_vertical_japanese_preserves_the_horizontal_heading",
            &["osd", "chi_sim"],
            "XBERG_REQUIRE_VERTICAL_JAPANESE_FIXTURES",
        ) {
            return;
        }
        let vertical = image::load_from_memory(&vertical).unwrap().to_rgb8();
        let heading = image::load_from_memory(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr/vertical_japanese_horizontal_heading.png"
        )))
        .unwrap()
        .to_rgb8();
        let mut page = image::RgbImage::from_pixel(vertical.width(), vertical.height() + 300, image::Rgb([255; 3]));
        image::imageops::replace(&mut page, &heading, 380, 65);
        image::imageops::replace(&mut page, &vertical, 0, 300);
        let mut bytes = std::io::Cursor::new(Vec::new());
        page.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        // The body's ~40 px glyphs already exceed the 36 px resample target, so the page is read at its
        // native frame. Before the glyph estimator's workspace was halved (3314f02886) the estimate did not
        // fit the default limit beside this ~10 MP raster and the page was downscaled about 1% instead. ~keep
        let prepared = prepare_encoded_ocr_image(
            bytes.get_ref(),
            &SecurityLimits::default(),
            &TesseractConfig::default(),
            None,
            false,
        )
        .expect("prepare the mixed page");
        assert_eq!((prepared.width, prepared.height), page.dimensions());
        assert!(
            prepared
                .image_preprocessing
                .is_some_and(|metadata| metadata.skipped_resize)
        );
        let primary_config = TesseractConfig {
            psm: 11,
            output_format: "text".into(),
            use_cache: false,
            ..Default::default()
        };
        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let primary = process_image_with_retry(
            bytes.get_ref(),
            &primary_config,
            &cache,
            &TesseractApiPool::new(),
            None,
            ImageOcrPolicy::Default,
            None,
        )
        .expect("read the mixed fixture without retry");
        assert!(
            primary.content.contains("Thoroughly cook meat and eggs"),
            "{:?}",
            primary.content
        );
        assert_eq!(han_letters(&primary.content), 0);
        let config = crate::ExtractionConfig {
            use_cache: false,
            ocr: Some(crate::core::config::OcrConfig {
                backend_options: Some(serde_json::json!({"use_cache": false})),
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = crate::core::extractor::extract_bytes(bytes.get_ref(), "image/png", &config)
            .await
            .unwrap();
        assert!(
            result.content.contains("Thoroughly cook meat and eggs"),
            "{:?}",
            result.content
        );
        let text: String = result.content.chars().filter(|c| !c.is_whitespace()).collect();
        // Not 胎盤: jpn_vert reads that glyph as 胎, 膨, 計, 肘 or 巾 as the page is resampled by 1-5%,
        // while 子宮 survived every scale from 0.97x to 1.5x. ~keep
        assert!(text.contains("子宮") && text.contains("出血"), "{text:?}");
    }

    /// The source text of the Meiji vertical page, from the corpus ground truth.
    fn vertical_japanese_ground_truth() -> Option<String> {
        let bytes = crate::utils::read_test_fixture("ground_truth/jpg/ndl_meiji_vertical_03.txt");
        if std::env::var_os("XBERG_REQUIRE_VERTICAL_JAPANESE_FIXTURES").is_some() {
            assert!(
                bytes.is_some(),
                "qualification requires the ndl_meiji_vertical_03 ground truth"
            );
        }
        bytes.map(|bytes| String::from_utf8(bytes).expect("ground truth is UTF-8"))
    }

    /// Character error rate of `read` against `truth`, both with whitespace removed.
    // Bounded rather than matched word by word: jpn_vert misreads single glyphs of this 1880s page
    // differently across Tesseract releases (of the page's six 出血, 5.5.4 reads one and 5.5.5 none,
    // reading 出自; the ground truth spells 流產, not 流産). The default-language read without the
    // retry has a CER near 1.0; jpn_vert reads about 0.76 on 5.5.4 and 5.5.5 alike. ~keep
    fn vertical_japanese_cer(read: &str, truth: &str) -> f64 {
        let strip = |text: &str| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let truth = strip(truth);
        strsim::levenshtein(&strip(read), &truth) as f64 / truth.chars().count() as f64
    }

    const VERTICAL_JAPANESE_MAX_CER: f64 = 0.85;

    #[test]
    #[serial]
    fn default_image_ocr_recovers_vertical_japanese_without_replacing_english() {
        let Some(vertical) = vertical_japanese_fixture("images/ndl_meiji_vertical_03.jpg") else {
            return;
        };
        let Some(truth) = vertical_japanese_ground_truth() else {
            return;
        };
        let Some(english) = vertical_japanese_fixture("images/english.png") else {
            return;
        };
        let config = TesseractConfig {
            output_format: "markdown".into(),
            use_cache: false,
            psm: 11,
            ..Default::default()
        };
        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let pool = TesseractApiPool::new();
        let read = |image: &[u8], config: &TesseractConfig, retry| {
            process_image_with_retry(image, config, &cache, &pool, None, ImageOcrPolicy::Default, retry)
                .expect("image OCR must succeed")
        };
        let primary = read(&vertical, &config, None);
        let recovered = read(&vertical, &config, Some(75.0));
        let explicit = read(
            &vertical,
            &TesseractConfig {
                language: "jpn_vert".into(),
                psm: 5,
                ..config.clone()
            },
            Some(75.0),
        );
        let plain_english = read(&english, &config, None);
        let retry_english = read(&english, &config, Some(75.0));
        assert!(!retry_english.metadata.contains_key(script_retry::METADATA_KEY));
        assert!(!explicit.metadata.contains_key(script_retry::METADATA_KEY));

        assert_eq!(retry_english.content, plain_english.content);
        assert!(plain_english.content.contains("Thoroughly cook meat and eggs"));
        assert_eq!(han_letters(&primary.content), 0, "{:?}", primary.content);
        let explicit_cer = vertical_japanese_cer(&explicit.content, &truth);
        eprintln!("explicit jpn_vert PSM 5 CER: {explicit_cer:.4}");
        assert!(
            explicit_cer <= VERTICAL_JAPANESE_MAX_CER,
            "CER {explicit_cer}: {:?}",
            explicit.content
        );
        let recovered_cer = vertical_japanese_cer(&recovered.content, &truth);
        assert!(
            recovered_cer <= VERTICAL_JAPANESE_MAX_CER,
            "CER {recovered_cer}, got {:?}; retry: {:?}",
            recovered.content,
            recovered.metadata.get(script_retry::METADATA_KEY),
        );
        assert_eq!(recovered.metadata[script_retry::METADATA_KEY]["model"], "jpn_vert");
    }

    #[tokio::test]
    #[serial]
    async fn public_image_extraction_reads_vertical_japanese_with_default_language() {
        let Some(image) = vertical_japanese_fixture("images/ndl_meiji_vertical_03.jpg") else {
            return;
        };
        let Some(truth) = vertical_japanese_ground_truth() else {
            return;
        };
        let config = crate::ExtractionConfig {
            use_cache: false,
            ocr: Some(crate::core::config::OcrConfig {
                backend_options: Some(serde_json::json!({"use_cache": false})),
                ..Default::default()
            }),
            ..Default::default()
        };
        let result = crate::core::extractor::extract_bytes(&image, "image/jpeg", &config)
            .await
            .expect("public image extraction must succeed");
        let cer = vertical_japanese_cer(&result.content, &truth);
        assert!(cer <= VERTICAL_JAPANESE_MAX_CER, "CER {cer}: {:?}", result.content);
    }

    /// A Han image read with `eng` alone is noise. With the retry settings, and `osd` and `chi_sim`
    /// installed, the page is read again and its metadata names the retry; without the settings
    /// the page keeps the noise. Table detection is on in the first read, as it is by default.
    /// Skips when the models are not installed, because the retry never downloads them.
    #[tokio::test]
    #[serial]
    async fn a_han_image_read_with_eng_is_read_again_with_chi_sim() {
        use crate::core::extractor::cacheability;
        let config = TesseractConfig {
            output_format: "markdown".into(),
            ..Default::default()
        };
        let models = ModelContext::resolve_with_retry(&config, Some(75.0)).expect("resolve first-pass models");
        let horizontal_han = models
            .retry_models(&config, 0.0, || true)
            .and_then(|retry| retry.han)
            .and_then(|han| han.horizontal);
        if horizontal_han.is_none() {
            assert!(
                std::env::var_os("XBERG_REQUIRE_SCRIPT_RETRY_MODELS").is_none(),
                "a_han_image_read_with_eng_is_read_again_with_chi_sim requires osd and chi_sim"
            );
            eprintln!("SKIP a_han_image_read_with_eng_is_read_again_with_chi_sim: osd or chi_sim not installed");
            return;
        }
        cacheability::scope(async {
            let plain = read_with_retry_settings(false, true, &TesseractApiPool::new());
            assert_eq!(han_letters(&plain.content), 0, "the first read is Latin noise");
            assert!(!plain.metadata.contains_key(script_retry::METADATA_KEY));
            assert!(cacheability::can_publish_outer_result());
        })
        .await;
        let warmed_pool = TesseractApiPool::new();
        for table_detection in [true, false] {
            cacheability::scope(async {
                let retried = read_with_retry_settings(true, table_detection, &warmed_pool);
                let fresh = read_with_retry_settings(true, table_detection, &TesseractApiPool::new());
                assert_eq!(retried.content, fresh.content);
                assert!(
                    han_letters(&retried.content) > 0,
                    "table detection {table_detection}: {:?}",
                    retried.content
                );
                assert_eq!(
                    retried.metadata[script_retry::METADATA_KEY]["model"],
                    "chi_sim",
                    "the record names the model"
                );
                assert!(cacheability::is_cacheable());
                assert!(!cacheability::can_publish_outer_result());
            })
            .await;
        }
    }

    /// Lines OCR read in the secondary language of a `lang1+lang2` run must survive the
    /// dictionary noise filter (#2158): `TessBaseAPIIsValidWord` only knows the first language.
    #[test]
    #[serial]
    fn dictionary_filter_keeps_lines_in_every_configured_language() {
        let cases = [
            ("rus+eng", "english.png", "Reduce your risk of coronavirus infection"),
            ("eng+rus", "cyrillic.png", "Привет мир"),
            ("deu+eng", "english.png", "Thoroughly cook meat and eggs"),
            ("eng", "english.png", "Thoroughly cook meat and eggs"),
            ("rus+eng", "cyrillic.png", "Привет мир"),
        ];
        for (language, image, expected) in cases {
            let result = ocr_markdown(language, image);
            assert!(
                result.content.contains(expected),
                "{language} on {image} lost {expected:?}: {:?} (filtered lines: {:?})",
                result.content,
                result.metadata.get("dictionary_filtered_line_count"),
            );
            assert!(
                !result.metadata.contains_key("dictionary_filtered_line_count"),
                "{language} on {image} dropped lines: {:?}",
                result.metadata.get("dictionary_filtered_line_count"),
            );
        }
    }

    /// Regression test for #687 PART 2: `TesseractConfig::use_cache = false` must be an
    /// end-to-end bypass, not just a lookup skip — it must neither read a pre-existing
    /// entry nor write a new one. Uses a real (non-mocked) `TesseractAPI`, matching the
    /// pattern of `config::tests::test_apply_tesseract_variables_enables_hocr_font_info`:
    /// gracefully skips when no Tesseract/tessdata is available in this environment.
    ///
    /// This exercises a genuinely new code path (an explicit cache pre-seed followed by a
    /// `use_cache: false` call) that has no equivalent before this change, so there is
    /// nothing "unfixed" to run it against — the bypass plumbing this proves either exists
    /// or the test cannot be written.
    // `#[serial]`: this test resolves tessdata through the default (no-override) path, which
    // reads the process-global `XBERG_CACHE_DIR`/`TESSDATA_PREFIX` env vars that
    // `tesseract_backend::tests` mutates with `std::env::set_var` under its own `#[serial]`
    // tests. Joining the same lock group prevents this test from resolving a directory that
    // mutation is deleting mid-scan (an uncaught C++ `filesystem_error` aborting the whole
    // test process, not a logic bug in the code under test). ~keep
    #[test]
    #[serial]
    fn process_image_with_cache_does_not_read_or_write_the_cache_when_use_cache_is_false() {
        let api = match xberg_tesseract::TesseractAPI::new() {
            Ok(api) => api,
            Err(_) => return, // no Tesseract/Leptonica available in this environment
        };
        if api.init("", "eng").is_err() {
            return; // no "eng" tessdata available in this environment
        }

        let temp_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(temp_dir.path().to_path_buf())).unwrap();

        let image_bytes = tiny_test_png_bytes();
        let config = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            use_cache: false,
            ..TesseractConfig::default()
        };

        // Pre-seed the exact entry `process_image_resolved` would look up if caching were
        // enabled, carrying an obviously-wrong marker. If the bypass ever regresses into a
        // read, this is what would come back instead of a fresh OCR result.
        let image_hash = crate::cache::blake3_hash_bytes(&image_bytes);
        let models = ModelContext::resolve(&config).expect("tessdata must resolve");
        let config_str = models.result_key(&config);
        let marker = OcrExtractionResult {
            content: "STALE MARKER: use_cache=false must never return this".to_string(),
            mime_type: "text/plain".to_string(),
            metadata: HashMap::new(),
            tables: Vec::new(),
            ocr_elements: None,
            internal_document: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
        };
        cache
            .set_cached_result(&image_hash, "tesseract", &config_str, None, &marker)
            .unwrap();

        let api_pool = TesseractApiPool::new();
        let result = process_image_with_cache(&image_bytes, &config, &cache, &api_pool, None)
            .expect("OCR on a valid image must succeed");

        assert_ne!(
            result.content, marker.content,
            "use_cache=false must not read the pre-seeded cache entry"
        );

        let stats = cache.get_stats().unwrap();
        assert_eq!(
            stats.total_files, 1,
            "use_cache=false must not write a new cache entry (only the pre-seeded marker file may exist)"
        );
    }

    /// A cached read over `acceleration`, or `None` without an English Tesseract.
    #[cfg(auto_rotate)]
    fn auto_rotated_read(
        cache: &OcrCache,
        api_pool: &Arc<TesseractApiPool>,
        acceleration: &crate::core::config::acceleration::AccelerationConfig,
    ) -> Option<OcrExtractionResult> {
        let api = xberg_tesseract::TesseractAPI::new().ok()?;
        api.init("", "eng").ok()?;
        let config = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            auto_rotate: true,
            use_cache: true,
            ..TesseractConfig::default()
        };
        let read = || process_image_with_cache(&tiny_test_png_bytes(), &config, cache, api_pool, None);
        let result =
            crate::doc_orientation::detector::ORIENTATION_ACCELERATION.sync_scope(Some(acceleration.clone()), read);
        Some(result.expect("OCR on a valid image must succeed"))
    }

    #[cfg(auto_rotate)]
    fn cuda_device(device_id: u32) -> crate::core::config::acceleration::AccelerationConfig {
        crate::core::config::acceleration::AccelerationConfig {
            provider: crate::core::config::acceleration::ExecutionProviderType::Cuda,
            device_id,
        }
    }

    #[cfg(auto_rotate)]
    #[test]
    #[serial_test::serial]
    fn a_cached_read_is_not_shared_between_orientation_accelerations() {
        use crate::doc_orientation::detector::{clear_tesseract_detectors, install_upright_tesseract_detector};
        use std::sync::atomic::Ordering::SeqCst;

        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let api_pool = TesseractApiPool::new();

        let first = install_upright_tesseract_detector(&cuda_device(11));
        if auto_rotated_read(&cache, &api_pool, &cuda_device(11)).is_none() {
            return;
        }
        auto_rotated_read(&cache, &api_pool, &cuda_device(11)).expect("Tesseract is available");
        assert_eq!(first.load(SeqCst), 1, "the repeated read must come from the cache");

        let second = install_upright_tesseract_detector(&cuda_device(12));
        auto_rotated_read(&cache, &api_pool, &cuda_device(12)).expect("Tesseract is available");
        assert_eq!(second.load(SeqCst), 1);
        clear_tesseract_detectors();
    }

    #[cfg(auto_rotate)]
    #[test]
    #[serial_test::serial]
    fn a_read_whose_orientation_detection_failed_is_not_cached() {
        use crate::doc_orientation::detector::{clear_tesseract_detectors, install_counting_tesseract_detector};
        use std::sync::atomic::Ordering::SeqCst;

        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let api_pool = TesseractApiPool::new();

        let runs = install_counting_tesseract_detector(&cuda_device(13));
        let Some(first) = auto_rotated_read(&cache, &api_pool, &cuda_device(13)) else {
            return;
        };
        assert_eq!(
            first.metadata.get("auto_rotate_failed"),
            Some(&serde_json::Value::Bool(true))
        );
        auto_rotated_read(&cache, &api_pool, &cuda_device(13)).expect("Tesseract is available");

        assert_eq!(runs.load(SeqCst), 2);
        assert_eq!(cache.get_stats().unwrap().total_files, 0);
        clear_tesseract_detectors();
    }

    /// Copies a real, working `eng.traineddata` (resolved the same way production OCR does)
    /// into a fresh temp directory, so tests can build two DIFFERENT resolved tessdata
    /// directories that both OCR successfully, without depending on any specific host path.
    /// Returns `None` when no Tesseract/tessdata is available in this environment.
    /// Sources real `eng.traineddata` bytes from the sibling `xberg-tesseract` build's own
    /// `OUT_DIR`, mirroring `tesseract_backend::tests::real_eng_traineddata_bytes_from_sibling_build_dir`.
    fn real_eng_traineddata_bytes_from_sibling_build_dir() -> Option<Vec<u8>> {
        let this_out_dir = std::path::PathBuf::from(env!("OUT_DIR"));
        let build_dir = this_out_dir.parent()?.parent()?;
        let mut entries: Vec<_> = std::fs::read_dir(build_dir).ok()?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("xberg-tesseract-") {
                continue;
            }
            let candidate = entry.path().join("out").join("eng.traineddata");
            if let Ok(bytes) = std::fs::read(&candidate) {
                return Some(bytes);
            }
        }
        None
    }

    fn copy_working_eng_tessdata_into(dest_dir: &std::path::Path) -> Option<()> {
        let bytes = real_eng_traineddata_bytes_from_sibling_build_dir()?;
        std::fs::write(dest_dir.join("eng.traineddata"), bytes).ok()
    }

    /// Regression test for #1787 part 2: two `TesseractConfig`s that are identical except for
    /// resolving to different tessdata directories (via the `tessdata_path` override here, which
    /// exercises the same `resolve_tessdata_path` call `TESSDATA_PREFIX` also goes through) must
    /// not share a cache entry. Before the fix, `hash_config` only ever saw `config.tessdata_path`
    /// itself, so this collided and the second call silently read the first directory's result.
    #[test]
    fn process_image_with_cache_does_not_share_entries_across_different_resolved_tessdata_directories() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        if copy_working_eng_tessdata_into(dir_a.path()).is_none()
            || copy_working_eng_tessdata_into(dir_b.path()).is_none()
        {
            return; // no Tesseract/tessdata available in this environment
        }

        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let api_pool = TesseractApiPool::new();
        let image_bytes = tiny_test_png_bytes();

        let config_a = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            use_cache: true,
            tessdata_path: Some(dir_a.path().to_path_buf()),
            ..TesseractConfig::default()
        };
        let config_b = TesseractConfig {
            tessdata_path: Some(dir_b.path().to_path_buf()),
            ..config_a.clone()
        };

        process_image_with_cache(&image_bytes, &config_a, &cache, &api_pool, None)
            .expect("OCR against dir_a must succeed");
        process_image_with_cache(&image_bytes, &config_b, &cache, &api_pool, None)
            .expect("OCR against dir_b must succeed");

        let stats = cache.get_stats().unwrap();
        assert_eq!(
            stats.total_files, 2,
            "two different resolved tessdata directories must write two separate cache entries \
             (#1787), not share one"
        );
    }

    /// Negative control for the test above: it must not become so specific that two calls
    /// resolving to the SAME tessdata directory stop sharing a cache entry.
    #[test]
    fn process_image_with_cache_still_shares_entries_for_the_same_resolved_tessdata_directory() {
        let dir_a = tempdir().unwrap();
        if copy_working_eng_tessdata_into(dir_a.path()).is_none() {
            return; // no Tesseract/tessdata available in this environment
        }

        let cache_dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(cache_dir.path().to_path_buf())).unwrap();
        let api_pool = TesseractApiPool::new();
        let image_bytes = tiny_test_png_bytes();

        let config = TesseractConfig {
            output_format: "text".to_string(),
            enable_table_detection: false,
            use_cache: true,
            tessdata_path: Some(dir_a.path().to_path_buf()),
            ..TesseractConfig::default()
        };

        process_image_with_cache(&image_bytes, &config, &cache, &api_pool, None).expect("first OCR call must succeed");
        process_image_with_cache(&image_bytes, &config, &cache, &api_pool, None).expect("second OCR call must succeed");

        let stats = cache.get_stats().unwrap();
        assert_eq!(
            stats.total_files, 1,
            "two calls resolving to the same tessdata directory must share one cache entry, \
             not write a second"
        );
    }

    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    #[serial]
    async fn an_observed_read_is_identical_with_the_cache_cold_warm_and_off() {
        use crate::ocr::preprocessing::geometry_evidence::observe_with_word_inventory;

        let dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(dir.path().to_path_buf())).unwrap();
        let pool = TesseractApiPool::new();
        let image = include_bytes!("../../../tests/fixtures/ocr_dot_leader_2503/20.png");
        let read = async |use_cache: bool| {
            // An explicit policy binarizes and deskews, which is what records the evidence. ~keep
            let config = TesseractConfig {
                psm: crate::ocr::types::PSMMode::SingleBlock as u8,
                use_cache,
                preprocessing: Some(Default::default()),
                ..Default::default()
            };
            let (result, scale_only, inventory) = observe_with_word_inventory(async {
                process_image_with_cache(
                    image,
                    &config,
                    &cache,
                    &pool,
                    Some(crate::core::config::OutputFormat::Plain),
                )
                .unwrap()
            })
            .await;
            (
                result.content,
                scale_only,
                inventory.map(|inventory| (inventory.count, inventory.skipped)),
            )
        };
        let uncached = read(false).await;
        let cold = read(true).await;
        assert_eq!(cache.get_stats().unwrap().total_files, 1);
        let entry = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
        let written = filetime::FileTime::from_unix_time(filetime::FileTime::now().unix_seconds() - 60, 0);
        filetime::set_file_mtime(&entry, written).unwrap();
        let warm = read(true).await;
        let after = filetime::FileTime::from_last_modification_time(&std::fs::metadata(&entry).unwrap());
        assert_eq!(after, written, "the warm read comes from the cache");
        assert!(uncached.1, "an unrotated read is certified as scale-only");
        assert_eq!(cold, uncached);
        assert_eq!(warm, uncached);
    }

    #[test]
    #[serial]
    fn a_turned_page_only_read_does_not_take_an_upright_page_from_the_cache() {
        let dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(dir.path().to_path_buf())).unwrap();
        let pool = TesseractApiPool::new();
        let image = include_bytes!("../../../tests/fixtures/ocr_dot_leader_2503/20.png");
        let config = TesseractConfig {
            use_cache: true,
            ..Default::default()
        };
        let read = || process_image_with_cache(image, &config, &cache, &pool, None);
        read().expect("a plain read fills the cache");
        let turned_only = crate::ocr::processor::TURNED_PAGE_ONLY.sync_scope(true, read);
        assert_eq!(
            turned_only
                .map(|result| result.content)
                .map_err(|error| error.to_string()),
            Err(
                OcrError::ProcessingFailed("the page is upright, so it is not read a second time".to_string())
                    .to_string()
            )
        );
    }

    #[test]
    fn standalone_dot_leader_rows_keep_separate_cold_and_warm_cache_results() {
        let dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(dir.path().to_path_buf())).unwrap();
        let pool = TesseractApiPool::new();
        let image = include_bytes!("../../../tests/fixtures/ocr_dot_leader_2503/20.png");
        let config = TesseractConfig {
            psm: crate::ocr::types::PSMMode::SingleBlock as u8,
            use_cache: true,
            ..Default::default()
        };
        let extract = |policy| {
            process_image_with_cache_and_policy(
                image,
                &config,
                &cache,
                &pool,
                Some(crate::core::config::OutputFormat::Plain),
                policy,
            )
            .unwrap()
        };
        let default_cold = extract(ImageOcrPolicy::Default);
        let standalone_cold = extract(ImageOcrPolicy::StandaloneDotLeaderRows);
        let duplicate = "Signal timing .......... 64 389,542 143.92";
        let duplicate_in_document = |result: &OcrExtractionResult| {
            result
                .internal_document
                .as_ref()
                .unwrap()
                .elements
                .iter()
                .flat_map(|element| element.text.lines())
                .any(|line| line == duplicate)
        };
        assert!(duplicate_in_document(&default_cold));
        assert!(!duplicate_in_document(&standalone_cold));
        assert_eq!(cache.get_stats().unwrap().total_files, 2);
        let default_warm = extract(ImageOcrPolicy::Default);
        let standalone_warm = extract(ImageOcrPolicy::StandaloneDotLeaderRows);
        assert!(duplicate_in_document(&default_warm));
        assert!(!duplicate_in_document(&standalone_warm));
        assert_eq!(cache.get_stats().unwrap().total_files, 2);
    }

    #[test]
    fn a_symbol_dot_leader_row_is_claimed_only_under_the_standalone_leader_policy() {
        let dir = tempdir().unwrap();
        let cache = OcrCache::new(Some(dir.path().to_path_buf())).unwrap();
        let pool = TesseractApiPool::new();
        let image = include_bytes!("../../../tests/fixtures/ocr_dot_leader_2503/symbol-rows.png");
        let config = TesseractConfig {
            psm: crate::ocr::types::PSMMode::SingleBlock as u8,
            use_cache: false,
            ..Default::default()
        };
        let row_in_document = |policy| {
            let result = process_image_with_cache_and_policy(
                image,
                &config,
                &cache,
                &pool,
                Some(crate::core::config::OutputFormat::Plain),
                policy,
            )
            .unwrap();
            assert_eq!(result.tables.len(), 1, "the table holds the rows");
            result
                .internal_document
                .as_ref()
                .unwrap()
                .elements
                .iter()
                .flat_map(|element| element.text.lines())
                .any(|line| line == "Field lights .......... $640 2.7% -9")
        };
        assert!(
            row_in_document(ImageOcrPolicy::Default),
            "control: a default read leaves the symbol row beside the table"
        );
        assert!(
            !row_in_document(ImageOcrPolicy::StandaloneDotLeaderRows),
            "a standalone leader scan claims the symbol row for the table"
        );
    }

    #[test]
    fn test_preprocess_pix_produces_grayscale_with_valid_resolution() {
        let width = 32;
        let height = 32;
        let mut rgb_data = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let value = if (x + y) % 2 == 0 { 32 } else { 224 };
                rgb_data.extend_from_slice(&[value, value, value]);
            }
        }
        let mut pix = xberg_tesseract::Pix::from_raw_rgb(&rgb_data, width, height).unwrap();
        pix.set_resolution(300, 300).unwrap();

        let processed = preprocess_pix(pix, &preprocessing_config()).unwrap();

        assert_eq!(processed.width(), width as i32);
        assert_eq!(processed.height(), height as i32);
        assert_eq!(processed.depth(), 1);
        assert_eq!(processed.get_resolution().unwrap(), (300, 300));
    }

    fn preprocessing_fixture() -> (Vec<u8>, u32, u32) {
        const WIDTH: u32 = 640;
        const HEIGHT: u32 = 480;
        const CHANNELS: usize = 3;
        let mut rgb_data = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * CHANNELS);

        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let background = 176 + ((x * 48) / WIDTH) as u8;
                let skewed_line = (40..=390).step_by(50).any(|line_y| y.abs_diff(line_y + x / 16) <= 2);
                let noise = (x * 37 + y * 19).is_multiple_of(97);
                let value = if noise {
                    16
                } else if skewed_line && (20..620).contains(&x) {
                    72
                } else {
                    background
                };
                rgb_data.extend_from_slice(&[value, value, value]);
            }
        }

        (rgb_data, WIDTH, HEIGHT)
    }

    fn preprocessing_config() -> crate::types::ImagePreprocessingConfig {
        crate::types::ImagePreprocessingConfig {
            target_dpi: 300,
            auto_rotate: false,
            deskew: false,
            denoise: false,
            contrast_enhance: false,
            binarization_method: "otsu".to_string(),
            invert_colors: false,
            normalize_shaded_rows: false,
            skip_upscale: false,
        }
    }

    fn preprocess_fixture_with_config(config: &crate::types::ImagePreprocessingConfig) -> xberg_tesseract::Pix {
        let (rgb_data, width, height) = preprocessing_fixture();
        preprocess_rgb_with_config(rgb_data, width, height, config)
    }

    fn preprocess_rgb_with_config(
        rgb_data: Vec<u8>,
        width: u32,
        height: u32,
        config: &crate::types::ImagePreprocessingConfig,
    ) -> xberg_tesseract::Pix {
        let pix = xberg_tesseract::Pix::from_raw_rgb(&rgb_data, width, height).unwrap();
        preprocess_pix(pix, config).unwrap()
    }

    fn sampled_pixel_signature(pix: &xberg_tesseract::Pix) -> Vec<u32> {
        const SAMPLE_STEP: usize = 8;
        let mut signature = vec![pix.width() as u32, pix.height() as u32, pix.depth() as u32];
        for y in (0..pix.height()).step_by(SAMPLE_STEP) {
            for x in (0..pix.width()).step_by(SAMPLE_STEP) {
                let sample = pix.clip_rectangle(x, y, 1, 1).unwrap();
                let (mean, _) = sample.grayscale_stats(1, 1).unwrap();
                signature.push(mean.round() as u32);
            }
        }
        signature
    }

    fn binary_pixel_value(pix: &xberg_tesseract::Pix, x: i32, y: i32) -> u32 {
        let sample = pix.clip_rectangle(x, y, 1, 1).unwrap();
        let (mean, _) = sample.grayscale_stats(1, 1).unwrap();
        mean.round() as u32
    }

    #[test]
    fn should_change_preprocessed_pixels_when_deskew_is_enabled() {
        let disabled = preprocessing_config();
        let enabled = crate::types::ImagePreprocessingConfig {
            deskew: true,
            ..disabled.clone()
        };

        let disabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&disabled));
        let enabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&enabled));

        assert_ne!(
            enabled_signature, disabled_signature,
            "deskew must affect the OCR raster"
        );
    }

    #[test]
    fn should_change_preprocessed_pixels_when_denoise_is_enabled() {
        let disabled = preprocessing_config();
        let enabled = crate::types::ImagePreprocessingConfig {
            denoise: true,
            ..disabled.clone()
        };

        let disabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&disabled));
        let enabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&enabled));

        assert_ne!(
            enabled_signature, disabled_signature,
            "denoise must affect the OCR raster"
        );
    }

    #[test]
    fn should_change_preprocessed_pixels_when_contrast_enhance_is_enabled() {
        let disabled = crate::types::ImagePreprocessingConfig {
            binarization_method: "adaptive".to_string(),
            ..preprocessing_config()
        };
        let enabled = crate::types::ImagePreprocessingConfig {
            contrast_enhance: true,
            ..disabled.clone()
        };

        let disabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&disabled));
        let enabled_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&enabled));

        assert_ne!(
            enabled_signature, disabled_signature,
            "contrast enhancement must affect the OCR raster"
        );
    }

    #[test]
    fn should_change_preprocessed_pixels_when_binarization_method_changes() {
        let otsu = preprocessing_config();
        let adaptive = crate::types::ImagePreprocessingConfig {
            binarization_method: "adaptive".to_string(),
            ..otsu.clone()
        };

        let otsu_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&otsu));
        let adaptive_signature = sampled_pixel_signature(&preprocess_fixture_with_config(&adaptive));

        assert_ne!(
            adaptive_signature, otsu_signature,
            "binarization_method must select a distinct preprocessing operation"
        );
    }

    #[test]
    fn should_change_preprocessed_pixels_when_sauvola_is_selected() {
        const WIDTH: u32 = 256;
        const HEIGHT: u32 = 128;
        let mut rgb_data = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * RGB_CHANNEL_COUNT);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let background = 72 + ((x * 168) / WIDTH) as u8;
                let is_text = (20..=100).step_by(20).any(|line| y.abs_diff(line) <= 1) && (8..248).contains(&x);
                let value = if is_text {
                    background.saturating_sub(32)
                } else {
                    background
                };
                rgb_data.extend_from_slice(&[value, value, value]);
            }
        }
        let otsu = preprocessing_config();
        let sauvola = crate::types::ImagePreprocessingConfig {
            binarization_method: "sauvola".to_string(),
            ..otsu.clone()
        };

        let otsu_signature =
            sampled_pixel_signature(&preprocess_rgb_with_config(rgb_data.clone(), WIDTH, HEIGHT, &otsu));
        let sauvola_signature = sampled_pixel_signature(&preprocess_rgb_with_config(rgb_data, WIDTH, HEIGHT, &sauvola));

        assert_ne!(
            sauvola_signature, otsu_signature,
            "Sauvola must select a distinct operation"
        );
    }

    #[test]
    fn test_prepare_ocr_image_without_config_preserves_shadowed_rgb() {
        let rgb_data = vec![0, 1, 2, 3, 4, 5];

        let prepared = prepare_ocr_image(rgb_data.clone(), 2, 1, None, None, false, None, false);

        assert_eq!(prepared.data, rgb_data);
        assert_eq!(prepared.width, 2);
        assert_eq!(prepared.height, 1);
        assert_eq!(prepared.source_dpi, RAW_IMAGE_SOURCE_DPI);
        assert!(!prepared.apply_pix_preprocessing);
    }

    /// GH#1894: a page the PDF OCR route already knows is a whole-page scan must take the
    /// default preprocessing regardless of how dark the raster reads, rather than being judged
    /// by `should_apply_default_preprocessing`'s pixel-brightness heuristic. This all-black
    /// fixture fails that heuristic outright (mean luminance 0.0), so the only thing that can
    /// route it through preprocessing is `known_full_page_scan`.
    ///
    /// Negative control (flip `true` to `false` on the call below): fails with
    /// `assertion failed: prepared.apply_pix_preprocessing` — proving the pixel test alone
    /// would have rejected this fixture, which is exactly the GH#1894 defect.
    #[test]
    fn should_apply_default_preprocessing_for_a_known_scan_page_however_dark() {
        const SAMPLE_PIXEL_COUNT: usize = 16;
        let rgb_data = vec![0u8; SAMPLE_PIXEL_COUNT * RGB_CHANNEL_COUNT];
        assert!(
            !should_apply_default_preprocessing(&rgb_data, SAMPLE_PIXEL_COUNT as u32, 1),
            "fixture must fail the pixel-brightness heuristic on its own"
        );

        let prepared = prepare_ocr_image(rgb_data, SAMPLE_PIXEL_COUNT as u32, 1, None, None, false, None, true);

        assert!(
            prepared.apply_pix_preprocessing,
            "a known scan page must take default preprocessing even when the pixels read as dark"
        );
    }

    /// Control for the test above: the identical dark fixture with no scan-detection signal
    /// (`known_full_page_scan: false`, the value every non-PDF caller passes) must keep the
    /// pre-GH#1894 behaviour and skip preprocessing, so bare images handed to the standalone
    /// image extractor are unaffected by this fix.
    ///
    /// Negative control (flip `false` to `true` on the call below): fails with
    /// `assertion failed: !prepared.apply_pix_preprocessing` — proving this test actually
    /// distinguishes the two code paths rather than passing regardless of the flag.
    #[test]
    fn should_keep_pixel_test_for_a_dark_image_with_no_scan_signal() {
        const SAMPLE_PIXEL_COUNT: usize = 16;
        let rgb_data = vec![0u8; SAMPLE_PIXEL_COUNT * RGB_CHANNEL_COUNT];

        let prepared = prepare_ocr_image(rgb_data, SAMPLE_PIXEL_COUNT as u32, 1, None, None, false, None, false);

        assert!(
            !prepared.apply_pix_preprocessing,
            "a bare dark image with no scan signal must still be judged by pixel brightness"
        );
    }

    #[test]
    fn test_clean_white_rgb_selects_default_preprocessing() {
        const SAMPLE_PIXEL_COUNT: usize = 16;
        let rgb_data = vec![u8::MAX; SAMPLE_PIXEL_COUNT * RGB_CHANNEL_COUNT];

        assert!(should_apply_default_preprocessing(
            &rgb_data,
            SAMPLE_PIXEL_COUNT as u32,
            1
        ));
    }

    const CONTRAST_FIXTURE_WIDTH: u32 = 512;
    const CONTRAST_FIXTURE_HEIGHT: u32 = 128;
    const CONTRAST_FIXTURE_FILL_WIDTH: u32 = 80;
    const PALE_TEXT: [u8; RGB_CHANNEL_COUNT] = [200, 220, 245];
    const DARK_TEXT: [u8; RGB_CHANNEL_COUNT] = [30, 30, 30];
    const BRIGHT_BLUE_FILL: [u8; RGB_CHANNEL_COUNT] = [210, 220, 240];

    fn glyph_mask(x: u32, y: u32, offset: u32) -> bool {
        const TOP: u32 = 48;
        const HEIGHT: u32 = 24;
        const WIDTH: u32 = 20;
        const STROKE: u32 = 2;
        for left in [4 + offset, 30 + offset, 56 + offset] {
            let local_x = x.checked_sub(left);
            let local_y = y.checked_sub(TOP);
            if let (Some(local_x), Some(local_y)) = (local_x, local_y)
                && local_x < WIDTH
                && local_y < HEIGHT
                && (!(STROKE..WIDTH - STROKE).contains(&local_x)
                    || (HEIGHT / 2..HEIGHT / 2 + STROKE).contains(&local_y))
            {
                return true;
            }
        }
        false
    }

    fn contrast_fixture(text: [u8; RGB_CHANNEL_COUNT], fill: bool, offset: u32) -> (Vec<u8>, usize) {
        let mut rgb_data =
            Vec::with_capacity(CONTRAST_FIXTURE_WIDTH as usize * CONTRAST_FIXTURE_HEIGHT as usize * RGB_CHANNEL_COUNT);
        let mut glyph_pixels = 0usize;
        for y in 0..CONTRAST_FIXTURE_HEIGHT {
            for x in 0..CONTRAST_FIXTURE_WIDTH {
                let pixel = if glyph_mask(x, y, offset) {
                    glyph_pixels += 1;
                    text
                } else if fill && x < CONTRAST_FIXTURE_FILL_WIDTH {
                    BRIGHT_BLUE_FILL
                } else {
                    [u8::MAX; RGB_CHANNEL_COUNT]
                };
                rgb_data.extend_from_slice(&pixel);
            }
        }
        (rgb_data, glyph_pixels)
    }

    fn aggregate_foreground_contrast(rgb_data: &[u8]) -> f64 {
        let mut background_sum = 0.0;
        let mut background_count = 0usize;
        let mut foreground_sum = 0.0;
        let mut foreground_count = 0usize;
        for pixel in rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0 {
            let luminance = pixel.iter().map(|channel| f64::from(*channel)).sum::<f64>()
                / (RGB_CHANNEL_MAX * RGB_CHANNEL_COUNT as f64);
            if luminance >= CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD {
                background_sum += luminance;
                background_count += 1;
            } else {
                foreground_sum += luminance;
                foreground_count += 1;
            }
        }
        background_sum / background_count as f64 - foreground_sum / foreground_count as f64
    }

    #[test]
    fn should_preserve_pale_glyphs_without_implicit_otsu() {
        let (rgb_data, glyph_pixels) = contrast_fixture(PALE_TEXT, false, 0);
        assert_eq!(
            glyph_pixels, 384,
            "fixture must contain the intended nonempty glyph mask"
        );

        let prepared = prepare_ocr_image(
            rgb_data.clone(),
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT,
            None,
            None,
            false,
            Some(300.0),
            false,
        );

        assert!(!prepared.apply_pix_preprocessing);
        assert!(prepared.preprocessing.is_none());
        assert!(prepared.image_preprocessing.is_none());
        assert_eq!(
            prepared.data, rgb_data,
            "implicit preprocessing must preserve pale glyph pixels"
        );
    }

    #[test]
    fn should_apply_implicit_otsu_to_dark_glyphs_over_bright_fill_at_every_sample_phase() {
        for offset in 0..DEFAULT_PREPROCESSING_SAMPLE_STRIDE as u32 {
            let (rgb_data, glyph_pixels) = contrast_fixture(DARK_TEXT, true, offset);
            assert_eq!(glyph_pixels, 384, "offset {offset} changed the glyph population");
            assert!(
                aggregate_foreground_contrast(&rgb_data) < CLEAN_PAGE_MIN_FOREGROUND_CONTRAST,
                "fixture must fail the legacy aggregate-contrast gate at offset {offset}"
            );

            let prepared = prepare_ocr_image(
                rgb_data,
                CONTRAST_FIXTURE_WIDTH,
                CONTRAST_FIXTURE_HEIGHT,
                None,
                None,
                false,
                Some(300.0),
                false,
            );

            assert!(
                prepared.apply_pix_preprocessing,
                "dark glyphs were missed at offset {offset}"
            );
            assert_eq!(prepared.width, CONTRAST_FIXTURE_WIDTH);
            assert_eq!(prepared.height, CONTRAST_FIXTURE_HEIGHT);
            assert_eq!(
                prepared
                    .preprocessing
                    .as_ref()
                    .map(|config| config.binarization_method.as_str()),
                Some("otsu")
            );
        }
    }

    #[test]
    fn dark_mean_graphics_do_not_gain_the_legacy_narrow_glyph_exemption() {
        const SIDE: u32 = 512;
        for (left, top, width, height) in [(16, 100, 480, 80), (400, 16, 80, 480)] {
            let mut rgb_data = Vec::new();
            let mut panel_mask = Vec::new();
            for y in 0..SIDE {
                for x in 0..SIDE {
                    let panel = (left..left + width).contains(&x) && (top..top + height).contains(&y);
                    panel_mask.push(panel);
                    let pixel = if glyph_mask(x, y, 0) {
                        [156; 3]
                    } else if panel {
                        [0, 0, 225]
                    } else {
                        [255; 3]
                    };
                    rgb_data.extend_from_slice(&pixel);
                }
            }
            assert!(lower_mode_mask_has_text_structure(
                &panel_mask,
                SIDE as usize,
                SIDE as usize,
                (width * height) as usize
            ));
            assert!(!should_apply_default_preprocessing(&rgb_data, SIDE, SIDE));
        }
    }

    #[test]
    fn dark_mean_connected_grid_does_not_establish_dense_text() {
        const SIDE: u32 = 512;
        let mut rgb_data = Vec::new();
        let mut grid_mask = Vec::new();
        for y in 0..SIDE {
            for x in 0..SIDE {
                let grid =
                    (16..496).contains(&x) && (100..500).contains(&y) && ((x - 16) % 9 == 0 || (y - 100) % 9 == 0);
                grid_mask.push(grid);
                let pixel = if glyph_mask(x, y, 0) {
                    [156; 3]
                } else if grid {
                    [0, 0, 225]
                } else {
                    [255; 3]
                };
                rgb_data.extend_from_slice(&pixel);
            }
        }
        let grid_pixels = grid_mask.iter().filter(|&&pixel| pixel).count();
        assert_eq!(grid_pixels, 40770);
        assert!(lower_mode_mask_has_text_structure(
            &grid_mask,
            SIDE as usize,
            SIDE as usize,
            grid_pixels
        ));
        assert!(!should_apply_default_preprocessing(&rgb_data, SIDE, SIDE));
    }

    #[test]
    fn dark_mean_few_glyphs_beside_a_gray_graphic_do_not_justify_preprocessing() {
        let (mut rgb_data, glyphs) = contrast_fixture(DARK_TEXT, true, 0);
        assert_eq!(glyphs, 384);
        for (index, pixel) in rgb_data.as_chunks_mut::<RGB_CHANNEL_COUNT>().0.iter_mut().enumerate() {
            if index % (CONTRAST_FIXTURE_WIDTH as usize) < 90 && *pixel != DARK_TEXT {
                *pixel = [105; 3];
            }
        }
        assert!(aggregate_foreground_contrast(&rgb_data) >= CLEAN_PAGE_MIN_FOREGROUND_CONTRAST);
        assert!(!should_apply_default_preprocessing(
            &rgb_data,
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT
        ));
    }

    #[test]
    fn should_reject_scattered_speckles_with_the_same_dark_pixel_count_as_glyphs() {
        let (mut rgb_data, glyph_pixels) = contrast_fixture(BRIGHT_BLUE_FILL, true, 0);
        let mut speckles = 0usize;
        'rows: for y in (0..CONTRAST_FIXTURE_HEIGHT).step_by(2) {
            for x in (0..CONTRAST_FIXTURE_WIDTH).step_by(DEFAULT_PREPROCESSING_SAMPLE_STRIDE) {
                let pixel_index = (y as usize * CONTRAST_FIXTURE_WIDTH as usize + x as usize) * RGB_CHANNEL_COUNT;
                rgb_data[pixel_index..pixel_index + RGB_CHANNEL_COUNT].copy_from_slice(&DARK_TEXT);
                speckles += 1;
                if speckles == glyph_pixels {
                    break 'rows;
                }
            }
        }
        assert_eq!(
            speckles, glyph_pixels,
            "control must have the same dark-pixel population"
        );

        let prepared = prepare_ocr_image(
            rgb_data.clone(),
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT,
            None,
            None,
            false,
            Some(300.0),
            false,
        );
        assert!(
            !prepared.apply_pix_preprocessing,
            "isolated speckles are not text structure"
        );
        assert_eq!(prepared.data, rgb_data);
    }

    #[test]
    fn should_reject_a_contiguous_blob_with_the_same_dark_pixel_count_as_glyphs() {
        const BLOB_WIDTH: u32 = 16;
        const BLOB_HEIGHT: u32 = 24;
        let (mut rgb_data, glyph_pixels) = contrast_fixture(BRIGHT_BLUE_FILL, true, 0);
        assert_eq!(BLOB_WIDTH as usize * BLOB_HEIGHT as usize, glyph_pixels);

        for y in 48..48 + BLOB_HEIGHT {
            for x in 4..4 + BLOB_WIDTH {
                let pixel_index = (y as usize * CONTRAST_FIXTURE_WIDTH as usize + x as usize) * RGB_CHANNEL_COUNT;
                rgb_data[pixel_index..pixel_index + RGB_CHANNEL_COUNT].copy_from_slice(&DARK_TEXT);
            }
        }

        let prepared = prepare_ocr_image(
            rgb_data.clone(),
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT,
            None,
            None,
            false,
            Some(300.0),
            false,
        );
        assert!(!prepared.apply_pix_preprocessing, "a solid blob is not text structure");
        assert_eq!(prepared.data, rgb_data);
    }

    #[test]
    fn should_preserve_three_narrow_solid_glyphs_with_the_same_dark_pixel_count() {
        const GLYPH_WIDTH: u32 = 4;
        const GLYPH_HEIGHT: u32 = 32;
        let (mut rgb_data, glyph_pixels) = contrast_fixture(BRIGHT_BLUE_FILL, true, 0);
        assert_eq!(3 * GLYPH_WIDTH as usize * GLYPH_HEIGHT as usize, glyph_pixels);

        for left in [4, 12, 20] {
            for y in 44..44 + GLYPH_HEIGHT {
                for x in left..left + GLYPH_WIDTH {
                    let pixel_index = (y as usize * CONTRAST_FIXTURE_WIDTH as usize + x as usize) * RGB_CHANNEL_COUNT;
                    rgb_data[pixel_index..pixel_index + RGB_CHANNEL_COUNT].copy_from_slice(&DARK_TEXT);
                }
            }
        }

        let prepared = prepare_ocr_image(
            rgb_data,
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT,
            None,
            None,
            false,
            Some(300.0),
            false,
        );
        assert!(
            prepared.apply_pix_preprocessing,
            "narrow solid glyphs remain text structure"
        );
    }

    #[test]
    fn should_reject_a_small_defect_among_equal_count_scattered_speckles() {
        const DEFECT_PIXELS: usize = 4;
        let (mut rgb_data, glyph_pixels) = contrast_fixture(BRIGHT_BLUE_FILL, true, 0);
        for y in 0..2 {
            for x in 0..2 {
                let pixel_index = (y * CONTRAST_FIXTURE_WIDTH as usize + x) * RGB_CHANNEL_COUNT;
                rgb_data[pixel_index..pixel_index + RGB_CHANNEL_COUNT].copy_from_slice(&DARK_TEXT);
            }
        }

        let mut speckles = 0usize;
        'rows: for y in (4..CONTRAST_FIXTURE_HEIGHT).step_by(2) {
            for x in (4..CONTRAST_FIXTURE_WIDTH).step_by(DEFAULT_PREPROCESSING_SAMPLE_STRIDE) {
                let pixel_index = (y as usize * CONTRAST_FIXTURE_WIDTH as usize + x as usize) * RGB_CHANNEL_COUNT;
                rgb_data[pixel_index..pixel_index + RGB_CHANNEL_COUNT].copy_from_slice(&DARK_TEXT);
                speckles += 1;
                if speckles + DEFECT_PIXELS == glyph_pixels {
                    break 'rows;
                }
            }
        }
        assert_eq!(speckles + DEFECT_PIXELS, glyph_pixels);

        let prepared = prepare_ocr_image(
            rgb_data.clone(),
            CONTRAST_FIXTURE_WIDTH,
            CONTRAST_FIXTURE_HEIGHT,
            None,
            None,
            false,
            Some(300.0),
            false,
        );
        assert!(
            !prepared.apply_pix_preprocessing,
            "a small connected defect does not make scattered noise text-like"
        );
        assert_eq!(prepared.data, rgb_data);
    }

    #[test]
    fn should_reject_malformed_or_overflowing_rgb_dimensions() {
        assert!(!should_apply_default_preprocessing(&[u8::MAX; 3], 2, 2));
        assert!(!should_apply_default_preprocessing(&[], u32::MAX, u32::MAX));
    }

    #[test]
    fn should_select_default_preprocessing_for_black_text_on_white_page() {
        const WIDTH: u32 = 80;
        const HEIGHT: u32 = 20;
        const FOREGROUND_WIDTH: u32 = 4;
        let mut rgb_data = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * RGB_CHANNEL_COUNT);
        for _y in 0..HEIGHT {
            for x in 0..WIDTH {
                let pixel = if x < FOREGROUND_WIDTH {
                    [0; RGB_CHANNEL_COUNT]
                } else {
                    [u8::MAX; RGB_CHANNEL_COUNT]
                };
                rgb_data.extend_from_slice(&pixel);
            }
        }

        assert!(should_apply_default_preprocessing(&rgb_data, WIDTH, HEIGHT));
    }

    #[test]
    fn test_prepare_ocr_image_without_config_preprocesses_clean_white_rgb() {
        const WIDTH: u32 = 4;
        const HEIGHT: u32 = 4;
        let rgb_data = vec![u8::MAX; WIDTH as usize * HEIGHT as usize * RGB_CHANNEL_COUNT];

        let prepared = prepare_ocr_image(rgb_data, WIDTH, HEIGHT, None, None, false, None, false);

        assert!(prepared.apply_pix_preprocessing);
        let preprocessing = prepared
            .preprocessing
            .expect("implicit preprocessing must retain its effective configuration");
        assert!(preprocessing.deskew);
        assert_eq!(preprocessing.binarization_method, "otsu");
    }

    const REPEATED_LINE_COUNT: usize = 10;
    const REPEATED_LINE_WIDTH: u32 = 400;
    const REPEATED_LINE_PITCH: u32 = 132;
    const REPEATED_LINE_SOURCE_DPI: u32 = 150;

    fn repeated_line_raster(count: usize, staggered: bool) -> Option<image::RgbImage> {
        let source = crate::utils::read_test_fixture("images/test_hello_world.png")?;
        let source = image::load_from_memory(&source)
            .expect("corpus PNG must decode")
            .to_rgb8();
        assert_eq!(source.dimensions(), (800, 200));
        // Preserve the source glyph pixels and leave 37 white pixels for the stagger. ~keep
        let line = image::imageops::crop_imm(&source, 219, 36, REPEATED_LINE_WIDTH, REPEATED_LINE_PITCH);
        let height = REPEATED_LINE_PITCH * u32::try_from(count).expect("small test raster");
        let mut raster = image::RgbImage::from_pixel(REPEATED_LINE_WIDTH, height, image::Rgb([255; 3]));
        for index in 0..count {
            let x = if staggered && index % 2 != 0 { 37 } else { 0 };
            let y = i64::try_from(index).expect("small test raster") * i64::from(REPEATED_LINE_PITCH);
            image::imageops::replace(&mut raster, &line.to_image(), x, y);
        }
        Some(raster)
    }

    async fn extract_repeated_line_raster(
        raster: &image::RgbImage,
        output_format: crate::core::config::OutputFormat,
        tesseract_config: Option<crate::types::TesseractConfig>,
    ) -> crate::types::ExtractedDocument {
        use crate::core::config::ocr::SOURCE_DPI_BACKEND_OPTION;
        use crate::core::config::{ExtractInput, ExtractionConfig, OcrConfig, PageConfig};
        use image::ImageEncoder;

        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(
                raster.as_raw(),
                raster.width(),
                raster.height(),
                image::ExtendedColorType::Rgb8,
            )
            .expect("encode the test raster");
        let config = ExtractionConfig {
            output_format,
            use_cache: false,
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                backend_options: Some(serde_json::json!({ (SOURCE_DPI_BACKEND_OPTION): REPEATED_LINE_SOURCE_DPI })),
                tesseract_config,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut batch = crate::extract(ExtractInput::from_bytes(bytes, "image/png", None), &config)
            .await
            .expect("real Tesseract extraction");
        assert_eq!(batch.results.len(), 1);
        batch.results.remove(0)
    }

    fn assert_repeated_line_text(doc: &crate::types::ExtractedDocument, expected_count: usize, psm: &str) {
        let pages = doc.pages.as_deref().expect("one image page");
        assert_eq!(pages.len(), 1);
        assert_eq!(
            doc.metadata.additional.get("psm").and_then(serde_json::Value::as_str),
            Some(psm)
        );
        for text in [&doc.content, &pages[0].content] {
            let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
            assert_eq!(
                lines,
                vec!["Hello World"; expected_count],
                "every source line must retain all letters"
            );
        }
    }

    async fn assert_implicit_aligned_lines(output_format: crate::core::config::OutputFormat) {
        let Some(raster) = repeated_line_raster(REPEATED_LINE_COUNT, false) else {
            return;
        };
        let result = extract_repeated_line_raster(&raster, output_format, None).await;
        assert_repeated_line_text(&result, REPEATED_LINE_COUNT, "11");
        assert!(result.metadata.image_preprocessing.is_some());
    }

    #[tokio::test]
    async fn implicit_plain_ocr_retains_every_aligned_repeated_line() {
        assert_implicit_aligned_lines(crate::core::config::OutputFormat::Plain).await;
    }

    #[tokio::test]
    async fn implicit_markdown_ocr_retains_every_aligned_repeated_line() {
        assert_implicit_aligned_lines(crate::core::config::OutputFormat::Markdown).await;
    }

    #[test]
    fn dense_dark_glyphs_on_a_light_page_select_default_preprocessing() {
        let Some(raster) = repeated_line_raster(REPEATED_LINE_COUNT, false) else {
            return;
        };
        assert!(
            should_apply_default_preprocessing(raster.as_raw(), raster.width(), raster.height()),
            "the dark text components qualify despite their contribution to the page mean"
        );
    }

    /// The tint of the #3337 scans and of the #2432 reporter picture: 88% of the channel range, so
    /// the historical fixed near-white split (90%) reads the whole page as ink.
    const TINTED_PAPER: [u8; 3] = [214, 224, 238];
    /// Ink of the same scans.
    const TINTED_INK: [u8; 3] = [40, 52, 70];

    /// One hollow digit-shaped block, `block` pixels tall, its top left corner at `(left, top)`.
    fn draw_digit_block(raster: &mut image::RgbImage, left: u32, top: u32, block: u32, ink: [u8; 3]) {
        let stroke = (block / 10).max(1);
        for y in top..top + block {
            for x in left..left + (block * 6 / 10).max(stroke * 2) {
                let open = (top + stroke..top + block - stroke).contains(&y)
                    && (left + stroke..left + block * 6 / 10 - stroke).contains(&x);
                if !open {
                    raster.put_pixel(x, y, image::Rgb(ink));
                }
            }
        }
    }

    /// A six-column table of small glyph blocks on `paper`: the shape that loses its numbers when
    /// a low-ppi tinted raster skips the 300 DPI resample (#3337).
    fn low_ppi_table_raster(glyph_height: u32, rows: u32, paper: [u8; 3], ink: [u8; 3]) -> image::RgbImage {
        let column_pitch = glyph_height * 4;
        let row_pitch = glyph_height * 2;
        let width = glyph_height * 3 + 5 * column_pitch + glyph_height * 4;
        let height = glyph_height * 6 + rows.saturating_sub(1) * row_pitch;
        let mut raster = image::RgbImage::from_pixel(width, height, image::Rgb(paper));
        for row in 0..rows {
            for column in 0..6 {
                let left = glyph_height * 3 + column * column_pitch;
                let top = glyph_height * 3 + row * row_pitch;
                let digit_pitch = glyph_height * 6 / 10 + glyph_height / 2;
                for digit in 0..3 {
                    draw_digit_block(&mut raster, left + digit * digit_pitch, top, glyph_height, ink);
                }
            }
        }
        raster
    }

    /// Share of the pixels the historical fixed near-white split counts as paper.
    fn near_white_share(raster: &image::RgbImage) -> f64 {
        let light = raster
            .as_raw()
            .as_chunks::<RGB_CHANNEL_COUNT>()
            .0
            .iter()
            .filter(|pixel| {
                pixel.iter().map(|&channel| u16::from(channel)).sum::<u16>() >= CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD
            })
            .count();
        light as f64 / (raster.width() as usize * raster.height() as usize) as f64
    }

    /// #3337: a 100 DPI tinted scan is a page, so it must take the preprocessing that carries the
    /// 300 DPI resample. Before the paper level was measured from the raster this returned false:
    /// the tint covers 98% of the pixels and every one of them sits below the fixed near-white cut.
    #[test]
    fn tinted_100_dpi_table_takes_the_default_preprocessing_and_resamples() {
        let raster = low_ppi_table_raster(9, 12, TINTED_PAPER, TINTED_INK);
        assert!(
            near_white_share(&raster) < CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD,
            "the fixture must carry a tint the fixed near-white split rejects"
        );

        let prepared = prepare_ocr_image(
            raster.as_raw().clone(),
            raster.width(),
            raster.height(),
            None,
            None,
            false,
            Some(100.0),
            false,
        );

        assert!(prepared.apply_pix_preprocessing, "a tinted page is still a page");
        let metadata = prepared.image_preprocessing.expect("the page must be DPI-normalized");
        assert!(
            !metadata.skipped_resize,
            "100 DPI must be resampled to the 300 DPI target"
        );
        assert!((metadata.scale_factor - 3.0).abs() < 0.01, "{}", metadata.scale_factor);
        assert_eq!(prepared.source_dpi, 300);
    }

    /// The same page with no resolution metadata: the glyph height decides, as for a white page.
    #[test]
    fn tinted_table_of_unknown_resolution_is_resampled_by_its_glyph_height() {
        let raster = low_ppi_table_raster(9, 12, TINTED_PAPER, TINTED_INK);

        let prepared = prepare_ocr_image(
            raster.as_raw().clone(),
            raster.width(),
            raster.height(),
            None,
            None,
            false,
            None,
            false,
        );

        assert!(prepared.apply_pix_preprocessing);
        let metadata = prepared.image_preprocessing.expect("the page must be DPI-normalized");
        assert!(
            metadata.scale_factor > 3.5,
            "9 px glyphs must grow towards the 36 px target, got {}",
            metadata.scale_factor
        );
    }

    /// A 300 DPI tinted table already carries enough pixels for its glyphs and is not resampled.
    #[test]
    fn tinted_300_dpi_table_is_not_resampled() {
        let raster = low_ppi_table_raster(27, 12, TINTED_PAPER, TINTED_INK);

        let prepared = prepare_ocr_image(
            raster.as_raw().clone(),
            raster.width(),
            raster.height(),
            None,
            None,
            false,
            Some(300.0),
            false,
        );

        assert!(prepared.apply_pix_preprocessing);
        let metadata = prepared.image_preprocessing.expect("the page is measured, not resized");
        assert!(metadata.skipped_resize);
        assert_eq!(prepared.source_dpi, 300);
    }

    /// A plain low-ppi raster whose glyphs are already larger than the target gains nothing from a
    /// resample; the tint criterion must not turn into "always upscale".
    #[test]
    fn plain_low_ppi_raster_with_legible_glyphs_is_not_resampled() {
        let raster = low_ppi_table_raster(40, 12, [255; 3], [0; 3]);

        let prepared = prepare_ocr_image(
            raster.as_raw().clone(),
            raster.width(),
            raster.height(),
            None,
            None,
            false,
            None,
            false,
        );

        assert!(prepared.apply_pix_preprocessing);
        let metadata = prepared.image_preprocessing.expect("the page is measured, not resized");
        assert!(metadata.skipped_resize);
        assert!((metadata.scale_factor - 1.0).abs() < 1e-9);
    }

    /// A tinted page of coloured graphics is not a table page; the existing ink-colour guard keeps
    /// its raw pixels.
    #[test]
    fn dense_coloured_graphic_on_tinted_paper_keeps_raw_pixels() {
        let mut raster = ring_grid_page(RING_GRID_SIDE / RING_GRID_PITCH, |_| COLOURED_INK, COLOURED_INK);
        for pixel in raster.as_chunks_mut::<RGB_CHANNEL_COUNT>().0 {
            if pixel.iter().all(|&channel| channel == u8::MAX) {
                *pixel = TINTED_PAPER;
            }
        }
        let side = RING_GRID_SIDE as u32;

        assert!(
            !should_apply_default_preprocessing(&raster, side, side),
            "a tint must not turn a coloured graphic into a page"
        );
    }

    /// A page-sized tinted raster with a single row of six three-digit values: ink covers 0.05% of
    /// the page, like a heading-only page or a half-filled form. The synthetic table above inks
    /// 8.5%, the real #3337 PNG 0.77%.
    fn sparse_tinted_page_raster() -> image::RgbImage {
        let mut raster = image::RgbImage::from_pixel(827, 1169, image::Rgb(TINTED_PAPER));
        for column in 0..6 {
            let left = 27 + column * 60;
            for digit in 0..3 {
                draw_digit_block(&mut raster, left + digit * 12, 60, 9, TINTED_INK);
            }
        }
        raster
    }

    /// The sparse arm gates on the ink count, not on the Otsu lower mode's share of the page: the
    /// share belonged to the lower mode's population, and a heading-only tinted page has nowhere
    /// near it while still being a page of text.
    #[test]
    fn sparse_tinted_heading_takes_the_default_preprocessing() {
        let raster = sparse_tinted_page_raster();
        let pixel_count = raster.width() as usize * raster.height() as usize;
        assert!(foreground_share(raster.as_raw()) < 0.001, "the fixture must be sparse");

        let split = paper_split(raster.as_raw());
        let histogram = ink_histogram(raster.as_raw(), split);
        let foreground_pixels: usize = histogram.iter().sum();
        let Some((ink_split_level, ink_pixels)) = ink_split(
            &histogram,
            foreground_pixels,
            pixel_count,
            false,
            (split / RGB_CHANNEL_COUNT as u16) as u8,
        ) else {
            panic!("a sparse tinted page must still have an ink split");
        };
        assert_eq!(
            ink_split_level,
            (split / RGB_CHANNEL_COUNT as u16) as u8,
            "the substitute split is the paper edge"
        );
        assert!(ink_pixels >= CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD);

        let prepared = prepare_ocr_image(
            raster.as_raw().clone(),
            raster.width(),
            raster.height(),
            None,
            None,
            false,
            Some(100.0),
            false,
        );
        assert!(prepared.apply_pix_preprocessing);
        assert!(
            !prepared.image_preprocessing.expect("resampled").skipped_resize,
            "a sparse 100 DPI tinted page must still be resampled"
        );
    }

    /// [`ink_split`] prefers the Otsu lower mode while it holds a page share, falls back to the
    /// whole sparse foreground when it misses that share, and needs a minimal ink count in both.
    #[test]
    fn ink_split_prefers_a_significant_lower_mode_and_falls_back_to_sparse_ink() {
        let mut with_share = [0usize; 256];
        with_share[30] = 2_000;
        with_share[120] = 40_000;
        assert_eq!(
            ink_split(&with_share, 42_000, 100_000, false, 220),
            Some((30, 2_000)),
            "ink at 2% of the page is the lower mode"
        );

        let mut below_share = [0usize; 256];
        below_share[30] = 400;
        below_share[120] = 4_000;
        assert_eq!(
            ink_split(&below_share, 4_400, 100_000, false, 220),
            Some((220, 4_400)),
            "0.4% of the page misses the lower-mode share but is sparse ink"
        );

        let mut too_few = [0usize; 256];
        too_few[30] = CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD - 1;
        assert_eq!(ink_split(&too_few, 7, 100_000, false, 220), None);

        assert_eq!(
            ink_split(&below_share, 4_400, 100_000, true, 220),
            None,
            "a bright mean keeps the lower mode, which here has no share"
        );
    }

    /// A foreground histogram and foreground population for `rgb` under `split`, as the decision
    /// builds them.
    fn ink_histogram(rgb: &[u8], split: u16) -> [usize; 256] {
        let mut histogram = [0usize; 256];
        for pixel in rgb.as_chunks::<RGB_CHANNEL_COUNT>().0 {
            let channel_sum = pixel.iter().map(|&channel| u16::from(channel)).sum::<u16>();
            if channel_sum < split {
                histogram[usize::from(((channel_sum + 1) / RGB_CHANNEL_COUNT as u16) as u8)] += 1;
            }
        }
        histogram
    }

    /// [`CLEAN_PAGE_MIN_PAPER_LUMINANCE`] is 0.80 of the channel range: level 204. A page photographed
    /// in shade at 77% is not paper and keeps its raw pixels.
    #[test]
    fn paper_below_the_eighty_percent_floor_is_not_a_page() {
        let raster = low_ppi_table_raster(9, 12, [196; 3], [0; 3]);
        let pixel_count = raster.width() as usize * raster.height() as usize;

        assert_eq!(paper_channel_sum_floor(raster.as_raw(), pixel_count), None);
        assert!(!should_apply_default_preprocessing(
            raster.as_raw(),
            raster.width(),
            raster.height()
        ));
    }

    /// The same shape at 210 (82%) is paper: tinted paper is not a shaded photograph.
    #[test]
    fn paper_above_the_eighty_percent_floor_is_a_page() {
        let raster = low_ppi_table_raster(9, 12, [210; 3], [0; 3]);
        let pixel_count = raster.width() as usize * raster.height() as usize;

        assert_eq!(paper_channel_sum_floor(raster.as_raw(), pixel_count), Some(198 * 3));
        assert!(should_apply_default_preprocessing(
            raster.as_raw(),
            raster.width(),
            raster.height()
        ));
    }

    /// The boundary itself: 204 is paper, 203 is not.
    #[test]
    fn the_paper_floor_sits_at_eighty_percent_of_the_channel_range() {
        for (level, expected) in [(204u8, Some(192 * 3)), (203, None)] {
            let raster = low_ppi_table_raster(9, 12, [level; 3], [0; 3]);
            let pixel_count = raster.width() as usize * raster.height() as usize;
            assert_eq!(
                paper_channel_sum_floor(raster.as_raw(), pixel_count),
                expected,
                "paper level {level}"
            );
        }
    }

    /// A ±25 gradient around 215 is not one paper level: the lightest bulk sets the split at the
    /// gradient's top, and too few pixels remain behind it, so the page keeps raw pixels even
    /// though its brightest pixels sit above the floor.
    #[test]
    fn a_gradient_paper_above_the_floor_is_rejected_by_the_paper_share() {
        const WIDTH: u32 = 240;
        const HEIGHT: u32 = 160;
        let mut raster = image::RgbImage::from_pixel(WIDTH, HEIGHT, image::Rgb([215; 3]));
        for (index, pixel) in raster.pixels_mut().enumerate() {
            let x = index as u32 % WIDTH;
            let level = 190 + x * 50 / (WIDTH - 1);
            *pixel = image::Rgb([level as u8; 3]);
        }
        for column in 0..6 {
            let left = 20 + column * 35;
            for digit in 0..3 {
                draw_digit_block(&mut raster, left + digit * 10, 40, 9, [0; 3]);
            }
        }
        let pixel_count = (WIDTH * HEIGHT) as usize;

        // The lightest 15% of the gradient sits at 232, so the split is (232 - 12) * 3. ~keep
        assert_eq!(paper_channel_sum_floor(raster.as_raw(), pixel_count), Some(220 * 3));
        assert!(
            !should_apply_default_preprocessing(raster.as_raw(), WIDTH, HEIGHT),
            "a graded paper is not the uniform paper a page has"
        );
    }

    const RING_GRID_SIDE: usize = 400;
    const RING_GRID_PITCH: usize = 40;
    const RING_OUTER: usize = 20;
    const RING_HOLE: std::ops::Range<usize> = 3..17;

    /// Paints one closed ring with a one-pixel outline: an open glyph-like shape on a light page. ~keep
    fn draw_ring(data: &mut [u8], stride: usize, origin: (usize, usize), ink: [u8; 3], outline: [u8; 3]) {
        for dy in 0..=RING_OUTER + 1 {
            for dx in 0..=RING_OUTER + 1 {
                let on_outline = dx == 0 || dy == 0 || dx == RING_OUTER + 1 || dy == RING_OUTER + 1;
                let (ring_x, ring_y) = (dx.wrapping_sub(1), dy.wrapping_sub(1));
                let in_hole = RING_HOLE.contains(&ring_x) && RING_HOLE.contains(&ring_y);
                let color = match (on_outline, in_hole) {
                    (true, _) => outline,
                    (false, true) => continue,
                    (false, false) => ink,
                };
                let offset = ((origin.1 + dy) * stride + origin.0 + dx) * RGB_CHANNEL_COUNT;
                data[offset..offset + RGB_CHANNEL_COUNT].copy_from_slice(&color);
            }
        }
    }

    /// A square page with `rings_per_side` squared rings; ring `index` is painted with `ink_of(index)`. ~keep
    fn ring_grid_page(rings_per_side: usize, ink_of: impl Fn(usize) -> [u8; 3], outline: [u8; 3]) -> Vec<u8> {
        let mut data = vec![255u8; RING_GRID_SIDE * RING_GRID_SIDE * RGB_CHANNEL_COUNT];
        for index in 0..rings_per_side * rings_per_side {
            let origin = (
                (index % rings_per_side) * RING_GRID_PITCH + 8,
                (index / rings_per_side) * RING_GRID_PITCH + 8,
            );
            draw_ring(&mut data, RING_GRID_SIDE, origin, ink_of(index), outline);
        }
        data
    }

    fn ring_grid_raster(ink: [u8; 3], outline: [u8; 3]) -> Vec<u8> {
        ring_grid_page(RING_GRID_SIDE / RING_GRID_PITCH, |_| ink, outline)
    }

    fn mean_luminance(rgb: &[u8]) -> f64 {
        rgb.iter().map(|&channel| f64::from(channel)).sum::<f64>() / (rgb.len() as f64 * RGB_CHANNEL_MAX)
    }

    #[test]
    fn dense_neutral_ink_with_a_dark_mean_selects_default_preprocessing() {
        let neutral = ring_grid_raster([0; 3], [128; 3]);
        let side = RING_GRID_SIDE as u32;
        assert!(
            mean_luminance(&neutral) < CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD,
            "the rings must lower the mean"
        );
        assert!(should_apply_default_preprocessing(&neutral, side, side));
    }

    #[test]
    fn dense_coloured_graphic_with_a_dark_mean_keeps_raw_pixels() {
        let coloured = ring_grid_raster([0, 0, 160], [96, 96, 208]);
        let side = RING_GRID_SIDE as u32;
        assert!(
            mean_luminance(&coloured) < CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD,
            "the rings must lower the mean"
        );
        assert!(!should_apply_default_preprocessing(&coloured, side, side));
    }

    #[test]
    fn dense_coloured_graphic_with_a_dark_mean_reaches_ocr_unprocessed() {
        let coloured = ring_grid_raster([0, 0, 160], [96, 96, 208]);
        let side = RING_GRID_SIDE as u32;

        let prepared = prepare_ocr_image(coloured.clone(), side, side, None, None, false, None, false);

        assert!(
            !prepared.apply_pix_preprocessing,
            "the coloured graphic must keep its raw pixels"
        );
        assert_eq!(prepared.data, coloured);
    }

    #[test]
    fn dense_neutral_ink_with_a_dark_mean_reaches_ocr_preprocessed() {
        let neutral = ring_grid_raster([0; 3], [128; 3]);
        let side = RING_GRID_SIDE as u32;

        let prepared = prepare_ocr_image(neutral, side, side, None, None, false, None, false);

        assert!(
            prepared.apply_pix_preprocessing,
            "dense neutral ink must take the default preprocessing"
        );
    }

    const COLOURED_INK: [u8; 3] = [0, 0, 160];
    const GRID_OUTLINE: [u8; 3] = [128; 3];

    fn assert_dark_mean(rgb: &[u8]) {
        assert!(
            mean_luminance(rgb) < CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD,
            "the rings must lower the mean"
        );
    }

    #[test]
    fn ink_up_to_the_neutral_spread_is_preprocessed_and_one_step_beyond_keeps_raw_pixels() {
        let side = RING_GRID_SIDE as u32;
        assert_eq!(
            INK_NEUTRAL_CHANNEL_SPREAD, 40,
            "the boundary below is written for a spread of 40"
        );
        for spread in [0, 8, 9, 20, 40] {
            let ink = ring_grid_raster([0, 0, spread], GRID_OUTLINE);
            assert_dark_mean(&ink);
            assert!(
                should_apply_default_preprocessing(&ink, side, side),
                "ink at spread {spread} is neutral and must be preprocessed"
            );
        }
        for spread in [41, 60] {
            let ink = ring_grid_raster([0, 0, spread], GRID_OUTLINE);
            assert_dark_mean(&ink);
            assert!(
                !should_apply_default_preprocessing(&ink, side, side),
                "ink at spread {spread} is coloured and must keep its raw pixels"
            );
        }
    }

    /// Rings in a 10 by 10 grid; the first `coloured_rings` are coloured ink and the rest are neutral. ~keep
    fn grid_with_coloured_rings(coloured_rings: usize) -> Vec<u8> {
        let ink_of = |index: usize| if index < coloured_rings { COLOURED_INK } else { [0; 3] };
        ring_grid_page(RING_GRID_SIDE / RING_GRID_PITCH, ink_of, GRID_OUTLINE)
    }

    #[test]
    fn ink_that_is_exactly_half_coloured_is_preprocessed_and_one_ring_more_keeps_raw_pixels() {
        let side = RING_GRID_SIDE as u32;
        let rings = (RING_GRID_SIDE / RING_GRID_PITCH).pow(2);
        let half = grid_with_coloured_rings(rings / 2);
        let more_than_half = grid_with_coloured_rings(rings / 2 + 1);
        assert_dark_mean(&half);
        assert!(should_apply_default_preprocessing(&half, side, side));
        assert!(!should_apply_default_preprocessing(&more_than_half, side, side));
    }

    const PANEL_PAGE_WIDTH: usize = 600;
    const PANEL_PAGE_HEIGHT: usize = 400;

    /// 80 rings on the left, 23 040 ink pixels in `ring_ink`, and on the right a solid panel of the same
    /// pixel count in `panel`. Foreground is split exactly in half between rings and panel. ~keep
    fn rings_beside_panel(ring_ink: [u8; 3], panel: [u8; 3]) -> Vec<u8> {
        let mut data = vec![255u8; PANEL_PAGE_WIDTH * PANEL_PAGE_HEIGHT * RGB_CHANNEL_COUNT];
        for index in 0..80 {
            let origin = ((index % 10) * RING_GRID_PITCH + 8, (index / 10) * RING_GRID_PITCH + 8);
            draw_ring(&mut data, PANEL_PAGE_WIDTH, origin, ring_ink, ring_ink);
        }
        for y in 20..164 {
            for x in 420..580 {
                let offset = (y * PANEL_PAGE_WIDTH + x) * RGB_CHANNEL_COUNT;
                data[offset..offset + RGB_CHANNEL_COUNT].copy_from_slice(&panel);
            }
        }
        data
    }

    #[test]
    fn coloured_graphic_beside_an_equal_neutral_panel_keeps_raw_pixels() {
        let (width, height) = (PANEL_PAGE_WIDTH as u32, PANEL_PAGE_HEIGHT as u32);
        let page = rings_beside_panel(COLOURED_INK, [150; 3]);
        assert_dark_mean(&page);
        assert!(
            !should_apply_default_preprocessing(&page, width, height),
            "the ink is coloured; the neutral panel must not outvote it"
        );
        let prepared = prepare_ocr_image(page.clone(), width, height, None, None, false, None, false);
        assert!(!prepared.apply_pix_preprocessing);
        assert_eq!(prepared.data, page);
    }

    /// The shape of a debugger screenshot: pale blue paper, black, dark blue and green text in the lower mode, and
    /// pure blue text whose channel mean of 85 puts it above the lower mode. Ring counts per ink, in this order. ~keep
    const SCREENSHOT_INKS: [([u8; 3], usize); 5] = [
        ([0; 3], 34),
        ([0, 0, 132], 15),
        ([0, 129, 0], 5),
        ([0, 0, 255], 38),
        ([129; 3], 8),
    ];

    fn screenshot_shaped_page() -> Vec<u8> {
        let mut data = [224, 224, 255].repeat(RING_GRID_SIDE * RING_GRID_SIDE);
        let inks = SCREENSHOT_INKS
            .iter()
            .flat_map(|&(ink, rings)| std::iter::repeat_n(ink, rings));
        for (index, ink) in inks.enumerate() {
            let origin = ((index % 10) * RING_GRID_PITCH + 8, (index / 10) * RING_GRID_PITCH + 8);
            draw_ring(&mut data, RING_GRID_SIDE, origin, ink, ink);
        }
        data
    }

    #[test]
    fn coloured_text_on_pale_paper_keeps_raw_pixels_when_pure_blue_falls_outside_the_lower_mode() {
        let side = RING_GRID_SIDE as u32;
        let page = screenshot_shaped_page();
        assert_dark_mean(&page);
        let bin = |pixel: &[u8; 3]| usize::from((pixel.iter().map(|&c| u16::from(c)).sum::<u16>() + 1) / 3);
        let mut histogram = [0usize; 256];
        for pixel in page.as_chunks::<RGB_CHANNEL_COUNT>().0 {
            if pixel.iter().map(|&c| u16::from(c)).sum::<u16>() < CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD {
                histogram[bin(pixel)] += 1;
            }
        }
        let (lower_mode_max, _) = foreground_lower_mode(&histogram).expect("the page has a lower mode");
        let lower_mode = ..=usize::from(lower_mode_max);
        assert!(
            lower_mode.contains(&bin(&[0, 0, 132])) && !lower_mode.contains(&bin(&[0, 0, 255])),
            "the lower mode must hold the dark blue ink and leave out the pure blue: {lower_mode_max}"
        );
        assert!(
            !should_apply_default_preprocessing(&page, side, side),
            "most of the ink is coloured once the pure blue text counts as ink"
        );
        let prepared = prepare_ocr_image(page.clone(), side, side, None, None, false, None, false);
        assert!(!prepared.apply_pix_preprocessing);
        assert_eq!(prepared.data, page);
    }

    /// 100 rings in the left 400 columns, the first `coloured_rings` in coloured ink and the rest black, and a
    /// pale blue panel of 90 by 160 pixels on the right. ~keep
    fn mostly_black_rings_beside_a_pale_panel(coloured_rings: usize) -> Vec<u8> {
        let mut data = vec![255u8; PANEL_PAGE_WIDTH * PANEL_PAGE_HEIGHT * RGB_CHANNEL_COUNT];
        for index in 0..100 {
            let origin = ((index % 10) * RING_GRID_PITCH + 8, (index / 10) * RING_GRID_PITCH + 8);
            let ink = if index < coloured_rings { COLOURED_INK } else { [0; 3] };
            draw_ring(&mut data, PANEL_PAGE_WIDTH, origin, ink, ink);
        }
        for y in 20..180 {
            for x in 420..510 {
                let offset = (y * PANEL_PAGE_WIDTH + x) * RGB_CHANNEL_COUNT;
                data[offset..offset + RGB_CHANNEL_COUNT].copy_from_slice(&[200, 220, 255]);
            }
        }
        data
    }

    #[test]
    fn mostly_black_ink_beside_a_pale_panel_is_preprocessed_though_most_page_pixels_are_coloured() {
        let (width, height) = (PANEL_PAGE_WIDTH as u32, PANEL_PAGE_HEIGHT as u32);
        let page = mostly_black_rings_beside_a_pale_panel(34);
        assert_dark_mean(&page);
        let share = coloured_foreground_share(&page);
        assert!(
            share > 0.5,
            "the pale panel and the coloured rings must be most of the page pixels: {share}"
        );
        assert!(
            should_apply_default_preprocessing(&page, width, height),
            "two thirds of the ink is black; the pale panel is not ink"
        );
        let prepared = prepare_ocr_image(page, width, height, None, None, false, None, false);
        assert!(prepared.apply_pix_preprocessing);
    }

    #[test]
    fn coloured_graphic_with_a_bright_mean_is_preprocessed_as_before_the_dark_mean_lane() {
        let side = RING_GRID_SIDE as u32;
        let sparse = ring_grid_page(5, |_| COLOURED_INK, [96, 96, 208]);
        assert!(
            mean_luminance(&sparse) >= CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD,
            "fewer rings leave the mean bright"
        );
        assert!(
            should_apply_default_preprocessing(&sparse, side, side),
            "a bright mean with strong contrast decides before the ink is measured"
        );

        // Light grey shading dominates the foreground, so the contrast is weak and the ink is measured. ~keep
        let mut shaded = vec![255u8; RING_GRID_SIDE * RING_GRID_SIDE * RGB_CHANNEL_COUNT];
        for index in 0..10 {
            draw_ring(
                &mut shaded,
                RING_GRID_SIDE,
                (index * RING_GRID_PITCH + 8, 8),
                COLOURED_INK,
                COLOURED_INK,
            );
        }
        for y in 100..260 {
            for x in 100..250 {
                let offset = (y * RING_GRID_SIDE + x) * RGB_CHANNEL_COUNT;
                shaded[offset..offset + RGB_CHANNEL_COUNT].copy_from_slice(&[225; 3]);
            }
        }
        assert!(mean_luminance(&shaded) >= CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD);
        assert!(
            foreground_luminance(&shaded) > 1.0 - CLEAN_PAGE_MIN_FOREGROUND_CONTRAST,
            "the shading must make the contrast weak"
        );
        assert!(
            should_apply_default_preprocessing(&shaded, side, side),
            "on a bright mean the coloured ink does not decide, as before the dark-mean lane"
        );
    }

    /// The paper/ink split the decision itself uses for `rgb`, so a fixture is read the same way
    /// the code under test reads it.
    fn paper_split(rgb: &[u8]) -> u16 {
        paper_channel_sum_floor(rgb, rgb.len() / RGB_CHANNEL_COUNT).unwrap_or(CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD)
    }

    /// Mean luminance of the pixels that are not paper, which the contrast check compares with the paper.
    fn foreground_luminance(rgb: &[u8]) -> f64 {
        let split = paper_split(rgb);
        let foreground: Vec<u16> = rgb
            .as_chunks::<RGB_CHANNEL_COUNT>()
            .0
            .iter()
            .map(|pixel| pixel.iter().map(|&c| u16::from(c)).sum::<u16>())
            .filter(|&sum| sum < split)
            .collect();
        let channels = RGB_CHANNEL_COUNT as f64 * RGB_CHANNEL_MAX;
        foreground.iter().map(|&sum| f64::from(sum)).sum::<f64>() / (foreground.len() as f64 * channels)
    }

    /// Share of the foreground pixels that are coloured, counted over the whole page and not over the ink.
    fn coloured_foreground_share(rgb: &[u8]) -> f64 {
        let split = paper_split(rgb);
        let foreground: Vec<&[u8; 3]> = rgb
            .as_chunks::<RGB_CHANNEL_COUNT>()
            .0
            .iter()
            .filter(|pixel| pixel.iter().map(|&c| u16::from(c)).sum::<u16>() < split)
            .collect();
        let coloured = foreground
            .iter()
            .filter(|pixel| {
                pixel[0].max(pixel[1]).max(pixel[2]) - pixel[0].min(pixel[1]).min(pixel[2]) > INK_NEUTRAL_CHANNEL_SPREAD
            })
            .count();
        coloured as f64 / foreground.len() as f64
    }

    const PALE_TINT: [u16; 3] = [200, 220, 255];

    /// Share of the pixels below `split`.
    fn foreground_share_at(rgb: &[u8], split: u16) -> f64 {
        let foreground = rgb
            .as_chunks::<RGB_CHANNEL_COUNT>()
            .0
            .iter()
            .filter(|pixel| pixel.iter().map(|&c| u16::from(c)).sum::<u16>() < split)
            .count();
        foreground as f64 / (rgb.len() / RGB_CHANNEL_COUNT) as f64
    }

    /// Share of the pixels that are not paper, which is what the 80 percent paper gate reads.
    fn foreground_share(rgb: &[u8]) -> f64 {
        foreground_share_at(rgb, paper_split(rgb))
    }

    /// The repeated-line raster with a pale blue tint over the top `band` rows of every line, like shaded
    /// form fields. The glyphs keep their pixels; only the white paper takes the tint. ~keep
    fn tinted_field_lines(band: u32) -> Option<image::RgbImage> {
        let mut raster = repeated_line_raster(REPEATED_LINE_COUNT, false)?;
        for (y, row) in raster.enumerate_rows_mut() {
            if y % REPEATED_LINE_PITCH >= band {
                continue;
            }
            for (_, _, pixel) in row {
                for (channel, tint) in pixel.0.iter_mut().zip(PALE_TINT) {
                    *channel = (u16::from(*channel) * tint / 255) as u8;
                }
            }
        }
        Some(raster)
    }

    /// The widest tint that still leaves the page 80 percent light, so the page reaches the ink check.
    ///
    /// The historical fixed split is the point of this construction: the tint has to sit outside the
    /// near-white band to be the shading the ink check has to see through. The decision's own split
    /// counts the tint as paper, which would make the tint share zero. ~keep
    fn pale_tinted_field_lines() -> Option<(image::RgbImage, f64)> {
        let plain = foreground_share_at(
            repeated_line_raster(REPEATED_LINE_COUNT, false)?.as_raw(),
            CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD,
        );
        (1..REPEATED_LINE_PITCH).rev().find_map(|band| {
            let raster = tinted_field_lines(band)?;
            let share = foreground_share_at(raster.as_raw(), CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD);
            (share <= 1.0 - CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD - 0.01).then_some((raster, share - plain))
        })
    }

    const CORPUS_TEXT_LINE: &str =
        "needs test_documents/images/test_hello_world.png: run `python3 test_documents/scripts/fetch_corpus.py`";

    #[test]
    fn dense_text_with_pale_tinted_fields_is_preprocessed_though_most_page_pixels_are_coloured() {
        let (mut raster, tint_share) = pale_tinted_field_lines().expect(CORPUS_TEXT_LINE);
        assert!(
            tint_share > 0.02,
            "the tint must cover a real share of the page: {tint_share}"
        );
        // Recolour the glyphs of the first lines until the tint and the coloured glyphs are most of the page
        // pixels, so that only a count over the ink keeps the page preprocessed. ~keep
        let mut coloured_lines = 0;
        while coloured_foreground_share(raster.as_raw()) <= 0.5 {
            assert!(
                coloured_lines < REPEATED_LINE_COUNT / 2,
                "the tint must outvote the black glyphs"
            );
            let top = REPEATED_LINE_PITCH * u32::try_from(coloured_lines).expect("small test raster");
            for y in top..top + REPEATED_LINE_PITCH {
                for x in 0..raster.width() {
                    let pixel = raster.get_pixel_mut(x, y);
                    if pixel.0.iter().all(|&channel| channel < 128) {
                        pixel.0 = COLOURED_INK;
                    }
                }
            }
            coloured_lines += 1;
        }
        assert_dark_mean(raster.as_raw());
        assert!(
            should_apply_default_preprocessing(raster.as_raw(), raster.width(), raster.height()),
            "{coloured_lines} of {REPEATED_LINE_COUNT} lines are coloured; the pale tint is not ink"
        );
    }

    #[tokio::test]
    async fn dense_black_text_with_pale_tinted_fields_keeps_every_word() {
        let (raster, _) = pale_tinted_field_lines().expect(CORPUS_TEXT_LINE);
        let result = extract_repeated_line_raster(&raster, crate::core::config::OutputFormat::Plain, None).await;
        assert_repeated_line_text(&result, REPEATED_LINE_COUNT, "11");
        assert!(result.metadata.image_preprocessing.is_some());
    }

    /// The repeated-line raster with the black glyph pixels recoloured to `ink`; the white paper is unchanged. ~keep
    fn inked_lines(ink: [u8; 3]) -> Option<image::RgbImage> {
        let mut raster = repeated_line_raster(REPEATED_LINE_COUNT, false)?;
        for pixel in raster.pixels_mut() {
            let paper = u16::from(pixel.0[0]);
            for (channel, ink) in pixel.0.iter_mut().zip(ink) {
                *channel = ((u16::from(ink) * (255 - paper) + 255 * paper) / 255) as u8;
            }
        }
        Some(raster)
    }

    #[test]
    fn dense_slate_and_tinted_black_text_with_a_dark_mean_is_preprocessed() {
        for ink in [[20, 28, 40], [0, 0, 40]] {
            let raster = inked_lines(ink).expect(CORPUS_TEXT_LINE);
            assert_dark_mean(raster.as_raw());
            assert!(
                should_apply_default_preprocessing(raster.as_raw(), raster.width(), raster.height()),
                "ink {ink:?} is neutral and must be preprocessed"
            );
        }
    }

    #[tokio::test]
    async fn dense_slate_and_tinted_black_text_reads_every_line() {
        for ink in [[20, 28, 40], [0, 0, 40]] {
            let raster = inked_lines(ink).expect(CORPUS_TEXT_LINE);
            assert_dark_mean(raster.as_raw());
            let result = extract_repeated_line_raster(&raster, crate::core::config::OutputFormat::Plain, None).await;
            assert_repeated_line_text(&result, REPEATED_LINE_COUNT, "11");
            assert!(
                result.metadata.image_preprocessing.is_some(),
                "ink {ink:?} must take the default preprocessing"
            );
        }
    }

    /// Ink of each line of a debugger listing: black, dark blue and green in the lower mode, pure blue and grey above
    /// it, as in the screenshot-shaped page. ~keep
    const LISTING_INKS: [[u8; 3]; 12] = [
        [0; 3],
        [0, 0, 255],
        [0, 0, 132],
        [0; 3],
        [0, 0, 255],
        [0, 129, 0],
        [0; 3],
        [129; 3],
        [0, 0, 132],
        [0; 3],
        [0, 0, 255],
        [0; 3],
    ];

    /// The repeated-line text at half size as a 1-bit screenshot: every glyph pixel takes the ink of its line, with
    /// no anti-aliasing, and the paper is pale blue. At full size Tesseract drops letters from the raw pixels. ~keep
    fn coloured_listing() -> Option<image::RgbImage> {
        let full = repeated_line_raster(LISTING_INKS.len(), false)?;
        let mut raster = image::imageops::resize(
            &full,
            full.width() / 2,
            full.height() / 2,
            image::imageops::FilterType::Lanczos3,
        );
        for (y, row) in raster.enumerate_rows_mut() {
            let ink = LISTING_INKS[(y / (REPEATED_LINE_PITCH / 2)) as usize];
            for (_, _, pixel) in row {
                pixel.0 = if pixel.0[0] < 128 { ink } else { [224, 224, 255] };
            }
        }
        Some(raster)
    }

    #[tokio::test]
    async fn coloured_screenshot_listing_reads_every_line_from_its_raw_pixels() {
        let raster = coloured_listing().expect(CORPUS_TEXT_LINE);
        assert_dark_mean(raster.as_raw());
        let result = extract_repeated_line_raster(&raster, crate::core::config::OutputFormat::Plain, None).await;
        assert_repeated_line_text(&result, LISTING_INKS.len(), "11");
        assert!(
            result.metadata.image_preprocessing.is_none(),
            "the coloured screenshot must reach OCR with its raw pixels"
        );
    }

    #[test]
    fn dense_unstructured_or_shadowed_rasters_keep_raw_pixels() {
        let Some(raster) = repeated_line_raster(REPEATED_LINE_COUNT, false) else {
            return;
        };
        // Reordering the same RGB pixels makes a filled foreground block. ~keep
        let mut pixels = raster.as_raw().as_chunks::<RGB_CHANNEL_COUNT>().0.to_vec();
        pixels.sort_unstable_by_key(|pixel| pixel.iter().map(|&channel| u16::from(channel)).sum::<u16>());
        let graphic: Vec<u8> = pixels.into_iter().flatten().collect();
        assert!(!should_apply_default_preprocessing(
            &graphic,
            raster.width(),
            raster.height()
        ));

        let shadow: Vec<u8> = raster
            .as_raw()
            .iter()
            .map(|&channel| (u16::from(channel) * 3 / 4) as u8)
            .collect();
        assert!(!should_apply_default_preprocessing(
            &shadow,
            raster.width(),
            raster.height()
        ));
    }

    #[tokio::test]
    async fn single_and_staggered_lines_retain_exact_text_with_implicit_psm() {
        for (count, staggered) in [(1, false), (REPEATED_LINE_COUNT, true)] {
            let Some(raster) = repeated_line_raster(count, staggered) else {
                return;
            };
            let result = extract_repeated_line_raster(&raster, crate::core::config::OutputFormat::Plain, None).await;
            assert_repeated_line_text(&result, count, "11");
        }
    }

    #[tokio::test]
    async fn repeated_line_preprocessing_respects_explicit_psm_and_preprocessing() {
        let Some(raster) = repeated_line_raster(REPEATED_LINE_COUNT, false) else {
            return;
        };
        use crate::core::config::OutputFormat;
        use crate::types::{ImagePreprocessingConfig, TesseractConfig};
        let block_config = TesseractConfig {
            psm: Some(6),
            ..Default::default()
        };
        let block = extract_repeated_line_raster(&raster, OutputFormat::Plain, Some(block_config)).await;
        assert_repeated_line_text(&block, REPEATED_LINE_COUNT, "6");

        let preprocessing = ImagePreprocessingConfig::default();
        let target_dpi = preprocessing.target_dpi;
        let automatic_layout_config = TesseractConfig {
            psm: Some(3),
            preprocessing: Some(preprocessing),
            ..Default::default()
        };
        let automatic_layout =
            extract_repeated_line_raster(&raster, OutputFormat::Plain, Some(automatic_layout_config)).await;
        assert_repeated_line_text(&automatic_layout, REPEATED_LINE_COUNT, "3");
        assert_eq!(
            automatic_layout
                .metadata
                .image_preprocessing
                .expect("explicit preprocessing")
                .target_dpi,
            target_dpi
        );
    }

    #[test]
    fn test_shadowed_rgb_skips_default_preprocessing() {
        const SAMPLE_PIXEL_COUNT: usize = 16;
        const SHADOWED_CHANNEL_VALUE: u8 = 128;
        let rgb_data = vec![SHADOWED_CHANNEL_VALUE; SAMPLE_PIXEL_COUNT * RGB_CHANNEL_COUNT];

        assert!(!should_apply_default_preprocessing(
            &rgb_data,
            SAMPLE_PIXEL_COUNT as u32,
            1
        ));
    }

    #[test]
    fn test_prepare_ocr_image_with_config_keeps_preprocessing_enabled() {
        let rgb_data = vec![255; 12];
        let preprocessing = crate::types::ImagePreprocessingConfig {
            target_dpi: 72,
            ..Default::default()
        };

        let prepared = prepare_ocr_image(rgb_data, 2, 2, Some(&preprocessing), None, false, None, false);

        assert!(prepared.apply_pix_preprocessing);
        assert_eq!(prepared.preprocessing.unwrap().target_dpi, 72);
    }

    /// #3791: with `skip_upscale`, a 96 DPI raster stays 100x100 and the Tesseract source
    /// resolution reports 96 instead of the 300 target; the default still upscales.
    #[test]
    fn skip_upscale_keeps_native_raster_and_reports_its_source_dpi() {
        let rgb_data = vec![255u8; 100 * 100 * RGB_CHANNEL_COUNT];
        let skip = crate::types::ImagePreprocessingConfig {
            target_dpi: 300,
            skip_upscale: true,
            ..Default::default()
        };

        let prepared = prepare_ocr_image(rgb_data.clone(), 100, 100, Some(&skip), None, false, Some(96.0), false);

        assert_eq!((prepared.width, prepared.height), (100, 100));
        assert_eq!(prepared.source_dpi, 96, "Tesseract must be told the raster's real DPI");
        let metadata = prepared.image_preprocessing.expect("skip metadata");
        assert!(metadata.skipped_resize);
        assert_eq!(metadata.target_dpi, 300);
        assert_eq!(metadata.final_dpi, 96);
        assert!((metadata.scale_factor - 1.0).abs() < 1e-9);

        let default = crate::types::ImagePreprocessingConfig {
            target_dpi: 300,
            ..Default::default()
        };
        let upscaled = prepare_ocr_image(rgb_data, 100, 100, Some(&default), None, false, Some(96.0), false);
        assert_eq!((upscaled.width, upscaled.height), (313, 313));
        assert_eq!(upscaled.source_dpi, 300);
        assert!(!upscaled.image_preprocessing.expect("upscale metadata").skipped_resize);
    }

    /// #209: when a caller supplies `ImageExtractionConfig`, its `max_image_dimension`
    /// and `auto_adjust_dpi` must actually reach the DPI-normalization step instead of
    /// being silently replaced by `ImageDpiConfig::default()`.
    #[test]
    fn test_prepare_preprocessed_ocr_image_honours_image_extraction_config_limits() {
        const SOURCE_DIMENSION: u32 = 4;
        let rgb_data = vec![255; SOURCE_DIMENSION as usize * SOURCE_DIMENSION as usize * RGB_CHANNEL_COUNT];
        let preprocessing = crate::types::ImagePreprocessingConfig {
            target_dpi: 300,
            ..Default::default()
        };
        let images_config = crate::core::config::ImageExtractionConfig {
            max_image_dimension: Some(2),
            auto_adjust_dpi: Some(false),
            ..Default::default()
        };

        let prepared = prepare_preprocessed_ocr_image(
            rgb_data,
            SOURCE_DIMENSION,
            SOURCE_DIMENSION,
            &preprocessing,
            Some(&images_config),
            false,
            None,
        );

        assert_eq!(prepared.width, 2, "max_image_dimension=2 must clamp the resized width");
        assert_eq!(
            prepared.height, 2,
            "max_image_dimension=2 must clamp the resized height"
        );
        let metadata = prepared
            .image_preprocessing
            .expect("successful normalization must retain its metadata");
        assert_eq!(metadata.original_dimensions.width, SOURCE_DIMENSION as usize);
        assert_eq!(metadata.original_dimensions.height, SOURCE_DIMENSION as usize);
        assert_eq!(
            metadata.new_dimensions.as_ref().map(|dimensions| dimensions.width),
            Some(2)
        );
        assert_eq!(
            metadata.new_dimensions.as_ref().map(|dimensions| dimensions.height),
            Some(2)
        );
        assert!(metadata.dimension_clamped);
    }

    /// Pixel width of a US Letter page (612pt wide) rendered at 150 DPI -- an arbitrary
    /// non-72, non-target render resolution exercising `known_source_dpi`, not tied to
    /// whatever DPI the PDF OCR route actually renders at (`effective_pdf_render_dpi`, #1577).
    const LETTER_AT_150_DPI_WIDTH_PX: u32 = 1275;
    /// Pixel height of the same page (792pt tall) at 150 DPI.
    const LETTER_AT_150_DPI_HEIGHT_PX: u32 = 1650;

    /// A clean white Letter-sized raster, the shape the PDF OCR route actually hands over: it
    /// passes `should_apply_default_preprocessing`, so both the explicit and the implicit
    /// preprocessing branch reach DPI normalization.
    fn letter_page_raster_at_150_dpi() -> Vec<u8> {
        vec![u8::MAX; LETTER_AT_150_DPI_WIDTH_PX as usize * LETTER_AT_150_DPI_HEIGHT_PX as usize * RGB_CHANNEL_COUNT]
    }

    /// The defect: a page rendered at 150 DPI was normalized as if it were 72 DPI, so the scale
    /// factor became `target_dpi / 72` instead of `target_dpi / 150`.
    ///
    /// With the real 150 handed in, `calculate_smart_dpi` sees a 8.5x11in page (612x792pt),
    /// finds 300 DPI fits inside `max_image_dimension` (11in * 300 = 3300px <= 4096), and
    /// returns the full 300. The resize is then a clean 2.0x to exactly 2550x3300 with no
    /// dimension clamp, and Tesseract is told 300 — which is what the raster now is.
    ///
    /// Fails against unfixed code: `prepare_ocr_image` has no `known_source_dpi` parameter at
    /// all there, so this does not compile. Restoring the old six-argument call (dropping the
    /// `Some(150.0)`) makes it compile and then fail on the first assertion, because the 72
    /// assumption yields `final_dpi = 179` and a 3165x4096 clamped raster:
    /// `assertion \`left == right\` failed: left: 4096, right: 3300`.
    #[test]
    fn should_honour_known_source_dpi_instead_of_assuming_72() {
        const KNOWN_RENDER_DPI: f64 = 150.0;
        const EXPECTED_WIDTH_PX: u32 = 2550;
        const EXPECTED_HEIGHT_PX: u32 = 3300;
        const EXPECTED_SOURCE_DPI: i32 = 300;

        let prepared = prepare_ocr_image(
            letter_page_raster_at_150_dpi(),
            LETTER_AT_150_DPI_WIDTH_PX,
            LETTER_AT_150_DPI_HEIGHT_PX,
            Some(&crate::types::ImagePreprocessingConfig::default()),
            None,
            false,
            Some(KNOWN_RENDER_DPI),
            false,
        );

        assert_eq!(
            prepared.height, EXPECTED_HEIGHT_PX,
            "a 150 DPI Letter page scaled to the 300 DPI target is 3300px tall, not the 4096px \
             the max_image_dimension clamp produces when the source is mistaken for 72 DPI"
        );
        assert_eq!(
            prepared.width, EXPECTED_WIDTH_PX,
            "the matching width for a clean 2.0x resize"
        );
        assert_eq!(
            prepared.source_dpi, EXPECTED_SOURCE_DPI,
            "Tesseract must be told the raster's real resolution, not the 179 the 72 assumption \
             derives"
        );
    }

    /// The contrast leg, pinning the arithmetic the defect produced so a regression is visible
    /// rather than merely different: with no known source DPI the 72 assumption still applies,
    /// the smart-DPI step derives 179 from an apparent 17.7x22.9in page, and the resize runs
    /// into the 4096px `max_image_dimension` clamp.
    ///
    /// Fails against unfixed code only by not compiling (the seventh argument does not exist);
    /// its values are identical either way, which is the point — this leg proves the fix changed
    /// nothing for callers that do not supply a DPI.
    #[test]
    fn should_keep_assuming_72_dpi_when_source_dpi_is_unknown() {
        const CLAMPED_DIMENSION_PX: u32 = 4096;
        const DERIVED_SOURCE_DPI: i32 = 179;

        let prepared = prepare_ocr_image(
            letter_page_raster_at_150_dpi(),
            LETTER_AT_150_DPI_WIDTH_PX,
            LETTER_AT_150_DPI_HEIGHT_PX,
            Some(&crate::types::ImagePreprocessingConfig::default()),
            None,
            false,
            None,
            false,
        );

        assert_eq!(
            prepared.height, CLAMPED_DIMENSION_PX,
            "without a known source DPI the 72 assumption drives the resize into the clamp"
        );
        assert_eq!(
            prepared.source_dpi, DERIVED_SOURCE_DPI,
            "and reports the DPI that assumption implies"
        );
    }

    /// A raw image the caller knows nothing about still gets the 72 fallback on the
    /// pass-through branch, so standalone image OCR is untouched by the new parameter.
    ///
    /// Fails against unfixed code by not compiling; behaviourally it is the pre-existing
    /// contract, asserted here so the new parameter cannot quietly displace it.
    #[test]
    fn should_default_to_72_dpi_for_unpreprocessed_raw_image_without_known_dpi() {
        let rgb_data = vec![0, 1, 2, 3, 4, 5];

        let prepared = prepare_ocr_image(rgb_data.clone(), 2, 1, None, None, false, None, false);

        assert_eq!(prepared.data, rgb_data, "the raster must pass through untouched");
        assert_eq!(prepared.source_dpi, RAW_IMAGE_SOURCE_DPI);
    }

    /// The same pass-through branch reports a known resolution verbatim rather than the 72
    /// fallback: the bytes are unchanged, so their resolution is whatever the caller measured.
    ///
    /// Fails against unfixed code: there is no way to express this at all — `prepare_ocr_image`
    /// hardcodes `RAW_IMAGE_SOURCE_DPI` on this branch, so the reported DPI is 72 and the
    /// assertion reads `assertion \`left == right\` failed: left: 72, right: 150`.
    #[test]
    fn should_report_known_source_dpi_on_the_unpreprocessed_branch() {
        const KNOWN_RENDER_DPI: f64 = 150.0;
        let rgb_data = vec![0, 1, 2, 3, 4, 5];

        let prepared = prepare_ocr_image(rgb_data, 2, 1, None, None, false, Some(KNOWN_RENDER_DPI), false);

        assert_eq!(prepared.source_dpi, 150);
        assert!(!prepared.apply_pix_preprocessing);
    }

    // GH#1630: standalone image OCR discarded PNG `pHYs` density and always assumed 72 DPI,
    // resampling a genuine 300 DPI scan even when the requested `target_dpi` was already 300.
    mod png_source_dpi {
        use super::*;

        /// Standard PNG CRC-32 (polynomial 0xEDB88320), needed to splice a well-formed `pHYs`
        /// chunk into a real encoded PNG.
        fn png_crc32(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut body = Vec::with_capacity(4 + data.len());
            body.extend_from_slice(chunk_type);
            body.extend_from_slice(data);
            let mut out = Vec::with_capacity(8 + body.len());
            out.extend_from_slice(&(u32::try_from(data.len()).unwrap()).to_be_bytes());
            out.extend_from_slice(&body);
            out.extend_from_slice(&png_crc32(&body).to_be_bytes());
            out
        }

        fn encode_png(width: u32, height: u32) -> Vec<u8> {
            let img = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
            let mut png = Vec::new();
            {
                use image::ImageEncoder;
                image::codecs::png::PngEncoder::new(&mut png)
                    .write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgb8)
                    .expect("encode PNG");
            }
            png
        }

        /// Splice a `pHYs` chunk expressing `ppu` pixels-per-metre (both axes, unit = meter)
        /// into a real encoded PNG, immediately after IHDR (signature 8 bytes + IHDR chunk 25
        /// bytes) and always before IDAT.
        fn png_with_phys_density(width: u32, height: u32, ppu: u32) -> Vec<u8> {
            const SIGNATURE_AND_IHDR_LEN: usize = 8 + 25;
            let mut phys_data = Vec::with_capacity(9);
            phys_data.extend_from_slice(&ppu.to_be_bytes());
            phys_data.extend_from_slice(&ppu.to_be_bytes());
            phys_data.push(1); // unit = meter
            let phys_chunk = png_chunk(b"pHYs", &phys_data);

            let png = encode_png(width, height);
            let mut out = Vec::with_capacity(png.len() + phys_chunk.len());
            out.extend_from_slice(&png[..SIGNATURE_AND_IHDR_LEN]);
            out.extend_from_slice(&phys_chunk);
            out.extend_from_slice(&png[SIGNATURE_AND_IHDR_LEN..]);
            out
        }

        /// 11811 px/m is the reporter's fixture value: 11811 * 0.0254 = 299.9994 DPI, not an
        /// exact 300 — every assertion below tolerates that rather than requiring an exact
        /// integer match.
        const REPORTER_FIXTURE_PPU: u32 = 11_811;
        const EXPECTED_DPI_FROM_REPORTER_FIXTURE: f64 = 299.999_4;
        const DPI_TOLERANCE: f64 = 0.001;
        const TEST_IMAGE_SIDE: u32 = 4;

        fn rgb_fixture() -> Vec<u8> {
            vec![255u8; TEST_IMAGE_SIDE as usize * TEST_IMAGE_SIDE as usize * RGB_CHANNEL_COUNT]
        }

        fn preprocessing_targeting(target_dpi: i32) -> crate::types::ImagePreprocessingConfig {
            crate::types::ImagePreprocessingConfig {
                target_dpi,
                ..Default::default()
            }
        }

        fn images_config_without_auto_adjust() -> crate::core::config::ImageExtractionConfig {
            crate::core::config::ImageExtractionConfig {
                auto_adjust_dpi: Some(false),
                ..Default::default()
            }
        }

        #[test]
        fn should_prefer_explicit_source_dpi_over_embedded_png_density() {
            let png = png_with_phys_density(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE, REPORTER_FIXTURE_PPU);

            let resolved = resolve_known_source_dpi(Some(150.0), &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);

            assert_eq!(
                resolved,
                Some(150.0),
                "a caller-supplied source_dpi hint must win over embedded PNG metadata"
            );
        }

        #[test]
        fn should_decode_source_density_from_embedded_png_metadata() {
            let png = png_with_phys_density(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE, REPORTER_FIXTURE_PPU);

            let resolved = resolve_known_source_dpi(None, &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE)
                .expect("pHYs density must be detected");

            assert!(
                (resolved - EXPECTED_DPI_FROM_REPORTER_FIXTURE).abs() < DPI_TOLERANCE,
                "expected ~{EXPECTED_DPI_FROM_REPORTER_FIXTURE} DPI, got {resolved}"
            );
        }

        #[test]
        fn should_resolve_none_when_neither_explicit_hint_nor_embedded_density_exist() {
            let png = encode_png(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);

            assert_eq!(
                resolve_known_source_dpi(None, &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE),
                None,
                "a PNG without density metadata must not fabricate a source DPI"
            );
        }

        /// No resize when the requested target already matches the embedded source density: the
        /// GH#1630 reporter's own repro (`target_dpi=300` against a genuine 300 DPI scan).
        #[test]
        fn should_skip_resize_when_target_dpi_matches_known_png_density() {
            let png = png_with_phys_density(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE, REPORTER_FIXTURE_PPU);
            let known_source_dpi = resolve_known_source_dpi(None, &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);
            let images_config = images_config_without_auto_adjust();
            let preprocessing = preprocessing_targeting(300);

            let prepared = prepare_ocr_image(
                rgb_fixture(),
                TEST_IMAGE_SIDE,
                TEST_IMAGE_SIDE,
                Some(&preprocessing),
                Some(&images_config),
                false,
                known_source_dpi,
                false,
            );

            assert_eq!(prepared.width, TEST_IMAGE_SIDE);
            assert_eq!(prepared.height, TEST_IMAGE_SIDE);
            let metadata = prepared
                .image_preprocessing
                .expect("preprocessing metadata is recorded");
            assert!(
                metadata.skipped_resize,
                "a 300 target against a ~300 detected source must not resize"
            );
        }

        /// A different target DPI still resizes correctly once the true source density is known,
        /// rather than scaling from the wrong 72 assumption.
        #[test]
        fn should_resize_correctly_for_a_different_target_dpi() {
            let png = png_with_phys_density(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE, REPORTER_FIXTURE_PPU);
            let known_source_dpi = resolve_known_source_dpi(None, &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);
            let images_config = images_config_without_auto_adjust();
            let preprocessing = preprocessing_targeting(150);

            let prepared = prepare_ocr_image(
                rgb_fixture(),
                TEST_IMAGE_SIDE,
                TEST_IMAGE_SIDE,
                Some(&preprocessing),
                Some(&images_config),
                false,
                known_source_dpi,
                false,
            );

            assert_eq!(
                prepared.width, 2,
                "halving from a ~300 DPI source to a 150 DPI target halves the raster"
            );
            assert_eq!(prepared.height, 2);
        }

        /// Control: a PNG carrying no density metadata must keep defaulting to 72 DPI, exactly
        /// as before this fix.
        #[test]
        fn should_default_to_72_dpi_when_png_has_no_density_metadata() {
            let png = encode_png(TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);
            let known_source_dpi = resolve_known_source_dpi(None, &png, TEST_IMAGE_SIDE, TEST_IMAGE_SIDE);
            assert_eq!(known_source_dpi, None);

            let images_config = images_config_without_auto_adjust();
            let preprocessing = preprocessing_targeting(300);
            let prepared = prepare_ocr_image(
                rgb_fixture(),
                TEST_IMAGE_SIDE,
                TEST_IMAGE_SIDE,
                Some(&preprocessing),
                Some(&images_config),
                false,
                known_source_dpi,
                false,
            );

            let metadata = prepared
                .image_preprocessing
                .expect("preprocessing metadata is recorded");
            assert_eq!(
                metadata.original_dpi,
                crate::types::ImageDpi::from((f64::from(RAW_IMAGE_SOURCE_DPI), f64::from(RAW_IMAGE_SOURCE_DPI))),
                "no embedded metadata must leave the historical 72 assumption unchanged"
            );
        }
    }

    #[test]
    fn test_should_invert_for_polarity_dark_background_with_text() {
        // Dark background (mean well below threshold) with a clear light-text
        // fraction should trigger auto-detected inversion.
        assert!(should_invert_for_polarity(40.0, 0.05, false));
    }

    #[test]
    fn test_should_invert_for_polarity_light_background_not_inverted() {
        // Typical dark-text-on-light-paper scan: high mean, no auto-invert.
        assert!(!should_invert_for_polarity(220.0, 0.9, false));
    }

    #[test]
    fn test_should_invert_for_polarity_uniformly_dark_image_not_inverted() {
        // Dark mean but essentially no light pixels: a uniformly dark, non-text
        // image (e.g. a dark photo) should NOT be auto-inverted.
        assert!(!should_invert_for_polarity(20.0, 0.0, false));
    }

    #[test]
    fn test_should_invert_for_polarity_force_true_overrides_light_background() {
        // Explicit invert_colors=true forces inversion even on a light-mean image.
        assert!(should_invert_for_polarity(220.0, 0.9, true));
    }

    #[test]
    fn test_should_invert_for_polarity_force_false_still_auto_detects() {
        assert!(should_invert_for_polarity(10.0, 0.5, false));
    }

    #[test]
    fn test_preprocess_pix_inverts_light_on_dark_image() {
        let width = 40u32;
        let height = 40u32;
        let mut rgb_data = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let is_text = (10..13).contains(&y) && (5..25).contains(&x);
                let value = if is_text { 230u8 } else { 20u8 };
                rgb_data.extend_from_slice(&[value, value, value]);
            }
        }

        let pix = xberg_tesseract::Pix::from_raw_rgb(&rgb_data, width, height).unwrap();
        let processed = preprocess_pix(pix, &preprocessing_config()).unwrap();

        assert_eq!(processed.depth(), 1);
        assert_eq!(binary_pixel_value(&processed, 0, 0), 0, "background must be white");
        assert_eq!(binary_pixel_value(&processed, 10, 11), 1, "text must be black");
    }

    #[test]
    fn test_preprocess_pix_does_not_invert_dark_on_light_image() {
        let width = 40u32;
        let height = 40u32;
        let mut rgb_data = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let is_text = (10..13).contains(&y) && (5..25).contains(&x);
                let value = if is_text { 20u8 } else { 230u8 };
                rgb_data.extend_from_slice(&[value, value, value]);
            }
        }

        let pix = xberg_tesseract::Pix::from_raw_rgb(&rgb_data, width, height).unwrap();
        let processed = preprocess_pix(pix, &preprocessing_config()).unwrap();

        assert_eq!(processed.depth(), 1);
        assert_eq!(binary_pixel_value(&processed, 0, 0), 0, "background must be white");
        assert_eq!(binary_pixel_value(&processed, 10, 11), 1, "text must be black");
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_identity() {
        let data: Vec<u8> = (0..18).collect();
        let (out, w, h) = rotate_rgb_image_data(&data, 2, 3, 0);
        assert_eq!(out, data);
        assert_eq!(w, 2);
        assert_eq!(h, 3);
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_180() {
        let data = vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let (out, w, h) = rotate_rgb_image_data(&data, 2, 2, 180);
        assert_eq!(w, 2);
        assert_eq!(h, 2);
        assert_eq!(out, vec![10, 11, 12, 7, 8, 9, 4, 5, 6, 1, 2, 3]);
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_90_swaps_dimensions() {
        let data: Vec<u8> = (0..18).collect();
        let (_, w, h) = rotate_rgb_image_data(&data, 2, 3, 90);
        assert_eq!(w, 3);
        assert_eq!(h, 2);
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_270_swaps_dimensions() {
        let data: Vec<u8> = (0..18).collect();
        let (_, w, h) = rotate_rgb_image_data(&data, 2, 3, 270);
        assert_eq!(w, 3);
        assert_eq!(h, 2);
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_90_then_270_is_identity() {
        let data: Vec<u8> = (0..18).collect();
        let (rotated_90, w1, h1) = rotate_rgb_image_data(&data, 2, 3, 90);
        let (back, w2, h2) = rotate_rgb_image_data(&rotated_90, w1, h1, 270);
        assert_eq!(w2, 2);
        assert_eq!(h2, 3);
        assert_eq!(back, data);
    }

    #[cfg(auto_rotate)]
    #[test]
    #[cfg(auto_rotate)]
    fn test_rotate_rgb_image_data_unsupported_angle() {
        let data: Vec<u8> = (0..12).collect();
        let (out, w, h) = rotate_rgb_image_data(&data, 2, 2, 45);
        assert_eq!(out, data);
        assert_eq!(w, 2);
        assert_eq!(h, 2);
    }
}
