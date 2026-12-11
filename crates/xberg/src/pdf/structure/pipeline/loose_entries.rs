use crate::pdf::hierarchy::SegmentData;

use super::super::constants::SHORT_ENTRY_MAX_WIDTH_FONT_FACTOR;
use super::LineBand;

/// Fewest font sizes, baseline to baseline, between two short entries for the advance to be
/// space between one-line paragraphs: double spacing. Single-spaced short lines, such as an
/// address block, are the lines of one block. ~keep
const LOOSE_ENTRY_MIN_ADVANCE_FONT_FACTOR: f32 = 2.0;
/// Fewest advances in a row between short entries for them to be a stack: four entries, as the
/// continuation merge's stack of one-line paragraphs needs. ~keep
const SHORT_ENTRY_MIN_STACK_ADVANCES: usize = 3;
/// How far, in font sizes, two entries' left edges may differ and still be one stack.
const ALIGNED_LEFT_EDGE_FONT_FACTOR: f32 = 0.5;
/// Points within which two entries are set at one size.
const SAME_SIZE_TOLERANCE_PT: f32 = 0.5;

/// Which advances between `lines` step from one short entry of a stack to the next: at least
/// [`SHORT_ENTRY_MIN_STACK_ADVANCES`] in a row between lines that each open with a capital, end
/// short of any prose measure, share a size and a left edge, and are double-spaced or looser.
/// An advance `at_block_pitch` already reads as the pitch of a block filling its column.
///
/// Without a tighter paragraph on the page, such an advance is the page's leading, so it is
/// never space after, and a run of one-line entries below a heading (opening hours) reads as
/// one paragraph. Double-spaced prose has the same pitch, but its wrapped lines run to the
/// measure of a prose column, far wider than an entry. ~keep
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
            && right - left < size * SHORT_ENTRY_MAX_WIDTH_FONT_FACTOR)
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
        if end - start >= SHORT_ENTRY_MIN_STACK_ADVANCES {
            stacked[start..end].fill(true);
        }
        start = end;
    }
    stacked
}
