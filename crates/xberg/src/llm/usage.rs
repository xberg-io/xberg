//! Helpers for extracting LLM usage metadata from liter-llm responses.

use crate::types::LlmUsage;

#[derive(Debug, thiserror::Error)]
#[error("LLM attempt metadata")]
struct FailedLlmAttempt {
    usage: LlmUsage,
    #[source]
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

/// Return usage retained on a failed LLM response. ~keep
///
/// Inspects the immediate metadata source attached to a `Parsing` or `Ocr` error. Returns
/// `None` for unrelated errors or failures before a provider response was decoded.
/// Returns an owned metadata snapshot with no prompt or response content.
///
/// # Examples
///
/// ```
/// use xberg::{XbergError, llm::usage::usage_from_error};
///
/// let error = XbergError::parsing("unrelated parsing failure");
/// assert!(usage_from_error(&error).is_none());
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn usage_from_error(error: &crate::XbergError) -> Option<LlmUsage> {
    std::error::Error::source(error)?
        .downcast_ref::<FailedLlmAttempt>()
        .map(|attempt| attempt.usage.clone())
}

/// Reports whether the provider stopped the answer at the token limit, leaving it incomplete.
#[cfg_attr(alef, alef(skip))]
pub fn is_truncated(usage: &LlmUsage) -> bool {
    is_token_limit(usage.finish_reason.as_deref())
}

/// [`is_truncated`] for the finish reason of a reply, which a host client may report without usage.
pub(crate) fn is_token_limit(finish_reason: Option<&str>) -> bool {
    finish_reason == Some("length")
}

pub(crate) fn with_usage(error: crate::XbergError, usage: Option<LlmUsage>) -> crate::XbergError {
    match (error, usage) {
        (crate::XbergError::Parsing { message, source }, Some(usage)) => {
            crate::XbergError::parsing_with_source(message, FailedLlmAttempt { usage, source })
        }
        (crate::XbergError::Ocr { message, source }, Some(usage)) => {
            crate::XbergError::ocr_with_source(message, FailedLlmAttempt { usage, source })
        }
        (error, _) => error,
    }
}

/// Extract usage metadata from a chat completion response.
pub(crate) fn extract_usage_from_chat(response: &liter_llm::ChatCompletionResponse, source: &str) -> Option<LlmUsage> {
    Some(LlmUsage {
        model: response.model.clone(),
        source: source.to_string(),
        input_tokens: response.usage.as_ref().map(|u| u.prompt_tokens),
        output_tokens: response.usage.as_ref().map(|u| u.completion_tokens),
        total_tokens: response.usage.as_ref().map(|u| u.total_tokens),
        estimated_cost: response.estimated_cost(),
        finish_reason: response
            .choices
            .first()
            .and_then(|c| c.finish_reason.as_ref())
            .map(|fr| format!("{fr:?}").to_lowercase()),
    })
}

/// Extract usage metadata from an embedding response.
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings"),
    not(target_arch = "wasm32")
))]
pub(crate) fn extract_usage_from_embedding(response: &liter_llm::EmbeddingResponse, source: &str) -> Option<LlmUsage> {
    Some(LlmUsage {
        model: response.model.clone(),
        source: source.to_string(),
        input_tokens: response.usage.as_ref().map(|u| u.prompt_tokens),
        output_tokens: response.usage.as_ref().map(|u| u.completion_tokens),
        total_tokens: response.usage.as_ref().map(|u| u.total_tokens),
        estimated_cost: response.estimated_cost(),
        finish_reason: None,
    })
}

/// The usage a failed captioning call was billed, labelled as captioning.
#[cfg(feature = "captioning")]
pub(crate) fn failed_caption_usage(error: &crate::XbergError) -> Option<LlmUsage> {
    usage_from_error(error).map(|usage| LlmUsage {
        source: "captioning".to_owned(),
        ..usage
    })
}

/// Append an `LlmUsage` entry to an `ExtractedDocument`, lazily initializing the vec.
pub(crate) fn push_llm_usage(result: &mut crate::ExtractedDocument, usage: Option<LlmUsage>) {
    if let Some(u) = usage {
        result.llm_usage.get_or_insert_with(Vec::new).push(u);
    }
}

/// Record what a stage was billed before `error` stopped it: the calls that succeeded and the
/// failed reply, when the error carries its usage.
#[cfg(any(feature = "classification", feature = "translation"))]
pub(crate) fn record_failed_stage(
    result: &mut crate::ExtractedDocument,
    completed: Vec<LlmUsage>,
    error: &crate::XbergError,
) {
    for usage in completed.into_iter().chain(usage_from_error(error)) {
        push_llm_usage(result, Some(usage));
    }
}

/// Mock provider replies that are billed, for the tests of the callers that keep the usage.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_support {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::core::config::LlmConfig;

    /// A reply billed 14 tokens. `None` is a `"content": null` reply.
    pub(crate) fn billed_reply(content: Option<&str>, finish_reason: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": content},
                "finish_reason": finish_reason
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14}
        }))
    }

    pub(crate) fn config_for(server: &MockServer) -> LlmConfig {
        LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            api_key: Some("test-key".to_owned()),
            base_url: Some(server.uri()),
            load_env: Some(false),
            max_retries: Some(0),
            ..Default::default()
        }
    }

    /// A provider that gives `reply` to exactly one request.
    pub(crate) async fn answering_once(reply: ResponseTemplate) -> (MockServer, LlmConfig) {
        let server = MockServer::start().await;
        Mock::given(any()).respond_with(reply).expect(1).mount(&server).await;
        let config = config_for(&server);
        (server, config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_attempt_retains_existing_parsing_message_and_source() {
        let original = crate::XbergError::parsing_with_source(
            "safe parsing failure",
            std::io::Error::other("safe underlying failure"),
        );
        let error = with_usage(original, Some(LlmUsage::default()));
        assert_eq!(error.to_string(), "Parsing error: safe parsing failure");
        let metadata = std::error::Error::source(&error).expect("metadata source");
        assert_eq!(metadata.to_string(), "LLM attempt metadata");
        assert_eq!(
            metadata.source().expect("original source").to_string(),
            "safe underlying failure"
        );
        assert!(usage_from_error(&error).is_some());
    }

    #[test]
    fn failed_attempt_retains_an_ocr_error() {
        let original = crate::XbergError::ocr_with_source("no text", std::io::Error::other("cause"));
        let usage = LlmUsage {
            input_tokens: Some(9),
            ..Default::default()
        };
        let error = with_usage(original, Some(usage));
        assert!(matches!(error, crate::XbergError::Ocr { .. }), "{error}");
        assert_eq!(error.to_string(), "OCR error: no text");
        assert_eq!(usage_from_error(&error).and_then(|usage| usage.input_tokens), Some(9));
    }
}
