//! The [`LlmClient`] seam: the transport for chat, embedding and rerank requests.
//!
//! The in-core default is [`LiterLlmClient`]. A host injects its own with
//! [`EngineBuilder::with_llm_client`](crate::engine::EngineBuilder::with_llm_client) to budget, audit
//! or reroute requests. Provider-specific request shaping belongs to the client; checking the reply
//! belongs to the caller.
//!
//! Gated behind `liter-llm` and unavailable on wasm32, like the [`llm`](crate::llm) module the
//! default is built on.

use async_trait::async_trait;
use bytes::Bytes;
use serde_json::Value;

use crate::core::config::LlmConfig;
use crate::types::LlmUsage;
use crate::{Result, XbergError};

/// One chat completion, in provider-neutral form.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ChatRequest {
    /// Instructions sent as a system message.
    pub system: Option<String>,
    /// The content of the single user message, in order.
    pub parts: Vec<ChatPart>,
    /// The shape the reply must take.
    pub response_format: ChatResponseFormat,
    /// Takes the place of [`LlmConfig::temperature`] when set.
    pub temperature: Option<f64>,
    /// Takes the place of [`LlmConfig::max_tokens`] when set.
    pub max_tokens: Option<u64>,
    /// Label of the stage asking, recorded as [`LlmUsage::source`].
    pub source: String,
}

impl ChatRequest {
    /// A free-text request with no system message and the configuration's sampling parameters.
    pub fn new(parts: Vec<ChatPart>, source: impl Into<String>) -> Self {
        Self {
            system: None,
            parts,
            response_format: ChatResponseFormat::Text,
            temperature: None,
            max_tokens: None,
            source: source.into(),
        }
    }
}

/// One piece of a user message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ChatPart {
    /// Plain text.
    Text(String),
    /// An encoded image.
    Image {
        /// MIME type of `data`, such as `image/png`.
        mime_type: String,
        /// The encoded image.
        data: Bytes,
    },
}

/// The shape a chat reply must take.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum ChatResponseFormat {
    /// Free text.
    #[default]
    Text,
    /// JSON obeying `schema`.
    JsonSchema {
        /// Schema name; the client adapts it to what the provider accepts.
        name: String,
        /// Schema description passed to the provider.
        description: Option<String>,
        /// The caller's JSON schema.
        schema: Value,
        /// Whether to ask the provider to enforce the schema.
        strict: bool,
    },
}

/// The reply to a [`ChatRequest`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ChatResponse {
    /// Text of the first choice, absent when the reply holds none.
    pub content: Option<String>,
    /// Number of choices in the reply.
    pub choice_count: usize,
    /// The model that answered.
    pub model: String,
    /// Lowercase; "length" means the answer hit the token limit.
    pub finish_reason: Option<String>,
}

impl ChatResponse {
    /// A reply with one choice, or none when `content` is `None`, and no finish reason.
    pub fn new(content: Option<String>, model: impl Into<String>) -> Self {
        Self {
            choice_count: usize::from(content.is_some()),
            content,
            model: model.into(),
            finish_reason: None,
        }
    }
}

/// Texts to embed in one request.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EmbedRequest {
    /// The texts, one vector expected for each.
    pub inputs: Vec<String>,
    /// Label of the stage asking, recorded as [`LlmUsage::source`].
    pub source: String,
    /// The vector size to ask for, or `None` for the model's own. A longer vector is cut to it.
    pub dimensions: Option<usize>,
}

impl EmbedRequest {
    /// Embed `inputs` on behalf of `source`.
    pub fn new(inputs: Vec<String>, source: impl Into<String>) -> Self {
        Self {
            inputs,
            source: source.into(),
            dimensions: None,
        }
    }
}

/// The reply to an [`EmbedRequest`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EmbedResponse {
    /// `(index into the inputs, vector)` pairs, in any order and not yet checked.
    pub embeddings: Vec<(u32, Vec<f32>)>,
}

impl EmbedResponse {
    /// A reply holding `embeddings`.
    pub fn new(embeddings: Vec<(u32, Vec<f32>)>) -> Self {
        Self { embeddings }
    }
}

/// Documents to score against a query.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RerankRequest {
    /// The search query.
    pub query: String,
    /// The documents to score.
    pub documents: Vec<String>,
    /// Ask the provider for at most this many results.
    pub top_n: Option<usize>,
    /// Label of the stage asking, recorded as [`LlmUsage::source`].
    pub source: String,
}

impl RerankRequest {
    /// Score all of `documents` against `query` on behalf of `source`.
    pub fn new(query: impl Into<String>, documents: Vec<String>, source: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            documents,
            top_n: None,
            source: source.into(),
        }
    }
}

/// The reply to a [`RerankRequest`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RerankResponse {
    /// `(index into the documents, relevance)` pairs, in any order and not yet checked.
    pub scores: Vec<(u32, f64)>,
}

impl RerankResponse {
    /// A reply holding `scores`.
    pub fn new(scores: Vec<(u32, f64)>) -> Self {
        Self { scores }
    }
}

/// Sends LLM requests to a provider.
///
/// Every method is required: a client that left one out could silently bypass whatever it enforces
/// on the others.
///
/// The client's identity is not part of the engine cache key or the on-disk cache key. A host that
/// reroutes requests to different models sets
/// [`ExtractionConfig::cache_namespace`](crate::ExtractionConfig::cache_namespace).
///
/// A public function of this crate called from inside a method uses the default client, so an
/// implementation can serve a request through one of them.
///
/// # Thread safety
///
/// Implementations are `Send + Sync + 'static` and held behind
/// `Arc<dyn LlmClient>`; they may be called concurrently.
#[async_trait]
pub trait LlmClient: Send + Sync + 'static {
    /// Send one chat completion to the model named by `config`.
    ///
    /// # Errors
    ///
    /// Propagates client construction and request failures.
    async fn chat(&self, config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)>;

    /// Embed the request's texts with the model named by `config`.
    ///
    /// # Errors
    ///
    /// Propagates client construction and request failures.
    async fn embed(&self, config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)>;

    /// Score the request's documents with the model named by `config`.
    ///
    /// # Errors
    ///
    /// Propagates client construction and request failures.
    async fn rerank(&self, config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)>;
}

/// In-core default: the liter-llm-backed client.
///
/// A failed provider call is an [`XbergError::Parsing`] whose `failure_kind()` is `Transport`,
/// `RateLimited`, `Rejected`, `Timeout` or `Decode`. `embed` needs the `tokio-runtime` feature and
/// `embeddings` or `static-embeddings`, and `rerank` needs `reranker`; without them the method
/// returns [`XbergError::MissingDependency`].
#[derive(Debug, Default, Clone, Copy)]
pub struct LiterLlmClient;

#[async_trait]
impl LlmClient for LiterLlmClient {
    async fn chat(&self, config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)> {
        use liter_llm::LlmClient as _;

        let client = crate::llm::client::create_client(config)?;
        let (request, source) = provider_chat_request(config, request)?;
        let options = chat_call_options(config, &source);
        let response = client.chat_with(request, options).await.map_err(provider_error)?;
        let usage = crate::llm::usage::extract_usage_from_chat(&response, &source);
        let first = response.choices.first();
        let reply = ChatResponse {
            content: first
                .and_then(|choice| choice.message.content.as_ref().and_then(|content| content.as_text()))
                .map(|text| text.into_owned()),
            choice_count: response.choices.len(),
            model: response.model.clone(),
            finish_reason: first
                .and_then(|choice| choice.finish_reason.as_ref())
                .map(|reason| format!("{reason:?}").to_lowercase()),
        };
        Ok((reply, usage))
    }

    async fn embed(&self, config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
        provider_embed(config, request).await
    }

    async fn rerank(&self, config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
        provider_rerank(config, request).await
    }
}

fn provider_error(error: liter_llm::LiterLlmError) -> XbergError {
    XbergError::parsing_with_source(
        error.to_string(),
        crate::llm::provider_failure::ProviderCallFailure::new(error),
    )
}

/// The options of one chat call. The VLM OCR default timeout is set on the call, not on the
/// configuration, so every stage that uses one configuration shares one client.
fn chat_call_options(config: &LlmConfig, source: &str) -> liter_llm::CallOptions {
    let options = liter_llm::CallOptions::new();
    if config.timeout_secs.is_none() && source == "vlm_ocr" {
        let timeout = std::time::Duration::from_secs(crate::llm::vlm_ocr::DEFAULT_VLM_TIMEOUT_SECS);
        return options.with_timeout(timeout);
    }
    options
}

/// Returns the wire request and the usage label.
#[allow(clippy::field_reassign_with_default)]
fn provider_chat_request(
    config: &LlmConfig,
    request: ChatRequest,
) -> Result<(liter_llm::ChatCompletionRequest, String)> {
    let mut messages = Vec::with_capacity(2);
    if let Some(system) = request.system {
        messages.push(liter_llm::Message::System(liter_llm::SystemMessage {
            content: liter_llm::UserContent::Text(system),
            ..Default::default()
        }));
    }
    messages.push(liter_llm::Message::User(liter_llm::UserMessage {
        content: user_content(request.parts),
        name: None,
    }));

    let mut wire = liter_llm::ChatCompletionRequest::default();
    // ~keep No prefix normalization here: the client is built with `config.model` as its model
    // hint, and liter-llm strips a hint provider's `provider/` prefix itself whenever a
    // `base_url` is set, so OpenAI's own endpoint receives the bare model name (#1339, #3590).
    wire.model = crate::llm::client::request_model(config);
    wire.messages = messages;
    crate::llm::client::apply_request_time_params(&mut wire, config)?;
    wire.temperature = request.temperature.or(wire.temperature);
    wire.max_tokens = request.max_tokens.or(wire.max_tokens);
    wire.response_format = match request.response_format {
        ChatResponseFormat::Text => None,
        ChatResponseFormat::JsonSchema {
            name,
            description,
            schema,
            strict,
        } => Some(liter_llm::ResponseFormat::JsonSchema {
            json_schema: liter_llm::JsonSchemaFormat {
                name: crate::llm::structured::provider_schema_name(&name),
                description,
                schema: crate::llm::structured::sanitize_schema_for_provider(&schema, &config.model),
                strict: Some(strict),
            },
        }),
    };
    Ok((wire, request.source))
}

fn user_content(mut parts: Vec<ChatPart>) -> liter_llm::UserContent {
    if let [ChatPart::Text(text)] = parts.as_mut_slice() {
        return liter_llm::UserContent::Text(std::mem::take(text));
    }
    liter_llm::UserContent::Parts(parts.into_iter().map(content_part).collect())
}

fn content_part(part: ChatPart) -> liter_llm::ContentPart {
    use base64::Engine as _;

    match part {
        ChatPart::Text(text) => liter_llm::ContentPart::Text {
            text,
            cache_control: None,
        },
        ChatPart::Image { mime_type, data } => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
            liter_llm::ContentPart::ImageUrl {
                image_url: liter_llm::ImageUrl {
                    url: format!("data:{mime_type};base64,{encoded}"),
                    detail: None,
                },
                cache_control: None,
            }
        }
    }
}

#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
async fn provider_embed(config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
    use liter_llm::LlmClient as _;

    let client = crate::llm::client::create_client(config)?;
    let EmbedRequest {
        mut inputs,
        source,
        dimensions,
    } = request;
    let input = if inputs.len() == 1 {
        liter_llm::EmbeddingInput::Single(inputs.swap_remove(0))
    } else {
        liter_llm::EmbeddingInput::Multiple(inputs)
    };
    let wire = liter_llm::EmbeddingRequest {
        model: crate::llm::client::request_model(config),
        input,
        encoding_format: Some(liter_llm::EmbeddingFormat::Base64),
        dimensions: dimensions.map(|size| u32::try_from(size).unwrap_or(u32::MAX)),
        user: None,
        extra_body: config.extra_body.clone(),
    };
    let response = client.embed(wire).await.map_err(provider_error)?;
    let usage = crate::llm::usage::extract_usage_from_embedding(&response, &source);
    let embeddings = response
        .data
        .into_iter()
        .map(|object| (object.index, object.embedding))
        .collect();
    Ok((EmbedResponse { embeddings }, usage))
}

#[cfg(not(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
)))]
async fn provider_embed(_config: &LlmConfig, _request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
    Err(XbergError::MissingDependency(
        "Provider-hosted embeddings require the `tokio-runtime` feature and `embeddings` or `static-embeddings`"
            .to_owned(),
    ))
}

#[cfg(feature = "reranker")]
async fn provider_rerank(config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
    use liter_llm::LlmClient as _;

    let client = crate::llm::client::create_client(config)?;
    let wire = liter_llm::RerankRequest {
        model: crate::llm::client::request_model(config),
        query: request.query,
        documents: request
            .documents
            .into_iter()
            .map(liter_llm::RerankDocument::Text)
            .collect(),
        top_n: request.top_n.map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        return_documents: Some(false),
        extra_body: config.extra_body.clone(),
    };
    let response = client.rerank(wire).await.map_err(provider_error)?;
    let usage = crate::llm::rerank::extract_rerank_usage(&response, &config.model).map(|usage| LlmUsage {
        source: request.source,
        ..usage
    });
    let scores = response
        .results
        .into_iter()
        .map(|result| (result.index, result.relevance_score))
        .collect();
    Ok((RerankResponse { scores }, usage))
}

#[cfg(not(feature = "reranker"))]
async fn provider_rerank(_config: &LlmConfig, _request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
    Err(XbergError::MissingDependency(
        "Provider-hosted reranking requires the `reranker` feature".to_owned(),
    ))
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests {
    use super::*;
    use crate::FailureKind;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn config(server: &MockServer, model: &str) -> LlmConfig {
        LlmConfig {
            model: model.to_owned(),
            api_key: Some("test-key".to_owned()),
            base_url: Some(server.uri()),
            load_env: Some(false),
            max_retries: Some(0),
            temperature: Some(0.5),
            max_tokens: Some(100),
            ..Default::default()
        }
    }

    async fn reply_with(server: &MockServer, route: &str, response: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(response)
            .expect(1)
            .mount(server)
            .await;
    }

    async fn wire_body(server: &MockServer) -> Value {
        let requests = server.received_requests().await.expect("wire requests available");
        requests[0].body_json().expect("JSON request")
    }

    #[tokio::test]
    async fn chat_sends_the_system_message_image_and_overrides() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            "/chat/completions",
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "length"}],
                "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}
            })),
        )
        .await;
        let mut request = ChatRequest::new(
            vec![
                ChatPart::Text("Read it.".to_owned()),
                ChatPart::Image {
                    mime_type: "image/png".to_owned(),
                    data: Bytes::from_static(b"png"),
                },
            ],
            "vlm_ocr",
        );
        request.system = Some("Be exact.".to_owned());
        request.temperature = Some(0.0);

        let (response, usage) = LiterLlmClient
            .chat(&config(&server, "openai/gpt-4o-mini"), request)
            .await
            .expect("chat succeeds");

        assert_eq!(response.content.as_deref(), Some("ok"));
        assert_eq!(response.choice_count, 1);
        assert_eq!(response.model, "gpt-4o-mini");
        assert_eq!(response.finish_reason.as_deref(), Some("length"));
        let usage = usage.expect("usage");
        assert_eq!(usage.source, "vlm_ocr");
        assert_eq!((usage.input_tokens, usage.output_tokens), (Some(7), Some(3)));

        let body = wire_body(&server).await;
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["max_tokens"], 100);
        assert_eq!(body["messages"][0], json!({"role": "system", "content": "Be exact."}));
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["messages"][1]["content"][0]["text"], "Read it.");
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,cG5n"
        );
        assert!(body.get("response_format").is_none());
    }

    #[tokio::test]
    async fn a_provider_prefix_keeps_the_explicit_gateway_and_key() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            "/proxy/chat/completions",
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "model",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}]
            })),
        )
        .await;
        let mut config = config(&server, "modal/model");
        config.base_url = Some(format!("{}/proxy", server.uri()));
        let request = ChatRequest::new(vec![ChatPart::Text("hi".to_owned())], "test");

        LiterLlmClient
            .chat(&config, request)
            .await
            .expect("explicit gateway handles the request");

        let requests = server.received_requests().await.expect("wire requests available");
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].headers["authorization"], "Bearer test-key");
        let body: Value = requests[0].body_json().expect("JSON request");
        assert_eq!(body["model"], "model");
    }

    #[test]
    fn a_retired_provider_requires_an_explicit_endpoint() {
        let config = LlmConfig {
            model: "github/model".to_owned(),
            api_key: Some("test-key".to_owned()),
            load_env: Some(false),
            ..Default::default()
        };
        let Err(error) = crate::llm::client::create_client(&config) else {
            panic!("a retired provider must fail before building a client");
        };
        assert!(error.to_string().contains("has no built-in route"), "{error}");
    }

    #[test]
    fn only_a_vlm_ocr_call_without_a_timeout_gets_the_longer_one() {
        let unset = LlmConfig::default();
        let explicit = LlmConfig {
            timeout_secs: Some(1200),
            ..Default::default()
        };

        assert_eq!(
            chat_call_options(&unset, "vlm_ocr").timeout(),
            Some(std::time::Duration::from_secs(300))
        );
        assert_eq!(chat_call_options(&explicit, "vlm_ocr").timeout(), None);
        assert_eq!(chat_call_options(&unset, "translation").timeout(), None);
    }

    #[tokio::test]
    async fn a_failed_chat_carries_the_provider_failure() {
        let server = MockServer::start().await;
        reply_with(&server, "/chat/completions", ResponseTemplate::new(500)).await;
        let request = ChatRequest::new(vec![ChatPart::Text("hi".to_owned())], "test");

        let error = LiterLlmClient
            .chat(&config(&server, "openai/gpt-4o-mini"), request)
            .await
            .expect_err("the provider fails");

        assert!(matches!(error, XbergError::Parsing { .. }), "{error}");
        assert_eq!(error.failure_kind(), Some(FailureKind::Transport));
    }

    #[cfg(any(feature = "embeddings", feature = "static-embeddings"))]
    #[tokio::test]
    async fn embed_returns_each_vector_with_its_index() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            "/embeddings",
            ResponseTemplate::new(200).set_body_json(json!({
                "object": "list", "model": "text-embedding-3-small",
                "data": [
                    {"object": "embedding", "index": 1, "embedding": [0.0, 1.0]},
                    {"object": "embedding", "index": 0, "embedding": [1.0, 0.0]}
                ],
                "usage": {"prompt_tokens": 2, "total_tokens": 2}
            })),
        )
        .await;
        let request = EmbedRequest::new(vec!["a".to_owned(), "b".to_owned()], "topics");

        let (response, usage) = LiterLlmClient
            .embed(&config(&server, "openai/text-embedding-3-small"), request)
            .await
            .expect("embedding succeeds");

        assert_eq!(response.embeddings, vec![(1, vec![0.0, 1.0]), (0, vec![1.0, 0.0])]);
        assert_eq!(usage.expect("usage").source, "topics");
        let body = wire_body(&server).await;
        assert_eq!(body["input"], json!(["a", "b"]));
        assert_eq!(body["encoding_format"], "base64");
    }

    #[cfg(feature = "reranker")]
    #[tokio::test]
    async fn rerank_returns_each_score_with_its_index() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            "/rerank",
            ResponseTemplate::new(200).set_body_json(json!({
                "results": [{"index": 1, "relevance_score": 0.75}, {"index": 0, "relevance_score": 0.25}]
            })),
        )
        .await;
        let mut request = RerankRequest::new("q", vec!["a".to_owned(), "b".to_owned()], "search");
        request.top_n = Some(2);

        let (response, usage) = LiterLlmClient
            .rerank(&config(&server, "cohere/rerank-english-v3.0"), request)
            .await
            .expect("rerank succeeds");

        assert_eq!(response.scores, vec![(1, 0.75), (0, 0.25)]);
        assert_eq!(usage.expect("usage").source, "search");
        let body = wire_body(&server).await;
        assert_eq!(body["top_n"], 2);
        assert_eq!(body["documents"], json!(["a", "b"]));
    }
}

#[cfg(all(
    test,
    not(all(
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings"),
        feature = "reranker"
    ))
))]
mod missing_dependency_tests {
    use super::*;

    fn config() -> LlmConfig {
        LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            ..Default::default()
        }
    }

    #[cfg(not(all(
        feature = "tokio-runtime",
        any(feature = "embeddings", feature = "static-embeddings")
    )))]
    #[tokio::test]
    async fn embed_names_the_features_this_build_lacks() {
        let error = LiterLlmClient
            .embed(&config(), EmbedRequest::new(vec!["a".to_owned()], "test"))
            .await
            .expect_err("the build has no hosted embeddings");

        assert!(
            matches!(&error, XbergError::MissingDependency(message) if message
                == "Provider-hosted embeddings require the `tokio-runtime` feature and `embeddings` or \
                    `static-embeddings`"),
            "{error}"
        );
    }

    #[cfg(not(feature = "reranker"))]
    #[tokio::test]
    async fn rerank_names_the_feature_this_build_lacks() {
        let error = LiterLlmClient
            .rerank(&config(), RerankRequest::new("q", vec!["a".to_owned()], "test"))
            .await
            .expect_err("the build has no hosted reranking");

        assert!(
            matches!(&error, XbergError::MissingDependency(message)
                if message == "Provider-hosted reranking requires the `reranker` feature"),
            "{error}"
        );
    }
}
