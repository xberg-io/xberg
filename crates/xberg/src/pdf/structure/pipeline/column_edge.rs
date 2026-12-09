use std::ops::RangeInclusive;

use super::LineBand;

/// How far past a loose run's left edge, as a multiple of the width its widest line reaches,
/// a paragraph's wrapped line may end and still be in the run's column.
///
/// A line ending more than the run's own width past its widest line reaches into where the next
/// column would start, as one set across two columns at shared baselines does. Its end would
/// otherwise confirm an edge wider than the run's column, and the run's lines would not fill
/// it. A run that does fill its column reaches close to the edge, so its column ends well
/// inside the bound; lines all at most half the column wide do not fill it anyway. ~keep
const COLUMN_EDGE_MAX_END_RUN_WIDTH_FACTOR: f32 = 2.0;

/// How far, as a multiple of the median line height, a paragraph may sit above or below a
/// loose run, baseline to baseline, and still show where the run's column ends.
///
/// Six line heights reach the paragraph next to the run across a heading or a blank line. A
/// paragraph further down the page that shares the run's left margin may be in another
/// column of the same margin, and its lines ending where the run's do is a coincidence. ~keep
const COLUMN_EDGE_MAX_DISTANCE_HEIGHT_FACTOR: f32 = 6.0;

/// The wrapped lines among `continued`, each continued by the line below it, that are in the
/// column of the loose run of `lines` in `run`, which starts at `run_left`: lines ending inside
/// the run's column, of paragraphs (a stretch of consecutive wrapped lines and the line ending
/// it) with some line within the vertical bound of the run.
///
/// The distance bound keeps or drops a paragraph whole: dropping only its far lines could leave
/// its near lines to confirm a narrower edge than the one its far lines show. A line ending
/// past the column is not in it, so dropping only that line leaves no narrower edge; a line
/// without a finite end sets no edge and is kept for the edge search to pass over.
pub(super) fn wrapped_lines_in_run_column(
    continued: &[usize],
    run: RangeInclusive<usize>,
    lines: &[LineBand],
    run_left: f32,
    right_of: impl Fn(usize) -> f32,
    median_height: f32,
) -> Vec<usize> {
    let run_right = run.clone().map(&right_of).fold(f32::NEG_INFINITY, f32::max);
    let column_end = run_left + (run_right - run_left) * COLUMN_EDGE_MAX_END_RUN_WIDTH_FACTOR;
    let in_column = |index: usize| {
        let end = right_of(index);
        !end.is_finite() || end <= column_end
    };
    let run_top = lines[*run.start()].anchor_y;
    let run_bottom = lines[*run.end()].anchor_y;
    let max_distance = median_height * COLUMN_EDGE_MAX_DISTANCE_HEIGHT_FACTOR;
    continued
        .chunk_by(|&above, &below| below == above + 1)
        .filter(|paragraph| {
            let first = paragraph[0];
            let last = paragraph[paragraph.len() - 1] + 1;
            (lines[last].anchor_y - run_top).max(run_bottom - lines[first].anchor_y) <= max_distance
        })
        .flat_map(|paragraph| paragraph.iter().copied().filter(|&index| in_column(index)))
        .collect()
}
