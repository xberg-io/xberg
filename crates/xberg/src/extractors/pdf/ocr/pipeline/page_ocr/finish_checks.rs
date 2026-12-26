//! Finishing checks that reject a run, and the diagnostics its document carries.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl PageOcrContext<'_> {
    /// Reject a run whose read must give way to the page's native text layer.
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) fn reject_for_native_layer(
        &mut self,
        ocr_doc: Option<&crate::types::internal::InternalDocument>,
    ) -> OcrRunResult<()> {
        if let Some(native) = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.single_native_type0_page.as_deref())
            && let [read] = self.page_texts.as_slice()
            && self.page_index_offset == 0
            && self.images.is_none()
            && !self.has_layout_detections
            && self.raster_dpis.get(&0).is_some_and(|raster| raster.type0_ink_loss)
            && super::document::native_preservation_is_automatic(self.config, 1)
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
            && !self.tall_source_used
            && self.pages_with_recovered_xobject_payload == [false]
            && self.public_ocr_pages.is_empty()
            && self.accumulated_formulas.is_empty()
            && self.accumulated_llm_usage.is_empty()
            && super::native_word_coverage::single_page_type0_structure_can_yield_to_native(
                ocr_doc,
                read,
                &self.collected_tables,
            )
            && super::document::type0_native_is_corroborated(
                native,
                read,
                &self.ocr_output_thresholds,
                super::document::Type0ReadEvidence {
                    ink_owned: self.native_ink_owned,
                    words_covered: self.complete_native_words,
                    placed_words: &self.native_placed_words,
                    noisy_read: self
                        .recognition_noise_verdicts
                        .iter()
                        .any(|verdict| verdict.page_index == 0 && verdict.low_confidence),
                },
            )
        {
            self.config
                .runtime
                .record_render_warnings(std::mem::take(&mut self.render_warnings));
            return Err(type0_ocr_rejection());
        }

        if self.native_ink_owned
            && self.detached_page.is_none()
            && self.images.is_none()
            && self.page_index_offset == 0
            && !self.has_layout_detections
            && !self.tall_source_used
            && let [read] = self.page_texts.as_slice()
            && !read.trim().is_empty()
            && self.pages_with_recovered_xobject_payload == [false]
            && self.public_ocr_pages.is_empty()
            && self.collected_tables.is_empty()
            && self.accumulated_formulas.is_empty()
            && self.accumulated_llm_usage.is_empty()
            && ocr_doc.is_none_or(|doc| super::native_word_coverage::only_segments_certified_tesseract_text(doc, read))
        {
            self.config
                .runtime
                .record_render_warnings(std::mem::take(&mut self.render_warnings));
            let lost = self
                .page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.single_native_type0_page.as_deref())
                .map_or(0, |native| {
                    native
                        .matches(super::super::super::super::unmapped_glyphs::is_lost_glyph)
                        .count()
                });
            return Err(lost_glyph_ocr_rejection(lost));
        }
        Ok(())
    }

    /// Whether the one page was discarded although the native layer it shows can be certified.
    #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) async fn discarded_visible_native_page(
        &mut self,
        result: &str,
        ocr_doc: Option<&crate::types::internal::InternalDocument>,
    ) -> OcrRunResult<bool> {
        Ok(matches!(
            self.recognition_noise_verdicts.as_slice(),
            [verdict] if verdict.page_index == 0 && verdict.discarded
        ) && self.page_index_offset == 0
            && matches!(self.page_texts.as_slice(), [text] if text.trim().is_empty())
            && result.trim().is_empty()
            && ocr_doc.is_none()
            && !self.has_layout_detections
            && !self.capture_rasters
            && self.collected_tables.is_empty()
            && self.all_ocr_elements.is_empty()
            && self.accumulated_formulas.is_empty()
            && self.accumulated_llm_usage.is_empty()
            && self.page_failures.is_empty()
            && !self.config.requests_scanned_pages()
            && super::document::native_preservation_is_automatic(self.config, 1)
            && self.config.plugins().ocr().read().is_builtin_tesseract(&self.backend)
            && certify_discarded_native_layer(
                self.lazy_pdf_render_state.clone(),
                self.page_ocr_hints.as_ref(),
                self.config,
            )
            .await?)
    }

    /// Place the document's boxes and attach the run's warnings, failures and metadata to it.
    #[cfg(feature = "pdf")]
    pub(super) fn attach_run_diagnostics(
        &mut self,
        ocr_doc: Option<crate::types::internal::InternalDocument>,
        result: &str,
    ) -> Option<crate::types::internal::InternalDocument> {
        let mut warnings = std::mem::take(&mut self.image_fallback_warnings);
        warnings.extend(std::mem::take(&mut self.recognition_noise_warnings));
        warnings.extend(std::mem::take(&mut self.page_failure_warnings));
        warnings.extend(std::mem::take(&mut self.margin_filter_warnings));
        warnings.extend(std::mem::take(&mut self.backend_page_warnings));
        let mut ocr_doc = attach_ocr_fallback_warnings(ocr_doc, result, warnings);
        // A run that owns its pages' render publishes this document as it is, so its boxes
        // leave the OCR raster here. A detached page's owner places them itself. The page
        // frame comes from whichever source this route has: the render state it opened, the
        // pre-rendered page geometry read from `content`, or the detached page's document. ~keep
        if !self.skip_document_global_heuristic
            && let Some(doc) = ocr_doc.as_mut()
        {
            let page_size_pt = |index: usize| -> Option<(f32, f32)> {
                if let Some((pdf, _, _)) = self.lazy_pdf_render_state.as_ref() {
                    return Some(page_dimensions_pt(pdf, index));
                }
                if let Some(&(width, height)) = self
                    .external_image_page_geometry
                    .as_ref()
                    .and_then(|geometry| geometry.dimensions_pt.get(index))
                {
                    return Some((width, height));
                }
                let source = self.detached_page?;
                let document_page = self.page_index_offset.checked_add(index)?;
                let page_count = source.document.page_count().ok()?;
                (document_page < page_count).then(|| page_dimensions_pt(source.document, document_page))
            };
            super::document::scale_assembled_ocr_bboxes(doc, |page| {
                super::document::assembled_page_scale(
                    page,
                    self.public_ocr_pages.contains_key(&page),
                    self.page_index_offset,
                    &self.paragraph_rasters,
                    page_size_pt,
                )
            });
        }
        if let Some(doc) = ocr_doc.as_mut() {
            doc.ocr_page_failures = std::mem::take(&mut self.page_failures);
        }
        // #1575: only merged when a document already exists (or the warnings step above just
        // built one from `text`) -- forcing an empty document into existence here for the sole
        // purpose of carrying metadata would replace `select_pdf_document`'s `flat_pdf_document`
        // fallback with an empty one, silently deleting the page text it currently preserves.
        if let (Some(doc), Some(additional)) = (ocr_doc.as_mut(), self.backend_additional_metadata.take()) {
            doc.metadata.additional.extend(additional);
        }
        if let Some(doc) = ocr_doc.as_mut() {
            let accepted_modes =
                std::mem::take(&mut self.page_segmentation_modes)
                    .into_iter()
                    .filter(|(page_number, _)| {
                        let local_index = (*page_number as usize).saturating_sub(self.page_index_offset + 1);
                        !self.rejected_pages.get(local_index).copied().unwrap_or(true)
                            && self
                                .page_texts
                                .get(local_index)
                                .is_some_and(|text| !text.trim().is_empty())
                    });
            attach_page_segmentation_modes(doc, accepted_modes);
        }
        ocr_doc
    }
}
