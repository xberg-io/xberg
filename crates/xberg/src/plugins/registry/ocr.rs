//! OCR backend registry.

use super::named::{self, NamedRegistry};
use crate::Result;
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
use crate::XbergError;
use crate::plugins::OcrBackend;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

pub(crate) const TESSERACT: &str = "tesseract";
pub(crate) const PADDLE_OCR: &str = "paddle-ocr";
/// The second accepted spelling of [`PADDLE_OCR`].
pub(crate) const PADDLE_OCR_ALIAS: &str = "paddleocr";
pub(crate) const SCEPTRE: &str = "sceptre";
pub(crate) const VLM: &str = "vlm";
pub(crate) const CANDLE_TROCR: &str = "candle-trocr";
pub(crate) const CANDLE_PADDLEOCR_VL: &str = "candle-paddleocr-vl";
pub(crate) const CANDLE_GLM_OCR: &str = "candle-glm-ocr";
pub(crate) const CANDLE_DEEPSEEK_OCR: &str = "candle-deepseek-ocr";

/// Whether `name` is any accepted spelling of the backend `constant` names.
pub(crate) fn backend_is(name: &str, constant: &str) -> bool {
    name.eq_ignore_ascii_case(constant) || (constant == PADDLE_OCR && name.eq_ignore_ascii_case(PADDLE_OCR_ALIAS))
}

/// The canonical spelling of a built-in backend's name, or `None` for any other name.
pub(crate) fn canonical_builtin_name(name: &str) -> Option<&'static str> {
    [
        TESSERACT,
        PADDLE_OCR,
        SCEPTRE,
        VLM,
        CANDLE_TROCR,
        CANDLE_PADDLEOCR_VL,
        CANDLE_GLM_OCR,
        CANDLE_DEEPSEEK_OCR,
    ]
    .into_iter()
    .find(|constant| backend_is(name, constant))
}

/// Whether extraction applies the built-in Tesseract's page profile to `backend`: it is
/// [`TESSERACT`], or a registered backend that declares
/// [`stock_tesseract_profile`](crate::plugins::OcrCapabilities::stock_tesseract_profile).
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn uses_stock_tesseract_profile(plugins: &crate::plugins::set::PluginSet, backend: &str) -> bool {
    backend_is(backend, TESSERACT)
        || declared_capabilities(plugins, backend).is_some_and(|capabilities| capabilities.stock_tesseract_profile)
}

/// For a backend that levels its input, whether PDF validation should require an explicit
/// deskew request before refusing the read. Built-ins honor the fixed-frame hint. A custom
/// backend that declares its own deskew can also act on shared preprocessing, even if it
/// took a built-in name. Undeclared replacements retain their name's legacy default.
#[cfg(feature = "pdf")]
pub(crate) fn raster_deskew_requires_explicit_request(
    plugins: &crate::plugins::set::PluginSet,
    backend: &str,
) -> Option<bool> {
    let registry = plugins.ocr();
    let registered = {
        let registry = registry.read();
        registry.resolve_key(backend).and_then(|key| {
            Some((
                Arc::clone(registry.backends.get(key)?),
                registry.builtin_names.contains(key),
            ))
        })
    };
    if let Some((instance, builtin)) = registered
        && instance.capabilities().deskews_raster
    {
        return Some(builtin);
    }
    (backend_is(backend, PADDLE_OCR) || backend_is(backend, SCEPTRE)).then_some(true)
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
fn declared_capabilities(
    plugins: &crate::plugins::set::PluginSet,
    backend: &str,
) -> Option<crate::plugins::OcrCapabilities> {
    let registry = plugins.ocr();
    let instance = registry.read().resolve(backend).map(Arc::clone);
    instance.map(|instance| instance.capabilities())
}

/// Resolves a caller-supplied backend name to its registered spelling.
///
/// Public capability queries and internal dispatch must agree on what `"PaddleOCR"`
/// means; two copies of this mapping would let them drift, so both go through here.
/// Ungated on purpose — `OcrBackendRegistry::get` is gated behind the OCR features
/// while the public `ocr_backend_supports_language` is not. ~keep
pub(crate) fn canonical_ocr_backend_name(name: &str) -> String {
    let normalized = name.to_ascii_lowercase();
    match normalized.as_str() {
        PADDLE_OCR_ALIAS => PADDLE_OCR.to_string(),
        _ => normalized,
    }
}

/// Whether `backend` answers in Markdown, which it parses into structure only when its config's
/// `output_format` is Markdown: the VLM backend and the candle backends (#3474, #3493).
#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub(crate) fn ocr_backend_answers_in_markdown(backend: &str) -> bool {
    matches!(
        canonical_ocr_backend_name(backend).as_str(),
        VLM | CANDLE_GLM_OCR | CANDLE_PADDLEOCR_VL | CANDLE_DEEPSEEK_OCR
    )
}

pub(crate) fn builtin_ocr_backend_names() -> Vec<&'static str> {
    let mut names = vec![
        #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
        TESSERACT,
        #[cfg(paddle_ocr)]
        PADDLE_OCR,
        #[cfg(all(sceptre_ocr, not(target_arch = "wasm32")))]
        SCEPTRE,
        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        VLM,
        #[cfg(feature = "candle-trocr")]
        CANDLE_TROCR,
        #[cfg(feature = "candle-paddleocr-vl")]
        CANDLE_PADDLEOCR_VL,
        #[cfg(feature = "candle-glm-ocr")]
        CANDLE_GLM_OCR,
        #[cfg(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))]
        CANDLE_DEEPSEEK_OCR,
    ];
    names.sort_unstable();
    names
}

/// Registry for OCR backend plugins.
///
/// Manages OCR backends with backend type and language-based selection.
///
/// # Thread Safety
///
/// The registry is thread-safe and can be accessed concurrently from multiple threads.
///
/// # Example
///
/// ```rust,no_run
/// use xberg::plugins::registry::OcrBackendRegistry;
/// use std::sync::Arc;
///
/// let registry = OcrBackendRegistry::new();
/// // Register OCR backends
/// // registry.register(Arc::new(TesseractBackend::new()));
/// ```
#[cfg_attr(alef, alef(skip))]
pub struct OcrBackendRegistry {
    pub(super) backends: BTreeMap<String, Arc<dyn OcrBackend>>,
    /// Names held by a backend that [`register_defaults`](Self::register_defaults) added. A
    /// backend registered through the public API under such a name clears its mark.
    builtin_names: HashSet<String>,
    /// Counts the changes a caller made: a public backend added, or any backend removed.
    generation: u64,
    /// Set by [`PluginSet::with_cached_ocr_stand_in`](crate::plugins::set::PluginSet), whose cache
    /// identity describes the stand-in, so that it does not turn caching off.
    /// The stand-in is not marked built-in: under a name such as `tesseract` that would also make
    /// [`reaches_builtin`](Self::reaches_builtin) treat it as this crate's backend.
    #[cfg(test)]
    pub(crate) identified_for_test: bool,
    #[cfg(ocr_native)]
    builtin_tesseract: Option<std::sync::Weak<crate::ocr::tesseract_backend::TesseractBackend>>,
    #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    builtin_paddle: Option<std::sync::Weak<dyn OcrBackend>>,
}

#[cfg(all(test, sceptre_ocr, not(target_arch = "wasm32")))]
mod sceptre_tests {
    use std::sync::Arc;

    use super::OcrBackendRegistry;

    #[test]
    fn registry_registers_sceptre_without_loading_models() {
        let registry = OcrBackendRegistry::new();
        let backend = registry.get("sceptre").expect("Sceptre backend should be registered");
        let uppercase = registry
            .get("SCEPTRE")
            .expect("validated built-in backend names should be case-insensitive");

        assert_eq!(backend.backend_type(), crate::plugins::OcrBackendType::Custom);
        assert!(Arc::ptr_eq(&backend, &uppercase));
    }
}

impl OcrBackendRegistry {
    /// Create a new OCR backend registry with default backends.
    ///
    /// Registers the Tesseract backend by default if the "ocr" feature is enabled,
    /// PaddleOCR if the "paddle-ocr" feature is enabled, and Sceptre if the
    /// "sceptre-ocr" feature is enabled.
    ///
    /// If a backend fails to initialize or register it is skipped with a warning,
    /// allowing the process to continue with whichever backends are available.
    #[tracing::instrument(name = "ocr_backend_registry_init")]
    pub fn new() -> Self {
        let mut registry = Self::new_empty();
        registry.register_defaults();
        registry
    }

    /// Register the built-in OCR backends whose names are free in this registry.
    ///
    /// Registers whichever backends the active feature set enables — Tesseract
    /// (`ocr`/`ocr-wasm`), PaddleOCR (`paddle-ocr`), Sceptre (`sceptre-ocr`),
    /// and the VLM backend (`liter-llm`). Each backend is registered independently:
    /// if one fails to initialize it is skipped with a warning so the remaining
    /// backends still register. A built-in whose name is already registered is
    /// neither constructed nor initialized, so the registered backend stays.
    ///
    /// This is invoked by [`OcrBackendRegistry::new`] at construction and reused
    /// by the self-healing initialization path so a registry emptied via
    /// [`clear`](Self::clear) can be re-seeded with the defaults.
    pub fn register_defaults(&mut self) {
        self.register_default_engine_backends();
        self.register_default_candle_backends();
    }

    /// Register the built-in non-Candle backends: Tesseract (native and WASM),
    /// PaddleOCR, Sceptre, and the VLM backend.
    fn register_default_engine_backends(&mut self) {
        #[cfg(feature = "ocr")]
        if self.is_name_free(TESSERACT) {
            use crate::ocr::tesseract_backend::TesseractBackend;
            tracing::info!("Initializing Tesseract OCR backend");
            let backend = Arc::new(TesseractBackend::new());
            match self.register_builtin(backend.clone()) {
                Ok(()) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        self.builtin_tesseract = Some(Arc::downgrade(&backend));
                    }
                }
                Err(error) => tracing::warn!("Failed to register Tesseract backend: {error}"),
            }
            tracing::info!("Tesseract OCR backend registered successfully");
        }

        #[cfg(all(feature = "ocr-wasm", not(feature = "ocr")))]
        if self.is_name_free(TESSERACT) {
            use crate::ocr::tesseract_wasm_backend::TesseractWasmBackend;
            tracing::info!("Initializing Tesseract WASM OCR backend");
            match TesseractWasmBackend::new() {
                Ok(backend) => {
                    self.register_builtin(Arc::new(backend)).unwrap_or_else(|e| {
                        tracing::warn!("Failed to register Tesseract WASM backend: {e}");
                    });
                    tracing::info!("Tesseract WASM OCR backend registered successfully");
                }
                Err(e) => {
                    tracing::warn!("Tesseract WASM OCR backend unavailable: {e}");
                }
            }
        }

        #[cfg(paddle_ocr)]
        if self.is_name_free(PADDLE_OCR) {
            self.register_default_paddle_backend();
        }

        #[cfg(all(sceptre_ocr, not(target_arch = "wasm32")))]
        if self.is_name_free(SCEPTRE) {
            use crate::sceptre_ocr::SceptreOcrBackend;
            tracing::info!("Registering Sceptre OCR backend");
            match SceptreOcrBackend::new() {
                Ok(backend) => {
                    self.register_builtin(Arc::new(backend)).unwrap_or_else(|error| {
                        tracing::warn!("Failed to register Sceptre OCR backend: {error}");
                    });
                }
                Err(error) => tracing::warn!("Failed to initialize Sceptre OCR backend: {error}"),
            }
        }

        #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
        if self.is_name_free(VLM) {
            use crate::llm::vlm_ocr::VlmOcrBackend;
            tracing::info!("Registering VLM OCR backend");
            self.register_builtin(Arc::new(VlmOcrBackend)).unwrap_or_else(|e| {
                tracing::warn!("Failed to register VLM OCR backend: {e}");
            });
        }
    }

    /// Register the built-in Candle-backed backends: TrOCR, PaddleOCR-VL,
    /// GLM-OCR, and DeepSeek-OCR.
    fn register_default_candle_backends(&mut self) {
        #[cfg(feature = "candle-trocr")]
        if self.is_name_free(CANDLE_TROCR) {
            use crate::candle_ocr::TrocrBackend;
            use xberg_candle_ocr::models::TrocrVariant;
            tracing::info!("Initializing TrOCR backend");
            let backend = TrocrBackend::new(TrocrVariant::default());
            self.register_builtin(Arc::new(backend)).unwrap_or_else(|e| {
                tracing::warn!("Failed to register TrOCR backend: {e}");
            });
            tracing::info!("TrOCR backend registered successfully");
        }

        #[cfg(feature = "candle-paddleocr-vl")]
        if self.is_name_free(CANDLE_PADDLEOCR_VL) {
            use crate::candle_ocr::PaddleOcrVlBackend;
            use xberg_candle_ocr::models::PaddleOcrVlTask;
            tracing::info!("Initializing PaddleOCR-VL backend");
            let backend = PaddleOcrVlBackend::new(PaddleOcrVlTask::default());
            self.register_builtin(Arc::new(backend)).unwrap_or_else(|e| {
                tracing::warn!("Failed to register PaddleOCR-VL backend: {e}");
            });
            tracing::info!("PaddleOCR-VL backend registered successfully");
        }

        #[cfg(feature = "candle-glm-ocr")]
        if self.is_name_free(CANDLE_GLM_OCR) {
            use crate::candle_ocr::GlmOcrBackend;
            use crate::candle_ocr::glm_ocr_backend::LayoutMode;
            use xberg_candle_ocr::models::glm_ocr::GlmOcrTask;
            tracing::info!("Initializing GLM-OCR backend");
            let backend = GlmOcrBackend::new(GlmOcrTask::default(), LayoutMode::default());
            self.register_builtin(Arc::new(backend)).unwrap_or_else(|e| {
                tracing::warn!("Failed to register GLM-OCR backend: {e}");
            });
            tracing::info!("GLM-OCR backend registered successfully");
        }

        #[cfg(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))]
        if self.is_name_free(CANDLE_DEEPSEEK_OCR) {
            use crate::candle_ocr::DeepseekOcrBackend;
            tracing::info!("Initializing DeepSeek-OCR backend");
            let backend = DeepseekOcrBackend::new();
            self.register_builtin(Arc::new(backend)).unwrap_or_else(|e| {
                tracing::warn!("Failed to register DeepSeek-OCR backend: {e}");
            });
            tracing::info!("DeepSeek-OCR backend registered successfully");
        }
    }

    /// True when no backend holds `name`, so a built-in may take it.
    #[cfg(any(
        feature = "ocr",
        feature = "ocr-wasm",
        paddle_ocr,
        all(sceptre_ocr, not(target_arch = "wasm32")),
        all(feature = "liter-llm", not(target_arch = "wasm32")),
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        feature = "candle-glm-ocr",
        all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32"))
    ))]
    fn is_name_free(&self, name: &str) -> bool {
        !self.backends.contains_key(name)
    }

    /// Register a built-in backend, marked so that it does not count as custom.
    #[cfg(any(
        feature = "ocr",
        feature = "ocr-wasm",
        paddle_ocr,
        all(sceptre_ocr, not(target_arch = "wasm32")),
        all(feature = "liter-llm", not(target_arch = "wasm32")),
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        feature = "candle-glm-ocr",
        all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32"))
    ))]
    pub(crate) fn register_builtin(&mut self, backend: Arc<dyn OcrBackend>) -> Result<()> {
        let name = backend.name().to_string();
        let generation = self.generation;
        self.register(backend)?;
        // Built-ins are re-seeded during an extraction, so they do not count. ~keep
        self.generation = generation;
        self.builtin_names.insert(name);
        Ok(())
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether a backend registered through the public API is present.
    pub(crate) fn has_custom(&self) -> bool {
        #[cfg(test)]
        if self.identified_for_test {
            return false;
        }
        self.backends.len() > self.builtin_names.len()
    }

    #[cfg(paddle_ocr)]
    fn register_default_paddle_backend(&mut self) {
        use crate::paddle_ocr::PaddleOcrBackend;
        tracing::info!("Initializing PaddleOCR backend");
        match PaddleOcrBackend::new() {
            Ok(backend) => {
                let backend: Arc<dyn OcrBackend> = Arc::new(backend);
                match self.register_builtin(Arc::clone(&backend)) {
                    Ok(()) => {
                        #[cfg(all(feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
                        {
                            self.builtin_paddle = Some(Arc::downgrade(&backend));
                        }
                    }
                    Err(error) => tracing::warn!("Failed to register PaddleOCR backend: {error}"),
                }
                tracing::info!("PaddleOCR backend registered successfully");
            }
            Err(e) => {
                tracing::warn!(
                    "PaddleOCR backend unavailable: {e}. \
                     Check ONNX Runtime availability and model files."
                );
            }
        }
    }

    /// Create a new empty OCR backend registry without default backends.
    ///
    /// This is useful for testing or when you want full control over backend registration.
    pub fn new_empty() -> Self {
        Self {
            backends: BTreeMap::new(),
            builtin_names: HashSet::new(),
            generation: 0,
            #[cfg(test)]
            identified_for_test: false,
            #[cfg(ocr_native)]
            builtin_tesseract: None,
            #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
            builtin_paddle: None,
        }
    }

    /// Whether `name` reaches a backend of this crate: [`resolve`](Self::resolve) picks one that
    /// [`register_defaults`](Self::register_defaults) added, or it picks none and `name` is a
    /// built-in name.
    #[cfg(any(all(feature = "ocr", feature = "tokio-runtime"), pdf_ocr))]
    pub(crate) fn reaches_builtin(&self, name: &str) -> bool {
        self.resolve_key(name).map_or_else(
            || canonical_builtin_name(name).is_some(),
            |key| self.builtin_names.contains(key),
        )
    }

    #[cfg(all(feature = "ocr", any(feature = "pdf", test), not(target_arch = "wasm32")))]
    pub(crate) fn is_builtin_tesseract(&self, backend: &Arc<dyn OcrBackend>) -> bool {
        self.builtin_tesseract_for(backend).is_some()
    }

    #[cfg(ocr_native)]
    pub(crate) fn builtin_tesseract_for(
        &self,
        backend: &Arc<dyn OcrBackend>,
    ) -> Option<Arc<crate::ocr::tesseract_backend::TesseractBackend>> {
        self.builtin_tesseract
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .filter(|builtin| std::ptr::addr_eq(Arc::as_ptr(builtin), Arc::as_ptr(backend)))
    }

    #[cfg(all(paddle_ocr, feature = "ocr", feature = "pdf", not(target_arch = "wasm32")))]
    pub(crate) fn has_builtin_paddle(&self) -> bool {
        self.builtin_paddle
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .zip(self.get(PADDLE_OCR).ok())
            .is_some_and(|(builtin, active)| Arc::ptr_eq(&builtin, &active))
    }

    /// Register an OCR backend.
    ///
    /// # Arguments
    ///
    /// * `backend` - The OCR backend to register
    ///
    /// # Returns
    ///
    /// - `Ok(())` if registration succeeded
    /// - `Err(...)` if a backend with the same name is already registered, or if the name is
    ///   invalid or initialization failed. [`replace`](Self::replace) swaps a registered backend.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # use xberg::plugins::registry::OcrBackendRegistry;
    /// # use std::sync::Arc;
    /// let mut registry = OcrBackendRegistry::new();
    /// // let backend = Arc::new(MyOcrBackend::new());
    /// // registry.register(backend)?;
    /// # Ok::<(), xberg::XbergError>(())
    /// ```
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn register(&mut self, backend: Arc<dyn OcrBackend>) -> Result<()> {
        tracing::Span::current().record("backend_name", backend.name());
        named::register(self, backend)
    }

    /// Register `backend`, shutting down any backend already registered under its name.
    ///
    /// The new backend is validated and initialized before the registry changes, so a failure
    /// leaves the previous backend registered and running. The displaced backend's `shutdown()`
    /// runs after the swap; its error is returned with the new backend already in place.
    ///
    /// Returns `true` when a backend was replaced and `false` when the name was free.
    #[tracing::instrument(skip(self, backend), fields(backend_name))]
    pub fn replace(&mut self, backend: Arc<dyn OcrBackend>) -> Result<bool> {
        tracing::Span::current().record("backend_name", backend.name());
        named::replace(self, backend)
    }

    /// Get an OCR backend by name.
    ///
    /// # Arguments
    ///
    /// * `name` - Backend name
    ///
    /// # Returns
    ///
    /// The backend if found, or an error if not registered.
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    #[tracing::instrument(skip(self), fields(registered_backends = ?self.backends.keys().collect::<Vec<_>>()))]
    pub(crate) fn get(&self, name: &str) -> Result<Arc<dyn OcrBackend>> {
        self.resolve(name).map(Arc::clone).ok_or_else(|| {
            tracing::error!(
                backend = name,
                available = ?self.backends.keys().collect::<Vec<_>>(),
                "OCR backend not found in registry"
            );
            XbergError::Plugin {
                message: format!(
                    "OCR backend '{}' not registered. Available backends: {:?}",
                    name,
                    self.backends.keys().collect::<Vec<_>>()
                ),
                plugin_name: name.to_string(),
            }
        })
    }

    /// The name the backend that [`resolve`](Self::resolve) picks is registered under.
    pub(crate) fn resolve_key(&self, name: &str) -> Option<&str> {
        let resolved = self.resolve(name)?;
        self.backends
            .iter()
            .find(|(_, backend)| Arc::ptr_eq(backend, resolved))
            .map(|(key, _)| key.as_str())
    }

    /// The backend `name` reaches: a backend the caller registered under exactly `name`; else,
    /// for a built-in name, one the caller registered under another accepted spelling, which
    /// stands in for the built-in backend under every spelling; else the entry under `name` or
    /// its canonical spelling.
    pub(crate) fn resolve(&self, name: &str) -> Option<&Arc<dyn OcrBackend>> {
        let exact = self.backends.get(name);
        if exact.is_some() && !self.builtin_names.contains(name) {
            return exact;
        }
        let canonical = canonical_ocr_backend_name(name);
        let stand_in = canonical_builtin_name(name).and_then(|_| {
            self.backends
                .iter()
                .find(|(key, _)| !self.builtin_names.contains(*key) && canonical_ocr_backend_name(key) == canonical)
                .map(|(_, backend)| backend)
        });
        stand_in.or(exact).or_else(|| self.backends.get(&canonical))
    }

    /// Get an OCR backend that supports a specific language.
    ///
    /// Returns the first backend that supports the language.
    ///
    /// # Arguments
    ///
    /// * `language` - Language code (e.g., "eng", "deu")
    ///
    /// # Returns
    ///
    /// The first backend supporting the language, or an error if none found.
    #[cfg(all(test, any(feature = "ocr", feature = "ocr-wasm")))]
    pub(crate) fn get_for_language(&self, language: &str) -> Result<Arc<dyn OcrBackend>> {
        self.backends
            .values()
            .find(|backend| backend.supports_language(language))
            .cloned()
            .ok_or_else(|| XbergError::Plugin {
                message: format!("No OCR backend supports language '{}'", language),
                plugin_name: language.to_string(),
            })
    }

    /// List all registered backend names.
    pub fn list(&self) -> Vec<String> {
        self.backends.keys().cloned().collect()
    }

    pub(crate) fn registered_snapshot(&self) -> Vec<(String, Arc<dyn OcrBackend>)> {
        self.backends
            .iter()
            .map(|(name, backend)| (name.clone(), Arc::clone(backend)))
            .collect()
    }

    /// Remove a backend from the registry.
    ///
    /// Calls `shutdown()` on the removed backend.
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

    /// True when the registry lacks a usable built-in default and should be
    /// re-seeded.
    ///
    /// This is the case when the registry is completely empty, or — when a
    /// Tesseract built-in is compiled in — when the built-in default backend
    /// (`tesseract`, the fallback dispatch target) is absent. The latter can
    /// happen after [`clear`](Self::clear) followed by registering a *different*
    /// backend: the registry is non-empty, yet default-config OCR has no usable
    /// backend.
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    pub(crate) fn is_missing_default_backend(&self) -> bool {
        #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
        const DEFAULT: Option<&str> = Some("tesseract");
        #[cfg(not(any(feature = "ocr", feature = "ocr-wasm")))]
        const DEFAULT: Option<&str> = None;

        self.backends.is_empty() || DEFAULT.is_some_and(|name| !self.backends.contains_key(name))
    }

    /// Non-destructively re-seed the built-in default backends when they are
    /// missing.
    ///
    /// Keeps any user-registered backends; a no-op when the built-in default is
    /// already present. Used by the self-healing dispatch path so a registry
    /// left without a default (via clear + register-other) heals itself.
    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    pub(crate) fn ensure_defaults(&mut self) {
        if self.is_missing_default_backend() {
            self.register_defaults();
        }
    }
}

impl NamedRegistry for OcrBackendRegistry {
    type Entry = Arc<dyn OcrBackend>;

    const KIND: &'static str = "OCR backend";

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

    fn entry(&self, name: &str) -> Option<&Self::Entry> {
        self.backends.get(name)
    }

    fn insert_entry(&mut self, entry: Self::Entry) {
        let name = Self::entry_name(&entry);
        tracing::info!(backend = %name, "OCR backend registered");
        self.backends.insert(name, entry);
        self.generation = self.generation.wrapping_add(1);
    }

    /// An exact name wins; another accepted spelling removes the backend it dispatches to.
    fn removal_name(&self, name: &str) -> String {
        let registered = if self.backends.contains_key(name) {
            None
        } else {
            self.resolve_key(name)
        };
        registered.unwrap_or(name).to_string()
    }

    fn take_entry(&mut self, name: &str) -> Option<Self::Entry> {
        self.builtin_names.remove(name);
        let taken = self.backends.remove(name)?;
        self.generation = self.generation.wrapping_add(1);
        Some(taken)
    }

    fn entry_names(&self) -> Vec<String> {
        self.list()
    }
}

impl Default for OcrBackendRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod custom_backend_tests {
    use super::OcrBackendRegistry;
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    struct Named(&'static str);

    impl Plugin for Named {
        fn name(&self) -> &str {
            self.0
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for Named {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    #[test]
    fn removing_a_backend_accepts_the_spellings_dispatch_accepts() {
        for alias in ["paddle-ocr", "paddleocr", "PaddleOCR"] {
            let mut registry = OcrBackendRegistry::new();
            registry.replace(Arc::new(Named("paddle-ocr"))).unwrap();

            registry.remove(alias).unwrap();

            assert!(registry.resolve("paddle-ocr").is_none(), "{alias}");
        }
    }

    #[test]
    fn a_built_in_backend_is_not_custom_until_a_caller_replaces_it() {
        let mut registry = OcrBackendRegistry::new();
        assert!(!registry.has_custom(), "{:?}", registry.list());

        registry.register(Arc::new(Named("caller-backend"))).unwrap();
        assert!(registry.has_custom());
        registry.remove("caller-backend").unwrap();
        assert!(!registry.has_custom());

        if let Some(name) = super::builtin_ocr_backend_names().first().copied() {
            registry.replace(Arc::new(Named(name))).unwrap();
            assert!(registry.has_custom());
            registry.remove(name).unwrap();
            assert!(!registry.has_custom());
        }
    }
}

#[cfg(test)]
mod capability_manifest_tests {
    use super::*;

    #[test]
    fn builtin_capability_manifest_is_sorted_and_matches_active_features() {
        let names = builtin_ocr_backend_names();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);

        assert_eq!(
            names.contains(&"tesseract"),
            cfg!(any(feature = "ocr", feature = "ocr-wasm"))
        );
        assert_eq!(names.contains(&"paddle-ocr"), cfg!(paddle_ocr));
        assert_eq!(
            names.contains(&"sceptre"),
            cfg!(all(sceptre_ocr, not(target_arch = "wasm32")))
        );
        assert_eq!(
            names.contains(&"vlm"),
            cfg!(all(feature = "liter-llm", not(target_arch = "wasm32")))
        );
        assert_eq!(names.contains(&"candle-trocr"), cfg!(feature = "candle-trocr"));
        assert_eq!(
            names.contains(&"candle-paddleocr-vl"),
            cfg!(feature = "candle-paddleocr-vl")
        );
        assert_eq!(names.contains(&"candle-glm-ocr"), cfg!(feature = "candle-glm-ocr"));
        assert_eq!(
            names.contains(&"candle-deepseek-ocr"),
            cfg!(all(feature = "candle-deepseek-ocr", not(target_arch = "wasm32")))
        );
        #[cfg(feature = "sceptre-ocr-candle")]
        const {
            assert!(cfg!(sceptre_ocr))
        };
    }

    #[test]
    fn registered_backend_snapshot_is_sorted() {
        let registry = OcrBackendRegistry::new();
        let names: Vec<_> = registry
            .registered_snapshot()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-wasm")))]
mod tests;
