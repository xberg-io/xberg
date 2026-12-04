//! A margin-only page that goes to OCR keeps its native band lines, on the selected-page route and on
//! the whole-document route, and a page that is not listed keeps today's replacement.

use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;

const BAND: &str = "band-page-backend";
const PAGE: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";
const TWIN: &str = "- Quarterly - Review - 2025 -";

struct BandBackend;

impl Plugin for BandBackend {
    fn name(&self) -> &str {
        BAND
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
impl OcrBackend for BandBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        Ok(crate::ExtractedDocument {
            content: format!("{TWIN}\n{BODY}"),
            ..Default::default()
        })
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BAND);
    }
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BAND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
}

fn words_of(text: &str, word: &str) -> usize {
    text.to_lowercase().matches(word).count()
}

async fn selected_page(band_kept: &[u32]) -> String {
    register_ocr_backend(Arc::new(BandBackend)).unwrap();
    let _guard = BackendGuard;
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: HEADER.len(),
        page_number: 1,
    }];
    let run = extract_mixed_ocr_native_with_layout_inputs(
        HEADER,
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: &[],
            native_script: &[],
            band_kept,
            native_layers: None,
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        PAGE,
        &config(),
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    run.output.0
}

async fn whole_document_page(band_kept: &[u32]) -> String {
    register_ocr_backend(Arc::new(BandBackend)).unwrap();
    let _guard = BackendGuard;
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: 0,
        page_number: 1,
    }];
    let run = extract_mixed_ocr_native_with_layout_inputs(
        "",
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: &[],
            native_script: &[],
            band_kept,
            native_layers: Some(Arc::new(ahash::AHashMap::from([(1, HEADER.to_owned())]))),
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        PAGE,
        &config(),
        AllPagesFailedPolicy::ReturnError,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    run.output.0
}

#[tokio::test]
#[serial_test::serial]
async fn a_listed_page_keeps_its_native_band_line_once_on_the_selected_page_route() {
    let text = selected_page(&[1]).await;
    assert!(text.contains(HEADER), "the native band line is kept: {text:?}");
    assert_eq!(words_of(&text, "quarterly"), 1, "the OCR twin left: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_page_that_is_not_listed_is_replaced_by_the_ocr_read_on_the_selected_page_route() {
    let text = selected_page(&[]).await;
    assert!(!text.contains(HEADER), "{text:?}");
    assert!(text.contains(TWIN), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_listed_page_keeps_its_native_band_line_once_on_the_whole_document_route() {
    let text = whole_document_page(&[1]).await;
    assert!(text.contains(HEADER), "the native band line is kept: {text:?}");
    assert_eq!(words_of(&text, "quarterly"), 1, "the OCR twin left: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_page_that_is_not_listed_is_replaced_by_the_ocr_read_on_the_whole_document_route() {
    let text = whole_document_page(&[]).await;
    assert!(!text.contains(HEADER), "{text:?}");
}
