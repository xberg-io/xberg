//! Match near-level placed runs in their original baseline frame.

use std::collections::HashMap;

use super::{SAME_BASELINE, SAME_PLACE_SHARE};
use crate::geometry::Rect;
use crate::layout::{TextChar, TextSpan};

// Matrix rounding can leave slightly different angles for the same baseline.
const ANGLE_QUANTUM: f32 = 0.1;

#[derive(Default)]
pub(super) struct AngledGlyphs(HashMap<(i16, char, i32), Vec<Place>>);

pub(super) struct Baseline {
    angle: f32,
    sin: f32,
    cos: f32,
    x: f32,
    y: f32,
}

struct Place {
    along: f32,
    across: f32,
    width: f32,
    angle: f32,
}

impl Baseline {
    pub(super) fn of(span: &TextSpan) -> Option<Self> {
        let angle = span.rotation_degrees;
        if !(4.0..=10.0).contains(&angle.abs())
            || span.wmode != 0
            || span.mirrored
            || span.page_rotation_applied != 0
            || !span.bbox.x.is_finite()
            || !span.bbox.y.is_finite()
            || !span.bbox.width.is_finite()
            || !span.bbox.height.is_finite()
            || span.bbox.height <= 0.0
            || !span.char_x_offsets.is_empty()
            || span.char_widths.len() != span.text.chars().count()
        {
            return None;
        }
        let max_advance = span.bbox.height * 4.0;
        if !span
            .text
            .chars()
            .zip(&span.char_widths)
            .all(|(ch, &width)| (0.0..=max_advance).contains(&width) && (width > 0.0 || ch.is_whitespace()))
            || (span.char_widths.iter().sum::<f32>() - span.bbox.width).abs() > SAME_BASELINE
        {
            return None;
        }
        let (sin, cos) = angle.to_radians().sin_cos();
        // The fold restores the first draw's page position. The following advances are
        // run-local, so they move along this baseline even when draws were split across Tj.
        Some(Self {
            angle,
            sin,
            cos,
            x: span.bbox.x,
            y: span.bbox.y,
        })
    }

    fn bucket(&self) -> i16 {
        (self.angle / ANGLE_QUANTUM).round() as i16
    }

    fn place(&self, glyph: &TextChar, bucket: i16) -> Place {
        let advance = glyph.bbox.x - self.x;
        let x = self.x + advance * self.cos;
        let y = self.y + advance * self.sin;
        let (sin, cos) = (f32::from(bucket) * ANGLE_QUANTUM).to_radians().sin_cos();
        Place {
            along: x * cos + y * sin,
            across: y * cos - x * sin,
            width: glyph.bbox.width,
            angle: self.angle,
        }
    }

    /// Map a word centre from the flattened run frame into page coordinates.
    pub(super) fn page_centre(&self, bbox: &Rect) -> (f32, f32) {
        let centre = bbox.center();
        let (dx, dy) = (centre.x - self.x, centre.y - self.y);
        (
            self.x + dx * self.cos - dy * self.sin,
            self.y + dx * self.sin + dy * self.cos,
        )
    }

    pub(super) fn anchor_piece(&self, bbox: Rect) -> Rect {
        let advance = bbox.x - self.x;
        Rect::new(
            self.x + advance * self.cos,
            self.y + advance * self.sin,
            bbox.width,
            bbox.height,
        )
    }
}

impl AngledGlyphs {
    pub(super) fn push(&mut self, baseline: &Baseline, glyph: &TextChar) {
        let bucket = baseline.bucket();
        let place = baseline.place(glyph, bucket);
        self.0
            .entry((bucket, glyph.char, place.across.round() as i32))
            .or_default()
            .push(place);
    }

    pub(super) fn holds(&self, baseline: &Baseline, glyph: &TextChar) -> bool {
        let bucket = baseline.bucket();
        let least = (glyph.bbox.height * SAME_PLACE_SHARE).max(SAME_BASELINE);
        // Each candidate bucket supplies a common frame for the actual page positions.
        (bucket - 1..=bucket + 1).any(|near_angle| {
            let place = baseline.place(glyph, near_angle);
            let first = (place.across - SAME_BASELINE).round() as i32;
            let last = (place.across + SAME_BASELINE).round() as i32;
            (first..=last).any(|row| {
                self.0.get(&(near_angle, glyph.char, row)).is_some_and(|places| {
                    places.iter().any(|other| {
                        let reach = least.max(place.width.min(other.width) * 0.5);
                        (place.angle - other.angle).abs() <= ANGLE_QUANTUM
                            && (place.along - other.along).abs() <= reach
                            && (place.across - other.across).abs() <= SAME_BASELINE
                    })
                })
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, angle: f32, across: f32) -> TextSpan {
        let count = text.chars().count();
        let (sin, cos) = angle.to_radians().sin_cos();
        TextSpan {
            text: text.into(),
            bbox: Rect::new(-across * sin, across * cos, count as f32 * 6.0, 10.0),
            char_widths: vec![6.0; count],
            font_size: 10.0,
            rotation_degrees: angle,
            ..Default::default()
        }
    }

    #[test]
    fn matching_runs_include_mixed_held_text_and_nearby_angles() {
        let held = span("HARBOUR café", 6.0, 0.0);
        let held_baseline = Baseline::of(&held).unwrap();
        let mut places = AngledGlyphs::default();
        for glyph in held.to_chars() {
            places.push(&held_baseline, &glyph);
        }
        let rounded = 6.0_f32.next_up();
        for (across, expected) in [(0.0, true), (2.0, false)] {
            let shown = span("HARBOUR", rounded, across);
            let shown_baseline = Baseline::of(&shown).unwrap();
            assert!(
                shown
                    .to_chars()
                    .iter()
                    .all(|glyph| places.holds(&shown_baseline, glyph) == expected)
            );
        }
    }

    #[test]
    fn matching_runs_include_both_signed_half_point_bins() {
        for (held_row, shown_row) in [(-0.5, 0.5), (0.5, -0.5)] {
            let held = span("H", 6.0, held_row);
            let shown = span("H", 6.0, shown_row);
            let mut places = AngledGlyphs::default();
            places.push(&Baseline::of(&held).unwrap(), &held.to_chars()[0]);
            assert!(places.holds(&Baseline::of(&shown).unwrap(), &shown.to_chars()[0]));
        }
    }
}
