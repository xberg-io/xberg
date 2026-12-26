//! Tokenizer backend registry.
//!
//! In-process complement to the HuggingFace-loaded tokenizer path used by
//! token-budgeted chunking. Callers — from Rust or a host-language bridge —
//! register a [`TokenizerBackend`] once; `ChunkSizing::Tokenizer { model }`
//! then resolves the name against this registry before falling back to the
//! HuggingFace Hub, so chunks can be sized with the exact tokenizer the
//! consumer's embedder uses.

use super::named::{self, NamedRegistry};
use crate::plugins::TokenizerBackend;
use crate::{Result, XbergError};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Reject a backend that cannot count the tokens of non-empty text.
fn probe_token_count(backend: &dyn TokenizerBackend, name: &str) -> Result<()> {
    let count = backend.try_count_tokens("a").map_err(|error| XbergError::Plugin {
        message: format!("Tokenizer backend '{name}' count_tokens registration probe failed: {error}"),
        plugin_name: name.to_string(),
    })?;
    if count == 0 {
        return Err(XbergError::Validation {
            message: format!("Tokenizer backend '{name}' must report a non-zero token count for non-empty text"),
            source: None,
        });
    }
    Ok(())
}

/// Registry for tokenizer backend plugins.
///
/// Like [`super::EmbeddingBackendRegistry`], no default backends are registered —
/// tokenizer backends are always supplied by the caller at runtime.
///
/// Unlike the embedding registry there is no cached shape metadata: a tokenizer
/// backend is a token counter, validated once at registration
/// with a probe (see [`Self::register`]).
#[cfg_attr(alef, alef(skip))]
pub struct TokenizerBackendRegistry {
    backends: BTreeMap<String, Arc<dyn TokenizerBackend>>,
    generation: u64,
}

impl TokenizerBackendRegistry {
    /// Create a new empty tokenizer backend registry.
    pub fn new() -> Self {
        Self {
            backends: BTreeMap::new(),
            generation: 0,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Register a tokenizer backend.
    ///
    /// Runs the backend's `initialize()` first (so lazy-loading implementations
    /// can load their vocabulary), then probes `try_count_tokens("a")`: a backend
    /// that reports zero tokens for non-empty text would defeat chunk sizing —
    /// every span would appear to fit any budget — so it is rejected.
    ///
    /// # Errors
    ///
    /// - [`XbergError::Validation`] if the name is empty, contains whitespace,
    ///   or the probe reports zero tokens for non-empty text.
    /// - [`XbergError::Plugin`] if a backend with the same name is already registered.
    /// - A plugin error retaining the cause if the token-count probe fails.
    /// - Any error from the backend's `initialize()` method.
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn register(&mut self, backend: Arc<dyn TokenizerBackend>) -> Result<()> {
        tracing::Span::current().record("backend_name", backend.name());
        named::register(self, backend)
    }

    /// Register `backend`, shutting down any backend already registered under its name.
    ///
    /// The new backend is initialized and probed before the registry changes, so a failure
    /// leaves the previous backend registered and running. The displaced backend's `shutdown()`
    /// runs after the swap; its error is returned with the new backend already in place.
    ///
    /// Returns `true` when a backend was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// As [`register`](Self::register), except that a name in use is not an error.
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn replace(&mut self, backend: Arc<dyn TokenizerBackend>) -> Result<bool> {
        tracing::Span::current().record("backend_name", backend.name());
        named::replace(self, backend)
    }

    /// Get a tokenizer backend by name, or `None` if not registered.
    ///
    /// This is the dispatch-path accessor: chunking probes the registry with
    /// the configured tokenizer name and falls back to the HuggingFace path on
    /// `None`, so a miss here is not an error.
    pub fn lookup(&self, name: &str) -> Option<Arc<dyn TokenizerBackend>> {
        self.backends.get(name).cloned()
    }

    /// Get a tokenizer backend by name.
    ///
    /// # Errors
    ///
    /// [`XbergError::Plugin`] if no backend with that name is registered.
    #[tracing::instrument(skip(self), fields(registered_backends = ?self.list()))]
    pub fn get(&self, name: &str) -> Result<Arc<dyn TokenizerBackend>> {
        self.lookup(name).ok_or_else(|| {
            let available = self.list();
            XbergError::Plugin {
                message: format!(
                    "Tokenizer backend '{}' not registered. Available backends: {}",
                    name,
                    if available.is_empty() {
                        "(none registered)".to_string()
                    } else {
                        available.join(", ")
                    }
                ),
                plugin_name: name.to_string(),
            }
        })
    }

    /// List all registered backend names.
    pub fn list(&self) -> Vec<String> {
        self.backends.keys().cloned().collect()
    }

    /// Remove a backend from the registry, calling its `shutdown()` method.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        named::remove(self, name)
    }

    /// Remove every backend and shut each one down, returning the first error.
    pub fn shutdown_all(&mut self) -> Result<()> {
        named::shutdown_all(self)
    }

    /// Drain the registry. Alias for `shutdown_all` for parity with the other
    /// plugin registries.
    pub fn clear(&mut self) -> Result<()> {
        self.shutdown_all()
    }
}

impl NamedRegistry for TokenizerBackendRegistry {
    type Entry = Arc<dyn TokenizerBackend>;

    const KIND: &'static str = "Tokenizer backend";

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

    fn probe_entry(name: &str, entry: &mut Self::Entry) -> Result<()> {
        probe_token_count(entry.as_ref(), name)
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        self.backends.get(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        let name = Self::entry_name(&entry);
        tracing::info!(backend = %name, "Tokenizer backend registered");
        self.backends.insert(name, entry);
        self.generation = self.generation.wrapping_add(1);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        let taken = self.backends.remove(name)?;
        self.generation = self.generation.wrapping_add(1);
        Some(taken)
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for TokenizerBackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Plugin;

    struct MockTokenizer {
        name: String,
        tokens_per_call: usize,
    }

    impl Plugin for MockTokenizer {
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

    impl TokenizerBackend for MockTokenizer {
        fn count_tokens(&self, _text: &str) -> usize {
            self.tokens_per_call
        }
    }

    fn mock(name: &str) -> Arc<MockTokenizer> {
        Arc::new(MockTokenizer {
            name: name.to_string(),
            tokens_per_call: 1,
        })
    }

    #[test]
    fn register_and_retrieve() {
        let mut registry = TokenizerBackendRegistry::new();
        registry.register(mock("mock")).unwrap();

        let retrieved = registry.get("mock").unwrap();
        assert_eq!(retrieved.name(), "mock");
        assert_eq!(retrieved.count_tokens("anything"), 1);
    }

    #[test]
    fn empty_registry_has_no_backends() {
        let registry = TokenizerBackendRegistry::new();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn lookup_missing_backend_returns_none() {
        let registry = TokenizerBackendRegistry::new();
        assert!(registry.lookup("never-registered").is_none());
    }

    #[test]
    fn get_missing_backend_returns_plugin_error() {
        let registry = TokenizerBackendRegistry::new();
        let result = registry.get("never-registered");
        assert!(matches!(result, Err(XbergError::Plugin { .. })));
    }

    #[test]
    fn rejects_empty_name() {
        let mut registry = TokenizerBackendRegistry::new();
        assert!(matches!(
            registry.register(mock("")),
            Err(XbergError::Validation { .. })
        ));
    }

    #[test]
    fn rejects_whitespace_in_name() {
        let mut registry = TokenizerBackendRegistry::new();
        assert!(matches!(
            registry.register(mock("has spaces")),
            Err(XbergError::Validation { .. })
        ));
    }

    #[test]
    fn rejects_zero_count_for_nonempty_text() {
        let mut registry = TokenizerBackendRegistry::new();
        let backend = Arc::new(MockTokenizer {
            name: "zero-count".to_string(),
            tokens_per_call: 0,
        });
        assert!(matches!(registry.register(backend), Err(XbergError::Validation { .. })));
    }

    #[test]
    fn rejects_duplicate_name() {
        let mut registry = TokenizerBackendRegistry::new();
        registry.register(mock("dup")).unwrap();
        let result = registry.register(mock("dup"));
        assert!(matches!(result, Err(XbergError::Plugin { .. })));
    }

    #[test]
    fn remove_backend_clears_entry() {
        let mut registry = TokenizerBackendRegistry::new();
        registry.register(mock("to-remove")).unwrap();
        registry.remove("to-remove").unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn remove_missing_backend_is_noop() {
        let mut registry = TokenizerBackendRegistry::new();
        assert!(registry.remove("never-registered").is_ok());
    }

    #[test]
    fn shutdown_all_clears_all_backends() {
        let mut registry = TokenizerBackendRegistry::new();
        registry.register(mock("one")).unwrap();
        registry.register(mock("two")).unwrap();

        registry.shutdown_all().unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn initialize_failure_propagates_and_backend_is_not_registered() {
        struct FailingInit;
        impl Plugin for FailingInit {
            fn name(&self) -> &str {
                "failing-init"
            }
            fn version(&self) -> String {
                "1.0.0".to_string()
            }
            fn initialize(&self) -> Result<()> {
                Err(XbergError::Plugin {
                    message: "boom".to_string(),
                    plugin_name: "failing-init".to_string(),
                })
            }
            fn shutdown(&self) -> Result<()> {
                Ok(())
            }
        }
        impl TokenizerBackend for FailingInit {
            fn count_tokens(&self, _text: &str) -> usize {
                1
            }
        }

        let mut registry = TokenizerBackendRegistry::new();
        assert!(registry.register(Arc::new(FailingInit)).is_err());
        assert!(registry.list().is_empty());
    }

    struct FailingProbe {
        shutdown_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Plugin for FailingProbe {
        fn name(&self) -> &str {
            "failing-count-probe"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            self.shutdown_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(XbergError::Other("shutdown-sentinel2374".to_string()))
        }
    }

    impl TokenizerBackend for FailingProbe {
        fn count_tokens(&self, _text: &str) -> usize {
            1
        }
        fn try_count_tokens(&self, _text: &str) -> Result<usize> {
            Err(XbergError::Other("probe-sentinel2374".to_string()))
        }
    }

    #[test]
    fn failed_count_probe_retains_cause_shuts_down_and_never_registers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let shutdown_calls = Arc::new(AtomicUsize::new(0));
        let mut registry = TokenizerBackendRegistry::new();
        let error = registry
            .register(Arc::new(FailingProbe {
                shutdown_calls: shutdown_calls.clone(),
            }))
            .expect_err("a failed tokenizer probe must reject registration");
        let message = error.to_string();
        assert!(matches!(error, XbergError::Plugin { .. }));
        assert!(message.contains("probe-sentinel2374"), "lost original cause: {message}");
        assert!(
            message.contains("failing-count-probe"),
            "lost backend context: {message}"
        );
        assert!(message.contains("count_tokens"), "lost method context: {message}");
        assert!(
            !message.contains("non-zero token count"),
            "wrong contract error: {message}"
        );
        assert!(
            !message.contains("shutdown-sentinel2374"),
            "cleanup replaced the cause: {message}"
        );
        assert_eq!(shutdown_calls.load(Ordering::SeqCst), 1);
        assert!(registry.lookup("failing-count-probe").is_none());
        assert!(registry.list().is_empty());
    }
}
