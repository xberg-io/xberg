//! Phases that check one page read and restore what it lost.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Take this page's read and apply the sparse-glyph acceptance rule to it.
    pub(super) fn take_read(
        &self,
        slot: &PageSlot<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<crate::types::ExtractedDocument> {
        let &PageSlot { offset, encoded, .. } = slot;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        let ocr_result = reads.results[offset].take().expect("OCR result missing for page");
        #[cfg(all(
            test,
            paddle_ocr,
            feature = "ocr",
            feature = "bundle-tessdata-eng",
            not(target_arch = "wasm32")
        ))]
        let mut ocr_result = sparse_glyph_read::test_implicit_attempt(
            ocr_result,
            base_ocr_config,
            encoded.2,
            encoded.3,
            self.page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.sparse_glyph_trial.as_ref()),
        );
        #[cfg(not(all(
            test,
            paddle_ocr,
            feature = "ocr",
            feature = "bundle-tessdata-eng",
            not(target_arch = "wasm32")
        )))]
        let mut ocr_result = ocr_result;
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(words) = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.sparse_glyph_trial.as_ref())
            && !sparse_glyph_read::accepted_pipeline_read(
                words,
                &ocr_result,
                (encoded.2, encoded.3),
                &base_ocr_config.effective_thresholds(),
                self.backend.capabilities().confidence_semantics,
            )
        {
            return Err(sparse_glyph_read::declined());
        }
        Ok(ocr_result)
    }

    /// Collect the source evidence a read is judged with before any recovery changes it.
    pub(super) async fn probe_read(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &BatchReads,
        ocr_result: &mut crate::types::ExtractedDocument,
    ) -> OcrRunResult<()> {
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            encoded,
            ..
        } = slot;
        let base_ocr_config = self.resolved_ocr_config.as_ref();
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        // The complete source supplies this count. A detached page counts the document it came
        // from: a build with an automatic fallback stage reads a one-page scan through the
        // per-page pipeline, which detaches it. Stored-scan and layout-guided calls have zero. ~keep
        if let Some(rows) = ocr_result.ocr_internal_document.as_ref().and_then(|doc| {
            let source_page_count = match self.detached_page {
                _ if self.lazy_pdf_page_count != 0 => self.lazy_pdf_page_count,
                Some(page) if !self.has_stored_scan && !self.has_layout_detections => {
                    page.document.page_count().unwrap_or_default()
                }
                _ => 0,
            };
            super::document::certified_scan_html_rows(self.config, source_page_count, self.builtin_tesseract, doc)
        }) {
            self.owned_scan_rows = Some(rows.to_owned());
        }

        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if !self.has_stored_scan
            && !self.tall_source_used
            && reads.upright_correction[offset].0 == 0
            // The probe has nothing to anchor without a retained read. ~keep
            && ocr_result.retained_hocr_read.is_some()
            && let Some(source) = self
                .detached_page
                .map(|page| (page.document, document_page_idx))
                .or_else(|| {
                    self.lazy_pdf_render_state
                        .as_ref()
                        .map(|(pdf, _, _)| (pdf.as_ref(), page_idx))
                })
            && !skip_optional_read_at_limit(
                self.config,
                self.content,
                self.detached_page.is_some(),
                &mut self.page_failure_warnings,
            )
        {
            super::tall_source::probe_anchored_occurrences(
                ocr_result,
                &self.backend,
                self.config,
                &self.config.ocr_for_page(base_ocr_config, document_page_idx),
                source,
                encoded,
            )
            .await?;
        }

        #[cfg(all(test, feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(read) = ocr_result.retained_hocr_read.as_ref() {
            tracing::trace!(
                total_pages = self.total_pages,
                has_stored_scan = self.has_stored_scan,
                tall_source_used = self.tall_source_used,
                raw_frame = ocr_result.raw_ocr_source_frame.is_some(),
                frame = ?super::document::processed_ocr_layout_dimensions(&ocr_result.metadata),
                read_frame = ?read.dimensions,
                owners = ocr_result.ocr_internal_document.as_ref()
                    .is_some_and(|doc| read.matches(&read.transcript, read.dimensions, doc)),
                "selected OCR batch receipt gates");
        }

        #[cfg(feature = "pdf")]
        if self.total_pages == 1
            && ocr_result.raw_ocr_source_frame.is_none()
            && let Some(read) = ocr_result.retained_hocr_read.take()
            && let Some(frame) = super::document::processed_ocr_layout_dimensions(&ocr_result.metadata)
            && let Some(doc) = ocr_result.ocr_internal_document.as_ref()
            && read.matches(&read.transcript, frame, doc)
        {
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if !self.has_stored_scan && !self.tall_source_used {
                self.region_replay_raster = super::tall_source::region_replay::certified_raster(
                    &read,
                    ocr_result,
                    encoded,
                    self.config,
                    (base_ocr_config, &self.backend),
                    reads.upright_correction[offset].0,
                );
            }
            self.retained_hocr_read = Some(read);
        }
        Ok(())
    }

    /// Record what the native text layer proves about the words the backend read.
    pub(super) fn record_native_evidence(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &BatchReads,
        ocr_result: &crate::types::ExtractedDocument,
    ) {
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            ..
        } = slot;
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if self.can_retry_orientation && reads.upright_correction[offset].0 == 0 {
            let coverage_layer = self
                .page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.native_coverage_layers.as_ref())
                .and_then(|layers| layers.get(&document_page_number))
                .map(String::as_str);
            let lost_glyph_layer = self
                .page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.single_native_type0_page.as_deref())
                .filter(|_| {
                    document_page_idx == 0 && super::document::native_preservation_is_automatic(self.config, 1)
                });
            let pdf = self
                .detached_page
                .map(|source| source.document)
                .or_else(|| self.lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()));
            if let (Some(pdf), Some(layer)) = (pdf, coverage_layer.filter(|_| self.detached_page.is_some())) {
                self.complete_native_words =
                    super::native_word_coverage::covers_complete_native_page(pdf, document_page_idx, layer, ocr_result);
            }
            if let (Some(pdf), Some(layer)) = (
                pdf,
                coverage_layer
                    .filter(|_| self.detached_page.is_some())
                    .or(lost_glyph_layer),
            ) {
                self.native_placed_words =
                    super::native_word_coverage::read_words_at_native_place(pdf, document_page_idx, ocr_result);
                self.native_ink_owned = !self.complete_native_words
                    && super::document::native_preservation_is_automatic(self.config, document_page_number)
                    && super::native_word_coverage::native_text_paints_all_read_ink(
                        pdf,
                        document_page_idx,
                        layer,
                        ocr_result,
                        super::native_word_coverage::InkProofLimits {
                            thresholds: &self.ocr_output_thresholds,
                            max_working_bytes: super::hidden_layer::preview_byte_limit(self.config),
                            cancelled: &|| {
                                self.config
                                    .runtime
                                    .cancel_token
                                    .as_ref()
                                    .is_some_and(|token| token.is_cancelled())
                            },
                        },
                    );
            }
        }
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if self.can_retry_orientation
            && reads.upright_correction[offset].0 == 0
            && let Some(source) = self.detached_page.filter(|_| !self.has_stored_scan)
            && let Some(layer) = self
                .page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.decision_layer(document_page_number))
        {
            self.matched_layer_occurrences = super::document::MatchedLayerOccurrences::capture(
                source.document,
                document_page_idx,
                layer,
                ocr_result,
            );
        }
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if self
            .page_ocr_hints
            .as_ref()
            .is_some_and(|hints| hints.probing_hidden_layer)
            && reads.upright_correction[offset].0 == 0
            && !self.pages_with_recovered_xobject_payload[page_idx]
            && let Some(pdf) = self
                .detached_page
                .map(|source| source.document)
                .or_else(|| self.lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            self.hidden_layer_alignment =
                super::native_word_coverage::layer_words_on_read_words(pdf, document_page_idx, ocr_result);
        }
    }

    /// Publish the read's document and restore the rows the text layer shows it lost.
    pub(super) fn recover_lost_rows(
        &mut self,
        slot: &PageSlot<'_>,
        reads: &BatchReads,
        ocr_result: &mut crate::types::ExtractedDocument,
    ) -> OcrRunResult<()> {
        let &PageSlot {
            offset,
            page_idx,
            document_page_idx,
            document_page_number,
            ..
        } = slot;
        crate::extraction::derive::adopt_public_ocr_document(
            ocr_result,
            self.config.security_limits.as_ref().unwrap_or(&Default::default()),
        )?;
        #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
        if reads.upright_correction[offset].0 == 0
            && !self.tall_source_used
            && !self.pages_with_recovered_xobject_payload[page_idx]
            && !self.has_layout_detections
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
            && let Some(pdf) = self
                .detached_page
                .map(|source| source.document)
                .or_else(|| self.lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            recover_automatic_latin_rows(
                pdf,
                (document_page_idx, document_page_number),
                ocr_result,
                self.page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.decision_layer(document_page_number)),
                self.config,
                &self.ocr_output_thresholds,
            );
        }
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        if reads.upright_correction[offset].0 == 0
            && !self.complete_native_words
            && !self.native_ink_owned
            && !self.pages_with_recovered_xobject_payload[page_idx]
            && super::document::resolved_ocr_correction_degrees(&ocr_result.metadata).is_none_or(|angle| angle == 0)
            && super::document::native_preservation_is_automatic(self.config, document_page_number)
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
            && let Some(pdf) = self
                .detached_page
                .map(|source| source.document)
                .or_else(|| self.lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            let limits = super::native_word_coverage::InkProofLimits {
                thresholds: &self.ocr_output_thresholds,
                max_working_bytes: super::hidden_layer::preview_byte_limit(self.config),
                cancelled: &|| {
                    self.config
                        .runtime
                        .cancel_token
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled())
                },
            };
            let additions = if !self.config.requests_scanned_pages()
                && self
                    .config
                    .pdf_options
                    .as_ref()
                    .is_none_or(|pdf| !pdf.has_nonzero_raw_margins())
                && super::layer_token_recovery::is_english_read(ocr_result)
            {
                super::layer_token_recovery::plan_minority_khmer(pdf, document_page_idx, ocr_result, &limits)
            } else {
                None
            };
            super::layer_token_recovery::recover_page(
                pdf,
                document_page_idx,
                ocr_result,
                self.page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.decision_layer(document_page_number)),
                super::native_word_coverage::InkProofLimits { ..limits },
            );
            if let Some((additions, leading)) = additions {
                let before = ocr_result.content.len();
                if let Some(rows) =
                    super::layer_token_recovery::apply_minority_khmer(ocr_result, &additions, leading, limits.cancelled)
                {
                    self.leading_khmer_rows.insert(page_idx, rows);
                }
                if self.detached_page.is_some() && ocr_result.content.len() > before {
                    tracing::debug!(page = document_page_number, "Detached Tesseract read recovered Khmer");
                }
            }
        }
        Ok(())
    }
}
