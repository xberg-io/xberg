use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::ExtractInput;
use crate::core::config::{ExtractionConfig, FileExtractionConfig, LayoutDetectionConfig, OutputFormat, PageConfig};
use crate::engine::Engine;
use crate::engine::seams::{CacheBackend, CacheKey};

const NATIVE_TEXT: &str = "Explicit layout selection preserves the complete native paragraph.";

fn native_pdf() -> Vec<u8> {
    native_pdf_with_page_entries(|_, _, _| {})
}

fn native_pdf_with_page_entries(
    set_entries: impl FnOnce(&mut lopdf::Document, lopdf::ObjectId, lopdf::ObjectId),
) -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut document = Document::with_version("1.5");
    let pages = document.new_object_id();
    let font = document.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let content = document.add_object(Stream::new(
        dictionary! {},
        format!("BT /F1 12 Tf 72 720 Td ({NATIVE_TEXT}) Tj ET").into_bytes(),
    ));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
        }),
    );
    set_entries(&mut document, page, pages);
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("native PDF must serialize");
    assert_eq!(Document::load_mem(&bytes).unwrap().get_pages().len(), 1);
    bytes
}

fn config() -> ExtractionConfig {
    ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        use_cache: true,
        use_layout_for_markdown: true,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn config_plain() -> ExtractionConfig {
    ExtractionConfig {
        output_format: OutputFormat::Plain,
        ..config()
    }
}

fn input() -> ExtractInput {
    ExtractInput::from_bytes(native_pdf(), "application/pdf", Some("selected.pdf".to_string()))
}

#[tokio::test]
async fn should_preserve_native_text_when_no_layout_pages_are_selected_gh2255() {
    let output = crate::extract_with_layout_pages(input(), &config(), Vec::new())
        .await
        .unwrap();
    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.matches(NATIVE_TEXT).count(), 1);
    assert_eq!(output.results[0].pages.as_ref().unwrap().len(), 1);
    assert_eq!(
        output.results[0].pages.as_ref().unwrap()[0]
            .content
            .matches(NATIVE_TEXT)
            .count(),
        1
    );
}

#[tokio::test]
async fn should_warn_once_per_invalid_page_without_losing_native_text_gh2255() {
    let output = crate::extract_with_layout_pages(input(), &config(), vec![0, 2, 2])
        .await
        .unwrap();
    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.matches(NATIVE_TEXT).count(), 1);
    let warnings: Vec<_> = output.results[0]
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "layout-pages")
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        warnings,
        vec![
            "layout page 0 is outside the 1-based range 1..=1; ignored",
            "layout page 2 is outside the 1-based range 1..=1; ignored",
        ]
    );
}

#[tokio::test]
async fn should_reject_uri_input_without_silently_ignoring_layout_selection_gh2255() {
    let error = crate::extract_with_layout_pages(ExtractInput::from_uri("/not-read.pdf"), &config(), vec![1])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("accepts one PDF bytes input"));
}

#[tokio::test]
async fn should_reject_non_pdf_bytes_without_ignoring_layout_selection_gh2255() {
    let error = crate::extract_with_layout_pages(
        ExtractInput::from_bytes(b"plain text".to_vec(), "text/plain", None),
        &config(),
        vec![1],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("accepts PDF input only"));
}

#[derive(Default)]
struct CountingCache {
    gets: AtomicUsize,
    puts: AtomicUsize,
}

#[async_trait::async_trait]
impl CacheBackend for CountingCache {
    async fn get(&self, _key: &CacheKey<'_>) -> crate::Result<Option<bytes::Bytes>> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        let document = crate::ExtractedDocument {
            content: "WRONG CACHED DOCUMENT".to_string(),
            ..Default::default()
        };
        Ok(Some(bytes::Bytes::from(
            rmp_serde::to_vec_named(&crate::ExtractionResult::single(document)).unwrap(),
        )))
    }

    async fn put(&self, _key: &CacheKey<'_>, _value: Vec<u8>, _ttl: Option<std::time::Duration>) {
        self.puts.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn should_bypass_the_engine_cache_after_resolving_input_overrides_gh2255() {
    let cache = Arc::new(CountingCache::default());
    let engine = Engine::builder().with_cache_backend(cache.clone()).build();
    // A plugin another test registers in the default set turns the default set's caching off. ~keep
    let plugins = std::sync::Arc::new(crate::plugins::set::PluginSet::cached_for_test());
    let control = engine
        .extract(
            ExtractInput::from_bytes(b"cache wiring probe".to_vec(), "text/plain", None),
            &ExtractionConfig {
                use_cache: true,
                ..Default::default()
            }
            .with_plugin_set(plugins.clone()),
            &Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(cache.gets.load(Ordering::SeqCst), 1);
    assert_eq!(control.results[0].content, "WRONG CACHED DOCUMENT");
    let mut request = input();
    request.config = Some(FileExtractionConfig {
        layout: Some(LayoutDetectionConfig::default()),
        ..Default::default()
    });
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ..config()
    }
    .with_plugin_set(plugins);
    let output = engine
        .extract_with_layout_pages(request, &config, Vec::new(), &Default::default())
        .await
        .unwrap();
    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.matches(NATIVE_TEXT).count(), 1);
    assert_eq!(cache.gets.load(Ordering::SeqCst), 1);
    assert_eq!(cache.puts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn should_keep_concurrent_layout_selections_and_warnings_request_local_gh2255() {
    let engine = Engine::new_default();
    let left_config = config();
    let right_config = config();
    let options = Default::default();
    let (left, right) = tokio::join!(
        engine.extract_with_layout_pages(input(), &left_config, vec![0], &options),
        engine.extract_with_layout_pages(input(), &right_config, vec![2], &options),
    );
    for (output, invalid_page) in [(left.unwrap(), 0), (right.unwrap(), 2)] {
        assert_eq!(output.results.len(), 1);
        assert_eq!(output.results[0].content.matches(NATIVE_TEXT).count(), 1);
        let warnings: Vec<_> = output.results[0]
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "layout-pages")
            .collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].message,
            format!("layout page {invalid_page} is outside the 1-based range 1..=1; ignored")
        );
    }
}

struct PriorityPdfExtractor;

impl crate::plugins::Plugin for PriorityPdfExtractor {
    fn name(&self) -> &str {
        "priority-pdf"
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
impl crate::plugins::DocumentExtractor for PriorityPdfExtractor {
    async fn extract(
        &self,
        _input: ExtractInput,
        _config: &ExtractionConfig,
    ) -> crate::Result<crate::ExtractedDocument> {
        Err(crate::XbergError::Other(
            "priority extractor must not be bypassed".to_string(),
        ))
    }
    fn supported_mime_types(&self) -> &[&str] {
        &["application/pdf"]
    }
    fn priority(&self) -> i32 {
        200
    }
}

#[test]
fn should_reject_unsupported_selection_on_the_highest_priority_extractor_gh2255() {
    let mut registry = crate::plugins::registry::DocumentExtractorRegistry::new();
    registry
        .register_internal_with_layout_pages(Arc::new(super::PdfExtractor::new()))
        .unwrap();
    registry.register(Arc::new(PriorityPdfExtractor)).unwrap();
    let selected = registry.get_registered("application/pdf").unwrap();
    assert_eq!(selected.plugin().name(), "priority-pdf");
    let pages = crate::core::layout_pages::LayoutPageSelection::new(vec![1]);
    let error = match selected.with_layout_pages(&pages) {
        Ok(_) => panic!("unsupported custom extractor must not silently receive an ignored selection"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("priority-pdf"));
    assert!(
        error
            .to_string()
            .contains("does not support explicit layout-page selection")
    );
    assert_eq!(
        registry.get_registered("application/pdf").unwrap().plugin().name(),
        "priority-pdf"
    );
}

#[tokio::test]
async fn should_accept_default_native_settings_for_explicit_layout_pages_gh2255() {
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        ..Default::default()
    };
    assert!(!config.use_layout_for_markdown);
    assert!(config.layout.is_none());
    let output = crate::extract_with_layout_pages(input(), &config, vec![0])
        .await
        .unwrap();
    assert_eq!(output.results.len(), 1);
    assert_eq!(output.results[0].content.matches(NATIVE_TEXT).count(), 1);
    let warnings: Vec<_> = output.results[0]
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "layout-pages")
        .collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].message,
        "layout page 0 is outside the 1-based range 1..=1; ignored"
    );
}

#[cfg(any(paddle_ocr, all(sceptre_ocr, not(target_arch = "wasm32"))))]
#[tokio::test]
async fn explicit_layout_pages_refuse_deskew_for_a_raster_deskewing_ocr_backend() {
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Auto,
        ocr: Some(crate::core::config::OcrConfig {
            backend: "paddle-ocr".to_string(),
            backend_options: Some(serde_json::json!({ "deskew": true })),
            ..Default::default()
        }),
        ..config()
    };
    let input = ExtractInput::from_bytes(
        b"not a pdf".to_vec(),
        "application/pdf",
        Some("selected.pdf".to_string()),
    );
    let error = crate::extract_with_layout_pages(input, &config, vec![1])
        .await
        .expect_err("explicit layout-page extraction must refuse deskew");
    assert!(
        error.to_string().contains("deskew is not supported for PDF input"),
        "{error}"
    );
}

#[test]
fn should_bound_the_public_explicit_layout_future_size_gh2255() {
    const MAX_ENTRYPOINT_FUTURE_RATIO: usize = 2;
    let config = ExtractionConfig::default();
    let operation = crate::extract_with_layout_pages(input(), &config, vec![0]);
    let future_bytes = std::mem::size_of_val(&operation);
    let ordinary = crate::extract(input(), &config);
    let ordinary_bytes = std::mem::size_of_val(&ordinary);
    // ~keep Bound the new wrapper relative to the existing API, excluding the megabyte-scale native future.
    assert!(
        future_bytes <= ordinary_bytes * MAX_ENTRYPOINT_FUTURE_RATIO,
        "explicit-layout future uses {future_bytes} bytes versus ordinary extraction {ordinary_bytes}; keep native work boxed"
    );
}

#[tokio::test]
async fn region_text_opt_in_preserves_legacy_result_for_an_unselected_native_page() {
    let engine = Engine::new_default();
    let mut config = config();
    config.pdf_options.get_or_insert_with(Default::default).reading_order = true;
    let ordinary = engine
        .extract_with_layout_pages(input(), &config, vec![], &Default::default())
        .await
        .unwrap();
    let opted_in = engine
        .extract_with_layout_region_text(input(), &config, vec![], &Default::default())
        .await
        .unwrap();
    assert_eq!(ordinary.results.len(), 1);
    assert_eq!(
        serde_json::to_value(ordinary).unwrap(),
        serde_json::to_value(opted_in.extraction).unwrap()
    );
    assert!(opted_in.regions.is_empty());
}

// ~keep Region text is emitted only when the returned page is byte-for-byte the native reading-order text,
// which holds for Plain output; the default Markdown rendering of a page does not.
async fn extract_selected_chart(request: ExtractInput) -> crate::engine::LayoutRegionTextExtraction {
    extract_selected_chart_with_config(request, config_plain()).await
}

async fn extract_selected_chart_with_config(
    request: ExtractInput,
    config: ExtractionConfig,
) -> crate::engine::LayoutRegionTextExtraction {
    use super::layout_runner::TEST_SELECTED_PAGE_DETECTIONS;
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

    let detection = DetectionResult::new(
        612,
        792,
        vec![LayoutDetection::new(
            LayoutClass::Chart,
            0.75,
            BBox::new(60., 40., 560., 90.),
        )],
    );
    TEST_SELECTED_PAGE_DETECTIONS
        .scope(detection, async {
            Engine::new_default()
                .extract_with_layout_region_text(request, &config, vec![1], &Default::default())
                .await
                .unwrap()
        })
        .await
}

#[tokio::test]
async fn selected_chart_returns_exact_native_page_text_with_original_detector_class() {
    let output = extract_selected_chart(input()).await;
    let [result] = output.extraction.results.as_slice() else {
        panic!("expected one actual PDF result")
    };
    let [page] = result.pages.as_deref().unwrap() else {
        panic!("expected one actual PDF page")
    };
    let [selected] = output.regions.as_slice() else {
        panic!("expected one certified chart region")
    };
    assert_eq!(page.content, NATIVE_TEXT);
    assert_eq!(selected.page_number, 1);
    assert_eq!(selected.region.class_name, "chart");
    assert_eq!(selected.region.confidence, 0.75);
    assert_eq!(
        selected.region.bounding_box,
        crate::BoundingBox {
            x0: 60.,
            y0: 702.,
            x1: 560.,
            y1: 752.
        }
    );
    assert_eq!(selected.text, NATIVE_TEXT);
}

fn input_with_page_entries(
    set_entries: impl FnOnce(&mut lopdf::Document, lopdf::ObjectId, lopdf::ObjectId),
) -> ExtractInput {
    ExtractInput::from_bytes(
        native_pdf_with_page_entries(set_entries),
        "application/pdf",
        Some("selected.pdf".to_string()),
    )
}

const REGION_CUT_TEXT: &str = "Rejected region edge sentinel.";
const LOWER_REGION_TEXT: &str = "Independent lower region words.";

fn region_boundary_pdf() -> Vec<u8> {
    native_pdf_with_page_entries(|doc, page, _| {
        let content = doc
            .get_object(page)
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"Contents")
            .unwrap()
            .as_reference()
            .unwrap();
        let stream = doc.get_object_mut(content).unwrap().as_stream_mut().unwrap();
        stream.set_plain_content(
            format!(
                "BT /F1 12 Tf 72 720 Td ({NATIVE_TEXT}) Tj ET\n\
                 BT /F1 12 Tf 72 675 Td ({REGION_CUT_TEXT}) Tj ET\n\
                 BT /F1 12 Tf 72 620 Td ({LOWER_REGION_TEXT}) Tj ET"
            )
            .into_bytes(),
        );
    })
}

#[tokio::test]
async fn region_text_retains_exact_neighbors_when_one_region_cuts_a_native_span() {
    use super::layout_runner::TEST_SELECTED_PAGE_DETECTIONS;
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

    let bytes = region_boundary_pdf();
    let native = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).unwrap();
    let page = native
        .extract_page_text_with_options(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
        .unwrap();
    let cut = page.spans.iter().find(|span| span.text == REGION_CUT_TEXT).unwrap();
    assert!(cut.bbox.left() < 90. && cut.bbox.right() > 90.);
    let request = || ExtractInput::from_bytes(bytes.clone(), "application/pdf", None);
    let detection = DetectionResult::new(
        612,
        792,
        vec![
            LayoutDetection::new(LayoutClass::Text, 0.75, BBox::new(60., 150., 560., 195.)),
            LayoutDetection::new(LayoutClass::Text, 0.75, BBox::new(60., 95., 90., 145.)),
            LayoutDetection::new(LayoutClass::Chart, 0.75, BBox::new(60., 40., 560., 90.)),
        ],
    );
    let engine = Engine::new_default();
    let config = ExtractionConfig {
        use_cache: false,
        ..config_plain()
    };
    let ordinary = TEST_SELECTED_PAGE_DETECTIONS
        .scope(
            detection.clone(),
            engine.extract_with_layout_pages(request(), &config, vec![1], &Default::default()),
        )
        .await
        .unwrap();
    let selected = TEST_SELECTED_PAGE_DETECTIONS
        .scope(
            detection,
            engine.extract_with_layout_region_text(request(), &config, vec![1], &Default::default()),
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&selected.extraction).unwrap(),
        serde_json::to_value(ordinary).unwrap()
    );
    let [document] = selected.extraction.results.as_slice() else {
        panic!("one extracted native document");
    };
    let [page] = document.pages.as_deref().unwrap() else {
        panic!("one extracted native page");
    };
    for source in [NATIVE_TEXT, REGION_CUT_TEXT, LOWER_REGION_TEXT] {
        assert_eq!(
            page.content.matches(source).count(),
            1,
            "retained native source {source}"
        );
    }
    assert_eq!(
        selected
            .regions
            .iter()
            .map(|region| (
                region.page_number,
                region.region.class_name.as_str(),
                region.text.as_str()
            ))
            .collect::<Vec<_>>(),
        [(1, "chart", NATIVE_TEXT), (1, "text", LOWER_REGION_TEXT)]
    );
}

#[tokio::test]
async fn selected_chart_accepts_exact_identity_crop_boxes() {
    let baseline = extract_selected_chart(input()).await;
    assert_eq!(baseline.regions.len(), 1);
    assert_eq!(baseline.regions[0].text, NATIVE_TEXT);

    for (inherited, indirect) in [(false, false), (true, false), (false, true)] {
        let request = input_with_page_entries(|doc, page, pages| {
            let crop = lopdf::Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]);
            let crop = if indirect { doc.add_object(crop).into() } else { crop };
            let owner = if inherited { pages } else { page };
            doc.get_object_mut(owner)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("CropBox", crop);
        });
        let output = extract_selected_chart(request).await;
        assert_eq!(output.regions.len(), 1, "inherited={inherited}, indirect={indirect}");
        assert_eq!(
            serde_json::to_value(output.regions).unwrap(),
            serde_json::to_value(&baseline.regions).unwrap()
        );
        assert_eq!(output.extraction.results.len(), 1);
        assert_eq!(
            output.extraction.results[0].pages.as_ref().unwrap()[0].content,
            NATIVE_TEXT
        );
    }
}

#[tokio::test]
async fn selected_chart_refuses_unproved_crop_frames() {
    use lopdf::Object;

    let identity = || Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]);
    let cases = [
        ("short", Object::Array(vec![0.into(), 0.into()]), None),
        (
            "reversed",
            Object::Array(vec![612.into(), 0.into(), 0.into(), 792.into()]),
            None,
        ),
        (
            "shifted",
            Object::Array(vec![1.into(), 0.into(), 612.into(), 792.into()]),
            None,
        ),
        ("user unit", identity(), Some(("UserUnit", 2))),
        ("rotated", identity(), Some(("Rotate", 90))),
    ];
    for (case, crop, extra) in cases {
        let request = input_with_page_entries(|doc, page, _| {
            let dict = doc.get_object_mut(page).unwrap().as_dict_mut().unwrap();
            dict.set("CropBox", crop);
            if let Some((key, value)) = extra {
                dict.set(key, value);
            }
        });
        let output = extract_selected_chart(request).await;
        assert_eq!(output.extraction.results.len(), 1, "{case}");
        assert!(!output.extraction.results[0].content.is_empty(), "{case}");
        assert!(output.regions.is_empty(), "{case}");
    }
}

#[tokio::test]
async fn selected_chart_refuses_crop_that_only_equals_media_after_f32_rounding() {
    // lopdf stores reals as f32. Replace a same-length integer sentinel to retain the PDF's xref offsets.
    let mut bytes = native_pdf_with_page_entries(|doc, page, _| {
        doc.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("CropBox", vec![0.into(), 0.into(), 123_456_789.into(), 792.into()]);
    });
    let sentinel = b"123456789";
    let start = bytes
        .windows(sentinel.len())
        .position(|window| window == sentinel)
        .unwrap();
    bytes[start..start + sentinel.len()].copy_from_slice(b"611.99999");
    let request = ExtractInput::from_bytes(bytes, "application/pdf", Some("selected.pdf".to_string()));
    let output = extract_selected_chart_with_config(request, config_plain()).await;
    assert_eq!(output.extraction.results.len(), 1);
    assert_eq!(
        output.extraction.results[0].pages.as_ref().unwrap()[0].content,
        NATIVE_TEXT
    );
    assert!(output.regions.is_empty());
}

#[cfg(feature = "redaction")]
const SELECTED_CHART_REDACTION_ROOT: &str = "XBERG_SELECTED_CHART_REDACTION_ROOT";

#[cfg(feature = "redaction")]
#[test]
fn selected_chart_omits_text_for_per_input_and_empty_external_redaction() {
    let root = tempfile::tempdir().unwrap();
    crate::utils::test_support::run_child_test(
        "extractors::pdf::layout_page_selection_tests::selected_chart_redaction_child",
        SELECTED_CHART_REDACTION_ROOT,
        root.path(),
        |_| {},
    );
}

#[cfg(feature = "redaction")]
#[tokio::test]
#[ignore = "requires a redaction registry isolated from sibling tests"]
async fn selected_chart_redaction_child() {
    if crate::utils::test_support::child_test_root(SELECTED_CHART_REDACTION_ROOT).is_none() {
        return;
    }

    use crate::core::config::RedactionOffsetEncoding;
    use crate::core::config::redaction::{RedactionConfig, RedactionTerm};
    use crate::text::redaction::external::{ExternalRedactionRequest, scope_external_redaction};

    let redacted_input = || {
        let mut request = input();
        request.config = Some(FileExtractionConfig {
            redaction: Some(RedactionConfig {
                custom_terms: vec![RedactionTerm::labeled("marker", "complete native paragraph")],
                ..Default::default()
            }),
            ..Default::default()
        });
        request
    };
    let output = extract_selected_chart(redacted_input()).await;
    let [result] = output.extraction.results.as_slice() else {
        panic!("expected one actual redacted PDF result")
    };
    assert_eq!(result.content, "Explicit layout selection preserves the [REDACTED].");
    assert_eq!(result.redaction_report.as_ref().unwrap().total_redacted, 3);
    assert!(
        !serde_json::to_string(&output)
            .unwrap()
            .contains("complete native paragraph")
    );
    assert!(output.regions.is_empty());

    let output = extract_selected_chart_with_config(redacted_input(), config()).await;
    let [result] = output.extraction.results.as_slice() else {
        panic!("expected one actual redacted Markdown PDF result")
    };
    assert_eq!(result.content, "Explicit layout selection preserves the [REDACTED].\n");
    assert!(
        !serde_json::to_string(&output)
            .unwrap()
            .contains("complete native paragraph")
    );
    assert!(output.regions.is_empty());

    let request = ExternalRedactionRequest::new(Vec::new(), RedactionOffsetEncoding::UnicodeCodePoints, 1, false);
    let output = scope_external_redaction(request, extract_selected_chart(input())).await;
    let [result] = output.extraction.results.as_slice() else {
        panic!("expected one actual PDF result")
    };
    assert_eq!(result.content, NATIVE_TEXT);
    assert!(output.regions.is_empty());
}
