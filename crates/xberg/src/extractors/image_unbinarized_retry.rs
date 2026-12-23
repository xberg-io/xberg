//! Re-read a scanned page without binarization and add the words only that read finds.
//!
//! The default fast-model read of a scanned page applies global Otsu binarization and deskew.
//! Faded or low-resolution pages lose words to that threshold, while Tesseract's adaptive
//! thresholding reads them from the unbinarized, contrast-stretched pixels. Neither policy
//! dominates the other, so this retry is additive: the default read keeps every word and box it
//! produced, and words only the second read has are merged into it by line and reading order.

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::core::config::ocr::KNOWN_FULL_PAGE_SCAN_BACKEND_OPTION;
use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
use crate::plugins::OcrBackend;
use crate::types::{ExtractedDocument, ImagePreprocessingConfig, OcrBoundingGeometry, OcrElement, OcrElementLevel};
use std::collections::HashMap;
use std::sync::Arc;

/// A candidate word must cover at least this share of the smaller box to count as re-reading an
/// existing word rather than a word the default read missed.
const MIN_OVERLAP_SHARE: f64 = 0.5;
/// Tolerance in word-box heights for matching a same-text word after the two reads' coordinate
/// frames are aligned.
const SAME_WORD_TOLERANCE: f64 = 1.0;
/// The candidate line must hold at least this share of its words in a default-read line to be
/// treated as another reading of that line rather than a line the default read missed.
const MIN_LINE_TOKEN_OVERLAP_NUMERATOR: usize = 1;
const MIN_LINE_TOKEN_OVERLAP_DENOMINATOR: usize = 2;
/// Closest line-box vertical centers two readings of the same line may sit, in line heights.
const MAX_LINE_VERTICAL_DISTANCE: f64 = 1.5;
/// Weight of line-box proximity against shared-word share when pairing candidate and default lines.
const LINE_POSITION_WEIGHT: f64 = 1.0;
/// Shared leading characters that mark a longer retry word as completing a truncated default word.
const MIN_FRAGMENT_PREFIX_CHARS: usize = 3;
/// Longest a completing retry word may be relative to the fragment it completes.
const MAX_FRAGMENT_LENGTH_MULTIPLE: usize = 2;
/// Largest anchor sample used to estimate the coordinate frame shared by the two reads.
const MAX_FIT_ANCHORS: usize = 512;

/// Whether this page takes the additive unbinarized read.
///
/// Only the default fast-model preprocessing of a PDF full-page scan is binarized and deskewed.
/// The best model already reads the contrast-stretched grayscale page, an explicit caller policy
/// must be respected as written, and a page that is not a known scan keeps its own read.
pub(super) fn applies(config: &OcrConfig, primary: &ExtractedDocument) -> bool {
    let known_scan = config
        .backend_options
        .as_ref()
        .and_then(|options| options.get(KNOWN_FULL_PAGE_SCAN_BACKEND_OPTION))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let tesseract = config.tesseract_config.as_ref();
    let format = tesseract.map_or("markdown", |tesseract| tesseract.output_format.as_str());
    known_scan
        && config.backend == "tesseract"
        && config.effective_tessdata_model() == crate::core::config::ocr::TessdataModel::Fast
        && tesseract
            .and_then(|tesseract| tesseract.preprocessing.as_ref())
            .is_none()
        && config.auto_rotate != Some(true)
        && matches!(format, "markdown" | "text")
        && primary
            .ocr_elements
            .as_ref()
            .is_some_and(|elements| has_word_elements(elements))
}

fn has_word_elements(elements: &[OcrElement]) -> bool {
    elements
        .iter()
        .any(|element| element.level == OcrElementLevel::Word && !element.text.trim().is_empty())
}

/// The second read's configuration: the caller's read settings with only the preprocessing
/// replaced by no binarization and a contrast stretch. The caller's configuration is not mutated.
fn unbinarized_config(effective: &OcrConfig) -> OcrConfig {
    let mut config = effective.clone();
    config.tesseract_config.get_or_insert_default().preprocessing = Some(ImagePreprocessingConfig {
        binarization_method: "none".to_owned(),
        deskew: false,
        contrast_enhance: true,
        ..Default::default()
    });
    let elements = config.element_config.get_or_insert_default();
    elements.include_elements = true;
    elements.min_level = OcrElementLevel::Word;
    if let Some(object) = config
        .backend_options
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    {
        object.remove(crate::core::config::ocr::AUTOMATIC_SEGMENTATION_RETRY_BACKEND_OPTION);
    }
    config
}

/// Read the page a second time with no binarization and a contrast stretch, merging any words
/// only that read finds into `primary`. Every failure keeps the primary read whole.
pub(super) async fn retry(
    backend: &Arc<dyn OcrBackend>,
    page: impl Into<super::ocr_page::OcrPage>,
    effective: &OcrConfig,
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    let eligible = applies(effective, &primary);
    let config = eligible.then(|| unbinarized_config(effective));
    let page = page.into();
    reread_if_eligible(cancel, config, primary, |config| async move {
        page.read(backend.as_ref(), &config).await
    })
    .await
}

async fn reread_if_eligible(
    cancel: Option<&CancellationToken>,
    config: Option<OcrConfig>,
    primary: ExtractedDocument,
    read: impl AsyncFnOnce(OcrConfig) -> crate::Result<ExtractedDocument>,
) -> crate::Result<ExtractedDocument> {
    check_cancelled(cancel)?;
    let Some(config) = config else {
        return Ok(primary);
    };
    check_cancelled(cancel)?;
    let result = read(config).await;
    check_cancelled(cancel)?;
    match result {
        Ok(candidate) => {
            let mut merged = primary;
            if merge(&mut merged, &candidate) {
                tracing::debug!("Added words read only without binarization to the scanned page");
                for warning in candidate.processing_warnings {
                    crate::core::diagnostics::push_warning_deduped(&mut merged.processing_warnings, warning);
                }
            }
            Ok(merged)
        }
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "Unbinarized OCR re-read failed; kept the default read");
            Ok(primary)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BoxBounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PageFrame {
    width: f64,
    height: f64,
}

/// The size of the raster that the element boxes of the read count pixels of.
fn raster_size(read: &ExtractedDocument) -> Option<PageFrame> {
    let side = |key: &str| {
        let pixels = read.metadata.additional.get(key)?.as_u64()?;
        u32::try_from(pixels).ok().filter(|pixels| *pixels > 0).map(f64::from)
    };
    side(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY)
        .zip(side(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY))
        .map(|(width, height)| PageFrame { width, height })
}

impl BoxBounds {
    fn from_u32(rect: [u32; 4]) -> Self {
        Self {
            left: f64::from(rect[0]),
            top: f64::from(rect[1]),
            right: f64::from(rect[2]),
            bottom: f64::from(rect[3]),
        }
    }

    /// Express this box in another page's pixel frame, keeping pixel floors valid by mapping
    /// into the target frame rather than into page fractions.
    fn in_frame(self, own: PageFrame, target: PageFrame) -> Self {
        let scale_x = target.width / own.width;
        let scale_y = target.height / own.height;
        Self {
            left: self.left * scale_x,
            top: self.top * scale_y,
            right: self.right * scale_x,
            bottom: self.bottom * scale_y,
        }
    }

    fn width(&self) -> f64 {
        (self.right - self.left).max(1.0)
    }

    fn height(&self) -> f64 {
        (self.bottom - self.top).max(1.0)
    }

    fn center_x(&self) -> f64 {
        (self.left + self.right) / 2.0
    }

    fn center_y(&self) -> f64 {
        (self.top + self.bottom) / 2.0
    }

    fn area(&self) -> f64 {
        self.width() * self.height()
    }

    fn union(&self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    fn intersection_area(&self, other: &Self) -> f64 {
        let width = (self.right.min(other.right) - self.left.max(other.left)).max(0.0);
        let height = (self.bottom.min(other.bottom) - self.top.max(other.top)).max(0.0);
        width * height
    }

    fn overlap_share(&self, other: &Self) -> f64 {
        self.intersection_area(other) / self.area().min(other.area()).max(1.0)
    }

    fn same_place_share(&self, other: &Self) -> f64 {
        self.intersection_area(other) / self.area().max(other.area()).max(1.0)
    }

    fn to_u32_geometry(self) -> OcrBoundingGeometry {
        let left = self.left.max(0.0).round() as u32;
        let top = self.top.max(0.0).round() as u32;
        let right = self.right.max(self.left + 1.0).round() as u32;
        let bottom = self.bottom.max(self.top + 1.0).round() as u32;
        OcrBoundingGeometry::Rectangle {
            left,
            top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }
}

#[derive(Clone, Debug)]
struct Word {
    key: String,
    text: String,
    bounds: BoxBounds,
    confidence: f64,
    element_index: Option<usize>,
    original: Option<OcrElement>,
}

#[derive(Clone, Debug)]
struct TextLine {
    bounds: BoxBounds,
    words: Vec<Word>,
    line_element_index: Option<usize>,
    original_text: String,
}

fn element_bounds(element: &OcrElement) -> Option<BoxBounds> {
    let (left, top, width, height) = match &element.geometry {
        OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height,
        } => (*left, *top, *width, *height),
        OcrBoundingGeometry::Quadrilateral { points } => {
            let min_x = points.iter().map(|point| point.x).min()?;
            let max_x = points.iter().map(|point| point.x).max()?;
            let min_y = points.iter().map(|point| point.y).min()?;
            let max_y = points.iter().map(|point| point.y).max()?;
            (min_x, min_y, max_x.saturating_sub(min_x), max_y.saturating_sub(min_y))
        }
    };
    (width > 0 && height > 0)
        .then(|| BoxBounds::from_u32([left, top, left.saturating_add(width), top.saturating_add(height)]))
}

fn word_key(text: &str) -> String {
    text.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn join_words(words: &[Word]) -> String {
    words
        .iter()
        .map(|word| word.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn union_word_bounds(words: &[Word]) -> BoxBounds {
    let mut bounds = words[0].bounds;
    for word in &words[1..] {
        bounds = bounds.union(word.bounds);
    }
    bounds
}

fn word_from_element(element: &OcrElement, index: usize, keep_original: bool) -> Option<Word> {
    let text = element.text.trim();
    if text.is_empty() {
        return None;
    }
    let bounds = element_bounds(element)?;
    Some(Word {
        key: word_key(text),
        text: text.to_owned(),
        bounds,
        confidence: element.confidence.recognition,
        element_index: Some(index),
        original: keep_original.then(|| element.clone()),
    })
}

fn build_lines(elements: &[OcrElement], keep_original: bool) -> Vec<TextLine> {
    let mut lines: Vec<TextLine> = elements
        .iter()
        .enumerate()
        .filter(|(_, element)| element.level == OcrElementLevel::Line)
        .filter_map(|(index, element)| {
            let bounds = element_bounds(element)?;
            Some(TextLine {
                bounds,
                words: Vec::new(),
                line_element_index: Some(index),
                original_text: element.text.trim().to_owned(),
            })
        })
        .collect();
    let mut orphans = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if element.level != OcrElementLevel::Word {
            continue;
        }
        let Some(word) = word_from_element(element, index, keep_original) else {
            continue;
        };
        if lines.is_empty() {
            orphans.push(word);
            continue;
        }
        let best = lines
            .iter_mut()
            .map(|line| {
                let overlap = line.bounds.intersection_area(&word.bounds);
                (line, overlap)
            })
            .filter(|(_, overlap)| *overlap > 0.0)
            .max_by(|(_, left), (_, right)| left.total_cmp(right));
        match best {
            Some((line, _)) => line.words.push(word),
            None => orphans.push(word),
        }
    }
    if lines.is_empty() {
        lines = group_words_into_lines(orphans);
    } else if !orphans.is_empty() {
        lines.extend(group_words_into_lines(orphans));
    }
    for line in &mut lines {
        line.words.sort_by(|left, right| {
            left.bounds
                .left
                .total_cmp(&right.bounds.left)
                .then(left.bounds.top.total_cmp(&right.bounds.top))
        });
        if line.original_text.is_empty() {
            line.original_text = join_words(&line.words);
        }
    }
    lines
}

fn group_words_into_lines(mut words: Vec<Word>) -> Vec<TextLine> {
    words.sort_by(|left, right| {
        left.bounds
            .top
            .total_cmp(&right.bounds.top)
            .then(left.bounds.left.total_cmp(&right.bounds.left))
    });
    let mut lines: Vec<TextLine> = Vec::new();
    for word in words {
        let matching = lines.iter_mut().find(|line| {
            let overlap = (line.bounds.bottom.min(word.bounds.bottom) - line.bounds.top.max(word.bounds.top)).max(0.0);
            overlap > 0.5 * line.bounds.height().min(word.bounds.height())
        });
        match matching {
            Some(line) => {
                line.bounds = line.bounds.union(word.bounds);
                line.words.push(word);
            }
            None => lines.push(TextLine {
                bounds: word.bounds,
                original_text: word.text.clone(),
                words: vec![word],
                line_element_index: None,
            }),
        }
    }
    lines.sort_by(|left, right| {
        left.bounds
            .top
            .total_cmp(&right.bounds.top)
            .then(left.bounds.left.total_cmp(&right.bounds.left))
    });
    lines
}

fn key_counts(words: &[Word]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for word in words {
        if !word.key.is_empty() {
            *counts.entry(word.key.as_str()).or_insert(0usize) += 1;
        }
    }
    counts
}

fn line_key_counts(lines: &[TextLine]) -> Vec<HashMap<&str, usize>> {
    lines.iter().map(|line| key_counts(&line.words)).collect()
}

fn shared_token_count(candidate_counts: &HashMap<&str, usize>, primary_counts: &HashMap<&str, usize>) -> usize {
    candidate_counts
        .iter()
        .filter_map(|(key, count)| primary_counts.get(key).map(|known| count.min(known)))
        .sum()
}

fn line_match_score(
    primary_line: &TextLine,
    candidate_line: &TextLine,
    primary_counts: &HashMap<&str, usize>,
    candidate_counts: &HashMap<&str, usize>,
    frames: Option<(PageFrame, PageFrame)>,
) -> Option<f64> {
    let total: usize = candidate_counts.values().sum();
    if total == 0 {
        return None;
    }
    let shared = shared_token_count(candidate_counts, primary_counts);
    if shared * MIN_LINE_TOKEN_OVERLAP_DENOMINATOR < total * MIN_LINE_TOKEN_OVERLAP_NUMERATOR {
        return None;
    }
    let (primary_bounds, candidate_bounds) = match frames {
        Some((primary_frame, candidate_frame)) => (
            primary_line.bounds,
            candidate_line.bounds.in_frame(candidate_frame, primary_frame),
        ),
        None => (primary_line.bounds, candidate_line.bounds),
    };
    let horizontal_overlap =
        primary_bounds.right.min(candidate_bounds.right) - primary_bounds.left.max(candidate_bounds.left);
    if horizontal_overlap <= 0.0 {
        return None;
    }
    let line_height = primary_bounds.height().max(candidate_bounds.height());
    let vertical_distance = (primary_bounds.center_y() - candidate_bounds.center_y()).abs();
    if vertical_distance > line_height * MAX_LINE_VERTICAL_DISTANCE {
        return None;
    }
    let line_width = primary_bounds.width().max(candidate_bounds.width());
    let horizontal_distance = (primary_bounds.center_x() - candidate_bounds.center_x()).abs();
    let vertical_fit = 1.0 - vertical_distance / (line_height * MAX_LINE_VERTICAL_DISTANCE);
    let horizontal_fit = 1.0 - (horizontal_distance / line_width).min(1.0);
    let text_fit = shared as f64 / total as f64;
    Some(text_fit + LINE_POSITION_WEIGHT * (vertical_fit + horizontal_fit) / 2.0)
}

/// Pair candidate lines with default-read lines one to one, in reading order, preferring pairs
/// whose boxes sit together. Repeated lines therefore match their own occurrence, not the first.
fn match_candidate_lines(
    primary: &[TextLine],
    candidate: &[TextLine],
    frames: Option<(PageFrame, PageFrame)>,
) -> Vec<Option<usize>> {
    let primary_counts = line_key_counts(primary);
    let candidate_counts = line_key_counts(candidate);
    let primary_len = primary.len();
    let candidate_len = candidate.len();
    let mut scores = vec![vec![0.0_f64; primary_len + 1]; candidate_len + 1];
    for candidate_index in 1..=candidate_len {
        for primary_index in 1..=primary_len {
            let mut best = scores[candidate_index - 1][primary_index];
            if scores[candidate_index][primary_index - 1] > best {
                best = scores[candidate_index][primary_index - 1];
            }
            if let Some(score) = line_match_score(
                &primary[primary_index - 1],
                &candidate[candidate_index - 1],
                &primary_counts[primary_index - 1],
                &candidate_counts[candidate_index - 1],
                frames,
            ) {
                let paired = scores[candidate_index - 1][primary_index - 1] + score;
                if paired > best {
                    best = paired;
                }
            }
            scores[candidate_index][primary_index] = best;
        }
    }
    let mut matches = vec![None; candidate_len];
    let mut candidate_index = candidate_len;
    let mut primary_index = primary_len;
    while candidate_index > 0 && primary_index > 0 {
        let current = scores[candidate_index][primary_index];
        let paired = line_match_score(
            &primary[primary_index - 1],
            &candidate[candidate_index - 1],
            &primary_counts[primary_index - 1],
            &candidate_counts[candidate_index - 1],
            frames,
        )
        .map(|score| scores[candidate_index - 1][primary_index - 1] + score);
        if paired.is_some_and(|paired| (paired - current).abs() <= 1e-9) {
            matches[candidate_index - 1] = Some(primary_index - 1);
            candidate_index -= 1;
            primary_index -= 1;
        } else if (scores[candidate_index - 1][primary_index] - current).abs() <= 1e-9 {
            candidate_index -= 1;
        } else {
            primary_index -= 1;
        }
    }
    matches
}

#[derive(Clone, Copy, Debug)]
struct AxisFit {
    scale: f64,
    offset: f64,
}

impl AxisFit {
    const IDENTITY: Self = Self {
        scale: 1.0,
        offset: 0.0,
    };

    fn map(self, value: f64) -> f64 {
        self.scale * value + self.offset
    }

    fn is_identity(self) -> bool {
        (self.scale - 1.0).abs() < 1e-6 && self.offset.abs() < 1e-3
    }
}

#[derive(Clone, Copy, Debug)]
struct WordFit {
    x: AxisFit,
    y: AxisFit,
}

impl WordFit {
    fn is_identity(self) -> bool {
        self.x.is_identity() && self.y.is_identity()
    }

    fn map_bounds(self, bounds: BoxBounds) -> BoxBounds {
        if self.is_identity() {
            return bounds;
        }
        let left = self.x.map(bounds.left);
        let right = self.x.map(bounds.right);
        let top = self.y.map(bounds.top);
        let bottom = self.y.map(bounds.bottom);
        BoxBounds {
            left: left.min(right),
            right: left.max(right).max(left.min(right) + 1.0),
            top: top.min(bottom),
            bottom: top.max(bottom).max(top.min(bottom) + 1.0),
        }
    }

    fn map_word(self, word: &Word) -> BoxBounds {
        self.map_bounds(word.bounds)
    }
}

fn estimate_fit(
    primary: &[TextLine],
    candidate: &[TextLine],
    matches: &[Option<usize>],
    frames: Option<(PageFrame, PageFrame)>,
) -> WordFit {
    let mut x_anchors = Vec::new();
    let mut y_anchors = Vec::new();
    for (candidate_line, matched) in candidate.iter().zip(matches) {
        let Some(primary_index) = matched else {
            continue;
        };
        let candidate_counts = key_counts(&candidate_line.words);
        let primary_line = &primary[*primary_index];
        let primary_counts = key_counts(&primary_line.words);
        for word in &candidate_line.words {
            if word.key.is_empty()
                || candidate_counts.get(word.key.as_str()) != Some(&1)
                || primary_counts.get(word.key.as_str()) != Some(&1)
            {
                continue;
            }
            if let Some(primary_word) = primary_line.words.iter().find(|known| known.key == word.key) {
                x_anchors.push((word.bounds.center_x(), primary_word.bounds.center_x()));
                y_anchors.push((word.bounds.center_y(), primary_word.bounds.center_y()));
            }
        }
    }
    let fallback = frames.map_or(
        WordFit {
            x: AxisFit::IDENTITY,
            y: AxisFit::IDENTITY,
        },
        |(primary_frame, candidate_frame)| WordFit {
            x: AxisFit {
                scale: primary_frame.width / candidate_frame.width,
                offset: 0.0,
            },
            y: AxisFit {
                scale: primary_frame.height / candidate_frame.height,
                offset: 0.0,
            },
        },
    );
    WordFit {
        x: fit_axis(&x_anchors, fallback.x),
        y: fit_axis(&y_anchors, fallback.y),
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    }
}

fn sample_anchors(anchors: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if anchors.len() <= MAX_FIT_ANCHORS {
        return anchors.to_vec();
    }
    (0..MAX_FIT_ANCHORS)
        .map(|index| anchors[index * anchors.len() / MAX_FIT_ANCHORS])
        .collect()
}

fn least_squares_axis(anchors: &[(f64, f64)]) -> Option<AxisFit> {
    if anchors.is_empty() {
        return None;
    }
    if anchors.len() == 1 {
        return Some(AxisFit {
            scale: 1.0,
            offset: anchors[0].1 - anchors[0].0,
        });
    }
    let count = anchors.len() as f64;
    let mean_candidate = anchors.iter().map(|(candidate, _)| candidate).sum::<f64>() / count;
    let mean_primary = anchors.iter().map(|(_, primary)| primary).sum::<f64>() / count;
    let variance = anchors
        .iter()
        .map(|(candidate, _)| (candidate - mean_candidate).powi(2))
        .sum::<f64>();
    let covariance = anchors
        .iter()
        .map(|(candidate, primary)| (candidate - mean_candidate) * (primary - mean_primary))
        .sum::<f64>();
    let scale = if variance > 1.0 { covariance / variance } else { 1.0 };
    if !scale.is_finite() || !(0.2..=5.0).contains(&scale) {
        return Some(AxisFit {
            scale: 1.0,
            offset: mean_primary - mean_candidate,
        });
    }
    Some(AxisFit {
        scale,
        offset: mean_primary - scale * mean_candidate,
    })
}

/// Estimate one axis with a Theil-Sen line so a stray pair cannot bend the whole frame, then
/// refine the least-squares fit over the anchors that agree with it.
fn robust_axis(anchors: &[(f64, f64)]) -> AxisFit {
    let sample = sample_anchors(anchors);
    let mut slopes = Vec::new();
    for (index, (candidate, primary)) in sample.iter().enumerate() {
        for (other_candidate, other_primary) in &sample[index + 1..] {
            let difference = other_candidate - candidate;
            if difference.abs() > 1.0 {
                let slope = (other_primary - primary) / difference;
                if slope.is_finite() {
                    slopes.push(slope);
                }
            }
        }
    }
    let scale = if slopes.is_empty() {
        1.0
    } else {
        let slope = median(&mut slopes);
        if !slope.is_finite() || !(0.2..=5.0).contains(&slope) {
            1.0
        } else {
            slope
        }
    };
    let mut offsets: Vec<f64> = anchors
        .iter()
        .map(|(candidate, primary)| primary - scale * candidate)
        .collect();
    let offset = median(&mut offsets);
    let robust = AxisFit { scale, offset };
    let residuals: Vec<f64> = anchors
        .iter()
        .map(|(candidate, primary)| (primary - robust.map(*candidate)).abs())
        .collect();
    let mut sorted_residuals = residuals.clone();
    let tolerance = (3.0 * median(&mut sorted_residuals)).max(1.0);
    let inliers: Vec<(f64, f64)> = anchors
        .iter()
        .zip(&residuals)
        .filter(|(_, residual)| **residual <= tolerance)
        .map(|(anchor, _)| *anchor)
        .collect();
    least_squares_axis(&inliers).unwrap_or(robust)
}

fn fit_axis(anchors: &[(f64, f64)], fallback: AxisFit) -> AxisFit {
    match anchors.len() {
        0 => fallback,
        1 => AxisFit {
            scale: fallback.scale,
            offset: anchors[0].1 - fallback.scale * anchors[0].0,
        },
        2 => least_squares_axis(anchors).unwrap_or(fallback),
        _ => robust_axis(anchors),
    }
}

#[derive(Clone, Debug)]
struct AddedWord {
    key: String,
    text: String,
    bounds: BoxBounds,
    confidence: f64,
    original: OcrElement,
}

impl AddedWord {
    fn to_ocr_element(&self) -> OcrElement {
        let mut element = self.original.clone();
        element.text = self.text.clone();
        element.level = OcrElementLevel::Word;
        element.geometry = self.bounds.to_u32_geometry();
        element
    }
}

#[derive(Clone, Debug)]
struct LineChange {
    line_index: usize,
    old_text: String,
    new_text: String,
    bounds: BoxBounds,
    added_words: Vec<AddedWord>,
    /// Every word of the changed line, in the order of `new_text`.
    words: Vec<Word>,
}

#[derive(Clone, Debug)]
struct NewLine {
    candidate_index: usize,
    text: String,
    bounds: BoxBounds,
    words: Vec<AddedWord>,
    after_line: Option<usize>,
    before_line: Option<usize>,
}

/// Whether `known` already occupies the place `candidate` maps to, whatever either reads there.
///
/// Two reads of one printed word may disagree on its text; adding the second reading beside the
/// first prints both. A shared place therefore keeps one word: the default read's word stays and
/// the candidate word is skipped, while a candidate word at a place the default read left empty
/// is still added. Same-text boxes shifted within a word height also coincide. A distinct word at
/// a shared place is kept when the retry reads it more confidently or completes a fragment of the
/// word the default read cut short, so a weak first reading does not hide the right word.
fn word_shares_place(known: &Word, candidate: &Word, mapped: &BoxBounds) -> bool {
    if candidate.key.is_empty() {
        return known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE;
    }
    let same_word = known.key == candidate.key;
    if known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE {
        return same_word || !candidate_reads_better(known, candidate);
    }
    if !same_word {
        return false;
    }
    if known.bounds.overlap_share(mapped) >= MIN_OVERLAP_SHARE {
        return true;
    }
    let tolerance = (mapped.height() * SAME_WORD_TOLERANCE).max(12.0);
    (known.bounds.center_x() - mapped.center_x()).abs() <= tolerance
        && (known.bounds.center_y() - mapped.center_y()).abs() <= tolerance
}

fn candidate_reads_better(known: &Word, candidate: &Word) -> bool {
    if candidate.confidence > known.confidence {
        return true;
    }
    let known_chars = known.key.chars().count();
    let candidate_chars = candidate.key.chars().count();
    if known_chars < 2 || candidate_chars <= known_chars || candidate_chars > known_chars * MAX_FRAGMENT_LENGTH_MULTIPLE
    {
        return false;
    }
    if candidate.key.contains(known.key.as_str()) {
        return true;
    }
    let shared_prefix = known
        .key
        .chars()
        .zip(candidate.key.chars())
        .take_while(|(known_char, candidate_char)| known_char == candidate_char)
        .count();
    shared_prefix >= MIN_FRAGMENT_PREFIX_CHARS && shared_prefix * 2 >= known_chars
}

fn word_coincides(existing: &[Word], candidate: &Word, mapped: &BoxBounds) -> bool {
    existing.iter().any(|known| word_shares_place(known, candidate, mapped))
}

/// Whether `candidate_line` occupies the same place on the page as `primary_line`, in the
/// default read's pixel frame.
fn line_coincides_with(primary_line: &TextLine, candidate_line: &TextLine, fit: WordFit) -> bool {
    primary_line
        .bounds
        .same_place_share(&fit.map_bounds(candidate_line.bounds))
        >= MIN_OVERLAP_SHARE
}

/// Merge the candidate's words that the primary read lacks into `primary`. Returns whether any
/// word was added; when it returns false `primary` is unchanged.
fn merge(primary: &mut ExtractedDocument, candidate: &ExtractedDocument) -> bool {
    let Some(primary_elements) = primary.ocr_elements.as_deref() else {
        return false;
    };
    let Some(candidate_elements) = candidate.ocr_elements.as_deref() else {
        return false;
    };
    let primary_lines = build_lines(primary_elements, false);
    let candidate_lines = build_lines(candidate_elements, true);
    if primary_lines.is_empty() || candidate_lines.is_empty() {
        return false;
    }
    let frames = raster_size(primary).zip(raster_size(candidate));
    let matches = match_candidate_lines(&primary_lines, &candidate_lines, frames);
    let fit = estimate_fit(&primary_lines, &candidate_lines, &matches, frames);
    let mut changes = Vec::new();
    let mut new_lines = Vec::new();
    for (candidate_index, candidate_line) in candidate_lines.iter().enumerate() {
        match matches[candidate_index] {
            Some(primary_index) => {
                if let Some(change) = merge_line(primary_index, &primary_lines[primary_index], candidate_line, fit) {
                    changes.push(change);
                }
            }
            None => {
                if let Some(new_line) = merge_new_line(candidate_index, candidate_line, &primary_lines, fit) {
                    new_lines.push(new_line);
                }
            }
        }
    }
    if changes.is_empty() && new_lines.is_empty() {
        return false;
    }
    annotate_new_line_anchors(&mut new_lines, &matches);
    apply::apply_changes(primary, &primary_lines, &changes, &new_lines);
    true
}

fn merge_line(
    primary_index: usize,
    primary_line: &TextLine,
    candidate_line: &TextLine,
    fit: WordFit,
) -> Option<LineChange> {
    let mut added = Vec::new();
    for candidate_word in &candidate_line.words {
        if candidate_word.key.is_empty() {
            continue;
        }
        let mapped = fit.map_word(candidate_word);
        let already_present = word_coincides(&primary_line.words, candidate_word, &mapped)
            || added.iter().any(|word: &AddedWord| {
                let word = Word {
                    key: word.key.clone(),
                    text: word.text.clone(),
                    bounds: word.bounds,
                    confidence: word.confidence,
                    element_index: None,
                    original: None,
                };
                word_coincides(&[word], candidate_word, &mapped)
            });
        if already_present {
            continue;
        }
        let Some(original) = candidate_word.original.clone() else {
            continue;
        };
        added.push(AddedWord {
            key: candidate_word.key.clone(),
            text: candidate_word.text.clone(),
            bounds: mapped,
            confidence: candidate_word.confidence,
            original,
        });
    }
    if added.is_empty() {
        return None;
    }
    let mut words = primary_line.words.clone();
    words.extend(added.iter().map(|word| Word {
        key: word.key.clone(),
        text: word.text.clone(),
        bounds: word.bounds,
        confidence: word.confidence,
        element_index: None,
        original: None,
    }));
    words.sort_by(|left, right| {
        left.bounds
            .left
            .total_cmp(&right.bounds.left)
            .then(left.bounds.top.total_cmp(&right.bounds.top))
    });
    let old_text = primary_line.original_text.clone();
    let new_text = join_words(&words);
    if old_text == new_text {
        return None;
    }
    let bounds = union_word_bounds(&words);
    Some(LineChange {
        line_index: primary_index,
        old_text,
        new_text,
        bounds,
        added_words: added,
        words,
    })
}

fn merge_new_line(
    candidate_index: usize,
    candidate_line: &TextLine,
    primary: &[TextLine],
    fit: WordFit,
) -> Option<NewLine> {
    let coinciding = primary
        .iter()
        .filter(|line| line_coincides_with(line, candidate_line, fit))
        .collect::<Vec<_>>();
    let mut words = Vec::new();
    for candidate_word in &candidate_line.words {
        if candidate_word.key.is_empty() {
            continue;
        }
        let Some(original) = candidate_word.original.clone() else {
            continue;
        };
        let mapped = fit.map_word(candidate_word);
        if coinciding.iter().any(|line| {
            line.words
                .iter()
                .any(|known| word_shares_place(known, candidate_word, &mapped))
        }) {
            continue;
        }
        words.push(AddedWord {
            key: candidate_word.key.clone(),
            text: candidate_word.text.clone(),
            bounds: mapped,
            confidence: candidate_word.confidence,
            original,
        });
    }
    if words.is_empty() {
        return None;
    }
    words.sort_by(|left, right| {
        left.bounds
            .left
            .total_cmp(&right.bounds.left)
            .then(left.bounds.top.total_cmp(&right.bounds.top))
    });
    let text = words
        .iter()
        .map(|word| word.text.as_str())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let bounds = words
        .iter()
        .fold(words[0].bounds, |bounds, word| bounds.union(word.bounds));
    Some(NewLine {
        candidate_index,
        text,
        bounds,
        words,
        after_line: None,
        before_line: None,
    })
}

fn annotate_new_line_anchors(new_lines: &mut [NewLine], matches: &[Option<usize>]) {
    for new_line in new_lines {
        new_line.after_line = matches[..new_line.candidate_index]
            .iter()
            .rev()
            .find_map(|matched| *matched);
        new_line.before_line = matches[new_line.candidate_index + 1..]
            .iter()
            .find_map(|matched| *matched);
    }
}

#[path = "image_unbinarized_retry/apply.rs"]
mod apply;

#[cfg(test)]
#[path = "image_unbinarized_retry/tests.rs"]
mod tests;
