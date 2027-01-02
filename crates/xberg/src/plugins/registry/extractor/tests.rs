use super::*;
use crate::core::config::{ExtractInput, ExtractionConfig};
use crate::plugins::{DocumentExtractor, InternalDocumentExtractor, Plugin};
use crate::types::{ExtractedDocument, ExtractionMethod};

use async_trait::async_trait;

struct MockExtractor {
    name: String,
    mime_types: &'static [&'static str],
    priority: i32,
}

struct PublicMockExtractor {
    name: &'static str,
    extraction_method: Option<ExtractionMethod>,
}

impl Plugin for PublicMockExtractor {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }
}

#[async_trait]
impl DocumentExtractor for PublicMockExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument {
            mime_type: "application/x-public".into(),
            extraction_method: self.extraction_method,
            ..Default::default()
        })
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-public"]
    }
}

impl Plugin for MockExtractor {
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
impl InternalDocumentExtractor for MockExtractor {
    async fn extract_content(
        &self,
        _: &[u8],
        _: &str,
        _: &ExtractionConfig,
    ) -> Result<crate::types::internal::InternalDocument> {
        Ok(crate::types::internal::InternalDocument::new("mock"))
    }

    fn supported_mime_types(&self) -> &[&str] {
        self.mime_types
    }

    fn priority(&self) -> i32 {
        self.priority
    }
}

#[test]
fn test_document_extractor_registry_exact_match() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "pdf-extractor".to_string(),
        mime_types: &["application/pdf"],
        priority: 100,
    });

    registry.register(extractor).unwrap();

    let retrieved = registry.get("application/pdf").unwrap();
    assert_eq!(retrieved.name(), "pdf-extractor");

    let names = registry.list();
    assert_eq!(names.len(), 1);
    assert!(names.contains(&"pdf-extractor".to_string()));
}

#[test]
fn should_distinguish_builtin_extractors_from_public_plugins() {
    let builtin = Arc::new(MockExtractor {
        name: "builtin".to_string(),
        mime_types: &["application/x-builtin"],
        priority: 100,
    });
    let plugin = Arc::new(MockExtractor {
        name: "plugin".to_string(),
        mime_types: &["application/x-plugin"],
        priority: 100,
    });
    let mut registry = DocumentExtractorRegistry::new();
    registry.register_internal(builtin).unwrap();
    registry.register(plugin).unwrap();

    assert!(registry.get_registered("application/x-builtin").unwrap().is_builtin());
    assert!(!registry.get_registered("application/x-plugin").unwrap().is_builtin());
}

#[tokio::test]
async fn should_preserve_explicit_public_plugin_provenance_for_bytes_and_paths() {
    let registered = RegisteredDocumentExtractor::public(Arc::new(PublicMockExtractor {
        name: "public-explicit",
        extraction_method: Some(ExtractionMethod::Ocr),
    }));
    let config = ExtractionConfig::default();

    let bytes = registered
        .extract_content_inner(b"content", "application/x-public", &config)
        .await
        .unwrap();
    let path = registered
        .extract_path_inner(Path::new("unused"), "application/x-public", &config)
        .await
        .unwrap();

    for document in [bytes, path] {
        assert_eq!(
            document.metadata.additional.get("extraction_method"),
            Some(&serde_json::Value::String("ocr".to_string()))
        );
    }
}

#[tokio::test]
async fn should_leave_unspecified_public_plugin_provenance_absent_for_bytes_and_paths() {
    let registered = RegisteredDocumentExtractor::public(Arc::new(PublicMockExtractor {
        name: "public-unspecified",
        extraction_method: None,
    }));
    let config = ExtractionConfig::default();

    let bytes = registered
        .extract_content_inner(b"content", "application/x-public", &config)
        .await
        .unwrap();
    let path = registered
        .extract_path_inner(Path::new("unused"), "application/x-public", &config)
        .await
        .unwrap();

    for document in [bytes, path] {
        assert!(!document.metadata.additional.contains_key("extraction_method"));
    }
}

#[test]
fn test_document_extractor_registry_prefix_match() {
    let mut registry = DocumentExtractorRegistry::new();

    let image_extractor = Arc::new(MockExtractor {
        name: "image-extractor".to_string(),
        mime_types: &["image/*"],
        priority: 50,
    });

    registry.register(image_extractor).unwrap();

    let retrieved = registry.get("image/png").unwrap();
    assert_eq!(retrieved.name(), "image-extractor");

    let retrieved_jpg = registry.get("image/jpeg").unwrap();
    assert_eq!(retrieved_jpg.name(), "image-extractor");
}

#[test]
fn test_document_extractor_registry_priority() {
    let mut registry = DocumentExtractorRegistry::new();

    let low_priority = Arc::new(MockExtractor {
        name: "low-priority-pdf".to_string(),
        mime_types: &["application/pdf"],
        priority: 10,
    });

    let high_priority = Arc::new(MockExtractor {
        name: "high-priority-pdf".to_string(),
        mime_types: &["application/pdf"],
        priority: 100,
    });

    registry.register(low_priority).unwrap();
    registry.register(high_priority).unwrap();

    let retrieved = registry.get("application/pdf").unwrap();
    assert_eq!(retrieved.name(), "high-priority-pdf");
}

#[test]
fn test_document_extractor_registry_not_found() {
    let registry = DocumentExtractorRegistry::new();

    let result = registry.get("application/unknown");
    assert!(matches!(result, Err(XbergError::UnsupportedFormat(_))));
}

#[test]
fn test_document_extractor_registry_remove() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "test-extractor".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    registry.register(extractor).unwrap();
    assert!(registry.get("text/plain").is_ok());

    registry.remove("test-extractor").unwrap();
    assert!(registry.get("text/plain").is_err());
}

#[test]
fn test_document_extractor_registry_shutdown_all() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor1 = Arc::new(MockExtractor {
        name: "extractor1".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let extractor2 = Arc::new(MockExtractor {
        name: "extractor2".to_string(),
        mime_types: &["application/pdf"],
        priority: 50,
    });

    registry.register(extractor1).unwrap();
    registry.register(extractor2).unwrap();

    assert_eq!(registry.list().len(), 2);

    registry.shutdown_all().unwrap();
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_document_extractor_registry_default() {
    let registry = DocumentExtractorRegistry::default();
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_document_extractor_registry_exact_over_prefix() {
    let mut registry = DocumentExtractorRegistry::new();

    let prefix_extractor = Arc::new(MockExtractor {
        name: "prefix-extractor".to_string(),
        mime_types: &["image/*"],
        priority: 100,
    });

    let exact_extractor = Arc::new(MockExtractor {
        name: "exact-extractor".to_string(),
        mime_types: &["image/png"],
        priority: 50,
    });

    registry.register(prefix_extractor).unwrap();
    registry.register(exact_extractor).unwrap();

    let retrieved = registry.get("image/png").unwrap();
    assert_eq!(retrieved.name(), "exact-extractor");

    let retrieved_jpg = registry.get("image/jpeg").unwrap();
    assert_eq!(retrieved_jpg.name(), "prefix-extractor");
}

#[test]
fn test_document_extractor_registry_invalid_name_empty() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let result = registry.register(extractor);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_document_extractor_registry_invalid_name_whitespace() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "my extractor".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let result = registry.register(extractor);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_document_extractor_registry_multiple_mime_types() {
    let mut registry = DocumentExtractorRegistry::new();

    let multi_extractor = Arc::new(MockExtractor {
        name: "multi-extractor".to_string(),
        mime_types: &["text/plain", "text/markdown", "text/html"],
        priority: 50,
    });

    registry.register(multi_extractor).unwrap();

    assert_eq!(registry.get("text/plain").unwrap().name(), "multi-extractor");
    assert_eq!(registry.get("text/markdown").unwrap().name(), "multi-extractor");
    assert_eq!(registry.get("text/html").unwrap().name(), "multi-extractor");
}

struct FailingExtractor {
    name: String,
    fail_on_init: bool,
}

impl Plugin for FailingExtractor {
    fn name(&self) -> &str {
        &self.name
    }
    fn version(&self) -> String {
        "1.0.0".to_string()
    }
    fn initialize(&self) -> Result<()> {
        if self.fail_on_init {
            Err(XbergError::Plugin {
                message: "Extractor initialization failed".to_string(),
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
impl InternalDocumentExtractor for FailingExtractor {
    async fn extract_content(
        &self,
        _: &[u8],
        _: &str,
        _: &ExtractionConfig,
    ) -> Result<crate::types::internal::InternalDocument> {
        Ok(crate::types::internal::InternalDocument::new("mock"))
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/plain"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[test]
fn test_document_extractor_initialization_failure_logs_error() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(FailingExtractor {
        name: "failing-extractor".to_string(),
        fail_on_init: true,
    });

    let result = registry.register(extractor);
    assert!(result.is_err());
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_document_extractor_invalid_name_empty_logs_warning() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let result = registry.register(extractor);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_document_extractor_invalid_name_with_spaces_logs_warning() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "invalid extractor".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let result = registry.register(extractor);
    assert!(matches!(result, Err(XbergError::Validation { .. })));
}

#[test]
fn test_document_extractor_successful_registration_logs_debug() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor = Arc::new(MockExtractor {
        name: "valid-pdf-extractor".to_string(),
        mime_types: &["application/pdf"],
        priority: 100,
    });

    let result = registry.register(extractor);
    assert!(result.is_ok());
    assert_eq!(registry.list().len(), 1);
}

#[test]
fn test_document_extractor_remove_nonexistent_logs_debug() {
    let mut registry = DocumentExtractorRegistry::new();

    let result = registry.remove("nonexistent-extractor");
    assert!(result.is_ok());
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_document_extractor_shutdown_empty_registry() {
    let mut registry = DocumentExtractorRegistry::new();
    let result = registry.shutdown_all();
    assert!(result.is_ok());
    assert_eq!(registry.list().len(), 0);
}

#[test]
fn test_document_extractor_shutdown_with_multiple_extractors() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractor1 = Arc::new(MockExtractor {
        name: "extractor1".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });

    let extractor2 = Arc::new(MockExtractor {
        name: "extractor2".to_string(),
        mime_types: &["application/pdf"],
        priority: 100,
    });

    let extractor3 = Arc::new(MockExtractor {
        name: "extractor3".to_string(),
        mime_types: &["image/png"],
        priority: 75,
    });

    registry.register(extractor1).unwrap();
    registry.register(extractor2).unwrap();
    registry.register(extractor3).unwrap();

    assert_eq!(registry.list().len(), 3);

    registry.shutdown_all().unwrap();
    assert_eq!(registry.list().len(), 0);
}

/// #216: two different extractors claiming the same MIME type at the same
/// priority must not silently overwrite one another with no trace — the
/// later registration should win the slot (documented, not accidental) and
/// the collision must be observable, not merely inferred from which one
/// answers `get()`.
#[test]
fn test_document_extractor_priority_collision_last_registration_wins_slot() {
    let mut registry = DocumentExtractorRegistry::new();

    let first = Arc::new(MockExtractor {
        name: "collider-a".to_string(),
        mime_types: &["application/x-collision"],
        priority: 50,
    });
    let second = Arc::new(MockExtractor {
        name: "collider-b".to_string(),
        mime_types: &["application/x-collision"],
        priority: 50,
    });

    registry.register(first).unwrap();
    registry.register(second).unwrap();

    // The later registration answers the shared slot; the shadowed one stays registered.
    let mut names = registry.list();
    names.sort();
    assert_eq!(names, vec!["collider-a".to_string(), "collider-b".to_string()]);
    assert_eq!(registry.get("application/x-collision").unwrap().name(), "collider-b");
    assert_eq!(registry.get_candidates_for_mime("application/x-collision").len(), 1);

    registry.remove("collider-b").unwrap();
    assert_eq!(registry.get("application/x-collision").unwrap().name(), "collider-a");
}

#[test]
fn should_shut_down_a_shadowed_extractor_with_the_registry() {
    let mut registry = DocumentExtractorRegistry::new();
    let first = CountingPublicExtractor::shared("shadowed");
    let second = CountingPublicExtractor::shared("shadowing");
    registry.register(first.clone()).unwrap();
    registry.register(second.clone()).unwrap();
    assert_eq!(first.shutdown_count(), 0);

    registry.shutdown_all().unwrap();

    assert_eq!(first.shutdown_count(), 1);
    assert_eq!(second.shutdown_count(), 1);
}

#[test]
fn should_give_the_slot_back_to_a_built_in_seeded_under_the_callers_extractor() {
    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register(CountingPublicExtractor::shared("my-extractor"))
        .unwrap();
    registry
        .register_internal_if_absent(Arc::new(MockExtractor {
            name: "built-in".to_string(),
            mime_types: &["application/x-seeded"],
            priority: 50,
        }))
        .unwrap();
    assert_eq!(registry.get("application/x-seeded").unwrap().name(), "my-extractor");

    registry.remove("my-extractor").unwrap();

    assert_eq!(registry.get("application/x-seeded").unwrap().name(), "built-in");
}

/// #216: replacing an extractor under a name that is already registered for a
/// *different* MIME type must not orphan the old MIME entry. Before the
/// fix, `name_index.insert` overwrote the old index entries wholesale, so
/// `remove("dup-extractor")` could never reach "text/plain" again and the
/// stale registration stayed in `get()` forever.
#[test]
fn test_document_extractor_replacement_does_not_orphan_old_mime() {
    let mut registry = DocumentExtractorRegistry::new();

    let first = Arc::new(MockExtractor {
        name: "dup-extractor".to_string(),
        mime_types: &["text/plain"],
        priority: 50,
    });
    registry.register(first).unwrap();
    assert!(registry.get("text/plain").is_ok());

    let second = Arc::new(MockExtractor {
        name: "dup-extractor".to_string(),
        mime_types: &["application/pdf"],
        priority: 50,
    });
    let error = registry.register(second.clone()).unwrap_err();
    assert!(
        matches!(
            &error,
            XbergError::Plugin { message, .. }
                if message == "Document extractor 'dup-extractor' is already registered"
        ),
        "{error}"
    );
    assert_eq!(registry.get("text/plain").unwrap().name(), "dup-extractor");

    assert!(registry.replace(second).unwrap());

    // The replacement only claims application/pdf; text/plain must be
    // fully released, not orphaned as an unreachable zombie entry.
    assert!(registry.get("text/plain").is_err());
    assert_eq!(registry.get("application/pdf").unwrap().name(), "dup-extractor");

    // remove() must now be able to fully clean up the current registration.
    registry.remove("dup-extractor").unwrap();
    assert!(registry.get("application/pdf").is_err());
    assert_eq!(registry.list().len(), 0);
}

struct CanHandleExtractor {
    name: String,
    mime_types: &'static [&'static str],
    priority: i32,
    can_handle_result: bool,
}

impl Plugin for CanHandleExtractor {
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
impl InternalDocumentExtractor for CanHandleExtractor {
    async fn extract_content(
        &self,
        _: &[u8],
        _: &str,
        _: &ExtractionConfig,
    ) -> Result<crate::types::internal::InternalDocument> {
        Ok(crate::types::internal::InternalDocument::new("mock"))
    }

    fn supported_mime_types(&self) -> &[&str] {
        self.mime_types
    }

    fn priority(&self) -> i32 {
        self.priority
    }

    fn can_handle(&self, _path: &std::path::Path, _mime_type: &str) -> bool {
        self.can_handle_result
    }
}

/// #217: `get_candidates` must return every registered match for a MIME type
/// in priority order (highest first), so a caller can fall back when the
/// first one fails.
#[test]
fn test_get_candidates_orders_by_priority_descending() {
    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register(Arc::new(MockExtractor {
            name: "low".to_string(),
            mime_types: &["application/pdf"],
            priority: 10,
        }))
        .unwrap();
    registry
        .register(Arc::new(MockExtractor {
            name: "high".to_string(),
            mime_types: &["application/pdf"],
            priority: 90,
        }))
        .unwrap();
    registry
        .register(Arc::new(MockExtractor {
            name: "mid".to_string(),
            mime_types: &["application/pdf"],
            priority: 50,
        }))
        .unwrap();

    let candidates = registry.get_candidates(std::path::Path::new("f.pdf"), "application/pdf");
    let names: Vec<&str> = candidates.iter().map(|c| c.plugin().name()).collect();
    assert_eq!(names, vec!["high", "mid", "low"]);
}

/// #217: an extractor whose `can_handle` declines this specific file must be
/// excluded from the candidate list entirely, even though it declares the
/// MIME type — it must never be "selected and left to fail".
#[test]
fn test_get_candidates_excludes_extractor_that_declines_can_handle() {
    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register(Arc::new(CanHandleExtractor {
            name: "picky".to_string(),
            mime_types: &["application/pdf"],
            priority: 90,
            can_handle_result: false,
        }))
        .unwrap();
    registry
        .register(Arc::new(MockExtractor {
            name: "generic".to_string(),
            mime_types: &["application/pdf"],
            priority: 50,
        }))
        .unwrap();

    let candidates = registry.get_candidates(std::path::Path::new("f.pdf"), "application/pdf");
    let names: Vec<&str> = candidates.iter().map(|c| c.plugin().name()).collect();
    assert_eq!(
        names,
        vec!["generic"],
        "the can_handle=false extractor must be excluded, not just deprioritized"
    );
}

/// An input with no path cannot be offered to `can_handle`, so every entry is a candidate.
#[test]
fn test_get_candidates_for_mime_ignores_can_handle() {
    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register(Arc::new(CanHandleExtractor {
            name: "picky".to_string(),
            mime_types: &["application/pdf"],
            priority: 90,
            can_handle_result: false,
        }))
        .unwrap();
    registry
        .register(Arc::new(MockExtractor {
            name: "generic".to_string(),
            mime_types: &["application/pdf"],
            priority: 50,
        }))
        .unwrap();

    let candidates = registry.get_candidates_for_mime("application/pdf");
    let names: Vec<&str> = candidates.iter().map(|c| c.plugin().name()).collect();
    assert_eq!(names, vec!["picky", "generic"]);
}

#[test]
fn test_get_candidates_empty_when_nothing_registered() {
    let registry = DocumentExtractorRegistry::new();
    assert!(
        registry
            .get_candidates(std::path::Path::new("f.pdf"), "application/pdf")
            .is_empty()
    );
}

#[test]
fn test_document_extractor_priority_ordering_complex() {
    let mut registry = DocumentExtractorRegistry::new();

    let extractors = vec![
        (
            Arc::new(MockExtractor {
                name: "priority-1".to_string(),
                mime_types: &["application/pdf"],
                priority: 1,
            }),
            1,
        ),
        (
            Arc::new(MockExtractor {
                name: "priority-100".to_string(),
                mime_types: &["application/pdf"],
                priority: 100,
            }),
            100,
        ),
        (
            Arc::new(MockExtractor {
                name: "priority-50".to_string(),
                mime_types: &["application/pdf"],
                priority: 50,
            }),
            50,
        ),
    ];

    for (extractor, _priority) in &extractors {
        registry.register(extractor.clone()).unwrap();
    }

    let retrieved = registry.get("application/pdf").unwrap();
    assert_eq!(retrieved.name(), "priority-100");
}

#[test]
fn should_reach_an_extractor_registered_under_an_alias_by_either_spelling() {
    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register_internal(Arc::new(MockExtractor {
            name: "alias-only".to_string(),
            mime_types: &["text/yaml", "application/x-yaml", "application/x-custom"],
            priority: 50,
        }))
        .unwrap();

    for mime_type in ["application/yaml", "text/x-yaml", "text/yaml", "application/x-custom"] {
        let selected = registry
            .get(mime_type)
            .unwrap_or_else(|error| panic!("{mime_type}: {error}"));
        assert_eq!(selected.name(), "alias-only", "{mime_type}");
        let candidates = registry.get_candidates(std::path::Path::new("file"), mime_type);
        assert_eq!(candidates.len(), 1, "{mime_type}");
    }

    registry.remove("alias-only").unwrap();
    for mime_type in ["application/yaml", "application/x-custom"] {
        assert!(registry.get(mime_type).is_err(), "{mime_type}");
    }
}

struct CountingPublicExtractor {
    name: &'static str,
    shutdowns: std::sync::atomic::AtomicUsize,
}

impl CountingPublicExtractor {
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

impl Plugin for CountingPublicExtractor {
    fn name(&self) -> &str {
        self.name
    }

    fn version(&self) -> String {
        "1.0.0".to_string()
    }

    fn shutdown(&self) -> Result<()> {
        self.shutdowns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl DocumentExtractor for CountingPublicExtractor {
    async fn extract(&self, _input: ExtractInput, _config: &ExtractionConfig) -> Result<ExtractedDocument> {
        Ok(ExtractedDocument::default())
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/x-seeded"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[test]
fn should_keep_the_callers_extractor_when_a_built_in_of_the_same_name_is_seeded() {
    let mut registry = DocumentExtractorRegistry::new();
    let mine = CountingPublicExtractor::shared("seeded-extractor");
    let mine_dyn: Arc<dyn DocumentExtractor> = mine.clone();
    registry.register(mine_dyn.clone()).unwrap();

    registry
        .register_internal_if_absent(Arc::new(MockExtractor {
            name: "seeded-extractor".to_string(),
            mime_types: &["application/x-seeded", "application/x-seeded-other"],
            priority: 50,
        }))
        .unwrap();

    let candidates = registry.get_candidates(std::path::Path::new("file"), "application/x-seeded");
    assert_eq!(candidates.len(), 1);
    assert!(Arc::ptr_eq(&candidates[0].extractor(), &mine_dyn));
    assert!(registry.get("application/x-seeded-other").is_err());
    assert_eq!(mine.shutdown_count(), 0);
}

#[test]
fn should_leave_a_slot_to_the_callers_extractor_when_seeding_a_built_in_of_another_name() {
    let mut registry = DocumentExtractorRegistry::new();
    let mine = CountingPublicExtractor::shared("my-extractor");
    registry.register(mine.clone()).unwrap();

    registry
        .register_internal_if_absent(Arc::new(MockExtractor {
            name: "built-in".to_string(),
            mime_types: &["application/x-seeded", "application/x-seeded-other"],
            priority: 50,
        }))
        .unwrap();

    assert_eq!(registry.get("application/x-seeded").unwrap().name(), "my-extractor");
    assert_eq!(registry.get("application/x-seeded-other").unwrap().name(), "built-in");
    let mut names = registry.list();
    names.sort();
    assert_eq!(names, vec!["built-in".to_string(), "my-extractor".to_string()]);
    assert_eq!(mine.shutdown_count(), 0);
}

#[test]
fn should_report_the_builtin_kind_through_the_registry_wrappers() {
    use crate::plugins::extractor::BuiltinExtractor;

    let mut registry = DocumentExtractorRegistry::new();
    registry
        .register_internal(Arc::new(crate::extractors::PlainTextExtractor::new()))
        .unwrap();
    assert_eq!(
        registry.get_registered("text/plain").unwrap().builtin_kind(),
        BuiltinExtractor::Other
    );

    #[cfg(feature = "html")]
    {
        registry
            .register_internal(Arc::new(crate::extractors::HtmlExtractor::new()))
            .unwrap();
        assert_eq!(
            registry.get_registered("text/html").unwrap().builtin_kind(),
            BuiltinExtractor::Html
        );
    }

    #[cfg(feature = "pdf")]
    {
        registry
            .register_internal(Arc::new(crate::extractors::PdfExtractor::new()))
            .unwrap();
        let pdf = registry.get_registered("application/pdf").unwrap();
        assert_eq!(pdf.builtin_kind(), BuiltinExtractor::Pdf);

        #[cfg(feature = "otel")]
        {
            let instrumented = crate::plugins::extractor::instrumented::InstrumentedExtractor::new(Arc::new(pdf));
            assert_eq!(instrumented.builtin_kind(), BuiltinExtractor::Pdf);
        }
    }
}

#[cfg(async_native)]
mod offload {
    use super::*;
    use crate::core::extractor::cacheability;
    use crate::core::runtime::{OFFLOAD_MIN_TEXT_BYTES, block_on_shared_runtime};
    use crate::types::internal::InternalDocument;
    use std::sync::Mutex;
    use std::thread::{self, ThreadId};

    const PROBE_MIME: &str = "application/x-offload-probe";

    /// Built-ins that keep parsing off the async worker themselves, or never parse on it.
    const SELF_OFFLOADING: &[&str] = &[
        "7z-extractor",
        "code-extractor",
        "csv-extractor",
        "docx-extractor",
        "email-extractor",
        "epub-extractor",
        "excel-extractor",
        "gzip-extractor",
        "html-extractor",
        "hwp-extractor",
        "hwpx-extractor",
        "image-extractor",
        "markdown-extractor",
        "mbox-extractor",
        "mhtml-extractor",
        "odt-extractor",
        "pdf-extractor",
        "plain-text-extractor",
        "pst-extractor",
        "rtf-extractor",
        "shapefile-bundle-extractor",
        "sqlite-extractor",
        "tar-extractor",
        "transcription",
        "wordperfect-extractor",
        "zip-extractor",
    ];

    #[derive(Default)]
    struct ThreadProbe {
        ran_on: Mutex<Option<ThreadId>>,
    }

    impl Plugin for ThreadProbe {
        fn name(&self) -> &str {
            "offload-probe"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
    }

    #[async_trait]
    impl InternalDocumentExtractor for ThreadProbe {
        async fn extract_content(&self, _: &[u8], mime_type: &str, _: &ExtractionConfig) -> Result<InternalDocument> {
            *self.ran_on.lock().unwrap() = Some(thread::current().id());
            cacheability::invalidate_current();
            Ok(InternalDocument::new(mime_type))
        }

        fn supported_mime_types(&self) -> &[&str] {
            &[PROBE_MIME]
        }

        fn is_cpu_bound(&self) -> bool {
            true
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Route {
        Shared,
        Borrowed,
        Path,
    }

    /// Whether the probe left the calling thread, and whether the caller's result stayed cacheable.
    fn run(route: Route, len: usize) -> (bool, bool) {
        let probe = Arc::new(ThreadProbe::default());
        let mut registry = DocumentExtractorRegistry::new();
        registry.register_internal(Arc::clone(&probe)).unwrap();
        let entry = registry.get_registered(PROBE_MIME).unwrap();
        let content = vec![b'a'; len];
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), &content).unwrap();
        let config = ExtractionConfig::default();

        let (caller, cacheable) = block_on_shared_runtime(cacheability::scope(async {
            let document = match route {
                Route::Shared => {
                    entry
                        .extract_shared(bytes::Bytes::from(content), PROBE_MIME, &config)
                        .await
                }
                Route::Borrowed => entry.extract_content(&content, PROBE_MIME, &config).await,
                Route::Path => entry.extract_path(file.path(), PROBE_MIME, &config).await,
            };
            document.unwrap();
            (thread::current().id(), cacheability::is_cacheable())
        }))
        .unwrap();
        let ran_on = probe.ran_on.lock().unwrap().expect("the probe ran");
        (ran_on != caller, cacheable)
    }

    #[test]
    fn a_cpu_bound_extractor_leaves_the_async_worker_only_for_large_inputs() {
        for route in [Route::Shared, Route::Borrowed, Route::Path] {
            let (offloaded, _) = run(route, OFFLOAD_MIN_TEXT_BYTES);
            assert!(offloaded, "{route:?}: a large input must leave the async worker");
            let (offloaded, _) = run(route, OFFLOAD_MIN_TEXT_BYTES - 1);
            assert!(!offloaded, "{route:?}: a small input stays on the caller");
        }
    }

    #[test]
    fn a_cache_invalidation_on_the_blocking_pool_reaches_the_caller() {
        for route in [Route::Shared, Route::Borrowed, Route::Path] {
            let (offloaded, cacheable) = run(route, OFFLOAD_MIN_TEXT_BYTES);
            assert!(offloaded, "{route:?}");
            assert!(!cacheable, "{route:?}");
        }
    }

    /// The borrowed route copies the payload only when it moves the read to the blocking pool, so
    /// one copy of `len` bytes shows that hop. `len` must be a length no other test copies.
    #[cfg(any(
        feature = "archives",
        all(feature = "email", feature = "html"),
        feature = "office",
        feature = "hwpx"
    ))]
    fn assert_reads_off_the_worker(mime_type: &str, extractor: &str, len: usize) {
        let mut registry = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut registry).unwrap();
        let entry = registry.get_registered(mime_type).unwrap();
        assert_eq!(entry.name(), extractor);
        let content = vec![b'a'; len];

        // The payload is not a valid document: the hop is taken before the read rejects it.
        let _ =
            block_on_shared_runtime(entry.extract_content(&content, mime_type, &ExtractionConfig::default())).unwrap();

        let copies = crate::core::io::COPIED_PAYLOAD_LENS
            .lock()
            .unwrap()
            .iter()
            .filter(|copied| **copied == len)
            .count();
        assert_eq!(copies, 1, "{extractor} must read off the async worker");
    }

    #[cfg(feature = "archives")]
    #[test]
    fn every_archive_container_is_read_off_the_async_worker() {
        assert_reads_off_the_worker("application/zip", "zip-extractor", 70_001);
        assert_reads_off_the_worker("application/x-tar", "tar-extractor", 70_003);
        assert_reads_off_the_worker("application/x-7z-compressed", "7z-extractor", 70_009);
        assert_reads_off_the_worker("application/gzip", "gzip-extractor", 70_019);
    }

    #[cfg(all(feature = "email", feature = "html"))]
    #[test]
    fn a_large_web_archive_is_decoded_off_the_async_worker() {
        assert_reads_off_the_worker("multipart/related", "mhtml-extractor", 70_039);
    }

    #[cfg(feature = "office")]
    #[test]
    fn a_shapefile_bundle_is_read_off_the_async_worker() {
        assert_reads_off_the_worker(
            crate::core::mime::SHAPEFILE_ZIP_MIME_TYPE,
            "shapefile-bundle-extractor",
            70_051,
        );
    }

    #[cfg(feature = "hwpx")]
    #[test]
    fn a_large_borrowed_hwpx_is_prepared_off_the_async_worker() {
        assert_reads_off_the_worker("application/haansofthwpx", "hwpx-extractor", 70_073);
    }

    #[test]
    fn every_built_in_extractor_is_cpu_bound_or_offloads_itself() {
        let mut registry = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut registry).unwrap();
        let entries = registry.entries();
        assert!(!entries.is_empty());

        for entry in &entries {
            let name = entry.name();
            assert_ne!(
                entry.is_cpu_bound(),
                SELF_OFFLOADING.contains(&name),
                "{name} must either declare is_cpu_bound() or offload itself, not both"
            );
        }
    }
}

#[cfg(feature = "office")]
mod cancelled_builtin {
    use super::*;

    mod records {
        dbase::dbase_record! {
            pub struct Name { pub name: String }
        }
    }

    pub(super) fn one_row_dbf() -> Vec<u8> {
        let table_info = dbase::TableWriterBuilder::new()
            .add_character_field("NAME".try_into().unwrap(), 8)
            .build_table_info();
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut file = dbase::File::create_new(&mut cursor, table_info).unwrap();
            file.append_records(&[records::Name {
                name: "alpha".to_string(),
            }])
            .unwrap();
        }
        cursor.into_inner()
    }

    /// The dBASE extractor never reads the token, so only the registry can report the cancellation.
    #[tokio::test]
    async fn the_registry_reports_a_cancelled_extraction_the_extractor_finished() {
        let content = one_row_dbf();
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let mut config = ExtractionConfig::default();
        config.runtime.cancel_token = Some(token);

        let direct = crate::extractors::DbfExtractor::new()
            .extract_content(&content, "application/vnd.dbf", &config)
            .await;
        assert!(direct.is_ok(), "{direct:?}");

        let mut registry = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut registry).unwrap();
        let routed = registry
            .get_registered("application/vnd.dbf")
            .unwrap()
            .extract_content(&content, "application/vnd.dbf", &config)
            .await;
        assert!(matches!(routed, Err(crate::XbergError::Cancelled)), "{routed:?}");
    }
}

mod table_cell_limit {
    use super::*;
    use crate::security::SecurityLimits;
    use crate::types::internal::InternalDocument;

    async fn extract(mime_type: &str, content: &[u8], max_table_cells: usize) -> crate::Result<InternalDocument> {
        let mut registry = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut registry).expect("built-ins register");
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_table_cells,
                ..Default::default()
            }),
            ..Default::default()
        };
        registry
            .get_registered(mime_type)
            .expect("built-in extractor")
            .extract_content(content, mime_type, &config)
            .await
    }

    async fn assert_limited(mime_type: &str, content: &[u8]) {
        let document = extract(mime_type, content, SecurityLimits::default().max_table_cells)
            .await
            .unwrap_or_else(|error| panic!("{mime_type}: {error}"));
        assert!(!document.tables.is_empty(), "{mime_type}: the fixture holds a table");

        match extract(mime_type, content, 1).await {
            Err(crate::XbergError::Security { message, .. }) => {
                assert!(message.contains("Table cell limit exceeded"), "{mime_type}: {message}");
            }
            other => panic!("{mime_type}: {:?}", other.map(|document| document.tables.len())),
        }
    }

    #[tokio::test]
    async fn a_djot_table_over_the_limit_is_a_security_error() {
        assert_limited("text/x-djot", b"| a | b |\n|---|---|\n| c | d |\n").await;
    }

    #[cfg(feature = "xml")]
    #[tokio::test]
    async fn a_docbook_table_over_the_limit_is_a_security_error() {
        assert_limited(
            "application/docbook+xml",
            b"<article><table><tgroup cols=\"2\"><tbody><row><entry>a</entry><entry>b</entry></row></tbody></tgroup>\
              </table></article>",
        )
        .await;
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn an_office_markup_table_over_the_limit_is_a_security_error() {
        assert_limited(
            "application/x-latex",
            b"\\begin{document}\n\\begin{tabular}{cc}\na & b \\\\\nc & d\n\\end{tabular}\n\\end{document}\n",
        )
        .await;
        assert_limited("text/vnd.typst", b"#table(columns: 2, [a], [b], [c], [d])\n").await;
        assert_limited(
            "application/rtf",
            b"{\\rtf1\\ansi\\trowd\\cellx3000\\cellx6000\\intbl a\\cell b\\cell\\row\\pard\\par}",
        )
        .await;
    }

    /// The short last row leaves the grid two positions wider than the cells AsciiDoc emits.
    #[tokio::test]
    async fn an_asciidoc_table_with_a_short_last_row_is_cut_only_past_the_limit() {
        let content = b"[cols=3]\n|===\n|a\n|b\n|c\n|d\n|e\n|===\n";
        let summary = |document: InternalDocument| {
            let cells: Vec<Vec<Vec<String>>> = document.tables.into_iter().map(|table| table.cells).collect();
            let warnings: Vec<String> = document
                .processing_warnings
                .into_iter()
                .map(|warning| warning.message.into_owned())
                .collect();
            (cells, warnings)
        };

        let (cells, warnings) = summary(extract("text/asciidoc", content, 4).await.expect("cut, not refused"));
        assert_eq!(cells, [vec![vec!["a", "b", "c"], vec!["d"]]]);
        assert_eq!(
            warnings,
            [
                "Table cells exceeded the 4-cell limit (`security_limits.max_table_cells`); the table stopped \
              at the limit and remaining cells or span positions were dropped"
            ]
        );

        let (cells, warnings) = summary(extract("text/asciidoc", content, 5).await.expect("fits"));
        assert_eq!(cells, [vec![vec!["a", "b", "c"], vec!["d", "e"]]]);
        assert_eq!(warnings, Vec::<String>::new());
    }

    /// Each attachment holds four cells: either fits in six, both do not.
    #[cfg(all(feature = "email", feature = "html"))]
    #[tokio::test]
    async fn an_email_skips_the_attachment_whose_table_no_longer_fits() {
        let message = b"Subject: tables\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=part\r\n\
\r\n\
--part\r\n\
Content-Type: text/plain\r\n\
\r\n\
See attached.\r\n\
--part\r\n\
Content-Type: text/html\r\n\
Content-Disposition: attachment; filename=first.html\r\n\
\r\n\
<!DOCTYPE html><html><body><table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table></body></html>\r\n\
--part\r\n\
Content-Type: text/html\r\n\
Content-Disposition: attachment; filename=second.html\r\n\
\r\n\
<!DOCTYPE html><html><body><table><tr><td>e</td><td>f</td></tr><tr><td>g</td><td>h</td></tr></table></body></html>\r\n\
--part--\r\n";

        let document = extract("message/rfc822", message, 6).await.expect("message");

        assert_eq!(document.tables.len(), 1);
        let warnings: Vec<&str> = document
            .processing_warnings
            .iter()
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            warnings,
            [
                "Skipped inlining attachment 'second.html': its tables exceed the remaining table-cell limit \
              (`security_limits.max_table_cells` is 6)"
            ]
        );
    }

    /// RST stops a table at the cell budget instead of failing.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn an_rst_table_over_the_limit_is_cut_with_a_warning() {
        let content = b"+---+---+\n| a | b |\n+---+---+\n| c | d |\n+---+---+\n";
        let whole = extract("text/x-rst", content, SecurityLimits::default().max_table_cells)
            .await
            .unwrap();
        assert_eq!(whole.tables.len(), 1);

        let cut = extract("text/x-rst", content, 1).await.unwrap();
        assert_eq!(cut.tables.len(), 0);
        let warnings: Vec<&str> = cut
            .processing_warnings
            .iter()
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            warnings,
            [
                "a table exceeded the maximum of 1 table cells (`security_limits.max_table_cells`); the table \
              stopped at the limit and remaining rows were not extracted"
            ]
        );
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn a_cad_or_database_table_over_the_limit_is_a_security_error() {
        assert_limited("application/vnd.dbf", &super::cancelled_builtin::one_row_dbf()).await;
        assert_limited(
            crate::core::mime::DXF_MIME_TYPE,
            b"0\nSECTION\n2\nENTITIES\n0\nLINE\n8\nWalls\n0\nENDSEC\n0\nEOF\n",
        )
        .await;
        assert_limited(
            crate::core::mime::IFC_MIME_TYPE,
            b"ISO-10303-21;\nHEADER;\nFILE_SCHEMA(('IFC4'));\nENDSEC;\nDATA;\n\
              #20=IFCWALL('3cUkl32yn9qRSPvBJVyWYp',$,'Wall A',$,$,$,$,'W-1',.NOTDEFINED.);\n\
              ENDSEC;\nEND-ISO-10303-21;\n",
        )
        .await;
        assert_limited(crate::core::mime::IGES_MIME_TYPE, &one_line_iges()).await;
    }

    /// One line entity in fixed 80-column records.
    #[cfg(feature = "office")]
    fn one_line_iges() -> Vec<u8> {
        let record = |payload: &str, section: char, sequence: u32| format!("{payload:<72}{section}{sequence:>7}\n");
        let first = format!(
            "{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}",
            110, 1, 0, 0, 0, 0, 0, 0, "00000000"
        );
        let second = format!(
            "{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:>8}{:<8}{:>8}",
            110, 0, 0, 1, 0, 0, 0, "", 0
        );
        let parameters = format!("{:<64}{:>8}", "110,0.0,0.0,0.0,1.0,1.0,0.0;", 1);
        [
            record("Part", 'S', 1),
            record("1H,,1H;;", 'G', 1),
            record(&first, 'D', 1),
            record(&second, 'D', 2),
            record(&parameters, 'P', 1),
            record("S0000001G0000001D0000002P0000001", 'T', 1),
        ]
        .concat()
        .into_bytes()
    }

    #[cfg(feature = "hwpx")]
    #[tokio::test]
    async fn an_hwpx_table_over_the_limit_is_a_security_error() {
        let cell = |text: &str| {
            format!("<hp:tc><hp:subList><hp:p><hp:run><hp:t>{text}</hp:t></hp:run></hp:p></hp:subList></hp:tc>")
        };
        let section = format!(
            r#"<hs:sec xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph" xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section"><hp:p><hp:run><hp:tbl><hp:tr>{}{}</hp:tr></hp:tbl></hp:run></hp:p></hs:sec>"#,
            cell("a"),
            cell("b")
        );
        let package = stored_zip(&[
            ("mimetype", "application/hwp+zip"),
            (
                "Contents/content.hpf",
                r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf"><opf:manifest><opf:item id="section0" href="Contents/section0.xml" media-type="application/xml"/></opf:manifest><opf:spine><opf:itemref idref="section0"/></opf:spine></opf:package>"#,
            ),
            ("Contents/section0.xml", &section),
        ]);

        assert_limited("application/hwp+zip", &package).await;
    }

    /// Spreadsheets skip a sheet that does not fit instead of failing.
    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    #[tokio::test]
    async fn an_xlsx_sheet_over_the_limit_is_skipped_with_a_warning() {
        const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
        let book = stored_zip(&[
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c><c r="B1" t="inlineStr"><is><t>b</t></is></c></row></sheetData></worksheet>"#,
            ),
        ]);
        let whole = extract(XLSX_MIME, &book, SecurityLimits::default().max_table_cells)
            .await
            .unwrap();
        assert_eq!(whole.tables.len(), 1);

        let skipped = extract(XLSX_MIME, &book, 1).await.unwrap();
        assert_eq!(skipped.tables.len(), 0);
        let warnings: Vec<&str> = skipped
            .processing_warnings
            .iter()
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            warnings,
            [
                "Sheet 'Sheet1' was skipped: its cells did not fit in the remaining table-cell budget \
              (`security_limits.max_table_cells` is 1); raise the limit to extract it"
            ]
        );
    }

    #[cfg(any(feature = "office", feature = "hwpx", feature = "excel", feature = "excel-wasm"))]
    fn stored_zip(members: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;

        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, contents) in members {
            writer.start_file(*name, options).expect("start member");
            writer.write_all(contents.as_bytes()).expect("write member");
        }
        writer.finish().expect("finish archive").into_inner()
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn an_epub_table_over_the_limit_is_a_security_error() {
        let book = stored_zip(&[
            (
                "META-INF/container.xml",
                r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "content.opf",
                r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Stock</dc:title></metadata><manifest><item id="c1" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "chapter.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><table><tr><td>a</td><td>b</td></tr></table></body></html>"#,
            ),
        ]);

        assert_limited("application/epub+zip", &book).await;
    }

    /// Spreadsheets, shapefile bundles and AsciiDoc cut their own tables with a warning, and PDF
    /// and image tables are not bounded.
    #[test]
    fn only_the_listed_extractors_opt_out_of_the_table_cell_limit() {
        let mut registry = DocumentExtractorRegistry::new();
        crate::extractors::register_built_ins(&mut registry).expect("built-ins register");

        for entry in registry.entries() {
            let opts_out = [
                "excel-extractor",
                "pdf-extractor",
                "image-extractor",
                "shapefile-bundle-extractor",
                "asciidoc-extractor",
            ]
            .contains(&entry.name());
            assert_eq!(entry.enforces_table_cell_limit(), !opts_out, "{}", entry.name());
        }
    }
}
