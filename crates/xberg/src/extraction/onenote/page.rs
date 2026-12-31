//! Page text of a section, as [MS-ONE] defines the object tree.

use super::cursor::ObjectId;
use super::store::{Object, Space, Store};
use super::text::{decode_text, is_numbered};
use super::{Block, ListItem, OneNoteError, Page, Result, Section, nested};
use crate::security::{SecurityBudget, enforce_page_count};
use ahash::AHashSet;

/// Outlines nest far less than this. The cap bounds the stack.
const MAX_OBJECT_DEPTH: usize = 128;
const TEXT_BYTES_PER_STEP: usize = 64;

/// Object types ([MS-ONE] 2.1.13).
mod kind {
    pub(super) const SECTION: u32 = 0x0006_0007;
    pub(super) const PAGE_SERIES: u32 = 0x0006_0008;
    pub(super) const PAGE: u32 = 0x0006_000B;
    pub(super) const OUTLINE: u32 = 0x0006_000C;
    pub(super) const OUTLINE_ELEMENT: u32 = 0x0006_000D;
    pub(super) const RICH_TEXT: u32 = 0x0006_000E;
    pub(super) const OUTLINE_GROUP: u32 = 0x0006_0019;
    pub(super) const TABLE: u32 = 0x0006_0022;
    pub(super) const TABLE_ROW: u32 = 0x0006_0023;
    pub(super) const TABLE_CELL: u32 = 0x0006_0024;
    pub(super) const TITLE: u32 = 0x0006_002C;
    pub(super) const PAGE_MANIFEST: u32 = 0x0006_0037;
}

/// Property identifiers without their type bits ([MS-ONE] 2.1.12).
mod property {
    pub(super) const NUMBER_LIST_FORMAT: u32 = 0x1C1A;
    pub(super) const CONTENT_CHILDREN: u32 = 0x1C1F;
    pub(super) const ELEMENT_CHILDREN: u32 = 0x1C20;
    pub(super) const TEXT_UNICODE: u32 = 0x1C22;
    pub(super) const LIST_NODES: u32 = 0x1C26;
    pub(super) const IS_TITLE_TIME: u32 = 0x1C87;
    pub(super) const IS_TITLE_DATE: u32 = 0x1CB5;
    pub(super) const STRUCTURE_CHILDREN: u32 = 0x1D5F;
    pub(super) const CHILD_SPACES: u32 = 0x1D63;
    pub(super) const IS_CONFLICT_PAGE: u32 = 0x1D7C;
    pub(super) const IS_DELETED: u32 = 0x1DE9;
    pub(super) const TEXT_EXTENDED_ASCII: u32 = 0x3498;
}

pub(super) fn read_pages(store: &Store<'_>, max_pages: Option<usize>, budget: &mut SecurityBudget) -> Result<Section> {
    let root = store.space(store.root(), budget)?;
    let node = root.content_root()?;
    if node.kind != kind::SECTION {
        return Err(OneNoteError::Malformed("the root object is not a section"));
    }
    let mut order = Vec::new();
    for series in node.properties(budget)?.objects(property::ELEMENT_CHILDREN) {
        let series = root.object(*series)?;
        if series.kind == kind::PAGE_SERIES {
            order.extend_from_slice(series.properties(budget)?.spaces(property::CHILD_SPACES));
        }
    }
    let mut listed = AHashSet::new();
    order.retain(|space| listed.insert(*space));
    enforce_page_count(order.len(), max_pages)?;

    let mut section = Section::default();
    let mut encrypted = false;
    for (index, id) in order.into_iter().enumerate() {
        let page = store
            .space(id, budget)
            .and_then(|space| read_page(&space, section.pages.len() + 1, &mut section.warnings, budget));
        match page {
            Ok(Some(page)) => section.pages.push(page),
            Ok(None) => {}
            Err(OneNoteError::Limit(error)) => return Err(error.into()),
            Err(error) => {
                encrypted |= matches!(error, OneNoteError::Encrypted);
                section
                    .warnings
                    .push(format!("Skipped page {} of the section list: {error}", index + 1));
            }
        }
    }
    if section.pages.is_empty() && encrypted {
        return Err(OneNoteError::Encrypted);
    }
    Ok(section)
}

/// Read a page, or `None` when it is deleted or a conflict copy. `number` is its number among the
/// returned pages.
fn read_page(
    space: &Space<'_>,
    number: usize,
    warnings: &mut Vec<String>,
    budget: &mut SecurityBudget,
) -> Result<Option<Page>> {
    if let Some(metadata) = space.metadata_root {
        let metadata = space.object(metadata)?.properties(budget)?;
        if metadata.bool(property::IS_DELETED) || metadata.bool(property::IS_CONFLICT_PAGE) {
            return Ok(None);
        }
    }
    let manifest = space.content_root()?;
    if manifest.kind != kind::PAGE_MANIFEST {
        return Err(OneNoteError::Malformed("the page has no manifest"));
    }
    let manifest = manifest.properties(budget)?;
    let node = manifest
        .objects(property::CONTENT_CHILDREN)
        .iter()
        .filter_map(|id| space.object(*id).ok())
        .find(|object| object.kind == kind::PAGE)
        .ok_or(OneNoteError::Malformed("the page has no content"))?;
    let node = node.properties(budget)?;
    if node.bool(property::IS_CONFLICT_PAGE) {
        return Ok(None);
    }

    let mut reader = PageReader {
        space,
        visited: AHashSet::new(),
        in_title: true,
        page: Page::default(),
        malformed: None,
    };
    let mut blocks = Vec::new();
    // A child that cannot be read can be the title, so its visit reports it.
    let is_title = |id: &ObjectId| space.object(*id).map_or(true, |object| object.kind == kind::TITLE);
    let structure = node.objects(property::STRUCTURE_CHILDREN).iter();
    let titles: Vec<ObjectId> = structure.copied().filter(is_title).collect();
    reader.objects(&titles, 0, &mut blocks, budget)?;
    reader.in_title = false;
    reader.objects(node.objects(property::ELEMENT_CHILDREN), 0, &mut blocks, budget)?;
    if let Some(reason) = reader.malformed {
        warnings.push(format!("Skipped part of page {number}: {reason}"));
    }
    let mut page = reader.page;
    page.blocks = blocks;
    Ok(Some(page))
}

struct PageReader<'s, 'a> {
    space: &'s Space<'a>,
    /// Every content object has one parent, so a second visit is a loop or a repeat.
    visited: AHashSet<ObjectId>,
    in_title: bool,
    page: Page,
    /// Why the first unreadable object was left out.
    malformed: Option<OneNoteError>,
}

impl PageReader<'_, '_> {
    fn objects(
        &mut self,
        ids: &[ObjectId],
        depth: usize,
        blocks: &mut Vec<Block>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        for id in ids {
            let result = self.object(*id, depth, blocks, budget);
            self.readable(result)?;
        }
        Ok(())
    }

    /// Keep the rest of the page when one object is damaged. A limit ends the extraction.
    fn readable<T>(&mut self, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(OneNoteError::Limit(error)) => Err(error.into()),
            Err(error) => {
                self.malformed.get_or_insert(error);
                Ok(None)
            }
        }
    }

    fn is_numbered(&self, list: ObjectId, budget: &mut SecurityBudget) -> Result<bool> {
        let format = self.space.object(list)?.properties(budget)?;
        Ok(format.bytes(property::NUMBER_LIST_FORMAT).is_some_and(is_numbered))
    }

    fn object(
        &mut self,
        id: ObjectId,
        depth: usize,
        blocks: &mut Vec<Block>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        budget.step()?;
        if depth > MAX_OBJECT_DEPTH {
            return Err(OneNoteError::Malformed("page objects are nested too deeply"));
        }
        if !self.visited.insert(id) {
            return Err(OneNoteError::Malformed("a page object is used more than once"));
        }
        let object = self.space.object(id)?;
        nested(budget, |budget| match object.kind {
            kind::TITLE | kind::OUTLINE | kind::OUTLINE_GROUP => {
                let node = object.properties(budget)?;
                self.objects(node.objects(property::ELEMENT_CHILDREN), depth + 1, blocks, budget)
            }
            kind::OUTLINE_ELEMENT => self.outline_element(object, depth, blocks, budget),
            kind::RICH_TEXT => self.rich_text(object, blocks, budget),
            kind::TABLE => self.table(object, depth, blocks, budget),
            // Images, ink, attachments and media carry no page text.
            _ => Ok(()),
        })
    }

    /// A paragraph position: its content, then the elements indented below it.
    fn outline_element(
        &mut self,
        object: &Object<'_>,
        depth: usize,
        blocks: &mut Vec<Block>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let node = object.properties(budget)?;
        let content = node.objects(property::CONTENT_CHILDREN);
        let children = node.objects(property::ELEMENT_CHILDREN);
        let Some(list) = node.objects(property::LIST_NODES).first() else {
            self.objects(content, depth + 1, blocks, budget)?;
            return self.objects(children, depth + 1, blocks, budget);
        };

        // A damaged format says nothing about the text, so the item stays.
        let ordered = self.is_numbered(*list, budget);
        let ordered = self.readable(ordered)?.unwrap_or_default();
        let mut nested = Vec::new();
        self.objects(content, depth + 1, &mut nested, budget)?;
        let text = match nested.first_mut() {
            Some(Block::Paragraph(text)) => {
                let text = std::mem::take(text);
                nested.remove(0);
                text
            }
            _ => String::new(),
        };
        self.objects(children, depth + 1, &mut nested, budget)?;
        if text.is_empty() && nested.is_empty() {
            return Ok(());
        }
        let item = ListItem { text, children: nested };
        match blocks.last_mut() {
            Some(Block::List { ordered: last, items }) if *last == ordered => items.push(item),
            _ => blocks.push(Block::List {
                ordered,
                items: vec![item],
            }),
        }
        Ok(())
    }

    fn rich_text(&mut self, object: &Object<'_>, blocks: &mut Vec<Block>, budget: &mut SecurityBudget) -> Result<()> {
        let node = object.properties(budget)?;
        let (bytes, unicode) = match node.bytes(property::TEXT_UNICODE) {
            Some(bytes) => (bytes, true),
            None => (node.bytes(property::TEXT_EXTENDED_ASCII).unwrap_or_default(), false),
        };
        // Objects can share text, so the input has its own bound.
        for _ in bytes.chunks(TEXT_BYTES_PER_STEP) {
            budget.step()?;
        }
        let text = decode_text(bytes, unicode, &mut self.page.links, budget)?;
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        // The title area also shows the creation date and time of the page.
        let is_date = node.bool(property::IS_TITLE_DATE) || node.bool(property::IS_TITLE_TIME);
        if self.in_title && !is_date && self.page.title.is_none() {
            self.page.title = Some(text.to_string());
        } else {
            blocks.push(Block::Paragraph(text.to_string()));
        }
        Ok(())
    }

    fn table(
        &mut self,
        object: &Object<'_>,
        depth: usize,
        blocks: &mut Vec<Block>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let mut rows = Vec::new();
        for row in object.properties(budget)?.objects(property::ELEMENT_CHILDREN) {
            let mut cells = Vec::new();
            let row = self.table_part(*row, kind::TABLE_ROW, budget);
            for cell in self.readable(row)?.unwrap_or_default() {
                budget.add_cells(1)?;
                // A damaged cell stays empty, so the next cells keep their columns.
                let content = self.table_part(cell, kind::TABLE_CELL, budget);
                let content = self.readable(content)?.unwrap_or_default();
                let mut nested = Vec::new();
                self.objects(&content, depth + 1, &mut nested, budget)?;
                let mut text = String::new();
                flatten(&nested, &mut text, budget)?;
                cells.push(text);
            }
            rows.push(cells);
        }
        let columns = rows.iter().map(Vec::len).max().unwrap_or_default();
        if columns == 0 {
            return Ok(());
        }
        for row in &mut rows {
            budget.add_cells(columns - row.len())?;
            row.resize(columns, String::new());
        }
        blocks.push(Block::Table(rows));
        Ok(())
    }

    /// The children of a table row or cell.
    fn table_part(&mut self, id: ObjectId, kind: u32, budget: &mut SecurityBudget) -> Result<Vec<ObjectId>> {
        budget.step()?;
        let object = self.space.object(id)?;
        if object.kind != kind || !self.visited.insert(id) {
            return Err(OneNoteError::Malformed("a table has an invalid row or cell"));
        }
        Ok(object.properties(budget)?.objects(property::ELEMENT_CHILDREN).to_vec())
    }
}

/// Append the text of a table cell: one line for each paragraph, list item and nested table row. The
/// parts are charged already, the separators are not.
fn flatten(blocks: &[Block], text: &mut String, budget: &mut SecurityBudget) -> Result<()> {
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => push_line(text, paragraph, budget)?,
            Block::Table(rows) => {
                for row in rows {
                    budget.account_text(row.len().saturating_sub(1))?;
                    push_line(text, &row.join(" "), budget)?;
                }
            }
            Block::List { items, .. } => {
                for item in items {
                    push_line(text, &item.text, budget)?;
                    flatten(&item.children, text, budget)?;
                }
            }
        }
    }
    Ok(())
}

fn push_line(text: &mut String, line: &str, budget: &mut SecurityBudget) -> Result<()> {
    if !line.is_empty() {
        if !text.is_empty() {
            budget.account_text(1)?;
            text.push('\n');
        }
        text.push_str(line);
    }
    Ok(())
}
