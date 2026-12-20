use super::*;
use crate::core::config::ExtractInputWithOptions;

fn paired(flag: Option<bool>) -> ExtractInputWithOptions {
    let mut item = ExtractInputWithOptions::new(ExtractInput::from_bytes(
        b"%PDF-1.7\n".to_vec(),
        "application/pdf",
        None,
    ));
    item.use_layout_for_markdown = flag;
    item
}

#[test]
fn paired_omitted_options_preserve_legacy_borrowed_config() {
    let base = ExtractionConfig::default();
    let legacy = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let old = effective_input_config(&legacy, &base).unwrap();
    assert!(matches!(old, Cow::Borrowed(_)));
    assert!(std::ptr::eq(old.as_ref(), &base));
    drop(old);
    let item = ExtractInputWithOptions::new(legacy);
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
    item.input.config = Some(crate::core::config::FileExtractionConfig {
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
                    item.input.bytes.as_ref().unwrap().as_ptr(),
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
        assert_eq!(item.input.bytes.as_ref().unwrap().as_ptr(), *pointer);
        assert_eq!(source, *expected_source);
    }
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32"), layout_detection))]
fn layout_base(flag: bool) -> ExtractionConfig {
    ExtractionConfig {
        layout: Some(Default::default()),
        use_layout_for_markdown: flag,
        ocr_mode: crate::OcrMode::Disabled,
        concurrency: Some(crate::core::config::ConcurrencyConfig {
            max_threads: Some(8),
            ..Default::default()
        }),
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
                assert!(pdf_batch_evidence(&item.input) == PdfBatchEvidence::Likely);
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
        assert!(pdf_batch_evidence(&item.input) == PdfBatchEvidence::Likely);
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
    };
    let mut item = paired(None);
    let full_key = content_cache_key(&item.input, &base).unwrap();
    assert_eq!(content_cache_key(&item, &base).unwrap(), full_key);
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
fn extract_input_layout_option_resolves_and_wrapper_overrides_it() {
    let base = ExtractionConfig {
        use_layout_for_markdown: false,
        ..Default::default()
    };
    let mut input = ExtractInput::from_bytes(b"hello".to_vec(), "text/plain", None);
    let borrowed = effective_input_config(&input, &base).unwrap();
    assert!(matches!(borrowed, Cow::Borrowed(_)));

    input.use_layout_for_markdown = Some(true);
    let resolved = effective_input_config(&input, &base).unwrap();
    assert!(resolved.use_layout_for_markdown);

    let mut wrapper = ExtractInputWithOptions::new(input);
    let resolved = effective_input_config(&wrapper, &base).unwrap();
    assert!(
        resolved.use_layout_for_markdown,
        "an omitted wrapper option inherits the nested input option"
    );

    wrapper.use_layout_for_markdown = Some(false);
    let resolved = effective_input_config(&wrapper, &base).unwrap();
    assert!(
        !resolved.use_layout_for_markdown,
        "an explicit wrapper option overrides the nested input option"
    );
}
