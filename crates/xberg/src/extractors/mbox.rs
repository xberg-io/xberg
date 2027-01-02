//! Unix mbox mail stores. Each message is decoded by the EML extractor.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::SyncExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError};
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

struct ParsedMailbox {
    messages: Vec<EmailExtractionResult>,
    nested_messages: Vec<crate::extraction::email::NestedMessagePayload>,
    nested_message_owners: Vec<usize>,
    warnings: Vec<ProcessingWarning>,
}

#[cfg(all(test, async_native))]
mod offload_probe {
    use std::sync::Mutex;
    use std::thread::ThreadId;

    #[derive(Default)]
    struct Probe {
        armed_for: Option<usize>,
        runs: Vec<ThreadId>,
    }

    static PROBE: Mutex<Probe> = Mutex::new(Probe {
        armed_for: None,
        runs: Vec::new(),
    });

    pub(super) fn arm(input_len: usize) {
        let mut probe = PROBE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            probe.armed_for.is_none(),
            "an Mbox offload observation is already armed"
        );
        assert!(
            probe.runs.is_empty(),
            "the previous Mbox offload observation was not consumed"
        );
        probe.armed_for = Some(input_len);
    }

    pub(super) fn record(input_len: usize) {
        let mut probe = PROBE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if probe.armed_for == Some(input_len) {
            probe.runs.push(std::thread::current().id());
        }
    }

    pub(super) fn take(input_len: usize) -> Vec<ThreadId> {
        let mut probe = PROBE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            probe.armed_for,
            Some(input_len),
            "the Mbox offload observation was not armed"
        );
        probe.armed_for = None;
        std::mem::take(&mut probe.runs)
    }
}

/// Split conventional mbox envelopes and undo mboxrd's escaped body lines.
/// Keep the original line endings for the MIME parser.
fn parse_messages(content: &[u8], config: &ExtractionConfig, include_nested: bool) -> Result<ParsedMailbox> {
    #[cfg(all(test, async_native))]
    offload_probe::record(content.len());

    let limits = config.security_limits.clone().unwrap_or_default();
    let cancel = config.runtime.cancel_token.as_ref();
    if content.len() > limits.max_archive_size {
        return Err(SecurityError::ContentTooLarge {
            size: content.len(),
            max: limits.max_archive_size,
        }
        .into());
    }
    let mut mailbox = ParsedMailbox {
        messages: Vec::new(),
        nested_messages: Vec::new(),
        nested_message_owners: Vec::new(),
        warnings: Vec::new(),
    };
    let mut message = Vec::new();
    let mut started = false;
    let mut in_body = false;
    let max_messages = limits.max_files_in_archive.min(limits.max_iterations);
    let mut finish = |message: &mut Vec<u8>| -> Result<()> {
        crate::cancellation::check_stopped(cancel)?;
        if mailbox.messages.len() >= max_messages {
            return Err(SecurityError::TooManyFiles {
                count: mailbox.messages.len().saturating_add(1),
                max: max_messages,
            }
            .into());
        }
        let parsed = if include_nested {
            crate::extraction::email::extract_email_content_with_nested(
                message,
                "message/rfc822",
                None,
                config.max_embedded_file_bytes,
                &limits,
                cancel,
            )?
        } else {
            crate::extraction::email::extract_email_content(message, "message/rfc822", None, &limits, cancel)?
        };
        let message_index = mailbox.messages.len();
        mailbox
            .nested_message_owners
            .extend(std::iter::repeat_n(message_index, parsed.nested_messages.len()));
        mailbox.messages.push(parsed.result);
        mailbox.nested_messages.extend(parsed.nested_messages);
        mailbox.warnings.extend(parsed.warnings);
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
        let line = if in_body && crate::core::mime::is_mboxrd_quoted_line(line) {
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
    Ok(mailbox)
}

fn build_document(
    messages: &[EmailExtractionResult],
    warnings: Vec<ProcessingWarning>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let mut budget = SecurityBudget::from_config(config);
    let mut doc = InternalDocument::new("mbox");
    doc.mime_type = mime_type.to_string();
    for message in messages {
        let text = crate::extraction::transform::normalize_line_endings(
            &crate::extraction::email::build_email_text_output(message),
        )
        .into_owned();
        for paragraph in text.split("\n\n").map(str::trim).filter(|text| !text.is_empty()) {
            // Headers and body share the mailbox's output budget across messages.
            budget.account_text(paragraph.len())?;
            doc.push_element(InternalElement::text(ElementKind::Paragraph, paragraph, 0));
        }
    }
    doc.metadata.additional.insert(
        Cow::Borrowed(crate::types::metadata_keys::MESSAGE_COUNT),
        serde_json::json!(messages.len()),
    );
    doc.processing_warnings.extend(warnings);
    Ok(doc)
}

impl SyncExtractor for MboxExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let mailbox = parse_messages(content, config, false)?;
        build_document(&mailbox.messages, mailbox.warnings, mime_type, config)
    }
}

async fn extract_with_owner(
    content: &[u8],
    owner: Option<bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let include_nested = config.max_archive_depth > 0;
    let mailbox = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let content = crate::core::io::owned_or_copy(owner, content);
            let config = config.clone();
            move || parse_messages(&content, &config, include_nested)
        },
        || parse_messages(content, config, include_nested),
    )
    .await?;
    let mut doc = build_document(&mailbox.messages, mailbox.warnings, mime_type, config)?;
    if include_nested {
        // Both sorts of child share the mailbox's remaining depth and byte budget.
        let child_config = config.child_for_container();
        let mut attachments = Vec::new();
        let mut attachment_owners = Vec::new();
        for (message_index, message) in mailbox.messages.into_iter().enumerate() {
            for (attachment_index, attachment) in message.attachments.into_iter().enumerate() {
                attachment_owners.push((message_index, attachment_index));
                attachments.push(attachment);
            }
        }
        let (attachments, warnings) =
            crate::extractors::email::extract_indexed_attachment_children(&attachments, &child_config).await;
        let mut children = Vec::with_capacity(attachments.len());
        for (index, mut child) in attachments {
            let (message_index, attachment_index) = attachment_owners[index];
            // Filenames can repeat within and across messages. Keep the original
            // filename as the last component and leave descendants untouched.
            child.path = format!("message_{message_index}/attachment_{attachment_index}/{}", child.path);
            children.push(child);
        }
        let (nested, nested_warnings) =
            crate::extractors::email::extract_indexed_nested_message_children(&mailbox.nested_messages, &child_config)
                .await;
        for (index, mut child) in nested {
            let message_index = mailbox.nested_message_owners[index];
            child.path = format!("message_{message_index}/{}", child.path);
            children.push(child);
        }
        if !children.is_empty() {
            doc.children = Some(children);
        }
        doc.processing_warnings.extend(warnings);
        doc.processing_warnings.extend(nested_warnings);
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
    use crate::extractors::security::SecurityLimits;

    const MAILBOX: &[u8] = b"From alice@example.org Sat Jan  1 00:00:00 2022\nFrom: Alice <alice@example.org>\nSubject: First note\n\nFirst body\n>From quoted line\n>>From nested line\n\nFrom bob@example.org Sun Jan  2 00:00:00 2022\nFrom: Bob <bob@example.org>\nSubject: Second note\n\nSecond body\n";

    #[test]
    fn mbox_preserves_messages_and_unescapes_body_lines() {
        let messages = parse_messages(MAILBOX, &ExtractionConfig::default(), false)
            .unwrap()
            .messages;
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

    #[cfg(async_native)]
    #[test]
    fn mbox_extraction_uses_the_cpu_offload_threshold_for_borrowed_and_shared_inputs() {
        use crate::core::runtime::{OFFLOAD_MIN_TEXT_BYTES, block_on_shared_runtime};
        use std::thread;

        #[derive(Clone, Copy, Debug)]
        enum Route {
            Borrowed,
            Shared,
        }

        fn ordinary_mailbox_of_len(len: usize) -> Vec<u8> {
            let mut mailbox = b"From alice@example.org Sat Jan  1 00:00:00 2022\n\
From: Alice <alice@example.org>\n\
Subject: Ordinary mailbox\n\n"
                .to_vec();
            assert!(len >= mailbox.len(), "the requested size must fit the message headers");
            let line = b"Ordinary mailbox line.\n";
            while mailbox.len() + line.len() <= len {
                mailbox.extend_from_slice(line);
            }
            mailbox.resize(len, b'x');
            mailbox
        }

        for (len, should_offload) in [(OFFLOAD_MIN_TEXT_BYTES - 1, false), (OFFLOAD_MIN_TEXT_BYTES, true)] {
            let mailbox = ordinary_mailbox_of_len(len);
            assert_eq!(mailbox.len(), len);
            for route in [Route::Borrowed, Route::Shared] {
                let config = ExtractionConfig::default();
                offload_probe::arm(len);
                let outcome = block_on_shared_runtime(async {
                    let caller = thread::current().id();
                    let result = match route {
                        Route::Borrowed => {
                            MboxExtractor
                                .extract_content(&mailbox, "application/mbox", &config)
                                .await
                        }
                        Route::Shared => {
                            MboxExtractor
                                .extract_shared(bytes::Bytes::copy_from_slice(&mailbox), "application/mbox", &config)
                                .await
                        }
                    };
                    (caller, result)
                });
                let observed_threads = offload_probe::take(len);
                let (caller, document) = outcome.expect("the shared runtime is available");
                let document = document.expect("the generated mailbox is valid");
                assert_eq!(
                    observed_threads.len(),
                    1,
                    "{route:?} must produce exactly one fresh parser observation"
                );
                let ran_on = observed_threads[0];

                assert_eq!(
                    ran_on != caller,
                    should_offload,
                    "{route:?} input at {len} bytes must follow the configured threshold"
                );
                assert_eq!(
                    document.metadata.additional[crate::types::metadata_keys::MESSAGE_COUNT],
                    1
                );
                assert!(
                    document
                        .elements
                        .iter()
                        .any(|element| element.text.contains("Ordinary mailbox line.")),
                    "the real parser must retain ordinary message content"
                );
            }
        }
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

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn mbox_attachment_paths_keep_message_identity_on_repeat_extraction() {
        let mailbox = b"From first@example.org Sat Jan  1 00:00:00 2022\r\n\
From: first@example.org\r\n\
Subject: First\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=first\r\n\r\n\
--first\r\nContent-Type: text/plain\r\n\r\nFirst body.\r\n\
--first\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nAlpha payload.\r\n\
--first--\r\n\
From second@example.org Sat Jan  1 00:00:00 2022\r\n\
From: second@example.org\r\n\
Subject: Second\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=second\r\n\r\n\
--second\r\nContent-Type: text/plain\r\n\r\nSecond body.\r\n\
--second\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=notes.txt\r\n\r\nBeta payload.\r\n\
--second--\r\n";
        let config = ExtractionConfig {
            max_archive_depth: 1,
            use_cache: false,
            ..Default::default()
        };
        let mut previous = None;
        for _ in 0..2 {
            let doc = MboxExtractor
                .extract_content(mailbox, "application/mbox", &config)
                .await
                .unwrap();
            let children = doc.children.unwrap();
            let entries: Vec<_> = children
                .iter()
                .map(|child| (child.path.clone(), child.result.content.clone()))
                .collect();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].0, "message_0/attachment_0/notes.txt");
            assert_eq!(entries[1].0, "message_1/attachment_0/notes.txt");
            assert!(entries[0].1.contains("Alpha payload."));
            assert!(entries[1].1.contains("Beta payload."));
            if let Some(previous) = &previous {
                assert_eq!(&entries, previous);
            }
            previous = Some(entries);
        }
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn mbox_preserves_nested_email_children_within_limits() {
        let mailbox = b"From parent@example.org Sat Jan  1 00:00:00 2022\r\n\
From: parent@example.org\r\n\
Subject: Observatory notes\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=part\r\n\
\r\n\
--part\r\n\
Content-Type: text/plain\r\n\
\r\n\
Parent note.\r\n\
--part\r\n\
Content-Type: message/rfc822\r\n\
Content-Disposition: attachment; filename=child.eml\r\n\
\r\n\
From: child@example.org\r\n\
Subject: Telescope log\r\n\
\r\n\
The telescope is ready.\r\n\
--part--\r\n";
        let config = ExtractionConfig {
            max_archive_depth: 1,
            use_cache: false,
            ..Default::default()
        };
        let doc = MboxExtractor
            .extract_content(mailbox, "application/mbox", &config)
            .await
            .unwrap();
        let children = doc.children.unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, "message_0/nested_message_0.eml");
        assert_eq!(children[0].mime_type, "message/rfc822");
        assert!(children[0].result.content.contains("The telescope is ready."));

        let limited = ExtractionConfig {
            max_embedded_file_bytes: Some(1),
            ..config.clone()
        };
        let doc = MboxExtractor
            .extract_content(mailbox, "application/mbox", &limited)
            .await
            .unwrap();
        assert!(doc.children.is_none());
        assert!(doc.processing_warnings.iter().any(|warning| {
            warning.source == "nested_message_extraction" && warning.message.contains("exceeds cap")
        }));

        let flat = ExtractionConfig {
            max_archive_depth: 0,
            ..config
        };
        let doc = MboxExtractor
            .extract_content(mailbox, "application/mbox", &flat)
            .await
            .unwrap();
        assert!(doc.children.is_none());
    }

    #[test]
    fn mbox_obeys_message_and_size_limits() {
        let limits = SecurityLimits {
            max_files_in_archive: 1,
            ..SecurityLimits::default()
        };
        assert!(
            parse_messages(
                MAILBOX,
                &ExtractionConfig {
                    security_limits: Some(limits),
                    ..Default::default()
                },
                false
            )
            .is_err()
        );
        let limits = SecurityLimits {
            max_archive_size: MAILBOX.len() - 1,
            ..SecurityLimits::default()
        };
        assert!(
            parse_messages(
                MAILBOX,
                &ExtractionConfig {
                    security_limits: Some(limits),
                    ..Default::default()
                },
                false
            )
            .is_err()
        );
        assert!(parse_messages(b"From ordinary prose\n", &ExtractionConfig::default(), false).is_err());
    }

    #[test]
    fn mbox_limits_combined_header_and_body_text() {
        let mailbox = format!(
            "From alice@example.org Sat Jan  1 00:00:00 2022\nSubject: First\n\n{}\n\n\
             From bob@example.org Sun Jan  2 00:00:00 2022\nSubject: Second\n\n{}\n",
            "a".repeat(40),
            "b".repeat(40)
        );
        let config = |max_content_size| ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_content_size,
                max_archive_size: 4096,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extract = |limit| MboxExtractor.extract_sync(mailbox.as_bytes(), "application/mbox", &config(limit));
        let doc = extract(4096).expect("within the content limit");
        let text_bytes: usize = doc.elements.iter().map(|element| element.text.len()).sum();
        assert!(text_bytes > 80, "headers must count as well as both bodies");
        assert!(extract(64).is_err());
        assert!(extract(text_bytes - 1).is_err());
        assert!(extract(text_bytes).is_ok());
    }
}
