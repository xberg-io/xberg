use super::{
    VLM_NO_CONTENT_ERROR, build_minimal_two_page_pdf, full_page_jpeg_fixture_bytes, native_two_page_document,
    pdf_config_with_disabled_page_margins, single_xobject_fixture_bytes,
};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrQualityThresholds, OutputFormat};
use crate::extractors::pdf::ocr::document::merge_structured_ocr_pages_into_internal_document;
use crate::extractors::pdf::ocr::pipeline::{
    extract_mixed_ocr_native, extract_with_ocr_with_page_hints_and_evidence, run_ocr_pipeline,
};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{ExtractedDocument, PageBoundary};
use std::sync::Arc;

const PAGE: &str = "# MINUTES\n\n- [X] done\n- [ ] open\n\n| Item | Vote |\n|---|---|\n| 1 | Approved |\n\nClosing.";

const PAGE_MD: &str =
    "# MINUTES\n\n- [x] done\n- [ ] open\n\n| Item | Vote |\n| --- | --- |\n| 1 | Approved |\n\nClosing.\n";

/// The VLM backend with the model call replaced by a canned response.
struct CannedVlm;

impl Plugin for CannedVlm {
    fn name(&self) -> &str {
        "vlm"
    }
    fn version(&self) -> String {
        "1.0.0".into()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for CannedVlm {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, image: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        crate::llm::vlm_ocr::build_vlm_result(
            PAGE.into(),
            None,
            image,
            vec!["eng".into()],
            matches!(config.output_format, Some(OutputFormat::Markdown)),
            None,
        )
    }
}

struct RestoreBuiltin;

impl Drop for RestoreBuiltin {
    fn drop(&mut self) {
        crate::plugins::unregister_ocr_backend("vlm").expect("remove owned test backend");
        crate::plugins::register_ocr_backend(Arc::new(crate::llm::vlm_ocr::VlmOcrBackend))
            .expect("restore the built-in vlm backend");
    }
}

/// A scanned PDF page read with `ocr.backend = "vlm"` and no pipeline takes the single-backend
/// fast path, which must still parse the response into structure for Markdown output (#3474).
#[tokio::test]
#[serial_test::serial]
async fn single_backend_vlm_page_renders_its_markdown_structure() {
    let _ = crate::plugins::unregister_ocr_backend("vlm");
    crate::plugins::register_ocr_backend(Arc::new(CannedVlm)).unwrap();
    let _restore = RestoreBuiltin;
    let pdf = build_minimal_two_page_pdf(612.0, 792.0);
    let native = "native page one\nnative page two";
    let split = native.find('\n').unwrap();
    let bounds = [
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: split,
        },
        PageBoundary {
            page_number: 2,
            byte_start: split + 1,
            byte_end: native.len(),
        },
    ];
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "vlm".into(),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };
    let (_, replacements, pages, ..) = extract_mixed_ocr_native(native, &bounds, &[2], &pdf, &config, None)
        .await
        .unwrap();
    let mut document = native_two_page_document();
    merge_structured_ocr_pages_into_internal_document(&mut document, &replacements, &pages);
    let rendered = crate::rendering::render_markdown(&document);
    assert_eq!(
        rendered,
        "native page one\n\n# MINUTES\n\n- [x] done\n- [ ] open\n\n| Item | Vote |\n| --- | --- |\n| 1 | Approved |\n\nClosing.\n"
    );
}

/// The whole-document single-backend route (`force_ocr`) hands the backend its config through
/// `pre_page_ocr_config`, which must also tell the VLM backend the output format (#3474).
#[tokio::test]
#[serial_test::serial]
async fn whole_document_vlm_read_renders_its_markdown_structure() {
    let _ = crate::plugins::unregister_ocr_backend("vlm");
    crate::plugins::register_ocr_backend(Arc::new(CannedVlm)).unwrap();
    let _restore = RestoreBuiltin;
    let pdf = build_minimal_two_page_pdf(612.0, 792.0);
    let config = ExtractionConfig {
        force_ocr: true,
        ocr: Some(OcrConfig {
            backend: "vlm".into(),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };
    let (output, _) = extract_with_ocr_with_page_hints_and_evidence(
        Some(&pdf),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
        None,
    )
    .await
    .unwrap();
    let document = output.4.expect("OCR page document");
    assert_eq!(
        crate::rendering::render_markdown(&document),
        format!("{PAGE_MD}\n{PAGE_MD}")
    );
}

/// The Markdown response the recovered-page tests' fake VLM backend reads.
const VLM_RECOVERED_MARKDOWN: &str =
    "# MINUTES\n\n- [X] done\n\n| Item | Vote |\n|---|---|\n| 1 | Approved |\n\nClosing.";

/// A read as the VLM backend returns it with Markdown output: the Markdown parsed into a page
/// document carrying the heading, list, paragraph and table, not flat text.
fn vlm_markdown_read(image: &[u8]) -> ExtractedDocument {
    crate::llm::vlm_ocr::build_vlm_result(
        VLM_RECOVERED_MARKDOWN.to_string(),
        None,
        image,
        vec!["eng".to_string()],
        true,
        None,
    )
    .expect("the canned response parses")
}

/// Asserts a recovered page kept its Markdown structure: one heading, one list item, the closing
/// paragraph once, and the table once.
fn assert_recovered_markdown_page(document: &crate::types::internal::InternalDocument) {
    use crate::types::internal::ElementKind;

    let kinds: Vec<_> = document.elements.iter().map(|element| element.kind).collect();
    assert!(
        kinds.contains(&ElementKind::Heading { level: 1 }),
        "the recovered page lost its heading; elements: {:?}",
        document
            .elements
            .iter()
            .map(|element| (&element.kind, &element.text))
            .collect::<Vec<_>>()
    );
    assert!(
        kinds.iter().any(|kind| matches!(kind, ElementKind::ListItem { .. })),
        "the recovered page lost its list; kinds: {kinds:?}"
    );
    assert!(
        document.elements.iter().any(|element| element.text == "Closing."),
        "the recovered page lost its paragraph"
    );
    assert_eq!(
        document
            .elements
            .iter()
            .filter(|element| element.text == "MINUTES")
            .count(),
        1,
        "the heading text must be inserted once"
    );
    assert_eq!(document.tables.len(), 1, "the table must be inserted once");
}

/// #3579: the batched page route (`pipeline/page_ocr/pages.rs`) adopted the recovered text but not
/// its parsed page document, so a VLM Markdown page kept only its tables. The recovered page
/// document must reach the page builder and keep its headings and lists.
#[tokio::test]
#[serial_test::serial]
async fn batched_page_route_keeps_the_recovered_vlm_markdown_structure() {
    use crate::core::config::{OcrPipelineConfig, OcrPipelineStage};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "batched-vlm-markdown-recovery-test-backend";

    struct BlankThenMarkdownBackend {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for BlankThenMarkdownBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, image: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(ExtractedDocument::default())
            } else {
                Ok(vlm_markdown_read(image))
            }
        }
        fn supports_document_processing(&self) -> bool {
            false
        }
    }

    impl Plugin for BlankThenMarkdownBackend {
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
    crate::plugins::register_ocr_backend(Arc::new(BlankThenMarkdownBackend { calls: calls.clone() })).unwrap();
    let pdf_bytes = single_xobject_fixture_bytes();
    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: BACKEND_NAME.to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            paddle_ocr_config: None,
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
            backend: BACKEND_NAME.to_string(),
            output_format: Some(OutputFormat::Markdown),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };

    let result = run_ocr_pipeline(
        Some(&pdf_bytes),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;

    crate::plugins::unregister_ocr_backend(BACKEND_NAME).unwrap();

    let (_, _, _, doc, _, _, _, _, _, _) = result.expect("the batched page route must succeed");
    assert_recovered_markdown_page(&doc.expect("the recovered page must produce a document"));
}

/// #3579: the multi-page pipeline recovery (`PipelineXObjectRecoveryOutcome`) handed each
/// recovered page on as flat text, so a VLM Markdown page kept only its tables. Its joined parsed
/// page documents must reach the page builder and keep their headings and lists.
#[tokio::test]
#[serial_test::serial]
async fn multi_page_pipeline_recovery_keeps_the_vlm_markdown_structure() {
    use crate::core::config::{OcrPipelineConfig, OcrPipelineStage};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const BACKEND_NAME: &str = "pipeline-vlm-markdown-recovery-test-backend";

    struct FailsTwiceThenMarkdownBackend {
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for FailsTwiceThenMarkdownBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, image: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if call <= 2 {
                return Err(crate::XbergError::Plugin {
                    message: VLM_NO_CONTENT_ERROR.to_string(),
                    plugin_name: "ocr".to_string(),
                });
            }
            Ok(vlm_markdown_read(image))
        }
        fn supports_document_processing(&self) -> bool {
            false
        }
    }

    impl Plugin for FailsTwiceThenMarkdownBackend {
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
    crate::plugins::register_ocr_backend(Arc::new(FailsTwiceThenMarkdownBackend { calls: calls.clone() })).unwrap();
    let pdf_bytes = full_page_jpeg_fixture_bytes();
    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: BACKEND_NAME.to_string(),
            priority: 100,
            language: None,
            tesseract_config: None,
            paddle_ocr_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: Default::default(),
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            output_format: Some(OutputFormat::Markdown),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };

    let result = run_ocr_pipeline(
        Some(&pdf_bytes),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await;

    crate::plugins::unregister_ocr_backend(BACKEND_NAME).unwrap();

    let (_, _, _, doc, _, _, _, _, _, _) = result.expect("the pipeline-level recovery must try the embedded image");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "expected one page-raster call, one in-stage fallback call, and one pipeline-level recovery call"
    );
    assert_recovered_markdown_page(&doc.expect("the recovered page must produce a document"));
}
