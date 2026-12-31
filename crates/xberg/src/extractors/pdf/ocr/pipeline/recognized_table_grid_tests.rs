use super::*;
use crate::ocr::layout_assembly::{RejectedTableRegion, metadata_tests::recognized_fixture};
use crate::types::internal::table_grid::{TableGridSidecar, attach_recognized_table_grids, retained_grid};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, NATIVE_TABLE_GRID_ATTRIBUTE};
use crate::types::{BoundingBox, Table};

fn bbox(x0: f64, y0: f64, x1: f64, y1: f64) -> BoundingBox {
    BoundingBox { x0, y0, x1, y1 }
}

fn recognized(
    frame: RecognizedTableFrame,
    header_rows: usize,
    span: Option<[f32; 4]>,
) -> (Vec<Table>, Vec<TableGridSidecar>) {
    let fixture = recognized_fixture(header_rows, span);
    let mut tables = Vec::new();
    let mut grids = Vec::new();
    append_recognized_tables(&fixture.outcome, 4, frame, None, &mut tables, &mut grids);
    assert_eq!((tables.len(), grids.len()), (1, 1));
    (tables, grids)
}

fn document(tables: Vec<Table>) -> InternalDocument {
    let mut document = InternalDocument::new("pdf");
    for (index, table) in tables.iter().enumerate() {
        let mut element = InternalElement::text(
            ElementKind::Table {
                table_index: index as u32,
            },
            "",
            0,
        )
        .with_page(4);
        element.bbox = table.bounding_box;
        document.push_element(element);
    }
    document.tables = tables;
    document
}

#[test]
fn full_pdf_recognition_pairs_table_and_cell_page_coordinates() {
    let (tables, grids) = recognized(
        RecognizedTableFrame::PdfPage {
            raster: (140, 100),
            page_box: crate::extractors::pdf::ocr::rendering::PageBoxPt::from_size((280.0, 300.0)),
        },
        2,
        None,
    );
    assert_eq!(tables[0].bounding_box, Some(bbox(20.0, 60.0, 220.0, 240.0)));
    assert_eq!(tables[0].page_number, 4);
    assert_eq!(tables[0].table_id.as_deref(), Some("table-1"));
    assert_eq!(grids[0].grid.cells[0].bbox, Some(bbox(20.0, 180.0, 120.0, 240.0)));
    assert_eq!(grids[0].grid.cells.iter().filter(|cell| cell.is_header).count(), 4);
    let mut document = document(tables);
    attach_recognized_table_grids(&mut document, &grids).unwrap();
    let retained = retained_grid(&document.tables[0], document.elements[0].attributes.as_ref()).unwrap();
    assert_eq!(retained, grids[0].grid);
}

#[test]
fn pdf_recognition_uses_the_media_box_origin_in_table_and_cell_boxes() {
    let (tables, grids) = recognized(
        RecognizedTableFrame::PdfPage {
            raster: (140, 100),
            page_box: crate::extractors::pdf::ocr::rendering::PageBoxPt {
                llx: 10.0,
                lly: -100.0,
                urx: 290.0,
                ury: 200.0,
            },
        },
        2,
        None,
    );
    assert_eq!(tables[0].bounding_box, Some(bbox(30.0, -40.0, 230.0, 140.0)));
    assert_eq!(grids[0].grid.cells[0].bbox, Some(bbox(30.0, 80.0, 130.0, 140.0)));
}

#[test]
fn detached_pdf_recognition_is_flipped_and_scaled_exactly_once() {
    let (tables, grids) = recognized(
        RecognizedTableFrame::DetachedPdfRaster { height: 100 },
        1,
        Some([0.0, 0.0, 100.0, 40.0]),
    );
    assert_eq!(tables[0].bounding_box, Some(bbox(10.0, 20.0, 110.0, 80.0)));
    assert_eq!(grids[0].grid.cells[0].bbox, Some(bbox(10.0, 40.0, 110.0, 80.0)));
    let mut source = document(tables);
    attach_recognized_table_grids(&mut source, &grids).unwrap();
    let document = super::super::document::build_pipeline_ocr_page_document(
        Some(source),
        vec![],
        vec![],
        "North Region A B C D",
        4,
        (140, 100),
        (280.0, 300.0),
    )
    .unwrap();
    assert_eq!(document.tables[0].bounding_box, Some(bbox(20.0, 60.0, 220.0, 240.0)));
    let retained = retained_grid(&document.tables[0], document.elements[0].attributes.as_ref()).unwrap();
    assert_eq!(retained.cells[0].bbox, Some(bbox(20.0, 120.0, 220.0, 240.0)));
    assert_eq!((retained.cells[0].row_span, retained.cells[0].col_span), (2, 2));
    assert_eq!(document.elements[0].page, Some(4));
}

#[test]
fn rejected_replaced_or_duplicate_final_tables_do_not_gain_ocr_metadata() {
    let (tables, grids) = recognized(RecognizedTableFrame::ImagePixels, 0, Some([0.0, 0.0, 100.0, 20.0]));
    let mut replaced = tables[0].clone();
    replaced.cells[0][0] = "edited".to_owned();
    for final_tables in [vec![], vec![replaced], vec![tables[0].clone(), tables[0].clone()]] {
        let mut document = document(final_tables);
        attach_recognized_table_grids(&mut document, &grids).unwrap();
        assert!(document.elements.iter().all(|element| {
            element
                .attributes
                .as_ref()
                .is_none_or(|attributes| !attributes.contains_key(NATIVE_TABLE_GRID_ATTRIBUTE))
        }));
    }
}

#[test]
fn existing_authoritative_header_grid_and_labels_survive_an_ocr_candidate() {
    let (mut tables, grids) = recognized(RecognizedTableFrame::ImagePixels, 0, None);
    tables[0].columns = Some(tables[0].cells[0].clone());
    let expected_columns = tables[0].columns.clone();
    let mut existing = grids[0].grid.clone();
    for cell in &mut existing.cells {
        cell.is_header = cell.row == 0;
    }
    let mut document = document(tables);
    document.elements[0]
        .attributes
        .get_or_insert_with(Default::default)
        .insert(
            NATIVE_TABLE_GRID_ATTRIBUTE.to_owned(),
            serde_json::to_string(&existing).unwrap(),
        );
    attach_recognized_table_grids(&mut document, &grids).unwrap();
    assert_eq!(
        retained_grid(&document.tables[0], document.elements[0].attributes.as_ref()),
        Some(existing)
    );
    assert_eq!(document.tables[0].columns, expected_columns);
}

#[test]
fn exact_mixed_origin_twin_is_skipped_without_claiming_page_text() {
    let mut outcome = recognized_fixture(0, None).outcome;
    outcome.grids.clear();
    outcome.unrecognized_table_text = vec![RejectedTableRegion {
        text: "Adjacent body line".to_owned(),
        element_lines: Vec::new(),
    }];
    let frame = || RecognizedTableFrame::PdfPage {
        raster: (140, 100),
        page_box: crate::extractors::pdf::ocr::rendering::PageBoxPt::from_size((280.0, 300.0)),
    };
    let mut tables = Vec::new();
    let mut grids = Vec::new();
    append_recognized_tables(&outcome, 4, frame(), None, &mut tables, &mut grids);
    assert_eq!(tables.len(), 1);
    let engine = tables[0].clone();
    append_recognized_tables(&outcome, 4, frame(), Some(0), &mut tables, &mut grids);
    assert_eq!(tables.as_slice(), std::slice::from_ref(&engine));
    let mut paragraphs = Vec::new();
    append_unrecognized_table_fallback_paragraphs(&mut paragraphs, &outcome.unrecognized_table_text, None);
    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraphs[0].text, "Adjacent body line");

    tables[0].cells[1][0].push_str(" unique value");
    append_recognized_tables(&outcome, 4, frame(), Some(0), &mut tables, &mut grids);
    assert_eq!(tables.len(), 2);
    assert_ne!(tables[0].cells, tables[1].cells);

    let mut tables = vec![engine];
    append_recognized_tables(&outcome, 4, frame(), None, &mut tables, &mut grids);
    assert_eq!(tables.len(), 2, "same-origin tables are kept");
}

#[test]
fn rejected_table_fallback_prints_only_the_unclaimed_occurrences() {
    let (document, mut paragraphs) = rejected_table_body();
    let words = [
        fallback_word("Total", 5, 10, 25),
        fallback_word("42", 45, 10, 25),
        fallback_word("audited", 71, 10, 29),
        fallback_word("Repeat", 5, 70, 25),
    ];
    let regions = [
        RejectedTableRegion {
            text: "Total 42 audited".into(),
            element_lines: vec![vec![0, 1, 2]],
        },
        RejectedTableRegion {
            text: "Repeat".into(),
            element_lines: vec![vec![3]],
        },
    ];
    append_unrecognized_table_fallback_paragraphs(
        &mut paragraphs,
        &regions,
        Some(RejectedTableEvidence {
            elements: &words,
            word_lines: &document.ocr_word_lines,
            raster: (100, 100),
        }),
    );
    let text: Vec<_> = paragraphs.iter().map(|paragraph| paragraph.text.trim()).collect();
    assert_eq!(text, ["42 Total", "Repeat", "audited", "Repeat"]);
}

#[test]
fn rejected_table_fallback_claims_a_printed_word_only_once() {
    let (document, mut paragraphs) = rejected_table_body();
    let words = [fallback_word("Repeat", 5, 40, 25), fallback_word("Repeat", 6, 40, 25)];
    let regions = [
        RejectedTableRegion {
            text: "Repeat".into(),
            element_lines: vec![vec![0]],
        },
        RejectedTableRegion {
            text: "Repeat Repeat".into(),
            element_lines: vec![vec![0, 1]],
        },
    ];
    append_unrecognized_table_fallback_paragraphs(
        &mut paragraphs,
        &regions,
        Some(RejectedTableEvidence {
            elements: &words,
            word_lines: &document.ocr_word_lines,
            raster: (100, 100),
        }),
    );
    let text: Vec<_> = paragraphs.iter().map(|paragraph| paragraph.text.trim()).collect();
    assert_eq!(text, ["42 Total", "Repeat", "Repeat"]);
}

fn fallback_word(text: &str, left: u32, top: u32, width: u32) -> crate::types::OcrElement {
    crate::types::OcrElement {
        text: text.into(),
        geometry: crate::types::OcrBoundingGeometry::Rectangle {
            left,
            top,
            width,
            height: 10,
        },
        level: crate::types::OcrElementLevel::Word,
        ..Default::default()
    }
}

fn rejected_table_body() -> (InternalDocument, Vec<crate::pdf::structure::types::PdfParagraph>) {
    let hocr = r#"<div class="ocr_page" title="bbox 0 0 100 100; ppageno 0">
      <p class="ocr_par" title="bbox 5 10 70 20"><span class="ocr_line" title="bbox 5 10 70 20">
      <span class="ocrx_word" title="bbox 45 10 70 20">42</span>
      <span class="ocrx_word" title="bbox 5 10 30 20">Total</span></span></p>
      <p class="ocr_par" title="bbox 5 40 30 50"><span class="ocr_line" title="bbox 5 40 30 50">
      <span class="ocrx_word" title="bbox 5 40 30 50">Repeat</span></span></p></div>"#;
    let document = crate::ocr::hocr_parser::parse_hocr_to_internal_document(hocr);
    let paragraphs = crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
        &document,
        100,
        crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
    );
    (document, paragraphs)
}
