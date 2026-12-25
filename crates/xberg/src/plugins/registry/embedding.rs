//! Embedding backend registry.
//!
//! In-process complement to the HTTP-based [`crate::core::config::EmbeddingModelType::Llm`]
//! path. Host-language bridges register an [`EmbeddingBackend`] once; xberg then
//! calls back into it during chunking and standalone embed requests instead of
//! downloading an ONNX model from HuggingFace.

use super::named::{self, NamedRegistry};
use crate::plugins::EmbeddingBackend;
use crate::{Result, XbergError};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Registry for embedding backend plugins.
///
/// Unlike [`super::OcrBackendRegistry`], no default backends are registered — embedding
/// backends are always supplied by the host language at runtime.
///
/// Entries cache the backend's `dimensions()` at registration time. Downstream
/// code should prefer [`Self::get_with_dimensions`] over calling
/// `backend.dimensions()` on each dispatch so that a backend returning an
/// inconsistent dimension post-registration cannot slip through shape
/// validation mid-session.
#[cfg_attr(alef, alef(skip))]
pub struct EmbeddingBackendRegistry {
    backends: BTreeMap<String, RegisteredBackend>,
}

/// A registered embedding backend and the dimensions it reported at
/// registration time. The cached value is what validation uses; the backend's
/// live `dimensions()` method is not called again.
#[derive(Clone)]
pub(crate) struct RegisteredBackend {
    pub(crate) backend: Arc<dyn EmbeddingBackend>,
    pub(crate) dimensions: usize,
}

/// Record the dimensions of an initialized backend, rejecting zero.
fn probe_dimensions(entry: &mut RegisteredBackend, name: &str) -> Result<()> {
    entry.dimensions = entry.backend.dimensions();
    if entry.dimensions == 0 {
        return Err(XbergError::Validation {
            message: format!("Embedding backend '{name}' must report dimensions() > 0"),
            source: None,
        });
    }
    Ok(())
}

impl EmbeddingBackendRegistry {
    /// Create a new empty embedding backend registry.
    pub fn new() -> Self {
        Self {
            backends: BTreeMap::new(),
        }
    }

    /// Register an embedding backend.
    ///
    /// # Errors
    ///
    /// - [`XbergError::Validation`] if the name is empty, contains whitespace, or
    ///   the backend reports zero dimensions.
    /// - [`XbergError::Plugin`] if a backend with the same name is already registered.
    /// - Any error from the backend's `initialize()` method.
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn register(&mut self, backend: Arc<dyn EmbeddingBackend>) -> Result<()> {
        tracing::Span::current().record("backend_name", backend.name());
        named::register(self, RegisteredBackend { backend, dimensions: 0 })
    }

    /// Register `backend`, shutting down any backend already registered under its name.
    ///
    /// The new backend is validated and initialized before the registry changes, so a failure
    /// leaves the previous backend registered and running. The displaced backend's `shutdown()`
    /// runs after the swap; its error is returned with the new backend already in place.
    ///
    /// Returns `true` when a backend was replaced and `false` when the name was free.
    ///
    /// # Errors
    ///
    /// As [`register`](Self::register), except that a name in use is not an error.
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn replace(&mut self, backend: Arc<dyn EmbeddingBackend>) -> Result<bool> {
        tracing::Span::current().record("backend_name", backend.name());
        named::replace(self, RegisteredBackend { backend, dimensions: 0 })
    }

    /// Get an embedding backend by name.
    ///
    /// Returns the backend only — use [`Self::get_with_dimensions`] when you
    /// need the dimensions captured at registration time (which is almost
    /// always the right thing for dispatch and shape validation).
    #[tracing::instrument(skip(self), fields(registered_backends = ?self.list()))]
    pub fn get(&self, name: &str) -> Result<Arc<dyn EmbeddingBackend>> {
        self.get_with_dimensions(name).map(|(backend, _)| backend)
    }

    /// Get an embedding backend and its registration-time dimensions by name.
    #[tracing::instrument(skip(self), fields(registered_backends = ?self.list()))]
    pub fn get_with_dimensions(&self, name: &str) -> Result<(Arc<dyn EmbeddingBackend>, usize)> {
        self.backends
            .get(name)
            .map(|entry| (entry.backend.clone(), entry.dimensions))
            .ok_or_else(|| {
                tracing::error!(
                    backend = name,
                    available = ?self.list(),
                    "Embedding backend not found in registry"
                );
                let available = self.list();
                XbergError::Plugin {
                    message: format!(
                        "Embedding backend '{}' not registered. Available backends: {}",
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

    /// Drain the registry. Alias for `shutdown_all` used by alef trait-bridge codegen.
    pub fn clear(&mut self) -> Result<()> {
        self.shutdown_all()
    }
}

impl NamedRegistry for EmbeddingBackendRegistry {
    type Entry = RegisteredBackend;

    const KIND: &'static str = "Embedding backend";

    fn entry_name(entry: &Self::Entry) -> String {
        entry.backend.name().to_string()
    }

    fn initialize_entry(entry: &Self::Entry) -> Result<()> {
        entry.backend.initialize()
    }

    fn shutdown_entry(entry: &Self::Entry) -> Result<()> {
        entry.backend.shutdown()
    }

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool {
        Arc::ptr_eq(&left.backend, &right.backend)
    }

    fn probe_entry(name: &str, entry: &mut Self::Entry) -> Result<()> {
        probe_dimensions(entry, name)
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        self.backends.get(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        let name = Self::entry_name(&entry);
        tracing::info!(backend = %name, dimensions = entry.dimensions, "Embedding backend registered");
        self.backends.insert(name, entry);
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        self.backends.remove(name)
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for EmbeddingBackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{EmbeddingBackend, Plugin};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingBackend {
        dimensions: AtomicUsize,
        shutdowns: AtomicUsize,
    }

    impl CountingBackend {
        fn shared(dimensions: usize) -> Arc<Self> {
            Arc::new(Self {
                dimensions: AtomicUsize::new(dimensions),
                shutdowns: AtomicUsize::new(0),
            })
        }

        fn shutdowns(&self) -> usize {
            self.shutdowns.load(Ordering::SeqCst)
        }
    }

    impl Plugin for CountingBackend {
        fn name(&self) -> &str {
            "counting"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl EmbeddingBackend for CountingBackend {
        fn dimensions(&self) -> usize {
            self.dimensions.load(Ordering::SeqCst)
        }

        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.0; self.dimensions()]).collect())
        }
    }

    struct MockEmbeddingBackend {
        name: String,
        dimensions: usize,
    }

    impl Plugin for MockEmbeddingBackend {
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

    #[async_trait::async_trait]
    impl EmbeddingBackend for MockEmbeddingBackend {
        fn dimensions(&self) -> usize {
            self.dimensions
        }

        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.0; self.dimensions]).collect())
        }
    }

    #[test]
    fn register_and_retrieve() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = Arc::new(MockEmbeddingBackend {
            name: "mock".to_string(),
            dimensions: 384,
        });
        registry.register(backend).unwrap();

        let retrieved = registry.get("mock").unwrap();
        assert_eq!(retrieved.name(), "mock");
        assert_eq!(retrieved.dimensions(), 384);
    }

    #[test]
    fn empty_registry_has_no_backends() {
        let registry = EmbeddingBackendRegistry::new();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn get_missing_backend_returns_plugin_error() {
        let registry = EmbeddingBackendRegistry::new();
        let result = registry.get("never-registered");
        assert!(matches!(result, Err(XbergError::Plugin { .. })));
    }

    #[test]
    fn rejects_empty_name() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = Arc::new(MockEmbeddingBackend {
            name: String::new(),
            dimensions: 384,
        });
        assert!(matches!(registry.register(backend), Err(XbergError::Validation { .. })));
    }

    #[test]
    fn rejects_whitespace_in_name() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = Arc::new(MockEmbeddingBackend {
            name: "has spaces".to_string(),
            dimensions: 384,
        });
        assert!(matches!(registry.register(backend), Err(XbergError::Validation { .. })));
    }

    #[test]
    fn rejects_zero_dimensions() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = Arc::new(MockEmbeddingBackend {
            name: "zero-dim".to_string(),
            dimensions: 0,
        });
        assert!(matches!(registry.register(backend), Err(XbergError::Validation { .. })));
    }

    #[test]
    fn rejects_duplicate_name() {
        let mut registry = EmbeddingBackendRegistry::new();
        registry
            .register(Arc::new(MockEmbeddingBackend {
                name: "dup".to_string(),
                dimensions: 384,
            }))
            .unwrap();

        let result = registry.register(Arc::new(MockEmbeddingBackend {
            name: "dup".to_string(),
            dimensions: 768,
        }));
        assert!(matches!(result, Err(XbergError::Plugin { .. })));
    }

    #[test]
    fn replace_with_zero_dimensions_keeps_the_registered_backend() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = |dimensions| {
            Arc::new(MockEmbeddingBackend {
                name: "kept".to_string(),
                dimensions,
            })
        };
        registry.register(backend(384)).unwrap();

        assert!(matches!(
            registry.replace(backend(0)),
            Err(XbergError::Validation { .. })
        ));

        assert_eq!(registry.get_with_dimensions("kept").unwrap().1, 384);
    }

    #[test]
    fn replace_shuts_down_a_rejected_backend_and_not_the_registered_one() {
        let mut registry = EmbeddingBackendRegistry::new();
        let held = CountingBackend::shared(384);
        let rejected = CountingBackend::shared(0);
        registry.register(held.clone()).unwrap();

        assert!(matches!(
            registry.replace(rejected.clone()),
            Err(XbergError::Validation { .. })
        ));

        assert_eq!([held.shutdowns(), rejected.shutdowns()], [0, 1]);
    }

    #[test]
    fn replace_with_the_registered_instance_does_not_shut_it_down_when_rejected() {
        let mut registry = EmbeddingBackendRegistry::new();
        let backend = CountingBackend::shared(384);
        registry.register(backend.clone()).unwrap();
        backend.dimensions.store(0, Ordering::SeqCst);

        assert!(matches!(
            registry.replace(backend.clone()),
            Err(XbergError::Validation { .. })
        ));

        assert_eq!(backend.shutdowns(), 0);
        assert_eq!(registry.list(), ["counting"]);
        assert_eq!(registry.get_with_dimensions("counting").unwrap().1, 384);
    }

    #[test]
    fn remove_backend_clears_entry() {
        let mut registry = EmbeddingBackendRegistry::new();
        registry
            .register(Arc::new(MockEmbeddingBackend {
                name: "to-remove".to_string(),
                dimensions: 128,
            }))
            .unwrap();
        registry.remove("to-remove").unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn remove_missing_backend_is_noop() {
        let mut registry = EmbeddingBackendRegistry::new();
        assert!(registry.remove("never-registered").is_ok());
    }

    #[test]
    fn shutdown_all_clears_all_backends() {
        let mut registry = EmbeddingBackendRegistry::new();
        registry
            .register(Arc::new(MockEmbeddingBackend {
                name: "one".to_string(),
                dimensions: 384,
            }))
            .unwrap();
        registry
            .register(Arc::new(MockEmbeddingBackend {
                name: "two".to_string(),
                dimensions: 768,
            }))
            .unwrap();

        registry.shutdown_all().unwrap();
        assert!(registry.list().is_empty());
    }

    #[tokio::test]
    async fn mock_embedder_returns_batch_of_correct_shape() {
        let backend = MockEmbeddingBackend {
            name: "batch".to_string(),
            dimensions: 4,
        };
        let vectors = backend.embed(vec!["a".into(), "b".into(), "c".into()]).await.unwrap();
        assert_eq!(vectors.len(), 3);
        assert!(vectors.iter().all(|v| v.len() == 4));
    }
}
