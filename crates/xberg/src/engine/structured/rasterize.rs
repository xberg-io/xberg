//! PDF / image rasterization for the structured-extraction mechanism.
//!
//! For PDF input, pages are rendered at a caller-supplied DPI through a
//! [`BoundedPdfRenderSession`], which shows each page's crop box. For image
//! MIMEs, the input is decoded and re-encoded as a PNG, one for each frame of a
//! TIFF (which takes the `ocr` feature when there are several). The module is
//! lazy: when the call mode decides `Skip` or `TextOnly`, no rasterization
//! happens at all.
//!
//! One call is bounded by [`RasterizeOptions`]: a page count, a total size of
//! the PNGs it returns, and a cancellation token.
//!
//! The mechanism has no notion of object-storage persistence: there is no
//! persistence context and no storage write loop. Persisting rasters is a
//! caller concern, layered on top of the returned [`PageImage`] values.

use std::io::Cursor;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};

use bytes::Bytes;
use thiserror::Error;

use crate::cancellation::CancellationToken;
use crate::extractors::security::SecurityLimits;
use crate::heuristics::StructuredCallMode;
use crate::pdf::render::{BoundedPdfRenderSession, PdfPageRenderLimits, PdfRenderSessionLimits};

const DEFAULT_MAX_PAGES: NonZeroUsize = NonZeroUsize::new(500).unwrap();
const DEFAULT_MAX_TOTAL_PNG_BYTES: NonZeroUsize = NonZeroUsize::new(256 * 1024 * 1024).unwrap();

/// A rendered page ready for inline-base64 transport to the vision model.
#[derive(Debug, Clone)]
pub struct PageImage {
    /// 1-based page number (matches the citation envelope convention).
    pub page_number: u32,
    /// PNG-encoded page bytes.
    pub png_bytes: Vec<u8>,
}

/// Caller-selected rendering options. PDF rendering remains DPI-driven.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RasterizeOptions {
    /// Maximum width or height of image inputs, preserving aspect ratio and
    /// never enlarging them. `None` retains the original image dimensions.
    /// The source image must still fit the caller's decoding budget.
    pub max_image_edge: Option<NonZeroU32>,
    /// Maximum number of PDF pages or TIFF frames, 500 by default.
    /// `SecurityLimits::max_pages` applies too; the smaller one wins. A longer
    /// document is an error.
    pub max_pages: NonZeroUsize,
    /// Maximum total length of the PNGs one call returns, 256 MiB by default.
    pub max_total_png_bytes: NonZeroUsize,
    /// Token that stops rendering before the next page.
    pub cancel: Option<CancellationToken>,
}

impl Default for RasterizeOptions {
    fn default() -> Self {
        Self {
            max_image_edge: None,
            max_pages: DEFAULT_MAX_PAGES,
            max_total_png_bytes: DEFAULT_MAX_TOTAL_PNG_BYTES,
            cancel: None,
        }
    }
}

impl RasterizeOptions {
    /// Set [`Self::max_image_edge`].
    #[must_use]
    pub fn with_max_image_edge(mut self, max_image_edge: NonZeroU32) -> Self {
        self.max_image_edge = Some(max_image_edge);
        self
    }

    /// Set [`Self::max_pages`].
    #[must_use]
    pub fn with_max_pages(mut self, max_pages: NonZeroUsize) -> Self {
        self.max_pages = max_pages;
        self
    }

    /// Set [`Self::max_total_png_bytes`].
    #[must_use]
    pub fn with_max_total_png_bytes(mut self, max_total_png_bytes: NonZeroUsize) -> Self {
        self.max_total_png_bytes = max_total_png_bytes;
        self
    }

    /// Set [`Self::cancel`].
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

/// Errors produced while rendering pages.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum RasterizeError {
    /// PDF parsing or page rendering failed.
    #[error("pdf rendering failed: {0}")]
    Pdf(String),
    /// Image decoding or PNG re-encoding failed.
    #[error("image decoding failed: {0}")]
    Image(String),
    /// The supplied MIME type is neither `application/pdf` nor `image/*`.
    #[error("unsupported mime type: {0}")]
    UnsupportedMime(String),
    /// The PDF has more pages than the call allows. No page was rendered.
    #[error("document has {pages} pages, more than the limit of {max}")]
    PageLimit {
        /// Pages in the document.
        pages: usize,
        /// Effective page limit.
        max: usize,
    },
    /// The rendered pages exceed [`RasterizeOptions::max_total_png_bytes`].
    #[error("rendered pages exceed the total PNG limit of {max} bytes")]
    OutputLimit {
        /// Effective total limit in bytes.
        max: usize,
    },
    /// The caller's token was cancelled.
    #[error("rasterization cancelled")]
    Cancelled,
}

/// Render pages for the given call mode. Returns an empty vec when the
/// heuristic does not require vision (`Skip` / `TextOnly` /
/// `TextOnlyWithVisionFallback`).
///
/// `dpi` is a caller parameter; the mechanism does not impose a default.
/// `TextOnlyWithVisionFallback` is handled
/// by the orchestrator — rasterization only happens if a fallback escalates.
pub async fn pages_for_call(
    bytes: Bytes,
    mime: &str,
    mode: StructuredCallMode,
    dpi: u32,
) -> Result<Vec<PageImage>, RasterizeError> {
    pages_for_call_with_security_limits(bytes, mime, mode, dpi, &SecurityLimits::default()).await
}

/// Render pages with caller-selected image decoding and PNG encoding limits.
///
/// `max_content_size` bounds image decoding and the per-page PDF canvas, CMYK and
/// spot-color planes, and PNG encoding allowance. PDF resources and transient
/// transparency compositing buffers remain subject to the renderer's own limits.
/// Nonvision call modes return without decoding, regardless of the limits.
pub async fn pages_for_call_with_security_limits(
    bytes: Bytes,
    mime: &str,
    mode: StructuredCallMode,
    dpi: u32,
    security_limits: &SecurityLimits,
) -> Result<Vec<PageImage>, RasterizeError> {
    pages_for_call_with_options(bytes, mime, mode, dpi, security_limits, RasterizeOptions::default()).await
}

/// Render pages with caller-selected options.
///
/// Image inputs are decoded within `security_limits`, then reduced before PNG
/// encoding. The resize accounts for both pixel buffers while they coexist;
/// encoding applies the budget again after the source buffer is released.
/// Smaller images are unchanged. PDF rasters show each page's crop box at the
/// requested DPI, subject to the renderer's DPI safeguard and the caller's
/// per-page byte budget. Dropping the returned future stops the rendering before
/// its next page.
///
/// # Errors
///
/// A call over [`RasterizeOptions::max_pages`] or
/// [`RasterizeOptions::max_total_png_bytes`] fails; it never returns a part of
/// the pages.
///
/// A downstream caller can pass its existing `max_page_edge` policy:
/// ```no_run
/// # use std::num::NonZeroU32;
/// # use bytes::Bytes;
/// # use xberg::engine::structured::rasterize::{PageImage, RasterizeError, RasterizeOptions, pages_for_call_with_options};
/// # use xberg::extractors::security::SecurityLimits;
/// # use xberg::heuristics::StructuredCallMode;
/// # async fn render(bytes: Bytes, max_page_edge: NonZeroU32) -> Result<Vec<PageImage>, RasterizeError> {
/// let options = RasterizeOptions::default().with_max_image_edge(max_page_edge);
/// pages_for_call_with_options(
///     bytes, "image/jpeg", StructuredCallMode::VisionOnly, 200,
///     &SecurityLimits::default(), options,
/// ).await
/// # }
/// ```
pub async fn pages_for_call_with_options(
    bytes: Bytes,
    mime: &str,
    mode: StructuredCallMode,
    dpi: u32,
    security_limits: &SecurityLimits,
    options: RasterizeOptions,
) -> Result<Vec<PageImage>, RasterizeError> {
    let pages = match mode {
        StructuredCallMode::Skip | StructuredCallMode::TextOnly | StructuredCallMode::TextOnlyWithVisionFallback => {
            Vec::new()
        }
        StructuredCallMode::VisionOnly | StructuredCallMode::TextPlusVision => {
            let mime = mime.to_string();
            let security_limits = security_limits.clone();
            let parent = options.cancel.clone();
            run_cancellable(parent.as_ref(), move |cancel| {
                render_all_pages(bytes, &mime, dpi, &security_limits, &options, cancel)
            })
            .await?
        }
    };

    Ok(pages)
}

/// Runs `work`, on the blocking pool when there is one, with a child of `parent` that is
/// cancelled if the returned future is dropped.
async fn run_cancellable<T: Send + 'static>(
    parent: Option<&CancellationToken>,
    work: impl FnOnce(&CancellationToken) -> Result<T, RasterizeError> + Send + 'static,
) -> Result<T, RasterizeError> {
    let cancel = parent.map_or_else(CancellationToken::new, CancellationToken::child);
    let _cancel_on_drop = CancelOnDrop(cancel.clone());
    #[cfg(feature = "tokio-runtime")]
    {
        tokio::task::spawn_blocking(move || work(&cancel))
            .await
            .map_err(|e| RasterizeError::Pdf(crate::core::runtime::join_error(e).to_string()))?
    }
    #[cfg(not(feature = "tokio-runtime"))]
    {
        work(&cancel)
    }
}

/// Stops the blocking render loop when the future that waits for it is dropped.
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn ensure_active(cancel: &CancellationToken) -> Result<(), RasterizeError> {
    if cancel.is_cancelled() {
        return Err(RasterizeError::Cancelled);
    }
    Ok(())
}

fn charge_output(total: &mut usize, length: usize, max: usize) -> Result<(), RasterizeError> {
    *total = total
        .checked_add(length)
        .filter(|total| *total <= max)
        .ok_or(RasterizeError::OutputLimit { max })?;
    Ok(())
}

/// Render every page of `bytes`: PDF input renders one PNG per page at `dpi`;
/// `image/*` input decodes and re-encodes to one PNG, or one for each TIFF frame (DPI is ignored).
/// Anything else yields [`RasterizeError::UnsupportedMime`].
pub(crate) fn render_all_pages(
    bytes: Bytes,
    mime: &str,
    dpi: u32,
    security_limits: &SecurityLimits,
    options: &RasterizeOptions,
    cancel: &CancellationToken,
) -> Result<Vec<PageImage>, RasterizeError> {
    ensure_active(cancel)?;
    let mime_lc = mime.to_ascii_lowercase();
    if mime_lc == "application/pdf" {
        render_pdf(bytes, dpi, security_limits, options, cancel)
    } else if mime_lc.starts_with("image/") {
        render_image(&bytes, security_limits, options, cancel)
    } else {
        Err(RasterizeError::UnsupportedMime(mime.into()))
    }
}

/// The engine reports a cancelled call as an error of its own.
fn pdf_error(cancel: &CancellationToken, message: String) -> RasterizeError {
    if cancel.is_cancelled() {
        RasterizeError::Cancelled
    } else {
        RasterizeError::Pdf(message)
    }
}

/// The smaller of the caller's two page limits.
fn page_limit(security_limits: &SecurityLimits, options: &RasterizeOptions) -> usize {
    let requested_max = options.max_pages.get();
    security_limits
        .max_pages
        .map_or(requested_max, |limit| limit.min(requested_max))
}

fn render_pdf(
    bytes: Bytes,
    dpi: u32,
    security_limits: &SecurityLimits,
    options: &RasterizeOptions,
    cancel: &CancellationToken,
) -> Result<Vec<PageImage>, RasterizeError> {
    let max_pages = page_limit(security_limits, options);
    let page_bytes = NonZeroUsize::new(security_limits.max_content_size).unwrap_or(NonZeroUsize::MIN);
    let limits = PdfRenderSessionLimits {
        page: PdfPageRenderLimits {
            max_input_bytes: NonZeroUsize::MAX,
            max_raster_working_bytes: page_bytes,
            max_output_bytes: page_bytes,
        },
        max_pages: NonZeroUsize::new(max_pages).unwrap_or(NonZeroUsize::MIN),
        max_raster_edge: NonZeroU32::MAX,
        max_raster_pixels: NonZeroU64::MAX,
    };
    let engine_limits = crate::pdf::native::limits::native_limits(Some(security_limits), Some(cancel));
    let session = BoundedPdfRenderSession::open_recovering_page_tree(bytes, limits, engine_limits)
        .map_err(|e| pdf_error(cancel, format!("failed to open PDF: {e}")))?
        .map_err(|pages| RasterizeError::PageLimit { pages, max: max_pages })?;
    let page_count = session.page_count();
    // A limit of zero pages does not fit the session's limit type.
    if page_count > max_pages {
        return Err(RasterizeError::PageLimit {
            pages: page_count,
            max: max_pages,
        });
    }

    let dpi = i32::try_from(dpi).unwrap_or(i32::MAX).max(1);
    let mut pages = Vec::with_capacity(page_count);
    let mut total = 0;
    for page_idx in 0..page_count {
        ensure_active(cancel)?;
        let png_bytes = session
            .render_page_to_png(page_idx, Some(dpi))
            .map_err(|e| pdf_error(cancel, format!("failed to render page {}: {e}", page_idx + 1)))?;
        charge_output(&mut total, png_bytes.len(), options.max_total_png_bytes.get())?;
        pages.push(PageImage {
            page_number: (page_idx + 1) as u32,
            png_bytes,
        });
    }

    Ok(pages)
}

fn render_image(
    bytes: &[u8],
    security_limits: &SecurityLimits,
    options: &RasterizeOptions,
    cancel: &CancellationToken,
) -> Result<Vec<PageImage>, RasterizeError> {
    #[cfg(feature = "ocr")]
    if let Some(walk) = crate::extraction::image_tiff::walk_tiff_ifds(bytes, usize::MAX)
        && walk.offsets.len() > 1
    {
        return render_tiff_frames(bytes, &walk, security_limits, options, cancel);
    }
    #[cfg(not(feature = "ocr"))]
    if crate::extraction::image_decode::tiff_has_more_frames(bytes) {
        return Err(RasterizeError::Image(
            "a TIFF of several frames is rendered only with the `ocr` feature".to_string(),
        ));
    }
    ensure_active(cancel)?;
    let png_bytes = render_frame(bytes, security_limits, options)?;
    let mut total = 0;
    charge_output(&mut total, png_bytes.len(), options.max_total_png_bytes.get())?;
    Ok(vec![PageImage {
        page_number: 1,
        png_bytes,
    }])
}

#[cfg(feature = "ocr")]
fn render_tiff_frames(
    bytes: &[u8],
    walk: &crate::extraction::image_tiff::TiffIfdWalk,
    security_limits: &SecurityLimits,
    options: &RasterizeOptions,
    cancel: &CancellationToken,
) -> Result<Vec<PageImage>, RasterizeError> {
    let max_pages = page_limit(security_limits, options);
    if walk.offsets.len() > max_pages {
        return Err(RasterizeError::PageLimit {
            pages: walk.offsets.len(),
            max: max_pages,
        });
    }
    if let crate::extraction::image_tiff::TiffWalkEnd::Broken(reason) = walk.end {
        return Err(RasterizeError::Image(format!(
            "failed to read every TIFF frame: {reason}"
        )));
    }
    let unreadable = || RasterizeError::Image("failed to read a TIFF frame".to_string());
    let mut scratch = crate::extraction::image_tiff::SingleFrameScratch::new(bytes).ok_or_else(unreadable)?;
    let mut pages = Vec::with_capacity(walk.offsets.len());
    let mut total = 0;
    for (index, &offset) in walk.offsets.iter().enumerate() {
        ensure_active(cancel)?;
        let frame = scratch.select(offset).ok_or_else(unreadable)?;
        let png_bytes = render_frame(frame, security_limits, options)?;
        charge_output(&mut total, png_bytes.len(), options.max_total_png_bytes.get())?;
        pages.push(PageImage {
            page_number: (index + 1) as u32,
            png_bytes,
        });
    }
    Ok(pages)
}

/// One image as a PNG.
fn render_frame(
    bytes: &[u8],
    security_limits: &SecurityLimits,
    options: &RasterizeOptions,
) -> Result<Vec<u8>, RasterizeError> {
    let img = crate::extraction::image_decode::decode_upright_image(bytes, security_limits, None)
        .map_err(|error| RasterizeError::Image(format!("failed to decode image: {error}")))?;
    let img = resize_image(img, security_limits, options)?;
    const PNG_ENCODE_BYTES_PER_PIXEL: u64 = 4;
    const PNG_ENCODE_FIXED_OVERHEAD_BYTES: u64 = 256 * 1024;
    crate::extraction::image_decode::validate_dynamic_image_additional_live_bytes(
        &img,
        security_limits,
        PNG_ENCODE_BYTES_PER_PIXEL,
        PNG_ENCODE_FIXED_OVERHEAD_BYTES,
    )
    .map_err(|error| RasterizeError::Image(format!("failed to encode image within security budget: {error}")))?;

    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .map_err(|e| RasterizeError::Image(format!("failed to encode PNG: {e}")))?;

    Ok(png_bytes)
}

fn resize_image(
    image: image::DynamicImage,
    limits: &SecurityLimits,
    options: &RasterizeOptions,
) -> Result<image::DynamicImage, RasterizeError> {
    let Some(edge) = options.max_image_edge.map(NonZeroU32::get) else {
        return Ok(image);
    };
    let longest = image.width().max(image.height());
    if longest <= edge {
        return Ok(image);
    }
    let scaled = |dimension: u32| {
        let value = ((u64::from(dimension) * u64::from(edge) + u64::from(longest) / 2) / u64::from(longest)).max(1);
        u32::try_from(value).map_err(|error| RasterizeError::Image(format!("invalid resized dimension: {error}")))
    };
    let (width, height) = (scaled(image.width())?, scaled(image.height())?);
    let source_bytes = u64::try_from(image.as_bytes().len())
        .map_err(|error| RasterizeError::Image(format!("image buffer size is not addressable: {error}")))?;
    let destination_bytes =
        crate::extraction::image_decode::decoded_byte_count(width, height, u64::from(image.color().bytes_per_pixel()))
            .map_err(|error| RasterizeError::Image(format!("failed to size resized image: {error}")))?;
    crate::extraction::image_decode::validate_image_live_bytes(
        image.width(),
        image.height(),
        source_bytes,
        destination_bytes,
        limits,
    )
    .map_err(|error| RasterizeError::Image(format!("failed to resize image within security budget: {error}")))?;

    // Thumbnail sampling allocates only the destination pixel buffer; the
    // filtered resize path additionally allocates a full-width float image.
    Ok(image.thumbnail_exact(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_pixel_png() -> Bytes {
        let img = image::RgbImage::new(1, 1);
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out.into()
    }

    fn render_with_defaults(bytes: &[u8], mime: &str, dpi: u32) -> Result<Vec<PageImage>, RasterizeError> {
        render_all_pages(
            Bytes::copy_from_slice(bytes),
            mime,
            dpi,
            &SecurityLimits::default(),
            &RasterizeOptions::default(),
            &CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn skip_mode_returns_no_pages() {
        let pages = pages_for_call(Bytes::new(), "application/pdf", StructuredCallMode::Skip, 200)
            .await
            .unwrap();
        assert!(pages.is_empty());
    }

    #[tokio::test]
    async fn text_only_mode_returns_no_pages() {
        let pages = pages_for_call(Bytes::new(), "application/pdf", StructuredCallMode::TextOnly, 200)
            .await
            .unwrap();
        assert!(pages.is_empty());
    }

    #[tokio::test]
    async fn image_mime_returns_single_page() {
        let png = one_pixel_png();
        let pages = pages_for_call(png, "image/png", StructuredCallMode::VisionOnly, 200)
            .await
            .unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].page_number, 1);
        assert!(pages[0].png_bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]), "PNG magic");
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn every_frame_of_a_tiff_is_a_page() {
        use tiff::encoder::{TiffEncoder, colortype::Gray8};

        let mut bytes = Vec::new();
        {
            let mut encoder = TiffEncoder::new(Cursor::new(&mut bytes)).unwrap();
            for width in [1, 2, 3] {
                let pixels = vec![0u8; width as usize];
                encoder.write_image::<Gray8>(width, 1, &pixels).unwrap();
            }
        }

        let pages = render_with_defaults(&bytes, "image/tiff", 200).expect("three frames");

        let rendered: Vec<(u32, u32)> = pages
            .iter()
            .map(|page| {
                let image = crate::extraction::image_decode::decode_standard_image_with_security_limits(
                    &page.png_bytes,
                    &SecurityLimits::default(),
                )
                .expect("PNG");
                (page.page_number, image.width())
            })
            .collect();
        assert_eq!(rendered, [(1, 1), (2, 2), (3, 3)]);

        let limits = SecurityLimits {
            max_pages: Some(2),
            ..Default::default()
        };
        let error = render_all_pages(
            Bytes::from(bytes),
            "image/tiff",
            200,
            &limits,
            &RasterizeOptions::default(),
            &CancellationToken::new(),
        )
        .expect_err("more frames than pages allowed");
        assert!(
            matches!(error, RasterizeError::PageLimit { pages: 3, max: 2 }),
            "{error:?}"
        );
    }

    #[test]
    fn image_rasterization_rejects_oversized_declared_dimensions_before_decode() {
        let bytes = crate::extraction::image_decode::bmp_with_declared_dimensions(6000, 6000);

        let error = render_with_defaults(&bytes, "image/bmp", 200)
            .expect_err("structured image rasterization must use the default decode budget");

        assert!(matches!(error, RasterizeError::Image(_)));
        assert!(error.to_string().contains("6000x6000"));
        assert!(error.to_string().contains("security_limits.max_content_size"));
    }

    #[tokio::test]
    async fn unsupported_mime_errors() {
        let res = pages_for_call(Bytes::new(), "application/zip", StructuredCallMode::VisionOnly, 200).await;
        assert!(matches!(res, Err(RasterizeError::UnsupportedMime(_))));
    }

    #[tokio::test]
    async fn text_only_with_vision_fallback_returns_no_pages_initially() {
        let pages = pages_for_call(
            Bytes::new(),
            "application/pdf",
            StructuredCallMode::TextOnlyWithVisionFallback,
            200,
        )
        .await
        .unwrap();
        assert!(pages.is_empty());
    }

    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn pdf_render_open_once_matches_per_call_bytes() {
        const DPI: u32 = 200;
        let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);

        let pages = render_with_defaults(&pdf, "application/pdf", DPI).expect("render_all_pages should succeed");
        assert_eq!(pages.len(), 1, "single-page PDF must yield exactly one page");
        assert_eq!(pages[0].page_number, 1, "page numbering must be 1-based");
        assert!(pages[0].png_bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]), "PNG magic");

        let per_call = crate::pdf::render::render_pdf_page_to_png(&pdf, 0, Some(DPI as i32), None)
            .expect("per-call render should succeed");
        assert_eq!(
            pages[0].png_bytes, per_call,
            "open-once path must produce byte-identical output to the per-call path"
        );
    }

    /// A PDF of `page_count` pages of 200 by 100 points.
    fn pdf_with_pages(page_count: i64, crop_box: Option<[i64; 4]>) -> Bytes {
        use lopdf::{Document, Object, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let kids: Vec<Object> = (0..page_count)
            .map(|_| {
                let mut page = dictionary! {
                    "Type" => "Page", "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
                };
                if let Some(crop_box) = crop_box {
                    page.set("CropBox", crop_box.map(Object::Integer).to_vec());
                }
                document.add_object(page).into()
            })
            .collect();
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => page_count }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog);
        let mut pdf = Vec::new();
        document.save_to(&mut pdf).expect("serialize synthetic PDF");
        pdf.into()
    }

    async fn render_pdf_with(
        pdf: Bytes,
        security_limits: &SecurityLimits,
        options: RasterizeOptions,
    ) -> Result<Vec<PageImage>, RasterizeError> {
        pages_for_call_with_options(
            pdf,
            "application/pdf",
            StructuredCallMode::VisionOnly,
            72,
            security_limits,
            options,
        )
        .await
    }

    fn non_zero(value: usize) -> NonZeroUsize {
        NonZeroUsize::new(value).expect("a positive limit")
    }

    #[tokio::test]
    async fn pdf_over_the_page_limit_is_refused() {
        let limits = SecurityLimits::default();
        let options = RasterizeOptions::default().with_max_pages(non_zero(1));

        let error = render_pdf_with(pdf_with_pages(2, None), &limits, options)
            .await
            .expect_err("two pages exceed a limit of one");

        assert!(
            matches!(error, RasterizeError::PageLimit { pages: 2, max: 1 }),
            "{error}"
        );
    }

    #[tokio::test]
    async fn security_page_limit_tightens_the_options_limit() {
        for max in [0, 1] {
            let limits = SecurityLimits {
                max_pages: Some(max),
                ..Default::default()
            };

            let error = render_pdf_with(pdf_with_pages(2, None), &limits, RasterizeOptions::default())
                .await
                .expect_err("two pages exceed the security page limit");

            assert!(
                matches!(error, RasterizeError::PageLimit { pages: 2, max: reported } if reported == max),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn total_png_limit_is_inclusive_and_refuses_the_page_that_exceeds_it() {
        let limits = SecurityLimits::default();
        let pdf = pdf_with_pages(2, None);
        let pages = render_pdf_with(pdf.clone(), &limits, RasterizeOptions::default())
            .await
            .expect("both pages render");
        assert_eq!(pages.len(), 2);
        let total = pages[0].png_bytes.len() + pages[1].png_bytes.len();

        let exact = RasterizeOptions::default().with_max_total_png_bytes(non_zero(total));
        let admitted = render_pdf_with(pdf.clone(), &limits, exact)
            .await
            .expect("the exact total is admitted");
        assert_eq!(admitted.len(), 2);

        let max_first = pages[0].png_bytes.len();
        let options = RasterizeOptions::default().with_max_total_png_bytes(non_zero(max_first));
        let error = render_pdf_with(pdf, &limits, options)
            .await
            .expect_err("the second page exceeds the total");
        assert!(
            matches!(error, RasterizeError::OutputLimit { max } if max == max_first),
            "{error}"
        );
    }

    #[tokio::test]
    async fn total_png_limit_applies_to_image_input() {
        let options = RasterizeOptions::default().with_max_total_png_bytes(non_zero(1));

        let error = pages_for_call_with_options(
            one_pixel_png(),
            "image/png",
            StructuredCallMode::VisionOnly,
            72,
            &SecurityLimits::default(),
            options,
        )
        .await
        .expect_err("a PNG is longer than one byte");

        assert!(matches!(error, RasterizeError::OutputLimit { max: 1 }), "{error}");
    }

    #[tokio::test]
    async fn cancelled_token_stops_rasterization() {
        let token = CancellationToken::new();
        token.cancel();
        let options = RasterizeOptions::default().with_cancel(token);

        let error = render_pdf_with(pdf_with_pages(1, None), &SecurityLimits::default(), options)
            .await
            .expect_err("a cancelled call renders nothing");

        assert!(matches!(error, RasterizeError::Cancelled), "{error}");
    }

    #[test]
    fn cancellation_is_checked_before_each_page() {
        let token = CancellationToken::new();
        token.cancel();

        let error = render_pdf(
            pdf_with_pages(1, None),
            72,
            &SecurityLimits::default(),
            &RasterizeOptions::default(),
            &token,
        )
        .expect_err("no page is rendered after cancellation");

        assert!(matches!(error, RasterizeError::Cancelled), "{error}");
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn dropping_the_future_cancels_the_running_work() {
        let parent = CancellationToken::new();
        let (started, token) = tokio::sync::oneshot::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let mut call = Box::pin(run_cancellable(Some(&parent), move |cancel| {
            started.send(cancel.clone()).expect("the test waits for the token");
            // Keeps the call pending until the test has dropped it.
            let _ = released.recv();
            Ok(())
        }));
        assert!(futures::poll!(&mut call).is_pending());
        let token = token.await.expect("the work starts");
        assert!(!token.is_cancelled());

        drop(call);

        assert!(token.is_cancelled());
        assert!(!parent.is_cancelled());
        drop(release);
    }

    #[tokio::test]
    async fn a_finished_call_leaves_the_callers_token_untouched() {
        let token = CancellationToken::new();
        let options = RasterizeOptions::default().with_cancel(token.clone());

        let pages = render_pdf_with(pdf_with_pages(1, None), &SecurityLimits::default(), options)
            .await
            .expect("the page renders");

        assert_eq!(pages.len(), 1);
        assert!(!token.is_cancelled());
    }

    #[tokio::test]
    async fn pdf_page_shows_only_its_crop_box() {
        let pages = render_pdf_with(
            pdf_with_pages(1, Some([0, 0, 100, 100])),
            &SecurityLimits::default(),
            RasterizeOptions::default(),
        )
        .await
        .expect("the cropped page renders");

        let page = image::load_from_memory(&pages[0].png_bytes).expect("decode the rendered PNG");
        assert_eq!((page.width(), page.height()), (100, 100));
    }

    #[tokio::test]
    async fn zero_dpi_renders_as_one_dpi() {
        let render = |dpi| {
            pages_for_call(
                pdf_with_pages(1, None),
                "application/pdf",
                StructuredCallMode::VisionOnly,
                dpi,
            )
        };

        let at_zero = render(0).await.expect("a DPI of 0 is raised to 1");
        let at_one = render(1).await.expect("a DPI of 1 renders");

        assert_eq!(at_zero.len(), 1);
        assert_eq!(at_zero[0].png_bytes, at_one[0].png_bytes);
    }

    #[tokio::test]
    async fn pdf_without_pages_renders_no_pages() {
        let pages = render_pdf_with(
            pdf_with_pages(0, None),
            &SecurityLimits::default(),
            RasterizeOptions::default(),
        )
        .await
        .expect("a PDF without pages is admitted");

        assert_eq!(pages.len(), 0);
    }

    #[tokio::test]
    async fn pdf_with_a_damaged_page_tree_still_renders() {
        use lopdf::{Document, Object, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
        });
        let missing = Object::Reference((999, 0));
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into(), missing], "Count" => 1,
            }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog);
        let mut pdf = Vec::new();
        document.save_to(&mut pdf).expect("serialize damaged PDF");
        let page_bytes = non_zero(32 * 1024 * 1024);
        let strict = BoundedPdfRenderSession::open(
            &pdf,
            None,
            PdfRenderSessionLimits {
                page: PdfPageRenderLimits {
                    max_input_bytes: NonZeroUsize::MAX,
                    max_raster_working_bytes: page_bytes,
                    max_output_bytes: page_bytes,
                },
                max_pages: non_zero(10),
                max_raster_edge: NonZeroU32::MAX,
                max_raster_pixels: NonZeroU64::MAX,
            },
        );
        assert!(strict.is_err(), "the fixture must have a page tree the census refuses");

        let pages = render_pdf_with(pdf.into(), &SecurityLimits::default(), RasterizeOptions::default())
            .await
            .expect("the readable page renders");

        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].page_number, 1);
    }
}

#[cfg(test)]
#[path = "rasterize_security_tests.rs"]
mod security_tests;

#[cfg(test)]
#[path = "rasterize_options_tests.rs"]
mod options_tests;
