//! Re-read a scanned page without binarization and add the words only that read finds.
//!
//! The default fast-model read of a scanned page applies global Otsu binarization and deskew.
//! Faded or low-resolution pages lose words to that threshold, while Tesseract's adaptive
//! thresholding reads them from the unbinarized, contrast-stretched pixels. Neither policy
//! dominates the other, so this retry is additive: the default read keeps every word and box it
//! produced, and words only the second read has are merged into it by line and reading order.

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::ocr_receipt::OcrReadReceipt;
use crate::plugins::{OcrBackend, OcrPageRead};
use crate::types::{ExtractedDocument, ImagePreprocessingConfig, OcrBoundingGeometry, OcrElement, OcrElementLevel};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use super::ocr_page::OcrPage;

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
/// Lowest recognition confidence at which a replacement candidate is trusted over an unsure
/// first-read word.
const MIN_REPLACEMENT_CONFIDENCE: f64 = 0.9;
/// Highest recognition confidence of a first-read word that a confident retry reading may replace.
const MAX_REPLACED_CONFIDENCE: f64 = 0.65;
/// Confidence lead a retry replacement must have over the first read.
const MIN_REPLACEMENT_CONFIDENCE_MARGIN: f64 = 0.3;
/// Smallest confidence lead a retry needs over an already low-confidence first read, so a tiny
/// edge over a near-threshold reading does not replace it.
const MIN_LOW_CONFIDENCE_LEAD: f64 = 0.05;
/// Occurrences of a first-read word key that corroborate that spelling elsewhere on the page.
const MIN_CORROBORATED_OCCURRENCES: usize = 2;
/// Recognition confidence below which a candidate word is treated as unsure when deciding whether
/// a second read is dominated by OCR noise.
const LOW_RECOGNITION_CONFIDENCE: f64 = 0.5;
/// Shortest alphanumeric word length that is not a one- or two-character OCR fragment.
const MIN_NON_FRAGMENT_WORD_CHARS: usize = 3;
/// Fewest words a second read needs before its fragment and confidence mix can reject it as noise.
const MIN_NOISE_DIAGNOSIS_WORDS: usize = 10;
/// Short-word share at or above which a second read is treated as fragmented noise.
const MIN_NOISE_FRAGMENT_SHARE: f64 = 0.5;
/// Low-confidence share at or above which a fragmented second read is rejected as noise.
const MIN_NOISE_LOW_CONFIDENCE_SHARE: f64 = 0.5;
/// Share of single-word lines at or above which a much larger fragmented second read is rejected.
const MIN_NOISE_SINGLE_WORD_LINE_SHARE: f64 = 0.75;
/// How many times more words than the first read a fragmented second read must hold before its
/// single-word lines alone mark it as noise.
const MIN_NOISE_WORD_EXPANSION: usize = 3;
/// Median neighbor difference, in grey levels, at or above which a raster carries film grain.
const FILM_GRAIN_MEDIAN_NEIGHBOR_DIFF: f64 = 5.0;
/// Smallest raster side that can be sampled for film grain.
const MIN_GRAIN_SAMPLE_SIDE: u32 = 8;
/// Target number of neighbour pairs sampled when measuring raster grain.
const GRAIN_SAMPLE_PAIRS: usize = 80_000;

/// Whether this page takes the additive unbinarized read.
///
/// Only the default fast-model preprocessing is binarized and deskewed. It takes the second read on a
/// PDF full-page scan, and on a flat digital picture, such as a screenshot, whose pale text the first
/// read reports as lost to the threshold (#5203).
/// The best model already reads the contrast-stretched grayscale page, an explicit caller policy
/// must be respected as written, and any other page keeps its own read.
pub(super) fn applies(
    plugins: &crate::plugins::set::PluginSet,
    config: &OcrConfig,
    primary: &ExtractedDocument,
) -> bool {
    let tesseract = config.tesseract_config.as_ref();
    let format = tesseract.map_or("markdown", |tesseract| tesseract.output_format.as_str());
    (config.call_context.known_full_page_scan || lost_pale_strokes(primary))
        && crate::plugins::registry::uses_stock_tesseract_profile(plugins, &config.backend)
        && config.effective_tessdata_model() == crate::core::config::ocr::TessdataModel::Fast
        && config.preprocessing.is_none()
        && matches!(format, "markdown" | "text")
        && has_word_elements(&primary.ocr_elements)
}

fn has_word_elements(elements: &[OcrElement]) -> bool {
    elements
        .iter()
        .any(|element| element.level == OcrElementLevel::Word && !element.text.trim().is_empty())
}

/// Tesseract's default `thresholding_method`: one Otsu threshold for the whole page.
const GLOBAL_OTSU: i32 = 0;
/// The `thresholding_method` that gives each tile of the page an Otsu threshold of its own.
const TILED_OTSU: i32 = 1;

/// Whether the first read reports pale text that its threshold turned into paper.
fn lost_pale_strokes(primary: &ExtractedDocument) -> bool {
    primary
        .ocr_read_receipt
        .is_some_and(|receipt| receipt.pale_strokes_lost)
}

/// Whether the second read looks for pale text. A known scan keeps the read that scans have, whatever the
/// first read reports.
fn reads_pale_strokes(config: &OcrConfig, primary: &ExtractedDocument) -> bool {
    !config.call_context.known_full_page_scan && lost_pale_strokes(primary)
}

/// The second read's configuration: the caller's read settings with only the thresholds replaced. A
/// scan is read with a contrast stretch. Beside black text, pale text of a flat picture falls to one
/// threshold for the whole page inside the engine too, so there each tile gets its own, and the pixels
/// stay as they are (#5203). The caller's configuration is not mutated.
fn unbinarized_config(effective: &OcrConfig, pale_strokes: bool) -> OcrConfig {
    let mut config = effective.clone();
    let tesseract = config.tesseract_config.get_or_insert_default();
    if pale_strokes && tesseract.thresholding_method == GLOBAL_OTSU {
        tesseract.thresholding_method = TILED_OTSU;
    }
    config.preprocessing = Some(ImagePreprocessingConfig {
        binarization_method: "none".to_owned(),
        deskew: false,
        contrast_enhance: !pale_strokes,
        ..Default::default()
    });
    let elements = config.element_config.get_or_insert_default();
    elements.include_elements = true;
    elements.min_level = OcrElementLevel::Word;
    config.call_context.automatic_segmentation_retry = false;
    config
}

/// Read the page a second time with [`unbinarized_config`], merging any words
/// only that read finds into `primary`. Every failure keeps the primary read whole.
pub(super) async fn retry(
    plugins: &crate::plugins::set::PluginSet,
    backend: &Arc<dyn OcrBackend>,
    page: impl Into<OcrPage>,
    effective: &OcrConfig,
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    let eligible = applies(plugins, effective, &primary);
    let page = page.into();
    let grainy = eligible && page_looks_like_film_grain(&page);
    if grainy {
        tracing::debug!("skipped unbinarized OCR re-read: the page raster carries strong film grain");
    }
    let config = (eligible && !grainy && effective.admit_optional_read())
        .then(|| unbinarized_config(effective, reads_pale_strokes(effective, &primary)));
    reread_if_eligible(cancel, config, primary, |config| async move {
        #[cfg(ocr_native)]
        {
            let builtin = plugins.ocr().read().builtin_tesseract_for(backend);
            if let Some(builtin) = builtin {
                return match page {
                    OcrPage::Encoded(bytes) => builtin.process_page(bytes, &config).await,
                    OcrPage::Raster(raster) => builtin.process_raster_read(raster, &config).await,
                };
            }
        }
        page.read(backend.as_ref(), &config).await.map(OcrPageRead::from)
    })
    .await
}

/// Whether the page raster carries uniform high-frequency film grain that the unbinarized contrast
/// read would take for thousands of letter fragments. Only an uncompressed raster is sampled.
fn page_looks_like_film_grain(page: &OcrPage) -> bool {
    let OcrPage::Raster(raster) = page else {
        return false;
    };
    let (width, height) = (raster.width(), raster.height());
    if width < MIN_GRAIN_SAMPLE_SIDE || height < MIN_GRAIN_SAMPLE_SIDE {
        return false;
    }
    let rgb = raster.rgb();
    let stride = width as usize * 3;
    let luma = |x: u32, y: u32| -> i16 {
        let offset = y as usize * stride + x as usize * 3;
        let (red, green, blue) = (
            i32::from(rgb[offset]),
            i32::from(rgb[offset + 1]),
            i32::from(rgb[offset + 2]),
        );
        ((red * 77 + green * 150 + blue * 29) >> 8) as i16
    };
    let pixels = (width - 1) as u64 * (height - 1) as u64;
    let step = ((pixels / GRAIN_SAMPLE_PAIRS as u64).isqrt() as u32).max(1);
    let mut diffs = Vec::new();
    let mut y = 0;
    while y < height - 1 {
        let mut x = 0;
        while x < width - 1 {
            let center = luma(x, y);
            diffs.push((center - luma(x + 1, y)).unsigned_abs());
            diffs.push((center - luma(x, y + 1)).unsigned_abs());
            x += step;
        }
        y += step;
    }
    if diffs.is_empty() {
        return false;
    }
    let middle = diffs.len() / 2;
    let (_, median, _) = diffs.select_nth_unstable(middle);
    f64::from(*median) >= FILM_GRAIN_MEDIAN_NEIGHBOR_DIFF
}

async fn reread_if_eligible(
    cancel: Option<&CancellationToken>,
    config: Option<OcrConfig>,
    primary: ExtractedDocument,
    read: impl AsyncFnOnce(OcrConfig) -> crate::Result<OcrPageRead>,
) -> crate::Result<ExtractedDocument> {
    check_cancelled(cancel)?;
    let Some(config) = config else {
        return Ok(primary);
    };
    check_cancelled(cancel)?;
    let keep_first = keeps_first_read(&config);
    let result = read(config).await;
    check_cancelled(cancel)?;
    match result {
        Ok(read) => {
            let candidate = read.document;
            // Under `auto_rotate` each read detects the orientation itself, and boxes merge only in one frame. ~keep
            if !super::image_split_line_retry::same_orientation(&primary, &candidate) {
                return Ok(primary);
            }
            let mut merged = primary;
            if merge(
                &mut merged,
                &candidate,
                read.processed_size,
                keep_first,
                MergeMode::Replace,
            ) {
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
            let mut primary = primary;
            super::optional_read_failed(&mut primary.processing_warnings, "unbinarized", &error);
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

/// The raster that owns the element boxes, with a compatibility adapter for legacy reads.
fn raster_size(read: &ExtractedDocument, legacy_size: Option<(u32, u32)>) -> Option<PageFrame> {
    let positive = |&(width, height): &(u32, u32)| width > 0 && height > 0;
    let (width, height) = match read.ocr_read_receipt {
        Some(receipt) => receipt.processed_size.filter(positive),
        None => legacy_size.filter(positive).or_else(|| {
            OcrReadReceipt::from_metadata(&read.metadata)
                .processed_size
                .filter(positive)
        }),
    }?;
    Some(PageFrame {
        width: f64::from(width),
        height: f64::from(height),
    })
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
    /// The first read holds this retry word key at least twice elsewhere on the page, so the
    /// retry spelling is corroborated when the first read misread one occurrence.
    corroborated: bool,
    element_index: Option<usize>,
    original: Option<OcrElement>,
}

#[derive(Clone, Debug)]
struct TextLine {
    bounds: BoxBounds,
    words: Vec<Word>,
    line_element_index: Option<usize>,
    page_number: Option<u32>,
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
        corroborated: false,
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
                page_number: (element.page_number > 0).then_some(element.page_number),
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
                page_number: None,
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

fn sample_anchors<T: Copy>(anchors: &[T]) -> Vec<T> {
    if anchors.len() <= MAX_FIT_ANCHORS {
        return anchors.to_vec();
    }
    (0..MAX_FIT_ANCHORS)
        .map(|index| anchors[index * anchors.len() / MAX_FIT_ANCHORS])
        .collect()
}

/// Least-squares line through the anchors. Anchors that do not span the axis, such as the words of one
/// column, say nothing about its scale, which then stays `known_scale`.
fn least_squares_axis(anchors: &[(f64, f64)], known_scale: f64) -> Option<AxisFit> {
    if anchors.is_empty() {
        return None;
    }
    if anchors.len() == 1 {
        return Some(AxisFit {
            scale: known_scale,
            offset: anchors[0].1 - known_scale * anchors[0].0,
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
    let scale = if variance > 1.0 {
        covariance / variance
    } else {
        known_scale
    };
    if !scale.is_finite() || !(0.2..=5.0).contains(&scale) {
        return Some(AxisFit {
            scale: known_scale,
            offset: mean_primary - known_scale * mean_candidate,
        });
    }
    Some(AxisFit {
        scale,
        offset: mean_primary - scale * mean_candidate,
    })
}

/// Estimate one axis with a Theil-Sen line so a stray pair cannot bend the whole frame, then
/// refine the least-squares fit over the anchors that agree with it.
fn robust_axis(anchors: &[(f64, f64)], known_scale: f64) -> AxisFit {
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
        known_scale
    } else {
        let slope = median(&mut slopes);
        if !slope.is_finite() || !(0.2..=5.0).contains(&slope) {
            known_scale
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
    least_squares_axis(&inliers, known_scale).unwrap_or(robust)
}

fn fit_axis(anchors: &[(f64, f64)], fallback: AxisFit) -> AxisFit {
    match anchors.len() {
        0 => fallback,
        1 => AxisFit {
            scale: fallback.scale,
            offset: anchors[0].1 - fallback.scale * anchors[0].0,
        },
        2 => least_squares_axis(anchors, fallback.scale).unwrap_or(fallback),
        _ => robust_axis(anchors, fallback.scale),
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
struct ReplacedWord {
    /// Index of the replaced word in the primary line's words.
    primary_word_index: usize,
    /// OCR element index of the replaced primary word.
    element_index: Option<usize>,
    /// The retry word that takes the primary word's place.
    word: Word,
}

#[derive(Clone, Debug, PartialEq)]
struct TableCellLocation {
    table_index: usize,
    table_id: Option<String>,
    page_number: u32,
    table_bounds: Option<BoxBounds>,
    row: usize,
    col: usize,
}

#[derive(Clone, Debug)]
struct TableCellEntry {
    text: String,
    location: TableCellLocation,
}

#[derive(Clone, Debug)]
struct LineChange {
    line_index: usize,
    old_text: String,
    new_text: String,
    bounds: BoxBounds,
    added_words: Vec<AddedWord>,
    replaced_words: Vec<ReplacedWord>,
    /// The table cell the primary line's text matched, if it was one.
    table_cell: Option<TableCellLocation>,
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
    /// The two lines are neighbors, and every view of the page puts this one behind the first. Set in a read
    /// that only gains words; otherwise each view picks one of the two.
    in_gap: bool,
}

struct NewLineMerge {
    new_line: Option<NewLine>,
    replacements: Vec<(usize, ReplacedWord)>,
    second_readings: Vec<SecondReading>,
}

/// A number of the second read at the place of a word of `line_index` that reads another number.
struct SecondReading {
    line_index: usize,
    candidate_index: usize,
    word: AddedWord,
}

/// What the second read may do to the words of the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MergeMode {
    /// A scanned page: a better reading takes the place of a word, and a changed line is ordered from left
    /// to right.
    Replace,
    /// A photo: every word of the first read keeps its spelling and its place in the reading order.
    AddOnly,
}

enum NewLineWordPlacement {
    /// The word collides with a different retry reading of a primary word and is skipped.
    Suppress,
    /// The word repeats a primary word at the same place; it is kept only if the line also
    /// carries words the primary read lacks, so a partial second reading is not truncated.
    SuppressDuplicate,
    Replacement(usize, Box<ReplacedWord>),
    SecondReading(Box<SecondReading>),
    Add,
}

fn table_bounds(table: &crate::types::Table) -> Option<BoxBounds> {
    table.bounding_box.map(|bbox| BoxBounds {
        left: bbox.x0,
        top: bbox.y0,
        right: bbox.x1,
        bottom: bbox.y1,
    })
}

fn table_cell_entries(tables: &[Arc<crate::types::Table>]) -> Vec<TableCellEntry> {
    let mut entries = Vec::new();
    for (table_index, table) in tables.iter().enumerate() {
        let table_bounds = table_bounds(table);
        for (row, cells) in table.cells.iter().enumerate() {
            for (col, cell) in cells.iter().enumerate() {
                let text = cell.trim();
                if text.is_empty() {
                    continue;
                }
                entries.push(TableCellEntry {
                    text: text.to_owned(),
                    location: TableCellLocation {
                        table_index,
                        table_id: table.table_id.clone(),
                        page_number: table.page_number,
                        table_bounds,
                        row,
                        col,
                    },
                });
            }
        }
    }
    entries
}

fn page_numbers_compatible(line_page: Option<u32>, table_page: u32) -> bool {
    match (line_page, (table_page > 0).then_some(table_page)) {
        (Some(line), Some(table)) => line == table,
        _ => true,
    }
}

fn line_center_inside(bounds: BoxBounds, line: &BoxBounds) -> bool {
    let center_x = line.center_x();
    let center_y = line.center_y();
    center_x >= bounds.left && center_x <= bounds.right && center_y >= bounds.top && center_y <= bounds.bottom
}

fn candidate_beats_table_cell(candidate: (bool, f64, bool), best: (bool, f64, bool)) -> bool {
    if candidate.0 != best.0 {
        return candidate.0;
    }
    if candidate.1 != best.1 {
        return candidate.1 > best.1;
    }
    candidate.2 && !best.2
}

fn match_table_cell(
    entries: &[TableCellEntry],
    line: &TextLine,
    claimed: &mut HashSet<(usize, usize, usize)>,
) -> Option<TableCellLocation> {
    let text = line.original_text.trim();
    if text.is_empty() {
        return None;
    }
    let mut best: Option<(bool, f64, bool, &TableCellLocation)> = None;
    for entry in entries.iter().filter(|entry| entry.text == text) {
        let location = &entry.location;
        if !page_numbers_compatible(line.page_number, location.page_number) {
            continue;
        }
        let (inside, overlap) = match location.table_bounds {
            Some(bounds) => {
                let inside = line_center_inside(bounds, &line.bounds);
                let overlap = bounds.intersection_area(&line.bounds);
                if !inside && overlap <= 0.0 {
                    continue;
                }
                (inside, overlap)
            }
            None => (false, 0.0),
        };
        let unclaimed = !claimed.contains(&(location.table_index, location.row, location.col));
        let beats = best.is_none_or(|(best_inside, best_overlap, best_unclaimed, _)| {
            candidate_beats_table_cell(
                (inside, overlap, unclaimed),
                (best_inside, best_overlap, best_unclaimed),
            )
        });
        if beats {
            best = Some((inside, overlap, unclaimed, location));
        }
    }
    best.map(|(_, _, _, location)| {
        let location = location.clone();
        claimed.insert((location.table_index, location.row, location.col));
        location
    })
}

fn table_cell_locations(tables: &[Arc<crate::types::Table>], lines: &[TextLine]) -> Vec<Option<TableCellLocation>> {
    let entries = table_cell_entries(tables);
    let mut claimed = HashSet::new();
    lines
        .iter()
        .map(|line| match_table_cell(&entries, line, &mut claimed))
        .collect()
}

/// Whether the two words read two different numbers. A wrong digit does not show in the confidence or
/// in the shape of a number, so neither reading may take the place of the other.
fn numbers_disagree(known: &Word, candidate: &Word) -> bool {
    let is_number = |key: &str| key.chars().any(char::is_numeric) && !key.chars().any(char::is_alphabetic);
    is_number(&known.key) && is_number(&candidate.key) && known.key != candidate.key
}

/// A directional single-digit OCR confusion in the retry (#5819).
fn is_numeric_confusion(known: &Word, candidate: &Word) -> bool {
    let (first, second) = (known.text.trim().as_bytes(), candidate.text.trim().as_bytes());
    if first.len() != second.len()
        || !known
            .key
            .as_bytes()
            .iter()
            .chain(candidate.key.as_bytes())
            .all(u8::is_ascii_digit)
    {
        return false;
    }
    let mut differences = first
        .iter()
        .zip(second)
        .filter(|(left, right)| left != right)
        .map(|(&left, &right)| (left, right));
    matches!(differences.next(), Some((b'7', b'1') | (b'5', b'9'))) && differences.next().is_none()
}

/// Whether the candidate is the start or the end of a number that `known` prints whole.
///
/// Read on its own, its box is as much narrower as it has fewer characters. A shorter number that fills the
/// place of the longer one is another reading of it, unless it lost digits. That is so for an unsure reading
/// of a number that the first read is sure of, and for the end of a number that the first read is surer of:
/// the start is where a second read loses digits, and no right number of 960 pages was such an end (#4963).
fn is_piece_of_number(known: &Word, candidate: &Word, mapped: &BoxBounds) -> bool {
    let (whole, piece) = (word_chars(known) as f64, word_chars(candidate) as f64);
    numbers_disagree(known, candidate)
        && (known.key.starts_with(&candidate.key) || known.key.ends_with(&candidate.key))
        && known.bounds.overlap_share(mapped) >= MIN_OVERLAP_SHARE
        && (mapped.width() * whole <= known.bounds.width() * (piece + 0.5)
            || piece < whole
                && (known.confidence >= MIN_REPLACEMENT_CONFIDENCE && candidate.confidence < MAX_REPLACED_CONFIDENCE
                    || known.key.ends_with(&candidate.key) && known.confidence > candidate.confidence))
}

/// Whether `known` already occupies the place `candidate` maps to, whatever either reads there.
///
/// Two reads of one printed word may disagree on its text; adding the second reading beside the
/// first prints both. A shared place therefore keeps one word: the default read's word stays and
/// the candidate word is skipped, while a candidate word at a place the default read left empty
/// is still added. Same-text boxes shifted within a word height also coincide. A distinct word at
/// a shared place is kept when the retry reads it more confidently or completes a fragment of the
/// word the default read cut short, so a weak first reading does not hide the right word. Two
/// different numbers at one place are both kept except for directional OCR confusions (#5819).
fn word_shares_place(known: &Word, candidate: &Word, mapped: &BoxBounds) -> bool {
    if candidate.key.is_empty() {
        return known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE;
    }
    if is_piece_of_number(known, candidate, mapped) {
        return true;
    }
    let same_word = known.key == candidate.key;
    if known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE {
        return same_word
            || is_numeric_confusion(known, candidate)
            || !(numbers_disagree(known, candidate) || candidate_beats_primary(known, candidate));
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

/// Whether two readings have a shape that could be the same printed word: `candidate` contains
/// `known`, or they share a leading run of at least [`MIN_FRAGMENT_PREFIX_CHARS`] covering half of
/// `known`.
fn has_misread_shape(known: &str, candidate: &str) -> bool {
    if candidate.contains(known) {
        return true;
    }
    let known_chars = known.chars().count();
    let shared_prefix = known
        .chars()
        .zip(candidate.chars())
        .take_while(|(known_char, candidate_char)| known_char == candidate_char)
        .count();
    shared_prefix >= MIN_FRAGMENT_PREFIX_CHARS && shared_prefix * 2 >= known_chars
}

/// Whether a retry word at a shared place is demonstrably a better reading of the primary word:
/// a more confident reading of a low-confidence first read, a high-confidence replacement of a
/// moderately unsure one, a spelling corroborated elsewhere in the first read, or a longer word
/// that completes a fragment the first read cut short. A small confidence edge alone never
/// replaces a moderately confident first-read word, and a corroborated spelling replaces only a
/// similar shape whose first read is unsure or clearly behind the retry.
fn candidate_beats_primary(known: &Word, candidate: &Word) -> bool {
    let known_chars = known.key.chars().count();
    let candidate_chars = candidate.key.chars().count();
    if candidate.corroborated
        && candidate_chars >= known_chars
        && candidate.confidence > known.confidence
        && has_misread_shape(&known.key, &candidate.key)
        && (known.confidence <= MAX_REPLACED_CONFIDENCE
            || candidate.confidence - known.confidence >= MIN_REPLACEMENT_CONFIDENCE_MARGIN)
    {
        return true;
    }
    if known.confidence <= LOW_RECOGNITION_CONFIDENCE
        && candidate.confidence - known.confidence >= MIN_LOW_CONFIDENCE_LEAD
    {
        return true;
    }
    if known.confidence <= MAX_REPLACED_CONFIDENCE
        && candidate.confidence >= MIN_REPLACEMENT_CONFIDENCE
        && candidate.confidence - known.confidence >= MIN_REPLACEMENT_CONFIDENCE_MARGIN
    {
        return true;
    }
    if known_chars < 2 || candidate_chars <= known_chars || candidate_chars > known_chars * MAX_FRAGMENT_LENGTH_MULTIPLE
    {
        return false;
    }
    has_misread_shape(&known.key, &candidate.key)
}

/// Rank two retry candidates for the same primary word: a longer completion wins, otherwise the
/// more confident reading.
fn candidate_reads_better(known: &Word, candidate: &Word) -> bool {
    let known_chars = known.key.chars().count();
    let candidate_chars = candidate.key.chars().count();
    let known_is_fragment = candidate_chars > known_chars
        && candidate_chars <= known_chars * MAX_FRAGMENT_LENGTH_MULTIPLE
        && (candidate.key.contains(known.key.as_str()) || {
            let shared_prefix = known
                .key
                .chars()
                .zip(candidate.key.chars())
                .take_while(|(known_char, candidate_char)| known_char == candidate_char)
                .count();
            known_chars >= 2 && shared_prefix >= MIN_FRAGMENT_PREFIX_CHARS && shared_prefix * 2 >= known_chars
        });
    let candidate_is_fragment = known_chars > candidate_chars
        && known_chars <= candidate_chars * MAX_FRAGMENT_LENGTH_MULTIPLE
        && known.key.contains(candidate.key.as_str());
    if known_is_fragment != candidate_is_fragment {
        return known_is_fragment;
    }
    candidate.confidence > known.confidence
}

fn better_word_at_place<'a>(existing: &'a [Word], candidate: &Word, mapped: &BoxBounds) -> Option<(usize, &'a Word)> {
    if candidate.key.is_empty() {
        return None;
    }
    existing.iter().enumerate().find(|(_, known)| {
        known.key != candidate.key
            && known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE
            && !numbers_disagree(known, candidate)
            && candidate_beats_primary(known, candidate)
    })
}

fn word_coincides(existing: &[Word], candidate: &Word, mapped: &BoxBounds) -> bool {
    existing.iter().any(|known| word_shares_place(known, candidate, mapped))
}

/// Whether a line other than `own_line` holds the candidate word at its place. Word boxes taller than the
/// text put words of two close rows into one candidate line. Only boxes that lie on each other count here:
/// rows can be closer than the tolerance for shifted boxes, and equal numbers stand above each other.
fn printed_on_another_line(lines: &[TextLine], own_line: usize, candidate: &Word, mapped: &BoxBounds) -> bool {
    let holds = |line: &TextLine| {
        line.words.iter().any(|known| {
            (known.key == candidate.key && known.bounds.overlap_share(mapped) >= MIN_OVERLAP_SHARE)
                || (known.bounds.same_place_share(mapped) >= MIN_OVERLAP_SHARE
                    && is_numeric_confusion(known, candidate))
                || is_piece_of_number(known, candidate, mapped)
        })
    };
    !holds(&lines[own_line])
        && lines
            .iter()
            .enumerate()
            .any(|(index, line)| index != own_line && holds(line))
}

/// The candidate number as another reading of a number of `line`. It takes the box of the first
/// reading, so that the two sort and print side by side, the first read's number first.
fn second_reading(
    line_index: usize,
    line: &TextLine,
    candidate_index: usize,
    candidate_word: &Word,
    mapped: BoxBounds,
) -> Option<SecondReading> {
    if word_coincides(&line.words, candidate_word, &mapped) {
        return None;
    }
    let known = line.words.iter().find(|known| {
        numbers_disagree(known, candidate_word) && known.bounds.same_place_share(&mapped) >= MIN_OVERLAP_SHARE
    })?;
    Some(SecondReading {
        line_index,
        candidate_index,
        word: added_candidate(candidate_word, known.bounds)?,
    })
}

/// The candidate number as another reading of a number that stands in a line other than `own_line`. A line
/// of the second read can hold words of two close rows, and the number belongs beside the one it re-reads.
fn second_reading_on_another_line(
    (own_line, lines): (usize, &[TextLine]),
    (candidate_index, candidate_word): (usize, &Word),
    mapped: BoxBounds,
) -> Option<SecondReading> {
    lines
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != own_line)
        .find_map(|(index, line)| second_reading(index, line, candidate_index, candidate_word, mapped))
}

/// Whether `candidate_line` sits inside `primary_line`, in the default read's pixel frame.
///
/// A second read can return only part of a row (one half of a split row, one cell, or a
/// misread label). Its line box is then much smaller than the first read's row, so the word
/// boxes must still be compared with that row. A candidate line that extends beyond the
/// primary line is its own line instead.
fn line_sits_on(primary_line: &TextLine, candidate_line: &TextLine, fit: WordFit) -> bool {
    let candidate_bounds = fit.map_bounds(candidate_line.bounds);
    primary_line.bounds.intersection_area(&candidate_bounds) / candidate_bounds.area().max(1.0) >= MIN_OVERLAP_SHARE
}

/// Whether `candidate_line` covers the same row as `primary_line`, rather than only a fragment
/// of it, in the default read's pixel frame.
fn line_coincides_with(primary_line: &TextLine, candidate_line: &TextLine, fit: WordFit) -> bool {
    primary_line
        .bounds
        .same_place_share(&fit.map_bounds(candidate_line.bounds))
        >= MIN_OVERLAP_SHARE
}

fn replacement_candidate(primary_line: &TextLine, candidate_word: &Word, mapped: BoxBounds) -> Option<ReplacedWord> {
    let (word_index, known) = better_word_at_place(&primary_line.words, candidate_word, &mapped)?;
    let original = candidate_word.original.clone()?;
    Some(ReplacedWord {
        primary_word_index: word_index,
        element_index: known.element_index,
        word: Word {
            key: candidate_word.key.clone(),
            text: candidate_word.text.clone(),
            bounds: mapped,
            confidence: candidate_word.confidence,
            corroborated: false,
            element_index: None,
            original: Some(original),
        },
    })
}

fn added_candidate(candidate_word: &Word, mapped: BoxBounds) -> Option<AddedWord> {
    if word_chars(candidate_word) < MIN_NON_FRAGMENT_WORD_CHARS
        && candidate_word.confidence < LOW_RECOGNITION_CONFIDENCE
    {
        return None;
    }
    let original = candidate_word.original.clone()?;
    Some(AddedWord {
        key: candidate_word.key.clone(),
        text: candidate_word.text.clone(),
        bounds: mapped,
        confidence: candidate_word.confidence,
        original,
    })
}

fn coincides_with_added(added: &[AddedWord], candidate_word: &Word, mapped: &BoxBounds) -> bool {
    added.iter().any(|added_word| {
        let word = Word {
            key: added_word.key.clone(),
            text: added_word.text.clone(),
            bounds: added_word.bounds,
            confidence: added_word.confidence,
            corroborated: false,
            element_index: None,
            original: None,
        };
        word_coincides(&[word], candidate_word, mapped)
    })
}

fn added_as_word(added: &AddedWord) -> Word {
    Word {
        key: added.key.clone(),
        text: added.text.clone(),
        bounds: added.bounds,
        confidence: added.confidence,
        corroborated: false,
        element_index: None,
        original: None,
    }
}

fn sort_words(words: &mut [Word]) {
    words.sort_by(|left, right| {
        left.bounds
            .left
            .total_cmp(&right.bounds.left)
            .then(left.bounds.top.total_cmp(&right.bounds.top))
    });
}

fn assemble_line_words(
    primary_line: &TextLine,
    added: &[AddedWord],
    replaced: &BTreeMap<usize, ReplacedWord>,
    mode: MergeMode,
) -> Vec<Word> {
    let mut words: Vec<Word> = primary_line
        .words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            replaced
                .get(&index)
                .map_or_else(|| word.clone(), |replacement| replacement.word.clone())
        })
        .collect();
    let mut added: Vec<Word> = added.iter().map(added_as_word).collect();
    if mode == MergeMode::Replace {
        words.extend(added);
        sort_words(&mut words);
        return words;
    }
    words.sort_by_key(|word| word.element_index);
    sort_words(&mut added);
    for word in added {
        let after = words.iter().rposition(|known| known.bounds.left <= word.bounds.left);
        words.insert(after.map_or(0, |index| index + 1), word);
    }
    words
}

fn build_line_change(
    line_index: usize,
    primary_line: &TextLine,
    added: Vec<AddedWord>,
    replaced: BTreeMap<usize, ReplacedWord>,
    table_cell: Option<TableCellLocation>,
    mode: MergeMode,
) -> Option<LineChange> {
    let words = assemble_line_words(primary_line, &added, &replaced, mode);
    if words.is_empty() {
        return None;
    }
    let old_text = primary_line.original_text.clone();
    let new_text = join_words(&words);
    if old_text == new_text {
        return None;
    }
    let bounds = union_word_bounds(&words);
    Some(LineChange {
        line_index,
        old_text,
        new_text,
        bounds,
        added_words: added,
        replaced_words: replaced.into_values().collect(),
        table_cell,
        words,
    })
}

fn replacement_applies(primary_line: &TextLine, replacement: &ReplacedWord) -> bool {
    primary_line
        .words
        .get(replacement.primary_word_index)
        .is_some_and(|word| word.element_index == replacement.element_index)
}

fn insert_replacement(
    collapsed: &mut BTreeMap<usize, ReplacedWord>,
    primary_line: &TextLine,
    replacement: ReplacedWord,
) {
    if !replacement_applies(primary_line, &replacement) {
        return;
    }
    match collapsed.entry(replacement.primary_word_index) {
        Entry::Vacant(entry) => {
            entry.insert(replacement);
        }
        Entry::Occupied(mut entry) => {
            if candidate_reads_better(&entry.get().word, &replacement.word) {
                entry.insert(replacement);
            }
        }
    }
}

fn word_chars(word: &Word) -> usize {
    word.key.chars().count()
}

fn line_is_noise_fragment(line: &TextLine) -> bool {
    !line.words.is_empty()
        && line
            .words
            .iter()
            .all(|word| word_chars(word) < MIN_NON_FRAGMENT_WORD_CHARS && word.confidence < LOW_RECOGNITION_CONFIDENCE)
}

fn candidate_read_is_noise_dominated(primary_lines: &[TextLine], candidate_lines: &[TextLine]) -> bool {
    let candidate_words: Vec<&Word> = candidate_lines.iter().flat_map(|line| &line.words).collect();
    let total = candidate_words.len();
    if total < MIN_NOISE_DIAGNOSIS_WORDS {
        return false;
    }
    let short_words = candidate_words
        .iter()
        .filter(|word| word_chars(word) < MIN_NON_FRAGMENT_WORD_CHARS)
        .count();
    if (short_words as f64) < total as f64 * MIN_NOISE_FRAGMENT_SHARE {
        return false;
    }
    let low_confidence = candidate_words
        .iter()
        .filter(|word| word.confidence < LOW_RECOGNITION_CONFIDENCE)
        .count();
    if (low_confidence as f64) >= total as f64 * MIN_NOISE_LOW_CONFIDENCE_SHARE {
        return true;
    }
    let primary_words: usize = primary_lines.iter().map(|line| line.words.len()).sum();
    if total < primary_words.saturating_mul(MIN_NOISE_WORD_EXPANSION) {
        return false;
    }
    let non_empty_lines = candidate_lines.iter().filter(|line| !line.words.is_empty()).count();
    if non_empty_lines == 0 {
        return false;
    }
    let single_word_lines = candidate_lines.iter().filter(|line| line.words.len() == 1).count();
    (single_word_lines as f64) >= non_empty_lines as f64 * MIN_NOISE_SINGLE_WORD_LINE_SHARE
}

/// Mark candidate words whose spelling the first read already holds at least twice elsewhere on
/// the page, so a confident retry reading can recover a misread occurrence.
fn mark_corroborated_words(primary_lines: &[TextLine], candidate_lines: &mut [TextLine]) {
    let mut primary_word_counts: HashMap<&str, usize> = HashMap::new();
    for word in primary_lines.iter().flat_map(|line| &line.words) {
        if !word.key.is_empty() {
            *primary_word_counts.entry(word.key.as_str()).or_insert(0) += 1;
        }
    }
    for word in candidate_lines.iter_mut().flat_map(|line| &mut line.words) {
        word.corroborated = !word.key.is_empty()
            && primary_word_counts
                .get(word.key.as_str())
                .is_some_and(|count| *count >= MIN_CORROBORATED_OCCURRENCES);
    }
}

/// The second read's lines without its recognition noise: none when noise dominates the read.
fn usable_candidate_lines(primary_lines: &[TextLine], mut candidate_lines: Vec<TextLine>) -> Vec<TextLine> {
    mark_corroborated_words(primary_lines, &mut candidate_lines);
    if candidate_read_is_noise_dominated(primary_lines, &candidate_lines) {
        tracing::debug!(
            primary_lines = primary_lines.len(),
            candidate_lines = candidate_lines.len(),
            "ignored unbinarized OCR re-read dominated by recognition noise"
        );
        return Vec::new();
    }
    candidate_lines.retain(|line| !line_is_noise_fragment(line));
    candidate_lines
}

/// Whether a merged second read keeps the page as its first read left it.
fn keeps_first_read(config: &OcrConfig) -> bool {
    #[cfg(all(auto_rotate, feature = "pdf", feature = "ocr"))]
    let keep = config.read_runtime.keep_first_read;
    #[cfg(not(all(auto_rotate, feature = "pdf", feature = "ocr")))]
    let keep = {
        let _ = config;
        false
    };
    keep
}

/// Whether the page was turned before it was read. There the second read of a number is wrong far more often
/// than the first (19 of 20 on a scanned table turned by a quarter), so only its missing words count.
fn was_turned(primary: &ExtractedDocument) -> bool {
    primary
        .metadata
        .additional
        .get(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY)
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}

/// Merge the candidate's words that the primary read lacks into `primary`. Returns whether any
/// word was added; when it returns false `primary` is unchanged. With `keep_first` a changed `primary`
/// holds a copy of itself as it was.
pub(super) fn merge(
    primary: &mut ExtractedDocument,
    candidate: &ExtractedDocument,
    candidate_size: Option<(u32, u32)>,
    keep_first: bool,
    mode: MergeMode,
) -> bool {
    let primary_elements = primary.ocr_elements.as_slice();
    let candidate_elements = candidate.ocr_elements.as_slice();
    let primary_lines = build_lines(primary_elements, false);
    let candidate_lines = build_lines(candidate_elements, true);
    if primary_lines.is_empty() || candidate_lines.is_empty() {
        return false;
    }
    let candidate_lines = usable_candidate_lines(&primary_lines, candidate_lines);
    if candidate_lines.is_empty() {
        return false;
    }
    let table_cells = table_cell_locations(&primary.tables, &primary_lines);
    let frames = raster_size(primary, None).zip(raster_size(candidate, candidate_size));
    let (candidate_lines, frames) = turn::align(&primary_lines, candidate_lines, frames);
    let matches = match_candidate_lines(&primary_lines, &candidate_lines, frames);
    let fit = estimate_fit(&primary_lines, &candidate_lines, &matches, frames);
    let mut changes = Vec::new();
    let mut new_lines = Vec::new();
    let mut replacements: BTreeMap<(usize, usize), ReplacedWord> = BTreeMap::new();
    let mut second_readings = Vec::new();
    for (candidate_index, candidate_line) in candidate_lines.iter().enumerate() {
        match matches[candidate_index] {
            Some(primary_index) => {
                if let Some(change) = merge_line(
                    (primary_index, &primary_lines),
                    (candidate_index, candidate_line),
                    fit,
                    table_cells[primary_index].clone(),
                    &mut second_readings,
                    mode,
                ) {
                    changes.push(change);
                }
            }
            None => {
                let merged = merge_new_line(
                    (candidate_index, candidate_line),
                    &primary_lines,
                    fit,
                    &table_cells,
                    mode,
                );
                if let Some(new_line) = merged.new_line {
                    new_lines.push(new_line);
                }
                second_readings.extend(merged.second_readings);
                for (primary_index, replacement) in merged.replacements {
                    let key = (primary_index, replacement.primary_word_index);
                    let replace = replacements
                        .get(&key)
                        .is_none_or(|existing| candidate_reads_better(&existing.word, &replacement.word));
                    if replace {
                        replacements.insert(key, replacement);
                    }
                }
            }
        }
    }
    merge_replacements(&primary_lines, &table_cells, &mut changes, replacements);
    if was_turned(primary) {
        second_readings.clear();
    }
    place_second_readings(
        &primary_lines,
        &table_cells,
        &primary.tables,
        &mut changes,
        &mut new_lines,
        second_readings,
        mode,
    );
    merge_same_row_new_lines(&mut new_lines);
    if changes.is_empty() && new_lines.is_empty() {
        return false;
    }
    annotate_new_line_anchors(&mut new_lines, &matches);
    if mode == MergeMode::AddOnly {
        for new_line in &mut new_lines {
            put_in_gap(new_line, &primary_lines);
        }
    }
    if keep_first {
        primary.ocr_first_read = Some(Box::new(primary.clone()));
    }
    apply::apply_changes(primary, &primary_lines, &changes, &new_lines, mode);
    true
}

fn merge_replacements(
    primary_lines: &[TextLine],
    table_cells: &[Option<TableCellLocation>],
    changes: &mut Vec<LineChange>,
    replacements: BTreeMap<(usize, usize), ReplacedWord>,
) {
    let mut by_line: BTreeMap<usize, Vec<ReplacedWord>> = BTreeMap::new();
    for ((line_index, _), replacement) in replacements {
        by_line.entry(line_index).or_default().push(replacement);
    }
    for (line_index, replacements) in by_line {
        let primary_line = &primary_lines[line_index];
        let existing_index = changes.iter().position(|change| change.line_index == line_index);
        let mut collapsed: BTreeMap<usize, ReplacedWord> = BTreeMap::new();
        if let Some(index) = existing_index {
            for replacement in &changes[index].replaced_words {
                insert_replacement(&mut collapsed, primary_line, replacement.clone());
            }
        }
        for replacement in replacements {
            insert_replacement(&mut collapsed, primary_line, replacement);
        }
        if collapsed.is_empty() && existing_index.is_none() {
            continue;
        }
        let added: Vec<AddedWord> = existing_index
            .map(|index| changes[index].added_words.clone())
            .unwrap_or_default();
        let words = assemble_line_words(primary_line, &added, &collapsed, MergeMode::Replace);
        if words.is_empty() {
            continue;
        }
        let old_text = existing_index
            .map(|index| changes[index].old_text.clone())
            .unwrap_or_else(|| primary_line.original_text.clone());
        let new_text = join_words(&words);
        if existing_index.is_none() && old_text == new_text {
            continue;
        }
        let bounds = union_word_bounds(&words);
        let replaced_words: Vec<ReplacedWord> = collapsed.into_values().collect();
        if let Some(index) = existing_index {
            changes[index].words = words;
            changes[index].new_text = new_text;
            changes[index].bounds = bounds;
            changes[index].replaced_words = replaced_words;
        } else {
            changes.push(LineChange {
                line_index,
                old_text,
                new_text,
                bounds,
                added_words: Vec::new(),
                replaced_words,
                table_cell: table_cells[line_index].clone(),
                words,
            });
        }
    }
    changes.sort_by_key(|change| change.line_index);
}

/// Print each second reading behind the first one, in its line and table cell. A table takes the
/// other lines inside it out of the text, so there the second reading is a line of its own.
fn place_second_readings(
    primary_lines: &[TextLine],
    table_cells: &[Option<TableCellLocation>],
    tables: &[Arc<crate::types::Table>],
    changes: &mut Vec<LineChange>,
    new_lines: &mut Vec<NewLine>,
    readings: Vec<SecondReading>,
    mode: MergeMode,
) {
    let mut by_line: BTreeMap<usize, Vec<AddedWord>> = BTreeMap::new();
    for reading in readings {
        let line_index = reading.line_index;
        if table_cells[line_index].is_none() && apply::in_a_table(&reading.word.bounds, tables) {
            new_lines.extend(new_line_from_words(reading.candidate_index, vec![reading.word]));
            continue;
        }
        let words = by_line.entry(line_index).or_default();
        if !coincides_with_added(words, &added_as_word(&reading.word), &reading.word.bounds) {
            words.push(reading.word);
        }
    }
    for (line_index, words) in by_line {
        let existing = changes.iter().position(|change| change.line_index == line_index);
        let (mut added, replaced) = existing.map_or_else(Default::default, |index| {
            let change = changes.remove(index);
            let replaced = change
                .replaced_words
                .into_iter()
                .map(|replacement| (replacement.primary_word_index, replacement))
                .collect();
            (change.added_words, replaced)
        });
        added.extend(words);
        let table_cell = table_cells[line_index].clone();
        changes.extend(build_line_change(
            line_index,
            &primary_lines[line_index],
            added,
            replaced,
            table_cell,
            mode,
        ));
    }
    changes.sort_by_key(|change| change.line_index);
    new_lines.sort_by_key(|line| line.candidate_index);
}

fn merge_line(
    (primary_index, primary_lines): (usize, &[TextLine]),
    (candidate_index, candidate_line): (usize, &TextLine),
    fit: WordFit,
    table_cell: Option<TableCellLocation>,
    second_readings: &mut Vec<SecondReading>,
    mode: MergeMode,
) -> Option<LineChange> {
    let primary_line = &primary_lines[primary_index];
    let replaces_conflicts = table_cell.is_some();
    let mut added = Vec::new();
    let mut replaced: BTreeMap<usize, ReplacedWord> = BTreeMap::new();
    for candidate_word in &candidate_line.words {
        if candidate_word.key.is_empty() {
            continue;
        }
        let mapped = fit.map_word(candidate_word);
        if mode == MergeMode::Replace
            && (replaces_conflicts || candidate_word.corroborated)
            && let Some(replacement) = replacement_candidate(primary_line, candidate_word, mapped)
            && !replaced.contains_key(&replacement.primary_word_index)
        {
            replaced.insert(replacement.primary_word_index, replacement);
            continue;
        }
        if printed_on_another_line(primary_lines, primary_index, candidate_word, &mapped) {
            continue;
        }
        if let Some(reading) = second_reading(primary_index, primary_line, candidate_index, candidate_word, mapped) {
            second_readings.push(reading);
            continue;
        }
        let already_present = word_coincides(&primary_line.words, candidate_word, &mapped)
            || coincides_with_added(&added, candidate_word, &mapped);
        if already_present {
            continue;
        }
        if let Some(reading) = second_reading_on_another_line(
            (primary_index, primary_lines),
            (candidate_index, candidate_word),
            mapped,
        ) {
            second_readings.push(reading);
            continue;
        }
        if let Some(word) = added_candidate(candidate_word, mapped) {
            added.push(word);
        }
    }
    if added.is_empty() && replaced.is_empty() {
        return None;
    }
    build_line_change(primary_index, primary_line, added, replaced, table_cell, mode)
}

fn classify_new_line_word(
    (candidate_index, candidate_word): (usize, &Word),
    mapped: BoxBounds,
    holding: &[(usize, &TextLine)],
    table_cells: &[Option<TableCellLocation>],
    keeps_partial_duplicates: bool,
    mode: MergeMode,
) -> NewLineWordPlacement {
    for (primary_index, line) in holding {
        if mode == MergeMode::Replace
            && (table_cells[*primary_index].is_some() || candidate_word.corroborated)
            && let Some(replacement) = replacement_candidate(line, candidate_word, mapped)
        {
            return NewLineWordPlacement::Replacement(*primary_index, Box::new(replacement));
        }
        if let Some(reading) = second_reading(*primary_index, line, candidate_index, candidate_word, mapped) {
            return NewLineWordPlacement::SecondReading(Box::new(reading));
        }
        if word_coincides(&line.words, candidate_word, &mapped) {
            let repeats_primary_word = keeps_partial_duplicates
                && holding.iter().any(|(_, other)| {
                    other.words.iter().any(|known| {
                        known.key == candidate_word.key && word_shares_place(known, candidate_word, &mapped)
                    })
                });
            return if repeats_primary_word {
                NewLineWordPlacement::SuppressDuplicate
            } else {
                NewLineWordPlacement::Suppress
            };
        }
    }
    NewLineWordPlacement::Add
}

fn new_line_from_words(candidate_index: usize, mut words: Vec<AddedWord>) -> Option<NewLine> {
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
        in_gap: false,
    })
}

/// Which words of `candidate_line` the first read already prints. A box that lies on the word repeats it. A box
/// that is only near may be a second print of that word, so each word of the first read accounts for one of them.
fn words_already_printed(primary: &[TextLine], candidate_line: &TextLine, fit: WordFit) -> Vec<bool> {
    let known_words = primary.iter().flat_map(|line| &line.words).collect::<Vec<_>>();
    let mut printed = vec![false; candidate_line.words.len()];
    let mut accounted = vec![false; known_words.len()];
    let mut near = Vec::new();
    for (word_index, word) in candidate_line.words.iter().enumerate() {
        if word.key.is_empty() {
            continue;
        }
        let mapped = fit.map_word(word);
        for (known_index, known) in known_words.iter().enumerate() {
            if known.key != word.key || !word_shares_place(known, word, &mapped) {
                continue;
            }
            if known.bounds.overlap_share(&mapped) >= MIN_OVERLAP_SHARE {
                printed[word_index] = true;
                accounted[known_index] = true;
            } else {
                let distance =
                    (known.bounds.center_x() - mapped.center_x()).hypot(known.bounds.center_y() - mapped.center_y());
                near.push((distance, word_index, known_index));
            }
        }
    }
    near.retain(|(_, word_index, known_index)| !printed[*word_index] && !accounted[*known_index]);
    near.sort_by(|left, right| left.0.total_cmp(&right.0));
    let near = near
        .into_iter()
        .map(|(_, word, known)| (word, known))
        .collect::<Vec<_>>();
    let mut repeated_by = vec![None; known_words.len()];
    for (word_index, _) in &near {
        if !printed[*word_index] {
            let mut tried = vec![false; known_words.len()];
            printed[*word_index] = pair_with_near_word(*word_index, &near, &mut repeated_by, &mut tried);
        }
    }
    printed
}

/// Pair a word of the second read with a word of the first that is near it, where each has one partner. A word
/// that has a partner already moves to another one near it when that makes room.
fn pair_with_near_word(
    word_index: usize,
    near: &[(usize, usize)],
    repeated_by: &mut [Option<usize>],
    tried: &mut [bool],
) -> bool {
    for (_, known_index) in near.iter().filter(|(word, _)| *word == word_index) {
        if std::mem::replace(&mut tried[*known_index], true) {
            continue;
        }
        if repeated_by[*known_index].is_none_or(|other| pair_with_near_word(other, near, repeated_by, tried)) {
            repeated_by[*known_index] = Some(word_index);
            return true;
        }
    }
    false
}

fn merge_new_line(
    (candidate_index, candidate_line): (usize, &TextLine),
    primary: &[TextLine],
    fit: WordFit,
    table_cells: &[Option<TableCellLocation>],
    mode: MergeMode,
) -> NewLineMerge {
    let holding = primary
        .iter()
        .enumerate()
        .filter(|(_, line)| line_sits_on(line, candidate_line, fit))
        .collect::<Vec<_>>();
    let keeps_partial_duplicates = !holding
        .iter()
        .any(|(_, line)| line_coincides_with(line, candidate_line, fit));
    let mut words = Vec::new();
    let mut suppressed_duplicates = Vec::new();
    let mut has_added = false;
    let mut replacements = Vec::new();
    let mut second_readings = Vec::new();
    // The line that prints a word already can be too short for the candidate line to sit on it. ~keep
    let already_printed = match mode {
        MergeMode::AddOnly => words_already_printed(primary, candidate_line, fit),
        MergeMode::Replace => vec![false; candidate_line.words.len()],
    };
    for (candidate_word, already_printed) in candidate_line.words.iter().zip(already_printed) {
        if candidate_word.key.is_empty() || already_printed {
            continue;
        }
        let mapped = fit.map_word(candidate_word);
        match classify_new_line_word(
            (candidate_index, candidate_word),
            mapped,
            &holding,
            table_cells,
            keeps_partial_duplicates,
            mode,
        ) {
            NewLineWordPlacement::Suppress => {}
            NewLineWordPlacement::SuppressDuplicate => {
                if let Some(word) = added_candidate(candidate_word, mapped) {
                    suppressed_duplicates.push(word);
                }
            }
            NewLineWordPlacement::Replacement(primary_index, replacement) => {
                replacements.push((primary_index, *replacement));
            }
            NewLineWordPlacement::SecondReading(reading) => second_readings.push(*reading),
            NewLineWordPlacement::Add => {
                if let Some(word) = added_candidate(candidate_word, mapped) {
                    has_added = true;
                    words.push(word);
                }
            }
        }
    }
    // A read that only gains words already prints the repeated ones in its own line. ~keep
    if has_added && mode == MergeMode::Replace {
        words.extend(suppressed_duplicates);
    }
    NewLineMerge {
        new_line: new_line_from_words(candidate_index, words),
        replacements,
        second_readings,
    }
}

/// Join adjacent lines only the second read has when they are disjoint horizontal fragments of
/// one printed row, so the row keeps its word spacing instead of being emitted as two pieces.
fn merge_same_row_new_lines(new_lines: &mut Vec<NewLine>) {
    let mut index = 0;
    while index + 1 < new_lines.len() {
        let left_is_first = new_lines[index].bounds.left <= new_lines[index + 1].bounds.left;
        let (left, right) = if left_is_first {
            (&new_lines[index], &new_lines[index + 1])
        } else {
            (&new_lines[index + 1], &new_lines[index])
        };
        let min_height = left.bounds.height().min(right.bounds.height());
        let vertical_overlap = left.bounds.bottom.min(right.bounds.bottom) - left.bounds.top.max(right.bounds.top);
        let gap = right.bounds.left - left.bounds.right;
        let max_height = left.bounds.height().max(right.bounds.height());
        let same_row = min_height > 0.0
            && vertical_overlap / min_height >= MIN_OVERLAP_SHARE
            && gap >= 0.0
            && gap <= max_height * 2.0;
        if !same_row {
            index += 1;
            continue;
        }
        let (left_index, right_index) = if left_is_first {
            (index, index + 1)
        } else {
            (index + 1, index)
        };
        let candidate_index = new_lines[left_index].candidate_index;
        let mut words = new_lines[left_index].words.clone();
        words.extend(new_lines[right_index].words.iter().cloned());
        if let Some(merged) = new_line_from_words(candidate_index, words) {
            new_lines[left_index] = merged;
        }
        new_lines.remove(right_index);
    }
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

/// Put the new line in one gap between neighboring lines: behind the line it follows or before the line it
/// precedes, whichever is nearer. New lines that share a gap then share both anchors, so they keep their order.
fn put_in_gap(new_line: &mut NewLine, primary_lines: &[TextLine]) {
    let distance = |index: usize| apply::gap_within_or_outside(&new_line.bounds, &primary_lines[index].bounds);
    let gap = match (new_line.after_line, new_line.before_line) {
        (Some(after), Some(before)) if distance(before) < distance(after) => before,
        (Some(after), _) => after + 1,
        (None, Some(before)) => before,
        (None, None) => return,
    };
    new_line.after_line = gap.checked_sub(1);
    new_line.before_line = (gap < primary_lines.len()).then_some(gap);
    new_line.in_gap = true;
}

#[path = "image_unbinarized_retry/apply.rs"]
mod apply;
#[path = "image_unbinarized_retry/turn.rs"]
mod turn;

#[cfg(test)]
#[path = "image_unbinarized_retry/tests.rs"]
mod tests;
