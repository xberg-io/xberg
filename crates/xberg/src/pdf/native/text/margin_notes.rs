//! Keep a block of margin notes together when the dense two-column repair reads the body
//! beside it line by line.
//!
//! GH#3926: a ruled two-column table on an otherwise single-column page gives the dense
//! repair its split, so the body lines run through the split and are emitted as band
//! boundaries in row order. A note set in the margin beside one of those paragraphs then
//! lands line by line between the body lines. The dense repair's split cannot isolate the
//! note: it models one gutter, and the table's gutter is the one with the votes.

use super::{SpanLine, span_has_ink, spans_sorted_top_to_bottom};
use xberg_native_pdf::layout::{RegionClass, TextSpan, classify_region};

/// Narrowest a body-size line may be, as a fraction of the page width, and still fix the
/// body's measure. A page number or a running-head fragment set in the margin never
/// reaches it; a line of a single column on a two-column A4 page (about 42%) does.
const MIN_BODY_LINE_WIDTH_FRACTION: f32 = 0.25;

/// Largest note font size, as a fraction of the body's font size. Margin notes are set
/// smaller than the body (8pt beside 10pt on the GH#2102, GH#2109 and GH#3926 pages); text
/// of body size outside the measure is a page number or a hanging label, not a note.
const MAX_NOTE_FONT_SIZE_FRACTION: f32 = 0.95;

/// Largest vertical gap between two lines of one note block, as a fraction of the lower
/// line's height. A note's lines overlap or touch; the gap to the next note is blank lines.
const MAX_NOTE_LINE_GAP_FRACTION: f32 = 0.5;

/// Largest vertical gap between two lines of one body paragraph, as a fraction of the lower
/// line's height. The GH#3926 body sets 10pt boxes on 13pt baselines, a gap of 0.3 of a line;
/// a paragraph or heading break adds half a line or more.
const MAX_PARAGRAPH_LINE_GAP_FRACTION: f32 = 0.5;

/// Smallest gap between two spans of one line, in ems of the larger font, that sets them apart
/// as tab stops rather than words of running text.
const MIN_TAB_STOP_GAP_EM: f32 = 1.0;

/// Fewest lines a note block holds before it is moved. A single stray line outside the
/// measure is not evidence of a margin column.
const MIN_NOTE_BLOCK_LINES: usize = 2;

/// Move each margin-note block that `order` interleaves with the body to just before the
/// body paragraph it sits beside, read top to bottom.
///
/// A note is an inked span set smaller than the body (`MAX_NOTE_FONT_SIZE_FRACTION`),
/// carrying a letter (a column of line numbers is not a note), and lying wholly outside the
/// body's measure: the extent of the lines set in the body's font size that span at least
/// `MIN_BODY_LINE_WIDTH_FRACTION` of the page. The block is placed by the body line beside its
/// first line, and only when that line's paragraph reads as running prose (`classify_region`,
/// `has_tab_stop`): the instruction labels in the margin of irs-f1040--2024 page 2 ("If you
/// have a / qualifying child, / attach Sch. EIC.", "Direct deposit? / See instructions.") sit
/// beside numbered form lines and stay where they are. A block whose spans `order`
/// already emits together (the margin column of GH#2102 and GH#2109, which the dense split
/// itself isolates) is left where it is.
pub(super) fn gather_interleaved_margin_notes(spans: &[TextSpan], page_width: f32, order: &mut Vec<usize>) {
    let Some(body_size) = body_font_size(spans) else {
        return;
    };
    let top_to_bottom = spans_sorted_top_to_bottom(spans);
    let lines = super::group_into_lines(spans, &top_to_bottom);
    let body_lines = body_lines(spans, &lines, body_size, page_width);
    let Some((body_left, body_right)) = body_lines
        .iter()
        .map(|line| line_extent(spans, line))
        .reduce(|(left, right), (line_left, line_right)| (left.min(line_left), right.max(line_right)))
    else {
        return;
    };
    let body_spans: Vec<usize> = body_lines.into_iter().flatten().collect();
    let is_note = |span: &TextSpan| {
        span_has_ink(span)
            && span.font_size.is_finite()
            && span.font_size > 0.0
            && span.font_size <= body_size * MAX_NOTE_FONT_SIZE_FRACTION
            && span.text.chars().any(char::is_alphabetic)
            && (span.bbox.right() < body_left || span.bbox.left() > body_right)
    };
    for side_is_left in [true, false] {
        let on_side = |span: &TextSpan| is_note(span) && (span.bbox.right() < body_left) == side_is_left;
        let notes: Vec<usize> = top_to_bottom
            .iter()
            .copied()
            .filter(|&index| on_side(&spans[index]))
            .collect();
        for block in note_blocks(spans, &notes) {
            move_block_before_its_paragraph(spans, &block, &body_spans, order);
        }
    }
}

/// The page's body font size: the size that sets the most inked characters.
fn body_font_size(spans: &[TextSpan]) -> Option<f32> {
    let mut sizes: Vec<(f32, usize)> = Vec::new();
    for span in spans.iter().filter(|span| span_has_ink(span)) {
        if !span.font_size.is_finite() || span.font_size <= 0.0 {
            continue;
        }
        let chars = span.text.chars().filter(|c| !c.is_whitespace()).count();
        match sizes.iter_mut().find(|(size, _)| *size == span.font_size) {
            Some((_, count)) => *count += chars,
            None => sizes.push((span.font_size, chars)),
        }
    }
    sizes.into_iter().max_by_key(|&(_, count)| count).map(|(size, _)| size)
}

/// The body-size spans of each line whose body-size spans reach across at least
/// `MIN_BODY_LINE_WIDTH_FRACTION` of the page.
fn body_lines(spans: &[TextSpan], lines: &[SpanLine], body_size: f32, page_width: f32) -> Vec<SpanLine> {
    let min_width = page_width * MIN_BODY_LINE_WIDTH_FRACTION;
    lines
        .iter()
        .map(|line| {
            line.iter()
                .copied()
                .filter(|&index| span_has_ink(&spans[index]) && spans[index].font_size == body_size)
                .collect::<SpanLine>()
        })
        .filter(|line| {
            let (left, right) = line_extent(spans, line);
            right - left >= min_width
        })
        .collect()
}

/// The left edge of the line's leftmost span and the right edge of its rightmost one.
fn line_extent(spans: &[TextSpan], line: &[usize]) -> (f32, f32) {
    line.iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), &index| {
            (left.min(spans[index].bbox.left()), right.max(spans[index].bbox.right()))
        })
}

/// Split `notes`, sorted top to bottom, into blocks of lines that follow one another without
/// a blank line, keeping blocks of at least `MIN_NOTE_BLOCK_LINES` lines.
fn note_blocks(spans: &[TextSpan], notes: &[usize]) -> Vec<Vec<usize>> {
    let lines = super::group_into_lines(spans, notes);
    let mut blocks: Vec<Vec<SpanLine>> = Vec::new();
    for line in lines {
        let continues = blocks.last().and_then(|block| block.last()).is_some_and(|above| {
            let above_lower = above
                .iter()
                .map(|&index| spans[index].bbox.y)
                .fold(f32::INFINITY, f32::min);
            let upper = line
                .iter()
                .map(|&index| upper_edge(&spans[index]))
                .fold(f32::NEG_INFINITY, f32::max);
            let height = line
                .iter()
                .map(|&index| spans[index].bbox.height)
                .fold(0.0_f32, f32::max);
            above_lower - upper <= height * MAX_NOTE_LINE_GAP_FRACTION
        });
        match blocks.last_mut() {
            Some(block) if continues => block.push(line),
            _ => blocks.push(vec![line]),
        }
    }
    blocks
        .into_iter()
        .filter(|block| block.len() >= MIN_NOTE_BLOCK_LINES)
        .map(|block| block.into_iter().flatten().collect())
        .collect()
}

/// Take `block` out of `order` and put it back, top to bottom, before the first line of the
/// body paragraph beside the block's first line, when `order` does not already emit the
/// block in one run, one of `body_spans` sits beside that first line, and that span's
/// paragraph is prose.
fn move_block_before_its_paragraph(spans: &[TextSpan], block: &[usize], body_spans: &[usize], order: &mut Vec<usize>) {
    let positions: Vec<usize> = block
        .iter()
        .filter_map(|&index| order.iter().position(|&slot| slot == index))
        .collect();
    let (Some(&first), Some(&last)) = (positions.iter().min(), positions.iter().max()) else {
        return;
    };
    if positions.len() != block.len() || last - first + 1 == block.len() {
        return;
    }
    let first_note = &spans[block[0]];
    let rest: Vec<usize> = order.iter().copied().filter(|index| !block.contains(index)).collect();
    let Some(anchor) = rest.iter().position(|&index| {
        let span = &spans[index];
        body_spans.contains(&index) && span.bbox.y < upper_edge(first_note) && upper_edge(span) > first_note.bbox.y
    }) else {
        return;
    };
    let start = paragraph_start(spans, &rest, anchor);
    let end = paragraph_end(spans, &rest, anchor);
    let paragraph = &rest[start..end];
    if classify_region(spans, paragraph) != RegionClass::Prose || has_tab_stop(spans, paragraph) {
        return;
    }
    *order = rest[..start]
        .iter()
        .chain(block)
        .chain(&rest[start..])
        .copied()
        .collect();
}

/// The position in `order` of the first span of the paragraph that holds `order[anchor]`:
/// walk back while each span continues the paragraph from the one before it
/// (`continues_paragraph`).
fn paragraph_start(spans: &[TextSpan], order: &[usize], anchor: usize) -> usize {
    let mut start = anchor;
    while start > 0 && continues_paragraph(&spans[order[start - 1]], &spans[order[start]]) {
        start -= 1;
    }
    start
}

/// The position in `order` just past the last span of the paragraph that holds `order[anchor]`.
fn paragraph_end(spans: &[TextSpan], order: &[usize], anchor: usize) -> usize {
    let mut end = anchor + 1;
    while end < order.len() && continues_paragraph(&spans[order[end - 1]], &spans[order[end]]) {
        end += 1;
    }
    end
}

/// Whether `current` follows `before` in one paragraph: on the same line, or on the line just
/// below with no more than `MAX_PARAGRAPH_LINE_GAP_FRACTION` of a line between them.
fn continues_paragraph(before: &TextSpan, current: &TextSpan) -> bool {
    let same_line = (before.bbox.y - current.bbox.y).abs() <= super::LINE_Y_TOLERANCE_PTS;
    let gap = before.bbox.y - upper_edge(current);
    let next_line = before.bbox.y > current.bbox.y
        && gap >= -current.bbox.height
        && gap <= current.bbox.height * MAX_PARAGRAPH_LINE_GAP_FRACTION;
    same_line || next_line
}

/// Whether a line of `paragraph` has a gap of at least `MIN_TAB_STOP_GAP_EM` between two of
/// its inked spans: a line number set off from its text, a dot leader, a cell. Running text
/// leaves no more than a word space between spans.
fn has_tab_stop(spans: &[TextSpan], paragraph: &[usize]) -> bool {
    let mut order = paragraph.to_vec();
    order.retain(|&index| span_has_ink(&spans[index]));
    order.sort_by(|&a, &b| spans[b].bbox.y.total_cmp(&spans[a].bbox.y));
    super::group_into_lines(spans, &order).iter().any(|line| {
        line.windows(2).any(|pair| {
            let (left, right) = (&spans[pair[0]], &spans[pair[1]]);
            right.bbox.left() - left.bbox.right() >= MIN_TAB_STOP_GAP_EM * left.font_size.max(right.font_size)
        })
    })
}

/// The span's upper edge on the page: `bbox.y` is its lower edge in PDF space, where `y` grows
/// up the page.
fn upper_edge(span: &TextSpan) -> f32 {
    span.bbox.y + span.bbox.height
}

#[cfg(test)]
mod tests {
    use super::*;
    use xberg_native_pdf::geometry::Rect;

    fn span(text: &str, x: f32, y: f32, width: f32, font_size: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: Rect {
                x,
                y,
                width,
                height: font_size,
            },
            font_size,
            ..TextSpan::default()
        }
    }

    const BODY_LINE: &str = "running prose of the body paragraph with many words on every line";

    /// A heading, then a seven-line body paragraph whose second to fourth lines have a
    /// three-line 8pt note beside them in the left margin, then the next paragraph. Spans 1-7
    /// are the body lines, 8-10 the note lines, 11 the next paragraph.
    fn page() -> Vec<TextSpan> {
        let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
        for row in 0..7 {
            spans.push(span(
                &format!("Body {row} {BODY_LINE}"),
                138.0,
                670.0 - row as f32 * 13.0,
                380.0,
                10.0,
            ));
        }
        for row in 0..3 {
            spans.push(span(
                &format!("Note line {row}"),
                40.0,
                657.0 - row as f32 * 9.6,
                88.0,
                8.0,
            ));
        }
        spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 560.0, 380.0, 10.0));
        spans
    }

    /// The body read top to bottom with the note's lines between its second, third and fourth.
    const INTERLEAVED: [usize; 12] = [0, 1, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];

    fn texts(spans: &[TextSpan], order: &[usize]) -> Vec<String> {
        order.iter().map(|&index| spans[index].text.clone()).collect()
    }

    #[test]
    fn interleaved_note_moves_before_the_paragraph_it_sits_beside() {
        let spans = page();
        let mut order = INTERLEAVED.to_vec();
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
        assert_eq!(
            texts(&spans, &order[1..4]),
            ["Note line 0", "Note line 1", "Note line 2"]
        );
    }

    #[test]
    fn note_already_read_as_one_block_stays_where_it_is() {
        let spans = page();
        let mut order = vec![8, 9, 10, 0, 1, 2, 3, 4, 5, 6, 7, 11];
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, [8, 9, 10, 0, 1, 2, 3, 4, 5, 6, 7, 11]);
    }

    #[test]
    fn body_size_text_outside_the_measure_is_not_a_note() {
        let mut spans = page();
        for span in &mut spans[8..11] {
            span.font_size = 10.0;
        }
        let mut order = INTERLEAVED.to_vec();
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn note_beside_no_body_line_stays_where_it_is() {
        let mut spans = page();
        spans[2].text = "27".to_string();
        spans[2].bbox.width = 12.0;
        let mut order = INTERLEAVED.to_vec();
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn note_beside_form_lines_stays_where_it_is() {
        let mut spans = page();
        for (row, span) in spans[1..8].iter_mut().enumerate() {
            span.text = format!("{} Amount from line {row}", 20 + row);
        }
        let mut order = INTERLEAVED.to_vec();
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn note_beside_lines_with_tab_stops_stays_where_it_is() {
        let mut spans = page();
        for row in 0..7 {
            spans.push(span("Box 1", 540.0, 670.0 - row as f32 * 13.0, 30.0, 10.0));
        }
        let before = vec![0, 1, 12, 2, 13, 8, 3, 14, 9, 4, 15, 10, 5, 16, 6, 17, 7, 18, 11];
        let mut order = before.clone();
        gather_interleaved_margin_notes(&spans, 595.0, &mut order);
        assert_eq!(order, before);
    }
}
