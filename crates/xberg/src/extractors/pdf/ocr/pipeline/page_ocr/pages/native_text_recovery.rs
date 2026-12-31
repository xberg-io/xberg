//! Restore proven native text to the selected OCR read before normalizing its frame.

#[cfg(feature = "tokio-runtime")]
use super::super::{document, hidden_layer, layer_token_recovery, native_word_coverage};
use super::PageOcrHints;
use super::plan_automatic_latin_rows;
use crate::core::config::{ExtractionConfig, OcrQualityThresholds};
use crate::plugins::OcrBackend;
use crate::types::ExtractedDocument;
use std::sync::Arc;
use xberg_native_pdf::PdfDocument;

pub(super) struct PageRead<'a> {
    pub(super) config: &'a ExtractionConfig,
    pub(super) thresholds: &'a OcrQualityThresholds,
    pub(super) backend: &'a Arc<dyn OcrBackend>,
    pub(super) hints: Option<&'a PageOcrHints>,
    pub(super) detached_document: Option<&'a PdfDocument>,
    pub(super) rendered_document: Option<&'a PdfDocument>,
    pub(super) document_page_idx: usize,
    pub(super) document_page_number: u32,
    pub(super) upright: bool,
    pub(super) tall_source_used: bool,
    pub(super) recovered_embedded_payload: bool,
    pub(super) has_layout_detections: bool,
}

#[cfg(feature = "tokio-runtime")]
pub(super) struct LayerRecovery<'a> {
    pub(super) complete_native_words: bool,
    pub(super) native_ink_owned: bool,
    pub(super) page_idx: usize,
    pub(super) leading_khmer_rows: &'a mut ahash::AHashMap<usize, layer_token_recovery::LeadingKhmerRows>,
}

pub(super) fn apply(
    read: &mut ExtractedDocument,
    page: PageRead<'_>,
    #[cfg(feature = "tokio-runtime")] layer: LayerRecovery<'_>,
) {
    let joined_by_place = page
        .hints
        .is_some_and(|hints| hints.textless.contains(&page.document_page_number));
    // The later join owns the entire native layer on these textless pages. ~keep
    if !page.upright || joined_by_place || page.recovered_embedded_payload {
        return;
    }
    let pdf = page.detached_document.or(page.rendered_document);
    if !page.tall_source_used
        && !page.has_layout_detections
        && page.config.plugins().ocr().read().is_builtin_tesseract(page.backend)
        && let Some(pdf) = pdf
        && let Some(edits) = plan_automatic_latin_rows(
            pdf,
            (page.document_page_idx, page.document_page_number),
            read,
            page.hints
                .and_then(|hints| hints.decision_layer(page.document_page_number)),
            page.config,
            page.thresholds,
        )
    {
        use crate::extractors::pdf::reconcile::span_edit;
        span_edit::apply(span_edit::ReadSurfaces::of(read), edits);
    }
    #[cfg(feature = "tokio-runtime")]
    if !layer.complete_native_words
        && !layer.native_ink_owned
        && document::resolved_ocr_correction_degrees(&read.metadata).is_none_or(|angle| angle == 0)
        && document::native_preservation_is_automatic(page.config, page.document_page_number)
        && page.config.plugins().ocr().read().is_builtin_tesseract(page.backend)
        && let Some(pdf) = pdf
    {
        restore_layer_tokens(read, &page, layer, pdf);
    }
}

#[cfg(feature = "tokio-runtime")]
fn restore_layer_tokens(
    read: &mut ExtractedDocument,
    page: &PageRead<'_>,
    layer: LayerRecovery<'_>,
    pdf: &PdfDocument,
) {
    let limits = native_word_coverage::InkProofLimits {
        thresholds: page.thresholds,
        max_working_bytes: hidden_layer::preview_byte_limit(page.config),
        cancelled: &|| {
            page.config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
        },
    };
    let additions = if !page.config.requests_scanned_pages()
        && page
            .config
            .pdf_options
            .as_ref()
            .is_none_or(|pdf| !pdf.has_nonzero_raw_margins())
        && layer_token_recovery::is_english_read(read)
    {
        layer_token_recovery::plan_minority_khmer(pdf, page.document_page_idx, read, &limits)
    } else {
        None
    };
    if let Some(plan) = layer_token_recovery::plan_page(
        pdf,
        page.document_page_idx,
        read,
        page.hints
            .and_then(|hints| hints.decision_layer(page.document_page_number)),
        native_word_coverage::InkProofLimits { ..limits },
    ) {
        plan.apply(read, limits.cancelled);
    }
    if let Some((additions, leading)) = additions {
        let before = read.content.len();
        let plan = layer_token_recovery::plan_minority_khmer_edits(read, &additions, leading, limits.cancelled);
        if let Some(rows) = plan.apply(read) {
            layer.leading_khmer_rows.insert(layer.page_idx, rows);
        }
        if page.detached_document.is_some() && read.content.len() > before {
            tracing::debug!(
                page = page.document_page_number,
                "Detached Tesseract read recovered Khmer"
            );
        }
    }
}
