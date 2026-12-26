use super::*;
use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use crate::pdf::native::images::{PageFallbackImage, XObjectRecovery};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};

const PAGE: &str = "# MINUTES\n\n- [X] done\n\n| Item | Vote |\n|---|---|\n| 1 | Approved |\n\nClosing.";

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
    async fn process_image(&self, image: &[u8], config: &OcrConfig) -> crate::Result<crate::types::ExtractedDocument> {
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

/// An embedded image read by the VLM backend into structure keeps its table in the recovery
/// outcome, and the page text outside tables no longer carries the table's rows (#3474).
#[tokio::test]
async fn xobject_recovery_keeps_the_tables_of_a_parsed_vlm_page() {
    let backend: std::sync::Arc<dyn OcrBackend> = std::sync::Arc::new(CannedVlm);
    let fallback = PageFallbackImage {
        bytes: bytes::Bytes::from_static(b"not decoded by the canned backend"),
        format: "png",
        recovery: XObjectRecovery::EmbeddedJpeg,
        paint_order: 0,
        source_dpi: None,
    };
    let ocr_config = OcrConfig {
        output_format: Some(OutputFormat::Markdown),
        ..Default::default()
    };
    let mut budget = crate::extractors::security::SecurityBudget::from_config(&ExtractionConfig::default());
    let outcome = recover_image_xobjects(
        &backend,
        &[fallback],
        0,
        1,
        &ocr_config,
        super::super::pipeline::XObjectRecoveryContext {
            plugins: crate::plugins::set::default_plugin_set(),
            budget: &mut budget,
            blank_raster_warnings: None,
            no_admitted_images: None,
            stored_jpegs: None,
            cancel_token: None,
            use_proven_source_dpi: false,
            proven_read: None,
            emit_progress: false,
        },
    )
    .await
    .expect("xobject recovery");
    assert_eq!(outcome.tables.len(), 1);
    assert_eq!(outcome.tables[0].cells, [["Item", "Vote"], ["1", "Approved"]]);
    assert_eq!(outcome.tables[0].page_number, 1);
    // Flat text: image-XObject recovery keeps a parsed VLM page's tables but not its headings
    // and lists (#3499).
    assert_eq!(outcome.text_outside_tables, "MINUTES\n\n[x] done\n\nClosing.");
}
