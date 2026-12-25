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

/// Cut `content` to `max` bytes, and drop the chunks and entities that would reach past its end.
fn truncate_output(result: &mut ExtractedDocument, max: usize) -> bool {
    if result.content.len() <= max {
        return false;
    }
    let end = result.content.floor_char_boundary(max);
    result.content.truncate(end);
    if let Some(chunks) = result.chunks.as_mut() {
        chunks.retain(|chunk| chunk.metadata.byte_end <= end);
        let total = chunks.len();
        for chunk in chunks {
            chunk.metadata.total_chunks = total;
        }
    }
    if let Some(entities) = result.entities.as_mut() {
        entities.retain(|entity| entity.end as usize <= end);
    }
    true
}

/// Re-extract `content` as plain text, recording `reason` (and any truncation to
/// `security_limits.max_content_size`) in the result's warnings.
pub(super) async fn extract_plain_text(
    content: &[u8],
    shared: Option<&bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
    reason: &str,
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
        let doc = match shared.filter(|shared| shared.len() == full_len) {
            Some(shared) => {
                let shared = if read.len() < full_len {
                    shared.slice(..read.len())
                } else {
                    shared.clone()
                };
                extractor.extract_shared(shared, mime_type, config).await?
            }
            None => extractor.extract_content(read, mime_type, config).await?,
        };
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
    let mut result = Box::pin(crate::core::pipeline::run_pipeline(doc, config)).await?;
    // Post-processors can still lengthen the content after the read was bounded. ~keep
    let output_cut = truncate_output(&mut result, max);
    if read.len() < full_len || output_cut {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            WARNING_SOURCE,
            format!("the plain-text content was truncated to {max} bytes (`security_limits.max_content_size`)"),
        );
    }
    Ok(result)
}

#[cfg(all(test, feature = "chunking", feature = "tokio-runtime"))]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_size_part_of_the_rendering_does_not_halve_the_read() {
        // 3000 bytes of every rendering are fixed, so 7000 bytes of input fit in 10000.
        let first = shorter_read(10_000, 13_000, 10_000, 0);
        assert_eq!(first, 7692);
        assert_eq!(shorter_read(first, first + 3000, 10_000, 1), 7000);
        assert_eq!(shorter_read(500, 1500, 400, 1), 250);
    }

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

        let result = extract_plain_text(source.as_bytes(), None, "application/xml", &config, "reason")
            .await
            .expect("plain-text recovery succeeds");

        assert_eq!(result.content.trim_end(), r"a\\b ".repeat(40).trim_end());
        let chunks = result.chunks.expect("chunking is configured");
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
