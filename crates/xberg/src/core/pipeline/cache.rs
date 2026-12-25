//! Processor caching to reduce lock contention.
//!
//! This module manages the caching of post-processors by processing stage,
//! eliminating repeated registry lock acquisitions.

use crate::Result;
use crate::plugins::registry::PostProcessorRegistry;
use crate::plugins::{PostProcessor, ProcessingStage};
use parking_lot::RecursiveRwLock as RwLock;
use std::sync::Arc;

/// Cached post-processors for each stage to reduce lock contention.
///
/// This cache is populated on first use and rebuilt whenever the registry generation changes,
/// eliminating repeated registry lock acquisitions while preserving plugin lifecycle updates.
pub(super) struct ProcessorCache {
    pub(super) early: Arc<Vec<Arc<dyn PostProcessor>>>,
    pub(super) middle: Arc<Vec<Arc<dyn PostProcessor>>>,
    pub(super) late: Arc<Vec<Arc<dyn PostProcessor>>>,
    /// The `PostProcessorRegistry` generation (see `plugins::registry::PostProcessorRegistry::generation`)
    /// this snapshot was built from. `initialize_processor_cache` (#215) compares
    /// this against the registry's live generation on every pipeline run and
    /// rebuilds the snapshot when they diverge, instead of trusting a cache
    /// populated once on the very first extraction forever.
    pub(super) generation: u64,
    pub(super) registration_epoch: u64,
    #[cfg(feature = "redaction")]
    pub(super) builtin_redaction: Option<Arc<dyn PostProcessor>>,
}

impl ProcessorCache {
    /// Snapshot the post-processors of `processor_registry` by stage.
    pub(super) fn from_registry(
        processor_registry: &Arc<RwLock<PostProcessorRegistry>>,
        registration_epoch: u64,
    ) -> Result<Self> {
        let registry = processor_registry.read();

        Ok(Self {
            early: Arc::new(registry.get_for_stage(ProcessingStage::Early)),
            middle: Arc::new(registry.get_for_stage(ProcessingStage::Middle)),
            late: Arc::new(registry.get_for_stage(ProcessingStage::Late)),
            generation: registry.generation(),
            registration_epoch,
            #[cfg(feature = "redaction")]
            builtin_redaction: registry.builtin_redaction(),
        })
    }
}

/// Clear the processor cache (primarily for testing when registry changes).
#[cfg_attr(alef, alef(skip))]
pub fn clear_processor_cache() -> Result<()> {
    *crate::plugins::set::default_plugin_set().lifecycle.cache.write() = None;
    Ok(())
}
