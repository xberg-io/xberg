//! Recheck native paint evidence against the selected OCR read before publication.

use std::sync::Arc;

use ahash::AHashMap;
use xberg_native_pdf::PdfDocument;

use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::pdf::ocr::{
    hidden_layer::PreviewWorkBudget, symbol_noise_background, symbol_noise_lines::paint,
};
use crate::types::{ExtractedDocument, ProcessingWarning};

pub(super) struct Page<'a> {
    pub(super) index: usize,
    pub(super) document_index: usize,
    pub(super) document: Option<&'a Arc<PdfDocument>>,
    pub(super) read: &'a ExtractedDocument,
    pub(super) has_paint_frame: bool,
    pub(super) tall_source_used: bool,
    pub(super) recovered_embedded_payload: bool,
    pub(super) rotation_override: u32,
}

pub(super) struct State<'a> {
    pub(super) background: &'a mut AHashMap<usize, symbol_noise_background::Evidence>,
    pub(super) work: &'a mut PreviewWorkBudget,
    pub(super) retention: &'a mut AHashMap<usize, paint::Retention>,
    pub(super) warnings: &'a mut Vec<ProcessingWarning>,
}

struct Eligibility {
    keep_background: bool,
    probe_paint: bool,
}

impl Page<'_> {
    fn eligibility(&self) -> Eligibility {
        let has_selected_frame = self.has_paint_frame && !self.tall_source_used && !self.recovered_embedded_payload;
        Eligibility {
            keep_background: has_selected_frame && self.rotation_override == 0,
            probe_paint: has_selected_frame && self.read.tables.is_empty(),
        }
    }
}

pub(super) async fn verify(page: Page<'_>, config: &ExtractionConfig, ocr_config: &OcrConfig, state: State<'_>) {
    let eligibility = page.eligibility();
    if !eligibility.keep_background {
        state.background.remove(&page.index);
    }

    if eligibility.probe_paint
        && let Some(pdf) = page.document
        && let Some(planned) = state
            .work
            .probe_page(|work| paint::plan(pdf, page.document_index, page.read, config, ocr_config, work))
        && let Some(retained) = planned
            .verify(Arc::clone(pdf), config, ocr_config, state.warnings)
            .await
    {
        state.retention.insert(page.index, retained);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Table;

    #[test]
    fn background_and_verified_paint_use_separate_eligibility() {
        let read = ExtractedDocument::default();
        let mut page = Page {
            index: 0,
            document_index: 0,
            document: None,
            read: &read,
            has_paint_frame: true,
            tall_source_used: false,
            recovered_embedded_payload: false,
            rotation_override: 0,
        };
        let eligibility = page.eligibility();
        assert!(eligibility.keep_background && eligibility.probe_paint);

        page.rotation_override = 90;
        let eligibility = page.eligibility();
        assert!(!eligibility.keep_background && eligibility.probe_paint);

        let read_with_table = ExtractedDocument {
            tables: vec![Arc::new(Table::default())],
            ..Default::default()
        };
        page.rotation_override = 0;
        page.read = &read_with_table;
        let eligibility = page.eligibility();
        assert!(eligibility.keep_background && !eligibility.probe_paint);

        page.read = &read;
        page.recovered_embedded_payload = true;
        let eligibility = page.eligibility();
        assert!(!eligibility.keep_background && !eligibility.probe_paint);
    }
}
