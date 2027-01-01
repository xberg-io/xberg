#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, extract as extract_public};

/// The refusal tests read progressive copies of the scans: the same pixels, but the renderer can
/// decode a progressive JPEG neither at a reduced size nor in place, so only its full-size decode is
/// left and the page render is still refused. The baseline `label-scan.pdf` now renders.
const ORIGINAL_LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan.pdf");
const LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-progressive.pdf");
const DOWNSCALED_LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-downscaled-progressive.pdf");
const MIXED_LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-mixed-progressive.pdf");
const TWO_PAGE_LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-two-pages-progressive.pdf");
const LOW_DPI_LABEL_SCAN: &[u8] =
    include_bytes!("../../../fixtures/repros/label-scan-over-image-budget/label-scan-low-dpi.pdf");

/// Under the budget below (80 MiB, 83 886 080 bytes) a page renders at 261 dpi to a 3132 x 2219
/// canvas (27 799 632 bytes). The progressive scan can only be decoded at full size: its 3600 x 2550
/// RGB raster and RGBA copy (64 260 000) beside the canvas and two copies of its 398 723 encoded
/// bytes need 92 857 078 bytes even drawn without a pre-resize, so the render is refused. OCR then
/// retries on the embedded image at its proven 300 dpi, unshrunk: that read needs 74 242 138 bytes
/// (Otsu and deskew workspace 45 904 692, the 27 540 000-byte RGB raster, the encoded bytes twice),
/// so it fits. The render is refused up to about 97 MB and the read needs at least 74.2 MB.
/// The baseline scan instead renders, from an in-place decode drawn directly (77 141 340 bytes).
const REFUSING_BUDGET: usize = 80 * 1024 * 1024;
const RECOVERY_CLAIM: &str = "was recovered from the page's embedded image XObjects";

/// The labels read from this scan are mostly one or two characters, which the default threshold
/// (35%) does not catch at this page size; 0.15 makes the read trip the fragmented-word test the
/// way the 34 x 24 in sheet of the issue does at the default.
fn config(discard_suspected_ocr_noise: bool, explicit_pipeline: bool) -> ExtractionConfig {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
    let mut ocr = serde_json::json!({
        "backend": "tesseract",
        "language": ["eng"],
        "quality_thresholds": {
            "max_ocr_output_fragmented_word_ratio": 0.15,
            "discard_suspected_ocr_noise": discard_suspected_ocr_noise,
        },
    });
    if explicit_pipeline {
        ocr["pipeline"] = serde_json::json!({
            "stages": [{"backend": "tesseract", "backend_options": {"use_cache": false}}],
        });
    }
    let mut config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "output_format": "plain",
        "ocr": ocr,
        "pages": {"extract_pages": true},
    }))
    .expect("one-thread Tesseract configuration");
    config
        .security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = REFUSING_BUDGET;
    config
}

fn try_extract(pdf: &[u8], config: &ExtractionConfig) -> xberg::Result<ExtractedDocument> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    let mut result = runtime.block_on(extract_public(
        ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None),
        config,
    ))?;
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    Ok(result.results.pop().expect("one extracted document"))
}

fn extract(pdf: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    try_extract(pdf, config).expect("extract with the real Tesseract backend")
}

fn warnings_containing<'a>(document: &'a ExtractedDocument, part: &str) -> Vec<&'a str> {
    document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .filter(|message| message.contains(part))
        .collect()
}

fn sorted_noise_warnings(document: &ExtractedDocument) -> Vec<&str> {
    let mut messages = warnings_containing(document, "suspected OCR recognition noise");
    messages.sort_unstable();
    messages
}

/// `scan_page` is the index of the scan among the document's pages.
fn assert_kept_with_warning(document: &ExtractedDocument, scan_page: usize) {
    assert!(document.content.contains("GENERAL NOTES"), "{:?}", document.content);
    assert!(document.pages[scan_page].content.contains("GENERAL NOTES"));
    let noise = warnings_containing(document, "suspected OCR recognition noise");
    assert_eq!(noise.len(), 1, "{:?}", document.processing_warnings);
    assert!(noise[0].contains("its text was retained"), "{}", noise[0]);
    let claims = warnings_containing(document, RECOVERY_CLAIM);
    assert_eq!(claims.len(), 1, "{:?}", document.processing_warnings);
    assert!(claims[0].contains("its text was recovered"), "{}", claims[0]);
}

fn assert_read_was_not_shrunk(document: &ExtractedDocument, scan_page: usize) {
    let preprocessing = document.pages[scan_page]
        .image_preprocessing
        .as_ref()
        .expect("the retry read records its preprocessing");
    assert!(!preprocessing.dimension_clamped, "{preprocessing:?}");
    assert!(preprocessing.scale_factor >= 1.0, "{preprocessing:?}");
    assert!(preprocessing.final_dpi >= preprocessing.target_dpi, "{preprocessing:?}");
}

#[test]
fn primary_render_retry_keeps_text_and_warns_when_noise_is_not_discarded() {
    let document = extract(LABEL_SCAN, &config(false, false));
    assert_read_was_not_shrunk(&document, 0);
    assert!(document.content.contains("GENERAL NOTES"), "{:?}", document.content);
    assert!(document.pages[0].content.contains("GENERAL NOTES"));
    let noise = warnings_containing(&document, "suspected OCR recognition noise");
    assert_eq!(noise.len(), 1, "{:?}", document.processing_warnings);
    assert!(noise[0].contains("its text was retained"), "{}", noise[0]);
    let raster_budget = warnings_containing(&document, "raster budget reduced rendering from 300 to");
    assert_eq!(raster_budget.len(), 1, "{:?}", document.processing_warnings);
    assert!(
        warnings_containing(&document, RECOVERY_CLAIM).is_empty(),
        "{:?}",
        document.processing_warnings
    );
}

/// An explicit pipeline keeps the primary render retry on the scan page and preserves the native page.
#[test]
fn explicit_pipeline_primary_retry_keeps_scan_text_without_xobject_recovery() {
    let document = extract(MIXED_LABEL_SCAN, &config(false, true));
    assert_eq!(document.pages.len(), 2);
    let expected_native = "The native page remains unchanged. ".repeat(10);
    assert_eq!(
        document.pages[0].content.split_whitespace().collect::<Vec<_>>(),
        expected_native.split_whitespace().collect::<Vec<_>>(),
        "page 1 keeps its exact native text",
    );
    assert!(
        document.pages[1].content.contains("GENERAL NOTES"),
        "{}",
        document.pages[1].content
    );
    assert!(document.content.contains("GENERAL NOTES"), "{}", document.content);
    assert_read_was_not_shrunk(&document, 1);
    let dpi_reduction = warnings_containing(&document, "OCR render DPI was reduced from 300 to 173");
    assert_eq!(dpi_reduction.len(), 1, "{:?}", document.processing_warnings);
    assert!(dpi_reduction[0].starts_with("Page 2 "), "{}", dpi_reduction[0]);
    assert!(
        warnings_containing(&document, RECOVERY_CLAIM).is_empty(),
        "{:?}",
        document.processing_warnings
    );
}

/// A one-page scan under an explicit pipeline reads like the default route: the same text and the
/// same suspected-noise warning.
#[test]
fn explicit_pipeline_reads_a_one_page_refused_scan_like_the_default_route() {
    let default_route = extract(LABEL_SCAN, &config(false, false));
    let explicit = extract(LABEL_SCAN, &config(false, true));
    assert!(explicit.content.contains("GENERAL NOTES"), "{:?}", explicit.content);
    assert_eq!(explicit.content, default_route.content);
    assert_eq!(explicit.pages[0].content, default_route.pages[0].content);
    let noise = warnings_containing(&explicit, "suspected OCR recognition noise");
    assert_eq!(noise.len(), 1, "{:?}", explicit.processing_warnings);
    assert_eq!(
        noise,
        warnings_containing(&default_route, "suspected OCR recognition noise")
    );
    assert_read_was_not_shrunk(&explicit, 0);
}

/// A caller who asked for suspected noise to be discarded gets the refusal, naming the noise, for
/// a one-page document whose only read was discarded; the page is not reported as recovered.
#[test]
fn retry_read_of_a_refused_scan_is_discarded_when_the_caller_asks_and_says_why() {
    let error = try_extract(LABEL_SCAN, &config(true, false)).expect_err("the only page's read is discarded");
    let message = error.to_string();
    assert!(message.contains("image working budget"), "{message}");
    assert!(message.contains("the retry read was rejected as noise"), "{message}");
    assert!(!message.contains(RECOVERY_CLAIM), "{message}");
}

#[test]
fn explicit_pipeline_discards_the_retry_read_when_the_caller_asks_and_says_why() {
    let document = extract(MIXED_LABEL_SCAN, &config(true, true));
    let native = "The native page remains unchanged.\n".repeat(10);
    assert_eq!(
        document.content.split_whitespace().collect::<Vec<_>>(),
        native.split_whitespace().collect::<Vec<_>>()
    );
    let noise = warnings_containing(&document, "suspected OCR recognition noise");
    assert_eq!(noise.len(), 1, "{:?}", document.processing_warnings);
    assert!(noise[0].contains("its text was discarded"), "{}", noise[0]);
    assert!(
        warnings_containing(&document, RECOVERY_CLAIM).is_empty(),
        "{:?}",
        document.processing_warnings
    );
    let failures = document.ocr_page_failures.as_slice();
    let [failure] = failures else {
        panic!("expected one page failure, got {failures:?}");
    };
    assert_eq!(failure.page, 2);
    assert!(!failure.recovered);
    assert!(
        failure.error.contains("the retry read was rejected as noise"),
        "{}",
        failure.error
    );
}

/// The 4500 px scan is read at 4096 px (scale 0.91, 273 dpi): downscaled to fit, not clamped, and
/// still legible, so the noisy read is kept like any page read.
#[test]
fn a_downscaled_but_legible_retry_read_is_kept_with_the_warning() {
    let mut config = config(false, false);
    // 112 MiB (117 440 512 bytes): the render at 255 dpi (3825 x 2550 canvas, 39 015 000 bytes) needs
    // 134 611 970 for the progressive scan's full-size decode and is refused, up to about 143 MB; the
    // retry read's resize to 4095 x 2730 needs 112 931 273, so it runs.
    config
        .security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = 112 * 1024 * 1024;
    let document = extract(DOWNSCALED_LABEL_SCAN, &config);
    let preprocessing = document.pages[0]
        .image_preprocessing
        .as_ref()
        .expect("the retry read records its preprocessing");
    assert!(!preprocessing.dimension_clamped, "{preprocessing:?}");
    assert!((preprocessing.scale_factor - 0.91).abs() < 0.01, "{preprocessing:?}");
    assert!((preprocessing.final_dpi - 273).abs() <= 2, "{preprocessing:?}");
    assert_kept_with_warning(&document, 0);
}

/// The 42 x 28 in sheet holds a 4200 x 2800 px image of two letter labels, 97 dpi once the retry
/// shrinks it to 4096 px. Real Tesseract reads it and the noise check keeps the read, so the
/// refusal below the legibility floor is not reached; the proven read unit tests pin that floor.
/// This test guards the verdict of both routes. Each keeps the notes and reports one retained-text
/// warning, or both refuse the read. The warning percentages use each route's thresholds.
/// It passes before the fix too, because both routes already read this sheet.
#[test]
fn a_shrunk_low_dpi_read_gets_the_same_verdict_on_both_routes() {
    let read = |explicit_pipeline: bool| {
        let mut config = config(false, explicit_pipeline);
        config
            .security_limits
            .get_or_insert_with(Default::default)
            .max_content_size = 128 * 1024 * 1024;
        try_extract(LOW_DPI_LABEL_SCAN, &config)
    };
    match (read(false), read(true)) {
        (Ok(default_route), Ok(explicit)) => {
            for document in [&default_route, &explicit] {
                // Short lot labels can differ between OCR routes; the notes must survive both. ~keep
                for note in [
                    "GENERAL NOTES",
                    "planning purposes only",
                    "planning department",
                    "owners association",
                ] {
                    assert!(document.content.contains(note), "the retained read must include {note}");
                }
                let noise = sorted_noise_warnings(document);
                assert_eq!(noise.len(), 1, "{:?}", document.processing_warnings);
                assert!(
                    noise[0].starts_with("Page 1 produced suspected OCR recognition noise (")
                        && noise[0].contains("its text was retained"),
                    "{}",
                    noise[0]
                );
            }
        }
        (Err(default_route), Err(explicit)) => {
            for message in [default_route.to_string(), explicit.to_string()] {
                assert!(message.contains("image working budget"), "{message}");
                assert!(!message.contains(RECOVERY_CLAIM), "{message}");
            }
        }
        (default_route, explicit) => panic!("the routes disagree: {default_route:?} against {explicit:?}"),
    }
}

/// A document of two scans, each refused by the render budget, gets one suspected-noise warning and
/// one blank-render warning per page on the default route. An explicit pipeline reads every page
/// through the whole-document recovery and returns the same text and the same per-page warnings,
/// with none repeated. The warnings about the failed render itself are worded by each route.
#[test]
fn explicit_pipeline_warns_once_per_page_of_a_two_scan_document_like_the_default_route() {
    let default_route = extract(TWO_PAGE_LABEL_SCAN, &config(false, false));
    let explicit = extract(TWO_PAGE_LABEL_SCAN, &config(false, true));
    for document in [&default_route, &explicit] {
        let pages = &document.pages;
        assert_eq!(pages.len(), 2);
        assert!(
            pages.iter().all(|page| page.content.contains("GENERAL NOTES")),
            "{pages:?}"
        );
        assert_eq!(pages[0].content, pages[1].content, "the fixture repeats the same scan");
    }
    assert_eq!(
        explicit.content.split_whitespace().collect::<Vec<_>>(),
        default_route.content.split_whitespace().collect::<Vec<_>>()
    );
    for part in ["suspected OCR recognition noise", "rendered blank but contains"] {
        let mut explicit_warnings = warnings_containing(&explicit, part);
        let mut default_warnings = warnings_containing(&default_route, part);
        explicit_warnings.sort_unstable();
        default_warnings.sort_unstable();
        assert_eq!(explicit_warnings.len(), 2, "{part}: {:?}", explicit.processing_warnings);
        assert_ne!(explicit_warnings[0], explicit_warnings[1]);
        assert_eq!(explicit_warnings, default_warnings);
    }
}

/// The baseline scan renders within the budget the progressive copy is refused under: its in-place
/// decode, drawn by tiny-skia without a pre-resize, needs 77 141 340 of the 83 886 080 bytes. The
/// page is read from that render, so nothing is retried on the embedded image.
#[test]
fn the_baseline_scan_now_renders_within_the_budget_instead_of_being_retried() {
    let document = extract(ORIGINAL_LABEL_SCAN, &config(false, false));
    assert!(document.content.contains("GENERAL NOTES"), "{:?}", document.content);
    for part in [RECOVERY_CLAIM, "rendered blank but contains", "image working budget"] {
        assert!(
            warnings_containing(&document, part).is_empty(),
            "{part}: {:?}",
            document.processing_warnings
        );
    }
    assert!(
        document.ocr_page_failures.is_empty(),
        "{:?}",
        document.ocr_page_failures
    );
}
