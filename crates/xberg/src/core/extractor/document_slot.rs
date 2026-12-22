//! Process-wide concurrency bound for document extractions.
//!
//! Sync API requests, async jobs, MCP calls and embedded `ExtractionService` calls all reach
//! [`crate::core::extractor`], so this one semaphore caps how many documents extract at once
//! across every entry point at the configured thread budget (`max_threads`, cgroup quota or the
//! automatic default). A nested extraction started by an extractor (an archive member, an
//! email attachment, an embedded document) runs inside the outer document's slot instead of
//! taking another, so a single-permit budget cannot deadlock itself.

use crate::Result;
use crate::core::config::ExtractionConfig;

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod runtime {
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use tokio::sync::{OwnedSemaphorePermit, Semaphore};

    use super::*;
    use crate::cancellation::CancellationToken;
    use crate::core::config::concurrency::active_thread_budget_for;

    tokio::task_local! {
        /// Present for the whole future of a document that already holds a slot.
        static SLOT_HELD: ();
    }

    /// The process-wide document semaphore, sized from the effective thread budget.
    fn process_slots(config: &ExtractionConfig) -> &'static Arc<Semaphore> {
        static SLOTS: OnceLock<Arc<Semaphore>> = OnceLock::new();
        SLOTS.get_or_init(|| {
            let permits = active_thread_budget_for(config.concurrency.as_ref()).max(1);
            tracing::debug!(permits, "process-wide document concurrency limit initialized");
            Arc::new(Semaphore::new(permits))
        })
    }

    pub(crate) async fn scoped<F, T>(config: &ExtractionConfig, work: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        if SLOT_HELD.try_with(|()| ()).is_ok() {
            return work.await;
        }
        let permit = acquire(process_slots(config), config.cancel_token.as_ref()).await?;
        SLOT_HELD
            .scope((), async move {
                let _permit = permit;
                work.await
            })
            .await
    }

    async fn acquire(
        slots: &Arc<Semaphore>,
        token: Option<&CancellationToken>,
    ) -> Result<Option<OwnedSemaphorePermit>> {
        let Some(token) = token else {
            // The router never closes the semaphore; a closed one means no limit applies.
            return Ok(Arc::clone(slots).acquire_owned().await.ok());
        };
        if token.is_cancelled() {
            return Err(crate::XbergError::Cancelled);
        }
        let acquire = Arc::clone(slots).acquire_owned();
        tokio::pin!(acquire);
        loop {
            if token.is_cancelled() {
                return Err(crate::XbergError::Cancelled);
            }
            tokio::select! {
                permit = &mut acquire => {
                    if token.is_cancelled() {
                        return Err(crate::XbergError::Cancelled);
                    }
                    return Ok(permit.ok());
                }
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }

    /// Carry the current task's held-slot state into a future spawned as a new task.
    ///
    /// Engine entry points and batch items spawn onto the shared large-stack runtime. Without
    /// this, a plugin that calls `crate::extract` or `crate::extract_batch` from inside an
    /// extraction would lose `SLOT_HELD` on the spawned task and wait for a second permit on a
    /// one-permit semaphore that its own outer document still holds.
    pub(crate) fn inherit_slot<F: std::future::Future>(future: F) -> impl std::future::Future<Output = F::Output> {
        let held = SLOT_HELD.try_with(|()| ()).is_ok();
        async move {
            if held {
                SLOT_HELD.scope((), future).await
            } else {
                future.await
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn scoped_with<F, T>(slots: Arc<Semaphore>, token: Option<CancellationToken>, work: F) -> Result<T>
    where
        F: std::future::Future<Output = Result<T>>,
    {
        if SLOT_HELD.try_with(|()| ()).is_ok() {
            return work.await;
        }
        let permit = acquire(&slots, token.as_ref()).await?;
        SLOT_HELD
            .scope((), async move {
                let _permit = permit;
                work.await
            })
            .await
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(crate) use runtime::inherit_slot;
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) use runtime::scoped;

#[cfg(not(all(feature = "tokio-runtime", not(target_arch = "wasm32"))))]
pub(super) async fn scoped<F, T>(_config: &ExtractionConfig, work: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    work.await
}

#[cfg(all(not(target_arch = "wasm32"), not(feature = "tokio-runtime"), feature = "redaction"))]
pub(crate) fn inherit_slot<F: std::future::Future>(future: F) -> impl std::future::Future<Output = F::Output> {
    future
}

#[cfg(all(test, feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::runtime::scoped_with;
    use crate::cancellation::CancellationToken;

    #[tokio::test]
    async fn nested_extraction_reuses_the_slot_it_is_inside() {
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            scoped_with(Arc::clone(&slots), None, async {
                scoped_with(Arc::clone(&slots), None, async { Ok::<_, crate::XbergError>(7) }).await
            })
            .await
        })
        .await
        .expect("a nested extraction must not wait on its own slot")
        .unwrap();
        assert_eq!(result, 7);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn waits_for_a_cancelled_caller_do_not_take_a_slot() {
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let held = Arc::clone(&slots).acquire_owned().await.unwrap();
        let token = CancellationToken::new();
        let waiter = {
            let slots = Arc::clone(&slots);
            let token = token.clone();
            tokio::spawn(async move { scoped_with(slots, Some(token), async { Ok::<_, crate::XbergError>(()) }).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        token.cancel();
        let error = waiter.await.unwrap().unwrap_err();
        assert!(matches!(error, crate::XbergError::Cancelled), "{error}");
        drop(held);
        assert_eq!(slots.available_permits(), 1);
    }

    #[tokio::test]
    async fn concurrent_calls_never_exceed_the_slot_count() {
        let slots = Arc::new(tokio::sync::Semaphore::new(2));
        let active = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let slots = Arc::clone(&slots);
            let active = Arc::clone(&active);
            let max = Arc::clone(&max);
            tasks.push(tokio::spawn(async move {
                scoped_with(slots, None, async move {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max.fetch_max(now, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok::<_, crate::XbergError>(())
                })
                .await
            }));
        }
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(max.load(Ordering::SeqCst), 2);
    }
}
