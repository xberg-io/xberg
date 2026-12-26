use crate::pdf::hierarchy::SegmentData;

use super::super::lines::segments_need_space;
use super::LineBand;

/// Fewest font sizes, baseline to baseline, between two short entries for the advance to be
/// space between one-line paragraphs: double spacing. Single-spaced short lines, such as an
/// address block, are the lines of one block. ~keep
const LOOSE_ENTRY_MIN_ADVANCE_FONT_FACTOR: f32 = 2.0;
/// Widest a loose entry may be, in its font sizes. A wrapped sentence in a narrow double-spaced
/// column runs wider (about 14 ems or more at 30 characters), where an entry such as a day and
/// its hours does not. ~keep
const LOOSE_ENTRY_MAX_WIDTH_FONT_FACTOR: f32 = 12.0;
/// How much larger, as a multiple of the entries' size, the line directly above a stack must be
/// to be its heading. ~keep
const HEADING_MIN_SIZE_FACTOR: f32 = 1.2;
/// Fewest advances in a row between short entries for them to be a stack: four entries, as the
/// continuation merge's stack of one-line paragraphs needs. ~keep
const SHORT_ENTRY_MIN_STACK_ADVANCES: usize = 3;
/// How far, in font sizes, two entries' left edges may differ and still be one stack.
pub(super) const ALIGNED_LEFT_EDGE_FONT_FACTOR: f32 = 0.5;
/// Points within which two entries are set at one size.
pub(super) const SAME_SIZE_TOLERANCE_PT: f32 = 0.5;
/// Abbreviations, lowercased and without their full stop, that commonly end a name, an address
/// or a list entry, where the full stop closes no sentence. ~keep
const TRAILING_ABBREVIATIONS: [&str; 12] = [
    "ave", "blvd", "co", "corp", "dr", "etc", "inc", "jr", "ltd", "rd", "sr", "st",
];

/// Which advances between `lines` step from one short entry of a stack to the next: at least
/// [`SHORT_ENTRY_MIN_STACK_ADVANCES`] in a row between lines that each open with a capital, end
/// short of any prose measure, share a size and a left edge, and are double-spaced or looser.
/// An advance `at_block_pitch` already reads as the pitch of a block filling its column.
///
/// Without a tighter paragraph on the page, such an advance is the page's leading, so it is
/// never space after, and a run of one-line entries below a heading (opening hours) reads as
/// one paragraph. Only a stack with a heading directly above it counts: without one, a wrapped
/// sentence in a narrow double-spaced column is indistinguishable from entries. Below a
/// heading, a stack [`reads_as_a_sentence`] is left together. ~keep
pub(super) fn short_entry_advances(
    lines: &[LineBand],
    segments: &[SegmentData],
    advances: &[f32],
    at_block_pitch: &[bool],
) -> Vec<bool> {
    let entry = |line: &LineBand| {
        let (first, last) = (&segments[line.first], &segments[line.last]);
        let (left, right) = (first.upright_advance_extent().0, last.upright_advance_extent().1);
        let size = last.font_size;
        let opens_with_capital = first.text.trim_start().chars().next().is_some_and(char::is_uppercase);
        (opens_with_capital
            && size > 0.0
            && left.is_finite()
            && right - left < size * LOOSE_ENTRY_MAX_WIDTH_FONT_FACTOR)
            .then_some((left, size))
    };
    let steps: Vec<bool> = advances
        .iter()
        .enumerate()
        .map(|(index, &advance)| {
            !at_block_pitch[index]
                && entry(&lines[index]).zip(entry(&lines[index + 1])).is_some_and(
                    |((left, size), (next_left, next_size))| {
                        (size - next_size).abs() < SAME_SIZE_TOLERANCE_PT
                            && (left - next_left).abs() <= size * ALIGNED_LEFT_EDGE_FONT_FACTOR
                            && advance >= size * LOOSE_ENTRY_MIN_ADVANCE_FONT_FACTOR
                    },
                )
        })
        .collect();
    let mut stacked = vec![false; steps.len()];
    let mut start = 0;
    while start < steps.len() {
        if !steps[start] {
            start += 1;
            continue;
        }
        let end = steps[start..]
            .iter()
            .position(|step| !step)
            .map_or(steps.len(), |offset| start + offset);
        if end - start >= SHORT_ENTRY_MIN_STACK_ADVANCES
            && heading_above(lines, segments, start)
            && !reads_as_a_sentence(&lines[start..=end], segments)
        {
            stacked[start..end].fill(true);
        }
        start = end;
    }
    stacked
}

/// Whether the line directly above `lines[first]` is set larger than it: a heading.
fn heading_above(lines: &[LineBand], segments: &[SegmentData], first: usize) -> bool {
    let size = segments[lines[first].last].font_size;
    first
        .checked_sub(1)
        .is_some_and(|above| segments[lines[above].last].font_size > size * HEADING_MIN_SIZE_FACTOR)
}

/// Whether `stack` is wrapped prose too narrow for its width to tell it from entries: its last
/// line ends a sentence and not every line does, unless the stack reads as a list of names and
/// the last closes with a full stop. ~keep
fn reads_as_a_sentence(stack: &[LineBand], segments: &[SegmentData]) -> bool {
    let texts: Vec<String> = stack.iter().map(|line| line_text(line, segments)).collect();
    let Some(last) = texts.last() else {
        return false;
    };
    if !ends_a_sentence(last) || texts.iter().all(|text| ends_a_sentence(text)) {
        return false;
    }
    !(ends_with_full_stop(last) && texts.iter().all(|text| reads_as_entry_name(text)))
}

/// Whether every word of `text` starts with an uppercase letter or a non-letter: a name,
/// address or list entry, where a wrapped sentence keeps lowercase words in its lines. ~keep
fn reads_as_entry_name(text: &str) -> bool {
    text.split_whitespace().all(|word| {
        word.chars()
            .find(|character| character.is_alphabetic())
            .is_none_or(|character| character.is_uppercase())
    })
}

/// The text of `line` from left to right: a font change can set its closing punctuation or its
/// last word in a segment of its own. Spacing is judged as for plain text: the extra space that
/// keeps Markdown emphasis flanking would turn `Inc` + italic `.` into `Inc .`. ~keep
pub(super) fn line_text(line: &LineBand, segments: &[SegmentData]) -> String {
    let mut members: Vec<&SegmentData> = line.members.iter().map(|&index| &segments[index]).collect();
    members.sort_by(|a, b| a.upright_advance_extent().0.total_cmp(&b.upright_advance_extent().0));
    let mut text = String::new();
    let mut previous: Option<&SegmentData> = None;
    for segment in members {
        let word = segment.text.trim();
        if word.is_empty() {
            continue;
        }
        if previous.is_some_and(|previous| {
            let plain = |segment: &SegmentData| SegmentData {
                is_bold: false,
                is_italic: false,
                ..segment.clone()
            };
            segments_need_space(&plain(previous), previous.text.trim(), &plain(segment), word)
        }) {
            text.push(' ');
        }
        text.push_str(word);
        previous = Some(segment);
    }
    text
}

/// The last word of `text` without its closing quotes or brackets. ~keep
fn closing_word(text: &str) -> &str {
    text.split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_end_matches(['"', '\'', ')', '\u{201d}', '\u{2019}'])
}

/// Whether `text` closes with a full stop, possibly inside a closing quote or bracket. ~keep
fn ends_with_full_stop(text: &str) -> bool {
    closing_word(text).ends_with('.')
}

/// Whether the last word of `text` closes a sentence. A word with a full stop inside it, such
/// as `p.m.`, or one of [`TRAILING_ABBREVIATIONS`] is an abbreviation. ~keep
fn ends_a_sentence(text: &str) -> bool {
    let word = closing_word(text);
    let ends_with_stop = |stem: &str| {
        let stem = stem.trim_start_matches(['"', '\'', '(', '\u{201c}', '\u{2018}']);
        !stem.contains('.')
            && !TRAILING_ABBREVIATIONS
                .iter()
                .any(|short| stem.eq_ignore_ascii_case(short))
    };
    word.ends_with(['!', '?']) || word.strip_suffix('.').is_some_and(ends_with_stop)
}
