//! hOCR → `InternalDocument` parser.
//!
//! Adapted from `html_to_markdown_rs::hocr` property and element parsing.
//!
//! This module parses hOCR HTML produced by Tesseract (and compatible engines)
//! into xberg's `InternalDocument` representation, preserving bounding boxes,
//! confidence scores, and page structure.
//!
//! ## hOCR hierarchy handled
//!
//! ```text
//! ocr_page  →  PageBreak between pages
//!   ocr_carea / ocrx_block
//!     ocr_par  →  InternalElement (OcrText::Block)
//!       ocr_line / ocrx_line  →  line break within paragraph
//!         ocrx_word  →  word text with bbox and confidence
//! ```

use std::collections::{HashMap, HashSet};

use memchr::memchr;

use crate::ocr::table::ExactTableRows;
use crate::ocr::table::tsv_parser::text_without_underscore_marks;
use crate::table_core::HocrWord;
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OcrWordBox};
use crate::types::ocr_elements::{OcrBoundingGeometry, OcrConfidence, OcrElementLevel};

/// What `parse_paragraph` returns: the element with the word boxes of its lines (if any words were found),
/// the byte position after the closing tag, and the flagged and the kept-numeral line counts. ~keep
type ParsedParagraph = (Option<(InternalElement, Vec<Vec<OcrWordBox>>)>, usize, (usize, usize));

/// Attribute used to retain the logical hOCR block enclosing an `ocr_par`.
pub(crate) const HOCR_BLOCK_ID_ATTRIBUTE: &str = "hocr_block_id";

#[derive(Debug)]
struct HocrBlockExtent {
    end: usize,
    id: String,
}

/// Parse hOCR HTML into an `InternalDocument` with full spatial and confidence metadata.
///
/// This is the primary entry point. It replaces the older `convert_hocr_to_markdown` path
/// by producing structured [`InternalElement`]s directly, preserving OCR geometry and
/// confidence that the markdown conversion discards.
///
/// # Arguments
///
/// * `hocr_html` — raw hOCR output from Tesseract (or compatible engine).
///
/// # Output mapping
///
/// | hOCR element   | xberg element                             |
/// |---------------|-----------------------------------------------|
/// | `ocr_page`    | `PageBreak` between consecutive pages         |
/// | `ocr_par`     | `OcrText { level: Block }` with union bbox    |
/// | `ocr_line`    | newline separator within a paragraph          |
/// | `ocrx_word`   | word text, bbox, `x_wconf` → `OcrConfidence` |
///
/// Page numbers come from the `ppageno` title property (converted to 1-indexed).
#[cfg(test)]
pub(crate) fn parse_hocr_to_internal_document(hocr_html: &str) -> InternalDocument {
    parse_hocr_to_internal_document_with_dictionary_filter(hocr_html, None)
}

/// Same as [`parse_hocr_to_internal_document`], with an optional per-line
/// dictionary-invalid noise filter (#783). See [`DictionaryLineFilter`] for why this must
/// run here -- before a paragraph's `ocr_line` groups are joined into its `\n`-joined
/// `text` -- rather than against either of that text's two independent downstream
/// consumers.
///
/// Kept as a separate function (rather than adding a parameter to
/// [`parse_hocr_to_internal_document`] directly) so the ~30 existing call sites that only
/// ever want the unfiltered parse -- almost all of them tests -- do not need to change.
#[cfg(test)]
pub(crate) fn parse_hocr_to_internal_document_with_dictionary_filter(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
) -> InternalDocument {
    parse_hocr_to_internal_document_with_page_offset(hocr_html, dictionary_filter, 1)
}

/// Same as [`parse_hocr_to_internal_document_with_dictionary_filter`], except elements' page
/// numbers are computed as `ppageno + page_offset` instead of always `ppageno + 1`.
///
/// Tesseract numbers every single-image `recognize()` call's hOCR page as `ppageno 0`
/// regardless of which page of the source document that image actually is -- `perform_ocr`
/// (`ocr::processor::execution`) loads and recognizes exactly one image per call, so the hOCR
/// it gets back can never know the true page number on its own. Callers that OCR one page at a
/// time out of a larger document (the PDF OCR route) pass the real 1-indexed page number here,
/// via `TesseractConfig::page_number`, instead of letting every page collapse to `1`.
#[cfg(test)]
pub(crate) fn parse_hocr_to_internal_document_with_page_offset(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
) -> InternalDocument {
    parse_hocr_to_internal_document_with_page_offset_and_stats(hocr_html, dictionary_filter, page_offset).document
}

/// Parsed hOCR plus bounded counters needed by the OCR warning pipeline. ~keep
pub(crate) struct HocrParseResult {
    pub document: InternalDocument,
    /// Lines the dictionary filter judged noise, including the ones kept for their numerals.
    pub dictionary_filtered_line_count: usize,
    /// The judged lines kept because they hold a numeral; the rest were removed.
    pub dictionary_kept_numeral_line_count: usize,
    pub retained_word_confidence_stats: RetainedWordConfidenceStats,
}

#[derive(Debug, Clone)]
pub(crate) struct RetainedWordConfidenceStats {
    histogram: [usize; 101],
    count: usize,
    sum: u64,
    low_confidence_count: usize,
}

impl Default for RetainedWordConfidenceStats {
    fn default() -> Self {
        Self {
            histogram: [0; 101],
            count: 0,
            sum: 0,
            low_confidence_count: 0,
        }
    }
}

impl RetainedWordConfidenceStats {
    pub(crate) fn record(&mut self, confidence: f64) {
        if !confidence.is_finite() || !(0.0..=100.0).contains(&confidence) {
            return;
        }
        let confidence = confidence.round() as usize;
        self.histogram[confidence] = self.histogram[confidence].saturating_add(1);
        self.count = self.count.saturating_add(1);
        self.sum = self.sum.saturating_add(confidence as u64);
        if confidence < 50 {
            self.low_confidence_count = self.low_confidence_count.saturating_add(1);
        }
    }

    pub(crate) fn word_count(&self) -> usize {
        self.count
    }

    pub(crate) fn mean(&self) -> Option<u64> {
        (self.count > 0).then(|| self.sum / self.count as u64)
    }

    pub(crate) fn median(&self) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let upper = self.value_at_rank(self.count / 2)?;
        if self.count.is_multiple_of(2) {
            let lower = self.value_at_rank(self.count / 2 - 1)?;
            Some((lower + upper) / 2)
        } else {
            Some(upper)
        }
    }

    pub(crate) fn p10(&self) -> Option<usize> {
        if self.count == 0 {
            None
        } else {
            self.value_at_rank((self.count - 1) / 10)
        }
    }

    pub(crate) fn low_confidence_word_count(&self) -> usize {
        self.low_confidence_count
    }

    fn value_at_rank(&self, rank: usize) -> Option<usize> {
        let mut cumulative = 0usize;
        for (confidence, count) in self.histogram.iter().enumerate() {
            cumulative = cumulative.saturating_add(*count);
            if rank < cumulative {
                return Some(confidence);
            }
        }
        None
    }
}

/// Parse hOCR and report how many physical lines dictionary filtering removed. ~keep
pub(crate) fn parse_hocr_to_internal_document_with_page_offset_and_stats(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
) -> HocrParseResult {
    parse_hocr_document(
        hocr_html,
        page_offset,
        HocrLinePolicy {
            dictionary_filter,
            protected_words: None,
            table_rows: None,
            claimed_words: None,
            occurrences: None,
            ..Default::default()
        },
    )
}

/// Selected bytes of one hOCR word within its serialized paragraph. The ID is
/// the opening tag byte offset in the exact hOCR input to this read. ~keep
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HocrWordOccurrence {
    pub(crate) id: usize,
    pub(crate) element: u32,
    pub(crate) bytes: std::ops::Range<usize>,
    pub(crate) bounds: [u32; 4],
}

#[derive(Default)]
struct HocrOccurrenceCapture {
    words: Vec<HocrWordOccurrence>,
    exhausted: bool,
    serialized_bytes: usize,
}

pub(crate) fn parse_hocr_with_occurrences(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
) -> (HocrParseResult, Option<Vec<HocrWordOccurrence>>) {
    let mut capture = HocrOccurrenceCapture::default();
    let result = parse_hocr_document(
        hocr_html,
        page_offset,
        HocrLinePolicy {
            dictionary_filter,
            protected_words: None,
            table_rows: None,
            claimed_words: None,
            occurrences: Some(&mut capture),
            ..Default::default()
        },
    );
    (result, (!capture.exhausted).then_some(capture.words))
}

pub(crate) type PositionedWord = ([u32; 4], String);

#[derive(Default)]
struct HocrLinePolicy<'a> {
    dictionary_filter: Option<&'a DictionaryLineFilter<'a>>,
    protected_words: Option<&'a HashSet<PositionedWord>>,
    table_rows: Option<(&'a BoundingBox, ExactTableRows)>,
    claimed_words: Option<HashSet<PositionedWord>>,
    occurrences: Option<&'a mut HocrOccurrenceCapture>,
    /// Keeps only the lines whose box is in the set.
    kept_lines: Option<&'a HashSet<[u32; 4]>>,
    /// Receives the lines that remain after every other policy.
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    line_sink: Option<&'a mut Vec<HocrLineSummary>>,
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    raw_line_count: Option<&'a mut usize>,
    /// Replaces the words of the lines whose box is a key, after the other policies.
    replacements: Option<&'a HashMap<[u32; 4], Vec<WordReading>>>,
    /// [`crate::table_core::word_spacing::letter_spaced_pitch`] of every word in the hOCR.
    letter_spaced_pitch: Option<f64>,
    /// [`reads_unjudged_language`] of the whole hOCR.
    unjudged_language: bool,
    /// Words read from the document so far.
    words_read: usize,
    /// Replaces [`MAX_HOCR_WORDS`] when set.
    word_limit: Option<usize>,
    /// A word past the limit was left out.
    word_limit_reached: bool,
}

/// Most words read from one hOCR document.
const MAX_HOCR_WORDS: usize = 1_000_000;

/// One word of a read: its box, its text and its confidence.
#[derive(Debug, Clone)]
pub(crate) struct WordReading {
    pub(crate) bbox: [u32; 4],
    pub(crate) text: String,
    pub(crate) confidence: f64,
}

/// One physical line of a hOCR read: the box of its words, its text and the mean confidence of
/// its words.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) struct HocrLineSummary {
    pub(crate) bbox: [u32; 4],
    pub(crate) text: String,
    pub(crate) confidence: f64,
    pub(crate) words: Vec<WordReading>,
}

fn line_box(line: &HocrLineInfo) -> Option<[u32; 4]> {
    line.words
        .iter()
        .filter(|word| word.x1 > 0 || word.y1 > 0)
        .fold(None, |bounds: Option<[u32; 4]>, word| {
            Some(match bounds {
                None => [word.x0, word.y0, word.x1, word.y1],
                Some(b) => [
                    b[0].min(word.x0),
                    b[1].min(word.y0),
                    b[2].max(word.x1),
                    b[3].max(word.y1),
                ],
            })
        })
}

#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
fn line_summary(line: &HocrLineInfo) -> Option<HocrLineSummary> {
    let bbox = line_box(line)?;
    let text = line
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let confidences: Vec<f64> = line.words.iter().filter_map(|word| word.confidence).collect();
    let confidence = if confidences.is_empty() {
        0.0
    } else {
        confidences.iter().sum::<f64>() / confidences.len() as f64
    };
    let words = line
        .words
        .iter()
        .filter(|word| word.x1 > 0 || word.y1 > 0)
        .map(|word| WordReading {
            bbox: [word.x0, word.y0, word.x1, word.y1],
            text: word.text.clone(),
            confidence: word.confidence.unwrap_or(0.0),
        })
        .collect();
    Some(HocrLineSummary {
        bbox,
        text,
        confidence,
        words,
    })
}

/// The lines of a hOCR read, in document order, after the dictionary filter.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn hocr_line_summaries(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    protected: Option<&HashSet<PositionedWord>>,
) -> Vec<HocrLineSummary> {
    hocr_line_summaries_with_counts(hocr_html, dictionary_filter, protected).lines
}

#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) struct HocrLineSummaryRead {
    pub lines: Vec<HocrLineSummary>,
    pub raw_lines: usize,
    pub dictionary_flagged_lines: usize,
    pub dictionary_kept_numeral_lines: usize,
}

/// Count parsed lines before dictionary filtering in the same pass that collects summaries.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn hocr_line_summaries_with_counts(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    protected: Option<&HashSet<PositionedWord>>,
) -> HocrLineSummaryRead {
    let mut lines = Vec::new();
    let mut raw_lines = 0;
    let parsed = parse_hocr_document(
        hocr_html,
        0,
        HocrLinePolicy {
            dictionary_filter,
            protected_words: protected,
            table_rows: None,
            claimed_words: None,
            line_sink: Some(&mut lines),
            raw_line_count: Some(&mut raw_lines),
            ..Default::default()
        },
    );
    HocrLineSummaryRead {
        lines,
        raw_lines,
        dictionary_flagged_lines: parsed.dictionary_filtered_line_count,
        dictionary_kept_numeral_lines: parsed.dictionary_kept_numeral_line_count,
    }
}

/// Parses a hOCR read of a merged page: only the lines whose box is in `kept` stay, and the words of
/// the lines in `replacements` are replaced.
#[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn parse_hocr_merge_lines(
    hocr_html: &str,
    dictionary_filter: Option<&DictionaryLineFilter<'_>>,
    page_offset: u32,
    kept: &HashSet<[u32; 4]>,
    replacements: Option<&HashMap<[u32; 4], Vec<WordReading>>>,
    protected: Option<&HashSet<PositionedWord>>,
) -> HocrParseResult {
    parse_hocr_document(
        hocr_html,
        page_offset,
        HocrLinePolicy {
            dictionary_filter,
            protected_words: protected,
            table_rows: None,
            claimed_words: None,
            occurrences: None,
            kept_lines: Some(kept),
            replacements,
            ..Default::default()
        },
    )
}

/// The words of the rejected table regions, by box and text.
pub(crate) fn protected_table_words(rejected_regions: &[Vec<HocrWord>]) -> HashSet<PositionedWord> {
    rejected_regions
        .iter()
        .flatten()
        .map(|word| {
            (
                [
                    word.left,
                    word.top,
                    word.left.saturating_add(word.width),
                    word.top.saturating_add(word.height),
                ],
                text_without_underscore_marks(&word.text).trim().to_owned(),
            )
        })
        .collect()
}

pub(crate) fn parse_hocr_preserving_rejected_table_words(
    hocr_html: &str,
    dictionary_filter: &DictionaryLineFilter<'_>,
    page_offset: u32,
    rejected_regions: &[Vec<HocrWord>],
) -> HocrParseResult {
    let protected_words = protected_table_words(rejected_regions);
    parse_hocr_document(
        hocr_html,
        page_offset,
        HocrLinePolicy {
            dictionary_filter: Some(dictionary_filter),
            protected_words: Some(&protected_words),
            table_rows: None,
            claimed_words: None,
            occurrences: None,
            ..Default::default()
        },
    )
}

/// Remove exact table rows while the parser still has each physical line's word boxes. With
/// `ignore_marks`, rows are compared without leader artifacts, so a dot leader or a stray mark
/// the table cell lacks does not keep the line (#2503).
pub(crate) fn parse_hocr_without_claimed_table_rows(
    hocr_html: &str,
    page_offset: u32,
    bbox: &BoundingBox,
    cells: &[Vec<String>],
    ignore_marks: bool,
) -> InternalDocument {
    let rows = if ignore_marks {
        ExactTableRows::ignoring_marks(cells)
    } else {
        ExactTableRows::new(cells)
    };
    parse_hocr_document(
        hocr_html,
        page_offset,
        HocrLinePolicy {
            dictionary_filter: None,
            protected_words: None,
            table_rows: Some((bbox, rows)),
            claimed_words: None,
            occurrences: None,
            ..Default::default()
        },
    )
    .document
}

pub(crate) fn parse_hocr_without_proved_table_fragments(
    hocr_html: &str,
    page_offset: u32,
    words: Vec<&HocrWord>,
) -> InternalDocument {
    parse_hocr_document(hocr_html, page_offset, proved_fragment_policy(words)).document
}

#[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn hocr_matches_all_proved_table_fragments(
    hocr_html: &str,
    page_offset: u32,
    words: Vec<&HocrWord>,
) -> bool {
    let count = words.len();
    let mut policy = proved_fragment_policy(words);
    if count == 0 || policy.claimed_words.as_ref().is_none_or(|keys| keys.len() != count) {
        return false;
    }
    let result = parse_hocr_document_with_policy(hocr_html, page_offset, &mut policy);
    result.document.elements.is_empty() && policy.claimed_words.is_some_and(|keys| keys.is_empty())
}

fn proved_fragment_policy(words: Vec<&HocrWord>) -> HocrLinePolicy<'static> {
    let claimed_words = words
        .into_iter()
        .map(|word| ([word.left, word.top, word.right(), word.bottom()], word.text.clone()))
        .collect();
    HocrLinePolicy {
        dictionary_filter: None,
        protected_words: None,
        table_rows: None,
        claimed_words: Some(claimed_words),
        occurrences: None,
        ..Default::default()
    }
}

fn parse_hocr_document(hocr_html: &str, page_offset: u32, mut line_policy: HocrLinePolicy<'_>) -> HocrParseResult {
    parse_hocr_document_with_policy(hocr_html, page_offset, &mut line_policy)
}

fn parse_hocr_document_with_policy(
    hocr_html: &str,
    page_offset: u32,
    line_policy: &mut HocrLinePolicy<'_>,
) -> HocrParseResult {
    let mut doc = InternalDocument::new("ocr");
    doc.mime_type = "application/x-hocr".to_string();
    line_policy.letter_spaced_pitch = hocr_letter_spaced_pitch(hocr_html);
    line_policy.unjudged_language = line_policy
        .dictionary_filter
        .is_some_and(|filter| reads_unjudged_language(hocr_html, filter));

    let mut element_index: u32 = 0;
    let mut last_page: Option<u32> = None;
    let mut page_opened = false;
    let mut page_box: Option<(u32, u32, u32, u32)> = None;
    let mut dictionary_filtered_line_count = 0usize;
    let mut dictionary_kept_numeral_line_count = 0usize;
    let mut retained_word_confidence_stats = RetainedWordConfidenceStats::default();

    let bytes = hocr_html.as_bytes();
    let mut pos = 0;
    let mut block_extents = Vec::<HocrBlockExtent>::new();
    let mut ends: Option<BlockEnds> = None;

    while pos < bytes.len() {
        let Some(tag_start) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) else {
            break;
        };
        let Some(tag_end) = memchr(b'>', &bytes[tag_start..]).map(|i| tag_start + i) else {
            break;
        };
        let tag_content = &hocr_html[tag_start + 1..tag_end];
        pos = tag_end + 1;
        // Only the last extent is read and `tag_start` only grows, so an ended one below it can
        // wait until it is uncovered. ~keep
        while block_extents.last().is_some_and(|extent| extent.end <= tag_start) {
            block_extents.pop();
        }

        if tag_content.starts_with('/') || tag_content.ends_with('/') {
            continue;
        }

        if has_class(tag_content, "ocr_page") {
            let title = extract_title_attr(tag_content);
            let props = parse_title_properties(&title);
            let page_number = props.ppageno.map(|p| p + page_offset);
            // The word boxes are read against one page image, so only the first page of a read keeps them. ~keep
            page_box = if page_opened { None } else { props.bbox };
            page_opened = true;

            if let Some(prev) = last_page
                && page_number != Some(prev)
            {
                let pb = InternalElement::text(ElementKind::PageBreak, "", 0).with_index(element_index);
                element_index += 1;
                doc.push_element(pb);
            }
            last_page = page_number;
            continue;
        }

        if is_block_tag(tag_content) {
            let end = ends.get_or_insert_with(|| BlockEnds::of(hocr_html)).end_of(pos);
            let id = extract_attribute(tag_content, "id")
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| format!("hocr-block-{tag_start}-{end}"));
            block_extents.push(HocrBlockExtent { end, id });
            continue;
        }

        if is_paragraph_tag(tag_content) {
            let par_tag_name = tag_content
                .split_whitespace()
                .next()
                .unwrap_or("p")
                .to_ascii_lowercase();
            let (paragraph, end_pos, (filtered_lines, kept_numeral_lines)) = parse_paragraph(
                hocr_html,
                pos,
                last_page.unwrap_or(page_offset),
                element_index,
                &par_tag_name,
                line_policy,
                &mut retained_word_confidence_stats,
            );
            pos = end_pos;
            dictionary_filtered_line_count = dictionary_filtered_line_count.saturating_add(filtered_lines);
            dictionary_kept_numeral_line_count = dictionary_kept_numeral_line_count.saturating_add(kept_numeral_lines);

            if let Some((mut elem, mut word_lines)) = paragraph {
                words_as_page_fractions(&mut word_lines, page_box);
                doc.ocr_word_lines.extend(word_lines);
                if let Some(block) = block_extents.last() {
                    elem.attributes
                        .get_or_insert_with(Default::default)
                        .insert(HOCR_BLOCK_ID_ATTRIBUTE.to_string(), block.id.clone());
                }
                element_index += 1;
                doc.push_element(elem);
            }
        }
    }

    if line_policy.word_limit_reached {
        tracing::warn!(
            word_limit = line_policy.words_read,
            "hOCR holds more words than the limit; the remaining words were left out"
        );
    }

    tracing::debug!(
        input_bytes = hocr_html.len(),
        elements = doc.elements.len(),
        total_text_chars = doc.elements.iter().map(|e| e.text.len()).sum::<usize>(),
        "hOCR parse complete"
    );

    HocrParseResult {
        document: doc,
        dictionary_filtered_line_count,
        dictionary_kept_numeral_line_count,
        retained_word_confidence_stats,
    }
}

/// Parsed properties from an hOCR `title` attribute.
#[derive(Debug, Default)]
struct HocrProperties {
    /// Bounding box: (x1, y1, x2, y2).
    bbox: Option<(u32, u32, u32, u32)>,
    /// Word confidence 0–100.
    x_wconf: Option<f64>,
    /// Physical page number (0-indexed from Tesseract).
    ppageno: Option<u32>,
    /// Text rotation angle.
    textangle: Option<f64>,
    /// Baseline (slope, constant).
    baseline: Option<(f64, i32)>,
    /// Font name.
    x_font: Option<String>,
    /// Font size in points.
    x_fsize: Option<u32>,
    /// Whether the word is rendered in a bold font, from the word's `x_bold`
    /// hOCR property. Only present on `ocrx_word` titles when Tesseract's
    /// `hocr_font_info` variable is enabled (`ocr/processor/config.rs`).
    x_bold: bool,
    /// Whether the word is rendered in an italic font, from the word's
    /// `x_italic` hOCR property. Same availability as `x_bold`.
    x_italic: bool,
    /// x-height in pixels — the height of the line's lowercase letters
    /// excluding ascenders/descenders. Emitted by Tesseract on `ocr_line`/
    /// `ocrx_line` titles, not on individual words. A better heading signal
    /// than raw bbox height because it is insensitive to how many ascenders
    /// or descenders happen to appear in a given line.
    x_size: Option<f64>,
    /// Ascender height in pixels, from the line's `x_ascenders` property.
    x_ascenders: Option<f64>,
    /// Descender height in pixels, from the line's `x_descenders` property.
    x_descenders: Option<f64>,
}

/// Parse all properties from an hOCR title attribute string.
///
/// Handles the semicolon-separated `key value ...` format produced by Tesseract:
///
/// ```text
/// bbox 100 50 200 150; x_wconf 95; ppageno 0
/// ```
fn parse_title_properties(title: &str) -> HocrProperties {
    let mut props = HocrProperties::default();

    for part in title.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        let mut tokens = part.split_whitespace();
        let Some(key) = tokens.next() else {
            continue;
        };

        match key {
            "bbox" => {
                let coords: Vec<u32> = tokens.filter_map(|s| s.parse().ok()).collect();
                if coords.len() == 4 {
                    props.bbox = Some((coords[0], coords[1], coords[2], coords[3]));
                }
            }
            "x_wconf" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<f64>().ok()) {
                    props.x_wconf = Some(val);
                }
            }
            "ppageno" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<u32>().ok()) {
                    props.ppageno = Some(val);
                }
            }
            "textangle" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<f64>().ok()) {
                    props.textangle = Some(val);
                }
            }
            "baseline" => {
                let slope = tokens.next().and_then(|s| s.parse::<f64>().ok());
                let constant = tokens.next().and_then(|s| s.parse::<i32>().ok());
                if let (Some(s), Some(c)) = (slope, constant) {
                    props.baseline = Some((s, c));
                }
            }
            "x_font" => {
                props.x_font = parse_quoted_value(part);
            }
            "x_fsize" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<u32>().ok()) {
                    props.x_fsize = Some(val);
                }
            }
            "x_bold" => {
                props.x_bold = true;
            }
            "x_italic" => {
                props.x_italic = true;
            }
            "x_size" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<f64>().ok()) {
                    props.x_size = Some(val);
                }
            }
            "x_ascenders" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<f64>().ok()) {
                    props.x_ascenders = Some(val);
                }
            }
            "x_descenders" => {
                if let Some(val) = tokens.next().and_then(|s| s.parse::<f64>().ok()) {
                    props.x_descenders = Some(val);
                }
            }
            _ => {}
        }
    }

    props
}

/// Extract a quoted string value from a property part like `x_font "Arial"`.
fn parse_quoted_value(part: &str) -> Option<String> {
    let start = part.find('"')?;
    let end = part[start + 1..].find('"')?;
    Some(part[start + 1..start + 1 + end].to_string())
}

/// A word extracted from hOCR with its metadata.
struct HocrWordInfo {
    input_offset: usize,
    text: String,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    confidence: Option<f64>,
    /// Font size in points, from the word's `x_fsize` hOCR property.
    font_size: Option<u32>,
    /// Text rotation angle in degrees, from the word's `textangle` hOCR property.
    text_angle: Option<f64>,
    /// Font family name, from the word's `x_font` hOCR property.
    font_name: Option<String>,
    /// Whether the word is bold, from the word's `x_bold` hOCR property.
    is_bold: bool,
    /// Whether the word is italic, from the word's `x_italic` hOCR property.
    is_italic: bool,
}

/// Per-`ocr_line`/`ocrx_line` metadata parsed from that tag's own `title`
/// attribute, plus the words it contains.
///
/// Kept as one entry per physical hOCR line (rather than folded immediately
/// into a paragraph-wide average) so a downstream consumer can recover a
/// line-level font size — the paragraph mean alone hides variation between,
/// say, a heading's first line and a wrapped continuation line at body size.
#[derive(Default)]
struct HocrLineInfo {
    words: Vec<HocrWordInfo>,
    /// x-height in pixels (`x_size`) — see [`HocrProperties::x_size`].
    x_size: Option<f64>,
    /// Ascender height in pixels (`x_ascenders`).
    x_ascenders: Option<f64>,
    /// Descender height in pixels (`x_descenders`).
    x_descenders: Option<f64>,
    /// Baseline (slope, constant), from the line's `baseline` property.
    baseline: Option<(f64, i32)>,
}

/// Per-line dictionary-invalid noise filter, threaded through hOCR parsing (#783).
///
/// Applied while a paragraph's `ocr_line` groups are still separate physical lines —
/// before their words are joined into the paragraph's `\n`-joined `text` — so every
/// consumer of that text sees the same, already-filtered lines. That matters because
/// there are two such consumers built from the same `InternalElement.text`:
/// `flatten_hocr_elements_to_text` (feeding the flat OCR page string) and
/// `pdf::structure::adapters::ocr_doc_to_paragraphs` / `ocr_doc_to_layout_paragraphs`
/// (feeding the rendered document's paragraphs). Filtering later, against either
/// rendering independently, risks the two silently drifting apart: a prior attempt at
/// this fix (reverted as `29738a1f29`) stripped noise lines only from the flat text
/// string, which never changed the rendered document for any page that also produced
/// structured paragraphs — exactly the elevations-page case this filter targets.
pub(crate) struct DictionaryLineFilter<'a> {
    /// Dictionary membership test, e.g. `TesseractAPI::is_valid_word`. `Some(true)` =
    /// valid, `Some(false)` = invalid, `None` = the lookup itself failed or was
    /// unavailable (never counted as evidence either way).
    pub is_valid_word: &'a dyn Fn(&str) -> Option<bool>,
    /// A line is dropped when its dictionary-checkable words' invalid fraction is
    /// STRICTLY GREATER than this. See [`DEFAULT_DICT_INVALID_LINE_RATIO`] for how the
    /// default value was derived.
    pub max_invalid_ratio: f64,
}

/// Minimum letters a word must have before a dictionary lookup on it is meaningful.
/// Mirrors `ocr::processor::execution::iterator_elements::MIN_WORD_LEN_FOR_DICT_CHECK` — both filter the
/// same class of noise (an OCR fragment too short for the dictionary to judge either
/// way), kept as a separate constant here rather than a shared import so this module
/// does not need `ocr::processor::execution` to be `pub(crate)`.
const MIN_WORD_LEN_FOR_DICT_CHECK: usize = 3;

/// Minimum dictionary-checkable words a single hOCR line must contain before
/// [`is_dictionary_noise_line`] scores it at all.
///
/// A physical line is short (a title-block label, a heading), so a high floor would
/// silence this signal for nearly every line on a drawing page. Two independently
/// checkable words distinguish "every word on this line is nonsense" from "one unusual
/// term stands alone on this line" — the latter is exactly the shape of a real proper
/// noun or technical term (a plant genus, a part number) that must not be flagged from a
/// single data point. The blast radius of a wrong per-line call is only that one line,
/// not the whole page, which is what makes a lower floor than a page-level check safe.
pub(crate) const MIN_DICT_CANDIDATES_FOR_LINE: usize = 2;

/// Default [`DictionaryLineFilter::max_invalid_ratio`] (#783).
///
/// Not a config field: [`OcrQualityThresholds`](crate::core::config::OcrQualityThresholds)
/// is part of xberg's alef-generated multi-language binding surface, and every field on it
/// is regenerated into ~15 language bindings, so adding one requires a full `alef
/// generate` pass this fix does not perform. This constant is the internal default until
/// that threading is done deliberately, as its own change with its own binding regen.
///
/// `0.6`, derived directly from two measured examples (2026-08-22), not picked as a round
/// number:
/// - The motivating noise line, "OWATS DNDEVET OPMENT", scores 2 invalid of 3
///   dictionary-checkable candidates (0.667) even though Tesseract's DAWG lookup itself
///   falsely reports "OPMENT" as a valid word -- counting that false positive as valid
///   still leaves the line above 0.6.
/// - The plant-list guard line, "Ligustrum, Photinia, Azalea, Indian Hawthorne", scores 2
///   invalid of 5 (0.4) and must survive untouched.
///
/// 0.6 sits roughly the same distance below the first number as above the second, and
/// matches the existing `max_fragmented_word_ratio` convention in
/// `OcrQualityThresholds`. Unlike that struct's page-level
/// `max_ocr_output_dict_invalid_word_ratio` (disabled by default at `1.01` pending a
/// corpus-wide calibration), this is enabled from the start: the blast radius of a wrong
/// call here is exactly one line, never a whole page, so the acceptable cost of a false
/// positive is far lower.
pub(crate) const DEFAULT_DICT_INVALID_LINE_RATIO: f64 = 0.6;

/// Mean `x_wconf` (0-100) at or above which a line is text however many of its words the dictionary
/// rejects (#4044).
///
/// Measured with Tesseract 5 on 300 ppi rasters, as the mean over all words of a line. Lines of invented
/// capitalised names read at 88 to 92, in three fonts, clean and blurred. Lines of random consonant strings
/// rendered as cleanly as the names read at 45 to 85 (the committed `ocr_numeral_noise_2851` fixture, the
/// line shapes this filter exists to drop, reads at 82 and 86), and garbage glyph strings read from a noisy
/// raster at 17 to 55, because the stray marks around the few legible tokens are read at 0 to 50. 88 is the
/// lowest line mean of the names and sits above every noise line measured. A line without any word
/// confidence is judged by the dictionary alone.
const MIN_CONFIDENT_LINE_MEAN_WCONF: f64 = 88.0;

/// The floor that replaces [`MIN_CONFIDENT_LINE_MEAN_WCONF`] on a read whose text is in a language the
/// dictionary cannot judge (#5028).
///
/// German and Polish lines read with the English model score 70 to 87 there. Lines returned by this floor
/// on a German gazette, a German scan and generated French, Spanish, Polish, German and English pages were
/// all printed text; the junk started below it.
const MIN_UNJUDGED_LANGUAGE_LINE_MEAN_WCONF: f64 = 70.0;

/// Word confidence at or above which a word counts as evidence of the language of a read.
const MIN_LANGUAGE_EVIDENCE_WCONF: f64 = 80.0;

/// Fewest confident out-of-dictionary words that show a read is in another language, so that two run-together
/// words on a short English page do not.
const MIN_LANGUAGE_EVIDENCE_WORDS: usize = 5;

/// A read is in another language when at least one in this many confident lower-case words is out of the
/// dictionary. German and Polish pages measured 18 to 85 per cent, English scans 1.3 per cent at most.
const LANGUAGE_EVIDENCE_ONE_IN: usize = 10;

/// Longest consonant run of a word that counts as language evidence.
const MAX_PRONOUNCEABLE_CONSONANT_RUN: usize = 4;

/// Lower-case vowels of the Latin, Cyrillic and Greek scripts. A read in a configured language of any of
/// them can hold a neighbouring language the dictionary cannot judge, such as Ukrainian read with `rus`.
const VOWELS: &str = concat!(
    "aeiouyàáâãäåæèéêëìíîïòóôõöøùúûüýÿāăąēĕėęěīĭįıōŏőœūŭůűųŷ",
    "аеёиоуыэюяіїєъ",
    "αεηιουωάέήίόύώϊϋΐΰ",
);

/// Whether `word` has a vowel and no long consonant run, which random letter strings mostly fail.
fn is_pronounceable(word: &str) -> bool {
    let mut has_vowel = false;
    let mut consonant_run = 0usize;
    for character in word.chars() {
        if VOWELS.contains(character) {
            has_vowel = true;
            consonant_run = 0;
        } else {
            consonant_run += 1;
            if consonant_run > MAX_PRONOUNCEABLE_CONSONANT_RUN {
                return false;
            }
        }
    }
    has_vowel
}

/// Whether the confidently read words of a whole read show a language the dictionary cannot judge (#5028).
///
/// Only lower-case words count: names, codes and labels are capitalised and out of any dictionary on
/// pages of every language.
fn reads_unjudged_language(hocr_html: &str, filter: &DictionaryLineFilter<'_>) -> bool {
    let bytes = hocr_html.as_bytes();
    let mut pos = 0;
    let mut judged = 0usize;
    let mut unknown = 0usize;
    while let Some(tag_start) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) {
        let Some(tag_end) = memchr(b'>', &bytes[tag_start..]).map(|i| tag_start + i) else {
            break;
        };
        let tag_content = &hocr_html[tag_start + 1..tag_end];
        pos = tag_end + 1;
        if tag_content.starts_with('/') || tag_content.ends_with('/') || !has_class(tag_content, "ocrx_word") {
            continue;
        }
        let confidence = parse_title_properties(&extract_title_attr(tag_content)).x_wconf;
        if !confidence.is_some_and(|confidence| confidence >= MIN_LANGUAGE_EVIDENCE_WCONF) {
            continue;
        }
        let tag_name = tag_content.split_whitespace().next().unwrap_or("");
        let (word_text, word_end) = extract_inner_text(hocr_html, pos, tag_name);
        pos = word_end;
        let decoded = decode_html_entities(&word_text);
        let word = decoded.trim().trim_end_matches(['.', ',', ';', ':']);
        if word.chars().count() < MIN_WORD_LEN_FOR_DICT_CHECK || !word.chars().all(char::is_lowercase) {
            continue;
        }
        match (filter.is_valid_word)(word) {
            Some(true) => judged += 1,
            Some(false) => {
                judged += 1;
                unknown += usize::from(is_pronounceable(word));
            }
            None => {}
        }
    }
    unknown >= MIN_LANGUAGE_EVIDENCE_WORDS && unknown.saturating_mul(LANGUAGE_EVIDENCE_ONE_IN) >= judged
}

/// Mean word confidence of `line`, or `None` when no word carries one.
fn mean_word_confidence(line: &HocrLineInfo) -> Option<f64> {
    let (sum, count) = line
        .words
        .iter()
        .filter_map(|word| word.confidence)
        .filter(|confidence| confidence.is_finite())
        .fold((0.0, 0usize), |(sum, count), confidence| (sum + confidence, count + 1));
    (count > 0).then(|| sum / count as f64)
}

/// Common function words of languages whose prose can appear under an English OCR model. A line
/// carrying one of these words is prose, not dictionary noise, even when the English dictionary
/// rejects most of its words. Kept as a short curated function-word subset separate from the
/// embedded `crates/xberg/stopwords` tables: full stopword lists include content words and
/// short tokens that would keep genuine garbage lines, while this list also carries the ASCII
/// fallbacks OCR produces when it drops `ü`, `ö` or `ä` (`uber`, `fur`, `konnen`, `mussen`).
const PROSE_FUNCTION_WORDS: &[&str] = &[
    "and", "are", "but", "for", "from", "had", "has", "have", "her", "his", "into", "not", "only", "our", "out",
    "that", "the", "their", "then", "there", "these", "they", "this", "those", "was", "were", "what", "when", "where",
    "which", "while", "will", "with", "would", "you", "your", "über", "uber", "aber", "auch", "aus", "bei", "das",
    "dass", "dem", "den", "der", "des", "die", "durch", "ein", "eine", "einem", "einen", "einer", "eines", "fur",
    "für", "gegen", "haben", "hat", "ist", "kann", "kein", "keine", "konnen", "können", "mit", "muss", "müssen",
    "mussen", "nach", "nicht", "nur", "noch", "ohne", "schon", "sehr", "sich", "sind", "soll", "sollen", "und", "vom",
    "von", "war", "waren", "werden", "wird", "wurde", "wurden", "zum", "zur", "zwischen", "avec", "aux", "comme",
    "dans", "elle", "est", "ils", "les", "mais", "nous", "par", "pas", "plus", "pour", "que", "qui", "sont", "sur",
    "tout", "une", "vous", "como", "con", "del", "desde", "donde", "entre", "esta", "este", "estos", "hasta", "hay",
    "las", "los", "mas", "más", "muy", "para", "pero", "por", "porque", "ser", "sin", "sobre", "son", "sus", "una",
    "anche", "che", "come", "della", "fra", "gli", "nel", "nella", "non", "per", "più", "piu", "questo", "questa",
    "sono", "tra", "aan", "als", "bij", "dan", "dat", "een", "geen", "het", "hebben", "maar", "met", "naar", "niet",
    "nog", "ook", "over", "uit", "van", "voor", "wel", "worden", "wordt", "zijn",
];

/// Whether a line contains a common prose function word rather than only dictionary-invalid
/// tokens, as a non-English line read with an English OCR model does.
fn line_holds_prose_function_word(line: &HocrLineInfo) -> bool {
    line.words.iter().any(|word| {
        let text = word
            .text
            .trim()
            .trim_matches(|character: char| !character.is_alphabetic());
        if text.chars().count() < MIN_WORD_LEN_FOR_DICT_CHECK {
            return false;
        }
        let lower = text.to_lowercase();
        PROSE_FUNCTION_WORDS.contains(&lower.as_str())
    })
}

/// Whether `line`'s dictionary-checkable words are, on balance, not real words.
///
/// Returns `false` (never noise) for a line with fewer than
/// [`MIN_DICT_CANDIDATES_FOR_LINE`] checkable words — see that constant's doc comment — for a line
/// that holds a common prose function word, and for a line whose mean word confidence reaches
/// `confidence_floor`.
fn is_dictionary_noise_line(line: &HocrLineInfo, filter: &DictionaryLineFilter<'_>, confidence_floor: f64) -> bool {
    let mut candidates = 0usize;
    let mut invalid = 0usize;
    for word in &line.words {
        let text = word.text.trim();
        if text.chars().count() < MIN_WORD_LEN_FOR_DICT_CHECK || !text.chars().all(|c| c.is_alphabetic()) {
            continue;
        }
        match (filter.is_valid_word)(text) {
            Some(true) => candidates += 1,
            Some(false) => {
                candidates += 1;
                invalid += 1;
            }
            None => {}
        }
    }
    if candidates < MIN_DICT_CANDIDATES_FOR_LINE {
        return false;
    }
    if (invalid as f64 / candidates as f64) <= filter.max_invalid_ratio {
        return false;
    }
    if line_holds_prose_function_word(line) {
        return false;
    }
    !mean_word_confidence(line).is_some_and(|mean| mean >= confidence_floor)
}

/// Whether any word on `line` holds a numeral: a dictionary cannot judge a number, and a number
/// the OCR read is data, so dropping its line loses it from the content. ~keep
fn holds_numeral(line: &HocrLineInfo) -> bool {
    line.words.iter().any(|word| word.text.chars().any(char::is_numeric))
}

fn line_matches_rejected_table_words(line: &HocrLineInfo, protected_words: &HashSet<PositionedWord>) -> bool {
    line.words.iter().all(|word| {
        word.x0 < word.x1
            && word.y0 < word.y1
            && protected_words.contains(&([word.x0, word.y0, word.x1, word.y1], word.text.clone()))
    })
}

/// Attribute key holding the paragraph's average word font size (points, as a
/// decimal string). Consumed by markdown assembly to promote large-font
/// paragraphs to headings (#185).
pub(crate) const HOCR_FONT_SIZE_ATTRIBUTE: &str = "x_fsize";

/// Attribute key holding the paragraph's average word text-rotation angle in
/// degrees (as a decimal string), when any word reported a non-zero angle.
pub(crate) const HOCR_TEXT_ANGLE_ATTRIBUTE: &str = "textangle";

/// Attribute key holding the paragraph's average line x-height in pixels (as
/// a decimal string), averaged over lines that reported an `x_size` on their
/// `ocr_line`/`ocrx_line` title. x-height is a better heading signal than raw
/// bbox height because it is insensitive to ascender/descender mix.
pub(crate) const HOCR_X_HEIGHT_ATTRIBUTE: &str = "x_size";

/// Attribute key holding the paragraph's average line ascender height in
/// pixels (as a decimal string).
pub(crate) const HOCR_X_ASCENDERS_ATTRIBUTE: &str = "x_ascenders";

/// Attribute key holding the paragraph's average line descender height in
/// pixels (as a decimal string).
pub(crate) const HOCR_X_DESCENDERS_ATTRIBUTE: &str = "x_descenders";

/// Attribute key holding the paragraph's average line baseline slope (as a
/// decimal string), averaged over lines that reported a `baseline` on their
/// `ocr_line`/`ocrx_line` title.
pub(crate) const HOCR_BASELINE_SLOPE_ATTRIBUTE: &str = "baseline_slope";

/// Attribute key holding the paragraph's average line baseline constant
/// (pixels, as a decimal string).
pub(crate) const HOCR_BASELINE_CONST_ATTRIBUTE: &str = "baseline_const";

pub(crate) use crate::hocr_attributes::{HOCR_LINE_FONT_SIZES_ATTRIBUTE, HOCR_LINE_X_HEIGHTS_ATTRIBUTE};

/// Attribute key holding the fraction (0.0-1.0, as a decimal string) of the
/// paragraph's words that Tesseract reported as bold via `x_bold`. Only
/// populated on `ocrx_word` titles when `hocr_font_info` is enabled
/// (`ocr/processor/config.rs`). Boldness is an independent heading cue from
/// font size, restoring a signal `from_ocr_elements` consumed before it was
/// deleted as collateral of an unrelated refactor (commit `22161b0d1cc`).
pub(crate) const HOCR_BOLD_FRACTION_ATTRIBUTE: &str = "x_bold_fraction";

/// Attribute key holding the fraction (0.0-1.0, as a decimal string) of the
/// paragraph's words that Tesseract reported as italic via `x_italic`. Same
/// availability and provenance as [`HOCR_BOLD_FRACTION_ATTRIBUTE`].
pub(crate) const HOCR_ITALIC_FRACTION_ATTRIBUTE: &str = "x_italic_fraction";

/// Attribute key holding the most common font family name (from `x_font`)
/// among the paragraph's words, when at least one word reported one.
pub(crate) const HOCR_FONT_NAME_ATTRIBUTE: &str = "x_font";

/// Bold/italic fraction and dominant font name aggregated across a
/// paragraph's words.
struct WordStyleAggregate {
    bold_fraction: f64,
    italic_fraction: f64,
    dominant_font_name: Option<String>,
}

/// Aggregate the `x_bold`/`x_italic`/`x_font` hOCR word properties into
/// paragraph-level signals. `words` must be non-empty.
fn aggregate_word_style(words: &[&HocrWordInfo]) -> WordStyleAggregate {
    let word_count = words.len() as f64;
    let bold_count = words.iter().filter(|w| w.is_bold).count() as f64;
    let italic_count = words.iter().filter(|w| w.is_italic).count() as f64;

    let mut font_name_counts: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
    for word in words {
        if let Some(ref name) = word.font_name {
            *font_name_counts.entry(name.as_str()).or_insert(0) += 1;
        }
    }
    // Ascending name order with a strict comparison: ties go to the lexically smallest name.
    let dominant_font_name = font_name_counts
        .into_iter()
        .fold(None, |best: Option<(&str, u32)>, (name, count)| match best {
            Some((_, best_count)) if best_count >= count => best,
            _ => Some((name, count)),
        })
        .map(|(name, _)| name.to_string());

    WordStyleAggregate {
        bold_fraction: bold_count / word_count,
        italic_fraction: italic_count / word_count,
        dominant_font_name,
    }
}

/// Render one optional numeric value per line as a comma-joined string,
/// preserving line position (a missing value becomes an empty field) so a
/// downstream consumer can zip the result back up against `text.split('\n')`.
fn join_per_line_values(values: &[Option<f64>]) -> String {
    values
        .iter()
        .map(|value| value.map(format_decimal).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(",")
}

/// Format a float without a trailing `.0` for whole numbers, matching the
/// existing paragraph-average attribute formatting (`f64::to_string`).
fn format_decimal(value: f64) -> String {
    value.to_string()
}

/// Parse a single `<p class="ocr_par">` (or `<span class="ocr_par">`) and all nested
/// content up to the matching closing tag.
///
/// `par_tag` is the lowercase tag name of the paragraph element (e.g. "p", "span", "div").
/// Depth tracking uses ONLY matching tag names to find the paragraph's closing tag.
/// This prevents inner elements (lines, words, formatting) from interfering with
/// the paragraph boundary detection — even if their subtrees are malformed.
///
/// Returns the constructed element (if any words were found) and the byte position
/// after the closing tag.
fn parse_paragraph(
    html: &str,
    start: usize,
    page: u32,
    element_index: u32,
    par_tag: &str,
    line_policy: &mut HocrLinePolicy<'_>,
    retained_word_confidence_stats: &mut RetainedWordConfidenceStats,
) -> ParsedParagraph {
    let bytes = html.as_bytes();
    let mut pos = start;

    let mut lines: Vec<HocrLineInfo> = Vec::new();
    let mut current_line = HocrLineInfo::default();
    let mut in_line = false;

    let mut depth: u32 = 1;

    while pos < bytes.len() {
        let Some(tag_start) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) else {
            break;
        };
        let Some(tag_end) = memchr(b'>', &bytes[tag_start..]).map(|i| tag_start + i) else {
            break;
        };
        let tag_content = &html[tag_start + 1..tag_end];
        pos = tag_end + 1;

        if let Some(stripped) = tag_content.strip_prefix('/') {
            let closing_name = stripped.trim().to_ascii_lowercase();
            if closing_name == par_tag {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    if !current_line.words.is_empty() {
                        lines.push(std::mem::take(&mut current_line));
                    }
                    break;
                }
            }
            continue;
        }

        if tag_content.ends_with('/') {
            continue;
        }

        let tag_name = tag_content.split_whitespace().next().unwrap_or("").to_ascii_lowercase();

        if is_line_tag(tag_content) {
            if in_line && !current_line.words.is_empty() {
                lines.push(std::mem::take(&mut current_line));
            }
            in_line = true;
            let title = extract_title_attr(tag_content);
            let props = parse_title_properties(&title);
            current_line.x_size = props.x_size;
            current_line.x_ascenders = props.x_ascenders;
            current_line.x_descenders = props.x_descenders;
            current_line.baseline = props.baseline;
            if tag_name == par_tag {
                depth += 1;
            }
            continue;
        }

        if has_class(tag_content, "ocrx_word") {
            let title = extract_title_attr(tag_content);
            let props = parse_title_properties(&title);

            let (word_text, word_end) = extract_inner_text(html, pos, &tag_name);
            let decoded = decode_html_entities(&word_text);
            let normalized = text_without_underscore_marks(decoded.trim());
            let trimmed = normalized.trim();

            pos = word_end;

            if !trimmed.is_empty() {
                if line_policy.words_read >= line_policy.word_limit.unwrap_or(MAX_HOCR_WORDS) {
                    line_policy.word_limit_reached = true;
                    continue;
                }
                line_policy.words_read += 1;
                let (x0, y0, x1, y1) = props.bbox.unwrap_or((0, 0, 0, 0));
                current_line.words.push(HocrWordInfo {
                    input_offset: tag_start,
                    text: trimmed.to_string(),
                    x0,
                    y0,
                    x1,
                    y1,
                    confidence: props.x_wconf,
                    font_size: props.x_fsize,
                    text_angle: props.textangle,
                    font_name: props.x_font,
                    is_bold: props.x_bold,
                    is_italic: props.x_italic,
                });
            }
            continue;
        }

        if tag_name == par_tag {
            depth += 1;
        }
    }

    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    if let Some(count) = line_policy.raw_line_count.as_mut() {
        **count = count.saturating_add(lines.len());
    }
    let mut flagged_line_count = 0usize;
    let mut kept_numeral_line_count = 0usize;
    if let Some(filter) = line_policy.dictionary_filter {
        let lines_before = lines.len();
        let confidence_floor = if line_policy.unjudged_language {
            MIN_UNJUDGED_LANGUAGE_LINE_MEAN_WCONF
        } else {
            MIN_CONFIDENT_LINE_MEAN_WCONF
        };
        lines.retain(|line| {
            let noise = is_dictionary_noise_line(line, filter, confidence_floor)
                && !line_policy
                    .protected_words
                    .is_some_and(|words| line_matches_rejected_table_words(line, words));
            // A number the OCR read is data the dictionary cannot judge, so its line stays. It still
            // counts as judged noise: table detection, the scan-grid and sparse-grid proofs, the
            // reparse of fragmented table rows and the restore of rejected table words read that count. ~keep
            let keep_numeral = noise && holds_numeral(line);
            kept_numeral_line_count += usize::from(keep_numeral);
            !noise || keep_numeral
        });
        flagged_line_count = lines_before - lines.len() + kept_numeral_line_count;
        if flagged_line_count > 0 {
            tracing::debug!(
                page,
                flagged_line_count,
                kept_numeral_line_count,
                max_invalid_ratio = filter.max_invalid_ratio,
                "judged OCR line(s) as noise because their dictionary-checkable words are mostly not real words"
            );
        }
    }

    if let Some(kept) = line_policy.kept_lines {
        lines.retain(|line| line_box(line).is_some_and(|bounds| kept.contains(&bounds)));
    }
    if let Some((bbox, rows)) = line_policy.table_rows.as_mut() {
        lines.retain(|line| {
            !line_is_inside_table(line, bbox)
                || !rows.claim(line.words.iter().flat_map(|word| word.text.split_whitespace()))
        });
    }

    if let Some(words) = line_policy.claimed_words.as_mut() {
        lines.retain(|line| !claim_proved_table_fragment(line, words));
    }

    if let Some(replacements) = line_policy.replacements {
        for line in &mut lines {
            let Some(words) = line_box(line).and_then(|bounds| replacements.get(&bounds)) else {
                continue;
            };
            let old = std::mem::take(&mut line.words);
            // The line keeps the height of the first read, whatever boxes the second read gives its words: the
            // font size and the heading decision of the line come from that height. ~keep
            let top = old.iter().map(|word| word.y0).min();
            let bottom = old.iter().map(|word| word.y1).max();
            line.words = words
                .iter()
                .filter_map(|word| {
                    let overlap =
                        |old: &HocrWordInfo| i64::from(old.x1.min(word.bbox[2])) - i64::from(old.x0.max(word.bbox[0]));
                    let donor = old.iter().max_by_key(|candidate| overlap(candidate))?;
                    Some(HocrWordInfo {
                        input_offset: donor.input_offset,
                        text: word.text.clone(),
                        x0: word.bbox[0],
                        y0: top.unwrap_or(word.bbox[1]),
                        x1: word.bbox[2],
                        y1: bottom.unwrap_or(word.bbox[3]),
                        confidence: Some(word.confidence),
                        font_size: donor.font_size,
                        text_angle: donor.text_angle,
                        font_name: donor.font_name.clone(),
                        is_bold: donor.is_bold,
                        is_italic: donor.is_italic,
                    })
                })
                .collect();
        }
    }
    #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
    if let Some(sink) = line_policy.line_sink.as_mut() {
        sink.extend(lines.iter().filter_map(line_summary));
    }

    let all_words: Vec<&HocrWordInfo> = lines.iter().flat_map(|l| l.words.iter()).collect();
    if all_words.is_empty() {
        return (None, pos, (flagged_line_count, kept_numeral_line_count));
    }

    let style = aggregate_word_style(&all_words);

    let text = serialize_selected_hocr_lines(
        &lines,
        element_index,
        line_policy.letter_spaced_pitch,
        line_policy.occurrences.as_deref_mut(),
    );

    let mut min_x0 = u32::MAX;
    let mut min_y0 = u32::MAX;
    let mut max_x1 = 0u32;
    let mut max_y1 = 0u32;
    let mut conf_sum = 0.0f64;
    let mut conf_count = 0u32;
    let mut font_size_sum = 0u32;
    let mut font_size_count = 0u32;
    let mut angle_sum = 0.0f64;
    let mut angle_count = 0u32;

    for word in &all_words {
        if word.x1 > 0 || word.y1 > 0 {
            min_x0 = min_x0.min(word.x0);
            min_y0 = min_y0.min(word.y0);
            max_x1 = max_x1.max(word.x1);
            max_y1 = max_y1.max(word.y1);
        }
        if let Some(c) = word.confidence {
            conf_sum += c;
            conf_count += 1;
            retained_word_confidence_stats.record(c);
        }
        if let Some(fs) = word.font_size {
            font_size_sum += fs;
            font_size_count += 1;
        }
        if let Some(angle) = word.text_angle {
            angle_sum += angle;
            angle_count += 1;
        }
    }

    let mut x_size_sum = 0.0f64;
    let mut x_size_count = 0u32;
    let mut x_ascenders_sum = 0.0f64;
    let mut x_ascenders_count = 0u32;
    let mut x_descenders_sum = 0.0f64;
    let mut x_descenders_count = 0u32;
    let mut baseline_slope_sum = 0.0f64;
    let mut baseline_const_sum = 0.0f64;
    let mut baseline_count = 0u32;

    for line in &lines {
        if let Some(x_size) = line.x_size {
            x_size_sum += x_size;
            x_size_count += 1;
        }
        if let Some(ascenders) = line.x_ascenders {
            x_ascenders_sum += ascenders;
            x_ascenders_count += 1;
        }
        if let Some(descenders) = line.x_descenders {
            x_descenders_sum += descenders;
            x_descenders_count += 1;
        }
        if let Some((slope, constant)) = line.baseline {
            baseline_slope_sum += slope;
            baseline_const_sum += f64::from(constant);
            baseline_count += 1;
        }
    }

    // Per-line font size / x-height, aligned to the `\n`-separated lines of
    // `text` above, so a downstream consumer can recover line-level detail
    // instead of only the paragraph mean (#667, #669).
    let line_font_sizes: Vec<Option<f64>> = lines
        .iter()
        .map(|line| {
            let sizes: Vec<f64> = line.words.iter().filter_map(|w| w.font_size).map(f64::from).collect();
            if sizes.is_empty() {
                None
            } else {
                Some(sizes.iter().sum::<f64>() / sizes.len() as f64)
            }
        })
        .collect();
    let line_x_heights: Vec<Option<f64>> = lines.iter().map(|line| line.x_size).collect();
    let any_line_font_size = line_font_sizes.iter().any(Option::is_some);
    let any_line_x_height = line_x_heights.iter().any(Option::is_some);

    let has_valid_bbox = max_x1 > 0 || max_y1 > 0;

    let bbox = if has_valid_bbox {
        Some(BoundingBox {
            x0: min_x0 as f64,
            y0: min_y0 as f64,
            x1: max_x1 as f64,
            y1: max_y1 as f64,
        })
    } else {
        None
    };

    let ocr_geometry = if has_valid_bbox {
        Some(OcrBoundingGeometry::Rectangle {
            left: min_x0,
            top: min_y0,
            width: max_x1.saturating_sub(min_x0),
            height: max_y1.saturating_sub(min_y0),
        })
    } else {
        None
    };

    let ocr_confidence = if conf_count > 0 {
        #[cfg(feature = "ocr")]
        {
            Some(OcrConfidence::from_tesseract(conf_sum / conf_count as f64))
        }
        #[cfg(not(feature = "ocr"))]
        {
            Some(OcrConfidence {
                recognition: (conf_sum / conf_count as f64) / 100.0,
                detection: None,
            })
        }
    } else {
        None
    };

    let kind = ElementKind::OcrText {
        level: OcrElementLevel::Block,
    };

    let mut elem = InternalElement::text(kind, text, 0)
        .with_page(page)
        .with_index(element_index);

    elem.bbox = bbox;
    elem.ocr_geometry = ocr_geometry;
    elem.ocr_confidence = ocr_confidence;

    if font_size_count > 0 {
        let avg_font_size = font_size_sum as f64 / font_size_count as f64;
        elem.attributes
            .get_or_insert_with(Default::default)
            .insert(HOCR_FONT_SIZE_ATTRIBUTE.to_string(), avg_font_size.to_string());
    }
    if angle_count > 0 {
        let avg_angle = angle_sum / angle_count as f64;
        if avg_angle.abs() > 0.0 {
            elem.attributes
                .get_or_insert_with(Default::default)
                .insert(HOCR_TEXT_ANGLE_ATTRIBUTE.to_string(), avg_angle.to_string());
        }
    }
    if x_size_count > 0 {
        let avg_x_size = x_size_sum / f64::from(x_size_count);
        elem.attributes
            .get_or_insert_with(Default::default)
            .insert(HOCR_X_HEIGHT_ATTRIBUTE.to_string(), avg_x_size.to_string());
    }
    if x_ascenders_count > 0 {
        let avg_ascenders = x_ascenders_sum / f64::from(x_ascenders_count);
        elem.attributes
            .get_or_insert_with(Default::default)
            .insert(HOCR_X_ASCENDERS_ATTRIBUTE.to_string(), avg_ascenders.to_string());
    }
    if x_descenders_count > 0 {
        let avg_descenders = x_descenders_sum / f64::from(x_descenders_count);
        elem.attributes
            .get_or_insert_with(Default::default)
            .insert(HOCR_X_DESCENDERS_ATTRIBUTE.to_string(), avg_descenders.to_string());
    }
    if baseline_count > 0 {
        let avg_slope = baseline_slope_sum / f64::from(baseline_count);
        let avg_const = baseline_const_sum / f64::from(baseline_count);
        let attrs = elem.attributes.get_or_insert_with(Default::default);
        attrs.insert(HOCR_BASELINE_SLOPE_ATTRIBUTE.to_string(), avg_slope.to_string());
        attrs.insert(HOCR_BASELINE_CONST_ATTRIBUTE.to_string(), avg_const.to_string());
    }
    if any_line_font_size {
        elem.attributes.get_or_insert_with(Default::default).insert(
            HOCR_LINE_FONT_SIZES_ATTRIBUTE.to_string(),
            join_per_line_values(&line_font_sizes),
        );
    }
    if any_line_x_height {
        elem.attributes.get_or_insert_with(Default::default).insert(
            HOCR_LINE_X_HEIGHTS_ATTRIBUTE.to_string(),
            join_per_line_values(&line_x_heights),
        );
    }
    {
        let attrs = elem.attributes.get_or_insert_with(Default::default);
        attrs.insert(
            HOCR_BOLD_FRACTION_ATTRIBUTE.to_string(),
            style.bold_fraction.to_string(),
        );
        attrs.insert(
            HOCR_ITALIC_FRACTION_ATTRIBUTE.to_string(),
            style.italic_fraction.to_string(),
        );
        if let Some(font_name) = style.dominant_font_name {
            attrs.insert(HOCR_FONT_NAME_ATTRIBUTE.to_string(), font_name);
        }
    }

    (
        Some((elem, word_lines_of(&lines))),
        pos,
        (flagged_line_count, kept_numeral_line_count),
    )
}

/// The words of each line with their boxes in pixels. A word with no box holds zeros. ~keep
fn word_lines_of(lines: &[HocrLineInfo]) -> Vec<Vec<OcrWordBox>> {
    lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| OcrWordBox {
                    text: word.text.as_str().into(),
                    bounds: if word.x1 > word.x0 && word.y1 > word.y0 {
                        [word.x0 as f32, word.y0 as f32, word.x1 as f32, word.y1 as f32]
                    } else {
                        [0.0; 4]
                    },
                })
                .collect()
        })
        .collect()
}

/// Turns the pixel boxes of `lines` into fractions of the page box of the read: a fraction holds for the page
/// at any raster size. Lines with no page box to count from keep no word box. ~keep
fn words_as_page_fractions(lines: &mut Vec<Vec<OcrWordBox>>, page_box: Option<(u32, u32, u32, u32)>) {
    let Some((left, top, right, bottom)) = page_box.filter(|(left, top, right, bottom)| right > left && bottom > top)
    else {
        lines.clear();
        return;
    };
    let (width, height) = ((right - left) as f32, (bottom - top) as f32);
    for word in lines.iter_mut().flatten() {
        let [x0, y0, x1, y1] = word.bounds;
        if x1 > x0 && y1 > y0 {
            word.bounds = [
                (x0 - left as f32) / width,
                (y0 - top as f32) / height,
                (x1 - left as f32) / width,
                (y1 - top as f32) / height,
            ];
        }
    }
}

fn serialize_selected_hocr_lines(
    lines: &[HocrLineInfo],
    element: u32,
    letter_spaced_pitch: Option<f64>,
    mut capture: Option<&mut HocrOccurrenceCapture>,
) -> String {
    let mut text = String::new();
    for (line_index, line) in lines.iter().enumerate() {
        if line_index != 0 {
            text.push('\n');
        }
        let letter_spaced_pitch = crate::table_core::word_spacing::line_letter_spaced_pitch(
            line.words.iter().map(|word| {
                let glyphs = word.text.chars().filter(|character| !character.is_whitespace()).count();
                (f64::from(word.x0), f64::from(word.x1), glyphs)
            }),
            letter_spaced_pitch,
        );
        for (word_index, word) in line.words.iter().enumerate() {
            if let Some(previous) = word_index.checked_sub(1).map(|index| &line.words[index]) {
                let gap = hocr_word_gap(previous, word);
                if !crate::table_core::word_spacing::joins_without_space(&previous.text, &word.text, gap)
                    && !crate::table_core::word_spacing::joins_letter_spaced(gap, letter_spaced_pitch)
                {
                    text.push(' ');
                }
            }
            let start = text.len();
            text.push_str(&word.text);
            if let Some(capture) = capture.as_mut() {
                capture.record(element, start..text.len(), word);
            }
        }
    }
    text
}

/// [`crate::table_core::word_spacing::letter_spaced_pitch`] of the `ocrx_word`s of `hocr_html`, each
/// line being the words after one [`is_line_tag`] tag.
fn hocr_letter_spaced_pitch(hocr_html: &str) -> Option<f64> {
    let bytes = hocr_html.as_bytes();
    let mut lines: Vec<Vec<(f64, f64, usize)>> = Vec::new();
    let mut pos = 0;
    while let Some(tag_start) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) {
        let Some(tag_end) = memchr(b'>', &bytes[tag_start..]).map(|i| tag_start + i) else {
            break;
        };
        let tag_content = &hocr_html[tag_start + 1..tag_end];
        pos = tag_end + 1;
        if tag_content.starts_with('/') || tag_content.ends_with('/') {
            continue;
        }
        if is_line_tag(tag_content) {
            lines.push(Vec::new());
        } else if has_class(tag_content, "ocrx_word")
            && let Some(line) = lines.last_mut()
            && let Some((x0, _, x1, _)) = parse_title_properties(&extract_title_attr(tag_content)).bbox
        {
            let tag_name = tag_content.split_whitespace().next().unwrap_or("");
            let (word_text, word_end) = extract_inner_text(hocr_html, pos, tag_name);
            pos = word_end;
            let glyphs = decode_html_entities(&word_text)
                .chars()
                .filter(|character| !character.is_whitespace())
                .count();
            if glyphs > 0 {
                line.push((f64::from(x0), f64::from(x1), glyphs));
            }
        }
    }
    crate::table_core::word_spacing::letter_spaced_pitch(lines)
}

/// A word without a `bbox` parses as an all-zero box, which carries no gap. ~keep
fn hocr_word_gap(previous: &HocrWordInfo, next: &HocrWordInfo) -> Option<(f64, f64)> {
    let has_box = |word: &HocrWordInfo| word.x1 > word.x0 && word.y1 > word.y0;
    // Eager `then_some` would underflow the `u32` widths of a missing box. ~keep
    if !(has_box(previous) && has_box(next)) {
        return None;
    }
    Some(crate::table_core::word_spacing::box_gap(
        (
            previous.x0,
            previous.y0,
            previous.x1 - previous.x0,
            previous.y1 - previous.y0,
        ),
        (next.x0, next.y0, next.x1 - next.x0, next.y1 - next.y0),
    ))
}

impl HocrOccurrenceCapture {
    fn record(&mut self, element: u32, bytes: std::ops::Range<usize>, word: &HocrWordInfo) {
        const MAX_TRACKED_WORDS: usize = 1024;
        const MAX_TRACKED_TEXT_BYTES: usize = 16 * 1024;
        if self.exhausted {
            return;
        }
        self.serialized_bytes = self.serialized_bytes.saturating_add(word.text.len());
        if self.words.len() == MAX_TRACKED_WORDS || self.serialized_bytes > MAX_TRACKED_TEXT_BYTES {
            self.words.clear();
            self.exhausted = true;
            return;
        }
        self.words.push(HocrWordOccurrence {
            id: word.input_offset,
            element,
            bytes,
            bounds: [word.x0, word.y0, word.x1, word.y1],
        });
    }
}

fn claim_proved_table_fragment(line: &HocrLineInfo, words: &mut HashSet<PositionedWord>) -> bool {
    if line.words.is_empty() {
        return false;
    }
    let fragment: HashSet<_> = line
        .words
        .iter()
        .map(|word| ([word.x0, word.y0, word.x1, word.y1], word.text.clone()))
        .collect();
    if fragment.len() != line.words.len() || !fragment.is_subset(words) {
        return false;
    }
    for word in fragment {
        words.remove(&word);
    }
    true
}

fn line_is_inside_table(line: &HocrLineInfo, bbox: &BoundingBox) -> bool {
    !line.words.is_empty()
        && line.words.iter().all(|word| {
            word.x0 < word.x1
                && word.y0 < word.y1
                && f64::from(word.x0) >= bbox.x0
                && f64::from(word.y0) >= bbox.y0
                && f64::from(word.x1) <= bbox.x1
                && f64::from(word.y1) <= bbox.y1
        })
}

/// Check if a tag's class attribute contains the given class name.
fn has_class(tag_content: &str, cls: &str) -> bool {
    if let Some(class_start) = tag_content.find("class=") {
        let rest = &tag_content[class_start + 6..];
        // `rest` is empty when `class=` is the last thing in `tag_content` (a
        // truncated or malformed tag). `.first()` (not `.unwrap_or(..)` on the
        // whole byte) is required here: defaulting a missing byte to `b'"'`
        // would make the `quote` check below pass on an empty `rest`, and the
        // following `&rest[1..]` then panics slicing byte index 1 out of a
        // 0-length string.
        if let Some(quote) = rest.as_bytes().first().copied()
            && (quote == b'"' || quote == b'\'')
        {
            let inner = &rest[1..];
            if let Some(end) = inner.find(quote as char) {
                let class_value = &inner[..end];
                return class_value.split_whitespace().any(|c| c == cls);
            }
        }
    }
    false
}

/// Check if tag content opens a text line. Tesseract names the line span of heading, pull-out and
/// caption blocks `ocr_header`, `ocr_textfloat` and `ocr_caption` instead of `ocr_line`.
fn is_line_tag(tag_content: &str) -> bool {
    ["ocr_line", "ocrx_line", "ocr_header", "ocr_textfloat", "ocr_caption"]
        .iter()
        .any(|class| has_class(tag_content, class))
}

/// Check if tag content opens a layout block (`ocr_carea` or `ocrx_block`).
fn is_block_tag(tag_content: &str) -> bool {
    has_class(tag_content, "ocr_carea") || has_class(tag_content, "ocrx_block")
}

/// Check if tag content opens a paragraph element (`<p class="ocr_par">` or
/// `<span class="ocr_par">` etc.).
fn is_paragraph_tag(tag_content: &str) -> bool {
    has_class(tag_content, "ocr_par")
}

/// Extract the `title="..."` attribute value from raw tag content.
fn extract_title_attr(tag_content: &str) -> String {
    extract_attribute(tag_content, "title").unwrap_or_default()
}

/// Extract a quoted attribute value from raw tag content.
fn extract_attribute(tag_content: &str, attribute: &str) -> Option<String> {
    let marker = format!("{attribute}=");
    if let Some(attribute_start) = tag_content.find(&marker) {
        let rest = &tag_content[attribute_start + marker.len()..];
        // See the matching comment in `has_class`: `rest` can be empty when the
        // attribute marker is the last thing in `tag_content`, and defaulting a
        // missing byte to a quote char would make `&rest[1..]` panic below.
        if let Some(quote) = rest.as_bytes().first().copied()
            && (quote == b'"' || quote == b'\'')
        {
            let inner = &rest[1..];
            if let Some(end) = inner.find(quote as char) {
                return Some(inner[..end].to_string());
            }
        }
    }
    None
}

#[cfg(test)]
thread_local! {
    /// Tags visited by [`extract_inner_text`] on this thread, for its operation-count tests.
    static INNER_TEXT_TAG_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Tags visited by [`BlockEnds::of`] on this thread, for its operation-count tests.
    static BLOCK_END_TAG_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The text inside the element opened just before `start`, stripped of nested tags, and the byte
/// position after its closing tag.
///
/// Only tags named `tag_name` open or close a level, as in [`BlockEnds`], so an
/// unclosed tag of another name does not carry the read past the element.
fn extract_inner_text(html: &str, start: usize, tag_name: &str) -> (String, usize) {
    let bytes = html.as_bytes();
    let mut result = String::new();
    let mut pos = start;
    let mut depth: u32 = 1;

    while pos < bytes.len() && depth > 0 {
        if let Some(lt) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) {
            result.push_str(&html[pos..lt]);

            if let Some(gt) = memchr(b'>', &bytes[lt..]).map(|i| lt + i) {
                #[cfg(test)]
                INNER_TEXT_TAG_VISITS.with(|visits| visits.set(visits.get() + 1));
                let tag = &html[lt + 1..gt];
                let closing = tag.strip_prefix('/');
                let name = closing.unwrap_or(tag).split_whitespace().next().unwrap_or("");
                if name.eq_ignore_ascii_case(tag_name) {
                    if closing.is_some() {
                        depth -= 1;
                    } else if !tag.ends_with('/') {
                        depth += 1;
                    }
                }
                pos = gt + 1;
            } else {
                break;
            }
        } else {
            result.push_str(&html[pos..]);
            break;
        }
    }

    (result, pos)
}

/// Where each layout block of a document ends, found for all of them in one pass.
struct BlockEnds {
    /// The byte position after a block's closing tag, by the position after its opening tag.
    closed: HashMap<usize, usize>,
    /// The position after the document's last tag, where a block that is never closed ends.
    unclosed: usize,
}

impl BlockEnds {
    fn of(html: &str) -> Self {
        let bytes = html.as_bytes();
        let mut closed = HashMap::new();
        // The open tags of each name, innermost last, each with its opening position if it is a block. ~keep
        let mut open: HashMap<String, Vec<Option<usize>>> = HashMap::new();
        let mut pos = 0;

        while let Some(lt) = memchr(b'<', &bytes[pos..]).map(|i| pos + i) {
            let Some(gt) = memchr(b'>', &bytes[lt..]).map(|i| lt + i) else {
                break;
            };
            #[cfg(test)]
            BLOCK_END_TAG_VISITS.with(|visits| visits.set(visits.get() + 1));
            let tag = &html[lt + 1..gt];
            pos = gt + 1;

            let closing = tag.strip_prefix('/');
            if closing.is_none() && tag.ends_with('/') {
                continue;
            }
            let name = closing.unwrap_or(tag).split_whitespace().next().unwrap_or("");
            let name = name.to_ascii_lowercase();
            if closing.is_some() {
                if let Some(start) = open.get_mut(&name).and_then(Vec::pop).flatten() {
                    closed.insert(start, pos);
                }
            } else {
                open.entry(name).or_default().push(is_block_tag(tag).then_some(pos));
            }
        }

        Self { closed, unclosed: pos }
    }

    /// The end of the block whose opening tag ends at `start`.
    fn end_of(&self, start: usize) -> usize {
        self.closed.get(&start).copied().unwrap_or(self.unclosed)
    }
}

/// Decode common HTML entities in text content, once: the output of one entity is never read as
/// part of another, so a page that prints `&lt;` (written by Tesseract as `&amp;lt;`) keeps it.
fn decode_html_entities(text: &str) -> String {
    const ENTITIES: [(&str, char); 8] = [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&#39;", '\''),
        ("&apos;", '\''),
        ("&#x27;", '\''),
        ("&nbsp;", ' '),
    ];
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let (entity_len, character) = ENTITIES
            .iter()
            .find(|(entity, _)| rest.starts_with(entity))
            .map_or((1, '&'), |&(entity, character)| (entity.len(), character));
        decoded.push(character);
        rest = &rest[entity_len..];
    }
    decoded.push_str(rest);
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One paragraph holding one line of `words`, each an `ocrx_word` span with a box, set far
    /// enough apart that they stay separate words.
    fn one_line_hocr(words: &[String]) -> String {
        let mut hocr = String::from(r#"<p class="ocr_par"><span class="ocr_line">"#);
        for (index, word) in words.iter().enumerate() {
            let left = 10 + 100 * index;
            let right = left + 20;
            hocr.push_str(&format!(
                r#"<span class="ocrx_word" title="bbox {left} 10 {right} 20; x_wconf 90">{word}</span> "#
            ));
        }
        hocr.push_str("</span></p>");
        hocr
    }

    fn parse_counting_tag_visits(hocr: &str) -> (Vec<String>, usize) {
        INNER_TEXT_TAG_VISITS.with(|visits| visits.set(0));
        let doc = parse_hocr_to_internal_document(hocr);
        let texts = doc.elements.into_iter().map(|element| element.text).collect();
        (texts, INNER_TEXT_TAG_VISITS.with(std::cell::Cell::get))
    }

    #[test]
    fn entities_are_decoded_once() {
        assert_eq!(decode_html_entities("&amp;lt;br&amp;gt;"), "&lt;br&gt;");
        assert_eq!(decode_html_entities("&amp;amp;"), "&amp;");
        assert_eq!(decode_html_entities("a &lt; b &amp; c &d &"), "a < b & c &d &");
    }

    #[test]
    fn heading_caption_and_pull_out_line_spans_are_lines() {
        for class in ["ocr_header", "ocr_caption", "ocr_textfloat"] {
            let hocr = format!(
                r#"<p class="ocr_par">
                <span class="{class}" title="bbox 10 10 130 30; x_size 20">
                <span class="ocrx_word" title="bbox 10 10 60 30; x_wconf 90">First</span>
                <span class="ocrx_word" title="bbox 70 10 130 30; x_wconf 90">line</span></span>
                <span class="{class}" title="bbox 10 40 130 60; x_size 20">
                <span class="ocrx_word" title="bbox 10 40 60 60; x_wconf 90">second</span>
                <span class="ocrx_word" title="bbox 70 40 130 60; x_wconf 90">line</span></span></p>"#
            );

            let doc = parse_hocr_to_internal_document(&hocr);
            let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();

            assert_eq!(texts, vec!["First line\nsecond line"], "{class}");
        }
    }

    #[test]
    fn should_end_each_word_at_its_own_close_when_another_tag_inside_it_is_unclosed() {
        let hocr = one_line_hocr(&vec!["ab<br>".to_string(); 1_000]);

        let (texts, visits) = parse_counting_tag_visits(&hocr);

        assert_eq!(texts, vec![vec!["ab"; 1_000].join(" ")]);
        // Two passes over two tags of each word: the letter-spacing scan and the paragraph read.
        assert_eq!(visits, 4_000);
    }

    #[test]
    fn should_read_a_word_holding_10_000_nested_tags_within_a_linear_count() {
        let hocr = one_line_hocr(&[format!("{}ab", "<em>".repeat(10_000)), "cd".to_string()]);

        let (texts, visits) = parse_counting_tag_visits(&hocr);

        assert_eq!(texts, vec!["ab cd".to_string()]);
        assert_eq!(visits, 2 * (10_000 + 1) + 2);
    }

    /// The block id of each element, and the tags visited to find where the blocks end.
    fn parse_counting_block_visits(hocr: &str) -> (Vec<Option<String>>, usize) {
        BLOCK_END_TAG_VISITS.with(|visits| visits.set(0));
        let doc = parse_hocr_to_internal_document(hocr);
        let ids = doc
            .elements
            .iter()
            .map(|element| {
                element
                    .attributes
                    .as_ref()
                    .and_then(|attributes| attributes.get(HOCR_BLOCK_ID_ATTRIBUTE))
                    .cloned()
            })
            .collect();
        (ids, BLOCK_END_TAG_VISITS.with(std::cell::Cell::get))
    }

    const BLOCK_OPENING: &str = r#"<div class="ocr_carea">"#;

    #[test]
    fn should_find_the_ends_of_10_000_nested_blocks_in_one_pass() {
        let paragraph = one_line_hocr(&["ab".to_string()]);
        let hocr = format!(
            "{}{paragraph}{}{paragraph}",
            BLOCK_OPENING.repeat(10_000),
            "</div>".repeat(10_000)
        );

        let (ids, visits) = parse_counting_block_visits(&hocr);

        let innermost_start = 9_999 * BLOCK_OPENING.len();
        let innermost_end = 10_000 * BLOCK_OPENING.len() + paragraph.len() + "</div>".len();
        assert_eq!(
            ids,
            vec![Some(format!("hocr-block-{innermost_start}-{innermost_end}")), None]
        );
        // Two tags per block and the tags of the two paragraphs.
        assert_eq!(visits, 20_000 + 2 * paragraph.matches('<').count());
    }

    #[test]
    fn should_end_10_000_unclosed_blocks_at_the_last_tag() {
        let paragraph = one_line_hocr(&["ab".to_string()]);
        let hocr = format!("{}{paragraph} tail", BLOCK_OPENING.repeat(10_000));

        let (ids, visits) = parse_counting_block_visits(&hocr);

        let innermost_start = 9_999 * BLOCK_OPENING.len();
        let end = hocr.len() - " tail".len();
        assert_eq!(ids, vec![Some(format!("hocr-block-{innermost_start}-{end}"))]);
        assert_eq!(visits, 10_000 + paragraph.matches('<').count());
    }

    #[test]
    fn should_match_each_block_close_by_tag_name() {
        let paragraph = one_line_hocr(&["ab".to_string()]);
        // The span block outlives the div block that opened before it.
        let hocr = format!(
            r#"<div class="ocr_carea" id="a"><span class="ocrx_block" id="b"></DIV>{paragraph}</span>{paragraph}"#
        );

        let (ids, _) = parse_counting_block_visits(&hocr);

        assert_eq!(ids, vec![Some("b".to_string()), None]);
    }

    #[test]
    fn should_leave_out_the_words_past_the_word_limit() {
        let words: Vec<String> = ["one", "two", "three"].map(String::from).to_vec();
        let hocr = one_line_hocr(&words);
        let mut policy = HocrLinePolicy {
            word_limit: Some(2),
            ..Default::default()
        };

        let parsed = parse_hocr_document_with_policy(&hocr, 1, &mut policy);

        let texts: Vec<&str> = parsed
            .document
            .elements
            .iter()
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(texts, vec!["one two"]);
        assert!(policy.word_limit_reached);
    }

    #[test]
    fn test_empty_hocr() {
        let doc = parse_hocr_to_internal_document("");
        assert!(doc.elements.is_empty());
    }

    #[test]
    fn test_single_page_single_paragraph() {
        let hocr = r#"<div class="ocr_page" title="bbox 0 0 1000 1500; ppageno 0">
            <p class="ocr_par" title="bbox 100 100 900 200">
                <span class="ocr_line" title="bbox 100 100 900 150">
                    <span class="ocrx_word" title="bbox 100 100 200 140; x_wconf 95">Hello</span>
                    <span class="ocrx_word" title="bbox 210 100 350 140; x_wconf 90">World</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let elements = doc.elements;

        assert_eq!(elements.len(), 1);

        let elem = &elements[0];
        assert_eq!(elem.text, "Hello World");
        assert_eq!(elem.page, Some(1));

        let bbox = elem.bbox.as_ref().unwrap();
        assert_eq!(bbox.x0, 100.0);
        assert_eq!(bbox.y0, 100.0);
        assert_eq!(bbox.x1, 350.0);
        assert_eq!(bbox.y1, 140.0);

        let conf = elem.ocr_confidence.as_ref().unwrap();
        assert!((conf.recognition - 0.925).abs() < 0.01);
    }

    /// One paragraph whose lines hold `(word, gap after it)` pairs, `pitch` pixels per glyph.
    fn spaced_hocr(pitch: u32, lines: &[&[(&str, u32)]]) -> String {
        let mut hocr =
            String::from(r#"<div class="ocr_page" title="bbox 0 0 3000 3000; ppageno 0"><p class="ocr_par">"#);
        for (index, line) in lines.iter().enumerate() {
            let top = 100 + 60 * index as u32;
            hocr.push_str(r#"<span class="ocr_line">"#);
            let mut left = 100;
            for (word, gap) in *line {
                let right = left + pitch * word.chars().count() as u32;
                hocr.push_str(&format!(
                    r#"<span class="ocrx_word" title="bbox {left} {top} {right} {}; x_wconf 90">{word}</span>"#,
                    top + 40
                ));
                left = right + gap;
            }
            hocr.push_str("</span>");
        }
        hocr.push_str("</p></div>");
        hocr
    }

    #[test]
    fn letter_spaced_fixed_pitch_words_split_inside_a_word_are_joined() {
        let hocr = spaced_hocr(
            24,
            &[
                &[("CENTRAL", 38), ("TEXAS", 37), ("GEOTECHNICAL", 39), ("MEMORANDUM", 0)],
                &[
                    ("SUMMARY", 36),
                    ("OF", 40),
                    ("FIELD", 34),
                    ("OBSERVATI", 22),
                    ("ONS:", 0),
                ],
                &[("Concrete", 38), ("pour", 42), ("cleared", 28), ("Thursday", 0)],
            ],
        );

        let doc = parse_hocr_to_internal_document(&hocr);

        assert_eq!(
            doc.elements[0].text,
            "CENTRAL TEXAS GEOTECHNICAL MEMORANDUM\nSUMMARY OF FIELD OBSERVATIONS:\nConcrete pour cleared Thursday"
        );
    }

    #[test]
    fn proportional_words_closer_than_a_glyph_keep_their_space() {
        let hocr = spaced_hocr(
            24,
            &[
                &[("CENTRAL", 8), ("TEXAS", 7), ("GEOTECHNICAL", 9), ("MEMORANDUM", 0)],
                &[("SUMMARY", 6), ("OF", 10), ("FIELD", 4), ("OBSERVATI", 12), ("ONS:", 0)],
                &[("Concrete", 8), ("pour", 12), ("cleared", 8), ("Thursday", 0)],
            ],
        );

        let doc = parse_hocr_to_internal_document(&hocr);

        assert_eq!(
            doc.elements[0].text,
            "CENTRAL TEXAS GEOTECHNICAL MEMORANDUM\nSUMMARY OF FIELD OBSERVATI ONS:\nConcrete pour cleared Thursday"
        );
    }

    #[test]
    fn numeric_choices_separated_by_blank_marks_remain_distinct_words() {
        let hocr = r#"<div class="ocr_page" title="bbox 0 0 1000 1500; ppageno 0">
            <p class="ocr_par" title="bbox 100 100 900 200">
                <span class="ocr_line" title="bbox 100 100 900 150">
                    <span class="ocrx_word" title="bbox 100 100 300 140; x_wconf 95">$30__.$25</span>
                    <span class="ocrx_word" title="bbox 310 100 450 140; x_wconf 95">file_name</span>
                </span>
            </p>
        </div>"#;

        let document = parse_hocr_to_internal_document(hocr);

        assert_eq!(document.elements[0].text, "$30 .$25 file_name");
    }

    /// Regression test: Tesseract numbers every single-image `recognize()` call's hOCR page
    /// as `ppageno 0`, since each `perform_ocr` call only ever loads one image. When that
    /// image is page 2 of a larger document, the parser must report the caller-supplied true
    /// page number rather than the ppageno-derived `1` every single-image hOCR call would
    /// otherwise produce for every page of the document.
    ///
    /// Fails against unfixed code: before `parse_hocr_to_internal_document_with_page_offset`
    /// existed, this exact hOCR (`ppageno 0`, identical to what Tesseract emits for page 2 of
    /// a document, page 5, or any other page) could only be parsed by
    /// `parse_hocr_to_internal_document`/`_with_dictionary_filter`, both of which hardcode the
    /// offset to `1` -- so every page of a multi-page source would assert `elem.page ==
    /// Some(1)`, never the true page number.
    #[test]
    fn should_report_the_true_page_number_for_each_ocr_element() {
        let hocr = r#"<div class="ocr_page" title="bbox 0 0 1000 1500; ppageno 0">
            <p class="ocr_par" title="bbox 100 100 900 200">
                <span class="ocr_line" title="bbox 100 100 900 150">
                    <span class="ocrx_word" title="bbox 100 100 200 140; x_wconf 95">Hello</span>
                    <span class="ocrx_word" title="bbox 210 100 350 140; x_wconf 90">World</span>
                </span>
            </p>
        </div>"#;

        // `page_offset: 2` stands in for `TesseractConfig::page_number` when `perform_ocr` is
        // called on page 2 of a multi-page document.
        let doc = parse_hocr_to_internal_document_with_page_offset(hocr, None, 2);
        let elements = doc.elements;

        assert_eq!(elements.len(), 1);
        let elem = &elements[0];
        assert_eq!(elem.text, "Hello World");
        assert_eq!(elem.page, Some(2));
    }

    #[test]
    fn test_multi_line_paragraph() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line" title="bbox 10 10 200 30">
                    <span class="ocrx_word" title="bbox 10 10 50 30">Line</span>
                    <span class="ocrx_word" title="bbox 60 10 100 30">one</span>
                </span>
                <span class="ocr_line" title="bbox 10 40 200 60">
                    <span class="ocrx_word" title="bbox 10 40 50 60">Line</span>
                    <span class="ocrx_word" title="bbox 60 40 100 60">two</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let elements = doc.elements;
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].text, "Line one\nLine two");
    }

    /// chi_sim hOCR splits a line into one word per character or short run; the words of
    /// a synthetic zh-Hans page rendered as `安徽 省 建设 用 地 使 用 标准 〈2020 年 版 )`. ~keep
    #[test]
    fn cjk_words_on_a_line_join_without_spaces_but_keep_them_beside_digits_and_wide_gaps() {
        let hocr = r#"<div class="ocr_page" title="bbox 0 0 2000 1500; ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line" title="bbox 100 100 1900 150">
                    <span class="ocrx_word" title="bbox 100 100 180 135; x_wconf 95">安徽</span>
                    <span class="ocrx_word" title="bbox 188 100 223 135; x_wconf 95">省</span>
                    <span class="ocrx_word" title="bbox 242 100 312 135; x_wconf 95">建设</span>
                    <span class="ocrx_word" title="bbox 330 100 420 135; x_wconf 95">〈2020</span>
                    <span class="ocrx_word" title="bbox 434 100 469 135; x_wconf 95">年</span>
                    <span class="ocrx_word" title="bbox 468 100 503 135; x_wconf 95">版</span>
                    <span class="ocrx_word" title="bbox 920 100 990 135; x_wconf 95">编制</span>
                    <span class="ocrx_word" title="bbox 1000 100 1100 135; x_wconf 95">Q_</span>
                    <span class="ocrx_word" title="bbox 1110 100 1200 135; x_wconf 95">(pcu/d)</span>
                </span>
                <span class="ocr_line" title="bbox 100 200 400 240">
                    <span class="ocrx_word">停车</span>
                    <span class="ocrx_word">区</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);

        assert_eq!(doc.elements[0].text, "安徽省建设〈2020 年版 编制 Q_ (pcu/d)\n停车区");
    }

    #[test]
    fn test_multi_page_inserts_page_breaks() {
        let hocr = r#"
        <div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30">Page1</span>
            </p>
        </div>
        <div class="ocr_page" title="ppageno 1">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30">Page2</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let elements = doc.elements;

        assert_eq!(elements.len(), 3);
        assert!(matches!(elements[0].kind, ElementKind::OcrText { .. }));
        assert!(matches!(elements[1].kind, ElementKind::PageBreak));
        assert!(matches!(elements[2].kind, ElementKind::OcrText { .. }));
        assert_eq!(elements[0].page, Some(1));
        assert_eq!(elements[2].page, Some(2));
    }

    #[test]
    fn test_html_entity_decoding() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30">&amp;foo&lt;bar&gt;</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        assert_eq!(doc.elements[0].text, "&foo<bar>");
    }

    #[test]
    fn test_words_without_bbox_still_included() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word">NoBbox</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        assert_eq!(doc.elements.len(), 1);
        assert_eq!(doc.elements[0].text, "NoBbox");
        assert!(doc.elements[0].bbox.is_none());
    }

    #[test]
    fn test_nested_formatting_tags() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30"><strong>Bold</strong></span>
                <span class="ocrx_word" title="bbox 60 10 100 30"><em>Italic</em></span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        assert_eq!(doc.elements[0].text, "Bold Italic");
    }

    #[test]
    fn test_property_parsing() {
        let props = parse_title_properties("bbox 100 50 200 150; x_wconf 95.5; ppageno 3; textangle 7.2");
        assert_eq!(props.bbox, Some((100, 50, 200, 150)));
        assert_eq!(props.x_wconf, Some(95.5));
        assert_eq!(props.ppageno, Some(3));
        assert_eq!(props.textangle, Some(7.2));
    }

    #[test]
    fn test_baseline_parsing() {
        let props = parse_title_properties("baseline 0.015 -18");
        assert_eq!(props.baseline, Some((0.015, -18)));
    }

    #[test]
    fn test_font_parsing() {
        let props = parse_title_properties("x_font \"Comic Sans MS\"; x_fsize 12");
        assert_eq!(props.x_font, Some("Comic Sans MS".to_string()));
        assert_eq!(props.x_fsize, Some(12));
    }

    #[test]
    fn test_bold_and_italic_flag_parsing() {
        let props = parse_title_properties("x_wconf 95; x_bold; x_italic");
        assert!(props.x_bold);
        assert!(props.x_italic);
    }

    #[test]
    fn test_bold_and_italic_default_to_false_when_absent() {
        let props = parse_title_properties("x_wconf 95");
        assert!(!props.x_bold);
        assert!(!props.x_italic);
    }

    #[test]
    fn test_has_class() {
        assert!(has_class(
            r#"div class="ocr_page" title="bbox 0 0 100 100""#,
            "ocr_page"
        ));
        assert!(!has_class(r#"div class="ocr_page""#, "ocr_par"));
        assert!(has_class(r#"span class="ocrx_word ocr_line""#, "ocrx_word"));
        assert!(has_class(r#"span class="ocrx_word ocr_line""#, "ocr_line"));
    }

    /// A tag whose `class=` marker is the very last thing in `tag_content` (no
    /// quote, no value, nothing after it — e.g. produced by truncated or
    /// malformed hOCR markup) used to panic: `rest` became an empty string,
    /// `rest.as_bytes().first().copied().unwrap_or(b'"')` masked the empty
    /// case by defaulting to a quote byte, and the following `&rest[1..]`
    /// then sliced byte index 1 out of a 0-length string ("byte index 1 is
    /// out of bounds of ``"). Must return `false`, not panic.
    #[test]
    fn has_class_returns_false_instead_of_panicking_when_class_marker_is_truncated() {
        assert!(!has_class("span class=", "ocr_par"));
    }

    #[test]
    fn test_extract_title_attr() {
        let title = extract_title_attr(r#"div class="ocr_page" title="bbox 0 0 100 200; ppageno 0""#);
        assert_eq!(title, "bbox 0 0 100 200; ppageno 0");
    }

    /// Same truncated-marker defect as `has_class`, exercised through
    /// `extract_attribute`/`extract_title_attr`: a tag content ending in
    /// `title=` with nothing after it must not panic.
    #[test]
    fn extract_title_attr_returns_empty_instead_of_panicking_when_title_marker_is_truncated() {
        assert_eq!(extract_title_attr("span title="), "");
    }

    #[test]
    fn test_paragraph_stores_average_font_size_attribute() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90; x_fsize 24">BIG</span>
                    <span class="ocrx_word" title="bbox 60 10 100 30; x_wconf 90; x_fsize 20">Title</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");
        assert_eq!(attrs.get(HOCR_FONT_SIZE_ATTRIBUTE), Some(&"22".to_string()));
    }

    #[test]
    fn test_paragraph_stores_bold_italic_fraction_and_font_name_attributes() {
        // Two bold words out of four total ("HEADING" split into two spans),
        // one italic, and a single reported font family.
        let hocr = r#"<div class='ocr_page' title='ppageno 0'>
            <p class='ocr_par'>
                <span class='ocr_line'>
                    <span class='ocrx_word' title='bbox 10 10 50 30; x_wconf 90; x_font "Arial"; x_bold'>HEAD</span>
                    <span class='ocrx_word' title='bbox 60 10 100 30; x_wconf 90; x_font "Arial"; x_bold'>ING</span>
                    <span class='ocrx_word' title='bbox 110 10 150 30; x_wconf 90; x_font "Arial"; x_italic'>plain</span>
                    <span class='ocrx_word' title='bbox 160 10 200 30; x_wconf 90; x_font "Arial"'>text</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");

        // Without the fix, `HOCR_BOLD_FRACTION_ATTRIBUTE`/`HOCR_ITALIC_FRACTION_ATTRIBUTE`
        // are never inserted (parse_paragraph has no bold/italic aggregation), so this
        // lookup returns None and the assert_eq fails against `Some("0.5")`.
        assert_eq!(attrs.get(HOCR_BOLD_FRACTION_ATTRIBUTE), Some(&"0.5".to_string()));
        assert_eq!(attrs.get(HOCR_ITALIC_FRACTION_ATTRIBUTE), Some(&"0.25".to_string()));
        assert_eq!(attrs.get(HOCR_FONT_NAME_ATTRIBUTE), Some(&"Arial".to_string()));
    }

    #[test]
    fn test_dominant_font_name_tie_resolves_to_lexically_smallest_name() {
        let hocr = r#"<div class='ocr_page' title='ppageno 0'>
            <p class='ocr_par'>
                <span class='ocr_line'>
                    <span class='ocrx_word' title='bbox 10 10 50 30; x_wconf 90; x_font "Times"'>one</span>
                    <span class='ocrx_word' title='bbox 60 10 100 30; x_wconf 90; x_font "Arial"'>two</span>
                    <span class='ocrx_word' title='bbox 110 10 150 30; x_wconf 90; x_font "Times"'>three</span>
                    <span class='ocrx_word' title='bbox 160 10 200 30; x_wconf 90; x_font "Arial"'>four</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");
        assert_eq!(attrs.get(HOCR_FONT_NAME_ATTRIBUTE), Some(&"Arial".to_string()));
    }

    #[test]
    fn test_paragraph_all_words_non_bold_reports_zero_bold_fraction() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">plain</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");

        assert_eq!(attrs.get(HOCR_BOLD_FRACTION_ATTRIBUTE), Some(&"0".to_string()));
        assert_eq!(attrs.get(HOCR_ITALIC_FRACTION_ATTRIBUTE), Some(&"0".to_string()));
        assert_eq!(attrs.get(HOCR_FONT_NAME_ATTRIBUTE), None);
    }

    #[test]
    fn test_paragraph_without_font_size_has_no_attribute() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">NoFontSize</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let has_font_size = doc.elements[0]
            .attributes
            .as_ref()
            .is_some_and(|attrs| attrs.contains_key(HOCR_FONT_SIZE_ATTRIBUTE));
        assert!(
            !has_font_size,
            "should not synthesize a font size when hOCR provides none"
        );
    }

    #[test]
    fn test_paragraph_stores_average_text_angle_attribute() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90; textangle 90">Rotated</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");
        assert_eq!(attrs.get(HOCR_TEXT_ANGLE_ATTRIBUTE), Some(&"90".to_string()));
    }

    #[test]
    fn test_ocr_geometry_set() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocrx_word" title="bbox 50 60 150 100; x_wconf 88">test</span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let elem = &doc.elements[0];
        let geom = elem.ocr_geometry.as_ref().unwrap();
        match geom {
            OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height,
            } => {
                assert_eq!(left, &50);
                assert_eq!(top, &60);
                assert_eq!(width, &100);
                assert_eq!(height, &40);
            }
            _ => panic!("Expected Rectangle geometry"),
        }
    }

    #[test]
    fn test_english_pdf_real_data() {
        let hocr = include_str!("../../test_data/hocr/english_pdf_default.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(
            !doc.elements.is_empty(),
            "Should extract elements from English PDF hOCR"
        );
        let total_text: String = doc
            .elements
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!total_text.trim().is_empty(), "Should have non-empty text");
        let has_pages = doc.elements.iter().any(|e| e.page.is_some());
        assert!(has_pages, "Should have page numbers");
    }

    #[test]
    fn test_german_pdf_real_data() {
        let hocr = include_str!("../../test_data/hocr/german_pdf_default.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(!doc.elements.is_empty(), "Should extract elements from German PDF hOCR");
        let total_text: String = doc
            .elements
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!total_text.trim().is_empty(), "Should have non-empty German text");
    }

    #[test]
    fn test_invoice_image_real_data() {
        let hocr = include_str!("../../test_data/hocr/invoice_image_default.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(!doc.elements.is_empty(), "Should extract elements from invoice hOCR");
        let total_text: String = doc
            .elements
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            total_text.chars().any(|c| c.is_ascii_digit()),
            "Invoice should contain numbers"
        );
    }

    #[test]
    fn test_word_confidence_real_data() {
        let hocr = include_str!("../../test_data/hocr/word_confidence.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(
            doc.elements.is_empty(),
            "Non-hOCR-classed elements should not be extracted"
        );
    }

    #[test]
    fn test_utf8_encoding_real_data() {
        let hocr = include_str!("../../test_data/hocr/utf8_encoding.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(
            doc.elements.is_empty(),
            "Non-hOCR-classed UTF-8 content should not be extracted"
        );
    }

    #[test]
    fn test_v4_with_tables_and_code() {
        let hocr = include_str!("../../test_data/hocr/v4_code_formula.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(
            !doc.elements.is_empty(),
            "Should extract from v4 hOCR with code/formula"
        );
    }

    #[test]
    fn test_v4_embedded_tables() {
        let hocr = include_str!("../../test_data/hocr/v4_embedded_tables.hocr");
        let doc = parse_hocr_to_internal_document(hocr);
        assert!(
            !doc.elements.is_empty(),
            "Should extract from v4 hOCR with embedded tables"
        );
    }

    #[test]
    fn test_many_paragraphs_all_captured() {
        let paragraph_texts: Vec<&str> = vec![
            "First paragraph",
            "Second paragraph",
            "Third paragraph",
            "Fourth paragraph",
            "Fifth paragraph",
            "Sixth paragraph",
            "Seventh paragraph",
            "Eighth paragraph",
            "Ninth paragraph",
            "Tenth paragraph",
            "Eleventh paragraph",
            "Twelfth paragraph",
            "Thirteenth paragraph",
            "Fourteenth paragraph",
            "Fifteenth paragraph",
            "Sixteenth paragraph",
            "Seventeenth paragraph",
            "Eighteenth paragraph",
            "Nineteenth paragraph",
            "Twentieth paragraph",
            "Twenty-first paragraph",
            "Twenty-second paragraph",
            "Twenty-third paragraph",
            "Twenty-fourth paragraph",
            "Twenty-fifth paragraph",
            "Service category alpha",
            "Service category beta",
            "Service category gamma",
            "Service category delta",
            "All other categories",
            "Items provided by client",
            "*** Note this is the last paragraph",
        ];

        let mut hocr = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN"
    "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">
<html xmlns="http://www.w3.org/1999/xhtml" xml:lang="en" lang="en">
 <head>
  <title></title>
  <meta http-equiv="Content-Type" content="text/html;charset=utf-8"/>
  <meta name='ocr-system' content='tesseract 5.5.1' />
 </head>
 <body>
  <div class='ocr_page' id='page_1' title='image "test.png"; bbox 0 0 2550 3300; ppageno 0; scan_res 300 300'>
"#,
        );

        let mut y = 100;
        for (i, text) in paragraph_texts.iter().enumerate() {
            let block_id = i + 1;
            let par_id = i + 1;
            let line_id = i + 1;
            let y0 = y;
            let y1 = y + 30;

            hocr.push_str(&format!(
                r#"   <div class='ocr_carea' id='block_1_{block_id}' title="bbox 100 {y0} 2400 {y1}">
    <p class='ocr_par' id='par_1_{par_id}' lang='eng' title="bbox 100 {y0} 2400 {y1}">
     <span class='ocr_line' id='line_1_{line_id}' title="bbox 100 {y0} 2400 {y1}; baseline 0 0; x_size 30; x_descenders 6; x_ascenders 8">
"#
            ));

            let mut wx = 100;
            for (wi, word) in text.split_whitespace().enumerate() {
                let word_id = i * 10 + wi + 1;
                let wx1 = wx + word.len() as u32 * 20;
                hocr.push_str(&format!(
                    "      <span class='ocrx_word' id='word_1_{word_id}' title='bbox {wx} {y0} {wx1} {y1}; x_wconf 90'>{word}</span>\n"
                ));
                wx = wx1 + 10;
            }

            hocr.push_str("     </span>\n    </p>\n   </div>\n");

            y = y1 + 10;
        }

        hocr.push_str("  </div>\n </body>\n</html>\n");

        let doc = parse_hocr_to_internal_document(&hocr);

        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(
            text_elements.len(),
            paragraph_texts.len(),
            "Expected {} paragraphs but got {}. Missing paragraphs from the end.",
            paragraph_texts.len(),
            text_elements.len()
        );

        for (i, (elem, expected)) in text_elements.iter().zip(paragraph_texts.iter()).enumerate() {
            assert_eq!(
                elem.text,
                *expected,
                "Paragraph {} mismatch: expected '{}', got '{}'",
                i + 1,
                expected,
                elem.text
            );
        }

        let last_text = &text_elements.last().unwrap().text;
        assert_eq!(
            last_text, "*** Note this is the last paragraph",
            "Last paragraph should be captured"
        );
    }

    #[test]
    fn test_paragraph_with_nested_span_in_word() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90"><span class="ocrx_font" style="font-size:12px">Hello</span></span>
        <span class="ocrx_word" title="bbox 60 10 100 30; x_wconf 90">World</span>
      </span>
    </p>
  </div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 80 70; x_wconf 90">Second</span>
        <span class="ocrx_word" title="bbox 90 50 180 70; x_wconf 90">paragraph</span>
      </span>
    </p>
  </div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 90 80 110; x_wconf 90">Third</span>
        <span class="ocrx_word" title="bbox 90 90 180 110; x_wconf 90">paragraph</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(text_elements.len(), 3, "Should capture all 3 paragraphs");
        assert_eq!(text_elements[0].text, "Hello World");
        assert_eq!(text_elements[1].text, "Second paragraph");
        assert_eq!(text_elements[2].text, "Third paragraph");
    }

    #[test]
    fn test_paragraph_with_words_outside_line() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">Direct</span>
      <span class="ocrx_word" title="bbox 60 10 120 30; x_wconf 90">words</span>
    </p>
  </div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 80 70; x_wconf 90">Next</span>
        <span class="ocrx_word" title="bbox 90 50 160 70; x_wconf 90">paragraph</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(text_elements.len(), 2, "Should capture both paragraphs");
        assert_eq!(text_elements[0].text, "Direct words");
        assert_eq!(text_elements[1].text, "Next paragraph");
    }

    #[test]
    fn test_paragraph_depth_with_extra_div_nesting() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <div class="ocr_column">
        <span class="ocr_line">
          <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">Nested</span>
        </span>
      </div>
    </p>
  </div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 80 70; x_wconf 90">After</span>
        <span class="ocrx_word" title="bbox 90 50 160 70; x_wconf 90">nested</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(
            text_elements.len(),
            2,
            "Should capture both paragraphs even with extra div nesting"
        );
        assert_eq!(text_elements[0].text, "Nested");
        assert_eq!(text_elements[1].text, "After nested");
    }

    #[test]
    fn test_paragraph_div_swallows_carea_close() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <div class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">First</span>
      </span>
    </div>
  </div>
  <div class="ocr_carea">
    <div class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 50 70; x_wconf 90">Second</span>
      </span>
    </div>
  </div>
  <div class="ocr_carea">
    <div class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 90 50 110; x_wconf 90">Third</span>
      </span>
    </div>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(text_elements.len(), 3, "Should capture all 3 div-based paragraphs");
    }

    #[test]
    fn test_paragraph_unclosed_par_div_steals_carea_close() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <div class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">First</span>
      </span>
  </div>
  <div class="ocr_carea">
    <div class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 50 70; x_wconf 90">Second</span>
      </span>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(
            text_elements.len(),
            2,
            "Should find both paragraphs even with unclosed par divs. Got: {:?}",
            text_elements.iter().map(|e| e.text.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_depth_tracking_uses_paragraph_tag_name() {
        let hocr_separate = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90"><span>Styled</span></span>
        <span class="ocrx_word" title="bbox 60 10 120 30; x_wconf 90">text</span>
      </span>
    </p>
  </div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 80 70; x_wconf 90">After</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr_separate);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();
        assert_eq!(text_elements.len(), 2);
        assert_eq!(text_elements[0].text, "Styled text");
        assert_eq!(text_elements[1].text, "After");

        let hocr_same_carea = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90"><span>Styled</span></span>
      </span>
    </p>
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 80 70; x_wconf 90">Should</span>
        <span class="ocrx_word" title="bbox 90 50 180 70; x_wconf 90">be</span>
        <span class="ocrx_word" title="bbox 190 50 280 70; x_wconf 90">separate</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr_same_carea);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();
        assert_eq!(
            text_elements.len(),
            2,
            "Should find both paragraphs separately. Got: {:?}",
            text_elements.iter().map(|e| e.text.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(text_elements[0].text, "Styled");
        assert_eq!(text_elements[1].text, "Should be separate");
    }

    #[test]
    fn test_paragraphs_retain_enclosing_hocr_block_id() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea" id="block_1_1">
    <div class="nested"><p class="ocr_par"><span class="ocrx_word">First</span></p></div>
    <p class="ocr_par"><span class="ocrx_word">Second</span></p>
  </div>
  <div class="ocr_carea" id="block_1_2">
    <p class="ocr_par"><span class="ocrx_word">Third</span></p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let block_ids = doc
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::OcrText { .. }))
            .map(|element| {
                element
                    .attributes
                    .as_ref()
                    .and_then(|attributes| attributes.get(HOCR_BLOCK_ID_ATTRIBUTE))
                    .map(String::as_str)
            })
            .collect::<Vec<_>>();

        assert_eq!(block_ids, vec![Some("block_1_1"), Some("block_1_1"), Some("block_1_2")]);
    }

    #[test]
    fn test_paragraph_with_ocr_separator_between_paragraphs() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">Before</span>
      </span>
    </p>
  </div>
  <div class="ocr_separator" title="bbox 10 40 500 42"></div>
  <div class="ocr_carea">
    <p class="ocr_par">
      <span class="ocr_line">
        <span class="ocrx_word" title="bbox 10 50 50 70; x_wconf 90">After</span>
      </span>
    </p>
  </div>
</div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let text_elements: Vec<_> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::OcrText { .. }))
            .collect();

        assert_eq!(
            text_elements.len(),
            2,
            "Should capture both paragraphs around separator"
        );
    }

    #[test]
    fn test_property_parsing_recovers_x_size_ascenders_descenders() {
        // Fails against unfixed code: `HocrProperties` had no `x_size` /
        // `x_ascenders` / `x_descenders` fields at all, so these keys parsed
        // to nothing regardless of what the title string contained.
        let props =
            parse_title_properties("bbox 100 40 900 150; baseline 0.015 -18; x_size 30; x_descenders 6; x_ascenders 8");
        assert_eq!(props.x_size, Some(30.0));
        assert_eq!(props.x_ascenders, Some(8.0));
        assert_eq!(props.x_descenders, Some(6.0));
        assert_eq!(props.baseline, Some((0.015, -18)));
    }

    #[test]
    fn test_ocr_line_title_parsed_into_paragraph_x_height_and_baseline_attributes() {
        // Fails against unfixed code: the `ocr_line`/`ocrx_line` branch only
        // flipped `in_line` and never called `parse_title_properties` on that
        // tag's own title, so `baseline`/`x_size`/`x_ascenders`/`x_descenders`
        // were unreachable even though Tesseract emits them on the line tag
        // (not the word tag).
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line"
                    title="bbox 100 40 900 150; baseline 0.01 -18; x_size 30; x_ascenders 8; x_descenders 6">
                    <span class="ocrx_word" title="bbox 100 40 300 150; x_wconf 95">Heading</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");

        assert_eq!(attrs.get(HOCR_X_HEIGHT_ATTRIBUTE), Some(&"30".to_string()));
        assert_eq!(attrs.get(HOCR_X_ASCENDERS_ATTRIBUTE), Some(&"8".to_string()));
        assert_eq!(attrs.get(HOCR_X_DESCENDERS_ATTRIBUTE), Some(&"6".to_string()));
        assert_eq!(attrs.get(HOCR_BASELINE_SLOPE_ATTRIBUTE), Some(&"0.01".to_string()));
        assert_eq!(attrs.get(HOCR_BASELINE_CONST_ATTRIBUTE), Some(&"-18".to_string()));
    }

    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    #[test]
    fn proved_fragments_require_exact_hocr_occurrences_in_both_directions() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
          <p class="ocr_par"><span class="ocr_line" title="bbox 10 20 30 40">
            <span class="ocrx_word" title="bbox 10 20 30 40; x_wconf 90">One</span>
          </span></p>
        </div>"#;
        let exact = HocrWord {
            text: "One".to_owned(),
            left: 10,
            top: 20,
            width: 20,
            height: 20,
            confidence: 90.0,
        };
        let unmatched = HocrWord {
            left: 31,
            ..exact.clone()
        };
        assert!(hocr_matches_all_proved_table_fragments(hocr, 1, vec![&exact]));
        assert!(!hocr_matches_all_proved_table_fragments(
            hocr,
            1,
            vec![&exact, &unmatched]
        ));
        assert!(!hocr_matches_all_proved_table_fragments(hocr, 1, vec![&exact, &exact]));
        assert!(!hocr_matches_all_proved_table_fragments(hocr, 1, vec![&unmatched]));
    }

    #[cfg(all(feature = "pdf", not(target_arch = "wasm32")))]
    #[test]
    fn proved_fragments_do_not_claim_a_line_with_an_unproved_word() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
          <p class="ocr_par"><span class="ocr_line" title="bbox 10 20 70 40">
            <span class="ocrx_word" title="bbox 10 20 30 40; x_wconf 90">One</span>
            <span class="ocrx_word" title="bbox 40 20 70 40; x_wconf 90">Two</span>
          </span></p>
        </div>"#;
        let one = HocrWord {
            text: "One".to_owned(),
            left: 10,
            top: 20,
            width: 20,
            height: 20,
            confidence: 90.0,
        };
        let two = HocrWord {
            text: "Two".to_owned(),
            left: 40,
            top: 20,
            width: 30,
            height: 20,
            confidence: 90.0,
        };
        assert!(hocr_matches_all_proved_table_fragments(hocr, 1, vec![&one, &two]));
        assert!(!hocr_matches_all_proved_table_fragments(hocr, 1, vec![&one]));
    }

    #[test]
    fn claimed_row_does_not_affect_retained_line_geometry_or_style() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line" title="baseline 0 -3; x_size 17">
                    <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 92; x_fsize 16">Retained</span>
                </span>
                <span class="ocr_line" title="baseline 0 -10; x_size 35">
                    <span class="ocrx_word" title="bbox 10 40 80 70; x_wconf 83; x_fsize 32">Claimed</span>
                </span>
            </p>
        </div>"#;
        let retained_box = BoundingBox {
            x0: 10.0,
            y0: 10.0,
            x1: 50.0,
            y1: 30.0,
        };
        let table_box = BoundingBox {
            x1: 80.0,
            y1: 70.0,
            ..retained_box
        };
        let cells = vec![vec!["Claimed".to_string()]];
        let doc = parse_hocr_without_claimed_table_rows(hocr, 4, &table_box, &cells, false);

        assert_eq!(doc.elements.len(), 1);
        let line = &doc.elements[0];
        assert_eq!(line.text, "Retained");
        assert_eq!(line.bbox, Some(retained_box));
        assert_eq!(line.page, Some(4));
        assert_eq!(line.ocr_confidence.as_ref().unwrap().recognition, 0.92);
        let attrs = line.attributes.as_ref().unwrap();
        assert_eq!(attrs[HOCR_LINE_FONT_SIZES_ATTRIBUTE], "16");
        assert_eq!(attrs[HOCR_LINE_X_HEIGHTS_ATTRIBUTE], "17");
        assert_eq!(attrs[HOCR_BASELINE_CONST_ATTRIBUTE], "-3");
    }

    #[test]
    fn test_paragraph_without_line_title_has_no_x_height_attributes() {
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 10 50 30; x_wconf 90">Plain</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let has_x_height = doc.elements[0]
            .attributes
            .as_ref()
            .is_some_and(|attrs| attrs.contains_key(HOCR_X_HEIGHT_ATTRIBUTE));
        assert!(!has_x_height, "should not synthesize x-height when hOCR provides none");
    }

    #[test]
    fn test_multi_line_paragraph_preserves_per_line_font_size_and_x_height() {
        // Fails against unfixed code in two ways: (1) `line_font_sizes` /
        // `line_x_heights` attributes don't exist at all pre-fix, so both
        // `get` calls return `None`; (2) even measuring only the paragraph
        // mean (22 = (24+20)/2) would hide that line one is a 24pt heading
        // and line two is 20pt body text, which is exactly the per-line
        // detail #667/#669 ask to preserve.
        let hocr = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line" title="bbox 10 10 200 40; x_size 28">
                    <span class="ocrx_word" title="bbox 10 10 100 40; x_wconf 90; x_fsize 24">BIG</span>
                </span>
                <span class="ocr_line" title="bbox 10 50 200 70">
                    <span class="ocrx_word" title="bbox 10 50 100 70; x_wconf 90; x_fsize 20">small</span>
                </span>
            </p>
        </div>"#;

        let doc = parse_hocr_to_internal_document(hocr);
        let attrs = doc.elements[0].attributes.as_ref().expect("attributes present");

        // Paragraph mean still present for existing consumers (#185).
        assert_eq!(attrs.get(HOCR_FONT_SIZE_ATTRIBUTE), Some(&"22".to_string()));

        // Per-line detail: line one is 24pt/x_size 28, line two is 20pt with
        // no line-level x_size (second field empty, position preserved).
        assert_eq!(attrs.get(HOCR_LINE_FONT_SIZES_ATTRIBUTE), Some(&"24,20".to_string()));
        assert_eq!(attrs.get(HOCR_LINE_X_HEIGHTS_ATTRIBUTE), Some(&"28,".to_string()));
    }

    /// Coverage for the per-line dictionary-invalid noise filter (#783).
    ///
    /// Named-import trap check: the reverted prior attempt (`29738a1f29`) added its tests
    /// to a module that imported by name (`use super::{...}`), and the new function was
    /// never added to that list, so the tests silently never compiled. This module uses
    /// `use super::*;` (see the top of `mod tests`), so that specific failure mode cannot
    /// recur here.
    mod dictionary_line_filter_tests {
        use super::*;

        /// Elevations-page hOCR, reconstructed directly from the recorded GH#783 defect:
        /// a correctly-read heading line, a fully garbled title-block line, and a second
        /// correctly-read heading line, all in one `ocr_par` block (Tesseract commonly
        /// groups a title block's short lines into a single paragraph).
        const ELEVATIONS_PAGE_HOCR: &str = r#"<div class="ocr_page" title="ppageno 0">
            <p class="ocr_par">
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 10 100 40">RIGHT</span>
                    <span class="ocrx_word" title="bbox 110 10 260 40">ELEVATION</span>
                </span>
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 50 100 80">OWATS</span>
                    <span class="ocrx_word" title="bbox 110 50 220 80">DNDEVET</span>
                    <span class="ocrx_word" title="bbox 230 50 320 80">OPMENT</span>
                </span>
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 90 100 120">LEFT</span>
                    <span class="ocrx_word" title="bbox 110 90 260 120">ELEVATION</span>
                </span>
            </p>
        </div>"#;

        /// Dictionary lookup matching the real measurement recorded against GH#783:
        /// "OWATS" and "DNDEVET" are invalid, "OPMENT" is a Tesseract DAWG false
        /// positive (reported valid), and the two "ELEVATION"/"RIGHT"/"LEFT" words are
        /// genuinely valid. Every test in this module uses this exact table so the
        /// scenario matches the measured behavior, not an idealized dictionary.
        fn measured_is_valid_word(word: &str) -> Option<bool> {
            Some(!matches!(word, "OWATS" | "DNDEVET"))
        }

        /// 0.6, matching [`DEFAULT_DICT_INVALID_LINE_RATIO`] -- duplicated here as a
        /// literal (rather than referencing the constant directly) because what this
        /// module tests is the *filtering mechanism* at a fixed, known threshold, not
        /// that the production default stays at any particular value.
        const TEST_THRESHOLD: f64 = 0.6;

        /// A German line read with the English model has almost no dictionary-valid words but
        /// carries common function words, so it is prose and must survive the dictionary filter.
        #[test]
        fn keeps_a_non_english_prose_line_with_a_function_word() {
            let hocr = confident_line(&[
                ("Bisher", 91),
                ("versorgte", 91),
                ("das", 93),
                ("Nahwarmenetz", 88),
                ("lediglich", 92),
                ("die", 92),
                ("Mérburghalle", 64),
            ]);
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 0);
            assert_eq!(
                result.document.elements[0].text,
                "Bisher versorgte das Nahwarmenetz lediglich die Mérburghalle"
            );
        }

        /// A one-page read with one hOCR line per entry.
        fn page_of_lines(lines: &[&[(&str, u32)]]) -> String {
            let spans: String = lines
                .iter()
                .enumerate()
                .map(|(row, words)| {
                    let y = 10 + row * 40;
                    let words: String = words
                        .iter()
                        .enumerate()
                        .map(|(column, (text, conf))| {
                            let x = 10 + column * 100;
                            format!(
                                r#"<span class="ocrx_word" title="bbox {x} {y} {} {}; x_wconf {conf}">{text}</span>"#,
                                x + 90,
                                y + 30
                            )
                        })
                        .collect();
                    format!(r#"<span class="ocr_line">{words}</span>"#)
                })
                .collect();
            format!(r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par">{spans}</p></div>"#)
        }

        fn parsed_text_and_removed_count(hocr: &str) -> (String, usize) {
            let english = |word: &str| Some(matches!(word, "the" | "council" | "meets" | "monday"));
            let filter = DictionaryLineFilter {
                is_valid_word: &english,
                max_invalid_ratio: TEST_THRESHOLD,
            };
            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
            let text = result
                .document
                .elements
                .iter()
                .map(|element| element.text.as_str())
                .collect();
            (text, result.dictionary_filtered_line_count)
        }

        /// A Polish line read with the English model holds no listed function word and reads below the
        /// English floor of 88.
        const POLISH_LINE: &[(&str, u32)] = &[("Prosze", 74), ("wniosek", 74), ("przed", 74), ("koncem", 74)];

        #[test]
        fn keeps_a_line_below_the_english_floor_on_a_page_read_in_another_language() {
            let hocr = page_of_lines(&[
                &[
                    ("przyjmuje", 92),
                    ("kazdy", 92),
                    ("wtorek", 92),
                    ("rano.", 92),
                    ("nowej", 92),
                ],
                POLISH_LINE,
                &[("balreny", 42), ("patengl", 42)],
            ]);

            let (text, removed) = parsed_text_and_removed_count(&hocr);

            assert_eq!(text, "przyjmuje kazdy wtorek rano. nowej\nProsze wniosek przed koncem");
            assert_eq!(removed, 1, "the line below 70 is still noise");
        }

        /// The dictionary of a Cyrillic or Greek model judges a neighbouring language no better than the
        /// English one judges Polish.
        #[test]
        fn keeps_a_line_below_the_floor_on_a_cyrillic_page_in_another_language() {
            let hocr = page_of_lines(&[
                &[
                    ("приймає", 92),
                    ("кожен", 92),
                    ("вівторок", 92),
                    ("вранці.", 92),
                    ("нової", 92),
                ],
                &[("Прошу", 74), ("подати", 74), ("заяву", 74), ("сьогодні", 74)],
                &[("балрены", 42), ("патенгл", 42)],
            ]);

            let (text, removed) = parsed_text_and_removed_count(&hocr);

            assert_eq!(
                text,
                "приймає кожен вівторок вранці. нової\nПрошу подати заяву сьогодні"
            );
            assert_eq!(removed, 1, "the line below 70 is still noise");
        }

        #[test]
        fn keeps_a_line_below_the_floor_on_a_greek_page_in_another_language() {
            let hocr = page_of_lines(&[
                &[
                    ("δέχεται", 92),
                    ("κάθε", 92),
                    ("τρίτη", 92),
                    ("πρωί.", 92),
                    ("νέας", 92),
                ],
                &[("Παρακαλώ", 74), ("υποβάλετε", 74), ("αίτηση", 74), ("σήμερα", 74)],
            ]);

            let (text, removed) = parsed_text_and_removed_count(&hocr);

            assert_eq!(text, "δέχεται κάθε τρίτη πρωί. νέας\nΠαρακαλώ υποβάλετε αίτηση σήμερα");
            assert_eq!(removed, 0);
        }

        #[test]
        fn four_unknown_words_do_not_show_another_language() {
            let hocr = page_of_lines(&[
                &[("przyjmuje", 92), ("kazdy", 92), ("wtorek", 92), ("rano", 92)],
                POLISH_LINE,
            ]);

            let (text, removed) = parsed_text_and_removed_count(&hocr);

            assert_eq!(text, "przyjmuje kazdy wtorek rano");
            assert_eq!(removed, 1);
        }

        /// Random consonant strings read with confidence are not evidence of a language, or a page of them
        /// would lower the floor for itself.
        #[test]
        fn confident_random_letters_do_not_lower_the_floor() {
            let hocr = page_of_lines(&[
                &[("the", 95), ("council", 95), ("meets", 95), ("monday", 95)],
                &[
                    ("xqzvkjw", 92),
                    ("bmpfhgtq", 81),
                    ("wqzrdklv", 80),
                    ("jfqxzkw", 84),
                    ("qvzkxjw", 84),
                ],
            ]);

            let (text, removed) = parsed_text_and_removed_count(&hocr);

            assert_eq!(text, "the council meets monday");
            assert_eq!(removed, 1);
        }

        #[test]
        fn rejected_table_restores_an_exact_repeat_at_its_original_line_position() {
            let hocr = ELEVATIONS_PAGE_HOCR.replace("OPMENT", "ELEVATION");
            let filter = DictionaryLineFilter {
                is_valid_word: &measured_is_valid_word,
                max_invalid_ratio: TEST_THRESHOLD,
            };
            let rejected_word = |text: &str, left, top, width| HocrWord {
                text: text.to_owned(),
                left,
                top,
                width,
                height: 30,
                confidence: 90.0,
            };
            let mut region = vec![
                rejected_word("OWATS", 10, 50, 90),
                rejected_word("DNDEVET", 110, 50, 110),
                rejected_word("ELEVATION", 110, 10, 150),
            ];
            let mismatched = parse_hocr_preserving_rejected_table_words(&hocr, &filter, 1, &[region.clone()]);
            assert_eq!(mismatched.dictionary_filtered_line_count, 1);
            assert_eq!(mismatched.document.elements[0].text, "RIGHT ELEVATION\nLEFT ELEVATION");

            region[2] = rejected_word("ELEVATION", 230, 50, 90);
            let restored = parse_hocr_preserving_rejected_table_words(&hocr, &filter, 1, &[region]);
            assert_eq!(restored.dictionary_filtered_line_count, 0);
            assert_eq!(restored.document.elements.len(), 1);
            assert_eq!(
                restored.document.elements[0].text,
                "RIGHT ELEVATION\nOWATS DNDEVET ELEVATION\nLEFT ELEVATION"
            );
        }

        /// The exact defect from #783: with the real (imperfect) dictionary behavior,
        /// the garbage line is still removed -- 2 invalid of 3 candidates (0.667) clears
        /// the 0.6 threshold even though "OPMENT" is counted as valid -- while both
        /// correctly-read heading lines survive untouched.
        ///
        /// This is checked on `doc.elements[0].text` rather than on
        /// `ocr::processor::execution::hocr_receipt::flatten_hocr_elements_to_text`'s output (private to
        /// that module, not reachable from here) -- but that is exactly the point being
        /// proven: `flatten_hocr_elements_to_text` only ever concatenates/transforms
        /// element text that is already present, so a line filtered out here, before any
        /// `InternalElement` is constructed, cannot resurface in that flattening OR in the
        /// `PdfParagraph`s `pdf::structure::adapters` builds from these same elements. One
        /// filtered `text` field feeds both downstream renderings; there is no second
        /// place for the two to drift apart.
        #[test]
        fn removes_the_garbage_line_but_keeps_both_real_headings() {
            let filter = DictionaryLineFilter {
                is_valid_word: &measured_is_valid_word,
                max_invalid_ratio: TEST_THRESHOLD,
            };
            let doc = parse_hocr_to_internal_document_with_dictionary_filter(ELEVATIONS_PAGE_HOCR, Some(&filter));

            assert_eq!(
                doc.elements.len(),
                1,
                "the paragraph survives: two of its three lines are real text"
            );
            let text = &doc.elements[0].text;
            assert!(!text.contains("OWATS"), "the noise line must be gone: {text:?}");
            assert!(!text.contains("DNDEVET"), "the noise line must be gone: {text:?}");
            assert_eq!(
                text, "RIGHT ELEVATION\nLEFT ELEVATION",
                "exactly the two real lines remain, in order"
            );
        }

        fn confident_line(words: &[(&str, u32)]) -> String {
            let spans: String = words
                .iter()
                .enumerate()
                .map(|(i, (text, conf))| {
                    let x = 10 + i * 100;
                    format!(
                        r#"<span class="ocrx_word" title="bbox {x} 10 {} 40; x_wconf {conf}">{text}</span>"#,
                        x + 90
                    )
                })
                .collect();
            format!(
                r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par"><span class="ocr_line">{spans}</span></p></div>"#
            )
        }

        /// #4044: six invented names Tesseract read at 89 to 92 are out of the dictionary but
        /// read with certainty; the line is text, not noise.
        #[test]
        fn keeps_a_line_of_names_that_tesseract_read_with_high_confidence() {
            let hocr = confident_line(&[
                ("Vratolm", 89),
                ("Jurtrix", 89),
                ("Brotrix", 91),
                ("Snorsper", 91),
                ("Snorvist", 91),
                ("Glydran", 91),
            ]);
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 0);
            assert_eq!(
                result.document.elements[0].text,
                "Vratolm Jurtrix Brotrix Snorsper Snorvist Glydran"
            );
        }

        /// Garbage glyph strings that Tesseract read on a noisy raster: a couple of confident
        /// tokens among punctuation and fragments at 0 to 50. Measured line means were 17 to 55
        /// for noise and 88 to 92 for names.
        #[test]
        fn drops_a_noise_line_whose_words_were_read_with_low_confidence() {
            let hocr = confident_line(&[
                ("MKNVT", 91),
                ("LHEAWAS", 91),
                ("axivv", 14),
                ("-", 0),
                ("Ty", 26),
                ("~", 0),
                ("i]", 36),
            ]);
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 1);
            assert!(result.document.elements.is_empty());
        }

        /// The `ocr_numeral_noise_2851` fixture's random-letter lines, as Tesseract read them: clean glyphs,
        /// moderate confidence (means 84 and 82). They must stay dropped.
        #[test]
        fn drops_clean_random_letter_lines_read_at_moderate_confidence() {
            for words in [
                &[
                    ("xqzvkjw", 92),
                    ("bmpfhgtq", 81),
                    ("wqzrdklv", 80),
                    ("jfqxzkw", 84),
                    ("qvzkxjw", 84),
                ][..],
                &[
                    ("zxqvkjw", 92),
                    ("bmpfhgtq", 83),
                    ("wqzrdklv", 62),
                    ("jfqxzkwp", 83),
                    ("vkzqxjw", 91),
                ][..],
            ] {
                let hocr = confident_line(words);
                let always_invalid = |_: &str| Some(false);
                let filter = DictionaryLineFilter {
                    is_valid_word: &always_invalid,
                    max_invalid_ratio: TEST_THRESHOLD,
                };

                let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

                assert_eq!(result.dictionary_filtered_line_count, 1, "{words:?}");
            }
        }

        #[test]
        fn a_line_without_word_confidences_is_still_judged_by_the_dictionary_alone() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par"><span class="ocr_line">
                <span class="ocrx_word" title="bbox 10 10 100 40">Vratolm</span>
                <span class="ocrx_word" title="bbox 110 10 200 40">Jurtrix</span>
            </span></p></div>"#;
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 1);
        }

        #[test]
        fn reports_the_exact_number_of_dictionary_filtered_lines() {
            let hocr = ELEVATIONS_PAGE_HOCR.replacen(
                r#"<span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 90 100 120">LEFT</span>"#,
                r#"<span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 82 100 88">OWATS</span>
                    <span class="ocrx_word" title="bbox 110 82 220 88">DNDEVET</span>
                    <span class="ocrx_word" title="bbox 230 82 320 88">OPMENT</span>
                </span>
                <span class="ocr_line">
                    <span class="ocrx_word" title="bbox 10 90 100 120">LEFT</span>"#,
                1,
            );
            let filter = DictionaryLineFilter {
                is_valid_word: &measured_is_valid_word,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 2);
            assert_eq!(result.document.elements[0].text, "RIGHT ELEVATION\nLEFT ELEVATION");

            #[cfg(all(feature = "quality", feature = "pdf", not(target_arch = "wasm32")))]
            {
                let summary = super::super::hocr_line_summaries_with_counts(&hocr, Some(&filter), None);
                assert_eq!(summary.raw_lines, 4);
                assert_eq!(summary.lines.len(), 2);
                assert_eq!(summary.dictionary_flagged_lines, 2);
                assert_eq!(summary.dictionary_kept_numeral_lines, 0);
            }
        }

        #[test]
        fn retained_confidence_stats_exclude_dictionary_filtered_lines() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40; x_wconf 20">CLEAR</span>
                        <span class="ocrx_word" title="bbox 110 10 220 40; x_wconf 90">WORDS</span>
                    </span>
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 50 100 80; x_wconf 0">OWATS</span>
                        <span class="ocrx_word" title="bbox 110 50 220 80; x_wconf 0">DNDEVET</span>
                    </span>
                </p>
            </div>"#;
            let is_valid = |word: &str| Some(matches!(word, "CLEAR" | "WORDS"));
            let filter = DictionaryLineFilter {
                is_valid_word: &is_valid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let unfiltered = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, None, 1);
            let unfiltered_stats = &unfiltered.retained_word_confidence_stats;
            assert_eq!(unfiltered_stats.word_count(), 4);
            assert_eq!(unfiltered_stats.mean(), Some(27));
            assert_eq!(unfiltered_stats.median(), Some(10));
            assert_eq!(unfiltered_stats.p10(), Some(0));
            assert_eq!(unfiltered_stats.low_confidence_word_count(), 3);

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
            let stats = &result.retained_word_confidence_stats;

            assert_eq!(result.document.elements[0].text, "CLEAR WORDS");
            assert_eq!(result.dictionary_filtered_line_count, 1);
            assert_eq!(stats.word_count(), 2);
            assert_eq!(stats.mean(), Some(55));
            assert_eq!(stats.median(), Some(55));
            assert_eq!(stats.p10(), Some(20));
            assert_eq!(stats.low_confidence_word_count(), 1);
        }

        #[test]
        fn rejected_all_words_produces_empty_stats() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40; x_wconf 10">OWATS</span>
                        <span class="ocrx_word" title="bbox 110 10 220 40; x_wconf 90">DNDEVET</span>
                    </span>
                </p>
            </div>"#;
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let unfiltered = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, None, 1);
            assert_eq!(unfiltered.retained_word_confidence_stats.word_count(), 2);
            assert_eq!(unfiltered.retained_word_confidence_stats.median(), Some(50));

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(hocr, Some(&filter), 1);
            let stats = &result.retained_word_confidence_stats;

            assert!(result.document.elements.is_empty());
            assert_eq!(stats.word_count(), 0);
            assert_eq!(stats.mean(), None);
            assert_eq!(stats.median(), None);
            assert_eq!(stats.p10(), None);
            assert_eq!(stats.low_confidence_word_count(), 0);
        }

        /// A line with only ONE dictionary-checkable word must never be scored, even when
        /// that word is invalid -- a lone proper noun or a truncated title-block fragment
        /// standing alone on its own line must not be flagged from a single data point.
        #[test]
        fn a_single_candidate_line_is_never_flagged() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40">Ligustrum</span>
                    </span>
                </p>
            </div>"#;
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: 0.0,
            };

            let doc = parse_hocr_to_internal_document_with_dictionary_filter(hocr, Some(&filter));

            assert_eq!(
                doc.elements.len(),
                1,
                "a single-candidate line must survive regardless of the ratio"
            );
            assert_eq!(doc.elements[0].text, "Ligustrum");
        }

        /// A mixed line at or below the threshold survives -- the plant-list guard from
        /// the original #783 report ("Ligustrum, Photinia, Azalea, Indian Hawthorne" mixes
        /// recognized words with unrecognized botanical genus names, 2 invalid of 5 =
        /// 0.4), reconstructed here as a single hOCR line.
        #[test]
        fn a_mixed_line_below_threshold_survives_verbatim() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40">Ligustrum</span>
                        <span class="ocrx_word" title="bbox 110 10 220 40">Photinia</span>
                        <span class="ocrx_word" title="bbox 230 10 320 40">Azalea</span>
                        <span class="ocrx_word" title="bbox 330 10 420 40">Indian</span>
                        <span class="ocrx_word" title="bbox 430 10 560 40">Hawthorne</span>
                    </span>
                </p>
            </div>"#;
            let is_valid = |word: &str| Some(matches!(word, "Azalea" | "Indian" | "Hawthorne"));
            let filter = DictionaryLineFilter {
                is_valid_word: &is_valid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let doc = parse_hocr_to_internal_document_with_dictionary_filter(hocr, Some(&filter));

            assert_eq!(doc.elements.len(), 1);
            assert_eq!(doc.elements[0].text, "Ligustrum Photinia Azalea Indian Hawthorne");
        }

        /// A ratio exactly AT the threshold must survive -- the check is strictly
        /// greater-than, matching the page-level `is_dictionary_invalid_noise` convention
        /// (`extractors::pdf::ocr`).
        #[test]
        fn a_line_exactly_at_the_threshold_is_not_removed() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40">Photinia</span>
                        <span class="ocrx_word" title="bbox 110 10 220 40">Ligustrum</span>
                    </span>
                </p>
            </div>"#;
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: 1.0,
            };

            let doc = parse_hocr_to_internal_document_with_dictionary_filter(hocr, Some(&filter));

            assert_eq!(
                doc.elements.len(),
                1,
                "ratio 1.0 is not > threshold 1.0, so the line must survive"
            );
        }

        /// A paragraph whose every line is noise disappears from the document entirely --
        /// the same "no words survived" path an all-empty paragraph already takes,
        /// exercised here via dictionary filtering rather than empty text.
        #[test]
        fn a_paragraph_left_with_no_lines_produces_no_element() {
            let hocr = r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40">OWATS</span>
                        <span class="ocrx_word" title="bbox 110 10 220 40">DNDEVET</span>
                    </span>
                </p>
            </div>"#;
            let always_invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &always_invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let doc = parse_hocr_to_internal_document_with_dictionary_filter(hocr, Some(&filter));

            assert!(
                doc.elements.is_empty(),
                "a paragraph with no surviving lines must not appear at all"
            );
        }

        /// A line whose letter words are all dictionary-invalid but which holds a numeral keeps
        /// every word: a numeral is data, never noise (#2851). The letter-only twin of the same
        /// line is still removed, so the numeral decides the outcome.
        #[test]
        fn a_noise_line_with_a_numeral_survives_and_its_letter_only_twin_does_not() {
            let hocr = |third: &str| {
                format!(
                    r#"<div class="ocr_page" title="ppageno 0">
                <p class="ocr_par">
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 10 100 40">Report</span>
                    </span>
                    <span class="ocr_line">
                        <span class="ocrx_word" title="bbox 10 50 100 80">OWATS</span>
                        <span class="ocrx_word" title="bbox 110 50 220 80">DNDEVET</span>
                        <span class="ocrx_word" title="bbox 230 50 320 80">{third}</span>
                    </span>
                </p>
            </div>"#
                )
            };
            let invalid_unless_report = |word: &str| Some(word == "Report");
            let filter = DictionaryLineFilter {
                is_valid_word: &invalid_unless_report,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let with_numeral =
                parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr("1,250.75"), Some(&filter), 1);
            assert_eq!(with_numeral.dictionary_filtered_line_count, 1);
            assert_eq!(with_numeral.dictionary_kept_numeral_line_count, 1);
            assert_eq!(with_numeral.document.elements[0].text, "Report\nOWATS DNDEVET 1,250.75");

            let arabic_indic = parse_hocr_to_internal_document_with_page_offset_and_stats(
                &hocr("\u{0661}\u{0662}\u{0663}"),
                Some(&filter),
                1,
            );
            assert_eq!(arabic_indic.dictionary_filtered_line_count, 1);
            assert_eq!(arabic_indic.dictionary_kept_numeral_line_count, 1);
            assert_eq!(
                arabic_indic.document.elements[0].text,
                "Report\nOWATS DNDEVET \u{0661}\u{0662}\u{0663}"
            );

            let letter_only =
                parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr("OPMENT"), Some(&filter), 1);
            assert_eq!(letter_only.dictionary_filtered_line_count, 1);
            assert_eq!(letter_only.dictionary_kept_numeral_line_count, 0);
            assert_eq!(letter_only.document.elements[0].text, "Report");
        }

        /// Real numbers never make a line noise on their own: the filter counts only words of three
        /// letters or more, so a price or a code that holds a numeral flags nothing and keeps nothing.
        #[test]
        fn a_line_of_short_words_and_numerals_is_not_noise() {
            let hocr = |line: &str| {
                let words: String = line
                    .split(' ')
                    .enumerate()
                    .map(|(i, word)| {
                        let left = i * 100;
                        format!(
                            r#"<span class="ocrx_word" title="bbox {left} 10 {} 40">{word}</span>"#,
                            left + 90
                        )
                    })
                    .collect();
                let page = r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par">"#;
                format!(r#"{page}<span class="ocr_line">{words}</span></p></div>"#)
            };
            let nothing_is_valid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &nothing_is_valid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            for line in ["Total $5", "Item A1 2026"] {
                let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr(line), Some(&filter), 1);
                assert_eq!(result.dictionary_filtered_line_count, 0, "{line}");
                assert_eq!(result.dictionary_kept_numeral_line_count, 0, "{line}");
                assert_eq!(result.document.elements[0].text, line);
            }
        }

        /// The numeral decides on every line it sits on, whatever its place in the line: inside a
        /// word, as the only word, and on a second line of the same paragraph (#2851).
        #[test]
        fn every_noise_line_that_holds_a_numeral_survives_wherever_the_numeral_sits() {
            let word = |left: u32, text: &str| {
                format!(
                    r#"<span class="ocrx_word" title="bbox {left} 10 {} 40">{text}</span>"#,
                    left + 90
                )
            };
            let line = |words: &[&str]| {
                let words: String = words.iter().zip(0u32..).map(|(w, i)| word(i * 100, w)).collect();
                format!(r#"<span class="ocr_line">{words}</span>"#)
            };
            let hocr = format!(
                r#"<div class="ocr_page" title="ppageno 0"><p class="ocr_par">{}{}{}{}</p></div>"#,
                line(&["OWATS", "DNDEVET", "OPM3NT"]),
                line(&["OWATS", "DNDEVET", "OPMENT"]),
                line(&["7", "DNDEVET", "OPMENT"]),
                line(&["OWATS", "DNDEVET", "OPMENT", "7"]),
            );
            let invalid = |_: &str| Some(false);
            let filter = DictionaryLineFilter {
                is_valid_word: &invalid,
                max_invalid_ratio: TEST_THRESHOLD,
            };

            let result = parse_hocr_to_internal_document_with_page_offset_and_stats(&hocr, Some(&filter), 1);

            assert_eq!(result.dictionary_filtered_line_count, 4);
            assert_eq!(result.dictionary_kept_numeral_line_count, 3);
            assert_eq!(
                result.document.elements[0].text,
                "OWATS DNDEVET OPM3NT\n7 DNDEVET OPMENT\nOWATS DNDEVET OPMENT 7"
            );
        }

        /// No filter at all (the plain [`parse_hocr_to_internal_document`] entry point,
        /// what every other test in this file uses) must behave exactly as before this
        /// feature existed: nothing is removed, no matter how garbled the text is.
        #[test]
        fn no_filter_leaves_every_line_untouched() {
            let doc = parse_hocr_to_internal_document(ELEVATIONS_PAGE_HOCR);
            assert_eq!(doc.elements.len(), 1);
            assert!(doc.elements[0].text.contains("OWATS DNDEVET OPMENT"));
        }
    }
}

/// The word boxes that the band pass reads: the words of each line, as fractions of the page box of the read.
#[cfg(test)]
mod word_box_tests {
    use super::*;

    fn page(page_title: &str, word_title: &str) -> String {
        format!(
            r#"<div class="ocr_page" title="{page_title}"><p class="ocr_par" title="bbox 100 50 600 150">
            <span class="ocr_line" title="bbox 100 50 600 150">
            <span class="ocrx_word" title="{word_title}">Title</span></span></p></div>"#
        )
    }

    fn bounds_of(doc: &InternalDocument) -> Vec<[f32; 4]> {
        doc.ocr_word_lines
            .iter()
            .flat_map(|line| line.iter().map(|word| word.bounds))
            .collect()
    }

    /// A page box that does not start at the origin: the fractions count from its corner.
    #[test]
    fn a_word_box_is_a_fraction_of_the_page_box_from_its_corner() {
        let hocr = page("bbox 100 50 1100 1050; ppageno 0", "bbox 200 150 300 250; x_wconf 95");
        let doc = parse_hocr_to_internal_document(&hocr);
        let [x0, y0, x1, y1] = bounds_of(&doc)[0];
        for (got, want) in [(x0, 0.1), (y0, 0.1), (x1, 0.2), (y1, 0.2)] {
            assert!((got - want).abs() < 1e-6, "{got} against {want}");
        }
    }

    /// A read with no page box has no pixel size to divide by: it keeps no word box.
    #[test]
    fn a_read_with_no_page_box_keeps_no_word_box() {
        let doc = parse_hocr_to_internal_document(&page("ppageno 0", "bbox 200 150 300 250; x_wconf 95"));
        assert_eq!(doc.elements.len(), 1, "the control: the text is read");
        assert!(doc.ocr_word_lines.is_empty());
    }

    /// A page box with no area has no pixel size to divide by: the read keeps no word box, and no fraction is
    /// infinite or not a number.
    #[test]
    fn a_read_with_a_page_box_of_no_area_keeps_no_word_box() {
        for page_title in [
            "bbox 0 0 0 0; ppageno 0",
            "bbox 100 50 100 1050; ppageno 0",
            "bbox 100 50 1100 50; ppageno 0",
        ] {
            let doc = parse_hocr_to_internal_document(&page(page_title, "bbox 200 150 300 250; x_wconf 95"));
            assert_eq!(doc.elements.len(), 1, "the control: the text is read");
            assert!(doc.ocr_word_lines.is_empty(), "{page_title}: {:?}", doc.ocr_word_lines);
        }
    }

    /// The word boxes are read against the image of one page. A read of more pages keeps those of its first
    /// page alone, so that no box of a later page is taken for a place on that image.
    #[test]
    fn a_read_of_two_pages_keeps_the_word_boxes_of_its_first_page() {
        let hocr = format!(
            "{}{}",
            page("bbox 0 0 1000 1000; ppageno 0", "bbox 200 150 300 250; x_wconf 95"),
            page("bbox 0 0 2000 2000; ppageno 1", "bbox 200 150 300 250; x_wconf 95"),
        );
        let doc = parse_hocr_to_internal_document(&hocr);
        let texts = doc.elements.iter().filter(|element| element.text == "Title").count();
        assert_eq!(texts, 2, "the control: the text of both pages is read");
        assert_eq!(doc.ocr_word_lines.len(), 1);
        for (got, want) in bounds_of(&doc)[0].iter().zip([0.2, 0.15, 0.3, 0.25]) {
            assert!((got - want).abs() < 1e-6, "{got} against {want}");
        }
    }

    /// A first page with no page box is still the first page: the read keeps no word box, not those of page 2.
    #[test]
    fn a_first_page_with_no_page_box_does_not_give_its_place_to_the_second() {
        let hocr = format!(
            "{}{}",
            page("ppageno 0", "bbox 200 150 300 250; x_wconf 95"),
            page("bbox 0 0 2000 2000; ppageno 1", "bbox 200 150 300 250; x_wconf 95"),
        );
        let doc = parse_hocr_to_internal_document(&hocr);
        assert_eq!(
            doc.elements.iter().filter(|element| element.text == "Title").count(),
            2,
            "the control"
        );
        assert!(doc.ocr_word_lines.is_empty(), "{:?}", doc.ocr_word_lines);
    }

    /// A word whose box has no area gets no bounds, so that no rule reads a position from it. The page box
    /// does not start at the origin: a box of no area does not move with it.
    #[test]
    fn a_word_box_with_no_area_has_zero_bounds() {
        for word_title in ["bbox 200 150 200 250; x_wconf 95", "bbox 200 150 300 150; x_wconf 95"] {
            let hocr = page("bbox 100 50 1100 1050; ppageno 0", word_title);
            let doc = parse_hocr_to_internal_document(&hocr);
            assert_eq!(bounds_of(&doc), vec![[0.0; 4]], "{word_title}");
        }
    }
}
