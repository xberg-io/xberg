use super::{build_minimal_two_page_pdf, native_two_page_document, pdf_config_with_disabled_page_margins};
use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use crate::extractors::pdf::ocr::document::merge_structured_ocr_pages_into_internal_document;
use crate::extractors::pdf::ocr::pipeline::{extract_mixed_ocr_native, extract_with_ocr_with_page_hints_and_evidence};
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
