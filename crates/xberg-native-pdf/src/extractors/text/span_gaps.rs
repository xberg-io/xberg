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

use super::*;
use crate::layout::TextStyles;
use std::collections::{HashMap, HashSet};

/// Multiple of the font size, widened as the glyphs are, above which the advance from one glyph origin to the next
/// is a cell or column gap rather than spacing inside a word.
const CELL_GAP_FONT_SIZE_RATIO: f32 = 2.0;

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

fn split_span_at_glyph_gaps(mut span: TextSpan, word_spaced: bool, stretch: f32) -> Vec<TextSpan> {
    // The curved run already has explicit per-glyph boxes and word spaces.
    if span.glyph_geometry.is_some() {
        return vec![span];
    }
    let Some((chars, positions, positions_from_offsets)) = measure_glyphs(&span) else {
        return vec![span];
    };
    let threshold = span.font_size * stretch * CELL_GAP_FONT_SIZE_RATIO;
    let segments = visible_segments(&span, &chars, &positions, threshold, word_spaced);
    if segments.len() < 2 {
        return vec![span];
    }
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
    segments
        .into_iter()
        .map(|(first, last)| {
            let mut piece = build_piece(&span, &glyphs, first, last, threshold, median_width);
            if !positions_from_offsets {
                piece.char_x_offsets.clear();
            }
            piece.set_ink_x_range(had_ink.then_some((piece.bbox.x, piece.bbox.x + piece.bbox.width)));
            piece
        })
        .collect()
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

fn build_piece(
    shell: &TextSpan,
    glyphs: &Glyphs,
    first: usize,
    last: usize,
    threshold: f32,
    median_width: f32,
) -> TextSpan {
    let byte_start = glyphs.chars[first].0;
    let byte_end = glyphs.chars[last].0 + glyphs.chars[last].1.len_utf8();
    let x = glyphs.positions[first];
    let glyph_widths: Vec<f32> = (first..=last)
        .map(|index| {
            if index < last {
                glyphs.positions[index + 1] - glyphs.positions[index]
            } else {
                last_glyph_width(glyphs, index, threshold, median_width)
            }
        })
        .collect();
    let width: f32 = glyph_widths.iter().sum();
    let mut piece = shell.clone();
    piece.text = glyphs.text[byte_start..byte_end].to_string();
    piece.bbox.x = x;
    piece.bbox.width = width;
    piece.char_widths = glyph_widths;
    piece.char_x_offsets = if glyphs.char_x_offsets.len() == glyphs.chars.len() {
        glyphs.char_x_offsets[first..=last].to_vec()
    } else {
        Vec::new()
    };
    let inferred = &glyphs.inferred_space_offsets;
    // `inferred_space_offsets` is kept sorted by its producers; partition_point relies on that.
    let from = inferred.partition_point(|&offset| offset < byte_start);
    let to = inferred.partition_point(|&offset| offset < byte_end);
    piece.inferred_space_offsets = inferred[from..to].iter().map(|offset| offset - byte_start).collect();
    piece.style = glyphs.style.as_ref().and_then(|style| style.slice(first, last + 1));
    if first > 0 {
        piece.split_boundary_before = true;
    }
    piece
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
            glyph_geometry: None,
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
}
