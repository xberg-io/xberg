//! Prepare render-space table detection and selected-read paragraph geometry.

use super::{
    detached_mixed_frame, page_read_dimensions, scale_detection_to_dimensions, scale_detection_to_ocr_coordinates,
};
use crate::layout::DetectionResult;
use crate::pdf::structure::types::PdfParagraph;
use crate::types::ExtractedDocument;

pub(super) struct ParagraphScale {
    pub(super) page_points: Option<(f32, f32)>,
    pub(super) detached: Option<(f32, f32)>,
    pub(super) points_per_pixel_override: Option<f32>,
}

pub(super) struct Frame {
    pub(super) read_raster: (u32, u32),
    pub(super) paragraph_scale: Option<(f32, f32)>,
    pub(super) points_per_pixel: f32,
    pub(super) render_detection: Option<DetectionResult>,
    pub(super) read_detection: Option<DetectionResult>,
}

/// Paragraph assembly uses the PDF's rotation ahead of image-derived rotation.
pub(super) fn page_rotation(
    page_index: usize,
    rotation_override: u32,
    pdf_rotations: Option<&[u32]>,
    image_rotations: Option<&[u32]>,
) -> u32 {
    if rotation_override != 0 {
        return rotation_override;
    }
    pdf_rotations
        .and_then(|rotations| rotations.get(page_index))
        .or_else(|| image_rotations.and_then(|rotations| rotations.get(page_index)))
        .copied()
        .unwrap_or(0)
}

pub(super) fn prepare(
    read: &ExtractedDocument,
    detection: Option<&DetectionResult>,
    (render_width, render_height): (u32, u32),
    scale: ParagraphScale,
    page_height: &mut f32,
    fallback_points_per_pixel: impl FnOnce(u32) -> f32,
) -> Frame {
    let render_detection = detection.map(|det| scale_detection_to_dimensions(det, render_width, render_height));
    let (read_width, read_height) = page_read_dimensions(read).unwrap_or((render_width, render_height));
    *page_height = read_height as f32;
    let paragraph_scale = scale
        .page_points
        .filter(|_| read_width > 0 && read_height > 0)
        .map(|(width, height)| (width / read_width as f32, height / read_height as f32));
    let points_per_pixel = paragraph_scale
        .or(scale.detached)
        .map(|(_, sy)| sy)
        .or(scale.points_per_pixel_override)
        .unwrap_or_else(|| fallback_points_per_pixel(read_height));
    let read_detection =
        detection.map(|det| scale_detection_to_ocr_coordinates(det, read, render_width, render_height));
    Frame {
        read_raster: (read_width, read_height),
        paragraph_scale,
        points_per_pixel,
        render_detection,
        read_detection,
    }
}

/// Paragraph geometry and the coordinate evidence published together for the page.
pub(super) struct ParagraphPublication {
    pub(super) paragraphs: Vec<PdfParagraph>,
    pub(super) raster: Option<(u32, u32)>,
    pub(super) ocr_scale: Option<(f32, f32)>,
}

/// The margin filter works in OCR pixels. Convert only after it has decided what survives,
/// so final assembly can compare paragraph bounds to recognized tables in MediaBox points.
pub(super) fn paragraphs_for_publication(
    mut paragraphs: Vec<PdfParagraph>,
    read_raster: (u32, u32),
    paragraph_scale: Option<(f32, f32)>,
    page_height: &mut f32,
) -> ParagraphPublication {
    if let Some(scale) = paragraph_scale {
        detached_mixed_frame::scale_paragraph_geometry(&mut paragraphs, scale);
        *page_height *= scale.1;
    }
    ParagraphPublication {
        paragraphs,
        raster: paragraph_scale.is_none().then_some(read_raster),
        ocr_scale: paragraph_scale.map(|_| (1.0, 1.0)),
    }
}
