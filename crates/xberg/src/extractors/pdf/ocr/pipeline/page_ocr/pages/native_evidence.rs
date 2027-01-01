//! Collect native-layer evidence before adopting the public OCR document.

use super::super::{document, hidden_layer, native_word_coverage};
use super::PageOcrHints;
use crate::core::config::{ExtractionConfig, OcrQualityThresholds};
use crate::types::ExtractedDocument;
use ahash::AHashSet;
use std::collections::HashSet;
use xberg_native_pdf::PdfDocument;

pub(super) struct PageRead<'a> {
    pub(super) result: &'a ExtractedDocument,
    pub(super) config: &'a ExtractionConfig,
    pub(super) thresholds: &'a OcrQualityThresholds,
    pub(super) hints: Option<&'a PageOcrHints>,
    pub(super) detached_document: Option<&'a PdfDocument>,
    pub(super) rendered_document: Option<&'a PdfDocument>,
    pub(super) document_page_idx: usize,
    pub(super) document_page_number: u32,
    pub(super) upright: bool,
    pub(super) can_retry_orientation: bool,
    #[cfg(feature = "tokio-runtime")]
    pub(super) has_stored_scan: bool,
    pub(super) recovered_embedded_payload: bool,
}

pub(super) struct Evidence<'a> {
    pub(super) complete_native_words: &'a mut bool,
    pub(super) native_placed_words: &'a mut HashSet<String>,
    pub(super) native_ink_owned: &'a mut bool,
    #[cfg(feature = "tokio-runtime")]
    pub(super) matched_layer_occurrences: &'a mut Option<document::MatchedLayerOccurrences>,
    pub(super) hidden_layer_alignment: &'a mut Option<f64>,
}

/// Each probe updates its evidence only when its source and geometry qualify.
pub(super) fn collect(read: PageRead<'_>, evidence: Evidence<'_>) {
    if !read.upright {
        return;
    }
    let pdf = read.detached_document.or(read.rendered_document);
    if read.can_retry_orientation {
        let coverage_layer = read
            .hints
            .and_then(|hints| hints.native_coverage_layers.as_ref())
            .and_then(|layers| layers.get(&read.document_page_number))
            .map(String::as_str)
            .filter(|_| read.detached_document.is_some());
        let lost_glyph_layer = read
            .hints
            .and_then(|hints| hints.single_native_type0_page.as_deref())
            .filter(|_| read.document_page_idx == 0 && document::native_preservation_is_automatic(read.config, 1));
        if let (Some(pdf), Some(layer)) = (pdf, coverage_layer) {
            *evidence.complete_native_words =
                native_word_coverage::covers_complete_native_page(pdf, read.document_page_idx, layer, read.result);
        }
        if let (Some(pdf), Some(layer)) = (pdf, coverage_layer.or(lost_glyph_layer)) {
            *evidence.native_placed_words =
                native_word_coverage::read_words_at_native_place(pdf, read.document_page_idx, read.result);
            *evidence.native_ink_owned = !*evidence.complete_native_words
                && document::native_preservation_is_automatic(read.config, read.document_page_number)
                && native_word_coverage::native_text_paints_all_read_ink(
                    pdf,
                    read.document_page_idx,
                    layer,
                    read.result,
                    native_word_coverage::InkProofLimits {
                        thresholds: read.thresholds,
                        max_working_bytes: hidden_layer::preview_byte_limit(read.config),
                        cancelled: &|| {
                            read.config
                                .runtime
                                .cancel_token
                                .as_ref()
                                .is_some_and(|token| token.is_cancelled())
                        },
                    },
                );
        }
    }

    #[cfg(feature = "tokio-runtime")]
    if read.can_retry_orientation
        && let Some(pdf) = read.detached_document.filter(|_| !read.has_stored_scan)
        && let Some(layer) = read
            .hints
            .and_then(|hints| hints.decision_layer(read.document_page_number))
    {
        *evidence.matched_layer_occurrences =
            document::MatchedLayerOccurrences::capture(pdf, read.document_page_idx, layer, read.result);
    }

    if read.hints.is_some_and(|hints| hints.probing_hidden_layer)
        && !read.recovered_embedded_payload
        && let Some(pdf) = pdf
    {
        *evidence.hidden_layer_alignment =
            native_word_coverage::layer_words_on_read_words(pdf, read.document_page_idx, read.result);
    }
}

pub(super) struct BandRedrawPage<'a> {
    pub(super) detached_document: Option<&'a PdfDocument>,
    pub(super) rendered_document: Option<&'a PdfDocument>,
    pub(super) document_page_idx: usize,
    pub(super) document_page_number: u32,
}

/// A band-page proof needs word boxes in the whole-raster frame. Undoing a turn clears the boxes,
/// and the redraw helper rejects raw margins because they crop that frame.
pub(super) fn band_redrawn_rows(
    page: BandRedrawPage<'_>,
    result: &ExtractedDocument,
    hints: Option<&PageOcrHints>,
    config: &ExtractionConfig,
) -> Option<AHashSet<String>> {
    let document = result.ocr_internal_document.as_ref()?;
    let pdf = page.detached_document.or(page.rendered_document)?;
    let band_kept = hints.map_or(&[][..], |hints| hints.band_kept.as_slice());
    let rows = native_word_coverage::redrawn_rows_of_read(
        (pdf, page.document_page_idx),
        (band_kept, page.document_page_number),
        config.pdf_options.as_ref(),
        &document.ocr_word_lines,
        hidden_layer::preview_byte_limit(config),
        &|| {
            config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
        },
    );
    (!rows.is_empty()).then_some(rows)
}
