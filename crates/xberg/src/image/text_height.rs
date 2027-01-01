//! Estimate how tall the text in a raster is, in pixels.
//!
//! Used when a raster carries no resolution metadata: the resample factor then follows from the
//! size of the glyphs instead of from an assumed DPI (see `preprocessing::unknown_raster_dpi`).

/// Largest raster, in pixels, that is scanned. A larger one has no estimate.
const MAX_SCANNED_PIXELS: usize = 16_000_000;
// Pixel indices and component heights are stored as u32 to halve the estimator's workspace. ~keep
const _: () = assert!(MAX_SCANNED_PIXELS <= u32::MAX as usize);
const GRAY_LEVELS: usize = u8::MAX as usize + 1;
#[cfg(feature = "ocr")]
const MIN_USIZE_VECTOR_CAPACITY: u64 = 4;
/// Fewest glyph-sized components needed before the estimate is trusted.
const MIN_COMPONENTS: usize = 5;
/// Components shorter than this are specks, not glyphs.
const MIN_COMPONENT_HEIGHT: usize = 2;
/// A component taller than this fraction of the raster is a rule, a border or a picture.
const MAX_COMPONENT_HEIGHT_FRACTION: f64 = 0.25;
/// A component wider than this fraction of the raster is a rule, a border or a picture.
const MAX_COMPONENT_WIDTH_FRACTION: f64 = 0.5;
/// Largest share of the raster the ink may cover for its components to be read as text. Clean
/// text and pages cover 1-11% (176 synthetic images and 48 rendered pages); the receipts and photos
/// measured cover 30-45%, and their blobs are not letters (a receipt read as 34px text, when the
/// 3x upscale it already got is what recovers its header). ~keep
const MAX_INK_FRACTION: f64 = 0.20;
/// Percentile of component heights taken as the height of a tall glyph.
const TALL_GLYPH_PERCENTILE: f64 = 0.9;
/// Components under this fraction of a tall glyph are dots, commas and accents, not letter bodies.
const LETTER_BODY_MIN_FRACTION: f64 = 0.5;

/// Median height of the letter-sized connected components of dark-on-light (or light-on-dark)
/// text, or `None` when the raster is too large, uniform, or holds too few glyph-like components.
///
/// The cap height of the text, in practice: a printed line's tall letters dominate the
/// components that survive the dot-and-comma cut. `rgb_data` is tightly packed RGB8.
pub(crate) fn median_glyph_height(rgb_data: &[u8], width: usize, height: usize) -> Option<f64> {
    let heights = sorted_component_heights(rgb_data, width, height)?;
    Some(base_text_height(&heights))
}

fn base_text_height(heights: &[u32]) -> f64 {
    let tall_glyph = percentile(heights, TALL_GLYPH_PERCENTILE);
    let letter_bodies: Vec<u32> = heights
        .iter()
        .copied()
        .filter(|&component_height| f64::from(component_height) >= LETTER_BODY_MIN_FRACTION * tall_glyph)
        .collect();
    percentile(&letter_bodies, 0.5)
}

/// A smaller text population is at least this fraction of the tall glyph height of the picture:
/// under it, the components are dots and specks.
#[cfg(feature = "ocr")]
const SMALL_TEXT_MIN_FRACTION: f64 = 0.2;
/// A smaller text population holds at least this share of the letter bodies of the larger one.
#[cfg(feature = "ocr")]
const SMALL_TEXT_MIN_SHARE: f64 = 0.25;

/// The letter height of the raster (`median_glyph_height`) and the letter height of its smallest
/// text population, from one component pass. A raster with one text size gives the same height
/// twice. A raster that also holds at least `MIN_COMPONENTS` components between
/// `SMALL_TEXT_MIN_FRACTION` and half of the tall glyph height, in a real share of the larger
/// text, gives the height of those as the second.
#[cfg(feature = "ocr")]
pub(crate) fn text_heights(rgb_data: &[u8], width: usize, height: usize) -> Option<(f64, f64)> {
    let heights = sorted_component_heights(rgb_data, width, height)?;
    Some((base_text_height(&heights), smallest_height_of(&heights)))
}

#[cfg(feature = "ocr")]
fn smallest_height_of(heights: &[u32]) -> f64 {
    let tall_glyph = percentile(heights, TALL_GLYPH_PERCENTILE);
    let (small, bodies): (Vec<u32>, Vec<u32>) = heights
        .iter()
        .copied()
        .filter(|&component_height| f64::from(component_height) >= SMALL_TEXT_MIN_FRACTION * tall_glyph)
        .partition(|&component_height| f64::from(component_height) < LETTER_BODY_MIN_FRACTION * tall_glyph);
    if small.len() < MIN_COMPONENTS || (small.len() as f64) < SMALL_TEXT_MIN_SHARE * bodies.len() as f64 {
        return percentile(&bodies, 0.5);
    }
    let small_tall = percentile(&small, TALL_GLYPH_PERCENTILE);
    let letters: Vec<u32> = small
        .into_iter()
        .filter(|&component_height| f64::from(component_height) >= LETTER_BODY_MIN_FRACTION * small_tall)
        .collect();
    percentile(&letters, 0.5)
}

/// The sorted heights of the glyph-sized components, or `None` as `median_glyph_height` says.
fn sorted_component_heights(rgb_data: &[u8], width: usize, height: usize) -> Option<Vec<u32>> {
    let pixel_count = width.checked_mul(height)?;
    if pixel_count == 0 || pixel_count > MAX_SCANNED_PIXELS || rgb_data.len() != pixel_count.checked_mul(3)? {
        return None;
    }

    let luminance: Vec<u8> = rgb_data
        .as_chunks::<3>()
        .0
        .iter()
        .map(|pixel| ((299 * u32::from(pixel[0]) + 587 * u32::from(pixel[1]) + 114 * u32::from(pixel[2])) / 1000) as u8)
        .collect();
    let threshold = otsu_threshold(&luminance)?;
    let mut foreground: Vec<bool> = luminance.iter().map(|&value| value <= threshold).collect();
    drop(luminance);
    let foreground_pixels = foreground.iter().filter(|&&is_foreground| is_foreground).count();
    if foreground_pixels == 0 || foreground_pixels == pixel_count {
        return None;
    }
    if foreground_pixels * 2 > pixel_count {
        foreground
            .iter_mut()
            .for_each(|is_foreground| *is_foreground = !*is_foreground);
    }
    let ink_pixels = foreground_pixels.min(pixel_count - foreground_pixels);
    if ink_pixels as f64 > MAX_INK_FRACTION * pixel_count as f64 {
        return None;
    }

    let mut heights = component_heights(&mut foreground, width, height);
    if heights.len() < MIN_COMPONENTS {
        return None;
    }
    heights.sort_unstable();
    Some(heights)
}

/// Heap-buffer upper bound for the pinned Rust1.99 glyph estimator.
#[cfg(feature = "ocr")]
pub(crate) fn glyph_workspace_bound(width: usize, height: usize) -> Option<u64> {
    let pixels = width.checked_mul(height)?;
    if pixels == 0 || pixels > MAX_SCANNED_PIXELS {
        return Some(0);
    }
    let pixels = pixels as u64;
    let ink = (MAX_INK_FRACTION * pixels as f64).ceil() as u64;
    // RawVec::grow_amortized doubles u32 vectors with minimum capacity4.
    // Each foreground pixel enters the DFS once; a retained component has at
    // least2 pixels. Thus capacities are at most2*ink for DFS and ink for heights.
    // The later filtered-height vectors cannot exceed their combined bound. ~keep
    let stack = ink.checked_mul(2)?.max(MIN_USIZE_VECTOR_CAPACITY);
    let heights = ink.max(MIN_USIZE_VECTOR_CAPACITY);
    // A growing vector may retain its old allocation during realloc; only one
    // grows at a time, and its prior capacity cannot exceed ink. ~keep
    let vectors = stack
        .checked_add(heights)?
        .checked_add(ink)?
        .checked_mul(size_of::<u32>() as u64)?;
    let components = pixels.checked_add(vectors)?;
    let luminance_and_mask = pixels.checked_mul(2)?;
    components
        .max(luminance_and_mask)
        .checked_add((GRAY_LEVELS * size_of::<u64>() + 4 * size_of::<Vec<usize>>()) as u64)
}

/// Linear-interpolated percentile `fraction` (0..=1) of a sorted, non-empty slice.
fn percentile(sorted: &[u32], fraction: f64) -> f64 {
    let position = fraction * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let weight = position - lower as f64;
    f64::from(sorted[lower]) * (1.0 - weight) + f64::from(sorted[upper]) * weight
}

/// Otsu's threshold: the grey level that best separates the histogram into two classes.
fn otsu_threshold(luminance: &[u8]) -> Option<u8> {
    let mut histogram = [0u64; GRAY_LEVELS];
    for &value in luminance {
        histogram[usize::from(value)] += 1;
    }
    otsu_level(&histogram)
}

/// [`otsu_threshold`] of a raster whose histogram is already counted.
pub(crate) fn otsu_level(histogram: &[u64; GRAY_LEVELS]) -> Option<u8> {
    let total: u64 = histogram.iter().sum();
    let weighted_total: u64 = histogram
        .iter()
        .enumerate()
        .map(|(level, &count)| level as u64 * count)
        .sum();

    let mut below_count = 0u64;
    let mut below_weight = 0u64;
    let mut best: Option<(f64, u8)> = None;
    for (level, &count) in histogram.iter().enumerate() {
        below_count += count;
        if below_count == 0 {
            continue;
        }
        let above_count = total - below_count;
        if above_count == 0 {
            break;
        }
        below_weight += level as u64 * count;
        let below_mean = below_weight as f64 / below_count as f64;
        let above_mean = (weighted_total - below_weight) as f64 / above_count as f64;
        let variance = below_count as f64 * above_count as f64 * (below_mean - above_mean).powi(2);
        if best.is_none_or(|(best_variance, _)| variance > best_variance) {
            best = Some((variance, level as u8));
        }
    }
    best.map(|(_, level)| level)
}

/// Heights of the 8-connected foreground components that can be glyphs. Consumes `foreground`:
/// every visited pixel is cleared.
fn component_heights(foreground: &mut [bool], width: usize, height: usize) -> Vec<u32> {
    let max_height = MAX_COMPONENT_HEIGHT_FRACTION * height as f64;
    let max_width = MAX_COMPONENT_WIDTH_FRACTION * width as f64;
    let mut heights = Vec::new();
    let mut stack: Vec<u32> = Vec::new();

    for start in 0..foreground.len() {
        if !foreground[start] {
            continue;
        }
        foreground[start] = false;
        stack.push(start as u32);
        let (mut min_x, mut max_x) = (start % width, start % width);
        let (mut min_y, mut max_y) = (start / width, start / width);

        while let Some(index) = stack.pop() {
            let index = index as usize;
            let (x, y) = (index % width, index / width);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            claim_neighbours(foreground, &mut stack, (x, y), (width, height));
        }

        let component_height = max_y - min_y + 1;
        let component_width = max_x - min_x + 1;
        if component_height >= MIN_COMPONENT_HEIGHT
            && component_height as f64 <= max_height
            && component_width as f64 <= max_width
        {
            heights.push(component_height as u32);
        }
    }
    heights
}

/// Clear and queue the foreground pixels among the eight neighbours of `(x, y)`.
fn claim_neighbours(
    foreground: &mut [bool],
    stack: &mut Vec<u32>,
    (x, y): (usize, usize),
    (width, height): (usize, usize),
) {
    for next_y in y.saturating_sub(1)..=(y + 1).min(height - 1) {
        for next_x in x.saturating_sub(1)..=(x + 1).min(width - 1) {
            let neighbour = next_y * width + next_x;
            if foreground[neighbour] {
                foreground[neighbour] = false;
                stack.push(neighbour as u32);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Black rectangles standing in for letters: `count` of them, each `glyph_height` tall,
    /// `glyph_width` wide and spaced `pitch` apart, on a white raster.
    fn raster_of_glyphs(
        width: usize,
        height: usize,
        glyph_height: usize,
        glyph_width: usize,
        pitch: usize,
        count: usize,
    ) -> Vec<u8> {
        let mut rgb = vec![255u8; width * height * 3];
        for glyph in 0..count {
            let left = 10 + glyph * pitch;
            for y in 10..10 + glyph_height {
                for x in left..left + glyph_width {
                    let index = (y * width + x) * 3;
                    rgb[index..index + 3].fill(0);
                }
            }
        }
        rgb
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn glyph_workspace_includes_old_and_new_vector_allocations_and_skips_oversized_probes() {
        let expected = 100
            + (40 + 20 + 20) * size_of::<u32>() as u64
            + (GRAY_LEVELS * size_of::<u64>() + 4 * size_of::<Vec<usize>>()) as u64;
        assert_eq!(glyph_workspace_bound(10, 10), Some(expected));
        assert_eq!(glyph_workspace_bound(MAX_SCANNED_PIXELS + 1, 1), Some(0));
        assert_eq!(glyph_workspace_bound(usize::MAX, 2), None);
    }

    /// The ocr-images-fast `ndl_meiji_vertical_01.jpg` scan: a 3630x2777 JPEG of 1_020_601 bytes
    /// with no resolution metadata. Its glyph estimate must fit the default 100 MiB content limit
    /// beside the retained encoded bytes and decoded RGB raster, as `candidate_dpi` charges them;
    /// with usize indices the bound was 74.6 MB against 72.6 MB available and extraction failed.
    #[cfg(feature = "ocr")]
    #[test]
    fn glyph_workspace_of_a_ten_megapixel_scan_fits_the_default_content_limit() {
        let (width, height, encoded) = (3630u64, 2777u64, 1_020_601u64);
        let default_limit = crate::security::SecurityLimits::default().max_content_size as u64;
        let available = default_limit - (2 * encoded + 3 * width * height);
        let peak = glyph_workspace_bound(width as usize, height as usize).unwrap();
        assert!(
            peak <= available,
            "glyph workspace {peak} exceeds the available {available}"
        );
    }

    #[test]
    fn should_report_the_height_of_the_glyph_sized_components() {
        let rgb = raster_of_glyphs(400, 200, 26, 14, 20, 15);
        assert_eq!(median_glyph_height(&rgb, 400, 200), Some(26.0));
    }

    #[test]
    fn should_report_the_same_height_for_light_text_on_a_dark_ground() {
        let mut rgb = raster_of_glyphs(400, 100, 12, 8, 14, 20);
        rgb.iter_mut().for_each(|channel| *channel = 255 - *channel);
        assert_eq!(median_glyph_height(&rgb, 400, 100), Some(12.0));
    }

    #[test]
    fn should_ignore_dots_beside_the_letters() {
        let mut rgb = raster_of_glyphs(400, 100, 20, 10, 16, 20);
        for dot in 0..30 {
            let index = ((60 + dot % 3) * 400 + 12 + dot * 12) * 3;
            rgb[index..index + 3].fill(0);
        }
        assert_eq!(median_glyph_height(&rgb, 400, 100), Some(20.0));
    }

    /// A white raster with a row of `large_count` squares of `large` pixels and a row of
    /// `small_count` squares of `small` pixels, 4 glyph widths apart.
    #[cfg(feature = "ocr")]
    fn raster_of_two_sizes(large: usize, large_count: usize, small: usize, small_count: usize) -> Vec<u8> {
        let (width, height) = (2000usize, 200usize);
        let mut rgb = vec![255u8; width * height * 3];
        for (row_top, size, count) in [(10usize, large, large_count), (120, small, small_count)] {
            for glyph in 0..count {
                let left = 10 + glyph * size * 4;
                for y in row_top..row_top + size {
                    for x in left..left + size {
                        let index = (y * width + x) * 3;
                        rgb[index..index + 3].fill(0);
                    }
                }
            }
        }
        rgb
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_report_both_heights_of_a_raster_with_two_text_sizes() {
        let rgb = raster_of_two_sizes(33, 12, 10, 12);
        assert_eq!(median_glyph_height(&rgb, 2000, 200), Some(33.0));
        assert_eq!(text_heights(&rgb, 2000, 200), Some((33.0, 10.0)));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_report_one_height_twice_for_a_raster_with_one_text_size() {
        let rgb = raster_of_glyphs(400, 200, 26, 14, 20, 15);
        let single = median_glyph_height(&rgb, 400, 200).expect("the raster holds text");
        assert_eq!(text_heights(&rgb, 400, 200), Some((single, single)));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_not_read_specks_beside_large_text_as_a_text_population() {
        // 6 px specks beside 33 px letters are under a fifth of the tall glyph height.
        let rgb = raster_of_two_sizes(33, 12, 6, 12);
        assert_eq!(text_heights(&rgb, 2000, 200), Some((33.0, 33.0)));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_not_read_a_thin_share_of_small_components_as_a_text_population() {
        // 5 components of 8 px beside 24 components of 20 px: 5 is under a quarter of 24.
        let rgb = raster_of_two_sizes(20, 24, 8, 5);
        assert_eq!(text_heights(&rgb, 2000, 200), Some((20.0, 20.0)));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_not_read_a_few_small_components_as_a_text_population() {
        let rgb = raster_of_two_sizes(33, 12, 10, 4);
        assert_eq!(text_heights(&rgb, 2000, 200), Some((33.0, 33.0)));
    }

    /// A white 2000 x 200 raster with a row of squares for each `(size, count)`.
    #[cfg(feature = "ocr")]
    fn raster_of_rows(rows: &[(usize, usize)]) -> Vec<u8> {
        let mut rgb = vec![255u8; 2000 * 200 * 3];
        for (row, &(size, count)) in rows.iter().enumerate() {
            for glyph in 0..count {
                let left = 10 + glyph * size * 4;
                for y in 10 + row * 60..10 + row * 60 + size {
                    let start = (y * 2000 + left) * 3;
                    rgb[start..start + size * 3].fill(0);
                }
            }
        }
        rgb
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_not_let_marks_beside_small_letters_lower_their_height() {
        // The 7 px marks are over a fifth of the 34 px letters, but under half of the 16 px ones.
        let rgb = raster_of_rows(&[(34, 14), (16, 6), (7, 8)]);
        assert_eq!(text_heights(&rgb, 2000, 200), Some((34.0, 16.0)));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn should_read_letters_of_half_the_tall_height_as_the_same_text() {
        let rgb = raster_of_rows(&[(34, 14), (17, 12)]);
        assert_eq!(text_heights(&rgb, 2000, 200), Some((34.0, 34.0)));
    }

    #[test]
    fn should_give_no_estimate_for_a_raster_without_text() {
        assert_eq!(median_glyph_height(&vec![255u8; 100 * 100 * 3], 100, 100), None);
        let few = raster_of_glyphs(400, 100, 20, 10, 40, 3);
        assert_eq!(median_glyph_height(&few, 400, 100), None);
    }

    #[test]
    fn should_give_no_estimate_when_the_ink_covers_a_large_share_of_the_raster() {
        let mut rgb = raster_of_glyphs(400, 200, 26, 14, 20, 15);
        for pixel in rgb.as_chunks_mut::<3>().0.iter_mut().skip(30_000).step_by(2) {
            pixel.fill(0);
        }
        assert_eq!(median_glyph_height(&rgb, 400, 200), None);
    }

    #[test]
    fn should_give_no_estimate_for_a_buffer_that_does_not_match_the_size() {
        assert_eq!(median_glyph_height(&[0u8; 10], 100, 100), None);
        assert_eq!(median_glyph_height(&[], 0, 0), None);
    }
}
