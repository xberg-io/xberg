//! Provider-boundary regressions for the operator VLM page allowance across the frames of a multi-frame TIFF.
//!
//! The test builds each TIFF in memory. Frame k is `100 + 50 * k` pixels wide and 100 high, so the aspect
//! ratio of a raster names its frame. The recording provider is a local HTTP double (wiremock, no network)
//! that notes the frame of each image it receives. The local OCR backend is a registered custom backend that
//! returns `Local frame <k>.` for frame k.
//!
//! The test checks every row and fails at the end with one `ROW|<cell>|<row>|expected|observed|RED` line per
//! row whose observed value differs. Expected values come from the rule, never from the code: the first min(allowance, N)
//! frames in file order go to the provider, every other frame keeps its local text.
#![cfg(all(feature = "pdf", feature = "ocr", feature = "liter-llm", not(target_arch = "wasm32")))]

mod helpers;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};
use xberg::core::config::{ExtractionConfig, LlmConfig, OcrConfig, PageConfig, VlmFallbackPolicy};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::ExtractedDocument;

const LOCAL_BACKEND: &str = "operator-tiff-vlm-local-fixture";

static LOCAL_CALLS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn frame_of(width: u32, height: u32) -> usize {
    let ratio = f64::from(width) / f64::from(height);
    // width = 100 + 50 * k at height 100, so ratio = 1 + k / 2
    let k = ((ratio - 1.0) * 2.0).round();
    if k >= 1.0 && ((ratio - 1.0) * 2.0 - k).abs() < 0.12 {
        k as usize
    } else {
        0
    }
}

struct LocalOcr;

impl Plugin for LocalOcr {
    fn name(&self) -> &str {
        LOCAL_BACKEND
    }
    fn version(&self) -> String {
        "1".into()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for LocalOcr {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, image_bytes: &[u8], _: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let raster = image::load_from_memory(image_bytes).expect("local backend image decodes");
        let frame = frame_of(raster.width(), raster.height());
        LOCAL_CALLS.lock().unwrap().push(frame);
        let mut document = ExtractedDocument::default();
        document.content = format!("Local frame {frame}.");
        Ok(document)
    }
}

struct LocalGuard;
impl LocalGuard {
    fn register() -> Self {
        register_ocr_backend(Arc::new(LocalOcr)).expect("register local OCR double");
        Self
    }
}
impl Drop for LocalGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(LOCAL_BACKEND);
    }
}

struct Provider {
    frames: Arc<Mutex<Vec<usize>>>,
}

impl Respond for Provider {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: serde_json::Value = request.body_json().expect("provider JSON");
        let parts = body["messages"][0]["content"].as_array().expect("multimodal content");
        let url = parts
            .iter()
            .find(|part| part["type"] == "image_url")
            .expect("provider has a raster")["image_url"]["url"]
            .as_str()
            .expect("image data URL");
        let (_, encoded) = url.split_once(";base64,").expect("inline image");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("image bytes");
        let raster = image::load_from_memory(&bytes).expect("provider image decodes");
        let frame = frame_of(raster.width(), raster.height());
        self.frames.lock().unwrap().push(frame);
        ResponseTemplate::new(200).set_body_json(json!({
            "id": "chatcmpl-tiff-allowance", "object": "chat.completion", "created": 0, "model": "tiff-allowance",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": format!(
                "Provider frame {frame}. The committee reviewed the complete report and checked every item \
                 before the next meeting."
            )}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 25, "total_tokens": 35}
        }))
    }
}

async fn start_provider() -> (MockServer, Arc<Mutex<Vec<usize>>>) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(Provider { frames: frames.clone() })
        .mount(&server)
        .await;
    (server, frames)
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    /// `vlm_fallback: OnLowQuality` with the local backend first.
    Fallback,
    /// An explicit pipeline: the local backend, then the provider stage.
    Pipeline,
    /// The caller selects the provider as the backend.
    DirectVlm,
    /// `vlm_fallback: Always`.
    AlwaysVlm,
}

impl Route {
    fn name(self) -> &'static str {
        match self {
            Route::Fallback => "fallback",
            Route::Pipeline => "pipeline",
            Route::DirectVlm => "direct-vlm",
            Route::AlwaysVlm => "always-vlm",
        }
    }
}

fn llm(server: &MockServer) -> LlmConfig {
    LlmConfig {
        model: "openai/tiff-allowance".into(),
        api_key: Some("test-key".into()),
        base_url: Some(server.uri()),
        load_env: Some(false),
        timeout_secs: Some(10),
        max_retries: Some(0),
        ..Default::default()
    }
}

fn config(server: &MockServer, route: Route, allowance: usize) -> ExtractionConfig {
    let mut ocr = OcrConfig {
        backend: LOCAL_BACKEND.into(),
        vlm_escalation_max_pages: Some(allowance),
        vlm_config: Some(llm(server)),
        ..Default::default()
    };
    match route {
        Route::Fallback => ocr.vlm_fallback = VlmFallbackPolicy::OnLowQuality { quality_threshold: 1.0 },
        Route::Pipeline => {
            let vlm = serde_json::to_value(llm(server)).unwrap();
            ocr.pipeline = Some(
                serde_json::from_value(json!({
                    "stages": [
                        {"backend": LOCAL_BACKEND, "priority": 100},
                        {"backend": "vlm", "priority": 50, "vlm_config": vlm},
                    ],
                    "quality_thresholds": {"pipeline_min_quality": 1.0},
                }))
                .expect("pipeline config"),
            );
        }
        Route::DirectVlm => ocr.backend = "vlm".into(),
        Route::AlwaysVlm => ocr.vlm_fallback = VlmFallbackPolicy::Always,
    }
    ExtractionConfig {
        ocr: Some(ocr),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        ..Default::default()
    }
}

struct Outcome {
    result: ExtractedDocument,
    sent: Vec<usize>,
    local: Vec<usize>,
}

const TIFF_HEIGHT: usize = 100;

fn frame_width(frame: usize) -> usize {
    100 + 50 * frame
}

/// A baseline little-endian TIFF of `frames` frames: 8-bit grayscale, uncompressed, one strip and one IFD per
/// frame, dark bars on white so that no frame is blank.
fn build_tiff(frames: usize) -> Vec<u8> {
    let mut out = b"II".to_vec();
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let mut next_slot = 4;
    for frame in 1..=frames {
        let width = frame_width(frame);
        let mut pixels = Vec::with_capacity(width * TIFF_HEIGHT);
        for y in 0..TIFF_HEIGHT {
            for x in 0..width {
                let bar = (y / 8) % 2 == 0 && (6..width - 6).contains(&x) && (x / (3 + frame)) % 3 != 0;
                pixels.push(if bar { 20u8 } else { 255 });
            }
        }
        let strip_offset = out.len();
        out.extend_from_slice(&pixels);
        if out.len() % 2 == 1 {
            out.push(0);
        }
        let ifd_offset = u32::try_from(out.len()).expect("TIFF offset fits in 32 bits");
        out[next_slot..next_slot + 4].copy_from_slice(&ifd_offset.to_le_bytes());
        let entries: [(u16, u16, u32); 10] = [
            (256, 4, u32::try_from(width).unwrap()),
            (257, 4, u32::try_from(TIFF_HEIGHT).unwrap()),
            (258, 3, 8),
            (259, 3, 1),
            (262, 3, 1),
            (273, 4, u32::try_from(strip_offset).unwrap()),
            (277, 3, 1),
            (278, 4, u32::try_from(TIFF_HEIGHT).unwrap()),
            (279, 4, u32::try_from(pixels.len()).unwrap()),
            (296, 3, 2),
        ];
        out.extend_from_slice(&u16::try_from(entries.len()).unwrap().to_le_bytes());
        for (tag, kind, value) in entries {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
        }
        next_slot = out.len();
        out.extend_from_slice(&0u32.to_le_bytes());
    }
    out
}

/// The (width, height) of each frame, read back by walking the IFD chain of `blob`.
fn walk_frame_sizes(blob: &[u8]) -> Vec<(u32, u32)> {
    let u16_at = |at: usize| u16::from_le_bytes(blob[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(blob[at..at + 4].try_into().unwrap());
    let mut sizes = Vec::new();
    let mut ifd = u32_at(4) as usize;
    while ifd != 0 {
        let count = usize::from(u16_at(ifd));
        let (mut width, mut height) = (0, 0);
        for entry in 0..count {
            let at = ifd + 2 + 12 * entry;
            match u16_at(at) {
                256 => width = u32_at(at + 8),
                257 => height = u32_at(at + 8),
                _ => {}
            }
        }
        sizes.push((width, height));
        ifd = u32_at(ifd + 2 + 12 * count) as usize;
    }
    sizes
}

async fn run(frames_in_file: usize, route: Route, allowance: usize) -> Outcome {
    let bytes = build_tiff(frames_in_file);
    let want: Vec<(u32, u32)> = (1..=frames_in_file)
        .map(|frame| (u32::try_from(frame_width(frame)).unwrap(), 100))
        .collect();
    assert_eq!(
        walk_frame_sizes(&bytes),
        want,
        "the fixture holds {frames_in_file} frames of the intended sizes"
    );
    let (server, frames) = start_provider().await;
    LOCAL_CALLS.lock().unwrap().clear();
    let result = tokio::time::timeout(
        Duration::from_secs(120),
        helpers::extract_bytes_document(&bytes, "image/tiff", &config(&server, route, allowance)),
    )
    .await
    .expect("TIFF extraction deadline")
    .expect("extract TIFF");
    let sent = frames.lock().unwrap().clone();
    let local = LOCAL_CALLS.lock().unwrap().clone();
    Outcome { result, sent, local }
}

struct Rows {
    red: Vec<String>,
    total: usize,
}

impl Rows {
    fn row(&mut self, cell: &str, name: &str, expected: String, observed: String) {
        self.total += 1;
        if expected != observed {
            self.red
                .push(format!("ROW|{cell}|{name}|expected={expected}|observed={observed}|RED"));
        }
    }
}

fn skipped_pages(result: &ExtractedDocument) -> BTreeSet<usize> {
    result
        .processing_warnings
        .iter()
        .filter_map(|warning| warning.message.strip_prefix("VLM escalation skipped for page "))
        .filter_map(|rest| rest.split(':').next()?.parse::<usize>().ok())
        .collect()
}

fn page_texts(result: &ExtractedDocument) -> Vec<String> {
    result
        .pages
        .as_ref()
        .map(|pages| pages.iter().map(|page| page.content.clone()).collect())
        .unwrap_or_default()
}

/// Rows of the operator route for a file of `n` frames and an allowance.
async fn operator_cell(rows: &mut Rows, n: usize, route: Route, allowance: usize) {
    let cell = format!("{}|frames-{n}|allowance={allowance}", route.name());
    let out = run(n, route, allowance).await;
    let admitted: BTreeSet<usize> = (1..=n.min(allowance)).collect();
    let past: BTreeSet<usize> = (1..=n).filter(|k| !admitted.contains(k)).collect();
    let distinct: BTreeSet<usize> = out.sent.iter().copied().collect();
    rows.row(
        &cell,
        "provider-frames-distinct",
        format!("{admitted:?}"),
        format!("{distinct:?}"),
    );
    rows.row(
        &cell,
        "provider-requests-one-per-frame",
        admitted.len().to_string(),
        out.sent.len().to_string(),
    );
    let local: BTreeSet<usize> = out.local.iter().copied().collect();
    rows.row(
        &cell,
        "local-backend-read-every-frame",
        format!("{:?}", (1..=n).collect::<BTreeSet<_>>()),
        format!("{local:?}"),
    );
    let pages = page_texts(&out.result);
    rows.row(&cell, "page-count", n.to_string(), pages.len().to_string());
    let sent_ok = admitted.iter().all(|k| {
        pages
            .get(k - 1)
            .is_some_and(|p| p.contains(&format!("Provider frame {k}.")))
    });
    rows.row(
        &cell,
        "provider-text-on-admitted-frames",
        "true".into(),
        sent_ok.to_string(),
    );
    let kept = past.iter().all(|k| {
        pages
            .get(k - 1)
            .is_some_and(|p| p.contains(&format!("Local frame {k}.")) && !p.contains("Provider frame"))
    });
    rows.row(&cell, "local-text-kept-past-allowance", "true".into(), kept.to_string());
    let order_ok = pages.len() == n
        && out
            .result
            .pages
            .as_ref()
            .is_some_and(|p| p.iter().enumerate().all(|(i, page)| page.page_number as usize == i + 1))
        && pages.iter().enumerate().all(|(i, text)| {
            (1..=n)
                .filter(|j| *j != i + 1)
                .all(|j| !text.contains(&format!("frame {j}.")))
        });
    rows.row(
        &cell,
        "frame-order-and-attribution",
        "true".into(),
        order_ok.to_string(),
    );
    rows.row(
        &cell,
        "skip-warning-names-each-frame",
        format!("{past:?}"),
        format!("{:?}", skipped_pages(&out.result)),
    );
}

#[tokio::test]
#[serial_test::serial]
async fn tiff_frames_share_one_operator_allowance() {
    let _local = LocalGuard::register();
    let mut rows = Rows {
        red: Vec::new(),
        total: 0,
    };
    // Allowance 0, smaller than the frame count, equal to it, and larger than it.
    for allowance in [0, 1, 2, 3, 4, 9] {
        operator_cell(&mut rows, 4, Route::Fallback, allowance).await;
    }
    for allowance in [0, 2, 4] {
        operator_cell(&mut rows, 4, Route::Pipeline, allowance).await;
    }
    operator_cell(&mut rows, 6, Route::Fallback, 4).await;
    // A single-frame TIFF is unchanged.
    for allowance in [0, 1, 5] {
        operator_cell(&mut rows, 1, Route::Fallback, allowance).await;
    }
    // A caller-selected provider is independent of the operator allowance, with allowance 0.
    for route in [Route::DirectVlm, Route::AlwaysVlm] {
        let cell = format!("{}|frames-4|allowance=0", route.name());
        let out = run(4, route, 0).await;
        let distinct: BTreeSet<usize> = out.sent.iter().copied().collect();
        rows.row(
            &cell,
            "provider-frames-distinct",
            format!("{:?}", (1..=4).collect::<BTreeSet<_>>()),
            format!("{distinct:?}"),
        );
        rows.row(
            &cell,
            "provider-requests-one-per-frame",
            "4".into(),
            out.sent.len().to_string(),
        );
        let pages = page_texts(&out.result);
        let all_provider = pages.len() == 4
            && pages
                .iter()
                .enumerate()
                .all(|(i, p)| p.contains(&format!("Provider frame {}.", i + 1)));
        rows.row(
            &cell,
            "provider-text-on-every-frame",
            "true".into(),
            all_provider.to_string(),
        );
        rows.row(
            &cell,
            "no-skip-warning",
            "{}".into(),
            format!("{:?}", skipped_pages(&out.result)),
        );
    }
    assert!(rows.total > 0, "the test checked no rows");
    assert!(
        rows.red.is_empty(),
        "{} of {} rows are RED:\n{}",
        rows.red.len(),
        rows.total,
        rows.red.join("\n")
    );
}
