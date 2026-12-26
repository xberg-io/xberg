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
const HEADER: &str = "ACME ANNUAL REPORT 2026";
const FIELD: &str = "Field 4:";
/// One body line for each page of the repeating layout. A page counts towards a running header only
/// when it holds at least 80 letters and digits outside its margin bands.
const BODIES: [&str; 3] = [
    "The harbour committee recorded one hundred arrivals and departures across the northern quays this evening.",
    "The orchard committee sent its autumn shipments north to markets in the valley towns before the first frost.",
    "The railway committee counted its departures west and compared the totals with the timetable printed last spring.",
];

/// A read of a page turned by `degrees`, with its boxes already in the raster of the page: 2400 by
/// 3200 pixels, four pixels to a point. Every layout is laid out where the text reads upright and
/// then turned into that raster.
struct SidewaysBackend {
    degrees: i64,
    /// Set for a read that repeats a running header and a mid-page line on every page.
    repeating: Option<std::sync::atomic::AtomicUsize>,
    /// Set for a read of two columns of text, given in column order.
    columns: bool,
}

const LEFT_COLUMN: [&str; 3] = [
    "Alder trees line the northern bank.",
    "Birch bark peels in thin white sheets.",
    "Cedar wood keeps insects away.",
];
const RIGHT_COLUMN: [&str; 3] = [
    "Dolphins follow the morning ferry.",
    "Eels return to the river in spring.",
    "Flounders rest on the sandy floor.",
];

/// A box of the upright text of a page turned by `degrees`, placed in the raster of the page.
fn into_raster(degrees: i64, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let (correction, upright_width, upright_height) = match degrees {
        90 => (270, 3200.0, 2400.0),
        270 => (90, 3200.0, 2400.0),
        _ => return (x0, y0, x1, y1),
    };
    let turn = |x, y| super::undo_auto_rotate_point(x, y, correction, upright_width, upright_height);
    let ((ax, ay), (bx, by)) = (turn(x0, y0), turn(x1, y1));
    (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by))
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
        // Upright, the page of a sideways read is 2400 pixels high rather than 3200.
        let middle = if matches!(self.degrees, 90 | 270) {
            1200.0
        } else {
            1600.0
        };
        let lines: Vec<_> = match &self.repeating {
            _ if self.columns => LEFT_COLUMN
                .iter()
                .zip([(200.0, 1100.0); 3])
                .chain(RIGHT_COLUMN.iter().zip([(1300.0, 2200.0); 3]))
                .enumerate()
                .map(|(index, (&text, (x0, x1)))| {
                    let y0 = 300.0 + 500.0 * (index % 3) as f64;
                    (text, into_raster(self.degrees, (x0, y0, x1, y0 + 60.0)))
                })
                .collect(),
            Some(reads) => [
                (HEADER, (400.0, 40.0, 1600.0, 100.0)),
                (
                    BODIES[reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) % BODIES.len()],
                    (400.0, 800.0, 2000.0, 900.0),
                ),
                (FIELD, (400.0, middle, 700.0, middle + 60.0)),
            ]
            .map(|(text, upright)| (text, into_raster(self.degrees, upright)))
            .to_vec(),
            None => [
                (FIRST, (400.0, 200.0, 2000.0, 300.0)),
                (SECOND, (400.0, 600.0, 1200.0, 700.0)),
            ]
            .map(|(text, upright)| (text, into_raster(self.degrees, upright)))
            .to_vec(),
        };
        let content = lines.iter().map(|(text, _)| *text).collect::<Vec<_>>().join("\n\n");
        for (text, (x0, y0, x1, y1)) in lines {
            let kind = ElementKind::OcrText {
                level: crate::types::OcrElementLevel::Line,
            };
            let mut element = InternalElement::text(kind, text, 0);
            element.bbox = Some(crate::types::BoundingBox { x0, y0, x1, y1 });
            document.push_element(element);
        }
        let mut read = crate::ExtractedDocument {
            content,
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

/// `count` pages of 600 by 800 points, each with a filled bar, so that none is blank.
fn marked_pages(count: usize) -> bytes::Bytes {
    use lopdf::{Document, Object, dictionary};
    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let mut kids: Vec<Object> = Vec::new();
    for _ in 0..count {
        let bar = lopdf::Stream::new(dictionary! {}, b"100 700 400 40 re f".to_vec());
        let content_id = document.add_object(bar);
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
        });
        kids.push(page_id.into());
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => count as i64,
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
    // A line that reads along the upright page stands along a side of the raster.
    for (degrees, expected) in [
        (
            90,
            [
                (FIRST, 525.0, 300.0, 550.0, 700.0),
                (SECOND, 425.0, 500.0, 450.0, 700.0),
            ],
        ),
        (
            270,
            [(FIRST, 50.0, 100.0, 75.0, 500.0), (SECOND, 150.0, 100.0, 175.0, 300.0)],
        ),
    ] {
        for output_format in [OutputFormat::Plain, OutputFormat::Markdown] {
            register_ocr_backend(Arc::new(SidewaysBackend {
                degrees,
                repeating: None,
                columns: false,
            }))
            .unwrap();
            let _guard = BackendGuard;
            let run = extract_mixed_ocr_native_with_single_block_pages(
                "",
                &boundaries,
                &[1],
                &[],
                &marked_pages(1),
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
            assert_eq!(boxes, expected, "{degrees} degrees, {output_format:?}");
        }
    }
}

/// A running header of pages read sideways is stripped as on upright pages, and a line repeated in
/// the middle of each page stays.
#[tokio::test]
#[serial_test::serial]
async fn repeated_furniture_of_pages_read_sideways_is_judged_in_page_points() {
    let boundaries: Vec<_> = (1..=3)
        .map(|page_number| crate::types::PageBoundary {
            byte_start: 0,
            byte_end: 0,
            page_number,
        })
        .collect();
    let mut texts_by_turn = Vec::new();
    for degrees in [0, 90, 270] {
        register_ocr_backend(Arc::new(SidewaysBackend {
            degrees,
            repeating: Some(std::sync::atomic::AtomicUsize::new(0)),
            columns: false,
        }))
        .unwrap();
        let _guard = BackendGuard;
        let run = extract_mixed_ocr_native_with_single_block_pages(
            "",
            &boundaries,
            &[1, 2, 3],
            &[],
            &marked_pages(3),
            &config(OutputFormat::Markdown),
            None,
        )
        .await
        .unwrap_or_else(|error| panic!("the pages read: {error:?}"));
        let mut texts: Vec<String> = run
            .output
            .2
            .values()
            .flat_map(|page| page.elements.iter().map(|element| element.text.clone()))
            .filter(|text| !text.is_empty())
            .collect();
        texts.sort();
        assert_eq!(
            texts.iter().filter(|text| *text == FIELD).count(),
            3,
            "{degrees}: {texts:?}"
        );
        assert!(
            texts.iter().filter(|text| *text == HEADER).count() < 3,
            "{degrees}: {texts:?}"
        );
        texts_by_turn.push(texts);
    }
    assert_eq!(texts_by_turn[1], texts_by_turn[0]);
    assert_eq!(texts_by_turn[2], texts_by_turn[0]);
}

/// Two columns of a page read sideways stand above one another in the raster; the document-wide pass
/// reads them where the text is upright, so they keep their column order.
#[tokio::test]
#[serial_test::serial]
async fn two_columns_of_a_page_read_sideways_stay_in_column_order() {
    let boundaries = [crate::types::PageBoundary {
        byte_start: 0,
        byte_end: 0,
        page_number: 1,
    }];
    let sentences: Vec<&str> = LEFT_COLUMN.into_iter().chain(RIGHT_COLUMN).collect();
    for degrees in [0, 90, 270] {
        register_ocr_backend(Arc::new(SidewaysBackend {
            degrees,
            repeating: None,
            columns: true,
        }))
        .unwrap();
        let _guard = BackendGuard;
        let run = extract_mixed_ocr_native_with_single_block_pages(
            "",
            &boundaries,
            &[1],
            &[],
            &marked_pages(1),
            &config(OutputFormat::Markdown),
            None,
        )
        .await
        .unwrap_or_else(|error| panic!("the page reads: {error:?}"));
        let text = run
            .output
            .2
            .values()
            .flat_map(|page| page.elements.iter().map(|element| element.text.as_str()))
            .collect::<Vec<_>>()
            .join(" ");
        let positions: Vec<Option<usize>> = sentences.iter().map(|sentence| text.find(sentence)).collect();
        assert!(positions.iter().all(Option::is_some), "{degrees}: {text:?}");
        assert!(positions.is_sorted(), "{degrees}: {text:?}");
    }
}
