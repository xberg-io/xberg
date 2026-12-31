//! Layout detection runner for PDF pages.
//!
//! Renders pages of a PDF document in chunks, runs the layout engine on each
//! chunk in sequence, and converts pixel-space detections to PDF
//! coordinate–space [`PageLayoutResult`] values.
//!
//! Chunked rendering+detection keeps the inference working set proportional to
//! `LAYOUT_BATCH_CHUNK_SIZE` images plus the ONNX batch tensor, rather than
//! requiring the whole document's rasterised frames to be live simultaneously.
//! Each chunk is charged against `max_content_size` on its own: the rasters of
//! earlier chunks are already-assembled output, so charging them too would turn
//! a byte limit into a page limit (GH#1721). Pages render one at a time and a
//! chunk closes before the page that would push its rasters past the budget, so
//! a document of large scans runs in smaller chunks instead of failing whole.
//!
//! The resulting images, page metadata, layout hints, and raw detections feed
//! both native markdown structure recovery and OCR layout assembly.

#[cfg(async_native)]
use super::ocr::page_permits::{PageHold, PageRasterPool, process_page_raster_pool};

#[cfg(async_native)]
struct LayoutRenderRequest {
    pages: usize,
    grant: tokio::sync::oneshot::Sender<crate::Result<PageHold>>,
}

#[cfg(async_native)]
struct LayoutRenderAdmission {
    capacity: usize,
    requests: tokio::sync::mpsc::Sender<LayoutRenderRequest>,
}

#[cfg(async_native)]
impl LayoutRenderAdmission {
    fn acquire(&self, pages: usize) -> crate::Result<PageHold> {
        self.check_owner()?;
        if pages > self.capacity {
            return Err(crate::XbergError::Other(
                "layout render window exceeds the raster pool capacity".into(),
            ));
        }
        if pages == 0 {
            return Ok(None);
        }
        let (grant, permit) = tokio::sync::oneshot::channel();
        self.requests
            .try_send(LayoutRenderRequest { pages, grant })
            .map_err(|_| crate::XbergError::Cancelled)?;
        permit.blocking_recv().map_err(|_| crate::XbergError::Cancelled)?
    }

    fn check_owner(&self) -> crate::Result<()> {
        if self.requests.is_closed() {
            return Err(crate::XbergError::Cancelled);
        }
        Ok(())
    }
}

#[cfg(async_native)]
async fn run_with_layout_render_admission<T: Send + 'static>(
    pool: std::sync::Arc<PageRasterPool>,
    cancel: Option<&crate::cancellation::CancellationToken>,
    #[cfg(test)] observed_requests: Option<&tokio::sync::mpsc::UnboundedSender<(usize, bool)>>,
    work: impl FnOnce(&LayoutRenderAdmission) -> crate::Result<T> + Send + 'static,
) -> crate::Result<T> {
    let (requests, mut pending) = tokio::sync::mpsc::channel::<LayoutRenderRequest>(1);
    let admission = LayoutRenderAdmission {
        capacity: pool.capacity(),
        requests,
    };
    // A worker waiting here must leave Tokio's blocking pool free for OCR that holds permits.
    let worker = super::spawn_pdf_blocking_until_stopped(cancel, move || work(&admission));
    tokio::pin!(worker);
    loop {
        let request = tokio::select! {
            result = &mut worker => return result,
            request = pending.recv() => request,
        };
        let Some(request) = request else {
            return worker.await;
        };
        let acquire = pool.acquire(request.pages, cancel);
        #[cfg(test)]
        let acquire = async {
            use std::future::{Future as _, poll_fn};

            let mut receipt = observed_requests;
            let mut acquire = std::pin::pin!(acquire);
            poll_fn(|context| {
                let result = acquire.as_mut().poll(context);
                if let Some(observed) = receipt.take() {
                    let _ = observed.send((request.pages, result.is_pending()));
                }
                result
            })
            .await
        };
        let permit = tokio::select! {
            result = &mut worker => return result,
            permit = acquire => permit,
        };
        let _ = request.grant.send(permit);
    }
}

#[cfg(all(test, feature = "layout-detection"))]
pub(super) mod inference_receipts {
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex, OnceLock},
    };

    pub(super) type Batches = Arc<Mutex<Vec<Vec<usize>>>>;

    fn registrations() -> &'static Mutex<HashMap<bytes::Bytes, Batches>> {
        static REGISTRATIONS: OnceLock<Mutex<HashMap<bytes::Bytes, Batches>>> = OnceLock::new();
        REGISTRATIONS.get_or_init(Mutex::default)
    }

    pub(in crate::extractors::pdf) struct Scope {
        source: bytes::Bytes,
        batches: Batches,
    }

    impl Scope {
        pub(in crate::extractors::pdf) fn begin(source: &[u8]) -> Self {
            let source = bytes::Bytes::copy_from_slice(source);
            let batches = Arc::new(Mutex::new(Vec::new()));
            let mut registrations = registrations().lock().expect("layout receipt lock");
            assert!(!registrations.contains_key(&source), "duplicate layout receipt");
            registrations.insert(source.clone(), Arc::clone(&batches));
            Self { source, batches }
        }

        pub(in crate::extractors::pdf) fn batches(&self) -> Vec<Vec<usize>> {
            self.batches.lock().expect("layout batches lock").clone()
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            registrations()
                .lock()
                .expect("layout receipt lock")
                .remove(&self.source);
        }
    }

    pub(super) fn for_source(source: &[u8]) -> Option<Batches> {
        registrations()
            .lock()
            .expect("layout receipt lock")
            .get(source)
            .cloned()
    }

    pub(super) fn record(batches: &Batches, pages: Vec<usize>) {
        batches.lock().expect("layout batches lock").push(pages);
    }
}

/// Maximum number of pages sent to the layout model in a single ONNX call.
///
/// Each chunk requires:  chunk_size × 3 × 640 × 640 × 4 bytes ≈ 4.9 MB × chunk_size
/// for the batch tensor.  8 pages ≈ 39 MB vs 214 pages ≈ 1.05 GB without chunking.
#[cfg(feature = "layout-detection")]
const LAYOUT_BATCH_CHUNK_SIZE: usize = 8;

/// Small white raster used when one page cannot be rendered.
///
/// Keeping a page-aligned placeholder lets downstream OCR reuse every other
/// rendered page without retrying the entire document. The matching detection
/// result is empty and uses these same dimensions.
#[cfg(feature = "layout-detection")]
pub(super) const FAILED_RENDER_PLACEHOLDER_SIDE: u32 = 64;

#[cfg(feature = "layout-detection")]
use crate::{
    Result, XbergError,
    core::config::{
        ExtractionConfig,
        acceleration::AccelerationConfig,
        layout::{LayoutDetectionConfig, LayoutStrategy},
    },
    extractors::pdf::layout_hints::pixel_detection_to_layout_hints_pdf_space,
    pdf::layout_gate::PageGateDecision,
    pdf::structure::types::{LayoutHint, PageLayoutResult},
};

/// How [`run_layout_for_pdf_pages`] treats pages the `Auto` gate skips.
///
/// The markdown path only needs rasters for pages the model inspects, so it
/// skips rendering entirely. The OCR path reuses the layout pass's rasters as
/// OCR input images, so gated pages must still render; only inference is
/// skipped there.
#[cfg(feature = "layout-detection")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GatedPageHandling {
    /// Skip both the raster render and model inference for gated pages.
    ///
    /// The page-aligned output still carries a small white placeholder image
    /// for gated pages (see [`render_failure_placeholder`]); downstream
    /// markdown consumers never read it because gated pages have no hints.
    SkipRender,
    /// [`Self::SkipRender`] for gated pages, but every rendered raster is kept, because OCR may
    /// reuse them: a pruned page makes OCR render its own, which changes the OCR text.
    SkipRenderKeepRasters,
    /// Render the page raster but skip model inference for gated pages.
    ///
    /// Only the OCR entry point constructs this, so builds without an OCR
    /// feature see the variant as unused.
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    RenderWithoutInference,
}

/// Page-aligned layout pass data: `(images, results, hints_per_page,
/// detections_per_page)`, one entry per page at every index.
///
/// - `images[i]` is the rendered RGB image for page `i`, or a small white
///   placeholder when the page failed to render or the `Auto` gate skipped it
///   on the markdown path.
/// - `results[i]` holds per-region detection metadata in PDF coordinate space.
/// - `hints_per_page[i]` holds the layout hints for page `i` (empty for
///   render-failed, gate-skipped, and no-detection pages).
/// - `detections_per_page[i]` preserves pixel-space detections for OCR layout
///   assembly (empty for render-failed and gate-skipped pages).
#[cfg(feature = "layout-detection")]
type LayoutForMarkdownOutput = (
    Vec<std::sync::Arc<image::RgbImage>>,
    Vec<PageLayoutResult>,
    Vec<Vec<LayoutHint>>,
    Vec<crate::layout::DetectionResult>,
);

/// Layout pass outcome plus the `Auto` gate's per-page decisions.
///
/// `data` is `None` when the gate skipped every page (the caller proceeds
/// exactly as if layout were off). `gate_decisions` is `None` under strategy
/// `Always` and always present under `Auto`, including the all-gated case, so
/// gate behavior stays auditable from extraction metadata.
#[cfg(feature = "layout-detection")]
pub(super) struct LayoutRunOutput {
    pub data: Option<LayoutForMarkdownOutput>,
    pub gate_decisions: Option<Vec<PageGateDecision>>,
    pub raster_dpis: crate::pdf::render::OcrRasterDpis,
    pub rendered_pages: Vec<bool>,
    /// Positions of the pages whose raster was rendered without an image that exceeded the image
    /// budget: layout geometry may use them, but OCR and the readers of raster crops must not.
    pub degraded_pages: Vec<usize>,
}

#[cfg(feature = "layout-detection")]
struct RenderedLayoutPage {
    page_index: usize,
    page_width_pts: f32,
    page_height_pts: f32,
    page_origin_pts: (f32, f32),
    rotation: u32,
    image: Option<image::RgbImage>,
    raster_dpi: Option<crate::pdf::render::OcrRasterDpi>,
    /// `false` when the `Auto` gate skipped this page: it stays out of the
    /// ONNX batch and keeps an empty detection, exactly like a page where the
    /// model ran and found nothing.
    run_inference: bool,
    /// `Some(reason)` when `image` is `None` because rendering, OCR rotation
    /// normalization, or PNG decode failed for this page (#196). `None` for
    /// gate-skipped pages, which have no render attempt and no failure.
    render_failure: Option<String>,
    /// Set when the raster was rendered without the page images that exceeded the render budget.
    degraded_render: Option<String>,
    /// The CropBox in raster pixels when it trims the rendered MediaBox; the model sees only it.
    inference_crop: Option<PixelRect>,
}

/// A raster rectangle `(x, y, width, height)` in pixels, y down.
#[cfg(feature = "layout-detection")]
type PixelRect = (u32, u32, u32, u32);

#[cfg(feature = "layout-detection")]
struct AssembledLayoutPage {
    image: image::RgbImage,
    render_failed: bool,
    result: PageLayoutResult,
    hints: Vec<LayoutHint>,
    detection: crate::layout::DetectionResult,
}

#[cfg(feature = "layout-detection")]
const LAYOUT_INFERENCE_RUN_ERROR_PREFIX: &str =
    "layout runner: batch detection failed: inference error: inference run failed:";

/// A successful layout pass and the effective execution provider used for
/// downstream layout-aware models.
#[cfg(feature = "layout-detection")]
#[derive(Debug)]
pub(super) struct LayoutAttempt<T> {
    pub(super) output: T,
    pub(super) acceleration_override: Option<AccelerationConfig>,
    pub(super) warning: Option<crate::types::ProcessingWarning>,
}

#[cfg(feature = "layout-detection")]
fn run_layout_with_auto_cpu_retry<T>(
    layout_config: &LayoutDetectionConfig,
    execution_provider_overridden: bool,
    initial_acceleration_override: Option<AccelerationConfig>,
    mut run_once: impl FnMut(&LayoutDetectionConfig) -> Result<T>,
) -> Result<LayoutAttempt<T>> {
    use crate::inference::discovery::{CpuRetryFailure, cpu_recovery_warning, cpu_retry_acceleration};

    let initial_acceleration = initial_acceleration_override
        .clone()
        .or_else(|| layout_config.acceleration.clone());
    let is_inference_run_error = |error: &XbergError| matches!(error, XbergError::Other(message) if message.starts_with(LAYOUT_INFERENCE_RUN_ERROR_PREFIX));
    let outcome = crate::inference::discovery::run_with_auto_cpu_retry(
        initial_acceleration.as_ref(),
        execution_provider_overridden,
        is_inference_run_error,
        |acceleration| {
            let mut attempt_config = layout_config.clone();
            attempt_config.acceleration = acceleration.cloned();
            run_once(&attempt_config)
        },
    );
    match outcome {
        Ok((output, None)) => Ok(LayoutAttempt {
            output,
            acceleration_override: initial_acceleration_override,
            warning: None,
        }),
        Ok((output, Some(initial_error))) => Ok(LayoutAttempt {
            output,
            acceleration_override: Some(cpu_retry_acceleration()),
            warning: Some(cpu_recovery_warning("layout", "layout inference", &initial_error)),
        }),
        Err(CpuRetryFailure::Initial(error)) => {
            match crate::inference::discovery::explicit_provider_note(initial_acceleration.as_ref()) {
                Some(note) => Err(XbergError::Other(format!("{error}; {note}"))),
                None => Err(error),
            }
        }
        Err(CpuRetryFailure::Retried { initial, cpu }) => Err(XbergError::Other(format!(
            "layout runner: CPU retry failed after automatic-provider inference run failure; \
             initial error: {initial}; CPU retry error: {cpu}"
        ))),
    }
}

#[cfg(all(test, target_os = "macos", feature = "layout-detection"))]
fn rtdetr_acceleration_override(
    layout_config: &LayoutDetectionConfig,
    execution_provider_overridden: bool,
) -> Option<AccelerationConfig> {
    rtdetr_acceleration_override_on(
        layout_config,
        execution_provider_overridden,
        rtdetr_runs_on_cpu_for_auto(),
    )
}

/// Whether RT-DETR runs on CPU for an unset or automatic provider, as it does on macOS. A test sets
/// `STUB_RTDETR_CPU_FOR_AUTO` to stand in for macOS. ~keep
#[cfg(feature = "layout-detection")]
fn rtdetr_runs_on_cpu_for_auto() -> bool {
    #[cfg(test)]
    if let Ok(stubbed) = STUB_RTDETR_CPU_FOR_AUTO.try_with(|stubbed| *stubbed) {
        return stubbed;
    }
    cfg!(target_os = "macos")
}

/// The provider override of a layout run that its formulas follow, for the native route and for the OCR
/// pages of a mixed PDF. A CPU retry moves them. The CPU choice of RT-DETR for an automatic provider does
/// not: it is made for the layout model alone, and these formulas keep the provider the configuration names.
/// The whole-document OCR routes (default pipeline, explicit pipeline, single backend) do not call this.
/// They read their formulas on the override of the layout run they use, their own or one the native route
/// hands in, as it stands. So on macOS with an automatic provider their formulas read on CPU. ~keep
#[cfg(all(feature = "layout-detection", feature = "formula-recognition"))]
pub(super) fn formula_acceleration_override(
    config: &crate::core::config::ExtractionConfig,
    acceleration_override: Option<AccelerationConfig>,
) -> Option<AccelerationConfig> {
    let layout = config.resolved_layout_config()?;
    let execution_provider_overridden = crate::inference::discovery::execution_provider_override().is_some();
    let cpu_for_auto = rtdetr_runs_on_cpu_for_auto();
    if rtdetr_acceleration_override_on(&layout, execution_provider_overridden, cpu_for_auto).is_some() {
        None
    } else {
        acceleration_override
    }
}

#[cfg(feature = "layout-detection")]
fn rtdetr_acceleration_override_on(
    layout_config: &LayoutDetectionConfig,
    execution_provider_overridden: bool,
    cpu_for_auto: bool,
) -> Option<AccelerationConfig> {
    if execution_provider_overridden {
        return None;
    }
    let effective =
        crate::layout::models::rtdetr::effective_acceleration_on(layout_config.acceleration.as_ref(), cpu_for_auto);
    if effective.as_ref() == layout_config.acceleration.as_ref() {
        None
    } else {
        effective
    }
}

/// Combines the CPU-retry recovery warning with the page-render-failure
/// warning (#196) into the single slot callers observe. Both can fire
/// together (an automatic-provider retry that also hit unrenderable pages),
/// so their messages are concatenated rather than one silently discarding
/// the other.
#[cfg(feature = "layout-detection")]
fn combine_layout_warnings(
    outer: Option<crate::types::ProcessingWarning>,
    inner: Option<crate::types::ProcessingWarning>,
) -> Option<crate::types::ProcessingWarning> {
    match (outer, inner) {
        (Some(outer), Some(inner)) => Some(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("layout"),
            message: std::borrow::Cow::Owned(format!("{}; {}", outer.message, inner.message)),
        }),
        (Some(warning), None) | (None, Some(warning)) => Some(warning),
        (None, None) => None,
    }
}

#[cfg(feature = "layout-detection")]
fn merge_render_warning(
    attempt: LayoutAttempt<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)>,
) -> LayoutAttempt<LayoutRunOutput> {
    let LayoutAttempt {
        output: (output, render_warning),
        acceleration_override,
        warning,
    } = attempt;
    LayoutAttempt {
        output,
        acceleration_override,
        warning: combine_layout_warnings(warning, render_warning),
    }
}

/// Runs the layout pass and returns it paired with the warnings of its page
/// renders, for the caller to add to the document's `processing_warnings`.
#[cfg(all(test, feature = "layout-detection"))]
async fn run_layout_for_pdf_pages_async(
    content: &[u8],
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
    security_limits: &crate::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> Result<(LayoutAttempt<LayoutRunOutput>, Vec<crate::types::ProcessingWarning>)> {
    run_layout_for_pdf_pages_async_with_pages(
        bytes::Bytes::copy_from_slice(content),
        layout_config,
        thread_budget,
        gated_handling,
        RenderBudget {
            security_limits,
            images_config,
            render_warnings: None,
        },
        None,
        crate::pdf::native::PdfReopen {
            limits: crate::pdf::native::limits::native_limits(Some(security_limits), None),
            ..Default::default()
        },
        None,
    )
    .await
}

#[cfg(feature = "layout-detection")]
#[allow(clippy::too_many_arguments)]
async fn run_layout_for_pdf_pages_async_with_pages(
    content: bytes::Bytes,
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    reopen: crate::pdf::native::PdfReopen,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<(LayoutAttempt<LayoutRunOutput>, Vec<crate::types::ProcessingWarning>)> {
    #[cfg(test)]
    if let Some(selection) = pages
        && let Ok(detection) = TEST_SELECTED_PAGE_DETECTIONS.try_with(Clone::clone)
    {
        return Ok(test_selected_page_layout(selection, detection, gated_handling));
    }
    #[cfg(feature = "tokio-runtime")]
    {
        let owned_content = content;
        let owned_config = layout_config.clone();
        let owned_limits = budget.security_limits.clone();
        let owned_images_config = budget.images_config.cloned();
        let owned_pages = pages.cloned();
        let owned_cancel = cancel.cloned();
        #[cfg(test)]
        let stub_run = STUB_LAYOUT_RUN.try_with(Clone::clone).ok();
        let cpu_for_auto = rtdetr_runs_on_cpu_for_auto();
        #[cfg(all(test, async_native))]
        let test_render = layout_render_permits_tests::for_source(&owned_content);
        #[cfg(all(test, async_native))]
        let model_stub = test_render.is_some();
        #[cfg(all(test, async_native))]
        let reopen = match test_render.as_ref() {
            Some(test) => test.reopen(reopen),
            None => reopen,
        };
        let work = move |#[cfg(async_native)] admission: &LayoutRenderAdmission| {
            let execution_provider_overridden = crate::inference::discovery::execution_provider_override().is_some();
            let acceleration_override =
                rtdetr_acceleration_override_on(&owned_config, execution_provider_overridden, cpu_for_auto);
            let render_warnings = crate::core::diagnostics::RenderWarnings::default();
            let result = run_layout_with_auto_cpu_retry(
                &owned_config,
                execution_provider_overridden,
                acceleration_override,
                |attempt_config| {
                    #[cfg(test)]
                    if let Some(run) = &stub_run {
                        return run(attempt_config);
                    }
                    run_layout_for_pdf_pages_inner(
                        owned_content.clone(),
                        attempt_config,
                        thread_budget,
                        gated_handling,
                        RenderBudget {
                            security_limits: &owned_limits,
                            images_config: owned_images_config.as_ref(),
                            render_warnings: Some(&render_warnings),
                        },
                        owned_pages.as_ref(),
                        reopen.clone(),
                        owned_cancel.as_ref(),
                        #[cfg(async_native)]
                        Some(admission),
                        #[cfg(all(test, async_native))]
                        model_stub,
                    )
                },
            )
            .map(merge_render_warning);
            Ok::<_, crate::XbergError>((result, render_warnings.take()))
        };
        #[cfg(all(test, async_native))]
        let pool = test_render
            .as_ref()
            .map_or_else(process_page_raster_pool, |test| test.pool.clone());
        #[cfg(all(not(test), async_native))]
        let pool = process_page_raster_pool();
        #[cfg(async_native)]
        let (result, glyph_drop_warnings) = run_with_layout_render_admission(
            pool,
            cancel,
            #[cfg(test)]
            test_render.as_ref().map(|test| &test.requests),
            work,
        )
        .await?;
        #[cfg(not(async_native))]
        let (result, glyph_drop_warnings) = tokio::task::spawn_blocking(work)
            .await
            .map_err(crate::core::runtime::join_error)??;
        result.map(|attempt| (attempt, glyph_drop_warnings))
    }
}

#[cfg(all(test, feature = "layout-detection"))]
tokio::task_local! {
    pub(super) static TEST_SELECTED_PAGE_DETECTIONS: crate::layout::DetectionResult;
}

#[cfg(all(test, feature = "layout-detection", feature = "tokio-runtime"))]
pub(crate) fn inherit_test_selected_page_detections<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    let detection = TEST_SELECTED_PAGE_DETECTIONS.try_with(Clone::clone).ok();
    async move {
        match detection {
            Some(detection) => TEST_SELECTED_PAGE_DETECTIONS.scope(detection, future).await,
            None => future.await,
        }
    }
}

// A test double for the layout model run: when a task sets it with `scope`, every attempt of a layout run that
// the task awaits calls it instead of the model, with the config of that attempt. A double that fails on the
// first provider and succeeds on CPU forces the layout stage through its real CPU retry. The run reads it
// before it enters the blocking worker, so no other task sees it. ~keep
#[cfg(all(test, feature = "layout-detection"))]
tokio::task_local! {
    pub(super) static STUB_LAYOUT_RUN: StubLayoutRun;
}

// A test double for the platform: `true` makes RT-DETR run on CPU for an automatic provider, as on macOS. ~keep
#[cfg(all(test, feature = "layout-detection"))]
tokio::task_local! {
    pub(super) static STUB_RTDETR_CPU_FOR_AUTO: bool;
}

#[cfg(all(test, feature = "layout-detection"))]
pub(super) type StubLayoutRun = std::sync::Arc<
    dyn Fn(&LayoutDetectionConfig) -> Result<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)> + Send + Sync,
>;

/// The error a failed model run returns, which the layout stage treats as retryable on CPU. ~keep
#[cfg(all(
    test,
    paddle_ocr,
    feature = "layout-detection",
    feature = "ocr",
    feature = "formula-recognition"
))]
pub(super) fn stub_inference_run_error() -> XbergError {
    XbergError::Other(format!("{LAYOUT_INFERENCE_RUN_ERROR_PREFIX} stub model run failed"))
}

/// The output of a layout run that found one `detection` on each page, in order, with the `image` it shows. ~keep
#[cfg(all(test, feature = "layout-detection"))]
#[allow(dead_code)]
pub(super) fn stub_layout_output(pages: Vec<(image::RgbImage, crate::layout::DetectionResult)>) -> LayoutRunOutput {
    let (mut images, mut results, mut hints, mut detections) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let rendered_pages = vec![true; pages.len()];
    for (page_index, (image, detection)) in pages.into_iter().enumerate() {
        let page = RenderedLayoutPage {
            page_index,
            page_width_pts: 612.,
            page_height_pts: 792.,
            page_origin_pts: (0.0, 0.0),
            rotation: 0,
            image: Some(image),
            raster_dpi: None,
            run_inference: true,
            render_failure: None,
            degraded_render: None,
            inference_crop: None,
        };
        let page = assemble_layout_page(page, Some(detection));
        images.push(std::sync::Arc::new(page.image));
        results.push(page.result);
        hints.push(page.hints);
        detections.push(page.detection);
    }
    LayoutRunOutput {
        data: Some((images, results, hints, detections)),
        gate_decisions: None,
        raster_dpis: Default::default(),
        rendered_pages,
        degraded_pages: Vec::new(),
    }
}

#[cfg(all(test, feature = "layout-detection"))]
fn test_selected_page_layout(
    selection: &crate::core::layout_pages::LayoutPageSelection,
    detection: crate::layout::DetectionResult,
    gated_handling: GatedPageHandling,
) -> (LayoutAttempt<LayoutRunOutput>, Vec<crate::types::ProcessingWarning>) {
    assert!(selection.contains_index(0), "the actual test PDF page must be selected");
    let page = RenderedLayoutPage {
        page_index: 0,
        page_width_pts: 612.,
        page_height_pts: 792.,
        page_origin_pts: (0.0, 0.0),
        rotation: 0,
        image: Some(image::RgbImage::new(detection.page_width, detection.page_height)),
        raster_dpi: None,
        run_inference: true,
        render_failure: None,
        degraded_render: None,
        inference_crop: None,
    };
    let page = assemble_layout_page(page, Some(detection));
    let image = ChunkedLayout::with_capacity(1, gated_handling.prunes_unread_rasters()).retain_raster(
        page.image,
        &page.hints,
        page.render_failed,
    );
    let output = LayoutRunOutput {
        data: Some((vec![image], vec![page.result], vec![page.hints], vec![page.detection])),
        gate_decisions: Some(explicit_page_decisions(selection, 1)),
        raster_dpis: Default::default(),
        rendered_pages: vec![true],
        degraded_pages: Vec::new(),
    };
    (
        LayoutAttempt {
            output,
            acceleration_override: None,
            warning: None,
        },
        Vec::new(),
    )
}

#[cfg(feature = "layout-detection")]
fn validate_batch_cardinality(expected: usize, actual: usize) -> Result<()> {
    if actual == expected {
        return Ok(());
    }

    Err(XbergError::Other(format!(
        "layout runner: batch detection returned {actual} results for {expected} rendered pages"
    )))
}

#[cfg(feature = "layout-detection")]
pub(super) fn render_failure_placeholder() -> image::RgbImage {
    image::RgbImage::from_pixel(
        FAILED_RENDER_PLACEHOLDER_SIDE,
        FAILED_RENDER_PLACEHOLDER_SIDE,
        image::Rgb([u8::MAX; 3]),
    )
}

#[cfg(feature = "layout-detection")]
fn displayed_page_dimensions(width: f32, height: f32, rotation_degrees: u32) -> (f32, f32) {
    match rotation_degrees % 360 {
        90 | 270 => (height, width),
        _ => (width, height),
    }
}

/// Run the `Auto` gate over every page, or `None` under strategy `Always`.
#[cfg(feature = "layout-detection")]
fn auto_gate_decisions(
    doc: &xberg_native_pdf::PdfDocument,
    layout_config: &LayoutDetectionConfig,
    page_count: usize,
) -> Option<Vec<PageGateDecision>> {
    match layout_config.strategy {
        LayoutStrategy::Always => None,
        LayoutStrategy::Auto => {
            let decisions = crate::pdf::layout_gate::decide_pages(doc, page_count, layout_config.auto_graphics_pages);
            let selected = decisions.iter().filter(|decision| decision.run_layout).count();
            tracing::info!(
                pages = page_count,
                selected,
                skipped = page_count - selected,
                "layout gate: auto strategy page selection"
            );
            Some(decisions)
        }
    }
}

#[cfg(feature = "layout-detection")]
fn explicit_page_decisions(
    selection: &crate::core::layout_pages::LayoutPageSelection,
    page_count: usize,
) -> Vec<PageGateDecision> {
    (0..page_count)
        .map(|index| {
            let selected = selection.contains_index(index);
            PageGateDecision {
                run_layout: selected,
                reason: if selected {
                    crate::pdf::layout_gate::GateReason::ExplicitSelection
                } else {
                    crate::pdf::layout_gate::GateReason::ExplicitExclusion
                },
            }
        })
        .collect()
}

/// Whether the `Auto` gate selected `page_index` for the model.
///
/// `None` gate decisions (strategy `Always`) select every page; a page index
/// beyond the decision vector also runs, so a gate bug can only ever cost
/// speed, never coverage.
#[cfg(feature = "layout-detection")]
fn gate_selects_page(gate_decisions: Option<&[PageGateDecision]>, page_index: usize) -> bool {
    gate_decisions.is_none_or(|decisions| decisions.get(page_index).is_none_or(|decision| decision.run_layout))
}

/// The two render-budget inputs that always travel together: the hard safety ceiling and the
/// caller's DPI preferences. Bundled because threading #1577's `images_config` beside
/// `security_limits` pushed these two signatures past clippy's argument limit, and because
/// passing one without the other is never correct -- a caller that clamps dimensions must also
/// honour the configured DPI, or the clamp is computed against a resolution nothing renders at.
/// The layout runner passes the pair through to the renderer. ~keep
#[cfg(feature = "layout-detection")]
#[derive(Clone, Copy)]
struct RenderBudget<'a> {
    security_limits: &'a crate::security::SecurityLimits,
    images_config: Option<&'a crate::core::config::ImageExtractionConfig>,
    /// Receives the warnings of the renders, in page order.
    render_warnings: Option<&'a crate::core::diagnostics::RenderWarnings>,
}

#[cfg(feature = "layout-detection")]
impl RenderBudget<'_> {
    fn report(&self, warnings: Vec<crate::types::ProcessingWarning>) {
        if let Some(sink) = self.render_warnings {
            sink.extend(warnings);
        }
    }
}

#[cfg(all(test, feature = "layout-detection"))]
fn render_layout_chunk(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    chunk_start: usize,
    chunk_end: usize,
    gate_decisions: Option<&[PageGateDecision]>,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
) -> Vec<RenderedLayoutPage> {
    let mut warnings = Vec::new();
    let pages = (chunk_start..chunk_end)
        .map(|page_index| {
            render_layout_slot(
                doc,
                page_rotations,
                page_index,
                gate_decisions,
                gated_handling,
                budget,
                &mut warnings,
            )
        })
        .collect();
    budget.report(warnings);
    pages
}

#[cfg(feature = "layout-detection")]
fn render_layout_slot(
    doc: &xberg_native_pdf::PdfDocument,
    page_rotations: &[u32],
    page_index: usize,
    gate_decisions: Option<&[PageGateDecision]>,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> RenderedLayoutPage {
    let (page_origin_pts, (media_width, media_height)) = doc
        .get_page_media_box(page_index)
        .map(|(llx, lly, urx, ury)| ((llx.min(urx), lly.min(ury)), ((urx - llx).abs(), (ury - lly).abs())))
        .unwrap_or(((0.0, 0.0), (612.0, 792.0)));
    let rotation = page_rotations.get(page_index).copied().unwrap_or(0);
    let normalize_for_ocr = gated_handling == GatedPageHandling::RenderWithoutInference;
    let (page_width_pts, page_height_pts) = if normalize_for_ocr {
        (media_width, media_height)
    } else {
        displayed_page_dimensions(media_width, media_height, rotation)
    };
    let run_inference = gate_selects_page(gate_decisions, page_index);
    let skip_render = !run_inference
        && matches!(
            gated_handling,
            GatedPageHandling::SkipRender | GatedPageHandling::SkipRenderKeepRasters
        );
    let (image, render_failure, raster_dpi, degraded_render) = if skip_render {
        (None, None, None, None)
    } else {
        match render_layout_page(
            doc,
            page_index,
            page_width_pts,
            page_height_pts,
            rotation,
            normalize_for_ocr,
            budget,
            warnings,
        ) {
            Ok((image, dpi, degraded)) => (Some(image), None, dpi, degraded),
            Err(reason) => (None, Some(reason), None, None),
        }
    };

    let inference_crop = if normalize_for_ocr || rotation % 360 != 0 {
        None
    } else {
        image.as_ref().and_then(|image| visible_crop_px(doc, page_index, image))
    };
    RenderedLayoutPage {
        page_index,
        page_width_pts,
        page_height_pts,
        page_origin_pts,
        rotation,
        image,
        raster_dpi,
        run_inference,
        render_failure,
        degraded_render,
        inference_crop,
    }
}

/// The bytes a chunk charges in [`detect_layout_chunk`]: every raster it holds, plus the largest
/// inference crop among the pages that enter the model.
#[cfg(feature = "layout-detection")]
#[derive(Clone, Copy, Default)]
struct ChunkFootprint {
    raster_bytes: u64,
    largest_crop_bytes: u64,
    infers: bool,
}

#[cfg(feature = "layout-detection")]
impl ChunkFootprint {
    fn of_page(page: &RenderedLayoutPage) -> Result<Self> {
        let raster_bytes = match page.image.as_ref() {
            Some(image) => {
                let (width, height) = image.dimensions();
                crate::layout::engine::live_raster_bytes(std::iter::once(image), width, height)?
            }
            None => 0,
        };
        let infers = enters_inference_batch(page);
        let largest_crop_bytes = if infers {
            inference_crop_bytes(std::slice::from_ref(page), &[0])?
        } else {
            0
        };
        Ok(Self {
            raster_bytes,
            largest_crop_bytes,
            infers,
        })
    }

    fn with(self, page: Self) -> Option<Self> {
        Some(Self {
            raster_bytes: self.raster_bytes.checked_add(page.raster_bytes)?,
            largest_crop_bytes: self.largest_crop_bytes.max(page.largest_crop_bytes),
            infers: self.infers || page.infers,
        })
    }

    /// Whether [`detect_layout_chunk`] admits a chunk of this footprint. It fails exactly when a
    /// one-page batch holding the largest crop does not fit beside the chunk's rasters, since a
    /// smaller batch is what it falls back to; a chunk with no inference page charges nothing.
    fn fits(self, security_limits: &crate::security::SecurityLimits) -> bool {
        !self.infers
            || self
                .raster_bytes
                .checked_add(self.largest_crop_bytes)
                .is_some_and(|live| {
                    crate::layout::engine::validate_layout_inference_peak(1, 1, live, 1, security_limits).is_ok()
                })
    }
}

/// Page-aligned output of every chunk the layout pass has detected and assembled.
#[cfg(feature = "layout-detection")]
struct ChunkedLayout {
    images: Vec<std::sync::Arc<image::RgbImage>>,
    layout_results: Vec<PageLayoutResult>,
    hints: Vec<Vec<LayoutHint>>,
    detections: Vec<crate::layout::DetectionResult>,
    render_failures: Vec<String>,
    degraded_renders: Vec<String>,
    /// Positions of the pages in `degraded_renders`, in raster order.
    degraded_pages: Vec<usize>,
    raster_dpis: crate::pdf::render::OcrRasterDpis,
    rendered_pages: Vec<bool>,
    prune_unread_rasters: bool,
    raster_stats: RasterRetention,
}

/// The one raster every pruned page shares. Pruning is recognised by this allocation, never by
/// pixel size: a small real page can render at exactly the placeholder's dimensions.
#[cfg(feature = "layout-detection")]
pub(super) fn pruned_raster() -> std::sync::Arc<image::RgbImage> {
    static PRUNED: std::sync::OnceLock<std::sync::Arc<image::RgbImage>> = std::sync::OnceLock::new();
    std::sync::Arc::clone(PRUNED.get_or_init(|| std::sync::Arc::new(render_failure_placeholder())))
}

/// Whether any page's raster was replaced by the placeholder after detection: OCR cannot reuse
/// such a page's raster or detections.
#[cfg(feature = "layout-detection")]
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(super) fn layout_rasters_pruned(images: &[std::sync::Arc<image::RgbImage>]) -> bool {
    let pruned = pruned_raster();
    images.iter().any(|image| std::sync::Arc::ptr_eq(image, &pruned))
}

/// What the layout pass kept of its page rasters, against what it rendered.
#[cfg(feature = "layout-detection")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct RasterRetention {
    rendered_bytes: usize,
    retained_bytes: usize,
    retained_pages: usize,
    pruned_pages: usize,
}

/// Whether a page's raster can still be read after the layout pass: region validation and the
/// table model read table and picture regions, VLM regions read tables, pictures and complex
/// layouts, and formula recognition reads formula regions. A page with none of them is read by
/// nothing on the native path.
#[cfg(feature = "layout-detection")]
fn raster_has_native_reader(hints: &[LayoutHint]) -> bool {
    use crate::pdf::structure::types::LayoutHintClass;

    hints.iter().any(|hint| {
        matches!(
            hint.class_name,
            LayoutHintClass::Table | LayoutHintClass::Picture | LayoutHintClass::Formula | LayoutHintClass::Other
        )
    })
}

#[cfg(feature = "layout-detection")]
impl ChunkedLayout {
    fn with_capacity(page_count: usize, prune_unread_rasters: bool) -> Self {
        Self {
            prune_unread_rasters,
            raster_stats: RasterRetention::default(),
            images: Vec::with_capacity(page_count),
            layout_results: Vec::with_capacity(page_count),
            hints: Vec::with_capacity(page_count),
            detections: Vec::with_capacity(page_count),
            render_failures: Vec::new(),
            degraded_renders: Vec::new(),
            degraded_pages: Vec::new(),
            raster_dpis: crate::pdf::render::OcrRasterDpis::new(),
            rendered_pages: Vec::with_capacity(page_count),
        }
    }

    fn record_render(&mut self, page: &RenderedLayoutPage) {
        if page.degraded_render.is_some() {
            self.degraded_pages.push(self.rendered_pages.len());
        }
        self.rendered_pages.push(page.image.is_some());
        self.raster_dpis
            .extend(page.raster_dpi.map(|dpi| (page.page_index, dpi)));
        self.render_failures.extend(page.render_failure.clone());
        self.degraded_renders.extend(page.degraded_render.clone());
    }

    /// The raster the page keeps: itself when a native reader may read it, else the placeholder.
    /// A failed render is always the shared placeholder, so OCR never reuses its blank substitute.
    fn retain_raster(
        &mut self,
        image: image::RgbImage,
        hints: &[LayoutHint],
        render_failed: bool,
    ) -> std::sync::Arc<image::RgbImage> {
        let bytes = image.as_raw().len();
        self.raster_stats.rendered_bytes += bytes;
        if render_failed || (self.prune_unread_rasters && !raster_has_native_reader(hints)) {
            self.raster_stats.pruned_pages += 1;
            let placeholder = pruned_raster();
            self.raster_stats.retained_bytes += placeholder.as_raw().len();
            return placeholder;
        }
        self.raster_stats.retained_pages += 1;
        self.raster_stats.retained_bytes += bytes;
        std::sync::Arc::new(image)
    }

    fn assemble(
        &mut self,
        pages: Vec<RenderedLayoutPage>,
        detections: Vec<Option<crate::layout::DetectionResult>>,
    ) -> Result<()> {
        for page in assemble_layout_chunk(pages, detections)? {
            let image = self.retain_raster(page.image, &page.hints, page.render_failed);
            self.images.push(image);
            self.layout_results.push(page.result);
            self.hints.push(page.hints);
            self.detections.push(page.detection);
        }
        Ok(())
    }
}

#[cfg(feature = "layout-detection")]
impl GatedPageHandling {
    fn prunes_unread_rasters(self) -> bool {
        self == Self::SkipRender
    }
}

/// Render, detect and assemble every page, in chunks of at most [`LAYOUT_BATCH_CHUNK_SIZE`] pages
/// that [`ChunkFootprint::fits`] admits. See [`for_each_layout_chunk`] for how chunks form.
#[cfg(feature = "layout-detection")]
#[allow(clippy::too_many_arguments)]
fn detect_layout_pages(
    doc: &xberg_native_pdf::PdfDocument,
    page_count: usize,
    page_rotations: &[u32],
    gate_decisions: Option<&[PageGateDecision]>,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
    render_ahead: usize,
    cancel: Option<&crate::cancellation::CancellationToken>,
    #[cfg(async_native)] window_admission: Option<&LayoutRenderAdmission>,
    mut detect: impl FnMut(&[RenderedLayoutPage]) -> Result<Vec<Option<crate::layout::DetectionResult>>>,
) -> Result<ChunkedLayout> {
    let mut output = ChunkedLayout::with_capacity(page_count, gated_handling.prunes_unread_rasters());
    for_each_layout_chunk(
        LayoutPages {
            doc,
            page_count,
            page_rotations,
            gate_decisions,
            gated_handling,
            budget,
            #[cfg(async_native)]
            window_admission,
        },
        render_ahead,
        cancel,
        |chunk| {
            for page in &chunk {
                output.record_render(page);
            }
            tracing::debug!(
                chunk_start = chunk.first().map(|page| page.page_index),
                chunk_len = chunk.len(),
                rendered = chunk.iter().filter(|page| page.image.is_some()).count(),
                "layout runner: detecting chunk"
            );
            let detections = detect(&chunk)?;
            output.assemble(chunk, detections)
        },
    )?;
    Ok(output)
}

/// The document and per-page render inputs of one layout pass.
#[cfg(feature = "layout-detection")]
#[derive(Clone, Copy)]
struct LayoutPages<'a> {
    doc: &'a xberg_native_pdf::PdfDocument,
    page_count: usize,
    page_rotations: &'a [u32],
    gate_decisions: Option<&'a [PageGateDecision]>,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'a>,
    #[cfg(async_native)]
    window_admission: Option<&'a LayoutRenderAdmission>,
}

#[cfg(feature = "layout-detection")]
impl LayoutPages<'_> {
    fn render(&self, page_index: usize, warnings: &mut Vec<crate::types::ProcessingWarning>) -> RenderedLayoutPage {
        let mut page_warnings = Vec::new();
        let mut page = render_layout_slot(
            self.doc,
            self.page_rotations,
            page_index,
            self.gate_decisions,
            self.gated_handling,
            self.budget,
            &mut page_warnings,
        );
        // OCR renders a page with limited work anew, and that render reports for the page. ~keep
        if self.doc.limits_render_work(page_index) {
            page.render_failure = None;
        } else {
            warnings.append(&mut page_warnings);
        }
        page
    }

    /// Whether `page_index` renders a raster, and whether that raster enters the model.
    fn renders(&self, page_index: usize) -> (bool, bool) {
        let run_inference = gate_selects_page(self.gate_decisions, page_index);
        (
            run_inference || self.gated_handling == GatedPageHandling::RenderWithoutInference,
            run_inference,
        )
    }

    /// Render `page_indices` and return them in page order. More than one page renders across the
    /// Rayon pool, whose size is the extraction thread budget; each page checks `cancel` first, so a
    /// cancelled pass stops rendering at the pages not yet started.
    fn render_window(
        &self,
        page_indices: std::ops::Range<usize>,
        cancel: Option<&crate::cancellation::CancellationToken>,
    ) -> Result<Vec<RenderedLayoutPage>> {
        #[cfg(async_native)]
        let _hold = match self.window_admission {
            Some(admission) => {
                let renders = page_indices.clone().filter(|&page| self.renders(page).0).count();
                admission.acquire(renders)?
            }
            None => None,
        };
        let pages = self.render_admitted_window(page_indices, cancel)?;
        #[cfg(async_native)]
        if let Some(admission) = self.window_admission {
            admission.check_owner()?;
        }
        Ok(pages)
    }

    fn render_admitted_window(
        &self,
        page_indices: std::ops::Range<usize>,
        cancel: Option<&crate::cancellation::CancellationToken>,
    ) -> Result<Vec<RenderedLayoutPage>> {
        let render = |page_index: usize, warnings: &mut Vec<crate::types::ProcessingWarning>| {
            crate::cancellation::check_cancelled(cancel)?;
            Ok(self.render(page_index, warnings))
        };
        #[cfg(not(target_arch = "wasm32"))]
        if page_indices.len() > 1 {
            let (pages, warnings) =
                crate::pdf::render::par_render_pages_collecting_warnings(page_indices.collect(), render)?;
            self.budget.report(warnings);
            return Ok(pages);
        }
        let mut warnings = Vec::new();
        let pages = page_indices
            .map(|page_index| render(page_index, &mut warnings))
            .collect();
        self.budget.report(warnings);
        pages
    }
}

/// Pages rendered ahead of the chunk loop in [`for_each_layout_chunk`], in page order.
#[cfg(feature = "layout-detection")]
struct RenderedAhead {
    pages: std::collections::VecDeque<RenderedLayoutPage>,
    /// Most pages one window renders; 1 renders one page at a time on the calling thread.
    max_window: usize,
    /// The largest raster and inference crop of any page rendered so far, used to predict how
    /// many of the next pages the open chunk admits.
    largest_page: Option<ChunkFootprint>,
}

#[cfg(feature = "layout-detection")]
impl RenderedAhead {
    /// `page_index`, from the pages already rendered or by rendering a new window that starts at it.
    /// The window covers the pages predicted to join the open chunk, so it never renders past the
    /// chunk the serial loop would build.
    fn take(
        &mut self,
        pages: &LayoutPages<'_>,
        page_index: usize,
        open_chunk: (usize, ChunkFootprint),
        cancel: Option<&crate::cancellation::CancellationToken>,
    ) -> Result<RenderedLayoutPage> {
        if self.pages.front().is_none_or(|page| page.page_index != page_index) {
            self.pages.clear();
            let window = self.window_len(pages, page_index, open_chunk);
            self.pages = pages.render_window(page_index..page_index + window, cancel)?.into();
        }
        let page = self.pages.pop_front().expect("a window holds at least its first page");
        let footprint = ChunkFootprint::of_page(&page)?;
        if page.image.is_some() {
            let largest = self.largest_page.unwrap_or_default();
            self.largest_page = Some(ChunkFootprint {
                raster_bytes: largest.raster_bytes.max(footprint.raster_bytes),
                largest_crop_bytes: largest.largest_crop_bytes.max(footprint.largest_crop_bytes),
                infers: false,
            });
        }
        Ok(page)
    }

    /// Release pages rendered for a chunk that closed before them, so they are not live while the
    /// chunk detects; they render again into the next chunk.
    fn discard(&mut self) {
        self.pages.clear();
    }

    fn window_len(
        &self,
        pages: &LayoutPages<'_>,
        start: usize,
        (chunk_len, footprint): (usize, ChunkFootprint),
    ) -> usize {
        let Some(largest_page) = self.largest_page else {
            return 1;
        };
        let limits = pages.budget.security_limits;
        let end = pages
            .page_count
            .min(start + self.max_window.min(LAYOUT_BATCH_CHUNK_SIZE.saturating_sub(chunk_len)));
        let mut predicted = footprint;
        let mut window = 0;
        for page_index in start..end {
            let (renders, infers) = pages.renders(page_index);
            let page = if renders {
                ChunkFootprint { infers, ..largest_page }
            } else {
                ChunkFootprint::default()
            };
            match predicted.with(page).filter(|joined| joined.fits(limits)) {
                Some(joined) => predicted = joined,
                None => break,
            }
            window += 1;
        }
        window.max(1)
    }
}

/// Render every page and hand `on_chunk` the chunks [`detect_layout_pages`] detects, in page
/// order: at most [`LAYOUT_BATCH_CHUNK_SIZE`] pages that [`ChunkFootprint::fits`] admits. A chunk
/// closes before a page predicted (from the chunk's largest page) not to fit; a page that turns
/// out larger than predicted is dropped, the chunk runs with only its own rasters live, and the
/// page renders again into the next chunk. A page that does not fit even alone forms its own
/// chunk, which fails as it always did.
///
/// Up to `render_ahead` pages render at once across the Rayon pool (GH#3852). The chunk decisions
/// above are made one page at a time over the rendered pages exactly as a page-at-a-time render
/// makes them, so the chunks, and with them the detections, do not depend on `render_ahead`. A
/// window covers only the pages predicted, from the largest page rendered so far, to fit the open
/// chunk, and pages left over when a chunk closes early are dropped before it detects, so the
/// detect phase holds the same rasters as a serial pass. Each render is still bounded by
/// `max_content_size` on its own, but up to `render_ahead` of them now run at once.
#[cfg(feature = "layout-detection")]
fn for_each_layout_chunk(
    pages: LayoutPages<'_>,
    render_ahead: usize,
    cancel: Option<&crate::cancellation::CancellationToken>,
    mut on_chunk: impl FnMut(Vec<RenderedLayoutPage>) -> Result<()>,
) -> Result<()> {
    let security_limits = pages.budget.security_limits;
    let render_ahead = render_ahead.max(1);
    #[cfg(async_native)]
    let render_ahead = pages
        .window_admission
        .map_or(render_ahead, |admission| render_ahead.min(admission.capacity));
    let mut ahead = RenderedAhead {
        pages: std::collections::VecDeque::new(),
        max_window: render_ahead,
        largest_page: None,
    };
    let mut chunk: Vec<RenderedLayoutPage> = Vec::with_capacity(LAYOUT_BATCH_CHUNK_SIZE);
    let mut footprint = ChunkFootprint::default();
    let mut largest_page = ChunkFootprint::default();
    let admits = |footprint: ChunkFootprint, page: ChunkFootprint| {
        footprint.with(page).is_some_and(|joined| joined.fits(security_limits))
    };

    for page_index in 0..pages.page_count {
        crate::cancellation::check_cancelled(cancel)?;
        let (renders, run_inference) = pages.renders(page_index);
        let predicted = if renders {
            ChunkFootprint {
                infers: run_inference,
                ..largest_page
            }
        } else {
            ChunkFootprint::default()
        };
        if !chunk.is_empty() && (chunk.len() == LAYOUT_BATCH_CHUNK_SIZE || !admits(footprint, predicted)) {
            ahead.discard();
            on_chunk(std::mem::take(&mut chunk))?;
            (footprint, largest_page) = Default::default();
        }

        let mut page = ahead.take(&pages, page_index, (chunk.len(), footprint), cancel)?;
        let mut page_footprint = ChunkFootprint::of_page(&page)?;
        if !chunk.is_empty() && !admits(footprint, page_footprint) {
            drop(page);
            ahead.discard();
            on_chunk(std::mem::take(&mut chunk))?;
            (footprint, largest_page) = Default::default();
            page = ahead.take(&pages, page_index, (0, footprint), cancel)?;
            page_footprint = ChunkFootprint::of_page(&page)?;
        }

        footprint = footprint.with(page_footprint).unwrap_or(page_footprint);
        largest_page = ChunkFootprint {
            raster_bytes: largest_page.raster_bytes.max(page_footprint.raster_bytes),
            largest_crop_bytes: largest_page.largest_crop_bytes.max(page_footprint.largest_crop_bytes),
            infers: false,
        };
        chunk.push(page);
    }
    if !chunk.is_empty() {
        crate::cancellation::check_cancelled(cancel)?;
        on_chunk(chunk)?;
    }
    Ok(())
}

/// The CropBox of an unrotated page in raster pixels, when it trims the rendered MediaBox, so the
/// model does not see bleed and printer's marks around a shrunken page.
#[cfg(feature = "layout-detection")]
fn visible_crop_px(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    image: &image::RgbImage,
) -> Option<PixelRect> {
    let info = doc.get_page_info(page_index).ok()?;
    visible_crop_rect(info.media_box, info.crop_box?, image.dimensions())
}

#[cfg(feature = "layout-detection")]
fn visible_crop_rect(
    media: xberg_native_pdf::geometry::Rect,
    crop: xberg_native_pdf::geometry::Rect,
    (width, height): (u32, u32),
) -> Option<PixelRect> {
    // `Rect::from_points` keeps a reversed box's negative extent.
    let span = |origin: f32, extent: f32| (origin.min(origin + extent), origin.max(origin + extent));
    let ((m_x0, m_x1), (m_y0, m_y1)) = (span(media.x, media.width), span(media.y, media.height));
    let ((c_x0, c_x1), (c_y0, c_y1)) = (span(crop.x, crop.width), span(crop.y, crop.height));
    let (c_x0, c_y0, c_x1, c_y1) = (c_x0.max(m_x0), c_y0.max(m_y0), c_x1.min(m_x1), c_y1.min(m_y1));
    let (media_w, media_h) = (m_x1 - m_x0, m_y1 - m_y0);
    if media_w <= 0.0 || media_h <= 0.0 || c_x1 <= c_x0 || c_y1 <= c_y0 {
        return None;
    }
    // A CropBox that keeps over 98% of both axes is not worth a copy.
    if (c_x1 - c_x0) / media_w > 0.98 && (c_y1 - c_y0) / media_h > 0.98 {
        return None;
    }
    let sx = width as f32 / media_w;
    let sy = height as f32 / media_h;
    let x = ((c_x0 - m_x0) * sx).round().max(0.0) as u32;
    let y = ((m_y1 - c_y1) * sy).round().max(0.0) as u32;
    let w = (((c_x1 - c_x0) * sx).round() as u32).min(width.saturating_sub(x));
    let h = (((c_y1 - c_y0) * sy).round() as u32).min(height.saturating_sub(y));
    (w > 0 && h > 0).then_some((x, y, w, h))
}

#[cfg(feature = "layout-detection")]
fn inference_crop_image(page: &RenderedLayoutPage) -> Option<image::RgbImage> {
    let (x, y, w, h) = page.inference_crop?;
    let image = page.image.as_ref()?;
    Some(image::imageops::crop_imm(image, x, y, w, h).to_image())
}

/// Decoded bytes of the inference crops `inference_crop_image` would copy for these pages.
#[cfg(feature = "layout-detection")]
fn inference_crop_bytes(pages: &[RenderedLayoutPage], positions: &[usize]) -> Result<u64> {
    positions.iter().try_fold(0_u64, |total, &position| {
        let page = &pages[position];
        let Some((_, _, w, h)) = page.inference_crop.filter(|_| page.image.is_some()) else {
            return Ok(total);
        };
        let bytes = crate::extraction::image_decode::decoded_byte_count(w, h, 3)?;
        checked_add_live(total, bytes, w, h)
    })
}

/// The engine's memory-derived batch capacity, lowered until a batch that size fits with every
/// page charged the chunk's largest inference crop. Only one batch's crops are live at a time, so
/// charging the whole chunk's crops at once refuses chunks that split into valid batches.
#[cfg(feature = "layout-detection")]
fn inference_memory_capacity(
    pages: &[RenderedLayoutPage],
    rendered_positions: &[usize],
    current_live_bytes: u64,
    (width, height): (u32, u32),
    security_limits: &crate::security::SecurityLimits,
) -> Result<usize> {
    let capacity = crate::layout::engine::layout_inference_memory_capacity(
        width,
        height,
        current_live_bytes,
        rendered_positions.len(),
        security_limits,
    )?;
    let largest_crop = rendered_positions.iter().try_fold(0_u64, |largest, &position| {
        inference_crop_bytes(pages, &[position]).map(|bytes| largest.max(bytes))
    })?;
    if largest_crop == 0 {
        return Ok(capacity);
    }
    let fits = |batch_len: usize| {
        u64::try_from(batch_len)
            .ok()
            .and_then(|count| largest_crop.checked_mul(count))
            .and_then(|crops| current_live_bytes.checked_add(crops))
            .is_some_and(|live| {
                crate::layout::engine::validate_layout_inference_peak(width, height, live, batch_len, security_limits)
                    .is_ok()
            })
    };
    // One when nothing fits, so the per-batch check reports the page that does not.
    Ok((1..=capacity).rev().find(|&batch_len| fits(batch_len)).unwrap_or(1))
}

/// [`inference_memory_capacity`] lowered to the engine's throughput cap for its model and
/// execution provider.
#[cfg(feature = "layout-detection")]
fn inference_batch_capacity(
    pages: &[RenderedLayoutPage],
    rendered_positions: &[usize],
    current_live_bytes: u64,
    dimensions: (u32, u32),
    max_batch: usize,
    security_limits: &crate::security::SecurityLimits,
) -> Result<usize> {
    let memory = inference_memory_capacity(
        pages,
        rendered_positions,
        current_live_bytes,
        dimensions,
        security_limits,
    )?;
    Ok(memory.min(max_batch).max(1))
}

#[cfg(feature = "layout-detection")]
fn checked_add_live(a: u64, b: u64, width: u32, height: u32) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| crate::extraction::image_decode::image_dimension_error(width, height, u64::MAX, u64::MAX))
}

#[cfg(feature = "layout-detection")]
fn shift_into_page_frame(page: &RenderedLayoutPage, detection: &mut crate::layout::DetectionResult) {
    let (Some((x, y, _, _)), Some(image)) = (page.inference_crop, page.image.as_ref()) else {
        return;
    };
    for d in &mut detection.detections {
        d.bbox.x1 += x as f32;
        d.bbox.x2 += x as f32;
        d.bbox.y1 += y as f32;
        d.bbox.y2 += y as f32;
        if let Some(quad) = d.quad.as_mut() {
            for point in quad {
                point.x += x as f32;
                point.y += y as f32;
            }
        }
    }
    (detection.page_width, detection.page_height) = image.dimensions();
}

#[cfg(feature = "layout-detection")]
#[allow(clippy::too_many_arguments)]
fn render_layout_page(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    page_width_pts: f32,
    page_height_pts: f32,
    rotation: u32,
    normalize_for_ocr: bool,
    budget: RenderBudget<'_>,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> std::result::Result<
    (
        image::RgbImage,
        Option<crate::pdf::render::OcrRasterDpi>,
        Option<String>,
    ),
    String,
> {
    // OCR and layout-only renders retain their distinct DPI policies.
    let (rendered, raster_dpi) = if normalize_for_ocr {
        crate::pdf::render::render_pdf_ocr_page_with_dpi(
            doc,
            page_index,
            budget.images_config,
            budget.security_limits,
            warnings,
        )
        .map(|(image, dpi)| (crate::pdf::render::LayoutRaster::Png(image), Some(dpi)))
    } else {
        crate::pdf::render::render_pdf_layout_page(doc, page_index, budget.security_limits.max_content_size, warnings)
            .map(|image| (image, None))
    }
    .map_err(|error| {
        tracing::warn!(
            page = page_index + 1,
            page_width_pts,
            page_height_pts,
            error = %error,
            "layout runner: skipping page with render failure, returning empty detections"
        );
        format!("page {} failed to render: {error}", page_index + 1)
    })?;
    let rendered = match rendered {
        crate::pdf::render::LayoutRaster::Rgb { image, omitted_images } => {
            let degraded = (omitted_images > 0).then(|| {
                format!(
                    "page {} omitted {omitted_images} image(s) exceeding the image budget",
                    page_index + 1
                )
            });
            return Ok((image, raster_dpi, degraded));
        }
        crate::pdf::render::LayoutRaster::Png(rendered) => rendered,
    };

    let rendered_data = if normalize_for_ocr {
        crate::pdf::render::normalize_rendered_page_for_ocr_with_security_limits(
            rendered.data,
            rendered.width,
            rendered.height,
            rotation,
            budget.security_limits,
        )
        .map(|(data, _, _)| data)
        .map_err(|error| {
            tracing::warn!(
                page = page_index + 1,
                rotation,
                error = %error,
                "layout runner: skipping page (OCR rotation normalization failed), returning empty detections"
            );
            format!("page {} OCR rotation normalization failed: {error}", page_index + 1)
        })?
    } else {
        rendered.data
    };

    crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&rendered_data, budget.security_limits)
        .map(|image| (image, raster_dpi, None))
        .map_err(|error| {
            tracing::warn!(
                page = page_index + 1,
                page_width_pts,
                page_height_pts,
                error = %error,
                "layout runner: skipping page (PNG decode failed), returning empty detections"
            );
            format!("page {} PNG decode failed: {error}", page_index + 1)
        })
}

/// Whether a page joins the ONNX batch: it must both be gate-selected and
/// have a real raster. Render-failed and gate-skipped pages stay out and end
/// up with empty detections.
#[cfg(feature = "layout-detection")]
fn enters_inference_batch(page: &RenderedLayoutPage) -> bool {
    page.run_inference && page.image.is_some()
}

#[cfg(feature = "layout-detection")]
fn detect_layout_chunk(
    engine: &mut crate::layout::LayoutEngine,
    pages: &[RenderedLayoutPage],
    security_limits: &crate::security::SecurityLimits,
    #[cfg(test)] receipt: Option<&inference_receipts::Batches>,
) -> Result<Vec<Option<crate::layout::DetectionResult>>> {
    let rendered_positions: Vec<usize> = pages
        .iter()
        .enumerate()
        .filter_map(|(position, page)| enters_inference_batch(page).then_some(position))
        .collect();
    if rendered_positions.is_empty() {
        return Ok((0..pages.len()).map(|_| None).collect());
    }

    let all_chunk_images: Vec<&image::RgbImage> = rendered_positions
        .iter()
        .map(|&position| pages[position].image.as_ref().expect("filtered to rendered pages"))
        .collect();
    let mut detections: Vec<Option<crate::layout::DetectionResult>> = (0..pages.len()).map(|_| None).collect();
    let (width, height) = all_chunk_images[0].dimensions();
    // This chunk's own rasters only. The pages already assembled into the
    // output are finished work, not part of the inference working set, so
    // charging them here would make the budget a function of document length
    // (GH#1721). Nothing caps the rasters this pass retains across a whole
    // document by default: `max_content_size` bounds only the work in flight,
    // and `max_pages`, which does bound the retained set, is `None` unless the
    // caller sets it. ~keep
    let current_live_bytes =
        crate::layout::engine::live_raster_bytes(pages.iter().filter_map(|page| page.image.as_ref()), width, height)?;
    let capacity = inference_batch_capacity(
        pages,
        &rendered_positions,
        current_live_bytes,
        (width, height),
        engine.inference_batch_cap(),
        security_limits,
    )?;
    for position_chunk in rendered_positions.chunks(capacity) {
        let batch_live_bytes = checked_add_live(
            current_live_bytes,
            inference_crop_bytes(pages, position_chunk)?,
            width,
            height,
        )?;
        crate::layout::engine::validate_layout_inference_peak(
            width,
            height,
            batch_live_bytes,
            position_chunk.len(),
            security_limits,
        )?;
        let cropped: Vec<Option<image::RgbImage>> = position_chunk
            .iter()
            .map(|&position| inference_crop_image(&pages[position]))
            .collect();
        let images: Vec<&image::RgbImage> = position_chunk
            .iter()
            .zip(&cropped)
            .map(|(&position, crop)| {
                crop.as_ref()
                    .unwrap_or_else(|| pages[position].image.as_ref().expect("filtered to rendered pages"))
            })
            .collect();
        let results = engine
            .detect_batch(&images)
            .map_err(|error| XbergError::Other(format!("layout runner: batch detection failed: {error}")))?;
        #[cfg(test)]
        if let Some(receipt) = receipt {
            inference_receipts::record(
                receipt,
                position_chunk
                    .iter()
                    .map(|&position| pages[position].page_index)
                    .collect(),
            );
        }
        validate_batch_cardinality(images.len(), results.len())?;
        for (&position, (mut detection, _timings)) in position_chunk.iter().zip(results) {
            shift_into_page_frame(&pages[position], &mut detection);
            detections[position] = Some(detection);
        }
    }
    Ok(detections)
}

#[cfg(feature = "layout-detection")]
fn assemble_layout_chunk(
    pages: Vec<RenderedLayoutPage>,
    detections: Vec<Option<crate::layout::DetectionResult>>,
) -> Result<Vec<AssembledLayoutPage>> {
    validate_batch_cardinality(pages.len(), detections.len())?;
    Ok(pages
        .into_iter()
        .zip(detections)
        .map(|(page, detection)| assemble_layout_page(page, detection))
        .collect())
}

#[cfg(feature = "layout-detection")]
fn assemble_layout_page(
    page: RenderedLayoutPage,
    detection: Option<crate::layout::DetectionResult>,
) -> AssembledLayoutPage {
    let render_failed = page.render_failure.is_some();
    let image = page.image.unwrap_or_else(render_failure_placeholder);
    let detection = detection.unwrap_or_else(|| crate::layout::DetectionResult {
        page_width: image.width(),
        page_height: image.height(),
        detections: Vec::new(),
        deformation: None,
    });
    let hints = pixel_detection_to_layout_hints_pdf_space(
        &detection,
        image.width(),
        image.height(),
        page.page_width_pts,
        page.page_height_pts,
        page.page_origin_pts,
    );

    tracing::debug!(
        page = page.page_index + 1,
        detections = detection.detections.len(),
        hints = hints.len(),
        page_width_pts = page.page_width_pts,
        page_height_pts = page.page_height_pts,
        rotation = page.rotation,
        image_width_px = image.width(),
        image_height_px = image.height(),
        "layout runner: page detections"
    );

    AssembledLayoutPage {
        image,
        render_failed,
        result: PageLayoutResult {
            page_width_pts: page.page_width_pts,
            page_height_pts: page.page_height_pts,
            page_origin_pts: page.page_origin_pts,
        },
        hints,
        detection,
    }
}

/// The `ProcessingWarning` for pages whose layout raster omits page images that exceeded the render
/// budget, so detections there rest on the page without them.
#[cfg(feature = "layout-detection")]
fn degraded_render_warning(pages: &[String]) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("layout"),
        message: std::borrow::Cow::Owned(format!(
            "layout: {} page(s) were analyzed on a degraded render that omits images exceeding the image \
             budget: {}",
            pages.len(),
            pages.join("; ")
        )),
    }
}

/// Builds the `ProcessingWarning` surfaced when one or more pages could not be
/// rendered, rotation-normalized, or PNG-decoded for layout analysis (#196).
/// Without this, a page that failed silently substitutes a blank placeholder
/// and an empty `DetectionResult`, indistinguishable from a page the model
/// actually examined and found empty.
#[cfg(feature = "layout-detection")]
fn page_render_failure_warning(failures: &[String]) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("layout"),
        message: std::borrow::Cow::Owned(format!(
            "layout: {} page(s) could not be prepared for layout analysis and were treated as empty: {}",
            failures.len(),
            failures.join("; ")
        )),
    }
}

#[cfg(test)]
pub(super) fn run_layout_for_pdf_pages(
    content: &[u8],
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
) -> Result<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)> {
    run_layout_for_pdf_pages_with_security_limits(
        content,
        layout_config,
        thread_budget,
        gated_handling,
        &crate::security::SecurityLimits::default(),
        None,
    )
}

#[cfg(all(test, feature = "layout-detection"))]
fn run_layout_for_pdf_pages_with_security_limits(
    content: &[u8],
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
    security_limits: &crate::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
) -> Result<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)> {
    run_layout_for_pdf_pages_with_security_limits_and_pages(
        bytes::Bytes::copy_from_slice(content),
        layout_config,
        thread_budget,
        gated_handling,
        RenderBudget {
            security_limits,
            images_config,
            render_warnings: None,
        },
        None,
        crate::pdf::native::PdfReopen::default(),
        None,
    )
}

#[cfg(all(test, feature = "layout-detection"))]
#[allow(clippy::too_many_arguments)]
fn run_layout_for_pdf_pages_with_security_limits_and_pages(
    content: bytes::Bytes,
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    reopen: crate::pdf::native::PdfReopen,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)> {
    run_layout_for_pdf_pages_inner(
        content,
        layout_config,
        thread_budget,
        gated_handling,
        budget,
        pages,
        reopen,
        cancel,
        #[cfg(async_native)]
        None,
        #[cfg(async_native)]
        false,
    )
}

#[cfg(feature = "layout-detection")]
#[allow(clippy::too_many_arguments)]
fn run_layout_for_pdf_pages_inner(
    content: bytes::Bytes,
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    gated_handling: GatedPageHandling,
    budget: RenderBudget<'_>,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    reopen: crate::pdf::native::PdfReopen,
    cancel: Option<&crate::cancellation::CancellationToken>,
    #[cfg(async_native)] window_admission: Option<&LayoutRenderAdmission>,
    #[cfg(all(test, async_native))] model_stub: bool,
) -> Result<(LayoutRunOutput, Option<crate::types::ProcessingWarning>)> {
    crate::cancellation::check_cancelled(cancel)?;
    let doc = reopen.open_shared(&content).map_err(|e| XbergError::Parsing {
        message: format!("layout runner: failed to open PDF: {e}"),
        source: None,
    })?;

    let page_count = doc.page_count().map_err(|e| XbergError::Parsing {
        message: format!("layout runner: failed to get page count: {e}"),
        source: None,
    })?;

    if page_count == 0 {
        return Ok((
            LayoutRunOutput {
                data: Some((Vec::new(), Vec::new(), Vec::new(), Vec::new())),
                gate_decisions: None,
                raster_dpis: Default::default(),
                rendered_pages: Vec::new(),
                degraded_pages: Vec::new(),
            },
            None,
        ));
    }

    let gate_decisions = match pages {
        Some(selection) => Some(explicit_page_decisions(selection, page_count)),
        None => auto_gate_decisions(&doc, layout_config, page_count),
    };
    if let Some(decisions) = &gate_decisions
        && decisions.iter().all(|decision| !decision.run_layout)
    {
        // No page can benefit: behave exactly as if layout were off, with no
        // engine init and no renders. The OCR path then produces its own
        // rasters once, as it does without layout. ~keep
        return Ok((
            LayoutRunOutput {
                data: None,
                gate_decisions,
                raster_dpis: Default::default(),
                rendered_pages: Vec::new(),
                degraded_pages: Vec::new(),
            },
            None,
        ));
    }

    let page_rotations = crate::pdf::render::get_page_rotations(&doc, page_count);
    type LayoutChunkDetector<'a> =
        dyn FnMut(&[RenderedLayoutPage]) -> Result<Vec<Option<crate::layout::DetectionResult>>> + 'a;
    let run_pages = |detect: &mut LayoutChunkDetector<'_>| {
        detect_layout_pages(
            &doc,
            page_count,
            &page_rotations,
            gate_decisions.as_deref(),
            gated_handling,
            budget,
            thread_budget.clamp(1, LAYOUT_BATCH_CHUNK_SIZE),
            cancel,
            #[cfg(async_native)]
            window_admission,
            detect,
        )
    };
    let run_with_model = || {
        let mut engine = crate::layout::take_or_create_engine(layout_config, thread_budget)
            .map_err(|e| XbergError::Other(format!("layout runner: engine init failed: {e}")))?;
        #[cfg(test)]
        let receipt = inference_receipts::for_source(doc.source_bytes());
        let chunked = run_pages(&mut |pages| {
            detect_layout_chunk(
                &mut engine,
                pages,
                budget.security_limits,
                #[cfg(test)]
                receipt.as_ref(),
            )
        });
        crate::layout::return_engine(engine);
        chunked
    };
    #[cfg(all(test, async_native))]
    let chunked = if model_stub {
        run_pages(&mut |pages| Ok(vec![None; pages.len()]))
    } else {
        run_with_model()
    };
    #[cfg(not(all(test, async_native)))]
    let chunked = run_with_model();
    if let Ok(chunked) = &chunked {
        tracing::debug!(
            pages = page_count,
            rendered_raster_bytes = chunked.raster_stats.rendered_bytes,
            retained_raster_bytes = chunked.raster_stats.retained_bytes,
            retained_raster_pages = chunked.raster_stats.retained_pages,
            pruned_raster_pages = chunked.raster_stats.pruned_pages,
            "layout runner: rasters retained after the layout pass"
        );
    }
    let ChunkedLayout {
        images,
        layout_results,
        hints,
        detections,
        render_failures,
        degraded_renders,
        degraded_pages,
        raster_dpis,
        rendered_pages,
        ..
    } = chunked?;

    let render_warning = combine_layout_warnings(
        (!render_failures.is_empty()).then(|| page_render_failure_warning(&render_failures)),
        (!degraded_renders.is_empty()).then(|| degraded_render_warning(&degraded_renders)),
    );

    Ok((
        LayoutRunOutput {
            data: Some((images, layout_results, hints, detections)),
            gate_decisions,
            raster_dpis,
            rendered_pages,
            degraded_pages,
        },
        render_warning,
    ))
}

/// Convenience wrapper that reads `use_layout_for_markdown` and other gate
/// conditions from `config` and, when they are all satisfied, runs
/// [`run_layout_for_pdf_pages`].
///
/// The first four values are `None` when the feature is not requested, when
/// the `Auto` gate skipped every page, or on soft failure (logged so the
/// markdown path continues without layout hints). The fifth value carries the
/// `Auto` gate's per-page decisions whenever the gate ran, including the
/// all-gated case. The sixth value carries a `ProcessingWarning` when automatic
/// inference recovers on CPU or layout fails entirely. The seventh value carries
/// the proactively resolved or recovered CPU acceleration config so downstream
/// TATR/OCR models use the same provider. Rendering and inference run off the
/// async executor when a Tokio runtime is enabled. The eighth value carries any
/// `xberg_native_pdf` glyph-drop warnings captured while rendering this pass's pages
/// (#353); always present (possibly empty) rather than folded into the sixth
/// value so each cause stays a distinct, individually-deduped
/// `ProcessingWarning` when the caller merges it via `push_warning_deduped`.
/// The ninth value records which page rasters rendered successfully; the tenth, whether any of them
/// omitted an image that exceeded the image budget.
#[cfg(feature = "layout-detection")]
type LayoutForMarkdownOptional = (
    Option<Vec<std::sync::Arc<image::RgbImage>>>,
    Option<Vec<PageLayoutResult>>,
    Option<Vec<Vec<LayoutHint>>>,
    Option<Vec<crate::layout::DetectionResult>>,
    Option<Vec<PageGateDecision>>,
    Option<crate::types::ProcessingWarning>,
    Option<AccelerationConfig>,
    Vec<crate::types::ProcessingWarning>,
    Vec<bool>,
    Vec<usize>,
);

/// The warning for a document extracted without its failed layout pass, which also keeps that
/// document out of the extraction cache.
pub(super) fn layout_failure_warning(error: &crate::XbergError) -> crate::types::ProcessingWarning {
    crate::core::extractor::cacheability::block_publication_after_stage_failure(error);
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("layout"),
        message: std::borrow::Cow::Owned(format!(
            "layout detection failed ({error}); document extracted without layout hints"
        )),
    }
}

/// The markdown layout pass runs before OCR routing, so it cannot tell which pages OCR will
/// take; it keeps every raster unless OCR is off.
#[cfg(feature = "layout-detection")]
fn markdown_gated_handling(config: &ExtractionConfig) -> GatedPageHandling {
    if cfg!(feature = "ocr-pipeline") && !config.effective_disable_ocr() {
        GatedPageHandling::SkipRenderKeepRasters
    } else {
        GatedPageHandling::SkipRender
    }
}

#[cfg(feature = "layout-detection")]
pub(super) async fn maybe_run_layout_for_markdown_with_pages(
    content: bytes::Bytes,
    config: &ExtractionConfig,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> LayoutForMarkdownOptional {
    if !config.use_layout_for_markdown {
        return (
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    }
    let Some(layout_config) = config.resolved_layout_config() else {
        return (
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    };
    if config.ocr_mode.forces_all() {
        return (
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    }
    let thread_budget = config.thread_budget();
    let default_security_limits = crate::security::SecurityLimits::default();
    let security_limits = config.security_limits.as_ref().unwrap_or(&default_security_limits);
    let outcome = run_layout_for_pdf_pages_async_with_pages(
        content,
        layout_config.as_ref(),
        thread_budget,
        markdown_gated_handling(config),
        RenderBudget {
            security_limits,
            images_config: config.images.as_ref(),
            render_warnings: None,
        },
        pages,
        super::pdf_reopen(config),
        config.runtime.cancel_token.as_ref(),
    )
    .await;

    match outcome {
        Ok((
            LayoutAttempt {
                output:
                    LayoutRunOutput {
                        data: Some((images, results, hints, detections)),
                        gate_decisions,
                        raster_dpis,
                        rendered_pages,
                        degraded_pages,
                    },
                acceleration_override,
                warning,
            },
            glyph_drop_warnings,
        )) => {
            drop(raster_dpis);
            let total_hints: usize = hints.iter().map(|h| h.len()).sum();
            tracing::info!(
                pages = images.len(),
                total_hints,
                "layout-for-markdown: detection succeeded"
            );
            (
                Some(images),
                Some(results),
                Some(hints),
                Some(detections),
                gate_decisions,
                warning,
                acceleration_override,
                glyph_drop_warnings,
                rendered_pages,
                degraded_pages,
            )
        }
        Ok((
            LayoutAttempt {
                output:
                    LayoutRunOutput {
                        data: None,
                        gate_decisions,
                        raster_dpis,
                        ..
                    },
                acceleration_override: _,
                warning,
            },
            glyph_drop_warnings,
        )) => {
            drop(raster_dpis);
            tracing::info!("layout-for-markdown: auto gate skipped every page, continuing without layout hints");
            (
                None,
                None,
                None,
                None,
                gate_decisions,
                warning,
                None,
                glyph_drop_warnings,
                Vec::new(),
                Vec::new(),
            )
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "layout-for-markdown: detection failed, continuing without layout hints"
            );
            let warning = layout_failure_warning(&error);
            (
                None,
                None,
                None,
                None,
                None,
                Some(warning),
                None,
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        }
    }
}

#[cfg(all(test, paddle_ocr))]
static OCR_LAYOUT_RUN_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(all(test, paddle_ocr))]
static WATCHED_OCR_LAYOUT_CONTENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(test, paddle_ocr))]
pub(super) fn watch_ocr_layout_runs_for(content: &[u8]) {
    OCR_LAYOUT_RUN_COUNT.store(0, std::sync::atomic::Ordering::SeqCst);
    WATCHED_OCR_LAYOUT_CONTENT.store(content.as_ptr() as usize, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(all(test, paddle_ocr))]
pub(super) fn ocr_layout_run_count() -> usize {
    WATCHED_OCR_LAYOUT_CONTENT.store(0, std::sync::atomic::Ordering::SeqCst);
    OCR_LAYOUT_RUN_COUNT.load(std::sync::atomic::Ordering::SeqCst)
}

/// Run the layout pass used by OCR without blocking a Tokio worker thread.
///
/// `result` holds `data: None` when the `Auto` gate skipped every page: the caller
/// then proceeds exactly as if layout were off, rendering its own OCR rasters once.
/// Mirrors the markdown path's CPU fallback and warning on accelerated failure (#1344).
///
/// The second element of the returned tuple carries any `xberg_native_pdf` glyph-drop
/// warnings captured while this pass rendered its pages (#353); the caller must
/// merge them into the document's `processing_warnings`.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_layout_for_ocr_with_pages(
    content: &bytes::Bytes,
    layout_config: &LayoutDetectionConfig,
    thread_budget: usize,
    security_limits: &crate::security::SecurityLimits,
    images_config: Option<&crate::core::config::ImageExtractionConfig>,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    reopen: crate::pdf::native::PdfReopen,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<(LayoutAttempt<LayoutRunOutput>, Vec<crate::types::ProcessingWarning>)> {
    #[cfg(all(test, paddle_ocr))]
    if WATCHED_OCR_LAYOUT_CONTENT.load(std::sync::atomic::Ordering::SeqCst) == content.as_ptr() as usize {
        OCR_LAYOUT_RUN_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    // OCR consumes the layout pass's rasters as its input images, so gated
    // pages still render; only model inference is skipped for them.
    run_layout_for_pdf_pages_async_with_pages(
        content.clone(),
        layout_config,
        thread_budget,
        GatedPageHandling::RenderWithoutInference,
        RenderBudget {
            security_limits,
            images_config,
            render_warnings: None,
        },
        pages,
        reopen,
        cancel,
    )
    .await
}

#[cfg(all(test, feature = "layout-detection"))]
mod tests {
    #[cfg(target_os = "macos")]
    use super::rtdetr_acceleration_override;
    use super::{
        FAILED_RENDER_PLACEHOLDER_SIDE, GatedPageHandling, RenderBudget, RenderedLayoutPage, assemble_layout_chunk,
        displayed_page_dimensions, gate_selects_page, render_failure_placeholder, render_layout_chunk,
        run_layout_with_auto_cpu_retry, validate_batch_cardinality,
    };
    use crate::XbergError;
    use crate::core::config::acceleration::{AccelerationConfig, ExecutionProviderType};
    use crate::core::config::layout::LayoutDetectionConfig;
    use crate::inference::discovery::parse_execution_provider_override;
    use crate::pdf::layout_gate::PageGateDecision;

    #[test]
    fn should_select_only_explicit_physical_pages_across_layout_chunks_gh2255() {
        let selection = crate::core::layout_pages::LayoutPageSelection::new(vec![1, 9, 9, 0, 11]);
        let decisions = super::explicit_page_decisions(&selection, 10);
        assert_eq!(decisions.len(), 10);
        let selected: Vec<_> = decisions
            .iter()
            .enumerate()
            .filter_map(|(index, decision)| decision.run_layout.then_some(index + 1))
            .collect();
        assert_eq!(selected, vec![1, 9]);
        assert_eq!(decisions[0].reason.wire_name(), "explicit_selection");
        assert_eq!(decisions[1].reason.wire_name(), "explicit_exclusion");
    }

    fn provider(config: &LayoutDetectionConfig) -> ExecutionProviderType {
        config
            .acceleration
            .as_ref()
            .map_or(ExecutionProviderType::Auto, |acceleration| {
                acceleration.provider.clone()
            })
    }

    fn inference_run_error(message: &str) -> XbergError {
        XbergError::Other(format!(
            "layout runner: batch detection failed: inference error: inference run failed: {message}"
        ))
    }

    #[test]
    fn should_retry_once_on_cpu_when_auto_provider_inference_run_fails() {
        for config in [
            LayoutDetectionConfig::default(),
            LayoutDetectionConfig {
                acceleration: Some(AccelerationConfig {
                    provider: ExecutionProviderType::Auto,
                    ..Default::default()
                }),
                ..Default::default()
            },
        ] {
            let mut attempts = Vec::new();

            let result = run_layout_with_auto_cpu_retry(&config, false, None, |attempt_config| {
                attempts.push(provider(attempt_config));
                if attempts.len() == 1 {
                    Err(inference_run_error("CoreML ExecuteKernel failed"))
                } else {
                    Ok(42)
                }
            });

            let attempt = result.expect("CPU retry should succeed");
            assert_eq!(attempt.output, 42);
            assert_eq!(
                attempt.acceleration_override.map(|acceleration| acceleration.provider),
                Some(ExecutionProviderType::Cpu)
            );
            let warning = attempt.warning.expect("CPU recovery should be caller-visible");
            assert_eq!(warning.source, "layout");
            assert!(warning.message.contains("automatic layout inference failed"));
            assert!(warning.message.contains("CoreML ExecuteKernel failed"));
            assert!(warning.message.contains("recovered on CPU"));
            assert_eq!(attempts, [ExecutionProviderType::Auto, ExecutionProviderType::Cpu]);
        }
    }

    #[test]
    fn should_return_first_success_without_override_or_warning() {
        let config = LayoutDetectionConfig::default();
        let mut attempts = Vec::new();

        let attempt = run_layout_with_auto_cpu_retry(&config, false, None, |attempt_config| {
            attempts.push(provider(attempt_config));
            Ok(42)
        })
        .expect("first attempt should succeed");

        assert_eq!(attempt.output, 42);
        assert!(attempt.acceleration_override.is_none());
        assert!(attempt.warning.is_none());
        assert_eq!(attempts, [ExecutionProviderType::Auto]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn should_propagate_rtdetr_auto_cpu_resolution_without_retry() {
        let config = LayoutDetectionConfig::default();
        for value in ["", " \t", "invalid"] {
            let execution_provider_overridden = parse_execution_provider_override(value).is_some();
            let override_for_value = rtdetr_acceleration_override(&config, execution_provider_overridden)
                .expect("blank or invalid environment values must not suppress macOS RT-DETR CPU resolution");
            assert_eq!(override_for_value.provider, ExecutionProviderType::Cpu);
        }
        for value in ["cpu", "coreml", "cuda", "tensorrt", "auto"] {
            let execution_provider_overridden = parse_execution_provider_override(value).is_some();
            assert!(
                rtdetr_acceleration_override(&config, execution_provider_overridden).is_none(),
                "recognized environment provider must remain authoritative: {value:?}"
            );
        }

        let acceleration_override =
            rtdetr_acceleration_override(&config, false).expect("macOS RT-DETR Auto should resolve to CPU");
        assert_eq!(acceleration_override.provider, ExecutionProviderType::Cpu);
        let mut attempts = Vec::new();

        let attempt = run_layout_with_auto_cpu_retry(&config, false, Some(acceleration_override), |attempt_config| {
            attempts.push(provider(attempt_config));
            Ok(42)
        })
        .expect("CPU-normalized first attempt should succeed");

        assert_eq!(attempt.output, 42);
        assert_eq!(
            attempt.acceleration_override.map(|acceleration| acceleration.provider),
            Some(ExecutionProviderType::Cpu)
        );
        assert!(attempt.warning.is_none());
        assert_eq!(attempts, [ExecutionProviderType::Cpu]);
    }

    #[test]
    #[serial_test::serial]
    fn should_not_retry_when_inference_run_fails_for_explicit_provider() {
        for explicit_provider in [
            ExecutionProviderType::Cpu,
            ExecutionProviderType::CoreMl,
            ExecutionProviderType::Cuda,
            ExecutionProviderType::TensorRt,
        ] {
            let config = LayoutDetectionConfig {
                acceleration: Some(AccelerationConfig {
                    provider: explicit_provider.clone(),
                    device_id: 0,
                }),
                ..Default::default()
            };
            let mut attempts = Vec::new();

            let error = run_layout_with_auto_cpu_retry(&config, false, None, |attempt_config| {
                attempts.push(provider(attempt_config));
                Err::<(), _>(inference_run_error("explicit provider failed"))
            })
            .expect_err("explicit providers must not retry");

            let original = inference_run_error("explicit provider failed").to_string();
            if explicit_provider == ExecutionProviderType::Cpu {
                assert_eq!(error.to_string(), original);
            } else {
                let name = crate::inference::discovery::provider_name(&explicit_provider);
                assert_eq!(
                    error.to_string(),
                    format!(
                        "{original}; the {name} execution provider was requested explicitly, so there was no CPU retry"
                    )
                );
            }
            assert_eq!(attempts, [explicit_provider]);
        }
    }

    #[test]
    #[serial_test::serial]
    fn should_name_an_explicit_provider_when_it_fails_outside_inference() {
        let config = LayoutDetectionConfig {
            acceleration: Some(AccelerationConfig {
                provider: ExecutionProviderType::CoreMl,
                device_id: 0,
            }),
            ..Default::default()
        };
        let message = "layout runner: engine init failed: inference error: failed to load inference model";
        let mut attempts = 0;

        let error = run_layout_with_auto_cpu_retry(&config, false, None, |_| {
            attempts += 1;
            Err::<(), _>(XbergError::Other(message.to_string()))
        })
        .expect_err("an explicit provider must not retry");

        assert_eq!(attempts, 1);
        assert_eq!(
            error.to_string(),
            XbergError::Other(format!(
                "{message}; the coreml execution provider was requested explicitly, so there was no CPU retry"
            ))
            .to_string()
        );
    }

    #[test]
    fn should_stop_the_layout_pass_before_opening_the_document_when_cancelled() {
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();

        let error = super::run_layout_for_pdf_pages_with_security_limits_and_pages(
            bytes::Bytes::from_static(b"not a pdf"),
            &LayoutDetectionConfig::default(),
            1,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &crate::security::SecurityLimits::default(),
                images_config: None,
                render_warnings: None,
            },
            None,
            crate::pdf::native::PdfReopen::default(),
            Some(&token),
        )
        .err()
        .expect("a cancelled token must stop the pass");

        assert!(matches!(error, XbergError::Cancelled), "got {error:?}");
    }

    #[test]
    fn should_not_retry_a_cancelled_layout_pass_on_cpu() {
        let config = LayoutDetectionConfig::default();
        let mut attempts = 0;

        let error = run_layout_with_auto_cpu_retry(&config, false, None, |_| {
            attempts += 1;
            Err::<(), _>(XbergError::Cancelled)
        })
        .expect_err("cancellation is not a provider failure");

        assert_eq!(attempts, 1);
        assert!(matches!(error, XbergError::Cancelled), "got {error:?}");
    }

    #[test]
    fn should_not_retry_when_auto_provider_failure_is_not_inference_run() {
        let config = LayoutDetectionConfig::default();
        let mut attempts = Vec::new();
        let expected = "layout runner: engine init failed: inference error: failed to load inference model";

        let error = run_layout_with_auto_cpu_retry(&config, false, None, |attempt_config| {
            attempts.push(provider(attempt_config));
            Err::<(), _>(XbergError::Other(expected.to_string()))
        })
        .expect_err("model-load failures must not retry");

        assert_eq!(error.to_string(), XbergError::Other(expected.to_string()).to_string());
        assert_eq!(attempts, [ExecutionProviderType::Auto]);
    }

    #[test]
    fn should_return_context_when_cpu_retry_fails() {
        let config = LayoutDetectionConfig::default();
        let mut attempts = Vec::new();

        let error = run_layout_with_auto_cpu_retry(&config, false, None, |attempt_config| {
            attempts.push(provider(attempt_config));
            let message = if attempts.len() == 1 {
                "CoreML ExecuteKernel failed"
            } else {
                "CPU kernel failed"
            };
            Err::<(), _>(inference_run_error(message))
        })
        .expect_err("both attempts should fail");

        assert_eq!(attempts, [ExecutionProviderType::Auto, ExecutionProviderType::Cpu]);
        let message = error.to_string();
        assert!(message.contains("initial error:"));
        assert!(message.contains("CoreML ExecuteKernel failed"));
        assert!(message.contains("CPU retry error:"));
        assert!(message.contains("CPU kernel failed"));
    }

    #[test]
    fn should_not_retry_when_execution_provider_environment_override_is_set() {
        let config = LayoutDetectionConfig::default();
        for value in ["cpu", "coreml", "cuda", "tensorrt", "auto"] {
            let mut attempts = Vec::new();
            let execution_provider_overridden = parse_execution_provider_override(value).is_some();

            let error =
                run_layout_with_auto_cpu_retry(&config, execution_provider_overridden, None, |attempt_config| {
                    attempts.push(provider(attempt_config));
                    Err::<(), _>(inference_run_error("explicit environment provider failed"))
                })
                .expect_err("a recognized environment provider override must not retry");

            assert_eq!(
                error.to_string(),
                inference_run_error("explicit environment provider failed").to_string()
            );
            assert_eq!(attempts, [ExecutionProviderType::Auto], "value: {value:?}");
        }
    }

    #[test]
    fn should_retry_when_execution_provider_environment_override_is_blank_or_invalid() {
        let config = LayoutDetectionConfig::default();

        for value in ["", " \t", "invalid"] {
            let mut attempts = Vec::new();
            let execution_provider_overridden = parse_execution_provider_override(value).is_some();

            let attempt =
                run_layout_with_auto_cpu_retry(&config, execution_provider_overridden, None, |attempt_config| {
                    attempts.push(provider(attempt_config));
                    if attempts.len() == 1 {
                        Err(inference_run_error("automatic provider failed"))
                    } else {
                        Ok(42)
                    }
                })
                .expect("a blank or invalid environment provider value must not suppress CPU retry");

            assert_eq!(attempt.output, 42);
            assert_eq!(
                attempt.acceleration_override.map(|acceleration| acceleration.provider),
                Some(ExecutionProviderType::Cpu)
            );
            assert_eq!(
                attempts,
                [ExecutionProviderType::Auto, ExecutionProviderType::Cpu],
                "value: {value:?}"
            );
        }
    }

    fn rendered_page(page_index: usize, width: u32, page_width_pts: f32) -> RenderedLayoutPage {
        RenderedLayoutPage {
            page_index,
            page_width_pts,
            page_height_pts: 200.0,
            page_origin_pts: (0.0, 0.0),
            rotation: 0,
            image: Some(image::RgbImage::new(width, 20)),
            run_inference: true,
            render_failure: None,
            degraded_render: None,
            inference_crop: None,
            raster_dpi: None,
        }
    }

    fn rotated_pdf(inherited: bool, rotation: i64) -> Vec<u8> {
        pdf_with_media_box(inherited, rotation, &[0, 0, 200, 100])
    }

    fn pdf_with_media_box(inherited: bool, rotation: i64, media_box: &[i64]) -> Vec<u8> {
        pdf_with_media_box_objects(
            inherited,
            rotation,
            media_box.iter().copied().map(lopdf::Object::from).collect(),
        )
    }

    fn pdf_with_media_box_objects(inherited: bool, rotation: i64, media_box: Vec<lopdf::Object>) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));

        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => media_box,
            "Resources" => dictionary! {},
            "Contents" => content_id,
        };
        if !inherited {
            page.set("Rotate", rotation);
        }
        document.objects.insert(page_id, Object::Dictionary(page));

        let mut pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        };
        if inherited {
            pages.set("Rotate", rotation);
        }
        document.objects.insert(pages_id, Object::Dictionary(pages));

        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// A PDF whose page tree declares `/Count 2` in the `Pages` dictionary and
    /// whose `/Kids` array lists one real page and a reference to an object that
    /// does not exist. `page_count()` trusts the declared `/Count`, which the
    /// number of kids matches, so the runner iterates page index 1; the page
    /// lookup for that index skips the missing kid and finds no page to recover,
    /// giving a real (not injected) render failure at the same seam production
    /// traffic would hit for a truncated/corrupt page tree.
    pub(super) fn pdf_with_a_missing_second_kid() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));

        let page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! {},
            "Contents" => content_id,
        };
        document.objects.insert(page_id, Object::Dictionary(page));

        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into(), Object::Reference((page_id.0 + 1000, 0))],
            "Count" => 2,
        };
        document.objects.insert(pages_id, Object::Dictionary(pages));

        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    fn assert_xberg_native_pdf_applies_rotation(bytes: Vec<u8>) {
        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("fixture PDF must open");
        let rendered = crate::pdf::render::render_page_with_safeguards(&document, 0, 72, None, &mut Vec::new())
            .expect("rotated fixture must render");
        let rotations = crate::pdf::render::get_page_rotations(&document, 1);
        let (media_width, media_height) = document
            .get_page_media_box(0)
            .map(|(llx, lly, urx, ury)| ((urx - llx).abs(), (ury - lly).abs()))
            .expect("fixture must have a MediaBox");

        assert_eq!(rotations, vec![90]);
        assert!(
            rendered.height > rendered.width,
            "rotated landscape page must render as portrait"
        );
        assert_eq!(
            displayed_page_dimensions(media_width, media_height, rotations[0]),
            (100.0, 200.0)
        );
    }

    #[test]
    fn batch_cardinality_accepts_one_result_per_rendered_page() {
        assert!(validate_batch_cardinality(3, 3).is_ok());
    }

    fn hint(class_name: crate::pdf::structure::types::LayoutHintClass) -> crate::pdf::structure::types::LayoutHint {
        crate::pdf::structure::types::LayoutHint {
            class_name,
            confidence: 0.9,
            left: 0.0,
            bottom: 0.0,
            right: 10.0,
            top: 10.0,
        }
    }

    /// Four Letter-sized pages at 150 DPI, one with a table: the pass keeps that raster and
    /// replaces the other three, so the retained bytes are a quarter of the rendered ones.
    #[test]
    fn layout_pass_keeps_only_the_rasters_a_native_reader_can_read() {
        use crate::pdf::structure::types::LayoutHintClass::{Table, Text};

        let mut layout = super::ChunkedLayout::with_capacity(4, true);
        let pages = [
            vec![hint(Text)],
            vec![hint(Table)],
            Vec::new(),
            vec![hint(Text), hint(Text)],
        ];
        let kept: Vec<_> = pages
            .iter()
            .map(|hints| layout.retain_raster(image::RgbImage::new(1275, 1650), hints, false))
            .collect();

        let page_bytes = 1275 * 1650 * 3;
        assert_eq!(
            layout.raster_stats,
            super::RasterRetention {
                rendered_bytes: 4 * page_bytes,
                retained_bytes: page_bytes
                    + 3 * (FAILED_RENDER_PLACEHOLDER_SIDE * FAILED_RENDER_PLACEHOLDER_SIDE * 3) as usize,
                retained_pages: 1,
                pruned_pages: 3,
            }
        );
        assert_eq!(kept[1].dimensions(), (1275, 1650));
        assert_eq!(
            kept[0].dimensions(),
            (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE)
        );
    }

    #[test]
    fn a_page_ocr_may_route_keeps_its_raster_and_a_page_no_ocr_reads_is_pruned() {
        use crate::pdf::structure::types::LayoutHintClass::Text;

        let raster_after = |config: &crate::core::config::ExtractionConfig| {
            let mut layout =
                super::ChunkedLayout::with_capacity(1, super::markdown_gated_handling(config).prunes_unread_rasters());
            layout
                .retain_raster(image::RgbImage::new(100, 120), &[hint(Text)], false)
                .dimensions()
        };

        #[cfg(feature = "ocr-pipeline")]
        {
            let ocr_on = crate::core::config::ExtractionConfig::default();
            assert_eq!(raster_after(&ocr_on), (100, 120));
        }

        let ocr_off = crate::core::config::ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };
        assert_eq!(
            raster_after(&ocr_off),
            (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE)
        );
    }

    async fn markdown_layout_raster(config: &crate::core::config::ExtractionConfig) -> (u32, u32) {
        let detection = crate::layout::DetectionResult::new(100, 120, Vec::new());
        let selection = crate::core::layout_pages::LayoutPageSelection::new(vec![1]);
        let config = crate::core::config::ExtractionConfig {
            use_layout_for_markdown: true,
            layout: Some(Default::default()),
            ..config.clone()
        };
        let (images, ..) = super::TEST_SELECTED_PAGE_DETECTIONS
            .scope(
                detection,
                super::maybe_run_layout_for_markdown_with_pages(bytes::Bytes::new(), &config, Some(&selection)),
            )
            .await;
        let images = images.expect("the selected page is laid out");
        assert_eq!(images.len(), 1);
        images[0].dimensions()
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn the_markdown_layout_pass_prunes_rasters_only_when_ocr_cannot_run() {
        let placeholder = (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE);
        let ocr_off = crate::core::config::ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..Default::default()
        };
        assert_eq!(markdown_layout_raster(&ocr_off).await, placeholder);

        let ocr_disabled_in_its_config = crate::core::config::ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig {
                enabled: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(markdown_layout_raster(&ocr_disabled_in_its_config).await, placeholder);

        let ocr_default = crate::core::config::ExtractionConfig::default();
        let expected = if cfg!(feature = "ocr-pipeline") {
            (100, 120)
        } else {
            placeholder
        };
        assert_eq!(markdown_layout_raster(&ocr_default).await, expected);
    }

    #[test]
    fn layout_pass_that_serves_ocr_keeps_every_raster() {
        use crate::pdf::structure::types::LayoutHintClass::Text;

        let mut layout = super::ChunkedLayout::with_capacity(2, false);
        for _ in 0..2 {
            layout.retain_raster(image::RgbImage::new(100, 100), &[hint(Text)], false);
        }

        assert_eq!(layout.raster_stats.retained_bytes, layout.raster_stats.rendered_bytes);
        assert_eq!(layout.raster_stats.pruned_pages, 0);
    }

    #[test]
    fn degraded_pages_are_recorded_by_raster_position() {
        let mut layout = super::ChunkedLayout::with_capacity(3, false);
        for (position, degraded) in [(0, false), (1, true), (2, false)] {
            let mut page = rendered_page(position + 5, 20, 100.0);
            page.degraded_render = degraded.then(|| "omitted".to_string());
            layout.record_render(&page);
        }

        assert_eq!(layout.degraded_pages, vec![1]);
        assert_eq!(layout.degraded_renders, vec!["omitted".to_string()]);
    }

    #[test]
    fn a_failed_render_is_never_kept_as_a_reusable_raster() {
        let mut layout = super::ChunkedLayout::with_capacity(1, false);
        let page = layout.retain_raster(super::render_failure_placeholder(), &[], true);

        assert!(super::layout_rasters_pruned(&[page]));
    }

    #[test]
    fn a_pruned_raster_is_told_apart_from_a_detected_one_by_identity() {
        let full = std::sync::Arc::new(image::RgbImage::new(100, 120));
        assert!(!super::layout_rasters_pruned(std::slice::from_ref(&full)));

        let pruned = super::pruned_raster();
        assert!(super::layout_rasters_pruned(&[full, pruned]));
    }

    #[test]
    fn a_page_that_renders_at_the_placeholder_size_is_not_taken_for_a_pruned_one() {
        use crate::pdf::structure::types::LayoutHintClass::Text;

        let side = FAILED_RENDER_PLACEHOLDER_SIDE;

        let mut kept = super::ChunkedLayout::with_capacity(1, true);
        let table_page = kept.retain_raster(
            image::RgbImage::new(side, side),
            &[hint(crate::pdf::structure::types::LayoutHintClass::Table)],
            false,
        );
        assert!(!super::layout_rasters_pruned(&[table_page]));

        let mut pruned = super::ChunkedLayout::with_capacity(1, true);
        let text_page = pruned.retain_raster(image::RgbImage::new(side, side), &[hint(Text)], false);
        assert_eq!(pruned.raster_stats.pruned_pages, 1);
        assert!(super::layout_rasters_pruned(&[text_page]));
    }

    /// Whether a markdown-pass page holding one region of `class_name` keeps its raster.
    fn keeps_raster_for(class_name: crate::pdf::structure::types::LayoutHintClass) -> bool {
        let mut layout = super::ChunkedLayout::with_capacity(1, true);
        let kept = layout.retain_raster(image::RgbImage::new(100, 100), &[hint(class_name)], false);
        !super::layout_rasters_pruned(&[kept])
    }

    #[test]
    fn a_picture_region_keeps_the_page_raster() {
        assert!(keeps_raster_for(crate::pdf::structure::types::LayoutHintClass::Picture));
    }

    #[test]
    fn a_formula_region_keeps_the_page_raster() {
        assert!(keeps_raster_for(crate::pdf::structure::types::LayoutHintClass::Formula));
    }

    #[test]
    fn an_other_region_keeps_the_page_raster() {
        assert!(keeps_raster_for(crate::pdf::structure::types::LayoutHintClass::Other));
    }

    #[test]
    fn regions_no_native_reader_reads_do_not_keep_the_page_raster() {
        use crate::pdf::structure::types::LayoutHintClass::{
            Caption, Code, DocumentIndex, Footnote, Form, KeyValueRegion, ListItem, PageFooter, PageHeader,
            SectionHeader, Text, Title,
        };

        for class_name in [
            Title,
            SectionHeader,
            Code,
            ListItem,
            Caption,
            Footnote,
            PageHeader,
            PageFooter,
            DocumentIndex,
            Form,
            KeyValueRegion,
            Text,
        ] {
            assert!(!keeps_raster_for(class_name), "{}", class_name.label());
        }
    }

    /// Loads the RT-DETR layout model.
    #[test]
    fn only_the_markdown_pass_prunes_unread_page_rasters() {
        if std::env::var("XBERG_SKIP_LIVE_HF").ok().as_deref() == Some("1") {
            eprintln!("XBERG_SKIP_LIVE_HF=1, skipping");
            return;
        }
        let bytes = prose_pdf(20, "");
        let config = LayoutDetectionConfig::default();

        for (handling, pruned) in [
            (GatedPageHandling::SkipRender, true),
            (GatedPageHandling::RenderWithoutInference, false),
        ] {
            let (output, _) = super::run_layout_for_pdf_pages(&bytes, &config, 1, handling).expect("layout pass");
            let (images, _, hints, _) = output.data.expect("layout data");
            assert!(
                !super::raster_has_native_reader(&hints[0]),
                "the prose page must hold no region a native reader reads"
            );
            assert_eq!(super::layout_rasters_pruned(&images), pruned, "{handling:?}");
        }
    }

    #[test]
    fn batch_cardinality_rejects_truncated_results() {
        let error = validate_batch_cardinality(3, 2).expect_err("truncated results must fail");
        assert!(error.to_string().contains("2 results for 3 rendered pages"));
    }

    #[test]
    fn render_failure_placeholder_is_nonempty_and_white() {
        let image = render_failure_placeholder();

        assert_eq!(
            image.dimensions(),
            (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE)
        );
        assert!(image.pixels().all(|pixel| pixel.0 == [u8::MAX; 3]));
    }

    #[test]
    fn assembly_preserves_page_order_and_detection_mapping() {
        let pages = vec![rendered_page(0, 10, 100.0), rendered_page(1, 20, 110.0)];
        let detections = vec![
            Some(crate::layout::DetectionResult {
                page_width: 10,
                page_height: 20,
                detections: Vec::new(),
                deformation: None,
            }),
            Some(crate::layout::DetectionResult {
                page_width: 20,
                page_height: 20,
                detections: Vec::new(),
                deformation: None,
            }),
        ];

        let assembled = assemble_layout_chunk(pages, detections).expect("aligned chunk must assemble");

        assert_eq!(assembled[0].image.width(), 10);
        assert_eq!(assembled[0].result.page_width_pts, 100.0);
        assert_eq!(assembled[0].detection.page_width, 10);
        assert_eq!(assembled[1].image.width(), 20);
        assert_eq!(assembled[1].result.page_width_pts, 110.0);
        assert_eq!(assembled[1].detection.page_width, 20);
    }

    #[test]
    fn assembly_keeps_failed_render_slot_with_empty_detection() {
        let mut failed_page = rendered_page(1, 20, 110.0);
        failed_page.image = None;

        let assembled = assemble_layout_chunk(vec![failed_page], vec![None]).expect("failed render must stay aligned");

        assert_eq!(
            assembled[0].image.dimensions(),
            (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE)
        );
        assert!(assembled[0].detection.detections.is_empty());
        assert_eq!(assembled[0].result.page_width_pts, 110.0);
    }

    #[test]
    fn assembly_rejects_detection_cardinality_mismatch() {
        let error = assemble_layout_chunk(vec![rendered_page(0, 10, 100.0)], Vec::new())
            .err()
            .expect("missing detection slot must fail");

        assert!(error.to_string().contains("0 results for 1 rendered pages"));
    }

    fn gate_decision(run_layout: bool) -> PageGateDecision {
        PageGateDecision {
            run_layout,
            reason: if run_layout {
                crate::pdf::layout_gate::GateReason::TableText
            } else {
                crate::pdf::layout_gate::GateReason::PlainText
            },
        }
    }

    /// A one-page single-column prose PDF with a real text content stream,
    /// under `drawing` (content operators painted before the text).
    fn prose_pdf(lines: usize, drawing: &str) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let mut content = format!("{drawing}BT /F1 10 Tf 72 720 Td 14 TL\n");
        for line in 0..lines {
            content.push_str(&format!(
                "(Line {line} of steady single column prose with enough characters to pass the floor.) Tj T*\n"
            ));
        }
        content.push_str("ET");
        let content_id = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = document.new_object_id();
        document.objects.insert(
            page_id,
            Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "Contents" => content_id,
            }),
        );
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// End-to-end `Auto` on real PDF bytes: the gate skips plain prose, and
    /// the runner returns no layout data before any engine init (this test
    /// must never need ONNX models). The gate is asserted first so a gate
    /// regression fails here rather than in an engine-init attempt.
    #[test]
    fn auto_strategy_gates_prose_page_and_skips_the_layout_pass_entirely() {
        use crate::core::config::layout::LayoutStrategy;

        let bytes = prose_pdf(20, "");
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("fixture PDF must open");
        let decisions = crate::pdf::layout_gate::decide_pages(&doc, 1, true);
        assert_eq!(decisions.len(), 1);
        assert!(
            !decisions[0].run_layout,
            "prose fixture must be gated, got {:?}",
            decisions[0].reason
        );
        assert_eq!(decisions[0].reason, crate::pdf::layout_gate::GateReason::PlainText);

        let config = crate::core::config::layout::LayoutDetectionConfig {
            strategy: LayoutStrategy::Auto,
            ..Default::default()
        };
        let (output, render_warning) =
            super::run_layout_for_pdf_pages(&bytes, &config, 1, GatedPageHandling::SkipRender)
                .expect("all-gated run must succeed without a layout engine");
        assert!(output.data.is_none(), "all-gated prose must skip the layout pass");
        assert!(
            render_warning.is_none(),
            "all-gated run performs no renders and must not warn"
        );
        let recorded = output.gate_decisions.expect("auto strategy must record decisions");
        assert_eq!(recorded, decisions);
    }

    /// A shaded panel under prose selects the page through the graphics rule;
    /// with `auto_graphics_pages` off the page is gated and no engine loads.
    #[test]
    fn auto_graphics_pages_off_gates_a_shaded_prose_page() {
        use crate::core::config::layout::LayoutStrategy;
        use crate::pdf::layout_gate::GateReason;

        let bytes = prose_pdf(20, "0.9 g 72 300 468 300 re f\n");
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("fixture PDF must open");
        let with_graphics = crate::pdf::layout_gate::decide_pages(&doc, 1, true);
        assert_eq!(with_graphics[0].reason, GateReason::GraphicsHeavy);
        assert!(with_graphics[0].run_layout);

        let config = crate::core::config::layout::LayoutDetectionConfig {
            strategy: LayoutStrategy::Auto,
            auto_graphics_pages: false,
            ..Default::default()
        };
        let (output, _) = super::run_layout_for_pdf_pages(&bytes, &config, 1, GatedPageHandling::SkipRender)
            .expect("all-gated run must succeed without a layout engine");
        assert!(output.data.is_none(), "a gated page must skip the layout pass");
        let recorded = output.gate_decisions.expect("auto strategy must record decisions");
        assert_eq!(recorded[0].reason, GateReason::PlainText);
    }

    #[test]
    fn prose_on_a_full_page_background_fill_is_plain_text() {
        let bytes = prose_pdf(20, "0.95 g 0 0 612 792 re f\n");
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
        let decisions = crate::pdf::layout_gate::decide_pages(&doc, 1, true);
        assert_eq!(decisions[0].reason, crate::pdf::layout_gate::GateReason::PlainText);
    }

    #[test]
    fn only_gate_selected_pages_with_real_rasters_enter_the_inference_batch() {
        let selected_with_image = rendered_page(0, 10, 100.0);
        let mut gated_with_image = rendered_page(1, 10, 100.0);
        gated_with_image.run_inference = false;
        let mut selected_render_failed = rendered_page(2, 10, 100.0);
        selected_render_failed.image = None;

        assert!(super::enters_inference_batch(&selected_with_image));
        assert!(!super::enters_inference_batch(&gated_with_image));
        assert!(!super::enters_inference_batch(&selected_render_failed));
    }

    #[test]
    fn gated_page_assembles_placeholder_image_with_empty_detection_and_hints() {
        let mut gated = rendered_page(0, 10, 100.0);
        gated.image = None;
        gated.run_inference = false;

        let assembled = assemble_layout_chunk(vec![gated], vec![None]).expect("gated page must stay aligned");

        assert_eq!(
            assembled[0].image.dimensions(),
            (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE)
        );
        assert!(assembled[0].detection.detections.is_empty());
        assert!(assembled[0].hints.is_empty());
    }

    #[test]
    fn absent_gate_decisions_select_every_page() {
        assert!(gate_selects_page(None, 0));
        assert!(gate_selects_page(None, 7));
    }

    #[test]
    fn gate_decisions_beyond_the_vector_fail_open_to_running_the_model() {
        let decisions = vec![gate_decision(false)];
        assert!(gate_selects_page(Some(&decisions), 1));
    }

    #[test]
    fn gated_page_is_excluded_and_selected_page_is_kept() {
        let decisions = vec![gate_decision(false), gate_decision(true)];
        assert!(!gate_selects_page(Some(&decisions), 0));
        assert!(gate_selects_page(Some(&decisions), 1));
    }

    fn letter_page_pdf(crop_box: Option<[i64; 4]>) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let page_id = document.new_object_id();
        let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => dictionary! {},
            "Contents" => content_id,
        };
        if let Some(crop_box) = crop_box {
            page.set("CropBox", crop_box.iter().map(|&v| Object::from(v)).collect::<Vec<_>>());
        }
        document.objects.insert(page_id, Object::Dictionary(page));
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// The OCR route and a page without a CropBox keep the whole raster.
    #[test]
    fn should_infer_markdown_layout_on_the_cropbox_only() {
        let render = |bytes: Vec<u8>, gated_handling: GatedPageHandling| {
            let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
            render_layout_chunk(
                &doc,
                &[0],
                0,
                1,
                None,
                gated_handling,
                RenderBudget {
                    security_limits: &crate::security::SecurityLimits::default(),
                    images_config: None,
                    render_warnings: None,
                },
            )
            .remove(0)
        };
        let cropped = letter_page_pdf(Some([50, 102, 562, 742]));

        let page = render(cropped.clone(), GatedPageHandling::SkipRender);
        let image = page.image.as_ref().expect("the page renders");
        assert_eq!(image.dimensions(), (1_275, 1_650), "Letter at the default 150 dpi");
        assert_eq!(page.inference_crop, Some((104, 104, 1_067, 1_333)));

        let ocr_page = render(cropped, GatedPageHandling::RenderWithoutInference);
        assert_eq!(ocr_page.inference_crop, None, "the OCR route keeps the whole page");

        let uncropped = render(letter_page_pdf(None), GatedPageHandling::SkipRender);
        assert_eq!(uncropped.inference_crop, None);
    }

    /// SkipRender must not rasterise gated pages; RenderWithoutInference must.
    #[test]
    fn gated_handling_controls_whether_gated_pages_render() {
        let bytes = rotated_pdf(false, 90);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
        let decisions = vec![gate_decision(false)];

        let skipped = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            Some(&decisions),
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &crate::security::SecurityLimits::default(),
                images_config: None,
                render_warnings: None,
            },
        );
        assert!(skipped[0].image.is_none(), "gated page must not render");
        assert!(!skipped[0].run_inference);

        let rendered = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            Some(&decisions),
            GatedPageHandling::RenderWithoutInference,
            RenderBudget {
                security_limits: &crate::security::SecurityLimits::default(),
                images_config: None,
                render_warnings: None,
            },
        );
        assert!(rendered[0].image.is_some(), "OCR-path gated page must still render");
        assert!(!rendered[0].run_inference, "gated page must stay out of the ONNX batch");
    }

    #[test]
    fn skip_render_keep_rasters_does_not_render_a_gated_page() {
        let bytes = rotated_pdf(false, 90);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
        let decisions = vec![gate_decision(false)];
        let budget = RenderBudget {
            security_limits: &crate::security::SecurityLimits::default(),
            images_config: None,
            render_warnings: None,
        };

        let skipped = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            Some(&decisions),
            GatedPageHandling::SkipRenderKeepRasters,
            budget,
        );
        assert!(skipped[0].image.is_none(), "gated page must not render");
        assert!(
            skipped[0].raster_dpi.is_none(),
            "gated page must not supply a raster DPI"
        );
        assert!(!skipped[0].run_inference);

        let rendered = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            Some(&decisions),
            GatedPageHandling::RenderWithoutInference,
            budget,
        );
        assert!(rendered[0].image.is_some(), "OCR-path gated page must still render");
        assert!(!rendered[0].run_inference, "gated page must stay out of the ONNX batch");
    }

    // `feature = "ocr"` exactly, not `any(ocr, ocr-pipeline)`: the standalone
    // arm calls `render_selected_pages_for_ocr`, which is `ocr`-gated.
    #[cfg(feature = "ocr")]
    #[test]
    fn layout_and_standalone_ocr_paths_share_rotation_normalization() {
        for rotation in [0, 90, 180, 270] {
            let bytes = rotated_pdf(false, rotation);
            let standalone = crate::extractors::pdf::ocr::render_selected_pages_for_ocr(
                &bytes::Bytes::copy_from_slice(&bytes),
                &[0],
            )
            .expect("standalone OCR page should render")
            .pop()
            .expect("fixture should contain one page")
            .1
            .to_rgb8();
            let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("layout OCR fixture PDF must open");
            let mut layout_pages = render_layout_chunk(
                &document,
                &[rotation as u32],
                0,
                1,
                None,
                GatedPageHandling::RenderWithoutInference,
                RenderBudget {
                    security_limits: &crate::security::SecurityLimits::default(),
                    images_config: None,
                    render_warnings: None,
                },
            );
            let layout = layout_pages
                .pop()
                .and_then(|page| page.image)
                .expect("layout OCR page should render");

            assert_eq!(layout.dimensions(), standalone.dimensions(), "PDF rotation {rotation}");
            assert_eq!(layout.as_raw(), standalone.as_raw(), "PDF rotation {rotation}");
        }
    }

    #[test]
    fn xberg_native_pdf_applies_direct_page_rotation() {
        assert_xberg_native_pdf_applies_rotation(rotated_pdf(false, 90));
    }

    #[test]
    fn xberg_native_pdf_applies_inherited_page_rotation() {
        assert_xberg_native_pdf_applies_rotation(rotated_pdf(true, 90));
    }

    /// Drives a genuine, unrenderable page through the full
    /// `run_layout_for_pdf_pages` entry point (#196): the fixture's page tree
    /// declares `/Count 2` but its second kid does not exist, so xberg_native_pdf's
    /// page lookup for index 1 fails for real — this is not an injected error.
    /// The other page renders and runs inference normally, proving the
    /// warning is additive rather than replacing the successful pages.
    #[test]
    fn should_return_exact_render_failure_warning_when_a_page_fails_to_render() {
        use crate::core::config::layout::LayoutStrategy;

        let bytes = pdf_with_a_missing_second_kid();
        let config = LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            ..Default::default()
        };

        let (output, warning) = super::run_layout_for_pdf_pages(&bytes, &config, 1, GatedPageHandling::SkipRender)
            .expect("the run must succeed even though one page failed to render");

        let (images, _results, _hints, _detections) = output
            .data
            .expect("the one real page rendered fine, so layout data must be present");
        assert_eq!(
            images.len(),
            2,
            "both page slots must stay present despite the render failure"
        );

        let warning = warning.expect("a render failure must surface a caller-visible warning");
        assert_eq!(warning.source, "layout");
        assert_eq!(
            warning.message,
            "layout: 1 page(s) could not be prepared for layout analysis and were treated as empty: \
             page 2 failed to render: Invalid PDF: Page index 1 not found by scanning"
        );
    }

    /// A `page_count`-page PDF of blank US Letter pages. At the default 150 dpi
    /// render resolution each page rasterises to 1275 × 1650 × 3 bytes, the page
    /// size #1721's accumulation arithmetic is stated in.
    fn blank_letter_pages_pdf(page_count: usize) -> Vec<u8> {
        blank_pages_pdf(page_count, (612, 792))
    }

    fn blank_pages_pdf(page_count: usize, (width_pts, height_pts): (i64, i64)) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let mut kids = Vec::with_capacity(page_count);
        for _ in 0..page_count {
            let content_id = document.add_object(Stream::new(dictionary! {}, Vec::new()));
            let page_id = document.new_object_id();
            document.objects.insert(
                page_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), width_pts.into(), height_pts.into()],
                    "Resources" => dictionary! {},
                    "Contents" => content_id,
                }),
            );
            kids.push(Object::Reference(page_id));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => page_count as i64,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// Regression test for #1721.
    ///
    /// The inference budget is charged per chunk. Before this fix every raster
    /// the pass had already assembled was charged as well, so the running total
    /// crossed `max_content_size` partway through a long document, the whole
    /// layout pass failed, and extraction finished with no layout hints and a
    /// warning the caller could not tell from "the model found nothing".
    ///
    /// Thirteen Letter pages is the smallest fixture that crosses it at the
    /// 100 MiB default: the second chunk charged the eight retained rasters
    /// (50,490,000 B), its own five (31,556,250 B) and one model workspace
    /// (24,576,000 B), for 106,622,250 B against 104,857,600 B. Twelve pages
    /// stayed under, so a shorter fixture passes on the broken tree and proves
    /// nothing.
    #[test]
    fn layout_completes_on_a_document_longer_than_the_retained_rasters_used_to_allow() {
        use crate::core::config::layout::LayoutStrategy;

        const PAGE_COUNT: usize = 13;
        const LETTER_RASTER_AT_DEFAULT_DPI: (u32, u32) = (1_275, 1_650);
        // The second chunk is what charges the first chunk's retained rasters, so a
        // fixture at or below the chunk size cannot reach the defect at all.
        const { assert!(PAGE_COUNT > super::LAYOUT_BATCH_CHUNK_SIZE) };

        let bytes = blank_letter_pages_pdf(PAGE_COUNT);
        let config = LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            ..Default::default()
        };

        let (output, render_warning) =
            super::run_layout_for_pdf_pages(&bytes, &config, 1, GatedPageHandling::SkipRender)
                .expect("a thirteen-page document must complete the layout pass");

        assert!(
            render_warning.is_none(),
            "every page of the fixture renders: {render_warning:?}"
        );
        let (images, _results, _hints, detections) = output
            .data
            .expect("layout data must survive a document longer than twelve pages");
        assert_eq!(images.len(), PAGE_COUNT);
        assert_eq!(detections.len(), PAGE_COUNT);
        for (page_index, detection) in detections.iter().enumerate() {
            assert_eq!(
                (detection.page_width, detection.page_height),
                LETTER_RASTER_AT_DEFAULT_DPI,
                "page {} must carry a detection result taken from its own raster, not a placeholder",
                page_index + 1
            );
        }
    }

    /// Four pages whose rasters each fit `max_content_size` but whose sum does not used to share
    /// one chunk, so the chunk's rasters plus one model workspace exceeded the default budget and
    /// the whole document lost layout. Large scans hit this at four pages (2586x3346 rasters).
    /// The chunk now closes before the page that would not fit, and every page gets a detection.
    #[test]
    fn layout_splits_a_chunk_whose_rasters_together_exceed_the_budget() {
        use crate::core::config::layout::LayoutStrategy;

        const PAGE_COUNT: usize = 4;
        // `landscape_layout_render_fits_default_budget_and_keeps_pdf_points` pins this render.
        const LANDSCAPE_RASTER_AT_DEFAULT_LIMITS: (u32, u32) = (3_921, 2_205);
        let limits = crate::security::SecurityLimits::default();
        let (width, height) = LANDSCAPE_RASTER_AT_DEFAULT_LIMITS;
        let page_bytes = crate::extraction::image_decode::decoded_byte_count(width, height, 3).expect("raster size");
        assert!(
            crate::layout::engine::validate_layout_inference_peak(
                width,
                height,
                page_bytes * PAGE_COUNT as u64,
                1,
                &limits
            )
            .is_err(),
            "the fixture must be one the single-chunk accounting refused"
        );
        const { assert!(PAGE_COUNT <= super::LAYOUT_BATCH_CHUNK_SIZE) };

        let bytes = blank_pages_pdf(PAGE_COUNT, (1_920, 1_080));
        let config = LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            ..Default::default()
        };
        let (output, render_warning) = super::run_layout_for_pdf_pages_with_security_limits(
            &bytes,
            &config,
            1,
            GatedPageHandling::SkipRender,
            &limits,
            None,
        )
        .expect("pages that each fit the budget must complete the layout pass");

        assert!(render_warning.is_none(), "{render_warning:?}");
        let (images, _results, _hints, detections) = output.data.expect("layout data");
        assert_eq!(images.len(), PAGE_COUNT);
        assert_eq!(detections.len(), PAGE_COUNT);
        for (page_index, detection) in detections.iter().enumerate() {
            assert_eq!(
                (detection.page_width, detection.page_height),
                LANDSCAPE_RASTER_AT_DEFAULT_LIMITS,
                "page {} must carry a detection from its own raster, not a placeholder",
                page_index + 1
            );
        }
    }

    /// Splitting chunks must not admit a page whose own raster and one model workspace exceed the
    /// budget: it is refused with the single-page error, not dropped or extracted without a check.
    #[test]
    fn layout_still_refuses_a_page_that_exceeds_the_budget_alone() {
        use crate::core::config::layout::LayoutStrategy;

        // A 1275x1650 Letter raster (6,311,250 B) renders within this budget, but with the
        // 24,576,000 B model workspace it needs 30,887,250 B.
        let limits = crate::security::SecurityLimits {
            max_content_size: 30_000_000,
            ..Default::default()
        };
        let config = LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            ..Default::default()
        };
        let error = super::run_layout_for_pdf_pages_with_security_limits(
            &blank_letter_pages_pdf(2),
            &config,
            1,
            GatedPageHandling::SkipRender,
            &limits,
            None,
        )
        .err()
        .expect("a page over budget on its own must fail the layout pass");

        assert!(
            matches!(error, XbergError::Validation { .. }),
            "the refusal must stay a validation error: {error:?}"
        );
        assert!(
            error.to_string().contains(
                "Image dimensions 1275x1650 require 30887250 live image-processing bytes, exceeding or invalid \
                 under security_limits.max_content_size (30000000 bytes)"
            ),
            "{error}"
        );
    }

    /// #196's combination step: a CPU-retry recovery warning and a
    /// page-render-failure warning firing on the same attempt must both
    /// survive `combine_layout_warnings`, concatenated rather than one
    /// discarding the other.
    #[test]
    fn should_concatenate_cpu_retry_and_render_failure_warnings_without_dropping_either() {
        let cpu_retry_warning = crate::inference::discovery::cpu_recovery_warning(
            "layout",
            "layout inference",
            &XbergError::Other("CoreML ExecuteKernel failed".to_string()),
        );
        let render_failure_warning = super::page_render_failure_warning(&["page 2 failed to render: boom".to_string()]);

        let combined = super::combine_layout_warnings(Some(cpu_retry_warning), Some(render_failure_warning))
            .expect("both warnings present must combine rather than one being dropped");

        assert_eq!(combined.source, "layout");
        assert_eq!(
            combined.message,
            "automatic layout inference failed (CoreML ExecuteKernel failed); recovered on CPU; \
             layout: 1 page(s) could not be prepared for layout analysis and were treated as empty: \
             page 2 failed to render: boom"
        );
    }

    /// One-page fixture whose `/Font` resource is a PDF string rather than a
    /// font dictionary, mirroring `build_pdf_with_malformed_font_resource` in
    /// `tests/issue_291_dropped_glyph_warning.rs`. Duplicated here (rather
    /// than shared) because `run_layout_for_pdf_pages_async` is private to
    /// this crate and unreachable from that external integration test.
    /// `xberg_native_pdf`'s `PageRenderer::load_resources` requires every `/Font`
    /// resource to resolve to a dictionary and logs a sanitized static warning
    /// ("rendering text with fallback font data", with the diagnosis carried in
    /// structured tracing fields rather than the message -- see `page_renderer.rs`'s
    /// `load_resources`) then drops the glyph rather than failing the page.
    #[cfg(feature = "tokio-runtime")]
    fn malformed_font_layout_fixture() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(Object::string_literal("NotAFontDict"));
        let content = "BT /F1 24 Tf 72 700 Td (Hello) Tj ET";
        let content_id = document.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let page_id = document.new_object_id();
        document.objects.insert(
            page_id,
            Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 300.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                "Contents" => content_id,
            }),
        );
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    #[cfg(feature = "tokio-runtime")]
    /// A failed layout pass leaves the document without its hints, so it must not be cached.
    #[tokio::test]
    async fn a_document_without_its_failed_layout_pass_is_not_cached() {
        use crate::core::extractor::cacheability;

        let config = crate::core::config::ExtractionConfig {
            layout: Some(Default::default()),
            use_layout_for_markdown: true,
            ..Default::default()
        };
        cacheability::scope(async {
            let content = bytes::Bytes::from_static(b"not a PDF");
            let layout = super::maybe_run_layout_for_markdown_with_pages(content, &config, None).await;
            let warning = layout.5.expect("the failure is a warning");
            assert!(
                warning.message.contains("layout detection failed"),
                "{}",
                warning.message
            );
            assert!(!cacheability::can_publish_outer_result());
        })
        .await;
    }

    /// Regression test for #353: the layout pass renders inside `spawn_blocking`, on another
    /// thread than the extraction's, and returns the warnings of those renders with its result.
    ///
    /// The page's font resource is structurally invalid, so `xberg_native_pdf` drops every glyph
    /// drawn with it and reports the drop (see the fixture of
    /// `tests/issue_291_dropped_glyph_warning.rs`).
    #[tokio::test]
    async fn glyph_drop_warnings_survive_the_spawn_blocking_layout_pass() {
        use crate::core::config::layout::LayoutStrategy;

        let bytes = malformed_font_layout_fixture();
        let config = LayoutDetectionConfig {
            strategy: LayoutStrategy::Always,
            ..Default::default()
        };

        let (attempt, glyph_drop_warnings) = super::run_layout_for_pdf_pages_async(
            &bytes,
            &config,
            1,
            GatedPageHandling::SkipRender,
            &crate::security::SecurityLimits::default(),
            None,
        )
        .await
        .expect("malformed-font page must still render (and complete the layout pass) despite the glyph drop");

        assert!(
            attempt.output.data.is_some(),
            "the page rendered fine (the glyph was dropped, not the render), so layout data must be present"
        );

        assert_eq!(
            glyph_drop_warnings.len(),
            1,
            "the layout pass must return exactly the one glyph-drop warning of its render, got: {glyph_drop_warnings:?}"
        );
        let warning = &glyph_drop_warnings[0];
        assert_eq!(
            warning.source, "pdf-render",
            "glyph-drop warnings must be sourced \"pdf-render\", got: {}",
            warning.source
        );
        assert!(
            warning.message.contains("Page 1"),
            "warning must name the affected page, got: {}",
            warning.message
        );
        assert!(
            warning.message.contains("rendering text with fallback font data"),
            "warning must carry xberg_native_pdf's sanitized static message; the actual \
             diagnosis now lives in structured tracing fields, not the message, got: {}",
            warning.message
        );
    }

    #[test]
    fn layout_hints_of_a_page_whose_media_box_starts_off_the_origin_are_in_user_space() {
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[0, 100, 612, 892]))
            .expect("offset fixture must open");
        let limits = crate::security::SecurityLimits::default();
        let mut pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        );
        let page = pages.pop().expect("one physical page");
        let (width, height) = page.image.as_ref().expect("actual layout raster").dimensions();
        let detected = crate::layout::DetectionResult {
            page_width: width,
            page_height: height,
            detections: vec![crate::layout::LayoutDetection::new(
                crate::layout::LayoutClass::Table,
                0.9,
                crate::layout::BBox::new(0.0, 0.0, width as f32 / 2.0, height as f32 / 2.0),
            )],
            deformation: None,
        };

        let assembled = super::assemble_layout_page(page, Some(detected));

        assert_eq!(assembled.result.page_origin_pts, (0.0, 100.0));
        assert_eq!(assembled.result.page_height_pts, 792.0);
        let [hint] = assembled.hints.as_slice() else {
            panic!("expected one projected detection");
        };
        assert!(hint.left.abs() < 0.001 && (hint.right - 306.0).abs() < 0.001);
        assert!((hint.top - 892.0).abs() < 0.001 && (hint.bottom - 496.0).abs() < 0.001);
    }

    #[test]
    fn landscape_layout_render_fits_default_budget_and_keeps_pdf_points() {
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[0, 0, 1920, 1080]))
            .expect("landscape fixture must open");
        let limits = crate::security::SecurityLimits::default();
        let mut pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        );
        let page = pages.pop().expect("one physical page");
        assert!(page.render_failure.is_none(), "{:?}", page.render_failure);
        assert!(page.run_inference);
        assert!(page.raster_dpi.is_none(), "layout does not supply an OCR input raster");
        let (width, height) = page.image.as_ref().expect("actual layout raster").dimensions();
        assert_eq!((width, height), (3921, 2205));
        let detected = crate::layout::DetectionResult {
            page_width: width,
            page_height: height,
            detections: vec![crate::layout::LayoutDetection::new(
                crate::layout::LayoutClass::Formula,
                0.9,
                crate::layout::BBox::new(
                    width as f32 / 4.0,
                    height as f32 / 4.0,
                    width as f32 / 2.0,
                    height as f32 / 2.0,
                ),
            )],
            deformation: None,
        };
        let assembled = super::assemble_layout_page(page, Some(detected));
        assert_eq!(
            (assembled.result.page_width_pts, assembled.result.page_height_pts),
            (1920.0, 1080.0)
        );
        let [hint] = assembled.hints.as_slice() else {
            panic!("expected one projected detection");
        };
        assert!((hint.left - 480.0).abs() < 0.001 && (hint.right - 960.0).abs() < 0.001);
        assert!((hint.bottom - 540.0).abs() < 0.001 && (hint.top - 810.0).abs() < 0.001);
    }

    /// #4300: `images.min_dpi` controls image extraction, so it must not turn a reduced
    /// structure render into a refusal, which would leave the page without detections. ~keep
    #[test]
    fn layout_budget_ignores_the_images_minimum_dpi_gh4300() {
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[0, 0, 1920, 1080]))
            .expect("landscape fixture must open");
        let images = crate::core::config::ImageExtractionConfig {
            auto_adjust_dpi: Some(false),
            target_dpi: Some(150),
            min_dpi: Some(149),
            ..Default::default()
        };
        let pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &Default::default(),
                images_config: Some(&images),
                render_warnings: None,
            },
        );
        assert!(pages[0].render_failure.is_none(), "{:?}", pages[0].render_failure);
        let image = pages[0].image.as_ref().expect("page must render at a reduced DPI");
        assert_eq!(image.dimensions(), (3921, 2205));
    }

    #[test]
    fn layout_render_rejects_over_budget_raster_at_final_dpi() {
        let security_limits = crate::security::SecurityLimits {
            max_content_size: 1 << 20,
            ..Default::default()
        };
        let budget = RenderBudget {
            security_limits: &security_limits,
            images_config: None,
            render_warnings: None,
        };
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[0, 0, 20000, 8]))
            .expect("long narrow fixture must open");

        let pages = render_layout_chunk(&doc, &[0], 0, 1, None, GatedPageHandling::SkipRender, budget);
        let failure = pages[0]
            .render_failure
            .as_deref()
            .expect("budget must reject the raster");
        assert!(
            failure.contains("PDF raster 16112x7 exceeds security_limits.max_content_size"),
            "native render must reject the exact raster at the safeguard DPI: {failure}"
        );
        assert!(pages[0].image.is_none());
    }

    #[test]
    fn layout_render_uses_native_dimensions_for_malformed_media_box_budget() {
        let security_limits = crate::security::SecurityLimits {
            max_content_size: 27 << 20,
            ..Default::default()
        };
        let budget = RenderBudget {
            security_limits: &security_limits,
            images_config: None,
            render_warnings: None,
        };
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[-100, 0]))
            .expect("short MediaBox fixture must open");
        assert_eq!(crate::pdf::render::get_page_dimensions_pt(&doc, 0), (612.0, 792.0));

        let pages = render_layout_chunk(&doc, &[0], 0, 1, None, GatedPageHandling::SkipRender, budget);
        let failure = pages[0]
            .render_failure
            .as_deref()
            .expect("budget must reject the raster");
        assert!(
            failure.contains("PDF raster 1484x1650 exceeds security_limits.max_content_size"),
            "native render must reject the true raster instead of estimating from Letter: {failure}"
        );
        assert!(pages[0].image.is_none());
    }

    #[test]
    fn layout_render_refuses_budget_adjustment_when_media_frames_disagree() {
        let pdf = pdf_with_media_box_objects(false, 0, vec![100.into(), 0.into(), lopdf::Object::Null, 1080.into()]);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf).expect("malformed coordinate fixture must open");
        assert_eq!(crate::pdf::render::get_page_dimensions_pt(&doc, 0), (100.0, 1080.0));
        assert_eq!(doc.get_page_info(0).unwrap().media_box.width, 512.0);
        let security_limits = crate::security::SecurityLimits {
            max_content_size: 27 << 20,
            ..Default::default()
        };
        let pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &security_limits,
                images_config: None,
                render_warnings: None,
            },
        );
        assert!(pages[0].image.is_none());
        let failure = pages[0].render_failure.as_deref().expect("refusal is reported");
        assert!(
            failure.contains("PDF raster 1067x2250 exceeds security_limits.max_content_size"),
            "{failure}"
        );
    }

    #[test]
    fn layout_ocr_uses_native_dpi_budget_with_malformed_media_box() {
        let security_limits = crate::security::SecurityLimits {
            max_content_size: 27 << 20,
            ..Default::default()
        };
        let budget = RenderBudget {
            security_limits: &security_limits,
            images_config: None,
            render_warnings: None,
        };
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[-100, 0]))
            .expect("short MediaBox fixture must open");

        let pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::RenderWithoutInference,
            budget,
        );
        let image = pages[0].image.as_ref().expect("native dimensions fit at reduced DPI");
        assert_eq!(image.dimensions(), (1444, 1606));
    }

    /// #1828: `render_layout_chunk`'s OCR-input render (`GatedPageHandling::RenderWithoutInference`,
    /// i.e. `normalize_for_ocr`) must make the same scan-density render-DPI decision the
    /// non-layout OCR routes make (`crate::pdf::render::render_pdf_ocr_page_with_dpi`), not the plain
    /// `effective_pdf_render_dpi` the markdown-structure render (`SkipRender`) uses. A scan page
    /// (one full-page 400x400px raster over a 100x100pt page, 288 dpi) renders its OCR input at
    /// that density -- 400x400px, not the 150 dpi default's ~208x208px -- while the same page's
    /// markdown-structure render is unaffected and still uses the 150 dpi default.
    ///
    /// Fails on unfixed code (plain `effective_pdf_render_dpi` for both handlings): the OCR
    /// render comes back ~208x208, equal to the markdown-structure render, instead of 400x400.
    #[test]
    fn ocr_render_uses_scan_density_while_markdown_render_keeps_the_default() {
        let scan_bytes = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 1.0, 0);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(scan_bytes).expect("fixture must open");
        let page_rotations = vec![0u32];
        let security_limits = crate::security::SecurityLimits::default();
        let budget = RenderBudget {
            security_limits: &security_limits,
            images_config: None,
            render_warnings: None,
        };

        let ocr_pages = render_layout_chunk(
            &doc,
            &page_rotations,
            0,
            1,
            None,
            GatedPageHandling::RenderWithoutInference,
            budget,
        );
        let ocr_image = ocr_pages[0].image.as_ref().expect("scan page must render");
        assert_eq!(
            (ocr_image.width(), ocr_image.height()),
            (400, 400),
            "OCR input for a scan page must render at the raster's own 288 dpi density, not the 150 dpi default"
        );

        let markdown_pages =
            render_layout_chunk(&doc, &page_rotations, 0, 1, None, GatedPageHandling::SkipRender, budget);
        let markdown_image = markdown_pages[0].image.as_ref().expect("scan page must render");
        assert_eq!(
            (markdown_image.width(), markdown_image.height()),
            (209, 209),
            "the markdown-structure render must be unaffected and keep the 150 dpi default \
             (100pt * 150/72 rounds to 209px)"
        );
    }

    /// #4300: the table model reads the structure render, so the `images` block, which only
    /// controls image extraction, must not change that render's size. ~keep
    #[test]
    fn structure_render_size_is_independent_of_the_images_config_gh4300() {
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf_with_media_box(false, 0, &[0, 0, 612, 792]))
            .expect("Letter fixture must open");
        let security_limits = crate::security::SecurityLimits::default();
        let render = |images_config: Option<&crate::core::config::ImageExtractionConfig>| {
            let budget = RenderBudget {
                security_limits: &security_limits,
                images_config,
                render_warnings: None,
            };
            let pages = render_layout_chunk(&doc, &[0], 0, 1, None, GatedPageHandling::SkipRender, budget);
            pages[0].image.as_ref().expect("page must render").dimensions()
        };
        assert_eq!(render(None), (1275, 1650));
        for max_image_dimension in [64, 1024, 4096] {
            let images = crate::core::config::ImageExtractionConfig {
                max_image_dimension: Some(max_image_dimension),
                ..Default::default()
            };
            assert_eq!(
                render(Some(&images)),
                (1275, 1650),
                "max_image_dimension {max_image_dimension} changed the structure render"
            );
        }
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn ocr_layout_render_retains_exact_budget_dpi_with_its_image() {
        let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(720.0, 720.0);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf).unwrap();
        let limits = crate::security::SecurityLimits {
            max_content_size: 1024 * 1024,
            ..Default::default()
        };
        let pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::RenderWithoutInference,
            RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        );
        assert_eq!(pages[0].image.as_ref().unwrap().dimensions(), (250, 250));
        let warning = pages[0]
            .raster_dpi
            .expect("the actual layout render retains its DPI")
            .empty_text_warning(0)
            .expect("the budget clamped this page");
        assert_eq!(warning.source, "ocr_raster_budget");
        assert_eq!(
            warning.message,
            "Page 1 yielded no usable OCR text after retries; the raster budget reduced rendering \
            from 150 to 25 DPI. Increase security_limits.max_content_size or split/crop the page and retry. \
            A blank page can also produce no text."
        );
    }

    #[test]
    fn layout_budget_refuses_to_render_below_point_dpi() {
        let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(720.0, 720.0);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf).unwrap();
        let limits = crate::security::SecurityLimits {
            max_content_size: 1024 * 1024,
            ..Default::default()
        };
        let pages = render_layout_chunk(
            &doc,
            &[0],
            0,
            1,
            None,
            GatedPageHandling::SkipRender,
            RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        );
        assert!(
            pages[0].image.is_none(),
            "the layout raster cannot downsample below 72 DPI"
        );
        assert!(pages[0].raster_dpi.is_none(), "a failed render has no actual OCR DPI");
        let error = pages[0]
            .render_failure
            .as_deref()
            .expect("the budget refusal is retained");
        assert!(
            error.contains("PDF raster 720x720 exceeds security_limits.max_content_size (1048576 bytes)"),
            "{error}"
        );
    }

    /// The crop is measured from the MediaBox's own corner, not the origin, and clamps to it.
    #[test]
    fn should_measure_visible_crop_rect_from_the_mediabox_corner() {
        use xberg_native_pdf::geometry::Rect;

        // MediaBox [-9 -9 621 801] rendered at 2 px per point.
        let media = Rect::new(-9.0, -9.0, 630.0, 810.0);
        let raster = (1_260, 1_620);
        assert_eq!(
            super::visible_crop_rect(media, Rect::new(41.0, 41.0, 530.0, 710.0), raster),
            Some((100, 100, 1_060, 1_420))
        );
        assert_eq!(
            super::visible_crop_rect(media, Rect::from_points(571.0, 751.0, 41.0, 41.0), raster),
            Some((100, 100, 1_060, 1_420)),
            "a reversed CropBox reads as the same box"
        );
        assert_eq!(
            super::visible_crop_rect(media, Rect::new(-50.0, 41.0, 621.0, 710.0), raster),
            Some((0, 100, 1_160, 1_420))
        );
        assert_eq!(super::visible_crop_rect(media, media, raster), None);
    }

    #[test]
    fn should_shift_inference_crop_detections_back_into_the_page_raster() {
        let mut raster = image::RgbImage::new(1_260, 1_620);
        raster.put_pixel(150, 130, image::Rgb([255, 0, 0]));
        let page = RenderedLayoutPage {
            image: Some(raster),
            inference_crop: Some((100, 100, 1_060, 1_420)),
            ..rendered_page(0, 1, 612.0)
        };
        let crop = super::inference_crop_image(&page).expect("the page has an inference crop");
        assert_eq!(crop.dimensions(), (1_060, 1_420));
        assert_eq!(crop.get_pixel(50, 30), &image::Rgb([255, 0, 0]));

        let mut detection = crate::layout::DetectionResult {
            page_width: 1_060,
            page_height: 1_420,
            detections: vec![
                crate::layout::LayoutDetection::new(
                    crate::layout::LayoutClass::Formula,
                    0.9,
                    crate::layout::BBox::new(50.0, 30.0, 60.0, 40.0),
                )
                .with_quad(vec![
                    crate::layout::Point2D { x: 50.0, y: 30.0 },
                    crate::layout::Point2D { x: 60.0, y: 30.0 },
                    crate::layout::Point2D { x: 60.0, y: 40.0 },
                    crate::layout::Point2D { x: 50.0, y: 40.0 },
                ]),
            ],
            deformation: None,
        };
        super::shift_into_page_frame(&page, &mut detection);
        let bbox = &detection.detections[0].bbox;
        assert_eq!((bbox.x1, bbox.y1, bbox.x2, bbox.y2), (150.0, 130.0, 160.0, 140.0));
        let quad = detection.detections[0]
            .quad
            .as_ref()
            .expect("quad survives frame shift");
        assert_eq!(
            (quad[0].x, quad[0].y, quad[2].x, quad[2].y),
            (150.0, 130.0, 160.0, 140.0)
        );
        assert_eq!((detection.page_width, detection.page_height), (1_260, 1_620));

        let uncropped = rendered_page(0, 1_260, 612.0);
        assert!(super::inference_crop_image(&uncropped).is_none());
        super::shift_into_page_frame(&uncropped, &mut detection);
        assert_eq!(
            detection.detections[0].bbox.x1, 150.0,
            "an uncropped page keeps the model's frame"
        );
    }

    /// Only one batch's crops are live at a time; charging the whole chunk's crops refused this chunk.
    #[test]
    fn default_limits_split_eight_cropped_letter_pages_into_valid_subbatches() {
        let limits = crate::security::SecurityLimits::default();
        let letter_pages = |inference_crop| -> Vec<RenderedLayoutPage> {
            (0..8)
                .map(|page_index| RenderedLayoutPage {
                    page_height_pts: 792.0,
                    page_origin_pts: (0.0, 0.0),
                    image: Some(image::RgbImage::new(1_275, 1_650)),
                    inference_crop,
                    ..rendered_page(page_index, 1, 612.0)
                })
                .collect()
        };
        let positions: Vec<usize> = (0..8).collect();
        let capacity_of = |pages: &[RenderedLayoutPage]| {
            let live = crate::layout::engine::live_raster_bytes(
                pages.iter().filter_map(|page| page.image.as_ref()),
                1_275,
                1_650,
            )
            .expect("eight page rasters");
            let capacity = super::inference_memory_capacity(pages, &positions, live, (1_275, 1_650), &limits)
                .expect("default limits must support at least one inference page");
            for batch in positions.chunks(capacity) {
                let crops = super::inference_crop_bytes(pages, batch).expect("crop bytes");
                crate::layout::engine::validate_layout_inference_peak(1_275, 1_650, live + crops, batch.len(), &limits)
                    .expect("every batch must fit default limits");
            }
            capacity
        };

        assert_eq!(
            capacity_of(&letter_pages(None)),
            2,
            "uncropped pages keep the engine's capacity"
        );
        assert_eq!(capacity_of(&letter_pages(Some((104, 104, 1_067, 1_333)))), 1);
    }

    #[test]
    fn batch_cap_lowers_memory_capacity_and_never_raises_it() {
        let limits = crate::security::SecurityLimits::default();
        let pages: Vec<RenderedLayoutPage> = (0..8)
            .map(|page_index| RenderedLayoutPage {
                page_height_pts: 792.0,
                page_origin_pts: (0.0, 0.0),
                image: Some(image::RgbImage::new(1_275, 1_650)),
                ..rendered_page(page_index, 1, 612.0)
            })
            .collect();
        let positions: Vec<usize> = (0..8).collect();
        let live =
            crate::layout::engine::live_raster_bytes(pages.iter().filter_map(|page| page.image.as_ref()), 1_275, 1_650)
                .expect("eight page rasters");
        let capacity = |max_batch| {
            super::inference_batch_capacity(&pages, &positions, live, (1_275, 1_650), max_batch, &limits)
                .expect("capacity")
        };

        assert_eq!(capacity(crate::layout::engine::LAYOUT_INFERENCE_MAX_BATCH), 1);
        assert_eq!(capacity(usize::MAX), 2, "an uncapped model keeps the memory capacity");

        let huge = crate::security::SecurityLimits {
            max_content_size: usize::MAX,
            ..Default::default()
        };
        let huge_capacity = super::inference_batch_capacity(
            &pages,
            &positions,
            live,
            (1_275, 1_650),
            crate::layout::engine::LAYOUT_INFERENCE_MAX_BATCH,
            &huge,
        )
        .expect("capacity");
        assert_eq!(huge_capacity, crate::layout::engine::LAYOUT_INFERENCE_MAX_BATCH);
    }

    /// The 300 dpi scans that lost layout render at 2586x3346 (25,958,268 B). Three of them and a
    /// model workspace fit the default budget; a fourth is what tipped every such chunk over.
    #[test]
    fn chunk_footprint_admits_three_scan_rasters_but_not_four() {
        let limits = crate::security::SecurityLimits::default();
        let scan = super::ChunkFootprint::of_page(&RenderedLayoutPage {
            image: Some(image::RgbImage::new(2_586, 3_346)),
            ..rendered_page(0, 1, 612.0)
        })
        .expect("scan footprint");
        assert_eq!(scan.raster_bytes, 25_958_268);
        let chunk_of = |pages: usize| (1..pages).fold(scan, |chunk, _| chunk.with(scan).expect("no overflow"));

        assert!(chunk_of(3).fits(&limits));
        assert!(!chunk_of(4).fits(&limits));

        let gated = super::ChunkFootprint::of_page(&RenderedLayoutPage {
            run_inference: false,
            image: Some(image::RgbImage::new(2_586, 3_346)),
            ..rendered_page(0, 1, 612.0)
        })
        .expect("gated footprint");
        assert!(
            (1..8)
                .fold(gated, |chunk, _| chunk.with(gated).expect("no overflow"))
                .fits(&limits),
            "a chunk with no inference page charges nothing, as detect_layout_chunk does not"
        );
    }

    /// A PDF with one page per entry of `sizes`, each labelled with its page number in Helvetica so
    /// every raster differs from its neighbours.
    pub(super) fn labelled_pages_pdf(sizes: &[(i64, i64)]) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let mut kids = Vec::with_capacity(sizes.len());
        for (page_number, &(width_pts, height_pts)) in (1..).zip(sizes) {
            let text = format!("BT /F1 24 Tf 20 40 Td (Page {page_number}) Tj ET");
            let content_id = document.add_object(Stream::new(dictionary! {}, text.into_bytes()));
            let page_id = document.new_object_id();
            document.objects.insert(
                page_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![0.into(), 0.into(), width_pts.into(), height_pts.into()],
                    "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
                    "Contents" => content_id,
                }),
            );
            kids.push(Object::Reference(page_id));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => sizes.len() as i64,
            }),
        );
        let catalog_id = document.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        document.trailer.set("Root", catalog_id);

        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("fixture PDF must serialize");
        bytes
    }

    /// Letter pages, a landscape page larger than the Letter pages before it, more Letter pages and
    /// small pages. Under [`chunking_limits`] the chunks close for all three reasons: a page
    /// predicted not to fit, a page that rendered larger than predicted, and the eight-page cap.
    fn mixed_size_pages() -> Vec<(i64, i64)> {
        const LETTER: (i64, i64) = (612, 792);
        const LANDSCAPE: (i64, i64) = (1_920, 1_080);
        const SMALL: (i64, i64) = (200, 200);
        let mut sizes = vec![LETTER; 3];
        sizes.push(LANDSCAPE);
        sizes.extend([LETTER; 7]);
        sizes.extend([SMALL; 10]);
        sizes
    }

    fn chunking_limits() -> crate::security::SecurityLimits {
        crate::security::SecurityLimits {
            max_content_size: 44_000_000,
            ..Default::default()
        }
    }

    /// Each chunk as `(page_index, run_inference, raster dimensions and content hash, failure)`.
    type ChunkSummary = Vec<Vec<(usize, bool, Option<((u32, u32), u64)>, Option<String>)>>;

    fn summarize_chunks(
        bytes: &[u8],
        gate_decisions: Option<&[PageGateDecision]>,
        gated_handling: GatedPageHandling,
        render_ahead: usize,
    ) -> ChunkSummary {
        use std::hash::{Hash as _, Hasher as _};

        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes.to_vec()).expect("fixture PDF must open");
        let page_count = doc.page_count().expect("page count");
        let page_rotations = crate::pdf::render::get_page_rotations(&doc, page_count);
        let limits = chunking_limits();
        let mut chunks = Vec::new();
        super::for_each_layout_chunk(
            super::LayoutPages {
                doc: &doc,
                page_count,
                page_rotations: &page_rotations,
                gate_decisions,
                gated_handling,
                #[cfg(async_native)]
                window_admission: None,
                budget: RenderBudget {
                    security_limits: &limits,
                    images_config: None,
                    render_warnings: None,
                },
            },
            render_ahead,
            None,
            |chunk| {
                chunks.push(
                    chunk
                        .iter()
                        .map(|page| {
                            let raster = page.image.as_ref().map(|image| {
                                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                                image.as_raw().hash(&mut hasher);
                                (image.dimensions(), hasher.finish())
                            });
                            (page.page_index, page.run_inference, raster, page.render_failure.clone())
                        })
                        .collect(),
                );
                Ok(())
            },
        )
        .expect("every chunk of the fixture fits the budget");
        chunks
    }

    fn chunk_lengths(chunks: &ChunkSummary) -> Vec<usize> {
        chunks.iter().map(Vec::len).collect()
    }

    /// GH#3852: rendering pages ahead across the Rayon pool must hand detection the same chunks, of
    /// the same rasters in the same order, as rendering one page at a time, including when a page
    /// renders larger than predicted and must move to the next chunk.
    #[test]
    fn rendering_ahead_forms_the_same_chunks_as_rendering_one_page_at_a_time() {
        let bytes = labelled_pages_pdf(&mixed_size_pages());
        let mut decisions: Vec<PageGateDecision> = (0..mixed_size_pages().len()).map(|_| gate_decision(true)).collect();
        decisions[5] = gate_decision(false);
        decisions[13] = gate_decision(false);

        let ungated = summarize_chunks(&bytes, None, GatedPageHandling::SkipRender, 1);
        assert_eq!(
            chunk_lengths(&ungated),
            [3, 1, 3, 3, 8, 3],
            "the landscape page must move to its own chunk after rendering, close it by prediction, and the small \
             pages must hit the cap"
        );
        assert_eq!(
            summarize_chunks(
                &bytes,
                None,
                GatedPageHandling::SkipRender,
                super::LAYOUT_BATCH_CHUNK_SIZE
            ),
            ungated
        );
        assert_eq!(
            chunk_lengths(&summarize_chunks(
                &bytes,
                Some(&decisions),
                GatedPageHandling::SkipRender,
                1
            )),
            [3, 1, 4, 3, 8, 2],
            "an unrendered gated page charges nothing to its chunk"
        );
        for gated_handling in [GatedPageHandling::SkipRender, GatedPageHandling::RenderWithoutInference] {
            let serial = summarize_chunks(&bytes, Some(&decisions), gated_handling, 1);
            for render_ahead in [2, 4, super::LAYOUT_BATCH_CHUNK_SIZE] {
                assert_eq!(
                    summarize_chunks(&bytes, Some(&decisions), gated_handling, render_ahead),
                    serial,
                    "{gated_handling:?}: rendering {render_ahead} pages ahead changed the chunks"
                );
            }
        }
    }

    /// Once a page has rendered, a window covers every page predicted to fit the open chunk, so the
    /// pass renders more than one page at a time; before any page has rendered it renders one.
    #[test]
    fn render_window_covers_the_pages_predicted_to_fit_the_open_chunk() {
        let bytes = labelled_pages_pdf(&[(612, 792); 10]);
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
        let limits = chunking_limits();
        let pages = super::LayoutPages {
            doc: &doc,
            page_count: 10,
            page_rotations: &[0; 10],
            gate_decisions: None,
            gated_handling: GatedPageHandling::SkipRender,
            #[cfg(async_native)]
            window_admission: None,
            budget: RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        };
        let mut ahead = super::RenderedAhead {
            pages: std::collections::VecDeque::new(),
            max_window: super::LAYOUT_BATCH_CHUNK_SIZE,
            largest_page: None,
        };
        let empty_chunk = (0, super::ChunkFootprint::default());
        assert_eq!(
            ahead.window_len(&pages, 0, empty_chunk),
            1,
            "nothing predicts the first page"
        );

        let first = ahead
            .take(&pages, 0, empty_chunk, None)
            .expect("the first page renders");
        let first_footprint = super::ChunkFootprint::of_page(&first).expect("footprint");
        // Three 6,311,250 B Letter rasters and the model workspace fit 44,000,000 B; four do not.
        assert_eq!(ahead.window_len(&pages, 1, (1, first_footprint)), 2);
        assert_eq!(ahead.window_len(&pages, 1, empty_chunk), 3);

        let serial = super::RenderedAhead { max_window: 1, ..ahead };
        assert_eq!(serial.window_len(&pages, 1, empty_chunk), 1);
    }

    /// Cancelling the pass stops it at the next page: no window renders and no later chunk reaches
    /// detection, whether the token trips before the pass or between chunks.
    #[test]
    fn cancelling_the_layout_pass_stops_rendering_ahead() {
        let bytes = labelled_pages_pdf(&mixed_size_pages());
        let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture PDF must open");
        let page_count = doc.page_count().expect("page count");
        let page_rotations = vec![0; page_count];
        let limits = chunking_limits();
        let pages = super::LayoutPages {
            doc: &doc,
            page_count,
            page_rotations: &page_rotations,
            gate_decisions: None,
            gated_handling: GatedPageHandling::SkipRender,
            #[cfg(async_native)]
            window_admission: None,
            budget: RenderBudget {
                security_limits: &limits,
                images_config: None,
                render_warnings: None,
            },
        };

        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        assert!(matches!(
            pages.render_window(0..super::LAYOUT_BATCH_CHUNK_SIZE, Some(&token)),
            Err(XbergError::Cancelled)
        ));

        let token = crate::cancellation::CancellationToken::new();
        let mut detected = Vec::new();
        let result = super::for_each_layout_chunk(pages, super::LAYOUT_BATCH_CHUNK_SIZE, Some(&token), |chunk| {
            detected.push(chunk.len());
            token.cancel();
            Ok(())
        });
        assert!(matches!(result, Err(XbergError::Cancelled)), "{:?}", result.err());
        assert_eq!(
            detected,
            [3],
            "only the chunk detected before cancellation may reach detection"
        );
    }
}

#[cfg(all(test, feature = "layout-detection"))]
#[path = "layout_pages_inference_tests.rs"]
mod layout_pages_inference_tests;

#[cfg(all(test, async_native))]
#[path = "layout_render_permits_tests.rs"]
mod layout_render_permits_tests;
