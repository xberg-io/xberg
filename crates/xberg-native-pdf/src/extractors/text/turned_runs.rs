//! Turned runs: spans that continue one another's pen along a baseline that is not upright.
//!
//! A run is read in its own frame. Its spans are found here; `merge_adjacent_spans` folds them
//! along the run's baseline with the fold upright text uses. ~keep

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
            .is_some_and(|&last| continues_pen(&spans[last], &spans[index], marks[index]));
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
    runs.retain(|run| !loose.iter().any(|&index| breaks_run(run, &spans[index], spans)));
    runs
}

/// A span in horizontal writing mode that draws something. ~keep
fn draws_ink(span: &TextSpan) -> bool {
    span.wmode == 0 && !span.text.trim().is_empty()
}

/// Whether the span `other`, which is in no run, keeps `run` from folding. The fold sets a joined
/// span at the start of its run, so a span that starts inside a piece would land after the whole
/// run. That breaks the line for a span at another angle, such as an upright index drawn over a
/// turned label, and for a span below the piece's baseline, such as a subscript. A script above
/// the baseline at the run's angle reads after the run as its own word, so the run still folds.
/// A span in a run of its own is another line, so it never counts. The run that does not fold
/// reaches the page as it does without runs. A span on the baseline, such as a mark drawn over a
/// glyph, is not below it: the rounding of the two positions moves it by less than
/// [`PEN_TOLERANCE_EM`] to either side. ~keep
fn breaks_run(run: &[usize], other: &TextSpan, spans: &[TextSpan]) -> bool {
    let Some(piece) = run
        .iter()
        .map(|&index| &spans[index])
        .find(|piece| starts_inside(piece, other))
    else {
        return false;
    };
    let (_, across) = RunAnchor::of(piece, 0.0).offset_to(other);
    turn_between(piece.rotation_degrees, other.rotation_degrees) > SAME_TURN_DEGREES
        || across < -PEN_TOLERANCE_EM * piece.font_size
}

/// Whether `other` starts inside `piece`, on the piece's line. ~keep
fn starts_inside(piece: &TextSpan, other: &TextSpan) -> bool {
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

fn continues_pen(previous: &TextSpan, next: &TextSpan, mark: FoldMarks) -> bool {
    if previous.wmode != 0 || next.wmode != 0 {
        return false;
    }
    let (along, across) = RunAnchor::of(previous, 0.0).offset_to(next);
    let gap = along - previous.bbox.width;
    across.abs() < SAME_LINE_TOLERANCE_PT && (mark.continues_pen || gap.abs() <= PEN_TOLERANCE_EM * next.font_size)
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
