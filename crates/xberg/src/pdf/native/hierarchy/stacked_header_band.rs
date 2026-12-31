//! Table header bands whose cells stack a different number of label lines, each cell centred
//! on the band: "UW Tier / Group" beside "Minimum / Vehicle / Miles" beside "BI". The cells'
//! lines interleave into rows closer together than any line of text, so a row-by-row read
//! scatters every cell's label across the band (pb_sample_page_16). Such a band is read cell
//! by cell: the spans are grouped into columns by horizontal overlap, the columns are read left
//! to right and each column top to bottom. Table reconstruction reads the same band as one
//! header row by the same rule (`table_core::overlap`).

use xberg_native_pdf::layout::TextSpan;

use super::super::text::span_has_ink;
use super::rows::{Row, SAME_ROW_FRACTION, is_upright, sequence_rows};
use crate::table_core::overlap::{
    STACKED_BAND_MAX_ROW_STEP, STACKED_BAND_MIN_ROW_WORDS, STACKED_BAND_MIN_ROWS, STACKED_BAND_MIN_STACKED_COLUMNS,
    extents_overlap, overlap_columns, ranges_intersect,
};

/// Largest ratio between the tallest and the shortest glyph height in a band; raised and
/// lowered script marks are smaller than their line.
const MAX_BAND_HEIGHT_RATIO: f32 = 1.2;
/// Largest gap, as a fraction of the glyph height, between two runs of one row that spell one
/// word; the small-cap runs of `ROTWORD()` sit 0.1pt apart at a 10pt glyph height, while words
/// are set at least a space apart.
const TOUCHING_RUN_GAP_FRACTION: f32 = 0.15;

/// Reorder every stacked header band in `spans` cell by cell, leaving all other spans in place.
pub(super) fn read_stacked_header_bands(spans: &mut [TextSpan]) {
    let rows = sequence_rows(spans);
    super::heading_probe::stacked_rows(spans, &rows, |pair, upper, lower| {
        trace_rows_stack(spans, pair, upper, lower)
    });
    let mut first = 0;
    while first < rows.len() {
        let mut last = first;
        while last + 1 < rows.len() && rows_stack(spans, &rows[last], &rows[last + 1]) {
            last += 1;
        }
        if last + 1 - first >= STACKED_BAND_MIN_ROWS {
            let start = rows[first].start;
            let end = rows[last].end;
            reorder_band(&mut spans[start..end]);
        }
        first = last + 1;
    }
}

fn glyph_height(span: &TextSpan) -> f32 {
    span.bbox.height
}

fn ink_spans<'a>(spans: &'a [TextSpan], row: &Row) -> Vec<&'a TextSpan> {
    spans[row.start..row.end]
        .iter()
        .filter(|span| span_has_ink(span))
        .collect()
}

/// True when `lower` is the next row of a stacked band that `upper` belongs to: both rows hold
/// several upright spans of one glyph height, `lower` sits less than a line below `upper`, no
/// span of one row overlaps a span of the other horizontally, as the lines of one column that
/// close together would, and the two rows cover one horizontal range, as the lines of two
/// blocks side by side do not.
fn rows_stack(spans: &[TextSpan], upper: &Row, lower: &Row) -> bool {
    let (upper, lower) = (ink_spans(spans, upper), ink_spans(spans, lower));
    if upper.len() < STACKED_BAND_MIN_ROW_WORDS || lower.len() < STACKED_BAND_MIN_ROW_WORDS {
        return false;
    }
    if !upper.iter().chain(&lower).all(|span| is_upright(span)) {
        return false;
    }
    let heights = upper.iter().chain(&lower).map(|span| glyph_height(span));
    let (shortest, tallest) = heights.fold((f32::INFINITY, 0.0_f32), |(low, high), height| {
        (low.min(height), high.max(height))
    });
    if tallest > MAX_BAND_HEIGHT_RATIO * shortest {
        return false;
    }
    let step = upper[0].bbox.y - lower[0].bbox.y;
    let extent = |span: &&TextSpan| (span.bbox.x, span.bbox.x + span.bbox.width);
    step > 0.0
        && step < STACKED_BAND_MAX_ROW_STEP * shortest
        && !extents_overlap(upper.iter().map(extent), lower.iter().map(extent))
        && ranges_intersect(upper.iter().map(extent), lower.iter().map(extent))
}

fn trace_rows_stack(spans: &[TextSpan], pair: usize, upper: &Row, lower: &Row) -> bool {
    let accepted = rows_stack(spans, upper, lower);
    let (upper, lower) = (ink_spans(spans, upper), ink_spans(spans, lower));
    let enough_ink = upper.len() >= STACKED_BAND_MIN_ROW_WORDS && lower.len() >= STACKED_BAND_MIN_ROW_WORDS;
    let upright = upper.iter().chain(&lower).all(|span| is_upright(span));
    let (shortest, tallest) = upper
        .iter()
        .chain(&lower)
        .map(|span| glyph_height(span))
        .fold((f32::INFINITY, 0.0_f32), |(low, high), height| {
            (low.min(height), high.max(height))
        });
    let height_matches = tallest.partial_cmp(&(MAX_BAND_HEIGHT_RATIO * shortest)) != Some(std::cmp::Ordering::Greater);
    let step = upper.first().zip(lower.first()).map(|(a, b)| a.bbox.y - b.bbox.y);
    let downward = step.is_some_and(|step| step > 0.0);
    let close = step.is_some_and(|step| step < STACKED_BAND_MAX_ROW_STEP * shortest);
    let extent = |span: &&TextSpan| (span.bbox.x, span.bbox.x + span.bbox.width);
    let ink_overlap = extents_overlap(upper.iter().map(extent), lower.iter().map(extent));
    let shared_range = ranges_intersect(upper.iter().map(extent), lower.iter().map(extent));
    let agrees =
        accepted == (enough_ink && upright && height_matches && downward && close && !ink_overlap && shared_range);
    eprintln!(
        "proof5995 stage=stacked_pair_gate pair={pair} upper_ink={} lower_ink={} enough_ink={enough_ink} upright={upright} height={height_matches} downward={downward} close={close} ink_overlap={ink_overlap} shared_range={shared_range} accepted={accepted} agrees={agrees}",
        upper.len(),
        lower.len(),
    );
    accepted
}

/// Read `band` column by column: spans whose horizontal extents overlap share a column, the
/// columns go left to right and each column top to bottom. Runs that touch on one row are one
/// word and share one extent, so a word drawn as several runs (the small caps `RO` `TWO R D`
/// `()` of NIST FIPS 197's `ROTWORD()`) stays in one column.
fn reorder_band(band: &mut [TextSpan]) {
    let mut extents: Vec<(f32, f32)> = band
        .iter()
        .map(|span| {
            let width = if span_has_ink(span) {
                span.bbox.width.max(0.0)
            } else {
                0.0
            };
            (span.bbox.x, span.bbox.x + width)
        })
        .collect();
    join_touching_runs(band, &mut extents);
    let columns = overlap_columns(&extents);
    let stacked = columns
        .iter()
        .filter(|column| stacks_two_rows(band, &column.members))
        .count();
    if stacked < STACKED_BAND_MIN_STACKED_COLUMNS {
        return;
    }
    let mut reading: Vec<usize> = Vec::with_capacity(band.len());
    for column in columns {
        let mut members = column.members;
        members.sort_by(|&upper, &lower| {
            band[lower]
                .bbox
                .y
                .total_cmp(&band[upper].bbox.y)
                .then(band[upper].bbox.x.total_cmp(&band[lower].bbox.x))
        });
        reading.extend(members);
    }
    let mut taken: Vec<TextSpan> = band.iter_mut().map(std::mem::take).collect();
    for (slot, index) in band.iter_mut().zip(reading) {
        *slot = std::mem::take(&mut taken[index]);
    }
}

/// Whether the ink spans among `members` sit on two or more baselines: the touching runs of
/// one word share a column but stack nothing.
fn stacks_two_rows(band: &[TextSpan], members: &[usize]) -> bool {
    let mut ink = members
        .iter()
        .map(|&index| &band[index])
        .filter(|span| span_has_ink(span));
    let Some(first) = ink.next() else {
        return false;
    };
    ink.any(|span| (span.bbox.y - first.bbox.y).abs() > SAME_ROW_FRACTION * glyph_height(first).min(glyph_height(span)))
}

/// Give consecutive ink runs of one row that touch, within [`TOUCHING_RUN_GAP_FRACTION`] of
/// their glyph height, the extent of the word they spell together.
fn join_touching_runs(band: &[TextSpan], extents: &mut [(f32, f32)]) {
    let mut word_start = 0;
    for index in 1..=band.len() {
        let touches = index < band.len() && {
            let (left, right) = (&band[index - 1], &band[index]);
            let height = glyph_height(left).min(glyph_height(right));
            span_has_ink(left)
                && span_has_ink(right)
                && (left.bbox.y - right.bbox.y).abs() <= SAME_ROW_FRACTION * height
                && (extents[index].0 - extents[index - 1].1).abs() <= TOUCHING_RUN_GAP_FRACTION * height
        };
        if touches {
            continue;
        }
        let word = &mut extents[word_start..index];
        let left = word.iter().map(|extent| extent.0).fold(f32::INFINITY, f32::min);
        let right = word.iter().map(|extent| extent.1).fold(f32::NEG_INFINITY, f32::max);
        word.fill((left, right));
        word_start = index;
    }
}

#[cfg(test)]
mod tests {
    use xberg_native_pdf::geometry::Rect;

    use super::*;
    use crate::pdf::native::hierarchy::test_spans::{rows, texts};

    const GLYPH_HEIGHT: f32 = 4.3;
    const BAND_STEP: f32 = 2.8;
    const BAND_TOP: f32 = 704.5;

    fn span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
        super::super::test_spans::span(text, x, y, width, GLYPH_HEIGHT)
    }

    /// The pb_sample_page_16 header band: two-line, three-line and one-line cells, each centred
    /// on the band, above a data row. Every band row holds at least two cells' lines.
    fn header_band_page() -> Vec<TextSpan> {
        let row = |line: usize| BAND_TOP - line as f32 * BAND_STEP;
        vec![
            span("Rating Exhibit", 200.0, BAND_TOP + 20.0, 60.0),
            span("UW Tier", 25.4, row(1), 14.4),
            span("Group", 27.1, row(3), 11.2),
            span("Minimum", 71.5, row(0), 17.2),
            span("Vehicle", 73.8, row(2), 12.7),
            span("Miles", 75.4, row(4), 9.4),
            span("Maximum", 94.9, row(0), 17.9),
            span("Vehicle", 97.6, row(2), 12.7),
            span("Miles", 99.1, row(4), 9.5),
            span("BI", 125.9, row(2), 3.5),
            span("Comp Auto", 150.5, row(1), 19.8),
            span("Loan /Lease", 149.9, row(3), 20.8),
            span("002", 29.5, row(4) - 7.5, 6.5),
            span("1000", 76.0, row(4) - 7.5, 8.6),
            span("1.000", 122.4, row(4) - 7.5, 10.8),
            span("1.000", 155.0, row(4) - 7.5, 10.8),
        ]
    }

    #[test]
    fn a_stacked_header_band_is_read_cell_by_cell() {
        let mut spans = rows(header_band_page());

        read_stacked_header_bands(&mut spans);

        assert_eq!(
            texts(&spans),
            [
                "Rating Exhibit",
                "UW Tier",
                "Group",
                "Minimum",
                "Vehicle",
                "Miles",
                "Maximum",
                "Vehicle",
                "Miles",
                "BI",
                "Comp Auto",
                "Loan /Lease",
                "002",
                "1000",
                "1.000",
                "1.000",
            ]
        );
    }

    /// NIST FIPS 197 page 38: the `After` / `ROTWORD()` cell spells its small-caps label as the
    /// touching runs `RO`, ` TWO R D` and `()`, and `After` starts right of `RO`. Each run read
    /// as its own column split the word around `After`.
    #[test]
    fn touching_runs_of_one_label_stay_one_word_in_a_band() {
        let row = |line: usize| BAND_TOP - line as f32 * BAND_STEP;
        let mut spans = rows(vec![
            span("i", 10.0, row(0), 2.0),
            span("After", 40.4, row(0), 12.0),
            span("After", 70.0, row(0), 12.0),
            span("temp", 20.0, row(1), 8.0),
            span("Rcon", 58.0, row(1), 5.0),
            span("(dec)", 5.0, row(2), 10.0),
            span("RO", 35.6, row(2), 4.6),
            span(" TWO R D", 40.2, row(2), 12.0),
            span("()", 52.4, row(2), 4.8),
            span("SU", 65.4, row(2), 4.6),
            span(" BWO R D", 70.0, row(2), 12.0),
            span("()", 82.2, row(2), 4.8),
        ]);

        read_stacked_header_bands(&mut spans);

        assert_eq!(
            texts(&spans),
            [
                "i", "(dec)", "temp", "After", "RO", " TWO R D", "()", "Rcon", "After", "SU", " BWO R D", "()",
            ]
        );
    }

    /// Touching runs on one row share a column but stack nothing, so a band whose only two-span
    /// columns are such runs keeps its order.
    #[test]
    fn joined_runs_on_one_row_do_not_make_a_stacked_column() {
        let row = |line: usize| BAND_TOP - line as f32 * BAND_STEP;
        let mut spans = rows(vec![
            span("A", 20.0, row(0), 4.0),
            span("B", 24.1, row(0), 4.0),
            span("C", 60.0, row(0), 4.0),
            span("D", 64.1, row(0), 4.0),
            span("E", 35.0, row(1), 4.0),
            span("F", 75.0, row(1), 4.0),
            span("G", 10.0, row(2), 4.0),
            span("H", 50.0, row(2), 4.0),
        ]);
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn lines_a_full_line_apart_keep_their_order() {
        let mut spans = Vec::new();
        for line in 0..4 {
            let y = BAND_TOP - line as f32 * GLYPH_HEIGHT * 1.2;
            spans.push(span(&format!("label {line}"), 20.0, y, 30.0));
            spans.push(span(&format!("value {line}"), 80.0, y, 30.0));
        }
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn raised_and_lowered_marks_around_a_line_keep_their_order() {
        let mut spans = rows(vec![
            span("x", 20.0, BAND_TOP, 4.0),
            span("+ y", 40.0, BAND_TOP, 8.0),
            TextSpan {
                bbox: Rect::new(24.0, BAND_TOP + 1.5, 2.0, GLYPH_HEIGHT * 0.6),
                ..span("2", 0.0, 0.0, 0.0)
            },
            TextSpan {
                bbox: Rect::new(48.0, BAND_TOP + 1.5, 2.0, GLYPH_HEIGHT * 0.6),
                ..span("2", 0.0, 0.0, 0.0)
            },
            TextSpan {
                bbox: Rect::new(24.0, BAND_TOP - 1.5, 2.0, GLYPH_HEIGHT * 0.6),
                ..span("i", 0.0, 0.0, 0.0)
            },
            TextSpan {
                bbox: Rect::new(48.0, BAND_TOP - 1.5, 2.0, GLYPH_HEIGHT * 0.6),
                ..span("j", 0.0, 0.0, 0.0)
            },
        ]);
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn a_band_without_stacked_cells_keeps_its_order() {
        let row = |line: usize| BAND_TOP - line as f32 * BAND_STEP;
        let mut spans = rows(vec![
            span("one", 20.0, row(0), 10.0),
            span("two", 40.0, row(0), 10.0),
            span("three", 60.0, row(1), 10.0),
            span("four", 80.0, row(1), 10.0),
            span("five", 100.0, row(2), 10.0),
            span("six", 120.0, row(2), 10.0),
        ]);
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    /// pb_fqr-retail-blackrock page 8: two holdings tables side by side whose rows sit at offset
    /// baselines, so in row order the rows alternate between the tables less than a line apart
    /// and never overlap. Each table's rows are a line apart; read as a band, every few rows
    /// came out names first, then shares, then values.
    #[test]
    fn offset_rows_of_side_by_side_tables_keep_their_order() {
        let line = GLYPH_HEIGHT * 1.1;
        let mut page = Vec::new();
        for row in 0..4 {
            let left_y = BAND_TOP - row as f32 * line;
            let right_y = left_y - line / 2.0;
            page.extend([
                span(&format!("Left name {row}"), 18.0, left_y, 100.0),
                span(&format!("{row}1,000"), 200.0, left_y, 20.0),
                span(&format!("{row}2,000"), 250.0, left_y, 30.0),
                span(&format!("Right name {row}"), 309.0, right_y, 100.0),
                span(&format!("{row}3,000"), 490.0, right_y, 20.0),
                span(&format!("{row}4,000"), 545.0, right_y, 30.0),
            ]);
        }
        let mut spans = rows(page);
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }

    /// Tightly set rows of one two-column grid: each row's spans overlap the next row's, so
    /// they are lines of shared columns, not a band of interleaved cell labels.
    #[test]
    fn close_rows_sharing_columns_keep_their_order() {
        let row = |line: usize| BAND_TOP - line as f32 * BAND_STEP;
        let mut spans = rows(
            (0..4)
                .flat_map(|line| {
                    [
                        span(&format!("label {line}"), 20.0, row(line), 30.0),
                        span(&format!("value {line}"), 80.0, row(line), 30.0),
                    ]
                })
                .collect(),
        );
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        read_stacked_header_bands(&mut spans);

        assert_eq!(texts(&spans), before);
    }
}
