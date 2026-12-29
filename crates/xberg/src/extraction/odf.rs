//! Shared OpenDocument style parsing.

use ahash::AHashMap;

/// Resolved formatting properties for a text style.
#[derive(Default, Clone)]
pub(crate) struct OdtStyleProps {
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) underline: bool,
    pub(crate) strikethrough: bool,
    pub(crate) color: Option<String>,
    pub(crate) font_size: Option<String>,
}

/// Build a map from style-name to resolved formatting properties.
///
/// Parses `<style:style>` elements from the `office:automatic-styles` section
/// of content.xml and resolves `style:text-properties` attributes.
pub(crate) fn build_style_map(root: roxmltree::Node) -> AHashMap<String, OdtStyleProps> {
    let mut styles = AHashMap::new();
    for child in root.children() {
        if child.tag_name().name() == "automatic-styles" || child.tag_name().name() == "styles" {
            for style_node in child.children() {
                if style_node.tag_name().name() == "style"
                    && let Some(name) = style_node
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:style:1.0", "name"))
                        .or_else(|| style_node.attribute("style:name"))
                {
                    let mut props = OdtStyleProps::default();
                    for prop_child in style_node.children() {
                        if prop_child.tag_name().name() == "text-properties" {
                            if let Some(fw) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-weight",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-weight"))
                            {
                                props.bold = fw == "bold";
                            }
                            if let Some(fs) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-style",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-style"))
                            {
                                props.italic = fs == "italic";
                            }
                            if let Some(ul) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
                                    "text-underline-style",
                                ))
                                .or_else(|| prop_child.attribute("style:text-underline-style"))
                            {
                                props.underline = ul != "none";
                            }
                            if let Some(st) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
                                    "text-line-through-style",
                                ))
                                .or_else(|| prop_child.attribute("style:text-line-through-style"))
                            {
                                props.strikethrough = st != "none";
                            }
                            if let Some(color) = prop_child
                                .attribute(("urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0", "color"))
                                .or_else(|| prop_child.attribute("fo:color"))
                                && color != "#000000"
                            {
                                props.color = Some(color.to_string());
                            }
                            if let Some(size) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-size",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-size"))
                            {
                                props.font_size = Some(size.to_string());
                            }
                        }
                    }
                    styles.insert(name.to_string(), props);
                }
            }
        }
    }
    styles
}

/// Build a map from `text:list-style` name to whether that style is ordered
/// (numbered) or unordered (bulleted).
///
/// A list style is ordered if any of its level definitions is a
/// `text:list-level-style-number`; a style containing only
/// `text:list-level-style-bullet` levels is unordered. Scans
/// `office:automatic-styles` and `office:styles`, mirroring
/// [`build_style_map`], since a list style directly applied to a `text:list`
/// commonly lives in content.xml's automatic-styles while a shared/named one
/// lives in styles.xml's `office:styles` (#104: previously every ODT list was
/// hardcoded unordered regardless of its actual style).
pub(crate) fn build_list_style_map(root: roxmltree::Node) -> AHashMap<String, bool> {
    let mut styles = AHashMap::new();
    for child in root.children() {
        if child.tag_name().name() == "automatic-styles" || child.tag_name().name() == "styles" {
            for style_node in child.children() {
                if style_node.tag_name().name() == "list-style"
                    && let Some(name) = style_node
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:style:1.0", "name"))
                        .or_else(|| style_node.attribute("style:name"))
                {
                    let ordered = style_node
                        .children()
                        .any(|level| level.tag_name().name() == "list-level-style-number");
                    styles.insert(name.to_string(), ordered);
                }
            }
        }
    }
    styles
}

/// Upper bound on the spaces one `text:s` element expands to. `text:c` is an
/// unbounded integer, so a few bytes of XML could otherwise ask for gigabytes.
pub(crate) const MAX_ODF_SPACE_RUN: usize = 256;

/// Number of spaces a `text:s` element stands for: its `text:c` count, 1 when
/// the attribute is absent or not a positive number, capped at
/// [`MAX_ODF_SPACE_RUN`].
pub(crate) fn odf_space_run(node: roxmltree::Node) -> usize {
    node.attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "c"))
        .or_else(|| node.attribute("text:c"))
        .and_then(|count| count.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or(1)
        .min(MAX_ODF_SPACE_RUN)
}

/// ODF pagination field elements whose cached display text must not be emitted
/// as literal document content (#69).
///
/// `text:page-number` and `text:page-count` depend on a pagination pass this
/// extractor never performs, so there is no value it could resolve them to.
/// What they *do* carry is whatever the authoring application last cached as
/// the field's display text — and for a slide master, LibreOffice Impress
/// caches its own editor placeholder, the literal string `<number>`. Emitting
/// that verbatim puts a stray pseudo-tag into the extracted content.
///
/// Deliberately limited to the pagination fields. The sibling fields
/// (`text:date`, `text:time`, `text:file-name`, `text:author-name`) cache a
/// real last-computed value rather than a placeholder, and that value is text
/// the document visibly displays, so dropping them would lose content.
pub(crate) fn is_odf_dropped_field(tag_name: &str) -> bool {
    matches!(tag_name, "page-number" | "page-count")
}

/// ODF table namespace, used to resolve `table:*` attributes.
const ODF_TABLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";

/// One `table:table-cell` or `table:covered-table-cell` as written.
pub(crate) struct OdfCell {
    pub(crate) text: String,
    pub(crate) repeat: usize,
    /// Logical cells in nested tables already charged while reading this cell.
    pub(crate) nested_cells: usize,
}

/// The value of a `table:number-*-repeated` attribute, 1 when it is absent or not a positive number.
pub(crate) fn odf_repeat(node: roxmltree::Node, name: &str) -> usize {
    node.attribute((ODF_TABLE_NS, name))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or(1)
}

/// The rows of a table in order, through its header, group and plain row containers, each flagged when
/// it lies in `table:table-header-rows`.
pub(crate) fn table_row_nodes<'a, 'input>(
    table_node: roxmltree::Node<'a, 'input>,
) -> Vec<(roxmltree::Node<'a, 'input>, bool)> {
    let mut rows = Vec::new();
    let mut pending: Vec<_> = table_node.children().rev().map(|child| (child, false)).collect();
    while let Some((node, in_header)) = pending.pop() {
        match node.tag_name().name() {
            "table-row" => rows.push((node, in_header)),
            name @ ("table-header-rows" | "table-row-group" | "table-rows") => {
                let in_header = in_header || name == "table-header-rows";
                pending.extend(node.children().rev().map(|child| (child, in_header)));
            }
            _ => {}
        }
    }
    rows
}

/// The cells of a table row. A covered cell holds its column but none of the text.
pub(crate) fn extract_row_cells(
    row_node: roxmltree::Node,
    depth: usize,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Vec<OdfCell>> {
    let mut cells = Vec::new();
    for cell_node in row_node.children() {
        budget.step()?;
        let remaining = budget.remaining_table_cells();
        let text = match cell_node.tag_name().name() {
            "table-cell" => node_text_at(cell_node, depth, budget)?
                .unwrap_or_default()
                .trim()
                .to_string(),
            "covered-table-cell" => String::new(),
            _ => continue,
        };
        cells.push(OdfCell {
            text,
            repeat: odf_repeat(cell_node, "number-columns-repeated"),
            nested_cells: remaining.saturating_sub(budget.remaining_table_cells()),
        });
    }
    Ok(cells)
}

/// Extract text from a single XML node, handling spans, formatting, and
/// nested block content.
///
/// Used for contexts that can only carry a single flat string — table
/// cells, list items, header/footer paragraphs, frame descriptions — where
/// `collect_odt_annotations`'s richer element output has nowhere to go.
///
/// Recurses into every child rather than reading only `child.text()`, so
/// spans/paragraphs/lists/tables nested arbitrarily deep are no longer
/// silently dropped (#93, #117): a nested `text:list` or `text:table` is
/// flattened inline instead of vanishing, and a `text:note` is rendered as a
/// bracketed `[footnote: ...]`/`[endnote: ...]` aside (#118) instead of being
/// lost outright. `office:annotation` (a comment) is intentionally skipped
/// here — comments are extracted as their own elements from paragraph body
/// text (#100) and would otherwise leak into cell/list-item text.
///
/// # Arguments
/// * `node` - The XML node to extract text from
///
/// Elements nested past [`MAX_NODE_TEXT_NESTING`] contribute their text without its structure.
///
/// # Returns
/// * `Option<String>` - The extracted text with formatting preserved
pub(crate) fn extract_node_text(
    node: roxmltree::Node,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Option<String>> {
    node_text_at(node, 0, budget)
}

/// Deepest element nesting [`extract_node_text`] reads structurally.
pub(crate) const MAX_NODE_TEXT_NESTING: usize = 128;

/// Every descendant text node of `node`, one line per paragraph or heading, without recursing.
pub(crate) fn descendant_text(
    node: roxmltree::Node,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Option<String>> {
    let mut text = String::new();
    let mut current = Some(node);
    while let Some(descendant) = current {
        budget.step()?;
        // Comments and cached pagination fields are not document text.
        let name = descendant.tag_name().name();
        let skip = name == "annotation" || is_odf_dropped_field(name);
        let child = if skip { None } else { descendant.first_child() };
        current = child.or_else(|| {
            let mut cursor = descendant;
            loop {
                if cursor == node {
                    return None;
                }
                if let Some(sibling) = cursor.next_sibling() {
                    return Some(sibling);
                }
                cursor = cursor.parent()?;
            }
        });
        if skip {
            continue;
        }
        if descendant.is_text() {
            let part = descendant.text().unwrap_or_default();
            budget.account_text(part.len())?;
            text.push_str(part);
            continue;
        }
        match name {
            "p" | "h" if !text.is_empty() && !text.ends_with('\n') => {
                budget.account_text(1)?;
                text.push('\n');
            }
            "s" => {
                let count = odf_space_run(descendant);
                budget.account_text(count)?;
                text.extend(std::iter::repeat_n(' ', count));
            }
            "tab" | "line-break" => {
                budget.account_text(1)?;
                text.push(if name == "tab" { '\t' } else { '\n' });
            }
            _ => {}
        }
    }
    Ok((!text.is_empty()).then_some(text))
}

fn node_text_at(
    node: roxmltree::Node,
    depth: usize,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Option<String>> {
    if depth >= MAX_NODE_TEXT_NESTING {
        return descendant_text(node, budget);
    }

    let mut text_parts: Vec<String> = Vec::new();
    for child in node.children() {
        budget.step()?;
        match child.tag_name().name() {
            "tab" | "line-break" => {
                budget.account_text(1)?;
                text_parts.push(if child.tag_name().name() == "tab" { "\t" } else { "\n" }.to_string());
            }
            "s" => {
                let count = odf_space_run(child);
                budget.account_text(count)?;
                text_parts.push(" ".repeat(count));
            }
            "annotation" | "annotation-end" => {}
            name if is_odf_dropped_field(name) => {}
            "note" => {
                if let Some(text) = extract_note_inline(child, depth + 1, budget)? {
                    push_block_text(&mut text_parts, text, budget)?;
                }
            }
            "p" | "h" | "list" | "list-item" => {
                if let Some(text) = node_text_at(child, depth + 1, budget)? {
                    push_block_text(&mut text_parts, text, budget)?;
                }
            }
            "table" => {
                if let Some(text) = extract_table_inline(child, depth + 1, budget)? {
                    push_block_text(&mut text_parts, text, budget)?;
                }
            }
            _ => {
                if child.is_text() {
                    let text = child.text().unwrap_or_default();
                    budget.account_text(text.len())?;
                    text_parts.push(text.to_string());
                } else if child.has_children()
                    && let Some(text) = node_text_at(child, depth + 1, budget)?
                {
                    text_parts.push(text);
                }
            }
        }
    }

    if text_parts.is_empty() {
        let text = node.text();
        budget.account_text(text.map_or(0, str::len))?;
        Ok(text.map(str::to_string))
    } else {
        Ok(Some(text_parts.join("")))
    }
}

/// Append a block-level chunk of already-flattened text to `text_parts`,
/// separating it from whatever preceded it with a newline so nested
/// paragraphs/lists/tables/notes don't run into adjacent text (#117).
fn push_block_text(
    text_parts: &mut Vec<String>,
    text: String,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<()> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if !text_parts.is_empty() {
        budget.account_text(1)?;
        text_parts.push("\n".to_string());
    }
    text_parts.push(trimmed.to_string());
    Ok(())
}

/// Flatten a `text:note` (footnote or endnote) into an inline aside for
/// contexts that cannot host a separate footnote element, such as a table
/// cell or list item (#117). Labels the aside by `text:note-class` so
/// footnotes and endnotes remain distinguishable even when flattened
/// (#118).
fn extract_note_inline(
    note: roxmltree::Node,
    depth: usize,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Option<String>> {
    let label = odt_note_label(note);
    let mut part = |name| -> crate::error::Result<Option<String>> {
        let Some(node) = note.children().find(|n| n.tag_name().name() == name) else {
            return Ok(None);
        };
        Ok(node_text_at(node, depth, budget)?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    };
    let citation = part("note-citation")?;
    let body = part("note-body")?;
    let overhead = match (&citation, &body) {
        (Some(_), Some(_)) => label.len() + 5,
        (None, Some(_)) => label.len() + 4,
        (Some(_), None) => label.len() + 3,
        (None, None) => 0,
    };
    budget.account_text(overhead)?;
    Ok(match (citation, body) {
        (Some(c), Some(b)) => Some(format!("[{label} {c}: {b}]")),
        (None, Some(b)) => Some(format!("[{label}: {b}]")),
        (Some(c), None) => Some(format!("[{label} {c}]")),
        (None, None) => None,
    })
}

/// Resolve a `text:note`'s `text:note-class` to a human-readable label,
/// defaulting to `"footnote"` per the ODF spec when the attribute is absent
/// (#118).
pub(crate) fn odt_note_label(note: roxmltree::Node) -> &'static str {
    let note_class = note
        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "note-class"))
        .or_else(|| note.attribute("text:note-class"))
        .unwrap_or("footnote");
    if note_class == "endnote" { "endnote" } else { "footnote" }
}

/// Build the bounded grid used for both structured and inline ODF tables.
/// Repeated empty trailing cells and empty rows are padding, not content.
pub(crate) fn extract_table_grid(
    table_node: roxmltree::Node,
    depth: usize,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<(Vec<Vec<String>>, bool)> {
    struct Row {
        cells: Vec<OdfCell>,
        columns: usize,
        copies: usize,
    }

    let mut rows = Vec::new();
    let mut width = 1;
    let mut first_row_is_header = false;
    for (row_node, in_header) in table_row_nodes(table_node) {
        budget.step()?;
        let cells = extract_row_cells(row_node, depth, budget)?;
        if cells.is_empty() {
            continue;
        }
        first_row_is_header |= in_header && rows.is_empty();
        let total = |cells: &[OdfCell]| cells.iter().fold(0usize, |sum, cell| sum.saturating_add(cell.repeat));
        let columns = total(&cells);
        let blank_from = cells
            .iter()
            .rposition(|cell| !cell.text.is_empty())
            .map_or(0, |i| i + 1);
        let blank_tail = &cells[blank_from..];
        let used = if blank_tail.iter().any(|cell| cell.repeat > 1) {
            columns - total(blank_tail)
        } else {
            columns
        };
        width = width.max(used);
        let copies = if blank_from == 0 {
            1
        } else {
            odf_repeat(row_node, "number-rows-repeated")
        };
        rows.push(Row { cells, columns, copies });
    }

    let mut cell_count = 0usize;
    let mut rendered_cells = 0usize;
    let mut line_count = 0usize;
    let mut repeated_bytes = 0usize;
    for row in &rows {
        let mut left = row.columns.min(width);
        let positions = left.saturating_mul(row.copies);
        rendered_cells = rendered_cells.saturating_add(positions);
        cell_count = cell_count.saturating_add(positions);
        line_count = line_count.saturating_add(row.copies);
        for cell in &row.cells {
            let written = cell.repeat.min(left);
            left -= written;
            let repeats = written.saturating_mul(row.copies).saturating_sub(1);
            cell_count = cell_count.saturating_add(cell.nested_cells.saturating_mul(repeats));
            repeated_bytes = repeated_bytes.saturating_add(cell.text.len().saturating_mul(repeats));
        }
    }
    budget.add_cells(cell_count)?;
    budget.account_text(repeated_bytes)?;
    // Admit the expansion work before allocating a potentially very wide row.
    for _ in 0..rendered_cells.saturating_add(line_count) {
        budget.step()?;
    }

    let mut grid = Vec::new();
    for row in rows {
        let length = row.columns.min(width);
        let mut cells = Vec::with_capacity(length);
        for cell in row.cells {
            let written = cell.repeat.min(length - cells.len());
            cells.extend(std::iter::repeat_n(cell.text, written));
        }
        grid.extend(std::iter::repeat_n(cells, row.copies));
    }
    Ok((grid, first_row_is_header))
}

/// Flatten a nested table into row-per-line, cell-joined inline text (#117).
fn extract_table_inline(
    table_node: roxmltree::Node,
    depth: usize,
    budget: &mut crate::security::SecurityBudget,
) -> crate::error::Result<Option<String>> {
    let (grid, _) = extract_table_grid(table_node, depth, budget)?;
    if grid.is_empty() {
        return Ok(None);
    }
    let separators = grid.iter().fold(grid.len().saturating_sub(1), |sum, row| {
        sum.saturating_add(row.len().saturating_sub(1).saturating_mul(3))
    });
    budget.account_text(separators)?;
    let lines: Vec<String> = grid.iter().map(|row| row.join(" | ")).collect();
    Ok(Some(lines.join("\n")))
}

#[cfg(test)]
mod descendant_text_tests {
    use super::{MAX_NODE_TEXT_NESTING, extract_node_text, extract_row_cells};
    use crate::security::{SecurityBudget, SecurityLimits};

    #[test]
    fn a_single_unrepeated_cell_is_charged_before_materializing_text() {
        let doc = roxmltree::Document::parse("<table-row><table-cell>abcdef</table-cell></table-row>").unwrap();
        let limits = SecurityLimits {
            max_content_size: 5,
            ..Default::default()
        };
        assert!(extract_row_cells(doc.root_element(), 0, &mut SecurityBudget::from_limits(&limits)).is_err());
        let limits = SecurityLimits {
            max_content_size: 6,
            ..Default::default()
        };
        let cells = extract_row_cells(doc.root_element(), 0, &mut SecurityBudget::from_limits(&limits)).unwrap();
        assert_eq!(cells[0].text, "abcdef");
    }

    #[test]
    fn deeply_nested_space_runs_obey_growth_and_cancellation_limits() {
        let xml = format!(
            r#"<p xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">{}{}{}</p>"#,
            "<span>".repeat(MAX_NODE_TEXT_NESTING),
            r#"<text:s text:c="256"/>"#.repeat(8),
            "</span>".repeat(MAX_NODE_TEXT_NESTING),
        );
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let limits = SecurityLimits {
            max_content_size: 1000,
            ..Default::default()
        };
        assert!(matches!(
            extract_node_text(doc.root_element(), &mut SecurityBudget::from_limits(&limits)),
            Err(crate::XbergError::Security { .. })
        ));
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        assert!(matches!(
            extract_node_text(
                doc.root_element(),
                &mut SecurityBudget::from_limits(&limits).with_cancel(Some(&token))
            ),
            Err(crate::XbergError::Cancelled)
        ));
    }

    #[test]
    fn deeply_nested_text_omits_cached_pagination_fields() {
        let content = "before<page-number>3</page-number><page-count>9</page-count>\
                       <annotation>comment</annotation>after";
        let shallow = format!("<p>{content}</p>");
        let deep = format!(
            "<p>{}{}{}</p>",
            "<span>".repeat(MAX_NODE_TEXT_NESTING),
            content,
            "</span>".repeat(MAX_NODE_TEXT_NESTING)
        );
        for xml in [&shallow, &deep] {
            let doc = roxmltree::Document::parse(xml).expect("valid synthetic XML");
            assert_eq!(
                extract_node_text(
                    doc.root_element(),
                    &mut crate::security::SecurityBudget::with_defaults()
                )
                .unwrap()
                .as_deref(),
                Some("beforeafter")
            );
        }
    }
}
