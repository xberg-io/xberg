//! Re-read a sparse whole-page Tesseract read that cut its text lines apart at word gaps.
//!
//! Sparse segmentation (PSM 11) has no layout model: on a letter-spaced or monospaced scan it ends a
//! text block wherever one word gap is a little wider than the rest, so one printed line comes back
//! as several one-line blocks. Each piece is recognized without the rest of its line, which costs
//! characters (`99.75` read as `99` and `J75`), and is assembled as a paragraph of its own, which
//! moves a label after its value and promotes pieces to headings. A single-column read (PSM 4)
//! keeps each line whole.

use super::{has_robust_word_confidence_distribution, merge_primary_warnings_into_selected, usable_word_confidences};
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::plugins::OcrBackend;
use crate::types::{ExtractedDocument, OcrBoundingGeometry, OcrElement, OcrElementLevel};
use std::sync::Arc;

const SPLIT_LINE_RETRY_PSM: i32 = 4;

/// A cut between two pieces of one row counts as a word gap up to this multiple of the page's
/// median gap between words inside a piece. On the EvalMatch lease scan the cuts measure 1.1-1.3
/// word gaps; a column gutter or a table column measures several. ~keep
const MAX_WORD_GAP_MULTIPLE: u32 = 2;

/// A cut whose gap overlaps this many other cuts' gaps on the same x range is a column edge the
/// sparse read keeps on purpose: a label column (`Record 01` beside its text) or a gutter.
const MIN_ALIGNED_NEIGHBOURS: usize = 2;

const MIN_SPLIT_ROWS: usize = 3;

/// Word-gap cuts per row of text, as `(numerator, denominator)`, from which a read counts as split.
/// The EvalMatch lease, memo and receipt scans measure 0.75-1.36 at 150 and 300 dpi; no other
/// corpus image, test fixture or rendered scanned page without a prose gutter exceeds 0.46. ~keep
const MIN_CUTS_PER_ROW: (usize, usize) = (5, 8);

/// Fewest gaps between words inside a piece from which a median word gap is taken.
const MIN_WORD_GAPS: usize = 8;

/// Words with at least this many letters make a piece prose for the gutter test.
const MIN_PROSE_WORD_LETTERS: usize = 2;
const MIN_PROSE_WORDS: usize = 2;

/// Bounds the pairwise geometry below; a page with more pieces than this is not re-read.
const MAX_LINES: usize = 4_000;
const MAX_WORDS: usize = 20_000;

/// The single-column read must keep this share of the sparse read's confident words, in percent.
/// Low-confidence words are left out of the count: the sparse read turns each dashed rule into a
/// dozen `ee` words the single-column read drops. Where the sparse read broke one word in two
/// (`Commer ci al`) the single-column read has fewer; the EvalMatch receipt keeps 90 percent. ~keep
const MIN_RETAINED_WORDS_PERCENT: usize = 85;
const MAX_RETAINED_WORDS_PERCENT: usize = 115;
const CONFIDENT_WORD: f64 = 0.5;

#[derive(Clone, Copy)]
struct Piece {
    bounds: [u32; 4],
    prose: bool,
}

#[derive(Clone, Copy)]
struct Cut {
    from: u32,
    to: u32,
    prose: bool,
}

fn bounds(element: &OcrElement) -> Option<[u32; 4]> {
    let OcrBoundingGeometry::Rectangle {
        left,
        top,
        width,
        height,
    } = element.geometry
    else {
        return None;
    };
    (width > 0 && height > 0).then(|| [left, top, left.saturating_add(width), top.saturating_add(height)])
}

fn contains_center(outer: [u32; 4], inner: [u32; 4]) -> bool {
    let x = inner[0] / 2 + inner[2] / 2;
    let y = inner[1] / 2 + inner[3] / 2;
    outer[0] <= x && x <= outer[2] && outer[1] <= y && y <= outer[3]
}

fn same_row(a: [u32; 4], b: [u32; 4]) -> bool {
    let overlap = a[3].min(b[3]).saturating_sub(a[1].max(b[1]));
    overlap * 2 > (a[3] - a[1]).min(b[3] - b[1])
}

fn prose_word(text: &str) -> bool {
    text.chars().filter(|character| character.is_alphabetic()).count() >= MIN_PROSE_WORD_LETTERS
}

/// The pieces (sparse-read lines) and the median gap between words inside one piece.
fn pieces_and_word_gap(elements: &[OcrElement]) -> Option<(Vec<Piece>, u32)> {
    let mut lines = Vec::new();
    let mut words = Vec::new();
    for element in elements {
        let Some(rectangle) = bounds(element).filter(|_| !element.text.trim().is_empty()) else {
            continue;
        };
        match element.level {
            OcrElementLevel::Line => lines.push(rectangle),
            OcrElementLevel::Word => words.push((rectangle, element.text.as_str())),
            _ => {}
        }
    }
    if lines.len() > MAX_LINES || words.len() > MAX_WORDS {
        return None;
    }
    let mut gaps = Vec::new();
    let mut pieces = Vec::with_capacity(lines.len());
    for line in lines {
        let mut inside: Vec<_> = words.iter().filter(|(word, _)| contains_center(line, *word)).collect();
        inside.sort_unstable_by_key(|(word, _)| word[0]);
        gaps.extend(inside.windows(2).map(|pair| pair[1].0[0].saturating_sub(pair[0].0[2])));
        let prose_words = inside.iter().filter(|(_, text)| prose_word(text)).count();
        pieces.push(Piece {
            bounds: line,
            prose: prose_words >= MIN_PROSE_WORDS,
        });
    }
    if gaps.len() < MIN_WORD_GAPS {
        return None;
    }
    let middle = gaps.len() / 2;
    let (_, &mut median, _) = gaps.select_nth_unstable(middle);
    (median > 0).then_some((pieces, median))
}

/// The cut between each piece and the nearest piece to its right on the same row.
fn cuts(pieces: &[Piece]) -> Vec<Cut> {
    pieces
        .iter()
        .enumerate()
        .filter_map(|(index, piece)| {
            let right = pieces
                .iter()
                .enumerate()
                .filter(|&(other, next)| {
                    other != index && next.bounds[0] >= piece.bounds[2] && same_row(piece.bounds, next.bounds)
                })
                .min_by_key(|(_, next)| next.bounds[0])?
                .1;
            Some(Cut {
                from: piece.bounds[2],
                to: right.bounds[0],
                prose: piece.prose && right.prose,
            })
        })
        .collect()
}

fn aligned(cut: &Cut, all: &[&Cut]) -> bool {
    all.iter()
        .filter(|other| !std::ptr::eq(**other, cut) && other.from < cut.to && cut.from < other.to)
        .count()
        >= MIN_ALIGNED_NEIGHBOURS
}

/// Whether the sparse read cut most of its rows at a word gap, at no shared column edge, on a page
/// without a prose column gutter.
pub(super) fn splits_lines(primary: &ExtractedDocument) -> bool {
    if !primary.tables.is_empty() {
        return false;
    }
    let Some((pieces, word_gap)) = primary.ocr_elements.as_deref().and_then(pieces_and_word_gap) else {
        return false;
    };
    let cuts = cuts(&pieces);
    let limit = word_gap.saturating_mul(MAX_WORD_GAP_MULTIPLE);
    let (narrow, wide): (Vec<&Cut>, Vec<&Cut>) = cuts.iter().partition(|cut| cut.to - cut.from <= limit);
    let gutter = wide.iter().filter(|cut| cut.prose && aligned(cut, &wide)).count() >= MIN_SPLIT_ROWS;
    let word_gap_cuts = narrow.iter().filter(|cut| !aligned(cut, &narrow)).count();
    let rows = pieces.len().saturating_sub(cuts.len()).max(1);
    let (numerator, denominator) = MIN_CUTS_PER_ROW;
    !gutter && word_gap_cuts >= MIN_SPLIT_ROWS && word_gap_cuts * denominator >= rows * numerator
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn confident(confidences: &[f64]) -> usize {
    confidences
        .iter()
        .filter(|&&confidence| confidence >= CONFIDENT_WORD)
        .count()
}

/// Whether both reads turned the image the same way before reading it. A read that detects the
/// orientation itself (`auto_rotate`) does so again for the single-column read, and its boxes are
/// only interchangeable with the sparse read's in the same frame.
pub(super) fn same_orientation(primary: &ExtractedDocument, candidate: &ExtractedDocument) -> bool {
    use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY};
    [OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY]
        .iter()
        .all(|key| primary.metadata.additional.get(*key) == candidate.metadata.additional.get(*key))
}

/// A single-column read is kept only when it reads about the same words, at least as confidently.
fn improves(primary: &ExtractedDocument, candidate: &ExtractedDocument) -> bool {
    let before = usable_word_confidences(primary);
    let after = usable_word_confidences(candidate);
    let (kept, read) = (confident(&after), confident(&before));
    same_orientation(primary, candidate)
        && read > 0
        && kept * 100 >= read * MIN_RETAINED_WORDS_PERCENT
        && kept * 100 <= read * MAX_RETAINED_WORDS_PERCENT
        && has_robust_word_confidence_distribution(candidate)
        && mean(&after) >= mean(&before)
}

pub(super) async fn retry(
    backend: &Arc<dyn OcrBackend>,
    page: impl Into<super::ocr_page::OcrPage>,
    effective: &OcrConfig,
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    // Asked only for a read that would happen, so an unused page allowance is not spent. ~keep
    if splits_lines(&primary) && !effective.admit_optional_read() {
        return Ok(primary);
    }
    let page = page.into();
    retry_split_lines(
        cancel,
        async || {
            let mut config = effective.clone();
            config.tesseract_config.get_or_insert_default().psm = Some(SPLIT_LINE_RETRY_PSM);
            page.read(backend.as_ref(), &config).await
        },
        primary,
    )
    .await
}

async fn retry_split_lines(
    cancel: Option<&CancellationToken>,
    read: impl AsyncFnOnce() -> crate::Result<ExtractedDocument>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    if !splits_lines(&primary) {
        return Ok(primary);
    }
    check_cancelled(cancel)?;
    let result = read().await;
    check_cancelled(cancel)?;
    match result {
        Ok(mut candidate) if improves(&primary, &candidate) => {
            tracing::debug!("Selected single-column segmentation for a sparse read that split its lines");
            merge_primary_warnings_into_selected(&primary, &mut candidate);
            Ok(candidate)
        }
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "Single-column re-read of a split sparse read failed");
            let mut primary = primary;
            super::optional_read_failed(&mut primary.processing_warnings, "split lines", &error);
            Ok(primary)
        }
        Ok(_) => Ok(primary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OcrConfidence;

    const HEIGHT: u32 = 30;
    const CHAR: u32 = 20;
    const SPACE: u32 = 40;

    fn element(text: &str, level: OcrElementLevel, left: u32, top: u32, width: u32, confidence: f64) -> OcrElement {
        OcrElement {
            text: text.into(),
            geometry: OcrBoundingGeometry::Rectangle {
                left,
                top,
                width,
                height: HEIGHT,
            },
            confidence: OcrConfidence {
                detection: None,
                recognition: confidence,
            },
            level,
            ..OcrElement::default()
        }
    }

    /// One line element per piece, each piece a run of words set `SPACE` apart starting at its x.
    fn read(rows: &[&[(u32, &str)]], confidence: f64) -> ExtractedDocument {
        let mut elements = Vec::new();
        for (row, pieces) in rows.iter().enumerate() {
            let top = 100 + row as u32 * 3 * HEIGHT;
            for &(start, text) in pieces.iter() {
                let mut left = start;
                let first = elements.len();
                for word in text.split_whitespace() {
                    let width = word.chars().count() as u32 * CHAR;
                    elements.push(element(word, OcrElementLevel::Word, left, top, width, confidence));
                    left += width + SPACE;
                }
                elements.insert(
                    first,
                    element(
                        text,
                        OcrElementLevel::Line,
                        start,
                        top,
                        left - SPACE - start,
                        confidence,
                    ),
                );
            }
        }
        ExtractedDocument {
            ocr_elements: Some(elements),
            ..ExtractedDocument::default()
        }
    }

    fn whole(rows: &[&str], confidence: f64) -> ExtractedDocument {
        let rows: Vec<Vec<(u32, &str)>> = rows.iter().map(|row| vec![(100, *row)]).collect();
        let rows: Vec<&[(u32, &str)]> = rows.iter().map(Vec::as_slice).collect();
        read(&rows, confidence)
    }

    /// Where a piece starts when it follows `before` (starting at `start`) after a gap of `gap`.
    fn after(start: u32, before: &str, gap: u32) -> u32 {
        let words = before.split_whitespace().count() as u32;
        start + before.chars().filter(|c| !c.is_whitespace()).count() as u32 * CHAR + (words - 1) * SPACE + gap
    }

    #[test]
    fn a_read_that_cut_lines_at_word_gaps_is_split() {
        let gap = SPACE + SPACE / 4;
        let primary = read(
            &[
                &[
                    (100, "Landlord: Brazos Industrial"),
                    (after(100, "Landlord: Brazos Industrial", gap), "Partners LP"),
                ],
                &[(100, "Tenant:"), (after(100, "Tenant:", gap), "Lone Star Cold Chain")],
                &[
                    (100, "Year 1 Monthly"),
                    (after(100, "Year 1 Monthly", gap), "Base Rent: due"),
                ],
                &[(100, "Annual Escalation: fixed on each anniversary")],
            ],
            0.85,
        );

        assert!(splits_lines(&primary));
    }

    #[test]
    fn whole_lines_are_not_split() {
        let primary = whole(
            &[
                "Landlord: Brazos Industrial Partners LP",
                "Tenant: Lone Star Cold Chain",
                "Year 1 Monthly Base Rent: due",
            ],
            0.9,
        );

        assert!(!splits_lines(&primary));
    }

    #[test]
    fn cuts_that_line_up_in_one_column_are_kept() {
        let gap = SPACE + SPACE / 4;
        let label = "Record 01";
        let start = after(100, label, gap);
        let primary = read(
            &[
                &[(100, label), (start, "the quarterly accounts match")],
                &[(100, label), (start, "the quarterly accounts match")],
                &[(100, label), (start, "the quarterly accounts match")],
                &[(100, label), (start, "the quarterly accounts match")],
            ],
            0.95,
        );

        assert!(!splits_lines(&primary));
    }

    /// The right column's own word-gap cuts sit at four different x ranges, so only the aligned
    /// prose gutter can keep this page on its sparse read.
    #[test]
    fn a_prose_gutter_keeps_the_sparse_read() {
        let narrow = SPACE + SPACE / 4;
        let gutter = 4 * SPACE;
        let left = "along should end river";
        let right = after(100, left, gutter);
        let rows: Vec<Vec<(u32, &str)>> = [
            "of it",
            "the would",
            "local for council",
            "neighborhood before neighborhood",
        ]
        .into_iter()
        .map(|first| {
            vec![
                (100, left),
                (right, first),
                (after(right, first, narrow), "along of the"),
            ]
        })
        .collect();
        let rows: Vec<&[(u32, &str)]> = rows.iter().map(Vec::as_slice).collect();

        assert!(!splits_lines(&read(&rows, 0.95)));
    }

    #[test]
    fn a_read_with_a_table_is_not_split() {
        let gap = SPACE + SPACE / 4;
        let mut primary = read(
            &[
                &[
                    (100, "Landlord: Brazos"),
                    (after(100, "Landlord: Brazos", gap), "Partners LP"),
                ],
                &[
                    (100, "Tenant: Lone"),
                    (after(100, "Tenant: Lone", gap), "Star Cold Chain"),
                ],
                &[(100, "Year 1"), (after(100, "Year 1", gap), "Monthly Base Rent: due")],
            ],
            0.85,
        );
        primary.tables.push(std::sync::Arc::new(crate::types::Table::default()));

        assert!(!splits_lines(&primary));
    }

    #[test]
    fn the_single_column_read_must_keep_the_words_and_their_confidence() {
        let primary = whole(&["one two three four five six seven eight nine ten"], 0.85);

        assert!(improves(
            &primary,
            &whole(&["one two three four five six seven eight nine"], 0.93)
        ));
        assert!(!improves(
            &primary,
            &whole(&["one two three four five six seven eight nine ten"], 0.80)
        ));
        assert!(!improves(
            &primary,
            &whole(&["one two three four five six seven"], 0.95)
        ));
        assert!(!improves(
            &primary,
            &whole(&["one two three four five six seven eight nine ten"], 0.20)
        ));
    }

    #[test]
    fn a_single_column_read_turned_another_way_is_not_kept() {
        use crate::ocr_metadata_keys::{OCR_AUTO_ROTATED_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY};
        let turned = |degrees: i64, confidence: f64| {
            let mut read = whole(&["one two three four five six seven eight nine ten"], confidence);
            read.metadata
                .additional
                .insert(OCR_AUTO_ROTATED_METADATA_KEY.into(), true.into());
            read.metadata
                .additional
                .insert(OCR_ORIENTATION_DEGREES_METADATA_KEY.into(), degrees.into());
            read
        };

        assert!(improves(&turned(180, 0.85), &turned(180, 0.93)));
        assert!(!improves(&turned(180, 0.85), &turned(90, 0.93)));
        assert!(!improves(
            &turned(180, 0.85),
            &whole(&["one two three four five six seven eight nine ten"], 0.93)
        ));
    }

    #[test]
    fn low_confidence_words_the_single_column_read_drops_do_not_count() {
        let mut primary = whole(&["one two three four five six seven eight nine ten"], 0.85);
        let rule = whole(&["ee ee ee ee ee ee ee ee ee ee ee ee"], 0.3);
        primary
            .ocr_elements
            .as_mut()
            .unwrap()
            .extend(rule.ocr_elements.unwrap());

        assert!(improves(
            &primary,
            &whole(&["one two three four five six seven eight nine ten"], 0.93)
        ));
    }

    /// Rows of two pieces cut at a word gap, then `whole_rows` rows read whole. The first piece of
    /// each cut row is a word longer than the one before, so the cuts do not line up in a column.
    fn cut_rows(split_rows: usize, whole_rows: usize) -> ExtractedDocument {
        let gap = SPACE + SPACE / 4;
        let lefts: Vec<String> = (0..split_rows)
            .map(|row| ["abcd"; 4].join(" ") + &" efgh".repeat(row))
            .collect();
        let mut rows: Vec<Vec<(u32, &str)>> = lefts
            .iter()
            .map(|left| vec![(100, left.as_str()), (after(100, left, gap), "epsilon zeta eta theta")])
            .collect();
        rows.extend((0..whole_rows).map(|_| vec![(100, "alpha beta gamma delta epsilon zeta eta theta")]));
        let rows: Vec<&[(u32, &str)]> = rows.iter().map(Vec::as_slice).collect();
        read(&rows, 0.85)
    }

    /// Three cut rows are the fewest that count as a split read: two, however clean, are not.
    #[test]
    fn two_cut_rows_are_not_a_split_read() {
        assert!(!splits_lines(&cut_rows(2, 0)));
        assert!(splits_lines(&cut_rows(3, 0)));
    }

    /// Cuts must reach five eighths of the rows: three cut rows among four pass (3 * 8 >= 4 * 5),
    /// among five they do not (24 < 25).
    #[test]
    fn cuts_in_fewer_than_five_eighths_of_the_rows_are_not_a_split_read() {
        assert!(splits_lines(&cut_rows(3, 1)));
        assert!(!splits_lines(&cut_rows(3, 2)));
    }

    fn whole_words(count: usize, confidence: f64) -> ExtractedDocument {
        let text = (0..count)
            .map(|index| format!("w{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        whole(&[text.as_str()], confidence)
    }

    /// The single-column read keeps 85 to 115 percent of the sparse read's confident words, both
    /// ends included.
    #[test]
    fn the_single_column_read_keeps_between_85_and_115_percent_of_the_words() {
        let primary = whole_words(20, 0.85);
        for (kept, expected) in [(16, false), (17, true), (23, true), (24, false)] {
            assert_eq!(improves(&primary, &whole_words(kept, 0.93)), expected, "{kept} of 20");
        }
    }

    /// A read with more than 30 percent of its words under 0.3 in confidence is not kept though it
    /// keeps 85 percent of the confident words at a higher mean: 17 words at 0.99 and 8 at 0.1.
    #[test]
    fn a_single_column_read_without_a_robust_confidence_distribution_is_not_kept() {
        let primary = whole_words(20, 0.60);
        let mut candidate = whole_words(25, 0.99);
        for element in candidate
            .ocr_elements
            .as_mut()
            .unwrap()
            .iter_mut()
            .filter(|element| element.level == OcrElementLevel::Word)
            .skip(17)
        {
            element.confidence.recognition = 0.1;
        }
        assert!(!has_robust_word_confidence_distribution(&candidate));
        assert!(!improves(&primary, &candidate));
        assert!(improves(&primary, &whole_words(17, 0.99)));
    }

    /// Only a sparse read xberg chose itself is re-read: not one the caller gave a page mode, and
    /// not one a page route read in another mode.
    #[test]
    fn only_an_implicit_whole_image_sparse_read_is_re_read() {
        use super::super::{WHOLE_IMAGE_TESSERACT_PSM, is_implicit_whole_image_psm};
        let tesseract = |psm: Option<i32>| OcrConfig {
            backend: "tesseract".into(),
            tesseract_config: psm.map(|psm| crate::types::TesseractConfig {
                psm: Some(psm),
                ..Default::default()
            }),
            ..OcrConfig::default()
        };
        assert!(is_implicit_whole_image_psm(
            crate::plugins::set::default_plugin_set(),
            &tesseract(None),
            &tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM))
        ));
        assert!(!is_implicit_whole_image_psm(
            crate::plugins::set::default_plugin_set(),
            &tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM)),
            &tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM))
        ));
        assert!(!is_implicit_whole_image_psm(
            crate::plugins::set::default_plugin_set(),
            &tesseract(None),
            &tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM + 1))
        ));
    }

    #[tokio::test]
    async fn a_split_read_is_replaced_by_a_better_single_column_read() {
        let gap = SPACE + SPACE / 4;
        let primary = read(
            &[
                &[
                    (100, "Landlord: Brazos"),
                    (after(100, "Landlord: Brazos", gap), "Partners LP"),
                ],
                &[
                    (100, "Tenant: Lone"),
                    (after(100, "Tenant: Lone", gap), "Star Cold Chain"),
                ],
                &[(100, "Year 1"), (after(100, "Year 1", gap), "Monthly Base Rent: due")],
            ],
            0.85,
        );
        let candidate = whole(
            &[
                "Landlord: Brazos Partners LP",
                "Tenant: Lone Star Cold Chain",
                "Year 1 Monthly Base Rent: due",
            ],
            0.93,
        );
        let expected = candidate.ocr_elements.as_ref().map(Vec::len);

        let selected = retry_split_lines(None, async || Ok(candidate), primary).await.unwrap();

        assert_eq!(selected.ocr_elements.as_ref().map(Vec::len), expected);
    }

    #[tokio::test]
    async fn optional_retry_failure_of_the_single_column_read_is_reported() {
        let primary = split_primary();
        let content = primary.content.clone();
        let read = async || Err(crate::XbergError::ocr("engine stopped at /private/model"));

        let selected = retry_split_lines(None, read, primary).await.unwrap();

        assert_eq!(selected.content, content);
        assert_eq!(selected.processing_warnings.len(), 1);
        assert_eq!(selected.processing_warnings[0].source, "ocr");
        assert_eq!(
            selected.processing_warnings[0].message,
            "Optional OCR retry (split lines) failed (ocr); kept the first read."
        );
    }

    #[tokio::test]
    async fn a_whole_read_is_not_read_again() {
        let primary = whole(&["Landlord: Brazos Partners LP", "Tenant: Lone Star Cold Chain"], 0.9);

        let selected = retry_split_lines(None, async || panic!("must not re-read"), primary)
            .await
            .unwrap();

        assert_eq!(selected.ocr_elements.as_ref().map(Vec::len), Some(11));
    }
    fn split_primary() -> ExtractedDocument {
        let gap = SPACE + SPACE / 4;
        read(
            &[
                &[
                    (100, "Landlord: Brazos"),
                    (after(100, "Landlord: Brazos", gap), "Partners LP"),
                ],
                &[
                    (100, "Tenant: Lone"),
                    (after(100, "Tenant: Lone", gap), "Star Cold Chain"),
                ],
                &[(100, "Year 1"), (after(100, "Year 1", gap), "Monthly Base Rent: due")],
            ],
            0.85,
        )
    }

    const WHOLE_ROWS: [&str; 3] = [
        "Landlord: Brazos Partners LP",
        "Tenant: Lone Star Cold Chain",
        "Year 1 Monthly Base Rent: due",
    ];

    #[tokio::test]
    async fn a_less_confident_single_column_read_leaves_the_first_read() {
        let primary = split_primary();
        let first = primary.ocr_elements.as_ref().map(Vec::len);
        let candidate = whole(&WHOLE_ROWS, 0.5);
        assert_ne!(candidate.ocr_elements.as_ref().map(Vec::len), first);

        let selected = retry_split_lines(None, async || Ok(candidate), primary).await.unwrap();

        assert_eq!(selected.ocr_elements.as_ref().map(Vec::len), first);
    }

    struct CountingBackend {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::plugins::Plugin for CountingBackend {
        fn name(&self) -> &str {
            "counting"
        }
        fn version(&self) -> String {
            "1.0.0".into()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for CountingBackend {
        fn backend_type(&self) -> crate::plugins::OcrBackendType {
            crate::plugins::OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(whole(&WHOLE_ROWS, 0.93))
        }
    }

    /// A page mode the caller chose is not re-read; one xberg chose is.
    #[tokio::test]
    async fn only_an_implicit_whole_image_read_is_sent_back_to_the_backend() {
        use super::super::{WHOLE_IMAGE_TESSERACT_PSM, retry_split_sparse_lines};
        let tesseract = |psm: Option<i32>| OcrConfig {
            backend: "tesseract".into(),
            tesseract_config: psm.map(|psm| crate::types::TesseractConfig {
                psm: Some(psm),
                ..Default::default()
            }),
            ..OcrConfig::default()
        };
        let effective = tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM));
        for (original, expected_calls) in [(tesseract(None), 1), (tesseract(Some(WHOLE_IMAGE_TESSERACT_PSM)), 0)] {
            let backend = Arc::new(CountingBackend {
                calls: std::sync::atomic::AtomicUsize::new(0),
            });
            let erased: Arc<dyn OcrBackend> = backend.clone();

            retry_split_sparse_lines(
                crate::plugins::set::default_plugin_set(),
                &erased,
                Arc::new(vec![1]),
                (&original, &effective),
                None,
                split_primary(),
            )
            .await
            .unwrap();

            assert_eq!(backend.calls.load(std::sync::atomic::Ordering::SeqCst), expected_calls);
        }
    }
}
