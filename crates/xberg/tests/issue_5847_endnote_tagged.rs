#![cfg(feature = "office")]

mod helpers;

use helpers::{extract_bytes_document, extract_uri_document};
use xberg::core::config::ExtractionConfig;
use xberg::types::metadata::FormatMetadata;

#[tokio::test]
async fn endnote_tagged_file_extracts_title_author_and_abstract() {
    assert_endnote_tagged_file("").await;
}

#[tokio::test]
async fn endnote_tagged_file_with_preamble_extracts_the_record() {
    assert_endnote_tagged_file("Exported references\n").await;
}

async fn assert_endnote_tagged_file(preamble: &str) {
    let dir = tempfile::tempdir().expect("create EndNote test directory");
    let file = dir.path().join("sample.enw");
    std::fs::write(
        &file,
        format!(
            "{preamble}%0 Report\n%T harbour tide report\n%A Harbour Team,\n%D 2026\n\
             %X The quiet crew measured 3.75 metres at the harbour before sunrise.\n"
        ),
    )
    .expect("write the reported EndNote file");
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };

    let result = extract_uri_document(&file, None, &config)
        .await
        .expect("extract EndNote by its file extension");
    assert!(result.content.contains("Title: harbour tide report"));
    assert!(result.content.contains("Authors: Harbour Team"));
    assert!(
        result
            .content
            .contains("Abstract: The quiet crew measured 3.75 metres at the harbour before sunrise.")
    );
    let Some(FormatMetadata::Citation(metadata)) = result.metadata.format else {
        panic!("expected structured citation metadata");
    };
    assert_eq!(metadata.citation_count, 1);
    assert_eq!(metadata.format.as_deref(), Some("EndNote Tagged"));
    assert_eq!(metadata.authors, ["Harbour Team"]);
    assert!(
        !result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "citation")
    );
}

#[tokio::test]
async fn endnote_xml_with_tagged_text_in_a_comment_uses_xml() {
    let xml = br#"<!-- Sample tagged citation
%0 Report
%T Title in the comment
-->
<xml><records><record><titles><title>Title in the XML record</title></titles></record></records></xml>"#;
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };

    let result = extract_bytes_document(xml, "application/x-endnote+xml", &config)
        .await
        .expect("extract EndNote XML");
    assert!(result.content.contains("Title: Title in the XML record"));
    assert!(!result.content.contains("Title in the comment"));
    let Some(FormatMetadata::Citation(metadata)) = result.metadata.format else {
        panic!("expected structured citation metadata");
    };
    assert_eq!(metadata.citation_count, 1);
    assert_eq!(metadata.format.as_deref(), Some("EndNote XML"));
    assert!(
        !result
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "citation")
    );
}
