//! Typed per-page coordinate frames.
//!
//! Every page whose geometry is reported in a spatial coordinate system carries a frame that
//! names that coordinate system. PDF pages use raw PDF user-space points: values are in PDF
//! points with the origin at the bottom-left of the MediaBox, whose own lower-left corner may
//! be non-zero or negative and whose `/Rotate` is reported separately. OCR elements use the
//! processed raster's pixel coordinates with a top-left origin. Table cells and page geometry
//! use the page's frame (PDF points on PDF pages, raster pixels on standalone image pages).
//!
//! The frame records used to live only in `Metadata::additional`. They are now typed fields on
//! [`ExtractedDocument`](super::ExtractedDocument) and are still dual-written to the
//! `ocr_page_coordinate_frames` and `pdf_page_coordinate_frames` keys through 2.0.

use serde::{Deserialize, Serialize};

/// Unit of a page coordinate frame's coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum CoordinateUnit {
    /// PDF user-space points (1/72 inch).
    Point,
    /// Raster pixels.
    Pixel,
}

/// Origin corner of a coordinate frame's y axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum CoordinateOrigin {
    /// Origin at the bottom-left corner; y increases upward.
    BottomLeft,
    /// Origin at the top-left corner; y increases downward.
    TopLeft,
}

/// One OCR page's authoritative processed-raster coordinate frame (GH#1645).
///
/// `OcrElement` geometry lives in the processed raster's pixel space even when the rest of a
/// PDF page's document is normalized into PDF page points. The document-wide
/// `ocr_processed_image_width/height` metadata pair cannot describe differently sized,
/// preprocessed, or rotated pages. This per-page record is what a multi-page consumer joins
/// to an `OcrElement` through the element's own `page_number`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct OcrPageCoordinateFrame {
    /// 1-based page this frame describes.
    pub page_number: u32,
    /// Processed raster width in pixels.
    pub width: u32,
    /// Processed raster height in pixels.
    pub height: u32,
    /// Always [`CoordinateUnit::Pixel`].
    pub unit: CoordinateUnit,
    /// Always [`CoordinateOrigin::TopLeft`].
    pub origin: CoordinateOrigin,
}

impl OcrPageCoordinateFrame {
    /// `width`/`height` must already be known non-zero -- callers gate on that before
    /// constructing one, so this never represents a degenerate/fabricated frame.
    pub fn new(page_number: u32, width: u32, height: u32) -> Self {
        Self {
            page_number,
            width,
            height,
            unit: CoordinateUnit::Pixel,
            origin: CoordinateOrigin::TopLeft,
        }
    }
}

/// One PDF page's raw MediaBox coordinate frame (GH#1653 + GH#1654).
///
/// GH#1653: `origin_x`/`origin_y` are the MediaBox `llx`/`lly`, which can be non-zero and
/// negative -- a consumer that assumes `(0, 0)` mis-places every geometry field the page
/// reports. GH#1654: `clockwise_rotation` is the page `/Rotate`. Both gaps are one record,
/// not two, because a consumer needs the origin and the rotation together to place a page's
/// geometry in display space.
///
/// `width`/`height` are the MediaBox *extent* (`urx - llx`, `ury - lly`) and are deliberately
/// NOT swapped for a 90/270 rotation: this describes raw PDF user space, the space
/// [`Table::bounding_box`](super::Table::bounding_box), `HierarchicalBlock.bbox` and other segment
/// geometry actually live in
/// (`pdf::structure::types`), not the displayed/rotated frame. This is the opposite of
/// [`OcrPageCoordinateFrame`] above, which reports the already-rotated processed raster.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct PdfPageCoordinateFrame {
    /// 1-based page this frame describes.
    pub page_number: u32,
    /// MediaBox `llx`.
    pub origin_x: f32,
    /// MediaBox `lly`.
    pub origin_y: f32,
    /// MediaBox extent: `urx - llx`. Not swapped for 90/270 rotation.
    pub width: f32,
    /// MediaBox extent: `ury - lly`. Not swapped for 90/270 rotation.
    pub height: f32,
    /// Always [`CoordinateUnit::Point`].
    pub unit: CoordinateUnit,
    /// Always [`CoordinateOrigin::BottomLeft`].
    pub origin: CoordinateOrigin,
    /// The page `/Rotate`, normalized to one of `{0, 90, 180, 270}`.
    pub clockwise_rotation: i32,
}

impl PdfPageCoordinateFrame {
    /// Returns `None` for a MediaBox that does not yield a usable extent.
    ///
    /// A MediaBox is not guaranteed well-ordered -- the margin filter at this record's own
    /// call site defensively takes `min`/`max` over the same y pair -- so an inverted or
    /// degenerate box produces a zero or negative extent. Publishing that as an authoritative
    /// frame is worse than publishing nothing, so the page is omitted instead, matching the
    /// fail-closed convention `OcrPageCoordinateFrame` uses for invalid raster dimensions. ~keep
    pub fn from_media_box(
        page_number: u32,
        llx: f32,
        lly: f32,
        urx: f32,
        ury: f32,
        clockwise_rotation: i32,
    ) -> Option<Self> {
        let width = urx - llx;
        let height = ury - lly;
        if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
            return None;
        }
        Some(Self {
            page_number,
            origin_x: llx,
            origin_y: lly,
            width,
            height,
            unit: CoordinateUnit::Point,
            origin: CoordinateOrigin::BottomLeft,
            clockwise_rotation,
        })
    }

    /// The raw `(llx, lly, urx, ury)` MediaBox corners this frame describes.
    #[cfg_attr(alef, alef(skip))]
    pub fn media_box(&self) -> (f32, f32, f32, f32) {
        (
            self.origin_x,
            self.origin_y,
            self.origin_x + self.width,
            self.origin_y + self.height,
        )
    }
}

/// Metadata-additional key carrying the typed [`OcrPageCoordinateFrame`] records through 2.0.
pub(crate) const OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY: &str =
    crate::ocr_metadata_keys::OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY;
/// Metadata-additional key carrying the typed [`PdfPageCoordinateFrame`] records through 2.0.
pub(crate) const PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY: &str = "pdf_page_coordinate_frames";

/// Parse the legacy `metadata.additional` frame arrays into typed records (1.x wire input).
pub(crate) fn legacy_coordinate_frames(
    metadata: &super::Metadata,
) -> (Vec<OcrPageCoordinateFrame>, Vec<PdfPageCoordinateFrame>) {
    let ocr = metadata
        .additional
        .get(OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY)
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<OcrPageCoordinateFrame>>(value).ok())
        .unwrap_or_default();
    let pdf = metadata
        .additional
        .get(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY)
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<PdfPageCoordinateFrame>>(value).ok())
        .unwrap_or_default();
    (ocr, pdf)
}

/// Write both typed frame collections to `metadata.additional`, preserving the 1.x keys through 2.0.
pub(crate) fn dual_write_coordinate_frames(
    metadata: &mut super::Metadata,
    ocr: &[OcrPageCoordinateFrame],
    pdf: &[PdfPageCoordinateFrame],
) {
    if !ocr.is_empty() {
        metadata.additional.insert(
            std::borrow::Cow::Borrowed(OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            serde_json::json!(ocr),
        );
    }
    if !pdf.is_empty() {
        metadata.additional.insert(
            std::borrow::Cow::Borrowed(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            serde_json::json!(pdf),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_frame_serializes_its_legacy_record_shape() {
        let frame = OcrPageCoordinateFrame::new(2, 1240, 1754);
        let json = serde_json::to_value(frame).expect("OCR frame serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "page_number": 2,
                "width": 1240,
                "height": 1754,
                "unit": "pixel",
                "origin": "top_left"
            })
        );
        let decoded: OcrPageCoordinateFrame = serde_json::from_value(json).expect("OCR frame deserializes");
        assert_eq!(decoded, frame);
    }

    #[test]
    fn pdf_frame_serializes_its_legacy_record_shape() {
        let frame = PdfPageCoordinateFrame::from_media_box(1, 10.0, -100.0, 622.0, 692.0, 90).expect("valid frame");
        let json = serde_json::to_value(frame).expect("PDF frame serializes");
        assert_eq!(
            json,
            serde_json::json!({
                "page_number": 1,
                "origin_x": 10.0,
                "origin_y": -100.0,
                "width": 612.0,
                "height": 792.0,
                "unit": "point",
                "origin": "bottom_left",
                "clockwise_rotation": 90
            })
        );
        assert_eq!(frame.media_box(), (10.0, -100.0, 622.0, 692.0));
        let decoded: PdfPageCoordinateFrame = serde_json::from_value(json).expect("PDF frame deserializes");
        assert_eq!(decoded, frame);
    }

    #[test]
    fn legacy_additional_keys_backfill_the_typed_fields_and_stay_written() {
        let mut doc = crate::types::internal::InternalDocument::new("pdf");
        let ocr = OcrPageCoordinateFrame::new(1, 1700, 2200);
        let pdf = PdfPageCoordinateFrame::from_media_box(1, 10.0, -100.0, 622.0, 692.0, 0).expect("valid frame");
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            serde_json::json!([ocr]),
        );
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            serde_json::json!([pdf]),
        );

        let result =
            crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain);
        assert_eq!(result.ocr_page_coordinate_frames, Some(vec![ocr]));
        assert_eq!(result.pdf_page_coordinate_frames, Some(vec![pdf]));
        assert_eq!(
            result.metadata.additional.get(OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            Some(&serde_json::json!([ocr]))
        );
        assert_eq!(
            result.metadata.additional.get(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            Some(&serde_json::json!([pdf]))
        );
    }

    #[test]
    fn typed_frames_are_dual_written_to_the_additional_keys() {
        let ocr = OcrPageCoordinateFrame::new(2, 1240, 1754);
        let pdf = PdfPageCoordinateFrame::from_media_box(2, 0.0, 0.0, 612.0, 792.0, 90).expect("valid frame");
        let mut metadata = crate::types::Metadata::default();
        dual_write_coordinate_frames(&mut metadata, &[ocr], &[pdf]);
        assert_eq!(
            metadata.additional.get(OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            Some(&serde_json::json!([ocr]))
        );
        assert_eq!(
            metadata.additional.get(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            Some(&serde_json::json!([pdf]))
        );
    }

    #[test]
    fn legacy_extracted_document_json_without_typed_fields_remains_readable() {
        let legacy = serde_json::json!({
            "content": "page",
            "mime_type": "application/pdf",
            "metadata": {
                "additional": {
                    "pdf_page_coordinate_frames": [
                        { "page_number": 1, "origin_x": 10.0, "origin_y": -100.0,
                          "width": 612.0, "height": 792.0, "unit": "point",
                          "origin": "bottom_left", "clockwise_rotation": 0 }
                    ]
                }
            },
            "tables": []
        });
        let document: super::super::ExtractedDocument =
            serde_json::from_value(legacy).expect("a 1.x result without typed frame fields must deserialize");
        assert!(document.pdf_page_coordinate_frames.is_none());
        assert!(document.ocr_page_coordinate_frames.is_none());
        assert!(
            document
                .metadata
                .additional
                .contains_key(PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY)
        );

        let internal = crate::types::internal::InternalDocument::from(document);
        assert_eq!(
            internal.pdf_page_coordinate_frames,
            vec![PdfPageCoordinateFrame::from_media_box(1, 10.0, -100.0, 622.0, 692.0, 0).expect("valid frame")]
        );
    }

    #[test]
    fn pdf_frame_rejects_degenerate_media_boxes() {
        assert!(PdfPageCoordinateFrame::from_media_box(1, 10.0, 10.0, 10.0, 100.0, 0).is_none());
        assert!(PdfPageCoordinateFrame::from_media_box(1, 10.0, 10.0, 100.0, 10.0, 0).is_none());
        assert!(PdfPageCoordinateFrame::from_media_box(1, 0.0, 0.0, f32::NAN, 100.0, 0).is_none());
    }
}
