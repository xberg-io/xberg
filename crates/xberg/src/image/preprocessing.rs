use crate::error::{Result, XbergError};
use crate::types::{ImageDpiConfig as ExtractionConfig, ImagePreprocessingMetadata};

use super::dpi::{bounded_dpi, calculate_smart_dpi};
use super::resize::resize_rgb;

const PDF_POINTS_PER_INCH: f64 = 72.0;
const MAX_NORMALIZE_MEMORY_MB: f64 = 2048.0;
/// Median glyph height, in pixels, that a raster of unknown resolution is resampled towards.
///
/// Assuming 72 DPI grew every such image by `target_dpi / 72` (4.2x at 300), which `eng` fast
/// misread on large text (`17` became `1/7`, #2127). A constant is no remedy: assuming 150
/// gained 23 of 2464 tokens on 176 synthetic images but lost 201 of 16018 on 48 dense pages
/// rendered at 100 and 150 DPI, whose 6-14px glyphs need the full upscale. Sizing the raster by
/// its glyphs keeps 72 on small text and reads the `17`: end to end it gained 27 of 2464 tokens
/// on the synthetic images (26 better, 4 worse; numeric tokens 692 to 698) and was neutral on
/// the pages (+3 of 16018; the per-page change is a few tokens either way, Tesseract's output
/// moves with a pixel of resize). 36 beat 24, 30 and 44 in aggregate. ~keep
const TARGET_GLYPH_HEIGHT_PX: f64 = 36.0;

/// Result of image normalization
#[cfg_attr(alef, alef(skip))]
pub struct NormalizeResult {
    /// Processed RGB image data (height * width * 3 bytes)
    pub rgb_data: Vec<u8>,
    /// Image dimensions (width, height)
    pub dimensions: (usize, usize),
    /// Preprocessing metadata
    pub metadata: ImagePreprocessingMetadata,
}

/// Normalize image DPI based on extraction configuration
///
/// # Arguments
/// * `rgb_data` - RGB image data as a flat `Vec<u8>` (height * width * 3 bytes, row-major)
/// * `width` - Image width in pixels
/// * `height` - Image height in pixels
/// * `config` - Extraction configuration containing DPI settings
/// * `current_dpi` - Optional current DPI of the image (defaults to 72 if None)
///
/// # Returns
/// * `NormalizeResult` containing processed image data and metadata
#[cfg(test)]
pub(crate) fn normalize_image_dpi(
    rgb_data: &[u8],
    width: usize,
    height: usize,
    config: &ExtractionConfig,
    current_dpi: Option<f64>,
) -> Result<NormalizeResult> {
    validate_rgb_data(rgb_data, width, height)?;
    normalize_image_dpi_owned(rgb_data.to_vec(), width, height, config, current_dpi).map_err(|(error, _)| error)
}

fn validate_rgb_data(rgb_data: &[u8], width: usize, height: usize) -> Result<()> {
    const MAX_IMAGE_DIMENSION: usize = 65_536;
    const RGB_CHANNEL_COUNT: usize = 3;

    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(XbergError::validation(format!(
            "Image dimensions {width}x{height} exceed maximum {MAX_IMAGE_DIMENSION}x{MAX_IMAGE_DIMENSION}"
        )));
    }

    let expected_size = width
        .checked_mul(height)
        .and_then(|pixel_count| pixel_count.checked_mul(RGB_CHANNEL_COUNT))
        .ok_or_else(|| {
            XbergError::validation(format!(
                "RGB data size calculation overflowed for {width}x{height} image"
            ))
        })?;
    if rgb_data.len() != expected_size {
        return Err(XbergError::validation(format!(
            "RGB data size {} does not match expected size {} for {}x{} image",
            rgb_data.len(),
            expected_size,
            width,
            height
        )));
    }

    Ok(())
}

pub(crate) fn normalize_image_dpi_owned(
    rgb_data: Vec<u8>,
    width: usize,
    height: usize,
    config: &ExtractionConfig,
    current_dpi: Option<f64>,
) -> std::result::Result<NormalizeResult, (XbergError, Vec<u8>)> {
    if let Err(error) = validate_rgb_data(&rgb_data, width, height) {
        return Err((error, rgb_data));
    }

    let current_dpi =
        current_dpi.unwrap_or_else(|| unknown_raster_dpi(&rgb_data, width, height, requested_dpi(config)));
    let plan = DpiPlan::new(width as u32, height as u32, config, current_dpi);
    if !plan.requires_resize(width as u32, height as u32, config) {
        return Ok(create_skip_result(rgb_data, width, height, config, &plan));
    }

    let (new_width, new_height, final_scale, dimension_clamped) =
        calculate_new_dimensions(width as u32, height as u32, plan.scale_factor, config);

    // The resize path records the clamped scale where the skip path records the unclamped one.
    let plan = DpiPlan {
        scale_factor: final_scale,
        ..plan
    };

    match perform_resize(
        &rgb_data,
        (width as u32, height as u32),
        (new_width, new_height),
        dimension_clamped,
        config,
        &plan,
    ) {
        Ok(result) => Ok(result),
        Err(error) => Err((error, rgb_data)),
    }
}

pub(crate) fn normalized_image_dimensions(
    width: u32,
    height: u32,
    config: &ExtractionConfig,
    current_dpi: Option<f64>,
) -> (u32, u32) {
    let current_dpi = current_dpi.unwrap_or(PDF_POINTS_PER_INCH);
    let plan = DpiPlan::new(width, height, config, current_dpi);
    if !plan.requires_resize(width, height, config) {
        return (width, height);
    }
    let (new_width, new_height, _, _) = calculate_new_dimensions(width, height, plan.scale_factor, config);
    (new_width, new_height)
}

#[cfg(feature = "ocr")]
pub(crate) fn normalization_requires_resize(
    width: u32,
    height: u32,
    config: &ExtractionConfig,
    current_dpi: f64,
) -> bool {
    DpiPlan::new(width, height, config, current_dpi).requires_resize(width, height, config)
}

/// The resolution to assume for a raster whose own is unknown, chosen so that its glyphs reach
/// [`TARGET_GLYPH_HEIGHT_PX`] at `target_dpi`.
///
/// Never more than the historical 72 DPI assumption would have scaled (so small text keeps its
/// full upscale) and never a shrink. Falls back to 72 when no glyph height can be measured.
#[cfg(feature = "ocr")]
pub(crate) fn bounded_unknown_raster_dpi(
    rgb_data: &[u8],
    width: usize,
    height: usize,
    target_dpi: i32,
    available_workspace: u64,
) -> Result<f64> {
    check_glyph_workspace(width, height, target_dpi, available_workspace)?;
    Ok(unknown_raster_dpi(rgb_data, width, height, target_dpi))
}

/// The two resolutions a placed picture can be read at, `(base, small)`: the one
/// [`bounded_unknown_raster_dpi`] gives (from the median letter), and the one that the smallest
/// text of the picture implies. A picture with one text size gives the same value twice.
#[cfg(feature = "ocr")]
pub(crate) fn bounded_picture_stamps_dpi(
    rgb_data: &[u8],
    width: usize,
    height: usize,
    target_dpi: i32,
    available_workspace: u64,
) -> Result<(f64, f64)> {
    check_glyph_workspace(width, height, target_dpi, available_workspace)?;
    let max_scale = f64::from(target_dpi) / PDF_POINTS_PER_INCH;
    if max_scale <= 1.0 {
        return Ok((PDF_POINTS_PER_INCH, PDF_POINTS_PER_INCH));
    }
    Ok(super::text_height::text_heights(rgb_data, width, height).map_or(
        (PDF_POINTS_PER_INCH, PDF_POINTS_PER_INCH),
        |(base, small)| {
            (
                dpi_for_glyph_height(base, target_dpi, max_scale),
                dpi_for_glyph_height(small, target_dpi, max_scale),
            )
        },
    ))
}

/// Refuse a raster whose glyph estimate needs more workspace than the caller allows.
#[cfg(feature = "ocr")]
fn check_glyph_workspace(width: usize, height: usize, target_dpi: i32, available_workspace: u64) -> Result<()> {
    if f64::from(target_dpi) > PDF_POINTS_PER_INCH {
        let peak = super::text_height::glyph_workspace_bound(width, height)
            .ok_or_else(|| XbergError::validation("OCR image DPI estimation workspace calculation overflowed"))?;
        if peak > available_workspace {
            return Err(XbergError::validation(
                "OCR image DPI estimation workspace exceeds security_limits.max_content_size. \
                 Raise security_limits.max_content_size",
            ));
        }
    }
    Ok(())
}

/// The resolution at which glyphs of `glyph_height` pixels reach [`TARGET_GLYPH_HEIGHT_PX`] at `target_dpi`.
fn dpi_for_glyph_height(glyph_height: f64, target_dpi: i32, max_scale: f64) -> f64 {
    f64::from(target_dpi) / (TARGET_GLYPH_HEIGHT_PX / glyph_height).clamp(1.0, max_scale)
}

fn unknown_raster_dpi(rgb_data: &[u8], width: usize, height: usize, target_dpi: i32) -> f64 {
    inferred_raster_dpi(rgb_data, width, height, target_dpi).unwrap_or(PDF_POINTS_PER_INCH)
}

pub(crate) fn inferred_raster_dpi(rgb_data: &[u8], width: usize, height: usize, target_dpi: i32) -> Option<f64> {
    let max_scale = f64::from(target_dpi) / PDF_POINTS_PER_INCH;
    if max_scale <= 1.0 {
        return None;
    }
    let glyph_height = super::text_height::median_glyph_height(rgb_data, width, height)?;
    Some(dpi_for_glyph_height(glyph_height, target_dpi, max_scale))
}

/// The DPI decision both outcomes of `normalize_image_dpi_owned` record in their metadata.
struct DpiPlan {
    original_dpi: (f64, f64),
    target_dpi: i32,
    scale_factor: f64,
    auto_adjusted: bool,
    calculated_dpi: Option<i32>,
}

impl DpiPlan {
    fn new(width: u32, height: u32, config: &ExtractionConfig, current_dpi: f64) -> Self {
        let (mut target_dpi, auto_adjusted, calculated_dpi) =
            calculate_target_dpi(width, height, current_dpi, config, MAX_NORMALIZE_MEMORY_MB);
        let mut scale_factor = f64::from(target_dpi) / current_dpi;
        // `skip_upscale` keeps a low-density raster at its own resolution: report its real
        // source DPI instead of `target_dpi`, so Tesseract is told the density it actually reads.
        if config.skip_upscale && scale_factor > 1.0 {
            target_dpi = current_dpi.round().max(1.0) as i32;
            scale_factor = 1.0;
        }
        Self {
            original_dpi: (current_dpi, current_dpi),
            target_dpi,
            scale_factor,
            auto_adjusted,
            calculated_dpi,
        }
    }

    fn requires_resize(&self, width: u32, height: u32, config: &ExtractionConfig) -> bool {
        needs_resize(width, height, self.scale_factor, config)
    }
}

/// The configured `target_dpi`, held within `min_dpi` and `max_dpi`.
fn requested_dpi(config: &ExtractionConfig) -> i32 {
    bounded_dpi(config.target_dpi, config.min_dpi, config.max_dpi)
}

/// Calculate target DPI based on configuration
fn calculate_target_dpi(
    width: u32,
    height: u32,
    current_dpi: f64,
    config: &ExtractionConfig,
    max_memory_mb: f64,
) -> (i32, bool, Option<i32>) {
    let requested = requested_dpi(config);
    if config.auto_adjust_dpi {
        let approx_width_points = f64::from(width) * PDF_POINTS_PER_INCH / current_dpi;
        let approx_height_points = f64::from(height) * PDF_POINTS_PER_INCH / current_dpi;

        let optimal_dpi = calculate_smart_dpi(
            approx_width_points,
            approx_height_points,
            requested,
            config.max_image_dimension,
            max_memory_mb,
        )
        // `calculate_smart_dpi` has a floor of 72, which can exceed a lower `max_dpi`.
        .min(config.max_dpi);

        (optimal_dpi, optimal_dpi != config.target_dpi, Some(optimal_dpi))
    } else {
        (requested, false, None)
    }
}

/// Check if resize is needed
fn needs_resize(width: u32, height: u32, scale_factor: f64, config: &ExtractionConfig) -> bool {
    let max_dimension = width.max(height);
    let exceeds_max = i32::try_from(max_dimension).map_or(true, |dim| dim > config.max_image_dimension);

    (scale_factor - 1.0).abs() >= 0.05 || exceeds_max
}

/// Calculate new dimensions after scaling
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn calculate_new_dimensions(
    original_width: u32,
    original_height: u32,
    scale_factor: f64,
    config: &ExtractionConfig,
) -> (u32, u32, f64, bool) {
    let mut new_width = (f64::from(original_width) * scale_factor).round() as u32;
    let mut new_height = (f64::from(original_height) * scale_factor).round() as u32;
    let mut final_scale = scale_factor;
    let mut dimension_clamped = false;

    let max_new_dimension = new_width.max(new_height);
    if let Ok(max_dim_i32) = i32::try_from(max_new_dimension)
        && max_dim_i32 > config.max_image_dimension
    {
        let dimension_scale = f64::from(config.max_image_dimension) / f64::from(max_new_dimension);
        new_width = (f64::from(new_width) * dimension_scale).round() as u32;
        new_height = (f64::from(new_height) * dimension_scale).round() as u32;
        final_scale *= dimension_scale;
        dimension_clamped = true;
    }

    (new_width, new_height, final_scale, dimension_clamped)
}

/// Create result when resize is skipped
fn create_skip_result(
    rgb_data: Vec<u8>,
    width: usize,
    height: usize,
    config: &ExtractionConfig,
    plan: &DpiPlan,
) -> NormalizeResult {
    NormalizeResult {
        rgb_data,
        dimensions: (width, height),
        metadata: ImagePreprocessingMetadata {
            original_dimensions: (width, height).into(),
            original_dpi: plan.original_dpi.into(),
            target_dpi: config.target_dpi,
            scale_factor: plan.scale_factor,
            auto_adjusted: plan.auto_adjusted,
            final_dpi: plan.target_dpi,
            new_dimensions: None,
            resample_method: "NONE".to_string(),
            dimension_clamped: false,
            calculated_dpi: plan.calculated_dpi,
            skipped_resize: true,
            resize_error: None,
        },
    }
}

/// Perform the actual resize operation
fn perform_resize(
    rgb_data: &[u8],
    original: (u32, u32),
    new: (u32, u32),
    dimension_clamped: bool,
    config: &ExtractionConfig,
    plan: &DpiPlan,
) -> Result<NormalizeResult> {
    let (original_width, original_height) = original;
    let (new_width, new_height) = new;
    let final_scale = plan.scale_factor;
    let result_rgb_data = resize_rgb(
        rgb_data,
        original_width,
        original_height,
        new_width,
        new_height,
        final_scale,
    )?;

    let metadata = ImagePreprocessingMetadata {
        original_dimensions: (original_width as usize, original_height as usize).into(),
        original_dpi: plan.original_dpi.into(),
        target_dpi: config.target_dpi,
        scale_factor: final_scale,
        auto_adjusted: plan.auto_adjusted,
        final_dpi: plan.target_dpi,
        new_dimensions: Some((new_width as usize, new_height as usize).into()),
        resample_method: if final_scale < 1.0 { "LANCZOS3" } else { "CATMULLROM" }.to_string(),
        dimension_clamped,
        calculated_dpi: plan.calculated_dpi,
        skipped_resize: false,
        resize_error: None,
    };

    Ok(NormalizeResult {
        rgb_data: result_rgb_data,
        dimensions: (new_width as usize, new_height as usize),
        metadata,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_rgb_data(width: usize, height: usize) -> Vec<u8> {
        let mut data = Vec::with_capacity(width * height * 3);
        for _ in 0..width * height {
            data.push(255);
            data.push(0);
            data.push(0);
        }
        data
    }

    #[test]
    fn test_image_dpi_config_from_image_extraction_config() {
        let extraction_config = crate::core::config::ImageExtractionConfig {
            target_dpi: Some(150),
            max_image_dimension: Some(100),
            auto_adjust_dpi: Some(false),
            min_dpi: Some(96),
            max_dpi: Some(400),
            ..Default::default()
        };

        let dpi_config = ExtractionConfig::from(&extraction_config);

        assert_eq!(dpi_config.target_dpi, 150);
        assert_eq!(dpi_config.max_image_dimension, 100);
        assert!(!dpi_config.auto_adjust_dpi);
        assert_eq!(dpi_config.min_dpi, 96);
        assert_eq!(dpi_config.max_dpi, 400);
    }

    #[test]
    fn test_normalize_image_dpi_skip_resize() {
        let config = ExtractionConfig {
            target_dpi: 72,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(100, 100);
        let result = normalize_image_dpi(&rgb_data, 100, 100, &config, Some(72.0));

        assert!(result.is_ok());
        let normalized = result.unwrap();
        assert_eq!(normalized.dimensions, (100, 100));
        assert!(normalized.metadata.skipped_resize);
    }

    #[test]
    fn test_normalize_image_dpi_owned_reuses_skip_buffer() {
        let config = ExtractionConfig {
            target_dpi: 72,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(100, 100);
        let original_ptr = rgb_data.as_ptr();
        let original_capacity = rgb_data.capacity();
        let normalized = normalize_image_dpi_owned(rgb_data, 100, 100, &config, Some(72.0)).unwrap();

        assert_eq!(normalized.rgb_data.as_ptr(), original_ptr);
        assert_eq!(normalized.rgb_data.capacity(), original_capacity);
        assert!(normalized.metadata.skipped_resize);
    }

    /// A white raster with `count` black blocks standing in for letters of `glyph_height` pixels.
    fn raster_of_glyphs(width: usize, height: usize, glyph_height: usize, count: usize) -> Vec<u8> {
        let mut rgb = vec![255u8; width * height * 3];
        for glyph in 0..count {
            let left = 10 + glyph * 20;
            for y in 10..10 + glyph_height {
                for x in left..left + 12 {
                    let index = (y * width + x) * 3;
                    rgb[index..index + 3].fill(0);
                }
            }
        }
        rgb
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn bounded_unknown_dpi_keeps_the_same_glyph_result_at_the_workspace_boundary() {
        let rgb = raster_of_glyphs(400, 200, 26, 15);
        let peak = super::super::text_height::glyph_workspace_bound(400, 200).unwrap();
        let expected = unknown_raster_dpi(&rgb, 400, 200, 300);
        assert_eq!(bounded_unknown_raster_dpi(&rgb, 400, 200, 300, peak).unwrap(), expected);
        let error = bounded_unknown_raster_dpi(&rgb, 400, 200, 300, peak - 1).unwrap_err();
        assert!(error.to_string().contains("DPI estimation workspace"));
        assert_eq!(bounded_unknown_raster_dpi(&rgb, 400, 200, 72, 0).unwrap(), 72.0);
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn picture_stamps_give_the_unknown_raster_resolution_twice_for_one_text_size() {
        let rgb = raster_of_glyphs(400, 200, 26, 15);
        let peak = super::super::text_height::glyph_workspace_bound(400, 200).unwrap();
        let single = unknown_raster_dpi(&rgb, 400, 200, 300);
        assert_eq!(
            bounded_picture_stamps_dpi(&rgb, 400, 200, 300, peak).unwrap(),
            (single, single)
        );
        let error = bounded_picture_stamps_dpi(&rgb, 400, 200, 300, peak - 1).unwrap_err();
        assert!(error.to_string().contains("DPI estimation workspace"));
        for target_dpi in [50, 72] {
            assert_eq!(
                bounded_picture_stamps_dpi(&rgb, 400, 200, target_dpi, 0).unwrap(),
                (72.0, 72.0)
            );
        }
    }

    fn normalize_unknown(glyph_height: usize, config: &ExtractionConfig) -> NormalizeResult {
        let rgb = raster_of_glyphs(400, 200, glyph_height, 15);
        normalize_image_dpi_owned(rgb, 400, 200, config, None).unwrap_or_else(|(error, _)| panic!("{error}"))
    }

    /// #2127: 26px text on an untagged raster was grown 4.2x by the 72 DPI assumption.
    #[test]
    fn should_size_a_raster_of_unknown_resolution_by_its_glyphs() {
        let normalized = normalize_unknown(26, &ExtractionConfig::default());

        let expected_scale = TARGET_GLYPH_HEIGHT_PX / 26.0;
        assert!((normalized.metadata.scale_factor - expected_scale).abs() < 1e-9);
        assert_eq!(normalized.dimensions, (554, 277));
        assert!((normalized.metadata.original_dpi.horizontal - 300.0 / expected_scale).abs() < 1e-9);
    }

    #[test]
    fn should_keep_the_full_upscale_for_small_text_of_unknown_resolution() {
        let normalized = normalize_unknown(7, &ExtractionConfig::default());

        assert!((normalized.metadata.scale_factor - 300.0 / 72.0).abs() < 1e-9);
        assert!((normalized.metadata.original_dpi.horizontal - 72.0).abs() < 1e-9);
    }

    #[test]
    fn should_not_resample_text_of_unknown_resolution_that_is_already_large() {
        let normalized = normalize_unknown(40, &ExtractionConfig::default());

        assert!(normalized.metadata.skipped_resize);
        assert_eq!(normalized.dimensions, (400, 200));
    }

    #[test]
    fn should_assume_72_dpi_for_a_raster_of_unknown_resolution_without_text() {
        let blank = vec![255u8; 400 * 200 * 3];
        let normalized = normalize_image_dpi_owned(blank, 400, 200, &ExtractionConfig::default(), None)
            .unwrap_or_else(|(error, _)| panic!("{error}"));

        assert!((normalized.metadata.original_dpi.horizontal - 72.0).abs() < 1e-9);
        assert!((normalized.metadata.scale_factor - 300.0 / 72.0).abs() < 1e-9);
    }

    #[test]
    fn should_not_measure_glyphs_when_the_resolution_is_known() {
        let rgb = raster_of_glyphs(400, 200, 26, 15);
        let normalized = normalize_image_dpi_owned(rgb, 400, 200, &ExtractionConfig::default(), Some(300.0))
            .unwrap_or_else(|(error, _)| panic!("{error}"));

        assert!(normalized.metadata.skipped_resize);
    }

    #[test]
    fn should_keep_72_dpi_for_unknown_resolution_when_the_target_is_not_above_it() {
        let config = ExtractionConfig {
            target_dpi: 50,
            ..ExtractionConfig::default()
        };
        let normalized = normalize_unknown(26, &config);

        assert!((normalized.metadata.original_dpi.horizontal - 72.0).abs() < 1e-9);
    }

    #[test]
    fn should_hold_the_target_dpi_within_the_configured_bounds() {
        for auto_adjust_dpi in [false, true] {
            for (target_dpi, expected_dpi, expected_side) in [(10_000, 600, 833), (50, 96, 133)] {
                let config = ExtractionConfig {
                    target_dpi,
                    auto_adjust_dpi,
                    min_dpi: 96,
                    ..ExtractionConfig::default()
                };

                let normalized =
                    normalize_image_dpi(&create_test_rgb_data(100, 100), 100, 100, &config, Some(72.0)).unwrap();

                assert_eq!(normalized.metadata.target_dpi, target_dpi);
                assert_eq!(normalized.metadata.final_dpi, expected_dpi);
                assert_eq!(normalized.dimensions, (expected_side, expected_side));
            }
        }
    }

    #[test]
    fn test_normalize_image_dpi_owned_preserves_invalid_buffer() {
        let config = ExtractionConfig::default();
        let rgb_data = vec![7; 11];
        let original_ptr = rgb_data.as_ptr();
        let original_capacity = rgb_data.capacity();

        let returned_data = match normalize_image_dpi_owned(rgb_data, 2, 2, &config, Some(300.0)) {
            Ok(_) => panic!("invalid RGB buffer unexpectedly passed validation"),
            Err((_, returned_data)) => returned_data,
        };

        assert_eq!(returned_data, vec![7; 11]);
        assert_eq!(returned_data.as_ptr(), original_ptr);
        assert_eq!(returned_data.capacity(), original_capacity);
    }

    #[test]
    fn test_normalize_image_dpi_owned_rejects_maximum_size_without_panicking() {
        let config = ExtractionConfig::default();

        let result = normalize_image_dpi_owned(Vec::new(), 65_536, 65_536, &config, Some(300.0));

        assert!(result.is_err());
    }

    #[test]
    fn test_normalize_image_dpi_upscale() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(100, 100);
        let result = normalize_image_dpi(&rgb_data, 100, 100, &config, Some(72.0));

        assert!(result.is_ok());
        let normalized = result.unwrap();
        assert!(!normalized.metadata.skipped_resize);
        assert!(normalized.dimensions.0 > 100);
        assert!(normalized.dimensions.1 > 100);
    }

    /// #3791: `skip_upscale` leaves a low-density raster at its own resolution and reports its
    /// real source DPI instead of upscaling it toward `target_dpi`.
    #[test]
    fn test_normalize_image_dpi_skip_upscale_keeps_source_resolution() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: true,
        };

        let rgb_data = create_test_rgb_data(100, 100);
        let normalized = normalize_image_dpi(&rgb_data, 100, 100, &config, Some(96.0)).unwrap();

        assert_eq!(normalized.dimensions, (100, 100));
        assert!(normalized.metadata.skipped_resize);
        assert_eq!(
            normalized.metadata.original_dpi,
            crate::types::ImageDpi::from((96.0, 96.0))
        );
        assert_eq!(normalized.metadata.target_dpi, 300);
        assert_eq!(normalized.metadata.final_dpi, 96);
        assert!((normalized.metadata.scale_factor - 1.0).abs() < 1e-9);

        // Negative control: the default policy still upscales the same 96 DPI raster.
        let default_config = ExtractionConfig {
            skip_upscale: false,
            ..config
        };
        let upscaled = normalize_image_dpi(&rgb_data, 100, 100, &default_config, Some(96.0)).unwrap();
        assert!(!upscaled.metadata.skipped_resize);
        assert_eq!(upscaled.metadata.final_dpi, 300);
        assert!(upscaled.dimensions.0 > 100);
    }

    /// `skip_upscale` only declines upscaling; a raster above `target_dpi` is still downscaled.
    #[test]
    fn test_normalize_image_dpi_skip_upscale_still_downscales() {
        let config = ExtractionConfig {
            target_dpi: 150,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: true,
        };

        let rgb_data = create_test_rgb_data(1000, 500);
        let normalized = normalize_image_dpi(&rgb_data, 1000, 500, &config, Some(300.0)).unwrap();

        assert!(!normalized.metadata.skipped_resize);
        assert_eq!(normalized.dimensions, (500, 250));
        assert_eq!(normalized.metadata.final_dpi, 150);
    }

    #[test]
    fn test_normalize_image_dpi_downscale() {
        let config = ExtractionConfig {
            target_dpi: 72,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(1000, 1000);
        let result = normalize_image_dpi(&rgb_data, 1000, 1000, &config, Some(300.0));

        assert!(result.is_ok());
        let normalized = result.unwrap();
        assert!(!normalized.metadata.skipped_resize);
        assert!(normalized.dimensions.0 < 1000);
        assert!(normalized.dimensions.1 < 1000);
    }

    #[test]
    fn test_normalize_image_dpi_dimension_clamp() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 500,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(1000, 1000);
        let result = normalize_image_dpi(&rgb_data, 1000, 1000, &config, Some(300.0));

        assert!(result.is_ok());
        let normalized = result.unwrap();
        assert!(normalized.metadata.dimension_clamped);
        assert!(normalized.dimensions.0 <= 500);
        assert!(normalized.dimensions.1 <= 500);
    }

    #[test]
    fn test_normalize_image_dpi_auto_adjust() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 4096,
            auto_adjust_dpi: true,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let rgb_data = create_test_rgb_data(100, 100);
        let result = normalize_image_dpi(&rgb_data, 100, 100, &config, Some(72.0));

        assert!(result.is_ok());
        let normalized = result.unwrap();
        assert!(normalized.metadata.calculated_dpi.is_some());
    }

    #[test]
    fn test_normalize_image_dpi_invalid_dimensions() {
        let config = ExtractionConfig::default();
        let rgb_data = create_test_rgb_data(100, 100);

        let result = normalize_image_dpi(&rgb_data, 100000, 100000, &config, None);
        assert!(result.is_err());
    }

    #[test]
    fn test_normalize_image_dpi_invalid_data_size() {
        let config = ExtractionConfig::default();
        let rgb_data = vec![0u8; 100];

        let result = normalize_image_dpi(&rgb_data, 100, 100, &config, None);
        assert!(result.is_err());
    }

    #[test]
    fn test_needs_resize_threshold() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 4096,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        assert!(!needs_resize(100, 100, 1.02, &config));

        assert!(needs_resize(100, 100, 1.10, &config));
    }

    #[test]
    fn test_calculate_new_dimensions_no_clamp() {
        let config = ExtractionConfig::default();

        let (new_w, new_h, scale, clamped) = calculate_new_dimensions(100, 100, 2.0, &config);

        assert_eq!(new_w, 200);
        assert_eq!(new_h, 200);
        assert!((scale - 2.0).abs() < 0.01);
        assert!(!clamped);
    }

    #[test]
    fn test_calculate_new_dimensions_with_clamp() {
        let config = ExtractionConfig {
            target_dpi: 300,
            max_image_dimension: 100,
            auto_adjust_dpi: false,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        };

        let (new_w, new_h, _scale, clamped) = calculate_new_dimensions(100, 100, 2.0, &config);

        assert!(new_w <= 100);
        assert!(new_h <= 100);
        assert!(clamped);
    }
}
