//! Keep the lines that are set across the whole text width in one piece when a page is cut into columns.

use xberg_native_pdf::layout::TextSpan;

use super::{COLUMN_BRIDGE_FRACTION, MIN_COLUMN_GUTTER_PTS, MIN_PROSE_LINES_PER_SIDE, ProseLine, content_bounds};
use super::{group_spans_into_lines, is_unrotated, is_usable_span};

/// Space between two pieces of one line, in the line's print size. A wider opening can be a column gutter.
const MAX_LINE_PIECE_GAP_EM: f32 = 0.5;
/// How far the baselines of two pieces set at the line's size may differ.
const MAX_BASELINE_DRIFT_EM: f32 = 0.15;
/// How far a raised or lowered mark may stand off the baseline of its line.
const MAX_MARK_SHIFT_EM: f32 = 0.55;
/// A mark is set smaller than this share of the line's size.
const MAX_MARK_SIZE_RATIO: f32 = 0.8;
/// Space between a mark and the text it is set at.
const MAX_MARK_GAP_EM: f32 = 0.15;
/// An accent stands over a letter that is drawn on its own, not over a longer piece of text.
const MAX_ACCENTED_LETTERS: usize = 2;
/// How far apart the left edges of one column's lines may stand, in points.
const COLUMN_EDGE_TOLERANCE_PTS: f32 = 0.5;
/// How far a cell's second line may start from the place where its first line starts, in points.
const CELL_START_TOLERANCE_PTS: f32 = 1.0;
/// Space between two cells, in the print size. A justified heading can hold word spaces as wide as a narrow gutter.
const MIN_CELL_GAP_EM: f32 = 1.5;
/// How far the second line of a cell stands below its first line, in the print size.
const MAX_CELL_LINE_STEP_EM: f32 = 2.0;
/// Names of variables and functions in formulas are mostly shorter than this.
const MIN_WORD_LETTERS: usize = 4;

/// Drop the prose lines that start with a piece of a full-width line.
///
/// Inline formulas cut a line into many short spans, so a single-column page shows prose on both sides
/// of its midpoint. The spans that cross the midpoint are then a small share of all spans, because each
/// formula adds a dozen. A line that runs unbroken over more than `COLUMN_BRIDGE_FRACTION` of the text
/// width is wider than a column, so no part of it shows that a column stands there (#5818). ~keep
pub(super) fn drop_support(
    lines: &[Vec<usize>],
    spans: &[&TextSpan],
    left: &mut Vec<ProseLine>,
    right: &mut Vec<ProseLine>,
) {
    let stands_alone = |prose: &ProseLine| {
        !lines
            .iter()
            .flatten()
            .any(|&piece| spans[piece].reading_order_y() == prose.y && spans[piece].bbox.x == prose.left)
    };
    left.retain(stands_alone);
    right.retain(stands_alone);
}

/// Put each mark that the rows part from its letter back: a lowered mark behind the letter it is set at, and an
/// accent behind the letter it stands over.
///
/// Rows are read from the top down, so a tall sign of the next line, such as a root, can come before the
/// denominator of a small fraction. The place of a mark does not show what it belongs to, as small text can stand
/// beside a letter too. Only a mark that the page draws together with its letter is moved. ~keep
pub(super) fn keep_marks_at_their_letter(spans: &mut Vec<TextSpan>) {
    let mut drawn: Vec<usize> = (0..spans.len())
        .filter(|&index| is_usable_span(&spans[index]) && is_unrotated(&spans[index]) && spans[index].wmode == 0)
        .collect();
    drawn.sort_by_key(|&index| spans[index].sequence);

    let mut marks: Vec<Vec<usize>> = vec![Vec::new(); spans.len()];
    let mut moved = vec![false; spans.len()];
    for (place, &accent) in drawn.iter().enumerate() {
        // An accent is drawn right before or right after its letter. Between two letters that it both overlaps,
        // nothing shows which one it belongs to. ~keep
        let before = place.checked_sub(1).map(|place| drawn[place]);
        let after = drawn.get(place + 1).copied();
        let mut letters = before
            .into_iter()
            .chain(after)
            .filter(|&letter| stands_over(&spans[accent], &spans[letter]));
        if let (Some(letter), None) = (letters.next(), letters.next())
            && accent < letter
        {
            marks[letter].push(accent);
            moved[accent] = true;
        }
    }
    let mut letter: Option<(usize, f32)> = None;
    for &index in drawn.iter().filter(|&&index| !moved[index]) {
        let span = &spans[index];
        // A mark is set at its letter or behind the last mark of it. Any other text is the next letter. ~keep
        let set_at = letter.filter(|&(base, end)| {
            let base = &spans[base];
            let gap = (span.bbox.x - end).abs().min((span.bbox.x - base.bbox.right()).abs());
            span.font_size < base.font_size * MAX_MARK_SIZE_RATIO
                && (base.reading_order_y() - span.reading_order_y()).abs() <= base.font_size * MAX_MARK_SHIFT_EM
                && gap <= base.font_size * MAX_MARK_GAP_EM
                && !span.text.trim().contains(char::is_whitespace)
                && !span.text.contains(is_bracket_part)
        });
        let Some((base, _)) = set_at else {
            letter = Some((index, span.bbox.right()));
            continue;
        };
        if span.reading_order_y() < spans[base].reading_order_y() {
            marks[base].push(index);
            letter = Some((base, span.bbox.right()));
        }
    }
    for (base, marks) in marks.iter_mut().enumerate() {
        let lowered: Vec<usize> = marks.iter().copied().filter(|&mark| !moved[mark]).collect();
        let parted = lowered.iter().any(|&mark| {
            mark < base
                || (base + 1..mark).any(|index| !lowered.contains(&index) && !spans[index].text.trim().is_empty())
        });
        if parted {
            for mark in lowered {
                moved[mark] = true;
            }
        } else {
            marks.retain(|&mark| moved[mark]);
        }
    }
    let mut taken: Vec<Option<TextSpan>> = std::mem::take(spans).into_iter().map(Some).collect();
    for (index, _) in moved.iter().enumerate().filter(|(_, moved)| !**moved) {
        // A mark can hold marks of its own, such as the hat of a lowered letter. ~keep
        let mut pending = vec![index];
        while let Some(piece) = pending.pop() {
            spans.extend(taken[piece].take());
            pending.extend(marks[piece].iter().rev());
        }
    }
}

/// A tall bracket is drawn in parts, in any size. Its parts stand beside a sum but are not its limits.
fn is_bracket_part(character: char) -> bool {
    ('\u{239b}'..='\u{23b3}').contains(&character)
}

/// Whether `accent` is a spacing accent set over `letter`, as TeX draws the hat of a letter.
fn stands_over(accent: &TextSpan, letter: &TextSpan) -> bool {
    let mut glyphs = accent.text.trim().chars();
    let is_accent = matches!(
        (glyphs.next(), glyphs.next()),
        (Some(glyph), None) if xberg_native_pdf::text::spacing_accent_combining_mark(glyph).is_some()
    );
    let center = (accent.bbox.x + accent.bbox.right()) * 0.5;
    let rise = accent.reading_order_y() - letter.reading_order_y();
    is_accent
        && rise > 0.0
        && rise <= accent.font_size * MAX_MARK_SHIFT_EM
        && (letter.bbox.x..=letter.bbox.right()).contains(&center)
        && letter.text.trim().chars().count() <= MAX_ACCENTED_LETTERS
}

/// Whether the text outside the full-width lines holds two blocks set side by side.
///
/// Two contact blocks at the foot of a flyer are too short in prose to count as columns, but their rows must
/// not be read across. The blocks share `MIN_PROSE_LINES_PER_SIDE` rows with a clear gutter between them. ~keep
pub(super) fn blocks_stand_side_by_side(lines: &[Vec<usize>], spans: &[&TextSpan]) -> bool {
    let mut in_line = vec![false; spans.len()];
    for &piece in lines.iter().flatten() {
        in_line[piece] = true;
    }
    let rest: Vec<&TextSpan> = spans
        .iter()
        .zip(in_line)
        .filter(|(span, in_line)| !in_line && is_unrotated(span) && span.wmode == 0)
        .map(|(span, _)| *span)
        .collect();
    let rows = group_spans_into_lines(&rest);
    let gaps: Vec<Option<(f32, f32)>> = rows.iter().map(|row| gutter_in_row(row)).collect();
    gaps.windows(MIN_PROSE_LINES_PER_SIDE).any(|rows| {
        rows.iter()
            .try_fold((f32::NEG_INFINITY, f32::INFINITY), |(start, end), gap| {
                gap.map(|(left, right)| (start.max(left), end.min(right)))
            })
            .is_some_and(|(start, end)| end - start >= MIN_COLUMN_GUTTER_PTS)
    })
}

/// Put the second line of a labeled cell before the cell beside it.
///
/// NIST SP 811 page 34 sets `Example:`, a cell of two lines, and `but not:` with its own cell. Read across, the
/// second line of the first cell, which is allowed wording, lands behind `but not:`. ~keep
pub(super) fn keep_wrapped_cells_whole(spans: &mut Vec<TextSpan>) {
    let usable: Vec<usize> = (0..spans.len())
        .filter(|&index| is_usable_span(&spans[index]) && is_unrotated(&spans[index]) && spans[index].wmode == 0)
        .collect();
    let pieces: Vec<&TextSpan> = usable.iter().map(|&index| &spans[index]).collect();
    let place = |piece: &TextSpan| usable.iter().copied().find(|&index| std::ptr::eq(&spans[index], piece));
    let rows = group_spans_into_lines(&pieces);
    // Each entry holds the second line of a cell and the first piece of the cell beside it. ~keep
    let wrapped: Vec<(Vec<usize>, usize)> = rows
        .windows(2)
        .filter_map(|rows| {
            let (left, right) = gutter_in_row(&rows[0])?;
            let is_wide = right - left >= rows[0][0].font_size * MIN_CELL_GAP_EM;
            if !is_wide || !wraps_beside(&rows[0], &rows[1], right) {
                return None;
            }
            let beside = rows[0].iter().filter(|piece| piece.bbox.x >= right);
            let mut next = Vec::new();
            for index in rows[1].iter().filter_map(|piece| place(piece)) {
                next.push(index);
                // The marks of a piece stand right behind it, off the baseline of the row. ~keep
                // Each mark is set at the one before it, so a row of marks can reach far past the letter, but
                // not into the next cell. ~keep
                let mut end = spans[index].bbox.right();
                for mark in index + 1..spans.len() {
                    if spans[mark].bbox.x >= right || !is_mark_of(&spans[mark], &spans[index], end) {
                        break;
                    }
                    end = end.max(spans[mark].bbox.right());
                    next.push(mark);
                }
            }
            next.sort_unstable();
            next.dedup();
            Some((next, beside.filter_map(|piece| place(piece)).min()?))
        })
        .collect();

    let mut before: Vec<Vec<usize>> = vec![Vec::new(); spans.len()];
    let mut moved = vec![false; spans.len()];
    for (next, beside) in wrapped {
        // A row that has moved stays as it is, so that no piece is placed before one that is gone. ~keep
        if moved[beside] {
            continue;
        }
        for index in next.into_iter().filter(|&index| index > beside) {
            before[beside].push(index);
            moved[index] = true;
        }
    }
    let mut taken: Vec<Option<TextSpan>> = std::mem::take(spans).into_iter().map(Some).collect();
    for index in (0..taken.len()).filter(|&index| !moved[index]) {
        for &piece in before[index].iter().chain([&index]) {
            spans.extend(taken[piece].take());
        }
    }
}

/// Whether `mark` is set smaller than `letter`, off its baseline, and near `end`, where the letter and its other
/// marks end.
fn is_mark_of(mark: &TextSpan, letter: &TextSpan, end: f32) -> bool {
    let shift = mark.reading_order_y() - letter.reading_order_y();
    let size = letter.font_size;
    mark.font_size < size * MAX_MARK_SIZE_RATIO
        && shift.abs() <= size * MAX_MARK_SHIFT_EM
        && (letter.bbox.x..=end + size * MAX_LINE_PIECE_GAP_EM).contains(&mark.bbox.x)
}

/// Whether `next` carries on a labeled cell of `row` that ends before `right`, where the next cell of `row` starts.
///
/// The label, such as `Example:`, ends with a colon and stands before the cell. A heading of two lines has the same
/// shape but only a number there. ~keep
fn wraps_beside(row: &[&TextSpan], next: &[&TextSpan], right: f32) -> bool {
    let Some(first) = next.first() else {
        return false;
    };
    let cell = row.iter().position(|span| {
        span.bbox.x < right
            && (span.bbox.x - first.bbox.x).abs() <= CELL_START_TOLERANCE_PTS
            && !span.text.trim().is_empty()
    });
    let label = cell.and_then(|cell| row[..cell].iter().rev().find(|span| !span.text.trim().is_empty()));
    let step = (row[0].reading_order_y() - first.reading_order_y()).abs();
    label.is_some_and(|label| label.text.trim_end().ends_with(':'))
        && step <= first.font_size * MAX_CELL_LINE_STEP_EM
        && has_word(next)
        && next.iter().all(|span| span.bbox.right() < right)
}

/// The widest gap in `row` that has words on both sides, if it is as wide as a column gutter.
fn gutter_in_row(row: &[&TextSpan]) -> Option<(f32, f32)> {
    let mut end = f32::NEG_INFINITY;
    let mut widest: Option<(f32, f32)> = None;
    for (index, span) in row.iter().enumerate() {
        let wider = widest.is_none_or(|(left, right)| span.bbox.x - end > right - left);
        if span.bbox.x - end >= MIN_COLUMN_GUTTER_PTS && wider && has_word(&row[..index]) && has_word(&row[index..]) {
            widest = Some((end, span.bbox.x));
        }
        end = end.max(span.bbox.right());
    }
    widest
}

fn has_word(spans: &[&TextSpan]) -> bool {
    spans.iter().any(|span| {
        span.text
            .split(|character: char| !character.is_alphabetic())
            .any(|word| word.chars().count() >= MIN_WORD_LETTERS)
    })
}

/// The lines of two or more pieces that run unbroken over more than a column's width, as indices into `spans`.
///
/// Each line is searched from a span that crosses the middle of the text. Two columns with a narrow
/// gutter have no such span, so their lines are not taken for one line. A span belongs to one line. ~keep
pub(super) fn full_width_lines(spans: &[&TextSpan]) -> Vec<Vec<usize>> {
    let mut by_y: Vec<usize> = (0..spans.len())
        .filter(|&index| is_usable_span(spans[index]) && is_unrotated(spans[index]) && spans[index].wmode == 0)
        .collect();
    let usable: Vec<&TextSpan> = by_y.iter().map(|&index| spans[index]).collect();
    let Some((left, right)) = content_bounds(&usable) else {
        return Vec::new();
    };
    let (middle, min_width) = ((left + right) * 0.5, (right - left) * COLUMN_BRIDGE_FRACTION);
    by_y.sort_by(|&first, &second| {
        spans[first]
            .reading_order_y()
            .total_cmp(&spans[second].reading_order_y())
    });

    let edges = column_edges(&usable);
    let mut taken = vec![false; spans.len()];
    let mut lines = Vec::new();
    for &seed in &by_y {
        let span = spans[seed];
        let crosses = span.bbox.x < middle && span.bbox.right() > middle;
        // A bracket or a sign can be drawn off the baseline of its line; a word or a number stands on it. ~keep
        if taken[seed] || !crosses || !span.text.chars().any(char::is_alphanumeric) {
            continue;
        }
        let run = unbroken_run(spans, &by_y, &taken, &edges, seed);
        let start = run
            .iter()
            .map(|&piece| spans[piece].bbox.x)
            .fold(f32::INFINITY, f32::min);
        let end = run
            .iter()
            .map(|&piece| spans[piece].bbox.right())
            .fold(f32::NEG_INFINITY, f32::max);
        if run.len() > 1 && end - start > min_width {
            for &piece in &run {
                taken[piece] = true;
            }
            lines.push(run);
        }
    }
    lines
}

/// The left edge of a column that stands inside the text, and the baselines of its first and last line.
struct ColumnEdge {
    x: f32,
    low: f32,
    high: f32,
}

/// The places where a piece of text starts anew in `MIN_PROSE_LINES_PER_SIDE` rows one after the other.
///
/// The middle of the text lies inside the wider of two unequal columns, and their gutter can be as narrow as a word
/// space. The words of a single column start at other places in every line. ~keep
fn column_edges(spans: &[&TextSpan]) -> Vec<ColumnEdge> {
    let rows: Vec<(f32, Vec<f32>)> = group_spans_into_lines(spans)
        .iter()
        .map(|row| {
            let mut end = f32::INFINITY;
            let mut starts = Vec::new();
            for span in row {
                if span.bbox.x > end {
                    starts.push(span.bbox.x);
                }
                end = if end.is_finite() {
                    end.max(span.bbox.right())
                } else {
                    span.bbox.right()
                };
            }
            (row[0].reading_order_y(), starts)
        })
        .collect();
    rows.windows(MIN_PROSE_LINES_PER_SIDE)
        .flat_map(|rows| {
            let baselines = rows.iter().map(|(baseline, _)| *baseline);
            let (low, high) = baselines.fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), baseline| {
                (low.min(baseline), high.max(baseline))
            });
            let repeats = |x: f32| {
                rows.iter().all(|(_, starts)| {
                    starts
                        .iter()
                        .any(|start| (start - x).abs() <= COLUMN_EDGE_TOLERANCE_PTS)
                })
            };
            rows[0]
                .1
                .iter()
                .copied()
                .filter(|&x| repeats(x))
                .map(|x| ColumnEdge { x, low, high })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The unbroken run of pieces on the baseline of `seed` that holds `seed`. `by_y` holds the indices of the
/// page's spans in the order of their baselines. Raised and lowered marks fill the space between the pieces.
fn unbroken_run(spans: &[&TextSpan], by_y: &[usize], taken: &[bool], edges: &[ColumnEdge], seed: usize) -> Vec<usize> {
    let (baseline, size) = (spans[seed].reading_order_y(), spans[seed].font_size);
    let (drift, shift) = (size * MAX_BASELINE_DRIFT_EM, size * MAX_MARK_SHIFT_EM);
    let low = by_y.partition_point(|&index| spans[index].reading_order_y() < baseline - shift);
    let high = by_y.partition_point(|&index| spans[index].reading_order_y() <= baseline + shift);
    let mut pieces: Vec<usize> = by_y[low..high]
        .iter()
        .copied()
        .filter(|&index| {
            let span = spans[index];
            let on_baseline = (span.reading_order_y() - baseline).abs() <= drift;
            let is_mark = span.font_size < size * MAX_MARK_SIZE_RATIO;
            // A tall bracket hangs below the baseline. It fills its place in the line and adds no other span. ~keep
            let is_sign = !span.text.chars().any(char::is_alphanumeric);
            !taken[index] && (on_baseline || is_mark || is_sign)
        })
        .collect();
    pieces.sort_by(|&first, &second| spans[first].bbox.x.total_cmp(&spans[second].bbox.x));

    let max_gap = (size * MAX_LINE_PIECE_GAP_EM).min(MIN_COLUMN_GUTTER_PTS);
    let mut run = Vec::new();
    let mut end = f32::NEG_INFINITY;
    let opens_column = |x: f32| {
        edges.iter().any(|edge| {
            (edge.x - x).abs() <= COLUMN_EDGE_TOLERANCE_PTS
                && (edge.low - drift..=edge.high + drift).contains(&baseline)
        })
    };
    for piece in pieces {
        let at_edge = opens_column(spans[piece].bbox.x);
        if spans[piece].bbox.x - end >= max_gap || at_edge {
            if run.contains(&seed) {
                // A line of the wider column ends here, however wide that column is. ~keep
                if at_edge {
                    run.clear();
                }
                break;
            }
            run.clear();
        }
        end = end.max(spans[piece].bbox.right());
        run.push(piece);
    }
    run
}

#[cfg(test)]
mod tests {
    use xberg_native_pdf::document::ReadingOrder;
    use xberg_native_pdf::layout::TextSpan;

    use super::super::select_reading_order;
    use super::super::test_spans::{span, texts};
    use super::{full_width_lines, keep_marks_at_their_letter, keep_wrapped_cells_whole};

    const SIZE: f32 = 12.0;

    /// A 468pt line of prose around a formula of twelve spans, one of which crosses the page's midpoint.
    /// The formula starts at another place in each of four successive lines.
    fn formula_line(y: f32) -> Vec<TextSpan> {
        let shift = (y / 14.0).round() % 4.0 * 3.0;
        let mut spans = vec![span("Consequently, if the matrices", 72.0, y, 170.0 + shift, SIZE)];
        spans.extend((0..12).map(|index| span("x", 245.0 + shift + index as f32 * 9.0, y, 8.0, SIZE)));
        spans.push(span(
            "are available, then the product",
            356.0 + shift,
            y,
            184.0 - shift,
            SIZE,
        ));
        spans
    }

    fn formula_lines(count: usize) -> Vec<TextSpan> {
        (0..count)
            .flat_map(|index| formula_line(700.0 - index as f32 * 14.0))
            .collect()
    }

    fn column_lines(left_end: f32, right_start: f32) -> Vec<TextSpan> {
        (0..8)
            .flat_map(|index| {
                let y = 600.0 - index as f32 * 14.0;
                [
                    span("The left column line carries prose", 72.0, y, left_end - 72.0, SIZE),
                    span(
                        "The right column line carries prose",
                        right_start,
                        y,
                        540.0 - right_start,
                        SIZE,
                    ),
                ]
            })
            .collect()
    }

    #[test]
    fn full_width_lines_cut_by_formulas_are_not_two_columns() {
        let order = select_reading_order(&formula_lines(8), 612.0, 792.0);
        assert_eq!(order, ReadingOrder::TopToBottom);
    }

    /// `spans` in the order of the rows, each with its place in the order in which the page draws them.
    fn drawn(spans: Vec<(usize, TextSpan)>) -> Vec<TextSpan> {
        spans
            .into_iter()
            .map(|(sequence, span)| TextSpan { sequence, ..span })
            .collect()
    }

    /// The denominator of a small fraction stands below its line, and the root of the next line stands above its own.
    #[test]
    fn a_lowered_mark_comes_before_the_tall_sign_of_the_next_line() {
        let mut spans = drawn(vec![
            (1, span("Determine which of (", 46.0, 303.0, 100.0, SIZE)),
            (3, span("is the greater", 237.0, 303.0, 150.0, SIZE)),
            (5, span("\u{221a}", 92.0, 297.3, 9.0, SIZE)),
            (2, span("2", 147.0, 299.2, 4.0, 8.0)),
            (4, span("and observe that", 9.0, 288.3, 80.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(
            texts(&spans),
            [
                "Determine which of (",
                "2",
                "is the greater",
                "\u{221a}",
                "and observe that"
            ]
        );
    }

    #[test]
    fn an_index_of_several_marks_follows_its_letter() {
        let mut spans = drawn(vec![
            (1, span("v", 327.0, 373.1, 5.3, SIZE)),
            (6, span("\u{2212} n", 351.0, 375.1, 12.0, SIZE)),
            (2, span("i", 332.4, 370.8, 2.2, 8.0)),
            (4, span("...i", 337.0, 370.8, 8.0, 8.0)),
            (3, span("1", 334.5, 368.8, 2.5, 5.0)),
            (5, span("m", 345.0, 368.8, 3.6, 5.0)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), ["v", "i", "1", "...i", "m", "\u{2212} n"]);
    }

    /// A note in small type beside a word is drawn on its own, after the text. It stays where the rows read it.
    #[test]
    fn small_prose_beside_a_word_stays_in_place() {
        let mut spans = drawn(vec![
            (1, span("The end of a line", 72.0, 700.0, 100.0, SIZE)),
            (2, span("The next line", 72.0, 698.0, 60.0, SIZE)),
            (3, span("note", 173.0, 697.0, 16.0, 8.0)),
            (4, span("beside", 190.0, 697.0, 22.0, 8.0)),
        ]);
        let before = texts(&spans).iter().map(ToString::to_string).collect::<Vec<_>>();
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), before);
    }

    #[test]
    fn a_hat_follows_the_letter_it_stands_over() {
        let mut spans = drawn(vec![
            (1, span("be expressed as", 72.0, 714.0, 100.0, SIZE)),
            (3, span("\u{2c6}", 201.0, 703.0, 5.0, SIZE)),
            (2, span("where", 72.0, 700.0, 30.0, SIZE)),
            (4, span("f", 200.0, 700.0, 6.0, SIZE)),
            (5, span("denotes the value", 210.0, 700.0, 90.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(
            texts(&spans),
            ["be expressed as", "where", "f", "\u{2c6}", "denotes the value"]
        );
    }

    /// The hat overlaps both letters but is drawn next to the second one only.
    #[test]
    fn a_hat_between_two_letters_follows_the_letter_it_is_drawn_with() {
        let mut spans = drawn(vec![
            (4, span("\u{2c6}", 204.0, 703.0, 5.0, SIZE)),
            (1, span("f", 200.0, 700.0, 7.0, SIZE)),
            (3, span("g", 206.0, 700.0, 7.0, SIZE)),
            (2, span("denotes the value", 216.0, 700.0, 90.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), ["f", "g", "\u{2c6}", "denotes the value"]);
    }

    /// The hat overlaps both letters and is drawn between them, so nothing shows where it belongs.
    #[test]
    fn a_hat_drawn_between_the_two_letters_it_overlaps_stays_in_place() {
        let mut spans = drawn(vec![
            (2, span("\u{2c6}", 204.0, 703.0, 5.0, SIZE)),
            (1, span("f", 200.0, 700.0, 7.0, SIZE)),
            (3, span("g", 206.0, 700.0, 7.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), ["\u{2c6}", "f", "g"]);
    }

    /// The upper of two accents stands over the lower one, so it follows the letter with it.
    #[test]
    fn two_stacked_accents_both_follow_their_letter() {
        let mut spans = drawn(vec![
            (1, span("\u{2c6}", 110.0, 706.0, 2.0, SIZE)),
            (2, span("\u{2dc}", 110.0, 703.0, 2.0, SIZE)),
            (3, span("x", 108.0, 700.0, 6.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), ["x", "\u{2dc}", "\u{2c6}"]);
    }

    /// A hat drawn between two other pieces of text is not drawn with the letter it stands over.
    #[test]
    fn a_hat_drawn_apart_from_its_letter_stays_in_place() {
        let mut spans = drawn(vec![
            (3, span("\u{2c6}", 201.0, 703.0, 5.0, SIZE)),
            (1, span("f", 200.0, 700.0, 7.0, SIZE)),
            (2, span("is not", 212.0, 700.0, 30.0, SIZE)),
            (4, span("the value", 246.0, 700.0, 60.0, SIZE)),
        ]);
        keep_marks_at_their_letter(&mut spans);
        assert_eq!(texts(&spans), ["\u{2c6}", "f", "is not", "the value"]);
    }

    /// The middle of the text lies inside the left column, whose lines are in two pieces. The gutter is a word space.
    #[test]
    fn columns_of_unequal_width_with_a_narrow_gutter_stay_columns() {
        let spans: Vec<_> = (0..8)
            .flat_map(|index| {
                let y = 700.0 - index as f32 * 14.0;
                let cut = 232.0 + (index * 5 % 7) as f32 * 4.0;
                [
                    span("The left column line carries", 72.0, y, cut - 75.0, SIZE),
                    span("more of its prose here", cut, y, 362.0 - cut, SIZE),
                    span("The right column line carries prose", 366.0, y, 174.0, SIZE),
                ]
            })
            .collect();
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    /// A formula in larger type reaches over the row of prose above it. The row keeps its place as column text.
    #[test]
    fn a_large_formula_takes_no_row_of_the_columns_above_it() {
        let mut spans: Vec<_> = (0..4)
            .flat_map(|index| {
                let y = 620.0 + index as f32 * 18.0;
                [
                    span("The left column line carries prose", 72.0, y, 220.0, SIZE),
                    span("The right column line carries prose", 320.0, y, 220.0, SIZE),
                ]
            })
            .collect();
        spans.extend((0..12).map(|index| span("x", 72.0 + index as f32 * 39.0, 600.0, 40.0, 24.0)));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    #[test]
    fn a_tall_bracket_adds_no_word_of_the_next_line() {
        let words = [
            span("The text before the sum", 72.0, 700.0, 200.0, SIZE),
            span("crosses the middle of it", 276.0, 700.0, 100.0, SIZE),
            span("(", 378.0, 694.0, 6.0, 24.0),
            span("after the bracket here", 385.0, 700.0, 155.0, SIZE),
            span("The next line of the text", 72.0, 688.0, 200.0, SIZE),
            span("is set below the bracket", 385.0, 688.0, 155.0, SIZE),
        ];
        assert_eq!(full_width_lines(&words.iter().collect::<Vec<_>>()), [vec![0, 1, 2, 3]]);
    }

    /// The pieces right of the middle are as wide as a line, but the piece that crosses the middle is not among them.
    #[test]
    fn a_run_without_the_piece_that_crosses_the_middle_is_no_line() {
        let words = [
            span("seed", 300.0, 700.0, 12.0, SIZE),
            span("The text right of the middle", 330.0, 700.0, 400.0, SIZE),
            span("runs on past the page", 732.0, 700.0, 200.0, SIZE),
            span("The left block", -320.0, 680.0, 90.0, SIZE),
        ];
        assert!(full_width_lines(&words.iter().collect::<Vec<_>>()).is_empty());
    }

    #[test]
    fn short_blocks_side_by_side_below_full_width_lines_stay_columns() {
        let rows = [
            ("Faculty contact", "Press contact"),
            ("Professor Anna Example", "Doctor Bela Sample"),
            ("Chair of the Department", "Deputy Registrar"),
            ("anna@example.org", "bela@example.org"),
        ];
        let mut spans = formula_lines(8);
        for (index, (left, right)) in rows.into_iter().enumerate() {
            let y = 500.0 - index as f32 * 13.0;
            spans.extend([
                span(left, 72.0, y, 160.0, SIZE),
                span(right, 420.0, y + 1.5, 115.0, SIZE),
            ]);
        }
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    /// The first cell runs on below itself, so its second line must not be read behind the second cell.
    #[test]
    fn a_labeled_cell_of_two_lines_is_read_before_the_cell_beside_it() {
        let mut spans = formula_lines(8);
        spans.extend([
            span("Example:", 72.0, 500.0, 40.0, SIZE),
            span("pressure is force divided by area", 126.0, 500.0, 130.0, SIZE),
            span("but not:", 288.0, 500.0, 34.0, SIZE),
            span("pressure is force per unit area", 334.0, 500.0, 120.0, SIZE),
            span("or pressure is force per area", 126.0, 488.0, 110.0, SIZE),
        ]);
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::TopToBottom);
        let formulas = spans.len() - 5;
        keep_wrapped_cells_whole(&mut spans);
        assert_eq!(
            texts(&spans)[formulas..],
            [
                "Example:",
                "pressure is force divided by area",
                "or pressure is force per area",
                "but not:",
                "pressure is force per unit area",
            ]
        );
    }

    /// A numbered heading of two justified lines, as in the algebra book on page 1113.
    #[test]
    fn a_wrapped_heading_with_wide_word_spaces_keeps_its_order() {
        for last_words in [370.0, 400.0] {
            let mut spans = vec![
                span("33.1", 72.0, 500.0, 30.0, 17.0),
                span("Linear Algebra Preliminaries:", 120.0, 500.0, 240.0, 17.0),
                span("Dual Spaces and", last_words, 500.0, 130.0, 17.0),
                span("Pairings", 120.0, 480.0, 70.0, 17.0),
            ];
            let before = spans.clone();
            keep_wrapped_cells_whole(&mut spans);
            assert_eq!(texts(&spans), texts(&before));
        }
    }

    /// A paragraph below a figure starts at the same place as the cell above it.
    #[test]
    fn text_far_below_a_labeled_cell_is_not_its_second_line() {
        let mut spans = vec![
            span("Example:", 72.0, 500.0, 40.0, SIZE),
            span("pressure is force", 126.0, 500.0, 90.0, SIZE),
            span("but not:", 288.0, 500.0, 34.0, SIZE),
            span("pressure per unit", 334.0, 500.0, 90.0, SIZE),
            span("The figure shows", 126.0, 100.0, 90.0, SIZE),
        ];
        let before = spans.clone();
        keep_wrapped_cells_whole(&mut spans);
        assert_eq!(texts(&spans), texts(&before));
    }

    #[test]
    fn the_second_line_of_a_cell_moves_with_its_lowered_marks() {
        let mut spans = vec![
            span("Example:", 72.0, 500.0, 40.0, SIZE),
            span("pressure is force", 126.0, 500.0, 90.0, SIZE),
            span("but not:", 288.0, 500.0, 34.0, SIZE),
            span("pressure per unit", 334.0, 500.0, 90.0, SIZE),
            span("variable", 126.0, 488.0, 40.0, SIZE),
            span("2", 166.0, 483.0, 5.0, 8.0),
            span("k", 171.0, 483.0, 5.0, 8.0),
            span("j", 176.0, 483.0, 5.0, 8.0),
            span("Another paragraph", 72.0, 460.0, 90.0, SIZE),
        ];
        keep_wrapped_cells_whole(&mut spans);
        assert_eq!(
            texts(&spans),
            [
                "Example:",
                "pressure is force",
                "variable",
                "2",
                "k",
                "j",
                "but not:",
                "pressure per unit",
                "Another paragraph",
            ]
        );
    }

    #[test]
    fn small_text_of_the_next_cell_is_not_a_mark_of_the_cell_before_it() {
        let mut spans = vec![
            span("Example:", 72.0, 500.0, 40.0, SIZE),
            span("pressure is force", 126.0, 500.0, 90.0, SIZE),
            span("but not:", 288.0, 500.0, 34.0, SIZE),
            span("pressure per unit", 334.0, 500.0, 90.0, SIZE),
            span("or pressure is force per variable", 126.0, 488.0, 140.0, SIZE),
            span("max", 266.0, 483.0, 16.0, 8.0),
            span("as in the older texts", 288.0, 483.0, 80.0, 8.0),
        ];
        keep_wrapped_cells_whole(&mut spans);
        assert_eq!(
            texts(&spans),
            [
                "Example:",
                "pressure is force",
                "or pressure is force per variable",
                "max",
                "but not:",
                "pressure per unit",
                "as in the older texts",
            ]
        );
    }

    /// The second row holds two cells of its own before the cell beside the first row.
    #[test]
    fn wrapped_cells_that_follow_each_other_keep_every_piece() {
        let mut spans = vec![
            span("Example:", 72.0, 500.0, 40.0, SIZE),
            span("pressure is force", 126.0, 500.0, 90.0, SIZE),
            span("density is mass", 400.0, 500.0, 90.0, SIZE),
            span("divided by", 126.0, 488.0, 50.0, SIZE),
            span("area alone", 180.0, 488.0, 50.0, SIZE),
            span("per volume", 300.0, 488.0, 50.0, SIZE),
            span("or weight", 180.0, 476.0, 50.0, SIZE),
        ];
        keep_wrapped_cells_whole(&mut spans);
        assert_eq!(
            texts(&spans),
            [
                "Example:",
                "pressure is force",
                "divided by",
                "area alone",
                "per volume",
                "density is mass",
                "or weight",
            ]
        );
    }

    /// Six full-width lines do not show how the many shorter lines of the page are set.
    #[test]
    fn a_few_full_width_lines_do_not_decide_the_page() {
        let mut spans = formula_lines(6);
        let short = |x: f32, y: f32| span("A line of four words", x, y, 120.0, SIZE);
        spans.extend((0..7).map(|index| short(72.0, 560.0 - index as f32 * 20.0)));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    #[test]
    fn columns_below_full_width_formula_lines_stay_columns() {
        let mut spans = formula_lines(4);
        spans.extend(column_lines(296.0, 316.0));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }

    #[test]
    fn columns_with_a_gutter_as_narrow_as_a_word_space_stay_columns() {
        let mut spans = formula_lines(1);
        spans.extend(column_lines(304.0, 308.0));
        assert_eq!(select_reading_order(&spans, 612.0, 792.0), ReadingOrder::ColumnAware);
    }
}
