//! Post-processor registry implementation.

use super::named::{self, NamedRegistry};
use crate::Result;
use crate::plugins::{PostProcessor, ProcessingStage};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Registry for post-processor plugins.
///
/// Manages post-processors organized by processing stage.
#[cfg_attr(alef, alef(skip))]
pub struct PostProcessorRegistry {
    processors: HashMap<ProcessingStage, BTreeMap<i32, Vec<Arc<dyn PostProcessor>>>>,
    name_index: HashMap<String, (ProcessingStage, i32)>,
    /// Bumped on every structural change (register/remove). Consumers that cache
    /// a snapshot of this registry (see `core::pipeline::cache::ProcessorCache`,
    /// #215) record the generation their snapshot was built from and compare it
    /// against this value to detect a stale cache instead of trusting it forever.
    generation: u64,
    /// Names registered by the crate's own built-in registration paths (`register_if_absent`,
    /// the redaction processor), as opposed to the public `register` API. A public `register`
    /// of the same name replaces the built-in and clears its mark. Always a subset of
    /// `name_index`.
    builtin_names: HashSet<String>,
    #[cfg(feature = "redaction")]
    builtin_redaction: Option<Arc<dyn PostProcessor>>,
}

impl PostProcessorRegistry {
    /// Create a new empty post-processor registry.
    pub fn new() -> Self {
        Self {
            processors: HashMap::new(),
            name_index: HashMap::new(),
            generation: 0,
            builtin_names: HashSet::new(),
            #[cfg(feature = "redaction")]
            builtin_redaction: None,
        }
    }

    /// Current registration generation.
    ///
    /// Increments once per successful `register` and once per successful
    /// `remove` (including the removals `shutdown_all` performs). A cached
    /// snapshot is stale whenever this value has moved past the generation
    /// recorded when the snapshot was taken. ~keep
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a post-processor not registered by the built-in paths is present, i.e. one a user
    /// registered through the public API (possibly replacing a built-in of the same name).
    pub(crate) fn has_custom(&self) -> bool {
        self.name_index.len() > self.builtin_names.len()
    }

    /// Register a post-processor.
    ///
    /// Priority comes from the [`PostProcessor::priority`] trait method
    /// (default: 50; higher = runs first within stage).
    ///
    /// # Arguments
    ///
    /// * `processor` - The post-processor to register
    ///
    /// # Errors
    ///
    /// Fails if a post-processor with the same name is registered, if the name is invalid or if
    /// `initialize()` fails. [`replace`](Self::replace) swaps a registered post-processor.
    pub fn register(&mut self, processor: Arc<dyn PostProcessor>) -> Result<()> {
        named::register(self, processor)
    }

    /// Register `processor`, then shut down any post-processor it displaces under its name.
    ///
    /// Returns `true` when a post-processor was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// If the name is invalid or `initialize()` fails, the registry is unchanged. An error from
    /// the displaced post-processor's `shutdown()` is returned with the new one already
    /// registered.
    pub fn replace(&mut self, processor: Arc<dyn PostProcessor>) -> Result<bool> {
        named::replace(self, processor)
    }

    #[cfg(any(
        test,
        feature = "quality",
        feature = "classification",
        feature = "summarization",
        feature = "translation",
        feature = "captioning",
        feature = "qr-codes",
        feature = "ner",
        feature = "keywords-yake",
        feature = "keywords-rake"
    ))]
    pub(crate) fn register_if_absent(&mut self, processor: Arc<dyn PostProcessor>) -> Result<bool> {
        if self.name_index.contains_key(processor.name()) {
            return Ok(false);
        }
        let name = processor.name().to_string();
        self.register(processor)?;
        self.builtin_names.insert(name);
        Ok(true)
    }

    /// Record that `processor` is one of the crate's own, unless another one holds its name by now.
    #[cfg(any(
        feature = "classification",
        feature = "summarization",
        feature = "translation",
        feature = "captioning",
        feature = "qr-codes",
        feature = "ner"
    ))]
    pub(crate) fn mark_builtin(&mut self, processor: &Arc<dyn PostProcessor>) {
        let name = processor.name();
        if self.entry(name).is_some_and(|held| Arc::ptr_eq(held, processor)) {
            self.builtin_names.insert(name.to_string());
        }
    }

    #[cfg(feature = "redaction")]
    pub(crate) fn register_builtin_redaction(&mut self) -> Result<bool> {
        if self.name_index.contains_key("redaction") {
            return Ok(false);
        }
        self.register_redaction_processor()?;
        Ok(true)
    }

    #[cfg(feature = "redaction")]
    pub(crate) fn register_redaction_processor(&mut self) -> Result<()> {
        let processor: Arc<dyn PostProcessor> =
            Arc::new(crate::plugins::processor::builtin::redaction::RedactionProcessor);
        self.replace(Arc::clone(&processor))?;
        self.mark_builtin_redaction(processor);
        Ok(())
    }

    /// Record that `processor`, which the registry holds, is the built-in redaction processor.
    #[cfg(feature = "redaction")]
    pub(crate) fn mark_builtin_redaction(&mut self, processor: Arc<dyn PostProcessor>) {
        self.builtin_names.insert(processor.name().to_string());
        self.builtin_redaction = Some(processor);
    }

    #[cfg(feature = "redaction")]
    pub(crate) fn builtin_redaction(&self) -> Option<Arc<dyn PostProcessor>> {
        self.builtin_redaction.as_ref().map(Arc::clone)
    }

    /// Get all processors for a specific stage, in priority order.
    ///
    /// # Arguments
    ///
    /// * `stage` - The processing stage
    ///
    /// # Returns
    ///
    /// Vector of processors in priority order (highest first).
    pub fn get_for_stage(&self, stage: ProcessingStage) -> Vec<Arc<dyn PostProcessor>> {
        let mut result = Vec::new();

        if let Some(priority_map) = self.processors.get(&stage) {
            for (_priority, processors) in priority_map.iter().rev() {
                for processor in processors {
                    result.push(Arc::clone(processor));
                }
            }
        }

        result
    }

    /// List all registered processor names.
    pub fn list(&self) -> Vec<String> {
        self.name_index.keys().cloned().collect()
    }

    /// Remove a processor from the registry.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        named::remove(self, name)
    }

    /// Remove every processor and shut each one down, returning the first error.
    pub fn shutdown_all(&mut self) -> Result<()> {
        named::shutdown_all(self)
    }

    /// Drain the registry. Alias for `shutdown_all` used by alef trait-bridge codegen.
    pub fn clear(&mut self) -> Result<()> {
        self.shutdown_all()
    }
}

impl NamedRegistry for PostProcessorRegistry {
    type Entry = Arc<dyn PostProcessor>;

    const KIND: &'static str = "Post-processor";

    fn entry_name(entry: &Self::Entry) -> String {
        entry.name().to_string()
    }

    fn initialize_entry(entry: &Self::Entry) -> Result<()> {
        entry.initialize()
    }

    fn shutdown_entry(entry: &Self::Entry) -> Result<()> {
        entry.shutdown()
    }

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool {
        Arc::ptr_eq(left, right)
    }

    fn shutdown_error(name: &str, error: crate::XbergError) -> crate::XbergError {
        crate::XbergError::Plugin {
            plugin_name: name.to_string(),
            message: format!("shutdown failed: {error}"),
        }
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        let (stage, priority) = self.name_index.get(name)?;
        self.processors
            .get(stage)?
            .get(priority)?
            .iter()
            .find(|processor| processor.name() == name)
    }

    fn contains_name(&self, name: &str) -> bool {
        self.name_index.contains_key(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        let name = Self::entry_name(&entry);
        let stage = entry.processing_stage();
        let priority = entry.priority();
        tracing::debug!(
            "Registered post-processor '{}' for stage {:?} with priority {}",
            name,
            stage,
            priority
        );
        self.processors
            .entry(stage)
            .or_default()
            .entry(priority)
            .or_default()
            .push(entry);
        self.name_index.insert(name, (stage, priority));
        self.generation = self.generation.wrapping_add(1);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        self.builtin_names.remove(name);
        let (stage, priority) = self.name_index.remove(name)?;
        self.generation = self.generation.wrapping_add(1);

        let priority_map = self.processors.get_mut(&stage)?;
        let taken = priority_map.get_mut(&priority).and_then(|processors| {
            processors
                .iter()
                .position(|p| p.name() == name)
                .map(|pos| processors.remove(pos))
        });
        if priority_map.get(&priority).is_some_and(Vec::is_empty) {
            priority_map.remove(&priority);
        }
        if priority_map.is_empty() {
            self.processors.remove(&stage);
        }

        #[cfg(feature = "redaction")]
        if taken
            .as_ref()
            .zip(self.builtin_redaction.as_ref())
            .is_some_and(|(removed, builtin)| Arc::ptr_eq(removed, builtin))
        {
            self.builtin_redaction = None;
        }
        taken
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for PostProcessorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XbergError;
    use crate::core::config::ExtractionConfig;
    use crate::plugins::Plugin;
    use crate::types::ExtractedDocument;
    use async_trait::async_trait;

    struct MockPostProcessor {
        name: String,
        stage: ProcessingStage,
        priority: i32,
    }

    #[allow(dead_code)]
    impl MockPostProcessor {
        fn new(name: impl Into<String>, stage: ProcessingStage, priority: i32) -> Self {
            Self {
                name: name.into(),
                stage,
                priority,
            }
        }
    }

    impl Plugin for MockPostProcessor {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl PostProcessor for MockPostProcessor {
        async fn process(&self, _result: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }

        fn processing_stage(&self) -> ProcessingStage {
            self.stage
        }

        fn priority(&self) -> i32 {
            self.priority
        }
    }

    #[test]
    fn test_post_processor_registry() {
        let mut registry = PostProcessorRegistry::new();

        let early = Arc::new(MockPostProcessor {
            name: "early-processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 100,
        });

        let middle = Arc::new(MockPostProcessor {
            name: "middle-processor".to_string(),
            stage: ProcessingStage::Middle,
            priority: 50,
        });

        registry.register(early).unwrap();
        registry.register(middle).unwrap();

        let early_processors = registry.get_for_stage(ProcessingStage::Early);
        assert_eq!(early_processors.len(), 1);
        assert_eq!(early_processors[0].name(), "early-processor");

        let middle_processors = registry.get_for_stage(ProcessingStage::Middle);
        assert_eq!(middle_processors.len(), 1);

        let names = registry.list();
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn has_custom_ignores_builtin_registrations_only() {
        let mut registry = PostProcessorRegistry::new();
        assert!(!registry.has_custom());
        assert!(
            registry
                .register_if_absent(Arc::new(MockPostProcessor::new(
                    "builtin-like",
                    ProcessingStage::Late,
                    10
                )))
                .unwrap()
        );
        assert!(!registry.has_custom(), "a built-in registration is not custom");

        registry
            .register(Arc::new(MockPostProcessor::new("user-pp", ProcessingStage::Late, 10)))
            .unwrap();
        assert!(registry.has_custom());
        registry.remove("user-pp").unwrap();
        assert!(!registry.has_custom());

        // A public replacement of a built-in name makes that name custom.
        registry
            .replace(Arc::new(MockPostProcessor::new(
                "builtin-like",
                ProcessingStage::Late,
                10,
            )))
            .unwrap();
        assert!(registry.has_custom());
        registry.remove("builtin-like").unwrap();
        assert!(!registry.has_custom());
    }

    #[test]
    fn register_if_absent_preserves_same_name_processor() {
        let mut registry = PostProcessorRegistry::new();
        registry
            .register(Arc::new(MockPostProcessor::new(
                "protected-default",
                ProcessingStage::Middle,
                70,
            )))
            .unwrap();

        let inserted = registry
            .register_if_absent(Arc::new(MockPostProcessor::new(
                "protected-default",
                ProcessingStage::Middle,
                10,
            )))
            .unwrap();
        let processors = registry.get_for_stage(ProcessingStage::Middle);

        assert!(!inserted);
        assert_eq!(processors.len(), 1);
        assert_eq!(processors[0].priority(), 70);
    }

    #[test]
    fn test_post_processor_registry_remove() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "test-processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        registry.register(processor).unwrap();
        assert_eq!(registry.get_for_stage(ProcessingStage::Early).len(), 1);

        registry.remove("test-processor").unwrap();
        assert_eq!(registry.get_for_stage(ProcessingStage::Early).len(), 0);
    }

    #[test]
    fn test_post_processor_registry_default() {
        let registry = PostProcessorRegistry::default();
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_post_processor_registry_invalid_name_empty() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        let result = registry.register(processor);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_post_processor_registry_invalid_name_whitespace() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "my processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        let result = registry.register(processor);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_post_processor_registry_shutdown_all() {
        let mut registry = PostProcessorRegistry::new();

        let early = Arc::new(MockPostProcessor {
            name: "early".to_string(),
            stage: ProcessingStage::Early,
            priority: 100,
        });

        let late = Arc::new(MockPostProcessor {
            name: "late".to_string(),
            stage: ProcessingStage::Late,
            priority: 50,
        });

        registry.register(early).unwrap();
        registry.register(late).unwrap();

        assert_eq!(registry.list().len(), 2);

        registry.shutdown_all().unwrap();
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn shutdown_all_drains_every_processor_after_failures() {
        struct FailingShutdown {
            name: &'static str,
            attempts: Arc<std::sync::atomic::AtomicUsize>,
        }

        impl Plugin for FailingShutdown {
            fn name(&self) -> &str {
                self.name
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn shutdown(&self) -> Result<()> {
                self.attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(XbergError::Other(format!("{} failed", self.name)))
            }
        }

        #[async_trait]
        impl PostProcessor for FailingShutdown {
            async fn process(&self, _result: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
                Ok(())
            }
            fn processing_stage(&self) -> ProcessingStage {
                ProcessingStage::Middle
            }
        }

        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut registry = PostProcessorRegistry::new();
        for name in ["failing-a", "failing-b"] {
            registry
                .register(Arc::new(FailingShutdown {
                    name,
                    attempts: Arc::clone(&attempts),
                }))
                .unwrap();
        }

        let error = registry.shutdown_all().expect_err("shutdown failures must be returned");
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(registry.list().is_empty());
        assert!(error.to_string().starts_with("Plugin error in 'failing-"));
        assert!(error.to_string().contains("shutdown failed:"));
    }

    #[test]
    fn test_post_processor_registry_priority_order() {
        let mut registry = PostProcessorRegistry::new();

        let low = Arc::new(MockPostProcessor {
            name: "low-priority".to_string(),
            stage: ProcessingStage::Early,
            priority: 10,
        });

        let high = Arc::new(MockPostProcessor {
            name: "high-priority".to_string(),
            stage: ProcessingStage::Early,
            priority: 100,
        });

        registry.register(low).unwrap();
        registry.register(high).unwrap();

        let processors = registry.get_for_stage(ProcessingStage::Early);
        assert_eq!(processors.len(), 2);
        assert_eq!(processors[0].name(), "high-priority");
        assert_eq!(processors[1].name(), "low-priority");
    }

    #[test]
    fn test_post_processor_registry_empty_stage() {
        let registry = PostProcessorRegistry::new();

        let processors = registry.get_for_stage(ProcessingStage::Late);
        assert_eq!(processors.len(), 0);
    }

    struct FailingPostProcessor {
        name: String,
        stage: ProcessingStage,
        fail_on_init: bool,
    }

    impl Plugin for FailingPostProcessor {
        fn name(&self) -> &str {
            &self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            if self.fail_on_init {
                Err(XbergError::Plugin {
                    message: "Processor initialization failed".to_string(),
                    plugin_name: self.name.clone(),
                })
            } else {
                Ok(())
            }
        }
        fn shutdown(&self) -> Result<()> {
            Ok(())
        }
    }

    #[async_trait]
    impl PostProcessor for FailingPostProcessor {
        async fn process(&self, _result: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }

        fn processing_stage(&self) -> ProcessingStage {
            self.stage
        }
    }

    #[test]
    fn test_post_processor_initialization_failure_logs_error() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(FailingPostProcessor {
            name: "failing-processor".to_string(),
            stage: ProcessingStage::Early,
            fail_on_init: true,
        });

        let result = registry.register(processor);
        assert!(result.is_err());
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_post_processor_invalid_name_empty_logs_warning() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        let result = registry.register(processor);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_post_processor_invalid_name_with_spaces_logs_warning() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "invalid processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        let result = registry.register(processor);
        assert!(matches!(result, Err(XbergError::Validation { .. })));
    }

    #[test]
    fn test_post_processor_successful_registration_logs_debug() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "valid-processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        let result = registry.register(processor);
        assert!(result.is_ok());
        assert_eq!(registry.list().len(), 1);
    }

    #[test]
    fn test_post_processor_remove_nonexistent_logs_debug() {
        let mut registry = PostProcessorRegistry::new();

        let result = registry.remove("nonexistent-processor");
        assert!(result.is_ok());
        assert_eq!(registry.list().len(), 0);
    }

    #[test]
    fn test_post_processor_register_same_name_twice() {
        let mut registry = PostProcessorRegistry::new();

        let processor = Arc::new(MockPostProcessor {
            name: "duplicate-processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });

        registry.register(processor.clone()).unwrap();

        let error = registry.register(processor).unwrap_err();

        assert!(
            matches!(
                &error,
                XbergError::Plugin { message, .. }
                    if message == "Post-processor 'duplicate-processor' is already registered"
            ),
            "{error}"
        );
        assert_eq!(registry.list().len(), 1);
    }

    #[test]
    fn replace_moves_a_post_processor_and_shuts_down_the_displaced_one() {
        struct Counted {
            stage: ProcessingStage,
            shutdowns: std::sync::atomic::AtomicUsize,
        }

        impl Plugin for Counted {
            fn name(&self) -> &str {
                "counted"
            }
            fn shutdown(&self) -> Result<()> {
                self.shutdowns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }

        #[async_trait]
        impl PostProcessor for Counted {
            async fn process(&self, _result: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
                Ok(())
            }
            fn processing_stage(&self) -> ProcessingStage {
                self.stage
            }
        }

        let shutdowns = |processor: &Counted| processor.shutdowns.load(std::sync::atomic::Ordering::SeqCst);
        let at = |stage| {
            Arc::new(Counted {
                stage,
                shutdowns: std::sync::atomic::AtomicUsize::new(0),
            })
        };
        let (first, second) = (at(ProcessingStage::Early), at(ProcessingStage::Late));
        let mut registry = PostProcessorRegistry::new();
        registry.register(first.clone()).unwrap();

        assert!(registry.replace(second.clone()).unwrap());

        assert_eq!(registry.get_for_stage(ProcessingStage::Early).len(), 0);
        assert_eq!(registry.get_for_stage(ProcessingStage::Late).len(), 1);
        assert_eq!([shutdowns(&first), shutdowns(&second)], [1, 0]);
    }

    #[test]
    fn test_post_processor_multiple_stages() {
        let mut registry = PostProcessorRegistry::new();

        let early_processor = Arc::new(MockPostProcessor {
            name: "early-proc".to_string(),
            stage: ProcessingStage::Early,
            priority: 100,
        });

        let middle_processor = Arc::new(MockPostProcessor {
            name: "middle-proc".to_string(),
            stage: ProcessingStage::Middle,
            priority: 50,
        });

        let late_processor = Arc::new(MockPostProcessor {
            name: "late-proc".to_string(),
            stage: ProcessingStage::Late,
            priority: 25,
        });

        registry.register(early_processor).unwrap();
        registry.register(middle_processor).unwrap();
        registry.register(late_processor).unwrap();

        assert_eq!(registry.get_for_stage(ProcessingStage::Early).len(), 1);
        assert_eq!(registry.get_for_stage(ProcessingStage::Middle).len(), 1);
        assert_eq!(registry.get_for_stage(ProcessingStage::Late).len(), 1);
    }

    /// #215: the registry must expose a generation counter that advances on
    /// every structural change, so a cache built from a snapshot can detect
    /// that it is stale instead of caching forever.
    #[test]
    fn test_post_processor_registry_generation_advances_on_register_and_remove() {
        let mut registry = PostProcessorRegistry::new();
        assert_eq!(registry.generation(), 0);

        let processor = Arc::new(MockPostProcessor {
            name: "gen-processor".to_string(),
            stage: ProcessingStage::Early,
            priority: 50,
        });
        registry.register(processor).unwrap();
        assert_eq!(registry.generation(), 1, "register must advance the generation");

        registry.remove("gen-processor").unwrap();
        assert_eq!(registry.generation(), 2, "remove must advance the generation");

        // A no-op remove (nothing to remove) must not advance the generation —
        // nothing structurally changed.
        registry.remove("does-not-exist").unwrap();
        assert_eq!(registry.generation(), 2);
    }

    #[test]
    fn test_post_processor_shutdown_empty_registry() {
        let mut registry = PostProcessorRegistry::new();
        let result = registry.shutdown_all();
        assert!(result.is_ok());
        assert_eq!(registry.list().len(), 0);
    }
}
