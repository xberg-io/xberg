use super::*;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::ocr_elements::OcrElementLevel;

fn line(text: &str, block: &str) -> InternalElement {
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Line,
        },
        text,
        0,
    );
    element.attributes = Some(
        [(
            crate::ocr::hocr_parser::HOCR_BLOCK_ID_ATTRIBUTE.to_string(),
            block.to_string(),
        )]
        .into_iter()
        .collect(),
    );
    element
}

fn image_result(content: &str, elements: Vec<InternalElement>, table_count: usize) -> crate::types::ExtractedDocument {
    let mut document = InternalDocument::new("pdf");
    document.elements = elements;
    crate::types::ExtractedDocument {
        content: content.to_string(),
        tables: (0..table_count)
            .map(|_| std::sync::Arc::new(crate::types::Table::default()))
            .collect(),
        ocr_internal_document: Some(document),
        ..Default::default()
    }
}

#[test]
fn an_image_without_tables_adds_its_content_unchanged() {
    let result = image_result("TOTAL 60,000", vec![line("filtered away", "block_1")], 0);

    assert_eq!(xobject_text_outside_tables(&result), "TOTAL 60,000");
}

#[test]
fn an_image_whose_tables_carry_all_of_its_lines_adds_no_text() {
    let result = image_result("Product Price\nBanana 20", Vec::new(), 1);

    assert_eq!(xobject_text_outside_tables(&result), "");
}

#[test]
fn an_image_with_tables_adds_only_the_lines_its_tables_left() {
    let result = image_result(
        "Receipt\nSubtotal 60,000\nProduct Price\nBanana 20\nThank you",
        vec![
            line("Receipt", "block_1"),
            line("Subtotal 60,000", "block_1"),
            line("Thank you", "block_3"),
        ],
        1,
    );

    assert_eq!(
        xobject_text_outside_tables(&result),
        "Receipt\nSubtotal 60,000\n\nThank you"
    );
}

/// A table of an embedded image joins the tables of its page. Its record keeps the lines of the read
/// and loses the places of its words, which are parts of the image and not of the page.
#[test]
fn a_table_of_an_embedded_image_forgets_the_places_of_its_words() {
    let mut result = image_result("Subtotal 60,000", vec![line("Subtotal 60,000", "block_1")], 1);
    std::sync::Arc::make_mut(&mut result.tables[0]).ocr_read =
        crate::types::TableOcrRead(Some(std::sync::Arc::new(crate::types::OcrTableRead {
            inside: vec!["Subtotal 60,000".to_string()],
            cell_words: vec![crate::types::OcrCellWord {
                text: "Subtotal".to_string(),
                bounds: [6553, 13107, 16383, 19660],
            }],
            cell_words_complete: true,
            ..Default::default()
        })));

    let read = into_collected_xobject_read(result, None, 4, None);

    assert_eq!(read.tables[0].page_number, 5);
    let record = read.tables[0].ocr_read.0.as_deref().expect("the record stays");
    assert_eq!(record.inside, ["Subtotal 60,000"]);
    assert!(record.cell_words.is_empty() && !record.cell_words_complete);
}
