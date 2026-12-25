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

/// Whether this call asks for the raster to be leveled before recognition.
///
/// `backend_options.deskew` is the backend-specific switch and wins whenever it is present,
/// including an explicit `false`. Otherwise `tesseract_config.preprocessing.deskew`, the
/// preprocessing option every OCR backend shares through `OcrConfig`, applies to PaddleOCR and
/// Sceptre too. Off by default: the returned geometry is then in the leveled frame, and the
/// measured accuracy gain is mixed across pages.
pub(crate) fn requested(config: &OcrConfig) -> bool {
    stage_requested(config.backend_options.as_ref(), config.tesseract_config.as_ref())
}

fn stage_requested(
    backend_options: Option<&serde_json::Value>,
    tesseract_config: Option<&crate::types::TesseractConfig>,
) -> bool {
    explicit_deskew_option(backend_options)
        .or_else(|| preprocessing_requests_deskew(tesseract_config))
        .unwrap_or(false)
}

fn preprocessing_requests_deskew(tesseract_config: Option<&crate::types::TesseractConfig>) -> Option<bool> {
    tesseract_config
        .and_then(|config| config.preprocessing.as_ref())
        .map(|preprocessing| preprocessing.deskew)
}

/// The explicit boolean value of `backend_options.deskew`; a non-boolean value is ignored with a
/// warning, so the caller can fall back to the preprocessing setting.
fn explicit_deskew_option(options: Option<&serde_json::Value>) -> Option<bool> {
    match options.and_then(|options| options.get(DESKEW_OPTION)) {
        None => None,
        Some(serde_json::Value::Bool(enabled)) => Some(*enabled),
        Some(other) => {
            tracing::warn!(value = %other, "Ignoring OCR backend option `deskew`: it must be a boolean");
            None
        }
    }
}

/// Backend names that read the raster through [`deskew_if`], including the aliases the
/// registry accepts.
#[cfg(feature = "pdf")]
fn reads_deskewed_raster(backend: &str) -> bool {
    matches!(backend, "paddle-ocr" | "paddleocr" | "sceptre")
}

/// The pipeline the extraction route actually runs: the synthesized one when PDF OCR routing
/// builds it, else only an explicit pipeline when the PDF feature is absent.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
fn route_pipeline(config: &OcrConfig) -> Option<crate::core::config::OcrPipelineConfig> {
    config.effective_pipeline()
}

#[cfg(all(feature = "pdf", not(any(feature = "ocr", feature = "ocr-pipeline"))))]
fn route_pipeline(config: &OcrConfig) -> Option<crate::core::config::OcrPipelineConfig> {
    config.pipeline.clone()
}

/// Refuses a PDF extraction that asks PaddleOCR or Sceptre to deskew. The PDF route maps
/// boxes back to the page frame, margins and points, and knows only the quarter-turn it
/// applied, not the leveling angle, so the boxes would land off the text.
#[cfg(feature = "pdf")]
pub(crate) fn reject_for_pdf(config: &OcrConfig) -> crate::Result<()> {
    let requests_deskew = if config.pipeline.is_some() {
        route_pipeline(config).is_some_and(|pipeline| {
            pipeline.stages.iter().any(|stage| {
                reads_deskewed_raster(&stage.backend)
                    && stage_requested(
                        stage.backend_options.as_ref(),
                        stage.tesseract_config.as_ref().or(config.tesseract_config.as_ref()),
                    )
            })
        })
    } else {
        reads_deskewed_raster(&config.backend) && requested(config)
    };
    if requests_deskew {
        return Err(crate::XbergError::validation(
            "ocr.backend_options.deskew is not supported for PDF input: the boxes would stay in the leveled \
             page frame. Use it on image input, or remove the option for PDFs"
                .to_string(),
        ));
    }
    Ok(())
}

/// The rotation in degrees that levels the text rows, positive counter-clockwise on screen,
/// or `None` when the raster shows no skew worth correcting.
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
    fn honors_preprocessing_deskew_unless_a_backend_option_overrides_it() {
        let preprocessing = |deskew| {
            Some(crate::types::ImagePreprocessingConfig {
                deskew,
                ..crate::types::ImagePreprocessingConfig::default()
            })
        };
        let config = |options: Option<serde_json::Value>,
                      preprocessing: Option<crate::types::ImagePreprocessingConfig>| OcrConfig {
            backend_options: options,
            tesseract_config: preprocessing.map(|preprocessing| crate::types::TesseractConfig {
                preprocessing: Some(preprocessing),
                ..crate::types::TesseractConfig::default()
            }),
            ..OcrConfig::default()
        };

        assert!(!requested(&config(None, None)));
        assert!(requested(&config(None, preprocessing(true))));
        assert!(!requested(&config(None, preprocessing(false))));
        assert!(!requested(&config(
            Some(serde_json::json!({ "deskew": false })),
            preprocessing(true)
        )));
        assert!(requested(&config(
            Some(serde_json::json!({ "deskew": true })),
            preprocessing(false)
        )));
        assert!(requested(&config(
            Some(serde_json::json!({ "deskew": true })),
            preprocessing(true)
        )));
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
    fn warns_and_stays_off_for_a_non_boolean_option() {
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(log.reopen().unwrap())
            .with_ansi(false)
            .finish();
        let asked = tracing::subscriber::with_default(subscriber, || {
            ["yes", "true"]
                .map(|value| explicit_deskew_option(Some(&serde_json::json!({ "deskew": value }))) == Some(true))
                .into_iter()
                .chain([explicit_deskew_option(Some(&serde_json::json!({ "deskew": 1 }))) == Some(true)])
                .any(|asked| asked)
        });

        assert!(!asked);
        let log = std::fs::read_to_string(log.path()).unwrap();
        assert_eq!(log.matches("must be a boolean").count(), 3, "{log}");
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_deskew_for_the_backends_that_would_honor_it() {
        let config = |backend: &str, deskew: bool| OcrConfig {
            backend: backend.to_string(),
            backend_options: Some(serde_json::json!({ "deskew": deskew })),
            ..OcrConfig::default()
        };
        let staged: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "tesseract" },
                { "backend": "sceptre", "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(&config("paddle-ocr", true)).is_err());
        assert!(reject_for_pdf(&config("sceptre", true)).is_err());
        assert!(reject_for_pdf(&config("paddle-ocr", false)).is_ok());
        assert!(reject_for_pdf(&config("tesseract", true)).is_ok());
        assert!(reject_for_pdf(&staged).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_deskew_for_the_paddleocr_alias() {
        let config = OcrConfig {
            backend: "paddleocr".to_string(),
            backend_options: Some(serde_json::json!({ "deskew": true })),
            ..OcrConfig::default()
        };

        assert!(reject_for_pdf(&config).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_preprocessing_deskew_for_paddle_and_sceptre_but_not_tesseract() {
        let config = |backend: &str, deskew: bool| OcrConfig {
            backend: backend.to_string(),
            tesseract_config: Some(crate::types::TesseractConfig {
                preprocessing: Some(crate::types::ImagePreprocessingConfig {
                    deskew,
                    ..crate::types::ImagePreprocessingConfig::default()
                }),
                ..crate::types::TesseractConfig::default()
            }),
            ..OcrConfig::default()
        };

        assert!(reject_for_pdf(&config("paddle-ocr", true)).is_err());
        assert!(reject_for_pdf(&config("sceptre", true)).is_err());
        assert!(reject_for_pdf(&config("paddle-ocr", false)).is_ok());
        assert!(reject_for_pdf(&config("tesseract", true)).is_ok());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_refuses_a_paddle_ocr_stage_under_a_tesseract_top_level_backend() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "paddle-ocr", "priority": 100, "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(&config).is_err());
    }

    #[cfg(feature = "pdf")]
    #[test]
    fn pdf_input_ignores_deskew_on_a_stage_that_does_not_read_the_raster() {
        let config: OcrConfig = serde_json::from_value(serde_json::json!({
            "backend": "tesseract",
            "pipeline": { "stages": [
                { "backend": "tesseract", "priority": 100, "backend_options": { "deskew": true } }
            ]}
        }))
        .unwrap();

        assert!(reject_for_pdf(&config).is_ok());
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
