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
#[allow(clippy::print_stderr)]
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
    let trace = std::env::var_os("XBERG_PROOF_5993_OWNERSHIP").is_some();
    let mut candidates = Vec::new();
    let mut body_occurrences = HashMap::<SourceWord, usize>::new();
    for (paragraph_index, (paragraph, texts)) in paragraphs.iter().zip(texts).enumerate() {
        for (line_index, (line, text)) in paragraph.lines.iter().zip(texts).enumerate() {
            let anchors = if trace {
                super::super::proof_5993_anchor_bits(text)
            } else {
                0
            };
            let baseline = line.baseline_y.is_some();
            let horizontal = line_is_horizontal(line);
            let segments = line.segments.iter().all(|segment| {
                !segment.vertical_writing
                    && [segment.x, segment.y, segment.width, segment.height]
                        .into_iter()
                        .all(f32::is_finite)
                    && segment.width > 0.0
                    && segment.height > 0.0
            });
            let receipt = |reason| {
                if anchors != 0 {
                    eprintln!(
                        "proof5993_target stage=eligibility anchors={anchors} paragraph={paragraph_index} line={line_index} baseline={baseline} horizontal={horizontal} segments={segments} reason={reason}"
                    );
                }
            };
            if !baseline || !horizontal || !segments {
                receipt("geometry");
                continue;
            }
            let Some(rect) = positioned_line_rect(line) else {
                receipt("rect");
                continue;
            };
            let mut owners = tables
                .iter()
                .enumerate()
                .filter(|(_, (table, _))| table.bounding_box.is_some_and(|bounds| contains(bounds, rect)));
            let owner = owners.next();
            let another = owners.next();
            let (Some((table_index, (table, _))), None) = (owner, another) else {
                receipt(if owner.is_none() { "outside" } else { "ambiguous_owner" });
                if anchors != 0 {
                    for (table_index, (table, _)) in tables.iter().enumerate() {
                        if let Some(rows) = table.ocr_read.layout_words() {
                            trace_target_window((anchors, paragraph_index, line_index, table_index), rows, rect, text);
                        }
                    }
                }
                continue;
            };
            let Some(rows) = table.ocr_read.layout_words() else {
                receipt("no_source");
                continue;
            };
            receipt("entered");
            if anchors != 0 {
                trace_target_window((anchors, paragraph_index, line_index, table_index), rows, rect, text);
            }
            let Some(words) = matching_source_words(rows, rect, text) else {
                receipt("no_match");
                continue;
            };
            let matched: Vec<_> = words.iter().map(|&(row, word)| (table_index, row, word)).collect();
            for occurrence in &matched {
                *body_occurrences.entry(*occurrence).or_default() += 1;
            }
            let line_index = (paragraph_index, line_index);
            let fixed = must_keep(line_index);
            let follows = (!fixed || anchors != 0) && words_follow_segments(rows, &words, line);
            let other =
                ((!fixed && follows) || anchors != 0) && overlaps_other_table(rows, &words, tables, table_index);
            if anchors != 0 {
                let (paragraph, line) = line_index;
                eprintln!(
                    "proof5993_target stage=match anchors={anchors} paragraph={paragraph} line={line} words={} must_keep={fixed} segments={follows} other_table={other}",
                    matched.len(),
                );
            }
            if !fixed && follows && !other {
                candidates.push((line_index, table_index, matched, anchors));
            }
        }
    }

    candidates
        .into_iter()
        .filter_map(|(line, table, words, anchors)| {
            let duplicate = words.iter().any(|word| body_occurrences[word] != 1);
            if anchors != 0 {
                let (paragraph, line) = line;
                eprintln!(
                    "proof5993_target stage=claim anchors={anchors} paragraph={paragraph} line={line} duplicate={duplicate}"
                );
            }
            (!duplicate).then_some((line, table))
        })
        .collect()
}

#[allow(clippy::print_stderr)]
fn trace_target_window(
    (anchors, paragraph, line, table): (u8, usize, usize, usize),
    rows: &[Vec<LayoutOcrWord>],
    (left, bottom, right, top): (f32, f32, f32, f32),
    text: &str,
) {
    let [left, bottom, right, top] = [left, bottom, right, top].map(f64::from);
    let mut placed = Vec::new();
    let mut placed_rows = 0;
    let mut single = 0;
    for (row, entries) in rows.iter().enumerate() {
        let start = placed.len();
        placed.extend(entries.iter().filter_map(|entry| {
            let bounds = entry.bounds;
            ((left..=right).contains(&f64::midpoint(bounds.x0, bounds.x1))
                && (bottom..=top).contains(&f64::midpoint(bounds.y0, bounds.y1)))
            .then_some((row, entry))
        }));
        placed_rows += usize::from(placed.len() != start);
        single += usize::from(
            placed[start..]
                .iter()
                .map(|(_, entry)| entry.text.as_ref())
                .eq(text.split_whitespace()),
        );
    }
    let row_window = placed
        .first()
        .zip(placed.last())
        .map_or(0, |(first, last)| last.0 - first.0 + 1);
    let gaps = row_window.saturating_sub(placed_rows);
    let invalid = placed.iter().filter(|(_, entry)| !valid_box(entry.bounds)).count();
    placed.sort_by(|(_, a), (_, b)| a.bounds.x0.total_cmp(&b.bounds.x0));
    let overlaps = placed
        .windows(2)
        .filter(|pair| pair[0].1.bounds.x1 > pair[1].1.bounds.x0)
        .count();
    let sequence = placed
        .iter()
        .map(|(_, entry)| entry.text.as_ref())
        .eq(text.split_whitespace());
    eprintln!(
        "proof5993_target stage=window anchors={anchors} paragraph={paragraph} line={line} table={table} body_words={} placed={} rows={placed_rows} window={row_window} gaps={gaps} single={single} invalid={invalid} x_overlaps={overlaps} sequence={sequence}",
        text.split_whitespace().count(),
        placed.len(),
    );
}

fn matching_source_words(
    rows: &[Vec<LayoutOcrWord>],
    (left, bottom, right, top): (f32, f32, f32, f32),
    text: &str,
) -> Option<Vec<(usize, usize)>> {
    let words = text.split_whitespace();
    words.clone().next()?;
    let [left, bottom, right, top] = [left, bottom, right, top].map(f64::from);
    let placed = |row_index: usize| {
        rows[row_index].iter().enumerate().filter(move |(_, word)| {
            let bounds = word.bounds;
            (left..=right).contains(&f64::midpoint(bounds.x0, bounds.x1))
                && (bottom..=top).contains(&f64::midpoint(bounds.y0, bounds.y1))
        })
    };
    let mut matching = (0..rows.len()).filter_map(|row_index| {
        let placed = placed(row_index);
        placed
            .clone()
            .map(|(_, word)| word.text.as_ref())
            .eq(words.clone())
            .then(|| placed.map(|(word, _)| (row_index, word)).collect())
    });
    if let Some(matched) = matching.next() {
        return matching.next().is_none().then_some(matched);
    }

    // The layout model may split one horizontal OCR line across two adjacent grid rows. Every
    // occurrence in the body rectangle must still read left to right with disjoint ink boxes;
    // joining two vertically stacked lines at the same x does not make one occurrence. ~keep
    let mut matched = Vec::new();
    const MAX_CROSS_ROW_WORDS: usize = 64;
    for row_index in 0..rows.len() {
        for (word_index, _) in placed(row_index) {
            if matched.len() == MAX_CROSS_ROW_WORDS {
                return None;
            }
            matched.push((row_index, word_index));
        }
    }
    let first = matched.first()?.0;
    let last = matched.last()?.0;
    if last.checked_sub(first) != Some(1) {
        return None;
    }

    let source = |(row, word): (usize, usize)| &rows[row][word];
    matched.sort_by(|&a, &b| source(a).bounds.x0.total_cmp(&source(b).bounds.x0));
    (matched
        .windows(2)
        .all(|pair| source(pair[0]).bounds.x1 <= source(pair[1]).bounds.x0)
        && matched.iter().all(|&entry| valid_box(source(entry).bounds))
        && matched.iter().map(|&entry| source(entry).text.as_ref()).eq(words))
    .then_some(matched)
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
