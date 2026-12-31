use super::*;

const NESTED_MESSAGE_EML: &[u8] = b"From: digest@example.com\r\n\
Subject: Digest\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/digest; boundary=digest\r\n\
\r\n\
--digest\r\n\
Content-Type: message/rfc822\r\n\
\r\n\
From: child@example.com\r\n\
Subject: Nested\r\n\
\r\n\
Nested body\r\n\
--digest--\r\n";

#[cfg(feature = "tokio-runtime")]
const IMPLICIT_NESTED_MESSAGE_EML: &[u8] = b"From: digest@example.com\r\n\
Subject: Digest\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/digest; boundary=digest\r\n\
\r\n\
--digest\r\n\
\r\n\
From: child@example.com\r\n\
Subject: Implicit Nested\r\n\
\r\n\
Implicit nested body\r\n\
--digest--\r\n";

#[cfg(feature = "tokio-runtime")]
const TEXT_ATTACHMENT_EML: &[u8] = b"From: Alice <alice@example.com>\r\n\
Subject: Attachment\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=part\r\n\
\r\n\
--part\r\n\
Content-Type: text/plain\r\n\
\r\n\
Parent body\r\n\
--part\r\n\
Content-Type: text/plain\r\n\
Content-Disposition: attachment; filename=note.txt\r\n\
\r\n\
Attachment body\r\n\
--part--\r\n";

#[test]
fn test_email_extractor_plugin_interface() {
    let extractor = EmailExtractor::new();
    assert_eq!(extractor.name(), "email-extractor");
    assert!(extractor.initialize().is_ok());
    assert!(extractor.shutdown().is_ok());
}

#[test]
fn test_email_extractor_supported_mime_types() {
    let extractor = EmailExtractor::new();
    let mime_types = extractor.supported_mime_types();
    assert_eq!(mime_types.len(), 2);
    assert!(mime_types.contains(&"message/rfc822"));
    assert!(mime_types.contains(&"application/vnd.ms-outlook"));
}

#[test]
fn test_email_extractor_uses_config() {
    use crate::core::config::EmailConfig;

    let config = ExtractionConfig {
        email: Some(EmailConfig {
            msg_fallback_codepage: Some(1251),
        }),
        ..Default::default()
    };
    let extractor = EmailExtractor::new();
    let result = extractor.extract_sync(b"", "application/vnd.ms-outlook", &config);
    assert!(result.is_err());
}

#[test]
fn test_sender_name_and_address_are_rendered_once() {
    let eml = b"From: Alice Example <alice@example.com>\r\nSubject: Sender\r\n\r\nBody";
    let doc = EmailExtractor::new()
        .extract_sync(eml, "message/rfc822", &ExtractionConfig::default())
        .unwrap();
    let from_values: Vec<&str> = doc
        .elements
        .iter()
        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::MetadataBlock))
        .flat_map(|element| element.attributes.iter())
        .flat_map(|attributes| attributes.values())
        .map(String::as_str)
        .filter(|value| value.contains("alice@example.com"))
        .collect();

    assert_eq!(from_values, vec!["Alice Example <alice@example.com>"]);
    let crate::types::FormatMetadata::Email(email) = doc.metadata.format.unwrap() else {
        panic!("expected email metadata");
    };
    assert_eq!(email.from_name.as_deref(), Some("Alice Example"));
    assert_eq!(email.from_email.as_deref(), Some("alice@example.com"));
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_msg_preserves_sync_output_prefix_when_extracting_attachments() {
    let Some(data) = crate::utils::read_test_fixture("email/attachment.msg") else {
        return;
    };
    let config = ExtractionConfig {
        max_archive_depth: 1,
        ..Default::default()
    };
    let extractor = EmailExtractor::new();

    let sync_doc = extractor
        .extract_sync(&data, "application/vnd.ms-outlook", &config)
        .unwrap();
    let async_doc = extractor
        .extract_content(&data, "application/vnd.ms-outlook", &config)
        .await
        .unwrap();

    assert_eq!(&async_doc.elements[..sync_doc.elements.len()], sync_doc.elements);
    assert_eq!(
        serde_json::to_value(&async_doc.metadata).unwrap(),
        serde_json::to_value(&sync_doc.metadata).unwrap()
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_preserves_extractable_attachment_children() {
    let config = ExtractionConfig {
        max_archive_depth: 1,
        ..Default::default()
    };

    let doc = EmailExtractor::new()
        .extract_content(TEXT_ATTACHMENT_EML, "message/rfc822", &config)
        .await
        .unwrap();
    let plain = crate::rendering::render_plain(&doc);
    let markdown = crate::rendering::render_markdown(&doc);
    let children = doc.children.as_ref().expect("text attachment should be extracted");

    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "note.txt");
    assert!(children[0].result.content.contains("Attachment body"));
    assert!(markdown.contains("## note.txt"));
    assert!(plain.contains(children[0].result.content.trim()));
}

/// The PDF in this fixture is base64 with a stray `>`. Its still-encoded text (`JVBERi0x…`)
/// must not come out as the attachment's content.
#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_does_not_extract_undecoded_base64_as_attachment_text() {
    let data = crate::utils::read_test_fixture("email/mailgun_pdf_attachment.eml")
        .expect("mailgun attachment fixture must be present");
    let doc = EmailExtractor::new()
        .extract_content(&data, "message/rfc822", &ExtractionConfig::default())
        .await
        .unwrap();
    let plain = crate::rendering::render_plain(&doc);

    assert!(plain.contains("Test - body content"), "got: {plain:?}");
    assert!(
        !plain.contains("JVBERi0x"),
        "the attachment's base64 leaked into the text: {plain:?}"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_skips_attachment_inline_when_combined_content_exceeds_limit() {
    let config = ExtractionConfig {
        max_archive_depth: 1,
        security_limits: Some(crate::security::SecurityLimits {
            max_content_size: 100,
            ..Default::default()
        }),
        ..Default::default()
    };

    let doc = EmailExtractor::new()
        .extract_content(TEXT_ATTACHMENT_EML, "message/rfc822", &config)
        .await
        .expect("parent email should survive an over-budget inline attachment");
    let plain = crate::rendering::render_plain(&doc);
    let children = doc.children.as_ref().expect("attachment child must be retained");

    assert_eq!(children.len(), 1);
    assert_eq!(children[0].path, "note.txt");
    assert_eq!(children[0].result.content.trim(), "Attachment body");
    assert!(plain.contains("Parent body"));
    assert!(!plain.contains("Attachment body"));
    assert_eq!(doc.processing_warnings.len(), 1);
    assert_eq!(doc.processing_warnings[0].source, "email_attachment_inlining");
    assert!(doc.processing_warnings[0].message.contains("note.txt"));
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_preserves_nested_message_child() {
    let config = ExtractionConfig {
        max_archive_depth: 1,
        ..Default::default()
    };

    let doc = EmailExtractor::new()
        .extract_content(NESTED_MESSAGE_EML, "message/rfc822", &config)
        .await
        .unwrap();
    let children = doc.children.expect("nested message should be extracted");

    assert_eq!(children.len(), 1, "nested message must be emitted exactly once");
    let nested = &children[0];
    assert_eq!(nested.path, "nested_message_0.eml");
    assert_eq!(nested.mime_type, "message/rfc822");
    assert!(nested.result.content.contains("Nested body"));
    assert!(!doc.elements.iter().any(|element| {
        matches!(element.kind, crate::types::internal::ElementKind::Heading { level: 2 }) && element.text == nested.path
    }));
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_digest_emits_implicit_nested_message_once() {
    let config = ExtractionConfig {
        max_archive_depth: 1,
        ..Default::default()
    };
    let parsed = crate::extraction::email::parse_eml_content(IMPLICIT_NESTED_MESSAGE_EML).unwrap();

    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(parsed.attachments[0].mime_type.as_deref(), Some("message/rfc822"));

    let doc = EmailExtractor::new()
        .extract_content(IMPLICIT_NESTED_MESSAGE_EML, "message/rfc822", &config)
        .await
        .unwrap();
    let children = doc.children.expect("implicit nested message should be extracted");

    assert_eq!(
        children.len(),
        1,
        "implicit nested message must be emitted exactly once"
    );
    assert_eq!(children[0].path, "nested_message_0.eml");
    assert_eq!(children[0].mime_type, "message/rfc822");
    assert!(children[0].result.content.contains("Implicit nested body"));
}

#[test]
fn test_sync_email_preserves_nested_attachment_payload() {
    let parsed = crate::extraction::email::parse_eml_content(NESTED_MESSAGE_EML).unwrap();

    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(parsed.attachments[0].mime_type.as_deref(), Some("message/rfc822"));
    let data = parsed.attachments[0]
        .data
        .as_deref()
        .expect("sync extraction must retain nested attachment bytes");
    assert!(String::from_utf8_lossy(data).contains("Nested body"));
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_skips_nested_payloads_at_depth_zero() {
    let config = ExtractionConfig {
        max_archive_depth: 0,
        ..Default::default()
    };

    let doc = EmailExtractor::new()
        .extract_content(NESTED_MESSAGE_EML, "message/rfc822", &config)
        .await
        .unwrap();

    assert!(doc.children.is_none(), "depth zero must not emit nested children");
    assert!(
        doc.processing_warnings.is_empty(),
        "depth zero is an intentional recursion limit"
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn test_async_email_rejects_nested_payload_before_copying_over_cap() {
    let config = ExtractionConfig {
        max_archive_depth: 1,
        max_embedded_file_bytes: Some(8),
        ..Default::default()
    };
    let parsed = crate::extraction::email::extract_email_content_with_nested(
        NESTED_MESSAGE_EML,
        "message/rfc822",
        None,
        config.max_embedded_file_bytes,
        &crate::security::SecurityLimits::default(),
        None,
    )
    .unwrap();

    assert!(parsed.result.attachments[0].data.is_none());
    assert!(parsed.nested_messages[0].data.is_none());

    let doc = EmailExtractor::new()
        .extract_content(NESTED_MESSAGE_EML, "message/rfc822", &config)
        .await
        .unwrap();

    assert!(doc.children.is_none(), "over-cap nested messages must not be extracted");
    assert_eq!(doc.processing_warnings.len(), 1);
    assert_eq!(doc.processing_warnings[0].source, "nested_message_extraction");
    assert!(doc.processing_warnings[0].message.contains("exceeds cap 8 bytes"));
}

#[test]
fn test_email_with_table_and_list_preservation() {
    let eml = r#"From: Alice <alice@example.com>
To: Bob <bob@example.com>
Subject: Table and List Repro
Content-Type: multipart/alternative; boundary="boundary"

--boundary
Content-Type: text/plain; charset=utf-8

Plain text fallback.

--boundary
Content-Type: text/html; charset=utf-8

<html>
<body>
    <p>Introduction.</p>
    <table>
        <tr><th>Name</th><th>Value</th></tr>
        <tr><td>Key</td><td>123</td></tr>
    </table>
    <ol>
        <li>First item</li>
        <li>Second item</li>
    </ol>
    <p>Conclusion.</p>
</body>
</html>
--boundary--
"#;
    let extractor = EmailExtractor::new();
    let config = ExtractionConfig::default();
    let doc = extractor
        .extract_sync(eml.as_bytes(), "message/rfc822", &config)
        .unwrap();

    let has_table = doc
        .elements
        .iter()
        .any(|e| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }));
    let list_item_count = doc
        .elements
        .iter()
        .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::ListItem { .. }))
        .count();
    let paragraph_count = doc
        .elements
        .iter()
        .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Paragraph))
        .count();

    assert!(has_table, "Table element should be present");
    assert_eq!(list_item_count, 2, "Should have 2 list items");
    assert_eq!(
        paragraph_count, 2,
        "Should have exactly 2 body paragraphs (no duplicates)"
    );
}

/// Regression test for task #727, from the consumer side: `process_node` already
/// forwards `node.annotations` for list items, so the only reason bold text in an HTML
/// `<li>` renders flat is that the HTML structure builder never attached it.
///
/// Against the unfixed code the rendered line is `- alpha bold`.
#[test]
fn test_html_list_item_formatting_survives_into_markdown() {
    let eml = r#"From: Alice <alice@example.com>
To: Bob <bob@example.com>
Subject: Formatted list
Content-Type: multipart/alternative; boundary="boundary"

--boundary
Content-Type: text/plain; charset=utf-8

Plain text fallback.

--boundary
Content-Type: text/html; charset=utf-8

<html><body><ul><li>alpha <strong>bold</strong></li></ul></body></html>
--boundary--
"#;
    let doc = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();
    let markdown = crate::rendering::render_markdown(&doc);

    let line = markdown
        .lines()
        .find(|line| line.contains("alpha"))
        .expect("expected the list item in the rendered markdown");
    assert!(
        line.contains("**bold**"),
        "list-item formatting must reach the renderer, got line {line:?}; full markdown:\n{markdown}"
    );
}

/// Regression test for task #728, from the consumer side: `process_node` walks the
/// `DocumentStructure` in *tree* order, so a sublist parented at the root instead of
/// under its `<li>` is emitted after the whole outer list — putting the parent item's
/// trailing text ahead of the sublist it follows in the source.
///
/// Against the unfixed code the item texts come out as `["parent", "tail", "child"]`,
/// all at depth 1 (`process_node`'s recursion into `ListItem` children never runs,
/// because HTML-derived list items have no children).
#[test]
fn test_html_sublist_is_rendered_inside_its_parent_item() {
    let eml = r#"From: Alice <alice@example.com>
To: Bob <bob@example.com>
Subject: Nested list
Content-Type: multipart/alternative; boundary="boundary"

--boundary
Content-Type: text/plain; charset=utf-8

Plain text fallback.

--boundary
Content-Type: text/html; charset=utf-8

<html><body><ul><li>parent<ul><li>child</li></ul>tail</li></ul></body></html>
--boundary--
"#;
    let doc = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();

    let items: Vec<(&str, u16)> = doc
        .elements
        .iter()
        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::ListItem { .. }))
        .map(|element| (element.text.as_str(), element.depth))
        .collect();

    assert_eq!(
        items.iter().map(|(text, _)| *text).collect::<Vec<_>>(),
        vec!["parent", "child", "tail"],
        "the sublist must be emitted between its parent item and that item's trailing text"
    );
    assert_eq!(
        items.iter().map(|(_, depth)| *depth).collect::<Vec<_>>(),
        vec![1, 2, 1],
        "the sublist's item must sit one level deeper than the outer list's items"
    );
}

/// An HTML part as Outlook writes it: a `Generator` meta tag, a style sheet in an HTML
/// comment and a `<title>` in the head. Against the unfixed code the style sheet, the
/// script, `Generator: Microsoft Word 15 (filtered medium)` and the title all came out as
/// paragraphs of the message.
#[test]
fn test_html_head_and_script_are_not_message_text() {
    let eml = r#"From: Alice <alice@example.com>
To: Bob <bob@example.com>
Subject: Quarterly figures
Content-Type: multipart/alternative; boundary="boundary"

--boundary
Content-Type: text/plain; charset=utf-8

Hello Bob, the figures are attached.

--boundary
Content-Type: text/html; charset=utf-8

<html><head><meta name="Generator" content="Microsoft Word 15 (filtered medium)"><style><!--
/* Font Definitions */
@font-face {font-family:"Cambria Math";}
p.MsoNormal {margin:0cm; font-size:11.0pt;}
--></style><title>Quarterly figures</title></head>
<body><p class=MsoNormal>Hello Bob, the figures are attached.</p><script>track();</script><style>.footer {color: grey;}</style></body></html>
--boundary--
"#;
    let doc = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();

    for text in [
        crate::rendering::render_plain(&doc),
        crate::rendering::render_markdown(&doc),
    ] {
        assert!(text.contains("Hello Bob, the figures are attached."), "got: {text:?}");
        for leaked in [
            "font-family",
            "Cambria Math",
            "Generator",
            "Microsoft Word",
            "track();",
            ".footer",
        ] {
            assert!(
                !text.contains(leaked),
                "{leaked:?} leaked into the message text: {text:?}"
            );
        }
        assert_eq!(
            text.matches("Quarterly figures").count(),
            1,
            "the subject header only, not the HTML title: {text:?}"
        );
    }
}

#[test]
fn test_html_head_boundaries_in_raw_content_do_not_duplicate_subject() {
    for hidden in [
        r#"<script>const boundary = "<body>";</script>"#,
        r#"<style>p::before { content: "</head>"; }</style>"#,
        "<!-- <body> </head> -->",
    ] {
        let eml = format!(
            "From: Alice <alice@example.com>\r\nSubject: Quarterly figures\r\n\
             Content-Type: text/html; charset=utf-8\r\n\r\n\
             <html><head>{hidden}<title>Quarterly figures</title></head>\
             <body><p>Hello Bob, the figures are attached.</p></body></html>"
        );
        let doc = EmailExtractor::new()
            .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
            .unwrap();
        for text in [
            crate::rendering::render_plain(&doc),
            crate::rendering::render_markdown(&doc),
        ] {
            assert_eq!(
                text.matches("Hello Bob, the figures are attached.").count(),
                1,
                "{text:?}"
            );
            assert_eq!(text.matches("Quarterly figures").count(), 1, "{hidden:?}: {text:?}");
            assert!(!text.contains("boundary"), "{text:?}");
            assert!(!text.contains("p::before"), "{text:?}");
        }
    }
}

#[test]
fn test_content_size_guard_fires_when_limit_exceeded() {
    use crate::security::SecurityLimits;

    let long_body = "x".repeat(1000);
    let eml = format!("From: sender@example.com\r\nSubject: Big\r\n\r\n{}", long_body);

    let config = ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 10,
            ..SecurityLimits::default()
        }),
        ..Default::default()
    };

    let extractor = EmailExtractor::new();
    let result = extractor.extract_sync(eml.as_bytes(), "message/rfc822", &config);

    assert!(
        result.is_err(),
        "extraction must fail when content exceeds max_content_size"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.to_lowercase().contains("security") || err_msg.to_lowercase().contains("content"),
        "error must mention security or content: {}",
        err_msg
    );
}

#[test]
fn test_content_size_guard_passes_for_normal_email() {
    let eml = "From: sender@example.com\r\nSubject: Hi\r\n\r\nHello world.";
    let config = ExtractionConfig::default();
    let extractor = EmailExtractor::new();
    let result = extractor.extract_sync(eml.as_bytes(), "message/rfc822", &config);
    assert!(result.is_ok(), "normal email must not be rejected: {:?}", result.err());
}

const OVER_CAP_HTML_EML: &[u8] =
    b"From: a@example.com\r\nSubject: cap\r\nContent-Type: text/html\r\n\r\n<p>one</p><p>two</p>\r\n";

fn config_with_html_element_cap(max_html_elements: usize) -> ExtractionConfig {
    ExtractionConfig {
        security_limits: Some(SecurityLimits {
            max_html_elements,
            ..SecurityLimits::default()
        }),
        ..ExtractionConfig::default()
    }
}

fn paragraph_texts(doc: &InternalDocument) -> Vec<&str> {
    doc.elements
        .iter()
        .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Paragraph))
        .map(|element| element.text.as_str())
        .collect()
}

#[test]
fn an_html_body_over_the_element_cap_is_not_parsed_into_structure() {
    let doc = EmailExtractor::new()
        .extract_sync(OVER_CAP_HTML_EML, "message/rfc822", &ExtractionConfig::default())
        .unwrap();
    assert_eq!(
        paragraph_texts(&doc),
        vec!["one", "two"],
        "under the cap the HTML structure is kept"
    );

    let doc = EmailExtractor::new()
        .extract_sync(OVER_CAP_HTML_EML, "message/rfc822", &config_with_html_element_cap(3))
        .unwrap();
    assert_eq!(paragraph_texts(&doc), vec!["one two"]);
    assert!(
        doc.processing_warnings
            .iter()
            .any(|w| w.message.contains("security_limits.max_html_elements")),
        "{:?}",
        doc.processing_warnings
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn an_html_body_over_the_element_cap_is_not_parsed_into_structure_async() {
    let doc = EmailExtractor::new()
        .extract_content(OVER_CAP_HTML_EML, "message/rfc822", &config_with_html_element_cap(3))
        .await
        .unwrap();
    assert_eq!(paragraph_texts(&doc), vec!["one two"]);
}

/// MSG keeps an HTML body beside a plain-text one, so the cap must stop the structure parse
/// even when `content` never went through the HTML cleaner.
#[test]
fn an_msg_shaped_html_body_over_the_element_cap_uses_the_plain_body() {
    let result = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: vec![],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: Some("plain body".to_string()),
        html_content: Some("<p>one</p><p>two</p>".to_string()),
        content: "plain body".to_string(),
        attachments: vec![],
        metadata: std::collections::HashMap::new(),
    };
    let within = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();
    assert_eq!(paragraph_texts(&within), vec!["one", "two"]);

    let limits = SecurityLimits {
        max_html_elements: 3,
        ..SecurityLimits::default()
    };
    let over = EmailExtractor::build_internal_document(&result, &limits, None).unwrap();
    assert_eq!(paragraph_texts(&over), vec!["plain body"]);
}

#[test]
fn should_report_html_mail_table_headers_and_share_one_cell_limit() {
    let table = "<table><tr><td>a</td><td>b</td></tr></table>";
    let result = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: vec![],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: Some(format!("<table><tr><th>h</th><th>i</th></tr></table>{table}")),
        content: String::new(),
        attachments: vec![],
        metadata: std::collections::HashMap::new(),
    };

    let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();
    let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();
    assert_eq!(headers, [true, false]);

    let limits = SecurityLimits {
        max_table_cells: 3,
        ..SecurityLimits::default()
    };
    let error = EmailExtractor::build_internal_document(&result, &limits, None).unwrap_err();
    assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
}

#[test]
fn should_keep_the_formatting_of_html_mail_table_cells() {
    let result = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: vec![],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: Some("<table><tr><td>a</td><td><i>b</i></td></tr></table>".to_string()),
        content: String::new(),
        attachments: vec![],
        metadata: std::collections::HashMap::new(),
    };

    let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();

    assert_eq!(
        document.tables[0].cell_annotations,
        [crate::types::TableCellAnnotation {
            row: 0,
            col: 1,
            annotation: crate::types::builder::italic(0, 1),
        }]
    );
}

#[cfg(async_native)]
#[tokio::test]
async fn extract_path_matches_extract_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("digest.eml");
    std::fs::write(&path, NESTED_MESSAGE_EML).unwrap();
    let extractor = EmailExtractor::new();
    let config = ExtractionConfig::default();

    let from_bytes = extractor
        .extract_content(NESTED_MESSAGE_EML, "message/rfc822", &config)
        .await
        .unwrap();
    let from_path = extractor.extract_path(&path, "message/rfc822", &config).await.unwrap();

    let texts = |doc: &InternalDocument| {
        doc.elements
            .iter()
            .map(|e| (e.text.clone(), e.depth))
            .collect::<Vec<_>>()
    };
    assert!(!from_bytes.elements.is_empty());
    assert_eq!(texts(&from_bytes), texts(&from_path));
    assert_eq!(
        from_bytes.children.as_ref().map(Vec::len),
        from_path.children.as_ref().map(Vec::len)
    );
}

#[cfg(feature = "tokio-runtime")]
fn text_attachment(name: &str, body: &'static str) -> crate::types::EmailAttachment {
    crate::types::EmailAttachment {
        name: Some(name.to_string()),
        filename: Some(name.to_string()),
        mime_type: Some("text/plain".to_string()),
        size: Some(body.len()),
        is_image: false,
        data: Some(bytes::Bytes::from_static(body.as_bytes())),
    }
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_charge_every_attachment_to_one_output_budget() {
    let limits = SecurityLimits {
        max_content_size: 20,
        ..SecurityLimits::default()
    };
    let config = ExtractionConfig {
        runtime: crate::core::config::extraction::ExtractionRuntime {
            archive_budget: Some(std::sync::Arc::new(crate::security::ArchiveBudget::new(&limits))),
            ..Default::default()
        },
        ..Default::default()
    };
    let attachments = [
        text_attachment("one.txt", "First payload"),
        text_attachment("two.txt", "Second payload"),
        text_attachment("three.txt", "x"),
    ];

    let (children, warnings) = extract_attachment_children(&attachments, &config.child_for_container()).await;

    let paths: Vec<&str> = children.iter().map(|child| child.path.as_str()).collect();
    assert_eq!(paths, ["one.txt"]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .message
            .starts_with("Skipped 'two.txt' and the remaining children")
    );
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
#[allow(deprecated)]
async fn should_start_no_attachment_after_cancellation() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        runtime: crate::core::config::extraction::ExtractionRuntime {
            cancel_token: Some(token),
            ..Default::default()
        },
        ..Default::default()
    };
    let attachments = [text_attachment("one.txt", "First payload")];

    let (children, warnings) = extract_attachment_children(&attachments, &config.child_for_container()).await;

    assert!(children.is_empty());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        warnings[0].message,
        "Extraction cancelled; remaining attachments were not processed"
    );
}

#[test]
fn should_write_the_date_header_as_rfc3339_or_keep_it_as_source_date() {
    let cases = [
        (
            "Mon, 1 Jan 2024 12:00:00 +0000",
            Some("2024-01-01T12:00:00+00:00"),
            None,
        ),
        (
            "Fri, 15 Mar 2024 10:30:00 +0100 (CET)",
            Some("2024-03-15T10:30:00+01:00"),
            None,
        ),
        ("2024-03-15", Some("2024-03-15T00:00:00Z"), None),
        ("sometime last week", None, Some("sometime last week")),
    ];
    for (header, created_at, source_date) in cases {
        let eml = format!("From: a@example.com\r\nSubject: d\r\nDate: {header}\r\n\r\nBody");
        let doc = EmailExtractor::new()
            .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
            .unwrap();

        assert_eq!(doc.metadata.created_at.as_deref(), created_at, "{header}");
        assert_eq!(
            doc.metadata
                .additional
                .get(crate::types::metadata_keys::SOURCE_DATE)
                .and_then(|value| value.as_str()),
            source_date,
            "{header}"
        );
    }
}

#[test]
fn inline_fragment_keeps_raw_blocks_out_of_raw_output() {
    let kinds_and_texts = |source_format: &str| {
        let mut builder = InternalDocumentBuilder::new(source_format);
        builder.push_raw_block("html", "<script>run()</script>", None);
        builder.push_paragraph("first line\nsecond line", vec![], Some(3), None);
        inline_fragment(&builder.build())
            .elements
            .into_iter()
            .map(|element| (element.kind, element.text, element.page))
            .collect::<Vec<_>>()
    };
    let paragraph = (ElementKind::Paragraph, "first line\nsecond line".to_string(), None);

    assert_eq!(
        kinds_and_texts("markdown"),
        vec![
            (ElementKind::Code, "<script>run()</script>".to_string(), None),
            paragraph.clone(),
        ]
    );
    assert_eq!(
        kinds_and_texts("html"),
        vec![(ElementKind::Paragraph, String::new(), None), paragraph]
    );
}

#[test]
fn should_keep_the_content_of_a_quote_under_a_heading_inside_the_quote() {
    use crate::types::internal::ElementKind;

    let result = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: vec![],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: Some(
            "<h1>Title</h1><blockquote><p>quoted</p><ul><li>item</li></ul></blockquote><p>after</p>".to_string(),
        ),
        content: String::new(),
        attachments: vec![],
        metadata: std::collections::HashMap::new(),
    };

    let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();
    let elements: Vec<(ElementKind, &str)> = document.elements.iter().map(|e| (e.kind, e.text.as_str())).collect();
    assert_eq!(
        elements,
        [
            (ElementKind::GroupStart, ""),
            (ElementKind::Heading { level: 1 }, "Title"),
            (ElementKind::QuoteStart, ""),
            (ElementKind::Paragraph, "quoted"),
            (ElementKind::ListStart { ordered: false }, ""),
            (ElementKind::ListItem { ordered: false }, "item"),
            (ElementKind::ListEnd, ""),
            (ElementKind::QuoteEnd, ""),
            (ElementKind::Paragraph, "after"),
            (ElementKind::GroupEnd, ""),
        ]
    );
}

#[test]
fn should_keep_the_caption_of_a_table_in_an_html_body() {
    let eml = "Subject: Stock\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
        <table><caption>Stock in May</caption><tr><th>Name</th></tr><tr><td>Bolt</td></tr></table>\r\n";

    let document = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();

    let content = crate::rendering::render_markdown(&document);
    let caption = content.find("*Stock in May*");
    assert!(caption.is_some() && caption < content.find("| Name"), "{content}");
}

// A body cut off inside a table: the caption is still open at the end of the markup.
#[test]
fn should_keep_the_caption_of_a_table_cut_off_at_the_end_of_an_html_body() {
    let eml = "Subject: Stock\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
        <p>Report</p><table><caption>Stock in May";

    let document = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();

    let content = crate::rendering::render_markdown(&document);
    assert!(content.contains("*Stock in May*"), "{content}");
}

// A caption written with significant edge whitespace around its formatted runs: the marks must
// still slice the formatted words in the text the paragraph finally holds. The caption's own
// italic covers the whole text and replaces any italic inside it.
#[test]
fn should_keep_caption_annotations_aligned_when_the_caption_has_edge_whitespace() {
    use crate::types::builder::{bold, italic};

    for (caption, marked) in [
        ("<caption> <b>Stock</b> in May </caption>", "Stock"),
        ("<caption>\n  <b> Stock </b> in <i> May</i>\n</caption>", "Stock"),
        ("<caption><i>  Stock </i><b> in</b> May  </caption>", "in"),
    ] {
        let result = crate::types::EmailExtractionResult {
            subject: None,
            from_email: None,
            to_emails: vec![],
            cc_emails: vec![],
            bcc_emails: vec![],
            date: None,
            message_id: None,
            plain_text: None,
            html_content: Some(format!("<table>{caption}<tr><td>Bolt</td></tr></table>")),
            content: String::new(),
            attachments: vec![],
            metadata: std::collections::HashMap::new(),
        };

        let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();

        let element = &document.elements[0];
        assert_eq!(element.text, "Stock in May", "{caption}");
        let start = element.text.find(marked).unwrap() as u32;
        assert_eq!(
            element.annotations,
            [bold(start, start + marked.len() as u32), italic(0, 12)],
            "{caption}"
        );
    }
}

// Text after a table inside an `<li>` of an HTML body is not a second item: caption, table and
// trailing text stay inside the item that owns them, before the next item.
#[test]
fn should_keep_text_after_a_table_in_the_same_list_item_of_an_html_body() {
    let content = html_body_markdown(
        "<ol><li>Parts<table><caption>Stock</caption><tr><td>Bolt</td></tr></table>after</li><li>Next</li></ol>",
    );

    assert!(!content.contains(". after"), "{content}");
    let places = ["1. Parts", "*Stock*", "| Bolt", "after", "2. Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
}

// A list item that opens with its table: the item keeps its own marker around the table and the
// text after it, and the next item is numbered after it.
#[test]
fn should_give_the_text_after_a_leading_table_the_marker_of_its_item_in_an_html_body() {
    let content = html_body_markdown("<ol><li><table><tr><td>Bolt</td></tr></table>First</li><li>Second</li></ol>");

    let places = ["1. ", "| Bolt", "First", "2. Second"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(!content.contains("2. First") && !content.contains("3. "), "{content}");
}

// A table in a sublist continues the sublist item only: the outer item's later text still
// starts the item it belongs to.
#[test]
fn should_not_let_a_table_in_a_sublist_continue_the_outer_item_in_an_html_body() {
    let content = html_body_markdown(
        "<ul><li>Outer<ul><li>Inner<table><tr><td>Bolt</td></tr></table>tail</li></ul>Resumed</li><li>Next</li></ul>",
    );

    let places = ["Outer", "Inner", "| Bolt", "tail", "Resumed", "Next"].map(|text| content.find(text));
    assert!(places.iter().all(Option::is_some) && places.is_sorted(), "{content}");
    assert!(content.contains("- Resumed"), "{content}");
}

// A caption that opens with a no-break space before linked or italic text: the marks must still
// slice the formatted words in the text the paragraph finally holds.
#[test]
fn should_keep_caption_annotations_aligned_after_a_leading_no_break_space() {
    use crate::types::builder::{italic, link};

    for caption in [
        "<caption>&#160;<a href=\"https://example.org\">Stock</a></caption>",
        "<caption>\u{a0}<a href=\"https://example.org\">Stock</a></caption>",
    ] {
        let result = crate::types::EmailExtractionResult {
            subject: None,
            from_email: None,
            to_emails: vec![],
            cc_emails: vec![],
            bcc_emails: vec![],
            date: None,
            message_id: None,
            plain_text: None,
            html_content: Some(format!("<table>{caption}<tr><td>Bolt</td></tr></table>")),
            content: String::new(),
            attachments: vec![],
            metadata: std::collections::HashMap::new(),
        };

        let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();

        let element = &document.elements[0];
        assert_eq!(element.text, "Stock", "{caption}");
        assert_eq!(
            element.annotations,
            [link(0, 5, "https://example.org", None), italic(0, 5)],
            "{caption}"
        );
    }
}

// The same space before italic text in a caption of a table in an item, which the item's own
// trimming also sees.
#[test]
fn should_keep_italic_annotations_aligned_after_a_leading_no_break_space() {
    use crate::types::builder::italic;

    let result = crate::types::EmailExtractionResult {
        subject: None,
        from_email: None,
        to_emails: vec![],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: Some("<p>&#160;<i>Stock</i></p>".to_string()),
        content: String::new(),
        attachments: vec![],
        metadata: std::collections::HashMap::new(),
    };

    let document = EmailExtractor::build_internal_document(&result, &SecurityLimits::default(), None).unwrap();

    let element = &document.elements[0];
    assert_eq!(element.text, "Stock");
    assert_eq!(element.annotations, [italic(0, 5)]);
}

fn html_body_markdown(html: &str) -> String {
    let eml =
        format!("Subject: Stock\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    let document = EmailExtractor::new()
        .extract_sync(eml.as_bytes(), "message/rfc822", &ExtractionConfig::default())
        .unwrap();
    crate::rendering::render_markdown(&document)
}
