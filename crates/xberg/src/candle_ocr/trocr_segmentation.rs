//! Horizontal-projection line segmentation for full-page TrOCR input.
//!
//! TrOCR reads one cropped text line per image. When `backend_options.full_page` is
//! enabled, the backend segments a page raster into horizontal ink bands before
//! recognition, so a caller can hand over a whole page instead of pre-cropping every
//! line. The detector assumes dark ink on a light background and single-column
//! reading order; it does not deskew or separate overlapping lines.

use image::DynamicImage;

use super::trocr_backend::MAX_LINE_CROP_HEIGHT_PX;

/// A text-line region in original page pixel coordinates with a top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LineRegion {
    pub(crate) left: u32,
    pub(crate) top: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Blank rows bridged inside one line: tiny vertical breaks in a stroke do not split a line.
const MAX_BRIDGED_BLANK_ROWS: u32 = 1;

/// On a page, an unbroken vertical run of ink taller than this is a rule, a table border or a
/// scanner edge and not part of a letter (72pt capitals at 150 DPI).
const MIN_VERTICAL_RULE_PX: u32 = 150;

/// Segment a page raster into line regions ordered top-to-bottom.
///
/// Returns an empty list for a blank or uniform-tone page. Each region is the tight
/// bounding box of the ink in that line, clamped to the image.
pub(crate) fn segment_lines(image: &DynamicImage) -> Vec<LineRegion> {
    let mut gray = image.to_luma8();
    let (width, height) = gray.dimensions();
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let Some(threshold) = otsu_threshold(gray.as_raw()) else {
        return Vec::new();
    };

    // An image no taller than one line is a crop, where a tall stroke is a letter.
    if height > MAX_LINE_CROP_HEIGHT_PX {
        erase_vertical_rules(&mut gray, threshold);
    }

    let mut row_ink = vec![0u32; height as usize];
    for (row, pixels) in gray.as_raw().chunks_exact(width as usize).enumerate() {
        row_ink[row] = pixels.iter().filter(|&&pixel| pixel <= threshold).count() as u32;
    }

    let mut regions = Vec::new();
    for (top, bottom) in ink_row_bands(&row_ink) {
        if let Some((left, right)) = horizontal_ink_extent(&gray, top, bottom, threshold) {
            regions.push(LineRegion {
                left,
                top,
                width: right - left,
                height: bottom - top + 1,
            });
        }
    }
    regions
}

/// Whiten vertical runs of ink longer than [`MIN_VERTICAL_RULE_PX`]: left in place they put ink in
/// every row they cross and join all those lines into one.
fn erase_vertical_rules(gray: &mut image::GrayImage, threshold: u8) {
    let (width, height) = gray.dimensions();
    for column in 0..width {
        let mut run_start = 0;
        for row in 0..=height {
            if row < height && gray.get_pixel(column, row).0[0] <= threshold {
                continue;
            }
            if row - run_start > MIN_VERTICAL_RULE_PX {
                for inked in run_start..row {
                    gray.put_pixel(column, inked, image::Luma([u8::MAX]));
                }
            }
            run_start = row + 1;
        }
    }
}

/// Crop one segmented line from the page raster.
pub(crate) fn crop_line(image: &DynamicImage, region: LineRegion) -> DynamicImage {
    image.crop_imm(region.left, region.top, region.width, region.height)
}

/// Group rows that contain ink into contiguous line bands, merging tiny blank gaps.
fn ink_row_bands(row_ink: &[u32]) -> Vec<(u32, u32)> {
    let mut bands = Vec::new();
    let mut current_start: Option<u32> = None;
    let mut current_end = 0u32;
    for (index, &ink) in row_ink.iter().enumerate() {
        if ink == 0 {
            continue;
        }
        let row = index as u32;
        match current_start {
            Some(start) if row.saturating_sub(current_end).saturating_sub(1) > MAX_BRIDGED_BLANK_ROWS => {
                bands.push((start, current_end));
                current_start = Some(row);
            }
            Some(_) => {}
            None => current_start = Some(row),
        }
        current_end = row;
    }
    if let Some(start) = current_start {
        bands.push((start, current_end));
    }
    bands
}

/// Tight horizontal ink extent `(left, right_exclusive)` within one line band.
fn horizontal_ink_extent(gray: &image::GrayImage, top: u32, bottom: u32, threshold: u8) -> Option<(u32, u32)> {
    let width = gray.width() as usize;
    let raw = gray.as_raw();
    let mut left = width;
    let mut right = 0usize;
    for row in top as usize..=bottom as usize {
        let row_pixels = &raw[row * width..(row + 1) * width];
        if let Some(first) = row_pixels.iter().position(|&pixel| pixel <= threshold) {
            let last = row_pixels
                .iter()
                .rposition(|&pixel| pixel <= threshold)
                .unwrap_or(first);
            left = left.min(first);
            right = right.max(last + 1);
        }
    }
    (right > left).then_some((left as u32, right as u32))
}

/// Otsu threshold separating dark ink from a light background.
///
/// Returns `None` for a uniform raster (blank page or solid tone), where no threshold
/// separates two classes.
fn otsu_threshold(pixels: &[u8]) -> Option<u8> {
    if pixels.is_empty() {
        return None;
    }
    let mut histogram = [0u64; 256];
    let mut total_sum = 0f64;
    for &pixel in pixels {
        histogram[pixel as usize] += 1;
        total_sum += f64::from(pixel);
    }
    let total = pixels.len() as f64;
    let mut background_weight = 0u64;
    let mut background_sum = 0f64;
    let mut best_variance = 0f64;
    let mut best_threshold = None;
    for (level, &count) in histogram.iter().enumerate() {
        background_weight += count;
        if background_weight == 0 {
            continue;
        }
        let foreground_weight = pixels.len() as u64 - background_weight;
        if foreground_weight == 0 {
            break;
        }
        background_sum += level as f64 * count as f64;
        let background_mean = background_sum / background_weight as f64;
        let foreground_mean = (total_sum - background_sum) / foreground_weight as f64;
        let between = (background_weight as f64 / total)
            * (foreground_weight as f64 / total)
            * (background_mean - foreground_mean).powi(2);
        if between > best_variance {
            best_variance = between;
            best_threshold = Some(level as u8);
        }
    }
    best_threshold
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    fn page_with_lines(width: u32, height: u32, lines: &[(u32, u32, u32, u32)]) -> DynamicImage {
        let mut image = RgbImage::from_pixel(width, height, Rgb([255, 255, 255]));
        for &(left, top, line_width, line_height) in lines {
            for y in top..top + line_height {
                for x in left..left + line_width {
                    image.put_pixel(x, y, Rgb([0, 0, 0]));
                }
            }
        }
        DynamicImage::ImageRgb8(image)
    }

    /// Deterministic labelled set: three lines on a tall page, with asymmetric widths
    /// and vertical gaps larger than the intra-line bridge limit. The predicted boxes
    /// must match the drawn gold boxes exactly and stay in top-to-bottom reading order.
    #[test]
    fn synthetic_labelled_page_segments_all_lines_in_reading_order() {
        let gold = [(10, 20, 120, 18), (30, 60, 80, 22), (5, 120, 150, 25)];
        let image = page_with_lines(200, 180, &gold);

        let regions = segment_lines(&image);

        assert_eq!(
            regions,
            vec![
                LineRegion {
                    left: 10,
                    top: 20,
                    width: 120,
                    height: 18,
                },
                LineRegion {
                    left: 30,
                    top: 60,
                    width: 80,
                    height: 22,
                },
                LineRegion {
                    left: 5,
                    top: 120,
                    width: 150,
                    height: 25,
                },
            ],
            "segmentation must recover every gold line box in top-to-bottom order"
        );
        for (region, expected) in regions.iter().zip(gold.iter()) {
            assert_eq!(
                (region.left, region.top, region.width, region.height),
                *expected,
                "a segmentation clause changed the recovered box"
            );
        }
    }

    /// A single blank row inside a stroke is bridged; two blank rows split the line.
    #[test]
    fn bridges_one_blank_row_but_splits_at_two() {
        let bridged = page_with_lines(80, 50, &[(15, 10, 40, 4), (15, 15, 40, 4)]);
        let regions = segment_lines(&bridged);
        assert_eq!(regions.len(), 1, "one blank row must stay inside one line");
        assert_eq!(
            (regions[0].top, regions[0].height),
            (10, 9),
            "bridge keeps the full vertical extent"
        );

        let split = page_with_lines(80, 60, &[(15, 10, 40, 4), (15, 16, 40, 4)]);
        let regions = segment_lines(&split);
        assert_eq!(regions.len(), 2, "two blank rows must separate two lines");
        assert_eq!((regions[0].top, regions[0].height), (10, 4));
        assert_eq!((regions[1].top, regions[1].height), (16, 4));
    }

    #[test]
    fn blank_and_uniform_pages_have_no_lines() {
        let blank = page_with_lines(120, 300, &[]);
        assert!(segment_lines(&blank).is_empty());

        let dark = DynamicImage::ImageRgb8(RgbImage::from_pixel(40, 80, Rgb([0, 0, 0])));
        assert!(segment_lines(&dark).is_empty(), "uniform tone has no line separation");
    }

    #[test]
    fn crop_line_uses_region_geometry() {
        let image = page_with_lines(100, 60, &[(20, 10, 30, 12)]);
        let region = segment_lines(&image)[0];
        let crop = crop_line(&image, region);
        assert_eq!((crop.width(), crop.height()), (30, 12));
        assert_eq!(*crop.to_rgb8().get_pixel(0, 0), Rgb([0, 0, 0]));
    }

    #[test]
    fn a_full_height_rule_does_not_join_the_lines_of_a_page() {
        let text = [(40, 20, 100, 18), (40, 200, 100, 18), (40, 380, 100, 18)];
        let mut marks = text.to_vec();
        marks.extend([(5, 0, 3, 500), (180, 10, 12, 480)]);
        let image = page_with_lines(200, 500, &marks);

        let boxes: Vec<(u32, u32, u32, u32)> = segment_lines(&image)
            .iter()
            .map(|region| (region.left, region.top, region.width, region.height))
            .collect();

        assert_eq!(boxes, text.to_vec());
    }
}
