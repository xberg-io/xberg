#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod composition;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) use composition::{can_project_stored_jpeg_page, recover_page_text_from_bounded_image_xobjects};

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
use super::pipeline::XObjectRecoveryContext;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) type EncodedPage = (usize, PageSource, u32, u32);

/// One rendered page as the OCR pipeline holds it: an encoded PNG or an uncompressed raster whose
/// PNG form is produced only when a consumer asks for it (layout, XObject recovery, a plugin that
/// reads encoded bytes, ...). A built-in backend reads the raster's pixels directly.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[derive(Clone, Debug)]
pub(super) enum PageSource {
    /// An already encoded PNG, shared without copying (a stored scan; built in tests elsewhere).
    #[cfg_attr(not(any(test, paddle_ocr)), allow(dead_code))]
    Png(std::sync::Arc<Vec<u8>>),
    /// RGB8 pixels with a lazily encoded, shared PNG form.
    Raster(std::sync::Arc<crate::plugins::OcrRaster>),
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
impl PageSource {
    /// The page's PNG bytes: the stored ones, or the raster's lazily encoded, shared PNG.
    ///
    /// Native builds read it only on the `ocr` routes; `wasm32` hands every page to its backend encoded.
    #[cfg_attr(
        not(any(feature = "ocr", target_arch = "wasm32", test)),
        allow(
            dead_code,
            reason = "only the `ocr` routes and the wasm32 read need the encoded form"
        )
    )]
    pub(super) fn png(&self) -> crate::Result<std::sync::Arc<Vec<u8>>> {
        match self {
            Self::Png(png) => Ok(std::sync::Arc::clone(png)),
            Self::Raster(raster) => raster.encoded_png(),
        }
    }

    /// The page's PNG for a caller that returns it to users: stored bytes as they are, a raster
    /// encoded at default compression (see [`crate::plugins::OcrRaster::encoded_png_for_output`]).
    pub(super) fn png_for_output(&self) -> crate::Result<std::sync::Arc<Vec<u8>>> {
        match self {
            Self::Png(png) => Ok(std::sync::Arc::clone(png)),
            Self::Raster(raster) => raster.encoded_png_for_output(),
        }
    }

    /// [`Self::png_for_output`] off the async executor.
    pub(super) async fn png_for_output_async(&self) -> crate::Result<std::sync::Arc<Vec<u8>>> {
        match self {
            Self::Png(png) => Ok(std::sync::Arc::clone(png)),
            Self::Raster(raster) => raster.encoded_png_for_output_async().await,
        }
    }

    /// The page as an OCR read input, without encoding it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn ocr_page(&self) -> crate::extractors::image::OcrPage {
        match self {
            Self::Png(png) => std::sync::Arc::clone(png).into(),
            Self::Raster(raster) => std::sync::Arc::clone(raster).into(),
        }
    }

    /// Whether `self` and `other` are the same allocation.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn ptr_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Png(a), Self::Png(b)) => std::sync::Arc::ptr_eq(a, b),
            (Self::Raster(a), Self::Raster(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Bytes this page itself keeps live: its pixels, plus its PNG once that exists.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Png(png) => png.capacity(),
            Self::Raster(raster) => raster.rgb().len().saturating_add(raster.encoded_len()),
        }
    }

    /// Encoded bytes this page keeps live beside its working pixels.
    ///
    /// A raw raster's RGB8 pixels are the page's decoded pixels, already covered by the
    /// normal read's working reservation; only its lazily encoded PNG form is added. A stored
    /// PNG has no pixel working copy, so all its bytes are charged. ~keep
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) fn retained_encoded_bytes(&self) -> usize {
        match self {
            Self::Png(png) => png.capacity(),
            Self::Raster(raster) => raster.encoded_len(),
        }
    }

    /// An RGB8 raster page from pixels already in hand.
    pub(super) fn from_rgb8(rgb: Vec<u8>, width: u32, height: u32) -> crate::Result<Self> {
        Ok(Self::Raster(std::sync::Arc::new(crate::plugins::OcrRaster::from_rgb8(
            rgb, width, height,
        )?)))
    }
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) type FullPdfRenderState = (std::sync::Arc<xberg_native_pdf::PdfDocument>, usize, Vec<u32>);
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
type RenderedPages = Vec<(usize, image::DynamicImage)>;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
type PageRenderFailures = Vec<(usize, crate::XbergError)>;

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod raster_dpi;
#[cfg(all(test, feature = "ocr", feature = "pdf", feature = "tokio-runtime"))]
#[path = "retained_read_metadata_tests.rs"]
mod retained_read_metadata_tests;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) use raster_dpi::PageRasterDpis;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
use raster_dpi::{partition_page_render_outcomes, partition_raster_dpis};
/// Render only specific PDF pages to images for OCR processing.
///
/// `page_indices` are 0-indexed. Only the requested pages are rendered,
/// returned as `(page_index, image)` pairs.
// Gated to `ocr` rather than `any(ocr, ocr-pipeline)` to match its only
// callers in the `#[cfg(all(test, feature = "ocr"))]` test module. ~keep
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(crate) fn render_selected_pages_for_ocr(
    content: &bytes::Bytes,
    page_indices: &[usize],
) -> crate::Result<Vec<(usize, image::DynamicImage)>> {
    let (doc, page_count, page_rotations) = open_pdf_for_page_ocr(content)?;
    let valid_indices = valid_page_indices(page_indices, page_count);
    let (pages, failures) = render_selected_pages_from_document(
        &doc,
        &page_rotations,
        &valid_indices,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    );
    if let Some((_, error)) = failures.into_iter().next() {
        return Err(error);
    }
    Ok(pages)
}
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(super) fn open_pdf_for_page_ocr(content: &bytes::Bytes) -> crate::Result<FullPdfRenderState> {
    open_pdf_for_page_ocr_limited(content, &crate::pdf::native::PdfReopen::default())
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn open_pdf_for_page_ocr_limited(
    content: &bytes::Bytes,
    reopen: &crate::pdf::native::PdfReopen,
) -> crate::Result<FullPdfRenderState> {
    let doc = reopen.open_shared(content).map_err(|e| crate::XbergError::Parsing {
        message: format!("Failed to open PDF for rendering: {}", e),
        source: None,
    })?;

    let page_count = doc.page_count().map_err(|e| crate::XbergError::Parsing {
        message: format!("Failed to get PDF page count: {}", e),
        source: None,
    })?;

    let page_rotations = crate::pdf::render::get_page_rotations(&doc, page_count);
    Ok((doc, page_count, page_rotations))
}
/// Page MediaBox size in points, falling back to US Letter (612x792pt) when the
/// PDF omits a MediaBox or it cannot be read.
///
/// Mirrors `crate::pdf::render`'s private page-dimension lookup; duplicated here
/// (rather than made `pub(crate)` there) because that module builds DPI-safeguard
/// logic on top of it that has no bearing on this file, and this needs only the
/// two-line MediaBox read to convert OCR pixel bboxes back into the PDF page's own
/// coordinate space (#1423).
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn page_dimensions_pt(doc: &xberg_native_pdf::PdfDocument, page_index: usize) -> (f32, f32) {
    let page_box = PageBoxPt::from_pdf(doc, page_index);
    (page_box.width(), page_box.height())
}

/// Normalized MediaBox corners `(llx, lly, urx, ury)` of one PDF page in points.
///
/// The page frame of every geometry field on a PDF page is raw PDF user space: `x` runs
/// left-to-right and `y` bottom-to-top, with the page's lower-left corner at `(llx, lly)`,
/// which can be non-zero or negative. Conversions from OCR raster pixels must therefore
/// map pixel `(0, 0)` to `(llx, ury)` rather than to `(0, height)`. A missing or degenerate
/// MediaBox falls back to the US Letter box `(0, 0, 612, 792)`.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PageBoxPt {
    pub(super) llx: f32,
    pub(super) lly: f32,
    pub(super) urx: f32,
    pub(super) ury: f32,
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
impl PageBoxPt {
    pub(super) fn from_pdf(doc: &xberg_native_pdf::PdfDocument, page_index: usize) -> Self {
        doc.get_page_media_box(page_index)
            .map(|(llx, lly, urx, ury)| Self { llx, lly, urx, ury })
            .unwrap_or(Self {
                llx: 0.0,
                lly: 0.0,
                urx: 612.0,
                ury: 792.0,
            })
    }

    /// A box at the origin with the given `(width, height)` extent.
    pub(super) fn from_size((width, height): (f32, f32)) -> Self {
        Self {
            llx: 0.0,
            lly: 0.0,
            urx: width,
            ury: height,
        }
    }

    /// The lower left corner of the box in PDF user space.
    pub(super) fn corner(&self) -> (f32, f32) {
        (self.llx.min(self.urx), self.lly.min(self.ury))
    }

    pub(super) fn width(&self) -> f32 {
        (self.urx - self.llx).abs()
    }

    pub(super) fn height(&self) -> f32 {
        (self.ury - self.lly).abs()
    }

    /// Convert a bounding box in raster pixels (top-left origin, y downward) into raw PDF
    /// user-space points (bottom-left origin, y upward) on this page.
    pub(super) fn pixel_bbox_to_page_points(
        &self,
        bbox: crate::types::BoundingBox,
        raster_width: u32,
        raster_height: u32,
    ) -> crate::types::BoundingBox {
        if raster_width == 0 || raster_height == 0 {
            return bbox;
        }
        let scale_x = f64::from(self.width()) / f64::from(raster_width);
        let scale_y = f64::from(self.height()) / f64::from(raster_height);
        let (left_px, top_px, right_px, bottom_px) = (bbox.x0, bbox.y0, bbox.x1, bbox.y1);
        crate::types::BoundingBox {
            x0: f64::from(self.llx) + left_px * scale_x,
            x1: f64::from(self.llx) + right_px * scale_x,
            y0: f64::from(self.ury) - bottom_px * scale_y,
            y1: f64::from(self.ury) - top_px * scale_y,
        }
    }
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
impl From<(f32, f32)> for PageBoxPt {
    fn from(size: (f32, f32)) -> Self {
        Self::from_size(size)
    }
}
/// Per-page `/Rotate` values and MediaBox dimensions (points) for a document whose page
/// rasters were rendered by someone else and handed to OCR pre-rendered — in practice the
/// layout-detection pass, which always has the original PDF bytes alongside its rasters.
///
/// One open serves both hints `ocr_config_with_page_rotation_hint` takes: the rotation and the
/// `source_dpi` the raster width implies (#1753). An unreadable document yields the same
/// hint-free result the route had before, not an error: neither hint is load-bearing. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) struct PreRenderedPageGeometry {
    /// One `/Rotate` value per page, zero-filled for a document that would not open.
    pub(super) rotations: Vec<u32>,
    /// One `(width, height)` MediaBox pair in points per page, empty for a document that
    /// would not open. Callers index it with `get`, so the empty case needs no separate
    /// branch. ~keep
    pub(super) dimensions_pt: Vec<(f32, f32)>,
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn pre_rendered_page_geometry(
    content: &bytes::Bytes,
    page_count: usize,
    reopen: &crate::pdf::native::PdfReopen,
) -> PreRenderedPageGeometry {
    match reopen.open_shared(content) {
        Ok(doc) => PreRenderedPageGeometry {
            rotations: crate::pdf::render::get_page_rotations(&doc, page_count),
            dimensions_pt: (0..page_count).map(|page| page_dimensions_pt(&doc, page)).collect(),
        },
        Err(error) => {
            tracing::warn!(
                %error,
                "failed to open PDF to read pre-rendered page geometry; continuing without rotation or DPI hints"
            );
            PreRenderedPageGeometry {
                rotations: vec![0; page_count],
                dimensions_pt: Vec::new(),
            }
        }
    }
}

/// Derive the [`super::pipeline::ocr_config_with_page_rotation_hint`] `source_dpi` value for a
/// page raster this route did not render itself.
///
/// Both axes must agree on the implied resolution before the hint is trusted. A raster that is
/// not a whole-page, MediaBox-oriented render of this page — a display-oriented render of a
/// 90/270-rotated page, or a crop — disagrees on a non-square page and gets no hint at all,
/// which leaves it on the preprocessor's 72-DPI assumption rather than a confidently wrong
/// number. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn pre_rendered_page_source_dpi(
    page_dimensions_pt: (f32, f32),
    rendered_width_px: u32,
    rendered_height_px: u32,
) -> Option<f64> {
    /// Largest relative disagreement between the two axes' implied DPI still attributable to a
    /// renderer rounding each axis independently to a whole pixel.
    const AXIS_DPI_AGREEMENT_TOLERANCE: f64 = 0.02;

    let (width_pt, height_pt) = page_dimensions_pt;
    let width_dpi = crate::pdf::render::rendered_page_dpi(rendered_width_px, width_pt)?;
    let height_dpi = crate::pdf::render::rendered_page_dpi(rendered_height_px, height_pt)?;
    if (width_dpi - height_dpi).abs() > width_dpi * AXIS_DPI_AGREEMENT_TOLERANCE {
        tracing::debug!(
            width_dpi,
            height_dpi,
            "pre-rendered page raster axes disagree on resolution; leaving source_dpi unknown"
        );
        return None;
    }
    Some(width_dpi)
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(test)]
pub(super) fn open_pdf_for_full_ocr(content: &bytes::Bytes) -> crate::Result<FullPdfRenderState> {
    open_pdf_for_full_ocr_limited(content, &crate::pdf::native::PdfReopen::default())
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn open_pdf_for_full_ocr_limited(
    content: &bytes::Bytes,
    reopen: &crate::pdf::native::PdfReopen,
) -> crate::Result<FullPdfRenderState> {
    let document = reopen.open_shared(content).map_err(full_ocr_open_error)?;
    let (count, rotations) = full_ocr_page_facts(&document)?;
    Ok((document, count, rotations))
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn open_pdf_for_full_ocr_unshared(
    content: &bytes::Bytes,
    reopen: &crate::pdf::native::PdfReopen,
) -> crate::Result<(xberg_native_pdf::PdfDocument, usize, Vec<u32>)> {
    let doc = reopen.open(content.clone()).map_err(full_ocr_open_error)?;
    let (page_count, page_rotations) = full_ocr_page_facts(&doc)?;
    Ok((doc, page_count, page_rotations))
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn full_ocr_open_error(error: crate::XbergError) -> crate::XbergError {
    crate::XbergError::Parsing {
        message: format!("Failed to open PDF for OCR streaming: {:?}", error),
        source: None,
    }
}

/// The page count and the `/Rotate` value of each page.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn full_ocr_page_facts(doc: &xberg_native_pdf::PdfDocument) -> crate::Result<(usize, Vec<u32>)> {
    let page_count = doc.page_count().map_err(|e| crate::XbergError::Parsing {
        message: format!("Failed to get document page count: {:?}", e),
        source: None,
    })?;
    Ok((page_count, crate::pdf::render::get_page_rotations(doc, page_count)))
}
/// Luma value at or below which a sampled pixel counts as ink.
///
/// Mid-gray, matching the `< 128` threshold the render-path glyph-ink assertions use
/// (`crate::pdf::render`'s `dark_pixels_in_cell`).
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) const INK_LUMA_THRESHOLD: u8 = 128;
/// Sample every Nth pixel on both axes when probing a page raster for ink.
///
/// A blank-substituted page raster is uniformly white, so any subsample detects it;
/// 4 keeps the probe at 1/16 of the pixels (≈131k samples for a 150-DPI Letter page).
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) const INK_PROBE_STRIDE: u32 = 4;
/// Fraction of sampled pixels that must be ink for the raster to count as non-blank.
///
/// 0.01% of a 150-DPI Letter page's subsample is ~13 pixels — below a single glyph's
/// ink, but far above the zero a blank-substituted raster yields.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) const INK_BLANK_MAX_DARK_RATIO: f64 = 0.0001;
/// Longest OCR text (in non-whitespace characters) that still justifies paying for an
/// ink probe of the page raster.
///
/// The probe exists only to catch a backend that *describes* a blank page instead of
/// returning nothing ("The image is entirely blank."), which `is_page_text_blank`'s
/// 3-character floor reads as content. Such answers are a sentence or two; a page that
/// was genuinely transcribed runs far longer. Gating on length keeps the PNG decode off
/// the hot path for real pages.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) const MAX_INK_PROBE_TEXT_CHARS: usize = 200;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) use crate::image::dpi::{OCR_PNG_ENCODE_BYTES_PER_PIXEL, OCR_PNG_ENCODE_FIXED_BYTES};
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn validate_png_encode_batch_peak<'a>(
    images: impl IntoIterator<Item = &'a image::DynamicImage>,
    parallel: bool,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<()> {
    let mut dimensions = (1, 1);
    let mut source_bytes = 0_u64;
    let mut output_bytes = 0_u64;
    let mut conversion_bytes = 0_u64;
    for image in images {
        dimensions = (image.width(), image.height());
        source_bytes = source_bytes
            .checked_add(u64::try_from(image.as_bytes().len()).unwrap_or(u64::MAX))
            .ok_or_else(|| {
                crate::extraction::image_decode::image_dimension_error(dimensions.0, dimensions.1, u64::MAX, u64::MAX)
            })?;
        let conversion = crate::extraction::image_decode::decoded_byte_count(dimensions.0, dimensions.1, 3)?;
        conversion_bytes = if parallel {
            conversion_bytes.checked_add(conversion)
        } else {
            Some(conversion_bytes.max(conversion))
        }
        .ok_or_else(|| {
            crate::extraction::image_decode::image_dimension_error(dimensions.0, dimensions.1, u64::MAX, u64::MAX)
        })?;
        let output = crate::extraction::image_decode::decoded_byte_count(
            dimensions.0,
            dimensions.1,
            OCR_PNG_ENCODE_BYTES_PER_PIXEL,
        )?
        .checked_add(OCR_PNG_ENCODE_FIXED_BYTES)
        .ok_or_else(|| {
            crate::extraction::image_decode::image_dimension_error(dimensions.0, dimensions.1, u64::MAX, u64::MAX)
        })?;
        output_bytes = output_bytes.checked_add(output).ok_or_else(|| {
            crate::extraction::image_decode::image_dimension_error(dimensions.0, dimensions.1, u64::MAX, u64::MAX)
        })?;
    }
    let additional_bytes = conversion_bytes.checked_add(output_bytes).ok_or_else(|| {
        crate::extraction::image_decode::image_dimension_error(dimensions.0, dimensions.1, u64::MAX, u64::MAX)
    })?;
    crate::extraction::image_decode::validate_image_live_bytes(
        dimensions.0,
        dimensions.1,
        source_bytes,
        additional_bytes,
        security_limits,
    )
}
/// Charge every page in `images` against `security_limits.max_content_size` on its own,
/// never as a running total.
///
/// `max_content_size` bounds what a single page may cost to render and encode; summing a
/// whole batch against it makes that per-image ceiling a function of the batch width
/// instead, so a wide batch is refused whole and every page in it is silently dropped. Three
/// call sites each grew their own copy of this per-page loop over
/// [`validate_png_encode_batch_peak`] (#1665, #1731, #1748): this is the one place left, so
/// a fourth route cannot reintroduce the sum by calling the batch-peak function directly with
/// a whole slice again. Each call is still independently `false` (sequential) accounting:
/// this validates what one page costs in isolation, not what the caller's own batch
/// concurrency adds on top -- callers whose encode step runs pages in parallel already bound
/// that width separately (by memory, by the thread budget), and this only ever guards the
/// per-page ceiling `max_content_size` actually documents. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn validate_png_encode_pages_individually<'a>(
    images: impl IntoIterator<Item = &'a image::DynamicImage>,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<()> {
    for image in images {
        validate_png_encode_batch_peak(std::iter::once(image), false, security_limits)?;
    }
    Ok(())
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod png_encode_peak_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod render_admission_tests;
/// #1577: `render_full_pdf_ocr_batch` / `render_selected_pages_from_document` must render at
/// the DPI `ImageExtractionConfig` requests, not the historical literal 150.
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod render_dpi_tests;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod rgb_retention_tests;

/// The RGB8 pixels to PNG-encode for `image`, borrowed when it already holds RGB8.
///
/// The budget check charges the RGB copy either way, so a page is admitted or refused exactly as an
/// owned copy would be. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn rgb_for_png_encode<'a>(
    image: &'a image::DynamicImage,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<std::borrow::Cow<'a, image::RgbImage>> {
    crate::extraction::image_decode::validate_dynamic_image_additional_live_bytes(
        image,
        security_limits,
        3 + OCR_PNG_ENCODE_BYTES_PER_PIXEL,
        OCR_PNG_ENCODE_FIXED_BYTES,
    )?;
    Ok(image
        .as_rgb8()
        .map_or_else(|| std::borrow::Cow::Owned(image.to_rgb8()), std::borrow::Cow::Borrowed))
}
/// The page `image` as a raster page, borrowing nothing: its RGB8 pixels are copied.
///
/// The copy is inherent: the raster is shared (`Arc`) beyond the caller's borrowed pages. It is
/// one RGB8 copy per page of a batch, charged by [`rgb_for_png_encode`] before it is taken (a
/// non-RGB8 page is converted once, directly into the owned buffer, not copied twice).
///
/// Admitted exactly as the PNG encode of the same page was ([`rgb_for_png_encode`]), so the raw
/// route never takes a page the encoded route would refuse. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn raster_page_from_image(
    page_idx: usize,
    image: &image::DynamicImage,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<EncodedPage> {
    let rgb = rgb_for_png_encode(image, security_limits)?;
    let (width, height) = rgb.dimensions();
    Ok((
        page_idx,
        PageSource::from_rgb8(rgb.into_owned().into_raw(), width, height)?,
        width,
        height,
    ))
}

/// [`raster_page_from_image`] for a page the caller is done with: RGB8 pixels move in uncopied.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn raster_page_from_owned_image(
    page_idx: usize,
    image: image::DynamicImage,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<EncodedPage> {
    drop(rgb_for_png_encode(&image, security_limits)?);
    let rgb = image.into_rgb8();
    let (width, height) = rgb.dimensions();
    Ok((
        page_idx,
        PageSource::from_rgb8(rgb.into_raw(), width, height)?,
        width,
        height,
    ))
}

/// Whether the rendered page raster carries essentially no ink.
///
/// Issue #1444: when xberg_native_pdf cannot draw a page's image XObjects it substitutes a
/// blank white bitmap, and a chatty backend then answers with a *description* of that
/// blankness rather than empty text — which [`is_page_text_blank`] accepts as content,
/// suppressing the XObject fallback. Looking at the pixels the backend was actually
/// given settles the question independently of what it said.
///
/// Returns `false` when `png_bytes` cannot be decoded: an undecodable raster is not
/// evidence of blankness, and the caller must not escalate on a guess.
///
/// [`is_page_text_blank`]: crate::extraction::blank_detection::is_page_text_blank
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn page_raster_is_blank(
    png_bytes: &[u8],
    security_limits: &crate::extractors::security::SecurityLimits,
) -> bool {
    let Ok(luma) =
        crate::extraction::image_decode::decode_standard_luma8_with_security_limits(png_bytes, security_limits)
    else {
        tracing::debug!("ink probe: page raster could not be decoded; not treating it as blank");
        return false;
    };
    let (width, height) = luma.dimensions();
    sampled_ink_is_blank(width, height, |x, y| luma.get_pixel(x, y).0[0])
}

/// [`page_raster_is_blank`] for raw RGB8 pixels: the same samples and the same threshold, read
/// without encoding the page.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn rgb_raster_is_blank(rgb: &[u8], width: u32, height: u32) -> bool {
    sampled_ink_is_blank(width, height, |x, y| {
        let at = (y as usize * width as usize + x as usize) * 3;
        match rgb.get(at..at + 3) {
            Some(&[r, g, b]) => image::Pixel::to_luma(&image::Rgb([r, g, b])).0[0],
            _ => u8::MAX,
        }
    })
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn sampled_ink_is_blank(width: u32, height: u32, luma_at: impl Fn(u32, u32) -> u8) -> bool {
    if width == 0 || height == 0 {
        return true;
    }

    let mut sampled: u64 = 0;
    let mut dark: u64 = 0;
    for y in (0..height).step_by(INK_PROBE_STRIDE as usize) {
        for x in (0..width).step_by(INK_PROBE_STRIDE as usize) {
            sampled += 1;
            if luma_at(x, y) < INK_LUMA_THRESHOLD {
                dark += 1;
            }
        }
    }

    (dark as f64) <= (sampled as f64) * INK_BLANK_MAX_DARK_RATIO
}
/// Whether this page should be treated as blank for the purposes of the image-XObject
/// OCR fallback.
///
/// Blank by text (the pre-existing [`is_page_text_blank`] rule) **or** blank by ink: a
/// short OCR answer over a raster with no ink on it is a description of a blank page,
/// not a transcription of one. The text test is free and runs first; the ink probe is
/// additionally gated on [`MAX_INK_PROBE_TEXT_CHARS`] so a genuinely transcribed page
/// never pays for a PNG decode.
///
/// [`is_page_text_blank`]: crate::extraction::blank_detection::is_page_text_blank
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) struct XObjectFallbackTrigger {
    pub(super) needs_fallback: bool,
    /// Whether the page raster itself came back blank -- the only evidence that the rasterizer
    /// could not draw the page's images. Reported separately because the retry also runs when a
    /// perfectly-drawn page simply yields no OCR text, and the warning must not claim a draw
    /// failure then (GH#1826). ~keep
    pub(super) draw_failed: bool,
}

#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(super) fn page_needs_xobject_fallback(
    ocr_text: &str,
    page_png: &[u8],
    security_limits: &crate::extractors::security::SecurityLimits,
) -> XObjectFallbackTrigger {
    xobject_fallback_trigger(ocr_text, || page_raster_is_blank(page_png, security_limits))
}

/// [`page_needs_xobject_fallback`] for a page in either form: a raster is probed from its pixels,
/// so the check never encodes it.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn page_source_needs_xobject_fallback(
    ocr_text: &str,
    page: &PageSource,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> XObjectFallbackTrigger {
    xobject_fallback_trigger(ocr_text, || match page {
        PageSource::Png(png) => page_raster_is_blank(png, security_limits),
        PageSource::Raster(raster) => rgb_raster_is_blank(raster.rgb(), raster.width(), raster.height()),
    })
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn xobject_fallback_trigger(ocr_text: &str, page_is_blank: impl FnOnce() -> bool) -> XObjectFallbackTrigger {
    let text_blank = crate::extraction::blank_detection::is_page_text_blank(ocr_text);
    let non_whitespace = ocr_text.chars().filter(|c| !c.is_whitespace()).count();
    if !text_blank && non_whitespace > MAX_INK_PROBE_TEXT_CHARS {
        return XObjectFallbackTrigger {
            needs_fallback: false,
            draw_failed: false,
        };
    }
    let draw_failed = page_is_blank();
    XObjectFallbackTrigger {
        needs_fallback: text_blank || draw_failed,
        draw_failed,
    }
}
/// What one page's image-XObject OCR recovery attempt produced.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[derive(Debug)]
pub(super) struct XObjectRecoveryOutcome {
    /// Concatenated OCR text of every embedded image that yielded any; empty when none did.
    pub(super) text: String,
    /// `text` without the lines the recovered tables carry, which the page prints from those
    /// tables instead (#2014). The same as `text` when no image yielded a table.
    pub(super) text_outside_tables: String,
    /// How many image XObjects were handed to the backend.
    pub(super) attempted: usize,
    /// The recovered images themselves, provenance-tagged for the output's `images` array.
    pub(super) images: Vec<crate::types::ExtractedImage>,
    /// LLM usage emitted while retrying the embedded image bytes.
    pub(super) llm_usage: Vec<crate::types::LlmUsage>,
    /// Structured tables emitted by the recovery backend.
    pub(super) tables: Vec<crate::types::Table>,
    /// Formulas emitted by the recovery backend.
    pub(super) formulas: Vec<crate::types::Formula>,
    /// First retained read's preprocessing record in paint order.
    pub(super) image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
    /// Producing Tesseract mode, only when the sole attempted read is retained.
    pub(super) tesseract_psm: Option<i32>,
    /// Why each embedded image the backend rejected yielded nothing, in paint order.
    pub(super) failure_causes: Vec<String>,
    /// Noise warnings of the reads kept or dropped by the per-image verdict.
    pub(super) warnings: Vec<crate::types::ProcessingWarning>,
    /// Word-weighted mean confidence of the kept reads, when the backend reported one.
    pub(super) mean_confidence: Option<f64>,
    /// Whether the joined text trips the page recognition-noise policy. The per-image verdict
    /// judges each read alone; a page whose only read is a confident-looking garbage read is
    /// still noise once the page-level confidence gate sees it (#2312). ~keep
    pub(super) read_is_noise: bool,
    /// The kept reads' parsed page documents (VLM or candle Markdown) joined in paint order, without
    /// table boxes, which are in each image's own pixels. `None` when no read was kept or any kept
    /// read has no parsed document; the page then takes `text_outside_tables` as flat text (#3499).
    pub(super) document: Option<crate::types::internal::InternalDocument>,
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) async fn recover_image_xobjects(
    backend: &std::sync::Arc<dyn crate::plugins::OcrBackend>,
    fallback_images: &[crate::pdf::native::images::PageFallbackImage],
    page_idx: usize,
    total_pages: usize,
    ocr_config: &crate::core::config::OcrConfig,
    mut context: XObjectRecoveryContext<'_>,
) -> crate::Result<XObjectRecoveryOutcome> {
    // Charged before the reads, so a refused image is neither read nor reported as retried. A config
    // without an allowance admits every image. ~keep
    let admitted = fallback_images
        .iter()
        .take_while(|_| ocr_config.admit_optional_read())
        .count();
    let fallback_images = &fallback_images[..admitted];
    let mut outcome = XObjectRecoveryOutcome {
        text: String::new(),
        text_outside_tables: String::new(),
        attempted: fallback_images.len(),
        images: Vec::with_capacity(fallback_images.len()),
        llm_usage: Vec::new(),
        tables: Vec::new(),
        formulas: Vec::new(),
        image_preprocessing: None,
        tesseract_psm: None,
        failure_causes: Vec::new(),
        warnings: Vec::new(),
        mean_confidence: None,
        read_is_noise: false,
        document: None,
    };
    let ocr_config = crate::core::config::ocr::with_page_number_hint(
        context.plugins,
        ocr_config,
        u32::try_from(page_idx + 1).unwrap_or(u32::MAX),
    );
    let mut reads = Vec::with_capacity(fallback_images.len());
    // Candidate records live until the pool verdict, but only the published record consumes
    // the output budget. ~keep
    let mut candidate_preprocessing = context.budget.growth.clone();
    for fallback in fallback_images {
        context.check_cancelled()?;
        context.budget.step()?;
        let recovery = collect_xobject_recovery_result(
            backend,
            fallback,
            page_idx,
            ocr_config.as_ref(),
            &mut context,
            &mut outcome,
        )
        .await;
        if context.emit_progress {
            crate::engine::seams::emit_ocr_page(page_idx + 1, total_pages, backend.name());
        }
        context.check_cancelled()?;
        if let Some(read) = recovery? {
            account_xobject_preprocessing(read.image_preprocessing.as_ref(), &mut candidate_preprocessing)?;
            reads.push(read);
        }
        outcome.images.push(crate::types::ExtractedImage {
            data: fallback.bytes.clone(),
            format: std::borrow::Cow::Borrowed(fallback.format),
            image_index: fallback.paint_order as u32,
            page_number: Some((page_idx + 1) as u32),
            source_path: Some(format!("xobject:page{}:{}", page_idx + 1, fallback.paint_order)),
            description: Some(format!(
                "recovered from raw image XObject ({}) after the page rasterizer produced a blank page",
                fallback.recovery.as_str()
            )),
            ..Default::default()
        });
    }
    let kept = reject_pooled_noise(reads, page_idx, context.proven_read, &mut outcome);
    let mut documents = Some(Vec::with_capacity(kept.len()));
    let mut confidence_weighted = 0.0;
    let mut confidence_words = 0u64;
    for mut read in kept {
        if let Some(confidence) = read.mean_confidence {
            let words = read.text.split_whitespace().count() as u64;
            if words > 0 {
                confidence_weighted += confidence * words as f64;
                confidence_words += words;
            }
        }
        match (documents.as_mut(), read.document.take()) {
            (Some(documents), Some(document)) => documents.push(document),
            _ => documents = None,
        }
        append_xobject_text(&mut outcome.text, &read.text, context.budget)?;
        let text_outside_tables = read.text_outside_tables.as_deref().unwrap_or(&read.text);
        append_xobject_text(&mut outcome.text_outside_tables, text_outside_tables, context.budget)?;
        outcome.tables.extend(read.tables);
        outcome.formulas.extend(read.formulas);
        if outcome.image_preprocessing.is_none() {
            account_xobject_preprocessing(read.image_preprocessing.as_ref(), &mut context.budget.growth)?;
            outcome.image_preprocessing = read.image_preprocessing;
        }
        if outcome.attempted == 1 {
            outcome.tesseract_psm = read.tesseract_psm;
        }
    }
    outcome.document = documents
        .filter(|documents| !documents.is_empty())
        .map(join_xobject_documents);
    outcome.mean_confidence = (confidence_words > 0).then(|| confidence_weighted / confidence_words as f64);
    // The page-level gate the acceptance path applies, so a retry that only looks read is not
    // adopted in its place. Thresholds come from the caller's proven-read policy; the budget
    // route always supplies them. ~keep
    let thresholds = context
        .proven_read
        .map_or_else(crate::core::config::OcrQualityThresholds::default, |policy| {
            policy.thresholds.clone()
        });
    // The caller's `discard_suspected_ocr_noise` decides on a low-confidence or fragmented read, so
    // the gate refuses a low-confidence read only when the caller asked to discard noise. ~keep
    let verdict = super::scoring::ocr_recognition_noise_decision(
        &outcome.text,
        &thresholds,
        backend.capabilities().confidence_semantics,
        outcome.mean_confidence,
    );
    // A dimension-clamped render is illegible by construction (the clamp leaves a handful of
    // pixels), so its read cannot make the page look read: adopting it would skip the source-image
    // strips that actually read the page. This is the clamp, not the fragmentation policy, so a
    // caller who keeps suspected noise elsewhere still gets the page failure named. ~keep
    let clamped = outcome
        .image_preprocessing
        .as_ref()
        .is_some_and(|preprocessing| preprocessing.dimension_clamped);
    outcome.read_is_noise = !outcome.text.trim().is_empty()
        && ((clamped && verdict.suspected()) || (verdict.low_confidence && thresholds.discard_suspected_ocr_noise));
    Ok(outcome)
}

/// The warnings of a retry for a caller that refuses a read judged noise. A refused read is not
/// kept, so the per-image "text was retained" warnings do not describe it; a caller that keeps the
/// read keeps them all. A refused read that still adds tables keeps one of them, reworded to say
/// the text was discarded and the tables kept.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn warnings_after_gate(
    read_is_noise: bool,
    adds_tables: bool,
    mut warnings: Vec<crate::types::ProcessingWarning>,
) -> Vec<crate::types::ProcessingWarning> {
    if !read_is_noise {
        return warnings;
    }
    let tables_kept = adds_tables
        .then(|| {
            warnings
                .iter()
                .find(|warning| super::scoring::is_retained_noise_warning(warning))
        })
        .flatten()
        .cloned()
        .map(super::scoring::tables_kept_noise_warning);
    warnings.retain(|warning| !super::scoring::is_retained_noise_warning(warning));
    if let Some(warning) = tables_kept {
        warnings.insert(0, warning);
    }
    warnings
}

/// One page document from the parsed documents of a page's images, in paint order. Table boxes are
/// dropped: each is in its own image's pixels, not the page's.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn join_xobject_documents(
    documents: Vec<crate::types::internal::InternalDocument>,
) -> crate::types::internal::InternalDocument {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
    for document in documents {
        builder.append_document(document);
    }
    let mut document = builder.build();
    for table in &mut document.tables {
        table.bounding_box = None;
    }
    document
}
/// What one embedded image's accepted read adds to the page, held until the page's small reads are
/// judged together.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
struct CollectedRead {
    text: String,
    /// `None` when the read has no table, so its text outside tables is `text`.
    text_outside_tables: Option<String>,
    tables: Vec<crate::types::Table>,
    formulas: Vec<crate::types::Formula>,
    image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
    tesseract_psm: Option<i32>,
    /// The backend's mean text confidence for this read, when it reported one.
    mean_confidence: Option<f64>,
    /// For a read with too few words to be judged alone: whether its preparation left it possibly
    /// illegible. `None` for a read that was judged.
    unjudged_small: Option<bool>,
    /// The read's parsed page document (VLM or candle Markdown), when its backend made one.
    document: Option<crate::types::internal::InternalDocument>,
}

/// Judge again the reads that were too small to be judged alone, pooled by kind: the reads of
/// images whose preparation left them possibly illegible, and the others. Several small reads of
/// garbage cross the word minimum together. If the pool is rejected, only members that meet the
/// fragmentation threshold themselves are dropped. A singleton keeps its original verdict.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn reject_pooled_noise(
    reads: Vec<CollectedRead>,
    page_idx: usize,
    proven_read: Option<super::pipeline::ProvenReadPolicy<'_>>,
    outcome: &mut XObjectRecoveryOutcome,
) -> Vec<CollectedRead> {
    let Some(policy) = proven_read else {
        return reads;
    };
    let mut rejected = vec![false; reads.len()];
    for possibly_illegible in [true, false] {
        let pool: Vec<usize> = (0..reads.len())
            .filter(|&index| reads[index].unjudged_small == Some(possibly_illegible))
            .collect();
        if pool.len() < 2 {
            continue;
        }
        let pooled = pool
            .iter()
            .map(|&index| reads[index].text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let mut warnings = Vec::new();
        let mut causes = Vec::new();
        let verdict = super::pipeline::judge_proven_read(
            pooled,
            super::pipeline::ProvenRead {
                used_proven_source_dpi: true,
                possibly_illegible,
                page_idx,
                warn_when_kept: policy.warn_when_kept,
            },
            policy.thresholds,
            &mut warnings,
            &mut causes,
        );
        if verdict.trim().is_empty() {
            let mut dropped = 0;
            for &index in &pool {
                rejected[index] =
                    super::scoring::small_read_has_fragmented_words(&reads[index].text, policy.thresholds);
                dropped += usize::from(rejected[index]);
            }
            if dropped == 0 {
                continue;
            }
            for cause in causes {
                if !outcome.failure_causes.contains(&cause) {
                    outcome.failure_causes.push(cause);
                }
            }
            if dropped < pool.len() {
                for warning in &mut warnings {
                    warning.message = format!(
                        "Page {} produced suspected OCR recognition noise; discarded {dropped} of {} small embedded-image reads.",
                        page_idx + 1,
                        pool.len()
                    )
                    .into();
                }
            }
        }
        for warning in warnings {
            crate::core::diagnostics::push_warning_deduped(&mut outcome.warnings, warning);
        }
    }
    let mut rejected = rejected.into_iter();
    reads
        .into_iter()
        .filter(|_| !rejected.next().unwrap_or(false))
        .collect()
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn account_xobject_structured_output(
    result: &crate::types::ExtractedDocument,
    budget: &mut crate::extractors::security::SecurityBudget,
) -> crate::Result<()> {
    for table in &result.tables {
        budget.account_text(crate::table_to_markdown(table).len())?;
        if let Some(table_id) = &table.table_id {
            budget.account_text(table_id.len())?;
        }
        for column in table.columns.iter().flatten() {
            budget.account_text(column.len())?;
        }
        for row in &table.cells {
            budget.add_cells(row.len())?;
            for cell in row {
                budget.account_text(cell.len())?;
            }
        }
    }
    for formula in &result.formulas {
        budget.account_text(formula.latex.len())?;
    }
    for usage in result.llm_usage.iter() {
        budget.account_text(usage.model.len())?;
        budget.account_text(usage.source.len())?;
        if let Some(finish_reason) = &usage.finish_reason {
            budget.account_text(finish_reason.len())?;
        }
    }
    Ok(())
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn account_xobject_preprocessing(
    metadata: Option<&crate::types::ImagePreprocessingMetadata>,
    growth: &mut crate::extractors::security::StringGrowthValidator,
) -> crate::Result<()> {
    if let Some(metadata) = metadata {
        growth.check_append(metadata.resample_method.len())?;
        if let Some(resize_error) = &metadata.resize_error {
            growth.check_append(resize_error.len())?;
        }
    }
    Ok(())
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
async fn collect_xobject_recovery_result(
    backend: &std::sync::Arc<dyn crate::plugins::OcrBackend>,
    fallback: &crate::pdf::native::images::PageFallbackImage,
    page_idx: usize,
    ocr_config: &crate::core::config::OcrConfig,
    context: &mut XObjectRecoveryContext<'_>,
    outcome: &mut XObjectRecoveryOutcome,
) -> crate::Result<Option<CollectedRead>> {
    let ocr_config = crate::core::config::ocr::with_source_dpi(context.plugins, ocr_config, fallback.source_dpi);
    let used_proven_source_dpi = matches!(ocr_config, std::borrow::Cow::Owned(_));
    let mut result = match backend.process_image(&fallback.bytes, &ocr_config).await {
        Ok(result) => result,
        Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
        Err(error) => {
            tracing::debug!(
                page = page_idx,
                "force_ocr fallback: OCR of embedded image bytes failed: {error}"
            );
            outcome.failure_causes.push(format!(
                "image {}: {}",
                fallback.paint_order,
                source_dpi::failure_cause(&error)
            ));
            return Ok(None);
        }
    };
    crate::core::diagnostics::dedup_extend_warnings(
        &mut outcome.warnings,
        std::mem::take(&mut result.processing_warnings),
    );
    // A VLM page parsed into structure holds its tables in the OCR document only. ~keep
    crate::extraction::derive::backfill_public_tables(&mut result);
    account_xobject_structured_output(&result, context.budget)?;
    if let Some(metadata) = &result.metadata.image_preprocessing {
        let size = metadata
            .resample_method
            .len()
            .saturating_add(metadata.resize_error.as_ref().map_or(0, String::len));
        context.budget.growth.check_additional(size)?;
    }
    outcome.llm_usage.append(&mut result.llm_usage);
    let judged = judge_xobject_read(&result, used_proven_source_dpi, page_idx, context.proven_read, outcome);
    let rejected = judged.as_ref().is_some_and(|(verdict, _)| verdict.trim().is_empty());
    let has_output = !result.content.trim().is_empty() || !result.tables.is_empty() || !result.formulas.is_empty();
    if rejected || !has_output {
        return Ok(None);
    }
    let tesseract_psm = (outcome.attempted == 1)
        .then(|| super::pipeline::effective_tesseract_psm(context.plugins, &result.metadata, backend.name()))
        .flatten();
    Ok(Some(into_collected_xobject_read(
        result,
        judged,
        page_idx,
        tesseract_psm,
    )))
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn judge_xobject_read(
    result: &crate::types::ExtractedDocument,
    used_proven_source_dpi: bool,
    page_idx: usize,
    proven_read: Option<super::pipeline::ProvenReadPolicy<'_>>,
    outcome: &mut XObjectRecoveryOutcome,
) -> Option<(String, Option<bool>)> {
    // Each image is judged on its own read, with its own preparation evidence: another image's
    // clamp cannot reject this image's text.
    proven_read
        .filter(|_| used_proven_source_dpi && !result.content.trim().is_empty())
        .map(|policy| {
            let possibly_illegible = read_may_be_illegible(result.metadata.image_preprocessing.as_ref());
            let verdict = super::pipeline::judge_proven_read(
                result.content.clone(),
                super::pipeline::ProvenRead {
                    used_proven_source_dpi,
                    possibly_illegible,
                    page_idx,
                    warn_when_kept: policy.warn_when_kept,
                },
                policy.thresholds,
                &mut outcome.warnings,
                &mut outcome.failure_causes,
            );
            let unjudged_small = (!verdict.trim().is_empty()
                && super::scoring::is_below_noise_check_minimum(&verdict, policy.thresholds))
            .then_some(possibly_illegible);
            (verdict, unjudged_small)
        })
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn into_collected_xobject_read(
    result: crate::types::ExtractedDocument,
    judged: Option<(String, Option<bool>)>,
    page_idx: usize,
    tesseract_psm: Option<i32>,
) -> CollectedRead {
    let text_outside_tables = match xobject_text_outside_tables(&result) {
        std::borrow::Cow::Owned(text) => Some(text),
        std::borrow::Cow::Borrowed(_) => None,
    };
    let page_number = (page_idx + 1) as u32;
    let mean_confidence = super::scoring::mean_text_conf_of(&result.metadata.additional);
    let (text, unjudged_small) = judged.unwrap_or((result.content, None));
    CollectedRead {
        text,
        text_outside_tables,
        tables: result
            .tables
            .into_iter()
            .map(|table| {
                let mut table = std::sync::Arc::unwrap_or_clone(table);
                table.page_number = page_number;
                table
            })
            .collect(),
        formulas: result
            .formulas
            .into_iter()
            .map(|mut formula| {
                formula.page = Some(page_number);
                formula
            })
            .collect(),
        image_preprocessing: result.metadata.image_preprocessing,
        tesseract_psm,
        mean_confidence,
        unjudged_small,
        document: result
            .ocr_internal_document
            .filter(crate::extraction::derive::is_adopted_ocr_document),
    }
}
/// The effective resolution below which a shrunk read of a proven-resolution image is judged by
/// its output. The floor rests on two measured documents: ad9c80bf0b's clamped tall scan was read
/// at 72 dpi and came back illegible; #2832's sheet is read at 120 dpi (a plain 0.4 downscale, not
/// clamped) and stays legible. 100 sits between them. On the non-budget route `final_dpi` is the
/// planned DPI and goes stale after a clamp, so the floor alone cannot stand in for the clamp flag.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) const MIN_LEGIBLE_PROVEN_DPI: i32 = 100;

/// Whether the glyphs of a read may be illegible because of how the image was prepared: a
/// dimension clamp, a shrink that left the effective resolution below [`MIN_LEGIBLE_PROVEN_DPI`],
/// or no record of what was done. An unshrunk image keeps its own resolution, and a plain downscale
/// at or above the floor is not suspect.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn read_may_be_illegible(metadata: Option<&crate::types::ImagePreprocessingMetadata>) -> bool {
    metadata.is_none_or(read_is_from_an_illegible_render)
}

/// [`read_may_be_illegible`] with a recorded preparation: a dimension clamp, or a shrink that left
/// the effective resolution below [`MIN_LEGIBLE_PROVEN_DPI`]. A missing record is not judged here,
/// because a caller that treats it as illegible would also discard tables read at full size.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn read_is_from_an_illegible_render(metadata: &crate::types::ImagePreprocessingMetadata) -> bool {
    // `final_dpi` is stale after a clamp on the non-budget route, so the clamp is judged on its own. ~keep
    metadata.dimension_clamped || (metadata.scale_factor < 1.0 && metadata.final_dpi < MIN_LEGIBLE_PROVEN_DPI)
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn append_xobject_text(
    page_text: &mut String,
    image_text: &str,
    budget: &mut crate::extractors::security::SecurityBudget,
) -> crate::Result<()> {
    if image_text.trim().is_empty() {
        return Ok(());
    }
    let separator_len = usize::from(!page_text.is_empty()) * 2;
    budget.account_text(separator_len.saturating_add(image_text.len()))?;
    if separator_len != 0 {
        page_text.push_str("\n\n");
    }
    page_text.push_str(image_text);
    Ok(())
}
/// One embedded image's text without the lines its tables carry (#2014).
///
/// A backend that detects tables returns its page document with the lines those tables carry
/// already removed by the shared table-coverage filter, which compares line and table boxes in
/// the one pixel space the backend recognised them in (#1571). `content` keeps those lines,
/// because the standalone-image route prints no separate table. The PDF page prints the retry's
/// tables itself, so its paragraphs come from this text; built from `content`, they would print
/// each table twice. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn xobject_text_outside_tables(result: &crate::types::ExtractedDocument) -> std::borrow::Cow<'_, str> {
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "liter-llm", feature = "candle-ocr"))]
    if !result.tables.is_empty()
        && let Some(document) = result.ocr_internal_document.as_ref()
    {
        return std::borrow::Cow::Owned(ocr_document_text(document));
    }
    std::borrow::Cow::Borrowed(&result.content)
}
/// The text elements of an OCR page document as flat text: lines of one block on consecutive
/// lines, blocks apart by a blank line, the grouping the PDF paragraph builder merges on. ~keep
// ~keep hOCR, PaddleOCR, and Sceptre all emit this internal key, while the hOCR parser module is
// ~keep unavailable to the `ocr-wasm` feature that also compiles this renderer.
#[cfg(all(
    any(feature = "ocr", feature = "ocr-wasm", feature = "liter-llm", feature = "candle-ocr"),
    feature = "pdf"
))]
const OCR_BLOCK_ID_ATTRIBUTE: &str = "hocr_block_id";

#[cfg(all(
    any(feature = "ocr", feature = "ocr-wasm", feature = "liter-llm", feature = "candle-ocr"),
    feature = "pdf"
))]
fn ocr_document_text(document: &crate::types::internal::InternalDocument) -> String {
    let mut text = String::new();
    let mut previous_block: Option<&str> = None;
    for element in &document.elements {
        if matches!(element.kind, crate::types::internal::ElementKind::PageBreak) || element.text.trim().is_empty() {
            continue;
        }
        let block = element
            .attributes
            .as_ref()
            .and_then(|attributes| attributes.get(OCR_BLOCK_ID_ATTRIBUTE))
            .map(String::as_str);
        if !text.is_empty() {
            text.push_str(if block.is_some() && block == previous_block {
                "\n"
            } else {
                "\n\n"
            });
        }
        text.push_str(&element.text);
        previous_block = block;
    }
    text
}
/// OCR a page's embedded image XObjects directly, bypassing the whole-page rasterizer.
///
/// Used when the page render came back blank (see [`page_needs_xobject_fallback`]) but the
/// page does carry image XObjects the renderer could not paint (issue #1355/#1444).
///
/// A page that is one full-page scan retries with the scan hints its render gets: the
/// whole-image PSM and the known-scan signal that selects the default preprocessing, since its
/// embedded image is that same scan (#1907). The rotation and DPI hints describe the page
/// render, not the embedded image, so the retry does not carry them. ~keep
///
/// Returns `None` when the page has no recoverable image XObjects at all, so the caller can
/// tell "nothing to try" apart from "tried and got nothing" and avoid warning about a page
/// that was simply empty.
///
/// Provenance: each recovered image is tagged `source_path = "xobject:page{N}:{i}"` (`N`
/// 1-based, `i` the image's 0-based paint order on that page) with the recovery mode in
/// `description`. This reuses the existing `source_path` convention (DOCX/ODT record
/// `media/imageN.png` there) rather than adding a field to `ExtractedImage`, which would
/// require regenerating every language binding.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) async fn recover_page_text_from_image_xobjects(
    backend: &std::sync::Arc<dyn crate::plugins::OcrBackend>,
    render_doc: &xberg_native_pdf::PdfDocument,
    page_idx: usize,
    total_pages: usize,
    ocr_config: &crate::core::config::OcrConfig,
    mut context: XObjectRecoveryContext<'_>,
) -> crate::Result<Option<XObjectRecoveryOutcome>> {
    context.check_cancelled()?;
    let limits = ocr_config.security_limits.clone().unwrap_or_default();
    let (fallback_images, single_enumerated_xobject_unrecoverable, left_out) =
        crate::pdf::native::images::page_ocr_fallback_image_bytes_bounded(
            render_doc,
            page_idx,
            context.no_admitted_images.as_deref_mut(),
            context.stored_jpegs.as_deref_mut(),
            crate::pdf::native::images::image_byte_budget(Some(&limits)),
        );
    context.check_cancelled()?;
    if fallback_images.is_empty() {
        let reason = if left_out.is_some() {
            Some("its embedded images exceed the page's image limits")
        } else if single_enumerated_xobject_unrecoverable {
            Some("a painted image could not be decoded for OCR")
        } else {
            None
        };
        if let Some(reason) = reason
            && let Some(warnings) = context.blank_raster_warnings
        {
            crate::core::diagnostics::push_warning_deduped(
                warnings,
                crate::core::diagnostics::warning("ocr", format!("Page {} rendered blank and {reason}.", page_idx + 1)),
            );
        }
        return Ok(None);
    }
    let mut fallback_images = fallback_images;
    if context.use_proven_source_dpi {
        let proven_dpis = crate::pdf::native::proven_dpi::proven_source_dpis(render_doc, page_idx);
        for image in &mut fallback_images {
            image.source_dpi = proven_dpis
                .get(&image.paint_order)
                .and_then(|placement| placement.confirmed_by(image.format, &image.bytes, &limits));
        }
    }
    let whole_page_raster = crate::pdf::scan_detect::full_page_raster_density(render_doc, page_idx).is_some();
    let ocr_config = super::pipeline::ocr_config_with_page_rotation_hint(
        context.plugins,
        ocr_config,
        0,
        None,
        whole_page_raster,
        false,
        false,
    );
    let mut recovery =
        recover_image_xobjects(backend, &fallback_images, page_idx, total_pages, &ocr_config, context).await?;
    if let Some(paint_order) = left_out {
        recovery
            .failure_causes
            .push(format!("image {paint_order} and later: over the page's image limits"));
    }
    // Every image refused by the page's allowance leaves nothing that was retried. ~keep
    Ok((recovery.attempted > 0).then_some(recovery))
}

/// Lazily open — at most once — a PDF document used *only* by the image-XObject OCR
/// fallback.
///
/// The main `lazy_pdf_render_state` is deliberately not opened when the caller supplied
/// pre-rendered `images` (the layout-detection route), because its page-rotation and
/// points-per-pixel lookups are indexed differently there. The fallback needs nothing but
/// the page's XObject table, so it gets its own handle rather than perturbing those
/// lookups. Opening is deferred until a page actually comes back blank, so the common
/// case pays nothing.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn fallback_render_document<'a>(
    memo: &'a mut Option<Option<xberg_native_pdf::PdfDocument>>,
    content: Option<&bytes::Bytes>,
    page_reopen: &'a crate::pdf::native::PdfReopen,
) -> Option<&'a xberg_native_pdf::PdfDocument> {
    if let Some(document) = content.and_then(|bytes| page_reopen.shared_for(bytes)) {
        return Some(document);
    }
    memo.get_or_insert_with(|| {
        let bytes = content?;
        match open_pdf_for_full_ocr_unshared(bytes, page_reopen) {
            Ok((doc, _, _)) => Some(doc),
            Err(error) => {
                tracing::debug!("force_ocr fallback: reopening the PDF for XObject recovery failed: {error}");
                None
            }
        }
    })
    .as_ref()
}
/// Whether `page_idx` is a scan (one full-page raster), for the whole-image Tesseract PSM
/// hint (`ocr_config_with_page_rotation_hint`'s `whole_page_raster` argument).
///
/// `lazy_pdf_render_state` answers this directly when it is open (the non-layout OCR routes,
/// which render pages themselves). The layout-detection route hands in pre-rendered `images`
/// instead, so `lazy_pdf_render_state` is never opened there (see its `let` in
/// `extract_with_ocr_for_page`) -- without a fallback, that route always got `false` here,
/// silently keeping a scanned page's PSM at the engine default when layout detection was on,
/// even though the very same page under `force_ocr` alone got the whole-image PSM (#1828).
/// Falls back to the same lazily-opened, memoized handle the XObject recovery fallback uses
/// just below in `extract_with_ocr_for_page`, for the same reason: nothing here needs anything
/// `lazy_pdf_render_state` is indexed for beyond the page's own raster geometry. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn whole_page_raster_for_ocr_page(
    lazy_pdf_render_state: Option<&FullPdfRenderState>,
    fallback_pdf_state: &mut Option<Option<xberg_native_pdf::PdfDocument>>,
    content: Option<&bytes::Bytes>,
    page_reopen: &crate::pdf::native::PdfReopen,
    page_idx: usize,
) -> bool {
    ocr_page_document(lazy_pdf_render_state, fallback_pdf_state, content, page_reopen)
        .is_some_and(|doc| crate::pdf::scan_detect::full_page_raster_density(doc, page_idx).is_some())
}

/// Whether `page_idx` takes Tesseract block mode: automatic routing listed its one-indexed
/// `page_number` in `single_block_pages`, and the page carries no raster large enough to be a
/// scan ([`crate::pdf::scan_detect::carries_scan_raster`]), read from the same document
/// [`whole_page_raster_for_ocr_page`] reads. With no document at hand, the list decides.
///
/// Automatic routing asks for block mode on a page whose text layer has no usable character
/// map, because such a page is vector text that block mode keeps on its rows (#1896). A scan
/// with an unmapped text layer is still a scan: block mode loses the table reconstruction the
/// scan's own segmentation mode gives it, so such a page keeps that mode.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn single_block_for_ocr_page(
    single_block_pages: Option<&std::collections::HashSet<u32>>,
    page_number: usize,
    lazy_pdf_render_state: Option<&FullPdfRenderState>,
    fallback_pdf_state: &mut Option<Option<xberg_native_pdf::PdfDocument>>,
    content: Option<&bytes::Bytes>,
    page_reopen: &crate::pdf::native::PdfReopen,
    page_idx: usize,
) -> bool {
    let listed = single_block_pages.is_some_and(|pages| u32::try_from(page_number).is_ok_and(|n| pages.contains(&n)));
    listed
        && !ocr_page_document(lazy_pdf_render_state, fallback_pdf_state, content, page_reopen)
            .is_some_and(|doc| crate::pdf::scan_detect::carries_scan_raster(doc, page_idx))
}

/// The document the page-classification helpers above read: the render state when it is open,
/// else the lazily opened fallback handle.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn ocr_page_document<'a>(
    lazy_pdf_render_state: Option<&'a FullPdfRenderState>,
    fallback_pdf_state: &'a mut Option<Option<xberg_native_pdf::PdfDocument>>,
    content: Option<&bytes::Bytes>,
    page_reopen: &'a crate::pdf::native::PdfReopen,
) -> Option<&'a xberg_native_pdf::PdfDocument> {
    match lazy_pdf_render_state {
        Some((doc, _, _)) => Some(doc),
        None => fallback_render_document(fallback_pdf_state, content, page_reopen),
    }
}
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(test)]
fn render_one_full_pdf_ocr_page(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_idx: usize,
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> crate::Result<EncodedPage> {
    render_one_full_pdf_ocr_page_with_dpi(
        doc,
        page_rotations,
        page_idx,
        security_limits,
        images_config,
        None,
        &mut Vec::new(),
    )
    .map(|(page, _)| page)
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod error_source;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
mod source_dpi;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) use error_source::SourceImageBudgetExceeded;
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
use error_source::render_error_source;

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn render_one_full_pdf_ocr_page_with_dpi(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_idx: usize,
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    preprocessing_dpi: Option<i32>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<(EncodedPage, crate::pdf::render::OcrRasterDpi)> {
    #[cfg(test)]
    record_render_thread();
    // GH#1786 + GH#1796: the scan-density choice is made
    // per page HERE rather than in the batch loop above, so the parallel render keeps it. Doing
    // it in the caller would have serialized the batch again. ~keep
    let mut exceeded = false;
    // RGB8 straight from the canvas: the PNG this used to encode is built later, and only if a
    // consumer needs it, under the same render budget. ~keep
    let (rendered, dpi) = crate::pdf::render::render_pdf_ocr_rgb8_page_with_budget_evidence(
        doc,
        page_idx,
        images_config,
        security_limits,
        &mut exceeded,
        preprocessing_dpi,
        warnings,
    )
    .map_err(|error| {
        let message = format!("Failed to render page {page_idx} for OCR: {error:?}");
        crate::XbergError::Parsing {
            message,
            source: Some(render_error_source(error, exceeded)),
        }
    })?;
    let rotation = page_rotations.get(page_idx).copied().unwrap_or(0);
    let upright = upright_rgb8_page(rendered, rotation, security_limits, page_idx)?.into_rgb8();
    let (width, height) = upright.dimensions();
    Ok((
        (
            page_idx,
            PageSource::from_rgb8(upright.into_raw(), width, height)?,
            width,
            height,
        ),
        dpi,
    ))
}
/// Render every page in `page_range` for the `force_ocr` (whole-document) route, in parallel
/// across the configured thread budget -- the same mechanism
/// `render_selected_pages_from_document` uses for the sibling `force_ocr_pages` route (#1666).
/// Before this fix, `force_ocr` rendered each batch with a plain sequential loop regardless of
/// the thread budget, leaving rasterization a floor no thread count could lower on this
/// route even after #1666 fixed the sibling (#1796). `.par_iter().map(...).collect()` preserves
/// `page_range`'s order, matching the previous sequential loop's output order exactly. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(test)]
pub(super) fn render_full_pdf_ocr_batch(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_range: std::ops::Range<usize>,
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> crate::Result<Vec<EncodedPage>> {
    render_full_pdf_ocr_batch_with_dpi(
        doc,
        page_rotations,
        page_range,
        security_limits,
        images_config,
        None,
        &mut Vec::new(),
    )
    .map(|(pages, _)| pages)
}

/// Adds the render warnings of the batch to `warnings` when every page rendered; a failed batch
/// reports none.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn render_full_pdf_ocr_batch_with_dpi(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_range: std::ops::Range<usize>,
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    preprocessing_dpi: Option<i32>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<(Vec<EncodedPage>, PageRasterDpis)> {
    // rayon's work-stealing pool needs OS threads; wasm32 has none, so this falls back to a
    // sequential iterator there, matching `render_selected_pages_from_document`. ~keep
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        let (rendered, batch_warnings) = crate::pdf::render::par_render_pages_collecting_warnings(
            page_range.collect(),
            |page_idx, page_warnings| {
                render_one_full_pdf_ocr_page_with_dpi(
                    doc,
                    page_rotations,
                    page_idx,
                    security_limits,
                    images_config,
                    preprocessing_dpi,
                    page_warnings,
                )
            },
        )?;
        crate::core::diagnostics::dedup_extend_warnings(warnings, batch_warnings);
        Ok(partition_raster_dpis(rendered))
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        let mut batch_warnings = Vec::new();
        let rendered = page_range
            .map(|page_idx| {
                render_one_full_pdf_ocr_page_with_dpi(
                    doc,
                    page_rotations,
                    page_idx,
                    security_limits,
                    images_config,
                    preprocessing_dpi,
                    &mut batch_warnings,
                )
            })
            .collect::<crate::Result<Vec<_>>>()?;
        crate::core::diagnostics::dedup_extend_warnings(warnings, batch_warnings);
        Ok(partition_raster_dpis(rendered))
    }
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn valid_page_indices(page_indices: &[usize], page_count: usize) -> Vec<usize> {
    page_indices
        .iter()
        .copied()
        .filter(|&idx| {
            if idx < page_count {
                true
            } else {
                tracing::warn!(
                    page = idx + 1,
                    page_count,
                    "force_ocr_pages: page {} is out of range (document has {} pages), skipping",
                    idx + 1,
                    page_count
                );
                false
            }
        })
        .collect()
}
/// Render one page: the per-page body `render_selected_pages_from_document` runs, either in
/// parallel across the thread pool or sequentially on `wasm32` (which has no OS threads for
/// rayon's work-stealing pool to use).
#[cfg(all(
    any(feature = "ocr", feature = "ocr-pipeline"),
    feature = "pdf",
    any(paddle_ocr, test)
))]
pub(super) fn render_one_selected_page(
    doc: &xberg_native_pdf::PdfDocument,
    rotation: u32,
    idx: usize,
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    preprocessing_dpi: Option<i32>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<raster_dpi::PageWithDpi> {
    render_one_page(
        doc,
        rotation,
        idx,
        security_limits,
        PageLook {
            images_config,
            text_ink: true,
        },
        preprocessing_dpi,
        warnings,
    )
}

/// How a page is rendered for its read.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) struct PageLook<'a> {
    pub(super) images_config: Option<&'a crate::core::config::ImageExtractionConfig>,
    /// Paint the native text of the page.
    pub(super) text_ink: bool,
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn render_one_page(
    doc: &xberg_native_pdf::PdfDocument,
    rotation: u32,
    idx: usize,
    security_limits: &crate::extractors::security::SecurityLimits,
    look: PageLook<'_>,
    preprocessing_dpi: Option<i32>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> crate::Result<raster_dpi::PageWithDpi> {
    #[cfg(test)]
    record_render_thread();
    let mut exceeded = false;
    let render = if look.text_ink {
        crate::pdf::render::render_pdf_ocr_rgb8_page_with_budget_evidence
    } else {
        crate::pdf::render::render_pdf_ocr_rgb8_page_without_text
    };
    // The page's RGB8 pixels straight from the canvas: the PNG this used to encode was decoded
    // right back to RGB8, and the bridge yields those exact pixels under the same budget. ~keep
    let (rendered, dpi) = render(
        doc,
        idx,
        look.images_config,
        security_limits,
        &mut exceeded,
        preprocessing_dpi,
        warnings,
    )
    .map_err(|error| {
        let message = format!("Failed to render PDF page {}: {}", idx + 1, error);
        crate::XbergError::Parsing {
            message,
            source: Some(render_error_source(error, exceeded)),
        }
    })?;
    Ok(((idx, upright_rgb8_page(rendered, rotation, security_limits, idx)?), dpi))
}

/// Admit turning a held `width` x `height` RGB8 page of `held` bytes a quarter turn.
///
/// Charged as the allocations that exist while the turn runs: the held page and its turned RGB8
/// copy (three bytes a pixel). Nothing is decoded or encoded by a turn of pixels, and a PNG form is
/// made later, under its own charge, only when a consumer asks for it. The PNG route's decode,
/// turn and re-encode charge (13 bytes a pixel) refused a 2550x3300 page the render planner had
/// admitted (11 bytes a pixel at render time), so the same scanned page that OCR'd upright failed
/// to OCR once the PDF declared `/Rotate`. ~keep
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn validate_page_turn(
    width: u32,
    height: u32,
    held: usize,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<()> {
    let live = u64::try_from(held).unwrap_or(u64::MAX);
    let turned = u64::from(width).saturating_mul(u64::from(height)).saturating_mul(3);
    crate::extraction::image_decode::validate_image_live_bytes(width, height, live, turned, security_limits)
}

/// The rendered page as an upright RGB8 image: `xberg_native_pdf` has applied `/Rotate`, so the
/// inverse quarter turn is applied once, admitted beside the rendered raster it copies.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
fn upright_rgb8_page(
    rendered: xberg_native_pdf::rendering::Rgb8Raster,
    rotation: u32,
    security_limits: &crate::extractors::security::SecurityLimits,
    idx: usize,
) -> crate::Result<image::DynamicImage> {
    let (width, height) = (rendered.width, rendered.height);
    let img = image::RgbImage::from_raw(width, height, rendered.data).ok_or_else(|| crate::XbergError::Parsing {
        message: format!("Rendered page {} does not hold {width}x{height} RGB pixels", idx + 1),
        source: None,
    })?;
    let correction = crate::pdf::render::ocr_page_correction_degrees(rotation);
    if correction != 0 {
        validate_page_turn(width, height, img.as_raw().len(), security_limits)?;
    }
    Ok(crate::pdf::render::rotate_dynamic_image(
        image::DynamicImage::ImageRgb8(img),
        correction,
    ))
}

/// Render every page in `page_indices`, in parallel across the configured thread budget.
///
/// PDF page rasterization (the pixels-from-vectors work inside `render_page_with_safeguards`)
/// is CPU-bound and, per page, independent of every other page: `xberg_native_pdf::PdfDocument`
/// is documented `Send + Sync` for exactly this reason (its own doc comment: "warm cache hits
/// stay fully parallel"). Rendering used to run in a plain sequential loop regardless of the
/// thread budget, while the sibling PNG-encode step a few lines away in `pipeline.rs` already
/// used `.par_iter()` -- so widening the thread budget only ever widened the OCR
/// recognition and encode stages, leaving rasterization as a floor no thread count could lower
/// (issue #1666). `.par_iter().map(...).collect()` preserves `page_indices`' order, matching
/// the previous sequential loop's output order exactly.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(test)]
pub(super) fn render_selected_pages_from_document(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_indices: &[usize],
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> (RenderedPages, PageRenderFailures) {
    let (pages, failures, _) =
        render_selected_pages_with_dpi(doc, page_rotations, page_indices, security_limits, images_config, None);
    (pages, failures)
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
#[cfg(test)]
pub(super) fn render_selected_pages_with_dpi(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_indices: &[usize],
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    preprocessing_dpi: Option<i32>,
) -> (RenderedPages, PageRenderFailures, PageRasterDpis) {
    render_selected_pages_with_image_config(
        doc,
        page_rotations,
        page_indices,
        security_limits,
        |_| PageLook {
            images_config,
            text_ink: true,
        },
        preprocessing_dpi,
        &mut Vec::new(),
    )
}

/// Filter `page_indices` through the configured render-admission hook before any raster is
/// allocated. A page the hook skips is omitted; an unset hook returns every page unchanged.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn admit_render_pages<'a>(
    doc: &xberg_native_pdf::PdfDocument,
    page_indices: &[usize],
    security_limits: &crate::extractors::security::SecurityLimits,
    images_config: impl Fn(usize) -> Option<&'a crate::core::config::ImageExtractionConfig> + Sync,
    preprocessing_dpi: Option<i32>,
    admission_hook: Option<&crate::core::config::RenderAdmissionHook>,
) -> Vec<usize> {
    let Some(hook) = admission_hook else {
        return page_indices.to_vec();
    };
    page_indices
        .iter()
        .copied()
        .filter(|&idx| {
            let Some((planned_width, planned_height)) = crate::pdf::render::planned_pdf_ocr_render_dimensions(
                doc,
                idx,
                images_config(idx),
                security_limits,
                preprocessing_dpi,
            ) else {
                return true;
            };
            let decision = hook.admit(crate::core::config::RenderAdmissionRequest {
                page_index: idx,
                planned_width,
                planned_height,
            });
            if decision == crate::core::config::RenderAdmissionDecision::Skip {
                tracing::debug!(
                    page = idx + 1,
                    planned_width,
                    planned_height,
                    "OCR render admission skipped page before rasterization"
                );
                crate::core::extractor::cacheability::block_outer_result_publication();
                false
            } else {
                true
            }
        })
        .collect()
}

/// The render warnings of each page, by page index.
#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) type PageWarnings = Vec<(usize, Vec<crate::types::ProcessingWarning>)>;

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn render_selected_pages_with_image_config<'a>(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_indices: &[usize],
    security_limits: &crate::extractors::security::SecurityLimits,
    look: impl Fn(usize) -> PageLook<'a> + Sync,
    preprocessing_dpi: Option<i32>,
    warnings: &mut PageWarnings,
) -> (RenderedPages, PageRenderFailures, PageRasterDpis) {
    // rayon's work-stealing pool needs OS threads; wasm32 has none, so this falls back to a
    // sequential iterator there, matching the same gate used for the PNG-encode parallel path
    // in `pipeline.rs`. ~keep
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        let rendered =
            crate::pdf::render::par_render_pages_collecting_results(page_indices.to_vec(), |idx, page_warnings| {
                render_one_page(
                    doc,
                    page_rotations.get(idx).copied().unwrap_or(0),
                    idx,
                    security_limits,
                    look(idx),
                    preprocessing_dpi,
                    page_warnings,
                )
            });
        let mut outcomes = Vec::with_capacity(rendered.len());
        for (idx, outcome, page_warnings) in rendered {
            outcomes.push((idx, outcome));
            warnings.push((idx, page_warnings));
        }
        partition_page_render_outcomes(outcomes)
    }
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    {
        let outcomes = page_indices
            .iter()
            .map(|&idx| {
                let mut page_warnings = Vec::new();
                let outcome = render_one_page(
                    doc,
                    page_rotations.get(idx).copied().unwrap_or(0),
                    idx,
                    security_limits,
                    look(idx),
                    preprocessing_dpi,
                    &mut page_warnings,
                );
                warnings.push((idx, page_warnings));
                (idx, outcome)
            })
            .collect();
        partition_page_render_outcomes(outcomes)
    }
}

#[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
pub(super) fn share_rendered_page_images(
    page_images: Vec<(usize, image::DynamicImage)>,
) -> Vec<(usize, std::sync::Arc<image::DynamicImage>)> {
    page_images
        .into_iter()
        .map(|(page_idx, image)| (page_idx, std::sync::Arc::new(image)))
        .collect()
}
#[cfg(test)]
mod thread_probe;
#[cfg(all(test, feature = "liter-llm", feature = "pdf"))]
mod vlm_xobject_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
mod xobject_text_tests;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(super) use thread_probe::RENDER_CALL_THREAD_NAMES;
#[cfg(all(test, feature = "ocr", feature = "pdf"))]
pub(super) use thread_probe::clear_render_call_thread_ids;
#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
use thread_probe::record_render_thread;
