#![cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]

use lopdf::{Dictionary, Document, Object, Stream, dictionary};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use xberg::cancellation::ExtractOptions;
use xberg::core::config::{ExtractInput, ExtractionConfig, RenderAdmissionDecision, RenderAdmissionHook};
use xberg::{ExtractionResult, XbergError};

const LIMIT_SECS: u64 = 3;
const MAX_RETURN: Duration = Duration::from_secs(6);

/// One page that holds a grey picture and no text.
fn scan() -> Vec<u8> {
    let mut document = Document::with_version("1.4");
    let pages = document.new_object_id();
    let raster = document.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            "Width" => 612, "Height" => 792,
        },
        vec![0xA0; 612 * 792],
    ));
    let content = document.add_object(Stream::new(
        Dictionary::new(),
        b"q 612 0 0 792 0 0 cm /Scan Do Q\n".to_vec(),
    ));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Scan" => raster } },
        "Contents" => content,
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", root);
    document.compress();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("serialize the PDF");
    bytes
}

fn timed_render(hook: RenderAdmissionHook) -> (ExtractionConfig, ExtractOptions) {
    let config = ExtractionConfig {
        use_cache: false,
        extraction_timeout_secs: LIMIT_SECS,
        ..Default::default()
    };
    (config, ExtractOptions::new().with_render_admission_hook(hook))
}

fn assert_returned_near_limit(started: Instant, result: &Result<ExtractionResult, XbergError>) {
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(LIMIT_SECS),
        "returned after {elapsed:?}, before the {LIMIT_SECS}s limit"
    );
    assert!(
        elapsed <= MAX_RETURN,
        "returned after {elapsed:?} for a {LIMIT_SECS}s limit: {result:?}"
    );
    assert!(
        result.is_ok() || matches!(result, Err(XbergError::Timeout { limit_ms: 3000, .. })),
        "unexpected result after the limit: {result:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_blocking_render_does_not_hold_the_extraction_past_its_limit() {
    let (config, options) = timed_render(RenderAdmissionHook::new(|_| {
        std::thread::sleep(Duration::from_secs(45));
        RenderAdmissionDecision::Admit
    }));
    let started = Instant::now();
    let result = xberg::extract_with_options(
        ExtractInput::from_bytes(scan(), "application/pdf", None),
        &config,
        &options,
    )
    .await;
    assert_returned_near_limit(started, &result);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_never_returning_render_hook_does_not_hold_the_extraction() {
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_hook = Arc::clone(&gate);
    let (config, options) = timed_render(RenderAdmissionHook::new(move |_| {
        let (released, wake) = &*gate_hook;
        let mut released = released.lock().expect("gate lock");
        while !*released {
            released = wake.wait(released).expect("gate wait");
        }
        RenderAdmissionDecision::Admit
    }));
    let started = Instant::now();
    let result = xberg::extract_with_options(
        ExtractInput::from_bytes(scan(), "application/pdf", None),
        &config,
        &options,
    )
    .await;
    let (released, wake) = &*gate;
    *released.lock().expect("gate lock") = true;
    wake.notify_all();
    assert_returned_near_limit(started, &result);
}
