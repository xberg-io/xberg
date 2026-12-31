//! Conservative recovery of a horizontal-reading arc drawn as individual glyphs.
//!
//! The strict turned-pen fold cannot join a producer's fixed-pitch placements
//! when the font has proportional advances. Use the original content order only
//! for a long, continuously bending, uniformly pitched run with repeated word
//! gaps. Isolated labels and straight-to-bent runs retain the ordinary path.

use super::turned_runs::continues_pen;
use super::{SpanKey, TextExtractor, TextSpan};
use crate::PdfDocument;
use crate::geometry::Rect;
use crate::layout::TextStyles;

const MIN_GLYPHS: usize = 24;
const MAX_STRAIGHT_NEIGHBOR_CHECKS: usize = 1 << 20;
const MAX_TANGENT_ERROR_DEGREES: f32 = 6.0;

fn letter(span: &TextSpan) -> bool {
    let mut chars = span.text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.next().is_none()
        && span.wmode == 0
        && !span.mirrored
        && !span.sheared
        && span.text_rise == 0.0
        && span.font_size.is_finite()
        && span.font_size > 0.0
        && span.rotation_degrees.abs() < 50.0
        && span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
}

/// Whether two single glyphs share the same local baseline. This also detects
/// straight prefixes and adjacent numbers, which must prevent recovery.
fn adjacent(a: &TextSpan, b: &TextSpan) -> bool {
    let single = |s: &TextSpan| {
        let mut chars = s.text.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.next().is_none()
    };
    if !single(a)
        || !single(b)
        || a.wmode != 0
        || b.wmode != 0
        || a.mirrored
        || b.mirrored
        || a.font_name != b.font_name
        || a.font_weight != b.font_weight
        || a.is_italic != b.is_italic
        || a.color != b.color
        || a.mcid != b.mcid
        || a.mcid_scope != b.mcid_scope
        || a.provenance != b.provenance
        || a.artifact_type != b.artifact_type
        || (a.font_size - b.font_size).abs() > 0.01
    {
        return false;
    }
    let dx = b.bbox.x - a.bbox.x;
    let dy = b.bbox.y - a.bbox.y;
    let distance = dx.hypot(dy);
    let fs = a.font_size;
    dx > 0.0
        && distance >= 0.25 * fs
        && distance <= 1.35 * fs
        && (a.rotation_degrees - b.rotation_degrees).abs() < 9.0
        && (dy.atan2(dx).to_degrees() - (a.rotation_degrees + b.rotation_degrees) * 0.5).abs()
            <= MAX_TANGENT_ERROR_DEGREES
}

/// Rotation snapping can produce a short plateau around the horizontal axis.
fn follows(a: &TextSpan, b: &TextSpan) -> bool {
    let turn = a.rotation_degrees - b.rotation_degrees;
    let flat_snap = a.rotation_degrees == 0.0 && b.rotation_degrees == 0.0;
    adjacent(a, b) && (flat_snap || turn >= 0.35)
}

/// Return a line only when its placement supplies independent evidence for
/// curvature, a repeated glyph pitch, and word gaps of approximately twice
/// that pitch. A placement retained as a pen continuation by the ordinary fold is not a gap.
fn recover_line(run: &[TextSpan], marked_pen: impl Fn(&TextSpan) -> bool) -> Option<TextSpan> {
    if run.len() < MIN_GLYPHS || run.first()?.rotation_degrees < 10.0 || run.last()?.rotation_degrees > -10.0 {
        return None;
    }
    let mut distances: Vec<f32> = run
        .windows(2)
        .map(|pair| (pair[1].bbox.x - pair[0].bbox.x).hypot(pair[1].bbox.y - pair[0].bbox.y))
        .collect();
    distances.sort_by(f32::total_cmp);
    let pitch = distances[distances.len() / 2];
    let fs = run[0].font_size;
    if !(0.35 * fs..=0.75 * fs).contains(&pitch) {
        return None;
    }

    let mut spaces = vec![false; run.len()];
    let mut gaps = 0;
    let mut curvatures = Vec::new();
    for (i, pair) in run.windows(2).enumerate() {
        let a = &pair[0];
        let b = &pair[1];
        let distance = (b.bbox.x - a.bbox.x).hypot(b.bbox.y - a.bbox.y);
        let relative = distance / pitch;
        if (0.8..=1.2).contains(&relative) {
            // Ordinary glyph advance.
        } else if (1.7..=2.3).contains(&relative) {
            if !continues_pen(a, b, marked_pen(b)) {
                spaces[i + 1] = true;
                gaps += 1;
            }
        } else {
            return None;
        }
        // Exclude the snapped horizontal neighbourhood from the curvature fit.
        if a.rotation_degrees != 0.0 && b.rotation_degrees != 0.0 {
            curvatures.push((a.rotation_degrees - b.rotation_degrees).to_radians() / distance);
        }
    }
    if gaps < 3 || curvatures.len() < 8 {
        return None;
    }
    curvatures.sort_by(f32::total_cmp);
    let curvature = curvatures[curvatures.len() / 2];
    if !curvature.is_finite() || curvature <= 0.0 || curvatures.iter().any(|c| (*c / curvature - 1.0).abs() > 0.25) {
        return None;
    }

    let mut line = run[0].clone();
    let left = run[0].bbox.x;
    let right = run.iter().map(|s| s.bbox.x + s.bbox.width).fold(left, f32::max);
    // One span cannot express a curved baseline. Use the mean baseline for
    // page ordering, while retaining each glyph's horizontal origin.
    line.bbox.x = left;
    line.bbox.y = run.iter().map(|s| s.bbox.y).sum::<f32>() / run.len() as f32;
    line.bbox.width = right - left;
    line.bbox.height = fs;
    line.rotation_degrees = 0.0;
    line.text.clear();
    line.char_widths.clear();
    line.char_x_offsets.clear();
    line.inferred_space_offsets.clear();
    line.ink_extent = None;
    line.ligature_glyph = false;
    let mut geometry = Vec::with_capacity(run.len() + gaps);
    let mut styles: Option<TextStyles> = None;
    let mut style_valid = run.iter().all(|s| s.style.is_some());
    let mut chars = 0;
    for (i, glyph) in run.iter().enumerate() {
        if spaces[i] {
            line.inferred_space_offsets.push(line.text.len());
            line.text.push(' ');
            let previous = &run[i - 1];
            let x = (previous.bbox.x + glyph.bbox.x) * 0.5;
            line.char_x_offsets.push(x);
            let width = (glyph.bbox.x - x).max(0.0);
            line.char_widths.push(width);
            geometry.push((
                Rect::new(x, (previous.bbox.y + glyph.bbox.y) * 0.5, width, fs),
                (previous.rotation_degrees + glyph.rotation_degrees) * 0.5,
            ));
            if let Some(style) = styles.as_mut() {
                style.grow(chars, 1);
            }
            chars += 1;
        }
        line.text.push_str(&glyph.text);
        line.char_x_offsets.push(glyph.bbox.x);
        line.char_widths.push(glyph.bbox.width);
        geometry.push((glyph.bbox, glyph.rotation_degrees));
        if style_valid {
            let next = glyph.style.as_ref().and_then(|s| s.slice(0, 1));
            match (styles.as_mut(), next) {
                (Some(current), Some(next)) => style_valid = current.append(chars, chars, 1, &next),
                (None, Some(next)) => styles = Some(next),
                _ => style_valid = false,
            }
        }
        chars += 1;
    }
    line.glyph_geometry = Some(geometry);
    line.style = if style_valid { styles } else { None };
    Some(line)
}

/// Flattening creates a horizontal footprint that includes empty space below
/// the arc. Leave the source glyphs alone when that footprint could place
/// unrelated straight ink on the same line or in its table cells.
fn overlaps_straight_text(line: &TextSpan, other: &TextSpan, has_text: bool) -> bool {
    other.rotation_degrees.abs() <= 0.5
        && other.wmode == 0
        && other.bbox.x < line.bbox.x + line.bbox.width
        && other.bbox.x + other.bbox.width > line.bbox.x
        && (other.bbox.y - line.bbox.y).abs() <= PdfDocument::same_line_threshold(line, other)
        && has_text
}

/// Whether each span can contribute straight text to the overlap check.
fn straight_text_flags(spans: &[TextSpan]) -> Vec<bool> {
    spans
        .iter()
        .map(|span| span.rotation_degrees.abs() <= 0.5 && span.wmode == 0 && !span.text.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curved_test_run(text: &str) -> Vec<TextSpan> {
        let mut angle = 22.0_f32.to_radians();
        text.chars()
            .filter_map(|ch| {
                let width = if ch == 'W' { 11.328 } else { 6.0 };
                let theta = std::f32::consts::FRAC_PI_2 + angle;
                let span = (ch != ' ').then(|| TextSpan {
                    text: ch.to_string(),
                    font_size: 12.0,
                    rotation_degrees: angle.to_degrees(),
                    bbox: Rect::new(306.0 + 250.0 * theta.cos(), 80.0 + 250.0 * theta.sin(), width, 12.0),
                    ..Default::default()
                });
                angle -= width / 250.0;
                span
            })
            .collect()
    }

    #[test]
    fn wide_glyphs_at_their_exact_pen_do_not_create_word_gaps() {
        let run = curved_test_run("xxxxxxxWxxxxxxxWxxxxxxxWxxxxxxx");
        assert_eq!(
            run.windows(2)
                .filter(|pair| pair[0].text == "W" && continues_pen(&pair[0], &pair[1], false))
                .count(),
            3,
        );
        assert!(recover_line(&run, |_| false).is_none());
    }

    #[test]
    fn spaces_between_curved_glyphs_remain_word_gaps() {
        let text = "xxxxxxx xxxxxxx xxxxxxx xxxxxxx";
        assert_eq!(
            recover_line(&curved_test_run(text), |_| false)
                .map(|line| line.text)
                .as_deref(),
            Some(text)
        );
    }

    #[test]
    fn marked_pen_continuation_does_not_count_as_inferred_space() {
        let run = curved_test_run("xxxxxxx xxxxxxx xxxxxxx xxxxxxx");
        assert!(recover_line(&run, |_| false).is_some());
        assert!(continues_pen(&run[6], &run[7], true));
        assert!(recover_line(&run, |span| std::ptr::eq(span, &run[7])).is_none());
    }

    #[test]
    fn straight_text_flags_distinguish_whitespace_and_turned_spans() {
        let span = |text: &str, rotation_degrees| TextSpan {
            text: text.to_owned(),
            rotation_degrees,
            ..Default::default()
        };
        let spans = [span(" \u{2003}\t", 0.0), span("label", 0.0), span("label", 15.0)];
        assert_eq!(straight_text_flags(&spans), [false, true, false]);
    }
}

impl<'doc> TextExtractor<'doc> {
    /// Recover only verified runs before geometric sorting destroys stream
    /// order. Unmatched spans, including all ordinary turned-pen runs, pass
    /// through unchanged.
    pub(super) fn recover_curved_runs(&mut self) {
        let spans = &self.spans;
        // Placed-content holds have already been settled by the caller.
        let eligible = |span: &TextSpan| {
            // Tagged table cells convert spans through TextBlock, which
            // cannot carry the per-glyph frame. Leave marked content on its
            // existing path until that conversion can preserve the frame.
            letter(span)
                && span.mcid.is_none()
                && self.offpage_bounds.is_none_or(|bounds| span.piece_is_on_page(bounds))
                && !self.ocr_layer_spans.contains(&SpanKey::of(span))
        };
        // Scan each straight span's text at most once. In particular, a long
        // whitespace-only span must not be trimmed again for every candidate arc.
        let straight_has_text = straight_text_flags(spans);
        let mut plans = Vec::new();
        let mut remaining_checks = MAX_STRAIGHT_NEIGHBOR_CHECKS;
        let mut i = 0;
        while i < spans.len() {
            if !eligible(&spans[i]) {
                i += 1;
                continue;
            }
            let mut end = i + 1;
            while end < spans.len() && eligible(&spans[end]) && follows(&spans[end - 1], &spans[end]) {
                end += 1;
            }
            // A straight prefix or suffix, or an adjacent number on the same
            // baseline, means this is only part of a larger placement.
            let has_neighbour = (i > 0 && adjacent(&spans[i - 1], &spans[i]))
                || (end < spans.len() && adjacent(&spans[end - 1], &spans[end]));
            if !has_neighbour
                && let Some(line) = recover_line(&spans[i..end], |span| {
                    self.pen_continuations.contains(&SpanKey::of(span))
                })
            {
                let Some(budget) = remaining_checks.checked_sub(spans.len() - (end - i)) else {
                    break;
                };
                remaining_checks = budget;
                if !(0..i)
                    .chain(end..spans.len())
                    .any(|index| overlaps_straight_text(&line, &spans[index], straight_has_text[index]))
                {
                    plans.push((i, end, line));
                }
            }
            i = end;
        }
        if plans.is_empty() {
            return;
        }
        let spans = std::mem::take(&mut self.spans);
        let mut plans = plans.into_iter().peekable();
        let mut skip_until = 0;
        for (index, span) in spans.into_iter().enumerate() {
            if index < skip_until {
                continue;
            }
            if plans.peek().is_some_and(|(start, _, _)| *start == index) {
                let (_, end, line) = plans.next().expect("the plan starts at this span");
                skip_until = end;
                self.spans.push(line);
            } else {
                self.spans.push(span);
            }
        }
    }
}
