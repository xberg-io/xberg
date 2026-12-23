//! A sparse-body page whose OCR read adds words but lacks a native line keeps the read and gains that line.

use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;

const BACKEND: &str = "sparse-body-merge-backend";
const PAGE: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
static PAGE_BYTES: bytes::Bytes = bytes::Bytes::from_static(PAGE);
/// A scan under an invisible numeric layer: the hidden-layer probe selects its page.
const SCAN: &[u8] =
    include_bytes!("../../../../../tests/fixtures/ocr/hidden_layer_ccitt_2694/four-page-junk-layer.pdf");
static SCAN_BYTES: bytes::Bytes = bytes::Bytes::from_static(SCAN);
/// Reads every page as the same fixed text.
struct FixedRead(&'static str);
/// Reads every page as the fixed text plus a one-cell table.
struct TableRead(&'static str);

impl Plugin for FixedRead {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for FixedRead {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        Ok(crate::ExtractedDocument {
            content: self.0.to_owned(),
            ..Default::default()
        })
    }
}

impl Plugin for TableRead {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for TableRead {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        Ok(crate::ExtractedDocument {
            content: self.0.to_owned(),
            tables: vec![std::sync::Arc::new(crate::types::Table {
                cells: vec![
                    vec!["Item".to_owned(), "Qty".to_owned()],
                    vec!["Bolt".to_owned(), "12".to_owned()],
                ],
                page_number: 1,
                ..Default::default()
            })],
            ..Default::default()
        })
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// The selected-page route of page 1 with `native` as its text layer, read as `read`, listed in `preserve`.
async fn page(native: &str, read: &'static str, preserve: &[u32]) -> String {
    page_with(native, read, preserve, false).await
}

/// As `page`; with `probe` the read comes from the hidden-layer probe backend.
async fn page_with(native: &str, read: &'static str, preserve: &[u32], probe: bool) -> String {
    register_ocr_backend(Arc::new(FixedRead(read))).unwrap();
    let _guard = BackendGuard;
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: native.len(),
        page_number: 1,
    }];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let run = extract_mixed_ocr_native_with_layout_inputs(
        native,
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: preserve,
            native_script: &[],
            band_kept: &[],
            textless: &[],
            native_layers: None,
            hidden_layer_backend: probe.then(|| Arc::new(FixedRead(read)) as Arc<dyn OcrBackend>),
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        if probe { &SCAN_BYTES } else { &PAGE_BYTES },
        &config,
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    run.output.0
}

const READ: &str = "Sheet title\nThe committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";

#[tokio::test]
#[serial_test::serial]
async fn a_read_that_lacks_a_native_line_keeps_the_read_and_gains_the_line() {
    let text = page("Sheet title\nDrawing number B12", READ, &[1]).await;
    assert!(text.contains("committee met"), "the read is kept: {text:?}");
    assert!(
        text.contains("Drawing number B12"),
        "the missing native line is added: {text:?}"
    );
    assert_eq!(
        text.matches("Sheet title").count(),
        1,
        "a line the read holds is not added again: {text:?}"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn a_read_that_holds_every_native_line_is_unchanged() {
    let text = page("Sheet title", READ, &[1]).await;
    assert_eq!(text.trim(), READ, "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_read_that_adds_no_word_leaves_the_native_page() {
    let text = page("Sheet title\nDrawing number B12", "Sheet title", &[1]).await;
    assert!(text.contains("Drawing number B12"), "{text:?}");
    assert!(!text.contains("committee"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_page_that_is_not_listed_takes_the_read_without_the_native_line() {
    let text = page("Sheet title\nDrawing number B12", READ, &[]).await;
    assert!(text.contains("committee met"), "{text:?}");
    assert!(!text.contains("Drawing number B12"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_hidden_layer_probe_never_keeps_a_read_beside_the_native_page() {
    let layer = "Sheet title\n4471 9902 3318 7750 2016 5583";
    let text = page_with(layer, READ, &[], true).await;
    assert!(!text.contains("committee"), "the probe read is not merged: {text:?}");
    assert!(text.contains("4471 9902 3318"), "{text:?}");
}

#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
#[test]
#[serial_test::serial]
fn prepared_layout_inputs_keep_formula_recognition_on_a_retained_band_read() {
    crate::extractors::pdf::ocr::run_on_ocr_test_stack(32 * 1024 * 1024, || async {
        use crate::core::config::LayoutDetectionConfig;
        use crate::core::config::layout::FormulaModel;
        use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

        const FORMULA_BACKEND: &str = "prepared-formula-band-backend";

        struct FormulaRead;

        impl Plugin for FormulaRead {
            fn name(&self) -> &str {
                FORMULA_BACKEND
            }
            fn version(&self) -> String {
                "1.0.0".to_owned()
            }
            fn initialize(&self) -> crate::Result<()> {
                Ok(())
            }
            fn shutdown(&self) -> crate::Result<()> {
                Ok(())
            }
        }

        #[async_trait::async_trait]
        impl OcrBackend for FormulaRead {
            fn backend_type(&self) -> OcrBackendType {
                OcrBackendType::Custom
            }
            fn supports_language(&self, _: &str) -> bool {
                true
            }
            async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
                Ok(crate::ExtractedDocument {
                    content: "Sheet title\nOCR body line".to_owned(),
                    ..Default::default()
                })
            }
        }

        struct FormulaBackendGuard;
        impl Drop for FormulaBackendGuard {
            fn drop(&mut self) {
                let _ = unregister_ocr_backend(FORMULA_BACKEND);
            }
        }

        register_ocr_backend(Arc::new(FormulaRead)).unwrap();
        let _guard = FormulaBackendGuard;
        let limits = crate::extractors::security::SecurityLimits {
            max_content_size: 1024 * 1024,
            ..Default::default()
        };
        let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(720.0, 720.0);
        let document = xberg_native_pdf::PdfDocument::from_bytes(pdf.clone()).unwrap();
        let (rendered, _) = crate::pdf::render::render_pdf_ocr_page_with_dpi(&document, 0, None, &limits).unwrap();
        let image =
            crate::extraction::image_decode::decode_standard_image_with_security_limits(&rendered.data, &limits)
                .unwrap();
        let prepared = (
            vec![image],
            vec![DetectionResult {
                page_width: rendered.width,
                page_height: rendered.height,
                detections: vec![LayoutDetection::new(
                    LayoutClass::Formula,
                    0.99,
                    BBox::new(10.0, 10.0, 100.0, 100.0),
                )],
                deformation: None,
            }],
        );
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: FORMULA_BACKEND.to_owned(),
                ..Default::default()
            }),
            layout: Some(LayoutDetectionConfig {
                formula_model: Some(FormulaModel::LatexOcr),
                ..Default::default()
            }),
            security_limits: Some(limits),
            ocr_embedded_images: Some(false),
            use_cache: false,
            ..Default::default()
        };
        let native = "Sheet title\nNative band line";
        let boundaries = [crate::types::PageBoundary {
            byte_start: 0,
            byte_end: native.len(),
            page_number: 1,
        }];
        let run = extract_mixed_ocr_native_with_probe_reads(
            native,
            &boundaries,
            (&[1], &[]),
            &bytes::Bytes::copy_from_slice(&pdf),
            &config,
            None,
            Some(&prepared),
            (
                NativeKeptPages {
                    band_kept: &[1],
                    ..Default::default()
                },
                None,
            ),
        )
        .await
        .unwrap_or_else(|failed| panic!("the band page reads: {failed:?}"));
        assert!(
            run.output.1.contains_key(&1),
            "the retained band page is replaced: {:?}",
            run.output.0
        );
        let formula = run
            .formula_layout_inputs
            .expect("the replaced band page keeps its formula layout inputs");
        assert_eq!(formula.images.len(), 1);
        assert_eq!(formula.images[0].width(), rendered.width);
        assert!(
            formula.detections[0]
                .detections
                .iter()
                .any(|detection| matches!(detection.class_name, LayoutClass::Formula)),
            "{:?}",
            formula.detections
        );
    });
}

#[tokio::test]
#[serial_test::serial]
async fn a_merged_page_keeps_its_table_and_carries_the_native_line_into_the_structured_page() {
    register_ocr_backend(Arc::new(TableRead(READ))).unwrap();
    let _guard = BackendGuard;
    let native = "Sheet title\nDrawing number B12";
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: native.len(),
        page_number: 1,
    }];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let run = extract_mixed_ocr_native_with_layout_inputs(
        native,
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: &[1],
            native_script: &[],
            band_kept: &[],
            textless: &[],
            native_layers: None,
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        &PAGE_BYTES,
        &config,
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    assert!(run.output.0.contains("Drawing number B12"), "{:?}", run.output.0);
    let page = run.output.2.get(&1).expect("the structured page is kept");
    assert_eq!(page.tables.len(), 1, "the page keeps its table");
    assert_eq!(page.tables[0].cells[1], ["Bolt", "12"]);
    let lines = page
        .elements
        .iter()
        .filter(|element| element.text == "Drawing number B12")
        .count();
    assert_eq!(lines, 1, "the structured page carries the native line once");
}
