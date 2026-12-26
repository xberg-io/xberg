//! The stages of one OCR pipeline run: each configured backend reads the pages in priority order
//! until one clears the accept threshold.

mod admit;
mod conclude;
mod judge;
mod plan;

use super::*;
use admit::{BestStage, PipelineRunState, configure_stage, stage_page_hints};
use conclude::{best_effort_output, recover_after_failed_stages};
use judge::StageAttempt;
use plan::{PipelineRun, plan_pipeline_run};

/// The stages of [`run_ocr_pipeline_for_page`]. Each stage adds its page records to
/// `stage_page_failures`: a stage that failed, and a stage whose result is not returned.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) async fn run_ocr_pipeline_stages(
    inputs: PipelineStageInputs<'_>,
    config: &ExtractionConfig,
    pipeline: &crate::core::config::OcrPipelineConfig,
    stage_page_failures: &mut Vec<crate::types::OcrPageFailure>,
) -> OcrRunResult<OcrPipelineOutput> {
    // Re-seed the built-in backends before deciding which pipeline stages are available. A
    // prior `clear_ocr_backends()` call in the same process (e.g. a binding e2e suite's
    // backend-management test running before this one) otherwise leaves the registry
    // empty, so every stage below reads as unavailable and the pipeline fails outright
    // instead of falling back to (or re-using) the built-in defaults. ~keep
    crate::plugins::ensure_ocr_backends_initialized(config.plugins());

    let resolved_ocr_config = crate::extractors::pdf::ocr::resolve_ocr_config(config);
    let ocr_config = resolved_ocr_config.as_ref();

    let run = plan_pipeline_run(inputs, config, pipeline, ocr_config)?;
    let mut state = PipelineRunState::default();

    for (stage_position, stage) in run.available_stages.iter().enumerate() {
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if state.cut_before_stage(&run, stage_position) {
            break;
        }
        if !state.admits_stage(&run, stage_position, stage) {
            continue;
        }
        #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
        if run.sparse_trial
            && (!run.automatic_paddle
                || !crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::TESSERACT))
        {
            return Err(sparse_glyph_read::declined());
        }
        let stage_config = configure_stage(&run, stage);
        #[cfg(feature = "pdf")]
        let is_preferred_recovery_stage = state.preferred_recovery_config.is_none();
        #[cfg(feature = "pdf")]
        if is_preferred_recovery_stage {
            state.preferred_recovery_config = Some(pre_page_ocr_config(&stage_config).into_owned());
        }

        tracing::debug!(
            backend = %stage.backend,
            priority = stage.priority,
            "Pipeline: trying OCR backend"
        );

        let page_ocr_hints = stage_page_hints(&run, stage);
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        let unread_before = run
            .stop_token
            .and_then(crate::cancellation::CancellationToken::first_unread_page);
        let result = Box::pin(extract_with_ocr_for_page(
            run.inputs.content,
            run.inputs.images,
            #[cfg(feature = "layout-detection")]
            run.inputs.layout_detections,
            &stage_config,
            run.inputs.path,
            run.inputs.page_rotation_degrees,
            run.inputs.skip_document_global_heuristic,
            run.inputs.points_per_pixel_override,
            page_ocr_hints,
            run.inputs.page_index_offset,
            run.inputs.detached_page,
        ))
        .await;

        let attempt = StageAttempt {
            stage,
            position: stage_position,
            #[cfg(feature = "pdf")]
            is_preferred_recovery_stage,
            #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            unread_before,
        };
        match result {
            Ok(output) => {
                if let Some(accepted) = state.judge_stage(&run, attempt, output, stage_page_failures)? {
                    return Ok(accepted);
                }
            }
            Err(failed_stage) => state.record_stage_failure(&run, attempt, failed_stage, stage_page_failures)?,
        }
    }

    match state.best_result.take() {
        Some(best) => best_effort_output(run, state, best),
        None => recover_after_failed_stages(run, state).await,
    }
}
