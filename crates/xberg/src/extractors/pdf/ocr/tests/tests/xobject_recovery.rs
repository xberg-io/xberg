use super::*;

/// Closes the gap this session's fix targets: before it,
/// `heuristically_restructured_ocr_pages` had exactly one call site, inside
/// `extract_with_ocr_for_page` -- but `extract_mixed_ocr_native`'s single-backend
/// route (`--ocr-scanned-pages` / `--force-ocr-pages` with no pipeline configured)
/// builds its per-page document via `build_mixed_ocr_page_document` ->
/// `assemble_mixed_ocr_page_document`, which goes straight from bare paragraphs to
/// `assemble_internal_document` and never calls the heuristic at all. So a scanned
/// PDF extracted through this route emitted zero headings under Markdown output no
/// matter how much its font sizes varied.
///
/// The mock backend returns the *same* heading+body content for every page
/// (`ocr_font_block`, reused from `heading_and_list_ocr_pages`'s per-page fixture)
/// deliberately: this route's per-page OCR calls run concurrently through a
/// `JoinSet`, so nothing here may depend on call order or backend-visible page
/// identity.
///
/// Fails on unfixed code: `structured_ocr_pages` contains only `Paragraph`
/// elements (from `assemble_internal_document` over unclassified paragraphs), no
/// `Heading`.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn mixed_ocr_single_backend_route_promotes_document_global_headings() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    struct HeadingMockBackend;

    fn heading_body_document() -> crate::types::internal::InternalDocument {
        let mut doc = crate::types::internal::InternalDocument::new("test");
        doc.push_element(ocr_font_block("ANNUAL REPORT OVERVIEW", "28", 10.0, 50.0));
        doc.push_element(ocr_font_block(
            "This document summarizes the annual results for the reporting period in detail.",
            "11",
            60.0,
            90.0,
        ));
        doc.push_element(ocr_font_block(
            "1. First item in the numbered list of findings",
            "11",
            100.0,
            130.0,
        ));
        doc.push_element(ocr_font_block(
            "2. Second item continuing the numbered list of findings",
            "11",
            140.0,
            170.0,
        ));
        doc.push_element(ocr_font_block(
            "Additional narrative text follows describing the broader context for readers.",
            "11",
            180.0,
            210.0,
        ));
        doc
    }

    #[async_trait::async_trait]
    impl OcrBackend for HeadingMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "ANNUAL REPORT OVERVIEW body text with enough words to avoid the \
                              recognition-noise gate"
                    .to_string(),
                ocr_internal_document: Some(heading_body_document()),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for HeadingMockBackend {
        fn name(&self) -> &str {
            "doc-global-heuristic-mixed-mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(HeadingMockBackend)]);

    let pdf = build_minimal_two_page_pdf(612.0, 792.0);
    let page1_text = "page one native text";
    let page2_text = "page two native text";
    let native_text = format!("{page1_text}\n{page2_text}");
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: page1_text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: page1_text.len() + 1,
            byte_end: native_text.len(),
            page_number: 2,
        },
    ];

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "doc-global-heuristic-mixed-mock".to_string(),
            ..Default::default()
        }),
        output_format: crate::core::config::OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("extract_mixed_ocr_native must succeed");

    let structured_pages = result.structured_pages;
    assert!(
        !structured_pages.is_empty(),
        "expected at least one structured OCR page"
    );
    let all_kinds: Vec<_> = structured_pages
        .values()
        .flat_map(|doc| doc.elements.iter().map(|e| e.kind))
        .collect();
    assert!(
        all_kinds
            .iter()
            .any(|kind| matches!(kind, crate::types::internal::ElementKind::Heading { .. })),
        "expected the document-global heading heuristic to promote a Heading element on \
             the mixed OCR single-backend route; got element kinds: {all_kinds:?}"
    );
}

/// GH#1840: `numeric_repair` reached only the flat per-page strings on this route, and every
/// renderer but Plain rebuilds each OCR'd page from `structured_ocr_pages` instead. The one
/// mock registration drives two extractions so the flag itself is the discriminator: with it
/// off the bare token must survive, with it on it must be grouped. That also makes this the
/// ordering gate -- placing the repair beside the flat-string one, before the document-global
/// heading block, leaves the `numeric_repair: true` assertion failing, because that block
/// rebuilds every page's elements from `ocr_page_paragraphs`.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_repair_numeric_tokens_in_structured_ocr_pages_when_numeric_repair_is_enabled() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    const BACKEND: &str = "numeric-repair-structured-mock";
    const BODY_WITH_MISREAD: &str = "Operating revenue for the period totalled 1172 units in all";

    struct NumericMockBackend;

    fn body_document() -> crate::types::internal::InternalDocument {
        let mut doc = crate::types::internal::InternalDocument::new("test");
        doc.push_element(ocr_font_block("ANNUAL REPORT OVERVIEW", "28", 10.0, 50.0));
        doc.push_element(ocr_font_block(BODY_WITH_MISREAD, "11", 60.0, 90.0));
        doc.push_element(ocr_font_block(
            "This document summarizes the annual results for the reporting period in detail.",
            "11",
            100.0,
            130.0,
        ));
        doc.push_element(ocr_font_block(
            "Additional narrative text follows describing the broader context for readers.",
            "11",
            140.0,
            170.0,
        ));
        doc
    }

    #[async_trait::async_trait]
    impl OcrBackend for NumericMockBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: format!(
                    "ANNUAL REPORT OVERVIEW {BODY_WITH_MISREAD} with enough words to avoid \
                         the recognition-noise gate"
                ),
                ocr_internal_document: Some(body_document()),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for NumericMockBackend {
        fn name(&self) -> &str {
            BACKEND
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(NumericMockBackend)]);

    let pdf = build_minimal_two_page_pdf(612.0, 792.0);
    let page1_text = "page one native text";
    let page2_text = "page two native text";
    let native_text = format!("{page1_text}\n{page2_text}");
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: page1_text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: page1_text.len() + 1,
            byte_end: native_text.len(),
            page_number: 2,
        },
    ];

    async fn structured_text_for(
        plugins: &Arc<crate::plugins::set::PluginSet>,
        numeric_repair: bool,
        native_text: &str,
        boundaries: &[PageBoundary],
        pdf: &[u8],
    ) -> String {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: BACKEND.to_string(),
                numeric_repair,
                ..Default::default()
            }),
            output_format: crate::core::config::OutputFormat::Markdown,
            pdf_options: Some(pdf_config_with_disabled_page_margins()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let result = extract_mixed_ocr_native(
            native_text,
            boundaries,
            &[1, 2],
            &bytes::Bytes::copy_from_slice(pdf),
            &config,
            None,
        )
        .await
        .expect("extract_mixed_ocr_native must succeed");
        let structured_pages = result.structured_pages;
        assert!(
            !structured_pages.is_empty(),
            "no structured OCR page survived, so the numeric assertions below would be vacuous"
        );
        structured_pages
            .values()
            .flat_map(|doc| doc.elements.iter().map(|element| element.text.clone()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    let disabled = structured_text_for(&plugins, false, &native_text, &boundaries, &pdf).await;
    let enabled = structured_text_for(&plugins, true, &native_text, &boundaries, &pdf).await;

    // The control: with the flag off the bare token must still be there, proving the assertion
    // below is driven by `numeric_repair` and not by the fixture or the heuristic.
    assert!(
        disabled.contains("1172"),
        "expected the unrepaired token with numeric_repair off; got:\n{disabled}"
    );
    assert!(
        enabled.contains("1,172"),
        "numeric_repair must reach structured_ocr_pages, not just the flat page strings; got:\n{enabled}"
    );
    assert!(
        !enabled.contains("1172"),
        "no unrepaired copy of the token may survive in the structured pages; got:\n{enabled}"
    );
}

/// Same defect, pipeline route: `run_ocr_pipeline_for_page` drives each OCR'd page
/// through `extract_with_ocr_for_page` with exactly one detached image per call
/// (`std::slice::from_ref`), so even though that function's heuristic call site
/// technically runs, it only ever sees one page at a time -- too few blocks/pages
/// for `build_heading_map`'s clustering to promote anything reliably, and (before
/// `skip_document_global_heuristic` existed) any classification it *did* manage
/// would mark the page's paragraphs "already structured" and block this test's
/// document-wide pass from running at all. `points_per_pixel_override` and
/// `skip_document_global_heuristic` together are what let this route feed the
/// same document-global pass every page's bare paragraphs at once, exactly like
/// the single-backend route above.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn mixed_ocr_pipeline_route_promotes_document_global_headings() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    struct HeadingMockPipelineBackend;

    fn heading_body_document() -> crate::types::internal::InternalDocument {
        let mut doc = crate::types::internal::InternalDocument::new("test");
        doc.push_element(ocr_font_block("ANNUAL REPORT OVERVIEW", "28", 10.0, 50.0));
        doc.push_element(ocr_font_block(
            "This document summarizes the annual results for the reporting period in detail.",
            "11",
            60.0,
            90.0,
        ));
        doc.push_element(ocr_font_block(
            "1. First item in the numbered list of findings",
            "11",
            100.0,
            130.0,
        ));
        doc.push_element(ocr_font_block(
            "2. Second item continuing the numbered list of findings",
            "11",
            140.0,
            170.0,
        ));
        doc.push_element(ocr_font_block(
            "Additional narrative text follows describing the broader context for readers.",
            "11",
            180.0,
            210.0,
        ));
        doc
    }

    #[async_trait::async_trait]
    impl OcrBackend for HeadingMockPipelineBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "ANNUAL REPORT OVERVIEW body text with enough words to avoid the \
                              recognition-noise gate"
                    .to_string(),
                ocr_internal_document: Some(heading_body_document()),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for HeadingMockPipelineBackend {
        fn name(&self) -> &str {
            "doc-global-heuristic-pipeline-mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(HeadingMockPipelineBackend)]);

    let pdf = build_minimal_two_page_pdf(612.0, 792.0);
    let page1_text = "page one native text";
    let page2_text = "page two native text";
    let native_text = format!("{page1_text}\n{page2_text}");
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: page1_text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: page1_text.len() + 1,
            byte_end: native_text.len(),
            page_number: 2,
        },
    ];

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: "doc-global-heuristic-pipeline-mock".to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                // Accept the first (only) stage unconditionally: this test exercises
                // structure promotion, not the quality-based selection policy.
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        output_format: crate::core::config::OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("extract_mixed_ocr_native must succeed");

    let structured_pages = result.structured_pages;
    assert!(
        !structured_pages.is_empty(),
        "expected at least one structured OCR page"
    );
    let all_kinds: Vec<_> = structured_pages
        .values()
        .flat_map(|doc| doc.elements.iter().map(|e| e.kind))
        .collect();
    assert!(
        all_kinds
            .iter()
            .any(|kind| matches!(kind, crate::types::internal::ElementKind::Heading { .. })),
        "expected the document-global heading heuristic to promote a Heading element on \
             the mixed OCR pipeline route; got element kinds: {all_kinds:?}"
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_reports_a_page_once_across_its_image_retries() {
    #[derive(Default)]
    struct RetryProgressSink {
        events: std::sync::Mutex<Vec<(usize, usize, usize, String)>>,
    }

    impl crate::engine::seams::ProgressSink for RetryProgressSink {
        fn emit(&self, _: crate::engine::seams::ProgressEvent) {}

        fn emit_ocr_page(&self, page: usize, total: usize, completed: usize, backend: &str, _: Option<usize>) {
            self.events
                .lock()
                .expect("event mutex poisoned")
                .push((page, total, completed, backend.to_string()));
        }
    }

    let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
        result: xobject_test_payload(XOBJECT_RECOVERED_TEXT),
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });
    let sink = std::sync::Arc::new(RetryProgressSink::default());
    let limits = crate::extractors::security::SecurityLimits::default();
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

    crate::engine::seams::scope_progress(sink.clone(), None, async {
        recover_image_xobjects(
            &backend,
            &fallback_test_images(2),
            6,
            9,
            &crate::core::config::OcrConfig::default(),
            XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
        )
        .await
        .expect("both retries must succeed");
    })
    .await;

    assert_eq!(
        *sink.events.lock().expect("event mutex poisoned"),
        vec![(7, 9, 1, "xobject-payload-test-backend".to_string())]
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_preserves_payload_and_renumbers_document_page() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
        result: xobject_test_payload(XOBJECT_RECOVERED_TEXT),
        calls,
    });
    let limits = crate::extractors::security::SecurityLimits::default();
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

    let recovery = recover_image_xobjects(
        &backend,
        &fallback_test_images(1),
        6,
        9,
        &crate::core::config::OcrConfig::default(),
        XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
    )
    .await
    .expect("bounded recovery must succeed");

    assert_eq!(recovery.text, XOBJECT_RECOVERED_TEXT);
    assert_eq!(recovery.llm_usage.len(), 1);
    assert_eq!(recovery.tables.len(), 1);
    assert_eq!(recovery.tables[0].page_number, 7);
    assert_eq!(recovery.formulas.len(), 1);
    assert_eq!(recovery.formulas[0].page, Some(7));
    assert_eq!(
        recovery.image_preprocessing.expect("metadata must survive").target_dpi,
        321
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_rejects_nonempty_output_over_content_budget() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
        result: crate::types::ExtractedDocument {
            content: "oversized".to_string(),
            ..Default::default()
        },
        calls: calls.clone(),
    });
    let limits = crate::extractors::security::SecurityLimits {
        max_content_size: 8,
        ..Default::default()
    };
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

    let error = recover_image_xobjects(
        &backend,
        &fallback_test_images(1),
        0,
        1,
        &crate::core::config::OcrConfig::default(),
        XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
    )
    .await
    .expect_err("nonempty recovery output above max_content_size must fail closed");

    assert!(matches!(error, crate::XbergError::Security { .. }));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_rejects_oversized_structured_text() {
    use crate::types::{ExtractedDocument, Formula, ImagePreprocessingMetadata, LlmUsage, Metadata, Table};

    let oversized = "123456789".to_string();
    let results = [
        ExtractedDocument {
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![vec![oversized.clone()]],
                ..Default::default()
            })],
            ..Default::default()
        },
        ExtractedDocument {
            tables: vec![std::sync::Arc::new(Table {
                table_id: Some(oversized.clone()),
                ..Default::default()
            })],
            ..Default::default()
        },
        ExtractedDocument {
            tables: vec![std::sync::Arc::new(Table {
                columns: Some(vec![oversized.clone()]),
                ..Default::default()
            })],
            ..Default::default()
        },
        ExtractedDocument {
            llm_usage: Some(vec![LlmUsage {
                model: oversized.clone(),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ExtractedDocument {
            llm_usage: Some(vec![LlmUsage {
                source: oversized.clone(),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ExtractedDocument {
            llm_usage: Some(vec![LlmUsage {
                finish_reason: Some(oversized.clone()),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ExtractedDocument {
            metadata: Metadata {
                image_preprocessing: Some(ImagePreprocessingMetadata {
                    original_dimensions: (1, 1).into(),
                    original_dpi: (72.0, 72.0).into(),
                    target_dpi: 72,
                    scale_factor: 1.0,
                    auto_adjusted: false,
                    final_dpi: 72,
                    new_dimensions: None,
                    resample_method: oversized.clone(),
                    dimension_clamped: false,
                    calculated_dpi: None,
                    skipped_resize: true,
                    resize_error: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        },
        ExtractedDocument {
            metadata: Metadata {
                image_preprocessing: Some(ImagePreprocessingMetadata {
                    original_dimensions: (1, 1).into(),
                    original_dpi: (72.0, 72.0).into(),
                    target_dpi: 72,
                    scale_factor: 1.0,
                    auto_adjusted: false,
                    final_dpi: 72,
                    new_dimensions: None,
                    resample_method: String::new(),
                    dimension_clamped: false,
                    calculated_dpi: None,
                    skipped_resize: false,
                    resize_error: Some(oversized.clone()),
                }),
                ..Default::default()
            },
            ..Default::default()
        },
        ExtractedDocument {
            formulas: vec![Formula {
                latex: oversized,
                bbox: None,
                page: None,
            }],
            ..Default::default()
        },
    ];

    for result in results {
        assert_xobject_result_exceeds_content_budget(result).await;
    }
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_rejects_tables_over_cell_budget() {
    let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
        result: crate::types::ExtractedDocument {
            tables: vec![std::sync::Arc::new(crate::types::Table {
                cells: vec![vec!["one".to_string(), "two".to_string()]],
                ..Default::default()
            })],
            ..Default::default()
        },
        calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    });
    let limits = crate::extractors::security::SecurityLimits {
        max_table_cells: 1,
        ..Default::default()
    };
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

    let error = recover_image_xobjects(
        &backend,
        &fallback_test_images(1),
        0,
        1,
        &crate::core::config::OcrConfig::default(),
        XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
    )
    .await
    .expect_err("recovery tables above max_table_cells must fail closed");

    assert!(matches!(error, crate::XbergError::Security { .. }));
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn xobject_recovery_bounds_backend_attempts_by_iteration_budget() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let backend: std::sync::Arc<dyn crate::plugins::OcrBackend> = std::sync::Arc::new(XObjectPayloadBackend {
        result: crate::types::ExtractedDocument {
            content: "ok".to_string(),
            ..Default::default()
        },
        calls: calls.clone(),
    });
    let limits = crate::extractors::security::SecurityLimits {
        max_iterations: 1,
        ..Default::default()
    };
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&limits);

    let error = recover_image_xobjects(
        &backend,
        &fallback_test_images(2),
        0,
        1,
        &crate::core::config::OcrConfig::default(),
        XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None),
    )
    .await
    .expect_err("more XObject attempts than max_iterations must fail closed");

    assert!(matches!(error, crate::XbergError::Security { .. }));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// #1444, dominant hole: a per-page backend failure propagated straight out of
/// `extract_with_ocr` with `?`, aborting the whole document *before* the blank-page
/// image-XObject fallback further down the same loop could ever run. That is exactly the
/// reporter's symptom -- a scanned PDF dying with "OCR error: VLM OCR returned no
/// content" while the recovery that would have saved the page sat unreachable.
///
/// The page must now degrade into that fallback, and the failure must still be visible.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_recover_page_from_image_xobjects_when_the_backend_errors_on_the_page_raster() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "page-raster-error-fallback-test-backend";

    struct FailOnPageRasterBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FailOnPageRasterBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if is_embedded_jpeg(data) {
                Ok(ExtractedDocument {
                    content: XOBJECT_RECOVERED_TEXT.to_string(),
                    ..Default::default()
                })
            } else {
                Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                })
            }
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FailOnPageRasterBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailOnPageRasterBackend)]);

    let pdf_bytes = single_xobject_fixture_bytes();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (text, _, _, _, doc, _, _, _, _, _, _) =
        result.expect("a per-page backend failure must degrade to the XObject fallback, not abort the document");
    assert_eq!(
        text, XOBJECT_RECOVERED_TEXT,
        "the failed page's text must come from its embedded image XObject"
    );

    let doc = doc.expect("the fallback and failure warnings must produce an internal document");
    assert_eq!(doc.ocr_page_failures.len(), 1);
    assert_eq!(doc.ocr_page_failures[0].page, 1);
    assert_eq!(
        doc.ocr_page_failures[0].error,
        format!("Plugin error in 'ocr': {VLM_NO_CONTENT_ERROR}")
    );
    assert!(doc.ocr_page_failures[0].recovered);
    let warnings = doc.processing_warnings;
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("OCR was retried on the embedded image bytes")),
        "the XObject fallback must be reported; got: {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("OCR of page 1 failed") && w.message.contains(VLM_NO_CONTENT_ERROR)),
        "the backend failure must survive as a warning rather than vanish; got: {warnings:?}"
    );
}

/// A table is recovered content even when it has no prose outside the table. The failed
/// page-raster pass must not make the all-pages-failed guard discard that structured retry
/// payload. ~keep
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_recover_table_only_xobject_when_the_backend_errors_on_the_page_raster() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, Table};
    use std::sync::Arc;

    const BACKEND_NAME: &str = "page-raster-error-table-only-fallback-test-backend";

    struct FailOnPageRasterTableOnlyBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FailOnPageRasterTableOnlyBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if is_embedded_jpeg(data) {
                Ok(ExtractedDocument {
                    tables: vec![std::sync::Arc::new(Table {
                        cells: vec![vec!["Item".to_string(), "Amount".to_string()]],
                        ..Default::default()
                    })],
                    ..Default::default()
                })
            } else {
                Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                })
            }
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FailOnPageRasterTableOnlyBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailOnPageRasterTableOnlyBackend)]);

    let pdf_bytes = single_xobject_fixture_bytes();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (text, _, tables, _, document, _, _, _, _, _, _) =
        result.expect("a recovered table must prevent an all-pages-failed error");
    assert!(text.is_empty(), "the backend returned no prose outside the table");
    assert_eq!(tables.len(), 1, "the recovered table must survive");
    assert_eq!(tables[0].cells, [["Item", "Amount"]]);
    assert_eq!(
        document.expect("the structured retry page must survive").tables.len(),
        1,
        "the recovered table must count as structured page content"
    );
}

/// #1673: when the embedded-image retry runs and the backend returns successfully but
/// with empty content -- the shape every candle VLM backend takes when it silently
/// produces nothing (`tracing::warn!("... output is empty")` and returns `Ok`, not an
/// `Err`) -- the page's failure warning must name the retry's own empty outcome rather
/// than just repeating the first (page-raster) failure as though nothing else happened.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_report_retry_outcome_when_xobject_retry_runs_but_recovers_nothing() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "page-raster-error-then-empty-retry-test-backend";

    struct FailOnPageRasterThenEmptyBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FailOnPageRasterThenEmptyBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if is_embedded_jpeg(data) {
                // The retry runs and returns successfully, but with nothing recovered --
                // exactly what candle-glm-ocr does on this kind of input (#1673).
                Ok(ExtractedDocument::default())
            } else {
                Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                })
            }
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FailOnPageRasterThenEmptyBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailOnPageRasterThenEmptyBackend)]);

    let pdf_bytes = single_xobject_fixture_bytes();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    // The document's only page fails and its embedded-image retry also recovers
    // nothing, so this is the wholesale "every page failed" path -- an aggregate error,
    // per `should_error_when_every_page_fails_and_nothing_can_be_recovered`. The defect
    // this test pins is what that error SAYS: before the fix it names only the first
    // (page-raster) failure, exactly as if the retry had never been attempted.
    let error = result
        .expect_err("every page failed and nothing was recovered, so the document must error")
        .to_string();
    assert!(
        error.contains(VLM_NO_CONTENT_ERROR),
        "the first failure must still be named; got: {error}"
    );
    assert!(
        error.contains("retry") && error.contains("no text"),
        "the error must name the embedded-image retry's own empty outcome, not just repeat \
             the first failure as though the retry were never attempted; got: {error}"
    );
}

/// #1673, per-page warning branch (the wholesale branch above is
/// `should_report_retry_outcome_when_xobject_retry_runs_but_recovers_nothing`; this is
/// its sibling). A multi-page document where one page's embedded-image retry runs and
/// recovers nothing, while a *different* page succeeds, must still name the failed
/// page's own retry outcome in its warning -- and must NOT be treated as the wholesale
/// "every page failed" defect, because another page produced real text.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_report_retry_outcome_on_one_page_without_wholesale_failure_when_another_page_succeeds() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "one-empty-retry-one-success-test-backend";
    // Page one's raster is a real (photographic) page; page two's raster comes from a
    // synthetic 20x20-point canvas, so its encoded PNG is trivially smaller. That size
    // gap, not call order -- the pipeline submits both pages' raster calls concurrently
    // -- is what the mock backend keys on to tell the two pages' raster calls apart.
    const SMALL_RASTER_MAX_BYTES: usize = 4096;
    // Comfortably over the ink-probe's MAX_INK_PROBE_TEXT_CHARS (200 non-whitespace
    // characters) so page two's success is never mistaken for a blank page needing its
    // own XObject retry.
    const PAGE_TWO_TEXT: &str = "This page recovered real text directly, so the document overall must not be treated as a wholesale OCR failure. ";

    struct OneEmptyRetryOneSuccessBackend;

    #[async_trait::async_trait]
    impl OcrBackend for OneEmptyRetryOneSuccessBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if is_embedded_jpeg(data) {
                // Page one's embedded-image retry: runs, but recovers nothing (#1673).
                Ok(ExtractedDocument::default())
            } else if data.len() < SMALL_RASTER_MAX_BYTES {
                // Page two's own raster: succeeds directly, so page two never needs
                // the retry at all.
                Ok(ExtractedDocument {
                    content: PAGE_TWO_TEXT.repeat(3),
                    ..Default::default()
                })
            } else {
                // Page one's own (real-page-sized) raster.
                Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                })
            }
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for OneEmptyRetryOneSuccessBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(OneEmptyRetryOneSuccessBackend)]);

    let pdf_bytes = two_page_pdf_one_page_has_embedded_image();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (text, _, _, _, doc, _, _, _, _, _, _) =
        result.expect("page two recovered real text, so the document must NOT be treated as a wholesale OCR failure");
    assert!(
        text.contains(PAGE_TWO_TEXT.trim()),
        "the successful page's text must survive into the document; got: {text}"
    );

    let doc = doc.expect("a per-page failure warning needs an internal document");
    assert_eq!(doc.ocr_page_failures.len(), 1);
    assert_eq!(doc.ocr_page_failures[0].page, 1);
    assert!(!doc.ocr_page_failures[0].recovered);
    let warnings = doc.processing_warnings;
    assert!(
        warnings.iter().any(|w| w.message.contains("OCR of page 1 failed")
            && w.message
                .contains("the retry on the page's embedded image XObjects also returned no text")),
        "the per-page warning must name the retry's own empty outcome; got: {warnings:?}"
    );
    assert!(
        !warnings.iter().any(|w| w.message.contains("OCR failed on all")),
        "another page recovered text, so this must stay a per-page warning, not the \
             wholesale failure message; got: {warnings:?}"
    );
}

/// #1444, holes 2 and 4 together. Two independent reasons the fallback could not fire
/// for a layout-detected scanned page:
///
/// 1. pre-rendered `images` left `lazy_pdf_render_state` unopened, so the fallback had
///    no document to read XObjects from and was skipped outright;
/// 2. a chatty backend that *describes* the blank page ("The image is entirely blank.")
///    clears `is_page_text_blank`'s 3-non-whitespace-character floor, so the page did
///    not even look blank.
///
/// Here the supplied page raster is pure white -- there is no ink on it at all -- so the
/// backend's answer is a description, not a transcription, and the page's embedded image
/// XObject is what actually carries the text.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_recover_blank_inked_page_when_backend_describes_blankness_over_prerendered_images() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "chatty-blank-description-test-backend";
    const BLANK_DESCRIPTION: &str = "The image is entirely blank.";

    struct DescribesBlankPageBackend;

    #[async_trait::async_trait]
    impl OcrBackend for DescribesBlankPageBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let content = if is_embedded_jpeg(data) {
                XOBJECT_RECOVERED_TEXT
            } else {
                BLANK_DESCRIPTION
            };
            Ok(ExtractedDocument {
                content: content.to_string(),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for DescribesBlankPageBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(DescribesBlankPageBackend)]);

    // Stands in for what layout detection hands the OCR loop: an already-rendered page
    // image. All white, i.e. exactly what xberg_native_pdf substitutes for a page whose image
    // XObjects it could not draw.
    let blank_page = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(200, 260, image::Rgb([255; 3])));
    let pdf_bytes = single_xobject_fixture_bytes();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        Some(std::slice::from_ref(&blank_page)),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (text, _, _, _, _, _, _, _, _, _, _) = result.expect("OCR must succeed");
    assert_eq!(
        text, XOBJECT_RECOVERED_TEXT,
        "a description of a blank raster must not be accepted as that page's transcription"
    );
}

/// #1444, hole 3: when every pipeline stage errors outright, no stage ever reached its
/// own per-page fallback, and `run_ocr_pipeline` gave up with "All OCR pipeline backends
/// failed" having never looked at the pages' embedded images.
///
/// The backend here fails its first two calls -- the whole-page raster, then that page's
/// one image XObject inside the stage -- so the stage genuinely produces nothing and the
/// pipeline exhausts its only stage. The third call is the pipeline's own last-resort
/// recovery, which must run and must succeed.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_recover_from_image_xobjects_when_every_pipeline_stage_fails() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "pipeline-all-stages-fail-test-backend";

    struct FailsFirstTwoCallsBackend {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for FailsFirstTwoCallsBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call <= 2 {
                return Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                });
            }
            Ok(xobject_test_payload(XOBJECT_RECOVERED_TEXT))
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FailsFirstTwoCallsBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailsFirstTwoCallsBackend {
        calls: calls.clone(),
    })]);

    let pdf_bytes = full_page_jpeg_fixture_bytes();
    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: BACKEND_NAME.to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: Default::default(),
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = run_ocr_pipeline(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;

    let (text, tables, _, doc, usage, _, _, formulas, preprocessing, _) =
        result.expect("the pipeline must try the pages' embedded images before reporting total failure");
    assert_eq!(text, XOBJECT_RECOVERED_TEXT);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "expected one page-raster call, one in-stage fallback call, and one pipeline-level recovery call"
    );
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].model, "recovery-model");
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].page_number, 1);
    assert_eq!(formulas.len(), 1);
    assert_eq!(formulas[0].page, Some(1));
    assert_eq!(preprocessing[&1].target_dpi, 321);

    let warnings = doc
        .expect("recovery warnings must produce a document")
        .processing_warnings;
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("OCR was retried on the embedded image bytes")),
        "the pipeline-level recovery must be reported; got: {warnings:?}"
    );
}

/// #1444: degrading per-page failures to warnings must not turn a wholesale OCR failure
/// into a silently empty document. This PDF has no content stream and no image XObjects,
/// so there is nothing to recover and the error must still be reported -- but as one
/// aggregate failure naming the page count, not as the raw first backend error.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_error_when_every_page_fails_and_nothing_can_be_recovered() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::error::Error as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "always-failing-unrecoverable-test-backend";

    #[derive(Clone, Copy)]
    enum BackendOutcome {
        Failure,
        CancelFirstPage,
        CancelSecondPage,
    }

    struct AlwaysFailingBackend {
        outcome: BackendOutcome,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for AlwaysFailingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            match (self.outcome, call) {
                (BackendOutcome::CancelFirstPage, 0) | (BackendOutcome::CancelSecondPage, 1) => {
                    return Err(crate::XbergError::Cancelled);
                }
                (BackendOutcome::Failure, _) => {}
                _ => {
                    return Ok(ExtractedDocument {
                        content: "Readable OCR text from the other page.".into(),
                        ..Default::default()
                    });
                }
            }
            Err(crate::XbergError::Plugin {
                message: VLM_NO_CONTENT_ERROR.to_string(),
                plugin_name: "ocr".to_string(),
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for AlwaysFailingBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let pdf_bytes = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        runtime: crate::core::config::ExtractionRuntime {
            max_threads: Some(1),
            ..Default::default()
        },
        ..Default::default()
    };

    for outcome in [
        BackendOutcome::Failure,
        BackendOutcome::CancelFirstPage,
        BackendOutcome::CancelSecondPage,
    ] {
        let calls = Arc::new(AtomicUsize::new(0));
        let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(AlwaysFailingBackend {
            outcome,
            calls: Arc::clone(&calls),
        })]);
        let config = config.clone().with_plugin_set(plugins);

        let result = extract_with_ocr_with_page_hints(
            Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
            None,
            #[cfg(feature = "layout-detection")]
            None,
            &config,
            None,
            None,
        )
        .await;

        let failed = result.expect_err("ordinary all-page failure and typed cancellation both stop the run");
        let error = failed.error;
        match outcome {
            BackendOutcome::CancelFirstPage => {
                assert!(matches!(error, crate::XbergError::Cancelled), "got: {error}");
                assert_eq!(calls.load(Ordering::SeqCst), 1, "the next page batch must not start");
            }
            BackendOutcome::CancelSecondPage => {
                assert!(matches!(error, crate::XbergError::Cancelled), "got: {error}");
                assert_eq!(calls.load(Ordering::SeqCst), 2, "the first page completed successfully");
            }
            BackendOutcome::Failure => {
                assert_eq!(
                    calls.load(Ordering::SeqCst),
                    2,
                    "both ordinary page failures were collected"
                );
                assert!(
                    error.to_string().contains("OCR failed on all 2 page(s)"),
                    "the aggregate failure must name the page count; got: {error}"
                );
                assert!(
                    matches!(
                        error
                            .source()
                            .and_then(std::error::Error::source)
                            .and_then(|source| source.downcast_ref::<crate::XbergError>()),
                        Some(crate::XbergError::Plugin { message, plugin_name })
                            if message == VLM_NO_CONTENT_ERROR && plugin_name == "ocr"
                    ),
                    "expected the first backend error as the source, got {error:?}"
                );
            }
        }
    }
}

/// A page after the first needs its true page number in the backend options and must keep the
/// backend's own processing warnings (here the table-detection `time_limit` warning) instead of
/// dropping them with the OCR result.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn embedded_image_recovery_on_page_two_stamps_page_and_forwards_warnings() {
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::extractors::security::SecurityBudget;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, ProcessingWarning};
    use std::sync::{Arc, Mutex};

    struct PageTwoBackend {
        pages: Arc<Mutex<Vec<Option<u64>>>>,
    }

    impl Plugin for PageTwoBackend {
        fn name(&self) -> &str {
            "page-two-warning-backend"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl OcrBackend for PageTwoBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.pages
                .lock()
                .unwrap()
                .push(config.call_context.page_number.map(u64::from));
            Ok(ExtractedDocument {
                content: "Recovered embedded image text from page two.".to_string(),
                processing_warnings: vec![ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("time_limit"),
                    message: std::borrow::Cow::Borrowed(
                        "OCR table detection on page 2 stopped after extraction_timeout_secs was reached; \
                         the page's remaining tables were omitted",
                    ),
                }],
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    fn two_page_pdf_with_image_on_second_page() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&image::RgbImage::new(32, 24), 32, 24, image::ColorType::Rgb8.into())
            .unwrap();
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let image = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 32, "Height" => 24,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg,
        ));
        let blank_content = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let image_content = doc.add_object(Stream::new(dictionary! {}, b"q 72 0 0 72 0 0 cm /Im0 Do Q".to_vec()));
        let page_one = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 72.into(), 72.into()],
            "Contents" => blank_content,
        });
        let page_two = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 72.into(), 72.into()],
            "Contents" => image_content,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
        });
        doc.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_one.into(), page_two.into()], "Count" => 2,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    let pages = Arc::new(Mutex::new(Vec::new()));
    let backend: Arc<dyn OcrBackend> = Arc::new(PageTwoBackend {
        pages: Arc::clone(&pages),
    });
    let pdf = two_page_pdf_with_image_on_second_page();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf).expect("two-page fixture must open");
    let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
    let context = XObjectRecoveryContext::with_budget(crate::plugins::set::default_plugin_set(), &mut budget, None);
    let outcome = recover_page_text_from_image_xobjects(&backend, &doc, 1, 2, &OcrConfig::default(), context)
        .await
        .expect("page two embedded image recovery")
        .expect("page two paints an embedded image");

    let captured = pages.lock().unwrap().clone();
    assert!(!captured.is_empty(), "page two's embedded image must reach the backend");
    assert!(
        captured.iter().all(|page| *page == Some(2)),
        "page two's embedded image must carry page_number 2: {captured:?}"
    );
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.source == "time_limit" && warning.message.contains("page 2")),
        "the backend's page-two warning must survive recovery: {:?}",
        outcome.warnings
    );
}

/// One 144x72 page holding two stored JPEG images side by side.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
fn two_jpeg_page_fixture_bytes() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut doc = Document::with_version("1.7");
    let pages = doc.new_object_id();
    let mut add_image = |width: u32| {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(
                &image::RgbImage::new(width, 24),
                width,
                24,
                image::ColorType::Rgb8.into(),
            )
            .unwrap();
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => i64::from(width), "Height" => 24,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };
    let left = add_image(32);
    let right = add_image(40);
    let content = doc.add_object(Stream::new(
        dictionary! {},
        b"q 72 0 0 72 0 0 cm /Im0 Do Q q 72 0 0 72 72 0 cm /Im1 Do Q".to_vec(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(144), Object::Integer(72)],
        "Contents" => content,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => left, "Im1" => right } },
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

/// The warnings about unread embedded images after OCR of the two-image page, when the page raster
/// reads as empty and the first `failing` image reads fail.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
async fn unread_image_warnings(backend_name: &'static str, failing: usize) -> Vec<String> {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FailingImagesBackend {
        name: &'static str,
        failing: usize,
        image_reads: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl OcrBackend for FailingImagesBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if !is_embedded_jpeg(data) {
                return Ok(ExtractedDocument::default());
            }
            if self.image_reads.fetch_add(1, Ordering::SeqCst) < self.failing {
                return Err(crate::XbergError::Ocr {
                    message: "image read failed".to_string(),
                    source: None,
                });
            }
            Ok(ExtractedDocument {
                content: XOBJECT_RECOVERED_TEXT.to_string(),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for FailingImagesBackend {
        fn name(&self) -> &str {
            self.name
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FailingImagesBackend {
        name: backend_name,
        failing,
        image_reads: AtomicUsize::new(0),
    })]);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: backend_name.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let result = extract_with_ocr(
        Some(&bytes::Bytes::from(two_jpeg_page_fixture_bytes())),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    let (_, _, _, _, document, ..) = result.expect("the page raster read succeeds");
    document
        .map(|document| document.processing_warnings)
        .unwrap_or_default()
        .iter()
        .filter(|warning| warning.message.contains("left out some images"))
        .map(|warning| warning.message.to_string())
        .collect()
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_warn_when_one_embedded_image_fails_and_another_reads() {
    assert_eq!(
        unread_image_warnings("one-unread-image-test-backend", 1).await,
        ["OCR of embedded images on page 1 left out some images (image 0: the OCR backend failed)."]
    );
}

#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn should_not_warn_about_left_out_images_when_every_embedded_image_fails() {
    assert!(
        unread_image_warnings("all-images-unread-test-backend", usize::MAX)
            .await
            .is_empty()
    );
}

/// An adopted embedded-image read replaces the render read in the structured document too, not
/// only in the flat text.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[tokio::test]
async fn an_adopted_embedded_image_read_replaces_the_structured_render_read() {
    use crate::core::config::{ExtractionConfig, OcrConfig};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "short-structured-render-read-test-backend";

    struct ShortRenderReadBackend;

    #[async_trait::async_trait]
    impl OcrBackend for ShortRenderReadBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if is_embedded_jpeg(data) {
                return Ok(ExtractedDocument {
                    content: XOBJECT_RECOVERED_TEXT.to_string(),
                    ..Default::default()
                });
            }
            Ok(ExtractedDocument {
                content: "7".to_string(),
                ocr_internal_document: Some(crate::extractors::pdf::ocr::document::flat_ocr_page_document("7")),
                metadata: crate::types::Metadata {
                    additional: ahash::AHashMap::from([("mean_text_conf".into(), serde_json::json!(90))]),
                    ..Default::default()
                },
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                confidence_semantics: crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 },
                ..Default::default()
            }
        }
    }

    impl Plugin for ShortRenderReadBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(ShortRenderReadBackend)]);
    let blank_page = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(200, 260, image::Rgb([255; 3])));
    let pdf_bytes = single_xobject_fixture_bytes();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins);

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&pdf_bytes)),
        Some(std::slice::from_ref(&blank_page)),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await
    .expect("OCR must succeed");

    assert_eq!(result.0, XOBJECT_RECOVERED_TEXT);
    // The only confidence reported belongs to the replaced read.
    assert_eq!(result.1, None);
    let document = result.4.expect("the page has a structured document");
    assert!(!document.metadata.additional.contains_key("mean_text_conf"));
    assert_eq!(crate::rendering::render_plain(&document).trim(), XOBJECT_RECOVERED_TEXT);
}
