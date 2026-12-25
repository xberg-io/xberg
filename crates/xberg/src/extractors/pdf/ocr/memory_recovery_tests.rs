use super::*;
use crate::core::config::{OcrConfig, OcrPipelineConfig};
use crate::extractors::security::SecurityLimits;
use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
use crate::types::ExtractedDocument;
use image::ImageEncoder;
use lopdf::{Document, Object, Stream, dictionary};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const BACKEND: &str = "memory-budget-xobject-recovery-2339";
const WIDTH: u32 = 400;
const HEIGHT: u32 = 300;
const RECOVERED: &str = "Recovered text from the original embedded image without decoding the over-budget page raster.";

struct RecoveryBackend {
    calls: Arc<AtomicUsize>,
    cancel_during_recovery: Option<(crate::cancellation::CancellationToken, bool)>,
    observed_content_cap: Option<Arc<AtomicUsize>>,
    /// Reported as a 0-100 legibility confidence when set.
    mean_text_conf: Option<f64>,
}

impl Plugin for RecoveryBackend {
    fn name(&self) -> &str {
        BACKEND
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
impl OcrBackend for RecoveryBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            page_orientation_handling: PageOrientationHandling::RequiresUpright,
            confidence_semantics: {
                match self.mean_text_conf {
                    Some(_) => crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 },
                    None => crate::plugins::ConfidenceSemantics::Uncalibrated,
                }
            },
            ..Default::default()
        }
    }

    async fn process_image(&self, bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(
            bytes.starts_with(&[0xff, 0xd8]),
            "the rejected page PNG must never reach OCR"
        );
        let limits = config.security_limits.clone().unwrap_or_default();
        if let Some(observed) = &self.observed_content_cap {
            observed.store(limits.max_content_size, Ordering::SeqCst);
        }
        let decoded = crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(bytes, &limits)?;
        assert_eq!(decoded.dimensions(), (32, 24));
        if let Some((token, return_content)) = &self.cancel_during_recovery {
            token.cancel();
            if !return_content {
                return Err(crate::XbergError::Cancelled);
            }
        }
        let mut result = ExtractedDocument {
            content: RECOVERED.to_string(),
            ..Default::default()
        };
        if let Some(confidence) = self.mean_text_conf {
            result
                .metadata
                .additional
                .insert("mean_text_conf".into(), serde_json::json!(confidence));
        }
        Ok(result)
    }
}

struct BackendGuard;

impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend(BACKEND);
    }
}

fn register_backend() -> (BackendGuard, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    crate::plugins::register_ocr_backend(Arc::new(RecoveryBackend {
        calls: calls.clone(),
        cancel_during_recovery: None,
        observed_content_cap: None,
        mean_text_conf: None,
    }))
    .unwrap();
    (BackendGuard, calls)
}

/// The page raster's PNG-encode admission, which every limit below fails by one byte.
fn page_raster_peak() -> usize {
    usize::try_from(estimate_png_encode_page_peak_bytes(WIDTH, HEIGHT).unwrap()).unwrap()
}

/// A limit that refuses the page raster. A raster page is turned in place, which costs less than the
/// admission that made it, so (unlike the PNG route's decode, turn and re-encode) the turn is never
/// the step a limit stops: the admission is.
fn limits() -> SecurityLimits {
    SecurityLimits {
        max_content_size: page_raster_peak() - 1,
        ..Default::default()
    }
}

fn raster() -> image::DynamicImage {
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(WIDTH, HEIGHT, image::Rgb([245, 245, 245])))
}

fn encode_png(image: &image::DynamicImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            image.as_bytes(),
            image.width(),
            image.height(),
            image::ColorType::Rgb8.into(),
        )
        .unwrap();
    bytes
}

fn assert_decode_budget_failure(image: &image::DynamicImage) {
    let limits = limits();
    let refused = validate_png_encode_pages_individually(std::iter::once(image), &limits)
        .expect_err("a limit below the page raster's encode budget must refuse it");
    assert!(
        refused.to_string().contains("security_limits.max_content_size"),
        "{refused}"
    );
    // A PNG page's turn (decode, turn and re-encode) stays a hard stop under the same limit.
    let bytes = crate::extractors::pdf::ocr::rendering::PageSource::Png(Arc::new(encode_png(image)));
    let error = upright_raster_for_backend(
        &bytes,
        WIDTH,
        HEIGHT,
        90,
        PageOrientationHandling::RequiresUpright,
        Some(&limits),
    )
    .expect_err("rotation's image-decode peak exceeds the same limit before decoding");
    assert!(matches!(&error, crate::XbergError::Validation { .. }), "{error:?}");
    let message = error.to_string();
    assert!(message.contains("Image dimensions 400x300 require"), "{message}");
    assert!(message.contains("live image-processing bytes"), "{message}");
}

fn embedded_image_pdf() -> Vec<u8> {
    embedded_image_pdf_with_copies(1)
}

fn embedded_image_pdf_with_copies(copies: usize) -> Vec<u8> {
    use std::fmt::Write as _;

    let pixels = image::RgbImage::from_pixel(32, 24, image::Rgb([0, 0, 0]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&pixels, 32, 24, image::ColorType::Rgb8.into())
        .unwrap();
    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let mut xobjects = lopdf::Dictionary::new();
    let mut paint = String::from("q 72 0 0 72 0 0 cm");
    for index in 0..copies {
        let name = format!("Im{index}");
        let image = document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => 32, "Height" => 24,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
            },
            jpeg.clone(),
        ));
        write!(paint, " /{name} Do").unwrap();
        xobjects.set(name, image);
    }
    paint.push_str(" Q");
    let content = document.add_object(Stream::new(dictionary! {}, paint.into_bytes()));
    let page = document.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(72), Object::Integer(72)],
        "Contents" => content, "Resources" => dictionary! { "XObject" => xobjects },
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
        }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

async fn run_case(
    content: Option<&bytes::Bytes>,
    source: Option<&xberg_native_pdf::PdfDocument>,
    page_index_offset: usize,
) -> OcrRunResult<OcrPipelineOutput> {
    run_case_with_image_capture(content, source, page_index_offset, false).await
}

async fn run_case_with_image_capture(
    content: Option<&bytes::Bytes>,
    source: Option<&xberg_native_pdf::PdfDocument>,
    page_index_offset: usize,
    capture_images: bool,
) -> OcrRunResult<OcrPipelineOutput> {
    run_case_with_thresholds(content, source, page_index_offset, capture_images, None).await
}

async fn run_case_with_thresholds(
    content: Option<&bytes::Bytes>,
    source: Option<&xberg_native_pdf::PdfDocument>,
    page_index_offset: usize,
    capture_images: bool,
    quality_thresholds: Option<crate::core::config::OcrQualityThresholds>,
) -> OcrRunResult<OcrPipelineOutput> {
    let pipeline: OcrPipelineConfig = serde_json::from_value(serde_json::json!({
        "stages": [{"backend": BACKEND, "priority": 1}],
    }))
    .unwrap();
    let limits = limits();
    let config = ExtractionConfig {
        use_cache: false,
        images: capture_images.then(|| crate::core::config::ImageExtractionConfig {
            extract_images: true,
            include_page_rasters: true,
            ..Default::default()
        }),
        security_limits: Some(limits.clone()),
        ocr: Some(OcrConfig {
            backend: BACKEND.to_string(),
            security_limits: Some(limits),
            pipeline: Some(pipeline.clone()),
            quality_thresholds,
            ..Default::default()
        }),
        ..Default::default()
    };
    let images = [raster()];
    assert_decode_budget_failure(&images[0]);
    Box::pin(run_ocr_pipeline_for_page(
        content,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        90,
        false,
        Some(72.0 / HEIGHT as f32),
        None,
        page_index_offset,
        source.map(|document| DetachedOcrPage {
            document,
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            stored_scan: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            orientation_retry: None,
        }),
    ))
    .await
}

#[test]
fn page_raster_budget_refusal_and_png_decode_peak_are_hard_stops() {
    assert_decode_budget_failure(&raster());
}

#[tokio::test]
#[serial_test::serial]
async fn detached_page_recovers_available_source_after_decode_budget_failure() {
    let (_guard, calls) = register_backend();
    let bytes = embedded_image_pdf();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap();
    let output = run_case(None, Some(&doc), 0)
        .await
        .expect("available source image must remain recoverable");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(output.5, vec![RECOVERED.to_string()]);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "only the bounded original JPEG reaches OCR"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn content_backed_page_retains_existing_decode_budget_recovery() {
    let (_guard, calls) = register_backend();
    let bytes = embedded_image_pdf();
    let output = run_case(Some(&bytes::Bytes::copy_from_slice(&bytes)), None, 0)
        .await
        .expect("existing content-backed recovery succeeds");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[serial_test::serial]
async fn decode_budget_failure_without_source_still_reports_the_error() {
    let (_guard, calls) = register_backend();
    let error = run_case(None, None, 0)
        .await
        .err()
        .expect("no source means there is no safe recovery")
        .error
        .to_string();
    assert!(error.contains("All OCR pipeline backends failed"), "{error}");
    assert!(error.contains("live image-processing bytes"), "{error}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "never forward the over-budget PNG to OCR"
    );
}

fn embedded_image_after_blank_page() -> Vec<u8> {
    let mut doc = Document::load_mem(&embedded_image_pdf()).unwrap();
    let pages = doc.catalog().unwrap().get(b"Pages").unwrap().as_reference().unwrap();
    let image_page = doc.get_pages()[&1];
    let blank = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages,
        "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(72), Object::Integer(72)],
    });
    let page_tree = doc.get_object_mut(pages).unwrap().as_dict_mut().unwrap();
    page_tree.set("Kids", vec![Object::Reference(blank), Object::Reference(image_page)]);
    page_tree.set("Count", 2);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

#[tokio::test]
#[serial_test::serial]
async fn detached_page_recovery_does_not_return_unrequested_document_pages() {
    let (_guard, calls) = register_backend();
    let bytes = embedded_image_after_blank_page();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap();
    assert_eq!(doc.page_count().unwrap(), 2);
    let output = run_case(None, Some(&doc), 1)
        .await
        .expect("the requested source page remains recoverable");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(
        output.5,
        vec![RECOVERED.to_string()],
        "recover only this detached page, not the whole source PDF"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[serial_test::serial]
async fn detached_page_recovery_uses_the_source_page_number_in_markers() {
    let (_guard, calls) = register_backend();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_after_blank_page()).unwrap();
    let config = ExtractionConfig {
        pages: Some(crate::core::config::PageConfig {
            insert_page_markers: true,
            marker_format: "[page {page_num}]\n".to_string(),
            ..Default::default()
        }),
        security_limits: Some(limits()),
        ..Default::default()
    };
    let ocr_config = OcrConfig {
        security_limits: Some(limits()),
        ..Default::default()
    };
    let outcome = recover_pipeline_page_from_image_xobjects(&doc, 1, &config, &ocr_config, BACKEND)
        .await
        .unwrap()
        .expect("the second source page contains a recoverable JPEG");
    assert_eq!(outcome.text, format!("[page 2]\n{RECOVERED}"));
    assert_eq!(outcome.page_texts, vec![RECOVERED.to_string()]);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
#[serial_test::serial]
async fn cancelled_detached_page_recovery_does_not_call_the_backend() {
    let (_guard, calls) = register_backend();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_pdf()).unwrap();
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..Default::default()
    };
    let result = recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &OcrConfig::default(), BACKEND).await;
    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

async fn assert_cancellation_during_recovery(return_content: bool) {
    let token = crate::cancellation::CancellationToken::new();
    let calls = Arc::new(AtomicUsize::new(0));
    crate::plugins::register_ocr_backend(Arc::new(RecoveryBackend {
        calls: calls.clone(),
        cancel_during_recovery: Some((token.clone(), return_content)),
        observed_content_cap: None,
        mean_text_conf: None,
    }))
    .unwrap();
    let _guard = BackendGuard;
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_pdf()).unwrap();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
        ..Default::default()
    };
    let result = recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &OcrConfig::default(), BACKEND).await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "cancellation occurs inside the backend"
    );
    assert!(token.is_cancelled());
    assert!(
        matches!(result, Err(crate::XbergError::Cancelled)),
        "recovery must preserve cancellation even when the backend returns content or its error is ignored"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn cancellation_during_recovery_discards_backend_content() {
    assert_cancellation_during_recovery(true).await;
}

#[tokio::test]
#[serial_test::serial]
async fn cancellation_during_recovery_survives_a_backend_cancelled_error() {
    assert_cancellation_during_recovery(false).await;
}

fn assert_rotation_remains_a_decode_budget_failure(cap: usize) {
    let image = raster();
    let limits = SecurityLimits {
        max_content_size: cap,
        ..Default::default()
    };
    validate_png_encode_pages_individually(std::iter::once(&image), &limits)
        .expect_err("both explicit limits must refuse the page raster");
    let error = upright_raster_for_backend(
        &crate::extractors::pdf::ocr::rendering::PageSource::Png(Arc::new(encode_png(&image))),
        WIDTH,
        HEIGHT,
        90,
        PageOrientationHandling::RequiresUpright,
        Some(&limits),
    )
    .expect_err("both explicit limits must reject page decoding as well");
    assert!(error.to_string().contains("live image-processing bytes"));
}

async fn run_case_with_explicit_caps(
    doc: &xberg_native_pdf::PdfDocument,
    extraction_cap: usize,
    ocr_cap: usize,
) -> OcrRunResult<OcrPipelineOutput> {
    let pipeline: OcrPipelineConfig = serde_json::from_value(serde_json::json!({
        "stages": [{"backend": BACKEND, "priority": 1}],
    }))
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        security_limits: Some(SecurityLimits {
            max_content_size: extraction_cap,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: BACKEND.to_string(),
            security_limits: Some(SecurityLimits {
                max_content_size: ocr_cap,
                ..Default::default()
            }),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };
    Box::pin(run_ocr_pipeline_for_page(
        None,
        Some(&[raster()]),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        90,
        false,
        Some(72.0 / HEIGHT as f32),
        None,
        0,
        Some(DetachedOcrPage {
            document: doc,
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            stored_scan: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            orientation_retry: None,
        }),
    ))
    .await
}

async fn assert_recovery_uses_the_lower_explicit_cap(extraction_cap: usize, ocr_cap: usize) {
    assert_rotation_remains_a_decode_budget_failure(extraction_cap);
    assert_rotation_remains_a_decode_budget_failure(ocr_cap);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(AtomicUsize::new(usize::MAX));
    crate::plugins::register_ocr_backend(Arc::new(RecoveryBackend {
        calls: calls.clone(),
        cancel_during_recovery: None,
        observed_content_cap: Some(observed.clone()),
        mean_text_conf: None,
    }))
    .unwrap();
    let _guard = BackendGuard;
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_pdf()).unwrap();
    let output = run_case_with_explicit_caps(&doc, extraction_cap, ocr_cap)
        .await
        .expect("recover the original bounded JPEG after the PNG decode limit fails");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only one JPEG reaches the backend");
    assert_eq!(observed.load(Ordering::SeqCst), extraction_cap.min(ocr_cap));
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_backend_observes_the_lower_extraction_cap() {
    assert_recovery_uses_the_lower_explicit_cap(1_462_142, 1_462_143).await;
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_backend_observes_the_lower_ocr_cap() {
    assert_recovery_uses_the_lower_explicit_cap(1_462_143, 1_462_142).await;
}

fn embedded_jpeg_after_unsupported_image_on_second_page() -> Vec<u8> {
    let mut pdf = Document::load_mem(&embedded_image_after_blank_page()).unwrap();
    let page = pdf.get_pages()[&2];
    let jpeg = pdf
        .get_object(page)
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"XObject")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Im0")
        .unwrap()
        .as_reference()
        .unwrap();
    let mut skipped = pdf.get_object(jpeg).unwrap().as_stream().unwrap().clone();
    let mut encoded = skipped
        .content
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    encoded.push('>');
    skipped.set_content(encoded.into_bytes());
    skipped.dict.set(
        "Filter",
        vec![
            Object::Name(b"ASCIIHexDecode".to_vec()),
            Object::Name(b"DCTDecode".to_vec()),
        ],
    );
    let skipped = pdf.add_object(skipped);
    assert_ne!(
        skipped, jpeg,
        "the skipped and retained images are distinct source objects"
    );
    let content = pdf.add_object(Stream::new(
        dictionary! {},
        b"q 72 0 0 72 0 0 cm /Im0 Do /Im1 Do Q".to_vec(),
    ));
    let page = pdf.get_object_mut(page).unwrap().as_dict_mut().unwrap();
    page.set("Contents", content);
    page.set(
        "Resources",
        dictionary! { "XObject" => dictionary! { "Im0" => skipped, "Im1" => jpeg } },
    );
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

async fn assert_detached_image_preserves_source_identity(bytes: Vec<u8>, expected_index: usize) {
    let (_guard, calls) = register_backend();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap();
    assert_eq!(doc.page_count().unwrap(), 2);
    let handles = doc.page_image_handles(1).unwrap();
    assert_eq!(handles.len(), expected_index + 1);
    assert_eq!(handles[expected_index].paint_order, expected_index);
    assert_eq!(
        handles[expected_index].filter_chain,
        vec![xberg_native_pdf::PdfFilter::DCTDecode]
    );
    if expected_index > 0 {
        assert_eq!(
            handles[0].filter_chain.len(),
            2,
            "the first painted image has an unsupported outer filter"
        );
    }
    let output = run_case_with_image_capture(None, Some(&doc), 1, true)
        .await
        .expect("the original JPEG remains recoverable");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(output.5, vec![RECOVERED.to_string()]);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only the supported JPEG reaches OCR");
    let images = output.6.expect("recovered source image metadata");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].page_number, Some(2));
    assert_eq!(images[0].image_index, expected_index as u32);
    assert_eq!(
        images[0].source_path.as_deref(),
        Some(format!("xobject:page2:{expected_index}").as_str())
    );
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_refuses_a_page_whose_first_image_is_unsupported() {
    let (_guard, calls) = register_backend();
    let doc =
        xberg_native_pdf::PdfDocument::from_bytes(embedded_jpeg_after_unsupported_image_on_second_page()).unwrap();
    assert_eq!(doc.page_image_handles(1).unwrap().len(), 2);
    let error = run_case_with_image_capture(None, Some(&doc), 1, true)
        .await
        .err()
        .expect("recovering only the readable image would present a partial page as complete")
        .error
        .to_string();
    assert!(error.contains("live image-processing bytes"), "{error}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no image of an uncertified page reaches OCR"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_preserves_the_source_index_when_no_images_are_skipped() {
    assert_detached_image_preserves_source_identity(embedded_image_after_blank_page(), 0).await;
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_warning_reports_stage_failure_without_claiming_a_blank_raster() {
    let (_guard, calls) = register_backend();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_after_blank_page()).unwrap();
    let output = run_case(None, Some(&doc), 1)
        .await
        .expect("recover after the raster decode budget fails");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let document = output.3.expect("pipeline warnings remain attached to recovered text");
    let warnings = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains("embedded image bytes"))
        .collect::<Vec<_>>();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].source.as_ref(), "ocr");
    assert_eq!(
        warnings[0].message.as_ref(),
        "Page 2 contains 1 image XObject(s); OCR was retried on the embedded image bytes after all page OCR stages failed."
    );
    for inaccurate_claim in ["rendered blank", "could not draw"] {
        assert!(
            !warnings[0].message.contains(inaccurate_claim),
            "a valid nonblank raster exists"
        );
    }
}

#[tokio::test]
#[serial_test::serial]
async fn legacy_document_recovery_retains_its_existing_warning() {
    let (_guard, calls) = register_backend();
    let bytes = embedded_image_after_blank_page();
    let recovery = recover_pipeline_document_from_image_xobjects(
        Some(&bytes::Bytes::copy_from_slice(&bytes)),
        &ExtractionConfig::default(),
        &OcrConfig::default(),
        BACKEND,
    )
    .await
    .unwrap()
    .expect("the existing document recovery finds the second page's JPEG");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(recovery.warnings.len(), 1);
    assert_eq!(recovery.warnings[0].source.as_ref(), "ocr");
    assert_eq!(
        recovery.warnings[0].message.as_ref(),
        "Page 2 rendered blank but contains 1 image XObject(s) the PDF rasterizer could not draw; OCR was retried on the embedded image bytes."
    );
    assert_eq!(recovery.images.len(), 1);
    assert_eq!(
        recovery.images[0].description.as_deref(),
        Some("recovered from raw image XObject (embedded_jpeg) after the page rasterizer produced a blank page")
    );
}

#[tokio::test]
#[serial_test::serial]
async fn detached_recovery_image_description_reports_stage_failure_without_claiming_a_blank_raster() {
    let (_guard, calls) = register_backend();
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_after_blank_page()).unwrap();
    let output = run_case_with_image_capture(None, Some(&doc), 1, true)
        .await
        .expect("recover after a nonblank page raster's decode budget fails");
    assert_eq!(output.0, RECOVERED);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let images = output.6.expect("requested recovered source image metadata");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].page_number, Some(2));
    assert_eq!(images[0].source_path.as_deref(), Some("xobject:page2:0"));
    assert_eq!(
        images[0].description.as_deref(),
        Some("recovered from raw image XObject (embedded_jpeg) after all page OCR stages failed")
    );
}

#[tokio::test]
#[serial_test::serial]
async fn whole_document_recovery_applies_the_lower_explicit_decode_cap() {
    const TIGHT_CAP: usize = 2048;
    const ROOMY_CAP: usize = 8192;

    let (_guard, calls) = register_backend();
    let pdf = embedded_image_pdf();
    let document = xberg_native_pdf::PdfDocument::from_bytes(pdf.clone()).unwrap();
    let handles = document.page_image_handles(0).unwrap();
    let [image] = handles.as_slice() else {
        panic!("expected exactly one embedded JPEG");
    };
    let jpeg = image.raw_compressed_bytes_with_limit(TIGHT_CAP).unwrap();
    let security_limits = |max_content_size| SecurityLimits {
        max_content_size,
        ..Default::default()
    };
    let error =
        crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&jpeg, &security_limits(TIGHT_CAP))
            .expect_err("the JPEG fits its stored-byte cap but its decoded pixels do not");
    assert!(error.to_string().contains("Image dimensions 32x24 require"));

    for (outer, nested, expected) in [
        (Some(ROOMY_CAP), None, Some(RECOVERED)),
        (Some(TIGHT_CAP), None, None),
        (Some(TIGHT_CAP), Some(ROOMY_CAP), None),
        (Some(ROOMY_CAP), Some(TIGHT_CAP), None),
        (None, Some(TIGHT_CAP), None),
    ] {
        let config = ExtractionConfig {
            security_limits: outer.map(security_limits),
            ..Default::default()
        };
        let ocr = OcrConfig {
            security_limits: nested.map(security_limits),
            ..Default::default()
        };
        let recovered = recover_pipeline_document_from_image_xobjects(
            Some(&bytes::Bytes::copy_from_slice(&pdf)),
            &config,
            &ocr,
            BACKEND,
        )
        .await
        .unwrap();
        assert_eq!(
            recovered.as_ref().map(|outcome| outcome.text.as_str()),
            expected,
            "outer={outer:?}, nested={nested:?}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[tokio::test]
#[serial_test::serial]
async fn cancelled_whole_document_recovery_does_not_call_the_backend() {
    let (_guard, calls) = register_backend();
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();
    let config = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..Default::default()
    };
    let pdf = embedded_image_pdf();
    let result = recover_pipeline_document_from_image_xobjects(
        Some(&bytes::Bytes::copy_from_slice(&pdf)),
        &config,
        &OcrConfig::default(),
        BACKEND,
    )
    .await;
    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

fn two_jpeg_page_backend(
    cancel_during_recovery: Option<(crate::cancellation::CancellationToken, bool)>,
) -> (BackendGuard, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    crate::plugins::register_ocr_backend(Arc::new(RecoveryBackend {
        calls: calls.clone(),
        cancel_during_recovery,
        observed_content_cap: None,
        mean_text_conf: None,
    }))
    .unwrap();
    (BackendGuard, calls)
}

#[tokio::test]
#[serial_test::serial]
async fn recovery_stops_after_first_of_two_jpegs_on_cancellation() {
    let token = crate::cancellation::CancellationToken::new();
    let (_guard, calls) = two_jpeg_page_backend(Some((token.clone(), true)));
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_pdf_with_copies(2)).unwrap();
    let handles = doc.page_image_handles(0).unwrap();
    assert_eq!(
        handles.iter().map(|image| image.paint_order).collect::<Vec<_>>(),
        [0, 1]
    );
    let fallback_images =
        crate::pdf::native::images::page_ocr_fallback_image_bytes_with_limits(&doc, 0, &SecurityLimits::default());
    assert_eq!(fallback_images.len(), 2);
    let backend = crate::plugins::registry::get_ocr_backend_registry()
        .read()
        .get(BACKEND)
        .unwrap();
    let mut budget = crate::extractors::security::SecurityBudget::from_config(&ExtractionConfig::default());
    let result = super::super::rendering::recover_image_xobjects(
        &backend,
        &fallback_images,
        0,
        1,
        &OcrConfig::default(),
        XObjectRecoveryContext::with_budget(&mut budget, Some(&token)),
    )
    .await;
    assert!(token.is_cancelled());
    assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the second JPEG must not reach the backend after the first cancels"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn page_with_two_stored_jpegs_is_not_recovered_as_a_complete_page() {
    let (_guard, calls) = two_jpeg_page_backend(None);
    let pdf = embedded_image_pdf_with_copies(2);
    let doc = xberg_native_pdf::PdfDocument::from_bytes(pdf.clone()).unwrap();
    let config = ExtractionConfig::default();
    let ocr = OcrConfig::default();
    assert!(
        recover_pipeline_page_from_image_xobjects(&doc, 0, &config, &ocr, BACKEND)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        recover_pipeline_document_from_image_xobjects(
            Some(&bytes::Bytes::copy_from_slice(&pdf)),
            &config,
            &ocr,
            BACKEND
        )
        .await
        .unwrap()
        .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

async fn run_low_confidence_detached_case(discard: bool) -> (OcrRunResult<OcrPipelineOutput>, usize) {
    let calls = Arc::new(AtomicUsize::new(0));
    crate::plugins::register_ocr_backend(Arc::new(RecoveryBackend {
        calls: calls.clone(),
        cancel_during_recovery: None,
        observed_content_cap: None,
        mean_text_conf: Some(40.0),
    }))
    .unwrap();
    let _guard = BackendGuard;
    let doc = xberg_native_pdf::PdfDocument::from_bytes(embedded_image_pdf()).unwrap();
    let thresholds = crate::core::config::OcrQualityThresholds {
        discard_suspected_ocr_noise: discard,
        ..Default::default()
    };
    let result = run_case_with_thresholds(None, Some(&doc), 0, false, Some(thresholds)).await;
    (result, calls.load(Ordering::SeqCst))
}

/// After every stage fails, the pipeline's detached-page recovery keeps a low-confidence read
/// with the retained-noise warning when the caller keeps suspected noise.
#[tokio::test]
#[serial_test::serial]
async fn failed_pipeline_keeps_a_low_confidence_detached_read_with_a_warning() {
    let (result, calls) = run_low_confidence_detached_case(false).await;
    let output = result.unwrap_or_else(|failed| panic!("{:?}", failed.error));
    assert_eq!(calls, 1);
    assert_eq!(output.0, RECOVERED);
    let document = output
        .3
        .expect("the recovery warnings are attached to the recovered text");
    let noise_warnings = document
        .processing_warnings
        .iter()
        .filter(|warning| super::super::scoring::is_retained_noise_warning(warning))
        .collect::<Vec<_>>();
    assert_eq!(noise_warnings.len(), 1, "{:?}", document.processing_warnings);
    assert!(
        noise_warnings[0]
            .message
            .contains("mean confidence 40% of scale is below threshold"),
        "{:?}",
        noise_warnings[0]
    );
}

/// After every stage fails, the pipeline's detached-page recovery refuses a low-confidence read
/// when the caller discards suspected noise, so the page fails instead of returning it.
#[tokio::test]
#[serial_test::serial]
async fn failed_pipeline_refuses_a_low_confidence_detached_read_when_noise_is_discarded() {
    let (result, calls) = run_low_confidence_detached_case(true).await;
    let Err(failed) = result else {
        panic!("a discarded read left the page read");
    };
    assert_eq!(
        calls, 1,
        "the backend read the embedded image before the read was refused"
    );
    let error = failed.error.to_string();
    assert!(error.contains("All OCR pipeline backends failed"), "{error}");
}

#[path = "stored_jpeg_recovery_tests.rs"]
mod stored_jpeg_recovery_tests;
