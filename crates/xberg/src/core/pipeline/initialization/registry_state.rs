//! Per-test, isolated post-processor registry, cache and registration gate: the lifecycle of a
//! [`PluginSet`] of the test's own.

use super::*;

/// #1749: tests that mutate a post-processor registry and assert on the outcome of that
/// exact mutation (e.g. "this `unregister` must fail because a lease is held right now")
/// raced every other, non-`#[serial]` test in the binary that runs a real extraction --
/// `#[serial]` only orders `#[serial]` tests against each other, and does nothing to stop
/// an unrelated extraction from holding a `ProcessorSnapshotLease` at the exact instant one
/// of these tests calls a lifecycle mutation. Retrying the mutation
/// (`retry_while_registry_in_use` in `pipeline::tests`) only narrows that window; a test
/// whose own synchronization depends on a mutation succeeding or failing at one precise
/// moment cannot tolerate any window at all, however small. Giving each such test its own
/// registry, cache and gate removes the shared state the race needs, by construction,
/// instead of narrowing the odds of hitting it. ~keep
pub(crate) struct ProcessorRegistryState {
    set: Arc<PluginSet>,
}

impl ProcessorRegistryState {
    /// Build a fresh, empty registry: an isolated test registers only what it needs and
    /// never sees (or is affected by) the crate's automatic built-in post-processors.
    pub(crate) fn new_isolated() -> Self {
        Self {
            set: PluginSet::isolated(),
        }
    }

    /// Register a post-processor into this isolated registry.
    pub(crate) fn register(&self, processor: Arc<dyn crate::plugins::PostProcessor>) -> Result<()> {
        self.set
            .lifecycle
            .with_registration_update(|| self.set.processors().write().register(processor))
    }

    /// Unregister a post-processor from this isolated registry by name.
    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn unregister(&self, name: &str) -> Result<()> {
        self.set
            .lifecycle
            .with_registration_update(|| self.set.processors().write().remove(name))
    }

    /// Register a validator into this isolated registry.
    pub(crate) fn register_validator(&self, validator: Arc<dyn crate::plugins::Validator>) -> Result<()> {
        self.set.validators().write().register(validator)
    }

    /// The isolated validator registry this state exposes to the pipeline.
    pub(crate) fn validator_registry(
        &self,
    ) -> Arc<parking_lot::RecursiveRwLock<crate::plugins::registry::ValidatorRegistry>> {
        self.set.validators()
    }

    /// Run `update` under this instance's registration gate without touching the registry
    /// itself, for tests that exercise the gate (e.g. rejecting a mutation while a lease is
    /// held) rather than a specific register/unregister call.
    #[cfg(feature = "tokio-runtime")]
    pub(crate) fn with_gate<T>(&self, update: impl FnOnce() -> Result<T>) -> Result<T> {
        self.set.lifecycle.with_registration_update(update)
    }

    pub(crate) fn ensure_cache_current(&self) -> Result<()> {
        self.set.lifecycle.initialize_processor_cache(&self.set)
    }

    pub(crate) fn try_get_snapshot(&self) -> Option<ProcessorSnapshot> {
        self.set.lifecycle.try_get_processor_snapshot(&self.set, false)
    }
}

/// Isolated equivalent of [`initialize_processor_cache_for_async_pipeline`].
pub(crate) async fn processor_snapshot_from_state(state: &Arc<ProcessorRegistryState>) -> Result<ProcessorSnapshot> {
    processor_snapshot(&state.set).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_a_mutation_of_a_leased_registry_as_registry_busy() {
        let state = ProcessorRegistryState::new_isolated();
        let _lease = ProcessorSnapshotLease::acquire(&state.set.lifecycle.active_snapshots);

        let error = state
            .set
            .lifecycle
            .with_registration_update(|| Ok(()))
            .expect_err("a live lease must reject the mutation");

        assert!(
            matches!(
                error,
                crate::XbergError::RegistryBusy {
                    registry: "post-processor"
                }
            ),
            "{error:?}"
        );
        assert_eq!(error.code(), 1018);
        assert!(error.is_retryable());
    }

    #[test]
    fn should_not_register_built_in_processors_into_an_isolated_set() {
        let state = ProcessorRegistryState::new_isolated();

        state.ensure_cache_current().unwrap();
        let snapshot = state.try_get_snapshot().expect("a current cache has a snapshot");

        assert_eq!(state.set.processors().read().list(), Vec::<String>::new());
        assert_eq!(
            (snapshot.early.len(), snapshot.middle.len(), snapshot.late.len()),
            (0, 0, 0)
        );
    }
}
