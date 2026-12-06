//! Helper functions and utilities for extraction operations.
//!
//! This module provides shared utilities used across extraction modules.

use crate::Result;
use crate::plugins::InternalDocumentExtractor;
use std::sync::Arc;

/// Get an extractor from the registry.
///
/// This function acquires the registry read lock and retrieves the appropriate
/// extractor for the given MIME type.
///
/// When the `otel` feature is enabled, the returned extractor is wrapped in an
/// [`InstrumentedExtractor`](crate::plugins::extractor::instrumented::InstrumentedExtractor)
/// that adds tracing spans and metrics automatically.
///
/// # Performance
///
/// RwLock read + HashMap lookup is ~100ns, fast enough without caching.
/// Removed thread-local cache to avoid Tokio work-stealing scheduler issues.
pub(crate) fn get_extractor_with_layout_pages(
    mime_type: &str,
    pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
) -> Result<(Arc<dyn InternalDocumentExtractor>, bool)> {
    let registry = crate::plugins::registry::get_document_extractor_registry();
    let registry_read = registry.read();
    let extractor = registry_read.get_registered(mime_type)?;
    let extractor = match pages {
        Some(pages) => extractor.with_layout_pages(pages)?,
        None => extractor,
    };
    let is_builtin = extractor.is_builtin();
    let extractor: Arc<dyn InternalDocumentExtractor> = Arc::new(extractor);

    #[cfg(feature = "otel")]
    {
        Ok((
            Arc::new(crate::plugins::extractor::instrumented::InstrumentedExtractor::new(
                extractor,
            )),
            is_builtin,
        ))
    }

    #[cfg(not(feature = "otel"))]
    {
        Ok((extractor, is_builtin))
    }
}
