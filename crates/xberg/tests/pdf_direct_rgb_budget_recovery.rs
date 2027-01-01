#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

#[cfg(feature = "layout-types")]
use std::sync::Mutex;

use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, extract};

/// The progressive label scan: its page render is refused at the 80 MiB budget below, since the
/// renderer can decode a progressive JPEG only at full size (92 857 078 bytes at 261 dpi: the RGB
/// raster and RGBA copy 64 260 000, two copies of the 398 723 encoded bytes, the 27 799 632-byte
/// canvas). The baseline `label-scan.pdf` now renders and never reaches the direct retry.
const SCAN: &[u8] = include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-progressive.pdf");
const RECOVERED: &str = "was recovered from the page's embedded image XObjects";

fn config() -> ExtractionConfig {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
    serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "ocr": {"backend": "tesseract", "language": ["eng"]},
        "pages": {"extract_pages": true},
        "security_limits": {"max_content_size": 80 * 1024 * 1024},
    }))
    .expect("automatic direct Tesseract with default recognition thresholds")
}

#[cfg(feature = "layout-types")]
static LAYOUT_RUNS: Mutex<()> = Mutex::new(());

fn run(bytes: &[u8], config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    #[cfg(feature = "layout-types")]
    let _serial = config
        .layout
        .is_some()
        .then(|| LAYOUT_RUNS.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    run_unserialised(bytes, config)
}

fn run_unserialised(bytes: &[u8], config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    let mut result = runtime.block_on(extract(
        ExtractInput::from_bytes(bytes.to_vec(), "application/pdf", None),
        config,
    ))?;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    Ok(result.results.pop().expect("one document"))
}

#[test]
fn automatic_direct_rgb_budget_retry_retains_text_without_xobject_recovery() {
    let document = run(SCAN, &config()).expect("an eligible single RGB JPEG has a bounded direct retry");
    assert!(document.content.contains("GENERAL NOTES"), "{}", document.content);
    let pages = &document.pages;
    assert_eq!(pages.len(), 1);
    assert!(pages[0].content.contains("GENERAL NOTES"));
    let preprocessing = pages[0]
        .image_preprocessing
        .as_ref()
        .expect("actual retry preprocessing");
    assert!(!preprocessing.dimension_clamped, "{preprocessing:?}");
    assert!(preprocessing.scale_factor >= 1.0, "{preprocessing:?}");
    assert!(preprocessing.final_dpi >= preprocessing.target_dpi, "{preprocessing:?}");
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains(RECOVERED)),
        "a successful primary render retry is not XObject recovery: {:?}",
        document.processing_warnings
    );
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("the retry read was rejected as noise"))
    );
}

#[cfg(not(paddle_ocr))]
fn assert_original_budget_error(bytes: &[u8], config: &ExtractionConfig) {
    use std::error::Error as _;
    let error = run(bytes, config).expect_err("unsupported direct recovery must keep the typed refusal");
    let source = error.source().expect("original render failure source");
    assert!(format!("{source:?}").contains("SourceImageBudgetExceeded"), "{error:?}");
    assert!(error.to_string().contains("92857078"), "{error}");
    assert!(error.to_string().contains("83886080"), "{error}");
    assert!(!error.to_string().contains(RECOVERED), "{error}");
}

#[test]
#[cfg(not(paddle_ocr))]
fn explicitly_forced_minimal_direct_ocr_keeps_its_budget_refusal() {
    let mut config = config();
    config.ocr_mode = xberg::OcrMode::Force;
    assert_original_budget_error(SCAN, &config);
}

/// Without layout detection compiled in, OCR renders the page itself and keeps the typed refusal,
/// since the direct retry is never offered to a layout request.
#[test]
#[cfg(all(feature = "layout-types", not(feature = "layout-detection"), not(paddle_ocr)))]
fn layout_request_keeps_the_original_rgb_render_budget_refusal() {
    let mut config = config();
    // Layout detection only produces structure for markdown/json; the default config is plain,
    // which validation now rejects before the render path this test drives.
    config.output_format = xberg::OutputFormat::Markdown;
    config.layout = Some(Default::default());
    assert_original_budget_error(SCAN, &config);
}

/// A layout-only pass (no OCR consuming its rasters) whose render is refused by the image budget even
/// at the lowest DPI retries without the over-budget image, records that the raster is degraded, and
/// lets the page proceed instead of failing it. The budget is unchanged. With OCR on, the raster is
/// OCR input, so the refusal is kept (`layout_with_ocr_keeps_the_render_budget_refusal`).
#[test]
#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn layout_detection_renders_without_the_over_budget_image_and_warns() {
    let mut config = config();
    config.ocr_mode = xberg::OcrMode::Disabled;
    config.use_layout_for_markdown = true;
    // The RGB and RGBA rasters alone need about 64 MB, so no render DPI fits this budget.
    config.security_limits.as_mut().unwrap().max_content_size = 40 * 1024 * 1024;
    config.output_format = xberg::OutputFormat::Markdown;
    config.layout = Some(Default::default());
    let document = run(SCAN, &config).expect("the layout pass degrades the render instead of failing the page");
    let messages: Vec<&str> = document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect();
    assert!(
        messages.iter().any(|message| message.contains("degraded render")
            && message.contains("page 1 omitted 1 image(s) exceeding the image budget")),
        "{messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("could not be prepared for layout analysis")),
        "{messages:?}"
    );
    assert!(
        !messages.iter().any(|message| message.contains(RECOVERED)),
        "{messages:?}"
    );
}

/// OCR reads the layout raster, so a render without the page image is never handed to it: the
/// refusal is recorded and the page keeps the direct embedded-image recovery.
#[test]
#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn layout_with_ocr_keeps_the_render_budget_refusal() {
    let mut config = config();
    config.output_format = xberg::OutputFormat::Markdown;
    config.layout = Some(Default::default());
    let document = run(SCAN, &config).expect("the layout pass records the refused render as a warning");
    let messages: Vec<&str> = document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("could not be prepared for layout analysis")
                && message.contains("92857078")
                && message.contains("83886080")),
        "{messages:?}"
    );
    assert!(
        !messages.iter().any(|message| message.contains("degraded render")),
        "{messages:?}"
    );
}

#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn layout_config(max_content_size: usize, disable_ocr: bool) -> ExtractionConfig {
    let mut config = config();
    config.ocr_mode = if disable_ocr {
        xberg::OcrMode::Disabled
    } else {
        xberg::OcrMode::Auto
    };
    config.use_layout_for_markdown = true;
    config.security_limits.as_mut().unwrap().max_content_size = max_content_size;
    config.output_format = xberg::OutputFormat::Markdown;
    config.layout = Some(Default::default());
    config
}

#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn messages(document: &ExtractedDocument) -> Vec<&str> {
    document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .collect()
}

/// The layout raster left out the page image, so OCR renders its own input instead of reading the
/// blank page: the scan's text is still recovered.
#[test]
#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn ocr_does_not_read_a_layout_raster_that_omitted_the_page_image() {
    let document = run(SCAN, &layout_config(40 * 1024 * 1024, false)).expect("OCR renders its own input");
    let messages = messages(&document);
    assert!(
        messages
            .iter()
            .any(|message| message.contains("page 1 omitted 1 image(s) exceeding the image budget")),
        "the layout pass must have degraded its raster for this test to prove anything: {messages:?}"
    );
    assert!(document.content.contains("GENERAL NOTES"), "{}", document.content);
}

/// The page image fits the budget at the 72 dpi floor but not at the layout DPI, so the layout render
/// takes the floor rather than leaving the image out.
#[test]
#[cfg(all(feature = "layout-detection", not(paddle_ocr)))]
fn layout_raster_prefers_the_dpi_floor_to_omitting_an_image() {
    use std::sync::PoisonError;
    use tracing_subscriber::layer::SubscriberExt;

    const FLOOR: &str = "layout raster DPI reduced to fit the render budget";
    const DETECTED: &str = "layout-for-markdown: detection succeeded";

    struct Capture(&'static Mutex<Vec<String>>);

    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
        fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
            let mut message = Message(String::new());
            event.record(&mut message);
            if message.0 == FLOOR || message.0 == DETECTED {
                self.0.lock().unwrap_or_else(PoisonError::into_inner).push(message.0);
            }
        }
    }

    // The layout raster renders on a blocking-pool thread that no scoped default reaches, so the
    // capture is the process default, and `run` serialises the layout runs that could also emit it. ~keep
    static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    // Locked before the install: an extraction already running keeps the no-op dispatcher it started
    // with, and an event it is first to reach then stays disabled for the whole process. ~keep
    let _serial = LAYOUT_RUNS.lock().unwrap_or_else(PoisonError::into_inner);
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(Capture(&EVENTS)))
        .expect("no other subscriber owns this test binary");
    let document = run_unserialised(SCAN, &layout_config(70 * 1024 * 1024, true)).expect("the floor render fits");
    // The scan has no text, so the document carries no layout regions: the runner's own events show
    // that page 1 was rasterised at the floor and that detection then ran on that raster. ~keep
    // Cloned so a failing assertion does not hold the lock the other layout tests' events take. ~keep
    let events = EVENTS.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(events, [FLOOR, DETECTED]);
    assert_eq!(document.pages.len(), 1, "page 1 is recorded");
    let messages = messages(&document);
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("degraded render") || message.contains("exceeding the image budget")),
        "{messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|message| message.contains("could not be prepared for layout analysis")),
        "{messages:?}"
    );
}

#[test]
#[cfg(not(paddle_ocr))]
fn minimal_direct_retry_does_not_omit_visible_paint_beside_the_rgb_scan() {
    let mut pdf = lopdf::Document::load_mem(SCAN).expect("valid baseline PDF");
    let page = *pdf.get_pages().get(&1).expect("one physical page");
    let overlay = pdf.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), b"0 0 3 3 re f".to_vec()));
    let mut contents = pdf
        .get_page_contents(page)
        .into_iter()
        .map(lopdf::Object::Reference)
        .collect::<Vec<_>>();
    contents.push(lopdf::Object::Reference(overlay));
    pdf.get_object_mut(page)
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("Contents", contents);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    assert_original_budget_error(&bytes, &config());
}

#[test]
fn direct_rgb_budget_retry_retains_the_producing_tesseract_segmentation_mode() {
    let mut value = serde_json::to_value(config()).unwrap();
    value["ocr"]["tesseract_config"] = serde_json::json!({"psm": 11});
    let config: ExtractionConfig = serde_json::from_value(value).unwrap();
    let document = run(SCAN, &config).expect("the explicit segmentation mode remains eligible");
    assert!(
        document.content.contains("GENERAL") && document.content.contains("NOTES"),
        "{}",
        document.content
    );
    let modes = document
        .metadata
        .additional
        .get("ocr_page_segmentation_modes")
        .expect("the page records its producing backend's actual PSM");
    assert_eq!(modes, &serde_json::json!([{"page_number": 1, "psm": 11}]));
}

#[test]
fn mixed_pipeline_retry_records_segmentation_mode_without_xobject_recovery() {
    const MIXED: &[u8] =
        include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-mixed-progressive.pdf");
    let mut value = serde_json::to_value(config()).unwrap();
    value["ocr"]["pipeline"] = serde_json::json!({
        "stages": [{"backend": "tesseract", "tesseract_config": {"psm": 11}}],
    });
    let config: ExtractionConfig = serde_json::from_value(value).unwrap();
    let document = run(MIXED, &config).expect("the mixed PDF should retain native and recovered text");
    let pages = &document.pages;
    assert_eq!(pages.len(), 2);
    let expected_native = "The native page remains unchanged. ".repeat(10);
    assert_eq!(
        pages[0].content.split_whitespace().collect::<Vec<_>>(),
        expected_native.split_whitespace().collect::<Vec<_>>(),
        "page 1 retains its ordered native text",
    );
    assert!(pages[1].content.contains("GENERAL NOTES"), "{}", pages[1].content);
    assert!(
        !document
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains(RECOVERED)),
        "primary success must not be reported as XObject recovery: {:?}",
        document.processing_warnings
    );
    assert_eq!(
        document.metadata.additional.get("ocr_page_segmentation_modes"),
        Some(&serde_json::json!([{"page_number": 2, "psm": 11}])),
    );
}
