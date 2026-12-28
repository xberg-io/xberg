//! Whether a span lies on the page.

use super::TextSpan;

impl TextSpan {
    /// Whether the span keeps a part inside `(left, right, bottom, top)`, the test that decides
    /// whether a span is on the page (`PdfDocument::offpage_span_bounds`). The box is the span's own,
    /// measured from its origin along its own baseline. ~keep
    pub(crate) fn overlaps(&self, (left, right, bottom, top): (f32, f32, f32, f32)) -> bool {
        let (x1, x2) = (self.bbox.x, self.bbox.x + self.bbox.width);
        let (y1, y2) = (self.bbox.y, self.bbox.y + self.bbox.height);
        x2 > left && x1 < right && y2 > bottom && y1 < top
    }

    /// `(low, high)` of the span's extent along **page** y, honouring its rotation.
    ///
    /// `bbox.width` and `bbox.height` are flattened onto the run's own axis, so for a turned run the
    /// page-y extent is driven by the advance (`width`), not the font height: a 90 degree run advances
    /// along page y. ~keep
    pub fn page_y_extent(&self) -> (f32, f32) {
        if self.wmode != 0 {
            return (self.bbox.y, self.bbox.y + self.bbox.height);
        }
        let (sin, cos) = self.rotation_degrees.to_radians().sin_cos();
        let origin = self.bbox.y;
        let advance = self.bbox.width * sin;
        let cross = self.bbox.height * cos;
        let corners = [origin, origin + advance, origin + cross, origin + advance + cross];
        corners
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), corner| {
                (low.min(*corner), high.max(*corner))
            })
    }

    /// Whether a piece of a turned run is on the page, as the filters after the fold judge it alone:
    /// it overlaps `bounds` ([`Self::overlaps`]), and, when it is turned, the middle of its page-y
    /// extent lies between the bottom and the top of `bounds`. The page-margin filter after the fold
    /// tests the same point of a turned span, against the page margins and not against `bounds`. ~keep
    pub(crate) fn piece_is_on_page(&self, bounds: (f32, f32, f32, f32)) -> bool {
        if !self.overlaps(bounds) {
            return false;
        }
        if self.rotation_degrees.abs() <= f32::EPSILON || self.wmode != 0 {
            return true;
        }
        let (low, high) = self.page_y_extent();
        let middle = (low + high) / 2.0;
        middle >= bounds.2 && middle <= bounds.3
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Rect;

    fn vertical_span(x: f32, y: f32, width: f32, height: f32, rotation_degrees: f32) -> TextSpan {
        TextSpan {
            bbox: Rect::new(x, y, width, height),
            wmode: 1,
            rotation_degrees,
            ..TextSpan::default()
        }
    }

    #[test]
    fn vertical_span_page_bbox_and_y_extent_stay_in_its_physical_box() {
        let span = vertical_span(100.0, 420.0, 20.0, 200.0, 90.0);
        assert_eq!(span.page_bbox(), span.bbox);
        assert_eq!(span.page_y_extent(), (420.0, 620.0));
    }

    #[test]
    fn vertical_span_on_page_test_uses_its_physical_box() {
        let bounds = (0.0, 612.0, 0.0, 792.0);
        assert!(vertical_span(100.0, 420.0, 20.0, 200.0, 90.0).piece_is_on_page(bounds));
        assert!(!vertical_span(700.0, 420.0, 20.0, 200.0, 90.0).piece_is_on_page(bounds));
        assert!(!vertical_span(100.0, -250.0, 20.0, 200.0, 90.0).piece_is_on_page(bounds));
    }
}
