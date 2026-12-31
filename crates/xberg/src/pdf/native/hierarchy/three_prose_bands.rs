//! Keep short three-track prose bands together on pages admitted by the flanked-middle probe.

use xberg_native_pdf::layout::TextSpan;

use super::{MIN_COLUMN_GUTTER_PTS, group_spans_into_lines, is_horizontal_ltr, is_usable_span, prose_line};

/// Baselines this far apart, in the larger print size, separate the detached band from its neighbors.
const BAND_GAP_EM: f32 = 1.5;

struct Band {
    low_y: f32,
    high_y: f32,
    gutters: [f32; 2],
    row_low: [f32; 3],
}

impl Band {
    fn column(&self, x: f32) -> usize {
        self.gutters.partition_point(|gutter| *gutter < x)
    }

    fn row(&self, y: f32) -> usize {
        self.row_low.partition_point(|low| *low > y)
    }
}

/// A page-level cut can carry a short last track below the next table. Reattach only lines
/// inside a detached band whose two openings have three aligned prose tracks and whose last
/// row has fewer tracks. Every other span retains its relative order from the original cut.
pub(super) fn read_detached_prose_bands(spans: &mut Vec<TextSpan>) {
    let inked: Vec<_> = spans.iter().filter(|span| is_usable_span(span)).collect();
    let rows = group_spans_into_lines(&inked);
    let mut bands = Vec::new();
    let mut start = 0;
    for (index, pair) in rows.windows(2).enumerate() {
        let font_size = pair
            .iter()
            .flat_map(|row| row.iter())
            .map(|span| span.font_size)
            .fold(0.0, f32::max);
        if pair[0][0].reading_order_y() - pair[1][0].reading_order_y() > BAND_GAP_EM * font_size {
            let end = index + 1;
            if start > 0
                && let Some(band) = prose_band(&rows[start..end])
            {
                bands.push(band);
            }
            start = end;
        }
    }
    if bands.is_empty() {
        return;
    }

    let mut members = vec![Vec::new(); bands.len()];
    let mut output = Vec::with_capacity(spans.len());
    for span in std::mem::take(spans) {
        let y = span.reading_order_y();
        let band_index = bands.partition_point(|band| band.low_y > y);
        if y <= bands.get(band_index).map_or(f32::NEG_INFINITY, |band| band.high_y) && is_usable_span(&span) {
            let band_members = &mut members[band_index];
            if band_members.is_empty() {
                output.push(Err(band_index));
            }
            band_members.push(span);
        } else {
            output.push(Ok(span));
        }
    }
    for (band, spans) in bands.iter().zip(&mut members) {
        spans.sort_by(|left, right| {
            band.column(left.bbox.x)
                .cmp(&band.column(right.bbox.x))
                .then_with(|| band.row(left.reading_order_y()).cmp(&band.row(right.reading_order_y())))
                .then_with(|| left.bbox.x.total_cmp(&right.bbox.x))
        });
    }
    for item in output {
        match item {
            Ok(span) => spans.push(span),
            Err(index) => spans.append(&mut members[index]),
        }
    }
}

fn prose_band(rows: &[Vec<&TextSpan>]) -> Option<Band> {
    let [opening, continuation, last] = rows else {
        return None;
    };
    if rows.iter().flatten().any(|span| !is_horizontal_ltr(span)) {
        return None;
    }
    let gaps: Vec<_> = opening
        .windows(2)
        .enumerate()
        .filter_map(|(index, pair)| {
            (pair[1].bbox.left() - pair[0].bbox.right() >= MIN_COLUMN_GUTTER_PTS).then_some(index + 1)
        })
        .collect();
    let [middle, right] = gaps[..] else {
        return None;
    };
    let starts = [opening[0], opening[middle], opening[right]];
    for part in [&opening[..middle], &opening[middle..right], &opening[right..]] {
        if prose_line(part).is_none() {
            return None;
        }
    }
    let low = |row: &[&TextSpan]| {
        row.iter()
            .map(|span| span.reading_order_y())
            .fold(f32::INFINITY, f32::min)
    };
    let band = Band {
        low_y: low(last),
        high_y: opening
            .iter()
            .map(|span| span.reading_order_y())
            .fold(f32::NEG_INFINITY, f32::max),
        gutters: [middle, right].map(|i| opening[i].bbox.left() - MIN_COLUMN_GUTTER_PTS * 0.5),
        row_low: [low(opening), low(continuation), low(last)],
    };
    let filled = |row: &[&TextSpan]| {
        let mut occupied = [false; 3];
        let mut alphabetic = [false; 3];
        for span in row {
            let column = band.column(span.bbox.left());
            if band.column(span.bbox.right()) != column {
                return None;
            }
            if !occupied[column] && (span.bbox.left() - starts[column].bbox.left()).abs() > starts[column].font_size {
                return None;
            }
            occupied[column] = true;
            alphabetic[column] |= span.text.chars().any(char::is_alphabetic);
        }
        (occupied == alphabetic).then_some(occupied)
    };
    (filled(continuation)? == [true; 3] && filled(last)? != [true; 3]).then_some(band)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::native::hierarchy::test_spans::{span, texts};

    fn severed_right_track() -> Vec<TextSpan> {
        vec![
            span("Previous table row", 45.0, 360.0, 475.0, 9.0),
            span("A short statement opens", 54.0, 330.0, 135.0, 9.0),
            span("and extends down", 45.0, 320.0, 155.0, 9.0),
            span("the first column", 45.0, 310.0, 165.0, 9.0),
            span("with the middle track", 222.0, 330.0, 155.0, 9.0),
            span("continuing its own lines", 222.0, 320.0, 155.0, 9.0),
            span("before the last track", 222.0, 310.0, 155.0, 9.0),
            span("Next table row", 45.0, 290.0, 475.0, 9.0),
            span("before the next", 399.0, 330.0, 155.0, 9.0),
            span("section.", 399.0, 319.6, 33.0, 9.0),
            span("Another table row", 45.0, 280.0, 475.0, 9.0),
        ]
    }

    #[test]
    fn detached_three_prose_columns_keep_short_tail_above_the_next_table() {
        let mut spans = severed_right_track();
        read_detached_prose_bands(&mut spans);
        assert_eq!(
            texts(&spans),
            [
                "Previous table row",
                "A short statement opens",
                "and extends down",
                "the first column",
                "with the middle track",
                "continuing its own lines",
                "before the last track",
                "before the next",
                "section.",
                "Next table row",
                "Another table row",
            ]
        );
    }

    #[test]
    fn numeric_or_continuous_rows_do_not_prove_a_detached_three_prose_band() {
        for numeric in [true, false] {
            let mut spans = severed_right_track();
            if numeric {
                spans[9].text = "$121.60".into();
            } else {
                spans[7].bbox.y = 303.0;
            }
            let original = spans.clone();
            read_detached_prose_bands(&mut spans);
            assert_eq!(texts(&spans), texts(&original));
        }
    }
}
