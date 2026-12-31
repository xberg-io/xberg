//! OCR pipeline stage execution and result selection.

use super::*;

#[cfg(feature = "ocr-pipeline")]
pub(super) async fn run_pipeline_stage_loop<'a>(
    plan: &PipelineStagePlan<'a, '_>,
    state: &mut PipelineStageState<'a>,
    stage_page_failures: &mut Vec<crate::types::OcrPageFailure>,
) -> OcrRunResult<Option<OcrPipelineOutput>> {
    let inputs = plan.inputs;
    let config = plan.config;
    let pipeline = plan.pipeline;
    let ocr_config = plan.ocr_config;
    let available_stages = plan.available_stages;
    let first_requested_backend = plan.first_requested_backend;
    let sparse_trial = plan.sparse_trial;
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let stop_token = plan.stop_token;
    for (stage_position, stage) in available_stages.iter().enumerate() {
        // Past the time limit a later stage could not read any page. The deadline can pass before
        // the timeout wrapper has asked for the stop. ~keep
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if stop_token.is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
            && (state.best_result.is_some()
                || state
                    .stage_failures
                    .iter()
                    .any(|(_, error)| matches!(error, crate::XbergError::Timeout { .. })))
        {
            if state.best_result.is_some() {
                let skipped = available_stages[stage_position..].iter();
                state
                    .stages_lost_to_limit
                    .extend(skipped.map(|stage| stage.backend.as_str()));
            }
            break;
        }
        let first_requested =
            super::super::vlm_escalation::is_first_requested(stage_position, &stage.backend, first_requested_backend);
        if let Err(skip) = super::super::vlm_escalation::admit_stage(
            config.runtime.vlm_escalation_budget.as_deref(),
            first_requested,
            &stage.backend,
            || stage_run_pages(inputs, config),
        ) {
            tracing::debug!(
                backend = %stage.backend,
                page = inputs.page_index_offset + 1,
                "Pipeline: VLM escalation skipped, per-document page limit reached"
            );
            state.escalation_skips.push(skip);
            continue;
        }
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        if sparse_trial
            && (!plan.automatic_paddle
                || !crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::TESSERACT))
        {
            return Err(sparse_glyph_read::declined());
        }
        let mut stage_ocr = ocr_config.clone();
        super::super::stage_model_inputs::StageModelInputs::new(ocr_config, stage).apply_to(&mut stage_ocr);
        if stage.paddle_ocr_settings.is_some() {
            stage_ocr.paddle_ocr_settings = stage.paddle_ocr_settings.clone();
        }
        stage_ocr.quality_thresholds = Some(pipeline.quality_thresholds.clone());
        stage_ocr.vlm_config = if crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::VLM) {
            stage.vlm_config.clone().or_else(|| ocr_config.vlm_config.clone())
        } else {
            stage.vlm_config.clone()
        };
        stage_ocr.backend_options = stage.backend_options.clone();
        stage_ocr.republish_call_hints(config.plugins());
        default_vlm_output_format(&mut stage_ocr, &stage.backend, config);
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        let stage_ocr = sparse_glyph_read::ocr_config(stage_ocr, sparse_trial);

        let stage_config = ExtractionConfig {
            ocr: Some(stage_ocr),
            ..config.clone()
        };
        let is_preferred_recovery_stage = state.preferred_recovery_config.is_none();
        if is_preferred_recovery_stage {
            state.preferred_recovery_config = Some(pre_page_ocr_config(&stage_config).into_owned());
        }

        tracing::debug!(
            backend = %stage.backend,
            priority = stage.priority,
            "Pipeline: trying OCR backend"
        );

        let page_ocr_hints = inputs.page_ocr_hints.clone();
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let page_ocr_hints = page_ocr_hints.map(|mut hints| {
            if !plan.automatic_paddle
                || !crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::TESSERACT)
            {
                hints.number_source = None;
            }
            hints
        });
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let unread_before = stop_token.and_then(crate::cancellation::CancellationToken::first_unread_page);
        let result = Box::pin(extract_with_ocr_for_page(
            inputs.content,
            inputs.images,
            #[cfg(feature = "layout-detection")]
            inputs.layout_detections,
            &stage_config,
            inputs.path,
            inputs.page_rotation_degrees,
            inputs.skip_document_global_heuristic,
            inputs.points_per_pixel_override,
            page_ocr_hints,
            inputs.page_index_offset,
            inputs.detached_page,
        ))
        .await;

        match result {
            Ok(output) => {
                if let Some(output) = select_pipeline_stage(
                    plan,
                    state,
                    stage_position,
                    output,
                    stage_page_failures,
                    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
                    unread_before,
                )? {
                    return Ok(Some(output));
                }
            }
            Err(failed_stage) => {
                if sparse_trial
                    || matches!(failed_stage.error, crate::XbergError::Cancelled)
                    || crate::extraction::derive::is_invalid_public_ocr_document(&failed_stage.error)
                {
                    return Err(failed_stage);
                }
                #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
                if state.best_result.is_some()
                    && matches!(failed_stage.error, crate::XbergError::Timeout { .. })
                    && let Some(token) = stop_token.filter(|token| token.time_limit_reached())
                {
                    token.restore_first_unread_page(unread_before);
                    state.stages_lost_to_limit.push(&stage.backend);
                    continue;
                }
                if is_preferred_recovery_stage {
                    state.preferred_recovery_budget_refused =
                        render_refused_by_source_image_budget(&failed_stage.error);
                }
                tracing::warn!(
                    backend = %stage.backend,
                    error = %failed_stage.error.pdf_ocr_trace_category(),
                    "Pipeline: backend failed, trying next"
                );
                stock_stage_receipt(&stage.backend, "error", false, 0, failed_stage.page_failures.len());
                state.stage_failures.push((stage.backend.clone(), failed_stage.error));
                state.unrecovered_glyphs_on_page_one = state
                    .unrecovered_glyphs_on_page_one
                    .max(failed_stage.unrecovered_glyphs_on_page_one);
                merge_ocr_page_failures(stage_page_failures, failed_stage.page_failures);
            }
        }
    }

    Ok(None)
}

#[cfg(feature = "ocr-pipeline")]
fn select_pipeline_stage<'a>(
    plan: &PipelineStagePlan<'a, '_>,
    state: &mut PipelineStageState<'a>,
    stage_position: usize,
    output: page_ocr::PageOcrOutput,
    stage_page_failures: &mut Vec<crate::types::OcrPageFailure>,
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))] unread_before: Option<u32>,
) -> OcrRunResult<Option<OcrPipelineOutput>> {
    let inputs = plan.inputs;
    let config = plan.config;
    let pipeline = plan.pipeline;
    let available_stages = plan.available_stages;
    let stage = &available_stages[stage_position];
    let automatic_paddle = plan.automatic_paddle;
    let sparse_trial = plan.sparse_trial;
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let stop_token = plan.stop_token;
    let PipelineStageState {
        selection,
        run_layers,
        band_kept,
        unavailable_backends,
        best_result,
        accumulated_usage,
        stage_failures,
        escalation_skips,
        #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
        stages_lost_to_limit,
        ..
    } = state;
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
        &pipeline.quality_thresholds,
    );
    let score = pipeline_stage_score(text_score, mean_conf);

    tracing::debug!(
        backend = %stage.backend,
        score,
        text_score,
        mean_text_conf = ?mean_conf,
        threshold = pipeline.quality_thresholds.pipeline_min_quality,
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

    accumulated_usage.extend(stage_llm_usage);
    // A stage the time limit cut short does not compete with a fuller earlier one,
    // and leaves no unread-page records on the result. ~keep
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if let Some(token) = stop_token
        && let Some((earlier_text, _, _, _, earlier_doc, ..)) = best_result.as_ref()
        && earlier_stage_covers_cut_stage(earlier_text, earlier_doc.as_ref(), stage_doc.as_ref())
    {
        token.restore_first_unread_page(unread_before);
        stages_lost_to_limit.push(&stage.backend);
        return Ok(None);
    }
    if let Some(stage_doc) = stage_doc.as_ref() {
        merge_ocr_page_failures(stage_page_failures, stage_doc.ocr_page_failures.clone());
    }

    let skip_automatic_paddle = automatic_paddle
        && read_evidence.no_admitted_images
        && text.trim().is_empty()
        && stage_page_texts.iter().all(|text| text.trim().is_empty())
        && stage_tables.is_empty()
        && stage_ocr_elements.is_empty()
        && stage_formulas.is_empty()
        && stage_doc.as_ref().is_none_or(|doc| doc.ocr_page_failures.is_empty())
        && can_skip_blank_automatic_paddle_raster(config.plugins(), inputs.images);
    if skip_automatic_paddle
        && config
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    {
        return Err(crate::XbergError::Cancelled.into());
    }

    let discarded_count = stage_recognition_noise_verdicts.iter().filter(|v| v.discarded).count();
    let failure_count = stage_doc.as_ref().map_or(0, |doc| doc.ocr_page_failures.len());
    let stage_empty = text.trim().is_empty();
    stock_stage_receipt(&stage.backend, "read", stage_empty, discarded_count, failure_count);
    let selected_read_evidence = if automatic_paddle && read_evidence.original_tesseract_raster {
        read_evidence
    } else {
        OcrReadEvidence {
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            matched_layer_occurrences: read_evidence.matched_layer_occurrences,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            number_primary_text: read_evidence.number_primary_text,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            hidden_layer_alignment: read_evidence.hidden_layer_alignment,
            retained_hocr_read: read_evidence.retained_hocr_read,
            #[cfg(all(test, feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            region_replay_raster: read_evidence.region_replay_raster,
            band_redrawn_rows: read_evidence.band_redrawn_rows,
            discarded_visible_native_page: read_evidence.discarded_visible_native_page,
            ..Default::default()
        }
    };
    #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
    if sparse_trial && (score < pipeline.quality_thresholds.pipeline_min_quality || text.trim().is_empty()) {
        return Err(sparse_glyph_read::declined());
    }
    // A standalone picture whose local read is itself suspected recognition noise (low
    // calibrated confidence or fragmented output) must not satisfy an OnLowQuality gate on
    // the blended text score alone: that score still rewards long-looking garbage tokens, so
    // a degraded photo would skip the explicitly configured VLM fallback it asked for.
    // Defer this read to the later VLM stage instead of accepting it early. Scoped to the
    // standalone-image route (PDF pages keep their calibrated stage selection) and to
    // pipelines that actually carry a later VLM stage.
    let later_vlm_stage = available_stages
        .iter()
        .skip(stage_position + 1)
        .any(|later| crate::plugins::registry::ocr_backend_answers_in_markdown(&later.backend));
    let later_vlm_is_fallback = inputs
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
            threshold = pipeline.quality_thresholds.pipeline_min_quality,
            empty = text.trim().is_empty(),
            "Pipeline: deferring a suspected-noise or empty standalone image read to the later VLM stage"
        );
    }
    if (score >= pipeline.quality_thresholds.pipeline_min_quality && !defer_standalone_read)
        || (skip_automatic_paddle && !sparse_trial)
    {
        let title_probe = (std::env::var_os("XBERG_PROOF_5989_STOCK").is_some()
            && crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::PADDLE_OCR))
        .then(|| {
            let offered_rows = run_layers.as_ref().map_or(0, |layers| {
                layers
                    .values()
                    .flat_map(|layer| layer.lines())
                    .filter(|line| !line.trim().is_empty())
                    .count()
            });
            let title_rows = text.lines().filter(|line| line.trim() == "SECTION TITLE").count();
            (text.trim() == "SECTION TITLE", title_rows, offered_rows)
        });
        let (text, stage_page_texts, stage_doc) = with_run_layers_first(
            run_layers.take(),
            RunLayerSources {
                verdicts: &stage_recognition_noise_verdicts,
                page_index_offset: inputs.page_index_offset,
                content: inputs.content,
                raw_page_paragraphs: &stage_raw_paragraphs,
                band_kept,
                band_redrawn: &selected_read_evidence.band_redrawn_rows,
            },
            text,
            stage_page_texts,
            stage_doc,
            config,
        )?;
        if let Some((before, title_rows_before, offered_rows)) = title_probe {
            let after = text.trim() == "SECTION TITLE";
            let title_rows_after = text.lines().filter(|line| line.trim() == "SECTION TITLE").count();
            let introduced_title_rows = title_rows_after.saturating_sub(title_rows_before);
            eprintln!(
                "proof5989 paddle_title before={before} after={after} offered_native_rows={offered_rows} introduced_title_rows={introduced_title_rows}"
            );
        }
        super::super::super::ensure_pdf_not_cancelled(config)?;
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
            unavailable_backends,
            stage_failures,
            escalation_skips,
        );
        stock_stage_receipt(&stage.backend, "accepted", stage_empty, discarded_count, failure_count);
        return Ok(Some((
            text,
            stage_tables,
            stage_ocr_elements,
            stage_doc,
            std::mem::take(accumulated_usage),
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
    let best_score = best_result.as_ref().map(|(_, best_score, ..)| *best_score);
    let best_text = best_result.as_ref().map(|(text, ..)| text.as_str());
    if should_replace_best_effort_result(
        *selection,
        best_score,
        best_text,
        &text,
        score,
        &pipeline.quality_thresholds,
    ) {
        stock_stage_receipt(&stage.backend, "best", stage_empty, discarded_count, failure_count);
        *best_result = Some((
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

fn stock_stage_receipt(backend: &str, phase: &str, empty: bool, discarded: usize, failures: usize) {
    if std::env::var_os("XBERG_PROOF_5989_STOCK").is_none() {
        return;
    }
    use crate::plugins::registry::{PADDLE_OCR, TESSERACT, backend_is};
    let backend = if backend_is(backend, TESSERACT) {
        "tesseract"
    } else if backend_is(backend, PADDLE_OCR) {
        "paddle"
    } else {
        "other"
    };
    eprintln!(
        "proof5989 stage backend={backend} phase={phase} empty={empty} discarded={discarded} failures={failures}"
    );
}
