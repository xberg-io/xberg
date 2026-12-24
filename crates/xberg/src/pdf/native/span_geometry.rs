//! Span orientation predicates and upright-frame geometry shared by the
//! xberg_native_pdf span pipeline.
//!
//! # Why rotated spans need their own frame
//!
//! xberg_native_pdf reports the content-stream text-matrix rotation of every run in
//! [`TextSpan::rotation_degrees`]. For such a run:
//!
//! * `bbox.x` / `bbox.y` are **page-space** coordinates of the run origin, and
//! * `bbox.width` / `bbox.height` are **flattened onto the run's own axis** —
//!   `width` is the sum of the glyph advances along the rotated baseline and
//!   `height` is the font extent perpendicular to it.
//!
//! xberg_native_pdf states this itself (`document.rs`: "a rotated run's glyphs advance
//! along a rotated axis, but the span bbox flattens them onto the x-axis
//! (width = Σ glyph advances, height = font)") and relies on it in
//! `order_rotated_blocks`, which rotates each origin by `-rotation_degrees`
//! before applying the ordinary row-aware comparator.
//!
//! Consequently any gap/overlap arithmetic that assumes an upright axis is
//! wrong for rotated runs: for 90-degree text the reading direction is a step
//! along page-y and the "next line" is a step along page-x. Rotating only the
//! **origin** back into an upright frame — the width/height are already
//! expressed there — makes every existing upright heuristic correct again
//! without transforming the page as a whole.
//!
//! For unrotated spans every function here is the identity on `bbox`, so
//! rotation-0 pages (the overwhelming majority) are byte-identical.

use xberg_native_pdf::layout::TextSpan;

/// True when the span is drawn with an upright (unrotated) text matrix.
pub(crate) fn is_unrotated(span: &TextSpan) -> bool {
    span.rotation_degrees.abs() <= f32::EPSILON
}

/// True when two spans are drawn with the same text-matrix rotation.
///
/// Only same-rotation spans may be compared geometrically: their bboxes are
/// flattened onto different axes otherwise.
pub(crate) fn has_same_rotation(first: &TextSpan, second: &TextSpan) -> bool {
    (first.rotation_degrees - second.rotation_degrees).abs() <= f32::EPSILON
}

/// True when the span's *writing mode* is horizontal left-to-right.
///
/// This deliberately says nothing about `rotation_degrees`. A rotated table
/// header is still horizontal LTR text — it is merely painted along a rotated
/// baseline — so joining, spacing, and row-reset decisions between two spans of
/// **equal** rotation remain valid. Callers whose arithmetic genuinely assumes
/// the page axis should use [`is_horizontal_ltr`] instead.
pub(crate) fn is_ltr_writing_mode(span: &TextSpan) -> bool {
    span.wmode == 0 && !span.rtl_draw_logical
}

/// True when the span is horizontal LTR **and** painted on the page axis.
///
/// Use this only where the surrounding arithmetic is expressed in raw page
/// coordinates and cannot be lifted into the span's upright frame.
pub(crate) fn is_horizontal_ltr(span: &TextSpan) -> bool {
    is_ltr_writing_mode(span) && is_unrotated(span)
}

/// The span origin rotated back into the span's own upright reading frame.
///
/// Returns `(advance_axis, cross_axis)`. Mirrors the `-rotation_degrees`
/// rotation xberg_native_pdf's `order_rotated_blocks` applies before sorting, so
/// ordering and separator decisions agree with the order spans arrive in.
pub(crate) fn upright_origin(span: &TextSpan) -> (f32, f32) {
    if is_unrotated(span) {
        return (span.bbox.x, span.bbox.y);
    }
    let (sin, cos) = (-span.rotation_degrees).to_radians().sin_cos();
    (
        span.bbox.x * cos - span.bbox.y * sin,
        span.bbox.x * sin + span.bbox.y * cos,
    )
}

/// Midpoint along the flattened advance axis, projected into page coordinates. ~keep
pub(crate) fn page_advance_midpoint(span: &TextSpan) -> (f32, f32) {
    let half_advance = span.bbox.width * 0.5;
    if is_unrotated(span) {
        return (span.bbox.x + half_advance, span.bbox.y);
    }
    let (sin, cos) = span.rotation_degrees.to_radians().sin_cos();
    (span.bbox.x + half_advance * cos, span.bbox.y + half_advance * sin)
}

/// `(start, end)` of the span along its own advance axis.
///
/// Equivalent to `(bbox.x, bbox.x + bbox.width)` for unrotated spans.
pub(crate) fn upright_advance_extent(span: &TextSpan) -> (f32, f32) {
    let (start, _) = upright_origin(span);
    (start, start + span.bbox.width)
}

/// Whether the smaller span actually sits beside the larger one, as a sub/superscript does.
/// Two unrelated runs far apart on the page are not a script pair even when one is much smaller.
pub(crate) fn script_pair_horizontally_near(base: &TextSpan, script: &TextSpan) -> bool {
    let (base_start, base_end) = upright_advance_extent(base);
    let (script_start, script_end) = upright_advance_extent(script);
    let reach = base.font_size.max(1.0);
    script_end >= base_start - reach && script_start <= base_end + reach
}

/// A smaller span off its symbol's baseline, lowered or raised by its matrix or by `Ts`, is a script
/// of that symbol, such as `c` with subscript `B`. The size and rise bounds are those of
/// `needs_numeric_script_boundary`. ~keep
pub(crate) fn is_script_of(base: &TextSpan, script: &TextSpan) -> bool {
    script.font_size < base.font_size * 0.8
        && (script.text_rise.abs() >= 0.10 || (script.bbox.y - base.bbox.y).abs() >= base.font_size * 0.1)
}

/// Whether a seam of the fragmented rebuild keeps the line's word-gap test, half the line's largest
/// font size, instead of the right span's own size: a script on its symbol, or a CJK seam character
/// on either side. A script joins at gaps that are wide in its own size. Han and kana mark no word
/// with a gap; Korean separates words with spaces, but Hangul keeps the line's test too, so that its
/// reading stays as at the base. ~keep
pub(crate) fn keeps_line_word_gap(prev: &TextSpan, span: &TextSpan) -> bool {
    is_script_of(prev, span)
        || prev.text.chars().next_back().is_some_and(is_cjk_seam_char)
        || span.text.chars().next().is_some_and(is_cjk_seam_char)
}

/// A CJK character (Han, kana or Hangul), CJK punctuation (U+3000 to U+303F) or a fullwidth or
/// halfwidth form (U+FF00 to U+FFEF): the blocks the native span assembler's CJK test knows. ~keep
fn is_cjk_seam_char(c: char) -> bool {
    crate::pdf::structure::lines::is_cjk_char(c) || matches!(c as u32, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

/// `(low, high)` of the span on its own cross axis (the axis lines stack along).
///
/// Equivalent to `(bbox.y, bbox.y + bbox.height)` for unrotated spans.
pub(crate) fn upright_cross_extent(span: &TextSpan) -> (f32, f32) {
    let (_, low) = upright_origin(span);
    (low, low + span.bbox.height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use xberg_native_pdf::geometry::Rect;

    fn rotated_span(x: f32, y: f32, width: f32, height: f32, rotation_degrees: f32) -> TextSpan {
        TextSpan {
            text: "x".to_string(),
            bbox: Rect { x, y, width, height },
            font_size: height,
            rotation_degrees,
            ..TextSpan::default()
        }
    }

    #[test]
    fn should_return_raw_bbox_when_span_is_unrotated() {
        let span = rotated_span(100.0, 700.0, 40.0, 10.0, 0.0);

        assert_eq!(upright_origin(&span), (100.0, 700.0));
        assert_eq!(upright_advance_extent(&span), (100.0, 140.0));
        assert_eq!(upright_cross_extent(&span), (700.0, 710.0));
    }

    #[test]
    fn should_swap_axes_when_span_is_rotated_ninety_degrees() {
        let span = rotated_span(100.0, 700.0, 40.0, 10.0, 90.0);

        let (advance, cross) = upright_origin(&span);
        // -90 degrees: (x, y) -> (y, -x). ~keep
        assert!((advance - 700.0).abs() < 1e-3, "advance axis was {advance}");
        assert!((cross - -100.0).abs() < 1e-3, "cross axis was {cross}");
        let (start, end) = upright_advance_extent(&span);
        assert!((start - 700.0).abs() < 1e-3 && (end - 740.0).abs() < 1e-3);
    }

    #[test]
    fn should_treat_rotated_span_as_ltr_writing_mode_but_not_horizontal_ltr() {
        let span = rotated_span(100.0, 700.0, 40.0, 10.0, 90.0);

        assert!(is_ltr_writing_mode(&span), "rotated text is still horizontal LTR text");
        assert!(
            !is_horizontal_ltr(&span),
            "rotated text is not painted on the page axis"
        );
        assert!(!is_unrotated(&span));
    }

    #[test]
    fn should_reject_vertical_and_rtl_writing_modes_regardless_of_rotation() {
        let mut vertical = rotated_span(100.0, 700.0, 40.0, 10.0, 90.0);
        vertical.wmode = 1;
        let mut right_to_left = rotated_span(100.0, 700.0, 40.0, 10.0, 0.0);
        right_to_left.rtl_draw_logical = true;

        assert!(!is_ltr_writing_mode(&vertical));
        assert!(!is_ltr_writing_mode(&right_to_left));
        assert!(!is_horizontal_ltr(&right_to_left));
    }

    #[test]
    fn should_project_advance_midpoints_into_page_coordinates() {
        for (rotation, expected) in [
            (0.0, (120.0, 700.0)),
            (90.0, (100.0, 720.0)),
            (180.0, (80.0, 700.0)),
            (270.0, (100.0, 680.0)),
        ] {
            let span = rotated_span(100.0, 700.0, 40.0, 10.0, rotation);
            let actual = page_advance_midpoint(&span);
            assert!((actual.0 - expected.0).abs() < 1e-3, "{rotation}: {actual:?}");
            assert!((actual.1 - expected.1).abs() < 1e-3, "{rotation}: {actual:?}");
        }
    }

    #[test]
    fn should_match_rotation_only_between_equally_rotated_spans() {
        let upright = rotated_span(0.0, 0.0, 10.0, 10.0, 0.0);
        let rotated = rotated_span(0.0, 0.0, 10.0, 10.0, 90.0);
        let also_rotated = rotated_span(50.0, 0.0, 10.0, 10.0, 90.0);

        assert!(has_same_rotation(&rotated, &also_rotated));
        assert!(!has_same_rotation(&upright, &rotated));
        assert!(has_same_rotation(&upright, &upright.clone()));
    }
}
