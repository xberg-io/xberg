//! Image extraction using the xberg_native_pdf backend.
//!
//! Extracts embedded images from PDF pages via xberg_native_pdf, including
//! actual image data and metadata.

#[cfg(test)]
mod alt_text_warning_tests;
#[cfg(test)]
pub(crate) mod byte_budget_tests;
#[cfg(test)]
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
mod decode_skip_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod fallback_budget_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod fallback_page_bound_tests;
#[cfg(test)]
mod parallel_tests;
mod soft_mask;
#[cfg(test)]
mod soft_mask_tests;
#[cfg(test)]
mod text_layer_policy_tests;

use super::NativeDocument;
use crate::cancellation::CancellationToken;
use crate::extractors::security::SecurityLimits;
use crate::pdf::error::{PdfError, Result};
use bytes::Bytes;
use image::{DynamicImage, ImageFormat};
use soft_mask::decode_handle;
use std::borrow::Cow;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Per-page action for embedded images on pages whose native text layer is usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextLayerImageAction {
    /// Skip extracting embedded images (and with them placeholders and image OCR).
    Skip,
    /// Extract embedded images downscaled to fit the given maximum width/height in pixels.
    Downscale(u32),
}

/// Map from 1-based page number to the text-layer image action for that page.
pub(crate) type TextLayerImageActions = std::collections::HashMap<u32, TextLayerImageAction>;

/// Byte budget for one document's images while `max_content_size` holds its default, which is
/// below what image-heavy documents need.
const DEFAULT_IMAGE_BYTE_BUDGET: usize = 1024 * 1024 * 1024;

/// How many times its budget a document's images may decode to before decoding stops. Pages decode
/// in parallel, so only the merge in page order decides which images the budget keeps.
const DECODE_STOP_FACTOR: usize = 4;

/// The byte budget for the images of one document under `limits`.
pub(crate) fn image_byte_budget(limits: Option<&SecurityLimits>) -> usize {
    let default_size = SecurityLimits::default().max_content_size;
    limits
        .map(|limits| limits.max_content_size)
        .filter(|size| *size != default_size)
        .unwrap_or(DEFAULT_IMAGE_BYTE_BUDGET)
}

/// An image XObject and the size bound it was decoded under: a page that downscales it yields
/// other bytes than a page that does not.
type ImageSource = (xberg_native_pdf::object::ObjectRef, Option<u32>);

/// The byte budget the pages of one document share.
struct ImageByteBudget {
    max: usize,
    decoded: AtomicUsize,
    stopped_decoding: AtomicBool,
    by_source: std::sync::Mutex<std::collections::HashMap<ImageSource, Bytes>>,
}

impl ImageByteBudget {
    fn new(max: usize) -> Self {
        Self {
            max,
            decoded: AtomicUsize::new(0),
            stopped_decoding: AtomicBool::new(false),
            by_source: Default::default(),
        }
    }

    /// Whether decoding is far enough past the budget to leave the remaining images undecoded.
    fn stops_decoding(&self) -> bool {
        let stop = self.decoded.load(Ordering::Relaxed) > self.max.saturating_mul(DECODE_STOP_FACTOR);
        if stop {
            self.stopped_decoding.store(true, Ordering::Relaxed);
        }
        stop
    }

    /// Count `outcome`'s bytes. An image XObject painted again shares the first copy's buffer and
    /// is counted once.
    fn charge(
        &self,
        source: Option<xberg_native_pdf::object::ObjectRef>,
        max_image_dimension: Option<u32>,
        outcome: &mut PageImageOutcome,
    ) {
        let Ok(image) = outcome else {
            return;
        };
        if let Some(source) = source {
            let mut by_source = self.by_source.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let first = by_source
                .entry((source, max_image_dimension))
                .or_insert_with(|| image.data.clone());
            if first.as_ptr() != image.data.as_ptr() && *first == image.data {
                image.data = first.clone();
                return;
            }
        }
        self.decoded.fetch_add(image.data.len(), Ordering::Relaxed);
    }
}

fn image_budget_warning(max_bytes: usize) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: Cow::Borrowed("pdf_images"),
        message: Cow::Owned(format!(
            "some images were not extracted: the document's images exceed the {max_bytes}-byte budget"
        )),
    }
}

/// Detect image format from magic bytes, returning a static format string.
///
/// This function validates that image data actually matches its claimed format
/// by inspecting magic bytes. If the data doesn't match any known format, it
/// returns `"raw"`.
#[inline]
fn detect_image_format_from_bytes(data: &[u8]) -> &'static str {
    if data.starts_with(b"\xff\xd8\xff") {
        "jpeg"
    } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if data.starts_with(b"GIF8") {
        "gif"
    } else if data.starts_with(b"II") || data.starts_with(b"MM") {
        "tiff"
    } else if data.starts_with(b"BM") {
        "bmp"
    } else if data.len() >= 8 && data[0..4] == [0x00, 0x00, 0x00, 0x0C] && data[4..8] == [0x6A, 0x50, 0x20, 0x20] {
        "jpeg2000"
    } else {
        "raw"
    }
}

/// Wrap an owned encoded-image buffer without copying it; the shrink keeps the
/// held allocation at the encoded length, as `Bytes::copy_from_slice` did.
fn owned_bytes(mut data: Vec<u8>) -> Bytes {
    data.shrink_to_fit();
    Bytes::from(data)
}

/// Decode and encode at most `limit` images in content-stream paint order.
///
/// `page_image_handles` performs the cheap content-stream/CTM pass first, allowing
/// the cap to be applied before image decompression while preserving bounding boxes,
/// inline images, and images nested in Form XObjects. Each image is encoded as soon as
/// it is decoded, so the page never holds more than one decoded pixel buffer. Alt text
/// is looked up by the image's position among the successfully decoded images.
fn capped_outcomes_from_page_handles(
    doc: &NativeDocument,
    page_idx: usize,
    limit: usize,
    page_number: u32,
    page_alt_texts: Option<&Vec<Option<String>>>,
    max_image_dimension: Option<u32>,
    budget: &ImageByteBudget,
) -> Result<Vec<PageImageOutcome>> {
    let handles = doc.doc.page_image_handles(page_idx).map_err(|error| {
        PdfError::ExtractionFailed(format!(
            "enumerating image handles for PDF page {}: {error}",
            page_idx + 1
        ))
    })?;
    let mut outcomes = Vec::new();
    let mut attempted = 0;
    let mut soft_mask_applied = false;
    for handle in handles {
        if soft_mask_applied && handle.is_soft_mask() {
            continue;
        }
        if attempted == limit || budget.stops_decoding() {
            break;
        }
        attempted += 1;
        // A /Mask entry sits between an image and its /SMask entry, so it keeps the flag.
        soft_mask_applied &= handle.is_mask();
        let alt_text = page_alt_texts
            .and_then(|alts| alts.get(outcomes.len()))
            .and_then(|alt| alt.clone());
        if let Some(mut decoded) = decode_handle(&handle, page_idx, page_number, alt_text, max_image_dimension) {
            soft_mask_applied |= decoded.soft_mask_applied;
            budget.charge(
                handle.painted_object_reference(),
                max_image_dimension,
                &mut decoded.outcome,
            );
            outcomes.push(decoded.outcome);
        }
    }

    Ok(outcomes)
}

/// Re-encode raw PDF pixel data as a PNG buffer.
///
/// xberg_native_pdf emits `ImageData::Raw` without self-describing headers. Re-encoding
/// to PNG makes the buffer probeable by `load_image_for_ocr`,
/// `extract_image_metadata`, VLM pipelines, etc.
///
/// Returns `Err` if the pixel buffer length does not match `w × h × bpp` or if
/// PNG encoding fails.
fn raw_pixels_to_png(
    w: u32,
    h: u32,
    format: &xberg_native_pdf::extractors::PixelFormat,
    pixels: Vec<u8>,
) -> Result<Bytes> {
    let dynamic = match *format {
        xberg_native_pdf::extractors::PixelFormat::Grayscale => {
            let checked = exact_pixel_buffer(w, h, 1, pixels, "grayscale")?;
            let len = checked.len();
            let buf = image::GrayImage::from_raw(w, h, checked).ok_or_else(|| {
                PdfError::ExtractionFailed(format!(
                    "grayscale pixel buffer ({} bytes) does not fit {}×{} image",
                    len, w, h
                ))
            })?;
            DynamicImage::ImageLuma8(buf)
        }
        xberg_native_pdf::extractors::PixelFormat::RGB => {
            let checked = exact_pixel_buffer(w, h, 3, pixels, "RGB")?;
            let len = checked.len();
            let buf = image::RgbImage::from_raw(w, h, checked).ok_or_else(|| {
                PdfError::ExtractionFailed(format!(
                    "RGB pixel buffer ({} bytes) does not fit {}×{} image",
                    len, w, h
                ))
            })?;
            DynamicImage::ImageRgb8(buf)
        }
        xberg_native_pdf::extractors::PixelFormat::CMYK => {
            let mut rgb = Vec::with_capacity((pixels.len() / 4) * 3);
            for chunk in pixels.as_chunks::<4>().0 {
                let c = chunk[0] as f32 / 255.0;
                let m = chunk[1] as f32 / 255.0;
                let y = chunk[2] as f32 / 255.0;
                let k = chunk[3] as f32 / 255.0;
                rgb.push(((1.0 - c) * (1.0 - k) * 255.0) as u8);
                rgb.push(((1.0 - m) * (1.0 - k) * 255.0) as u8);
                rgb.push(((1.0 - y) * (1.0 - k) * 255.0) as u8);
            }
            drop(pixels);
            let checked = exact_pixel_buffer(w, h, 3, rgb, "CMYK→RGB")?;
            let buf = image::RgbImage::from_raw(w, h, checked)
                .ok_or_else(|| PdfError::ExtractionFailed(format!("CMYK→RGB buffer does not fit {}×{} image", w, h)))?;
            DynamicImage::ImageRgb8(buf)
        }
    };
    dynamic_to_png(&dynamic)
}

fn dynamic_to_png(image: &DynamicImage) -> Result<Bytes> {
    let mut png_bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
        .map_err(|e| PdfError::ExtractionFailed(format!("PNG re-encode of raw PDF image failed: {e}")))?;
    Ok(Bytes::from(png_bytes))
}

/// A decoded image as the bytes it is handed on as.
enum EncodedImage {
    /// The image's own JPEG stream, passed through.
    Jpeg(Bytes),
    /// The image's pixels re-encoded as PNG.
    Png(Bytes),
}

/// Downscale `image` so its longest side is at most `max_dimension`, preserving aspect ratio.
fn downscale_dynamic_image(image: DynamicImage, max_dimension: u32) -> DynamicImage {
    if image.width() <= max_dimension && image.height() <= max_dimension {
        return image;
    }
    image.resize(max_dimension, max_dimension, image::imageops::FilterType::Triangle)
}

/// Encode a decoded image: a JPEG passes through and raw pixels become PNG. A `/Separation` or
/// `/DeviceN` image stores tints, where 0 is no ink, in its JPEG and raw samples alike, so neither
/// reads the right way round on its own; it is re-encoded from the pixels its tint transform
/// paints (#3972, #3975).
fn encode_decoded_image(image: xberg_native_pdf::extractors::PdfImage) -> Result<EncodedImage> {
    if image.paints_through_tints() {
        return image
            .to_png_bytes()
            .map(|png| EncodedImage::Png(Bytes::from(png)))
            .map_err(|e| PdfError::ExtractionFailed(format!("PNG re-encode of tinted PDF image failed: {e}")));
    }
    match (image.width(), image.height(), image.into_data()) {
        (_, _, xberg_native_pdf::extractors::ImageData::Jpeg(jpeg_bytes)) => {
            Ok(EncodedImage::Jpeg(owned_bytes(jpeg_bytes)))
        }
        (width, height, xberg_native_pdf::extractors::ImageData::Raw { pixels, format }) => {
            raw_pixels_to_png(width, height, &format, pixels).map(EncodedImage::Png)
        }
    }
}

/// Return the pixel buffer only if it holds exactly `w × h × channels` bytes.
///
/// `ImageBuffer::from_raw` rejects a buffer that is too *small* and accepts one
/// that is too *large*, keeping the extra bytes. A source decoder that pads each
/// row to an alignment boundary produces exactly that: a buffer longer than the
/// image needs. The mismatch then surfaces inside `DynamicImage::write_to`, where
/// the `image` crate asserts on the exact size and panics rather than returning an
/// error.
///
/// Checking the length here turns that panic into the same recoverable
/// `ExtractionFailed` this function already returns for an undersized buffer.
/// `to_png_bytes` in `xberg-native-pdf` carries the same guard for the same reason.
fn exact_pixel_buffer(w: u32, h: u32, channels: usize, pixels: Vec<u8>, kind: &str) -> Result<Vec<u8>> {
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(channels))
        .ok_or_else(|| PdfError::ExtractionFailed(format!("{kind} image dimensions {w}×{h} overflow")))?;
    if pixels.len() != expected {
        return Err(PdfError::ExtractionFailed(format!(
            "{kind} pixel buffer ({} bytes) does not match {}×{} image ({expected} bytes expected); \
             the decoded row stride does not match width × {channels}",
            pixels.len(),
            w,
            h
        )));
    }
    Ok(pixels)
}

/// Build the `ProcessingWarning` for an image that was dropped because its raw
/// pixel buffer could not be re-encoded (issue #71). Previously this case only
/// logged via `tracing::warn!`, so callers had no structured signal that the
/// output `images` array is shorter than the document's actual image count.
fn unencodable_image_warning(image_index: u32, page_number: u32, error: &PdfError) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_images"),
        message: std::borrow::Cow::Owned(format!(
            "skipped image {image_index} on page {page_number}: could not be re-encoded from raw \
             pixel data ({error})"
        )),
    }
}

fn truncated_alt_text_warning() -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: Cow::Borrowed("pdf_images"),
        message: Cow::Borrowed("the structure tree is too large to read in full; some images have no alt text"),
    }
}

/// How one image XObject's OCR-ready bytes were recovered by
/// [`page_ocr_fallback_image_bytes_bounded`].
///
/// The three arms are the three recovery modes that function already distinguishes
/// internally; carrying them out lets the caller record provenance on the
/// [`crate::types::ExtractedImage`] it builds for the recovered page (issue #1444)
/// instead of throwing the distinction away.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XObjectRecovery {
    /// `decode()` handed back an embedded JPEG stream; passed through untouched.
    EmbeddedJpeg,
    /// `decode()` handed back raw pixel data; re-encoded here to PNG.
    ReencodedPixels,
    /// `decode()` failed on a DCTDecode/JPXDecode stream, so the raw compressed
    /// stream — itself a valid standalone JPEG/JP2 file — is handed back instead.
    RawCompressedStream,
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
impl XObjectRecovery {
    /// Stable, human-readable tag recorded on the recovered image's `description`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::EmbeddedJpeg => "embedded_jpeg",
            Self::ReencodedPixels => "reencoded_pixels",
            Self::RawCompressedStream => "raw_compressed_stream",
        }
    }
}

/// One OCR-ready image recovered from a page's image XObjects, with the provenance
/// needed to tag it in the extraction output.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[derive(Debug, Clone)]
pub(crate) struct PageFallbackImage {
    /// Standalone image file bytes an OCR backend can decode directly.
    pub bytes: Bytes,
    /// Image format of `bytes`, as reported by [`detect_image_format_from_bytes`].
    pub format: &'static str,
    /// Which recovery mode produced `bytes`.
    pub recovery: XObjectRecovery,
    /// Zero-based paint order in the source page before recovery filtering.
    pub paint_order: usize,
    /// Resolution of `bytes` as painted, when the page's geometry proves it; see
    /// [`proven_source_dpis`].
    pub source_dpi: Option<f64>,
}

#[cfg(all(test, feature = "ocr"))]
impl PageFallbackImage {
    pub(crate) fn placeholder_jpeg(paint_order: usize) -> Self {
        Self {
            bytes: Bytes::from_static(b"ignored image bytes"),
            format: "jpeg",
            recovery: XObjectRecovery::EmbeddedJpeg,
            paint_order,
            source_dpi: None,
        }
    }
}

/// Recover standalone JPEG/JP2 streams without decoding pixels or outer filters.
///
/// The request cap bounds the sum of stored stream bytes copied for this page.
/// Pixel decoding remains the OCR backend's responsibility.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn page_ocr_fallback_image_bytes_with_limits(
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    limits: &crate::extractors::security::SecurityLimits,
) -> Vec<PageFallbackImage> {
    use xberg_native_pdf::PdfFilter;

    let Ok(handles) = doc.page_image_handles(page_idx) else {
        return Vec::new();
    };
    let mut remaining = limits.max_content_size;
    let mut images = Vec::new();
    for handle in handles {
        // A Separation or DeviceN codestream holds tints, which read as the image's negative. ~keep
        if handle.paints_through_tints() {
            continue;
        }
        let (format, recovery) = match handle.filter_chain.as_slice() {
            [PdfFilter::DCTDecode] => ("jpeg", XObjectRecovery::EmbeddedJpeg),
            [PdfFilter::JPXDecode] => ("jpeg2000", XObjectRecovery::RawCompressedStream),
            _ => continue,
        };
        let Ok(bytes) = handle.raw_compressed_bytes_with_limit(remaining) else {
            continue;
        };
        remaining -= bytes.len();
        if detect_image_format_from_bytes(&bytes) == format {
            images.push(PageFallbackImage {
                bytes: Bytes::from(bytes),
                format,
                recovery,
                paint_order: handle.paint_order,
                source_dpi: None,
            });
        }
    }
    images
}

/// Tracks the unique stored JPEG payloads retained by one whole-document OCR retry.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) struct StoredJpegRecoveryBudget {
    remaining: usize,
    admitted: std::collections::HashMap<xberg_native_pdf::object::ObjectRef, Bytes>,
    skipped_payload: bool,
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
impl StoredJpegRecoveryBudget {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            remaining: max_bytes,
            admitted: std::collections::HashMap::new(),
            skipped_payload: false,
        }
    }

    pub(crate) fn skipped_payload(&self) -> bool {
        self.skipped_payload
    }

    /// Return whether this is a plain stored JPEG, even if its bytes were refused.
    fn push_if_plain(
        &mut self,
        handle: &xberg_native_pdf::PdfImageHandle<'_>,
        out: &mut Vec<PageFallbackImage>,
    ) -> bool {
        let Some((source, data)) = handle.plain_stored_jpeg_for_ocr_recovery() else {
            return false;
        };
        let bytes = if let Some(existing) = self.admitted.get(&source) {
            existing.clone()
        } else if let Some(remaining) = self.remaining.checked_sub(data.len()) {
            self.remaining = remaining;
            self.admitted.insert(source, data.clone());
            data
        } else {
            self.skipped_payload = true;
            return true;
        };
        out.push(PageFallbackImage {
            bytes,
            format: "jpeg",
            recovery: XObjectRecovery::EmbeddedJpeg,
            paint_order: handle.paint_order,
            source_dpi: None,
        });
        true
    }
}

/// The most images of one page the OCR fallback reads.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
const MAX_FALLBACK_IMAGES_PER_PAGE: usize = 1024;

/// [`page_ocr_fallback_image_bytes_bounded`] under the default limits.
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) fn page_ocr_fallback_image_bytes(
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    no_admitted_images: Option<&mut bool>,
    stored_jpegs: Option<&mut StoredJpegRecoveryBudget>,
) -> (Vec<PageFallbackImage>, bool) {
    let max_bytes = image_byte_budget(None);
    let (images, sole_failure, _) =
        page_ocr_fallback_image_bytes_bounded(doc, page_idx, no_admitted_images, stored_jpegs, max_bytes);
    (images, sole_failure)
}

/// Collect OCR-ready image bytes for every image XObject on `page_idx`, for use as a
/// `force_ocr` fallback when whole-page rasterization silently dropped an undecodable
/// image (issue #1355).
///
/// `page_image_handles` is a cheap content-stream/CTM pass that succeeds even when the
/// renderer could not paint an image (e.g. an unsupported codec that xberg_native_pdf's page
/// renderer silently substitutes with a blank page). For each handle:
/// - `decode()` success → re-encode raw pixels to PNG, or pass the embedded JPEG through
///   as-is.
/// - `decode()` failure on a DCTDecode/JPXDecode stream → hand back the raw compressed
///   bytes, which are a valid standalone JPEG/JP2 file the OCR backend can decode itself.
/// - Any other failure → skip the image; there is no way to recover pixel data from it.
///
/// Bytes are returned in paint order. The flag means the only enumerated image was an
/// XObject whose decode failed and yielded no raw recovery bytes. The last value is the paint
/// order of the first image left out because the page reached [`MAX_FALLBACK_IMAGES_PER_PAGE`]
/// or its images exceed `max_bytes`; identical images share one buffer and count once.
///
// Available under `ocr-pipeline` too (not just `ocr`): its callers in
// `crate::extractors::pdf::ocr` are gated `any(ocr, ocr-pipeline)`, and the `binstall`
// CLI profile pulls `ocr-pipeline` (via `liter-llm`) without `ocr`. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(crate) fn page_ocr_fallback_image_bytes_bounded(
    doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    no_admitted_images: Option<&mut bool>,
    mut stored_jpegs: Option<&mut StoredJpegRecoveryBudget>,
    max_bytes: usize,
) -> (Vec<PageFallbackImage>, bool, Option<usize>) {
    let handles = match doc.page_image_handles(page_idx) {
        Ok(h) => h,
        Err(error) => {
            tracing::debug!(page = page_idx, "OCR fallback: image enumeration failed: {error}");
            return (Vec::new(), false, None);
        }
    };
    let mut out: Vec<PageFallbackImage> = Vec::with_capacity(handles.len().min(MAX_FALLBACK_IMAGES_PER_PAGE));
    let mut remaining = max_bytes;
    let mut kept_bytes = ahash::AHashSet::new();
    let mut left_out = None;
    let mut single_enumerated_xobject_failed = false;
    let mut recovery_complete = true;
    for (index, handle) in handles.iter().enumerate() {
        if index == MAX_FALLBACK_IMAGES_PER_PAGE {
            left_out = Some(handle.paint_order);
            recovery_complete = false;
            break;
        }
        let kept = out.len();
        if stored_jpegs
            .as_deref_mut()
            .is_some_and(|budget| budget.push_if_plain(handle, &mut out))
        {
            if !charge_fallback_image(&mut out, kept, &mut remaining, &mut kept_bytes) {
                left_out = Some(handle.paint_order);
                recovery_complete = false;
                break;
            }
            continue;
        }
        match crate::core::config::concurrency::run_parallel(|| handle.decode()) {
            Ok(img) => match encode_decoded_image(img) {
                Ok(EncodedImage::Jpeg(bytes)) => out.push(PageFallbackImage {
                    bytes,
                    format: "jpeg",
                    recovery: XObjectRecovery::EmbeddedJpeg,
                    paint_order: handle.paint_order,
                    source_dpi: None,
                }),
                Ok(EncodedImage::Png(bytes)) => out.push(PageFallbackImage {
                    bytes,
                    format: "png",
                    recovery: XObjectRecovery::ReencodedPixels,
                    paint_order: handle.paint_order,
                    source_dpi: None,
                }),
                Err(error) => {
                    recovery_complete = false;
                    tracing::debug!(page = page_idx, "force_ocr fallback: raw re-encode failed: {error}");
                }
            },
            Err(decode_err) => {
                single_enumerated_xobject_failed = handles.len() == 1 && !handle.is_inline;
                // A Separation or DeviceN codestream holds tints, which read as the image's negative. ~keep
                let passthrough = matches!(
                    handle.filter_chain.last(),
                    Some(xberg_native_pdf::PdfFilter::DCTDecode) | Some(xberg_native_pdf::PdfFilter::JPXDecode)
                ) && !handle.paints_through_tints();
                if passthrough {
                    match recover_raw_jpeg_or_jp2(handle, page_idx) {
                        Ok(image) => out.extend(image),
                        Err(error) => {
                            recovery_complete = false;
                            tracing::debug!(
                                page = page_idx,
                                "force_ocr fallback: raw_compressed_bytes failed: {error}"
                            );
                        }
                    }
                } else {
                    tracing::debug!(
                        page = page_idx,
                        "force_ocr fallback: undecodable image without a pass-through codestream: {decode_err}"
                    );
                }
            }
        }
        if !charge_fallback_image(&mut out, kept, &mut remaining, &mut kept_bytes) {
            left_out = Some(handle.paint_order);
            recovery_complete = false;
            break;
        }
    }
    let single_enumerated_xobject_unrecoverable = single_enumerated_xobject_failed && out.is_empty();
    if let Some(no_admitted_images) = no_admitted_images {
        // Evidence is limited to the existing best-effort recovery pass. ~keep
        *no_admitted_images =
            recovery_complete && out.is_empty() && !stored_jpegs.is_some_and(|budget| budget.skipped_payload());
    }
    (out, single_enumerated_xobject_unrecoverable, left_out)
}

/// Charge the image pushed at `index`, if any, against `remaining`. An image with the bytes of an
/// earlier one shares that buffer and costs nothing. Returns `false`, dropping the image, when it
/// does not fit.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn charge_fallback_image(
    out: &mut Vec<PageFallbackImage>,
    index: usize,
    remaining: &mut usize,
    kept_bytes: &mut ahash::AHashSet<Bytes>,
) -> bool {
    let Some(image) = out.get_mut(index) else {
        return true;
    };
    if let Some(first) = kept_bytes.get(&image.bytes) {
        image.bytes = first.clone();
        return true;
    }
    match remaining.checked_sub(image.bytes.len()) {
        Some(left) => {
            *remaining = left;
            kept_bytes.insert(image.bytes.clone());
            true
        }
        None => {
            out.truncate(index);
            false
        }
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn recover_raw_jpeg_or_jp2(
    handle: &xberg_native_pdf::PdfImageHandle<'_>,
    page_idx: usize,
) -> xberg_native_pdf::Result<Option<PageFallbackImage>> {
    let raw = handle.raw_compressed_bytes()?;
    let format = detect_image_format_from_bytes(&raw);
    if !matches!(format, "jpeg" | "jpeg2000") {
        tracing::debug!(
            page = page_idx,
            "force_ocr fallback: raw bytes not a recognizable JPEG/JP2"
        );
        return Ok(None);
    }
    Ok(Some(PageFallbackImage {
        bytes: Bytes::from(raw),
        format,
        recovery: XObjectRecovery::RawCompressedStream,
        paint_order: handle.paint_order,
        source_dpi: None,
    }))
}

/// Page numbers (1-based) whose PDF-space dimensions are known and whose native text layer is
/// non-blank -- the two preconditions `should_skip_pdf_image_ocr` (`core/pipeline/mod.rs`)
/// checks before excluding a full-page image from OCR, computed here so
/// [`extract_page_images`] can skip that image's decode (and therefore its PNG re-encode)
/// entirely instead of throwing the result away later (GH#1732). Keyed to `(width, height)` in
/// PDF points.
///
/// Built from the `PageStructure` already computed alongside native text extraction
/// (`pdf::native::metadata::build_page_structure`), so this costs nothing beyond a small map
/// build -- no extra document access. Empty when `page_structure` is `None` (no page boundary
/// tracking) or carries no per-page info, which simply means no page qualifies and every image
/// goes through the ordinary decode path, exactly as before this fix.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) fn ocr_skip_candidate_pages(
    page_structure: Option<&crate::types::PageStructure>,
) -> std::collections::HashMap<u32, (f64, f64)> {
    let mut pages = std::collections::HashMap::new();
    let Some(page_infos) = page_structure.map(|structure| &structure.pages) else {
        return pages;
    };
    for page in page_infos {
        if page.is_blank == Some(false)
            && let Some(dimensions) = page.dimensions
        {
            pages.insert(page.number, (dimensions.width, dimensions.height));
        }
    }
    pages
}

/// Whether a handle's pre-decode bounding box covers enough of its page to be the "full-page
/// image" `should_skip_pdf_image_ocr` (`core/pipeline/mod.rs`) would exclude from OCR (GH#1732).
/// Mirrors that function's own area-ratio test exactly, sharing its
/// [`crate::core::pipeline::FULL_PAGE_IMAGE_AREA_RATIO`] constant so the two decisions cannot
/// drift apart.
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
pub(crate) fn covers_full_page(bbox: &xberg_native_pdf::geometry::Rect, page_width: f64, page_height: f64) -> bool {
    if page_width <= 0.0 || page_height <= 0.0 {
        return false;
    }
    let image_area = f64::from(bbox.width) * f64::from(bbox.height);
    image_area / (page_width * page_height) >= crate::core::pipeline::FULL_PAGE_IMAGE_AREA_RATIO
}

/// Without OCR compiled in, nothing ever drops an OCR-skipped image, so it is never safe to
/// treat one as unreadable -- always decode. Keeps [`outcomes_from_uncapped_page`] free of its
/// own `#[cfg]` branch. ~keep
#[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
fn covers_full_page(_bbox: &xberg_native_pdf::geometry::Rect, _page_width: f64, _page_height: f64) -> bool {
    false
}

/// Build the metadata-only [`crate::types::ExtractedImage`] for a handle whose decode is being
/// skipped entirely (GH#1732): dimensions, bounding box, page number and alt text come from the
/// handle's cheap Phase-1 fields, `data` stays empty, and `format` is tagged `"skipped"` so a
/// consumer inspecting `format` cannot mistake it for real, decoded image bytes.
fn skipped_image_outcome(
    handle: &xberg_native_pdf::PdfImageHandle<'_>,
    page_number: u32,
    alt_text: Option<String>,
) -> PageImageOutcome {
    Ok(crate::types::ExtractedImage {
        data: Bytes::new(),
        format: Cow::Borrowed(crate::core::pipeline::SKIPPED_IMAGE_FORMAT),
        // Replaced with the document-global index by `extract_images_with_data`. ~keep
        image_index: 0,
        page_number: Some(page_number),
        width: Some(handle.width),
        height: Some(handle.height),
        colorspace: Some(format!("{:?}", handle.color_space)),
        bits_per_component: Some(handle.bits_per_component as u32),
        is_mask: handle.is_mask(),
        description: alt_text,
        ocr_result: None,
        bounding_box: Some(crate::types::BoundingBox {
            x0: handle.bbox.x as f64,
            y0: handle.bbox.y as f64,
            x1: (handle.bbox.x + handle.bbox.width) as f64,
            y1: (handle.bbox.y + handle.bbox.height) as f64,
        }),
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    })
}

/// Convert one already-decoded [`xberg_native_pdf::extractors::PdfImage`] into its
/// [`PageImageOutcome`]: `Ok` on a successful (or pass-through JPEG) encode, `Err` when a raw
/// pixel buffer could not be re-encoded to PNG (issue #71). Shared by both the capped and
/// uncapped extraction paths so the conversion logic exists once.
fn image_outcome_from_decoded(
    native_img: xberg_native_pdf::extractors::PdfImage,
    soft_mask: Option<xberg_native_pdf::SoftMaskedImage>,
    page_number: u32,
    alt_text: Option<String>,
    max_image_dimension: Option<u32>,
) -> PageImageOutcome {
    let mut width = native_img.width();
    let mut height = native_img.height();
    let colorspace = format!("{:?}", native_img.color_space());
    let bits_per_component = native_img.bits_per_component() as u32;
    let bounding_box = native_img.bbox().map(|r| crate::types::BoundingBox {
        x0: r.x as f64,
        y0: r.y as f64,
        x1: (r.x + r.width) as f64,
        y1: (r.y + r.height) as f64,
    });
    let encoded = match soft_mask {
        Some(xberg_native_pdf::SoftMaskedImage::Composited(composited)) => {
            let composited = match max_image_dimension {
                Some(max_dimension) => downscale_dynamic_image(composited, max_dimension),
                None => composited,
            };
            (width, height) = (composited.width(), composited.height());
            EncodedImage::Png(dynamic_to_png(&composited)?)
        }
        Some(xberg_native_pdf::SoftMaskedImage::Opaque) | None => {
            let exceeds_bound =
                max_image_dimension.is_some_and(|max_dimension| width > max_dimension || height > max_dimension);
            if let (true, Some(max_dimension)) = (exceeds_bound, max_image_dimension) {
                let dynamic = native_img.into_dynamic_image().map_err(|e| {
                    PdfError::ExtractionFailed(format!("decoding PDF image for text-layer downscale failed: {e}"))
                })?;
                let resized = downscale_dynamic_image(dynamic, max_dimension);
                (width, height) = (resized.width(), resized.height());
                EncodedImage::Png(dynamic_to_png(&resized)?)
            } else {
                encode_decoded_image(native_img)?
            }
        }
    };
    let (data, format) = match encoded {
        EncodedImage::Jpeg(data_bytes) => {
            let actual_format = detect_image_format_from_bytes(data_bytes.as_ref());
            (data_bytes, Cow::Borrowed(actual_format))
        }
        EncodedImage::Png(bytes) => (bytes, Cow::Borrowed("png")),
    };

    Ok(crate::types::ExtractedImage {
        data,
        format,
        // Replaced with the document-global index by `extract_images_with_data`. ~keep
        image_index: 0,
        page_number: Some(page_number),
        width: Some(width),
        height: Some(height),
        colorspace: Some(colorspace),
        bits_per_component: Some(bits_per_component),
        is_mask: false,
        description: alt_text,
        ocr_result: None,
        bounding_box,
        source_path: None,
        image_kind: None,
        kind_confidence: None,
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    })
}

/// Extract full image data from all pages of a PDF.
///
/// Returns a `Vec<ExtractedImage>` with complete image data and metadata, plus any
/// non-fatal `ProcessingWarning`s produced along the way (e.g. an image that could
/// not be re-encoded and was skipped — see issue #71).
/// When image extraction is disabled or no images are found, returns an empty vec.
///
/// # Arguments
///
/// * `doc` - Mutable reference to the native document
/// * `truncated` - Whether the extraction omitted pages from the end of the PDF
/// * `max_images_per_page` - Optional limit on images per page
/// * `cancel_token` - Optional cancellation token checked between pages
/// * `max_image_bytes` - Bytes the returned images may hold, see [`image_byte_budget`]
///
/// # Returns
///
/// A `Vec<ExtractedImage>` containing all extracted images with their data, and a
/// `Vec<ProcessingWarning>` describing any images that were skipped.
#[cfg(test)]
pub(crate) fn extract_images_with_data(
    doc: &mut NativeDocument,
    truncated: bool,
    max_images_per_page: Option<u32>,
    cancel_token: Option<&CancellationToken>,
    ocr_skip_candidate_pages: &std::collections::HashMap<u32, (f64, f64)>,
) -> Result<(Vec<crate::types::ExtractedImage>, Vec<crate::types::ProcessingWarning>)> {
    extract_images_with_data_and_text_layer_actions(
        doc,
        truncated,
        max_images_per_page,
        cancel_token,
        ocr_skip_candidate_pages,
        &TextLayerImageActions::new(),
        DEFAULT_IMAGE_BYTE_BUDGET,
    )
}

/// Extract embedded images while applying a per-page text-layer policy.
///
/// Pages mapped to [`TextLayerImageAction::Skip`] are not enumerated or decoded at all;
/// pages mapped to [`TextLayerImageAction::Downscale`] have every extracted image resized to
/// fit the bound. Every other page keeps the existing extraction behavior.
pub(crate) fn extract_images_with_data_and_text_layer_actions(
    doc: &mut NativeDocument,
    truncated: bool,
    max_images_per_page: Option<u32>,
    cancel_token: Option<&CancellationToken>,
    ocr_skip_candidate_pages: &std::collections::HashMap<u32, (f64, f64)>,
    text_layer_actions: &TextLayerImageActions,
    max_image_bytes: usize,
) -> Result<(Vec<crate::types::ExtractedImage>, Vec<crate::types::ProcessingWarning>)> {
    if max_images_per_page == Some(0) {
        return Ok((Vec::new(), Vec::new()));
    }

    tracing::debug!(
        target: "xberg::pdf::native::images",
        event = "decompression_started",
        "extract_images_with_data entered"
    );

    let page_count = doc
        .doc
        .page_count()
        .map_err(|e| PdfError::MetadataExtractionFailed(format!("xberg_native_pdf: failed to get page count: {e}")))?;

    // Tagged-PDF `/Alt` text for `Figure` structure elements, keyed by 0-based page
    // index (issue #62). Empty for the (common) untagged-PDF case. It needs `&mut`, so
    // it runs before the page pass reborrows the document as a shared reference. ~keep
    let (alt_text_by_page, alt_text_truncated) =
        super::hierarchy::extract_figure_alt_text_by_page(doc, page_count, truncated);
    let doc: &NativeDocument = doc;

    let budget = ImageByteBudget::new(max_image_bytes);
    let per_page = extract_all_page_images(
        doc,
        page_count,
        &PageImageRequest {
            max_images_per_page,
            alt_text_by_page: &alt_text_by_page,
            cancel_token,
            ocr_skip_candidate_pages,
            text_layer_actions,
            budget: &budget,
        },
    );

    // The document-global `image_index` and the skipped-image warnings are assigned here,
    // in page order, so they do not depend on which thread ran which page. A skipped image
    // takes the index it would have had without consuming it, as the sequential loop did. ~keep
    let mut all_images = Vec::new();
    let mut warnings = Vec::new();
    if alt_text_truncated {
        warnings.push(truncated_alt_text_warning());
    }
    let mut global_index = 0u32;
    // Buffers already counted: repeats of one image XObject share theirs. ~keep
    let mut admitted = std::collections::HashSet::new();
    let mut remaining = max_image_bytes;
    let mut over_budget = false;
    for (page_idx, outcomes) in per_page.into_iter().enumerate() {
        let page_number = (page_idx + 1) as u32;
        for outcome in outcomes {
            match outcome {
                Ok(mut image) => {
                    let buffer = image.data.as_ptr();
                    if !image.data.is_empty() && !admitted.contains(&buffer) {
                        let Some(rest) = remaining.checked_sub(image.data.len()) else {
                            over_budget = true;
                            continue;
                        };
                        remaining = rest;
                        admitted.insert(buffer);
                    }
                    image.image_index = global_index;
                    all_images.push(image);
                    global_index += 1;
                }
                Err(error) => {
                    tracing::warn!(
                        page = page_number,
                        image_index = global_index,
                        "skipping raw PDF image that could not be re-encoded: {error}"
                    );
                    warnings.push(unencodable_image_warning(global_index, page_number, &error));
                }
            }
        }
    }

    if over_budget || budget.stopped_decoding.load(Ordering::Relaxed) {
        warnings.push(image_budget_warning(max_image_bytes));
    }

    Ok((all_images, warnings))
}

/// One image's outcome on one page, in content-stream paint order: `Ok` is an image still
/// waiting for its document-global index, `Err` is the re-encode failure that skipped it.
type PageImageOutcome = std::result::Result<crate::types::ExtractedImage, PdfError>;

/// Run [`extract_page_images`] over every page, in parallel across the thread budget.
///
/// Decoding a page's embedded images is CPU-bound and independent of every other page, and
/// `xberg_native_pdf::PdfDocument` is documented `Send + Sync` with its interior mutability
/// behind mutexes for exactly this reason. This pass used to be a plain `for page_idx in
/// 0..page_count`, so configuring OCR -- which switches whole-document image extraction on
/// through `ExtractionConfig::needs_image_data` -- added a single-threaded prologue that no
/// thread budget could shorten (issue #1732). It is the same shape as the page-rendering
/// pass in `extractors/pdf/ocr/rendering.rs` (issue #1666).
///
/// `into_par_iter()` over a range is an `IndexedParallelIterator`, so `collect()` returns
/// the pages in index order and the caller's numbering is unchanged.
fn extract_all_page_images(
    doc: &NativeDocument,
    page_count: usize,
    request: &PageImageRequest<'_>,
) -> Vec<Vec<PageImageOutcome>> {
    // rayon's work-stealing pool needs OS threads; wasm32 has none, so it falls back to a
    // sequential iterator there, matching the gate on the paragraph pass in
    // `pdf/structure/pipeline.rs`. ~keep
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::core::config::concurrency::ForkSafeCollect as _;
        use rayon::prelude::*;
        let context = crate::core::worker_context::WorkerContext::capture();
        (0..page_count)
            .into_par_iter()
            .map(|page_idx| context.run(|| extract_page_images(doc, page_idx, request)))
            .fork_safe_collect()
    }
    #[cfg(target_arch = "wasm32")]
    {
        (0..page_count)
            .map(|page_idx| extract_page_images(doc, page_idx, request))
            .collect()
    }
}

/// What every page of one image pass is read with.
struct PageImageRequest<'a> {
    max_images_per_page: Option<u32>,
    alt_text_by_page: &'a std::collections::HashMap<u32, Vec<Option<String>>>,
    cancel_token: Option<&'a CancellationToken>,
    ocr_skip_candidate_pages: &'a std::collections::HashMap<u32, (f64, f64)>,
    text_layer_actions: &'a TextLayerImageActions,
    budget: &'a ImageByteBudget,
}

/// Decode one page's embedded images, in content-stream paint order.
///
/// Returns an empty vec when the page yields no images, when the page could not be read, or
/// when `cancel_token` has already fired.
///
/// `ocr_skip_candidate_pages` names pages where a full-page image can skip its decode entirely
/// (GH#1732) -- non-empty only when the caller already determined OCR is the sole reason images
/// were requested for this document at all. Applied only to the uncapped path
/// (`max_images_per_page == None`), the common/default case and the one issue #1732 measured;
/// the capped path is left unchanged to keep this change narrow.
fn extract_page_images(doc: &NativeDocument, page_idx: usize, request: &PageImageRequest<'_>) -> Vec<PageImageOutcome> {
    let PageImageRequest {
        max_images_per_page,
        alt_text_by_page,
        cancel_token,
        ocr_skip_candidate_pages,
        text_layer_actions,
        budget,
    } = *request;

    #[cfg(test)]
    record_page_thread();

    if cancel_token.is_some_and(|t| t.is_cancelled()) {
        return Vec::new();
    }

    let page_number = (page_idx + 1) as u32;
    let action = text_layer_actions.get(&page_number).copied();
    if action == Some(TextLayerImageAction::Skip) {
        return Vec::new();
    }
    let max_image_dimension = match action {
        Some(TextLayerImageAction::Downscale(max_dimension)) => Some(max_dimension),
        _ => None,
    };
    let page_alt_texts = alt_text_by_page.get(&(page_idx as u32));

    match max_images_per_page.map(|n| n as usize) {
        Some(limit) => outcomes_from_capped_page(
            doc,
            page_idx,
            limit,
            page_number,
            page_alt_texts,
            max_image_dimension,
            budget,
        ),
        None => outcomes_from_uncapped_page(
            doc,
            page_idx,
            page_number,
            page_alt_texts,
            ocr_skip_candidate_pages,
            max_image_dimension,
            budget,
        ),
    }
}

/// The capped path: decode every handle up to `limit`, falling back to the eager extractor only
/// when handle enumeration fails. An empty result is final: the handle walk and the eager walk
/// traverse the same page, so the eager pass would only repeat the work. GH#1732's decode-skip
/// fast path applies only to [`outcomes_from_uncapped_page`].
fn outcomes_from_capped_page(
    doc: &NativeDocument,
    page_idx: usize,
    limit: usize,
    page_number: u32,
    page_alt_texts: Option<&Vec<Option<String>>>,
    max_image_dimension: Option<u32>,
    budget: &ImageByteBudget,
) -> Vec<PageImageOutcome> {
    match capped_outcomes_from_page_handles(
        doc,
        page_idx,
        limit,
        page_number,
        page_alt_texts,
        max_image_dimension,
        budget,
    ) {
        Ok(outcomes) => return outcomes,
        Err(error) => {
            tracing::debug!(
                page = page_idx,
                "capped image-handle extraction failed; falling back to eager extraction: {error}"
            );
        }
    }
    let native_images = match doc.doc.extract_images(page_idx) {
        Ok(imgs) => imgs.into_iter().take(limit).collect(),
        Err(e) => {
            tracing::debug!(
                page = page_idx,
                "xberg_native_pdf: failed to extract images (fallback): {e}"
            );
            return Vec::new();
        }
    };
    decoded_images_to_outcomes(native_images, page_number, page_alt_texts, max_image_dimension, budget)
}

/// The uncapped path (the common/default case, and the one issue #1732 measured): enumerate
/// this page's images via the cheap Phase-1 handle walk, decoding only the handles that are
/// not both full-page and OCR-skip-eligible. Falls back to the eager extractor only when handle
/// enumeration itself fails, mirroring the capped path's existing fallback-on-failure behavior.
fn outcomes_from_uncapped_page(
    doc: &NativeDocument,
    page_idx: usize,
    page_number: u32,
    page_alt_texts: Option<&Vec<Option<String>>>,
    ocr_skip_candidate_pages: &std::collections::HashMap<u32, (f64, f64)>,
    max_image_dimension: Option<u32>,
    budget: &ImageByteBudget,
) -> Vec<PageImageOutcome> {
    let handles = match doc.doc.page_image_handles(page_idx) {
        Ok(h) => h,
        Err(error) => {
            tracing::debug!(
                page = page_idx,
                "failed to enumerate image handles; falling back to eager extraction: {error}"
            );
            return match doc.doc.extract_images(page_idx) {
                Ok(imgs) => decoded_images_to_outcomes(imgs, page_number, page_alt_texts, max_image_dimension, budget),
                Err(e) => {
                    tracing::debug!(page = page_idx, "xberg_native_pdf: failed to extract images: {e}");
                    Vec::new()
                }
            };
        }
    };

    let page_dimensions = ocr_skip_candidate_pages.get(&page_number).copied();
    let mut outcomes = Vec::with_capacity(handles.len());
    let mut page_image_position = 0;
    let mut soft_mask_applied = false;
    for handle in &handles {
        if soft_mask_applied && handle.is_soft_mask() {
            continue;
        }
        if budget.stops_decoding() {
            break;
        }
        soft_mask_applied &= handle.is_mask();
        let alt_text = page_alt_texts
            .and_then(|alts| alts.get(page_image_position))
            .and_then(|alt| alt.clone());
        page_image_position += 1;
        if page_dimensions.is_some_and(|(width, height)| covers_full_page(&handle.bbox, width, height)) {
            outcomes.push(skipped_image_outcome(handle, page_number, alt_text));
            // The image's /SMask is skipped with it rather than listed as a second entry. ~keep
            soft_mask_applied = true;
            continue;
        }
        if let Some(mut decoded) = decode_handle(handle, page_idx, page_number, alt_text, max_image_dimension) {
            soft_mask_applied |= decoded.soft_mask_applied;
            budget.charge(
                handle.painted_object_reference(),
                max_image_dimension,
                &mut decoded.outcome,
            );
            outcomes.push(decoded.outcome);
        }
    }
    outcomes
}

/// Convert a page's already-decoded images into outcomes, looking up each one's alt text by its
/// content-stream paint position. Shared by the capped path and the uncapped path's
/// handle-enumeration-failed fallback.
fn decoded_images_to_outcomes(
    native_images: Vec<xberg_native_pdf::extractors::PdfImage>,
    page_number: u32,
    page_alt_texts: Option<&Vec<Option<String>>>,
    max_image_dimension: Option<u32>,
    budget: &ImageByteBudget,
) -> Vec<PageImageOutcome> {
    let mut outcomes = Vec::with_capacity(native_images.len());
    for (page_image_position, native_img) in native_images.into_iter().enumerate() {
        let alt_text = page_alt_texts
            .and_then(|alts| alts.get(page_image_position))
            .and_then(|alt| alt.clone());
        if budget.stops_decoding() {
            break;
        }
        let mut outcome = image_outcome_from_decoded(native_img, None, page_number, alt_text, max_image_dimension);
        budget.charge(None, max_image_dimension, &mut outcome);
        outcomes.push(outcome);
    }
    outcomes
}

/// Test-only record of which threads ran a page's image extraction, so a test can assert that
/// the pass dispatched across the pool rather than infer it from wall clock, which flakes
/// under load. Mirrors `RENDER_CALL_THREAD_IDS` in `extractors/pdf/ocr/rendering.rs`.
///
/// It records the thread NAME rather than its id because the record is process-global while
/// `#[serial_test::serial]` excludes only other `#[serial]` tests: any test running beside the
/// guard that reaches this pass would otherwise add its own threads to the set and let a
/// sequential regression read as a wide one. A guard names the threads of the pool it builds
/// and counts only those, so the scope is a property of the pool rather than of which tests
/// happen to run alongside. `core/config/concurrency.rs` records the same defect class
/// against #215. ~keep
#[cfg(test)]
static PAGE_CALL_THREAD_NAMES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

#[cfg(test)]
fn page_call_thread_names() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    PAGE_CALL_THREAD_NAMES.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

#[cfg(test)]
fn record_page_thread() {
    let current = std::thread::current();
    let name = current.name().unwrap_or("<unnamed>");
    let mut names = page_call_thread_names()
        .lock()
        .expect("page-thread record must not be poisoned");
    if !names.contains(name) {
        names.insert(name.to_owned());
    }
}

#[cfg(test)]
mod tests;
