//! Splitting a ruled column at the text gutters its value lines share (xberg-io/xberg#3445).
//!
//! A percentage table can rule only its outer edge and one rule between two halves while its
//! value rows hold five columns each: `$577 $1,036 $0.00 10% $577`. The ruled grid then has two
//! cells per row and every half's values sit in one cell. [`split`] reads the gutters the
//! half's value lines agree on and cuts the cell there, while a heading line that runs across
//! the half keeps its whole width as a spanning cell.

use super::{MIN_TEXT_COLUMN_GAP, TableCell, TableRow, TextSpan, extract_cell_text};

/// Fewest lines of a column that must show a gutter before the column splits there: one or two
/// wide word gaps are spacing, not a column edge.
const MIN_GUTTER_LINES: usize = 5;
/// Share of a column's multi-run lines that must show a gutter, in percent.
const MIN_GUTTER_LINE_SHARE_PERCENT: usize = 60;
/// Fewest gutters a column must show, so the split yields at least three value columns: two
/// values side by side are one table cell's label and value, not an unruled value track.
const MIN_GUTTERS_PER_COLUMN: usize = 2;
/// Most pieces one ruled column may split into.
const MAX_VALUE_COLUMNS: usize = 6;
/// Longest piece, in characters, that still reads as a value rather than prose.
const MAX_VALUE_PIECE_CHARS: usize = 24;
/// Most words a piece may hold and still read as a value.
const MAX_VALUE_PIECE_WORDS: usize = 3;
/// Longest digit-free piece, in characters, that still reads as a value (`N/A`, `Single`).
const MAX_DIGIT_FREE_VALUE_CHARS: usize = 8;
/// Two spans share a line when their centres are within this many points.
const LINE_TOLERANCE: f32 = 3.0;

/// A run of a line: its horizontal extent and the text inside it.
struct Run {
    left: f32,
    right: f32,
    text: String,
}

/// A gap between two runs of a line: the strip no text occupies.
struct Gap {
    left: f32,
    right: f32,
}

/// Split each ruled cell at the text gutters its value lines share, returning the rows and their
/// new column count. Rows and columns where no gutter is evidenced are returned unchanged.
pub(super) fn split(
    rows: Vec<TableRow>,
    cell_span_indices: &[Vec<Vec<usize>>],
    spans: &[TextSpan],
    num_cols: usize,
    max_columns: usize,
) -> (Vec<TableRow>, usize) {
    if cell_span_indices.len() != rows.len() {
        return (rows, num_cols);
    }
    let plans = column_plans(cell_span_indices, spans, num_cols);
    if plans.iter().all(Vec::is_empty) {
        return (rows, num_cols);
    }
    let columns: usize = plans.iter().map(|gutters| gutters.len() + 1).sum();
    if columns > max_columns {
        return (rows, num_cols);
    }
    let split_rows = rows
        .into_iter()
        .zip(cell_span_indices)
        .map(|(row, indices)| split_row(row, indices, &plans, spans))
        .collect();
    (split_rows, columns)
}

/// The gutters, left to right, each column's value lines agree on.
fn column_plans(cell_span_indices: &[Vec<Vec<usize>>], spans: &[TextSpan], num_cols: usize) -> Vec<Vec<f32>> {
    (0..num_cols)
        .map(|column| column_gutters(cell_span_indices, spans, column))
        .collect()
}

fn column_gutters(cell_span_indices: &[Vec<Vec<usize>>], spans: &[TextSpan], column: usize) -> Vec<f32> {
    let mut multi_run_lines: Vec<Vec<Run>> = Vec::new();
    let mut gaps: Vec<Gap> = Vec::new();
    let mut populated_lines = 0usize;
    for row in cell_span_indices {
        let Some(indices) = row.get(column) else { continue };
        if indices
            .iter()
            .any(|&index| spans.get(index).is_some_and(|span| !span.text.trim().is_empty()))
        {
            populated_lines += 1;
        }
        for line in cell_lines(indices, spans) {
            let runs = line_runs(&line);
            if runs.len() < 2 {
                continue;
            }
            gaps.extend(
                runs.windows(2)
                    .map(|pair| Gap {
                        left: pair[0].right,
                        right: pair[1].left,
                    })
                    .filter(|gap| gap.right - gap.left >= MIN_TEXT_COLUMN_GAP),
            );
            multi_run_lines.push(runs);
        }
    }
    if multi_run_lines.len() < MIN_GUTTER_LINES || multi_run_lines.len() * 2 < populated_lines {
        return Vec::new();
    }
    let mut candidates = clustered_gutters(&gaps, multi_run_lines.len());
    candidates.truncate(MAX_VALUE_COLUMNS - 1);
    if candidates.len() < MIN_GUTTERS_PER_COLUMN || !pieces_read_as_values(&multi_run_lines, &candidates) {
        return Vec::new();
    }
    candidates
}

/// One line's spans, left to right.
fn cell_lines<'a>(indices: &[usize], spans: &'a [TextSpan]) -> Vec<Vec<&'a TextSpan>> {
    let mut entries: Vec<&TextSpan> = indices.iter().filter_map(|&index| spans.get(index)).collect();
    entries.sort_by(|a, b| {
        crate::utils::safe_float_cmp(b.bbox.center().y, a.bbox.center().y)
            .then(crate::utils::safe_float_cmp(a.bbox.left(), b.bbox.left()))
    });
    let mut lines: Vec<Vec<&TextSpan>> = Vec::new();
    for span in entries {
        if span.text.trim().is_empty() {
            continue;
        }
        match lines.last_mut() {
            Some(line) if (line[0].bbox.center().y - span.bbox.center().y).abs() <= LINE_TOLERANCE => line.push(span),
            _ => lines.push(vec![span]),
        }
    }
    lines
}

/// The runs of a line separated by at least [`MIN_TEXT_COLUMN_GAP`].
fn line_runs(line: &[&TextSpan]) -> Vec<Run> {
    let mut entries: Vec<&TextSpan> = line.iter().copied().collect();
    entries.sort_by(|a, b| crate::utils::safe_float_cmp(a.bbox.left(), b.bbox.left()));
    let mut runs: Vec<Run> = Vec::new();
    for span in entries {
        let (left, right) = (span.bbox.left(), span.bbox.right());
        match runs.last_mut() {
            Some(run) if left - run.right < MIN_TEXT_COLUMN_GAP => {
                run.right = run.right.max(right);
                run.text.push(' ');
                run.text.push_str(span.text.trim());
            }
            _ => runs.push(Run {
                left,
                right,
                text: span.text.trim().to_string(),
            }),
        }
    }
    runs
}

/// Gutter positions every supporting line leaves empty, left to right.
///
/// Each gap is the strip between two runs of one line. A column boundary stays empty in every
/// line that has a gap there even when the values beside it are right-aligned and their widths
/// differ, so gutters come from the intersection of the gaps that overlap, not from the midpoint
/// of each gap, which drifts with the value's width.
fn clustered_gutters(gaps: &[Gap], line_count: usize) -> Vec<f32> {
    let mut sorted: Vec<&Gap> = gaps.iter().collect();
    sorted.sort_by(|a, b| crate::utils::safe_float_cmp(a.left, b.left));
    let mut clusters: Vec<(f32, f32, usize)> = Vec::new();
    for gap in sorted {
        match clusters.last_mut() {
            Some((low, high, support)) if gap.left < *high => {
                *low = low.max(gap.left);
                *high = high.min(gap.right);
                *support += 1;
            }
            _ => clusters.push((gap.left, gap.right, 1)),
        }
    }
    let minimum = line_count.saturating_mul(MIN_GUTTER_LINE_SHARE_PERCENT).div_ceil(100);
    clusters
        .into_iter()
        .filter(|(low, high, support)| *support >= minimum.max(MIN_GUTTER_LINES) && high > low)
        .map(|(low, high, _)| (low + high) / 2.0)
        .collect()
}

/// Whether the pieces the gutters cut each line into read as values rather than running words,
/// and whether every piece is populated on most lines.
fn pieces_read_as_values(lines: &[Vec<Run>], gutters: &[f32]) -> bool {
    let mut populated = vec![0usize; gutters.len() + 1];
    let mut total = 0usize;
    for line in lines {
        for run in line {
            // A value column holds figures on every line; a phrase between wide word gaps
            // (`At least`, `But less than`) holds none and is a header, not a split.
            if !run.text.chars().any(|c| c.is_ascii_digit()) || !reads_as_value(&run.text) {
                return false;
            }
            let piece = gutters
                .iter()
                .filter(|&&gutter| gutter <= (run.left + run.right) / 2.0)
                .count();
            populated[piece] += 1;
            total += 1;
        }
    }
    let minimum_lines = lines.len().saturating_mul(MIN_GUTTER_LINE_SHARE_PERCENT).div_ceil(100);
    total > 0 && populated.iter().all(|&count| count >= minimum_lines)
}

/// A short numeric or label value such as `$1,036`, `10%` or `N/A`: a finished cell, not a line
/// of running text.
fn reads_as_value(text: &str) -> bool {
    let text = text.trim();
    let words = text.split_whitespace().count();
    let chars = text.chars().count();
    chars <= MAX_VALUE_PIECE_CHARS
        && words <= MAX_VALUE_PIECE_WORDS
        && (text.chars().any(|c| c.is_ascii_digit()) || chars <= MAX_DIGIT_FREE_VALUE_CHARS)
}

/// Rebuild one row, cutting each cell at its column's gutters.
fn split_row(row: TableRow, indices: &[Vec<usize>], plans: &[Vec<f32>], spans: &[TextSpan]) -> TableRow {
    let mut cells = Vec::new();
    for (column, cell) in row.cells.into_iter().enumerate() {
        let gutters = plans.get(column).map(Vec::as_slice).unwrap_or(&[]);
        if gutters.is_empty() {
            cells.push(cell);
            continue;
        }
        let pieces = gutters.len() + 1;
        let cell_indices = indices.get(column).map(Vec::as_slice).unwrap_or(&[]);
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); pieces];
        for &index in cell_indices {
            let Some(span) = spans.get(index) else { continue };
            let centre = span.bbox.center().x;
            let piece = gutters.iter().filter(|&&gutter| gutter <= centre).count();
            buckets[piece].push(index);
        }
        // A heading cell reads across the gutters (its pieces are phrases, not values): keep it
        // whole and spanning so its text is not cut into column fragments.
        let filled: Vec<&Vec<usize>> = buckets.iter().filter(|bucket| !bucket.is_empty()).collect();
        let heading = filled.len() <= 1
            || filled
                .iter()
                .any(|bucket| !reads_as_value(&extract_cell_text(bucket, spans)));
        if heading {
            let mut cell = cell;
            cell.colspan = pieces as u32;
            cells.push(cell);
            continue;
        }
        for bucket in buckets {
            let text = extract_cell_text(&bucket, spans);
            let cell_spans = bucket.iter().filter_map(|&index| spans.get(index).cloned()).collect();
            let mcids = bucket
                .iter()
                .filter_map(|&index| spans.get(index).and_then(|span| span.mcid))
                .collect();
            let bbox = bucket
                .iter()
                .filter_map(|&index| spans.get(index).map(|span| span.bbox))
                .reduce(|left, right| left.union(&right))
                .or(cell.bbox);
            cells.push(TableCell {
                text,
                spans: cell_spans,
                colspan: 1,
                rowspan: 1,
                mcids,
                bbox,
                is_header: cell.is_header,
            });
        }
    }
    TableRow {
        cells,
        is_header: row.is_header,
    }
}
