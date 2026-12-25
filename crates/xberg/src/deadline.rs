//! The time limit of a retrieval call, shared by the dense, sparse, late-interaction and rerank
//! families.
//!
//! The clock starts once the model is loaded, so a first call that downloads a large model is not
//! failed by its own download. The limit covers the wait for an inference permit and the inference.
//! Blocking inference cannot be interrupted: it checks the clock between batches, and an async
//! caller that stops waiting leaves the permit with the work that is still running.

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
use std::sync::Arc;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// A running time limit.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline {
    /// `None` never expires.
    limit: Option<Duration>,
    /// Time charged against the limit before `started`.
    spent: Duration,
    #[cfg(not(target_arch = "wasm32"))]
    started: Instant,
}

impl Deadline {
    /// Starts a limit of `secs` seconds, where `0` never expires. wasm32 has no monotonic clock,
    /// so a limit never expires there.
    pub(crate) fn start(secs: u64) -> Self {
        Self::resume(crate::core::config::timeout::timeout_from_secs(secs), Duration::ZERO)
    }

    fn resume(limit: Option<Duration>, spent: Duration) -> Self {
        Self {
            limit: limit.filter(|_| cfg!(not(target_arch = "wasm32"))),
            spent,
            #[cfg(not(target_arch = "wasm32"))]
            started: Instant::now(),
        }
    }

    /// A one-second limit that has already run out.
    #[cfg(all(test, any(onnx_retrieval, feature = "static-embeddings")))]
    pub(crate) fn expired() -> Self {
        Self::resume(Some(Duration::from_secs(1)), Duration::from_secs(1))
    }

    fn elapsed(&self) -> Duration {
        #[cfg(not(target_arch = "wasm32"))]
        let running = self.started.elapsed();
        #[cfg(target_arch = "wasm32")]
        let running = Duration::ZERO;
        self.spent + running
    }

    fn timeout_error(&self, limit: Duration) -> crate::XbergError {
        let limit_ms = limit.as_millis() as u64;
        tracing::warn!(limit_ms, "retrieval deadline expired");
        crate::XbergError::Timeout {
            elapsed_ms: self.elapsed().as_millis() as u64,
            limit_ms,
        }
    }

    /// [`crate::XbergError::Timeout`] once the limit has run out.
    pub(crate) fn check(&self) -> crate::Result<()> {
        match self.limit {
            Some(limit) if self.elapsed() >= limit => Err(self.timeout_error(limit)),
            _ => Ok(()),
        }
    }
}

/// Awaits `work` for what is left of `deadline`.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) async fn within<T>(deadline: Deadline, work: impl Future<Output = crate::Result<T>>) -> crate::Result<T> {
    let Some(limit) = deadline.limit else {
        return work.await;
    };
    tokio::time::timeout(limit.saturating_sub(deadline.elapsed()), work)
        .await
        .map_err(|_| deadline.timeout_error(limit))?
}

/// Runs `load` and then `infer` on the blocking pool while holding a permit from `semaphore`,
/// under a limit of `limit_secs` seconds that covers the permit wait and `infer` but not `load`.
///
/// The permit is moved *into* the blocking closure rather than held by this future. A
/// `spawn_blocking` task cannot be cancelled -- dropping its `JoinHandle` detaches it and the
/// closure still runs to completion -- so a permit owned by the awaiting future is released the
/// moment a caller times out or drops, while the model load and inference it was bounding
/// continue. Repeated abandoned calls then exceed the configured concurrency and keep several
/// models resident (GH#1641). ~keep
///
/// `name` and `error` label a closed semaphore or a panicked task.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) async fn run_holding_permit<M: 'static, T: Send + 'static>(
    semaphore: Arc<tokio::sync::Semaphore>,
    limit_secs: u64,
    name: &'static str,
    error: fn(String) -> crate::XbergError,
    load: impl FnOnce() -> crate::Result<M> + Send + 'static,
    infer: impl FnOnce(M, Deadline) -> crate::Result<T> + Send + 'static,
) -> crate::Result<T> {
    let waiting = Deadline::start(limit_secs);
    let permit = within(waiting, async {
        semaphore
            .acquire_owned()
            .await
            .map_err(|_| error(format!("{name} semaphore closed")))
    })
    .await?;
    let waited = waiting.elapsed();
    let limit = waiting.limit;

    let (loaded, on_loaded) = tokio::sync::oneshot::channel();
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let model = load()?;
        let deadline = Deadline::resume(limit, waited);
        // The receiver is gone when the caller stopped waiting; the work still finishes. ~keep
        let _ = loaded.send(deadline);
        infer(model, deadline)
    });
    let finished = async {
        task.await
            .map_err(|join| error(format!("{name} task panicked: {join}")))?
    };

    match on_loaded.await {
        Ok(deadline) => within(deadline, finished).await,
        // `load` failed, so the task has its error.
        Err(_) => finished.await,
    }
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn semaphore() -> Arc<tokio::sync::Semaphore> {
        Arc::new(tokio::sync::Semaphore::new(1))
    }

    fn test_error(message: String) -> crate::XbergError {
        crate::XbergError::Other(message)
    }

    #[tokio::test]
    async fn an_inference_past_the_deadline_times_out_and_keeps_its_permit() {
        let semaphore = semaphore();
        let release = Arc::new(Barrier::new(2));

        let result = run_holding_permit(Arc::clone(&semaphore), 1, "Test", test_error, || Ok(()), {
            let release = Arc::clone(&release);
            move |(), _| {
                release.wait();
                Ok(())
            }
        })
        .await;
        // Observe, then release, then assert: a failed assertion must not leave the task parked. ~keep
        let permit_withheld = Arc::clone(&semaphore).try_acquire_owned().is_err();
        release.wait();

        assert!(
            matches!(result, Err(crate::XbergError::Timeout { limit_ms: 1000, .. })),
            "{result:?}"
        );
        assert!(permit_withheld, "the running inference must keep its permit");
        let regained = tokio::time::timeout(Duration::from_secs(5), semaphore.acquire()).await;
        assert!(regained.is_ok(), "the permit must return once the task finishes");
    }

    #[tokio::test]
    async fn loading_the_model_does_not_count_against_the_deadline() {
        let result = run_holding_permit(
            semaphore(),
            1,
            "Test",
            test_error,
            || {
                std::thread::sleep(Duration::from_millis(1500));
                Ok(7)
            },
            |model, deadline| deadline.check().map(|()| model),
        )
        .await;

        assert_eq!(result.expect("a slow load is not a timeout"), 7);
    }

    #[tokio::test]
    async fn waiting_for_a_permit_counts_against_the_deadline() {
        let result = run_holding_permit(
            Arc::new(tokio::sync::Semaphore::new(0)),
            1,
            "Test",
            test_error,
            || Ok(()),
            |(), _| Ok(()),
        )
        .await;

        assert!(
            matches!(result, Err(crate::XbergError::Timeout { limit_ms: 1000, .. })),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn a_zero_limit_waits_for_the_work() {
        let result = within(Deadline::start(0), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(3)
        })
        .await;

        assert_eq!(result.expect("no limit"), 3);
    }

    #[cfg(onnx_retrieval)]
    #[test]
    fn a_batch_past_the_deadline_stops_before_the_next_batch() {
        let deadline = Deadline::start(1);
        let mut batches = 0;

        let result = crate::onnx::run_in_length_order(
            &[1, 2],
            1,
            |batch| Ok(vec![0; batch.len()]),
            |batch| {
                deadline.check()?;
                batches += 1;
                std::thread::sleep(Duration::from_millis(1100));
                Ok::<_, crate::XbergError>(batch.to_vec())
            },
        );

        assert!(
            matches!(result, Err(crate::XbergError::Timeout { limit_ms: 1000, .. })),
            "{result:?}"
        );
        assert_eq!(batches, 1);
    }
}
