// Each phase binds the whole context by value and writes only the fields its own feature leg
// touches; which of those bindings need `mut`, and which imports and bindings are read at all,
// therefore differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
use std::sync::Arc;

impl PageOcrContext<'_> {
    /// Post-process every page read of one batch.
    pub(super) async fn process_batch(
        self,
        batch_start: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<Self> {
        debug_assert_eq!(
            rendered.encoded.len(),
            reads.results.len(),
            "the render and read phases disagree on the batch"
        );
        let count = reads.results.len();
        let mut this = self;
        for offset in 0..count {
            // A page the time limit left unread has no read to process. ~keep
            if reads.results[offset].is_none() {
                continue;
            }
            this = this.process_page(batch_start, offset, rendered, reads).await?;
        }
        Ok(this)
    }

    /// Post-process one page: recover what the read lost, then classify its paragraphs and
    /// accept or reject its text.
    async fn process_page(
        self,
        batch_start: usize,
        offset: usize,
        rendered: &RenderedBatch<'_>,
        reads: &mut BatchReads,
    ) -> OcrRunResult<Self> {
        let Self {
            mut content,
            mut images,
            #[cfg(feature = "layout-detection")]
            mut layout_detections,
            mut config,
            mut page_rotation_override,
            mut skip_document_global_heuristic,
            mut points_per_pixel_override,
            mut page_ocr_hints,
            mut page_index_offset,
            mut detached_page,
            mut xobject_document,
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            mut stored_scan,
            mut has_stored_scan,
            mut has_layout_detections,
            mut resolved_ocr_config,
            mut ocr_config_owned,
            mut ocr_output_thresholds,
            mut backend,
            #[cfg(ocr_native)]
            mut builtin_tesseract,
            #[cfg(ocr_native)]
            mut can_retry_orientation,
            mut can_prove_no_admitted_images,
            mut no_admitted_images,
            mut backend_confidence_semantics,
            mut backend_name,
            mut backend_confidence_scale,
            mut orientation_handling,
            mut page_margins,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut tall_source_unsupported,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut try_tall_source,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut tall_ordered_primary,
            mut preprocessing_render_dpi,
            mut capture_rasters,
            mut lazy_pdf_render_state,
            mut lazy_pdf_page_count,
            mut batch_size,
            mut total_pages,
            mut progress_total_pages,
            mut external_image_page_geometry,
            mut fallback_pdf_state,
            page_reopen,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut leading_khmer_rows,
            mut page_texts,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut paint_retention,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut background_noise,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut certified_background,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut paint_work,
            mut rejected_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut owned_scan_rows,
            mut all_page_paragraphs,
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
            mut ordered_layout_pages,
            mut page_ocr_scales,
            mut detached_page_scales,
            mut paragraph_rasters,
            #[cfg(feature = "pdf")]
            mut sideways_table_page_boxes,
            mut page_turns,
            mut public_ocr_pages,
            mut ocr_page_heights,
            mut pages_text_claimed_by_tables,
            mut retry_texts_outside_tables,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut caption,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut capture_caption,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut detached_table_pair,
            #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
            mut collected_table_grids,
            #[cfg(ocr_native)]
            mut orientation_retry,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut matched_layer_occurrences,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut complete_native_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut native_ink_owned,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut native_placed_words,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut hidden_layer_alignment,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            mut tall_source_used,
            mut retained_hocr_read,
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut region_replay_raster,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut number_recovered_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut number_recovery,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            mut number_primary_text,
            mut page_segmentation_modes,
            mut backend_additional_metadata,
            mut collected_tables,
            mut all_ocr_elements,
            mut accumulated_llm_usage,
            mut accumulated_formulas,
            mut conf_sum,
            mut conf_count,
            mut ocr_confidence_by_page,
            mut captured_rasters,
            mut preprocessing_by_page,
            mut image_fallback_warnings,
            mut xobject_recovery_budget,
            mut page_backend_errors,
            mut page_failure_warnings,
            mut pending_page_failure_warnings,
            mut page_failures,
            mut pages_with_empty_xobject_retry,
            mut pages_with_recovered_xobject_payload,
            mut margin_filter_warnings,
            mut render_warnings,
            mut raster_dpis,
            mut backend_page_warnings,
            mut recognition_noise_warnings,
            mut recognition_noise_verdicts,
            #[cfg(feature = "layout-detection")]
            mut tatr_model,
        } = self;
        let base_ocr_config = resolved_ocr_config.as_ref();
        #[allow(unused_variables)]
        let external_image_page_rotations: Option<&[u32]> = external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.rotations.as_slice());
        #[allow(unused_variables)]
        let external_image_page_dimensions: Option<&[(f32, f32)]> = external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.dimensions_pt.as_slice());
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let detached_number_source = page_ocr_hints.as_ref().and_then(|hints| hints.number_source.as_ref());
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let number_config = detached_number_source.map_or(config, |source| &source.config);
        let encoded_batch = rendered.encoded.as_slice();
        #[allow(unused_variables)]
        let batch_slice = rendered.slice.as_deref();
        let page_idx = batch_start + offset;
        let document_page_idx = page_index_offset + page_idx;
        let document_page_number = (document_page_idx + 1) as u32;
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
            encoded_batch[offset].2,
            encoded_batch[offset].3,
            page_ocr_hints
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
        if let Some(words) = page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.sparse_glyph_trial.as_ref())
            && !sparse_glyph_read::accepted_pipeline_read(
                words,
                &ocr_result,
                (encoded_batch[offset].2, encoded_batch[offset].3),
                &base_ocr_config.effective_thresholds(),
                backend.capabilities().confidence_semantics,
            )
        {
            return Err(sparse_glyph_read::declined());
        }
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        // The complete source supplies this count. A detached page counts the document it came
        // from: a build with an automatic fallback stage reads a one-page scan through the
        // per-page pipeline, which detaches it. Stored-scan and layout-guided calls have zero. ~keep
        if let Some(rows) = ocr_result.ocr_internal_document.as_ref().and_then(|doc| {
            let source_page_count = match detached_page {
                _ if lazy_pdf_page_count != 0 => lazy_pdf_page_count,
                Some(page) if !has_stored_scan && !has_layout_detections => {
                    page.document.page_count().unwrap_or_default()
                }
                _ => 0,
            };
            super::document::certified_scan_html_rows(config, source_page_count, builtin_tesseract, doc)
        }) {
            owned_scan_rows = Some(rows.to_owned());
        }

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if !has_stored_scan
            && !tall_source_used
            && reads.upright_correction[offset].0 == 0
            // The probe has nothing to anchor without a retained read. ~keep
            && ocr_result.retained_hocr_read.is_some()
            && let Some(source) = detached_page
                .map(|page| (page.document, document_page_idx))
                .or_else(|| {
                    lazy_pdf_render_state
                        .as_ref()
                        .map(|(pdf, _, _)| (pdf.as_ref(), page_idx))
                })
            && !skip_optional_read_at_limit(config, content, detached_page.is_some(), &mut page_failure_warnings)
        {
            let plan = super::tall_source::plan_anchored_occurrences(
                &ocr_result,
                &backend,
                config,
                &config.ocr_for_page(base_ocr_config, document_page_idx),
                source,
                &encoded_batch[offset],
            )
            .await?;
            apply_anchored_source_plan(&mut ocr_result, plan);
        }

        #[cfg(all(test, feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(read) = ocr_result.retained_hocr_read.as_ref() {
            tracing::trace!(total_pages, has_stored_scan, tall_source_used,
                raw_frame = ocr_result.raw_ocr_source_frame.is_some(),
                frame = ?super::document::processed_ocr_layout_dimensions(&ocr_result.metadata),
                read_frame = ?read.dimensions,
                owners = ocr_result.ocr_internal_document.as_ref()
                    .is_some_and(|doc| read.matches(&read.transcript, read.dimensions, doc)),
                "selected OCR batch receipt gates");
        }

        if total_pages == 1
            && ocr_result.raw_ocr_source_frame.is_none()
            && let Some(read) = ocr_result.retained_hocr_read.take()
            && let Some(frame) = super::document::processed_ocr_layout_dimensions(&ocr_result.metadata)
            && let Some(doc) = ocr_result.ocr_internal_document.as_ref()
            && read.matches(&read.transcript, frame, doc)
        {
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            if !has_stored_scan && !tall_source_used {
                region_replay_raster = super::tall_source::region_replay::certified_raster(
                    &read,
                    &ocr_result,
                    &encoded_batch[offset],
                    config,
                    (base_ocr_config, &backend),
                    reads.upright_correction[offset].0,
                );
            }
            retained_hocr_read = Some(read);
        }

        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if can_retry_orientation && reads.upright_correction[offset].0 == 0 {
            let coverage_layer = page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.native_coverage_layers.as_ref())
                .and_then(|layers| layers.get(&document_page_number))
                .map(String::as_str);
            let lost_glyph_layer = page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.single_native_type0_page.as_deref())
                .filter(|_| document_page_idx == 0 && super::document::native_preservation_is_automatic(config, 1));
            let pdf = detached_page
                .map(|source| source.document)
                .or_else(|| lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()));
            if let (Some(pdf), Some(layer)) = (pdf, coverage_layer.filter(|_| detached_page.is_some())) {
                complete_native_words = super::native_word_coverage::covers_complete_native_page(
                    pdf,
                    document_page_idx,
                    layer,
                    &ocr_result,
                );
            }
            if let (Some(pdf), Some(layer)) = (
                pdf,
                coverage_layer.filter(|_| detached_page.is_some()).or(lost_glyph_layer),
            ) {
                native_placed_words =
                    super::native_word_coverage::read_words_at_native_place(pdf, document_page_idx, &ocr_result);
                native_ink_owned = !complete_native_words
                    && super::document::native_preservation_is_automatic(config, document_page_number)
                    && super::native_word_coverage::native_text_paints_all_read_ink(
                        pdf,
                        document_page_idx,
                        layer,
                        &ocr_result,
                        super::native_word_coverage::InkProofLimits {
                            thresholds: &ocr_output_thresholds,
                            max_working_bytes: super::hidden_layer::preview_byte_limit(config),
                            cancelled: &|| {
                                config
                                    .runtime
                                    .cancel_token
                                    .as_ref()
                                    .is_some_and(|token| token.is_cancelled())
                            },
                        },
                    );
            }
        }
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if can_retry_orientation
            && reads.upright_correction[offset].0 == 0
            && let Some(source) = detached_page.filter(|_| !has_stored_scan)
            && let Some(layer) = page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.decision_layer(document_page_number))
        {
            matched_layer_occurrences = super::document::MatchedLayerOccurrences::capture(
                source.document,
                document_page_idx,
                layer,
                &ocr_result,
            );
        }
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if page_ocr_hints.as_ref().is_some_and(|hints| hints.probing_hidden_layer)
            && reads.upright_correction[offset].0 == 0
            && !pages_with_recovered_xobject_payload[page_idx]
            && let Some(pdf) = detached_page
                .map(|source| source.document)
                .or_else(|| lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            hidden_layer_alignment =
                super::native_word_coverage::layer_words_on_read_words(pdf, document_page_idx, &ocr_result);
        }
        crate::extraction::derive::adopt_public_ocr_document(
            &mut ocr_result,
            config.security_limits.as_ref().unwrap_or(&Default::default()),
        )?;
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if reads.upright_correction[offset].0 == 0
            && !tall_source_used
            && !pages_with_recovered_xobject_payload[page_idx]
            && !has_layout_detections
            && config.plugins().ocr().read().is_builtin_tesseract(&backend)
            && let Some(pdf) = detached_page
                .map(|source| source.document)
                .or_else(|| lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
            && let Some(edits) = plan_automatic_latin_rows(
                pdf,
                (document_page_idx, document_page_number),
                &ocr_result,
                page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.decision_layer(document_page_number)),
                config,
                &ocr_output_thresholds,
            )
        {
            use crate::extractors::pdf::reconcile::span_edit;
            span_edit::apply(span_edit::ReadSurfaces::of(&mut ocr_result), edits);
        }
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if reads.upright_correction[offset].0 == 0
            && !complete_native_words
            && !native_ink_owned
            && !pages_with_recovered_xobject_payload[page_idx]
            && super::document::resolved_ocr_correction_degrees(&ocr_result.metadata).is_none_or(|angle| angle == 0)
            && super::document::native_preservation_is_automatic(config, document_page_number)
            && config.plugins().ocr().read().is_builtin_tesseract(&backend)
            && let Some(pdf) = detached_page
                .map(|source| source.document)
                .or_else(|| lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            let limits = super::native_word_coverage::InkProofLimits {
                thresholds: &ocr_output_thresholds,
                max_working_bytes: super::hidden_layer::preview_byte_limit(config),
                cancelled: &|| {
                    config
                        .runtime
                        .cancel_token
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled())
                },
            };
            let additions = if !config.requests_scanned_pages()
                && config
                    .pdf_options
                    .as_ref()
                    .is_none_or(|pdf| !pdf.has_nonzero_raw_margins())
                && super::layer_token_recovery::is_english_read(&ocr_result)
            {
                super::layer_token_recovery::plan_minority_khmer(pdf, document_page_idx, &ocr_result, &limits)
            } else {
                None
            };
            if let Some(plan) = super::layer_token_recovery::plan_page(
                pdf,
                document_page_idx,
                &ocr_result,
                page_ocr_hints
                    .as_ref()
                    .and_then(|hints| hints.decision_layer(document_page_number)),
                super::native_word_coverage::InkProofLimits { ..limits },
            ) {
                plan.apply(&mut ocr_result, limits.cancelled);
            }
            if let Some((additions, leading)) = additions {
                let before = ocr_result.content.len();
                let plan = super::layer_token_recovery::plan_minority_khmer_edits(
                    &ocr_result,
                    &additions,
                    leading,
                    limits.cancelled,
                );
                if let Some(rows) = plan.apply(&mut ocr_result) {
                    leading_khmer_rows.insert(page_idx, rows);
                }
                if detached_page.is_some() && ocr_result.content.len() > before {
                    tracing::debug!(page = document_page_number, "Detached Tesseract read recovered Khmer");
                }
            }
        }
        if let Some(psm) = effective_tesseract_psm(config.plugins(), &ocr_result.metadata, &backend_name) {
            page_segmentation_modes.insert(document_page_number, psm);
        }
        if let Some(metadata) = ocr_result.metadata.image_preprocessing.clone() {
            preprocessing_by_page.insert(document_page_number, metadata);
        }
        crate::core::diagnostics::dedup_extend_warnings(
            &mut backend_page_warnings,
            std::mem::take(&mut ocr_result.processing_warnings),
        );
        // ~keep Whether a detached-stage normalizer below already put this page's backend
        // tables in the render frame the page owner scales to points.
        #[cfg_attr(
            not(ocr_native),
            expect(unused_mut, reason = "only the Tesseract normalizers below set it")
        )]
        let mut tables_in_render = false;
        {
            let (correction_degrees, upright_width, upright_height) = reads.upright_correction[offset];
            #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
            let normalize_recovered_table = xobject_document.is_some()
                && (orientation_retry.is_some() || base_ocr_config.auto_rotate == Some(true))
                && !ocr_result.tables.is_empty()
                && super::document::resolved_ocr_correction_degrees(&ocr_result.metadata)
                    .is_some_and(|angle| angle != 0);
            page_turns[page_idx] = super::half_turn::read_turn(
                correction_degrees,
                super::document::resolved_ocr_correction_degrees(&ocr_result.metadata),
            );
            undo_upright_raster_correction(&mut ocr_result, correction_degrees, upright_width, upright_height);
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            if let Some(scan) = stored_scan {
                stored_scan_retry::place_in_render_frame(&mut ocr_result, scan)?;
            }
            let render = (encoded_batch[offset].2, encoded_batch[offset].3);
            let normalized_raw = (xobject_document.is_some() || lazy_pdf_render_state.is_some())
                && raw_workspace_geometry::normalize(&mut ocr_result, render, matches!(correction_degrees, 90 | 270));
            #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
            if normalize_recovered_table && !normalized_raw {
                // The detached stage's owner will place raw tables using the render raster. ~keep
                tables_in_render = super::orientation_retry::scale_recovered_table_to_raster(&mut ocr_result, render);
            }
            #[cfg(not(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32"))))]
            let _ = normalized_raw;
            #[cfg(ocr_native)]
            if detached_page.is_some()
                && can_retry_orientation
                && !has_stored_scan
                && total_pages == 1
                && ocr_result.document.is_none()
                && ocr_result.formulas.is_empty()
                && ocr_result.ocr_internal_document.as_ref().is_some_and(|doc| {
                    doc.ocr_text_claimed_by_tables && doc.elements.is_empty() && doc.tables.is_empty()
                })
                && let Some(processed) = super::document::processed_ocr_layout_dimensions(&ocr_result.metadata)
            {
                // The raw path rewrites the processed dimensions to render size. The certified
                // orientation path already rescales its tables but leaves the text frame alone. ~keep
                #[cfg(auto_rotate)]
                let processed = if normalize_recovered_table { render } else { processed };
                detached_table_pair = crate::types::tables::edit_tables(&mut ocr_result.tables, |tables| {
                    detached_table_pair::normalize(tables, processed, render)
                });
                tables_in_render |= detached_table_pair;
            }
        }
        #[cfg(feature = "layout-detection")]
        let _height = encoded_batch[offset].3;

        accumulated_llm_usage.append(&mut ocr_result.llm_usage);

        // ~keep Only the renderer can certify the page frame. Aspect ratio alone
        // cannot distinguish a display-oriented raster from an aligned raster.
        let layout_page_points = external_image_page_dimensions
            .filter(|_| {
                xobject_document.is_none()
                    && page_ocr_hints
                        .as_ref()
                        .and_then(|hints| hints.layout_rasters_in_page_frame.as_deref())
                        .and_then(|pages| pages.get(page_idx))
                        .copied()
                        .unwrap_or(false)
            })
            .and_then(|dimensions| dimensions.get(page_idx).copied())
            .filter(|&(width, height)| width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0);
        // The band pass of a margin-only page asks which OCR rows read only glyph ink of the text layer. The
        // word boxes of the hOCR read are fractions of the whole page raster: the undo above cleared them
        // from a read that was turned back, and a page with raw margins is not read from that raster. ~keep
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(document) = ocr_result.ocr_internal_document.as_ref()
            && let Some(pdf) = detached_page
                .map(|source| source.document)
                .or_else(|| lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| pdf.as_ref()))
        {
            let band_kept = page_ocr_hints
                .as_ref()
                .map_or(&[][..], |hints| hints.band_kept.as_slice());
            let rows = super::native_word_coverage::redrawn_rows_of_read(
                (pdf, document_page_idx),
                (band_kept, document_page_number),
                config.pdf_options.as_ref(),
                &document.ocr_word_lines,
                super::hidden_layer::preview_byte_limit(config),
                &|| {
                    config
                        .runtime
                        .cancel_token
                        .as_ref()
                        .is_some_and(|token| token.is_cancelled())
                },
            );
            if !rows.is_empty() {
                reads.band_redrawn_rows.insert(document_page_number, rows);
            }
        }
        let has_ocr_structure = crate::extraction::derive::has_ocr_structure(&ocr_result);
        if let Some(document) = ocr_result.ocr_internal_document.as_mut().filter(|_| has_ocr_structure) {
            let (width, height) =
                resolved_ocr_layout_dimensions(&ocr_result.metadata, encoded_batch[offset].2, encoded_batch[offset].3);
            let outcome =
                super::document::filter_structured_ocr_page_by_page_margins(document, height as f32, page_margins);
            if outcome.removed {
                ocr_result.content = crate::rendering::render_plain(document);
            }
            if outcome.missing_geometry {
                crate::core::diagnostics::push_warning_deduped(
                    &mut margin_filter_warnings,
                    ocr_margin_filter_capability_warning(),
                );
            }
            let mut document = document.clone();
            use super::document::PublicOcrOutputFrame;
            let frame = if let Some((pdf, _, _)) = lazy_pdf_render_state.as_ref() {
                PublicOcrOutputFrame::PdfPage {
                    raster: (width, height),
                    page_box: PageBoxPt::from_pdf(pdf, page_idx),
                }
            } else if xobject_document.is_some() {
                // ~keep A detached stage has no PDF bytes/lazy render state, but its
                // explicit PDF owner still requires the canonical bottom-left
                // raster frame. build_pipeline_ocr_page_document scales it once.
                PublicOcrOutputFrame::PdfRaster {
                    processed: (width, height),
                    raster: (encoded_batch[offset].2, encoded_batch[offset].3),
                }
            } else if let Some(points) = layout_page_points {
                PublicOcrOutputFrame::PdfPage {
                    raster: (width, height),
                    page_box: PageBoxPt::from_size(points),
                }
            } else {
                PublicOcrOutputFrame::ImagePixels
            };
            super::document::place_public_ocr_bboxes(&mut document, frame);
            super::document::normalize_mixed_ocr_document_page(&mut document, document_page_number);
            public_ocr_pages.insert(document_page_number, document);
        }
        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
        let page_tables_from = collected_tables.len();
        #[cfg(all(
            feature = "layout-detection",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let primary_table_start = collected_tables.len();
        let PrimaryTableSetup {
            detached_paragraph_scale,
            table_page_box,
            #[cfg(feature = "pdf")]
            primary_tables_have_page_boxes,
        } = prepare_primary_tables(
            &mut ocr_result,
            &mut collected_tables,
            PrimaryTableFrame {
                render_raster: (encoded_batch[offset].2, encoded_batch[offset].3),
                layout_page_points,
                native_render: lazy_pdf_render_state.as_ref(),
                page_idx,
                page_index_offset,
                document_page_number,
                detached_page,
                has_xobject_document: xobject_document.is_some(),
                tables_in_render,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                tall_source_used,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                uses_detached_frame: reads.detached_frames[offset],
            },
        );

        #[cfg(all(
            feature = "layout-detection",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        let engine_twin_candidate = (collected_tables.len() == primary_table_start + 1
            && primary_tables_have_page_boxes
            && !tall_source_used
            && reads.paint_frames[offset]
            && page_rotation_override == 0
            && lazy_pdf_render_state
                .as_ref()
                .and_then(|(_, _, rotations)| rotations.get(page_idx))
                == Some(&0))
        .then_some(primary_table_start);

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if page_rotation_override != 0
            || !reads.paint_frames[offset]
            || tall_source_used
            || pages_with_recovered_xobject_payload[page_idx]
        {
            background_noise.remove(&page_idx);
        }

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if reads.paint_frames[offset]
            && !tall_source_used
            && !pages_with_recovered_xobject_payload[page_idx]
            && ocr_result.tables.is_empty()
            && let Some((pdf, _, _)) = lazy_pdf_render_state.as_ref()
            && let Some(planned) = paint_work.probe_page(|work| {
                super::symbol_noise_lines::paint::plan(
                    pdf,
                    document_page_idx,
                    &ocr_result,
                    config,
                    &ocr_config_owned,
                    work,
                )
            })
            && let Some(retained) = planned
                .verify(Arc::clone(pdf), config, &ocr_config_owned, &mut backend_page_warnings)
                .await
        {
            paint_retention.insert(page_idx, retained);
        }

        if !ocr_result.ocr_elements.is_empty() {
            let elems = &mut ocr_result.ocr_elements;
            let public_elements = {
                let (_, layout_height) = resolved_ocr_layout_dimensions(
                    &ocr_result.metadata,
                    encoded_batch[offset].2,
                    encoded_batch[offset].3,
                );
                let (public_elements, outcome) = public_ocr_elements_for_pdf_page(
                    elems,
                    base_ocr_config,
                    document_page_number,
                    layout_height,
                    page_margins,
                );
                if outcome.missing_geometry && !public_elements.is_empty() {
                    crate::core::diagnostics::push_warning_deduped(
                        &mut margin_filter_warnings,
                        ocr_margin_filter_capability_warning(),
                    );
                }
                public_elements
            };
            all_ocr_elements.extend(public_elements);
        }

        for mut formula in std::mem::take(&mut ocr_result.formulas) {
            formula.page = Some(document_page_number);
            if let Some((doc, _, _)) = lazy_pdf_render_state.as_ref() {
                let (w, h) = (encoded_batch[offset].2, encoded_batch[offset].3);
                formula_bbox_to_page_points(&mut formula, doc, page_idx, Some(&ocr_result.metadata), w, h);
            }
            accumulated_formulas.push(formula);
        }

        // force_ocr image-XObject fallback (#1355): xberg_native_pdf can catch an
        // image-decode error internally and substitute a blank white bitmap for
        // the whole-page render, so the page comes back from OCR as blank with no
        // indication anything was wrong. When that happens and the page actually
        // carries image XObjects, retry OCR directly on the embedded image bytes
        // (decoded pixels re-encoded to PNG, or the raw JPEG/JP2 stream) and always
        // surface a warning so the silent drop becomes visible.
        //
        // #1444 widened when this runs: a page whose backend call *failed* arrives here
        // as an empty document (see `reads.errors`), and a page the backend merely
        // *described* as blank is caught by the ink probe in
        // `page_needs_xobject_fallback` -- both used to sail past this block.
        let default_security_limits = crate::security::SecurityLimits::default();
        let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
        // Set when the embedded-image retry ran (attempted at least one image) but the
        // backend returned successfully with empty content on every one of them (#1673).
        let mut xobject_retry_ran_empty = false;
        let xobject_trigger = if has_stored_scan {
            super::rendering::XObjectFallbackTrigger {
                needs_fallback: false,
                draw_failed: false,
            }
        } else {
            page_source_needs_xobject_fallback(&ocr_result.content, &encoded_batch[offset].1, security_limits)
        };
        if xobject_trigger.needs_fallback {
            // The layout-detection route hands in pre-rendered `images`, which leaves
            // `lazy_pdf_render_state` unopened; that used to disable this fallback
            // entirely for exactly the scanned documents most likely to need it. The
            // fallback needs nothing from the render state but the page's XObject
            // table, so it opens its own handle rather than perturbing the rotation and
            // points-per-pixel lookups that state is indexed for (#1444).
            let render_doc = match lazy_pdf_render_state.as_ref() {
                Some((doc, _, _)) => Some(doc.as_ref()),
                None => xobject_document
                    .or_else(|| fallback_render_document(&mut fallback_pdf_state, content, &page_reopen)),
            };
            // Past the time limit the embedded images are not read: finished pages of an abandoned
            // batch would otherwise issue one backend read after another inside the grace. ~keep
            #[cfg(async_native)]
            let render_doc = render_doc.filter(|doc| {
                let skipped = doc
                    .page_image_handles(document_page_idx)
                    .is_ok_and(|handles| !handles.is_empty())
                    && skip_optional_read_at_limit(
                        config,
                        content,
                        detached_page.is_some(),
                        &mut page_failure_warnings,
                    );
                // A failed read is already reported with its own error. ~keep
                if skipped
                    && reads.errors[offset].is_none()
                    && crate::extraction::blank_detection::is_page_text_blank(&ocr_result.content)
                {
                    reads.unrecovered_at_limit.push(page_idx);
                }
                !skipped
            });
            if let Some(render_doc) = render_doc
                && let Some(recovery) = recover_page_text_from_image_xobjects(
                    &backend,
                    render_doc,
                    document_page_idx,
                    progress_total_pages,
                    // A blank raster was never read, so the page's images are its first read. ~keep
                    &if xobject_trigger.draw_failed {
                        ocr_config_owned.clone()
                    } else {
                        config.ocr_for_page(&ocr_config_owned, document_page_idx)
                    },
                    XObjectRecoveryContext {
                        plugins: config.plugins(),
                        budget: &mut xobject_recovery_budget,
                        blank_raster_warnings: xobject_trigger.draw_failed.then_some(&mut image_fallback_warnings),
                        no_admitted_images: can_prove_no_admitted_images.then_some(&mut no_admitted_images),
                        stored_jpegs: None,
                        cancel_token: config.runtime.cancel_token.as_ref(),
                        use_proven_source_dpi: false,
                        // The caller's thresholds reach the page-level gate. With no proven
                        // resolution the per-image judge stays off. ~keep
                        proven_read: Some(ProvenReadPolicy {
                            thresholds: &ocr_output_thresholds,
                            warn_when_kept: false,
                        }),
                        emit_progress: true,
                    },
                )
                .await?
            {
                let XObjectRecoveryOutcome {
                    text,
                    text_outside_tables,
                    attempted,
                    images,
                    mut llm_usage,
                    mut tables,
                    mut formulas,
                    image_preprocessing,
                    tesseract_psm: _,
                    failure_causes,
                    warnings: _,
                    mean_confidence: _,
                    read_is_noise,
                    document,
                } = recovery;
                let recovered_tables = !tables.is_empty();
                // A parsed page (VLM or candle Markdown) becomes the page document instead of the
                // flat text, so its headings and lists survive (#3579).
                let recovered_document = document.map(|document| {
                    xobject_recovery_page_document(Some(document), &text_outside_tables, document_page_number)
                });
                // A retry that only reads as noise is what the source-image strip recovery exists
                // to replace: counting it as recovered skips that recovery. ~keep
                let recovered_payload =
                    (!text.trim().is_empty() || recovered_tables || !formulas.is_empty()) && !read_is_noise;
                push_unread_xobject_images_warning(
                    &mut image_fallback_warnings,
                    document_page_number,
                    recovered_payload,
                    &failure_causes,
                );
                let plan = EmbeddedImageReadPlan::plan(
                    &ocr_result.content,
                    EmbeddedImageReadReplacement {
                        text,
                        text_outside_tables,
                        document: recovered_document,
                    },
                    recovered_tables,
                    read_is_noise,
                );
                match plan {
                    EmbeddedImageReadPlan::Replace(replacement) => replacement.apply(
                        &mut ocr_result,
                        &mut retry_texts_outside_tables[page_idx],
                        &mut public_ocr_pages,
                        document_page_number,
                        &mut tables,
                    ),
                    EmbeddedImageReadPlan::KeepPrimaryWithTables(text_outside_tables) => {
                        retry_texts_outside_tables[page_idx] = Some(text_outside_tables);
                    }
                    EmbeddedImageReadPlan::KeepPrimary => {
                        if attempted > 0 && !recovered_payload {
                            xobject_retry_ran_empty = true;
                        }
                    }
                }
                pages_with_recovered_xobject_payload[page_idx] = recovered_payload;
                accumulated_llm_usage.append(&mut llm_usage);
                collected_tables.append(&mut tables);
                accumulated_formulas.append(&mut formulas);
                if let Some(metadata) = image_preprocessing {
                    preprocessing_by_page.insert(document_page_number, metadata);
                }
                if capture_rasters {
                    captured_rasters.extend(images);
                }
                image_fallback_warnings.push(xobject_fallback_warning(
                    document_page_idx,
                    attempted,
                    xobject_trigger.draw_failed,
                ));
            }
        }

        // Read after the fallback above, which drops the metadata of a read it replaces. ~keep
        // #1575: capture once, from the first page that has any -- see this function's
        // `backend_additional_metadata` declaration for why a single representative page
        // is the right granularity here.
        if backend_additional_metadata.is_none() && !ocr_result.metadata.additional.is_empty() {
            backend_additional_metadata = Some(ocr_result.metadata.additional.clone());
        }
        if let Some(conf_val) = ocr_result
            .metadata
            .additional
            .get("mean_text_conf")
            .and_then(|v| v.as_i64())
        {
            conf_sum += conf_val as f64;
            conf_count += 1;
        }

        // Report a page whose backend call failed, now that the fallback above has had
        // its chance to recover it (#1444). Either way the failure is visible: a page
        // that vanishes silently is the defect this replaces.
        if let Some((backend_error, error)) = reads.errors[offset].take() {
            let recovered = !ocr_result.content.trim().is_empty() || pages_with_recovered_xobject_payload[page_idx];
            if !recovered && xobject_retry_ran_empty {
                pages_with_empty_xobject_retry.push(document_page_number);
            }
            let warning = crate::types::ProcessingWarning {
                source: std::borrow::Cow::Borrowed("ocr"),
                message: std::borrow::Cow::Owned(if recovered {
                    let recovered_kind = if ocr_result.content.trim().is_empty() {
                        "content"
                    } else {
                        "text"
                    };
                    format!(
                        "OCR of page {} failed ({error}); its {recovered_kind} was recovered from the page's \
                         embedded image XObjects instead.",
                        document_page_number
                    )
                } else {
                    unread_page_failure_message(document_page_number, &error, xobject_retry_ran_empty)
                }),
            };
            pending_page_failure_warnings.push((page_idx, recovered, warning));
            page_failures.push(crate::types::OcrPageFailure {
                page: document_page_number,
                error,
                recovered,
            });
            page_backend_errors.push(backend_error);
        }

        // Both are read by the `pdf` margin-warning/page-content code below in every
        // feature set, but only written inside the two assembly blocks -- so with
        // `layout-detection` and neither OCR frontend they stay at their initializers.
        // ~keep
        #[cfg_attr(
            all(feature = "layout-detection", not(feature = "ocr"), not(feature = "ocr-wasm")),
            allow(unused_mut)
        )]
        let mut margin_filtered_content: Option<String> = None;
        #[cfg_attr(
            all(feature = "layout-detection", not(feature = "ocr"), not(feature = "ocr-wasm")),
            allow(unused_mut)
        )]
        let mut margin_filter_complete = false;

        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let number_page = super::number_recovery::PreparedPage {
            policy: super::number_recovery::PagePolicy {
                page_index_offset: if detached_number_source.is_some() {
                    0
                } else {
                    page_index_offset
                },
                accepted: false,
                scale_only: reads.number_frames[offset],
                deferred_structure: skip_document_global_heuristic && detached_number_source.is_none(),
                raster: detached_number_source
                    .and_then(|source| source.raster.as_ref())
                    .or_else(|| raster_dpis.get(&page_idx)),
                layout: has_layout_detections,
                transformed: tall_source_used
                    || reads.upright_correction[offset].0 != 0
                    || pages_with_recovered_xobject_payload[page_idx],
                structured: false,
                builtin: config.plugins().ocr().read().is_builtin_tesseract(&backend),
            },
            source: detached_number_source
                .and_then(|source| {
                    source
                        .layer(document_page_number)
                        .map(|layer| (Arc::clone(&source.document), layer))
                })
                .or_else(|| {
                    lazy_pdf_render_state.as_ref().map(|(pdf, _, _)| Arc::clone(pdf)).zip(
                        page_ocr_hints
                            .as_ref()
                            .and_then(|hints| hints.native_layer(document_page_number)),
                    )
                })
                .map(|(document, layer)| super::number_recovery::PageSource {
                    document,
                    index: document_page_idx,
                    layer,
                    raster: encoded_batch[offset].1.clone(),
                    dimensions: (encoded_batch[offset].2, encoded_batch[offset].3),
                    metadata: &ocr_result.metadata,
                }),
            config: number_config,
            run: &number_recovery,
        };

        #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm")))]
        if ocr_result.ocr_internal_document.is_some() || !ocr_result.ocr_elements.is_empty() {
            let elements = ocr_result.ocr_elements.as_slice();
            let detection = layout_detections.and_then(|detections| detections.get(page_idx));

            let ocr_render_width = encoded_batch[offset].2;
            let ocr_render_height = encoded_batch[offset].3;
            let render_scaled_detection =
                detection.map(|det| scale_detection_to_dimensions(det, ocr_render_width, ocr_render_height));
            let (ocr_layout_width, ocr_layout_height) =
                resolved_ocr_layout_dimensions(&ocr_result.metadata, ocr_render_width, ocr_render_height);
            ocr_page_heights[page_idx] = ocr_layout_height as f32;
            let layout_paragraph_scale = layout_page_points
                .filter(|_| ocr_layout_width > 0 && ocr_layout_height > 0)
                .map(|(width, height)| (width / ocr_layout_width as f32, height / ocr_layout_height as f32));
            let points_per_pixel = layout_paragraph_scale
                .or(detached_paragraph_scale)
                .map(|(_, sy)| sy)
                .or(points_per_pixel_override)
                .unwrap_or_else(|| ocr_points_per_pixel(lazy_pdf_render_state.as_ref(), page_idx, ocr_layout_height));
            let ocr_scaled_detection = detection.map(|det| {
                scale_detection_to_ocr_coordinates(det, &ocr_result.metadata, ocr_render_width, ocr_render_height)
            });
            let render_ocr_elements = transform_ocr_elements_to_render_space(
                elements,
                &ocr_result.metadata,
                ocr_render_width,
                ocr_render_height,
            );
            // ~keep A `None` transform means the word boxes cannot be placed in the raster
            // TATR crops from. Running TATR anyway loses every word to the cell-overlap
            // filter and publishes a table holding none of the page's values, so skip the
            // table and let the words stay in the page's paragraph stream
            // (xberg-io/xberg#1813).
            if render_ocr_elements.is_none() && !elements.is_empty() {
                crate::core::diagnostics::push_warning_deduped(
                    &mut backend_page_warnings,
                    crate::types::ProcessingWarning {
                        source: std::borrow::Cow::Borrowed("ocr"),
                        message: std::borrow::Cow::Borrowed(
                            "OCR word geometry could not be mapped onto the rendered page, so layout-based table \
                             recognition was skipped for a page; its text is reported as paragraphs instead.",
                        ),
                    },
                );
            }

            let recognized_tables = if let (Some(scaled_det), Some(render_ocr_elements), true) =
                (render_scaled_detection, render_ocr_elements, tatr_model.is_some())
            {
                let rgb = if let Some(slice) = batch_slice.as_ref() {
                    let default_security_limits = crate::security::SecurityLimits::default();
                    let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
                    crate::extraction::image_decode::clone_dynamic_image_to_rgb8_with_security_limits(
                        &slice[offset],
                        security_limits,
                    )?
                } else {
                    let default_security_limits = crate::security::SecurityLimits::default();
                    let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
                    match &encoded_batch[offset].1 {
                        // The pixels are already held: reading them neither encodes nor caches a PNG.
                        super::rendering::PageSource::Raster(page) => {
                            image::RgbImage::from_raw(page.width(), page.height(), page.rgb().to_vec()).ok_or_else(
                                || crate::XbergError::Parsing {
                                    message: "Page raster dimensions do not match its pixels for TATR".to_string(),
                                    source: None,
                                },
                            )?
                        }
                        source @ super::rendering::PageSource::Png(_) => {
                            let png_data = source.png()?;
                            crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(
                                &png_data,
                                security_limits,
                            )
                            .map_err(|e| crate::XbergError::Parsing {
                                message: format!("Failed to decode PNG for TATR: {}", e),
                                source: None,
                            })?
                        }
                    }
                };
                let mut model = tatr_model.take().expect("checked tatr_model.is_some() above");
                // #1812: TATR inference is synchronous ONNX Runtime CPU work with no await
                // points; running it inline would occupy a tokio worker thread for the
                // call's full duration on every table-bearing page. Route through
                // `spawn_blocking` and hand the lease back through the join so the next
                // page reuses it instead of it sitting checked out on a parked task. ~keep
                let span = tracing::Span::current();
                let (model, outcome) = tokio::task::spawn_blocking(move || {
                    let _entered = span.entered();
                    let outcome = crate::ocr::layout_assembly::recognize_page_tables_with_fallback(
                        &rgb,
                        &scaled_det,
                        &render_ocr_elements,
                        &mut model,
                    );
                    (model, outcome)
                })
                .await
                .map_err(crate::core::runtime::join_error)?;
                tatr_model = Some(model);
                outcome
            } else {
                crate::ocr::layout_assembly::RecognizedTablesOutcome::default()
            };

            let table_frame = if let Some((pdf, _, _)) = lazy_pdf_render_state.as_ref() {
                RecognizedTableFrame::PdfPage {
                    raster: (ocr_render_width, ocr_render_height),
                    page_box: PageBoxPt::from_pdf(pdf, page_idx),
                }
            } else if xobject_document.is_some() {
                RecognizedTableFrame::DetachedPdfRaster {
                    height: ocr_render_height,
                }
            } else if let Some(points) = layout_page_points {
                RecognizedTableFrame::PdfPage {
                    raster: (ocr_render_width, ocr_render_height),
                    page_box: PageBoxPt::from_size(points),
                }
            } else {
                RecognizedTableFrame::ImagePixels
            };
            #[cfg(feature = "pdf")]
            let tables_before_recognition = collected_tables.len();
            append_recognized_tables(
                &recognized_tables,
                document_page_number,
                table_frame,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                engine_twin_candidate
                    .filter(|&index| !xobject_trigger.needs_fallback && index + 1 == collected_tables.len()),
                #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
                None,
                &mut collected_tables,
                &mut collected_table_grids,
            );
            // Read the count here: a table that leaves below must not hide a table that recognition added.
            #[cfg(feature = "pdf")]
            let recognition_added_no_table = collected_tables.len() == tables_before_recognition;
            // The engine and the layout model can both build a table from the same words of the read.
            super::table_words::drop_tables_held_by_another(
                &mut collected_tables,
                &mut collected_table_grids,
                page_tables_from,
            );
            // A layout table that stays takes the lines of the read at its place, as an engine table has them.
            #[cfg(feature = "ocr")]
            if let Some(document) = ocr_result.ocr_internal_document.as_ref() {
                crate::ocr::table_reads::add_lines_to_layout_tables(
                    &mut collected_tables[page_tables_from..],
                    document,
                );
            }

            if let Some(ref ocr_doc) = ocr_result.ocr_internal_document {
                // Same lookup as the per-page `page_rotation_degrees` computed above for
                // the backend call (#760) -- that one is scoped to the join_set/backend
                // loop and does not survive to here, so it is recomputed identically:
                // an explicit override wins, otherwise the PDF's own known `/Rotate` for
                // this page (falling back to the image-derived rotation when the render
                // state was never opened), defaulting to `0` when nothing is known.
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
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                let mut column_order = reads.column_orders[offset].take();
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                let mut ordered_early = false;
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                let mut order_lines = |lines: &[crate::pdf::structure::types::PdfParagraph]| {
                    let cancel = config.runtime.cancel_token.as_ref();
                    if page_rotation_degrees != 0
                        || page_margins.top != 0.0
                        || page_margins.bottom != 0.0
                        || !recognized_tables.unrecognized_table_text.is_empty()
                        || config
                            .content_filter
                            .as_ref()
                            .is_some_and(|filter| filter.strip_repeating_text)
                        || cancel.is_some_and(|token| token.is_cancelled() || token.time_limit_reached())
                    {
                        return None;
                    }
                    let order = column_order.as_ref()?.before_grouping(
                        lines,
                        &ocr_result.metadata,
                        (ocr_layout_width, ocr_layout_height),
                    )?;
                    ordered_early = true;
                    Some(order)
                };
                let mut assemble = |doc: &crate::types::internal::InternalDocument| {
                    assemble_ocr_page_paragraphs(
                        doc,
                        ocr_layout_height,
                        ocr_scaled_detection.as_ref(),
                        points_per_pixel,
                        page_rotation_degrees,
                        #[cfg(all(
                            feature = "ocr",
                            feature = "layout-detection",
                            feature = "tokio-runtime",
                            not(target_arch = "wasm32")
                        ))]
                        Some(&mut order_lines),
                        #[cfg(all(feature = "ocr", any(not(feature = "tokio-runtime"), target_arch = "wasm32")))]
                        None,
                    )
                };
                // Layout regions and column orders are placed in the page raster, so a page with
                // either keeps it. ~keep
                let turned_frame = (page_turns[page_idx] == 180 && ocr_scaled_detection.is_none())
                    .then_some((ocr_layout_width, ocr_layout_height));
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                let turned_frame = turned_frame.filter(|_| column_order.is_none());
                let mut paragraphs = super::half_turn::paragraphs_read_upright(ocr_doc, turned_frame, assemble);
                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                if ordered_early {
                    let cancel = config.runtime.cancel_token.as_ref();
                    if cancel.is_some_and(|token| token.is_cancelled()) {
                        return Err(crate::XbergError::Cancelled.into());
                    }
                    // Reordering can change list detection, which is a gate for the
                    // document-global pass that rebuilds paragraphs without layout hints.
                    let mut original = assemble_ocr_page_paragraphs(
                        ocr_doc,
                        ocr_layout_height,
                        ocr_scaled_detection.as_ref(),
                        points_per_pixel,
                        page_rotation_degrees,
                        None,
                    );
                    if cancel.is_some_and(|token| token.is_cancelled()) {
                        return Err(crate::XbergError::Cancelled.into());
                    }
                    if cancel.is_some_and(|token| token.time_limit_reached()) {
                        paragraphs = original;
                        super::column_retry::note_deadline(&mut backend_page_warnings, cancel);
                    } else {
                        ordered_layout_pages[page_idx] =
                            original_ocr_layout_blocks_reconstruction(&mut original, config);
                        column_lanes_by_page[page_idx] = column_order.as_mut().and_then(|order| order.lanes.take());
                    }
                    column_order = None;
                }
                append_unrecognized_table_fallback_paragraphs(
                    &mut paragraphs,
                    &recognized_tables.unrecognized_table_text,
                );
                apply_ocr_layout_content_filter(&mut paragraphs, config);
                {
                    let outcome =
                        filter_ocr_paragraphs_by_page_margins(&mut paragraphs, ocr_layout_height as f32, page_margins);
                    margin_filter_complete = !outcome.missing_geometry;
                    // #1574: `page_margins` is now non-zero only when the caller set
                    // `top_margin_fraction`/`bottom_margin_fraction` explicitly (defaults
                    // resolve to 0.0, so this branch cannot fire on a default config). A
                    // successful removal here is therefore the caller's own documented
                    // filter working as configured -- the native-PDF span filter
                    // (`extraction.rs`'s use of the same `PageMarginFractions`) emits no
                    // warning for the identical case, and `diagnostics.rs`'s house rule is
                    // to stay silent for a deliberate, documented filter unless the caller
                    // could plausibly believe the content was extracted. It was not: the
                    // caller asked for it to be removed. `outcome.missing_geometry` (the
                    // capability gap where the filter could NOT run) is the one case that
                    // still warns, below. ~keep
                    if outcome.removed {
                        margin_filtered_content = Some(ocr_paragraphs_plain_text(&paragraphs));
                    }
                }

                #[cfg(all(
                    feature = "ocr",
                    feature = "layout-detection",
                    feature = "tokio-runtime",
                    not(target_arch = "wasm32")
                ))]
                if let Some(order) = column_order
                    && recognized_tables.unrecognized_table_text.is_empty()
                {
                    let cancel = config.runtime.cancel_token.as_ref();
                    let reordered = cancel
                        .is_none_or(|token| !token.is_cancelled() && !token.time_limit_reached())
                        .then(|| {
                            order.reorder(&paragraphs, &ocr_result.metadata, (ocr_layout_width, ocr_layout_height))
                        })
                        .flatten();
                    if cancel.is_some_and(|token| token.is_cancelled()) {
                        return Err(crate::XbergError::Cancelled.into());
                    }
                    if cancel.is_some_and(|token| token.time_limit_reached()) {
                        let mut warnings = Vec::new();
                        super::column_retry::note_deadline(&mut warnings, cancel);
                        crate::core::diagnostics::dedup_extend_warnings(&mut backend_page_warnings, warnings);
                    } else if let Some(reordered) = reordered {
                        paragraphs = reordered;
                    }
                }

                tracing::debug!(
                    page = document_page_number,
                    paragraphs = paragraphs.len(),
                    raw_content_len = ocr_result.content.len(),
                    "OCR page layout classification complete"
                );

                // ~keep Margin filtering uses OCR pixels. Assembly compares paragraph bounds
                // directly with the table bounds, which are already in MediaBox points.
                if let Some(scale) = layout_paragraph_scale {
                    detached_mixed_frame::scale_paragraph_geometry(&mut paragraphs, scale);
                    ocr_page_heights[page_idx] *= scale.1;
                }
                {
                    paragraph_rasters[page_idx] = layout_paragraph_scale
                        .is_none()
                        .then_some((ocr_layout_width, ocr_layout_height));
                    if primary_tables_have_page_boxes
                        && !xobject_trigger.needs_fallback
                        && ocr_scaled_detection.is_none()
                        && layout_paragraph_scale.is_none()
                        && recognition_added_no_table
                    {
                        sideways_table_page_boxes[page_idx] = table_page_box;
                    }
                }
                all_page_paragraphs[page_idx] = Some(paragraphs);
                detached_page_scales[page_idx] = detached_paragraph_scale;
                page_ocr_scales[page_idx] = layout_paragraph_scale.map(|_| (1.0, 1.0)).or_else(|| {
                    run_page_ocr_scale(
                        lazy_pdf_render_state.as_ref(),
                        page_idx,
                        (ocr_render_width, ocr_render_height),
                    )
                });
                pages_text_claimed_by_tables[page_idx] = ocr_doc.ocr_text_claimed_by_tables;
            }

            if capture_rasters {
                let (_, png_arc, w, h) = &encoded_batch[offset];
                let png_bytes = crate::plugins::shared_image_bytes(&png_arc.png_for_output_async().await?);
                captured_rasters.push(build_page_raster_image(document_page_idx, png_bytes, *w, *h));
            }
            let dict_invalid_word_ratio = ocr_result
                .metadata
                .additional
                .get(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY)
                .and_then(|v| v.as_f64());
            let confidence = mean_text_conf_of(&ocr_result.metadata.additional);
            if let Some(summary) = page_ocr_confidence(
                backend_confidence_semantics,
                confidence,
                word_count_of(&ocr_result.metadata.additional).unwrap_or(0),
                &backend_name,
            ) {
                ocr_confidence_by_page.insert(document_page_number, summary);
            }
            if (page_margins.top != 0.0 || page_margins.bottom != 0.0)
                && !margin_filter_complete
                && !ocr_result.content.trim().is_empty()
            {
                crate::core::diagnostics::push_warning_deduped(
                    &mut margin_filter_warnings,
                    ocr_margin_filter_capability_warning(),
                );
            }
            let page_content = margin_filtered_content.unwrap_or(ocr_result.content);
            let acceptance = accept_or_reject_ocr_page(
                document_page_idx,
                page_content,
                &ocr_output_thresholds,
                &mut recognition_noise_warnings,
                dict_invalid_word_ratio,
                backend_confidence_semantics,
                confidence,
            );
            page_texts[page_idx] = acceptance.content;
            rejected_pages[page_idx] = acceptance.discarded;
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            {
                let original = detached_number_source.is_some().then(|| page_texts[page_idx].clone());
                let plan = number_page
                    .plan(
                        super::number_recovery::AcceptedRead {
                            accepted: !acceptance.discarded && acceptance.verdict.is_none(),
                            paragraphs: all_page_paragraphs[page_idx].as_deref(),
                            text: &page_texts[page_idx],
                            warnings: &mut backend_page_warnings,
                        },
                        &collected_tables,
                        &accumulated_formulas,
                    )
                    .await;
                number_recovered_pages[page_idx] = match (plan, all_page_paragraphs[page_idx].as_deref_mut()) {
                    (Some(plan), Some(paragraphs)) => plan.apply(paragraphs, &mut page_texts[page_idx]),
                    _ => false,
                };
                if number_recovered_pages[page_idx] && original.is_some() {
                    number_primary_text = original;
                }
            }

            if let Some(verdict) = acceptance.verdict {
                recognition_noise_verdicts.push(verdict);
            }
            return Ok(Self {
                content,
                images,
                #[cfg(feature = "layout-detection")]
                layout_detections,
                config,
                page_rotation_override,
                skip_document_global_heuristic,
                points_per_pixel_override,
                page_ocr_hints,
                page_index_offset,
                detached_page,
                xobject_document,
                #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
                stored_scan,
                has_stored_scan,
                has_layout_detections,
                resolved_ocr_config,
                ocr_config_owned,
                ocr_output_thresholds,
                backend,
                #[cfg(ocr_native)]
                builtin_tesseract,
                #[cfg(ocr_native)]
                can_retry_orientation,
                can_prove_no_admitted_images,
                no_admitted_images,
                backend_confidence_semantics,
                backend_name,
                backend_confidence_scale,
                orientation_handling,
                page_margins,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                tall_source_unsupported,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                try_tall_source,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                tall_ordered_primary,
                preprocessing_render_dpi,
                capture_rasters,
                lazy_pdf_render_state,
                lazy_pdf_page_count,
                batch_size,
                total_pages,
                progress_total_pages,
                external_image_page_geometry,
                fallback_pdf_state,
                page_reopen,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                leading_khmer_rows,
                page_texts,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                paint_retention,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                background_noise,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                certified_background,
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
                column_lanes_by_page,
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
                retry_texts_outside_tables,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                caption,
                #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
                capture_caption,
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
                conf_sum,
                conf_count,
                ocr_confidence_by_page,
                captured_rasters,
                preprocessing_by_page,
                image_fallback_warnings,
                xobject_recovery_budget,
                page_backend_errors,
                page_failure_warnings,
                pending_page_failure_warnings,
                page_failures,
                pages_with_empty_xobject_retry,
                pages_with_recovered_xobject_payload,
                margin_filter_warnings,
                render_warnings,
                raster_dpis,
                backend_page_warnings,
                recognition_noise_warnings,
                recognition_noise_verdicts,
                #[cfg(feature = "layout-detection")]
                tatr_model,
            });
        }

        #[cfg(not(feature = "layout-detection"))]
        if let Some(ref ocr_doc) = ocr_result.ocr_internal_document {
            let ocr_render_width = encoded_batch[offset].2;
            let ocr_render_height = encoded_batch[offset].3;
            let raster_px = resolved_ocr_layout_dimensions(&ocr_result.metadata, ocr_render_width, ocr_render_height);
            let ocr_layout_height = raster_px.1;
            ocr_page_heights[page_idx] = ocr_layout_height as f32;
            let points_per_pixel = detached_paragraph_scale
                .map(|(_, sy)| sy)
                .or(points_per_pixel_override)
                .unwrap_or_else(|| ocr_points_per_pixel(lazy_pdf_render_state.as_ref(), page_idx, ocr_layout_height));
            // `ocr_doc`'s bbox AND ocr_geometry are both still raw OCR raster pixels here
            // (same pure-OCR-route reasoning as `assemble_ocr_page_paragraphs` above).
            let font_size_scale = crate::pdf::structure::adapters::OcrFontSizeScale::uniform(points_per_pixel);
            let assemble = |doc: &crate::types::internal::InternalDocument| {
                crate::pdf::structure::adapters::ocr_doc_to_paragraphs(doc, ocr_layout_height, font_size_scale)
            };
            let mut paragraphs = super::half_turn::paragraphs_read_upright(
                ocr_doc,
                (page_turns[page_idx] == 180).then_some(raster_px),
                assemble,
            );
            apply_ocr_layout_content_filter(&mut paragraphs, config);
            {
                let outcome =
                    filter_ocr_paragraphs_by_page_margins(&mut paragraphs, ocr_layout_height as f32, page_margins);
                margin_filter_complete = !outcome.missing_geometry;
                if outcome.removed {
                    margin_filtered_content = Some(ocr_paragraphs_plain_text(&paragraphs));
                }
            }
            {
                paragraph_rasters[page_idx] = Some(raster_px);
                // Both boxes come from this read at the same processed resolution.
                // Detached pages and pages with a secondary image read have other frames.
                if primary_tables_have_page_boxes && !xobject_trigger.needs_fallback {
                    sideways_table_page_boxes[page_idx] = table_page_box;
                }
            }
            all_page_paragraphs[page_idx] = Some(paragraphs);
            detached_page_scales[page_idx] = detached_paragraph_scale;
            page_ocr_scales[page_idx] = run_page_ocr_scale(
                lazy_pdf_render_state.as_ref(),
                page_idx,
                (ocr_render_width, ocr_render_height),
            );
            pages_text_claimed_by_tables[page_idx] = ocr_doc.ocr_text_claimed_by_tables;
        }

        let _ = page_idx;
        if capture_rasters {
            let (_, png_arc, w, h) = &encoded_batch[offset];
            let png_bytes = crate::plugins::shared_image_bytes(&png_arc.png_for_output_async().await?);
            captured_rasters.push(build_page_raster_image(document_page_idx, png_bytes, *w, *h));
        }
        let dict_invalid_word_ratio = ocr_result
            .metadata
            .additional
            .get(crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY)
            .and_then(|v| v.as_f64());
        let confidence = mean_text_conf_of(&ocr_result.metadata.additional);
        if let Some(summary) = page_ocr_confidence(
            backend_confidence_semantics,
            confidence,
            word_count_of(&ocr_result.metadata.additional).unwrap_or(0),
            &backend_name,
        ) {
            ocr_confidence_by_page.insert(document_page_number, summary);
        }
        if (page_margins.top != 0.0 || page_margins.bottom != 0.0)
            && !margin_filter_complete
            && !ocr_result.content.trim().is_empty()
        {
            crate::core::diagnostics::push_warning_deduped(
                &mut margin_filter_warnings,
                ocr_margin_filter_capability_warning(),
            );
        }
        let page_content = margin_filtered_content.unwrap_or(ocr_result.content);
        let acceptance = accept_or_reject_ocr_page(
            document_page_idx,
            page_content,
            &ocr_output_thresholds,
            &mut recognition_noise_warnings,
            dict_invalid_word_ratio,
            backend_confidence_semantics,
            confidence,
        );
        page_texts[page_idx] = acceptance.content;
        rejected_pages[page_idx] = acceptance.discarded;
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        {
            let original = detached_number_source.is_some().then(|| page_texts[page_idx].clone());
            let plan = number_page
                .plan(
                    super::number_recovery::AcceptedRead {
                        accepted: !acceptance.discarded && acceptance.verdict.is_none(),
                        paragraphs: all_page_paragraphs[page_idx].as_deref(),
                        text: &page_texts[page_idx],
                        warnings: &mut backend_page_warnings,
                    },
                    &collected_tables,
                    &accumulated_formulas,
                )
                .await;
            number_recovered_pages[page_idx] = match (plan, all_page_paragraphs[page_idx].as_deref_mut()) {
                (Some(plan), Some(paragraphs)) => plan.apply(paragraphs, &mut page_texts[page_idx]),
                _ => false,
            };
            if number_recovered_pages[page_idx] && original.is_some() {
                number_primary_text = original;
            }
        }

        if let Some(verdict) = acceptance.verdict {
            recognition_noise_verdicts.push(verdict);
        }

        Ok(Self {
            content,
            images,
            #[cfg(feature = "layout-detection")]
            layout_detections,
            config,
            page_rotation_override,
            skip_document_global_heuristic,
            points_per_pixel_override,
            page_ocr_hints,
            page_index_offset,
            detached_page,
            xobject_document,
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            stored_scan,
            has_stored_scan,
            has_layout_detections,
            resolved_ocr_config,
            ocr_config_owned,
            ocr_output_thresholds,
            backend,
            #[cfg(ocr_native)]
            builtin_tesseract,
            #[cfg(ocr_native)]
            can_retry_orientation,
            can_prove_no_admitted_images,
            no_admitted_images,
            backend_confidence_semantics,
            backend_name,
            backend_confidence_scale,
            orientation_handling,
            page_margins,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_source_unsupported,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            try_tall_source,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            tall_ordered_primary,
            preprocessing_render_dpi,
            capture_rasters,
            lazy_pdf_render_state,
            lazy_pdf_page_count,
            batch_size,
            total_pages,
            progress_total_pages,
            external_image_page_geometry,
            fallback_pdf_state,
            page_reopen,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            leading_khmer_rows,
            page_texts,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            paint_retention,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            background_noise,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            certified_background,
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
            column_lanes_by_page,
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
            retry_texts_outside_tables,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            caption,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            capture_caption,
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
            conf_sum,
            conf_count,
            ocr_confidence_by_page,
            captured_rasters,
            preprocessing_by_page,
            image_fallback_warnings,
            xobject_recovery_budget,
            page_backend_errors,
            page_failure_warnings,
            pending_page_failure_warnings,
            page_failures,
            pages_with_empty_xobject_retry,
            pages_with_recovered_xobject_payload,
            margin_filter_warnings,
            render_warnings,
            raster_dpis,
            backend_page_warnings,
            recognition_noise_warnings,
            recognition_noise_verdicts,
            #[cfg(feature = "layout-detection")]
            tatr_model,
        })
    }
}

struct PrimaryTableFrame<'a> {
    render_raster: (u32, u32),
    layout_page_points: Option<(f32, f32)>,
    native_render: Option<&'a rendering::FullPdfRenderState>,
    page_idx: usize,
    page_index_offset: usize,
    document_page_number: u32,
    detached_page: Option<DetachedOcrPage<'a>>,
    has_xobject_document: bool,
    tables_in_render: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    tall_source_used: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    uses_detached_frame: bool,
}

struct PrimaryTableSetup {
    detached_paragraph_scale: Option<(f32, f32)>,
    table_page_box: Option<PageBoxPt>,
    #[cfg(feature = "pdf")]
    primary_tables_have_page_boxes: bool,
}

/// Place and collect tables from the primary read before recovery can add its own.
fn prepare_primary_tables(
    ocr_result: &mut crate::types::ExtractedDocument,
    collected_tables: &mut Vec<crate::types::Table>,
    frame: PrimaryTableFrame<'_>,
) -> PrimaryTableSetup {
    // An upright, scale-only stock table is kept by implicit orientation selection.
    // Preserve its source dimensions for paragraphs while putting the table in the detached owner's render frame.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let detached_paragraph_scale = if frame.uses_detached_frame
        && !frame.tall_source_used
        && detached_mixed_frame::stock_mixed_read(ocr_result)
        && let Some(source) = frame.detached_page
    {
        detached_mixed_frame::place_table_in_render(
            ocr_result,
            frame.render_raster,
            page_dimensions_pt(source.document, frame.page_index_offset + frame.page_idx),
        )
    } else {
        None
    };
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32"))))]
    let detached_paragraph_scale: Option<(f32, f32)> = None;
    let tables_in_render = frame.tables_in_render || detached_paragraph_scale.is_some();
    let mut backend_tables = crate::types::tables::into_owned_tables(std::mem::take(&mut ocr_result.tables));
    for table in &mut backend_tables {
        table.page_number = frame.document_page_number;
    }
    if frame.has_xobject_document && !tables_in_render {
        // ~keep The detached page owner scales table rectangles from the render raster
        // (`build_pipeline_ocr_page_document`), but recognition may have read a resampled
        // image (GH#1895): bring the rectangles from that frame to the render's.
        let render = frame.render_raster;
        let processed = resolved_ocr_layout_dimensions(&ocr_result.metadata, render.0, render.1);
        detached_mixed_frame::scale_tables_into_render(&mut backend_tables, processed, render);
    }
    let table_page_box = if let Some((pdf, _, _)) = frame.native_render {
        Some(PageBoxPt::from_pdf(pdf, frame.page_idx))
    } else {
        frame.layout_page_points.map(PageBoxPt::from_size)
    };
    if let Some(page_box) = table_page_box {
        // ~keep A backend table's rect is in the pixel space the backend OCR'd, which
        // preprocessing may have resized away from the render raster -- Tesseract
        // normalizes to `target_dpi` by default. Passing the render dims here scaled
        // every TSV table's page-space bbox by the processed/render ratio, while the
        // formula bbox path already resolved the same dims from metadata
        // (xberg-io/xberg#1813).
        let (table_px_width, table_px_height) =
            resolved_ocr_layout_dimensions(&ocr_result.metadata, frame.render_raster.0, frame.render_raster.1);
        rescale_ocr_bboxes_to_page_box(None, &mut backend_tables, table_px_width, table_px_height, page_box);
    }
    #[cfg(feature = "pdf")]
    let primary_tables_have_page_boxes = !backend_tables.is_empty()
        && table_page_box.is_some()
        && frame.page_index_offset == 0
        && frame.detached_page.is_none()
        && !frame.has_xobject_document
        && frame.native_render.is_some();
    collected_tables.append(&mut backend_tables);

    PrimaryTableSetup {
        detached_paragraph_scale,
        table_page_box,
        #[cfg(feature = "pdf")]
        primary_tables_have_page_boxes,
    }
}

enum EmbeddedImageReadPlan {
    Replace(EmbeddedImageReadReplacement),
    KeepPrimaryWithTables(String),
    KeepPrimary,
}

impl EmbeddedImageReadPlan {
    fn plan(
        primary_text: &str,
        retry: EmbeddedImageReadReplacement,
        recovered_tables: bool,
        read_is_noise: bool,
    ) -> Self {
        if !read_is_noise && should_adopt_xobject_retry_text(primary_text, &retry.text) {
            Self::Replace(retry)
        } else if recovered_tables {
            Self::KeepPrimaryWithTables(retry.text_outside_tables)
        } else {
            Self::KeepPrimary
        }
    }
}

struct EmbeddedImageReadReplacement {
    text: String,
    text_outside_tables: String,
    document: Option<crate::types::internal::InternalDocument>,
}

impl EmbeddedImageReadReplacement {
    fn apply(
        self,
        read: &mut crate::types::ExtractedDocument,
        retry_text_outside_tables: &mut Option<String>,
        public_pages: &mut ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
        page_number: u32,
        tables: &mut Vec<crate::types::Table>,
    ) {
        read.content = self.text;
        *retry_text_outside_tables = Some(self.text_outside_tables);
        if let Some(document) = self.document {
            // The parsed page already carries the recovered tables (#2014).
            tables.clear();
            public_pages.insert(page_number, document);
        } else {
            // A parsed document from the primary read no longer describes the page.
            public_pages.remove(&page_number);
        }
        // Structure and confidence from the replaced read do not describe the adopted text.
        read.ocr_internal_document = None;
        read.ocr_elements = Vec::new();
        for key in [
            "mean_text_conf",
            "word_count",
            crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
        ] {
            read.metadata.additional.remove(key);
        }
    }
}

#[cfg(test)]
mod embedded_image_read_tests {
    use super::*;

    #[test]
    fn replacement_swaps_page_structure_and_drops_primary_read_evidence() {
        for has_parsed_retry in [false, true] {
            let page_number = 3;
            let evidence_keys = [
                "mean_text_conf",
                "word_count",
                crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY,
            ];
            let primary_doc = xobject_recovery_page_document(None, "old page", page_number);
            let mut read = crate::types::ExtractedDocument {
                content: "old page".into(),
                ocr_internal_document: Some(primary_doc.clone()),
                ocr_elements: vec![crate::types::OcrElement::default()],
                ..Default::default()
            };
            for key in evidence_keys {
                read.metadata.additional.insert(key.into(), 1.into());
            }
            read.metadata.additional.insert("other".into(), 2.into());
            let mut public_pages = ahash::AHashMap::from([(page_number, primary_doc)]);
            let mut table_text = None;
            let mut tables = vec![crate::types::Table::default()];
            let plan = EmbeddedImageReadPlan::plan(
                &read.content,
                EmbeddedImageReadReplacement {
                    text: "recovered page text".into(),
                    text_outside_tables: "recovered text".into(),
                    document: has_parsed_retry.then(|| {
                        let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
                        builder.push_heading(2, "recovered page", None, None);
                        builder.push_table_from_cells(&[vec!["cell".to_owned()]], None, None);
                        xobject_recovery_page_document(Some(builder.build()), "recovered text", page_number)
                    }),
                },
                true,
                false,
            );
            let EmbeddedImageReadPlan::Replace(replacement) = plan else {
                panic!("the longer non-noise read must replace the primary read");
            };
            replacement.apply(&mut read, &mut table_text, &mut public_pages, page_number, &mut tables);
            assert_eq!(read.content, "recovered page text");
            assert_eq!(table_text.as_deref(), Some("recovered text"));
            assert!(read.ocr_internal_document.is_none());
            assert!(read.ocr_elements.is_empty());
            assert!(
                evidence_keys
                    .iter()
                    .all(|key| !read.metadata.additional.contains_key(*key))
            );
            assert_eq!(read.metadata.additional.get("other"), Some(&serde_json::json!(2)));
            assert_eq!(
                public_pages.get(&page_number).map(|doc| doc.elements[0].text.as_str()),
                has_parsed_retry.then_some("recovered page")
            );
            if let Some(doc) = public_pages.get(&page_number) {
                assert_eq!(doc.tables.len(), 1);
                assert!(tables.is_empty());
            } else {
                assert_eq!(tables.len(), 1);
            }
        }
    }

    #[test]
    fn noisy_or_empty_retries_keep_primary_text_and_can_keep_tables() {
        for (retry_text, is_noise) in [("", false), ("a longer but noisy retry", true)] {
            for recovered_tables in [false, true] {
                let plan = EmbeddedImageReadPlan::plan(
                    "primary",
                    EmbeddedImageReadReplacement {
                        text: retry_text.into(),
                        text_outside_tables: "outside tables".into(),
                        document: None,
                    },
                    recovered_tables,
                    is_noise,
                );
                match plan {
                    EmbeddedImageReadPlan::KeepPrimaryWithTables(text) if recovered_tables => {
                        assert_eq!(text, "outside tables");
                    }
                    EmbeddedImageReadPlan::KeepPrimary if !recovered_tables => {}
                    _ => panic!("a rejected retry must not replace the primary read"),
                }
            }
        }
    }
}
