use super::{HashMap, PdfParagraph, Table, TableTokenCoverage, positioned_line_rect};
use crate::pdf::structure::assembly::{PdfLine, line_is_horizontal};
use crate::types::BoundingBox;
use crate::types::tables::LayoutOcrWord;

// The comparison is optional, but uniqueness requires examining the whole page. ~keep
const MAX_PAGE_COMPARISONS: usize = 1_000_000;

type BodyLine = (usize, usize);
type SourceWord = (usize, usize, usize);

/// A retained layout table can take a line only when it prints that positioned row's word
/// occurrences in reading order. Another line using those same words leaves both copies. ~keep
pub(super) fn printed_lines(
    paragraphs: &[PdfParagraph],
    tables: &[(&Table, TableTokenCoverage)],
    texts: &[Vec<String>],
    must_keep: impl Fn(BodyLine) -> bool,
) -> HashMap<BodyLine, usize> {
    let source_entries = tables
        .iter()
        .filter_map(|(table, _)| table.ocr_read.layout_words())
        .flatten()
        .fold(0usize, |total, row| total.saturating_add(row.len().saturating_add(1)));
    let lines = paragraphs
        .iter()
        .fold(0usize, |total, paragraph| total.saturating_add(paragraph.lines.len()));
    if source_entries == 0 || !within_work_limit(lines, tables.len(), source_entries) {
        return HashMap::new();
    }
    let trace = std::env::var_os("XBERG_PROOF_5993_SOURCE_IDENTITY").is_some();
    let mut candidates = Vec::new();
    let mut body_occurrences = HashMap::<SourceWord, usize>::new();
    for (paragraph_index, (paragraph, texts)) in paragraphs.iter().zip(texts).enumerate() {
        for (line_index, (line, text)) in paragraph.lines.iter().zip(texts).enumerate() {
            if line.baseline_y.is_none()
                || !line_is_horizontal(line)
                || line.segments.iter().any(|segment| {
                    segment.vertical_writing
                        || ![segment.x, segment.y, segment.width, segment.height]
                            .into_iter()
                            .all(f32::is_finite)
                        || segment.width <= 0.0
                        || segment.height <= 0.0
                })
            {
                continue;
            }
            let Some(rect) = positioned_line_rect(line) else {
                continue;
            };
            let mut owners = tables
                .iter()
                .enumerate()
                .filter(|(_, (table, _))| table.bounding_box.is_some_and(|bounds| contains(bounds, rect)));
            let (Some((table_index, (table, _))), None) = (owners.next(), owners.next()) else {
                continue;
            };
            let Some(rows) = table.ocr_read.layout_words() else {
                continue;
            };
            if trace {
                let anchors = proof_5993_anchor_bits(text);
                if matches!(anchors, 3 | 12) {
                    trace_source((anchors, paragraph_index, line_index), rows, rect, text, line);
                }
            }
            let Some(words) = matching_source_words(rows, rect, text) else {
                continue;
            };
            let matched: Vec<_> = words.iter().map(|&(row, word)| (table_index, row, word)).collect();
            for occurrence in &matched {
                *body_occurrences.entry(*occurrence).or_default() += 1;
            }
            let line_index = (paragraph_index, line_index);
            if !must_keep(line_index)
                && words_follow_segments(rows, &words, line)
                && !overlaps_other_table(rows, &words, tables, table_index)
            {
                candidates.push((line_index, table_index, matched));
            }
        }
    }

    candidates
        .into_iter()
        .filter_map(|(line, table, words)| {
            words
                .iter()
                .all(|word| body_occurrences[word] == 1)
                .then_some((line, table))
        })
        .collect()
}

fn matching_source_words(
    rows: &[Vec<LayoutOcrWord>],
    (left, bottom, right, top): (f32, f32, f32, f32),
    text: &str,
) -> Option<Vec<(usize, usize)>> {
    let words = text.split_whitespace();
    words.clone().next()?;
    let [left, bottom, right, top] = [left, bottom, right, top].map(f64::from);
    let mut matching = rows.iter().enumerate().filter_map(|(row_index, row)| {
        let placed = row.iter().enumerate().filter(|(_, word)| {
            let bounds = word.bounds;
            (left..=right).contains(&f64::midpoint(bounds.x0, bounds.x1))
                && (bottom..=top).contains(&f64::midpoint(bounds.y0, bounds.y1))
        });
        placed
            .clone()
            .map(|(_, word)| word.text.as_ref())
            .eq(words.clone())
            .then(|| placed.map(|(word, _)| (row_index, word)).collect())
    });
    let matched = matching.next()?;
    matching.next().is_none().then_some(matched)
}

/// The union box can cover gaps between displaced segments on the same baseline.
fn words_follow_segments(rows: &[Vec<LayoutOcrWord>], words: &[(usize, usize)], line: &PdfLine) -> bool {
    let mut body = line
        .segments
        .iter()
        .flat_map(|segment| segment.text.split_whitespace().map(move |word| (segment, word)));
    words.iter().all(|&(row, index)| {
        let word = &rows[row][index];
        let x = f64::midpoint(word.bounds.x0, word.bounds.x1);
        let y = f64::midpoint(word.bounds.y0, word.bounds.y1);
        body.next().is_some_and(|(segment, text)| {
            word.text.as_ref() == text
                && (f64::from(segment.x)..=f64::from(segment.x + segment.width)).contains(&x)
                && (f64::from(segment.y)..=f64::from(segment.y + segment.height)).contains(&y)
        })
    }) && body.next().is_none()
}

fn within_work_limit(lines: usize, tables: usize, source_entries: usize) -> bool {
    let per_line = tables.saturating_add(source_entries.saturating_mul(tables.saturating_add(3)));
    lines.saturating_mul(per_line) <= MAX_PAGE_COMPARISONS
}

/// Another table may select the same source word even if it cannot contain the full line.
fn overlaps_other_table(
    rows: &[Vec<LayoutOcrWord>],
    words: &[(usize, usize)],
    tables: &[(&Table, TableTokenCoverage)],
    owner: usize,
) -> bool {
    words.iter().any(|&(row, word)| {
        let source = rows[row][word].bounds;
        tables.iter().enumerate().any(|(index, (table, _))| {
            index != owner && table.bounding_box.is_some_and(|bounds| overlaps(source, bounds))
        })
    })
}

fn overlaps(first: BoundingBox, second: BoundingBox) -> bool {
    valid_box(second)
        && first.x0.max(second.x0) < first.x1.min(second.x1)
        && first.y0.max(second.y0) < first.y1.min(second.y1)
}

fn valid_box(bounds: BoundingBox) -> bool {
    [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
        .into_iter()
        .all(f64::is_finite)
        && bounds.x0 < bounds.x1
        && bounds.y0 < bounds.y1
}

fn contains(bounds: BoundingBox, (left, bottom, right, top): (f32, f32, f32, f32)) -> bool {
    valid_box(bounds)
        && f64::from(left) >= bounds.x0
        && f64::from(bottom) >= bounds.y0
        && f64::from(right) <= bounds.x1
        && f64::from(top) <= bounds.y1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_word_ownership_checks_the_whole_page_within_a_bounded_budget() {
        assert!(within_work_limit(100, 7, 999));
        assert!(!within_work_limit(100, 7, 1000));
        assert!(!within_work_limit(usize::MAX, usize::MAX, usize::MAX));
    }
}

fn proof_5993_anchor_bits(text: &str) -> u8 {
    text.split_whitespace().fold(0, |bits, word| {
        bits | match word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.') {
            "Canola" => 1,
            "31.83" => 2,
            "Sesame" => 4,
            "16.83" => 8,
            _ => 0,
        }
    })
}

#[allow(clippy::print_stderr)]
fn trace_source(
    (anchors, paragraph, line): (u8, usize, usize),
    rows: &[Vec<LayoutOcrWord>],
    (left, bottom, right, top): (f32, f32, f32, f32),
    text: &str,
    body: &PdfLine,
) {
    #[cfg(any(feature = "office", feature = "quality"))]
    use unicode_normalization::UnicodeNormalization;
    fn nfc(text: &str) -> String {
        #[cfg(any(feature = "office", feature = "quality"))]
        return text.nfc().collect();
        #[cfg(not(any(feature = "office", feature = "quality")))]
        text.to_owned()
    }
    fn boundary(text: &str) -> String {
        nfc(text.trim_matches(|c: char| c.is_ascii_punctuation()))
    }
    let inside = |word: &LayoutOcrWord| {
        let b = word.bounds;
        (f64::from(left)..=f64::from(right)).contains(&f64::midpoint(b.x0, b.x1))
            && (f64::from(bottom)..=f64::from(top)).contains(&f64::midpoint(b.y0, b.y1))
    };
    let mut placed: Vec<_> = rows.iter().flatten().filter(|word| inside(word)).take(33).collect();
    let words: Vec<_> = text.split_whitespace().take(33).collect();
    if placed.len() > 32 || words.len() > 32 {
        return;
    }
    let source: Vec<_> = placed.iter().copied().map(|word| word.text.as_ref()).collect();
    let body_nfc: Vec<_> = words.iter().map(|word| nfc(word)).collect();
    let source_nfc: Vec<_> = source.iter().map(|word| nfc(word)).collect();
    let mut body_sorted = body_nfc.clone();
    let mut source_sorted = source_nfc.clone();
    body_sorted.sort_unstable();
    source_sorted.sort_unstable();
    let participating: Vec<_> = rows.iter().filter(|row| row.iter().any(inside)).collect();
    let missing_in_row_outside = body_nfc
        .iter()
        .filter(|token| {
            !source_nfc.contains(token)
                && participating
                    .iter()
                    .flat_map(|row| row.iter())
                    .any(|word| nfc(&word.text) == token.as_str())
        })
        .count();
    let segment_exact = placed
        .iter()
        .filter(|word| {
            let b = word.bounds;
            let x = f64::midpoint(b.x0, b.x1);
            let y = f64::midpoint(b.y0, b.y1);
            body.segments.iter().any(|segment| {
                (f64::from(segment.x)..=f64::from(segment.x + segment.width)).contains(&x)
                    && (f64::from(segment.y)..=f64::from(segment.y + segment.height)).contains(&y)
                    && segment.text.split_whitespace().any(|text| text == word.text.as_ref())
            })
        })
        .count();
    placed.sort_by(|a, b| a.bounds.x0.total_cmp(&b.bounds.x0));
    eprintln!(
        "proof5993_identity anchors={anchors} paragraph={paragraph} line={line} body={} placed={} rows={} exact={} nfc={} nfc_available={} boundary={} reorder={} x_order={} concat={} segment_exact={segment_exact} missing_in_row_outside={missing_in_row_outside} ids=unavailable",
        words.len(),
        source.len(),
        participating.len(),
        words == source,
        body_nfc == source_nfc,
        cfg!(any(feature = "office", feature = "quality")),
        words
            .iter()
            .map(|word| boundary(word))
            .eq(source.iter().map(|word| boundary(word))),
        body_sorted == source_sorted,
        placed.iter().map(|word| word.text.as_ref()).eq(words.iter().copied()),
        body_nfc.concat() == source_nfc.concat(),
    );
}
