//! Recognition-time OSD retry; the caller's raster and ONNX rotation policy are unchanged.

use super::*;
use crate::ocr::processor::validation::{TessdataEnv, existing_tessdata_dir_for};
use crate::ocr::table::tsv_parser::put_line_words_on_one_band;
use crate::ocr_receipt::selected_word_count;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

mod prose;

pub(super) const MIN_UNIT_LETTERS: usize = 2;
/// Extra iterator words allowed per reported word is 1 / MAX_EXTRA_RATIO.
const MAX_EXTRA_RATIO: usize = 4;
const MAX_CERTIFICATE_WORDS: usize = 1024;
const MAX_CERTIFICATE_TEXT_BYTES: usize = 512 * 1024;
/// A prose read is text only when its median word box is at least this fraction of the page's longer side.
const PROSE_BOX_DIVISOR: u32 = 300;

pub(super) fn eligible(plugins: &crate::plugins::set::PluginSet, config: &OcrConfig) -> bool {
    config.enabled
        && crate::plugins::registry::uses_stock_tesseract_profile(plugins, &config.backend)
        && config.auto_rotate.is_none()
        && !language_selects_vertical_psm(config)
        && config.pipeline.is_none()
        && !config.has_tuning_backend_options()
        && config.output_format.is_none()
        && config.preprocessing.is_none()
        && config.tesseract_config.as_ref().is_none_or(|tess| {
            tess.psm.is_none()
                && tess.output_format == crate::types::TesseractOutputFormat::Markdown
                && tess.enable_table_detection
        })
}

fn language_selects_vertical_psm(config: &OcrConfig) -> bool {
    // A *_vert language selects PSM5 even when the caller leaves psm unset. ~keep
    config
        .tesseract_languages()
        .iter()
        .flat_map(|language| language.split('+'))
        .any(|language| language.trim().to_ascii_lowercase().ends_with("_vert"))
}

pub(super) fn capture_words(config: &OcrConfig) -> OcrConfig {
    let mut config = config.clone();
    config.element_config = Some(OcrElementConfig {
        include_elements: true,
        min_level: OcrElementLevel::Word,
        ..Default::default()
    });
    config
}

pub(super) fn restore_elements(mut result: ExtractedDocument, requested: &OcrConfig) -> ExtractedDocument {
    result.ocr_elements = requested.select_public_elements(std::mem::take(&mut result.ocr_elements));
    result
}

pub(super) fn existing_osd_directory(config: &OcrConfig) -> Option<String> {
    existing_osd_directory_in(
        config,
        &TessdataEnv::from_process().for_model(config.effective_tessdata_model()),
    )
}

fn existing_osd_directory_in(config: &OcrConfig, environment: &TessdataEnv) -> Option<String> {
    let directory = existing_tessdata_dir_for(
        &config.tesseract_languages(),
        config.tessdata_path.as_deref(),
        environment,
    )?;
    // OSD must accompany the primary language models; do not silently switch traineddata roots.
    std::path::Path::new(&directory)
        .join("osd.traineddata")
        .is_file()
        .then_some(directory)
}

/// A primary read with nothing a replacement text-only read could drop.
pub(super) fn plain_primary(result: &ExtractedDocument) -> bool {
    result.tables.is_empty() && plain_primary_but_for_tables(result, false)
}

/// A primary that is plain except that it may hold tables: the garbage a page turned 180 degrees
/// formed. Only a page the recognition read proves is turned upside down may replace it. ~keep
pub(super) fn tabled_primary(result: &ExtractedDocument) -> bool {
    plain_primary_but_for_tables(result, true)
}

fn plain_primary_but_for_tables(result: &ExtractedDocument, tables_allowed: bool) -> bool {
    !result.content.trim().is_empty()
        && result.formulas.is_empty()
        && result.document.is_none()
        && result.elements.is_empty()
        && result.annotations.is_empty()
        && result.uris.is_empty()
        && result.form_fields.is_empty()
        && result.images.is_empty()
        && result
            .ocr_internal_document
            .as_ref()
            .is_none_or(|document| plain_internal_document(document, tables_allowed))
        && result
            .internal_document
            .as_ref()
            .is_none_or(|document| plain_internal_document(document, tables_allowed))
}

fn plain_internal_document(document: &InternalDocument, tables_allowed: bool) -> bool {
    document.images.is_empty()
        && (tables_allowed || document.tables.is_empty())
        && document.diagrams.is_empty()
        && document.relationships.is_empty()
        && document.uris.is_empty()
        && document.formulas.is_empty()
        && document.recorded_formulas.is_empty()
        && document.form_fields.is_empty()
        && document.children.as_ref().is_none_or(Vec::is_empty)
        && document.annotations.as_ref().is_none_or(Vec::is_empty)
        && document.revisions.as_ref().is_none_or(Vec::is_empty)
        && document.supplied_content.is_none()
        && document.elements.iter().all(plain_internal_element)
}

fn plain_internal_element(element: &InternalElement) -> bool {
    matches!(
        element.kind,
        ElementKind::Paragraph | ElementKind::OcrText { .. } | ElementKind::PageBreak
    ) && element.depth == 0
        && element.layer == crate::types::ContentLayer::Body
        && element.annotations.is_empty()
        && element.anchor.is_none()
        && element
            .attributes
            .as_ref()
            .is_none_or(|attributes| attributes.iter().all(|(name, value)| plain_ocr_attribute(name, value)))
}

fn plain_ocr_attribute(name: &str, value: &str) -> bool {
    use crate::ocr::hocr_parser::*;
    match name {
        HOCR_BOLD_FRACTION_ATTRIBUTE | HOCR_ITALIC_FRACTION_ATTRIBUTE => value.parse::<f64>().ok() == Some(0.0),
        HOCR_BLOCK_ID_ATTRIBUTE
        | HOCR_FONT_SIZE_ATTRIBUTE
        | HOCR_TEXT_ANGLE_ATTRIBUTE
        | HOCR_X_HEIGHT_ATTRIBUTE
        | HOCR_X_ASCENDERS_ATTRIBUTE
        | HOCR_X_DESCENDERS_ATTRIBUTE
        | HOCR_BASELINE_SLOPE_ATTRIBUTE
        | HOCR_BASELINE_CONST_ATTRIBUTE
        | HOCR_LINE_FONT_SIZES_ATTRIBUTE
        | HOCR_LINE_X_HEIGHTS_ATTRIBUTE
        | HOCR_FONT_NAME_ATTRIBUTE => true,
        // The merge of a sparse-text read with its second read records the first read's heading
        // text here; it is bookkeeping, not page text a replacement read could drop. ~keep
        crate::types::internal::OCR_HEADING_TEXT_ATTRIBUTE => true,
        _ => false,
    }
}

fn checked_words(result: &ExtractedDocument) -> Option<Vec<&OcrElement>> {
    checked_words_with(result, false)
}

/// A plain primary whose evidence words include every content token. The text filter that drops
/// dictionary-rejected words after recognition leaves more iterator words than the reported
/// count, so equality cannot hold; the extra words are a superset a protection check only
/// over-covers. The extras are capped at a quarter of the reported count so that a few retained
/// tokens never "cover" a long unrelated word list. The words of a merged second read are
/// evidence too.
#[cfg(auto_rotate)]
pub(super) fn primary_covers_output(result: &ExtractedDocument) -> bool {
    plain_primary(result)
        && checked_words_with(result, true).is_some_and(|words| merged_words(result, &words).is_some())
}

/// The content tokens that no iterator word of the primary counts, each backed by a word of the
/// merged second read. `None` when a content token has no evidence at all.
fn merged_words<'a>(result: &'a ExtractedDocument, words: &[&'a OcrElement]) -> Option<Vec<&'a str>> {
    let mut iterator_words = HashMap::new();
    for word in words {
        for token in word.text.split_whitespace() {
            *iterator_words.entry(token).or_insert(0usize) += 1;
        }
    }
    let mut second_read = HashMap::new();
    for element in second_read_elements(result) {
        for token in element.text.split_whitespace() {
            *second_read.entry(token).or_insert(0usize) += 1;
        }
    }
    let mut merged = Vec::new();
    for token in result.content.split_whitespace() {
        if take_occurrence(&mut iterator_words, token) {
            continue;
        }
        if !take_occurrence(&mut second_read, token) {
            return None;
        }
        merged.push(token);
    }
    Some(merged)
}

fn take_occurrence(inventory: &mut HashMap<&str, usize>, token: &str) -> bool {
    inventory
        .get_mut(token)
        .filter(|count| **count > 0)
        .map(|count| *count -= 1)
        .is_some()
}

/// The elements of the primary that a merged second read added or reworded.
fn second_read_elements(result: &ExtractedDocument) -> impl Iterator<Item = &InternalElement> {
    result
        .ocr_internal_document
        .iter()
        .flat_map(|document| document.elements.iter())
        .filter(|element| {
            element
                .attributes
                .as_ref()
                .is_some_and(|attributes| attributes.contains_key(crate::types::internal::OCR_HEADING_TEXT_ATTRIBUTE))
        })
}

/// The words a merged second read added to the primary, which a replacement read must keep.
/// Empty for a primary that holds no merged read. `None` when the evidence does not account for
/// the content.
fn words_to_keep(original: &ExtractedDocument) -> Option<Vec<&str>> {
    if second_read_elements(original).next().is_none() {
        return Some(Vec::new());
    }
    let words = checked_words_with(original, true)?;
    merged_words(original, &words)
}

fn checked_words_with(result: &ExtractedDocument, covering: bool) -> Option<Vec<&OcrElement>> {
    checked_words_in_frame(result, covering, processed_ocr_layout_dimensions(&result.metadata)?)
}

fn checked_words_in_frame(
    result: &ExtractedDocument,
    covering: bool,
    (width, height): (u32, u32),
) -> Option<Vec<&OcrElement>> {
    if result.content.len() > MAX_CERTIFICATE_TEXT_BYTES {
        return None;
    }
    let words = Some(result.ocr_elements.as_slice())
        .filter(|items| !items.is_empty())?
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .take(MAX_CERTIFICATE_WORDS + 1)
        .collect::<Vec<_>>();
    if words.is_empty()
        || words.len() > MAX_CERTIFICATE_WORDS
        || usize::try_from(selected_word_count(result)?)
            .ok()
            .is_none_or(|reported| {
                if covering {
                    reported > words.len() || (words.len() - reported).saturating_mul(MAX_EXTRA_RATIO) > reported
                } else {
                    reported != words.len()
                }
            })
        || words.iter().any(|word| {
            word.backend_metadata.get("backend").and_then(serde_json::Value::as_str) != Some("tesseract-iterator")
                || !word.confidence.recognition.is_finite()
                || !(0.0..=1.0).contains(&word.confidence.recognition)
                || !within_image(word, width, height)
        })
    {
        return None;
    }
    Some(words)
}

fn within_image(element: &OcrElement, width: u32, height: u32) -> bool {
    let (left, top, word_width, word_height) = element.geometry.to_aabb();
    word_width > 0
        && word_height > 0
        && left.checked_add(word_width).is_some_and(|right| right <= width)
        && top.checked_add(word_height).is_some_and(|bottom| bottom <= height)
}

pub(super) struct Candidate<'a> {
    pub(super) document: &'a ExtractedDocument,
    pub(super) processed_size: Option<(u32, u32)>,
}

#[cfg(test)]
impl<'a> Candidate<'a> {
    fn from_legacy(document: &'a ExtractedDocument) -> Self {
        Self {
            document,
            processed_size: processed_ocr_layout_dimensions(&document.metadata),
        }
    }
}

/// Whether the recognition-orientation read proves itself against the primary. `turned` says the
/// read proved the page not upright: a second read merged into the primary came from the same
/// misoriented raster, so its words are not words the read must keep.
pub(super) fn accepts_candidate(
    original: &ExtractedDocument,
    candidate: Candidate<'_>,
    thresholds: &OcrQualityThresholds,
    confidence: ConfidenceSemantics,
    config: &OcrConfig,
    allow_prose: bool,
    turned: bool,
) -> bool {
    accepts(
        original,
        candidate,
        thresholds,
        confidence,
        row_threshold(config),
        allow_prose,
        turned,
    )
}

/// Takes the accepted candidate, keeping the primary's warnings.
pub(super) fn adopt(original: ExtractedDocument, mut candidate: ExtractedDocument) -> ExtractedDocument {
    crate::core::diagnostics::dedup_extend_warnings(&mut candidate.processing_warnings, original.processing_warnings);
    candidate
}

fn row_threshold(config: &OcrConfig) -> f64 {
    config.tesseract_config.as_ref().map_or_else(
        || crate::types::TesseractConfig::default().table_row_threshold_ratio,
        |tess| tess.table_row_threshold_ratio,
    )
}

/// Words of a read with Markdown table syntax removed: cell pipes and the `---`/`:--:` rule row are
/// layout, not text, so a table read and a plain read of the same words agree.
fn agreement_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c.is_whitespace() || c == '|')
        .filter(|token| !token.is_empty() && !token.chars().all(|c| c == '-' || c == ':'))
}

/// Tokens of the recognition-orientation read, kept as witness text for a half-turn. Both reads use
/// the same engine and pixels; the witness is the first read of the unrotated raster, not an
/// independent engine.
pub(super) fn witness_tokens(candidate: &ExtractedDocument) -> Vec<String> {
    if candidate.content.len() > MAX_CERTIFICATE_TEXT_BYTES {
        return Vec::new();
    }
    agreement_tokens(&candidate.content)
        .take(MAX_CERTIFICATE_WORDS + 1)
        .map(str::to_owned)
        .collect()
}

/// A primary the half-turn pass could ever certify: more words or bytes than a certificate holds
/// can never be accepted.
pub(super) fn within_certificate_limits(result: &ExtractedDocument) -> bool {
    result.content.len() <= MAX_CERTIFICATE_TEXT_BYTES
        && result
            .content
            .split_whitespace()
            .take(MAX_CERTIFICATE_WORDS + 1)
            .count()
            <= MAX_CERTIFICATE_WORDS
}

/// Accepts a read of the half-turned raster once Tesseract's own layout analysis reported every text
/// block rotated 180 degrees. The words a merged second read added are garble from the misoriented
/// raster and are never required in the replacement. A prose replacement, or any replacement for a
/// primary that already holds tables, must still hold every token of the primary's confident words
/// (`keeps_confident_first_read`); a table replacing a plain primary owes it nothing. The replacement
/// must be a complete table whose every iterator word sits in exactly one cell, a table with
/// headings or ruled matter above or below it (`prose::complete_text`), or prose text that holds no
/// table (`upright_prose_text`), and the recognition-orientation read of the unrotated pixels (same
/// engine, same pixels) must agree with most of its tokens. Geometry is mirrored back into the
/// caller's frame. ~keep
#[cfg(test)]
pub(super) fn select_half_turned(
    original: ExtractedDocument,
    candidate: ExtractedDocument,
    thresholds: &OcrQualityThresholds,
    confidence: ConfidenceSemantics,
    config: &OcrConfig,
    witness: &[String],
) -> ExtractedDocument {
    select_half_turned_optional(&original, candidate, None, thresholds, confidence, config, witness).unwrap_or(original)
}

pub(super) fn select_half_turned_optional(
    original: &ExtractedDocument,
    mut candidate: ExtractedDocument,
    processed_size: Option<(u32, u32)>,
    thresholds: &OcrQualityThresholds,
    confidence: ConfidenceSemantics,
    config: &OcrConfig,
    witness: &[String],
) -> Option<ExtractedDocument> {
    let typed_frame = processed_size.filter(|&(width, height)| width > 0 && height > 0);
    let frame = typed_frame.or_else(|| processed_ocr_layout_dimensions(&candidate.metadata))?;
    let text = half_turned_text(
        original,
        &candidate,
        frame,
        thresholds,
        confidence,
        row_threshold(config),
    )?;
    let (width, height) = frame;
    if !corroborates(witness, &text) || mirror_half_turn(&mut candidate, width, height).is_none() {
        return None;
    }
    if typed_frame.is_some() && processed_ocr_layout_dimensions(&candidate.metadata) != Some(frame) {
        crate::ocr_receipt::set_processed_size(&mut candidate.metadata.additional, width, height);
    }
    crate::core::diagnostics::dedup_extend_warnings(
        &mut candidate.processing_warnings,
        original.processing_warnings.clone(),
    );
    Some(candidate)
}

/// More than half of the witness tokens occur in the text, each occurrence used once.
fn corroborates(witness: &[String], text: &str) -> bool {
    let mut inventory = HashMap::new();
    for token in agreement_tokens(text) {
        *inventory.entry(token).or_insert(0usize) += 1;
    }
    let agreed = witness
        .iter()
        .filter(|token| {
            inventory
                .get_mut(token.as_str())
                .filter(|count| **count > 0)
                .map(|count| *count -= 1)
                .is_some()
        })
        .count();
    agreed * 2 > witness.len()
}

fn mirror_half_turn(candidate: &mut ExtractedDocument, width: u32, height: u32) -> Option<()> {
    let geometry = |geometry: &crate::types::OcrBoundingGeometry| {
        let crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width: w,
            height: h,
        } = *geometry
        else {
            return None;
        };
        Some(crate::types::OcrBoundingGeometry::Rectangle {
            left: width.checked_sub(left.checked_add(w)?)?,
            top: height.checked_sub(top.checked_add(h)?)?,
            width: w,
            height: h,
        })
    };
    let mirror_box = |bbox: &mut BoundingBox| {
        *bbox = BoundingBox {
            x0: f64::from(width) - bbox.x1,
            y0: f64::from(height) - bbox.y1,
            x1: f64::from(width) - bbox.x0,
            y1: f64::from(height) - bbox.y0,
        };
    };
    for element in &mut candidate.ocr_elements {
        element.geometry = geometry(&element.geometry)?;
    }
    // The word boxes of the read and the words of its tables are parts of the turned raster. They are
    // not mirrored, so they leave, as after a turn that the backend made. The receipt of this read
    // says that the backend did not turn it: the retry turned the raster. ~keep
    crate::types::tables::forget_ocr_cell_words(&mut candidate.tables);
    for table in &mut candidate.tables {
        std::sync::Arc::make_mut(table)
            .bounding_box
            .iter_mut()
            .for_each(mirror_box);
    }
    for document in [
        candidate.ocr_internal_document.as_mut(),
        candidate.internal_document.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        document.ocr_word_lines.clear();
        for table in &mut document.tables {
            table.bounding_box.iter_mut().for_each(mirror_box);
        }
        for element in &mut document.elements {
            if element.ocr_rotation.is_some() {
                return None;
            }
            element.bbox.iter_mut().for_each(mirror_box);
            if let Some(value) = &element.ocr_geometry {
                element.ocr_geometry = Some(geometry(value)?);
            }
        }
    }
    Some(())
}

/// The text of an upright read that holds no table: its content is its evidence words in order, at least
/// half of those words carry a letter, and the median word box is at least a three-hundredth of the page.
/// The first read's words are not compared here; the caller checks the confident ones with
/// `keeps_confident_first_read`, and the witness read and its confidence decision guard against noise. ~keep
fn upright_prose_text(candidate: &ExtractedDocument, frame: (u32, u32)) -> Option<String> {
    let words = checked_words_in_frame(candidate, false, frame)?;
    let (width, height) = frame;
    let in_order = words
        .iter()
        .flat_map(|word| word.text.split_whitespace())
        .eq(candidate.content.split_whitespace());
    let lettered = words
        .iter()
        .filter(|word| word.text.chars().any(char::is_alphabetic))
        .count();
    let mut heights: Vec<u32> = words.iter().map(|word| word.geometry.to_aabb().3).collect();
    heights.sort_unstable();
    let median = heights.get(heights.len() / 2).copied().unwrap_or(0);
    let text_sized = median >= width.max(height) / PROSE_BOX_DIVISOR;
    (in_order && lettered * 2 >= words.len() && text_sized).then(|| candidate.content.clone())
}

fn half_turned_text(
    original: &ExtractedDocument,
    candidate: &ExtractedDocument,
    frame: (u32, u32),
    thresholds: &OcrQualityThresholds,
    confidence: ConfidenceSemantics,
    row_threshold: f64,
) -> Option<String> {
    if !tabled_primary(original)
        || !candidate.formulas.is_empty()
        || candidate.document.is_some()
        || !candidate.elements.is_empty()
        || checked_words_in_frame(candidate, false, frame).is_none()
        || processed_ocr_layout_dimensions(&original.metadata) != Some(frame)
    {
        return None;
    }
    let text = match complete_table_text(candidate, frame, row_threshold, table_matches_iterator_rows) {
        Some(text) => text,
        None if candidate.tables.is_empty() => upright_prose_text(candidate, frame)?,
        None => super::prose::complete_text_in_frame(candidate, row_threshold, 0, frame).map(|(text, _)| text)?,
    };
    // A table replacing a plain primary keeps the earlier rule that it owes nothing to the first read, so
    // a caption outside the table may go. Prose, and any replacement of a primary that holds tables, still
    // owe the confident words. ~keep
    if (candidate.tables.is_empty() || !original.tables.is_empty())
        && !keeps_confident_first_read(original, &text, thresholds)
    {
        return None;
    }
    let mean = mean_text_conf_of(&candidate.metadata.additional);
    let noise = ocr_recognition_noise_decision(&text, thresholds, confidence, mean);
    (!noise.low_confidence && !noise.fragmented_noise && mean.is_some()).then_some(text)
}

/// Every token of each confident first-read word occurs in `text`, each occurrence used once. Words found
/// only in the merged second read are not required.
fn keeps_confident_first_read(original: &ExtractedDocument, text: &str, thresholds: &OcrQualityThresholds) -> bool {
    let Some(words) = checked_words(original) else {
        return false;
    };
    let minimum_length = thresholds.min_meaningful_word_len.min(MIN_UNIT_LETTERS);
    let mut inventory = HashMap::new();
    for token in text.split_whitespace() {
        *inventory.entry(token).or_insert(0usize) += 1;
    }
    words
        .into_iter()
        .filter(|word| protected(word, thresholds, minimum_length))
        .flat_map(|word| word.text.split_whitespace())
        .all(|token| take_occurrence(&mut inventory, token))
}

fn accepts(
    original: &ExtractedDocument,
    candidate: Candidate<'_>,
    thresholds: &OcrQualityThresholds,
    confidence: ConfidenceSemantics,
    row_threshold: f64,
    allow_prose: bool,
    turned: bool,
) -> bool {
    let Candidate {
        document: candidate,
        processed_size,
    } = candidate;
    let Some(dimensions) = processed_size else {
        return false;
    };
    let primary_allowed = plain_primary(original) || (turned && tabled_primary(original));
    if !(primary_allowed && checked_words(original).is_some())
        || !candidate.formulas.is_empty()
        || processed_ocr_layout_dimensions(&original.metadata) != Some(dimensions)
    {
        return false;
    }
    let Some(candidate_words) = checked_words_in_frame(candidate, false, dimensions) else {
        return false;
    };
    let proof = if allow_prose && candidate.tables.is_empty() {
        prose::complete_region(original, candidate, dimensions, thresholds)
            .map(|bbox| (Cow::Borrowed(candidate.content.as_str()), bbox))
    } else {
        candidate_table_proof(candidate, row_threshold, dimensions).map(|(text, bbox)| (Cow::Owned(text), bbox))
    };
    let Some((text, bbox)) = proof else {
        return false;
    };
    let mean = mean_text_conf_of(&candidate.metadata.additional);
    let noise = ocr_recognition_noise_decision(&text, thresholds, confidence, mean);
    !noise.low_confidence
        && !noise.fragmented_noise
        && mean.is_some()
        && retains_primary(original, &candidate_words, &text, bbox, thresholds, turned)
}

/// Proves one table candidate in its upright reading frame, deriving its rotation from the table
/// words once and using it to project prose around the table as well.
fn candidate_table_proof(
    candidate: &ExtractedDocument,
    row_threshold: f64,
    dimensions: (u32, u32),
) -> Option<(String, BoundingBox)> {
    let (table, bbox) = single_table(candidate, dimensions)?;
    let elements = Some(candidate.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    let angle = matching_original_angle(&table.cells, elements, bbox, row_threshold, dimensions)?;
    if let Some(text) = complete_table_text(
        candidate,
        dimensions,
        row_threshold,
        |cells, elements, bbox, threshold| matches_original_at(cells, elements, bbox, threshold, dimensions, angle),
    ) {
        return Some((text, bbox));
    }
    super::prose::complete_text_in_frame(candidate, row_threshold, angle, dimensions)
}

fn retains_primary(
    original: &ExtractedDocument,
    candidate_words: &[&OcrElement],
    text: &str,
    bbox: BoundingBox,
    thresholds: &OcrQualityThresholds,
    turned: bool,
) -> bool {
    let Some(words) = checked_words(original) else {
        return false;
    };
    if turned && !original.tables.is_empty() {
        return true;
    }
    let merged = if turned {
        Vec::new()
    } else {
        let Some(merged) = words_to_keep(original) else {
            return false;
        };
        merged
    };
    let mut claimed = HashSet::new();
    let minimum_length = thresholds.min_meaningful_word_len.min(MIN_UNIT_LETTERS);
    let mut inventory = HashMap::new();
    for token in text.split_whitespace() {
        *inventory.entry(token).or_insert(0usize) += 1;
    }
    for word in words
        .into_iter()
        .filter(|word| protected(word, thresholds, minimum_length))
    {
        if !claim_occurrence(word, candidate_words, bbox, &mut claimed) {
            return false;
        }
        for token in word.text.split_whitespace() {
            let Some(count) = inventory.get_mut(token).filter(|count| **count > 0) else {
                return false;
            };
            *count -= 1;
        }
    }
    merged.into_iter().all(|token| take_occurrence(&mut inventory, token))
}

pub(super) fn protected(word: &OcrElement, thresholds: &OcrQualityThresholds, minimum_length: usize) -> bool {
    word.confidence.recognition * 100.0 >= thresholds.min_ocr_mean_confidence
        && word.text.split_whitespace().any(|token| {
            token.chars().any(|character| character.is_numeric())
                || token.chars().filter(|character| character.is_alphabetic()).count() >= minimum_length
        })
}

fn claim_occurrence(
    primary: &OcrElement,
    candidate: &[&OcrElement],
    bbox: BoundingBox,
    claimed: &mut HashSet<usize>,
) -> bool {
    if !region_contains(primary, bbox) {
        return false;
    }
    let mut matches = candidate.iter().enumerate().filter(|(_, word)| {
        primary.page_number == word.page_number
            && primary.text.split_whitespace().eq(word.text.split_whitespace())
            && same_occurrence(primary, word)
    });
    let Some((index, _)) = matches.next() else {
        return false;
    };
    matches.next().is_none() && claimed.insert(index)
}

fn region_contains(element: &OcrElement, bbox: BoundingBox) -> bool {
    let (left, top, width, height) = element.geometry.to_aabb();
    f64::from(left) >= bbox.x0
        && f64::from(top) >= bbox.y0
        && f64::from(left) + f64::from(width) <= bbox.x1
        && f64::from(top) + f64::from(height) <= bbox.y1
}

fn same_occurrence(left: &OcrElement, right: &OcrElement) -> bool {
    let rectangle = |element: &OcrElement| {
        let (left, top, width, height) = element.geometry.to_aabb();
        BoundingBox {
            x0: f64::from(left),
            y0: f64::from(top),
            x1: f64::from(left) + f64::from(width),
            y1: f64::from(top) + f64::from(height),
        }
    };
    let contains_center = |outer: BoundingBox, inner: BoundingBox| {
        (outer.x0..=outer.x1).contains(&((inner.x0 + inner.x1) / 2.0))
            && (outer.y0..=outer.y1).contains(&((inner.y0 + inner.y1) / 2.0))
    };
    let (left, right) = (rectangle(left), rectangle(right));
    contains_center(left, right) && contains_center(right, left)
}

/// Iterator words of the table itself in source geometry: prose words outside the table's frame
/// are not table evidence for the rotation proof.
fn table_original_words(elements: &[OcrElement], bbox: BoundingBox) -> Option<Vec<HocrWord>> {
    let mut words = Vec::new();
    for element in elements.iter().filter(|element| element.level == OcrElementLevel::Word) {
        let (left, top, width, height) = element.geometry.to_aabb();
        let center_x = f64::from(left) + f64::from(width) / 2.0;
        let center_y = f64::from(top) + f64::from(height) / 2.0;
        if !(bbox.x0..=bbox.x1).contains(&center_x) || !(bbox.y0..=bbox.y1).contains(&center_y) {
            continue;
        }
        words.push(iterator_word(element, bbox)?);
        if words.len() > MAX_CERTIFICATE_WORDS {
            return None;
        }
    }
    Some(words)
}

fn matching_original_angle(
    cells: &[Vec<String>],
    elements: &[OcrElement],
    bbox: BoundingBox,
    threshold: f64,
    dimensions: (u32, u32),
) -> Option<u16> {
    let words = table_original_words(elements, bbox)?;
    let mut matched = None;
    for angle in [90, 180, 270] {
        if matches_original_projected(cells, elements, &words, threshold, dimensions, angle) {
            if matched.is_some() {
                return None;
            }
            matched = Some(angle);
        }
    }
    matched
}

fn matches_original_projected(
    cells: &[Vec<String>],
    elements: &[OcrElement],
    words: &[HocrWord],
    threshold: f64,
    dimensions: (u32, u32),
    angle: u16,
) -> bool {
    let Some(mut projected) = words
        .iter()
        .map(|word| project_word(word, dimensions, angle))
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if table_matches_words(cells, &projected, threshold) {
        return true;
    }
    let line_keys = std::cell::OnceCell::new();
    let Some(keys) = line_keys.get_or_init(|| iterator_line_keys(elements, words)).as_deref() else {
        return false;
    };
    put_line_words_on_one_band(&mut projected, keys);
    table_matches_words(cells, &projected, threshold)
}

fn matches_original_at(
    cells: &[Vec<String>],
    elements: &[OcrElement],
    bbox: BoundingBox,
    threshold: f64,
    dimensions: (u32, u32),
    angle: u16,
) -> bool {
    let Some(words) = table_original_words(elements, bbox) else {
        return false;
    };
    matches_original_projected(cells, elements, &words, threshold, dimensions, angle)
}

#[cfg(test)]
fn matches_original_frame(
    cells: &[Vec<String>],
    elements: &[OcrElement],
    bbox: BoundingBox,
    threshold: f64,
    dimensions: (u32, u32),
) -> bool {
    matching_original_angle(cells, elements, bbox, threshold, dimensions).is_some()
}

// Iterator line elements are emitted in reading order from native line starts. Require their
// text and union boxes to account for every raw word before borrowing the TSV line-band rule. ~keep
fn iterator_line_keys(elements: &[OcrElement], words: &[HocrWord]) -> Option<Vec<Option<usize>>> {
    let mut keys = Vec::with_capacity(words.len());
    for (index, line) in elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Line)
        .enumerate()
    {
        if line.backend_metadata.get("backend")?.as_str()? != "tesseract-iterator" {
            return None;
        }
        let mut tokens = line.text.split_whitespace().peekable();
        let start = keys.len();
        while tokens.peek().is_some() {
            let word = words.get(keys.len())?;
            for token in word.text.split_whitespace() {
                if tokens.next()? != token {
                    return None;
                }
            }
            keys.push(Some(index));
        }
        let members = &words[start..keys.len()];
        if !iterator_line_box_matches(line, members) {
            return None;
        }
    }
    (keys.len() == words.len()).then_some(keys)
}

fn iterator_line_box_matches(line: &OcrElement, words: &[HocrWord]) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let (left, top, right, bottom) = words.iter().fold(
        (
            first.left,
            first.top,
            first.left.saturating_add(first.width),
            first.top.saturating_add(first.height),
        ),
        |(left, top, right, bottom), word| {
            (
                left.min(word.left),
                top.min(word.top),
                right.max(word.left.saturating_add(word.width)),
                bottom.max(word.top.saturating_add(word.height)),
            )
        },
    );
    line.geometry.to_aabb() == (left, top, right - left, bottom - top)
}

fn project_word(word: &HocrWord, dimensions: (u32, u32), angle: u16) -> Option<HocrWord> {
    let (width, height) = dimensions;
    let right = word.left.checked_add(word.width)?;
    let bottom = word.top.checked_add(word.height)?;
    if word.width == 0 || word.height == 0 || right > width || bottom > height {
        return None;
    }
    let (left, top, width, height) = match angle {
        90 => (height - bottom, word.left, word.height, word.width),
        180 => (width - right, height - bottom, word.width, word.height),
        270 => (word.top, width - right, word.height, word.width),
        _ => return None,
    };
    Some(HocrWord {
        left,
        top,
        width,
        height,
        ..word.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(tokens: &[&str]) -> ExtractedDocument {
        let mut result = super::super::tests::table_candidate();
        result.tables.clear();
        result.content = tokens.join(" ");
        let geometry = sideways_candidate().ocr_elements;
        let template = geometry[0].clone();
        result.ocr_elements = tokens
            .iter()
            .map(|token| OcrElement {
                text: (*token).into(),
                confidence: crate::types::OcrConfidence {
                    recognition: 0.99,
                    detection: None,
                },
                ..geometry
                    .iter()
                    .find(|word| word.text == *token)
                    .unwrap_or(&template)
                    .clone()
            })
            .collect();
        result
            .metadata
            .additional
            .insert("word_count".into(), tokens.len().into());
        result
    }

    #[test]
    fn a_merged_second_read_leaves_the_primary_plain() {
        let mut result = primary(&["alpha", "bravo"]);
        let mut element = InternalElement::text(ElementKind::Paragraph, "alpha bravo", 0);
        element.attributes = Some(
            [(
                crate::types::internal::OCR_HEADING_TEXT_ATTRIBUTE.to_owned(),
                String::new(),
            )]
            .into_iter()
            .collect(),
        );
        let mut document = InternalDocument::new("ocr");
        document.push_element(element);
        result.ocr_internal_document = Some(document);
        assert!(plain_primary(&result));
    }

    fn merged_primary(content: &str, second_read: &str) -> ExtractedDocument {
        let mut result = primary(&["alpha", "bravo"]);
        result.content = content.into();
        let mut element = InternalElement::text(ElementKind::Paragraph, second_read, 0);
        element.attributes = Some(
            [(
                crate::types::internal::OCR_HEADING_TEXT_ATTRIBUTE.to_owned(),
                String::new(),
            )]
            .into_iter()
            .collect(),
        );
        let mut document = InternalDocument::new("ocr");
        document.push_element(element);
        result.ocr_internal_document = Some(document);
        result
    }

    #[test]
    #[cfg(auto_rotate)]
    fn a_word_beyond_the_iterator_words_needs_the_evidence_of_a_merged_second_read() {
        let mut result = primary(&["alpha", "bravo"]);
        result.content = "alpha bravo charlie".into();
        assert!(!primary_covers_output(&result));
        assert!(primary_covers_output(&merged_primary(
            "alpha bravo charlie",
            "alpha bravo charlie"
        )));
        assert!(
            !primary_covers_output(&merged_primary("alpha bravo charlie", "alpha bravo delta")),
            "the second read must hold the word itself"
        );
    }

    #[test]
    fn the_words_a_merged_second_read_added_are_the_words_a_replacement_read_keeps() {
        let merged = merged_primary("alpha bravo charlie", "alpha bravo charlie");
        assert_eq!(words_to_keep(&merged), Some(vec!["charlie"]));
        assert_eq!(
            words_to_keep(&primary(&["alpha", "bravo"])),
            Some(Vec::new()),
            "an unmerged primary adds no words to keep"
        );
        assert_eq!(
            words_to_keep(&merged_primary(
                "alpha bravo charlie unexplained",
                "alpha bravo charlie"
            )),
            None,
            "a content word that no evidence explains leaves nothing to keep"
        );
    }

    fn sideways_candidate() -> ExtractedDocument {
        let mut candidate = super::super::tests::table_candidate();
        candidate
            .metadata
            .additional
            .remove(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY);
        candidate
            .metadata
            .additional
            .remove(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY);
        for word in &mut candidate.ocr_elements {
            let (left, top, width, height) = word.geometry.to_aabb();
            word.geometry = crate::types::OcrBoundingGeometry::Rectangle {
                left: top,
                top: 200 - left - width,
                width: height,
                height: width,
            };
        }
        std::sync::Arc::make_mut(&mut candidate.tables[0]).bounding_box = Some(BoundingBox {
            x0: 40.0,
            y0: 20.0,
            x1: 160.0,
            y1: 180.0,
        });
        candidate
    }

    fn iterator_word_element(
        text: &str,
        (left, top, width, height): (u32, u32, u32, u32),
        confidence: f64,
    ) -> OcrElement {
        OcrElement {
            text: text.into(),
            level: OcrElementLevel::Word,
            geometry: crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            },
            confidence: crate::types::OcrConfidence {
                recognition: confidence,
                detection: None,
            },
            backend_metadata: std::collections::HashMap::from([("backend".into(), "tesseract-iterator".into())]),
            ..Default::default()
        }
    }

    fn upright_heading_candidate() -> ExtractedDocument {
        let mut candidate = super::super::tests::table_candidate();
        let markdown = crate::table_to_markdown(&candidate.tables[0]);
        candidate.content = format!("Ledger Summary\n\n{markdown}");
        let words = &mut candidate.ocr_elements;
        words.push(iterator_word_element("Ledger", (30, 10, 30, 10), 0.95));
        words.push(iterator_word_element("Summary", (65, 10, 35, 10), 0.95));
        candidate.metadata.additional.insert("word_count".into(), 11.into());
        candidate
    }

    fn rotate_candidate_to_raster(candidate: &ExtractedDocument, angle: u16) -> ExtractedDocument {
        let mut candidate = candidate.clone();
        let rotate_rect = |(left, top, width, height): (u32, u32, u32, u32)| match angle {
            90 => (top, 200 - left - width, height, width),
            180 => (200 - left - width, 200 - top - height, width, height),
            270 => (200 - top - height, left, height, width),
            _ => (left, top, width, height),
        };
        for element in &mut candidate.ocr_elements {
            let (left, top, width, height) = element.geometry.to_aabb();
            let (left, top, width, height) = rotate_rect((left, top, width, height));
            element.geometry = crate::types::OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            };
        }
        for table in &mut candidate.tables {
            let bbox = table.bounding_box.unwrap();
            let (x0, y0, x1, y1) = match angle {
                90 => (bbox.y0, 200.0 - bbox.x1, bbox.y1, 200.0 - bbox.x0),
                180 => (200.0 - bbox.x1, 200.0 - bbox.y1, 200.0 - bbox.x0, 200.0 - bbox.y0),
                270 => (200.0 - bbox.y1, bbox.x0, 200.0 - bbox.y0, bbox.x1),
                _ => (bbox.x0, bbox.y0, bbox.x1, bbox.y1),
            };
            std::sync::Arc::make_mut(table).bounding_box = Some(BoundingBox { x0, y0, x1, y1 });
        }
        candidate
    }

    fn primary_in_raster(candidate: &ExtractedDocument, token: &str) -> ExtractedDocument {
        let mut original = primary(&[token]);
        let geometry = candidate
            .ocr_elements
            .iter()
            .find(|element| element.text == token)
            .expect("candidate retains the token")
            .geometry
            .clone();
        original.ocr_elements[0].geometry = geometry;
        original
    }

    fn select(
        original: ExtractedDocument,
        candidate: ExtractedDocument,
        thresholds: &OcrQualityThresholds,
        confidence: ConfidenceSemantics,
        config: &OcrConfig,
        allow_prose: bool,
    ) -> ExtractedDocument {
        if accepts_candidate(
            &original,
            Candidate::from_legacy(&candidate),
            thresholds,
            confidence,
            config,
            allow_prose,
            false,
        ) {
            adopt(original, candidate)
        } else {
            original
        }
    }

    fn accepted(primary: &ExtractedDocument, candidate: &ExtractedDocument) -> bool {
        accepted_with(primary, candidate, false)
    }

    fn accepted_with(primary: &ExtractedDocument, candidate: &ExtractedDocument, turned: bool) -> bool {
        accepts(
            primary,
            Candidate::from_legacy(candidate),
            &OcrQualityThresholds::default(),
            ConfidenceSemantics::Legibility { scale_max: 100.0 },
            0.5,
            false,
            turned,
        )
    }

    /// The primary of a sideways page whose merged second read added `ghost`: the second read
    /// saw the page in the wrong orientation, so no upright read holds that word.
    fn primary_with_second_read_word(ghost: &str) -> ExtractedDocument {
        let mut original = primary(&["N", "+", "©"]);
        original.content = format!("N + © {ghost}");
        let mut element = InternalElement::text(ElementKind::Paragraph, ghost, 0);
        element.attributes = Some(
            [(
                crate::types::internal::OCR_HEADING_TEXT_ATTRIBUTE.to_owned(),
                String::new(),
            )]
            .into_iter()
            .collect(),
        );
        let mut document = InternalDocument::new("ocr");
        document.push_element(element);
        original.ocr_internal_document = Some(document);
        original
    }

    #[test]
    fn a_read_that_proves_the_page_turned_does_not_owe_the_words_of_a_merged_second_read() {
        let original = primary_with_second_read_word("UOISJOAUOD");
        assert!(
            !accepted_with(&original, &sideways_candidate(), false),
            "without the proof the merged word is a word to keep"
        );
        assert!(
            accepted_with(&original, &sideways_candidate(), true),
            "the second read came from the misoriented raster"
        );
    }

    #[test]
    fn a_recognition_candidate_uses_the_native_frame_or_the_legacy_projection() {
        let original = primary_with_second_read_word("UOISJOAUOD");
        let mut candidate = sideways_candidate();
        let accepts_read = |candidate: Candidate<'_>| {
            accepts(
                &original,
                candidate,
                &OcrQualityThresholds::default(),
                ConfidenceSemantics::Legibility { scale_max: 100.0 },
                0.5,
                false,
                true,
            )
        };
        let width = crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY;
        let height = crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY;
        candidate.metadata.additional.remove(width);
        candidate.metadata.additional.remove(height);
        assert!(accepts_read(Candidate {
            document: &candidate,
            processed_size: Some((200, 200)),
        }));
        assert!(!accepts_read(Candidate {
            document: &candidate,
            processed_size: Some((199, 200)),
        }));
        assert!(!accepts_read(Candidate::from_legacy(&candidate)));

        candidate.metadata.additional.insert(width.into(), 200.0.into());
        candidate.metadata.additional.insert(height.into(), 200.0.into());
        assert!(accepts_read(Candidate::from_legacy(&candidate)));
    }

    #[test]
    fn a_page_turned_proof_still_keeps_the_confident_words_of_the_first_read() {
        let mut original = primary_with_second_read_word("UOISJOAUOD");
        original.content = "Caption + © UOISJOAUOD".into();
        original.ocr_elements[0].text = "Caption".into();
        assert!(!accepted_with(&original, &sideways_candidate(), true));
    }

    #[test]
    fn a_replacement_read_judged_fragmented_noise_alone_is_refused() {
        // The same read and the same mean confidence: only the fragmented-word limit differs.
        let original = primary_with_second_read_word("UOISJOAUOD");
        let candidate = sideways_candidate();
        let accepts_with = |thresholds: &OcrQualityThresholds| {
            accepts(
                &original,
                Candidate::from_legacy(&candidate),
                thresholds,
                ConfidenceSemantics::Legibility { scale_max: 100.0 },
                0.5,
                false,
                true,
            )
        };
        assert!(
            accepts_with(&OcrQualityThresholds::default()),
            "the read passes every other check"
        );
        let strict = OcrQualityThresholds {
            min_words_for_ocr_output_check: 0,
            max_ocr_output_fragmented_word_ratio: 0.0,
            ..OcrQualityThresholds::default()
        };
        assert!(
            !accepts_with(&strict),
            "a fragmented read is refused though its confidence passes"
        );
    }

    fn half_turned(original: ExtractedDocument, candidate: ExtractedDocument) -> ExtractedDocument {
        let witness = witness_tokens(&candidate);
        half_turned_with(original, candidate, &witness)
    }

    fn half_turned_with(
        original: ExtractedDocument,
        candidate: ExtractedDocument,
        witness: &[String],
    ) -> ExtractedDocument {
        select_half_turned(
            original,
            candidate,
            &OcrQualityThresholds::default(),
            ConfidenceSemantics::Legibility { scale_max: 100.0 },
            &OcrConfig::default(),
            witness,
        )
    }

    #[test]
    fn half_turned_read_replaces_an_inverted_primary_with_geometry_in_the_callers_frame() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let mut candidate = super::super::tests::table_candidate();
        let table_box = BoundingBox {
            x0: 20.0,
            y0: 40.0,
            x1: 190.0,
            y1: 160.0,
        };
        std::sync::Arc::make_mut(&mut candidate.tables[0]).bounding_box = Some(table_box);
        let mut internal = InternalDocument::new("ocr");
        internal.tables.push(candidate.tables[0].as_ref().clone());
        let mut element = InternalElement::text(ElementKind::Paragraph, "Cash", 0);
        element.bbox = Some(table_box);
        element.ocr_geometry = Some(crate::types::OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 40,
            width: 30,
            height: 10,
        });
        internal.elements.push(element);
        candidate.ocr_internal_document = Some(internal);
        let upright = candidate.ocr_elements.clone();
        // The primary's confident "Caption" is absent from the table; an upright page would protect it.
        let original = primary(&["Cash", "Caption"]);
        assert!(!accepted(&original, &sideways_candidate()));
        let selected = half_turned(original, candidate.clone());
        assert_eq!(selected.tables[0].cells, candidate.tables[0].cells);
        let mirrored = BoundingBox {
            x0: 10.0,
            y0: 40.0,
            x1: 180.0,
            y1: 160.0,
        };
        assert_eq!(selected.tables[0].bounding_box, Some(mirrored));
        let internal = selected.ocr_internal_document.unwrap();
        assert_eq!(internal.tables[0].bounding_box, Some(mirrored));
        assert_eq!(internal.elements[0].bbox, Some(mirrored));
        assert_eq!(
            internal.elements[0].ocr_geometry.as_ref().unwrap().to_aabb(),
            (150, 150, 30, 10)
        );
        for (back, word) in selected.ocr_elements.iter().zip(&upright) {
            let (left, top, width, height) = word.geometry.to_aabb();
            assert_eq!(
                back.geometry.to_aabb(),
                (200 - left - width, 200 - top - height, width, height)
            );
        }
    }

    #[test]
    fn half_turned_read_uses_the_typed_frame_when_metadata_disagrees() {
        let original = primary(&["Cash", "Caption"]);
        let mut candidate = super::super::tests::table_candidate();
        let witness = witness_tokens(&candidate);
        let expected = half_turned(original.clone(), candidate.clone());
        crate::ocr_receipt::set_processed_size(&mut candidate.metadata.additional, 20, 20);

        let select = |processed_size| {
            select_half_turned_optional(
                &original,
                candidate.clone(),
                processed_size,
                &OcrQualityThresholds::default(),
                ConfidenceSemantics::Legibility { scale_max: 100.0 },
                &OcrConfig::default(),
                &witness,
            )
        };
        assert!(select(None).is_none());
        let selected = select(Some((200, 200))).expect("the typed frame certifies the mirrored table");
        assert_eq!(selected.tables[0].bounding_box, expected.tables[0].bounding_box);
        assert_eq!(processed_ocr_layout_dimensions(&selected.metadata), Some((200, 200)));
    }

    #[test]
    fn half_turned_read_needs_the_unrotated_read_to_agree_with_most_of_its_text() {
        let candidate = super::super::tests::table_candidate();
        let original = primary(&["Cash", "Caption"]);
        let mut witness = witness_tokens(&candidate);
        assert_eq!(
            half_turned_with(original.clone(), candidate.clone(), &witness)
                .tables
                .len(),
            1
        );
        let kept = witness.len() / 2 + 1;
        for token in witness.iter_mut().skip(kept) {
            *token = "other".into();
        }
        assert_eq!(
            half_turned_with(original.clone(), candidate.clone(), &witness)
                .tables
                .len(),
            1
        );
        witness[kept - 1] = "other".into();
        for refused in [witness, Vec::new(), vec!["other".to_string(); 9]] {
            let kept_primary = half_turned_with(original.clone(), candidate.clone(), &refused);
            assert_eq!(kept_primary.content, original.content);
        }
    }

    #[test]
    fn mirroring_refuses_geometry_outside_the_processed_frame_or_not_a_rectangle() {
        let mut candidate = super::super::tests::table_candidate();
        assert!(mirror_half_turn(&mut candidate.clone(), 10, 10).is_none());
        candidate.ocr_elements[0].geometry = crate::types::OcrBoundingGeometry::Quadrilateral {
            points: vec![crate::types::OcrPoint { x: 0, y: 0 }; 4],
        };
        assert!(mirror_half_turn(&mut candidate, 200, 200).is_none());
    }

    #[test]
    fn mirroring_forgets_the_word_boxes_and_the_words_of_the_tables() {
        // The word boxes of the read and the words of its tables are parts of the turned raster. The
        // half-turn mirrors the table boxes and the elements, and these would stay where they were.
        let mut candidate = super::super::tests::table_candidate();
        let word = crate::types::OcrCellWord {
            text: "Cash".into(),
            bounds: [6553, 13107, 19660, 16383],
        };
        std::sync::Arc::make_mut(&mut candidate.tables[0]).ocr_read =
            crate::types::TableOcrRead(Some(std::sync::Arc::new(crate::types::OcrTableRead {
                cell_words: vec![word],
                cell_words_complete: true,
                ..Default::default()
            })));
        let mut document = crate::types::internal::InternalDocument::new("ocr");
        document.ocr_word_lines.push(vec![crate::types::internal::OcrWordBox {
            text: "Cash".into(),
            bounds: [0.1, 0.2, 0.3, 0.25],
        }]);
        candidate.ocr_internal_document = Some(document);

        assert!(mirror_half_turn(&mut candidate, 200, 200).is_some());

        let read = candidate.tables[0].ocr_read.0.as_deref().expect("the record stays");
        assert!(read.cell_words.is_empty() && !read.cell_words_complete);
        assert!(candidate.ocr_internal_document.unwrap().ocr_word_lines.is_empty());
    }

    #[test]
    fn a_turned_candidate_replaces_a_garbled_table_primary() {
        let mut original = super::super::tests::table_candidate();
        std::sync::Arc::make_mut(&mut original.tables[0]).cells[0][0] = "garbled".into();
        original.content = "garbled 100 31,290 Rent 107 77,078 Fuel 114 71,433".into();
        original.metadata.additional.insert("mean_text_conf".into(), 10.into());
        assert!(
            accepted_with(&original, &sideways_candidate(), true),
            "the upright table replaces a garbled table read of the same turned page"
        );
    }

    #[test]
    fn a_turned_table_primary_does_not_owe_its_garbled_words() {
        let mut original = super::super::tests::table_candidate();
        std::sync::Arc::make_mut(&mut original.tables[0]).cells[0][0] = "garbled".into();
        original.content = "garbled 100 31,290 Rent 107 77,078 Fuel 114 71,433".into();
        original.ocr_elements[0].text = "garbled".into();
        assert!(accepted_with(&original, &sideways_candidate(), true));
    }

    #[test]
    fn half_turned_read_keeps_the_primary_unless_the_table_is_complete_and_exact() {
        let original = primary(&["Cash", "Caption"]);
        let candidate = super::super::tests::table_candidate();
        let mut cases = Vec::new();
        let mut changed = candidate.clone();
        std::sync::Arc::make_mut(&mut changed.tables[0]).cells[0][1] = "31,299".into();
        changed.content = changed.content.replace("31,290", "31,299");
        cases.push(changed);
        let mut changed = candidate.clone();
        changed.content.push_str(" Caption outside the table");
        cases.push(changed);
        let mut changed = candidate.clone();
        changed.tables.clear();
        cases.push(changed);
        let mut changed = candidate.clone();
        changed.metadata.additional.insert("mean_text_conf".into(), 10.into());
        cases.push(changed);
        let mut changed = candidate.clone();
        changed.metadata.additional.remove("mean_text_conf");
        cases.push(changed);
        for changed in cases {
            assert_eq!(half_turned(original.clone(), changed).content, original.content);
        }
        let mut rich = original.clone();
        rich.tables = candidate.tables.clone();
        assert_eq!(
            half_turned(rich.clone(), candidate.clone()).content,
            rich.content,
            "a table-bearing first read keeps its confident `Caption`, which the upright table omits"
        );
        let mut without_caption = primary(&["Cash"]);
        without_caption.tables = candidate.tables.clone();
        let replaced = half_turned(without_caption, candidate.clone());
        assert_eq!(replaced.content, candidate.content);
    }

    #[test]
    fn unrotated_pixels_require_exact_non_upright_rows_and_complete_table_content() {
        let original = primary(&["Cash", "100", "31,290"]);
        let candidate = sideways_candidate();
        assert!(accepted(&original, &candidate));
        assert!(!accepted(&original, &super::super::tests::table_candidate()));
        let mut changed = candidate.clone();
        std::sync::Arc::make_mut(&mut changed.tables[0]).cells[0][1] = "31,299".into();
        changed.content = changed.content.replace("31,290", "31,299");
        assert!(!accepted(&original, &changed));
        let mut changed = candidate.clone();
        changed.content.push_str(" Caption outside the table");
        assert!(!accepted(&original, &changed));
        let mut changed = candidate.clone();
        changed.tables.push(candidate.tables[0].clone());
        assert!(!accepted(&original, &changed));
    }

    #[test]
    fn a_sideways_or_half_turned_candidate_with_a_heading_is_accepted() {
        let upright = upright_heading_candidate();
        for angle in [90, 180, 270] {
            let candidate = rotate_candidate_to_raster(&upright, angle);
            let original = primary_in_raster(&candidate, "Cash");
            for turned in [false, true] {
                assert!(
                    accepted_with(&original, &candidate, turned),
                    "a {angle}-degree candidate keeps its heading above the table (turned: {turned})"
                );
            }
        }
    }

    #[test]
    fn a_proved_heading_outside_the_table_region_keeps_the_confident_primary_word() {
        let upright = upright_heading_candidate();
        for angle in [90, 180, 270] {
            let candidate = rotate_candidate_to_raster(&upright, angle);
            let original = primary_in_raster(&candidate, "Ledger");
            let table_bbox = candidate.tables[0].bounding_box.unwrap();
            assert!(
                !region_contains(&original.ocr_elements[0], table_bbox),
                "{angle}-degree heading lies outside the table alone"
            );
            assert!(
                accepted(&original, &candidate),
                "{angle}-degree candidate keeps the confident primary heading"
            );
        }
    }

    #[test]
    fn counterclockwise_table_certifies_an_overlapping_mark_on_its_iterator_line() {
        let word = |text: &str, left: u32, top: u32, width: u32, height: u32| {
            OcrElement::new(
                text,
                crate::types::OcrBoundingGeometry::Rectangle {
                    left: 400 - top - height,
                    top: left,
                    width: height,
                    height: width,
                },
                crate::types::OcrConfidence {
                    recognition: 0.95,
                    detection: None,
                },
            )
            .with_level(OcrElementLevel::Word)
            .with_metadata("backend", "tesseract-iterator".into())
        };
        let words = vec![
            (0, word("Travel", 20, 38, 48, 30)),
            (1, word("_", 100, 71, 2, 2)),
            (1, word("31,026", 120, 40, 60, 34)),
            (2, word("Rates", 20, 102, 48, 34)),
            (3, word("1,048", 120, 102, 60, 34)),
            (4, word("Audit", 20, 164, 48, 34)),
            (5, word("78,712", 120, 164, 60, 34)),
        ];
        let elements = crate::ocr::conversion::tesseract_elements_with_lines(words.clone());
        let cells = [
            vec!["Travel".into(), "_ 31,026".into()],
            vec!["Rates".into(), "1,048".into()],
            vec!["Audit".into(), "78,712".into()],
        ];
        let bbox = BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: 400.0,
            y1: 250.0,
        };
        assert!(matches_original_frame(&cells, &elements, bbox, 0.5, (400, 250)));

        let mut unpaired = words;
        unpaired[1].0 = 6;
        let unpaired = crate::ocr::conversion::tesseract_elements_with_lines(unpaired);
        assert!(!matches_original_frame(&cells, &unpaired, bbox, 0.5, (400, 250)));

        let mut invalid = elements.clone();
        invalid.remove(1);
        assert!(!matches_original_frame(&cells, &invalid, bbox, 0.5, (400, 250)));

        let mut invalid = elements;
        invalid[1].geometry = invalid[0].geometry.clone();
        assert!(!matches_original_frame(&cells, &invalid, bbox, 0.5, (400, 250)));
    }

    #[test]
    fn selector_preserves_high_confidence_short_units_amounts_and_duplicate_occurrences() {
        for missing in ["Caption", "ID99", "10", "kg", "mA", "12%", "-4.17", "+42", "0.5"] {
            let original = primary(&["Cash", missing]);
            let candidate = sideways_candidate();
            assert!(
                !accepted(&original, &candidate),
                "lost literal primary token: {missing}"
            );
            let selected = select(
                original,
                candidate,
                &OcrQualityThresholds::default(),
                ConfidenceSemantics::Legibility { scale_max: 100.0 },
                &OcrConfig::default(),
                false,
            );
            assert_eq!(selected.content, format!("Cash {missing}"));
        }
        assert!(!accepted(&primary(&["Cash", "Cash"]), &sideways_candidate()));
        let mut original = primary(&["N", "+", "©"]);
        assert!(accepted(&original, &sideways_candidate()));
        original.ocr_elements[0].confidence.recognition = f64::NAN;
        assert!(!accepted(&original, &sideways_candidate()));
    }

    #[test]
    fn missing_or_incomplete_primary_evidence_and_rich_payload_are_not_replaced() {
        let mut original = primary(&["Cash"]);
        original.ocr_elements = Vec::new();
        assert!(!accepted(&original, &sideways_candidate()));
        let mut original = primary(&["Cash"]);
        original.metadata.additional.insert("word_count".into(), 2.into());
        assert!(!accepted(&original, &sideways_candidate()));
        let mut original = primary(&["Cash"]);
        original
            .tables
            .push(std::sync::Arc::new(crate::types::Table::default()));
        assert!(!accepted(&original, &sideways_candidate()));
        let mut original = primary(&["Cash"]);
        original.ocr_elements[0].geometry = crate::types::OcrBoundingGeometry::Rectangle {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
        };
        assert!(!accepted(&original, &sideways_candidate()));
        let mut candidate = sideways_candidate();
        candidate.ocr_elements[0].backend_metadata.clear();
        assert!(!accepted(&primary(&["Cash"]), &candidate));
    }

    #[test]
    fn explicit_psm_preprocessing_payload_modes_and_disabled_ocr_are_preserved() {
        assert!(eligible(
            crate::plugins::set::default_plugin_set(),
            &OcrConfig::default()
        ));
        let mut config = OcrConfig::default();
        config.tesseract_config.get_or_insert_default().psm = Some(11);
        assert!(!eligible(crate::plugins::set::default_plugin_set(), &config));
        config.tesseract_config.as_mut().unwrap().psm = None;
        config.preprocessing = Some(Default::default());
        assert!(!eligible(crate::plugins::set::default_plugin_set(), &config));
        config.preprocessing = None;
        config.tesseract_config.as_mut().unwrap().output_format = crate::types::TesseractOutputFormat::Hocr;
        assert!(!eligible(crate::plugins::set::default_plugin_set(), &config));
        config.tesseract_config = None;
        config.enabled = false;
        assert!(!eligible(crate::plugins::set::default_plugin_set(), &config));
        config.enabled = true;
        config.auto_rotate = Some(true);
        assert!(!eligible(crate::plugins::set::default_plugin_set(), &config));
    }

    #[test]
    fn internal_evidence_does_not_change_caller_element_selection() {
        let mut requested = OcrConfig::default();
        let captured = capture_words(&requested);
        assert_eq!(
            captured.element_config.as_ref().unwrap().min_level,
            OcrElementLevel::Word
        );
        assert!(
            restore_elements(sideways_candidate(), &requested)
                .ocr_elements
                .is_empty()
        );
        requested.element_config = Some(OcrElementConfig {
            include_elements: true,
            min_level: OcrElementLevel::Page,
            ..Default::default()
        });
        assert!(
            restore_elements(sideways_candidate(), &requested)
                .ocr_elements
                .is_empty()
        );
        requested.element_config.as_mut().unwrap().min_level = OcrElementLevel::Word;
        assert_eq!(restore_elements(sideways_candidate(), &requested).ocr_elements.len(), 9);
    }
    #[test]
    fn cold_osd_probe_does_not_download_or_switch_the_primary_model_directory() {
        let root = tempfile::tempdir().unwrap();
        let requested = root.path().join("requested");
        let fallback = root.path().join("fallback");
        std::fs::create_dir(&requested).unwrap();
        std::fs::create_dir(&fallback).unwrap();
        std::fs::write(requested.join("eng.traineddata"), b"primary fixture").unwrap();
        for language in ["eng", "osd"] {
            std::fs::write(fallback.join(format!("{language}.traineddata")), b"other fixture").unwrap();
        }
        let config = OcrConfig {
            tessdata_path: Some(requested.clone()),
            ..Default::default()
        };
        let environment = TessdataEnv {
            tessdata_prefix: Some(fallback.to_str().unwrap().into()),
            cache_dir: None,
            system_paths: true,
            model: crate::core::config::TessdataModel::Fast,
            model_store_roots: Vec::new(),
        };
        assert!(existing_osd_directory_in(&config, &environment).is_none());
        assert_eq!(
            std::fs::read_dir(&requested).unwrap().count(),
            1,
            "probe must not materialize OSD"
        );
        std::fs::write(requested.join("osd.traineddata"), b"existing fixture").unwrap();
        assert_eq!(
            existing_osd_directory_in(&config, &environment).as_deref(),
            requested.to_str()
        );
    }
    #[test]
    fn rich_internal_primary_content_is_retained_even_if_its_words_appear_in_the_table() {
        use crate::types::internal::{
            ElementKind, InternalDocument, InternalElement, Relationship, RelationshipTarget,
        };
        for case in 0..5 {
            let mut original = primary(&["Cash"]);
            let mut element = InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Block,
                },
                "Cash",
                0,
            );
            let mut document = InternalDocument::default();
            match case {
                0 => element.kind = ElementKind::Heading { level: 1 },
                1 => element.anchor = Some("cash-caption".into()),
                2 => element.annotations.push(crate::types::TextAnnotation {
                    start: 0,
                    end: 4,
                    kind: crate::types::AnnotationKind::Link {
                        url: "https://example.org/receipt".into(),
                        title: None,
                    },
                }),
                3 => document.relationships.push(Relationship {
                    source: 0,
                    target: RelationshipTarget::Key("cash-caption".into()),
                    kind: crate::types::RelationshipKind::Caption,
                }),
                4 => document.images.push(crate::types::ExtractedImage::default()),
                _ => unreachable!(),
            }
            document.elements.push(element);
            original.ocr_internal_document = Some(document);
            assert!(
                !accepted(&original, &sideways_candidate()),
                "lost rich internal content: {case}"
            );
        }
    }

    #[test]
    fn protected_primary_occurrences_cannot_be_borrowed_from_another_location_or_raster_frame() {
        let candidate = sideways_candidate();
        let mut original = primary(&["Cash"]);
        assert!(accepted(&original, &candidate));
        original.ocr_elements[0].geometry = crate::types::OcrBoundingGeometry::Rectangle {
            left: 0,
            top: 0,
            width: 10,
            height: 10,
        };
        assert!(
            !accepted(&original, &candidate),
            "an outside caption is not a matching table occurrence"
        );
        let mut original = primary(&["Cash"]);
        original.metadata.additional.insert(
            crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            201.into(),
        );
        assert!(
            !accepted(&original, &candidate),
            "different processed rasters cannot share literal geometry"
        );
        let mut original = primary(&["Cash"]);
        original.ocr_elements[0].geometry = crate::types::OcrBoundingGeometry::Rectangle {
            left: 120,
            top: 25,
            width: 10,
            height: 10,
        };
        assert!(
            !accepted(&original, &candidate),
            "same token at another in-table location is not owned"
        );
    }
    #[test]
    fn plain_native_hocr_block_identity_is_not_a_semantic_anchor() {
        let mut original = primary(&["Cash"]);
        let document = crate::ocr::hocr_parser::parse_hocr_to_internal_document(
            r#"<div class="ocr_page" title="bbox 0 0 200 200">
            <div class="ocr_carea" id="block_1"><p class="ocr_par">
            <span class="ocr_line" title="bbox 50 160 60 170">
            <span class="ocrx_word" title="bbox 50 160 60 170; x_wconf 99">Cash</span>
            </span></p></div></div>"#,
        );
        assert_eq!(document.elements.len(), 1);
        assert_eq!(
            document.elements[0]
                .attributes
                .as_ref()
                .unwrap()
                .get(crate::ocr::hocr_parser::HOCR_BLOCK_ID_ATTRIBUTE)
                .map(String::as_str),
            Some("block_1")
        );
        original.ocr_internal_document = Some(document);
        assert!(accepted(&original, &sideways_candidate()));
    }
    #[test]
    fn language_selected_vertical_modes_are_not_replaced_by_automatic_layout_osd() {
        let configurations = [
            OcrConfig {
                language: vec!["jpn_vert".into()],
                ..Default::default()
            },
            OcrConfig {
                language: vec!["eng".into(), "kor_vert".into()],
                ..Default::default()
            },
            OcrConfig {
                language: vec![" eng + JPN_VERT ".into()],
                ..Default::default()
            },
            OcrConfig {
                tesseract_config: Some(crate::types::TesseractConfig::default()),
                language: vec!["jpn_vert".into()],
                ..Default::default()
            },
        ];
        for config in configurations {
            assert!(
                !eligible(crate::plugins::set::default_plugin_set(), &config),
                "preserve the existing language-selected vertical PSM policy"
            );
        }
        assert!(eligible(
            crate::plugins::set::default_plugin_set(),
            &OcrConfig {
                language: vec!["eng".into(), "jpn".into()],
                ..Default::default()
            }
        ));
        assert!(eligible(
            crate::plugins::set::default_plugin_set(),
            &OcrConfig::default()
        ));
    }
}
