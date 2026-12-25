//! Integration tests for the unified enrichment chokepoint.

use xberg::types::ExtractedDocument;
use xberg::{EnrichedResult, EnrichmentConfig, enrich};

fn bare_result(content: &str) -> ExtractedDocument {
    let mut result = ExtractedDocument::default();
    result.content = content.to_string();
    result
}

/// A default config is a no-op: the extraction passes through unchanged and
/// every enrichment field is `None`.
#[tokio::test]
async fn enrich_with_no_config_is_identity() {
    let extraction = bare_result("Some document text.");
    let config = EnrichmentConfig::default();
    let enriched: EnrichedResult = enrich(extraction.clone(), &config).await.unwrap();

    assert_eq!(enriched.extraction.content, extraction.content);

    #[cfg(feature = "ner")]
    assert!(enriched.entities.is_none());

    #[cfg(feature = "classification")]
    assert!(enriched.classification.is_none());

    #[cfg(feature = "captioning")]
    assert!(enriched.captions.is_none());
}

/// Captioning with an empty images list produces `Some(vec![])`, not `None`.
#[cfg(feature = "captioning")]
#[tokio::test]
async fn enrich_captioning_empty_images_yields_empty_vec() {
    use xberg::core::config::LlmConfig;
    use xberg::enrich::CaptioningEnrichmentConfig;

    let extraction = bare_result("no images here");
    let config = EnrichmentConfig {
        captioning: Some(CaptioningEnrichmentConfig {
            max_images: None,
            config: LlmConfig::default(),
            custom_prompt: None,
        }),
        ..Default::default()
    };
    let enriched = enrich(extraction, &config).await.unwrap();
    assert_eq!(enriched.captions, Some(vec![]));

    #[cfg(feature = "ner")]
    assert!(enriched.entities.is_none());
    #[cfg(feature = "classification")]
    assert!(enriched.classification.is_none());
}

/// A model server that classifies one page as an invoice.
#[cfg(feature = "classification")]
async fn classification_server() -> wiremock::MockServer {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-enrich-fixture",
            "object": "chat.completion",
            "created": 0,
            "model": "gpt-4o-mini",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": r#"{"label":"invoice","confidence":0.75}"# },
                "finish_reason": "stop",
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 },
        })))
        .expect(1)
        .mount(&server)
        .await;
    server
}

#[cfg(feature = "classification")]
fn classification_of(server: &wiremock::MockServer) -> xberg::enrich::ClassificationEnrichmentConfig {
    use xberg::core::config::{LlmConfig, PageClassificationConfig};

    xberg::enrich::ClassificationEnrichmentConfig {
        config: PageClassificationConfig {
            labels: vec!["invoice".to_string(), "memo".to_string()],
            multi_label: false,
            prompt_template: None,
            max_pages: None,
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                api_key: Some("test-key".to_string()),
                base_url: Some(server.uri()),
                timeout_secs: Some(5),
                max_retries: Some(0),
                ..Default::default()
            },
        },
    }
}

/// Classification alone: entities and captions stay `None`.
#[cfg(feature = "classification")]
#[tokio::test]
async fn enrich_classification_leaves_other_stages_none() {
    let server = classification_server().await;
    // `EnrichmentConfig` gains fields under other features, so the update is
    // load-bearing there and only redundant in this narrow combination. ~keep
    #[allow(clippy::needless_update)]
    let config = EnrichmentConfig {
        classification: Some(classification_of(&server)),
        ..Default::default()
    };

    let enriched = enrich(bare_result("An invoice for $100."), &config)
        .await
        .expect("classification against the mock server succeeds");

    let pages = enriched
        .extraction
        .page_classifications
        .as_ref()
        .expect("classification ran");
    assert_eq!(pages[0].labels[0].label, "invoice");
    #[cfg(feature = "ner")]
    assert!(enriched.entities.is_none());
    #[cfg(feature = "captioning")]
    assert!(enriched.captions.is_none());
}

/// Stub NerBackend that returns two hardcoded entities.
#[cfg(feature = "ner")]
mod stub_ner {
    use async_trait::async_trait;
    use xberg::Result;
    use xberg::text::ner::NerBackend;
    use xberg::types::entity::{Entity, EntityCategory};

    pub struct StubBackend;

    #[async_trait]
    impl NerBackend for StubBackend {
        async fn detect(&self, _text: &str, _categories: &[EntityCategory]) -> Result<Vec<Entity>> {
            Ok(vec![
                Entity {
                    category: EntityCategory::Person,
                    text: "Alice".to_string(),
                    start: 0,
                    end: 5,
                    confidence: Some(0.99),
                },
                Entity {
                    category: EntityCategory::Organization,
                    text: "Acme".to_string(),
                    start: 16,
                    end: 20,
                    confidence: Some(0.95),
                },
            ])
        }
    }
}

/// NER with a stub backend: entities are populated, classification and captions stay None.
#[cfg(feature = "ner")]
#[tokio::test]
async fn enrich_ner_with_stub_backend_populates_entities() {
    use std::sync::Arc;

    use xberg::enrich::NerEnrichmentConfig;
    use xberg::types::entity::EntityCategory;

    use stub_ner::StubBackend;

    let extraction = bare_result("Alice works at Acme Corp.");
    // `EnrichmentConfig` gains fields under other features, so the update is
    // load-bearing there and only redundant in this narrow combination. ~keep
    #[allow(clippy::needless_update)]
    let config = EnrichmentConfig {
        ner: Some(NerEnrichmentConfig {
            backend: Arc::new(StubBackend),
            categories: vec![EntityCategory::Person, EntityCategory::Organization],
        }),
        ..Default::default()
    };

    let enriched = enrich(extraction, &config).await.unwrap();
    let entities = enriched.entities.expect("entities should be Some");
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0].text, "Alice");
    assert_eq!(entities[0].category, EntityCategory::Person);
    assert_eq!(entities[1].text, "Acme");
    assert_eq!(entities[1].category, EntityCategory::Organization);

    #[cfg(feature = "classification")]
    assert!(enriched.classification.is_none());
    #[cfg(feature = "captioning")]
    assert!(enriched.captions.is_none());
}

/// A stage that fails hands the document back with what the earlier stages wrote on it.
#[cfg(all(feature = "classification", feature = "ner"))]
#[tokio::test]
async fn enrich_failure_keeps_the_document_and_the_earlier_stage_results() {
    use std::sync::Arc;

    use async_trait::async_trait;
    use xberg::enrich::NerEnrichmentConfig;
    use xberg::text::ner::NerBackend;
    use xberg::types::entity::{Entity, EntityCategory};
    use xberg::{Result, XbergError};

    struct FailingBackend;

    #[async_trait]
    impl NerBackend for FailingBackend {
        async fn detect(&self, _text: &str, _categories: &[EntityCategory]) -> Result<Vec<Entity>> {
            Err(XbergError::Other("ner backend is down".to_string()))
        }
    }

    let server = classification_server().await;

    // `EnrichmentConfig` gains fields under other features, so the update is
    // load-bearing there and only redundant in this narrow combination. ~keep
    #[allow(clippy::needless_update)]
    let config = EnrichmentConfig {
        classification: Some(classification_of(&server)),
        ner: Some(NerEnrichmentConfig {
            backend: Arc::new(FailingBackend),
            categories: vec![],
        }),
        ..Default::default()
    };

    let error = match enrich(bare_result("Invoice 42 for Acme."), &config).await {
        Ok(_) => panic!("the NER stage must fail"),
        Err(error) => error,
    };

    assert!(!format!("{error:?}").contains("Invoice 42"));
    assert_eq!(error.extraction.content, "Invoice 42 for Acme.");
    let pages = error
        .extraction
        .page_classifications
        .as_ref()
        .expect("classification ran before the failure");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].labels[0].label, "invoice");
    assert_eq!(error.extraction.llm_usage.as_ref().map(Vec::len), Some(1));
    assert!(error.extraction.entities.is_none());
    assert!(matches!(XbergError::from(error), XbergError::Other(message) if message == "ner backend is down"));
}
