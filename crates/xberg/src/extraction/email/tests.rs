use super::eml::*;
use super::*;

#[test]
fn test_clean_html_content() {
    let html = "<p>Hello <b>World</b></p>";
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert_eq!(cleaned, "Hello World");
}

#[test]
fn test_clean_html_with_whitespace() {
    let html = "<div>  Multiple   \n  spaces  </div>";
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert!(
        cleaned.contains("Multiple") && cleaned.contains("spaces"),
        "Should contain text: {}",
        cleaned
    );
    assert!(
        !cleaned.contains("  "),
        "Should not have consecutive spaces: {}",
        cleaned
    );
}

#[test]
fn test_clean_html_with_script_and_style() {
    let html = r#"
        <html>
            <head><style>body { color: red; }</style></head>
            <body>
                <script>alert('test');</script>
                <p>Hello World</p>
            </body>
        </html>
    "#;
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert!(!cleaned.contains("<script>"));
    assert!(!cleaned.contains("<style>"));
    assert!(cleaned.contains("Hello World"));
}

#[test]
fn test_is_image_mime_type() {
    assert!(is_image_mime_type("image/png"));
    assert!(is_image_mime_type("image/jpeg"));
    assert!(!is_image_mime_type("text/plain"));
    assert!(!is_image_mime_type("application/pdf"));
}

#[test]
fn test_parse_content_type() {
    assert_eq!(parse_content_type("text/plain"), "text/plain");
    assert_eq!(parse_content_type("text/plain; charset=utf-8"), "text/plain");
    assert_eq!(parse_content_type("image/jpeg; name=test.jpg"), "image/jpeg");
    assert_eq!(parse_content_type(""), "application/octet-stream");
}

#[test]
fn test_extract_email_content_empty_data() {
    let result = extract_email_content(b"", "message/rfc822", None, &SecurityLimits::default(), None);
    assert!(result.is_err());
    assert!(matches!(result.err().expect("an error"), XbergError::Validation { .. }));
}

#[test]
fn test_extract_email_content_invalid_mime_type() {
    let result = extract_email_content(b"test", "application/pdf", None, &SecurityLimits::default(), None);
    assert!(result.is_err());
    assert!(matches!(result.err().expect("an error"), XbergError::Validation { .. }));
}

#[test]
fn test_parse_eml_content_invalid() {
    let result = parse_eml_content(b"not an email");
    assert!(result.is_ok());
}

#[test]
fn test_parse_msg_content_invalid() {
    let result = parse_msg_content(b"not a msg file", None);
    assert!(result.is_err());
    assert!(matches!(result.unwrap_err(), XbergError::Parsing { .. }));
}

fn cfb_header_declaring_fat_sectors(fat_sectors: u32) -> Vec<u8> {
    let mut data = vec![0u8; 512];
    data[..4].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0]);
    data[30..32].copy_from_slice(&9u16.to_le_bytes());
    data[44..48].copy_from_slice(&fat_sectors.to_le_bytes());
    data
}

#[test]
fn test_pad_cfb_to_fat_size_pads_within_cap() {
    let data = cfb_header_declaring_fat_sectors(100);
    let padded = msg::pad_cfb_to_fat_size(&data, 10 * 1024 * 1024);
    assert_eq!(padded.len(), (1 + 100 * 128) * 512);
    assert!(padded[512..].iter().all(|&b| b == 0));
}

#[test]
fn test_pad_cfb_to_fat_size_refuses_declared_size_above_cap() {
    let data = cfb_header_declaring_fat_sectors(100);
    let padded = msg::pad_cfb_to_fat_size(&data, 1024 * 1024);
    assert!(std::ptr::eq(padded.as_ref(), data.as_slice()));
}

#[test]
fn test_parse_msg_truncated_header_respects_content_limit() {
    let data = cfb_header_declaring_fat_sectors(100);
    let limits = SecurityLimits {
        max_content_size: 1024 * 1024,
        ..SecurityLimits::default()
    };
    let err = parse_msg_content_with_nested(&data, None, &limits, None).unwrap_err();
    assert!(matches!(err, XbergError::Parsing { .. }));
}

#[test]
fn test_simple_eml_parsing() {
    let eml_content =
        b"From: test@example.com\r\nTo: recipient@example.com\r\nSubject: Test Email\r\n\r\nThis is a test email body.";

    let result = parse_eml_content(eml_content).unwrap();
    assert_eq!(result.subject, Some("Test Email".to_string()));
    assert_eq!(result.from_email, Some("test@example.com".to_string()));
    assert_eq!(result.to_emails, vec!["recipient@example.com".to_string()]);
    assert_eq!(result.content, "This is a test email body.");
}

#[test]
fn test_eml_sender_display_name_is_preserved_separately() {
    let eml_content = b"From: Alice Example <alice@example.com>\r\nSubject: Sender\r\n\r\nBody";

    let result = parse_eml_content(eml_content).unwrap();

    assert_eq!(result.from_email.as_deref(), Some("alice@example.com"));
    assert_eq!(
        result.metadata.get("from_name").map(String::as_str),
        Some("Alice Example")
    );
}

#[test]
fn test_build_email_text_output_minimal() {
    let result = EmailExtractionResult {
        subject: Some("Test".to_string()),
        from_email: Some("sender@example.com".to_string()),
        to_emails: vec!["recipient@example.com".to_string()],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: None,
        content: "Hello World".to_string(),
        attachments: vec![],
        metadata: HashMap::new(),
    };

    let output = build_email_text_output(&result);
    assert!(output.contains("Subject: Test"));
    assert!(output.contains("From: sender@example.com"));
    assert!(output.contains("To: recipient@example.com"));
    assert!(output.contains("Hello World"));
}

#[test]
fn test_build_email_text_output_with_attachments() {
    let result = EmailExtractionResult {
        subject: Some("Test".to_string()),
        from_email: Some("sender@example.com".to_string()),
        to_emails: vec!["recipient@example.com".to_string()],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: None,
        content: "Hello World".to_string(),
        attachments: vec![EmailAttachment {
            name: Some("file.txt".to_string()),
            filename: Some("file.txt".to_string()),
            mime_type: Some("text/plain".to_string()),
            size: Some(1024),
            is_image: false,
            data: None,
        }],
        metadata: HashMap::new(),
    };

    let output = build_email_text_output(&result);
    assert!(!output.contains("Attachments:"));
    assert!(output.contains("Hello World"));
}

#[test]
fn test_build_metadata() {
    let subject = Some("Test Subject".to_string());
    let from_email = Some("sender@example.com".to_string());
    let to_emails = vec!["recipient@example.com".to_string()];
    let cc_emails = vec!["cc@example.com".to_string()];
    let bcc_emails = vec!["bcc@example.com".to_string()];
    let date = Some("2024-01-01T12:00:00Z".to_string());
    let message_id = Some("<abc123@example.com>".to_string());
    let attachments = vec![];

    let metadata = build_metadata(EmailMetadataFields {
        subject: &subject,
        from_email: &from_email,
        to_emails: &to_emails,
        cc_emails: &cc_emails,
        bcc_emails: &bcc_emails,
        date: &date,
        message_id: &message_id,
        attachments: &attachments,
    });

    assert_eq!(metadata.get("subject"), Some(&"Test Subject".to_string()));
    assert_eq!(metadata.get("email_from"), Some(&"sender@example.com".to_string()));
    assert_eq!(metadata.get("email_to"), Some(&"recipient@example.com".to_string()));
    assert_eq!(metadata.get("email_cc"), Some(&"cc@example.com".to_string()));
    assert_eq!(metadata.get("email_bcc"), Some(&"bcc@example.com".to_string()));
    assert_eq!(metadata.get("date"), Some(&"2024-01-01T12:00:00Z".to_string()));
    assert_eq!(metadata.get("message_id"), Some(&"<abc123@example.com>".to_string()));
}

#[test]
fn test_build_metadata_with_attachments() {
    let attachments = vec![
        EmailAttachment {
            name: Some("file1.pdf".to_string()),
            filename: Some("file1.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            size: Some(1024),
            is_image: false,
            data: None,
        },
        EmailAttachment {
            name: Some("image.png".to_string()),
            filename: Some("image.png".to_string()),
            mime_type: Some("image/png".to_string()),
            size: Some(2048),
            is_image: true,
            data: None,
        },
    ];

    let metadata = build_metadata(EmailMetadataFields {
        subject: &None,
        from_email: &None,
        to_emails: &[],
        cc_emails: &[],
        bcc_emails: &[],
        date: &None,
        message_id: &None,
        attachments: &attachments,
    });

    assert_eq!(metadata.get("attachments"), Some(&"file1.pdf, image.png".to_string()));
}

#[cfg(feature = "html")]
#[test]
fn should_warn_when_an_html_body_exceeds_the_conversion_depth_limit_gh3919() {
    let html = format!("{}deep text{}<p>after</p>", "<div>".repeat(2000), "</div>".repeat(2000));
    let mut warnings = Vec::new();
    let cleaned = clean_html_content(&html, &mut warnings);
    assert!(cleaned.contains("after"), "{cleaned}");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].source, "email");
    assert!(
        warnings[0].message.starts_with("HTML body conversion: ") && warnings[0].message.contains("depth limit"),
        "{}",
        warnings[0].message
    );
}

#[test]
fn test_clean_html_content_empty() {
    let cleaned = clean_html_content("", &mut Vec::new());
    assert_eq!(cleaned, "");
}

#[test]
fn test_clean_html_content_only_tags() {
    let html = "<div><span><p></p></span></div>";
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert_eq!(cleaned, "");
}

#[test]
fn test_clean_html_content_nested_tags() {
    let html = "<div><p>Outer <span>Inner <b>Bold</b></span> Text</p></div>";
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert_eq!(cleaned, "Outer Inner Bold Text");
}

#[test]
fn test_clean_html_content_multiple_scripts() {
    let html = r#"
        <script>function a() {}</script>
        <p>Content</p>
        <script>function b() {}</script>
    "#;
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert!(!cleaned.contains("function"));
    assert!(cleaned.contains("Content"));
}

#[test]
fn test_is_image_mime_type_variants() {
    assert!(is_image_mime_type("image/gif"));
    assert!(is_image_mime_type("image/webp"));
    assert!(is_image_mime_type("image/svg+xml"));
    assert!(!is_image_mime_type("video/mp4"));
    assert!(!is_image_mime_type("audio/mp3"));
}

#[test]
fn test_parse_content_type_with_parameters() {
    assert_eq!(parse_content_type("multipart/mixed; boundary=xyz"), "multipart/mixed");
    assert_eq!(parse_content_type("text/html; charset=UTF-8"), "text/html");
}

#[test]
fn test_parse_content_type_whitespace() {
    assert_eq!(parse_content_type("  text/plain  "), "text/plain");
    assert_eq!(parse_content_type(" text/plain ; charset=utf-8 "), "text/plain");
}

#[test]
fn test_parse_content_type_case_insensitive() {
    assert_eq!(parse_content_type("TEXT/PLAIN"), "text/plain");
    assert_eq!(parse_content_type("Image/JPEG"), "image/jpeg");
}

#[test]
fn test_extract_email_content_mime_variants() {
    let eml_content = b"From: test@example.com\r\n\r\nBody";

    assert!(extract_email_content(eml_content, "message/rfc822", None, &SecurityLimits::default(), None).is_ok());
    assert!(extract_email_content(eml_content, "text/plain", None, &SecurityLimits::default(), None).is_ok());
}

#[test]
fn test_simple_eml_with_multiple_recipients() {
    let eml_content = b"From: sender@example.com\r\nTo: r1@example.com, r2@example.com\r\nCc: cc@example.com\r\nBcc: bcc@example.com\r\nSubject: Multi-recipient\r\n\r\nBody";

    let result = parse_eml_content(eml_content).unwrap();
    assert_eq!(result.to_emails.len(), 2);
    assert!(result.to_emails.contains(&"r1@example.com".to_string()));
    assert!(result.to_emails.contains(&"r2@example.com".to_string()));
}

#[test]
fn test_simple_eml_with_html_body() {
    let eml_content = b"From: sender@example.com\r\nTo: recipient@example.com\r\nSubject: HTML Email\r\nContent-Type: text/html\r\n\r\n<html><body><p>HTML Body</p></body></html>";

    let result = parse_eml_content(eml_content).unwrap();
    assert!(!result.content.is_empty());
}

#[test]
fn test_build_email_text_output_with_all_fields() {
    let result = EmailExtractionResult {
        subject: Some("Complete Email".to_string()),
        from_email: Some("sender@example.com".to_string()),
        to_emails: vec!["recipient@example.com".to_string()],
        cc_emails: vec!["cc@example.com".to_string()],
        bcc_emails: vec!["bcc@example.com".to_string()],
        date: Some("2024-01-01T12:00:00Z".to_string()),
        message_id: Some("<msg123@example.com>".to_string()),
        plain_text: Some("Plain text body".to_string()),
        html_content: Some("<html><body>HTML body</body></html>".to_string()),
        content: "Cleaned body text".to_string(),
        attachments: vec![],
        metadata: HashMap::new(),
    };

    let output = build_email_text_output(&result);
    assert!(output.contains("Subject: Complete Email"));
    assert!(output.contains("From: sender@example.com"));
    assert!(output.contains("To: recipient@example.com"));
    assert!(output.contains("CC: cc@example.com"));
    assert!(output.contains("BCC: bcc@example.com"));
    assert!(output.contains("Date: 2024-01-01T12:00:00Z"));
    assert!(output.contains("Cleaned body text"));
}

#[test]
fn test_build_email_text_output_empty_attachments() {
    let result = EmailExtractionResult {
        subject: Some("Test".to_string()),
        from_email: Some("sender@example.com".to_string()),
        to_emails: vec!["recipient@example.com".to_string()],
        cc_emails: vec![],
        bcc_emails: vec![],
        date: None,
        message_id: None,
        plain_text: None,
        html_content: None,
        content: "Body".to_string(),
        attachments: vec![EmailAttachment {
            name: None,
            filename: None,
            mime_type: Some("application/octet-stream".to_string()),
            size: Some(100),
            is_image: false,
            data: None,
        }],
        metadata: HashMap::new(),
    };

    let output = build_email_text_output(&result);
    assert!(output.contains("Body"));
}

#[test]
fn test_build_metadata_empty_fields() {
    let metadata = build_metadata(EmailMetadataFields {
        subject: &None,
        from_email: &None,
        to_emails: &[],
        cc_emails: &[],
        bcc_emails: &[],
        date: &None,
        message_id: &None,
        attachments: &[],
    });
    assert!(metadata.is_empty());
}

#[test]
fn test_build_metadata_partial_fields() {
    let subject = Some("Test".to_string());
    let date = Some("2024-01-01".to_string());

    let metadata = build_metadata(EmailMetadataFields {
        subject: &subject,
        from_email: &None,
        to_emails: &[],
        cc_emails: &[],
        bcc_emails: &[],
        date: &date,
        message_id: &None,
        attachments: &[],
    });

    assert_eq!(metadata.get("subject"), Some(&"Test".to_string()));
    assert_eq!(metadata.get("date"), Some(&"2024-01-01".to_string()));
    assert_eq!(metadata.len(), 2);
}

#[test]
fn test_clean_html_content_case_insensitive_tags() {
    let html = "<SCRIPT>code</SCRIPT><STYLE>css</STYLE><P>Text</P>";
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert!(!cleaned.contains("code"));
    assert!(!cleaned.contains("css"));
    assert!(cleaned.contains("Text"));
}

#[test]
fn test_simple_eml_with_date() {
    let eml_content = b"From: sender@example.com\r\nTo: recipient@example.com\r\nDate: Mon, 1 Jan 2024 12:00:00 +0000\r\nSubject: Test\r\n\r\nBody";

    let result = parse_eml_content(eml_content).unwrap();
    assert!(result.date.is_some());
}

#[test]
fn test_simple_eml_with_message_id() {
    let eml_content = b"From: sender@example.com\r\nTo: recipient@example.com\r\nMessage-ID: <unique@example.com>\r\nSubject: Test\r\n\r\nBody";

    let result = parse_eml_content(eml_content).unwrap();
    assert!(result.message_id.is_some());
}

#[test]
fn test_simple_eml_minimal() {
    let eml_content = b"From: sender@example.com\r\n\r\nMinimal body";

    let result = parse_eml_content(eml_content).unwrap();
    assert_eq!(result.from_email, Some("sender@example.com".to_string()));
    assert_eq!(result.content, "Minimal body");
}

#[test]
fn test_regex_initialization() {
    let _ = html_tag_regex();
    let _ = script_regex();
    let _ = style_regex();
    let _ = whitespace_regex();

    let _ = html_tag_regex();
    let _ = script_regex();
    let _ = style_regex();
    let _ = whitespace_regex();
}

#[test]
fn test_clean_html_content_multiline_script() {
    let html = r#"<html>
<head>
<title>HTML Email</title>
<style>
    body { font-family: Arial, sans-serif; }
    .header { color: blue; }
    .content { margin: 10px; }
</style>
</head>
<body>
<div class="header">
    <h1>Welcome to Our Service</h1>
</div>

<div class="content">
    <p>This email contains <strong>only HTML</strong> content.</p>

    <p>It includes:</p>
    <ul>
        <li>HTML entities: &lt;, &gt;, &amp;, &quot;</li>
        <li>Special characters: €, ©, ®</li>
        <li>Formatting: <em>italic</em>, <strong>bold</strong></li>
    </ul>

    <p>The Rust implementation should clean this HTML and extract meaningful text.</p>

    <script>
        // This script should be removed during HTML cleaning
        alert('Should not appear in extracted text');
    </script>
</div>

<footer>
    <p>&copy; 2024 Example Company</p>
</footer>
</body>
</html>"#;
    let cleaned = clean_html_content(html, &mut Vec::new());
    assert!(
        !cleaned.contains("script should be removed"),
        "Script content leaked into output: {}",
        cleaned
    );
    assert!(
        !cleaned.contains("alert("),
        "Script content leaked into output: {}",
        cleaned
    );
    assert!(cleaned.contains("Welcome to Our Service"));
}

#[test]
fn test_html_only_eml_script_stripping() {
    let eml_data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../test_documents/email/html_only.eml"
    ))
    .expect("html_only.eml should exist");
    let result = parse_eml_content(&eml_data).unwrap();
    assert!(
        !result.content.contains("script should be removed"),
        "Script content leaked into content: {}",
        result.content
    );
    assert!(
        !result.content.contains("alert("),
        "Script content leaked into content: {}",
        result.content
    );
    assert!(
        result.content.contains("Welcome to Our Service"),
        "Expected content missing from content: {}",
        result.content
    );
}

#[test]
fn test_parse_msg_content_invalid_with_fallback() {
    let result = parse_msg_content(b"not a msg file", Some(1251));
    assert!(result.is_err());
    assert!(matches!(result.unwrap_err(), XbergError::Parsing { .. }));
}

#[test]
fn test_extract_email_content_invalid_codepage_is_silent() {
    let eml = b"From: a@b.com\r\nSubject: Test\r\n\r\nBody";
    let result = extract_email_content(eml, "message/rfc822", Some(99999), &SecurityLimits::default(), None);
    assert!(result.is_ok());
}

#[test]
fn test_parse_msg_default_unchanged_with_real_fixture() {
    let Some(data) = crate::utils::read_test_fixture("vendored/unstructured/msg/fake-email.msg") else {
        return;
    };
    let result = parse_msg_content(&data, None).unwrap();
    assert!(!result.content.is_empty());
}

#[test]
fn test_parse_msg_reads_binary_html_body_with_attachment() {
    let Some(data) = crate::utils::read_test_fixture("email/msg_with_attachments_alt.msg") else {
        return;
    };

    let result = parse_msg_content(&data, None).unwrap();

    assert_eq!(result.subject.as_deref(), Some("This is the subject"));
    assert_eq!(result.from_email.as_deref(), Some("peterpan@neverland.com"));
    assert_eq!(result.to_emails, vec!["crocodile@neverland.com".to_string()]);
    assert_eq!(result.content, "This is a message");
    assert_eq!(result.html_content.as_deref(), Some("This is a message"));
    assert_eq!(result.attachments.len(), 1);
    assert_eq!(result.attachments[0].filename.as_deref(), Some("canvas.png"));
}

#[test]
fn test_parse_msg_invalid_codepage_falls_back_silently() {
    let Some(data) = crate::utils::read_test_fixture("vendored/unstructured/msg/fake-email.msg") else {
        return;
    };
    let result_invalid = parse_msg_content(&data, Some(99999)).unwrap();
    let result_default = parse_msg_content(&data, None).unwrap();
    assert_eq!(result_invalid.subject, result_default.subject);
    assert_eq!(result_invalid.content, result_default.content);
}

#[test]
fn test_eml_threading_headers() {
    let eml = b"From: alice@example.com\r\n\
        To: bob@example.com\r\n\
        Subject: Re: Thread test\r\n\
        Message-ID: <msg2@example.com>\r\n\
        In-Reply-To: <msg1@example.com>\r\n\
        References: <msg0@example.com> <msg1@example.com>\r\n\
        Reply-To: noreply@example.com\r\n\
        \r\n\
        Reply body";

    let result = parse_eml_content(eml).unwrap();
    assert!(
        result.metadata.contains_key("in_reply_to"),
        "Should extract In-Reply-To header"
    );
    assert!(
        result.metadata.contains_key("references"),
        "Should extract References header"
    );
    assert!(
        result.metadata.contains_key("reply_to"),
        "Should extract Reply-To header"
    );
    assert!(result.metadata.get("reply_to").unwrap().contains("noreply@example.com"));
}

#[test]
fn test_eml_raw_headers() {
    let eml = b"From: alice@example.com\r\n\
        To: bob@example.com\r\n\
        Subject: Header test\r\n\
        Content-Type: text/plain; charset=utf-8\r\n\
        MIME-Version: 1.0\r\n\
        X-Mailer: TestMailer/1.0\r\n\
        List-Id: <test.example.com>\r\n\
        List-Unsubscribe: <mailto:unsub@example.com>\r\n\
        \r\n\
        Body content";

    let result = parse_eml_content(eml).unwrap();
    assert!(
        result.metadata.contains_key("content_type"),
        "Should extract Content-Type"
    );
    assert!(result.metadata.get("content_type").unwrap().contains("text/plain"));
    assert!(
        result.metadata.contains_key("mime_version"),
        "Should extract MIME-Version"
    );
    assert_eq!(result.metadata.get("mime_version").unwrap(), "1.0");
    assert!(result.metadata.contains_key("x_mailer"), "Should extract X-Mailer");
    assert!(result.metadata.get("x_mailer").unwrap().contains("TestMailer"));
    assert!(result.metadata.contains_key("list_id"), "Should extract List-Id");
    assert!(
        result.metadata.contains_key("list_unsubscribe"),
        "Should extract List-Unsubscribe"
    );
}

#[test]
fn test_eml_attachment_details_metadata() {
    let eml = b"From: alice@example.com\r\n\
        To: bob@example.com\r\n\
        Subject: With attachment\r\n\
        MIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"BOUNDARY\"\r\n\
        \r\n\
        --BOUNDARY\r\n\
        Content-Type: text/plain\r\n\
        \r\n\
        Body text\r\n\
        --BOUNDARY\r\n\
        Content-Type: application/pdf\r\n\
        Content-Disposition: attachment; filename=\"report.pdf\"\r\n\
        \r\n\
        FAKEPDFDATA\r\n\
        --BOUNDARY--";

    let result = parse_eml_content(eml).unwrap();
    assert!(!result.attachments.is_empty(), "Should have attachment");
    assert!(
        result.metadata.contains_key("attachment_details"),
        "Should have attachment_details"
    );
    let details = result.metadata.get("attachment_details").unwrap();
    assert!(details.contains("report.pdf"), "Should contain filename");
    assert!(details.contains("application/pdf"), "Should contain mime type");
}

/// A body and an attachment whose base64 ends in a stray `>` are decoded. `mail-parser` stops at
/// that character and keeps the encoded text.
#[test]
fn test_base64_with_a_stray_character_is_decoded() {
    // "Hello Bob, the figures are attached." with a `>` after the last symbol
    let encoded = "SGVsbG8gQm9iLCB0aGUgZmln\r\ndXJlcyBhcmUgYXR0YWNoZWQu>\r\n";

    let body = format!(
        "From: alice@example.com\r\nSubject: Figures\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{encoded}"
    );
    let result = parse_eml_content(body.as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "Hello Bob, the figures are attached.");

    let attachment = format!(
        "From: alice@example.com\r\nSubject: Figures\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"BOUNDARY\"\r\n\r\n\
         --BOUNDARY\r\nContent-Type: text/plain\r\n\r\nSee the note.\r\n\
         --BOUNDARY\r\nContent-Type: text/plain; name=\"note.txt\"\r\n\
         Content-Disposition: attachment; filename=\"note.txt\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{encoded}--BOUNDARY--\r\n"
    );
    let result = parse_eml_content(attachment.as_bytes()).unwrap();
    let note = &result.attachments[0];
    assert_eq!(note.data.as_deref(), Some(&b"Hello Bob, the figures are attached."[..]));
    assert_eq!(note.size, Some(36));
}

/// The contents of a text part are already decoded with its charset, so a UTF-16 body has to be
/// recovered from the message's raw bytes.
#[test]
fn test_utf16_base64_with_a_stray_character_is_decoded() {
    // "Hi" in UTF-16LE is `SABpAA==`; the `>` stops mail-parser's decoder ~keep
    let body = "From: alice@example.com\r\nSubject: Hi\r\nMIME-Version: 1.0\r\n\
                Content-Type: text/plain; charset=utf-16le\r\nContent-Transfer-Encoding: base64\r\n\r\n\
                SA>BpAA==\r\n";
    let result = parse_eml_content(body.as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "Hi");

    let attachment = "From: alice@example.com\r\nSubject: Hi\r\nMIME-Version: 1.0\r\n\
                      Content-Type: multipart/mixed; boundary=\"BOUNDARY\"\r\n\r\n\
                      --BOUNDARY\r\nContent-Type: text/plain\r\n\r\nSee the note.\r\n\
                      --BOUNDARY\r\nContent-Type: text/plain; charset=utf-16le; name=\"hi.txt\"\r\n\
                      Content-Disposition: attachment; filename=\"hi.txt\"\r\n\
                      Content-Transfer-Encoding: base64\r\n\r\nSA>BpAA==\r\n--BOUNDARY--\r\n";
    let result = parse_eml_content(attachment.as_bytes()).unwrap();
    assert_eq!(result.attachments[0].data.as_deref(), Some(&b"H\0i\0"[..]));
}

/// An attached message nested deeper than `mail-parser` parses base64 messages is decoded but
/// not parsed, and flagged `NESTING_LIMIT`. Its contents are decoded already.
#[test]
fn test_attached_message_decoded_by_mail_parser_is_not_decoded_again() {
    use base64::Engine as _;

    let mut message = "From: inner@example.com\r\nSubject: Inner\r\n\r\nInner body\r\n".to_string();
    for level in 0..4 {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&message);
        message = format!(
            "From: level{level}@example.com\r\nSubject: Level {level}\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"B{level}\"\r\n\r\n\
             --B{level}\r\nContent-Type: text/plain\r\n\r\nLevel {level}\r\n\
             --B{level}\r\nContent-Type: message/rfc822\r\nContent-Transfer-Encoding: base64\r\n\r\n\
             {encoded}\r\n--B{level}--\r\n"
        );
    }

    fn flagged_decoded_parts<'a>(message: mail_parser::MessageRef<'a>, out: &mut Vec<mail_parser::MessagePart<'a>>) {
        for part in message.parts() {
            match part.kind() {
                mail_parser::PartKind::Message(nested) => flagged_decoded_parts(nested, out),
                _ if part.flags().contains(mail_parser::PartFlags::NESTING_LIMIT)
                    && part.encoding() == mail_parser::Encoding::Base64 =>
                {
                    out.push(part)
                }
                _ => {}
            }
        }
    }
    let parsed = mail_parser::MessageParser::default().parse(message.as_bytes()).unwrap();
    let mut flagged = Vec::new();
    flagged_decoded_parts(parsed.root(), &mut flagged);

    assert_eq!(
        flagged.len(),
        1,
        "expected the innermost message to be decoded but not parsed"
    );
    let part = flagged[0];
    assert!(
        part.decoded().starts_with(b"From: inner@example.com"),
        "got {:?}",
        String::from_utf8_lossy(part.decoded().as_ref())
    );
    assert_eq!(recover_base64_contents(&part), None);
}

/// The base64 of this PDF has a `>` in its last line, and after it one symbol is left on its own,
/// since the message was cut off in the middle of the file.
#[test]
fn test_truncated_base64_attachment_is_decoded_as_far_as_it_goes() {
    let eml_data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../test_documents/email/mailgun_pdf_attachment.eml"
    ))
    .expect("mailgun_pdf_attachment.eml should exist");
    let result = parse_eml_content(&eml_data).unwrap();
    let pdf = result.attachments[0].data.as_deref().expect("attachment data");
    assert!(pdf.starts_with(b"%PDF-1.3"), "got {:?}", &pdf[..pdf.len().min(16)]);
    assert!(
        pdf.windows(33)
            .any(|window| window == b"/MediaBox [0 0 612.0000 792.0000]"),
        "got {:?}",
        String::from_utf8_lossy(pdf)
    );
    assert_eq!(pdf.len(), 411);
}

fn single_part_eml(transfer_encoding: &str, body: &str) -> String {
    format!(
        "From: alice@example.com\r\nSubject: Figures\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: {transfer_encoding}\r\n\r\n{body}"
    )
}

/// A plain sentence in a part labelled base64 is not base64, so the body and the attachment keep
/// the sentence.
#[test]
fn test_plain_text_labelled_base64_keeps_its_words() {
    let sentence = "Hello Bob, the figures are attached.";
    let result = parse_eml_content(single_part_eml("base64", &format!("{sentence}\r\n")).as_bytes()).unwrap();
    assert_eq!(result.content.trim(), sentence);

    let tabbed = "Hello\tBob,\tthe\tfigures\tare\tattached.";
    let result = parse_eml_content(single_part_eml("base64", &format!("{tabbed}\r\n")).as_bytes()).unwrap();
    assert_eq!(result.content.trim(), tabbed);

    let attachment = format!(
        "From: alice@example.com\r\nSubject: Figures\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"BOUNDARY\"\r\n\r\n\
         --BOUNDARY\r\nContent-Type: text/plain\r\n\r\nSee the note.\r\n\
         --BOUNDARY\r\nContent-Type: text/plain; name=\"note.txt\"\r\n\
         Content-Disposition: attachment; filename=\"note.txt\"\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n{sentence}\r\n--BOUNDARY--\r\n"
    );
    let result = parse_eml_content(attachment.as_bytes()).unwrap();
    let note = result.attachments[0].data.as_deref().expect("attachment data");
    assert_eq!(String::from_utf8_lossy(note).trim(), sentence);
}

/// Only a space between two symbols reads as words. A stray character next to a space does not.
#[test]
fn test_stray_characters_next_to_spaces_still_decode() {
    let result = parse_eml_content(single_part_eml("base64", "SGVs >b> G8=\r\n").as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "Hello");
}

/// A quoted-printable part that `mail-parser` cannot decode keeps its text: only a part labelled
/// base64 is decoded again.
#[test]
fn test_quoted_printable_with_a_decoding_problem_is_not_read_as_base64() {
    let result = parse_eml_content(single_part_eml("quoted-printable", "if (a==b) return;\r\n").as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "if (a==b) return;");
}

/// RFC 2045 takes the first `=` as the end of the data, so the symbols after it are not decoded.
#[test]
fn test_recovered_base64_ends_at_the_first_padding_character() {
    let result = parse_eml_content(single_part_eml("base64", "SGVs>bG8=\r\nV29ybGQ=\r\n").as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "Hello");
}

/// Base64 that is cut off after two symbols of a group still holds one whole byte there.
#[test]
fn test_base64_cut_off_inside_a_group_keeps_its_last_whole_byte() {
    let result = parse_eml_content(single_part_eml("base64", "SGVsbG8gV2>\r\n").as_bytes()).unwrap();
    assert_eq!(result.content.trim(), "Hello W");
}

/// Each text body is recovered from its own part.
#[test]
fn test_second_text_body_with_a_stray_character_is_decoded() {
    let eml = "From: alice@example.com\r\nSubject: Figures\r\nMIME-Version: 1.0\r\n\
               Content-Type: multipart/mixed; boundary=\"OUTER\"\r\n\r\n\
               --OUTER\r\nContent-Type: text/plain\r\n\r\nIntro.\r\n\
               --OUTER\r\nContent-Type: multipart/alternative; boundary=\"INNER\"\r\n\r\n\
               --INNER\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n\
               V29y>bGQ=\r\n\
               --INNER\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>World</p>\r\n\
               --INNER--\r\n--OUTER--\r\n";
    let result = parse_eml_content(eml.as_bytes()).unwrap();
    assert_eq!(result.plain_text.as_deref(), Some("Intro.\n\nWorld"));
}

#[test]
fn test_extract_raw_headers_function() {
    let data = b"From: alice@example.com\r\n\
        Content-Type: multipart/mixed; boundary=foo\r\n\
        MIME-Version: 1.0\r\n\
        X-Mailer: MyApp/2.0\r\n\
        User-Agent: MyAgent/1.0\r\n\
        \r\n\
        Body";

    let headers = extract_raw_headers(data);
    assert_eq!(headers.get("content_type").unwrap(), "multipart/mixed; boundary=foo");
    assert_eq!(headers.get("mime_version").unwrap(), "1.0");
    assert_eq!(headers.get("x_mailer").unwrap(), "MyApp/2.0");
    assert_eq!(headers.get("user_agent").unwrap(), "MyAgent/1.0");
}

#[test]
fn test_find_header_section_end_crlf_separator() {
    let data = b"From: alice@example.com\r\n\r\nBody";
    // The header line is 23 bytes, so the separator STARTS at index 23; both the
    // old windows().position() and memmem::find return the match start, not its end.
    assert_eq!(find_header_section_end(data, 8192), 23);
}

#[test]
fn test_find_header_section_end_lf_only_separator() {
    let data = b"From: alice@example.com\n\nBody";
    assert_eq!(find_header_section_end(data, 8192), 23);
}

#[test]
fn test_find_header_section_end_no_separator_falls_back_to_cap() {
    let data = b"From: alice@example.com, no blank line here";
    assert_eq!(find_header_section_end(data, 10), 10);
}

#[test]
fn test_find_header_section_end_no_separator_shorter_than_cap() {
    let data = b"short";
    assert_eq!(find_header_section_end(data, 8192), data.len());
}

#[test]
fn test_decompress_rtf_compressed_crafted_raw_size_does_not_over_allocate() {
    let mut data = Vec::with_capacity(20);
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    data.extend_from_slice(&0x75465a4cu32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&[0x00, b'A', b'B', b'C']);

    let result = decompress_rtf_compressed(&data);
    let out = result.expect("should decompress without error");
    assert!(out.len() < 16, "output should be tiny, not a huge allocation");
}

#[test]
fn test_decompress_rtf_compressed_cap_is_hint_only() {
    let payload: &[u8] = &[
        0x00, b'A', b'B', b'C', b'D', b'E', b'F', b'G', b'H', 0x00, b'I', b'J', b'K', b'L', b'M', b'N', b'O', b'P',
        0x00, b'Q', b'R', b'S', b'T', b'U', b'V', b'W', b'X',
    ];
    let comp_size = (12 + payload.len()) as u32;
    let raw_size = 1u32;
    let mut data: Vec<u8> = Vec::new();
    data.extend_from_slice(&comp_size.to_le_bytes());
    data.extend_from_slice(&raw_size.to_le_bytes());
    data.extend_from_slice(&0x75465a4cu32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(payload);

    let out = decompress_rtf_compressed(&data).expect("should decompress");
    assert_eq!(
        out.len(),
        24,
        "Vec must grow past the raw_size=1 hint to hold all 24 bytes"
    );
    assert_eq!(&out[..8], b"ABCDEFGH");
}

#[test]
fn test_decompress_rtf_compressed_too_short() {
    assert!(decompress_rtf_compressed(&[0u8; 10]).is_none());
}

#[test]
fn test_decompress_rtf_compressed_bad_magic() {
    let mut data = [0u8; 16];
    data[8..12].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    assert!(decompress_rtf_compressed(&data).is_none());
}

#[test]
fn test_decompress_rtf_compressed_uncompressed_magic() {
    let rtf_payload = b"{\\rtf1 Hello}";
    let comp_size = (rtf_payload.len() + 12) as u32;
    let raw_size = rtf_payload.len() as u32;
    let mut data = Vec::new();
    data.extend_from_slice(&comp_size.to_le_bytes());
    data.extend_from_slice(&raw_size.to_le_bytes());
    data.extend_from_slice(&0x414c_454du32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(rtf_payload);

    let result = decompress_rtf_compressed(&data).unwrap();
    assert_eq!(result, rtf_payload);
}

#[test]
fn test_strip_rtf_to_plain_text_basic() {
    let rtf = b"{\\rtf1\\ansi\\deff0 Hello World}";
    let result = strip_rtf_to_plain_text(rtf);
    assert_eq!(result, "Hello World");
}

#[test]
fn test_strip_rtf_to_plain_text_par() {
    let rtf = b"{\\rtf1\\ansi Line 1\\par Line 2}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(result.contains("Line 1"));
    assert!(result.contains("Line 2"));
    assert!(result.contains('\n'));
}

#[test]
fn test_strip_rtf_to_plain_text_unicode() {
    let rtf = b"{\\rtf1 Price: \\u8364?100}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(result.contains('\u{20AC}'));
    assert!(result.contains("100"));
}

#[test]
fn test_strip_rtf_to_plain_text_hex_escape() {
    let rtf = b"{\\rtf1 caf\\'e9}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(result.contains("caf\u{00e9}"));
}

#[test]
fn test_strip_rtf_to_plain_text_skips_fonttbl() {
    let rtf = b"{\\rtf1{\\fonttbl{\\f0 Arial;}}{\\f0 Visible text}}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(!result.contains("Arial"));
    assert!(result.contains("Visible text"));
}

#[test]
fn test_strip_rtf_to_plain_text_escaped_braces() {
    let rtf = b"{\\rtf1 Open \\{ and close \\}}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(result.contains("Open {"));
    assert!(result.contains("close }"));
}

#[test]
fn test_strip_rtf_to_plain_text_empty() {
    let rtf = b"{\\rtf1}";
    let result = strip_rtf_to_plain_text(rtf);
    assert!(result.is_empty());
}

#[test]
fn test_maybe_transcode_utf16_robustness() {
    let tiny_ambiguous = b"t\0e\0";
    assert!(maybe_transcode_utf16(tiny_ambiguous).is_none());

    let mut with_bom_le = vec![0xFF, 0xFE];
    with_bom_le.extend_from_slice(&"Test".encode_utf16().flat_map(|u| u.to_le_bytes()).collect::<Vec<u8>>());
    let result = maybe_transcode_utf16(&with_bom_le).expect("Should transcode LE with BOM");
    assert_eq!(String::from_utf8(result).unwrap(), "Test");

    let mut with_bom_be = vec![0xFE, 0xFF];
    with_bom_be.extend_from_slice(&"Test".encode_utf16().flat_map(|u| u.to_be_bytes()).collect::<Vec<u8>>());
    let result = maybe_transcode_utf16(&with_bom_be).expect("Should transcode BE with BOM");
    assert_eq!(String::from_utf8(result).unwrap(), "Test");

    let long_text = "Subject: This is a long enough string to trigger the heuristic.";
    let long_utf16_le: Vec<u8> = long_text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let result = maybe_transcode_utf16(&long_utf16_le).expect("Should transcode long non-BOM LE");
    assert_eq!(String::from_utf8(result).unwrap(), long_text);

    let long_utf8 = b"Subject: This is a normal UTF-8 string without any null bytes.";
    assert!(maybe_transcode_utf16(long_utf8).is_none());
}

#[test]
fn should_tag_strip_an_html_body_over_the_element_cap_instead_of_converting_it() {
    let html = "<p>one</p><p>two</p>";
    let mut warnings = Vec::new();
    assert_eq!(clean_html_content_within(html, 4, &mut warnings), "one\n\ntwo");
    assert!(warnings.is_empty(), "{warnings:?}");

    let cleaned = clean_html_content_within(html, 3, &mut warnings);
    assert_eq!(cleaned, "one two", "the regex stripper ran, not the converter");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].source, "email");
    assert!(
        warnings[0].message.contains("security_limits.max_html_elements"),
        "{}",
        warnings[0].message
    );
}

#[test]
fn should_apply_the_configured_element_cap_to_an_eml_html_body() {
    let eml = b"From: a@example.com\r\nTo: b@example.com\r\nSubject: cap\r\nContent-Type: text/html\r\n\r\n<p>one</p><p>two</p>\r\n";
    let limits = SecurityLimits {
        max_html_elements: 3,
        ..SecurityLimits::default()
    };
    for parsed in [
        extract_email_content_with_nested(eml, "message/rfc822", None, None, &limits, None)
            .expect("parse EML with nesting"),
        extract_email_content(eml, "message/rfc822", None, &limits, None).expect("parse EML"),
    ] {
        assert_eq!(parsed.result.content, "one two");
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.message.contains("security_limits.max_html_elements")),
            "{:?}",
            parsed.warnings
        );
    }
}

#[test]
fn should_skip_msg_streams_beyond_the_archive_size_limit_with_a_warning() {
    use std::io::Write;

    let mut comp = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).expect("create");
    comp.create_stream("/__substg1.0_0037001E")
        .expect("subject")
        .write_all(b"kept")
        .expect("write");
    comp.create_storage("/__attach_version1.0_#00000000").expect("storage");
    comp.create_stream("/__attach_version1.0_#00000000/__substg1.0_37010102")
        .expect("data")
        .write_all(&[1u8; 100])
        .expect("write");
    comp.flush().expect("flush");
    let data = comp.into_inner().into_inner();
    let limits = SecurityLimits {
        max_archive_size: 50,
        ..SecurityLimits::default()
    };

    let (result, _, warnings) = parse_msg_content_with_nested(&data, None, &limits, None).expect("parse");

    assert_eq!(result.subject.as_deref(), Some("kept"));
    assert_eq!(result.attachments.len(), 1);
    assert!(result.attachments[0].data.is_none());
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].source, "msg_extraction");
}

#[test]
fn should_write_the_msg_submit_time_as_rfc3339_or_nothing() {
    use std::io::Write;

    let cases = [
        (133_549_776_009_999_999_u64, Some("2024-03-15T12:00:00.9999999Z")),
        (0, None),
    ];
    for (filetime, expected) in cases {
        let mut properties = vec![0u8; 32];
        properties.extend_from_slice(&0x0040_u16.to_le_bytes());
        properties.extend_from_slice(&0x0039_u16.to_le_bytes());
        properties.extend_from_slice(&[0u8; 4]);
        properties.extend_from_slice(&filetime.to_le_bytes());
        let mut comp = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).expect("create");
        comp.create_stream("/__properties_version1.0")
            .expect("properties")
            .write_all(&properties)
            .expect("write");
        comp.flush().expect("flush");

        let result = parse_msg_content(&comp.into_inner().into_inner(), None).expect("parse");

        assert_eq!(result.date.as_deref(), expected, "{filetime}");
    }
}

#[test]
fn should_read_the_fallbacks_surrogates_code_page_and_data_groups_of_an_rtf_body() {
    let cases: [(&[u8], &str); 9] = [
        (b"{\\rtf1 caf\\u233\\'e9!}", "caf\u{e9}!"),
        (b"{\\rtf1\\uc2 \\u26085\\'93\\'fa.}", "\u{65e5}."),
        (b"{\\rtf1 \\u-10179?\\u-8704?}", "\u{1f600}"),
        (b"{\\rtf1\\ansi\\ansicpg1251 \\'cf\\'f0}", "\u{41f}\u{440}"),
        (b"{\\rtf1\\ansi\\ansicpg932 \\'93\\'fa}", "\u{65e5}"),
        (
            b"{\\rtf1 a{\\pict\\pngblip 89504e47}b{\\object{\\*\\objdata 0105}{\\result c}}}",
            "abc",
        ),
        (b"{\\rtf1 a{\\pict\\bin3 }{\\}b}", "ab"),
        (b"{\\rtf1 don\\rquote t\\~stop}", "don\u{2019}t\u{a0}stop"),
        (b"{\\rtf1\\uc0 {{{\\uc1}}}a\\u233 b}", "a\u{e9}b"),
    ];

    for (rtf, expected) in cases {
        assert_eq!(
            strip_rtf_to_plain_text(rtf),
            expected,
            "{}",
            String::from_utf8_lossy(rtf)
        );
    }
}

#[test]
fn should_put_a_forwarded_message_without_a_note_into_the_content() {
    let plain = b"From: a@example.com\r\nSubject: Fwd\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: message/rfc822\r\n\r\n\
From: c@example.com\r\nSubject: Inner\r\n\r\nForwarded body\r\n--b--\r\n";
    let html = b"From: a@example.com\r\nSubject: Fwd\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: message/rfc822\r\n\r\n\
From: c@example.com\r\nSubject: Inner\r\nContent-Type: text/html\r\n\r\n<p>Forwarded body</p>\r\n--b--\r\n";

    for eml in [&plain[..], &html[..]] {
        let parsed =
            extract_email_content(eml, "message/rfc822", None, &SecurityLimits::default(), None).expect("parse EML");

        assert_eq!(parsed.result.content, "Forwarded body");
    }
}

#[test]
fn should_warn_when_an_embedded_msg_message_is_left_out() {
    use std::io::Write;

    let attachment = "/__attach_version1.0_#00000000";
    let mut attach_method = vec![0u8; 8];
    attach_method.extend_from_slice(&0x0003_u16.to_le_bytes());
    attach_method.extend_from_slice(&0x3705_u16.to_le_bytes());
    attach_method.extend_from_slice(&[0u8; 4]);
    attach_method.extend_from_slice(&5_u64.to_le_bytes());
    let mut comp = cfb::CompoundFile::create(std::io::Cursor::new(Vec::new())).expect("create");
    comp.create_storage(attachment).expect("attachment");
    comp.create_stream(format!("{attachment}/__properties_version1.0"))
        .expect("properties")
        .write_all(&attach_method)
        .expect("write");
    comp.create_storage(format!("{attachment}/__substg1.0_3701000D"))
        .expect("embedded message");
    comp.flush().expect("flush");
    let data = comp.into_inner().into_inner();

    let parsed = extract_email_content(
        &data,
        "application/vnd.ms-outlook",
        None,
        &SecurityLimits::default(),
        None,
    )
    .expect("parse MSG");

    let warnings: Vec<&str> = parsed.warnings.iter().map(|w| w.message.as_ref()).collect();
    assert_eq!(
        warnings,
        [
            "The text of 1 embedded message(s) is not included: embedded messages are not read with max_archive_depth 0 or by synchronous extraction"
        ]
    );
}
