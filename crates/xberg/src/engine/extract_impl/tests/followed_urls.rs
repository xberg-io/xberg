use super::batch_plan_and_url::{fetched_paths, linked_pages};
use super::*;
use crate::core::config::{FileExtractionConfig, OutputFormat, UrlExtractionConfig};

/// URL settings that reach a local test server and follow document URLs one level when `follow`.
pub(super) fn local_url_config(follow: bool) -> UrlExtractionConfig {
    let mut crawl = crawlberg::CrawlConfig::builder()
        .allow_private_networks(true)
        .respect_robots_txt(false)
        .build();
    crawl.download_documents = true;
    crawl.rate_limit_ms = Some(0);
    crawl.follow_document_urls = follow;
    crawl.document_url_depth = Some(1);
    let mut url = ExtractionConfig::default().url;
    url.mode = crate::UrlExtractionMode::Document;
    url.crawl = crawl;
    url
}

fn linking_input(server: &wiremock::MockServer, page: &str, config: Option<FileExtractionConfig>) -> ExtractInput {
    let body = format!("see {}{page}", server.uri());
    ExtractInput {
        config,
        ..ExtractInput::from_bytes(body.into_bytes(), "text/plain", None)
    }
}

fn following_override(follow: bool) -> Option<FileExtractionConfig> {
    Some(FileExtractionConfig {
        url: Some(local_url_config(follow)),
        output_format: Some(OutputFormat::Markdown),
        ..Default::default()
    })
}

fn output_formats(output: &ExtractionResult) -> Vec<Option<&str>> {
    output
        .results
        .iter()
        .map(|result| result.metadata.output_format.as_deref())
        .collect()
}

#[tokio::test]
async fn a_followed_document_is_extracted_with_the_config_of_its_input() {
    let server = linked_pages(&[("/child", &[])]).await;
    let config = ExtractionConfig {
        url: local_url_config(false),
        ..Default::default()
    };

    let output = crate::engine::Engine::new_default()
        .extract(
            linking_input(&server, "/child", following_override(true)),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(fetched_paths(&server).await, ["/child"]);
    assert_eq!(output_formats(&output), [Some("markdown"), Some("markdown")]);
}

#[tokio::test]
async fn an_input_that_turns_following_off_has_nothing_followed() {
    let server = linked_pages(&[("/child", &[])]).await;
    let config = ExtractionConfig {
        url: local_url_config(true),
        ..Default::default()
    };

    let output = crate::engine::Engine::new_default()
        .extract(
            linking_input(&server, "/child", following_override(false)),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(fetched_paths(&server).await, Vec::<String>::new());
    assert_eq!(output.results.len(), 1);
}

#[tokio::test]
async fn each_batch_input_is_followed_under_its_own_config() {
    let server = linked_pages(&[("/a", &[]), ("/b", &[])]).await;
    let config = ExtractionConfig {
        url: local_url_config(false),
        ..Default::default()
    };
    let inputs = vec![
        linking_input(&server, "/a", following_override(true)),
        linking_input(&server, "/b", None),
    ];

    let output = crate::engine::Engine::new_default()
        .extract_batch(inputs, &config, &Default::default())
        .await
        .unwrap();

    assert_eq!(fetched_paths(&server).await, ["/a"]);
    assert_eq!(output.results.len(), 3);
    assert_eq!(output.results[2].metadata.output_format.as_deref(), Some("markdown"));
}

#[test]
fn inputs_with_equal_settings_share_a_follow_scope() {
    use crate::core::config::RedactionConfig;
    use crate::types::redaction::PiiCategory;

    // Each call builds its own set, which iterates in its own order.
    let input = || {
        let redaction = RedactionConfig {
            categories: (0..16)
                .map(|index| PiiCategory::Custom(format!("label {index}")))
                .collect(),
            ..Default::default()
        };
        ExtractInput {
            config: Some(FileExtractionConfig {
                redaction: Some(redaction),
                ..Default::default()
            }),
            ..ExtractInput::from_bytes(Vec::new(), "text/plain", None)
        }
    };
    let config = ExtractionConfig::default();
    let mut state = RecursiveUrlState::from_inputs(std::iter::empty());

    let first = state.register_scope(&input(), &config);

    assert_eq!(state.register_scope(&input(), &config), first);
    let other = ExtractInput::from_bytes(Vec::new(), "text/plain", None);
    assert_ne!(state.register_scope(&other, &config), first);
}

#[tokio::test]
async fn request_headers_stay_on_the_origin_of_the_input() {
    let other = linked_pages(&[("/elsewhere", &[])]).await;
    let server = wiremock::MockServer::start().await;
    let body = format!("see {}/same\nsee {}/elsewhere", server.uri(), other.uri());
    for (page, body) in [("/start", body), ("/same", "end".to_string())] {
        wiremock::Mock::given(wiremock::matchers::path(page))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(body, "text/plain"))
            .mount(&server)
            .await;
    }
    let mut url = local_url_config(true);
    url.crawl.custom_headers.insert("x-caller".into(), "value".into());
    let config = ExtractionConfig {
        url,
        ..Default::default()
    };

    crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(format!("{}/start", server.uri())),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    let sent = async |server: &wiremock::MockServer| -> Vec<(String, bool)> {
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .map(|request| (request.url.path().to_string(), request.headers.contains_key("x-caller")))
            .collect()
    };
    assert_eq!(
        sent(&server).await,
        [("/start".to_string(), true), ("/same".to_string(), true)]
    );
    assert_eq!(sent(&other).await, [("/elsewhere".to_string(), false)]);
}
