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
pub(crate) fn table_row_nodes<'a, 'input>(table_node: roxmltree::Node<'a, 'input>) -> Vec<(roxmltree::Node<'a, 'input>, bool)> {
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
pub(crate) fn extract_row_cells(row_node: roxmltree::Node, depth: usize) -> Vec<OdfCell> {
    row_node
        .children()
        .filter_map(|cell_node| {
            let text = match cell_node.tag_name().name() {
                "table-cell" => node_text_at(cell_node, depth).unwrap_or_default().trim().to_string(),
                "covered-table-cell" => String::new(),
                _ => return None,
            };
            Some(OdfCell {
                text,
                repeat: odf_repeat(cell_node, "number-columns-repeated"),
            })
        })
        .collect()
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
pub(crate) fn extract_node_text(node: roxmltree::Node) -> Option<String> {
    node_text_at(node, 0)
}

/// Deepest element nesting [`extract_node_text`] reads structurally.
pub(crate) const MAX_NODE_TEXT_NESTING: usize = 128;

/// Every descendant text node of `node`, one line per paragraph or heading, without recursing.
pub(crate) fn descendant_text(node: roxmltree::Node) -> Option<String> {
    let mut text = String::new();
    let mut pending = vec![node];
    while let Some(descendant) = pending.pop() {
        // Comments and cached pagination fields are not document text, even
        // when the nesting limit forces the iterative fallback.
        let name = descendant.tag_name().name();
        if name == "annotation" || is_odf_dropped_field(name) {
            continue;
        }
        pending.extend(descendant.children().rev());
        if descendant.is_text() {
            text.push_str(descendant.text().unwrap_or_default());
            continue;
        }
        match descendant.tag_name().name() {
            "p" | "h" if !text.is_empty() && !text.ends_with('\n') => text.push('\n'),
            "s" => text.push_str(&" ".repeat(odf_space_run(descendant))),
            "tab" => text.push('\t'),
            "line-break" => text.push('\n'),
            _ => {}
        }
    }
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod descendant_text_tests {
    use super::{MAX_NODE_TEXT_NESTING, extract_node_text};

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
            assert_eq!(extract_node_text(doc.root_element()).as_deref(), Some("beforeafter"));
        }
    }
}

fn node_text_at(node: roxmltree::Node, depth: usize) -> Option<String> {
    if depth >= MAX_NODE_TEXT_NESTING {
        return descendant_text(node);
    }

    let mut text_parts: Vec<String> = Vec::new();

    for child in node.children() {
        match child.tag_name().name() {
            "tab" => {
                text_parts.push("\t".to_string());
            }
            "s" => {
                text_parts.push(" ".repeat(odf_space_run(child)));
            }
            "line-break" => {
                text_parts.push("\n".to_string());
            }
            "annotation" | "annotation-end" => {}
            name if is_odf_dropped_field(name) => {
                // See `is_odf_dropped_field`: a field's cached display text
                // (e.g. a slide master's page-number placeholder) is not
                // real document content and must not be emitted verbatim
                // (#69).
            }
            "note" => {
                if let Some(note_text) = extract_note_inline(child, depth + 1) {
                    push_block_text(&mut text_parts, note_text);
                }
            }
            "p" | "h" | "list" | "list-item" => {
                if let Some(text) = node_text_at(child, depth + 1) {
                    push_block_text(&mut text_parts, text);
                }
            }
            "table" => {
                if let Some(text) = extract_table_inline(child, depth + 1) {
                    push_block_text(&mut text_parts, text);
                }
            }
            _ => {
                if child.is_text() {
                    text_parts.push(child.text().unwrap_or_default().to_string());
                } else if child.has_children()
                    && let Some(text) = node_text_at(child, depth + 1)
                {
                    // A span or link is read whole: its first text node alone
                    // loses whatever follows a nested span, space or tab.
                    text_parts.push(text);
                }
            }
        }
    }

    if text_parts.is_empty() {
        node.text().map(|s| s.to_string())
    } else {
        Some(text_parts.join(""))
    }
}

/// Append a block-level chunk of already-flattened text to `text_parts`,
/// separating it from whatever preceded it with a newline so nested
/// paragraphs/lists/tables/notes don't run into adjacent text (#117).
fn push_block_text(text_parts: &mut Vec<String>, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !text_parts.is_empty() {
        text_parts.push("\n".to_string());
    }
    text_parts.push(trimmed.to_string());
}

/// Flatten a `text:note` (footnote or endnote) into an inline aside for
/// contexts that cannot host a separate footnote element, such as a table
/// cell or list item (#117). Labels the aside by `text:note-class` so
/// footnotes and endnotes remain distinguishable even when flattened
/// (#118).
fn extract_note_inline(note: roxmltree::Node, depth: usize) -> Option<String> {
    let label = odt_note_label(note);

    let citation = note
        .children()
        .find(|n| n.tag_name().name() == "note-citation")
        .and_then(|n| node_text_at(n, depth))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let body = note
        .children()
        .find(|n| n.tag_name().name() == "note-body")
        .and_then(|n| node_text_at(n, depth))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match (citation, body) {
        (Some(c), Some(b)) => Some(format!("[{label} {c}: {b}]")),
        (None, Some(b)) => Some(format!("[{label}: {b}]")),
        (Some(c), None) => Some(format!("[{label} {c}]")),
        (None, None) => None,
    }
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

/// Flatten a nested `text:table` (a table inside a table cell or list item)
/// into row-per-line, cell-joined inline text (#117). The outer flat-string
/// contexts this feeds into cannot host a real nested `Table` element.
fn extract_table_inline(table_node: roxmltree::Node, depth: usize) -> Option<String> {
    let rows: Vec<String> = table_row_nodes(table_node)
        .into_iter()
        .filter_map(|(row_node, _)| {
            let cells = extract_row_cells(row_node, depth);
            (!cells.is_empty()).then(|| {
                let texts: Vec<&str> = cells.iter().map(|cell| cell.text.as_str()).collect();
                texts.join(" | ")
            })
        })
        .collect();
    (!rows.is_empty()).then(|| rows.join("\n"))
}
