//! Marks the line that ends its paragraph: it ends in an end mark, and the room left on it held the next
//! line's first word with half a font size to spare. A row of a grid also ends at its line, and so does
//! each entry of a list: a run of short lines that all end in an end mark, or a whole paragraph of very short
//! lines that end in commas or in no mark. A list may go on in the next column.
//! The paragraph keeps its lines. The paragraph line join prints the break where it prints a space.

use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::assembly::line_last_word;
use crate::pdf::structure::paragraphs::text_ends_sentence;

use super::loose_entries::{ALIGNED_LEFT_EDGE_FONT_FACTOR, SAME_SIZE_TOLERANCE_PT};
use super::{
    HEADING_WRAP_INTERWORD_SPACE_FONT_FACTOR, LineEnd, PdfLine, PdfParagraph, estimated_leading_word_width,
    page_column_corridor,
};

/// Marks that close a quotation or a bracket, and may trail a sentence end.
const CLOSERS: &[char] = &[')', ']', '}', '"', '\'', '\u{201d}', '\u{2019}', '\u{bb}', '\u{203a}'];

/// Marks that belong to the word before them and never start a paragraph.
const TRAILING_MARKS: &[char] = &['.', ',', ';', ':', '!', '?', '%', '\u{2026}', '\u{3001}', '\u{3002}'];

/// The lines above and below a line that are read for the right edge of its region. More than a printed
/// column holds, so only a generated page reaches it; without it the pass is quadratic in the lines of a page.
const REGION_REACH_LINES: usize = 500;

/// Room, in font sizes, that must stay free after the next line's first word. Ragged prose breaks a line
/// that would have held one more word by less than this; past it, such lines are rare.
const SPARE_ROOM_FONT_FACTOR: f32 = 0.5;

/// Gap, in font sizes, that sets one cell of a row apart from the next. Word spaces, even stretched ones,
/// stay under it.
const CELL_GAP_FONT_FACTOR: f32 = 2.0;

/// Cells that make a line a grid row. Two are a label and its value, which may wrap.
const MIN_GRID_CELLS: usize = 3;

/// Consecutive short lines ending in an end mark that make a list. Prose rarely ends a sentence at the end
/// of this many lines in a row.
const LIST_RUN_LINES: usize = 4;

/// Widest line, in font sizes, that counts as an entry of a list.
const LIST_LINE_MAX_FONT_FACTOR: f32 = 20.0;

/// Lines that make a list whose entries end in commas or in no mark.
const BARE_LIST_LINES: usize = 5;

/// Widest entry, in font sizes, of such a list. Without end marks only very short lines tell it from prose.
const BARE_LIST_LINE_MAX_FONT_FACTOR: f32 = 12.0;

/// Lines of such a list that must have held the next line's first word. Prose that wraps at its measure
/// holds it on none; one can be an unbreakable run that was measured only up to its first space.
const BARE_LIST_HELD_WORDS: usize = 2;

/// Marks that separate the entries of a list without ending a sentence.
const COMMAS: &[char] = &[',', '\u{3001}', '\u{ff0c}'];

/// Where a line lies, in its upright frame.
#[derive(Clone, Copy)]
struct Row<'a> {
    left: f32,
    right: f32,
    size: f32,
    first: &'a SegmentData,
}

/// The side of the page's column corridor a line lies on.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Right,
    Across,
}

/// One line of the page with the facts the room test reads.
struct Flat<'a> {
    row: Option<Row<'a>>,
    side: Side,
    plain: bool,
}

fn row(line: &PdfLine) -> Option<Row<'_>> {
    let holds_text = |segment: &&SegmentData| !segment.text.trim().is_empty();
    let first = line.segments.iter().find(holds_text)?;
    let last = line.segments.iter().rfind(holds_text)?;
    if !first.is_unrotated() || !last.is_unrotated() {
        return None;
    }
    let left = first.upright_advance_extent().0;
    let right = last.upright_advance_extent().1;
    (left.is_finite() && right.is_finite() && last.font_size.is_finite() && last.font_size > 0.0).then_some(Row {
        left,
        right,
        size: last.font_size,
        first,
    })
}

/// Whether two lines share a left edge and a font size, the way the lines of one column of entries do.
fn aligned(a: &Row<'_>, b: &Row<'_>) -> bool {
    (a.size - b.size).abs() <= SAME_SIZE_TOLERANCE_PT
        && (a.left - b.left).abs() <= a.size * ALIGNED_LEFT_EDGE_FONT_FACTOR
}

fn side_of(corridor: Option<(f32, f32)>, line: &Row<'_>) -> Side {
    match corridor {
        None => Side::Left,
        Some((corridor_left, _)) if line.right <= corridor_left => Side::Left,
        Some((_, corridor_right)) if line.left >= corridor_right => Side::Right,
        Some(_) => Side::Across,
    }
}

/// The column corridor of the page, read from the extents of all its lines.
fn corridor_of(paragraphs: &[PdfParagraph]) -> Option<(f32, f32)> {
    let extents: Vec<SegmentData> = paragraphs
        .iter()
        .flat_map(|paragraph| paragraph.lines.iter())
        .filter_map(|line| {
            let line = row(line)?;
            let mut stand_in = line.first.clone();
            stand_in.x = line.left;
            stand_in.width = line.right - line.left;
            Some(stand_in)
        })
        .collect();
    page_column_corridor(&extents)
}

/// Whether a paragraph is running text: not a heading, list item, code, formula, furniture or OCR text.
fn is_plain(paragraph: &PdfParagraph) -> bool {
    paragraph.heading_level.is_none()
        && !paragraph.is_list_item
        && !paragraph.is_code_block
        && !paragraph.is_formula
        && !paragraph.is_page_furniture
        && paragraph.ocr_source_spans.is_empty()
}

/// The widest right edge among the lines that `walk` reaches on the same side, aligned with `prev`.
/// The walk stops at a line with no position, at a plain line that is not in the column, and after
/// `REGION_REACH_LINES` lines.
fn reach<'a, 'b: 'a>(walk: impl Iterator<Item = &'a Flat<'b>>, prev: &Row<'_>, side: Side) -> f32 {
    let mut edge = prev.right;
    for other in walk.take(REGION_REACH_LINES) {
        let Some(other_row) = &other.row else { break };
        if other.side == side && aligned(prev, other_row) {
            edge = edge.max(other_row.right);
        } else if other.plain {
            break;
        }
    }
    edge
}

/// The right edge of the paragraph region that line `at` sits in: the contiguous lines that share its
/// left edge and size, on its side of the corridor.
fn region_edge(flat: &[Flat<'_>], at: usize, prev: &Row<'_>, side: Side) -> f32 {
    let before = reach(flat[..at].iter().rev(), prev, side);
    let after = reach(flat[at + 1..].iter(), prev, side);
    before.max(after)
}

/// Whether the room left on `prev` held the first word of `next`, one space and `spare` font sizes more.
/// The word and the space come from the glyph advances when the segment holds them, else from the
/// segment's mean character width.
fn room_left(prev: &Row<'_>, next: &Row<'_>, edge: f32, spare: f32) -> bool {
    let room = edge - prev.right - spare * prev.size;
    match next.first.leading_word_advance() {
        Some((word, space)) => room >= word + space,
        None => estimated_leading_word_width(next.first)
            .is_some_and(|word| room >= word + HEADING_WRAP_INTERWORD_SPACE_FONT_FACTOR * prev.size.max(1.0)),
    }
}

/// Whether `line` opens with a mark that belongs to the word before it, or holds no letter or digit.
fn starts_with_closing_mark(line: &PdfLine) -> bool {
    let first = line
        .segments
        .iter()
        .flat_map(|segment| segment.text.chars())
        .find(|ch| !ch.is_whitespace());
    let only_marks = !line
        .segments
        .iter()
        .any(|segment| segment.text.chars().any(char::is_alphanumeric));
    only_marks || first.is_some_and(|ch| TRAILING_MARKS.contains(&ch) || CLOSERS.contains(&ch))
}

/// Whether the last word of `line` carries an end mark, read before any marks that close a quotation or a
/// bracket. Room alone does not end a line: prose that is not set line by line leaves room inside a sentence.
fn ends_with_end_mark(line: &PdfLine) -> bool {
    line_last_word(line).is_some_and(|(word, _)| text_ends_sentence(word.trim_end().trim_end_matches(CLOSERS)))
}

/// The left edge of each run of `line` that a cell gap sets apart from the run before it.
fn cell_starts(line: &PdfLine) -> Vec<f32> {
    let mut starts = Vec::new();
    let mut end = f32::NEG_INFINITY;
    for segment in line.segments.iter().filter(|segment| !segment.text.trim().is_empty()) {
        let (left, right) = segment.upright_advance_extent();
        if left - end > segment.font_size * CELL_GAP_FONT_FACTOR {
            starts.push(left);
        }
        end = end.max(right);
    }
    starts
}

/// Whether two lines are rows of one grid: the same number of cells, each starting at the same place.
/// The rows of a table without rules read as one sentence when the paragraph join puts a space between them.
fn are_grid_rows(line: &PdfLine, following: &PdfLine) -> bool {
    let starts = cell_starts(line);
    if starts.len() < MIN_GRID_CELLS {
        return false;
    }
    let next_starts = cell_starts(following);
    let reach = line.dominant_font_size * ALIGNED_LEFT_EDGE_FONT_FACTOR;
    starts.len() == next_starts.len() && starts.iter().zip(&next_starts).all(|(a, b)| (a - b).abs() <= reach)
}

/// Whether the line `at` of the page ends hard before the line after it.
fn ends_hard(flat: &[Flat<'_>], at: usize, line: &PdfLine, following: &PdfLine) -> bool {
    let (Some(prev), Some(next)) = (&flat[at].row, &flat[at + 1].row) else {
        return false;
    };
    let side = flat[at].side;
    if side == Side::Across || side != flat[at + 1].side || !aligned(prev, next) {
        return false;
    }
    ends_with_end_mark(line)
        && !starts_with_closing_mark(following)
        && room_left(prev, next, region_edge(flat, at, prev, side), SPARE_ROOM_FONT_FACTOR)
}

/// Whether `line` can be an entry of a list: short, and printed up to an end mark. The end mark of a line
/// that was printed up to a hyphen inside a word comes from the next line.
fn is_list_entry(flat: &Flat<'_>, line: &PdfLine) -> bool {
    flat.row
        .is_some_and(|row| row.right - row.left <= row.size * LIST_LINE_MAX_FONT_FACTOR)
        && line.end != LineEnd::InsideWord
        && ends_with_end_mark(line)
}

/// Whether `next` is at the head of the column to the right of the one that `prev` is in.
fn in_next_column(prev: &Row<'_>, next: &Row<'_>) -> bool {
    (prev.size - next.size).abs() <= SAME_SIZE_TOLERANCE_PT
        && next.left > prev.right
        && next.first.upright_baseline() > prev.first.upright_baseline() + prev.size
}

/// Whether the line after `at` carries on a list: in the same column, or at the head of the next one.
fn follows_in_list(flat: &[Flat<'_>], at: usize, following: &PdfLine) -> bool {
    let (Some(prev), Some(next)) = (&flat[at].row, &flat[at + 1].row) else {
        return false;
    };
    let (side, next_side) = (flat[at].side, flat[at + 1].side);
    side != Side::Across
        && next_side != Side::Across
        && ((side == next_side && aligned(prev, next)) || in_next_column(prev, next))
        && !starts_with_closing_mark(following)
}

/// Whether line `at` held the first word of the line under it, with no room to spare.
fn held_next_word(flat: &[Flat<'_>], at: usize) -> bool {
    let (Some(prev), Some(next)) = (&flat[at].row, &flat[at + 1].row) else {
        return false;
    };
    let side = flat[at].side;
    aligned(prev, next) && room_left(prev, next, region_edge(flat, at, prev, side), 0.0)
}

fn ends_with_comma(line: &PdfLine) -> bool {
    line_last_word(line).is_some_and(|(word, _)| word.trim_end().ends_with(COMMAS))
}

/// Whether `line` can be an entry of a list without end marks: very short, holding a letter, and not
/// broken at a hyphen.
fn is_bare_entry(flat: &Flat<'_>, line: &PdfLine) -> bool {
    flat.row
        .is_some_and(|row| row.right - row.left <= row.size * BARE_LIST_LINE_MAX_FONT_FACTOR)
        && line.end != LineEnd::InsideWord
        && line
            .segments
            .iter()
            .any(|segment| segment.text.chars().any(char::is_alphabetic))
        && line_last_word(line).is_some_and(|(word, _)| !word.trim_end().ends_with('-'))
}

/// Whether the whole paragraph is a list whose entries all end in a comma, or all in no mark. The last
/// entry may close the list with any mark. `flat[offset]` is its first line.
///
/// Only a whole paragraph counts: a run of short unmarked lines inside one is as likely a part of a
/// sentence.
fn is_bare_list(flat: &[Flat<'_>], offset: usize, lines: &[PdfLine]) -> bool {
    if lines.len() < BARE_LIST_LINES {
        return false;
    }
    let breaks = lines.len() - 1;
    let commas = ends_with_comma(&lines[0]);
    lines
        .iter()
        .enumerate()
        .all(|(at, line)| is_bare_entry(&flat[offset + at], line))
        && lines[..breaks]
            .iter()
            .all(|line| ends_with_comma(line) == commas && !ends_with_end_mark(line))
        && (0..breaks).all(|at| follows_in_list(flat, offset + at, &lines[at + 1]))
        && (0..breaks).filter(|&at| held_next_word(flat, offset + at)).count() >= BARE_LIST_HELD_WORDS
}

/// A short unmarked block with one upright, descending column of rows.
struct Panel<'a> {
    rows: &'a [Flat<'a>],
    left: f32,
    right: f32,
}

fn compact_panel<'a>(paragraph: &PdfParagraph, rows: &'a [Flat<'a>]) -> Option<Panel<'a>> {
    if !is_plain(paragraph) || rows.len() < BARE_LIST_LINES {
        return None;
    }
    let first = rows.first()?.row?;
    let mut above = f32::INFINITY;
    let mut left = first.left;
    let mut right = first.right;
    for (flat, line) in rows.iter().zip(&paragraph.lines) {
        let row = flat.row?;
        let baseline = row.first.upright_baseline();
        if !baseline.is_finite()
            || baseline >= above
            || !aligned(&first, &row)
            || row.right <= row.left
            || !is_bare_entry(flat, line)
            || starts_with_closing_mark(line)
            || ends_with_comma(line)
            || ends_with_end_mark(line)
        {
            return None;
        }
        above = baseline;
        left = left.min(row.left);
        right = right.max(row.right);
    }
    Some(Panel { rows, left, right })
}

/// Adjacent paragraphs with matching rows on either side of a clear gap are independent panels.
fn are_paired_panels(a: &Panel<'_>, b: &Panel<'_>) -> bool {
    let (left, right) = if a.left <= b.left { (a, b) } else { (b, a) };
    let gap = right.left - left.right;
    if left.rows.len().abs_diff(right.rows.len()) > 1 {
        return false;
    }
    left.rows.iter().zip(right.rows).all(|(left, right)| {
        let (Some(left), Some(right)) = (left.row, right.row) else {
            return false;
        };
        let size = left.size.max(right.size);
        gap >= size * CELL_GAP_FONT_FACTOR
            && (left.size - right.size).abs() <= SAME_SIZE_TOLERANCE_PT
            && left.first.is_bold == right.first.is_bold
            && left.first.is_italic == right.first.is_italic
            && (left.first.upright_baseline() - right.first.upright_baseline()).abs() <= size * 0.5
    })
}

/// The lines of a paragraph that end hard as entries of a list. `flat[offset]` is its first line.
///
/// A list set alone has no wider line to show free room, so the half font size that `ends_hard` asks for
/// is not there. A run of `LIST_RUN_LINES` entries stands in for it: one line of the run that held the next
/// word at all shows the lines were not filled. Each break follows an end mark, which can still be the stop
/// of an abbreviation or a semicolon inside a sentence.
/// Entries that end in commas or in no mark need the stricter test of `is_bare_list`.
fn list_ends(flat: &[Flat<'_>], offset: usize, lines: &[PdfLine], paired_panel: bool) -> Vec<usize> {
    if !paired_panel && is_bare_list(flat, offset, lines) {
        return (0..lines.len() - 1).collect();
    }
    let mut ends = Vec::new();
    let mut start = 0;
    while start + 1 < lines.len() {
        let mut last = start;
        while last + 1 < lines.len()
            && follows_in_list(flat, offset + last, &lines[last + 1])
            && is_list_entry(&flat[offset + last], &lines[last])
            && is_list_entry(&flat[offset + last + 1], &lines[last + 1])
        {
            last += 1;
        }
        if last - start + 1 >= LIST_RUN_LINES && (start..last).any(|at| held_next_word(flat, offset + at)) {
            ends.extend(start..last);
        }
        start = last + 1;
    }
    ends
}

/// Marks each line of a plain paragraph that ends hard before the next line of the same paragraph, and each
/// entry of a list in it. A line
/// that was printed up to a hyphen inside a word never does: its last word, and any end mark on it, come
/// from the next line.
pub(super) fn mark_hard_ends(paragraphs: &mut [PdfParagraph]) {
    let corridor = corridor_of(paragraphs);
    let flat: Vec<Flat<'_>> = paragraphs
        .iter()
        .flat_map(|paragraph| {
            let plain = is_plain(paragraph);
            paragraph.lines.iter().map(move |line| (plain, line))
        })
        .map(|(plain, line)| {
            let row = row(line);
            let side = row.as_ref().map_or(Side::Across, |row| side_of(corridor, row));
            Flat { row, side, plain }
        })
        .collect();
    let mut panel_offset = 0;
    let panels: Vec<_> = paragraphs
        .iter()
        .map(|paragraph| {
            let start = panel_offset;
            panel_offset += paragraph.lines.len();
            compact_panel(paragraph, &flat[start..panel_offset])
        })
        .collect();
    let mut paired = vec![false; panels.len()];
    for (index, adjacent) in panels.windows(2).enumerate() {
        if let [Some(a), Some(b)] = adjacent
            && are_paired_panels(a, b)
        {
            paired[index..index + 2].fill(true);
        }
    }

    let mut marks: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0;
    for (index, paragraph) in paragraphs.iter().enumerate() {
        if is_plain(paragraph) {
            for at in 0..paragraph.lines.len().saturating_sub(1) {
                let (line, following) = (&paragraph.lines[at], &paragraph.lines[at + 1]);
                if line.end != LineEnd::InsideWord
                    && (are_grid_rows(line, following) || ends_hard(&flat, offset + at, line, following))
                {
                    marks.push((index, at));
                }
            }
            marks.extend(
                list_ends(&flat, offset, &paragraph.lines, paired[index])
                    .into_iter()
                    .map(|at| (index, at)),
            );
        }
        offset += paragraph.lines.len();
    }
    drop(flat);
    for (index, at) in marks {
        paragraphs[index].lines[at].end = LineEnd::Hard;
    }
}
