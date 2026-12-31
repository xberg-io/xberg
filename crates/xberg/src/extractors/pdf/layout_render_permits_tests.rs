use super::tests::{labelled_pages_pdf, pdf_with_a_missing_second_kid};
use super::*;
use crate::cancellation::CancellationToken;
use crate::extractors::pdf::ocr::page_permits::test_pool;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use xberg_native_pdf::{PdfDocument, ResourceLimits, limits::RenderWork};

struct NativeRenderGate {
    entered: AtomicU8,
    started: mpsc::UnboundedSender<usize>,
    released: Mutex<bool>,
    wake: Condvar,
}

impl RenderWork for NativeRenderGate {
    fn left(&self, page: usize) -> Option<u64> {
        if self.entered.fetch_or(1 << page, Ordering::SeqCst) & (1 << page) == 0 {
            let _ = self.started.send(page);
            let released = self.released.lock().unwrap();
            drop(self.wake.wait_while(released, |released| !*released).unwrap());
        }
        None
    }

    fn spend(&self, _page: usize, _units: u64) {}
}

struct ReleaseRender(Arc<NativeRenderGate>);

impl Drop for ReleaseRender {
    fn drop(&mut self) {
        *self.0.released.lock().unwrap() = true;
        self.0.wake.notify_all();
    }
}

fn render_gate() -> (Arc<NativeRenderGate>, mpsc::UnboundedReceiver<usize>) {
    let (started, events) = mpsc::unbounded_channel();
    let gate = Arc::new(NativeRenderGate {
        entered: AtomicU8::new(0),
        started,
        released: Mutex::new(false),
        wake: Condvar::new(),
    });
    (gate, events)
}

fn gated_document() -> (PdfDocument, ReleaseRender, mpsc::UnboundedReceiver<usize>) {
    let (gate, events) = render_gate();
    let doc = PdfDocument::from_bytes_with_limits(
        labelled_pages_pdf(&[(612, 792); 2]),
        ResourceLimits::default().with_render_work(gate.clone()),
    )
    .unwrap();
    (doc, ReleaseRender(gate), events)
}

pub(super) struct PublicLayoutRender {
    pub(super) pool: Arc<PageRasterPool>,
    pub(super) requests: mpsc::UnboundedSender<(usize, bool)>,
    gate: Arc<NativeRenderGate>,
}

impl PublicLayoutRender {
    pub(super) fn reopen(&self, mut reopen: crate::pdf::native::PdfReopen) -> crate::pdf::native::PdfReopen {
        reopen.limits = reopen.limits.with_render_work(self.gate.clone());
        reopen.shared = None;
        reopen
    }
}

fn registrations() -> &'static Mutex<HashMap<bytes::Bytes, Arc<PublicLayoutRender>>> {
    static REGISTRATIONS: OnceLock<Mutex<HashMap<bytes::Bytes, Arc<PublicLayoutRender>>>> = OnceLock::new();
    REGISTRATIONS.get_or_init(Mutex::default)
}

pub(super) fn for_source(source: &[u8]) -> Option<Arc<PublicLayoutRender>> {
    registrations().lock().unwrap().get(source).cloned()
}

struct PublicLayoutScope(bytes::Bytes);

impl Drop for PublicLayoutScope {
    fn drop(&mut self) {
        registrations().lock().unwrap().remove(&self.0);
    }
}

fn observe_public_layout(
    source: bytes::Bytes,
    pool: Arc<PageRasterPool>,
) -> (
    PublicLayoutScope,
    ReleaseRender,
    mpsc::UnboundedReceiver<(usize, bool)>,
    mpsc::UnboundedReceiver<usize>,
) {
    let (gate, started) = render_gate();
    let (requests, requested) = mpsc::unbounded_channel();
    let mut registrations = registrations().lock().unwrap();
    assert!(!registrations.contains_key(&source));
    registrations.insert(
        source.clone(),
        Arc::new(PublicLayoutRender {
            pool,
            requests,
            gate: gate.clone(),
        }),
    );
    (PublicLayoutScope(source), ReleaseRender(gate), requested, started)
}

async fn extract_public_layout(source: bytes::Bytes) -> crate::ExtractedDocument {
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ocr_mode: crate::OcrMode::Disabled,
        use_layout_for_markdown: true,
        layout: Some(LayoutDetectionConfig {
            table_model: crate::core::config::TableModel::Disabled,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let input = crate::ExtractInput::from_bytes(source, "application/pdf", None);
    let mut result = crate::extract_with_layout_pages(input, &config, vec![1]).await.unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    result.results.remove(0)
}

#[tokio::test]
async fn concurrent_public_pdf_layout_extractions_share_the_render_ceiling() {
    let pool = test_pool(1);
    let source_a = bytes::Bytes::from(labelled_pages_pdf(&[(617, 803)]));
    let source_b = bytes::Bytes::from(labelled_pages_pdf(&[(619, 807)]));
    let (_scope_a, release_a, mut requests_a, mut started_a) = observe_public_layout(source_a.clone(), pool.clone());
    let (_scope_b, release_b, mut requests_b, mut started_b) = observe_public_layout(source_b.clone(), pool.clone());

    let first = tokio::spawn(extract_public_layout(source_a));
    assert_eq!(bounded(requests_a.recv()).await, Some((1, false)));
    assert_eq!(bounded(started_a.recv()).await, Some(0));
    assert_eq!(pool.available(), 0);

    let second = tokio::spawn(extract_public_layout(source_b));
    assert_eq!(bounded(requests_b.recv()).await, Some((1, true)));
    assert!(matches!(started_b.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
    assert!(!first.is_finished());
    assert!(!second.is_finished());

    drop(release_a);
    assert_eq!(bounded(started_b.recv()).await, Some(0));
    assert_eq!(pool.available(), 0);
    drop(release_b);

    for document in [bounded(first).await.unwrap(), bounded(second).await.unwrap()] {
        assert_eq!(document.counts.pages, 1);
        assert!(!document.content.trim().is_empty());
        assert!(
            document
                .processing_warnings
                .iter()
                .all(|warning| warning.source != "layout")
        );
        let Some(crate::types::FormatMetadata::Pdf(metadata)) = document.metadata.format else {
            panic!("the extraction must report PDF metadata");
        };
        assert_eq!(metadata.layout_gated_pages, Some(vec![]));
        assert_eq!(metadata.layout_gate_reasons, Some(vec!["explicit_selection".into()]));
    }
    assert!(requests_a.try_recv().is_err());
    assert!(requests_b.try_recv().is_err());
    assert_eq!(pool.available(), 1);
}

fn render_window(
    doc: &PdfDocument,
    admission: &LayoutRenderAdmission,
    cancel: Option<&CancellationToken>,
    decisions: Option<&[PageGateDecision]>,
) -> crate::Result<Vec<RenderedLayoutPage>> {
    let limits = crate::security::SecurityLimits::default();
    LayoutPages {
        doc,
        page_count: 2,
        page_rotations: &[0; 2],
        gate_decisions: decisions,
        gated_handling: GatedPageHandling::SkipRender,
        budget: RenderBudget {
            security_limits: &limits,
            images_config: None,
            render_warnings: None,
        },
        window_admission: Some(admission),
    }
    .render_window(0..2, cancel)
}

async fn bounded<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .expect("layout render test did not make progress")
}

#[test]
fn layout_windows_share_render_permits_without_blocking_ocr_completion() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let pool = test_pool(2);
        let other_render = pool.acquire(1, None).await.unwrap();
        let (doc, release, mut started) = gated_document();
        let token = CancellationToken::new();
        let (requests, mut requested) = mpsc::unbounded_channel();
        let first = tokio::spawn({
            let pool = pool.clone();
            let cancel = token.clone();
            async move {
                let render_cancel = cancel.clone();
                run_with_layout_render_admission(pool, Some(&cancel), Some(&requests), move |admission| {
                    rayon::ThreadPoolBuilder::new()
                        .num_threads(2)
                        .build()
                        .unwrap()
                        .install(|| render_window(&doc, admission, Some(&render_cancel), None))
                })
                .await
            }
        });

        assert_eq!(bounded(requested.recv()).await, Some((2, true)));
        assert_eq!(
            bounded(tokio::task::spawn_blocking(|| "OCR can finish")).await.unwrap(),
            "OCR can finish"
        );
        assert!(matches!(started.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        drop(other_render);
        let mut pages_started = [
            bounded(started.recv()).await.unwrap(),
            bounded(started.recv()).await.unwrap(),
        ];
        pages_started.sort_unstable();
        assert_eq!(pages_started, [0, 1]);
        assert_eq!(pool.available(), 0);

        let (requests, mut requested) = mpsc::unbounded_channel();
        let second = tokio::spawn({
            let pool = pool.clone();
            async move {
                run_with_layout_render_admission(pool, None, Some(&requests), |admission| {
                    let doc = PdfDocument::from_bytes(labelled_pages_pdf(&[(612, 792); 2])).unwrap();
                    render_window(&doc, admission, None, None)
                })
                .await
            }
        });
        assert_eq!(bounded(requested.recv()).await, Some((2, true)));
        token.cancel();
        assert!(matches!(
            bounded(first).await.unwrap(),
            Err(crate::XbergError::Cancelled)
        ));
        assert_eq!(pool.available(), 0, "the abandoned render still owns both slots");
        assert!(!second.is_finished(), "the second window is still waiting");

        drop(release);
        let rendered = bounded(second).await.unwrap().unwrap();
        assert_eq!(rendered.iter().map(|page| page.page_index).collect::<Vec<_>>(), [0, 1]);
        assert!(rendered.iter().all(|page| page.image.is_some()));
        assert_eq!(pool.available(), 2);
    });
}

#[tokio::test]
async fn cancelling_or_dropping_a_queued_layout_window_does_not_render() {
    for cancel_explicitly in [true, false] {
        let pool = test_pool(2);
        let held = pool.acquire(2, None).await.unwrap();
        let (doc, _release, mut started) = gated_document();
        let (requests, mut requested) = mpsc::unbounded_channel();
        let (send_exit, receive_exit) = oneshot::channel();
        let token = CancellationToken::new();
        let task = tokio::spawn({
            let pool = pool.clone();
            let token = token.clone();
            async move {
                let render_cancel = token.clone();
                run_with_layout_render_admission(pool, Some(&token), Some(&requests), move |admission| {
                    let result = render_window(&doc, admission, Some(&render_cancel), None);
                    let _ = send_exit.send(());
                    result
                })
                .await
            }
        });
        assert_eq!(bounded(requested.recv()).await, Some((2, true)));
        if cancel_explicitly {
            token.cancel();
            assert!(matches!(
                bounded(task).await.unwrap(),
                Err(crate::XbergError::Cancelled)
            ));
        } else {
            task.abort();
            assert!(matches!(bounded(task).await, Err(error) if error.is_cancelled()));
        }
        bounded(receive_exit).await.expect("the waiting worker woke and left");
        assert!(matches!(started.try_recv(), Err(mpsc::error::TryRecvError::Empty)));
        assert_eq!(pool.available(), 0);
        drop(held);
        assert_eq!(pool.available(), 2);
    }
}

#[tokio::test]
async fn a_failed_layout_render_returns_its_slots_and_skipped_pages_take_none() {
    let pool = test_pool(2);
    let (requests, mut requested) = mpsc::unbounded_channel();
    let rendered = bounded(run_with_layout_render_admission(
        pool.clone(),
        None,
        Some(&requests),
        |admission| {
            let doc = PdfDocument::from_bytes(pdf_with_a_missing_second_kid()).unwrap();
            render_window(&doc, admission, None, None)
        },
    ))
    .await
    .unwrap();
    assert_eq!(requested.try_recv().unwrap(), (2, false));
    assert!(rendered[0].image.is_some());
    assert!(rendered[1].image.is_none());
    assert!(rendered[1].render_failure.is_some());
    assert_eq!(pool.available(), 2);

    let hold = pool.acquire(1, None).await.unwrap();
    let rendered = bounded(run_with_layout_render_admission(
        pool.clone(),
        None,
        Some(&requests),
        |admission| {
            let doc = PdfDocument::from_bytes(labelled_pages_pdf(&[(612, 792); 2])).unwrap();
            let decisions = explicit_page_decisions(&crate::core::layout_pages::LayoutPageSelection::new(vec![1]), 2);
            render_window(&doc, admission, None, Some(&decisions))
        },
    ))
    .await
    .unwrap();
    assert_eq!(requested.try_recv().unwrap(), (1, false));
    assert!(rendered[0].image.is_some());
    assert!(rendered[1].image.is_none());
    drop(hold);

    let _hold = pool.acquire(2, None).await.unwrap();
    let rendered = bounded(run_with_layout_render_admission(
        pool.clone(),
        None,
        Some(&requests),
        |admission| {
            let doc = PdfDocument::from_bytes(labelled_pages_pdf(&[(612, 792); 2])).unwrap();
            let decisions = explicit_page_decisions(&crate::core::layout_pages::LayoutPageSelection::new(vec![3]), 2);
            render_window(&doc, admission, None, Some(&decisions))
        },
    ))
    .await
    .unwrap();
    assert!(rendered.iter().all(|page| page.image.is_none() && !page.run_inference));
    assert!(requested.try_recv().is_err(), "placeholders do not request permits");
}
