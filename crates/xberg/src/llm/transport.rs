//! Plumbing between in-core LLM call sites and the [`LlmClient`](crate::engine::seams::LlmClient) transport.
//!
//! An engine's injected client is ambient for one operation: it cannot be passed as an argument
//! because plugin traits and public stage functions have fixed signatures. The slot is per thread
//! and installed around each poll, so it stays visible to a nested `block_on` on the same thread.
//! A spawned task or blocking closure has to take it along with [`inherit`] or [`blocking`].

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use super::provider_failure::ProviderCallFailure;
use crate::core::config::LlmConfig;
use crate::engine::seams::{ChatRequest, ChatResponse, LiterLlmClient, LlmClient};
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
use crate::engine::seams::{EmbedRequest, EmbedResponse};
#[cfg(feature = "reranker")]
use crate::engine::seams::{RerankRequest, RerankResponse};
use crate::types::LlmUsage;
use crate::{Result, XbergError};

type Slot = Option<Arc<dyn LlmClient>>;

thread_local! {
    static CURRENT: RefCell<Slot> = const { RefCell::new(None) };
}

struct Restore(Slot);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|slot| slot.replace(self.0.take()));
    }
}

fn install(client: Slot) -> Restore {
    Restore(CURRENT.with(|slot| slot.replace(client)))
}

/// The injected client of the running operation, `None` outside one or when the engine has none.
fn captured() -> Slot {
    CURRENT.with(|slot| slot.borrow().clone())
}

/// A future polled with its own value in the client slot.
pub(crate) struct Scoped<F> {
    /// `None` leaves the slot as the surrounding operation set it.
    install: Option<Slot>,
    future: Pin<Box<F>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.get_mut();
        let _restore = this.install.clone().map(install);
        this.future.as_mut().poll(context)
    }
}

/// Run `future` as part of an operation that sends its LLM requests to `client`.
///
/// `None` keeps the surrounding operation's client, so an engine without one does not undo it.
pub(crate) fn scoped<F: Future>(client: Option<Arc<dyn LlmClient>>, future: F) -> Scoped<F> {
    Scoped {
        install: client.map(Some),
        future: Box::pin(future),
    }
}

/// Run `future` outside any operation, so its LLM requests go to the default client.
pub(crate) fn detached<F: Future>(future: F) -> Scoped<F> {
    Scoped {
        install: Some(None),
        future: Box::pin(future),
    }
}

/// Carry the current operation's client into a future that will run on another task.
#[cfg(feature = "tokio-runtime")]
pub(crate) fn inherit<F: Future>(future: F) -> Scoped<F> {
    scoped(captured(), future)
}

/// Carry the current operation's client into a closure that will run on another thread.
#[cfg(all(feature = "tokio-runtime", any(test, feature = "ocr", feature = "pdf")))]
pub(crate) fn blocking<T>(operation: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let client = captured();
    move || {
        let _restore = client.map(|client| install(Some(client)));
        operation()
    }
}

/// Send a chat request to the current operation's client.
///
/// The injected client runs detached: a public function it calls to serve the request uses the
/// default client instead of calling it again.
pub(crate) async fn chat(config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)> {
    match captured() {
        Some(client) => detached(client.chat(config, request)).await,
        None => LiterLlmClient.chat(config, request).await,
    }
}

/// [`chat`] for an embedding request.
#[cfg(all(
    feature = "tokio-runtime",
    any(feature = "embeddings", feature = "static-embeddings")
))]
pub(crate) async fn embed(config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
    match captured() {
        Some(client) => detached(client.embed(config, request)).await,
        None => LiterLlmClient.embed(config, request).await,
    }
}

/// [`chat`] for a rerank request.
#[cfg(feature = "reranker")]
pub(crate) async fn rerank(config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
    match captured() {
        Some(client) => detached(client.rerank(config, request)).await,
        None => LiterLlmClient.rerank(config, request).await,
    }
}

/// Give a transport failure the variant and message of the stage that made the call.
///
/// The default transport reports a failed provider call as a `Parsing` error carrying
/// [`ProviderCallFailure`]. Every other error, a host client's budget refusal included, is returned
/// unchanged.
pub(crate) fn rewrap_provider_error(
    error: XbergError,
    build: impl FnOnce(String, ProviderCallFailure) -> XbergError,
) -> XbergError {
    match error {
        XbergError::Parsing {
            message,
            source: Some(source),
        } => match source.downcast::<ProviderCallFailure>() {
            Ok(failure) => build(message, *failure),
            Err(source) => XbergError::Parsing {
                message,
                source: Some(source),
            },
        },
        other => other,
    }
}

/// A host client for unit tests: it answers every chat with one reply and records who asked.
#[cfg(test)]
pub(crate) mod test_client {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::Result;
    use crate::core::config::LlmConfig;
    use crate::engine::seams::{
        ChatRequest, ChatResponse, EmbedRequest, EmbedResponse, LlmClient, RerankRequest, RerankResponse,
    };
    use crate::types::LlmUsage;

    pub(crate) struct RecordingClient {
        reply: &'static str,
        finish_reason: Option<&'static str>,
        usage: Option<LlmUsage>,
        sources: Mutex<Vec<String>>,
        chat_timeouts: Mutex<Vec<Option<u64>>>,
    }

    impl RecordingClient {
        pub(crate) fn new(reply: &'static str) -> Arc<Self> {
            Arc::new(Self {
                reply,
                finish_reason: None,
                usage: None,
                sources: Mutex::default(),
                chat_timeouts: Mutex::default(),
            })
        }

        /// A client whose chat replies carry `finish_reason` and report `usage`.
        pub(crate) fn stopping(reply: &'static str, finish_reason: &'static str, usage: Option<LlmUsage>) -> Arc<Self> {
            Arc::new(Self {
                reply,
                finish_reason: Some(finish_reason),
                usage,
                sources: Mutex::default(),
                chat_timeouts: Mutex::default(),
            })
        }

        /// The argument [`scoped`](super::scoped) takes.
        pub(crate) fn slot(self: &Arc<Self>) -> Option<Arc<dyn LlmClient>> {
            let client: Arc<dyn LlmClient> = self.clone();
            Some(client)
        }

        /// The source label of each request, in order of arrival.
        pub(crate) fn sources(&self) -> Vec<String> {
            self.sources.lock().expect("sources lock").clone()
        }

        /// `timeout_secs` of each chat request's configuration.
        pub(crate) fn chat_timeouts(&self) -> Vec<Option<u64>> {
            self.chat_timeouts.lock().expect("timeouts lock").clone()
        }

        fn record(&self, source: String) {
            self.sources.lock().expect("sources lock").push(source);
        }
    }

    #[async_trait]
    impl LlmClient for RecordingClient {
        async fn chat(&self, config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)> {
            self.chat_timeouts
                .lock()
                .expect("timeouts lock")
                .push(config.timeout_secs);
            self.record(request.source);
            let mut response = ChatResponse::new(Some(self.reply.to_owned()), "host-model");
            response.finish_reason = self.finish_reason.map(str::to_owned);
            Ok((response, self.usage.clone()))
        }

        async fn embed(&self, _: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
            self.record(request.source);
            Ok((EmbedResponse::new(Vec::new()), None))
        }

        async fn rerank(&self, _: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
            self.record(request.source);
            Ok((RerankResponse::new(Vec::new()), None))
        }
    }

    /// A mock provider answering `content` to the first `answered` requests and HTTP 500 to the
    /// next one, and the configuration that points at it.
    #[cfg(any(feature = "classification", feature = "translation"))]
    pub(crate) async fn failing_after(content: &str, answered: u64) -> (MockServer, LlmConfig) {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(completion(content))
            .up_to_n_times(answered)
            .expect(answered)
            .mount(&server)
            .await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&server)
            .await;
        let config = config(&server);
        (server, config)
    }

    fn completion(content: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14}
        }))
    }

    fn config(server: &MockServer) -> LlmConfig {
        LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            api_key: Some("test-key".to_owned()),
            base_url: Some(server.uri()),
            load_env: Some(false),
            max_retries: Some(0),
            ..Default::default()
        }
    }

    /// A mock provider answering `content`, which must receive exactly `requests` requests, and the
    /// configuration that points at it.
    pub(crate) async fn provider(content: &str, requests: u64) -> (MockServer, LlmConfig) {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(completion(content))
            .expect(requests)
            .mount(&server)
            .await;
        let config = config(&server);
        (server, config)
    }
}

#[cfg(test)]
mod tests {
    use super::test_client::{RecordingClient, provider};
    use super::*;
    use crate::FailureKind;

    fn is_current(client: &Arc<dyn LlmClient>) -> bool {
        captured().is_some_and(|current| Arc::ptr_eq(&current, client))
    }

    #[tokio::test]
    async fn a_scoped_client_is_visible_only_inside_its_operation() {
        let client: Arc<dyn LlmClient> = Arc::new(LiterLlmClient);

        scoped(Some(Arc::clone(&client)), async {
            tokio::task::yield_now().await;
            assert!(is_current(&client));
            scoped(None, async { assert!(is_current(&client)) }).await;
            detached(async { assert!(captured().is_none()) }).await;
            assert!(is_current(&client));
        })
        .await;

        assert!(captured().is_none());
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn the_operation_helpers_carry_the_client_to_other_tasks_and_threads() {
        use crate::core::extractor::cacheability;

        let client: Arc<dyn LlmClient> = Arc::new(LiterLlmClient);

        scoped(Some(Arc::clone(&client)), async {
            let expected = Arc::clone(&client);
            let plain = tokio::spawn(async move { is_current(&expected) });
            assert!(
                !plain.await.expect("plain task"),
                "a bare spawn starts outside the operation"
            );

            let expected = Arc::clone(&client);
            let task = tokio::spawn(inherit(async move { is_current(&expected) }));
            assert!(task.await.expect("inherited task"));

            let expected = Arc::clone(&client);
            let item = tokio::spawn(cacheability::inherit_batch_item(async move { is_current(&expected) }));
            assert!(item.await.expect("batch item task"));

            let expected = Arc::clone(&client);
            let thread = tokio::task::spawn_blocking(cacheability::blocking(move || is_current(&expected)));
            assert!(thread.await.expect("blocking task"));
        })
        .await;
    }

    #[tokio::test]
    async fn public_completion_functions_use_the_default_client_inside_an_operation() {
        let client = RecordingClient::new("from the host");
        let (_text_server, text_config) = provider("from the provider", 1).await;
        let (_json_server, json_config) = provider("{\"total\":7}", 1).await;
        let schema = serde_json::json!({"type": "object"});

        let (text, value) = scoped(client.slot(), async {
            let text = crate::llm::text_completion::complete_text(&text_config, "prompt", "test").await;
            let value =
                crate::llm::structured::complete_with_json_schema(&json_config, "prompt", "total", &schema, "test")
                    .await;
            (text, value)
        })
        .await;

        assert_eq!(text.expect("text completion").0, "from the provider");
        assert_eq!(value.expect("JSON completion").0, serde_json::json!({"total": 7}));
        assert!(client.sources().is_empty(), "{:?}", client.sources());
    }

    #[test]
    fn a_provider_failure_takes_the_stage_variant_and_keeps_its_cause() {
        let failure = ProviderCallFailure::new(liter_llm::LiterLlmError::Timeout);
        let error = XbergError::parsing_with_source("timed out", failure);

        let rewrapped = rewrap_provider_error(error, |message, cause| {
            XbergError::ocr_with_source(format!("VLM OCR request failed: {message}"), cause)
        });

        assert!(matches!(rewrapped, XbergError::Ocr { .. }), "{rewrapped}");
        assert_eq!(rewrapped.to_string(), "OCR error: VLM OCR request failed: timed out");
        assert_eq!(rewrapped.failure_kind(), Some(FailureKind::Timeout));
    }

    #[test]
    fn other_errors_pass_through_unchanged() {
        let other_source = XbergError::parsing_with_source("bad reply", std::io::Error::other("cause"));
        for error in [
            XbergError::validation("budget exhausted"),
            XbergError::parsing("no source"),
            other_source,
        ] {
            let shown = error.to_string();
            let has_source = std::error::Error::source(&error).is_some();

            let rewrapped = rewrap_provider_error(error, |_, _| panic!("not a provider failure"));

            assert_eq!(rewrapped.to_string(), shown);
            assert_eq!(std::error::Error::source(&rewrapped).is_some(), has_source);
        }
    }
}
