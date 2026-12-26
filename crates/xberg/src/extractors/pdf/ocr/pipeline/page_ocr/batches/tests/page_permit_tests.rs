//! The process-wide page raster limit, on the whole-document route and the page-selection route.

use super::{PinnedMemory, Registration, SlowRender, blank_pdf, force_ocr_config, unread_pages};
use crate::cancellation::CancellationToken;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::pdf::ocr::page_permits::{PageRasterPool, TEST_PAGE_RASTER_POOL, test_pool};
use crate::extractors::pdf::ocr::pipeline::TEST_AVAILABLE_MEMORY;
use serial_test::serial;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const PERMIT_BACKEND: &str = "page-permit-test";

/// Records how many of its reads are in flight at once.
#[derive(Default)]
struct HighWaterBackend {
    calls: AtomicUsize,
    in_flight: AtomicUsize,
    high_water: AtomicUsize,
}

impl crate::plugins::Plugin for HighWaterBackend {
    fn name(&self) -> &str {
        PERMIT_BACKEND
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::plugins::OcrBackend for HighWaterBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    async fn process_image(
        &self,
        _image_bytes: &[u8],
        _config: &OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let in_flight = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.high_water.fetch_max(in_flight, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(crate::types::ExtractedDocument {
            content: "The page was read.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

struct PoolOverride;

impl Drop for PoolOverride {
    fn drop(&mut self) {
        *TEST_PAGE_RASTER_POOL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

fn register_high_water() -> (Arc<HighWaterBackend>, Registration) {
    let registration = Registration(PERMIT_BACKEND);
    let backend = Arc::new(HighWaterBackend::default());
    crate::plugins::register_ocr_backend(backend.clone()).expect("register the test backend");
    (backend, registration)
}

fn install_two_page_pool() -> (Arc<PageRasterPool>, PoolOverride) {
    let pool = test_pool(2);
    *TEST_PAGE_RASTER_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((PERMIT_BACKEND, Arc::clone(&pool)));
    (pool, PoolOverride)
}

fn permit_config() -> ExtractionConfig {
    let mut config = force_ocr_config(CancellationToken::new());
    config.runtime.cancel_token = None;
    config.runtime.max_threads = Some(4);
    if let Some(ocr) = config.ocr.as_mut() {
        ocr.backend = PERMIT_BACKEND.to_string();
    }
    config
}

/// A read of the listed pages, which takes the per-page route even when it lists every page.
fn permit_config_for_pages(pages: Vec<u32>) -> ExtractionConfig {
    ExtractionConfig {
        ocr_mode: crate::OcrMode::ForcePages { pages },
        pages: Some(crate::core::config::PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..permit_config()
    }
}

#[tokio::test]
#[serial]
async fn concurrent_extractions_keep_their_combined_batch_size_within_the_page_permits() {
    let (backend, _registration) = register_high_water();
    let (_, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let config = permit_config();
    let (four_pages, five_pages) = (blank_pdf(4), blank_pdf(5));

    let (first, second) = tokio::join!(
        Box::pin(crate::core::extractor::extract_bytes(
            &four_pages,
            "application/pdf",
            &config
        )),
        Box::pin(crate::core::extractor::extract_bytes(
            &five_pages,
            "application/pdf",
            &config
        )),
    );

    for document in [first, second] {
        let document = document.expect("both extractions finish");
        assert!(document.ocr_page_failures.iter().flatten().next().is_none());
    }
    assert_eq!(backend.calls.load(Ordering::SeqCst), 9, "one read per page");
    assert_eq!(backend.high_water.load(Ordering::SeqCst), 2);
}

#[tokio::test]
#[serial]
async fn concurrent_page_selections_keep_their_combined_batch_size_within_the_page_permits() {
    let (backend, _registration) = register_high_water();
    let (_, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let four = permit_config_for_pages(vec![1, 2, 3, 4]);
    let five = permit_config_for_pages(vec![1, 2, 3, 4, 5]);
    let (four_pages, five_pages) = (blank_pdf(4), blank_pdf(5));

    let (first, second) = tokio::join!(
        Box::pin(crate::core::extractor::extract_bytes(
            &four_pages,
            "application/pdf",
            &four
        )),
        Box::pin(crate::core::extractor::extract_bytes(
            &five_pages,
            "application/pdf",
            &five
        )),
    );

    for document in [first, second] {
        let document = document.expect("both extractions finish");
        assert!(document.ocr_page_failures.iter().flatten().next().is_none());
    }
    assert_eq!(backend.calls.load(Ordering::SeqCst), 9, "one read per page");
    assert_eq!(backend.high_water.load(Ordering::SeqCst), 2);
}

#[tokio::test]
#[serial]
async fn a_page_selection_that_waits_for_permits_past_the_time_limit_records_the_pages_as_unread() {
    let (backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let mut config = permit_config_for_pages(vec![1, 2, 3, 4]);
    config.extraction_timeout_secs = 5;
    let content = blank_pdf(4);
    // Queued during the first batch's reads, so these permits are granted before the second
    // batch asks for its own.
    let holder = async {
        while backend.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        pool.acquire(2, None)
            .await
            .expect("the first batch releases its permits")
    };

    let (document, _held) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(
            Box::pin(crate::core::extractor::extract_bytes(
                &content,
                "application/pdf",
                &config
            )),
            holder,
        )
    })
    .await
    .expect("the wait for page permits must end at the time limit");

    let document = document.expect("the pages of the first batch are a result");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
    assert_eq!(unread_pages(&document), [3, 4]);
}

#[tokio::test]
#[serial]
async fn a_page_selection_that_never_gets_permits_fails_with_the_time_limit() {
    let (backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    let _held = pool.acquire(2, None).await.expect("the new pool is free");
    let mut config = permit_config_for_pages(vec![1, 2]);
    config.extraction_timeout_secs = 1;

    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        crate::core::extractor::extract_bytes(&blank_pdf(2), "application/pdf", &config),
    )
    .await
    .expect("the wait for page permits must end at the time limit");

    assert!(
        matches!(outcome, Err(crate::XbergError::Timeout { limit_ms: 1000, .. })),
        "{outcome:?}"
    );
    assert_eq!(backend.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
#[serial]
async fn a_whole_document_run_that_waits_for_permits_past_the_time_limit_records_the_pages_as_unread() {
    let (backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let mut config = permit_config();
    config.extraction_timeout_secs = 5;
    let content = blank_pdf(4);
    // Queued during the first batch's reads, so these permits are granted before the second
    // batch asks for its own.
    let holder = async {
        while backend.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        pool.acquire(2, None)
            .await
            .expect("the first batch releases its permits")
    };

    let (document, _held) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(
            Box::pin(crate::core::extractor::extract_bytes(
                &content,
                "application/pdf",
                &config
            )),
            holder,
        )
    })
    .await
    .expect("the wait for page permits must end at the time limit");

    let document = document.expect("the pages of the first batch are a result");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
    assert_eq!(unread_pages(&document), [3, 4]);
}

/// Cancels the extraction of `config` while its two-page render is still running, and asserts that
/// the render thread keeps both permits until it ends.
async fn assert_an_abandoned_render_keeps_its_permits(pool: &PageRasterPool, mut config: ExtractionConfig) {
    let cancel = CancellationToken::new();
    config.runtime.cancel_token = Some(cancel.clone());
    config.extraction_timeout_secs = 0;
    let content = blank_pdf(2);
    let canceller = async {
        while pool.available() != 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        // The render thread has to be past its own cancel check.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        cancel.cancel();
    };

    let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::join!(
            Box::pin(crate::core::extractor::extract_bytes(
                &content,
                "application/pdf",
                &config
            )),
            canceller,
        )
    })
    .await
    .expect("a cancelled extraction must not wait for the render");

    assert!(matches!(outcome, Err(crate::XbergError::Cancelled)), "{outcome:?}");
    assert_eq!(pool.available(), 0, "the render thread is still running");
    tokio::time::timeout(std::time::Duration::from_secs(60), pool.acquire(2, None))
        .await
        .expect("the ended render releases its permits")
        .expect("an uncancelled wait succeeds");
}

#[tokio::test]
#[serial]
async fn a_whole_document_render_abandoned_on_cancel_keeps_its_page_permits() {
    let (_backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    *super::super::super::raster::TEST_SLOW_RENDER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some((PERMIT_BACKEND, 0, std::time::Duration::from_secs(3)));
    let _slow = SlowRender;

    assert_an_abandoned_render_keeps_its_permits(&pool, permit_config()).await;
}

#[tokio::test]
#[serial]
async fn a_page_selection_render_abandoned_on_cancel_keeps_its_page_permits() {
    let (_backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let mut config = permit_config_for_pages(vec![1, 2]);
    config.runtime.render_admission_hook = Some(crate::core::config::RenderAdmissionHook::new(|request| {
        if request.page_index == 0 {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        crate::core::config::RenderAdmissionDecision::Admit
    }));

    assert_an_abandoned_render_keeps_its_permits(&pool, config).await;
}

/// A four-page selection whose page reads are paced to end within `limit` of now, keeping the
/// time `before_reads` for the work that follows them.
async fn paced_four_page_config(limit: std::time::Duration, before_reads: std::time::Duration) -> ExtractionConfig {
    let token = CancellationToken::new();
    token.set_deadline(web_time::Instant::now() + limit);
    tokio::time::sleep(before_reads).await;
    token.pace_page_reads();
    let mut config = permit_config_for_pages(vec![1, 2, 3, 4]);
    config.extraction_timeout_secs = 0;
    config.runtime.cancel_token = Some(token);
    config
}

#[tokio::test]
#[serial]
async fn the_wait_for_page_permits_is_not_counted_as_the_time_a_batch_takes() {
    let (backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let held = pool.acquire(2, None).await.expect("the new pool is free");
    let config = paced_four_page_config(std::time::Duration::from_secs(6), std::time::Duration::ZERO).await;
    let content = blank_pdf(4);
    // The first batch waits for most of the limit; the second fits in what is left.
    let release = async {
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        drop(held);
    };

    let (document, ()) = tokio::join!(
        Box::pin(crate::core::extractor::extract_bytes(
            &content,
            "application/pdf",
            &config
        )),
        release,
    );

    let document = document.expect("the extraction finishes");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 4);
    assert!(unread_pages(&document).is_empty());
}

#[tokio::test]
#[serial]
async fn a_paced_batch_that_waited_for_permits_past_its_time_is_not_started() {
    let (backend, _registration) = register_high_water();
    let (pool, _pool) = install_two_page_pool();
    TEST_AVAILABLE_MEMORY.store(1 << 40, Ordering::SeqCst);
    let _memory = PinnedMemory;
    let config = paced_four_page_config(std::time::Duration::from_secs(10), std::time::Duration::from_secs(3)).await;
    let content = blank_pdf(4);
    // Holds the permits between the batches until less than the 3 s kept for later work is left.
    let holder = async {
        while backend.calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let held = pool
            .acquire(2, None)
            .await
            .expect("the first batch releases its permits");
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        drop(held);
    };

    let (document, ()) = tokio::join!(
        Box::pin(crate::core::extractor::extract_bytes(
            &content,
            "application/pdf",
            &config
        )),
        holder,
    );

    let document = document.expect("the pages of the first batch are a result");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
    assert_eq!(unread_pages(&document), [3, 4]);
}
