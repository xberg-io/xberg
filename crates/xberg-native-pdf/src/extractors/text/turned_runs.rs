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

/// The largest turn from one glyph to the next on a curve, in degrees. Twelve glyphs close a ring
/// at this turn; a sharper turn is a corner between two labels. ~keep
const CURVE_MAX_TURN_DEGREES: f32 = 30.0;

/// How far across the baseline of a glyph, in its font size, the next glyph of a curve can start.
/// A glyph one font size wide that turns [`CURVE_MAX_TURN_DEGREES`] ends this far off the tangent
/// of its start. ~keep
const CURVE_ACROSS_EM: f32 = 0.25;

/// The widest gap between two letters of one word, in font sizes, to either side of the pen: a
/// kern or a tracking. The word space of a text font is wider. ~keep
const CURVE_LETTER_GAP_EM: f32 = 0.15;

/// How far after the pen of a glyph, in font sizes, the next glyph of a line on a curve can start.
/// A glyph farther off is another placement. A nearer glyph past the pen starts a word
/// (`word_starts`). ~keep
const CURVE_REACH_EM: f32 = 1.0;

/// The fewest turning pairs of a line on a curve. One pair can be a tilted glyph beside a straight
/// label; two say that the baseline bends. ~keep
const CURVE_MIN_TURNS: usize = 2;

/// The marks of a span the fold reads by page position, taken before a run moves the span. ~keep
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FoldMarks {
    /// The span starts where the previous `TJ` array left the pen (`pen_continuations`).
    pub(super) continues_pen: bool,
    /// The span is OCR-layer text (`ocr_layer_spans`).
    pub(super) ocr_layer: bool,
    /// The span starts a word of a turned run (`word_starts`): the fold joins it to the span
    /// before it with a space, whatever the gap is in the font's own measure.
    pub(super) starts_word: bool,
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
/// its baseline, starts inside is no run: the page fold reads it.
///
/// Text set on a curve is one show per glyph, and its content order is its reading order. A glyph
/// of such a line can miss the pen: the first letter of a word that no space glyph precedes, a
/// kerned letter, a letter near upright whose frame is read as upright. A chain that holds
/// [`CURVE_MIN_TURNS`] turning pairs is a line on a curve, and such a glyph continues it
/// (`follows_on_curve`). Every other chain joins by the pen alone. ~keep
pub(super) fn turned_runs(spans: &[TextSpan], marks: &[FoldMarks]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&index| spans[index].sequence);
    let mut runs = Vec::new();
    let mut curved: Vec<CurvedLine> = Vec::new();
    let mut chain: Vec<(usize, Link)> = Vec::new();
    for index in order {
        let link = chain.last().map_or(Link::None, |&(last, _)| {
            link_between(&spans[last], &spans[index], marks[index])
        });
        if link == Link::None {
            push_chain(&mut runs, &mut curved, std::mem::take(&mut chain), spans);
        }
        chain.push((index, link));
    }
    push_chain(&mut runs, &mut curved, chain, spans);
    // A line on a curve that a loose span starts inside goes back to its pen chains. A span of
    // those chains can be loose in turn, so the other lines are tested again. ~keep
    let loose = loop {
        let loose = loose_spans(runs.iter().chain(curved.iter().map(|curve| &curve.line)), spans);
        let (broken, whole): (Vec<CurvedLine>, Vec<CurvedLine>) = std::mem::take(&mut curved)
            .into_iter()
            .partition(|curve| loose.iter().any(|&index| breaks_run(&curve.line, &spans[index], spans)));
        curved = whole;
        if broken.is_empty() {
            break loose;
        }
        for piece in broken.into_iter().flat_map(|curve| curve.pen_chains) {
            push_turned_run(&mut runs, piece, spans);
        }
    };
    runs.retain(|run| !loose.iter().any(|&index| breaks_run(run, &spans[index], spans)));
    runs.extend(curved.into_iter().map(|curve| curve.line));
    runs.sort_by_key(|run| spans[run[0]].sequence);
    runs
}

/// A line on a curve: its run, and the pen chains the run is made of. ~keep
struct CurvedLine {
    line: Vec<usize>,
    pen_chains: Vec<Vec<usize>>,
}

/// How far after the pen of `previous` the span `next` starts, along the baseline of `previous`.
/// Negative when it starts before the pen. ~keep
fn gap_after_pen(previous: &TextSpan, next: &TextSpan) -> f32 {
    RunAnchor::of(previous, 0.0).offset_to(next).0 - previous.bbox.width
}

/// Which spans of `run` start a word.
///
/// The letters of a word follow one another at the pen. A span that starts more than
/// [`PEN_TOLERANCE_EM`] after the pen of the span before it starts a word, so two labels that a
/// gap parts never read as one, in any font. A span that a `TJ` array left where it starts is
/// at the pen. In a run joined by the pen alone no span is past the pen, so none starts a word.
/// Letters set at a tracking are each past the pen: they read as letters apart. ~keep
pub(super) fn word_starts(run: &[(TextSpan, FoldMarks)]) -> Vec<bool> {
    let past_pen = run.windows(2).map(|pair| {
        let (previous, (next, mark)) = (&pair[0].0, &pair[1]);
        !mark.continues_pen && gap_after_pen(previous, next) > PEN_TOLERANCE_EM * next.font_size
    });
    std::iter::once(false).chain(past_pen).collect()
}

/// How a span joins the span drawn before it. ~keep
#[derive(Clone, Copy, Debug, PartialEq)]
enum Link {
    /// The span starts a chain.
    None,
    /// The span continues the pen (`continues_pen`).
    Pen,
    /// The span is a glyph that follows a glyph along a curve (`follows_on_curve`).
    Curve,
}

/// The link from `previous` to `next`. The pen rule comes first, so a glyph at the pen is never a
/// curve link. ~keep
fn link_between(previous: &TextSpan, next: &TextSpan, mark: FoldMarks) -> Link {
    if continues_pen(previous, next, mark) {
        Link::Pen
    } else if follows_on_curve(previous, next) {
        Link::Curve
    } else {
        Link::None
    }
}

/// Whether `span` is one glyph in horizontal writing mode: text set on a curve is drawn one show
/// per glyph. ~keep
fn is_single_glyph(span: &TextSpan) -> bool {
    span.wmode == 0 && span.text.chars().count() == 1
}

/// Whether the glyph `next` follows the glyph `previous` along a curve without continuing its pen:
/// it turns at most [`CURVE_MAX_TURN_DEGREES`], and in the frame of `previous` it starts within
/// [`CURVE_ACROSS_EM`] of the baseline, at most [`CURVE_LETTER_GAP_EM`] before the pen and at most
/// [`CURVE_REACH_EM`] after it. Such a glyph is the first letter of a word that no space glyph
/// precedes, a kerned letter, or a letter of a line too large or too bent for the pen rule, whose
/// width across the line is in points. The link joins a chain only when the chain is a line on a
/// curve (`push_chain`). ~keep
fn follows_on_curve(previous: &TextSpan, next: &TextSpan) -> bool {
    if !is_single_glyph(previous) || !is_single_glyph(next) {
        return false;
    }
    let (_, across) = RunAnchor::of(previous, 0.0).offset_to(next);
    let size = previous.font_size;
    let gap = gap_after_pen(previous, next);
    turn_between(previous.rotation_degrees, next.rotation_degrees) <= CURVE_MAX_TURN_DEGREES
        && across.abs() <= CURVE_ACROSS_EM * size
        && (-CURVE_LETTER_GAP_EM * size..=CURVE_REACH_EM * size).contains(&gap)
}

/// Whether the link from `previous` to `next` is a sign of a curve: `next` starts a letter gap or
/// less after the pen of `previous`, turned from it by more than the rounding of a matrix
/// ([`SAME_TURN_DEGREES`]). ~keep
fn turns_on_curve(previous: &TextSpan, next: &TextSpan) -> bool {
    turn_between(previous.rotation_degrees, next.rotation_degrees) > SAME_TURN_DEGREES
        && gap_after_pen(previous, next) <= CURVE_LETTER_GAP_EM * previous.font_size
}

/// Keeps `chain` as runs. A chain is a line on a curve when [`CURVE_MIN_TURNS`] of its links are
/// signs of a curve (`turns_on_curve`): it is kept whole, with its pen chains beside it. Every
/// other chain is cut at each curve link, which leaves the pen chains. ~keep
fn push_chain(runs: &mut Vec<Vec<usize>>, curved: &mut Vec<CurvedLine>, chain: Vec<(usize, Link)>, spans: &[TextSpan]) {
    let turns = chain
        .windows(2)
        .filter(|pair| turns_on_curve(&spans[pair[0].0], &spans[pair[1].0]))
        .count();
    let on_curve = turns >= CURVE_MIN_TURNS;
    let mut pen_chains: Vec<Vec<usize>> = Vec::new();
    for &(index, link) in &chain {
        match (link, pen_chains.last_mut()) {
            (Link::Pen, Some(pen_chain)) => pen_chain.push(index),
            _ => pen_chains.push(vec![index]),
        }
    }
    let mut whole = Vec::new();
    if on_curve {
        push_turned_run(&mut whole, chain.iter().map(|&(index, _)| index).collect(), spans);
    }
    match whole.pop() {
        Some(line) => curved.push(CurvedLine { line, pen_chains }),
        None => {
            for pen_chain in pen_chains {
                push_turned_run(runs, pen_chain, spans);
            }
        }
    }
}

/// The spans that draw ink and are in none of `runs`. ~keep
fn loose_spans<'a>(runs: impl Iterator<Item = &'a Vec<usize>>, spans: &[TextSpan]) -> Vec<usize> {
    let mut in_run = vec![false; spans.len()];
    for &index in runs.flatten() {
        in_run[index] = true;
    }
    (0..spans.len())
        .filter(|&index| !in_run[index] && draws_ink(&spans[index]))
        .collect()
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
    let (_, across) = RunAnchor::of(previous, 0.0).offset_to(next);
    let gap = gap_after_pen(previous, next);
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
