//! Summarisation post-processor.
//!
//! Runs at [`ProcessingStage::Middle`]. Triggers when
//! [`ExtractionConfig::summarization`] is `Some`. Dispatches on
//! [`SummaryStrategy`]:
//!
//! - [`SummaryStrategy::Extractive`] — pure-Rust TextRank via
//!   [`crate::text::summarization::textrank::summarize`]. Deterministic and
//!   available in every build.
//! - [`SummaryStrategy::Abstractive`] — LLM-driven via
//!   [`crate::text::summarization::llm::summarize_with_llm`]. Requires both
//!   the `summarization-llm` cargo feature and an `llm` config slot on
//!   [`crate::core::config::SummarizationConfig`]. When the feature is absent
//!   or `llm` is `None`, the processor returns a validation error so callers
//!   notice the misconfiguration.

use std::sync::Arc;

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::plugins::processor::replace_builtin_post_processor;
use crate::plugins::{Plugin, PostProcessor, ProcessingStage};
use crate::types::ExtractedDocument;
use crate::types::summary::{DocumentSummary, SummaryStrategy};
use async_trait::async_trait;

/// Post-processor that produces a [`DocumentSummary`] for the extraction result.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct SummarizationProcessor;

impl Plugin for SummarizationProcessor {
    fn name(&self) -> &str {
        "summarization"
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
impl PostProcessor for SummarizationProcessor {
    async fn process(&self, result: &mut ExtractedDocument, config: &ExtractionConfig) -> Result<()> {
        let summarization_config = match &config.summarization {
            Some(cfg) => cfg,
            None => return Ok(()),
        };

        if result.content.trim().is_empty() {
            return Ok(());
        }

        match summarization_config.strategy {
            SummaryStrategy::Extractive => run_extractive(result, config, summarization_config.max_tokens).await,
            SummaryStrategy::Abstractive => run_abstractive(result, summarization_config).await,
        }
    }

    fn processing_stage(&self) -> ProcessingStage {
        ProcessingStage::Middle
    }

    fn should_process(&self, _result: &ExtractedDocument, config: &ExtractionConfig) -> bool {
        config.summarization.is_some()
    }
}

async fn run_extractive(
    result: &mut ExtractedDocument,
    config: &ExtractionConfig,
    max_tokens: Option<u32>,
) -> Result<()> {
    // The time limit can fire while the summary is computed off the async worker; counting as a page
    // loop makes it wait for the document instead of discarding it.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    let _stoppable = config
        .runtime
        .cancel_token
        .as_ref()
        .map(crate::cancellation::CancellationToken::enter_page_loop);
    #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
    let _ = config;

    let language = result
        .detected_languages
        .as_ref()
        .and_then(|langs| langs.first())
        .map(String::as_str);

    let summarize = crate::text::summarization::textrank::summarize;
    let summary_text = crate::core::runtime::offload_cpu(
        result.content.len(),
        || {
            #[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
            crate::core::pipeline::offload_log::note("textrank", config);
            let (content, language) = (result.content.clone(), language.map(str::to_owned));
            move || Ok(summarize(&content, language.as_deref(), max_tokens))
        },
        || Ok(summarize(&result.content, language, max_tokens)),
    )
    .await?;
    apply_extractive_summary(result, summary_text);
    Ok(())
}

/// Apply the outcome of TextRank extractive summarisation to `result`.
///
/// `summary_text` is `None` (or, defensively, `Some("")`) when the summariser
/// could not produce output for this document. Previously this was masked by
/// `.unwrap_or_default()` and silently left `result.summary` unset with no
/// signal to the caller, unlike the abstractive branch which pushes a
/// `ProcessingWarning` on failure (#257). Mirror that behaviour here so the
/// caller can distinguish "no summary produced" from "summariser errored".
fn apply_extractive_summary(result: &mut ExtractedDocument, summary_text: Option<String>) {
    let summary_text = match summary_text {
        Some(text) if !text.is_empty() => text,
        _ => {
            crate::core::diagnostics::push_warning(
                &mut result.processing_warnings,
                "summarization_extractive",
                "Extractive summarisation produced no output for this document",
            );
            return;
        }
    };

    let token_count = crate::text::summarization::textrank::token_count(&summary_text);
    result.summary = Some(DocumentSummary {
        text: summary_text,
        strategy: SummaryStrategy::Extractive,
        token_count: Some(token_count),
    });
}

#[cfg(feature = "summarization-llm")]
async fn run_abstractive(
    result: &mut ExtractedDocument,
    summarization_config: &crate::core::config::SummarizationConfig,
) -> Result<()> {
    use crate::types::ProcessingWarning;
    use std::borrow::Cow;

    let llm_config = summarization_config.llm.as_ref().ok_or_else(|| {
        crate::XbergError::validation(
            "Abstractive summarisation requires `SummarizationConfig.llm` to be set".to_string(),
        )
    })?;

    let outcome = crate::text::summarization::llm::summarize_with_llm(
        &result.content,
        llm_config,
        summarization_config.max_tokens,
    )
    .await;

    let (text, usage, truncated) = match outcome {
        Ok(reply) => reply,
        Err(e) => {
            crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
            crate::llm::usage::push_llm_usage(result, crate::llm::usage::usage_from_error(&e));
            result.processing_warnings.push(ProcessingWarning {
                source: Cow::Borrowed("summarization_abstractive"),
                message: Cow::Owned(format!("LLM summarisation failed: {e}")),
            });
            return Ok(());
        }
    };

    crate::llm::usage::push_llm_usage(result, usage);
    if truncated {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "summarization_abstractive",
            "summary was cut off at the token limit",
        );
    }

    if text.is_empty() {
        return Ok(());
    }

    let token_count = crate::text::summarization::textrank::token_count(&text);
    result.summary = Some(DocumentSummary {
        text,
        strategy: SummaryStrategy::Abstractive,
        token_count: Some(token_count),
    });

    Ok(())
}

#[cfg(not(feature = "summarization-llm"))]
async fn run_abstractive(
    _result: &mut ExtractedDocument,
    _summarization_config: &crate::core::config::SummarizationConfig,
) -> Result<()> {
    Err(crate::XbergError::validation(
        "Abstractive summarisation requires the `summarization-llm` cargo feature".to_string(),
    ))
}

/// Register the default summarisation post-processor with the global registry.
///
/// Replaces any post-processor registered under the same name.
#[cfg_attr(alef, alef(skip))]
pub fn register() -> Result<()> {
    replace_builtin_post_processor(Arc::new(SummarizationProcessor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::SummarizationConfig;
    use std::borrow::Cow;

    const PARAGRAPH: &str = "Machine learning is a branch of artificial intelligence. \
        It focuses on building systems that learn from data. \
        Deep learning is a subset of machine learning. \
        Neural networks are inspired by the human brain.";

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[test]
    fn large_text_summarized_off_the_worker_matches_the_inline_summary() {
        let content = format!("{PARAGRAPH} ").repeat(400);
        assert!(content.len() >= crate::core::runtime::OFFLOAD_MIN_TEXT_BYTES);
        let expected = crate::text::summarization::textrank::summarize(&content, None, Some(64));
        let token = crate::cancellation::CancellationToken::new();
        let config = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                strategy: SummaryStrategy::Extractive,
                max_tokens: Some(64),
                ..Default::default()
            }),
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content,
            ..Default::default()
        };

        let offloaded = crate::core::runtime::block_on_shared_runtime(async {
            crate::core::pipeline::offload_log::take();
            SummarizationProcessor.process(&mut result, &config).await.unwrap();
            crate::core::pipeline::offload_log::take()
        })
        .unwrap();

        assert_eq!(offloaded, [("textrank", true)]);
        assert!(!token.page_loop_running(), "the mark ends with the summary");
        assert_eq!(result.summary.map(|summary| summary.text), expected);
        assert!(expected.is_some());
    }

    #[tokio::test]
    async fn extractive_processor_populates_summary() {
        let processor = SummarizationProcessor;
        let config = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                strategy: SummaryStrategy::Extractive,
                max_tokens: Some(40),
                llm: None,
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            detected_languages: Some(vec!["en".to_string()]),
            ..Default::default()
        };

        processor.process(&mut result, &config).await.unwrap();
        let summary = result.summary.as_ref().expect("summary populated");
        assert_eq!(summary.strategy, SummaryStrategy::Extractive);
        assert!(!summary.text.is_empty());
    }

    #[cfg(all(feature = "summarization-llm", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_truncated_summary_is_kept_with_one_warning() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::stopping("Half a summ", "length", None);
        let config = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                strategy: SummaryStrategy::Abstractive,
                max_tokens: None,
                llm: Some(crate::core::config::LlmConfig {
                    model: "openai/gpt-4o-mini".to_string(),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            ..Default::default()
        };

        scoped(client.slot(), SummarizationProcessor.process(&mut result, &config))
            .await
            .expect("summarization succeeds");

        assert_eq!(result.summary.expect("summary is kept").text, "Half a summ");
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "summarization_abstractive");
        assert_eq!(
            result.processing_warnings[0].message,
            "summary was cut off at the token limit"
        );
    }

    #[cfg(all(feature = "summarization-llm", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_failed_summary_keeps_its_usage() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};

        let (_server, llm) = answering_once(billed_reply(None, "stop")).await;
        let config = ExtractionConfig {
            summarization: Some(SummarizationConfig {
                strategy: SummaryStrategy::Abstractive,
                max_tokens: None,
                llm: Some(llm),
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            ..Default::default()
        };

        SummarizationProcessor
            .process(&mut result, &config)
            .await
            .expect("a failed summary is a warning");

        assert!(result.summary.is_none());
        let usage = result.llm_usage.expect("the failed request was billed");
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].source, "summarisation_abstractive");
        assert_eq!(usage[0].total_tokens, Some(14));
    }

    #[tokio::test]
    async fn no_config_means_no_summary() {
        let processor = SummarizationProcessor;
        let config = ExtractionConfig::default();
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        processor.process(&mut result, &config).await.unwrap();
        assert!(result.summary.is_none());
    }

    #[tokio::test]
    async fn empty_content_skips() {
        let processor = SummarizationProcessor;
        let config = ExtractionConfig {
            summarization: Some(SummarizationConfig::default()),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            content: String::new(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        processor.process(&mut result, &config).await.unwrap();
        assert!(result.summary.is_none());
    }

    #[test]
    fn stage_is_middle() {
        assert_eq!(SummarizationProcessor.processing_stage(), ProcessingStage::Middle);
    }

    #[test]
    fn plugin_metadata() {
        let p = SummarizationProcessor;
        assert_eq!(p.name(), "summarization");
        assert!(!p.version().is_empty());
    }

    #[test]
    fn should_warn_when_extractive_summariser_produces_no_output() {
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        apply_extractive_summary(&mut result, None);

        assert!(result.summary.is_none(), "no summary should be set on failure");
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "summarization_extractive");
        assert_eq!(
            result.processing_warnings[0].message,
            "Extractive summarisation produced no output for this document"
        );
    }

    #[test]
    fn should_warn_when_extractive_summariser_returns_empty_string() {
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        apply_extractive_summary(&mut result, Some(String::new()));

        assert!(result.summary.is_none());
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "summarization_extractive");
    }

    #[test]
    fn should_set_summary_and_emit_no_warning_when_summariser_succeeds() {
        let mut result = ExtractedDocument {
            content: PARAGRAPH.to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        apply_extractive_summary(&mut result, Some("Machine learning is great.".to_string()));

        assert!(result.processing_warnings.is_empty());
        let summary = result.summary.as_ref().expect("summary populated");
        assert_eq!(summary.text, "Machine learning is great.");
        assert_eq!(summary.strategy, SummaryStrategy::Extractive);
        assert_eq!(summary.token_count, Some(4));
    }
}
