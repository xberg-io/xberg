// -----------------------------------------------------------------------
// Custom-provider collisions across configs (GH#3589).
//
// liter-llm's custom-provider registry is process-global and keyed by provider name:
// `register_custom_provider` replaces a same-named entry, and per-request routing walks
// that registry. Two xberg configs that name the same custom provider therefore used to
// share one registry entry, so one config's requests could reach the other's endpoint
// (with the first config's key). Registrations are now scoped by a hash of the provider's
// routing-relevant fields, and the model prefix a client sends is rewritten to the scoped
// name, so distinct configs never share an entry.
// -----------------------------------------------------------------------

fn collision_chat_response(model: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "test",
        "object": "chat.completion",
        "created": 12345,
        "model": model,
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "ok" },
            "finish_reason": "stop"
        }]
    })
}

/// A mock endpoint that answers one chat-completion request for any model and records it.
async fn mount_collision_chat_endpoint(server: &wiremock::MockServer) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(collision_chat_response("m")))
        .mount(server)
        .await;
}

fn colliding_provider_config(provider_name: &str, base_url: &str, api_key: &str) -> LlmConfig {
    LlmConfig {
        model: format!("{provider_name}/m"),
        api_key: Some(api_key.to_string()),
        load_env: Some(false),
        max_retries: Some(0),
        providers: Some(vec![LlmProviderConfig {
            name: provider_name.to_string(),
            base_url: base_url.trim_end_matches('/').to_string(),
            auth_header: None,
            model_prefixes: vec![format!("{provider_name}/")],
        }]),
        ..LlmConfig::default()
    }
}

fn collision_chat_request(config: &LlmConfig) -> liter_llm::ChatCompletionRequest {
    liter_llm::ChatCompletionRequest {
        model: request_model(config),
        messages: vec![liter_llm::Message::User(liter_llm::UserMessage {
            content: liter_llm::UserContent::Text("hello".to_string()),
            name: None,
        })],
        ..Default::default()
    }
}

async fn send_collision_chat(client: &ManagedClient, config: &LlmConfig) {
    use liter_llm::LlmClient;

    client
        .chat(collision_chat_request(config))
        .await
        .expect("chat request should reach the config's endpoint");
}

/// The model the server receives must stay the caller's model, never the internal
/// scoped routing prefix, and the key must be the one from that config.
async fn assert_endpoint_received(server: &wiremock::MockServer, expected_model: &str, expected_key: &str) {
    let requests = server.received_requests().await.expect("wiremock records requests");
    assert_eq!(requests.len(), 1, "expected exactly one request at this endpoint");
    let body: serde_json::Value = requests[0].body_json().expect("JSON request body");
    assert_eq!(
        body.get("model").and_then(serde_json::Value::as_str),
        Some(expected_model),
        "the provider must strip the scoped routing prefix before the request goes out"
    );
    let expected_auth = format!("Bearer {expected_key}");
    assert_eq!(
        requests[0]
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok()),
        Some(expected_auth.as_str()),
        "each config must authenticate with its own key"
    );
}

/// Two configs in one process, same custom provider name, different endpoints: each must
/// reach its own endpoint with its own key. This is the requirement from GH#3589; the
/// interleaved registration test below is the deterministic regression for it.
#[tokio::test]
async fn should_route_two_configs_with_the_same_provider_name_to_their_own_endpoints() {
    let server_a = wiremock::MockServer::start().await;
    let server_b = wiremock::MockServer::start().await;
    mount_collision_chat_endpoint(&server_a).await;
    mount_collision_chat_endpoint(&server_b).await;

    let config_a = colliding_provider_config("xberg-collision-e2e", &server_a.uri(), "dummy-key-a");
    let config_b = colliding_provider_config("xberg-collision-e2e", &server_b.uri(), "dummy-key-b");

    let client_b = create_client(&config_b).expect("build client b");
    let client_a = create_client(&config_a).expect("build client a");

    send_collision_chat(&client_a, &config_a).await;
    send_collision_chat(&client_b, &config_b).await;

    assert_endpoint_received(&server_a, "m", "dummy-key-a").await;
    assert_endpoint_received(&server_b, "m", "dummy-key-b").await;
}

/// `build_client_config` registers a config's providers before its client is built, but
/// the two steps are not atomic: two threads can interleave them. This pins the
/// interleaving deterministically — config A registers, config B registers, then A's
/// client is built — and requires A's client to still route to A's endpoint.
#[tokio::test]
async fn should_route_a_client_built_after_another_config_registered_the_same_name() {
    let server_a = wiremock::MockServer::start().await;
    let server_b = wiremock::MockServer::start().await;
    mount_collision_chat_endpoint(&server_a).await;
    mount_collision_chat_endpoint(&server_b).await;

    let config_a = colliding_provider_config("xberg-collision-interleaved", &server_a.uri(), "dummy-key-a");
    let config_b = colliding_provider_config("xberg-collision-interleaved", &server_b.uri(), "dummy-key-b");

    let client_config_a = build_client_config(&config_a).expect("register and configure a");
    build_client_config(&config_b).expect("register and configure b");
    let client_a = build_managed_client(&config_a, client_config_a).expect("build client a");

    send_collision_chat(&client_a, &config_a).await;

    assert_endpoint_received(&server_a, "m", "dummy-key-a").await;
    assert_eq!(
        server_b
            .received_requests()
            .await
            .expect("wiremock records requests")
            .len(),
        0,
        "config A's request must not reach config B's endpoint"
    );
}

/// Same requirement under the real interleaving: both clients are built concurrently, as
/// two extractions in one process do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_route_concurrently_built_clients_each_to_their_own_endpoint() {
    let server_a = wiremock::MockServer::start().await;
    let server_b = wiremock::MockServer::start().await;
    mount_collision_chat_endpoint(&server_a).await;
    mount_collision_chat_endpoint(&server_b).await;

    let config_a = colliding_provider_config("xberg-collision-concurrent", &server_a.uri(), "dummy-key-a");
    let config_b = colliding_provider_config("xberg-collision-concurrent", &server_b.uri(), "dummy-key-b");

    let barrier = Arc::new(std::sync::Barrier::new(2));
    let (client_a, client_b) = std::thread::scope(|scope| {
        let a_barrier = Arc::clone(&barrier);
        let a_config = &config_a;
        let a = scope.spawn(move || {
            a_barrier.wait();
            create_client(a_config).expect("build client a")
        });
        let b_config = &config_b;
        let b = scope.spawn(move || {
            barrier.wait();
            create_client(b_config).expect("build client b")
        });
        (a.join().expect("client a thread"), b.join().expect("client b thread"))
    });

    send_collision_chat(&client_a, &config_a).await;
    send_collision_chat(&client_b, &config_b).await;

    assert_endpoint_received(&server_a, "m", "dummy-key-a").await;
    assert_endpoint_received(&server_b, "m", "dummy-key-b").await;
}

/// Identical provider definitions must map to one scoped registration (idempotent), while
/// any difference in base URL, auth header, or prefixes must map to a different one.
#[test]
fn should_derive_a_stable_scoped_provider_name_from_routing_fields() {
    let base = LlmProviderConfig {
        name: "xberg-scoped-name".to_string(),
        base_url: "https://one.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["xberg-scoped-name/".to_string()],
    };

    assert_eq!(scoped_provider_name(&base), scoped_provider_name(&base.clone()));

    let mut other_url = base.clone();
    other_url.base_url = "https://two.example.com/v1".to_string();
    assert_ne!(scoped_provider_name(&base), scoped_provider_name(&other_url));

    let mut other_auth = base.clone();
    other_auth.auth_header = Some("X-Api-Key".to_string());
    assert_ne!(scoped_provider_name(&base), scoped_provider_name(&other_auth));

    let mut other_prefixes = base.clone();
    other_prefixes.model_prefixes = vec!["xberg-scoped-name/".to_string(), "extra/".to_string()];
    assert_ne!(scoped_provider_name(&base), scoped_provider_name(&other_prefixes));

    // The scoped name keeps the configured name readable, and never contains the key.
    assert!(
        scoped_provider_name(&base).starts_with("xberg-scoped-name--xb"),
        "scoped name should stay attributable to the configured provider"
    );
}

/// The model a client sends is rewritten to the scoped provider name, and the original
/// name prefix is removed exactly the way liter-llm's `strip_model_prefix` does it, so the
/// provider strips the scoped prefix and the server receives the caller's model.
#[test]
fn should_rewrite_the_model_to_the_scoped_provider_name() {
    let provider = LlmProviderConfig {
        name: "xberg-rewrite".to_string(),
        base_url: "https://rewrite.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["xberg-rewrite/".to_string()],
    };
    let scoped = scoped_provider_name(&provider);
    let config = LlmConfig {
        model: "xberg-rewrite/model-7b".to_string(),
        providers: Some(vec![provider]),
        ..LlmConfig::default()
    };

    assert_eq!(request_model(&config), format!("{scoped}/model-7b"));
}

/// A provider may claim models by a prefix that is not its name (e.g. `my-`). The scoped
/// rewrite still applies, and the rest of the model is preserved verbatim.
#[test]
fn should_rewrite_a_model_claimed_by_a_non_name_prefix() {
    let provider = LlmProviderConfig {
        name: "xberg-prefix".to_string(),
        base_url: "https://prefix.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["my-".to_string()],
    };
    let scoped = scoped_provider_name(&provider);
    let config = LlmConfig {
        model: "my-model-7b".to_string(),
        providers: Some(vec![provider]),
        ..LlmConfig::default()
    };

    assert_eq!(request_model(&config), format!("{scoped}/my-model-7b"));
}

/// A model no configured provider claims must reach the request untouched — the rewrite is
/// scoped to providers this config owns.
#[test]
fn should_leave_an_unclaimed_model_untouched() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        providers: Some(vec![LlmProviderConfig {
            name: "xberg-unclaimed".to_string(),
            base_url: "https://unclaimed.example.com/v1".to_string(),
            auth_header: None,
            model_prefixes: vec!["xberg-unclaimed/".to_string()],
        }]),
        ..LlmConfig::default()
    };

    assert_eq!(request_model(&config), "openai/gpt-4o");
}

/// With several providers in one config, the model is routed through the first provider
/// whose prefix claims it — matching liter-llm's registry order within one config.
#[test]
fn should_pick_the_provider_that_claims_the_model() {
    let first = LlmProviderConfig {
        name: "xberg-first".to_string(),
        base_url: "https://first.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["xberg-first/".to_string()],
    };
    let second = LlmProviderConfig {
        name: "xberg-second".to_string(),
        base_url: "https://second.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["xberg-second/".to_string()],
    };
    let config = LlmConfig {
        model: "xberg-second/model-7b".to_string(),
        providers: Some(vec![first, second.clone()]),
        ..LlmConfig::default()
    };

    assert_eq!(
        request_model(&config),
        format!("{}/model-7b", scoped_provider_name(&second))
    );
}

/// A `model_limits` key that names a configured custom provider's model
/// must be translated to the scoped request model, or the limit would silently stop
/// applying now that requests carry the scoped prefix (GH#3589).
#[test]
fn should_key_budget_limits_on_the_scoped_request_model() {
    let provider = LlmProviderConfig {
        name: "xberg-budget".to_string(),
        base_url: "https://budget.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["xberg-budget/".to_string()],
    };
    let mut model_limits = std::collections::HashMap::new();
    model_limits.insert("xberg-budget/model-7b".to_string(), 5.0);
    model_limits.insert("openai/gpt-4o".to_string(), 2.0);
    let config = LlmConfig {
        model: "xberg-budget/model-7b".to_string(),
        providers: Some(vec![provider.clone()]),
        budget: Some(Box::new(LlmBudgetConfig {
            model_limits: Some(model_limits),
            ..LlmBudgetConfig::default()
        })),
        ..LlmConfig::default()
    };

    let budget = to_liter_llm_config(&config).budget.expect("budget config present");
    let model_limits = budget.model_limits.as_ref().expect("model_limits present");

    assert_eq!(
        model_limits.get(&request_model(&config)),
        Some(&5.0),
        "the configured model's limit must follow the scoped request model"
    );
    assert_eq!(
        model_limits.get("openai/gpt-4o"),
        Some(&2.0),
        "a model no custom provider claims must keep its configured key"
    );
}

/// An empty prefix (as opposed to an empty list) would claim every model in the rewrite,
/// so it must be rejected just as liter-llm rejects it — the scoped registration replaces
/// the prefix list, so that upstream check no longer runs.
#[test]
fn should_reject_a_provider_with_an_empty_model_prefix() {
    let config = LlmConfig {
        model: "openai/gpt-4o".to_string(),
        providers: Some(vec![LlmProviderConfig {
            name: "xberg-empty-prefix".to_string(),
            base_url: "https://empty-prefix.example.com/v1".to_string(),
            auth_header: None,
            model_prefixes: vec![String::new()],
        }]),
        ..LlmConfig::default()
    };

    match build_client_config(&config) {
        Err(crate::XbergError::Validation { message, .. }) => {
            assert!(message.contains("xberg-empty-prefix"), "{message}");
            assert!(message.contains("model_prefixes"), "{message}");
        }
        other => panic!("expected a Validation error, got {other:?}"),
    }
}

/// A model that starts with the provider name but not with `name/` is not a name prefix
/// under liter-llm's stripping rules, so the whole model moves behind the scoped prefix
/// and comes back unchanged.
#[test]
fn should_not_strip_a_name_that_is_not_followed_by_a_slash() {
    let provider = LlmProviderConfig {
        name: "acme".to_string(),
        base_url: "https://acme.example.com/v1".to_string(),
        auth_header: None,
        model_prefixes: vec!["acme".to_string()],
    };
    let scoped = scoped_provider_name(&provider);
    let config = LlmConfig {
        model: "acme-fast".to_string(),
        providers: Some(vec![provider]),
        ..LlmConfig::default()
    };

    assert_eq!(request_model(&config), format!("{scoped}/acme-fast"));
}
