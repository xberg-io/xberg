//! The automatic route hands the margin-only pages that keep their native band lines to both OCR reads it
//! starts: the whole-document read and the targeted page read.

use super::*;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::pdf::extraction::OutlinedPages;
use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "band-route-backend";
const PAGE: &[u8] = include_bytes!("../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
static PAGE_BYTES: bytes::Bytes = bytes::Bytes::from_static(PAGE);
const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";
const TWIN: &str = "- Quarterly - Review - 2025 -";

/// The images the stand-in backend has read.
static READS: AtomicUsize = AtomicUsize::new(0);

struct RouteBackend(String);

impl Plugin for RouteBackend {
    fn name(&self) -> &str {
        &self.0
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
        READS.fetch_add(1, Ordering::SeqCst);
        Ok(crate::ExtractedDocument {
            content: format!("{TWIN}\n{BODY}"),
            ..Default::default()
        })
    }
}

/// Runs `future` with a stand-in under the name of the automatic backend, in this task's registry only.
async fn with_automatic_stand_in<F: std::future::Future>(future: F) -> F::Output {
    let automatic = OcrConfig::default().backend;
    crate::plugins::registry::with_test_ocr_backend(Arc::new(RouteBackend(automatic)), future).await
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
        register_ocr_backend(Arc::new(RouteBackend(BACKEND.to_owned()))).unwrap();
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
            content: &PAGE_BYTES,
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
/// the whole-document read is checked at the hints it builds from the route.
#[test]
#[serial_test::serial]
fn the_whole_document_hints_list_the_band_pages_the_route_lists() {
    let listed = on_route!(&[1u32], |route| whole_read_hints(&route, &gate(), BAND)).expect("hints");
    assert_eq!(listed.band_kept, vec![1]);
    let layer = listed.native_page_layers.as_ref().and_then(|layers| layers.get(&1));
    assert!(
        layer.is_some_and(|layer| layer.contains("Footnote words of the page")),
        "{layer:?}"
    );
    let unlisted = on_route!(&[] as &[u32], |route| whole_read_hints(&route, &gate(), BAND));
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

/// A margin-only page that either text check flags keeps the native-script rule at the route's own union of the
/// two lists; a margin-only page that no check flags takes the band rule.
#[test]
#[serial_test::serial]
fn the_route_keeps_the_script_rule_on_a_margin_only_page_that_either_check_flags() {
    let mut flagged = metadata();
    flagged.pdf_specific.fabricated_text_pages = Some(vec![1]);
    flagged.pdf_specific.implausible_text_pages = Some(vec![2]);
    let (band_kept, native_script) = on_route!(&[] as &[u32], |route| {
        route.pdf_metadata = &flagged;
        route.outlined_ocr_pages.margin_only = vec![1, 2, 3];
        let mut decision = ocr::OcrFallbackDecision {
            stats: Default::default(),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback: true,
            failing_pages: vec![1, 2, 3],
            whole_doc_failure: false,
        };
        let mut native_script = vec![1, 2, 3];
        union_flagged_pages(&mut route, &mut decision, &mut native_script, "", &Default::default());
        (route.outlined_ocr_pages.band_kept.clone(), native_script)
    });
    assert_eq!(band_kept, vec![3], "pages 1 and 2 are flagged and keep the script rule");
    assert_eq!(native_script, vec![1, 2]);
}

/// A margin-only page in a native script that the OCR gate fails for more than its size keeps the script
/// rule: fifty repeated Khmer tokens pass the script checks and fail the repetition check, and no text
/// check flags the page. A page that fails on size alone takes the band rule.
#[test]
#[serial_test::serial]
fn the_route_keeps_the_script_rule_on_a_garbled_margin_only_page_in_a_native_script() {
    let garbled = "កា ".repeat(50);
    let short = "សួស្តី ពិភពលោក";
    let text = format!("{garbled}{short}");
    let pages = [
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: garbled.len(),
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: garbled.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (band_kept, native_script) = on_route!(&[] as &[u32], |route| {
        route.boundaries = Some(&pages[..]);
        route.outlined_ocr_pages.margin_only = vec![1, 2];
        let mut decision = ocr::OcrFallbackDecision {
            stats: Default::default(),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback: true,
            failing_pages: vec![1, 2],
            whole_doc_failure: false,
        };
        let mut native_script = vec![1, 2];
        union_flagged_pages(&mut route, &mut decision, &mut native_script, &text, &thresholds);
        (route.outlined_ocr_pages.band_kept.clone(), native_script)
    });
    assert_eq!(band_kept, vec![2], "page 2 fails on size alone and takes the band rule");
    assert_eq!(native_script, vec![1], "the garbled page 1 keeps the script rule");
}

/// Three pages: a garbled page 1 that fails the quality gate, a page 2 that the provenance check flags, and
/// a page 3 that the detector flags as one picture of prose. The full gate takes the first two as well; the
/// prose-picture scope takes the detector's page alone and runs neither the page gate, the flagged-page union
/// nor the script probe.
async fn gate_of_three_pages(scope: GateScope) -> AutoGate {
    let garbled = "កា ".repeat(50);
    let prose = "The committee met on Tuesday to discuss the budget for the coming year and agreed on it.";
    let text = format!("{garbled}{prose}{prose}");
    let (end1, end2) = (garbled.len(), garbled.len() + prose.len());
    let pages = [
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: end1,
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: end1,
            byte_end: end2,
            page_number: 2,
        },
        crate::types::PageBoundary {
            byte_start: end2,
            byte_end: text.len(),
            page_number: 3,
        },
    ];
    let mut flagged = metadata();
    flagged.pdf_specific.page_count = Some(3);
    flagged.pdf_specific.fabricated_text_pages = Some(vec![2]);
    on_route!(&[] as &[u32], |route| {
        route.pdf_metadata = &flagged;
        route.boundaries = Some(&pages[..]);
        route.outlined_ocr_pages.margin_only = vec![3];
        let mut routing = OcrRoutingState::default();
        let independent = independent_gate_decision(&route, &text, scope);
        evaluate_auto_gate(&mut route, &mut routing, &text, scope, independent)
            .await
            .expect("the gate evaluates")
            .1
    })
}

#[tokio::test]
#[serial_test::serial]
async fn the_prose_picture_scope_takes_the_detectors_page_and_no_page_of_the_quality_gate() {
    let full = gate_of_three_pages(GateScope::Full).await;
    let mut failing = full.failing_pages.clone();
    failing.sort_unstable();
    assert_eq!(
        failing,
        vec![1, 2, 3],
        "the full gate takes the garbled, the flagged and the detector page"
    );

    let prose = gate_of_three_pages(GateScope::ProsePictures).await;
    assert_eq!(prose.failing_pages, vec![3], "only the detector's page");
    assert!(
        prose.native_script_pages.is_empty(),
        "no script probe: {:?}",
        prose.native_script_pages
    );
    assert!(prose.probe_reads.is_none());
}

/// A default config has no OCR block, and the text layer holds words, so only the flagged page is read. The
/// read keeps the native band lines of that page. The full gate would fail the thin page and replace it whole.
#[tokio::test]
#[serial_test::serial]
async fn a_default_config_reads_the_flagged_page_and_keeps_its_native_band_lines() {
    let default_config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let (text, _) = with_automatic_stand_in(async {
        on_route!(&[] as &[u32], |route| {
            route.config = &default_config;
            route.outlined_ocr_pages.margin_only = vec![1];
            let mut routing = OcrRoutingState::default();
            super::super::native_routing::route_native_text(&mut route, &mut routing, BAND.to_owned())
                .await
                .expect("the route reads the flagged page")
        })
    })
    .await;
    assert!(text.contains(HEADER), "the native band line is kept: {text:?}");
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 1, "{text:?}");
}

/// A page flagged with painted body text (not margin text only) is read under a default config too.
#[tokio::test]
#[serial_test::serial]
async fn a_default_config_reads_a_flagged_page_that_holds_body_text() {
    let default_config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    READS.store(0, Ordering::SeqCst);
    let (text, _) = with_automatic_stand_in(async {
        on_route!(&[] as &[u32], |route| {
            route.config = &default_config;
            route.outlined_ocr_pages.sparse_body = vec![1];
            let mut routing = OcrRoutingState::default();
            super::super::native_routing::route_native_text(&mut route, &mut routing, BAND.to_owned())
                .await
                .expect("the route reads the flagged page")
        })
    })
    .await;
    assert_ne!(READS.load(Ordering::SeqCst), 0, "the flagged page is read");
    assert!(!text.is_empty(), "the route returns the page text");
}

/// The default config reads the flagged page and nothing else: a garbled page 2 that the quality gate would
/// read stays as the text layer holds it, and the backend sees one image.
#[tokio::test]
#[serial_test::serial]
async fn a_default_config_leaves_a_garbled_page_to_the_text_layer() {
    let default_config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let garbled = "កា ".repeat(50);
    let text = format!("{BAND}{garbled}");
    let pages = [
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: BAND.len(),
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: BAND.len(),
            byte_end: text.len(),
            page_number: 2,
        },
    ];
    let mut two_pages = metadata();
    two_pages.pdf_specific.page_count = Some(2);
    let document = bytes::Bytes::from(super::super::tests::two_page_native_text_pdf());
    READS.store(0, Ordering::SeqCst);
    let (read, _) = with_automatic_stand_in(async {
        on_route!(&[] as &[u32], |route| {
            route.content = &document;
            route.config = &default_config;
            route.pdf_metadata = &two_pages;
            route.boundaries = Some(&pages[..]);
            route.outlined_ocr_pages.margin_only = vec![1];
            let mut routing = OcrRoutingState::default();
            super::super::native_routing::route_native_text(&mut route, &mut routing, text.clone())
                .await
                .expect("the route reads the flagged page")
        })
    })
    .await;
    assert!(read.contains(&garbled), "the garbled page is not read: {read:?}");
    assert_eq!(READS.load(Ordering::SeqCst), 1, "one page image is read");
    assert!(read.contains(HEADER), "{read:?}");
}

/// The probe judges the hidden-layer pages that the quality gate leaves alone, and not the pages the
/// OCR fallback reads. The registered stand-in is never probed, so the list the route hands on is what
/// shows which pages the probe received.
#[tokio::test]
#[serial_test::serial]
async fn the_probe_receives_the_hidden_layer_pages_the_quality_gate_does_not_read() {
    let decision = |fallback: bool, failing_pages: Vec<u32>, whole_doc_failure: bool| ocr::OcrFallbackDecision {
        stats: Default::default(),
        avg_non_whitespace: 0.0,
        avg_alnum: 0.0,
        fallback,
        failing_pages,
        whole_doc_failure,
    };
    let selected = decision(true, vec![2], false);
    let whole = decision(true, vec![2], true);
    let accepted = decision(false, vec![], false);
    let judged = |decision: ocr::OcrFallbackDecision| async move {
        on_route!(&[] as &[u32], |route| {
            route.outlined_ocr_pages.hidden_layer = vec![1, 2, 3];
            judge_hidden_layers_first(&mut route, BAND, &decision)
                .await
                .expect("the judgement runs")
                .judged
        })
    };
    assert_eq!(
        judged(selected).await,
        vec![1, 3],
        "the selected page is left to the fallback"
    );
    assert_eq!(
        judged(whole).await,
        Vec::<u32>::new(),
        "a whole-document fallback reads every page"
    );
    assert_eq!(
        judged(accepted).await,
        vec![1, 2, 3],
        "an accepted document is probed page by page"
    );
}
