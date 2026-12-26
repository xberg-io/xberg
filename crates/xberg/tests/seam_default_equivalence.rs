//! The no-op seam implementations must be inert: [`NoopCache`] stores nothing and
//! never hits, and [`NoopProgressSink`] drops every event.

#![cfg(feature = "tokio-runtime")]

use xberg::engine::seams::{CacheBackend, CacheKey, NoopCache, NoopProgressSink, ProgressEvent, ProgressSink};

#[tokio::test]
async fn noop_cache_get_returns_none() {
    let cache = NoopCache;
    assert_eq!(
        cache.get(&CacheKey::new("any-key")).await.unwrap(),
        None,
        "NoopCache must never hit"
    );
}

#[tokio::test]
async fn noop_cache_put_is_inert() {
    let cache = NoopCache;
    cache.put(&CacheKey::new("k"), b"v".to_vec(), None).await;
    assert_eq!(
        cache.get(&CacheKey::new("k")).await.unwrap(),
        None,
        "NoopCache::put must store nothing"
    );
}

#[test]
fn noop_progress_sink_emit_is_inert() {
    let sink = NoopProgressSink;
    sink.emit(ProgressEvent {
        stage: "stage".to_string(),
        message: Some("detail".to_string()),
        fraction: Some(0.5),
    });
}

#[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
mod llm_client {
    use std::sync::Arc;

    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use xberg::LlmConfig;
    use xberg::engine::Engine;
    use xberg::engine::seams::{ChatPart, ChatRequest, ChatResponseFormat, LiterLlmClient, LlmClient};

    #[test]
    fn default_llm_client_is_a_trait_object() {
        let _client: Arc<dyn LlmClient> = Arc::new(LiterLlmClient);
    }

    #[test]
    fn engine_holds_only_an_injected_llm_client() {
        assert!(Engine::new_default().llm_client().is_none());

        let client: Arc<dyn LlmClient> = Arc::new(LiterLlmClient);
        let engine = Engine::builder().with_llm_client(Arc::clone(&client)).build();

        assert!(Arc::ptr_eq(engine.llm_client().expect("injected client"), &client));
    }

    #[tokio::test]
    async fn default_chat_sends_the_same_body_as_complete_with_json_schema() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "{\"total\":12}"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}
            })))
            .expect(2)
            .mount(&server)
            .await;
        let config = LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            api_key: Some("test-key".to_owned()),
            base_url: Some(server.uri()),
            load_env: Some(false),
            max_retries: Some(0),
            temperature: Some(0.25),
            ..Default::default()
        };
        let schema = json!({"type": "object", "properties": {"total": {"type": "integer"}}});

        let (value, direct_usage) =
            xberg::llm::structured::complete_with_json_schema(&config, "Total?", "the invoice", &schema, "control")
                .await
                .expect("direct call succeeds");

        let mut request = ChatRequest::new(vec![ChatPart::Text("Total?".to_owned())], "control");
        request.response_format = ChatResponseFormat::JsonSchema {
            name: "the invoice".to_owned(),
            description: None,
            schema,
            strict: false,
        };
        let (response, seam_usage) = LiterLlmClient.chat(&config, request).await.expect("seam call succeeds");

        assert_eq!(value, json!({"total": 12}));
        assert_eq!(response.content.as_deref(), Some("{\"total\":12}"));
        assert_eq!(
            serde_json::to_value(seam_usage).expect("usage serializes"),
            serde_json::to_value(direct_usage).expect("usage serializes")
        );
        let requests = server.received_requests().await.expect("wire requests available");
        assert_eq!(requests.len(), 2);
        let direct: serde_json::Value = requests[0].body_json().expect("JSON request");
        let seam: serde_json::Value = requests[1].body_json().expect("JSON request");
        assert_eq!(seam, direct);
    }
}
