//! Which layout page rasters OCR may reuse, and which outlive routing.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use super::PdfExtractor;
use super::layout_runner::{FAILED_RENDER_PLACEHOLDER_SIDE, pruned_raster};
use super::native_routing::{MarkdownLayoutInputs, OcrRouteInputs, OcrRoutingState, route_native_text};
use crate::core::config::layout::LayoutDetectionConfig;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::layout::DetectionResult;
use crate::pdf::layout_gate::{GateReason, PageGateDecision};
use crate::plugins::InternalDocumentExtractor;

thread_local! {
    static RETAINED_AFTER_ROUTING: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Called by the native path once routing is over, with the number of page rasters it still holds.
pub(super) fn record_rasters_after_routing(pages: usize) {
    RETAINED_AFTER_ROUTING.set(Some(pages));
}

/// A one-page Letter PDF with one line of text.
fn one_page_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let text = b"BT /F1 10 Tf 72 720 Td (One line of plain prose on the page.) Tj ET".to_vec();
    let content_id = document.add_object(Stream::new(dictionary! {}, text));
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "Contents" => content_id,
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the PDF fixture must serialize");
    bytes
}

/// Records the pixel size of every image OCR is asked to read.
struct SizeRecordingBackend {
    name: &'static str,
    sizes: Arc<Mutex<Vec<(u32, u32)>>>,
}

impl crate::plugins::Plugin for SizeRecordingBackend {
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
impl crate::plugins::OcrBackend for SizeRecordingBackend {
    fn backend_type(&self) -> crate::plugins::OcrBackendType {
        crate::plugins::OcrBackendType::Custom
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    async fn process_image(
        &self,
        image_bytes: &[u8],
        _config: &OcrConfig,
    ) -> crate::Result<crate::types::ExtractedDocument> {
        let image = image::load_from_memory(image_bytes).expect("OCR input must be an image");
        self.sizes.lock().unwrap().push((image.width(), image.height()));
        Ok(crate::types::ExtractedDocument {
            content: "One line of plain prose on the page.".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        })
    }
}

/// Runs forced OCR routing over the given markdown layout inputs and returns the sizes of the
/// images OCR read.
async fn ocr_input_sizes(
    name: &'static str,
    raster: Arc<image::RgbImage>,
    gate_decisions: Option<&[PageGateDecision]>,
) -> Vec<(u32, u32)> {
    let sizes = Arc::new(Mutex::new(Vec::new()));
    crate::plugins::register_ocr_backend(Arc::new(SizeRecordingBackend {
        name,
        sizes: Arc::clone(&sizes),
    }))
    .expect("the recording backend registers");

    let content = bytes::Bytes::from(one_page_pdf());
    let config = ExtractionConfig {
        force_ocr: true,
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: name.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let detection = DetectionResult::new(raster.width(), raster.height(), Vec::new());
    let mut images = Some(vec![raster]);
    let mut detections = Some(vec![detection]);
    let mut acceleration_override = None;
    let mut rendered_pages = vec![true];
    #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
    let mut native_only = None;
    super::native_routing::withhold_unreusable_layout(
        &config,
        &content,
        gate_decisions,
        None,
        MarkdownLayoutInputs {
            images: &mut images,
            detections: &mut detections,
            acceleration_override: &mut acceleration_override,
            rendered_pages: &mut rendered_pages,
            #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
            native_only: &mut native_only,
        },
    );
    let pdf_metadata = crate::pdf::metadata::PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: Default::default(),
        page_structure: None,
    };
    let mut outlined_ocr_pages = Default::default();
    route_native_text(
        &mut OcrRouteInputs {
            content: &content,
            config: &config,
            path: None,
            layout_pages: None,
            pdf_metadata: &pdf_metadata,
            boundaries: None,
            page_contents: None,
            has_pre_rendered_doc: false,
            outlined_ocr_pages: &mut outlined_ocr_pages,
            layout: MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration_override,
                rendered_pages: &mut rendered_pages,
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
        },
        &mut OcrRoutingState::default(),
        String::new(),
    )
    .await
    .expect("forced OCR must succeed");

    crate::plugins::unregister_ocr_backend(name).expect("the recording backend unregisters");
    sizes.lock().unwrap().clone()
}

/// A raster no page render produces, so OCR reading it means it reused the layout inputs.
const REUSED_SIZE: (u32, u32) = (300, 400);

#[tokio::test]
#[serial_test::serial]
async fn ocr_reuses_the_layout_raster_of_a_page_that_kept_it() {
    let raster = Arc::new(image::RgbImage::new(REUSED_SIZE.0, REUSED_SIZE.1));

    let sizes = ocr_input_sizes("raster-reuse-kept", raster, None).await;

    assert_eq!(sizes, vec![REUSED_SIZE]);
}

#[tokio::test]
#[serial_test::serial]
async fn ocr_renders_its_own_page_when_the_layout_raster_was_pruned() {
    let sizes = ocr_input_sizes("raster-reuse-pruned", pruned_raster(), None).await;

    assert_eq!(sizes.len(), 1, "OCR must read the one page: {sizes:?}");
    assert_ne!(
        sizes[0],
        (FAILED_RENDER_PLACEHOLDER_SIDE, FAILED_RENDER_PLACEHOLDER_SIDE),
        "OCR read the placeholder of a pruned page"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn ocr_renders_its_own_page_when_the_gate_skipped_it() {
    let raster = Arc::new(image::RgbImage::new(REUSED_SIZE.0, REUSED_SIZE.1));
    let skipped = [PageGateDecision {
        run_layout: false,
        reason: GateReason::PlainText,
    }];

    let sizes = ocr_input_sizes("raster-reuse-gated", raster, Some(&skipped)).await;

    assert_eq!(sizes.len(), 1, "OCR must read the one page: {sizes:?}");
    assert_ne!(sizes[0], REUSED_SIZE, "OCR reused layout inputs the gate made unusable");
}

/// Extracts through the markdown layout pass and returns how many page rasters outlived routing.
/// Loads the RT-DETR layout model.
async fn rasters_retained_after_routing(mut config: ExtractionConfig) -> usize {
    config.use_layout_for_markdown = true;
    config.disable_ocr = true;
    config.use_cache = false;
    RETAINED_AFTER_ROUTING.set(None);

    PdfExtractor::new()
        .extract_content(&one_page_pdf(), "application/pdf", &config)
        .await
        .expect("extraction must succeed");

    RETAINED_AFTER_ROUTING
        .get()
        .expect("the native path must reach the end of routing")
}

#[tokio::test]
#[serial_test::serial]
async fn page_rasters_are_released_after_routing_without_a_configured_reader() {
    if std::env::var("XBERG_SKIP_LIVE_HF").ok().as_deref() == Some("1") {
        eprintln!("XBERG_SKIP_LIVE_HF=1, skipping");
        return;
    }
    let retained = rasters_retained_after_routing(ExtractionConfig {
        layout: Some(LayoutDetectionConfig::default()),
        ..Default::default()
    })
    .await;

    assert_eq!(retained, 0);
}

#[cfg(feature = "liter-llm")]
#[tokio::test]
#[serial_test::serial]
async fn page_rasters_are_kept_after_routing_for_a_region_reader() {
    if std::env::var("XBERG_SKIP_LIVE_HF").ok().as_deref() == Some("1") {
        eprintln!("XBERG_SKIP_LIVE_HF=1, skipping");
        return;
    }
    // The page holds one line of prose, so the reader finds no region and calls no model.
    let retained = rasters_retained_after_routing(ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            vlm_regions: Some(Default::default()),
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            vlm_config: Some(crate::core::config::LlmConfig {
                model: "openai/unused".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;

    assert_eq!(retained, 1);
}
