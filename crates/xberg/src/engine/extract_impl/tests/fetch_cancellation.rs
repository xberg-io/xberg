use std::time::Duration;

use super::batch_plan_and_url::fetched_paths;
use super::followed_urls::local_url_config;
use super::*;
use crate::cancellation::CancellationToken;

/// A test that reaches this has waited for a response the call should have abandoned.
const PATIENCE: Duration = Duration::from_secs(10);

/// A server whose pages answer long after [`PATIENCE`].
async fn slow_pages(pages: &[&str]) -> wiremock::MockServer {
    let server = wiremock::MockServer::start().await;
    for page in pages {
        wiremock::Mock::given(wiremock::matchers::path(*page))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_raw("slow", "text/plain")
                    .set_delay(Duration::from_secs(25)),
            )
            .mount(&server)
            .await;
    }
    server
}

fn config_with_token(follow: bool) -> (ExtractionConfig, CancellationToken) {
    let token = CancellationToken::new();
    let mut config = ExtractionConfig {
        url: local_url_config(follow),
        ..Default::default()
    };
    config.runtime.cancel_token = Some(token.clone());
    (config, token)
}

/// Cancel `token` once the server has received its first request.
async fn cancel_on_first_request(server: &wiremock::MockServer, token: CancellationToken) {
    while server.received_requests().await.unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    token.cancel();
}

#[tokio::test]
async fn a_cancelled_call_stops_following_urls() {
    let server = slow_pages(&["/a", "/b"]).await;
    let (config, token) = config_with_token(true);
    let body = format!("see {0}/a and {0}/b", server.uri());
    let input = ExtractInput::from_bytes(body.into_bytes(), "text/plain", None);

    let engine = crate::engine::Engine::new_default();
    let options = Default::default();
    let call = tokio::time::timeout(PATIENCE, engine.extract(input, &config, &options));
    let (outcome, ()) = tokio::join!(call, cancel_on_first_request(&server, token));

    let outcome = outcome.expect("the call ends when it is cancelled");
    assert!(matches!(outcome, Err(XbergError::Cancelled)), "{outcome:?}");
    assert_eq!(fetched_paths(&server).await, ["/a"]);
}

#[tokio::test]
async fn a_cancelled_call_does_not_wait_for_its_url_input() {
    let server = slow_pages(&["/a"]).await;
    let (config, token) = config_with_token(false);
    let input = ExtractInput::from_uri(format!("{}/a", server.uri()));

    let engine = crate::engine::Engine::new_default();
    let options = Default::default();
    let call = tokio::time::timeout(PATIENCE, engine.extract(input, &config, &options));
    let (outcome, ()) = tokio::join!(call, cancel_on_first_request(&server, token));

    let outcome = outcome.expect("the call ends when it is cancelled");
    assert!(matches!(outcome, Err(XbergError::Cancelled)), "{outcome:?}");
}

#[tokio::test]
async fn a_cancelled_batch_does_not_wait_for_its_url_inputs() {
    let server = slow_pages(&["/a", "/b"]).await;
    let (config, token) = config_with_token(false);
    let inputs = vec![
        ExtractInput::from_uri(format!("{}/a", server.uri())),
        ExtractInput::from_uri(format!("{}/b", server.uri())),
    ];

    let engine = crate::engine::Engine::new_default();
    let options = Default::default();
    let call = tokio::time::timeout(PATIENCE, engine.extract_batch(inputs, &config, &options));
    let (outcome, ()) = tokio::join!(call, cancel_on_first_request(&server, token));

    let output = outcome.expect("the call ends when it is cancelled").unwrap();
    let codes: Vec<u32> = output.errors.iter().map(|error| error.code).collect();
    assert_eq!(codes, [XbergError::Cancelled.code(); 2]);
}

#[tokio::test]
async fn the_time_limit_covers_the_fetch_of_a_url_input() {
    let server = slow_pages(&["/a"]).await;
    let (mut config, _token) = config_with_token(false);
    config.extraction_timeout_secs = 1;
    let input = ExtractInput::from_uri(format!("{}/a", server.uri()));

    let engine = crate::engine::Engine::new_default();
    let outcome = tokio::time::timeout(PATIENCE, engine.extract(input, &config, &Default::default()))
        .await
        .expect("the call ends at its time limit");

    assert!(
        matches!(outcome, Err(XbergError::Timeout { limit_ms: 1000, .. })),
        "{outcome:?}"
    );
}
