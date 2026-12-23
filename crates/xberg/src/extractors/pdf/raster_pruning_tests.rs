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
    static RASTERS_AROUND_RELEASE: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

/// How many of `images` are page rasters rather than the placeholder of a pruned page.
pub(super) fn real_rasters(images: Option<&[Arc<image::RgbImage>]>) -> usize {
    let pruned = pruned_raster();
    images.map_or(0, |images| {
        images.iter().filter(|image| !Arc::ptr_eq(image, &pruned)).count()
    })
}

/// Called by the native path once routing is over, with the rasters it held before the release
/// and the ones it still holds.
pub(super) fn record_rasters_after_routing(held_before_release: usize, images: Option<&[Arc<image::RgbImage>]>) {
    RASTERS_AROUND_RELEASE.set(Some((held_before_release, real_rasters(images))));
}

/// A one-page Letter PDF with one line of text.
fn one_page_pdf() -> Vec<u8> {
    letter_pdf("BT /F1 10 Tf 72 720 Td (One line of plain prose on the page.) Tj ET".to_string())
}

/// A one-page Letter PDF holding a ruled table, which the layout model reports as a region a
/// native reader reads, so the page keeps its raster.
fn ruled_table_pdf() -> Vec<u8> {
    let mut content = "BT /F1 14 Tf 72 730 Td (Table 1. Quarterly results by region) Tj ET\n".to_string();
    for row in 0..=8 {
        let y = 700 - row * 30;
        content.push_str(&format!("72 {y} m 540 {y} l S\n"));
    }
    for column in 0..=4 {
        let x = 72 + column * 117;
        content.push_str(&format!("{x} 700 m {x} 460 l S\n"));
    }
    for row in 0..8 {
        for column in 0..4 {
            let (x, y) = (80 + column * 117, 680 - row * 30);
            let value = (row + 1) * 137 + column * 41;
            content.push_str(&format!("BT /F1 11 Tf {x} {y} Td ({value}) Tj ET\n"));
        }
    }
    letter_pdf(content)
}

/// A one-page Letter PDF drawing `content` with Helvetica as `F1`.
fn letter_pdf(content: String) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let font_id = document.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let content_id = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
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
        ocr_mode: crate::OcrMode::Force,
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
            degraded_pages: &[],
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
                degraded_pages: &[],
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
            #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
            probe_layout_inputs: None,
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

/// Extracts a ruled-table page through the markdown layout pass and returns how many page
/// rasters were held before and after the release that follows routing. Loads the RT-DETR layout
/// model.
async fn rasters_around_release(mut config: ExtractionConfig) -> (usize, usize) {
    config.use_layout_for_markdown = true;
    config.ocr_mode = crate::OcrMode::Disabled;
    config.use_cache = false;
    RASTERS_AROUND_RELEASE.set(None);

    PdfExtractor::new()
        .extract_content(&ruled_table_pdf(), "application/pdf", &config)
        .await
        .expect("extraction must succeed");

    RASTERS_AROUND_RELEASE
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
    let (before, after) = rasters_around_release(ExtractionConfig {
        layout: Some(LayoutDetectionConfig::default()),
        ..Default::default()
    })
    .await;

    assert_eq!(before, 1, "the table page's raster must reach the release");
    assert_eq!(after, 0);
}

#[cfg(feature = "liter-llm")]
#[tokio::test]
#[serial_test::serial]
async fn page_rasters_are_kept_after_routing_for_a_region_reader() {
    if std::env::var("XBERG_SKIP_LIVE_HF").ok().as_deref() == Some("1") {
        eprintln!("XBERG_SKIP_LIVE_HF=1, skipping");
        return;
    }
    // Nothing listens on the discard port, so the reader's call for the table region fails and
    // the extraction keeps the native table.
    let (before, after) = rasters_around_release(ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            vlm_regions: Some(Default::default()),
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            vlm_config: Some(crate::core::config::LlmConfig {
                model: "openai/unused".to_string(),
                api_key: Some("unused".to_string()),
                base_url: Some("http://127.0.0.1:9/v1".to_string()),
                max_retries: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    })
    .await;

    assert_eq!((before, after), (1, 1));
}
