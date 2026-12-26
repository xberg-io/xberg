//! The native tables of the pages that an OCR read replaced.

use super::InternalDocument;
use super::mixed_tables::is_read_again;
use super::policy::OCR_MERGE_POLICY;
use super::reconcile::{element_token_buckets, table_is_represented, token_multiset};
use crate::types::internal::{ElementKind, ElementSource, InternalElement, RelationshipTarget};
use crate::types::{BoundingBox, Table};

/// Share of a read line's box that must lie in a table's box for the line to be a line of the table.
const MIN_LINE_AREA_IN_TABLE: f64 = 0.8;
/// Share of the words of such a line that the table's cells must hold. An OCR read misreads some, and a
/// line with less than this is not the table's text. ~keep
const MIN_PLACED_LINE_TOKEN_SHARE: f64 = 0.5;

/// Prints the native tables of the pages that a read replaced.
///
/// The merge of a read page drops its native elements, tables included, and a whole-document read has none,
/// while `tables` keeps the native tables that the read did not find. Each gets a table element where the
/// read's lines of it were, and those lines go. A line is the table's when it lies in the table's box and
/// the cells hold its words; a line with no box needs all of its words in the cells. A table whose
/// words the read prints in lines that cannot be told apart from the prose gets no element, so that nothing
/// prints twice. Where a table of the read covers a native one, only the read's table prints. ~keep
pub(super) fn print_tables_of_read_pages(doc: &mut InternalDocument, is_read: &dyn Fn(u32) -> bool) {
    let mut printed = vec![false; doc.tables.len()];
    for element in &doc.elements {
        if let ElementKind::Table { table_index } = element.kind
            && let Some(printed) = printed.get_mut(table_index as usize)
        {
            *printed = true;
        }
    }
    let read: Vec<&Table> = printed
        .iter()
        .zip(&doc.tables)
        .filter_map(|(printed, table)| printed.then_some(table))
        .collect();
    let mut missing: Vec<(u32, &Table)> = (0u32..)
        .zip(&doc.tables)
        .zip(&printed)
        .filter(|((_, table), printed)| {
            !**printed && is_read(table.page_number) && !is_read_again(table, read.iter().copied())
        })
        .map(|(entry, _)| entry)
        .collect();
    if missing.is_empty() {
        return;
    }
    // Tables that land at one position print from the top of the page down. ~keep
    let top = |table: &Table| table.bounding_box.map_or(0.0, |bbox| bbox.y1);
    missing.sort_by(|(_, a), (_, b)| a.page_number.cmp(&b.page_number).then(top(b).total_cmp(&top(a))));

    let mut claimed = vec![false; doc.elements.len()];
    let lines: Vec<Vec<usize>> = missing
        .iter()
        .map(|(_, table)| claim_lines_of(table, &doc.elements, &mut claimed))
        .collect();

    let mut represented = element_token_buckets(doc);
    for (element, _) in doc.elements.iter().zip(&claimed).filter(|(_, claimed)| **claimed) {
        if let Some(bucket) = represented.get_mut(&(element.page, element.source)) {
            for (token, count) in token_multiset([element.text.as_str()]) {
                if let Some(remaining) = bucket.get_mut(&token) {
                    *remaining = remaining.saturating_sub(count);
                }
            }
        }
    }

    let mut inserted = Vec::with_capacity(missing.len());
    for ((table_index, table), lines) in missing.into_iter().zip(lines) {
        let at = match lines.first() {
            Some(&first) => first,
            None if table_is_represented(table, ElementSource::Native, &mut represented) => continue,
            None => position_on_page(table, &doc.elements),
        };
        let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(table.page_number);
        element.bbox = table.bounding_box;
        element.source = Some(ElementSource::Native);
        inserted.push((at, element));
    }
    rewrite_elements(doc, &claimed, inserted);
}

/// Claims the read elements that are lines of `table` and returns their indices in reading order.
fn claim_lines_of(table: &Table, elements: &[InternalElement], claimed: &mut [bool]) -> Vec<usize> {
    let mut words = token_multiset(table.cells.iter().flatten().map(String::as_str));
    let words_in_table: usize = words.values().sum();
    let mut lines = Vec::new();
    for (index, (element, claimed)) in elements.iter().zip(claimed).enumerate() {
        if *claimed
            || element.page != Some(table.page_number)
            || element.source == Some(ElementSource::Native)
            || matches!(element.kind, ElementKind::Table { .. } | ElementKind::Image { .. })
        {
            continue;
        }
        let tokens = token_multiset([element.text.as_str()]);
        let total: usize = tokens.values().sum();
        if total == 0 {
            continue;
        }
        let matched: usize = tokens
            .iter()
            .map(|(token, count)| (*count).min(words.get(token).copied().unwrap_or_default()))
            .sum();
        let share = matched as f64 / total as f64;
        let is_line = match (element.bbox, table.bounding_box) {
            (Some(line), Some(own)) => {
                share >= MIN_PLACED_LINE_TOKEN_SHARE && share_inside(&line, &own) >= MIN_LINE_AREA_IN_TABLE
            }
            // The element can be a whole paragraph, and all of it goes, so no word may be missing from the cells.
            // Few words can match by chance, unless they are the whole table. ~keep
            _ => {
                matched == total
                    && (total >= OCR_MERGE_POLICY.min_table_tokens_for_containment || total == words_in_table)
            }
        };
        if !is_line {
            continue;
        }
        for (token, count) in tokens {
            if let Some(remaining) = words.get_mut(&token) {
                *remaining = remaining.saturating_sub(count);
            }
        }
        *claimed = true;
        lines.push(index);
    }
    lines
}

/// The share of the area of `line` that lies in `table`.
fn share_inside(line: &BoundingBox, table: &BoundingBox) -> f64 {
    let width = (line.x1.min(table.x1) - line.x0.max(table.x0)).max(0.0);
    let height = (line.y1.min(table.y1) - line.y0.max(table.y0)).max(0.0);
    let area = (line.x1 - line.x0) * (line.y1 - line.y0);
    if area > 0.0 { width * height / area } else { 0.0 }
}

/// Where a table that no line was claimed for goes: before the first element of its page that lies lower,
/// else behind its page.
fn position_on_page(table: &Table, elements: &[InternalElement]) -> usize {
    let page = table.page_number;
    let middle = |bbox: &BoundingBox| (bbox.y0 + bbox.y1) / 2.0;
    let lower = table.bounding_box.and_then(|own| {
        elements.iter().position(|element| {
            element.page == Some(page) && element.bbox.is_some_and(|bbox| middle(&bbox) < middle(&own))
        })
    });
    lower
        .or_else(|| {
            let last = elements
                .iter()
                .rposition(|element| element.page.is_some_and(|own| own <= page));
            last.map(|last| last + 1)
        })
        .or_else(|| elements.iter().position(|element| element.page.is_some()))
        .unwrap_or(elements.len())
}

/// Drops the `removed` elements, puts each element of `inserted` before the element at its index, and
/// moves the relationships along. A relationship of a dropped element goes with it.
fn rewrite_elements(doc: &mut InternalDocument, removed: &[bool], mut inserted: Vec<(usize, InternalElement)>) {
    inserted.sort_by_key(|(at, _)| *at);
    let mut inserted = inserted.into_iter().peekable();
    let old = std::mem::take(&mut doc.elements);
    let mut moved = vec![None; old.len()];
    for (index, element) in old.into_iter().enumerate() {
        while let Some((_, table)) = inserted.next_if(|(at, _)| *at <= index) {
            doc.elements.push(table);
        }
        if !removed[index] {
            moved[index] = Some(doc.elements.len() as u32);
            doc.elements.push(element);
        }
    }
    doc.elements.extend(inserted.map(|(_, table)| table));
    let new_index = |old: u32| moved.get(old as usize).copied().flatten();
    doc.relationships.retain_mut(|relationship| {
        let Some(source) = new_index(relationship.source) else {
            return false;
        };
        relationship.source = source;
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            let Some(moved_target) = new_index(*target) else {
                return false;
            };
            *target = moved_target;
        }
        true
    });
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

    fn reads(pages: &'static [u32]) -> impl Fn(u32) -> bool {
        move |page| pages.contains(&page)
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

    const ROWS: &str = "3.06 2489 7149 3481 2.892 1631 4.483 1.97772";

    fn boxed(y0: f64, y1: f64) -> BoundingBox {
        BoundingBox {
            x0: 50.0,
            y0,
            x1: 550.0,
            y1,
        }
    }

    fn line(text: &str, y0: f64, y1: f64) -> InternalElement {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1);
        element.bbox = Some(boxed(y0, y1));
        element
    }

    fn placed_table(y0: f64, y1: f64, words: &str) -> Table {
        Table {
            bounding_box: Some(boxed(y0, y1)),
            ..table(1, words)
        }
    }

    #[test]
    fn lines_that_hold_the_words_of_a_table_give_way_to_it() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, ROWS, 0).with_page(1));
        doc.tables = vec![table(1, ROWS)];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1"]);
    }

    #[test]
    fn a_table_that_prose_of_the_read_holds_is_not_printed_again() {
        let prose = format!("the flow values are {ROWS} for every Mach number listed in this part of the report");
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, prose.clone(), 0).with_page(1));
        doc.tables = vec![table(1, ROWS)];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [prose]);
    }

    #[test]
    fn a_paragraph_with_a_word_that_the_table_lacks_stays_and_the_table_is_not_printed_again() {
        let paragraph = format!("Warning: {ROWS} 1.2071 0.4152 33.6");
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(InternalElement::text(ElementKind::Paragraph, paragraph.clone(), 0).with_page(1));
        doc.tables = vec![table(1, &format!("{ROWS} 1.2071 0.4152 33.6"))];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), [paragraph]);
    }

    #[test]
    fn a_short_paragraph_that_is_the_whole_table_gives_way_to_it() {
        let mut doc = InternalDocument::new("pdf");
        for text in ["Total 100", "Total"] {
            doc.push_element(InternalElement::text(ElementKind::Paragraph, text, 0).with_page(1));
        }
        doc.tables = vec![table(1, "Total 100")];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["table 0 on 1", "Total"]);
    }

    #[test]
    fn each_table_takes_the_place_of_its_lines_and_the_text_around_them_stays() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Heading above", 720.0, 735.0));
        doc.push_element(line("Code Unit F3 OF 10", 680.0, 695.0));
        doc.push_element(line("VEX 11 A V/V", 660.0, 675.0));
        doc.push_element(line("Code Operand Encoding", 500.0, 515.0));
        doc.push_element(line("Op Tuple NA ModRM", 420.0, 435.0));
        doc.push_element(line("Footnote below", 100.0, 115.0));
        doc.tables = vec![
            placed_table(400.0, 450.0, "Op Tuple NA ModRM"),
            placed_table(650.0, 700.0, "Code Unit F3 0F 10 VEX 11 A V/V"),
        ];
        doc.relationships.push(Relationship {
            source: 5,
            target: RelationshipTarget::Index(3),
            kind: RelationshipKind::FootnoteReference,
        });

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(
            printed(&doc),
            [
                "Heading above",
                "table 1 on 1",
                "Code Operand Encoding",
                "table 0 on 1",
                "Footnote below"
            ]
        );
        assert_eq!(doc.relationships[0].source, 4);
        assert!(matches!(doc.relationships[0].target, RelationshipTarget::Index(2)));
    }

    #[test]
    fn a_table_without_a_read_line_goes_above_the_text_below_it() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("above", 720.0, 735.0));
        doc.push_element(line("below", 100.0, 115.0));
        doc.tables = vec![placed_table(400.0, 450.0, ROWS)];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["above", "table 0 on 1", "below"]);
    }

    /// Words of a table outside its box are prose that names them.
    #[test]
    fn a_line_outside_the_box_of_a_table_stays() {
        let mut doc = InternalDocument::new("pdf");
        doc.push_element(line("Op Tuple NA ModRM", 720.0, 735.0));
        doc.tables = vec![placed_table(400.0, 450.0, "Op Tuple NA ModRM")];

        print_tables_of_read_pages(&mut doc, &reads(&[1]));

        assert_eq!(printed(&doc), ["Op Tuple NA ModRM", "table 0 on 1"]);
    }
}
