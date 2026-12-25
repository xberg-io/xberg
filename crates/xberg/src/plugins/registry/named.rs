//! The lifecycle policy every plugin registry applies.
//!
//! All registries key plugins by name. Registering a name in use is an error, `replace` is the
//! way to swap a plugin, and a shutdown of the whole registry reaches every plugin.
//!
//! The `*_gated` and `*_unlocked` functions are for the module-level API on a shared registry:
//! they call `initialize()` and `shutdown()` outside the registry lock, so a plugin may use the
//! registry from either.

use crate::{Result, XbergError};
use parking_lot::RecursiveRwLock as RwLock;

/// A registry of plugins keyed by name.
pub(crate) trait NamedRegistry {
    /// A plugin as the registry holds it.
    type Entry: Clone;

    /// How messages name the plugin kind.
    const KIND: &'static str;

    fn entry_name(entry: &Self::Entry) -> String;

    fn initialize_entry(entry: &Self::Entry) -> Result<()>;

    fn shutdown_entry(entry: &Self::Entry) -> Result<()>;

    fn same_instance(left: &Self::Entry, right: &Self::Entry) -> bool;

    /// Check an initialized plugin before the registry takes it.
    fn probe_entry(_name: &str, _entry: &mut Self::Entry) -> Result<()> {
        Ok(())
    }

    /// The error a shutdown of the whole registry returns for the plugin `name`.
    fn shutdown_error(_name: &str, error: XbergError) -> XbergError {
        error
    }

    fn entry(&self, name: &str) -> Option<&Self::Entry>;

    fn contains_name(&self, name: &str) -> bool {
        self.entry(name).is_some()
    }

    /// Add an initialized entry under its name, which is free.
    fn insert_entry(&mut self, entry: Self::Entry);

    /// The registered name that unregistering `name` removes.
    fn removal_name(&self, name: &str) -> String {
        name.to_string()
    }

    /// Remove the entry under `name` without shutting it down.
    fn take_entry(&mut self, name: &str) -> Option<Self::Entry>;

    fn entry_names(&self) -> Vec<String>;
}

/// Add `entry` under a free name.
pub(super) fn register<R: NamedRegistry>(registry: &mut R, mut entry: R::Entry) -> Result<()> {
    let name = R::entry_name(&entry);
    check_new_name(registry, &name)?;
    start::<R>(&name, &mut entry, false)?;
    registry.insert_entry(entry);
    Ok(())
}

/// Put `entry` under its name, then shut down the plugin it displaces.
///
/// Returns whether a plugin was displaced. A failed initialization or probe leaves the
/// registered plugin in place.
pub(super) fn replace<R: NamedRegistry>(registry: &mut R, mut entry: R::Entry) -> Result<bool> {
    let name = R::entry_name(&entry);
    super::validate_plugin_name(&name)?;
    let held = is_held(registry, &name, &entry);
    start::<R>(&name, &mut entry, held)?;
    let previous = swap(registry, &name, entry.clone());
    finish_replace::<R>(previous, &entry)
}

/// Remove `name`, if registered, and shut its plugin down.
pub(super) fn remove<R: NamedRegistry>(registry: &mut R, name: &str) -> Result<()> {
    let name = &registry.removal_name(name);
    match registry.take_entry(name) {
        Some(entry) => stop::<R>(name, &entry),
        None => Ok(()),
    }
}

/// Remove every plugin and shut each one down, returning the first error.
pub(super) fn shutdown_all<R: NamedRegistry>(registry: &mut R) -> Result<()> {
    let entries = drain(registry);
    stop_each::<R>(entries)
}

/// [`register`] on a shared registry.
pub(crate) fn register_unlocked<R: NamedRegistry>(registry: &RwLock<R>, entry: R::Entry) -> Result<()> {
    register_gated(registry, entry, |commit| commit())
}

/// [`register_unlocked`] with `gate` running around the change of the registry.
pub(crate) fn register_gated<R: NamedRegistry>(
    registry: &RwLock<R>,
    mut entry: R::Entry,
    gate: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
) -> Result<()> {
    let name = R::entry_name(&entry);
    check_new_name(&*registry.read(), &name)?;
    start::<R>(&name, &mut entry, false)?;

    // Another caller can take the name between the check above and this change. ~keep
    let mut held = false;
    let result = gate(&mut || {
        let mut registry = registry.write();
        held = is_held(&*registry, &name, &entry);
        check_new_name(&*registry, &name)?;
        registry.insert_entry(entry.clone());
        Ok(())
    });
    if result.is_err() && !held {
        stop_rejected::<R>(&name, &entry);
    }
    result
}

/// [`replace`] on a shared registry.
pub(crate) fn replace_unlocked<R: NamedRegistry>(registry: &RwLock<R>, entry: R::Entry) -> Result<bool> {
    replace_gated(registry, entry, |commit| commit())
}

/// [`replace_unlocked`] with `gate` running around the change of the registry.
pub(crate) fn replace_gated<R: NamedRegistry>(
    registry: &RwLock<R>,
    mut entry: R::Entry,
    gate: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
) -> Result<bool> {
    let name = R::entry_name(&entry);
    super::validate_plugin_name(&name)?;
    let held = is_held(&*registry.read(), &name, &entry);
    start::<R>(&name, &mut entry, held)?;

    let mut previous = None;
    let result = gate(&mut || {
        previous = swap(&mut *registry.write(), &name, entry.clone());
        Ok(())
    });
    if let Err(error) = result {
        if !held {
            stop_rejected::<R>(&name, &entry);
        }
        return Err(error);
    }
    finish_replace::<R>(previous, &entry)
}

/// [`remove`] on a shared registry.
pub(crate) fn unregister_unlocked<R: NamedRegistry>(registry: &RwLock<R>, name: &str) -> Result<()> {
    unregister_gated(registry, name, |commit| commit())
}

/// [`unregister_unlocked`] with `gate` running around the change of the registry.
pub(crate) fn unregister_gated<R: NamedRegistry>(
    registry: &RwLock<R>,
    name: &str,
    gate: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
) -> Result<()> {
    let mut taken = None;
    gate(&mut || {
        let mut registry = registry.write();
        let registered = registry.removal_name(name);
        taken = registry.take_entry(&registered);
        Ok(())
    })?;
    match taken {
        Some(entry) => stop::<R>(name, &entry),
        None => Ok(()),
    }
}

/// [`shutdown_all`] on a shared registry.
pub(crate) fn clear_unlocked<R: NamedRegistry>(registry: &RwLock<R>) -> Result<()> {
    clear_gated(registry, |commit| commit())
}

/// [`clear_unlocked`] with `gate` running around the change of the registry.
pub(crate) fn clear_gated<R: NamedRegistry>(
    registry: &RwLock<R>,
    gate: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<()>,
) -> Result<()> {
    let mut taken = Vec::new();
    gate(&mut || {
        taken = drain(&mut *registry.write());
        Ok(())
    })?;
    stop_each::<R>(taken)
}

/// Put an initialized `entry` under `name`, returning the entry it displaces.
fn swap<R: NamedRegistry>(registry: &mut R, name: &str, entry: R::Entry) -> Option<R::Entry> {
    let previous = registry.take_entry(name);
    registry.insert_entry(entry);
    previous
}

/// Shut down the entry that `entry` displaced.
fn finish_replace<R: NamedRegistry>(previous: Option<R::Entry>, entry: &R::Entry) -> Result<bool> {
    let Some(previous) = previous else {
        return Ok(false);
    };
    // Replacing a plugin with itself must not shut down the instance that stays registered.
    if !R::same_instance(&previous, entry) {
        R::shutdown_entry(&previous)?;
    }
    Ok(true)
}

fn check_new_name<R: NamedRegistry>(registry: &R, name: &str) -> Result<()> {
    super::validate_plugin_name(name)?;
    if registry.contains_name(name) {
        return Err(XbergError::Plugin {
            message: format!("{} '{name}' is already registered", R::KIND),
            plugin_name: name.to_string(),
        });
    }
    Ok(())
}

fn is_held<R: NamedRegistry>(registry: &R, name: &str, entry: &R::Entry) -> bool {
    registry.entry(name).is_some_and(|held| R::same_instance(held, entry))
}

/// Initialize and probe `entry`. A plugin whose probe fails is shut down again, unless the
/// registry already holds it.
fn start<R: NamedRegistry>(name: &str, entry: &mut R::Entry, held: bool) -> Result<()> {
    if let Err(error) = R::initialize_entry(entry) {
        tracing::error!(kind = R::KIND, plugin = %name, error = %error, "Plugin initialization failed");
        return Err(error);
    }
    if let Err(error) = R::probe_entry(name, entry) {
        if !held {
            stop_rejected::<R>(name, entry);
        }
        return Err(error);
    }
    Ok(())
}

fn stop<R: NamedRegistry>(name: &str, entry: &R::Entry) -> Result<()> {
    R::shutdown_entry(entry).inspect_err(|error| {
        tracing::warn!(kind = R::KIND, plugin = %name, error = %error, "Plugin shutdown failed");
    })
}

fn stop_rejected<R: NamedRegistry>(name: &str, entry: &R::Entry) {
    if let Err(error) = R::shutdown_entry(entry) {
        tracing::warn!(
            kind = R::KIND,
            plugin = %name,
            error = %error,
            "Shutdown of a rejected plugin failed (returning the rejection)",
        );
    }
}

fn drain<R: NamedRegistry>(registry: &mut R) -> Vec<(String, R::Entry)> {
    let mut names = registry.entry_names();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(|name| registry.take_entry(&name).map(|entry| (name, entry)))
        .collect()
}

fn stop_each<R: NamedRegistry>(entries: Vec<(String, R::Entry)>) -> Result<()> {
    let mut first_error = None;
    for (name, entry) in entries {
        if let Err(error) = R::shutdown_entry(&entry) {
            if first_error.is_none() {
                first_error = Some(R::shutdown_error(&name, error));
            } else {
                tracing::warn!(
                    kind = R::KIND,
                    plugin = %name,
                    error = %error,
                    "Plugin shutdown failed (already returning an earlier error)",
                );
            }
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use crate::core::config::{ExtractInput, ExtractionConfig, OcrConfig};
    use crate::plugins::registry::test_support::{
        EmbeddingRegistryGuard, PostProcessorRegistryGuard, RendererRegistryGuard, RerankerRegistryGuard,
        TokenizerRegistryGuard,
    };
    use crate::plugins::registry::{EmbeddingBackendRegistry, RerankerBackendRegistry, TokenizerBackendRegistry};
    use crate::plugins::{
        DocumentExtractor, EmbeddingBackend, OcrBackend, OcrBackendType, Plugin, PostProcessor, ProcessingStage,
        Renderer, RerankerBackend, TokenizerBackend, Validator,
    };
    use crate::types::ExtractedDocument;
    use crate::{Result, XbergError};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct Mock {
        name: &'static str,
        fails_to_initialize: bool,
        fails_to_shut_down: bool,
        shutdowns: AtomicUsize,
    }

    impl Mock {
        fn build(name: &'static str, fails_to_initialize: bool, fails_to_shut_down: bool) -> Arc<Self> {
            Arc::new(Self {
                name,
                fails_to_initialize,
                fails_to_shut_down,
                shutdowns: AtomicUsize::new(0),
            })
        }

        fn shared(name: &'static str) -> Arc<Self> {
            Self::build(name, false, false)
        }

        fn shutdowns(&self) -> usize {
            self.shutdowns.load(Ordering::SeqCst)
        }
    }

    impl Plugin for Mock {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            if self.fails_to_initialize {
                return Err(XbergError::Other("initialize failed".to_string()));
            }
            Ok(())
        }
        fn shutdown(&self) -> Result<()> {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            if self.fails_to_shut_down {
                return Err(XbergError::Other(format!("shutdown failed: {}", self.name)));
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl EmbeddingBackend for Mock {
        fn dimensions(&self) -> usize {
            4
        }

        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.0; 4]).collect())
        }
    }

    #[async_trait::async_trait]
    impl RerankerBackend for Mock {
        async fn rerank(&self, _query: String, documents: Vec<String>) -> Result<Vec<f32>> {
            Ok(documents.iter().map(|_| 0.5_f32).collect())
        }
    }

    impl TokenizerBackend for Mock {
        fn count_tokens(&self, _text: &str) -> usize {
            1
        }
    }

    macro_rules! shared_suite {
        ($module:ident, $registry:ty, $kind:literal) => {
            mod $module {
                use super::*;

                fn holds(registry: &$registry, name: &str, plugin: &Arc<Mock>) -> bool {
                    let held = registry.get(name).expect("a plugin is registered");
                    std::ptr::addr_eq(Arc::as_ptr(&held), Arc::as_ptr(plugin))
                }

                #[test]
                fn a_duplicate_name_is_rejected() {
                    let mut registry = <$registry>::new();
                    let first = Mock::shared("dup");
                    registry.register(first.clone()).unwrap();

                    let error = registry.register(Mock::shared("dup")).unwrap_err();

                    assert!(
                        matches!(
                            &error,
                            XbergError::Plugin { message, plugin_name }
                                if message == concat!($kind, " 'dup' is already registered") && plugin_name == "dup"
                        ),
                        "{error}"
                    );
                    assert!(holds(&registry, "dup", &first));
                    assert_eq!(first.shutdowns(), 0);
                }

                #[test]
                fn replace_shuts_down_only_the_displaced_plugin() {
                    let mut registry = <$registry>::new();
                    let first = Mock::shared("swap");
                    let second = Mock::shared("swap");

                    assert!(!registry.replace(first.clone()).unwrap());
                    assert!(registry.replace(second.clone()).unwrap());
                    assert!(registry.replace(second.clone()).unwrap());

                    assert!(holds(&registry, "swap", &second));
                    assert_eq!(first.shutdowns(), 1);
                    assert_eq!(second.shutdowns(), 0);
                }

                #[test]
                fn a_failed_replacement_keeps_the_registered_plugin() {
                    let mut registry = <$registry>::new();
                    let first = Mock::shared("kept");
                    registry.register(first.clone()).unwrap();

                    assert!(registry.replace(Mock::build("kept", true, false)).is_err());

                    assert!(holds(&registry, "kept", &first));
                    assert_eq!(first.shutdowns(), 0);
                }

                #[test]
                fn a_failing_displaced_shutdown_leaves_the_replacement_registered() {
                    let mut registry = <$registry>::new();
                    let first = Mock::build("swap", false, true);
                    let second = Mock::shared("swap");
                    registry.register(first.clone()).unwrap();

                    let error = registry.replace(second.clone()).unwrap_err();

                    assert!(error.to_string().contains("shutdown failed: swap"), "{error}");
                    assert!(holds(&registry, "swap", &second));
                    assert_eq!([first.shutdowns(), second.shutdowns()], [1, 0]);
                }

                #[test]
                fn shutdown_all_continues_past_a_failing_plugin() {
                    let mut registry = <$registry>::new();
                    let failing = Mock::build("a-failing", false, true);
                    let second = Mock::build("b-failing", false, true);
                    let third = Mock::shared("c-sound");
                    registry.register(failing.clone()).unwrap();
                    registry.register(second.clone()).unwrap();
                    registry.register(third.clone()).unwrap();

                    let error = registry.shutdown_all().unwrap_err();

                    assert!(error.to_string().contains("shutdown failed: a-failing"), "{error}");
                    assert_eq!(
                        [failing.shutdowns(), second.shutdowns(), third.shutdowns()],
                        [1, 1, 1]
                    );
                    assert_eq!(registry.list(), Vec::<String>::new());
                }
            }
        };
    }

    shared_suite!(embedding, EmbeddingBackendRegistry, "Embedding backend");
    shared_suite!(reranker, RerankerBackendRegistry, "Reranker backend");
    shared_suite!(tokenizer, TokenizerBackendRegistry, "Tokenizer backend");

    /// A plugin of every kind that reads its registry from `initialize()` and `shutdown()`.
    struct Reentrant {
        name: &'static str,
        list: fn() -> Result<Vec<String>>,
        shutdowns: AtomicUsize,
    }

    impl Plugin for Reentrant {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> Result<()> {
            (self.list)().map(|_| ())
        }
        fn shutdown(&self) -> Result<()> {
            self.shutdowns.fetch_add(1, Ordering::SeqCst);
            (self.list)().map(|_| ())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for Reentrant {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }
        fn supports_language(&self, _: &str) -> bool {
            false
        }
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    #[async_trait::async_trait]
    impl DocumentExtractor for Reentrant {
        async fn extract(&self, _: ExtractInput, _: &ExtractionConfig) -> Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }
        fn supported_mime_types(&self) -> &[&str] {
            &["application/x-reentrancy-probe"]
        }
    }

    #[async_trait::async_trait]
    impl PostProcessor for Reentrant {
        async fn process(&self, _: &mut ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }
        fn processing_stage(&self) -> ProcessingStage {
            ProcessingStage::Late
        }
        fn should_process(&self, _: &ExtractedDocument, _: &ExtractionConfig) -> bool {
            false
        }
    }

    #[async_trait::async_trait]
    impl Validator for Reentrant {
        async fn validate(&self, _: &ExtractedDocument, _: &ExtractionConfig) -> Result<()> {
            Ok(())
        }
    }

    impl Renderer for Reentrant {}

    #[async_trait::async_trait]
    impl EmbeddingBackend for Reentrant {
        fn dimensions(&self) -> usize {
            4
        }
        async fn embed(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| vec![0.0; 4]).collect())
        }
    }

    #[async_trait::async_trait]
    impl RerankerBackend for Reentrant {
        async fn rerank(&self, _: String, documents: Vec<String>) -> Result<Vec<f32>> {
            Ok(documents.iter().map(|_| 0.5_f32).collect())
        }
    }

    impl TokenizerBackend for Reentrant {
        fn count_tokens(&self, _: &str) -> usize {
            1
        }
    }

    /// Run `call` until the post-processor registry is free, returning how often it was busy.
    fn retry_busy(mut call: impl FnMut() -> Result<()>) -> usize {
        for busy in 0..500 {
            match call() {
                Err(XbergError::RegistryBusy { .. }) => std::thread::sleep(Duration::from_millis(20)),
                other => {
                    other.expect("the lifecycle call succeeds");
                    return busy;
                }
            }
        }
        panic!("the registry stayed busy");
    }

    /// Register, reject a duplicate, replace and unregister through the module-level functions.
    ///
    /// The calls run on their own thread, so a deadlock fails the test instead of hanging it.
    fn assert_module_lifecycle(
        kind: &'static str,
        name: &'static str,
        list: fn() -> Result<Vec<String>>,
        register: fn(Arc<Reentrant>) -> Result<()>,
        replace: fn(Arc<Reentrant>) -> Result<bool>,
        unregister: fn(&str) -> Result<()>,
    ) {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let plugin = || {
                Arc::new(Reentrant {
                    name,
                    list,
                    shutdowns: AtomicUsize::new(0),
                })
            };
            let (first, second) = (plugin(), plugin());

            let register_busy = retry_busy(|| register(first.clone()));
            let duplicate = register(second.clone()).expect_err("a duplicate name is rejected");
            let replace_busy = retry_busy(|| replace(second.clone()).map(|replaced| assert!(replaced)));
            retry_busy(|| unregister(name));

            let shutdowns = [
                first.shutdowns.load(Ordering::SeqCst) - register_busy,
                second.shutdowns.load(Ordering::SeqCst) - replace_busy,
            ];
            let listed = list().expect("list").iter().any(|listed| listed == name);
            sender.send((duplicate.to_string(), shutdowns, listed)).expect("report");
        });

        let (duplicate, shutdowns, listed) = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("a lifecycle call deadlocked or failed");

        let expected = XbergError::Plugin {
            message: format!("{kind} '{name}' is already registered"),
            plugin_name: name.to_string(),
        };
        assert_eq!(duplicate, expected.to_string());
        assert_eq!(shutdowns, [1, 1]);
        assert!(!listed);
    }

    #[test]
    #[serial_test::serial]
    fn ocr_backend_functions_allow_a_plugin_to_use_the_registry() {
        assert_module_lifecycle(
            "OCR backend",
            "reentrancy-ocr",
            crate::plugins::list_ocr_backends,
            |plugin| crate::plugins::register_ocr_backend(plugin),
            |plugin| crate::plugins::replace_ocr_backend(plugin),
            crate::plugins::unregister_ocr_backend,
        );
    }

    #[test]
    #[serial_test::serial]
    fn document_extractor_functions_allow_a_plugin_to_use_the_registry() {
        assert_module_lifecycle(
            "Document extractor",
            "reentrancy-extractor",
            crate::plugins::list_document_extractors,
            |plugin| crate::plugins::register_document_extractor(plugin),
            |plugin| crate::plugins::replace_document_extractor(plugin),
            crate::plugins::unregister_document_extractor,
        );
    }

    #[test]
    fn post_processor_functions_allow_a_plugin_to_use_the_registry() {
        let _guard = PostProcessorRegistryGuard::acquire();
        assert_module_lifecycle(
            "Post-processor",
            "reentrancy-post-processor",
            crate::plugins::list_post_processors,
            |plugin| crate::plugins::register_post_processor(plugin),
            |plugin| crate::plugins::replace_post_processor(plugin),
            crate::plugins::unregister_post_processor,
        );
    }

    #[test]
    #[serial_test::serial]
    fn validator_functions_allow_a_plugin_to_use_the_registry() {
        assert_module_lifecycle(
            "Validator",
            "reentrancy-validator",
            crate::plugins::list_validators,
            |plugin| crate::plugins::register_validator(plugin),
            |plugin| crate::plugins::replace_validator(plugin),
            crate::plugins::unregister_validator,
        );
    }

    #[test]
    fn renderer_functions_allow_a_plugin_to_use_the_registry() {
        let _guard = RendererRegistryGuard::acquire();
        assert_module_lifecycle(
            "Renderer",
            "reentrancy-renderer",
            crate::plugins::list_renderers,
            |plugin| crate::plugins::register_renderer(plugin),
            |plugin| crate::plugins::replace_renderer(plugin),
            crate::plugins::unregister_renderer,
        );
    }

    #[test]
    fn embedding_backend_functions_allow_a_plugin_to_use_the_registry() {
        let _guard = EmbeddingRegistryGuard::acquire();
        assert_module_lifecycle(
            "Embedding backend",
            "reentrancy-embedding",
            crate::plugins::list_embedding_backends,
            |plugin| crate::plugins::register_embedding_backend(plugin),
            |plugin| crate::plugins::replace_embedding_backend(plugin),
            crate::plugins::unregister_embedding_backend,
        );
    }

    #[test]
    fn reranker_backend_functions_allow_a_plugin_to_use_the_registry() {
        let _guard = RerankerRegistryGuard::acquire();
        assert_module_lifecycle(
            "Reranker backend",
            "reentrancy-reranker",
            crate::plugins::list_reranker_backends,
            |plugin| crate::plugins::register_reranker_backend(plugin),
            |plugin| crate::plugins::replace_reranker_backend(plugin),
            crate::plugins::unregister_reranker_backend,
        );
    }

    #[test]
    fn tokenizer_backend_functions_allow_a_plugin_to_use_the_registry() {
        let _guard = TokenizerRegistryGuard::acquire();
        assert_module_lifecycle(
            "Tokenizer backend",
            "reentrancy-tokenizer",
            crate::plugins::list_tokenizer_backends,
            |plugin| crate::plugins::register_tokenizer_backend(plugin),
            |plugin| crate::plugins::replace_tokenizer_backend(plugin),
            crate::plugins::unregister_tokenizer_backend,
        );
    }

    const CHILD_ROOT: &str = "XBERG_NAMED_REGISTRY_CHILD";

    /// Run the ignored test `child` in its own process, where no registry has been used yet.
    fn run_isolated(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        crate::utils::test_support::run_child_test(&format!("{module}::{child}"), CHILD_ROOT, child, |_| {});
    }

    fn in_child() -> bool {
        crate::utils::test_support::child_test_root(CHILD_ROOT).is_some()
    }

    fn reentrant(name: &'static str, list: fn() -> Result<Vec<String>>) -> Arc<Reentrant> {
        Arc::new(Reentrant {
            name,
            list,
            shutdowns: AtomicUsize::new(0),
        })
    }

    fn duplicate_message(kind: &str, name: &str) -> String {
        XbergError::Plugin {
            message: format!("{kind} '{name}' is already registered"),
            plugin_name: name.to_string(),
        }
        .to_string()
    }

    #[test]
    fn built_in_names_are_taken_before_the_first_extraction() {
        run_isolated("built_in_names_are_taken_before_the_first_extraction_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by built_in_names_are_taken_before_the_first_extraction"]
    fn built_in_names_are_taken_before_the_first_extraction_child() {
        if !in_child() {
            return;
        }
        let extractor = |name| reentrant(name, crate::plugins::list_document_extractors);

        let error = crate::plugins::register_document_extractor(extractor("plain-text-extractor"))
            .expect_err("a built-in extractor name is taken");
        assert_eq!(
            error.to_string(),
            duplicate_message("Document extractor", "plain-text-extractor")
        );

        #[cfg(feature = "quality")]
        {
            let processor = reentrant("quality-processing", crate::plugins::list_post_processors);
            let error = crate::plugins::register_post_processor(processor)
                .expect_err("a built-in post-processor name is taken");
            assert_eq!(
                error.to_string(),
                duplicate_message("Post-processor", "quality-processing")
            );
        }
    }

    #[test]
    fn an_unregistered_built_in_extractor_name_is_free() {
        run_isolated("an_unregistered_built_in_extractor_name_is_free_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by an_unregistered_built_in_extractor_name_is_free"]
    fn an_unregistered_built_in_extractor_name_is_free_child() {
        if !in_child() {
            return;
        }
        let name = "plain-text-extractor";

        crate::plugins::unregister_document_extractor(name).expect("unregister the built-in");

        crate::plugins::register_document_extractor(reentrant(name, crate::plugins::list_document_extractors))
            .expect("the name is free");
    }

    #[test]
    fn clear_functions_allow_a_plugin_to_use_the_registry() {
        run_isolated("clear_functions_allow_a_plugin_to_use_the_registry_child");
    }

    #[test]
    #[ignore = "run in an isolated subprocess by clear_functions_allow_a_plugin_to_use_the_registry"]
    fn clear_functions_allow_a_plugin_to_use_the_registry_child() {
        if !in_child() {
            return;
        }
        // On its own thread, so a deadlock fails the test instead of hanging it. ~keep
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let processor = reentrant("cleared-post-processor", crate::plugins::list_post_processors);
            let validator = reentrant("cleared-validator", crate::plugins::list_validators);
            crate::plugins::register_post_processor(processor.clone()).expect("register the processor");
            crate::plugins::register_validator(validator.clone()).expect("register the validator");

            crate::plugins::clear_post_processors().expect("clear the post-processors");
            crate::plugins::clear_validators().expect("clear the validators");

            let shutdowns = [processor, validator].map(|plugin| plugin.shutdowns.load(Ordering::SeqCst));
            sender.send(shutdowns).expect("report");
        });

        let shutdowns = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("a clear call deadlocked or failed");

        assert_eq!(shutdowns, [1, 1]);
    }
}
