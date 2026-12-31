//! Assemble a page's OCR paragraphs when no layout detector classified them.

use super::{page_read_dimensions, paragraph_filtering};
use crate::core::config::ExtractionConfig;
use crate::pdf::native::text::PageMarginFractions;
use crate::pdf::structure::adapters::OcrFontSizeScale;
use crate::pdf::structure::types::PdfParagraph;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

pub(super) struct AssembledPage {
    pub(super) paragraphs: Vec<PdfParagraph>,
    pub(super) raster: (u32, u32),
    pub(super) margin_filter_complete: bool,
    pub(super) margin_filtered_content: Option<String>,
}

pub(super) fn assemble(
    read: &ExtractedDocument,
    document: &InternalDocument,
    rendered_raster: (u32, u32),
    page_turn: u16,
    points_per_pixel: impl FnOnce(u32) -> f32,
    config: &ExtractionConfig,
    margins: PageMarginFractions,
) -> AssembledPage {
    let raster = page_read_dimensions(read).unwrap_or(rendered_raster);
    // Both bbox and ocr_geometry still refer to the read's processed raster. ~keep
    let font_scale = OcrFontSizeScale::uniform(points_per_pixel(raster.1));
    let assemble = |document: &InternalDocument| {
        crate::pdf::structure::adapters::ocr_doc_to_paragraphs(document, raster.1, font_scale)
    };
    let mut paragraphs =
        super::super::half_turn::paragraphs_read_upright(document, (page_turn == 180).then_some(raster), assemble);
    let (margin_filter_complete, margin_filtered_content) =
        paragraph_filtering::filter(&mut paragraphs, config, raster.1 as f32, margins);
    AssembledPage {
        paragraphs,
        raster,
        margin_filter_complete,
        margin_filtered_content,
    }
}
