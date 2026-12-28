//! Unix mbox mail stores. Each message is decoded by the EML extractor.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::SyncExtractor;
use crate::extractors::security::{SecurityError, SecurityLimits};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{EmailExtractionResult, ProcessingWarning};
use async_trait::async_trait;
use std::borrow::Cow;

/// Extract messages from an mbox mail store.
#[cfg_attr(alef, alef(skip))]
pub(crate) struct MboxExtractor;

impl Plugin for MboxExtractor {
    fn name(&self) -> &str {
        "mbox-extractor"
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

/// Split conventional mbox envelopes and undo mboxrd's escaped body lines.
/// Keep the original line endings for the MIME parser.
fn parse_messages(
    content: &[u8],
    limits: &SecurityLimits,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<(Vec<EmailExtractionResult>, Vec<ProcessingWarning>)> {
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ContentTooLarge {
            size: content.len(),
            max: limits.max_archive_size,
        }
        .into());
    }
    let mut messages = Vec::new();
    let mut warnings = Vec::new();
    let mut message = Vec::new();
    let mut started = false;
    let mut in_body = false;
    let max_messages = limits.max_files_in_archive.min(limits.max_iterations);
    let mut finish = |message: &mut Vec<u8>| -> Result<()> {
        crate::cancellation::check_stopped(cancel)?;
        if messages.len() >= max_messages {
            return Err(SecurityError::TooManyFiles {
                count: messages.len().saturating_add(1),
                max: max_messages,
            }
            .into());
        }
        let parsed = crate::extraction::email::extract_email_content(message, "message/rfc822", None, limits, cancel)?;
        messages.push(parsed.result);
        warnings.extend(parsed.warnings);
        message.clear();
        Ok(())
    };
    for line in content.split_inclusive(|byte| *byte == b'\n') {
        if crate::core::mime::is_mbox_envelope(line) {
            if started {
                finish(&mut message)?;
            }
            started = true;
            in_body = false;
            continue;
        }
        if !started {
            return Err(crate::XbergError::validation(
                "Mbox must begin with a mail envelope".to_string(),
            ));
        }
        let bare = line.trim_ascii_end();
        if !in_body && bare.is_empty() {
            in_body = true;
        }
        // mboxrd quotes each body line matching ^>*From with one additional '>'.
        let quotes = line.iter().take_while(|byte| **byte == b'>').count();
        let line = if in_body && quotes > 0 && line[quotes..].starts_with(b"From ") {
            &line[1..]
        } else {
            line
        };
        message.extend_from_slice(line);
    }
    if started {
        finish(&mut message)?;
    } else {
        return Err(crate::XbergError::validation("Mbox is empty".to_string()));
    }
    Ok((messages, warnings))
}

fn build_document(
    messages: &[EmailExtractionResult],
    warnings: Vec<ProcessingWarning>,
    mime_type: &str,
) -> InternalDocument {
    let mut doc = InternalDocument::new("mbox");
    doc.mime_type = mime_type.to_string();
    for message in messages {
        let text = crate::extraction::transform::normalize_line_endings(
            &crate::extraction::email::build_email_text_output(message),
        )
        .into_owned();
        for paragraph in text.split("\n\n").map(str::trim).filter(|text| !text.is_empty()) {
            doc.push_element(InternalElement::text(ElementKind::Paragraph, paragraph, 0));
        }
    }
    doc.metadata.additional.insert(
        Cow::Borrowed(crate::types::metadata_keys::MESSAGE_COUNT),
        serde_json::json!(messages.len()),
    );
    doc.processing_warnings.extend(warnings);
    doc
}

impl SyncExtractor for MboxExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let limits = config.security_limits.clone().unwrap_or_default();
        let (messages, warnings) = parse_messages(content, &limits, config.runtime.cancel_token.as_ref())?;
        Ok(build_document(&messages, warnings, mime_type))
    }
}

async fn extract_with_owner(
    content: &[u8],
    owner: Option<bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let limits = config.security_limits.clone().unwrap_or_default();
    let (messages, warnings) = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let content = crate::core::io::owned_or_copy(owner, content);
            let (limits, cancel) = (limits.clone(), config.runtime.cancel_token.clone());
            move || parse_messages(&content, &limits, cancel.as_ref())
        },
        || parse_messages(content, &limits, config.runtime.cancel_token.as_ref()),
    )
    .await?;
    let mut doc = build_document(&messages, warnings, mime_type);
    if config.max_archive_depth > 0 {
        let attachments: Vec<_> = messages.into_iter().flat_map(|message| message.attachments).collect();
        let (children, warnings) =
            crate::extractors::email::extract_attachment_children(&attachments, &config.child_for_container()).await;
        if !children.is_empty() {
            doc.children = Some(children);
        }
        doc.processing_warnings.extend(warnings);
    }
    Ok(doc)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for MboxExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_with_owner(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_with_owner(&content, Some(content.clone()), mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/mbox"]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAILBOX: &[u8] = b"From alice@example.org Sat Jan  1 00:00:00 2022\nFrom: Alice <alice@example.org>\nSubject: First note\n\nFirst body\n>From quoted line\n>>From nested line\n\nFrom bob@example.org Sun Jan  2 00:00:00 2022\nFrom: Bob <bob@example.org>\nSubject: Second note\n\nSecond body\n";

    #[test]
    fn mbox_preserves_messages_and_unescapes_body_lines() {
        let (messages, _) = parse_messages(MAILBOX, &SecurityLimits::default(), None).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].subject.as_deref(), Some("First note"));
        assert!(messages[0].content.contains("\nFrom quoted line"));
        assert!(messages[0].content.contains("\n>From nested line"));
        assert_eq!(messages[1].subject.as_deref(), Some("Second note"));
        assert_eq!(
            crate::core::mime::detect_mime_type_from_bytes(MAILBOX).unwrap(),
            "application/mbox"
        );
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn mbox_extract_file_routes_all_messages_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("observatory.mbox");
        std::fs::write(&path, MAILBOX).unwrap();
        let result = crate::core::extractor::extract_file(&path, None, &ExtractionConfig::default())
            .await
            .unwrap();
        assert_eq!(result.mime_type, "application/mbox");
        let first = result.content.find("First body").expect("first message body");
        let second = result.content.find("Second body").expect("second message body");
        assert!(first < second);
        assert_eq!(
            result.metadata.additional[crate::types::metadata_keys::MESSAGE_COUNT],
            2
        );
    }

    #[test]
    fn mbox_obeys_message_and_size_limits() {
        let limits = SecurityLimits {
            max_files_in_archive: 1,
            ..SecurityLimits::default()
        };
        assert!(parse_messages(MAILBOX, &limits, None).is_err());
        let limits = SecurityLimits {
            max_archive_size: MAILBOX.len() - 1,
            ..SecurityLimits::default()
        };
        assert!(parse_messages(MAILBOX, &limits, None).is_err());
        assert!(parse_messages(b"From ordinary prose\n", &SecurityLimits::default(), None).is_err());
    }
}
