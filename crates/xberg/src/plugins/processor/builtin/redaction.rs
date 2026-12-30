//! Built-in Late-stage post-processor that redacts PII from the extraction
//! result.
//!
//! Activates when [`ExtractionConfig::redaction`](crate::core::config::ExtractionConfig::redaction)
//! is `Some(_)`. Runs the pure-Rust pattern engine, the optional NER backend
//! (for PERSON / ORG / LOCATION), and rewrites every textual field on the
//! result in place. Produces an audit trail in
//! [`ExtractedDocument::redaction_report`](crate::types::ExtractedDocument::redaction_report).

use std::borrow::Cow;

use async_trait::async_trait;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::{FailurePolicy, Plugin, PostProcessor, ProcessingStage};
use crate::text::redaction::engine::{
    redact_with_external_findings, redact_with_security_limits, validate_owned_redaction_input,
};
use crate::types::ExtractedDocument;

/// Redaction post-processor.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct RedactionProcessor;

impl Plugin for RedactionProcessor {
    fn name(&self) -> &str {
        "redaction"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

fn selected_redaction_config(
    config: &ExtractionConfig,
    external: bool,
) -> Option<Cow<'_, crate::core::config::redaction::RedactionConfig>> {
    config
        .redaction
        .as_ref()
        .map(Cow::Borrowed)
        .or_else(|| external.then(|| Cow::Owned(crate::core::config::redaction::RedactionConfig::default())))
}

/// `redaction` whose NER model takes `acceleration` when it names no provider of its own.
#[cfg(feature = "ner")]
fn inherit_ner_acceleration<'a>(
    redaction: Cow<'a, crate::core::config::redaction::RedactionConfig>,
    acceleration: Option<&crate::core::config::AccelerationConfig>,
) -> Cow<'a, crate::core::config::redaction::RedactionConfig> {
    let ner = match redaction
        .ner
        .as_ref()
        .map(|ner| ner.with_default_acceleration(acceleration))
    {
        Some(Cow::Owned(ner)) => ner,
        _ => return redaction,
    };
    let mut redaction = redaction.into_owned();
    redaction.ner = Some(ner);
    Cow::Owned(redaction)
}

impl RedactionProcessor {
    pub(crate) async fn process_with_surfaces(
        &self,
        result: &mut ExtractedDocument,
        config: &ExtractionConfig,
        surfaces: &impl crate::extraction::derive::surfaces::RedactionSurfaces,
    ) -> Result<()> {
        self.process_document(result, config, surfaces, false).await
    }

    async fn process_document(
        &self,
        result: &mut ExtractedDocument,
        config: &ExtractionConfig,
        surfaces: &impl crate::extraction::derive::surfaces::RedactionSurfaces,
        verify_owned_input: bool,
    ) -> Result<()> {
        let external = crate::text::redaction::external::current_external_redaction();
        let Some(redaction_config) = selected_redaction_config(config, external.is_some()) else {
            return Ok(());
        };

        #[cfg(feature = "ner")]
        let redaction_config = inherit_ner_acceleration(redaction_config, config.acceleration.as_ref());

        use crate::core::config::OutputFormat;
        let requested = config.output_format.renderer_name();
        let html = requested == OutputFormat::Html.renderer_name();
        if html
            && result.formatted_content.is_some()
            && result.metadata.output_format.as_deref() != Some("html")
            && !surfaces.formatted_html()
        {
            return Err(crate::XbergError::Plugin {
                plugin_name: self.name().into(),
                message: "HTML redaction requires verified renderer output".into(),
            });
        }

        let djot = requested == OutputFormat::Djot.renderer_name();
        if djot
            && result.formatted_content.is_some()
            && surfaces.formatted_markup() != Some(crate::extraction::derive::surfaces::VerifiedMarkup::Djot)
        {
            return Err(crate::XbergError::Plugin {
                plugin_name: self.name().into(),
                message: "Djot redaction requires verified renderer output".into(),
            });
        }

        tracing::info!(
            target: "xberg::redaction",
            strategy = ?redaction_config.strategy,
            ner_enabled = redaction_config.ner.is_some(),
            "running redaction pipeline"
        );

        let limits = config
            .security_limits
            .as_ref()
            .map(Cow::Borrowed)
            .unwrap_or_else(|| Cow::Owned(crate::security::SecurityLimits::default()));

        let cancel = config.runtime.cancel_token.as_ref();
        let outcome = async {
            if verify_owned_input {
                validate_owned_redaction_input(result, &limits)?;
            }
            match external.as_ref() {
                Some(request) => {
                    redact_with_external_findings(result, &redaction_config, request, &limits, surfaces, cancel).await
                }
                None => redact_with_security_limits(result, &redaction_config, &limits, surfaces, cancel).await,
            }
        }
        .await;
        let outcome = outcome.map_err(|err| match err {
            fatal @ (crate::XbergError::Io(_)
            | crate::XbergError::LockPoisoned(_)
            | crate::XbergError::Cancelled
            | crate::XbergError::Plugin { .. }) => fatal,
            other => crate::XbergError::Plugin {
                message: other.to_string(),
                plugin_name: self.name().to_string(),
            },
        });
        if outcome.is_ok()
            && let Some(request) = external
        {
            request.mark_consumed();
        }
        outcome
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PostProcessor for RedactionProcessor {
    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
        self.process_document(result, config, &(), true).await
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Late
    }

    fn should_process(&self, _result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
        config.redaction.is_some() || crate::text::redaction::external::external_redaction_is_scoped()
    }

    fn priority(&self) -> i32 {
        50
    }

    // Redaction is security processing: a failure must abort instead of becoming a warning. ~keep
    fn failure_policy(&self) -> FailurePolicy {
        FailurePolicy::Fatal
    }
}

/// Register the redaction post-processor with the global registry.
#[cfg_attr(alef, alef(skip))]
pub fn register() -> Result<()> {
    crate::plugins::processor::register_redaction_processor()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::redaction::RedactionConfig;
    use std::borrow::Cow;

    #[test]
    fn processor_metadata_is_correct() {
        let p = RedactionProcessor;
        assert_eq!(p.name(), "redaction");
        assert_eq!(p.processing_stage(), ProcessingStage::Late);
    }

    #[cfg(feature = "ner-onnx")]
    #[tokio::test]
    async fn the_redaction_ner_model_is_requested_with_its_cache_dir_and_the_extraction_acceleration() {
        use crate::text::ner::gline::backend_requests;
        let acceleration = crate::core::config::AccelerationConfig {
            provider: crate::ExecutionProviderType::Cuda,
            device_id: 5,
        };
        let mut result = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = ExtractionConfig {
            redaction: Some(RedactionConfig {
                ner: Some(crate::core::config::ner::NerConfig {
                    cache_dir: Some("/srv/models".into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            acceleration: Some(acceleration.clone()),
            ..Default::default()
        };

        backend_requests::arm();
        let outcome = RedactionProcessor.process(&mut result, &config).await;

        assert!(outcome.is_err());
        assert_eq!(
            backend_requests::take(),
            vec![(Some(std::path::PathBuf::from("/srv/models")), Some(acceleration))]
        );
    }

    #[cfg(feature = "ner")]
    #[test]
    fn the_redaction_ner_model_takes_the_extraction_acceleration() {
        let cpu = crate::core::config::AccelerationConfig {
            provider: crate::ExecutionProviderType::Cpu,
            device_id: 0,
        };
        let redaction = crate::core::config::redaction::RedactionConfig {
            ner: Some(Default::default()),
            ..Default::default()
        };

        let inherited = inherit_ner_acceleration(Cow::Borrowed(&redaction), Some(&cpu));

        assert_eq!(
            inherited.ner.as_ref().and_then(|ner| ner.acceleration.clone()),
            Some(cpu)
        );
    }

    #[test]
    fn redaction_failures_are_fatal() {
        assert_eq!(RedactionProcessor.failure_policy(), FailurePolicy::Fatal);
    }

    #[test]
    fn should_process_only_when_redaction_configured() {
        let p = RedactionProcessor;
        let result = ExtractedDocument {
            content: "hello".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        assert!(!p.should_process(&result, &ExtractionConfig::default()));

        let cfg = ExtractionConfig {
            redaction: Some(RedactionConfig::default()),
            ..Default::default()
        };
        assert!(p.should_process(&result, &cfg));
    }

    #[cfg(feature = "ner")]
    #[tokio::test]
    async fn a_cancelled_token_fails_ner_redaction_with_cancelled() {
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let mut config = ExtractionConfig {
            redaction: Some(RedactionConfig {
                ner: Some(crate::core::config::ner::NerConfig {
                    backend: crate::core::config::ner::NerBackendKind::Llm,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        config.runtime.cancel_token = Some(token);
        let mut result = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        let error = RedactionProcessor
            .process(&mut result, &config)
            .await
            .expect_err("a cancelled extraction must not finish redaction");

        assert!(matches!(error, crate::XbergError::Cancelled), "{error:?}");
    }

    #[tokio::test]
    async fn redacts_email_in_content() {
        let p = RedactionProcessor;
        let mut result = ExtractedDocument {
            content: "Contact me at alice@example.com.".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let cfg = ExtractionConfig {
            redaction: Some(RedactionConfig::default()),
            ..Default::default()
        };

        p.process(&mut result, &cfg).await.unwrap();
        assert!(result.content.contains("[REDACTED]"));
        assert!(!result.content.contains("alice@example.com"));
        assert_eq!(result.redaction_report.as_ref().unwrap().total_redacted, 1);
    }
}
