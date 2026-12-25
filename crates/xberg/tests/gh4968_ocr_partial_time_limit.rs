//! Regression test for issue #4968: a scanned PDF cut short by `extraction_timeout_secs` while
//! the next page batch is still being drawn must return the pages already read, with a warning
//! naming the first unread page, and return near the limit even when the abandoned drawing holds
//! the shared render threads.
//!
//! The slow drawing is represented by the render-admission hook blocking the batch, while test
//! tasks occupy every Rayon worker the way the abandoned page draws do. The check then covers
//! the document-structure build after the OCR loop stops without depending on page-draw speed.

#![allow(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)] // ~keep: test/bench binaries print by design; org logging policy exempts tests
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use async_trait::async_trait;
use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::borrow::Cow;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use xberg::core::config::{
    ExtractInput, ExtractionConfig, OcrConfig, OcrMode, OutputFormat, PageConfig, RenderAdmissionDecision,
    RenderAdmissionHook,
};
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use xberg::types::{OcrBoundingGeometry, OcrElement, OcrElementConfig};
use xberg::{ExtractedDocument, ExtractionResult};

// The quick pages must be read within the limit on a loaded machine, so it is far above their cost.
const LIMIT_SECS: u64 = 20;
const MAX_RETURN: Duration = Duration::from_secs(LIMIT_SECS + 2);
const PAGE_COUNT: usize = 4;
const QUICK_PAGE_COUNT: usize = 2;
const BACKEND: &str = "gh4968-partial-timeout";
const PAGE_TEXT: &str = "Text read from a scanned page before the time limit.";
const FIRST_UNREAD: u32 = 3;

#[derive(Clone)]
struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(false), Condvar::new())))
    }

    fn wait(&self) {
        let (lock, wake) = &*self.0;
        let mut released = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*released {
            released = wake.wait(released).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn release(&self) {
        let (lock, wake) = &*self.0;
        *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        wake.notify_all();
    }
}

struct FixedOcrBackend;

impl Plugin for FixedOcrBackend {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for FixedOcrBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let mut document = ExtractedDocument::default();
        document.content = PAGE_TEXT.to_string();
        document.mime_type = Cow::Borrowed("text/plain");
        // A recognized line makes the page a structured OCR page, so its finish step builds the
        // document through `pdf::structure::pipeline` (the path that waits on the shared pool).
        document.ocr_elements = Some(vec![OcrElement {
            text: PAGE_TEXT.to_string(),
            geometry: OcrBoundingGeometry::Rectangle {
                left: 10,
                top: 10,
                width: 180,
                height: 18,
            },
            ..Default::default()
        }]);
        Ok(document)
    }
}

struct RegisteredBackend;

impl Drop for RegisteredBackend {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// A PDF whose pages each paint a full-page grey scan, so every page needs OCR.
fn scanned_pdf(page_count: usize) -> Vec<u8> {
    let mut document = Document::with_version("1.5");
    let pages = document.new_object_id();
    let scan = (0..100u32 * 100).map(|index| (index % 251) as u8).collect::<Vec<_>>();
    let image = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 100, "Height" => 100,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
        },
        scan,
    ));
    let content = document.add_object(Stream::new(
        Dictionary::new(),
        b"q 100 0 0 100 0 0 cm /Scan Do Q\n".to_vec(),
    ));
    let mut kids = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Scan" => image } },
            "Contents" => content,
        });
        kids.push(Object::Reference(page));
    }
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => kids, "Count" => i64::try_from(page_count).unwrap(),
        }),
    );
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", root);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize the scanned PDF");
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finished_scan_pages_survive_a_time_limit_while_slow_pages_hold_the_render_threads() {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(2),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
    register_ocr_backend(Arc::new(FixedOcrBackend)).expect("register the test OCR backend");
    let _backend = RegisteredBackend;

    let (slow_entered_tx, slow_entered_rx) = tokio::sync::oneshot::channel();
    let slow_signal = Arc::new(Mutex::new(Some(slow_entered_tx)));
    let hook_gate = Gate::new();
    let hook_signal = Arc::clone(&slow_signal);
    let hook_hold = hook_gate.clone();
    let hook = RenderAdmissionHook::new(move |request| {
        if request.page_index >= QUICK_PAGE_COUNT {
            if let Some(sender) = hook_signal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
            {
                let _ = sender.send(());
            }
            hook_hold.wait();
        }
        RenderAdmissionDecision::Admit
    });

    let config = ExtractionConfig {
        use_cache: false,
        extraction_timeout_secs: LIMIT_SECS,
        output_format: OutputFormat::Markdown,
        ocr_mode: OcrMode::ForcePages {
            pages: (1..=PAGE_COUNT as u32).collect(),
        },
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: BACKEND.to_string(),
            language: vec!["eng".to_string()],
            element_config: Some(OcrElementConfig {
                include_elements: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let options = xberg::cancellation::ExtractOptions::new().with_render_admission_hook(hook);
    let started = Instant::now();
    let mut extraction = tokio::spawn(async move {
        xberg::extract_with_options(
            ExtractInput::from_bytes(scanned_pdf(PAGE_COUNT), "application/pdf", None),
            &config,
            &options,
        )
        .await
    });

    tokio::time::timeout(Duration::from_secs(LIMIT_SECS + 3), slow_entered_rx)
        .await
        .expect("the extraction must reach the slow page batch")
        .expect("the slow batch must report itself");
    assert!(
        started.elapsed() < Duration::from_secs(LIMIT_SECS),
        "the quick pages must finish before the limit; slow batch began after {:?}",
        started.elapsed()
    );

    // Occupy every shared Rayon worker, matching the abandoned slow page draws that keep the
    // pool busy after the extraction stops waiting for them.
    let release_pool = Gate::new();
    let workers = rayon::current_num_threads();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    for _ in 0..workers {
        let started_tx = started_tx.clone();
        let release_pool = release_pool.clone();
        rayon::spawn(move || {
            let _ = started_tx.send(());
            release_pool.wait();
        });
    }
    drop(started_tx);
    for worker in 0..workers {
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|error| panic!("shared Rayon worker {worker} did not start: {error}"));
    }

    let outcome = tokio::time::timeout(MAX_RETURN, &mut extraction).await;
    let elapsed = started.elapsed();
    release_pool.release();
    hook_gate.release();
    let join_result = match outcome {
        Ok(result) => result,
        Err(_) => {
            extraction.abort();
            panic!(
                "extraction did not return within {MAX_RETURN:?} for a {LIMIT_SECS}s limit while \
                 the stopped page draws held the shared Rayon threads"
            );
        }
    };

    let output: ExtractionResult = join_result
        .expect("the extraction task must not panic")
        .unwrap_or_else(|error| panic!("the pages read before the limit must be returned, got {error:?}"));
    assert!(
        elapsed >= Duration::from_secs(LIMIT_SECS),
        "returned after {elapsed:?}, before the {LIMIT_SECS}s limit"
    );
    assert!(
        elapsed <= MAX_RETURN,
        "returned after {elapsed:?} for a {LIMIT_SECS}s limit"
    );
    let document = output.results.first().expect("one extracted document");
    assert!(
        document.content.contains(PAGE_TEXT),
        "finished pages must keep their text: {:?}",
        document.content
    );
    let pages = document.pages.as_deref().expect("page contents were requested");
    for page_number in 1..=QUICK_PAGE_COUNT as u32 {
        let page = pages
            .iter()
            .find(|page| page.page_number == page_number)
            .unwrap_or_else(|| panic!("page {page_number} must be present"));
        assert!(
            page.content.contains(PAGE_TEXT),
            "page {page_number} finished before the limit and must keep its text: {:?}",
            page.content
        );
    }
    let warning = document
        .processing_warnings
        .iter()
        .find(|warning| warning.source == "timeout")
        .unwrap_or_else(|| {
            panic!(
                "a cut-short scan must carry the timeout warning: {:?}",
                document.processing_warnings
            )
        });
    let expected = format!(
        "Extraction reached extraction_timeout_secs ({LIMIT_SECS}s) and returned the pages it finished: \
         page {FIRST_UNREAD} is the first page that was not read."
    );
    assert_eq!(warning.message.as_ref(), expected);
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    assert_eq!(output.results.len(), 1, "{:?}", output.summary);
}
