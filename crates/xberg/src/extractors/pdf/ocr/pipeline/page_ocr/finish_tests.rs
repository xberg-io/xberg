use super::*;

fn ocr_block(text: &str, font_size_pt: &str, y0: f64, y1: f64) -> crate::types::internal::InternalElement {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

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
        x1: 500.0,
        y1,
    });
    element.attributes = Some([("x_fsize".to_owned(), font_size_pt.to_owned())].into_iter().collect());
    element
}

fn paragraphs(blocks: &[(&str, &str, f64, f64)]) -> Vec<crate::pdf::structure::types::PdfParagraph> {
    let mut document = crate::types::internal::InternalDocument::new("test");
    for &(text, font_size, y0, y1) in blocks {
        document.push_element(ocr_block(text, font_size, y0, y1));
    }
    crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
        &document,
        1000,
        crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
    )
}

#[test]
fn final_assembly_recovers_heading_beside_ordered_formula_page() {
    use crate::pdf::structure::types::LayoutHintClass;
    use crate::types::internal::ElementKind;

    let mut formula_page = paragraphs(&[
        ("x^2 + y^2 = z^2", "11", 10.0, 40.0),
        (
            "The equation describes the relationship between the variables.",
            "11",
            50.0,
            80.0,
        ),
    ]);
    formula_page[0].is_formula = true;
    formula_page[0].layout_class = Some(LayoutHintClass::Formula);
    let heading_page = paragraphs(&[
        ("ANNUAL REPORT OVERVIEW", "28", 10.0, 50.0),
        (
            "This document summarizes the annual results for this reporting period.",
            "11",
            60.0,
            90.0,
        ),
        (
            "The results are grouped by the published categories and criteria.",
            "11",
            100.0,
            130.0,
        ),
        (
            "Each category includes a detailed explanation and measured outcomes.",
            "11",
            140.0,
            170.0,
        ),
        (
            "Additional narrative text describes the broader context for readers.",
            "11",
            180.0,
            210.0,
        ),
    ]);
    assert!(
        formula_page
            .iter()
            .all(|paragraph| paragraph.heading_level.is_none() && !paragraph.is_list_item)
    );
    assert!(
        heading_page
            .iter()
            .all(|paragraph| paragraph.heading_level.is_none() && !paragraph.is_list_item)
    );

    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };
    let ordered = super::super::super::original_ocr_layout_blocks_reconstruction(&mut formula_page, &config);
    let ordered_layout_pages = vec![ordered, false];

    let page_turns = vec![0, 0];
    let paragraph_rasters = vec![Some((1000, 1000)), Some((1000, 1000))];
    let pages_text_claimed_by_tables = vec![false, false];
    let page_ocr_scales = vec![None, None];
    let detached_page_scales = vec![None, None];
    let collected_tables = Vec::new();
    let public_ocr_pages = ahash::AHashMap::new();
    let pages_with_recovered_xobject_payload = vec![false, false];
    let ocr_page_heights = vec![1000.0, 1000.0];
    let lazy_pdf_render_state = None;
    let mut column_lanes_by_page = vec![None, None];
    let mut leading_khmer_rows = ahash::AHashMap::new();

    let (document, _, _) = assemble_page_structure(AssemblePageStructure {
        page_turns: &page_turns,
        paragraph_rasters: &paragraph_rasters,
        all_page_paragraphs: vec![Some(formula_page), Some(heading_page)],
        standalone_image: false,
        collected_tables: &collected_tables,
        pages_text_claimed_by_tables: &pages_text_claimed_by_tables,
        page_ocr_scales,
        detached_page_scales,
        leading_khmer_rows: &mut leading_khmer_rows,
        column_lanes_by_page: &mut column_lanes_by_page,
        ordered_layout_pages: &ordered_layout_pages,
        detached_table_pair: false,
        public_ocr_pages: &public_ocr_pages,
        pages_with_recovered_xobject_payload: &pages_with_recovered_xobject_payload,
        skip_document_global_heuristic: false,
        config: &config,
        ocr_page_heights: &ocr_page_heights,
        page_rotation_override: 0,
        lazy_pdf_render_state: &lazy_pdf_render_state,
        external_image_page_rotations: None,
    });
    let document = document.expect("the final assembler should preserve both pages");
    assert!(document.elements.iter().any(|element| {
        matches!(element.kind, ElementKind::Formula) && element.page == Some(1) && element.text == "x^2 + y^2 = z^2"
    }));
    assert!(document.elements.iter().any(|element| {
        matches!(element.kind, ElementKind::Heading { .. })
            && element.page == Some(2)
            && element.text == "ANNUAL REPORT OVERVIEW"
    }));
}
