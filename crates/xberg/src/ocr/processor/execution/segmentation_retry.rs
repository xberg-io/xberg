//! A second Tesseract read of a poor whole-page scan, merged with the first read inside the
//! processor (#3984).
//!
//! A whole-page scan is read in sparse-text mode first. That mode splits a dense, multi-column or
//! boxed layout into fragments, so a page whose first read is poor is read again in automatic
//! page segmentation, on a retry engine, from the thresholded image of the first engine. The two
//! hOCR reads are two readings of one page. In each place the better reading is the skeleton, and
//! every word of the other reading that does not sit on a skeleton word joins it. Where the two
//! reads give one box two words, one of them stays. The page assembly runs once on the merged
//! document.

use super::super::script_retry::ModelSet;
use super::primary_output::Output;
use super::{
    DictionaryLineFilter, ModelContext, OcrError, RetryApiPools, RetryStage, TesseractAPI, TesseractConfig,
    apply_tesseract_variables, flatten_hocr_elements_to_text, recognize_until_stop,
};
use crate::extractors::pdf::ocr::restored_row_budget::{Budget, holds, spend, word_counts as word_counts_of};
use crate::extractors::pdf::ocr::symbol_noise_lines::{is_symbol_noise_line, page_is_dominated_by_noise_lines};
use crate::ocr::hocr_parser::{
    HocrLineSummary, PositionedWord, WordReading, hocr_line_summaries, parse_hocr_merge_lines,
};
use crate::types::OcrElement;
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OCR_HEADING_TEXT_ATTRIBUTE};
use std::collections::{HashMap, HashSet};
use xberg_tesseract::TessPageSegMode;

#[path = "segmentation_retry/page_elements.rs"]
mod page_elements;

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
/// Two words with the same letters are one word read twice when the shared area is at least this share
/// of the smaller box. The two reads box one word up to half a word apart. ~keep
const MIN_SAME_WORD_SHARE: f64 = 0.25;
/// A first-read line taller than this multiple of the median first-read line is a display line: a
/// heading or a title, whose place keeps the lines of the first read. ~keep
const DISPLAY_LINE_HEIGHT_RATIO: f64 = 1.5;
/// A word joins a skeleton line only when the median word of the line is at most this many times as
/// tall as the word, so a tall fragment line never collects the words of several rows. ~keep
const MAX_LINE_TO_WORD_HEIGHT: f64 = 2.0;
/// A line gives the slope of the page only when its first and last word stand at least this many word
/// heights apart: over a shorter line the ascenders and descenders weigh more than the slope. ~keep
const MIN_SLOPE_LINE_LENGTH: f64 = 8.0;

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
    /// The words of each line of the merged page.
    pub(super) lines: Vec<Vec<WordReading>>,
    /// A word under this confidence gets no OCR element.
    min_confidence: f64,
}

impl MergeInputs {
    /// The elements of the merged page with these `lines`, from the elements that the page has so far.
    pub(super) fn page_elements(&self, held: Vec<OcrElement>, lines: &[Vec<WordReading>]) -> Vec<OcrElement> {
        page_elements::page_elements(held, lines, self.page_offset, self.min_confidence)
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
        Ok(Some((merged, inputs))) => {
            output.raw_content = merged.text;
            if markdown {
                output.hocr_document = Some(merged.document);
            }
            output.merge_inputs = Some(inputs);
            // The merged page has no single hOCR read: the steps that need one do not run for it. ~keep
            output.hocr_for_tables = None;
            output.dictionary_filtered_line_count = 0;
            output.dictionary_kept_numeral_line_count = 0;
            // `retained_hocr_confidence_stats` stays the first read's: it says how well the page
            // read before the second read, and the stages after the read (orientation retry,
            // source-strip recovery) judge the page by it. ~keep
            output.retained_hocr_read = None;
            #[cfg(feature = "pdf")]
            let _ = output.dehyphenation_words.take();
        }
        Ok(None) => {}
        Err(error) => {
            tracing::debug!(%error, "second read of a whole-page scan failed; the first is kept");
        }
    }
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
    let filter = markdown.then_some(source.dictionary_filter);
    let merged = merge_reads(&first_hocr, &second_hocr, filter, source.config.page_number, first_text);
    Ok(merged.map(|mut merged| {
        let inputs = MergeInputs {
            first_hocr,
            second_hocr,
            first_text: first_text.to_owned(),
            page_offset: source.config.page_number,
            markdown,
            first_filtered,
            lines: std::mem::take(&mut merged.lines),
            min_confidence: source.config.min_confidence,
        };
        (merged, inputs)
    }))
}

/// The merged document again, without the lines that the cells of the table hold and with the words of
/// the rejected table regions exempt from the dictionary line filter.
pub(super) fn rebuild_with_table(
    inputs: &MergeInputs,
    filter: &DictionaryLineFilter<'_>,
    tables: &[(BoundingBox, &[Vec<String>])],
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<Merged> {
    let filter = inputs.markdown.then_some(filter);
    merge_reads_claiming(
        &inputs.first_hocr,
        &inputs.second_hocr,
        filter,
        inputs.page_offset,
        &inputs.first_text,
        tables,
        protected,
    )
}

/// The merged read: the text of the merged document and the document itself.
#[derive(Debug)]
pub(super) struct Merged {
    pub(super) text: String,
    pub(super) document: InternalDocument,
    /// The words of each line of the page, before a table claims its rows.
    pub(super) lines: Vec<Vec<WordReading>>,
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
    fn is_centred_in(&self, bbox: &BoundingBox) -> bool {
        let (x, y) = ((self.left + self.right) / 2.0, (self.top + self.bottom) / 2.0);
        x >= bbox.x0 && x <= bbox.x1 && y >= bbox.y0 && y <= bbox.y1
    }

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
        let median = median(read.iter().map(|line| line.bottom - line.top)).unwrap_or(0.0);
        self.bottom - self.top > DISPLAY_LINE_HEIGHT_RATIO * median
    }

    /// The words of the line, or its marks when it has no word.
    fn measured_words(&self) -> Vec<&WordReading> {
        let words: Vec<&WordReading> = self.words.iter().filter(|word| !is_mark(&word.text)).collect();
        if words.is_empty() {
            self.words.iter().collect()
        } else {
            words
        }
    }

    /// The median height of the words. The box of the line is no measure: it holds the ascenders and the
    /// descenders of all of its words, and it grows with the slope of the line.
    fn word_height(&self) -> f64 {
        median(self.measured_words().into_iter().map(height)).unwrap_or(1.0)
    }

    /// Whether the line holds more than one row of text, as when a read joins a row and the one below it:
    /// one of its words stands below another. In one row no word does, whatever the slope. The boxes of two
    /// close rows overlap, so a word is below when each box ends before the middle of the other.
    fn spans_rows(&self) -> bool {
        let words = self.measured_words();
        let below = |a: &WordReading, b: &WordReading| {
            a.bbox[0] < b.bbox[2]
                && b.bbox[0] < a.bbox[2]
                && f64::from(a.bbox[3]) <= middle(b).1
                && middle(a).1 <= f64::from(b.bbox[1])
        };
        words.iter().any(|a| words.iter().any(|b| below(a, b)))
    }

    /// How far the line falls for each pixel to the right, or `None` when it is too short to say.
    fn slope(&self) -> Option<f64> {
        let words = self.measured_words();
        let first = words.iter().min_by_key(|word| word.bbox[0])?;
        let last = words.iter().max_by_key(|word| word.bbox[0])?;
        let ((x0, y0), (x1, y1)) = (middle(first), middle(last));
        (x1 - x0 >= MIN_SLOPE_LINE_LENGTH * self.word_height() && !self.spans_rows()).then(|| (y1 - y0) / (x1 - x0))
    }

    /// What the line is worth as a reading: its words that are letters, weighted by confidence.
    fn worth(&self) -> f64 {
        alphabetic_words(&self.text) as f64 * self.confidence
    }
}

/// The middle value, or the upper one of the two in the middle.
fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.collect();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// The slope of the page: the middle slope of its lines, or none when every line is short.
fn page_slope(first: &[Line], second: &[Line]) -> f64 {
    median(first.iter().chain(second).filter_map(Line::slope)).unwrap_or(0.0)
}

/// The middle of the box of the word.
fn middle(word: &WordReading) -> (f64, f64) {
    let [left, top, right, bottom] = word.bbox.map(f64::from);
    ((left + right) / 2.0, (top + bottom) / 2.0)
}

/// Whether the text has a letter of a script that is written from right to left.
fn is_right_to_left(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_alphabetic() && xberg_native_pdf::text::is_rtl_text(u32::from(c)))
}

/// Whether text of the second read in the box `second` goes before text of the first read in the box
/// `first`: it begins above it, or it stands before it on the same row.
fn goes_before(second: [f64; 4], first: [f64; 4], right_to_left: bool) -> bool {
    let shared = second[3].min(first[3]) - second[1].max(first[1]);
    let taller = (second[3] - second[1]).max(first[3] - first[1]);
    if shared > 0.0 && shared >= MIN_ALIGNED_SHARE * taller {
        if right_to_left {
            first[2] < second[2]
        } else {
            first[0] > second[0]
        }
    } else {
        first[1] > second[1]
    }
}

fn height(word: &WordReading) -> f64 {
    f64::from(word.bbox[3].saturating_sub(word.bbox[1])).max(1.0)
}

/// Whether the reading is a mark, such as `=` or `$`: it has no letter and no digit.
fn is_mark(text: &str) -> bool {
    !text.chars().any(char::is_alphanumeric)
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

impl Reading {
    fn index(self) -> usize {
        self as usize
    }
}

/// The skeleton of a place: the read that is worth more there, and the first on a tie. The second
/// read is not the skeleton where it has more symbol-noise lines than the first, or where the first
/// read has a display line: the heading map counts only the lines that the first read gives.
fn skeleton_of(place: &Place, first: &[Line], second: &[Line]) -> Reading {
    let worth = |lines: &[Line], ids: &[usize]| ids.iter().map(|&id| lines[id].worth()).sum::<f64>();
    let noise = |lines: &[Line], ids: &[usize]| ids.iter().filter(|&&id| is_symbol_noise_line(&lines[id].text)).count();
    if worth(second, &place.second) > worth(first, &place.first)
        && noise(second, &place.second) <= noise(first, &place.first)
        && !place.first.iter().any(|&id| first[id].is_display_line(first))
    {
        Reading::Second
    } else {
        Reading::First
    }
}

/// What the merge keeps of one read: the lines that stay, the words of the lines that changed, and
/// the words that the merge gave up.
#[derive(Default)]
struct ReadPlan {
    keep: HashSet<[u32; 4]>,
    words: HashMap<[u32; 4], Vec<WordReading>>,
    /// Words that lost a box to a word of the first read, parts of a word that the page holds whole,
    /// and words that read as symbol noise in the line they would join. The final check does not ask
    /// for them.
    given_up: Vec<String>,
}

impl ReadPlan {
    /// Keeps `line` with `words`, and records the words only where they are not those of the line.
    fn keep_line(&mut self, line: &Line, words: Vec<WordReading>) {
        self.keep.insert(line.key);
        if texts(&words) != texts(&line.words) {
            self.words.insert(line.key, words);
        }
    }
}

/// The merge of a whole page, one entry for each read, indexed by [`Reading::index`].
#[derive(Default)]
struct Plan {
    reads: [ReadPlan; 2],
    /// The slope of the page, from [`page_slope`].
    slope: f64,
}

/// Whether `text` holds every word of `other` except the `given_up` ones, as many times as `other`
/// holds each.
fn text_holds_every_word(text: &str, other: &str, given_up: &[String]) -> bool {
    let held = word_counts(text);
    let mut wanted = word_counts(other);
    for (word, count) in word_counts(&given_up.join(" ")) {
        if let Some(wanted) = wanted.get_mut(&word) {
            *wanted = wanted.saturating_sub(count);
        }
    }
    wanted
        .iter()
        .all(|(word, count)| *count == 0 || held.get(word).is_some_and(|held| held >= count))
}

/// The words of `text` and how often each occurs: two or more letters or digits, in lower case.
fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for word in text.split(|c: char| !c.is_alphanumeric()) {
        if word.chars().nth(1).is_some() {
            *counts.entry(word.to_lowercase()).or_default() += 1;
        }
    }
    counts
}

/// How two word readings of one place share the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sharing {
    /// The boxes do not overlap enough.
    Apart,
    /// The same text in boxes that overlap by [`MIN_SAME_WORD_SHARE`]: one word read twice.
    SameWord,
    /// Boxes that overlap by half of each box, or by half of the smaller box with the same letters:
    /// two readings of one word.
    SameBox,
    /// The first word holds the letters and at least half of the box of the second: the second is a
    /// part of it.
    Within,
    /// The second word holds the letters and at least half of the box of the first: the first is a
    /// part of it.
    Around,
}

/// The letters and digits of `text` in lower case.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn sharing(a: &WordReading, b: &WordReading) -> Sharing {
    let overlap = |lo: fn(&[u32; 4]) -> (u32, u32)| {
        let ((a0, a1), (b0, b1)) = (lo(&a.bbox), lo(&b.bbox));
        f64::from(a1.min(b1).saturating_sub(a0.max(b0)))
    };
    let shared = overlap(|r| (r[0], r[2])) * overlap(|r| (r[1], r[3]));
    let area = |w: &WordReading| {
        (f64::from(w.bbox[2].saturating_sub(w.bbox[0])) * f64::from(w.bbox[3].saturating_sub(w.bbox[1]))).max(1.0)
    };
    let smaller = area(a).min(area(b));
    if shared >= MIN_SAME_WORD_SHARE * smaller && a.text.eq_ignore_ascii_case(&b.text) {
        return Sharing::SameWord;
    }
    if shared < MIN_ALIGNED_SHARE * smaller {
        return Sharing::Apart;
    }
    if shared >= MIN_ALIGNED_SHARE * area(a).max(area(b)) {
        return Sharing::SameBox;
    }
    let (first, second) = (letters(&a.text), letters(&b.text));
    if first.is_empty() || second.is_empty() {
        Sharing::Apart
    } else if first == second {
        Sharing::SameBox
    } else if shared >= MIN_ALIGNED_SHARE * area(b) && first.contains(&second) {
        Sharing::Within
    } else if shared >= MIN_ALIGNED_SHARE * area(a) && second.contains(&first) {
        Sharing::Around
    } else {
        Sharing::Apart
    }
}

/// The row that takes a word, or `None` when the word keeps a row of its own. A row takes the word when
/// its median word is at most [`MAX_LINE_TO_WORD_HEIGHT`] times as tall as it. Of those, the row whose
/// line holds the middle of the word wins, else the row beside the word with the nearest middle height,
/// both judged at the place of the word. A line over more than one row of text takes no word.
fn hosting_row(word: &WordReading, rows: &[Row<'_>]) -> Option<usize> {
    let (x, y) = middle(word);
    // The nearest row that holds the middle of the word, and the nearest one beside it. ~keep
    let mut holding: Option<(f64, usize)> = None;
    let mut beside: Option<(f64, usize)> = None;
    for (slot, row) in rows.iter().enumerate() {
        let line = row.line;
        // A word beside the line, not one far off in another column at the same height. ~keep
        let apart = (line.left - f64::from(word.bbox[2]))
            .max(f64::from(word.bbox[0]) - line.right)
            .max(0.0);
        let is_beside = apart <= line.bottom - line.top;
        let is_inside = x >= line.left && x <= line.right;
        if row.spans_rows || row.word_height > MAX_LINE_TO_WORD_HEIGHT * height(word) || !(is_beside || is_inside) {
            continue;
        }
        let (top, bottom) = row.extent_at(x);
        let gap = ((top + bottom) / 2.0 - y).abs();
        let nearer = |best: Option<(f64, usize)>| best.is_none_or(|(held, _)| gap < held);
        if is_inside && y >= top && y <= bottom && nearer(holding) {
            holding = Some((gap, slot));
        }
        if is_beside && nearer(beside) {
            beside = Some((gap, slot));
        }
    }
    holding.or(beside).map(|(_, slot)| slot)
}

/// A skeleton line while the words of the other read join it.
struct Row<'a> {
    line: &'a Line,
    word_height: f64,
    spans_rows: bool,
    slope: f64,
    right_to_left: bool,
    /// The line has no letter and one word at most, so its first joined word gives the direction.
    undirected: bool,
    /// The boxes of the measured words of the line.
    measured: Vec<[f64; 4]>,
    /// A box around every word that the row holds or held.
    bounds: [u32; 4],
    words: Vec<WordReading>,
    /// The words that joined the row, or took the box of a skeleton word.
    joined: Vec<WordReading>,
    /// The words that lost their box to a joined word.
    displaced: Vec<WordReading>,
}

impl<'a> Row<'a> {
    #[cfg(test)]
    fn new(line: &'a Line) -> Self {
        Self::at_slope(line, 0.0)
    }

    /// The row of `line` on a page with this slope. The order of the words gives the direction of the
    /// line, and the script gives it where the order does not say.
    fn at_slope(line: &'a Line, slope: f64) -> Self {
        let steps = |back: bool| {
            let pairs = line.words.windows(2);
            pairs.filter(|pair| (pair[1].bbox[0] < pair[0].bbox[0]) == back).count()
        };
        let (back, forth) = (steps(true), steps(false));
        Self {
            line,
            word_height: line.word_height(),
            spans_rows: line.spans_rows(),
            slope,
            right_to_left: back > forth || (back == forth && is_right_to_left(&line.text)),
            undirected: line.words.len() < 2 && !line.text.chars().any(char::is_alphabetic),
            measured: line
                .measured_words()
                .iter()
                .map(|word| word.bbox.map(f64::from))
                .collect(),
            bounds: line
                .words
                .iter()
                .fold(line.key, |bounds, word| around(bounds, word.bbox)),
            words: line.words.clone(),
            joined: Vec::new(),
            displaced: Vec::new(),
        }
    }

    /// The top and the bottom of the line at `x`: those of its nearest word, moved along the slope of the
    /// page from the middle of that word to `x`.
    fn extent_at(&self, x: f64) -> (f64, f64) {
        let distance = |word: &[f64; 4]| (word[0] - x).max(x - word[2]).max(0.0);
        self.measured
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .map_or((self.line.top, self.line.bottom), |word| {
                let fall = self.slope * (x - (word[0] + word[2]) / 2.0);
                (word[1] + fall, word[3] + fall)
            })
    }

    /// Whether the box of the word meets the box around the row. Only then can they share a word.
    fn meets(&self, word: &WordReading) -> bool {
        let (a, b) = (self.bounds, word.bbox);
        a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
    }

    /// Puts the word before the first word that follows it in the direction of the line. The words of
    /// the line keep their order.
    fn join(&mut self, word: &WordReading) {
        self.right_to_left |= std::mem::take(&mut self.undirected) && is_right_to_left(&word.text);
        self.bounds = around(self.bounds, word.bbox);
        let follows = |held: &WordReading| {
            if self.right_to_left {
                held.bbox[0] < word.bbox[0]
            } else {
                held.bbox[0] > word.bbox[0]
            }
        };
        let position = self.words.iter().position(follows).unwrap_or(self.words.len());
        self.words.insert(position, word.clone());
        self.joined.push(word.clone());
    }

    /// Puts the word in the place of the word at `position` and of every other part of it in the row.
    fn replace(&mut self, position: usize, word: &WordReading) {
        self.bounds = around(self.bounds, word.bbox);
        self.displaced
            .push(std::mem::replace(&mut self.words[position], word.clone()));
        let (parts, words) = std::mem::take(&mut self.words)
            .into_iter()
            .partition(|held| sharing(held, word) == Sharing::Around);
        self.words = words;
        self.displaced.extend::<Vec<_>>(parts);
        self.joined.push(word.clone());
    }
}

/// The box around two boxes.
fn around(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Whether `word` is one of the readings in `words`.
fn is_among(word: &WordReading, words: &[WordReading]) -> bool {
    words
        .iter()
        .any(|held| held.bbox == word.bbox && held.text == word.text)
}

fn texts(words: &[WordReading]) -> Vec<String> {
    words.iter().map(|word| word.text.clone()).collect()
}

/// The words of `words` in lower case and in sorted order, to compare what two sets of lines hold.
fn sorted_texts<'a>(words: impl Iterator<Item = &'a WordReading>) -> Vec<String> {
    let mut texts: Vec<String> = words.map(|word| word.text.to_lowercase()).collect();
    texts.sort();
    texts
}

/// The first word of the rows that shares the page with `word` in the `wanted` way: its row and its
/// position in the row.
fn held_word(rows: &[Row<'_>], word: &WordReading, wanted: Sharing) -> Option<(usize, usize)> {
    let mut near = rows.iter().enumerate().filter(|(_, row)| row.meets(word));
    near.find_map(|(slot, row)| {
        let position = row.words.iter().position(|held| sharing(held, word) == wanted)?;
        Some((slot, position))
    })
}

/// Puts one word of the other read into the rows of the `skeleton` read. Where the two reads differ at
/// one box, the word of the first read stays. Where one read splits a word that the other holds whole,
/// the whole word stays, so the page loses no letters.
/// Returns whether a row or a word of the skeleton answers for it: `false` means that the word needs
/// a row of its own.
fn place_word(word: &WordReading, skeleton: Reading, rows: &mut [Row<'_>], given_up: &mut Vec<String>) -> bool {
    // A mark with no letter or digit is no word: nothing is lost when it stays out. ~keep
    if held_word(rows, word, Sharing::SameWord).is_some() || is_mark(&word.text) {
        return true;
    }
    if let Some((slot, position)) = held_word(rows, word, Sharing::SameBox) {
        let row = &mut rows[slot];
        if skeleton == Reading::Second {
            row.replace(position, word);
        } else {
            given_up.push(word.text.clone());
        }
        return true;
    }
    if held_word(rows, word, Sharing::Within).is_some() {
        given_up.push(word.text.clone());
        return true;
    }
    if let Some((slot, position)) = held_word(rows, word, Sharing::Around) {
        rows[slot].replace(position, word);
        return true;
    }
    let Some(slot) = hosting_row(word, rows) else {
        return false;
    };
    rows[slot].join(word);
    true
}

/// Settles a row once every word has joined it. A row that now reads as symbol noise, where its line
/// did not, goes back to the words of its line. The words that lose their place are given up in the
/// read they come from.
fn settle_row(row: &mut Row<'_>, host_given_up: &mut Vec<String>, guest_given_up: &mut Vec<String>) {
    if is_symbol_noise_line(&texts(&row.words).join(" ")) && !is_symbol_noise_line(&row.line.text) {
        guest_given_up.extend(texts(&row.joined));
        row.words.clone_from(&row.line.words);
    } else {
        for word in &row.displaced {
            if is_among(word, &row.line.words) {
                host_given_up.push(word.text.clone());
            } else {
                guest_given_up.push(word.text.clone());
            }
        }
    }
}

/// Merges the lines of one place that both reads cover: the lines of the `skeleton` read stay, and
/// every word of the other read joins them unless it sits on a skeleton word. Where two readings share
/// a word, one stays. Where they read one box differently, the reading of the first read stays, and
/// where they cut a word differently, the whole word stays. The other reading is given up. A word that
/// finds no skeleton line to join keeps a row of its own, in its own line of its read.
/// Returns whether the second read gives the page a word that the first read does not hold in this
/// place.
fn union_place(place: &Place, skeleton: Reading, first: &[Line], second: &[Line], plan: &mut Plan) -> bool {
    let first_lines = place.first.iter().map(|&id| &first[id]);
    let second_lines = place.second.iter().map(|&id| &second[id]);
    let slope = plan.slope;
    let [first_plan, second_plan] = &mut plan.reads;
    let (host_lines, guest_lines, host_plan, guest_plan): (Vec<&Line>, Vec<&Line>, _, _) = match skeleton {
        Reading::First => (first_lines.collect(), second_lines.collect(), first_plan, second_plan),
        Reading::Second => (second_lines.collect(), first_lines.collect(), second_plan, first_plan),
    };
    let mut rows: Vec<Row<'_>> = host_lines.into_iter().map(|line| Row::at_slope(line, slope)).collect();
    let mut page_words: Vec<WordReading> = Vec::new();
    for line in guest_lines {
        let mut own = line.words.clone();
        own.retain(|word| !place_word(word, skeleton, &mut rows, &mut guest_plan.given_up));
        if !own.is_empty() {
            page_words.extend_from_slice(&own);
            guest_plan.keep_line(line, own);
        }
    }
    for mut row in rows {
        settle_row(&mut row, &mut host_plan.given_up, &mut guest_plan.given_up);
        page_words.extend_from_slice(&row.words);
        host_plan.keep_line(row.line, row.words);
    }
    let first_words = place.first.iter().flat_map(|&id| &first[id].words);
    sorted_texts(page_words.iter()) != sorted_texts(first_words)
}

/// Merges the two hOCR reads of one page place by place, or `None` when the first read stays: no
/// place gains a word from the second, the merged text lacks a word of either read that the merge
/// did not give up, or the merge tips a page that the first read keeps into symbol-noise dominance. The page decision
/// is the one the later noise prune asks, so a page the prune would then empty keeps its first read.
fn merge_reads(
    first_hocr: &str,
    second_hocr: &str,
    filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    first_text: &str,
) -> Option<Merged> {
    let merged = merge_reads_claiming(first_hocr, second_hocr, filter, page_offset, first_text, &[], None)?;
    let tips_page =
        !page_is_dominated_by_noise_lines(first_text.lines()) && page_is_dominated_by_noise_lines(merged.text.lines());
    (!tips_page).then_some(merged)
}

/// Records on each element of the merged first read that the second read reworded the text of the
/// first read, so the heading map counts the font mass of the first read and the second read adds
/// body text only. The elements pair by place: they are the same lines with their first-read words.
fn record_first_read_text(merged: &mut [InternalElement], unworded: &[InternalElement]) {
    if merged.len() != unworded.len() {
        return;
    }
    for (element, first) in merged.iter_mut().zip(unworded) {
        if element.text != first.text {
            element
                .attributes
                .get_or_insert_with(Default::default)
                .insert(OCR_HEADING_TEXT_ATTRIBUTE.to_owned(), first.text.clone());
        }
    }
}

/// Takes the lines that the cells of a table hold out of the kept lines of both reads.
///
/// The cells pay for a line with their words, and each cell word pays once. A line whose centre lies
/// in the table's box leaves when the cells still hold all of its words, as the page would print
/// them. A word of the other read that joined a line does not keep the line: when the cells hold the
/// words that the line has in its own read, these words leave, and a joined word stays alone unless a
/// cell still holds it. Every other line stays whole. The longest line goes first: a heading of one
/// word would otherwise spend the word of a row, and the row would stay beside the table. ~keep
///
/// Returns whether a line left.
fn claim_lines_held_by_cells(
    table: (&BoundingBox, &[Vec<String>]),
    lines: [&[Line]; 2],
    plans: &mut [ReadPlan; 2],
) -> bool {
    let (bbox, cells) = table;
    let mut left = word_counts_of(cells.iter().flatten().map(String::as_str));
    let mut candidates: Vec<(usize, &Line, Budget)> = Vec::new();
    for (read, plan) in plans.iter().enumerate() {
        for line in lines[read]
            .iter()
            .filter(|line| plan.keep.contains(&line.key) && line.is_centred_in(bbox))
        {
            let printed = plan.words.get(&line.key).unwrap_or(&line.words);
            let words = word_counts_of(printed.iter().map(|word| word.text.as_str()));
            candidates.push((read, line, words));
        }
    }
    candidates.sort_by(|(_, a, a_words), (_, b, b_words)| {
        b_words
            .values()
            .sum::<usize>()
            .cmp(&a_words.values().sum::<usize>())
            .then(a.top.total_cmp(&b.top))
            .then(a.left.total_cmp(&b.left))
    });
    let mut claimed = false;
    for (read, line, words) in candidates {
        if holds(&left, &words) {
            spend(&mut left, &words);
            claimed |= plans[read].keep.remove(&line.key);
            continue;
        }
        let Some(printed) = plans[read].words.get(&line.key) else {
            continue;
        };
        let (own, mut joined): (Vec<WordReading>, Vec<WordReading>) =
            printed.iter().cloned().partition(|word| is_among(word, &line.words));
        let own_words = word_counts_of(own.iter().map(|word| word.text.as_str()));
        if own.is_empty() || !holds(&left, &own_words) {
            continue;
        }
        spend(&mut left, &own_words);
        joined.retain(|word| {
            let one = word_counts_of(std::iter::once(word.text.as_str()));
            let held = holds(&left, &one);
            if held {
                spend(&mut left, &one);
            }
            !held
        });
        claimed = true;
        if joined.is_empty() {
            plans[read].keep.remove(&line.key);
        } else {
            plans[read].words.insert(line.key, joined);
        }
    }
    claimed
}

fn merge_reads_claiming(
    first_hocr: &str,
    second_hocr: &str,
    filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    first_text: &str,
    tables: &[(BoundingBox, &[Vec<String>])],
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<Merged> {
    let first: Vec<Line> = hocr_line_summaries(first_hocr, filter, protected)
        .iter()
        .map(Line::from)
        .collect();
    let second: Vec<Line> = hocr_line_summaries(second_hocr, filter, protected)
        .iter()
        .map(Line::from)
        .collect();
    let mut plan = Plan {
        slope: page_slope(&first, &second),
        ..Plan::default()
    };
    let mut from_second = 0usize;
    for place in places(&first, &second) {
        if place.second.is_empty() {
            plan.reads[Reading::First.index()]
                .keep
                .extend(place.first.iter().map(|&id| first[id].key));
        } else if place.first.is_empty() {
            from_second += 1;
            plan.reads[Reading::Second.index()]
                .keep
                .extend(place.second.iter().map(|&id| second[id].key));
        } else {
            let skeleton = skeleton_of(&place, &first, &second);
            from_second += usize::from(union_place(&place, skeleton, &first, &second, &mut plan));
        }
    }
    // A page that is built again has taken the merge, so its tables still claim their lines. ~keep
    let built_again = !tables.is_empty() || protected.is_some();
    if from_second == 0 && !built_again {
        return None;
    }
    let unfiltered: Vec<Line> = match filter {
        Some(_) => hocr_line_summaries(first_hocr, None, None)
            .iter()
            .map(Line::from)
            .collect(),
        None => Vec::new(),
    };
    let lines = page_elements::merged_lines([&first, &second], &plan.reads, &unfiltered);
    let mut claimed = false;
    for (bbox, cells) in tables {
        claimed |= claim_lines_held_by_cells((bbox, cells), [&first, &second], &mut plan.reads);
    }
    let [first_plan, second_plan] = &plan.reads;
    let mut first_document = parse_hocr_merge_lines(
        first_hocr,
        filter,
        page_offset,
        &first_plan.keep,
        Some(&first_plan.words),
        protected,
    )
    .document;
    let second_document = parse_hocr_merge_lines(
        second_hocr,
        filter,
        page_offset,
        &second_plan.keep,
        Some(&second_plan.words),
        protected,
    )
    .document;
    if !first_plan.words.is_empty() {
        let unworded =
            parse_hocr_merge_lines(first_hocr, filter, page_offset, &first_plan.keep, None, protected).document;
        record_first_read_text(&mut first_document.elements, &unworded.elements);
    }

    // The paragraphs of the first read keep their order. A paragraph of the second read goes before
    // the first paragraph of the first read that lies below it, or after it on the same row. ~keep
    let place_of = |element: &InternalElement| {
        element
            .bbox
            .as_ref()
            .map_or([f64::MAX; 4], |bbox| [bbox.x0, bbox.y0, bbox.x1, bbox.y1])
    };
    let first_places: Vec<[f64; 4]> = first_document.elements.iter().map(place_of).collect();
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
        let (place, right_to_left) = (place_of(&element), is_right_to_left(&element.text));
        let order = first_places
            .iter()
            .position(|first| goes_before(place, *first, right_to_left))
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
    // An empty document without this mark prints its table in the wrong format. ~keep
    document.ocr_text_claimed_by_tables =
        claimed && document.elements.iter().all(|element| element.text.trim().is_empty());
    let text = flatten_hocr_elements_to_text(&document.elements);
    // A word of either read that no kept line holds, and that the merge did not give up, stays with
    // the first read. ~keep
    let second_text = second
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let holds_both_reads = text_holds_every_word(&text, first_text, &first_plan.given_up)
        && text_holds_every_word(&text, &second_text, &second_plan.given_up);
    (!tables.is_empty() || holds_both_reads).then_some(Merged { text, document, lines })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let parsed = parse_hocr_merge_lines(&read, None, 0, &kept, None, None);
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
        let first = hocr_boxes(&[
            (
                [10, 10, 300, 40],
                &[
                    ("alpha", [10, 10, 100, 40], 90),
                    ("bravo", [110, 10, 200, 40], 90),
                    ("charlie", [210, 10, 300, 40], 90),
                ],
            ),
            ([10, 300, 210, 330], &[("lonely", [10, 300, 210, 330], 80)]),
        ]);
        let second = hocr_boxes(&[
            (
                [10, 10, 400, 40],
                &[
                    ("alpha", [10, 10, 100, 40], 60),
                    ("bravo", [110, 10, 200, 40], 60),
                    ("delta", [310, 10, 400, 40], 60),
                ],
            ),
            ([12, 500, 312, 530], &[("last", [12, 500, 312, 530], 90)]),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo charlie\n\nlonely").expect("merges");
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
                ("alpha bravo charlie delta", Some("alpha bravo charlie")),
                ("lonely", None),
                ("last", Some("")),
            ]
        );
    }

    #[test]
    fn a_first_word_at_a_box_of_its_own_stays_while_other_places_take_the_second_read() {
        let first = hocr(&[([10, 10, 210, 40], 40, "alpha bravo")]);
        let second = hocr(&[
            ([12, 12, 812, 42], 90, "alpha charlie delta bravo"),
            ([12, 500, 312, 530], 90, "last paragraph here"),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo").expect("the second read adds words");
        assert_eq!(merged.text, "alpha bravo charlie delta bravo\n\nlast paragraph here");
    }

    #[test]
    fn a_second_read_that_adds_no_word_leaves_the_first_read_whole() {
        let first = hocr_boxes(&[(
            [10, 10, 300, 40],
            &[
                ("alpha", [10, 10, 100, 40], 40),
                ("bravo", [110, 10, 200, 40], 40),
                ("charlie", [210, 10, 300, 40], 40),
            ],
        )]);
        let second = hocr_boxes(&[(
            [10, 10, 200, 40],
            &[("alpha", [10, 10, 100, 40], 95), ("bravo", [110, 10, 200, 40], 95)],
        )]);
        assert!(merge_reads(&first, &second, None, 0, "alpha bravo charlie").is_none());
    }

    #[test]
    fn a_place_where_the_second_read_has_more_noise_lines_keeps_the_first_read() {
        let first = hocr(&[
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 100, 210, 130], 40, "charlie delta"),
        ]);
        let second = hocr_boxes(&[(
            [10, 10, 300, 130],
            &[
                ("alpha", [10, 10, 108, 40], 90),
                ("bravo", [110, 10, 208, 40], 90),
                ("#", [10, 50, 40, 80], 90),
                ("$", [50, 50, 80, 80], 90),
                ("%", [90, 50, 120, 80], 90),
                ("^", [130, 50, 160, 80], 90),
                ("&", [170, 50, 200, 80], 90),
                ("~", [210, 50, 240, 80], 90),
                ("|", [250, 50, 280, 80], 90),
                ("`", [290, 50, 320, 80], 90),
                (";", [330, 50, 360, 80], 90),
                ("charlie", [10, 100, 108, 130], 90),
                ("delta", [110, 100, 208, 130], 90),
                ("echo", [210, 100, 300, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo\n\ncharlie delta")
            .expect("the second read adds the word echo");
        assert_eq!(
            words_of(&merged.text),
            ["alpha", "bravo", "charlie", "delta", "echo"],
            "the first read is the skeleton, so the symbols of the second read stay out"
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
        let merged = merge_reads_claiming(&first, &second, None, 0, &first_text, &[], None)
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
    fn a_line_that_turns_into_noise_keeps_its_own_words() {
        // The first read holds "ANTHEM"; the second adds a word whose line then reads as noise.
        let first = hocr_boxes(&[([10, 10, 110, 40], &[("ANTHEM", [10, 10, 110, 40], 40)])]);
        let second = hocr_boxes(&[(
            [10, 10, 150, 40],
            &[
                ("ANTHEM", [10, 10, 110, 40], 90),
                ("q", [115, 10, 125, 40], 90),
                ("x", [127, 10, 137, 40], 90),
                ("z", [139, 10, 149, 40], 90),
            ],
        )]);
        let (first_lines, second_lines) = (lines_of(&first), lines_of(&second));
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        let mut plan = Plan::default();
        let contributed = union_place(&place, Reading::First, &first_lines, &second_lines, &mut plan);
        assert!(!contributed, "the page is the first read");
        assert!(
            !plan.reads[0].words.contains_key(&first_lines[0].key),
            "no words joined"
        );
        assert_eq!(
            plan.reads[1].given_up,
            ["q", "x", "z"],
            "the final check does not ask for them"
        );
    }

    #[test]
    fn a_word_joins_a_line_that_is_at_most_twice_its_height_and_no_taller_one() {
        // The word is 30 tall. The 100 tall line holds its middle but is too tall, the 40 tall line is not.
        let tall = line_of([10, 100, 400, 200], &[("headline", [10, 100, 400, 200])]);
        let body = line_of([10, 300, 300, 340], &[("charlie", [10, 300, 100, 340])]);
        let word = |bbox| WordReading {
            bbox,
            text: "bravo".to_owned(),
            confidence: 90.0,
        };
        assert_eq!(
            hosting_row(&word([120, 140, 220, 170]), &[Row::new(&tall)]),
            None,
            "a tall line does not take the word"
        );
        let rows = [Row::new(&tall), Row::new(&body)];
        assert_eq!(hosting_row(&word([120, 310, 220, 340]), &rows), Some(1));
    }

    #[test]
    fn a_line_over_two_rows_of_text_takes_no_word() {
        // One line of the read holds the names of the days and the dates below them.
        let days = line_of(
            [10, 10, 400, 108],
            &[
                ("monday", [10, 10, 110, 38]),
                ("friday", [300, 10, 400, 38]),
                ("21", [10, 80, 40, 108]),
            ],
        );
        let word = WordReading {
            bbox: [200, 80, 230, 108],
            text: "23".to_owned(),
            confidence: 90.0,
        };
        assert_eq!(hosting_row(&word, &[Row::new(&days)]), None);
    }

    #[test]
    fn a_line_over_two_close_rows_whose_boxes_overlap_takes_no_word() {
        // The descenders of the upper row reach 4 pixels into the boxes of the lower row.
        let days = line_of(
            [10, 10, 400, 70],
            &[
                ("monday", [10, 10, 110, 42]),
                ("friday", [300, 10, 400, 42]),
                ("21", [10, 38, 40, 70]),
            ],
        );
        let word = WordReading {
            bbox: [200, 38, 230, 70],
            text: "23".to_owned(),
            confidence: 90.0,
        };
        assert_eq!(hosting_row(&word, &[Row::new(&days)]), None);
    }

    #[test]
    fn a_word_joins_a_right_to_left_line_of_one_word_on_its_left() {
        let (shalom, olam) = ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", "\u{5e2}\u{5d5}\u{5dc}\u{5dd}");
        for held in [shalom, "42"] {
            let line = line_of([520, 100, 620, 130], &[(held, [520, 100, 620, 130])]);
            let mut row = Row::new(&line);
            row.join(&WordReading {
                bbox: [400, 100, 500, 130],
                text: olam.to_owned(),
                confidence: 90.0,
            });
            assert_eq!(texts(&row.words), [held, olam]);
        }
        let line = line_of([520, 100, 620, 130], &[("right", [520, 100, 620, 130])]);
        let mut row = Row::new(&line);
        row.join(&WordReading {
            bbox: [400, 100, 500, 130],
            text: "left".to_owned(),
            confidence: 90.0,
        });
        assert_eq!(texts(&row.words), ["left", "right"], "a left-to-right line of one word");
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
        let parsed = parse_hocr_merge_lines(&first, None, 0, &kept, Some(&replacements), None);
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

    fn lines_of(hocr: &str) -> Vec<Line> {
        hocr_line_summaries(hocr, None, None).iter().map(Line::from).collect()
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
        let mut plan = Plan::default();
        let contributed = union_place(&place, Reading::First, &first, &second, &mut plan);
        assert!(!contributed, "every word of the second read is a word of the first");
        assert!(plan.reads[0].words.is_empty(), "no line changes");
        assert_eq!(plan.reads[0].keep.len(), 2, "both first-read lines stay");
        assert!(plan.reads[1].keep.is_empty(), "no line of the second read stays");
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
        let mut plan = Plan::default();
        let contributed = union_place(&place, Reading::First, &first, &second, &mut plan);
        assert!(contributed, "the word is on the page");
        assert!(
            plan.reads[0].words.is_empty(),
            "a word outside the line does not join it"
        );
        let own: Vec<&str> = plan.reads[1].words[&second[0].key]
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(own, ["delta"], "it keeps a row of its own");
    }

    #[test]
    fn a_line_that_stays_text_takes_the_words_of_the_other_read() {
        let first = hocr_boxes(&[([10, 10, 110, 40], &[("alpha", [10, 10, 110, 40], 40)])]);
        let second = hocr_boxes(&[(
            [10, 10, 212, 40],
            &[("alpha", [10, 10, 110, 40], 90), ("bravo", [112, 10, 212, 40], 90)],
        )]);
        let (first_lines, second_lines) = (lines_of(&first), lines_of(&second));
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        let mut plan = Plan::default();
        assert!(union_place(
            &place,
            Reading::First,
            &first_lines,
            &second_lines,
            &mut plan
        ));
        let words: Vec<&str> = plan.reads[0].words[&first_lines[0].key]
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(words, ["alpha", "bravo"]);
    }

    /// A word with its box and its confidence.
    type BoxedWord<'a> = (&'a str, [u32; 4], u32);

    /// One paragraph per line with explicit word boxes: `(box of the line, words)`.
    fn hocr_boxes(lines: &[([u32; 4], &[BoxedWord<'_>])]) -> String {
        let mut out = String::from("<div class='ocr_page' id='page_1' title='bbox 0 0 1000 1000; ppageno 0'>");
        for (n, (bbox, words)) in lines.iter().enumerate() {
            let [l, t, r, b] = *bbox;
            out.push_str(&format!(
                "<div class='ocr_carea' id='block_{n}' title='bbox {l} {t} {r} {b}'>\
                 <p class='ocr_par' id='par_{n}' lang='eng' title='bbox {l} {t} {r} {b}'>\
                 <span class='ocr_line' id='line_{n}' title='bbox {l} {t} {r} {b}; baseline 0 0'>"
            ));
            for (i, (text, wbox, conf)) in words.iter().enumerate() {
                out.push_str(&word(n as u32 * 100 + i as u32, *wbox, *conf, text));
            }
            out.push_str("</span></p></div>");
        }
        out.push_str("</div>");
        out
    }

    fn words_of(text: &str) -> Vec<&str> {
        text.split_whitespace().collect()
    }

    #[test]
    fn a_stray_fragment_of_the_first_read_does_not_keep_the_second_reads_row_out_of_the_page() {
        let first = hocr_boxes(&[
            ([200, 100, 320, 130], &[("council", [200, 100, 320, 130], 40)]),
            ([600, 105, 640, 125], &[("xq", [600, 105, 640, 125], 20)]),
        ]);
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [340, 100, 440, 130], 90),
                ("tonight", [460, 100, 560, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "council\n\nxq").expect("the second read holds the row");
        assert_eq!(words_of(&merged.text), ["the", "council", "voted", "tonight", "xq"]);
    }

    #[test]
    fn the_words_of_two_second_read_rows_do_not_pour_into_one_tall_first_read_fragment() {
        let first = hocr_boxes(&[([100, 100, 700, 400], &[("alpha", [100, 100, 700, 400], 30)])]);
        let second = hocr_boxes(&[
            (
                [100, 100, 700, 130],
                &[
                    ("alpha", [100, 100, 200, 130], 90),
                    ("bravo", [220, 100, 320, 130], 90),
                    ("charlie", [340, 100, 440, 130], 90),
                ],
            ),
            (
                [100, 300, 700, 330],
                &[
                    ("delta", [100, 300, 200, 330], 90),
                    ("echo", [220, 300, 320, 330], 90),
                    ("foxtrot", [340, 300, 440, 330], 90),
                ],
            ),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha").expect("the second read holds both rows");
        assert_eq!(
            words_of(&merged.text),
            ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"],
            "each row keeps its words together and the rows keep their order"
        );
    }

    #[test]
    fn every_word_that_either_read_holds_is_in_the_merged_page_in_row_order() {
        let first = hocr_boxes(&[
            ([200, 100, 320, 130], &[("council", [200, 100, 320, 130], 40)]),
            ([600, 105, 640, 125], &[("xq", [600, 105, 640, 125], 20)]),
            ([240, 150, 300, 180], &[("was", [240, 150, 300, 180], 35)]),
            ([480, 155, 520, 175], &[("zk", [480, 155, 520, 175], 20)]),
            ([10, 400, 90, 430], &[("margin", [10, 400, 90, 430], 50)]),
        ]);
        let second = hocr_boxes(&[
            (
                [100, 100, 700, 130],
                &[
                    ("the", [100, 100, 180, 130], 90),
                    ("council", [200, 100, 320, 130], 90),
                    ("voted", [340, 100, 440, 130], 90),
                    ("tonight", [460, 100, 560, 130], 90),
                ],
            ),
            (
                [100, 150, 700, 180],
                &[
                    ("budget", [100, 150, 220, 180], 90),
                    ("was", [240, 150, 300, 180], 90),
                    ("approved", [320, 150, 460, 180], 90),
                ],
            ),
            ([100, 500, 700, 530], &[("adjourned", [100, 500, 260, 530], 90)]),
        ]);
        let first_text = "council\n\nxq\n\nwas\n\nzk\n\nmargin";
        let merged = merge_reads(&first, &second, None, 0, first_text).expect("the second read holds the rows");
        let held = words_of(&merged.text);
        for want in [
            "the",
            "council",
            "voted",
            "tonight",
            "xq",
            "budget",
            "was",
            "approved",
            "zk",
            "margin",
            "adjourned",
        ] {
            assert!(held.contains(&want), "the merged page lost {want:?}: {held:?}");
        }
        let at = |w: &str| held.iter().position(|h| *h == w).expect("held");
        assert!(at("tonight") < at("budget") && at("approved") < at("margin") && at("margin") < at("adjourned"));
    }

    #[test]
    fn a_word_that_stands_on_two_rows_stays_on_both() {
        let first = hocr_boxes(&[
            ([200, 100, 320, 130], &[("council", [200, 100, 320, 130], 40)]),
            ([600, 105, 640, 125], &[("xq", [600, 105, 640, 125], 20)]),
            ([200, 150, 320, 180], &[("council", [200, 150, 320, 180], 40)]),
            ([600, 155, 640, 175], &[("xq", [600, 155, 640, 175], 20)]),
        ]);
        let second = hocr_boxes(&[
            (
                [100, 100, 700, 130],
                &[
                    ("the", [100, 100, 180, 130], 90),
                    ("council", [200, 100, 320, 130], 90),
                    ("voted", [340, 100, 440, 130], 90),
                ],
            ),
            (
                [100, 150, 700, 180],
                &[
                    ("the", [100, 150, 180, 180], 90),
                    ("council", [200, 150, 320, 180], 90),
                    ("adjourned", [340, 150, 500, 180], 90),
                ],
            ),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "council\n\nxq\n\ncouncil\n\nxq")
            .expect("the second read holds the rows");
        assert_eq!(
            words_of(&merged.text),
            ["the", "council", "voted", "xq", "the", "council", "adjourned", "xq"]
        );
    }

    #[test]
    fn where_the_two_reads_differ_at_one_box_the_first_reading_stands_whatever_the_confidence() {
        let first = hocr_boxes(&[([200, 100, 320, 130], &[("councii", [200, 100, 320, 130], 30)])]);
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [340, 100, 440, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "councii").expect("the second read reads the row");
        assert_eq!(words_of(&merged.text), ["the", "councii", "voted"]);
    }

    /// The two parts of a word that one read splits, in the box of the whole word.
    fn split_word<'a>(parts: [&'a str; 2], conf: u32) -> [BoxedWord<'a>; 2] {
        [
            (parts[0], [200, 100, 258, 130], conf),
            (parts[1], [262, 100, 320, 130], conf),
        ]
    }

    const SPLIT_WORDS: [(&str, [&str; 2]); 4] = [
        ("council", ["coun", "cil"]),
        ("60.000", ["60.", "000"]),
        ("EAX,DWORD", ["EAX,", "DWORD"]),
        ("thecouncil", ["the", "council"]),
    ];

    #[test]
    fn a_word_that_the_second_read_splits_is_in_the_page_once_and_whole() {
        for (whole, parts) in SPLIT_WORDS {
            let [left, right] = split_word(parts, 90);
            let row = [
                ("alpha", [100, 100, 180, 130], 90),
                left,
                right,
                ("voted", [340, 100, 440, 130], 90),
            ];
            let second = hocr_boxes(&[([100, 100, 700, 130], &row)]);
            // The second read is the base: the first read has the word alone.
            let first = hocr_boxes(&[([200, 100, 320, 130], &[(whole, [200, 100, 320, 130], 30)])]);
            let merged = merge_reads(&first, &second, None, 0, whole).expect("the second read holds the row");
            assert_eq!(words_of(&merged.text), ["alpha", whole, "voted"]);
            // The first read is the base: it is as sure and holds a longer row.
            let first = hocr_boxes(&[(
                [200, 100, 900, 130],
                &[
                    (whole, [200, 100, 320, 130], 95),
                    ("adjournment", [460, 100, 640, 130], 95),
                    ("tomorrow", [660, 100, 900, 130], 95),
                ],
            )]);
            let first_text = format!("{whole} adjournment tomorrow");
            let merged = merge_reads(&first, &second, None, 0, &first_text).expect("the second read adds a word");
            assert_eq!(
                words_of(&merged.text),
                ["alpha", whole, "voted", "adjournment", "tomorrow"]
            );
        }
    }

    #[test]
    fn a_word_that_the_first_read_splits_is_in_the_page_once_and_whole() {
        for (whole, parts) in SPLIT_WORDS {
            let second = hocr_boxes(&[(
                [100, 100, 700, 130],
                &[
                    ("alpha", [100, 100, 180, 130], 90),
                    (whole, [200, 100, 320, 130], 90),
                    ("voted", [340, 100, 440, 130], 90),
                ],
            )]);
            // The second read is the base.
            let first = hocr_boxes(&[([200, 100, 320, 130], &split_word(parts, 30))]);
            let merged =
                merge_reads(&first, &second, None, 0, &parts.join(" ")).expect("the second read holds the row");
            assert_eq!(words_of(&merged.text), ["alpha", whole, "voted"]);
            // The first read is the base.
            let [left, right] = split_word(parts, 95);
            let row = [
                left,
                right,
                ("adjournment", [460, 100, 640, 130], 95),
                ("tomorrow", [660, 100, 900, 130], 95),
            ];
            let first = hocr_boxes(&[([200, 100, 900, 130], &row)]);
            let first_text = format!("{} adjournment tomorrow", parts.join(" "));
            let merged = merge_reads(&first, &second, None, 0, &first_text).expect("the second read adds a word");
            assert_eq!(
                words_of(&merged.text),
                ["alpha", whole, "voted", "adjournment", "tomorrow"]
            );
        }
    }

    #[test]
    fn a_whole_word_takes_the_place_of_a_long_part_and_of_the_letter_beside_it() {
        // The long part covers most of the box, so it is another reading of it, not a part. ~keep
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("alpha", [100, 100, 180, 130], 90),
                ("counci", [200, 100, 300, 130], 90),
                ("l", [306, 100, 320, 130], 90),
                ("voted", [340, 100, 440, 130], 90),
            ],
        )]);
        let first = hocr_boxes(&[([200, 100, 320, 130], &[("council", [200, 100, 320, 130], 30)])]);
        let merged = merge_reads(&first, &second, None, 0, "council").expect("the second read holds the row");
        assert_eq!(words_of(&merged.text), ["alpha", "council", "voted"]);
    }

    #[test]
    fn a_word_that_the_two_reads_box_a_little_apart_is_in_the_page_once() {
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [440, 100, 540, 130], 90),
            ],
        )]);
        // More than half of the word off, to the right or down.
        for council in [[272, 100, 392, 130], [200, 118, 320, 148]] {
            let first = hocr_boxes(&[(
                [200, 100, 640, 148],
                &[("council", council, 30), ("xq", [600, 100, 640, 125], 20)],
            )]);
            let merged = merge_reads(&first, &second, None, 0, "council xq").expect("the second read holds the row");
            assert_eq!(words_of(&merged.text), ["the", "council", "voted", "xq"], "{council:?}");
        }
    }

    #[test]
    fn a_word_that_the_page_prints_twice_in_a_row_stays_twice() {
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [480, 100, 580, 130], 90),
            ],
        )]);
        for text in ["council", "coun"] {
            let first = hocr_boxes(&[([340, 100, 460, 130], &[(text, [340, 100, 460, 130], 30)])]);
            let merged = merge_reads(&first, &second, None, 0, text).expect("the second read holds the row");
            assert_eq!(words_of(&merged.text), ["the", "council", text, "voted"]);
        }
    }

    #[test]
    fn a_word_that_both_reads_hold_at_one_place_is_in_the_page_once() {
        let first = hocr_boxes(&[(
            [100, 100, 560, 130],
            &[("the", [100, 100, 180, 130], 40), ("council", [200, 100, 320, 130], 40)],
        )]);
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [340, 100, 440, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "the council").expect("the second read adds a word");
        assert_eq!(words_of(&merged.text), ["the", "council", "voted"]);
    }

    #[test]
    fn a_field_value_that_only_the_sparse_read_holds_stays_beside_the_paragraph_of_the_other_read() {
        let first = hocr_boxes(&[
            ([700, 100, 800, 130], &[("TOTAL", [700, 100, 800, 130], 80)]),
            ([820, 100, 920, 130], &[("42.50", [820, 100, 920, 130], 80)]),
        ]);
        let second = hocr_boxes(&[
            (
                [100, 100, 600, 130],
                &[
                    ("the", [100, 100, 160, 130], 90),
                    ("invoice", [180, 100, 300, 130], 90),
                    ("covers", [320, 100, 420, 130], 90),
                ],
            ),
            (
                [100, 150, 600, 180],
                &[
                    ("payment", [100, 150, 220, 180], 90),
                    ("is", [240, 150, 270, 180], 90),
                    ("due", [290, 150, 350, 180], 90),
                ],
            ),
        ]);
        let merged =
            merge_reads(&first, &second, None, 0, "TOTAL\n\n42.50").expect("the second read adds the paragraph");
        let held = words_of(&merged.text);
        for want in ["TOTAL", "42.50", "the", "invoice", "covers", "payment", "is", "due"] {
            assert!(held.contains(&want), "the merged page lost {want:?}: {held:?}");
        }
    }

    /// A tall heading over two body lines, as the first read has them.
    fn page_with_a_heading(heading: &[BoxedWord<'_>]) -> String {
        hocr_boxes(&[
            ([10, 10, 610, 80], heading),
            (
                [10, 100, 210, 130],
                &[
                    ("charlie", [10, 100, 100, 130], 40),
                    ("delta", [110, 100, 210, 130], 40),
                ],
            ),
            (
                [10, 140, 210, 170],
                &[("echo", [10, 140, 100, 170], 40), ("foxtrot", [110, 140, 210, 170], 40)],
            ),
        ])
    }

    #[test]
    fn a_surer_second_reading_changes_no_box_of_a_display_line_or_of_a_body_line() {
        let first = page_with_a_heading(&[("Annual", [10, 10, 300, 80], 60), ("Report", [320, 10, 610, 80], 60)]);
        let second = hocr_boxes(&[
            (
                [10, 10, 610, 80],
                &[("Annual", [10, 10, 300, 80], 60), ("Rcport", [320, 10, 610, 80], 95)],
            ),
            (
                [10, 100, 330, 130],
                &[
                    ("charlie", [10, 100, 100, 130], 90),
                    ("delto", [110, 100, 210, 130], 90),
                    ("golf", [220, 100, 330, 130], 90),
                ],
            ),
        ]);
        let first_text = "Annual Report\n\ncharlie delta\n\necho foxtrot";
        let merged = merge_reads(&first, &second, None, 0, first_text).expect("the second read adds golf");
        assert_eq!(merged.text, "Annual Report\n\ncharlie delta golf\n\necho foxtrot");
    }

    #[test]
    fn a_place_with_a_display_line_stays_a_first_read_line_for_the_heading_map() {
        let first = page_with_a_heading(&[("Annual", [10, 10, 300, 80], 40)]);
        let second = hocr_boxes(&[(
            [10, 10, 610, 80],
            &[("Annual", [10, 10, 300, 80], 95), ("Report", [320, 10, 610, 80], 95)],
        )]);
        let first_text = "Annual\n\ncharlie delta\n\necho foxtrot";
        let merged = merge_reads(&first, &second, None, 0, first_text).expect("the second read adds Report");
        let heading = &merged.document.elements[0];
        assert_eq!(heading.text, "Annual Report");
        let counted = heading
            .attributes
            .as_ref()
            .and_then(|attributes| attributes.get(OCR_HEADING_TEXT_ATTRIBUTE))
            .map(String::as_str);
        assert_eq!(
            counted,
            Some("Annual"),
            "the heading keeps the font mass of the first read"
        );
    }

    #[test]
    fn a_fragment_inside_the_better_reading_joins_its_row_in_place() {
        let first = hocr_boxes(&[([340, 105, 380, 125], &[("xq", [340, 105, 380, 125], 20)])]);
        let second = hocr_boxes(&[(
            [100, 100, 700, 130],
            &[
                ("the", [100, 100, 180, 130], 90),
                ("council", [200, 100, 320, 130], 90),
                ("voted", [400, 100, 500, 130], 90),
                ("tonight", [520, 100, 620, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "xq").expect("the second read holds the row");
        assert_eq!(words_of(&merged.text), ["the", "council", "xq", "voted", "tonight"]);
    }

    #[test]
    fn at_equal_worth_the_first_read_is_the_skeleton() {
        let first = hocr_boxes(&[(
            [200, 100, 700, 130],
            &[
                ("councii", [200, 100, 320, 130], 90),
                ("tonight", [600, 100, 700, 130], 90),
            ],
        )]);
        let second = hocr_boxes(&[(
            [200, 100, 440, 130],
            &[
                ("council", [200, 100, 320, 130], 90),
                ("voted", [340, 100, 440, 130], 90),
            ],
        )]);
        let merged = merge_reads(&first, &second, None, 0, "councii tonight").expect("the second read adds a word");
        assert_eq!(
            merged.text, "councii voted tonight",
            "one row, the line of the first read"
        );
    }

    #[test]
    fn a_merge_that_lacks_a_word_of_the_second_read_keeps_the_first_read() {
        // The second read holds "echo" twice at one box, and the merge puts it on the page once.
        let first = hocr_boxes(&[(
            [100, 100, 320, 130],
            &[("alpha", [100, 100, 200, 130], 90), ("bravo", [220, 100, 320, 130], 90)],
        )]);
        let second = |times: usize| {
            let mut words = vec![("alpha", [100, 100, 200, 130], 90)];
            words.resize(1 + times, ("echo", [340, 100, 440, 130], 40));
            hocr_boxes(&[([100, 100, 440, 130], &words)])
        };
        let first_text = "alpha bravo";
        assert!(merge_reads(&first, &second(1), None, 0, first_text).is_some());
        assert!(merge_reads(&first, &second(2), None, 0, first_text).is_none());
    }

    #[test]
    fn a_merge_that_lacks_a_word_of_the_first_reads_text_keeps_the_first_read() {
        let first = hocr_boxes(&[([100, 100, 200, 130], &[("alpha", [100, 100, 200, 130], 90)])]);
        let second = hocr_boxes(&[(
            [100, 100, 400, 130],
            &[("alpha", [100, 100, 200, 130], 90), ("echo", [220, 100, 320, 130], 90)],
        )]);
        assert!(merge_reads(&first, &second, None, 0, "alpha ghost").is_none());
        assert!(merge_reads(&first, &second, None, 0, "alpha").is_some());
    }

    #[test]
    fn a_word_with_no_ascender_or_descender_joins_its_line_in_serif_proportions() {
        // The ascender, the descender and the x-height of a sans-serif face and of two serif faces.
        for (ascender, descender, x_height) in [(36, 10, 26), (34, 11, 22), (35, 12, 20)] {
            let base = 100 + ascender;
            let (low, mid) = (base + descender, base - x_height);
            let line = |some: &[BoxedWord<'_>], conf: u32| {
                let mut words = vec![
                    ("The", [100, 100, 170, base], conf),
                    ("glyph", [190, 100, 300, low], conf),
                    ("jumps", [320, 100, 430, low], conf),
                    ("over", [450, mid, 530, base], conf),
                ];
                words.extend_from_slice(some);
                words.push(("moon", [660, mid, 750, base], conf));
                hocr_boxes(&[([100, 100, 750, low], &words)])
            };
            let first = line(&[], 90);
            let second = line(&[("some", [550, mid, 640, base], 60)], 60);
            let merged = merge_reads(&first, &second, None, 0, "The glyph jumps over moon")
                .expect("the second read adds a word");
            assert_eq!(merged.text, "The glyph jumps over some moon", "x-height {x_height}");
        }
    }

    #[test]
    fn a_word_joins_its_own_line_on_a_page_scanned_at_a_slope() {
        // Two lines of ten words, 30 tall and 45 apart, over 2,000 of width.
        let names = [
            [
                "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliett",
            ],
            [
                "kilo", "lima", "mike", "november", "oscar", "papa", "quebec", "romeo", "sierra", "tango",
            ],
        ];
        for degrees in [-8.0_f64, -5.0, -3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 5.0, 8.0] {
            let read = |conf: u32, missing: Option<(usize, usize)>| {
                let mut lines = Vec::new();
                for (row, names) in names.iter().enumerate() {
                    let mut words = Vec::new();
                    for (slot, &name) in names.iter().enumerate() {
                        if missing != Some((row, slot)) {
                            let left = 100 + 200 * slot as u32;
                            let shift = f64::from(left) * degrees.to_radians().tan();
                            let top = (400.0 + 45.0 * row as f64 + shift).round() as u32;
                            words.push((name, [left, top, left + 180, top + 30], conf));
                        }
                    }
                    let top = words.iter().map(|word| word.1[1]).min().expect("the line has words");
                    let bottom = words.iter().map(|word| word.1[3]).max().expect("the line has words");
                    lines.push(([words[0].1[0], top, words[words.len() - 1].1[2], bottom], words));
                }
                let boxed: Vec<_> = lines.iter().map(|(bbox, words)| (*bbox, words.as_slice())).collect();
                hocr_boxes(&boxed)
            };
            let whole = names.map(|names| names.join(" ")).join("\n\n");
            for missing in (0..2).flat_map(|row| (0..10).map(move |slot| (row, slot))) {
                let gone = names[missing.0][missing.1];
                let first_text = whole.replace(gone, "");
                let merged = merge_reads(&read(90, Some(missing)), &read(40, None), None, 0, &first_text)
                    .expect("the second read adds a word");
                assert_eq!(merged.text, whole, "{gone} at {degrees} degrees");
            }
        }
    }

    #[test]
    fn a_word_joins_a_line_that_begins_with_a_tall_initial() {
        let line = |some: &[BoxedWord<'_>], conf: u32| {
            let mut words = vec![
                ("W", [100, 100, 180, 190], conf),
                ("hen", [190, 100, 260, 130], conf),
                ("rain", [280, 100, 360, 130], conf),
            ];
            words.extend_from_slice(some);
            words.push(("falls", [500, 100, 600, 130], conf));
            hocr_boxes(&[([100, 100, 600, 190], &words)])
        };
        let second = line(&[("heavy", [380, 100, 480, 130], 40)], 40);
        let merged =
            merge_reads(&line(&[], 90), &second, None, 0, "W hen rain falls").expect("the second read adds a word");
        assert_eq!(merged.text, "W hen rain heavy falls");
    }

    #[test]
    fn a_line_read_right_to_left_keeps_its_order_when_a_word_joins_it() {
        let words = [
            ("\u{5e9}\u{5dc}\u{5d5}\u{5dd}", [520, 100, 620, 130], 90),
            ("\u{5e2}\u{5d5}\u{5dc}\u{5dd}", [400, 100, 500, 130], 90),
            ("\u{5d8}\u{5d5}\u{5d1}", [280, 100, 380, 130], 90),
            ("\u{5de}\u{5d0}\u{5d5}\u{5d3}", [160, 100, 260, 130], 90),
        ];
        let text = |words: &[BoxedWord<'_>]| words.iter().map(|word| word.0).collect::<Vec<_>>().join(" ");
        // The first read is worth more, so it gives the line and the missing word joins it.
        let all = hocr_boxes(&[([160, 100, 620, 130], &words.map(|(text, bbox, _)| (text, bbox, 40)))]);
        for missing in 0..4 {
            let mut held = words.to_vec();
            held.remove(missing);
            let first = hocr_boxes(&[([held[2].1[0], 100, 620, 130], &held)]);
            let merged = merge_reads(&first, &all, None, 0, &text(&held)).expect("the second read adds a word");
            assert_eq!(merged.text, text(&words), "word {missing} joined");
        }
    }

    fn line_elements(elements: &[OcrElement]) -> Vec<&str> {
        elements
            .iter()
            .filter(|element| element.level == crate::types::OcrElementLevel::Line)
            .map(|element| element.text.as_str())
            .collect()
    }

    #[test]
    fn the_line_elements_of_a_merged_page_are_the_lines_that_the_page_prints() {
        let first = hocr_boxes(&[
            (
                [100, 100, 320, 130],
                &[("alpha", [100, 100, 200, 130], 90), ("bravo", [220, 100, 320, 130], 90)],
            ),
            ([100, 300, 200, 330], &[("delta", [100, 300, 200, 330], 90)]),
        ]);
        let second = hocr_boxes(&[
            (
                [100, 100, 440, 130],
                &[
                    ("alpha", [100, 100, 200, 130], 90),
                    ("bravo", [220, 100, 320, 130], 90),
                    ("charlie", [340, 100, 440, 130], 90),
                ],
            ),
            ([100, 200, 200, 230], &[("echo", [100, 200, 200, 230], 90)]),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo\ndelta").expect("the second read adds words");
        let elements = page_elements::page_elements(Vec::new(), &merged.lines, 0, 0.0);
        let printed: Vec<&str> = merged.text.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(printed, ["alpha bravo charlie", "echo", "delta"]);
        assert_eq!(line_elements(&elements), printed);
    }

    #[test]
    fn a_first_read_line_that_the_filter_drops_keeps_its_element_on_a_merged_page() {
        let first = hocr(&[
            ([10, 10, 210, 40], 20, "zzqx zzqy zzqz"),
            ([10, 100, 210, 130], 90, "alpha bravo"),
        ]);
        let second = hocr(&[([10, 100, 330, 130], 90, "alpha bravo charlie")]);
        let filter = DictionaryLineFilter {
            is_valid_word: &|word| Some(!word.starts_with("zz")),
            max_invalid_ratio: 0.5,
        };
        let merged =
            merge_reads(&first, &second, Some(&filter), 0, "alpha bravo").expect("the second read adds a word");
        assert!(!merged.text.contains("zzqx"), "{:?}", merged.text);
        let elements = page_elements::page_elements(Vec::new(), &merged.lines, 0, 0.0);
        assert!(
            line_elements(&elements).contains(&"zzqx zzqy zzqz"),
            "a later read must know that the page dropped the line: {:?}",
            line_elements(&elements)
        );
    }

    /// The page a merged read becomes once its single table is known, as the processor rebuilds it.
    fn rebuilt_page(
        first: &str,
        second: &str,
        first_text: &str,
        cells: Vec<Vec<String>>,
        table_box: (u32, u32, u32, u32),
    ) -> super::super::PageAssembly {
        let filter = DictionaryLineFilter {
            is_valid_word: &|_| None,
            max_invalid_ratio: 1.0,
        };
        let inputs = merge_inputs(first, second, first_text, false);
        rebuilt_page_filtered(&inputs, cells, table_box, &filter, &[])
    }

    fn merge_inputs(first: &str, second: &str, first_text: &str, markdown: bool) -> MergeInputs {
        MergeInputs {
            first_hocr: first.to_owned(),
            second_hocr: second.to_owned(),
            first_text: first_text.to_owned(),
            page_offset: 0,
            markdown,
            first_filtered: false,
            lines: Vec::new(),
            min_confidence: 0.0,
        }
    }

    /// The same page with a dictionary line filter, which a markdown read applies, and the words of the
    /// rejected table regions, which the filter must not drop.
    fn rebuilt_page_filtered(
        inputs: &MergeInputs,
        cells: Vec<Vec<String>>,
        table_box: (u32, u32, u32, u32),
        filter: &DictionaryLineFilter<'_>,
        rejected: &[Vec<crate::table_core::HocrWord>],
    ) -> super::super::PageAssembly {
        rebuilt_page_with_tables(inputs, vec![(cells, table_box)], filter, rejected)
    }

    /// The cells and the box of one table.
    type TableSpec = (Vec<Vec<String>>, (u32, u32, u32, u32));

    /// The same page with any number of tables.
    fn rebuilt_page_with_tables(
        inputs: &MergeInputs,
        tables: Vec<TableSpec>,
        filter: &DictionaryLineFilter<'_>,
        rejected: &[Vec<crate::table_core::HocrWord>],
    ) -> super::super::PageAssembly {
        let mut page = super::super::PageAssembly {
            content: String::new(),
            mime_type: "text/plain".to_owned(),
            metadata: HashMap::new(),
            tables: tables
                .into_iter()
                .map(|(cells, (left, top, right, bottom))| crate::types::OcrTable {
                    markdown: String::new(),
                    cells,
                    page_number: 1,
                    bounding_box: Some(crate::types::OcrTableBoundingBox {
                        left,
                        top,
                        right,
                        bottom,
                    }),
                })
                .collect(),
            ocr_elements: Some(Vec::new()),
            hocr_document: None,
            retained_hocr_read: None,
        };
        assert!(super::super::rebuild_merged_page(&mut page, inputs, filter, rejected));
        page
    }

    /// The two words of the heading line, as the one rejected table region of the page holds them.
    fn heading_words() -> Vec<Vec<crate::table_core::HocrWord>> {
        let word = |text: &str, left: u32| crate::table_core::HocrWord {
            text: text.to_owned(),
            left,
            top: 10,
            width: 98,
            height: 30,
            confidence: 40.0,
        };
        vec![vec![word("zzqx", 10), word("zzqy", 110)]]
    }

    fn element_texts(page: &super::super::PageAssembly) -> Vec<&str> {
        page.hocr_document
            .as_ref()
            .expect("the rebuilt page holds the merged document")
            .elements
            .iter()
            .map(|element| element.text.as_str())
            .collect()
    }

    #[test]
    fn a_line_inside_the_table_box_that_the_cells_do_not_hold_stays_on_the_rebuilt_page() {
        let first_lines = [
            ([10, 10, 210, 40], 40, "CONTENTS"),
            ([10, 100, 210, 130], 40, "alpha 12"),
            ([10, 200, 210, 230], 40, "bravo 34"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([12, 12, 212, 42], 40, "CONTENTS"),
            ([12, 102, 212, 132], 90, "alpha 12"),
            ([12, 202, 212, 232], 90, "bravo 34"),
        ]);
        let cells = vec![
            vec!["alpha".to_owned(), "12".to_owned()],
            vec!["bravo".to_owned(), "34".to_owned()],
        ];
        let page = rebuilt_page(&first, &second, &text_of(&first_lines), cells, (0, 0, 300, 260));
        let texts = element_texts(&page);
        assert!(texts.contains(&"CONTENTS"), "the heading is in no cell: {texts:?}");
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("alpha") || text.contains("bravo")),
            "the rows the table carries are not on the page twice: {texts:?}"
        );
        assert_eq!(page.content, "", "with a table, the text of the page stays as it was");
    }

    #[test]
    fn a_line_the_cells_hold_in_full_leaves_the_rebuilt_page_to_the_table() {
        let first_lines = [
            ([10, 100, 210, 130], 90, "alpha 12"),
            ([10, 200, 210, 230], 90, "bravo 34"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([12, 102, 212, 132], 95, "alpha 12"),
            ([12, 202, 212, 232], 95, "bravo 34"),
        ]);
        // The cells hold every word of the box, but no row equals the first line.
        let cells = vec![
            vec!["alpha".to_owned()],
            vec!["12".to_owned()],
            vec!["bravo".to_owned(), "34".to_owned()],
        ];
        let page = rebuilt_page(&first, &second, &text_of(&first_lines), cells, (0, 0, 300, 260));
        assert_eq!(
            element_texts(&page),
            Vec::<&str>::new(),
            "the cells hold every word of the box, so no line stays beside the table"
        );
        assert!(
            page.hocr_document.as_ref().expect("merged").ocr_text_claimed_by_tables,
            "the empty page says that its table claims its text"
        );
    }

    #[test]
    fn an_empty_rebuilt_page_whose_table_took_no_line_does_not_say_that_the_table_claims_its_text() {
        // Every word of either read stays on the page, so only two reads without a line leave it empty.
        let cells = vec![vec!["zulu".to_owned()]];
        let page = rebuilt_page(&hocr(&[]), &hocr(&[]), "", cells, (0, 0, 700, 200));
        assert_eq!(element_texts(&page), Vec::<&str>::new(), "no line is on the page");
        assert!(
            !page.hocr_document.as_ref().expect("merged").ocr_text_claimed_by_tables,
            "the table holds no word of the page, so it does not claim the text"
        );
    }

    /// One line of a read: its box, its confidence and its words.
    type ReadLine<'a> = ([u32; 4], u32, &'a str);

    /// The lines beside a table with the box (0, 0, 500, 900), and whether the page says that its
    /// tables claim all of its text. A line under the table, which only the second read reads whole,
    /// makes the page a merged page.
    fn lines_beside_table(first: &[ReadLine<'_>], second: &[ReadLine<'_>], rows: &[&[&str]]) -> (Vec<String>, bool) {
        let mut first = first.to_vec();
        first.push(([600, 950, 700, 980], 20, "zulu"));
        let mut second = second.to_vec();
        second.push(([600, 950, 700, 980], 95, "zulu yankee"));
        let cells = rows
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
            .collect();
        let page = rebuilt_page(&hocr(&first), &hocr(&second), &text_of(&first), cells, (0, 0, 500, 900));
        let mark = page.hocr_document.as_ref().expect("merged").ocr_text_claimed_by_tables;
        let mut texts: Vec<String> = element_texts(&page).into_iter().map(str::to_owned).collect();
        assert_eq!(
            texts.pop().as_deref(),
            Some("zulu yankee"),
            "the line under the table stays"
        );
        (texts, mark)
    }

    const ROWS: &[&[&str]] = &[&["alpha", "12"], &["bravo", "34"]];

    #[test]
    fn a_heading_stays_when_the_cells_hold_more_words_than_the_box() {
        let lines = [
            ([10, 10, 410, 40], 60, "CONTENTS"),
            ([10, 100, 410, 130], 60, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let rows: &[&[&str]] = &[&["alpha", "12"], &["bravo", "34"], &["kilo", "lima"]];
        assert_eq!(lines_beside_table(&lines, &lines, rows).0, ["CONTENTS"]);
    }

    #[test]
    fn a_held_line_leaves_a_page_whose_first_text_has_a_word_that_no_line_holds() {
        let first_lines = [
            ([10, 10, 410, 40], 60, "CONTENTS"),
            ([10, 100, 410, 130], 60, "12 alpha"),
            ([10, 200, 410, 230], 60, "bravo 34"),
            ([600, 950, 700, 980], 20, "zulu"),
        ];
        let mut second_lines = first_lines;
        second_lines[3] = ([600, 950, 700, 980], 95, "zulu yankee");
        let cells = ROWS
            .iter()
            .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
            .collect();
        let first_text = format!("{}\n\nghostword", text_of(&first_lines));
        let page = rebuilt_page(
            &hocr(&first_lines),
            &hocr(&second_lines),
            &first_text,
            cells,
            (0, 0, 500, 900),
        );
        assert_eq!(element_texts(&page), ["CONTENTS", "zulu yankee"]);
    }

    #[test]
    fn a_row_is_paid_for_before_a_heading_that_repeats_one_of_its_words() {
        let lines = [
            ([10, 10, 410, 40], 60, "alpha"),
            ([10, 100, 410, 130], 60, "12 alpha"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&lines, &lines, ROWS).0, ["alpha"]);
    }

    #[test]
    fn a_cell_word_pays_for_one_line_only() {
        let lines = [
            ([10, 100, 410, 130], 60, "alpha 12"),
            ([10, 150, 410, 180], 60, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&lines, &lines, ROWS).0, ["alpha 12"]);
    }

    #[test]
    fn a_line_with_one_word_that_the_cells_lack_stays_whole() {
        let lines = [
            ([10, 100, 410, 130], 60, "alpha 12 pending"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&lines, &lines, ROWS).0, ["alpha 12 pending"]);
    }

    #[test]
    fn a_value_whose_sign_the_cells_lost_stays_on_the_page() {
        let lines = [
            ([10, 100, 410, 130], 60, "alpha -100"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let rows: &[&[&str]] = &[&["alpha", "100"], &["bravo", "34"]];
        assert_eq!(lines_beside_table(&lines, &lines, rows).0, ["alpha -100"]);
    }

    #[test]
    fn a_line_outside_the_box_stays_and_the_cells_do_not_pay_for_it() {
        let lines = [
            ([10, 100, 410, 130], 60, "a1pha l2"),
            ([10, 200, 410, 230], 60, "bravo 34"),
            ([10, 940, 300, 970], 60, "alpha 12"),
        ];
        assert_eq!(lines_beside_table(&lines, &lines, ROWS).0, ["a1pha l2", "alpha 12"]);
    }

    #[test]
    fn a_line_of_rule_marks_leaves_with_the_table() {
        let lines = [
            ([10, 60, 410, 90], 60, "| _"),
            ([10, 100, 410, 130], 60, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&lines, &lines, ROWS).0, Vec::<String>::new());
    }

    #[test]
    fn a_reworded_line_is_judged_by_the_words_the_page_prints() {
        let first = [
            ([10, 100, 277, 130], 20, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let second = [
            ([10, 100, 410, 130], 95, "alpha 12 pending"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&first, &second, ROWS).0, ["alpha 12 pending"]);
    }

    #[test]
    fn a_joined_word_does_not_keep_a_row_that_the_cells_hold() {
        let first = [
            ([10, 100, 277, 130], 95, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let second = [
            ([10, 100, 410, 130], 20, "alpha 12 pending"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(
            lines_beside_table(&first, &second, ROWS),
            (vec!["pending".to_owned()], false),
            "the row leaves, and the word that no cell holds stays"
        );
    }

    #[test]
    fn of_two_joined_words_the_one_that_a_cell_holds_leaves_with_the_row() {
        let first = [
            ([10, 100, 210, 130], 95, "alpha 12"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let second = [
            ([10, 100, 410, 130], 20, "alpha 12 kilo pending"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let rows: &[&[&str]] = &[&["alpha", "12"], &["bravo", "34"], &["kilo", ""]];
        assert_eq!(lines_beside_table(&first, &second, rows).0, ["pending"]);
    }

    #[test]
    fn a_row_with_a_word_of_its_own_that_the_cells_lack_stays_whole_with_its_joined_word() {
        let first = [
            ([10, 100, 277, 130], 95, "alpha 13"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        let second = [
            ([10, 100, 410, 130], 20, "alpha 13 pending"),
            ([10, 200, 410, 230], 60, "bravo 34"),
        ];
        assert_eq!(lines_beside_table(&first, &second, ROWS).0, ["alpha 13 pending"]);
    }

    #[test]
    fn a_line_that_only_the_second_read_has_is_judged_like_any_other() {
        let first = [([10, 100, 410, 130], 60, "alpha 12")];
        let second = [
            ([10, 100, 410, 130], 60, "alpha 12"),
            ([10, 200, 410, 230], 95, "bravo 34"),
            ([10, 300, 410, 330], 95, "remark"),
        ];
        assert_eq!(
            lines_beside_table(&first, &second, ROWS),
            (vec!["remark".to_owned()], false)
        );
    }

    /// Reads the top of a page twice, through the processor's own route.
    #[cfg(feature = "bundle-tessdata-eng")]
    fn read_twice(page: &[u8], tenths: u32) -> crate::types::OcrExtractionResult {
        use super::super::{ImageOcrPolicy, process_image_with_cache_and_policy};
        use crate::core::config::OutputFormat;

        let directory = tempfile::tempdir().unwrap();
        let eng = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
        std::fs::write(directory.path().join("eng.traineddata"), eng).unwrap();
        let page = image::load_from_memory(page).unwrap();
        let mut top = std::io::Cursor::new(Vec::new());
        page.crop_imm(0, 0, page.width(), page.height() * tenths / 10)
            .write_to(&mut top, image::ImageFormat::Png)
            .unwrap();
        let config = TesseractConfig {
            psm: SPARSE_SEGMENTATION_PSM,
            automatic_segmentation_retry: true,
            known_full_page_scan: true,
            output_format: "text".to_owned(),
            use_cache: false,
            tessdata_path: Some(directory.path().into()),
            ..Default::default()
        };
        process_image_with_cache_and_policy(
            top.get_ref(),
            &config,
            &crate::ocr::cache::OcrCache::new(Some(directory.path().join("cache"))).unwrap(),
            &crate::ocr::processor::api_pool::TesseractApiPool::new(),
            Some(OutputFormat::Plain),
            ImageOcrPolicy::Default,
        )
        .unwrap()
    }

    /// The heading of the invoice lies inside the box of the one table, and no cell holds it. The second
    /// read adds no word, so the page is the first read with its own text.
    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn a_page_read_twice_prints_its_heading_once_beside_its_table() {
        let result = read_twice(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/ocr/lone_quantity_invoice.png"
            )),
            6,
        );
        assert_eq!(result.tables.len(), 1);
        assert!(!result.tables[0].markdown.contains("INVOICE"));
        assert_eq!(result.content.matches("INVOICE").count(), 1);
    }

    /// The second read adds words to the calendar, so the page is rebuilt from both reads. A row that the
    /// one table holds is not printed again beside it. The row of the week days lies inside the box of the
    /// table too, but no cell holds its last word, so it stays.
    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn a_page_rebuilt_from_two_reads_prints_beside_its_table_only_what_no_cell_holds() {
        let result = read_twice(
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/ocr_color_calendar_2959.png"
            )),
            10,
        );
        assert_eq!(result.tables.len(), 1);
        assert!(result.tables[0].markdown.contains("| 23 | 24 | 25 |"));
        let document = result.internal_document.expect("the page is rebuilt from both reads");
        let count = |row: &str| document.elements.iter().filter(|element| element.text == row).count();
        assert_eq!(count("Monday Tuesday Wednesday Thursday Friday 21 22"), 1);
        assert_eq!(count("1:1 Orchard Office"), 1);
        assert_eq!((count("23"), count("24 25")), (0, 0));
    }

    #[test]
    fn a_heading_in_a_rejected_table_region_stays_on_a_markdown_rebuilt_page() {
        let first_lines = [
            ([10, 10, 210, 40], 40, "zzqx zzqy"),
            ([10, 100, 210, 130], 40, "alpha 12"),
            ([10, 200, 210, 230], 40, "bravo 34"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([10, 10, 210, 40], 40, "zzqx zzqy"),
            ([12, 102, 212, 132], 90, "alpha 12"),
            ([12, 202, 212, 232], 90, "bravo 34"),
        ]);
        let cells = vec![
            vec!["alpha".to_owned(), "12".to_owned()],
            vec!["bravo".to_owned(), "34".to_owned()],
        ];
        // The dictionary filter drops a line of invalid words, except the words of a rejected table region.
        let filter = DictionaryLineFilter {
            is_valid_word: &|word| Some(!word.starts_with("zz")),
            max_invalid_ratio: 0.5,
        };
        let rejected = heading_words();
        // The first read's text lacks the heading: its dictionary filter dropped the line, and the rejected
        // table region restores it.
        let inputs = merge_inputs(&first, &second, &text_of(&first_lines[1..]), true);
        let page = rebuilt_page_filtered(&inputs, cells, (0, 0, 300, 260), &filter, &rejected);
        let texts = element_texts(&page);
        assert!(
            texts.iter().any(|text| text.contains("zzqx")),
            "the protected words are in no cell and stay on the page: {texts:?}"
        );
    }

    #[test]
    fn each_of_two_tables_takes_only_the_lines_that_its_own_cells_hold() {
        let lines = |conf| {
            hocr(&[
                ([10, 10, 210, 40], conf, "CONTENTS"),
                ([10, 100, 210, 130], conf, "alpha 12"),
                ([10, 200, 210, 230], conf, "alpha 12"),
                ([10, 300, 210, 330], conf, "bravo 34"),
            ])
        };
        let tables = vec![
            (vec![vec!["alpha".to_owned(), "12".to_owned()]], (0, 0, 300, 140)),
            (vec![vec!["bravo".to_owned(), "34".to_owned()]], (0, 190, 300, 340)),
        ];
        let filter = DictionaryLineFilter {
            is_valid_word: &|_| None,
            max_invalid_ratio: 1.0,
        };
        let text = "CONTENTS\n\nalpha 12\n\nalpha 12\n\nbravo 34";
        let inputs = merge_inputs(&lines(40), &lines(90), text, false);
        let page = rebuilt_page_with_tables(&inputs, tables, &filter, &[]);
        assert_eq!(
            element_texts(&page),
            ["CONTENTS", "alpha 12"],
            "the heading and the row that the second table does not hold stay"
        );
    }

    #[test]
    fn two_tables_still_claim_their_lines_from_the_rebuilt_page() {
        let first_lines = [
            ([10, 10, 210, 40], 40, "zzqx zzqy"),
            ([10, 100, 210, 130], 40, "alpha 12"),
            ([10, 200, 210, 230], 40, "bravo 34"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([10, 10, 210, 40], 40, "zzqx zzqy"),
            ([12, 102, 212, 132], 90, "alpha 12"),
            ([12, 202, 212, 232], 90, "bravo 34"),
        ]);
        let tables = vec![
            (vec![vec!["alpha".to_owned(), "12".to_owned()]], (0, 90, 300, 140)),
            (vec![vec!["bravo".to_owned(), "34".to_owned()]], (0, 190, 300, 240)),
        ];
        let filter = DictionaryLineFilter {
            is_valid_word: &|word| Some(!word.starts_with("zz")),
            max_invalid_ratio: 0.5,
        };
        let rejected = heading_words();
        let inputs = merge_inputs(&first, &second, &text_of(&first_lines[1..]), true);
        let page = rebuilt_page_with_tables(&inputs, tables, &filter, &rejected);
        let texts = element_texts(&page);
        assert!(
            texts.iter().any(|text| text.contains("zzqx")),
            "the protected words stay on the page: {texts:?}"
        );
        let elements = page
            .ocr_elements
            .as_deref()
            .expect("the rebuilt page keeps its elements");
        assert!(
            line_elements(elements).iter().any(|text| text.contains("zzqx")),
            "the elements hold the protected words too: {:?}",
            line_elements(elements)
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("alpha") || text.contains("bravo")),
            "the lines the two tables hold leave the page: {texts:?}"
        );
    }
}
