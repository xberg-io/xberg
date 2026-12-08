//! Keep a block of margin notes together when the dense two-column repair reads the body
//! beside it line by line.
//!
//! GH#3926: a ruled two-column table on an otherwise single-column page gives the dense
//! repair its split, so the body lines run through the split and are emitted as band
//! boundaries in row order. A note set in the margin beside one of those paragraphs then
//! lands line by line between the body lines. The dense repair's split cannot isolate the
//! note: it models one gutter, and the table's gutter is the one with the votes.

use std::ops::Range;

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

/// Largest step from one line of a body paragraph to the next, as a multiple of the page's body
/// line pitch (the median step between consecutive body lines). Measured against the page's
/// own leading, 1.5-spaced text reads as one paragraph as well as single-spaced text; a
/// heading or paragraph space adds half a line or more (the GH#3926 heading sits 26pt above a
/// body on 13pt steps).
const MAX_PARAGRAPH_STEP_PITCHES: f32 = 1.25;

/// Font sizes that round to the same tenth of a point set the same text size; producers write
/// one size with float noise across text objects.
const FONT_SIZE_RESOLUTION_PTS: f32 = 0.1;

/// Smallest gap between two spans of one line, in ems of the larger font, that sets them apart
/// as tab stops rather than words of running text.
const MIN_TAB_STOP_GAP_EM: f32 = 1.0;

/// Widest a note block may be, as a fraction of the body's measure. A margin column is a
/// fraction of the text beside it (91pt beside 394pt on the GH#3926 page); a block outside the
/// measure as wide as half of it is a column of its own, such as the 238pt table set beside
/// 245pt of prose in `gh1545_table_beside_prose_emits_table_then_prose`.
const MAX_NOTE_BLOCK_WIDTH_FRACTION: f32 = 0.5;

/// Fewest lines a note block holds before it is moved. A single stray line outside the
/// measure is not evidence of a margin column.
const MIN_NOTE_BLOCK_LINES: usize = 2;

/// Fewest steps between consecutive body lines the body's line pitch is measured from. Fewer
/// lines give no leading to tell a paragraph's next line from a paragraph space.
const MIN_PITCH_STEPS: usize = 3;

/// Widest gap between a note block and the body span it is placed by, in ems of the body's
/// font size. A margin note sits a gutter from the text it annotates (8pt on the GH#3926
/// page); a body span farther off is in another column.
const MAX_NOTE_GUTTER_EM: f32 = 4.0;

/// Smallest vertical overlap, as a fraction of the shorter span's height, that puts two spans
/// read one after the other on one line. A raised footnote marker overlaps its line wholly;
/// spans of consecutive lines overlap little or not at all.
const MIN_SAME_LINE_OVERLAP_FRACTION: f32 = 0.5;

/// Largest indent of a paragraph's line past the line above it, in ems of its largest font. A
/// deeper indent starts a paragraph.
const MAX_CONTINUED_LINE_INDENT_EM: f32 = 0.5;

/// Largest amount a paragraph's line may end short of the line below it, as a fraction of the
/// lower line's width. Ragged-right lines vary less; a paragraph's last line ends shorter.
const MAX_LINE_END_SHORTFALL_FRACTION: f32 = 0.2;

/// Move each margin-note block that `order` interleaves with the body to just before the
/// body paragraph it sits beside, read top to bottom.
///
/// A note is an inked span set smaller than the body (`MAX_NOTE_FONT_SIZE_FRACTION`),
/// set horizontally left to right (a rotated margin stamp is not a note), and lying wholly outside
/// the body's measure: the extent of the lines set in the body's font size that span at least
/// `MIN_BODY_LINE_WIDTH_FRACTION` of the page. A block carries a letter (a column of line numbers
/// is not a note), is no wider than `MAX_NOTE_BLOCK_WIDTH_FRACTION` of the measure, and has no
/// line that runs on into the measure at its size (a caption straddling the measure's edge). The
/// block is placed by the body span beside its first line nearest to it, so a note in the right
/// margin of a two-column page goes with the right column, and only when no inked text lies
/// between the two, they are no more than `MAX_NOTE_GUTTER_EM` apart, and that line's paragraph
/// reads as running prose (`classify_region`, `has_tab_stop`): the instruction labels in the
/// margin of irs-f1040--2024 page 2 ("If you have a / qualifying child, / attach Sch. EIC.",
/// "Direct deposit? / See instructions.") sit beside numbered form lines and stay where they
/// are. A block whose spans `order` already emits together (the margin column of GH#2102 and GH#2109, which the dense split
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
    let Some(pitch) = body_line_pitch(spans, &body_lines) else {
        return;
    };
    let mut is_body = vec![false; spans.len()];
    for &index in body_lines.iter().flatten() {
        is_body[index] = true;
    }
    let is_note = |span: &TextSpan| {
        span_has_ink(span)
            && super::is_horizontal_ltr(span)
            && span.font_size.is_finite()
            && span.font_size > 0.0
            && span.font_size <= body_size * MAX_NOTE_FONT_SIZE_FRACTION
            && (span.bbox.right() < body_left || span.bbox.left() > body_right)
    };
    let page = Page {
        spans,
        is_body: &is_body,
        max_step: pitch * MAX_PARAGRAPH_STEP_PITCHES,
        max_gutter: body_size * MAX_NOTE_GUTTER_EM,
    };
    for side_is_left in [true, false] {
        let on_side = |span: &TextSpan| is_note(span) && (span.bbox.right() < body_left) == side_is_left;
        let notes: Vec<usize> = top_to_bottom
            .iter()
            .copied()
            .filter(|&index| on_side(&spans[index]))
            .collect();
        for block in note_blocks(spans, &notes) {
            if is_margin_column(spans, &block, (body_left, body_right)) {
                page.move_block_before_its_paragraph(&block, side_is_left, order);
            }
        }
    }
}

/// Whether a block of note lines reads as a margin column beside the body's `measure`: it carries
/// a letter, is no wider than `MAX_NOTE_BLOCK_WIDTH_FRACTION` of the measure, and no line of it
/// runs on into the measure in its own size on its own baseline.
fn is_margin_column(spans: &[TextSpan], block: &[usize], (body_left, body_right): (f32, f32)) -> bool {
    let (block_left, block_right) = line_extent(spans, block);
    let runs_into_measure = |note: &TextSpan| {
        spans.iter().any(|other| {
            span_has_ink(other)
                && size_key(other.font_size) == size_key(note.font_size)
                && (other.bbox.y - note.bbox.y).abs() <= super::LINE_Y_TOLERANCE_PTS
                && other.bbox.right() >= body_left
                && other.bbox.left() <= body_right
        })
    };
    block_right - block_left <= (body_right - body_left) * MAX_NOTE_BLOCK_WIDTH_FRACTION
        && block
            .iter()
            .any(|&index| spans[index].text.chars().any(char::is_alphabetic))
        && !block.iter().any(|&index| runs_into_measure(&spans[index]))
}

/// What placing a note block needs to know about the page.
struct Page<'a> {
    spans: &'a [TextSpan],
    /// Whether each span belongs to a body line (`body_lines`).
    is_body: &'a [bool],
    /// The largest step from one line of a body paragraph to the next.
    max_step: f32,
    /// The widest gap between a note block and the body span it is placed by.
    max_gutter: f32,
}

/// A run of consecutive spans of a reading order that share a line (`same_line`).
struct OrderLine {
    /// The run's positions in the order.
    range: Range<usize>,
    /// The lower edge of the run's largest-type span: a raised marker does not move it.
    baseline: f32,
    /// The run's largest font size.
    em: f32,
    left: f32,
    right: f32,
}

impl OrderLine {
    fn new(slot: usize, span: &TextSpan) -> Self {
        Self {
            range: slot..slot + 1,
            baseline: span.bbox.y,
            em: span.font_size,
            left: span.bbox.left(),
            right: span.bbox.right(),
        }
    }

    fn push(&mut self, slot: usize, span: &TextSpan) {
        self.range.end = slot + 1;
        if span.font_size > self.em {
            self.em = span.font_size;
            self.baseline = span.bbox.y;
        }
        self.left = self.left.min(span.bbox.left());
        self.right = self.right.max(span.bbox.right());
    }
}

/// Whether two spans read one after the other share a line: their lower edges agree, or they
/// overlap vertically by at least `MIN_SAME_LINE_OVERLAP_FRACTION` of the shorter one.
fn same_line(a: &TextSpan, b: &TextSpan) -> bool {
    let overlap = upper_edge(a).min(upper_edge(b)) - a.bbox.y.max(b.bbox.y);
    (a.bbox.y - b.bbox.y).abs() <= super::LINE_Y_TOLERANCE_PTS
        || overlap >= MIN_SAME_LINE_OVERLAP_FRACTION * a.bbox.height.min(b.bbox.height)
}

/// A font size bucketed to `FONT_SIZE_RESOLUTION_PTS`.
fn size_key(font_size: f32) -> i64 {
    (font_size / FONT_SIZE_RESOLUTION_PTS).round() as i64
}

/// The page's body font size: the size that sets the most inked characters.
fn body_font_size(spans: &[TextSpan]) -> Option<f32> {
    let mut sizes: Vec<(i64, f32, usize)> = Vec::new();
    for span in spans.iter().filter(|span| span_has_ink(span)) {
        if !span.font_size.is_finite() || span.font_size <= 0.0 {
            continue;
        }
        let chars = span.text.chars().filter(|c| !c.is_whitespace()).count();
        let key = size_key(span.font_size);
        match sizes.iter_mut().find(|(size, _, _)| *size == key) {
            Some((_, _, count)) => *count += chars,
            None => sizes.push((key, span.font_size, chars)),
        }
    }
    sizes
        .into_iter()
        .max_by_key(|&(_, _, count)| count)
        .map(|(_, size, _)| size)
}

/// The median step between the lower edges of consecutive body lines, when there are at least
/// `MIN_PITCH_STEPS` of them.
fn body_line_pitch(spans: &[TextSpan], body_lines: &[SpanLine]) -> Option<f32> {
    let lower = |line: &SpanLine| {
        line.iter()
            .map(|&index| spans[index].bbox.y)
            .fold(f32::INFINITY, f32::min)
    };
    let mut steps: Vec<f32> = body_lines
        .windows(2)
        .map(|pair| lower(&pair[0]) - lower(&pair[1]))
        .filter(|step| step.is_finite() && *step > 0.0)
        .collect();
    if steps.len() < MIN_PITCH_STEPS {
        return None;
    }
    steps.sort_by(f32::total_cmp);
    Some(steps[steps.len() / 2])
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
                .filter(|&index| span_has_ink(&spans[index]) && size_key(spans[index].font_size) == size_key(body_size))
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

impl Page<'_> {
    /// Take `block` out of `order` and put it back, top to bottom, before the first line of the
    /// body paragraph beside the block's first line, when `order` does not already emit the
    /// block in one run, a body span sits beside that first line, and the one nearest the block
    /// is within `max_gutter` of it with no inked text between them, and its paragraph is prose.
    fn move_block_before_its_paragraph(&self, block: &[usize], side_is_left: bool, order: &mut Vec<usize>) {
        let spans = self.spans;
        let mut position = vec![None; spans.len()];
        for (slot, &index) in order.iter().enumerate() {
            position[index] = Some(slot);
        }
        let Some(positions) = block
            .iter()
            .map(|&index| position[index])
            .collect::<Option<Vec<usize>>>()
        else {
            return;
        };
        let (Some(&first), Some(&last)) = (positions.iter().min(), positions.iter().max()) else {
            return;
        };
        if last - first + 1 == block.len() {
            return;
        }
        let mut in_block = vec![false; spans.len()];
        for &index in block {
            in_block[index] = true;
        }
        let Some(nearest) = self.anchor(block, &in_block, side_is_left) else {
            return;
        };
        let rest: Vec<usize> = order.iter().copied().filter(|&index| !in_block[index]).collect();
        let Some(anchor) = rest.iter().position(|&index| index == nearest) else {
            return;
        };
        let Some(paragraph_range) = self.paragraph(&rest, anchor) else {
            return;
        };
        let start = paragraph_range.start;
        let paragraph = &rest[paragraph_range];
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

    /// The body span beside the first line of `block` nearest to it, when it is within
    /// `max_gutter` of the block and no inked text lies between the two.
    fn anchor(&self, block: &[usize], in_block: &[bool], side_is_left: bool) -> Option<usize> {
        let spans = self.spans;
        let first_note = &spans[block[0]];
        let (block_left, block_right) = line_extent(spans, block);
        let gap = |span: &TextSpan| {
            if side_is_left {
                (block_right, span.bbox.left())
            } else {
                (span.bbox.right(), block_left)
            }
        };
        let distance = |span: &TextSpan| {
            let (near, far) = gap(span);
            far - near
        };
        let beside_first_note =
            |span: &TextSpan| span.bbox.y < upper_edge(first_note) && upper_edge(span) > first_note.bbox.y;
        let nearest = (0..spans.len())
            .filter(|&index| self.is_body[index] && beside_first_note(&spans[index]))
            .min_by(|&a, &b| distance(&spans[a]).total_cmp(&distance(&spans[b])))?;
        if distance(&spans[nearest]) > self.max_gutter {
            return None;
        }
        let (near, far) = gap(&spans[nearest]);
        let text_between = spans.iter().enumerate().any(|(index, span)| {
            !in_block[index]
                && index != nearest
                && span_has_ink(span)
                && beside_first_note(span)
                && span.bbox.right() > near
                && span.bbox.left() < far
        });
        (!text_between).then_some(nearest)
    }

    /// The positions in `order` of the paragraph that holds `order[anchor]`: the run of lines of
    /// `order` (`OrderLine`) around the anchor's line in which each line continues the paragraph
    /// from the one before it (`continues_paragraph`).
    fn paragraph(&self, order: &[usize], anchor: usize) -> Option<Range<usize>> {
        let mut lines: Vec<OrderLine> = Vec::new();
        for (slot, &index) in order.iter().enumerate() {
            let span = &self.spans[index];
            match lines.last_mut() {
                Some(line) if same_line(&self.spans[order[slot - 1]], span) => line.push(slot, span),
                _ => lines.push(OrderLine::new(slot, span)),
            }
        }
        let at = lines.iter().position(|line| line.range.contains(&anchor))?;
        let mut first = at;
        while first > 0 && self.continues_paragraph(&lines[first - 1], &lines[first]) {
            first -= 1;
        }
        let mut last = at;
        while last + 1 < lines.len() && self.continues_paragraph(&lines[last], &lines[last + 1]) {
            last += 1;
        }
        Some(lines[first].range.start..lines[last].range.end)
    }

    /// Whether `below` continues the paragraph of `above`: it sits no more than `max_step` below
    /// it, starts no deeper than `MAX_CONTINUED_LINE_INDENT_EM` past it, and `above` does not end
    /// more than `MAX_LINE_END_SHORTFALL_FRACTION` short of it.
    fn continues_paragraph(&self, above: &OrderLine, below: &OrderLine) -> bool {
        let step = above.baseline - below.baseline;
        step > 0.0
            && step <= self.max_step
            && below.left <= above.left + MAX_CONTINUED_LINE_INDENT_EM * below.em
            && above.right >= below.right - MAX_LINE_END_SHORTFALL_FRACTION * (below.right - below.left)
    }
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
        page_with_pitch(13.0)
    }

    /// [`page`] with the body set on `pitch` point baselines.
    fn page_with_pitch(pitch: f32) -> Vec<TextSpan> {
        let first = 670.0;
        let mut spans = vec![span("Section heading", 138.0, first + 30.0, 200.0, 16.0)];
        for row in 0..7 {
            spans.push(span(
                &format!("Body {row} {BODY_LINE}"),
                138.0,
                first - row as f32 * pitch,
                380.0,
                10.0,
            ));
        }
        for row in 0..3 {
            spans.push(span(
                &format!("Note line {row}"),
                40.0,
                first - pitch - row as f32 * 9.6,
                88.0,
                8.0,
            ));
        }
        spans.push(span(
            &format!("Next {BODY_LINE}"),
            138.0,
            first - 6.0 * pitch - 2.5 * pitch,
            380.0,
            10.0,
        ));
        spans
    }

    /// Run the pass and check it returns a permutation of the order it was given.
    fn gather(spans: &[TextSpan], order: &mut Vec<usize>) {
        let mut before = order.clone();
        gather_interleaved_margin_notes(spans, 595.0, order);
        let mut after = order.clone();
        before.sort_unstable();
        after.sort_unstable();
        assert_eq!(after, before, "the pass must only reorder spans");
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
        gather(&spans, &mut order);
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
        gather(&spans, &mut order);
        assert_eq!(order, [8, 9, 10, 0, 1, 2, 3, 4, 5, 6, 7, 11]);
    }

    #[test]
    fn body_size_text_outside_the_measure_is_not_a_note() {
        let mut spans = page();
        for span in &mut spans[8..11] {
            span.font_size = 10.0;
        }
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn note_beside_no_body_line_stays_where_it_is() {
        let mut spans = page();
        spans[2].text = "27".to_string();
        spans[2].bbox.width = 12.0;
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn note_beside_form_lines_stays_where_it_is() {
        let mut spans = page();
        for (row, span) in spans[1..8].iter_mut().enumerate() {
            span.text = format!("{} Amount from line {row}", 20 + row);
        }
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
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
        gather(&spans, &mut order);
        assert_eq!(order, before);
    }

    #[test]
    fn note_beside_loosely_leaded_body_moves_before_its_paragraph() {
        let spans = page_with_pitch(18.0);
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
    }

    /// Two columns of seven lines, read column by column, with a three-line note in the right
    /// margin beside the right column's second to fourth lines. Spans 0-6 are the left
    /// column, 7-13 the right, 14-16 the note.
    #[test]
    fn right_margin_note_goes_with_the_right_column_of_a_two_column_body() {
        let mut spans = Vec::new();
        for x in [57.0, 307.0] {
            for row in 0..7 {
                spans.push(span(
                    &format!("Column {x} line {row} {BODY_LINE}"),
                    x,
                    670.0 - row as f32 * 13.0,
                    230.0,
                    10.0,
                ));
            }
        }
        for row in 0..3 {
            spans.push(span(
                &format!("Note line {row}"),
                545.0,
                657.0 - row as f32 * 9.6,
                45.0,
                8.0,
            ));
        }
        let mut order: Vec<usize> = (0..9).chain([14, 9, 15, 10, 16]).chain(11..14).collect();
        gather(&spans, &mut order);
        let expected: Vec<usize> = (0..7).chain(14..17).chain(7..14).collect();
        assert_eq!(order, expected);
    }

    #[test]
    fn every_order_of_the_page_stays_a_permutation() {
        let spans = page();
        for shift in 0..INTERLEAVED.len() {
            let mut order = INTERLEAVED.to_vec();
            order.rotate_left(shift);
            gather(&spans, &mut order);
            order.reverse();
            gather(&spans, &mut order);
        }
    }

    #[test]
    fn rotated_text_in_the_margin_is_not_a_note() {
        let mut spans = page();
        for span in &mut spans[8..11] {
            span.rotation_degrees = 90.0;
        }
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, INTERLEAVED);
    }

    #[test]
    fn raised_footnote_marker_inside_a_body_line_keeps_the_paragraph_whole() {
        let mut spans = page();
        spans.push(span("1", 300.0, 673.0, 4.0, 7.0));
        let mut order = vec![0, 1, 12, 2, 8, 3, 9, 4, 10, 5, 6, 7, 11];
        gather(&spans, &mut order);
        assert_eq!(order, [0, 8, 9, 10, 1, 12, 2, 3, 4, 5, 6, 7, 11]);
    }

    /// A heading, ten body lines with nothing but an indent or a short line to set the first
    /// three apart from the last seven (`classify_region` calls no fewer than six lines prose),
    /// a three-line note beside the sixth to eighth, then the next paragraph. Spans 1-10 are the
    /// body lines, 11-13 the note lines, 14 the next paragraph; the order interleaves the note.
    fn page_with_two_paragraphs() -> (Vec<TextSpan>, Vec<usize>) {
        let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
        for row in 0..10 {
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
                605.0 - row as f32 * 9.6,
                88.0,
                8.0,
            ));
        }
        spans.push(span(&format!("Next {BODY_LINE}"), 138.0, 520.5, 380.0, 10.0));
        (spans, vec![0, 1, 2, 3, 4, 5, 6, 11, 7, 12, 8, 13, 9, 10, 14])
    }

    /// The order [`page_with_two_paragraphs`] gives once the note is gathered before the
    /// paragraph of its last seven lines.
    const NOTE_BEFORE_THE_SECOND_PARAGRAPH: [usize; 15] = [0, 1, 2, 3, 11, 12, 13, 4, 5, 6, 7, 8, 9, 10, 14];

    #[test]
    fn indented_first_line_starts_the_paragraph_the_note_goes_before() {
        let (mut spans, mut order) = page_with_two_paragraphs();
        spans[4].bbox.x = 150.0;
        spans[4].bbox.width = 368.0;
        gather(&spans, &mut order);
        assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
    }

    #[test]
    fn short_last_line_ends_the_paragraph_above_the_one_the_note_goes_before() {
        let (mut spans, mut order) = page_with_two_paragraphs();
        spans[3].bbox.width = 200.0;
        gather(&spans, &mut order);
        assert_eq!(order, NOTE_BEFORE_THE_SECOND_PARAGRAPH);
    }

    /// Two columns read column by column, the left one with no text beside the three-line
    /// note in the left margin. Spans 0-3 are the left column, 4-10 the right, 11-13 the note.
    #[test]
    fn left_margin_note_beside_a_gap_in_the_left_column_stays_where_it_is() {
        let mut spans = Vec::new();
        for row in [0, 4, 5, 6] {
            spans.push(span(
                &format!("Left line {row} {BODY_LINE}"),
                57.0,
                670.0 - row as f32 * 13.0,
                230.0,
                10.0,
            ));
        }
        for row in 0..7 {
            spans.push(span(
                &format!("Right line {row} {BODY_LINE}"),
                307.0,
                670.0 - row as f32 * 13.0,
                230.0,
                10.0,
            ));
        }
        for row in 0..3 {
            spans.push(span(
                &format!("Note line {row}"),
                10.0,
                657.0 - row as f32 * 9.6,
                40.0,
                8.0,
            ));
        }
        let before: Vec<usize> = [0, 11, 1, 12, 2, 13, 3].into_iter().chain(4..11).collect();
        let mut order = before.clone();
        gather(&spans, &mut order);
        assert_eq!(order, before);
    }

    #[test]
    fn note_with_text_between_it_and_the_body_stays_where_it_is() {
        let mut spans = page();
        for span in &mut spans[8..11] {
            span.bbox.width = 60.0;
        }
        spans.push(span("§", 112.0, 657.0, 8.0, 12.0));
        let mut order: Vec<usize> = INTERLEAVED.into_iter().chain([12]).collect();
        let before = order.clone();
        gather(&spans, &mut order);
        assert_eq!(order, before);
    }

    #[test]
    fn caption_running_into_the_measure_is_not_a_note() {
        let mut spans = page();
        spans.push(span("of the figure", 130.0, spans[10].bbox.y, 60.0, 8.0));
        let mut order = vec![0, 1, 2, 8, 3, 9, 4, 10, 12, 5, 6, 7, 11];
        let before = order.clone();
        gather(&spans, &mut order);
        assert_eq!(order, before);
    }

    #[test]
    fn note_beside_too_few_body_lines_to_measure_their_leading_stays_where_it_is() {
        let mut spans = vec![span("Section heading", 138.0, 700.0, 200.0, 16.0)];
        for row in 0..3 {
            spans.push(span(
                &format!("Body {row} {BODY_LINE}"),
                138.0,
                670.0 - row as f32 * 13.0,
                380.0,
                10.0,
            ));
        }
        for row in 0..2 {
            spans.push(span(
                &format!("Note line {row}"),
                40.0,
                657.0 - row as f32 * 9.6,
                88.0,
                8.0,
            ));
        }
        let before = vec![0, 1, 2, 4, 3, 5];
        let mut order = before.clone();
        gather(&spans, &mut order);
        assert_eq!(order, before);
    }

    #[test]
    fn note_line_of_digits_alone_stays_in_its_block() {
        let mut spans = page();
        spans[9].text = "2024".to_string();
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
    }

    /// [`page`] with a 300pt measure and a note `width` wide ending 10pt left of it.
    fn page_with_note_width(width: f32) -> Vec<TextSpan> {
        let mut spans = page();
        for index in (1..8).chain([11]) {
            spans[index].bbox.x = 250.0;
            spans[index].bbox.width = 300.0;
        }
        for span in &mut spans[8..11] {
            span.bbox.x = 240.0 - width;
            span.bbox.width = width;
        }
        spans
    }

    #[test]
    fn note_block_just_under_half_the_measure_moves() {
        let spans = page_with_note_width(149.0);
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, [0, 8, 9, 10, 1, 2, 3, 4, 5, 6, 7, 11]);
    }

    #[test]
    fn block_wider_than_half_the_measure_stays_where_it_is() {
        let spans = page_with_note_width(151.0);
        let mut order = INTERLEAVED.to_vec();
        gather(&spans, &mut order);
        assert_eq!(order, INTERLEAVED);
    }
}
