//! What happens before a stage reads: whether it may run, and the config and hints it reads with.

use super::*;

/// The stage kept while no stage has cleared the accept threshold: its text, score and payload.
#[allow(clippy::type_complexity)]
pub(super) type BestStage = (
    String,
    f64,
    Vec<crate::types::Table>,
    Vec<crate::types::OcrElement>,
    Option<crate::types::internal::InternalDocument>,
    Vec<String>,
    Option<Vec<crate::types::ExtractedImage>>,
    Vec<crate::types::Formula>,
    Vec<RunPageParagraphs>,
    ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    Vec<OcrPageNoiseVerdict>,
    OcrReadEvidence,
);

/// What the stages tried so far have produced.
#[derive(Default)]
pub(super) struct PipelineRunState {
    pub(super) best_result: Option<BestStage>,
    pub(super) accumulated_usage: Vec<crate::types::LlmUsage>,
    // Track stages that errored outright (e.g. a VLM fallback that failed
    // authentication) so the failure is surfaced to the caller instead of being
    // silently replaced by a lower-quality earlier result (issue #1339).
    pub(super) stage_failures: Vec<(String, crate::XbergError)>,
    pub(super) unrecovered_glyphs_on_page_one: usize,
    #[cfg(feature = "pdf")]
    pub(super) preferred_recovery_config: Option<crate::core::config::OcrConfig>,
    #[cfg(feature = "pdf")]
    pub(super) preferred_recovery_budget_refused: bool,
    pub(super) escalation_skips: Vec<String>,
    // Fallback stages that gave no result because of the time limit, beside one that did. ~keep
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) stages_lost_to_limit: Vec<String>,
}

impl PipelineRunState {
    // Past the time limit a later stage could not read any page. The deadline can pass before
    // the timeout wrapper has asked for the stop. ~keep
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) fn cut_before_stage(&mut self, run: &PipelineRun<'_>, stage_position: usize) -> bool {
        if run
            .stop_token
            .is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
            && (self.best_result.is_some()
                || self
                    .stage_failures
                    .iter()
                    .any(|(_, error)| matches!(error, crate::XbergError::Timeout { .. })))
        {
            if self.best_result.is_some() {
                let skipped = run.available_stages[stage_position..].iter();
                self.stages_lost_to_limit
                    .extend(skipped.map(|stage| stage.backend.clone()));
            }
            return true;
        }
        false
    }

    /// Whether the document's VLM allowance lets this stage run; a refusal is recorded.
    pub(super) fn admits_stage(
        &mut self,
        run: &PipelineRun<'_>,
        stage_position: usize,
        stage: &crate::core::config::OcrPipelineStage,
    ) -> bool {
        let first_requested = crate::extractors::pdf::ocr::vlm_escalation::is_first_requested(
            stage_position,
            &stage.backend,
            run.first_requested_backend.as_deref(),
        );
        if let Err(skip) = crate::extractors::pdf::ocr::vlm_escalation::admit_stage(
            run.config.runtime.vlm_escalation_budget.as_deref(),
            first_requested,
            &stage.backend,
            || stage_run_pages(&run.inputs, run.config),
        ) {
            tracing::debug!(
                backend = %stage.backend,
                page = run.inputs.page_index_offset + 1,
                "Pipeline: VLM escalation skipped, per-document page limit reached"
            );
            self.escalation_skips.push(skip);
            return false;
        }
        true
    }
}

/// The extraction config one stage reads its pages with.
pub(super) fn configure_stage(
    run: &PipelineRun<'_>,
    stage: &crate::core::config::OcrPipelineStage,
) -> ExtractionConfig {
    let mut stage_ocr = run.ocr_config.clone();
    crate::extractors::pdf::ocr::stage_model_inputs::StageModelInputs::new(run.ocr_config, stage)
        .apply_to(&mut stage_ocr);
    if stage.paddle_ocr_settings.is_some() {
        stage_ocr.paddle_ocr_settings = stage.paddle_ocr_settings.clone();
    }
    stage_ocr.quality_thresholds = Some(run.pipeline.quality_thresholds.clone());
    stage_ocr.vlm_config = if crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::VLM) {
        stage.vlm_config.clone().or_else(|| run.ocr_config.vlm_config.clone())
    } else {
        stage.vlm_config.clone()
    };
    stage_ocr.backend_options = stage.backend_options.clone();
    stage_ocr.republish_call_hints(run.config.plugins());
    default_vlm_output_format(&mut stage_ocr, &stage.backend, run.config);
    #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
    let stage_ocr = sparse_glyph_read::ocr_config(stage_ocr, run.sparse_trial);

    ExtractionConfig {
        ocr: Some(stage_ocr),
        ..run.config.clone()
    }
}

/// The hints one stage's page reads get: number recovery belongs to the automatic Tesseract stage.
#[cfg_attr(
    not(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    )),
    allow(unused_variables)
)]
#[allow(clippy::let_and_return)]
pub(super) fn stage_page_hints(
    run: &PipelineRun<'_>,
    stage: &crate::core::config::OcrPipelineStage,
) -> Option<PageOcrHints> {
    let page_ocr_hints = run.inputs.page_ocr_hints.clone();
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let page_ocr_hints = page_ocr_hints.map(|mut hints| {
        if !run.automatic_paddle
            || !crate::plugins::registry::backend_is(&stage.backend, crate::plugins::registry::TESSERACT)
        {
            hints.number_source = None;
        }
        hints
    });
    page_ocr_hints
}
