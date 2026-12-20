//! Public URL ingestion integration tests with local HTTP fixtures.

#![cfg(feature = "url-ingestion")]

use crawlberg::CrawlConfig;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use xberg::{ExtractInput, ExtractionConfig, ExtractionResult, UrlExtractionMode, extract};

const DOCUMENT_BODY: &str = "Downloaded document fixture served from local HTTP.";

fn url_config(mode: UrlExtractionMode) -> ExtractionConfig {
    let mut crawl = CrawlConfig::builder()
        .allow_private_networks(true)
        .max_concurrent(1)
        .max_depth(1)
        .max_pages(8)
        .respect_robots_txt(false)
        .build();
    crawl.download_documents = true;
    crawl.rate_limit_ms = Some(0);

    let mut config = ExtractionConfig::default();
    config.url.mode = mode;
    config.url.crawl = crawl;
    config
}

fn recursive_url_config() -> ExtractionConfig {
    let mut config = url_config(UrlExtractionMode::Document);
    config.url.crawl.follow_document_urls = true;
    config.url.crawl.document_url_depth = Some(1);
    config.url.max_total_urls = Some(4);
    config
}

fn source_kind(output: &ExtractionResult, index: usize) -> Option<&str> {
    output
        .results
        .get(index)?
        .metadata
        .additional
        .get("source_kind")
        .and_then(Value::as_str)
}

#[tokio::test]
async fn public_url_document_downloads_remote_bytes() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/payload.bin"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(DOCUMENT_BODY)
                .append_header("content-type", "application/octet-stream"),
        )
        .mount(&server)
        .await;

    let output = extract(
        ExtractInput::from_uri(format!("{}/payload.bin", server.uri())),
        &url_config(UrlExtractionMode::Document),
    )
    .await
    .expect("URL document extraction must succeed");

    assert_eq!(output.summary.inputs, 1);
    assert_eq!(output.summary.remote_urls, 1);
    assert_eq!(output.summary.documents_downloaded, 1);
    assert_eq!(output.summary.pages_crawled, 0);
    assert_eq!(output.summary.results, 1);
    assert_eq!(output.summary.errors, 0);
    assert!(output.errors.is_empty(), "unexpected URL errors: {:?}", output.errors);
    assert_eq!(source_kind(&output, 0), Some("url_document"));
    assert!(output.results[0].content.contains(DOCUMENT_BODY));
}

#[tokio::test]
async fn public_url_crawl_extracts_seed_and_linked_page() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/index.html"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"<html><body><h1>Seed page</h1><a href="/guide.html">guide</a></body></html>"#)
                .append_header("content-type", "text/html"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/guide.html"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("<html><body><h1>Guide page</h1><p>Linked crawl content.</p></body></html>")
                .append_header("content-type", "text/html"),
        )
        .mount(&server)
        .await;

    let output = extract(
        ExtractInput::from_uri(format!("{}/index.html", server.uri())),
        &url_config(UrlExtractionMode::Crawl),
    )
    .await
    .expect("URL crawl extraction must succeed");

    assert_eq!(output.summary.inputs, 1);
    assert_eq!(output.summary.remote_urls, 1);
    assert_eq!(output.summary.pages_crawled, 2);
    assert_eq!(output.summary.documents_downloaded, 0);
    assert_eq!(output.summary.results, 2);
    assert_eq!(output.summary.errors, 0);
    assert!(output.errors.is_empty(), "unexpected URL errors: {:?}", output.errors);
    assert!(
        output.results.iter().all(|result| {
            result.metadata.additional.get("source_kind").and_then(Value::as_str) == Some("url_page")
        })
    );
    assert!(output.results.iter().any(|result| result.content.contains("Seed page")));
    assert!(
        output
            .results
            .iter()
            .any(|result| result.content.contains("Guide page"))
    );
}

#[tokio::test]
async fn public_url_recursive_document_links_followed_from_page() {
    let server = MockServer::start().await;
    let document_url = format!("{}/payload.bin", server.uri());
    Mock::given(method("GET"))
        .and(path("/index.html"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(format!(
                    r#"<html><body><h1>Seed page</h1><a href="{document_url}">payload</a></body></html>"#
                ))
                .append_header("content-type", "text/html"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/payload.bin"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(DOCUMENT_BODY)
                .append_header("content-type", "application/octet-stream"),
        )
        .mount(&server)
        .await;

    let output = extract(
        ExtractInput::from_uri(format!("{}/index.html", server.uri())),
        &recursive_url_config(),
    )
    .await
    .expect("recursive URL extraction must succeed");

    assert_eq!(output.summary.inputs, 2);
    assert_eq!(output.summary.remote_urls, 2);
    assert_eq!(output.summary.pages_crawled, 1);
    assert_eq!(output.summary.documents_downloaded, 1);
    assert_eq!(output.summary.results, 2);
    assert_eq!(output.summary.errors, 0);
    assert!(output.errors.is_empty(), "unexpected URL errors: {:?}", output.errors);
    assert!(output.results.iter().any(|result| result.content.contains("Seed page")));
    assert!(
        output
            .results
            .iter()
            .any(|result| result.content.contains(DOCUMENT_BODY))
    );
    assert!(output.results.iter().any(|result| {
        result.metadata.additional.get("source_kind").and_then(Value::as_str) == Some("url_document")
    }));
}

/// A chain of pages, each linking only to the next, is followed `document_url_depth` links past
/// the seed and no further: the page at the maximum depth is read, its own link is not.
#[tokio::test]
async fn public_url_recursive_follow_stops_at_the_maximum_depth() {
    for max_depth in [1, 2] {
        let server = MockServer::start().await;
        for page in 0..4 {
            let next = format!("{}/page-{}.html", server.uri(), page + 1);
            Mock::given(method("GET"))
                .and(path(format!("/page-{page}.html")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(format!(
                            r#"<html><body><h1>Page {page}</h1><a href="{next}">next</a></body></html>"#
                        ))
                        .append_header("content-type", "text/html"),
                )
                .mount(&server)
                .await;
        }
        let mut config = recursive_url_config();
        config.url.crawl.document_url_depth = Some(max_depth);
        config.url.max_total_urls = Some(100);

        let output = extract(ExtractInput::from_uri(format!("{}/page-0.html", server.uri())), &config)
            .await
            .expect("recursive URL extraction must succeed");

        assert!(output.errors.is_empty(), "unexpected URL errors: {:?}", output.errors);
        let mut requested: Vec<String> = server
            .received_requests()
            .await
            .expect("request recording is on")
            .iter()
            .map(|request| request.url.path().to_string())
            .filter(|path| path.starts_with("/page-"))
            .collect();
        requested.sort_unstable();
        requested.dedup();
        let expected: Vec<String> = (0..=max_depth).map(|page| format!("/page-{page}.html")).collect();
        assert_eq!(requested, expected, "maximum depth {max_depth}");
        assert_eq!(output.results.len(), expected.len(), "maximum depth {max_depth}");
    }
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn crawl_pdf_page_limit_applies_only_to_the_seed() {
    let server = MockServer::start().await;
    let pdf = include_bytes!("../../../fixtures/repros/blank-page-coverage/empty-middle.pdf");
    Mock::given(method("GET"))
        .and(path("/report.pdf"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(pdf.as_slice(), "application/pdf"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/index.html"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"<html><body><a href="/report.pdf">report</a></body></html>"#,
            "text/html",
        ))
        .mount(&server)
        .await;

    let mut config = url_config(UrlExtractionMode::Crawl);
    config.ocr_mode = xberg::OcrMode::Disabled;
    config.use_cache = false;
    for (seed, truncated) in [("report.pdf", true), ("index.html", false)] {
        let mut input = xberg::ExtractInputWithOptions::new(ExtractInput::from_uri(format!("{}/{seed}", server.uri())));
        input.pdf_page_limit = Some(1);
        let output = xberg::core::extract::extract_with_input_options(input, &config)
            .await
            .unwrap();
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let pdf = output
            .results
            .iter()
            .find(|doc| doc.mime_type == "application/pdf")
            .expect("downloaded PDF");
        assert!(pdf.content.contains("First page body"));
        assert_eq!(pdf.content.contains("Last page body"), !truncated, "{seed}");
        assert_eq!(
            pdf.processing_warnings.iter().any(|w| w.source == "pdf_page_limit"),
            truncated
        );
    }
}
