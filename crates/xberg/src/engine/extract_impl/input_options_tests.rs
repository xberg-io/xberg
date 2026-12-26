use super::*;

fn paired(flag: Option<bool>) -> ExtractInput {
    let mut item = ExtractInput::from_bytes(b"%PDF-1.7\n".to_vec(), "application/pdf", None);
    item.use_layout_for_markdown = flag;
    item
}

#[test]
fn paired_omitted_options_borrow_the_base_config() {
    let base = ExtractionConfig::default();
    let item = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let actual = effective_input_config(&item, &base).unwrap();
    assert!(matches!(actual, Cow::Borrowed(_)));
    assert!(std::ptr::eq(actual.as_ref(), &base));
    drop(actual);
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    {
        let base = Arc::new(base);
        assert!(Arc::ptr_eq(&resolve_input_config_arc(&item, &base).unwrap(), &base));
    }
}

#[test]
fn paired_effective_config_resolves_the_complete_layout_matrix() {
    let mut actual = Vec::new();
    for base_flag in [false, true] {
        let base = ExtractionConfig {
            use_layout_for_markdown: base_flag,
            max_concurrent_extractions: Some(7),
            ..Default::default()
        };
        for flag in [None, Some(true), Some(false)] {
            let item = paired(flag);
            let resolved = effective_input_config(&item, &base).unwrap();
            assert_eq!(resolved.max_concurrent_extractions, Some(7));
            assert_eq!(base.use_layout_for_markdown, base_flag);
            actual.push(resolved.use_layout_for_markdown);
        }
    }
    assert_eq!(actual, [false, true, false, true, true, false]);
}

#[test]
fn paired_layout_override_keeps_existing_file_override_precedence() {
    let base = ExtractionConfig {
        use_layout_for_markdown: true,
        enable_quality_processing: true,
        strict_parse: false,
        max_concurrent_extractions: Some(7),
        ..Default::default()
    };
    let mut item = paired(Some(false));
    item.config = Some(crate::core::config::FileExtractionConfig {
        enable_quality_processing: Some(false),
        strict_parse: Some(true),
        ..Default::default()
    });
    let resolved = effective_input_config(&item, &base).unwrap();
    assert!(!resolved.enable_quality_processing);
    assert!(resolved.strict_parse);
    assert_eq!(resolved.max_concurrent_extractions, Some(7));
    assert!(base.enable_quality_processing);
    assert!(!base.strict_parse);
    assert!(base.use_layout_for_markdown);
    assert!(!resolved.use_layout_for_markdown);
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn paired_pending_reorder_preserves_option_and_payload_identity() {
    let pending: VecDeque<_> = [Some(true), Some(false), None]
        .into_iter()
        .enumerate()
        .map(|(index, flag)| (index, paired(flag), format!("input-{index}")))
        .collect();
    let identities = pending
        .iter()
        .map(|(index, item, source)| {
            (
                *index,
                (
                    item.use_layout_for_markdown,
                    item.bytes.as_ref().unwrap().as_ptr(),
                    source.as_str(),
                ),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    let expected = identities
        .iter()
        .map(|(index, (flag, pointer, source))| (*index, (*flag, *pointer, source.to_string())))
        .collect::<std::collections::BTreeMap<_, _>>();
    drop(identities);
    let actual = reorder_pending_batch_items(pending, &[Some(1), Some(3), Some(2)]);
    assert_eq!(actual.iter().map(|(index, _, _)| *index).collect::<Vec<_>>(), [1, 2, 0]);
    for (index, item, source) in actual {
        let (flag, pointer, expected_source) = &expected[&index];
        assert_eq!(item.use_layout_for_markdown, *flag);
        assert_eq!(item.bytes.as_ref().unwrap().as_ptr(), *pointer);
        assert_eq!(source, *expected_source);
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
fn layout_base(flag: bool) -> ExtractionConfig {
    ExtractionConfig {
        layout: Some(Default::default()),
        use_layout_for_markdown: flag,
        ocr_mode: crate::OcrMode::Disabled,
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(8),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
#[test]
fn paired_actual_classifier_resolves_the_complete_layout_matrix() {
    use crate::core::config::concurrency::LayoutBatchWorkload::{All, None};
    let mut actual = Vec::new();
    for base_flag in [false, true] {
        let base = layout_base(base_flag);
        for flag in [Option::None, Some(true), Some(false)] {
            let inputs = (0..4).map(|_| paired(flag)).collect::<Vec<_>>();
            assert!(base.layout.is_some() && base.ocr_mode.is_disabled());
            for item in &inputs {
                assert!(pdf_batch_evidence(item) == PdfBatchEvidence::Likely);
            }
            let workload = classify_layout_batch(&base, &inputs);
            let plan = resolve_engine_batch_execution_plan(&base, &inputs);
            actual.push((workload, plan.workers, plan.thread_budget));
        }
    }
    assert_eq!(
        actual,
        [
            (None, 4, 2),
            (All, 1, 8),
            (None, 4, 2),
            (All, 1, 8),
            (All, 1, 8),
            (None, 4, 2)
        ]
    );
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
#[test]
fn paired_actual_pending_classifier_keeps_mixed_layout_options() {
    let base = layout_base(false);
    let pending = [Some(true), Some(false), None, None]
        .into_iter()
        .enumerate()
        .map(|(index, flag)| (index, paired(flag), format!("input-{index}")))
        .collect::<VecDeque<_>>();
    for (_, item, _) in &pending {
        assert!(pdf_batch_evidence(item) == PdfBatchEvidence::Likely);
    }
    let plan = resolve_pending_batch_execution_plan(&base, &pending);
    assert_eq!(
        classify_layout_batch(&base, pending.iter().map(|(_, item, _)| item)),
        crate::core::config::concurrency::LayoutBatchWorkload::Mixed
    );
    assert_eq!((plan.workers, plan.thread_budget), (2, 4));
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), not(layout_detection)))]
#[test]
fn paired_actual_classifier_without_backend_keeps_layout_work_disabled() {
    let base = ExtractionConfig::default();
    let inputs = [paired(Some(true)), paired(Some(false))];
    assert_eq!(
        classify_layout_batch(&base, &inputs),
        crate::core::config::concurrency::LayoutBatchWorkload::None
    );
}

#[test]
fn pdf_prefixes_have_distinct_content_cache_keys() {
    let base = ExtractionConfig {
        use_cache: true,
        ..Default::default()
    }
    .with_plugin_set(std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test()));
    let mut item = paired(None);
    let full_key = content_cache_key(&item, &base).unwrap();
    item.pdf_page_limit = Some(1);
    let one = content_cache_key(&item, &base).unwrap();
    item.pdf_page_limit = Some(2);
    let two = content_cache_key(&item, &base).unwrap();
    assert_ne!(one, two);
    assert_ne!(one, full_key);
    assert_ne!(two, full_key);
}

#[test]
fn resolving_input_options_rejects_nonpositive_pdf_page_limits() {
    let config = ExtractionConfig::default();
    for limit in [0, -1] {
        let mut item = paired(None);
        item.pdf_page_limit = Some(limit);
        assert!(matches!(
            effective_input_config(&item, &config),
            Err(XbergError::Validation { .. })
        ));
    }
}

#[test]
fn extract_input_layout_option_overrides_the_base_config_in_both_directions() {
    let base = ExtractionConfig::default();
    let mut input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    assert!(matches!(
        effective_input_config(&input, &base).unwrap(),
        Cow::Borrowed(_)
    ));

    input.use_layout_for_markdown = Some(true);
    assert!(effective_input_config(&input, &base).unwrap().use_layout_for_markdown);

    let enabled = ExtractionConfig {
        use_layout_for_markdown: true,
        ..Default::default()
    };
    input.use_layout_for_markdown = Some(false);
    assert!(
        !effective_input_config(&input, &enabled)
            .unwrap()
            .use_layout_for_markdown
    );
}

#[test]
fn a_pdf_page_limit_applies_only_to_the_input_that_carries_it() {
    let base = ExtractionConfig::default();
    let mut limited = paired(None);
    limited.pdf_page_limit = Some(1);

    let limits = [limited, paired(None)].map(|input| {
        effective_input_config(&input, &base)
            .unwrap()
            .runtime
            .cancel_token
            .as_ref()
            .and_then(|token| token.pdf_page_limit)
    });

    assert_eq!(limits, [Some(1), None]);
}

#[cfg(feature = "tokio-runtime")]
#[tokio::test]
async fn should_reject_an_invalid_per_input_override_before_extracting_any_input() {
    use crate::core::config::{ChunkingConfig, FileExtractionConfig, LanguageDetectionConfig};

    let overrides = [
        FileExtractionConfig {
            chunking: Some(ChunkingConfig {
                max_size: 10,
                overlap: 10,
                ..Default::default()
            }),
            ..Default::default()
        },
        FileExtractionConfig {
            language_detection: Some(LanguageDetectionConfig {
                min_confidence: 2.0,
                ..Default::default()
            }),
            ..Default::default()
        },
    ];
    let engine = crate::engine::Engine::new_default();
    let config = ExtractionConfig::default();
    let plain = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);

    for override_config in overrides {
        let invalid = ExtractInput {
            config: Some(override_config),
            ..plain.clone()
        };

        let single = engine.extract(invalid.clone(), &config, &Default::default()).await;
        assert!(matches!(single, Err(XbergError::Validation { .. })), "got: {single:?}");

        let batch = engine
            .extract_batch(vec![plain.clone(), invalid], &config, &Default::default())
            .await;
        assert!(matches!(batch, Err(XbergError::Validation { .. })), "got: {batch:?}");
    }
}
