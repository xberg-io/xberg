use super::*;
use std::borrow::Cow;

struct MockOcrBackend {
    languages: Vec<String>,
}

impl Plugin for MockOcrBackend {
    fn name(&self) -> &str {
        "mock-ocr"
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
impl OcrBackend for MockOcrBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            content: "Mocked OCR text".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supports_language(&self, lang: &str) -> bool {
        self.languages.iter().any(|l| l == lang)
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supported_languages(&self) -> Vec<String> {
        self.languages.clone()
    }
}

#[tokio::test]
async fn test_ocr_backend_process_image() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string(), "deu".to_string()],
    };

    let config = OcrConfig {
        backend: "mock".to_string(),
        language: vec!["eng".to_string()],
        ..Default::default()
    };

    let result = backend.process_image(b"fake image data", &config).await.unwrap();
    assert_eq!(result.content, "Mocked OCR text");
    assert_eq!(result.mime_type, "text/plain");
}

#[tokio::test]
async fn test_ocr_backend_process_image_owned_default_impl_is_object_safe() {
    let backend: Arc<dyn OcrBackend> = Arc::new(MockOcrBackend {
        languages: vec!["eng".to_string()],
    });

    let result = backend
        .process_image_owned(bytes::Bytes::from_static(b"fake image data"), &OcrConfig::default())
        .await
        .unwrap();

    assert_eq!(result.content, "Mocked OCR text");
    assert_eq!(result.mime_type, "text/plain");
}

#[test]
fn test_ocr_backend_supports_language() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string(), "deu".to_string()],
    };

    assert!(backend.supports_language("eng"));
    assert!(backend.supports_language("deu"));
    assert!(!backend.supports_language("fra"));
}

#[test]
fn test_ocr_backend_type() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    assert_eq!(backend.backend_type(), OcrBackendType::Custom);
}

#[test]
fn test_ocr_backend_supported_languages() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string(), "deu".to_string(), "fra".to_string()],
    };

    let supported = backend.supported_languages();
    assert_eq!(supported.len(), 3);
    assert!(supported.contains(&"eng".to_string()));
    assert!(supported.contains(&"deu".to_string()));
    assert!(supported.contains(&"fra".to_string()));
}

#[test]
fn test_ocr_backend_type_variants() {
    assert_eq!(OcrBackendType::Tesseract, OcrBackendType::Tesseract);
    assert_ne!(OcrBackendType::Tesseract, OcrBackendType::PaddleOCR);
    assert_ne!(OcrBackendType::PaddleOCR, OcrBackendType::Custom);
}

#[test]
fn test_ocr_backend_type_debug() {
    let backend_type = OcrBackendType::Tesseract;
    let debug_str = format!("{:?}", backend_type);
    assert!(debug_str.contains("Tesseract"));
}

#[test]
fn test_ocr_backend_type_clone() {
    let backend_type = OcrBackendType::PaddleOCR;
    let cloned = backend_type;
    assert_eq!(backend_type, cloned);
}

#[test]
fn test_ocr_backend_default_table_detection() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };
    assert!(!backend.capabilities().table_detection);
}

/// Regression test for the sceptre confidence-gating failure: a backend that reports a
/// page-level confidence number without declaring `confidence_semantics` must default to
/// `Uncalibrated`, never to `Legibility`. Defaulting to `Legibility` would let the next
/// backend added to this codebase silently inherit Tesseract's gate threshold and repeat
/// the sceptre failure, which rejected all 16 pages of a document and emptied it.
#[test]
fn should_default_to_uncalibrated_for_a_backend_that_does_not_declare_semantics() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    assert_eq!(
        backend.capabilities().confidence_semantics,
        ConfidenceSemantics::Uncalibrated
    );
}

/// Gating code reaches a backend as `&dyn OcrBackend` out of the registry, never as a
/// concrete type, so the declared semantics must survive dynamic dispatch — including the
/// `scale_max` payload, which is what a caller divides by instead of a hardcoded 100.
#[test]
fn should_report_declared_semantics_through_a_trait_object() {
    struct CalibratedBackend;

    impl Plugin for CalibratedBackend {
        fn name(&self) -> &str {
            "calibrated"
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
    impl OcrBackend for CalibratedBackend {
        async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
            unreachable!("this backend exists only to declare confidence semantics")
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, lang: &str) -> bool {
            lang == "eng"
        }

        fn supported_languages(&self) -> Vec<String> {
            vec!["eng".to_string()]
        }

        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 255.0 },
                ..Default::default()
            }
        }
    }

    let backend: &dyn OcrBackend = &CalibratedBackend;

    match backend.capabilities().confidence_semantics {
        ConfidenceSemantics::Legibility { scale_max } => assert_eq!(scale_max, 255.0),
        other => panic!("expected the declared Legibility semantics, got {other:?}"),
    }
}

/// `capabilities()` of a backend that overrides only the given old hook.
macro_rules! capabilities_of_a_backend_overriding {
    ($hook:ident -> $ty:ty = $value:expr) => {{
        struct OldHookBackend;

        impl Plugin for OldHookBackend {
            fn name(&self) -> &str {
                "old-hook"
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
        impl OcrBackend for OldHookBackend {
            async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
                unreachable!("this backend exists only to declare one capability")
            }

            fn backend_type(&self) -> OcrBackendType {
                OcrBackendType::Custom
            }

            fn supports_language(&self, _lang: &str) -> bool {
                true
            }

            fn $hook(&self) -> $ty {
                $value
            }
        }

        let backend: &dyn OcrBackend = &OldHookBackend;
        backend.capabilities()
    }};
}

/// A generated host-language bridge overrides the old hooks and inherits `capabilities()`.
/// Each case overrides exactly one hook, so a mapping that is dropped or crossed fails.
#[test]
fn should_map_each_overridden_old_hook_into_capabilities() {
    let semantics = ConfidenceSemantics::Legibility { scale_max: 255.0 };
    let orientation = PageOrientationHandling::RecognisesRotatedText;
    let none = OcrCapabilities::default();

    assert_eq!(
        capabilities_of_a_backend_overriding!(supports_table_detection -> bool = true),
        OcrCapabilities {
            table_detection: true,
            ..none
        }
    );
    assert_eq!(
        capabilities_of_a_backend_overriding!(supports_document_processing -> bool = true),
        OcrCapabilities {
            document_processing: true,
            ..none
        }
    );
    assert_eq!(
        capabilities_of_a_backend_overriding!(emits_structured_markdown -> bool = true),
        OcrCapabilities {
            emits_structured_markdown: true,
            ..none
        }
    );
    assert_eq!(
        capabilities_of_a_backend_overriding!(
            confidence_semantics -> ConfidenceSemantics = ConfidenceSemantics::Legibility { scale_max: 255.0 }
        ),
        OcrCapabilities {
            confidence_semantics: semantics,
            ..none
        }
    );
    assert_eq!(
        capabilities_of_a_backend_overriding!(
            page_orientation_handling -> PageOrientationHandling = PageOrientationHandling::RecognisesRotatedText
        ),
        OcrCapabilities {
            page_orientation_handling: orientation,
            ..none
        }
    );
}

/// Regression guard for the rotation-handling capability: a backend that does not declare
/// `page_orientation_handling` must default to `RequiresUpright`, never to `SelfCorrecting`.
/// Defaulting to `SelfCorrecting` would let a new backend that cannot self-correct silently
/// inherit Tesseract's guarantee and emit garbage the first time it is handed a rotated
/// raster, mirroring the sceptre confidence-gating failure above.
#[test]
fn should_default_to_requires_upright_for_a_backend_that_does_not_declare_orientation_handling() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    let dynamic: &dyn OcrBackend = &backend;
    assert_eq!(
        dynamic.capabilities().page_orientation_handling,
        PageOrientationHandling::RequiresUpright
    );
}

/// `process_image_file`'s default impl returns `Other("File-based OCR processing
/// requires the tokio-runtime feature")` without that feature, so this test can only
/// assert the real behaviour in a build that has it.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_ocr_backend_process_image_file_default_impl() {
    use std::io::Write;
    use tempfile::NamedTempFile;

    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    let mut temp_file = NamedTempFile::new().unwrap();
    temp_file.write_all(b"fake image data").unwrap();
    let path = temp_file.path();

    let config = OcrConfig {
        backend: "mock".to_string(),
        language: vec!["eng".to_string()],
        ..Default::default()
    };

    let result = backend.process_image_file(path, &config).await.unwrap();
    assert_eq!(result.content, "Mocked OCR text");
}

#[test]
fn test_ocr_backend_plugin_interface() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    assert_eq!(backend.name(), "mock-ocr");
    assert_eq!(backend.version(), "1.0.0");
    assert!(backend.initialize().is_ok());
    assert!(backend.shutdown().is_ok());
}

#[test]
fn test_ocr_backend_empty_languages() {
    let backend = MockOcrBackend { languages: vec![] };

    let supported = backend.supported_languages();
    assert_eq!(supported.len(), 0);
    assert!(!backend.supports_language("eng"));
}

#[tokio::test]
async fn test_ocr_backend_with_empty_image() {
    let backend = MockOcrBackend {
        languages: vec!["eng".to_string()],
    };

    let config = OcrConfig {
        backend: "mock".to_string(),
        language: vec!["eng".to_string()],
        ..Default::default()
    };

    let result = backend.process_image(b"", &config).await;
    assert!(result.is_ok());
}

struct OptionAwareBackend;

impl Plugin for OptionAwareBackend {
    fn name(&self) -> &str {
        "option-aware"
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
impl OcrBackend for OptionAwareBackend {
    async fn process_image(&self, _image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        let mode = config
            .backend_options
            .as_ref()
            .and_then(|v| v.get("mode"))
            .and_then(|v| v.as_str())
            .unwrap_or("standard");

        Ok(ExtractedDocument {
            content: format!("mode={mode}"),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

#[tokio::test]
async fn test_backend_reads_backend_options() {
    let backend = OptionAwareBackend;

    let config_with_options = OcrConfig {
        backend_options: Some(serde_json::json!({"mode": "fast", "threshold": 0.8})),
        ..Default::default()
    };
    let result = backend.process_image(b"img", &config_with_options).await.unwrap();
    assert_eq!(result.content, "mode=fast");

    let config_without_options = OcrConfig::default();
    let result = backend.process_image(b"img", &config_without_options).await.unwrap();
    assert_eq!(result.content, "mode=standard");
}

#[tokio::test]
async fn test_backend_options_unknown_keys_silently_ignored() {
    let backend = OptionAwareBackend;

    let config = OcrConfig {
        backend_options: Some(serde_json::json!({
            "unknown_key": "value",
            "another_unknown": 42
        })),
        ..Default::default()
    };
    let result = backend.process_image(b"img", &config).await;
    assert!(result.is_ok(), "unknown backend_options keys must not cause errors");
}

struct NamedMockOcrBackend {
    name: &'static str,
    languages: Vec<String>,
}

impl Plugin for NamedMockOcrBackend {
    fn name(&self) -> &str {
        self.name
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
impl OcrBackend for NamedMockOcrBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supports_language(&self, lang: &str) -> bool {
        self.languages.iter().any(|l| l == lang)
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supported_languages(&self) -> Vec<String> {
        self.languages.clone()
    }
}

/// A backend that deliberately does not override `supported_languages`, to exercise the
/// trait's defaulted empty-list behaviour (see `OcrBackendCapabilities::supported_languages`).
struct UndeclaredLanguagesBackend {
    name: &'static str,
}

impl Plugin for UndeclaredLanguagesBackend {
    fn name(&self) -> &str {
        self.name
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
impl OcrBackend for UndeclaredLanguagesBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

#[test]
fn capabilities_report_each_backend_declared_languages() {
    let alpha: Arc<dyn OcrBackend> = Arc::new(NamedMockOcrBackend {
        name: "alpha-ocr",
        languages: vec!["eng".to_string(), "deu".to_string()],
    });
    let beta: Arc<dyn OcrBackend> = Arc::new(NamedMockOcrBackend {
        name: "beta-ocr",
        languages: vec!["fra".to_string()],
    });

    let capabilities = capabilities_from_snapshot(
        vec![("alpha-ocr".to_string(), alpha), ("beta-ocr".to_string(), beta)],
        &OcrConfig::default(),
    );

    assert_eq!(
        capabilities,
        vec![
            OcrBackendCapabilities {
                name: "alpha-ocr".to_string(),
                supported_languages: vec!["eng".to_string(), "deu".to_string()],
            },
            OcrBackendCapabilities {
                name: "beta-ocr".to_string(),
                supported_languages: vec!["fra".to_string()],
            },
        ]
    );
}

#[test]
fn capabilities_are_ordered_by_backend_name() {
    let zed: Arc<dyn OcrBackend> = Arc::new(NamedMockOcrBackend {
        name: "zed-ocr",
        languages: vec!["eng".to_string()],
    });
    let alpha: Arc<dyn OcrBackend> = Arc::new(NamedMockOcrBackend {
        name: "alpha-ocr",
        languages: vec!["deu".to_string()],
    });

    // Fed reversed (zed before alpha), to fail if the helper's own sort is ever dropped
    // and it started trusting caller/registry order instead.
    let capabilities = capabilities_from_snapshot(
        vec![("zed-ocr".to_string(), zed), ("alpha-ocr".to_string(), alpha)],
        &OcrConfig::default(),
    );

    let names: Vec<&str> = capabilities.iter().map(|capability| capability.name.as_str()).collect();
    assert_eq!(names, vec!["alpha-ocr", "zed-ocr"]);
}

#[test]
fn a_backend_that_does_not_declare_languages_reports_an_empty_list() {
    let backend: Arc<dyn OcrBackend> = Arc::new(UndeclaredLanguagesBackend { name: "undeclared-ocr" });

    let capabilities = capabilities_from_snapshot(vec![("undeclared-ocr".to_string(), backend)], &OcrConfig::default());

    assert_eq!(
        capabilities[0].supported_languages,
        Vec::<String>::new(),
        "an empty supported_languages list means the backend does not enumerate its \
         languages, not that it supports none"
    );
}

#[test]
fn global_registry_capabilities_are_sorted_with_non_empty_names() {
    // Read-only sanity check against the live global registry. Deliberately does not
    // compare against a separate `list_ocr_backends()` call: the two take the registry
    // read lock separately, and a concurrent test in another module (e.g.
    // `doctor::config_lint`) registering or clearing backends between the two reads would
    // make such a comparison flaky for reasons that have nothing to do with this function.
    let capabilities = list_ocr_backend_capabilities().expect("registry lock must be acquirable");

    let names: Vec<&str> = capabilities.iter().map(|capability| capability.name.as_str()).collect();
    let mut sorted_names = names.clone();
    sorted_names.sort_unstable();
    assert_eq!(names, sorted_names, "capabilities must be sorted by backend name");

    for capability in &capabilities {
        assert!(
            !capability.name.is_empty(),
            "a registered backend must report a non-empty name"
        );
    }
}

#[cfg(all(
    not(target_arch = "wasm32"),
    any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline")
))]
#[test]
fn shared_image_bytes_shares_the_allocation_instead_of_copying() {
    let raster = Arc::new(vec![7_u8; 4096]);

    let shared = shared_image_bytes(&raster);

    assert_eq!(shared.as_ptr(), raster.as_ptr(), "the Bytes must view the Arc's buffer");
    assert_eq!(Arc::strong_count(&raster), 2, "the Bytes owns one reference");
    drop(shared);
    assert_eq!(Arc::strong_count(&raster), 1, "dropping the Bytes releases it");
}

#[tokio::test]
async fn default_process_image_owned_hands_the_buffer_to_process_image_uncopied() {
    struct PointerBackend(std::sync::Mutex<Option<(usize, usize)>>);
    impl Plugin for PointerBackend {
        fn name(&self) -> &str {
            "pointer-ocr"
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
    impl OcrBackend for PointerBackend {
        async fn process_image(&self, image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
            *self.0.lock().unwrap() = Some((image_bytes.as_ptr() as usize, image_bytes.len()));
            Ok(ExtractedDocument::default())
        }
        fn supports_language(&self, _lang: &str) -> bool {
            true
        }
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supported_languages(&self) -> Vec<String> {
            Vec::new()
        }
    }

    let backend = PointerBackend(std::sync::Mutex::new(None));
    let image = Bytes::from(vec![1_u8, 2, 3, 4]);
    let expected = (image.as_ptr() as usize, image.len());

    backend.process_image_owned(image, &OcrConfig::default()).await.unwrap();

    assert_eq!(*backend.0.lock().unwrap(), Some(expected));
}

#[test]
fn should_default_every_capability_to_the_least_capable_value() {
    assert_eq!(
        OcrCapabilities::default(),
        OcrCapabilities {
            table_detection: false,
            document_processing: false,
            emits_structured_markdown: false,
            confidence_semantics: ConfidenceSemantics::Uncalibrated,
            page_orientation_handling: PageOrientationHandling::RequiresUpright,
            deskews_raster: false,
            stock_tesseract_profile: false,
        }
    );
}

#[test]
fn should_accept_a_partial_capabilities_object_when_deserializing() {
    let capabilities: OcrCapabilities = serde_json::from_str(r#"{"table_detection": true}"#).unwrap();

    assert_eq!(
        capabilities,
        OcrCapabilities {
            table_detection: true,
            ..Default::default()
        }
    );
}

mod replace {
    use super::*;
    use crate::plugins::registry::OcrBackendRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Tracked {
        initialized: Arc<AtomicUsize>,
        shut_down: Arc<AtomicUsize>,
        fail_initialize: bool,
    }

    impl Tracked {
        fn new(fail_initialize: bool) -> (Arc<Self>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
            let initialized = Arc::new(AtomicUsize::new(0));
            let shut_down = Arc::new(AtomicUsize::new(0));
            let backend = Arc::new(Self {
                initialized: Arc::clone(&initialized),
                shut_down: Arc::clone(&shut_down),
                fail_initialize,
            });
            (backend, initialized, shut_down)
        }
    }

    impl Plugin for Tracked {
        fn name(&self) -> &str {
            "tracked-ocr"
        }

        fn version(&self) -> String {
            "1.0.0".to_string()
        }

        fn initialize(&self) -> Result<()> {
            if self.fail_initialize {
                return Err(crate::XbergError::Other("initialize failed".to_string()));
            }
            self.initialized.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        fn shutdown(&self) -> Result<()> {
            self.shut_down.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait]
    impl OcrBackend for Tracked {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
    }

    fn registered_address(registry: &OcrBackendRegistry) -> *const () {
        let snapshot = registry.registered_snapshot();
        let (_, backend) = snapshot
            .iter()
            .find(|(name, _)| name == "tracked-ocr")
            .expect("tracked-ocr stays registered");
        Arc::as_ptr(backend).cast::<()>()
    }

    #[test]
    fn should_report_false_and_register_when_the_name_is_free() {
        let mut registry = OcrBackendRegistry::new();
        let (backend, initialized, _) = Tracked::new(false);

        assert!(!registry.replace(backend).unwrap());

        assert!(registry.list().contains(&"tracked-ocr".to_string()));
        assert_eq!(initialized.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn should_shut_down_the_displaced_backend_and_keep_the_new_one() {
        let mut registry = OcrBackendRegistry::new();
        let (first, _, first_shut_down) = Tracked::new(false);
        let (second, second_initialized, second_shut_down) = Tracked::new(false);
        registry.register(Arc::clone(&first) as Arc<dyn OcrBackend>).unwrap();
        let second_address = Arc::as_ptr(&second).cast::<()>();

        assert!(registry.replace(second).unwrap());

        assert_eq!(registered_address(&registry), second_address);

        assert_eq!(first_shut_down.load(Ordering::SeqCst), 1);
        assert_eq!(second_initialized.load(Ordering::SeqCst), 1);
        assert_eq!(second_shut_down.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn should_keep_the_previous_backend_running_when_the_new_one_fails_to_initialize() {
        let mut registry = OcrBackendRegistry::new();
        let (first, _, first_shut_down) = Tracked::new(false);
        let (broken, _, _) = Tracked::new(true);
        let first_address = Arc::as_ptr(&first).cast::<()>();
        registry.register(first).unwrap();

        assert!(registry.replace(broken).is_err());

        assert_eq!(registered_address(&registry), first_address);

        assert_eq!(first_shut_down.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn should_not_shut_down_a_backend_replaced_by_itself() {
        let mut registry = OcrBackendRegistry::new();
        let (backend, _, shut_down) = Tracked::new(false);
        registry.register(backend.clone()).unwrap();

        assert!(registry.replace(backend).unwrap());

        assert_eq!(shut_down.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn should_read_a_legacy_per_capability_hook_through_the_default_capabilities() {
    struct LegacyHostBackend;

    impl Plugin for LegacyHostBackend {
        fn name(&self) -> &str {
            "legacy-host"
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
    impl OcrBackend for LegacyHostBackend {
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_table_detection(&self) -> bool {
            true
        }

        fn confidence_semantics(&self) -> ConfidenceSemantics {
            ConfidenceSemantics::Legibility { scale_max: 1.0 }
        }
    }

    assert_eq!(
        LegacyHostBackend.capabilities(),
        OcrCapabilities {
            table_detection: true,
            confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 1.0 },
            ..Default::default()
        }
    );
}

#[test]
fn raster_dimensions_whose_byte_count_overflows_are_a_validation_error_not_a_panic() {
    for (width, height) in [(u32::MAX, u32::MAX), (u32::MAX, 2), (1 << 31, 1 << 31)] {
        let error = OcrRaster::from_rgb8(Vec::new(), width, height).expect_err("overflowing dimensions");
        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error:?}");
    }
    assert_eq!(OcrRaster::from_rgb8(vec![0; 3], 1, 1).expect("1x1").rgb().len(), 3);
    assert!(OcrRaster::from_rgb8(vec![0; 3], 1, 2).is_err());
}

#[test]
fn a_supplied_png_must_declare_the_raster_dimensions() {
    let header = |width: u32, height: u32| {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        Arc::new(png)
    };
    let raster = OcrRaster::from_rgb8_with_png(vec![0; 2 * 3 * 3], 2, 3, header(2, 3)).expect("matching header");
    assert!(raster.is_encoded());
    for png in [
        header(3, 2),
        Arc::new(Vec::new()),
        Arc::new(b"not a png at all, just text".to_vec()),
    ] {
        let error = OcrRaster::from_rgb8_with_png(vec![0; 2 * 3 * 3], 2, 3, png).expect_err("wrong or missing header");
        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error:?}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
#[test]
fn built_in_backends_declare_their_raster_capabilities() {
    let registry = crate::plugins::registry::OcrBackendRegistry::new();
    assert!(registry.list().contains(&"tesseract".to_string()));
    for name in registry.list() {
        let capabilities = registry.get(&name).expect("a listed backend").capabilities();
        assert_eq!(capabilities.stock_tesseract_profile, name == "tesseract", "{name}");
        assert_eq!(
            capabilities.deskews_raster,
            name == "paddle-ocr" || name == "sceptre",
            "{name}"
        );
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
struct DeclaringBackend {
    name: &'static str,
    deskews_raster: bool,
    stock_tesseract_profile: bool,
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
impl Plugin for DeclaringBackend {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl OcrBackend for DeclaringBackend {
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument::default())
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn capabilities(&self) -> OcrCapabilities {
        OcrCapabilities {
            deskews_raster: self.deskews_raster,
            stock_tesseract_profile: self.stock_tesseract_profile,
            ..Default::default()
        }
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
#[serial_test::serial]
fn a_custom_backend_opts_into_the_capability_routes() {
    use crate::plugins::registry::uses_stock_tesseract_profile;

    for (name, declares) in [("declaring-ocr", true), ("plain-ocr", false)] {
        register_ocr_backend(std::sync::Arc::new(DeclaringBackend {
            name,
            deskews_raster: declares,
            stock_tesseract_profile: declares,
        }))
        .expect("register the backend");
        let config = OcrConfig {
            backend: name.to_string(),
            backend_options: Some(serde_json::json!({"deskew": true})),
            ..Default::default()
        };

        let refused = crate::core::config::ocr::deskew_request::reject_for_pdf(
            crate::plugins::set::default_plugin_set(),
            &config,
        )
        .is_err();
        let stock = uses_stock_tesseract_profile(crate::plugins::set::default_plugin_set(), name);
        let inherited = OcrConfig {
            backend: name.to_string(),
            tesseract_config: Some(crate::types::TesseractConfig::default()),
            preprocessing: Some(crate::types::ImagePreprocessingConfig::default()),
            ..Default::default()
        };
        let refused_inherited = crate::core::config::ocr::deskew_request::reject_for_pdf(
            crate::plugins::set::default_plugin_set(),
            &inherited,
        )
        .is_err();
        let mut routed = config.clone();
        crate::extractors::image::apply_default_whole_image_tesseract_psm(
            crate::plugins::set::default_plugin_set(),
            &mut routed,
        );
        unregister_ocr_backend(name).expect("remove the backend");

        assert_eq!(refused, declares, "{name}");
        assert_eq!(refused_inherited, declares, "{name}");
        assert_eq!(stock, declares, "{name}");
        let psm = routed.tesseract_config.map(|tesseract| tesseract.psm);
        assert_eq!(psm, declares.then_some(Some(11)), "{name}");
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn stock_profile_follows_the_registered_tesseract_replacement() {
    use crate::plugins::registry::uses_stock_tesseract_profile;

    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    assert!(uses_stock_tesseract_profile(&plugins, "tesseract"));
    assert!(!uses_stock_tesseract_profile(&plugins, "custom-ocr"));

    for declares in [false, true] {
        plugins
            .replace_ocr_backend(Arc::new(DeclaringBackend {
                name: "tesseract",
                deskews_raster: false,
                stock_tesseract_profile: declares,
            }))
            .expect("install the replacement");
        assert_eq!(uses_stock_tesseract_profile(&plugins, "tesseract"), declares);
        assert_eq!(uses_stock_tesseract_profile(&plugins, "TESSERACT"), declares);
    }
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn pdf_input_checks_a_replacement_backends_declared_deskew_capability() {
    for declares in [false, true] {
        let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
        plugins
            .register_ocr_backend(std::sync::Arc::new(DeclaringBackend {
                name: "paddle-ocr",
                deskews_raster: declares,
                stock_tesseract_profile: false,
            }))
            .expect("register the replacement");
        for name in ["paddle-ocr", "paddleocr"] {
            let mut config = OcrConfig {
                backend: name.to_string(),
                preprocessing: Some(crate::types::ImagePreprocessingConfig {
                    deskew: true,
                    ..Default::default()
                }),
                ..OcrConfig::default()
            };
            let validate =
                |config: &OcrConfig| crate::core::config::ocr::deskew_request::reject_for_pdf(&plugins, config);
            assert_eq!(validate(&config).is_err(), declares, "{name}");
            config.backend_options = Some(serde_json::json!({"deskew": false}));
            assert!(validate(&config).is_ok(), "{name}");
        }
    }
}

struct ReceiptOcrBackend;

impl Plugin for ReceiptOcrBackend {
    fn name(&self) -> &str {
        "receipt-ocr"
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
impl OcrBackend for ReceiptOcrBackend {
    async fn process_image(&self, _image_bytes: &[u8], _config: &OcrConfig) -> Result<ExtractedDocument> {
        let mut document = ExtractedDocument {
            content: "Receipted text".to_string(),
            ..Default::default()
        };
        crate::ocr_receipt::set_processed_size(&mut document.metadata.additional, 640, 480);
        crate::ocr_receipt::set_psm(&mut document.metadata.additional, 11);
        Ok(document)
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

#[tokio::test]
async fn process_page_types_the_receipt_the_backend_published() {
    let backend: Arc<dyn OcrBackend> = Arc::new(ReceiptOcrBackend);

    let read = backend
        .process_page(bytes::Bytes::from_static(b"fake image data"), &OcrConfig::default())
        .await
        .unwrap();

    assert_eq!(read.document.content, "Receipted text");
    assert_eq!(read.processed_size, Some((640, 480)));
    assert_eq!(read.psm, Some(11));
}

#[tokio::test]
async fn process_page_leaves_an_unpublished_receipt_empty() {
    let backend = MockOcrBackend { languages: Vec::new() };

    let read = backend
        .process_page(bytes::Bytes::from_static(b"fake image data"), &OcrConfig::default())
        .await
        .unwrap();

    assert_eq!(read.document.content, "Mocked OCR text");
    assert_eq!(read.processed_size, None);
    assert_eq!(read.psm, None);
}
