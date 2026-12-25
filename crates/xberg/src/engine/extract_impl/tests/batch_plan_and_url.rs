use super::*;

#[test]
fn engine_batch_execution_plan_clamps_explicit_zero_to_one() {
    let config = ExtractionConfig {
        max_concurrent_extractions: Some(0),
        ..Default::default()
    };

    assert_eq!(
        resolve_engine_batch_execution_plan_for(&config, LayoutBatchWorkload::None, 8).workers,
        1
    );
}

#[test]
fn engine_batch_execution_plan_without_layout_respects_input_count() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(4),
            ..Default::default()
        },
        ..Default::default()
    };
    let inputs = vec![ExtractInput::default()];

    assert_eq!(resolve_engine_batch_execution_plan(&config, &inputs).workers, 1);
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn bytes_input_records_its_source_as_typed_metadata() {
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", Some("note.txt".to_string()));

    let output = crate::extract(input, &ExtractionConfig::default()).await.unwrap();

    let metadata = &output.results[0].metadata;
    assert_eq!(
        metadata.source,
        Some(crate::types::SourceInfo {
            index: 0,
            uri: "note.txt".to_string(),
            kind: "bytes".to_string(),
            final_uri: "note.txt".to_string(),
        })
    );
    for key in ["source_index", "source_kind", "source_uri", "final_uri"] {
        assert!(!metadata.additional.contains_key(key), "{key}");
    }
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_classifies_all_markdown_pdfs_for_single_layout_worker() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        layout: Some(Default::default()),
        use_layout_for_markdown: true,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_uri("document.pdf"); 4];

    assert_eq!(classify_layout_batch(&config, &inputs), LayoutBatchWorkload::All);
    let plan = resolve_engine_batch_execution_plan(&config, &inputs);
    assert_eq!(plan.workers, 1);
    assert_eq!(plan.thread_budget, 8);
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_classifies_disabled_layout_as_none_when_ocr_is_disabled() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        layout: Some(Default::default()),
        use_layout_for_markdown: false,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_uri("document.pdf"); 4];

    assert_eq!(classify_layout_batch(&config, &inputs), LayoutBatchWorkload::None);
    assert_eq!(resolve_engine_batch_execution_plan(&config, &inputs).workers, 4);
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_classifies_partial_input_layout_override_as_mixed() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        use_layout_for_markdown: true,
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    let layout_input = ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            layout: Some(Default::default()),
            ..Default::default()
        }),
        ..ExtractInput::from_uri("layout.pdf")
    };
    let inputs = vec![
        layout_input,
        ExtractInput::from_uri("plain.pdf"),
        ExtractInput::from_uri("plain.pdf"),
        ExtractInput::from_uri("plain.pdf"),
    ];

    assert_eq!(classify_layout_batch(&config, &inputs), LayoutBatchWorkload::Mixed);
    let plan = resolve_engine_batch_execution_plan(&config, &inputs);
    assert_eq!(plan.workers, 2);
    assert_eq!(plan.thread_budget, 4);
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_classifies_ocr_capable_layout_as_mixed() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        layout: Some(Default::default()),
        use_layout_for_markdown: false,
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_uri("image.png"); 4];

    assert_eq!(classify_layout_batch(&config, &inputs), LayoutBatchWorkload::Mixed);
    assert_eq!(resolve_engine_batch_execution_plan(&config, &inputs).workers, 2);
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_classifies_ordinary_batch_as_non_layout() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    };
    let inputs = vec![ExtractInput::from_uri("document.txt"); 4];

    assert_eq!(classify_layout_batch(&config, &inputs), LayoutBatchWorkload::None);
    assert_eq!(resolve_engine_batch_execution_plan(&config, &inputs).workers, 4);
}

#[cfg(all(layout_detection, feature = "url-ingestion"))]
#[test]
fn engine_batch_plan_ignores_shared_url_count_and_layout_overrides() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    };
    let shared = ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            layout: Some(Default::default()),
            ..Default::default()
        }),
        ..ExtractInput::from_uri("https://example.com/document.pdf")
    };
    assert!(shared_group_uri(&shared).is_some());

    let local = ExtractInput::from_uri("local.pdf");
    let all_plan = resolve_engine_batch_execution_plan(&config, &[shared, local.clone()]);
    assert_eq!(all_plan.workers, 2);
    assert_eq!(all_plan.thread_budget, 4);

    let pending = VecDeque::from([(1, local, "local.pdf".to_string())]);
    let pending_plan = resolve_pending_batch_execution_plan(&config, &pending);
    assert_eq!(pending_plan.workers, 1);
    assert_eq!(pending_plan.thread_budget, 8);
}

#[cfg(layout_detection)]
#[test]
fn engine_batch_concurrency_detects_per_input_layout_override() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(4),
            ..Default::default()
        },
        ..Default::default()
    };
    let inputs = vec![ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            layout: Some(Default::default()),
            ..Default::default()
        }),
        ..Default::default()
    }];

    let plan = resolve_engine_batch_execution_plan(&config, &inputs);
    assert_eq!(plan.workers, 1);
    assert_eq!(plan.thread_budget, 4);
}

#[cfg(feature = "url-ingestion")]
#[tokio::test]
async fn url_markdown_page_runs_through_pipeline_and_preserves_source_mime() {
    let config = ExtractionConfig::default();
    let link = |url: &str, label: &str| ExtractedUri {
        url: url.to_string(),
        label: Some(label.to_string()),
        page: None,
        kind: UriKind::Hyperlink,
    };
    let links = vec![
        link("https://example.com/next", "next"),
        link("https://example.com/start#top", "top"),
    ];

    let result = run_url_page_pipeline(
        "alpha beta gamma delta epsilon zeta eta theta [next](/next) [top](#top)".to_string(),
        true,
        "text/html; charset=utf-8",
        "",
        links,
        "https://example.com/start",
        &config,
    )
    .await
    .unwrap();

    assert_eq!(result.mime_type, "text/html");
    assert_eq!(result.metadata.output_format.as_deref(), Some("markdown"));
    let uris: Vec<(&str, Option<&str>)> = result
        .uris
        .iter()
        .flatten()
        .map(|uri| (uri.url.as_str(), uri.label.as_deref()))
        .collect();
    assert_eq!(
        uris,
        [("https://example.com/next", Some("next")), ("#top", Some("top"))]
    );
}

#[cfg(feature = "url-ingestion")]
#[tokio::test]
async fn url_page_rejects_untrusted_content_type_as_public_mime() {
    let result = run_url_page_pipeline(
        "safe content".to_string(),
        true,
        "text/html\r\nx-injected: value",
        "",
        Vec::new(),
        "https://example.com/",
        &ExtractionConfig::default(),
    )
    .await
    .unwrap();

    assert_eq!(result.mime_type, "text/html");
}

/// GH CI E2E `test_metadata_access`: a crawled page is restamped `text/html`, so
/// `metadata.format.html` must be populated even though the extraction itself ran over
/// crawlberg's pre-rendered markdown and never touched the HTML extractor.
#[cfg(all(feature = "url-ingestion", feature = "html"))]
#[tokio::test]
async fn url_html_page_recovers_format_metadata_from_source_html_when_content_is_markdown() {
    let source_html = "<html><head><title>Simple Table Test</title></head><body><h1>Heading</h1></body></html>";

    let result = run_url_page_pipeline(
        "# Heading\n\nalpha beta gamma".to_string(),
        true,
        "text/html",
        source_html,
        Vec::new(),
        "https://example.com/",
        &ExtractionConfig::default(),
    )
    .await
    .unwrap();

    assert_eq!(result.mime_type, "text/html");
    let Some(crate::types::FormatMetadata::Html(html_metadata)) = result.metadata.format else {
        panic!("expected FormatMetadata::Html; got {:?}", result.metadata.format);
    };
    assert_eq!(html_metadata.title.as_deref(), Some("Simple Table Test"));
}

/// Negative control for the test above: with no source HTML to recover from, the format field
/// stays `None` rather than being invented.
#[cfg(all(feature = "url-ingestion", feature = "html"))]
#[tokio::test]
async fn url_page_without_source_html_leaves_format_metadata_unset() {
    let result = run_url_page_pipeline(
        "alpha beta gamma".to_string(),
        true,
        "text/html",
        "",
        Vec::new(),
        "https://example.com/",
        &ExtractionConfig::default(),
    )
    .await
    .unwrap();

    assert!(
        result.metadata.format.is_none(),
        "format must stay None with no HTML to read; got {:?}",
        result.metadata.format
    );
}

#[cfg(all(feature = "url-ingestion", feature = "html"))]
fn page_links() -> Vec<crawlberg::LinkInfo> {
    vec![
        crawlberg::LinkInfo {
            url: "https://example.com/a".to_string(),
            text: "A".to_string(),
            ..Default::default()
        },
        crawlberg::LinkInfo {
            url: "https://example.com/b".to_string(),
            ..Default::default()
        },
    ]
}

#[cfg(all(feature = "url-ingestion", feature = "html"))]
fn page_summary(result: &ExtractedDocument) -> (String, String, Vec<(String, Option<String>)>) {
    (
        result.content.clone(),
        result.mime_type.to_string(),
        result
            .uris
            .iter()
            .flatten()
            .map(|uri| (uri.url.clone(), uri.label.clone()))
            .collect(),
    )
}

#[cfg(all(feature = "url-ingestion", feature = "html"))]
#[tokio::test]
async fn scrape_and_crawl_pages_pin_content_source_for_markdown_empty_markdown_and_html() {
    let html = "<html><body><p>html body words here</p></body></html>";
    let links = vec![
        ("https://example.com/a".to_string(), Some("A".to_string())),
        ("https://example.com/b".to_string(), None),
    ];
    let cases = [
        (Some("markdown body words here"), "markdown body words here"),
        (Some(""), "<html><body><p>html body words here</p></body></html>"),
        (None, "html body words here"),
    ];
    for (markdown, expected_content) in cases {
        let markdown_result = markdown.map(|content| crawlberg::MarkdownResult {
            content: content.to_string(),
            ..Default::default()
        });
        let expected = (expected_content.to_string(), "text/html".to_string(), links.clone());
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            ..Default::default()
        };

        let scrape = ScrapeResult {
            final_url: "https://example.com/".to_string(),
            content_type: "text/html".to_string(),
            html: html.to_string(),
            links: page_links(),
            markdown: markdown_result.clone(),
            ..Default::default()
        };
        let result = result_from_scrape_page(scrape, &config, 0).await.unwrap();
        assert_eq!(page_summary(&result), expected, "scrape, markdown {markdown:?}");

        let page = CrawlPageResult {
            url: "https://example.com/".to_string(),
            normalized_url: "https://example.com/".to_string(),
            content_type: "text/html".to_string(),
            html: html.to_string(),
            links: page_links(),
            markdown: markdown_result,
            ..Default::default()
        };
        let result = result_from_crawl_page(page, &config, 0).await.unwrap();
        assert_eq!(page_summary(&result), expected, "crawl, markdown {markdown:?}");
    }
}

#[cfg(feature = "tree-sitter")]
#[tokio::test]
async fn extract_py_local_uri_returns_source_code_mime() {
    use crate::core::config::TreeSitterConfig;

    let dir = tempdir().unwrap();
    let path = dir.path().join("hello.py");
    File::create(&path)
        .unwrap()
        .write_all(b"def greet(name):\n    return f'Hello, {name}!'\n")
        .unwrap();

    let config = ExtractionConfig {
        tree_sitter: Some(TreeSitterConfig::default()),
        ..Default::default()
    };

    let output = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(path.to_string_lossy()),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1, "expected one result");
    assert_eq!(
        output.results[0].mime_type, "text/x-source-code",
        "Python file must extract as text/x-source-code"
    );
    assert!(output.results[0].content.len() >= 5, "content must be non-trivial");
}

#[test]
fn downloaded_specific_http_mime_remains_authoritative_under_every_policy() {
    for policy in [
        crate::MimeDetectionPolicy::PreferContent,
        crate::MimeDetectionPolicy::TrustExtension,
        crate::MimeDetectionPolicy::ContentOnly,
    ] {
        let config = ExtractionConfig {
            mime_detection_policy: policy,
            ..Default::default()
        };
        let resolved = resolve_bytes_mime_type(
            Some("application/pdf"),
            Some("document.txt"),
            br#"{"kind":"json"}"#,
            &config,
        )
        .unwrap();
        assert_eq!(resolved, "application/pdf", "unexpected MIME for {policy:?}");
    }
}

#[test]
fn downloaded_octet_stream_uses_policy_with_derived_filename() {
    let cases = [
        (crate::MimeDetectionPolicy::PreferContent, "application/json"),
        (crate::MimeDetectionPolicy::TrustExtension, "text/plain"),
        (crate::MimeDetectionPolicy::ContentOnly, "application/json"),
    ];
    for (policy, expected) in cases {
        let config = ExtractionConfig {
            mime_detection_policy: policy,
            ..Default::default()
        };
        let resolved = resolve_bytes_mime_type(
            Some("application/octet-stream"),
            Some("download.txt"),
            br#"{"kind":"json"}"#,
            &config,
        )
        .unwrap();
        assert_eq!(resolved, expected, "unexpected MIME for {policy:?}");
    }
}

#[test]
fn prefer_content_bytes_falls_back_from_unsupported_specialized_extension_to_plain_text() {
    let config = ExtractionConfig {
        mime_detection_policy: crate::MimeDetectionPolicy::PreferContent,
        ..Default::default()
    };

    let resolved = resolve_bytes_mime_type(None, Some("feed.atom"), b"ordinary prose without markup", &config).unwrap();

    assert_eq!(resolved, "text/plain");
}

#[test]
fn content_only_bytes_ignores_a_supported_filename_extension() {
    let config = ExtractionConfig {
        mime_detection_policy: crate::MimeDetectionPolicy::ContentOnly,
        ..Default::default()
    };

    let resolved = resolve_bytes_mime_type(None, Some("document.txt"), br#"{"kind":"content"}"#, &config).unwrap();

    assert_eq!(resolved, "application/json");
}

#[cfg(feature = "tree-sitter")]
#[test]
fn generic_text_keeps_tree_sitter_content_detection_without_bypassing_trusted_extensions() {
    use crate::core::config::TreeSitterConfig;

    let source = b"#!/usr/bin/env python3\nprint('hello')\n";
    let mut config = ExtractionConfig {
        tree_sitter: Some(TreeSitterConfig::default()),
        ..Default::default()
    };
    let detected = resolve_bytes_mime_type(None, Some("script.unknown"), source, &config).unwrap();
    assert_eq!(detected, "text/x-source-code");

    config.mime_detection_policy = crate::MimeDetectionPolicy::TrustExtension;
    let trusted = resolve_bytes_mime_type(None, Some("script.txt"), source, &config).unwrap();
    assert_eq!(trusted, "text/plain");
}

/// Regression: a shared-URL batch result that maps to no input slot (e.g.
/// crawlberg drops a panicked task as an empty-URL pair) must NOT cause its
/// input to vanish. The sweep fills every unfilled slot with an error so
/// `results + errors == inputs` always holds.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion"))]
#[test]
fn fill_dropped_shared_slots_reattaches_or_synthesizes_errors() {
    use std::collections::VecDeque;

    let shared_items = vec![
        SharedUrlItem {
            index: 0,
            source: "http://a/".into(),
            uri: "http://a/".into(),
            config: ExtractionConfig::default(),
        },
        SharedUrlItem {
            index: 1,
            source: "http://b/".into(),
            uri: "http://b/".into(),
            config: ExtractionConfig::default(),
        },
        SharedUrlItem {
            index: 2,
            source: "http://c/".into(),
            uri: "http://c/".into(),
            config: ExtractionConfig::default(),
        },
    ];
    let mut items: Vec<Option<BatchItemResult>> = vec![
        Some(BatchItemResult {
            index: 0,
            source: "http://a/".into(),
            result: Err(crate::XbergError::Other("a".into())),
        }),
        None,
        Some(BatchItemResult {
            index: 2,
            source: "http://c/".into(),
            result: Err(crate::XbergError::Other("c".into())),
        }),
    ];
    let mut unmatched = VecDeque::new();
    unmatched.push_back(crate::XbergError::Other("task panicked: boom".into()));

    fill_dropped_shared_slots(&shared_items, &mut items, unmatched);

    assert!(items.iter().all(Option::is_some), "every shared slot must be filled");
    let filled = items[1].as_ref().expect("slot 1 filled");
    assert_eq!(filled.index, 1);
    assert_eq!(filled.source, "http://b/");
    match &filled.result {
        Err(crate::XbergError::Other(message)) => {
            assert!(message.contains("task panicked: boom"), "got: {message}");
        }
        _ => panic!("expected the re-attached panic error in slot 1"),
    }
}

/// When no unmatched error was captured, the synthesized error names the URL.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion"))]
#[test]
fn fill_dropped_shared_slots_synthesizes_when_no_captured_error() {
    use std::collections::VecDeque;

    let shared_items = vec![SharedUrlItem {
        index: 0,
        source: "http://x/".into(),
        uri: "http://x/".into(),
        config: ExtractionConfig::default(),
    }];
    let mut items: Vec<Option<BatchItemResult>> = vec![None];

    fill_dropped_shared_slots(&shared_items, &mut items, VecDeque::new());

    match &items[0].as_ref().expect("slot 0 filled").result {
        Err(crate::XbergError::Other(message)) => {
            assert!(
                message.contains("http://x/"),
                "synthesized error names the URL, got: {message}"
            );
        }
        _ => panic!("expected a synthesized error naming the URL"),
    }
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion"))]
#[tokio::test]
async fn shared_url_duration_includes_fetch_without_extending_conversion_timeout() {
    let config = ExtractionConfig {
        extraction_timeout_secs: 1,
        ..ExtractionConfig::default()
    };
    let shared = SharedUrlItem {
        index: 0,
        source: "http://example.com/".into(),
        uri: "http://example.com/".into(),
        config,
    };
    let batch_started = Instant::now() - std::time::Duration::from_millis(25);
    let conversion = async { Ok(ExtractionResult::single(ExtractedDocument::default())) };

    let item = finalize_shared_item(&shared, batch_started, conversion).await;

    let output = item.result.expect("immediate conversion remains within its timeout");
    assert_eq!(output.results.len(), 1);
    assert!(
        output.results[0].metadata.extraction_duration_ms.unwrap_or_default() >= 25,
        "duration must include time before conversion began"
    );
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[tokio::test]
async fn shared_batch_budget_bounds_combined_concurrency_across_groups() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let budget = Arc::new(tokio::sync::Semaphore::new(2));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (budget, active, peak) = (Arc::clone(&budget), Arc::clone(&active), Arc::clone(&peak));
        tasks.spawn(async move {
            let _permit = acquire_budget_permit(&budget).await;
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    while tasks.join_next().await.is_some() {}

    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[test]
fn streamed_error_output_reports_its_own_summary_counts() {
    let item = BatchItemResult {
        index: 3,
        source: "missing.txt".into(),
        result: Err(XbergError::Other("boom".into())),
    };

    let output = batch_item_output(item);

    assert_eq!(output.errors.len(), 1);
    assert_eq!(output.summary.inputs, 1);
    assert_eq!(output.summary.errors, 1);
    assert_eq!(output.summary.results, 0);
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_recursive_url_config_delivers_bounded_windows_with_global_indices() {
    use std::sync::{Arc, Mutex};

    let dir = tempdir().unwrap();
    let total = RECURSIVE_STREAM_WINDOW + 4;
    let inputs: Vec<ExtractInput> = (0..total)
        .map(|n| {
            let path = dir.path().join(format!("doc{n}.txt"));
            File::create(&path)
                .unwrap()
                .write_all(format!("body {n}").as_bytes())
                .unwrap();
            ExtractInput::from_uri(path.to_string_lossy())
        })
        .collect();
    let mut config = ExtractionConfig::default();
    config.url.crawl.follow_document_urls = true;
    config.url.crawl.document_url_depth = Some(1);

    let deliveries: Arc<Mutex<Vec<ExtractionResult>>> = Arc::default();
    let sink_deliveries = Arc::clone(&deliveries);
    crate::engine::Engine::new_default()
        .extract_batch_streaming(
            inputs,
            &config,
            move |item| sink_deliveries.lock().unwrap().push(item),
            &crate::cancellation::ExtractOptions::new(),
        )
        .await
        .unwrap();

    let deliveries = deliveries.lock().unwrap();
    assert_eq!(
        deliveries.len(),
        2,
        "one delivery per window, not one for the whole batch"
    );
    let mut indices: Vec<u64> = deliveries
        .iter()
        .flat_map(|output| &output.results)
        .map(|result| result.metadata.source.as_ref().unwrap().index)
        .collect();
    indices.sort_unstable();
    assert_eq!(indices, (0..total as u64).collect::<Vec<_>>());
}

/// Streams `RECURSIVE_STREAM_WINDOW + 4` inputs through windows and returns every error delivered.
/// `bodies[n]` is the text of the local file at position `n`; positions in `http_inputs` are
/// replaced by that remote URI instead.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
async fn stream_recursive_errors(
    bodies: &[(usize, String)],
    http_inputs: &[(usize, &str)],
    config: &ExtractionConfig,
) -> Vec<ExtractionErrorItem> {
    use std::sync::{Arc, Mutex};

    let dir = tempdir().unwrap();
    let total = RECURSIVE_STREAM_WINDOW + 4;
    let inputs: Vec<ExtractInput> = (0..total)
        .map(|n| {
            if let Some((_, uri)) = http_inputs.iter().find(|(at, _)| *at == n) {
                return ExtractInput::from_uri(*uri);
            }
            let body = bodies
                .iter()
                .find(|(at, _)| *at == n)
                .map_or_else(|| format!("body {n}"), |(_, body)| body.clone());
            let path = dir.path().join(format!("doc{n}.txt"));
            File::create(&path).unwrap().write_all(body.as_bytes()).unwrap();
            ExtractInput::from_uri(path.to_string_lossy())
        })
        .collect();

    let deliveries: Arc<Mutex<Vec<ExtractionResult>>> = Arc::default();
    let sink_deliveries = Arc::clone(&deliveries);
    crate::engine::Engine::new_default()
        .extract_batch_streaming(
            inputs,
            config,
            move |item| sink_deliveries.lock().unwrap().push(item),
            &crate::cancellation::ExtractOptions::new(),
        )
        .await
        .unwrap();
    let deliveries = deliveries.lock().unwrap();
    deliveries.iter().flat_map(|output| output.errors.clone()).collect()
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn recursive_config() -> ExtractionConfig {
    let mut config = ExtractionConfig::default();
    config.url.crawl.follow_document_urls = true;
    config.url.crawl.document_url_depth = Some(1);
    config
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_error_in_a_later_window_names_its_whole_list_position() {
    let config = recursive_config();
    let total = RECURSIVE_STREAM_WINDOW + 4;
    let missing = RECURSIVE_STREAM_WINDOW + 2;
    let mut inputs: Vec<ExtractInput> = (0..total)
        .map(|n| ExtractInput::from_bytes(format!("body {n}").into_bytes(), "text/plain", None))
        .collect();
    inputs[missing] = ExtractInput::from_uri("/nonexistent/streamed-window-missing.txt");

    let errors = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink_errors = std::sync::Arc::clone(&errors);
    crate::engine::Engine::new_default()
        .extract_batch_streaming(
            inputs,
            &config,
            move |item| {
                sink_errors.lock().unwrap().extend(item.errors);
            },
            &crate::cancellation::ExtractOptions::new(),
        )
        .await
        .unwrap();

    let errors = errors.lock().unwrap();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].index, missing);
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_follow_flag_without_depth_delivers_one_output_per_input() {
    use std::sync::{Arc, Mutex};

    let mut config = ExtractionConfig::default();
    config.url.crawl.follow_document_urls = true;
    config.url.crawl.document_url_depth = Some(0);
    let total = RECURSIVE_STREAM_WINDOW + 4;
    let inputs: Vec<ExtractInput> = (0..total)
        .map(|n| ExtractInput::from_bytes(format!("body {n}").into_bytes(), "text/plain", None))
        .collect();

    let deliveries: Arc<Mutex<Vec<ExtractionResult>>> = Arc::default();
    let sink_deliveries = Arc::clone(&deliveries);
    crate::engine::Engine::new_default()
        .extract_batch_streaming(
            inputs,
            &config,
            move |item| sink_deliveries.lock().unwrap().push(item),
            &crate::cancellation::ExtractOptions::new(),
        )
        .await
        .unwrap();

    assert_eq!(deliveries.lock().unwrap().len(), total);
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_recursive_url_budget_spans_windows() {
    let mut config = recursive_config();
    config.url.max_total_urls = Some(1);
    let bodies = [
        (0, "see http://127.0.0.1:1/first".to_string()),
        (RECURSIVE_STREAM_WINDOW, "see http://127.0.0.1:1/second".to_string()),
    ];

    let errors = stream_recursive_errors(&bodies, &[], &config).await;

    let followed: Vec<_> = errors.iter().map(|error| error.source.as_str()).collect();
    assert_eq!(followed.len(), 1, "one URL budget for the whole call: {followed:?}");
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_recursive_url_is_fetched_once_across_windows() {
    let config = recursive_config();
    let link = "see http://127.0.0.1:1/shared".to_string();
    let bodies = [(0, link.clone()), (RECURSIVE_STREAM_WINDOW, link)];

    let errors = stream_recursive_errors(&bodies, &[], &config).await;

    assert_eq!(errors.len(), 1, "same URL in two windows is one fetch: {errors:?}");
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_recursive_domain_filter_uses_seed_hosts_of_every_window() {
    let mut config = recursive_config();
    config.url.crawl.stay_on_domain = true;
    let bodies = [(0, "see http://localhost:1/off-domain".to_string())];
    let http_inputs = [(RECURSIVE_STREAM_WINDOW, "http://127.0.0.1:1/seed")];

    let errors = stream_recursive_errors(&bodies, &http_inputs, &config).await;

    assert!(
        errors.iter().all(|error| !error.source.contains("localhost")),
        "link off the seed host must be rejected even though window 0 had no seed: {errors:?}"
    );
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_discovered_url_index_does_not_collide_with_later_inputs() {
    let config = recursive_config();
    let bodies = [(0, "see http://127.0.0.1:1/found".to_string())];

    let errors = stream_recursive_errors(&bodies, &[], &config).await;

    let total = RECURSIVE_STREAM_WINDOW + 4;
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].index, total,
        "discovered URL is numbered after every original input"
    );
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
fn output_linking_to(urls: &[&str]) -> ExtractionResult {
    ExtractionResult::single(ExtractedDocument {
        content: urls.join(" "),
        ..Default::default()
    })
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[test]
fn a_shallower_rediscovery_expands_the_links_of_an_already_fetched_url() {
    let mut config = ExtractionConfig::default();
    config.url.crawl.follow_document_urls = true;
    config.url.crawl.document_url_depth = Some(2);
    let pattern = None;
    let mut state = RecursiveUrlState::from_inputs(std::iter::empty());
    let mut queue = VecDeque::new();

    // Window 0: file 0 links A; A links B at depth 2, so B is fetched but not expanded.
    enqueue_discovered_urls(
        &output_linking_to(&["http://h/a"]),
        &config,
        &pattern,
        &mut state,
        &mut queue,
        1,
    );
    assert_eq!(queue.pop_front(), Some(("http://h/a".to_string(), 1)));
    let a = output_linking_to(&["http://h/b"]);
    record_fetched_links(&mut state, "http://h/a", &a, &config);
    enqueue_discovered_urls(&a, &config, &pattern, &mut state, &mut queue, 2);
    assert_eq!(queue.pop_front(), Some(("http://h/b".to_string(), 2)));
    record_fetched_links(&mut state, "http://h/b", &output_linking_to(&["http://h/c"]), &config);

    // Window 1: file 16 links B directly, which puts C within reach.
    enqueue_discovered_urls(
        &output_linking_to(&["http://h/b"]),
        &config,
        &pattern,
        &mut state,
        &mut queue,
        1,
    );

    assert_eq!(
        queue.into_iter().collect::<Vec<_>>(),
        vec![("http://h/c".to_string(), 2)]
    );
}

/// Serves each `(path, links)` page as plain text naming the absolute URL of every linked path.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
pub(super) async fn linked_pages(pages: &[(&str, &[&str])]) -> wiremock::MockServer {
    let server = wiremock::MockServer::start().await;
    for (page, links) in pages {
        let body = links
            .iter()
            .map(|link| format!("see {}{link}", server.uri()))
            .collect::<Vec<_>>()
            .join("\n");
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(*page))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw(body, "text/plain"))
            .mount(&server)
            .await;
    }
    server
}

/// Streams two windows of text inputs, where only the first input of each window has content
/// that links anywhere, following document URLs on the local server to `depth`.
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
async fn stream_two_linking_windows(first: String, second: String, depth: u32) -> Vec<ExtractionResult> {
    use std::sync::{Arc, Mutex};

    let mut crawl = crawlberg::CrawlConfig::builder()
        .allow_private_networks(true)
        .max_concurrent(1)
        .max_depth(1)
        .max_pages(8)
        .respect_robots_txt(false)
        .build();
    crawl.download_documents = true;
    crawl.rate_limit_ms = Some(0);
    crawl.follow_document_urls = true;
    crawl.document_url_depth = Some(depth);
    let mut config = ExtractionConfig::default();
    config.url.mode = crate::UrlExtractionMode::Document;
    config.url.crawl = crawl;

    let inputs: Vec<ExtractInput> = (0..RECURSIVE_STREAM_WINDOW + 4)
        .map(|n| {
            let body = match n {
                0 => first.clone(),
                RECURSIVE_STREAM_WINDOW => second.clone(),
                _ => format!("body {n}"),
            };
            ExtractInput::from_bytes(body.into_bytes(), "text/plain", None)
        })
        .collect();

    let deliveries: Arc<Mutex<Vec<ExtractionResult>>> = Arc::default();
    let sink_deliveries = Arc::clone(&deliveries);
    crate::engine::Engine::new_default()
        .extract_batch_streaming(
            inputs,
            &config,
            move |item| sink_deliveries.lock().unwrap().push(item),
            &crate::cancellation::ExtractOptions::new(),
        )
        .await
        .unwrap();
    std::mem::take(&mut *deliveries.lock().unwrap())
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
pub(super) async fn fetched_paths(server: &wiremock::MockServer) -> Vec<String> {
    let mut paths: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|request| request.url.path().to_string())
        .collect();
    paths.sort_unstable();
    paths
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_shallower_link_in_a_later_window_expands_a_fetched_url() {
    let server = linked_pages(&[("/a", &["/b"]), ("/b", &["/c"]), ("/c", &[])]).await;
    let link = |page: &str| format!("see {}{page}", server.uri());

    // `/b` is fetched at the maximum depth by the first window; the second links it directly.
    stream_two_linking_windows(link("/a"), link("/b"), 2).await;

    assert_eq!(fetched_paths(&server).await, ["/a", "/b", "/c"]);
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_queued_url_is_expanded_from_its_shallowest_depth() {
    let server = linked_pages(&[
        ("/a", &["/b"]),
        ("/b", &["/c"]),
        ("/c", &["/d"]),
        ("/d", &["/e"]),
        ("/e", &[]),
        ("/x", &["/d"]),
    ])
    .await;
    let link = |page: &str| format!("see {}{page}", server.uri());

    // The second window queues `/d` at the maximum depth through `/b`, then `/x` links it
    // one level higher before it is fetched, which brings `/e` within reach.
    let second = format!("{}\n{}", link("/x"), link("/b"));
    stream_two_linking_windows(link("/a"), second, 3).await;

    assert_eq!(fetched_paths(&server).await, ["/a", "/b", "/c", "/d", "/e", "/x"]);
}

#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[tokio::test]
async fn streamed_discovered_url_of_a_later_window_keeps_its_number() {
    let server = linked_pages(&[("/found", &[])]).await;
    let second = format!("see {}/found\nsee http://127.0.0.1:1/refused", server.uri());

    let deliveries = stream_two_linking_windows("no links".to_string(), second, 1).await;

    let total = RECURSIVE_STREAM_WINDOW + 4;
    let source_indices: Vec<u64> = deliveries[1]
        .results
        .iter()
        .map(|result| result.metadata.source.as_ref().unwrap().index)
        .collect();
    assert_eq!(
        source_indices,
        [16, 17, 18, 19, total as u64],
        "inputs are shifted by the window offset, the discovered URL is not"
    );
    let error_indices: Vec<usize> = deliveries[1].errors.iter().map(|error| error.index).collect();
    assert_eq!(error_indices, [total + 1]);
}
