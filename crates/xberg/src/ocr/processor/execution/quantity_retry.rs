//! Re-reading the one blank cell of a `QTY` column in a recognized table.

use super::recognize_until_stop;
use crate::ocr::processor::api_pool::{RetryApiPools, RetryStage};
use crate::ocr::processor::model_context::ModelContext;
use crate::ocr::processor::script_retry;
use crate::ocr::types::TesseractConfig;
use crate::table_core::{HocrWord, detect_rows};
use xberg_tesseract::{TessPageSegMode, TesseractAPI};

const MIN_QUANTITY_COLUMN_SUPPORT: usize = 2;
const MAX_RETRY_QUANTITY_DIGITS: usize = 8;
pub(super) const MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE: f64 = 50.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct QuantityRetryRegion {
    pub(super) row: usize,
    pub(super) column: usize,
    pub(super) left: u32,
    pub(super) top: u32,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) word_left: u32,
    pub(super) word_top: u32,
    pub(super) word_width: u32,
    pub(super) word_height: u32,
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
pub(super) fn quantity_retry_region(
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

pub(super) fn quantity_retry_column_index(table: &[Vec<String>]) -> Option<(usize, usize)> {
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
pub(super) fn quantity_retry_candidate(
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

pub(super) fn parse_retry_quantity(text: &str) -> Option<&str> {
    parse_retry_digits(text).filter(|quantity| quantity.bytes().any(|byte| byte != b'0'))
}

pub(super) fn parse_retry_digits(text: &str) -> Option<&str> {
    let digits = text.trim();
    (!digits.is_empty()
        && digits.len() <= MAX_RETRY_QUANTITY_DIGITS
        && digits.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some(digits)
}

pub(super) fn recover_blank_quantity_word(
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

pub(super) fn source_retry_crop(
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

pub(super) fn recover_blank_quantity_from_source<'a>(
    load_source: impl FnOnce() -> Option<&'a image::RgbImage>,
    config: &TesseractConfig,
    region: &QuantityRetryRegion,
    processed_width: u32,
    processed_height: u32,
    retry_engines: &RetryApiPools,
    models: &ModelContext,
) -> Option<HocrWord> {
    if config.auto_rotate {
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
    let (text, confidence) = with_source_quantity_reader(config, retry_engines, models, |api| {
        read_source_number(api, config, &crop, parse_retry_quantity)
    })?;
    Some(HocrWord {
        text,
        left: region.word_left,
        top: region.word_top,
        width: region.word_width,
        height: region.word_height,
        confidence,
    })
}

pub(super) fn with_source_quantity_reader<T>(
    config: &TesseractConfig,
    retry_engines: &RetryApiPools,
    models: &ModelContext,
    read: impl FnOnce(&TesseractAPI) -> Option<T>,
) -> Option<T> {
    let languages: Vec<String> = config.language.split('+').map(str::to_owned).collect();
    let result = script_retry::ModelSet::snapshot(models.directory.clone(), &languages, false).and_then(|models| {
        retry_engines.with_engine(RetryStage::Quantity, &models, config.oem, Vec::new(), |api| {
            Ok(read(api))
        })
    });
    match result {
        Ok(value) => value,
        Err(error) => {
            models.invalidate_preprocessing();
            tracing::debug!(%error, "Source quantity reader unavailable; skipping OCR result cache publication");
            None
        }
    }
}

pub(super) fn read_source_number(
    api: &TesseractAPI,
    config: &TesseractConfig,
    crop: &image::RgbImage,
    parse: fn(&str) -> Option<&str>,
) -> Option<(String, f64)> {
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
    let quantity = parse(&text)?;
    let confidence = f64::from(api.mean_text_conf().ok()?);
    if confidence < config.table_min_confidence.max(MIN_SOURCE_QUANTITY_RETRY_CONFIDENCE) {
        return None;
    }
    Some((quantity.to_owned(), confidence))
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
