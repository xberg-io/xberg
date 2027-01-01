use super::budgeted_downscale::{self, SourceDpi};
use super::{
    PreparedOcrImage, SecurityLimits, TesseractConfig, dpi_workspace, log_ci_debug, native_image_budget,
    ocr_dpi_config, ocr_preprocessing_decision, pale_strokes, prepare_decided_ocr_image, resolve_known_source_dpi,
};
use crate::core::config::ImageExtractionConfig;
use crate::extraction::image::{DecodedOcrImage, ReducedScale, load_image_for_ocr_with_processing};
use crate::image::preprocessing::{normalization_requires_resize, normalized_image_dimensions};
use crate::types::ImagePreprocessingConfig;

const JPEG_PREPARATION_CANDIDATES: usize = 4;

/// An uncompressed RGB8 page handed to the OCR engine without an encode/decode round trip.
#[derive(Clone, Copy)]
pub(crate) struct RgbPixels<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
}

struct Preparation<'a> {
    /// The encoded source, empty for a raw RGB source (it has no container metadata).
    bytes: &'a [u8],
    /// The raw RGB source, when the page never was encoded.
    raw: Option<RgbPixels<'a>>,
    /// Bytes the source is charged for during the whole preparation: the encoded length. A raw
    /// raster is the page the caller keeps for the batch and the working copy taken from it is
    /// charged on its own, so it adds nothing here, as the PNG it replaces added only its few
    /// encoded bytes. Charging the uncompressed page too refused every 300 DPI letter page at
    /// the default limit and downscaled it. ~keep
    retained: usize,
    limits: &'a SecurityLimits,
    config: &'a TesseractConfig,
    images: Option<&'a ImageExtractionConfig>,
    ci_debug_enabled: bool,
    allow_bounded_inferred_upscale: bool,
    /// Whether the candidate being prepared is a genuinely gray raster on the gray contrast path, so the
    /// workspace model charges that path's own peak. Reset when a candidate is decoded. ~keep
    gray_input: std::cell::Cell<bool>,
    /// The size of the candidate being prepared, when it loses pale text to the binarization that the engine
    /// chose. [`Self::keeps_measured_strokes`] says whether that still describes the prepared raster.
    pale_strokes_measured: std::cell::Cell<Option<(u32, u32)>>,
}

struct Assessment {
    // None has no pixel-selected policy yet; Some(None) is confirmed raw ingestion. ~keep
    policy: Option<Option<ImagePreprocessingConfig>>,
    maximum_pixels: u64,
}

enum Candidate {
    Ready(PreparedOcrImage),
    Retry(Assessment),
}

#[cfg(test)]
pub(super) fn prepare_encoded_ocr_image(
    bytes: &[u8],
    limits: &SecurityLimits,
    config: &TesseractConfig,
    images: Option<&ImageExtractionConfig>,
    ci_debug_enabled: bool,
) -> crate::Result<PreparedOcrImage> {
    prepare_with_dpi_policy(bytes, limits, config, images, ci_debug_enabled, false)
}

#[cfg(test)]
pub(super) fn prepare_with_dpi_policy(
    bytes: &[u8],
    limits: &SecurityLimits,
    config: &TesseractConfig,
    images: Option<&ImageExtractionConfig>,
    ci_debug_enabled: bool,
    allow_bounded_inferred_upscale: bool,
) -> crate::Result<PreparedOcrImage> {
    prepare_source(
        (bytes, None),
        limits,
        config,
        images,
        ci_debug_enabled,
        allow_bounded_inferred_upscale,
    )
}

pub(super) fn prepare_source(
    (bytes, raw): (&[u8], Option<RgbPixels<'_>>),
    limits: &SecurityLimits,
    config: &TesseractConfig,
    images: Option<&ImageExtractionConfig>,
    ci_debug_enabled: bool,
    allow_bounded_inferred_upscale: bool,
) -> crate::Result<PreparedOcrImage> {
    let preparation = Preparation {
        bytes,
        raw,
        retained: if raw.is_some() { 0 } else { bytes.len() },
        limits,
        config,
        images,
        ci_debug_enabled,
        // A caller-selected preprocessing policy keeps its requested raster budget; a policy
        // the engine chose may fall back to the largest upscale that fits. ~keep
        allow_bounded_inferred_upscale: allow_bounded_inferred_upscale || config.preprocessing.is_none(),
        gray_input: std::cell::Cell::new(false),
        pale_strokes_measured: std::cell::Cell::new(None),
    };
    let mut assessment = Assessment {
        policy: match &config.preprocessing {
            Some(policy) => Some(Some(policy.clone())),
            None if config.known_full_page_scan => {
                Some(Some(super::known_full_page_scan_preprocessing(config.tessdata_model)))
            }
            None => None,
        },
        maximum_pixels: u64::MAX,
    };
    // Full, half, quarter and eighth are the only JPEG output candidates. ~keep
    for _ in 0..JPEG_PREPARATION_CANDIDATES {
        let decoded = preparation.decode(&assessment)?;
        match preparation.prepare_candidate(decoded)? {
            Candidate::Ready(image) => {
                return Ok(PreparedOcrImage {
                    pale_strokes_lost: preparation.keeps_measured_strokes(&image),
                    ..image
                });
            }
            Candidate::Retry(next) => assessment = next,
        }
    }
    Err(crate::XbergError::validation(format!(
        "JPEG image workspace exceeds security_limits.max_content_size ({} bytes). Raise security_limits.max_content_size",
        limits.max_content_size,
    )))
}

impl Preparation<'_> {
    fn recover_source(&self) -> (usize, bool) {
        let recoverable = self.raw.is_some()
            || matches!(
                image::guess_format(self.bytes),
                Ok(image::ImageFormat::Png | image::ImageFormat::Tiff | image::ImageFormat::Jpeg)
            );
        (self.retained, recoverable)
    }

    /// Whether the pale strokes measured on the decoded raster are still in the prepared one. An upscale keeps
    /// them. A downscale, for the DPI or for the memory limit, blends thin strokes into the paper, so the
    /// measure no longer describes the raster that is read and the page keeps its single read. ~keep
    fn keeps_measured_strokes(&self, prepared: &PreparedOcrImage) -> bool {
        self.pale_strokes_measured
            .get()
            .is_some_and(|(width, height)| prepared.width >= width && prepared.height >= height)
    }

    fn is_jpeg(&self) -> bool {
        self.bytes.starts_with(&[0xff, 0xd8])
    }

    fn source_dpi(&self, width: u32, height: u32) -> Option<f64> {
        resolve_known_source_dpi(self.config.source_dpi, self.bytes, width, height)
    }

    fn decode_raw(&self, raw: RgbPixels<'_>, assessment: &Assessment) -> crate::Result<DecodedOcrImage> {
        let pixels = u64::from(raw.width) * u64::from(raw.height);
        if raw.pixels.len() as u64 != pixels * 3 {
            return Err(crate::XbergError::validation(format!(
                "raw RGB page of {} bytes does not match {}x{} pixels",
                raw.pixels.len(),
                raw.width,
                raw.height
            )));
        }
        // Admit before copying: the checks must refuse a page before its working copy exists.
        if pixels > assessment.maximum_pixels {
            return Err(self.native_error("OCR raw image workspace", false));
        }
        // The admission the encoded decode applies to the pixels it makes: the working copy. ~keep
        crate::extraction::image_decode::validate_image_live_bytes(
            raw.width,
            raw.height,
            0,
            raw.pixels.len() as u64,
            self.limits,
        )?;
        let image = image::RgbImage::from_raw(raw.width, raw.height, raw.pixels.to_vec())
            .ok_or_else(|| crate::XbergError::validation("raw RGB page does not match its dimensions".to_string()))?;
        Ok(DecodedOcrImage {
            image,
            original_width: raw.width,
            original_height: raw.height,
            scale_denominator: 1,
        })
    }

    fn decode(&self, assessment: &Assessment) -> crate::Result<DecodedOcrImage> {
        if let Some(raw) = self.raw {
            return self.decode_raw(raw, assessment);
        }
        self.gray_input.set(false);
        let planned = self.config.preprocessing.clone().unwrap_or_default();
        let dpi_config = ocr_dpi_config(&planned, self.images);
        let rejected_policy = std::cell::Cell::new(false);
        let result = load_image_for_ocr_with_processing(
            self.bytes,
            self.limits,
            |scale| {
                if scale.denominator != 1
                    && assessment.policy.as_ref().is_some_and(|policy| {
                        native_image_budget::known_phase_peak(scale.width, scale.height, self.retained, policy.as_ref())
                            .is_ok_and(|peak| peak.is_none())
                    })
                {
                    rejected_policy.set(true);
                    return false;
                }
                self.scale_fits(scale, assessment)
            },
            |scale| {
                self.source_dpi(scale.original_width, scale.original_height)
                    .is_some_and(|dpi| {
                        !normalization_requires_resize(
                            scale.width,
                            scale.height,
                            &dpi_config,
                            dpi / f64::from(scale.denominator),
                        )
                    })
            },
            |scale| self.prefer_reduced(scale, assessment),
        );
        if result.is_err() && rejected_policy.get() {
            return Err(self.unsupported_reduced_policy());
        }
        result
    }

    fn scale_fits(&self, scale: ReducedScale, assessment: &Assessment) -> bool {
        let pixels = u64::from(scale.width) * u64::from(scale.height);
        pixels <= assessment.maximum_pixels
            && assessment.policy.as_ref().is_none_or(|policy| {
                let dimensions = if scale.denominator == 1
                    && let Some(preprocessing) = policy.as_ref()
                {
                    self.normalized_dimensions(
                        (scale.width, scale.height),
                        self.source_dpi(scale.original_width, scale.original_height),
                        preprocessing,
                    )
                } else {
                    Some((scale.width, scale.height))
                };
                dimensions.is_none_or(|dimensions| self.known_native_fits(dimensions, policy.as_ref()).unwrap_or(false))
            })
    }

    fn prefer_reduced(&self, scale: ReducedScale, assessment: &Assessment) -> bool {
        assessment.policy.as_ref().is_some_and(|policy| {
            self.known_native_fits((scale.width, scale.height), policy.as_ref())
                .is_ok_and(|fits| !fits)
        })
    }

    fn normalized_dimensions(
        &self,
        dimensions: (u32, u32),
        dpi: Option<f64>,
        preprocessing: &ImagePreprocessingConfig,
    ) -> Option<(u32, u32)> {
        dpi.map(|dpi| {
            normalized_image_dimensions(
                dimensions.0,
                dimensions.1,
                &ocr_dpi_config(preprocessing, self.images),
                Some(dpi),
            )
        })
    }

    fn phase_peak(
        &self,
        width: u32,
        height: u32,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<Option<u64>> {
        if self.gray_input.get() {
            native_image_budget::known_gray_phase_peak(width, height, self.retained, preprocessing)
        } else {
            native_image_budget::known_phase_peak(width, height, self.retained, preprocessing)
        }
    }

    fn known_native_fits(
        &self,
        dimensions: (u32, u32),
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<bool> {
        Ok(self
            .phase_peak(dimensions.0, dimensions.1, preprocessing)?
            .is_none_or(|peak| peak <= self.limits.max_content_size as u64))
    }

    fn prepare_candidate(&self, mut decoded: DecodedOcrImage) -> crate::Result<Candidate> {
        let (width, height) = decoded.image.dimensions();
        log_ci_debug(self.ci_debug_enabled, "image", || {
            format!("dimensions={width}x{height} color_type=RGB8")
        });
        let preprocessing = ocr_preprocessing_decision(
            decoded.image.as_raw(),
            width,
            height,
            self.config.preprocessing.as_ref(),
            self.config.known_full_page_scan,
            self.config.tessdata_model,
        );
        let policy = preprocessing.as_deref();
        // A known full-page scan always takes the unbinarized second read, and a caller's own policy never does. ~keep
        let pale_strokes_lost = self.config.preprocessing.is_none()
            && !self.config.known_full_page_scan
            && policy.is_some_and(|policy| policy.binarization_method != "none")
            && pale_strokes::lost_to_binarization(decoded.image.as_raw(), width);
        self.pale_strokes_measured
            .set(pale_strokes_lost.then_some((width, height)));
        self.gray_input.set(
            policy.is_some_and(native_image_budget::releases_source_rgb)
                && super::super::super::preprocessing::rgb_is_gray(decoded.image.as_raw()),
        );
        self.check_reduced_policy(&decoded, policy)?;
        let dpi = match self.candidate_dpi(&decoded, policy) {
            Ok(dpi) => dpi,
            Err(error) => return self.recover_downscale(decoded, policy, None, error),
        };
        let native_dimensions = if decoded.scale_denominator == 1
            && let Some(preprocessing) = policy
        {
            self.normalized_dimensions((width, height), dpi, preprocessing)
                .unwrap_or((width, height))
        } else {
            (width, height)
        };
        // The gray route needs about a third of the memory of the colour route, and the engine reads
        // luminance anyway. A page whose enlargement is too large in colour gets it in gray. A picture of
        // unknown resolution does not: its 300 DPI size is a guess, and the larger read costs several
        // times more, so its upscale shrinks in colour instead (#5179). ~keep
        if self
            .source_dpi(decoded.original_width, decoded.original_height)
            .is_some()
            && native_dimensions.0 > width
            && native_dimensions.1 > height
            && !self.gray_input.get()
            && policy.is_some_and(native_image_budget::releases_source_rgb)
            && !self.known_native_fits(native_dimensions, policy)?
        {
            crate::ocr::preprocessing::rgb_to_gray_in_place(&mut decoded.image);
            self.gray_input.set(true);
        }
        if let (Some(dpi), Some(policy)) = (dpi, policy)
            && let Some(target_dpi) = self.budgeted_upscale(&decoded, native_dimensions, dpi, policy)?
        {
            return self
                .finish_budgeted_upscale(decoded, dpi, policy, target_dpi)
                .map(Candidate::Ready);
        }
        if !self.known_native_fits(native_dimensions, policy)? {
            if !self.is_jpeg() {
                let error = self.native_error("OCR native image workspace", false);
                // A source that fits may still require its explicit DPI normalization. ~keep
                if !self.known_native_fits((width, height), policy)? {
                    return self.recover_downscale(decoded, policy, dpi, error);
                }
                return Err(error);
            }
            self.check_unknown_dpi_upscale(&decoded, native_dimensions, dpi, policy)?;
            if self.reduced_decode_has_no_resolution(&decoded, policy) {
                return self.recover_downscale_or_retry(decoded, policy, dpi);
            }
            return Ok(retry_candidate(decoded, policy));
        }
        self.check_reduced_dpi(&decoded, dpi, policy)?;
        match self.resize_needs_retry(&decoded, dpi, policy) {
            Ok(false) => {}
            Ok(true) => return Ok(retry_candidate(decoded, policy)),
            Err(error) if self.is_unknown_dpi_downscale(&decoded, native_dimensions, policy) => {
                return self.recover_downscale(decoded, policy, dpi, error);
            }
            Err(error) => return Err(error),
        }
        self.finish_candidate(decoded, dpi, policy).map(Candidate::Ready)
    }

    /// A reduced decode of a raster with no source density is refused under a preprocessing policy
    /// (`check_reduced_dpi`), so only the full-size decode can still be shrunk to fit. ~keep
    fn reduced_decode_has_no_resolution(
        &self,
        decoded: &DecodedOcrImage,
        policy: Option<&ImagePreprocessingConfig>,
    ) -> bool {
        policy.is_some()
            && decoded.scale_denominator == 1
            && self
                .source_dpi(decoded.original_width, decoded.original_height)
                .is_none()
    }

    /// The planned resize shrinks a densityless full-size raster, so any smaller frame that fits is
    /// within what was asked: an inferred DPI never exceeds the target, leaving only the dimension clamp. ~keep
    fn is_unknown_dpi_downscale(
        &self,
        decoded: &DecodedOcrImage,
        normalized: (u32, u32),
        policy: Option<&ImagePreprocessingConfig>,
    ) -> bool {
        let (width, height) = decoded.image.dimensions();
        self.reduced_decode_has_no_resolution(decoded, policy) && normalized.0 <= width && normalized.1 <= height
    }

    fn recover_downscale_or_retry(
        &self,
        decoded: DecodedOcrImage,
        policy: Option<&ImagePreprocessingConfig>,
        dpi: Option<f64>,
    ) -> crate::Result<Candidate> {
        let retry = Assessment {
            policy: Some(policy.cloned()),
            maximum_pixels: (u64::from(decoded.image.width()) * u64::from(decoded.image.height())).saturating_sub(1),
        };
        Ok(budgeted_downscale::recover_retained(
            decoded.image,
            self.recover_source(),
            self.limits,
            policy,
            self.images,
            dpi.map_or(SourceDpi::Unknown, SourceDpi::Known),
        )?
        .map_or(Candidate::Retry(retry), Candidate::Ready))
    }

    /// PNG and TIFF always may. A full-size JPEG may only when the engine chose the policy and the
    /// resolution is inferred: the caller's requested upscale keeps its refusal, and a reduced
    /// decode has no inferred resolution of the original to scale. ~keep
    fn can_shrink_upscale(&self, decoded: &DecodedOcrImage) -> bool {
        if self.raw.is_some() {
            // A raw raster behaves as the PNG it replaces: always shrinkable.
            return true;
        }
        match image::guess_format(self.bytes) {
            Ok(image::ImageFormat::Png | image::ImageFormat::Tiff) => true,
            Ok(image::ImageFormat::Jpeg) => {
                self.allow_bounded_inferred_upscale
                    && decoded.scale_denominator == 1
                    && self
                        .source_dpi(decoded.original_width, decoded.original_height)
                        .is_none()
            }
            _ => false,
        }
    }

    fn budgeted_upscale(
        &self,
        decoded: &DecodedOcrImage,
        normalized: (u32, u32),
        source_dpi: f64,
        policy: &ImagePreprocessingConfig,
    ) -> crate::Result<Option<i32>> {
        let (width, height) = decoded.image.dimensions();
        if policy.skip_upscale
            || !source_dpi.is_finite()
            || source_dpi <= 0.0
            || normalized.0 <= width
            || normalized.1 <= height
            || !self.can_shrink_upscale(decoded)
            || (!self.allow_bounded_inferred_upscale && self.source_dpi(width, height).is_none())
            || self.requested_upscale_fits(width, height, normalized, source_dpi, policy)?
        {
            return Ok(None);
        }
        let mut dpi_config = ocr_dpi_config(policy, self.images);
        dpi_config.auto_adjust_dpi = false;
        let source = decoded.image.as_raw();
        let source_extra = source.capacity().saturating_sub(source.len());
        let resize_limit = self.limits.max_content_size.saturating_sub(source_extra);
        if self
            .phase_peak(width, height, Some(policy))?
            .is_none_or(|peak| peak > resize_limit as u64)
        {
            return Ok(None);
        }
        let lower = source_dpi.ceil() as i32;
        let Some(upper) = dpi_workspace::largest_unclamped_upscale(
            lower,
            policy.target_dpi,
            width.max(height),
            source_dpi,
            dpi_config.max_image_dimension,
        )?
        else {
            return Ok(None);
        };
        dpi_workspace::largest_feasible_upscale(lower, upper, |target| {
            // The workspace limit outranks `min_dpi`, which would lift a low candidate again. ~keep
            dpi_config.target_dpi = target;
            dpi_config.min_dpi = target;
            let dimensions = normalized_image_dimensions(width, height, &dpi_config, Some(source_dpi));
            let native_peak = self.phase_peak(dimensions.0, dimensions.1, Some(policy))?;
            let native_limit = if dimensions == (width, height) {
                resize_limit
            } else {
                self.limits.max_content_size
            };
            Ok(dimensions.0 <= normalized.0
                && dimensions.1 <= normalized.1
                && native_peak.is_some_and(|peak| peak <= native_limit as u64)
                && dpi_workspace::check_known_dpi_resize(
                    width,
                    height,
                    source_dpi,
                    &dpi_config,
                    self.retained,
                    resize_limit,
                )
                .is_ok())
        })
    }

    /// Both the final native phase and the resize that produces it must fit: a slight upscale can leave
    /// the native phase under the limit while the source, intermediate and destination RGB of the resize
    /// together exceed it. ~keep
    fn requested_upscale_fits(
        &self,
        width: u32,
        height: u32,
        normalized: (u32, u32),
        source_dpi: f64,
        policy: &ImagePreprocessingConfig,
    ) -> crate::Result<bool> {
        Ok(self.known_native_fits(normalized, Some(policy))?
            && dpi_workspace::check_known_dpi_resize(
                width,
                height,
                source_dpi,
                &ocr_dpi_config(policy, self.images),
                self.retained,
                self.limits.max_content_size,
            )
            .is_ok())
    }

    fn finish_budgeted_upscale(
        &self,
        decoded: DecodedOcrImage,
        source_dpi: f64,
        policy: &ImagePreprocessingConfig,
        target_dpi: i32,
    ) -> crate::Result<PreparedOcrImage> {
        let images = ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            min_dpi: Some(target_dpi),
            ..self.images.cloned().unwrap_or_default()
        };
        let bounded_policy = ImagePreprocessingConfig {
            target_dpi,
            ..policy.clone()
        };
        let (width, height) = decoded.image.dimensions();
        let mut prepared = prepare_decided_ocr_image(
            decoded.image.into_raw(),
            width,
            height,
            Some(&bounded_policy),
            Some(&images),
            self.ci_debug_enabled,
            Some(source_dpi),
        );
        let extra_capacity = prepared.data.capacity().saturating_sub(prepared.data.len()) as u64;
        let peak = self.phase_peak(prepared.width, prepared.height, prepared.preprocessing.as_ref())?;
        if peak
            .and_then(|peak| peak.checked_add(extra_capacity))
            .is_none_or(|peak| peak > self.limits.max_content_size as u64)
        {
            return Err(self.native_error("OCR preprocessing and native image workspace", false));
        }
        if let Some(metadata) = &mut prepared.image_preprocessing {
            if metadata.skipped_resize {
                prepared.source_dpi = source_dpi.round() as i32;
                metadata.final_dpi = prepared.source_dpi;
                metadata.scale_factor = 1.0;
            }
            metadata.target_dpi = policy.target_dpi;
            metadata.calculated_dpi = Some(metadata.final_dpi);
            metadata.auto_adjusted = true;
        }
        Ok(prepared)
    }

    fn check_unknown_dpi_upscale(
        &self,
        decoded: &DecodedOcrImage,
        normalized: (u32, u32),
        dpi: Option<f64>,
        policy: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<()> {
        let (Some(dpi), Some(policy)) = (dpi, policy) else {
            return Ok(());
        };
        let (width, height) = decoded.image.dimensions();
        if decoded.scale_denominator != 1
            || (normalized.0 <= width && normalized.1 <= height)
            || self.source_dpi(width, height).is_some()
            || !self.known_native_fits((width, height), Some(policy))?
        {
            return Ok(());
        }
        // A reduced decode cannot reuse the inferred DPI of the original raster. ~keep
        dpi_workspace::check_known_dpi_resize(
            width,
            height,
            dpi,
            &ocr_dpi_config(policy, self.images),
            self.retained,
            self.limits.max_content_size,
        )?;
        Err(self.native_error("OCR native image workspace after DPI resize", true))
    }

    fn check_reduced_policy(
        &self,
        decoded: &DecodedOcrImage,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<()> {
        if decoded.scale_denominator != 1
            && native_image_budget::known_phase_peak(
                decoded.image.width(),
                decoded.image.height(),
                self.retained,
                preprocessing,
            )?
            .is_none()
        {
            return Err(self.unsupported_reduced_policy());
        }
        Ok(())
    }

    fn unsupported_reduced_policy(&self) -> crate::XbergError {
        crate::XbergError::validation(format!(
            "The requested preprocessing policy has no bounded native image workspace for reduced JPEG recovery \
             within security_limits.max_content_size ({} bytes). Use a supported preprocessing policy \
             or raise security_limits.max_content_size to process the original image",
            self.limits.max_content_size,
        ))
    }

    fn candidate_dpi(
        &self,
        decoded: &DecodedOcrImage,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<Option<f64>> {
        let dpi = self
            .source_dpi(decoded.original_width, decoded.original_height)
            .map(|dpi| dpi / f64::from(decoded.scale_denominator));
        if decoded.scale_denominator != 1 || dpi.is_some() {
            return Ok(dpi);
        }
        let Some(preprocessing) = preprocessing else {
            return Ok(dpi);
        };
        // The retained source (the encoded bytes, or a raw raster's pixels) is live beside the working copy. ~keep
        let retained = self
            .retained
            .checked_mul(2)
            .and_then(|encoded| encoded.checked_add(decoded.image.as_raw().capacity()));
        let available = retained
            .and_then(|retained| self.limits.max_content_size.checked_sub(retained))
            .ok_or_else(|| {
                crate::XbergError::validation(
                    "OCR image DPI estimation workspace exceeds security_limits.max_content_size",
                )
            })?;
        crate::image::preprocessing::bounded_unknown_raster_dpi(
            decoded.image.as_raw(),
            decoded.image.width() as usize,
            decoded.image.height() as usize,
            preprocessing.target_dpi,
            available as u64,
        )
        .map(Some)
    }

    fn recover_downscale(
        &self,
        decoded: DecodedOcrImage,
        preprocessing: Option<&ImagePreprocessingConfig>,
        dpi: Option<f64>,
        error: crate::XbergError,
    ) -> crate::Result<Candidate> {
        budgeted_downscale::recover_retained(
            decoded.image,
            self.recover_source(),
            self.limits,
            preprocessing,
            self.images,
            dpi.map_or(SourceDpi::Unknown, SourceDpi::Known),
        )?
        .map(Candidate::Ready)
        .ok_or(error)
    }

    fn check_reduced_dpi(
        &self,
        decoded: &DecodedOcrImage,
        dpi: Option<f64>,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<()> {
        let Some(preprocessing) = preprocessing.filter(|_| decoded.scale_denominator != 1) else {
            return Ok(());
        };
        let (width, height) = decoded.image.dimensions();
        let dpi_config = ocr_dpi_config(preprocessing, self.images);
        if !dpi.is_none_or(|dpi| normalization_requires_resize(width, height, &dpi_config, dpi)) {
            return Ok(());
        }
        // An unknown source DPI leaves only the limit as a remedy for a standalone image. ~keep
        let (reason, remedy) = dpi.map_or_else(
            || (", and its source DPI is unknown, so", String::new()),
            |dpi| (", and", format!(", or set target_dpi to {}", dpi.round())),
        );
        Err(crate::XbergError::validation(format!(
            "The image exceeds security_limits.max_content_size ({} bytes) at its source resolution{reason} a \
             reduced-size image cannot be resized to target_dpi {} within that limit. Raise \
             security_limits.max_content_size{remedy}",
            self.limits.max_content_size, dpi_config.target_dpi,
        )))
    }

    fn resize_needs_retry(
        &self,
        decoded: &DecodedOcrImage,
        dpi: Option<f64>,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<bool> {
        let (Some(preprocessing), Some(dpi)) = (preprocessing, dpi) else {
            return Ok(false);
        };
        let (width, height) = decoded.image.dimensions();
        let dpi_config = ocr_dpi_config(preprocessing, self.images);
        let Err(error) = dpi_workspace::check_known_dpi_resize(
            width,
            height,
            dpi,
            &dpi_config,
            self.retained,
            self.limits.max_content_size,
        ) else {
            return Ok(false);
        };
        if self.is_jpeg()
            && dpi_workspace::has_no_resize_reduction(width, height, dpi, &dpi_config, decoded.scale_denominator)
        {
            Ok(true)
        } else {
            Err(error)
        }
    }

    fn finish_candidate(
        &self,
        decoded: DecodedOcrImage,
        dpi: Option<f64>,
        preprocessing: Option<&ImagePreprocessingConfig>,
    ) -> crate::Result<PreparedOcrImage> {
        let (width, height) = decoded.image.dimensions();
        let prepared = prepare_decided_ocr_image(
            decoded.image.into_raw(),
            width,
            height,
            preprocessing,
            self.images,
            self.ci_debug_enabled,
            dpi,
        );
        if !self.known_native_fits((prepared.width, prepared.height), prepared.preprocessing.as_ref())? {
            return Err(self.native_error("OCR preprocessing and native image workspace", false));
        }
        Ok(prepared)
    }

    fn native_error(&self, phase: &str, has_planned_resize: bool) -> crate::XbergError {
        let hint = if has_planned_resize { " or lower target_dpi" } else { "" };
        crate::XbergError::validation(format!(
            "{phase} exceeds security_limits.max_content_size ({} bytes). \
             Raise security_limits.max_content_size{hint}",
            self.limits.max_content_size,
        ))
    }
}

fn retry_candidate(decoded: DecodedOcrImage, preprocessing: Option<&ImagePreprocessingConfig>) -> Candidate {
    let maximum_pixels = (u64::from(decoded.image.width()) * u64::from(decoded.image.height())).saturating_sub(1);
    let policy = Some(preprocessing.cloned());
    // Release the rejected raster before the caller starts another decode. ~keep
    drop(decoded);
    Candidate::Retry(Assessment { policy, maximum_pixels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr::preprocessing::rgb_is_gray;

    /// A page of black and pale text stems, which the default threshold splits between the two inks.
    fn pale_text_png() -> Vec<u8> {
        let image = image::RgbImage::from_fn(PALE_PAGE.0, PALE_PAGE.1, |x, y| {
            let stem = (4..6).contains(&(x % 10)) && (y / 10).is_multiple_of(2);
            image::Rgb(match x {
                _ if !stem => [255; 3],
                0..400 => [0; 3],
                _ => [200; 3],
            })
        });
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        encoded.into_inner()
    }

    const PALE_PAGE: (u32, u32) = (800, 400);

    /// The default read's preparation of [`pale_text_png`], as `((width, height), pale_strokes_lost)`.
    fn prepare_pale_text(source_dpi: f64, max_content_size: usize) -> ((u32, u32), bool) {
        let prepared = prepare_encoded_ocr_image(
            &pale_text_png(),
            &SecurityLimits {
                max_content_size,
                ..Default::default()
            },
            &TesseractConfig {
                source_dpi: Some(source_dpi),
                ..Default::default()
            },
            None,
            false,
        )
        .expect("the page is prepared");
        ((prepared.width, prepared.height), prepared.pale_strokes_lost)
    }

    #[test]
    fn lost_pale_strokes_are_reported_only_for_a_raster_that_keeps_them() {
        let ample = SecurityLimits::default().max_content_size;
        assert_eq!(
            prepare_pale_text(300.0, ample),
            (PALE_PAGE, true),
            "read at its own size"
        );
        assert_eq!(
            prepare_pale_text(150.0, ample),
            ((1600, 800), true),
            "upscaled to 300 DPI"
        );
        assert_eq!(
            prepare_pale_text(600.0, ample),
            ((400, 200), false),
            "downscaled to 300 DPI"
        );
    }

    #[test]
    fn a_memory_downscale_drops_the_report_that_the_same_page_has_at_full_size() {
        let (full_size, lost) = prepare_pale_text(300.0, SecurityLimits::default().max_content_size);
        assert_eq!((full_size, lost), (PALE_PAGE, true));
        let (reduced, lost) = prepare_pale_text(300.0, PALE_PAGE_BUDGET);
        assert!(reduced.0 < PALE_PAGE.0 && reduced.1 < PALE_PAGE.1, "{reduced:?}");
        assert!(!lost, "the report describes the full size");
    }

    const PALE_PAGE_BUDGET: usize = 2_000_000;

    enum ExpectedImage {
        Original,
        Upscaled,
        ClampedUpscale,
        WorkspaceError,
    }

    fn png_fixture(pixel: [u8; 3], expected_gray: bool) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(200, 100, image::Rgb(pixel));
        assert_eq!(rgb_is_gray(image.as_raw()), expected_gray, "fixture {pixel:?}");
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        encoded.into_inner()
    }

    fn contrast_policy() -> ImagePreprocessingConfig {
        ImagePreprocessingConfig {
            contrast_enhance: true,
            binarization_method: "none".into(),
            deskew: false,
            ..Default::default()
        }
    }

    fn prepare_fixture(
        bytes: &[u8],
        policy: &ImagePreprocessingConfig,
        budget: usize,
    ) -> crate::Result<PreparedOcrImage> {
        prepare_encoded_ocr_image(
            bytes,
            &SecurityLimits {
                max_content_size: budget,
                ..Default::default()
            },
            &TesseractConfig {
                source_dpi: Some(100.0),
                preprocessing: Some(policy.clone()),
                ..Default::default()
            },
            Some(&ImageExtractionConfig {
                auto_adjust_dpi: Some(false),
                ..Default::default()
            }),
            false,
        )
    }

    fn assert_budget_cases(bytes: &[u8], policy: &ImagePreprocessingConfig, source_peak: usize, target_peak: usize) {
        for (name, budget, expected) in [
            ("source_at_peak", source_peak, ExpectedImage::Original),
            ("source_below_peak", source_peak - 1, ExpectedImage::WorkspaceError),
            ("target_at_peak", target_peak, ExpectedImage::Upscaled),
            ("target_below_peak", target_peak - 1, ExpectedImage::ClampedUpscale),
        ] {
            let result = prepare_fixture(bytes, policy, budget);
            let (dimensions, scale, skipped) = match expected {
                ExpectedImage::Original => ((200, 100, 100), 1.0, true),
                ExpectedImage::Upscaled => ((600, 300, 300), 3.0, false),
                // One byte under the 300 DPI peak: the admission search clamps the upscale to
                // 299 DPI; the later workspace check then passes under the budget and never
                // binds. See the margin assertion in the callers.
                ExpectedImage::ClampedUpscale => ((598, 299, 299), 2.99, false),
                ExpectedImage::WorkspaceError => {
                    let error = result
                        .err()
                        .unwrap_or_else(|| panic!("{name}: expected a workspace refusal"));
                    let crate::XbergError::Validation { message, .. } = error else {
                        panic!("{name}: expected a validation error, got {error}");
                    };
                    assert_eq!(
                        message,
                        format!(
                            "OCR native image workspace exceeds security_limits.max_content_size ({budget} bytes). \
                             Raise security_limits.max_content_size"
                        ),
                        "{name}"
                    );
                    continue;
                }
            };
            let image = result.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!((image.width, image.height, image.source_dpi), dimensions, "{name}");
            let metadata = image
                .image_preprocessing
                .unwrap_or_else(|| panic!("{name}: missing DPI metadata"));
            assert_eq!(metadata.target_dpi, 300, "{name}");
            assert_eq!(metadata.final_dpi, dimensions.2, "{name}");
            assert_eq!(metadata.scale_factor, scale, "{name}");
            assert_eq!(metadata.skipped_resize, skipped, "{name}");
        }
    }

    #[test]
    fn budgeted_gray_png_upscale_tracks_the_workspace_budget_boundary() {
        // Covers four outcomes at the workspace boundary: the source kept as-is at its peak, the
        // whole image refused one byte below the source peak, the full 300 DPI upscale admitted at
        // its peak, and the upscale clamped one byte below that peak. xberg#2910.
        let bytes = png_fixture([245; 3], true);
        let policy = contrast_policy();
        let source_peak = native_image_budget::known_gray_phase_peak(200, 100, bytes.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        let target_peak = native_image_budget::known_gray_phase_peak(600, 300, bytes.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        assert_budget_cases(&bytes, &policy, source_peak, target_peak);
        // The post-upscale workspace check (finish_budgeted_upscale) cannot bind at
        // target_below_peak: the admission search in budgeted_upscale already refuses every DPI
        // whose raster peak exceeds the budget, so it clamps to 299 DPI, and the chosen raster's
        // peak must sit more than one byte under the budget for that clamping to be what decides
        // the outcome rather than the later check. xberg#2910.
        let clamped_peak = native_image_budget::known_gray_phase_peak(598, 299, bytes.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        let margin = target_peak - 1 - clamped_peak;
        assert!(margin > 1, "target_below_peak margin is only {margin} bytes");
    }

    #[test]
    fn budgeted_colour_png_tracks_the_gray_workspace_boundary() {
        let bytes = png_fixture([245, 245, 200], false);
        let policy = contrast_policy();
        let gray_peak = |width, height| {
            native_image_budget::known_gray_phase_peak(width, height, bytes.len(), Some(&policy))
                .unwrap()
                .unwrap() as usize
        };
        assert_budget_cases(&bytes, &policy, gray_peak(200, 100), gray_peak(600, 300));
    }

    #[test]
    fn a_colour_page_turns_gray_only_when_its_colours_do_not_fit() {
        let bytes = png_fixture([80, 150, 220], false);
        let policy = contrast_policy();
        let colour_peak = native_image_budget::known_phase_peak(600, 300, bytes.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        // (3 * 80 + 5 * 150 + 2 * 220 + 5) / 10 is 143.
        for (budget, pixel) in [(colour_peak, [80, 150, 220]), (colour_peak - 1, [143; 3])] {
            let prepared = prepare_fixture(&bytes, &policy, budget).unwrap();
            assert_eq!((prepared.width, prepared.height, prepared.source_dpi), (600, 300, 300));
            assert_eq!(prepared.data.first_chunk::<3>(), Some(&pixel), "{budget}");
        }
    }

    #[test]
    fn tiff_upscale_clamps_one_byte_below_the_target_workspace() {
        let mut tiff = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(200, 100, image::Rgb([80, 150, 220]))
            .write_to(&mut tiff, image::ImageFormat::Tiff)
            .unwrap();
        assert_target_workspace_boundary(tiff.get_ref(), &contrast_policy());
    }

    #[test]
    fn binarized_png_upscale_clamps_one_byte_below_the_target_workspace() {
        let bytes = png_fixture([245; 3], true);
        let policy = ImagePreprocessingConfig {
            deskew: false,
            ..Default::default()
        };
        assert_target_workspace_boundary(&bytes, &policy);
    }

    #[test]
    fn jpeg_refuses_the_requested_upscale_one_byte_below_the_target_workspace() {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(200, 100, image::Rgb([80, 150, 220]))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let bytes = jpeg.get_ref();
        let policy = contrast_policy();
        let peak = native_image_budget::known_phase_peak(600, 300, bytes.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        let prepared = prepare_fixture(bytes, &policy, peak).unwrap();
        assert_eq!((prepared.width, prepared.height, prepared.source_dpi), (600, 300, 300));

        let budget = peak - 1;
        let error = prepare_fixture(bytes, &policy, budget)
            .err()
            .expect("the requested JPEG upscale exceeds the budget");
        let crate::XbergError::Validation { message, .. } = error else {
            panic!("expected a validation error, got {error}");
        };
        assert_eq!(
            message,
            format!(
                "The image exceeds security_limits.max_content_size ({budget} bytes) at its source resolution, and a \
                 reduced-size image cannot be resized to target_dpi 300 within that limit. Raise \
                 security_limits.max_content_size, or set target_dpi to 50"
            )
        );
    }

    fn assert_target_workspace_boundary(bytes: &[u8], policy: &ImagePreprocessingConfig) {
        let peak = native_image_budget::known_gray_phase_peak(600, 300, bytes.len(), Some(policy))
            .unwrap()
            .unwrap() as usize;
        for (budget, expected) in [(peak, (600, 300, 300)), (peak - 1, (598, 299, 299))] {
            let prepared = prepare_fixture(bytes, policy, budget).unwrap();
            assert_eq!((prepared.width, prepared.height, prepared.source_dpi), expected);
            assert_eq!(prepared.image_preprocessing.unwrap().target_dpi, 300);
        }
    }

    fn gray_switch_png(pixel: [u8; 3]) -> Vec<u8> {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(200, 100, image::Rgb(pixel))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        encoded.into_inner()
    }

    fn prepare_gray_switch(
        encoded: &[u8],
        limit: usize,
        policy: &ImagePreprocessingConfig,
    ) -> crate::Result<PreparedOcrImage> {
        let config = TesseractConfig {
            source_dpi: Some(100.0),
            preprocessing: Some(policy.clone()),
            ..Default::default()
        };
        let images = ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            ..Default::default()
        };
        prepare_encoded_ocr_image(
            encoded,
            &SecurityLimits {
                max_content_size: limit,
                ..Default::default()
            },
            &config,
            Some(&images),
            false,
        )
    }

    #[test]
    fn gray_route_switch_charges_only_the_gray_raster_the_gray_model() {
        // The source is at 100 DPI, so nothing is enlarged and the colour raster stays in colour.
        let policy = ImagePreprocessingConfig {
            target_dpi: 100,
            contrast_enhance: true,
            binarization_method: "none".into(),
            deskew: false,
            ..Default::default()
        };
        let (gray_png, colour_png) = (gray_switch_png([245; 3]), gray_switch_png([245, 245, 200]));
        let gray_limit = native_image_budget::known_gray_phase_peak(200, 100, colour_png.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        assert!(
            gray_png.len() <= colour_png.len(),
            "the gray raster is admitted under the colour raster's gray peak"
        );
        let colour_peak = native_image_budget::known_phase_peak(200, 100, colour_png.len(), Some(&policy))
            .unwrap()
            .unwrap() as usize;
        assert!(gray_limit < colour_peak, "{gray_limit} vs {colour_peak}");
        let kept = prepare_gray_switch(&gray_png, gray_limit, &policy).expect("gray fits the gray model");
        assert_eq!((kept.width, kept.height), (200, 100));
        let message = prepare_gray_switch(&colour_png, gray_limit, &policy)
            .err()
            .expect("a colour raster is charged the colour model, which the gray budget cannot hold")
            .to_string();
        assert!(
            message.contains(&format!(
                "exceeds security_limits.max_content_size ({gray_limit} bytes)"
            )),
            "{message}"
        );
    }

    /// A colour JPEG whose dimensions match no standard page, so no source DPI is known for it.
    fn unknown_dpi_jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x * 7 % 256) as u8, (y * 11 % 256) as u8, ((x + y) * 5 % 256) as u8])
        });
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Jpeg).unwrap();
        let bytes = encoded.into_inner();
        assert_eq!(
            crate::extraction::image::resolve_known_source_dpi(None, &bytes, width, height),
            None
        );
        bytes
    }

    /// The config the standalone sparse retry hands the processor, under `max_content_size`.
    fn sparse_retry_config(max_content_size: usize) -> TesseractConfig {
        TesseractConfig {
            preprocessing: Some(ImagePreprocessingConfig {
                deskew: false,
                contrast_enhance: true,
                binarization_method: "none".into(),
                ..Default::default()
            }),
            security_limits: Some(SecurityLimits {
                max_content_size,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn sparse_retry_preparation_fails(bytes: &[u8], config: &TesseractConfig) -> bool {
        let limits = config.security_limits.clone().unwrap();
        prepare_with_dpi_policy(bytes, &limits, config, None, false, true).is_err()
    }

    #[test]
    fn header_precheck_claims_failure_only_where_unknown_dpi_jpeg_preparation_fails() {
        use crate::ocr::tesseract_backend::unknown_dpi_jpeg_preparation_fails;

        let (width, height) = (300, 100);
        let bytes = unknown_dpi_jpeg(width, height);
        let pixels = u64::from(width * height);
        let encoded = bytes.len() as u64;
        let full_decode_limit = (3 * pixels + encoded) as usize;

        // The precheck exists to skip a retry that would only decode to be refused, so an over-claim
        // silently keeps a worse read. Sweep across the boundary it names -- the full-size decode --
        // and hold it to preparation's actual outcome instead of to a second copy of its arithmetic.
        let step = (full_decode_limit / 64).max(1);
        let mut claimed = 0usize;
        let mut limit = step;
        while limit <= full_decode_limit * 4 {
            let config = sparse_retry_config(limit);
            let claims_failure = unknown_dpi_jpeg_preparation_fails(&bytes, &config);
            assert!(
                !claims_failure || sparse_retry_preparation_fails(&bytes, &config),
                "the precheck claims a failure where preparation succeeds at limit {limit}"
            );
            claimed += usize::from(claims_failure);
            limit += step;
        }
        assert!(claimed > 0, "the sweep never reached a limit the precheck refuses");

        let config = sparse_retry_config(SecurityLimits::default().max_content_size);
        assert!(
            !sparse_retry_preparation_fails(&bytes, &config),
            "the fixture prepares under the default limit"
        );

        let known_dpi = TesseractConfig {
            source_dpi: Some(150.0),
            ..config.clone()
        };
        assert!(!unknown_dpi_jpeg_preparation_fails(&bytes, &known_dpi));
        let mut no_estimate = config.clone();
        no_estimate.preprocessing.as_mut().unwrap().target_dpi = 72;
        assert!(!unknown_dpi_jpeg_preparation_fails(&bytes, &no_estimate));
        let raw = TesseractConfig {
            preprocessing: None,
            ..config.clone()
        };
        assert!(!unknown_dpi_jpeg_preparation_fails(&bytes, &raw));
        assert!(!unknown_dpi_jpeg_preparation_fails(
            &png_fixture([0, 0, 0], true),
            &config
        ));
    }

    fn textured_raster(width: u32, height: u32) -> image::RgbImage {
        image::RgbImage::from_fn(width, height, |x, y| {
            let band = ((x / 7 + y / 5) % 2) as u8;
            image::Rgb([40 + band * 150, 60 + band * 120, (x.wrapping_mul(y) % 251) as u8])
        })
    }

    fn encode_png(image: &image::RgbImage) -> Vec<u8> {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        encoded.into_inner()
    }

    fn prepare_raw(
        image: &image::RgbImage,
        config: &TesseractConfig,
        images: Option<&ImageExtractionConfig>,
        budget: usize,
    ) -> crate::Result<PreparedOcrImage> {
        prepare_source(
            (
                &[],
                Some(RgbPixels {
                    pixels: image.as_raw(),
                    width: image.width(),
                    height: image.height(),
                }),
            ),
            &SecurityLimits {
                max_content_size: budget,
                ..Default::default()
            },
            config,
            images,
            false,
            false,
        )
    }

    fn prepare_png(
        image: &image::RgbImage,
        config: &TesseractConfig,
        images: Option<&ImageExtractionConfig>,
        budget: usize,
    ) -> crate::Result<PreparedOcrImage> {
        prepare_with_dpi_policy(
            &encode_png(image),
            &SecurityLimits {
                max_content_size: budget,
                ..Default::default()
            },
            config,
            images,
            false,
            false,
        )
    }

    fn equivalence_configs() -> Vec<(&'static str, TesseractConfig)> {
        vec![
            ("default", TesseractConfig::default()),
            (
                "known_dpi_upscale",
                TesseractConfig {
                    source_dpi: Some(100.0),
                    preprocessing: Some(contrast_policy()),
                    ..Default::default()
                },
            ),
            (
                "known_dpi_no_resize",
                TesseractConfig {
                    source_dpi: Some(300.0),
                    preprocessing: Some(contrast_policy()),
                    ..Default::default()
                },
            ),
        ]
    }

    /// A raw RGB page must prepare to exactly the raster, resolution and metadata the PNG it replaces
    /// prepares to: skipping the encode may not change what Tesseract reads.
    #[test]
    fn raw_rgb_prepares_identically_to_its_png() {
        let image = textured_raster(240, 160);
        let images = ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            ..Default::default()
        };
        for (name, config) in equivalence_configs() {
            let budget = SecurityLimits::default().max_content_size;
            let raw = prepare_raw(&image, &config, Some(&images), budget).expect(name);
            let png = prepare_png(&image, &config, Some(&images), budget).expect(name);
            assert_eq!((raw.width, raw.height), (png.width, png.height), "{name}: dimensions");
            assert_eq!(raw.source_dpi, png.source_dpi, "{name}: source dpi");
            assert_eq!(
                raw.apply_pix_preprocessing, png.apply_pix_preprocessing,
                "{name}: preprocessing"
            );
            assert_eq!(raw.data, png.data, "{name}: pixels");
            assert_eq!(
                format!("{:?}", raw.image_preprocessing),
                format!("{:?}", png.image_preprocessing),
                "{name}: preprocessing metadata"
            );
        }
    }

    /// The raw route may never refuse a page the PNG it replaces admits (that is what lost words on
    /// real scans), and it still refuses a page whose working copy cannot fit the budget.
    #[test]
    fn raw_rgb_never_refuses_a_page_its_png_admits_under_a_tight_budget() {
        let image = textured_raster(200, 100);
        let config = TesseractConfig {
            source_dpi: Some(100.0),
            preprocessing: Some(contrast_policy()),
            ..Default::default()
        };
        let images = ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            ..Default::default()
        };
        let pixels = image.as_raw().len();
        let mut png_admitted = 0;
        for budget in (1..=40).map(|step| step * pixels / 2) {
            let raw = prepare_raw(&image, &config, Some(&images), budget);
            let png = prepare_png(&image, &config, Some(&images), budget);
            if png.is_ok() {
                png_admitted += 1;
                assert!(raw.is_ok(), "budget {budget}: raw refused a page its PNG admits");
            }
        }
        assert!(png_admitted > 0, "the sweep never admitted the PNG page");
        let ample = SecurityLimits::default().max_content_size;
        assert!(prepare_raw(&image, &config, Some(&images), ample).is_ok());
        assert!(prepare_png(&image, &config, Some(&images), ample).is_ok());
        let error = prepare_raw(&image, &config, Some(&images), pixels - 1)
            .err()
            .expect("a budget below the working copy must refuse the raw page");
        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error}");
    }

    /// A full letter page at 300 DPI is the page the PDF route hands over, and the default limit is
    /// the one every caller starts with: the raw page must be read at least at the resolution of the
    /// PNG it replaces. Charging the caller's whole pixel buffer as retained source beside the working
    /// copy pushed this page over the limit and downscaled it to a fraction of its resolution, which
    /// lost words on every 300 DPI scan.
    #[test]
    fn raw_rgb_letter_page_at_300_dpi_is_read_at_native_size_under_the_default_limit() {
        let image = textured_raster(2550, 3300);
        let budget = SecurityLimits::default().max_content_size;
        let policies = [
            None,
            Some(contrast_policy()),
            Some(ImagePreprocessingConfig {
                target_dpi: 300,
                ..Default::default()
            }),
        ];
        for (index, preprocessing) in policies.into_iter().enumerate() {
            let config = TesseractConfig {
                source_dpi: Some(300.0),
                preprocessing,
                ..Default::default()
            };
            let png = prepare_png(&image, &config, None, budget).expect("the PNG route prepares the page");
            let raw = prepare_raw(&image, &config, None, budget).expect("the raw route prepares the page");
            if index == 0 {
                assert_eq!(
                    (raw.width, raw.height),
                    (2550, 3300),
                    "the page is read at its native size"
                );
            }
            assert!(
                raw.width >= png.width && raw.height >= png.height,
                "policy {index}: the raw page may not be read below its PNG's resolution: {}x{} against {}x{}",
                raw.width,
                raw.height,
                png.width,
                png.height
            );
        }
    }

    #[test]
    fn raw_rgb_with_mismatched_dimensions_is_refused() {
        let image = textured_raster(8, 8);
        let result = prepare_source(
            (
                &[],
                Some(RgbPixels {
                    pixels: &image.as_raw()[..10],
                    width: 8,
                    height: 8,
                }),
            ),
            &SecurityLimits::default(),
            &TesseractConfig::default(),
            None,
            false,
            false,
        );
        assert!(result.is_err());
    }
}
