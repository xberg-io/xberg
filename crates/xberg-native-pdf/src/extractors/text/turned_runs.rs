//! Turned runs: spans that continue one another's pen along a baseline that is not upright.
//!
//! A run is read in its own frame. Its spans are found here; `merge_adjacent_spans` folds them
//! along the run's baseline with the fold upright text uses. ~keep

use std::cmp::Ordering;
use std::ops::RangeInclusive;

use super::*;

/// How far apart across the line two spans of one line can sit, in points. The page fold and the
/// run test share it, so a run joins exactly the spans the fold would call one line. ~keep
pub(super) const SAME_LINE_TOLERANCE_PT: f32 = 1.0;

/// A turned span that starts within this share of its font size of the pen the span before it
/// left starts at that pen. The turn into the run's frame moves an abutting glyph by the rounding
/// of the matrix that drew it, which is far less than any word gap. ~keep
pub(super) const PEN_TOLERANCE_EM: f32 = 0.01;

/// How far across a turned piece, in its font size, another span can start and still sit on
/// the piece's line. A subscript hangs about a quarter of an em below the baseline and a
/// superscript rises about half an em above it; a span farther off is another line. ~keep
const INSIDE_LINE_EM: f32 = 1.5;

/// How far, in degrees, a span can turn away from a piece of a run and still be drawn at the
/// piece's angle. Two glyphs set on one baseline differ by the rounding of their matrices only. ~keep
const SAME_TURN_DEGREES: f32 = 1.0;

/// The marks of a span the fold reads by page position, taken before a run moves the span. ~keep
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FoldMarks {
    /// The span starts where the previous `TJ` array left the pen (`pen_continuations`).
    pub(super) continues_pen: bool,
    /// The span is OCR-layer text (`ocr_layer_spans`).
    pub(super) ocr_layer: bool,
    /// The span is nonpainting Form text, which does not establish a kerned visible word.
    pub(super) nonpainting_form: bool,
}

/// The page origin and rotation of one span of a run, with its distance along the run's
/// baseline from the run's first span. ~keep
#[derive(Clone, Copy, Debug)]
pub(super) struct RunAnchor {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) rotation_degrees: f32,
    pub(super) along: f32,
}

impl RunAnchor {
    pub(super) fn of(span: &TextSpan, along: f32) -> Self {
        Self {
            x: span.bbox.x,
            y: span.bbox.y,
            rotation_degrees: span.rotation_degrees,
            along,
        }
    }

    /// The origin of `next` relative to this origin, in this span's frame: the distance along its
    /// baseline and the distance across it. ~keep
    pub(super) fn offset_to(&self, next: &TextSpan) -> (f32, f32) {
        let (sin, cos) = self.rotation_degrees.to_radians().sin_cos();
        let (dx, dy) = (next.bbox.x - self.x, next.bbox.y - self.y);
        (dx * cos + dy * sin, dy * cos - dx * sin)
    }
}

/// The anchors of a run ordered by their distance along it, so the anchor nearest a joined span
/// is found without reading them all. ~keep
pub(super) struct AnchorsAlong<'anchors> {
    anchors: &'anchors [RunAnchor],
    /// Positions in `anchors` by distance, equal distances in the order of the run; `None` when a
    /// distance is not finite and so has no order.
    order: Option<Vec<usize>>,
}

impl<'anchors> AnchorsAlong<'anchors> {
    pub(super) fn new(anchors: &'anchors [RunAnchor]) -> Self {
        let order = anchors.iter().all(|anchor| anchor.along.is_finite()).then(|| {
            let mut order: Vec<usize> = (0..anchors.len()).collect();
            // Not `total_cmp`: -0.0 and 0.0 are one distance and keep the order of the run. ~keep
            order.sort_by(|&left, &right| {
                anchors[left]
                    .along
                    .partial_cmp(&anchors[right].along)
                    .unwrap_or(Ordering::Equal)
            });
            order
        });
        Self { anchors, order }
    }

    /// The anchor nearest to `along`, the first of the run among equally near ones.
    pub(super) fn nearest(&self, along: f32) -> Option<&'anchors RunAnchor> {
        let distance = |position: usize| (self.along_of(position) - along).abs();
        let nearer = |left: &usize, right: &usize| {
            distance(*left)
                .total_cmp(&distance(*right))
                .then_with(|| left.cmp(right))
        };
        let position = match &self.order {
            Some(order) if along.is_finite() => {
                let after = order.partition_point(|&position| self.along_of(position) < along);
                let before = after.checked_sub(1).map(|last| {
                    let below = self.along_of(order[last]);
                    order[order.partition_point(|&position| self.along_of(position) < below)]
                });
                [before, order.get(after).copied()].into_iter().flatten().min_by(nearer)
            }
            _ => (0..self.anchors.len()).min_by(nearer),
        };
        position.map(|position| &self.anchors[position])
    }

    fn along_of(&self, position: usize) -> f32 {
        #[cfg(test)]
        ANCHOR_READS.with(|reads| reads.set(reads.get() + 1));
        self.anchors[position].along
    }
}

#[cfg(test)]
thread_local! {
    static ANCHOR_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The turned runs of `spans`, as index lists in content order.
///
/// A span continues the span drawn before it when it continues that span's pen: a `TJ` array left
/// the pen where it starts (`marks`), or, in the previous span's frame, it starts on its baseline
/// (within [`SAME_LINE_TOLERANCE_PT`]) and within [`PEN_TOLERANCE_EM`] of its end. Two separate
/// placements, such as an axis title and a tick label, never join, whatever their gap. The frame
/// of each span is its own, so a baseline that bends from glyph to glyph stays one run. A chain of
/// two or more spans that holds a turned span is a run; upright chains stay in the page fold.
/// Spans in vertical writing mode never join. A run that a span at another angle, or a span below
/// its baseline, starts inside is no run: the page fold reads it. ~keep
pub(super) fn turned_runs(spans: &[TextSpan], marks: &[FoldMarks]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&index| spans[index].sequence);
    let mut runs = Vec::new();
    let mut chain: Vec<usize> = Vec::new();
    for index in order {
        let continues = chain
            .last()
            .is_some_and(|&last| continues_pen(&spans[last], &spans[index], marks[index].continues_pen));
        if !continues {
            push_turned_run(&mut runs, std::mem::take(&mut chain), spans);
        }
        chain.push(index);
    }
    push_turned_run(&mut runs, chain, spans);
    let mut in_run = vec![false; spans.len()];
    for &index in runs.iter().flatten() {
        in_run[index] = true;
    }
    let loose: Vec<usize> = (0..spans.len())
        .filter(|&index| !in_run[index] && draws_ink(&spans[index]))
        .collect();
    let mut loose = LooseSpans::new(spans, loose);
    runs.retain(|run| !loose.any_breaks(run));
    runs
}

/// A span in horizontal writing mode that draws something. ~keep
fn draws_ink(span: &TextSpan) -> bool {
    span.wmode == 0 && !span.text.trim().is_empty()
}

/// The side of a [`LooseSpans`] grid cell, in median font sizes of the loose spans. ~keep
const CELL_EM: f32 = 4.0;

/// The spans that are in no run, bucketed by origin, so a run tests only the spans near its
/// pieces. ~keep
struct LooseSpans<'spans> {
    spans: &'spans [TextSpan],
    loose: Vec<usize>,
    cell: f32,
    /// Positions in `loose`, by grid cell of the span origin.
    cells: AHashMap<(i64, i64), Vec<usize>>,
    /// Per position in `loose`, the number of the last run that had a piece the span starts
    /// inside: the first such piece decides.
    decided: Vec<usize>,
    run_number: usize,
}

impl<'spans> LooseSpans<'spans> {
    fn new(spans: &'spans [TextSpan], loose: Vec<usize>) -> Self {
        let mut sizes: Vec<f32> = loose
            .iter()
            .map(|&index| spans[index].font_size)
            .filter(|size| size.is_finite())
            .collect();
        let middle = sizes.len() / 2;
        let median = if sizes.is_empty() {
            1.0
        } else {
            *sizes.select_nth_unstable_by(middle, f32::total_cmp).1
        };
        let cell = CELL_EM * median.max(1.0);
        let mut cells: AHashMap<(i64, i64), Vec<usize>> = AHashMap::new();
        for (position, &index) in loose.iter().enumerate() {
            let (x, y) = (spans[index].bbox.x, spans[index].bbox.y);
            // A span at a non-finite position starts inside no piece. ~keep
            if x.is_finite() && y.is_finite() {
                cells
                    .entry(((x / cell).floor() as i64, (y / cell).floor() as i64))
                    .or_default()
                    .push(position);
            }
        }
        let decided = vec![0; loose.len()];
        Self {
            spans,
            loose,
            cell,
            cells,
            decided,
            run_number: 0,
        }
    }

    /// Whether any loose span keeps `run` from folding.
    fn any_breaks(&mut self, run: &[usize]) -> bool {
        self.run_number += 1;
        let spans = self.spans;
        run.iter().any(|&index| self.any_breaks_at(&spans[index]))
    }

    fn any_breaks_at(&mut self, piece: &TextSpan) -> bool {
        let Some((columns, rows)) = self.cells_around(piece) else {
            return (0..self.loose.len()).any(|position| {
                breaks(
                    self.spans,
                    &self.loose,
                    &mut self.decided,
                    self.run_number,
                    piece,
                    position,
                )
            });
        };
        for column in columns {
            for row in rows.clone() {
                let Some(positions) = self.cells.get(&(column, row)) else {
                    continue;
                };
                for &position in positions {
                    if breaks(
                        self.spans,
                        &self.loose,
                        &mut self.decided,
                        self.run_number,
                        piece,
                        position,
                    ) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The grid columns and rows that hold every origin [`starts_inside`] can accept for
    /// `piece`, or `None` when reading the loose spans one by one is no more work. ~keep
    fn cells_around(&self, piece: &TextSpan) -> Option<(RangeInclusive<i64>, RangeInclusive<i64>)> {
        let (sin, cos) = piece.rotation_degrees.to_radians().sin_cos();
        let along = [-PEN_TOLERANCE_EM * piece.font_size, piece.bbox.width];
        let across = [-INSIDE_LINE_EM * piece.font_size, INSIDE_LINE_EM * piece.font_size];
        let (mut low_x, mut high_x) = (f32::INFINITY, f32::NEG_INFINITY);
        let (mut low_y, mut high_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for a in along {
            for c in across {
                let x = piece.bbox.x + a * cos - c * sin;
                let y = piece.bbox.y + a * sin + c * cos;
                if !x.is_finite() || !y.is_finite() {
                    return None;
                }
                (low_x, high_x) = (low_x.min(x), high_x.max(x));
                (low_y, high_y) = (low_y.min(y), high_y.max(y));
            }
        }
        // The corners and `offset_to` round differently, so the box is taken a little wide. ~keep
        let pad = 1.0 + (piece.bbox.x.abs() + piece.bbox.y.abs()) * f32::EPSILON * 8.0;
        let cell_of = |value: f32| (value / self.cell).floor() as i64;
        let columns = cell_of(low_x - pad)..=cell_of(high_x + pad);
        let rows = cell_of(low_y - pad)..=cell_of(high_y + pad);
        let count = |range: &RangeInclusive<i64>| range.end().abs_diff(*range.start()).saturating_add(1);
        (count(&columns).saturating_mul(count(&rows)) <= self.loose.len() as u64).then_some((columns, rows))
    }
}

/// Whether the loose span at `position`, which is in no run, keeps the run of `piece` from
/// folding. The fold sets a joined span at the start of its run, so a span that starts inside a
/// piece would land after the whole run. That breaks the line for a span at another angle, such
/// as an upright index drawn over a turned label, and for a span below the piece's baseline, such
/// as a subscript. A script above the baseline at the run's angle reads after the run as its own
/// word, so the run still folds. A span in a run of its own is another line, so it never counts.
/// The run that does not fold reaches the page as it does without runs. A span on the baseline,
/// such as a mark drawn over a glyph, is not below it: the rounding of the two positions moves it
/// by less than [`PEN_TOLERANCE_EM`] to either side. The first piece of the run a span starts
/// inside decides it. ~keep
fn breaks(
    spans: &[TextSpan],
    loose: &[usize],
    decided: &mut [usize],
    run_number: usize,
    piece: &TextSpan,
    position: usize,
) -> bool {
    let other = &spans[loose[position]];
    if decided[position] == run_number || !starts_inside(piece, other) {
        return false;
    }
    decided[position] = run_number;
    let (_, across) = RunAnchor::of(piece, 0.0).offset_to(other);
    turn_between(piece.rotation_degrees, other.rotation_degrees) > SAME_TURN_DEGREES
        || across < -PEN_TOLERANCE_EM * piece.font_size
}

#[cfg(test)]
thread_local! {
    static STARTS_INSIDE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether `other` starts inside `piece`, on the piece's line. ~keep
fn starts_inside(piece: &TextSpan, other: &TextSpan) -> bool {
    #[cfg(test)]
    STARTS_INSIDE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let (along, across) = RunAnchor::of(piece, 0.0).offset_to(other);
    along >= -PEN_TOLERANCE_EM * piece.font_size
        && along < piece.bbox.width
        && across.abs() < INSIDE_LINE_EM * piece.font_size
}

/// The smaller of the two angles between two rotations, in degrees. ~keep
fn turn_between(first: f32, second: f32) -> f32 {
    let turn = (first - second).rem_euclid(360.0);
    turn.min(360.0 - turn)
}

/// Keeps `chain` as a run without the blank spans at its ends: a space shown at the pen after a
/// label holds no glyph to order, and it reaches the page as it does without a run. ~keep
fn push_turned_run(runs: &mut Vec<Vec<usize>>, chain: Vec<usize>, spans: &[TextSpan]) {
    let inked = |index: &usize| !spans[*index].text.trim().is_empty();
    let (Some(first), Some(last)) = (chain.iter().position(inked), chain.iter().rposition(inked)) else {
        return;
    };
    let chain = &chain[first..=last];
    if chain.len() >= 2 && chain.iter().any(|&index| spans[index].rotation_degrees != 0.0) {
        runs.push(chain.to_vec());
    }
}

pub(super) fn continues_pen(previous: &TextSpan, next: &TextSpan, marked: bool) -> bool {
    if previous.wmode != 0 || next.wmode != 0 || previous.glyph_geometry.is_some() || next.glyph_geometry.is_some() {
        return false;
    }
    let (along, across) = RunAnchor::of(previous, 0.0).offset_to(next);
    let gap = along - previous.bbox.width;
    across.abs() < SAME_LINE_TOLERANCE_PT && (marked || gap.abs() <= PEN_TOLERANCE_EM * next.font_size)
}

/// Moves the origin of `span` to `(x, y)`, with the per-glyph offsets and the ink range that are
/// measured from it. ~keep
pub(super) fn move_span_origin(span: &mut TextSpan, x: f32, y: f32) {
    let shift = x - span.bbox.x;
    let ink = span.ink_x_range();
    span.bbox.x = x;
    span.bbox.y = y;
    for offset in &mut span.char_x_offsets {
        *offset += shift;
    }
    span.set_ink_x_range(ink.map(|(start, end)| (start + shift, end + shift)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNS: usize = 3000;

    fn span(sequence: usize, x: f32, y: f32, rotation_degrees: f32) -> TextSpan {
        TextSpan {
            text: "ab".to_string(),
            bbox: Rect::new(x, y, 10.0, 12.0),
            font_size: 12.0,
            sequence,
            rotation_degrees,
            ..TextSpan::default()
        }
    }

    /// [`RUNS`] two-span runs up the page, side by side, and as many upright spans far above them.
    fn runs_and_distant_spans() -> Vec<TextSpan> {
        let mut spans = Vec::with_capacity(3 * RUNS + 1);
        for run in 0..RUNS {
            let x = 40.0 * run as f32;
            spans.push(span(spans.len(), x, 100.0, 90.0));
            spans.push(span(spans.len(), x, 110.0, 90.0));
        }
        for loose in 0..RUNS {
            spans.push(span(spans.len(), 40.0 * loose as f32, 10_000.0, 0.0));
        }
        spans
    }

    fn runs_and_tests(spans: &[TextSpan]) -> (usize, usize) {
        STARTS_INSIDE_CALLS.with(|calls| calls.set(0));
        let runs = turned_runs(spans, &vec![FoldMarks::default(); spans.len()]);
        (runs.len(), STARTS_INSIDE_CALLS.with(std::cell::Cell::get))
    }

    #[test]
    fn should_test_only_nearby_spans_against_each_run() {
        let (runs, tests) = runs_and_tests(&runs_and_distant_spans());

        assert_eq!(runs, RUNS);
        assert!(tests < 20_000, "{tests} span tests for {RUNS} runs");
    }

    #[test]
    fn should_leave_unfolded_only_the_run_that_a_loose_span_starts_inside() {
        let mut spans = runs_and_distant_spans();
        spans.push(span(spans.len(), 40.0 * 1500.0, 105.0, 0.0));

        let (runs, tests) = runs_and_tests(&spans);

        assert_eq!(runs, RUNS - 1);
        assert!(tests < 20_000, "{tests} span tests for {RUNS} runs");
    }

    fn anchors(alongs: &[f32]) -> Vec<RunAnchor> {
        alongs
            .iter()
            .enumerate()
            .map(|(position, &along)| RunAnchor {
                x: position as f32,
                y: 0.0,
                rotation_degrees: 90.0,
                along,
            })
            .collect()
    }

    /// The `x` of the nearest anchor, which is its position in the run.
    fn nearest_position(anchors: &[RunAnchor], along: f32) -> Option<f32> {
        AnchorsAlong::new(anchors).nearest(along).map(|anchor| anchor.x)
    }

    #[test]
    fn should_pick_the_first_anchor_of_the_run_among_equally_near_ones() {
        let anchors = anchors(&[20.0, 10.0, 0.0, 10.0, -0.0]);

        assert_eq!(nearest_position(&anchors, 10.0), Some(1.0));
        assert_eq!(nearest_position(&anchors, 15.0), Some(0.0));
        assert_eq!(nearest_position(&anchors, 5.0), Some(1.0));
        assert_eq!(nearest_position(&anchors, 0.0), Some(2.0));
        assert_eq!(nearest_position(&anchors, -7.0), Some(2.0));
        assert_eq!(nearest_position(&anchors, 90.0), Some(0.0));
        assert_eq!(nearest_position(&anchors, f32::NAN), Some(0.0));
    }

    #[test]
    fn should_still_find_the_nearest_anchor_beside_one_with_no_distance() {
        let anchors = anchors(&[f32::NAN, 30.0, 10.0]);

        assert_eq!(nearest_position(&anchors, 12.0), Some(2.0));
    }

    #[test]
    fn should_read_few_anchors_to_find_each_nearest_one() {
        let alongs: Vec<f32> = (0..RUNS).map(|position| 5.0 * position as f32).collect();
        let anchors = anchors(&alongs);
        let ordered = AnchorsAlong::new(&anchors);
        ANCHOR_READS.with(|reads| reads.set(0));

        let found: Vec<f32> = alongs
            .iter()
            .filter_map(|&along| ordered.nearest(along))
            .map(|anchor| anchor.along)
            .collect();
        let reads = ANCHOR_READS.with(std::cell::Cell::get);

        assert_eq!(found, alongs);
        assert!(reads < 40 * RUNS, "{reads} anchor reads for {RUNS} lookups");
    }
}
