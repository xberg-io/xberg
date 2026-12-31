use super::*;

#[cfg(pdf_ocr)]
#[test]
fn full_pdf_ocr_reuses_open_document_across_bounded_batches() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    assert_eq!(page_count, 1);
    let first_batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::security::SecurityLimits::default(),
        None,
    )
    .unwrap();
    assert_eq!(first_batch.len(), 1);
    assert_eq!(first_batch[0].0, 0);
    drop(first_batch);

    let second_batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::security::SecurityLimits::default(),
        None,
    )
    .unwrap();
    assert_eq!(second_batch.len(), 1);
    assert_eq!(second_batch[0].0, 0);
}

#[cfg(pdf_ocr)]
#[test]
fn pdf_ocr_stamps_backend_options_with_each_pages_true_number() {
    crate::extractors::pdf::ocr::run_on_ocr_test_stack(
        8 * 1024 * 1024,
        check_pdf_ocr_stamps_backend_options_with_each_pages_true_number,
    );
}

#[cfg(pdf_ocr)]
async fn check_pdf_ocr_stamps_backend_options_with_each_pages_true_number() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::{Arc, Mutex};

    const BACKEND_NAME: &str = "page-number-capturing-mock";

    struct PageNumberCapturingBackend {
        pages: Arc<Mutex<Vec<Option<u64>>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for PageNumberCapturingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let page = config
                .backend_options
                .as_ref()
                .and_then(|options| options.get("page_number"))
                .and_then(serde_json::Value::as_u64);
            self.pages.lock().unwrap().push(page);
            Ok(ExtractedDocument {
                content: "Readable OCR page text for the multi-page pipeline test.".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for PageNumberCapturingBackend {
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

    let pages = Arc::new(Mutex::new(Vec::new()));
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(PageNumberCapturingBackend {
        pages: Arc::clone(&pages),
    })]);

    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (612.0, 792.0));
    let boundaries: Vec<PageBoundary> = (0..2u32)
        .map(|index| PageBoundary {
            byte_start: 0,
            byte_end: 0,
            page_number: index + 1,
        })
        .collect();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        "",
        &boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await;

    assert!(result.is_ok(), "mixed OCR should succeed: {:?}", result.err());
    let mut captured = pages.lock().unwrap().clone();
    captured.sort_unstable();
    assert_eq!(
        captured,
        vec![None, Some(2)],
        "page 1 keeps the default page 1; page 2 must carry its true page number"
    );
}

#[cfg(pdf_ocr)]
#[tokio::test]
async fn mixed_ocr_all_out_of_range_pages_skips_backend_lookup() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let mut config = ExtractionConfig::default();
    config.ocr = Some(crate::core::config::OcrConfig {
        backend: "unregistered-test-backend".to_string(),
        ..Default::default()
    });

    let result = extract_mixed_ocr_native(
        "native",
        &[],
        &[99],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .unwrap();

    assert_eq!(result.text, "native");
    assert!(result.results_map.is_empty());
    assert!(result.structured_pages.is_empty());
    assert!(result.llm_usage.is_empty());
    assert!(result.page_rasters.is_none());
    assert!(result.formulas.is_empty());
    assert!(result.preprocessing_by_page.is_empty());
}

#[cfg(all(paddle_ocr, feature = "ocr"))]
#[tokio::test]
#[serial_test::serial]
async fn implicit_classical_fallback_is_decided_per_page_on_all_pdf_routes() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::{Arc, Mutex};

    struct RecordingBackend {
        name: &'static str,
        primary: bool,
        widths: Arc<Mutex<Vec<u32>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for RecordingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let width = image::load_from_memory(bytes).unwrap().width();
            self.widths.lock().unwrap().push(width);
            let content = if self.primary && width < 900 {
                String::new()
            } else if self.primary {
                "Primary text is complete and readable for this page.".to_string()
            } else {
                "Fallback text recovers the unreadable narrow page.".to_string()
            };
            Ok(ExtractedDocument {
                content,
                ..Default::default()
            })
        }
    }

    impl Plugin for RecordingBackend {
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

    let primary_widths = Arc::new(Mutex::new(Vec::new()));
    let fallback_widths = Arc::new(Mutex::new(Vec::new()));
    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    plugins
        .register_ocr_backend(Arc::new(RecordingBackend {
            name: "tesseract",
            primary: true,
            widths: Arc::clone(&primary_widths),
        }))
        .unwrap();
    plugins
        .register_ocr_backend(Arc::new(RecordingBackend {
            name: "paddleocr",
            primary: false,
            widths: Arc::clone(&fallback_widths),
        }))
        .unwrap();

    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (306.0, 792.0));
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: 0,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 0,
            byte_end: 0,
            page_number: 2,
        },
    ];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        "",
        &boundaries,
        &[1, 2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .unwrap();

    let mut primary = primary_widths.lock().unwrap().clone();
    primary.sort_unstable();
    let fallback = fallback_widths.lock().unwrap().clone();
    assert_eq!(primary, vec![638, 1275]);
    assert_eq!(fallback, vec![638]);
    assert_eq!(
        result.text,
        "Primary text is complete and readable for this page.Fallback text recovers the unreadable narrow page."
    );

    primary_widths.lock().unwrap().clear();
    fallback_widths.lock().unwrap().clear();
    let whole_document = super::super::super::super::run_ocr_with_layout(
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await
    .unwrap();
    let mut primary = primary_widths.lock().unwrap().clone();
    primary.sort_unstable();
    let fallback = fallback_widths.lock().unwrap().clone();
    assert_eq!(primary, vec![638, 1275]);
    assert_eq!(fallback, vec![638]);
    assert_eq!(
        whole_document.text,
        "Primary text is complete and readable for this page.\n\nFallback text recovers the unreadable narrow page."
    );

    primary_widths.lock().unwrap().clear();
    fallback_widths.lock().unwrap().clear();
    let marker_config = ExtractionConfig {
        ocr: Some(OcrConfig::default()),
        pages: Some(crate::core::config::PageConfig {
            insert_page_markers: true,
            marker_format: "<PAGE {page_num}>".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let marked_document = super::super::super::super::run_ocr_with_layout(
        &bytes::Bytes::copy_from_slice(&pdf),
        &marker_config,
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await
    .unwrap();
    let mut marked_primary = primary_widths.lock().unwrap().clone();
    marked_primary.sort_unstable();
    assert_eq!(marked_primary, vec![638, 1275]);
    assert_eq!(fallback_widths.lock().unwrap().as_slice(), &[638]);
    assert_eq!(
        marked_document.text,
        "<PAGE 1>Primary text is complete and readable for this page.<PAGE 2>Fallback text recovers the unreadable narrow page."
    );

    #[cfg(feature = "layout-detection")]
    {
        crate::extractors::pdf::layout_runner::watch_ocr_layout_runs_for(&pdf);
        primary_widths.lock().unwrap().clear();
        fallback_widths.lock().unwrap().clear();
        let layout_config = ExtractionConfig {
            ocr: Some(OcrConfig::default()),
            layout: Some(Default::default()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        let layout_images = vec![
            std::sync::Arc::new(image::RgbImage::new(1275, 1650)),
            std::sync::Arc::new(image::RgbImage::new(638, 1650)),
        ];
        let layout_detections = layout_images
            .iter()
            .map(|image| crate::layout::DetectionResult {
                page_width: image.width(),
                page_height: image.height(),
                detections: Vec::new(),
                deformation: None,
            })
            .collect();
        let layout_document = super::super::super::super::run_ocr_with_layout(
            &bytes::Bytes::copy_from_slice(&pdf),
            &layout_config,
            None,
            None,
            Some(layout_images),
            Some(layout_detections),
            None,
        )
        .await
        .unwrap();
        assert_eq!(crate::extractors::pdf::layout_runner::ocr_layout_run_count(), 0);
        assert_eq!(
            layout_document.text,
            "Primary text is complete and readable for this page.\n\nFallback text recovers the unreadable narrow page."
        );
    }

    primary_widths.lock().unwrap().clear();
    fallback_widths.lock().unwrap().clear();
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let cancelled_config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..config
    }
    .with_plugin_set(plugins.clone());
    let cancelled = super::super::super::super::run_ocr_with_layout(
        &bytes::Bytes::copy_from_slice(&pdf),
        &cancelled_config,
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await;
    assert!(matches!(
        cancelled.map_err(crate::XbergError::from),
        Err(crate::XbergError::Cancelled)
    ));
    assert!(primary_widths.lock().unwrap().is_empty());
    assert!(fallback_widths.lock().unwrap().is_empty());
}

#[cfg(all(paddle_ocr, feature = "ocr"))]
#[tokio::test]
async fn full_document_per_page_pipeline_errors_when_every_stage_fails() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::sync::Arc;

    struct FailingBackend(&'static str);

    #[async_trait::async_trait]
    impl OcrBackend for FailingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
            Err(crate::XbergError::Plugin {
                message: format!("{} full-document failure", self.0),
                plugin_name: self.0.to_string(),
            })
        }
    }

    impl Plugin for FailingBackend {
        fn name(&self) -> &str {
            self.0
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

    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    plugins
        .register_ocr_backend(Arc::new(FailingBackend("tesseract")))
        .unwrap();
    plugins
        .register_ocr_backend(Arc::new(FailingBackend("paddleocr")))
        .unwrap();

    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (306.0, 792.0));
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig::default()),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = super::super::super::super::run_ocr_with_layout(
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await;
    let error = match result {
        Err(error) => error,
        Ok(_) => panic!("full-document OCR must fail when every page exhausts every pipeline stage"),
    };

    assert!(error.to_string().contains("full-document failure"));
}

#[cfg(all(paddle_ocr, feature = "ocr"))]
#[tokio::test]
async fn full_document_per_page_pipeline_preserves_structured_partial_failure() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use std::sync::Arc;

    struct FailSquarePageBackend(&'static str);

    #[async_trait::async_trait]
    impl OcrBackend for FailSquarePageBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, data: &[u8], _: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
            let image = image::load_from_memory(data).map_err(|error| crate::XbergError::Ocr {
                message: format!("test backend could not decode page: {error}"),
                source: None,
            })?;
            if image.width() == image.height() {
                return Err(crate::XbergError::Plugin {
                    message: format!("{} partial failure", self.0),
                    plugin_name: self.0.to_string(),
                });
            }
            Ok(crate::types::ExtractedDocument {
                content: "Successful OCR text with enough readable words for the primary page.".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for FailSquarePageBackend {
        fn name(&self) -> &str {
            self.0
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

    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    plugins
        .register_ocr_backend(Arc::new(FailSquarePageBackend("tesseract")))
        .unwrap();
    plugins
        .register_ocr_backend(Arc::new(FailSquarePageBackend("paddleocr")))
        .unwrap();

    let pdf = build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (504.0, 504.0));
    let result = super::super::super::super::run_ocr_with_layout(
        &bytes::Bytes::copy_from_slice(&pdf),
        &ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            ocr: Some(OcrConfig::default()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone()),
        None,
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
        #[cfg(feature = "layout-detection")]
        None,
    )
    .await
    .expect("one successful page must preserve the partial full-document result");
    let document = result
        .document
        .expect("structured OCR failures require an internal document");

    assert_eq!(
        document.ocr_page_failures,
        vec![crate::types::OcrPageFailure {
            page: 2,
            error: "Parsing error: All OCR pipeline backends failed (tesseract: OCR error: OCR failed on all 1 page(s) and no text could be recovered from the pages' embedded images; first failure: Plugin error in 'tesseract': tesseract partial failure; paddle-ocr: OCR error: OCR failed on all 1 page(s) and no text could be recovered from the pages' embedded images; first failure: Plugin error in 'paddleocr': paddleocr partial failure)"
                .to_string(),
            recovered: false,
        }]
    );
}

/// Regression test (review follow-up to #1341): the nested `run_ocr_pipeline`
/// call for a single page assembles its aggregate text as if that lone image
/// were page 1 of the document, so a configured page marker is stamped "PAGE 1"
/// regardless of which real page is being OCR'd. When only a LATER page (page 2
/// here) is routed through the pipeline route, the merged output must carry the
/// raw backend text with no leaked "PAGE 1" marker from the nested call.
#[cfg(pdf_ocr)]
#[tokio::test]
async fn mixed_ocr_later_page_pipeline_route_does_not_leak_page_one_marker() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, PageConfig};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    struct FixedTextBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FixedTextBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "OCR PAGE TWO CONTENT".to_string(),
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

    impl Plugin for FixedTextBackend {
        fn name(&self) -> &str {
            "later-page-marker-test-backend"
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FixedTextBackend)]);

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
            // An explicit pipeline (rather than `vlm_fallback`) so the test can
            // name its own mock backend instead of the hardcoded "vlm" name.
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: "later-page-marker-test-backend".to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: crate::core::config::OcrQualityThresholds::default(),
            }),
            ..Default::default()
        }),
        pages: Some(PageConfig {
            insert_page_markers: true,
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .unwrap();
    let merged = result.text;

    assert!(
        merged.contains("OCR PAGE TWO CONTENT"),
        "merged output must contain the OCR'd page 2 text: {merged:?}"
    );
    assert!(
        !merged.contains("PAGE 1"),
        "merged output must not leak a page-1 marker from the nested single-image pipeline call: {merged:?}"
    );
    assert!(
        merged.contains(page1_text),
        "page 1's native text must be untouched: {merged:?}"
    );
}

#[cfg(pdf_ocr)]
mod whole_pipeline_discard {
    use super::*;
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::{Arc, Mutex};

    struct ReadStage {
        name: &'static str,
        text: Option<&'static str>,
        narrow_text: Option<&'static str>,
        reads: Arc<Mutex<Vec<&'static str>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for ReadStage {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }

        fn supports_language(&self, _: &str) -> bool {
            true
        }

        async fn process_image(&self, image: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.reads.lock().unwrap().push(self.name);
            let text = if let Some(text) = self.narrow_text
                && image::load_from_memory(image).unwrap().width() < 900
            {
                Some(text)
            } else {
                self.text
            };
            let text = text.ok_or_else(|| crate::XbergError::Ocr {
                message: "test fallback produced no read".to_string(),
                source: None,
            })?;
            Ok(ExtractedDocument {
                content: text.to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for ReadStage {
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

    #[test]
    fn whole_pdf_pipeline_only_keeps_the_winning_stages_noise_discard() {
        crate::extractors::pdf::ocr::run_on_ocr_test_stack(16 * 1024 * 1024, check_whole_pdf_pipeline_selected_discard);
    }

    async fn check_whole_pdf_pipeline_selected_discard() {
        const NOISE: &str = "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z A B C D";
        const CLEAN: &str = "These readable paragraphs explain the planned meeting and confirm the revised schedule.";
        const PDF: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/ocr/scanned_hello.pdf"
        ));
        let pdf = bytes::Bytes::from_static(PDF);
        for (stages, expected_reads, expected_text, discarded_pages) in [
            (
                &["noise-stage", "clean-stage"][..],
                &["noise-stage", "clean-stage"][..],
                CLEAN,
                &[][..],
            ),
            (&["noise-stage"][..], &["noise-stage"][..], "", &[1][..]),
            // A blank result retries the embedded scan once, without an intentional discard. ~keep
            (&["blank-stage"][..], &["blank-stage", "blank-stage"][..], "", &[][..]),
        ] {
            let reads = Arc::new(Mutex::new(Vec::new()));
            let backends = [("noise-stage", NOISE), ("clean-stage", CLEAN), ("blank-stage", "")].map(|(name, text)| {
                Arc::new(ReadStage {
                    name,
                    text: Some(text),
                    narrow_text: None,
                    reads: Arc::clone(&reads),
                }) as Arc<dyn OcrBackend>
            });
            let plugins = crate::plugins::set::PluginSet::with_ocr_backends(backends);
            let pipeline = OcrPipelineConfig {
                stages: stages
                    .iter()
                    .enumerate()
                    .map(|(index, name)| OcrPipelineStage {
                        backend: name.to_string(),
                        priority: 100 - index as u32,
                        language: None,
                        preprocessing: None,
                        tesseract_config: None,
                        paddle_ocr_settings: None,
                        vlm_config: None,
                        backend_options: None,
                    })
                    .collect(),
                quality_thresholds: OcrQualityThresholds {
                    discard_suspected_ocr_noise: true,
                    prune_symbol_noise_lines: false,
                    pipeline_min_quality: 0.5,
                    ..Default::default()
                },
            };
            let ocr = OcrConfig {
                pipeline: Some(pipeline.clone()),
                ..Default::default()
            };
            let config = ExtractionConfig {
                use_cache: false,
                ocr: Some(ocr.clone()),
                ..Default::default()
            }
            .with_plugin_set(plugins);
            let read = crate::extractors::pdf::run_whole_document_ocr_pipeline(
                &pdf,
                &config,
                None,
                &ocr,
                &pipeline,
                None,
                #[cfg(feature = "layout-detection")]
                None,
                ((None, None), None, Vec::new()),
            )
            .await
            .expect("an explicit pipeline returns its selected stage");
            assert_eq!(reads.lock().unwrap().as_slice(), expected_reads);
            assert_eq!(read.page_texts.len(), 1);
            assert_eq!(read.page_texts[0].trim(), expected_text);
            assert_eq!(read.discard.pages.as_slice(), discarded_pages);
            assert!(!read.discard.visible_native_page);
        }
    }

    #[cfg(paddle_ocr)]
    #[tokio::test]
    async fn synthesized_whole_pdf_pipeline_preserves_discard_and_blank_as_distinct_pages() {
        const NOISE: &str = "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z A B C D";
        let reads = Arc::new(Mutex::new(Vec::new()));
        let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
        for name in [
            crate::plugins::registry::TESSERACT,
            crate::plugins::registry::PADDLE_OCR,
        ] {
            plugins
                .register_ocr_backend(Arc::new(ReadStage {
                    name,
                    text: Some(""),
                    narrow_text: Some(NOISE),
                    reads: Arc::clone(&reads),
                }))
                .unwrap();
        }
        let config = ExtractionConfig {
            ocr_mode: crate::OcrMode::Force,
            use_cache: false,
            ocr: Some(OcrConfig {
                quality_thresholds: Some(OcrQualityThresholds {
                    discard_suspected_ocr_noise: true,
                    prune_symbol_noise_lines: false,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(plugins);
        let pdf = bytes::Bytes::from(build_minimal_two_page_pdf_with_sizes((612.0, 792.0), (306.0, 792.0)));
        let read = crate::extractors::pdf::run_ocr_with_layout(
            &pdf,
            &config,
            None,
            None,
            #[cfg(feature = "layout-detection")]
            None,
            #[cfg(feature = "layout-detection")]
            None,
            #[cfg(feature = "layout-detection")]
            None,
        )
        .await
        .expect("the synthesized pipeline returns one decision per page");

        let mut calls = reads.lock().unwrap().clone();
        calls.sort_unstable();
        assert_eq!(
            calls,
            [
                crate::plugins::registry::PADDLE_OCR,
                crate::plugins::registry::PADDLE_OCR,
                crate::plugins::registry::TESSERACT,
                crate::plugins::registry::TESSERACT,
            ]
        );
        assert_eq!(read.page_texts, ["", ""]);
        assert_eq!(read.discard.pages, [2]);
        assert!(!read.discard.visible_native_page);
    }

    #[cfg(all(paddle_ocr, ocr_native, feature = "bundle-tessdata-eng"))]
    #[tokio::test]
    async fn synthesized_builtin_discard_requires_same_page_visible_native_proof() {
        const PAINTED: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pdf/discarded-noise-2312/photo-title.pdf"
        ));
        const COVERED: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/pdf/discarded-noise-2312/same-colour-title.pdf"
        ));
        let models = tempfile::tempdir().unwrap();
        std::fs::write(
            models.path().join("eng.traineddata"),
            xberg_tesseract::bundled_eng_traineddata().expect("bundled English model"),
        )
        .unwrap();
        let reads = Arc::new(Mutex::new(Vec::new()));
        let plugins = crate::plugins::set::PluginSet::new().unwrap();
        plugins
            .replace_ocr_backend(Arc::new(ReadStage {
                name: crate::plugins::registry::PADDLE_OCR,
                text: None,
                narrow_text: None,
                reads: Arc::clone(&reads),
            }))
            .unwrap();
        let config = ExtractionConfig {
            use_cache: false,
            ocr: Some(OcrConfig {
                tessdata_path: Some(models.path().to_path_buf()),
                quality_thresholds: Some(OcrQualityThresholds {
                    discard_suspected_ocr_noise: true,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }
        .with_plugin_set(Arc::new(plugins));
        let mut visibility = Vec::new();
        for (pdf, visible) in [(PAINTED, true), (COVERED, false)] {
            if std::env::var_os("XBERG_PROOF_5989_DISCARD").is_some() {
                eprintln!("proof5989 case expected_visible={visible}");
                let pdf = bytes::Bytes::from_static(pdf);
                let (doc, count, _) = crate::extractors::pdf::ocr::rendering::open_pdf_for_page_ocr_limited(
                    &pdf,
                    &crate::extractors::pdf::pdf_reopen(&config),
                )
                .expect("reopen the exact fixture for independent native contrast");
                assert_eq!(count, 1);
                let limit = crate::extractors::pdf::ocr::hidden_layer::preview_byte_limit(&config);
                let contrast =
                    crate::extractors::pdf::ocr::hidden_layer::has_visible_native_line(&doc, "SECTION TITLE", limit);
                eprintln!("proof5989 independent_contrast={contrast}");
            }
            let hints = crate::extractors::pdf::ocr::PageOcrHints {
                native_page_layers: Some(Arc::new(ahash::AHashMap::from([(1, "SECTION TITLE".to_owned())]))),
                ..Default::default()
            };
            let read = crate::extractors::pdf::run_ocr_with_layout(
                &bytes::Bytes::from_static(pdf),
                &config,
                None,
                Some(hints),
                #[cfg(feature = "layout-detection")]
                None,
                #[cfg(feature = "layout-detection")]
                None,
                #[cfg(feature = "layout-detection")]
                None,
            )
            .await
            .expect("the builtin stage still owns the discarded read");
            assert_eq!(read.discard.pages, [1]);
            visibility.push(read.discard.visible_native_page);
        }
        assert_eq!(visibility, [true, false]);
    }
}

#[cfg(pdf_ocr)]
#[tokio::test]
async fn mixed_pipeline_later_page_warning_uses_document_page_number() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::Arc;

    struct LowQualityBackend;

    #[async_trait::async_trait]
    impl OcrBackend for LowQualityBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z A B C D".to_string(),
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

    impl Plugin for LowQualityBackend {
        fn name(&self) -> &str {
            "below-threshold-warning-test-backend"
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(LowQualityBackend)]);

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
                    backend: "below-threshold-warning-test-backend".to_string(),
                    priority: 100,
                    language: None,
                    preprocessing: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    discard_suspected_ocr_noise: true,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .unwrap();
    let warnings = result.warnings;

    assert_eq!(
        result.text, native_text,
        "destructive opt-in must not replace native text with noise"
    );
    let noise_warnings = warnings
        .iter()
        .filter(|warning| warning.message.contains("suspected OCR recognition noise"))
        .collect::<Vec<_>>();
    assert_eq!(
        noise_warnings.len(),
        1,
        "pipeline noise warning must propagate exactly once"
    );
    assert!(noise_warnings[0].message.contains("discarded"));
    assert!(
        noise_warnings[0].message.contains("Page 2"),
        "warning must name the detached image's document page: {noise_warnings:?}"
    );
    assert!(
        !noise_warnings[0].message.contains("Page 1"),
        "warning must not report the detached image as local page 1: {noise_warnings:?}"
    );
}

#[cfg(feature = "ocr")]
#[tokio::test]
async fn mixed_direct_route_retains_overlapping_noise_signals_with_one_warning() {
    use crate::core::config::{OcrConfig, OcrQualityThresholds};
    use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, Metadata, PageBoundary};
    use std::sync::Arc;

    const BACKEND_NAME: &str = "mixed-noise-diagnostic-test-backend";
    const SUSPECTED_NOISE: &str = "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z A B C D";

    struct NoiseDiagnosticBackend;

    #[async_trait::async_trait]
    impl OcrBackend for NoiseDiagnosticBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let mut metadata = Metadata::default();
            metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(18.0));
            metadata.additional.insert(
                crate::ocr_metadata_keys::OCR_TESSERACT_DICT_INVALID_WORD_RATIO_METADATA_KEY.into(),
                serde_json::json!(0.9),
            );
            Ok(ExtractedDocument {
                content: SUSPECTED_NOISE.to_string(),
                metadata,
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
                ..Default::default()
            }
        }
    }

    impl Plugin for NoiseDiagnosticBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(NoiseDiagnosticBackend)]);
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let native_text = "native text";
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: native_text.len(),
        page_number: 1,
    }];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            quality_thresholds: Some(OcrQualityThresholds {
                max_ocr_output_dict_invalid_word_ratio: 0.5,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let images = [image::DynamicImage::new_rgb8(100, 100)];
    let full_result = extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await
    .unwrap();
    let result = extract_mixed_ocr_native(
        native_text,
        &boundaries,
        &[1],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .unwrap();

    assert_eq!(full_result.0, SUSPECTED_NOISE);
    assert_eq!(full_result.6, [SUSPECTED_NOISE]);
    let full_warnings = full_result
        .4
        .as_ref()
        .expect("diagnostic warning must attach to the full OCR document")
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains("suspected OCR recognition noise"))
        .collect::<Vec<_>>();
    assert_eq!(full_warnings.len(), 1, "full OCR must report overlapping signals once");
    let with_layer = format!("{native_text}\n\n{SUSPECTED_NOISE}");
    assert_eq!(result.text, with_layer);
    assert_eq!(
        result.results_map.get(&1).map(String::as_str),
        Some(with_layer.as_str())
    );
    let warnings = result
        .warnings
        .iter()
        .filter(|warning| warning.message.contains("suspected OCR recognition noise"))
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1, "overlapping signals must produce one warning");
    for reason in ["mean confidence", "1-2 characters", "dictionary-invalid", "retained"] {
        assert!(
            full_warnings[0].message.contains(reason),
            "full OCR warning omitted {reason}: {full_warnings:?}"
        );
        assert!(
            warnings[0].message.contains(reason),
            "warning omitted {reason}: {warnings:?}"
        );
    }
}

/// The recognition-noise verdict computed inside `accept_or_reject_ocr_page` used to be
/// discarded one frame before `run_ocr_pipeline_for_page`'s accept/reject decision --
/// `extract_with_ocr_for_page` returned only a warning string, never the numbers that
/// justified it. This proves the numeric verdict now survives the whole call: a page whose
/// fragmented-word ratio crosses `max_ocr_output_fragmented_word_ratio` surfaces
/// `fragmented_noise: true` and the exact ratio in the function's return, with the other
/// two independent signals (`low_confidence`, `dictionary_noise`) correctly reported as
/// not having fired.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn extract_with_ocr_for_page_surfaces_recognition_noise_verdict() {
    use crate::core::config::{OcrConfig, OcrQualityThresholds};
    use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "fragmented-noise-verdict-test-backend";
    // 30 single-letter tokens: every scorable word is <=2 chars, so `fragmented_word_ratio`
    // is exactly 1.0 -- well past the default 0.35 threshold -- and `word_count` (30)
    // clears the default `min_words_for_ocr_output_check` (20). ~keep
    const FRAGMENTED_CONTENT: &str = "A B C D E F G H I J K L M N O P Q R S T U V W X Y Z A B C D";

    struct FragmentedNoiseBackend;

    #[async_trait::async_trait]
    impl OcrBackend for FragmentedNoiseBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument {
                content: FRAGMENTED_CONTENT.to_string(),
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: ConfidenceSemantics::Uncalibrated,
                ..Default::default()
            }
        }
    }

    impl Plugin for FragmentedNoiseBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(FragmentedNoiseBackend)]);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            quality_thresholds: Some(OcrQualityThresholds::default()),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let images = [image::DynamicImage::new_rgb8(100, 100)];
    let result = extract_with_ocr_for_page(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
        0,
        false,
        None,
        None,
        0,
        None,
    )
    .await
    .unwrap();

    let verdicts = result.12;
    assert_eq!(
        verdicts.len(),
        1,
        "exactly one page ran OCR and should have produced one verdict: {verdicts:?}"
    );
    let verdict = &verdicts[0];
    assert!(
        verdict.fragmented_noise,
        "fragmented-word ratio must have crossed the threshold: {verdict:?}"
    );
    assert_eq!(
        verdict.fragmented_word_ratio, 1.0,
        "every scorable word is <=2 chars, so the ratio must be exactly 1.0"
    );
    assert_eq!(verdict.word_count, 30);
    assert!(
        !verdict.low_confidence,
        "backend reports no calibrated confidence, so this signal must not fire"
    );
    assert!(
        !verdict.dictionary_noise,
        "backend reports no dictionary-invalid ratio, so this signal must not fire"
    );
}

/// #1575: a rendered PDF page's own OCR backend warnings (e.g. Tesseract's
/// dictionary-filter removal notice) and its `additional` metadata (psm, language) reached
/// the caller for a standalone image (`extractors::image`, which assigns the whole OCR
/// result's metadata onto the document) but were silently dropped for the same page
/// rendered from a PDF: `extract_with_ocr_for_page` read `mean_text_conf` and a word count
/// off `ocr_result.metadata.additional` and discarded everything else, and never read
/// `ocr_result.processing_warnings` at all. This proves both now survive to the returned
/// document with their exact content, not merely that a vector is non-empty.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn extract_with_ocr_for_page_surfaces_backend_warnings_and_metadata() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, Metadata, ProcessingWarning};
    use std::sync::Arc;

    const BACKEND_NAME: &str = "warning-metadata-passthrough-test-backend";
    const WARNING_MESSAGE: &str = "Tesseract removed 1 OCR line(s) because their dictionary-check ratio exceeded 0.60.";

    struct WarningMetadataBackend;

    #[async_trait::async_trait]
    impl OcrBackend for WarningMetadataBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let mut additional = ahash::AHashMap::new();
            additional.insert(Cow::Borrowed("psm"), serde_json::json!("11"));
            additional.insert(Cow::Borrowed("language"), serde_json::json!("eng"));
            Ok(ExtractedDocument {
                content: "Follow-up actions:".to_string(),
                metadata: Metadata {
                    additional,
                    ..Default::default()
                },
                processing_warnings: vec![ProcessingWarning {
                    source: Cow::Borrowed("tesseract"),
                    message: Cow::Borrowed(WARNING_MESSAGE),
                }],
                ..Default::default()
            })
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                confidence_semantics: ConfidenceSemantics::Uncalibrated,
                ..Default::default()
            }
        }
    }

    impl Plugin for WarningMetadataBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(WarningMetadataBackend)]);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let images = [image::DynamicImage::new_rgb8(100, 100)];
    let result = extract_with_ocr_for_page(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
        0,
        false,
        None,
        None,
        0,
        None,
    )
    .await
    .unwrap();

    let doc = result
        .4
        .expect("a backend warning must force a document into existence");
    assert_eq!(
        doc.processing_warnings.len(),
        1,
        "expected exactly the backend's own warning, got: {:?}",
        doc.processing_warnings
    );
    assert_eq!(doc.processing_warnings[0].source, "tesseract");
    assert_eq!(doc.processing_warnings[0].message, WARNING_MESSAGE);

    assert_eq!(
        doc.metadata.additional.get("psm"),
        Some(&serde_json::json!("11")),
        "psm must reach the caller: {:?}",
        doc.metadata.additional
    );
    assert_eq!(
        doc.metadata.additional.get("language"),
        Some(&serde_json::json!("eng")),
        "language must reach the caller: {:?}",
        doc.metadata.additional
    );
}

/// A sibling test (or a real caller) invoking the public `clear_ocr_backends()` API empties
/// the process-global OCR registry, including the built-in `tesseract` backend. Generated
/// language-binding e2e suites exercise exactly this: a backend-management test calls the
/// equivalent of `clear_ocr_backends()` in the same process as later OCR-dispatch tests, and
/// test order across suites/classes is not pinned, so a later test can see an empty registry.
///
/// `ensure_ocr_backends_initialized` (`plugins::ocr::ensure_ocr_backends_initialized`) exists
/// precisely to heal this -- re-seeding the built-in defaults whenever the registry is
/// missing one -- and is already wired into a handful of call sites (`extract_with_ocr_for_page`,
/// the `ocr_inline_images` path in `extractors::pdf::mod.rs`, `doctor::ocr`). It was never
/// wired into `run_ocr_pipeline_for_page`'s own stage-availability check, which reads the
/// registry directly: a cleared registry made every stage read as unavailable and the pipeline
/// fail immediately with "No available OCR backends", regardless of what any individual stage's
/// own dispatch could otherwise have healed. This proves the pipeline route now self-heals too.
#[cfg(feature = "ocr")]
#[tokio::test]
#[serial_test::serial]
async fn pipeline_recovers_default_backend_after_global_registry_cleared() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};

    crate::plugins::clear_ocr_backends().expect("clearing the global OCR registry must succeed");

    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: "tesseract".to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let images = [image::DynamicImage::new_rgb8(4, 4)];
    let result = run_ocr_pipeline(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;

    if let Err(ref error) = result {
        let message = error.to_string();
        assert!(
            !message.contains("No available OCR backends"),
            "the built-in `tesseract` backend must be re-seeded before pipeline stage \
                 selection runs, even though the global registry was cleared just before this \
                 call: {message}"
        );
    }
}

/// #1444: `run_ocr_pipeline` has no OCR execution loop of its own -- every stage is
/// delegated to `extract_with_ocr`, which already carries the force_ocr image-XObject
/// fallback (#1355, lines ~2593-2630). This proves that delegation actually threads
/// the recovered text and its warning through the pipeline route's return value: a
/// page whose OCR text comes back blank, but whose page carries a real (decodable)
/// image XObject, must be retried against the embedded image bytes and the recovered
/// text must replace the blank result.
#[cfg(pdf_ocr)]
#[tokio::test]
async fn should_recover_blank_pipeline_page_and_warn_when_embedded_image_exists() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "pipeline-blank-recovery-test-backend";
    const RECOVERED_TEXT: &str = "RECOVERED PAGE TEXT";

    // Returns blank text on the first call (the full-page render) and recovered
    // text on every later call (the force_ocr fallback retry over embedded image
    // bytes). The fixture has exactly one page, so the call order is deterministic.
    struct BlankThenRecoverBackend {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for BlankThenRecoverBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let call_number = self.calls.fetch_add(1, Ordering::SeqCst);
            if call_number == 0 {
                Ok(ExtractedDocument::default())
            } else {
                Ok(xobject_test_payload(RECOVERED_TEXT))
            }
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for BlankThenRecoverBackend {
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
    let plugins =
        crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(BlankThenRecoverBackend { calls: calls.clone() })]);

    // Single page, exactly one embedded (DCT/JPEG) image XObject -- verified via
    // `mutool info -I` and already relied on by
    // `test_page_ocr_fallback_image_bytes_recovers_real_image` in
    // `crate::pdf::native::images`.
    let pdf_path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let pdf_bytes = std::fs::read(&pdf_path).expect("failed to read test PDF fixture");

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
        // Accept the first (only) stage unconditionally so the test exercises the
        // fallback recovery in isolation, not the best-effort selection branch.
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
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

    let (text, tables, _, doc, usage, _, _, formulas, preprocessing, _) = result.expect("pipeline run must succeed");
    assert_eq!(
        text, RECOVERED_TEXT,
        "recovered fallback text must replace the blank OCR result in the pipeline route"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "expected exactly one full-page OCR call and one fallback OCR call"
    );
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0].model, "recovery-model");
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].page_number, 1);
    assert_eq!(formulas.len(), 1);
    assert_eq!(formulas[0].page, Some(1));
    assert_eq!(preprocessing[&1].target_dpi, 321);

    let warnings = doc
        .expect("the fallback warning must produce an internal document")
        .processing_warnings;
    assert_eq!(
        warnings.len(),
        1,
        "expected exactly one processing warning, got: {warnings:?}"
    );
    assert_eq!(warnings[0].source.as_ref(), "ocr");
    assert_eq!(
        warnings[0].message.as_ref(),
        // GH#1826: these fixtures' pages rasterize perfectly -- the embedded image draws, and
        // only the stub backend's OCR output is empty. The old wording blamed the rasterizer
        // for every retry, so both of these tests encoded the misleading message the issue
        // reports rather than the cause that was measured. ~keep
        "Page 1 contains 1 image XObject(s) but OCR returned no usable text; OCR was retried \
             on the embedded image bytes."
    );
}

/// #1444: a blank OCR result on a page with no embedded image XObjects has nothing
/// to recover from. The pipeline route must not fabricate content and must not emit
/// the force_ocr fallback warning -- `page_ocr_fallback_image_bytes` degrades to an
/// empty vec, and the reference implementation's `if !fallback_images.is_empty()`
/// guard is a no-op in that case.
#[cfg(pdf_ocr)]
#[tokio::test]
async fn should_not_warn_or_fabricate_content_when_blank_pipeline_page_has_no_embedded_images() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "pipeline-no-image-blank-test-backend";

    struct AlwaysBlankBackend;

    #[async_trait::async_trait]
    impl OcrBackend for AlwaysBlankBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for AlwaysBlankBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(AlwaysBlankBackend)]);

    // No content stream, no resources, no image XObjects.
    let pdf_bytes = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);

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
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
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

    let (text, _, _, doc, _, _, _, _, _, _) = result.expect("pipeline run must succeed");
    assert_eq!(text, "", "a page with no recoverable images must not fabricate content");
    assert!(
        doc.is_none(),
        "a page with no recoverable images must not produce an internal document, got: {doc:?}"
    );
}

/// #1444: the force_ocr fallback warning is deliberately unconditional on recovery
/// succeeding (reference implementation, ocr.rs ~2618-2630) -- it fires whenever the
/// page had image XObjects worth retrying, even if the retry also comes back blank.
/// The defining property of the original bug is silence, so the warning is the part
/// that must never be skipped, independent of whether any text was recovered.
#[cfg(pdf_ocr)]
#[tokio::test]
async fn should_warn_when_pipeline_fallback_ocr_recovers_nothing() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "pipeline-unrecoverable-blank-test-backend";

    struct AlwaysBlankBackend;

    #[async_trait::async_trait]
    impl OcrBackend for AlwaysBlankBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            Ok(ExtractedDocument::default())
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
        }
    }

    impl Plugin for AlwaysBlankBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(AlwaysBlankBackend)]);

    let pdf_path = test_documents_dir().join("pdf/embedded_images_tables.pdf");
    let pdf_bytes = std::fs::read(&pdf_path).expect("failed to read test PDF fixture");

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
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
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

    let (text, _, _, doc, _, _, _, _, _, _) = result.expect("pipeline run must succeed");
    assert_eq!(
        text, "",
        "an unrecovered blank page must not fabricate content even though the warning fires"
    );

    let warnings = doc
        .expect("the fallback warning must produce an internal document even with no recovered text")
        .processing_warnings;
    assert_eq!(
        warnings.len(),
        1,
        "expected exactly one processing warning, got: {warnings:?}"
    );
    assert_eq!(warnings[0].source.as_ref(), "ocr");
    assert_eq!(
        warnings[0].message.as_ref(),
        // GH#1826: these fixtures' pages rasterize perfectly -- the embedded image draws, and
        // only the stub backend's OCR output is empty. The old wording blamed the rasterizer
        // for every retry, so both of these tests encoded the misleading message the issue
        // reports rather than the cause that was measured. ~keep
        "Page 1 contains 1 image XObject(s) but OCR returned no usable text; OCR was retried \
             on the embedded image bytes."
    );
}

/// #4190: the finish step assembles the document from every OCR page, in page order, when the
/// caller defers the document-global heuristic (the skip-heuristic route, which the
/// layout-ordered route shares). A call that drops a page or reads the pages reversed changes
/// the text.
#[cfg(feature = "ocr")]
#[tokio::test]
async fn skip_heuristic_assembly_keeps_every_page_in_page_order() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Arc;

    const BACKEND_NAME: &str = "skip-heuristic-page-order-test-backend";
    const FIRST_PAGE: &str = "The committee met on Tuesday to review the annual budget for the library.";
    const SECOND_PAGE: &str = "The treasurer will publish the final figures for the roof repair next month.";
    const FIRST_PAGE_WIDTH_PX: u32 = 100;
    const SECOND_PAGE_WIDTH_PX: u32 = 120;

    struct PageByWidthBackend;

    #[async_trait::async_trait]
    impl OcrBackend for PageByWidthBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, image_bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let width = image::load_from_memory(image_bytes)
                .expect("the page image decodes")
                .width();
            let content = if width == FIRST_PAGE_WIDTH_PX {
                FIRST_PAGE
            } else {
                SECOND_PAGE
            };
            Ok(ExtractedDocument {
                content: content.to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for PageByWidthBackend {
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

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(PageByWidthBackend)]);
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());
    let images = [
        image::DynamicImage::new_rgb8(FIRST_PAGE_WIDTH_PX, 100),
        image::DynamicImage::new_rgb8(SECOND_PAGE_WIDTH_PX, 100),
    ];
    let result = extract_with_ocr_for_page(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
        0,
        true,
        None,
        None,
        0,
        None,
    )
    .await;

    let document = result
        .unwrap()
        .4
        .expect("the skip-heuristic route assembles a document");
    let text = crate::rendering::render_plain(&document);
    assert_eq!(text.trim(), format!("{FIRST_PAGE}\n\n\n{SECOND_PAGE}"));
}
