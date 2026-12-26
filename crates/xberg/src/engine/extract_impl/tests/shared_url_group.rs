use std::time::Duration;

use super::followed_urls::local_url_config;
use super::*;
use crate::plugins::{DocumentExtractor, Plugin};

/// Returns the text of its input once a second conversion is running beside it.
struct WaitsForAPeer(tokio::sync::Barrier);

impl Plugin for WaitsForAPeer {
    fn name(&self) -> &str {
        "waits-for-a-peer"
    }
}

#[async_trait::async_trait]
impl DocumentExtractor for WaitsForAPeer {
    async fn extract(&self, input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
        tokio::time::timeout(Duration::from_secs(5), self.0.wait())
            .await
            .map_err(|_| XbergError::Other("no second conversion started".to_string()))?;
        Ok(ExtractedDocument {
            content: String::from_utf8_lossy(input.bytes.as_deref().unwrap_or_default()).into_owned(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/plain", "text/markdown", "text/html"]
    }

    fn priority(&self) -> i32 {
        1000
    }
}

#[tokio::test]
async fn fetched_batch_inputs_are_converted_together_and_kept_in_order() {
    let server = wiremock::MockServer::start().await;
    for (page, body) in [("/a", "first page"), ("/b", "second page")] {
        wiremock::Mock::given(wiremock::matchers::path(page))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(body, "text/plain"))
            .mount(&server)
            .await;
    }
    let plugins = Arc::new(crate::plugins::set::PluginSet::cached_for_test());
    plugins
        .register_document_extractor(Arc::new(WaitsForAPeer(tokio::sync::Barrier::new(2))))
        .unwrap();
    let mut config = ExtractionConfig {
        url: local_url_config(false),
        ..Default::default()
    }
    .with_plugin_set(plugins);
    config.runtime.max_threads = Some(4);
    let inputs = vec![
        ExtractInput::from_uri(format!("{}/a", server.uri())),
        ExtractInput::from_uri(format!("{}/b", server.uri())),
    ];

    let output = crate::engine::Engine::new_default()
        .extract_batch(inputs, &config, &Default::default())
        .await
        .unwrap();

    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let contents: Vec<&str> = output.results.iter().map(|result| result.content.trim()).collect();
    assert_eq!(contents, ["first page", "second page"]);
}
