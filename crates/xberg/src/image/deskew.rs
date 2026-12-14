//! Small-angle deskew for the OCR backends that read the raster directly.
//!
//! The Tesseract path deskews through Leptonica, which only some feature sets link, so this
//! one is pure Rust: a projection-profile estimate over the dark pixels, then a bilinear
//! rotation about the center.

use image::{GrayImage, RgbImage};

use crate::core::config::OcrConfig;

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
/// Too few dark pixels to carry a text baseline.
const MIN_INK_PIXELS: usize = 200;

/// `OcrConfig::backend_options` key that turns deskewing on for PaddleOCR and Sceptre.
const DESKEW_OPTION: &str = "deskew";

/// Whether this call asks for the raster to be leveled before recognition. Off by default:
/// the returned geometry is then in the leveled frame, and the measured accuracy gain is
/// mixed across pages.
pub(crate) fn requested(config: &OcrConfig) -> bool {
    config
        .backend_options
        .as_ref()
        .and_then(|options| options.get(DESKEW_OPTION))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// The rotation in degrees that levels the text rows, positive counter-clockwise on screen,
/// or `None` when the raster shows no skew worth correcting.
pub(crate) fn correction_angle(image: &RgbImage) -> Option<f32> {
    let ink = ink_pixels(image);
    if ink.len() < MIN_INK_PIXELS {
        return None;
    }
    let level = profile_sharpness(&ink, 0.0);
    let steps = (MAX_SKEW_DEGREES / COARSE_STEP_DEGREES) as i32;
    let coarse = sharpest(&ink, (-steps..=steps).map(|step| step as f32 * COARSE_STEP_DEGREES));
    let fine_steps = (COARSE_STEP_DEGREES / FINE_STEP_DEGREES).round() as i32;
    let angle = sharpest(
        &ink,
        (-fine_steps..=fine_steps).map(|step| coarse.0 + step as f32 * FINE_STEP_DEGREES),
    );

    let trusted =
        angle.0.abs() >= MIN_SKEW_DEGREES && angle.0.abs() < MAX_SKEW_DEGREES && angle.1 >= level * MIN_PROFILE_GAIN;
    trusted.then_some(angle.0)
}

/// [`deskew`] when `enabled`, otherwise `image` unchanged.
pub(crate) fn deskew_if(enabled: bool, image: RgbImage) -> RgbImage {
    if !enabled {
        return image;
    }
    let (image, degrees) = deskew(image);
    if let Some(degrees) = degrees {
        tracing::debug!(degrees, "Deskewed the OCR raster");
    }
    image
}

/// Level `image`, keeping its dimensions so that coordinates stay in the page frame. Returns
/// the input unchanged, and no angle, when it shows no skew.
pub(crate) fn deskew(image: RgbImage) -> (RgbImage, Option<f32>) {
    match correction_angle(&image) {
        Some(degrees) => (rotate(&image, degrees), Some(degrees)),
        None => (image, None),
    }
}

/// Coordinates of the pixels darker than one standard deviation below the mean gray.
fn ink_pixels(image: &RgbImage) -> Vec<(f32, f32)> {
    let gray: GrayImage = image::imageops::grayscale(image);
    let long_side = gray.width().max(gray.height());
    let gray = if long_side > SAMPLE_LONG_SIDE {
        let scale = f64::from(SAMPLE_LONG_SIDE) / f64::from(long_side);
        let width = ((f64::from(gray.width()) * scale) as u32).max(1);
        let height = ((f64::from(gray.height()) * scale) as u32).max(1);
        image::imageops::thumbnail(&gray, width, height)
    } else {
        gray
    };

    let count = f64::from(gray.width()) * f64::from(gray.height());
    if count == 0.0 {
        return Vec::new();
    }
    let mean = gray.pixels().map(|pixel| f64::from(pixel.0[0])).sum::<f64>() / count;
    let variance = gray
        .pixels()
        .map(|pixel| (f64::from(pixel.0[0]) - mean).powi(2))
        .sum::<f64>()
        / count;
    let threshold = mean - variance.sqrt();

    gray.enumerate_pixels()
        .filter(|(_, _, pixel)| f64::from(pixel.0[0]) < threshold)
        .map(|(x, y, _)| (x as f32, y as f32))
        .collect()
}

/// Sum of squared row counts after shearing the ink by `degrees`: highest when text rows
/// fall into as few rows as possible.
fn profile_sharpness(ink: &[(f32, f32)], degrees: f32) -> f64 {
    let slope = degrees.to_radians().tan();
    let offset = 2.0 * SAMPLE_LONG_SIDE as f32 * MAX_SKEW_DEGREES.to_radians().tan() + 1.0;
    let mut rows = vec![0u32; 2 * SAMPLE_LONG_SIDE as usize];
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
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (width, height) = image.dimensions();
    let center_x = (width as f32 - 1.0) / 2.0;
    let center_y = (height as f32 - 1.0) / 2.0;
    let sample = |x: i64, y: i64, channel: usize| {
        if x < 0 || y < 0 || x >= i64::from(width) || y >= i64::from(height) {
            255.0
        } else {
            f32::from(image.get_pixel(x as u32, y as u32).0[channel])
        }
    };

    RgbImage::from_fn(width, height, |x, y| {
        let dx = x as f32 - center_x;
        let dy = y as f32 - center_y;
        let source_x = cos * dx - sin * dy + center_x;
        let source_y = sin * dx + cos * dy + center_y;
        let (left, top) = (source_x.floor(), source_y.floor());
        let (fx, fy) = (source_x - left, source_y - top);
        let (left, top) = (left as i64, top as i64);
        image::Rgb(std::array::from_fn(|channel| {
            let upper = sample(left, top, channel) * (1.0 - fx) + sample(left + 1, top, channel) * fx;
            let lower = sample(left, top + 1, channel) * (1.0 - fx) + sample(left + 1, top + 1, channel) * fx;
            (upper * (1.0 - fy) + lower * fy).round() as u8
        }))
    })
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
    fn deskews_only_when_the_backend_option_is_true() {
        let config = |options: Option<serde_json::Value>| OcrConfig {
            backend_options: options,
            ..OcrConfig::default()
        };

        assert!(!requested(&config(None)));
        assert!(!requested(&config(Some(serde_json::json!({ "deskew": false })))));
        assert!(!requested(&config(Some(serde_json::json!({ "deskew": "true" })))));
        assert!(requested(&config(Some(serde_json::json!({ "deskew": true })))));
        assert_eq!(deskew_if(false, ruled_page(1.3)), ruled_page(1.3));
        assert_ne!(deskew_if(true, ruled_page(1.3)), ruled_page(1.3));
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
