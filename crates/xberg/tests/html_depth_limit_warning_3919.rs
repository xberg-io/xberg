//! HTML nested past the conversion library's DOM depth limit loses the nodes below that limit.
//! The library reported the loss only in its own result warnings, which the HTML extractor never
//! read, so the extraction returned `Ok` with no processing warning (#3919). ~keep

#![cfg(feature = "html")]

use xberg::core::config::ExtractionConfig;

mod helpers;
use helpers::extract_bytes_document;

fn nested_page(depth: usize) -> String {
    format!(
        "<html><body>{}deep text{}<p>after</p></body></html>",
        "<div>".repeat(depth),
        "</div>".repeat(depth)
    )
}

#[tokio::test]
async fn should_warn_when_nesting_exceeds_the_html_depth_limit() {
    let result = extract_bytes_document(nested_page(2000).as_bytes(), "text/html", &ExtractionConfig::default())
        .await
        .expect("the page extracts");

    assert!(result.content.contains("after"), "content: {:?}", result.content);
    let depth_warnings: Vec<_> = result
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "html" && warning.message.contains("depth limit"))
        .collect();
    assert_eq!(
        depth_warnings.len(),
        1,
        "expected one depth-limit warning, got {:?}",
        result.processing_warnings
    );
    assert!(
        depth_warnings[0].message.starts_with("HTML conversion: "),
        "{:?}",
        depth_warnings[0].message
    );
}

#[tokio::test]
async fn should_not_warn_when_nesting_stays_within_the_html_depth_limit() {
    let result = extract_bytes_document(nested_page(100).as_bytes(), "text/html", &ExtractionConfig::default())
        .await
        .expect("the page extracts");

    assert!(result.content.contains("deep text"), "content: {:?}", result.content);
    assert!(
        result.processing_warnings.is_empty(),
        "unexpected warnings: {:?}",
        result.processing_warnings
    );
}

#[tokio::test]
async fn should_keep_depth_warnings_from_the_metadata_walk_under_emphasis() {
    let html = format!(
        "<html><body><p><strong>{}<a href='https://example.test/deep'>deep link</a>{}</strong></p><p>after</p></body></html>",
        "<span>".repeat(20),
        "</span>".repeat(20),
    );
    let extract = |extract_metadata| ExtractionConfig {
        output_format: xberg::core::config::OutputFormat::Markdown,
        use_cache: false,
        html_options: Some(xberg::ConversionOptions {
            extract_metadata,
            max_depth: Some(12),
            ..Default::default()
        }),
        ..Default::default()
    };
    let tree_only = extract_bytes_document(html.as_bytes(), "text/html", &extract(false))
        .await
        .expect("the HTML tree extracts");
    assert!(
        tree_only.processing_warnings.is_empty(),
        "the preserved tree did not reach the limit"
    );
    assert!(tree_only.content.contains("after"));

    let both = extract_bytes_document(html.as_bytes(), "text/html", &extract(true))
        .await
        .expect("HTML and its metadata extract");
    assert_eq!(both.content, tree_only.content);
    let depth_warnings: Vec<_> = both
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "html" && warning.message.contains("depth limit"))
        .collect();
    assert_eq!(depth_warnings.len(), 1, "{:?}", both.processing_warnings);
    assert!(depth_warnings[0].message.starts_with("HTML conversion: "));
}
