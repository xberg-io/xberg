use std::io::Cursor;

#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    feature = "qr-codes",
    layout_detection,
    auto_rotate,
    sceptre_ocr,
    feature = "ocr-sceptre-wasm"
))]
use image::ColorType;
use image::{ImageDecoder, ImageFormat, ImageReader};

use crate::error::{Result, XbergError};
use crate::extractors::security::SecurityLimits;

#[derive(Clone, Copy)]
pub(crate) struct ImageDecodeBudget {
    max_decoded_bytes: u64,
}

impl ImageDecodeBudget {
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn from_security_limits(limits: &SecurityLimits) -> Self {
        Self {
            max_decoded_bytes: u64::try_from(limits.max_content_size).unwrap_or(u64::MAX),
        }
    }

    /// Reject an image whose dimensions are degenerate or whose live
    /// image-processing footprint exceeds the budget.
    ///
    /// `decoded_bytes` and the budget are both byte counts. GH#1761: the
    /// pixel count `width * height` used to be compared against the byte
    /// budget as well — different units. It decided nothing, because every
    /// caller passes a byte count at least as large as the pixel count and
    /// the byte clause therefore always rejected first, but it would have
    /// become wrong the moment either side changed. Callers that only have
    /// a byte count to check pass `1, 1` for the dimensions. ~keep
    pub(crate) fn validate(self, width: u32, height: u32, decoded_bytes: u64) -> Result<()> {
        // A backstop for a future widening of the dimension types: with
        // u32 extents widened to u64 the product cannot overflow, since
        // u32::MAX squared is just under u64::MAX. ~keep
        u64::from(width)
            .checked_mul(u64::from(height))
            .ok_or_else(|| image_dimension_error(width, height, decoded_bytes, self.max_decoded_bytes))?;
        if width == 0 || height == 0 || decoded_bytes > self.max_decoded_bytes {
            return Err(image_dimension_error(
                width,
                height,
                decoded_bytes,
                self.max_decoded_bytes,
            ));
        }
        Ok(())
    }
}

pub(crate) fn image_dimension_error(width: u32, height: u32, live_bytes: u64, max_decoded_bytes: u64) -> XbergError {
    XbergError::Validation {
        message: format!(
            "Image dimensions {width}x{height} require {live_bytes} live image-processing bytes, exceeding or invalid under \
             security_limits.max_content_size ({max_decoded_bytes} bytes)"
        ),
        source: None,
    }
}

pub(crate) fn decoded_byte_count(width: u32, height: u32, bytes_per_pixel: u64) -> Result<u64> {
    u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel))
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, u64::MAX))
}

fn image_decode_limits(budget: ImageDecodeBudget) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(budget.max_decoded_bytes);
    limits
}

#[derive(Clone, Copy)]
struct StandardImageProbe {
    width: u32,
    height: u32,
    format: ImageFormat,
    #[cfg(any(
        test,
        feature = "ocr",
        feature = "ocr-wasm",
        feature = "ocr-pipeline",
        feature = "qr-codes",
        layout_detection,
        auto_rotate,
        sceptre_ocr,
        feature = "ocr-sceptre-wasm"
    ))]
    color_type: ColorType,
    decoded_bytes: u64,
    #[cfg(any(feature = "image-encode", all(feature = "heuristics", feature = "pdf")))]
    orientation: image::metadata::Orientation,
}

fn map_image_decode_error(error: image::ImageError) -> XbergError {
    if matches!(error, image::ImageError::Limits(_)) {
        XbergError::Validation {
            message: format!("Image exceeds security_limits.max_content_size while decoding: {error}"),
            source: Some(Box::new(error)),
        }
    } else {
        XbergError::parsing(format!("Failed to decode image: {error}"))
    }
}

fn probe_standard_image(
    bytes: &[u8],
    budget: ImageDecodeBudget,
    format: Option<ImageFormat>,
) -> Result<StandardImageProbe> {
    probe_standard_image_with_decoder_budget(bytes, budget, format, budget)
}

fn probe_standard_image_with_decoder_budget(
    bytes: &[u8],
    budget: ImageDecodeBudget,
    format: Option<ImageFormat>,
    decoder_budget: ImageDecodeBudget,
) -> Result<StandardImageProbe> {
    let encoded_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    budget.validate(1, 1, encoded_bytes)?;
    let mut reader = match format {
        Some(format) => ImageReader::with_format(Cursor::new(bytes), format),
        None => ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| XbergError::parsing(format!("Failed to read image format: {error}")))?,
    };
    let format = reader
        .format()
        .ok_or_else(|| XbergError::parsing("Could not determine image format".to_string()))?;
    reader.limits(image_decode_limits(decoder_budget));
    #[cfg_attr(
        not(any(feature = "image-encode", all(feature = "heuristics", feature = "pdf"))),
        allow(unused_mut)
    )]
    let mut decoder = reader.into_decoder().map_err(map_image_decode_error)?;
    let (width, height) = decoder.dimensions();
    let decoded_bytes = decoder.total_bytes();
    budget.validate(width, height, decoded_bytes)?;
    Ok(StandardImageProbe {
        width,
        height,
        format,
        #[cfg(any(
            test,
            feature = "ocr",
            feature = "ocr-wasm",
            feature = "ocr-pipeline",
            feature = "qr-codes",
            layout_detection,
            auto_rotate,
            sceptre_ocr,
            feature = "ocr-sceptre-wasm"
        ))]
        color_type: decoder.color_type(),
        decoded_bytes,
        // A tag that cannot be read leaves the pixels as stored. ~keep
        #[cfg(any(feature = "image-encode", all(feature = "heuristics", feature = "pdf")))]
        orientation: decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms),
    })
}

pub(crate) fn probe_standard_image_with_security_limits(
    bytes: &[u8],
    limits: &SecurityLimits,
) -> Result<(u32, u32, image::ImageFormat)> {
    let probe = probe_standard_image(bytes, ImageDecodeBudget::from_security_limits(limits), None)?;
    Ok((probe.width, probe.height, probe.format))
}

/// The header of an image whose decode [`decode_standard_image_with_security_limits`] would admit.
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn admit_standard_image_decode(bytes: &[u8], limits: &SecurityLimits) -> Result<(u32, u32, ImageFormat)> {
    let budget = ImageDecodeBudget::from_security_limits(limits);
    let probe = probe_standard_image(bytes, budget, None)?;
    validate_standard_decode_peak(u64::try_from(bytes.len()).unwrap_or(u64::MAX), budget, probe)?;
    Ok((probe.width, probe.height, probe.format))
}

#[cfg(any(
    all(feature = "liter-llm", not(target_arch = "wasm32")),
    feature = "ocr-candle-trocr",
    feature = "ocr-candle-paddleocr-vl",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-glm", feature = "ocr-candle-deepseek")
    )
))]
pub(crate) fn probe_standard_image_with_default_security_limits(
    bytes: &[u8],
) -> Result<(u32, u32, image::ImageFormat)> {
    probe_standard_image_with_security_limits(bytes, &SecurityLimits::default())
}

/// Whether `bytes` is a TIFF with a second image directory, for builds without the frame reader
/// of the `ocr` feature.
#[cfg(any(test, all(feature = "heuristics", feature = "pdf", not(feature = "ocr"))))]
pub(crate) fn tiff_has_more_frames(bytes: &[u8]) -> bool {
    let (big_endian, big_tiff) = match bytes.get(..4) {
        Some(b"II*\0") => (false, false),
        Some(b"MM\0*") => (true, false),
        Some(b"II+\0") => (false, true),
        Some(b"MM\0+") => (true, true),
        _ => return false,
    };
    // Where the first directory link is, then the widths of a link, of an entry count and of an entry.
    let (header_link, link, count, entry) = if big_tiff { (8, 8, 8, 20) } else { (4, 4, 2, 12) };
    let read = |at: u64, len: usize| -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let raw = bytes.get(at..at.checked_add(len)?)?;
        Some(raw.iter().enumerate().fold(0, |value, (index, byte)| {
            let shift = if big_endian { len - 1 - index } else { index } * 8;
            value | (u64::from(*byte) << shift)
        }))
    };
    let next = read(header_link, link).and_then(|directory| {
        let entries = read(directory, count)?;
        let past_entries = entries.checked_mul(entry)?.checked_add(count as u64)?;
        read(directory.checked_add(past_entries)?, link)
    });
    next.is_some_and(|next| next != 0)
}

/// The image turned as its EXIF orientation says, for pixels that are encoded again and so lose
/// the tag. `format` of `None` is read from the bytes.
#[cfg(any(feature = "image-encode", all(feature = "heuristics", feature = "pdf")))]
pub(crate) fn decode_upright_image(
    bytes: &[u8],
    limits: &SecurityLimits,
    format: Option<ImageFormat>,
) -> Result<image::DynamicImage> {
    let mut image = decode_standard_image(bytes, limits, format)?;
    let budget = ImageDecodeBudget::from_security_limits(limits);
    let orientation = probe_standard_image(bytes, budget, format)?.orientation;
    if orientation != image::metadata::Orientation::NoTransforms {
        // Turning the image may hold a second copy of its pixels. ~keep
        validate_dynamic_image_additional_live_bytes(&image, limits, u64::from(image.color().bytes_per_pixel()), 0)?;
        image.apply_orientation(orientation);
    }
    Ok(image)
}

// Every caller outside tests is OCR code, so the definition is dead code in a build without it
// (e.g. CI's `--no-default-features --features layout-detection-tract`, which denies warnings). `test`
// keeps `decode_for_encode_under_test` compiling. ~keep
#[cfg(any(test, feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn decode_standard_image_with_security_limits(
    bytes: &[u8],
    limits: &SecurityLimits,
) -> Result<image::DynamicImage> {
    decode_standard_image(bytes, limits, None)
}

// Same reasoning as `decode_standard_image_with_security_limits` above; this one is additionally
// reached from `clone_dynamic_image_to_rgb8_with_security_limits`, whose own gate
// (`layout-detection` + `pdf` + `ocr`/`ocr-wasm`) is already covered by the `pdf` arm here. ~keep
#[cfg(any(
    test,
    feature = "image-encode",
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline"
))]
pub(crate) fn validate_dynamic_image_additional_live_bytes(
    image: &image::DynamicImage,
    limits: &SecurityLimits,
    additional_bytes_per_pixel: u64,
    fixed_additional_bytes: u64,
) -> Result<()> {
    let width = image.width();
    let height = image.height();
    let live_bytes =
        u64::try_from(image.as_bytes().len()).map_err(|_| image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    let additional_bytes = decoded_byte_count(width, height, additional_bytes_per_pixel)?
        .checked_add(fixed_additional_bytes)
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    validate_image_live_bytes(width, height, live_bytes, additional_bytes, limits)
}

// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
pub(crate) fn validate_image_live_bytes(
    width: u32,
    height: u32,
    current_live_bytes: u64,
    additional_live_bytes: u64,
    limits: &SecurityLimits,
) -> Result<()> {
    let peak_bytes = current_live_bytes
        .checked_add(additional_live_bytes)
        .ok_or_else(|| image_dimension_error(width, height, u64::MAX, u64::MAX))?;
    ImageDecodeBudget::from_security_limits(limits).validate(width, height, peak_bytes)
}

#[cfg(all(
    feature = "layout-detection",
    feature = "pdf",
    any(feature = "ocr", feature = "ocr-wasm")
))]
pub(crate) fn clone_dynamic_image_to_rgb8_with_security_limits(
    image: &image::DynamicImage,
    limits: &SecurityLimits,
) -> Result<image::RgbImage> {
    validate_dynamic_image_additional_live_bytes(image, limits, u64::from(ColorType::Rgb8.bytes_per_pixel()), 0)?;
    Ok(image.to_rgb8())
}

// Private helper behind both public decode wrappers, so it is live exactly when either is. ~keep
#[cfg(any(
    test,
    feature = "image-encode",
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline"
))]
fn decode_standard_image(
    bytes: &[u8],
    limits: &SecurityLimits,
    format: Option<ImageFormat>,
) -> Result<image::DynamicImage> {
    let budget = ImageDecodeBudget::from_security_limits(limits);
    let probe = probe_standard_image(bytes, budget, format)?;
    validate_standard_decode_peak(u64::try_from(bytes.len()).unwrap_or(u64::MAX), budget, probe)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), probe.format);
    reader.limits(image_decode_limits(budget));
    reader.decode().map_err(map_image_decode_error)
}

#[cfg(any(
    test,
    feature = "image-encode",
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline"
))]
fn validate_standard_decode_peak(
    encoded_bytes: u64,
    budget: ImageDecodeBudget,
    probe: StandardImageProbe,
) -> Result<()> {
    let peak_bytes = probe
        .decoded_bytes
        .checked_add(encoded_bytes)
        .ok_or_else(|| image_dimension_error(probe.width, probe.height, u64::MAX, u64::MAX))?;
    budget.validate(probe.width, probe.height, peak_bytes)
}

#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    feature = "qr-codes",
    layout_detection,
    auto_rotate,
    sceptre_ocr,
    feature = "ocr-sceptre-wasm"
))]
fn conversion_peak_bytes(
    probe: StandardImageProbe,
    target: ColorType,
    encoded_live_bytes: u64,
    additional_live_bytes: u64,
) -> Result<u64> {
    let target_bytes = decoded_byte_count(probe.width, probe.height, u64::from(target.bytes_per_pixel()))?;
    let conversion_peak = if probe.color_type == target {
        target_bytes
    } else {
        probe
            .decoded_bytes
            .checked_add(target_bytes)
            .ok_or_else(|| image_dimension_error(probe.width, probe.height, u64::MAX, u64::MAX))?
    };
    let post_conversion_peak = target_bytes
        .checked_add(additional_live_bytes)
        .ok_or_else(|| image_dimension_error(probe.width, probe.height, u64::MAX, u64::MAX))?;
    conversion_peak
        .max(post_conversion_peak)
        .checked_add(encoded_live_bytes)
        .ok_or_else(|| image_dimension_error(probe.width, probe.height, u64::MAX, u64::MAX))
}

#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    layout_detection,
    auto_rotate,
    sceptre_ocr,
    feature = "ocr-sceptre-wasm"
))]
fn decode_standard_rgb8(bytes: &[u8], limits: &SecurityLimits, additional_live_bytes: u64) -> Result<image::RgbImage> {
    let budget = ImageDecodeBudget::from_security_limits(limits);
    let probe = probe_standard_image(bytes, budget, None)?;
    validate_standard_rgb8_peak(
        u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        budget,
        probe,
        additional_live_bytes,
    )?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), probe.format);
    reader.limits(image_decode_limits(budget));
    reader
        .decode()
        .map_err(map_image_decode_error)
        .map(image::DynamicImage::into_rgb8)
}

#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    layout_detection,
    auto_rotate,
    sceptre_ocr,
    feature = "ocr-sceptre-wasm"
))]
fn validate_standard_rgb8_peak(
    encoded_live_bytes: u64,
    budget: ImageDecodeBudget,
    probe: StandardImageProbe,
    additional_live_bytes: u64,
) -> Result<()> {
    let peak_bytes = conversion_peak_bytes(probe, ColorType::Rgb8, encoded_live_bytes, additional_live_bytes)?;
    budget.validate(probe.width, probe.height, peak_bytes)
}

#[cfg(any(
    feature = "ocr-candle-paddleocr-vl",
    feature = "ocr-candle-trocr",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
pub(crate) struct PreparedCandleImageDecode<'a> {
    bytes: &'a [u8],
    probe: StandardImageProbe,
    decoder_budget: ImageDecodeBudget,
}

#[cfg(any(
    feature = "ocr-candle-paddleocr-vl",
    feature = "ocr-candle-trocr",
    all(
        not(target_arch = "wasm32"),
        any(feature = "ocr-candle-deepseek", feature = "ocr-candle-glm")
    )
))]
impl<'a> PreparedCandleImageDecode<'a> {
    pub(crate) fn new(bytes: &'a [u8], limits: &SecurityLimits, convert_to_rgb8: bool) -> Result<Self> {
        let budget = ImageDecodeBudget::from_security_limits(limits);
        let format = image::guess_format(bytes).ok();
        let encoded_bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        // image's JPEG decoder retains its own copy of the entire encoded buffer. ~keep
        let encoded_live_bytes = if format == Some(ImageFormat::Jpeg) {
            encoded_bytes
                .checked_mul(2)
                .ok_or_else(|| image_dimension_error(1, 1, u64::MAX, budget.max_decoded_bytes))?
        } else {
            encoded_bytes
        };
        budget.validate(1, 1, encoded_live_bytes)?;
        let decoder_budget = ImageDecodeBudget {
            max_decoded_bytes: budget.max_decoded_bytes - encoded_live_bytes,
        };
        let probe = probe_standard_image_with_decoder_budget(bytes, budget, format, decoder_budget)?;
        if convert_to_rgb8 {
            validate_standard_rgb8_peak(encoded_live_bytes, budget, probe, 0)?;
        } else {
            validate_standard_decode_peak(encoded_live_bytes, budget, probe)?;
        }
        Ok(Self {
            bytes,
            probe,
            decoder_budget,
        })
    }

    #[cfg(feature = "ocr-candle-trocr")]
    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (self.probe.width, self.probe.height)
    }

    #[cfg(any(
        feature = "ocr-candle-trocr",
        all(feature = "ocr-candle-deepseek", not(target_arch = "wasm32"))
    ))]
    pub(crate) fn validate_preprocessing_peak(
        &self,
        limits: &SecurityLimits,
        working_bytes: impl FnOnce(u32, u32, u8) -> Option<u64>,
    ) -> Result<()> {
        let probe = self.probe;
        let budget = ImageDecodeBudget::from_security_limits(limits);
        let peak = working_bytes(probe.width, probe.height, probe.color_type.bytes_per_pixel())
            .and_then(|working| working.checked_add(probe.decoded_bytes))
            .and_then(|live| live.checked_add(u64::try_from(self.bytes.len()).ok()?))
            .ok_or_else(|| image_dimension_error(probe.width, probe.height, u64::MAX, budget.max_decoded_bytes))?;
        budget.validate(probe.width, probe.height, peak)
    }

    pub(crate) fn decode(self) -> Result<image::DynamicImage> {
        let limits = image_decode_limits(self.decoder_budget);
        let mut reader = ImageReader::with_format(Cursor::new(self.bytes), self.probe.format);
        reader.limits(limits);
        reader.decode().map_err(map_image_decode_error)
    }
}

#[cfg(any(
    test,
    feature = "ocr",
    feature = "ocr-wasm",
    feature = "ocr-pipeline",
    layout_detection,
    auto_rotate,
    sceptre_ocr,
    feature = "ocr-sceptre-wasm"
))]
pub(crate) fn decode_standard_rgb8_with_security_limits(
    bytes: &[u8],
    limits: &SecurityLimits,
) -> Result<image::RgbImage> {
    decode_standard_rgb8(bytes, limits, 0)
}

#[cfg(any(layout_detection, auto_rotate, sceptre_ocr, feature = "ocr-sceptre-wasm"))]
pub(crate) fn decode_standard_rgb8_with_default_security_limits(bytes: &[u8]) -> Result<image::RgbImage> {
    decode_standard_rgb8_with_security_limits(bytes, &SecurityLimits::default())
}

#[cfg(any(
    feature = "ocr",
    feature = "ocr-wasm",
    all(feature = "pdf", any(feature = "ocr-pipeline", feature = "layout-detection"))
))]
pub(crate) fn decode_standard_rgb8_with_additional_live_bytes_and_security_limits(
    bytes: &[u8],
    limits: &SecurityLimits,
    additional_live_bytes: u64,
) -> Result<image::RgbImage> {
    decode_standard_rgb8(bytes, limits, additional_live_bytes)
}

#[cfg(any(
    feature = "qr-codes",
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")),
    test
))]
pub(crate) fn decode_standard_luma8_with_security_limits(
    bytes: &[u8],
    limits: &SecurityLimits,
) -> Result<image::GrayImage> {
    let budget = ImageDecodeBudget::from_security_limits(limits);
    let probe = probe_standard_image(bytes, budget, None)?;
    let encoded_live_bytes =
        u64::try_from(bytes.len()).map_err(|_| image_dimension_error(probe.width, probe.height, u64::MAX, u64::MAX))?;
    let peak_bytes = conversion_peak_bytes(probe, ColorType::L8, encoded_live_bytes, 0)?;
    budget.validate(probe.width, probe.height, peak_bytes)?;
    let mut reader = ImageReader::with_format(Cursor::new(bytes), probe.format);
    reader.limits(image_decode_limits(budget));
    reader
        .decode()
        .map_err(map_image_decode_error)
        .map(image::DynamicImage::into_luma8)
}

/// Decode to RGB8 an image of at most `max_pixels` pixels, refusing a larger one from its header.
///
/// The decoder may allocate four bytes per admitted pixel: the widest 8-bit layout (RGBA8) the
/// caller's former inline decode admitted.
#[cfg(feature = "captioning-onnx")]
pub(crate) fn decode_standard_rgb8_within_pixels(bytes: &[u8], max_pixels: u32) -> Result<image::RgbImage> {
    let budget = ImageDecodeBudget {
        max_decoded_bytes: u64::from(max_pixels).saturating_mul(4),
    };
    let probe = probe_standard_image(bytes, budget, None)?;
    if decoded_byte_count(probe.width, probe.height, 1)? > u64::from(max_pixels) {
        return Err(image_dimension_error(
            probe.width,
            probe.height,
            probe.decoded_bytes,
            budget.max_decoded_bytes,
        ));
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), probe.format);
    reader.limits(image_decode_limits(budget));
    reader
        .decode()
        .map_err(map_image_decode_error)
        .map(image::DynamicImage::into_rgb8)
}

#[cfg(feature = "qr-codes")]
pub(crate) fn decode_standard_luma8_with_default_security_limits(bytes: &[u8]) -> Result<image::GrayImage> {
    decode_standard_luma8_with_security_limits(bytes, &SecurityLimits::default())
}

#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
pub(crate) fn standard_image_is_single_frame(bytes: &[u8], mime_type: &str) -> bool {
    let cursor = Cursor::new(bytes);
    match mime_type {
        "image/png" => image::codecs::png::PngDecoder::new(cursor)
            .and_then(|decoder| decoder.is_apng())
            .is_ok_and(|is_animated| !is_animated),
        "image/webp" => image::codecs::webp::WebPDecoder::new(cursor).is_ok_and(|decoder| !decoder.has_animation()),
        #[cfg(feature = "ocr")]
        "image/tiff" => tiff::decoder::Decoder::new(cursor).is_ok_and(|decoder| !decoder.more_images()),
        _ => false,
    }
}

/// Luma at or above which visible ink would vanish on a white background.
#[cfg(feature = "image-encode")]
const LIGHT_INK_LUMA: u64 = 192;

/// Bytes per pixel [`flatten_alpha`] holds beside its source: an RGBA copy and an RGB result.
#[cfg(feature = "image-encode")]
pub(crate) const FLATTEN_ALPHA_BYTES_PER_PIXEL: u64 = 4 + 3;

/// Alpha at or above which a pixel is visible ink for [`flatten_alpha`].
#[cfg(feature = "image-encode")]
const VISIBLE_ALPHA: u8 = 128;

/// A visible image with fewer than one dark pixel in this many has no dark ink to keep.
#[cfg(feature = "image-encode")]
const DARK_INK_ONE_IN: usize = 500;

/// Background for a content-bearing transparent picture whose visible ink mixes dark and light
/// colours: white hides its light ink and black its dark ink, while a light midtone keeps both
/// readable to an OCR engine that ignores alpha.
#[cfg(all(
    feature = "image-encode",
    any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    )
))]
const MIXED_INK_BACKGROUND: u8 = 152;

/// Composite a transparent image onto a background for a consumer that ignores alpha: white, or
/// black when the visible ink is light and has no dark ink with it. OCR reads dark ink on white;
/// black is only for ink that would vanish on white, so any dark ink among the visible pixels
/// (above [`DARK_INK_ONE_IN`], to ignore a stray pixel) keeps the background white. The share of
/// dark ink is not the test, since a large light interior with a few dark labels in a transparent
/// margin, or dark glyphs in a light halo, are mostly light and still need white. Dropping alpha
/// instead loses a shape that only the alpha channel carries, such as a flat color layer under a
/// soft mask. `None` when every pixel is opaque.
#[cfg(feature = "image-encode")]
pub(crate) fn flatten_alpha(image: &image::DynamicImage) -> Option<image::DynamicImage> {
    if !image.color().has_alpha() {
        return None;
    }
    flatten_rgba(&image.to_rgba8(), image.color().has_color())
}

/// The alpha floor for visible ink: [`VISIBLE_ALPHA`] when any pixel reaches it, otherwise alpha 1
/// so a shape drawn only by faint alpha still counts.
#[cfg(all(
    feature = "image-encode",
    any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    )
))]
fn visible_alpha_floor(rgba: &image::RgbaImage) -> u8 {
    if rgba.pixels().any(|pixel| pixel[3] >= VISIBLE_ALPHA) {
        VISIBLE_ALPHA
    } else {
        1
    }
}

/// Whether the visible pixels all hold one flat colour, so the colour channels carry no content of
/// their own and only the alpha channel shapes the picture. The visibility bar matches
/// [`flatten_rgba`]: pixels at or above [`VISIBLE_ALPHA`] when there are any, otherwise alpha 1,
/// so faint shadows and antialiasing below the bar do not count as colour content.
#[cfg(all(
    feature = "image-encode",
    any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    )
))]
fn visible_pixels_are_one_color(rgba: &image::RgbaImage) -> bool {
    let min_alpha = visible_alpha_floor(rgba);
    let mut ink: Option<[u8; 3]> = None;
    rgba.pixels().filter(|pixel| pixel[3] >= min_alpha).all(|pixel| {
        let color = [pixel[0], pixel[1], pixel[2]];
        *ink.get_or_insert(color) == color
    })
}

/// Whether the fully transparent pixels are mostly light, which means the picture was authored
/// on a light canvas and its stored hidden colour is the page colour rather than filler black.
#[cfg(all(
    feature = "image-encode",
    any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    )
))]
fn hidden_canvas_is_light(rgba: &image::RgbaImage) -> bool {
    let (light, total) = rgba
        .pixels()
        .filter(|pixel| pixel[3] == 0)
        .fold((0usize, 0usize), |(light, total), pixel| {
            let [r, g, b, _] = pixel.0.map(u64::from);
            let is_light = (299 * r + 587 * g + 114 * b) / 1000 >= LIGHT_INK_LUMA;
            (light + usize::from(is_light), total + 1)
        });
    total > 0 && light * 2 > total
}

/// Backgrounds for a content-bearing transparent picture, in the order of its OCR reads. The first one
/// is the canvas of the picture: it contrasts with ink of one polarity, and is
/// [`MIXED_INK_BACKGROUND`] when dark and light ink both appear. That midtone lowers the contrast of
/// both, so only such a picture is also read on white and black. This function alone decides on the
/// canvas and on the number of reads: a canvas that shows all ink needs no other. Transparent pixels of a
/// dark-on-black picture therefore become white, while a picture with light ink keeps it visible.
/// When dark and light ink both appear, a picture whose hidden canvas is light gets white instead,
/// because its opaque white areas are the page background rather than light ink, as in a plot saved
/// with transparent margins. Light ink alone keeps black, since a light hidden canvas must not make
/// light-only labels invisible on white.
#[cfg(all(
    feature = "image-encode",
    any(
        all(feature = "ocr", feature = "tokio-runtime"),
        all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
    )
))]
fn content_backgrounds(rgba: &image::RgbaImage) -> &'static [u8] {
    let min_alpha = visible_alpha_floor(rgba);
    let (dark, light) =
        rgba.pixels()
            .filter(|pixel| pixel[3] >= min_alpha)
            .fold((false, false), |(dark, light), pixel| {
                let [r, g, b, _] = pixel.0.map(u64::from);
                let is_dark = (299 * r + 587 * g + 114 * b) / 1000 < LIGHT_INK_LUMA;
                (dark || is_dark, light || !is_dark)
            });
    match (dark, light) {
        (true, false) => &[u8::MAX],
        (false, true) => &[0],
        (true, true) if hidden_canvas_is_light(rgba) => &[u8::MAX],
        (true, true) => &[MIXED_INK_BACKGROUND, u8::MAX, 0],
        (false, false) => &[u8::MAX],
    }
}

#[cfg(feature = "image-encode")]
fn composite_rgba(rgba: &image::RgbaImage, has_color: bool, background: u16) -> image::DynamicImage {
    let flattened = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0.map(u16::from);
        image::Rgb([r, g, b].map(|channel| ((channel * a + background * (255 - a) + 127) / 255) as u8))
    });
    let flattened = image::DynamicImage::ImageRgb8(flattened);
    if has_color {
        flattened
    } else {
        image::DynamicImage::ImageLuma8(flattened.into_luma8())
    }
}

#[cfg(feature = "image-encode")]
fn flatten_rgba(rgba: &image::RgbaImage, has_color: bool) -> Option<image::DynamicImage> {
    if rgba.pixels().all(|pixel| pixel[3] == u8::MAX) {
        return None;
    }
    let count = |min_alpha: u8| {
        rgba.pixels()
            .filter(|pixel| pixel[3] >= min_alpha)
            .fold((0usize, 0usize), |(dark, visible), pixel| {
                let [r, g, b, _] = pixel.0.map(u64::from);
                (
                    dark + usize::from((299 * r + 587 * g + 114 * b) / 1000 < LIGHT_INK_LUMA),
                    visible + 1,
                )
            })
    };
    // a shape drawn only by faint alpha has no pixel above the visible threshold
    let (dark, visible) = match count(VISIBLE_ALPHA) {
        (_, 0) => count(1),
        counted => counted,
    };
    let background: u16 = if visible > 0 && dark * DARK_INK_ONE_IN < visible {
        0
    } else {
        255
    };
    Some(composite_rgba(rgba, has_color, background))
}

/// The samples of a picture with a pixel that is not opaque, and whether it has colour. `None` for
/// every other picture, and when the picture cannot be decoded within `limits`.
#[cfg(any(
    all(feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
fn transparent_samples(data: &[u8], limits: &SecurityLimits) -> Option<(image::RgbaImage, bool)> {
    let budget = ImageDecodeBudget::from_security_limits(limits);
    if !probe_standard_image(data, budget, None).is_ok_and(|probe| probe.color_type.has_alpha()) {
        return None;
    }
    let decoded = || -> Result<Option<(image::RgbaImage, bool)>> {
        let image = decode_standard_image_with_security_limits(data, limits)?;
        let encoded = u64::try_from(data.len()).unwrap_or(u64::MAX);
        validate_dynamic_image_additional_live_bytes(&image, limits, FLATTEN_ALPHA_BYTES_PER_PIXEL, encoded)?;
        if !image.color().has_alpha() {
            return Ok(None);
        }
        let rgba = image.to_rgba8();
        let opaque = rgba.pixels().all(|pixel| pixel[3] == u8::MAX);
        Ok((!opaque).then(|| (rgba, image.color().has_color())))
    };
    decoded().unwrap_or_else(|error| {
        tracing::debug!(%error, "transparent image could not be decoded for OCR");
        None
    })
}

#[cfg(any(
    all(feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
fn png_for_ocr(flattened: &image::DynamicImage) -> Option<bytes::Bytes> {
    let mut png = Vec::new();
    match flattened.write_to(&mut Cursor::new(&mut png), ImageFormat::Png) {
        Ok(()) => Some(png.into()),
        Err(error) => {
            tracing::debug!(%error, "transparent image could not be flattened for OCR");
            None
        }
    }
}

/// The bytes an OCR backend should read for an embedded image: a PNG of the flattened image when
/// it has transparency, and `data` itself otherwise or when it cannot be flattened. A flat colour
/// layer keeps the background its ink contrasts with; a content-bearing picture composites onto
/// the background its dark and light ink need, so transparent pixels stored as black do not turn
/// dark labels invisible.
#[cfg(any(
    all(test, feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
pub(crate) fn flatten_alpha_for_ocr(data: &bytes::Bytes, limits: &SecurityLimits) -> bytes::Bytes {
    transparent_samples(data, limits)
        .and_then(|(rgba, has_color)| first_rendering(&rgba, has_color))
        .and_then(|flattened| png_for_ocr(&flattened))
        .unwrap_or_else(|| data.clone())
}

/// The picture on the background of its first read.
#[cfg(any(
    all(feature = "ocr", feature = "tokio-runtime"),
    all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))
))]
fn first_rendering(rgba: &image::RgbaImage, has_color: bool) -> Option<image::DynamicImage> {
    if visible_pixels_are_one_color(rgba) {
        flatten_rgba(rgba, has_color)
    } else {
        Some(composite_rgba(rgba, has_color, u16::from(content_backgrounds(rgba)[0])))
    }
}

/// A decoded transparent picture that is read on more backgrounds than the first one. A fully
/// transparent pixel takes the background colour, so no rendering shows the colour it hides.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) struct MixedInkPicture {
    rgba: image::RgbaImage,
    has_color: bool,
    /// The backgrounds after the first one, never empty.
    pub(crate) other_backgrounds: &'static [u8],
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
impl MixedInkPicture {
    /// The picture on `background`, as PNG. `None` when it cannot be encoded.
    pub(crate) fn on(&self, background: u8) -> Option<bytes::Bytes> {
        png_for_ocr(&composite_rgba(&self.rgba, self.has_color, u16::from(background)))
    }
}

/// The bytes of `flatten_alpha_for_ocr` for the first read, and the picture itself when it is read on
/// other backgrounds too. The picture is decoded once, and each other background is encoded only when
/// it is read.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) fn picture_for_ocr(data: &bytes::Bytes, limits: &SecurityLimits) -> (bytes::Bytes, Option<MixedInkPicture>) {
    let Some((rgba, has_color)) = transparent_samples(data, limits) else {
        return (data.clone(), None);
    };
    let Some(first) = first_rendering(&rgba, has_color).and_then(|first| png_for_ocr(&first)) else {
        return (data.clone(), None);
    };
    let other_backgrounds = &content_backgrounds(&rgba)[1..];
    let mixed_ink = (!other_backgrounds.is_empty()).then_some(MixedInkPicture {
        rgba,
        has_color,
        other_backgrounds,
    });
    (first, mixed_ink)
}

// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
#[cfg(test)]
pub(crate) fn bmp_with_declared_dimensions(width: u32, height: u32) -> Vec<u8> {
    use image::ImageEncoder;

    let mut bytes = Vec::new();
    image::codecs::bmp::BmpEncoder::new(&mut bytes)
        .write_image(&[255_u8, 255, 255], 1, 1, image::ExtendedColorType::Rgb8)
        .expect("encode the BMP control");
    bytes[18..22].copy_from_slice(&width.to_le_bytes());
    bytes[22..26].copy_from_slice(&height.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests;
