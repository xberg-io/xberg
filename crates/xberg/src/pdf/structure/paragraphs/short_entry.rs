use super::super::constants::SHORT_ENTRY_MAX_WIDTH_FONT_FACTOR;
use super::PdfParagraph;

/// Fewest wrapped lines in a one-line paragraph's column that show where the column ends.
const MIN_COLUMN_LINES: usize = 2;
/// How far short of its column's edge, in font sizes, a one-line paragraph must end to be an
/// entry of its own rather than the unfinished start of a paragraph below it.
const SHORT_OF_EDGE_FONT_FACTOR: f32 = 2.0;
/// How far, in font sizes, a wrapped line's left edge may sit from the entry's and still be in
/// its column.
const COLUMN_LEFT_EDGE_FONT_FACTOR: f32 = 2.0;

/// How far, in font sizes, two paragraphs' left edges may differ and still be one stack.
const ALIGNED_LEFT_EDGE_FONT_FACTOR: f32 = 0.5;
/// Points within which two paragraphs are set at one size.
const SAME_SIZE_TOLERANCE_PT: f32 = 0.5;

/// Fewest entries in a stack for it to be a run of one-line paragraphs: two read as a line
/// that goes on below a gap, three at one left edge do not.
const MIN_STACK_ENTRIES: usize = 3;

/// A line of a paragraph that wraps, which ran out of room where it ends: `(left, right)`.
#[derive(Clone, Copy)]
pub(super) struct WrappedLine {
    left: f32,
    right: f32,
}

/// The wrapped lines of the page: every line of a paragraph of two or more lines but its last.
pub(super) fn wrapped_lines(paragraphs: &[PdfParagraph]) -> Vec<WrappedLine> {
    let mut wrapped = Vec::new();
    for paragraph in paragraphs.iter().filter(|paragraph| paragraph.lines.len() >= 2) {
        let lines = &paragraph.lines[..paragraph.lines.len() - 1];
        for line in lines {
            let (Some(first), Some(last)) = (line.segments.first(), line.segments.last()) else {
                continue;
            };
            let (left, right) = (first.upright_advance_extent().0, last.upright_advance_extent().1);
            if left.is_finite() && right.is_finite() {
                wrapped.push(WrappedLine { left, right });
            }
        }
    }
    wrapped
}

/// Whether `paragraph` is one line that ends well short of the column's edge, as the wrapped
/// lines of its own column show it (the widest of them, with at least [`MIN_COLUMN_LINES`]).
/// With fewer wrapped lines in its column, such as entries directly below a heading, it ends
/// short when it is narrower than any prose measure ([`SHORT_ENTRY_MAX_WIDTH_FONT_FACTOR`]).
///
/// A paragraph measured as set apart from the one below it by space after, that ends short of
/// the column, is complete: a line of text that goes on below runs to the edge first. Without
/// this, a run of unpunctuated entries (opening hours, a signature block) reads as one
/// paragraph that was cut by the gap, and is joined again.
fn is_one_line_ending_short_of_its_column(paragraph: &PdfParagraph, wrapped: &[WrappedLine]) -> bool {
    let [line] = paragraph.lines.as_slice() else {
        return false;
    };
    let (Some(first), Some(last)) = (line.segments.first(), line.segments.last()) else {
        return false;
    };
    let size = paragraph.dominant_font_size;
    let (left, right) = (first.upright_advance_extent().0, last.upright_advance_extent().1);
    let in_column: Vec<f32> = wrapped
        .iter()
        .filter(|candidate| (candidate.left - left).abs() <= size * COLUMN_LEFT_EDGE_FONT_FACTOR)
        .map(|candidate| candidate.right)
        .collect();
    if !right.is_finite() {
        return false;
    }
    if in_column.len() < MIN_COLUMN_LINES {
        return right - left < size * SHORT_ENTRY_MAX_WIDTH_FONT_FACTOR;
    }
    let edge = in_column.into_iter().fold(f32::NEG_INFINITY, f32::max);
    right < edge - size * SHORT_OF_EDGE_FONT_FACTOR
}

/// Whether `next` opens with a capital at the size and left edge of `current`: the next entry
/// of a stack, not text that goes on from the line above or a line set apart from it.
fn opens_below_aligned(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    let left_of = |paragraph: &PdfParagraph| {
        paragraph
            .lines
            .first()
            .and_then(|line| line.segments.first())
            .map(|segment| segment.upright_advance_extent().0)
    };
    let opens_with_capital = next
        .lines
        .first()
        .and_then(|line| line.segments.first())
        .and_then(|segment| segment.text.trim_start().chars().next())
        .is_some_and(char::is_uppercase);
    let size = current.dominant_font_size;
    opens_with_capital
        && (size - next.dominant_font_size).abs() < SAME_SIZE_TOLERANCE_PT
        && left_of(current)
            .zip(left_of(next))
            .is_some_and(|(left, next_left)| (left - next_left).abs() <= size * ALIGNED_LEFT_EDGE_FONT_FACTOR)
}

/// For each paragraph, whether it ends a stack entry that the paragraph after it does not
/// continue: one of at least [`MIN_STACK_ENTRIES`] one-line paragraphs in a row, each ending
/// short of its column and followed by a capitalised paragraph at its size and left edge.
pub(super) fn entries_not_continued(paragraphs: &[PdfParagraph], wrapped: &[WrappedLine]) -> Vec<bool> {
    let links: Vec<bool> = paragraphs
        .iter()
        .enumerate()
        .map(|(index, paragraph)| {
            paragraphs.get(index + 1).is_some_and(|next| {
                is_one_line_ending_short_of_its_column(paragraph, wrapped) && opens_below_aligned(paragraph, next)
            })
        })
        .collect();
    let mut stacked = vec![false; paragraphs.len()];
    let mut start = 0;
    while start < links.len() {
        if !links[start] {
            start += 1;
            continue;
        }
        let end = links[start..]
            .iter()
            .position(|link| !link)
            .map_or(links.len(), |offset| start + offset);
        if end - start >= MIN_STACK_ENTRIES {
            stacked[start..end].fill(true);
        }
        start = end;
    }
    stacked
}

/// How much wider than the line pitch of the paragraph below the gap above it must be, for a line
/// over the gap to stand apart from it.
pub(in crate::pdf::structure) const APART_PITCH_FACTOR: f32 = 1.4;
/// How far right of the paragraph below, in font sizes, a line must start to be set apart: a
/// first-line indent is narrower.
pub(in crate::pdf::structure) const APART_INDENT_FONT_FACTOR: f32 = 5.0;
/// How much narrower than the line below, as a share of its width, the short line must be for
/// its indented gap to set it apart rather than split a normal line before a subscript.
pub(in crate::pdf::structure) const APART_SHORT_LINE_WIDTH_FACTOR: f32 = 0.75;
/// Average advance of a character, in font sizes.
const AVERAGE_CHAR_WIDTH_EM: f32 = 0.5;

/// Whether `current` is one line set apart above the paragraph `next`, such as a title that is not
/// marked as one, and not text that `next` goes on with.
///
/// The gap above `next` is clearly wider than its own line pitch. A line that goes on below ends
/// where the next word does not fit and starts at the column's left edge or a first-line indent.
/// This one starts far right of that edge, or leaves room for the first word of `next` (#5160).
pub(super) fn line_stands_apart(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    if detached_numbered_heading(current, next) {
        return true;
    }
    let ([line], [first, second, ..]) = (current.lines.as_slice(), next.lines.as_slice()) else {
        return false;
    };
    let (Some(baseline), Some(first_baseline), Some(second_baseline)) =
        (line.baseline_y, first.baseline_y, second.baseline_y)
    else {
        return false;
    };
    let extent = |line: &super::super::types::PdfLine| {
        let left = line.segments.first()?.upright_advance_extent().0;
        let right = line.segments.last()?.upright_advance_extent().1;
        (left.is_finite() && right.is_finite()).then_some((left, right))
    };
    let (Some((left, right)), Some((_, first_right)), Some((next_left, second_right))) =
        (extent(line), extent(first), extent(second))
    else {
        return false;
    };
    let Some(word) = first
        .segments
        .first()
        .and_then(|segment| segment.text.split_whitespace().next())
    else {
        return false;
    };
    let pitch = first_baseline - second_baseline;
    let size = next.dominant_font_size;
    let word_width = size * (AVERAGE_CHAR_WIDTH_EM * word.chars().count() as f32 + SHORT_OF_EDGE_FONT_FACTOR);
    let line_words: usize = line
        .segments
        .iter()
        .map(|segment| segment.text.split_whitespace().count())
        .sum();
    let line_has_letter = line
        .segments
        .iter()
        .any(|segment| segment.text.chars().any(char::is_alphabetic));
    let next_opens_with_letter = word.chars().next().is_some_and(char::is_alphabetic);
    let line_size = line
        .segments
        .iter()
        .find(|segment| !segment.text.trim().is_empty())
        .map(|segment| segment.font_size);
    let line_single_size = line_size.is_some_and(|size| {
        line.segments
            .iter()
            .filter(|segment| !segment.text.trim().is_empty())
            .all(|segment| (segment.font_size - size).abs() <= SAME_SIZE_TOLERANCE_PT)
    });
    let line_has_phrase = line
        .segments
        .iter()
        .flat_map(|segment| segment.text.split_whitespace())
        .filter(|word| word.chars().any(char::is_alphabetic))
        .take(2)
        .count()
        == 2;
    pitch > 0.0
        && baseline - first_baseline >= pitch * APART_PITCH_FACTOR
        && line_words >= 2
        && line_has_letter
        && next_opens_with_letter
        && (line_single_size || line_has_phrase)
        && (left - next_left >= size * APART_INDENT_FONT_FACTOR || right + word_width <= first_right.max(second_right))
}

/// A one-line running heading can end in a separately set folio. With only one
/// line below it there is no body pitch to measure. Require independent evidence
/// from the heading's typography and the forward gap and inset before separating
/// it. A numeral alone or a normal aligned continuation is insufficient.
fn detached_numbered_heading(current: &PdfParagraph, next: &PdfParagraph) -> bool {
    let ([heading], [body]) = (current.lines.as_slice(), next.lines.as_slice()) else {
        return false;
    };
    if current.is_formula || next.is_formula || current.is_code_block || next.is_code_block {
        return false;
    }
    let size = next.dominant_font_size;
    let heading_size = current.dominant_font_size;
    if !size.is_finite() || size <= 0.0 || !heading_size.is_finite() || (heading_size - size).abs() > size * 0.1 {
        return false;
    }
    let (Some(heading_y), Some(body_y)) = (heading.baseline_y, body.baseline_y) else {
        return false;
    };
    let mut segments = heading
        .segments
        .iter()
        .filter(|segment| !segment.text.trim().is_empty());
    let Some(first) = segments.next() else {
        return false;
    };
    let Some(last) = segments.next_back() else {
        return false;
    };
    let numeral = last.text.trim();
    if numeral.is_empty()
        || !numeral.chars().all(|c| c.is_ascii_digit())
        || !first.font_size.is_finite()
        || !last.font_size.is_finite()
        || (first.font_size - last.font_size).abs() <= SAME_SIZE_TOLERANCE_PT
    {
        return false;
    }
    // Require a word phrase before the numeral, with no mathematical operators.
    let mut phrase_words = 0usize;
    let mut previous = first;
    for segment in std::iter::once(first).chain(segments) {
        for word in segment.text.split_whitespace() {
            if !word.chars().all(char::is_alphabetic) {
                return false;
            }
            phrase_words += 1;
        }
        previous = segment;
    }
    if phrase_words < 2 {
        return false;
    }
    let (heading_left, previous_right, numeral_left) = (
        first.upright_advance_extent().0,
        previous.upright_advance_extent().1,
        last.upright_advance_extent().0,
    );
    let Some(body_first) = body.segments.iter().find(|segment| !segment.text.trim().is_empty()) else {
        return false;
    };
    if !body_first
        .text
        .trim_start()
        .chars()
        .next()
        .is_some_and(char::is_alphabetic)
    {
        return false;
    }
    let body_left = body_first.upright_advance_extent().0;
    let gap = heading_y - body_y;
    [heading_left, previous_right, numeral_left, body_left, gap]
        .into_iter()
        .all(f32::is_finite)
        && numeral_left - previous_right > SAME_SIZE_TOLERANCE_PT
        && gap > size * 1.5
        && gap < size * 2.0
        && heading_left - body_left > size
}
