//! Shared data types for PDF hierarchy extraction (backend-agnostic).

use super::bounding_box::BoundingBox;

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
    /// Pre-assigned heading level from the PDF structure tree (1-6), or `None`
    /// when the heading level is unknown and must be inferred via font-size clustering.
    pub assigned_role: Option<u8>,
    pub(crate) ocr_heading_spans: Option<Box<[crate::types::internal::OcrSourceSpan]>>,
    /// Which read of a merged scan page the segment comes from. `None` on every other page.
    pub(crate) merge_read: Option<Box<MergeRead>>,
    /// Where the segment's visible glyphs lie along x, read through [`Self::upright_ink_extent`].
    pub(crate) ink_extent: Option<InkExtent>,
}

/// Which read of a merged scan page a segment comes from.
#[derive(Debug, Clone)]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(crate) enum MergeRead {
    /// A line only the second read holds.
    SecondOnly,
    /// A line of the first read, which the second read may have reworded.
    First(FirstRead),
    /// A line of the first read whose first-read text the symbol-noise prune removes, while the merged
    /// line holds words the prune keeps. The line keeps those words, its identity and its heading block,
    /// but no decision made from the first read's text counts it.
    PrunedFirst(FirstRead),
}

impl MergeRead {
    /// Takes a line of the first read out of the first read: [`MergeRead::First`] becomes
    /// [`MergeRead::PrunedFirst`]. Any other state stays.
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
    pub(crate) fn leave_first_read(&mut self) {
        *self = match std::mem::replace(self, Self::SecondOnly) {
            Self::First(first) => Self::PrunedFirst(first),
            other => other,
        };
    }
}

/// A line of the first read of a merged scan page: who it is, and the line as the first read alone
/// placed and sized it. The segment holds the merged line, which the second read may have reworded or
/// moved; the first read's own assembly of the page must run on what this holds.
#[derive(Debug, Clone)]
pub(crate) struct FirstRead {
    pub(crate) id: FirstLineId,
    pub(crate) text: Box<str>,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) font_size: f32,
    /// The heading paragraph the first read's assembly makes of the line, once that assembly has run.
    pub(crate) heading: Option<HeadingBlock>,
}

/// The identity of a first-read line on its page: the box of the block that holds it, and its index in
/// the block. The merge never changes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FirstLineId {
    pub(crate) block: [u32; 4],
    pub(crate) index: u32,
}

/// A heading paragraph of the first read of a page: its index among the page's paragraphs, and its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeadingBlock {
    pub(crate) index: u32,
    pub(crate) level: u8,
}

/// The x range of a segment's visible glyphs, without the character and word spacing and the padding
/// spaces its advance (`x`, `width`) holds. It holds for the `x` and `width` it was measured against
/// and for no other: a pass that moves, resizes or merges segments and does not measure again leaves
/// a range [`SegmentData::upright_ink_extent`] does not read. ~keep
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InkExtent {
    start: f32,
    end: f32,
    x: f32,
    width: f32,
}

impl SegmentData {
    /// Records `range` as the x range of the segment's visible glyphs for its current `x` and `width`.
    /// A range that is not known, or not a finite, ordered pair, records none.
    pub(crate) fn set_ink_x_range(&mut self, range: Option<(f32, f32)>) {
        self.ink_extent = range
            .filter(|&(start, end)| start.is_finite() && end.is_finite() && start <= end)
            .map(|(start, end)| InkExtent {
                start,
                end,
                x: self.x,
                width: self.width,
            });
    }

    /// `(start, end)` of the visible glyphs along this segment's reading direction: the measured ink
    /// range of an unrotated segment, else [`Self::upright_advance_extent`].
    pub(crate) fn upright_ink_extent(&self) -> (f32, f32) {
        match self.ink_extent {
            Some(ink)
                if self.is_unrotated()
                    && ink.x.to_bits() == self.x.to_bits()
                    && ink.width.to_bits() == self.width.to_bits() =>
            {
                (ink.start, ink.end)
            }
            _ => self.upright_advance_extent(),
        }
    }

    /// Whether the segment is painted on the page's upright text axis.
    pub(crate) fn is_unrotated(&self) -> bool {
        self.rotation_degrees.abs() <= f32::EPSILON
    }

    /// Whether two segments share a reading frame.
    pub(crate) fn has_same_rotation(&self, other: &Self) -> bool {
        (self.rotation_degrees - other.rotation_degrees).abs() <= f32::EPSILON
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

#[cfg(test)]
mod tests {
    use super::SegmentData;

    fn segment(rotation_degrees: f32) -> SegmentData {
        SegmentData {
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
            merge_read: None,
            ink_extent: None,
        }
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
    fn should_record_no_ink_for_a_reversed_or_infinite_range() {
        let mut segment = segment(0.0);
        segment.set_ink_x_range(Some((120.0, 112.0)));
        assert_eq!(segment.upright_ink_extent(), (100.0, 140.0));
        segment.set_ink_x_range(Some((f32::NEG_INFINITY, 120.0)));
        assert_eq!(segment.upright_ink_extent(), (100.0, 140.0));
    }
}
