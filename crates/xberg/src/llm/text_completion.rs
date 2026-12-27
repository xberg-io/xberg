//! Plain text completion helper for LLM-driven post-processors.
//!
//! Wraps a chat request that takes free-form text and returns the
//! assistant text. Used by translation and summarisation-abstractive
//! post-processors; not constrained by a JSON schema.

use crate::core::config::LlmConfig;
use crate::engine::seams::{ChatPart, ChatRequest};
use crate::error::{ClassifiedFailure, FailureKind};
use crate::types::LlmUsage;

/// Send a single user prompt to the configured LLM and return the response text
/// along with the captured usage metadata.
///
/// The `source` argument labels the [`LlmUsage`] entry that is returned so
/// callers can aggregate per-feature spend (`"translation"`, `"summarisation"`,
/// etc.). The helper performs a single non-streaming chat completion request.
///
/// # Errors
///
/// Returns an error if the LLM client cannot be constructed, the request fails,
/// or the response does not contain assistant content. `failure_kind()` on the error is
/// `Transport`, `RateLimited`, `Rejected` or `Timeout` for a failed request and `Decode` for an
/// unusable response.
///
/// The request goes to the default client, also during an extraction of an engine with an
/// injected [`LlmClient`](crate::engine::seams::LlmClient).
#[cfg_attr(alef, alef(skip))]
pub async fn complete_text(
    llm_config: &LlmConfig,
    prompt: &str,
    source: &str,
) -> crate::Result<(String, Option<LlmUsage>)> {
    let completion = super::transport::detached(complete_text_with(llm_config, None, prompt, source)).await?;
    Ok((completion.text, completion.usage))
}

/// The answer to one text request.
pub(crate) struct TextCompletion {
    pub text: String,
    pub usage: Option<LlmUsage>,
    /// The provider stopped at the token limit, so `text` is incomplete.
    #[cfg_attr(not(any(feature = "translation", feature = "summarization-llm")), allow(dead_code))]
    pub truncated: bool,
}

/// [`complete_text`] through the running operation's client, with a system message.
pub(crate) async fn complete_text_with(
    llm_config: &LlmConfig,
    system: Option<&str>,
    user: &str,
    source: &str,
) -> crate::Result<TextCompletion> {
    let mut request = ChatRequest::new(vec![ChatPart::Text(user.to_owned())], source);
    request.system = system.map(str::to_owned);
    let (response, usage) = super::transport::chat(llm_config, request).await.map_err(|error| {
        super::transport::rewrap_provider_error(error, |message, cause| {
            crate::XbergError::parsing_with_source(
                format!("LLM text completion request failed ({source}): {message}"),
                cause,
            )
        })
    })?;

    let text = response.content.map(|s| s.trim().to_string()).ok_or_else(|| {
        let message = format!(
            "LLM text completion ({source}) returned no content (model={}, {} choices)",
            llm_config.model, response.choice_count
        );
        let cause = ClassifiedFailure::new(FailureKind::Decode, message.clone(), None);
        super::usage::with_usage(crate::XbergError::parsing_with_source(message, cause), usage.clone())
    })?;

    Ok(TextCompletion {
        text,
        usage,
        truncated: super::usage::is_token_limit(response.finish_reason.as_deref()),
    })
}

#[cfg(all(test, feature = "api"))]
mod tests {
    use super::*;

    /// End-to-end guard on the *wiring*, not just the helper: the unit tests around
    /// `client::apply_request_time_params` would stay green if a request builder stopped
    /// calling it, which is exactly how `top_p`/`stop`/`seed`/`presence_penalty`/
    /// `frequency_penalty` came to be accepted by every config file and binding while
    /// never reaching a provider. This asserts on the JSON that actually goes on the wire.
    #[tokio::test]
    async fn should_send_every_request_time_param_on_the_wire() {
        use axum::{Router, routing::post};
        use tokio::sync::mpsc;

        let (tx, mut rx) = mpsc::unbounded_channel::<serde_json::Value>();

        let app = Router::new().fallback(post(move |body: axum::extract::Json<serde_json::Value>| async move {
            let _ = tx.send(body.0);
            axum::response::Json(serde_json::json!({
                "id": "test",
                "object": "chat.completion",
                "created": 12345,
                "model": "test",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }]
            }))
        }));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let config = LlmConfig {
            model: "openai/gpt-4o".to_string(),
            api_key: Some("test-api-key".to_string()),
            base_url: Some(format!("http://{}/v1/", addr)),
            temperature: Some(0.7),
            max_tokens: Some(1024),
            top_p: Some(0.9),
            stop: Some(vec!["[END]".to_string()]),
            seed: Some(42),
            presence_penalty: Some(0.5),
            frequency_penalty: Some(-0.5),
            ..LlmConfig::default()
        };

        complete_text(&config, "hello", "test").await.expect("request failed");

        let sent = tokio::time::timeout(tokio::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("timed out waiting for the request body")
            .expect("no request body received");

        assert_eq!(sent["temperature"], serde_json::json!(0.7));
        assert_eq!(sent["max_tokens"], serde_json::json!(1024));
        assert_eq!(sent["top_p"], serde_json::json!(0.9));
        assert_eq!(sent["stop"], serde_json::json!(["[END]"]));
        assert_eq!(sent["seed"], serde_json::json!(42));
        assert_eq!(sent["presence_penalty"], serde_json::json!(0.5));
        assert_eq!(sent["frequency_penalty"], serde_json::json!(-0.5));
    }
}

/// Each provider entry point against a mock that fails the request or answers with a response it
/// cannot use.
#[cfg(all(test, feature = "api"))]
mod failure_kind_tests {
    use crate::core::config::LlmConfig;
    use crate::error::FailureKind;

    async fn mock_provider(status: axum::http::StatusCode, body: &'static str, model: &str) -> LlmConfig {
        let app = axum::Router::new()
            .fallback(move || async move { (status, [(axum::http::header::CONTENT_TYPE, "application/json")], body) });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        LlmConfig {
            model: model.to_string(),
            api_key: Some("test-api-key".to_string()),
            base_url: Some(format!("http://{address}/v1/")),
            max_retries: Some(0),
            ..LlmConfig::default()
        }
    }

    async fn unavailable(model: &str) -> LlmConfig {
        mock_provider(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"message":"unavailable"}}"#,
            model,
        )
        .await
    }

    fn assert_transport(error: crate::XbergError) {
        assert_eq!(error.failure_kind(), Some(FailureKind::Transport), "{error}");
        assert!(error.is_retryable(), "{error}");
    }

    fn assert_decode(error: crate::XbergError) {
        assert_eq!(error.failure_kind(), Some(FailureKind::Decode), "{error}");
        assert!(!error.is_retryable(), "{error}");
    }

    const CHAT_MODEL: &str = "openai/gpt-4o";
    const NOT_JSON_CONTENT: &str = r#"{"id":"t","object":"chat.completion","created":1,"model":"t",
        "choices":[{"index":0,"message":{"role":"assistant","content":"not json"},"finish_reason":"stop"}]}"#;
    const NO_CHOICES: &str = r#"{"id":"t","object":"chat.completion","created":1,"model":"t","choices":[]}"#;

    #[tokio::test]
    async fn failure_kind_of_a_json_schema_completion() {
        let schema = serde_json::json!({"type": "object"});
        let complete = |config: LlmConfig| {
            let schema = schema.clone();
            async move {
                crate::llm::structured::complete_with_json_schema(&config, "p", "s", &schema, "test")
                    .await
                    .unwrap_err()
            }
        };

        assert_transport(complete(unavailable(CHAT_MODEL).await).await);
        let invalid = mock_provider(axum::http::StatusCode::OK, NOT_JSON_CONTENT, CHAT_MODEL).await;
        assert_decode(complete(invalid).await);
    }

    #[tokio::test]
    async fn failure_kind_of_a_structured_extraction() {
        let extract = |llm: LlmConfig| async move {
            let config = crate::core::config::llm::StructuredExtractionConfig {
                schema: serde_json::json!({"type": "object"}),
                llm,
                ..Default::default()
            };
            crate::llm::structured::extract_structured("text", &config)
                .await
                .unwrap_err()
        };

        assert_transport(extract(unavailable(CHAT_MODEL).await).await);
        let invalid = mock_provider(axum::http::StatusCode::OK, NOT_JSON_CONTENT, CHAT_MODEL).await;
        assert_decode(extract(invalid).await);
    }

    #[tokio::test]
    async fn failure_kind_of_a_text_completion() {
        let complete = |config: LlmConfig| async move { super::complete_text(&config, "p", "test").await.unwrap_err() };

        assert_transport(complete(unavailable(CHAT_MODEL).await).await);
        let empty = mock_provider(axum::http::StatusCode::OK, NO_CHOICES, CHAT_MODEL).await;
        assert_decode(complete(empty).await);
    }

    #[tokio::test]
    async fn a_text_completion_without_content_keeps_its_usage() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, config) = answering_once(billed_reply(None, "stop")).await;

        let error = super::complete_text(&config, "p", "test").await.unwrap_err();

        assert_decode_message(&error, "returned no content");
        let usage = crate::llm::usage::usage_from_error(&error).expect("usage of the empty reply");
        assert_eq!(usage.total_tokens, Some(14));
    }

    #[tokio::test]
    async fn a_vlm_ocr_read_without_content_keeps_its_usage() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let (_server, config) = answering_once(billed_reply(None, "stop")).await;

        let error = crate::llm::vlm_ocr::vlm_ocr(b"image", "image/png", "eng", &config, None, Default::default())
            .await
            .unwrap_err();

        assert_decode_message(&error, "returned no content");
        let usage = crate::llm::usage::usage_from_error(&error).expect("usage of the empty reply");
        assert_eq!(usage.total_tokens, Some(14));
    }

    fn assert_decode_message(error: &crate::XbergError, message: &str) {
        assert_eq!(error.failure_kind(), Some(FailureKind::Decode), "{error}");
        assert!(error.to_string().contains(message), "{error}");
    }

    #[tokio::test]
    async fn failure_kind_of_a_vlm_ocr_read() {
        let read = |config: LlmConfig| async move {
            crate::llm::vlm_ocr::vlm_ocr(b"image", "image/png", "eng", &config, None, Default::default())
                .await
                .unwrap_err()
        };

        assert_transport(read(unavailable(CHAT_MODEL).await).await);
        let empty = mock_provider(axum::http::StatusCode::OK, NO_CHOICES, CHAT_MODEL).await;
        assert_decode(read(empty).await);
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[tokio::test]
    async fn failure_kind_of_a_provider_embedding() {
        const MODEL: &str = "openai/text-embedding-3-small";
        const WRONG_INDEX: &str = r#"{"object":"list","model":"t",
            "data":[{"object":"embedding","index":5,"embedding":[1.0]}],
            "usage":{"prompt_tokens":1,"total_tokens":1}}"#;
        let embed = |config: LlmConfig| async move {
            crate::llm::vlm_embeddings::embed_via_llm(&["text"], &config, false, None, 0, &mut Vec::new())
                .await
                .unwrap_err()
        };

        assert_transport(embed(unavailable(MODEL).await).await);
        let invalid = mock_provider(axum::http::StatusCode::OK, WRONG_INDEX, MODEL).await;
        assert_decode(embed(invalid).await);
    }

    #[cfg(feature = "reranker")]
    #[tokio::test]
    async fn failure_kind_of_a_provider_rerank() {
        const MODEL: &str = "cohere/rerank-english-v3.0";
        let rerank = |config: LlmConfig| async move {
            crate::llm::rerank::rerank_via_llm("query", &["document".to_string()], &config, None)
                .await
                .unwrap_err()
        };

        assert_transport(rerank(unavailable(MODEL).await).await);
        let undecodable = mock_provider(axum::http::StatusCode::OK, "not json", MODEL).await;
        assert_decode(rerank(undecodable).await);
    }
}
