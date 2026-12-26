//! Built-in Middle-stage post-processor that runs named-entity recognition.
//!
//! Activates when [`ExtractionConfig::ner`](crate::core::config::ExtractionConfig::ner)
//! is `Some(_)`. Resolves the backend declared in
//! [`NerConfig::backend`](crate::core::config::ner::NerConfig::backend) and
//! writes the detected entities into
//! [`ExtractedDocument::entities`](crate::types::ExtractedDocument::entities).

use std::sync::Arc;

use async_trait::async_trait;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::config::ner::{NerBackendKind, NerConfig};
use crate::plugins::processor::replace_builtin_post_processor;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::text::ner::NerBackend;
use crate::types::ExtractedDocument;

/// NER post-processor.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct NerProcessor;

impl Plugin for NerProcessor {
    fn name(&self) -> &str {
        "ner"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PostProcessor for NerProcessor {
    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
        let Some(ner_config) = config.ner.as_ref() else {
            return Ok(());
        };
        if result.content.is_empty() {
            return Ok(());
        }

        tracing::info!(
            target: "xberg::ner",
            backend = ?ner_config.backend,
            text_len = result.content.len(),
            "running NER backend"
        );

        let ner_config = ner_config.with_default_acceleration(config.acceleration.as_ref());
        let backend = make_backend(&ner_config).await?;
        let mut usages = Vec::new();
        let detection = backend.detect_with_usage(
            &result.content,
            &ner_config.categories,
            &ner_config.custom_labels,
            &mut usages,
        );
        #[cfg(all(feature = "tokio-runtime", any(feature = "ner-onnx", feature = "ner-candle-backend")))]
        let detected = crate::text::ner::with_cancel(config.runtime.cancel_token.clone(), detection).await;
        #[cfg(not(all(feature = "tokio-runtime", any(feature = "ner-onnx", feature = "ner-candle-backend"))))]
        let detected = detection.await;
        if !usages.is_empty() {
            result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
        }

        result.entities = Some(detected?);
        Ok(())
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Middle
    }

    fn should_process(&self, _result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
        config.ner.is_some()
    }

    fn priority(&self) -> i32 {
        50
    }
}

async fn make_backend(config: &NerConfig) -> Result<Arc<dyn NerBackend>> {
    match config.backend {
        NerBackendKind::Onnx => {
            #[cfg(feature = "ner-onnx")]
            {
                Ok(crate::text::ner::gline::get_or_init_backend(
                    config.model.as_deref(),
                    config.cache_dir.as_deref(),
                    config.acceleration.as_ref(),
                )
                .await?)
            }
            #[cfg(not(feature = "ner-onnx"))]
            {
                Err(crate::XbergError::MissingDependency(
                    "ner-onnx feature is not enabled — rebuild xberg with --features ner-onnx".to_string(),
                ))
            }
        }
        NerBackendKind::Llm => {
            #[cfg(all(feature = "ner-llm", not(all(target_os = "android", target_arch = "x86_64"))))]
            {
                let llm = config.llm.clone().ok_or_else(|| {
                    crate::XbergError::validation("Llm NER backend selected but NerConfig.llm is None".to_string())
                })?;
                Ok(Arc::new(crate::text::ner::llm::LlmBackend::new(llm)))
            }
            #[cfg(not(all(feature = "ner-llm", not(all(target_os = "android", target_arch = "x86_64")))))]
            {
                Err(crate::XbergError::MissingDependency(
                    "ner-llm feature is not enabled — rebuild xberg with --features ner-llm".to_string(),
                ))
            }
        }
    }
}

/// Register the default NER post-processor with the global registry.
///
/// Replaces any post-processor registered under the same name.
#[cfg_attr(alef, alef(skip))]
pub fn register() -> Result<()> {
    replace_builtin_post_processor(Arc::new(NerProcessor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn processor_metadata_is_correct() {
        let p = NerProcessor;
        assert_eq!(p.name(), "ner");
        assert_eq!(p.processing_stage(), ProcessingStage::Middle);
    }

    #[cfg(feature = "ner-onnx")]
    #[tokio::test]
    async fn the_ner_model_is_requested_with_its_cache_dir_and_the_extraction_acceleration() {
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
            ner: Some(NerConfig {
                cache_dir: Some("/srv/models".into()),
                ..Default::default()
            }),
            acceleration: Some(acceleration.clone()),
            ..Default::default()
        };

        backend_requests::arm();
        let outcome = NerProcessor.process(&mut result, &config).await;

        assert!(outcome.is_err());
        assert_eq!(
            backend_requests::take(),
            vec![(Some(std::path::PathBuf::from("/srv/models")), Some(acceleration))]
        );
    }

    #[cfg(all(
        feature = "ner-llm",
        not(target_arch = "wasm32"),
        not(all(target_os = "android", target_arch = "x86_64"))
    ))]
    #[tokio::test]
    async fn llm_usage_of_the_ner_request_is_recorded_on_the_document() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, llm) = answering_once(billed_reply(Some("{\"entities\":[]}"), "stop")).await;
        let mut result = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(llm),
                ..Default::default()
            }),
            ..Default::default()
        };

        NerProcessor
            .process(&mut result, &config)
            .await
            .expect("detection succeeds");

        let usage = result.llm_usage.expect("the request was billed");
        let billed: Vec<(&str, Option<u64>)> = usage
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14))]);
    }

    #[cfg(all(
        feature = "ner-llm",
        not(target_arch = "wasm32"),
        not(all(target_os = "android", target_arch = "x86_64"))
    ))]
    #[tokio::test]
    async fn llm_usage_of_a_failed_ner_request_is_recorded_on_the_document() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, llm) = answering_once(billed_reply(Some("not json"), "stop")).await;
        let mut result = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let config = ExtractionConfig {
            ner: Some(NerConfig {
                backend: NerBackendKind::Llm,
                llm: Some(llm),
                ..Default::default()
            }),
            ..Default::default()
        };

        NerProcessor
            .process(&mut result, &config)
            .await
            .expect_err("the reply is not the requested JSON");

        let usage = result.llm_usage.expect("the request was billed");
        let billed: Vec<(&str, Option<u64>)> = usage
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14))]);
    }

    #[test]
    fn should_process_only_when_ner_configured() {
        let p = NerProcessor;
        let result = ExtractedDocument {
            content: "Alice works at Acme".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        assert!(!p.should_process(&result, &ExtractionConfig::default()));

        let cfg = ExtractionConfig {
            ner: Some(NerConfig::default()),
            ..Default::default()
        };
        assert!(p.should_process(&result, &cfg));
    }
}
