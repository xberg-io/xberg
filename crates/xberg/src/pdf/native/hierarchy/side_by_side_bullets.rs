//! Side-by-side columns of bullet lists (xberg-io/xberg#4260).
//!
//! A table-like block of three bullet columns is not read row by row: each column is a list
//! running top to bottom, so wrapping and item counts differ between columns. Reading rows
//! alternates unrelated items. A band of rows split by empty corridors where every column reads
//! as a bullet list (most lines open a bullet or dash item) is read column by column, each
//! top to bottom.

use xberg_native_pdf::layout::TextSpan;

use super::super::span_geometry::is_unrotated;
use super::super::text::span_has_ink;
use crate::pdf::table_reconstruct::opens_bulleted_item;

/// Baseline difference, as a fraction of the glyph height, within which spans share a row.
const SAME_ROW_FRACTION: f32 = 0.2;
/// Narrowest corridor between columns, in median glyph heights of the page.
const MIN_CORRIDOR_HEIGHTS: f32 = 1.0;
/// Fewest filled lines a column needs before it counts as a bullet-list column.
const MIN_COLUMN_LINES: usize = 3;
/// Fewest lines of a column that must open a bulleted item.
const MIN_BULLET_LINES: usize = 3;
/// Share of a column's filled lines that must open a bulleted item, in percent.
const MIN_BULLET_PERCENT: usize = 50;
/// Most rows one band scan reads, bounding per-row retries on a page with no qualifying band.
const MAX_BAND_ROWS: usize = 128;
/// Slack around a column interval, in points, a continuation line's span centre may sit in.
const MIN_COLUMN_TOLERANCE_PTS: f32 = 4.0;

/// Read every side-by-side band of bullet-list columns in `spans` column by column, left to
/// right, each column top to bottom; every other span keeps its place.
pub(super) fn read_side_by_side_bullet_columns(spans: &mut [TextSpan]) {
    let rows = sequence_rows(spans);
    let heights: Vec<f32> = spans
        .iter()
        .filter(|span| span_has_ink(span) && is_upright(span))
        .map(|span| span.bbox.height)
        .collect();
    let Some(median_height) = median(&heights) else {
        return;
    };
    let min_corridor = median_height * MIN_CORRIDOR_HEIGHTS;
    let mut first = 0;
    while first < rows.len() {
        match bullet_band(spans, &rows, first, min_corridor) {
            Some((start, end, columns)) => {
                read_band_columns(&mut spans[rows[start].start..rows[end].end], &columns);
                first = end + 1;
            }
            None => first += 1,
        }
    }
}

/// A run of consecutive spans on one baseline.
struct Row {
    start: usize,
    end: usize,
}

/// Split `spans` into runs of ink spans sharing a baseline; a whitespace span joins the row it
/// follows.
fn sequence_rows(spans: &[TextSpan]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut row_anchor: Option<usize> = None;
    for (index, span) in spans.iter().enumerate() {
        if !span_has_ink(span)
            && let Some(row) = rows.last_mut()
        {
            row.end = index + 1;
            continue;
        }
        let joins = row_anchor.is_some_and(|anchor| {
            let anchor = &spans[anchor];
            (span.bbox.y - anchor.bbox.y).abs() <= SAME_ROW_FRACTION * anchor.bbox.height.min(span.bbox.height)
        });
        if joins && let Some(row) = rows.last_mut() {
            row.end = index + 1;
            continue;
        }
        rows.push(Row {
            start: index,
            end: index + 1,
        });
        row_anchor = span_has_ink(span).then_some(index);
    }
    rows
}

fn is_upright(span: &TextSpan) -> bool {
    is_unrotated(span)
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && span.bbox.height > 0.0
}

/// The columns of `extents`, split wherever an empty x-corridor at least `min_corridor` wide
/// separates them.
fn split_columns(extents: &[(f32, f32)], min_corridor: f32) -> Vec<(f32, f32)> {
    let mut sorted = extents.to_vec();
    sorted.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut columns: Vec<(f32, f32)> = Vec::new();
    for (left, right) in sorted {
        match columns.last_mut() {
            Some(column) if left - column.1 < min_corridor => column.1 = column.1.max(right),
            _ => columns.push((left, right)),
        }
    }
    columns
}

/// The column containing `x`, or the nearest column when `x` sits in a corridor.
fn column_index(columns: &[(f32, f32)], x: f32) -> usize {
    columns
        .iter()
        .position(|&(left, right)| x >= left && x <= right)
        .or_else(|| {
            columns
                .iter()
                .enumerate()
                .min_by(|(_, left), (_, right)| {
                    let distance = |(l, r): &(f32, f32)| {
                        if x < *l { *l - x } else { x - *r }
                    };
                    distance(left).total_cmp(&distance(right))
                })
                .map(|(index, _)| index)
        })
        .unwrap_or(0)
}

/// The maximal band of rows starting at `start` that still has an empty corridor between its
/// columns and reads as side-by-side bullet columns; returns its first and last row and columns.
fn bullet_band(
    spans: &[TextSpan],
    rows: &[Row],
    start: usize,
    min_corridor: f32,
) -> Option<(usize, usize, Vec<(f32, f32)>)> {
    let mut occupied: Vec<(f32, f32)> = Vec::new();
    let mut band: Option<(usize, Vec<(f32, f32)>)> = None;
    let end_limit = rows.len().min(start + MAX_BAND_ROWS);
    for row_index in start..end_limit {
        let row = &rows[row_index];
        for span in &spans[row.start..row.end] {
            if !span_has_ink(span) || !is_upright(span) {
                continue;
            }
            occupied.push((span.bbox.x, span.bbox.x + span.bbox.width.max(0.0)));
        }
        let columns = split_columns(&occupied, min_corridor);
        if columns.len() >= 2 {
            band = Some((row_index, columns));
        } else if band.is_some() {
            break;
        }
    }
    accept_band(spans, rows, start, band, min_corridor)
}

fn row_has_bullet_marker(spans: &[TextSpan], row: &Row) -> bool {
    spans[row.start..row.end]
        .iter()
        .any(|span| span_has_ink(span) && is_upright(span) && opens_bulleted_item(span.text.trim()))
        || spans[row.start..row.end].iter().any(|span| {
            let trimmed = span.text.trim();
            span_has_ink(span)
                && is_upright(span)
                && trimmed.chars().count() == 1
                && trimmed.chars().next().is_some_and(|character| {
                    crate::pdf::structure::is_bullet_glyph(character)
                        || matches!(character, '-' | '\u{2013}' | '\u{2014}')
                })
        })
}

fn accept_band(
    spans: &[TextSpan],
    rows: &[Row],
    start: usize,
    band: Option<(usize, Vec<(f32, f32)>)>,
    min_corridor: f32,
) -> Option<(usize, usize, Vec<(f32, f32)>)> {
    let (raw_end, _) = band?;
    let first = (start..=raw_end).find(|&row| row_has_bullet_marker(spans, &rows[row]))?;
    let mut occupied: Vec<(f32, f32)> = Vec::new();
    let mut end = first;
    let mut columns: Vec<(f32, f32)> = Vec::new();
    for row_index in first..=raw_end {
        let row = &rows[row_index];
        let upright: Vec<&TextSpan> = spans[row.start..row.end]
            .iter()
            .filter(|span| span_has_ink(span) && is_upright(span))
            .collect();
        let bullet_row = row_has_bullet_marker(spans, row);
        if !bullet_row && !upright.is_empty() && !columns.is_empty() {
            let inside = upright.iter().all(|span| {
                let center = span.bbox.x + span.bbox.width * 0.5;
                columns.iter().any(|&(left, right)| {
                    center >= left - MIN_COLUMN_TOLERANCE_PTS && center <= right + MIN_COLUMN_TOLERANCE_PTS
                })
            });
            if !inside {
                break;
            }
        }
        if upright.is_empty() && !bullet_row {
            continue;
        }
        occupied.extend(
            upright
                .iter()
                .map(|span| (span.bbox.x, span.bbox.x + span.bbox.width.max(0.0))),
        );
        columns = split_columns(&occupied, min_corridor);
        end = row_index;
    }
    if columns.len() < 2 {
        return None;
    }
    let mut column_lines: Vec<Vec<String>> = vec![Vec::new(); columns.len()];
    for row in &rows[first..=end] {
        let mut row_columns: Vec<Vec<&str>> = vec![Vec::new(); columns.len()];
        for span in &spans[row.start..row.end] {
            if !span_has_ink(span) || !is_upright(span) {
                continue;
            }
            let column = column_index(&columns, span.bbox.x + span.bbox.width * 0.5);
            row_columns[column].push(span.text.trim());
        }
        for (column, texts) in row_columns.into_iter().enumerate() {
            let line = texts.join(" ");
            let line = line.trim();
            if !line.is_empty() {
                column_lines[column].push(line.to_string());
            }
        }
    }
    let bullet_columns = column_lines
        .iter()
        .filter(|lines| reads_as_bullet_column(lines))
        .count();
    let every_column_reads_as_a_list = column_lines
        .iter()
        .all(|lines| lines.len() < MIN_COLUMN_LINES || reads_as_bullet_column(lines));
    (bullet_columns >= 2 && every_column_reads_as_a_list).then_some((first, end, columns))
}

/// Whether `lines` is one side-by-side bullet list column: most lines open with a bullet or dash
/// item, with at least [`MIN_BULLET_LINES`] such items.
fn reads_as_bullet_column(lines: &[String]) -> bool {
    if lines.len() < MIN_COLUMN_LINES {
        return false;
    }
    let bullets = lines.iter().filter(|line| opens_bulleted_item(line)).count();
    bullets >= MIN_BULLET_LINES && bullets * 100 >= lines.len() * MIN_BULLET_PERCENT
}

/// Reorder `band` column by column, left to right, keeping the top-to-bottom order inside each
/// column.
fn read_band_columns(band: &mut [TextSpan], columns: &[(f32, f32)]) {
    let mut keyed: Vec<(usize, TextSpan)> = band
        .iter_mut()
        .map(|span| {
            let column = if is_upright(span) && span_has_ink(span) {
                column_index(columns, span.bbox.x + span.bbox.width * 0.5) + 1
            } else if is_upright(span) {
                column_index(columns, span.bbox.x + span.bbox.width * 0.5) + 1
            } else {
                0
            };
            (column, std::mem::take(span))
        })
        .collect();
    keyed.sort_by_key(|(column, _)| *column);
    for (slot, (_, span)) in band.iter_mut().zip(keyed) {
        *slot = span;
    }
}

fn median(values: &[f32]) -> Option<f32> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() / 2).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::native::hierarchy::test_spans::{rows, texts};

    const GLYPH_HEIGHT: f32 = 9.0;
    const ROW_STEP: f32 = 12.0;

    fn span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
        super::super::test_spans::span(text, x, y, width, GLYPH_HEIGHT)
    }

    /// Three bullet columns on page 7 of issue-71-duplicate-chars-2, their items staggered and
    /// wrapped independently. Left column starts at x 236, middle at 315, right at 422.
    fn three_bullet_columns() -> Vec<TextSpan> {
        let top = 500.0;
        let y = |row: usize| top - row as f32 * ROW_STEP;
        vec![
            span("• Myélome", 236.0, y(0), 36.0),
            span("• Défaut sécrétion :", 315.0, y(0), 64.0),
            span("• Uropathie obstructive", 422.0, y(0), 75.0),
            span("• Cystinose", 236.0, y(1), 38.0),
            span("– – Sjögren, Lupus", 324.0, y(1), 58.0),
            span("• Hyporéninisme et", 422.0, y(1), 64.0),
            span("• Acétazolamide", 236.0, y(2), 53.0),
            span("– – Certaines", 324.0, y(2), 41.0),
            span("hypoaldostéronisme (diabète)", 428.0, y(2), 96.0),
            span("• Ifosfamide", 236.0, y(3), 39.0),
            span("hypercalciuries", 332.0, y(3), 49.0),
            span("• IEC/ARA2, AINS", 422.0, y(3), 59.0),
            span("• Ténofovir", 236.0, y(4), 35.0),
            span("– – Drépanocytose", 324.0, y(4), 72.0),
            span("• Spironolactone, Amiloride", 422.0, y(4), 90.0),
            span("– – Formes héréditaires", 324.0, y(5), 73.0),
            span("• Insuffisance surrénale", 422.0, y(5), 77.0),
            span("Déficit gradient :", 315.0, y(6), 58.0),
            span("• Héparines", 422.0, y(6), 38.0),
            span("– – Amphotéricine B", 324.0, y(7), 61.0),
            span("• Anticalcineurines", 422.0, y(7), 62.0),
            span("• Triméthoprime", 422.0, y(8), 59.0),
            span("• Pentamidine", 422.0, y(9), 52.0),
        ]
    }

    #[test]
    fn three_side_by_side_bullet_columns_are_read_one_column_at_a_time() {
        let mut spans = rows(three_bullet_columns());
        let expected = [
            "• Myélome",
            "• Cystinose",
            "• Acétazolamide",
            "• Ifosfamide",
            "• Ténofovir",
            "• Défaut sécrétion :",
            "– – Sjögren, Lupus",
            "– – Certaines",
            "hypercalciuries",
            "– – Drépanocytose",
            "– – Formes héréditaires",
            "Déficit gradient :",
            "– – Amphotéricine B",
            "• Uropathie obstructive",
            "• Hyporéninisme et",
            "hypoaldostéronisme (diabète)",
            "• IEC/ARA2, AINS",
            "• Spironolactone, Amiloride",
            "• Insuffisance surrénale",
            "• Héparines",
            "• Anticalcineurines",
            "• Triméthoprime",
            "• Pentamidine",
        ];

        read_side_by_side_bullet_columns(&mut spans);

        assert_eq!(texts(&spans), expected);

        let mut ordered = rows(three_bullet_columns());
        super::super::reorder_page_reading_order(&mut ordered, 612.0, 792.0, 0);
        assert_eq!(
            texts(&ordered),
            expected,
            "the page reading-order pass must apply the bullet-column order"
        );
    }

    #[test]
    fn prose_columns_that_open_without_bullets_keep_their_row_order() {
        let mut spans = rows(vec![
            span("Alpha beta gamma delta.", 100.0, 500.0, 120.0),
            span("Another sentence starts here.", 300.0, 500.0, 130.0),
            span("Epsilon zeta eta theta.", 100.0, 488.0, 120.0),
            span("More words on the right.", 300.0, 488.0, 120.0),
            span("Iota kappa lambda.", 100.0, 476.0, 100.0),
            span("Last line of the page.", 300.0, 476.0, 110.0),
        ]);
        let before: Vec<String> = texts(&spans).into_iter().map(str::to_owned).collect();

        read_side_by_side_bullet_columns(&mut spans);

        assert_eq!(texts(&spans), before);
    }
}
