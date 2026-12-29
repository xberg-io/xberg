use crate::ocr::error::OcrError;
use crate::ocr::shaded_rows::normalize_shaded_rows;
use crate::types::ImagePreprocessingConfig;
use xberg_tesseract::Pix;

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) mod faint_strokes;

pub(crate) const ADAPTIVE_TILE_SIZE: i32 = 32;
const CONTRAST_GAMMA: f32 = 0.5;
const CONTRAST_INPUT_MIN: i32 = 40;
const CONTRAST_INPUT_MAX: i32 = 220;
const DARK_BACKGROUND_MEAN_THRESHOLD: f64 = 100.0;
const DENOISE_KERNEL_SIZE: i32 = 3;
const LIGHT_PIXEL_VALUE_THRESHOLD: u8 = 180;
const MIN_LIGHT_PIXEL_FRACTION_FOR_INVERT: f64 = 0.01;
const POLARITY_SAMPLE_STRIDE: i32 = 4;
const SAUVOLA_FACTOR: f32 = 0.35;
const SAUVOLA_MAX_TILE_DIMENSION: i32 = 512;
const SAUVOLA_WINDOW_HALF_SIZE: i32 = 15;
const UNSHARP_FRACTION: f32 = 0.5;
const UNSHARP_HALF_WIDTH: i32 = 3;
/// Smaller skews are left unrotated: bilinear or shear resampling costs more glyph detail than
/// the tiny angle returns. Matches the pure-Rust deskew floor in `crate::image::deskew`. ~keep
const MIN_DESKEW_DEGREES: f32 = 0.5;

pub(crate) fn should_invert_for_polarity(mean_gray: f64, light_fraction: f64, force_invert: bool) -> bool {
    force_invert
        || (mean_gray < DARK_BACKGROUND_MEAN_THRESHOLD && light_fraction >= MIN_LIGHT_PIXEL_FRACTION_FOR_INVERT)
}

/// Whether `normalize_shaded_rows` was asked for but cannot act.
///
/// ~keep A named predicate rather than an inline condition so the reporting path can be asserted
/// without a real raster, and so the two facts it depends on -- the config combination and the
/// `drop(gray)` in [`preprocess_pix`]'s non-binarized contrast arm -- stay visibly coupled.
pub(crate) fn shaded_row_normalization_is_inert(config: &ImagePreprocessingConfig, binarization_enabled: bool) -> bool {
    config.normalize_shaded_rows && !binarization_enabled && config.contrast_enhance
}

fn validated_binarization(config: &ImagePreprocessingConfig) -> Result<bool, OcrError> {
    crate::core::config_validation::validate_image_preprocessing_config(config).map_err(|error| {
        if let crate::XbergError::Validation { message, .. } = error {
            OcrError::InvalidConfiguration(message)
        } else {
            OcrError::InvalidConfiguration(error.to_string())
        }
    })?;
    let binarization_method = config.binarization_method.to_ascii_lowercase();
    Ok(!matches!(binarization_method.as_str(), "none" | "off"))
}

/// Only non-binarized contrast re-reads the colour source after the grayscale conversion.
fn rereads_colour_source(config: &ImagePreprocessingConfig, binarization_enabled: bool) -> bool {
    !binarization_enabled && config.contrast_enhance
}

pub(crate) fn preprocess_pix(pix: Pix, config: &ImagePreprocessingConfig) -> Result<Pix, OcrError> {
    let binarization_enabled = validated_binarization(config)?;
    let gray = pix
        .to_grayscale()
        .map_err(preprocessing_error("convert to grayscale"))?;
    // Release the colour source before thresholding allocates full-page grayscale tiles and
    // sampling copies, unless the contrast path re-reads it. ~keep
    let contrast_source = if rereads_colour_source(config, binarization_enabled) {
        Some(pix)
    } else {
        drop(pix);
        None
    };
    preprocess_from_gray(gray, contrast_source, config, binarization_enabled)
}

/// [`preprocess_pix`] of `Pix::from_raw_rgb(rgb, width, height)`. A policy that never re-reads the
/// colour source starts from [`Pix::gray_from_raw_rgb`], the same gray raster without the 32 bpp
/// page Pix, so the result is pixel-identical.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn preprocess_rgb(
    rgb: &[u8],
    width: u32,
    height: u32,
    config: &ImagePreprocessingConfig,
) -> Result<Pix, OcrError> {
    let binarization_enabled = validated_binarization(config)?;
    if rereads_colour_source(config, binarization_enabled) {
        let pix = Pix::from_raw_rgb(rgb, width, height).map_err(preprocessing_error("create raster"))?;
        return preprocess_pix(pix, config);
    }
    let gray = Pix::gray_from_raw_rgb(rgb, width, height).map_err(preprocessing_error("convert to grayscale"))?;
    preprocess_from_gray(gray, None, config, binarization_enabled)
}

/// Apply optional pale ink before deskew, retaining the ordinary Otsu raster
/// when the evidence is insufficient or optional work fails. The boolean
/// records a transient failure so the caller can suppress cache publication.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) fn preprocess_rgb_with_faint_strokes(
    rgb: &[u8],
    width: u32,
    height: u32,
    config: &ImagePreprocessingConfig,
    dpi: u32,
) -> Result<(Pix, bool), OcrError> {
    let binarization_enabled = validated_binarization(config)?;
    let gray = Pix::gray_from_raw_rgb(rgb, width, height).map_err(preprocessing_error("convert to grayscale"))?;
    let mask = match gray.grayscale_stats(LIGHT_PIXEL_VALUE_THRESHOLD, POLARITY_SAMPLE_STRIDE) {
        Ok((mean, light_fraction)) if !should_invert_for_polarity(mean, light_fraction, config.invert_colors) => {
            faint_strokes::mask(&gray, dpi)
        }
        Ok(_) => Ok(None),
        Err(_) => Err(()),
    };
    let (mask, mut failed) = match mask {
        Ok(mask) => (mask, false),
        Err(()) => (None, true),
    };
    let Some(mask) = mask else {
        return preprocess_from_gray(gray, None, config, binarization_enabled).map(|pix| (pix, failed));
    };
    let mut before_deskew = config.clone();
    before_deskew.deskew = false;
    let mut binary = preprocess_from_gray(gray, None, &before_deskew, binarization_enabled)?;
    if binary.add_binary_ink_mask(&mask).is_err() {
        failed = true;
    }
    drop(mask);
    Ok((deskew_if_enabled(binary, config.deskew), failed))
}

fn preprocess_from_gray(
    gray: Pix,
    contrast_source: Option<Pix>,
    config: &ImagePreprocessingConfig,
    binarization_enabled: bool,
) -> Result<Pix, OcrError> {
    // ~keep normalize_shaded_rows only touches `gray`; the `contrast_enhance` path with
    // binarization disabled below reconverts from the original `pix` and does not see it
    // (GH#1785 scope: the fix targets the binarized path, which is the config default).
    // GH#1837: that combination made the option silently inert, so say so rather than letting a
    // caller believe their request took effect. The work stays skipped -- running it would change
    // the output of a config combination nothing has measured.
    if shaded_row_normalization_is_inert(config, binarization_enabled) {
        tracing::warn!(
            binarization_method = %config.binarization_method,
            "normalize_shaded_rows was requested but has no effect: with binarization disabled and \
             contrast_enhance on, the non-binarized contrast path re-reads the original image and \
             discards the per-band normalization"
        );
    }
    let gray = if config.normalize_shaded_rows {
        apply_optional(gray, "normalize shaded rows", normalize_shaded_rows)
    } else {
        gray
    };
    let polarity_stats = gray
        .grayscale_stats(LIGHT_PIXEL_VALUE_THRESHOLD, POLARITY_SAMPLE_STRIDE)
        .ok();
    let should_invert = match polarity_stats {
        Some((mean, light_fraction)) => should_invert_for_polarity(mean, light_fraction, config.invert_colors),
        None => config.invert_colors,
    };

    let mut processed = if binarization_enabled && should_invert {
        gray.invert().map_err(preprocessing_error("invert colors"))?
    } else if binarization_enabled {
        gray
    } else if let Some(pix) = contrast_source {
        drop(gray);
        enhance_non_binarized(pix, should_invert)?
    } else if should_invert {
        gray.invert().map_err(preprocessing_error("invert colors"))?
    } else {
        gray
    };
    if config.denoise {
        processed = apply_optional(processed, "denoise", |source| {
            source.median_filter(DENOISE_KERNEL_SIZE, DENOISE_KERNEL_SIZE)
        });
    }
    if config.contrast_enhance && binarization_enabled {
        processed = apply_optional(processed, "enhance contrast", enhance_contrast);
    }

    if binarization_enabled {
        processed = apply_optional(processed, "binarize", |source| {
            binarize(source, &config.binarization_method)
        });
    }
    Ok(deskew_if_enabled(processed, config.deskew))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
/// Whether every pixel of packed RGB has equal channels, i.e. the raster carries only gray.
pub(crate) fn rgb_is_gray(rgb: &[u8]) -> bool {
    rgb.as_chunks::<3>()
        .0
        .iter()
        .all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2])
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
/// Give the three channels of every pixel of packed RGB its luminance, with the weights Leptonica uses.
pub(crate) fn rgb_to_gray_in_place(rgb: &mut [u8]) {
    for pixel in rgb.as_chunks_mut::<3>().0 {
        let [red, green, blue] = pixel.map(u16::from);
        *pixel = [((3 * red + 5 * green + 2 * blue + 5) / 10) as u8; 3];
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
/// [`preprocess_pix`] for the non-binarized contrast policy on a gray `rgb` raster, without a 32-bit Pix:
/// the plane becomes an 8-bit Pix and `rgb` is freed before background normalization and sharpening.
/// For equal channels the colour path's per-channel normalization and sharpening are the same operation on
/// each channel, so the result is pixel-identical. Until the 8-bit Pix exists `rgb` is untouched and an
/// error leaves the caller its raw fallback; afterwards every step keeps the best Pix already built.
pub(crate) fn preprocess_gray_contrast(
    rgb: &mut Vec<u8>,
    width: u32,
    height: u32,
    config: &ImagePreprocessingConfig,
) -> Result<Pix, OcrError> {
    crate::core::config_validation::validate_image_preprocessing_config(config)
        .map_err(|error| OcrError::InvalidConfiguration(error.to_string()))?;
    let plane: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|pixel| pixel[0]).collect();
    let gray = Pix::from_grayscale_bytes(&plane, width, height).map_err(preprocessing_error("create gray raster"))?;
    drop(plane);
    drop(std::mem::take(rgb));
    Ok(enhance_gray_contrast(gray, config.invert_colors))
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn enhance_gray_contrast(gray: Pix, invert_colors: bool) -> Pix {
    let should_invert = match gray.grayscale_stats(LIGHT_PIXEL_VALUE_THRESHOLD, POLARITY_SAMPLE_STRIDE) {
        Ok((mean, light_fraction)) => should_invert_for_polarity(mean, light_fraction, invert_colors),
        Err(_) => invert_colors,
    };
    enhance_gray_steps(gray, should_invert, Pix::background_normalize, |pix| {
        pix.unsharp_mask(UNSHARP_HALF_WIDTH, UNSHARP_FRACTION)
    })
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn enhance_gray_steps(
    gray: Pix,
    invert: bool,
    normalize: impl FnOnce(&Pix) -> xberg_tesseract::Result<Pix>,
    sharpen: impl FnOnce(&Pix) -> xberg_tesseract::Result<Pix>,
) -> Pix {
    let source = if invert {
        apply_optional(gray, "invert colors", Pix::invert)
    } else {
        gray
    };
    let normalized = apply_optional(source, "normalize background", normalize);
    apply_optional(normalized, "sharpen", sharpen)
}

fn deskew_if_enabled(pix: Pix, enabled: bool) -> Pix {
    if !enabled || pix.depth() != 1 {
        return pix;
    }
    if pix
        .find_skew()
        .is_ok_and(|(angle, _confidence)| angle.abs() < MIN_DESKEW_DEGREES)
    {
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        geometry_evidence::record(true);
        return pix;
    }
    apply_optional(pix, "deskew", |source| {
        let output = source.deskew_with_rotation();
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        geometry_evidence::record(output.as_ref().is_ok_and(|(_, rotated)| !rotated));
        output.map(|(image, _)| image)
    })
}

fn enhance_non_binarized(pix: Pix, invert: bool) -> Result<Pix, OcrError> {
    let source = if invert {
        let inverted = pix.invert().map_err(preprocessing_error("invert colors"))?;
        drop(pix);
        inverted
    } else {
        pix
    };
    let normalized = source
        .background_normalize()
        .map_err(preprocessing_error("normalize background"))?;
    let sharpened = normalized
        .unsharp_mask(UNSHARP_HALF_WIDTH, UNSHARP_FRACTION)
        .map_err(preprocessing_error("sharpen"))?;
    sharpened
        .to_grayscale()
        .map_err(preprocessing_error("convert to grayscale"))
}

fn enhance_contrast(source: &Pix) -> xberg_tesseract::Result<Pix> {
    let normalized = source.background_normalize()?;
    normalized.contrast_stretch(CONTRAST_GAMMA, CONTRAST_INPUT_MIN, CONTRAST_INPUT_MAX)
}

fn binarize(pix: &Pix, method: &str) -> xberg_tesseract::Result<Pix> {
    match method.to_ascii_lowercase().as_str() {
        "otsu" => pix.otsu_threshold(),
        "adaptive" if pix.width().min(pix.height()) >= ADAPTIVE_TILE_SIZE => {
            pix.adaptive_threshold(ADAPTIVE_TILE_SIZE, ADAPTIVE_TILE_SIZE)
        }
        "adaptive" => {
            tracing::warn!(
                requested_binarization_method = "adaptive",
                width = pix.width(),
                height = pix.height(),
                minimum_dimension = ADAPTIVE_TILE_SIZE,
                fallback_binarization_method = "otsu",
                "image too small for adaptive binarization; falling back to Otsu threshold"
            );
            pix.otsu_threshold()
        }
        "sauvola" if pix.width().min(pix.height()) > SAUVOLA_WINDOW_HALF_SIZE * 2 + 2 => {
            let tile_columns = tile_count(pix.width());
            let tile_rows = tile_count(pix.height());
            pix.sauvola_threshold(SAUVOLA_WINDOW_HALF_SIZE, SAUVOLA_FACTOR, tile_columns, tile_rows)
        }
        "sauvola" => {
            tracing::warn!(
                requested_binarization_method = "sauvola",
                width = pix.width(),
                height = pix.height(),
                minimum_dimension = SAUVOLA_WINDOW_HALF_SIZE * 2 + 2,
                fallback_binarization_method = "otsu",
                "image too small for Sauvola binarization; falling back to Otsu threshold"
            );
            pix.otsu_threshold()
        }
        _ => Err(xberg_tesseract::TesseractError::InvalidParameterError),
    }
}

fn tile_count(dimension: i32) -> i32 {
    dimension
        .saturating_add(SAUVOLA_MAX_TILE_DIMENSION - 1)
        .checked_div(SAUVOLA_MAX_TILE_DIMENSION)
        .unwrap_or(1)
        .max(1)
}

fn apply_optional(
    source: Pix,
    operation: &'static str,
    transform: impl FnOnce(&Pix) -> xberg_tesseract::Result<Pix>,
) -> Pix {
    match transform(&source) {
        Ok(transformed) => transformed,
        Err(error) => {
            tracing::warn!(operation, %error, "OCR image preprocessing step failed; retaining prior raster");
            source
        }
    }
}

fn preprocessing_error(operation: &'static str) -> impl FnOnce(xberg_tesseract::TesseractError) -> OcrError {
    move |error| OcrError::ProcessingFailed(format!("Failed to {operation}: {error}"))
}

#[cfg(test)]
mod deskew_tests;

#[cfg(test)]
mod tests;

/// What a read observed about its raster, kept with its cached result so that a hit reports the
/// same facts to the caller as the read that filled the entry.
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct ReadObservations {
    /// One entry per deskew pass: whether it left the raster unrotated.
    pub(crate) deskews: Vec<bool>,
    /// One `(recognized, skipped)` word count per result-iterator walk.
    pub(crate) word_inventories: Vec<(usize, usize)>,
}

#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
impl ReadObservations {
    /// Runs a read and returns what it observed.
    pub(crate) fn recording<T>(read: impl FnOnce() -> T) -> (T, Self) {
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        {
            crate::ocr::preprocessing::geometry_evidence::recording(read)
        }
        #[cfg(not(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
        {
            (read(), Self::default())
        }
    }
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) mod geometry_evidence;

#[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
mod gray_route_tests;
