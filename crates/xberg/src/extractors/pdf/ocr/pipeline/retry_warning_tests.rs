use super::*;
use crate::core::config::{OcrConfig, OcrQualityThresholds};
use crate::extractors::security::SecurityLimits;
use crate::plugins::{
    ConfidenceSemantics, OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend,
};
use crate::types::ImagePreprocessingMetadata;
use lopdf::{Document, Object, Stream, dictionary};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "retry-warning-scripted";
const PROSE: &str = "The river runs past the old mill and into the lake below the town where the farmers \
wait for the fields to dry each spring before the planting begins again";

fn preprocessing(scale_factor: f64, final_dpi: i32, dimension_clamped: bool) -> ImagePreprocessingMetadata {
    ImagePreprocessingMetadata {
        original_dimensions: (10200, 7200).into(),
        original_dpi: (300.0, 300.0).into(),
        target_dpi: 300,
        scale_factor,
        auto_adjusted: true,
        final_dpi,
        new_dimensions: None,
        resample_method: "test".to_owned(),
        dimension_clamped,
        calculated_dpi: None,
        skipped_resize: scale_factor >= 1.0,
        resize_error: None,
    }
}

/// First image: prose at a mean confidence of 40, from a dimension-clamped render when `clamped`.
/// Second image: twenty fragmented words from an unshrunk render.
struct ClampedThenFragmented {
    next: AtomicUsize,
    clamped: bool,
    /// Whether the first read also returns a table.
    table: bool,
}

impl Plugin for ClampedThenFragmented {
    fn name(&self) -> &str {
        BACKEND
    }
    fn version(&self) -> String {
        "1".to_owned()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for ClampedThenFragmented {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            confidence_semantics: ConfidenceSemantics::Legibility { scale_max: 100.0 },
            ..Default::default()
        }
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let first = self.next.fetch_add(1, Ordering::SeqCst) == 0;
        let mut result = crate::ExtractedDocument::default();
        if first {
            result.content = PROSE.to_owned();
            result
                .metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(40.0));
            result.metadata.image_preprocessing = Some(preprocessing(0.34, 72, self.clamped));
            if self.table {
                result.tables = vec![crate::types::Table {
                    cells: vec![vec!["kept".to_owned()]],
                    markdown: "| kept |".to_owned(),
                    ..Default::default()
                }];
            }
        } else {
            result.content = "ab ".repeat(20).trim().to_owned();
            result.metadata.image_preprocessing = Some(preprocessing(1.0, 300, false));
        }
        Ok(result)
    }
}

/// The whole-document collection never reads the page-level gate, so it keeps the read the gate
/// flags as noise and must keep the warning that says its text was retained.
#[tokio::test]
async fn the_whole_document_collection_keeps_the_retained_warning_of_the_read_it_keeps() {
    let images = (0..2)
        .map(|index| {
            let mut image = crate::pdf::native::images::PageFallbackImage::placeholder_jpeg(index);
            image.source_dpi = Some(300.0);
            image
        })
        .collect::<Vec<_>>();
    let backend: Arc<dyn OcrBackend> = Arc::new(ClampedThenFragmented {
        next: AtomicUsize::new(0),
        clamped: true,
        table: false,
    });
    let mut budget = crate::extractors::security::SecurityBudget::from_limits(&Default::default());
    let thresholds = OcrQualityThresholds::default();
    let mut context = XObjectRecoveryContext::with_budget(&mut budget, None);
    context.proven_read = Some(ProvenReadPolicy {
        thresholds: &thresholds,
        warn_when_kept: true,
    });
    let recovered =
        super::super::rendering::recover_image_xobjects(&backend, &images, 0, 1, &OcrConfig::default(), context)
            .await
            .unwrap();
    assert!(
        recovered.read_is_noise,
        "the gate flags the clamped, low-confidence read"
    );

    let mut outcome = PipelineXObjectRecoveryOutcome::new(1);
    append_pipeline_xobject_page(&mut outcome, recovered, 0, 0, false);
    assert!(outcome.page_texts[0].contains("ab ab"), "{:?}", outcome.page_texts);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.message.contains("its text was retained")),
        "{:?}",
        outcome.warnings
    );
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// One page with two JPEG images that each cover it, so each has a proven resolution.
fn two_image_pdf() -> Vec<u8> {
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let mut image = |width: i64, height: i64| {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode(
                &vec![0u8; (width * height * 3) as usize],
                width as u32,
                height as u32,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        pdf.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => height,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg,
        ))
    };
    let (first, second) = (image(2048, 1536), image(1024, 768));
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        b"q 983.04 0 0 737.28 0 0 cm /First Do Q q 983.04 0 0 737.28 0 0 cm /Second Do Q".to_vec(),
    ));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(), 0.into(), 983.04.into(), 737.28.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "First" => first, "Second" => second } },
        "Contents" => content,
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1 }),
    );
    let root = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", root);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

/// Reads the page of `two_image_pdf` on the pipeline route, whose render budget refuses the page
/// raster, so the page is read from its two images. The native page text is kept when it fails.
async fn read_two_image_page(
    first_read_clamped: bool,
    pipeline: bool,
    table: bool,
) -> (Vec<crate::types::ProcessingWarning>, Vec<crate::types::OcrPageFailure>) {
    register_ocr_backend(Arc::new(ClampedThenFragmented {
        next: AtomicUsize::new(0),
        clamped: first_read_clamped,
        table,
    }))
    .unwrap();
    let _guard = BackendGuard;
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            pipeline: pipeline.then(|| {
                serde_json::from_value(serde_json::json!({ "stages": [{"backend": BACKEND, "priority": 100}] }))
                    .unwrap()
            }),
            ..Default::default()
        }),
        security_limits: Some(SecurityLimits {
            max_content_size: 24 * 1024 * 1024,
            ..Default::default()
        }),
        use_cache: false,
        ..Default::default()
    };
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: 0,
        page_number: 1,
    }];
    let run = extract_mixed_ocr_native_with_layout_inputs(
        "",
        &boundaries,
        MixedOcrPageSelection {
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            probe_reads: None,
            ocr: &[1],
            single_block: &[],
            preserve_native: &[],
            native_script: &[],
            band_kept: &[],
            native_layers: None,
            hidden_layer_backend: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            single_native_type0_page: None,
            raster_dpis: None,
        },
        &bytes::Bytes::copy_from_slice(&two_image_pdf()),
        &config,
        AllPagesFailedPolicy::PreserveNative,
        #[cfg(feature = "layout-detection")]
        MixedLayoutInputs::Resolve(None),
    )
    .await
    .unwrap_or_else(|failed| panic!("{:?}", failed.error));
    let (_, _, _, _, _, _, _, _, warnings, failures) = run.output;
    (warnings, failures)
}

fn retained(warnings: &[crate::types::ProcessingWarning]) -> usize {
    warnings
        .iter()
        .filter(|warning| warning.message.contains("its text was retained"))
        .count()
}

/// On the pipeline route a page whose first read is clamped and low in confidence is refused as a
/// whole, so the "text was retained" warning of its fragmented second read must not stay. The same
/// page with an unclamped first read keeps both reads and the warning.
#[tokio::test]
#[serial_test::serial]
async fn a_page_the_pipeline_route_refuses_keeps_no_retained_warning() {
    let (warnings, failures) = read_two_image_page(false, true, false).await;
    assert_eq!(retained(&warnings), 1, "{warnings:?}");
    assert!(failures.iter().all(|failure| failure.recovered), "{failures:?}");

    let (warnings, failures) = read_two_image_page(true, true, false).await;
    assert_eq!(retained(&warnings), 0, "{warnings:?}");
    assert!(
        failures.iter().any(|failure| !failure.recovered),
        "the page stays a failure: {failures:?}"
    );
}

/// On the direct single-backend route the page retry refuses the same read and the page stays a
/// failure with no "text was retained" warning: the retry is told not to warn about a read it keeps
/// (the page-level gate warns for adopted pages), so no such warning reaches the page. The
/// unclamped first read keeps both reads and warns once.
#[tokio::test]
#[serial_test::serial]
async fn a_page_the_direct_route_refuses_keeps_no_retained_warning() {
    let (warnings, failures) = read_two_image_page(false, false, false).await;
    assert_eq!(retained(&warnings), 1, "{warnings:?}");
    assert!(failures.iter().all(|failure| failure.recovered), "{failures:?}");

    let (warnings, failures) = read_two_image_page(true, false, false).await;
    assert_eq!(retained(&warnings), 0, "{warnings:?}");
    assert!(
        failures.iter().any(|failure| !failure.recovered),
        "the page stays a failure: {failures:?}"
    );
}

/// On the pipeline route a refused read that still attaches its table keeps one warning that says
/// the page text was discarded and the table kept; it never says the text was retained. The page
/// is recovered as table-only.
#[tokio::test]
#[serial_test::serial]
async fn a_refused_read_that_keeps_its_table_warns_that_its_text_was_discarded() {
    let (warnings, failures) = read_two_image_page(true, true, true).await;
    assert_eq!(retained(&warnings), 0, "{warnings:?}");
    let table_only = warnings
        .iter()
        .filter(|warning| {
            warning
                .message
                .contains("its text was discarded and its tables were kept")
        })
        .count();
    assert_eq!(table_only, 1, "{warnings:?}");
    assert!(failures.iter().all(|failure| failure.recovered), "{failures:?}");
}
