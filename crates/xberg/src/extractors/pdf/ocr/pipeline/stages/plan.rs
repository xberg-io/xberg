//! What a pipeline run settles before it tries its first stage.

use super::*;

/// The stages a pipeline run may try, with what every stage is judged against.
pub(super) struct PipelineRun<'a> {
    pub(super) inputs: PipelineStageInputs<'a>,
    pub(super) config: &'a ExtractionConfig,
    pub(super) pipeline: &'a crate::core::config::OcrPipelineConfig,
    pub(super) ocr_config: &'a crate::core::config::OcrConfig,
    pub(super) selection: crate::core::config::OcrPipelineSelection,
    pub(super) run_layers: Option<std::sync::Arc<ahash::AHashMap<u32, String>>>,
    pub(super) band_kept: Vec<u32>,
    pub(super) first_requested_backend: Option<String>,
    pub(super) available_stages: Vec<crate::core::config::OcrPipelineStage>,
    pub(super) unavailable_backends: Vec<String>,
    pub(super) automatic_paddle: bool,
    pub(super) sparse_trial: bool,
    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    pub(super) stop_token: Option<&'a crate::cancellation::CancellationToken>,
}

/// Order the configured stages, drop those with no registered backend and settle what every stage
/// shares.
pub(super) fn plan_pipeline_run<'a>(
    inputs: PipelineStageInputs<'a>,
    config: &'a ExtractionConfig,
    pipeline: &'a crate::core::config::OcrPipelineConfig,
    ocr_config: &'a crate::core::config::OcrConfig,
) -> OcrRunResult<PipelineRun<'a>> {
    // Best-effort selection policy is derived from the config that produced this pipeline
    // (a `vlm_fallback`-synthesised pipeline prefers its last non-empty stage; explicit and
    // classical pipelines stay score-based) rather than carried on `OcrPipelineConfig`, so
    // the binding-facing config stays unchanged (#1341).
    let selection = ocr_config.pipeline_selection();
    // The layers of a whole-document run; a page route hands none and puts them first itself.
    let run_layers = inputs
        .page_ocr_hints
        .as_ref()
        .and_then(|hints| hints.native_page_layers.clone());
    let band_kept = inputs
        .page_ocr_hints
        .as_ref()
        .map(|hints| hints.band_kept.clone())
        .unwrap_or_default();

    let mut stages = pipeline.stages.clone();
    stages.sort_by_key(|b| std::cmp::Reverse(b.priority));

    let requested_backends: Vec<String> = stages.iter().map(|s| s.backend.clone()).collect();
    let first_requested_backend = requested_backends.first().cloned();
    let (available_stages, unavailable_backends): (Vec<_>, Vec<_>) = {
        let registry = config.plugins().ocr();
        let registry = registry.read();
        stages
            .into_iter()
            .partition(|stage| registry.get(&stage.backend).is_ok())
    };
    let unavailable_backends = unavailable_backends
        .into_iter()
        .map(|stage| stage.backend)
        .collect::<Vec<_>>();

    if available_stages.is_empty() {
        return Err(crate::XbergError::Parsing {
            message: format!(
                "No available OCR backends for pipeline (requested: {})",
                requested_backends.join(", ")
            ),
            source: None,
        }
        .into());
    }

    // ~keep Names, not capabilities: this pairs the two backends the synthesized pipeline lists.
    let automatic_paddle = inputs.detached_page.is_some()
        && uses_default_ocr_pipeline(ocr_config)
        && crate::plugins::registry::backend_is(&ocr_config.backend, crate::plugins::registry::TESSERACT)
        && matches!(available_stages.as_slice(), [first, second]
            if crate::plugins::registry::backend_is(&first.backend, crate::plugins::registry::TESSERACT)
                && crate::plugins::registry::backend_is(&second.backend, crate::plugins::registry::PADDLE_OCR));

    #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
    let sparse_trial = inputs
        .page_ocr_hints
        .as_ref()
        .is_some_and(|hints| hints.sparse_glyph_trial.is_some());
    #[cfg(not(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32"))))]
    let sparse_trial = false;

    #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let stop_token = document_page_loop_token(config, inputs.content, inputs.detached_page.is_some());
    Ok(PipelineRun {
        inputs,
        config,
        pipeline,
        ocr_config,
        selection,
        run_layers,
        band_kept,
        first_requested_backend,
        available_stages,
        unavailable_backends,
        automatic_paddle,
        sparse_trial,
        #[cfg(all(feature = "pdf", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        stop_token,
    })
}
