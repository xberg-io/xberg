//! Core OPML extractor implementation.
//!
//! This module provides the main `OpmlExtractor` struct and implements the
//! `Plugin` and `DocumentExtractor` traits for OPML document processing.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use crate::types::metadata::Metadata;
#[cfg(feature = "office")]
use crate::types::metadata_keys;
use async_trait::async_trait;

#[cfg(feature = "office")]
use super::parser;

/// OPML format extractor.
///
/// Extracts outline structure and metadata from OPML documents using native Rust parsing.
#[cfg_attr(alef, alef(skip))]
pub struct OpmlExtractor;

impl OpmlExtractor {
    /// Create a new OPML extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for OpmlExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for OpmlExtractor {
    fn name(&self) -> &str {
        "opml-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg(feature = "office")]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for OpmlExtractor {
    #[cfg_attr(
        feature = "otel",
        tracing::instrument(
            skip(self, content, config),
            fields(
                { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
                { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
            )
        )
    )]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!(format = "opml", size_bytes = content.len(), "extraction starting");
        let mut budget = SecurityBudget::from_config(config);
        let mut metadata_map = parser::extract_metadata(content, &mut budget)?;

        let meta_title = metadata_map
            .remove(metadata_keys::TITLE)
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_created_by = metadata_map
            .remove(metadata_keys::OWNER_NAME)
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let date_created = metadata_map
            .remove(metadata_keys::DATE_CREATED)
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let date_modified = metadata_map
            .remove(metadata_keys::DATE_MODIFIED)
            .and_then(|v| v.as_str().map(|s| s.to_string()));

        let prose_paragraphs = config.output_format != crate::core::config::OutputFormat::Plain;
        let mut doc = parser::build_internal_document(content, &mut budget, prose_paragraphs)?;
        doc.mime_type = mime_type.to_string();
        doc.metadata = Metadata {
            title: meta_title,
            created_by: meta_created_by,
            additional: metadata_map,
            ..Default::default()
        };
        if let Some(date) = date_created {
            crate::extractors::frontmatter_utils::set_created_date(&mut doc.metadata, &date);
        }
        if let Some(date) = date_modified {
            crate::extractors::frontmatter_utils::set_modified_date(&mut doc.metadata, &date);
        }

        tracing::debug!(
            element_count = doc.elements.len(),
            format = "opml",
            "extraction complete"
        );
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/xml+opml"]
    }

    fn priority(&self) -> i32 {
        55
    }
}

#[cfg(all(test, feature = "office"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn should_report_the_head_dates_as_rfc3339() {
        let opml = br#"<opml version="2.0"><head>
            <dateCreated>Tue, 05 Mar 2024 10:30:00 GMT</dateCreated>
            <dateModified>2024-03-06</dateModified>
        </head><body><outline text="Item" /></body></opml>"#;

        let document = OpmlExtractor::new()
            .extract_content(opml, "application/xml+opml", &ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        assert_eq!(
            document.metadata.created_at.as_deref(),
            Some("2024-03-05T10:30:00+00:00")
        );
        assert_eq!(document.metadata.modified_at.as_deref(), Some("2024-03-06T00:00:00Z"));
    }

    #[test]
    fn test_opml_extractor_plugin_interface() {
        let extractor = OpmlExtractor::new();
        assert_eq!(extractor.name(), "opml-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 55);
        assert!(!extractor.supported_mime_types().is_empty());
    }

    #[test]
    fn test_opml_extractor_default() {
        let extractor = OpmlExtractor;
        assert_eq!(extractor.name(), "opml-extractor");
    }

    #[tokio::test]
    async fn test_opml_extractor_initialize_shutdown() {
        let extractor = OpmlExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_opml_supported_mime_types() {
        let extractor = OpmlExtractor::new();
        assert_eq!(extractor.supported_mime_types(), &["application/xml+opml"]);
    }

    #[tokio::test]
    async fn test_opml_extractor_async_extraction() {
        let extractor = OpmlExtractor::new();
        let opml = br#"<?xml version="1.0"?>
<opml version="2.0">
  <head>
    <title>Async Test</title>
  </head>
  <body>
    <outline text="Item" />
  </body>
</opml>"#;

        let result = extractor
            .extract_content(opml, "text/x-opml", &ExtractionConfig::default())
            .await
            .expect("Should extract OPML asynchronously");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/x-opml");
        assert!(result.content.contains("Item"));
        assert_eq!(result.metadata.title.as_deref(), Some("Async Test"));
    }
}
