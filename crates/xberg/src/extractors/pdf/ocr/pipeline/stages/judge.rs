//! Judging what one stage produced.

use super::*;

/// The stage being judged.
pub(super) struct StageAttempt<'a> {
    pub(super) stage: &'a crate::core::config::OcrPipelineStage,
    pub(super) position: usize,
    #[cfg(feature = "pdf")]
    pub(super) is_preferred_recovery_stage: bool,
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) unread_before: Option<u32>,
}

impl PipelineRunState {
    /// Score what a stage read. Returns the run's result when the stage clears the accept
    /// threshold, else keeps the stage if the pipeline's selection policy prefers it.
    pub(super) fn judge_stage(
        &mut self,
        run: &PipelineRun<'_>,
        attempt: StageAttempt<'_>,
        output: page_ocr::PageOcrOutput,
        stage_page_failures: &mut Vec<crate::types::OcrPageFailure>,
    ) -> OcrRunResult<Option<OcrPipelineOutput>> {
        let stage = attempt.stage;
        let stage_position = attempt.position;
        let (
            text,
            mean_conf,
            stage_tables,
            stage_ocr_elements,
            stage_doc,
            stage_llm_usage,
            stage_page_texts,
            stage_rasters,
            stage_formulas,
            stage_raw_paragraphs,
            stage_preprocessing,
            stage_ocr_confidence,
            stage_recognition_noise_verdicts,
            read_evidence,
        ) = output;
        // Scored before pruning, so symbol-noise pruning never changes stage selection.
        let text_score = compute_quality_score(
            read_evidence.unpruned_text.as_deref().unwrap_or(&text),
            &run.pipeline.quality_thresholds,
        );
        let score = pipeline_stage_score(text_score, mean_conf);

        tracing::debug!(
            backend = %stage.backend,
            score,
            text_score,
            mean_text_conf = ?mean_conf,
            threshold = run.pipeline.quality_thresholds.pipeline_min_quality,
            "Pipeline: backend produced result"
        );

        // Logged for observability and consulted below only on the standalone-image route
        // to defer a suspected-noise local read to an explicitly configured later VLM stage;
        // PDF page early acceptance keeps its calibrated stage selection. ~keep
        for verdict in &stage_recognition_noise_verdicts {
            tracing::debug!(
                backend = %stage.backend,
                page = verdict.page_index + 1,
                fragmented_word_ratio = verdict.fragmented_word_ratio,
                word_count = verdict.word_count,
                mean_confidence = verdict.mean_confidence,
                low_confidence = verdict.low_confidence,
                fragmented_noise = verdict.fragmented_noise,
                dictionary_noise = verdict.dictionary_noise,
                dict_invalid_word_ratio = verdict.dict_invalid_word_ratio,
                discarded = verdict.discarded,
                "Pipeline: OCR recognition-noise verdict in scope at accept decision"
            );
        }

        self.accumulated_usage.extend(stage_llm_usage);
        // A stage the time limit cut short does not compete with a fuller earlier one,
        // and leaves no unread-page records on the result. ~keep
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if let Some(token) = run.stop_token
            && let Some((earlier_text, _, _, _, earlier_doc, ..)) = self.best_result.as_ref()
            && earlier_stage_covers_cut_stage(earlier_text, earlier_doc.as_ref(), stage_doc.as_ref())
        {
            token.restore_first_unread_page(attempt.unread_before);
            self.stages_lost_to_limit.push(stage.backend.clone());
            return Ok(None);
        }
        if let Some(stage_doc) = stage_doc.as_ref() {
            merge_ocr_page_failures(stage_page_failures, stage_doc.ocr_page_failures.clone());
        }

        let skip_automatic_paddle = run.automatic_paddle
            && read_evidence.no_admitted_images
            && text.trim().is_empty()
            && stage_page_texts.iter().all(|text| text.trim().is_empty())
            && stage_tables.is_empty()
            && stage_ocr_elements.is_empty()
            && stage_formulas.is_empty()
            && stage_doc.as_ref().is_none_or(|doc| doc.ocr_page_failures.is_empty())
            && can_skip_blank_automatic_paddle_raster(run.config.plugins(), run.inputs.images);
        if skip_automatic_paddle
            && run
                .config
                .runtime
                .cancel_token
                .as_ref()
                .is_some_and(|token| token.is_cancelled())
        {
            return Err(crate::XbergError::Cancelled.into());
        }

        let selected_read_evidence = select_read_evidence(run.automatic_paddle, read_evidence);
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        if run.sparse_trial && (score < run.pipeline.quality_thresholds.pipeline_min_quality || text.trim().is_empty())
        {
            return Err(sparse_glyph_read::declined());
        }
        // A standalone picture whose local read is itself suspected recognition noise (low
        // calibrated confidence or fragmented output) must not satisfy an OnLowQuality gate on
        // the blended text score alone: that score still rewards long-looking garbage tokens, so
        // a degraded photo would skip the explicitly configured VLM fallback it asked for.
        // Defer this read to the later VLM stage instead of accepting it early. Scoped to the
        // standalone-image route (PDF pages keep their calibrated stage selection) and to
        // pipelines that actually carry a later VLM stage.
        let later_vlm_stage = run
            .available_stages
            .iter()
            .skip(stage_position + 1)
            .any(|later| crate::plugins::registry::ocr_backend_answers_in_markdown(&later.backend));
        let later_vlm_is_fallback = run
            .inputs
            .page_ocr_hints
            .as_ref()
            .is_some_and(|hints| hints.standalone_image)
            && later_vlm_stage
            && !crate::plugins::registry::ocr_backend_answers_in_markdown(&stage.backend);
        // Defer low-confidence/fragmented reads whatever the noise verdict's `discarded`
        // flag says, and defer an empty local read too: a discarded page's text is empty,
        // so without this a zero quality threshold would satisfy the gate and return it
        // instead of trying the configured VLM stage.
        let defer_standalone_read = later_vlm_is_fallback
            && (text.trim().is_empty()
                || stage_recognition_noise_verdicts
                    .iter()
                    .any(|verdict| verdict.low_confidence || verdict.fragmented_noise));
        if defer_standalone_read {
            tracing::debug!(
                backend = %stage.backend,
                score,
                threshold = run.pipeline.quality_thresholds.pipeline_min_quality,
                empty = text.trim().is_empty(),
                "Pipeline: deferring a suspected-noise or empty standalone image read to the later VLM stage"
            );
        }
        if (score >= run.pipeline.quality_thresholds.pipeline_min_quality && !defer_standalone_read)
            || (skip_automatic_paddle && !run.sparse_trial)
        {
            let (text, stage_page_texts, stage_doc) = with_run_layers_first(
                run.run_layers.clone(),
                RunLayerSources {
                    verdicts: &stage_recognition_noise_verdicts,
                    page_index_offset: run.inputs.page_index_offset,
                    content: run.inputs.content,
                    raw_page_paragraphs: &stage_raw_paragraphs,
                    band_kept: &run.band_kept,
                    band_redrawn: &selected_read_evidence.band_redrawn_rows,
                },
                text,
                stage_page_texts,
                stage_doc,
                run.config,
            )?;
            crate::extractors::pdf::ensure_pdf_not_cancelled(run.config)?;
            if let Some(read) = selected_read_evidence.retained_hocr_read.as_ref() {
                tracing::trace!(
                    occurrences = read.occurrences.len(),
                    page_matches = matches!(stage_page_texts.as_slice(), [page] if page == &read.transcript),
                    document_matches = text == read.transcript,
                    "selected hOCR region proof carried to rendering"
                );
            }
            // ~keep Attach prior-stage diagnostics before this accepted-stage early
            // return; otherwise successful fallback silently erases why it ran.
            let stage_doc = attach_ocr_pipeline_stage_warnings(
                stage_doc,
                &text,
                &run.unavailable_backends,
                &self.stage_failures,
                &self.escalation_skips,
            );
            return Ok(Some((
                text,
                stage_tables,
                stage_ocr_elements,
                stage_doc,
                std::mem::take(&mut self.accumulated_usage),
                stage_page_texts,
                stage_rasters,
                stage_formulas,
                stage_raw_paragraphs,
                stage_preprocessing,
                stage_ocr_confidence,
                stage_recognition_noise_verdicts,
                selected_read_evidence,
            )));
        }

        // Selection policy decides which stage's result to keep once no stage has
        // cleared the accept threshold (see `should_replace_best_effort_result`).
        // `HighestScore` (explicit / classical auto-fallback pipelines) keeps the
        // original strict quality-max behavior. `PreferLastNonEmpty`
        // (`vlm_fallback`-synthesised pipelines) prefers the deepest non-empty
        // fallback instead: stages run in priority order (primary first), so a
        // later non-empty result was invoked precisely because the higher-priority
        // stages were inadequate, and a correctness-blind score-max heuristic can
        // otherwise pin selection to an inadequate primary (e.g. merged-word
        // tesseract text scoring above a correct VLM transcription), discarding the
        // very fallback the pipeline ran (#1341). An empty fallback never
        // overwrites, so the earlier text is still kept in that case -- nor does a
        // non-empty one that is a materially worse replacement for an already-dense
        // incumbent (F46).
        let best_score = self.best_result.as_ref().map(|(_, best_score, ..)| *best_score);
        let best_text = self.best_result.as_ref().map(|(text, ..)| text.as_str());
        if should_replace_best_effort_result(
            run.selection,
            best_score,
            best_text,
            &text,
            score,
            &run.pipeline.quality_thresholds,
        ) {
            self.best_result = Some((
                text,
                score,
                stage_tables,
                stage_ocr_elements,
                stage_doc,
                stage_page_texts,
                stage_rasters,
                stage_formulas,
                stage_raw_paragraphs,
                stage_preprocessing,
                stage_ocr_confidence,
                stage_recognition_noise_verdicts,
                selected_read_evidence,
            ));
        }
        Ok(None)
    }

    /// Record why a stage failed, or end the run for an error no later stage can answer.
    pub(super) fn record_stage_failure(
        &mut self,
        run: &PipelineRun<'_>,
        attempt: StageAttempt<'_>,
        failed_stage: FailedOcrRun,
        stage_page_failures: &mut Vec<crate::types::OcrPageFailure>,
    ) -> OcrRunResult<()> {
        let stage = attempt.stage;
        if run.sparse_trial
            || matches!(failed_stage.error, crate::XbergError::Cancelled)
            || crate::extraction::derive::is_invalid_public_ocr_document(&failed_stage.error)
        {
            return Err(failed_stage);
        }
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if self.best_result.is_some()
            && matches!(failed_stage.error, crate::XbergError::Timeout { .. })
            && let Some(token) = run.stop_token.filter(|token| token.time_limit_reached())
        {
            token.restore_first_unread_page(attempt.unread_before);
            self.stages_lost_to_limit.push(stage.backend.clone());
            return Ok(());
        }
        #[cfg(feature = "pdf")]
        if attempt.is_preferred_recovery_stage {
            self.preferred_recovery_budget_refused = render_refused_by_source_image_budget(&failed_stage.error);
        }
        tracing::warn!(
            backend = %stage.backend,
            error = %failed_stage.error.pdf_ocr_trace_category(),
            "Pipeline: backend failed, trying next"
        );
        self.stage_failures.push((stage.backend.clone(), failed_stage.error));
        self.unrecovered_glyphs_on_page_one = self
            .unrecovered_glyphs_on_page_one
            .max(failed_stage.unrecovered_glyphs_on_page_one);
        merge_ocr_page_failures(stage_page_failures, failed_stage.page_failures);
        Ok(())
    }
}

/// The evidence the run keeps for a stage: all of it for the automatic Tesseract read of the
/// original raster, else only what later passes may use.
fn select_read_evidence(automatic_paddle: bool, read_evidence: OcrReadEvidence) -> OcrReadEvidence {
    if automatic_paddle && read_evidence.original_tesseract_raster {
        read_evidence
    } else {
        OcrReadEvidence {
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            matched_layer_occurrences: read_evidence.matched_layer_occurrences,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_primary_text: read_evidence.number_primary_text,
            #[cfg(all(feature = "pdf", feature = "ocr", not(target_arch = "wasm32")))]
            hidden_layer_alignment: read_evidence.hidden_layer_alignment,
            retained_hocr_read: read_evidence.retained_hocr_read,
            #[cfg(all(
                test,
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            region_replay_raster: read_evidence.region_replay_raster,
            band_redrawn_rows: read_evidence.band_redrawn_rows,
            ..Default::default()
        }
    }
}
