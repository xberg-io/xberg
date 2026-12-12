//! A margin-only page that goes to OCR keeps its native band lines, on the selected-page route and on
//! the whole-document route, and a page that is not listed keeps today's replacement.

use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;

const BAND: &str = "band-page-backend";
const PAGE: &[u8] = include_bytes!("../../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
static PAGE_BYTES: bytes::Bytes = bytes::Bytes::from_static(PAGE);
const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";
const TWIN: &str = "- Quarterly - Review - 2025 -";

/// Reads every page as its first row over the body.
struct BandBackend(&'static str);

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
            content: format!("{}\n{BODY}", self.0),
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
    selected_page_of(HEADER, band_kept).await
}

async fn selected_page_of(native: &str, band_kept: &[u32]) -> String {
    selected_page_read(native, TWIN, band_kept).await
}

/// The selected-page route of a page whose native text is `native` and whose OCR read starts with `rows`.
async fn selected_page_read(native: &str, rows: &'static str, band_kept: &[u32]) -> String {
    register_ocr_backend(Arc::new(BandBackend(rows))).unwrap();
    let _guard = BackendGuard;
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: native.len(),
        page_number: 1,
    }];
    let run = extract_mixed_ocr_native_with_layout_inputs(
        native,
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
        &PAGE_BYTES,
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
    register_ocr_backend(Arc::new(BandBackend(TWIN))).unwrap();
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
        &PAGE_BYTES,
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

/// A band text that the clean-layer rule refuses, so no layer reaches the page unless the band lines add one.
const RULE: &str = "***** *****";

#[tokio::test]
#[serial_test::serial]
async fn a_listed_page_whose_band_text_has_no_clean_layer_still_keeps_it_on_the_selected_page_route() {
    let text = selected_page_of(RULE, &[1]).await;
    assert!(text.contains(RULE), "the band text is kept as a layer: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn a_page_that_is_not_listed_loses_a_band_text_with_no_clean_layer_on_the_selected_page_route() {
    let text = selected_page_of(RULE, &[]).await;
    assert!(!text.contains(RULE), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn an_ocr_twin_in_markdown_emphasis_leaves_for_the_native_band_line_on_the_selected_page_route() {
    let text = selected_page_read(HEADER, "**Quarterly Review 2025**", &[1]).await;
    assert!(text.contains(HEADER), "the native band line is kept: {text:?}");
    assert_eq!(words_of(&text, "quarterly"), 1, "the OCR twin left: {text:?}");
    assert!(!text.contains("**"), "{text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[tokio::test]
#[serial_test::serial]
async fn two_equal_band_lines_take_two_ocr_twins_in_markdown_emphasis_on_the_selected_page_route() {
    let text = selected_page_read("Page 7\nPage 7", "**Page 7**\n**Page 7**", &[1]).await;
    let native = text.lines().filter(|line| line.trim() == "Page 7").count();
    assert_eq!(native, 2, "both native band lines are kept: {text:?}");
    assert!(!text.contains("**"), "both OCR twins left: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[cfg(feature = "tokio-runtime")]
async fn per_page_pipeline_page(band_kept: Vec<u32>) -> String {
    register_ocr_backend(Arc::new(BandBackend(TWIN))).unwrap();
    let _guard = BackendGuard;
    let hints = PageOcrHints {
        band_kept,
        native_page_layers: Some(Arc::new(ahash::AHashMap::from([(1, HEADER.to_owned())]))),
        ..Default::default()
    };
    let output = extract_pages_with_per_page_pipeline(
        &PAGE_BYTES,
        &config(),
        None,
        Some(hints),
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await
    .unwrap_or_else(|failed| panic!("the page reads: {:?}", failed.error));
    output.0
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
#[serial_test::serial]
async fn the_per_page_pipeline_reads_the_band_pages_from_its_hints() {
    let kept = per_page_pipeline_page(vec![1]).await;
    assert!(kept.contains(HEADER), "the native band line is kept: {kept:?}");
    assert_eq!(words_of(&kept, "quarterly"), 1, "the OCR twin left: {kept:?}");
    let unlisted = per_page_pipeline_page(Vec::new()).await;
    assert!(!unlisted.contains(HEADER), "{unlisted:?}");
}

/// A band line framed by symbols, as a running header often is: its words equal those of the plain
/// OCR row `HEADER`.
const FRAMED: &str = "*** Quarterly Review 2025 ***";
/// The native band of a margin-only scan: the framed header, a footer line the OCR read does not hold,
/// and the page number.
const BAND_LAYER: &str = "*** Quarterly Review 2025 ***\nkestrel harbor finch\n2";

async fn whole_document_read(band_kept: Vec<u32>) -> String {
    register_ocr_backend(Arc::new(BandBackend(HEADER))).unwrap();
    let _guard = BackendGuard;
    let hints = PageOcrHints {
        band_kept,
        native_page_layers: Some(Arc::new(ahash::AHashMap::from([(1, BAND_LAYER.to_owned())]))),
        ..Default::default()
    };
    let (output, _) = extract_with_ocr_with_page_hints_and_evidence(
        Some(&PAGE_BYTES),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config(),
        None,
        Some(hints),
    )
    .await
    .unwrap_or_else(|failed| panic!("the document reads: {:?}", failed.error));
    output.0
}

/// The whole-document read in one OCR run puts the native band line of a listed page first and drops
/// its plain OCR twin, as the per-page pipeline does.
#[tokio::test]
#[serial_test::serial]
async fn a_listed_page_keeps_its_native_band_line_once_on_the_one_run_whole_document_read() {
    let text = whole_document_read(vec![1]).await;
    assert_eq!(words_of(&text, "quarterly"), 1, "the OCR twin left: {text:?}");
    assert!(text.contains(FRAMED), "the native band line is kept: {text:?}");
    assert!(text.contains("kestrel harbor finch"), "{text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

/// A mark inside a number is content: a body row `Rev 12` is no read of the band line `Rev 1.2`, so both
/// print.
#[tokio::test]
#[serial_test::serial]
async fn a_body_row_without_the_decimal_point_of_a_band_line_stays_on_the_selected_page_route() {
    let text = selected_page_read("Rev 1.2", "Rev 12", &[1]).await;
    let rows = |key: &str| text.lines().filter(|line| line.trim() == key).count();
    assert_eq!(rows("Rev 1.2"), 1, "the native band line is kept: {text:?}");
    assert_eq!(rows("Rev 12"), 1, "the body row stays: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}
