// Each phase binds the whole context by value and writes only the fields its own feature leg
// touches; which of those bindings need `mut`, and which imports and bindings are read at all,
// therefore differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;

impl<'ctx> PageOcrContext<'ctx> {
    /// Assemble the document the page batches read, dropping what the quality gates rejected.
    pub(super) async fn finish(
        self,
        band_redrawn_rows: ahash::AHashMap<u32, ahash::AHashSet<String>>,
    ) -> OcrRunResult<PageOcrOutput> {
        let PreparedOcrDocument {
            config,
            resolved_ocr_config,
            rejected_pages,
            public_ocr_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            owned_scan_rows,
            mut raw_page_paragraphs,
            page_index_offset,
            mut page_texts,
            standalone_image,
            #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
            collected_table_grids,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_ordered_primary,
            lazy_pdf_render_state,
            mut result,
            mut unpruned_text,
            content,
            detached_page,
            backend,
            mut page_failure_warnings,
            page_ocr_hints,
            images,
            has_layout_detections,
            raster_dpis,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            tall_source_used,
            pages_with_recovered_xobject_payload,
            accumulated_formulas,
            accumulated_llm_usage,
            collected_tables,
            ocr_output_thresholds,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_ink_owned,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            complete_native_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_placed_words,
            mut render_warnings,
            capture_rasters,
            all_ocr_elements,
            recognition_noise_verdicts,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_recovered_pages,
            image_fallback_warnings,
            recognition_noise_warnings,
            margin_filter_warnings,
            backend_page_warnings,
            skip_document_global_heuristic,
            sideways_pages,
            #[cfg(feature = "pdf")]
            sideways_table_page_boxes,
            external_image_page_geometry,
            paragraph_rasters,
            page_failures,
            backend_additional_metadata,
            page_segmentation_modes,
            mean_text_conf,
            ocr_doc,
            ocr_confidence_by_page,
            captured_rasters,
            preprocessing_by_page,
            band_redrawn_rows,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            caption,
            no_admitted_images,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            hidden_layer_alignment,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            matched_layer_occurrences,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_primary_text,
            retained_hocr_read,
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            region_replay_raster,
            #[cfg(ocr_native)]
            can_retry_orientation,
            marker_format,
            ocr_config_owned: _ocr_config_owned,
            fallback_pdf_state: _fallback_pdf_state,
            page_reopen: _page_reopen,
            #[cfg(ocr_native)]
                orientation_retry: _orientation_retry,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                number_recovery: _number_recovery,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                paint_work: _paint_work,
            #[cfg(feature = "layout-detection")]
                tatr_model: _tatr_model,
        } = self.prepare_ocr_document(band_redrawn_rows)?;
        let base_ocr_config = resolved_ocr_config.as_ref();
        let join_pages = |texts: &[String]| super::document::join_run_pages(texts, marker_format, page_index_offset);
        let (ocr_doc, discarded_visible_native_page) = finalize_document_evidence(FinalizeDocumentEvidence {
            ocr_doc,
            recognition_noise_verdicts: &recognition_noise_verdicts,
            rejected_pages: &rejected_pages,
            public_ocr_pages: &public_ocr_pages,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            page_failures: &page_failures,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            owned_scan_rows: &owned_scan_rows,
            raw_page_paragraphs: &mut raw_page_paragraphs,
            page_index_offset,
            page_texts: &mut page_texts,
            standalone_image,
            #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
            collected_table_grids: &collected_table_grids,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_ordered_primary,
            lazy_pdf_render_state: &lazy_pdf_render_state,
            result: &mut result,
            unpruned_text: &mut unpruned_text,
            config,
            content,
            detached_page,
            backend: &backend,
            base_ocr_config,
            page_failure_warnings: &mut page_failure_warnings,
            page_ocr_hints: &page_ocr_hints,
            images,
            has_layout_detections,
            raster_dpis: &raster_dpis,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            tall_source_used,
            pages_with_recovered_xobject_payload: &pages_with_recovered_xobject_payload,
            accumulated_formulas: &accumulated_formulas,
            accumulated_llm_usage: &accumulated_llm_usage,
            collected_tables: &collected_tables,
            ocr_output_thresholds: &ocr_output_thresholds,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_ink_owned,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            complete_native_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_placed_words: &native_placed_words,
            render_warnings: &mut render_warnings,
            capture_rasters,
            all_ocr_elements: &all_ocr_elements,
        })
        .await?;

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if let Some(document) = ocr_doc.as_ref()
            && super::number_recovery::synchronize_plain_pages(
                document,
                &number_recovered_pages,
                &mut page_texts,
                &config.output_format,
            )
        {
            result = join_pages(&page_texts);
        }

        let ocr_doc = publish_ocr_document(PublishOcrDocument {
            image_fallback_warnings,
            recognition_noise_warnings,
            page_failure_warnings,
            margin_filter_warnings,
            backend_page_warnings,
            ocr_doc,
            result: &result,
            skip_document_global_heuristic,
            sideways_pages: &sideways_pages,
            public_ocr_pages: &public_ocr_pages,
            #[cfg(feature = "pdf")]
            sideways_table_page_boxes: &sideways_table_page_boxes,
            lazy_pdf_render_state: &lazy_pdf_render_state,
            external_image_page_geometry: &external_image_page_geometry,
            detached_page,
            page_index_offset,
            paragraph_rasters: &paragraph_rasters,
            page_failures,
            backend_additional_metadata,
            page_segmentation_modes,
            rejected_pages: &rejected_pages,
            page_texts: &page_texts,
        });

        config.runtime.record_render_warnings(render_warnings);

        Ok((
            result,
            mean_text_conf,
            collected_tables,
            all_ocr_elements,
            ocr_doc,
            accumulated_llm_usage,
            page_texts,
            if capture_rasters { Some(captured_rasters) } else { None },
            accumulated_formulas,
            raw_page_paragraphs,
            preprocessing_by_page,
            ocr_confidence_by_page,
            recognition_noise_verdicts,
            OcrReadEvidence {
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                caption,
                no_admitted_images,
                unpruned_text,
                discarded_visible_native_page,
                #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                complete_native_words,
                #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                native_ink_owned,
                #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                native_placed_words,
                band_redrawn_rows,
                #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                hidden_layer_alignment,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                matched_layer_occurrences: matched_layer_occurrences
                    .filter(|_| !tall_source_used && pages_with_recovered_xobject_payload == [false]),
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                number_primary_text,
                retained_hocr_read,
                #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                region_replay_raster,
                original_tesseract_raster: {
                    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
                    {
                        detached_page.is_some()
                            && images.is_some_and(|images| images.len() == 1)
                            && can_retry_orientation
                            && !tall_source_used
                            && pages_with_recovered_xobject_payload == [false]
                    }
                    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
                    {
                        false
                    }
                },
            },
        ))
    }

    fn prepare_ocr_document(
        mut self,
        band_redrawn_rows: ahash::AHashMap<u32, ahash::AHashSet<String>>,
    ) -> OcrRunResult<PreparedOcrDocument<'ctx>> {
        let FinalizedPageReads {
            mean_text_conf,
            unpruned_page_texts,
        } = self.finalize_context_page_reads()?;
        let marker_format = super::super::super::super::ocr_page_marker_format(self.config);
        let join_pages =
            |texts: &[String]| super::document::join_run_pages(texts, marker_format, self.page_index_offset);
        let mut result = join_pages(&self.page_texts);
        let mut unpruned_text = (!unpruned_page_texts.is_empty()).then(|| {
            let mut texts = self.page_texts.clone();
            for (page_idx, original) in &unpruned_page_texts {
                texts[*page_idx] = original.clone();
            }
            join_pages(&texts)
        });
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if let Some(primary) = &self.number_primary_text {
            unpruned_text = Some(join_pages(std::slice::from_ref(primary)));
        }
        let standalone_image = self.prepare_context_structured_pages();
        let Self {
            content,
            images,
            config,
            page_rotation_override,
            skip_document_global_heuristic,
            page_ocr_hints,
            page_index_offset,
            detached_page,
            has_layout_detections,
            resolved_ocr_config,
            ocr_config_owned,
            ocr_output_thresholds,
            backend,
            #[cfg(ocr_native)]
            can_retry_orientation,
            no_admitted_images,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_ordered_primary,
            capture_rasters,
            lazy_pdf_render_state,
            external_image_page_geometry,
            fallback_pdf_state,
            page_reopen,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut leading_khmer_rows,
            page_texts,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_work,
            rejected_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            owned_scan_rows,
            all_page_paragraphs,
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            mut column_lanes_by_page,
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            ordered_layout_pages,
            page_ocr_scales,
            detached_page_scales,
            paragraph_rasters,
            #[cfg(feature = "pdf")]
            sideways_table_page_boxes,
            page_turns,
            public_ocr_pages,
            ocr_page_heights,
            pages_text_claimed_by_tables,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            caption,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            detached_table_pair,
            #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
            collected_table_grids,
            #[cfg(ocr_native)]
            orientation_retry,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            matched_layer_occurrences,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            complete_native_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_ink_owned,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_placed_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            hidden_layer_alignment,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            tall_source_used,
            retained_hocr_read,
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            region_replay_raster,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_recovered_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_recovery,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_primary_text,
            page_segmentation_modes,
            backend_additional_metadata,
            collected_tables,
            all_ocr_elements,
            accumulated_llm_usage,
            accumulated_formulas,
            ocr_confidence_by_page,
            captured_rasters,
            preprocessing_by_page,
            image_fallback_warnings,
            page_failure_warnings,
            page_failures,
            pages_with_recovered_xobject_payload,
            margin_filter_warnings,
            render_warnings,
            raster_dpis,
            backend_page_warnings,
            recognition_noise_warnings,
            recognition_noise_verdicts,
            #[cfg(feature = "layout-detection")]
            tatr_model,
            ..
        } = self;
        let external_image_page_rotations: Option<&[u32]> = external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.rotations.as_slice());

        let (ocr_doc, mut raw_page_paragraphs, sideways_pages) = assemble_page_structure(AssemblePageStructure {
            page_turns: &page_turns,
            paragraph_rasters: &paragraph_rasters,
            all_page_paragraphs,
            standalone_image,
            collected_tables: &collected_tables,
            pages_text_claimed_by_tables: &pages_text_claimed_by_tables,
            page_ocr_scales,
            detached_page_scales,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            leading_khmer_rows: &mut leading_khmer_rows,
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            column_lanes_by_page: &mut column_lanes_by_page,
            #[cfg(all(
                feature = "ocr",
                feature = "layout-detection",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            ordered_layout_pages: &ordered_layout_pages,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            detached_table_pair,
            public_ocr_pages: &public_ocr_pages,
            pages_with_recovered_xobject_payload: &pages_with_recovered_xobject_payload,
            skip_document_global_heuristic,
            config,
            ocr_page_heights: &ocr_page_heights,
            page_rotation_override,
            lazy_pdf_render_state: &lazy_pdf_render_state,
            external_image_page_rotations,
        });

        Ok(PreparedOcrDocument {
            config,
            resolved_ocr_config,
            rejected_pages,
            public_ocr_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            owned_scan_rows,
            raw_page_paragraphs,
            page_index_offset,
            page_texts,
            standalone_image,
            #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
            collected_table_grids,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_ordered_primary,
            lazy_pdf_render_state,
            result,
            unpruned_text,
            content,
            detached_page,
            backend,
            page_failure_warnings,
            page_ocr_hints,
            images,
            has_layout_detections,
            raster_dpis,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            tall_source_used,
            pages_with_recovered_xobject_payload,
            accumulated_formulas,
            accumulated_llm_usage,
            collected_tables,
            ocr_output_thresholds,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_ink_owned,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            complete_native_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            native_placed_words,
            render_warnings,
            capture_rasters,
            all_ocr_elements,
            recognition_noise_verdicts,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_recovered_pages,
            image_fallback_warnings,
            recognition_noise_warnings,
            margin_filter_warnings,
            backend_page_warnings,
            skip_document_global_heuristic,
            sideways_pages,
            #[cfg(feature = "pdf")]
            sideways_table_page_boxes,
            external_image_page_geometry,
            paragraph_rasters,
            page_failures,
            backend_additional_metadata,
            page_segmentation_modes,
            mean_text_conf,
            ocr_doc,
            ocr_confidence_by_page,
            captured_rasters,
            preprocessing_by_page,
            band_redrawn_rows,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            caption,
            no_admitted_images,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            hidden_layer_alignment,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            matched_layer_occurrences,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_primary_text,
            retained_hocr_read,
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            region_replay_raster,
            #[cfg(ocr_native)]
            can_retry_orientation,
            marker_format,
            ocr_config_owned,
            fallback_pdf_state,
            page_reopen,
            #[cfg(ocr_native)]
            orientation_retry,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_recovery,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_work,
            #[cfg(feature = "layout-detection")]
            tatr_model,
        })
    }
    fn finalize_context_page_reads(&mut self) -> OcrRunResult<FinalizedPageReads> {
        finalize_page_reads(FinalizePageReads {
            pending_page_failure_warnings: std::mem::take(&mut self.pending_page_failure_warnings),
            rejected_pages: &self.rejected_pages,
            page_index_offset: self.page_index_offset,
            page_failures: &mut self.page_failures,
            page_failure_warnings: &mut self.page_failure_warnings,
            config: self.config,
            page_backend_errors: &mut self.page_backend_errors,
            total_pages: self.total_pages,
            page_texts: &mut self.page_texts,
            pages_with_recovered_xobject_payload: &self.pages_with_recovered_xobject_payload,
            pages_with_empty_xobject_retry: &self.pages_with_empty_xobject_retry,
            backend_confidence_scale: self.backend_confidence_scale,
            conf_count: self.conf_count,
            conf_sum: self.conf_sum,
            recognition_noise_verdicts: &self.recognition_noise_verdicts,
            collected_tables: &self.collected_tables,
            ocr_output_thresholds: &self.ocr_output_thresholds,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_retention: &self.paint_retention,
            all_page_paragraphs: &mut self.all_page_paragraphs,
            public_ocr_pages: &mut self.public_ocr_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            background_noise: &self.background_noise,
            recognition_noise_warnings: &mut self.recognition_noise_warnings,
        })
    }

    fn prepare_context_structured_pages(&mut self) -> bool {
        prepare_structured_pages(PrepareStructuredPages {
            rejected_pages: &self.rejected_pages,
            all_page_paragraphs: &mut self.all_page_paragraphs,
            all_ocr_elements: &mut self.all_ocr_elements,
            page_index_offset: self.page_index_offset,
            collected_tables: &mut self.collected_tables,
            accumulated_formulas: &mut self.accumulated_formulas,
            recognition_noise_verdicts: &self.recognition_noise_verdicts,
            page_texts: &self.page_texts,
            raster_dpis: &self.raster_dpis,
            backend_page_warnings: &mut self.backend_page_warnings,
            retry_texts_outside_tables: std::mem::take(&mut self.retry_texts_outside_tables),
            pages_text_claimed_by_tables: &mut self.pages_text_claimed_by_tables,
            content: self.content,
            xobject_document: self.xobject_document,
            public_ocr_pages: &self.public_ocr_pages,
        })
    }
}

struct PreparedOcrDocument<'ctx> {
    config: &'ctx ExtractionConfig,
    resolved_ocr_config: std::borrow::Cow<'ctx, crate::core::config::ocr::OcrConfig>,
    rejected_pages: Vec<bool>,
    public_ocr_pages: ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    owned_scan_rows: Option<String>,
    raw_page_paragraphs: Vec<RunPageParagraphs>,
    page_index_offset: usize,
    page_texts: Vec<String>,
    standalone_image: bool,
    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    collected_table_grids: Vec<crate::types::internal::table_grid::TableGridSidecar>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    tall_ordered_primary: Option<tall_source::augmentation::PrimaryProof>,
    lazy_pdf_render_state: Option<rendering::FullPdfRenderState>,
    result: String,
    unpruned_text: Option<String>,
    content: Option<&'ctx bytes::Bytes>,
    detached_page: Option<DetachedOcrPage<'ctx>>,
    backend: std::sync::Arc<dyn crate::plugins::OcrBackend>,
    page_failure_warnings: Vec<crate::types::ProcessingWarning>,
    page_ocr_hints: Option<PageOcrHints>,
    images: Option<&'ctx [image::DynamicImage]>,
    has_layout_detections: bool,
    raster_dpis: rendering::PageRasterDpis,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    tall_source_used: bool,
    pages_with_recovered_xobject_payload: Vec<bool>,
    accumulated_formulas: Vec<crate::types::Formula>,
    accumulated_llm_usage: Vec<crate::types::LlmUsage>,
    collected_tables: Vec<crate::types::Table>,
    ocr_output_thresholds: crate::core::config::OcrQualityThresholds,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    native_ink_owned: bool,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    complete_native_words: bool,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    native_placed_words: std::collections::HashSet<String>,
    render_warnings: Vec<crate::types::ProcessingWarning>,
    capture_rasters: bool,
    all_ocr_elements: Vec<crate::types::OcrElement>,
    recognition_noise_verdicts: Vec<OcrPageNoiseVerdict>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    number_recovered_pages: Vec<bool>,
    image_fallback_warnings: Vec<crate::types::ProcessingWarning>,
    recognition_noise_warnings: Vec<crate::types::ProcessingWarning>,
    margin_filter_warnings: Vec<crate::types::ProcessingWarning>,
    backend_page_warnings: Vec<crate::types::ProcessingWarning>,
    skip_document_global_heuristic: bool,
    sideways_pages: Vec<Option<half_turn::QuarterTurn>>,
    #[cfg(feature = "pdf")]
    sideways_table_page_boxes: Vec<Option<rendering::PageBoxPt>>,
    external_image_page_geometry: Option<rendering::PreRenderedPageGeometry>,
    paragraph_rasters: Vec<Option<(u32, u32)>>,
    page_failures: Vec<crate::types::OcrPageFailure>,
    backend_additional_metadata: Option<ahash::AHashMap<std::borrow::Cow<'static, str>, serde_json::Value>>,
    page_segmentation_modes: std::collections::BTreeMap<u32, i32>,
    mean_text_conf: Option<f64>,
    ocr_doc: Option<crate::types::internal::InternalDocument>,
    ocr_confidence_by_page: ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    captured_rasters: Vec<crate::types::ExtractedImage>,
    preprocessing_by_page: ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    band_redrawn_rows: ahash::AHashMap<u32, ahash::AHashSet<String>>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    caption: Option<caption_conversion::CaptionRewrite>,
    no_admitted_images: bool,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    hidden_layer_alignment: Option<f64>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    matched_layer_occurrences: Option<document::MatchedLayerOccurrences>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    number_primary_text: Option<String>,
    retained_hocr_read: Option<crate::types::formats::RetainedHocrRead>,
    #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    region_replay_raster: Option<(u32, u32, usize)>,
    #[cfg(ocr_native)]
    can_retry_orientation: bool,
    marker_format: Option<&'ctx str>,
    ocr_config_owned: crate::core::config::ocr::OcrConfig,
    fallback_pdf_state: Option<Option<xberg_native_pdf::PdfDocument>>,
    page_reopen: crate::pdf::native::PdfReopen,
    #[cfg(ocr_native)]
    orientation_retry: Option<std::sync::Arc<orientation_retry::OrientationRetry>>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    number_recovery: std::sync::Arc<number_recovery::Run>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    paint_work: hidden_layer::PreviewWorkBudget,
    #[cfg(feature = "layout-detection")]
    tatr_model: Option<crate::layout::TatrLease>,
}

struct FinalizedPageReads {
    mean_text_conf: Option<f64>,
    unpruned_page_texts: Vec<(usize, String)>,
}

struct FinalizePageReads<'a, 'ctx> {
    pending_page_failure_warnings: Vec<(usize, bool, crate::types::ProcessingWarning)>,
    rejected_pages: &'a Vec<bool>,
    page_index_offset: usize,
    page_failures: &'a mut Vec<crate::types::OcrPageFailure>,
    page_failure_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    config: &'ctx ExtractionConfig,
    page_backend_errors: &'a mut Vec<crate::XbergError>,
    total_pages: usize,
    page_texts: &'a mut Vec<String>,
    pages_with_recovered_xobject_payload: &'a Vec<bool>,
    pages_with_empty_xobject_retry: &'a Vec<u32>,
    backend_confidence_scale: Option<f64>,
    conf_count: usize,
    conf_sum: f64,
    recognition_noise_verdicts: &'a Vec<OcrPageNoiseVerdict>,
    collected_tables: &'a Vec<crate::types::Table>,
    ocr_output_thresholds: &'a crate::core::config::OcrQualityThresholds,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    paint_retention: &'a ahash::AHashMap<usize, symbol_noise_lines::paint::Retention>,
    all_page_paragraphs: &'a mut Vec<Option<Vec<crate::pdf::structure::types::PdfParagraph>>>,
    public_ocr_pages: &'a mut ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    background_noise: &'a ahash::AHashMap<usize, symbol_noise_background::Evidence>,
    recognition_noise_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
}

struct PrepareStructuredPages<'a, 'ctx> {
    rejected_pages: &'a Vec<bool>,
    all_page_paragraphs: &'a mut Vec<Option<Vec<crate::pdf::structure::types::PdfParagraph>>>,
    all_ocr_elements: &'a mut Vec<crate::types::OcrElement>,
    page_index_offset: usize,
    collected_tables: &'a mut Vec<crate::types::Table>,
    accumulated_formulas: &'a mut Vec<crate::types::Formula>,
    recognition_noise_verdicts: &'a Vec<OcrPageNoiseVerdict>,
    page_texts: &'a Vec<String>,
    raster_dpis: &'a rendering::PageRasterDpis,
    backend_page_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    retry_texts_outside_tables: Vec<Option<String>>,
    pages_text_claimed_by_tables: &'a mut Vec<bool>,
    content: Option<&'ctx bytes::Bytes>,
    xobject_document: Option<&'ctx xberg_native_pdf::PdfDocument>,
    public_ocr_pages: &'a ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
}

struct AssemblePageStructure<'a, 'ctx> {
    page_turns: &'a Vec<u16>,
    paragraph_rasters: &'a Vec<Option<(u32, u32)>>,
    all_page_paragraphs: Vec<Option<Vec<crate::pdf::structure::types::PdfParagraph>>>,
    standalone_image: bool,
    collected_tables: &'a Vec<crate::types::Table>,
    pages_text_claimed_by_tables: &'a Vec<bool>,
    page_ocr_scales: Vec<Option<(f32, f32)>>,
    detached_page_scales: Vec<Option<(f32, f32)>>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    leading_khmer_rows: &'a mut ahash::AHashMap<usize, layer_token_recovery::LeadingKhmerRows>,
    #[cfg(all(
        feature = "ocr",
        feature = "layout-detection",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    column_lanes_by_page: &'a mut Vec<Option<column_retry::ColumnLanes>>,
    #[cfg(all(
        feature = "ocr",
        feature = "layout-detection",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    ordered_layout_pages: &'a Vec<bool>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    detached_table_pair: bool,
    public_ocr_pages: &'a ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    pages_with_recovered_xobject_payload: &'a Vec<bool>,
    skip_document_global_heuristic: bool,
    config: &'ctx ExtractionConfig,
    ocr_page_heights: &'a Vec<f32>,
    page_rotation_override: u32,
    lazy_pdf_render_state: &'a Option<rendering::FullPdfRenderState>,
    external_image_page_rotations: Option<&'ctx [u32]>,
}

struct FinalizeDocumentEvidence<'a, 'ctx> {
    recognition_noise_verdicts: &'a Vec<OcrPageNoiseVerdict>,
    ocr_doc: Option<crate::types::internal::InternalDocument>,
    rejected_pages: &'a Vec<bool>,
    public_ocr_pages: &'a ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    page_failures: &'a [crate::types::OcrPageFailure],
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    owned_scan_rows: &'a Option<String>,
    raw_page_paragraphs: &'a mut Vec<RunPageParagraphs>,
    page_index_offset: usize,
    page_texts: &'a mut Vec<String>,
    standalone_image: bool,
    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    collected_table_grids: &'a Vec<crate::types::internal::table_grid::TableGridSidecar>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    tall_ordered_primary: Option<tall_source::augmentation::PrimaryProof>,
    lazy_pdf_render_state: &'a Option<rendering::FullPdfRenderState>,
    result: &'a mut String,
    unpruned_text: &'a mut Option<String>,
    config: &'ctx ExtractionConfig,
    content: Option<&'ctx bytes::Bytes>,
    detached_page: Option<DetachedOcrPage<'ctx>>,
    backend: &'a std::sync::Arc<dyn crate::plugins::OcrBackend>,
    base_ocr_config: &'ctx crate::core::config::OcrConfig,
    page_failure_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    page_ocr_hints: &'a Option<PageOcrHints>,
    images: Option<&'ctx [image::DynamicImage]>,
    has_layout_detections: bool,
    raster_dpis: &'a rendering::PageRasterDpis,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    tall_source_used: bool,
    pages_with_recovered_xobject_payload: &'a Vec<bool>,
    accumulated_formulas: &'a Vec<crate::types::Formula>,
    accumulated_llm_usage: &'a Vec<crate::types::LlmUsage>,
    collected_tables: &'a Vec<crate::types::Table>,
    ocr_output_thresholds: &'a crate::core::config::OcrQualityThresholds,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    native_ink_owned: bool,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    complete_native_words: bool,
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    native_placed_words: &'a std::collections::HashSet<String>,
    render_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    capture_rasters: bool,
    all_ocr_elements: &'a Vec<crate::types::OcrElement>,
}

struct PublishOcrDocument<'a, 'ctx> {
    image_fallback_warnings: Vec<crate::types::ProcessingWarning>,
    recognition_noise_warnings: Vec<crate::types::ProcessingWarning>,
    page_failure_warnings: Vec<crate::types::ProcessingWarning>,
    margin_filter_warnings: Vec<crate::types::ProcessingWarning>,
    backend_page_warnings: Vec<crate::types::ProcessingWarning>,
    ocr_doc: Option<crate::types::internal::InternalDocument>,
    result: &'a String,
    skip_document_global_heuristic: bool,
    sideways_pages: &'a Vec<Option<half_turn::QuarterTurn>>,
    public_ocr_pages: &'a ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    #[cfg(feature = "pdf")]
    sideways_table_page_boxes: &'a Vec<Option<rendering::PageBoxPt>>,
    lazy_pdf_render_state: &'a Option<rendering::FullPdfRenderState>,
    external_image_page_geometry: &'a Option<rendering::PreRenderedPageGeometry>,
    detached_page: Option<DetachedOcrPage<'ctx>>,
    page_index_offset: usize,
    paragraph_rasters: &'a Vec<Option<(u32, u32)>>,
    page_failures: Vec<crate::types::OcrPageFailure>,
    backend_additional_metadata: Option<ahash::AHashMap<std::borrow::Cow<'static, str>, serde_json::Value>>,
    page_segmentation_modes: std::collections::BTreeMap<u32, i32>,
    rejected_pages: &'a Vec<bool>,
    page_texts: &'a Vec<String>,
}

fn finalize_page_reads(input: FinalizePageReads<'_, '_>) -> OcrRunResult<FinalizedPageReads> {
    let FinalizePageReads {
        pending_page_failure_warnings,
        rejected_pages,
        page_index_offset,
        page_failures,
        page_failure_warnings,
        config,
        page_backend_errors,
        total_pages,
        page_texts,
        pages_with_recovered_xobject_payload,
        pages_with_empty_xobject_retry,
        backend_confidence_scale,
        conf_count,
        conf_sum,
        recognition_noise_verdicts,
        collected_tables,
        ocr_output_thresholds,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        paint_retention,
        all_page_paragraphs,
        public_ocr_pages,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        background_noise,
        recognition_noise_warnings,
    } = input;
    for (page_idx, recovered, warning) in pending_page_failure_warnings {
        if recovered && rejected_pages[page_idx] {
            let page = (page_index_offset + page_idx + 1) as u32;
            for failure in page_failures.iter_mut().filter(|failure| failure.page == page) {
                failure.recovered = false;
                page_failure_warnings.push(discarded_xobject_retry_warning(failure, false));
            }
        } else {
            page_failure_warnings.push(warning);
        }
    }

    if config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(|token| token.is_cancelled())
    {
        return Err(crate::XbergError::Cancelled.into());
    }

    // Degrading a per-page failure to a warning must not turn a wholesale OCR failure into a
    // silently empty document: when every page failed *and* nothing was recovered from any
    // page's embedded images, there is no partial result to preserve, so report it (#1444).
    if !page_backend_errors.is_empty()
        && page_backend_errors.len() == total_pages
        && page_texts.iter().all(|text| text.trim().is_empty())
        && pages_with_recovered_xobject_payload.iter().all(|recovered| !recovered)
    {
        let first_error = std::mem::take(page_backend_errors)
            .into_iter()
            .next()
            .expect("at least one page failed");
        let first_failure = describe_page_failure(&first_error);
        let headline = format!("OCR failed on all {total_pages} page(s)");
        let (message, cli_message) = if pages_with_empty_xobject_retry.is_empty() {
            let summary = format!("{headline} and no text could be recovered from the pages' embedded images");
            (format!("{summary}; first failure: {first_failure}"), summary)
        } else {
            let retry = format!(
                "The embedded-image retry ran on {} of these page(s) and also returned no text.",
                pages_with_empty_xobject_retry.len()
            );
            (
                format!("{headline}; first failure: {first_failure}. {retry}"),
                format!("{headline}. {retry}"),
            )
        };
        let error = crate::XbergError::all_page_ocr_failure(message, cli_message, first_error);
        return Err(FailedOcrRun {
            error,
            page_failures: std::mem::take(page_failures),
            vlm_escalation_refusal: None,
            unrecovered_glyphs_on_page_one: 0,
        });
    }

    let mean_text_conf = match (conf_count > 0, backend_confidence_scale) {
        (true, Some(scale_max)) => Some((conf_sum / conf_count as f64) / scale_max),
        _ => None,
    };

    // Pages the verdict flagged but kept lose their symbol-noise lines only now, so the
    // verdict, backend choice and table acceptance above judged the unpruned text (#2312).
    // The pruned text is what this function returns; pipeline stage scoring reads
    // `OcrReadEvidence::unpruned_text` instead, so pruning never changes stage selection.
    let mut unpruned_page_texts: Vec<(usize, String)> = Vec::new();
    for verdict in recognition_noise_verdicts.iter().filter(|verdict| !verdict.discarded) {
        let Some(page_idx) = verdict.page_index.checked_sub(page_index_offset) else {
            continue;
        };
        let page_number = (verdict.page_index + 1) as u32;
        if page_idx >= page_texts.len()
            || rejected_pages[page_idx]
            || collected_tables.iter().any(|table| table.page_number == page_number)
        {
            continue;
        }
        if ocr_output_thresholds.prune_symbol_noise_lines
            && super::symbol_noise_lines::page_is_dominated_by_noise_lines(page_texts[page_idx].lines())
        {
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            let retained = paint_retention.get(&page_idx).and_then(|evidence| {
                evidence.reconcile(&page_texts[page_idx]).filter(|word| {
                    all_page_paragraphs[page_idx].as_ref().is_none_or(|paragraphs| {
                        super::symbol_noise_lines::paint::paragraphs_own_line(paragraphs, word)
                    })
                })
            });
            #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
            let retained = None;
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if !config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
                && public_ocr_pages
                    .get(&page_number)
                    .is_none_or(|doc| doc.tables.is_empty() && super::symbol_noise_lines::elements_are_prunable(doc))
                && let Some(word) = background_noise
                    .get(&page_idx)
                    .and_then(|evidence| evidence.reconcile(&page_texts[page_idx]))
            {
                let original = page_texts[page_idx].clone();
                let (removed, background_removed) = super::symbol_noise_lines::texture::prune(
                    &mut page_texts[page_idx],
                    None,
                    all_page_paragraphs[page_idx].as_mut(),
                    public_ocr_pages.get_mut(&page_number),
                    &[word],
                    retained,
                );
                unpruned_page_texts.push((page_idx, original));
                recognition_noise_warnings.push(super::symbol_noise_lines::pruned_lines_warning(
                    verdict.page_index + 1,
                    removed,
                ));
                if background_removed != 0 {
                    recognition_noise_warnings
                        .push(super::symbol_noise_background::warning(page_number, background_removed));
                }
                continue;
            }
            let (pruned, removed) =
                super::symbol_noise_lines::prune_text_with_retention(&page_texts[page_idx], retained);
            unpruned_page_texts.push((page_idx, std::mem::replace(&mut page_texts[page_idx], pruned)));
            if let Some(paragraphs) = all_page_paragraphs[page_idx].as_mut() {
                super::symbol_noise_lines::prune_paragraphs_with_retention(paragraphs, retained);
            }
            recognition_noise_warnings.push(super::symbol_noise_lines::pruned_lines_warning(
                verdict.page_index + 1,
                removed,
            ));
        }
    }

    Ok(FinalizedPageReads {
        mean_text_conf,
        unpruned_page_texts,
    })
}

fn prepare_structured_pages(input: PrepareStructuredPages<'_, '_>) -> bool {
    let PrepareStructuredPages {
        rejected_pages,
        all_page_paragraphs,
        all_ocr_elements,
        page_index_offset,
        collected_tables,
        accumulated_formulas,
        recognition_noise_verdicts,
        page_texts,
        raster_dpis,
        backend_page_warnings,
        retry_texts_outside_tables,
        pages_text_claimed_by_tables,
        content,
        xobject_document,
        public_ocr_pages,
    } = input;
    // A page the quality gate rejected must not keep its structured paragraphs either.
    //
    // The paragraphs and the page text are two renderings of the same OCR output, built by
    // different assemblies: `all_page_paragraphs` above, `page_texts` from
    // `accept_or_reject_ocr_page`. Only the text was ever judged, and the rendered document
    // is built exclusively from the paragraphs -- so a scanned survey plat lost its text,
    // logged its warning, and rendered its garbage anyway. The mixed route already couples
    // the two (`ocr_results.retain` feeding `merge_structured_ocr_pages_into_internal_document`);
    // this is that same coupling for the force-ocr route, which never had it.
    //
    // Clearing before `fill_unstructured_ocr_pages` is deliberate and safe: that function
    // only rebuilds paragraphs from `page_texts[page_index]`, which is empty for exactly
    // these pages, so it cannot resurrect them.
    for (page_idx, page_rejected) in rejected_pages.iter().enumerate() {
        if *page_rejected {
            all_page_paragraphs[page_idx] = None;
        }
    }
    discard_ocr_elements_from_rejected_pages(all_ocr_elements, rejected_pages, page_index_offset);
    discard_rejected_ocr_page_payloads(
        collected_tables,
        accumulated_formulas,
        rejected_pages,
        page_index_offset,
    );

    {
        let retained_payload_pages: ahash::AHashSet<u32> = collected_tables
            .iter()
            .map(|table| table.page_number)
            .chain(accumulated_formulas.iter().filter_map(|formula| formula.page))
            .collect();
        let retained_noise_pages: ahash::AHashSet<_> = recognition_noise_verdicts
            .iter()
            .filter(|verdict| !verdict.discarded)
            .map(|verdict| verdict.page_index)
            .collect();
        for (page_idx, text) in page_texts.iter().enumerate() {
            let document_page_index = page_index_offset + page_idx;
            if (text.trim().is_empty() || retained_noise_pages.contains(&document_page_index))
                && !retained_payload_pages.contains(&((document_page_index + 1) as u32))
                && let Some(dpi) = raster_dpis.get(&page_idx)
                && let Some(warning) = dpi.empty_text_warning(document_page_index)
            {
                crate::core::diagnostics::push_warning_deduped(backend_page_warnings, warning);
            }
        }
    }

    // A page that adopted the retry text is refilled from the retry lines no recovered table
    // carries, and is claimed by its tables when they carry every line (#2014).
    let mut refill_texts = std::borrow::Cow::Borrowed(page_texts.as_slice());
    for (page_idx, text_outside_tables) in retry_texts_outside_tables.into_iter().enumerate() {
        if let Some(text_outside_tables) = text_outside_tables
            && !rejected_pages[page_idx]
        {
            pages_text_claimed_by_tables[page_idx] = text_outside_tables.trim().is_empty();
            refill_texts.to_mut()[page_idx] = text_outside_tables;
        }
    }
    // ~keep Detached PDF pages retain their PDF document; only standalone images reach
    // this fallback without either PDF source. Remove legacy table transcripts before
    // paragraph synthesis, preserving the raw OCR text and authoritative public nodes.
    if content.is_none() && xobject_document.is_none() {
        for (page_idx, paragraphs) in all_page_paragraphs.iter().enumerate() {
            let page = (page_index_offset + page_idx + 1) as u32;
            if paragraphs.as_ref().is_some_and(|paragraphs| !paragraphs.is_empty())
                || public_ocr_pages.contains_key(&page)
                || rejected_pages[page_idx]
            {
                continue;
            }
            let text = &refill_texts[page_idx];
            let prose = super::strip_embedded_gfm_tables(
                text,
                collected_tables.iter().filter(|table| table.page_number == page),
            );
            if prose != *text {
                pages_text_claimed_by_tables[page_idx] = prose.trim().is_empty();
                refill_texts.to_mut()[page_idx] = prose;
            }
        }
    }
    // ~keep A standalone image has no later native-PDF table handoff. Complete cell-only
    // sidecars before assembly so every accepted table receives its canonical IR node.
    // This follows page rejection and transcript stripping, and precedes normalization
    // and authoritative public-node replacement (#2226).
    let standalone_image = content.is_none() && xobject_document.is_none();
    fill_unstructured_ocr_pages(all_page_paragraphs, &refill_texts, pages_text_claimed_by_tables);

    standalone_image
}

fn assemble_page_structure(
    input: AssemblePageStructure<'_, '_>,
) -> (
    Option<crate::types::internal::InternalDocument>,
    Vec<RunPageParagraphs>,
    Vec<Option<half_turn::QuarterTurn>>,
) {
    let AssemblePageStructure {
        page_turns,
        paragraph_rasters,
        all_page_paragraphs,
        standalone_image,
        collected_tables,
        pages_text_claimed_by_tables,
        page_ocr_scales,
        detached_page_scales,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        leading_khmer_rows,
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        column_lanes_by_page,
        #[cfg(all(
            feature = "ocr",
            feature = "layout-detection",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        ordered_layout_pages,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        detached_table_pair,
        public_ocr_pages,
        pages_with_recovered_xobject_payload,
        skip_document_global_heuristic,
        config,
        ocr_page_heights,
        page_rotation_override,
        lazy_pdf_render_state,
        external_image_page_rotations,
    } = input;
    let sideways_pages: Vec<Option<half_turn::QuarterTurn>> = page_turns
        .iter()
        .zip(paragraph_rasters)
        .zip(&all_page_paragraphs)
        .map(|((&turn, &raster), paragraphs)| {
            let turn = half_turn::QuarterTurn::new(turn, raster?)?;
            (!half_turn::text_runs_across(paragraphs.as_deref().unwrap_or_default())).then_some(turn)
        })
        .collect();
    // The structure pass below reads each page where its text is upright. ~keep
    let heuristically_restructured_ocr_pages =
        |pages: &[Vec<crate::pdf::structure::types::PdfParagraph>],
         page_heights: &[f32],
         tables: &[crate::types::Table],
         config: &ExtractionConfig| {
            let half_turned: Vec<bool> = page_turns.iter().map(|&turn| turn == 180).collect();
            half_turn::restructured_upright(pages, &half_turned, tables, page_heights, |pages| {
                half_turn::restructured_sideways_upright(
                    pages,
                    &sideways_pages,
                    tables,
                    page_heights,
                    |pages, page_heights, turns| {
                        if turns.iter().all(Option::is_none) {
                            return heuristically_restructured_ocr_pages(pages, page_heights, tables, config);
                        }
                        // Tables keep every frame, so only the furniture pass reads upright. ~keep
                        heuristically_restructured_ocr_pages_with_furniture_strip(
                            pages,
                            tables,
                            config,
                            |pages, filter| {
                                half_turn::with_quarter_turns_upright(pages, turns, page_heights, |pages, heights| {
                                    crate::pdf::structure::pipeline::strip_repeating_text_from_pages(
                                        pages,
                                        heights,
                                        filter.include_headers,
                                        filter.include_footers,
                                    );
                                });
                            },
                        )
                    },
                )
            })
        };
    let (ocr_doc, mut raw_page_paragraphs) = {
        let has_structured =
            all_page_paragraphs
                .iter()
                .zip(pages_text_claimed_by_tables)
                .any(|(paragraphs, claimed_by_tables)| {
                    paragraphs.as_ref().is_some_and(|paragraphs| !paragraphs.is_empty()) || *claimed_by_tables
                })
                || (standalone_image
                    && collected_tables
                        .iter()
                        .any(|table| !crate::table_to_markdown(table).trim().is_empty()));
        if has_structured {
            let pages: Vec<Vec<crate::pdf::structure::types::PdfParagraph>> = all_page_paragraphs
                .into_iter()
                .map(|opt| opt.unwrap_or_default())
                .collect();
            #[cfg(feature = "layout-detection")]
            let pages = {
                let mut pages = pages;
                crate::pdf::structure::adapters::promote_anchored_ordered_list_sequences(&mut pages);
                pages
            };
            // Document-global heading/list heuristic: `ocr_doc_to_paragraphs` /
            // `ocr_doc_to_layout_paragraphs` (above) build `pages` one OCR page at a
            // time and never call it, which is why every non-layout OCR route has
            // emitted zero headings and zero list items regardless of output format.
            // `None` (Plain output, or pages ML layout already classified) falls
            // through to the pre-existing assembly unchanged. Skipped entirely when
            // `skip_document_global_heuristic` is set -- see this function's own doc
            // comment: the caller wants the *bare* `pages` back to run this pass
            // itself, document-wide, and a heuristic run here first would either be
            // wasted (too few pages to cluster) or would mark `pages` "already
            // structured" and block that wider pass from doing anything.
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            let detached_table_document = (detached_table_pair
                && pages.as_slice().first().is_some_and(Vec::is_empty)
                && public_ocr_pages.is_empty()
                && pages_with_recovered_xobject_payload.as_slice() == [false])
            .then(|| detached_table_pair::assemble(collected_tables))
            .flatten();
            #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
            let detached_table_document: Option<crate::types::internal::InternalDocument> = None;
            let doc = if detached_table_document.is_some() {
                detached_table_document
            } else if skip_document_global_heuristic || {
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                {
                    ordered_layout_pages.iter().any(|&ordered| ordered)
                }
                #[cfg(not(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                )))]
                {
                    false
                }
            } {
                Some(crate::pdf::structure::assemble_internal_document_ref(
                    &pages,
                    collected_tables,
                    None,
                    &[],
                    &Default::default(),
                ))
            } else {
                match heuristically_restructured_ocr_pages(&pages, ocr_page_heights, collected_tables, config) {
                    Some(doc) => Some(doc),
                    None => {
                        // The document-global heading/list heuristic declined to run (Plain
                        // output, or a paragraph was already ML-layout-classified) or found
                        // nothing. Apply a text-marker-only list pass to the bare pages before
                        // falling back to plain assembly, so a non-layout OCR document that
                        // never reaches the heuristic still gets *some* list-item recovery
                        // (#713) -- this never touches `heading_level`, so it cannot regress
                        // heading detection the way pre-classifying before the heuristic call
                        // would (see `apply_ocr_text_list_fallback`'s own doc comment on the
                        // "already structured" gate this must not trip).
                        let mut fallback_pages = pages.clone();
                        for (page_idx, page) in fallback_pages.iter_mut().enumerate() {
                            apply_ocr_text_list_fallback(page);
                            // #729: recover a bare marker no ML hint ever classified --
                            // see `adapters::reattach_detached_ocr_list_markers`'s doc
                            // comment.
                            // #760: same rotation lookup as `assemble_ocr_page_paragraphs`'s
                            // call site above -- an explicit override wins, otherwise this
                            // page's own known PDF `/Rotate`, defaulting to `0`.
                            let page_rotation_degrees = if page_rotation_override != 0 {
                                page_rotation_override
                            } else {
                                lazy_pdf_render_state
                                    .as_ref()
                                    .and_then(|(_, _, rotations)| rotations.get(page_idx))
                                    .or_else(|| external_image_page_rotations.as_ref().and_then(|r| r.get(page_idx)))
                                    .copied()
                                    .unwrap_or(0)
                            };
                            crate::pdf::structure::adapters::reattach_detached_ocr_list_markers(
                                page,
                                page_rotation_degrees,
                            );
                        }
                        // The document-global pass declined, so nothing above marked running
                        // furniture; the pages still need the cross-page pass the native route
                        // always runs, or a scanned header stays in the body.
                        let filter = config.content_filter.clone().unwrap_or_default();
                        if filter.strip_repeating_text {
                            let strip = |pages: &mut [Vec<crate::pdf::structure::types::PdfParagraph>],
                                         page_heights: &[f32]| {
                                crate::pdf::structure::pipeline::strip_repeating_text_from_pages(
                                    pages,
                                    page_heights,
                                    filter.include_headers,
                                    filter.include_footers,
                                );
                            };
                            half_turn::with_quarter_turns_upright(
                                &mut fallback_pages,
                                &sideways_pages,
                                ocr_page_heights,
                                strip,
                            );
                        }
                        Some(crate::pdf::structure::assemble_internal_document(
                            fallback_pages,
                            collected_tables,
                            None,
                            &[],
                            &Default::default(),
                        ))
                    }
                }
            };
            if std::env::var_os("XBERG_PROOF_HARDY_6067").is_some() {
                let typed = pages.iter().flatten().filter(|paragraph| paragraph.is_formula).count();
                let assembled = doc.as_ref().map_or(0, |doc| {
                    doc.elements
                        .iter()
                        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Formula))
                        .count()
                });
                #[allow(clippy::print_stderr)]
                eprintln!("hardy_6067 assembled paragraphs={typed} elements={assembled}");
            }
            let pages = pages
                .into_iter()
                .zip(page_ocr_scales)
                .zip(detached_page_scales)
                .enumerate()
                .map(
                    |(_page_index, ((paragraphs, ocr_scale), detached_ocr_scale))| RunPageParagraphs {
                        raster_px: paragraph_rasters[_page_index],
                        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                        leading_khmer_rows: leading_khmer_rows.remove(&_page_index),
                        #[cfg(all(
                            feature = "ocr",
                            feature = "layout-detection",
                            feature = "tokio-runtime",
                            not(target_arch = "wasm32")
                        ))]
                        column_lanes: column_lanes_by_page[_page_index].take(),
                        preserve_ordered_layout: {
                            #[cfg(all(
                                feature = "ocr",
                                feature = "layout-detection",
                                feature = "tokio-runtime",
                                not(target_arch = "wasm32")
                            ))]
                            {
                                ordered_layout_pages[_page_index]
                            }
                            #[cfg(not(all(
                                feature = "ocr",
                                feature = "layout-detection",
                                feature = "tokio-runtime",
                                not(target_arch = "wasm32")
                            )))]
                            {
                                false
                            }
                        },
                        paragraphs,
                        ocr_scale,
                        detached_ocr_scale,
                    },
                )
                .collect();
            (doc, pages)
        } else {
            (None, Vec::new())
        }
    };

    (ocr_doc, raw_page_paragraphs, sideways_pages)
}

async fn finalize_document_evidence(
    input: FinalizeDocumentEvidence<'_, '_>,
) -> OcrRunResult<(Option<crate::types::internal::InternalDocument>, bool)> {
    let FinalizeDocumentEvidence {
        recognition_noise_verdicts,
        ocr_doc,
        rejected_pages,
        public_ocr_pages,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        page_failures,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        owned_scan_rows,
        raw_page_paragraphs,
        page_index_offset,
        page_texts,
        standalone_image,
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
        collected_table_grids,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        tall_ordered_primary,
        lazy_pdf_render_state,
        result,
        unpruned_text,
        config,
        content,
        detached_page,
        backend,
        base_ocr_config,
        page_failure_warnings,
        page_ocr_hints,
        images,
        has_layout_detections,
        raster_dpis,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        tall_source_used,
        pages_with_recovered_xobject_payload,
        accumulated_formulas,
        accumulated_llm_usage,
        collected_tables,
        ocr_output_thresholds,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        native_ink_owned,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        complete_native_words,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        native_placed_words,
        render_warnings,
        capture_rasters,
        all_ocr_elements,
    } = input;
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let ocr_doc = {
        let mut ocr_doc = ocr_doc;
        if rejected_pages.as_slice() == [false]
            && public_ocr_pages.is_empty()
            && let (Some(doc), Some(rows)) = (ocr_doc.as_mut(), owned_scan_rows.as_deref())
        {
            super::document::certify_scan_html_paragraph(doc, rows);
        }
        ocr_doc
    };

    // Public nodes are already semantic structure. Do not offer flattened copies
    // to the mixed route's document-global paragraph reconstruction pass.
    for page in public_ocr_pages.keys() {
        if let Some(index) = (*page as usize).checked_sub(page_index_offset + 1)
            && let Some(page) = raw_page_paragraphs.get_mut(index)
        {
            page.paragraphs.clear();
        }
    }
    let ocr_doc = if public_ocr_pages.is_empty() {
        ocr_doc
    } else {
        let accepted: ahash::AHashMap<u32, String> = page_texts
            .iter()
            .enumerate()
            .filter(|(index, _)| !rejected_pages[*index])
            .filter_map(|(index, text)| {
                let page = (page_index_offset + index + 1) as u32;
                public_ocr_pages.contains_key(&page).then(|| (page, text.clone()))
            })
            .collect();
        let mut document = ocr_doc.unwrap_or_else(|| crate::types::internal::InternalDocument::new("pdf"));
        super::document::merge_structured_ocr_pages_into_internal_document(&mut document, &accepted, public_ocr_pages);
        // A standalone image read from an adopted page document stays adopted. A PDF keeps the
        // mark it has, because the mark changes how page ranges are derived. ~keep
        document.adopted_ocr_document |= standalone_image
            && accepted
                .keys()
                .any(|page| public_ocr_pages.get(page).is_some_and(|read| read.adopted_ocr_document));
        Some(document)
    };

    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
    let ocr_doc = match ocr_doc {
        Some(mut document) => {
            crate::types::internal::table_grid::attach_recognized_table_grids(&mut document, collected_table_grids)
                .map_err(|error| crate::XbergError::Parsing {
                    message: "Failed to retain recognized PDF OCR table geometry".to_owned(),
                    source: Some(Box::new(error)),
                })?;
            Some(document)
        }
        None => None,
    };

    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let ocr_doc = {
        let mut ocr_doc = ocr_doc;
        if let (Some(proof), Some(document), [page], Some((pdf, _, _))) = (
            tall_ordered_primary,
            ocr_doc.as_mut(),
            page_texts.as_mut_slice(),
            lazy_pdf_render_state.as_ref(),
        ) && *page == *result
            && !skip_optional_read_at_limit(config, content, detached_page.is_some(), page_failure_warnings)
            && super::tall_source::augmentation::augment(
                proof,
                (document, page),
                backend,
                config,
                &config.ocr_for_page(base_ocr_config, page_index_offset),
                pdf,
                page_failure_warnings,
            )
            .await?
        {
            result.clone_from(page);
            *unpruned_text = None;
        }
        ocr_doc
    };

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if let Some(native) = page_ocr_hints
        .as_ref()
        .and_then(|hints| hints.single_native_type0_page.as_deref())
        && let [read] = page_texts.as_slice()
        && page_index_offset == 0
        && images.is_none()
        && !has_layout_detections
        && raster_dpis.get(&0).is_some_and(|raster| raster.type0_ink_loss)
        && super::document::native_preservation_is_automatic(config, 1)
        && config.plugins().ocr().read().is_builtin_tesseract(backend)
        && !tall_source_used
        && pages_with_recovered_xobject_payload.as_slice() == [false]
        && public_ocr_pages.is_empty()
        && accumulated_formulas.is_empty()
        && accumulated_llm_usage.is_empty()
        && super::native_word_coverage::single_page_type0_structure_can_yield_to_native(
            ocr_doc.as_ref(),
            read,
            collected_tables,
        )
        && super::document::type0_native_is_corroborated(
            native,
            read,
            ocr_output_thresholds,
            super::document::Type0ReadEvidence {
                ink_owned: native_ink_owned,
                words_covered: complete_native_words,
                placed_words: native_placed_words,
                noisy_read: recognition_noise_verdicts
                    .iter()
                    .any(|verdict| verdict.page_index == 0 && verdict.low_confidence),
            },
        )
    {
        config.runtime.record_render_warnings(std::mem::take(render_warnings));
        return Err(type0_ocr_rejection());
    }

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if native_ink_owned
        && detached_page.is_none()
        && images.is_none()
        && page_index_offset == 0
        && !has_layout_detections
        && !tall_source_used
        && let [read] = page_texts.as_slice()
        && !read.trim().is_empty()
        && pages_with_recovered_xobject_payload.as_slice() == [false]
        && public_ocr_pages.is_empty()
        && collected_tables.is_empty()
        && accumulated_formulas.is_empty()
        && accumulated_llm_usage.is_empty()
        && ocr_doc
            .as_ref()
            .is_none_or(|doc| super::native_word_coverage::only_segments_certified_tesseract_text(doc, read))
    {
        config.runtime.record_render_warnings(std::mem::take(render_warnings));
        let lost = page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.single_native_type0_page.as_deref())
            .map_or(0, |native| {
                native
                    .matches(super::super::super::super::unmapped_glyphs::is_lost_glyph)
                    .count()
            });
        return Err(lost_glyph_ocr_rejection(lost));
    }

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let discarded_visible_native_page = matches!(recognition_noise_verdicts.as_slice(), [verdict] if verdict.page_index == 0 && verdict.discarded)
        && page_index_offset == 0
        && matches!(page_texts.as_slice(), [text] if text.trim().is_empty())
        && result.trim().is_empty()
        && ocr_doc.is_none()
        && !has_layout_detections
        && !capture_rasters
        && collected_tables.is_empty()
        && all_ocr_elements.is_empty()
        && accumulated_formulas.is_empty()
        && accumulated_llm_usage.is_empty()
        && page_failures.is_empty()
        && !config.requests_scanned_pages()
        && super::document::native_preservation_is_automatic(config, 1)
        && config.plugins().ocr().read().is_builtin_tesseract(backend)
        && certify_discarded_native_layer(lazy_pdf_render_state.clone(), page_ocr_hints.as_ref(), config).await?;
    #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
    let discarded_visible_native_page = false;

    Ok((ocr_doc, discarded_visible_native_page))
}

fn publish_ocr_document(input: PublishOcrDocument<'_, '_>) -> Option<crate::types::internal::InternalDocument> {
    let PublishOcrDocument {
        image_fallback_warnings,
        recognition_noise_warnings,
        page_failure_warnings,
        margin_filter_warnings,
        backend_page_warnings,
        ocr_doc,
        result,
        skip_document_global_heuristic,
        sideways_pages,
        public_ocr_pages,
        #[cfg(feature = "pdf")]
        sideways_table_page_boxes,
        lazy_pdf_render_state,
        external_image_page_geometry,
        detached_page,
        page_index_offset,
        paragraph_rasters,
        page_failures,
        backend_additional_metadata,
        page_segmentation_modes,
        rejected_pages,
        page_texts,
    } = input;
    let mut warnings = image_fallback_warnings;
    warnings.extend(recognition_noise_warnings);
    warnings.extend(page_failure_warnings);
    warnings.extend(margin_filter_warnings);
    warnings.extend(backend_page_warnings);
    let mut ocr_doc = attach_ocr_fallback_warnings(ocr_doc, result, warnings);
    // A run that owns its pages' render publishes this document as it is, so its boxes
    // leave the OCR raster here. A detached page's owner places them itself. The page
    // frame comes from whichever source this route has: the render state it opened, the
    // pre-rendered page geometry read from `content`, or the detached page's document. ~keep
    if !skip_document_global_heuristic && let Some(doc) = ocr_doc.as_mut() {
        half_turn::order_sideways_tables(doc, |page| {
            let index = usize::try_from(page.checked_sub(1)?).ok()?;
            if public_ocr_pages.contains_key(&page) {
                return None;
            }
            sideways_pages
                .get(index)
                .copied()
                .flatten()
                .zip(sideways_table_page_boxes.get(index).copied().flatten())
        });
        let page_size_pt = |index: usize| -> Option<(f32, f32)> {
            if let Some((pdf, _, _)) = lazy_pdf_render_state.as_ref() {
                return Some(page_dimensions_pt(pdf, index));
            }
            if let Some(&(width, height)) = external_image_page_geometry
                .as_ref()
                .and_then(|geometry| geometry.dimensions_pt.get(index))
            {
                return Some((width, height));
            }
            let source = detached_page?;
            let document_page = page_index_offset.checked_add(index)?;
            let page_count = source.document.page_count().ok()?;
            (document_page < page_count).then(|| page_dimensions_pt(source.document, document_page))
        };
        super::document::scale_assembled_ocr_bboxes(doc, |page| {
            super::document::assembled_page_scale(
                page,
                public_ocr_pages.contains_key(&page),
                page_index_offset,
                paragraph_rasters,
                page_size_pt,
            )
        });
    }
    if let Some(doc) = ocr_doc.as_mut() {
        doc.ocr_page_failures = page_failures;
    }
    // #1575: only merged when a document already exists (or the warnings step above just
    // built one from `text`) -- forcing an empty document into existence here for the sole
    // purpose of carrying metadata would replace `select_pdf_document`'s `flat_pdf_document`
    // fallback with an empty one, silently deleting the page text it currently preserves.
    if let (Some(doc), Some(additional)) = (ocr_doc.as_mut(), backend_additional_metadata) {
        doc.metadata.additional.extend(additional);
    }
    if let Some(doc) = ocr_doc.as_mut() {
        let accepted_modes = page_segmentation_modes.into_iter().filter(|(page_number, _)| {
            let local_index = (*page_number as usize).saturating_sub(page_index_offset + 1);
            !rejected_pages.get(local_index).copied().unwrap_or(true)
                && page_texts.get(local_index).is_some_and(|text| !text.trim().is_empty())
        });
        attach_page_segmentation_modes(doc, accepted_modes);
    }
    ocr_doc
}
