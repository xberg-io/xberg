use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, Plugin};
use crate::types::ExtractedDocument;
use async_trait::async_trait;
use std::borrow::Cow;

struct MockOcrBackend {
    name: String,
    languages: Vec<String>,
}

impl Plugin for MockOcrBackend {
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
impl OcrBackend for MockOcrBackend {
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            content: "test".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supports_language(&self, lang: &str) -> bool {
        self.languages.iter().any(|l| l == lang)
    }

    fn backend_type(&self) -> crate::plugins::ocr::OcrBackendType {
        crate::plugins::ocr::OcrBackendType::Custom
    }
}

#[cfg(any(feature = "ocr", paddle_ocr))]
struct CountingOcrBackend {
    name: &'static str,
    shutdowns: std::sync::atomic::AtomicUsize,
}

#[cfg(any(feature = "ocr", paddle_ocr))]
impl CountingOcrBackend {
    fn shared(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            shutdowns: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn shutdown_count(&self) -> usize {
        self.shutdowns.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(any(feature = "ocr", paddle_ocr))]
impl Plugin for CountingOcrBackend {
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
        self.shutdowns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(any(feature = "ocr", paddle_ocr))]
#[async_trait]
impl OcrBackend for CountingOcrBackend {
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> crate::plugins::ocr::OcrBackendType {
        crate::plugins::ocr::OcrBackendType::Custom
    }
}

#[cfg(feature = "ocr")]
#[test]
fn register_defaults_keeps_a_backend_registered_under_a_built_in_name() {
    let mut registry = OcrBackendRegistry::new_empty();
    let mine = CountingOcrBackend::shared("tesseract");
    let mine_dyn: Arc<dyn OcrBackend> = mine.clone();
    registry.register(mine_dyn.clone()).unwrap();

    registry.register_defaults();

    let registered = registry.get("tesseract").expect("tesseract is registered");
    assert!(Arc::ptr_eq(&registered, &mine_dyn));
    assert_eq!(mine.shutdown_count(), 0);
    #[cfg(not(target_arch = "wasm32"))]
    assert!(!registry.is_builtin_tesseract(&registered));
}

#[cfg(paddle_ocr)]
#[test]
fn ensure_defaults_keeps_a_backend_registered_as_paddle_ocr() {
    let mut registry = OcrBackendRegistry::new_empty();
    let mine = CountingOcrBackend::shared("paddle-ocr");
    let mine_dyn: Arc<dyn OcrBackend> = mine.clone();
    registry.register(mine_dyn.clone()).unwrap();

    registry.ensure_defaults();

    let registered = registry.get("paddle-ocr").expect("paddle-ocr is registered");
    assert!(Arc::ptr_eq(&registered, &mine_dyn));
    assert_eq!(mine.shutdown_count(), 0);
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn replacing_tesseract_does_not_grant_builtin_orientation_retry() {
    let mut registry = OcrBackendRegistry::new();
    let builtin = registry.get("tesseract").expect("built-in Tesseract");
    assert!(registry.is_builtin_tesseract(&builtin));

    registry
        .replace(Arc::new(crate::ocr::tesseract_backend::TesseractBackend::new()))
        .expect("register a replacement with the same name and type");
    let replacement = registry.get("tesseract").expect("registered replacement");
    assert_eq!(replacement.name(), builtin.name());
    assert_eq!(replacement.backend_type(), builtin.backend_type());
    assert!(!registry.is_builtin_tesseract(&replacement));
}

#[test]
fn test_ocr_backend_registry() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "test-ocr".to_string(),
        languages: vec!["eng".to_string(), "deu".to_string()],
    });

    registry.register(backend).unwrap();

    let retrieved = registry.get("test-ocr").unwrap();
    assert_eq!(retrieved.name(), "test-ocr");

    let eng_backend = registry.get_for_language("eng").unwrap();
    assert_eq!(eng_backend.name(), "test-ocr");

    let names = registry.list();
    assert_eq!(names.len(), 1);
    assert!(names.contains(&"test-ocr".to_string()));
}

#[test]
fn test_ocr_backend_registry_new_empty() {
    let registry = OcrBackendRegistry::new_empty();
    assert_eq!(registry.list().len(), 0);
}

#[cfg(feature = "ocr")]
#[test]
fn ensure_defaults_reseeds_when_default_missing_but_registry_nonempty() {
    let mut registry = OcrBackendRegistry::new_empty();
    registry
        .register(Arc::new(MockOcrBackend {
            name: "custom-ocr".to_string(),
            languages: vec!["eng".to_string()],
        }))
        .unwrap();
    assert!(
        !registry.list().iter().any(|n| n == "tesseract"),
        "precondition: no built-in default present"
    );
    assert!(
        registry.is_missing_default_backend(),
        "a non-empty registry without the built-in default must report missing"
    );

    registry.ensure_defaults();

    assert!(
        registry.list().iter().any(|n| n == "tesseract"),
        "ensure_defaults should re-seed the built-in default even when the registry is non-empty"
    );
    assert!(
        registry.list().iter().any(|n| n == "custom-ocr"),
        "ensure_defaults must be non-destructive: the user backend is kept"
    );
}

#[test]
fn should_re_register_default_backends_after_clear() {
    let mut registry = OcrBackendRegistry::new();
    let seeded = registry.list();
    assert!(
        !seeded.is_empty(),
        "expected built-in OCR backends to be seeded by `new` with the `ocr` feature enabled"
    );

    registry.clear().unwrap();
    assert_eq!(registry.list().len(), 0, "clear should empty the registry");

    registry.register_defaults();
    let mut restored = registry.list();
    let mut expected = seeded;
    restored.sort();
    expected.sort();
    assert_eq!(
        restored, expected,
        "register_defaults should restore the same built-in backends"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_registry_construction_does_not_eagerly_allocate_tesseract() {
    use crate::ocr::tesseract_backend::TesseractBackend;

    let backend = TesseractBackend::new();
    assert!(
        !backend.processor_is_initialized(),
        "TesseractBackend::new() should not eagerly allocate the processor"
    );
}

#[test]
fn test_ocr_backend_get_missing() {
    let registry = OcrBackendRegistry::new_empty();
    let result = registry.get("nonexistent");
    assert!(result.is_err());
}

#[test]
fn test_ocr_backend_get_for_language_missing() {
    let registry = OcrBackendRegistry::new_empty();
    let result = registry.get_for_language("fra");
    assert!(result.is_err());
}

#[test]
fn test_ocr_backend_remove() {
    let mut registry = OcrBackendRegistry::new_empty();
    let backend = Arc::new(MockOcrBackend {
        name: "test-backend".to_string(),
        languages: vec!["eng".to_string()],
    });
    registry.register(backend).unwrap();

    registry.remove("test-backend").unwrap();
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_ocr_backend_shutdown_all() {
    let mut registry = OcrBackendRegistry::new_empty();
    let backend1 = Arc::new(MockOcrBackend {
        name: "backend1".to_string(),
        languages: vec!["eng".to_string()],
    });
    let backend2 = Arc::new(MockOcrBackend {
        name: "backend2".to_string(),
        languages: vec!["deu".to_string()],
    });

    registry.register(backend1).unwrap();
    registry.register(backend2).unwrap();

    registry.shutdown_all().unwrap();
    assert_eq!(registry.list().len(), 0);
}

struct FailingOcrBackend {
    name: String,
    fail_on_init: bool,
}

impl Plugin for FailingOcrBackend {
    fn name(&self) -> &str {
        &self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> Result<()> {
        if self.fail_on_init {
            Err(XbergError::Plugin {
                message: "Backend initialization failed".to_string(),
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
impl OcrBackend for FailingOcrBackend {
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            content: "test".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }

    fn supports_language(&self, _lang: &str) -> bool {
        false
    }

    fn backend_type(&self) -> crate::plugins::ocr::OcrBackendType {
        crate::plugins::ocr::OcrBackendType::Custom
    }
}

#[test]
fn test_ocr_backend_initialization_failure_logs_error() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(FailingOcrBackend {
        name: "failing-ocr".to_string(),
        fail_on_init: true,
    });

    let result = registry.register(backend);
    assert!(result.is_err());
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_ocr_backend_invalid_name_empty_logs_warning() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "".to_string(),
        languages: vec!["eng".to_string()],
    });

    let result = registry.register(backend);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_ocr_backend_invalid_name_with_spaces_logs_warning() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "invalid ocr backend".to_string(),
        languages: vec!["eng".to_string()],
    });

    let result = registry.register(backend);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_ocr_backend_successful_registration_logs_debug() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "valid-ocr".to_string(),
        languages: vec!["eng".to_string()],
    });

    let result = registry.register(backend);
    assert!(result.is_ok());
    assert_eq!(registry.list().len(), 1);
}

#[test]
fn test_ocr_backend_multiple_registrations() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend1 = Arc::new(MockOcrBackend {
        name: "ocr-backend-1".to_string(),
        languages: vec!["eng".to_string()],
    });

    let backend2 = Arc::new(MockOcrBackend {
        name: "ocr-backend-2".to_string(),
        languages: vec!["deu".to_string()],
    });

    registry.register(backend1).unwrap();
    registry.register(backend2).unwrap();

    assert_eq!(registry.list().len(), 2);
}

#[test]
fn test_ocr_backend_paddleocr_alias_resolves() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "paddle-ocr".to_string(),
        languages: vec!["en".to_string()],
    });

    registry.register(backend).unwrap();

    let retrieved = registry.get("paddleocr").unwrap();
    assert_eq!(retrieved.name(), "paddle-ocr");

    let retrieved = registry.get("paddle-ocr").unwrap();
    assert_eq!(retrieved.name(), "paddle-ocr");
}

#[test]
fn test_ocr_backend_paddleocr_alias_resolves_to_paddle_ocr() {
    let mut registry = OcrBackendRegistry::new_empty();

    let backend = Arc::new(MockOcrBackend {
        name: "paddle-ocr".to_string(),
        languages: vec!["en".to_string()],
    });

    registry.register(backend).unwrap();

    let retrieved = registry.get("paddle-ocr").unwrap();
    assert_eq!(retrieved.name(), "paddle-ocr");

    let aliased = registry.get("paddleocr").unwrap();
    assert_eq!(aliased.name(), "paddle-ocr");
}

#[cfg(any(feature = "ocr", paddle_ocr))]
#[test]
fn a_backend_registered_twice_is_rejected_and_replace_shuts_down_the_first() {
    let mut registry = OcrBackendRegistry::new_empty();
    let first = CountingOcrBackend::shared("tracked-ocr");
    let second = CountingOcrBackend::shared("tracked-ocr");
    registry.register(first.clone()).expect("register the first backend");

    let error = registry
        .register(second.clone())
        .expect_err("a duplicate name is rejected");
    assert!(
        matches!(
            &error,
            crate::XbergError::Plugin { message, .. }
                if message == "OCR backend 'tracked-ocr' is already registered"
        ),
        "{error}"
    );
    assert_eq!(registry.list(), ["tracked-ocr"]);
    assert_eq!(first.shutdown_count(), 0);

    assert!(registry.replace(second.clone()).expect("replace the backend"));
    assert_eq!(registry.list(), ["tracked-ocr"]);
    assert_eq!(first.shutdown_count(), 1);
    assert_eq!(second.shutdown_count(), 0);
}

#[test]
fn a_backend_registered_under_the_paddle_alias_stands_in_under_every_spelling() {
    let mut registry = OcrBackendRegistry::new_empty();
    let builtin = Arc::new(MockOcrBackend {
        name: PADDLE_OCR.to_string(),
        languages: vec!["en".to_string()],
    });
    registry.register(builtin).unwrap();
    registry.builtin_names.insert(PADDLE_OCR.to_string());
    let mine = Arc::new(MockOcrBackend {
        name: PADDLE_OCR_ALIAS.to_string(),
        languages: vec!["en".to_string()],
    });
    registry.register(mine).unwrap();

    for spelling in ["paddle-ocr", "paddleocr", "PaddleOCR"] {
        assert_eq!(
            registry.resolve(spelling).map(|backend| backend.name()),
            Some("paddleocr"),
            "{spelling}"
        );
    }
}

#[test]
fn the_canonical_name_reaches_a_backend_registered_under_the_paddle_alias() {
    let mut registry = OcrBackendRegistry::new_empty();
    let mine = Arc::new(MockOcrBackend {
        name: PADDLE_OCR_ALIAS.to_string(),
        languages: vec!["en".to_string()],
    });
    registry.register(mine).unwrap();

    assert_eq!(
        registry.resolve(PADDLE_OCR).map(|backend| backend.name()),
        Some("paddleocr")
    );
}
