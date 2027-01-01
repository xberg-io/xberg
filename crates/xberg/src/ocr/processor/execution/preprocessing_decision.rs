//! Which preprocessing a raster gets before recognition, and the raster Tesseract is handed.

use super::log_ci_debug;
use crate::image::normalize_image_dpi_owned;

/// Source resolution assumed when OCR receives the original image unchanged and the caller did
/// not tell us what resolution it really is.
///
/// Only a fallback. `TesseractConfig::source_dpi`, when the caller knows the true value, takes
/// precedence — see [`prepare_decided_ocr_image`].
pub(super) const RAW_IMAGE_SOURCE_DPI: i32 = 72;
/// Source resolution retained when explicit DPI normalization fails.
const PREPROCESSING_FALLBACK_SOURCE_DPI: i32 = 300;
/// Pixel stride used by phase-sensitive classifier regression fixtures.
#[cfg(test)]
pub(super) const DEFAULT_PREPROCESSING_SAMPLE_STRIDE: usize = 4;
/// Minimum normalized mean luminance for automatic document-page preprocessing.
pub(super) const CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD: f64 = 0.90;
/// Normalized luminance of the paper of a plain white page; a paper level above it is never read
/// as ink, so a white page keeps the historical split exactly.
pub(super) const CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD: f64 = 0.90;
/// Minimum summed RGB channel value equivalent to the light-pixel threshold.
pub(super) const CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD: u16 =
    (CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD * RGB_CHANNEL_MAX * RGB_CHANNEL_COUNT as f64).ceil() as u16;
/// Minimum paper-coloured fraction for automatic document-page preprocessing.
pub(super) const CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD: f64 = 0.80;
/// Half-width, in grey levels, of the band below a raster's paper level that is still paper.
///
/// Absorbs glyph anti-aliasing, JPEG blocking and scanner noise: the edge of the paper is not one
/// exact level but a ramp down from the bulk of it.
const CLEAN_PAGE_PAPER_BAND_LEVELS: usize = 12;
/// Share of the lightest pixels taken as the raster's paper level.
///
/// The paper is the bulk of the lightest pixels, not the maximum: one specular spot or a stray
/// bright pixel is not paper, while a page keeps at least this share within its paper level.
const CLEAN_PAGE_PAPER_TOP_SHARE: f64 = 0.15;
/// Darkest normalized luminance a raster's paper bulk may have and still count as paper.
///
/// Lightly tinted and aged paper sits below the 90% near-white level — the #3337 tinted scans are
/// 214,224,238, 88% of the channel range — while a photographed page in shade (75%) and a photo's
/// background both stay below this floor and keep their raw pixels.
const CLEAN_PAGE_MIN_PAPER_LUMINANCE: f64 = 0.80;
/// Minimum separation between background and foreground luminance modes. ~keep
pub(super) const CLEAN_PAGE_MIN_FOREGROUND_CONTRAST: f64 = 0.20;
/// Minimum image fraction required before a lower foreground mode counts as significant. ~keep
const CLEAN_PAGE_DARK_PIXEL_FRACTION_THRESHOLD: f64 = 0.005;
/// Minimum population required for the lower foreground mode on small rasters. ~keep
pub(super) const CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD: usize = 8;
/// Largest share of the raster that ink may cover on a page whose paper level is dominant.
///
/// A page of text inks 1-11% of its pixels; the shaded and graphic controls ink 18% or more, and
/// for those the page mean and the ink colour decide. Reading the paper level from the raster
/// (#3337) makes foreground mean ink on a tinted page, where the old fixed near-white split made
/// the tint itself the foreground, so sparse ink is the tint-independent page signal.
const CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION: f64 = 0.15;
const CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_NUMERATOR: usize = 3;
const CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_DENOMINATOR: usize = 4;
const CLEAN_PAGE_TEXT_COMPONENT_MIN_NARROW_ASPECT_RATIO: usize = 3;
/// Largest spread between the RGB channels of dark ink that still counts as neutral: black, slate, brown-black. ~keep
/// Coloured graphics have ink far above it; scan noise on black stays below it. The photo-title check keeps its own
/// limit: it asks whether a background is near white, not what hue the ink has.
pub(super) const INK_NEUTRAL_CHANNEL_SPREAD: u8 = 40;
/// Maximum value of an 8-bit RGB channel.
pub(super) const RGB_CHANNEL_MAX: f64 = u8::MAX as f64;
/// Number of channels in an RGB pixel.
pub(super) const RGB_CHANNEL_COUNT: usize = 3;

/// The preprocessing that OCR applies to this raster, or `None` when the raster passes through
/// unchanged. The one place that decides it; the default check scans every pixel.
pub(crate) fn ocr_preprocessing_decision<'a>(
    rgb_data: &[u8],
    width: u32,
    height: u32,
    preprocessing: Option<&'a crate::types::ImagePreprocessingConfig>,
    known_full_page_scan: bool,
    tessdata_model: crate::core::config::TessdataModel,
) -> Option<std::borrow::Cow<'a, crate::types::ImagePreprocessingConfig>> {
    match preprocessing {
        Some(preprocessing) => Some(std::borrow::Cow::Borrowed(preprocessing)),
        None if known_full_page_scan => Some(std::borrow::Cow::Owned(known_full_page_scan_preprocessing(
            tessdata_model,
        ))),
        None if should_apply_default_preprocessing(rgb_data, width, height) => {
            Some(std::borrow::Cow::Owned(page_preprocessing(tessdata_model)))
        }
        None => None,
    }
}

/// The preprocessing a page-like raster gets when the caller selected none.
///
/// The best model reads the contrast-enhanced grayscale page better than its Otsu binarization;
/// the fast model does not. Measured with build 1ffe8f20c8, psm 11, deskew off, on the 48 OCR
/// benchmark fixtures both models read under all three policies: best TF1 Otsu .670, no
/// binarization .684, no binarization with contrast .697 (financial_table_1 .863 -> .997,
/// balance_sheet_1 .625 -> .974, ocr_image.* about +.08, docling_scanned .664 -> .701;
/// rtl_hebrew_scanned .880 -> .839); fast Otsu .666, no binarization .665. Of the two unbinarized
/// policies only the contrast one has a native workspace model (`native_image_budget`). ~keep
pub(super) fn page_preprocessing(
    tessdata_model: crate::core::config::TessdataModel,
) -> crate::types::ImagePreprocessingConfig {
    match tessdata_model {
        crate::core::config::TessdataModel::Best => crate::types::ImagePreprocessingConfig {
            binarization_method: "none".into(),
            // Configuration validation rejects deskew without binarization.
            deskew: false,
            contrast_enhance: true,
            ..Default::default()
        },
        crate::core::config::TessdataModel::Fast => Default::default(),
    }
}

/// Whether a known full-page scan read with the fast model and no caller-selected preprocessing is
/// binarized; the best model takes [`page_preprocessing`].
///
/// Measured with build 1ffe8f20c8 on the 12 English OCR benchmark PDFs, explicit Otsu against
/// explicit no binarization (deskew off in both; deskew changed no score): TF1 rose on 8
/// (docling_scanned .667 -> .745, nougat_009 .857 -> .909, nougat_005 .925 -> .953, nougat_012
/// .987 -> .995), fell on nougat_001 (.960 -> .953), and SF1 fell on 6 (docling .156 -> .092,
/// multi_page .079 -> .026). No page property measured (source ppi, paper level, mid-tone
/// share, colour) separates nougat_001 from the gains. Flipping this also needs a native
/// workspace model for unbinarized, uncontrasted preprocessing (`native_image_budget` has
/// none, so such a policy cannot qualify a reduced JPEG or a budgeted upscale) and a
/// `TESSERACT_RESULT_SCHEMA_VERSION` bump. ~keep
const KNOWN_FULL_PAGE_SCAN_BINARIZES: bool = true;

/// The preprocessing a known full-page scan gets when the caller selected none.
pub(super) fn known_full_page_scan_preprocessing(
    tessdata_model: crate::core::config::TessdataModel,
) -> crate::types::ImagePreprocessingConfig {
    if tessdata_model == crate::core::config::TessdataModel::Best {
        return page_preprocessing(tessdata_model);
    }
    if KNOWN_FULL_PAGE_SCAN_BINARIZES {
        return Default::default();
    }
    // Configuration validation rejects deskew without binarization.
    crate::types::ImagePreprocessingConfig {
        binarization_method: "none".into(),
        deskew: false,
        ..Default::default()
    }
}

/// `target_dpi` always comes from the (Tesseract-specific) `preprocessing` config, which takes
/// precedence when explicitly set. The dimension/auto-adjust limits have no home in
/// `ImagePreprocessingConfig`, so they come from the real `ImageExtractionConfig` when the caller
/// has one, instead of being silently defaulted (issue #209).
pub(crate) fn ocr_dpi_config(
    preprocessing: &crate::types::ImagePreprocessingConfig,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> crate::types::ImageDpiConfig {
    crate::types::ImageDpiConfig {
        target_dpi: preprocessing.target_dpi,
        skip_upscale: preprocessing.skip_upscale,
        ..images_config.map(Into::into).unwrap_or_default()
    }
}

pub(super) struct PreparedOcrImage {
    pub(super) data: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) source_dpi: i32,
    pub(super) apply_pix_preprocessing: bool,
    pub(super) raw_ocr_source_frame: Option<crate::types::formats::RawOcrSourceFrame>,
    pub(super) preprocessing: Option<crate::types::ImagePreprocessingConfig>,
    pub(super) image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
    /// The engine chose to binarize a flat digital picture whose pale text that removes.
    pub(super) pale_strokes_lost: bool,
}

/// Prepare the raster Tesseract will recognize, and report the resolution it should be told.
///
/// `known_source_dpi` is the true resolution of `rgb_data` when the caller knows it (the PDF OCR
/// route derives it from the render, and
/// [`resolve_known_source_dpi`](crate::extraction::image::resolve_known_source_dpi) also reads it from PNG
/// density metadata), and `None` when it genuinely does not (raw images handed in by a user).
/// Both branches below honour it: the unpreprocessed branch reports it verbatim instead of the
/// [`RAW_IMAGE_SOURCE_DPI`] assumption, and the preprocessed branch feeds it to DPI normalization
/// so the resize scales from the real resolution.
///
/// `known_full_page_scan` is the PDF OCR route's own scan-detection density check result, when
/// the caller knows it (`TesseractConfig::known_full_page_scan`); `false` for every caller that
/// does not, including bare images handed in by a user. When `true`, the default preprocessing
/// path is taken unconditionally instead of deferring to [`should_apply_default_preprocessing`]'s
/// pixel-brightness heuristic -- a known scan page must not skip the default resample,
/// binarisation and deskew just because shaded table rows or a grey background read as dark
/// (GH#1894). The heuristic remains the only signal for a caller with no scan-detection result of
/// its own.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
    known_full_page_scan: bool,
) -> PreparedOcrImage {
    let preprocessing = ocr_preprocessing_decision(
        &rgb_data,
        width,
        height,
        preprocessing,
        known_full_page_scan,
        crate::core::config::TessdataModel::Fast,
    );
    prepare_decided_ocr_image(
        rgb_data,
        width,
        height,
        preprocessing.as_deref(),
        images_config,
        ci_debug_enabled,
        known_source_dpi,
    )
}

pub(super) fn prepare_decided_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: Option<&crate::types::ImagePreprocessingConfig>,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
) -> PreparedOcrImage {
    let Some(preprocessing) = preprocessing else {
        return PreparedOcrImage {
            data: rgb_data,
            width,
            height,
            // The image is passed through untouched, so its resolution is whatever the caller
            // says it is; 72 remains the assumption only when nobody knows.
            source_dpi: known_source_dpi.map_or(RAW_IMAGE_SOURCE_DPI, |dpi| dpi.round() as i32),
            apply_pix_preprocessing: false,
            raw_ocr_source_frame: None,
            preprocessing: None,
            image_preprocessing: None,
            pale_strokes_lost: false,
        };
    };
    prepare_preprocessed_ocr_image(
        rgb_data,
        width,
        height,
        preprocessing,
        images_config,
        ci_debug_enabled,
        known_source_dpi,
    )
}

/// The channel sum at or above which a pixel of this raster counts as paper, or `None` when the
/// raster holds no paper bulk.
///
/// The paper is the bulk of the lightest pixels ([`CLEAN_PAGE_PAPER_TOP_SHARE`]); its lower edge is
/// the paper/ink split. A plain white page's edge sits at or above the historical
/// [`CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD`], which then remains the split, so white pages keep the
/// exact behaviour they had. A darker paper, a tint for instance, lowers the split until the tint
/// counts as paper while the ink still does not.
pub(super) fn paper_channel_sum_floor(rgb_data: &[u8], pixel_count: usize) -> Option<u16> {
    let mut luminance_histogram = [0usize; u8::MAX as usize + 1];
    for pixel in rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0 {
        let channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
        luminance_histogram[usize::from(((channel_sum + 1) / RGB_CHANNEL_COUNT as u16) as u8)] += 1;
    }

    let top_pixels = (pixel_count as f64 * CLEAN_PAGE_PAPER_TOP_SHARE).ceil() as usize;
    let mut lighter_pixels = 0usize;
    let mut paper_level = None;
    for level in (0..=usize::from(u8::MAX)).rev() {
        lighter_pixels += luminance_histogram[level];
        if lighter_pixels >= top_pixels {
            paper_level = Some(level);
            break;
        }
    }
    let paper_level = paper_level?;
    if (paper_level as f64) < CLEAN_PAGE_MIN_PAPER_LUMINANCE * RGB_CHANNEL_MAX {
        return None;
    }
    let paper_edge = paper_level.saturating_sub(CLEAN_PAGE_PAPER_BAND_LEVELS);
    let paper_edge_sum = u16::try_from(paper_edge).ok()?.saturating_mul(RGB_CHANNEL_COUNT as u16);
    Some(paper_edge_sum.min(CLEAN_PAGE_LIGHT_CHANNEL_SUM_THRESHOLD))
}

/// Classify bright, page-like RGB images that benefit from the default OCR preprocessing path.
///
/// "Page-like" means one dominant paper level covering most of the raster: white for a plain scan,
/// a light tint for a shaded or aged one. The paper level is measured from the raster instead of
/// compared with a fixed near-white value, so a tinted table page still takes the default
/// preprocessing — and with it the glyph-height DPI resample — instead of reaching the backend at
/// its own low resolution with 9 px digits (#3337, following the low-ppi picture case of #2503).
pub(super) fn should_apply_default_preprocessing(rgb_data: &[u8], width: u32, height: u32) -> bool {
    let Some(pixel_count) = (width as usize).checked_mul(height as usize) else {
        return false;
    };
    let Some(expected_len) = pixel_count.checked_mul(RGB_CHANNEL_COUNT) else {
        return false;
    };
    if pixel_count == 0 || rgb_data.len() != expected_len {
        return false;
    }

    let Some(light_channel_floor) = paper_channel_sum_floor(rgb_data, pixel_count) else {
        return false;
    };

    let mut channel_sum = 0u128;
    let mut light_channel_sum = 0u128;
    let mut foreground_channel_sum = 0u128;
    let mut light_pixels = 0usize;
    let mut foreground_pixels = 0usize;
    let mut foreground_histogram = [0usize; 256];
    let mut foreground_by_darkest = [0usize; 256];
    let mut coloured_by_darkest = [0usize; 256];

    for pixel in rgb_data.as_chunks::<RGB_CHANNEL_COUNT>().0 {
        let pixel_channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
        channel_sum += u128::from(pixel_channel_sum);
        if pixel_channel_sum >= light_channel_floor {
            light_channel_sum += u128::from(pixel_channel_sum);
            light_pixels += 1;
        } else {
            foreground_channel_sum += u128::from(pixel_channel_sum);
            foreground_pixels += 1;
            foreground_histogram[((pixel_channel_sum + 1) / RGB_CHANNEL_COUNT as u16) as usize] += 1;
            let darkest = pixel[0].min(pixel[1]).min(pixel[2]);
            let spread = pixel[0].max(pixel[1]).max(pixel[2]) - darkest;
            foreground_by_darkest[usize::from(darkest)] += 1;
            coloured_by_darkest[usize::from(darkest)] += usize::from(spread > INK_NEUTRAL_CHANNEL_SPREAD);
        }
    }
    let pixel_count_f64 = pixel_count as f64;
    let max_pixel_channel_sum = RGB_CHANNEL_MAX * RGB_CHANNEL_COUNT as f64;
    let bright_mean =
        channel_sum as f64 / (pixel_count_f64 * max_pixel_channel_sum) >= CLEAN_PAGE_MEAN_LUMINANCE_THRESHOLD;
    if light_pixels as f64 / pixel_count_f64 < CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD {
        return false;
    }
    if foreground_pixels == 0 {
        return true;
    }

    let background_luminance = light_channel_sum as f64 / (light_pixels as f64 * max_pixel_channel_sum);
    let foreground_luminance = foreground_channel_sum as f64 / (foreground_pixels as f64 * max_pixel_channel_sum);
    let strong_contrast = background_luminance - foreground_luminance >= CLEAN_PAGE_MIN_FOREGROUND_CONTRAST;
    if bright_mean && strong_contrast {
        return true;
    }
    if !bright_mean && !strong_contrast {
        return false;
    }

    // Dense dark glyphs can lower the page mean on a light background. Confirm text structure. ~keep
    let paper_luminance_floor = (light_channel_floor / RGB_CHANNEL_COUNT as u16) as u8;
    let Some((lower_mode_max, ink_pixels)) = ink_split(
        &foreground_histogram,
        foreground_pixels,
        pixel_count,
        bright_mean,
        paper_luminance_floor,
    ) else {
        return false;
    };
    // A dark mean from mostly coloured ink is a graphic, not dense text; it keeps its raw pixels. ~keep
    if !bright_mean && ink_is_coloured(&foreground_by_darkest, &coloured_by_darkest, lower_mode_max) {
        return false;
    }
    lower_mode_has_text_structure(
        rgb_data,
        width as usize,
        height as usize,
        lower_mode_max,
        ink_pixels,
        (!bright_mean).then_some(foreground_pixels),
    )
}

/// The dark-mean lane's ink/shading split: the highest foreground luminance that is ink, and the
/// number of pixels the split covers.
///
/// The lower mode separates ink from pale shading *inside* the foreground. A tinted page has no
/// shading — its paper is no longer foreground (#3337) — so the whole foreground is ink, and
/// sparse ink (a heading, a half-filled form, 9 px digits) can miss both the lower mode's share of
/// the page and its population. That substitute arm is bounded by [`CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION`]
/// and by the caller's ink-colour and text-structure checks, so it needs only a minimal ink count.
///
/// The returned count is the population of the mask
/// [`lower_mode_has_text_structure`] builds for this split, not the foreground count: the mask
/// selects foreground pixels by luminance bin, and the bins at the paper edge are narrower.
pub(super) fn ink_split(
    foreground_histogram: &[usize; 256],
    foreground_pixels: usize,
    pixel_count: usize,
    bright_mean: bool,
    paper_luminance_floor: u8,
) -> Option<(u8, usize)> {
    let lower_mode = foreground_lower_mode(foreground_histogram).filter(|(_, lower_mode_pixels)| {
        *lower_mode_pixels >= CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD
            && *lower_mode_pixels as f64 >= CLEAN_PAGE_DARK_PIXEL_FRACTION_THRESHOLD * pixel_count as f64
    });
    if lower_mode.is_some() {
        return lower_mode;
    }
    let sparse_foreground = foreground_pixels as f64 <= CLEAN_PAGE_SPARSE_FOREGROUND_FRACTION * pixel_count as f64;
    if bright_mean || !sparse_foreground {
        return None;
    }
    let ink_pixels: usize = foreground_histogram[..=usize::from(paper_luminance_floor)].iter().sum();
    (ink_pixels >= CLEAN_PAGE_DARK_PIXEL_COUNT_THRESHOLD).then_some((paper_luminance_floor, ink_pixels))
}

/// More than half of the ink is coloured. Ink is every foreground pixel whose darkest channel is in the lower mode.
/// Pure blue text has a channel mean of 85, so the lower mode can leave it out, but its darkest channel is 0, as for
/// black ink. Pale shading keeps a high darkest channel and stays out of the ink. ~keep
fn ink_is_coloured(
    foreground_by_darkest: &[usize; 256],
    coloured_by_darkest: &[usize; 256],
    lower_mode_max: u8,
) -> bool {
    let ink_bins = ..=usize::from(lower_mode_max);
    let ink: usize = foreground_by_darkest[ink_bins].iter().sum();
    let coloured_ink: usize = coloured_by_darkest[ink_bins].iter().sum();
    coloured_ink * 2 > ink
}

/// The lower foreground mode of a raster with a light ground, or `None`.
///
/// The fixed near-white split here is deliberate and is not the paper level
/// [`should_apply_default_preprocessing`] measures. This asks whether a raster has a light ground
/// at all, because the hidden-text-layer check compares OCR words against a visibly light page;
/// the preprocessing decision must also accept tinted paper, which answers `None` here and keeps
/// the hidden-layer route it had.
#[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
pub(crate) fn light_page_foreground_mode(histogram: &[usize; 256]) -> Option<u8> {
    let light_threshold = (CLEAN_PAGE_LIGHT_PIXEL_THRESHOLD * RGB_CHANNEL_MAX).ceil() as usize;
    let light: usize = histogram[light_threshold..].iter().sum();
    let pixels: usize = histogram.iter().sum();
    if (light as f64) < pixels as f64 * CLEAN_PAGE_LIGHT_PIXEL_FRACTION_THRESHOLD {
        return None;
    }
    foreground_lower_mode(histogram).map(|(threshold, _)| threshold)
}

pub(super) fn foreground_lower_mode(histogram: &[usize; 256]) -> Option<(u8, usize)> {
    let total_count: usize = histogram.iter().sum();
    let total_weight: u128 = histogram
        .iter()
        .enumerate()
        .map(|(value, count)| value as u128 * *count as u128)
        .sum();
    let mut lower_count = 0usize;
    let mut lower_weight = 0u128;
    let mut best: Option<(f64, u8, usize, f64, f64)> = None;

    for (threshold, &count) in histogram.iter().enumerate().take(u8::MAX as usize) {
        lower_count += count;
        lower_weight += threshold as u128 * count as u128;
        let upper_count = total_count - lower_count;
        if lower_count == 0 || upper_count == 0 {
            continue;
        }
        let lower_mean = lower_weight as f64 / lower_count as f64;
        let upper_mean = (total_weight - lower_weight) as f64 / upper_count as f64;
        let separation = upper_mean - lower_mean;
        let between_class_variance = lower_count as f64 * upper_count as f64 * separation * separation;
        if best
            .as_ref()
            .is_none_or(|(variance, ..)| between_class_variance > *variance)
        {
            best = Some((
                between_class_variance,
                threshold as u8,
                lower_count,
                lower_mean,
                upper_mean,
            ));
        }
    }

    let (_, threshold, lower_count, lower_mean, upper_mean) = best?;
    ((upper_mean - lower_mean) / RGB_CHANNEL_MAX >= CLEAN_PAGE_MIN_FOREGROUND_CONTRAST)
        .then_some((threshold, lower_count))
}

fn lower_mode_has_text_structure(
    rgb_data: &[u8],
    width: usize,
    height: usize,
    lower_mode_max: u8,
    lower_mode_pixels: usize,
    dense_foreground_pixels: Option<usize>,
) -> bool {
    if width.checked_mul(height) != Some(rgb_data.len() / RGB_CHANNEL_COUNT) {
        return false;
    }
    let lower_mode_mask: Vec<bool> = rgb_data
        .as_chunks::<RGB_CHANNEL_COUNT>()
        .0
        .iter()
        .map(|pixel| {
            let channel_sum = u16::from(pixel[0]) + u16::from(pixel[1]) + u16::from(pixel[2]);
            (channel_sum + 1) / RGB_CHANNEL_COUNT as u16 <= u16::from(lower_mode_max)
        })
        .collect();
    // A filled panel also passes the legacy narrow-glyph exemption. In the new
    // dark-mean lane, open glyph shapes must explain the foreground instead. ~keep
    mask_has_text_structure(
        &lower_mode_mask,
        width,
        height,
        dense_foreground_pixels.unwrap_or(lower_mode_pixels),
        dense_foreground_pixels.is_some(),
    )
}

#[cfg(any(test, all(feature = "pdf", not(target_arch = "wasm32"))))]
pub(crate) fn lower_mode_mask_has_text_structure(
    lower_mode_mask: &[bool],
    width: usize,
    height: usize,
    lower_mode_pixels: usize,
) -> bool {
    mask_has_text_structure(lower_mode_mask, width, height, lower_mode_pixels, false)
}

fn mask_has_text_structure(
    lower_mode_mask: &[bool],
    width: usize,
    height: usize,
    foreground_pixels: usize,
    require_dense_text: bool,
) -> bool {
    let Some(pixel_count) = width.checked_mul(height) else {
        return false;
    };
    if lower_mode_mask.len() != pixel_count {
        return false;
    }

    let mut visited = vec![false; pixel_count];
    let mut component_stack = Vec::new();
    let mut structured_pixels = 0usize;
    let mut largest_structured_component = 0usize;
    for start in 0..pixel_count {
        if !lower_mode_mask[start] || visited[start] {
            continue;
        }
        let component_pixels = structured_component_size(
            lower_mode_mask,
            &mut visited,
            &mut component_stack,
            start,
            (width, height),
            !require_dense_text,
        );
        let Some(total) = structured_pixels.checked_add(component_pixels) else {
            return false;
        };
        structured_pixels = total;
        largest_structured_component = largest_structured_component.max(component_pixels);
    }
    let minimum_pixels = foreground_pixels.div_ceil(2);
    structured_pixels >= minimum_pixels && (!require_dense_text || largest_structured_component < minimum_pixels)
}

fn structured_component_size(
    mask: &[bool],
    visited: &mut [bool],
    stack: &mut Vec<usize>,
    start: usize,
    dimensions: (usize, usize),
    allow_narrow_components: bool,
) -> usize {
    let (width, height) = dimensions;
    stack.clear();
    stack.push(start);
    visited[start] = true;
    let (mut min_x, mut max_x) = (start % width, start % width);
    let (mut min_y, mut max_y) = (start / width, start / width);
    let mut size = 0usize;

    while let Some(index) = stack.pop() {
        let Some(next_size) = size.checked_add(1) else {
            return 0;
        };
        size = next_size;
        let x = index % width;
        let y = index / width;
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        let left = x.checked_sub(1).and_then(|_| index.checked_sub(1));
        let right = x
            .checked_add(1)
            .filter(|next_x| *next_x < width)
            .and_then(|_| index.checked_add(1));
        let above = y.checked_sub(1).and_then(|_| index.checked_sub(width));
        let below = y
            .checked_add(1)
            .filter(|next_y| *next_y < height)
            .and_then(|_| index.checked_add(width));
        let neighbors = [left, right, above, below];
        for neighbor in neighbors.into_iter().flatten() {
            if mask[neighbor] && !visited[neighbor] {
                visited[neighbor] = true;
                stack.push(neighbor);
            }
        }
    }

    if component_is_text_like(size, min_x, max_x, min_y, max_y, allow_narrow_components) {
        size
    } else {
        0
    }
}

fn component_is_text_like(
    size: usize,
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    allow_narrow_components: bool,
) -> bool {
    if min_x >= max_x || min_y >= max_y {
        return false;
    }
    let component_width = max_x - min_x + 1;
    let component_height = max_y - min_y + 1;
    let Some(area) = component_width.checked_mul(component_height) else {
        return false;
    };
    let Some(scaled_size) = size.checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_DENOMINATOR) else {
        return false;
    };
    let Some(maximum_fill) = area.checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MAX_FILL_NUMERATOR) else {
        return false;
    };
    let short_side = component_width.min(component_height);
    let long_side = component_width.max(component_height);
    let is_narrow = short_side
        .checked_mul(CLEAN_PAGE_TEXT_COMPONENT_MIN_NARROW_ASPECT_RATIO)
        .is_some_and(|minimum_long_side| long_side >= minimum_long_side);
    scaled_size <= maximum_fill || (allow_narrow_components && is_narrow)
}

pub(super) fn prepare_preprocessed_ocr_image(
    rgb_data: Vec<u8>,
    width: u32,
    height: u32,
    preprocessing: &crate::types::ImagePreprocessingConfig,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    ci_debug_enabled: bool,
    known_source_dpi: Option<f64>,
) -> PreparedOcrImage {
    let dpi_config = ocr_dpi_config(preprocessing, images_config);
    // `known_source_dpi` is the whole point of this parameter: passing `None` here makes
    // `normalize_image_dpi_owned` guess the resolution from the text size (72 DPI when it finds
    // none), which on a page rendered at 150 inflates the
    // scale factor to `target_dpi / 72` and drives a Letter page into the `max_image_dimension`
    // clamp — 6x the pixels of the correct resize, carrying no more information, and reported to
    // Tesseract as roughly half the raster's real `scan_res`.
    match normalize_image_dpi_owned(rgb_data, width as usize, height as usize, &dpi_config, known_source_dpi) {
        Ok(result) => {
            let normalized_width = result.dimensions.0 as u32;
            let normalized_height = result.dimensions.1 as u32;
            let source_dpi = result.metadata.final_dpi;
            log_ci_debug(ci_debug_enabled, "dpi_normalization", || {
                format!(
                    "original={}x{} normalized={}x{} target_dpi={} final_dpi={} resized={}",
                    width,
                    height,
                    normalized_width,
                    normalized_height,
                    result.metadata.target_dpi,
                    source_dpi,
                    !result.metadata.skipped_resize
                )
            });
            PreparedOcrImage {
                data: result.rgb_data,
                width: normalized_width,
                height: normalized_height,
                source_dpi,
                apply_pix_preprocessing: true,
                raw_ocr_source_frame: None,
                preprocessing: Some(preprocessing.clone()),
                image_preprocessing: Some(result.metadata),
                pale_strokes_lost: false,
            }
        }
        Err((error, data)) => {
            tracing::warn!("DPI normalization failed, using original image: {}", error);
            PreparedOcrImage {
                data,
                width,
                height,
                // The image comes back unresized here, so its resolution is still the source
                // one. The 300 fallback is a guess for when there is nothing better.
                source_dpi: known_source_dpi.map_or(PREPROCESSING_FALLBACK_SOURCE_DPI, |dpi| dpi.round() as i32),
                apply_pix_preprocessing: true,
                raw_ocr_source_frame: None,
                preprocessing: Some(preprocessing.clone()),
                image_preprocessing: None,
                pale_strokes_lost: false,
            }
        }
    }
}
