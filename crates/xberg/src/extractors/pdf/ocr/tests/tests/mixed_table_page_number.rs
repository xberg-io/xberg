use super::{build_minimal_pdf_with_media_boxes, pdf_config_with_disabled_page_margins};
use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig, OcrPipelineStage, OutputFormat};
use crate::extractors::pdf::ocr::document::merge_structured_ocr_pages_into_internal_document;
use crate::extractors::pdf::ocr::pipeline::extract_mixed_ocr_native;
use crate::extractors::pdf::page_model::MixedOcrPages;
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::extraction::BoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::ocr_elements::OcrElementLevel;
use crate::types::{ExtractedDocument, PageBoundary, Table};
use std::sync::Arc;

const BACKEND: &str = "mixed-table-page-number";
const IN_TABLE: &str = "Quarterly inventory report north region";
const BESIDE_TABLE: &str = "Closing remark that only the page text holds";

/// The table as the backend reads it, in pixels of the 150 dpi raster of a 612 by 792 point page.
const TABLE_BOX: Option<BoundingBox> = Some(BoundingBox {
    x0: 0.0,
    y0: 0.0,
    x1: 1275.0,
    y1: 800.0,
});

/// The same table as the page keeps it: page points, origin at the bottom left.
const TABLE_BOX_IN_POINTS: BoundingBox = BoundingBox {
    x0: 0.0,
    y0: 408.0,
    x1: 612.0,
    y1: 792.0,
};

fn same_rectangle(found: Option<BoundingBox>, expected: BoundingBox) -> bool {
    found.is_some_and(|found| {
        [
            (found.x0, expected.x0),
            (found.y0, expected.y0),
            (found.x1, expected.x1),
            (found.y1, expected.y1),
        ]
        .iter()
        .all(|(a, b)| (a - b).abs() < 1e-3)
    })
}

/// The backend named as the only stage of a pipeline: the route that reads each page from its
/// raster, with the paragraphs in pixels and the page's tables in points.
fn pipeline_of_the_backend() -> OcrPipelineConfig {
    OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: BACKEND.to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: crate::core::config::OcrQualityThresholds::default(),
    }
}

struct TablePageBackend;

fn block(text: &str, y0: f64, y1: f64) -> InternalElement {
    sized_block(text, "11", y0, y1)
}

/// A line of the table's words that lies in the right half of the page, where the table's rectangle
/// in page points (612 wide) does not reach but its rectangle in the 1275 pixel raster does. The
/// document-wide pass drops the line only when it reads the table in the raster frame.
fn block_across(text: &str, x0: f64, x1: f64, y0: f64, y1: f64) -> InternalElement {
    let mut element = sized_block(text, "11", y0, y1);
    element.bbox = Some(BoundingBox { x0, y0, x1, y1 });
    element
}

fn sized_block(text: &str, font_size: &str, y0: f64, y1: f64) -> InternalElement {
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        text,
        0,
    );
    element.bbox = Some(BoundingBox {
        x0: 10.0,
        y0,
        x1: 400.0,
        y1,
    });
    element.attributes = Some([("x_fsize".to_string(), font_size.to_string())].into_iter().collect());
    element
}

#[async_trait::async_trait]
impl OcrBackend for TablePageBackend {
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn supports_language(&self, _: &str) -> bool {
        true
    }

    /// The text read has the table's words in the upper part of the page and one more line far
    /// below it. Both are read in raster pixels; the page keeps the table in points.
    async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
        let mut page = InternalDocument::new("test");
        // A larger line and several body lines give the document-wide pass font sizes to cluster.
        page.push_element(sized_block("Annual summary", "22", 100.0, 160.0));
        page.push_element(block_across(IN_TABLE, 700.0, 1200.0, 400.0, 440.0));
        page.push_element(block(BESIDE_TABLE, 1500.0, 1530.0));
        for (index, line) in [
            "First note of the page",
            "Second note of the page",
            "Third note of the page",
        ]
        .into_iter()
        .enumerate()
        {
            let top = 1540.0 + 30.0 * index as f64;
            page.push_element(block(line, top, top + 25.0));
        }
        Ok(ExtractedDocument {
            content: format!("{IN_TABLE}\n\n{BESIDE_TABLE}"),
            ocr_internal_document: Some(page),
            tables: vec![std::sync::Arc::new(Table {
                cells: vec![
                    vec!["Quarterly".into(), "inventory".into(), "report".into()],
                    vec!["north".into(), "region".into()],
                ],
                bounding_box: TABLE_BOX,
                ..Default::default()
            })],
            ..Default::default()
        })
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            document_processing: false,
            ..Default::default()
        }
    }
}

impl Plugin for TablePageBackend {
    fn name(&self) -> &str {
        BACKEND
    }

    fn version(&self) -> String {
        "1.0.0".into()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

fn native_three_page_document() -> InternalDocument {
    let mut document = InternalDocument::new("pdf");
    document.mime_type = "application/pdf".to_string();
    for page in 1..=3u32 {
        if page > 1 {
            document.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
        }
        document.push_element(
            InternalElement::text(ElementKind::Paragraph, format!("native page {page}"), 0).with_page(page),
        );
    }
    document
}

/// A three-page scan with the same table on every page. A page after the first is rebuilt as a
/// one-page document, and its table must be numbered as that page so the text that the table
/// holds is dropped: each word is written once, in every output format. Page 1 is the control for
/// the rebuild; in Markdown and HTML it is also the page that the document-wide pass reads.
#[tokio::test]
async fn mixed_ocr_writes_a_table_on_every_page_once() {
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([Arc::new(TablePageBackend)]);
    let pdf = build_minimal_pdf_with_media_boxes(&[(612, 792); 3]);
    let native = "native page 1\nnative page 2\nnative page 3";
    let bounds: Vec<PageBoundary> = (0..3usize)
        .map(|index| PageBoundary {
            page_number: index as u32 + 1,
            byte_start: index * 14,
            byte_end: index * 14 + 13,
        })
        .collect();
    let mut outputs = Vec::new();
    let routes_and_formats = [false, true].into_iter().flat_map(|through_pipeline| {
        [OutputFormat::Plain, OutputFormat::Markdown, OutputFormat::Html]
            .into_iter()
            .map(move |format| (through_pipeline, format))
    });
    for (through_pipeline, output_format) in routes_and_formats {
        let config = ExtractionConfig {
            ocr: Some(OcrConfig {
                backend: BACKEND.into(),
                pipeline: through_pipeline.then(pipeline_of_the_backend),
                ..Default::default()
            }),
            output_format: output_format.clone(),
            pdf_options: Some(pdf_config_with_disabled_page_margins()),
            ..Default::default()
        }
        .with_plugin_set(plugins.clone());
        outputs.push((
            (output_format, through_pipeline),
            extract_mixed_ocr_native(
                native,
                &bounds,
                &[1, 2, 3],
                &bytes::Bytes::copy_from_slice(&pdf),
                &config,
                None,
            )
            .await,
        ));
    }
    let mut failures: Vec<String> = Vec::new();
    for (format, output) in outputs {
        let MixedOcrPages {
            results_map: replacements,
            structured_pages: pages,
            ..
        } = output.unwrap();
        for page in [1u32, 2, 3] {
            let mut single = InternalDocument::new("test");
            let structured = pages
                .get(&page)
                .unwrap_or_else(|| panic!("{format:?}: page {page} was not read"));
            single.elements = structured.elements.clone();
            single.tables = structured.tables.clone();
            let rendered = crate::rendering::render_plain(&single);
            let (table_words, beside_words) = (
                rendered.matches("inventory").count(),
                rendered.matches("Closing remark").count(),
            );
            if (table_words, beside_words) != (1, 1) {
                failures.push(format!(
                    "{format:?} page {page}: table words {table_words}, beside words {beside_words}"
                ));
            }
            let boxes: Vec<_> = structured.tables.iter().map(|table| table.bounding_box).collect();
            if boxes.len() != 1 || !same_rectangle(boxes[0], TABLE_BOX_IN_POINTS) {
                failures.push(format!("{format:?} page {page}: table rectangle {boxes:?}"));
            }
        }
        let mut document = native_three_page_document();
        merge_structured_ocr_pages_into_internal_document(&mut document, &replacements, &pages);
        let numbers: Vec<u32> = document.tables.iter().map(|table| table.page_number).collect();
        if numbers != [1, 2, 3] {
            failures.push(format!("{format:?}: table page numbers {numbers:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
