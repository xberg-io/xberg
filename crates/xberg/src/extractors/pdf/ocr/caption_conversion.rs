use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat};
use crate::ocr::preprocessing::geometry_evidence::WordInventory;
use crate::ocr_receipt::{is_sparse_text_read, selected_processed_size};
use crate::security::SecurityLimits;
use crate::types::document_structure::ContentLayer;
use crate::types::formats::OcrTableBoundingBox;
use crate::types::internal::{ElementKind, InternalDocument, RelationshipTarget};
use crate::types::{BoundingBox, ExtractedDocument, OcrElement, OcrElementLevel, Table};

use super::caption_grid_proof::{CaptionPaintProof, MAX_ELEMENTS, certify_figure_caption_rows};
use super::rendering::PageBoxPt;
use crate::extractors::pdf::reconcile::span_edit::SpanEdit;

pub(super) struct CaptionRewrite {
    grid: String,
    prose: String,
    cells: Vec<Vec<String>>,
    bounds: BoundingBox,
    frame: (u32, u32),
    /// The MediaBox corner of the bound page, which `bounds` includes.
    page_origin: (f64, f64),
}

pub(super) fn eligible(config: &ExtractionConfig) -> bool {
    #[cfg(feature = "layout-types")]
    if config.layout.is_some() {
        return false;
    }
    // The rewrite turns a detected grid into prose and moves no word in or out. It is verified
    // for Plain output only, where the rendered bytes stay the same; in a structured format it
    // would replace a table block, which is not verified. ~keep
    config.output_format == OutputFormat::Plain
        && config.redaction.is_none()
        && !crate::image::dpi::images_block_is_set(config.images.as_ref())
        && config.ocr.as_ref().is_some_and(|ocr| {
            ocr.tesseract_config.is_none()
                && ocr.preprocessing.is_none()
                && ocr.element_config.is_none()
                && !ocr.numeric_repair
                && ocr.tesseract_languages() == ["eng"]
        })
}

pub(super) fn proof_limits(config: &ExtractionConfig, ocr: &OcrConfig) -> SecurityLimits {
    let mut limits = config.security_limits.clone().unwrap_or_default();
    if let Some(nested) = &ocr.security_limits {
        limits.max_content_size = limits.max_content_size.min(nested.max_content_size);
        limits.max_iterations = limits.max_iterations.min(nested.max_iterations);
    }
    limits
}

pub(super) fn capture(
    result: &ExtractedDocument,
    frame: (u32, u32),
    limits: &mut SecurityLimits,
    inventory: WordInventory,
) -> Option<(CaptionRewrite, CaptionPaintProof)> {
    probe_capture_input(result, frame, inventory);
    let [table] = result.tables.as_slice() else { return None };
    if result.document.is_some()
        || result.raw_ocr_source_frame.is_some()
        || !result.formulas.is_empty()
        || super::document::resolved_ocr_correction_degrees(&result.metadata).is_some_and(|angle| angle != 0)
    {
        return None;
    }
    if !is_sparse_text_read(result) || selected_processed_size(result) != Some(frame) {
        return None;
    }
    let bounds = table.bounding_box.as_ref()?;
    let pixel =
        |value: f64| (value >= 0.0 && value <= f64::from(u32::MAX) && value.fract() == 0.0).then_some(value as u32);
    let region = OcrTableBoundingBox {
        left: pixel(bounds.x0)?,
        top: pixel(bounds.y0)?,
        right: pixel(bounds.x1)?,
        bottom: pixel(bounds.y1)?,
    };
    let elements = Some(result.ocr_elements.as_slice()).filter(|items| !items.is_empty())?;
    if !has_complete_iterator_words(elements, inventory, &mut limits.max_iterations) {
        return None;
    }
    let page = elements.first()?.page_number;
    let proof = certify_figure_caption_rows(&table.cells, page, region, elements, frame, limits)?;
    const MAX_CAPTION_BYTES: usize = 16 * 1024;
    let rendered = crate::table_to_markdown(table);
    let grid = rendered.trim_end_matches('\n');
    if grid.is_empty() || grid.len() > limits.max_content_size.min(MAX_CAPTION_BYTES) {
        return None;
    }
    let prose = proof.lines().join("\n");
    let candidate = (prose.len() <= grid.len()).then(|| {
        (
            CaptionRewrite {
                grid: grid.to_owned(),
                prose,
                cells: table.cells.clone(),
                bounds: *bounds,
                frame,
                page_origin: (0.0, 0.0),
            },
            proof.paint,
        )
    });
    if let Some((rewrite, _)) = &candidate {
        probe_text("capture-grid", page, &rewrite.grid);
        probe_text("capture-prose", page, &rewrite.prose);
    }
    candidate
}

fn capture_probe_enabled() -> bool {
    std::env::var("XBERG_5856_CAPTION_CAPTURE_PROBE").is_ok_and(|value| value == "1")
}

pub(super) fn probe_text(stage: &str, page: u32, text: &str) {
    if !capture_probe_enabled() {
        return;
    }
    let lines = text.lines().count();
    let paragraphs = text.split("\n\n").filter(|part| !part.is_empty()).count();
    eprintln!(
        "xberg_caption_capture event=text stage={stage} page={page} bytes={} lines={lines} paragraphs={paragraphs} digest={}",
        text.len(),
        blake3::hash(text.as_bytes()),
    );
}

fn probe_capture_input(result: &ExtractedDocument, frame: (u32, u32), inventory: WordInventory) {
    if !capture_probe_enabled() {
        return;
    }
    let receipt = result.ocr_read_receipt;
    let selected = selected_processed_size(result);
    let route = result
        .ocr_elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .filter_map(|element| {
            element
                .backend_metadata
                .get("backend")
                .and_then(serde_json::Value::as_str)
        })
        .find_map(|backend| match backend {
            "tesseract-iterator" => Some("tesseract-iterator"),
            "paddle" => Some("paddle"),
            _ => None,
        })
        .unwrap_or("other-or-missing");
    let words = result
        .ocr_elements
        .iter()
        .filter(|element| element.level == OcrElementLevel::Word)
        .count();
    eprintln!(
        "xberg_caption_capture event=input page={} route={route} frame={}x{} typed_receipt={} selected_frame_present={} selected_frame={}x{} typed_psm={} metadata_psm={} tables={} formulas={} elements={} words={} inventory_words={} inventory_skipped={} has_document={} has_raw_frame={}",
        result.ocr_elements.first().map_or(0, |element| element.page_number),
        frame.0,
        frame.1,
        u8::from(receipt.is_some()),
        u8::from(selected.is_some()),
        selected.map_or(0, |size| size.0),
        selected.map_or(0, |size| size.1),
        receipt.and_then(|value| value.psm).map_or(-1, i32::from),
        crate::ocr_receipt::psm_text(&result.metadata)
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(-1),
        result.tables.len(),
        result.formulas.len(),
        result.ocr_elements.len(),
        words,
        inventory.count,
        inventory.skipped,
        u8::from(result.document.is_some()),
        u8::from(result.raw_ocr_source_frame.is_some()),
    );
}

pub(super) async fn verify_paint(
    candidate: Option<(CaptionRewrite, CaptionPaintProof)>,
    raster: crate::extractors::image::OcrPage,
    retained: usize,
    limits: SecurityLimits,
    cancel: Option<crate::cancellation::CancellationToken>,
) -> Option<CaptionRewrite> {
    let (rewrite, proof) = candidate?;
    match tokio::task::spawn_blocking(move || {
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return false;
        }
        let Ok(encoded) = raster.encoded() else {
            return false;
        };
        // Encoding caches a PNG inside a raster page and that PNG stays retained with the page, so
        // the page's bytes are read only after the encode, never before. ~keep
        retained
            .checked_add(raster.held_bytes())
            .is_some_and(|retained| proof.certify(&encoded, rewrite.frame, retained, &limits))
    })
    .await
    {
        Ok(true) => Some(rewrite),
        Ok(false) => None,
        Err(error) => {
            tracing::warn!(%error, "Unable to verify PDF caption source pixels");
            None
        }
    }
}

fn has_complete_iterator_words(elements: &[OcrElement], inventory: WordInventory, work: &mut usize) -> bool {
    if elements.len() > MAX_ELEMENTS
        || inventory.skipped != 0
        || inventory.count == 0
        || inventory.count > elements.len()
    {
        return false;
    }
    let Some(remaining) = work.checked_sub(elements.len()) else {
        return false;
    };
    *work = remaining;
    let mut count = 0;
    for word in elements.iter().filter(|element| element.level == OcrElementLevel::Word) {
        if word.backend_metadata.get("backend").and_then(serde_json::Value::as_str) != Some("tesseract-iterator") {
            return false;
        }
        count += 1;
    }
    count == inventory.count
}

impl CaptionRewrite {
    pub(super) fn bind_page(mut self, raster: (u32, u32), page_box: PageBoxPt) -> Option<Self> {
        let (page_width, page_height) = (page_box.width(), page_box.height());
        if self.frame != raster
            || raster.0 == 0
            || raster.1 == 0
            || !page_width.is_finite()
            || !page_height.is_finite()
            || page_width <= 0.0
            || page_height <= 0.0
        {
            return None;
        }
        let mut geometry = Table {
            bounding_box: Some(self.bounds),
            ..Default::default()
        };
        super::document::rescale_ocr_bboxes_to_page_box(
            None,
            std::slice::from_mut(&mut geometry),
            raster.0,
            raster.1,
            page_box,
        );
        self.bounds = geometry.bounding_box?;
        self.page_origin = (
            f64::from(page_box.llx.min(page_box.urx)),
            f64::from(page_box.lly.min(page_box.ury)),
        );
        Some(self)
    }

    pub(super) fn matches_selected(&self, result: &ExtractedDocument) -> bool {
        matches!(result.tables.as_slice(), [table] if self.owns(table))
            && result.raw_ocr_source_frame.is_none()
            && super::document::resolved_ocr_correction_degrees(&result.metadata).is_none_or(|angle| angle == 0)
    }

    fn owns(&self, table: &Table) -> bool {
        table.bounding_box == Some(self.bounds)
            && table.cells == self.cells
            && crate::table_to_markdown(table).trim_end_matches('\n') == self.grid
            && table
                .columns
                .as_ref()
                .is_none_or(|columns| self.cells.first() == Some(columns))
            && table.cell_styles.is_empty()
    }

    fn grid_range(&self, text: &str) -> Option<std::ops::Range<usize>> {
        if self.grid.is_empty() {
            return None;
        }
        let mut matches = text.match_indices(&self.grid);
        let (start, matched) = matches.next()?;
        let end = start + matched.len();
        (matches.next().is_none()
            && (start == 0 || text.as_bytes()[start - 1] == b'\n')
            && (end == text.len() || text.as_bytes()[end] == b'\n'))
            .then_some(start..end)
    }

    /// The edits that write the caption as prose in place of its grid, or `None` when the read
    /// no longer holds the grid as certified.
    pub(super) fn edits(&self, document: &InternalDocument, text: &str, page: u32) -> Option<Vec<SpanEdit>> {
        let range = self.grid_range(text)?;
        let mut candidates = document.tables.iter().enumerate().filter(|(_, table)| self.owns(table));
        let (index, table) = candidates.next()?;
        if candidates.next().is_some()
            || table.page_number != page
            || table.table_id.as_ref().is_some_and(|id| {
                document
                    .tables
                    .iter()
                    .enumerate()
                    .any(|(other, table)| other != index && table.table_id.as_ref() == Some(id))
            })
        {
            return None;
        }
        let mut owners = document.elements.iter().enumerate().filter(
            |(_, element)| matches!(element.kind, ElementKind::Table { table_index } if table_index as usize == index),
        );
        let (owner, node) = owners.next()?;
        if owners.next().is_some()
            || node.page != Some(page)
            || node.bbox != Some(self.bounds)
            || node.layer != ContentLayer::Body
            || node.depth != 0
            || !node.text.is_empty()
            || !node.annotations.is_empty()
            || node.attributes.is_some()
            || node.anchor.is_some()
            || document.relationships.iter().any(|relationship| {
                relationship.source as usize == owner
                    || matches!(relationship.target, RelationshipTarget::Index(target) if target as usize == owner)
            })
        {
            return None;
        }
        let flattened = crate::rendering::common::render_table_plain(&table.cells);
        let plain = flattened.strip_suffix('\n')?.to_owned();
        // A table's box is in user space; a text box of an OCR read starts at the MediaBox corner. ~keep
        let (x, y) = self.page_origin;
        Some(vec![
            SpanEdit::Text {
                range,
                replacement: self.prose.clone(),
            },
            SpanEdit::TableAsParagraph {
                table: index,
                element: owner,
                text: plain,
                bbox: BoundingBox {
                    x0: self.bounds.x0 - x,
                    y0: self.bounds.y0 - y,
                    x1: self.bounds.x1 - x,
                    y1: self.bounds.y1 - y,
                },
            },
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::pdf::reconcile::span_edit::{self, ReadSurfaces};
    use crate::ocr_metadata_keys::{OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY, OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY};
    use crate::types::internal::InternalElement;

    fn apply(rewrite: &CaptionRewrite, document: &mut InternalDocument, text: &mut String, page: u32) -> Option<()> {
        let edits = rewrite.edits(document, text, page)?;
        span_edit::apply(
            ReadSurfaces {
                text,
                words: None,
                document: Some(document),
            },
            edits,
        );
        Some(())
    }

    #[test]
    fn a_certified_caption_grid_becomes_one_text_edit_and_one_paragraph_edit() {
        let (document, caption, page) = document();
        let edits = caption.edits(&document, &page, 9).expect("the grid is certified");
        let start = page.find(&caption.grid).expect("the page holds the grid");
        assert!(matches!(
            edits.as_slice(),
            [
                SpanEdit::Text { range, replacement },
                SpanEdit::TableAsParagraph { table: 0, bbox, .. },
            ] if *range == (start..start + caption.grid.len())
                && *replacement == caption.prose
                && *bbox == caption.bounds
        ));
    }

    #[test]
    fn caching_does_not_change_whether_a_caption_can_be_rewritten() {
        for use_cache in [false, true] {
            let config = ExtractionConfig {
                use_cache,
                output_format: OutputFormat::Plain,
                ocr: Some(OcrConfig::default()),
                ..Default::default()
            };
            assert!(eligible(&config), "use_cache={use_cache}");
        }
    }

    fn document() -> (InternalDocument, CaptionRewrite, String) {
        let cells = vec![
            vec!["Figure 4:".into(), "A caption".into()],
            vec!["Continues here.".into(), String::new()],
        ];
        let grid = "| Figure 4: | A caption |\n| --- | --- |\n| Continues here. |  |";
        let caption = CaptionRewrite {
            grid: grid.to_owned(),
            prose: "Figure 4: A caption\nContinues here.".into(),
            cells: cells.clone(),
            bounds: BoundingBox {
                x0: 5.0,
                y0: 10.0,
                x1: 50.0,
                y1: 20.0,
            },
            frame: (100, 100),
            page_origin: (0.0, 0.0),
        };
        let mut document = InternalDocument::new("pdf");
        let table_index = document.push_table(Table {
            cells,
            page_number: 9,
            bounding_box: Some(caption.bounds),
            ..Default::default()
        });
        let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(9);
        element.bbox = Some(caption.bounds);
        document.push_element(element);
        let table_index = document.push_table(Table {
            cells: vec![
                vec!["Invoice".into(), "Total".into()],
                vec!["1042".into(), "385.20".into()],
                vec!["3124".into(), "15.00".into()],
            ],
            page_number: 9,
            ..Default::default()
        });
        document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(9));
        (document, caption, format!("Before\n\n{grid}\n\nAfter"))
    }

    #[test]
    fn a_rotation_request_keeps_the_caption_rewrite() {
        for auto_rotate in [None, Some(false), Some(true)] {
            let config = ExtractionConfig {
                use_cache: false,
                output_format: OutputFormat::Plain,
                ocr: Some(OcrConfig {
                    auto_rotate,
                    ..Default::default()
                }),
                ..Default::default()
            };
            assert!(eligible(&config), "{auto_rotate:?}");
        }
    }

    #[test]
    fn replaces_caption_in_place_and_keeps_a_distinct_numeric_table_and_plain_bytes() {
        let (mut doc, proof, mut page) = document();
        let initial = crate::rendering::render_plain(&doc);
        let invoice = serde_json::to_value(&doc.tables[1]).unwrap();
        assert!(apply(&proof, &mut doc, &mut page, 9).is_some());
        assert_eq!(page, "Before\n\nFigure 4: A caption\nContinues here.\n\nAfter");
        assert_eq!(crate::rendering::render_plain(&doc), initial);
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(serde_json::to_value(&doc.tables[0]).unwrap(), invoice);
        assert!(matches!(doc.elements[0].kind, ElementKind::Paragraph));
        assert!(matches!(doc.elements[1].kind, ElementKind::Table { table_index: 0 }));
    }

    #[test]
    fn the_rewritten_paragraph_box_starts_at_the_media_box_corner() {
        for lly in [0.0_f32, 100.0] {
            let (mut doc, proof, mut page) = document();
            let proof = proof
                .bind_page(
                    (100, 100),
                    PageBoxPt {
                        llx: 0.0,
                        lly,
                        urx: 100.0,
                        ury: lly + 100.0,
                    },
                )
                .expect("the raster of the read");
            doc.tables[0].bounding_box = Some(proof.bounds);
            doc.elements[0].bbox = Some(proof.bounds);

            assert!(apply(&proof, &mut doc, &mut page, 9).is_some());

            let paragraph = BoundingBox {
                x0: 5.0,
                y0: 80.0,
                x1: 50.0,
                y1: 90.0,
            };
            assert_eq!(doc.elements[0].bbox, Some(paragraph), "lly {lly}");
        }
    }

    fn captured_result() -> (ExtractedDocument, WordInventory, (u32, u32)) {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/ocr_caption_2530/p9-iterator.json"
        ))
        .unwrap();
        let ocr_table: crate::types::formats::OcrTable = serde_json::from_value(fixture["table"].clone()).unwrap();
        let mut elements: Vec<OcrElement> = serde_json::from_value(fixture["elements"].clone()).unwrap();
        let mut count = 0;
        for word in elements
            .iter_mut()
            .filter(|element| element.level == OcrElementLevel::Word)
        {
            word.backend_metadata
                .insert("backend".into(), "tesseract-iterator".into());
            count += 1;
        }
        let frame = (2586, 3346);
        let region = ocr_table.bounding_box.unwrap();
        let table = Table {
            cells: ocr_table.cells,
            page_number: ocr_table.page_number,
            bounding_box: Some(BoundingBox {
                x0: f64::from(region.left),
                y0: f64::from(region.top),
                x1: f64::from(region.right),
                y1: f64::from(region.bottom),
            }),
            ..Default::default()
        };
        let mut result = ExtractedDocument {
            tables: vec![std::sync::Arc::new(table)],
            ocr_elements: elements,
            ..Default::default()
        };
        let additional = &mut result.metadata.additional;
        additional.insert("psm".into(), "11".into());
        additional.insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), frame.0.into());
        additional.insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), frame.1.into());
        (result, WordInventory { count, skipped: 0 }, frame)
    }

    #[test]
    fn captures_a_certified_wrapped_caption_as_its_source_lines() {
        let (result, inventory, frame) = captured_result();
        let mut limits = SecurityLimits::default();
        let (rewrite, _) = capture(&result, frame, &mut limits, inventory)
            .expect("a certified wrapped caption must reach the conversion");
        let lines: Vec<_> = result
            .ocr_elements
            .iter()
            .filter(|element| element.level == OcrElementLevel::Line)
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(lines.len(), 6);
        assert_eq!(rewrite.prose, lines.join("\n"));
        assert_eq!(
            rewrite.grid,
            crate::table_to_markdown(&result.tables[0]).trim_end_matches('\n')
        );
        assert_eq!(rewrite.cells, result.tables[0].cells);

        let mut untrusted = result.clone();
        untrusted.metadata.additional.insert("psm".into(), "3".into());
        assert!(capture(&untrusted, frame, &mut SecurityLimits::default(), inventory).is_none());

        crate::ocr_receipt::set_processed_size(&mut untrusted.metadata.additional, frame.0 / 2, frame.1 / 2);
        untrusted.ocr_read_receipt = Some(crate::ocr_receipt::OcrReadReceipt {
            processed_size: Some(frame),
            psm: Some(11),
            ..Default::default()
        });
        let (native, _) = capture(&untrusted, frame, &mut SecurityLimits::default(), inventory)
            .expect("caption proof follows the native sparse read's frame");
        assert_eq!(native.prose, rewrite.prose);
        assert_eq!(native.cells, rewrite.cells);
    }

    async fn paint_verified(
        (result, inventory, frame): &(ExtractedDocument, WordInventory, (u32, u32)),
        rgb: &[u8],
        png: Option<std::sync::Arc<Vec<u8>>>,
        max_content_size: usize,
    ) -> bool {
        let raster = match png {
            Some(png) => crate::plugins::OcrRaster::from_rgb8_with_png(rgb.to_vec(), frame.0, frame.1, png),
            None => crate::plugins::OcrRaster::from_rgb8(rgb.to_vec(), frame.0, frame.1),
        }
        .unwrap();
        let candidate = capture(result, *frame, &mut SecurityLimits::default(), *inventory);
        let limits = SecurityLimits {
            max_content_size,
            ..SecurityLimits::default()
        };
        verify_paint(candidate, std::sync::Arc::new(raster).into(), 0, limits, None)
            .await
            .is_some()
    }

    /// Verifying a raster page encodes it, and the PNG that encode caches stays retained with the page.
    /// The retained bytes are therefore read after the encode: the smallest budget that verifies a page
    /// whose PNG is not yet made equals the one for the same page with its PNG already cached.
    #[tokio::test]
    async fn counts_the_png_an_uncached_raster_caches_while_it_is_verified() {
        let captured = captured_result();
        let frame = captured.2;
        let rgb = vec![255u8; frame.0 as usize * frame.1 as usize * 3];
        let png = crate::plugins::OcrRaster::from_rgb8(rgb.clone(), frame.0, frame.1)
            .unwrap()
            .encoded_png()
            .unwrap();
        let generous = rgb.len() * 8;
        assert!(
            paint_verified(&captured, &rgb, Some(png.clone()), generous).await,
            "a blank raster under a generous budget must verify"
        );
        let smallest = async |cached: bool| {
            let (mut refused, mut admitted) = (0, generous);
            while admitted - refused > 1 {
                let middle = refused + (admitted - refused) / 2;
                if paint_verified(&captured, &rgb, cached.then(|| png.clone()), middle).await {
                    admitted = middle;
                } else {
                    refused = middle;
                }
            }
            admitted
        };
        let cached = smallest(true).await;
        assert_eq!(smallest(false).await, cached);
    }

    #[test]
    fn rejects_omitted_or_untrusted_iterator_words_and_typed_skips() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/ocr_caption_2530/p9-iterator.json"
        ))
        .unwrap();
        let mut elements: Vec<OcrElement> = serde_json::from_value(fixture["elements"].clone()).unwrap();
        // The compact geometry fixture omits per-word backend metadata. Give its
        // test words the stock provenance marker before testing transport loss.
        let mut count = 0;
        for word in elements
            .iter_mut()
            .filter(|element| element.level == OcrElementLevel::Word)
        {
            word.backend_metadata
                .insert("backend".into(), "tesseract-iterator".into());
            count += 1;
        }
        let complete = WordInventory { count, skipped: 0 };
        assert_eq!(count, 85);
        let mut work = elements.len();
        assert!(has_complete_iterator_words(&elements, complete, &mut work));
        assert_eq!(work, 0);
        assert!(!has_complete_iterator_words(&elements, complete, &mut work));
        let oversized = vec![elements[0].clone(); MAX_ELEMENTS + 1];
        let mut work = MAX_ELEMENTS + 1;
        assert!(!has_complete_iterator_words(&oversized, complete, &mut work));
        assert_eq!(work, MAX_ELEMENTS + 1);
        let mut work = SecurityLimits::default().max_iterations;
        assert!(!has_complete_iterator_words(
            &elements,
            WordInventory { count, skipped: 1 },
            &mut work,
        ));
        let endpoint = elements.iter().rposition(|e| e.level == OcrElementLevel::Word).unwrap();
        let mut endpoint_word = elements.remove(endpoint);
        assert!(!has_complete_iterator_words(&elements, complete, &mut work));
        endpoint_word.backend_metadata.remove("backend");
        elements.insert(endpoint, endpoint_word);
        assert!(!has_complete_iterator_words(&elements, complete, &mut work));
    }

    #[test]
    fn caption_budget_uses_both_nested_limits_and_outer_defaults() {
        let mut config = ExtractionConfig::default();
        let defaults = SecurityLimits::default();
        let ocr = OcrConfig {
            security_limits: Some(SecurityLimits {
                max_content_size: defaults.max_content_size + 1,
                max_iterations: 10,
                ..defaults.clone()
            }),
            ..Default::default()
        };
        let effective = proof_limits(&config, &ocr);
        assert_eq!(effective.max_content_size, defaults.max_content_size);
        assert_eq!(effective.max_iterations, 10);

        config.security_limits = Some(SecurityLimits {
            max_content_size: 4096,
            ..defaults
        });
        assert_eq!(proof_limits(&config, &ocr).max_content_size, 4096);
        assert_eq!(proof_limits(&config, &OcrConfig::default()).max_content_size, 4096);
    }

    #[test]
    fn binds_only_to_the_selected_ocr_table_in_its_original_frame() {
        let (mut doc, proof, _) = document();
        let mut selected = ExtractedDocument {
            tables: vec![std::sync::Arc::new(doc.tables.remove(0))],
            ..Default::default()
        };
        assert!(proof.matches_selected(&selected));
        std::sync::Arc::make_mut(&mut selected.tables[0])
            .bounding_box
            .as_mut()
            .unwrap()
            .y0 += 1.0;
        assert!(!proof.matches_selected(&selected));
    }

    #[test]
    fn rejects_displaced_table_asset_and_node_without_modifying_either() {
        for (table_dx, node_dx) in [(5.0, 0.0), (0.0, 5.0), (5.0, 5.0)] {
            let (mut doc, proof, mut page) = document();
            doc.tables[0].bounding_box.as_mut().unwrap().x0 += table_dx;
            doc.elements[0].bbox.as_mut().unwrap().x0 += node_dx;
            let original = serde_json::to_value(&doc).unwrap();
            let original_page = page.clone();
            assert!(apply(&proof, &mut doc, &mut page, 9).is_none());
            assert_eq!(serde_json::to_value(&doc).unwrap(), original);
            assert_eq!(page, original_page);
        }
    }

    #[test]
    fn refuses_a_shared_table_asset_identifier_or_relationship() {
        for shared_identifier in [false, true] {
            let (mut doc, proof, mut page) = document();
            if shared_identifier {
                doc.tables[0].table_id = Some("table-1".into());
                doc.tables[1].table_id = Some("table-1".into());
            } else {
                doc.relationships.push(crate::types::internal::Relationship {
                    source: 1,
                    target: RelationshipTarget::Index(0),
                    kind: crate::types::internal::RelationshipKind::Caption,
                });
            }
            let original = serde_json::to_value(&doc).unwrap();
            let original_page = page.clone();
            assert!(apply(&proof, &mut doc, &mut page, 9).is_none());
            assert_eq!(serde_json::to_value(&doc).unwrap(), original);
            assert_eq!(page, original_page);
        }
    }

    #[test]
    fn leaves_ambiguous_page_text_and_a_different_attempt_unchanged() {
        for different_attempt in [false, true] {
            let (mut doc, proof, mut page) = document();
            if different_attempt {
                doc.tables[0].cells[1][0].push('!');
            } else {
                page.push_str("\n\n");
                page.push_str(&proof.grid);
            }
            let original = serde_json::to_value(&doc).unwrap();
            let original_page = page.clone();
            assert!(apply(&proof, &mut doc, &mut page, 9).is_none());
            assert_eq!(serde_json::to_value(&doc).unwrap(), original);
            assert_eq!(page, original_page);
        }
    }
}
