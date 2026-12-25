use super::*;
use crate::types::internal::ElementKind;

/// #3499: a joined parsed document becomes the page as it is, on its page.
#[test]
fn a_joined_document_is_the_page_document() {
    let mut builder = crate::types::internal_builder::InternalDocumentBuilder::new("pdf");
    builder.push_heading(2, "Minutes", None, None);
    builder.push_table_from_cells(&[vec!["a".to_owned()]], None, None);
    let page = xobject_recovery_page_document(Some(builder.build()), "ignored flat text", 3);
    let kinds: Vec<_> = page.elements.iter().map(|element| element.kind).collect();
    assert_eq!(
        kinds,
        [ElementKind::Heading { level: 2 }, ElementKind::Table { table_index: 0 }]
    );
    assert!(page.elements.iter().all(|element| element.page == Some(3)));
    assert_eq!(page.tables[0].page_number, 3);
}

/// Without a joined document the page is the flat recovered text, one block per paragraph.
#[test]
fn without_a_joined_document_the_page_is_the_flat_text() {
    let page = xobject_recovery_page_document(None, "# Minutes\n\nBody.", 3);
    let texts: Vec<_> = page.elements.iter().map(|element| element.text.as_str()).collect();
    assert_eq!(texts, ["# Minutes", "Body."]);
    assert!(
        page.elements
            .iter()
            .all(|element| matches!(element.kind, ElementKind::OcrText { .. }))
    );
}
