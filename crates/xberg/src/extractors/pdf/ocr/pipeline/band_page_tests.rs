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

/// The backend as the one stage of an OCR pipeline, as the default macOS build reads a page.
fn pipeline_config() -> ExtractionConfig {
    pipeline_config_accepting(0.0)
}

/// The same pipeline, whose stage read is accepted only at `min_quality`.
fn pipeline_config_accepting(min_quality: f64) -> ExtractionConfig {
    use crate::core::config::{OcrPipelineConfig, OcrPipelineStage};
    let mut config = config();
    if let Some(ocr) = config.ocr.as_mut() {
        ocr.pipeline = Some(OcrPipelineConfig {
            stages: vec![OcrPipelineStage {
                backend: BAND.to_owned(),
                priority: 100,
                language: None,
                tesseract_config: None,
                paddle_ocr_settings: None,
                vlm_config: None,
                backend_options: None,
            }],
            quality_thresholds: crate::core::config::OcrQualityThresholds {
                pipeline_min_quality: min_quality,
                ..Default::default()
            },
        });
    }
    config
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
    selected_page_with(Arc::new(BandBackend(rows)), &PAGE_BYTES, native, band_kept, &config()).await
}

/// The selected-page route of page 1 of `page`, read by `backend` under `config`, whose native text is
/// `native`.
async fn selected_page_with(
    backend: Arc<dyn OcrBackend>,
    page: &bytes::Bytes,
    native: &str,
    band_kept: &[u32],
    config: &ExtractionConfig,
) -> String {
    register_ocr_backend(backend).unwrap();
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
        page,
        config,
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
    whole_document_read_with(
        Arc::new(BandBackend(HEADER)),
        &PAGE_BYTES,
        BAND_LAYER,
        band_kept,
        &config(),
    )
    .await
}

/// The one-run whole-document read of `page` by `backend`, whose native layer for page 1 is `layer`.
async fn whole_document_read_with(
    backend: Arc<dyn OcrBackend>,
    page: &bytes::Bytes,
    layer: &str,
    band_kept: Vec<u32>,
    config: &ExtractionConfig,
) -> String {
    register_ocr_backend(backend).unwrap();
    let _guard = BackendGuard;
    let hints = PageOcrHints {
        band_kept,
        native_page_layers: Some(Arc::new(ahash::AHashMap::from([(1, layer.to_owned())]))),
        ..Default::default()
    };
    let (output, _) = extract_with_ocr_with_page_hints_and_evidence(
        Some(page),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        config,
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

const SCAN: &[u8] = include_bytes!("../../../../../tests/fixtures/pdf_margin_only_scans_3665/scan-only.pdf");
static SCAN_BYTES: bytes::Bytes = bytes::Bytes::from_static(SCAN);
/// The native header of every page of the scan: a frame of asterisks around a title.
const SCAN_HEADER: &str = "************************* Running header of a sample page *************************";
/// The header line and the first body line of a macOS (Tesseract 5.5.2) read of page 1 of the scan, in hOCR
/// with the boxes of the engine: it reads the asterisks as the letters at both ends of the header.
const MACOS_HOCR: &str = "<div class='ocr_page' id='page_1' title='image \"unknown\"; bbox 0 0 2550 3300; \
    ppageno 0; scan_res 300 300'>
<div class='ocr_carea' id='block_1_1' title=\"bbox 302 17 1467 62\">
<p class='ocr_par' id='par_1_1' lang='eng' title=\"bbox 302 26 1467 58\">
<span class='ocr_line' id='line_1_1' title=\"bbox 302 17 1467 62; baseline 0 -26; x_size 20; \
    x_descenders 5; x_ascenders 5\">
<span class='ocrx_word' id='word_1_1' title='bbox 302 17 359 45; x_wconf 1; x_fsize 5'>AERIS</span>
<span class='ocrx_word' id='word_1_2' title='bbox 366 17 410 45; x_wconf 0; x_fsize 5'>IISA</span>
<span class='ocrx_word' id='word_1_3' title='bbox 444 26 506 36; x_wconf 14; x_fsize 5'>IOI</span>
<span class='ocrx_word' id='word_1_4' title='bbox 522 26 622 36; x_wconf 0; x_fsize 5'>IONO</span>
<span class='ocrx_word' id='word_1_5' title='bbox 608 17 625 45; x_wconf 0; x_fsize 5'>TE</span>
<span class='ocrx_word' id='word_1_6' title='bbox 636 17 756 62; x_wconf 96; x_fsize 5'>Running</span>
<span class='ocrx_word' id='word_1_7' title='bbox 768 26 870 51; x_wconf 96; x_fsize 5'>header</span>
<span class='ocrx_word' id='word_1_8' title='bbox 880 26 935 51; x_wconf 92; x_fsize 5'>ofa</span>
<span class='ocrx_word' id='word_1_9' title='bbox 946 17 1051 61; x_wconf 96; x_fsize 5'>sample</span>
<span class='ocrx_word' id='word_1_10' title='bbox 1063 32 1134 58; x_wconf 96; x_fsize 5'>page</span>
<span class='ocrx_word' id='word_1_11' title='bbox 1146 26 1208 36; x_wconf 0; x_fsize 5'>FAIR</span>
<span class='ocrx_word' id='word_1_12' title='bbox 1224 26 1286 36; x_wconf 0; x_fsize 5'>IIIIOIIIIIO</span>
<span class='ocrx_word' id='word_1_13' title='bbox 1302 26 1467 36; x_wconf 0; x_fsize 5'>IOI</span>
<span class='ocrx_word' id='word_1_14' title='bbox 1391 17 1411 45; x_wconf 17; x_fsize 5'>IO</span>
<span class='ocrx_word' id='word_1_15' title='bbox 1419 17 1439 45; x_wconf 1; x_fsize 5'>IO</span>
<span class='ocrx_word' id='word_1_16' title='bbox 1445 17 1471 45; x_wconf 1; x_fsize 5'>ION</span>
</span>
</p>
</div>
<div class='ocr_carea' id='block_1_2' title=\"bbox 301 348 2082 392\">
<p class='ocr_par' id='par_1_2' lang='eng' title=\"bbox 301 348 2082 392\">
<span class='ocr_line' id='line_1_2' title=\"bbox 301 348 2082 392; baseline 0.001 -10; x_size 44; \
    x_descenders 9; x_ascenders 9\">
<span class='ocrx_word' id='word_1_17' title='bbox 301 348 377 383; x_wconf 96; x_fsize 11'>The</span>
<span class='ocrx_word' id='word_1_18' title='bbox 393 348 601 383; x_wconf 95; x_fsize 11'>committee</span>
<span class='ocrx_word' id='word_1_19' title='bbox 618 348 796 383; x_wconf 96; x_fsize 11'>reviewed</span>
<span class='ocrx_word' id='word_1_20' title='bbox 812 348 874 383; x_wconf 95; x_fsize 11'>the</span>
<span class='ocrx_word' id='word_1_21' title='bbox 890 348 1066 392; x_wconf 96; x_fsize 11'>quarterly</span>
<span class='ocrx_word' id='word_1_22' title='bbox 1080 348 1216 392; x_wconf 93; x_fsize 11'>figures</span>
</span>
</p>
</div>
</div>";
const MACOS_TEXT: &str = "AERIS IISA IOI IONO TE Running header ofa sample page FAIR IIIIOIIIIIO IOI IO IO ION\n\
                          The committee reviewed the quarterly figures";

/// Reads every page of the scan as the macOS read of page 1: its text, and its words with their boxes.
struct MacosBackend;

impl Plugin for MacosBackend {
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
impl OcrBackend for MacosBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        Ok(crate::ExtractedDocument {
            content: MACOS_TEXT.to_owned(),
            ocr_internal_document: Some(crate::ocr::hocr_parser::parse_hocr_to_internal_document(MACOS_HOCR)),
            ..Default::default()
        })
    }
}

/// Every word of the macOS header line lies on the glyph ink of the native header over blank paper, so that
/// line is a redrawn row. The body line reads the scanned image, which the text layer does not draw.
#[test]
fn the_macos_header_line_of_the_scan_is_a_redrawn_row_and_its_body_line_is_not() {
    let pdf = xberg_native_pdf::PdfDocument::from_bytes(SCAN).expect("the scan opens");
    let doc = crate::ocr::hocr_parser::parse_hocr_to_internal_document(MACOS_HOCR);
    let rows = super::super::native_word_coverage::redrawn_row_keys(&pdf, 0, &doc.ocr_word_lines, 64 << 20, &|| false);
    let header = "aeris iisa ioi iono te running header ofa sample page fair iiiioiiiiio ioi io io ion";
    assert!(rows.contains(header), "the header line is redrawn: {rows:?}");
    assert!(
        !rows.contains("the committee reviewed the quarterly figures"),
        "the body line reads the scan: {rows:?}"
    );
}

/// The boxes of a later page of the read lie on another image. The same header there, off the glyphs of page 1,
/// says nothing about page 1: its header line stays a redrawn row.
#[test]
fn a_later_page_of_the_read_does_not_judge_the_header_line_of_the_first() {
    let pdf = xberg_native_pdf::PdfDocument::from_bytes(SCAN).expect("the scan opens");
    let later = MACOS_HOCR
        .replace("ppageno 0", "ppageno 1")
        .replace("bbox 0 0 2550 3300", "bbox 0 0 5100 6600");
    assert_ne!(later, MACOS_HOCR);
    let doc = crate::ocr::hocr_parser::parse_hocr_to_internal_document(&format!("{MACOS_HOCR}{later}"));
    let headers = doc
        .elements
        .iter()
        .filter(|element| element.text.contains("Running header"))
        .count();
    assert_eq!(headers, 2, "the control: both pages are read");
    let rows = super::super::native_word_coverage::redrawn_row_keys(&pdf, 0, &doc.ocr_word_lines, 64 << 20, &|| false);
    assert!(
        rows.iter().any(|row| row.contains("running header")),
        "the header line of page 1 is redrawn: {rows:?}"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn a_header_read_with_letters_for_its_marks_prints_once_on_the_selected_page_route() {
    let text = selected_page_with(Arc::new(MacosBackend), &SCAN_BYTES, SCAN_HEADER, &[1], &config()).await;
    assert!(text.contains(SCAN_HEADER), "the native header is kept: {text:?}");
    assert_eq!(words_of(&text, "sample page"), 1, "the OCR row left: {text:?}");
    assert!(text.contains("committee reviewed"), "{text:?}");
}

/// Reads the page twice, as the processor reads a poor scan: the macOS read, and a second read that adds a
/// body line. The merged page has no table.
#[cfg(feature = "quality")]
struct MergedBackend;

#[cfg(feature = "quality")]
const ADDED_LINE: &str = "<div class='ocr_page' id='page_1' title='image \"unknown\"; bbox 0 0 2550 3300; \
    ppageno 0; scan_res 300 300'>
<div class='ocr_carea' id='block_1_1' title=\"bbox 301 448 801 492\">
<p class='ocr_par' id='par_1_1' lang='eng' title=\"bbox 301 448 801 492\">
<span class='ocr_line' id='line_1_1' title=\"bbox 301 448 801 492; baseline 0 0\">
<span class='ocrx_word' id='word_1_1' title='bbox 301 448 541 483; x_wconf 96'>Members</span>
<span class='ocrx_word' id='word_1_2' title='bbox 561 448 801 483; x_wconf 96'>agreed</span>
</span>
</p>
</div>
</div>";

#[cfg(feature = "quality")]
impl Plugin for MergedBackend {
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

#[cfg(feature = "quality")]
#[async_trait::async_trait]
impl OcrBackend for MergedBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let (content, document) = crate::ocr::processor::merged_page_without_table(MACOS_HOCR, ADDED_LINE, MACOS_TEXT);
        Ok(crate::ExtractedDocument {
            content,
            ocr_internal_document: Some(document),
            ..Default::default()
        })
    }
}

/// A merged page has the lines of its reads for its tables only. Without a table it has no redrawn row, so the
/// header prints from the layer and from the read.
#[cfg(feature = "quality")]
#[tokio::test]
#[serial_test::serial]
async fn a_merged_read_without_a_table_keeps_its_header_row_on_the_selected_page_route() {
    let text = selected_page_with(Arc::new(MergedBackend), &SCAN_BYTES, SCAN_HEADER, &[1], &config()).await;
    assert!(text.contains(SCAN_HEADER), "the native header is kept: {text:?}");
    assert_eq!(words_of(&text, "sample page"), 2, "the OCR row stays: {text:?}");
    assert!(text.contains("committee reviewed"), "{text:?}");
    assert!(text.contains("Members agreed"), "the page was read twice: {text:?}");
}

/// The default macOS build reads each page through an OCR pipeline, whose page reads take their own hints.
#[tokio::test]
#[serial_test::serial]
async fn a_header_read_with_letters_for_its_marks_prints_once_when_a_pipeline_reads_the_selected_page() {
    let text = selected_page_with(
        Arc::new(MacosBackend),
        &SCAN_BYTES,
        SCAN_HEADER,
        &[1],
        &pipeline_config(),
    )
    .await;
    assert!(text.contains(SCAN_HEADER), "the native header is kept: {text:?}");
    assert_eq!(words_of(&text, "sample page"), 1, "the OCR row left: {text:?}");
    assert!(text.contains("committee reviewed"), "{text:?}");
}

/// The three pages of the scan read alike: the layer of page 1 puts the native header first and drops the
/// OCR row, pages 2 and 3 keep their OCR row.
#[tokio::test]
#[serial_test::serial]
async fn a_header_read_with_letters_for_its_marks_prints_once_on_the_one_run_whole_document_read() {
    let text = whole_document_read_with(Arc::new(MacosBackend), &SCAN_BYTES, SCAN_HEADER, vec![1], &config()).await;
    assert!(text.contains(SCAN_HEADER), "the native header is kept: {text:?}");
    assert_eq!(
        words_of(&text, "sample page"),
        3,
        "page 1 prints its header once, pages 2 and 3 their OCR row: {text:?}"
    );
}

/// The same read through an OCR pipeline whose stage read is accepted, and through one whose stage read
/// falls short of its quality bar and is kept as the best effort: both routes carry the redrawn rows.
#[tokio::test]
#[serial_test::serial]
async fn a_header_read_with_letters_for_its_marks_prints_once_when_a_pipeline_reads_the_whole_document() {
    for (route, config) in [
        ("accepted", pipeline_config_accepting(0.0)),
        ("best effort", pipeline_config_accepting(2.0)),
    ] {
        let text = whole_document_read_with(Arc::new(MacosBackend), &SCAN_BYTES, SCAN_HEADER, vec![1], &config).await;
        assert!(
            text.contains(SCAN_HEADER),
            "{route}: the native header is kept: {text:?}"
        );
        assert_eq!(
            words_of(&text, "sample page"),
            3,
            "{route}: page 1 prints its header once: {text:?}"
        );
    }
}

/// The text the stages of an OCR pipeline return for the whole document, before the caller puts the layers
/// first a second time: the stage that ends the run puts them first with the redrawn rows of its own read.
async fn pipeline_stage_read(config: &ExtractionConfig) -> String {
    register_ocr_backend(Arc::new(MacosBackend)).unwrap();
    let _guard = BackendGuard;
    let hints = PageOcrHints {
        band_kept: vec![1],
        native_page_layers: Some(Arc::new(ahash::AHashMap::from([(1, SCAN_HEADER.to_owned())]))),
        ..Default::default()
    };
    let pipeline = config
        .ocr
        .as_ref()
        .and_then(|ocr| ocr.pipeline.as_ref())
        .expect("the config names a pipeline");
    let output = run_ocr_pipeline(
        Some(&SCAN_BYTES),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        config,
        pipeline,
        None,
        Some(hints),
    )
    .await
    .unwrap_or_else(|failed| panic!("the pipeline reads: {:?}", failed.error));
    output.0
}

/// A stage read that the pipeline accepts, and one it keeps as the best effort, each print the header of
/// page 1 once without the second pass of the caller.
#[tokio::test]
#[serial_test::serial]
async fn the_stages_of_a_pipeline_put_the_header_first_once_with_the_rows_of_their_own_read() {
    for (route, config) in [
        ("accepted", pipeline_config_accepting(0.0)),
        ("best effort", pipeline_config_accepting(2.0)),
    ] {
        let text = pipeline_stage_read(&config).await;
        assert!(
            text.contains(SCAN_HEADER),
            "{route}: the native header is kept: {text:?}"
        );
        assert_eq!(
            words_of(&text, "sample page"),
            3,
            "{route}: page 1 prints its header once: {text:?}"
        );
    }
}

/// A page with raw margins is read from a raster the boxes of the read do not fit: no row is proved to be a
/// redrawn row, and both rows print on the selected-page route and on the whole-document route.
#[tokio::test]
#[serial_test::serial]
async fn a_header_read_with_letters_for_its_marks_prints_twice_when_the_page_has_raw_margins() {
    let margins = |config: ExtractionConfig| ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            top_margin_fraction: Some(0.0001),
            ..Default::default()
        }),
        ..config
    };
    let selected = selected_page_with(
        Arc::new(MacosBackend),
        &SCAN_BYTES,
        SCAN_HEADER,
        &[1],
        &margins(config()),
    )
    .await;
    assert_eq!(words_of(&selected, "sample page"), 2, "selected page: {selected:?}");
    let whole = whole_document_read_with(
        Arc::new(MacosBackend),
        &SCAN_BYTES,
        SCAN_HEADER,
        vec![1],
        &margins(config()),
    )
    .await;
    assert_eq!(words_of(&whole, "sample page"), 4, "whole document: {whole:?}");
}
