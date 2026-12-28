//! The automatic route hands the margin-only pages that keep their native band lines to both OCR reads it
//! starts: the whole-document read and the targeted page read.

use super::*;
use crate::core::config::{ExtractionConfig, OcrConfig};
use crate::extractors::pdf::extraction::OutlinedPages;
use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
use crate::plugins::set::PluginSet;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "band-route-backend";
const PAGE: &[u8] = include_bytes!("../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");
static PAGE_BYTES: bytes::Bytes = bytes::Bytes::from_static(PAGE);
const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";
const TWIN: &str = "- Quarterly - Review - 2025 -";

struct RouteBackend {
    name: String,
    content: String,
    /// The images this backend has read.
    reads: Arc<AtomicUsize>,
}

impl Plugin for RouteBackend {
    fn name(&self) -> &str {
        &self.name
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
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(crate::ExtractedDocument {
            content: self.content.clone(),
            ..Default::default()
        })
    }
}

/// A set whose only OCR backend is a stand-in under `name`, and the count of the images it reads.
fn stand_in_set(name: String) -> (Arc<PluginSet>, Arc<AtomicUsize>) {
    stand_in_with_content(name, format!("{TWIN}\n{BODY}"))
}

fn stand_in_with_content(name: String, content: String) -> (Arc<PluginSet>, Arc<AtomicUsize>) {
    let reads = Arc::new(AtomicUsize::new(0));
    let backend = RouteBackend {
        name,
        content,
        reads: Arc::clone(&reads),
    };
    (PluginSet::with_only_ocr_backend(Arc::new(backend)), reads)
}

/// A default config whose only OCR backend is a stand-in under the name of the automatic backend.
fn default_config_with_stand_in() -> (ExtractionConfig, Arc<AtomicUsize>) {
    let (plugins, reads) = stand_in_set(OcrConfig::default().backend);
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    (config.with_plugin_set(plugins), reads)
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
    .with_plugin_set(stand_in_set(BACKEND.to_owned()).0)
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
        refused_layer_pages: Vec::new(),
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
            tables: &[],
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
                degraded_pages: &[],
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut native_only,
            },
            #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
            probe_layout_inputs: None,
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
            .pages
            .text
    })
}

/// A custom backend does not run the per-page pipeline, which is the only reader of the hints, so
/// the whole-document read is checked at the hints it builds from the route.
#[test]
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
async fn the_targeted_page_read_keeps_the_band_lines_of_the_pages_the_route_lists() {
    let kept = targeted_text(&[1]).await;
    assert!(kept.contains(HEADER), "the native band line is kept: {kept:?}");
    assert_eq!(kept.to_lowercase().matches("quarterly").count(), 1, "{kept:?}");
    let unlisted = targeted_text(&[]).await;
    assert!(!unlisted.contains(HEADER), "{unlisted:?}");
}

#[tokio::test]
async fn both_ocr_routes_use_the_visible_footer_without_restoring_the_covered_header() {
    let footer = "Footnote words of the page";
    on_route!(&[1u32], |route| {
        route
            .outlined_ocr_pages
            .visible_margin_layers
            .insert(1, footer.to_string());
        let hints = whole_read_hints(&route, &gate(), BAND).expect("whole-document hints");
        assert_eq!(hints.visible_margin_pages, vec![1]);
        assert_eq!(
            hints
                .native_page_layers
                .as_ref()
                .and_then(|layers| layers.get(&1))
                .map(String::as_str),
            Some(footer),
        );

        let run = run_targeted_pages_ocr(&route, &gate(), BAND, &boundaries(), &[1])
            .await
            .unwrap_or_else(|failed| panic!("the page reads: {failed:?}"));
        let text = run.pages.text;
        assert!(text.contains("The committee met on Tuesday"), "{text:?}");
        assert!(text.contains("the library needs new shelving"), "{text:?}");
        assert_eq!(text.matches(footer).count(), 1, "{text:?}");
        assert!(!text.contains(HEADER), "{text:?}");
    });
}

#[tokio::test]
async fn filtered_margin_acceptance_uses_the_body_and_the_visible_footer() {
    let header = [
        "The obsolete heading describes the old budget and the list of committee members.",
        "It records a previous estimate of maintenance spending and renovation costs.",
        "The meeting notes refer to an earlier version of the annual library plan.",
    ]
    .join(" ");
    let footer = [
        "The building remains open throughout the summer during regular visiting hours.",
        "Members can request books from another branch at the circulation counter.",
        "Please ask for a printed copy of the upcoming programme if you need one.",
        "Requests for a meeting room should be made before the end of the month.",
    ]
    .join(" ");
    let native = format!("{header}\n{footer}");
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: native.len(),
        page_number: 1,
    }];
    let weight = |text: &str| text.chars().filter(|ch| ch.is_alphanumeric()).count();
    let long_body = format!(
        "{BODY}\nSure enough, the existing shelving has reached its capacity. \
        The north wall will provide enough room when the old cabinets are moved. \
        Our new catalogue includes titles that readers have been requesting for months."
    );
    let short_body = "The committee met on Tuesday to discuss the budget.";
    assert!(2 * weight(short_body) < weight(&footer));
    assert!(2 * weight(&long_body) >= weight(&native));

    for body in [short_body, &long_body] {
        let config = config().with_plugin_set(stand_in_with_content(BACKEND.to_owned(), body.to_owned()).0);
        on_route!(&[1u32], |route| {
            route.config = &config;
            route.boundaries = Some(&boundaries);
            if body == short_body {
                let unfiltered = run_targeted_pages_ocr(&route, &gate(), &native, &boundaries, &[1])
                    .await
                    .unwrap_or_else(|failed| panic!("the page reads: {failed:?}"));
                assert!(!unfiltered.pages.results_map.contains_key(&1));
            }
            route.outlined_ocr_pages.visible_margin_layers.insert(1, footer.clone());
            let run = run_targeted_pages_ocr(&route, &gate(), &native, &boundaries, &[1])
                .await
                .unwrap_or_else(|failed| panic!("the page reads: {failed:?}"));
            assert!(run.pages.results_map.contains_key(&1), "{:?}", run.pages.text);
            assert!(
                run.pages.text.contains("The committee met on Tuesday"),
                "{:?}",
                run.pages.text
            );
            assert_eq!(
                run.pages.text.matches(footer.as_str()).count(),
                1,
                "{:?}",
                run.pages.text
            );
            assert!(!run.pages.text.contains("The obsolete heading"), "{:?}", run.pages.text);
        });
    }
}

/// A margin-only page that either text check flags keeps the native-script rule at the route's own union of the
/// two lists; a margin-only page that no check flags takes the band rule.
#[test]
fn the_route_keeps_the_script_rule_on_a_margin_only_page_that_either_check_flags() {
    let mut flagged = metadata();
    flagged.pdf_specific.fabricated_text_pages = Some(vec![1]);
    flagged.pdf_specific.implausible_text_pages = Some(vec![2]);
    let (band_kept, native_script) = on_route!(&[] as &[u32], |route| {
        route.pdf_metadata = &flagged;
        route.outlined_ocr_pages.margin_only = vec![1, 2, 3, 4];
        route.outlined_ocr_pages.visible_margin_layers.extend([
            (1, "wrong visible footer".into()),
            (2, "another wrong visible footer".into()),
            (4, "eligible visible footer".into()),
        ]);
        let mut decision = ocr::OcrFallbackDecision {
            stats: Default::default(),
            avg_non_whitespace: 0.0,
            avg_alnum: 0.0,
            fallback: true,
            failing_pages: vec![1, 2, 3, 4],
            whole_doc_failure: false,
        };
        let mut native_script = vec![1, 2, 3];
        union_flagged_pages(&mut route, &mut decision, &mut native_script, "", &Default::default());
        (route.outlined_ocr_pages.band_kept.clone(), native_script)
    });
    assert_eq!(
        band_kept,
        vec![3, 4],
        "pages 1 and 2 are flagged and keep the script rule"
    );
    assert_eq!(native_script, vec![1, 2]);
}

/// A margin-only page in a native script that the OCR gate fails for more than its size keeps the script
/// rule: fifty repeated Khmer tokens pass the script checks and fail the repetition check, and no text
/// check flags the page. A page that fails on size alone takes the band rule.
#[test]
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
        evaluate_auto_gate(&mut route, &mut routing, &text, scope, independent, &[])
            .await
            .expect("the gate evaluates")
            .1
    })
}

#[tokio::test]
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
async fn a_default_config_reads_the_flagged_page_and_keeps_its_native_band_lines() {
    let (default_config, _) = default_config_with_stand_in();
    let (text, _) = on_route!(&[] as &[u32], |route| {
        route.config = &default_config;
        route.outlined_ocr_pages.margin_only = vec![1];
        let mut routing = OcrRoutingState::default();
        super::super::native_routing::route_native_text(&mut route, &mut routing, BAND.to_owned())
            .await
            .expect("the route reads the flagged page")
    });
    assert!(text.contains(HEADER), "the native band line is kept: {text:?}");
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 1, "{text:?}");
}

/// A page flagged with painted body text (not margin text only) is read under a default config too.
#[tokio::test]
async fn a_default_config_reads_a_flagged_page_that_holds_body_text() {
    let (default_config, reads) = default_config_with_stand_in();
    let (text, _) = on_route!(&[] as &[u32], |route| {
        route.config = &default_config;
        route.outlined_ocr_pages.sparse_body = vec![1];
        let mut routing = OcrRoutingState::default();
        super::super::native_routing::route_native_text(&mut route, &mut routing, BAND.to_owned())
            .await
            .expect("the route reads the flagged page")
    });
    assert_ne!(reads.load(Ordering::SeqCst), 0, "the flagged page is read");
    assert!(!text.is_empty(), "the route returns the page text");
}

/// The default config reads the flagged page and nothing else: a garbled page 2 that the quality gate would
/// read stays as the text layer holds it, and the backend sees one image.
#[tokio::test]
async fn a_default_config_leaves_a_garbled_page_to_the_text_layer() {
    let (default_config, reads) = default_config_with_stand_in();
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
    let (read, _) = on_route!(&[] as &[u32], |route| {
        route.content = &document;
        route.config = &default_config;
        route.pdf_metadata = &two_pages;
        route.boundaries = Some(&pages[..]);
        route.outlined_ocr_pages.margin_only = vec![1];
        let mut routing = OcrRoutingState::default();
        super::super::native_routing::route_native_text(&mut route, &mut routing, text.clone())
            .await
            .expect("the route reads the flagged page")
    });
    assert!(read.contains(&garbled), "the garbled page is not read: {read:?}");
    assert_eq!(reads.load(Ordering::SeqCst), 1, "one page image is read");
    assert!(read.contains(HEADER), "{read:?}");
}
