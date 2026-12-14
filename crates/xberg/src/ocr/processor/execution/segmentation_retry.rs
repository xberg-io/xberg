//! A second Tesseract read of a poor whole-page scan, merged with the first read inside the
//! processor (#3984).
//!
//! A whole-page scan is read in sparse-text mode first. That mode splits a dense, multi-column or
//! boxed layout into fragments, so a page whose first read is poor is read again in automatic
//! page segmentation, on a retry engine, from the thresholded image of the first engine. The two
//! hOCR reads are two readings of one page: the better reading of each place is kept, and the page
//! assembly runs once on the merged document.

use super::super::script_retry::ModelSet;
use super::primary_output::Output;
use super::{
    DictionaryLineFilter, ModelContext, OcrError, RetryApiPools, RetryStage, TesseractAPI, TesseractConfig,
    apply_tesseract_variables, flatten_hocr_elements_to_text, recognize_until_stop,
};
use crate::extractors::pdf::ocr::symbol_noise_lines::{is_symbol_noise_line, page_is_dominated_by_noise_lines};
use crate::ocr::hocr_parser::{
    HocrLineSummary, PositionedWord, WordReading, hocr_line_summaries, parse_hocr_merge_lines,
};
use crate::types::extraction::BoundingBox;
use crate::types::internal::{
    ElementKind, InternalDocument, InternalElement, OCR_FIRST_READ_BLOCK_ATTRIBUTE, OCR_HEADING_TEXT_ATTRIBUTE,
};
use std::collections::{HashMap, HashSet};
use xberg_tesseract::TessPageSegMode;

/// A first read whose quality score is under this is read again. ~keep
const RETRY_BELOW_QUALITY: f64 = 0.7;
/// A first read with fewer words of letters than this is read again whatever its score. ~keep
const MIN_FIRST_READ_WORDS: usize = 20;
/// Tesseract's sparse-text page segmentation, the mode of the first read.
const SPARSE_SEGMENTATION_PSM: u8 = 11;
/// Tesseract's automatic page segmentation.
const AUTOMATIC_SEGMENTATION_PSM: u8 = 3;
/// Two lines are aligned when the shared area is at least this share of the smaller line. ~keep
const MIN_ALIGNED_SHARE: f64 = 0.5;
/// A first-read line taller than this multiple of the median first-read line is a display line: a
/// heading or a title, whose words the second read does not change. ~keep
const DISPLAY_LINE_HEIGHT_RATIO: f64 = 1.5;
/// A line of at least this many characters that is more than twice as tall as it is wide runs down the
/// page. A shorter line can be that tall and run across the page: one or two narrow letters. ~keep
const DOWN_THE_PAGE_MIN_CHARACTERS: usize = 3;

/// What a second read needs from the page being read.
pub(super) struct Source<'a> {
    pub(super) api: &'a TesseractAPI,
    pub(super) config: &'a TesseractConfig,
    pub(super) models: &'a ModelContext,
    pub(super) pool: &'a RetryApiPools,
    pub(super) source_dpi: i32,
    pub(super) dictionary_filter: &'a DictionaryLineFilter<'a>,
}

/// Whether the page may be read a second time: the PDF route marked it as a scan in the implicit
/// mode, and the first read ran in sparse-text mode.
pub(super) fn applies(config: &TesseractConfig) -> bool {
    config.automatic_segmentation_retry
        && config.psm == SPARSE_SEGMENTATION_PSM
        && matches!(config.output_format.as_str(), "text" | "markdown")
}

/// What a later stage needs to merge the two reads again once the tables of the page are known.
#[derive(Debug)]
pub(super) struct MergeInputs {
    first_hocr: String,
    second_hocr: String,
    first_text: String,
    page_offset: u32,
    markdown: bool,
    /// The dictionary line filter dropped a line of the first read. ~keep
    pub(super) first_filtered: bool,
    down_the_page: DownThePage,
}

impl MergeInputs {
    fn reads(&self) -> Reads<'_> {
        Reads {
            first_hocr: &self.first_hocr,
            second_hocr: &self.second_hocr,
            first_text: &self.first_text,
            page_offset: self.page_offset,
            down_the_page: self.down_the_page,
        }
    }
}

/// The two reads of one page, as the merge takes them.
#[derive(Clone, Copy)]
struct Reads<'a> {
    first_hocr: &'a str,
    second_hocr: &'a str,
    first_text: &'a str,
    page_offset: u32,
    down_the_page: DownThePage,
}

/// What the merge does with a line that the second read reads down the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownThePage {
    /// The orientation recovery of the PDF route reads the page after this read, and it reads a page only
    /// while the page keeps its first read. The line takes no place in the merge, so a page stored
    /// sideways keeps its first read and the recovery reads it whole. ~keep
    LeftToRecovery,
    /// No orientation recovery follows this read. The line joins the merge at the confidence gate. ~keep
    AtTheGate,
}

impl DownThePage {
    fn of(config: &TesseractConfig) -> Self {
        if config.orientation_recovery_follows {
            Self::LeftToRecovery
        } else {
            Self::AtTheGate
        }
    }
}

/// Merges the second read into `output` when the first read is poor and the second read gives a
/// better reading of at least one place. Any failure keeps the first read whole.
pub(super) fn apply(source: &Source<'_>, output: &mut Output, mean_text_conf: i32) {
    if !first_read_is_poor(&output.raw_content, mean_text_conf) {
        return;
    }
    let markdown = source.config.output_format == "markdown";
    let first_filtered = output.dictionary_filtered_line_count > 0;
    match read_and_merge(source, &output.raw_content, markdown, first_filtered) {
        Ok(Some((merged, inputs))) => take_merged(output, merged, inputs),
        Ok(None) => {}
        Err(error) => {
            tracing::debug!(%error, "second read of a whole-page scan failed; the first is kept");
        }
    }
}

/// Puts the merged read in `output`. The word confidence statistics stay: they are the first read's, the
/// ones the page reports when it keeps its first read. ~keep
fn take_merged(output: &mut Output, merged: Merged, inputs: MergeInputs) {
    output.raw_content = merged.text;
    if inputs.markdown {
        output.hocr_document = Some(merged.document);
    }
    output.merge_inputs = Some(inputs);
    // The merged page has no single hOCR read: the steps that need one do not run for it. ~keep
    output.hocr_for_tables = None;
    output.dictionary_filtered_line_count = 0;
    output.dictionary_kept_numeral_line_count = 0;
    output.retained_hocr_read = None;
    #[cfg(feature = "pdf")]
    let _ = output.dehyphenation_words.take();
}

/// Whether the first read scores under the bar, or holds so few words that the score has nothing
/// to judge.
fn first_read_is_poor(text: &str, mean_text_conf: i32) -> bool {
    let words = text.split_whitespace().count() as u64;
    let confidence = (mean_text_conf >= 0).then(|| (f64::from(mean_text_conf) / 100.0, words));
    let cap = crate::text::quality_processor::confidence_cap(confidence);
    let quality = crate::text::quality_processor::capped_quality_score(text, None, cap);
    quality < RETRY_BELOW_QUALITY || alphabetic_words(text) < MIN_FIRST_READ_WORDS
}

fn engine_error(step: &str, error: impl std::fmt::Display) -> OcrError {
    OcrError::ProcessingFailed(format!("segmentation retry: {step}: {error}"))
}

fn read_and_merge(
    source: &Source<'_>,
    first_text: &str,
    markdown: bool,
    first_filtered: bool,
) -> Result<Option<(Merged, MergeInputs)>, OcrError> {
    if crate::core::extractor::cacheability::ocr_stop_requested() {
        return Ok(None);
    }
    let first_hocr = source
        .api
        .get_hocr_text(0)
        .map_err(|error| engine_error("first hOCR", error))?;
    let image = source
        .api
        .thresholded_image()
        .map_err(|error| engine_error("thresholded image", error))?;
    let languages: Vec<String> = source.config.language.split('+').map(str::to_owned).collect();
    let models = ModelSet::snapshot(source.models.directory.clone(), &languages, false)?;
    let second_hocr = source
        .pool
        .with_engine(RetryStage::Quantity, &models, source.config.oem, |retry| {
            retry
                .set_page_seg_mode(TessPageSegMode::from_int(i32::from(AUTOMATIC_SEGMENTATION_PSM)))
                .map_err(|error| engine_error("mode", error))?;
            apply_tesseract_variables(retry, source.config)?;
            retry
                .set_image_2(image.as_ptr())
                .map_err(|error| engine_error("image", error))?;
            retry
                .set_source_resolution(source.source_dpi)
                .map_err(|error| engine_error("resolution", error))?;
            recognize_until_stop(retry).map_err(|error| engine_error("recognize", error))?;
            if crate::core::extractor::cacheability::ocr_stop_requested() {
                return Ok(None);
            }
            retry
                .get_hocr_text(0)
                .map(Some)
                .map_err(|error| engine_error("second hOCR", error))
        })?;
    let Some(second_hocr) = second_hocr else {
        return Ok(None);
    };
    let inputs = MergeInputs {
        first_hocr,
        second_hocr,
        first_text: first_text.to_owned(),
        page_offset: source.config.page_number,
        markdown,
        first_filtered,
        down_the_page: DownThePage::of(source.config),
    };
    let filter = markdown.then_some(source.dictionary_filter);
    Ok(merge_reads(&inputs.reads(), filter).map(|merged| (merged, inputs)))
}

/// The merged document again, with the rows of the table claimed out of the lines of both reads and
/// the words of the rejected table regions exempt from the dictionary line filter.
pub(super) fn rebuild_with_table(
    inputs: &MergeInputs,
    filter: &DictionaryLineFilter<'_>,
    table: Option<(&BoundingBox, &[Vec<String>])>,
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<(String, InternalDocument)> {
    let filter = inputs.markdown.then_some(filter);
    merge_reads_claiming(&inputs.reads(), filter, table, protected).map(|merged| (merged.text, merged.document))
}

/// The merged read: the text of the merged document and the document itself.
#[derive(Debug)]
struct Merged {
    text: String,
    document: InternalDocument,
}

/// One line of a read: its box, its text and the confidence of its words.
#[derive(Debug, Clone)]
struct Line {
    key: [u32; 4],
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    text: String,
    confidence: f64,
    words: Vec<WordReading>,
}

impl From<&HocrLineSummary> for Line {
    fn from(line: &HocrLineSummary) -> Self {
        Self {
            key: line.bbox,
            left: f64::from(line.bbox[0]),
            top: f64::from(line.bbox[1]),
            right: f64::from(line.bbox[2]),
            bottom: f64::from(line.bbox[3]),
            text: line.text.clone(),
            confidence: line.confidence,
            words: line.words.clone(),
        }
    }
}

impl Line {
    fn area(&self) -> f64 {
        ((self.right - self.left) * (self.bottom - self.top)).max(1.0)
    }

    /// Whether the two lines cover the same place on the page.
    fn aligned_with(&self, other: &Line) -> bool {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        width > 0.0 && height > 0.0 && width * height >= MIN_ALIGNED_SHARE * self.area().min(other.area())
    }

    /// Whether the line is much taller than the median line of its read.
    fn is_display_line(&self, read: &[Line]) -> bool {
        let mut heights: Vec<f64> = read.iter().map(|line| line.bottom - line.top).collect();
        heights.sort_by(f64::total_cmp);
        let median = heights.get(heights.len() / 2).copied().unwrap_or(0.0);
        self.bottom - self.top > DISPLAY_LINE_HEIGHT_RATIO * median
    }

    /// Whether the line runs down the page: Tesseract turned its text a quarter on its own. The first read
    /// of a page in the horizontal mode reads no such line, so no line of the first read says whether the
    /// turned text is the text of the page. [`DownThePage`] says what the merge does with the line. ~keep
    fn runs_down_the_page(&self) -> bool {
        self.text.chars().filter(|c| !c.is_whitespace()).count() >= DOWN_THE_PAGE_MIN_CHARACTERS
            && self.bottom - self.top > 2.0 * (self.right - self.left)
    }

    /// What the line is worth as a reading: its words that are letters, weighted by confidence.
    fn worth(&self) -> f64 {
        alphabetic_words(&self.text) as f64 * self.confidence
    }
}

/// Words of two or more characters that are letters only.
fn alphabetic_words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().nth(1).is_some() && word.chars().all(char::is_alphabetic))
        .count()
}

/// A set of lines of the two reads that cover one place.
#[derive(Default)]
struct Place {
    first: Vec<usize>,
    second: Vec<usize>,
}

/// The places of a page: lines of the two reads joined when they are aligned, directly or through
/// a third line. A place holds the lines of one read when the other read has nothing there.
fn places(first: &[Line], second: &[Line]) -> Vec<Place> {
    let total = first.len() + second.len();
    let mut parent: Vec<usize> = (0..total).collect();
    fn root(parent: &mut [usize], mut node: usize) -> usize {
        while parent[node] != node {
            parent[node] = parent[parent[node]];
            node = parent[node];
        }
        node
    }
    for (i, a) in first.iter().enumerate() {
        for (j, b) in second.iter().enumerate() {
            if a.aligned_with(b) {
                let (ra, rb) = (root(&mut parent, i), root(&mut parent, first.len() + j));
                parent[ra] = rb;
            }
        }
    }
    let mut by_root: std::collections::BTreeMap<usize, Place> = std::collections::BTreeMap::new();
    for node in 0..total {
        let place = by_root.entry(root(&mut parent, node)).or_default();
        if node < first.len() {
            place.first.push(node);
        } else {
            place.second.push(node - first.len());
        }
    }
    by_root.into_values().collect()
}

/// Which read gives the lines of a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    First,
    Second,
}

/// The confidence a second-read line needs when no line of the first read says what the place holds: the
/// product's gate for the mean confidence of an OCR read, on the scale of a hOCR line. ~keep
fn confidence_gate() -> f64 {
    crate::core::config::OcrQualityThresholds::default().min_ocr_mean_confidence
}

/// The better reading of a place: the second only when it holds every word the first holds there,
/// is worth more and has no more symbol-noise lines, so the merge never drops a word of the first
/// read and a tie keeps the first. A place that only the second read holds is read by the second when
/// its lines read at `gate`. Under the gate the place keeps the first read, which holds nothing there.
fn better_reading(place: &Place, first: &[Line], second: &[Line], gate: f64) -> Reading {
    let worth = |lines: &[Line], ids: &[usize]| ids.iter().map(|&id| lines[id].worth()).sum::<f64>();
    let text = |lines: &[Line], ids: &[usize]| {
        ids.iter()
            .map(|&id| lines[id].text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let noise = |lines: &[Line], ids: &[usize]| ids.iter().filter(|&&id| is_symbol_noise_line(&lines[id].text)).count();
    if place.first.is_empty() {
        if place.second.iter().all(|&id| second[id].confidence >= gate) {
            Reading::Second
        } else {
            Reading::First
        }
    } else if place.second.is_empty()
        || worth(second, &place.second) <= worth(first, &place.first)
        || !text_holds_every_word(&text(second, &place.second), &text(first, &place.first))
        || noise(second, &place.second) > noise(first, &place.first)
    {
        Reading::First
    } else {
        Reading::Second
    }
}

/// Whether `text` holds every word of `other`, as many times as `other` holds it.
fn text_holds_every_word(text: &str, other: &str) -> bool {
    let held = word_counts(text);
    word_counts(other)
        .iter()
        .all(|(word, count)| held.get(word).is_some_and(|held| held >= count))
}

/// The words of `text` and how often each occurs, in lower case: a run of two or more letters or digits,
/// and a run of one digit. A number of one digit is a word of the page, such as a list number.
fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        if word.chars().nth(1).is_some() || word.chars().any(char::is_numeric) {
            *counts.entry(word.to_lowercase()).or_default() += 1;
        }
    }
    counts
}

/// Whether two readings are the same word of the page: the same letters and boxes that overlap by half.
fn words_coincide(a: &WordReading, b: &WordReading) -> bool {
    let overlap = |lo: fn(&[u32; 4]) -> (u32, u32)| {
        let ((a0, a1), (b0, b1)) = (lo(&a.bbox), lo(&b.bbox));
        f64::from(a1.min(b1).saturating_sub(a0.max(b0)))
    };
    let (width, height) = (overlap(|r| (r[0], r[2])), overlap(|r| (r[1], r[3])));
    let area =
        |w: &WordReading| f64::from(w.bbox[2].saturating_sub(w.bbox[0]) * w.bbox[3].saturating_sub(w.bbox[1])).max(1.0);
    a.text.eq_ignore_ascii_case(&b.text) && width * height >= MIN_ALIGNED_SHARE * area(a).min(area(b))
}

/// The words of the second read of a place go into the first-read lines of the place. A word goes to
/// the line that holds the same word, else to the line that holds its middle, else to the line beside it
/// with the nearest middle height. A line that gets words reads as the second read reads it: the place
/// is the second read's only when the second read holds every word of the first. A line that gets no
/// word, a display line, and a line whose new words read as symbol noise where the first read's words
/// did not, keep the first read's words.
fn reflow_place(
    place: &Place,
    first: &[Line],
    second: &[Line],
    replacements: &mut HashMap<[u32; 4], Vec<WordReading>>,
) {
    let mut assigned: Vec<Vec<WordReading>> = vec![Vec::new(); place.first.len()];
    for &second_id in &place.second {
        for word in &second[second_id].words {
            let x = f64::from(word.bbox[0] + word.bbox[2]) / 2.0;
            let y = f64::from(word.bbox[1] + word.bbox[3]) / 2.0;
            let same_word = place
                .first
                .iter()
                .position(|&id| first[id].words.iter().any(|known| words_coincide(known, word)));
            let holding = place.first.iter().position(|&id| {
                let line = &first[id];
                x >= line.left && x <= line.right && y >= line.top && y <= line.bottom
            });
            let nearest = || {
                place
                    .first
                    .iter()
                    .enumerate()
                    .filter(|(_, id)| {
                        // A word beside the line, not one far off in another column at the same height. ~keep
                        let line = &first[**id];
                        let beside = (line.left - f64::from(word.bbox[2]))
                            .max(f64::from(word.bbox[0]) - line.right)
                            .max(0.0);
                        beside <= line.bottom - line.top
                    })
                    .min_by(|a, b| {
                        let gap = |id: usize| ((first[id].top + first[id].bottom) / 2.0 - y).abs();
                        gap(*a.1).total_cmp(&gap(*b.1))
                    })
                    .map(|(slot, _)| slot)
            };
            if let Some(slot) = same_word.or(holding).or_else(nearest) {
                assigned[slot].push(word.clone());
            }
        }
    }
    for (slot, &id) in place.first.iter().enumerate() {
        let mut words = std::mem::take(&mut assigned[slot]);
        if words.is_empty() {
            replacements.insert(first[id].key, first[id].words.clone());
            continue;
        }
        words.sort_by_key(|word| word.bbox[0]);
        let rendered = words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if first[id].is_display_line(first)
            || (is_symbol_noise_line(&rendered) && !is_symbol_noise_line(&first[id].text))
        {
            replacements.insert(first[id].key, first[id].words.clone());
        } else {
            replacements.insert(first[id].key, words);
        }
    }
}

/// Merges the two hOCR reads of one page place by place, or `None` when the first read stays: no
/// place is better read by the second, the merged text lacks a word of the first read's text, or
/// the merge tips a page that the first read keeps into symbol-noise dominance. The page decision
/// is the one the later noise prune asks, so a page the prune would then empty keeps its first read.
fn merge_reads(reads: &Reads<'_>, filter: Option<&DictionaryLineFilter<'_>>) -> Option<Merged> {
    let merged = merge_reads_claiming(reads, filter, None, None)?;
    let tips_page = !page_is_dominated_by_noise_lines(reads.first_text.lines())
        && page_is_dominated_by_noise_lines(merged.text.lines());
    (!tips_page).then_some(merged)
}

/// Records on each element of the merged first read what the first read alone made of it. The
/// elements pair by place: both parses keep the same lines, because the words of a reflowed line are
/// replaced after every policy that keeps or drops a line. The box of the block
/// stays the box of the first read, which the second read's words move. Where the second read
/// reworded the text, the first read's text goes with it, so the heading map counts the font mass of
/// the first read and the second read adds body text only.
fn record_first_read(merged: &mut [InternalElement], first_read: &[InternalElement]) {
    if merged.len() != first_read.len() {
        return;
    }
    for (element, first) in merged.iter_mut().zip(first_read) {
        let attributes = element.attributes.get_or_insert_with(Default::default);
        if let Some(bbox) = &first.bbox {
            attributes.insert(
                OCR_FIRST_READ_BLOCK_ATTRIBUTE.to_owned(),
                format!("{} {} {} {}", bbox.x0, bbox.y0, bbox.x1, bbox.y1),
            );
        }
        if element.text != first.text {
            attributes.insert(OCR_HEADING_TEXT_ATTRIBUTE.to_owned(), first.text.clone());
        }
    }
}

fn merge_reads_claiming(
    reads: &Reads<'_>,
    filter: Option<&DictionaryLineFilter<'_>>,
    table: Option<(&BoundingBox, &[Vec<String>])>,
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<Merged> {
    let Reads {
        first_hocr,
        second_hocr,
        first_text,
        page_offset,
        down_the_page,
    } = *reads;
    let gate = confidence_gate();
    let joins = |line: &Line| {
        !line.runs_down_the_page() || (down_the_page == DownThePage::AtTheGate && line.confidence >= gate)
    };
    let first: Vec<Line> = hocr_line_summaries(first_hocr, filter, protected)
        .iter()
        .map(Line::from)
        .collect();
    let second: Vec<Line> = hocr_line_summaries(second_hocr, filter, protected)
        .iter()
        .map(Line::from)
        .filter(joins)
        .collect();
    let (mut keep_first, mut keep_second) = (HashSet::new(), HashSet::new());
    let mut replacements: HashMap<[u32; 4], Vec<WordReading>> = HashMap::new();
    let mut from_second = 0usize;
    for place in places(&first, &second) {
        match better_reading(&place, &first, &second, gate) {
            Reading::First => keep_first.extend(place.first.iter().map(|&id| first[id].key)),
            Reading::Second if place.first.is_empty() => {
                from_second += 1;
                keep_second.extend(place.second.iter().map(|&id| second[id].key));
            }
            Reading::Second => {
                from_second += 1;
                reflow_place(&place, &first, &second, &mut replacements);
                keep_first.extend(
                    place
                        .first
                        .iter()
                        .map(|&id| first[id].key)
                        .filter(|key| replacements.contains_key(key)),
                );
            }
        }
    }
    if from_second == 0 {
        return None;
    }
    let mut first_document = parse_hocr_merge_lines(
        first_hocr,
        filter,
        page_offset,
        &keep_first,
        Some(&replacements),
        table,
        protected,
    )
    .document;
    let second_document =
        parse_hocr_merge_lines(second_hocr, filter, page_offset, &keep_second, None, table, protected).document;
    let unworded =
        parse_hocr_merge_lines(first_hocr, filter, page_offset, &keep_first, None, table, protected).document;
    record_first_read(&mut first_document.elements, &unworded.elements);

    // The paragraphs of the first read keep their order. A paragraph of the second read goes before
    // the first paragraph of the first read that lies below it. ~keep
    let first_tops: Vec<f64> = first_document
        .elements
        .iter()
        .map(|element| element.bbox.as_ref().map_or(f64::MAX, |bbox| bbox.y0))
        .collect();
    let mut placed: Vec<(f64, InternalElement)> = Vec::new();
    for mut element in second_document.elements {
        // Both reads number their blocks from the same ids; the prefix keeps the page assembly from
        // reading a block of one as a block of the other. ~keep
        if let Some(id) = element
            .attributes
            .as_mut()
            .and_then(|attrs| attrs.get_mut("hocr_block_id"))
        {
            *id = format!("r2_{id}");
        }
        element
            .attributes
            .get_or_insert_with(Default::default)
            .insert(OCR_HEADING_TEXT_ATTRIBUTE.to_owned(), String::new());
        let top = element.bbox.as_ref().map_or(f64::MAX, |bbox| bbox.y0);
        let order = first_tops
            .iter()
            .position(|first_top| *first_top > top)
            .map_or(f64::MAX, |position| position as f64 - 0.5);
        placed.push((order, element));
    }
    placed.extend(
        first_document
            .elements
            .into_iter()
            .enumerate()
            .map(|(index, element)| (index as f64, element)),
    );
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut document = InternalDocument::new("ocr");
    document.mime_type = "application/x-hocr".to_string();
    for (index, (_, element)) in placed.into_iter().enumerate() {
        if matches!(element.kind, ElementKind::PageBreak) {
            continue;
        }
        document.push_element(element.with_index(index as u32));
    }
    let text = flatten_hocr_elements_to_text(&document.elements);
    // A word of the first read that no kept line holds stays with the first read. ~keep
    (table.is_some() || text_holds_every_word(&text, first_text)).then_some(Merged { text, document })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads<'a>(first_hocr: &'a str, second_hocr: &'a str, first_text: &'a str, page_offset: u32) -> Reads<'a> {
        Reads {
            first_hocr,
            second_hocr,
            first_text,
            page_offset,
            down_the_page: DownThePage::AtTheGate,
        }
    }

    /// The merge of two reads that no orientation recovery follows.
    fn merge_reads(
        first_hocr: &str,
        second_hocr: &str,
        filter: Option<&DictionaryLineFilter<'_>>,
        page_offset: u32,
        first_text: &str,
    ) -> Option<Merged> {
        super::merge_reads(&reads(first_hocr, second_hocr, first_text, page_offset), filter)
    }

    fn word(id: u32, bbox: [u32; 4], conf: u32, text: &str) -> String {
        format!(
            "<span class='ocrx_word' id='word_{id}' title='bbox {} {} {} {}; x_wconf {conf}'>{text}</span> ",
            bbox[0], bbox[1], bbox[2], bbox[3]
        )
    }

    /// One paragraph per line: `(box of the line, confidence, words)`.
    fn hocr(lines: &[([u32; 4], u32, &str)]) -> String {
        let mut out = String::from("<div class='ocr_page' id='page_1' title='bbox 0 0 1000 1000; ppageno 0'>");
        for (n, (bbox, conf, text)) in lines.iter().enumerate() {
            let n = n as u32;
            out.push_str(&format!(
                "<div class='ocr_carea' id='block_{n}' title='bbox {} {} {} {}'>\
                 <p class='ocr_par' id='par_{n}' lang='eng' title='bbox {} {} {} {}'>\
                 <span class='ocr_line' id='line_{n}' title='bbox {} {} {} {}; baseline 0 0'>",
                bbox[0],
                bbox[1],
                bbox[2],
                bbox[3],
                bbox[0],
                bbox[1],
                bbox[2],
                bbox[3],
                bbox[0],
                bbox[1],
                bbox[2],
                bbox[3]
            ));
            let words: Vec<&str> = text.split(' ').collect();
            let step = (bbox[2] - bbox[0]) / words.len() as u32;
            for (i, w) in words.iter().enumerate() {
                let left = bbox[0] + step * i as u32;
                out.push_str(&word(
                    n * 100 + i as u32,
                    [left, bbox[1], left + step - 2, bbox[3]],
                    *conf,
                    w,
                ));
            }
            out.push_str("</span></p></div>");
        }
        out.push_str("</div>");
        out
    }

    /// The text of a read, one paragraph per line as the processor flattens it.
    fn text_of(lines: &[([u32; 4], u32, &str)]) -> String {
        lines.iter().map(|(_, _, text)| *text).collect::<Vec<_>>().join("\n\n")
    }

    #[test]
    fn keeping_lines_parses_only_the_kept_lines() {
        let read = hocr(&[
            ([10, 10, 210, 40], 90, "alpha bravo"),
            ([10, 100, 210, 130], 90, "charlie delta"),
        ]);
        let lines = hocr_line_summaries(&read, None, None);
        let kept: HashSet<[u32; 4]> = [lines[1].bbox].into_iter().collect();
        let parsed = parse_hocr_merge_lines(&read, None, 0, &kept, None, None, None);
        let text = flatten_hocr_elements_to_text(&parsed.document.elements);
        assert_eq!(text, "charlie delta");
        assert_eq!(lines.len(), 2, "the summaries list every line of the read");
        assert_eq!(lines[0].text, "alpha bravo");
    }

    #[test]
    fn a_second_read_that_holds_more_takes_its_place_and_a_first_only_line_stays_in_order() {
        let first = hocr(&[
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 300, 210, 330], 80, "lonely line here"),
        ]);
        let second = hocr(&[
            ([12, 12, 312, 42], 90, "alpha bravo charlie"),
            ([12, 500, 312, 530], 90, "last paragraph here"),
        ]);
        let first_text = "alpha bravo\n\nlonely line here";
        let merged = merge_reads(&first, &second, None, 0, first_text).expect("the second read wins a place");
        assert_eq!(
            merged.text, "alpha bravo charlie\n\nlonely line here\n\nlast paragraph here",
            "the first-only line sits before the second-read paragraph below it"
        );
        assert_eq!(merged.document.elements.len(), 3);
    }

    #[test]
    fn the_heading_map_counts_the_first_reads_text_of_a_reworded_line_and_nothing_of_a_second_only_line() {
        let first = hocr(&[
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 300, 210, 330], 80, "lonely line here"),
        ]);
        let second = hocr(&[
            ([12, 12, 312, 42], 90, "alpha bravo charlie"),
            ([12, 500, 312, 530], 90, "last paragraph here"),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo\n\nlonely line here").expect("merges");
        let counted: Vec<(&str, Option<&str>)> = merged
            .document
            .elements
            .iter()
            .map(|element| {
                let recorded = element
                    .attributes
                    .as_ref()
                    .and_then(|attributes| attributes.get(OCR_HEADING_TEXT_ATTRIBUTE))
                    .map(String::as_str);
                (element.text.as_str(), recorded)
            })
            .collect();
        assert_eq!(
            counted,
            [
                ("alpha bravo charlie", Some("alpha bravo")),
                ("lonely line here", None),
                ("last paragraph here", Some("")),
            ]
        );
    }

    #[test]
    fn a_second_read_that_lacks_a_first_word_leaves_the_first_read_whole() {
        let first = hocr(&[([10, 10, 210, 40], 40, "alpha bravo charlie")]);
        let second = hocr(&[([12, 12, 212, 42], 95, "alpha bravo")]);
        assert!(merge_reads(&first, &second, None, 0, "alpha bravo charlie").is_none());
    }

    #[test]
    fn a_place_where_the_second_read_has_more_noise_lines_keeps_the_first_read() {
        let first = hocr(&[
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 100, 210, 130], 40, "charlie delta"),
        ]);
        let second = hocr(&[([12, 12, 312, 160], 90, "alpha bravo # $ % ^ & charlie delta")]);
        assert!(
            merge_reads(&first, &second, None, 0, "alpha bravo\n\ncharlie delta").is_none(),
            "no place is better read by the second"
        );
    }

    #[test]
    fn a_merge_that_tips_the_page_into_noise_dominance_keeps_the_first_read() {
        let first_lines = [
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 100, 210, 130], 40, "charlie delta"),
            ([10, 200, 210, 230], 40, "echo foxtrot"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([12, 12, 312, 42], 90, "alpha bravo golf"),
            ([12, 102, 312, 132], 90, "charlie delta hotel"),
            ([12, 202, 312, 232], 90, "echo foxtrot india"),
            ([12, 400, 312, 430], 90, "~ ^ | ` ~"),
            ([12, 500, 312, 530], 90, "| ~ ^ ` |"),
            ([12, 600, 312, 630], 90, "` | ~ ^ |"),
            ([12, 700, 312, 730], 90, "^ ` | ~ ^"),
            ([12, 800, 312, 830], 90, "~ | ` ^ ~"),
        ]);
        let first_text = text_of(&first_lines);
        assert!(
            !page_is_dominated_by_noise_lines(first_text.lines()),
            "the first read is clean"
        );
        let merged = merge_reads_claiming(&reads(&first, &second, &first_text, 0), None, None, None)
            .expect("the claiming merge has no page decision");
        assert!(
            page_is_dominated_by_noise_lines(merged.text.lines()),
            "the spliced page is dominated by noise lines: {:?}",
            merged.text
        );
        assert!(merge_reads(&first, &second, None, 0, &first_text).is_none());
    }

    #[test]
    fn a_page_the_first_read_already_holds_as_noise_still_merges() {
        let first_lines = [
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 100, 210, 130], 40, "~ ^ | ` ~"),
            ([10, 200, 210, 230], 40, "| ~ ^ ` |"),
            ([10, 300, 210, 330], 40, "` | ~ ^ |"),
            ([10, 400, 210, 430], 40, "^ ` | ~ ^"),
            ([10, 500, 210, 530], 40, "~ | ` ^ ~"),
            ([10, 600, 210, 630], 40, "| ^ ~ ` |"),
            ([10, 700, 210, 730], 40, "` ~ | ^ `"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[([12, 12, 312, 42], 90, "alpha bravo charlie")]);
        let first_text = text_of(&first_lines);
        assert!(
            page_is_dominated_by_noise_lines(first_text.lines()),
            "the first read is dominated"
        );
        assert!(merge_reads(&first, &second, None, 0, &first_text).is_some());
    }

    #[test]
    fn a_reflowed_line_that_turns_into_noise_keeps_the_first_reads_words() {
        let first = hocr(&[([10, 10, 110, 40], 40, "ANTHEM")]);
        let second = hocr(&[([12, 12, 212, 42], 90, "ANTHEM : ~")]);
        let (first_lines, second_lines): (Vec<Line>, Vec<Line>) = (
            hocr_line_summaries(&first, None, None).iter().map(Line::from).collect(),
            hocr_line_summaries(&second, None, None)
                .iter()
                .map(Line::from)
                .collect(),
        );
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first_lines, &second_lines, &mut replacements);
        let words: Vec<&str> = replacements[&first_lines[0].key]
            .iter()
            .map(|w| w.text.as_str())
            .collect();
        assert_eq!(words, ["ANTHEM"], "the stray tokens of the second read stay out");
    }

    #[test]
    fn a_display_line_keeps_the_first_reads_words_and_a_body_line_takes_the_second_reads() {
        let first = hocr(&[
            ([10, 10, 110, 70], 90, "alpha"),
            ([10, 100, 210, 130], 90, "charlie delta"),
            ([10, 140, 210, 170], 90, "echo foxtrot"),
        ]);
        let second = hocr(&[
            ([12, 12, 212, 72], 90, "alpha bravo"),
            ([12, 102, 312, 132], 90, "charlie delta golf"),
            ([12, 142, 212, 172], 90, "echo foxtrot"),
        ]);
        let first_lines: Vec<Line> = hocr_line_summaries(&first, None, None).iter().map(Line::from).collect();
        let second_lines: Vec<Line> = hocr_line_summaries(&second, None, None)
            .iter()
            .map(Line::from)
            .collect();
        let mut replacements = HashMap::new();
        for slot in 0..2 {
            let place = Place {
                first: vec![slot],
                second: vec![slot],
            };
            reflow_place(&place, &first_lines, &second_lines, &mut replacements);
        }
        let words = |slot: usize| -> Vec<&str> {
            replacements[&first_lines[slot].key]
                .iter()
                .map(|w| w.text.as_str())
                .collect()
        };
        assert_eq!(words(0), ["alpha"], "the tall line keeps the first read");
        assert_eq!(
            words(1),
            ["charlie", "delta", "golf"],
            "a body line gains the second read's new word"
        );
    }

    #[test]
    fn a_reflowed_line_keeps_the_height_of_the_first_read() {
        let first = hocr(&[([10, 100, 110, 130], 90, "alpha")]);
        let key = hocr_line_summaries(&first, None, None)[0].bbox;
        let taller = |text: &str, left: u32| WordReading {
            bbox: [left, 80, left + 40, 170],
            text: text.to_owned(),
            confidence: 90.0,
        };
        let replacements: HashMap<[u32; 4], Vec<WordReading>> = [(key, vec![taller("alpha", 10), taller("bravo", 60)])]
            .into_iter()
            .collect();
        let kept: HashSet<[u32; 4]> = [key].into_iter().collect();
        let parsed = parse_hocr_merge_lines(&first, None, 0, &kept, Some(&replacements), None, None);
        let bbox = parsed.document.elements[0].bbox.as_ref().expect("the line has a box");
        assert_eq!(
            (bbox.y0, bbox.y1),
            (100.0, 130.0),
            "the words of the second read do not make the line taller"
        );
        let text = flatten_hocr_elements_to_text(&parsed.document.elements);
        assert!(
            text.contains("alpha bravo"),
            "the second read's words are in the line: {text}"
        );
    }

    fn line_of(bbox: [u32; 4], words: &[(&str, [u32; 4])]) -> Line {
        let words: Vec<WordReading> = words
            .iter()
            .map(|(text, bbox)| WordReading {
                bbox: *bbox,
                text: (*text).to_owned(),
                confidence: 90.0,
            })
            .collect();
        Line {
            key: bbox,
            left: f64::from(bbox[0]),
            top: f64::from(bbox[1]),
            right: f64::from(bbox[2]),
            bottom: f64::from(bbox[3]),
            text: words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "),
            confidence: 90.0,
            words,
        }
    }

    #[test]
    fn a_word_the_first_read_holds_stays_in_its_first_read_line() {
        // The first read has "alpha bravo" in the upper line and "charlie" in the lower line; the boxes
        // overlap in height. The second read boxes "bravo" taller, so its middle is only in the lower line.
        let first = vec![
            line_of(
                [10, 100, 210, 130],
                &[("alpha", [10, 100, 90, 130]), ("bravo", [100, 100, 200, 130])],
            ),
            line_of([10, 126, 210, 156], &[("charlie", [10, 126, 90, 156])]),
        ];
        let second = vec![line_of(
            [10, 100, 210, 160],
            &[
                ("alpha", [10, 100, 90, 130]),
                ("bravo", [100, 101, 200, 161]),
                ("charlie", [10, 128, 90, 158]),
            ],
        )];
        let place = Place {
            first: vec![0, 1],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first, &second, &mut replacements);
        let words =
            |slot: usize| -> Vec<&str> { replacements[&first[slot].key].iter().map(|w| w.text.as_str()).collect() };
        assert_eq!(
            words(0),
            ["alpha", "bravo"],
            "a word keeps the line that the first read put it in"
        );
        assert_eq!(words(1), ["charlie"]);
    }

    #[test]
    fn a_word_far_from_every_first_read_line_is_not_joined_to_a_line_by_height_alone() {
        // "delta" lies in another column at the height of the heading line; no first-read line holds it.
        let first = vec![line_of(
            [10, 100, 210, 130],
            &[("capital", [10, 100, 100, 130]), ("program", [110, 100, 210, 130])],
        )];
        let second = vec![line_of(
            [10, 100, 710, 130],
            &[
                ("capital", [10, 100, 100, 130]),
                ("program", [110, 100, 210, 130]),
                ("delta", [600, 100, 700, 130]),
            ],
        )];
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first, &second, &mut replacements);
        let words: Vec<&str> = replacements[&first[0].key].iter().map(|w| w.text.as_str()).collect();
        assert_eq!(
            words,
            ["capital", "program"],
            "a word outside the line does not join it"
        );
    }

    #[test]
    fn second_read_lines_that_run_down_the_page_under_the_confidence_gate_take_no_place() {
        // Two reads of test_documents/pdf/ocr_test_rotated_90.pdf on a build host, one markup character
        // left out: the sparse read holds two stray lines, and the automatic read turns the sideways text
        // a quarter on its own and reads three lines that run down the page.
        let first_lines = [([437, 1974, 610, 2025], 0, "Zz!"), ([436, 2036, 610, 2093], 88, "O O")];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([549, 1853, 626, 2172], 33, "ese oed"),
            (
                [436, 384, 514, 2178],
                33,
                "peule}Uuoo jjes Asee ue Ul UMOpyJe|,) PUB NOS",
            ),
            (
                [325, 383, 402, 2172],
                25,
                "0] UOISJOAUOD JUBSLUNDOP 4qqd s98]pung sulj90q",
            ),
        ]);
        assert!(
            merge_reads(&first, &second, None, 0, &text_of(&first_lines)).is_none(),
            "the first read stays whole for the orientation recovery"
        );
    }

    /// The automatic read of test_documents/pdf/ocr_test_rotated_270.pdf on a build host. The sparse read
    /// holds no line.
    fn automatic_read_of_the_page_turned_to_the_left() -> String {
        hocr(&[
            (
                [3106, 308, 3183, 2097],
                94,
                "Docling bundles PDF document conversion to",
            ),
            (
                [2994, 302, 3072, 2096],
                95,
                "JSON and Markdown in an easy self contained",
            ),
            ([2882, 307, 2959, 627], 95, "package"),
        ])
    }

    #[test]
    fn second_read_lines_that_run_down_the_page_join_at_the_confidence_gate() {
        let first = hocr(&[]);
        let second = automatic_read_of_the_page_turned_to_the_left();
        let merged = merge_reads(&first, &second, None, 0, "").expect("the three lines read at the gate");
        assert_eq!(merged.text.split_whitespace().count(), 15, "{}", merged.text);
    }

    #[test]
    fn second_read_lines_that_run_down_the_page_are_left_to_the_orientation_recovery_that_follows() {
        let first = hocr(&[]);
        let second = automatic_read_of_the_page_turned_to_the_left();
        let left_to_recovery = Reads {
            down_the_page: DownThePage::LeftToRecovery,
            ..reads(&first, &second, "", 0)
        };
        assert!(
            super::merge_reads(&left_to_recovery, None).is_none(),
            "the page keeps its first read, and the orientation recovery reads it whole"
        );
    }

    /// Lines of the two reads of page 1 of test_documents/pdf/12247534.pdf, rendered at 150 dpi and turned a
    /// quarter clockwise, on a build host. The sparse read holds marks; the automatic read holds the text
    /// of the page down the page. The orientation recovery reads this page whole when it keeps its first
    /// read, and not at all when the page takes the merge.
    #[test]
    fn a_page_stored_sideways_keeps_its_first_read_for_the_orientation_recovery_that_follows() {
        let first_text = "—e\n=\n=.\nsts DS";
        let first = hocr(&[
            ([1832, 321, 1865, 330], 30, "—e"),
            ([2700, 347, 2732, 352], 78, "="),
            ([2538, 385, 2570, 390], 79, "=."),
            ([1348, 412, 1446, 430], 9, "sts DS"),
        ]);
        let second = hocr(&[
            ([3001, 298, 3054, 482], 96, "photon"),
            ([2871, 311, 2907, 562], 43, "Cl passing"),
            (
                [2690, 297, 2733, 1330],
                95,
                "efficient, powerful and highly scalable search platform.",
            ),
            (
                [2462, 296, 2504, 1304],
                94,
                "ton.komoot.de. Please update your apps accordingly.",
            ),
            ([2305, 297, 2339, 553], 96, "Contribution"),
        ]);
        let at_the_gate = reads(&first, &second, first_text, 0);
        let merged = super::merge_reads(&at_the_gate, None).expect("with no recovery to follow, the lines join");
        assert!(merged.text.contains("photon"), "{}", merged.text);
        assert!(
            !merged.text.contains("passing"),
            "the line under the gate stays out: {}",
            merged.text
        );
        let left_to_recovery = Reads {
            down_the_page: DownThePage::LeftToRecovery,
            ..at_the_gate
        };
        assert!(super::merge_reads(&left_to_recovery, None).is_none());
    }

    #[test]
    fn the_orientation_recovery_follows_the_read_only_when_the_pdf_route_notes_it() {
        let noted = TesseractConfig {
            orientation_recovery_follows: true,
            ..Default::default()
        };
        assert_eq!(DownThePage::of(&noted), DownThePage::LeftToRecovery);
        assert_eq!(DownThePage::of(&TesseractConfig::default()), DownThePage::AtTheGate);
    }

    #[test]
    fn a_second_read_line_across_the_page_rewords_a_first_read_line_under_the_confidence_gate() {
        let first = hocr(&[([180, 200, 260, 230], 40, "alpha")]);
        let second = hocr(&[([180, 200, 330, 230], 60, "alpha bravo charlie")]);
        let merged = merge_reads(&first, &second, None, 0, "alpha").expect("a line across the page needs no gate");
        assert_eq!(merged.text, "alpha bravo charlie");
    }

    #[test]
    fn a_second_read_line_that_runs_down_the_page_rewords_a_first_read_line_only_at_the_confidence_gate() {
        // The tall line of the second read covers the short line of the first read and holds its word.
        let first_lines = [([180, 200, 260, 230], 40, "alpha")];
        let first = hocr(&first_lines);
        let second_at = |confidence| hocr(&[([180, 100, 240, 400], confidence, "alpha bravo charlie")]);
        assert!(
            merge_reads(&first, &second_at(74), None, 0, "alpha").is_none(),
            "under the gate the turned line takes no part in the merge"
        );
        let merged = merge_reads(&first, &second_at(75), None, 0, "alpha").expect("at the gate the line joins");
        assert_eq!(merged.text, "alpha bravo charlie");
    }

    #[test]
    fn a_line_of_two_characters_taller_than_wide_does_not_run_down_the_page() {
        let tall = [200, 100, 220, 160];
        assert!(!line_of(tall, &[("Il", tall)]).runs_down_the_page());
        assert!(line_of(tall, &[("Ill", tall)]).runs_down_the_page());
    }

    #[test]
    fn a_line_runs_down_the_page_when_it_is_more_than_twice_as_tall_as_wide() {
        let twice = [200, 100, 230, 160];
        assert!(!line_of(twice, &[("Ill", twice)]).runs_down_the_page(), "twice as tall");
        let more = [200, 100, 230, 161];
        assert!(line_of(more, &[("Ill", more)]).runs_down_the_page(), "more than twice");
    }

    #[test]
    fn a_line_only_the_second_read_holds_under_the_confidence_gate_takes_no_place() {
        // Two reads of test_documents/pdf/ocr_test_rotated_180.pdf on a build host, one markup character
        // left out: both reads hold the upside-down text as stray characters, and the automatic read
        // holds one line more than the sparse read.
        let first_lines = [
            ([1853, 2882, 2172, 2959], 32, "ese yoed"),
            (
                [383, 3106, 2172, 3183],
                32,
                "0] UOISJBAUOD JUBSLUNDOP 4qGd se}pung 8ulj90q",
            ),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([1853, 2882, 2172, 2959], 32, "ese yoed"),
            (
                [384, 2994, 2178, 3072],
                36,
                "peule}Uuoo jjes Asee ue Ul UMOpyJe|,) PUB NOS",
            ),
            (
                [383, 3106, 2172, 3183],
                27,
                "0] UOISJOAUOD JUBSLUNDOP 4qqd s98)]pung sulj90q",
            ),
        ]);
        assert!(
            merge_reads(&first, &second, None, 0, &text_of(&first_lines)).is_none(),
            "the page keeps its first read"
        );
    }

    #[test]
    fn a_line_only_the_second_read_holds_at_the_confidence_gate_takes_its_place() {
        let first = hocr(&[([400, 800, 600, 830], 70, "alpha")]);
        let second_at = |confidence| hocr(&[([100, 100, 400, 130], confidence, "bravo charlie")]);
        // The default of `min_ocr_mean_confidence` as a number: a change of the default shows here. ~keep
        let gate = 75;
        assert_eq!(confidence_gate(), 75.0);
        assert!(merge_reads(&first, &second_at(gate - 1), None, 0, "alpha").is_none());
        let merged = merge_reads(&first, &second_at(gate), None, 0, "alpha").expect("the line reads at the gate");
        assert_eq!(merged.text, "bravo charlie\n\nalpha");
    }

    #[test]
    fn a_merged_page_keeps_the_word_confidence_statistics_of_the_first_read() {
        let mut statistics = crate::ocr::hocr_parser::RetainedWordConfidenceStats::default();
        statistics.record(32.0);
        let mut output = Output::plain("first".to_owned(), "text/plain");
        output.retained_hocr_confidence_stats = Some(statistics);
        let merged = Merged {
            text: "first second".to_owned(),
            document: InternalDocument::new("ocr"),
        };
        let inputs = MergeInputs {
            first_hocr: String::new(),
            second_hocr: String::new(),
            first_text: "first".to_owned(),
            page_offset: 0,
            markdown: false,
            first_filtered: false,
            down_the_page: DownThePage::AtTheGate,
        };
        take_merged(&mut output, merged, inputs);
        assert_eq!(output.raw_content, "first second");
        assert!(output.hocr_document.is_none(), "a plain-text page takes no document");
        let kept = output
            .retained_hocr_confidence_stats
            .expect("the statistics of the first read stay");
        assert_eq!((kept.word_count(), kept.mean()), (1, Some(32)));
    }

    #[test]
    fn a_merged_markdown_page_takes_the_merged_document() {
        let mut output = Output::plain("first".to_owned(), "text/plain");
        let merged = Merged {
            text: "first second".to_owned(),
            document: InternalDocument::new("ocr"),
        };
        let inputs = MergeInputs {
            first_hocr: String::new(),
            second_hocr: String::new(),
            first_text: "first".to_owned(),
            page_offset: 0,
            markdown: true,
            first_filtered: false,
            down_the_page: DownThePage::AtTheGate,
        };
        take_merged(&mut output, merged, inputs);
        assert!(output.hocr_document.is_some());
    }

    #[test]
    fn a_second_read_that_lacks_a_number_of_one_digit_leaves_the_first_read_whole() {
        let first = hocr(&[([10, 100, 210, 130], 40, "(8) total")]);
        let second = hocr(&[([10, 100, 210, 130], 90, "(a1 total due")]);
        assert!(
            merge_reads(&first, &second, None, 0, "(8) total").is_none(),
            "the list number is a word of the first read"
        );
    }

    #[test]
    fn a_second_read_that_splits_the_words_elsewhere_leaves_the_place_to_the_first_read() {
        // The second read splits the line elsewhere: its middle word lies across the gap between two
        // first-read words and overlaps each by less than half.
        let first = vec![line_of(
            [10, 100, 210, 130],
            &[("charlie", [10, 100, 100, 130]), ("delta", [120, 100, 208, 130])],
        )];
        let second = vec![line_of(
            [10, 100, 210, 130],
            &[
                ("charl", [12, 100, 76, 130]),
                ("ie de", [80, 100, 140, 130]),
                ("lta", [144, 100, 208, 130]),
            ],
        )];
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        assert_eq!(
            better_reading(&place, &first, &second, confidence_gate()),
            Reading::First
        );
    }

    #[test]
    fn a_new_word_joins_its_line_beside_a_first_read_word_of_the_line_above() {
        // "golf" lies below "bravo" and overlaps it across, not in height: it is a new word of the lower line.
        let first = vec![
            line_of(
                [10, 100, 210, 130],
                &[("alpha", [10, 100, 100, 130]), ("bravo", [120, 100, 208, 130])],
            ),
            line_of([10, 140, 100, 170], &[("charlie", [10, 140, 100, 170])]),
        ];
        let second = vec![line_of(
            [10, 140, 200, 170],
            &[("charlie", [10, 140, 100, 170]), ("golf", [120, 140, 200, 170])],
        )];
        let place = Place {
            first: vec![0, 1],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first, &second, &mut replacements);
        let words: Vec<&str> = replacements[&first[1].key].iter().map(|w| w.text.as_str()).collect();
        assert_eq!(words, ["charlie", "golf"]);
    }

    #[test]
    fn a_reflowed_line_that_stays_text_takes_the_second_reads_words() {
        let first = hocr(&[([10, 10, 110, 40], 40, "alpha")]);
        let second = hocr(&[([12, 12, 212, 42], 90, "alpha bravo")]);
        let first_lines: Vec<Line> = hocr_line_summaries(&first, None, None).iter().map(Line::from).collect();
        let second_lines: Vec<Line> = hocr_line_summaries(&second, None, None)
            .iter()
            .map(Line::from)
            .collect();
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first_lines, &second_lines, &mut replacements);
        let words: Vec<&str> = replacements[&first_lines[0].key]
            .iter()
            .map(|w| w.text.as_str())
            .collect();
        assert_eq!(words, ["alpha", "bravo"]);
    }

    #[test]
    fn a_first_read_line_that_gets_no_second_read_word_keeps_its_own_words() {
        // A one-character line between two lines of a heading; the second read holds the two lines only.
        let first = vec![
            line_of(
                [10, 100, 210, 130],
                &[("Alpha", [10, 100, 100, 130]), ("Bravo", [110, 100, 210, 130])],
            ),
            line_of([300, 140, 310, 150], &[("9", [300, 140, 310, 150])]),
            line_of([10, 160, 210, 190], &[("Charlie", [10, 160, 120, 190])]),
        ];
        let second = vec![line_of(
            [10, 100, 210, 190],
            &[
                ("Alpha", [10, 100, 100, 130]),
                ("Bravo", [110, 100, 210, 130]),
                ("Charlie", [10, 160, 120, 190]),
            ],
        )];
        let place = Place {
            first: vec![0, 1, 2],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first, &second, &mut replacements);
        let words: Option<Vec<&str>> = replacements
            .get(&first[1].key)
            .map(|words| words.iter().map(|w| w.text.as_str()).collect());
        assert_eq!(words, Some(vec!["9"]), "the line stays with the first read's words");
    }
}
