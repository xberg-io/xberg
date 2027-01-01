//! Publish the accepted text and evidence of a page after paragraph assembly.

use super::super::{
    EncodedPage, accept_or_reject_ocr_page, build_page_raster_image, mean_text_conf_of,
    ocr_margin_filter_capability_warning, page_ocr_confidence, word_count_of,
};
use super::{OcrRunResult, PageOcrContext};
use crate::types::ExtractedDocument;

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
use super::number_recovery::{AcceptedRead, PagePolicy, PageSource, PreparedPage};

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) struct NumberRead {
    pub(super) scale_only: bool,
    pub(super) transformed: bool,
    pub(super) builtin: bool,
}

impl PageOcrContext<'_> {
    pub(super) async fn publish_page(
        &mut self,
        index: usize,
        raster: &EncodedPage,
        read: ExtractedDocument,
        (margin_filter_complete, margin_filtered_content): (bool, Option<String>),
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))] number_read: NumberRead,
    ) -> OcrRunResult<()> {
        let document_page_idx = self.page_index_offset + index;
        let document_page_number = (document_page_idx + 1) as u32;
        if self.capture_rasters {
            let (_, source, width, height) = raster;
            let png_bytes = crate::plugins::shared_image_bytes(&source.png_for_output_async().await?);
            self.captured_rasters
                .push(build_page_raster_image(document_page_idx, png_bytes, *width, *height));
        }

        let metadata = &read.metadata.additional;
        let dict_invalid_word_ratio = metadata
            .get(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY)
            .and_then(serde_json::Value::as_f64);
        let confidence = mean_text_conf_of(metadata);
        if let Some(summary) = page_ocr_confidence(
            self.backend_confidence_semantics,
            confidence,
            word_count_of(metadata).unwrap_or(0),
            &self.backend_name,
        ) {
            self.ocr_confidence_by_page.insert(document_page_number, summary);
        }
        if (self.page_margins.top != 0.0 || self.page_margins.bottom != 0.0)
            && !margin_filter_complete
            && !read.content.trim().is_empty()
        {
            crate::core::diagnostics::push_warning_deduped(
                &mut self.margin_filter_warnings,
                ocr_margin_filter_capability_warning(),
            );
        }
        let acceptance = accept_or_reject_ocr_page(
            document_page_idx,
            margin_filtered_content.unwrap_or(read.content),
            &self.ocr_output_thresholds,
            &mut self.recognition_noise_warnings,
            dict_invalid_word_ratio,
            self.backend_confidence_semantics,
            confidence,
        );
        self.page_texts[index] = acceptance.content;
        self.rejected_pages[index] = acceptance.discarded;
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        self.recover_page_numbers(
            index,
            raster,
            &read.metadata,
            number_read,
            !acceptance.discarded && acceptance.verdict.is_none(),
        )
        .await;
        if let Some(mut verdict) = acceptance.verdict {
            verdict.blank_second_read = read.ocr_read_receipt.is_some_and(|receipt| receipt.blank_second_read);
            self.recognition_noise_verdicts.push(verdict);
        }
        Ok(())
    }

    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn recover_page_numbers(
        &mut self,
        index: usize,
        raster: &EncodedPage,
        metadata: &crate::types::Metadata,
        read: NumberRead,
        accepted: bool,
    ) {
        let document_page_idx = self.page_index_offset + index;
        let document_page_number = (document_page_idx + 1) as u32;
        let hints = self.page_ocr_hints.as_ref();
        let detached_number_source = hints.and_then(|hints| hints.number_source.as_ref());
        let source = detached_number_source
            .and_then(|source| {
                source
                    .layer(document_page_number)
                    .map(|layer| (std::sync::Arc::clone(&source.document), layer))
            })
            .or_else(|| {
                self.lazy_pdf_render_state
                    .as_ref()
                    .map(|(pdf, _, _)| std::sync::Arc::clone(pdf))
                    .zip(hints.and_then(|hints| hints.native_layer(document_page_number)))
            })
            .map(|(document, layer)| PageSource {
                document,
                index: document_page_idx,
                layer,
                raster: raster.1.clone(),
                dimensions: (raster.2, raster.3),
                metadata,
            });
        let numbered_page = PreparedPage {
            policy: PagePolicy {
                page_index_offset: if detached_number_source.is_some() {
                    0
                } else {
                    self.page_index_offset
                },
                accepted: false,
                scale_only: read.scale_only,
                deferred_structure: self.skip_document_global_heuristic && detached_number_source.is_none(),
                raster: detached_number_source
                    .and_then(|source| source.raster.as_ref())
                    .or_else(|| self.raster_dpis.get(&index)),
                layout: self.has_layout_detections,
                transformed: read.transformed,
                structured: false,
                builtin: read.builtin,
            },
            source,
            config: detached_number_source.map_or(self.config, |source| &source.config),
            run: &self.number_recovery,
        };
        let original = detached_number_source.is_some().then(|| self.page_texts[index].clone());
        let plan = numbered_page
            .plan(
                AcceptedRead {
                    accepted,
                    paragraphs: self.all_page_paragraphs[index].as_deref(),
                    text: &self.page_texts[index],
                    warnings: &mut self.backend_page_warnings,
                },
                &self.collected_tables,
                &self.accumulated_formulas,
            )
            .await;
        self.number_recovered_pages[index] = match (plan, self.all_page_paragraphs[index].as_deref_mut()) {
            (Some(plan), Some(paragraphs)) => plan.apply(paragraphs, &mut self.page_texts[index]),
            _ => false,
        };
        if self.number_recovered_pages[index] && original.is_some() {
            self.number_primary_text = original;
        }
    }
}
