//! Embedding backend plugin trait.
//!
//! Defines the trait for implementing custom embedding backends — the in-process
//! complement to the HTTP-based [`crate::core::config::EmbeddingModelType::Llm`]
//! variant. An [`EmbeddingBackend`] is a caller-supplied object that turns a batch
//! of texts into vectors; xberg never owns the model.
//!
//! # Typical use
//!
//! Callers that already load their own embedder (e.g. `llama-cpp-python`,
//! `sentence-transformers`, or a tuned ONNX model) register the wrapper once and
//! reference it by name in config:
//!
//! ```rust,no_run
//! use xberg::plugins::{EmbeddingBackend, Plugin, register_embedding_backend};
//! use xberg::Result;
//! use std::sync::Arc;
//!
//! struct MyEmbedder;
//!
//! impl Plugin for MyEmbedder {
//!     fn name(&self) -> &str { "my-embedder" }
//!     fn version(&self) -> String { "1.0.0".to_string() }
//!     fn initialize(&self) -> Result<()> { Ok(()) }
//!     fn shutdown(&self) -> Result<()> { Ok(()) }
//! }
//!
//! #[async_trait::async_trait]
//! impl EmbeddingBackend for MyEmbedder {
//!     fn dimensions(&self) -> usize { 768 }
//!     async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
//!         Ok(texts.iter().map(|_| vec![0.0; 768]).collect())
//!     }
//! }
//!
//! register_embedding_backend(Arc::new(MyEmbedder))?;
//! # Ok::<(), xberg::XbergError>(())
//! ```

use crate::Result;
use crate::plugins::Plugin;
use async_trait::async_trait;
use std::sync::Arc;

/// Trait for in-process embedding backend plugins.
///
/// Async to match the convention used by other plugin hooks such as
/// [`crate::plugins::OcrBackend`] and [`crate::plugins::PostProcessor`].
/// Host-language bridges (PyO3, napi-rs, Rustler, extendr, magnus, ext-php-rs,
/// C FFI, etc.) wrap their synchronous host callables in `spawn_blocking` or the
/// equivalent to satisfy the async signature.
///
/// # Thread safety
///
/// Backends must be `Send + Sync + 'static`. They are stored in
/// `Arc<dyn EmbeddingBackend>` and called concurrently from xberg's chunking
/// pipeline. If the backend's underlying model isn't thread-safe, the backend
/// itself must serialize access internally (e.g. via `Mutex<Inner>`).
///
/// # Contract
///
/// - `embed(texts)` MUST return exactly `texts.len()` vectors, each of length
///   `self.dimensions()`. The dispatcher in `crate::embeddings::embed_texts`
///   validates this before returning to downstream consumers; a non-conforming
///   backend surfaces as a `XbergError::Validation`, not a panic.
/// - `embed` may be called from any thread. Its future must be `Send`
///   (enforced by `async_trait` when `#[async_trait]` is used on non-WASM targets).
/// - `dimensions()` is called exactly once at registration, immediately after
///   `initialize()` succeeds. The returned value is cached by the registry and
///   used for all subsequent shape validation. Lazy-loading implementations can
///   defer model loading into `initialize()` and report the real dimension
///   afterwards. Later mutations of the backend's reported dimension are not
///   observed by xberg — implementations that need to change dimension
///   must unregister and re-register.
/// - `shutdown()` (inherited from [`crate::plugins::Plugin`]) may be invoked
///   concurrently with an in-flight `embed()` call. Implementations must
///   tolerate this — e.g. by letting in-flight calls finish using resources
///   held via the `Arc<dyn EmbeddingBackend>` reference, and only releasing
///   shared state that isn't needed by `embed`.
///
/// # Runtime
///
/// The synchronous `embed_texts` entry uses
/// [`tokio::task::block_in_place`] to await the trait's async `embed`, which
/// requires a multi-thread tokio runtime. Callers running inside a
/// `current_thread` runtime (e.g. `#[tokio::test]` without `flavor = "multi_thread"`,
/// or `tokio::runtime::Builder::new_current_thread()`) must use
/// `embed_texts_async` instead, which awaits directly without `block_in_place`.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait EmbeddingBackend: Plugin {
    /// Embedding vector dimension. Must be `> 0` and must match the length of
    /// every vector returned by `embed`.
    fn dimensions(&self) -> usize;

    /// Embed a batch of texts, returning one vector per input in order.
    ///
    /// # Errors
    ///
    /// Implementations should return [`crate::XbergError::Plugin`] for
    /// backend-specific failures. The dispatcher layers its own validation
    /// (length, per-vector dimension) on top.
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>>;
}

/// Register an embedding backend with the global registry.
///
/// The backend will be keyed by its `Plugin::name()` and can be referenced from
/// [`crate::core::config::EmbeddingModelType::Plugin`] by the same name.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] if the name is empty, contains whitespace,
///   or `dimensions()` is zero.
/// - [`crate::XbergError::Plugin`] if a backend with that name is already registered.
/// - Any error from the backend's `initialize()` method.
#[cfg_attr(alef, alef(skip))]
pub fn register_embedding_backend(backend: Arc<dyn EmbeddingBackend>) -> Result<()> {
    use crate::plugins::registry::{RegisteredBackend, get_embedding_backend_registry, register_unlocked};

    register_unlocked(
        &get_embedding_backend_registry(),
        RegisteredBackend { backend, dimensions: 0 },
    )
}

/// Register an embedding backend, shutting down any registered under the same name.
///
/// [`register_embedding_backend`] rejects a name in use. Use this function to swap a plugin and
/// release the old one's resources. The new plugin is initialized first; if that fails, the
/// previous one stays registered. If the displaced plugin's `shutdown()` fails, the new one is
/// already registered and the error is returned.
///
/// Returns `true` when a plugin was replaced and `false` when the name was free.
///
/// # Errors
///
/// - [`crate::XbergError::Validation`] for an invalid name.
/// - Any error from the new plugin's `initialize()` or the displaced one's `shutdown()`.
#[cfg_attr(alef, alef(skip))]
pub fn replace_embedding_backend(backend: Arc<dyn EmbeddingBackend>) -> Result<bool> {
    use crate::plugins::registry::{RegisteredBackend, get_embedding_backend_registry, replace_unlocked};

    replace_unlocked(
        &get_embedding_backend_registry(),
        RegisteredBackend { backend, dimensions: 0 },
    )
}

/// Unregister an embedding backend by name, calling its `shutdown()` method.
///
/// No-op if the backend is not registered.
///
/// # Errors
///
/// - Any error returned by the backend's `shutdown()` method.
#[cfg_attr(alef, alef(skip))]
pub fn unregister_embedding_backend(name: &str) -> Result<()> {
    use crate::plugins::registry::{get_embedding_backend_registry, unregister_unlocked};

    unregister_unlocked(&get_embedding_backend_registry(), name)
}

/// Clear all embedding backends from the global registry.
///
/// Calls `shutdown()` on every registered backend, then empties the registry.
///
/// # Errors
///
/// - Any error returned by a backend's `shutdown()` method. Every backend
///   is still shut down, and the first error is returned.
pub fn clear_embedding_backends() -> Result<()> {
    use crate::plugins::registry::{clear_unlocked, get_embedding_backend_registry};

    clear_unlocked(&get_embedding_backend_registry())
}

/// List the names of all registered embedding backends.
///
/// Used by `xberg-cli`, the api/mcp endpoints, and generated language
/// bindings.
pub fn list_embedding_backends() -> Result<Vec<String>> {
    use crate::plugins::registry::get_embedding_backend_registry;

    let registry = get_embedding_backend_registry();
    let registry = registry.read();
    Ok(registry.list())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::XbergError;
    use crate::plugins::Plugin;
    use crate::plugins::registry::test_support::EmbeddingRegistryGuard;

    const GLOBAL_REGISTRY_CHILD_ROOT: &str = "XBERG_EMBEDDING_GLOBAL_REGISTRY_CHILD";

    fn run_global_registry_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, GLOBAL_REGISTRY_CHILD_ROOT, child, |_| {});
    }

    fn in_global_registry_child() -> bool {
        crate::utils::test_support::child_test_root(GLOBAL_REGISTRY_CHILD_ROOT).is_some()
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

    #[async_trait]
    impl EmbeddingBackend for MockEmbeddingBackend {
        fn dimensions(&self) -> usize {
            self.dimensions
        }

        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.5; self.dimensions]).collect())
        }
    }

    #[test]
    fn register_list_unregister_roundtrip() {
        run_global_registry_child("register_list_unregister_roundtrip_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by register_list_unregister_roundtrip"]
    fn register_list_unregister_roundtrip_child() {
        if !in_global_registry_child() {
            return;
        }
        let _guard = EmbeddingRegistryGuard::acquire();
        let name = "mock-roundtrip".to_string();
        register_embedding_backend(Arc::new(MockEmbeddingBackend {
            name: name.clone(),
            dimensions: 384,
        }))
        .unwrap();

        assert_eq!(list_embedding_backends().unwrap(), vec![name.clone()]);

        unregister_embedding_backend(&name).unwrap();
        assert!(list_embedding_backends().unwrap().is_empty());
    }

    #[test]
    fn empty_name_rejected_via_global_api() {
        run_global_registry_child("empty_name_rejected_via_global_api_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by empty_name_rejected_via_global_api"]
    fn empty_name_rejected_via_global_api_child() {
        if !in_global_registry_child() {
            return;
        }
        let _guard = EmbeddingRegistryGuard::acquire();
        let result = register_embedding_backend(Arc::new(MockEmbeddingBackend {
            name: String::new(),
            dimensions: 384,
        }));
        assert!(matches!(result, Err(XbergError::Validation { .. })));
        assert!(
            list_embedding_backends().unwrap().is_empty(),
            "a rejected registration must not leave anything behind"
        );
    }

    #[test]
    fn zero_dimensions_rejected_via_global_api() {
        run_global_registry_child("zero_dimensions_rejected_via_global_api_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by zero_dimensions_rejected_via_global_api"]
    fn zero_dimensions_rejected_via_global_api_child() {
        if !in_global_registry_child() {
            return;
        }
        let _guard = EmbeddingRegistryGuard::acquire();
        let result = register_embedding_backend(Arc::new(MockEmbeddingBackend {
            name: "mock-zero".to_string(),
            dimensions: 0,
        }));
        assert!(matches!(result, Err(XbergError::Validation { .. })));
        assert!(
            list_embedding_backends().unwrap().is_empty(),
            "a rejected registration must not leave anything behind"
        );
    }

    #[tokio::test]
    async fn mock_backend_returns_expected_shape() {
        let backend = MockEmbeddingBackend {
            name: "local".to_string(),
            dimensions: 5,
        };
        let vectors = backend
            .embed(vec!["one".into(), "two".into(), "three".into()])
            .await
            .unwrap();
        assert_eq!(vectors.len(), 3);
        assert!(vectors.iter().all(|v| v.len() == 5));
    }

    #[test]
    fn register_list_clear_list_roundtrip() {
        run_global_registry_child("register_list_clear_list_roundtrip_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by register_list_clear_list_roundtrip"]
    fn register_list_clear_list_roundtrip_child() {
        if !in_global_registry_child() {
            return;
        }
        let _guard = EmbeddingRegistryGuard::acquire();
        let name = "mock-clear".to_string();
        register_embedding_backend(Arc::new(MockEmbeddingBackend {
            name: name.clone(),
            dimensions: 128,
        }))
        .unwrap();

        assert_eq!(list_embedding_backends().unwrap(), vec![name]);

        clear_embedding_backends().unwrap();
        assert!(list_embedding_backends().unwrap().is_empty());
    }
}
