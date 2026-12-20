use super::*;
use crate::core::config::{OcrConfig, OcrPipelineConfig};
use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
use crate::types::ExtractedDocument;
use crate::types::ocr_elements::{OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel};
use std::sync::{Arc, Mutex};

const BACKEND: &str = "paddle-like-requires-upright-stub";
const RAW_WIDTH: u32 = 400;
const RAW_HEIGHT: u32 = 200;

/// Stands in for `PaddleOcrBackend`: it declares `RequiresUpright`, records the raster it is
/// handed and reports one word box in the frame of that raster.
struct PaddleLikeBackend {
    seen_dimensions: Mutex<Vec<(u32, u32)>>,
}

impl Plugin for PaddleLikeBackend {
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
impl OcrBackend for PaddleLikeBackend {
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
    async fn process_image(&self, bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let decoded = image::load_from_memory(bytes).expect("the backend raster must decode");
        self.seen_dimensions
            .lock()
            .unwrap()
            .push((decoded.width(), decoded.height()));
        // A word that sits at (40, 20)-(100, 50) of the raw MediaBox raster lies at
        // (150, 40)-(180, 100) once that raster is turned 90 degrees clockwise.
        Ok(ExtractedDocument {
            content: "FIRST".to_string(),
            ocr_elements: Some(vec![OcrElement {
                text: "FIRST".into(),
                level: OcrElementLevel::Word,
                geometry: OcrBoundingGeometry::Quadrilateral {
                    points: [(150, 40), (180, 40), (180, 100), (150, 100)]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                },
                confidence: OcrConfidence {
                    detection: None,
                    recognition: 0.99,
                },
                ..Default::default()
            }]),
            ..Default::default()
        })
    }
}

struct BackendGuard;

impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = crate::plugins::unregister_ocr_backend(BACKEND);
    }
}

#[tokio::test]
#[serial_test::serial]
async fn paddle_receives_upright_raster_for_rotate_90() {
    let backend = Arc::new(PaddleLikeBackend {
        seen_dimensions: Mutex::new(Vec::new()),
    });
    crate::plugins::register_ocr_backend(backend.clone()).unwrap();
    let _guard = BackendGuard;

    let pipeline: OcrPipelineConfig = serde_json::from_value(serde_json::json!({
        "stages": [{"backend": BACKEND, "priority": 1}],
    }))
    .unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: BACKEND.to_string(),
            auto_rotate: None,
            element_config: Some(crate::types::OcrElementConfig {
                include_elements: true,
                min_level: OcrElementLevel::Word,
                ..Default::default()
            }),
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let raster = [image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        RAW_WIDTH,
        RAW_HEIGHT,
        image::Rgb([255, 255, 255]),
    ))];

    let output = Box::pin(run_ocr_pipeline_for_page(
        None,
        Some(&raster),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        90,
        false,
        Some(0.5),
        None,
        0,
        None,
    ))
    .await
    .expect("the stub backend reads the page");

    assert_eq!(
        *backend.seen_dimensions.lock().unwrap(),
        [(RAW_HEIGHT, RAW_WIDTH)],
        "the backend must see the page turned upright, with width and height swapped"
    );
    let elements = &output.2;
    assert_eq!(elements.len(), 1, "{elements:?}");
    let OcrBoundingGeometry::Quadrilateral { points } = &elements[0].geometry else {
        panic!("the quadrilateral geometry must survive the round trip")
    };
    let mut corners: Vec<[u32; 2]> = points.iter().map(|point| [point.x, point.y]).collect();
    corners.sort_unstable();
    assert_eq!(
        corners,
        [[40, 20], [40, 50], [100, 20], [100, 50]],
        "boxes must map back to the raw MediaBox raster"
    );
}
