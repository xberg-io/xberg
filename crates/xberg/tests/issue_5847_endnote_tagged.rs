#![cfg(feature = "office")]

mod helpers;

use helpers::extract_uri_document;
use xberg::core::config::ExtractionConfig;
use xberg::types::metadata::FormatMetadata;

#[tokio::test]
async fn endnote_tagged_file_extracts_title_author_and_abstract() {
    let dir = tempfile::tempdir().expect("create EndNote test directory");
    let file = dir.path().join("sample.enw");
    std::fs::write(
        &file,
        "%0 Report\n%T harbour tide report\n%A Harbour Team,\n%D 2026\n\
         %X The quiet crew measured 3.75 metres at the harbour before sunrise.\n",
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
