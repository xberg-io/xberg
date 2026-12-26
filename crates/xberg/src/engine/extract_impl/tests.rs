use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;

use tempfile::tempdir;

use super::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::core::config::concurrency::LayoutBatchWorkload;

#[path = "tests/batch_plan_and_url.rs"]
mod batch_plan_and_url;
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[path = "tests/fetch_cancellation.rs"]
mod fetch_cancellation;
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[path = "tests/followed_urls.rs"]
mod followed_urls;
#[path = "tests/late_size_probe.rs"]
mod late_size_probe;
#[cfg(all(feature = "url-ingestion", feature = "html", feature = "redaction"))]
#[path = "tests/page_surfaces.rs"]
mod page_surfaces;
#[cfg(all(feature = "tokio-runtime", feature = "url-ingestion", not(target_arch = "wasm32")))]
#[path = "tests/shared_url_group.rs"]
mod shared_url_group;

#[test]
fn extraction_cache_namespaces_invalidate_pre_f32_pdf_results() {
    assert_eq!(CACHE_KEY_NAMESPACE, b"xberg-engine-extract-v3");
    assert_eq!(BATCH_CACHE_KEY_NAMESPACE, b"xberg-engine-extract-batch-item-v1");
}

#[test]
fn effective_input_config_borrows_base_when_input_has_no_overrides() {
    let base = ExtractionConfig::default();
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    let effective = effective_input_config(&input, &base).unwrap();

    assert!(matches!(effective, Cow::Borrowed(_)));
    assert!(std::ptr::eq(effective.as_ref(), &base));
}

#[test]
fn effective_input_config_owns_merged_config_when_input_has_overrides() {
    let base = ExtractionConfig::default();
    let input = ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            ocr_mode: Some(crate::OcrMode::Force),
            ..Default::default()
        }),
        ..ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None)
    };

    let effective = effective_input_config(&input, &base).unwrap();

    assert!(matches!(effective, Cow::Owned(_)));
    assert!(effective.ocr_mode.forces_all());
}

#[test]
fn effective_input_config_preserves_cancelled_token_without_installing_one() {
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let base = ExtractionConfig {
        extraction_timeout_secs: 30,
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..Default::default()
    };
    let input = ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            ocr_mode: Some(crate::OcrMode::Force),
            ..Default::default()
        }),
        ..ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None)
    };

    let effective = effective_input_config(&input, &base).unwrap();

    assert!(matches!(effective, Cow::Owned(_)));
    assert!(
        effective
            .runtime
            .cancel_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
    );

    let without_token = ExtractionConfig {
        extraction_timeout_secs: 30,
        ..Default::default()
    };
    let input_without_overrides = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let effective = effective_input_config(&input_without_overrides, &without_token).unwrap();
    assert!(matches!(effective, Cow::Borrowed(_)));
    assert!(effective.runtime.cancel_token.is_none());
}

#[test]
fn content_cache_key_ignores_the_internal_timeout_cancellation_token() {
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let without_token = ExtractionConfig {
        use_cache: true,
        extraction_timeout_secs: 30,
        ..Default::default()
    }
    .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));
    let mut with_token = without_token.clone();
    with_token.ensure_cancel_token();

    let key = content_cache_key(&input, &without_token);
    assert!(key.is_some(), "a bytes input with the cache on has a key");
    assert_eq!(key, content_cache_key(&input, &with_token));
}

#[test]
fn content_cache_key_changes_when_per_input_config_changes() {
    let base = ExtractionConfig {
        use_cache: true,
        ..Default::default()
    }
    .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));
    let without_override = ExtractInput::from_bytes(b"same bytes".to_vec(), "text/plain", None);
    let with_override = ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            ocr_mode: Some(crate::OcrMode::Force),
            ..Default::default()
        }),
        ..without_override.clone()
    };

    assert_ne!(
        content_cache_key(&without_override, &base),
        content_cache_key(&with_override, &base),
        "a per-input override must participate in the content cache key"
    );
}

#[test]
fn content_cache_key_changes_with_keep_native_content() {
    let input = ExtractInput::from_bytes(b"same bytes".to_vec(), "application/pdf", None);
    let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
    let pages = |keep_native_content: bool| {
        ExtractionConfig {
            use_cache: true,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                keep_native_content,
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone())
    };

    let off = content_cache_key(&input, &pages(false));
    assert!(off.is_some(), "a bytes input with the cache on has a key");
    assert_ne!(off, content_cache_key(&input, &pages(true)));
}

#[test]
fn a_per_input_override_with_keep_native_content_needs_extract_pages() {
    let with_pages = |pages: crate::core::config::PageConfig| ExtractInput {
        config: Some(crate::core::config::FileExtractionConfig {
            pages: Some(pages),
            ..Default::default()
        }),
        ..ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None)
    };
    let rejected = with_pages(crate::core::config::PageConfig {
        keep_native_content: true,
        ..Default::default()
    });
    let accepted = with_pages(crate::core::config::PageConfig {
        extract_pages: true,
        keep_native_content: true,
        ..Default::default()
    });
    let no_override = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    let base = ExtractionConfig::default();
    let error = validate_effective_inputs([no_override.clone(), rejected].iter(), &base)
        .expect_err("an override with the setting on and extract_pages off is invalid");
    assert!(matches!(error, XbergError::Validation { .. }), "got: {error:?}");
    validate_effective_inputs([no_override, accepted].iter(), &base).expect("a valid override passes");
}

#[tokio::test]
async fn extract_bytes_input_returns_envelope() {
    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1);
    assert_eq!(output.summary.inputs, 1);
    assert_eq!(output.summary.results, 1);
    assert_eq!(output.results[0].content.trim(), "hello");
}

#[tokio::test]
async fn extract_local_uri_returns_envelope() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    File::create(&path).unwrap().write_all(b"hello path").unwrap();

    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(path.to_string_lossy()),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.trim(), "hello path");
}

#[tokio::test]
async fn extract_file_uri_returns_envelope() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    File::create(&path).unwrap().write_all(b"hello file uri").unwrap();

    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(format!("file://{}", path.display())),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.trim(), "hello file uri");
}

#[tokio::test]
async fn extract_rejects_local_path_when_policy_disallows_it() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    File::create(&path).unwrap().write_all(b"hello local policy").unwrap();

    let mut config = ExtractionConfig::default();
    config.url.allow_local_file_inputs = false;
    let error = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(path.to_string_lossy()),
            &config,
            &Default::default(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("local filesystem path inputs are disabled"));
}

#[tokio::test]
async fn extract_rejects_non_local_file_uri_host() {
    let config = ExtractionConfig::default();
    let error = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri("file://evilhost/tmp/doc.txt"),
            &config,
            &Default::default(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unsupported non-local file URI host"));
}

#[tokio::test]
async fn extract_file_uri_accepts_localhost_host() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    File::create(&path)
        .unwrap()
        .write_all(b"hello localhost file uri")
        .unwrap();

    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri(format!("file://localhost{}", path.display())),
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.trim(), "hello localhost file uri");
}

#[tokio::test]
async fn extract_rejects_unsupported_scheme() {
    let config = ExtractionConfig::default();
    let error = crate::engine::Engine::new_default()
        .extract(
            ExtractInput::from_uri("s3://bucket/file.txt"),
            &config,
            &Default::default(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unsupported URI scheme"));
}

#[tokio::test]
async fn extract_batch_collects_mixed_inputs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    File::create(&path).unwrap().write_all(b"hello batch path").unwrap();

    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract_batch(
            vec![
                ExtractInput::from_bytes(b"hello batch bytes".to_vec(), "text/plain", None),
                ExtractInput::from_uri(path.to_string_lossy()),
            ],
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 2);
    assert_eq!(output.summary.inputs, 2);
    assert!(output.errors.is_empty());
}

#[tokio::test]
async fn extract_batch_collects_unsupported_scheme_error() {
    let config = ExtractionConfig::default();
    let output = crate::engine::Engine::new_default()
        .extract_batch(
            vec![
                ExtractInput::from_bytes(b"hello batch bytes".to_vec(), "text/plain", None),
                ExtractInput::from_uri("s3://bucket/doc.txt"),
            ],
            &config,
            &Default::default(),
        )
        .await
        .unwrap();

    assert_eq!(output.results.len(), 1);
    assert_eq!(output.errors.len(), 1);
    assert_eq!(output.summary.inputs, 2);
    assert_eq!(output.summary.results, 1);
    assert_eq!(output.summary.errors, 1);
    assert_eq!(output.errors[0].index, 1);
    assert_eq!(output.errors[0].code, 1010);
    assert_eq!(output.errors[0].error_type, "unsupported_format");
}

#[tokio::test(start_paused = true)]
async fn extract_batch_applies_item_timeout() {
    let item = run_batch_item(0, "<test>".to_string(), 1, None, || async {
        std::future::pending::<()>().await;
        Ok(ExtractionResult::default())
    })
    .await;

    let error = item.result.unwrap_err();
    assert_eq!(error_code(&error), 1014);
    assert_eq!(error_type(&error), "timeout");
}

/// The batch timers are a backstop: an input that returns inside the grace keeps its result.
#[tokio::test(start_paused = true)]
async fn a_batch_item_that_returns_inside_the_grace_keeps_its_partial_result() {
    let item = run_batch_item(0, "<test>".to_string(), 1, None, || async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let mut document = ExtractedDocument::default();
        crate::core::diagnostics::push_warning(&mut document.processing_warnings, "timeout", "partial".to_string());
        Ok(ExtractionResult::single(document))
    })
    .await;

    let output = item.result.expect("the result inside the grace must be kept");
    let messages = output.results[0]
        .processing_warnings
        .iter()
        .map(|warning| &*warning.message)
        .collect::<Vec<_>>();
    assert_eq!(messages, ["partial"]);
}

#[cfg(feature = "url-ingestion")]
#[tokio::test(start_paused = true)]
async fn a_url_item_that_returns_inside_the_grace_keeps_its_result() {
    let shared = SharedUrlItem {
        index: 0,
        source: "<test>".to_string(),
        uri: "https://example.invalid/scan.pdf".to_string(),
        config: ExtractionConfig {
            extraction_timeout_secs: 1,
            ..Default::default()
        },
    };

    let item = finalize_shared_item(&shared, Instant::now(), async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        Ok(ExtractionResult::default())
    })
    .await;

    assert!(item.result.is_ok());
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_item_leaves_its_sibling_and_the_caller_token_running() {
    let caller = crate::cancellation::CancellationToken::new();
    let base = Arc::new(ExtractionConfig {
        extraction_timeout_secs: 1,
        runtime: crate::core::config::ExtractionRuntime::with_token(caller.clone()),
        ..Default::default()
    });
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let thread_budget = base.thread_budget();
    let token = |config: Arc<ExtractionConfig>| config.runtime.cancel_token.clone().expect("item token");
    let first = token(resolve_batch_input_config(&input, &base, thread_budget).unwrap());
    let second = token(resolve_batch_input_config(&input, &base, thread_budget).unwrap());

    let item = run_batch_item(0, "<test>".to_string(), 1, Some(first.clone()), || {
        std::future::pending::<Result<ExtractionResult>>()
    })
    .await;

    let error = item.result.expect_err("expected timeout error");
    assert_eq!(error_code(&error), 1014);
    assert!(first.is_cancelled());
    assert!(!second.is_cancelled(), "the sibling must keep running");
    assert!(!caller.is_cancelled(), "the caller's token must stay usable");

    caller.cancel();
    assert!(second.is_cancelled());
}

#[test]
fn should_map_every_variant_to_its_canonical_code_and_type() {
    let cases: [(XbergError, u32, &str); 18] = [
        (XbergError::Io(std::io::Error::other("t")), 1000, "io"),
        (XbergError::parsing("t"), 1001, "parsing"),
        (XbergError::ocr("t"), 1002, "ocr"),
        (XbergError::validation("t"), 1003, "validation"),
        (XbergError::cache("t"), 1004, "cache"),
        (XbergError::image_processing("t"), 1005, "image_processing"),
        (XbergError::serialization("t"), 1006, "serialization"),
        (
            XbergError::MissingDependency("t".to_string()),
            1007,
            "missing_dependency",
        ),
        (
            XbergError::Plugin {
                message: "t".to_string(),
                plugin_name: "p".to_string(),
            },
            1008,
            "plugin",
        ),
        (XbergError::LockPoisoned("t".to_string()), 1009, "lock_poisoned"),
        (
            XbergError::UnsupportedFormat("t/mime".to_string()),
            1010,
            "unsupported_format",
        ),
        (XbergError::embedding("t"), 1011, "embedding"),
        (XbergError::reranking("t"), 1012, "reranking"),
        (XbergError::transcription("t"), 1013, "transcription"),
        (
            XbergError::Timeout {
                elapsed_ms: 1,
                limit_ms: 2,
            },
            1014,
            "timeout",
        ),
        (XbergError::Cancelled, 1015, "cancelled"),
        (XbergError::security("t"), 1016, "security"),
        (XbergError::Other("t".to_string()), 1017, "other"),
    ];

    for (error, expected_code, expected_type) in cases {
        assert_eq!(error_code(&error), expected_code);
        assert_eq!(error_type(&error), expected_type);
    }
}

/// The size probe of a local file runs on the blocking pool under a 25 ms budget. The clock is
/// paused so a loaded host cannot spend the budget: it does not advance while a blocking task is
/// pending. The probe therefore always finishes here; `late_size_probe` covers one that does not.
#[tokio::test(start_paused = true)]
async fn batch_scheduler_prioritizes_larger_inputs() {
    let directory = tempdir().unwrap();
    let large_path = directory.path().join("large.pdf");
    let mut large_file = File::create(&large_path).unwrap();
    large_file.write_all(&[0; 32]).unwrap();

    let pending = [
        (
            0,
            ExtractInput::from_bytes([0].to_vec(), "application/pdf", None),
            "small",
        ),
        (1, ExtractInput::from_uri(large_path.to_string_lossy()), "large"),
        (
            2,
            ExtractInput::from_bytes([0; 8].to_vec(), "application/pdf", None),
            "medium",
        ),
    ]
    .into_iter()
    .map(|(index, input, source)| (index, input, source.to_string()))
    .collect();

    let scheduled = prioritize_pending_batch_items(pending, &ExtractionConfig::default()).await;

    assert_eq!(
        scheduled.iter().map(|(index, _, _)| *index).collect::<Vec<_>>(),
        [1, 2, 0]
    );
}

#[tokio::test]
async fn batch_scheduler_respects_per_input_local_policy() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("large.pdf");
    File::create(&path).unwrap().write_all(&[0; 32]).unwrap();
    let mut denied = ExtractInput::from_uri(path.to_string_lossy());
    denied.config = Some(crate::core::config::FileExtractionConfig {
        url: Some(crate::core::config::UrlExtractionConfig {
            allow_local_file_inputs: false,
            ..Default::default()
        }),
        ..Default::default()
    });
    let pending = [
        (
            0,
            ExtractInput::from_bytes([0].to_vec(), "application/pdf", None),
            "small",
        ),
        (1, denied, "denied"),
        (
            2,
            ExtractInput::from_bytes([0; 8].to_vec(), "application/pdf", None),
            "medium",
        ),
    ]
    .into_iter()
    .map(|(index, input, source)| (index, input, source.to_string()))
    .collect();

    let scheduled = prioritize_pending_batch_items(pending, &ExtractionConfig::default()).await;

    assert_eq!(
        scheduled.iter().map(|(index, _, _)| *index).collect::<Vec<_>>(),
        [2, 1, 0]
    );
}

#[tokio::test]
async fn batch_scheduler_preserves_tie_order_and_remote_slots() {
    let pending = [
        (
            0,
            ExtractInput::from_bytes([0; 8].to_vec(), "application/pdf", None),
            "first",
        ),
        (1, ExtractInput::from_uri("https://example.com/a.pdf"), "remote"),
        (
            2,
            ExtractInput::from_bytes([0; 32].to_vec(), "application/pdf", None),
            "large",
        ),
        (
            3,
            ExtractInput::from_bytes([0; 8].to_vec(), "application/pdf", None),
            "second",
        ),
    ]
    .into_iter()
    .map(|(index, input, source)| (index, input, source.to_string()))
    .collect();

    let scheduled = prioritize_pending_batch_items(pending, &ExtractionConfig::default()).await;

    assert_eq!(
        scheduled.iter().map(|(index, _, _)| *index).collect::<Vec<_>>(),
        [2, 1, 0, 3]
    );
}

#[test]
fn batch_scheduler_prioritizes_only_when_work_will_queue() {
    assert!(!should_prioritize_pending_batch_items(4, 1));
    assert!(!should_prioritize_pending_batch_items(4, 4));
    assert!(should_prioritize_pending_batch_items(5, 4));
}

#[test]
fn batch_scheduler_does_not_probe_disallowed_local_inputs() {
    let bare = ExtractInput::from_uri("/private/automount/doc.pdf");
    let file_uri = ExtractInput::from_uri("file:///private/automount/doc.pdf");
    let mut config = ExtractionConfig::default();
    config.url.allow_local_file_inputs = false;
    config.url.allow_file_uris = false;

    assert_eq!(local_batch_path(&bare, &config), None);
    assert_eq!(local_batch_path(&file_uri, &config), None);
}

#[tokio::test]
async fn batch_scheduler_restores_public_result_order_after_prioritizing() {
    let directory = tempdir().unwrap();
    let contents = ["small".to_string(), "large ".repeat(32), "medium medium".to_string()];
    let mut inputs = Vec::new();
    for (index, content) in contents.iter().enumerate() {
        let path = directory.path().join(format!("{index}.txt"));
        File::create(&path).unwrap().write_all(content.as_bytes()).unwrap();
        inputs.push(ExtractInput::from_uri(path.to_string_lossy()));
    }

    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(2),
            ..Default::default()
        },
        max_concurrent_extractions: Some(2),
        ..Default::default()
    };
    let output = crate::engine::Engine::new_default()
        .extract_batch(inputs, &config, &Default::default())
        .await
        .unwrap();

    assert!(output.errors.is_empty());
    assert_eq!(
        output
            .results
            .iter()
            .map(|document| document.content.trim())
            .collect::<Vec<_>>(),
        contents.iter().map(|content| content.trim()).collect::<Vec<_>>()
    );
}

#[cfg(all(feature = "excel", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn a_panicking_excel_read_leaves_sibling_batch_results_intact() {
    let runtime = crate::core::runtime::global_runtime().unwrap();
    let pending = [b"first sibling".as_slice(), b"panic workbook", b"last sibling"];
    let mut completed = runtime
        .block_on(run_bounded_batch_tasks(
            VecDeque::from([0, 1, 2]),
            2,
            |index| async move {
                run_batch_item(index, index.to_string(), 0, None, || async move {
                    if index == 1 {
                        return crate::extractors::excel::run_excel_read(runtime.handle(), None, || {
                            panic!("synthetic workbook reader panic")
                        })
                        .await;
                    }
                    let input = ExtractInput::from_bytes(pending[index].to_vec(), "text/plain", None);
                    crate::extract(input, &ExtractionConfig::default()).await
                })
                .await
            },
        ))
        .expect("Excel parser panic must be contained in its batch item");
    completed.sort_by_key(|item| item.index);
    assert_eq!(completed.iter().map(|item| item.index).collect::<Vec<_>>(), [0, 1, 2]);
    for item in completed {
        if item.index == 1 {
            let error = item.result.unwrap_err();
            assert_eq!(error_type(&error), "other");
            assert_eq!(error_code(&error), 1017);
            assert_eq!(
                error.to_string(),
                "internal error in blocking task: synthetic workbook reader panic"
            );
        } else {
            let item_output = item.result.unwrap();
            assert!(item_output.errors.is_empty());
            assert_eq!(item_output.results.len(), 1);
            assert_eq!(item_output.results[0].content.trim().as_bytes(), pending[item.index]);
        }
    }
}

#[tokio::test]
async fn bounded_batch_scheduler_caps_in_flight_tasks() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let pending = (0..8).collect::<VecDeque<_>>();
    let completed = run_bounded_batch_tasks(pending, 2, {
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        move |index| {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            async move {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                BatchItemResult {
                    index,
                    source: index.to_string(),
                    result: Ok(ExtractionResult::default()),
                }
            }
        }
    })
    .await
    .unwrap();

    assert_eq!(completed.len(), 8);
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn streamed_batch_hands_over_an_item_before_the_slowest_one_finishes() {
    use std::sync::Arc;
    use std::time::Duration;

    let gate = Arc::new(tokio::sync::Notify::new());
    let pending = (0..2).collect::<VecDeque<_>>();
    let delivered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut sink = {
        let gate = Arc::clone(&gate);
        let delivered = Arc::clone(&delivered);
        move |_: ExtractionResult| {
            delivered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            gate.notify_one();
        }
    };

    let sink_ref: &mut BatchItemSink = &mut sink;
    let sink = std::sync::Mutex::new(sink_ref);
    let retained = tokio::time::timeout(
        Duration::from_secs(10),
        run_bounded_batch_tasks_with(
            pending,
            2,
            |index: &usize| (*index, index.to_string()),
            {
                let gate = Arc::clone(&gate);
                move |index| {
                    let gate = Arc::clone(&gate);
                    async move {
                        if index == 1 {
                            gate.notified().await;
                        }
                        BatchItemResult {
                            index,
                            source: index.to_string(),
                            result: Ok(ExtractionResult::default()),
                        }
                    }
                }
            },
            Some(&sink),
        ),
    )
    .await
    .expect("item 1 only finishes once item 0 was handed to the sink, so the sink ran before the batch ended")
    .unwrap();

    assert!(retained.is_empty(), "streamed items must not be retained");
    assert_eq!(delivered.load(std::sync::atomic::Ordering::SeqCst), 2);
}

async fn batch_item_that_panics_for_index_one(index: usize) -> BatchItemResult {
    assert!(index != 1, "synthetic batch task panic");
    BatchItemResult {
        index,
        source: index.to_string(),
        result: Ok(ExtractionResult::default()),
    }
}

#[tokio::test]
async fn a_batch_task_that_fails_to_join_is_the_error_of_its_item_only() {
    let pending = (0..3).collect::<VecDeque<_>>();

    let mut completed = run_bounded_batch_tasks(pending, 2, batch_item_that_panics_for_index_one)
        .await
        .expect("one failed task must not fail the batch");

    completed.sort_by_key(|item| item.index);
    assert_eq!(completed.iter().map(|item| item.index).collect::<Vec<_>>(), [0, 1, 2]);
    assert_eq!(
        completed.iter().map(|item| item.result.is_ok()).collect::<Vec<_>>(),
        [true, false, true]
    );
    assert_eq!(completed[1].source, "1");
    let error = completed[1].result.as_ref().expect_err("the panicked task");
    assert_eq!(
        error.to_string(),
        "internal error in batch item: synthetic batch task panic"
    );
}

#[tokio::test]
async fn a_streamed_batch_delivers_the_error_of_a_task_that_fails_to_join() {
    let pending = (0..3).collect::<VecDeque<_>>();
    let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut sink = {
        let delivered = Arc::clone(&delivered);
        move |output: ExtractionResult| delivered.lock().expect("delivered").push(output)
    };
    let sink_ref: &mut BatchItemSink = &mut sink;
    let sink = std::sync::Mutex::new(sink_ref);

    run_bounded_batch_tasks_with(
        pending,
        2,
        |index: &usize| (*index, index.to_string()),
        batch_item_that_panics_for_index_one,
        Some(&sink),
    )
    .await
    .expect("one failed task must not fail the batch");

    let delivered = delivered.lock().expect("delivered");
    assert_eq!(delivered.len(), 3);
    let errors = delivered
        .iter()
        .flat_map(|output| output.errors.iter().map(|error| error.index))
        .collect::<Vec<_>>();
    assert_eq!(errors, [1]);
}

#[tokio::test]
async fn batch_input_progress_scope_reports_zero_based_item_indices() {
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct IndexSink(Mutex<Vec<usize>>);

    impl crate::engine::seams::ProgressSink for IndexSink {
        fn emit(&self, _event: crate::engine::seams::ProgressEvent) {}

        fn emit_ocr_page(
            &self,
            _page: usize,
            _total: usize,
            _completed: usize,
            _backend: &str,
            input_index: Option<usize>,
        ) {
            self.0
                .lock()
                .expect("progress index mutex poisoned")
                .push(input_index.expect("batch item should carry its index"));
        }
    }

    let sink = Arc::new(IndexSink::default());
    for index in 0..2 {
        scope_batch_input_progress(sink.clone(), index, async {
            crate::engine::seams::emit_ocr_page(1, 1, "tesseract");
        })
        .await;
    }

    assert_eq!(*sink.0.lock().expect("progress index mutex poisoned"), vec![0, 1]);
}

#[tokio::test]
async fn bounded_batch_scheduler_preserves_completion_and_error_indices() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let stage = Arc::new(AtomicUsize::new(0));
    let pending = (0..3).collect::<VecDeque<_>>();
    let completed = run_bounded_batch_tasks(pending, 3, {
        let stage = Arc::clone(&stage);
        move |index| {
            let stage = Arc::clone(&stage);
            async move {
                let prerequisite = match index {
                    0 => 2,
                    2 => 1,
                    _ => 0,
                };
                while stage.load(Ordering::SeqCst) < prerequisite {
                    tokio::task::yield_now().await;
                }
                stage.fetch_add(1, Ordering::SeqCst);
                let result = if index == 1 {
                    Err(XbergError::Other("indexed failure".to_string()))
                } else {
                    Ok(ExtractionResult::default())
                };
                BatchItemResult {
                    index,
                    source: index.to_string(),
                    result,
                }
            }
        }
    })
    .await
    .unwrap();

    assert_eq!(completed.iter().map(|item| item.index).collect::<Vec<_>>(), [1, 2, 0]);
    assert!(completed[0].result.is_err());
    assert_eq!(completed[0].source, "1");
}

#[test]
#[cfg(layout_detection)]
fn engine_batch_execution_plan_matches_layout_aware_resolution() {
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(4),
            ..Default::default()
        },
        ..Default::default()
    };
    let non_layout = resolve_engine_batch_execution_plan_for(&config, LayoutBatchWorkload::None, 8);
    assert_eq!(non_layout.workers, 4);
    assert_eq!(non_layout.thread_budget, 1);
    let layout = resolve_engine_batch_execution_plan_for(&config, LayoutBatchWorkload::All, 8);
    assert_eq!(layout.workers, 1);
    assert_eq!(layout.thread_budget, 4);

    let explicit = ExtractionConfig {
        max_concurrent_extractions: Some(2),
        ..config
    };
    let layout_explicit = resolve_engine_batch_execution_plan_for(&explicit, LayoutBatchWorkload::All, 8);
    assert_eq!(layout_explicit.workers, 1);
    assert_eq!(layout_explicit.thread_budget, 4);
    let non_layout_explicit = resolve_engine_batch_execution_plan_for(&explicit, LayoutBatchWorkload::None, 8);
    assert_eq!(non_layout_explicit.workers, 2);
    assert_eq!(non_layout_explicit.thread_budget, 2);
}

#[test]
fn engine_batch_base_config_applies_plan_budget_once() {
    let base = Arc::new(ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    });

    let adjusted = resolve_batch_base_config(&base, 2);
    assert_eq!(adjusted.thread_budget(), 2);
    assert!(!Arc::ptr_eq(&base, &adjusted));

    let reused = resolve_batch_base_config(&adjusted, 2);
    assert!(Arc::ptr_eq(&adjusted, &reused));
}

/// Regression test for task #709: `resolve_input_config` is the single choke point
/// both `extract_one` (the single-input `extract`/`extract_batch_sequential` path) and
/// the shared-URL-group construction in `extract_batch_concurrent` go through.
/// Installing the item's token here — before either `run_batch_item`'s
/// or `finalize_shared_item`'s own timeout wrapper races the extraction — guarantees
/// `token.cancel()` at those call sites has the SAME token this config's extractor
/// checkpoints observe, not a disconnected one.
#[test]
fn resolve_input_config_installs_a_cancel_token_when_a_timeout_is_configured() {
    let base = ExtractionConfig {
        extraction_timeout_secs: 30,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    let resolved = resolve_input_config(&input, &base).unwrap();

    assert!(
        resolved.runtime.cancel_token.is_some(),
        "resolve_input_config must install an internal token when a timeout is configured"
    );
}

/// Cancelling a caller-supplied token (the REST cancel path, `DELETE /v2/jobs/{id}`) must reach the
/// token `resolve_input_config` gives the input.
#[test]
fn resolve_input_config_preserves_a_caller_supplied_cancel_token() {
    let supplied = crate::cancellation::CancellationToken::new();
    let base = ExtractionConfig {
        extraction_timeout_secs: 30,
        runtime: crate::core::config::ExtractionRuntime::with_token(supplied.clone()),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    let resolved = resolve_input_config(&input, &base).unwrap();

    supplied.cancel();
    assert!(
        resolved
            .runtime
            .cancel_token
            .expect("token must survive")
            .is_cancelled(),
        "resolve_input_config must derive the input's token from the caller's, \
         not swap in an unrelated one that never observes the caller's cancel() call"
    );
}

/// Companion to `resolve_input_config`'s tests above, for the concurrent-batch path:
/// `resolve_batch_input_config` feeds both `run_batch_item`'s cancel_token argument and
/// the `resolved_config` passed to `extract_one_resolved`, so it must install the same
/// guarantee without breaking the existing Arc-reuse fast path when nothing changed.
#[test]
fn resolve_batch_input_config_shares_the_arc_when_nothing_needs_installing() {
    let base = Arc::new(ExtractionConfig {
        extraction_timeout_secs: 0,
        ..Default::default()
    });
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let thread_budget = base.thread_budget();

    let resolved = resolve_batch_input_config(&input, &base, thread_budget).unwrap();

    assert!(
        Arc::ptr_eq(&resolved, &base),
        "no timeout, no cancel_token need, and no thread-budget change must reuse the \
         SAME Arc, not clone the config"
    );
}

#[test]
fn resolve_batch_input_config_installs_a_cancel_token_when_a_timeout_is_configured() {
    let base = Arc::new(ExtractionConfig {
        extraction_timeout_secs: 30,
        ..Default::default()
    });
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let thread_budget = base.thread_budget();

    let resolved = resolve_batch_input_config(&input, &base, thread_budget).unwrap();

    assert!(
        resolved.runtime.cancel_token.is_some(),
        "resolve_batch_input_config must install an internal token when a timeout is \
         configured, even though nothing else forced a clone"
    );
}

#[test]
fn resolve_batch_input_config_gives_each_item_the_divided_budget() {
    let base = Arc::new(ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    });
    let input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    let resolved = resolve_batch_input_config(&input, &base, 2).unwrap();

    assert_eq!(resolved.thread_budget(), 2);
    assert_eq!(base.thread_budget(), 8, "the batch configuration is not modified");
}

/// An input that carries its own overrides takes the clone-and-merge path rather
/// than the `Arc::clone` fast path, and the budget rewrite then runs on the merged
/// config.
#[test]
fn resolve_batch_input_config_divides_the_budget_of_an_overridden_item() {
    let base = Arc::new(ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    input.config = Some(crate::core::config::FileExtractionConfig {
        ocr_mode: Some(crate::OcrMode::Force),
        ..Default::default()
    });

    let resolved = resolve_batch_input_config(&input, &base, 2).unwrap();

    assert!(resolved.ocr_mode.forces_all(), "the per-input override is applied");
    assert_eq!(resolved.thread_budget(), 2);
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[test]
fn should_enable_explicit_layout_pages_from_default_native_settings_gh2255() {
    let config = ExtractionConfig::default();
    let input = ExtractInput::from_bytes(b"pdf input".to_vec(), "application/pdf", None);
    assert!(!config.use_layout_for_markdown);
    assert!(config.layout.is_none());
    let resolved = resolve_explicit_layout_page_config(&input, &config).unwrap();
    assert!(resolved.use_layout_for_markdown);
    assert!(resolved.layout.is_some());
    assert!(resolved.resolved_layout_config().is_some());
    assert!(!resolved.use_cache);
    assert!(!config.use_layout_for_markdown);
    assert!(config.layout.is_none());
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[test]
fn should_activate_explicit_layout_while_preserving_configured_model_options_gh2255() {
    let config = ExtractionConfig {
        layout: Some(crate::core::config::layout::LayoutDetectionConfig {
            confidence_threshold: Some(0.75),
            table_model: crate::core::config::layout::TableModel::Disabled,
            ..Default::default()
        }),
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(b"pdf input".to_vec(), "application/pdf", None);
    assert!(!config.use_layout_for_markdown);
    let resolved = resolve_explicit_layout_page_config(&input, &config).unwrap();
    let layout = resolved.layout.as_ref().unwrap();
    assert!(resolved.use_layout_for_markdown);
    assert_eq!(layout.confidence_threshold, Some(0.75));
    assert_eq!(layout.table_model, crate::core::config::layout::TableModel::Disabled);
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[test]
fn should_enable_explicit_layout_after_per_input_model_overrides_gh2255() {
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };
    let mut input = ExtractInput::from_bytes(b"pdf input".to_vec(), "application/pdf", None);
    input.config = Some(crate::core::config::FileExtractionConfig {
        layout: Some(crate::core::config::layout::LayoutDetectionConfig {
            confidence_threshold: Some(0.6),
            ..Default::default()
        }),
        ..Default::default()
    });
    let resolved = resolve_explicit_layout_page_config(&input, &config).unwrap();
    assert!(resolved.use_layout_for_markdown);
    assert_eq!(resolved.layout.as_ref().unwrap().confidence_threshold, Some(0.6));
    assert!(!resolved.use_cache);
}

#[cfg(all(feature = "url-ingestion", not(target_arch = "wasm32")))]
#[test]
fn should_keep_a_network_construction_error_typed_in_every_shared_url_slot() {
    let error = XbergError::Network {
        message: "browser startup failed".into(),
        status: Some(502),
        source: None,
    };

    let copy = duplicate_construction_error(&error);

    assert!(
        matches!(&copy, XbergError::Network { message, status: Some(502), .. } if message == "browser startup failed"),
        "{copy:?}"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_batch_divides_the_call_thread_budget_between_its_items() {
    let engine = crate::engine::Engine::builder().with_default_max_threads(8).build();
    let options = crate::cancellation::ExtractOptions::new().with_max_threads(4);
    let caller = ExtractionConfig::default();
    let base = Arc::new(engine.call_config(&options, &caller).unwrap().into_owned());
    let inputs = [
        ExtractInput::from_bytes(b"first".to_vec(), "text/plain", None),
        ExtractInput::from_bytes(b"second".to_vec(), "text/plain", None),
    ];

    let plan = resolve_engine_batch_execution_plan(&base, &inputs);
    assert_eq!((plan.workers, plan.thread_budget), (2, 2));
    let task_config = resolve_batch_base_config(&base, plan.thread_budget);
    for input in &inputs {
        let item = resolve_batch_input_config(input, &task_config, plan.thread_budget).unwrap();
        assert_eq!(item.thread_budget(), 2);
    }
}
