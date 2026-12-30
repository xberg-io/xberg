//! Core processor execution logic.
//!
//! This module handles the execution of post-processors and validators
//! in the correct order.

use crate::core::config::ExtractionConfig;
use crate::plugins::{FailurePolicy, ProcessingStage};
use crate::types::{ExtractedDocument, ProcessingWarning};
use crate::{Result, XbergError};
use std::borrow::Cow;
use std::sync::Arc;
#[cfg(feature = "otel")]
use tracing::Instrument;
#[cfg(feature = "otel")]
use web_time::Instant;

type PostProcessorHandle = Arc<dyn crate::plugins::PostProcessor>;
type ProcessorStage = (ProcessingStage, Arc<Vec<PostProcessorHandle>>);

/// Run one processor. The outer error is the redaction guard on the processor's output and
/// always aborts; the inner one is the processor's own and follows its [`FailurePolicy`].
async fn invoke_processor<R: crate::extraction::derive::surfaces::ProcessingDocument>(
    result: &mut R,
    config: &ExtractionConfig,
    processor: &PostProcessorHandle,
    _builtin_redaction: Option<&PostProcessorHandle>,
) -> Result<Result<()>> {
    #[cfg(feature = "redaction")]
    if _builtin_redaction.is_some_and(|builtin| Arc::ptr_eq(builtin, processor)) {
        let outcome = if let (document, Some(surfaces)) = result.redaction_parts()? {
            crate::plugins::processor::builtin::redaction::RedactionProcessor
                .process_with_surfaces(document, config, surfaces)
                .await
        } else {
            crate::plugins::processor::builtin::redaction::RedactionProcessor
                .process_with_surfaces(result.document_mut(), config, &())
                .await
        };
        result.seal_processor_witness();
        if outcome.is_ok() {
            result.seal_redacted_markup()?;
        }
        return Ok(outcome);
    }
    #[cfg(feature = "redaction")]
    {
        let witness = result.processor_witness();
        let outcome = processor.process(result.document_mut(), config).await;
        result.observe_processor(witness);
        result.validate_sealed_markup(config)?;
        Ok(outcome)
    }
    #[cfg(not(feature = "redaction"))]
    {
        Ok(processor.process(result.document_mut(), config).await)
    }
}

/// Execute registered post-processors for the supplied stages.
pub(super) async fn execute_processor_stages<R: crate::extraction::derive::surfaces::ProcessingDocument>(
    result: &mut R,
    config: &ExtractionConfig,
    pp_config: &Option<&crate::core::config::PostProcessorConfig>,
    stages: &[ProcessorStage],
    _builtin_redaction: Option<&PostProcessorHandle>,
) -> Result<()> {
    let time_limit = config.runtime.cancel_token.as_ref();
    let mut skipped_after_time_limit: Vec<&str> = Vec::new();
    for (_stage, processors_arc) in stages {
        #[cfg(feature = "otel")]
        let stage_name = match _stage {
            ProcessingStage::Early => crate::telemetry::conventions::stages::POST_PROCESSING_EARLY,
            ProcessingStage::Middle => crate::telemetry::conventions::stages::POST_PROCESSING_MIDDLE,
            ProcessingStage::Late => crate::telemetry::conventions::stages::POST_PROCESSING_LATE,
        };
        #[cfg(feature = "otel")]
        let stage_span = crate::telemetry::spans::pipeline_stage_span(stage_name);
        #[cfg(feature = "otel")]
        let stage_start = Instant::now();
        #[cfg(feature = "otel")]
        let _stage_guard = stage_span.enter();

        for processor in processors_arc.iter() {
            let processor_name = processor.name();

            let should_run = should_processor_run(pp_config, processor_name);

            if should_run && processor.should_process(result.document(), config) {
                // A processor is one model call or network round trip that cannot be split, so the
                // limit is honoured between processors: those not yet started are skipped. ~keep
                // Redaction always runs: dropping it would return the text it exists to remove. ~keep
                let is_builtin_redaction = _builtin_redaction.is_some_and(|builtin| Arc::ptr_eq(builtin, processor));
                if !is_builtin_redaction
                    && time_limit.is_some_and(crate::cancellation::CancellationToken::time_limit_reached)
                {
                    skipped_after_time_limit.push(processor_name);
                    continue;
                }
                #[cfg(feature = "otel")]
                let processor_span = crate::telemetry::spans::pipeline_processor_span(stage_name, processor_name);

                let invocation = invoke_processor(result, config, processor, _builtin_redaction);
                #[cfg(feature = "otel")]
                let process_result = invocation.instrument(processor_span).await;
                #[cfg(not(feature = "otel"))]
                let process_result = invocation.await;

                match process_result? {
                    Ok(()) => {}
                    Err(err) if processor.failure_policy() == FailurePolicy::Fatal => return Err(err),
                    Err(err) => {
                        crate::core::extractor::cacheability::block_publication_after_stage_failure(&err);
                        let error_msg = err.to_string();
                        result.document_mut().processing_warnings.push(ProcessingWarning {
                            source: Cow::Owned(processor_name.to_string()),
                            message: Cow::Owned(error_msg),
                        });
                    }
                }
            }
        }

        #[cfg(feature = "otel")]
        {
            let stage_ms = stage_start.elapsed().as_secs_f64() * 1000.0;
            crate::telemetry::metrics::get_metrics().pipeline_duration_ms.record(
                stage_ms,
                &[opentelemetry::KeyValue::new(
                    crate::telemetry::conventions::PIPELINE_STAGE,
                    stage_name.to_string(),
                )],
            );
            drop(_stage_guard);
            drop(stage_span);
        }
    }
    if !skipped_after_time_limit.is_empty() {
        super::features::report_stage_cut(
            &mut result.document_mut().processing_warnings,
            config,
            &format!("post-processors {}", skipped_after_time_limit.join(", ")),
        );
    }
    Ok(())
}

/// Determine if a processor should run based on configuration.
pub(super) fn should_processor_run(
    pp_config: &Option<&crate::core::config::PostProcessorConfig>,
    processor_name: &str,
) -> bool {
    if let Some(config) = pp_config {
        if let Some(ref enabled) = config.enabled_processors {
            enabled.iter().any(|name| name == processor_name)
        } else if let Some(ref disabled) = config.disabled_processors {
            !disabled.iter().any(|name| name == processor_name)
        } else {
            true
        }
    } else {
        true
    }
}

/// Execute all registered validators, reading the config's plugin set unless a test passes an
/// isolated registry.
pub(super) async fn execute_validators(
    result: &ExtractedDocument,
    config: &ExtractionConfig,
    validator_registry: Option<
        std::sync::Arc<parking_lot::RecursiveRwLock<crate::plugins::registry::ValidatorRegistry>>,
    >,
) -> Result<()> {
    let validator_registry = validator_registry.unwrap_or_else(|| config.plugins().validators());
    let validators = {
        let registry = validator_registry.read();
        registry.get_all()
    };

    if validators.is_empty() {
        return Ok(());
    }

    // Only entered when at least one validator will actually run, so the stage span
    // never reports a validation pass that did not happen.
    let validate_all = async {
        for validator in validators {
            if validator.should_validate(result, config) {
                validator.validate(result, config).await?;
            }
        }
        Ok::<(), XbergError>(())
    };

    #[cfg(feature = "otel")]
    {
        validate_all
            .instrument(crate::telemetry::spans::pipeline_stage_span(
                crate::telemetry::conventions::stages::VALIDATION,
            ))
            .await
    }
    #[cfg(not(feature = "otel"))]
    {
        validate_all.await
    }
}

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime"))]
mod redaction_surface_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime"))]
mod redaction_field_tests;

#[cfg(all(test, not(feature = "tokio-runtime")))]
mod no_runtime_surface_tests;

#[cfg(all(test, feature = "tokio-runtime"))]
mod time_limit_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime"))]
mod processor_mutation_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime", feature = "office"))]
mod review_regression_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime"))]
mod literal_selection_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime", feature = "html"))]
mod untrusted_html_mutation_tests;

#[cfg(all(test, feature = "redaction", feature = "tokio-runtime", feature = "html"))]
mod html_surface_mutation_tests;
