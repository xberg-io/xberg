//! Filter the selected structured read and prepare its page snapshot for publication.

use crate::core::diagnostics::push_warning_deduped;
use crate::extraction::derive::has_ocr_structure;
use crate::extractors::pdf::ocr::document::{
    PublicOcrOutputFrame, filter_structured_ocr_page_by_page_margins, normalize_mixed_ocr_document_page,
    ocr_margin_filter_capability_warning, place_public_ocr_bboxes,
};
use crate::extractors::pdf::ocr::rendering::{FullPdfRenderState, PageBoxPt};
use crate::pdf::native::text::PageMarginFractions;
use crate::types::{ExtractedDocument, ProcessingWarning, internal::InternalDocument};

pub(super) struct SnapshotFrame<'a> {
    pub(super) processed_raster: Option<(u32, u32)>,
    pub(super) render_raster: (u32, u32),
    pub(super) native_render: Option<&'a FullPdfRenderState>,
    pub(super) page_idx: usize,
    pub(super) has_xobject_document: bool,
    pub(super) layout_page_points: Option<(f32, f32)>,
}

pub(super) fn from_selected_read(
    ocr_result: &mut ExtractedDocument,
    frame: SnapshotFrame<'_>,
    margins: PageMarginFractions,
    document_page_number: u32,
    margin_filter_warnings: &mut Vec<ProcessingWarning>,
) -> Option<InternalDocument> {
    if !has_ocr_structure(ocr_result) {
        return None;
    }
    let document = ocr_result.ocr_internal_document.as_mut()?;
    let processed = frame.processed_raster.unwrap_or(frame.render_raster);
    let outcome = filter_structured_ocr_page_by_page_margins(document, processed.1 as f32, margins);
    if outcome.removed {
        ocr_result.content = crate::rendering::render_plain(document);
    }
    if outcome.missing_geometry {
        push_warning_deduped(margin_filter_warnings, ocr_margin_filter_capability_warning());
    }
    let mut document = document.clone();
    let output_frame = if let Some((pdf, _, _)) = frame.native_render {
        PublicOcrOutputFrame::PdfPage {
            raster: processed,
            page_box: PageBoxPt::from_pdf(pdf, frame.page_idx),
        }
    } else if frame.has_xobject_document {
        // ~keep The detached PDF owner scales canonical bottom-left raster boxes once.
        PublicOcrOutputFrame::PdfRaster {
            processed,
            raster: frame.render_raster,
        }
    } else if let Some(points) = frame.layout_page_points {
        PublicOcrOutputFrame::PdfPage {
            raster: processed,
            page_box: PageBoxPt::from_size(points),
        }
    } else {
        PublicOcrOutputFrame::ImagePixels
    };
    place_public_ocr_bboxes(&mut document, output_frame);
    normalize_mixed_ocr_document_page(&mut document, document_page_number);
    Some(document)
}
