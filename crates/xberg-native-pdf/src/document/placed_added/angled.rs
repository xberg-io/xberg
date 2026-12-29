//! Match near-level placed runs in their original baseline frame.

use std::collections::HashMap;

use super::{SAME_BASELINE, SAME_PLACE_SHARE};
use crate::geometry::Rect;
use crate::layout::{TextChar, TextSpan};

#[derive(Default)]
pub(super) struct AngledGlyphs(HashMap<(u32, char, i32), Vec<Place>>);

pub(super) struct Baseline {
    angle: u32,
    sin: f32,
    cos: f32,
    x: f32,
    y: f32,
}

struct Place {
    along: f32,
    across: f32,
    width: f32,
}

impl Baseline {
    pub(super) fn of(span: &TextSpan) -> Option<Self> {
        let angle = span.rotation_degrees;
        if !(4.0..=10.0).contains(&angle.abs())
            || span.wmode != 0
            || span.mirrored
            || span.page_rotation_applied != 0
            || !span.text.is_ascii()
            || !span.bbox.x.is_finite()
            || !span.bbox.y.is_finite()
            || !span.bbox.width.is_finite()
            || !span.bbox.height.is_finite()
            || span.bbox.height <= 0.0
            || !span.char_x_offsets.is_empty()
            || span.char_widths.len() != span.text.len()
        {
            return None;
        }
        let max_advance = span.bbox.height * 4.0;
        if !span
            .text
            .bytes()
            .zip(&span.char_widths)
            .all(|(byte, &width)| (0.0..=max_advance).contains(&width) && (width > 0.0 || byte.is_ascii_whitespace()))
            || (span.char_widths.iter().sum::<f32>() - span.bbox.width).abs() > SAME_BASELINE
        {
            return None;
        }
        let (sin, cos) = angle.to_radians().sin_cos();
        // The fold restores the first draw's page position. The following advances are
        // run-local, so they move along this baseline even when draws were split across Tj.
        Some(Self {
            angle: angle.to_bits(),
            sin,
            cos,
            x: span.bbox.x,
            y: span.bbox.y,
        })
    }

    fn place(&self, glyph: &TextChar) -> Place {
        Place {
            along: self.x * self.cos + self.y * self.sin + (glyph.bbox.x - self.x),
            across: self.y * self.cos - self.x * self.sin,
            width: glyph.bbox.width,
        }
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
        let place = baseline.place(glyph);
        self.0
            .entry((baseline.angle, glyph.char, place.across.round() as i32))
            .or_default()
            .push(place);
    }

    pub(super) fn holds(&self, baseline: &Baseline, glyph: &TextChar) -> bool {
        let place = baseline.place(glyph);
        let row = place.across.round() as i32;
        let least = (glyph.bbox.height * SAME_PLACE_SHARE).max(SAME_BASELINE);
        (row.saturating_sub(1)..=row.saturating_add(1)).any(|near| {
            self.0.get(&(baseline.angle, glyph.char, near)).is_some_and(|places| {
                places.iter().any(|other| {
                    let reach = least.max(place.width.min(other.width) * 0.5);
                    (place.along - other.along).abs() <= reach && (place.across - other.across).abs() <= SAME_BASELINE
                })
            })
        })
    }
}
