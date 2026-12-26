//! Routing-only policy observations after real native-page PNG admission fails. ~keep
use super::super::{
    PageOcrHints, estimate_png_encode_page_peak_bytes, recover_pipeline_document_from_image_xobjects,
    run_ocr_pipeline_for_page, validate_png_encode_pages_individually,
};
use super::support::{Observed, Records, TEXT, fixture};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig};
use crate::extractors::security::SecurityLimits;
use crate::plugins::set::PluginSet;
use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
use crate::types::ExtractedDocument;
use std::sync::{Arc, Mutex};
use xberg_native_pdf::rendering::{ImageFormat, RenderOptions, render_page};

const PREFERRED: &str = "preferred-stage-routing-2339";
const SECONDARY: &str = "secondary-stage-routing-2339";
const CANCEL: &str = "post-cancel-routing-2339";

struct Observer {
    name: &'static str,
    records: Records,
    cancel: Option<crate::cancellation::CancellationToken>,
}

impl Plugin for Observer {
    fn name(&self) -> &str {
        self.name
    }
    fn version(&self) -> String {
        "1".to_string()
    }
    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }
    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl OcrBackend for Observer {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            page_orientation_handling: PageOrientationHandling::RequiresUpright,
            ..Default::default()
        }
    }
    async fn process_image(&self, bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
        self.records.lock().unwrap().push(Observed {
            bytes: bytes.to_vec(),
            config: config.clone(),
        });
        if let Some(token) = &self.cancel {
            token.cancel();
        }
        Ok(ExtractedDocument {
            content: TEXT.to_string(),
            ..Default::default()
        })
    }
}

fn observer(
    plugins: &PluginSet,
    name: &'static str,
    cancel: Option<crate::cancellation::CancellationToken>,
) -> Records {
    let records = Arc::new(Mutex::new(Vec::new()));
    plugins
        .register_ocr_backend(Arc::new(Observer {
            name,
            records: records.clone(),
            cancel,
        }))
        .expect("the observer registers");
    records
}

struct Frame {
    pdf: Vec<u8>,
    native: xberg_native_pdf::PdfDocument,
    original: Vec<u8>,
    raster: image::DynamicImage,
    cap: usize,
    source_dpi: f64,
    points_per_pixel: f32,
}

fn full_page_source() -> (Vec<u8>, xberg_native_pdf::PdfDocument, Vec<u8>) {
    let original = fixture(1, false);
    let mut pdf = lopdf::Document::load_mem(&original.bytes).unwrap();
    let pages = pdf.get_pages();
    assert_eq!(pages.len(), 1);
    pdf.get_object_mut(pages[&1])
        .unwrap()
        .as_dict_mut()
        .unwrap()
        .set("MediaBox", vec![0.into(), 0.into(), 32.into(), 24.into()]);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    let native = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).unwrap();
    assert_eq!(native.page_count().unwrap(), 1);
    assert_eq!(native.get_page_rotation(0).unwrap(), 0);
    assert_eq!(native.get_page_media_box(0).unwrap(), (0.0, 0.0, 32.0, 24.0));
    assert!(native.extract_text_auto(0).unwrap().trim().is_empty());
    let handles = native.page_image_handles(0).unwrap();
    assert_eq!(handles.len(), 1);
    assert_eq!(handles[0].paint_order, 0);
    assert_eq!((handles[0].width, handles[0].height), (32, 24));
    assert_eq!((handles[0].bbox.width, handles[0].bbox.height), (32.0, 24.0));
    assert_eq!(handles[0].filter_chain, vec![xberg_native_pdf::PdfFilter::DCTDecode]);
    assert_eq!(
        handles[0]
            .raw_compressed_bytes_with_limit(original.streams[0].len())
            .unwrap(),
        original.streams[0]
    );
    drop(handles);
    (bytes, native, original.streams.into_iter().next().unwrap())
}

fn encode_budget_controls(
    native: &xberg_native_pdf::PdfDocument,
    raster: &image::DynamicImage,
    original_len: usize,
) -> usize {
    let cap = usize::try_from(estimate_png_encode_page_peak_bytes(1, 1).unwrap()).unwrap() - 1;
    assert!(original_len < cap);
    let limits = SecurityLimits {
        max_content_size: cap,
        ..Default::default()
    };
    assert!(validate_png_encode_pages_individually(std::iter::once(raster), &limits).is_err());
    let error = xberg_native_pdf::rendering::render_png_page_with_dpi_budget(native, 0, 72, 1, cap)
        .err()
        .expect("actual native1DPI floor cannot fit this cap");
    assert!(
        matches!(error, xberg_native_pdf::Error::InvalidOperation(_)),
        "{error:?}"
    );
    let higher = SecurityLimits::default();
    assert!(higher.max_content_size > cap);
    validate_png_encode_pages_individually(std::iter::once(raster), &higher).unwrap();
    let (image, dpi) =
        xberg_native_pdf::rendering::render_png_page_with_dpi_budget(native, 0, 72, 72, higher.max_content_size)
            .unwrap();
    assert_eq!((image.width, image.height, dpi), (32, 24, 72));
    assert!(!image.data.is_empty());
    cap
}

fn frame() -> Frame {
    let (pdf, native, original) = full_page_source();
    let mut options = RenderOptions::default();
    options.dpi = 400;
    options.format = ImageFormat::Png;
    let rendered = render_page(&native, 0, &options).unwrap();
    assert_eq!((rendered.width, rendered.height), (178, 134));
    let (png, width, height) =
        crate::pdf::render::normalize_rendered_page_for_ocr(rendered.data, rendered.width, rendered.height, 0).unwrap();
    let raster = image::DynamicImage::ImageRgb8(image::load_from_memory(&png).unwrap().into_rgb8());
    assert_eq!((raster.width(), raster.height()), (width, height));
    assert!(
        raster
            .as_rgb8()
            .unwrap()
            .pixels()
            .any(|pixel| pixel.0.iter().all(|value| *value < 200)),
        "actual renderer paints the real source image"
    );
    let cap = encode_budget_controls(&native, &raster, original.len());
    Frame {
        pdf,
        native,
        original,
        raster,
        cap,
        source_dpi: 72.0 * f64::from(width) / 32.0,
        points_per_pixel: 32.0 / width as f32,
    }
}

fn pipeline(cap: usize, matching: bool, unavailable: bool) -> (ExtractionConfig, OcrPipelineConfig, serde_json::Value) {
    let preprocessing = serde_json::json!({
        "target_dpi":300,"deskew":false,"denoise":false,
        "contrast_enhance":true,"binarization_method":"none","invert_colors":false,"normalize_shaded_rows":false
    });
    let preferred = serde_json::json!({
        "backend":PREFERRED,"priority":100,"language":["fra"],
        "tesseract_config":{"psm":6},"preprocessing":preprocessing,
        "backend_options":{"route_marker":"preferred","source_dpi":72}
    });
    let mut stages = vec![
        preferred.clone(),
        serde_json::json!({
            "backend":SECONDARY,"priority":1,"language":["deu"],
            "backend_options":{"route_marker":"secondary","source_dpi":72}
        }),
    ];
    if unavailable {
        stages.push(serde_json::json!({
            "backend":"absent-preferred-stage-routing-2339","priority":1000,"language":["ita"],
            "backend_options":{"route_marker":"unavailable","source_dpi":72}
        }));
    }
    let pipeline: OcrPipelineConfig = serde_json::from_value(serde_json::json!({"stages":stages})).unwrap();
    let mut ocr: OcrConfig = if matching {
        serde_json::from_value(serde_json::json!({
            "backend":PREFERRED,"language":["fra"],"tesseract_config":preferred["tesseract_config"],
            "preprocessing":preferred["preprocessing"],
            "backend_options":preferred["backend_options"]
        }))
        .unwrap()
    } else {
        serde_json::from_value(serde_json::json!({
            "backend":PREFERRED,"language":["eng"],
            "backend_options":{"route_marker":"base","source_dpi":72}
        }))
        .unwrap()
    };
    ocr.security_limits = Some(SecurityLimits {
        max_content_size: cap,
        ..Default::default()
    });
    ocr.pipeline = Some(pipeline.clone());
    let config = ExtractionConfig {
        use_cache: false,
        security_limits: ocr.security_limits.clone(),
        ocr: Some(ocr),
        ..Default::default()
    };
    let expected = serde_json::json!({
        "tesseract_config": serde_json::from_value::<crate::types::TesseractConfig>(preferred["tesseract_config"].clone())
            .unwrap(),
        "preprocessing": serde_json::from_value::<crate::types::ImagePreprocessingConfig>(preferred["preprocessing"].clone())
            .unwrap(),
    });
    (config, pipeline, expected)
}

async fn assert_preferred(detached: bool, matching: bool, unavailable: bool) {
    let frame = frame();
    let plugins = PluginSet::cached_for_test();
    let primary = observer(&plugins, PREFERRED, None);
    let secondary = observer(&plugins, SECONDARY, None);
    let plugins = Arc::new(plugins);
    let (config, pipeline, expected_tesseract) = pipeline(frame.cap, matching, unavailable);
    let config = config.with_plugin_set(plugins.clone());
    assert_eq!(pipeline.stages.len(), if unavailable { 3 } else { 2 });
    if unavailable {
        assert!(plugins.ocr().read().get("absent-preferred-stage-routing-2339").is_err());
    }
    let images = [frame.raster];
    let shared_pdf = bytes::Bytes::copy_from_slice(&frame.pdf);
    let result = run_ocr_pipeline_for_page(
        if detached { None } else { Some(&shared_pdf) },
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        0,
        false,
        Some(frame.points_per_pixel),
        Some(PageOcrHints {
            source_dpi: Some(frame.source_dpi),
            known_full_page_scan: true,
            single_block_pages: None,
            native_page_layers: None,
            ..Default::default()
        }),
        0,
        Some(super::super::DetachedOcrPage {
            document: &frame.native,
            #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
            stored_scan: None,
            #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
            orientation_retry: None,
        }),
    )
    .await
    .expect("actual preparation failures reach existing final original-image retry");
    assert_eq!(result.0, TEXT);
    assert_eq!(result.5, vec![TEXT.to_string()]);
    assert!(
        secondary.lock().unwrap().is_empty(),
        "failed page stages must not call the secondary observer"
    );
    let calls = primary.lock().unwrap();
    assert_eq!(calls.len(), 1, "only the original-image retry can reach a backend");
    assert_eq!(calls[0].bytes, frame.original, "no page PNG or substituted source");
    let observed = &calls[0].config;
    assert_eq!(observed.security_limits.as_ref().unwrap().max_content_size, frame.cap);
    assert_eq!(observed.language, vec!["fra".to_string()]);
    let options = observed.backend_options.as_ref().unwrap();
    assert_eq!(options["route_marker"], "preferred");
    assert_eq!(
        options["source_dpi"].as_f64(),
        Some(72.0),
        "original source density, not rendered400DPI"
    );
    assert_eq!(options["use_cache"], false);
    assert_eq!(
        serde_json::json!({
            "tesseract_config": observed.tesseract_config,
            "preprocessing": observed.preprocessing,
        }),
        expected_tesseract
    );
}

#[tokio::test]
async fn whole_retry_uses_preferred_stage_policy_before_page_hints() {
    assert_preferred(false, false, false).await;
}

#[tokio::test]
async fn detached_retry_uses_preferred_stage_policy_before_page_hints() {
    assert_preferred(true, false, false).await;
}

#[tokio::test]
async fn unavailable_higher_priority_stage_does_not_supply_retry_policy() {
    assert_preferred(false, false, true).await;
}

#[tokio::test]
async fn matching_base_and_preferred_policy_is_a_transport_control() {
    assert_preferred(false, true, false).await;
}

#[tokio::test]
async fn whole_retry_discards_content_when_the_backend_cancels_during_await() {
    let frame = super::support::complete_fixture();
    let token = crate::cancellation::CancellationToken::new();
    let plugins = PluginSet::cached_for_test();
    let calls = observer(&plugins, CANCEL, Some(token.clone()));
    let (config, mut ocr) = super::support::config(16_384, 16_384);
    let mut config = config.with_plugin_set(Arc::new(plugins));
    ocr.backend = CANCEL.to_string();
    ocr.backend_options = Some(serde_json::json!({"source_dpi":72}));
    config.ocr = Some(ocr.clone());
    config.runtime.cancel_token = Some(token.clone());
    assert!(!token.is_cancelled());
    let result = recover_pipeline_document_from_image_xobjects(
        Some(&bytes::Bytes::copy_from_slice(&frame.bytes)),
        &config,
        &ocr,
        CANCEL,
    )
    .await;
    assert!(token.is_cancelled());
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].bytes, frame.streams[0]);
    assert!(
        matches!(result, Err(crate::XbergError::Cancelled)),
        "late successful text must not escape cancellation"
    );
}
