use super::*;
use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType as Provider};
use crate::core::config::layout::{FormulaModel, LayoutDetectionConfig};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use std::sync::{Arc, Mutex, PoisonError};

const BACKEND: &str = "pdf-formula-provider-test-backend";
const MARK: u8 = 31;
/// The mark of the second page in `two_page_inputs`.
const SECOND_MARK: u8 = MARK + 1;
const LATEX: &str = "x^{2}";

static CALLS: Mutex<Vec<Provider>> = Mutex::new(Vec::new());
/// Each read with the mark of the page it read, in call order.
static PAGE_CALLS: Mutex<Vec<(u8, Provider)>> = Mutex::new(Vec::new());

/// Answers only the crops of this module's pages (marked by their first pixel): CPU reads, any
/// other provider fails, so the provider each read asked for decides the outcome.
fn stub(
    crop: &image::RgbImage,
    accel: Option<&AccelerationConfig>,
) -> Option<std::result::Result<Option<String>, String>> {
    let mark = crop.get_pixel(0, 0).0[0];
    if mark != MARK && mark != SECOND_MARK {
        return None;
    }
    let provider = accel.map_or(Provider::Auto, |a| a.provider.clone());
    CALLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(provider.clone());
    PAGE_CALLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((mark, provider.clone()));
    if provider == Provider::Cpu {
        return Some(Ok(Some(LATEX.to_string())));
    }
    Some(Err(format!(
        "stub {} load failed",
        crate::inference::discovery::provider_name(&provider)
    )))
}

fn begin() {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    PAGE_CALLS.lock().unwrap_or_else(PoisonError::into_inner).clear();
    *crate::formula_recognition::STUB_ACCELERATED_RECOGNIZER
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(stub);
}

fn calls() -> Vec<Provider> {
    CALLS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The providers that the reads of the page with this mark asked for.
fn calls_of_page(mark: u8) -> Vec<Provider> {
    PAGE_CALLS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|(page_mark, _)| *page_mark == mark)
        .map(|(_, provider)| provider.clone())
        .collect()
}

struct Backend;

impl Plugin for Backend {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "0.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for Backend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(
        &self,
        _: &[u8],
        _: &crate::core::config::OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: "The OCR read of this page holds a full sentence, long enough for the route to accept it."
                .to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

fn fixture() -> bytes::Bytes {
    bytes::Bytes::from(
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/scanned_math.pdf"))
            .expect("scanned_math.pdf"),
    )
}

/// One page with two formula regions.
fn inputs() -> (
    Vec<std::sync::Arc<image::RgbImage>>,
    Vec<crate::layout::DetectionResult>,
) {
    let region = |top: f32| {
        crate::layout::LayoutDetection::new(
            crate::layout::LayoutClass::Formula,
            0.98,
            crate::layout::BBox::new(100.0, top, 600.0, top + 100.0),
        )
    };
    let detection = crate::layout::DetectionResult {
        page_width: 1000,
        page_height: 1300,
        detections: vec![region(100.0), region(300.0)],
        deformation: None,
    };
    (
        vec![std::sync::Arc::new(image::RgbImage::from_pixel(
            1000,
            1300,
            image::Rgb([MARK, 255, 255]),
        ))],
        vec![detection],
    )
}

/// `inputs()` for two pages, each raster marked with its own page.
fn two_page_inputs() -> (
    Vec<std::sync::Arc<image::RgbImage>>,
    Vec<crate::layout::DetectionResult>,
) {
    let (mut images, mut detections) = inputs();
    let (image, detection) = (images.remove(0), detections.remove(0));
    let mut second = (*image).clone();
    for pixel in second.pixels_mut() {
        *pixel = image::Rgb([SECOND_MARK, 255, 255]);
    }
    (
        vec![image, std::sync::Arc::new(second)],
        vec![detection.clone(), detection],
    )
}

fn config(layout: Option<Provider>, global: Option<Provider>) -> ExtractionConfig {
    let accel = |provider| AccelerationConfig {
        provider,
        ..Default::default()
    };
    ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(crate::core::config::OcrConfig::default()),
        layout: Some(LayoutDetectionConfig {
            formula_model: Some(FormulaModel::LatexOcr),
            acceleration: layout.map(accel),
            ..Default::default()
        }),
        acceleration: global.map(accel),
        ..Default::default()
    }
}

#[derive(Clone, Copy)]
enum Route {
    DefaultPipeline,
    ExplicitPipeline,
    SingleBackend,
    Native,
}

/// The warnings the route returns, from its document and from its own warning list.
async fn run(route: Route, config: ExtractionConfig) -> Vec<crate::types::ProcessingWarning> {
    run_overridden(route, config, None).await
}

/// `layout_override` is the provider the layout stage ended on after its own retry or override.
async fn run_overridden(
    route: Route,
    config: ExtractionConfig,
    layout_override: Option<Provider>,
) -> Vec<crate::types::ProcessingWarning> {
    let (mut warnings, returned) = run_channels(route, config, layout_override).await;
    warnings.extend(returned);
    warnings
}

/// The warnings of the route's document, and apart from them the list the route returns beside it. A
/// route that builds no document has only the list, so a warning that must survive that route is on it.
async fn run_channels(
    route: Route,
    mut config: ExtractionConfig,
    layout_override: Option<Provider>,
) -> (
    Vec<crate::types::ProcessingWarning>,
    Vec<crate::types::ProcessingWarning>,
) {
    let layout_override = layout_override.map(|provider| AccelerationConfig {
        provider,
        ..Default::default()
    });
    begin();
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
    config = config.with_plugin_set(plugins);
    let (images, detections) = inputs();
    if matches!(route, Route::Native) {
        let mut doc = crate::types::internal::InternalDocument::new("pdf");
        let mut none = None;
        native_finalize::recognize_native_formulas(
            &mut doc,
            &config,
            &fixture(),
            Some((images.as_slice(), detections.as_slice())),
            &mut none,
            layout_override,
        )
        .await
        .expect("recognition is not cancelled");
        return (doc.processing_warnings, Vec::new());
    }
    let ocr = config.ocr.as_mut().expect("the route needs OCR");
    match route {
        Route::ExplicitPipeline => {
            ocr.pipeline = Some(crate::core::config::OcrPipelineConfig {
                stages: vec![crate::core::config::OcrPipelineStage {
                    backend: "tesseract".to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: Default::default(),
            });
        }
        Route::SingleBackend => ocr.backend = BACKEND.to_string(),
        Route::DefaultPipeline | Route::Native => {}
    }
    let out = run_ocr_with_layout(
        &fixture(),
        &config,
        None,
        None,
        Some(images),
        Some(detections),
        layout_override,
    )
    .await
    .expect("the whole-document route reads the page");
    (
        out.document.map(|doc| doc.processing_warnings).unwrap_or_default(),
        out.layout_render_warnings,
    )
}

fn formula_warnings(warnings: &[crate::types::ProcessingWarning]) -> Vec<String> {
    warnings
        .iter()
        .filter(|warning| warning.source == "formula_recognition")
        .map(|warning| warning.message.to_string())
        .collect()
}

/// One failing provider on two regions gives one warning that names it. A second region adds none.
/// The OCR routes return the warning on their own list, so a route that builds no document keeps it. The
/// native route has no list: it puts the warning on its document. Each is read from its own channel.
async fn assert_failure_is_reported(route: Route) {
    let (document, returned) = run_channels(route, config(None, Some(Provider::CoreMl)), None).await;
    let warnings = if matches!(route, Route::Native) {
        document
    } else {
        returned
    };

    assert_eq!(calls(), [Provider::CoreMl, Provider::CoreMl]);
    let messages = formula_warnings(&warnings);
    assert_eq!(messages.len(), 1, "{warnings:?}");
    assert!(messages[0].contains("stub coreml load failed") && messages[0].contains("no CPU retry"));
}

/// The global provider decides the read, and a read that works adds no warning.
async fn assert_global_provider_is_read(route: Route) {
    let warnings = run(route, config(None, Some(Provider::Cpu))).await;

    assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
    assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");
}

/// The layout setting wins over the global one, and the global one is not read for it.
async fn assert_layout_provider_wins(route: Route) {
    let warnings = run(route, config(Some(Provider::CoreMl), Some(Provider::Cpu))).await;

    assert_eq!(calls(), [Provider::CoreMl, Provider::CoreMl]);
    assert_eq!(formula_warnings(&warnings).len(), 1, "{warnings:?}");
}

#[cfg(paddle_ocr)]
#[tokio::test]
#[serial]
async fn default_pipeline_route_reports_a_failure_and_reads_the_global_provider() {
    assert_failure_is_reported(Route::DefaultPipeline).await;
    assert_global_provider_is_read(Route::DefaultPipeline).await;
    assert_layout_provider_wins(Route::DefaultPipeline).await;
}

#[tokio::test]
#[serial]
async fn explicit_pipeline_route_reports_a_failure_and_reads_the_global_provider() {
    assert_failure_is_reported(Route::ExplicitPipeline).await;
    assert_global_provider_is_read(Route::ExplicitPipeline).await;
    assert_layout_provider_wins(Route::ExplicitPipeline).await;
}

#[tokio::test]
#[serial]
async fn single_backend_route_reports_a_failure_and_reads_the_global_provider() {
    assert_failure_is_reported(Route::SingleBackend).await;
    assert_global_provider_is_read(Route::SingleBackend).await;
    assert_layout_provider_wins(Route::SingleBackend).await;
}

#[tokio::test]
#[serial]
async fn native_route_reports_a_failure_and_reads_the_global_provider() {
    assert_failure_is_reported(Route::Native).await;
    assert_global_provider_is_read(Route::Native).await;
    assert_layout_provider_wins(Route::Native).await;
}

#[tokio::test]
#[serial]
async fn an_automatic_provider_failure_names_no_provider() {
    let warnings = run(Route::Native, config(None, None)).await;

    let messages = formula_warnings(&warnings);
    assert_eq!(messages.len(), 1, "{warnings:?}");
    assert!(messages[0].contains("stub auto load failed") && !messages[0].contains("execution provider"));
}

/// Under `auto` the layout stage can end on CPU after its own CPU retry. The formula stage reads that
/// provider, and a read that works adds no warning.
/// The override also replaces an explicit layout provider, because it is where the layout stage ended.
async fn assert_layout_stage_provider_is_read(route: Route) {
    let warnings = run_overridden(route, config(None, None), Some(Provider::Cpu)).await;
    assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
    assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");

    let warnings = run_overridden(route, config(Some(Provider::CoreMl), None), Some(Provider::Cpu)).await;
    assert_eq!(calls(), [Provider::Cpu, Provider::Cpu]);
    assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");

    let warnings = run_overridden(route, config(None, None), None).await;
    assert_eq!(calls(), [Provider::Auto, Provider::Auto]);
    assert_eq!(formula_warnings(&warnings).len(), 1, "{warnings:?}");
}

#[cfg(paddle_ocr)]
#[tokio::test]
#[serial]
async fn default_pipeline_route_reads_the_provider_the_layout_stage_ended_on() {
    assert_layout_stage_provider_is_read(Route::DefaultPipeline).await;
}

#[tokio::test]
#[serial]
async fn explicit_pipeline_route_reads_the_provider_the_layout_stage_ended_on() {
    assert_layout_stage_provider_is_read(Route::ExplicitPipeline).await;
}

#[tokio::test]
#[serial]
async fn single_backend_route_reads_the_provider_the_layout_stage_ended_on() {
    assert_layout_stage_provider_is_read(Route::SingleBackend).await;
}

#[tokio::test]
#[serial]
async fn native_route_reads_the_provider_the_layout_stage_ended_on() {
    // The run handed in ended on CPU after a retry: a platform without RT-DETR's CPU choice for auto, which
    // the next test pins. ~keep
    layout_runner::STUB_RTDETR_CPU_FOR_AUTO
        .scope(false, assert_layout_stage_provider_is_read(Route::Native))
        .await;
}

/// One entry per layout attempt: the run it belongs to (0 for the first run that finished) and the provider
/// the attempt asked for.
type LayoutAttempts = Arc<Mutex<Vec<(usize, Provider)>>>;

/// A layout model double for the layout runs of one extraction. A run that `fail_off_cpu` marks fails on
/// every provider except CPU, as an inference failure of an automatic provider does, and so ends on CPU
/// after its own retry. Any other run succeeds on its first attempt. A run is over when an attempt
/// succeeds. Every run reads the pages of `two_page_inputs()`.
fn layout_model(fail_off_cpu: Vec<bool>) -> (layout_runner::StubLayoutRun, LayoutAttempts) {
    let attempts = LayoutAttempts::default();
    let finished_runs = Mutex::new(0usize);
    let log = Arc::clone(&attempts);
    let model: layout_runner::StubLayoutRun = Arc::new(move |config| {
        let provider = config
            .acceleration
            .as_ref()
            .map_or(Provider::Auto, |a| a.provider.clone());
        let mut finished = finished_runs.lock().unwrap_or_else(PoisonError::into_inner);
        let run = *finished;
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((run, provider.clone()));
        if provider != Provider::Cpu && fail_off_cpu.get(run).copied().unwrap_or(false) {
            return Err(layout_runner::stub_inference_run_error());
        }
        *finished += 1;
        let (images, detections) = two_page_inputs();
        Ok((
            layout_runner::stub_layout_output(
                images
                    .into_iter()
                    .map(|image| (*image).clone())
                    .zip(detections)
                    .collect(),
            ),
            None,
        ))
    });
    (model, attempts)
}

fn attempts_of(attempts: &LayoutAttempts) -> Vec<(usize, Provider)> {
    attempts.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

/// The layout stage of the native route runs its real CPU retry, and the formula stage reads
/// the provider it ended on. The call that hands the provider on sits in the extractor body, so
/// this test enters at the extractor.
#[tokio::test]
#[serial]
async fn native_extraction_reads_the_provider_its_layout_cpu_retry_ended_on() {
    begin();
    let mut config = config(None, None);
    config.ocr_mode = crate::OcrMode::Auto;
    config.ocr = None;
    config.use_layout_for_markdown = true;
    // A page of native text: its first line lies inside the first formula region of `inputs()`, so the
    // native formula pass (and no OCR route) reads it.
    let content = build_two_page_text_pdf();

    let (model, attempts) = layout_model(vec![true]);
    // A platform where the layout model starts on the configured provider, so that it can retry on CPU. On
    // macOS it starts on CPU for an automatic provider and has no retry. ~keep
    let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
        .scope(
            false,
            layout_runner::STUB_LAYOUT_RUN.scope(
                model,
                PdfExtractor::new().extract_core_native(
                    PdfSource::Borrowed(&content),
                    "application/pdf",
                    &config,
                    None,
                ),
            ),
        )
        .await;
    let doc = result.expect("the native route extracts the document");

    assert_eq!(
        attempts_of(&attempts),
        [(0, Provider::Auto), (0, Provider::Cpu)],
        "the layout stage retried on CPU"
    );
    let reads = calls();
    assert!(
        !reads.is_empty(),
        "the native formula pass read nothing: {:?}",
        doc.processing_warnings
    );
    assert!(
        reads.iter().all(|provider| *provider == Provider::Cpu),
        "{reads:?} {:?}",
        doc.processing_warnings
    );
    assert!(
        formula_warnings(&doc.processing_warnings).is_empty(),
        "{:?}",
        doc.processing_warnings
    );
}

/// With both acceleration settings unset, the formulas of a native PDF read on the provider the
/// configuration names, on every platform. On macOS the RT-DETR model runs on CPU for an automatic
/// provider; that choice is for the layout model alone and does not move the formulas. The test stands in
/// for macOS with `STUB_RTDETR_CPU_FOR_AUTO`: its layout run ends on CPU with no retry.
#[tokio::test]
#[serial]
async fn native_extraction_keeps_the_configured_provider_when_the_layout_model_runs_on_cpu_for_auto() {
    begin();
    let mut config = config(None, None);
    config.ocr_mode = crate::OcrMode::Auto;
    config.ocr = None;
    config.use_layout_for_markdown = true;
    let content = build_two_page_text_pdf();

    let (model, attempts) = layout_model(vec![false]);
    let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
        .scope(
            true,
            layout_runner::STUB_LAYOUT_RUN.scope(
                model,
                PdfExtractor::new().extract_core_native(
                    PdfSource::Borrowed(&content),
                    "application/pdf",
                    &config,
                    None,
                ),
            ),
        )
        .await;
    let doc = result.expect("the native route extracts the document");

    assert_eq!(
        attempts_of(&attempts),
        [(0, Provider::Cpu)],
        "the layout model ran on CPU at once, with no retry"
    );
    let reads = calls();
    assert!(
        !reads.is_empty(),
        "the native formula pass read nothing: {:?}",
        doc.processing_warnings
    );
    assert!(
        reads.iter().all(|provider| *provider == Provider::Auto),
        "{reads:?} {:?}",
        doc.processing_warnings
    );
}

/// The same two-page PDF with its second page turned, so the Markdown layout run cannot feed OCR.
fn pdf_with_a_turned_second_page() -> Vec<u8> {
    let mut document = lopdf::Document::load_mem(&build_two_page_text_pdf()).expect("the fixture parses");
    let page_id = *document.get_pages().get(&2).expect("the fixture has a second page");
    document
        .get_object_mut(page_id)
        .and_then(lopdf::Object::as_dict_mut)
        .expect("the page is a dictionary")
        .set("Rotate", 90i64);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the fixture serializes");
    bytes
}

/// A mixed PDF: page 1 keeps its native text and page 2 is read by OCR. The Markdown layout run and the
/// layout run of the OCR pass end on different providers, because `fail_off_cpu` fails the automatic
/// provider in one of them. Each page's formulas must read on the provider that the layout run of its own
/// input ended on: the Markdown run for page 1, the OCR run for page 2.
async fn assert_each_page_reads_the_provider_of_its_own_layout_run(
    fail_off_cpu: [bool; 2],
    rtdetr_cpu_for_auto: bool,
    expected_attempts: &[(usize, Provider)],
    native_page: Provider,
    ocr_page: Provider,
) {
    begin();
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
    let mut config = config(None, None).with_plugin_set(plugins);
    config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![2] };
    config.use_cache = false;
    config.use_layout_for_markdown = true;
    config.ocr = Some(crate::core::config::OcrConfig {
        backend: BACKEND.to_string(),
        ..Default::default()
    });
    let content = pdf_with_a_turned_second_page();

    let (model, attempts) = layout_model(fail_off_cpu.to_vec());
    let result = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
        .scope(
            rtdetr_cpu_for_auto,
            layout_runner::STUB_LAYOUT_RUN.scope(
                model,
                PdfExtractor::new().extract_core_native(
                    PdfSource::Borrowed(&content),
                    "application/pdf",
                    &config,
                    None,
                ),
            ),
        )
        .await;
    let doc = result.expect("the mixed route extracts the document");

    assert_eq!(
        attempts_of(&attempts),
        expected_attempts,
        "two layout runs, one on each provider"
    );
    let warnings = &doc.processing_warnings;
    assert_eq!(
        calls_of_page(MARK),
        [native_page.clone(), native_page],
        "page 1, native: {warnings:?}"
    );
    assert_eq!(
        calls_of_page(SECOND_MARK),
        [ocr_page.clone(), ocr_page],
        "page 2, OCR: {warnings:?}"
    );
}

/// The Markdown run retries on CPU; the OCR run keeps the automatic provider.
#[tokio::test]
#[serial]
async fn a_mixed_pdf_reads_native_pages_on_the_markdown_run_cpu_retry_and_ocr_pages_on_their_own_run() {
    assert_each_page_reads_the_provider_of_its_own_layout_run(
        [true, false],
        false,
        &[(0, Provider::Auto), (0, Provider::Cpu), (1, Provider::Auto)],
        Provider::Cpu,
        Provider::Auto,
    )
    .await;
}

/// The OCR run retries on CPU; the Markdown run keeps the automatic provider.
#[tokio::test]
#[serial]
async fn a_mixed_pdf_reads_ocr_pages_on_the_ocr_run_cpu_retry_and_native_pages_on_the_markdown_run() {
    assert_each_page_reads_the_provider_of_its_own_layout_run(
        [false, true],
        false,
        &[(0, Provider::Auto), (1, Provider::Auto), (1, Provider::Cpu)],
        Provider::Auto,
        Provider::Cpu,
    )
    .await;
}

/// On macOS the RT-DETR model runs on CPU for an automatic provider, in the Markdown run and in the run
/// of the OCR pages alike. That choice is for the layout model alone: the formulas of both pages keep the
/// provider the configuration names. The test stands in for macOS with `STUB_RTDETR_CPU_FOR_AUTO`.
#[tokio::test]
#[serial]
async fn a_mixed_pdf_keeps_ocr_page_formulas_on_the_configured_provider_when_rtdetr_runs_on_cpu_for_auto() {
    assert_each_page_reads_the_provider_of_its_own_layout_run(
        [false, false],
        true,
        &[(0, Provider::Cpu), (1, Provider::Cpu)],
        Provider::Auto,
        Provider::Auto,
    )
    .await;
}

/// The whole-document OCR route runs its own layout run. When that run ends on CPU after its own retry,
/// the formulas of every page read on CPU, and a read that works adds no warning. The call that hands
/// the provider on sits in the route's body, so the test enters at the route with no layout inputs.
#[tokio::test]
#[serial]
async fn a_whole_document_route_reads_the_provider_its_own_layout_cpu_retry_ended_on() {
    begin();
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(Backend)]);
    let mut config = config(None, None).with_plugin_set(plugins);
    config.ocr.as_mut().expect("the route needs OCR").backend = BACKEND.to_string();

    let (model, attempts) = layout_model(vec![true]);
    // A platform where the layout model starts on the configured provider, so that it can retry on CPU. ~keep
    let out = layout_runner::STUB_RTDETR_CPU_FOR_AUTO
        .scope(
            false,
            layout_runner::STUB_LAYOUT_RUN.scope(
                model,
                run_ocr_with_layout(&fixture(), &config, None, None, None, None, None),
            ),
        )
        .await
        .expect("the whole-document route reads the page");

    assert_eq!(
        attempts_of(&attempts),
        [(0, Provider::Auto), (0, Provider::Cpu)],
        "the route's own layout run retried on CPU"
    );
    let mut warnings = out.document.map(|doc| doc.processing_warnings).unwrap_or_default();
    warnings.extend(out.layout_render_warnings);
    assert_eq!(calls(), vec![Provider::Cpu; 4], "{warnings:?}");
    assert!(formula_warnings(&warnings).is_empty(), "{warnings:?}");
}
