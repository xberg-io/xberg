//! Places the elements of the tables that the conversion writes without pipes, such as a layout
//! table, at the blocks that hold their text.

use super::mark_written_in_flow;
use super::tree::table_key;
use crate::types::Table;
use crate::types::internal::{
    ElementKind, InternalDocument, InternalElement, PICTURE_PLACEHOLDER_ATTRIBUTE, annotated_picture,
};
use std::ops::Range;

/// Move the table elements from `first` on to the blocks that hold their text. With
/// `keep_flattened` those blocks stay for Markdown and Djot, which then skip the table element, so
/// a table whose text is not found keeps its element at the end. Otherwise the element replaces the
/// blocks, and a table whose text is not found has no element, so that its text is not written
/// twice. ~keep
pub(super) fn place_flattened_tables(document: &mut InternalDocument, first: usize, keep_flattened: bool) {
    let tables = document.elements.split_off(first);
    let flow = FlowText::read(&document.elements);
    let mut placed: Vec<(Range<usize>, InternalElement)> = Vec::new();
    let mut unplaced = Vec::new();
    // Where the run of the table before ends.
    let mut after = 0;
    for mut element in tables {
        let key = match element.kind {
            ElementKind::Table { table_index } => document.tables.get(table_index as usize).map(flattened_key),
            _ => None,
        };
        let run = key.and_then(|key| flow.run(&document.elements, after, &key));
        if keep_flattened {
            mark_written_in_flow(&mut element);
        }
        match run {
            Some(run) => {
                after = run.end;
                placed.push((run, element));
            }
            None if keep_flattened => unplaced.push(element),
            None => {}
        }
    }
    let mut placed = placed.into_iter().peekable();
    let mut replaced_until = 0;
    for (index, element) in std::mem::take(&mut document.elements).into_iter().enumerate() {
        if let Some((run, mut table)) = placed.next_if(|(run, _)| run.start == index) {
            table.depth = element.depth;
            document.elements.push(table);
            if !keep_flattened {
                replaced_until = run.end;
            }
        }
        if index >= replaced_until {
            document.elements.push(element);
        }
    }
    document.elements.extend(unplaced);
}

/// [`table_key`] of `table` without its pictures, which the flattened blocks hold apart from
/// their text.
fn flattened_key(table: &Table) -> String {
    let mut key = String::new();
    for (row, cells) in table.cells.iter().enumerate() {
        for (col, cell) in cells.iter().enumerate() {
            let mut pictures: Vec<_> = table
                .cell_annotations
                .iter()
                .filter(|record| record.row as usize == row && record.col as usize == col)
                .filter(|record| annotated_picture(&record.annotation.kind).is_some())
                .map(|record| record.annotation.start as usize..record.annotation.end as usize)
                .collect();
            pictures.sort_by_key(|range| range.start);
            let mut at = 0;
            for range in pictures {
                key.push_str(&table_key(cell.get(at..range.start).into_iter()));
                at = range.end;
            }
            key.push_str(&table_key(cell.get(at..).into_iter()));
        }
    }
    key
}

/// The characters of the paragraphs and list items of a document, without blanks. Read once, so
/// that placing many tables does not read every element again for each.
struct FlowText {
    text: String,
    /// Where each block's characters start and end in `text`, and its element.
    blocks: Vec<(usize, usize, usize)>,
}

impl FlowText {
    fn read(elements: &[InternalElement]) -> Self {
        let mut text = String::new();
        let mut blocks = Vec::new();
        for (index, element) in elements.iter().enumerate() {
            match element.kind {
                ElementKind::ListStart { .. } | ElementKind::ListEnd => {}
                ElementKind::Paragraph | ElementKind::ListItem { .. } => {
                    let is_picture = element
                        .attributes
                        .as_ref()
                        .is_some_and(|attributes| attributes.contains_key(PICTURE_PLACEHOLDER_ATTRIBUTE));
                    if !is_picture {
                        let start = text.len();
                        text.push_str(&table_key(std::iter::once(element.text.as_str())));
                        if start < text.len() {
                            blocks.push((start, text.len(), index));
                        }
                    }
                }
                // No block holds this character, so no run crosses another kind of element. ~keep
                _ => text.push('\0'),
            }
        }
        Self { text, blocks }
    }

    /// The elements from `from` on whose paragraphs and list items read as exactly `key`, with the
    /// lists that hold nothing else.
    fn run(&self, elements: &[InternalElement], from: usize, key: &str) -> Option<Range<usize>> {
        if key.is_empty() {
            return None;
        }
        let offset = self.blocks.get(self.blocks.partition_point(|block| block.2 < from))?.0;
        let mut run = self.text[offset..].match_indices(key).find_map(|(at, found)| {
            let start = offset + at;
            let first = self.blocks.binary_search_by_key(&start, |block| block.0).ok()?;
            let last = self
                .blocks
                .binary_search_by_key(&(start + found.len()), |block| block.1)
                .ok()?;
            Some(self.blocks[first].2..self.blocks[last].2 + 1)
        })?;
        while run.start > from
            && matches!(elements[run.start - 1].kind, ElementKind::ListStart { .. })
            && elements
                .get(run.end)
                .is_some_and(|element| element.kind == ElementKind::ListEnd)
        {
            run.start -= 1;
            run.end += 1;
        }
        // A run that opens or closes only one side of a list cannot be replaced. ~keep
        let mut open = 0usize;
        for element in &elements[run.clone()] {
            match element.kind {
                ElementKind::ListStart { .. } => open += 1,
                ElementKind::ListEnd => open = open.checked_sub(1)?,
                _ => {}
            }
        }
        (open == 0).then_some(run)
    }
}
