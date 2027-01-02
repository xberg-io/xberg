//! Regression tests for explicit OCR orientation and implicit PDF recovery.
//!
//! Tesseract's `DetectOrientationScript` corrupts engine memory in the vendored
//! build (SIGABRT/SIGSEGV, uncatchable), so orientation detection runs on the
//! ONNX PP-LCNet classifier instead. This test drives the tesseract backend with
//! `auto_rotate: true` end-to-end; before the fix the whole test process died
//! with a signal.
//!
//! Set `XBERG_ORIENTATION_TEST_MODEL` to the pinned PP-LCNet ONNX artifact
//! and enable `bundle-tessdata-eng` to run the isolated PDF cases locally.
//! The tests that need it are ignored by default; CI runs them with `--include-ignored`
//! and requires the model with `XBERG_REQUIRE_MODELS=1`.
#![cfg(all(feature = "ocr", any(feature = "auto-rotate", feature = "pdf")))]

#[cfg(feature = "auto-rotate")]
#[tokio::test]
async fn should_extract_with_auto_rotate_without_crashing() {
    let bytes = std::fs::read("../../test_documents/images/balance_sheet_1.png").expect("fixture must exist");
    let config = xberg::ExtractionConfig {
        ocr: Some(xberg::core::config::OcrConfig {
            backend: "tesseract".to_string(),
            language: vec!["eng".to_string()],
            auto_rotate: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = xberg::core::config::ExtractInput {
        kind: xberg::core::config::ExtractInputKind::Bytes,
        bytes: Some(bytes.into()),
        mime_type: Some("image/png".to_string()),
        ..Default::default()
    };

    let result = xberg::extract(input, &config).await.expect("extraction must succeed");
    let text = result.results.first().map(|d| d.content.clone()).unwrap_or_default();
    assert!(
        !text.trim().is_empty(),
        "OCR with auto_rotate must still produce text output"
    );
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
mod helpers;

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const HUB_FOLDER: &str = "hub";
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const OCR_FOLDER: &str = "ocr-models";

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn in_orientation_test_process(case: &str, warm: bool) -> bool {
    in_process_with_model_in(case, warm.then_some(HUB_FOLDER))
}

/// Run `case` in a child process that finds the pinned model only in `model_folder`, or nowhere.
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn in_process_with_model_in(case: &str, model_folder: Option<&str>) -> bool {
    use std::{env, fs, process::Command};

    const MODEL: &str = concat!(
        "models--xberg-io--paddleocr-onnx-models/snapshots/bc5ec866cf0e798e667808dfa51b0ba8ad0dafc8/",
        "v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx"
    );
    const CHILD_CASE: &str = "XBERG_ORIENTATION_TEST_CHILD";
    if env::var(CHILD_CASE).as_deref() == Ok(case) {
        return true;
    }
    let Some(model) = env::var_os("XBERG_ORIENTATION_TEST_MODEL") else {
        return helpers::require_or_skip(
            "XBERG_REQUIRE_MODELS",
            "the PP-LCNet document-orientation model (XBERG_ORIENTATION_TEST_MODEL)",
        );
    };

    let root = tempfile::tempdir().expect("isolated orientation test cache");
    let hub = root.path().join(HUB_FOLDER);
    fs::create_dir(&hub).expect("empty Hugging Face Hub cache");
    if let Some(folder) = model_folder {
        use sha2::{Digest, Sha256};

        let destination = root.path().join(folder).join(MODEL);
        fs::create_dir_all(destination.parent().expect("model cache parent")).expect("model cache directories");
        let bytes = fs::read(model).expect("read the pinned orientation model");
        assert_eq!(
            hex::encode(Sha256::digest(&bytes)),
            "6b742aebce6f0f7f71f747931ac7becfc7c96c51641e14943b291eeb334e7947"
        );
        fs::write(destination, bytes).expect("copy the pinned orientation model into the test cache");
    }

    let tessdata = root.path().join("tessdata");
    fs::create_dir(&tessdata).expect("private Tesseract data directory");
    let english = xberg_tesseract::bundled_eng_traineddata().expect("enable bundle-tessdata-eng for these tests");
    fs::write(tessdata.join("eng.traineddata"), english).expect("seed pinned English data");

    // A fresh process isolates both environment variables and the process-global detector. ~keep
    let mut child = Command::new(env::current_exe().expect("test executable"));
    child
        .args(["--exact", case, "--include-ignored", "--nocapture"])
        .env(CHILD_CASE, case)
        .env("HF_HOME", root.path())
        .env("HF_HUB_CACHE", &hub)
        .env("HF_HUB_OFFLINE", "1")
        .env("TESSDATA_PREFIX", tessdata)
        .env("XBERG_CACHE_DIR", root.path().join("xberg"))
        .env_remove("XBERG_MODEL_PATH")
        .env_remove("XBERG_OCR_MODEL_CACHE_DIR");
    if model_folder == Some(OCR_FOLDER) {
        child
            .env("XBERG_OCR_MODEL_CACHE_DIR", root.path().join(OCR_FOLDER))
            .env("XBERG_OFFLINE", "1")
            .env_remove("HF_HUB_OFFLINE");
    }
    let output = child.output().expect("run isolated orientation test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
        "{case} child exited {}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn rotated_pdf() -> (Vec<u8>, xberg::ExtractionConfig) {
    use xberg::core::config::PageConfig;

    let path = helpers::get_test_file_path("pdf/ocr_test_rotated_90.pdf");
    let bytes = std::fs::read(path).expect("rotated PDF fixture");
    assert!(bytes.starts_with(b"%PDF-"));
    let config = xberg::ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(config.ocr.is_none());
    (bytes, config)
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const TURNED_PAGE_TEXT: &str =
    "Docling bundles PDF document conversion to JSON and Markdown in an easy self contained package";

/// The page was read without being turned. The glyphs that Tesseract makes of sideways text differ
/// between its versions and platforms, but no word of the page is among them.
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn assert_read_as_noise(content: &str) {
    assert!(!content.trim().is_empty(), "the read is kept");
    for word in content.split_whitespace() {
        assert!(
            !TURNED_PAGE_TEXT.split(' ').any(|text| text == word),
            "{word} in {content:?}"
        );
    }
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_recovers_a_low_confidence_rotated_page() {
    if !in_orientation_test_process("implicit_pdf_ocr_recovers_a_low_confidence_rotated_page", true) {
        return;
    }
    use xberg::core::config::{ExtractionConfig, OcrConfig};

    let (bytes, config) = rotated_pdf();

    let extract = |config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(&bytes, "application/pdf", config).expect("PDF OCR succeeds")
    };
    let normalize = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = TURNED_PAGE_TEXT;
    let implicit = extract(&config);
    let explicit = extract(&ExtractionConfig {
        ocr: Some(OcrConfig {
            auto_rotate: Some(true),
            ..Default::default()
        }),
        ..config.clone()
    });
    assert_eq!(normalize(&explicit.content), expected, "cached orientation control");
    let disabled = extract(&ExtractionConfig {
        ocr: Some(OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        }),
        ..config
    });
    assert_read_as_noise(&disabled.content);
    assert!(
        disabled
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("recognition noise"))
    );

    let pages = &implicit.pages;
    assert_eq!(pages.len(), 1);
    assert!(pages[0].ocr_confidence.is_some(), "Tesseract must have run");
    assert_eq!(normalize(&implicit.content), expected, "implicit rotated PDF OCR");
    assert_eq!(normalize(&pages[0].content), expected);
    assert!(
        implicit
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "ocr"),
        "{:?}",
        implicit.processing_warnings
    );
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_keeps_its_original_warning_when_no_orientation_model_is_available() {
    if !in_orientation_test_process(
        "implicit_pdf_ocr_keeps_its_original_warning_when_no_orientation_model_is_available",
        false,
    ) {
        return;
    }
    use xberg::core::config::{ExtractionConfig, OcrConfig};

    let (bytes, config) = rotated_pdf();
    let extract = |config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(&bytes, "application/pdf", config).expect("PDF OCR succeeds")
    };
    let implicit = extract(&config);
    let disabled = extract(&ExtractionConfig {
        ocr: Some(OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        }),
        ..config
    });
    assert_eq!(implicit.content, disabled.content);
    assert_read_as_noise(&implicit.content);
    let warnings = |doc: &xberg::ExtractedDocument| {
        doc.processing_warnings
            .iter()
            .map(|w| (w.source.clone(), w.message.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(warnings(&implicit), warnings(&disabled));
    assert!(
        implicit
            .processing_warnings
            .iter()
            .any(|w| w.message.contains("recognition noise"))
    );
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_upright_pdf_ocr_preserves_text_confidence_and_geometry() {
    if !in_orientation_test_process("implicit_upright_pdf_ocr_preserves_text_confidence_and_geometry", true) {
        return;
    }
    use xberg::core::config::{ExtractionConfig, OcrConfig, PageConfig};

    let bytes = std::fs::read(helpers::get_test_file_path("pdf/ocr_test.pdf")).expect("upright PDF fixture");
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        output_format: xberg::OutputFormat::Plain,
        include_document_structure: true,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let extract = |config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(&bytes, "application/pdf", config).expect("PDF OCR succeeds")
    };
    let implicit = extract(&config);
    let disabled = extract(&ExtractionConfig {
        ocr: Some(OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        }),
        ..config
    });
    let expected = "Docling bundles PDF document conversion to JSON and Markdown in an easy self contained package";
    assert_eq!(
        implicit.content.split_whitespace().collect::<Vec<_>>().join(" "),
        expected
    );
    assert_eq!(implicit.content, disabled.content);
    assert!(implicit.processing_warnings.is_empty());
    let implicit_pages = &implicit.pages;
    let disabled_pages = &disabled.pages;
    assert_eq!(implicit_pages.len(), 1);
    assert_eq!(implicit_pages[0].content, disabled_pages[0].content);
    let confidence = |page: &xberg::types::PageContent| {
        page.ocr_confidence
            .as_ref()
            .and_then(|confidence| confidence.score)
            .expect("actual OCR page confidence")
    };
    assert_eq!(confidence(&implicit_pages[0]), confidence(&disabled_pages[0]));

    let implicit_structure = implicit.document.as_ref().expect("implicit OCR structure");
    let disabled_structure = disabled.document.as_ref().expect("explicit OCR structure");
    assert_eq!(
        implicit_structure
            .nodes
            .iter()
            .filter(|node| node.bbox.is_some())
            .count(),
        3
    );
    assert_eq!(
        serde_json::to_value(implicit_structure).expect("implicit geometry"),
        serde_json::to_value(disabled_structure).expect("explicit geometry")
    );
}

#[cfg(all(feature = "pdf", feature = "auto-rotate-tract"))]
const SCAN_270_SENTENCE: &str =
    "Docling bundles PDF document conversion to JSON and Markdown in an easy self contained package";

#[cfg(all(feature = "pdf", feature = "auto-rotate-tract"))]
fn scan_270_text(ocr: Option<xberg::OcrConfig>) -> String {
    let path = helpers::get_test_file_path("pdf/ocr_test_rotated_270.pdf");
    let bytes = std::fs::read(path).expect("rotated PDF fixture");
    let config = xberg::ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        ocr,
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config)
        .expect("PDF OCR succeeds")
        .content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Without `quality` there is no second read in automatic page segmentation, so only the retry with
/// the orientation model can recover this scan. ~keep
#[cfg(all(feature = "pdf", feature = "auto-rotate-tract", not(feature = "quality")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_recovers_the_empty_270_degree_scan() {
    if !in_orientation_test_process("implicit_pdf_ocr_recovers_the_empty_270_degree_scan", true) {
        return;
    }
    assert_eq!(
        scan_270_text(Some(xberg::OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        })),
        "",
        "explicit orientation opt-out"
    );
    let implicit = scan_270_text(None);
    assert_eq!(
        scan_270_text(Some(xberg::OcrConfig {
            auto_rotate: Some(true),
            ..Default::default()
        })),
        SCAN_270_SENTENCE,
        "explicit cached orientation control"
    );
    assert_eq!(implicit, SCAN_270_SENTENCE, "implicit cached orientation recovery");
}

/// Without `quality` there is no second read in automatic page segmentation, so only the retry with
/// the orientation model can recover this scan. ~keep
#[cfg(all(feature = "pdf", feature = "auto-rotate-tract", not(feature = "quality")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_keeps_the_270_degree_scan_empty_without_a_cached_model() {
    if !in_orientation_test_process(
        "implicit_pdf_ocr_keeps_the_270_degree_scan_empty_without_a_cached_model",
        false,
    ) {
        return;
    }
    assert_eq!(scan_270_text(None), "");
}

/// With `quality` a poor scan is read again in automatic page segmentation, which reads turned
/// lines without the orientation model. `auto_rotate: false` never turns the page, so its text
/// comes from the second read alone. ~keep
#[cfg(all(feature = "pdf", feature = "auto-rotate-tract", feature = "quality"))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_reads_the_270_degree_scan_a_second_time_without_a_cached_model() {
    if !in_orientation_test_process(
        "implicit_pdf_ocr_reads_the_270_degree_scan_a_second_time_without_a_cached_model",
        false,
    ) {
        return;
    }
    assert_eq!(
        scan_270_text(Some(xberg::OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        })),
        SCAN_270_SENTENCE,
        "second read after the explicit orientation opt-out"
    );
    assert_eq!(scan_270_text(None), SCAN_270_SENTENCE, "implicit second read");
}

/// A cached model does not cost the implicit read the text of its second read, and an explicit
/// `auto_rotate: true` reads the same sentence. ~keep
#[cfg(all(feature = "pdf", feature = "auto-rotate-tract", feature = "quality"))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_keeps_the_270_degree_scan_whole_with_a_cached_model() {
    if !in_orientation_test_process(
        "implicit_pdf_ocr_keeps_the_270_degree_scan_whole_with_a_cached_model",
        true,
    ) {
        return;
    }
    assert_eq!(
        scan_270_text(Some(xberg::OcrConfig {
            auto_rotate: Some(true),
            ..Default::default()
        })),
        SCAN_270_SENTENCE,
        "explicit cached orientation control"
    );
    assert_eq!(
        scan_270_text(None),
        SCAN_270_SENTENCE,
        "implicit read with a cached model"
    );
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const LEASE: &str = "pdf/evalmatch/scanned_lease_rotated_180.pdf";
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const LEASE_LINES: [&str; 8] = [
    "Landlord: Brazos Industrial Partners LP, Austin TX",
    "Tenant: Lone Star Cold Chain Logistics LLC",
    "Premises: Building C, Suite 400 (18,500 Rentable Sq Ft)",
    "Lease Term: 60 Months commencing January 1, 2027",
    "SECTION 3. BASE RENT SCHEDULE",
    "Year 1 Monthly Base Rent: $14,250.00 due on the",
    "Annual Escalation: 3.25 percent fixed on each anniversary.",
    "Security Deposit Held: $28,500.00 (2 months base rent).",
];

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn extract_lease() -> xberg::ExtractedDocument {
    let bytes = std::fs::read(helpers::get_test_file_path(LEASE)).expect("read the corpus scan");
    let config = xberg::ExtractionConfig {
        use_cache: false,
        output_format: xberg::OutputFormat::Markdown,
        ..Default::default()
    };
    helpers::extract_bytes_document_blocking(&bytes, "application/pdf", &config).expect("PDF OCR succeeds")
}

/// Each line of the lease is whole on one line of the text, in the order of the upright page.
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn assert_lease_lines_in_order(document: &xberg::ExtractedDocument) {
    let normalize = |text: &str| {
        text.replace('\\', "")
            .replace('|', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let text = document.content.lines().map(normalize).collect::<Vec<_>>().join("\n");
    let mut from = 0;
    for line in LEASE_LINES.map(normalize) {
        let at = text[from..].find(&line).unwrap_or_else(|| {
            panic!(
                "{line:?} is not whole on one line after byte {from}:\n{}",
                document.content
            )
        });
        from += at + line.len();
    }
}

/// An upside-down letter-spaced scan: the orientation retry reads it turned, the read is re-read
/// as one column like an upright one, and the paragraphs and Markdown structure are built where
/// the text reads upright, so no row comes out right to left and no block bottom to top.
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_reads_the_upside_down_lease_whole_and_in_order() {
    if helpers::skip_if_missing(LEASE)
        || !in_orientation_test_process("implicit_pdf_ocr_reads_the_upside_down_lease_whole_and_in_order", true)
    {
        return;
    }
    let document = extract_lease();
    assert!(document.metadata.ocr_used);
    assert_eq!(
        document.metadata.additional["psm"], "4",
        "the split sparse read of the turned page must be replaced by the single-column read"
    );
    assert!(
        document
            .content
            .lines()
            .any(|line| line.trim() == "## SECTION 3. BASE RENT SCHEDULE"),
        "the section heading must survive the upright structure pass:\n{}",
        document.content
    );
    assert_lease_lines_in_order(&document);
}

/// The model is only in the folder that `XBERG_OCR_MODEL_CACHE_DIR` names and the Hugging Face cache is
/// empty: the offline run still turns the page, and the doctor reports the model as present (#6254).
#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_reads_the_upside_down_lease_offline_with_the_model_in_the_ocr_folder() {
    if helpers::skip_if_missing(LEASE)
        || !in_process_with_model_in(
            "implicit_pdf_ocr_reads_the_upside_down_lease_offline_with_the_model_in_the_ocr_folder",
            Some(OCR_FOLDER),
        )
    {
        return;
    }
    assert_lease_lines_in_order(&extract_lease());

    let report = xberg::doctor(&xberg::ExtractionConfig {
        ocr: Some(xberg::OcrConfig {
            backend: "tesseract".to_string(),
            auto_rotate: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    });
    let orientation = report
        .checks
        .iter()
        .find(|check| check.name == "models.orientation")
        .expect("the doctor checks the orientation model");
    assert_eq!(orientation.status, xberg::ProbeStatus::Pass, "{}", orientation.message);
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_pdf_ocr_recovers_the_complete_rotated_table() {
    if !in_orientation_test_process("implicit_pdf_ocr_recovers_the_complete_rotated_table", true) {
        return;
    }
    use xberg::core::config::{ExtractionConfig, OcrConfig};

    let bytes = include_bytes!("fixtures/ocr/rotated_financial_table.pdf");
    let config = ExtractionConfig {
        use_cache: false,
        output_format: xberg::OutputFormat::Plain,
        ..Default::default()
    };
    let extract = |config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(bytes, "application/pdf", config).expect("table PDF OCR succeeds")
    };
    assert_recovered_financial_table(&extract(&config));

    let disabled = extract(&ExtractionConfig {
        ocr: Some(OcrConfig {
            auto_rotate: Some(false),
            ..Default::default()
        }),
        ..config
    });
    assert!(disabled.tables.is_empty());
    assert!(disabled.content.split_whitespace().count() < FINANCIAL_TABLE_WORDS);
    assert!(
        disabled
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("recognition noise"))
    );
}

#[cfg(all(feature = "pdf", feature = "layout-detection", feature = "auto-rotate"))]
#[test]
#[ignore = "requires pinned PP-LCNet, RT-DETR, and TATR model files"]
fn forced_layout_ocr_recovers_the_complete_rotated_financial_table() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use xberg::types::ExtractionMethod;
    use xberg::{LayoutDetectionConfig, LayoutStrategy, OutputFormat};

    struct LayoutAcquisition(Arc<AtomicBool>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for LayoutAcquisition {
        fn on_event(&self, event: &tracing::Event<'_>, _context: Context<'_, S>) {
            if event.metadata().fields().field("layout_model").is_some() {
                self.0.store(true, Ordering::Relaxed);
            }
        }
    }

    let layout_acquired = Arc::new(AtomicBool::new(false));
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(LayoutAcquisition(Arc::clone(&layout_acquired))),
    )
    .expect("install the layout route observer");

    let bytes = include_bytes!("fixtures/ocr/rotated_financial_table.pdf");
    let config = xberg::ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        use_cache: false,
        output_format: OutputFormat::Markdown,
        layout: Some(LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            acceleration: Some(xberg::AccelerationConfig {
                provider: xberg::ExecutionProviderType::Cpu,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut document = helpers::extract_bytes_document_blocking(bytes, "application/pdf", &config)
        .expect("forced layout OCR of the financial scan");
    assert!(
        layout_acquired.load(Ordering::Relaxed),
        "layout engine was never acquired"
    );
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(
        document.processing_warnings.iter().all(|warning| !matches!(
            warning.source.as_ref(),
            "layout" | "layout-ocr" | "pdf_tables" | "image_tables"
        )),
        "layout or table inference fell back: {:?}",
        document.processing_warnings
    );
    assert_eq!(
        document.tables.len(),
        1,
        "expected one financial table, got OCR text {:?}",
        document.content
    );
    // Layout detection refuses plain output, so take the words out of the Markdown rows.
    document.content = document
        .content
        .lines()
        .filter(|line| line.chars().any(|c| !matches!(c, '|' | '-' | ' ')))
        .map(|line| line.replace('|', " "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_recovered_financial_table(&document);

    let disabled = helpers::extract_bytes_document_blocking(
        bytes,
        "application/pdf",
        &xberg::ExtractionConfig {
            ocr: Some(xberg::OcrConfig {
                auto_rotate: Some(false),
                ..Default::default()
            }),
            ..config
        },
    )
    .expect("forced layout OCR with orientation recovery disabled");
    assert_eq!(disabled.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(
        disabled.tables.is_empty(),
        "explicit orientation opt-out must be honored"
    );
}

#[cfg(all(
    paddle_ocr,
    feature = "pdf",
    any(feature = "auto-rotate", feature = "auto-rotate-tract")
))]
#[test]
#[ignore = "needs the orientation model"]
fn implicit_detached_pdf_ocr_scales_recovered_table_to_page() {
    if !in_orientation_test_process("implicit_detached_pdf_ocr_scales_recovered_table_to_page", true) {
        return;
    }
    use xberg::ExtractionConfig;
    use xberg::core::config::{ImageExtractionConfig, PageConfig};

    let rotated = include_bytes!("fixtures/ocr/rotated_financial_table.pdf");
    let mixed = prepend_native_page(rotated);
    let config = ExtractionConfig {
        use_cache: false,
        output_format: xberg::OutputFormat::Plain,
        images: Some(ImageExtractionConfig {
            target_dpi: Some(150),
            auto_adjust_dpi: Some(false),
            extract_images: false,
            ..Default::default()
        }),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let extract = |bytes: &[u8], config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(bytes, "application/pdf", config).expect("extract PDF")
    };
    let native = extract(
        &mixed,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..config.clone()
        },
    );
    let whole = extract(
        rotated,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Force,
            ..config.clone()
        },
    );
    let detached = extract(
        &mixed,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::ForcePages { pages: vec![2] },
            ..config
        },
    );

    assert_detached_table(&native, &whole, &detached);
}

#[cfg(all(
    paddle_ocr,
    feature = "pdf",
    any(feature = "auto-rotate", feature = "auto-rotate-tract")
))]
fn assert_detached_table(
    native: &xberg::ExtractedDocument,
    whole: &xberg::ExtractedDocument,
    detached: &xberg::ExtractedDocument,
) {
    use xberg::types::ExtractionMethod;

    let [native_page, raster_page] = native.pages.as_slice() else {
        panic!("two native views")
    };
    let [kept, recovered] = detached.pages.as_slice() else {
        panic!("two mixed pages")
    };
    assert!(native_page.content.contains("The archive register"));
    assert!(raster_page.content.trim().is_empty());
    assert_eq!(kept.content, native_page.content);
    assert_eq!((kept.page_number, recovered.page_number), (1, 2));
    assert_eq!(detached.extraction_method, Some(ExtractionMethod::Mixed));
    let preprocessing = recovered.image_preprocessing.as_ref().expect("detached OCR dimensions");
    let raster = &preprocessing.original_dimensions;
    let processed = preprocessing
        .new_dimensions
        .as_ref()
        .expect("OCR must resize the raster");
    assert_eq!((raster.width, raster.height), (1650, 1276));
    assert_eq!((processed.width, processed.height), (3300, 2552));
    let [direct] = whole.tables.as_slice() else {
        panic!("one whole-page OCR table")
    };
    let [table] = detached.tables.as_slice() else {
        panic!("one detached OCR table")
    };
    assert_eq!(table.page_number, 2);
    assert_eq!(table.cells.len(), 48);
    assert!(table.cells.iter().all(|row| row.len() == 8));
    assert_eq!(table.cells, direct.cells);
    assert_eq!(xberg::table_to_markdown(table), xberg::table_to_markdown(direct));
    // Plain output renders the recovered table as plain rows, not Markdown (#2903). ~keep
    let plain_rows = table
        .cells
        .iter()
        .map(|row| row.join(" "))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(recovered.content.trim(), plain_rows);
    assert_eq!(
        table
            .cells
            .iter()
            .flatten()
            .map(|cell| cell.split_whitespace().count())
            .sum::<usize>(),
        FINANCIAL_TABLE_WORDS
    );
    assert_rotated_table_box(table.bounding_box.as_ref().expect("detached table geometry"));
}

#[cfg(all(
    paddle_ocr,
    feature = "pdf",
    any(feature = "auto-rotate", feature = "auto-rotate-tract")
))]
fn prepend_native_page(rotated: &[u8]) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::load_mem(rotated).unwrap();
    assert_eq!(document.get_pages().len(), 1);
    let pages = document
        .catalog()
        .unwrap()
        .get(b"Pages")
        .unwrap()
        .as_reference()
        .unwrap();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let mut text = String::from("BT /F1 12 Tf 50 720 Td 36 TL ");
    for _ in 0..8 {
        text.push_str("(The archive register contains original native material.) Tj T* ");
    }
    text.push_str("ET");
    let contents = document.add_object(Stream::new(dictionary! {}, text.into_bytes()));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => contents,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    let page_tree = document.get_object_mut(pages).unwrap().as_dict_mut().unwrap();
    page_tree
        .get_mut(b"Kids")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .insert(0, Object::Reference(page));
    page_tree.set("Count", 2);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
const FINANCIAL_TABLE_WORDS: usize = 480;

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn assert_recovered_financial_table(recovered: &xberg::ExtractedDocument) {
    let [table] = recovered.tables.as_slice() else {
        panic!("expected one table after cached orientation recovery");
    };
    // The snapshot captures the known OCR reading of the synthetic table, including OCR substitutions.
    // 5.5.5 reads `2,/28`, `77,82` and `15,274` where 5.5.4 read `2,128`, `77,182` and `75,274`. ~keep
    let expected: Vec<Vec<_>> = include_str!("fixtures/ocr/rotated_financial_table.tsv")
        .lines()
        .map(|row| row.split('\t').collect())
        .collect();
    assert_eq!(expected.len(), 48);
    assert!(expected.iter().all(|row| row.len() == 8));
    assert_eq!(table.cells, expected, "ordered table cells");
    assert_eq!(table.page_number, 1);
    let words: Vec<_> = expected
        .iter()
        .flatten()
        .flat_map(|cell| cell.split_whitespace())
        .collect();
    assert_eq!(words.len(), FINANCIAL_TABLE_WORDS);
    assert_eq!(recovered.content.split_whitespace().collect::<Vec<_>>(), words);
    assert!(recovered.processing_warnings.is_empty());
    assert!(
        recovered.ocr_elements.is_empty(),
        "internal OCR evidence must stay private"
    );
    assert_rotated_table_box(table.bounding_box.as_ref().expect("table geometry"));
}

#[cfg(all(feature = "pdf", any(feature = "auto-rotate", feature = "auto-rotate-tract")))]
fn assert_rotated_table_box(bounds: &xberg::types::BoundingBox) {
    assert!(0.0 <= bounds.x0 && bounds.x0 < bounds.x1 && bounds.x1 <= 792.0);
    assert!(0.0 <= bounds.y0 && bounds.y0 < bounds.y1 && bounds.y1 <= 612.48);
    for (actual, ink) in [
        (bounds.x0, 31.20),
        (bounds.y0, 29.28),
        (bounds.x1, 737.76),
        (bounds.y1, 568.80),
    ] {
        assert!(
            (actual - ink).abs() <= 10.0,
            "{actual} must bound the drawn table near {ink}"
        );
    }
}
