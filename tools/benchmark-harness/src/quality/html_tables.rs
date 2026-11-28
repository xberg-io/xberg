//! Tables in a framework's output or a ground-truth `.html` sidecar, as [`TableNode`] grids.
//!
//! GFM pipe tables come from [`StructuralSidecar::from_markdown`]; HTML `<table>` elements come from
//! a small tolerant scanner with the same cell model as `scripts/build_structural_sidecar.py`'s
//! `_TableCollector`: each `<tr>` is a row, each `<td>`/`<th>` a cell carrying its `rowspan` and
//! `colspan`, `col` advancing by `colspan` (rows spanned from above are not skipped). Inline markup
//! inside a cell is flattened to its text, and a table nested inside a cell contributes text to
//! that cell rather than a table of its own.

use std::sync::LazyLock;

use regex::Regex;

use super::structural_sidecar::{Cell, StructuralNode, StructuralSidecar, TableNode};

static SPAN_ATTRIBUTE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(rowspan|colspan)\s*=\s*["']?\s*(\d+)"#).expect("invalid span attribute regex")
});

/// Every table in `text`: GFM pipe tables, then HTML tables.
pub fn tables_in_output(text: &str) -> Vec<TableNode> {
    let mut tables: Vec<TableNode> = StructuralSidecar::from_markdown(text)
        .nodes
        .into_iter()
        .filter_map(|node| match node {
            StructuralNode::Table(table) => Some(table),
            _ => None,
        })
        .collect();
    if text.to_ascii_lowercase().contains("<table") {
        tables.extend(parse_html_tables(text));
    }
    tables
}

#[derive(Default)]
struct TableBuilder {
    cells: Vec<Cell>,
    rows: usize,
    row_open: bool,
    col: usize,
    n_cols: usize,
    header_rows: usize,
    in_head: bool,
    cell: Option<Cell>,
}

impl TableBuilder {
    fn start_row(&mut self) {
        self.end_row();
        self.rows += 1;
        self.row_open = true;
        self.col = 0;
    }

    fn end_row(&mut self) {
        self.end_cell();
        self.row_open = false;
    }

    fn start_cell(&mut self, tag_body: &str, is_th: bool) {
        self.end_cell();
        if !self.row_open {
            self.start_row();
        }
        let span = |name: &str| {
            SPAN_ATTRIBUTE_RE
                .captures_iter(tag_body)
                .find(|captures| captures[1].eq_ignore_ascii_case(name))
                .and_then(|captures| captures[2].parse::<usize>().ok())
                .filter(|&value| value > 0)
                .unwrap_or(1)
        };
        let (rowspan, colspan) = (span("rowspan"), span("colspan"));
        let row = self.rows - 1;
        let is_header = is_th || self.in_head;
        if is_header {
            self.header_rows = self.header_rows.max(row + 1);
        }
        self.cell = Some(Cell {
            row,
            col: self.col,
            rowspan,
            colspan,
            is_header,
            text: String::new(),
        });
        self.col += colspan;
        self.n_cols = self.n_cols.max(self.col);
    }

    fn end_cell(&mut self) {
        if let Some(mut cell) = self.cell.take() {
            cell.text = cell.text.split_whitespace().collect::<Vec<_>>().join(" ");
            self.cells.push(cell);
        }
    }

    fn push_text(&mut self, text: &str) {
        if let Some(cell) = self.cell.as_mut() {
            cell.text.push_str(text);
        }
    }

    fn finish(mut self) -> TableNode {
        self.end_row();
        let n_rows = self.rows;
        TableNode {
            n_rows,
            n_cols: self.n_cols,
            header_rows: if self.header_rows > 0 {
                self.header_rows
            } else {
                usize::from(n_rows > 0)
            },
            cells: self.cells,
            spans_recoverable: true,
        }
    }
}

/// One lexical piece of HTML: a tag (lowercased name, closing flag, raw body) or text.
enum Piece<'a> {
    Tag { name: String, closing: bool, body: &'a str },
    Text(&'a str),
}

/// Split `html` into tags and text. Comments, doctypes and processing instructions are dropped; a
/// `<` that does not open a tag is text.
fn pieces(html: &str) -> Vec<Piece<'_>> {
    let mut pieces = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        if open > 0 {
            pieces.push(Piece::Text(&rest[..open]));
        }
        let after = &rest[open + 1..];
        if let Some(comment) = after.strip_prefix("!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
            continue;
        }
        let closing = after.starts_with('/');
        let name_start = usize::from(closing);
        let opens_tag = after[name_start..].starts_with(|c: char| c.is_ascii_alphabetic())
            || after.starts_with('!')
            || after.starts_with('?');
        let Some(close) = after.find('>').filter(|_| opens_tag) else {
            pieces.push(Piece::Text("<"));
            rest = after;
            continue;
        };
        let body = &after[..close];
        let name: String = body[name_start..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if !name.is_empty() {
            pieces.push(Piece::Tag { name, closing, body });
        }
        rest = &after[close + 1..];
    }
    if !rest.is_empty() {
        pieces.push(Piece::Text(rest));
    }
    pieces
}

/// Decode the character references tables commonly carry; unknown named references are kept.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let decoded = after.find(';').filter(|&end| end <= 10).and_then(|end| {
            let reference = &after[..end];
            let character = match reference {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => reference
                    .strip_prefix("#x")
                    .or_else(|| reference.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| reference.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                    .and_then(char::from_u32),
            };
            character.map(|character| (character, end))
        });
        match decoded {
            Some((character, end)) => {
                out.push(character);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Collects outermost tables from a stream of [`Piece`]s.
#[derive(Default)]
struct TableCollector {
    tables: Vec<TableNode>,
    builder: Option<TableBuilder>,
    depth: usize,
}

impl TableCollector {
    fn text(&mut self, text: &str) {
        if let Some(builder) = self.builder.as_mut() {
            builder.push_text(&decode_entities(text));
        }
    }

    fn table_tag(&mut self, closing: bool) {
        if !closing {
            self.depth += 1;
            if self.depth == 1 {
                self.builder = Some(TableBuilder::default());
            }
            return;
        }
        if self.depth == 1
            && let Some(finished) = self.builder.take()
        {
            self.tables.push(finished.finish());
        }
        self.depth = self.depth.saturating_sub(1);
    }

    fn tag(&mut self, name: &str, closing: bool, body: &str) {
        if name == "table" {
            self.table_tag(closing);
            return;
        }
        let Some(builder) = self.builder.as_mut() else {
            return;
        };
        if self.depth > 1 {
            builder.push_text(" ");
            return;
        }
        match (name, closing) {
            ("tr", false) => builder.start_row(),
            ("tr", true) => builder.end_row(),
            ("td" | "th", false) => builder.start_cell(body, name == "th"),
            ("td" | "th", true) => builder.end_cell(),
            ("thead", closing) => builder.in_head = !closing,
            ("br", _) => builder.push_text(" "),
            _ => {}
        }
    }

    fn finish(mut self) -> Vec<TableNode> {
        if let Some(unclosed) = self.builder.take() {
            self.tables.push(unclosed.finish());
        }
        self.tables
    }
}

/// Every outermost `<table>` in `html`, in document order.
pub fn parse_html_tables(html: &str) -> Vec<TableNode> {
    let mut collector = TableCollector::default();
    for piece in pieces(html) {
        match piece {
            Piece::Text(text) => collector.text(text),
            Piece::Tag { name, closing, body } => collector.tag(&name, closing, body),
        }
    }
    collector.finish()
}

#[cfg(test)]
#[path = "html_tables/tests.rs"]
mod tests;
