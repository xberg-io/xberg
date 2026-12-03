use super::*;

/// Where a nested table sits: the table it is in and the cell that holds it.
#[derive(serde::Serialize)]
struct NestedParent {
    table: u32,
    row: usize,
    col: usize,
}

/// A nested table read while its parent table is being read.
struct NestedRecord {
    /// Index into the records of the table that holds it; `None` for the outer table.
    parent: Option<usize>,
    row: usize,
    col: usize,
    cells: Vec<Vec<String>>,
    scripts: Vec<crate::rendering::table_scripts::CellScriptAnnotation>,
    /// A row end was seen: the paragraphs had the structure of a table.
    structured: bool,
}

/// The rows of the table being read, until a paragraph outside it ends it.
#[derive(Default)]
pub(super) struct PendingTable {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
    columns: usize,
    reserved_cells: usize,
    scripts: Vec<crate::rendering::table_scripts::CellScriptAnnotation>,
    saw_row_end: bool,
    /// Open nested tables, innermost last, each with its record's index.
    stack: Vec<(PendingTable, usize)>,
    records: Vec<NestedRecord>,
}

impl PendingTable {
    /// Add one table paragraph.
    ///
    /// A nested paragraph (`mark.depth` > 1) is read into a stack of tables by
    /// depth, and each closed structured table is emitted as a table of its own
    /// after the outer table. Its text stays there instead of being repeated in
    /// the enclosing cell, so a cell never carries a second copy of a nested
    /// table's words.
    ///
    /// Text is kept in the enclosing cell only when there is no table to hold
    /// it: a depth that skips a level, or a nested table that never saw a row
    /// end. That text is flattened when the nested table closes.
    pub(super) fn add(
        &mut self,
        paragraph: &DocParagraph,
        mark: DocTableMark,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let depth = usize::from(mark.depth.clamp(1, crate::extraction::doc::MAX_TABLE_DEPTH));
        if depth == 1 {
            self.close_nested(budget)?;
            return self.add_own(paragraph, mark, budget);
        }
        while self.stack.len() + 1 > depth {
            self.close_innermost(budget)?;
        }
        if depth > self.stack.len() + 2 {
            // The depth jumps a level, so no table of its own holds the text.
            // Add it to the innermost open cell, which keeps document order:
            // a still-open nested table is flattened there only when it closes.
            let flat = DocTableMark {
                cell_end: false,
                row_end: false,
                depth: mark.depth,
            };
            if let Some((table, _)) = self.stack.last_mut() {
                return table.add_own(paragraph, flat, budget);
            }
            return self.add_own(paragraph, flat, budget);
        }
        if depth == self.stack.len() + 2 {
            self.open_nested();
        }
        let Some((table, _)) = self.stack.last_mut() else {
            return Ok(());
        };
        table.add_own(paragraph, mark, budget)
    }

    fn open_nested(&mut self) {
        let (parent, row, col) = match self.stack.last() {
            Some((table, index)) => (Some(*index), table.rows.len(), table.row.len()),
            None => (None, self.rows.len(), self.row.len()),
        };
        self.records.push(NestedRecord {
            parent,
            row,
            col,
            cells: Vec::new(),
            scripts: Vec::new(),
            structured: false,
        });
        self.stack.push((PendingTable::default(), self.records.len() - 1));
    }

    fn close_innermost(&mut self, budget: &mut SecurityBudget) -> Result<()> {
        let Some((mut table, index)) = self.stack.pop() else {
            return Ok(());
        };
        let structured = table.saw_row_end;
        let (cells, scripts) = table.take_rows(budget)?;
        if !structured {
            // No table will be emitted for these words, so flatten them back
            // into the cell that holds them. They were never copied there, so
            // this is the only place they can appear.
            if let Some((parent, _)) = self.stack.last_mut() {
                parent.append_flattened(&cells, &scripts);
            } else {
                self.append_flattened(&cells, &scripts);
            }
        }
        let record = &mut self.records[index];
        record.structured = structured;
        record.cells = cells;
        record.scripts = scripts;
        Ok(())
    }

    /// Append a nested table's cells to this table's current cell, joined by
    /// line breaks, so text with no table to hold it survives in the outer
    /// cell. Script annotations move with their text.
    fn append_flattened(
        &mut self,
        cells: &[Vec<String>],
        scripts: &[crate::rendering::table_scripts::CellScriptAnnotation],
    ) {
        let mut text = String::new();
        let mut offsets: Vec<Vec<Option<usize>>> = Vec::with_capacity(cells.len());
        for row in cells {
            let mut row_offsets = Vec::with_capacity(row.len());
            for cell in row {
                if cell.is_empty() {
                    row_offsets.push(None);
                    continue;
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                row_offsets.push(Some(text.len()));
                text.push_str(cell);
            }
            offsets.push(row_offsets);
        }
        if text.is_empty() {
            return;
        }
        let base = if self.cell.is_empty() { 0 } else { self.cell.len() + 1 };
        for script in scripts {
            let Some(Some(offset)) = offsets.get(script.row).and_then(|row| row.get(script.col)) else {
                continue;
            };
            let Some(start) = base
                .checked_add(*offset)
                .and_then(|value| value.checked_add(script.annotation.start as usize))
                .and_then(|value| u32::try_from(value).ok())
            else {
                continue;
            };
            let Some(end) = base
                .checked_add(*offset)
                .and_then(|value| value.checked_add(script.annotation.end as usize))
                .and_then(|value| u32::try_from(value).ok())
            else {
                continue;
            };
            let mut annotation = script.annotation.clone();
            annotation.start = start;
            annotation.end = end;
            self.scripts
                .push(crate::rendering::table_scripts::CellScriptAnnotation {
                    row: self.rows.len(),
                    col: self.row.len(),
                    annotation,
                });
        }
        if !self.cell.is_empty() {
            self.cell.push('\n');
        }
        self.cell.push_str(&text);
    }

    fn close_nested(&mut self, budget: &mut SecurityBudget) -> Result<()> {
        while !self.stack.is_empty() {
            self.close_innermost(budget)?;
        }
        Ok(())
    }

    fn take_rows(
        &mut self,
        budget: &mut SecurityBudget,
    ) -> Result<(
        Vec<Vec<String>>,
        Vec<crate::rendering::table_scripts::CellScriptAnnotation>,
    )> {
        self.end_row(budget)?;
        self.columns = 0;
        self.reserved_cells = 0;
        Ok((std::mem::take(&mut self.rows), std::mem::take(&mut self.scripts)))
    }

    /// Add one paragraph to this table's own cell. A cell's paragraphs are
    /// joined by line breaks.
    fn add_own(&mut self, paragraph: &DocParagraph, mark: DocTableMark, budget: &mut SecurityBudget) -> Result<()> {
        let text = paragraph.content.trim();
        if !text.is_empty() {
            if !self.cell.is_empty() {
                self.cell.push('\n');
            }
            self.add_scripts(paragraph, text);
            self.cell.push_str(text);
        }
        if mark.cell_end {
            self.end_cell(budget)?;
        }
        if mark.row_end {
            self.saw_row_end = true;
            self.end_row(budget)?;
        }
        Ok(())
    }

    fn add_scripts(&mut self, paragraph: &DocParagraph, text: &str) {
        let trimmed_start = paragraph.content.len() - paragraph.content.trim_start().len();
        let trimmed_end = trimmed_start + text.len();
        for annotation in &paragraph.annotations {
            if !matches!(
                annotation.kind,
                crate::types::AnnotationKind::Superscript | crate::types::AnnotationKind::Subscript
            ) {
                continue;
            }
            let start = (annotation.start as usize).max(trimmed_start);
            let end = (annotation.end as usize).min(trimmed_end);
            if start >= end || paragraph.content.get(start..end).is_none() {
                continue;
            }
            let Some(start) = self
                .cell
                .len()
                .checked_add(start - trimmed_start)
                .and_then(|value| u32::try_from(value).ok())
            else {
                continue;
            };
            let Some(end) = self
                .cell
                .len()
                .checked_add(end - trimmed_start)
                .and_then(|value| u32::try_from(value).ok())
            else {
                continue;
            };
            let mut annotation = annotation.clone();
            annotation.start = start;
            annotation.end = end;
            self.scripts
                .push(crate::rendering::table_scripts::CellScriptAnnotation {
                    row: self.rows.len(),
                    col: self.row.len(),
                    annotation,
                });
        }
    }

    fn end_cell(&mut self, budget: &mut SecurityBudget) -> Result<()> {
        let grid = self
            .row
            .len()
            .checked_add(1)
            .map(|columns| columns.max(self.columns))
            .and_then(|columns| {
                self.rows
                    .len()
                    .checked_add(1)?
                    .checked_mul(columns)
                    .map(|cells| (columns, cells))
            });
        let (columns, cells) = grid.ok_or_else(|| crate::XbergError::security("DOC table cell count overflow"))?;
        // Markdown pads every row to the widest one, including rows already read. ~keep
        // Reserve that whole rectangle before allocating another cell. ~keep
        budget.add_cells(cells - self.reserved_cells)?;
        self.columns = columns;
        self.reserved_cells = cells;
        self.row.push(std::mem::take(&mut self.cell));
        Ok(())
    }

    fn end_row(&mut self, budget: &mut SecurityBudget) -> Result<()> {
        if !self.cell.is_empty() {
            self.end_cell(budget)?;
        }
        if !self.row.is_empty() {
            self.rows.push(std::mem::take(&mut self.row));
        }
        Ok(())
    }

    /// Emit the table read so far, unless it holds no text, then the tables
    /// nested in it in the order they opened, and start over.
    pub(super) fn flush(&mut self, doc: &mut InternalDocument, budget: &mut SecurityBudget) -> Result<()> {
        self.close_nested(budget)?;
        let (cells, scripts) = self.take_rows(budget)?;
        self.saw_row_end = false;
        let mut records = std::mem::take(&mut self.records);
        let blank = |cells: &[Vec<String>]| cells.iter().flatten().all(|cell| cell.trim().is_empty());
        let outer = (!blank(&cells)).then(|| emit_table(doc, cells, scripts, None));
        let mut emitted: Vec<Option<u32>> = Vec::with_capacity(records.len());
        for i in 0..records.len() {
            if !records[i].structured || blank(&records[i].cells) {
                emitted.push(None);
                continue;
            }
            let (mut parent, mut row, mut col) = (records[i].parent, records[i].row, records[i].col);
            while let Some(p) = parent.filter(|&p| emitted[p].is_none()) {
                (parent, row, col) = (records[p].parent, records[p].row, records[p].col);
            }
            let table = parent.map_or(outer, |p| emitted[p]);
            let tag = table.map(|table| NestedParent { table, row, col });
            let cells = std::mem::take(&mut records[i].cells);
            let scripts = std::mem::take(&mut records[i].scripts);
            emitted.push(Some(emit_table(doc, cells, scripts, tag)));
        }
        Ok(())
    }
}

fn emit_table(
    doc: &mut InternalDocument,
    cells: Vec<Vec<String>>,
    scripts: Vec<crate::rendering::table_scripts::CellScriptAnnotation>,
    parent: Option<NestedParent>,
) -> u32 {
    let markdown = crate::rendering::common::render_table_markdown(&cells);
    let table_index = doc.push_table(Table {
        cells,
        markdown,
        ..Default::default()
    });
    let mut element = InternalElement::text(ElementKind::Table { table_index }, "", 0);
    let mut attributes = AHashMap::new();
    if !scripts.is_empty() {
        let encoded =
            serde_json::to_string(&scripts).expect("table script annotations contain only serializable values");
        attributes.insert(
            crate::rendering::table_scripts::TABLE_CELL_SCRIPTS_ATTRIBUTE.to_string(),
            encoded,
        );
    }
    if let Some(parent) = parent {
        let encoded = serde_json::to_string(&parent).expect("a nested table parent is serializable");
        attributes.insert(
            crate::types::internal::DOC_NESTED_TABLE_PARENT_ATTRIBUTE.to_string(),
            encoded,
        );
    }
    if !attributes.is_empty() {
        element.attributes = Some(attributes);
    }
    doc.push_element(element);
    table_index
}
