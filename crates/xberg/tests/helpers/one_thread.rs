//! Blocking extraction for binaries whose frozen configs assume a one-thread process. The pools
//! are built once, so every extraction of such a binary goes through here.

use std::path::Path;
use xberg::{ExtractedDocument, ExtractionConfig, Result};

fn size_process() {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
}

pub fn extract_bytes_document_blocking(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    size_process();
    super::extract_bytes_document_blocking(content, mime_type, config)
}

pub fn extract_uri_document_blocking(
    path: impl AsRef<Path>,
    mime_type: Option<&str>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    size_process();
    super::extract_uri_document_blocking(path, mime_type, config)
}
