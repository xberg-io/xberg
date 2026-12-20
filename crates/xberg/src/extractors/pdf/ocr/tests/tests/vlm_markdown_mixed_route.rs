use super::{
    VLM_NO_CONTENT_ERROR, build_minimal_two_page_pdf, full_page_jpeg_fixture_bytes, is_embedded_jpeg,
    native_two_page_document, pdf_config_with_disabled_page_margins, single_xobject_fixture_bytes,
    two_page_pdf_one_page_has_embedded_image,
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
    let (_, replacements, pages, ..) = extract_mixed_ocr_native(
        native,
        &bounds,
        &[2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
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
        ocr_mode: crate::OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "vlm".into(),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };
    let (output, _) = extract_with_ocr_with_page_hints_and_evidence(
        Some(&bytes::Bytes::copy_from_slice(&pdf)),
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
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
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
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                document_processing: false,
                ..Default::default()
            }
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

    crate::plugins::unregister_ocr_backend(BACKEND_NAME).unwrap();

    let (_, _, _, doc, _, _, _, _, _, _) = result.expect("the pipeline-level recovery must try the embedded image");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "expected one page-raster call, one in-stage fallback call, and one pipeline-level recovery call"
    );
    assert_recovered_markdown_page(&doc.expect("the recovered page must produce a document"));
}

/// A backend whose first read of a page is blank enough to start the embedded-image retry and
/// carries a page document, and whose retry read is whatever `retry` makes.
struct ReadThenRetryBackend {
    name: &'static str,
    first: fn(&[u8]) -> ExtractedDocument,
    retry: fn(&[u8]) -> ExtractedDocument,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

impl Plugin for ReadThenRetryBackend {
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

#[async_trait::async_trait]
impl OcrBackend for ReadThenRetryBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, image: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            Ok((self.first)(image))
        } else {
            Ok((self.retry)(image))
        }
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: false,
            ..Default::default()
        }
    }
}

/// A read of the VLM backend whose Markdown parses into a page document and holds too little text
/// for the page to count as read.
fn vlm_short_markdown_read(image: &[u8]) -> ExtractedDocument {
    crate::llm::vlm_ocr::build_vlm_result("# A".to_string(), None, image, vec!["eng".to_string()], true, None)
        .expect("the canned response parses")
}

/// A public document structure holding one heading, as a plain-text backend that returns its own
/// structure reports it.
fn public_heading_structure(text: &str) -> crate::types::document_structure::DocumentStructure {
    use crate::types::document_structure::{ContentLayer, DocumentNode, NodeContent};

    let mut structure = crate::types::document_structure::DocumentStructure::new();
    structure.push_node(DocumentNode {
        id: String::new(),
        content: NodeContent::Heading {
            level: 1,
            text: text.to_string(),
        },
        parent: None,
        children: Vec::new(),
        content_layer: ContentLayer::Body,
        page: Some(1),
        page_end: None,
        bbox: None,
        annotations: Vec::new(),
        attributes: None,
    });
    structure.finalize_node_types();
    structure
}

/// A read of a plain-text backend that returns a public document structure and a page document
/// beside too little text for the page to count as read.
fn plain_text_structured_read(_: &[u8]) -> ExtractedDocument {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
    builder.push_heading(1, "A", None, None);
    let mut page_document = builder.build();
    page_document.metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::extraction::derive::ADOPTED_OCR_DOCUMENT_KEY),
        serde_json::json!(true),
    );
    ExtractedDocument {
        content: "A".to_string(),
        document: Some(public_heading_structure("A")),
        ocr_internal_document: Some(page_document),
        ..Default::default()
    }
}

/// A flat retry read: text, no document.
fn flat_retry_read(_: &[u8]) -> ExtractedDocument {
    ExtractedDocument {
        content: "Recovered flat retry text.".to_string(),
        ..Default::default()
    }
}

/// A flat retry read with less text than the first read.
fn shorter_flat_retry_read(_: &[u8]) -> ExtractedDocument {
    ExtractedDocument {
        content: "x".to_string(),
        ..Default::default()
    }
}

/// Reads the embedded-image fixture through the batched page route with the backend and returns
/// the Markdown of the result.
async fn batched_route_markdown(backend: ReadThenRetryBackend) -> String {
    let name = backend.name;
    let (text, document) = batched_route_output(name, Arc::new(backend), single_xobject_fixture_bytes()).await;
    document.map_or(text, |document| crate::rendering::render_markdown(&document))
}

/// Reads the PDF through the batched page route with the backend registered under `name` and
/// returns the result's text and page document.
async fn batched_route_output(
    name: &'static str,
    backend: Arc<dyn OcrBackend>,
    pdf_bytes: Vec<u8>,
) -> (String, Option<crate::types::internal::InternalDocument>) {
    use crate::core::config::{OcrPipelineConfig, OcrPipelineStage};

    crate::plugins::register_ocr_backend(backend).unwrap();
    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: name.to_string(),
            priority: 100,
            language: None,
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
            backend: name.to_string(),
            output_format: Some(OutputFormat::Markdown),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        output_format: OutputFormat::Markdown,
        pdf_options: Some(pdf_config_with_disabled_page_margins()),
        ..Default::default()
    };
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
    crate::plugins::unregister_ocr_backend(name).unwrap();
    let (text, _, _, doc, ..) = result.expect("the batched page route must succeed");
    (text, doc)
}

/// The first read of a page has a page document; the embedded-image retry then reads flat text
/// that replaces the page text. The first read's document no longer describes the page, so the
/// page is the flat text and not the first read's heading.
async fn assert_adopted_flat_retry_drops_the_first_read_document(
    name: &'static str,
    first: fn(&[u8]) -> ExtractedDocument,
) {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let markdown = batched_route_markdown(ReadThenRetryBackend {
        name,
        first,
        retry: flat_retry_read,
        calls: calls.clone(),
    })
    .await;
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "expected one page-raster call and one embedded-image retry call"
    );
    assert!(
        markdown.contains("Recovered flat retry text."),
        "the adopted retry text is lost; page: {markdown:?}"
    );
    assert!(
        !markdown.contains("# A"),
        "the replaced read's heading is still on the page: {markdown:?}"
    );
}

/// #3681: an adopted flat retry drops the page document of a VLM Markdown read it replaces.
#[tokio::test]
#[serial_test::serial]
async fn adopted_flat_retry_drops_the_vlm_page_document() {
    assert_adopted_flat_retry_drops_the_first_read_document(
        "flat-retry-after-vlm-document-test-backend",
        vlm_short_markdown_read,
    )
    .await;
}

/// #3681: the same removal runs for a backend that is not the VLM backend.
#[tokio::test]
#[serial_test::serial]
async fn adopted_flat_retry_drops_the_page_document_of_a_plain_text_backend() {
    assert_adopted_flat_retry_drops_the_first_read_document(
        "flat-retry-after-plain-document-test-backend",
        plain_text_structured_read,
    )
    .await;
}

/// Negative control: a flat retry read that holds less text than the first read is not adopted, so
/// the first read keeps its page document.
#[tokio::test]
#[serial_test::serial]
async fn a_flat_retry_that_is_not_adopted_keeps_the_page_document() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let markdown = batched_route_markdown(ReadThenRetryBackend {
        name: "unadopted-flat-retry-test-backend",
        first: vlm_short_markdown_read,
        retry: shorter_flat_retry_read,
        calls: calls.clone(),
    })
    .await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(
        markdown.contains("# A"),
        "the first read lost its page document; page: {markdown:?}"
    );
}

/// The two-page fixture with its pages in the other order: the small blank page first, the page with
/// the embedded image second.
fn swap_pages(pdf: Vec<u8>) -> Vec<u8> {
    let mut document = lopdf::Document::load_mem(&pdf).expect("the fixture parses");
    let mut swapped = 0;
    for object in document.objects.values_mut() {
        if let lopdf::Object::Dictionary(dictionary) = object
            && let Ok(kids) = dictionary.get_mut(b"Kids").and_then(lopdf::Object::as_array_mut)
            && kids.len() == 2
        {
            kids.reverse();
            swapped += 1;
        }
    }
    assert_eq!(swapped, 1, "the fixture has one page tree of two pages");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the swapped fixture saves");
    bytes
}

/// A backend for the two-page fixture: the raster of the small first page reads as a full Markdown
/// page, the raster of the larger second page reads as too little text and carries a page document,
/// and an embedded JPEG retry reads flat text.
struct TwoPageBackend;

impl Plugin for TwoPageBackend {
    fn name(&self) -> &str {
        TWO_PAGE_BACKEND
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

const TWO_PAGE_BACKEND: &str = "flat-retry-two-page-test-backend";

#[async_trait::async_trait]
impl OcrBackend for TwoPageBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, image: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        if is_embedded_jpeg(image) {
            return Ok(flat_retry_read(image));
        }
        // The first page is the 20 point square; its raster is far smaller than the second page's.
        let first_page = image::load_from_memory(image).is_ok_and(|raster| raster.width() * raster.height() < 100_000);
        if first_page {
            crate::llm::vlm_ocr::build_vlm_result(
                "# First page\n\nThe first page holds a full read of its own.".to_string(),
                None,
                image,
                vec!["eng".to_string()],
                true,
                None,
            )
        } else {
            Ok(vlm_short_markdown_read(image))
        }
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: false,
            ..Default::default()
        }
    }
}

/// The adopted flat retry of the second page drops that page's document and no other: the first
/// page, whose document the route holds by then, keeps its heading.
#[tokio::test]
#[serial_test::serial]
async fn adopted_flat_retry_keeps_the_page_document_of_the_other_page() {
    let (text, document) = batched_route_output(
        TWO_PAGE_BACKEND,
        Arc::new(TwoPageBackend),
        swap_pages(two_page_pdf_one_page_has_embedded_image()),
    )
    .await;
    let document = document.expect("the pages produce a document");
    let markdown = crate::rendering::render_markdown(&document);
    assert!(
        markdown.contains("Recovered flat retry text."),
        "the adopted retry text of the second page is lost; text: {text:?}, page: {markdown:?}"
    );
    assert!(
        !markdown.contains("# A"),
        "the replaced read's heading is still on the page: {markdown:?}"
    );
    assert!(
        document.elements.iter().any(|element| {
            element.kind == crate::types::internal::ElementKind::Heading { level: 1 } && element.text == "First page"
        }),
        "the first page lost its page document; page: {markdown:?}"
    );
}
