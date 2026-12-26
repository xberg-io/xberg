use super::*;

fn redacting_config() -> ExtractionConfig {
    ExtractionConfig {
        redaction: Some(Default::default()),
        ..Default::default()
    }
}

#[tokio::test]
async fn the_links_and_html_metadata_of_a_url_page_pass_through_the_pipeline() {
    let scrape = ScrapeResult {
        final_url: "https://example.com/team".to_string(),
        content_type: "text/html".to_string(),
        html: concat!(
            "<html><head><meta name=\"author\" content=\"jane@example.com\"></head>",
            "<body><a href=\"mailto:john@example.com\">john@example.com</a></body></html>"
        )
        .to_string(),
        links: vec![crawlberg::LinkInfo {
            url: "mailto:john@example.com".to_string(),
            text: "john@example.com".to_string(),
            ..Default::default()
        }],
        markdown: Some(crawlberg::MarkdownResult {
            content: "Our team".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let result = result_from_scrape_page(scrape, &redacting_config(), 0).await.unwrap();

    assert_eq!(result.uris.as_ref().map(Vec::len), Some(1));
    assert!(matches!(
        result.metadata.format,
        Some(crate::types::FormatMetadata::Html(ref html)) if html.author.is_some()
    ));
    let serialized = serde_json::to_string(&result).unwrap();
    assert!(!serialized.contains("jane@example.com"), "{serialized}");
    assert!(!serialized.contains("john@example.com"), "{serialized}");
}

#[tokio::test]
async fn the_file_name_of_a_downloaded_document_passes_through_the_pipeline() {
    let document = DownloadedDocument {
        url: "https://example.com/download".to_string(),
        mime_type: "text/plain".into(),
        content: b"minutes of the meeting".to_vec(),
        filename: Some("jane@example.com.txt".into()),
        ..Default::default()
    };

    let result = extract_downloaded_document(document, &redacting_config(), 0, 0)
        .await
        .unwrap();

    let filename = result
        .metadata
        .additional
        .get("filename")
        .and_then(|value| value.as_str());
    assert!(
        filename.is_some_and(|name| !name.contains("jane@example.com")),
        "{filename:?}"
    );
}
