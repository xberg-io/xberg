//! Cancellation and deadline handling shared by the local ONNX captioning and classification adapters.

use std::marker::PhantomData;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use web_time::Instant;

use crate::cancellation::CancellationToken;

/// The request options of one local adapter, and the words its error messages use.
pub(crate) trait ControlOptions: Send + Sync + 'static {
    /// The workload in "Local {WORKLOAD} ...".
    const WORKLOAD: &'static str;
    /// The adapter in "Local {ADAPTER} semaphore closed".
    const ADAPTER: &'static str;

    fn cancel_token(&self) -> Option<&CancellationToken>;
    fn deadline_ms(&self) -> Option<u64>;
}

#[cfg(feature = "captioning-onnx")]
impl ControlOptions for crate::captioning::local::LocalCaptioningOptions {
    const WORKLOAD: &'static str = "captioning";
    const ADAPTER: &'static str = "captioner";

    fn cancel_token(&self) -> Option<&CancellationToken> {
        self.cancel_token.as_ref()
    }

    fn deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }
}

#[cfg(feature = "classification-onnx")]
impl ControlOptions for crate::classification::local::LocalClassificationOptions {
    const WORKLOAD: &'static str = "classification";
    const ADAPTER: &'static str = "classifier";

    fn cancel_token(&self) -> Option<&CancellationToken> {
        self.cancel_token.as_ref()
    }

    fn deadline_ms(&self) -> Option<u64> {
        self.deadline_ms
    }
}

pub(crate) fn check_control<O: ControlOptions>(options: &O, started: Instant) -> crate::Result<()> {
    if options.cancel_token().is_some_and(CancellationToken::is_cancelled) {
        return Err(crate::XbergError::Cancelled);
    }
    if let Some(limit_ms) = options.deadline_ms() {
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if elapsed_ms >= limit_ms {
            return Err(crate::XbergError::Timeout { elapsed_ms, limit_ms });
        }
    }
    Ok(())
}

pub(crate) struct RequestState<O> {
    cancelled: AtomicBool,
    active_run: Mutex<Option<Arc<ort::session::RunOptions>>>,
    workload: PhantomData<fn() -> O>,
}

impl<O> Default for RequestState<O> {
    fn default() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            active_run: Mutex::new(None),
            workload: PhantomData,
        }
    }
}

impl<O: ControlOptions> RequestState<O> {
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn register_run_options(&self, options: Arc<ort::session::RunOptions>) -> crate::Result<()> {
        let mut active = self
            .active_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_cancelled() {
            options.terminate().map_err(native_control_error::<O>)?;
            return Err(crate::XbergError::Cancelled);
        }
        *active = Some(options);
        Ok(())
    }

    pub(crate) fn cancel(&self) -> crate::Result<()> {
        let active = self
            .active_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.cancelled.store(true, Ordering::Release);
        if let Some(options) = active.as_ref() {
            options.terminate().map_err(native_control_error::<O>)?;
        }
        Ok(())
    }

    pub(crate) fn clear_run_options(&self) {
        self.active_run
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

pub(crate) struct WorkerControl<O> {
    pub(crate) state: Arc<RequestState<O>>,
    pub(crate) options: O,
    pub(crate) started: Instant,
}

impl<O: ControlOptions> WorkerControl<O> {
    pub(crate) fn check(&self) -> crate::Result<()> {
        if self.state.is_cancelled() {
            return Err(crate::XbergError::Cancelled);
        }
        check_control(&self.options, self.started)
    }
}

fn native_control_error<O: ControlOptions>(error: ort::Error) -> crate::XbergError {
    crate::XbergError::Other(format!("Local {} termination failed: {error}", O::WORKLOAD))
}

struct CancelOnDrop<O: ControlOptions>(Arc<RequestState<O>>);

impl<O: ControlOptions> Drop for CancelOnDrop<O> {
    fn drop(&mut self) {
        if let Err(error) = self.0.cancel() {
            tracing::error!(%error, "Failed to terminate dropped local {} request", O::WORKLOAD);
        }
    }
}

async fn wait_for_control<O: ControlOptions>(options: &O, started: Instant) -> crate::XbergError {
    const CONTROL_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
    loop {
        if let Err(error) = check_control(options, started) {
            return error;
        }
        tokio::time::sleep(CONTROL_POLL_INTERVAL).await;
    }
}

pub(crate) async fn run_controlled<O, T, F>(
    semaphore: Arc<tokio::sync::Semaphore>,
    options: O,
    started: Instant,
    task: F,
) -> crate::Result<T>
where
    O: ControlOptions,
    T: Send + 'static,
    F: FnOnce(Arc<RequestState<O>>) -> crate::Result<T> + Send + 'static,
{
    run_controlled_with_factory(semaphore, options, started, || task).await
}

pub(crate) async fn run_controlled_with_factory<O, T, F, W>(
    semaphore: Arc<tokio::sync::Semaphore>,
    options: O,
    started: Instant,
    factory: F,
) -> crate::Result<T>
where
    O: ControlOptions,
    T: Send + 'static,
    F: FnOnce() -> W,
    W: FnOnce(Arc<RequestState<O>>) -> crate::Result<T> + Send + 'static,
{
    check_control(&options, started)?;
    let permit = tokio::select! {
        permit = semaphore.acquire_owned() => permit
            .map_err(|error| crate::XbergError::Validation {
                message: format!("Local {} semaphore closed: {error}", O::ADAPTER),
                source: None,
            })?,
        error = wait_for_control(&options, started) => return Err(error),
        () = tokio::time::sleep(crate::models::cache::MODEL_WAIT_TIMEOUT) => {
            return Err(crate::models::cache::wait_timeout_error(crate::models::cache::MODEL_WAIT_TIMEOUT));
        },
    };
    check_control(&options, started)?;
    let task = factory();
    let state = Arc::new(RequestState::<O>::default());
    let _cancel_on_drop = CancelOnDrop(Arc::clone(&state));
    let worker_state = Arc::clone(&state);
    let mut worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if worker_state.is_cancelled() {
            return Err(crate::XbergError::Cancelled);
        }
        task(worker_state)
    });
    let result = tokio::select! {
        result = &mut worker => result,
        error = wait_for_control(&options, started) => {
            let termination = state.cancel();
            let _worker_result = worker.await.map_err(|error| crate::XbergError::Other(
                format!("Local {} worker failed during cancellation: {error}", O::WORKLOAD)))?;
            termination?;
            return Err(error);
        },
    };
    check_control(&options, started)?;
    result.map_err(|error| crate::XbergError::Other(format!("Local {} worker failed: {error}", O::WORKLOAD)))?
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn closed_semaphore_message<O: ControlOptions + Default>() -> String {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        semaphore.close();
        run_controlled(semaphore, O::default(), Instant::now(), |_| Ok(()))
            .await
            .unwrap_err()
            .to_string()
    }

    async fn panicked_worker_message<O: ControlOptions + Default>() -> String {
        let semaphore = Arc::new(tokio::sync::Semaphore::new(1));
        run_controlled(semaphore, O::default(), Instant::now(), |_| -> crate::Result<()> {
            panic!("worker stops")
        })
        .await
        .unwrap_err()
        .to_string()
    }

    #[cfg(feature = "captioning-onnx")]
    #[tokio::test]
    async fn captioning_errors_name_the_captioner() {
        use crate::captioning::local::LocalCaptioningOptions;

        let closed = closed_semaphore_message::<LocalCaptioningOptions>().await;
        assert_eq!(
            closed,
            "Validation error: Local captioner semaphore closed: semaphore closed"
        );
        let panicked = panicked_worker_message::<LocalCaptioningOptions>().await;
        assert!(panicked.starts_with("Local captioning worker failed: "), "{panicked}");
    }

    #[cfg(feature = "classification-onnx")]
    #[tokio::test]
    async fn classification_errors_name_the_classifier() {
        use crate::classification::local::LocalClassificationOptions;

        let closed = closed_semaphore_message::<LocalClassificationOptions>().await;
        assert_eq!(
            closed,
            "Validation error: Local classifier semaphore closed: semaphore closed"
        );
        let panicked = panicked_worker_message::<LocalClassificationOptions>().await;
        assert!(
            panicked.starts_with("Local classification worker failed: "),
            "{panicked}"
        );
    }
}
