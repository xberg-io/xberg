//! #4416: pin the image-classification processor's behaviour against a stub provider.
//!
//! The unit tests in the processor cover the pure helpers (the candidate gate, label
//! resolution, response parsing). They cannot show that the gate is consulted at the call
//! site, that a verdict is written back, that a provider error is survived, or that the
//! concurrency bound holds — removing any of those leaves them green. These tests drive
//! `process` end to end against a provider that counts requests and tracks how many are
//! in flight at once.
#![cfg(all(
    feature = "classification",
    feature = "liter-llm",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use xberg::core::config::{ExtractionConfig, ImageClassificationConfig, LlmConfig};
use xberg::plugins::PostProcessor;
use xberg::plugins::processor::builtin::image_classification::ImageClassificationProcessor;
use xberg::{ExtractedDocument, ExtractedImage, ImageKind};

/// How long the stub holds a request open, so overlapping calls are observable.
const HOLD: Duration = Duration::from_millis(60);

/// A minimal OpenAI-compatible provider that counts requests and records the high-water
/// mark of concurrent ones.
///
/// Hand-rolled rather than `wiremock` because the concurrency assertion needs the count to
/// rise and fall around the time the handler is actually held open; a mock that computes
/// its response up front and delays the write cannot show that.
struct StubProvider {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

impl StubProvider {
    /// `reply` is the assistant content returned for every request; `status` is the HTTP
    /// status, so a 500 exercises the provider-failure path.
    async fn start(reply: &'static str, status: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("stub provider binds");
        let addr = listener.local_addr().expect("stub provider has an address");
        let requests = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));

        let (requests_task, max_task, in_flight_task) = (
            Arc::clone(&requests),
            Arc::clone(&max_in_flight),
            Arc::clone(&in_flight),
        );
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (requests, max, in_flight) = (
                    Arc::clone(&requests_task),
                    Arc::clone(&max_task),
                    Arc::clone(&in_flight_task),
                );
                tokio::spawn(async move {
                    if read_request(&mut socket).await.is_none() {
                        return;
                    }
                    requests.fetch_add(1, Ordering::SeqCst);
                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);

                    tokio::time::sleep(HOLD).await;

                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    let _ = socket.write_all(response(reply, status).as_bytes()).await;
                    let _ = socket.flush().await;
                });
            }
        });

        Self {
            addr,
            requests,
            max_in_flight,
        }
    }

    fn uri(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
}

/// Read one HTTP request, consuming exactly the declared body so the client never sees a
/// reset mid-upload.
async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(head_end) = find_head_end(&buffer) else {
            continue;
        };
        let length = content_length(&buffer[..head_end]).unwrap_or(0);
        if buffer.len() >= head_end + length {
            return Some(());
        }
    }
}

fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|w| w == b"\r\n\r\n").map(|at| at + 4)
}

fn content_length(head: &[u8]) -> Option<usize> {
    String::from_utf8_lossy(head).lines().find_map(|line| {
        line.to_ascii_lowercase()
            .strip_prefix("content-length:")?
            .trim()
            .parse()
            .ok()
    })
}

fn response(reply: &str, status: u16) -> String {
    let body = serde_json::json!({
        "id": "chatcmpl-image-classification",
        "object": "chat.completion",
        "created": 0,
        "model": "image-classification-stub",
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

fn png_bytes() -> Vec<u8> {
    let image = image::RgbImage::from_fn(24, 24, |x, y| image::Rgb([(x * 9) as u8, (y * 9) as u8, 128]));
    let mut encoded = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut encoded, image::ImageFormat::Png)
        .expect("fixture encodes as PNG");
    encoded.into_inner()
}

fn image_with(kind: Option<ImageKind>, confidence: Option<f32>) -> ExtractedImage {
    ExtractedImage {
        data: bytes::Bytes::from(png_bytes()),
        format: std::borrow::Cow::Borrowed("png"),
        width: Some(24),
        height: Some(24),
        image_kind: kind,
        kind_confidence: confidence,
        ..Default::default()
    }
}

/// `ExtractedDocument` carries private fields, so an out-of-crate test builds it by
/// assignment rather than a struct literal with `..Default::default()`.
#[allow(
    clippy::field_reassign_with_default,
    reason = "private fields forbid a struct literal here"
)]
fn document(images: Vec<ExtractedImage>) -> ExtractedDocument {
    let mut document = ExtractedDocument::default();
    document.content = "doc".to_string();
    document.mime_type = std::borrow::Cow::Borrowed("application/pdf");
    document.images = Some(images);
    document
}

fn config(stub: &StubProvider, max_concurrency: Option<usize>) -> ExtractionConfig {
    ExtractionConfig {
        image_classification: Some(ImageClassificationConfig {
            llm: LlmConfig {
                model: "openai/image-classification-stub".to_string(),
                api_key: Some("test-key".to_string()),
                base_url: Some(stub.uri()),
                load_env: Some(false),
                timeout_secs: Some(10),
                max_retries: Some(0),
                max_concurrency,
                ..Default::default()
            },
            labels: ImageClassificationConfig::default_labels(),
            prompt: None,
            // The fixture is 24x24, well under the shipped floor; these tests are about the
            // call site, not the area gate, which the unit tests already pin.
            min_image_area: 0,
            classify_below_confidence: ImageClassificationConfig::default_classify_below_confidence(),
        }),
        ..Default::default()
    }
}

async fn run(document: &mut ExtractedDocument, config: &ExtractionConfig) {
    ImageClassificationProcessor
        .process(document, config)
        .await
        .expect("the processor reports provider failures as warnings, never as an error");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_confident_heuristic_verdict_costs_no_provider_request() {
    let stub = StubProvider::start("logo", 200).await;
    let mut doc = document(vec![image_with(Some(ImageKind::Photograph), Some(0.95))]);

    run(&mut doc, &config(&stub, Some(4))).await;

    assert_eq!(stub.requests(), 0, "a confident image must not reach the provider");
    let images = doc.images.as_ref().expect("the processor restores the image vec");
    assert_eq!(images[0].image_kind, Some(ImageKind::Photograph));
    assert_eq!(
        images[0].kind_confidence,
        Some(0.95),
        "the heuristic verdict is left alone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unsure_image_is_sent_once_and_its_verdict_is_written_back() {
    let stub = StubProvider::start("logo", 200).await;
    let mut doc = document(vec![image_with(Some(ImageKind::Unknown), Some(0.5))]);

    run(&mut doc, &config(&stub, Some(4))).await;

    assert_eq!(stub.requests(), 1, "an unsure image is classified exactly once");
    let images = doc.images.as_ref().expect("the processor restores the image vec");
    assert_eq!(
        images[0].image_kind,
        Some(ImageKind::Logo),
        "the model's label replaces the heuristic's Unknown"
    );
    let confidence = images[0].kind_confidence.expect("a model verdict records a confidence");
    assert!(
        confidence >= ImageClassificationConfig::default_classify_below_confidence(),
        "a model verdict must not read as one of the cascade's low-confidence guesses: {confidence}"
    );
    let usage = doc
        .llm_usage
        .as_ref()
        .expect("the call's token usage is merged into the document");
    assert_eq!(usage.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_provider_failure_keeps_the_heuristic_kind_and_warns() {
    let stub = StubProvider::start("logo", 500).await;
    let mut doc = document(vec![image_with(Some(ImageKind::Diagram), Some(0.4))]);

    run(&mut doc, &config(&stub, Some(4))).await;

    assert!(stub.requests() >= 1, "the unsure image was sent");
    let images = doc.images.as_ref().expect("the processor restores the image vec");
    assert_eq!(
        images[0].image_kind,
        Some(ImageKind::Diagram),
        "a failed call must leave the heuristic verdict in place"
    );
    assert!(
        doc.processing_warnings
            .iter()
            .any(|warning| warning.source == "image-classification"),
        "a failed call is reported as a processing warning"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_pending_image_is_classified_without_exceeding_the_concurrency_bound() {
    const IMAGES: usize = 8;
    const LIMIT: usize = 2;

    let stub = StubProvider::start("logo", 200).await;
    let mut doc = document(
        (0..IMAGES)
            .map(|_| image_with(Some(ImageKind::Unknown), None))
            .collect(),
    );

    run(&mut doc, &config(&stub, Some(LIMIT))).await;

    assert_eq!(
        stub.requests(),
        IMAGES,
        "every queued image is eventually sent, so the refill after each completion runs"
    );
    assert!(
        stub.max_in_flight() <= LIMIT,
        "llm.max_concurrency bounds in-flight classification calls; saw {}",
        stub.max_in_flight()
    );
    let images = doc.images.as_ref().expect("the processor restores the image vec");
    assert!(
        images.iter().all(|image| image.image_kind == Some(ImageKind::Logo)),
        "every image carries the model's verdict"
    );
}
