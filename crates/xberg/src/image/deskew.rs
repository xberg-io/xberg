//! Small-angle deskew for the OCR backends that read the raster directly.
//!
//! The Tesseract path deskews through Leptonica, which only some feature sets link, so this
//! one is pure Rust: a projection-profile estimate over the dark pixels, then a bilinear
//! rotation about the center.

use image::{GrayImage, RgbImage};
#[cfg(any(test, all(sceptre_ocr, not(target_arch = "wasm32"))))]
use std::borrow::Borrow;

/// Largest skew searched for, in degrees. A best angle at this bound is not trusted.
const MAX_SKEW_DEGREES: f32 = 5.0;
/// Smaller skews are left alone: resampling costs more than it returns.
const MIN_SKEW_DEGREES: f32 = 0.5;
/// How much sharper than the unrotated row profile the best one must be.
const MIN_PROFILE_GAIN: f64 = 1.05;
const COARSE_STEP_DEGREES: f32 = 0.25;
const FINE_STEP_DEGREES: f32 = 0.05;
/// Long side of the sample the angle is estimated on.
const SAMPLE_LONG_SIDE: u32 = 1000;
const PROFILE_ROWS: usize = 2 * SAMPLE_LONG_SIDE as usize;
/// Too few dark pixels to carry a text baseline.
const MIN_INK_PIXELS: usize = 200;

/// The rotation in degrees that levels the text rows, positive counter-clockwise on screen,
/// or `None` when the raster shows no skew worth correcting.
#[cfg(any(test, all(sceptre_ocr, not(target_arch = "wasm32"))))]
pub(crate) fn correction_angle(image: &RgbImage) -> Option<f32> {
    correction_angle_of_ink(&ink_pixels(image))
}

fn correction_angle_of_ink(ink: &[(f32, f32)]) -> Option<f32> {
    if ink.len() < MIN_INK_PIXELS {
        return None;
    }
    let level = profile_sharpness(ink, 0.0);
    let steps = (MAX_SKEW_DEGREES / COARSE_STEP_DEGREES) as i32;
    let coarse = sharpest(ink, (-steps..=steps).map(|step| step as f32 * COARSE_STEP_DEGREES));
    let fine_steps = (COARSE_STEP_DEGREES / FINE_STEP_DEGREES).round() as i32;
    let angle = sharpest(
        ink,
        (-fine_steps..=fine_steps).map(|step| coarse.0 + step as f32 * FINE_STEP_DEGREES),
    );

    is_trusted(angle.0, angle.1, level).then_some(angle.0)
}

fn is_trusted(degrees: f32, sharpness: f64, level_sharpness: f64) -> bool {
    degrees.abs() >= MIN_SKEW_DEGREES
        && degrees.abs() < MAX_SKEW_DEGREES
        && sharpness >= level_sharpness * MIN_PROFILE_GAIN
}

/// [`deskew`] when `enabled`, otherwise `image` unchanged.
#[cfg(any(test, all(sceptre_ocr, not(target_arch = "wasm32"))))]
pub(crate) fn deskew_if<T>(enabled: bool, image: T) -> T
where
    T: Borrow<RgbImage> + From<RgbImage>,
{
    if !enabled {
        return image;
    }
    let (image, degrees) = deskew(image);
    if let Some(degrees) = degrees {
        tracing::debug!(degrees, "Deskewed the OCR raster");
    }
    image
}

#[cfg(paddle_ocr)]
pub(crate) enum PaddleDeskewFailure {
    Budget,
    Allocation(std::collections::TryReserveError),
}

/// Apply Paddle's deskew only when its scratch and output fit alongside the live rasters.
///
/// The byte limit controls admission. Grayscale sampling and full-raster rotation use infallible
/// allocation, so exhaustion in those allocations follows Rust's allocator behavior. Allocation
/// failures for ink points and channel scratch are reported to the caller.
#[cfg(paddle_ocr)]
pub(crate) fn deskew_paddle_page(
    enabled: bool,
    image: std::sync::Arc<RgbImage>,
    retained_source_bytes: u64,
    limits: &crate::extractors::security::SecurityLimits,
) -> (std::sync::Arc<RgbImage>, Option<PaddleDeskewFailure>) {
    deskew_paddle_page_with_reservation(enabled, image, retained_source_bytes, limits, Vec::try_reserve_exact)
}

#[cfg(paddle_ocr)]
fn deskew_paddle_page_with_reservation(
    enabled: bool,
    mut image: std::sync::Arc<RgbImage>,
    retained_source_bytes: u64,
    limits: &crate::extractors::security::SecurityLimits,
    reserve: impl FnOnce(&mut Vec<(f32, f32)>, usize) -> Result<(), std::collections::TryReserveError>,
) -> (std::sync::Arc<RgbImage>, Option<PaddleDeskewFailure>) {
    if !enabled {
        return (image, None);
    }
    let (width, height) = image.dimensions();
    let source_bytes = u64::try_from(image.as_raw().len()).unwrap_or(u64::MAX);
    let Some(live_bytes) = source_bytes.checked_add(retained_source_bytes) else {
        return (image, Some(PaddleDeskewFailure::Budget));
    };
    let fits = |additional_bytes| {
        crate::extraction::image_decode::validate_image_live_bytes(width, height, live_bytes, additional_bytes, limits)
            .is_ok()
    };
    if !deskew_estimation_bytes(width, height).is_some_and(fits) {
        return (image, Some(PaddleDeskewFailure::Budget));
    }
    let plane_bytes = u64::from(width) * u64::from(height);
    let full_output_fits = plane_bytes.checked_mul(3).is_some_and(fits);

    let gray = sample_gray(&image);
    let Some(threshold) = ink_threshold(&gray) else {
        return (image, None);
    };
    let mut ink = Vec::new();
    // Reserve the exact number of dark points to avoid overlapping old and new Vec buffers.
    if let Err(error) = reserve(&mut ink, dark_pixels(&gray, threshold).count()) {
        return (image, Some(PaddleDeskewFailure::Allocation(error)));
    }
    ink.extend(dark_pixels(&gray, threshold));
    drop(gray);
    let Some(degrees) = correction_angle_of_ink(&ink) else {
        return (image, None);
    };
    drop(ink);
    if full_output_fits {
        image = std::sync::Arc::new(rotate(&image, degrees));
    } else {
        let Some(pixels) = std::sync::Arc::get_mut(&mut image).filter(|_| fits(plane_bytes)) else {
            return (image, Some(PaddleDeskewFailure::Budget));
        };
        if let Err(error) = rotate_with_channel_scratch(pixels, degrees) {
            return (image, Some(PaddleDeskewFailure::Allocation(error)));
        }
    }
    tracing::debug!(degrees, "Deskewed the OCR raster");
    (image, None)
}

#[cfg(paddle_ocr)]
fn deskew_estimation_bytes(width: u32, height: u32) -> Option<u64> {
    let full_gray = u64::from(width).checked_mul(u64::from(height))?;
    let (sample_width, sample_height) = sample_dimensions(width, height);
    let sample_gray = u64::from(sample_width).checked_mul(u64::from(sample_height))?;
    let thumbnail = if (sample_width, sample_height) == (width, height) {
        0
    } else {
        sample_gray
    };
    let ink = sample_gray.checked_mul(std::mem::size_of::<(f32, f32)>() as u64)?;
    let profile = (PROFILE_ROWS * std::mem::size_of::<u32>()) as u64;
    // Each phase drops its scratch before the next phase; the RGB source stays live throughout.
    Some(
        full_gray
            .checked_add(thumbnail)?
            .max(sample_gray.checked_add(ink)?)
            .max(ink.checked_add(profile)?),
    )
}

/// Level `image`, keeping its dimensions so that coordinates stay in the page frame. Returns
/// the input unchanged, and no angle, when it shows no skew.
#[cfg(any(test, all(sceptre_ocr, not(target_arch = "wasm32"))))]
pub(crate) fn deskew<T>(image: T) -> (T, Option<f32>)
where
    T: Borrow<RgbImage> + From<RgbImage>,
{
    match correction_angle(image.borrow()) {
        Some(degrees) => (rotate(image.borrow(), degrees).into(), Some(degrees)),
        None => (image, None),
    }
}

fn sample_dimensions(width: u32, height: u32) -> (u32, u32) {
    let long_side = width.max(height);
    if long_side <= SAMPLE_LONG_SIDE {
        return (width, height);
    }
    let scale = f64::from(SAMPLE_LONG_SIDE) / f64::from(long_side);
    (
        ((f64::from(width) * scale) as u32).max(1),
        ((f64::from(height) * scale) as u32).max(1),
    )
}

fn sample_gray(image: &RgbImage) -> GrayImage {
    let gray = image::imageops::grayscale(image);
    let (width, height) = sample_dimensions(gray.width(), gray.height());
    if (width, height) == gray.dimensions() {
        gray
    } else {
        image::imageops::thumbnail(&gray, width, height)
    }
}

/// Pixels darker than one standard deviation below the mean gray are ink.
fn ink_threshold(gray: &GrayImage) -> Option<f64> {
    let count = f64::from(gray.width()) * f64::from(gray.height());
    if count == 0.0 {
        return None;
    }
    let mean = gray.pixels().map(|pixel| f64::from(pixel.0[0])).sum::<f64>() / count;
    let variance = gray
        .pixels()
        .map(|pixel| (f64::from(pixel.0[0]) - mean).powi(2))
        .sum::<f64>()
        / count;
    Some(mean - variance.sqrt())
}

fn dark_pixels(gray: &GrayImage, threshold: f64) -> impl Iterator<Item = (f32, f32)> + '_ {
    gray.enumerate_pixels()
        .filter(move |(_, _, pixel)| f64::from(pixel.0[0]) < threshold)
        .map(|(x, y, _)| (x as f32, y as f32))
}

#[cfg(any(test, all(sceptre_ocr, not(target_arch = "wasm32"))))]
fn ink_pixels(image: &RgbImage) -> Vec<(f32, f32)> {
    let gray = sample_gray(image);
    let Some(threshold) = ink_threshold(&gray) else {
        return Vec::new();
    };
    dark_pixels(&gray, threshold).collect()
}

/// Sum of squared row counts after shearing the ink by `degrees`: highest when text rows
/// fall into as few rows as possible.
fn profile_sharpness(ink: &[(f32, f32)], degrees: f32) -> f64 {
    let slope = degrees.to_radians().tan();
    let offset = 2.0 * SAMPLE_LONG_SIDE as f32 * MAX_SKEW_DEGREES.to_radians().tan() + 1.0;
    let mut rows = vec![0u32; PROFILE_ROWS];
    for &(x, y) in ink {
        let row = (y - x * slope + offset).round() as usize;
        if let Some(count) = rows.get_mut(row) {
            *count += 1;
        }
    }
    rows.iter().map(|&count| f64::from(count).powi(2)).sum()
}

fn sharpest(ink: &[(f32, f32)], angles: impl Iterator<Item = f32>) -> (f32, f64) {
    angles
        .map(|angle| (angle, profile_sharpness(ink, angle)))
        .fold((0.0, 0.0), |best, next| if next.1 > best.1 { next } else { best })
}

/// Bilinear rotation about the center onto a same-sized white canvas. A positive angle turns
/// the content counter-clockwise on screen.
fn rotate(image: &RgbImage, degrees: f32) -> RgbImage {
    let (width, height) = image.dimensions();
    let locate = rotation_samples(width, height, degrees);
    let source = image.as_raw();
    RgbImage::from_fn(width, height, |x, y| {
        let sample = locate(x, y);
        image::Rgb(std::array::from_fn(|channel| {
            sample.interpolate(|pixel| source[pixel * 3 + channel])
        }))
    })
}

#[cfg(paddle_ocr)]
fn rotate_with_channel_scratch(image: &mut RgbImage, degrees: f32) -> Result<(), std::collections::TryReserveError> {
    let (width, height) = image.dimensions();
    let locate = rotation_samples(width, height, degrees);
    let mut plane = Vec::new();
    plane.try_reserve_exact(image.pixels().len())?;
    // Only the channel being written is read from the scratch plane. Keep the other two
    // channels untouched until their turn, and reuse the plane without reallocating it.
    for channel in 0..3 {
        plane.clear();
        plane.extend(image.pixels().map(|pixel| pixel.0[channel]));
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            pixel.0[channel] = locate(x, y).interpolate(|index| plane[index]);
        }
    }
    Ok(())
}

struct BilinearSample {
    corners: [Option<usize>; 4],
    fx: f32,
    fy: f32,
}

impl BilinearSample {
    fn interpolate(&self, sample: impl Fn(usize) -> u8) -> u8 {
        let [left, right, lower_left, lower_right] = self.corners.map(|index| f32::from(index.map_or(255, &sample)));
        let upper = left * (1.0 - self.fx) + right * self.fx;
        let lower = lower_left * (1.0 - self.fx) + lower_right * self.fx;
        (upper * (1.0 - self.fy) + lower * self.fy).round() as u8
    }
}

fn rotation_samples(width: u32, height: u32, degrees: f32) -> impl Fn(u32, u32) -> BilinearSample {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let center_x = (width as f32 - 1.0) / 2.0;
    let center_y = (height as f32 - 1.0) / 2.0;
    let index = move |x: i64, y: i64| {
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
            None
        } else {
            Some(y as usize * width as usize + x as usize)
        }
    };

    move |x, y| {
        let dx = x as f32 - center_x;
        let dy = y as f32 - center_y;
        let source_x = cos * dx - sin * dy + center_x;
        let source_y = sin * dx + cos * dy + center_y;
        let (left, top) = (source_x.floor(), source_y.floor());
        let (fx, fy) = (source_x - left, source_y - top);
        let (left, top) = (left as i64, top as i64);
        BilinearSample {
            corners: [
                index(left, top),
                index(left + 1, top),
                index(left, top + 1),
                index(left + 1, top + 1),
            ],
            fx,
            fy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of dashes whose baselines fall by `degrees` towards the right.
    fn ruled_page(degrees: f32) -> RgbImage {
        let slope = degrees.to_radians().tan();
        RgbImage::from_fn(800, 1000, |x, y| {
            let row = (y as f32 - x as f32 * slope).round() as i32;
            let inked = (100..700).contains(&x) && (150..850).contains(&row) && row.rem_euclid(40) < 8 && x % 30 < 22;
            image::Rgb([if inked { 0 } else { 255 }; 3])
        })
    }

    #[test]
    fn estimates_the_rotation_that_levels_skewed_rows() {
        for skew in [1.3_f32, -2.0, 3.5] {
            let angle = correction_angle(&ruled_page(skew)).expect("a skewed page has an angle");
            assert!((angle - skew).abs() <= 0.15, "skew {skew} estimated as {angle}");
        }
    }

    #[test]
    fn deskew_levels_the_rows_and_keeps_the_dimensions() {
        let (leveled, angle) = deskew(ruled_page(1.3));

        assert!(angle.is_some());
        assert_eq!(leveled.dimensions(), (800, 1000));
        assert_eq!(correction_angle(&leveled), None);
    }

    #[test]
    fn deskews_only_when_enabled() {
        assert_eq!(deskew_if(false, ruled_page(1.3)), ruled_page(1.3));
        assert_ne!(deskew_if(true, ruled_page(1.3)), ruled_page(1.3));
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_deskew_requires_room_for_the_largest_scratch_phase() {
        let image = std::sync::Arc::new(ruled_page(1.3));
        let source_bytes = image.as_raw().len();
        let gray_bytes = 800 * 1000;
        let peak = source_bytes + gray_bytes * (1 + std::mem::size_of::<(f32, f32)>());
        assert!(peak > 2 * source_bytes);
        let mut limits = crate::extractors::security::SecurityLimits {
            max_content_size: peak - 1,
            ..Default::default()
        };
        let (skipped, error) = deskew_paddle_page(true, std::sync::Arc::clone(&image), 0, &limits);
        assert!(matches!(error, Some(PaddleDeskewFailure::Budget)));
        assert!(std::sync::Arc::ptr_eq(&skipped, &image));

        limits.max_content_size = peak;
        let (skipped, error) = deskew_paddle_page(true, std::sync::Arc::clone(&image), source_bytes as u64, &limits);
        assert!(matches!(error, Some(PaddleDeskewFailure::Budget)));
        assert!(std::sync::Arc::ptr_eq(&skipped, &image));

        limits.max_content_size += source_bytes;
        let (corrected, error) = deskew_paddle_page(true, std::sync::Arc::clone(&image), source_bytes as u64, &limits);
        assert!(error.is_none());
        assert_ne!(*corrected, *image);
        assert_eq!(*corrected, deskew_if(true, (*image).clone()));
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_deskew_channel_scratch_matches_rgb_rotation_byte_for_byte() {
        let original = RgbImage::from_fn(29, 17, |x, y| {
            image::Rgb([(x * 7) as u8, (y * 13) as u8, (x * y) as u8])
        });
        for degrees in [-3.5, 1.3, 4.9] {
            let mut in_place = original.clone();
            rotate_with_channel_scratch(&mut in_place, degrees).expect("small channel allocation");
            assert_eq!(in_place.as_raw(), rotate(&original, degrees).as_raw());
        }
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_deskew_uses_channel_scratch_only_for_unique_pixels() {
        let image = image::imageops::resize(&ruled_page(1.3), 1600, 2000, image::imageops::FilterType::Nearest);
        let source_bytes = image.as_raw().len();
        let estimation = deskew_estimation_bytes(image.width(), image.height()).unwrap() as usize;
        assert!(
            estimation < source_bytes,
            "the rotation output exceeds the estimation scratch"
        );
        let limits = crate::extractors::security::SecurityLimits {
            max_content_size: source_bytes + estimation,
            ..Default::default()
        };
        let expected = deskew_if(true, image.clone());
        assert_ne!(expected, image, "the page has visible skew");
        let original = std::sync::Arc::new(image);
        let pointer = original.as_raw().as_ptr();
        let (shared, failure) = deskew_paddle_page(true, std::sync::Arc::clone(&original), 0, &limits);
        assert!(matches!(failure, Some(PaddleDeskewFailure::Budget)));
        assert!(std::sync::Arc::ptr_eq(&original, &shared));
        drop(shared);

        let (corrected, failure) = deskew_paddle_page(true, original, 0, &limits);
        assert!(failure.is_none());
        assert_eq!(corrected.as_raw().as_ptr(), pointer);
        assert_eq!(*corrected, expected);
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_deskew_returns_the_original_pixels_and_the_reservation_error() {
        let image = std::sync::Arc::new(RgbImage::new(32, 32));
        let (fallback, error) = deskew_paddle_page_with_reservation(
            true,
            std::sync::Arc::clone(&image),
            0,
            &Default::default(),
            |ink, _| ink.try_reserve_exact(usize::MAX),
        );
        assert!(std::sync::Arc::ptr_eq(&fallback, &image));
        assert!(matches!(error, Some(PaddleDeskewFailure::Allocation(_))));
    }

    #[cfg(paddle_ocr)]
    #[test]
    fn paddle_deskew_disabled_or_without_skew_has_no_failure() {
        let image = std::sync::Arc::new(RgbImage::new(32, 32));
        let tiny_limit = crate::extractors::security::SecurityLimits {
            max_content_size: 1,
            ..Default::default()
        };
        for (enabled, limits) in [(false, tiny_limit), (true, Default::default())] {
            let (page, failure) = deskew_paddle_page(enabled, std::sync::Arc::clone(&image), 0, &limits);
            assert!(std::sync::Arc::ptr_eq(&page, &image));
            assert!(failure.is_none());
        }
    }

    /// `lines` text rows of `length` pixels each, sloping by `degrees`, in sample coordinates.
    fn ink_lines(lines: u32, length: u32, degrees: f32) -> Vec<(f32, f32)> {
        let slope = degrees.to_radians().tan();
        (0..lines)
            .flat_map(|line| (0..length).map(move |x| (x as f32, 100.0 + 40.0 * line as f32 + x as f32 * slope)))
            .collect()
    }

    #[test]
    fn refuses_an_estimate_when_the_unrotated_profile_is_as_sharp_as_the_best() {
        let ink = ink_lines(12, 20, 0.75);
        let level = profile_sharpness(&ink, 0.0);
        let tilted = profile_sharpness(&ink, -0.75);

        assert!(
            tilted >= level,
            "the tilted profile must be at least as sharp: {tilted} < {level}"
        );
        assert!(
            tilted < level * MIN_PROFILE_GAIN,
            "the gain guard must reject this tilt"
        );
        assert_eq!(correction_angle_of_ink(&ink), None);
    }

    #[test]
    fn estimates_to_the_fine_step_not_the_coarse_one() {
        for skew in [1.4_f32, -2.1, 3.6] {
            let angle = correction_angle_of_ink(&ink_lines(10, 900, skew)).expect("a skewed page has an angle");
            assert!((angle - skew).abs() <= 0.06, "skew {skew} estimated as {angle}");
        }
    }

    #[test]
    fn needs_at_least_the_minimum_ink_pixels() {
        let lines = |count: usize| ink_lines(10, 400, 1.3).into_iter().take(count).collect::<Vec<_>>();
        let first_line = |count: u32| ink_lines(1, count, 1.3);

        assert!(correction_angle_of_ink(&first_line(199)).is_none());
        assert!(correction_angle_of_ink(&first_line(200)).is_some());
        assert!(correction_angle_of_ink(&lines(200)).is_some());
    }

    #[test]
    fn trusts_only_angles_between_the_bounds_and_a_sharper_profile() {
        assert!(!is_trusted(0.49, 2.0, 1.0));
        assert!(is_trusted(0.5, 2.0, 1.0));
        assert!(is_trusted(-0.5, 2.0, 1.0));
        assert!(is_trusted(4.99, 2.0, 1.0));
        assert!(!is_trusted(5.0, 2.0, 1.0));
        assert!(!is_trusted(-5.0, 2.0, 1.0));
        assert!(!is_trusted(1.0, 1.04, 1.0));
        assert!(is_trusted(1.0, 1.05, 1.0));
    }

    #[test]
    fn estimates_on_a_sample_no_larger_than_the_long_side() {
        let page = RgbImage::from_fn(3000, 2000, |x, y| {
            image::Rgb([if (x + y) % 7 == 0 { 0 } else { 255 }; 3])
        });
        let ink = ink_pixels(&page);
        let max_x = ink.iter().map(|point| point.0).fold(0.0, f32::max);
        let max_y = ink.iter().map(|point| point.1).fold(0.0, f32::max);

        assert!((990.0..=999.0).contains(&max_x), "x reaches {max_x}");
        assert!((655.0..=667.0).contains(&max_y), "y reaches {max_y}");
    }

    #[test]
    fn rotation_exposes_white_corners_not_black_ones() {
        let black = RgbImage::from_pixel(200, 200, image::Rgb([0; 3]));
        let turned = rotate(&black, 4.0);

        assert_eq!(turned.get_pixel(0, 0).0, [255; 3]);
        assert_eq!(turned.get_pixel(199, 199).0, [255; 3]);
        assert_eq!(turned.get_pixel(100, 100).0, [0; 3]);
    }

    #[test]
    fn leaves_level_blank_and_over_range_pages_untouched() {
        for page in [
            ruled_page(0.0),
            ruled_page(0.3),
            ruled_page(8.0),
            RgbImage::from_pixel(800, 1000, image::Rgb([255; 3])),
        ] {
            let (result, angle) = deskew(page.clone());

            assert_eq!(angle, None);
            assert_eq!(result, page);
        }
    }
}
