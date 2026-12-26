//! The result of a run in which no stage was accepted.

use super::*;

/// No stage cleared the accept threshold: return the one the selection policy kept, saying so.
pub(super) fn best_effort_output(
    run: PipelineRun<'_>,
    state: PipelineRunState,
    best: BestStage,
) -> OcrRunResult<OcrPipelineOutput> {
    let (
        text,
        score,
        tables,
        elements,
        doc,
        page_texts,
        rasters,
        formulas,
        raw_page_paragraphs,
        preprocessing,
        ocr_confidence,
        noise_verdicts,
        read_evidence,
    ) = best;
    let (text, page_texts, doc) = with_run_layers_first(
        run.run_layers,
        RunLayerSources {
            verdicts: &noise_verdicts,
            page_index_offset: run.inputs.page_index_offset,
            content: run.inputs.content,
            raw_page_paragraphs: &raw_page_paragraphs,
            band_kept: &run.band_kept,
            band_redrawn: &read_evidence.band_redrawn_rows,
        },
        text,
        page_texts,
        doc,
        run.config,
    )?;
    crate::extractors::pdf::ensure_pdf_not_cancelled(run.config)?;
    let threshold = run.pipeline.quality_thresholds.pipeline_min_quality;
    tracing::warn!(
        score,
        threshold,
        selection = ?run.selection,
        "All OCR pipeline backends produced suboptimal quality, using best-effort result \
         selected per the pipeline's selection policy"
    );
    let mut doc = doc.unwrap_or_else(|| {
        let mut d = crate::types::internal::InternalDocument::new("pdf");
        // Backend text verbatim (see `flat_ocr_page_document`). This best-effort arm
        // is where `PreferLastNonEmpty` lands VLM output, the most likely CR source.
        let text = crate::extraction::transform::normalize_line_endings(&text);
        for paragraph in text.split("\n\n") {
            let trimmed = paragraph.trim();
            if !trimmed.is_empty() {
                d.push_element(crate::types::internal::InternalElement::text(
                    crate::types::internal::ElementKind::Paragraph,
                    trimmed,
                    0,
                ));
            }
        }
        d
    });
    doc.processing_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("ocr_pipeline"),
        message: std::borrow::Cow::Owned(format!(
            "All OCR pipeline backends scored below the configured quality threshold \
                     (best score {score:.3} < {threshold:.3}); returning the best-effort result \
                     chosen by the pipeline's {:?} selection policy, which may be inaccurate or \
                     incomplete.",
            run.selection
        )),
    });
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if let Some(token) = run.stop_token
        && !state.stages_lost_to_limit.is_empty()
    {
        token.note_stage_cut();
        crate::core::diagnostics::push_warning(
            &mut doc.processing_warnings,
            "timeout",
            format!(
                "The extraction time limit cut the OCR fallback short: these stages gave no result, and \
                         an earlier stage's result was returned: {}.",
                state.stages_lost_to_limit.join(", ")
            ),
        );
    }
    let doc = attach_ocr_pipeline_stage_warnings(
        Some(doc),
        &text,
        &run.unavailable_backends,
        &state.stage_failures,
        &state.escalation_skips,
    );
    Ok((
        text,
        tables,
        elements,
        doc,
        state.accumulated_usage,
        page_texts,
        rasters,
        formulas,
        raw_page_paragraphs,
        preprocessing,
        ocr_confidence,
        noise_verdicts,
        read_evidence,
    ))
}

/// Every stage failed or was skipped: try the pages' embedded images, else report why.
pub(super) async fn recover_after_failed_stages(
    run: PipelineRun<'_>,
    #[cfg_attr(not(feature = "pdf"), allow(unused_mut))] mut state: PipelineRunState,
) -> OcrRunResult<OcrPipelineOutput> {
    // A run the time limit stopped before any page was read reports the limit. ~keep
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if run
        .stop_token
        .is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
        && state
            .stage_failures
            .iter()
            .any(|(_, error)| matches!(error, crate::XbergError::Timeout { .. }))
    {
        return Err(crate::XbergError::Timeout {
            elapsed_ms: 0,
            limit_ms: 0,
        }
        .into());
    }

    // #1444: every stage errored, so no stage ever reached its own per-page
    // image-XObject fallback. Try the pages' embedded images once here before
    // giving up -- for a scanned PDF whose rasterizer output is blank, those
    // images are the only place the text ever was.
    #[cfg(feature = "pdf")]
    let xobject_recovery = if let Some(recovery_ocr_config) = state.preferred_recovery_config.as_ref() {
        if run.inputs.content.is_some() {
            Box::pin(recover_pipeline_document_from_image_xobjects(
                run.inputs.content,
                run.config,
                recovery_ocr_config,
                &recovery_ocr_config.backend,
            ))
            .await?
        } else if let Some(source) = run.inputs.detached_page {
            Box::pin(recover_pipeline_page_from_image_xobjects(
                source.document,
                run.inputs.page_index_offset,
                run.config,
                recovery_ocr_config,
                &recovery_ocr_config.backend,
            ))
            .await?
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(feature = "pdf")]
    if let Some(mut recovery) = xobject_recovery {
        state.accumulated_usage.append(&mut recovery.llm_usage);
        // A page recovered from parsed Markdown keeps its headings and lists (#3579).
        let doc = recovery.recovered_document().or_else(|| {
            (state.preferred_recovery_budget_refused && run.inputs.content.is_some())
                .then(|| plain_budget_recovery_list_document(&recovery, run.config))
                .flatten()
        });
        let doc = attach_ocr_pipeline_stage_warnings(
            doc,
            &recovery.text,
            &run.unavailable_backends,
            &state.stage_failures,
            &state.escalation_skips,
        );
        let mut doc = attach_ocr_fallback_warnings(doc, &recovery.text, recovery.warnings);
        if let Some(doc) = doc.as_mut() {
            merge_ocr_page_failures(&mut doc.ocr_page_failures, std::mem::take(&mut recovery.page_failures));
        }
        let capture_rasters = run.config.images.as_ref().is_some_and(|c| c.include_page_rasters);
        return Ok((
            recovery.text,
            recovery.tables,
            Vec::new(),
            doc,
            state.accumulated_usage,
            recovery.page_texts,
            if capture_rasters { Some(recovery.images) } else { None },
            recovery.formulas,
            Vec::new(),
            recovery.preprocessing,
            ahash::AHashMap::new(),
            Vec::new(),
            OcrReadEvidence::default(),
        ));
    }

    let causes = state
        .stage_failures
        .iter()
        .map(|(backend, error)| format!("{backend}: {error}"))
        .chain(state.escalation_skips.first().cloned())
        .collect::<Vec<_>>()
        .join("; ");
    let detail = if causes.is_empty() {
        String::new()
    } else {
        format!(" ({causes})")
    };
    const HEADLINE: &str = "All OCR pipeline backends failed";
    Err(FailedOcrRun {
        error: crate::XbergError::ocr_pipeline_failure(
            format!("{HEADLINE}{detail}"),
            HEADLINE,
            state.stage_failures.into_iter().next().map(|(_, error)| error),
        ),
        page_failures: Vec::new(),
        vlm_escalation_refusal: state.escalation_skips.into_iter().next().map(String::into_boxed_str),
        unrecovered_glyphs_on_page_one: state.unrecovered_glyphs_on_page_one,
    })
}
