//! The automatic route hands the margin-only pages that keep their native band lines to both OCR reads it
//! starts: the whole-document read and the targeted page read.

use super::*;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::pdf::extraction::OutlinedPages;
use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;

const BACKEND: &str = "band-route-backend";
const PAGE: &[u8] = include_bytes!("../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";
const TWIN: &str = "- Quarterly - Review - 2025 -";

struct RouteBackend;

impl Plugin for RouteBackend {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1.0.0".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for RouteBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        Ok(crate::ExtractedDocument {
            content: format!("{TWIN}\n{BODY}"),
            ..Default::default()
        })
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    }
}

fn metadata() -> PdfExtractionMetadata {
    PdfExtractionMetadata {
        title: None,
        subject: None,
        authors: None,
        keywords: None,
        created_at: None,
        modified_at: None,
        created_by: None,
        pdf_specific: PdfMetadata::default(),
        page_structure: None,
    }
}

fn gate() -> AutoGate {
    AutoGate {
        failing_pages: vec![1],
        fallback: true,
        native_script_pages: Vec::new(),
        total_chars: 0,
        alnum_ws_chars: 0,
        alnum_ws_ratio: 0.0,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        probe_reads: None,
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        picture_candidates: Vec::new(),
    }
}

fn boundaries() -> Vec<crate::types::PageBoundary> {
    vec![crate::types::PageBoundary {
        byte_start: 0,
        byte_end: BAND.len(),
        page_number: 1,
    }]
}

/// Run `read` on a route whose margin-only pages that keep their band are `band_kept`.
macro_rules! on_route {
    ($band_kept:expr, |$route:ident| $read:expr) => {{
        register_ocr_backend(Arc::new(RouteBackend)).unwrap();
        let _guard = BackendGuard;
        let (config, metadata, boundaries) = (config(), metadata(), boundaries());
        let mut outlined = OutlinedPages {
            band_kept: $band_kept.to_vec(),
            ..Default::default()
        };
        #[cfg(feature = "layout-detection")]
        let (mut images, mut detections, mut acceleration, mut rendered) = (None, None, None, Vec::new());
        #[cfg(all(
            feature = "layout-detection",
            any(feature = "formula-recognition", feature = "liter-llm")
        ))]
        let mut native_only: Option<NativeOnlyLayoutInputs> = None;
        #[allow(unused_mut)]
        let mut $route = OcrRouteInputs {
            content: PAGE,
            config: &config,
            path: None,
            layout_pages: None,
            pdf_metadata: &metadata,
            boundaries: Some(&boundaries),
            page_contents: None,
            has_pre_rendered_doc: false,
            outlined_ocr_pages: &mut outlined,
            #[cfg(feature = "layout-detection")]
            layout: super::super::native_routing::MarkdownLayoutInputs {
                images: &mut images,
                detections: &mut detections,
                acceleration_override: &mut acceleration,
                rendered_pages: &mut rendered,
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
        };
        $read
    }};
}

/// The band lines of the page: the header, which the OCR read holds as a heading, and a footnote it lacks.
const BAND: &str = "Quarterly Review 2025\nFootnote words of the page";

async fn targeted_text(band_kept: &[u32]) -> String {
    on_route!(band_kept, |route| {
        let run = run_targeted_pages_ocr(&route, &gate(), BAND, &boundaries(), &[1]).await;
        run.unwrap_or_else(|failed| panic!("the page reads: {failed:?}"))
            .output
            .0
    })
}

/// A custom backend does not run the per-page pipeline, which is the only reader of the hints, so
/// the whole-document read is checked at the hints it hands to that pipeline.
#[test]
fn the_whole_document_hints_list_the_band_pages_the_route_lists() {
    let (config, metadata, boundaries) = (config(), metadata(), boundaries());
    let listed = whole_document_ocr_hints(&metadata, BAND, Some(&boundaries), &config, &[1]).expect("hints");
    assert_eq!(listed.band_kept, vec![1]);
    let layer = listed.native_page_layers.as_ref().and_then(|layers| layers.get(&1));
    assert!(
        layer.is_some_and(|layer| layer.contains("Footnote words of the page")),
        "{layer:?}"
    );
    let unlisted = whole_document_ocr_hints(&metadata, BAND, Some(&boundaries), &config, &[]);
    assert!(unlisted.is_none_or(|hints| hints.band_kept.is_empty()));
}

#[tokio::test]
#[serial_test::serial]
async fn the_targeted_page_read_keeps_the_band_lines_of_the_pages_the_route_lists() {
    let kept = targeted_text(&[1]).await;
    assert!(kept.contains(HEADER), "the native band line is kept: {kept:?}");
    assert_eq!(kept.to_lowercase().matches("quarterly").count(), 1, "{kept:?}");
    let unlisted = targeted_text(&[]).await;
    assert!(!unlisted.contains(HEADER), "{unlisted:?}");
}
