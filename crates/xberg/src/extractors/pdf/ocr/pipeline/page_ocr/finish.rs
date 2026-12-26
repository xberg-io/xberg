// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Join page texts the way the run returns them.
    fn join_pages(&self, texts: &[String]) -> String {
        let marker_format = super::super::super::super::ocr_page_marker_format(self.config);
        super::document::join_run_pages(texts, marker_format, self.page_index_offset)
    }

    /// Assemble the document the page batches read, dropping what the quality gates rejected.
    pub(super) async fn finish(
        mut self,
        band_redrawn_rows: ahash::AHashMap<u32, ahash::AHashSet<String>>,
    ) -> OcrRunResult<PageOcrOutput> {
        self.settle_page_failures()?;

        let mean_text_conf = match (self.conf_count > 0, self.backend_confidence_scale) {
            (true, Some(scale_max)) => Some((self.conf_sum / self.conf_count as f64) / scale_max),
            _ => None,
        };

        let unpruned_page_texts = self.prune_symbol_noise();

        #[cfg_attr(
            not(all(
                feature = "ocr",
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            )),
            allow(unused_mut)
        )]
        let mut result = self.join_pages(&self.page_texts);
        #[cfg_attr(
            not(all(
                feature = "ocr",
                feature = "pdf",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            )),
            allow(unused_mut)
        )]
        let mut unpruned_text = (!unpruned_page_texts.is_empty()).then(|| {
            let mut texts = self.page_texts.clone();
            for (page_idx, original) in &unpruned_page_texts {
                texts[*page_idx] = original.clone();
            }
            self.join_pages(&texts)
        });

        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if let Some(primary) = &self.number_primary_text {
            unpruned_text = Some(self.join_pages(std::slice::from_ref(primary)));
        }
        self.drop_rejected_pages();
        let (ocr_doc, mut raw_page_paragraphs) = self.assemble_run_document();
        let ocr_doc = self
            .complete_run_document(ocr_doc, &mut raw_page_paragraphs, &mut result, &mut unpruned_text)
            .await?;

        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        self.reject_for_native_layer(ocr_doc.as_ref())?;

        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        let discarded_visible_native_page = self.discarded_visible_native_page(&result, ocr_doc.as_ref()).await?;
        #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
        let discarded_visible_native_page = false;

        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if let Some(document) = ocr_doc.as_ref()
            && super::number_recovery::synchronize_plain_pages(
                document,
                &self.number_recovered_pages,
                &mut self.page_texts,
                &self.config.output_format,
            )
        {
            result = self.join_pages(&self.page_texts);
        }

        #[cfg(feature = "pdf")]
        let ocr_doc = self.attach_run_diagnostics(ocr_doc, &result);
        // Without `pdf` there is no page renderer, so no page-level OCR runs and the vector is
        // always empty; bind it so the non-pdf build does not warn about an unused value.
        #[cfg(not(feature = "pdf"))]
        let _ = (
            &self.recognition_noise_warnings,
            &self.page_failure_warnings,
            &self.backend_page_warnings,
            &self.backend_additional_metadata,
            &self.page_segmentation_modes,
        );

        #[cfg(feature = "pdf")]
        self.config.runtime.record_render_warnings(self.render_warnings);

        Ok((
            result,
            mean_text_conf,
            self.collected_tables,
            self.all_ocr_elements,
            ocr_doc,
            self.accumulated_llm_usage,
            self.page_texts,
            if self.capture_rasters {
                Some(self.captured_rasters)
            } else {
                None
            },
            self.accumulated_formulas,
            raw_page_paragraphs,
            self.preprocessing_by_page,
            self.ocr_confidence_by_page,
            self.recognition_noise_verdicts,
            OcrReadEvidence {
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                caption: self.caption,
                no_admitted_images: self.no_admitted_images,
                unpruned_text,
                discarded_visible_native_page,
                #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                complete_native_words: self.complete_native_words,
                #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                native_ink_owned: self.native_ink_owned,
                #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                native_placed_words: self.native_placed_words,
                band_redrawn_rows,
                #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                hidden_layer_alignment: self.hidden_layer_alignment,
                #[cfg(all(
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                matched_layer_occurrences: self
                    .matched_layer_occurrences
                    .filter(|_| !self.tall_source_used && self.pages_with_recovered_xobject_payload == [false]),
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                number_primary_text: self.number_primary_text,
                #[cfg(feature = "pdf")]
                retained_hocr_read: self.retained_hocr_read,
                #[cfg(all(
                    test,
                    feature = "pdf",
                    feature = "ocr",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                region_replay_raster: self.region_replay_raster,
                #[cfg(not(feature = "pdf"))]
                retained_hocr_read: None,
                original_tesseract_raster: {
                    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
                    {
                        self.detached_page.is_some()
                            && self.images.is_some_and(|images| images.len() == 1)
                            && self.can_retry_orientation
                            && !self.tall_source_used
                            && self.pages_with_recovered_xobject_payload == [false]
                    }
                    #[cfg(not(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32"))))]
                    {
                        false
                    }
                },
            },
        ))
    }
}
