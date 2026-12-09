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

/// Farthest a paragraph's line may start left of the line above it, in ems of its largest font.
/// A paragraph after an indented first line starts an indent's width left of it; a line that
/// starts a column's width left of the line above is the next band, not the paragraph's.
const MAX_CONTINUED_LINE_OUTDENT_EM: f32 = 3.0;

/// Largest amount a paragraph's line may end short of the line below it, as a fraction of the
/// lower line's width. Ragged-right lines vary less; a paragraph's last line ends shorter.
const MAX_LINE_END_SHORTFALL_FRACTION: f32 = 0.2;

/// Move each margin-note block that `order` interleaves with the body, or emits in one run inside
/// a body paragraph, to just before the paragraph it sits beside. Blocks are placed from the top
/// of the page down, so two notes beside one paragraph keep their order on the page whichever
/// margin each is in.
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
/// are. `classify_region` calls nothing under six lines prose, so a note beside a shorter
/// paragraph stays where it is too. A block that `order` already emits in one run outside its
/// paragraph (the margin column of GH#2102 and GH#2109, which the dense split itself isolates)
/// is left where it is.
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
    let Some(pitch) = body_line_pitch(spans, &body_lines, page_width) else {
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
    let is_margin_text: Vec<bool> = spans.iter().map(is_note).collect();
    let blocks = margin_columns(spans, &top_to_bottom, &is_margin_text, (body_left, body_right));
    let page = Page {
        spans,
        is_body: &is_body,
        is_margin_text: &is_margin_text,
        max_step: pitch * MAX_PARAGRAPH_STEP_PITCHES,
        max_gutter: body_size * MAX_NOTE_GUTTER_EM,
    };
    for (block, side_is_left) in &blocks {
        page.move_block_before_its_paragraph(block, *side_is_left, order);
    }
}

/// The note blocks on each side of the body's `measure` that read as margin columns
/// (`is_margin_column`), each with whether it lies on the left, from the top of the page down.
fn margin_columns(
    spans: &[TextSpan],
    top_to_bottom: &[usize],
    is_note: &[bool],
    (body_left, body_right): (f32, f32),
) -> Vec<(Vec<usize>, bool)> {
    let mut blocks: Vec<(Vec<usize>, bool)> = Vec::new();
    for side_is_left in [true, false] {
        let notes: Vec<usize> = top_to_bottom
            .iter()
            .copied()
            .filter(|&index| is_note[index] && (spans[index].bbox.right() < body_left) == side_is_left)
            .collect();
        for column in note_columns(spans, &notes) {
            blocks.extend(
                note_blocks(spans, &column)
                    .into_iter()
                    .filter(|block| is_margin_column(spans, block, (body_left, body_right)))
                    .map(|block| (block, side_is_left)),
            );
        }
    }
    blocks.sort_by(|(a, _), (b, _)| top_edge(spans, b).total_cmp(&top_edge(spans, a)));
    blocks
}

/// Split `notes` into the columns they are set in: spans whose horizontal extents overlap or
/// stand less than `MIN_TAB_STOP_GAP_EM` apart share a column. A column every line of which lies on
/// a line of a lettered column beside it joins that column when it carries a letter itself, is
/// one line, or sets each of its lines on the first line of one of that column's note blocks: a
/// marker or sidenote number tabbed off a note's first line, or the second half of a justified
/// note whose word gaps line up, is part of the note. A column of line numbers set off beside a
/// note stays a column of its own, and so does a note set on the numbers' baselines, which
/// carries the letters the numbers lack. Each column keeps the spans in `notes` order.
fn note_columns(spans: &[TextSpan], notes: &[usize]) -> Vec<Vec<usize>> {
    let mut left_to_right = notes.to_vec();
    left_to_right.sort_by(|&a, &b| spans[a].bbox.left().total_cmp(&spans[b].bbox.left()));
    let mut column_of = vec![0; spans.len()];
    let mut columns = 0;
    let mut column_right = f32::NEG_INFINITY;
    for &index in &left_to_right {
        let span = &spans[index];
        if columns == 0 || span.bbox.left() - column_right >= MIN_TAB_STOP_GAP_EM * span.font_size {
            columns += 1;
            column_right = span.bbox.right();
        } else {
            column_right = column_right.max(span.bbox.right());
        }
        column_of[index] = columns - 1;
    }
    let mut split = vec![Vec::new(); columns];
    for &index in notes {
        split[column_of[index]].push(index);
    }
    let on_a_line_of = |index: usize, lower_edges: &[f32]| {
        lower_edges
            .iter()
            .any(|&y| (spans[index].bbox.y - y).abs() <= super::LINE_Y_TOLERANCE_PTS)
    };
    let joins = |column: &[usize], other: &[usize]| {
        let other_lines: Vec<f32> = other.iter().map(|&index| spans[index].bbox.y).collect();
        if !has_letter(spans, other) || !column.iter().all(|&index| on_a_line_of(index, &other_lines)) {
            return false;
        }
        if has_letter(spans, column) || line_count(spans, column) <= 1 {
            return true;
        }
        let first_lines: Vec<f32> = note_blocks(spans, other)
            .iter()
            .map(|block| spans[block[0]].bbox.y)
            .collect();
        column.iter().all(|&index| on_a_line_of(index, &first_lines))
    };
    let mut rank = vec![0; spans.len()];
    for (slot, &index) in notes.iter().enumerate() {
        rank[index] = slot;
    }
    let mut from = 1;
    while let Some(at) =
        (from..split.len()).find(|&at| joins(&split[at - 1], &split[at]) || joins(&split[at], &split[at - 1]))
    {
        let right = split.remove(at);
        split[at - 1].extend(right);
        split[at - 1].sort_by_key(|&index| rank[index]);
        from = at.saturating_sub(1).max(1);
    }
    split
}

/// Whether a span of `column` carries a letter.
fn has_letter(spans: &[TextSpan], column: &[usize]) -> bool {
    column
        .iter()
        .any(|&index| spans[index].text.chars().any(char::is_alphabetic))
}

/// How many lines the spans of `column` sit on, by lower edge (`LINE_Y_TOLERANCE_PTS`).
fn line_count(spans: &[TextSpan], column: &[usize]) -> usize {
    let mut lower: Vec<f32> = column.iter().map(|&index| spans[index].bbox.y).collect();
    lower.sort_by(f32::total_cmp);
    lower
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > super::LINE_Y_TOLERANCE_PTS)
        .count()
        + usize::from(!lower.is_empty())
}

/// Whether a block of note lines reads as a margin column beside the body's `measure`: it carries
/// a letter, is no wider than `MAX_NOTE_BLOCK_WIDTH_FRACTION` of the measure, no line of it runs on
/// into the measure in its own size on its own baseline less than a tab stop (`is_tab_stop`) off it
/// (text of its size deeper inside the measure is the body's), no line of its size set right above
/// or below it and aligned with its outer edge runs on into the measure and stops inside it
/// (GH#3965: that line is the note's own, so the note is not moved at all), and no more than half
/// its lines share a baseline with other lettered text in the same margin. A block whose lines do is
/// a column of a table set in the margin (GH#1742), its cells level with the cells beside them; a
/// column of line numbers beside a note is not.
fn is_margin_column(spans: &[TextSpan], block: &[usize], (body_left, body_right): (f32, f32)) -> bool {
    let (block_left, block_right) = line_extent(spans, block);
    let side_is_left = block_right < body_left;
    let mut in_block = vec![false; spans.len()];
    for &index in block {
        in_block[index] = true;
    }
    let lines = super::group_into_lines(spans, block);
    let lines_level_with_margin_text = lines
        .iter()
        .filter(|line| {
            let lower = line
                .iter()
                .map(|&index| spans[index].bbox.y)
                .fold(f32::INFINITY, f32::min);
            spans.iter().enumerate().any(|(index, other)| {
                !in_block[index]
                    && span_has_ink(other)
                    && other.text.chars().any(char::is_alphabetic)
                    && (other.bbox.y - lower).abs() <= super::LINE_Y_TOLERANCE_PTS
                    && if side_is_left {
                        other.bbox.right() < body_left
                    } else {
                        other.bbox.left() > body_right
                    }
            })
        })
        .count();
    let runs_into_measure = |note: &TextSpan| {
        spans.iter().any(|other| {
            span_has_ink(other)
                && size_key(other.font_size) == size_key(note.font_size)
                && (other.bbox.y - note.bbox.y).abs() <= super::LINE_Y_TOLERANCE_PTS
                && other.bbox.right() >= body_left
                && other.bbox.left() <= body_right
                && if side_is_left {
                    !is_tab_stop(note, other)
                } else {
                    !is_tab_stop(other, note)
                }
        })
    };
    block_right - block_left <= (body_right - body_left) * MAX_NOTE_BLOCK_WIDTH_FRACTION
        && has_letter(spans, block)
        && !block.iter().any(|&index| runs_into_measure(&spans[index]))
        && !has_run_on_line(spans, block, &lines, side_is_left, (body_left, body_right))
        && lines_level_with_margin_text * 2 <= lines.len()
}

/// Whether an inked span of the size of a span of `block`, set right above or below the block
/// (`follows_in_one_block`), is aligned with the block's outer edge on its `side_is_left` side of the
/// body's `measure`, less than a tab stop (`MIN_TAB_STOP_GAP_EM`) off it, and runs on into the
/// measure, stopping inside it: the note's own line, too long for the margin, that ends the block
/// early when it is left out (GH#3965). A line of the note's size that starts elsewhere or runs
/// across the whole measure, such as a full-width caption under a sidenote, is not the note's. `lines` are the block's lines, top to bottom.
fn has_run_on_line(
    spans: &[TextSpan],
    block: &[usize],
    lines: &[SpanLine],
    side_is_left: bool,
    (body_left, body_right): (f32, f32),
) -> bool {
    let (Some(top_line), Some(bottom_line)) = (lines.first(), lines.last()) else {
        return false;
    };
    let (block_left, block_right) = line_extent(spans, block);
    let top_line_lower = lower_edge(spans, top_line);
    let top_line_height = height(spans, top_line);
    let block_lower = lower_edge(spans, bottom_line);
    let block_upper = top_edge(spans, block);
    spans.iter().enumerate().any(|(index, other)| {
        !block.contains(&index)
            && span_has_ink(other)
            && block
                .iter()
                .any(|&note| size_key(spans[note].font_size) == size_key(other.font_size))
            && if side_is_left {
                (other.bbox.left() - block_left).abs() < MIN_TAB_STOP_GAP_EM * other.font_size
                    && other.bbox.right() >= body_left
                    && other.bbox.right() < body_right
            } else {
                (other.bbox.right() - block_right).abs() < MIN_TAB_STOP_GAP_EM * other.font_size
                    && other.bbox.left() <= body_right
                    && other.bbox.left() > body_left
            }
            && (other.bbox.y < block_lower - super::LINE_Y_TOLERANCE_PTS
                && follows_in_one_block(block_lower, upper_edge(other), other.bbox.height)
                || other.bbox.y > top_line_lower + super::LINE_Y_TOLERANCE_PTS
                    && follows_in_one_block(other.bbox.y, block_upper, top_line_height))
    })
}

/// The upper edge of the highest span of `block`.
fn top_edge(spans: &[TextSpan], block: &[usize]) -> f32 {
    block
        .iter()
        .map(|&index| upper_edge(&spans[index]))
        .fold(f32::NEG_INFINITY, f32::max)
}

/// What placing a note block needs to know about the page.
struct Page<'a> {
    spans: &'a [TextSpan],
    /// Whether each span belongs to a body line (`body_lines`).
    is_body: &'a [bool],
    /// Whether each span is set as a note in either margin, in a block or not. The paragraph walk
    /// and its classification read past them: margin text interleaved with the paragraph is not
    /// part of it.
    is_margin_text: &'a [bool],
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
        self.absorb(Self::new(slot, span));
    }

    /// Extend the line by `next`, the run that follows it in the order.
    fn absorb(&mut self, next: Self) {
        self.range.end = next.range.end;
        if next.em > self.em {
            self.em = next.em;
            self.baseline = next.baseline;
        }
        self.left = self.left.min(next.left);
        self.right = self.right.max(next.right);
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

/// The median step between the lower edge of each run of body text and that of the next run below
/// it that shares some of its width, when there are at least `MIN_PITCH_STEPS` of them. A run is
/// a stretch of a body line between tab stops (`line_has_tab_stop`) at least
/// `MIN_BODY_LINE_WIDTH_FRACTION` of the page wide: a column's line, not a body-size table's
/// cell, so table rows do not set the pitch. Pairing runs that share width measures each column
/// on its own leading, so two columns set on offset baselines do not halve it.
fn body_line_pitch(spans: &[TextSpan], body_lines: &[SpanLine], page_width: f32) -> Option<f32> {
    let lower = |line: &SpanLine| {
        line.iter()
            .map(|&index| spans[index].bbox.y)
            .fold(f32::INFINITY, f32::min)
    };
    let min_width = page_width * MIN_BODY_LINE_WIDTH_FRACTION;
    let running: Vec<SpanLine> = body_lines
        .iter()
        .flat_map(|line| split_at_tab_stops(spans, line))
        .filter(|run| {
            let (left, right) = line_extent(spans, run);
            right - left >= min_width
        })
        .collect();
    let mut steps: Vec<f32> = running
        .iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let (left, right) = line_extent(spans, line);
            let below = running[at + 1..].iter().find(|below| {
                let (below_left, below_right) = line_extent(spans, below);
                below_left < right && below_right > left
            })?;
            Some(lower(line) - lower(below))
        })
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
            follows_in_one_block(lower_edge(spans, above), top_edge(spans, &line), height(spans, &line))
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

/// Whether a line whose lowest span's lower edge is `above_lower` and the line under it, whose upper
/// edge is `below_upper` and whose tallest span is `below_height` tall, follow one another in one note
/// block: the gap between them is at most `MAX_NOTE_LINE_GAP_FRACTION` of the lower line's height.
fn follows_in_one_block(above_lower: f32, below_upper: f32, below_height: f32) -> bool {
    above_lower - below_upper <= below_height * MAX_NOTE_LINE_GAP_FRACTION
}

/// The lower edge of the lowest span of `line`.
fn lower_edge(spans: &[TextSpan], line: &[usize]) -> f32 {
    line.iter()
        .map(|&index| spans[index].bbox.y)
        .fold(f32::INFINITY, f32::min)
}

/// The height of the tallest span of `line`.
fn height(spans: &[TextSpan], line: &[usize]) -> f32 {
    line.iter()
        .map(|&index| spans[index].bbox.height)
        .fold(0.0_f32, f32::max)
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
        let read_as_one_run = last - first + 1 == block.len();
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
        if read_as_one_run && (first <= start || first >= paragraph_range.end) {
            return;
        }
        let paragraph: Vec<usize> = rest[paragraph_range]
            .iter()
            .copied()
            .filter(|&index| !self.is_margin_text[index])
            .collect();
        if classify_region(spans, &paragraph) != RegionClass::Prose || has_tab_stop(spans, &paragraph) {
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
        let gutter = distance(&spans[nearest]);
        if !gutter.is_finite() || gutter > self.max_gutter {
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
    /// from the one before it (`continues_paragraph`), reading past margin text
    /// (`is_margin_text`). A span a tab stop past the one before it on its line starts a line of
    /// its own when the two read as columns (`splits_columns`): the first line of a column read
    /// after the column beside it ends on the same baseline. Any other tabbed line stays one line,
    /// so `has_tab_stop` sees its gap.
    fn paragraph(&self, order: &[usize], anchor: usize) -> Option<Range<usize>> {
        let mut lines: Vec<OrderLine> = Vec::new();
        let mut after_tab: Vec<bool> = Vec::new();
        let mut previous: Option<&TextSpan> = None;
        for (slot, &index) in order.iter().enumerate() {
            if self.is_margin_text[index] {
                continue;
            }
            let span = &self.spans[index];
            let on_line = previous.filter(|previous| same_line(previous, span));
            match lines.last_mut() {
                Some(line) if on_line.is_some_and(|previous| !is_tab_stop(previous, span)) => line.push(slot, span),
                _ => {
                    after_tab.push(on_line.is_some());
                    lines.push(OrderLine::new(slot, span));
                }
            }
            previous = Some(span);
        }
        let keep: Vec<bool> = (0..lines.len())
            .map(|at| !after_tab[at] || self.splits_columns(&lines, at))
            .collect();
        let mut joined: Vec<OrderLine> = Vec::with_capacity(lines.len());
        for (line, keep) in lines.into_iter().zip(keep) {
            match joined.last_mut() {
                Some(left) if !keep => left.absorb(line),
                _ => joined.push(line),
            }
        }
        let lines = joined;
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

    /// Whether `lines[at]`, set a tab stop past `lines[at - 1]` on its baseline, and that line read
    /// as the ends of two columns: the left part continues the line above it, the right part runs
    /// on into the line below it, each part's neighbour ends left of the other part, and the line
    /// above the left part is as wide as the right part. A line number or hanging label tabbed off
    /// its text continues the line above within the outdent `continues_paragraph` allows, but that
    /// line reaches over the text beside it, or is a line as short as the label.
    fn splits_columns(&self, lines: &[OrderLine], at: usize) -> bool {
        at >= 2
            && at + 1 < lines.len()
            && self.continues_paragraph(&lines[at - 2], &lines[at - 1])
            && self.continues_paragraph(&lines[at], &lines[at + 1])
            && lines[at - 2].right < lines[at].left
            && lines[at - 1].right < lines[at + 1].left
            && lines[at - 2].right - lines[at - 2].left >= lines[at].right - lines[at].left
    }

    /// Whether `below` continues the paragraph of `above`: it sits no more than `max_step` below
    /// it, starts no deeper than `MAX_CONTINUED_LINE_INDENT_EM` past it and no farther than
    /// `MAX_CONTINUED_LINE_OUTDENT_EM` left of it, and `above` does not end more than
    /// `MAX_LINE_END_SHORTFALL_FRACTION` short of it.
    fn continues_paragraph(&self, above: &OrderLine, below: &OrderLine) -> bool {
        let step = above.baseline - below.baseline;
        step > 0.0
            && step <= self.max_step
            && below.left <= above.left + MAX_CONTINUED_LINE_INDENT_EM * below.em
            && below.left >= above.left - MAX_CONTINUED_LINE_OUTDENT_EM * below.em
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
    super::group_into_lines(spans, &order)
        .iter()
        .any(|line| line_has_tab_stop(spans, line))
}

/// Whether two consecutive spans of `line`, sorted left to right, stand at least
/// `MIN_TAB_STOP_GAP_EM` apart.
fn line_has_tab_stop(spans: &[TextSpan], line: &[usize]) -> bool {
    line.windows(2)
        .any(|pair| is_tab_stop(&spans[pair[0]], &spans[pair[1]]))
}

/// Whether `right`, the span after `left` on a line, stands at least `MIN_TAB_STOP_GAP_EM` from it.
fn is_tab_stop(left: &TextSpan, right: &TextSpan) -> bool {
    right.bbox.left() - left.bbox.right() >= MIN_TAB_STOP_GAP_EM * left.font_size.max(right.font_size)
}

/// `line`, sorted left to right, cut at each tab stop (`is_tab_stop`).
fn split_at_tab_stops(spans: &[TextSpan], line: &[usize]) -> Vec<SpanLine> {
    let mut runs: Vec<SpanLine> = Vec::new();
    for (at, &index) in line.iter().enumerate() {
        match runs.last_mut() {
            Some(run) if !is_tab_stop(&spans[line[at - 1]], &spans[index]) => run.push(index),
            _ => runs.push(vec![index]),
        }
    }
    runs
}

/// The span's upper edge on the page: `bbox.y` is its lower edge in PDF space, where `y` grows
/// up the page.
fn upper_edge(span: &TextSpan) -> f32 {
    span.bbox.y + span.bbox.height
}

#[cfg(test)]
#[path = "margin_notes_tests.rs"]
mod tests;
