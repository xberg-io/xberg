use super::*;
use crate::core::config::OcrConfig;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use std::sync::Arc;

const BACKEND_NAME: &str = "document-level-tables-test-backend";

struct DocumentBackend;

impl Plugin for DocumentBackend {
    fn name(&self) -> &str {
        BACKEND_NAME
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

fn table(page_number: u32) -> crate::types::Table {
    crate::types::Table {
        cells: vec![vec!["name".to_string(), "total".to_string()]],
        page_number,
        ..Default::default()
    }
}

#[async_trait::async_trait]
impl OcrBackend for DocumentBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
        Err(crate::XbergError::Other(
            "this backend reads whole documents".to_string(),
        ))
    }
    async fn process_document(
        &self,
        _: &std::path::Path,
        _: &OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        Ok(crate::types::ExtractedDocument {
            content: "name total".to_string(),
            tables: vec![Arc::new(table(0)), Arc::new(table(2))],
            ..Default::default()
        })
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: true,
            ..Default::default()
        }
    }
}

#[tokio::test]
async fn a_document_level_read_keeps_the_backend_tables() {
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(
        DocumentBackend,
    )]));

    let result = extract_with_ocr(
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        Some(std::path::Path::new("scan.pdf")),
    )
    .await
    .expect("the document-level read succeeds");

    let pages: Vec<u32> = result.2.iter().map(|table| table.page_number).collect();
    assert_eq!(pages, [1, 2]);
    assert_eq!(result.2[1].cells, table(2).cells);
}
