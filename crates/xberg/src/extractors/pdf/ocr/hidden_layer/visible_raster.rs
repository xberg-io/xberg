use super::{
    BandCoverage, ImageEncoding, ImageSource, MAX_CONTENT_BYTES, StreamFilters, band_coverage, bands,
    decode_probe_stream, finite_box, gray_preview, image_source, page_frame_and_contents, positive_axis_matrix,
    preview_byte_limit, preview_page_limit, preview_size, stream_filters, text_like_band,
};
use crate::core::config::ExtractionConfig;
use crate::ocr::processor::light_page_foreground_mode;
use crate::pdf::structure::constants::RUNNING_MARGIN_BAND_FRACTION;
use image::GrayImage;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::color::IccHeader;
use xberg_native_pdf::content::{Operator, parser::visit_complete_content_stream};
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;
use xberg_native_pdf::object::Object;

// A letter page scanned at 150 dpi holds 2.1 million pixels.
const MAX_SCANNED_PICTURE_PIXELS: usize = 4 * 1024 * 1024;
const MAX_GRAY_PROFILE_BYTES: usize = 16 * 1024;
const MAX_DOCUMENT_PIXELS: usize = 8 * 1024 * 1024;
const CONTENT_PASSES: usize = 3;
const MIN_PROSE_ROWS: usize = 3;
const MIN_INK_RUNS: usize = 16;
const MIN_ROW_WIDTH_IN_HEIGHTS: usize = 12;

pub(in crate::extractors::pdf) struct VisibleRasterProof {
    byte_limit: usize,
    work_left: usize,
    pixels_left: usize,
}

impl VisibleRasterProof {
    /// The proof judges the page pixels and the text drawn on the page. It needs no stock OCR backend:
    /// the read that follows uses the backend of the config, or the default one. ~keep
    pub(in crate::extractors::pdf) fn new(config: &ExtractionConfig) -> Self {
        Self {
            // Reserve half the caller limit for Native decoder stream copies.
            byte_limit: preview_byte_limit(config) / 2,
            work_left: preview_page_limit(config),
            pixels_left: MAX_DOCUMENT_PIXELS,
        }
    }

    /// Whether no text of the page paints, so that its text layer is hidden or empty. A page whose spans
    /// cannot be read counts as painting. ~keep
    pub(in crate::extractors::pdf) fn paints_no_text(doc: &PdfDocument, index: usize) -> bool {
        doc.extract_painting_spans(index)
            .is_ok_and(|spans| spans.iter().all(|span| span.text.trim().is_empty()))
    }

    /// Whether the page is one picture of prose over at least half of the page, gray or RGB, with any text
    /// drawn after the picture. The text is not audited: the pixel check refuses a picture whose ink lies
    /// under text that paints, and text that paints nothing, such as a scanner's hidden layer, is no
    /// reason to refuse. ~keep
    pub(in crate::extractors::pdf) fn has_prose_picture(&mut self, doc: &PdfDocument, index: usize) -> bool {
        self.inspect(doc, index, false).unwrap_or(false)
    }

    /// The prose picture that opaque paint puts over the page's text, read even when the content uses an
    /// ASCII85 wrapper or holds the picture after the text. ~keep
    pub(in crate::extractors::pdf) fn has_prose_picture_covering_text(
        &mut self,
        doc: &PdfDocument,
        index: usize,
    ) -> bool {
        self.inspect(doc, index, true).unwrap_or(false)
    }

    fn inspect(&mut self, doc: &PdfDocument, index: usize, covering_text: bool) -> Option<bool> {
        // A budget under CONTENT_PASSES refuses the content read below, so this charge needs no refusal. ~keep
        self.work_left = self.work_left.saturating_sub(1);
        let (frame, content) = page_frame_and_contents(doc, index)?;
        let (name, paint) = leading_picture_image(&content, self.byte_limit, &mut self.work_left, covering_text)?;
        if !(frame.contains_rect(&paint) && 2.0 * paint.area() >= frame.area()) {
            return None;
        }
        let (source, icc) = match image_source(doc, index, &name) {
            Some(source) => (source, false),
            None => (icc_gray_image_source(doc, index, &name, self.byte_limit)?, true),
        };
        let encoding = match source.encoding {
            ImageEncoding::Stream {
                filters: StreamFilters::Flate,
                predictor: None,
            } => true,
            ImageEncoding::Stream {
                filters: StreamFilters::Ascii85Flate,
                predictor: None,
            } => covering_text,
            _ => false,
        };
        if !encoding {
            return None;
        }
        // The caps count pixels, not bytes, so that an RGB picture weighs what a gray one of its size does. ~keep
        let pixels = (source.width as usize).checked_mul(source.height as usize)?;
        if pixels > MAX_SCANNED_PICTURE_PIXELS {
            return None;
        }

        let size = preview_size(paint, &source, self.byte_limit)?;
        self.pixels_left = self.pixels_left.checked_sub(pixels)?;
        let handles = doc.page_image_handles(index).ok()?;
        // A scan with a running header may also hold a small picture there, such as a logo. ~keep
        let margin = frame.height * RUNNING_MARGIN_BAND_FRACTION;
        let in_margin =
            |bbox: &Rect| bbox.y + bbox.height <= frame.y + margin || bbox.y >= frame.y + frame.height - margin;
        let mut pictures = handles.iter().filter(|handle| handle.bbox == paint);
        let (Some(_), None) = (pictures.next(), pictures.next()) else {
            return None;
        };
        let others_in_margin = handles
            .iter()
            .filter(|handle| handle.bbox != paint)
            .all(|handle| !handle.is_inline && handle.rotation_degrees == 0.0 && in_margin(&handle.bbox));
        if !others_in_margin {
            return None;
        }
        let mut boxes = painted_boxes(doc.extract_painting_spans(index))?;
        if covering_text && crate::pdf::scan_detect::text_under_full_page_picture(doc, index) {
            // Paint order does not cover a visible span outside the image's bounds.
            if !boxes.iter().all(|bbox| span_is_under_picture(bbox, &frame, &paint)) {
                return None;
            }
            boxes.clear();
        } else {
            // Text beside the picture covers none of its ink.
            boxes.retain(|bbox| bbox.intersects(&paint));
        }
        let samples = if icc {
            super::decode_exact_flate(&source.data, pixels)?
        } else {
            source.decode_samples(self.byte_limit)?
        };
        let preview = gray_preview(&samples, &source, size)?;
        Some(disjoint_prose_bands(&preview, paint, &boxes))
    }
}

fn icc_gray_image_source(doc: &PdfDocument, page: usize, name: &str, byte_limit: usize) -> Option<ImageSource> {
    let resources = doc.get_page_resources(page).ok()?;
    let resources = resources.as_dict()?;
    if resources.contains_key("ColorSpace") {
        return None;
    }
    let images = doc.resolve_object(resources.get("XObject")?).ok()?;
    let image = images.as_dict()?.get(name)?.as_reference()?;
    let Object::Stream { dict, data } = doc.load_object(image).ok()? else {
        return None;
    };
    if dict.get("Type")?.as_name()? != "XObject"
        || dict.get("Subtype")?.as_name()? != "Image"
        || dict.get("Filter")?.as_name()? != "FlateDecode"
        || dict.get("BitsPerComponent")?.as_integer()? != 8
        || dict.len() != 8
        || usize::try_from(dict.get("Length")?.as_integer()?).ok()? != data.len()
    {
        return None;
    }

    let space = doc.load_object(dict.get("ColorSpace")?.as_reference()?).ok()?;
    let [kind, profile] = space.as_array()?.as_slice() else {
        return None;
    };
    if kind.as_name()? != "ICCBased" {
        return None;
    }
    certified_gray_profile(doc, profile, byte_limit.checked_sub(data.len())?)?;
    Some(ImageSource {
        width: u32::try_from(dict.get("Width")?.as_integer()?).ok()?,
        height: u32::try_from(dict.get("Height")?.as_integer()?).ok()?,
        channels: 1,
        data,
        encoding: ImageEncoding::Stream {
            filters: StreamFilters::Flate,
            predictor: None,
        },
    })
}

fn certified_gray_profile(doc: &PdfDocument, profile: &Object, byte_limit: usize) -> Option<()> {
    let Object::Stream { dict, data } = doc.load_object(profile.as_reference()?).ok()? else {
        return None;
    };
    if dict.len() != 3
        || dict.get("N")?.as_integer()? != 1
        || dict.get("Alternate")?.as_name()? != "DeviceGray"
        || usize::try_from(dict.get("Length")?.as_integer()?).ok()? != data.len()
        || data.len() > byte_limit.min(MAX_GRAY_PROFILE_BYTES)
    {
        return None;
    }
    let header = IccHeader::parse(&data)?;
    let declared_size = icc_u32(&data[..4])?;
    // Native page rendering expands 8-bit ICC gray samples directly. Use only a bounded
    // single-channel display profile with the default range; export is color-managed. ~keep
    (declared_size == data.len()
        && header.color_space == *b"GRAY"
        && header.device_class == *b"mntr"
        && header.pcs == *b"XYZ "
        && gray_profile_tags(&data)?)
    .then_some(())
}

fn gray_profile_tags(profile: &[u8]) -> Option<bool> {
    const WHITE_POINT: u8 = 1 << 2;
    const TONE_CURVE: u8 = 1 << 4;
    let count = icc_u32(profile.get(128..132)?)?;
    if !(2..=5).contains(&count) {
        return None;
    }
    let table_end = 132 + count * 12;
    let mut previous_end = table_end;
    let mut seen = 0;
    for tag in profile.get(132..table_end)?.as_chunks::<12>().0 {
        let offset = icc_u32(&tag[4..8])?;
        let length = icc_u32(&tag[8..12])?;
        let end = offset.checked_add(length)?;
        let data = profile.get(offset..end)?;
        if offset < previous_end || !offset.is_multiple_of(4) || data.get(4..8)? != [0; 4] {
            return None;
        }
        let tag_bit = match (&tag[..4], data.get(..4)?) {
            (b"desc", b"desc" | b"mluc") => 1,
            (b"cprt", b"text" | b"mluc") => 1 << 1,
            (b"wtpt", b"XYZ ") if data.len() == 20 => WHITE_POINT,
            (b"bkpt", b"XYZ ") if data.len() == 20 => 1 << 3,
            (b"kTRC", _) if valid_gray_curve(data)? => TONE_CURVE,
            _ => return None,
        };
        if seen & tag_bit != 0 {
            return None;
        }
        seen |= tag_bit;
        previous_end = end;
    }
    let required_tags = WHITE_POINT | TONE_CURVE;
    Some(seen & required_tags == required_tags)
}

fn valid_gray_curve(data: &[u8]) -> Option<bool> {
    match data.get(..4)? {
        b"curv" => {
            let count = icc_u32(data.get(8..12)?)?;
            let entries = data.get(12..)?;
            if entries.len() != count.checked_mul(2)? {
                return None;
            }
            let entries = entries.as_chunks::<2>().0;
            if let [gamma] = entries {
                return Some(u16::from_be_bytes(*gamma) > 0);
            }
            Some(entries.windows(2).all(|pair| pair[0] <= pair[1]))
        }
        b"para" if data.len() == 16 && data[8..12] == [0; 4] => {
            Some(i32::from_be_bytes(data[12..16].try_into().ok()?) > 0)
        }
        _ => None,
    }
}

fn icc_u32(bytes: &[u8]) -> Option<usize> {
    usize::try_from(u32::from_be_bytes(bytes.try_into().ok()?)).ok()
}

/// Only the part of a span on the visible page can remain beside the picture.
fn span_is_under_picture(span: &Rect, frame: &Rect, picture: &Rect) -> bool {
    span.intersection(frame)
        .is_none_or(|visible| picture.contains_rect(&visible))
}

/// The boxes of the text that paints, which is the text a reader sees over the picture. Text in render
/// mode 3 or 7 paints nothing and is left out, so a page with no text that paints has no box.
/// Spans that cannot be read are no proof that the page holds no text, so they give no boxes. ~keep
fn painted_boxes<E>(spans: Result<Vec<TextSpan>, E>) -> Option<Vec<Rect>> {
    let spans = spans.ok()?;
    let mut boxes = Vec::new();
    for span in spans.into_iter().filter(|span| !span.text.trim().is_empty()) {
        let b = span.bbox;
        if span.rotation_degrees != 0.0 || !finite_box(b) {
            return None;
        }
        boxes.push(b);
    }
    Some(boxes)
}

// The operators of `q cm Do Q`, the picture draw that opens the page.
const LEADING_PICTURE_OPERATORS: usize = 4;

fn page_content_bytes(content: &Object, byte_limit: usize, work_left: usize, allow_ascii85: bool) -> Option<Vec<u8>> {
    let Object::Stream { dict, data } = content else {
        return None;
    };
    let filters = stream_filters(dict.get("Filter"))?;
    if dict.contains_key("DecodeParms")
        || work_left < CONTENT_PASSES
        || (!allow_ascii85 && matches!(filters, StreamFilters::Ascii85Flate))
    {
        return None;
    }
    decode_probe_stream(data, filters, MAX_CONTENT_BYTES.min(byte_limit / 4), byte_limit)
}

fn leading_picture_image(
    content: &Object,
    byte_limit: usize,
    work_left: &mut usize,
    covering_text: bool,
) -> Option<(String, Rect)> {
    let bytes = page_content_bytes(content, byte_limit, *work_left, covering_text)?;
    *work_left = work_left.saturating_sub(LEADING_PICTURE_OPERATORS * CONTENT_PASSES);
    leading_picture(&bytes).or_else(|| covering_text.then(|| any_picture(&bytes)).flatten())
}

/// The full-page picture a page paints after its text, as `q cm Do Q`, bounded by the operator cap. ~keep
const MAX_PICTURE_OPERATORS: usize = 1_000_000;

fn any_picture(bytes: &[u8]) -> Option<(String, Rect)> {
    type Matrix = (f32, f32, f32, f32, f32, f32);
    let multiply = |m: Matrix, c: Matrix| -> Matrix {
        let (ma, mb, mc, md, me, mf) = m;
        let (ca, cb, cc, cd, ce, cf) = c;
        (
            ma * ca + mb * cc,
            ma * cb + mb * cd,
            mc * ca + md * cc,
            mc * cb + md * cd,
            me * ca + mf * cc + ce,
            me * cb + mf * cd + cf,
        )
    };
    let mut ctm: Matrix = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let mut stack: Vec<Matrix> = Vec::new();
    let mut found = None;
    let _ = visit_complete_content_stream(bytes, MAX_PICTURE_OPERATORS, |operator| {
        match operator {
            Operator::SaveState => stack.push(ctm),
            Operator::RestoreState => {
                if let Some(previous) = stack.pop() {
                    ctm = previous;
                }
            }
            Operator::Cm { a, b, c, d, e, f } => {
                ctm = multiply((a, b, c, d, e, f), ctm);
            }
            Operator::Do { name } => {
                let (a, b, c, d, e, f) = ctm;
                if positive_axis_matrix(a, b, c, d, e, f) && a > 0.0 && d > 0.0 {
                    found = Some((name, Rect::new(e, f, a, d)));
                }
            }
            _ => {}
        }
        true
    });
    found
}

#[derive(Clone, Copy)]
enum Paint {
    Start,
    Saved,
    Transformed,
    Image,
    BetweenLines,
}

/// The name and bounds of the picture that `q cm Do Q` opens the page with.
fn leading_picture(bytes: &[u8]) -> Option<(String, Rect)> {
    let mut state = Paint::Start;
    let mut image = None;
    let mut bounds = None;
    // The visit ends when the draw is done, so an error or a refusal later in the stream is not read. ~keep
    let _ = visit_complete_content_stream(bytes, LEADING_PICTURE_OPERATORS, |operator| {
        state = match (state, operator) {
            (Paint::Start, Operator::SaveState) => Paint::Saved,
            (Paint::Saved, Operator::Cm { a, b, c, d, e, f }) if positive_axis_matrix(a, b, c, d, e, f) => {
                bounds = Some(Rect::new(e, f, a, d));
                Paint::Transformed
            }
            (Paint::Transformed, Operator::Do { name }) => {
                image = Some(name);
                Paint::Image
            }
            (Paint::Image, Operator::RestoreState) => Paint::BetweenLines,
            _ => return false,
        };
        !matches!(state, Paint::BetweenLines)
    });
    if matches!(state, Paint::BetweenLines) {
        image.zip(bounds)
    } else {
        None
    }
}

fn disjoint_prose_bands(preview: &GrayImage, frame: Rect, boxes: &[Rect]) -> bool {
    let (width, height) = (preview.width() as usize, preview.height() as usize);
    let mut histogram = [0; 256];
    for &sample in preview.as_raw() {
        histogram[usize::from(sample)] += 1;
    }
    let Some(threshold) = light_page_foreground_mode(&histogram) else {
        return false;
    };
    let mask = preview
        .as_raw()
        .iter()
        .map(|&sample| sample <= threshold)
        .collect::<Vec<_>>();
    let rows = bands(&mask, width);
    let Some(coverage) = band_coverage(&rows, boxes, frame, width, height) else {
        return false;
    };
    if coverage
        .iter()
        .any(|coverage| !matches!(coverage, BandCoverage::Uncovered))
    {
        return false;
    }

    let mut body_rows = rows.iter().filter(|band| {
        band.runs >= MIN_INK_RUNS
            && band.columns.len() >= MIN_ROW_WIDTH_IN_HEIGHTS * band.rows.len()
            && text_like_band(&mask, width, &band.rows)
    });
    let Some(first) = body_rows.next() else { return false };
    body_rows
        .filter(|band| {
            let shorter = band.rows.len().min(first.rows.len());
            let taller = band.rows.len().max(first.rows.len());
            taller <= 2 * shorter && band.columns.start.abs_diff(first.columns.start) <= taller
        })
        .take(MIN_PROSE_ROWS - 1)
        .count()
        == MIN_PROSE_ROWS - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROSE: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/raster_prose_stubs_2313.pdf");
    const CAPTION: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/raster_caption_stubs_2313.pdf");

    const ICC_PROSE: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/raster_prose_icc_stubs_2313.pdf");

    #[test]
    fn gray_profile_refuses_luts_duplicate_tags_and_malformed_tone_curves() {
        let pdf = lopdf::Document::load_mem(ICC_PROSE).unwrap();
        let profile = &pdf.get_object((5, 0)).unwrap().as_stream().unwrap().content;
        assert_eq!(gray_profile_tags(profile), Some(true));
        for (range, value) in [
            (132..136, *b"A2B0"),
            (144..148, *b"desc"),
            (340..344, [0, 1, 0, 0]),
            (344..348, [0; 4]),
        ] {
            let mut malformed = profile.clone();
            malformed[range].copy_from_slice(&value);
            assert_ne!(gray_profile_tags(&malformed), Some(true));
        }
    }

    #[test]
    fn icc_gray_proof_refuses_trailing_compressed_data() {
        let mut pdf = lopdf::Document::load_mem(ICC_PROSE).unwrap();
        let image = pdf.get_object_mut((4, 0)).unwrap().as_stream_mut().unwrap();
        let mut compressed = image.content.clone();
        compressed.push(0);
        image.set_content(compressed);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let document = PdfDocument::from_bytes(bytes).unwrap();
        let source = icc_gray_image_source(&document, 0, "Panel", usize::MAX).unwrap();
        assert!(super::super::decode_exact_flate(&source.data, source.decoded_size().unwrap()).is_none());
        assert!(!proof(1224 * 1584, usize::MAX).has_prose_picture(&document, 0));
    }

    fn icc_source_after(edit: impl FnOnce(&mut lopdf::Dictionary)) -> Option<ImageSource> {
        icc_source_after_document(|pdf| edit(&mut pdf.get_object_mut((4, 0)).unwrap().as_stream_mut().unwrap().dict))
    }

    fn icc_source_after_document(edit: impl FnOnce(&mut lopdf::Document)) -> Option<ImageSource> {
        let mut pdf = lopdf::Document::load_mem(ICC_PROSE).unwrap();
        edit(&mut pdf);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let document = PdfDocument::from_bytes(bytes).unwrap();
        icc_gray_image_source(&document, 0, "Panel", usize::MAX)
    }

    #[test]
    fn icc_gray_source_declines_non_8_bit_samples() {
        assert!(icc_source_after(|_| {}).is_some());
        assert!(icc_source_after(|dict| dict.set("BitsPerComponent", 16)).is_none());
    }

    #[test]
    fn icc_gray_source_declines_extra_image_dictionary_keys() {
        assert!(icc_source_after(|dict| dict.set("Interpolate", true)).is_none());
    }

    fn icc_source_after_profile(edit: impl FnOnce(&mut lopdf::Stream)) -> Option<ImageSource> {
        icc_source_after_document(|pdf| edit(pdf.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap()))
    }

    fn icc_source_after_profile_bytes(edit: impl FnOnce(&mut Vec<u8>)) -> Option<ImageSource> {
        icc_source_after_profile(|profile| {
            let mut bytes = profile.content.clone();
            edit(&mut bytes);
            profile.set_content(bytes);
        })
    }

    #[test]
    fn icc_gray_source_declines_a_page_with_a_color_space_resource() {
        assert!(icc_source_after_document(|_| {}).is_some());
        let declined = icc_source_after_document(|pdf| {
            pdf.get_object_mut((7, 0))
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("ColorSpace", lopdf::Dictionary::new());
        });
        assert!(declined.is_none());
    }

    #[test]
    fn icc_gray_source_declines_an_image_whose_length_differs_from_its_data() {
        let with_length = |extra: i64| {
            icc_source_after(|dict| {
                let length = dict.get(b"Length").unwrap().as_i64().unwrap();
                dict.set("Length", length + extra);
            })
        };
        assert!(with_length(0).is_some());
        // +1 is absent on purpose: the parser takes the newline before endstream as data, so the Length then matches.
        for extra in [-1, 10] {
            assert!(with_length(extra).is_none(), "Length {extra:+}");
        }
    }

    #[test]
    fn icc_gray_source_declines_a_profile_whose_length_differs_from_its_data() {
        let with_length = |extra: i64| {
            icc_source_after_profile(|profile| {
                let length = i64::try_from(profile.content.len()).unwrap();
                profile.dict.set("Length", length + extra);
            })
        };
        assert!(with_length(0).is_some());
        for extra in [-1, 10] {
            assert!(with_length(extra).is_none(), "Length {extra:+}");
        }
    }

    #[test]
    fn icc_gray_source_declines_a_profile_with_a_wrong_declared_size() {
        assert!(icc_source_after_profile_bytes(|_| {}).is_some());
        for delta in [-4_i64, 4] {
            let declined = icc_source_after_profile_bytes(|bytes| {
                let declared = i64::from(u32::from_be_bytes(bytes[..4].try_into().unwrap()));
                let wrong = u32::try_from(declared + delta).unwrap();
                bytes[..4].copy_from_slice(&wrong.to_be_bytes());
            });
            assert!(declined.is_none(), "declared size {delta:+}");
        }
    }

    #[test]
    fn icc_gray_source_declines_a_profile_that_is_not_a_display_device() {
        let declined = icc_source_after_profile_bytes(|bytes| bytes[12..16].copy_from_slice(b"scnr"));
        assert!(declined.is_none());
    }

    #[test]
    fn icc_gray_source_declines_a_profile_with_another_alternate_space() {
        let declined = icc_source_after_profile(|profile| profile.dict.set("Alternate", "DeviceRGB"));
        assert!(declined.is_none());
    }

    #[test]
    fn icc_gray_source_declines_a_profile_over_the_byte_cap() {
        let pad = |bytes: &mut Vec<u8>, total: usize| {
            bytes.resize(total, 0);
            bytes[..4].copy_from_slice(&u32::try_from(total).unwrap().to_be_bytes());
        };
        assert!(icc_source_after_profile_bytes(|bytes| pad(bytes, MAX_GRAY_PROFILE_BYTES)).is_some());
        assert!(icc_source_after_profile_bytes(|bytes| pad(bytes, MAX_GRAY_PROFILE_BYTES + 4)).is_none());
    }

    #[test]
    fn icc_gray_source_declines_a_profile_without_a_white_point_or_tone_curve() {
        let without_white_point = icc_source_after_profile_bytes(|bytes| bytes[156..160].copy_from_slice(b"bkpt"));
        assert!(without_white_point.is_none());
        let without_tone_curve =
            icc_source_after_profile_bytes(|bytes| bytes[128..132].copy_from_slice(&3_u32.to_be_bytes()));
        assert!(without_tone_curve.is_none());
    }

    fn proof(pixels_left: usize, byte_limit: usize) -> VisibleRasterProof {
        VisibleRasterProof {
            byte_limit,
            work_left: usize::MAX,
            pixels_left,
        }
    }

    #[test]
    fn visible_raster_source_proof_requires_prose_and_obeys_budgets() {
        let prose = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        let caption = PdfDocument::from_bytes(CAPTION.to_vec()).unwrap();
        let pixels = 1224 * 1584;
        let mut exact = proof(pixels, usize::MAX);
        assert!(exact.has_prose_picture(&prose, 0));
        assert_eq!(exact.pixels_left, 0);
        assert!(!exact.has_prose_picture(&prose, 0));
        assert!(!proof(pixels - 1, usize::MAX).has_prose_picture(&prose, 0));
        assert!(!proof(pixels, 1024).has_prose_picture(&prose, 0));
        let mut low_work = proof(pixels, usize::MAX);
        low_work.work_left = 3;
        assert!(!low_work.has_prose_picture(&prose, 0));
        assert_eq!(low_work.pixels_left, pixels);
        assert!(!proof(pixels, usize::MAX).has_prose_picture(&caption, 0));
    }

    #[test]
    fn text_overlapping_raster_ink_does_not_supply_a_disjoint_prose_proof() {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let page = pdf.get_pages()[&1];
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
        let content = String::from_utf8(pdf.get_page_content(page)).unwrap();
        let overlapping = content.replace("72 740 Tm", "72 640 Tm");
        assert_ne!(content, overlapping);
        pdf.get_object_mut(stream)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .set_plain_content(overlapping.into_bytes());
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        let overlap = PdfDocument::from_bytes(bytes).unwrap();
        assert!(!proof(MAX_SCANNED_PICTURE_PIXELS, usize::MAX).has_prose_picture(&overlap, 0));
    }

    fn prose_after(edit: impl FnOnce(String) -> String, picture_draw: Option<&str>) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let page = pdf.get_pages()[&1];
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
        let content = edit(String::from_utf8(pdf.get_page_content(page)).unwrap());
        let content = match picture_draw {
            Some(draw) => format!("{content}\n{draw}"),
            None => content,
        };
        if picture_draw.is_some() {
            let mut dict = lopdf::Dictionary::new();
            for (key, value) in [("Type", "XObject"), ("Subtype", "Image"), ("ColorSpace", "DeviceGray")] {
                dict.set(key, lopdf::Object::Name(value.into()));
            }
            dict.set("Width", 2);
            dict.set("Height", 2);
            dict.set("BitsPerComponent", 8);
            let logo = pdf.add_object(lopdf::Stream::new(dict, b"abcd".to_vec()));
            let resources = pdf
                .get_object_mut(page)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .get_mut(b"Resources")
                .unwrap()
                .as_dict_mut()
                .unwrap();
            resources
                .get_mut(b"XObject")
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("Lg", lopdf::Object::Reference(logo));
        }
        pdf.get_object_mut(stream)
            .unwrap()
            .as_stream_mut()
            .unwrap()
            .set_plain_content(content.into_bytes());
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    fn header_by_td(content: String) -> String {
        content
            .replace("1 0 0 1 72 740 Tm", "72 740 Td")
            .replace("1 0 0 1 280 40 Tm", "280 40 Td")
    }

    fn picture_proof(doc: &PdfDocument) -> bool {
        proof(MAX_SCANNED_PICTURE_PIXELS, usize::MAX).has_prose_picture(doc, 0)
    }

    #[test]
    fn picture_proof_judges_the_picture_and_not_the_form_of_its_text() {
        let prose = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        assert!(picture_proof(&prose));
        let by_td = prose_after(header_by_td, None);
        assert!(picture_proof(&by_td));
    }

    #[test]
    fn picture_proof_refuses_a_caption_and_text_over_the_ink() {
        let caption = PdfDocument::from_bytes(CAPTION.to_vec()).unwrap();
        assert!(!picture_proof(&caption));
        let icc = PdfDocument::from_bytes(ICC_PROSE.to_vec()).unwrap();
        assert!(picture_proof(&icc));
        let overlapping = prose_after(|content| header_by_td(content).replace("72 740 Td", "72 640 Td"), None);
        assert!(!picture_proof(&overlapping));
    }

    #[test]
    fn picture_proof_allows_a_small_picture_in_a_margin_only() {
        assert!(picture_proof(&prose_after(
            header_by_td,
            Some("q 40 0 0 14 430 750 cm /Lg Do Q")
        )));
        assert!(picture_proof(&prose_after(
            header_by_td,
            Some("q 40 0 0 14 430 20 cm /Lg Do Q")
        )));
        assert!(!picture_proof(&prose_after(
            header_by_td,
            Some("q 40 0 0 14 430 400 cm /Lg Do Q")
        )));
    }

    /// The prose fixture with its picture repeated `columns` times across and `rows` times down.
    fn enlarged_prose(columns: usize, rows: usize) -> (PdfDocument, usize) {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let image = pdf.get_object_mut((6, 0)).unwrap().as_stream_mut().unwrap();
        let (width, height) = (1224, 1584);
        let samples = image.decompressed_content().unwrap();
        assert_eq!(samples.len(), width * height);
        let mut enlarged = Vec::with_capacity(samples.len() * columns * rows);
        for row in samples.chunks(width) {
            let wide: Vec<u8> = row
                .iter()
                .flat_map(|sample| std::iter::repeat_n(*sample, columns))
                .collect();
            for _ in 0..rows {
                enlarged.extend_from_slice(&wide);
            }
        }
        image.dict.set("Width", i64::try_from(width * columns).unwrap());
        image.dict.set("Height", i64::try_from(height * rows).unwrap());
        image.set_plain_content(enlarged);
        image.compress().unwrap();
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        (PdfDocument::from_bytes(bytes).unwrap(), width * columns * height * rows)
    }

    #[test]
    fn picture_proof_refuses_a_picture_above_the_scanned_picture_cap() {
        let (within, within_pixels) = enlarged_prose(2, 1);
        assert!(within_pixels <= MAX_SCANNED_PICTURE_PIXELS);
        assert!(proof(MAX_DOCUMENT_PIXELS, usize::MAX).has_prose_picture(&within, 0));
        let (above, above_pixels) = enlarged_prose(2, 2);
        assert!(above_pixels > MAX_SCANNED_PICTURE_PIXELS);
        assert!(above_pixels <= MAX_DOCUMENT_PIXELS);
        assert!(!proof(MAX_DOCUMENT_PIXELS, usize::MAX).has_prose_picture(&above, 0));
    }

    #[test]
    fn picture_proof_refuses_a_second_picture_over_the_whole_page() {
        assert!(!picture_proof(&prose_after(
            |c| c,
            Some("q 612 0 0 792 0 0 cm /Lg Do Q")
        )));
    }

    #[test]
    fn picture_proof_refuses_a_picture_with_a_skewed_matrix() {
        let skewed = prose_after(|c| c.replace("612 0 0 792 0 0 cm", "612 0 5 792 0 0 cm"), None);
        assert!(!picture_proof(&skewed));
    }

    #[test]
    fn leading_picture_reads_only_a_positive_axis_matrix() {
        let draw = |matrix: &str| leading_picture(format!("q {matrix} cm /Lg Do Q").as_bytes()).map(|(name, _)| name);
        assert_eq!(draw("612 0 0 792 0 0").as_deref(), Some("Lg"));
        for matrix in [
            "-612 0 0 792 612 0",
            "612 0 0 -792 0 792",
            "612 0 5 792 0 0",
            "612 5 0 792 0 0",
        ] {
            assert_eq!(draw(matrix), None, "{matrix}");
        }
    }

    #[test]
    fn picture_proof_charges_the_leading_picture_read_to_the_work_budget() {
        let prose = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        let mut counted = proof(MAX_SCANNED_PICTURE_PIXELS, usize::MAX);
        counted.work_left = 100;
        assert!(counted.has_prose_picture(&prose, 0));
        assert_eq!(counted.work_left, 100 - 1 - LEADING_PICTURE_OPERATORS * CONTENT_PASSES);
    }

    #[test]
    fn picture_proof_needs_the_work_of_one_page_and_one_content_read() {
        let prose = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        for (work_left, accepted) in [
            (0, false),
            (1, false),
            (CONTENT_PASSES, false),
            (CONTENT_PASSES + 1, true),
        ] {
            let mut limited = proof(MAX_SCANNED_PICTURE_PIXELS, usize::MAX);
            limited.work_left = work_left;
            assert_eq!(limited.has_prose_picture(&prose, 0), accepted, "{work_left} units left");
        }
    }

    #[test]
    fn picture_containment_uses_only_the_visible_part_of_a_span() {
        let frame = Rect::new(0.0, 0.0, 612.0, 792.0);
        let picture = Rect::new(0.0, 400.0, 612.0, 392.0);
        assert!(span_is_under_picture(
            &Rect::new(72.0, 790.0, 30.0, 12.0),
            &frame,
            &picture
        ));
        assert!(!span_is_under_picture(
            &Rect::new(72.0, 395.0, 30.0, 12.0),
            &frame,
            &picture
        ));
        assert!(span_is_under_picture(
            &Rect::new(72.0, 800.0, 30.0, 12.0),
            &frame,
            &picture
        ));
    }

    #[test]
    fn spans_that_cannot_be_read_give_no_boxes_and_a_page_without_spans_gives_an_empty_list() {
        assert!(painted_boxes(Err::<Vec<TextSpan>, ()>(())).is_none());
        assert_eq!(painted_boxes(Ok::<_, ()>(Vec::new())), Some(Vec::new()));
    }

    /// The prose page with its picture drawn by `matrix`, no page number under it and `extra` drawn after it.
    fn picture_drawn_by(matrix: &str, extra: &str) -> PdfDocument {
        prose_after(
            |content| {
                let content = content
                    .replace("612 0 0 792 0 0 cm", &format!("{matrix} cm"))
                    .replace("(Page 7) Tj", "");
                format!("{content}\n{extra}")
            },
            None,
        )
    }

    fn prose_with(extra: &str) -> PdfDocument {
        prose_after(|content| format!("{content}\n{extra}"), None)
    }

    #[test]
    fn picture_proof_reads_a_picture_over_most_of_the_page_and_judges_the_text_by_that_picture() {
        assert!(picture_proof(&picture_drawn_by("612 0 0 600 0 0", "")));
        // The heading lies over the blank page above the picture, so it covers none of the picture's ink. The same
        // heading read against the whole page would lie over the first lines of the picture.
        let heading = "BT /F1 150 Tf 1 0 0 1 72 640 Tm (Heading) Tj ET";
        assert!(picture_proof(&picture_drawn_by("612 0 0 600 0 0", heading)));
        // The same holds for a picture at the top of the page and text over the blank page below it.
        let footer = "BT /F1 150 Tf 1 0 0 1 72 10 Tm (Footer) Tj ET";
        assert!(picture_proof(&picture_drawn_by("612 0 0 600 0 192", footer)));
    }

    #[test]
    fn picture_proof_refuses_a_picture_under_half_of_the_page() {
        assert!(!picture_proof(&picture_drawn_by("612 0 0 390 0 0", "")));
    }

    #[test]
    fn picture_proof_refuses_a_picture_that_leaves_the_page() {
        assert!(!picture_proof(&picture_drawn_by("612 0 0 792 100 0", "")));
    }

    fn least_byte_limit(doc: &PdfDocument) -> usize {
        let accepts = |limit: usize| proof(MAX_DOCUMENT_PIXELS, limit).has_prose_picture(doc, 0);
        let (mut refused, mut accepted) = (0_usize, 1_usize << 30);
        assert!(accepts(accepted) && !accepts(refused));
        while accepted - refused > 1 {
            let middle = refused + (accepted - refused) / 2;
            if accepts(middle) {
                accepted = middle;
            } else {
                refused = middle;
            }
        }
        accepted
    }

    #[test]
    fn picture_proof_sizes_its_preview_by_the_picture_and_not_the_page() {
        let whole = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        let smaller = picture_drawn_by("612 0 0 600 0 0", "");
        assert!(least_byte_limit(&smaller) < least_byte_limit(&whole));
    }

    #[test]
    fn picture_proof_reads_a_color_picture() {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let image = pdf.get_object_mut((6, 0)).unwrap().as_stream_mut().unwrap();
        let samples = image.decompressed_content().unwrap();
        let color: Vec<u8> = samples.iter().flat_map(|sample| [*sample; 3]).collect();
        image.dict.set("ColorSpace", lopdf::Object::Name("DeviceRGB".into()));
        image.set_plain_content(color);
        image.compress().unwrap();
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        assert!(picture_proof(&PdfDocument::from_bytes(bytes).unwrap()));
    }

    #[test]
    fn picture_proof_ignores_text_that_is_only_blank() {
        assert!(picture_proof(&prose_with(
            "BT /F1 12 Tf 1 0 0 1 300 400 Tm (   ) Tj ET"
        )));
        // Blank text that is large or turned covers no ink and bars no proof.
        assert!(picture_proof(&prose_with(
            "BT /F1 400 Tf 1 0 0 1 100 100 Tm (   ) Tj ET"
        )));
        assert!(picture_proof(&prose_with(
            "BT /F1 12 Tf 0 1 -1 0 590 400 Tm (   ) Tj ET"
        )));
    }

    #[test]
    fn picture_proof_refuses_turned_text_and_reads_the_same_text_upright() {
        assert!(picture_proof(&prose_with(
            "BT /F1 12 Tf 1 0 0 1 570 400 Tm (Side) Tj ET"
        )));
        assert!(!picture_proof(&prose_with(
            "BT /F1 12 Tf 0 1 -1 0 590 400 Tm (Side) Tj ET"
        )));
    }

    #[test]
    fn text_off_the_page_is_no_text_that_paints() {
        let painted = |doc: &PdfDocument| doc.extract_painting_spans(0).unwrap().len();
        let page = PdfDocument::from_bytes(PROSE.to_vec()).unwrap();
        for (x, y) in [(72, 2000), (700, 400), (-50, 400), (72, -50)] {
            let off = prose_with(&format!("BT /F1 12 Tf 1 0 0 1 {x} {y} Tm (Far) Tj ET"));
            assert_eq!(painted(&off), painted(&page), "text at {x} {y}");
            assert!(picture_proof(&off));
        }
    }

    #[test]
    fn picture_proof_refuses_text_of_no_usable_size() {
        let huge = "1000000000000000000000000000000";
        let text = format!("BT /F1 {huge} Tf {huge} 0 0 1 72 400 Tm (Big) Tj ET");
        assert!(!picture_proof(&prose_with(&text)));
        assert!(!picture_proof(&prose_with(
            "BT /F1 0 Tf 1 0 0 1 300 400 Tm (Flat) Tj ET"
        )));
    }

    fn zlib(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn ascii85(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in bytes.chunks(4) {
            let mut group = [0_u8; 4];
            group[..chunk.len()].copy_from_slice(chunk);
            let mut value = u32::from_be_bytes(group);
            if chunk.len() == 4 && value == 0 {
                out.push(b'z');
                continue;
            }
            let mut digits = [0_u8; 5];
            for digit in digits.iter_mut().rev() {
                *digit = b'!' + u8::try_from(value % 85).unwrap();
                value /= 85;
            }
            out.extend_from_slice(&digits[..chunk.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    }

    /// The prose page with its picture stored by `encode`, which gets the samples and the image dictionary.
    fn prose_picture_stored(encode: impl FnOnce(&[u8], &mut lopdf::Dictionary) -> Vec<u8>) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let image = pdf.get_object_mut((6, 0)).unwrap().as_stream_mut().unwrap();
        let samples = image.decompressed_content().unwrap();
        let mut dict = image.dict.clone();
        let data = encode(&samples, &mut dict);
        image.dict = dict;
        image.set_content(data);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    /// The prose page with its page content stored by `encode`, which gets the content and an empty dictionary.
    fn prose_content_stored(encode: impl FnOnce(&[u8], &mut lopdf::Dictionary) -> Vec<u8>) -> PdfDocument {
        let mut pdf = lopdf::Document::load_mem(PROSE).unwrap();
        let page = pdf.get_pages()[&1];
        let [stream] = <[_; 1]>::try_from(pdf.get_page_contents(page)).unwrap();
        let content = pdf.get_page_content(page);
        let mut dict = lopdf::Dictionary::new();
        let data = encode(&content, &mut dict);
        let stream = pdf.get_object_mut(stream).unwrap().as_stream_mut().unwrap();
        stream.dict = dict;
        stream.set_content(data);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    #[test]
    fn picture_proof_reads_a_plain_flate_or_ascii85_picture_and_not_a_predictor_picture() {
        let width = 1224;
        assert!(picture_proof(&prose_picture_stored(|samples, _| zlib(samples))));
        let predicted = prose_picture_stored(|samples, dict| {
            let mut rows = Vec::with_capacity(samples.len() + samples.len() / width);
            for row in samples.chunks(width) {
                rows.push(0);
                rows.extend_from_slice(row);
            }
            let mut params = lopdf::Dictionary::new();
            params.set("Predictor", 15);
            params.set("Columns", i64::try_from(width).unwrap());
            params.set("Colors", 1);
            params.set("BitsPerComponent", 8);
            dict.set("DecodeParms", lopdf::Object::Dictionary(params));
            zlib(&rows)
        });
        assert!(
            !picture_proof(&predicted),
            "a picture with a predictor keeps the native route"
        );
    }

    #[test]
    fn picture_proof_leaves_an_unfiltered_picture_to_the_native_route() {
        let unfiltered = prose_picture_stored(|samples, dict| {
            dict.remove(b"Filter");
            samples.to_vec()
        });
        assert!(
            !picture_proof(&unfiltered),
            "an unfiltered picture keeps the native route"
        );
    }

    #[test]
    fn picture_proof_leaves_a_jpeg_picture_to_the_native_route() {
        let jpeg = prose_picture_stored(|samples, dict| {
            let image = image::GrayImage::from_raw(1224, 1584, samples.to_vec()).unwrap();
            let mut encoded = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 90)
                .encode_image(&image)
                .unwrap();
            dict.set("Filter", lopdf::Object::Name(b"DCTDecode".to_vec()));
            encoded
        });
        assert!(!picture_proof(&jpeg), "a JPEG picture keeps the native route");
    }

    #[test]
    fn picture_proof_refuses_a_small_inline_picture_in_a_margin() {
        let inline = "q 40 0 0 14 430 750 cm BI /W 2 /H 2 /CS /G /BPC 8 ID abcd EI Q";
        assert!(!picture_proof(&prose_after(header_by_td, Some(inline))));
    }

    #[test]
    fn picture_proof_refuses_a_small_turned_picture_in_a_margin() {
        assert!(picture_proof(&prose_after(
            header_by_td,
            Some("q 40 0 0 14 430 750 cm /Lg Do Q")
        )));
        assert!(!picture_proof(&prose_after(
            header_by_td,
            Some("q 0 14 -40 0 470 750 cm /Lg Do Q")
        )));
    }

    #[test]
    fn picture_proof_refuses_an_inline_picture_drawn_on_the_scan() {
        let inline = "q 612 0 0 792 0 0 cm BI /W 2 /H 2 /CS /G /BPC 8 ID abcd EI Q";
        assert!(!picture_proof(&prose_after(|c| c, Some(inline))));
    }

    #[test]
    fn picture_proof_reads_plain_flate_page_content_and_not_ascii85_content() {
        let flate = prose_content_stored(|content, dict| {
            dict.set("Filter", lopdf::Object::Name(b"FlateDecode".to_vec()));
            zlib(content)
        });
        assert!(picture_proof(&flate), "Flate page content is read");
        let wrapped = prose_content_stored(|content, dict| {
            dict.set(
                "Filter",
                lopdf::Object::Array(vec![
                    lopdf::Object::Name(b"ASCII85Decode".to_vec()),
                    lopdf::Object::Name(b"FlateDecode".to_vec()),
                ]),
            );
            ascii85(&zlib(content))
        });
        assert!(!picture_proof(&wrapped), "ASCII85 page content keeps the native route");
    }

    fn covering_proof(doc: &PdfDocument) -> bool {
        proof(MAX_SCANNED_PICTURE_PIXELS, usize::MAX).has_prose_picture_covering_text(doc, 0)
    }

    #[test]
    fn covering_picture_proof_reads_ascii85_and_a_picture_painted_over_visible_text() {
        let picture = prose_picture_stored(|samples, dict| {
            dict.set(
                "Filter",
                lopdf::Object::Array(vec![
                    lopdf::Object::Name(b"ASCII85Decode".to_vec()),
                    lopdf::Object::Name(b"FlateDecode".to_vec()),
                ]),
            );
            ascii85(&zlib(samples))
        });
        assert!(!picture_proof(&picture), "the ordinary scan proof keeps ASCII85 native");
        assert!(covering_proof(&picture), "a covering picture is read");
        let content = prose_content_stored(|content, dict| {
            dict.set(
                "Filter",
                lopdf::Object::Array(vec![
                    lopdf::Object::Name(b"ASCII85Decode".to_vec()),
                    lopdf::Object::Name(b"FlateDecode".to_vec()),
                ]),
            );
            ascii85(&zlib(content))
        });
        assert!(!picture_proof(&content));
        assert!(
            covering_proof(&content),
            "wrapped page content is read for a covering picture"
        );
        let doc = prose_after(
            |content| {
                let draw = "q 612 0 0 792 0 0 cm /Panel Do Q";
                let rest = content.replacen(draw, "", 1);
                format!("{rest}\n{draw}")
            },
            None,
        );
        assert!(
            covering_proof(&doc),
            "a prose picture after text hides the text under it"
        );
    }

    #[test]
    fn a_large_covering_picture_leaves_the_header_above_it_visible() {
        let doc = prose_after(
            |content| {
                let draw = "q 612 0 0 792 0 0 cm /Panel Do Q";
                let rest = content.replacen(draw, "", 1);
                assert_ne!(rest, content);
                format!("{rest}\nBT /F1 12 Tf 72 750 Td (Visible header) Tj ET\nq 612 0 0 650 0 0 cm /Panel Do Q")
            },
            None,
        );
        assert!(crate::pdf::scan_detect::text_under_full_page_picture(&doc, 0));
        assert!(!covering_proof(&doc));
    }

    #[test]
    fn picture_proof_leaves_page_content_with_decode_parameters_to_the_native_route() {
        let with_parameters = prose_content_stored(|content, dict| {
            dict.set("Filter", lopdf::Object::Name(b"FlateDecode".to_vec()));
            let mut params = lopdf::Dictionary::new();
            params.set("Predictor", 1);
            dict.set("DecodeParms", lopdf::Object::Dictionary(params));
            zlib(content)
        });
        assert!(!picture_proof(&with_parameters));
    }

    // The 1224 x 1584 picture at its own aspect over the left of the page, leaving a column at x 500 to 612. A
    // narrower picture gives a preview too coarse to read even alone, so it would prove nothing about the column. ~keep
    const BESIDE_COLUMN: &str = "500 0 0 647 0 72";

    fn text_column(x: u32, size: u32) -> String {
        (0..40)
            .map(|row| format!("BT /F1 {size} Tf 1 0 0 1 {x} {} Tm (Side note) Tj ET\n", 60 + 17 * row))
            .collect()
    }

    #[test]
    fn picture_proof_reads_a_picture_beside_a_text_column() {
        assert!(picture_proof(&picture_drawn_by(BESIDE_COLUMN, "")), "the picture alone");
        assert!(
            picture_proof(&picture_drawn_by(BESIDE_COLUMN, &text_column(510, 9))),
            "text beside the picture at its row heights covers none of its ink"
        );
        let tall = "BT /F1 40 Tf 1 0 0 1 510 380 Tm (Si) Tj ET";
        assert!(
            picture_proof(&picture_drawn_by(BESIDE_COLUMN, tall)),
            "a tall line beside the picture"
        );
    }

    #[test]
    fn picture_proof_refuses_text_over_the_ink_of_a_picture_beside_a_column() {
        assert!(!picture_proof(&picture_drawn_by(BESIDE_COLUMN, &text_column(60, 9))));
    }
}
