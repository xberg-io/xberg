//! Process-wide limit on native PDF raster work shared by OCR and layout.
//!
//! Each extraction sizes its batch against the host's free memory on its own, so without a shared
//! limit N concurrent extractions hold N batches of rasters. A permit covers one page. Only the call
//! that renders a batch takes permits. OCR holds them until the batch is processed, and layout
//! holds them while its render window runs. A read of caller-rendered pages takes none.
//!
//! A render thread can outlive the caller that stopped waiting for it, so each one holds the permits
//! of its batch too and returns them behind its rasters.
//!
//! The one-permit half-turn and strip semaphores each admit one source allocation beyond these
//! permits. They are taken while page permits are held, and neither holder waits for a page permit.

use std::sync::{Arc, LazyLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::cancellation::CancellationToken;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use crate::core::config::ExtractionConfig;
use crate::extractors::pdf::check_pdf_blocking_stop;
#[cfg(feature = "ocr")]
use crate::ocr::tesseract_backend::TesseractBackend;

/// The permits of one batch's pages, shared by the batch and every thread that renders for it.
pub(in crate::extractors::pdf) type PageHold = Option<Arc<OwnedSemaphorePermit>>;

pub(in crate::extractors::pdf) struct PageRasterPool {
    semaphore: Arc<Semaphore>,
    capacity: usize,
}

impl PageRasterPool {
    fn new(capacity: usize) -> Self {
        let capacity = capacity.clamp(1, Semaphore::MAX_PERMITS);
        Self {
            semaphore: Arc::new(Semaphore::new(capacity)),
            capacity,
        }
    }

    /// The most pages that can hold a permit at once, and so the widest batch that can render.
    pub(in crate::extractors::pdf) fn capacity(&self) -> usize {
        self.capacity
    }

    #[cfg(all(test, any(feature = "ocr", feature = "layout-detection")))]
    pub(in crate::extractors::pdf) fn available(&self) -> usize {
        self.semaphore.available_permits()
    }

    /// Wait for the permits of `pages` pages, at most the capacity of the pool.
    ///
    /// The wait ends with [`crate::XbergError::Cancelled`] or [`crate::XbergError::Timeout`] when
    /// `cancel` is cancelled or its time limit is reached.
    pub(in crate::extractors::pdf) async fn acquire(
        &self,
        pages: usize,
        cancel: Option<&CancellationToken>,
    ) -> crate::Result<PageHold> {
        let wanted = u32::try_from(pages.min(self.capacity)).unwrap_or(u32::MAX);
        if wanted == 0 {
            return Ok(None);
        }
        check_pdf_blocking_stop(cancel)?;
        tokio::select! {
            permit = Arc::clone(&self.semaphore).acquire_many_owned(wanted) => {
                Ok(Some(Arc::new(permit.expect("page raster semaphore never closes"))))
            }
            error = stopped(cancel) => Err(error),
        }
    }
}

/// Wait for the recognition permit that a proof read holds while it runs a processor of its own.
///
/// A free permit is taken even under a passed time limit; only a wait ends with
/// [`crate::XbergError::Cancelled`] or [`crate::XbergError::Timeout`].
#[cfg(feature = "ocr")]
pub(super) async fn admit_proof_read(cancel: Option<&CancellationToken>) -> crate::Result<OwnedSemaphorePermit> {
    let backend = TesseractBackend::new();
    tokio::select! {
        biased;
        permit = backend.admit() => permit,
        error = stopped(cancel) => Err(error),
    }
}

/// Run the ignored test `child` of `module` in its own process: a test that holds every
/// recognition permit would stall the tests beside it.
#[cfg(all(test, feature = "ocr"))]
pub(super) fn run_in_own_process(module: &str, child: &str) {
    let module = module.split_once("::").map_or(module, |(_, path)| path);
    let test = format!("{module}::{child}");
    let output = std::process::Command::new(std::env::current_exe().expect("must find the test binary"))
        .args(["--exact", &test, "--ignored"])
        .output()
        .expect("must launch the isolated test");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && report.contains("1 passed"),
        "isolated test {test} did not pass: {report}"
    );
}

/// Every recognition permit of the process.
#[cfg(all(test, feature = "ocr"))]
pub(super) async fn hold_every_recognition_permit() -> Vec<OwnedSemaphorePermit> {
    let backend = TesseractBackend::new();
    let mut held = Vec::new();
    for _ in 0..crate::ocr::processor::tesseract_api_capacity() {
        held.push(backend.admit().await.expect("the limiter stays open"));
    }
    held
}

/// Assert that `read` does not finish while every recognition permit is held, then finish it.
#[cfg(all(test, feature = "ocr"))]
pub(super) async fn assert_waits_for_a_recognition_permit<F: std::future::Future>(read: F) -> F::Output {
    let held = hold_every_recognition_permit().await;
    let mut read = std::pin::pin!(read);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut read)
            .await
            .is_err(),
        "the read must wait for a recognition permit"
    );
    drop(held);
    read.await
}

async fn stopped(cancel: Option<&CancellationToken>) -> crate::XbergError {
    if cancel.is_none() {
        return std::future::pending().await;
    }
    loop {
        if let Err(error) = check_pdf_blocking_stop(cancel) {
            return error;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Unit tests share one process and some hold their reads open, so only a test that installs its
/// own pool is limited.
fn process_capacity() -> usize {
    if cfg!(test) {
        Semaphore::MAX_PERMITS
    } else {
        budget_capacity()
    }
}

/// The permits of the pool outside unit tests: the process thread budget.
fn budget_capacity() -> usize {
    crate::core::config::concurrency::active_thread_budget_for(None)
}

static PROCESS_POOL: LazyLock<Arc<PageRasterPool>> =
    LazyLock::new(|| Arc::new(PageRasterPool::new(process_capacity())));

pub(in crate::extractors::pdf) fn process_page_raster_pool() -> Arc<PageRasterPool> {
    Arc::clone(&PROCESS_POOL)
}

/// A pool that replaces the process one for extractions of the named OCR backend.
#[cfg(all(test, feature = "ocr"))]
pub(super) static TEST_PAGE_RASTER_POOL: std::sync::Mutex<Option<(&str, Arc<PageRasterPool>)>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(in crate::extractors::pdf) fn test_pool(capacity: usize) -> Arc<PageRasterPool> {
    Arc::new(PageRasterPool::new(capacity))
}

/// The pool that the pages `config` renders for OCR are admitted by.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn page_raster_pool(config: &ExtractionConfig) -> Arc<PageRasterPool> {
    #[cfg(all(test, feature = "ocr"))]
    if let Some((backend, pool)) = TEST_PAGE_RASTER_POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        && config.ocr.as_ref().is_some_and(|ocr| ocr.backend == *backend)
    {
        return Arc::clone(pool);
    }
    #[cfg(not(all(test, feature = "ocr")))]
    let _ = config;
    process_page_raster_pool()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUDGET_CHILD_ROOT: &str = "XBERG_PAGE_PERMIT_BUDGET_CHILD";

    /// The thread budget is process-wide and the first extraction fixes it, so the test that
    /// asserts on it installs its own in a child process. ~keep
    #[test]
    fn the_process_pool_holds_one_permit_per_thread_of_the_budget() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        crate::utils::test_support::run_child_test(
            &format!("{module}::the_process_pool_holds_one_permit_per_thread_of_the_budget_child"),
            BUDGET_CHILD_ROOT,
            "page-permit-budget",
            |_| {},
        );
    }

    #[test]
    #[ignore = "run in an isolated subprocess by the_process_pool_holds_one_permit_per_thread_of_the_budget"]
    fn the_process_pool_holds_one_permit_per_thread_of_the_budget_child() {
        if crate::utils::test_support::child_test_root(BUDGET_CHILD_ROOT).is_none() {
            return;
        }
        let config = crate::core::config::ConcurrencyConfig {
            max_threads: Some(3),
            ..Default::default()
        };
        assert_eq!(crate::core::config::concurrency::init_thread_pools(Some(&config)), 3);

        assert_eq!(budget_capacity(), 3);
        assert_eq!(PageRasterPool::new(budget_capacity()).capacity(), 3);
    }

    #[tokio::test]
    async fn a_batch_wider_than_the_pool_takes_the_whole_pool() {
        let pool = test_pool(2);

        let permits = pool.acquire(8, None).await.unwrap();

        assert_eq!(permits.map(|permits| permits.num_permits()), Some(2));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn a_wait_for_a_recognition_permit_ends_on_cancel() {
        run_in_own_process(module_path!(), "a_wait_for_a_recognition_permit_ends_on_cancel_child");
    }

    #[cfg(feature = "ocr")]
    #[tokio::test]
    #[ignore = "run in an isolated subprocess by a_wait_for_a_recognition_permit_ends_on_cancel"]
    async fn a_wait_for_a_recognition_permit_ends_on_cancel_child() {
        let _held = hold_every_recognition_permit().await;
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            canceller.cancel();
        });

        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), admit_proof_read(Some(&cancel)))
            .await
            .expect("a cancelled wait must end while the permits are held");

        assert!(matches!(outcome, Err(crate::XbergError::Cancelled)), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_wait_for_page_permits_ends_on_cancel() {
        let pool = test_pool(1);
        let _held = pool.acquire(1, None).await.unwrap();
        let cancel = CancellationToken::new();
        let canceller = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            canceller.cancel();
        });

        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), pool.acquire(1, Some(&cancel)))
            .await
            .expect("a cancelled wait must end while the permit is held");

        assert!(matches!(outcome, Err(crate::XbergError::Cancelled)), "{outcome:?}");
    }

    #[tokio::test]
    async fn a_wait_for_page_permits_ends_at_the_time_limit() {
        let pool = test_pool(1);
        let _held = pool.acquire(1, None).await.unwrap();
        let token = CancellationToken::new();
        let stopper = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            stopper.request_stop();
        });

        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), pool.acquire(1, Some(&token)))
            .await
            .expect("a stopped wait must end while the permit is held");

        assert!(matches!(outcome, Err(crate::XbergError::Timeout { .. })), "{outcome:?}");
    }
}
