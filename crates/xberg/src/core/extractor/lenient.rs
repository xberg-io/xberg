//! Plain-text recovery for text-like documents whose structured parse fails (GH#2100, GH#2101).
//!
//! Both extraction entry points (bytes and file) route a failed extractor call through
//! [`recovery_reason`]; when it answers, [`extract_plain_text`] re-reads the raw content as plain
//! text. Plain text never expands entities or builds tables, so the security limits that tripped
//! are not weakened by recovering this way.

use crate::Result;
use crate::XbergError;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::core::mime::{GML_MIME_TYPE, GPX_MIME_TYPE, KML_MIME_TYPE, ODG_FLAT_MIME_TYPE};
use crate::extractors::security::{SecurityError, SecurityLimits};
use crate::plugins::InternalDocumentExtractor;
use crate::types::ExtractedDocument;
use crate::types::internal::InternalDocument;

/// `ProcessingWarning::source` for every warning recorded here. Part of the public result surface.
const WARNING_SOURCE: &str = "parse-fallback";

const STRUCTURED_MIMES: &[&str] = &[
    "application/json",
    "text/json",
    "application/csl+json",
    "application/geo+json",
    "application/vnd.geo+json",
    "application/x-ndjson",
    "application/jsonl",
    "application/x-jsonlines",
    "application/yaml",
    "application/x-yaml",
    "text/yaml",
    "text/x-yaml",
    "application/toml",
    "text/toml",
];

const XML_MIMES: &[&str] = &[
    "application/xml",
    "text/xml",
    KML_MIME_TYPE,
    GPX_MIME_TYPE,
    GML_MIME_TYPE,
    "image/svg+xml",
    "application/x-endnote+xml",
    ODG_FLAT_MIME_TYPE,
];

const CSV_MIMES: &[&str] = &["text/csv", "text/tab-separated-values"];

fn is_parse_recoverable(mime_type: &str) -> bool {
    STRUCTURED_MIMES.contains(&mime_type) || XML_MIMES.contains(&mime_type)
}

fn is_limit_recoverable(mime_type: &str) -> bool {
    is_parse_recoverable(mime_type) || is_csv_mime(mime_type)
}

pub(super) fn is_csv_mime(mime_type: &str) -> bool {
    CSV_MIMES.contains(&mime_type)
}

/// Why `error` from the extractor for `mime_type` may be recovered as plain text, as the
/// warning message to attach. `None` means the error must be returned unchanged.
pub(super) fn recovery_reason(error: &XbergError, mime_type: &str, config: &ExtractionConfig) -> Option<String> {
    if config.strict_parse {
        return None;
    }
    match error {
        XbergError::Parsing { message, .. } if is_parse_recoverable(mime_type) => Some(format!(
            "structured parsing of {mime_type} failed ({message}); the content was extracted as plain text"
        )),
        XbergError::Security { source, .. } if is_limit_recoverable(mime_type) => {
            let security = source.as_deref()?.downcast_ref::<SecurityError>()?;
            let limit = match security {
                SecurityError::EntityTooLong { .. } => "security_limits.max_entity_length",
                SecurityError::TooManyCells { .. } => "security_limits.max_table_cells",
                SecurityError::ContentTooLarge { .. } => "security_limits.max_content_size",
                _ => return None,
            };
            Some(format!(
                "{security}; `{limit}` tripped, so the content was extracted as plain text"
            ))
        }
        _ => None,
    }
}

fn max_content_size(config: &ExtractionConfig) -> usize {
    config.security_limits.as_ref().map_or_else(
        || SecurityLimits::default().max_content_size,
        |limits| limits.max_content_size,
    )
}

/// The most raw bytes recovery will read from a file: one past the content budget, so an
/// over-budget file is detected without being read in full.
pub(super) fn read_budget(config: &ExtractionConfig) -> u64 {
    (max_content_size(config) as u64).saturating_add(1)
}

fn truncate_on_char_boundary(content: &[u8], max: usize) -> &[u8] {
    let cut = &content[..max];
    match std::str::from_utf8(cut) {
        Err(error) if error.error_len().is_none() => &cut[..error.valid_up_to()],
        _ => cut,
    }
}

/// The number of bytes that `doc` renders to in the requested output format.
fn rendered_len(doc: &InternalDocument, config: &ExtractionConfig) -> usize {
    let mut doc = doc.clone();
    doc.escape_markdown = config.escape_markdown;
    let result = crate::extraction::derive::derive_extraction_result(doc, false, config.output_format.clone());
    result.formatted_content.as_ref().unwrap_or(&result.content).len()
}

/// How many bytes to read when `kept` of them rendered to `rendered`, more than `max`. The first
/// round scales by the growth. The next ones take off the excess, because scaling never gets under
/// the budget when part of the rendering has a fixed size. Later ones halve, which bounds the
/// number of renderings.
fn shorter_read(kept: usize, rendered: usize, max: usize, round: u32) -> usize {
    let shorter = match round {
        0 => usize::try_from(kept as u128 * max as u128 / rendered as u128).unwrap_or(kept),
        1..=3 => kept
            .checked_sub(rendered.saturating_sub(max))
            .filter(|&left| left > 0)
            .unwrap_or(kept / 2),
        _ => kept / 2,
    };
    shorter.min(kept.saturating_sub(1))
}

fn cut_text(text: &mut String, max: usize) {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
    }
}

/// Cut the content of `result` to `max` bytes, and with it everything that holds or addresses
/// that text: the chunks, the page boundaries, the pages and the entities. The elements and the
/// document structure repeat the text in pieces of their own, so they are left out.
fn cut_result(result: &mut ExtractedDocument, max: usize) {
    cut_text(&mut result.content, max);
    let end = result.content.len();
    if let Some(formatted) = result.formatted_content.as_mut() {
        cut_text(formatted, end);
    }
    result.chunks.retain(|chunk| chunk.metadata.byte_start < end);
    let total_chunks = result.chunks.len();
    for chunk in &mut result.chunks {
        chunk.metadata.total_chunks = total_chunks;
        let overshoot = chunk.metadata.byte_end.saturating_sub(end);
        if overshoot > 0 {
            let kept = chunk.content.len().saturating_sub(overshoot);
            cut_text(&mut chunk.content, kept);
            chunk.metadata.byte_end = end;
            // Both describe the uncut text. ~keep
            chunk.metadata.token_count = None;
            chunk.embedding = None;
            chunk.sparse_embedding = None;
            chunk.late_interaction = None;
        }
    }
    let boundaries = result
        .metadata
        .pages
        .as_mut()
        .and_then(|pages| pages.boundaries.as_mut());
    if let Some(boundaries) = boundaries {
        boundaries.retain(|boundary| boundary.byte_start < end);
        for boundary in boundaries {
            boundary.byte_end = boundary.byte_end.min(end);
        }
    }
    for page in result.pages.iter_mut().flatten() {
        cut_text(&mut page.content, end);
    }
    result.entities.retain(|entity| entity.end as usize <= end);
    result.elements = Vec::new();
    result.document = None;
    result.internal_document = None;
}

/// Read `shared`, or else `content`, with `extractor`, returning a panic in it as an error.
async fn read_contained(
    extractor: &dyn InternalDocumentExtractor,
    content: &[u8],
    shared: Option<bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let extraction = async {
        match shared {
            Some(shared) => extractor.extract_shared(shared, mime_type, config).await,
            None => extractor.extract_content(content, mime_type, config).await,
        }
    };
    crate::core::runtime::contain_panic("extractor", extraction).await?
}

/// Re-extract `content` as plain text, recording `reason` (and any truncation to
/// `security_limits.max_content_size`) in the result's warnings.
pub(super) async fn extract_plain_text(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    reason: &str,
    supplement: Option<&super::DocumentSupplement>,
) -> Result<ExtractedDocument> {
    let max = max_content_size(config);
    let full_len = content.len();
    let mut read = if full_len > max {
        truncate_on_char_boundary(content, max)
    } else {
        content
    };

    let extractor = crate::extractors::text::PlainTextExtractor::new();
    let mut round = 0;
    // Rendering can lengthen the text (Markdown escaping), so the output is bounded as well as the
    // input. Less is read, not the output cut, so that chunks and offsets describe the content. ~keep
    let mut doc = loop {
        let shared = shared.filter(|shared| shared.len() == full_len).map(|shared| {
            if read.len() < full_len {
                shared.slice(..read.len())
            } else {
                shared.clone()
            }
        });
        let doc = read_contained(&extractor, read, shared, mime_type, config).await?;
        if read.is_empty() || config.output_format == OutputFormat::Plain {
            break doc;
        }
        let rendered = rendered_len(&doc, config);
        if rendered <= max {
            break doc;
        }
        read = truncate_on_char_boundary(read, shorter_read(read.len(), rendered, max, round));
        round += 1;
    };
    crate::core::diagnostics::push_warning(&mut doc.processing_warnings, WARNING_SOURCE, reason);
    super::file::ensure_builtin_extraction_method(&mut doc, true);
    if let Some(supplement) = supplement {
        supplement.apply(&mut doc);
    }
    let mut result = Box::pin(crate::core::pipeline::run_pipeline(doc, config)).await?;
    // Post-processors can still lengthen the content after the read was bounded. ~keep
    let output_cut = result.content.len() > max;
    if output_cut {
        cut_result(&mut result, max);
    }
    if read.len() < full_len || output_cut {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            WARNING_SOURCE,
            format!("the plain-text content was truncated to {max} bytes (`security_limits.max_content_size`)"),
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Plugin;

    struct PanickingExtractor;

    impl Plugin for PanickingExtractor {
        fn name(&self) -> &str {
            "panicking"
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

    #[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
    #[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
    impl InternalDocumentExtractor for PanickingExtractor {
        async fn extract_content(&self, _: &[u8], _: &str, _: &ExtractionConfig) -> Result<InternalDocument> {
            panic!("boom")
        }

        fn supported_mime_types(&self) -> &[&str] {
            &["text/plain"]
        }
    }

    #[test]
    fn a_panic_in_the_plain_text_read_is_returned_as_an_error() {
        let config = ExtractionConfig::default();
        for shared in [None, Some(bytes::Bytes::from_static(b"text"))] {
            let result = futures::executor::block_on(read_contained(
                &PanickingExtractor,
                b"text",
                shared,
                "text/plain",
                &config,
            ));
            assert!(
                matches!(&result, Err(XbergError::Other(text)) if text == "internal error in extractor: boom"),
                "{result:?}"
            );
        }
    }

    #[test]
    fn a_cut_result_holds_nothing_past_the_cut() {
        let entity = |start, end| crate::types::Entity {
            category: crate::types::EntityCategory::Person,
            text: "Ada".to_string(),
            start,
            end,
            confidence: None,
        };
        let mut result = ExtractedDocument {
            content: "Ada and Ada".to_string(),
            entities: vec![entity(0, 3), entity(8, 11)],
            elements: vec![crate::types::Element {
                element_id: "e1".to_string(),
                element_type: crate::types::ElementType::NarrativeText,
                text: "Ada and Ada".to_string(),
                metadata: crate::types::ElementMetadata {
                    page_number: None,
                    filename: None,
                    coordinates: None,
                    element_index: None,
                    additional: Default::default(),
                },
            }],
            document: Some(Default::default()),
            ..Default::default()
        };

        cut_result(&mut result, 5);

        assert_eq!(result.content, "Ada a");
        assert_eq!(result.entities, vec![entity(0, 3)]);
        assert!(result.elements.is_empty());
        assert!(result.document.is_none());
    }

    #[cfg(feature = "chunking")]
    #[tokio::test]
    async fn chunks_end_where_the_cut_content_ends() {
        let source = b"<root><a>text</root";
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: source.len(),
                ..Default::default()
            }),
            chunking: Some(crate::core::config::ChunkingConfig {
                max_size: 8,
                overlap: 0,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extract_plain_text(source, None, "application/xml", &config, "reason", None)
            .await
            .unwrap();

        // One byte of input less would be read if the whole text had to fit with its escapes.
        assert_eq!(result.content.trim_end(), r"\<root\>\<a\>text");
        let chunks = result.chunks;
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(chunk.metadata.byte_end <= result.content.len(), "{chunk:?}");
            assert!(result.content.contains(&chunk.content), "{chunk:?}");
            assert_eq!(chunk.metadata.total_chunks, chunks.len());
        }
    }

    #[test]
    fn a_fixed_size_part_of_the_rendering_does_not_halve_the_read() {
        // 3000 bytes of every rendering are fixed, so 7000 bytes of input fit in 10000.
        let first = shorter_read(10_000, 13_000, 10_000, 0);
        assert_eq!(first, 7692);
        assert_eq!(shorter_read(first, first + 3000, 10_000, 1), 7000);
        assert_eq!(shorter_read(500, 1500, 400, 1), 250);
    }

    #[cfg(feature = "chunking")]
    #[tokio::test]
    async fn chunks_stay_inside_content_that_rendering_would_push_over_the_budget() {
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: 200,
                ..SecurityLimits::default()
            }),
            chunking: Some(crate::ChunkingConfig {
                max_size: 50,
                overlap: 0,
                trim: true,
                chunker_type: crate::ChunkerType::Text,
                ..Default::default()
            }),
            output_format: OutputFormat::Markdown,
            ..ExtractionConfig::default()
        };
        // Markdown writes each backslash twice, so 200 bytes of this render to about 250.
        let source = r"a\b ".repeat(50);

        let result = extract_plain_text(source.as_bytes(), None, "application/xml", &config, "reason", None)
            .await
            .expect("plain-text recovery succeeds");

        assert_eq!(result.content.trim_end(), r"a\\b ".repeat(40).trim_end());
        let chunks = result.chunks;
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(chunk.metadata.byte_end <= result.content.len(), "{:?}", chunk.metadata);
            assert!(result.content.contains(&chunk.content), "{:?}", chunk.content);
        }
        assert!(
            result
                .processing_warnings
                .iter()
                .any(|warning| warning.message.contains("truncated to 200 bytes"))
        );
    }
}
