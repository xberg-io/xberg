//! The native tables of a document whose every page the quality gate sent to OCR.

use super::InternalDocument;
use super::mixed_tables::is_read_again;
use super::reconcile::{element_token_buckets, table_is_represented};
use crate::types::internal::{ElementKind, ElementSource, InternalElement, RelationshipTarget};

/// Prints the native tables of the pages that a read replaced.
///
/// Page acceptance reads such a document page by page, and the merge of a read page drops its native
/// elements, tables included. The whole-document read keeps the native tables where OCR found none, so
/// both routes must. Where a table of the read covers a native one, only the read's table prints, and a table
/// that the read's text already holds prints once. ~keep
pub(super) fn print_tables_of_read_pages(doc: &mut InternalDocument, read_pages: &ahash::AHashMap<u32, String>) {
    let mut printed = vec![false; doc.tables.len()];
    for element in &doc.elements {
        if let ElementKind::Table { table_index } = element.kind
            && let Some(printed) = printed.get_mut(table_index as usize)
        {
            *printed = true;
        }
    }
    let read: Vec<&crate::types::Table> = printed
        .iter()
        .zip(&doc.tables)
        .filter_map(|(printed, table)| printed.then_some(table))
        .collect();
    let mut represented = element_token_buckets(doc);
    let lost: Vec<(u32, u32)> = (0..doc.tables.len())
        .filter(|&index| !printed[index])
        .map(|index| (index as u32, doc.tables[index].page_number))
        .filter(|(_, page)| read_pages.get(page).is_some_and(|text| !text.trim().is_empty()))
        .filter(|(index, _)| !is_read_again(&doc.tables[*index as usize], read.iter().copied()))
        .filter(|(index, _)| {
            !table_is_represented(&doc.tables[*index as usize], ElementSource::Native, &mut represented)
        })
        .collect();
    for (table_index, page) in lost {
        let after_page = doc
            .elements
            .iter()
            .rposition(|element| element.page.is_some_and(|own| own <= page))
            .map_or(0, |last| last + 1);
        insert_element(
            doc,
            after_page,
            InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(page),
        );
    }
}

/// Inserts `element` at `at` and moves the relationships that point behind it.
fn insert_element(doc: &mut InternalDocument, at: usize, element: InternalElement) {
    doc.elements.insert(at, element);
    let moved = |index: &mut u32| *index += u32::from(*index as usize >= at);
    for relationship in &mut doc.relationships {
        moved(&mut relationship.source);
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            moved(target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Table;
    use crate::types::internal::{Relationship, RelationshipKind};

    fn table(page_number: u32, words: &str) -> Table {
        Table {
            cells: vec![words.split(' ').map(str::to_owned).collect()],
            page_number,
            ..Default::default()
        }
    }

    fn reads(pages: &[u32]) -> ahash::AHashMap<u32, String> {
        pages.iter().map(|page| (*page, "read".to_owned())).collect()
    }

    /// The text of each element, and the page and index of each table.
    fn printed(doc: &InternalDocument) -> Vec<String> {
        let shown = |element: &InternalElement| match element.kind {
            ElementKind::Table { table_index } => format!("table {table_index} on {:?}", element.page.unwrap()),
            _ => element.text.clone(),
        };
        doc.elements.iter().map(shown).collect()
    }

    fn two_read_pages() -> InternalDocument {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "one", 0).with_page(1));
        doc.push_element(InternalElement::text(ElementKind::Paragraph, "two", 0).with_page(2));
        doc
    }

    #[test]
    fn a_table_prints_after_the_text_of_its_page() {
        let mut doc = two_read_pages();
        doc.tables = vec![table(1, "3.06 2489"), table(1, "3.07 2452"), table(2, "3.08 2416")];
        doc.relationships.push(Relationship {
            source: 1,
            target: RelationshipTarget::Index(0),
            kind: RelationshipKind::FootnoteReference,
        });

        print_tables_of_read_pages(&mut doc, &reads(&[1, 2]));

        assert_eq!(
            printed(&doc),
            ["one", "table 0 on 1", "table 1 on 1", "two", "table 2 on 2"]
        );
        assert_eq!(
            doc.relationships[0].source, 3,
            "the relationship still starts at \"two\""
        );
        assert!(matches!(doc.relationships[0].target, RelationshipTarget::Index(0)));
    }

    #[test]
    fn a_page_keeps_the_tables_of_its_read_and_an_unread_page_changes_nothing() {
        let mut doc = two_read_pages();
        doc.tables = vec![table(1, "3.06 2489"), table(1, "3,06 2489"), table(2, "3.08 2416")];
        doc.push_element(InternalElement::text(ElementKind::Table { table_index: 1 }, "", 0).with_page(1));

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["one", "two", "table 1 on 1"]);
    }

    /// Specks at the edge of a scan read as a table, over a native table that they do not cover.
    #[test]
    fn a_native_table_prints_beside_a_read_table_at_another_place() {
        let placed = |y0: f64, y1: f64, words: &str| Table {
            bounding_box: Some(crate::types::BoundingBox {
                x0: 50.0,
                y0,
                x1: 550.0,
                y1,
            }),
            ..table(1, words)
        };
        let print = |read: Table| {
            let mut doc = two_read_pages();
            doc.tables = vec![placed(100.0, 700.0, "3.06 2489"), read];
            doc.push_element(InternalElement::text(ElementKind::Table { table_index: 1 }, "", 0).with_page(1));
            print_tables_of_read_pages(&mut doc, &reads(&[1]));
            printed(&doc)
        };
        assert_eq!(
            print(placed(770.0, 790.0, "oe rat")),
            ["one", "two", "table 1 on 1", "table 0 on 1"]
        );
        assert_eq!(print(placed(110.0, 700.0, "3,06 2489")), ["one", "two", "table 1 on 1"]);
    }

    #[test]
    fn a_table_whose_words_the_read_prints_is_not_printed_again() {
        let words = "3.06 2489 7149 3481 2.892 1631 4.483 1.97772";
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, words, 0).with_page(1));
        doc.tables = vec![table(1, words)];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [words]);
    }
}
