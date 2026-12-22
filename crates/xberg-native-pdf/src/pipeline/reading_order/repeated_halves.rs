//! Two copies of one table side by side, written copy after copy.
//!
//! A page set as two copies of one table (the IRS earned income credit tables) has no prose column
//! at all: its header cells are short fragments, and whether they pass for columns in
//! `stream_columns` depends on which of them a producer tagged as pagination. It is read through
//! another proof: the header text recurs in the right copy at one fixed offset, and the producer
//! wrote one copy in full before the other.

use std::collections::{HashMap, HashSet};

use super::stream_columns::{
    LINE_Y_TOLERANCE, MIN_RUN_LINES, MIN_STREAM_COLUMNS, is_flow_geometry, read_stream_lines_left_to_right, type_size,
};
use crate::extractors::text::{ArtifactType, PaginationSubtype};
use crate::layout::TextSpan;

/// Fewest distinct header texts that must recur at one offset for a page to be two copies of one table.
const MIN_REPEATED_TEXTS: usize = 6;
/// Fewest letters in a text that may count as repeated header text: a math page repeats single
/// symbols (`x`, `a`) at a fixed offset between its formulas.
const MIN_REPEATED_TEXT_LETTERS: usize = 3;
/// Offset between the two copies, as a fraction of the content width: below the lower bound the
/// copies overlap, above the upper bound the right copy would not fit beside the left.
const MIN_COPY_OFFSET_FRACTION: f32 = 0.25;
const MAX_COPY_OFFSET_FRACTION: f32 = 0.75;
/// Most same-text span pairs compared when looking for the copies' offset; a page with more is
/// repeating text in too many places to be two copies of a header.
const MAX_REPEAT_CANDIDATES: usize = 4096;
/// Most times one text may recur and still be compared pair by pair; a header cell is not set
/// that often, and the comparison is quadratic in the repeats.
const MAX_REPEATS_PER_TEXT: usize = 64;

/// Reorder `spans` into content-stream order when the page is two copies of one table side by
/// side that the producer wrote one copy after the other, returning whether it did.
///
/// The evidence is the page's own: header texts that recur at one fixed horizontal offset, on the
/// same baselines, with every span of the left copy's texts standing left of every span of the
/// right copy's and written before it. The offset must place the copies beside each other across
/// a share of the content width, and in stream order the spans between the first left text and
/// the last right text change side exactly once, so a stream that alternates between the halves
/// row by row is left to the geometric order. Untyped pagination tags (`Pagination(Other)`) and
/// layout tags are ignored: a producer tags some header cells and not others, and the decision must
/// not depend on which. Layout decoration, typed pagination and other artifacts take no part.
pub(super) fn order_by_repeated_halves(spans: &mut [TextSpan]) -> bool {
    let inked: Vec<&TextSpan> = spans.iter().filter(|span| is_inked_span(span)).collect();
    let distinct: HashSet<usize> = inked.iter().map(|span| span.sequence).collect();
    if distinct.len() < MIN_STREAM_COLUMNS * MIN_RUN_LINES {
        return false;
    }
    if repeated_halves_gutter(&inked).is_none() {
        return false;
    }
    spans.sort_by_key(|span| span.sequence);
    read_stream_lines_left_to_right(spans, is_inked_span);
    true
}

/// The x between the two copies of a page set as one table twice, or `None`.
fn repeated_halves_gutter(inked: &[&TextSpan]) -> Option<f32> {
    let content_left = inked.iter().map(|span| span.bbox.x).fold(f32::INFINITY, f32::min);
    let content_right = inked
        .iter()
        .map(|span| span.bbox.x + span.bbox.width)
        .fold(f32::NEG_INFINITY, f32::max);
    let content_width = content_right - content_left;
    let mut sizes: Vec<f32> = inked.iter().map(|span| type_size(span)).collect();
    sizes.sort_by(f32::total_cmp);
    let tolerance = LINE_Y_TOLERANCE * *sizes.get(sizes.len() / 2)?;
    let mut by_text: HashMap<&str, Vec<&TextSpan>> = HashMap::new();
    for span in inked
        .iter()
        .copied()
        .filter(|span| span.text.chars().filter(|c| c.is_alphabetic()).count() >= MIN_REPEATED_TEXT_LETTERS)
    {
        by_text.entry(span.text.trim()).or_default().push(span);
    }
    let mut candidates: Vec<(f32, &TextSpan, &TextSpan)> = Vec::new();
    for texts in by_text.values().filter(|texts| texts.len() <= MAX_REPEATS_PER_TEXT) {
        for (index, &left) in texts.iter().enumerate() {
            for &right in &texts[index + 1..] {
                let (left, right) = if left.bbox.x <= right.bbox.x {
                    (left, right)
                } else {
                    (right, left)
                };
                if (left.bbox.y - right.bbox.y).abs() <= tolerance {
                    candidates.push((right.bbox.x - left.bbox.x, left, right));
                }
            }
        }
        if candidates.len() > MAX_REPEAT_CANDIDATES {
            return None;
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (start, end) = (0..candidates.len())
        .map(|start| {
            let end = candidates.partition_point(|candidate| candidate.0 <= candidates[start].0 + tolerance);
            (start, end)
        })
        .max_by_key(|&(start, end)| end - start)?;
    let offset = candidates[(start + end) / 2].0;
    if offset < MIN_COPY_OFFSET_FRACTION * content_width || offset > MAX_COPY_OFFSET_FRACTION * content_width {
        return None;
    }
    let pairs: Vec<&(f32, &TextSpan, &TextSpan)> = candidates[start..end].iter().collect();
    let lefts: HashSet<*const TextSpan> = pairs.iter().map(|pair| std::ptr::from_ref(pair.1)).collect();
    let rights: HashSet<*const TextSpan> = pairs.iter().map(|pair| std::ptr::from_ref(pair.2)).collect();
    let distinct_texts: HashSet<&str> = pairs.iter().map(|pair| pair.1.text.trim()).collect();
    if distinct_texts.len() < MIN_REPEATED_TEXTS || !lefts.is_disjoint(&rights) {
        return None;
    }
    let left_edge = pairs
        .iter()
        .map(|pair| pair.1.bbox.x + pair.1.bbox.width)
        .fold(f32::NEG_INFINITY, f32::max);
    let right_edge = pairs.iter().map(|pair| pair.2.bbox.x).fold(f32::INFINITY, f32::min);
    let (last_left, first_right) = (
        pairs.iter().map(|pair| pair.1.sequence).max()?,
        pairs.iter().map(|pair| pair.2.sequence).min()?,
    );
    if left_edge > right_edge || last_left >= first_right {
        return None;
    }
    let gutter = (left_edge + right_edge) * 0.5;
    let first_left = pairs.iter().map(|pair| pair.1.sequence).min()?;
    let last_right = pairs.iter().map(|pair| pair.2.sequence).max()?;
    (side_changes(inked, first_left..=last_right, gutter) == 1).then_some(gutter)
}

/// How often the side of the gutter changes in stream order among the spans written within
/// `window` that lie wholly on one side of it.
fn side_changes(inked: &[&TextSpan], window: std::ops::RangeInclusive<usize>, gutter: f32) -> usize {
    let mut sides: Vec<(usize, bool)> = inked
        .iter()
        .filter(|span| window.contains(&span.sequence))
        .filter(|span| span.bbox.x + span.bbox.width <= gutter || span.bbox.x >= gutter)
        .map(|span| (span.sequence, span.bbox.x >= gutter))
        .collect();
    sides.sort_by_key(|&(sequence, _)| sequence);
    sides.windows(2).filter(|pair| pair[0].1 != pair[1].1).count()
}

/// A span the page's text analysis may read: upright, finite and untagged, or tagged as untyped
/// pagination or layout. Neither tag names a region, so the position of the span types it later. ~keep
fn is_inked_span(span: &TextSpan) -> bool {
    let typed_by_place = matches!(
        span.artifact_type,
        Some(ArtifactType::Pagination(PaginationSubtype::Other) | ArtifactType::Layout)
    );
    (span.artifact_type.is_none() || typed_by_place) && !span.is_layout_decoration() && is_flow_geometry(span)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;
    use crate::pipeline::reading_order::order_by_stream_columns;

    fn span(text: &str, x: f32, y: f32, width: f32, size: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, y, width, size),
            font_size: size,
            ..TextSpan::default()
        }
    }

    /// Number `spans` in the order given, the order a producer wrote them.
    fn written(spans: Vec<TextSpan>) -> Vec<TextSpan> {
        spans
            .into_iter()
            .enumerate()
            .map(|(sequence, span)| TextSpan { sequence, ..span })
            .collect()
    }

    /// Top to bottom, then left to right: the order the extractor hands over.
    fn rows(mut spans: Vec<TextSpan>) -> Vec<TextSpan> {
        spans.sort_by(|left, right| {
            right
                .bbox
                .y
                .total_cmp(&left.bbox.y)
                .then(left.bbox.x.total_cmp(&right.bbox.x))
        });
        spans
    }

    fn texts(spans: &[TextSpan]) -> Vec<&str> {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    const COPY_OFFSET: f32 = 250.0;
    const HEADER_TEXTS: [&str; 7] = [
        "Eligible households",
        "Taxable income",
        "Unmarried filers",
        "with one child",
        "Joint filers",
        "in the home",
        "Credit in dollars",
    ];

    fn untyped_pagination() -> Option<ArtifactType> {
        Some(ArtifactType::Pagination(PaginationSubtype::Other))
    }

    /// One copy of a table at `left`: the header texts stacked down it, then three rows of figures,
    /// each written column by column as a producer that draws one cell stack at a time does.
    fn table_copy(left: f32, figure: u32, artifact_type: Option<ArtifactType>) -> Vec<TextSpan> {
        let mut copy: Vec<TextSpan> = HEADER_TEXTS
            .iter()
            .enumerate()
            .map(|(line, text)| TextSpan {
                artifact_type: artifact_type.clone(),
                ..span(
                    text,
                    left + 20.0 * (line % 2) as f32,
                    560.0 - 10.0 * line as f32,
                    70.0,
                    8.0,
                )
            })
            .collect();
        copy.extend((0..3).map(|row| span(&format!("{}", figure + row), left, 470.0 - 10.0 * row as f32, 30.0, 8.0)));
        copy
    }

    fn two_copies(artifact_type: Option<ArtifactType>) -> Vec<TextSpan> {
        let mut spans = table_copy(30.0, 1000, artifact_type.clone());
        spans.extend(table_copy(30.0 + COPY_OFFSET, 8000, artifact_type));
        spans
    }

    #[test]
    fn two_copies_written_in_turn_read_in_stream_order_with_or_without_pagination_tags() {
        for artifact_type in [None, untyped_pagination(), Some(ArtifactType::Layout)] {
            let reading_order = two_copies(artifact_type.clone());
            let expected: Vec<String> = reading_order.iter().map(|span| span.text.clone()).collect();
            let mut spans = rows(written(reading_order));
            assert_ne!(texts(&spans), expected, "the fixture must arrive row-interleaved");

            assert!(order_by_stream_columns(&mut spans), "tag {artifact_type:?}");

            assert_eq!(texts(&spans), expected, "tag {artifact_type:?}");
        }
    }

    #[test]
    fn layout_decoration_does_not_move_the_edges_of_the_content() {
        let mut reading_order = two_copies(None);
        let expected: Vec<String> = reading_order.iter().map(|span| span.text.clone()).collect();
        // A leader far outside the table would widen the content until the copies no longer fit it. ~keep
        reading_order.push(TextSpan {
            artifact_type: Some(ArtifactType::Layout),
            ..span("..........", 1200.0, 300.0, 60.0, 8.0)
        });
        let mut spans = rows(written(reading_order));

        assert!(order_by_stream_columns(&mut spans));

        let read: Vec<&str> = texts(&spans).into_iter().filter(|text| *text != "..........").collect();
        assert_eq!(read, expected);
    }

    #[test]
    fn two_copies_written_row_by_row_keep_geometric_order() {
        let mut spans = rows(written(rows(two_copies(None))));
        let before: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

        assert!(!order_by_stream_columns(&mut spans));

        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn typed_pagination_takes_no_part_in_the_copies() {
        let typed = Some(ArtifactType::Pagination(PaginationSubtype::Header));
        let mut spans = rows(written(two_copies(typed)));

        assert!(!order_by_stream_columns(&mut spans));
    }

    #[test]
    fn a_header_repeated_fewer_than_six_times_is_not_two_copies() {
        let mut reading_order = table_copy(30.0, 1000, None);
        reading_order.extend(table_copy(30.0 + COPY_OFFSET, 8000, None));
        reading_order.retain(|span| {
            let header = HEADER_TEXTS.contains(&span.text.as_str());
            !header || HEADER_TEXTS[..MIN_REPEATED_TEXTS - 1].contains(&span.text.as_str())
        });
        let mut spans = rows(written(reading_order));

        assert!(!order_by_stream_columns(&mut spans));
    }

    #[test]
    fn single_symbols_repeated_at_one_offset_are_not_copies() {
        let symbols = ["x", "y", "a", "b", "dx", "dy", "f"];
        let mut reading_order = Vec::new();
        for left in [30.0, 30.0 + COPY_OFFSET] {
            reading_order.extend(symbols.iter().enumerate().map(|(line, text)| {
                span(
                    text,
                    left + 5.0 * (line % 2) as f32,
                    560.0 - 10.0 * line as f32,
                    8.0,
                    8.0,
                )
            }));
            reading_order
                .extend((0..3).map(|row| span(&format!("{}", 90 + row), left, 470.0 - 10.0 * row as f32, 20.0, 8.0)));
        }
        let mut spans = rows(written(reading_order));

        assert!(!order_by_stream_columns(&mut spans));
    }

    #[test]
    fn copies_that_overlap_are_not_two_halves() {
        let mut reading_order = table_copy(30.0, 1000, None);
        reading_order.extend(table_copy(30.0 + 60.0, 8000, None));
        let mut spans = rows(written(reading_order));

        assert!(!order_by_stream_columns(&mut spans));
    }
}
