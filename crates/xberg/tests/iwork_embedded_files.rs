//! Files placed in iWork documents are returned as child documents (#5787).
//!
//! The packages are synthetic; `fixtures/iwork/generate.py` writes them.

#![cfg(all(feature = "iwork", feature = "pdf", feature = "tokio-runtime"))]

use std::path::PathBuf;
use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, SecurityLimits, extract};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/iwork")
        .join(name)
}

/// Extract a fixture by path and from its bytes.
async fn extract_both(name: &str, mime_type: &str, config: &ExtractionConfig) -> [ExtractedDocument; 2] {
    let path = fixture(name);
    let bytes = std::fs::read(&path).expect("read fixture");
    let mut documents = Vec::new();
    for input in [
        ExtractInput::from_uri(path.to_string_lossy()),
        ExtractInput::from_bytes(bytes, mime_type, None),
    ] {
        let mut response = extract(input, config).await.expect("extract");
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(response.results.len(), 1);
        documents.push(response.results.remove(0));
    }
    documents.try_into().expect("two documents")
}

async fn assert_only_the_placed_pdf_is_a_child(name: &str, mime_type: &str, app: &str, parent_text: &str) {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    for document in extract_both(name, mime_type, &config).await {
        assert_eq!(document.mime_type, mime_type);
        assert!(document.content.contains(parent_text), "{}", document.content);
        let children: Vec<&str> = document.children.iter().map(|child| child.path.as_str()).collect();
        assert_eq!(children, [format!("Data/{app} attachment-1.pdf")]);
        assert_eq!(document.children[0].mime_type, "application/pdf");
        let text = &document.children[0].result.content;
        assert!(text.contains(&format!("Text of the file placed in {app}")), "{text}");
        assert!(
            document.processing_warnings.is_empty(),
            "{:?}",
            document.processing_warnings
        );
    }

    let too_small = ExtractionConfig {
        max_embedded_file_bytes: Some(16),
        ..config.clone()
    };
    for document in extract_both(name, mime_type, &too_small).await {
        assert!(document.content.contains(parent_text), "{}", document.content);
        assert!(document.children.is_empty());
        let warnings = &document.processing_warnings;
        assert!(
            warnings
                .iter()
                .any(|warning| warning.message.contains(&format!("Data/{app} attachment-1.pdf"))),
            "{warnings:?}"
        );
    }

    let config = ExtractionConfig {
        max_archive_depth: 0,
        ..config
    };
    for document in extract_both(name, mime_type, &config).await {
        assert!(document.content.contains(parent_text), "{}", document.content);
        assert!(document.children.is_empty());
    }
}

#[tokio::test]
async fn pages_returns_the_placed_file() {
    assert_only_the_placed_pdf_is_a_child(
        "embedded.pages",
        "application/x-iwork-pages-sffpages",
        "Pages",
        "Text of the Pages document",
    )
    .await;
}

#[tokio::test]
async fn numbers_returns_the_placed_file() {
    assert_only_the_placed_pdf_is_a_child(
        "embedded.numbers",
        "application/x-iwork-numbers-sffnumbers",
        "Numbers",
        "Text of the Numbers cell",
    )
    .await;
}

#[tokio::test]
async fn keynote_returns_the_placed_file_and_not_the_one_on_a_template_slide() {
    assert_only_the_placed_pdf_is_a_child(
        "embedded.key",
        "application/x-iwork-keynote-sffkey",
        "Keynote",
        "Text of the Keynote slide",
    )
    .await;
}

/// Whatever limit stops the search for files, the text is the same as without the search.
#[tokio::test]
async fn a_limit_on_the_search_for_files_does_not_change_the_parent_text() {
    for (name, mime_type) in [
        ("embedded.pages", "application/x-iwork-pages-sffpages"),
        ("embedded.numbers", "application/x-iwork-numbers-sffnumbers"),
        ("embedded.key", "application/x-iwork-keynote-sffkey"),
    ] {
        let bytes = std::fs::read(fixture(name)).expect("read fixture");
        let mut stopped = 0;
        for max_iterations in (10..600).step_by(10) {
            let mut documents = Vec::new();
            for max_archive_depth in [ExtractionConfig::default().max_archive_depth, 0] {
                let config = ExtractionConfig {
                    max_archive_depth,
                    use_cache: false,
                    security_limits: Some(SecurityLimits {
                        max_iterations,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let input = ExtractInput::from_bytes(bytes.clone(), mime_type, None);
                let results = extract(input, &config).await.map(|response| response.results);
                documents.push(results.ok().and_then(|mut results| results.pop()));
            }
            let without = documents.pop().unwrap();
            let with = documents.pop().unwrap();
            assert_eq!(
                with.as_ref().map(|document| &document.content),
                without.as_ref().map(|document| &document.content),
                "{name} at {max_iterations}"
            );
            stopped += usize::from(with.is_some_and(|document| {
                document.children.is_empty()
                    && document
                        .processing_warnings
                        .iter()
                        .any(|warning| warning.message.starts_with("Skipped all embedded files: "))
            }));
        }
        assert!(stopped > 0, "{name}: no limit stopped only the search");
    }
}
