#![cfg(all(feature = "pdf", feature = "ocr"))]

mod helpers;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lopdf::{Document, Object, Stream, dictionary};
use xberg::ExtractedDocument;
use xberg::core::config::{ExtractionConfig, OcrConfig, OcrQualityThresholds};
use xberg::extractors::security::SecurityLimits;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};

const BACKEND: &str = "budget-diagnostic-test";
const EMPTY_WARNING: &str = "Page 1 yielded no usable OCR text after retries; the raster budget reduced rendering \
    from 150 to 25 DPI. Increase security_limits.max_content_size or split/crop the page and retry. \
    A blank page can also produce no text.";

#[derive(Clone, Copy)]
enum Payload {
    None,
    Table,
    Formula,
}

const RECOVERED_FORMULA: &str = "x^2 + y^2";

struct FixedBackend {
    name: &'static str,
    text: &'static str,
    embedded_only: bool,
    payload: Payload,
    observed_widths: Option<Arc<Mutex<Vec<u32>>>>,
}

impl Plugin for FixedBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> xberg::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> xberg::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl OcrBackend for FixedBackend {
    async fn process_image(&self, bytes: &[u8], _config: &OcrConfig) -> xberg::Result<ExtractedDocument> {
        let mut result = ExtractedDocument::default();
        let embedded = bytes.get(16..20).is_some_and(|width| width == 30u32.to_be_bytes());
        if let Some(widths) = &self.observed_widths {
            widths
                .lock()
                .unwrap()
                .push(u32::from_be_bytes(bytes[16..20].try_into().unwrap()));
        }
        if !self.embedded_only || embedded {
            result.content = self.text.to_owned();
            if matches!(self.payload, Payload::Table) {
                result.tables.push(xberg::types::Table {
                    cells: vec![vec!["Item".to_owned(), "Amount".to_owned()]],
                    markdown: "| Item | Amount |\n| --- | --- |\n".to_owned(),
                    ..Default::default()
                });
            } else if matches!(self.payload, Payload::Formula) {
                result.formulas.push(xberg::types::Formula {
                    latex: RECOVERED_FORMULA.to_owned(),
                    bbox: None,
                    page: None,
                });
            }
        }
        Ok(result)
    }
    fn supports_language(&self, _language: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

fn blank_pdf(embedded: bool) -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let pages = pdf.new_object_id();
    let mut resources = dictionary! {};
    if embedded {
        let raster = pdf.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 30, "Height" => 40,
                "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
            },
            vec![160u8; 30 * 40],
        ));
        resources.set("XObject", dictionary! { "Scan" => raster });
    }
    let content = if embedded {
        b"q 720 0 0 720 0 0 cm /Scan Do Q\n".to_vec()
    } else {
        Vec::new()
    };
    let stream = pdf.add_object(Stream::new(dictionary! {}, content));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => stream, "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 720.into(), 720.into()],
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
        }),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

fn extract(text: &'static str, mixed: bool, budget: usize) -> ExtractedDocument {
    extract_case(text, mixed, budget, false, false)
}

fn extract_case(text: &'static str, mixed: bool, budget: usize, pipeline: bool, embedded: bool) -> ExtractedDocument {
    extract_with_payload(text, mixed, budget, pipeline, embedded, Payload::None)
}

fn extract_with_payload(
    text: &'static str,
    mixed: bool,
    budget: usize,
    pipeline: bool,
    embedded: bool,
    payload: Payload,
) -> ExtractedDocument {
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            pipeline: pipeline.then(|| {
                serde_json::from_value(serde_json::json!({
                    "stages": [
                        { "backend": BACKEND, "priority": 100 },
                        { "backend": "budget-diagnostic-second", "priority": 50 }
                    ]
                }))
                .expect("valid two-stage pipeline with production defaults")
            }),
            ..Default::default()
        }),
        ocr_mode: if mixed {
            xberg::OcrMode::ForcePages { pages: vec![1] }
        } else {
            xberg::OcrMode::Force
        },
        security_limits: Some(SecurityLimits {
            max_content_size: budget,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    register_ocr_backend(Arc::new(FixedBackend {
        name: BACKEND,
        text: if pipeline { "" } else { text },
        embedded_only: embedded,
        payload: if pipeline { Payload::None } else { payload },
        observed_widths: None,
    }))
    .unwrap();
    register_ocr_backend(Arc::new(FixedBackend {
        name: "budget-diagnostic-second",
        text,
        embedded_only: false,
        payload,
        observed_widths: None,
    }))
    .unwrap();
    let result = helpers::extract_bytes_document_blocking(&blank_pdf(embedded), "application/pdf", &config);
    unregister_ocr_backend(BACKEND).unwrap();
    unregister_ocr_backend("budget-diagnostic-second").unwrap();
    result.unwrap()
}

#[test]
#[serial_test::serial]
fn budget_clamped_empty_full_and_mixed_pages_report_exact_dpi() {
    for mixed in [false, true] {
        for pipeline in [false, true] {
            let result = extract_case("", mixed, 1024 * 1024, pipeline, false);
            let warnings: Vec<_> = result
                .processing_warnings
                .iter()
                .filter(|warning| warning.source == "ocr_raster_budget")
                .map(|warning| warning.message.as_ref())
                .collect();
            assert_eq!(warnings, [EMPTY_WARNING], "mixed={mixed}");
        }
    }
}

#[test]
#[serial_test::serial]
fn retained_noise_reports_budget_warning_only_when_rendering_was_clamped() {
    const NOISE: &str = "x y z a b c d e f g h i j k l m n o p q r s t u";
    for mixed in [false, true] {
        for pipeline in [false, true] {
            for budget_mib in [1, 100] {
                let result = extract_case(NOISE, mixed, budget_mib * 1024 * 1024, pipeline, false);
                assert!(
                    result.processing_warnings.iter().any(|warning| {
                        warning.source == "ocr" && warning.message.contains("its text was retained")
                    }),
                    "must reach the non-discarding noise verdict: mixed={mixed}, pipeline={pipeline}"
                );
                let warnings: Vec<_> = result
                    .processing_warnings
                    .iter()
                    .filter(|warning| warning.source == "ocr_raster_budget")
                    .map(|warning| warning.message.as_ref())
                    .collect();
                let expected = if budget_mib == 1 { &[EMPTY_WARNING][..] } else { &[] };
                assert_eq!(
                    warnings, expected,
                    "mixed={mixed}, pipeline={pipeline}, budget={budget_mib}"
                );
            }
        }
    }
}

#[test]
#[serial_test::serial]
fn retained_table_keeps_noisy_budget_clamped_page_quiet() {
    const NOISY_TEXT: &str =
        "The readable heading shows the quarterly report x y z a b c d e f g h i j k l m n o p q r s t u";
    for mixed in [false, true] {
        for pipeline in [false, true] {
            let result = extract_with_payload(NOISY_TEXT, mixed, 1024 * 1024, pipeline, false, Payload::Table);
            assert_eq!(result.tables.len(), 1, "mixed={mixed}, pipeline={pipeline}");
            assert!(
                result
                    .processing_warnings
                    .iter()
                    .any(|warning| { warning.source == "ocr" && warning.message.contains("its text was retained") })
            );
            assert!(
                result
                    .processing_warnings
                    .iter()
                    .all(|warning| warning.source != "ocr_raster_budget"),
                "mixed={mixed}, pipeline={pipeline}: {:?}",
                result.processing_warnings
            );
        }
    }
}

#[test]
#[serial_test::serial]
fn budget_clamped_readable_pages_and_unclamped_empty_pages_have_no_empty_diagnostic() {
    for mixed in [false, true] {
        for (text, budget) in [
            ("The quarterly report contains useful readable text.", 1024 * 1024),
            ("", 100 * 1024 * 1024),
        ] {
            let result = extract(text, mixed, budget);
            assert_eq!(
                result
                    .processing_warnings
                    .iter()
                    .filter(|warning| warning.source == "ocr_raster_budget")
                    .count(),
                0,
                "mixed={mixed}, text={text}"
            );
        }
    }
}

#[test]
#[serial_test::serial]
fn successful_embedded_retry_and_later_pipeline_stage_remove_empty_diagnostic() {
    const RECOVERED: &str = "The quarterly report contains useful readable text.";
    for mixed in [false, true] {
        for (pipeline, embedded) in [(true, false), (false, true)] {
            let result = extract_case(RECOVERED, mixed, 1024 * 1024, pipeline, embedded);
            assert!(
                result.content.contains(RECOVERED),
                "mixed={mixed}, pipeline={pipeline}: {:?}",
                result.content
            );
            assert_eq!(
                result
                    .processing_warnings
                    .iter()
                    .filter(|warning| warning.source == "ocr_raster_budget")
                    .count(),
                0,
                "mixed={mixed}, pipeline={pipeline}"
            );
        }
    }
}

fn extract_recorded_retry(text: &'static str, payload: Payload) -> (ExtractedDocument, Vec<u32>) {
    let widths = Arc::new(Mutex::new(Vec::new()));
    register_ocr_backend(Arc::new(FixedBackend {
        name: BACKEND,
        text,
        embedded_only: true,
        payload,
        observed_widths: Some(widths.clone()),
    }))
    .unwrap();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: true,
                min_words_for_ocr_output_check: 5,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ocr_mode: xberg::OcrMode::Force,
        ocr_embedded_images: Some(false),
        security_limits: Some(SecurityLimits {
            max_content_size: 1024 * 1024,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let result = helpers::extract_bytes_document_blocking(&blank_pdf(true), "application/pdf", &config);
    unregister_ocr_backend(BACKEND).unwrap();
    let observed = widths.lock().unwrap().clone();
    (result.unwrap(), observed)
}

#[test]
#[serial_test::serial]
fn discarded_embedded_retry_text_still_reports_final_empty_budget_read() {
    let (result, widths) = extract_recorded_retry("x y z x y z x y z x y z", Payload::None);
    assert_eq!(widths, [250, 30], "both real page and embedded-image renders reach OCR");
    assert!(
        result.content.trim().is_empty(),
        "noise was discarded: {:?}",
        result.content
    );
    let warnings: Vec<_> = result
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "ocr_raster_budget")
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(warnings, [EMPTY_WARNING]);
}

#[test]
#[serial_test::serial]
fn retained_table_only_retry_has_no_empty_budget_diagnostic() {
    let (result, widths) = extract_recorded_retry("", Payload::Table);
    assert_eq!(widths, [250, 30]);
    assert_eq!(result.tables.len(), 1, "the final result retains the table");
    assert_eq!(result.tables[0].cells, [vec!["Item", "Amount"]]);
    assert_eq!(
        result
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "ocr_raster_budget")
            .count(),
        0
    );
}

#[test]
#[serial_test::serial]
fn retained_formula_only_retry_has_no_empty_budget_diagnostic() {
    let (result, widths) = extract_recorded_retry("", Payload::Formula);
    assert_eq!(widths, [250, 30], "the formula comes only from the embedded retry");
    assert!(result.content.trim().is_empty(), "{:?}", result.content);
    assert!(result.tables.is_empty());
    assert_eq!(result.formulas.len(), 1);
    assert_eq!(result.formulas[0].page, Some(1));
    assert_eq!(result.formulas[0].latex, RECOVERED_FORMULA);
    assert!(
        result
            .processing_warnings
            .iter()
            .all(|warning| warning.source != "ocr_raster_budget"),
        "{:?}",
        result.processing_warnings
    );
}
