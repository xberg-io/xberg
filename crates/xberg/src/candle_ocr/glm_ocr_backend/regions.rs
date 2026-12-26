//! Which detected layout regions paired mode recognizes, and in what order.

use image::RgbImage;

use crate::layout::error::LayoutError;
use crate::layout::models::LayoutModel;
use crate::layout::{BBox, LayoutClass, LayoutDetection};

/// Share of a region's area inside another region from which the outer region's text includes it.
const NESTED_MIN_SHARE: f32 = 0.8;

/// Whether the text recognized for a region of `outer` includes the text of regions inside it.
fn reads_its_contents(outer: LayoutClass) -> bool {
    !matches!(
        outer,
        LayoutClass::Formula
            | LayoutClass::Picture
            | LayoutClass::Chart
            | LayoutClass::CheckboxSelected
            | LayoutClass::CheckboxUnselected
    )
}

/// Whether a region of `inner` is dropped when an enclosing region already reads it. Tables and
/// figures keep their own output, and only the detector knows a checkbox's state.
fn repeats_enclosing_text(inner: LayoutClass) -> bool {
    !matches!(
        inner,
        LayoutClass::Table
            | LayoutClass::Picture
            | LayoutClass::Chart
            | LayoutClass::CheckboxSelected
            | LayoutClass::CheckboxUnselected
    )
}

fn area(bbox: &BBox) -> f32 {
    bbox.width() * bbox.height()
}

fn share_inside(inner: &BBox, outer: &BBox) -> f32 {
    let width = (inner.x2.min(outer.x2) - inner.x1.max(outer.x1)).max(0.0);
    let height = (inner.y2.min(outer.y2) - inner.y1.max(outer.y1)).max(0.0);
    let inner_area = area(inner);
    if inner_area > 0.0 {
        width * height / inner_area
    } else {
        0.0
    }
}

/// The regions to recognize, in their given order: a text or formula region lying inside a region
/// that is read as text would otherwise appear twice. Of two equal regions the first is kept.
pub(super) fn without_nested_regions(regions: &[LayoutDetection]) -> Vec<&LayoutDetection> {
    regions
        .iter()
        .enumerate()
        .filter(|&(index, inner)| {
            !repeats_enclosing_text(inner.class_name)
                || !regions.iter().enumerate().any(|(other, outer)| {
                    other != index
                        && reads_its_contents(outer.class_name)
                        && share_inside(&inner.bbox, &outer.bbox) >= NESTED_MIN_SHARE
                        && (area(&outer.bbox) > area(&inner.bbox)
                            || (area(&outer.bbox) == area(&inner.bbox) && other < index))
                })
        })
        .map(|(_, region)| region)
        .collect()
}

/// The two sides of the leftmost gutter of `regions`: no region crosses it, and the sides stand
/// next to each other rather than one above the other.
fn split_columns(regions: &[LayoutDetection]) -> Option<(Vec<LayoutDetection>, Vec<LayoutDetection>)> {
    let mut sorted = regions.to_vec();
    sorted.sort_by(|a, b| a.bbox.x1.total_cmp(&b.bbox.x1));
    let span = |side: &[LayoutDetection]| {
        side.iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(top, bottom), region| {
                (top.min(region.bbox.y1), bottom.max(region.bbox.y2))
            })
    };
    let mut right_edge = f32::NEG_INFINITY;
    for split in 1..sorted.len() {
        right_edge = right_edge.max(sorted[split - 1].bbox.x2);
        if right_edge > sorted[split].bbox.x1 {
            continue;
        }
        let (left, right) = sorted.split_at(split);
        let (left_span, right_span) = (span(left), span(right));
        if left_span.0 < right_span.1 && right_span.0 < left_span.1 {
            return Some((left.to_vec(), right.to_vec()));
        }
    }
    None
}

/// Runs of `regions`, top to bottom, separated by a horizontal gap that no region crosses.
fn split_bands(mut regions: Vec<LayoutDetection>) -> Vec<Vec<LayoutDetection>> {
    regions.sort_by(|a, b| a.bbox.y1.total_cmp(&b.bbox.y1).then(a.bbox.x1.total_cmp(&b.bbox.x1)));
    let mut bands: Vec<Vec<LayoutDetection>> = Vec::new();
    let mut bottom = f32::NEG_INFINITY;
    for region in regions {
        match bands.last_mut() {
            Some(band) if region.bbox.y1 < bottom => band.push(region.clone()),
            _ => bands.push(vec![region.clone()]),
        }
        bottom = bottom.max(region.bbox.y2);
    }
    bands
}

/// The regions of `img` in the model's own reading order, or in geometric order when the model
/// reports none.
pub(super) fn detect_in_order(
    model: &mut impl LayoutModel,
    img: &RgbImage,
) -> Result<Vec<LayoutDetection>, LayoutError> {
    match model.detect_in_reading_order(img)? {
        Some(ordered) => Ok(ordered),
        None => Ok(in_reading_order(model.detect(img)?)),
    }
}

/// Order regions for reading: each column to its end before the next, with a region spanning the
/// columns closing the ones above it.
pub(super) fn in_reading_order(regions: Vec<LayoutDetection>) -> Vec<LayoutDetection> {
    if let Some((left, right)) = split_columns(&regions) {
        let mut ordered = in_reading_order(left);
        ordered.extend(in_reading_order(right));
        return ordered;
    }
    let mut bands = split_bands(regions);
    if bands.len() <= 1 {
        return bands.pop().unwrap_or_default();
    }
    // Neighbouring bands that share a gutter are one set of columns.
    let mut ordered = Vec::new();
    let mut run: Vec<LayoutDetection> = Vec::new();
    for band in bands {
        let mut joined = run.clone();
        joined.extend(band.iter().cloned());
        if run.is_empty() || split_columns(&joined).is_some() {
            run = joined;
        } else {
            ordered.extend(in_reading_order(std::mem::replace(&mut run, band)));
        }
    }
    ordered.extend(in_reading_order(run));
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(class: LayoutClass, x1: f32, y1: f32, x2: f32, y2: f32) -> LayoutDetection {
        LayoutDetection::new(class, 0.9, BBox::new(x1, y1, x2, y2))
    }

    #[test]
    fn regions_inside_a_text_region_are_not_read_again() {
        let regions = [
            region(LayoutClass::Formula, 10.0, 10.0, 30.0, 20.0),
            region(LayoutClass::Text, 0.0, 0.0, 100.0, 50.0),
            region(LayoutClass::Text, 0.0, 0.0, 100.0, 50.0),
            region(LayoutClass::Formula, 0.0, 60.0, 100.0, 80.0),
            region(LayoutClass::CheckboxSelected, 2.0, 2.0, 8.0, 8.0),
            region(LayoutClass::Picture, 40.0, 10.0, 60.0, 40.0),
        ];

        let kept: Vec<(LayoutClass, f32)> = without_nested_regions(&regions)
            .into_iter()
            .map(|kept| (kept.class_name, kept.bbox.y1))
            .collect();

        assert_eq!(
            kept,
            vec![
                (LayoutClass::Text, 0.0),
                (LayoutClass::Formula, 60.0),
                (LayoutClass::CheckboxSelected, 2.0),
                (LayoutClass::Picture, 10.0),
            ]
        );
    }

    fn tops_and_lefts(regions: Vec<LayoutDetection>) -> Vec<(f32, f32)> {
        in_reading_order(regions)
            .iter()
            .map(|region| (region.bbox.x1, region.bbox.y1))
            .collect()
    }

    #[test]
    fn two_columns_between_full_width_regions_are_read_one_after_the_other() {
        let text = |x1: f32, y1: f32, x2: f32, y2: f32| region(LayoutClass::Text, x1, y1, x2, y2);
        let regions = vec![
            text(500.0, 99.0, 900.0, 250.0),
            text(50.0, 100.0, 450.0, 250.0),
            text(50.0, 300.0, 450.0, 450.0),
            text(500.0, 301.0, 900.0, 450.0),
            text(50.0, 10.0, 900.0, 50.0),
            text(50.0, 500.0, 900.0, 550.0),
        ];

        assert_eq!(
            tops_and_lefts(regions),
            vec![
                (50.0, 10.0),
                (50.0, 100.0),
                (50.0, 300.0),
                (500.0, 99.0),
                (500.0, 301.0),
                (50.0, 500.0),
            ]
        );
    }

    /// Reports the label and value blocks row by row, which geometry would read column by column.
    struct PairedBlocks {
        reports_order: bool,
    }

    impl LayoutModel for PairedBlocks {
        fn detect(&mut self, _img: &RgbImage) -> Result<Vec<LayoutDetection>, LayoutError> {
            Ok([(0.0, 0.0), (500.0, 0.0), (0.0, 40.0), (500.0, 40.0)]
                .map(|(x1, y1)| region(LayoutClass::Text, x1, y1, x1 + 100.0, y1 + 20.0))
                .to_vec())
        }

        fn detect_in_reading_order(&mut self, img: &RgbImage) -> Result<Option<Vec<LayoutDetection>>, LayoutError> {
            if self.reports_order {
                self.detect(img).map(Some)
            } else {
                Ok(None)
            }
        }

        fn detect_with_threshold(
            &mut self,
            img: &RgbImage,
            _threshold: f32,
        ) -> Result<Vec<LayoutDetection>, LayoutError> {
            self.detect(img)
        }

        fn name(&self) -> &str {
            "paired blocks"
        }
    }

    fn detected_tops_and_lefts(reports_order: bool) -> Vec<(f32, f32)> {
        detect_in_order(&mut PairedBlocks { reports_order }, &RgbImage::new(1, 1))
            .expect("the stub model does not fail")
            .iter()
            .map(|region| (region.bbox.x1, region.bbox.y1))
            .collect()
    }

    #[test]
    fn the_order_the_model_reports_is_kept() {
        assert_eq!(
            detected_tops_and_lefts(true),
            vec![(0.0, 0.0), (500.0, 0.0), (0.0, 40.0), (500.0, 40.0)]
        );
    }

    #[test]
    fn a_model_that_reports_no_order_is_read_column_by_column() {
        assert_eq!(
            detected_tops_and_lefts(false),
            vec![(0.0, 0.0), (0.0, 40.0), (500.0, 0.0), (500.0, 40.0)]
        );
    }

    #[test]
    fn blocks_above_one_another_are_read_top_to_bottom() {
        let text = |x1: f32, y1: f32| region(LayoutClass::Text, x1, y1, x1 + 100.0, y1 + 20.0);

        assert_eq!(
            tops_and_lefts(vec![text(0.0, 40.0), text(500.0, 0.0)]),
            vec![(500.0, 0.0), (0.0, 40.0)]
        );
    }
}
