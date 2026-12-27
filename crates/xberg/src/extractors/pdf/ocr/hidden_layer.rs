use crate::core::config::{ExtractionConfig, VlmFallbackPolicy};
use crate::ocr::processor::{light_page_foreground_mode, lower_mode_mask_has_text_structure};
use crate::plugins::OcrBackend;
use image::{GrayImage, ImageBuffer, Luma, Rgb, imageops};
use std::ops::Range;
use std::sync::Arc;
use xberg_native_pdf::content::Operator;
use xberg_native_pdf::content::parser::visit_complete_content_stream;
use xberg_native_pdf::decoders::{
    Ascii85Decoder, DecodeParams, FlateDecoder, StreamDecoder, decode_complete_group4, decode_predictor,
};
use xberg_native_pdf::document::{PageRotation, ReadingOrder};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::object::Object;
use xberg_native_pdf::{PdfDocument, PdfFilter};

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[path = "hidden_layer/embedded_gap.rs"]
mod embedded_gap;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) use embedded_gap::embedded_gap_placement;
mod placed_lines;
pub(in crate::extractors::pdf::ocr) use placed_lines::{
    drop_hidden_lines_in_tables, lines_not_read_in_place, place_lines,
};
#[path = "hidden_layer/visible_raster.rs"]
mod visible_raster;
pub(in crate::extractors::pdf) use visible_raster::VisibleRasterProof;

mod ccitt_params;
use ccitt_params::{decode_is_inverted, supported_group4_params};
mod layer_judgement;
pub(super) use layer_judgement::{
    confident_read_replaces_layer, layer_is_page_sized, layer_is_short, layer_is_transcript_of_picture,
    layer_judged_plausible, pages_to_probe,
};
mod source_audit;
use source_audit::audited_image_name;
mod unlisted_ccitt;

const MAX_CONTENT_BYTES: usize = 64 * 1024;
const MAX_OPERATORS: usize = 4096;
// Operator limit of the filtered two-stream audit: an average of four bytes per operator in MAX_CONTENT_BYTES.
const MAX_AUDIT_OPERATORS: usize = MAX_CONTENT_BYTES / 4;
const MAX_PREVIEW_PIXELS: usize = 1024 * 1024;
const MIN_TRAILING_INK_RUNS: usize = 4;
const MIN_TRAILING_WIDTH_IN_LINE_HEIGHTS: usize = 3;

// This lane recovers invisible scan layers. Caller-selected OCR and projection policies
// retain their original routes. ~keep
pub(super) fn stock_backend(config: &ExtractionConfig) -> Option<Arc<dyn OcrBackend>> {
    if config.ocr.is_none() && !crate::plugins::registry::automatic_ocr_backend_is_registered(config.plugins()) {
        return None;
    }
    let resolved = config.ocr_or_default();
    let ocr = &*resolved;
    // ~keep The name only, not the stock-profile capability: the route requires the built-in object below.
    if !preserves_requested_projection(config)
        || !crate::plugins::registry::backend_is(&ocr.backend, crate::plugins::registry::TESSERACT)
        || ocr.tesseract_config.is_some()
        || ocr.preprocessing.is_some()
        || ocr.pipeline.is_some()
        || ocr.has_tuning_backend_options()
        || ocr.output_format.is_some()
        || ocr.element_config.is_some()
        || ocr.quality_thresholds.is_some()
        || ocr.paddle_ocr_settings.is_some()
        || ocr.numeric_repair
        || !matches!(ocr.vlm_fallback, VlmFallbackPolicy::Disabled)
    {
        return None;
    }
    let registry = config.plugins().ocr();
    let registry = registry.read();
    let backend = registry.get(&ocr.backend).ok()?;
    registry.is_builtin_tesseract(&backend).then_some(backend)
}

fn preserves_requested_projection(config: &ExtractionConfig) -> bool {
    !config.requests_scanned_pages()
        && !config.include_document_structure
        && config.images.as_ref().is_none_or(|images| !images.include_page_rasters)
        && config.ocr_near_empty_fallback != Some(false)
        && config.pdf_options.as_ref().is_none_or(|pdf| {
            !pdf.has_nonzero_raw_margins()
                && !pdf.reading_order
                && pdf.backend == crate::core::config::PdfBackend::Native
                && pdf.hierarchy.is_none()
                && !pdf.ocr_inline_images
        })
}

pub(in crate::extractors::pdf) fn preview_byte_limit(config: &ExtractionConfig) -> usize {
    let default_limits = crate::extractors::security::SecurityLimits::default();
    let limit = config
        .security_limits
        .as_ref()
        .unwrap_or(&default_limits)
        .max_content_size;
    config
        .ocr
        .as_ref()
        .and_then(|ocr| ocr.security_limits.as_ref())
        .map_or(limit, |ocr_limits| limit.min(ocr_limits.max_content_size))
}

pub(super) fn preview_page_limit(config: &ExtractionConfig) -> usize {
    let default_limits = crate::extractors::security::SecurityLimits::default();
    let limit = config
        .security_limits
        .as_ref()
        .unwrap_or(&default_limits)
        .max_iterations;
    config
        .ocr
        .as_ref()
        .and_then(|ocr| ocr.security_limits.as_ref())
        .map_or(limit, |ocr_limits| limit.min(ocr_limits.max_iterations))
}

/// Preview work units that one `max_iterations` step buys. A unit is a pixel or edge visit, far
/// finer than the object-level iteration the limit counts. The default limit of 10 million
/// iterations buys 160 million units: five 300 dpi letter pages (27 million each), not six.
const PREVIEW_WORK_PER_ITERATION: usize = 16;

/// Per-page budgets in the document ceiling: 6 x `16 * max_iterations`, 960 million units at the
/// default. Measured on an AMD EPYC 7B12 with the release profile (fat LTO) over 500 pages (35
/// audited at 300 dpi, 11 at 5000x5500), the full ceiling costs 3 to 4 s of decode, about 3.7 ms per
/// million units (15 s without LTO); #2712's 1.1 to 2.5 ms was low and this supersedes it. A 300 dpi
/// page costs 27 million units, so a longer scan is audited for its first 35 pages (#2730).
const PREVIEW_FULL_BUDGET_PAGES: usize = 6;

/// Preview work for one document: each page may spend up to the per-page limit derived from
/// `max_iterations`, and all pages together up to [`PREVIEW_FULL_BUDGET_PAGES`] per-page limits.
pub(super) struct PreviewWorkBudget {
    per_page: usize,
    remaining: usize,
}

impl PreviewWorkBudget {
    pub(super) fn new(config: &ExtractionConfig) -> Self {
        Self::with_pages(
            preview_page_limit(config).saturating_mul(PREVIEW_WORK_PER_ITERATION),
            PREVIEW_FULL_BUDGET_PAGES,
        )
    }

    fn with_pages(per_page: usize, pages: usize) -> Self {
        Self {
            per_page,
            remaining: per_page.saturating_mul(pages),
        }
    }

    /// Run one page's probe under the per-page limit, capped by what the document has left, and
    /// charge the document for the work the page debited. A refused charge debits nothing.
    pub(super) fn probe_page<R>(&mut self, probe: impl FnOnce(&mut usize) -> R) -> R {
        let mut page_work = self.per_page.min(self.remaining);
        let granted = page_work;
        let result = probe(&mut page_work);
        self.remaining = self.remaining.saturating_sub(granted.saturating_sub(page_work));
        result
    }
}

/// The work limits of the hidden-layer probe, for a check that draws a page before the probe runs. A page
/// that the probe cannot afford is not drawn either, so it keeps its native text.
pub(in crate::extractors::pdf) struct PageAdmission {
    work: PreviewWorkBudget,
    pages_left: usize,
    /// The work left for the search on pages that it refuses. ~keep
    refused_left: usize,
    next: usize,
}

impl PageAdmission {
    pub(in crate::extractors::pdf) fn new(config: &ExtractionConfig) -> Self {
        Self {
            work: PreviewWorkBudget::new(config),
            pages_left: preview_page_limit(config),
            refused_left: unlisted_ccitt::MAX_WORK * PREVIEW_FULL_BUDGET_PAGES,
            next: 0,
        }
    }

    /// Whether the limits let a check draw `page`. Ask for the pages in document order. The probe spends in
    /// that order, so the pages before this one spend first, but only once a page has a picture to pay for:
    /// a document without such a picture is not searched for one. ~keep
    pub(in crate::extractors::pdf) fn admits(&mut self, doc: &PdfDocument, page: usize) -> bool {
        let Some(pages_left) = self.pages_left.checked_sub(1) else {
            return false;
        };
        let Some(work) = page_ccitt_work(doc, page) else {
            return false;
        };
        // The cost of a picture that is not in the list is not known. ~keep
        if unlisted_ccitt::may_draw_unlisted_ccitt(doc, page, &mut self.refused_left) {
            return false;
        }
        if work > 0 {
            for earlier in self.next..page {
                if let Some(work) = page_ccitt_work(doc, earlier) {
                    self.spend(work);
                }
            }
            self.next = page + 1;
            if !self.spend(work) {
                return false;
            }
        }
        self.pages_left = pages_left;
        true
    }

    fn spend(&mut self, work: usize) -> bool {
        self.work
            .probe_page(|left| {
                *left = left.checked_sub(work)?;
                Some(())
            })
            .is_some()
    }
}

/// The work that the CCITT pictures of a page cost. `None` when the pictures cannot be listed or the sum is
/// too large to count.
fn page_ccitt_work(doc: &PdfDocument, page: usize) -> Option<usize> {
    doc.page_image_handles(page)
        .ok()?
        .iter()
        .filter(|handle| handle.filter_chain.contains(&PdfFilter::CCITTFaxDecode))
        .try_fold(0_usize, |sum, handle| {
            let pixels = (handle.width as usize).checked_mul(handle.height as usize)?;
            sum.checked_add(ccitt_work(pixels, usize::try_from(handle.byte_size_compressed).ok()?)?)
        })
}

/// The work that the decode of one CCITT picture costs.
fn ccitt_work(pixels: usize, encoded_bytes: usize) -> Option<usize> {
    // A unit is a pixel/edge visit or a bounded prefix probe, not an individual bit
    // inspection. Charge packing, grayscale expansion, and the forward edge walk
    // by pixel. Each Huffman code tests at most 104 prefixes and consumes at least
    // two bits. The rest of the per-bit allowance covers mode probes and backward
    // steps (at most three columns). A terminal bad code can consume zero bits.
    const WORK_PER_PIXEL: usize = 3;
    const WORK_PER_ENCODED_BIT: usize = 64;
    const TERMINAL_CODE_WORK: usize = 128;
    let input = encoded_bytes.checked_mul(8)?.checked_mul(WORK_PER_ENCODED_BIT)?;
    pixels
        .checked_mul(WORK_PER_PIXEL)?
        .checked_add(input)?
        .checked_add(TERMINAL_CODE_WORK)
}

/// Whether the OCR probe reads a page. `needed` is the coverage verdict of [`needs_ocr`]: `None`
/// when the source audit refused the page, `Some(false)` when the invisible layer covers every ink
/// band. A covered layer is read unless the language check judged it plausible prose.
pub(super) fn probes_page(needed: Option<bool>, layer_judged_plausible: bool) -> bool {
    needed == Some(true) || (needed == Some(false) && !layer_judged_plausible)
}

pub(super) fn needs_ocr(
    doc: &PdfDocument,
    page: usize,
    byte_limit: usize,
    remaining_preview_work: &mut usize,
    is_cancelled: impl Fn() -> bool,
) -> Option<bool> {
    if is_cancelled() {
        return None;
    }
    let (frame, content) = page_frame_and_contents(doc, page)?;
    let name = audited_image_name(doc, page, &content, byte_limit, remaining_preview_work)?;
    let source = image_source(doc, page, &name)?;
    let handles = doc.page_image_handles(page).ok()?;
    let [handle] = handles.as_slice() else {
        return None;
    };
    if handle.is_inline
        || handle.width != source.width
        || handle.height != source.height
        || handle.rotation_degrees != 0.0
        || !covers_frame(handle.bbox, frame)
        || is_cancelled()
    {
        return None;
    }
    let size = preview_size(handle.bbox, &source, byte_limit)?;
    let boxes = native_boxes(doc, page, frame)?;
    if is_cancelled() {
        return None;
    }
    let decode_limit = source.decode_budget(byte_limit, boxes.capacity())?;
    source.charge_ccitt_work(remaining_preview_work)?;
    let samples = source.decode_samples(decode_limit)?;
    let preview = gray_preview(&samples, &source, size)?;
    Some(!is_cancelled() && has_uncovered_text(&preview, handle.bbox, &boxes))
}

pub(super) fn page_frame_and_contents(doc: &PdfDocument, page: usize) -> Option<(Rect, Object)> {
    if doc.is_encrypted()
        || !matches!(
            doc.get_page_rotation_status(page).ok()?,
            PageRotation::Absent | PageRotation::Valid(0)
        )
    {
        return None;
    }
    let page_object = doc.get_page(page).ok()?;
    let dictionary = page_object.as_dict()?;
    if ["Annots", "Group", "UserUnit"]
        .iter()
        .any(|key| dictionary.contains_key(*key))
    {
        return None;
    }
    let media = resolved_page_box(doc, dictionary.get("MediaBox")?)?;
    if let Some(crop) = dictionary.get("CropBox")
        && resolved_page_box(doc, crop)? != media
    {
        return None;
    }
    let contents = doc.resolve_object(dictionary.get("Contents")?).ok()?;
    Some((media, contents))
}

/// Certify one literal native line painted above a raster by a simple page stream.
pub(super) fn has_visible_native_line(doc: &PdfDocument, layer: &str, byte_limit: usize) -> bool {
    const MAX_AUDITED_LINE_BYTES: usize = 128;
    if layer.len() > MAX_AUDITED_LINE_BYTES {
        return false;
    }
    let verify = || {
        let (frame, content) = page_frame_and_contents(doc, 0)?;
        let Object::Stream { dict, data } = content else {
            return None;
        };
        if dict.contains_key("DecodeParms") {
            return None;
        }
        let filters = stream_filters(dict.get("Filter"))?;
        let bytes = decode_probe_stream(&data, filters, MAX_CONTENT_BYTES.min(byte_limit / 4), byte_limit)?;
        let fonts = simple_font_resources(doc, 0)?;
        let image = painted_literal_image(&bytes, layer, |font| fonts.contains_key(font))?;
        let resources = doc.get_page_resources(0).ok()?;
        let xobjects = doc.resolve_object(resources.as_dict()?.get("XObject")?).ok()?;
        let Object::Stream { dict, .. } = doc.resolve_object(xobjects.as_dict()?.get(&image)?).ok()? else {
            return None;
        };
        if dict.get("Subtype").and_then(Object::as_name) != Some("Image")
            || *doc.get_page_content_shared(0).ok()? != bytes
        {
            return None;
        }
        let images = doc.page_image_handles(0).ok()?;
        let [image] = images.as_slice() else { return None };
        if image.is_inline || image.rotation_degrees != 0.0 || !covers_frame(image.bbox, frame) {
            return None;
        }
        native_line_glyphs(doc, layer, frame)
    };
    let Some(glyphs) = verify() else { return false };
    match xberg_native_pdf::rendering::exact_text_show_has_contrast(doc, layer.as_bytes(), &glyphs, byte_limit) {
        Ok(visible) => visible,
        Err(error) => {
            tracing::debug!(%error, "could not verify painted native line contrast");
            false
        }
    }
}

fn native_line_glyphs(doc: &PdfDocument, layer: &str, frame: Rect) -> Option<Vec<Rect>> {
    let chars = doc.extract_chars(0).ok()?;
    if !chars
        .iter()
        .map(|character| character.char)
        .filter(|c| !c.is_whitespace())
        .eq(layer.chars().filter(|c| !c.is_whitespace()))
    {
        return None;
    }
    chars
        .iter()
        .filter(|character| !character.char.is_whitespace())
        .map(|character| {
            let bounds = character.bbox;
            (character.rotation_degrees == 0.0
                && finite_box(bounds)
                && bounds.left() >= frame.left()
                && bounds.right() <= frame.right()
                && bounds.top() >= frame.top()
                && bounds.bottom() <= frame.bottom())
            .then_some(bounds)
        })
        .collect()
}

fn painted_literal_image(content: &[u8], layer: &str, font_is_known: impl Fn(&str) -> bool) -> Option<String> {
    let mut depth = 0usize;
    let mut inside_text = false;
    let mut known_font = false;
    let mut painted = false;
    let mut image = None;
    let complete = visit_complete_content_stream(content, MAX_OPERATORS, |op| {
        match op {
            Operator::SaveState if !inside_text && !painted => depth += 1,
            Operator::RestoreState if !inside_text && depth > 0 => depth -= 1,
            Operator::Cm { a, b, c, d, e, f } if !inside_text && !painted && positive_axis_matrix(a, b, c, d, e, f) => {
            }
            Operator::Do { name } if !inside_text && !painted && image.is_none() => image = Some(name),
            Operator::SetFillRgb { r, g, b }
                if !inside_text && [r, g, b].into_iter().all(|v| (0.0..=1.0).contains(&v)) => {}
            Operator::BeginText if !inside_text && depth == 0 => inside_text = true,
            Operator::EndText if inside_text => inside_text = false,
            Operator::Tf { font, size } if inside_text && size.is_finite() && size > 0.0 && font_is_known(&font) => {
                known_font = true;
            }
            Operator::Tr { render: 0 } | Operator::TStar if inside_text => {}
            Operator::TL { leading } if inside_text && leading.is_finite() => {}
            Operator::Tm { a, b, c, d, e, f } if inside_text && positive_axis_matrix(a, b, c, d, e, f) => {}
            Operator::Tj { text }
                if inside_text
                    && known_font
                    && !painted
                    && image.is_some()
                    && text.iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b' ')
                    && std::str::from_utf8(&text).is_ok_and(|text| text.trim() == layer) =>
            {
                painted = true;
            }
            _ => return false,
        }
        true
    })
    .ok()?;
    (complete && depth == 0 && !inside_text && painted)
        .then_some(image)
        .flatten()
}

fn positive_axis_matrix(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> bool {
    a.is_finite() && d.is_finite() && a > 0.0 && d > 0.0 && b == 0.0 && c == 0.0 && e.is_finite() && f.is_finite()
}

fn resolved_page_box(doc: &PdfDocument, object: &Object) -> Option<Rect> {
    let resolved = doc.resolve_object(object).ok()?;
    let [x0, y0, x1, y1] = resolved.as_array()?.as_slice() else {
        return None;
    };
    let number = |value: &Object| match doc.resolve_object(value).ok()? {
        Object::Real(value) => Some(value as f32),
        Object::Integer(value) => Some(value as f32),
        _ => None,
    };
    let (x0, y0, x1, y1) = (number(x0)?, number(y0)?, number(x1)?, number(y1)?);
    let bounds = Rect::new(x0, y0, x1 - x0, y1 - y0);
    finite_box(bounds).then_some(bounds)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StreamFilters {
    Raw,
    Flate,
    Ascii85Flate,
}

pub(super) fn stream_filters(filter: Option<&Object>) -> Option<StreamFilters> {
    let filters = match filter {
        None => return Some(StreamFilters::Raw),
        Some(filter @ Object::Name(_)) => std::slice::from_ref(filter),
        Some(Object::Array(filters)) => filters.as_slice(),
        _ => return None,
    };
    match filters {
        [filter] if filter.as_name() == Some("FlateDecode") => Some(StreamFilters::Flate),
        [a, b] if a.as_name() == Some("ASCII85Decode") && b.as_name() == Some("FlateDecode") => {
            Some(StreamFilters::Ascii85Flate)
        }
        _ => None,
    }
}

pub(super) fn decode_exact_flate(compressed: &[u8], expected: usize) -> Option<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};

    let capacity = expected.checked_add(1)?;
    let mut samples = Vec::new();
    samples.try_reserve_exact(capacity).ok()?;
    samples.resize(capacity, 0);
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress(compressed, &mut samples, FlushDecompress::Finish)
        .ok()?;
    if status != Status::StreamEnd
        || decoder.total_out() != expected as u64
        || decoder.total_in() != compressed.len() as u64
    {
        return None;
    }
    samples.truncate(expected);
    Some(samples)
}

pub(super) fn decode_probe_stream(
    data: &[u8],
    filters: StreamFilters,
    output_limit: usize,
    byte_limit: usize,
) -> Option<Vec<u8>> {
    // Native's decoder rejects output that reaches its exclusive limit.
    let limit = output_limit
        .checked_add(1)?
        .min(usize::try_from(FlateDecoder::default().max_decompressed_bytes).ok()?);
    if output_limit == 0 || limit == 0 || data.len() > byte_limit {
        return None;
    }
    match filters {
        StreamFilters::Raw => (data.len() < limit).then(|| data.to_vec()),
        StreamFilters::Flate => FlateDecoder::with_limit(limit as u64).decode(data, limit).ok(),
        StreamFilters::Ascii85Flate => {
            // A one-byte zero group can emit four bytes. Bound the wrapper before
            // allocation because ASCII85's decoder ignores the trait's byte limit.
            if data.len().checked_mul(8)? > byte_limit {
                return None;
            }
            let unwrapped = Ascii85Decoder.decode(data, byte_limit).ok()?;
            FlateDecoder::with_limit(limit as u64).decode(&unwrapped, limit).ok()
        }
    }
}

enum ImageEncoding {
    Stream {
        filters: StreamFilters,
        predictor: Option<DecodeParams>,
    },
    CcittGroup4 {
        /// Whether a black pixel's gray level is light once `/BlackIs1` and `/Decode` apply.
        black_is_light: bool,
    },
}

struct ImageSource {
    width: u32,
    height: u32,
    channels: usize,
    data: bytes::Bytes,
    encoding: ImageEncoding,
}

impl ImageSource {
    fn decoded_size(&self) -> Option<usize> {
        (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(self.channels)
    }

    fn inflated_size(&self, predictor: Option<&DecodeParams>) -> Option<usize> {
        if let Some(params) = predictor {
            params.checked_bytes_per_row().ok()?.checked_mul(self.height as usize)
        } else {
            self.decoded_size()
        }
    }

    fn charge_ccitt_work(&self, remaining: &mut usize) -> Option<()> {
        if matches!(self.encoding, ImageEncoding::CcittGroup4 { .. }) {
            *remaining = remaining.checked_sub(ccitt_work(self.decoded_size()?, self.data.len())?)?;
        }
        Some(())
    }

    fn decode_budget(&self, byte_limit: usize, box_capacity: usize) -> Option<usize> {
        match self.encoding {
            ImageEncoding::CcittGroup4 { .. } => byte_limit.checked_sub(box_capacity.checked_mul(size_of::<Rect>())?),
            ImageEncoding::Stream { .. } => Some(byte_limit),
        }
    }

    fn decode_samples(&self, byte_limit: usize) -> Option<Vec<u8>> {
        let ImageEncoding::Stream { filters, predictor } = &self.encoding else {
            let ImageEncoding::CcittGroup4 { black_is_light } = self.encoding else {
                return None;
            };
            return self.decode_group4_samples(byte_limit, black_is_light);
        };
        let expected = self.inflated_size(predictor.as_ref())?;
        let inflated = decode_probe_stream(&self.data, *filters, expected, byte_limit)?;
        if inflated.len() != expected {
            return None;
        }
        let samples = if let Some(params) = predictor {
            decode_predictor(&inflated, params).ok()?
        } else {
            inflated
        };
        (samples.len() == self.decoded_size()?).then_some(samples)
    }

    fn decode_group4_samples(&self, byte_limit: usize, black_is_light: bool) -> Option<Vec<u8>> {
        let width = u16::try_from(self.width).ok()?;
        let columns = usize::from(width);
        let row_bytes = columns.div_ceil(8);
        let packed_bytes = row_bytes.checked_mul(self.height as usize)?;
        let gray_bytes = self.decoded_size()?;
        if self.data.len().checked_add(packed_bytes)?.checked_add(gray_bytes)? > byte_limit {
            return None;
        }
        let packed = decode_complete_group4(&self.data, width, self.height, byte_limit).ok()?;
        let mut samples = Vec::new();
        samples.try_reserve_exact(gray_bytes).ok()?;
        for row in packed.chunks_exact(row_bytes) {
            for x in 0..columns {
                let black = row[x / 8] & (0x80 >> (x % 8)) != 0;
                samples.push(if black == black_is_light { 255 } else { 0 });
            }
        }
        Some(samples)
    }
}

fn image_source(doc: &PdfDocument, page: usize, name: &str) -> Option<ImageSource> {
    let resources = doc.get_page_resources(page).ok()?;
    let resources = resources.as_dict()?;
    let xobjects = doc.resolve_object(resources.get("XObject")?).ok()?;
    let Object::Stream { dict, data } = doc.resolve_object(xobjects.as_dict()?.get(name)?).ok()? else {
        return None;
    };
    let channels = match dict.get("ColorSpace")?.as_name()? {
        "DeviceRGB" => 3,
        "DeviceGray" => 1,
        _ => return None,
    };
    if dict.get("Subtype")?.as_name()? != "Image"
        || ["Mask", "SMask", "SMaskInData", "ImageMask", "Alternates", "OC"]
            .iter()
            .any(|key| dict.contains_key(*key))
        || resources.contains_key("ColorSpace")
    {
        return None;
    }
    let width = u32::try_from(dict.get("Width")?.as_integer()?).ok()?;
    let height = u32::try_from(dict.get("Height")?.as_integer()?).ok()?;
    let bits = dict.get("BitsPerComponent")?.as_integer()?;
    let filter = dict.get("Filter");
    let parameters = dict.get("DecodeParms");
    let encoding = if filter.and_then(Object::as_name) == Some("CCITTFaxDecode") {
        if bits != 1 || channels != 1 {
            return None;
        }
        let black_is_1 = supported_group4_params(parameters?.as_dict()?, width, height)?;
        ImageEncoding::CcittGroup4 {
            black_is_light: black_is_1 != decode_is_inverted(dict.get("Decode"))?,
        }
    } else {
        if bits != 8 || dict.contains_key("Decode") {
            return None;
        }
        let filters = stream_filters(filter)?;
        let predictor = match parameters {
            None => None,
            Some(params) if matches!(filters, StreamFilters::Flate) => {
                Some(image_predictor(params.as_dict()?, width, channels)?)
            }
            Some(_) => return None,
        };
        ImageEncoding::Stream { filters, predictor }
    };
    Some(ImageSource {
        width,
        height,
        channels,
        data,
        encoding,
    })
}

pub(super) fn image_predictor(
    params: &std::collections::HashMap<String, Object>,
    width: u32,
    channels: usize,
) -> Option<DecodeParams> {
    if params.len() > 4
        || params
            .keys()
            .any(|key| !matches!(key.as_str(), "Predictor" | "Columns" | "Colors" | "BitsPerComponent"))
    {
        return None;
    }
    let defaults = DecodeParams::default();
    let sample_parameter = |key, default| {
        params
            .get(key)
            .map_or(Some(default), |value| usize::try_from(value.as_integer()?).ok())
    };
    let predictor = params.get("Predictor")?.as_integer()?;
    let columns = sample_parameter("Columns", defaults.columns)?;
    let colors = sample_parameter("Colors", defaults.colors)?;
    let bits_per_component = sample_parameter("BitsPerComponent", defaults.bits_per_component)?;
    if !(10..=15).contains(&predictor)
        || columns == 0
        || columns != width as usize
        || colors == 0
        || colors != channels
        || bits_per_component != 8
    {
        return None;
    }
    Some(DecodeParams {
        predictor,
        columns,
        colors,
        bits_per_component,
    })
}

fn finite_box(bounds: Rect) -> bool {
    [bounds.x, bounds.y, bounds.width, bounds.height]
        .into_iter()
        .all(f32::is_finite)
        && bounds.width > 0.0
        && bounds.height > 0.0
}

fn covers_frame(image: Rect, frame: Rect) -> bool {
    let (x, y, w, h) = (
        f64::from(image.x),
        f64::from(image.y),
        f64::from(image.width),
        f64::from(image.height),
    );
    let (fx, fy, fw, fh) = (
        f64::from(frame.x),
        f64::from(frame.y),
        f64::from(frame.width),
        f64::from(frame.height),
    );
    finite_box(image)
        && x >= fx
        && y >= fy
        && x + w <= fx + fw
        && y + h <= fy + fh
        && w * h >= fw * fh * crate::core::pipeline::FULL_PAGE_IMAGE_AREA_RATIO
}

fn simple_font_resources(doc: &PdfDocument, page: usize) -> Option<std::collections::HashMap<String, Object>> {
    // The optional geometry read must not inflate embedded fonts or CMaps through
    // Native's ordinary text decoder. Simple unembedded Type 1 fonts have no such streams.
    let resources = doc.get_page_resources(page).ok()?;
    let Object::Dictionary(fonts) = doc.resolve_object(resources.as_dict()?.get("Font")?).ok()? else {
        return None;
    };
    let simple = !fonts.is_empty()
        && fonts.len() <= MAX_OPERATORS
        && fonts.values().all(|font| {
            doc.resolve_object(font)
                .ok()
                .as_ref()
                .and_then(Object::as_dict)
                .is_some_and(|dict| {
                    dict.get("Subtype").and_then(Object::as_name) == Some("Type1")
                        && dict.get("BaseFont").and_then(Object::as_name).is_some()
                        && !dict.contains_key("FontDescriptor")
                        && !dict.contains_key("ToUnicode")
                        && dict.get("Encoding").is_none_or(|encoding| {
                            matches!(
                                encoding.as_name(),
                                Some("WinAnsiEncoding" | "MacRomanEncoding" | "StandardEncoding")
                            )
                        })
                })
        });
    simple.then_some(fonts)
}

fn native_boxes(doc: &PdfDocument, page: usize, frame: Rect) -> Option<Vec<Rect>> {
    let spans = doc
        .extract_spans_with_reading_order(page, ReadingOrder::TopToBottom)
        .ok()?;
    if spans.len() > MAX_OPERATORS {
        return None;
    }
    let mut boxes = Vec::new();
    for span in spans.into_iter().filter(|span| !span.text.trim().is_empty()) {
        let b = span.bbox;
        if span.rotation_degrees != 0.0 || !finite_box(b) || !frame.intersects(&b) {
            return None;
        }
        boxes.push(b);
    }
    (!boxes.is_empty()).then_some(boxes)
}

fn preview_size(bounds: Rect, source: &ImageSource, limit: usize) -> Option<(u32, u32)> {
    let width = (bounds.width.ceil() as u32).min(source.width);
    let height = (bounds.height.ceil() as u32).min(source.height);
    if width == 0 || height == 0 {
        return None;
    }
    let decoded_bytes = source.decoded_size()?;
    let preview_pixels = (width as usize).checked_mul(height as usize)?;
    if preview_pixels > MAX_PREVIEW_PIXELS {
        return None;
    }
    // Triangle resize holds a vertically resampled RGBA32F buffer. Band scoring
    // uses a grayscale raster, masks including a trailing-text crop, a
    // pixel-index stack and interval buffers.
    let resize_bytes = (source.width as usize)
        .checked_mul(height as usize)?
        .checked_mul(size_of::<[f32; 4]>())?;
    let preview_bytes = preview_pixels.checked_mul(4 + 2 * size_of::<usize>() + source.channels)?;
    let intervals = (width as usize)
        .checked_add(height as usize)?
        .checked_mul(4 * size_of::<Band>())?;
    let box_bytes = MAX_OPERATORS.checked_mul(size_of::<Rect>())?;
    let preview_peak = decoded_bytes
        .checked_add(resize_bytes)?
        .checked_add(preview_bytes)?
        .checked_add(intervals)?
        .checked_add(box_bytes)?;
    let peak = match &source.encoding {
        ImageEncoding::CcittGroup4 { .. } => preview_peak.checked_add(source.data.len())?,
        ImageEncoding::Stream { filters, predictor } => {
            let wrapped_bytes = match filters {
                StreamFilters::Ascii85Flate => source.data.len().checked_mul(8)?,
                _ => source.data.len(),
            };
            let filter_peak = wrapped_bytes
                .checked_add(
                    source
                        .inflated_size(predictor.as_ref())?
                        .checked_add(1)?
                        .checked_mul(2)?,
                )?
                .checked_add(decoded_bytes)?;
            preview_peak.max(filter_peak)
        }
    };
    (peak <= limit).then_some((width, height))
}

fn gray_preview(samples: &[u8], source: &ImageSource, (width, height): (u32, u32)) -> Option<GrayImage> {
    let filter = imageops::FilterType::Triangle;
    match source.channels {
        3 => {
            let image = ImageBuffer::<Rgb<u8>, _>::from_raw(source.width, source.height, samples)?;
            Some(imageops::grayscale(&imageops::resize(&image, width, height, filter)))
        }
        1 => {
            let image = ImageBuffer::<Luma<u8>, _>::from_raw(source.width, source.height, samples)?;
            Some(imageops::resize(&image, width, height, filter))
        }
        _ => None,
    }
}

struct Band {
    rows: Range<usize>,
    columns: Range<usize>,
    runs: usize,
}

fn has_uncovered_text(preview: &GrayImage, image: Rect, boxes: &[Rect]) -> bool {
    let (width, height) = (preview.width() as usize, preview.height() as usize);
    let mut histogram = [0; 256];
    for &gray in preview.as_raw() {
        histogram[usize::from(gray)] += 1;
    }
    let Some(threshold) = light_page_foreground_mode(&histogram) else {
        return false;
    };
    let mask = preview
        .as_raw()
        .iter()
        .map(|&gray| gray <= threshold)
        .collect::<Vec<_>>();
    let bands = bands(&mask, width);
    let Some(coverage) = band_coverage(&bands, boxes, image, width, height) else {
        return false;
    };
    let Some((min_height, max_height, min_width, min_runs)) = bands
        .iter()
        .zip(&coverage)
        .filter(|(_, state)| matches!(state, BandCoverage::Covered { anchored: true, .. }))
        .map(|(band, _)| (band.rows.len(), band.rows.len(), band.columns.len(), band.runs))
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3)))
    else {
        return false;
    };
    bands.iter().zip(coverage).any(|(band, state)| match state {
        BandCoverage::Uncovered => {
            (min_height..=max_height).contains(&band.rows.len())
                && band.columns.len() >= min_width
                && band.runs >= min_runs
                && text_like_band(&mask, width, &band.rows)
        }
        BandCoverage::Covered {
            native_right,
            anchored: true,
        } => has_trailing_text(&mask, width, band, native_right),
        BandCoverage::Covered { anchored: false, .. } => false,
    })
}

#[derive(Clone, Copy)]
enum BandCoverage {
    Uncovered,
    Covered { native_right: usize, anchored: bool },
}

fn band_coverage(
    bands: &[Band],
    boxes: &[Rect],
    image: Rect,
    width: usize,
    height: usize,
) -> Option<Vec<BandCoverage>> {
    let mut coverage = vec![BandCoverage::Uncovered; bands.len()];
    for bounds in boxes {
        let (x, y) = projected_box(*bounds, image, width, height);
        let first = bands.partition_point(|band| band.rows.end <= y.start);
        let Some(band) = bands.get(first).filter(|band| intersects(&band.rows, &y)) else {
            continue;
        };
        if bands.get(first + 1).is_some_and(|next| intersects(&next.rows, &y)) {
            return None;
        }
        let (native_right, anchored) = match coverage[first] {
            BandCoverage::Uncovered => (x.end, false),
            BandCoverage::Covered { native_right, anchored } => (native_right.max(x.end), anchored),
        };
        coverage[first] = BandCoverage::Covered {
            native_right,
            anchored: anchored || intersects(&band.columns, &x),
        };
    }
    Some(coverage)
}

fn has_trailing_text(mask: &[bool], width: usize, band: &Band, native_right: usize) -> bool {
    let line_height = band.rows.len();
    // Allow a line-height gap for ordinary differences between font boxes and raster ink.
    let start = native_right.saturating_add(line_height);
    let min_width = MIN_TRAILING_WIDTH_IN_LINE_HEIGHTS * line_height;
    if band.columns.end.saturating_sub(start) < min_width {
        return false;
    }

    let mut first_ink = None;
    let mut previous_ink = false;
    let mut runs = 0;
    for column in start..band.columns.end {
        let ink = band.rows.clone().any(|row| mask[row * width + column]);
        if ink && !previous_ink {
            first_ink.get_or_insert(column);
            runs += 1;
        }
        previous_ink = ink;
    }
    let Some(first) = first_ink.filter(|&first| band.columns.end - first >= min_width) else {
        return false;
    };
    if runs < MIN_TRAILING_INK_RUNS {
        return false;
    }

    let columns = first..band.columns.end;
    let mut tail = Vec::with_capacity(columns.len() * line_height);
    for row in mask[band.rows.start * width..band.rows.end * width].chunks_exact(width) {
        tail.extend_from_slice(&row[columns.clone()]);
    }
    let ink = tail.iter().filter(|&&pixel| pixel).count();
    lower_mode_mask_has_text_structure(&tail, columns.len(), line_height, ink)
}

fn bands(mask: &[bool], width: usize) -> Vec<Band> {
    let rows = true_runs(mask.chunks_exact(width).map(|row| row.contains(&true)));
    let mut columns = vec![false; width];
    rows.into_iter()
        .filter_map(|rows| {
            columns.fill(false);
            for row in mask[rows.start * width..rows.end * width].chunks_exact(width) {
                for (active, &ink) in columns.iter_mut().zip(row) {
                    *active |= ink;
                }
            }
            let x_runs = true_runs(columns.iter().copied());
            let left = x_runs.first()?.start;
            let right = x_runs.last()?.end;
            Some(Band {
                rows,
                columns: left..right,
                runs: x_runs.len(),
            })
        })
        .collect()
}

fn true_runs(values: impl Iterator<Item = bool>) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, value) in values.chain(std::iter::once(false)).enumerate() {
        if value {
            start.get_or_insert(index);
        } else if let Some(begin) = start.take() {
            runs.push(begin..index);
        }
    }
    runs
}

fn projected_box(bounds: Rect, image: Rect, width: usize, height: usize) -> (Range<usize>, Range<usize>) {
    let x = |value| (value - image.x) / image.width * width as f32;
    let y = |value| (image.y + image.height - value) / image.height * height as f32;
    (
        x(bounds.x).floor() as usize..x(bounds.x + bounds.width).ceil() as usize,
        y(bounds.y + bounds.height).floor() as usize..y(bounds.y).ceil() as usize,
    )
}

fn intersects(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

fn text_like_band(mask: &[bool], width: usize, rows: &Range<usize>) -> bool {
    let mask = &mask[rows.start * width..rows.end * width];
    let ink = mask.iter().filter(|&&pixel| pixel).count();
    lower_mode_mask_has_text_structure(mask, width, rows.len(), ink)
}

pub(super) fn adds_text_preserving_native(native: &str, candidate: &str) -> bool {
    let native_words = bounded_words(native);
    let candidate = bounded_words(candidate);
    let (Some(native_words), Some(candidate)) = (native_words, candidate) else {
        return false;
    };
    let native_set: std::collections::HashSet<_> = native_words.iter().copied().collect();
    if native_words.is_empty()
        || !candidate
            .iter()
            .any(|word| !native_set.contains(word) && word.chars().any(char::is_alphanumeric))
    {
        return false;
    }
    let mut ordered = native_words.iter().peekable();
    for word in &candidate {
        if ordered.peek() == Some(&word) {
            ordered.next();
        }
    }
    ordered.peek().is_none()
        && native.lines().all(|line| {
            let line: Vec<_> = line.split_whitespace().collect();
            line.is_empty() || count_sequence(&candidate, &line) <= count_sequence(&native_words, &line)
        })
}

pub(super) fn table_read_preserves_native(native: &str, text: &str, tables: &[crate::types::Table]) -> bool {
    plain_table_transcript(text, tables)
        .is_some_and(|plain| adds_text_preserving_native(native, &plain) && keeps_native_lines_in_order(native, &plain))
}

fn plain_table_transcript(text: &str, tables: &[crate::types::Table]) -> Option<String> {
    use crate::rendering::common::{render_table_markdown, render_table_plain};

    // Only interpret separators from typed tables that account for the entire selected read. ~keep
    let markdown = tables
        .iter()
        .map(|table| render_table_markdown(&table.cells))
        .collect::<Vec<_>>()
        .join("\n\n");
    (!tables.is_empty()
        && markdown
            .lines()
            .filter(|line| !line.trim().is_empty())
            .eq(text.lines().filter(|line| !line.trim().is_empty())))
    .then(|| {
        tables
            .iter()
            .map(|table| render_table_plain(&table.cells))
            .collect::<Vec<_>>()
            .join("\n\n")
    })
}

/// The native lines that `candidate` does not hold as a run of its words. `None` when the read adds no
/// alphanumeric word that the native text lacks, or a text is over the word bound.
pub(super) fn missing_native_lines<'a>(native: &'a str, candidate: &str) -> Option<Vec<&'a str>> {
    let candidate_words = bounded_words(candidate)?;
    let native_words = bounded_words(native)?;
    let native_set: std::collections::HashSet<_> = native_words.iter().copied().collect();
    if !candidate_words
        .iter()
        .any(|word| !native_set.contains(word) && word.chars().any(char::is_alphanumeric))
    {
        return None;
    }
    let missing = native.lines().filter(|line| {
        let words: Vec<_> = line.split_whitespace().collect();
        !words.is_empty() && count_sequence(&candidate_words, &words) == 0
    });
    Some(missing.collect())
}

/// The read with each native line that it does not hold added after it. `None` as for
/// [`missing_native_lines`].
pub(super) fn union_missing_native_lines(native: &str, candidate: &str) -> Option<String> {
    let mut merged = candidate.trim_end().to_string();
    for line in missing_native_lines(native, candidate)? {
        merged.push('\n');
        merged.push_str(line.trim());
    }
    Some(merged)
}

/// Whether a read with typed tables holds each native word at least as often as the layer does, and adds one.
/// The cells of a table are not in reading order, and a caption over a table can end up in its header cells,
/// so the order is free for a line that the cells hold. Each other line must stand in the read as it is, after
/// the line before it. ~keep
pub(super) fn table_read_holds_native_words(native: &str, text: &str, tables: &[crate::types::Table]) -> bool {
    let (false, Some(native_words), Some(read_words)) = (tables.is_empty(), bounded_words(native), bounded_words(text))
    else {
        return false;
    };
    let native_set: std::collections::HashSet<_> = native_words.iter().copied().collect();
    if native_words.is_empty()
        || !read_words
            .iter()
            .any(|word| !native_set.contains(word) && word.chars().any(char::is_alphanumeric))
        || !take_words(&mut word_counts(read_words), &native_words)
    {
        return false;
    }
    let cells = tables.iter().flat_map(|table| table.cells.iter().flatten());
    let mut cell_words = word_counts(cells.flat_map(|cell| cell.split_whitespace()));
    let outside_cells: Vec<_> = native
        .lines()
        .filter(|line| !take_words(&mut cell_words, &line.split_whitespace().collect::<Vec<_>>()))
        .collect();
    keeps_native_lines_in_order(&outside_cells.join("\n"), text)
}

/// Judges one line after the other: whether a cell of `tables` prints it, as a run of its words that no line
/// before it took. A line of one word is never judged so: a page number is another text than a cell with the
/// same number. ~keep
pub(super) fn printed_by_a_cell(tables: &[crate::types::Table]) -> impl FnMut(&str) -> bool {
    let mut cells: Vec<_> = tables
        .iter()
        .flat_map(|table| table.cells.iter().flatten())
        .map(|cell| {
            let words: Vec<_> = cell.split_whitespace().collect();
            let left = word_counts(words.iter().copied());
            (words, left)
        })
        .collect();
    move |line: &str| {
        let line: Vec<_> = line.split_whitespace().collect();
        line.len() > 1
            && cells
                .iter_mut()
                .any(|(words, left)| count_sequence(words, &line) > 0 && take_words(left, &line))
    }
}

/// The typed-table rule for a probed page. It applies only to a short layer, so a page that already prints
/// much of its text from the layer stays as it is.
pub(super) fn short_layer_table_read(native: &str, text: &str, tables: &[crate::types::Table]) -> bool {
    layer_is_short(native, text) && table_read_holds_native_words(native, text, tables)
}

fn word_counts<'a>(words: impl IntoIterator<Item = &'a str>) -> std::collections::HashMap<&'a str, usize> {
    let mut counts = std::collections::HashMap::new();
    for word in words {
        *counts.entry(word).or_insert(0) += 1;
    }
    counts
}

/// Take `words` out of `pool`, each as often as it stands there. Takes nothing when one of them is short.
fn take_words(pool: &mut std::collections::HashMap<&str, usize>, words: &[&str]) -> bool {
    let wanted = word_counts(words.iter().copied());
    if wanted
        .iter()
        .any(|(word, count)| pool.get(*word).is_none_or(|held| held < count))
    {
        return false;
    }
    for (word, count) in wanted {
        if let Some(held) = pool.get_mut(word) {
            *held -= count;
        }
    }
    true
}

pub(super) fn keeps_native_lines_in_order(native: &str, candidate: &str) -> bool {
    let Some(words) = bounded_words(candidate) else {
        return false;
    };
    let mut remaining = words.as_slice();
    for line in native.lines() {
        let words: Vec<_> = line.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let Some(start) = remaining.windows(words.len()).position(|window| window == words) else {
            return false;
        };
        remaining = &remaining[start + words.len()..];
    }
    true
}

fn bounded_words(text: &str) -> Option<Vec<&str>> {
    let words: Vec<_> = text.split_whitespace().take(MAX_OPERATORS + 1).collect();
    (words.len() <= MAX_OPERATORS).then_some(words)
}

fn count_sequence(words: &[&str], sequence: &[&str]) -> usize {
    words
        .windows(sequence.len())
        .filter(|window| *window == sequence)
        .count()
}

#[cfg(test)]
mod tests;
