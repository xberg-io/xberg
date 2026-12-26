use super::*;
use crate::core::config::{BedrockConfig, CredentialProviderConfig, LlmConfig};
use crate::utils::test_support::{child_test_root, run_child_test};

#[cfg(feature = "api")]
#[tokio::test]
async fn test_client_path_normalization_with_base_url() {
    use axum::{Router, routing::post};
    use liter_llm::LlmClient;
    use tokio::sync::mpsc;

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();

    let app = Router::new().fallback(post(
        move |_method: axum::http::Method, uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
            assert_eq!(uri.path(), "/v1/chat/completions");

            let auth = headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("none")
                .to_string();
            let _ = tx.send(auth);

            axum::response::Json(serde_json::json!({
                "id": "test",
                "object": "chat.completion",
                "created": 12345,
                "model": "test",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "{\"foo\": \"bar\"}" },
                    "finish_reason": "stop"
                }]
            }))
        },
    ));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base_url = format!("http://{}/v1/", addr);
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-api-key".to_string()),
        base_url: Some(base_url),
        ..LlmConfig::default()
    };

    let client = create_client(&config).unwrap();

    let request = liter_llm::ChatCompletionRequest {
        model: config.model.clone(),
        messages: vec![liter_llm::Message::User(liter_llm::UserMessage {
            content: liter_llm::UserContent::Text("test".to_string()),
            ..Default::default()
        })],
        ..Default::default()
    };

    let _ = client.chat(request).await.expect("Request failed");

    let auth_header = tokio::time::timeout(tokio::time::Duration::from_secs(5), rx.recv())
        .await
        .expect("Timeout waiting for header")
        .expect("No header received");

    assert_eq!(auth_header, "Bearer test-api-key");
}

#[test]
fn test_create_client_sanitizes_base_url() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        base_url: Some("https://api.openai.com/v1/".to_string()),
        ..LlmConfig::default()
    };

    let _ = create_client(&config).unwrap();
}

/// The client hint is what liter-llm resolves the construction-time provider from, and it
/// strips the hint provider's prefix from the request model whenever a `base_url` is set. An
/// `openai/` model on a gateway must therefore carry no hint — liter-llm then uses its
/// generic OpenAI-compatible provider, which leaves the `org/model` id untouched — while
/// OpenAI's own endpoint and the default provider-routed path keep it (#1339, #3590).
#[test]
fn test_model_hint_keeps_a_gateway_model_verbatim() {
    let config = |base_url: Option<&str>| LlmConfig {
        model: "openai/gpt-4o".to_string(),
        base_url: base_url.map(str::to_string),
        ..LlmConfig::default()
    };

    assert_eq!(model_hint(&config(None)).as_deref(), Some("openai/gpt-4o"));
    assert_eq!(
        model_hint(&config(Some("https://eu.api.openai.com/v1/"))).as_deref(),
        Some("openai/gpt-4o")
    );
    assert_eq!(model_hint(&config(Some("https://openrouter.ai/api/v1"))), None);
}

/// The endpoint's hostname, not a URL substring, decides whether an `openai/` model keeps
/// its provider prefix. A gateway path containing `openai.com` must not be mistaken for
/// OpenAI's own host, or the gateway receives a request model it cannot route.
#[test]
fn should_classify_openai_endpoints_by_hostname() {
    let hint = |base_url: Option<&str>| {
        let config = LlmConfig {
            model: "openai/gpt-4o".to_string(),
            base_url: base_url.map(str::to_string),
            ..LlmConfig::default()
        };
        model_hint(&config)
    };

    assert_eq!(
        hint(Some("https://api.openai.com/v1/")).as_deref(),
        Some("openai/gpt-4o")
    );
    assert_eq!(
        hint(Some("https://eu.api.openai.com/v1/")).as_deref(),
        Some("openai/gpt-4o")
    );
    assert_eq!(hint(Some("https://openai.com/v1")).as_deref(), Some("openai/gpt-4o"));
    assert_eq!(
        hint(Some("https://gateway.example/providers/openai.com/v1")),
        None,
        "an openai.com path segment does not make a gateway OpenAI's endpoint"
    );
    assert_eq!(hint(Some("https://openai.com.evil.example/v1")), None);
    assert_eq!(hint(Some("not a url")), None);
}

/// #3590: the OpenAI-hosted wire model. A real request to `api.openai.com` is not available in
/// tests, so this pins both halves at the seam the VLM path uses: `model_hint` keeps the provider
/// hint for OpenAI's own hostname, and that hint through the same `ManagedClient` puts the bare
/// model on the wire. Only the transport is redirected to the loopback mock, after the hint is
/// chosen.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn should_send_the_bare_model_when_an_openai_endpoint_selects_the_openai_hint() {
    use liter_llm::{ChatCompletionRequest, LlmClient, Message, UserContent, UserMessage};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "test",
            "object": "chat.completion",
            "created": 1,
            "model": "gpt-4o-mini",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "ok" },
                "finish_reason": "stop"
            }]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let config = LlmConfig {
        model: "openai/gpt-4o-mini".to_string(),
        api_key: Some("test-key".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        load_env: Some(false),
        ..LlmConfig::default()
    };
    let hint = model_hint(&config).expect("OpenAI's own hostname keeps the provider hint");
    let mut client_config = build_client_config(&config).expect("client config");
    client_config.base_url = Some(format!("{}/v1", server.uri()));

    let client = ManagedClient::new(client_config, Some(&hint)).expect("managed client");
    let request = ChatCompletionRequest {
        model: config.model.clone(),
        messages: vec![Message::User(UserMessage {
            content: UserContent::Text("test".to_string()),
            ..Default::default()
        })],
        ..Default::default()
    };
    client.chat(request).await.expect("the mock endpoint answers");

    let requests = server.received_requests().await.expect("wiremock records requests");
    assert_eq!(requests.len(), 1, "expected exactly one chat request");
    let body: serde_json::Value = requests[0].body_json().expect("JSON request body");
    assert_eq!(
        body.get("model").and_then(serde_json::Value::as_str),
        Some("gpt-4o-mini"),
        "an OpenAI-hosted openai/<model> must reach the wire as the bare model name"
    );
}

#[test]
fn test_create_client_applies_load_env_and_valid_headers() {
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Gateway-Key".to_string(), "secret123".to_string());
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        load_env: Some(true),
        headers: Some(headers),
        ..LlmConfig::default()
    };

    assert!(
        create_client(&config).is_ok(),
        "valid load_env + headers should build a client"
    );
}

#[test]
fn test_create_client_rejects_invalid_header() {
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Bad\r\nInjected".to_string(), "value".to_string());
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        headers: Some(headers),
        ..LlmConfig::default()
    };

    match create_client(&config) {
        Err(crate::XbergError::Validation { message, .. }) => {
            assert!(message.contains("Invalid LLM header"), "unexpected message: {message}");
        }
        Err(other) => panic!("expected a Validation error, got: {other}"),
        Ok(_) => panic!("expected create_client to reject the invalid header"),
    }
}

/// Regression test for GH#1465.
///
/// A per-client in-flight-request limit is only a real *provider* concurrency bound if
/// every caller resolving to the same [`LlmConfig`] shares one client (and therefore
/// one semaphore). Before this fix, `create_client` built a fresh `DefaultClient` (no
/// Tower stack at all) on every call, so two calls with an identical config produced
/// two independent instances — this asserts they now produce the *same* instance.
#[test]
fn test_create_client_shares_one_instance_for_identical_config() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key-for-sharing-test".to_string()),
        ..LlmConfig::default()
    };

    let first = create_client(&config).expect("build first client");
    let second = create_client(&config).expect("build second client");

    assert!(
        Arc::ptr_eq(&first, &second),
        "two create_client calls with an identical LlmConfig must return the same client \
         instance so an in-flight-request limit is enforced globally, not per call"
    );
}

#[test]
fn equal_configs_have_one_digest_whatever_the_order_of_their_maps() {
    let names = |reversed: bool| {
        let mut names: Vec<String> = (0..32).map(|n| format!("x-name-{n}")).collect();
        if reversed {
            names.reverse();
        }
        names
    };
    let config = |reversed: bool, value: &str| LlmConfig {
        model: "openai/gpt-4o".to_string(),
        headers: Some(
            names(reversed)
                .into_iter()
                .map(|name| (name, value.to_string()))
                .collect(),
        ),
        budget: Some(Box::new(crate::core::config::LlmBudgetConfig {
            model_limits: Some(names(reversed).into_iter().map(|name| (name, 1.0)).collect()),
            ..Default::default()
        })),
        ..LlmConfig::default()
    };

    let digest = config_digest(&config(false, "a")).expect("digest");

    assert_eq!(digest, config_digest(&config(true, "a")).expect("digest"));
    assert_ne!(digest, config_digest(&config(false, "b")).expect("digest"));
}

/// Companion to [`test_create_client_shares_one_instance_for_identical_config`]: two
/// distinct configurations must never collide onto the same cached client — that would
/// leak one caller's client (and its credentials-derived provider auth) to a caller
/// with unrelated configuration.
#[test]
fn test_create_client_does_not_share_instance_across_different_configs() {
    let config_a = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key-a-for-sharing-test".to_string()),
        ..LlmConfig::default()
    };
    let config_b = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key-b-for-sharing-test".to_string()),
        ..LlmConfig::default()
    };

    let client_a = create_client(&config_a).expect("build client for config a");
    let client_b = create_client(&config_b).expect("build client for config b");

    assert!(
        !Arc::ptr_eq(&client_a, &client_b),
        "create_client must not share a client instance across different LlmConfigs"
    );
}

/// Past the pool bound, a new configuration is still pooled (the least recently used one
/// is evicted), so the provider-concurrency limit keeps applying to it.
#[test]
fn test_create_client_pools_new_configs_after_the_cache_is_full() {
    let config_for = |n: usize| LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some(format!("test-key-eviction-{n}")),
        ..LlmConfig::default()
    };
    let first = create_client(&config_for(0)).expect("build first client");
    let mut last = None;
    for n in 1..=MAX_CACHED_LLM_CLIENTS.get() {
        last = Some(create_client(&config_for(n)).expect("build client"));
    }
    let last = last.expect("at least one client built");

    let again = create_client(&config_for(MAX_CACHED_LLM_CLIENTS.get())).expect("lookup newest client");
    assert!(
        Arc::ptr_eq(&last, &again),
        "a config added after the cache filled must be pooled, not rebuilt per call"
    );
    let first_again = create_client(&config_for(0)).expect("rebuild evicted client");
    assert!(
        !Arc::ptr_eq(&first, &first_again),
        "the least recently used client must have been evicted"
    );
}

fn bedrock_model_config(bedrock: BedrockConfig) -> LlmConfig {
    LlmConfig {
        model: "bedrock/anthropic.claude-3-sonnet-20240229-v1:0".to_string(),
        bedrock: Some(Box::new(bedrock)),
        ..LlmConfig::default()
    }
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// Region and cross-region prefix must reach the liter-llm client config —
/// before this they were unreachable because `LlmConfig` had no `bedrock` field.
#[test]
fn test_build_client_config_maps_bedrock_region_and_cross_region_prefix() {
    let config = bedrock_model_config(BedrockConfig {
        region: Some("eu-central-1".to_string()),
        cross_region_prefix: Some("eu".to_string()),
        ..BedrockConfig::default()
    });

    let client_config = build_client_config(&config).expect("build client config");

    assert_eq!(client_config.bedrock_region.as_deref(), Some("eu-central-1"));
    assert_eq!(client_config.bedrock_cross_region_prefix.as_deref(), Some("eu"));
    assert_eq!(client_config.bedrock_access_key_id, None);
    assert_eq!(client_config.bedrock_secret_access_key, None);
    assert_eq!(client_config.bedrock_session_token, None);
}

/// Explicit static credentials must reach the client config verbatim.
#[test]
fn test_build_client_config_maps_bedrock_credentials() {
    let config = bedrock_model_config(BedrockConfig {
        region: Some("us-east-1".to_string()),
        access_key_id: Some("AKIAEXAMPLE".to_string()),
        secret_access_key: Some("example-secret".to_string()),
        session_token: Some("example-token".to_string()),
        ..BedrockConfig::default()
    });

    let client_config = build_client_config(&config).expect("build client config");

    assert_eq!(client_config.bedrock_region.as_deref(), Some("us-east-1"));
    assert_eq!(client_config.bedrock_access_key_id.as_deref(), Some("AKIAEXAMPLE"));
    assert_eq!(
        client_config.bedrock_secret_access_key.as_deref(),
        Some("example-secret")
    );
    assert_eq!(client_config.bedrock_session_token.as_deref(), Some("example-token"));
}

/// Session token is optional: long-lived key pairs must map without one.
#[test]
fn test_build_client_config_maps_bedrock_credentials_without_session_token() {
    let config = bedrock_model_config(BedrockConfig {
        access_key_id: Some("AKIAEXAMPLE".to_string()),
        secret_access_key: Some("example-secret".to_string()),
        ..BedrockConfig::default()
    });

    let client_config = build_client_config(&config).expect("build client config");

    assert_eq!(client_config.bedrock_access_key_id.as_deref(), Some("AKIAEXAMPLE"));
    assert_eq!(
        client_config.bedrock_secret_access_key.as_deref(),
        Some("example-secret")
    );
    assert_eq!(client_config.bedrock_session_token, None);
}

/// With no `bedrock` block, every Bedrock slot must stay `None` so liter-llm
/// resolves region and credentials from the AWS environment / default chain.
#[test]
fn test_build_client_config_leaves_bedrock_unset_when_absent() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");

    assert_eq!(client_config.bedrock_region, None);
    assert_eq!(client_config.bedrock_cross_region_prefix, None);
    assert_eq!(client_config.bedrock_access_key_id, None);
    assert_eq!(client_config.bedrock_secret_access_key, None);
    assert_eq!(client_config.bedrock_session_token, None);
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// A `bedrock/`-prefixed model with no explicit `BedrockConfig` credentials
/// and no AWS credentials in the environment must fail fast at
/// `create_client` time with a clear, actionable error instead of a bare
/// "failed to build client" message or a confusing runtime request failure.
#[test]
fn test_create_client_reports_clear_error_for_unconfigured_bedrock() {
    let module = module_path!().strip_prefix("xberg::").expect("crate module prefix");
    let child = format!("{module}::unconfigured_bedrock_child");
    run_child_test(&child, BEDROCK_CLIENT_CHILD, "unconfigured", |command| {
        command
            .env_remove("AWS_ACCESS_KEY_ID")
            .env_remove("AWS_SECRET_ACCESS_KEY")
            .env_remove("AWS_SESSION_TOKEN")
            .env_remove("AWS_BEARER_TOKEN_BEDROCK");
    });
}

const BEDROCK_CLIENT_CHILD: &str = "XBERG_TEST_BEDROCK_CLIENT_CHILD";

#[test]
#[ignore = "run in an isolated subprocess"]
fn unconfigured_bedrock_child() {
    let Some(root) = child_test_root(BEDROCK_CLIENT_CHILD) else {
        return;
    };
    assert_eq!(root.as_os_str(), "unconfigured");

    let config = bedrock_model_config(BedrockConfig::default());
    let result = create_client(&config);

    match result {
        Err(crate::XbergError::Validation { message, .. }) => {
            assert!(
                message.contains("bedrock/anthropic.claude-3-sonnet-20240229-v1:0"),
                "error should name the model (the input) that failed to build: {message}"
            );
            // ~keep Matches liter-llm 2.1.1's wording ("AWS Bedrock requires credentials.").
            // The literal "AWS credentials" this used to look for is from an older release and
            // stopped appearing when the dependency moved, which is GH#1910.
            assert!(
                message.contains("requires credentials"),
                "error should name the root cause (missing AWS credentials): {message}"
            );
            assert!(
                message.contains("AWS_ACCESS_KEY_ID") && message.contains("AWS_SECRET_ACCESS_KEY"),
                "error should suggest how to fix it (set explicit config or the AWS env vars): {message}"
            );
        }
        Err(other) => panic!("expected a Validation error, got: {other}"),
        Ok(_) => panic!("expected create_client to reject an unconfigured bedrock model"),
    }
}

/// Once Bedrock credentials actually reach liter-llm's own `ClientConfig`
/// (built by `build_client_config`), that type's `Debug` impl — not xberg's
/// `LlmConfig`/`BedrockConfig` impls — is the last line of defense against a
/// credential reaching a log via an accidental `tracing::debug!("{config:?}")`
/// or panic dump. This proves the credential survives the xberg -> liter-llm
/// boundary redacted, using real-looking (but fake) values.
#[test]
fn test_build_client_config_debug_never_leaks_bedrock_credentials() {
    let config = bedrock_model_config(BedrockConfig {
        region: Some("us-east-1".to_string()),
        access_key_id: Some("AKIAEXAMPLEFAKE".to_string()),
        secret_access_key: Some("example-fake-secret".to_string()),
        session_token: Some("example-fake-token".to_string()),
        ..BedrockConfig::default()
    });

    let client_config = build_client_config(&config).expect("build client config");
    let rendered = format!("{client_config:?}");

    for secret in ["AKIAEXAMPLEFAKE", "example-fake-secret", "example-fake-token"] {
        assert!(
            !rendered.contains(secret),
            "liter-llm ClientConfig Debug leaked {secret}: {rendered}"
        );
    }
    assert!(
        rendered.contains("us-east-1"),
        "non-secret region should stay visible for diagnosability: {rendered}"
    );
}

/// A misconfigured request (invalid header) on a model that also carries
/// live-looking Bedrock credentials must never leak those credentials into
/// the resulting error — the error's `Display` output is exactly the string
/// that reaches xberg's logs and callers, so this is the real "does a
/// credential reach a log" boundary (as opposed to the config-file
/// persistence `Serialize` impl, which legitimately carries a credential the
/// caller explicitly set, the same way `api_key` already does).
#[test]
fn test_create_client_error_never_leaks_bedrock_credentials() {
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Bad\r\nInjected".to_string(), "value".to_string());
    let mut config = bedrock_model_config(BedrockConfig {
        region: Some("us-east-1".to_string()),
        access_key_id: Some("AKIAEXAMPLEFAKE".to_string()),
        secret_access_key: Some("example-fake-secret".to_string()),
        session_token: Some("example-fake-token".to_string()),
        ..BedrockConfig::default()
    });
    config.headers = Some(headers);

    // Not `expect_err`: that needs `T: Debug` and liter-llm's `ManagedClient` (returned
    // wrapped in `Arc` by `create_client`) does not implement it, so the success arm has
    // to be discarded by hand.
    let Err(err) = create_client(&config) else {
        panic!("invalid header must reject the request");
    };
    let rendered = format!("{err}");

    for secret in ["AKIAEXAMPLEFAKE", "example-fake-secret", "example-fake-token"] {
        assert!(
            !rendered.contains(secret),
            "create_client error leaked {secret}: {rendered}"
        );
    }
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// The response cache configuration must reach liter-llm's `ClientConfig`
/// unchanged, via the delegated `into_client_builder` mapping.
#[test]
fn test_build_client_config_maps_cache_settings() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cache: Some(Box::new(LlmCacheConfig {
            max_entries: Some(128),
            ttl_seconds: Some(90),
            backend: Some("memory".to_string()),
            backend_config: None,
        })),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let cache = client_config.cache_config.expect("cache_config present");

    assert_eq!(cache.max_entries, 128);
    assert_eq!(cache.ttl, std::time::Duration::from_secs(90));
    assert!(matches!(cache.backend, liter_llm::tower::CacheBackend::Memory));
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// Without the `opendal-cache` liter-llm feature, a non-memory cache backend name must be
/// rejected up front instead of silently degrading to the in-memory backend inside
/// liter-llm's own `into_client_builder` — a user who configured `backend = "s3"` and got
/// silent in-memory caching would have no way to notice.
#[test]
fn test_build_client_config_rejects_unsupported_cache_backend_without_opendal_cache() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cache: Some(Box::new(LlmCacheConfig {
            backend: Some("s3".to_string()),
            ..LlmCacheConfig::default()
        })),
        ..LlmConfig::default()
    };

    match build_client_config(&config) {
        Err(crate::XbergError::Validation { message, .. }) => {
            assert!(message.contains("Unsupported LLM cache backend 's3'"), "{message}");
            assert!(message.contains("opendal-cache"), "{message}");
        }
        Err(other) => panic!("expected a Validation error, got: {other}"),
        Ok(_) => panic!("expected build_client_config to reject the unsupported cache backend"),
    }
}

/// A `cache.backend` of exactly `"memory"` must still build successfully — the only
/// backend name xberg accepts without the `opendal-cache` liter-llm feature.
#[test]
fn test_build_client_config_accepts_explicit_memory_cache_backend() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cache: Some(Box::new(LlmCacheConfig {
            backend: Some("memory".to_string()),
            ..LlmCacheConfig::default()
        })),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let cache = client_config.cache_config.expect("cache_config present");
    assert!(matches!(cache.backend, liter_llm::tower::CacheBackend::Memory));
}

/// An absent `cache.backend` must still build successfully, defaulting to the in-memory
/// backend exactly as liter-llm's own `into_client_builder` does.
#[test]
fn test_build_client_config_accepts_unset_cache_backend() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cache: Some(Box::new(LlmCacheConfig::default())),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let cache = client_config.cache_config.expect("cache_config present");
    assert!(matches!(cache.backend, liter_llm::tower::CacheBackend::Memory));
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// Budget limits, per-model limits, and enforcement mode must all reach
/// liter-llm's `ClientConfig`.
#[test]
fn test_build_client_config_maps_budget_settings() {
    let mut model_limits = std::collections::HashMap::new();
    model_limits.insert("openai/gpt-4o".to_string(), 25.0);
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        budget: Some(Box::new(LlmBudgetConfig {
            global_limit: Some(100.0),
            model_limits: Some(model_limits),
            enforcement: Some("soft".to_string()),
        })),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let budget = client_config.budget_config.expect("budget_config present");

    assert_eq!(budget.global_limit, Some(100.0));
    assert_eq!(budget.model_limits.get("openai/gpt-4o"), Some(&25.0));
    assert_eq!(budget.enforcement, liter_llm::tower::Enforcement::Soft);
}

/// An unrecognized enforcement string must fall back to liter-llm's own
/// default (`Hard`), matching `into_client_builder`'s `_ => Enforcement::Hard`.
#[test]
fn test_build_client_config_defaults_unknown_enforcement_to_hard() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        budget: Some(Box::new(LlmBudgetConfig {
            global_limit: Some(10.0),
            enforcement: Some("not-a-real-mode".to_string()),
            ..LlmBudgetConfig::default()
        })),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let budget = client_config.budget_config.expect("budget_config present");

    assert_eq!(budget.enforcement, liter_llm::tower::Enforcement::Hard);
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// Rate limit RPM/TPM/window must reach liter-llm's `ClientConfig`.
#[test]
fn test_build_client_config_maps_rate_limit_settings() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        rate_limit: Some(Box::new(LlmRateLimitConfig {
            rpm: Some(60),
            tpm: Some(100_000),
            window_seconds: Some(30),
        })),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");
    let rate_limit = client_config.rate_limit_config.expect("rate_limit_config present");

    assert_eq!(rate_limit.rpm, Some(60));
    assert_eq!(rate_limit.tpm, Some(100_000));
    assert_eq!(rate_limit.window, std::time::Duration::from_secs(30));
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// `cost_tracking` and `tracing` flags must reach liter-llm's `ClientConfig`.
#[test]
fn test_build_client_config_maps_cost_tracking_and_tracing_flags() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cost_tracking: Some(true),
        tracing: Some(true),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");

    assert!(client_config.enable_cost_tracking);
    assert!(client_config.enable_tracing);
}

/// Regression test for https://github.com/xberg-io/xberg/issues/1381
///
/// `cooldown_secs` and `health_check_secs` must reach liter-llm's
/// `ClientConfig` as `Duration`s.
#[test]
fn test_build_client_config_maps_cooldown_and_health_check_intervals() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        cooldown_secs: Some(15),
        health_check_secs: Some(45),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");

    assert_eq!(
        client_config.cooldown_duration,
        Some(std::time::Duration::from_secs(15))
    );
    assert_eq!(
        client_config.health_check_interval,
        Some(std::time::Duration::from_secs(45))
    );
}

/// With none of the new liter-llm passthrough fields set, every corresponding
/// `ClientConfig` slot must stay at liter-llm's own default/unset state.
#[test]
fn test_build_client_config_leaves_new_passthrough_fields_unset_when_absent() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        ..LlmConfig::default()
    };

    let client_config = build_client_config(&config).expect("build client config");

    assert!(client_config.cache_config.is_none());
    assert!(client_config.budget_config.is_none());
    assert!(client_config.rate_limit_config.is_none());
    assert!(client_config.cooldown_duration.is_none());
    assert!(client_config.health_check_interval.is_none());
    assert!(!client_config.enable_cost_tracking);
    assert!(!client_config.enable_tracing);
}

/// Header validation must still run even when the request also carries the
/// new tower-backed passthrough fields — `to_liter_llm_config` deliberately
/// leaves `headers` unset on the DTO handed to `into_client_builder`, so this
/// validation (not liter-llm's own silent-drop-on-parse-failure behavior) is
/// what actually runs.
#[test]
fn test_build_client_config_still_validates_headers_with_tower_fields_set() {
    let mut headers = std::collections::HashMap::new();
    headers.insert("X-Bad\r\nInjected".to_string(), "value".to_string());
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        api_key: Some("test-key".to_string()),
        headers: Some(headers),
        cost_tracking: Some(true),
        ..LlmConfig::default()
    };

    match build_client_config(&config) {
        Err(crate::XbergError::Validation { message, .. }) => {
            assert!(message.contains("Invalid LLM header"), "unexpected message: {message}");
        }
        Err(other) => panic!("expected a Validation error, got: {other}"),
        Ok(_) => panic!("expected build_client_config to reject the invalid header"),
    }
}

/// Regression test for GH#1465.
///
/// `LlmConfig::max_concurrency` must map onto liter-llm's `in_flight_limit` — the field
/// `into_client_builder` wires onto a Tower in-flight-request-limit layer when the
/// client is built through `ManagedClient` (see `build_managed_client`'s docs). `None`
/// must stay `None` (unlimited), never default to an artificial limit.
#[test]
fn test_to_liter_llm_config_maps_max_concurrency_to_in_flight_limit() {
    let with_limit = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        max_concurrency: Some(4),
        ..LlmConfig::default()
    };
    assert_eq!(
        to_liter_llm_config(&with_limit).in_flight_limit,
        Some(LlmInFlightLimitConfig { max_in_flight: Some(4) })
    );

    let without_limit = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        max_concurrency: None,
        ..LlmConfig::default()
    };
    assert_eq!(to_liter_llm_config(&without_limit).in_flight_limit, None);
}

/// `providers` has no equivalent field on liter-llm's `ClientConfig` at all —
/// liter-llm's own `into_client_builder` does not map it either. This test proves
/// the DTO-to-DTO conversion in `to_liter_llm_config` carries every provider, in its
/// per-config scoped form (GH#3589), so the DTO already matches what
/// `register_configured_providers` puts in liter-llm's registry.
#[test]
fn test_to_liter_llm_config_forwards_providers_into_the_dto_boundary() {
    let provider = LlmProviderConfig {
        name: "my-provider".to_string(),
        base_url: "https://my-llm.example.com/v1".to_string(),
        auth_header: Some("X-Api-Key".to_string()),
        model_prefixes: vec!["my-provider/".to_string()],
    };
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        providers: Some(vec![provider.clone()]),
        ..LlmConfig::default()
    };
    let scoped = scoped_provider_name(&provider);

    let upstream = to_liter_llm_config(&config);
    let providers = upstream.providers.expect("providers present");

    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].name, scoped);
    assert_eq!(providers[0].base_url, "https://my-llm.example.com/v1");
    assert_eq!(providers[0].auth_header.as_deref(), Some("X-Api-Key"));
    assert_eq!(providers[0].model_prefixes, vec![format!("{scoped}/")]);
}

// Split for file-too-long (#1567): `include!` keeps these tests in one module scope. ~keep
include!("tests/part2.rs");
// Split again for file-too-long (#3589): scoped custom-provider routing tests. ~keep
include!("tests/part3.rs");

#[test]
fn a_zero_request_timeout_reaches_the_provider_as_the_longest_limit() {
    let upstream_timeout = |timeout_secs| {
        let config = LlmConfig {
            model: "openai/gpt-4o-mini".to_string(),
            timeout_secs,
            ..Default::default()
        };
        to_liter_llm_config(&config).timeout_secs
    };

    assert_eq!(upstream_timeout(Some(0)), Some(604_800));
    assert_eq!(upstream_timeout(Some(30)), Some(30));
    assert_eq!(upstream_timeout(None), None);
}

#[test]
fn a_missing_key_error_names_every_source() {
    let missing = liter_llm::LiterLlmError::Authentication {
        message: "no API key provided and environment variable OPENAI_API_KEY is not set".to_string(),
        status: 401,
        upstream: None,
    };

    assert_eq!(
        client_build_error("openai/gpt-4o-mini", missing).to_string(),
        "Validation error: Failed to build LLM client for model 'openai/gpt-4o-mini': authentication failed: \
         no API key provided and environment variable OPENAI_API_KEY is not set (the xberg CLI's extract, \
         batch and embed commands also accept XBERG_LLM_API_KEY or --api-key-file)"
    );
}

#[test]
fn another_client_build_error_does_not_mention_an_api_key_source() {
    let other = liter_llm::LiterLlmError::Timeout;

    assert_eq!(
        client_build_error("openai/gpt-4o-mini", other).to_string(),
        format!(
            "Validation error: Failed to build LLM client for model 'openai/gpt-4o-mini': {}",
            liter_llm::LiterLlmError::Timeout
        )
    );
}
