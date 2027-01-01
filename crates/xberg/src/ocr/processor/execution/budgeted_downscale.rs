use super::{
    PreparedOcrImage, RAW_IMAGE_SOURCE_DPI, SecurityLimits, dpi_workspace, native_image_budget, ocr_dpi_config,
};
use crate::core::config::ImageExtractionConfig;
use crate::image::dpi::bounded_dpi;
use crate::image::preprocessing::inferred_raster_dpi;
use crate::image::text_height::glyph_workspace_bound;
use crate::types::{ImagePreprocessingConfig, ImagePreprocessingMetadata};

#[derive(Clone, Copy)]
pub(super) enum SourceDpi {
    Unknown,
    Known(f64),
}

impl SourceDpi {
    fn requires_estimation(self, target_dpi: i32) -> bool {
        matches!(self, Self::Unknown) && target_dpi > RAW_IMAGE_SOURCE_DPI
    }
}

#[cfg(test)]
pub(super) fn recover(
    image: image::RgbImage,
    encoded: &[u8],
    limits: &SecurityLimits,
    policy: Option<&ImagePreprocessingConfig>,
    images: Option<&ImageExtractionConfig>,
    source_dpi: SourceDpi,
) -> crate::Result<Option<PreparedOcrImage>> {
    let recoverable = matches!(
        image::guess_format(encoded),
        Ok(image::ImageFormat::Png | image::ImageFormat::Tiff | image::ImageFormat::Jpeg)
    );
    recover_retained(image, (encoded.len(), recoverable), limits, policy, images, source_dpi)
}

/// [`recover`] for a source described by what it retains: `(retained_len, recoverable)`. A raw RGB
/// source is always recoverable and retains its own pixel buffer.
pub(super) fn recover_retained(
    image: image::RgbImage,
    (encoded_len, recoverable): (usize, bool),
    limits: &SecurityLimits,
    policy: Option<&ImagePreprocessingConfig>,
    images: Option<&ImageExtractionConfig>,
    source_dpi: SourceDpi,
) -> crate::Result<Option<PreparedOcrImage>> {
    if matches!(source_dpi, SourceDpi::Known(dpi) if !dpi.is_finite() || dpi <= 0.0) {
        return Ok(None);
    }
    if !recoverable {
        return Ok(None);
    }
    let dpi = policy.map_or_else(
        || images.map(Into::into).unwrap_or_default(),
        |policy| ocr_dpi_config(policy, images),
    );
    if !dpi.auto_adjust_dpi {
        return Ok(None);
    }

    let target_dpi = match source_dpi {
        SourceDpi::Known(source) if policy.is_none() => source.round() as i32,
        _ => bounded_dpi(dpi.target_dpi, dpi.min_dpi, dpi.max_dpi),
    };

    let source = image.dimensions();
    let limit = limits.max_content_size as u64;
    let budget = DownscaleBudget {
        source,
        source_extra: image.as_raw().capacity().saturating_sub(image.as_raw().len()) as u64,
        encoded: encoded_len,
        limit,
        policy,
        estimate_dpi: source_dpi.requires_estimation(target_dpi),
    };
    let Some(destination) = budget.finest_frame(dpi.max_image_dimension)? else {
        return Ok(None);
    };

    let scale = f64::from(destination.0.max(destination.1)) / f64::from(source.0.max(source.1));
    let data =
        crate::image::resize::resize_rgb(image.as_raw(), source.0, source.1, destination.0, destination.1, scale)?;
    drop(image);
    let extra = data.capacity().saturating_sub(data.len()) as u64;
    if !budget.admits_after_resize(destination, data.capacity() as u64, extra)? {
        return Ok(None);
    }
    let resolution = reduced_resolution(source_dpi, &data, source, destination, target_dpi);
    let dimension_clamped = budget.dimension_clamps(destination, dpi.max_image_dimension)?;
    Ok(Some(prepared(
        data,
        source,
        destination,
        policy,
        resolution,
        dimension_clamped,
    )))
}

struct DownscaleBudget<'a> {
    source: (u32, u32),
    source_extra: u64,
    encoded: usize,
    limit: u64,
    policy: Option<&'a ImagePreprocessingConfig>,
    estimate_dpi: bool,
}

impl DownscaleBudget<'_> {
    fn finest_frame(&self, max_dimension: i32) -> crate::Result<Option<(u32, u32)>> {
        let long = self.source.0.max(self.source.1);
        let short = self.source.0.min(self.source.1);
        if short < 2 || max_dimension <= 0 {
            return Ok(None);
        }

        let mut low = long.div_ceil(short);
        let mut high = (long - 1).min(max_dimension as u32);
        let mut best = None;
        while low <= high {
            let target = low + (high - low) / 2;
            let frame = self.proportional_frame(target);
            if self.admits(frame)? {
                best = Some(frame);
                low = target + 1;
            } else {
                high = target - 1;
            }
        }
        Ok(best)
    }

    fn proportional_frame(&self, long_side: u32) -> (u32, u32) {
        let (width, height) = self.source;
        let short = (u64::from(width.min(height)) * u64::from(long_side) / u64::from(width.max(height))) as u32;
        if width >= height {
            (long_side, short)
        } else {
            (short, long_side)
        }
    }

    fn dimension_clamps(&self, frame: (u32, u32), max_dimension: i32) -> crate::Result<bool> {
        let longest = frame.0.max(frame.1);
        let next = longest + 1;
        if longest != max_dimension as u32 || next >= self.source.0.max(self.source.1) {
            return Ok(false);
        }
        self.admits(self.proportional_frame(next))
    }

    fn admits(&self, (width, height): (u32, u32)) -> crate::Result<bool> {
        let resize = dpi_workspace::downscale_peak(self.source.0, self.source.1, width, height, self.encoded)
            .and_then(|peak| peak.checked_add(self.source_extra));
        if resize.is_none_or(|peak| peak > self.limit) {
            return Ok(false);
        }
        let Some(rgb_bytes) = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(3))
        else {
            return Ok(false);
        };
        self.admits_after_resize((width, height), rgb_bytes, 0)
    }

    fn admits_after_resize(
        &self,
        (width, height): (u32, u32),
        rgb_capacity: u64,
        extra_capacity: u64,
    ) -> crate::Result<bool> {
        let retained = (self.encoded as u64)
            .checked_mul(2)
            .and_then(|bytes| bytes.checked_add(rgb_capacity));
        let Some(available) = retained.and_then(|retained| self.limit.checked_sub(retained)) else {
            return Ok(false);
        };
        if self.estimate_dpi
            && glyph_workspace_bound(width as usize, height as usize).is_none_or(|peak| peak == 0 || peak > available)
        {
            return Ok(false);
        }
        Ok(
            native_image_budget::known_phase_peak(width, height, self.encoded, self.policy)?
                .and_then(|peak| peak.checked_add(extra_capacity))
                .is_some_and(|peak| peak <= self.limit),
        )
    }
}

struct ReducedResolution {
    original: (f64, f64),
    final_dpi: i32,
    target: i32,
}

fn reduced_resolution(
    input: SourceDpi,
    data: &[u8],
    source: (u32, u32),
    destination: (u32, u32),
    target: i32,
) -> ReducedResolution {
    let (width, height) = destination;
    let from_original = |dpi| ((dpi, dpi), dpi * f64::from(width) / f64::from(source.0));
    let (original, effective) = match input {
        SourceDpi::Known(dpi) => from_original(dpi),
        SourceDpi::Unknown => inferred_raster_dpi(data, width as usize, height as usize, target).map_or_else(
            || from_original(f64::from(RAW_IMAGE_SOURCE_DPI)),
            |estimated| {
                let original = (
                    estimated * f64::from(source.0) / f64::from(width),
                    estimated * f64::from(source.1) / f64::from(height),
                );
                (original, estimated)
            },
        ),
    };
    ReducedResolution {
        original,
        final_dpi: (effective.round() as i32).max(1),
        target,
    }
}

fn prepared(
    data: Vec<u8>,
    source: (u32, u32),
    destination: (u32, u32),
    policy: Option<&ImagePreprocessingConfig>,
    resolution: ReducedResolution,
    dimension_clamped: bool,
) -> PreparedOcrImage {
    let (width, height) = destination;
    let final_dpi = resolution.final_dpi;
    PreparedOcrImage {
        data,
        pale_strokes_lost: false,
        width,
        height,
        source_dpi: final_dpi,
        apply_pix_preprocessing: policy.is_some(),
        raw_ocr_source_frame: policy
            .is_none()
            .then_some(crate::types::formats::RawOcrSourceFrame { dimensions: source }),
        preprocessing: policy.cloned(),
        image_preprocessing: Some(ImagePreprocessingMetadata {
            original_dimensions: (source.0 as usize, source.1 as usize).into(),
            original_dpi: resolution.original.into(),
            target_dpi: resolution.target,
            scale_factor: f64::from(width.max(height)) / f64::from(source.0.max(source.1)),
            auto_adjusted: true,
            final_dpi,
            new_dimensions: Some((width as usize, height as usize).into()),
            resample_method: "LANCZOS3".into(),
            dimension_clamped,
            calculated_dpi: Some(final_dpi),
            skipped_resize: false,
            resize_error: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_the_finest_proven_frame_and_rejects_the_next_larger_frame() {
        let policy = ImagePreprocessingConfig::default();
        let budget = DownscaleBudget {
            source: (4000, 3000),
            source_extra: 0,
            encoded: 483_482,
            limit: 100 * 1024 * 1024,
            policy: Some(&policy),
            estimate_dpi: true,
        };
        assert_eq!(budget.finest_frame(4096).unwrap(), Some((3810, 2857)));
        assert!(budget.admits((3810, 2857)).unwrap());
        assert!(!budget.admits((3811, 2858)).unwrap());
        assert_eq!(budget.finest_frame(3200).unwrap(), Some((3200, 2400)));
        assert!(budget.dimension_clamps((3200, 2400), 3200).unwrap());
        assert!(!budget.dimension_clamps((3810, 2857), 3810).unwrap());
    }

    #[test]
    fn charges_original_rgb_capacity_and_rejects_before_any_resize_at_a_low_cap() {
        let policy = ImagePreprocessingConfig::default();
        let frame = (500, 375);
        let resize = dpi_workspace::downscale_peak(1000, 750, frame.0, frame.1, 1024).unwrap();
        let budget = DownscaleBudget {
            source: (1000, 750),
            source_extra: 8_192,
            encoded: 1024,
            limit: resize + 8_191,
            policy: Some(&policy),
            estimate_dpi: true,
        };
        assert!(!budget.admits(frame).unwrap());
        assert!(
            DownscaleBudget {
                source_extra: 0,
                ..budget
            }
            .admits(frame)
            .unwrap()
        );
        assert!(
            DownscaleBudget {
                limit: 2_250_000,
                ..budget
            }
            .finest_frame(4096)
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn assumes_the_original_resolution_when_reduced_pixels_have_no_glyphs() {
        let policy = ImagePreprocessingConfig::default();
        let image = image::RgbImage::from_pixel(100, 100, image::Rgb([245, 245, 245]));
        let limits = SecurityLimits {
            max_content_size: 80_000,
            ..Default::default()
        };
        let png = b"\x89PNG\r\n\x1a\n";
        let budget = DownscaleBudget {
            source: (100, 100),
            source_extra: 0,
            encoded: png.len(),
            limit: limits.max_content_size as u64,
            policy: Some(&policy),
            estimate_dpi: true,
        };
        assert!(
            budget.finest_frame(4096).unwrap().is_some(),
            "a smaller blank raster fits"
        );
        let prepared = recover(image, png, &limits, Some(&policy), None, SourceDpi::Unknown)
            .unwrap()
            .expect("the smaller glyphless raster fits");
        assert!(prepared.apply_pix_preprocessing);
        assert!(prepared.preprocessing.is_some());
        assert_fallback_resolution(&prepared, 100, policy.target_dpi);
    }

    #[test]
    fn densityless_raw_png_downscales_when_the_target_is_72_dpi() {
        let bytes = include_bytes!("../../../../tests/fixtures/ocr_unknown_dpi_2530/raw-records.png");
        let images = ImageExtractionConfig {
            target_dpi: Some(72),
            ..Default::default()
        };
        let prepared = super::super::prepare_encoded_ocr_image(
            bytes,
            &SecurityLimits::default(),
            &Default::default(),
            Some(&images),
            false,
        )
        .expect("the raw source fits on a smaller frame at an assumed resolution");
        assert!(!prepared.apply_pix_preprocessing);
        assert_eq!(prepared.raw_ocr_source_frame.unwrap().dimensions, (4000, 3000));
        assert_fallback_resolution(&prepared, 4000, 72);
    }

    fn assert_fallback_resolution(prepared: &PreparedOcrImage, original_width: u32, target_dpi: i32) {
        assert!(prepared.width < original_width);
        let metadata = prepared.image_preprocessing.as_ref().unwrap();
        assert_eq!(
            (metadata.original_dpi.horizontal, metadata.original_dpi.vertical),
            (72.0, 72.0)
        );
        assert_eq!(metadata.target_dpi, target_dpi);
        assert_eq!(
            metadata.final_dpi,
            (72.0 * f64::from(prepared.width) / f64::from(original_width)).round() as i32
        );
        assert!(metadata.final_dpi < 72);
        assert_eq!(prepared.source_dpi, metadata.final_dpi);
    }

    #[test]
    fn a_reduced_frame_takes_the_target_dpi_held_within_the_configured_bounds() {
        let png = b"\x89PNG\r\n\x1a\n";
        let limits = SecurityLimits {
            max_content_size: 80_000,
            ..Default::default()
        };
        for (target_dpi, min_dpi, max_dpi, held) in [(300, None, Some(150), 150), (90, Some(100), None, 100)] {
            let policy = ImagePreprocessingConfig {
                target_dpi,
                ..Default::default()
            };
            let images = ImageExtractionConfig {
                min_dpi,
                max_dpi,
                ..Default::default()
            };
            let image = image::RgbImage::from_pixel(100, 100, image::Rgb([245, 245, 245]));
            let prepared = recover(image, png, &limits, Some(&policy), Some(&images), SourceDpi::Unknown)
                .unwrap()
                .expect("a smaller raster fits");
            let metadata = prepared.image_preprocessing.expect("a record of the shrink");
            assert_eq!(metadata.target_dpi, held);
        }
    }

    /// The memory budget alone shrinks the frame here, far below `max_image_dimension`. The record
    /// must say so through `scale_factor` and `final_dpi`, since the PDF retry judges a noisy read
    /// of a shrunk image by those fields and `dimension_clamped` stays false.
    #[test]
    fn a_budget_shrink_is_recorded_as_a_downscale_not_a_dimension_clamp() {
        let png = b"\x89PNG\r\n\x1a\n";
        let limits = SecurityLimits {
            max_content_size: 5 * 1024 * 1024,
            ..Default::default()
        };
        let image = image::RgbImage::from_pixel(1000, 750, image::Rgb([170, 170, 170]));
        let prepared = recover(image, png, &limits, None, None, SourceDpi::Known(300.0))
            .unwrap()
            .expect("a smaller frame fits the budget");
        let metadata = prepared.image_preprocessing.as_ref().expect("a record of the shrink");
        assert!(prepared.width < 1000, "{}", prepared.width);
        assert!(!metadata.dimension_clamped, "{metadata:?}");
        assert!(metadata.scale_factor < 1.0, "{metadata:?}");
        assert!(metadata.final_dpi < 300, "{metadata:?}");
    }

    #[test]
    fn known_source_recovery_keeps_raw_policy_and_physical_dpi_within_the_cap() {
        let png = b"\x89PNG\r\n\x1a\n";
        let limits = SecurityLimits {
            max_content_size: 5 * 1024 * 1024,
            ..Default::default()
        };
        let image = || image::RgbImage::from_pixel(1000, 750, image::Rgb([170, 170, 170]));
        assert!(
            native_image_budget::known_phase_peak(1000, 750, png.len(), None)
                .unwrap()
                .unwrap()
                > limits.max_content_size as u64
        );
        let result = recover(image(), png, &limits, None, None, SourceDpi::Known(41.0))
            .unwrap()
            .expect("the smaller raw phase fits without estimating glyphs");
        assert!(!result.apply_pix_preprocessing);
        assert!(result.preprocessing.is_none());
        assert!(result.width < 1000 && result.height < 750);
        assert_eq!(
            result.source_dpi,
            (41.0 * f64::from(result.width) / 1000.0).round() as i32
        );
        let peak = native_image_budget::known_phase_peak(result.width, result.height, png.len(), None)
            .unwrap()
            .unwrap();
        let extra = (result.data.capacity() - result.data.len()) as u64;
        assert!(peak + extra <= limits.max_content_size as u64);
        let disabled = ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            ..Default::default()
        };
        assert!(
            recover(image(), png, &limits, None, Some(&disabled), SourceDpi::Known(41.0))
                .unwrap()
                .is_none()
        );
        let impossible = SecurityLimits {
            max_content_size: 1024,
            ..Default::default()
        };
        assert!(
            recover(image(), png, &impossible, None, None, SourceDpi::Known(41.0))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn downscaling_keeps_the_explicit_native_preprocessing_policy() {
        let bytes = include_bytes!("../../../../tests/fixtures/ocr_unknown_dpi_2530/records.png");
        let config = super::super::TesseractConfig {
            preprocessing: Some(ImagePreprocessingConfig {
                target_dpi: 280,
                contrast_enhance: true,
                binarization_method: "none".into(),
                deskew: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        let prepared = super::super::prepare_encoded_ocr_image(bytes, &SecurityLimits::default(), &config, None, false)
            .expect("the explicit policy fits on the smaller frame");
        assert!(prepared.apply_pix_preprocessing);
        assert!(prepared.raw_ocr_source_frame.is_none());
        let policy = prepared.preprocessing.expect("original policy");
        assert_eq!(policy.target_dpi, 280);
        assert!(policy.contrast_enhance);
        assert_eq!(policy.binarization_method, "none");
        assert!(!policy.deskew);
    }

    #[test]
    fn a_densityless_beige_source_keeps_the_raw_native_policy_after_downscaling() {
        let bytes = include_bytes!("../../../../tests/fixtures/ocr_unknown_dpi_2530/raw-records.png");
        let prepared = super::super::prepare_encoded_ocr_image(
            bytes,
            &SecurityLimits::default(),
            &Default::default(),
            None,
            false,
        )
        .expect("raw raster fits on a smaller frame");
        assert!(!prepared.apply_pix_preprocessing);
        assert!(prepared.preprocessing.is_none());
        assert_eq!(prepared.raw_ocr_source_frame.unwrap().dimensions, (4000, 3000));
        assert!(prepared.width < 4000 && prepared.height < 3000);
    }
}
