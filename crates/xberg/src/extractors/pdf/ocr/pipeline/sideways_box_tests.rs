use super::*;
use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OutputFormat};
use crate::ocr_metadata_keys::{
    OCR_AUTO_ROTATED_METADATA_KEY, OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, OCR_ORIENTATION_DEGREES_METADATA_KEY,
    OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY,
};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend, unregister_ocr_backend};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use std::sync::Arc;

const BACKEND: &str = "sideways-box-backend";
const FIRST: &str = "The harbour committee recorded one hundred arrivals this evening.";
const SECOND: &str = "The orchard committee sent its shipments north.";

/// A read of a page turned by `degrees`, with its boxes already in the raster of the page: 2400 by
/// 3200 pixels, four pixels to a point.
struct SidewaysBackend {
    degrees: i64,
}

impl Plugin for SidewaysBackend {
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
impl OcrBackend for SidewaysBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
    fn supports_language(&self, _: &str) -> bool {
        true
    }
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<crate::ExtractedDocument> {
        let mut document = InternalDocument::new("pdf");
        for (text, (x0, y0, x1, y1)) in [
            (FIRST, (400.0, 200.0, 2000.0, 300.0)),
            (SECOND, (400.0, 600.0, 1200.0, 700.0)),
        ] {
            let kind = ElementKind::OcrText {
                level: crate::types::OcrElementLevel::Line,
            };
            let mut element = InternalElement::text(kind, text, 0);
            element.bbox = Some(crate::types::BoundingBox { x0, y0, x1, y1 });
            document.push_element(element);
        }
        let mut read = crate::ExtractedDocument {
            content: format!("{FIRST}\n\n{SECOND}"),
            ocr_internal_document: Some(document),
            ..Default::default()
        };
        for (key, value) in [
            (OCR_AUTO_ROTATED_METADATA_KEY, serde_json::json!(true)),
            (OCR_BACKEND_ROTATION_UNDONE_METADATA_KEY, serde_json::json!(true)),
            (OCR_ORIENTATION_DEGREES_METADATA_KEY, serde_json::json!(self.degrees)),
            (OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY, serde_json::json!(2400)),
            (OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, serde_json::json!(3200)),
        ] {
            read.metadata.additional.insert(key.into(), value);
        }
        Ok(read)
    }
}

struct BackendGuard;
impl Drop for BackendGuard {
    fn drop(&mut self) {
        let _ = unregister_ocr_backend(BACKEND);
    }
}

/// One page of 600 by 800 points with a filled bar, so that it is not blank.
fn marked_page() -> bytes::Bytes {
    use lopdf::{Document, Object, dictionary};
    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let bar = lopdf::Stream::new(dictionary! {}, b"100 700 400 40 re f".to_vec());
    let content_id = document.add_object(bar);
    let page_id = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
    });
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the page saves");
    bytes.into()
}

fn config(output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND.to_owned(),
            pipeline: Some(OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: BACKEND.to_owned(),
                    priority: 100,
                    language: None,
                    tesseract_config: None,
                    paddle_ocr_settings: None,
                    vlm_config: None,
                    backend_options: None,
                }],
                quality_thresholds: crate::core::config::OcrQualityThresholds {
                    pipeline_min_quality: 0.0,
                    ..Default::default()
                },
            }),
            ..Default::default()
        }),
        output_format,
        use_cache: false,
        ..Default::default()
    }
}

#[tokio::test]
#[serial_test::serial]
async fn the_boxes_of_a_page_read_sideways_are_in_page_points() {
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: 0,
        page_number: 1,
    }];
    for degrees in [90, 270] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            register_ocr_backend(Arc::new(SidewaysBackend { degrees })).unwrap();
            let _guard = BackendGuard;
            let run = extract_mixed_ocr_native_with_single_block_pages(
                "",
                &boundaries,
                &[1],
                &[],
                &marked_page(),
                &config(output_format.clone()),
                None,
            )
            .await
            .unwrap_or_else(|error| panic!("the page reads: {error:?}"));
            let boxes: Vec<_> = run.output.2[&1]
                .elements
                .iter()
                .filter_map(|element| element.bbox.map(|b| (element.text.as_str(), b.x0, b.y0, b.x1, b.y1)))
                .collect();
            assert_eq!(
                boxes,
                [
                    (FIRST, 100.0, 725.0, 500.0, 750.0),
                    (SECOND, 100.0, 625.0, 300.0, 650.0)
                ],
                "{degrees} degrees, {output_format:?}"
            );
        }
    }
}
