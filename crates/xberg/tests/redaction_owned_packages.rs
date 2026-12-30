#![cfg(all(
    feature = "redaction",
    feature = "tokio-runtime",
    any(feature = "office", feature = "pdf")
))]

use xberg::core::config::redaction::{RedactionConfig, RedactionTerm};
use xberg::types::ArchiveEntry;
use xberg::types::redaction::RedactionStrategy;
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, OutputFormat, XbergError, extract, redact_external};

const FORMATS: &[&str] = &[
    #[cfg(feature = "office")]
    "docx",
    #[cfg(feature = "pdf")]
    "pdf",
];

const PERSON: &str = "Sample Person";

fn redaction_config() -> RedactionConfig {
    RedactionConfig {
        strategy: RedactionStrategy::Mask,
        custom_terms: vec![RedactionTerm::labeled("person", PERSON)],
        ..Default::default()
    }
}

async fn package(format: &str) -> ExtractedDocument {
    let source = format!("Meeting notes for {PERSON}.");
    let config = ExtractionConfig {
        output_format: OutputFormat::Custom(format.into()),
        use_cache: false,
        ..Default::default()
    };
    let mut response = extract(
        ExtractInput::from_bytes(source.into_bytes(), "text/plain", None),
        &config,
    )
    .await
    .expect("generate a package with the built-in renderer");
    assert_eq!(response.results.len(), 1);
    let doc = response.results.pop().unwrap();
    assert_eq!(doc.metadata.output_format.as_deref(), Some(format));
    assert!(doc.redaction_report.is_none());
    doc
}

fn assert_package_refusal(error: XbergError) {
    assert!(matches!(
        error,
        XbergError::Validation { message, .. } if message.contains("packaged document")
    ));
}

#[tokio::test]
async fn owned_redaction_refuses_a_finished_package() {
    for format in FORMATS {
        let doc = package(format).await;
        let error = redact_external(doc, redaction_config(), "[]", None, None)
            .await
            .expect_err("redaction requires the text before packaging");
        assert_package_refusal(error);
    }
}

#[tokio::test]
async fn owned_redaction_refuses_a_nested_package_before_changing_text() {
    for format in FORMATS {
        let child = package(format).await;
        let mut parent = ExtractedDocument::default();
        parent.content = PERSON.to_string();
        parent.children.push(ArchiveEntry {
            path: format!("meeting.{format}"),
            mime_type: child.mime_type.to_string(),
            result: Box::new(child),
        });
        let error = xberg::text::redaction::redact(&mut parent, &redaction_config())
            .await
            .expect_err("opaque nested packages need a pre-packaging redaction pass");
        assert_package_refusal(error);
        assert_eq!(parent.content, PERSON);
        assert!(parent.redaction_report.is_none());

        // The same owned text remains supported once the opaque result is removed.
        parent.children.clear();
        xberg::text::redaction::redact(&mut parent, &redaction_config())
            .await
            .unwrap();
        assert!(!parent.content.contains(PERSON));
    }
}

#[cfg(feature = "archives")]
#[tokio::test]
async fn pipeline_redaction_preserves_the_finished_child_package() {
    use base64::Engine as _;
    use std::io::{Cursor, Write};

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("meeting.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    write!(zip, "Meeting notes for {PERSON}.").unwrap();
    let input = zip.finish().unwrap().into_inner();

    for format in FORMATS {
        let config = ExtractionConfig {
            output_format: OutputFormat::Custom((*format).into()),
            redaction: Some(redaction_config()),
            use_cache: false,
            ..Default::default()
        };
        let response = extract(
            ExtractInput::from_bytes(input.clone(), "application/zip", None),
            &config,
        )
        .await
        .expect("extract and redact the archive recursively");
        assert_eq!(response.results.len(), 1);
        let children = &response.results[0].children;
        assert_eq!(children.len(), 1);
        let child = &children[0].result;
        assert_eq!(child.metadata.output_format.as_deref(), Some(*format));
        assert!(child.redaction_report.is_some());
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&child.content)
            .expect("child still contains a valid encoded package");
        let mime = if *format == "docx" {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        } else {
            "application/pdf"
        };
        let plain = ExtractionConfig {
            output_format: OutputFormat::Plain,
            use_cache: false,
            ..Default::default()
        };
        let reopened = extract(ExtractInput::from_bytes(bytes, mime, None), &plain)
            .await
            .expect("reopen the child package");
        assert_eq!(reopened.results.len(), 1);
        let text = &reopened.results[0].content;
        assert!(text.contains("Meeting notes"));
        assert!(!text.contains(PERSON));
    }
}

#[tokio::test]
async fn public_redaction_processor_refuses_an_owned_package_only_when_enabled() {
    use xberg::plugins::{PostProcessor, processor::builtin::redaction::RedactionProcessor};

    for format in FORMATS {
        let mut doc = package(format).await;
        let before = doc.content.clone();
        let processor = RedactionProcessor;
        let mut config = ExtractionConfig::default();
        processor.process(&mut doc, &config).await.unwrap();
        assert_eq!(doc.content, before);
        assert!(doc.redaction_report.is_none());

        config.redaction = Some(redaction_config());
        let error = processor
            .process(&mut doc, &config)
            .await
            .expect_err("public processor cannot inspect the packaged bytes");
        assert!(matches!(
            error,
            XbergError::Plugin { plugin_name, message }
                if plugin_name == "redaction" && message.contains("packaged document")
        ));
        assert_eq!(doc.content, before);
        assert!(doc.redaction_report.is_none());
    }
}
