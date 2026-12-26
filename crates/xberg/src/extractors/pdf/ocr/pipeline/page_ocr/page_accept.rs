//! The last phase of one page: accept or reject its text.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use std::sync::Arc;

impl PageOcrContext<'_> {
    /// Judge the page's text, keep or reject it, and record what it says about the page.
    pub(super) async fn accept_page(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &BatchReads,
        ocr_result: crate::types::ExtractedDocument,
        margin: MarginFilter,
    ) -> OcrRunResult<()> {
        #[cfg(feature = "pdf")]
        let MarginFilter {
            content: margin_filtered_content,
            complete: margin_filter_complete,
        } = margin;
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            encoded,
            ..
        } = slot;
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let detached_number_source = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.number_source.as_ref());
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let number_config = detached_number_source.map_or(self.config, |source| &source.config);
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let number_page = super::number_recovery::PreparedPage {
            policy: super::number_recovery::PagePolicy {
                page_index_offset: if detached_number_source.is_some() {
                    0
                } else {
                    self.page_index_offset
                },
                accepted: false,
                scale_only: reads.number_frames[offset],
                deferred_structure: self.skip_document_global_heuristic && detached_number_source.is_none(),
                raster: detached_number_source
                    .and_then(|source| source.raster.as_ref())
                    .or_else(|| self.raster_dpis.get(&page_idx)),
                layout: self.has_layout_detections,
                transformed: self.tall_source_used
                    || reads.upright_correction[offset].0 != 0
                    || self.pages_with_recovered_xobject_payload[page_idx],
                structured: false,
                builtin: self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend),
            },
            source: detached_number_source
                .and_then(|source| {
                    source
                        .layer(document_page_number)
                        .map(|layer| (Arc::clone(&source.document), layer))
                })
                .or_else(|| {
                    self.lazy_pdf_render_state
                        .as_ref()
                        .map(|(pdf, _, _)| Arc::clone(pdf))
                        .zip(
                            self.page_ocr_hints
                                .as_ref()
                                .and_then(|hints| hints.native_layer(document_page_number)),
                        )
                })
                .map(|(document, layer)| super::number_recovery::PageSource {
                    document,
                    index: document_page_idx,
                    layer,
                    raster: encoded.1.clone(),
                    dimensions: (encoded.2, encoded.3),
                    metadata: &ocr_result.metadata,
                }),
            config: number_config,
            run: &self.number_recovery,
        };
        if self.capture_rasters {
            let (_, png_arc, w, h) = encoded;
            let png_bytes = crate::plugins::shared_image_bytes(&png_arc.png_for_output_async().await?);
            self.captured_rasters
                .push(build_page_raster_image(document_page_idx, png_bytes, *w, *h));
        }
        let dict_invalid_word_ratio = ocr_result
            .metadata
            .additional
            .get(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY)
            .and_then(|v| v.as_f64());
        let confidence = mean_text_conf_of(&ocr_result.metadata.additional);
        if let Some(summary) = page_ocr_confidence(
            self.backend_confidence_semantics,
            confidence,
            word_count_of(&ocr_result.metadata.additional).unwrap_or(0),
            &self.backend_name,
        ) {
            self.ocr_confidence_by_page.insert(document_page_number, summary);
        }
        #[cfg(feature = "pdf")]
        if (self.page_margins.top != 0.0 || self.page_margins.bottom != 0.0)
            && !margin_filter_complete
            && !ocr_result.content.trim().is_empty()
        {
            crate::core::diagnostics::push_warning_deduped(
                &mut self.margin_filter_warnings,
                ocr_margin_filter_capability_warning(),
            );
        }
        #[cfg(feature = "pdf")]
        let page_content = margin_filtered_content.unwrap_or(ocr_result.content);
        #[cfg(not(feature = "pdf"))]
        let page_content = ocr_result.content;
        let acceptance = accept_or_reject_ocr_page(
            document_page_idx,
            page_content,
            &self.ocr_output_thresholds,
            &mut self.recognition_noise_warnings,
            dict_invalid_word_ratio,
            self.backend_confidence_semantics,
            confidence,
        );
        self.page_texts[page_idx] = acceptance.content;
        self.rejected_pages[page_idx] = acceptance.discarded;
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        {
            let original = detached_number_source
                .is_some()
                .then(|| self.page_texts[page_idx].clone());
            self.number_recovered_pages[page_idx] = number_page
                .apply(
                    super::number_recovery::AcceptedRead {
                        accepted: !acceptance.discarded && acceptance.verdict.is_none(),
                        paragraphs: self.all_page_paragraphs[page_idx].as_deref_mut(),
                        text: &mut self.page_texts[page_idx],
                        warnings: &mut self.backend_page_warnings,
                    },
                    &self.collected_tables,
                    &self.accumulated_formulas,
                )
                .await;
            if self.number_recovered_pages[page_idx] && original.is_some() {
                self.number_primary_text = original;
            }
        }
        if let Some(verdict) = acceptance.verdict {
            self.recognition_noise_verdicts.push(verdict);
        }
        Ok(())
    }
}
