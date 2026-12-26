//! A post-processing stage whose provider call fails keeps the document and records a warning.
//! That degraded document must not be stored in the extraction cache, or a short provider outage
//! would be served until the entry expires.
//!
//! Each test drives `extract` against a stub provider that fails its first request and answers
//! every later one. The first extraction must come back with a warning, the second must call the
//! provider again, and the third (now complete) must be served from the cache without a call:
//! the third step shows the second run was not merely uncacheable for another reason.
#![cfg(all(feature = "liter-llm", feature = "tokio-runtime", not(target_arch = "wasm32")))]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use xberg::core::config::{ExtractInput, ExtractionConfig, LlmConfig};

static CACHE_DIR: Once = Once::new();

/// `std::env::set_var` is `unsafe` in edition 2024; it runs once, before any extraction starts.
/// All tests share the directory and a static is never dropped, so it stays in cargo's own scratch
/// directory for integration tests, which `cargo clean` removes.
#[allow(unsafe_code)]
fn use_temp_cache() {
    CACHE_DIR.call_once(|| {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))
            .expect("cache dir")
            .keep();
        unsafe { std::env::set_var("XBERG_CACHE_DIR", dir) };
    });
}

/// An OpenAI-compatible provider that fails its first request and answers the rest with `reply`,
/// or rejects every request with one status and error body.
struct StubProvider {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
    model: &'static str,
}

/// An error reply the provider repeats for every request.
#[derive(Clone, Copy)]
struct Rejection {
    status: u16,
    body: &'static str,
    model: &'static str,
}

impl Rejection {
    #[cfg(feature = "summarization-llm")]
    const fn new(status: u16) -> Self {
        Self {
            status,
            body: r#"{"error":{"message":"rejected","type":"invalid_request_error"}}"#,
            model: "openai/cache-stub",
        }
    }
}

impl StubProvider {
    async fn start(reply: &'static str) -> Self {
        Self::serve(reply, None).await
    }

    #[cfg(feature = "summarization-llm")]
    async fn rejecting(reply: &'static str, rejection: Rejection) -> Self {
        Self::serve(reply, Some(rejection)).await
    }

    async fn serve(reply: &'static str, rejection: Option<Rejection>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("stub provider binds");
        let addr = listener.local_addr().expect("stub provider has an address");
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let counter = Arc::clone(&counter);
                tokio::spawn(async move {
                    if read_request(&mut socket).await.is_none() {
                        return;
                    }
                    let nth = counter.fetch_add(1, Ordering::SeqCst) + 1;
                    let reply = match rejection {
                        Some(rejection) => error_response(rejection.status, rejection.body),
                        None => response(reply, if nth == 1 { 500 } else { 200 }),
                    };
                    let _ = socket.write_all(reply.as_bytes()).await;
                    let _ = socket.flush().await;
                });
            }
        });
        Self {
            addr,
            requests,
            model: rejection.map_or("openai/cache-stub", |rejection| rejection.model),
        }
    }

    fn llm(&self) -> LlmConfig {
        LlmConfig {
            model: self.model.to_string(),
            api_key: Some("test-key".to_string()),
            base_url: Some(format!("http://{}", self.addr)),
            load_env: Some(false),
            timeout_secs: Some(10),
            max_retries: Some(0),
            ..Default::default()
        }
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(head_end) = buffer.windows(4).position(|w| w == b"\r\n\r\n").map(|at| at + 4) else {
            continue;
        };
        let length = String::from_utf8_lossy(&buffer[..head_end])
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length:")?
                    .trim()
                    .parse::<usize>()
                    .ok()
            })
            .unwrap_or(0);
        if buffer.len() >= head_end + length {
            return Some(());
        }
    }
}

fn response(reply: &str, status: u16) -> String {
    let body = serde_json::json!({
        "id": "chatcmpl-cache-stub",
        "object": "chat.completion",
        "created": 0,
        "model": "cache-stub",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": reply},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14}
    })
    .to_string();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
        reason = if status == 200 { "OK" } else { "Internal Server Error" },
        len = body.len(),
    )
}

fn error_response(status: u16, body: &str) -> String {
    let reason = match status {
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{body}",
        len = body.len(),
    )
}

async fn extract_once(path: &std::path::Path, config: &ExtractionConfig) -> xberg::ExtractedDocument {
    let mut results = xberg::extract(ExtractInput::from_uri(path.to_string_lossy()), config)
        .await
        .expect("a provider failure is a warning, not an extraction error")
        .results;
    assert_eq!(results.len(), 1, "one document in, one document out");
    results.remove(0)
}

fn warnings(document: &xberg::ExtractedDocument) -> Vec<String> {
    document
        .processing_warnings
        .iter()
        .map(|warning| format!("{}: {}", warning.source, warning.message))
        .collect()
}

/// Run the three-step check for one stage.
async fn assert_failure_is_not_cached(stub: &StubProvider, text: &str, config: ExtractionConfig, stage: &str) {
    assert_file_failure_is_not_cached(stub, "document.txt", text.as_bytes(), config, stage).await;
}

async fn assert_file_failure_is_not_cached(
    stub: &StubProvider,
    file_name: &str,
    bytes: &[u8],
    config: ExtractionConfig,
    stage: &str,
) {
    use_temp_cache();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join(file_name);
    std::fs::write(&path, bytes).expect("write document");
    let config = ExtractionConfig {
        use_cache: true,
        ..config
    };

    let first = extract_once(&path, &config).await;
    assert_eq!(
        stub.requests(),
        1,
        "{stage}: the first extraction calls the provider once"
    );
    let second = extract_once(&path, &config).await;
    assert!(
        stub.requests() > 1,
        "{stage}: the second extraction was served from the cache without retrying the failed call: {:?}",
        first.processing_warnings
    );
    // A build without an EXIF reader warns on every run, so compare the runs with each other.
    let (failed, retried) = (warnings(&first), warnings(&second));
    assert!(
        failed.iter().any(|warning| !retried.contains(warning)),
        "{stage}: the failed call is a warning on the first run only: {failed:?} / {retried:?}"
    );
    assert!(
        retried.iter().all(|warning| failed.contains(warning)),
        "{stage}: the successful retry adds no warning: {failed:?} / {retried:?}"
    );

    let calls = stub.requests();
    let third = extract_once(&path, &config).await;
    assert_eq!(
        stub.requests(),
        calls,
        "{stage}: a complete result is still cached, so the third extraction makes no call"
    );
    assert_eq!(
        warnings(&third),
        retried,
        "{stage}: the cached result is the complete one"
    );
}

#[cfg(feature = "summarization-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_abstractive_summary_is_not_cached() {
    use xberg::core::config::SummarizationConfig;

    let stub = StubProvider::start("A short summary.").await;
    let config = ExtractionConfig {
        summarization: Some(SummarizationConfig {
            strategy: xberg::types::SummaryStrategy::Abstractive,
            max_tokens: None,
            llm: Some(stub.llm()),
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(
        &stub,
        "Summarise this document about quarterly revenue.",
        config,
        "summarization",
    )
    .await;
}

/// A summarization config for a batch that reads one item at a time, so the item whose request
/// fails has finished before the next one is stored.
#[cfg(feature = "summarization-llm")]
fn batch_config(stub: &StubProvider) -> ExtractionConfig {
    ExtractionConfig {
        summarization: Some(xberg::core::config::SummarizationConfig {
            strategy: xberg::types::SummaryStrategy::Abstractive,
            max_tokens: None,
            llm: Some(stub.llm()),
        }),
        use_cache: true,
        max_concurrent_extractions: Some(1),
        ..Default::default()
    }
}

#[cfg(feature = "summarization-llm")]
const BATCH_TEXTS: [&str; 2] = [
    "The first batch item reports on quarterly revenue.",
    "The second batch item reports on yearly expenses.",
];

#[cfg(feature = "summarization-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_batch_item_does_not_keep_the_other_item_out_of_the_cache() {
    use_temp_cache();
    let stub = StubProvider::start("A batch summary.").await;
    let config = batch_config(&stub);
    let dir = tempfile::tempdir().expect("temp dir");
    let paths: Vec<_> = BATCH_TEXTS
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let path = dir.path().join(format!("item-{index}.txt"));
            std::fs::write(&path, text).expect("write document");
            path
        })
        .collect();
    let run = || {
        let inputs = paths
            .iter()
            .map(|path| ExtractInput::from_uri(path.to_string_lossy()))
            .collect();
        xberg::extract_batch(inputs, &config)
    };

    let first = run().await.expect("a provider failure is a warning").results;
    assert_eq!((first.len(), stub.requests()), (2, 2), "one request per item");
    assert_eq!(
        first.iter().map(|item| warnings(item).is_empty()).collect::<Vec<_>>(),
        [false, true],
        "only the first item fails"
    );

    run().await.expect("the retry succeeds");
    assert_eq!(
        stub.requests(),
        3,
        "the failed item is read again, the other comes from the cache"
    );
    run().await.expect("the cached batch succeeds");
    assert_eq!(stub.requests(), 3, "both items are cached once complete");
}

/// The engine's cache stores each byte input of a batch on its own, so a failed item is left out
/// without the other.
#[cfg(feature = "summarization-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_item_of_a_bytes_batch_is_not_stored_in_the_engine_cache() {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use xberg::engine::{
        Engine,
        seams::{CacheBackend, CacheKey},
    };

    #[derive(Default)]
    struct MemoryCache(Mutex<HashMap<String, Vec<u8>>>);

    #[async_trait::async_trait]
    impl CacheBackend for MemoryCache {
        async fn get(&self, key: &CacheKey<'_>) -> xberg::Result<Option<bytes::Bytes>> {
            Ok(self.0.lock().unwrap().get(key.digest).cloned().map(bytes::Bytes::from))
        }

        async fn put(&self, key: &CacheKey<'_>, value: Vec<u8>, _ttl: Option<std::time::Duration>) {
            self.0.lock().unwrap().insert(key.digest.to_string(), value);
        }
    }

    use_temp_cache();
    let stub = StubProvider::start("A batch summary.").await;
    let config = batch_config(&stub);
    let cache = Arc::new(MemoryCache::default());
    let engine = Engine::builder().with_cache_backend(cache.clone()).build();
    let options = Default::default();
    let run = || {
        let inputs = BATCH_TEXTS
            .iter()
            .map(|text| ExtractInput::from_bytes(text.as_bytes().to_vec(), "text/plain", None))
            .collect();
        engine.extract_batch(inputs, &config, &options)
    };
    let entries = || cache.0.lock().unwrap().len();

    run().await.expect("a provider failure is a warning");
    assert_eq!((stub.requests(), entries()), (2, 1), "only the complete item is stored");
    run().await.expect("the retry succeeds");
    assert_eq!(
        (stub.requests(), entries()),
        (3, 2),
        "only the failed item is read again, then stored"
    );
    run().await.expect("the cached batch succeeds");
    assert_eq!(stub.requests(), 3, "both items are served without a request");
}

#[cfg(feature = "translation")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_translation_is_not_cached() {
    use xberg::core::config::TranslationConfig;

    let stub = StubProvider::start("[\"Hallo Welt\"]").await;
    let config = ExtractionConfig {
        translation: Some(TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_string(),
            source_lang: None,
            preserve_markup: false,
            llm: stub.llm(),
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(
        &stub,
        "Hello world, this is the translation fixture.",
        config,
        "translation",
    )
    .await;
}

#[cfg(feature = "classification")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_page_classification_is_not_cached() {
    use xberg::core::config::PageClassificationConfig;

    let stub = StubProvider::start("{\"label\":\"invoice\",\"confidence\":0.9}").await;
    let config = ExtractionConfig {
        page_classification: Some(PageClassificationConfig {
            max_pages: None,
            prompt_template: None,
            labels: vec!["invoice".to_string(), "memo".to_string()],
            multi_label: false,
            llm: stub.llm(),
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(
        &stub,
        "Invoice number 4711 for the page classification fixture.",
        config,
        "page classification",
    )
    .await;
}

#[cfg(all(feature = "classification", feature = "chunking"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_chunk_classification_is_not_cached() {
    use xberg::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition, ChunkingConfig};

    let stub =
        StubProvider::start("{\"results\":[{\"index\":0,\"labels\":[{\"label\":\"invoice\",\"confidence\":0.9}]}]}")
            .await;
    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig::default()),
        chunk_classification: Some(ChunkClassificationConfig {
            prompt_template: None,
            definitions: vec![ChunkClassificationDefinition {
                label: "invoice".to_string(),
                description: "An invoice".to_string(),
            }],
            llm: stub.llm(),
            batch_size: ChunkClassificationConfig::default_batch_size(),
            max_concurrency: ChunkClassificationConfig::default_max_concurrency(),
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(
        &stub,
        "Invoice number 4712 for the chunk classification fixture.",
        config,
        "chunk classification",
    )
    .await;
}

/// One failed batch of several leaves the stage successful with a warning, which takes a different
/// path from a stage that fails outright.
#[cfg(all(feature = "classification", feature = "chunking"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partly_failed_chunk_classification_is_not_cached() {
    use xberg::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition, ChunkingConfig};

    // Every reply labels both chunks, so each one is classified whichever request it came with.
    let stub = StubProvider::start(
        "{\"results\":[{\"index\":0,\"labels\":[{\"label\":\"invoice\",\"confidence\":0.9}]},\
         {\"index\":1,\"labels\":[{\"label\":\"invoice\",\"confidence\":0.9}]}]}",
    )
    .await;
    let config = ExtractionConfig {
        chunking: Some(ChunkingConfig {
            max_size: 60,
            overlap: 0,
            ..Default::default()
        }),
        chunk_classification: Some(ChunkClassificationConfig {
            prompt_template: None,
            definitions: vec![ChunkClassificationDefinition {
                label: "invoice".to_string(),
                description: "An invoice".to_string(),
            }],
            llm: stub.llm(),
            batch_size: 1,
            max_concurrency: 1,
        }),
        use_cache: true,
        ..Default::default()
    };
    use_temp_cache();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("document.txt");
    std::fs::write(
        &path,
        "Invoice number 4713 is due at the end of the month.\n\nInvoice number 4714 was paid in the first week.\n",
    )
    .expect("write document");

    let first = extract_once(&path, &config).await;
    let calls = stub.requests();
    assert!(calls > 1, "the fixture must span several batches, got {calls} call(s)");
    assert!(
        warnings(&first).iter().any(|warning| warning.contains("failed")),
        "the failed batch is recorded: {:?}",
        warnings(&first)
    );

    let second = extract_once(&path, &config).await;
    assert_eq!(
        stub.requests(),
        calls * 2,
        "the partial result must not be served from the cache"
    );
    assert!(warnings(&second).is_empty(), "{:?}", warnings(&second));
    let chunks = second.chunks.as_deref().unwrap_or_default();
    assert_eq!(chunks.len(), 2);
    assert!(
        chunks.iter().all(|chunk| !chunk.metadata.classifications.is_empty()),
        "every chunk of the retried document is classified: {chunks:?}"
    );

    extract_once(&path, &config).await;
    assert_eq!(stub.requests(), calls * 2, "the complete result is cached");
}

#[cfg(feature = "ner-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_llm_ner_is_not_cached() {
    use xberg::core::config::{NerBackendKind, NerConfig};

    let stub = StubProvider::start("{\"entities\":[{\"text\":\"Alice\",\"category\":\"person\"}]}").await;
    let config = ExtractionConfig {
        ner: Some(NerConfig {
            backend: NerBackendKind::Llm,
            llm: Some(stub.llm()),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(&stub, "Alice works at Acme in the NER fixture.", config, "ner").await;
}

#[cfg(feature = "structured")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_structured_extraction_is_not_cached() {
    use xberg::core::config::StructuredExtractionConfig;

    let stub = StubProvider::start("{\"title\":\"Fixture\"}").await;
    let config = ExtractionConfig {
        structured_extraction: Some(StructuredExtractionConfig {
            schema: serde_json::json!({
                "type": "object",
                "properties": {"title": {"type": "string"}},
                "required": ["title"],
                "additionalProperties": false
            }),
            schema_name: "doc".to_string(),
            schema_description: None,
            strict: false,
            prompt: None,
            llm: stub.llm(),
        }),
        ..Default::default()
    };
    assert_failure_is_not_cached(
        &stub,
        "Title: Fixture for the structured extraction cache test.",
        config,
        "structured extraction",
    )
    .await;
}

#[cfg(any(feature = "captioning", feature = "classification", feature = "ocr"))]
fn gradient_png() -> Vec<u8> {
    let image = image::RgbImage::from_fn(48, 48, |x, y| image::Rgb([(x * 5) as u8, (y * 5) as u8, 90]));
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .expect("fixture encodes as PNG");
    png.into_inner()
}

#[cfg(feature = "captioning")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_image_caption_is_not_cached() {
    use xberg::core::config::{CaptioningConfig, ImageExtractionConfig};

    let stub = StubProvider::start("A gradient.").await;
    let config = ExtractionConfig {
        images: Some(ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        captioning: Some(CaptioningConfig {
            max_images: None,
            llm: stub.llm(),
            prompt: None,
            min_image_area: 0,
            alt_text: Default::default(),
        }),
        // The image only has to reach the captioning stage; no OCR engine is needed for that.
        ..serde_json::from_value(serde_json::json!({"disable_ocr": true})).expect("valid config")
    };
    assert_file_failure_is_not_cached(&stub, "fixture.png", &gradient_png(), config, "captioning").await;
}

#[cfg(feature = "classification")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_image_classification_is_not_cached() {
    use xberg::core::config::ImageExtractionConfig;

    let stub = StubProvider::start("logo").await;
    let config = ExtractionConfig {
        images: Some(ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        // The thresholds send the image to the model whatever the heuristic makes of it.
        ..serde_json::from_value(serde_json::json!({
            "disable_ocr": true,
            "image_classification": {"llm": stub.llm(), "min_image_area": 0, "classify_below_confidence": 1.0}
        }))
        .expect("valid config")
    };
    assert_file_failure_is_not_cached(&stub, "fixture.png", &gradient_png(), config, "image classification").await;
}

/// Extract the same document three times against a provider that rejects every request, and
/// return the request count after each run.
#[cfg(feature = "summarization-llm")]
async fn requests_over_three_runs(rejection: Rejection) -> [usize; 3] {
    use xberg::core::config::SummarizationConfig;

    use_temp_cache();
    let stub = StubProvider::rejecting("unused", rejection).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("document.txt");
    std::fs::write(&path, "Summarise this document about quarterly revenue.").expect("write document");
    let config = ExtractionConfig {
        use_cache: true,
        summarization: Some(SummarizationConfig {
            strategy: xberg::types::SummaryStrategy::Abstractive,
            max_tokens: None,
            llm: Some(stub.llm()),
        }),
        ..Default::default()
    };
    let mut counts = [0; 3];
    for count in &mut counts {
        let document = extract_once(&path, &config).await;
        assert!(
            warnings(&document)
                .iter()
                .any(|warning| warning.contains("summarization")),
            "status {}: the rejection is a warning: {:?}",
            rejection.status,
            document.processing_warnings
        );
        *count = stub.requests();
    }
    counts
}

#[cfg(feature = "summarization-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permanent_provider_rejection_is_cached() {
    for status in [400, 404, 405, 413, 422] {
        let counts = requests_over_three_runs(Rejection::new(status)).await;
        assert_eq!(
            counts,
            [1, 1, 1],
            "status {status}: later runs are served from the cache"
        );
    }
}

#[cfg(feature = "summarization-llm")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transient_or_credential_rejection_is_not_cached() {
    let google_invalid_key = Rejection {
        status: 400,
        body: r#"{"error":{"message":"API key not valid","details":[{"reason":"API_KEY_INVALID"}]}}"#,
        model: "gemini/cache-stub",
    };
    for rejection in [
        Rejection::new(401),
        Rejection::new(429),
        Rejection::new(500),
        google_invalid_key,
    ] {
        let counts = requests_over_three_runs(rejection).await;
        assert_eq!(
            counts,
            [1, 2, 3],
            "status {} ({}): every run calls the provider again",
            rejection.status,
            rejection.model
        );
    }
}

/// A provider that stops every answer with `reply` at the token limit.
async fn cut_off_provider(reply: &str) -> (wiremock::MockServer, LlmConfig) {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::any())
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": "chatcmpl-cut", "object": "chat.completion", "created": 0, "model": "cache-stub",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": reply},
                "finish_reason": "length"
            }],
            "usage": {"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14}
        })))
        .mount(&server)
        .await;
    let llm = LlmConfig {
        model: "openai/cache-stub".to_string(),
        api_key: Some("test-key".to_string()),
        base_url: Some(server.uri()),
        load_env: Some(false),
        max_retries: Some(0),
        ..Default::default()
    };
    (server, llm)
}

#[cfg(feature = "structured")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_truncated_structured_answer_is_a_warning_without_output() {
    use xberg::core::config::StructuredExtractionConfig;

    let (_server, llm) = cut_off_provider("{\"title\":\"Fix\"}").await;
    let config = ExtractionConfig {
        use_cache: false,
        structured_extraction: Some(StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            llm,
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(b"Title: Fixture".to_vec(), "text/plain", None);

    let output = xberg::extract(input, &config).await.expect("a warning, not an error");
    let document = &output.results[0];

    assert_eq!(document.structured_output, None);
    assert!(
        warnings(document)
            .iter()
            .any(|warning| warning.contains("cut off at the token limit")),
        "{:?}",
        document.processing_warnings
    );
    let usage = document.llm_usage.as_deref().expect("the cut reply was billed");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].total_tokens, Some(14));
}

/// Extract `input` with VLM OCR against a provider that cuts its answer off.
#[cfg(feature = "ocr")]
async fn assert_truncated_vlm_ocr_warns_once(input: ExtractInput) {
    use xberg::core::config::{OcrConfig, OcrMode};

    let (_server, llm) = cut_off_provider("Scanned total: 1").await;
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "vlm".to_string(),
            vlm_config: Some(llm),
            ..Default::default()
        }),
        ..Default::default()
    };

    let output = xberg::extract(input, &config).await.expect("extraction succeeds");
    let document = &output.results[0];

    assert!(document.content.contains("Scanned total: 1"), "{}", document.content);
    let cut_off: Vec<_> = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "vlm_ocr")
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(cut_off, ["VLM OCR text was cut off at the token limit"]);
}

#[cfg(feature = "ocr")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_truncated_vlm_read_of_an_image_is_kept_with_a_warning() {
    let input = ExtractInput::from_bytes(gradient_png(), "image/png", None);
    assert_truncated_vlm_ocr_warns_once(input).await;
}

#[cfg(all(feature = "ocr", feature = "pdf"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_truncated_vlm_read_of_a_pdf_page_is_kept_with_a_warning() {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 72 720 Td (Invoice number INV-001) Tj ET".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("serialize PDF");

    assert_truncated_vlm_ocr_warns_once(ExtractInput::from_bytes(bytes, "application/pdf", None)).await;
}
