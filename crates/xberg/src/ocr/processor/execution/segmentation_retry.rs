//! A second Tesseract read of a poor whole-page scan, merged with the first read inside the
//! processor (#3984).
//!
//! A whole-page scan is read in sparse-text mode first. That mode splits a dense, multi-column or
//! boxed layout into fragments, so a page whose first read is poor is read again in automatic
//! page segmentation, on a retry engine, from the thresholded image of the first engine. The two
//! hOCR reads are two readings of one page: the better reading of each place is kept, and the page
//! assembly runs once on the merged document.

use super::super::config::tesseract_variable_set;
use super::super::script_retry::{ModelSet, keep_left_to_right_phrases, reads_right_to_left};
use super::primary_output::Output;
use super::{
    DictionaryLineFilter, ModelContext, OcrError, RetryApiPools, RetryStage, TesseractAPI, TesseractConfig,
    flatten_hocr_elements_to_text, recognize_until_stop,
};
use crate::extractors::pdf::ocr::restored_row_budget::{Budget, holds, spend, word_counts as word_counts_of};
use crate::extractors::pdf::ocr::symbol_noise_lines::{is_symbol_noise_line, page_is_dominated_by_noise_lines};
use crate::ocr::hocr_parser::{
    HocrLineSummary, PositionedWord, WordReading, hocr_line_summaries, hocr_line_summaries_with_counts,
    parse_hocr_merge_lines,
};
use crate::table_core::HocrWord;
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OCR_HEADING_TEXT_ATTRIBUTE};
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

/// The table of a page: its box, the texts of its cells and the words that they were read from.
pub(super) type TableRead<'a> = (&'a BoundingBox, &'a [Vec<String>], &'a [HocrWord]);

/// What a second read needs from the page being read.
pub(super) struct Source<'a> {
    pub(super) api: &'a TesseractAPI,
    pub(super) config: &'a TesseractConfig,
    pub(super) models: &'a ModelContext,
    pub(super) pool: &'a RetryApiPools,
    pub(super) source_dpi: i32,
    pub(super) table_tsv: Option<&'a str>,
    pub(super) security_limits: &'a crate::security::SecurityLimits,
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
    pub(super) first_hocr: String,
    pub(super) second_hocr: String,
    first_text: String,
    page_offset: u32,
    markdown: bool,
    policy: MergePolicy,
    /// The dictionary line filter dropped a line of the first read. ~keep
    pub(super) first_filtered: bool,
}

#[derive(Debug, Clone, Copy)]
enum MergePolicy {
    RepairPoorRead,
    AttachMarkers,
}

/// What the second read of a page gave.
enum SecondRead {
    /// The page was not read again, or no place of the second read was better.
    Unused,
    /// The first read is poor, and the second read found no line of text.
    Blank,
    Merged(Box<(Merged, MergeInputs)>),
}

/// Merges the second read into `output` when the first read is poor and the second read gives a
/// better reading of at least one place. Any failure keeps the first read whole.
pub(super) fn apply(source: &Source<'_>, output: &mut Output, mean_text_conf: i32) {
    let (quality, poor) = assess_first_read(&output.raw_content, mean_text_conf);
    tracing::debug!(
        first_psm = source.config.psm,
        mean_confidence = mean_text_conf,
        quality,
        quality_threshold = RETRY_BELOW_QUALITY,
        poor,
        "evaluated first read for segmentation retry"
    );
    let markdown = source.config.output_format == "markdown";
    let first_filtered = output.dictionary_filtered_line_count > 0;
    let policy = if poor {
        MergePolicy::RepairPoorRead
    } else {
        MergePolicy::AttachMarkers
    };
    match read_and_merge(source, &output.raw_content, markdown, first_filtered, policy) {
        Ok(SecondRead::Merged(_)) if !poor && has_primary_table(source, output) => {}
        Ok(SecondRead::Merged(read)) => {
            let (merged, inputs) = *read;
            tracing::debug!(accepted = true, "finished segmentation retry");
            output.raw_content = merged.text;
            output.merged_tsv = Some(merged.tsv);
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
        Ok(SecondRead::Blank) => {
            tracing::debug!(accepted = false, blank = true, "finished segmentation retry");
            output.blank_second_read = true;
        }
        Ok(SecondRead::Unused) => tracing::debug!(accepted = false, "finished segmentation retry"),
        Err(error) => tracing::debug!(accepted = false, failed = true, %error, "finished segmentation retry"),
    }
}

// A merged page cannot send its mutated hOCR document to the first read's table proofs. ~keep
fn has_primary_table(source: &Source<'_>, output: &Output) -> bool {
    if output.hocr_for_tables.is_none() {
        return false;
    }
    let Some(tsv) = source
        .table_tsv
        .filter(|tsv| tsv.len() <= super::MAX_FRAGMENTED_HOCR_INPUT_BYTES)
    else {
        return true;
    };
    let Ok(words) = super::extract_table_words_from_tsv(tsv, source.config.table_min_confidence, &[]) else {
        return true;
    };
    if words.words.len() > super::MAX_FRAGMENTED_HOCR_WORDS {
        return true;
    }
    let regions = super::table_regions(&words);
    regions.iter().any(|region| {
        let (grid, _) = super::reconstruct_cleaned_table(&region.words, source.config);
        super::proves_a_table(&grid)
            || (regions.len() == 1
                && super::full_scan_table::recover(
                    tsv,
                    &output.raw_content,
                    &region.bounding_box(),
                    source.security_limits,
                )
                .is_some())
    })
}

/// The first read's quality score and whether it is below the bar or too short
/// to judge reliably.
fn assess_first_read(text: &str, mean_text_conf: i32) -> (f64, bool) {
    let words = text.split_whitespace().count() as u64;
    let confidence = (mean_text_conf >= 0).then(|| (f64::from(mean_text_conf) / 100.0, words));
    let cap = crate::text::quality_processor::confidence_cap(confidence);
    let quality = crate::text::quality_processor::capped_quality_score(text, None, cap);
    let poor = quality < RETRY_BELOW_QUALITY || alphabetic_words(text) < MIN_FIRST_READ_WORDS;
    (quality, poor)
}

fn engine_error(step: &str, error: impl std::fmt::Display) -> OcrError {
    OcrError::ProcessingFailed(format!("segmentation retry: {step}: {error}"))
}

/// The second read to merge, or what the page gave without a merge. A stopped read has no hOCR
/// and is not blank.
fn lines_to_merge(second_hocr: Option<String>, poor: bool) -> Result<String, SecondRead> {
    let second_hocr = second_hocr.ok_or(SecondRead::Unused)?;
    if poor && hocr_line_summaries(&second_hocr, None, None).is_empty() {
        return Err(SecondRead::Blank);
    }
    Ok(second_hocr)
}

fn read_and_merge(
    source: &Source<'_>,
    first_text: &str,
    markdown: bool,
    first_filtered: bool,
    policy: MergePolicy,
) -> Result<SecondRead, OcrError> {
    if crate::core::extractor::cacheability::ocr_stop_requested() {
        return Ok(SecondRead::Unused);
    }
    let first_hocr = source
        .api
        .get_hocr_text(0)
        .map_err(|error| engine_error("first hOCR", error))?;
    let poor = matches!(policy, MergePolicy::RepairPoorRead);
    let marker_candidate = !poor && first_read_may_lose_list_markers(&first_hocr);
    let retry = poor || marker_candidate;
    tracing::debug!(
        poor,
        marker_checked = !poor,
        marker_candidate,
        retry,
        "evaluated segmentation retry gate"
    );
    if !retry {
        return Ok(SecondRead::Unused);
    }
    let image = source
        .api
        .thresholded_image()
        .map_err(|error| engine_error("thresholded image", error))?;
    tracing::debug!(
        width = image.width(),
        height = image.height(),
        depth = image.depth(),
        "thresholded segmentation retry raster"
    );
    let languages: Vec<String> = source.config.language.split('+').map(str::to_owned).collect();
    let models = ModelSet::snapshot(source.models.directory.clone(), &languages, false)?;
    let second_hocr = source.pool.with_engine(
        RetryStage::Segmentation,
        &models,
        source.config.oem,
        tesseract_variable_set(source.config),
        |retry| {
            retry
                .set_page_seg_mode(TessPageSegMode::from_int(i32::from(AUTOMATIC_SEGMENTATION_PSM)))
                .map_err(|error| engine_error("mode", error))?;
            retry
                .set_image_2(&image)
                .map_err(|error| engine_error("image", error))?;
            retry
                .set_source_resolution(source.source_dpi)
                .map_err(|error| engine_error("resolution", error))?;
            tracing::debug!(
                attempted_psm = AUTOMATIC_SEGMENTATION_PSM,
                "attempting segmentation retry"
            );
            recognize_until_stop(retry).map_err(|error| engine_error("recognize", error))?;
            if crate::core::extractor::cacheability::ocr_stop_requested() {
                return Ok(None);
            }
            retry
                .get_hocr_text(0)
                .map(Some)
                .map_err(|error| engine_error("second hOCR", error))
        },
    )?;
    let second_hocr = match lines_to_merge(second_hocr, poor) {
        Ok(second_hocr) => second_hocr,
        Err(without_merge) => return Ok(without_merge),
    };
    let filter = markdown.then_some(source.dictionary_filter);
    let merged = merge_reads_with_policy(
        &first_hocr,
        &second_hocr,
        filter,
        source.config.page_number,
        first_text,
        policy,
    );
    Ok(merged.map_or(SecondRead::Unused, |merged| {
        let inputs = MergeInputs {
            first_hocr,
            second_hocr,
            first_text: first_text.to_owned(),
            page_offset: source.config.page_number,
            markdown,
            policy,
            first_filtered,
        };
        SecondRead::Merged(Box::new((merged, inputs)))
    }))
}

/// The merged document again, without the lines that the cells of the table hold and with the words of
/// the rejected table regions exempt from the dictionary line filter.
pub(super) fn rebuild_with_table(
    inputs: &MergeInputs,
    filter: &DictionaryLineFilter<'_>,
    table: Option<TableRead<'_>>,
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<(String, InternalDocument)> {
    let filter = inputs.markdown.then_some(filter);
    merge_reads_claiming(
        &inputs.first_hocr,
        &inputs.second_hocr,
        filter,
        inputs.page_offset,
        (&inputs.first_text, inputs.policy),
        table,
        protected,
    )
    .map(|merged| (merged.text, merged.document))
}

/// Takes the lines of both reads from a merged page with no table. They are there for the record of the
/// tables. Without them, the band pass of a margin-only page finds no redrawn row in a merged page. ~keep
pub(super) fn drop_lines_without_table(document: &mut InternalDocument, tables: &[crate::types::OcrTable]) {
    if tables.is_empty() {
        document.ocr_word_lines.clear();
    }
}

/// The text and the document of two merged reads, as the processor leaves them when it finds no table.
#[cfg(test)]
pub(crate) fn merged_page_without_table(
    first_hocr: &str,
    second_hocr: &str,
    first_text: &str,
) -> (String, InternalDocument) {
    let mut merged = merge_reads(first_hocr, second_hocr, None, 0, first_text).expect("the second read has more");
    drop_lines_without_table(&mut merged.document, &[]);
    (merged.text, merged.document)
}

/// The merged read: the text of the merged document, the document itself and the word table of its
/// lines in the TSV format of Tesseract.
#[derive(Debug)]
struct Merged {
    text: String,
    document: InternalDocument,
    tsv: String,
}

/// The words of the merged lines as a word table, one block for each line. The lines of the first
/// read keep their order, and a line of the second read goes before the first line of the first
/// read that lies below it. ~keep
fn merged_word_table(
    (first, keep_first): (&[Line], &HashSet<[u32; 4]>),
    (second, keep_second): (&[Line], &HashSet<[u32; 4]>),
    replacements: &HashMap<[u32; 4], Vec<WordReading>>,
) -> String {
    let mut lines: Vec<&[WordReading]> = Vec::new();
    let mut tops: Vec<f64> = Vec::new();
    for line in first.iter().filter(|line| keep_first.contains(&line.key)) {
        lines.push(replacements.get(&line.key).unwrap_or(&line.words));
        tops.push(line.top);
    }
    let mut placed: Vec<(f64, &[WordReading])> = second
        .iter()
        .filter(|line| keep_second.contains(&line.key))
        .map(|line| {
            let below = tops.iter().position(|top| *top > line.top);
            let order = below.map_or(f64::MAX, |position| position as f64 - 0.5);
            (order, line.words.as_slice())
        })
        .collect();
    placed.extend(
        lines
            .into_iter()
            .enumerate()
            .map(|(index, words)| (index as f64, words)),
    );
    placed.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut tsv =
        String::from("level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext");
    for (block, (_, words)) in placed.iter().enumerate() {
        for (index, word) in words.iter().enumerate() {
            let [left, top, right, bottom] = word.bbox;
            tsv.push_str(&format!(
                "\n5\t1\t{}\t1\t1\t{}\t{left}\t{top}\t{}\t{}\t{}\t{}",
                block + 1,
                index + 1,
                right.saturating_sub(left),
                bottom.saturating_sub(top),
                word.confidence,
                word.text.replace(['\t', '\n'], " "),
            ));
        }
    }
    tsv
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
        let mut heights: Vec<f64> = read.iter().map(|line| line.bottom - line.top).collect();
        heights.sort_by(f64::total_cmp);
        let median = heights.get(heights.len() / 2).copied().unwrap_or(0.0);
        self.bottom - self.top > DISPLAY_LINE_HEIGHT_RATIO * median
    }

    /// What the line is worth as a reading: its words that are letters and its leading list
    /// markers, weighted by confidence.
    fn worth(&self) -> f64 {
        (alphabetic_words(&self.text) + leading_list_marker_count(&self.text)) as f64 * self.confidence
    }
}

/// Words of two or more characters that are letters only.
fn alphabetic_words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| word.chars().nth(1).is_some() && word.chars().all(char::is_alphabetic))
        .count()
}

/// A list marker token at the start of a line: `a.`, `1.`, `A)` or `(a)`.
fn is_list_marker_token(token: &str) -> bool {
    let token = token.trim();
    if let Some(inner) = token.strip_prefix('(').and_then(|token| token.strip_suffix(')')) {
        return (inner.chars().count() == 1 && inner.chars().all(|character| character.is_ascii_alphabetic()))
            || (!inner.is_empty()
                && inner.chars().count() <= 3
                && inner.chars().all(|character| character.is_ascii_digit()));
    }
    let Some(last) = token.chars().last() else {
        return false;
    };
    if !matches!(last, '.' | ')' | ':') {
        return false;
    }
    let body = &token[..token.len() - last.len_utf8()];
    (body.chars().count() == 1 && body.chars().all(|character| character.is_ascii_alphabetic()))
        || (!body.is_empty() && body.chars().count() <= 3 && body.chars().all(|character| character.is_ascii_digit()))
}

/// The marker tokens at the start of `text`.
fn leading_list_marker_count(text: &str) -> usize {
    text.split_whitespace()
        .take_while(|token| is_list_marker_token(token))
        .count()
}

/// Whether the line is a detached bare marker such as PSM 11 reads beside a list item.
fn is_detached_marker_line(line: &Line) -> bool {
    let mut tokens = line.text.split_whitespace();
    let Some(token) = tokens.next() else {
        return false;
    };
    tokens.next().is_none() && (is_list_marker_token(token) || token.chars().count() == 1)
}

/// Whether a healthy page may be a list whose markers the sparse first read dropped or detached:
/// at least two lines share an indented left margin well inside the page's body margin.
fn first_read_may_lose_list_markers(hocr: &str) -> bool {
    const INDENT_LINE_HEIGHTS: f64 = 1.5;
    const INDENT_PAGE_WIDTH_SHARE: f64 = 0.04;
    const SAME_MARGIN_LINE_HEIGHTS: f64 = 0.5;
    let lines = hocr_line_summaries(hocr, None, None);
    let usable: Vec<_> = lines
        .iter()
        .filter(|line| {
            let [left, top, right, bottom] = line.bbox;
            !line.text.trim().is_empty() && right > left && bottom > top
        })
        .collect();
    if usable.len() < 3 {
        return false;
    }
    let mut heights: Vec<f64> = usable
        .iter()
        .map(|line| f64::from(line.bbox[3] - line.bbox[1]))
        .collect();
    heights.sort_by(f64::total_cmp);
    let median_height = heights[heights.len() / 2].max(1.0);
    let min_left = usable.iter().map(|line| line.bbox[0]).min().unwrap_or(0);
    let max_right = usable.iter().map(|line| line.bbox[2]).max().unwrap_or(min_left);
    let width = f64::from(max_right.saturating_sub(min_left));
    let threshold = (median_height * INDENT_LINE_HEIGHTS).max(width * INDENT_PAGE_WIDTH_SHARE);
    let indented: Vec<f64> = usable
        .iter()
        .map(|line| f64::from(line.bbox[0]))
        .filter(|left| *left > f64::from(min_left) + threshold)
        .collect();
    let tolerance = (median_height * SAME_MARGIN_LINE_HEIGHTS).max(1.0);
    indented.iter().any(|left| {
        indented
            .iter()
            .filter(|other| (*other - *left).abs() <= tolerance)
            .count()
            >= 2
    })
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

/// The better reading of a place: the second only when it holds every word the first holds there,
/// is worth more and has no more symbol-noise lines, so the merge never drops a word of the first
/// read and a tie keeps the first.
fn better_reading(place: &Place, first: &[Line], second: &[Line]) -> Reading {
    let worth = |lines: &[Line], ids: &[usize]| ids.iter().map(|&id| lines[id].worth()).sum::<f64>();
    let text = |lines: &[Line], ids: &[usize]| {
        ids.iter()
            .map(|&id| lines[id].text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let noise = |lines: &[Line], ids: &[usize]| ids.iter().filter(|&&id| is_symbol_noise_line(&lines[id].text)).count();
    let markers = |lines: &[Line], ids: &[usize]| -> usize {
        ids.iter().map(|&id| leading_list_marker_count(&lines[id].text)).sum()
    };
    if place.first.is_empty() {
        Reading::Second
    } else if place.second.is_empty()
        || !text_holds_every_word(&text(second, &place.second), &text(first, &place.first))
        || noise(second, &place.second) > noise(first, &place.first)
        || (worth(second, &place.second) <= worth(first, &place.first)
            && markers(second, &place.second) <= markers(first, &place.first))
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

/// A token with a digit counts whole, with its sign and decimal separator; any
/// other token counts as its runs of letters. Compare in lowercase, including
/// single characters.
fn word_keys(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split_whitespace().flat_map(|token| {
        let numeric = token.chars().any(char::is_numeric);
        let numeric_key = numeric.then(|| number_key(token));
        let words = token
            .split(|c: char| !c.is_alphanumeric())
            .filter(move |word| !numeric && !word.is_empty())
            .map(str::to_lowercase);
        numeric_key.into_iter().chain(words)
    })
}

fn word_counts(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for word in word_keys(text) {
        *counts.entry(word).or_default() += 1;
    }
    counts
}

/// A token with a digit, without the punctuation around it; a `|` is a table rule read as text. One
/// leading `.` or `,` is a decimal separator and stays; a run of them is a leader. ~keep
fn number_key(token: &str) -> String {
    let punctuation = |c| matches!(c, ';' | ':' | '!' | '?' | '(' | ')' | '[' | ']' | '"' | '\'' | '|');
    let token = token
        .trim_start_matches(punctuation)
        .trim_end_matches(|c| punctuation(c) || c == '.' || c == ',');
    let token = if token.starts_with("..") || token.starts_with(",,") {
        token.trim_start_matches(['.', ','])
    } else {
        token
    };
    token.to_lowercase()
}

/// Whether two readings are the same word of the page: the same letters and boxes that overlap by half.
fn words_coincide(a: &WordReading, b: &WordReading) -> bool {
    a.text.eq_ignore_ascii_case(&b.text) && word_boxes_coincide(a, b)
}

fn word_boxes_coincide(a: &WordReading, b: &WordReading) -> bool {
    let overlap = |lo: fn(&[u32; 4]) -> (u32, u32)| {
        let ((a0, a1), (b0, b1)) = (lo(&a.bbox), lo(&b.bbox));
        f64::from(a1.min(b1).saturating_sub(a0.max(b0)))
    };
    let (width, height) = (overlap(|r| (r[0], r[2])), overlap(|r| (r[1], r[3])));
    let area =
        |w: &WordReading| f64::from(w.bbox[2].saturating_sub(w.bbox[0]) * w.bbox[3].saturating_sub(w.bbox[1])).max(1.0);
    width * height >= MIN_ALIGNED_SHARE * area(a).min(area(b))
}

/// The first-read line with the nearest middle height among `candidates` whose row and column are
/// beside `word`; a word far off in another column is not joined to a line by height alone.
fn nearest_slot(first: &[Line], place: &Place, word: &WordReading, candidates: &[usize]) -> Option<usize> {
    let y = f64::from(word.bbox[1] + word.bbox[3]) / 2.0;
    candidates
        .iter()
        .copied()
        .filter(|&slot| {
            let line = &first[place.first[slot]];
            let beside = (line.left - f64::from(word.bbox[2]))
                .max(f64::from(word.bbox[0]) - line.right)
                .max(0.0);
            beside <= line.bottom - line.top
        })
        .min_by(|&a, &b| {
            let center = |slot: usize| {
                let line = &first[place.first[slot]];
                (line.top + line.bottom) / 2.0
            };
            (center(a) - y).abs().total_cmp(&(center(b) - y).abs())
        })
}

/// The body line of the place that a list marker belongs to: one that holds its middle, then one
/// that shares its word box, then the nearest body line on its row.
fn marker_slot(place: &Place, first: &[Line], word: &WordReading, body_slots: &[usize]) -> Option<usize> {
    let x = f64::from(word.bbox[0] + word.bbox[2]) / 2.0;
    let y = f64::from(word.bbox[1] + word.bbox[3]) / 2.0;
    let attach = |slot: usize| -> Option<f64> {
        let line = &first[place.first[slot]];
        let height = (line.bottom - line.top).max(1.0);
        if y < line.top - height * 0.25 || y > line.bottom + height * 0.25 {
            return None;
        }
        let gap = line.left - f64::from(word.bbox[2]);
        let limit = height * 2.0 + f64::from(word.bbox[2].saturating_sub(word.bbox[0]));
        (gap <= limit && gap >= -limit).then_some(gap.abs())
    };
    body_slots
        .iter()
        .copied()
        .find(|&slot| {
            let line = &first[place.first[slot]];
            x >= line.left && x <= line.right && y >= line.top && y <= line.bottom
        })
        .or_else(|| {
            body_slots.iter().copied().find(|&slot| {
                first[place.first[slot]]
                    .words
                    .iter()
                    .any(|known| words_coincide(known, word))
            })
        })
        .or_else(|| {
            body_slots
                .iter()
                .copied()
                .filter_map(|slot| attach(slot).map(|gap| (gap, slot)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, slot)| slot)
        })
}

/// The words of the second read of a place go into the first-read lines of the place. A word goes
/// to the line that holds its middle, else to the line with the nearest middle height. A first-read
/// line that gets no word has no entry and is dropped. A line whose new words read as symbol noise
/// where the first read's words did not keeps the first read's words.
fn reflow_place(
    place: &Place,
    first: &[Line],
    second: &[Line],
    replacements: &mut HashMap<[u32; 4], Vec<WordReading>>,
) {
    // Each word with the second-read line it comes from. ~keep
    let mut assigned: Vec<Vec<(usize, WordReading)>> = vec![Vec::new(); place.first.len()];
    let all_slots: Vec<usize> = (0..place.first.len()).collect();
    let body_slots: Vec<usize> = place
        .first
        .iter()
        .enumerate()
        .filter(|&(_, &id)| !is_detached_marker_line(&first[id]))
        .map(|(slot, _)| slot)
        .collect();
    for &second_id in &place.second {
        let markers = leading_list_marker_count(&second[second_id].text);
        for (word_index, word) in second[second_id].words.iter().enumerate() {
            let x = f64::from(word.bbox[0] + word.bbox[2]) / 2.0;
            let y = f64::from(word.bbox[1] + word.bbox[3]) / 2.0;
            let is_marker = word_index < markers;
            let holding = |slot: usize| {
                let line = &first[place.first[slot]];
                x >= line.left && x <= line.right && y >= line.top && y <= line.bottom
            };
            let same_word = place.first.iter().position(|&id| {
                (!is_marker || !is_detached_marker_line(&first[id]))
                    && first[id].words.iter().any(|known| words_coincide(known, word))
            });
            let slot = if is_marker {
                // A marker read to the left of the item line joins the nearest body line on its row,
                // never the bare marker line the first read split off. ~keep
                marker_slot(place, first, word, &body_slots)
                    .or_else(|| nearest_slot(first, place, word, &body_slots))
                    .or_else(|| nearest_slot(first, place, word, &all_slots))
            } else {
                same_word
                    .or_else(|| all_slots.iter().copied().find(|&slot| holding(slot)))
                    .or_else(|| nearest_slot(first, place, word, &all_slots))
            };
            if let Some(slot) = slot {
                assigned[slot].push((second_id, word.clone()));
            }
        }
    }
    for (slot, &id) in place.first.iter().enumerate() {
        let words = in_reading_order(&std::mem::take(&mut assigned[slot]));
        if words.is_empty() {
            continue;
        }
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

fn marker_prefix<'a>(line: &Line, proposed: &'a [WordReading]) -> Option<&'a WordReading> {
    let (marker, proposed_body) = proposed.split_first()?;
    let first = line.words.first()?;
    if is_list_marker_token(&first.text)
        || !is_list_marker_token(&marker.text)
        || !marker_body_matches(proposed_body, &line.words)
        || alphabetic_words(&line.text) == 0
    {
        return None;
    }
    marker_precedes(marker, line).then_some(marker)
}

/// Match each original word in place. On a long, identical line the other word boxes can establish
/// ownership even if one retry box is displaced. No retry body word is copied into the output.
fn marker_body_matches(proposed: &[WordReading], original: &[WordReading]) -> bool {
    const MIN_WORDS_FOR_ONE_DISPLACED_BOX: usize = 12;
    if proposed.len() != original.len() {
        return false;
    }
    let allowed_displacements = usize::from(original.len() >= MIN_WORDS_FOR_ONE_DISPLACED_BOX);
    let mut displacements = 0;
    for (after, before) in proposed.iter().zip(original) {
        if !after.text.eq_ignore_ascii_case(&before.text) {
            return false;
        }
        displacements += usize::from(!word_boxes_coincide(after, before));
        if displacements > allowed_displacements {
            return false;
        }
    }
    true
}

fn marker_precedes(marker: &WordReading, line: &Line) -> bool {
    let Some(first) = line.words.first() else {
        return false;
    };
    let [left, top, right, bottom] = marker.bbox;
    let [body_left, body_top, body_right, body_bottom] = first.bbox;
    let height = body_bottom.saturating_sub(body_top).max(1);
    let center = top.saturating_add(bottom.saturating_sub(top) / 2);
    let tolerance = height / 4;
    if center < body_top.saturating_sub(tolerance) || center > body_bottom.saturating_add(tolerance) {
        return false;
    }
    let max_gap = height.saturating_mul(2);
    if reads_right_to_left(line.words.iter().map(|word| (word.text.as_str(), word.bbox[0]))) {
        right > body_right && left >= body_right.saturating_sub(tolerance) && left.saturating_sub(body_right) <= max_gap
    } else {
        left < body_left && right <= body_left.saturating_add(tolerance) && body_left.saturating_sub(right) <= max_gap
    }
}

fn attach_place_markers(
    place: &Place,
    first: &[Line],
    second: &[Line],
    keep: &mut HashSet<[u32; 4]>,
    replacements: &mut HashMap<[u32; 4], Vec<WordReading>>,
) -> bool {
    let lines = || place.first.iter().map(|&id| &first[id]);
    keep.extend(lines().map(|line| line.key));
    if place.first.is_empty() || better_reading(place, first, second) != Reading::Second {
        return false;
    }
    let mut proposed = HashMap::new();
    reflow_place(place, first, second, &mut proposed);
    let mut attached = false;
    for line in lines() {
        let Some(marker) = proposed.get(&line.key).and_then(|words| marker_prefix(line, words)) else {
            continue;
        };
        let has_other_owner = lines().any(|candidate| {
            candidate.key != line.key && !is_detached_marker_line(candidate) && marker_precedes(marker, candidate)
        });
        if has_other_owner {
            continue;
        }
        let mut coincident = lines().filter_map(|candidate| match candidate.words.as_slice() {
            [word] if word_boxes_coincide(word, marker) => Some((candidate, word)),
            _ => None,
        });
        // A coincident lone glyph is ambiguous unless it repeats the marker's token. ~keep
        if let Some((bare, word)) = coincident.next()
            && (coincident.next().is_some()
                || word_counts(&word.text) != word_counts(&marker.text)
                || !keep.remove(&bare.key))
        {
            continue;
        }
        let mut words = Vec::with_capacity(line.words.len() + 1);
        words.push(marker.clone());
        words.extend_from_slice(&line.words);
        replacements.insert(line.key, words);
        attached = true;
    }
    attached
}

/// The words of one line, taken from one or more second-read lines. The words of a second-read line
/// keep its order, which is right to left for a right-to-left line. Pieces that lie side by side are
/// ordered in the direction of the words; pieces that share a horizontal extent keep the order of
/// the second read. ~keep
fn in_reading_order(assigned: &[(usize, WordReading)]) -> Vec<WordReading> {
    let mut pieces: Vec<(u32, u32, Vec<WordReading>)> = assigned
        .chunk_by(|(a, _), (b, _)| a == b)
        .map(|piece| {
            let left = piece.iter().map(|(_, word)| word.bbox[0]).min().unwrap_or(0);
            let right = piece.iter().map(|(_, word)| word.bbox[2]).max().unwrap_or(0);
            (left, right, piece.iter().map(|(_, word)| word.clone()).collect())
        })
        .collect();
    let mut across: Vec<(u32, u32)> = pieces.iter().map(|(left, right, _)| (*left, *right)).collect();
    across.sort_unstable();
    if across.windows(2).all(|pair| pair[0].1 <= pair[1].0) {
        pieces.sort_by_key(|(left, _, _)| *left);
        if reads_right_to_left(assigned.iter().map(|(_, word)| (word.text.as_str(), word.bbox[0]))) {
            pieces.reverse();
            keep_left_to_right_phrases(&mut pieces, |(_, _, words)| {
                words.first().map_or("", |word| word.text.as_str())
            });
        }
    }
    pieces.into_iter().flat_map(|(_, _, words)| words).collect()
}

/// Require every first-read word and preserve the body words' order within this
/// place. Other places (including independent second-only rows) stay eligible.
/// A detached list marker may deliberately move to the front of its item; it
/// still has to survive the occurrence check.
fn reflow_holds_first_words(place: &Place, first: &[Line], reflowed: &HashMap<[u32; 4], Vec<WordReading>>) -> bool {
    let first_text = place
        .first
        .iter()
        .map(|&id| first[id].text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let reflowed_text = place
        .first
        .iter()
        .filter_map(|&id| reflowed.get(&first[id].key))
        .flatten()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if !text_holds_every_word(&reflowed_text, &first_text) {
        return false;
    }
    let mut reflowed_words = word_keys(&reflowed_text);
    place
        .first
        .iter()
        .map(|&id| &first[id])
        .filter(|line| !(is_detached_marker_line(line) && is_list_marker_token(line.text.trim())))
        .flat_map(|line| word_keys(&line.text))
        .all(|word| reflowed_words.by_ref().any(|candidate| candidate == word))
}

/// Merges the two hOCR reads of one page place by place, or `None` when the first read stays: no
/// place is better read by the second, the merged text lacks a word of the first read's text, or
/// the merge tips a page that the first read keeps into symbol-noise dominance. The page decision
/// is the one the later noise prune asks, so a page the prune would then empty keeps its first read.
#[cfg(test)]
fn merge_reads(
    first_hocr: &str,
    second_hocr: &str,
    filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    first_text: &str,
) -> Option<Merged> {
    merge_reads_with_policy(
        first_hocr,
        second_hocr,
        filter,
        page_offset,
        first_text,
        MergePolicy::RepairPoorRead,
    )
}

fn merge_reads_with_policy(
    first_hocr: &str,
    second_hocr: &str,
    filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    first_text: &str,
    policy: MergePolicy,
) -> Option<Merged> {
    let merged = merge_reads_claiming(
        first_hocr,
        second_hocr,
        filter,
        page_offset,
        (first_text, policy),
        None,
        None,
    )?;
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
/// them. Every other line stays whole. The longest line goes first: a heading of one word would
/// otherwise spend the word of a row, and the row would stay beside the table. A word the mark
/// filter dropped from the cells costs them nothing. ~keep
///
/// Returns whether a line left.
fn claim_lines_held_by_cells(
    table: TableRead<'_>,
    first: (&[Line], &mut HashSet<[u32; 4]>),
    second: (&[Line], &mut HashSet<[u32; 4]>),
    replacements: &HashMap<[u32; 4], Vec<WordReading>>,
) -> bool {
    let (bbox, cells, removed) = table;
    let mut left = word_counts_of(cells.iter().flatten().map(String::as_str));
    let reads = [(first.0, Some(replacements)), (second.0, None)];
    let keeps = [first.1, second.1];
    let mut candidates: Vec<(usize, &Line, Budget)> = Vec::new();
    for (read, (lines, reworded)) in reads.into_iter().enumerate() {
        for line in lines
            .iter()
            .filter(|line| keeps[read].contains(&line.key) && line.is_centred_in(bbox))
        {
            let printed = reworded.and_then(|words| words.get(&line.key)).unwrap_or(&line.words);
            let mut tokens: Vec<&str> = printed.iter().map(|word| word.text.as_str()).collect();
            for mark in removed {
                let center_x = f64::from(mark.left) + f64::from(mark.width) / 2.0;
                let center_y = f64::from(mark.top) + f64::from(mark.height) / 2.0;
                let inside =
                    center_x >= line.left && center_x <= line.right && center_y >= line.top && center_y <= line.bottom;
                if inside && let Some(index) = tokens.iter().position(|token| *token == mark.text) {
                    tokens.remove(index);
                }
            }
            candidates.push((read, line, word_counts_of(tokens.into_iter())));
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
            claimed |= keeps[read].remove(&line.key);
        }
    }
    claimed
}

fn merge_reads_claiming(
    first_hocr: &str,
    second_hocr: &str,
    filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    (first_text, policy): (&str, MergePolicy),
    table: Option<TableRead<'_>>,
    protected: Option<&HashSet<PositionedWord>>,
) -> Option<Merged> {
    let first_read = hocr_line_summaries_with_counts(first_hocr, filter, protected);
    let first: Vec<Line> = first_read.lines.into_iter().map(|line| Line::from(&line)).collect();
    let second_read = hocr_line_summaries_with_counts(second_hocr, filter, protected);
    let second: Vec<Line> = second_read.lines.into_iter().map(|line| Line::from(&line)).collect();
    tracing::debug!(
        first_raw_lines = first_read.raw_lines,
        first_summaries = first.len(),
        first_dictionary_flagged = first_read.dictionary_flagged_lines,
        first_dictionary_kept_numerals = first_read.dictionary_kept_numeral_lines,
        second_raw_lines = second_read.raw_lines,
        second_summaries = second.len(),
        second_dictionary_flagged = second_read.dictionary_flagged_lines,
        second_dictionary_kept_numerals = second_read.dictionary_kept_numeral_lines,
        "counted segmentation retry lines"
    );
    let (mut keep_first, mut keep_second) = (HashSet::new(), HashSet::new());
    let mut replacements: HashMap<[u32; 4], Vec<WordReading>> = HashMap::new();
    let mut from_second = 0usize;
    let places = places(&first, &second);
    let place_count = places.len();
    for (place_index, place) in places.into_iter().enumerate() {
        let action = if matches!(policy, MergePolicy::AttachMarkers) {
            let attached = attach_place_markers(&place, &first, &second, &mut keep_first, &mut replacements);
            from_second += usize::from(attached);
            if attached { "attached_marker" } else { "kept_first" }
        } else {
            match better_reading(&place, &first, &second) {
                Reading::First => {
                    keep_first.extend(place.first.iter().map(|&id| first[id].key));
                    "kept_first"
                }
                Reading::Second if place.first.is_empty() => {
                    from_second += 1;
                    keep_second.extend(place.second.iter().map(|&id| second[id].key));
                    "added_second_only"
                }
                Reading::Second => {
                    let mut reflowed = HashMap::new();
                    reflow_place(&place, &first, &second, &mut reflowed);
                    if reflow_holds_first_words(&place, &first, &reflowed) {
                        from_second += 1;
                        keep_first.extend(
                            place
                                .first
                                .iter()
                                .map(|&id| first[id].key)
                                .filter(|key| reflowed.contains_key(key)),
                        );
                        replacements.extend(reflowed);
                        "reflowed_second"
                    } else {
                        keep_first.extend(place.first.iter().map(|&id| first[id].key));
                        "kept_first_after_reflow"
                    }
                }
            }
        };
        tracing::debug!(
            place_index,
            first_lines = place.first.len(),
            second_lines = place.second.len(),
            action,
            "decided segmentation merge place"
        );
    }
    tracing::debug!(
        place_count,
        places_using_second = from_second,
        retained_first_lines = keep_first.len(),
        added_second_lines = keep_second.len(),
        reflowed_first_lines = replacements.len(),
        table_rebuild = table.is_some(),
        "assembled segmentation merge choices"
    );
    if from_second == 0 {
        return None;
    }
    let parse = |hocr: &str, keep: &HashSet<[u32; 4]>, replacements: Option<&HashMap<[u32; 4], Vec<WordReading>>>| {
        parse_hocr_merge_lines(hocr, filter, page_offset, keep, replacements, protected)
    };
    // The lines of the page before the table takes any: a claimed row leaves the text, not the read.
    // With a line that the dictionary filter judged, the list is not whole, and the page gets none. ~keep
    let unclaimed = [
        parse(first_hocr, &keep_first, Some(&replacements)),
        parse(second_hocr, &keep_second, None),
    ];
    let whole = unclaimed.iter().all(|read| read.dictionary_filtered_line_count == 0);
    let word_lines = unclaimed.into_iter().filter(|_| whole);
    let word_lines = word_lines.flat_map(|read| read.document.ocr_word_lines).collect();
    let claimed = table.is_some_and(|table| {
        claim_lines_held_by_cells(
            table,
            (&first, &mut keep_first),
            (&second, &mut keep_second),
            &replacements,
        )
    });
    let mut first_document = parse(first_hocr, &keep_first, Some(&replacements)).document;
    let second_document = parse(second_hocr, &keep_second, None).document;
    if !replacements.is_empty() {
        let unworded = parse(first_hocr, &keep_first, None).document;
        record_first_read_text(&mut first_document.elements, &unworded.elements);
    }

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
    document.ocr_word_lines = word_lines;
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
    // A word of the first read that no kept line holds stays with the first read. ~keep
    let tsv = merged_word_table((&first, &keep_first), (&second, &keep_second), &replacements);
    (table.is_some() || text_holds_every_word(&text, first_text)).then_some(Merged { text, document, tsv })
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

    fn marker_test_line(bbox: [u32; 4], confidence: f64, words: &[(&str, [u32; 4])]) -> Line {
        Line::from(&HocrLineSummary {
            bbox,
            text: words.iter().map(|(text, _)| *text).collect::<Vec<_>>().join(" "),
            confidence,
            words: words
                .iter()
                .map(|&(text, bbox)| WordReading {
                    bbox,
                    text: text.to_owned(),
                    confidence,
                })
                .collect(),
        })
    }

    fn rtl_marker_reads() -> (Line, Line) {
        let body = [("שלום", [210, 100, 310, 130]), ("עולם", [110, 100, 205, 130])];
        let first = marker_test_line([110, 100, 310, 130], 82.0, &body);
        let second = marker_test_line(
            [110, 100, 335, 130],
            95.0,
            &[("1.", [315, 100, 335, 130]), body[0], body[1]],
        );
        (first, second)
    }

    #[test]
    fn healthy_rtl_marker_retry_restores_the_marker_on_the_right() {
        let (first, second) = rtl_marker_reads();
        let mut keep = HashSet::new();
        let mut replacements = HashMap::new();
        let place = Place {
            first: vec![0],
            second: vec![0],
        };
        assert!(attach_place_markers(
            &place,
            std::slice::from_ref(&first),
            &[second],
            &mut keep,
            &mut replacements,
        ));
        let restored = &replacements[&first.key];
        assert_eq!(
            restored.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["1.", "שלום", "עולם"]
        );
        for (observed, original) in restored[1..].iter().zip(&first.words) {
            assert_eq!(observed.bbox, original.bbox);
            assert_eq!(observed.confidence, original.confidence);
        }
    }

    #[test]
    fn healthy_rtl_marker_retry_rejects_bad_placement_or_a_second_owner() {
        let (first, second) = rtl_marker_reads();
        for bbox in [[185, 100, 205, 130], [295, 100, 315, 130], [315, 142, 335, 172]] {
            let mut misplaced = second.words.clone();
            misplaced[0].bbox = bbox;
            assert!(marker_prefix(&first, &misplaced).is_none());
        }

        let other = marker_test_line(
            [10, 107, 295, 137],
            82.0,
            &[("בית", [225, 107, 295, 137]), ("פתוח", [10, 107, 85, 137])],
        );
        let place = Place {
            first: vec![0, 1],
            second: vec![0, 1],
        };
        let first = [first, other.clone()];
        let second = [second, other];
        assert_eq!(better_reading(&place, &first, &second), Reading::Second);
        let mut proposed = HashMap::new();
        reflow_place(&place, &first, &second, &mut proposed);
        assert!(marker_prefix(&first[0], &proposed[&first[0].key]).is_some());

        let mut keep = HashSet::new();
        let mut replacements = HashMap::new();
        assert!(!attach_place_markers(
            &place,
            &first,
            &second,
            &mut keep,
            &mut replacements,
        ));
        assert_eq!(keep, HashSet::from([first[0].key, first[1].key]));
        assert!(replacements.is_empty());
    }

    #[test]
    fn healthy_marker_prefix_requires_a_long_exact_body_for_one_displaced_box() {
        let body = "Members who lend a tool should return it before the end of Sunday";
        let hocr = hocr(&[([40, 20, 300, 30], 82, body)]);
        let original = Line::from(&hocr_line_summaries(&hocr, None, None)[0]);
        let mut marker = original.words[0].clone();
        marker.text = "e.".to_owned();
        marker.bbox = [25, 20, 37, 30];
        let exact: Vec<_> = std::iter::once(marker).chain(original.words.iter().cloned()).collect();

        let mut one_displaced = exact.clone();
        one_displaced[5].bbox = [115, 30, 130, 41];
        assert!(!word_boxes_coincide(&one_displaced[5], &original.words[4]));
        assert!(marker_prefix(&original, &one_displaced).is_some());

        let mut two_displaced = one_displaced.clone();
        two_displaced[6].bbox = [135, 30, 150, 41];
        assert!(marker_prefix(&original, &two_displaced).is_none());

        let mut changed_word = one_displaced.clone();
        changed_word[5].text.push('.');
        assert!(marker_prefix(&original, &changed_word).is_none());

        let mut repeated_on_another_line = exact;
        for word in &mut repeated_on_another_line[1..] {
            word.bbox[1] += 20;
            word.bbox[3] += 20;
        }
        assert!(marker_prefix(&original, &repeated_on_another_line).is_none());

        let short = &original.words[..4];
        let mut weak_short_match = short.to_vec();
        weak_short_match[2].bbox = [80, 31, 100, 40];
        assert!(!marker_body_matches(&weak_short_match, short));
    }

    #[test]
    fn healthy_marker_retry_rejects_leading_numbers_on_a_numeric_row() {
        let original = hocr(&[([40, 20, 100, 30], 82, "42 50,406")]);
        let retry = hocr(&[([10, 20, 100, 30], 95, "(42) 42 50,406")]);
        assert!(merge_reads(&original, &retry, None, 0, "42 50,406").is_some());
        assert!(
            merge_reads_with_policy(&original, &retry, None, 0, "42 50,406", MergePolicy::AttachMarkers,).is_none()
        );
    }

    #[test]
    fn healthy_marker_retry_refuses_conflicting_coincident_glyphs() {
        let read = hocr(&[([10, 20, 40, 30], 82, "a"), ([40, 20, 130, 30], 82, "I write notes")]);
        let retry = hocr(&[([10, 20, 130, 30], 95, "a. I write notes")]);
        let mut first: Vec<_> = hocr_line_summaries(&read, None, None).iter().map(Line::from).collect();
        let second: Vec<_> = hocr_line_summaries(&retry, None, None).iter().map(Line::from).collect();
        let place = Place {
            first: vec![0, 1],
            second: vec![0],
        };
        for glyph in [".", "?"] {
            first[0].text = glyph.into();
            first[0].words[0].text = glyph.into();
            assert_eq!(better_reading(&place, &first, &second), Reading::Second);
            let mut keep = HashSet::new();
            let mut replacements = HashMap::new();
            assert!(!attach_place_markers(
                &place,
                &first,
                &second,
                &mut keep,
                &mut replacements
            ));
            assert_eq!(keep, HashSet::from([first[0].key, first[1].key]));
            assert!(replacements.is_empty());
        }

        // A detached glyph outside the marker box is not evidence against the attachment.
        first[0].words[0].bbox = [100, 20, 128, 30];
        first[0].key = first[0].words[0].bbox;
        first[0].left = 100.0;
        first[0].right = 128.0;
        let mut keep = HashSet::new();
        let mut replacements = HashMap::new();
        assert!(attach_place_markers(
            &place,
            &first,
            &second,
            &mut keep,
            &mut replacements
        ));
        assert!(keep.contains(&first[0].key));
        let words = &replacements[&first[1].key];
        assert_eq!(
            words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>(),
            ["a.", "I", "write", "notes"]
        );
    }

    #[test]
    fn healthy_marker_retry_attaches_a_marker_without_reflowing_other_regions() {
        let original_lines = [
            ([10, 20, 40, 30], 82, "a"),
            ([40, 20, 100, 30], 82, "Water trees"),
            ([10, 60, 106, 70], 82, "Bridge paint 42 500"),
        ];
        let original = hocr(&original_lines);
        let retry = hocr(&[
            ([10, 20, 100, 30], 95, "a. Water trees"),
            ([10, 60, 106, 70], 99, "Bridge paint 500 42"),
            ([10, 90, 106, 100], 99, "Another read"),
        ]);
        let first = text_of(&original_lines);
        let expected = "a. Water trees\n\nBridge paint 42 500";
        let merged = merge_reads_with_policy(&original, &retry, None, 0, &first, MergePolicy::AttachMarkers)
            .expect("a detached marker has one body owner");
        assert_eq!(merged.text, expected);
        for markdown in [false, true] {
            let mut inputs = merge_inputs(&original, &retry, &first, markdown);
            inputs.policy = MergePolicy::AttachMarkers;
            let filter = DictionaryLineFilter {
                is_valid_word: &|_| Some(true),
                max_invalid_ratio: 1.0,
            };
            let (text, _) = rebuild_with_table(&inputs, &filter, None, None).expect("settled marker policy rebuilds");
            assert_eq!(text, expected);
        }
        let first_body = "Water trees";
        let original = hocr(&[([40, 20, 100, 30], 82, first_body)]);
        let retry = hocr(&[([10, 20, 100, 30], 95, "1. Water trees")]);
        let merged = merge_reads_with_policy(&original, &retry, None, 0, first_body, MergePolicy::AttachMarkers)
            .expect("first read missed a valid marker");
        assert_eq!(merged.text, "1. Water trees");
    }

    #[test]
    fn list_markers_are_a_letter_or_number_with_a_mark() {
        for token in ["a.", "z.", "A)", "1.", "12.", "(a)", "(12)"] {
            assert!(is_list_marker_token(token), "{token} is a list mark");
        }
        for token in ["a", "1", ".a", "(a", "alpha.", "1.2", "()", "(ab)"] {
            assert!(!is_list_marker_token(token), "{token} is not a list mark");
        }
    }

    #[test]
    fn a_healthy_page_with_two_lines_at_an_indented_margin_may_hold_a_list() {
        let list = hocr(&[
            ([10, 10, 900, 40], 80, "The garden club keeps a shed"),
            ([100, 100, 900, 130], 80, "Water the young trees"),
            ([100, 200, 900, 230], 80, "Return every key"),
            ([10, 300, 900, 330], 80, "The keeper reads the list"),
        ]);
        assert!(first_read_may_lose_list_markers(&list));
        let prose = hocr(&[
            ([10, 10, 900, 40], 80, "The garden club keeps a shed"),
            ([10, 100, 900, 130], 80, "Water the young trees"),
            ([10, 200, 900, 230], 80, "Return every key"),
            ([10, 300, 900, 330], 80, "The keeper reads the list"),
        ]);
        assert!(!first_read_may_lose_list_markers(&prose));
    }

    #[test]
    fn a_second_read_that_prints_list_markers_takes_the_list_lines() {
        let first_lines = [
            ([10, 10, 900, 40], 80, "The garden club keeps a shed"),
            ([100, 100, 900, 130], 80, "Water the young trees"),
            ([100, 200, 900, 230], 80, "Return every key"),
            ([10, 300, 900, 330], 80, "The keeper reads the list"),
        ];
        let second_lines = [
            ([10, 10, 900, 40], 90, "The garden club keeps a shed"),
            ([70, 100, 900, 130], 90, "a. Water the young trees"),
            ([70, 200, 900, 230], 90, "b. Return every key"),
            ([10, 300, 900, 330], 90, "The keeper reads the list"),
        ];
        let merged = merge_reads(
            &hocr(&first_lines),
            &hocr(&second_lines),
            None,
            0,
            &text_of(&first_lines),
        )
        .expect("the marked list lines replace the first read");
        assert!(merged.text.contains("a. Water the young trees"), "{}", merged.text);
        assert!(merged.text.contains("b. Return every key"), "{}", merged.text);
    }

    #[test]
    fn a_detached_marker_line_of_the_first_read_joins_its_item_line() {
        let first = vec![
            line_of(
                [100, 100, 400, 130],
                &[
                    ("Water", [100, 100, 180, 130]),
                    ("the", [190, 100, 240, 130]),
                    ("trees", [250, 100, 400, 130]),
                ],
            ),
            line_of([70, 100, 85, 130], &[("d.", [70, 100, 85, 130])]),
        ];
        let second = vec![line_of(
            [70, 100, 400, 130],
            &[
                ("d.", [70, 100, 85, 130]),
                ("Water", [100, 100, 180, 130]),
                ("the", [190, 100, 240, 130]),
                ("trees", [250, 100, 400, 130]),
            ],
        )];
        let place = Place {
            first: vec![0, 1],
            second: vec![0],
        };
        let mut replacements = HashMap::new();
        reflow_place(&place, &first, &second, &mut replacements);
        let words: Vec<&str> = replacements[&first[0].key]
            .iter()
            .map(|word| word.text.as_str())
            .collect();
        assert_eq!(words, ["d.", "Water", "the", "trees"]);
        assert!(reflow_holds_first_words(&place, &first, &replacements));
        assert!(
            !replacements.contains_key(&first[1].key),
            "the detached marker line receives no word and leaves the page"
        );
    }

    #[test]
    fn a_single_letter_body_word_cannot_move_past_its_item() {
        let first = vec![
            line_of([10, 10, 20, 40], &[("I", [10, 10, 20, 40])]),
            line_of(
                [30, 10, 200, 40],
                &[("am", [30, 10, 70, 40]), ("ready", [80, 10, 150, 40])],
            ),
        ];
        let place = Place {
            first: vec![0, 1],
            second: vec![0],
        };
        let reflowed = line_of(
            [10, 10, 250, 40],
            &[
                ("am", [30, 10, 70, 40]),
                ("ready", [80, 10, 150, 40]),
                ("I", [10, 10, 20, 40]),
                ("today", [160, 10, 220, 40]),
            ],
        );
        let replacements = [(first[0].key, reflowed.words)].into_iter().collect();
        assert!(!reflow_holds_first_words(&place, &first, &replacements));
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
    fn audit_4683_weak_implicit_scan_is_eligible_for_the_automatic_read() {
        let config = TesseractConfig {
            psm: SPARSE_SEGMENTATION_PSM,
            automatic_segmentation_retry: true,
            output_format: "text".to_owned(),
            ..Default::default()
        };
        let first = "The clerk counted the wooden boxes before the rest of the crew carried                      the boxes to the warehouse on the other side of the river.";
        assert!(applies(&config));
        assert!(assess_first_read(first, 35).1);
        assert!(!applies(&TesseractConfig {
            automatic_segmentation_retry: false,
            ..config
        }));
    }

    #[test]
    fn audit_4683_automatic_merge_preserves_the_order_of_first_read_words() {
        let first_lines = [
            ([10, 10, 310, 40], 35, "alpha bravo charlie"),
            ([10, 90, 310, 120], 35, "the parcel stays here"),
        ];
        let second_lines = [
            ([10, 10, 410, 40], 95, "bravo alpha charlie delta"),
            ([10, 90, 310, 120], 90, "the parcel stays here"),
            ([10, 190, 310, 220], 90, "the depot closes"),
        ];
        let first_text = text_of(&first_lines);
        let merged = merge_reads(&hocr(&first_lines), &hocr(&second_lines), None, 0, &first_text)
            .expect("the independent second-only row should still be added");

        assert!(text_holds_every_word(&merged.text, &first_text));
        assert!(merged.text.contains("the depot closes"));
        let mut ordered_words = merged.text.split_whitespace();
        let in_order = first_text
            .split_whitespace()
            .all(|word| ordered_words.by_ref().any(|after| after == word));
        assert!(in_order, "the merged page kept the first-read words but reordered them");
    }

    #[test]
    fn audit_4683_ordered_reflow_keeps_repeated_words_and_adds_new_words() {
        let first = hocr(&[([10, 10, 310, 40], 35, "alpha bravo alpha")]);
        let second = hocr(&[
            ([10, 10, 310, 40], 95, "alpha bravo alpha delta"),
            ([410, 10, 710, 40], 95, "another column"),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo alpha")
            .expect("ordered reflow and a separate column are eligible");
        assert_eq!(merged.text, "alpha bravo alpha delta\n\nanother column");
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
    fn the_word_table_of_a_merged_page_holds_the_lines_of_both_reads_in_page_order() {
        let first = hocr(&[
            ([10, 10, 210, 40], 40, "alpha bravo"),
            ([10, 300, 210, 330], 80, "lonely line here"),
        ]);
        let second = hocr(&[
            ([12, 12, 312, 42], 90, "alpha bravo charlie"),
            ([12, 100, 312, 130], 90, "middle paragraph here"),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo\n\nlonely line here").expect("merges");
        let elements = super::super::parse_tsv_to_elements(&merged.tsv, 0.0, 1);
        let texts: Vec<&str> = elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "alpha bravo charlie",
                "middle paragraph here",
                "lonely line here",
                "alpha",
                "bravo",
                "charlie",
                "middle",
                "paragraph",
                "here",
                "lonely",
                "line",
                "here",
            ]
        );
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
    fn a_place_whose_reflow_drops_a_first_word_keeps_the_first_read_while_other_places_take_the_second() {
        let first = hocr(&[([10, 10, 210, 40], 40, "alpha bravo")]);
        let second = hocr(&[
            ([12, 12, 812, 42], 90, "alpha charlie delta bravo"),
            ([12, 500, 312, 530], 90, "last paragraph here"),
        ]);
        let merged = merge_reads(&first, &second, None, 0, "alpha bravo")
            .expect("the second-only paragraph is still taken from the second read");
        assert_eq!(merged.text, "alpha bravo\n\nlast paragraph here");
    }

    #[test]
    fn a_second_read_that_lacks_a_first_word_leaves_the_first_read_whole() {
        let first = hocr(&[([10, 10, 210, 40], 40, "alpha bravo charlie")]);
        let second = hocr(&[([12, 12, 212, 42], 95, "alpha bravo")]);
        assert!(merge_reads(&first, &second, None, 0, "alpha bravo charlie").is_none());
    }

    #[test]
    fn a_second_read_without_a_first_reads_numbers_leaves_the_first_read_whole() {
        let first = hocr(&[([10, 10, 210, 40], 40, "Qty 5 bolts 3.5")]);
        let second = hocr(&[([12, 12, 212, 42], 90, "Qty bolts steel")]);
        assert!(merge_reads(&first, &second, None, 0, "Qty 5 bolts 3.5").is_none());
    }

    #[test]
    fn a_word_is_held_only_with_the_same_digits_sign_and_separator() {
        for (read, first) in [
            ("bolts", "5 bolts"),
            ("8.5", "3.5"),
            ("5", "-5"),
            ("5", ".5"),
            ("1 2", "1,2"),
            ("plan", "plan B"),
        ] {
            assert!(!text_holds_every_word(read, first), "{read:?} does not hold {first:?}");
        }
        for (read, first) in [
            ("(5) 3.5,", "5). 3.5"),
            ("ab cd", "Ab-cd"),
            ("total 7", "Total: ....7"),
            ("5 7", "|5 7|"),
        ] {
            assert!(text_holds_every_word(read, first), "{read:?} holds {first:?}");
        }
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
        let merged = merge_reads_claiming(
            &first,
            &second,
            None,
            0,
            (&first_text, MergePolicy::RepairPoorRead),
            None,
            None,
        )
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
            ([12, 102, 212, 132], 90, "charlie delta golf"),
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
            "a body line takes the second read"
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

    /// A right-to-left line: the words in reading order, each box left of the one before it.
    fn hocr_rtl(conf: u32, words: &[(&str, u32, u32)]) -> String {
        let left = words.iter().map(|word| word.1).min().unwrap_or(0);
        let right = words.iter().map(|word| word.2).max().unwrap_or(0);
        let mut out = format!(
            "<div class='ocr_page' id='page_1' title='bbox 0 0 1000 1000; ppageno 0'>\
             <p class='ocr_par' id='par_0' lang='heb' dir='rtl' title='bbox {left} 10 {right} 40'>\
             <span class='ocr_line' id='line_0' title='bbox {left} 10 {right} 40; baseline 0 0'>"
        );
        for (index, (text, x0, x1)) in words.iter().enumerate() {
            out.push_str(&word(index as u32, [*x0, 10, *x1, 40], conf, text));
        }
        out.push_str("</span></p></div>");
        out
    }

    #[test]
    fn a_reflowed_right_to_left_line_keeps_the_reading_order_of_the_second_read() {
        let first = hocr_rtl(40, &[("שלום", 210, 310), ("עולם", 110, 208)]);
        let second = hocr_rtl(90, &[("שלום", 210, 310), ("עולם", 110, 208), ("טוב", 10, 108)]);
        let merged = merge_reads(&first, &second, None, 0, "שלום עולם").expect("the second read wins the line");
        assert_eq!(merged.text, "שלום עולם טוב");
    }

    #[test]
    fn pieces_of_a_right_to_left_line_are_ordered_from_the_right() {
        let reading = |text: &str, left: u32| WordReading {
            bbox: [left, 10, left + 90, 40],
            text: text.to_owned(),
            confidence: 90.0,
        };
        let assigned = [
            (0, reading("טוב", 10)),
            (1, reading("שלום", 210)),
            (1, reading("עולם", 110)),
        ];
        let words: Vec<String> = in_reading_order(&assigned).into_iter().map(|word| word.text).collect();
        assert_eq!(words, ["שלום", "עולם", "טוב"]);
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
            policy: MergePolicy::RepairPoorRead,
            first_filtered: false,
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
            ocr_elements: None,
            hocr_document: None,
            retained_hocr_read: None,
        };
        assert!(super::super::rebuild_merged_page(
            &mut page,
            inputs,
            filter,
            rejected,
            &[]
        ));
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

    fn word_line_texts(document: &InternalDocument) -> Vec<String> {
        let text = |line: &Vec<crate::types::internal::OcrWordBox>| {
            let words: Vec<&str> = line.iter().map(|word| &*word.text).collect();
            words.join(" ")
        };
        document.ocr_word_lines.iter().map(text).collect()
    }

    /// The first read misses the line "bravo 34" and reads "zulu yankee" short. The merged page has one
    /// line for each line that it prints, from either read, before and after the table takes its rows.
    #[test]
    fn a_merged_page_keeps_the_lines_of_both_reads_when_its_table_takes_some() {
        let first_lines = [
            ([10, 10, 210, 40], 60, "Hours"),
            ([10, 100, 210, 130], 60, "alpha 12"),
            ([600, 950, 700, 980], 20, "zulu"),
        ];
        let first = hocr(&first_lines);
        let second = hocr(&[
            ([12, 12, 212, 42], 60, "Hours"),
            ([12, 102, 212, 132], 60, "alpha 12"),
            ([10, 200, 210, 230], 95, "bravo 34"),
            ([600, 950, 700, 980], 95, "zulu yankee"),
        ]);
        let lines = ["Hours", "alpha 12", "zulu yankee", "bravo 34"];
        let merged = merge_reads(&first, &second, None, 0, &text_of(&first_lines)).expect("the second read has more");
        assert_eq!(word_line_texts(&merged.document), lines);
        let cells = vec![
            vec!["alpha".to_owned(), "12".to_owned()],
            vec!["bravo".to_owned(), "34".to_owned()],
        ];
        let page = rebuilt_page(&first, &second, &text_of(&first_lines), cells, (0, 0, 500, 900));
        assert_eq!(
            element_texts(&page),
            ["Hours", "zulu yankee"],
            "the control: the table took one line of each read"
        );
        assert_eq!(word_line_texts(page.hocr_document.as_ref().expect("merged")), lines);
    }

    /// The dictionary filter takes the line "zzqx zzqy" out of the read, so the list would not be whole.
    #[test]
    fn a_merged_page_with_a_filtered_line_has_no_lines_of_its_reads() {
        let first_lines = [([10, 10, 210, 40], 40, "zzqx zzqy"), ([600, 950, 700, 980], 20, "zulu")];
        let first = hocr(&first_lines);
        let second = hocr(&[([600, 950, 700, 980], 95, "zulu yankee")]);
        let merged = |is_valid_word: &dyn Fn(&str) -> Option<bool>| {
            let filter = DictionaryLineFilter {
                is_valid_word,
                max_invalid_ratio: 0.5,
            };
            let merged = merge_reads_claiming(
                &first,
                &second,
                Some(&filter),
                0,
                ("zulu", MergePolicy::RepairPoorRead),
                None,
                None,
            );
            word_line_texts(&merged.expect("the second read has more").document)
        };
        assert_eq!(merged(&|_| Some(true)), ["zzqx zzqy", "zulu yankee"], "the control");
        assert_eq!(merged(&|word| Some(!word.starts_with("zz"))), Vec::<String>::new());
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
        let first_lines = [([300, 105, 320, 125], 20, "~")];
        // The second read has two words far to the left and right of the first read's one mark, so no
        // line of the first read takes them and the merged page is empty.
        let second = hocr(&[([10, 100, 610, 130], 95, "alpha bravo charlie delta")])
            .replace(&word(1, [160, 100, 308, 130], 95, "bravo"), "")
            .replace(&word(2, [310, 100, 458, 130], 95, "charlie"), "");
        assert!(!second.contains("bravo") && !second.contains("charlie"));
        let cells = vec![vec!["zulu".to_owned()]];
        let page = rebuilt_page(
            &hocr(&first_lines),
            &second,
            &text_of(&first_lines),
            cells,
            (0, 0, 700, 200),
        );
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

    /// The top of an invoice, with a heading and one table. Its first read is poor, so it is read twice.
    /// The whole route runs, so a test covers the processor's own call for the table.
    #[cfg(feature = "bundle-tessdata-eng")]
    fn read_invoice_top(output_format: &str, enable_table_detection: bool) -> crate::types::OcrExtractionResult {
        use super::super::{ImageOcrPolicy, process_image_with_cache_and_policy};
        use crate::core::config::OutputFormat;

        let directory = tempfile::tempdir().unwrap();
        let eng = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
        std::fs::write(directory.path().join("eng.traineddata"), eng).unwrap();
        let page = image::load_from_memory(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr/lone_quantity_invoice.png"
        )))
        .unwrap();
        let mut top = std::io::Cursor::new(Vec::new());
        page.crop_imm(0, 0, page.width(), page.height() * 6 / 10)
            .write_to(&mut top, image::ImageFormat::Png)
            .unwrap();
        let config = TesseractConfig {
            psm: SPARSE_SEGMENTATION_PSM,
            automatic_segmentation_retry: true,
            known_full_page_scan: true,
            output_format: output_format.to_owned(),
            enable_table_detection,
            use_cache: false,
            tessdata_path: Some(directory.path().into()),
            ..Default::default()
        };
        process_image_with_cache_and_policy(
            top.get_ref(),
            &config,
            &crate::ocr::cache::OcrCache::new(Some(directory.path().join("cache"))).unwrap(),
            &crate::ocr::processor::api_pool::TesseractApiPool::new(),
            Some(if output_format == "markdown" {
                OutputFormat::Markdown
            } else {
                OutputFormat::Plain
            }),
            ImageOcrPolicy::Default,
        )
        .unwrap()
    }

    /// The top of the invoice fixture at half size, with `permille` of the pixels set to black and as
    /// many set to white. At 70, sparse mode reads words on it and automatic mode finds no line.
    #[cfg(feature = "bundle-tessdata-eng")]
    fn speckled_invoice_top(permille: u64) -> image::GrayImage {
        let page = image::load_from_memory(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr/lone_quantity_invoice.png"
        )))
        .unwrap();
        let top = page.crop_imm(0, 0, page.width(), page.height() * 35 / 100);
        let mut gray = top
            .resize_exact(top.width() / 2, top.height() / 2, image::imageops::FilterType::Triangle)
            .to_luma8();
        let mut state = 6149_u64;
        for pixel in gray.pixels_mut() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let draw = (state >> 33) % 1000;
            if draw < permille {
                pixel.0 = [0];
            } else if draw < 2 * permille {
                pixel.0 = [255];
            }
        }
        gray
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    fn english_directory() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let eng = xberg_tesseract::bundled_eng_traineddata().expect("the test bundles English tessdata");
        std::fs::write(directory.path().join("eng.traineddata"), eng).unwrap();
        directory
    }

    /// The receipt is read twice: from the engine, then from the result cache.
    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn the_receipt_of_a_noisy_page_says_that_the_second_read_was_blank() {
        use super::super::{ImageOcrPolicy, process_image_with_cache_and_policy};

        let directory = english_directory();
        let cache = crate::ocr::cache::OcrCache::new(Some(directory.path().join("cache"))).unwrap();
        let pool = crate::ocr::processor::api_pool::TesseractApiPool::new();
        let read = |permille: u64| {
            let mut png = std::io::Cursor::new(Vec::new());
            speckled_invoice_top(permille)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let config = TesseractConfig {
                psm: SPARSE_SEGMENTATION_PSM,
                automatic_segmentation_retry: true,
                output_format: "text".to_owned(),
                tessdata_path: Some(directory.path().into()),
                ..Default::default()
            };
            let result = process_image_with_cache_and_policy(
                png.get_ref(),
                &config,
                &cache,
                &pool,
                Some(crate::core::config::OutputFormat::Plain),
                ImageOcrPolicy::Default,
            )
            .unwrap();
            let blank = result.read_receipt.expect("the read has a receipt").blank_second_read;
            (blank, result.content)
        };

        let (blank, content) = read(70);
        assert!(!content.trim().is_empty(), "the first read stays");
        assert!(blank);
        assert_eq!(read(70), (true, content), "the cached result keeps the fact");
        assert!(!read(0).0, "the control: a clean page");
    }

    /// `apply` on the noisy page, with the second read's models taken from `models`.
    #[cfg(feature = "bundle-tessdata-eng")]
    fn second_read_of_noisy_page(directory: &str, models: &str) -> bool {
        let page = speckled_invoice_top(70);
        let (width, height) = (page.width() as i32, page.height() as i32);
        let api = TesseractAPI::new().unwrap();
        api.init(directory, "eng").unwrap();
        api.set_page_seg_mode(TessPageSegMode::from_int(i32::from(SPARSE_SEGMENTATION_PSM)))
            .unwrap();
        api.set_image(page.as_raw(), width, height, 1, width).unwrap();
        api.set_source_resolution(150).unwrap();
        api.recognize().unwrap();
        let config = TesseractConfig {
            psm: SPARSE_SEGMENTATION_PSM,
            automatic_segmentation_retry: true,
            output_format: "text".to_owned(),
            ..Default::default()
        };
        let models = ModelContext::for_path(models.to_owned(), AUTOMATIC_SEGMENTATION_PSM).unwrap();
        let pool = crate::ocr::processor::api_pool::TesseractApiPool::new();
        let security_limits = crate::security::SecurityLimits::default();
        let every_word_is_valid = |_: &str| Some(true);
        let source = Source {
            api: &api,
            config: &config,
            models: &models,
            pool: pool.retry(),
            source_dpi: 150,
            table_tsv: None,
            security_limits: &security_limits,
            dictionary_filter: &DictionaryLineFilter {
                is_valid_word: &every_word_is_valid,
                max_invalid_ratio: 1.0,
            },
        };
        let mut output = Output {
            raw_content: api.get_utf8_text().unwrap(),
            mime_type: "text/plain".to_owned(),
            hocr_document: None,
            hocr_for_tables: None,
            dictionary_filtered_line_count: 0,
            dictionary_kept_numeral_line_count: 0,
            retained_hocr_confidence_stats: None,
            retained_hocr_read: None,
            merged_tsv: None,
            blank_second_read: false,
            dehyphenation_words: None,
            merge_inputs: None,
        };
        apply(&source, &mut output, api.mean_text_conf().unwrap());
        output.blank_second_read
    }

    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn a_second_read_that_fails_is_not_blank() {
        let directory = english_directory();
        let empty = tempfile::tempdir().unwrap();
        let path = directory.path().to_str().unwrap();

        assert!(second_read_of_noisy_page(path, path), "the control");
        assert!(!second_read_of_noisy_page(path, empty.path().to_str().unwrap()));
    }

    #[test]
    fn only_a_finished_second_read_of_a_poor_page_without_a_line_is_blank() {
        let without_line = || Some(hocr(&[]));
        let with_line = || Some(hocr(&[([10, 10, 200, 40], 90, "total due")]));

        assert!(matches!(lines_to_merge(without_line(), true), Err(SecondRead::Blank)));
        assert!(
            matches!(lines_to_merge(None, true), Err(SecondRead::Unused)),
            "a stopped read"
        );
        assert!(
            lines_to_merge(without_line(), false).is_ok(),
            "the first read is not poor"
        );
        assert!(lines_to_merge(with_line(), true).is_ok());
    }

    /// A page that is read once always has its lines, so an empty list also shows that the page was read twice.
    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn a_page_read_twice_has_the_lines_of_its_reads_only_with_a_table() {
        let lines = |tables: bool| {
            let result = read_invoice_top("markdown", tables);
            assert_eq!(result.tables.len(), usize::from(tables));
            let document = result.internal_document.expect("a markdown read has a document");
            assert!(!document.elements.is_empty(), "the page has text beside its table");
            document.ocr_word_lines.len()
        };
        assert!(lines(true) > 0, "the control: the record of the table needs them");
        assert_eq!(lines(false), 0);
    }

    /// The heading lies inside the box of the one table, and no cell holds it.
    #[cfg(feature = "bundle-tessdata-eng")]
    #[test]
    fn a_page_read_twice_prints_its_heading_once_beside_its_table() {
        let result = read_invoice_top("text", true);
        assert_eq!(result.tables.len(), 1);
        let document = result.internal_document.expect("the heading stays beside the table");
        let texts: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, ["INVOICE"]);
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
        // A page with two tables has no single table to judge, so each box claims its lines.
        let inputs = merge_inputs(&first, &second, &text_of(&first_lines[1..]), true);
        let page = rebuilt_page_with_tables(&inputs, tables, &filter, &rejected);
        let texts = element_texts(&page);
        assert!(
            texts.iter().any(|text| text.contains("zzqx")),
            "the protected words stay on the page: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("alpha") || text.contains("bravo")),
            "the lines the two tables hold leave the page: {texts:?}"
        );
    }
}
