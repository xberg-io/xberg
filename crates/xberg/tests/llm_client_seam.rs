//! An engine's LLM requests go to the client injected with `EngineBuilder::with_llm_client`.
//!
//! Every configuration points at a mock provider, so a request that bypasses the client is counted
//! there.

#![cfg(all(feature = "liter-llm", feature = "tokio-runtime", not(target_arch = "wasm32")))]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};
use xberg::engine::Engine;
use xberg::engine::seams::{
    ChatRequest, ChatResponse, EmbedRequest, EmbedResponse, LlmClient, RerankRequest, RerankResponse,
};
use xberg::types::LlmUsage;
use xberg::{
    ExtractInput, ExtractOptions, ExtractionConfig, LlmConfig, RegionKind, Result, StructuredExtractionConfig,
    XbergError,
};

const TEXT: &[u8] = b"Invoice number: INV-001. Vendor: Acme Corp. Total: $42.00, due at the end of the month.";

/// What the host client does with a chat request.
enum Answer {
    Reply(&'static str),
    /// Reply with the content paired with the request's source.
    #[cfg_attr(
        not(all(
            feature = "ocr",
            feature = "classification",
            feature = "ner-llm",
            feature = "translation"
        )),
        allow(dead_code)
    )]
    BySource(&'static [(&'static str, &'static str)]),
    Refuse,
    /// Serve the request through a public function of the crate.
    Delegate(Box<LlmConfig>),
}

struct HostClient {
    answer: Answer,
    sources: Mutex<Vec<String>>,
}

impl HostClient {
    fn new(answer: Answer) -> Arc<Self> {
        Arc::new(Self {
            answer,
            sources: Mutex::default(),
        })
    }

    fn record(&self, source: String) {
        self.sources.lock().expect("sources lock").push(source);
    }

    fn sources(&self) -> Vec<String> {
        self.sources.lock().expect("sources lock").clone()
    }
}

#[async_trait]
impl LlmClient for HostClient {
    async fn chat(&self, _config: &LlmConfig, request: ChatRequest) -> Result<(ChatResponse, Option<LlmUsage>)> {
        self.record(request.source.clone());
        let content = match &self.answer {
            Answer::Reply(content) => (*content).to_owned(),
            Answer::BySource(replies) => replies
                .iter()
                .find(|(source, _)| *source == request.source)
                .map(|(_, content)| (*content).to_owned())
                .ok_or_else(|| XbergError::validation(format!("no reply for source {}", request.source)))?,
            Answer::Refuse => return Err(XbergError::validation("budget exhausted")),
            Answer::Delegate(config) => {
                xberg::llm::region_extractor::extract_region_with_vlm(
                    b"png",
                    "image/png",
                    RegionKind::Caption,
                    config,
                    None,
                )
                .await?
            }
        };
        Ok((ChatResponse::new(Some(content), "host-model"), None))
    }

    async fn embed(&self, _config: &LlmConfig, request: EmbedRequest) -> Result<(EmbedResponse, Option<LlmUsage>)> {
        self.record(request.source);
        let vectors = (0u32..).zip(&request.inputs).map(|(index, _)| (index, vec![1.0, 0.0]));
        Ok((EmbedResponse::new(vectors.collect()), None))
    }

    async fn rerank(&self, _config: &LlmConfig, request: RerankRequest) -> Result<(RerankResponse, Option<LlmUsage>)> {
        self.record(request.source);
        Ok((RerankResponse::new(Vec::new()), None))
    }
}

async fn provider(expected_requests: u64) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-1", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "{\"total\":7}"},
                "finish_reason": "stop"
            }]
        })))
        .expect(expected_requests)
        .mount(&server)
        .await;
    server
}

fn llm(server: &MockServer) -> LlmConfig {
    LlmConfig {
        model: "openai/gpt-4o-mini".to_owned(),
        api_key: Some("test-key".to_owned()),
        base_url: Some(server.uri()),
        load_env: Some(false),
        max_retries: Some(0),
        ..Default::default()
    }
}

fn engine(client: &Arc<HostClient>) -> Engine {
    let client: Arc<dyn LlmClient> = client.clone();
    Engine::builder().with_llm_client(client).build()
}

fn structured(server: &MockServer) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        structured_extraction: Some(StructuredExtractionConfig {
            schema: json!({"type": "object"}),
            llm: llm(server),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn text_input() -> ExtractInput {
    ExtractInput::from_bytes(TEXT.to_vec(), "text/plain", None)
}

#[tokio::test]
async fn an_engine_without_a_client_reaches_the_provider() {
    let server = provider(1).await;

    let output = Engine::new_default()
        .extract(text_input(), &structured(&server), &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(output.results[0].structured_output, Some(json!({"total": 7})));
}

#[tokio::test]
async fn structured_extraction_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"total\":12}"));

    let output = engine(&client)
        .extract(text_input(), &structured(&server), &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(output.results[0].structured_output, Some(json!({"total": 12})));
    assert_eq!(client.sources(), ["structured_extraction"]);
}

#[tokio::test]
async fn every_item_of_a_batch_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"total\":12}"));
    let second = ExtractInput::from_bytes(b"A second document with its own total.".to_vec(), "text/plain", None);

    let output = engine(&client)
        .extract_batch(vec![text_input(), second], &structured(&server), &Default::default())
        .await
        .expect("batch succeeds");

    assert_eq!(output.results.len(), 2);
    assert_eq!(client.sources(), ["structured_extraction", "structured_extraction"]);
}

#[tokio::test]
async fn every_item_of_a_streamed_batch_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"total\":12}"));
    let second = ExtractInput::from_bytes(b"A second document with its own total.".to_vec(), "text/plain", None);
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&outputs);

    engine(&client)
        .extract_batch_streaming(
            vec![text_input(), second],
            &structured(&server),
            move |output| {
                let structured = output.results.into_iter().map(|result| result.structured_output);
                sink.lock().expect("outputs lock").extend(structured);
            },
            &ExtractOptions::default(),
        )
        .await
        .expect("batch succeeds");

    let total = Some(json!({"total": 12}));
    assert_eq!(*outputs.lock().expect("outputs lock"), [total.clone(), total]);
    assert_eq!(client.sources(), ["structured_extraction", "structured_extraction"]);
}

/// A one-page PDF with a line of native text.
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
fn native_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let content = document.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 72 720 Td (Invoice number INV-001 from Acme Corp) Tj ET".to_vec(),
    ));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize PDF");
    bytes
}

/// No layout page is selected, so no layout model runs.
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[tokio::test]
async fn layout_page_extraction_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"total\":12}"));
    let input = ExtractInput::from_bytes(native_pdf(), "application/pdf", None);

    let output = engine(&client)
        .extract_with_layout_pages(input, &structured(&server), Vec::new(), &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(output.results[0].structured_output, Some(json!({"total": 12})));
    assert_eq!(client.sources(), ["structured_extraction"]);
}

#[tokio::test]
async fn a_client_refusal_reaches_the_warning_unchanged() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Refuse);

    let output = engine(&client)
        .extract(text_input(), &structured(&server), &Default::default())
        .await
        .expect("a failed stage keeps the document");

    let warning = output.results[0]
        .processing_warnings
        .iter()
        .find(|warning| warning.source == "structured_extraction")
        .expect("structured extraction warning");
    assert_eq!(
        warning.message,
        format!(
            "Structured extraction failed: {}",
            XbergError::validation("budget exhausted")
        )
    );
}

#[tokio::test]
async fn a_client_can_serve_a_request_through_a_public_function() {
    let server = provider(1).await;
    let client = HostClient::new(Answer::Delegate(Box::new(llm(&server))));

    let output = engine(&client)
        .extract(text_input(), &structured(&server), &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(output.results[0].structured_output, Some(json!({"total": 7})));
    assert_eq!(client.sources(), ["structured_extraction"]);
}

#[cfg(feature = "summarization-llm")]
#[tokio::test]
async fn abstractive_summaries_use_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("An invoice."));
    let config = ExtractionConfig {
        use_cache: false,
        summarization: Some(xberg::SummarizationConfig {
            strategy: xberg::SummaryStrategy::Abstractive,
            max_tokens: None,
            llm: Some(llm(&server)),
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let summary = output.results[0].summary.as_ref().expect("summary");
    assert_eq!(summary.text, "An invoice.");
    assert_eq!(client.sources(), ["summarisation_abstractive"]);
}

/// Chunk classification sends its requests from tasks it spawns.
#[cfg(all(feature = "classification", feature = "chunking"))]
#[tokio::test]
async fn chunk_classification_tasks_use_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"results\":[]}"));
    let config = ExtractionConfig {
        use_cache: false,
        chunking: Some(xberg::ChunkingConfig::default()),
        chunk_classification: Some(xberg::ChunkClassificationConfig {
            definitions: vec![xberg::ChunkClassificationDefinition {
                label: "invoice".to_owned(),
                description: "Billing text".to_owned(),
            }],
            llm: llm(&server),
            ..Default::default()
        }),
        ..Default::default()
    };

    engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(client.sources(), ["chunk_classification"]);
}

/// Hosted chunk embeddings are requested from a synchronous stage that blocks on the client.
#[cfg(feature = "embeddings")]
#[tokio::test]
async fn hosted_chunk_embeddings_use_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply(""));
    let config = ExtractionConfig {
        use_cache: false,
        chunking: Some(xberg::ChunkingConfig {
            embedding: Some(xberg::EmbeddingConfig {
                model: xberg::EmbeddingModelType::Llm {
                    llm: Box::new(llm(&server)),
                },
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let chunks = output.results[0].chunks.as_ref().expect("chunks");
    assert_eq!(chunks[0].embedding, Some(vec![1.0, 0.0]));
    assert_eq!(client.sources(), ["embeddings"]);
}

#[cfg(feature = "ocr")]
fn blank_png() -> ExtractInput {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(64, 64, image::Rgb([255, 255, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("encode PNG");
    ExtractInput::from_bytes(png.into_inner(), "image/png", None)
}

#[cfg(feature = "ocr")]
#[tokio::test]
async fn vlm_ocr_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("Scanned total: 12"));
    let config = ExtractionConfig {
        use_cache: false,
        output_format: xberg::OutputFormat::Plain,
        ocr: Some(xberg::OcrConfig {
            backend: "vlm".to_owned(),
            vlm_config: Some(llm(&server)),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(blank_png(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    assert_eq!(output.results[0].content, "Scanned total: 12");
    assert_eq!(client.sources(), ["vlm_ocr"]);
}

#[cfg(feature = "classification")]
#[tokio::test]
async fn page_classification_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("{\"label\":\"invoice\"}"));
    let config = ExtractionConfig {
        use_cache: false,
        page_classification: Some(xberg::PageClassificationConfig {
            max_pages: None,
            prompt_template: None,
            labels: vec!["invoice".to_owned(), "memo".to_owned()],
            multi_label: false,
            llm: llm(&server),
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let pages = &output.results[0].page_classifications;
    assert_eq!(pages[0].labels[0].label, "invoice");
    assert_eq!(client.sources(), ["page_classification"]);
}

#[cfg(feature = "translation")]
#[tokio::test]
async fn translation_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("Eine Rechnung."));
    let config = ExtractionConfig {
        use_cache: false,
        translation: Some(xberg::TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_owned(),
            source_lang: None,
            preserve_markup: false,
            llm: llm(&server),
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let translation = output.results[0].translation.as_ref().expect("translation");
    assert_eq!(translation.content, "Eine Rechnung.");
    assert_eq!(client.sources(), ["translation_content"]);
}

#[cfg(feature = "ner-llm")]
#[tokio::test]
async fn llm_entity_recognition_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply(
        "{\"entities\":[{\"text\":\"Acme Corp\",\"category\":\"organization\",\"confidence\":0.9}]}",
    ));
    let config = ExtractionConfig {
        use_cache: false,
        ner: Some(xberg::NerConfig {
            backend: xberg::NerBackendKind::Llm,
            llm: Some(llm(&server)),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(text_input(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let entities = output.results[0].entities.as_ref().expect("entities");
    let texts: Vec<&str> = entities.iter().map(|entity| entity.text.as_str()).collect();
    assert_eq!(texts, ["Acme Corp"]);
    assert_eq!(client.sources(), ["ner"]);
}

/// Captioning sends its requests from tasks it spawns.
#[cfg(all(feature = "ocr", feature = "captioning"))]
#[tokio::test]
async fn captioning_tasks_use_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::Reply("A blank page"));
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        captioning: Some(xberg::CaptioningConfig {
            llm: llm(&server),
            min_image_area: 1,
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(blank_png(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let images = output.results[0].images.as_ref().expect("images");
    assert_eq!(images[0].caption.as_deref(), Some("A blank page"));
    assert_eq!(client.sources(), ["vlm_ocr"]);
}

#[cfg(all(
    feature = "ocr",
    feature = "classification",
    feature = "ner-llm",
    feature = "translation"
))]
#[tokio::test]
async fn every_stage_of_one_extraction_uses_the_injected_client() {
    let server = provider(0).await;
    let client = HostClient::new(Answer::BySource(&[
        ("vlm_ocr", "Invoice from Acme Corp"),
        ("page_classification", "{\"label\":\"invoice\"}"),
        (
            "ner",
            "{\"entities\":[{\"text\":\"Acme Corp\",\"category\":\"organization\",\"confidence\":0.9}]}",
        ),
        ("translation_content", "Rechnung von Acme Corp"),
        ("translation_page_content", "Rechnung von Acme Corp"),
    ]));
    let config = ExtractionConfig {
        use_cache: false,
        output_format: xberg::OutputFormat::Plain,
        ocr: Some(xberg::OcrConfig {
            backend: "vlm".to_owned(),
            vlm_config: Some(llm(&server)),
            ..Default::default()
        }),
        page_classification: Some(xberg::PageClassificationConfig {
            max_pages: None,
            prompt_template: None,
            labels: vec!["invoice".to_owned(), "memo".to_owned()],
            multi_label: false,
            llm: llm(&server),
        }),
        ner: Some(xberg::NerConfig {
            backend: xberg::NerBackendKind::Llm,
            llm: Some(llm(&server)),
            ..Default::default()
        }),
        translation: Some(xberg::TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_owned(),
            source_lang: None,
            preserve_markup: false,
            llm: llm(&server),
        }),
        ..Default::default()
    };

    let output = engine(&client)
        .extract(blank_png(), &config, &Default::default())
        .await
        .expect("extraction succeeds");

    let result = &output.results[0];
    assert_eq!(result.content, "Invoice from Acme Corp");
    assert_eq!(
        result.translation.as_ref().expect("translation").content,
        "Rechnung von Acme Corp"
    );
    let mut sources = client.sources();
    sources.sort_unstable();
    assert_eq!(
        sources,
        [
            "ner",
            "page_classification",
            "translation_content",
            "translation_page_content",
            "vlm_ocr"
        ]
    );
}
