//! Split one horizontal span at the large glyph gaps that separate table cells.
//!
//! Some producers draw several narrow table cells in one `Tj` string with tracking
//! (`Tc`) or in one `TJ` array with per-glyph offsets that cancel the tracking inside
//! a cell. The cells have no space glyph between them, so the span's text fuses
//! neighbouring values (`3` and `0` become `30`) and its single advance covers every
//! cell. Splitting on the measured glyph advances keeps each cell's own box and text.
//!
//! A drawn space widened by word spacing (`Tw`) is not such a gap: it is the producer's own
//! word separator, so the neighbours cannot fuse and the line stays one span. A space the pen was
//! set back to draw separates no word from the text before it: it only carries the pen to the next
//! column.
//!
//! A second cut runs before the spans are sorted and joined, for decimal points that stand apart
//! from their digits: a formula can draw its digits first and then its points in one string that
//! spaces them apart with `Tc`, or the reverse. The spaced span is cut around the other ink, so
//! each piece sorts to its own place. The cut reads the rooms that the pen noted while it drew the
//! span (`TextSpan::ink_rooms`) and cuts only between two glyphs that the span's own widths put
//! where the pen drew them.

use super::*;
use crate::layout::TextStyles;
use crate::text::rtl_detector::is_rtl_text;
use std::collections::{HashMap, HashSet};

/// Multiple of the font size, widened as the glyphs are, above which the advance from one glyph origin to the next
/// is a cell or column gap rather than spacing inside a word.
const CELL_GAP_FONT_SIZE_RATIO: f32 = 2.0;

/// How far, in ems, other ink may reach past the next glyph origin and still fill the gap.
const GAP_FIT_EM: f32 = 0.05;
/// The most two baselines differ, in points, to be the same baseline. Strings that fill each
/// other's gaps are set on one baseline by number, so only rounding separates them. ~keep
const SAME_BASELINE_PT: f32 = 0.1;
/// The most a glyph origin that the span's widths give differs, in points, from the one the pen
/// noted to be the same place. The two are sums of the same numbers in another order, so only
/// rounding separates them; a pen that was set back or forward differs by far more. ~keep
const SAME_PLACE_PT: f32 = 0.02;

/// Split each span at its cell gaps. `stretched` holds how much wider than high a span's glyphs are drawn. Glyphs
/// that are drawn narrower keep the plain limit.
pub(super) fn split_spans_at_glyph_gaps(
    spans: Vec<TextSpan>,
    word_spaced: &HashSet<usize>,
    stretched: &HashMap<usize, f32>,
) -> Vec<TextSpan> {
    spans
        .into_iter()
        .flat_map(|span| {
            let word_spaced = span.word_spacing > 0.0 || word_spaced.contains(&span.sequence);
            let stretch = stretched.get(&span.sequence).copied().unwrap_or(1.0);
            split_span_at_glyph_gaps(span, word_spaced, stretch)
        })
        .collect()
}

/// A span's per-glyph data, moved out of it so that cloning what is left for each piece costs the
/// same however long the span is.
struct Glyphs {
    text: String,
    chars: Vec<(usize, char)>,
    positions: Vec<f32>,
    char_x_offsets: Vec<f32>,
    inferred_space_offsets: Vec<usize>,
    style: Option<TextStyles>,
    ink_end: Option<f32>,
    last_visible: Option<usize>,
}

fn split_span_at_glyph_gaps(span: TextSpan, word_spaced: bool, stretch: f32) -> Vec<TextSpan> {
    let Some((chars, positions, positions_from_offsets)) = measure_glyphs(&span) else {
        return vec![span];
    };
    let threshold = span.font_size * stretch * CELL_GAP_FONT_SIZE_RATIO;
    let segments = visible_segments(&span, &chars, &positions, threshold, word_spaced);
    if segments.len() < 2 {
        return vec![span];
    }
    cut_into_pieces(
        span,
        (chars, positions, positions_from_offsets),
        GlyphCut {
            segments,
            gaps: &[],
            threshold,
            keeps_ends: false,
        },
    )
}

struct GlyphCut<'a> {
    segments: Vec<(usize, usize)>,
    gaps: &'a [Gap],
    threshold: f32,
    keeps_ends: bool,
}

/// One span for each of the `segments`, the first and last glyph of a piece. The piece before each of
/// the `gaps` takes the width that its gap gives to its last glyph. With `keeps_ends`, the text of
/// the first piece starts where the span's text starts and the text of the last piece ends where
/// it ends. What that adds to a piece has no width, so the box stays on the visible glyphs.
fn cut_into_pieces(mut span: TextSpan, measured: MeasuredGlyphs, cut: GlyphCut<'_>) -> Vec<TextSpan> {
    let (chars, positions, positions_from_offsets) = measured;
    let GlyphCut {
        segments,
        gaps,
        threshold,
        keeps_ends,
    } = cut;
    let median_width = glyph_width_median(&span, &chars, &positions, threshold);
    let ink_end = span.ink_x_range().map(|(_, end)| end);
    let last_visible = last_visible_char(&chars);
    span.char_widths = Vec::new();
    let glyphs = Glyphs {
        text: std::mem::take(&mut span.text),
        char_x_offsets: std::mem::take(&mut span.char_x_offsets),
        inferred_space_offsets: std::mem::take(&mut span.inferred_space_offsets),
        style: span.style.take(),
        chars,
        positions,
        ink_end,
        last_visible,
    };
    let had_ink = ink_end.is_some();
    let count = segments.len();
    segments
        .into_iter()
        .enumerate()
        .map(|(index, (first, last))| {
            let gap_width = gaps.get(index).map(|gap| gap.width);
            let start = if keeps_ends && index == 0 { 0 } else { first };
            let end = if keeps_ends && index + 1 == count {
                glyphs.chars.len() - 1
            } else {
                last
            };
            let mut piece = build_piece(
                &span,
                &glyphs,
                (start, end),
                (first, last),
                gap_width,
                threshold,
                median_width,
            );
            if !positions_from_offsets {
                piece.char_x_offsets.clear();
            }
            piece.set_ink_x_range(had_ink.then_some((piece.bbox.x, piece.bbox.x + piece.bbox.width)));
            piece
        })
        .collect()
}

/// Where a span that is cut leaves a gap for other ink.
struct Gap {
    /// The first glyph after the gap.
    next: usize,
    /// The glyph width, capped at the start of the ink that fills its room.
    width: f32,
}

/// The left edge, right edge and baseline of a span that draws visible text across the page.
struct Ink {
    left: f32,
    right: f32,
    baseline: f32,
    /// The order the ink was drawn in.
    sequence: usize,
    /// The first visible character, which says whether the ink is a decimal point or a number.
    first: char,
    /// The last visible character, which says whether a number ends here.
    last: char,
}

/// Whether one of two neighbours is a decimal point and the other a digit.
fn point_meets_digit(a: char, b: char) -> bool {
    (a == '.' && b.is_ascii_digit()) || (a.is_ascii_digit() && b == '.')
}

/// The most additional pieces one call of the second cut may add. A call over it keeps the spans that
/// it got: each cut adds spans to the page, and the later steps take time with the square of their
/// number. A count, not a clock, so that every host gives the same text. A page makes one call for its
/// shown text, and one more for its unpainted layout text when it has some. ~keep
const MAX_CUT_GAPS: usize = 1000;

/// The most comparisons with other ink that one call of the second cut may make: each room looks at
/// every ink of its baseline, and so does each inferred space, three times. A call over it keeps the
/// spans that it got, so its page prints without this cut. One page of the public test documents goes
/// over it: page 145 of An Introduction to Statistical Learning, a plot with its marks drawn as text.
/// It needs 149,387,690 comparisons, 0.32 s of a release build, and its text is the same with no
/// bound. The next largest call makes 3,673,856. At the bound a call takes 20 to 30 ms. ~keep
const MAX_INK_COMPARES: usize = 10_000_000;

/// Cut each span between two glyphs when the room that its pen left free there holds a number
/// beside a decimal point of the span, or a point beside a digit of the span. In both cases the
/// point is drawn after the digit. Then drop each inferred space that a point fills.
///
/// Runs before the spans are sorted and joined, so that each piece sorts to its own place. Ink
/// on a glyph's own width is drawn over that glyph, so it cuts nothing. A space inferred from
/// a positioning step leaves room for a glyph, not for a word break, when a string starts on it.
/// Nothing on a baseline with right-to-left letters is cut or dropped, because pieces would move as
/// wholes when the line is put in reading order, and the reading order needs its spaces. ~keep
pub(super) fn split_spans_around_ink(spans: Vec<TextSpan>, ocr_layer: &mut AHashSet<SpanKey>) -> Vec<TextSpan> {
    split_spans_around_ink_with_limit(spans, ocr_layer, MAX_CUT_GAPS, MAX_INK_COMPARES)
}

fn split_spans_around_ink_with_limit(
    spans: Vec<TextSpan>,
    ocr_layer: &mut AHashSet<SpanKey>,
    max_gaps: usize,
    max_compares: usize,
) -> Vec<TextSpan> {
    let inks = inks_of(&spans);
    let right_to_left = right_to_left_baselines(&spans);
    let mut cuts = Vec::new();
    let mut remaining = max_gaps;
    // `None` once the comparisons run over; each is counted before it is made. ~keep
    let mut compares_left = Some(max_compares);
    for (at, span) in spans.iter().enumerate() {
        if on_baseline_of(&right_to_left, span) {
            continue;
        }
        let planned = plan_cut(span, &inks, remaining.saturating_add(1), &mut compares_left);
        if compares_left.is_none() {
            return spans;
        }
        if let Some(cut) = planned {
            let Some(left) = remaining.checked_sub(cut.1.len()) else {
                return spans;
            };
            remaining = left;
            cuts.push((at, cut));
        }
    }
    // Counted before the cuts, so that a call over the limit keeps its own spans. A cut adds at
    // most one ink for each gap; every line is charged for all of them, which only overcounts. ~keep
    let added = max_gaps - remaining;
    for space in spans.iter().filter(|span| is_inferred_space(span)) {
        let looks = 3 * (line_of(&inks, space.bbox.y).len() + added);
        compares_left = compares_left.and_then(|left| left.checked_sub(looks));
    }
    if compares_left.is_none() {
        return spans;
    }
    let mut pieces = Vec::with_capacity(spans.len() + added);
    let mut cuts = cuts.into_iter().peekable();
    for (at, span) in spans.into_iter().enumerate() {
        let Some((_, ((chars, positions, positions_from_offsets), gaps))) = cuts.next_if(|cut| cut.0 == at) else {
            pieces.push(span);
            continue;
        };
        let was_ocr_layer = ocr_layer.contains(&SpanKey::of(&span));
        let first_of_new = pieces.len();
        pieces.extend(cut_at_gaps(span, chars, positions, positions_from_offsets, &gaps));
        if was_ocr_layer {
            ocr_layer.extend(pieces[first_of_new..].iter().map(SpanKey::of));
        }
    }
    drop_filled_spaces(&mut pieces, &right_to_left);
    pieces
}

/// The measured glyphs of a span that is cut, and the gaps where it is cut.
type Cut = (MeasuredGlyphs, Vec<Gap>);

/// How to cut a span whose pen left rooms, or `None` for a span that stays whole.
fn plan_cut(span: &TextSpan, inks: &[Ink], stop_after: usize, compares_left: &mut Option<usize>) -> Option<Cut> {
    if span.ink_rooms().is_empty() {
        return None;
    }
    let glyphs = measure_glyphs(span)?;
    let gaps = gaps_around_ink(span, &glyphs.0, &glyphs.1, inks, stop_after, compares_left);
    (!gaps.is_empty()).then_some((glyphs, gaps))
}

/// The baselines of the spans with right-to-left letters, in order.
fn right_to_left_baselines(spans: &[TextSpan]) -> Vec<f32> {
    let mut baselines: Vec<f32> = spans
        .iter()
        .filter(|span| span.text.chars().any(|ch| is_rtl_text(u32::from(ch))))
        .map(|span| span.bbox.y)
        .collect();
    baselines.sort_by(f32::total_cmp);
    baselines
}

/// Whether `span` stands on one of `baselines`.
fn on_baseline_of(baselines: &[f32], span: &TextSpan) -> bool {
    let from = baselines.partition_point(|&y| y <= span.bbox.y - SAME_BASELINE_PT);
    baselines.get(from).is_some_and(|&y| y < span.bbox.y + SAME_BASELINE_PT)
}

/// Whether `span` is a space that stands for a positioning step.
fn is_inferred_space(span: &TextSpan) -> bool {
    span.offset_semantic && span.text.chars().all(char::is_whitespace)
}

/// The ink of the spans that draw visible text across the page, ordered by baseline.
fn inks_of(spans: &[TextSpan]) -> Vec<Ink> {
    let mut inks: Vec<Ink> = spans
        .iter()
        .filter(|span| span.wmode == 0 && span.rotation_degrees == 0.0 && !span.mirrored)
        .filter_map(|span| {
            Some(Ink {
                left: span.bbox.x,
                right: span.bbox.x + span.bbox.width,
                baseline: span.bbox.y,
                sequence: span.sequence,
                first: span.text.chars().find(|ch| !ch.is_whitespace())?,
                last: span.text.chars().rfind(|ch| !ch.is_whitespace())?,
            })
        })
        .collect();
    inks.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
    inks
}

/// The ink on the baseline of `y`, in no order from left to right.
fn line_of(inks: &[Ink], y: f32) -> &[Ink] {
    let from = inks.partition_point(|ink| ink.baseline <= y - SAME_BASELINE_PT);
    let to = inks.partition_point(|ink| ink.baseline < y + SAME_BASELINE_PT);
    inks.get(from..to).unwrap_or_default()
}

/// Drop each inferred space between a number and a point of its baseline that fills the space later:
/// ink drawn after the space, that starts where the space does and ends before the next ink starts.
/// A point after anything else, such as a white point after a colon, leaves the space. Longer ink,
/// such as a line of underscores under two words, runs through the gap and does not fill it. The number
/// before the space must end there: a pen that steps back into that number leaves its space. A longer
/// string that starts before the number can run over the space, as operators drawn around the digits
/// do. A line with right-to-left letters keeps its spaces too, which the reading order needs. ~keep
fn drop_filled_spaces(spans: &mut Vec<TextSpan>, right_to_left: &[f32]) {
    if !spans.iter().any(|span| span.offset_semantic) {
        return;
    }
    let inks = inks_of(spans);
    spans.retain(|space| {
        if !is_inferred_space(space) {
            return true;
        }
        if on_baseline_of(right_to_left, space) {
            return true;
        }
        let fit = space.font_size * GAP_FIT_EM;
        let line = line_of(&inks, space.bbox.y);
        let next_start = line
            .iter()
            .map(|ink| ink.left)
            .filter(|&left| left > space.bbox.x + fit)
            .fold(f32::INFINITY, f32::min);
        let after_digit = line
            .iter()
            .filter(|ink| ink.left < space.bbox.x - fit)
            .max_by(|a, b| a.left.total_cmp(&b.left))
            .is_some_and(|ink| ink.last.is_ascii_digit() && ink.right <= space.bbox.x + fit);
        let filled = after_digit
            && line.iter().any(|ink| {
                ink.first == '.'
                    && (ink.left - space.bbox.x).abs() <= fit
                    && ink.sequence > space.sequence
                    && ink.right - fit <= next_start
            });
        !filled
    });
}

/// The gaps of a span, each between two visible glyphs, where a point or a number of its baseline
/// stands in the room the pen left between them. The span's own box never fits between two of its
/// glyphs, so it needs no exclusion.
///
/// The rooms and the glyphs are both in the order they were drawn. A room counts only when the
/// `positions`, which come from the span's widths, put the glyph before it and the glyph after it
/// where the pen drew them. The first room that names no such pair ends the search: from there the
/// widths no longer say where the glyphs are (a `Tm` moved the pen, or a glyph has no character),
/// and the rest of the span stays whole. A space that the file draws between the two glyphs is the
/// producer's own word gap, not a room for a point. ~keep
fn gaps_around_ink(
    span: &TextSpan,
    chars: &[(usize, char)],
    positions: &[f32],
    inks: &[Ink],
    stop_after: usize,
    compares_left: &mut Option<usize>,
) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let visible: Vec<usize> = (0..chars.len())
        .filter(|&index| !chars[index].1.is_whitespace())
        .collect();
    let same_place = |a: f32, b: f32| (a - b).abs() <= SAME_PLACE_PT;
    let fit = span.font_size * GAP_FIT_EM;
    let line = line_of(inks, span.bbox.y);
    let mut pairs = visible.windows(2);
    for room in span.ink_rooms() {
        let named =
            |pair: &&[usize]| same_place(positions[pair[0]], room.before) && same_place(positions[pair[1]], room.to);
        let Some(&[previous, next]) = pairs.find(named) else {
            break;
        };
        if (previous + 1..next).any(|between| is_drawn_space(span, chars[between])) {
            continue;
        }
        *compares_left = compares_left.and_then(|left| left.checked_sub(line.len()));
        if compares_left.is_none() {
            break;
        }
        let filling = line
            .iter()
            .filter(|ink| ink.left >= room.from - fit && ink.right <= room.to + fit)
            .filter(|ink| point_meets_digit(chars[previous].1, ink.first))
            // The point is drawn after its digit: a point in the room is later than the string,
            // and a string of points is later than the number in its room. ~keep
            .filter(|ink| (ink.first == '.') == (ink.sequence > span.sequence))
            // The glyph before the room keeps a width: under a very narrow glyph, ink within the
            // fit of the room can start at or before that glyph. ~keep
            .filter(|ink| room.from.min(ink.left) > room.before)
            .min_by(|a, b| a.left.total_cmp(&b.left));
        if let Some(ink) = filling {
            gaps.push(Gap {
                next,
                width: room.from.min(ink.left) - room.before,
            });
            if gaps.len() == stop_after {
                break;
            }
        }
    }
    gaps
}

/// The pieces of a span cut at `gaps`. The glyph before a gap ends at the ink that fills it or at
/// its own width, whichever comes first, so that the join still sees a drawn word gap.
fn cut_at_gaps(
    span: TextSpan,
    chars: Vec<(usize, char)>,
    positions: Vec<f32>,
    positions_from_offsets: bool,
    gaps: &[Gap],
) -> Vec<TextSpan> {
    let mut segments = Vec::with_capacity(gaps.len() + 1);
    let mut start = 0;
    for end in gaps.iter().map(|gap| gap.next).chain([chars.len()]) {
        let visible = |index: &usize| !chars[*index].1.is_whitespace();
        if let Some(first) = (start..end).find(visible)
            && let Some(last) = (start..end).rev().find(visible)
        {
            segments.push((first, last));
        }
        start = end;
    }
    let starts_at_a_boundary = span.split_boundary_before;
    let threshold = span.font_size * CELL_GAP_FONT_SIZE_RATIO;
    let mut pieces = cut_into_pieces(
        span,
        (chars, positions, positions_from_offsets),
        GlyphCut {
            segments,
            gaps,
            threshold,
            keeps_ends: true,
        },
    );
    for (index, piece) in pieces.iter_mut().enumerate() {
        // A cut around other ink is no word boundary: the join reads the drawn gap. ~keep
        piece.split_boundary_before = index == 0 && starts_at_a_boundary;
    }
    pieces
}

type MeasuredGlyphs = (Vec<(usize, char)>, Vec<f32>, bool);

/// The characters and glyph origins of a span that can be split, or `None` for one that cannot.
fn measure_glyphs(span: &TextSpan) -> Option<MeasuredGlyphs> {
    let chars: Vec<(usize, char)> = span.text.char_indices().collect();
    if chars.len() < 2
        || span.text.len() > MAX_WORD_SPLIT_BYTES
        || span.wmode != 0
        || span.rotation_degrees != 0.0
        || span.mirrored
        || span.rtl_draw_logical
        || !span.font_size.is_finite()
        || span.font_size <= 0.0
        || span.char_widths.len() != chars.len()
    {
        return None;
    }
    let (positions, positions_from_offsets) = glyph_positions(span, chars.len())?;
    Some((chars, positions, positions_from_offsets))
}

/// The first and last visible character of each run of glyphs between two cell gaps.
fn visible_segments(
    span: &TextSpan,
    chars: &[(usize, char)],
    positions: &[f32],
    threshold: f32,
    word_spaced: bool,
) -> Vec<(usize, usize)> {
    let mut segments = Vec::new();
    let mut start = 0;
    for index in 1..=chars.len() {
        if index == chars.len()
            || (positions[index] - positions[index - 1] > threshold
                && !(word_spaced
                    && is_drawn_space(span, chars[index - 1])
                    && !pen_set_back_before(positions, index - 1)))
        {
            let visible = |index: &usize| !chars[*index].1.is_whitespace();
            if let Some(first) = (start..index).find(visible)
                && let Some(last) = (start..index).rev().find(visible)
            {
                segments.push((first, last));
            }
            start = index;
        }
    }
    segments
}

/// Whether the glyph at `index` starts left of the glyph before it, as after a `TJ` offset larger
/// than that glyph's advance.
fn pen_set_back_before(positions: &[f32], index: usize) -> bool {
    index > 0 && positions[index] < positions[index - 1]
}

/// Whether the character is a space the file itself draws, which word spacing widens. An
/// inferred space stands for a positioning gap, which may well separate two cells.
fn is_drawn_space(span: &TextSpan, (offset, ch): (usize, char)) -> bool {
    ch == ' ' && span.inferred_space_offsets.binary_search(&offset).is_err()
}

/// Glyph origins for `span` and whether they are its original `char_x_offsets` rather than
/// positions rebuilt from `char_widths`.
fn glyph_positions(span: &TextSpan, count: usize) -> Option<(Vec<f32>, bool)> {
    if span.char_x_offsets.len() == count
        && span.char_x_offsets.iter().all(|x| x.is_finite())
        && span.char_x_offsets.windows(2).all(|pair| pair[1] > pair[0])
    {
        return Some((span.char_x_offsets.clone(), true));
    }
    if !span.bbox.x.is_finite() || !span.bbox.width.is_finite() {
        return None;
    }
    let mut x = span.bbox.x;
    let mut positions = Vec::with_capacity(count);
    for width in &span.char_widths {
        if !width.is_finite() {
            return None;
        }
        positions.push(x);
        x += *width;
    }
    Some((positions, false))
}

fn glyph_width_median(span: &TextSpan, chars: &[(usize, char)], positions: &[f32], threshold: f32) -> f32 {
    let mut widths = Vec::new();
    if let (Some(end), Some(last)) = (span.ink_x_range().map(|(_, end)| end), last_visible_char(chars)) {
        let width = end - positions[last];
        if width.is_finite() && width > 0.0 {
            widths.push(width);
        }
    }
    for index in 0..positions.len().saturating_sub(1) {
        let step = positions[index + 1] - positions[index];
        if !chars[index].1.is_whitespace() && step.is_finite() && step > 0.0 && step <= threshold {
            widths.push(step);
        }
    }
    if widths.is_empty() {
        return span.font_size * 0.5;
    }
    widths.sort_by(f32::total_cmp);
    widths[widths.len() / 2]
}

fn last_visible_char(chars: &[(usize, char)]) -> Option<usize> {
    chars.iter().rposition(|(_, ch)| !ch.is_whitespace())
}

/// The piece with the characters `text`, in a box from the glyph `boxed.0` to the glyph `boxed.1`.
fn build_piece(
    shell: &TextSpan,
    glyphs: &Glyphs,
    text: (usize, usize),
    boxed: (usize, usize),
    gap_width: Option<f32>,
    threshold: f32,
    median_width: f32,
) -> TextSpan {
    let (first, last) = boxed;
    let byte_start = glyphs.chars[text.0].0;
    let byte_end = glyphs.chars[text.1].0 + glyphs.chars[text.1].1.len_utf8();
    let x = glyphs.positions[first];
    let glyph_widths: Vec<f32> = (text.0..=text.1)
        .map(|index| {
            if index < first || index > last {
                0.0
            } else if index < last {
                glyphs.positions[index + 1] - glyphs.positions[index]
            } else {
                gap_width.unwrap_or_else(|| last_glyph_width(glyphs, index, threshold, median_width))
            }
        })
        .collect();
    let width: f32 = match gap_width {
        Some(last_width) => width_past(x, glyphs.positions[last], last_width),
        None => glyph_widths.iter().sum(),
    };
    let mut piece = shell.clone();
    piece.text = glyphs.text[byte_start..byte_end].to_string();
    piece.bbox.x = x;
    piece.bbox.width = width;
    piece.char_widths = glyph_widths;
    piece.char_x_offsets = if glyphs.char_x_offsets.len() == glyphs.chars.len() {
        glyphs.char_x_offsets[text.0..=text.1].to_vec()
    } else {
        Vec::new()
    };
    let inferred = &glyphs.inferred_space_offsets;
    // `inferred_space_offsets` is kept sorted by its producers; partition_point relies on that.
    let from = inferred.partition_point(|&offset| offset < byte_start);
    let to = inferred.partition_point(|&offset| offset < byte_end);
    piece.inferred_space_offsets = inferred[from..to].iter().map(|offset| offset - byte_start).collect();
    piece.style = glyphs.style.as_ref().and_then(|style| style.slice(text.0, text.1 + 1));
    if first > 0 {
        piece.split_boundary_before = true;
    }
    piece
}

/// The width of a box from `x` whose last glyph starts at `origin` and is `last_width` wide. The
/// edge `x + width` is past `origin`. It comes from the origins, because a sum of the advances can
/// round to an edge before the last one.
fn width_past(x: f32, origin: f32, last_width: f32) -> f32 {
    // The second term bounds the loop below: from one float step at the origin it runs at most once. ~keep
    let mut width = (origin - x + last_width).max(origin.next_up() - x);
    // A float step at the size of the width can be larger than one at the origin. ~keep
    while x + width <= origin {
        width = width.next_up();
    }
    width
}

fn last_glyph_width(glyphs: &Glyphs, index: usize, threshold: f32, median_width: f32) -> f32 {
    let positions = &glyphs.positions;
    if Some(index) == glyphs.last_visible
        && let Some(ink_end) = glyphs.ink_end
    {
        let width = ink_end - positions[index];
        if width.is_finite() && width > 0.0 {
            return width;
        }
    }
    if let Some(next) = positions.get(index + 1) {
        let step = next - positions[index];
        if step.is_finite() && step > 0.0 && step <= threshold {
            return step;
        }
    }
    median_width
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span_with_glyphs(text: &str, char_widths: Vec<f32>, char_x_offsets: Vec<f32>) -> TextSpan {
        TextSpan {
            provenance: None,
            text_rise: 0.0,
            artifact_type: None,
            text: text.to_string(),
            bbox: Rect::new(0.0, 0.0, 20.0, 10.0),
            font_name: "F1".into(),
            font_size: 10.0,
            font_weight: FontWeight::Normal,
            color: Color::black(),
            mcid: None,
            mcid_scope: None,
            sequence: 0,
            split_boundary_before: false,
            offset_semantic: false,
            is_italic: false,
            is_monospace: false,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scaling: 100.0,
            primary_detected: false,
            char_widths,
            char_x_offsets,
            heading_level: None,
            rotation_degrees: 0.0,
            wmode: 0,
            rtl_draw_logical: false,
            ligature_glyph: false,
            sheared: false,
            mirrored: false,
            page_rotation_applied: 0,
            ink_extent: None,
            style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    /// Drawn four times as wide, a letter 6 units wide advances 24, more than twice the font size of 10 (#5158).
    #[test]
    fn stretched_text_splits_only_at_gaps_wider_than_its_stretched_letters() {
        let texts = |stretch: Option<f32>, gap: f32| -> Vec<String> {
            let span = span_with_glyphs("4821", vec![24.0, gap, 24.0, 24.0], Vec::new());
            let stretched = stretch.map(|stretch| (span.sequence, stretch)).into_iter().collect();
            let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &stretched);
            pieces.into_iter().map(|piece| piece.text).collect()
        };
        assert_eq!(texts(Some(4.0), 24.0), ["4821"]);
        assert_eq!(
            texts(Some(4.0), 81.0),
            ["48", "21"],
            "a gap over eight font sizes is a cell gap"
        );
        assert_eq!(
            texts(None, 24.0),
            ["4", "8", "2", "1"],
            "other text keeps the plain limit"
        );
    }

    #[test]
    fn trailing_whitespace_after_a_gap_does_not_abort_the_split() {
        let span = span_with_glyphs("30   ", vec![5.0; 5], vec![0.0, 100.0, 200.0, 205.0, 210.0]);

        let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &HashMap::new());
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["3", "0"]);
        assert_eq!(pieces[1].bbox.x, 100.0);
        assert_eq!(pieces[1].char_x_offsets, vec![100.0]);
    }

    #[test]
    fn a_drawn_space_widened_by_word_spacing_keeps_one_span() {
        let mut span = span_with_glyphs("A B", vec![5.0, 55.0, 5.0], Vec::new());
        span.word_spacing = 50.0;

        let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &HashMap::new());

        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "A B");
    }

    #[test]
    fn an_inferred_space_over_a_cell_gap_splits_despite_word_spacing() {
        let mut span = span_with_glyphs("3 0", vec![5.0, 55.0, 5.0], Vec::new());
        span.word_spacing = 50.0;
        span.inferred_space_offsets = vec![1];

        let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &HashMap::new());
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["3", "0"]);
    }

    #[test]
    fn a_word_spaced_space_drawn_after_the_pen_is_set_back_splits_the_columns() {
        let mut span = span_with_glyphs("38 17", vec![5.0, -20.0, 60.0, 5.0, 5.0], Vec::new());
        span.word_spacing = 9.0;

        let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &HashMap::new());
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["38", "17"]);
        assert_eq!(pieces[0].bbox.x, 0.0);
        assert_eq!(pieces[1].bbox.x, 45.0);
    }

    #[test]
    fn non_monotonic_offsets_fall_back_to_widths_and_drop_the_offsets() {
        let span = span_with_glyphs("30", vec![50.0, 5.0], vec![5.0, 0.0]);

        let pieces = split_spans_at_glyph_gaps(vec![span], &HashSet::new(), &HashMap::new());
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["3", "0"]);
        assert_eq!(pieces[0].bbox.x, 0.0);
        assert_eq!(pieces[1].bbox.x, 50.0);
        assert!(pieces.iter().all(|piece| piece.char_x_offsets.is_empty()));
    }

    /// A string of two points, `tracked` so that "0044" and "018" fit between its glyphs. The pen
    /// left the room from the end of the first point, 2.5 units wide, to the origin of the second.
    fn points(text: &str) -> TextSpan {
        let mut span = span_with_glyphs(text, vec![37.0, 2.5], vec![0.0, 37.0]);
        span.bbox.width = 39.5;
        span.set_ink_x_range(Some((0.0, 39.5)));
        span.set_ink_rooms(vec![room(0.0, 2.5, 37.0)]);
        span.sequence = 2;
        span
    }

    fn room(before: f32, from: f32, to: f32) -> crate::layout::InkRoom {
        crate::layout::InkRoom { before, from, to }
    }

    fn filler(x: f32, width: f32) -> TextSpan {
        let mut span = span_with_glyphs("1", vec![width], vec![x]);
        span.bbox = Rect::new(x, 0.0, width, 10.0);
        span.char_x_offsets = Vec::new();
        span.sequence = 1;
        span
    }

    fn point(x: f32) -> TextSpan {
        let mut span = filler(x, 2.5);
        span.text = ".".to_string();
        span
    }

    fn inferred_space(x: f32) -> TextSpan {
        let mut span = filler(x, 0.25);
        span.text = " ".to_string();
        span.offset_semantic = true;
        span.sequence = 0;
        span
    }

    fn texts(spans: &[TextSpan]) -> Vec<&str> {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn cut_around(spans: Vec<TextSpan>) -> Vec<TextSpan> {
        split_spans_around_ink(spans, &mut AHashSet::new())
    }

    /// The cut of `spans` behind a number that ends before them, so that their spaces can be filled.
    fn cut_behind_number(mut spans: Vec<TextSpan>) -> Vec<TextSpan> {
        spans.insert(0, filler(-5.0, 5.0));
        cut_around(spans)
    }

    #[test]
    fn cut_around_ink_leaves_ink_on_a_glyphs_own_width() {
        let mut wide = points("..");
        wide.set_ink_rooms(vec![room(0.0, 36.0, 37.0)]);
        assert_eq!(texts(&cut_around(vec![wide, filler(2.5, 20.0)])), ["..", "1"]);
    }

    #[test]
    fn cut_around_ink_leaves_a_span_with_no_room() {
        let mut whole = points("..");
        whole.set_ink_rooms(Vec::new());
        assert_eq!(texts(&cut_around(vec![whole, filler(2.5, 20.0)])), ["..", "1"]);
    }

    /// The widths put the second point at 37. The pen drew it at 30 or at 44, after a `Tm`.
    #[test]
    fn cut_around_ink_leaves_glyphs_that_the_widths_put_elsewhere_than_the_pen() {
        for (before, to) in [(0.0, 30.0), (0.0, 44.0), (1.0, 37.0)] {
            let mut moved = points("..");
            moved.set_ink_rooms(vec![room(before, 2.0, to)]);
            let spans = cut_around(vec![moved, filler(2.5, 20.0)]);
            assert_eq!(texts(&spans), ["..", "1"], "room from {before} to {to}");
        }
    }

    /// A pass that moves or resizes the span makes its ink unknown, and its rooms with it.
    #[test]
    fn cut_around_ink_leaves_a_span_that_was_moved_after_the_pen_drew_it() {
        let mut moved = points("..");
        moved.bbox.width = 39.0;
        assert_eq!(texts(&cut_around(vec![moved, filler(2.5, 20.0)])), ["..", "1"]);
        let mut cut = points("..");
        cut.set_ink_x_range(Some((0.0, 39.5)));
        assert_eq!(texts(&cut_around(vec![cut, filler(2.5, 20.0)])), ["..", "1"]);
    }

    /// The first room names no pair of glyphs, so the second is not read.
    #[test]
    fn cut_around_ink_stops_at_the_first_room_the_widths_do_not_name() {
        let mut span = span_with_glyphs("...", vec![37.0, 37.0, 2.5], Vec::new());
        span.bbox.width = 76.5;
        span.sequence = 2;
        span.set_ink_x_range(Some((0.0, 76.5)));
        span.set_ink_rooms(vec![room(0.0, 2.0, 30.0), room(37.0, 39.0, 74.0)]);
        let spans = cut_around(vec![span.clone(), filler(40.0, 20.0)]);
        assert_eq!(texts(&spans), ["...", "1"]);
        span.set_ink_rooms(vec![room(37.0, 39.0, 74.0)]);
        assert_eq!(texts(&cut_around(vec![span, filler(40.0, 20.0)])), ["..", ".", "1"]);
    }

    #[test]
    fn cut_around_ink_leaves_a_room_with_a_drawn_space() {
        let glyphs = |inferred: bool| {
            let mut span = span_with_glyphs(". .", vec![2.5, 34.5, 2.5], Vec::new());
            span.bbox.width = 39.5;
            span.sequence = 2;
            span.set_ink_x_range(Some((0.0, 39.5)));
            span.set_ink_rooms(vec![room(0.0, 2.0, 37.0)]);
            if inferred {
                span.inferred_space_offsets = vec![1];
            }
            cut_around(vec![span, filler(2.5, 20.0)]).len()
        };
        assert_eq!(glyphs(false), 2);
        assert_eq!(glyphs(true), 3);
    }

    #[test]
    fn cut_around_ink_gives_the_spaces_at_the_ends_no_width() {
        let mut span = span_with_glyphs(" .. ", vec![3.0, 37.0, 2.5, 3.0], vec![-3.0, 0.0, 37.0, 39.5]);
        span.bbox = Rect::new(-3.0, 0.0, 45.5, 10.0);
        span.sequence = 2;
        span.set_ink_x_range(Some((0.0, 39.5)));
        span.set_ink_rooms(vec![room(0.0, 2.5, 37.0)]);
        let spans = cut_around(vec![span, filler(2.5, 20.0)]);
        assert_eq!(texts(&spans), [" .", ". ", "1"]);
        assert_eq!(spans[0].char_widths, [0.0, 2.5]);
        assert_eq!(spans[1].char_widths, [2.5, 0.0]);
        assert_eq!((spans[0].bbox.x, spans[0].bbox.width), (0.0, 2.5));
        assert_eq!((spans[1].bbox.x, spans[1].bbox.width), (37.0, 2.5));
    }

    #[test]
    fn cut_around_ink_adds_no_word_boundary_and_ends_the_glyph_at_that_ink() {
        let spans = cut_around(vec![points(".."), filler(2.5, 20.0)]);
        assert_eq!(texts(&spans), [".", ".", "1"]);
        assert!(!spans[1].split_boundary_before);
        assert!((spans[0].bbox.width - 2.5).abs() < 0.01, "{}", spans[0].bbox.width);
    }

    #[test]
    fn cut_around_ink_ends_a_glyph_at_its_own_width_in_a_room_wider_than_it() {
        let spans = cut_around(vec![points(".."), filler(20.0, 5.0)]);
        assert_eq!(texts(&spans), [".", ".", "1"]);
        assert!((spans[0].bbox.width - 2.5).abs() < 0.01, "{}", spans[0].bbox.width);
    }

    #[test]
    fn cut_around_ink_keeps_the_ink_range_of_a_narrowed_glyph() {
        let spans = cut_around(vec![points(".."), filler(2.2, 20.0)]);
        assert!((spans[0].bbox.width - 2.2).abs() < 0.01, "{}", spans[0].bbox.width);
        assert_eq!(spans[0].ink_x_range(), Some((0.0, spans[0].bbox.width)));
    }

    /// A glyph 0.02 em wide leaves a room that ink at or before its origin still fits. A cut there
    /// would leave the glyph no width, or less than none.
    #[test]
    fn cut_around_ink_leaves_a_narrow_glyph_that_the_ink_in_its_room_does_not_follow() {
        for left in [-0.2, 0.0] {
            let mut narrow = points("..");
            narrow.set_ink_rooms(vec![room(0.0, 0.2, 37.0)]);
            assert_eq!(
                texts(&cut_around(vec![narrow, filler(left, 20.0)])),
                ["..", "1"],
                "{left}"
            );
        }
        let mut narrow = points("..");
        narrow.set_ink_rooms(vec![room(0.0, 0.2, 37.0)]);
        let spans = cut_around(vec![narrow, filler(0.1, 20.0)]);
        assert_eq!(texts(&spans), [".", ".", "1"]);
        assert!((spans[0].bbox.width - 0.1).abs() < 0.01, "{}", spans[0].bbox.width);
        // Ink before the origin does not hide the ink after it, which fills the room.
        let mut narrow = points("..");
        narrow.set_ink_rooms(vec![room(0.0, 0.2, 37.0)]);
        let spans = cut_around(vec![narrow, filler(-0.2, 20.0), filler(0.1, 20.0)]);
        assert_eq!(texts(&spans), [".", ".", "1", "1"]);
        assert!((spans[0].bbox.width - 0.1).abs() < 0.01, "{}", spans[0].bbox.width);
    }

    /// Ink that starts at the next float after the origin of the glyph leaves it a width far under
    /// the float spacing of the old width. The box keeps that width.
    #[test]
    fn cut_around_ink_keeps_the_box_of_a_glyph_cut_to_the_smallest_width() {
        let width = 0.0_f32.next_up();
        let mut narrow = points("..");
        narrow.set_ink_rooms(vec![room(0.0, 0.2, 37.0)]);
        let spans = cut_around(vec![narrow, filler(width, 20.0)]);
        assert_eq!(texts(&spans), [".", ".", "1"]);
        assert_eq!(spans[0].char_widths, [width]);
        assert_eq!(spans[0].bbox.width, width);
        assert_eq!(spans[0].ink_x_range(), Some((0.0, width)));
    }

    /// The piece before a gap keeps glyphs at `origins`, and ink starts one float after the last of
    /// them. Its box and its ink range end at the same edge, past that origin.
    #[test]
    fn cut_around_ink_ends_a_kept_piece_past_the_origin_of_its_last_glyph() {
        let cases: [&[f32]; 10] = [
            &[0.0],
            &[500.0],
            &[0.0, 0.1],
            &[500.0, 500.1],
            &[0.0, 0.1, 0.3, 0.7, 1.5, 3.1, 6.3],
            &[500.0, 500.1, 500.3, 500.7, 501.5, 503.1, 506.3],
            // Spacing: the steps between the origins are far over a glyph width.
            &[0.0, 12.3, 24.7],
            &[500.0, 512.3, 524.7],
            // The float step at the size of the width is larger than the one at the last origin.
            &[-300.0, 250.0],
            &[-10.0, 3.0],
        ];
        for origins in cases {
            let (first, last) = (origins[0], origins[origins.len() - 1]);
            let next = last + 37.0;
            let mut offsets = origins.to_vec();
            offsets.push(next);
            let mut advances: Vec<f32> = offsets.windows(2).map(|pair| pair[1] - pair[0]).collect();
            advances.push(2.5);
            let mut span = span_with_glyphs(&".".repeat(offsets.len()), advances, offsets);
            span.bbox = Rect::new(first, 0.0, next + 2.5 - first, 10.0);
            span.set_ink_x_range(Some((first, next + 2.5)));
            span.set_ink_rooms(vec![room(last, last + 0.2, next)]);
            span.sequence = 2;
            let spans = cut_around(vec![span, filler(last.next_up(), 20.0)]);
            let kept = &spans[0];
            assert_eq!(kept.text, ".".repeat(origins.len()), "{origins:?}");
            let right = kept.bbox.x + kept.bbox.width;
            assert!(right > last, "{origins:?}: {right} not past {last}");
            let width = kept.bbox.width;
            let step = (last.next_up() - last).max(width.next_up() - width);
            assert!(right - last <= 2.0 * step, "{origins:?}: {right} far after {last}");
            assert_eq!(kept.ink_x_range(), Some((first, right)), "{origins:?}");
        }
    }

    /// The room starts one float under the origin at 512, where the float step is half of the step
    /// at the origin, and ink starts at the origin. The width is half a step there.
    #[test]
    fn cut_around_ink_ends_a_glyph_past_its_origin_under_the_float_step_there() {
        let mut span = span_with_glyphs("..", vec![37.0, 2.5], vec![512.0, 549.0]);
        span.bbox = Rect::new(512.0, 0.0, 39.5, 10.0);
        span.set_ink_x_range(Some((512.0, 551.5)));
        span.set_ink_rooms(vec![room(512.0_f32.next_down(), 512.2, 549.0)]);
        span.sequence = 2;
        let spans = cut_around(vec![span, filler(512.0, 20.0)]);
        assert_eq!(texts(&spans), [".", ".", "1"]);
        let right = spans[0].bbox.x + spans[0].bbox.width;
        assert_eq!(right, 512.0_f32.next_up());
        assert_eq!(spans[0].ink_x_range(), Some((512.0, right)));
    }

    /// A width far under the float step at the origin starts at that step, not at its own value,
    /// which is hundreds of millions of floats below it.
    #[test]
    fn width_past_starts_at_the_float_step_of_the_origin() {
        assert_eq!(width_past(500.0, 500.0, 1e-45), 500.0_f32.next_up() - 500.0);
    }

    /// Origins 0, 0.1 and 37: the sum of the old advances minus the second, plus its new advance,
    /// ends before the second origin.
    #[test]
    fn cut_around_ink_takes_a_kept_box_from_the_updated_advances() {
        let ink = 0.1_f32.next_up();
        let mut span = span_with_glyphs("...", vec![0.1, 5.0, 2.5], vec![0.0, 0.1, 37.0]);
        span.bbox.width = 39.5;
        span.set_ink_x_range(Some((0.0, 39.5)));
        span.set_ink_rooms(vec![room(0.1, 0.3, 37.0)]);
        span.sequence = 2;
        let spans = cut_around(vec![span, filler(ink, 20.0)]);
        assert_eq!(texts(&spans), ["..", ".", "1"]);
        assert_eq!(spans[0].bbox.width, ink);
        assert_eq!(spans[0].ink_x_range(), Some((0.0, ink)));
    }

    #[test]
    fn cut_around_ink_uses_the_width_of_the_glyph_before_the_gap() {
        let mut mixed = span_with_glyphs("1i", vec![18.0, 2.75], vec![0.0, 18.0]);
        mixed.bbox.width = 20.75;
        mixed.set_ink_x_range(Some((0.0, 20.75)));
        mixed.set_ink_rooms(vec![room(0.0, 5.0, 18.0)]);
        let spans = cut_around(vec![mixed, point(5.0)]);
        assert_eq!(texts(&spans), ["1", "i", "."]);
        assert_eq!(spans[0].ink_x_range(), Some((0.0, 5.0)));
    }

    #[test]
    fn cut_around_ink_counts_new_pieces_across_the_page() {
        let mut two_gaps = span_with_glyphs("...", vec![37.0, 37.0, 2.5], vec![0.0, 37.0, 74.0]);
        two_gaps.bbox.width = 76.5;
        two_gaps.sequence = 2;
        two_gaps.set_ink_x_range(Some((0.0, 76.5)));
        two_gaps.set_ink_rooms(vec![room(0.0, 2.0, 37.0), room(37.0, 39.0, 74.0)]);
        let inputs = vec![two_gaps, filler(5.0, 10.0), filler(42.0, 10.0)];
        let mut ocr_layer = AHashSet::new();
        ocr_layer.insert(SpanKey::of(&inputs[0]));
        let original_layer = ocr_layer.clone();
        let refused = split_spans_around_ink_with_limit(inputs.clone(), &mut ocr_layer, 1, MAX_INK_COMPARES);
        assert_eq!(texts(&refused), ["...", "1", "1"]);
        assert_eq!(ocr_layer, original_layer);
        let admitted = split_spans_around_ink_with_limit(inputs, &mut ocr_layer, 2, MAX_INK_COMPARES);
        assert_eq!(texts(&admitted), [".", ".", ".", "1", "1"]);
    }

    #[test]
    fn cut_around_ink_keeps_inferred_space_inside_a_digit_span() {
        let spans = cut_around(vec![filler(0.0, 20.0), inferred_space(5.0), point(5.0)]);
        assert_eq!(texts(&spans), ["1", " ", "."]);
    }

    /// Operators drawn as one string around the digits, before them, run over the space.
    #[test]
    fn cut_around_ink_drops_the_inferred_space_a_longer_string_runs_over() {
        let mut operators = filler(0.0, 40.0);
        operators.text = "=+".to_string();
        let spans = cut_around(vec![operators, filler(2.0, 3.0), inferred_space(5.0), point(5.0)]);
        assert_eq!(texts(&spans), ["=+", "1", "."]);
    }

    #[test]
    fn cut_around_ink_leaves_ink_that_starts_on_the_glyph() {
        let spans = cut_around(vec![points(".."), filler(1.0, 20.0)]);
        assert_eq!(texts(&spans), ["..", "1"]);
    }

    #[test]
    fn cut_around_ink_leaves_another_baseline() {
        let mut other = filler(2.5, 20.0);
        other.bbox.y = 0.5;
        assert_eq!(texts(&cut_around(vec![points(".."), other])), ["..", "1"]);
    }

    #[test]
    fn cut_around_ink_leaves_right_to_left_letters() {
        let spans = cut_around(vec![points(".\u{5d0}"), filler(2.5, 20.0)]);
        assert_eq!(spans.len(), 2);
    }

    #[test]
    fn cut_around_ink_drops_only_the_inferred_space_a_point_lands_on() {
        let mut drawn_space = inferred_space(20.0);
        drawn_space.offset_semantic = false;
        let spans = cut_around(vec![
            points(".."),
            filler(2.5, 17.5),
            point(20.0),
            inferred_space(20.0),
            drawn_space,
            inferred_space(60.0),
        ]);
        assert_eq!(texts(&spans), [".", ".", "1", ".", " ", " "]);
    }

    #[test]
    fn cut_around_ink_keeps_the_inferred_space_a_letter_or_digit_lands_on() {
        assert_eq!(
            texts(&cut_behind_number(vec![inferred_space(2.5), filler(2.5, 20.0)])),
            ["1", " ", "1"]
        );
    }

    #[test]
    fn cut_around_ink_keeps_the_inferred_space_before_a_point() {
        let spans = cut_behind_number(vec![inferred_space(2.5), point(10.0)]);
        assert_eq!(texts(&spans), ["1", " ", "."]);
    }

    #[test]
    fn cut_around_ink_keeps_the_inferred_space_a_point_does_not_start_at() {
        let spans = cut_behind_number(vec![inferred_space(2.5), point(-10.0)]);
        assert_eq!(texts(&spans), ["1", " ", "."]);
        // A point of no width cannot be the next ink that starts inside itself. ~keep
        let mut thin = point(10.0);
        thin.bbox.width = 0.0;
        let spans = cut_behind_number(vec![inferred_space(2.5), thin]);
        assert_eq!(texts(&spans), ["1", " ", "."]);
    }

    #[test]
    fn cut_around_ink_keeps_the_inferred_space_a_dot_leader_runs_through() {
        let mut leader = point(2.5);
        leader.bbox.width = 30.0;
        let spans = cut_behind_number(vec![inferred_space(2.5), leader, filler(10.0, 5.0)]);
        assert_eq!(texts(&spans), ["1", " ", ".", "1"]);
    }

    #[test]
    fn cut_around_ink_takes_no_blank_span_for_the_next_ink() {
        let mut blank = filler(3.5, 5.0);
        blank.text = " ".to_string();
        let spans = cut_behind_number(vec![inferred_space(2.5), point(2.5), blank]);
        assert_eq!(texts(&spans), ["1", ".", " "]);
    }

    #[test]
    fn cut_around_ink_leaves_a_number_that_reaches_past_the_gap() {
        assert_eq!(texts(&cut_around(vec![points(".."), filler(2.5, 60.0)])), ["..", "1"]);
    }

    #[test]
    fn cut_around_ink_leaves_ink_that_is_no_number_beside_a_point() {
        let mut letter = filler(2.5, 20.0);
        letter.text = "x".to_string();
        assert_eq!(texts(&cut_around(vec![points(".."), letter])), ["..", "x"]);
    }

    #[test]
    fn cut_around_ink_keeps_a_space_drawn_after_the_ink_on_it() {
        let mut space = inferred_space(2.5);
        space.sequence = 2;
        assert_eq!(texts(&cut_behind_number(vec![point(2.5), space])), ["1", ".", " "]);
    }

    #[test]
    fn cut_around_ink_keeps_the_inferred_space_of_a_right_to_left_line() {
        let mut letters = filler(60.0, 5.0);
        letters.text = "\u{5d0}".to_string();
        let spans = cut_behind_number(vec![inferred_space(2.5), point(2.5), letters]);
        assert_eq!(texts(&spans), ["1", " ", ".", "\u{5d0}"]);
    }

    #[test]
    fn cut_around_ink_ignores_ink_that_does_not_run_across_the_page() {
        let turn: [fn(&mut TextSpan); 3] = [
            |ink| ink.wmode = 1,
            |ink| ink.rotation_degrees = 90.0,
            |ink| ink.mirrored = true,
        ];
        for turn in turn {
            let mut ink = filler(2.5, 20.0);
            turn(&mut ink);
            assert_eq!(texts(&cut_around(vec![points(".."), ink])), ["..", "1"]);
        }
    }

    /// Only a number fills a room beside a point: the letter that starts left of the room's end
    /// does not end the point there. Of two numbers, the left one does.
    #[test]
    fn cut_around_ink_takes_the_number_of_two_strings_in_one_room() {
        let mut letter = filler(2.1, 5.0);
        letter.text = "x".to_string();
        let spans = cut_around(vec![points(".."), filler(10.0, 5.0), letter]);
        assert_eq!(texts(&spans), [".", ".", "1", "x"]);
        assert!((spans[0].bbox.width - 2.5).abs() < 0.01, "{}", spans[0].bbox.width);
        let spans = cut_around(vec![points(".."), filler(10.0, 5.0), filler(2.1, 5.0)]);
        assert!((spans[0].bbox.width - 2.1).abs() < 0.01, "{}", spans[0].bbox.width);
    }

    #[test]
    fn cut_around_ink_leaves_a_point_drawn_before_its_digit() {
        let mut late_digit = filler(2.5, 20.0);
        late_digit.sequence = 3;
        assert_eq!(texts(&cut_around(vec![points(".."), late_digit])), ["..", "1"]);
        let digits = |point_drawn: usize| {
            let mut early_point = point(2.5);
            early_point.sequence = point_drawn;
            let mut digits = points("..");
            digits.text = "11".to_string();
            cut_around(vec![digits, early_point]).len()
        };
        assert_eq!(digits(1), 2);
        assert_eq!(digits(3), 3);
    }

    /// The pieces that the first cut makes of one string share its sequence. Between two of them a
    /// number counts as drawn before the point, and a point does not count as drawn after the digit.
    #[test]
    fn cut_around_ink_reads_an_equal_sequence_as_a_number_before_its_point() {
        let mut number = filler(2.5, 20.0);
        number.sequence = 2;
        assert_eq!(texts(&cut_around(vec![points(".."), number])), [".", ".", "1"]);
        let mut late_point = point(2.5);
        late_point.sequence = 2;
        let mut digits = points("..");
        digits.text = "11".to_string();
        assert_eq!(texts(&cut_around(vec![digits, late_point])), ["11", "."]);
    }

    /// One room on a baseline with two inks takes two comparisons.
    #[test]
    fn cut_around_ink_keeps_the_spans_of_a_page_over_the_comparison_limit() {
        let inputs = vec![points(".."), filler(2.5, 20.0)];
        let split =
            |limit| split_spans_around_ink_with_limit(inputs.clone(), &mut AHashSet::new(), MAX_CUT_GAPS, limit);
        assert_eq!(texts(&split(1)), ["..", "1"]);
        assert_eq!(texts(&split(2)), [".", ".", "1"]);
    }

    /// One inferred space on a baseline with two inks takes six comparisons.
    #[test]
    fn cut_around_ink_keeps_the_space_of_a_page_over_the_comparison_limit() {
        let inputs = vec![filler(-5.0, 5.0), inferred_space(2.5), point(2.5)];
        let split =
            |limit| split_spans_around_ink_with_limit(inputs.clone(), &mut AHashSet::new(), MAX_CUT_GAPS, limit);
        assert_eq!(texts(&split(5)), ["1", " ", "."]);
        assert_eq!(texts(&split(6)), ["1", "."]);
    }

    #[test]
    fn cut_around_ink_finds_each_right_to_left_baseline_in_any_order() {
        let mut letters = filler(60.0, 5.0);
        letters.text = "\u{5d0}".to_string();
        let mut higher = letters.clone();
        higher.bbox.y = 20.0;
        let spans = cut_around(vec![higher, letters, points(".."), filler(2.5, 20.0)]);
        assert_eq!(texts(&spans), ["\u{5d0}", "\u{5d0}", "..", "1"]);
    }

    #[test]
    fn cut_around_ink_keeps_ocr_layer_marks_on_every_piece() {
        let span = points("..");
        let mut marks = AHashSet::from_iter([SpanKey::of(&span)]);
        let spans = split_spans_around_ink(vec![span, filler(2.5, 20.0)], &mut marks);
        assert!(marks.contains(&SpanKey::of(&spans[1])));
    }
}
