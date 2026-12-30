//! Filter assembled OCR paragraphs while their geometry is still in raster pixels.

use super::{apply_ocr_layout_content_filter, filter_ocr_paragraphs_by_page_margins, ocr_paragraphs_plain_text};
use crate::core::config::ExtractionConfig;
use crate::pdf::native::text::PageMarginFractions;
use crate::pdf::structure::types::PdfParagraph;

/// Return whether margin filtering had enough geometry and a Plain snapshot if it removed text.
pub(super) fn filter(
    paragraphs: &mut Vec<PdfParagraph>,
    config: &ExtractionConfig,
    raster_height: f32,
    margins: PageMarginFractions,
) -> (bool, Option<String>) {
    apply_ocr_layout_content_filter(paragraphs, config);
    let outcome = filter_ocr_paragraphs_by_page_margins(paragraphs, raster_height, margins);
    // Explicit margin removal is silent. The caller warns only for missing geometry. ~keep
    (
        !outcome.missing_geometry,
        outcome.removed.then(|| ocr_paragraphs_plain_text(paragraphs)),
    )
}
