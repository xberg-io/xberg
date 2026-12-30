//! Shared data types for PDF hierarchy extraction (backend-agnostic).

use super::bounding_box::BoundingBox;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// A block of text with spatial and semantic information.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq)]
pub struct TextBlock {
    /// The text content
    pub text: String,
    /// The bounding box of the block
    pub bbox: BoundingBox,
    /// The font size of the text in this block
    pub font_size: f32,
}

/// Least angle, in degrees, between an oblique segment and the nearest quarter turn.
pub(crate) const OBLIQUE_MIN_DEGREES: f32 = 10.0;

/// The page-space `(left, bottom, right, top)` of a rectangle given in the upright frame of text
/// turned by `rotation_degrees`: the inverse of [`SegmentData::upright_origin`].
pub(crate) fn upright_rect_to_page(rect: (f32, f32, f32, f32), rotation_degrees: f32) -> (f32, f32, f32, f32) {
    let (left, bottom, right, top) = rect;
    let (sin, cos) = rotation_degrees.to_radians().sin_cos();
    [(left, bottom), (right, bottom), (left, top), (right, top)]
        .into_iter()
        .map(|(advance, cross)| (advance * cos - cross * sin, advance * sin + cross * cos))
        .fold(
            (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
            |(l, b, r, t), (x, y)| (l.min(x), b.min(y), r.max(x), t.max(y)),
        )
}

/// [`upright_rect_to_page`] for a bounding box. A negated angle maps a page box into the upright frame.
pub(crate) fn turn_box(bbox: &crate::types::BoundingBox, rotation_degrees: f32) -> crate::types::BoundingBox {
    let rect = (bbox.x0 as f32, bbox.y0 as f32, bbox.x1 as f32, bbox.y1 as f32);
    let (left, bottom, right, top) = upright_rect_to_page(rect, rotation_degrees);
    crate::types::BoundingBox {
        x0: f64::from(left),
        y0: f64::from(bottom),
        x1: f64::from(right),
        y1: f64::from(top),
    }
}

/// The rotation more than half of `rotations` share, or `None` when they are mostly upright (zero)
/// or no one rotation holds a majority.
pub(crate) fn majority_rotation(rotations: impl IntoIterator<Item = f32>) -> Option<f32> {
    let mut total = 0usize;
    let mut turned: Vec<(f32, usize)> = Vec::new();
    for rotation in rotations {
        total += 1;
        if rotation.abs() <= f32::EPSILON {
            continue;
        }
        match turned.iter_mut().find(|(degrees, _)| *degrees == rotation) {
            Some((_, count)) => *count += 1,
            None => turned.push((rotation, 1)),
        }
    }
    turned
        .into_iter()
        .find(|(_, count)| count * 2 > total)
        .map(|(degrees, _)| degrees)
}

/// Text segment data extracted from PDF.
///
/// Backend-agnostic: populated by either the xberg_native_pdf or another extractor.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct SegmentData {
    /// The segment text content (may contain spaces / multiple words)
    pub text: String,
    /// Left x position in PDF units
    pub x: f32,
    /// Bottom y position in PDF units (PDF coordinate system, y=0 at bottom)
    pub y: f32,
    /// Width of the segment bounding box
    pub width: f32,
    /// Height of the segment bounding box
    pub height: f32,
    /// Font size in points
    pub font_size: f32,
    /// Whether the font is bold
    pub is_bold: bool,
    /// Whether the font is italic
    pub is_italic: bool,
    /// Whether the font is monospace
    pub is_monospace: bool,
    /// Baseline Y position
    pub baseline_y: f32,
    /// Text-matrix rotation reported by the PDF backend, in degrees.
    ///
    /// The backend's original geometry remains in `x`, `y`, `width`, and
    /// `height` for layout/table projection; consumers doing reading-order or
    /// spacing arithmetic must use the upright-frame helpers below.
    pub rotation_degrees: f32,
    /// Whether the segment comes from vertical-writing (`wmode != 0`) text.
    ///
    /// A vertical-writing span projects to a column box with the same top
    /// baseline as horizontal text, so this keeps line assembly and reading
    /// order from sorting its columns left-to-right. ~keep
    pub(crate) vertical_writing: bool,
    /// Pre-assigned heading level from the PDF structure tree (1-6), or `None`
    /// when the heading level is unknown and must be inferred via font-size clustering.
    pub assigned_role: Option<u8>,
    /// Sorted byte offsets in [`Self::text`] of spaces the extractor synthesized from positioning
    /// rather than decoded. Ligature-space repair may only join across these (#4256).
    pub(crate) inferred_space_offsets: Vec<usize>,
    pub(crate) ocr_heading_spans: Option<Box<[crate::types::internal::OcrSourceSpan]>>,
    /// The text the heading map counts for this segment in place of `text`: the first read's text of
    /// a line the second read reworded, and empty for a line only the second read holds. `None` counts `text`.
    pub(crate) heading_text: Option<Box<str>>,
    /// Where the segment's visible glyphs lie along x, read through [`Self::upright_ink_extent`].
    pub(crate) ink_extent: Option<InkExtent>,
    /// The fill colour and font of each run of the segment's characters, set only when the caller
    /// asked for style annotations.
    pub(crate) text_style: Option<xberg_native_pdf::layout::TextStyles>,
}

/// The x range of a segment's visible glyphs, without the character and word spacing and the padding
/// spaces its advance (`x`, `width`) holds. It holds for the `x` and `width` it was measured against
/// and for no other: a pass that moves, resizes or merges segments and does not measure again leaves
/// a range [`SegmentData::upright_ink_extent`] does not read. ~keep
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InkExtent {
    ink: Option<(f32, f32)>,
    /// The advance of the first word and of the space after it, from the glyph advances.
    leading_word: Option<(f32, f32)>,
    /// Which first word `leading_word` was measured for; a repair that changes the first word drops it.
    leading_word_key: u64,
    x: f32,
    width: f32,
}

/// A hash of the first word of `text`, to tell a measured first word from a repaired one.
fn first_word_key(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.split_whitespace().next().unwrap_or_default().hash(&mut hasher);
    hasher.finish()
}

impl SegmentData {
    /// Records `range` as the x range of the segment's visible glyphs for its current `x` and `width`.
    /// A range that is not known, or not a finite, ordered pair, records none.
    pub(crate) fn set_ink_x_range(&mut self, range: Option<(f32, f32)>) {
        let mut held = self.measured_extent();
        held.ink = range.filter(|&(start, end)| start.is_finite() && end.is_finite() && start <= end);
        self.ink_extent = (held.ink.is_some() || held.leading_word.is_some()).then_some(held);
    }

    /// Records the advance of the first word and of the space after it for the current `x` and `width`.
    /// An advance that is not known, or not finite and positive, records none.
    pub(crate) fn set_leading_word(&mut self, advance: Option<(f32, f32)>) {
        let mut held = self.measured_extent();
        held.leading_word =
            advance.filter(|&(word, space)| word.is_finite() && space.is_finite() && word > 0.0 && space > 0.0);
        held.leading_word_key = first_word_key(&self.text);
        self.ink_extent = (held.ink.is_some() || held.leading_word.is_some()).then_some(held);
    }

    /// The advance of the first word and of the space after it, when measured for the current `x`,
    /// `width` and first word of an unrotated segment.
    pub(crate) fn leading_word_advance(&self) -> Option<(f32, f32)> {
        self.ink_extent
            .filter(|held| {
                self.is_unrotated()
                    && held.x.to_bits() == self.x.to_bits()
                    && held.width.to_bits() == self.width.to_bits()
                    && held.leading_word_key == first_word_key(&self.text)
            })
            .and_then(|held| held.leading_word)
    }

    /// The measurement held for the current `x` and `width`, or an empty one.
    fn measured_extent(&self) -> InkExtent {
        match self.ink_extent {
            Some(held) if held.x.to_bits() == self.x.to_bits() && held.width.to_bits() == self.width.to_bits() => held,
            _ => InkExtent {
                ink: None,
                leading_word: None,
                leading_word_key: 0,
                x: self.x,
                width: self.width,
            },
        }
    }

    /// Native ink range of an unrotated segment, if it still matches the measured position and width.
    pub(crate) fn measured_upright_ink_extent(&self) -> Option<(f32, f32)> {
        match self.ink_extent {
            Some(InkExtent {
                ink: Some(range),
                x,
                width,
                ..
            }) if self.is_unrotated() && x.to_bits() == self.x.to_bits() && width.to_bits() == self.width.to_bits() => {
                Some(range)
            }
            _ => None,
        }
    }

    /// Visible glyph range along the reading direction, falling back to the advance extent.
    pub(crate) fn upright_ink_extent(&self) -> (f32, f32) {
        self.measured_upright_ink_extent()
            .unwrap_or_else(|| self.upright_advance_extent())
    }

    /// Whether the segment is painted on the page's upright text axis.
    pub(crate) fn is_unrotated(&self) -> bool {
        self.rotation_degrees.abs() <= f32::EPSILON
    }

    /// Whether the segment runs at an angle no text axis takes: at least
    /// [`OBLIQUE_MIN_DEGREES`] from every quarter turn. A skewed text layer stays within a few
    /// degrees of its axis; a diagonal watermark sits near 45 degrees.
    pub(crate) fn is_oblique(&self) -> bool {
        let offset = self.rotation_degrees.rem_euclid(90.0);
        (OBLIQUE_MIN_DEGREES..=90.0 - OBLIQUE_MIN_DEGREES).contains(&offset)
    }

    /// Whether two segments share a reading frame.
    pub(crate) fn has_same_rotation(&self, other: &Self) -> bool {
        (self.rotation_degrees - other.rotation_degrees).abs() <= f32::EPSILON
    }

    /// Whether two segments share both rotation and writing direction (horizontal vs vertical).
    pub(crate) fn has_same_frame(&self, other: &Self) -> bool {
        self.has_same_rotation(other) && self.vertical_writing == other.vertical_writing
    }

    /// Page-space origin rotated into this segment's upright reading frame.
    ///
    /// Returns `(advance, cross)`, where advance follows the baseline and cross
    /// follows the direction in which visual lines stack.
    pub(crate) fn upright_origin(&self) -> (f32, f32) {
        if self.is_unrotated() {
            return (self.x, self.y);
        }
        let (sin, cos) = (-self.rotation_degrees).to_radians().sin_cos();
        (self.x * cos - self.y * sin, self.x * sin + self.y * cos)
    }

    /// The `(left, bottom, right, top)` rectangle the segment covers on the page.
    ///
    /// `x`/`y` are page-space, but a turned segment's `width` runs along its baseline and its
    /// `height` across it, so `x + width` is not its right edge.
    pub(crate) fn page_rect(&self) -> (f32, f32, f32, f32) {
        if self.is_unrotated() {
            return (self.x, self.y, self.x + self.width, self.y + self.height);
        }
        let (advance, cross) = self.upright_origin();
        crate::pdf::hierarchy::upright_rect_to_page(
            (advance, cross, advance + self.width, cross + self.height),
            self.rotation_degrees,
        )
    }

    /// `(start, end)` along this segment's reading direction.
    pub(crate) fn upright_advance_extent(&self) -> (f32, f32) {
        let (start, _) = self.upright_origin();
        (start, start + self.width)
    }

    /// `(low, high)` along the axis on which visual lines stack.
    pub(crate) fn upright_cross_extent(&self) -> (f32, f32) {
        let (_, low) = self.upright_origin();
        (low, low + self.height)
    }

    /// Baseline coordinate in this segment's upright reading frame.
    pub(crate) fn upright_baseline(&self) -> f32 {
        if self.is_unrotated() {
            self.baseline_y
        } else {
            self.upright_origin().1
        }
    }
}

/// Whether the page's oblique segments lie over its text rather than being its text: there is
/// oblique text, and counted in characters it does not reach the rest. Such an overlay, a diagonal
/// watermark, shares no coordinate with the page's words and takes no part in table analysis. ~keep
pub(crate) fn has_oblique_overlay(segments: &[SegmentData]) -> bool {
    let (mut oblique, mut other) = (0_usize, 0_usize);
    for segment in segments {
        let chars = segment.text.chars().filter(|c| !c.is_whitespace()).count();
        if segment.is_oblique() {
            oblique += chars;
        } else {
            other += chars;
        }
    }
    oblique > 0 && oblique < other
}

#[cfg(test)]
mod tests {
    use super::SegmentData;

    fn segment(rotation_degrees: f32) -> SegmentData {
        SegmentData {
            vertical_writing: false,
            text: "x".to_string(),
            x: 100.0,
            y: 700.0,
            width: 40.0,
            height: 10.0,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y: 700.0,
            rotation_degrees,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    #[test]
    fn should_call_only_angles_away_from_every_quarter_turn_oblique() {
        for rotation in [10.0, 45.0, -45.0, 135.0, 260.0] {
            assert!(segment(rotation).is_oblique(), "{rotation}");
        }
        for rotation in [0.0, 9.0, 90.0, -90.0, 99.0, 180.0, f32::NAN] {
            assert!(!segment(rotation).is_oblique(), "{rotation}");
        }
    }

    #[test]
    fn should_see_an_oblique_overlay_only_when_the_other_text_outweighs_it() {
        let text = |rotation, text: &str| SegmentData {
            text: text.to_string(),
            ..segment(rotation)
        };

        assert!(super::has_oblique_overlay(&[text(0.0, "abc"), text(45.0, "ab")]));
        assert!(!super::has_oblique_overlay(&[text(0.0, "ab"), text(45.0, "ab")]));
        assert!(!super::has_oblique_overlay(&[text(45.0, "abc")]));
        assert!(!super::has_oblique_overlay(&[text(0.0, "abc"), text(90.0, "a")]));
    }

    #[test]
    fn should_leave_unrotated_segment_geometry_unchanged() {
        let segment = segment(0.0);

        assert_eq!(segment.upright_origin(), (100.0, 700.0));
        assert_eq!(segment.upright_advance_extent(), (100.0, 140.0));
        assert_eq!(segment.upright_cross_extent(), (700.0, 710.0));
    }

    #[test]
    fn should_rotate_ninety_degree_segment_into_its_reading_frame() {
        let segment = segment(90.0);

        let (advance, cross) = segment.upright_origin();
        assert!((advance - 700.0).abs() < 1e-3, "advance axis was {advance}");
        assert!((cross + 100.0).abs() < 1e-3, "cross axis was {cross}");
        let (start, end) = segment.upright_advance_extent();
        assert!((start - 700.0).abs() < 1e-3 && (end - 740.0).abs() < 1e-3);
    }

    #[test]
    fn should_read_the_measured_ink_of_an_unrotated_segment() {
        let mut segment = segment(0.0);
        assert_eq!(
            segment.upright_ink_extent(),
            (100.0, 140.0),
            "no ink falls back to the advance"
        );

        segment.set_ink_x_range(Some((112.0, 120.0)));

        assert_eq!(segment.upright_ink_extent(), (112.0, 120.0));
        assert_eq!(segment.upright_advance_extent(), (100.0, 140.0));
    }

    #[test]
    fn should_fall_back_to_the_advance_once_the_segment_moves_or_turns() {
        let mut moved = segment(0.0);
        moved.set_ink_x_range(Some((112.0, 120.0)));
        moved.x += 5.0;
        assert_eq!(moved.upright_ink_extent(), (105.0, 145.0));

        let mut widened = segment(0.0);
        widened.set_ink_x_range(Some((112.0, 120.0)));
        widened.width = 50.0;
        assert_eq!(widened.upright_ink_extent(), (100.0, 150.0));

        let mut turned = segment(90.0);
        turned.set_ink_x_range(Some((112.0, 120.0)));
        assert_eq!(turned.upright_ink_extent(), turned.upright_advance_extent());
    }

    #[test]
    fn leading_word_advance_is_read_only_at_the_geometry_it_was_measured_at() {
        let mut held = segment(0.0);
        held.set_leading_word(Some((18.0, 4.0)));
        assert_eq!(held.leading_word_advance(), Some((18.0, 4.0)));

        let mut moved = segment(0.0);
        moved.set_leading_word(Some((18.0, 4.0)));
        moved.x += 5.0;
        assert_eq!(moved.leading_word_advance(), None);

        let mut widened = segment(0.0);
        widened.set_leading_word(Some((18.0, 4.0)));
        widened.width = 50.0;
        assert_eq!(widened.leading_word_advance(), None);

        let mut turned = segment(90.0);
        turned.set_leading_word(Some((18.0, 4.0)));
        assert_eq!(turned.leading_word_advance(), None);
    }

    #[test]
    fn leading_word_advance_is_dropped_when_a_repair_changes_the_first_word() {
        let mut repaired = segment(0.0);
        repaired.text = "semi- nars follow".to_string();
        repaired.set_leading_word(Some((18.0, 4.0)));
        repaired.text = "nars follow".to_string();
        assert_eq!(repaired.leading_word_advance(), None);

        let mut spaced = segment(0.0);
        spaced.text = "alpha beta".to_string();
        spaced.set_leading_word(Some((18.0, 4.0)));
        spaced.text = "  alpha gamma".to_string();
        assert_eq!(spaced.leading_word_advance(), Some((18.0, 4.0)));
    }

    #[test]
    fn leading_word_advance_and_ink_range_are_held_together() {
        let mut both = segment(0.0);
        both.set_ink_x_range(Some((112.0, 120.0)));
        both.set_leading_word(Some((18.0, 4.0)));
        assert_eq!(both.upright_ink_extent(), (112.0, 120.0));
        assert_eq!(both.leading_word_advance(), Some((18.0, 4.0)));
        both.set_ink_x_range(None);
        assert_eq!(both.upright_ink_extent(), (100.0, 140.0));
        assert_eq!(both.leading_word_advance(), Some((18.0, 4.0)));
    }

    #[test]
    fn leading_word_advance_refuses_a_zero_or_infinite_measure() {
        for advance in [(0.0, 4.0), (18.0, 0.0), (f32::INFINITY, 4.0), (18.0, f32::NAN)] {
            let mut segment = segment(0.0);
            segment.set_leading_word(Some(advance));
            assert_eq!(segment.leading_word_advance(), None, "{advance:?}");
        }
    }

    #[test]
    fn leading_word_advance_is_kept_when_a_moved_segment_drops_its_stale_ink_range() {
        let mut moved = segment(0.0);
        moved.set_ink_x_range(Some((112.0, 120.0)));
        moved.x += 5.0;
        moved.set_leading_word(Some((18.0, 4.0)));
        assert_eq!(moved.leading_word_advance(), Some((18.0, 4.0)));
        assert_eq!(moved.upright_ink_extent(), moved.upright_advance_extent());
    }

    #[test]
    fn ink_range_is_kept_when_the_leading_word_advance_is_cleared() {
        let mut both = segment(0.0);
        both.set_ink_x_range(Some((112.0, 120.0)));
        both.set_leading_word(Some((18.0, 4.0)));
        both.set_leading_word(None);
        assert_eq!(both.upright_ink_extent(), (112.0, 120.0));
        assert_eq!(both.leading_word_advance(), None);
    }

    #[test]
    fn should_record_no_ink_for_a_reversed_or_infinite_range() {
        let mut segment = segment(0.0);
        segment.set_ink_x_range(Some((120.0, 112.0)));
        assert_eq!(segment.upright_ink_extent(), (100.0, 140.0));
        segment.set_ink_x_range(Some((f32::NEG_INFINITY, 120.0)));
        assert_eq!(segment.upright_ink_extent(), (100.0, 140.0));
    }
}
