//! Split one horizontal span at the large glyph gaps that separate table cells.
//!
//! Some producers draw several narrow table cells in one `Tj` string with tracking
//! (`Tc`) or in one `TJ` array with per-glyph offsets that cancel the tracking inside
//! a cell. The cells have no space glyph between them, so the span's text fuses
//! neighbouring values (`3` and `0` become `30`) and its single advance covers every
//! cell. Splitting on the measured glyph advances keeps each cell's own box and text.

use super::*;
use std::ops::Range;

/// Multiple of the font size above which the advance from one glyph origin to the next
/// is a cell or column gap rather than spacing inside a word.
const CELL_GAP_FONT_SIZE_RATIO: f32 = 2.0;

pub(super) fn split_spans_at_glyph_gaps(spans: Vec<TextSpan>) -> Vec<TextSpan> {
    spans
        .into_iter()
        .flat_map(|span| match split_span_at_glyph_gaps(&span) {
            Some(pieces) => pieces,
            None => vec![span],
        })
        .collect()
}

fn split_span_at_glyph_gaps(span: &TextSpan) -> Option<Vec<TextSpan>> {
    let chars: Vec<(usize, char)> = span.text.char_indices().collect();
    if chars.len() < 2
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
    let threshold = span.font_size * CELL_GAP_FONT_SIZE_RATIO;
    let median_width = glyph_width_median(span, &chars, &positions, threshold);
    let mut pieces = Vec::new();
    let mut start = 0;
    for index in 1..chars.len() {
        if positions[index] - positions[index - 1] > threshold {
            if let Some(mut piece) = build_piece(span, &chars, &positions, start..index, threshold, median_width) {
                if !positions_from_offsets {
                    piece.char_x_offsets.clear();
                }
                pieces.push(piece);
            }
            start = index;
        }
    }
    if let Some(mut piece) = build_piece(span, &chars, &positions, start..chars.len(), threshold, median_width) {
        if !positions_from_offsets {
            piece.char_x_offsets.clear();
        }
        pieces.push(piece);
    }
    (pieces.len() > 1).then_some(pieces)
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
    span: &TextSpan,
    chars: &[(usize, char)],
    positions: &[f32],
    range: Range<usize>,
    threshold: f32,
    median_width: f32,
) -> Option<TextSpan> {
    let first = range.clone().find(|&index| !chars[index].1.is_whitespace())?;
    let last = range.rev().find(|&index| !chars[index].1.is_whitespace())?;
    let byte_start = chars[first].0;
    let byte_end = chars[last].0 + chars[last].1.len_utf8();
    let x = positions[first];
    let glyph_widths: Vec<f32> = (first..=last)
        .map(|index| {
            if index < last {
                positions[index + 1] - positions[index]
            } else {
                last_glyph_width(span, chars, positions, index, threshold, median_width)
            }
        })
        .collect();
    let width: f32 = glyph_widths.iter().sum();
    let right = x + width;
    let mut piece = span.clone();
    piece.text = span.text[byte_start..byte_end].to_string();
    piece.bbox.x = x;
    piece.bbox.width = width;
    piece.char_widths = glyph_widths;
    piece.char_x_offsets = if span.char_x_offsets.len() == chars.len() {
        span.char_x_offsets[first..=last].to_vec()
    } else {
        Vec::new()
    };
    piece.inferred_space_offsets = span
        .inferred_space_offsets
        .iter()
        .copied()
        .filter(|&offset| offset >= byte_start && offset < byte_end)
        .map(|offset| offset - byte_start)
        .collect();
    piece.style = span.style.as_ref().and_then(|style| style.slice(first, last + 1));
    let had_ink = span.ink_x_range().is_some();
    piece.set_ink_x_range(had_ink.then_some((x, right)));
    if piece.split_boundary_before || first > 0 {
        piece.split_boundary_before = true;
    }
    Some(piece)
}

fn last_glyph_width(
    span: &TextSpan,
    chars: &[(usize, char)],
    positions: &[f32],
    index: usize,
    threshold: f32,
    median_width: f32,
) -> f32 {
    if Some(index) == last_visible_char(chars)
        && let Some((_, ink_end)) = span.ink_x_range()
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

    #[test]
    fn trailing_whitespace_after_a_gap_does_not_abort_the_split() {
        let span = span_with_glyphs("30   ", vec![5.0; 5], vec![0.0, 100.0, 200.0, 205.0, 210.0]);

        let pieces = split_spans_at_glyph_gaps(vec![span]);
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["3", "0"]);
        assert_eq!(pieces[1].bbox.x, 100.0);
        assert_eq!(pieces[1].char_x_offsets, vec![100.0]);
    }

    #[test]
    fn non_monotonic_offsets_fall_back_to_widths_and_drop_the_offsets() {
        let span = span_with_glyphs("30", vec![50.0, 5.0], vec![5.0, 0.0]);

        let pieces = split_spans_at_glyph_gaps(vec![span]);
        let texts: Vec<&str> = pieces.iter().map(|piece| piece.text.as_str()).collect();

        assert_eq!(texts, vec!["3", "0"]);
        assert_eq!(pieces[0].bbox.x, 0.0);
        assert_eq!(pieces[1].bbox.x, 50.0);
        assert!(pieces.iter().all(|piece| piece.char_x_offsets.is_empty()));
    }
}
