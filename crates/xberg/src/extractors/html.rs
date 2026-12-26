//! HTML document extractor.

mod encoding;

use crate::Result;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extractors::SyncExtractor;
use crate::extractors::security::{SecurityBudget, SecurityError, SecurityLimits};
use crate::plugins::extractor::BuiltinExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::text::utf8_validation;
#[cfg(test)]
use crate::types::Table;
use crate::types::document_structure::TextAnnotation;
use crate::types::extraction::ExtractedImage;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::uri::{ExtractedUri, classify_uri};
use crate::types::{HtmlMetadata, Metadata, TableGrid};
use async_trait::async_trait;
use bytes::Bytes;
use encoding::{declared_html_encoding, xml_declared_encoding};
use html_to_markdown_rs::InlineImageFormat;
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
#[cfg(feature = "tokio-runtime")]
use std::path::Path;
use std::rc::Rc;

#[cfg(feature = "office")]
mod math_markdown;
#[cfg(feature = "office")]
pub(crate) use math_markdown::convert_html_to_markdown_with_latex_math;
#[cfg(feature = "office")]
use math_markdown::tex_is_blank;

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const HTML_WARNING_SOURCE: &str = "html";

#[cfg_attr(alef, alef(skip))]
/// HTML document extractor using html-to-markdown.
pub struct HtmlExtractor;

impl Default for HtmlExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl HtmlExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// The address and title of a link.
type LinkTarget = (String, Option<String>);

/// For each picture address, the link around each `<img>` that names it, in document order.
type PictureLinks = HashMap<String, VecDeque<Option<Rc<LinkTarget>>>>;

/// The links around the pictures of `html`. html-to-markdown's structure holds a picture but not
/// the link around it, so it is read from the source. A picture whose address the conversion
/// rewrote (a base URL, a lazy-loading attribute) is not found and stays without its link. ~keep
fn source_picture_links(html: &str) -> PictureLinks {
    use html_to_markdown_rs::dom::Node;

    let mut pictures = PictureLinks::new();
    let Ok(dom) = html_to_markdown_rs::dom::parse(html, html_to_markdown_rs::dom::ParserOptions::new()) else {
        return pictures;
    };
    let parser = dom.parser();
    // The open link and the index of the first node after it.
    let mut link: Option<(usize, Rc<LinkTarget>)> = None;
    for (index, node) in dom.nodes().iter().enumerate() {
        if link.as_ref().is_some_and(|(end, _)| index >= *end) {
            link = None;
        }
        let Node::Tag(tag) = node else {
            continue;
        };
        let attribute = |name: &'static str| {
            let value = tag.attributes().get(name).flatten()?;
            Some(crate::extraction::html::decode_attribute(&value.as_utf8_str()).into_owned())
        };
        let name = tag.name().as_utf8_str();
        if name.eq_ignore_ascii_case("a") {
            link = attribute("href").filter(|href| !href.is_empty()).map(|href| {
                let end = index + 1 + tag.children().all(parser).len();
                (end, Rc::new((href, attribute("title"))))
            });
        } else if name.eq_ignore_ascii_case("img")
            && let Some(src) = attribute("src")
        {
            let target = link.as_ref().map(|(_, target)| Rc::clone(target));
            pictures.entry(src).or_default().push_back(target);
        }
    }
    pictures
}

/// [`source_picture_links`], read only for a structure that holds a picture with an address.
fn picture_links_for(structure: &html_to_markdown_rs::types::DocumentStructure, html: &str) -> PictureLinks {
    use html_to_markdown_rs::types::NodeContent;

    let mut kept: HashMap<&str, usize> = HashMap::new();
    for node in &structure.nodes {
        if let NodeContent::Image { src: Some(src), .. } = &node.content {
            *kept.entry(src.as_str()).or_default() += 1;
        }
    }
    if kept.is_empty() {
        return PictureLinks::new();
    }
    let mut pictures = source_picture_links(html);
    // The conversion drops the pictures of a menu or a hidden block, which shifts the order. Unless
    // every picture of the address has the same link, no link is better than a wrong one. ~keep
    pictures.retain(|src, links| {
        kept.get(src.as_str()) == Some(&links.len()) || links.iter().all(|link| Some(link) == links.front())
    });
    pictures
}

/// The address of each picture written in the cells of `grid`, with how often it stands there.
fn cell_pictures(grid: &html_to_markdown_rs::types::TableGrid) -> HashMap<String, usize> {
    let mut pictures = HashMap::new();
    for cell in &grid.cells {
        for picture in cell.content.split("![").skip(1) {
            let Some((_, target)) = picture.split_once("](") else {
                continue;
            };
            let address = match target.strip_prefix('<') {
                Some(target) => target.split('>').next(),
                None => target.split([')', ' ']).next(),
            };
            *pictures.entry(address.unwrap_or_default().to_owned()).or_default() += 1;
        }
    }
    pictures
}

/// An HTML `<table>` resolved onto xberg's dense grid, with the source cell
/// roles and merge geometry kept alongside it.
struct SourceTable {
    cells: Vec<Vec<String>>,
    /// Positions, spans and `<th>` roles of the source cells.
    grid: TableGrid,
    /// Column labels the source itself declares, i.e. a first row made only of
    /// header cells. `None` when the first row mixes header and data cells or
    /// declares no header at all: a label list the source does not show would
    /// be inferred structure, not preserved structure.
    columns: Option<Vec<String>>,
    /// The cells' `<sup>`/`<sub>` the conversion wrote, as annotations on cell text without them.
    scripts: Vec<crate::types::TableCellAnnotation>,
}

impl SourceTable {
    /// `source_scripts` is, per source cell in document order, the number of `<sub>`/`<sup>`
    /// elements it holds, `None` for a cell that spells a script tag; see [`source_table_scripts`].
    fn from_grid(
        source: &html_to_markdown_rs::types::TableGrid,
        source_scripts: Option<&[Option<usize>]>,
        budget: &mut SecurityBudget,
    ) -> std::result::Result<Self, SecurityError> {
        let (mut cells, mut grid) = crate::extraction::grid_flatten::flatten_positioned_cells_with_roles(
            source.rows as usize,
            source.cells.iter().map(|cell| {
                (
                    cell.row,
                    cell.row_span,
                    cell.col_span,
                    cell.is_header,
                    plain_structure_text(&cell.content, &mut []).into_owned(),
                )
            }),
            budget,
        )?;
        let scripts = match source_scripts {
            Some(source_scripts) if grid.cells.len() == source_scripts.len() => {
                // The flattening keeps each row's cells in order and the rows in order, so a
                // stable sort by source row lines its cells up with the source cells. ~keep
                let mut order: Vec<usize> = (0..source_scripts.len()).collect();
                order.sort_by_key(|&index| source.cells[index].row);
                // The conversion writes a source's literal `&lt;sub&gt;` text as `<sub>` too, so a
                // cell's tags are the conversion's own only when its source text spells none. ~keep
                let expected = order
                    .iter()
                    .zip(&grid.cells)
                    .filter_map(|(&index, placed)| {
                        let count = source_scripts[index]?;
                        (!names_script_tag(&source.cells[index].text))
                            .then_some(((placed.row as usize, placed.col as usize), count))
                    })
                    .collect();
                split_cell_scripts(&mut cells, &mut grid, &expected)
            }
            _ => Vec::new(),
        };
        let columns = first_row_labels(&cells, &grid);
        Ok(Self {
            cells,
            grid,
            columns,
            scripts,
        })
    }

    /// Whether the source grid carries structure the dense cell grid cannot:
    /// a header role or a merge. Without one the cheap text-only path renders
    /// the same table, so no retained grid is attached.
    fn carries_structure(&self) -> bool {
        self.grid
            .cells
            .iter()
            .any(|cell| cell.is_header || cell.row_span > 1 || cell.col_span > 1)
    }

    /// Push the table and, when it carries structure, the retained grid that
    /// lets HTML output emit the source roles and spans.
    fn push(self, b: &mut InternalDocumentBuilder) -> u32 {
        let carries_structure = self.carries_structure();
        // The source declares a header row by marking cells of its first row. ~keep
        let has_header = self.grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header);
        let SourceTable {
            cells,
            grid,
            columns,
            scripts,
        } = self;
        let element = b.push_table_from_cells_with_header(&cells, has_header, columns, None, None);
        b.set_cell_annotations(element, scripts);
        if carries_structure {
            let encoded = serde_json::to_string(&grid).expect("a table grid is always serialisable");
            b.merge_attribute(element, crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE, encoded);
        }
        element
    }
}

/// Move the `<sup>`/`<sub>` pairs the conversion wrote into each cell out of its text and into
/// script annotations, so a cell holds the same text however it is rendered: re-rendered from its
/// elements, a tag left in the text would be escaped. The retained grid's copy of each cell gets
/// the same text. Only a cell in `expected` moves, and nothing moves unless each such cell holds
/// exactly the number of script elements its source cell has: the conversion also writes a tag
/// spelled in an attribute (`title`, `alt`) or in text as `<sub>`, and such a tag must stay text,
/// so a cell that spells one is left out of `expected`. ~keep
fn split_cell_scripts(
    cells: &mut [Vec<String>],
    grid: &mut TableGrid,
    expected: &ahash::AHashMap<(usize, usize), usize>,
) -> Vec<crate::types::TableCellAnnotation> {
    let mut split = Vec::new();
    for (row, values) in cells.iter().enumerate() {
        for (col, cell) in values.iter().enumerate() {
            let Some(&count) = expected.get(&(row, col)) else {
                continue;
            };
            let Some((text, annotations)) = crate::rendering::split_script_tags(cell) else {
                return Vec::new();
            };
            if annotations.len() != count {
                return Vec::new();
            }
            if !annotations.is_empty() {
                split.push((row, col, text, annotations));
            }
        }
    }
    let mut retained: ahash::AHashMap<(usize, usize), Vec<usize>> = ahash::AHashMap::new();
    for (index, grid_cell) in grid.cells.iter().enumerate() {
        retained
            .entry((grid_cell.row as usize, grid_cell.col as usize))
            .or_default()
            .push(index);
    }
    let mut scripts = Vec::new();
    for (row, col, text, annotations) in split {
        let cell = &mut cells[row][col];
        for &index in retained.get(&(row, col)).map(Vec::as_slice).unwrap_or_default() {
            let grid_cell = &mut grid.cells[index];
            if grid_cell.content == *cell {
                grid_cell.content.clone_from(&text);
            }
        }
        *cell = text;
        scripts.extend(
            annotations
                .into_iter()
                .map(|annotation| crate::types::TableCellAnnotation {
                    row: row as u32,
                    col: col as u32,
                    annotation,
                }),
        );
    }
    scripts
}

/// A source table's script element count per cell, `None` for a cell that spells a script tag;
/// `None` for a table whose cells cannot be read on their own.
type TableScripts = Option<Vec<Option<usize>>>;

/// Per table of `html`, in document order, the number of `<sub>`/`<sup>` elements with text in
/// each of its `td`/`th` cells, in document order within `thead`, body rows and `tfoot`, in that
/// order. Only a cell's own scripts count, not those of a
/// caption or of code-like content (`kbd`, `samp`, `tt`, `code`, `pre`, `script`, `style`,
/// `template`, `noscript`, `math`, `svg`). A cell gets `None` when any text or attribute value in
/// it spells a script tag, which the conversion writes like a real one. A table gets `None` when
/// it holds another table, which the conversion reads as two tables, or when text or an attribute
/// value under it but outside its cells spells a script tag. The conversion's tables line up with
/// these by position only, so a reading that reaches a different number of tables is not used at
/// all. `None` for the whole document when it does not parse. ~keep
fn source_table_scripts(html: &str) -> Option<Vec<TableScripts>> {
    use html_to_markdown_rs::dom::Node;

    let dom = html_to_markdown_rs::dom::parse(html, html_to_markdown_rs::dom::ParserOptions::new()).ok()?;
    let parser = dom.parser();
    let nodes = dom.nodes();
    let name = |node: &Node<'_>| match node {
        Node::Tag(tag) => Some(tag.name().as_utf8_str().to_ascii_lowercase()),
        _ => None,
    };
    let end = |index: usize| match &nodes[index] {
        Node::Tag(tag) => index + 1 + tag.children().all(parser).len(),
        _ => index + 1,
    };
    let node_spells_tag = |node: &Node<'_>| match node {
        Node::Raw(text) => spells_script_tag(&text.as_utf8_str()),
        Node::Tag(tag) => tag
            .attributes()
            .iter()
            .any(|(_, value)| value.is_some_and(|value| spells_script_tag(&value))),
        Node::Comment(_) => false,
    };
    let has_text = |index: usize| {
        nodes[index + 1..end(index)].iter().any(|node| match node {
            Node::Raw(text) => !decode_markup_entities(&text.as_utf8_str()).trim().is_empty(),
            _ => false,
        })
    };
    let mut counts = Vec::new();
    for (table, node) in nodes.iter().enumerate() {
        if name(node).as_deref() != Some("table") {
            continue;
        }
        let table_end = end(table);
        if nodes[table + 1..table_end]
            .iter()
            .any(|node| name(node).as_deref() == Some("table"))
        {
            counts.push(None);
            continue;
        }
        let cell_scripts = |cell: usize, cell_end: usize| {
            if nodes[cell..cell_end].iter().any(node_spells_tag) {
                return None;
            }
            let (mut count, mut index) = (0, cell + 1);
            while index < cell_end {
                match name(&nodes[index]).as_deref() {
                    Some(
                        "kbd" | "samp" | "tt" | "code" | "pre" | "script" | "style" | "template" | "noscript" | "math"
                        | "svg",
                    ) => {
                        index = end(index);
                        continue;
                    }
                    Some("sub" | "sup") if has_text(index) => count += 1,
                    _ => {}
                }
                index += 1;
            }
            Some(count)
        };
        // The conversion reads the row groups as the HTML table model orders them, `thead` first
        // and `tfoot` last, so each cell is ranked by its top-level group to pair with it. ~keep
        let mut groups = Vec::new();
        let mut child = table + 1;
        while child < table_end {
            let rank: u8 = match name(&nodes[child]).as_deref() {
                Some("thead") => 1,
                Some("tfoot") => 3,
                _ => 2,
            };
            groups.push((child..end(child), rank));
            child = end(child);
        }
        // Cells come in document order, so the group holding each one is found by moving forward. ~keep
        let mut group = 0;
        let (mut cells, mut index) = (Some(Vec::new()), table + 1);
        while index < table_end {
            if matches!(name(&nodes[index]).as_deref(), Some("td" | "th")) {
                let cell_end = end(index);
                while groups.get(group).is_some_and(|(range, _)| range.end <= index) {
                    group += 1;
                }
                let rank = groups
                    .get(group)
                    .filter(|(range, _)| range.contains(&index))
                    .map_or(2, |(_, rank)| *rank);
                if let Some(cells) = cells.as_mut() {
                    cells.push((rank, cell_scripts(index, cell_end)));
                }
                index = cell_end;
                continue;
            }
            if node_spells_tag(&nodes[index]) {
                cells = None;
            }
            index += 1;
        }
        counts.push(cells.map(|mut cells| {
            cells.sort_by_key(|(rank, _)| *rank);
            cells.into_iter().map(|(_, scripts)| scripts).collect()
        }));
    }
    Some(counts)
}

/// Whether `raw` source text, its character references decoded, spells a `<sub>` or `<sup>` tag.
fn spells_script_tag(raw: &str) -> bool {
    if !raw.contains(['<', '&']) {
        return false;
    }
    names_script_tag(&decode_markup_entities(raw))
}

/// Whether decoded `text` holds a `<sub` or `<sup` tag name, opening or closing, in any case. A
/// longer name that starts the same (`<subject>`) is not a script tag. ~keep
fn names_script_tag(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["<sub", "<sup", "</sub", "</sup"].iter().any(|tag| {
        text.match_indices(tag).any(|(at, _)| {
            text[at + tag.len()..]
                .chars()
                .next()
                .is_none_or(|next| next == '>' || next == '/' || next.is_ascii_whitespace())
        })
    })
}

/// `raw` with its numeric character references and the named ones that can spell markup or
/// whitespace decoded: `lt`, `gt`, `amp`, `sol`, `quot`, `apos`, `nbsp` with or without `;`, and
/// the space references (`ensp`, `ThinSpace`, `Tab`, ...) with it. Other named references stay as
/// written, which only ever reads as text. ~keep
fn decode_markup_entities(raw: &str) -> Cow<'_, str> {
    if !raw.contains('&') {
        return Cow::Borrowed(raw);
    }
    const NAMED: [(&str, char); 7] = [
        ("lt", '<'),
        ("gt", '>'),
        ("amp", '&'),
        ("sol", '/'),
        ("quot", '"'),
        ("apos", '\''),
        ("nbsp", '\u{a0}'),
    ];
    // HTML recognises these only with `;` and by exact case. ~keep
    const SPACES: [(&str, char); 10] = [
        ("ensp", '\u{2002}'),
        ("emsp13", '\u{2004}'),
        ("emsp14", '\u{2005}'),
        ("emsp", '\u{2003}'),
        ("thinsp", '\u{2009}'),
        ("hairsp", '\u{200a}'),
        ("ThinSpace", '\u{2009}'),
        ("MediumSpace", '\u{205f}'),
        ("Tab", '\t'),
        ("NewLine", '\n'),
    ];
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let numeric = after.strip_prefix('#').and_then(|number| {
            let (digits, radix) = match number.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (number, 10),
            };
            let len = digits.chars().take_while(|c| c.is_digit(radix)).count();
            let value = u32::from_str_radix(&digits[..len], radix)
                .ok()
                .and_then(char::from_u32)?;
            let consumed = (number.len() - digits.len()) + len + 1;
            Some((value, consumed))
        });
        let named = || {
            let space = SPACES.iter().find_map(|(name, value)| {
                let head = after.get(..name.len() + 1)?;
                (head.strip_suffix(';')? == *name).then_some((*value, name.len()))
            });
            space.or_else(|| {
                NAMED.iter().find_map(|(name, value)| {
                    let head = after.get(..name.len())?;
                    head.eq_ignore_ascii_case(name).then_some((*value, name.len()))
                })
            })
        };
        match numeric.or_else(named) {
            Some((value, consumed)) => {
                out.push(value);
                let consumed = consumed + usize::from(after[consumed..].starts_with(';'));
                rest = &after[consumed..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// The script element counts of the conversion's `tables` tables, read from the source when the
/// converted text holds a script tag. Empty when not needed or when the source reading reaches a
/// different set of tables.
fn source_script_readings(html: &str, converted: &str, tables: usize) -> Vec<TableScripts> {
    // A cell's script tags are moved to annotations only against the source reading. ~keep
    let scripted = tables > 0 && (converted.contains("<sub>") || converted.contains("<sup>"));
    scripted
        .then(|| source_table_scripts(html))
        .flatten()
        .filter(|scripts| scripts.len() == tables)
        .unwrap_or_default()
}

/// Number of table nodes the conversion's structure holds.
fn table_count(structure: &html_to_markdown_rs::types::DocumentStructure) -> usize {
    structure
        .nodes
        .iter()
        .filter(|node| matches!(node.content, html_to_markdown_rs::types::NodeContent::Table { .. }))
        .count()
}

/// Column labels the source shows as its first row, or `None` when the row is
/// not entirely header cells.
///
/// A `<th>` row is a declaration the source makes; treating any other first row
/// as column labels would invent a header over data that has none.
fn first_row_labels(cells: &[Vec<String>], grid: &TableGrid) -> Option<Vec<String>> {
    let mut saw_header_cell = false;
    for cell in grid.cells.iter().filter(|cell| cell.row == 0) {
        if !cell.is_header {
            return None;
        }
        saw_header_cell = true;
    }
    saw_header_cell.then(|| cells.first().cloned().unwrap_or_default())
}

/// What is read from the source beside the structure: script counts in the order tables are visited,
/// and the links around pictures.
struct SourceReadings<'a> {
    scripts: &'a [TableScripts],
    cursor: usize,
    pictures: PictureLinks,
    /// The pictures of the table just written. The structure lists them again right after it.
    in_table: HashMap<String, usize>,
}

impl<'a> SourceReadings<'a> {
    /// The counts of the next table in document order, when the source reading
    /// reached this table at all.
    fn next(&mut self) -> Option<&'a [Option<usize>]> {
        let index = self.cursor;
        self.cursor = index + 1;
        self.scripts.get(index).and_then(Option::as_deref)
    }
}

impl HtmlExtractor {
    /// Map html-to-markdown's `DocumentStructure` into xberg's `InternalDocument`.
    ///
    /// Walks the flat node array from html-to-markdown and uses `InternalDocumentBuilder`
    /// to construct the equivalent xberg representation. Skips `RawBlock` nodes
    /// (script/style content) and `MetadataBlock` nodes (handled by metadata extraction).
    ///
    /// `budget` enforces hostile-input limits (iteration count, nesting depth, entity
    /// length, cumulative content size, table cells). Any limit violation is converted
    /// into a `XbergError::Security` via the `?` operator.
    fn map_document_structure(
        doc_structure: &html_to_markdown_rs::types::DocumentStructure,
        table_scripts: &[TableScripts],
        pictures: PictureLinks,
        inject_placeholders: bool,
        budget: &mut SecurityBudget,
    ) -> crate::Result<InternalDocument> {
        let mut b = InternalDocumentBuilder::new("html");
        let mut source = SourceReadings {
            scripts: table_scripts,
            cursor: 0,
            pictures,
            in_table: HashMap::new(),
        };

        let root_indices: Vec<usize> = doc_structure
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.parent.is_none())
            .map(|(i, _)| i)
            .collect();

        Self::walk_nodes(
            doc_structure,
            &root_indices,
            &mut b,
            &mut source,
            inject_placeholders,
            budget,
        )?;

        Ok(b.build())
    }

    /// Recursively walk document nodes and push them into the builder.
    ///
    /// Calls `budget` validators on each node visited to enforce hostile-input limits.
    fn walk_nodes(
        doc: &html_to_markdown_rs::types::DocumentStructure,
        indices: &[usize],
        b: &mut InternalDocumentBuilder,
        source: &mut SourceReadings<'_>,
        inject_placeholders: bool,
        budget: &mut SecurityBudget,
    ) -> crate::Result<()> {
        use html_to_markdown_rs::types::NodeContent as HC;

        for &idx in indices {
            budget.step()?;

            let Some(node) = doc.nodes.get(idx) else {
                continue;
            };
            if !matches!(node.content, HC::Image { .. }) {
                source.in_table.clear();
            }

            match &node.content {
                HC::Heading { level, text } => {
                    let mut annotations = map_annotations(&node.annotations);
                    let text = plain_structure_text(text, &mut annotations);
                    budget.account_text(text.len())?;
                    let elem_idx = b.push_heading(*level, &text, None, None);
                    push_link_uris_from_annotations(&annotations, &text, b);
                    if !annotations.is_empty() {
                        b.set_annotations(elem_idx, annotations);
                    }
                }
                HC::Paragraph { text } => {
                    let mut annotations = map_annotations(&node.annotations);
                    let text = plain_structure_text(text, &mut annotations);
                    budget.account_text(text.len())?;
                    push_link_uris_from_annotations(&annotations, &text, b);
                    b.push_paragraph(&text, annotations, None, None);
                }
                HC::List { ordered } => {
                    budget.enter()?;
                    b.push_list(*ordered);
                    let child_indices: Vec<usize> = node.children.iter().map(|&i| i as usize).collect();
                    Self::walk_nodes(doc, &child_indices, b, source, inject_placeholders, budget)?;
                    b.end_list();
                    budget.leave();
                }
                HC::ListItem { text } => {
                    budget.enter()?;
                    let ordered = node
                        .parent
                        .and_then(|p| doc.nodes.get(p as usize))
                        .map(|parent| matches!(parent.content, HC::List { ordered: true }))
                        .unwrap_or(false);
                    let mut annotations = map_annotations(&node.annotations);
                    let text = plain_structure_text(text, &mut annotations);
                    push_link_uris_from_annotations(&annotations, &text, b);
                    budget.account_text(text.len())?;
                    b.push_list_item(&text, ordered, annotations, None, None);

                    if !node.children.is_empty() {
                        let child_indices: Vec<usize> = node.children.iter().map(|&i| i as usize).collect();
                        Self::walk_nodes(doc, &child_indices, b, source, inject_placeholders, budget)?;
                    }
                    budget.leave();
                }
                HC::Table { grid } => {
                    SourceTable::from_grid(grid, source.next(), budget)?.push(b);
                    source.in_table = cell_pictures(grid);
                }
                HC::Image { description, src, .. } => {
                    let text = plain_structure_text(description.as_deref().unwrap_or(""), &mut []);
                    let text = text.as_ref();
                    let link = src
                        .as_ref()
                        .and_then(|src| source.pictures.get_mut(src.as_str()))
                        .and_then(VecDeque::pop_front)
                        .flatten();
                    // Each picture of a link holds its own copy of the address and title. ~keep
                    if let Some(target) = &link {
                        budget.account_text(target.0.len() + target.1.as_ref().map_or(0, String::len))?;
                    }
                    let in_table = src
                        .as_ref()
                        .and_then(|src| source.in_table.get_mut(src.as_str()))
                        .is_some_and(|left| {
                            let found = *left > 0;
                            *left = left.saturating_sub(1);
                            found
                        });
                    if inject_placeholders && !in_table && (!text.is_empty() || src.is_some()) {
                        let display = if let Some(src) = src {
                            if text.is_empty() {
                                format!("![]({})", src)
                            } else {
                                format!("![{}]({})", text, src)
                            }
                        } else {
                            text.to_string()
                        };
                        budget.account_text(display.len())?;
                        let annotations = link
                            .iter()
                            .map(|target| {
                                crate::types::builder::link(0, display.len() as u32, &target.0, target.1.as_deref())
                            })
                            .collect();
                        let element = b.push_paragraph(&display, annotations, None, None);
                        if let Some(src) = src {
                            let picture = crate::types::internal::MarkdownInlineImage {
                                alt: text.to_string(),
                                url: src.to_string(),
                                picture: None,
                            };
                            b.merge_attribute(
                                element,
                                crate::types::internal::PICTURE_PLACEHOLDER_ATTRIBUTE,
                                serde_json::to_string(&picture).expect("a picture is always serialisable"),
                            );
                        }
                    }
                    if let Some(img_src) = src.as_ref().filter(|s| !s.is_empty()) {
                        b.push_uri(ExtractedUri::image(img_src.as_str(), description.clone()));
                    }
                    if let Some(target) = link {
                        b.push_uri(ExtractedUri {
                            kind: classify_uri(&target.0),
                            url: target.0.clone(),
                            label: (!text.is_empty()).then(|| text.to_string()),
                            page: None,
                        });
                    }
                }
                HC::Code { text, language } => {
                    budget.account_text(text.len())?;
                    b.push_code(text, language.as_deref(), None, None);
                }
                HC::Quote => {
                    budget.enter()?;
                    b.push_quote_start();
                    let child_indices: Vec<usize> = node.children.iter().map(|&i| i as usize).collect();
                    Self::walk_nodes(doc, &child_indices, b, source, inject_placeholders, budget)?;
                    b.push_quote_end();
                    budget.leave();
                }
                HC::DefinitionList => {
                    budget.enter()?;
                    let child_indices: Vec<usize> = node.children.iter().map(|&i| i as usize).collect();
                    Self::walk_nodes(doc, &child_indices, b, source, inject_placeholders, budget)?;
                    budget.leave();
                }
                HC::DefinitionItem { term, definition } => {
                    let term = plain_structure_text(term, &mut []);
                    let definition = plain_structure_text(definition, &mut []);
                    budget.account_text(term.len())?;
                    budget.account_text(definition.len())?;
                    b.push_definition_term(&term, None);
                    b.push_definition_description(&definition, None);
                }
                HC::Group { label, .. } => {
                    budget.enter()?;
                    b.push_group_start(label.as_deref(), None);
                    let child_indices: Vec<usize> = node.children.iter().map(|&i| i as usize).collect();
                    Self::walk_nodes(doc, &child_indices, b, source, inject_placeholders, budget)?;
                    b.push_group_end();
                    budget.leave();
                }
                // A standalone `<math>` is already recovered from the source by
                // `recover_mathml_formulas`, which appends one `Formula` element per equation with
                // the LaTeX it converts, so pushing this node too would report the formula twice. ~keep
                // `NodeContent` is `#[non_exhaustive]`; a variant added later has no structure to emit. ~keep
                HC::RawBlock { .. } | HC::MetadataBlock { .. } | HC::Formula { .. } => {}
                _ => {}
            }
        }

        Ok(())
    }
}

// The converter renders heading metadata but keeps semantic text and byte offsets
// in its structured heading. Use that source only when it reproduces the metadata.
fn normalize_redaction_headings(
    metadata: &mut HtmlMetadata,
    structure: &html_to_markdown_rs::types::DocumentStructure,
) {
    use html_to_markdown_rs::types::NodeContent;

    let headings = structure.nodes.iter().filter_map(|node| match &node.content {
        NodeContent::Heading { level, text } => Some((node, *level, text)),
        _ => None,
    });
    if headings.clone().count() != metadata.headers.len() {
        return;
    }

    for (header, (node, level, text)) in metadata.headers.iter_mut().zip(headings) {
        let id = node
            .attributes
            .as_ref()
            .and_then(|attrs| attrs.get("id"))
            .map(String::as_str);
        if header.level == level
            && header.id.as_deref() == id
            && matches_superscript_heading(&header.text, text, &node.annotations)
        {
            header.text.clone_from(text);
        }
    }
}

fn matches_superscript_heading(
    rendered: &str,
    text: &str,
    annotations: &[html_to_markdown_rs::types::TextAnnotation],
) -> bool {
    use html_to_markdown_rs::types::AnnotationKind;

    let [annotation] = annotations else {
        return false;
    };
    let range = annotation.start as usize..annotation.end as usize;
    if !matches!(annotation.kind, AnnotationKind::Superscript)
        || range.is_empty()
        || text.contains(['^', '\\', '\n', '\r'])
    {
        return false;
    }
    let Some((before, payload, after)) = text
        .get(..range.start)
        .zip(text.get(range.clone()))
        .zip(text.get(range.end..))
        .map(|((before, payload), after)| (before, payload, after))
    else {
        return false;
    };
    !payload.chars().any(char::is_whitespace)
        && rendered
            .strip_prefix(before)
            .and_then(|rest| rest.strip_prefix('^'))
            .and_then(|rest| rest.strip_suffix(after))
            .and_then(|rest| rest.strip_suffix('^'))
            == Some(payload)
}

/// Markdown text from `html-to-markdown-rs` escapes a literal `<` that would open a raw HTML tag
/// (upstream #988). The document structure holds text, and the Markdown writer escapes tag-shaped
/// text again, so the escape has to come off here or the output carries a stray backslash before
/// the tag. `annotations` are shifted onto the unescaped bytes.
fn plain_structure_text<'a>(text: &'a str, annotations: &mut [TextAnnotation]) -> Cow<'a, str> {
    if !text.contains("\\<") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut removed = Vec::new();
    let mut backslashes = 0usize;
    for (index, ch) in text.char_indices() {
        if ch != '\\' {
            backslashes = 0;
            out.push(ch);
            continue;
        }
        let escape = backslashes.is_multiple_of(2);
        backslashes += 1;
        if escape {
            let after = &text[index + 1..];
            if after.strip_prefix('<').is_some_and(|tag| {
                tag.chars()
                    .next()
                    .is_some_and(|next| next.is_ascii_alphabetic() || matches!(next, '/' | '!' | '?'))
            }) {
                removed.push(index);
                continue;
            }
        }
        out.push(ch);
    }
    if removed.is_empty() {
        return Cow::Borrowed(text);
    }
    for annotation in annotations.iter_mut() {
        let shift = |offset: u32| removed.iter().filter(|&&at| at < offset as usize).count() as u32;
        annotation.start -= shift(annotation.start);
        annotation.end -= shift(annotation.end);
    }
    Cow::Owned(out)
}

/// Map html-to-markdown annotations to xberg annotations.
fn map_annotations(annotations: &[html_to_markdown_rs::types::TextAnnotation]) -> Vec<TextAnnotation> {
    annotations
        .iter()
        .filter_map(|a| {
            use html_to_markdown_rs::types::AnnotationKind as AK;
            // An annotation kind added upstream later must not stop the build; it adds no span.
            #[allow(unreachable_patterns)]
            let kind = match &a.kind {
                AK::Bold => crate::types::document_structure::AnnotationKind::Bold,
                AK::Italic => crate::types::document_structure::AnnotationKind::Italic,
                AK::Underline => crate::types::document_structure::AnnotationKind::Underline,
                AK::Strikethrough => crate::types::document_structure::AnnotationKind::Strikethrough,
                AK::Code => crate::types::document_structure::AnnotationKind::Code,
                AK::Subscript => crate::types::document_structure::AnnotationKind::Subscript,
                AK::Superscript => crate::types::document_structure::AnnotationKind::Superscript,
                AK::Highlight => crate::types::document_structure::AnnotationKind::Highlight,
                // The structure holds both attributes as the source writes them.
                AK::Link { url, title } => crate::types::document_structure::AnnotationKind::Link {
                    url: crate::extraction::html::decode_attribute(url).into_owned(),
                    title: title
                        .as_deref()
                        .map(|title| crate::extraction::html::decode_attribute(title).into_owned()),
                },
                // An inline formula's linear text stays in the node it sits in, but the document
                // structure has no math annotation and the formula element comes from
                // `recover_mathml_formulas`, so the span adds nothing here. ~keep
                AK::Formula { .. } => return None,
                _ => return None,
            };
            Some(TextAnnotation {
                start: a.start,
                end: a.end,
                kind,
            })
        })
        .collect()
}

/// Extract URIs from link annotations and push them into the builder.
fn push_link_uris_from_annotations(annotations: &[TextAnnotation], text: &str, b: &mut InternalDocumentBuilder) {
    for ann in annotations {
        if let crate::types::document_structure::AnnotationKind::Link { url, .. } = &ann.kind {
            if url.is_empty() {
                continue;
            }
            let start = ann.start as usize;
            let end = ann.end as usize;
            let label = if ann.start < ann.end && end <= text.len() {
                if text.is_char_boundary(start) && text.is_char_boundary(end) {
                    let slice = &text[start..end];
                    if slice.is_empty() {
                        None
                    } else {
                        Some(slice.to_string())
                    }
                } else {
                    // A non-ASCII document can have an annotation span whose byte
                    // offsets land mid-codepoint; slicing on that would panic.
                    // Degrade gracefully instead: drop the label but keep the URI.
                    b.add_warning(crate::core::diagnostics::warning(
                        HTML_WARNING_SOURCE,
                        format!(
                            "A link annotation ({start}..{end}) did not align with a character \
                             boundary in the source text; its label text was dropped, though the \
                             link URL was preserved"
                        ),
                    ));
                    None
                }
            } else {
                None
            };
            b.push_uri(ExtractedUri {
                url: url.clone(),
                label,
                page: None,
                kind: classify_uri(url),
            });
        }
    }
}

/// Normalize markdown output from html-to-markdown-rs to comply with GFM lint rules.
///
/// html-to-markdown-rs may produce:
/// - Setext-style headings (`text\n===` or `text\n---`) instead of ATX (`# text`)
/// - Lines with trailing whitespace
/// - ATX headings without a preceding blank line
///
/// This function normalizes all three issues. Only called when `pre_rendered_content`
/// is about to be stored as the Markdown output of an HTML extraction.
/// Matches a `<math>...</math>` subtree (case-insensitive, spanning newlines) anywhere in
/// raw HTML, mirroring the allowlist already used by `extraction::html::structure` for
/// EPUB/email content.
#[cfg(feature = "office")]
static MATH_TAG_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<math\b[^>]*>.*?</math>").unwrap());

/// Matches a `<script type="math/tex">` block, which MathJax v2 pages use to carry
/// the LaTeX source. `math/tex; mode=display` marks display math.
#[cfg(feature = "office")]
static MATH_SCRIPT_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"(?is)<script[^>]*\btype\s*=\s*["']?math/tex[^"'>]*["']?[^>]*>(.*?)</script>"#).unwrap()
});

/// Matches the `alt` text of an image whose class marks it as a rendered
/// equation, the shape legacy MathJax and MediaWiki pages use.
#[cfg(feature = "office")]
static TEX_IMG_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r#"(?is)<img\b[^>]*\bclass\s*=\s*["'][^"']*\b(?:tex|mwe-math-fallback-image-\w+|latex)\b[^"']*["'][^>]*>"#,
    )
    .unwrap()
});

/// Matches an `alt` attribute's value.
#[cfg(feature = "office")]
static ALT_ATTR_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(?is)\balt\s*=\s*["']([^"']*)["']"#).unwrap());

/// Matches the `<!-- MathML: ... -->` comment that `html-to-markdown-rs` emits inline for
/// every `<math>` element it converts (see `handle_math` in that crate). The comment
/// serializes the raw MathML XML and leaks straight into `pre_rendered_content`/plain text
/// output; it carries no value once the equation has been recovered as LaTeX below, so it
/// is stripped.
pub(crate) static MATHML_COMMENT_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<!--\s*MathML:.*?-->\s*").unwrap());

/// Recover MathML equations as LaTeX `Formula` elements (issue #129).
///
/// `html-to-markdown-rs`'s `DocumentStructure` has no dedicated node kind for `<math>`
/// content: a `<math>` outside a paragraph is dropped entirely by its structure walker, and
/// one nested inside a paragraph is flattened into concatenated token text (`mn`/`mo`/`mi`
/// text with no operators). The library's markdown/plain-text conversion pass additionally
/// leaks a raw `<!-- MathML: ... -->` comment into the rendered output. Neither problem can
/// be fixed inside the extractor's mapped `DocumentStructure`, since the information is
/// already lost by the time it gets there — so this re-scans the original HTML directly,
/// using the same MathML-to-LaTeX converter the EPUB/email HTML structure builder already
/// calls (`crate::extraction::mathml::convert_mathml_str_to_latex`), and appends one
/// `ElementKind::Formula` element per recovered equation. `converted` is the LaTeX the
/// Markdown pass already produced for the `<math>` elements, in document order. Both convert
/// under `config`'s security limits, so the elements do not depend on the output format.
fn recover_mathml_formulas(
    html: &str,
    converted: Option<Vec<String>>,
    config: &ExtractionConfig,
    doc: &mut InternalDocument,
) {
    // The LaTeX pass stripped its comments before writing equations; stripping here would run over them.
    if converted.is_none() {
        doc.pre_rendered_content = doc.pre_rendered_content.take().map(|content| {
            let stripped = match MATHML_COMMENT_RE.replace_all(&content, "") {
                Cow::Owned(stripped) => Some(stripped),
                Cow::Borrowed(_) => None,
            };
            stripped.unwrap_or(content)
        });
    }

    #[cfg(feature = "office")]
    {
        let mut budget = SecurityBudget::from_config(config);
        let push_formula = |latex: String, doc: &mut InternalDocument| {
            let trimmed = latex.trim();
            if tex_is_blank(trimmed) {
                return;
            }
            doc.push_element(crate::types::internal::InternalElement::text(
                crate::types::internal::ElementKind::Formula,
                trimmed.to_string(),
                0,
            ));
        };

        // A `math/tex` script and a `mwe-math-fallback-image` are what a page
        // carries *instead of* MathML: MediaWiki emits the image beside the
        // `math` element it falls back from, and MathJax v2 emits the script for
        // pages that ship no MathML at all. Reading them on a page that already
        // has MathML would report every equation twice. A page repeats a short
        // formula legitimately, so the test is which carriers the page uses, not
        // whether two formulas share their text.
        let has_mathml = MATH_TAG_RE.is_match(html);

        match converted {
            Some(formulas) => formulas.into_iter().for_each(|latex| push_formula(latex, doc)),
            None => {
                for m in MATH_TAG_RE.find_iter(html) {
                    let element = crate::extractors::epub::expand_named_entities(m.as_str());
                    if let Ok(latex) = crate::extraction::mathml::convert_mathml_str_to_latex(&element, &mut budget) {
                        push_formula(latex, doc);
                    }
                }
            }
        }

        // A `math/tex` script holds the LaTeX source itself, so it needs no
        // conversion; only its delimiters and entities come off.
        for caps in MATH_SCRIPT_RE.captures_iter(html).filter(|_| !has_mathml) {
            let raw = quick_xml::escape::unescape(caps.get(1).map_or("", |m| m.as_str()))
                .unwrap_or_else(|_| caps.get(1).map_or("", |m| m.as_str()).into());
            let latex = crate::extraction::mathml::strip_style_wrapper(
                crate::extraction::derive::strip_math_delimiters(raw.trim()),
            );
            push_formula(latex.to_string(), doc);
        }

        // A rendered-equation image carries its source in `alt`, which is the
        // only copy of the math on pages that ship no MathML.
        for m in TEX_IMG_RE.find_iter(html).filter(|_| !has_mathml) {
            let Some(alt) = ALT_ATTR_RE.captures(m.as_str()).and_then(|c| c.get(1)) else {
                continue;
            };
            let raw = quick_xml::escape::unescape(alt.as_str()).unwrap_or_else(|_| alt.as_str().into());
            let latex = crate::extraction::mathml::strip_style_wrapper(
                crate::extraction::derive::strip_math_delimiters(raw.trim()),
            );
            push_formula(latex.to_string(), doc);
        }
    }

    // MathML-to-LaTeX conversion needs `roxmltree`, gated behind the `office` feature (see
    // `crate::extraction::mathml`). Without it, equations are dropped rather than mangled.
    #[cfg(not(feature = "office"))]
    let _ = (html, converted, config);
}

/// Matches a `<caption>...</caption>` element's inner content (case-insensitive, spanning
/// newlines), wherever it appears in the raw HTML.
static TABLE_CAPTION_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<caption\b[^>]*>(.*?)</caption>").unwrap());

/// Matches any HTML tag, used to strip inline markup out of a captured `<caption>` body.
static ANY_TAG_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<[^>]+>").unwrap());

/// Recover `<table><caption>` text as a paragraph immediately preceding its table (issue
/// #146).
///
/// `html-to-markdown-rs`'s `TableGrid` (the structure the extractor's `HC::Table { grid }`
/// arm consumes) has no caption field at all, so a table's caption text never reaches
/// `map_document_structure` through the normal walk — it is dropped before the extractor
/// ever sees it. This re-scans the original HTML for `<caption>` elements (in document
/// order) and inserts one immediately before its corresponding `Table` element, so the
/// caption text at least reaches the element stream rather than vanishing outright.
///
/// This is a best-effort, order-based correlation (Nth caption -> Nth table): it has no way
/// to know a `<table>` had no `<caption>` at all when a *later* table does, since that
/// association is exactly the information the upstream library discards. For the common
/// case (each table has at most one caption, in document order) this is correct.
fn recover_table_captions(html: &str, doc: &mut InternalDocument) {
    let captions: Vec<String> = TABLE_CAPTION_RE
        .captures_iter(html)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .map(|inner| ANY_TAG_RE.replace_all(inner, "").trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if captions.is_empty() {
        return;
    }

    let table_positions: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e.kind, crate::types::internal::ElementKind::Table { .. }))
        .map(|(i, _)| i)
        .collect();

    for (pos, caption) in table_positions
        .iter()
        .zip(captions.iter())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        // The conversion already emits a `<caption>` as a paragraph beside the table on the
        // document-structure route; inserting it again publishes the same line on both sides of
        // the table (GH#2332).
        if table_has_adjacent_caption(doc, *pos, caption) {
            continue;
        }
        doc.elements.insert(
            *pos,
            crate::types::internal::InternalElement::text(crate::types::internal::ElementKind::Paragraph, caption, 0),
        );
    }
}

/// Whether the element immediately before or after the table already carries `caption`.
fn table_has_adjacent_caption(doc: &InternalDocument, table_position: usize, caption: &str) -> bool {
    let before = table_position.checked_sub(1).and_then(|index| doc.elements.get(index));
    [before, doc.elements.get(table_position + 1)]
        .into_iter()
        .flatten()
        .any(|element| element.text.trim() == caption)
}

/// Splits a CommonMark fence line into (fence char, run length, text after the run).
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let rest = line.trim_start_matches(' ');
    if line.len() - rest.len() > 3 {
        return None;
    }
    let fence_char = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = rest.chars().take_while(|&c| c == fence_char).count();
    if run < 3 {
        return None;
    }
    Some((fence_char, run, &rest[run..]))
}

/// Advances the fenced-code state over `line`; returns true when the line is an opening fence,
/// fenced content, or a closing fence.
fn advance_fence(state: &mut Option<(char, usize)>, line: &str) -> bool {
    if let Some((open_char, open_len)) = *state {
        let closes = fence_marker(line)
            .is_some_and(|(c, len, rest)| c == open_char && len >= open_len && rest.trim().is_empty());
        if closes {
            *state = None;
        }
        return true;
    }
    // ~keep: a backtick fence's info string may not contain a backtick (CommonMark), otherwise it is inline code.
    let opens = fence_marker(line).filter(|&(c, _, rest)| !(c == '`' && rest.contains('`')));
    match opens {
        Some((c, len, _)) => {
            *state = Some((c, len));
            true
        }
        None => false,
    }
}

fn html_front_matter_end(raw: &str) -> Option<usize> {
    let mut lines = raw.split_inclusive('\n');
    let opening = lines.next()?;
    if opening.trim_end_matches(['\r', '\n']) != "---" {
        return None;
    }
    let mut offset = opening.len();
    for line in lines {
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return Some(offset);
        }
    }
    None
}

pub(crate) fn normalize_html_markdown(raw: String) -> String {
    // ~keep YAML metadata is not Markdown prose: its delimiter can resemble a setext heading (#2295).
    let (front_matter, body) = raw.split_at(html_front_matter_end(&raw).unwrap_or(0));
    let normalized_body = normalize_html_markdown_body(body);
    format!("{front_matter}{normalized_body}")
}

/// Whether `line` ends with a CommonMark hard-break marker: content followed by two or more
/// spaces. html-to-markdown writes every `<br>` this way, and trimming it turns the break into a
/// soft break (#3588).
fn ends_with_hard_break(line: &str) -> bool {
    let content = line.trim_end_matches(' ');
    !content.is_empty() && line.len() - content.len() >= 2
}

fn normalize_html_markdown_body(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().collect();
    let mut pass1: Vec<String> = Vec::with_capacity(lines.len());
    // Aligned with `pass1`: whether the original line carried a hard-break marker. The marker
    // is re-added after trimming only when the next line continues the same paragraph.
    let mut hard_break_after: Vec<bool> = Vec::with_capacity(lines.len());
    let mut fence: Option<(char, usize)> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if advance_fence(&mut fence, line) {
            pass1.push(line.to_string());
            hard_break_after.push(false);
            i += 1;
            continue;
        }
        let line_trimmed = line.trim_end();

        if i + 1 < lines.len() {
            let next = lines[i + 1].trim();
            let is_setext_h1 = !next.is_empty() && next.chars().all(|c| c == '=');
            let is_setext_h2 = !next.is_empty()
                && next.chars().all(|c| c == '-')
                && !line_trimmed.trim().is_empty()
                && !line_trimmed.trim().starts_with('|');

            if is_setext_h1 {
                let heading_text = line_trimmed.trim();
                pass1.push(format!("# {heading_text}"));
                hard_break_after.push(false);
                i += 2;
                continue;
            }
            if is_setext_h2 {
                let heading_text = line_trimmed.trim();
                pass1.push(format!("## {heading_text}"));
                hard_break_after.push(false);
                i += 2;
                continue;
            }
        }

        pass1.push(line_trimmed.to_string());
        hard_break_after.push(ends_with_hard_break(line));
        i += 1;
    }

    let mut result = String::with_capacity(raw.len());
    let mut fence: Option<(char, usize)> = None;
    for (idx, line) in pass1.iter().enumerate() {
        if advance_fence(&mut fence, line) {
            result.push_str(line);
            result.push('\n');
            continue;
        }
        let is_atx_heading = line.starts_with('#');
        if is_atx_heading && idx > 0 {
            let prev = &pass1[idx - 1];
            if !prev.is_empty() {
                result.push('\n');
            }
        }
        result.push_str(line);
        // A hard break only means something between two lines of one paragraph. Before a blank
        // line (including the one inserted before an ATX heading) or at the end it would just be
        // trailing whitespace.
        let next_continues_paragraph = pass1
            .get(idx + 1)
            .is_some_and(|next| !next.is_empty() && !next.starts_with('#'));
        if hard_break_after[idx] && next_continues_paragraph {
            result.push_str("  ");
        }
        result.push('\n');
    }

    let trimmed_len = result.trim_end().len();
    if trimmed_len == 0 {
        return String::new();
    }
    result.truncate(trimmed_len);
    result.push('\n');
    result
}

/// Merge content filter settings into HTML conversion options.
///
/// When `content_filter` is `Some(...)`, adds `"header"` and/or `"footer"` to
/// `strip_tags` so `html-to-markdown-rs` removes those elements during conversion.
/// When `content_filter` is `None`, returns the options unchanged (preserving
/// current default behavior).
pub(crate) fn apply_content_filter_to_html_options(
    options: Option<html_to_markdown_rs::ConversionOptions>,
    content_filter: Option<&crate::core::config::ContentFilterConfig>,
) -> Option<html_to_markdown_rs::ConversionOptions> {
    let Some(filter) = content_filter else {
        return options;
    };

    let mut tags_to_strip: Vec<String> = Vec::new();
    if !filter.include_headers {
        tags_to_strip.push("header".to_string());
    }
    if !filter.include_footers {
        tags_to_strip.push("footer".to_string());
    }

    if tags_to_strip.is_empty() {
        return options;
    }

    let mut opts = options.unwrap_or_default();
    for tag in tags_to_strip {
        if !opts.strip_tags.contains(&tag) {
            opts.strip_tags.push(tag);
        }
    }
    Some(opts)
}

impl Plugin for HtmlExtractor {
    fn name(&self) -> &str {
        "html-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

impl SyncExtractor for HtmlExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let _span = tracing::debug_span!("extract_html", element_count = tracing::field::Empty,).entered();

        // A page that is not UTF-8 is decoded in the encoding its byte order mark or `<meta>`
        // declares. Without a declaration it goes through the decoder plain text uses: with
        // `quality` that detects the encoding (as browsers do for an undeclared page, which
        // matters for pages saved without the HTTP header that named their charset);
        // without it every undecodable byte becomes U+FFFD. Either way the caller is told
        // when characters were replaced instead of being handed silent mojibake (#171). ~keep
        let (html, decoded_lossily): (Cow<'_, str>, bool) = match utf8_validation::from_utf8(content) {
            Ok(valid) => (Cow::Borrowed(valid), false),
            Err(_) => match declared_html_encoding(content) {
                Some(encoding) => {
                    let (text, _, had_errors) = encoding.decode(content);
                    (text, had_errors)
                }
                None => {
                    if let Some(outcome) = crate::utils::decode_if_mostly_utf8(content) {
                        (Cow::Owned(outcome.text), outcome.replaced_characters)
                    } else {
                        let outcome = crate::utils::decode_with_provenance(content, None);
                        // Where that loses characters, an XML declaration naming an encoding that reads the page
                        // without loss is used instead. A page that is mostly UTF-8 with a stray byte never
                        // reaches this branch, and one the decoder reads cleanly is never changed by it. ~keep
                        let declared = outcome
                            .replaced_characters
                            .then(|| xml_declared_encoding(content))
                            .flatten()
                            .and_then(|encoding| encoding.decode_without_bom_handling_and_without_replacement(content));
                        match declared {
                            Some(text) => (text, false),
                            None => (Cow::Owned(outcome.text), outcome.replaced_characters),
                        }
                    }
                }
            },
        };

        let default_limits = SecurityLimits::default();
        crate::extraction::html::enforce_html_element_cap(
            &html,
            config.security_limits.as_ref().unwrap_or(&default_limits),
        )?;

        let html_options = crate::extraction::html::resolve_conversion_options(
            config.html_options.clone(),
            config.output_format.clone(),
        );
        let html_options = apply_content_filter_to_html_options(Some(html_options), config.content_filter.as_ref());
        // The LaTeX pass converts with these same options, before the plain pass takes them.
        #[cfg(feature = "office")]
        let latex = convert_html_to_markdown_with_latex_math(&html, config, html_options.as_ref(), false);

        let should_extract_images = config.needs_image_data();

        // The structure's own conversion builds the table elements and their `doc.tables` entries,
        // so the separately rendered table data is not requested. Its images are the ones
        // appended below when the config wants them.
        let (content_text, mut html_metadata, _, doc_structure, conversion_warnings, inline_images) =
            crate::extraction::html::convert_html_structured(
                &html,
                html_options,
                Some(config.output_format.clone()),
                crate::extraction::html::StructuredParts {
                    tables: false,
                    images: should_extract_images,
                },
            )?;
        // The LaTeX pass only improves the Markdown, so its failure keeps the plain pass.
        #[cfg(feature = "office")]
        let (content_text, mathml_formulas) = match latex {
            Ok(Some(converted)) => (converted.markdown, Some(converted.formulas)),
            Ok(None) => (content_text, None),
            Err(err) => {
                tracing::debug!(error = %err, "MathML LaTeX pass failed; keeping the flattened equations");
                (content_text, None)
            }
        };
        #[cfg(not(feature = "office"))]
        let mathml_formulas = None;

        if cfg!(feature = "redaction")
            && config.redaction.is_some()
            && let (Some(metadata), Some(structure)) = (html_metadata.as_mut(), doc_structure.as_ref())
        {
            normalize_redaction_headings(metadata, structure);
        }

        let mut budget = SecurityBudget::from_config(config);

        let meta_title = html_metadata.as_ref().and_then(|m| m.title.clone());
        let meta_authors = html_metadata
            .as_ref()
            .and_then(|m| m.author.as_ref().map(|a| vec![a.clone()]));
        let meta_language = html_metadata.as_ref().and_then(|m| m.language.clone());
        let meta_subject = html_metadata.as_ref().and_then(|m| m.description.clone());
        let meta_keywords = html_metadata.as_ref().and_then(|m| {
            if m.keywords.is_empty() {
                None
            } else {
                Some(m.keywords.clone())
            }
        });

        let format_metadata = html_metadata.map(|m: HtmlMetadata| crate::types::FormatMetadata::Html(Box::new(m)));

        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);

        let mut doc = if let Some(ref structure) = doc_structure {
            let table_scripts = source_script_readings(&html, &content_text, table_count(structure));
            let pictures = picture_links_for(structure, &html);
            let mapped =
                Self::map_document_structure(structure, &table_scripts, pictures, inject_placeholders, &mut budget)?;
            if mapped.elements.is_empty() && !content_text.is_empty() {
                let mut b = InternalDocumentBuilder::new("html");
                b.push_paragraph(&content_text, vec![], None, None);
                b.build()
            } else {
                mapped
            }
        } else if !content_text.is_empty() {
            let mut b = InternalDocumentBuilder::new("html");
            b.push_paragraph(&content_text, vec![], None, None);
            b.build()
        } else {
            InternalDocumentBuilder::new("html").build()
        };

        // `content_text` is not read again past the structure mapping above, so it moves here.
        let (pre_formatted, pre_rendered) = match config.output_format {
            OutputFormat::Markdown => (
                Some("markdown".to_string()),
                Some(normalize_html_markdown(content_text)),
            ),
            OutputFormat::Djot => (Some("djot".to_string()), Some(content_text)),
            _ => (None, None),
        };

        crate::extraction::html::push_conversion_warnings(
            &mut doc.processing_warnings,
            HTML_WARNING_SOURCE,
            "HTML conversion",
            &conversion_warnings,
        );

        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                HTML_WARNING_SOURCE,
                "HTML source",
            );
        }

        doc.metadata = Metadata {
            title: meta_title,
            authors: meta_authors,
            language: meta_language,
            subject: meta_subject,
            keywords: meta_keywords,
            output_format: pre_formatted,
            format: format_metadata,
            ..Default::default()
        };
        doc.mime_type = mime_type.to_string();
        doc.pre_rendered_content = pre_rendered;
        recover_mathml_formulas(&html, mathml_formulas, config, &mut doc);
        recover_table_captions(&html, &mut doc);

        // Images extracted here (with binary data and OCR eligibility) each need a matching
        // `ElementKind::Image` element: every renderer resolves images by walking elements, not
        // by reading `doc.images` directly, so a raw `push_image` alone silently drops them.
        // The HTML conversion pass above emits only inline `![alt](src)` markdown and a URI
        // record — it never stores bytes — and correlating those back to the extracted images
        // would require threading image identity through that pass, so the elements are appended
        // here instead of being placed in-flow. ~keep
        if should_extract_images {
            for (i, img) in inline_images.into_iter().enumerate() {
                let (width, height) = img.dimensions.map_or((None, None), |d| (Some(d.width), Some(d.height)));
                let format: Cow<'static, str> = match img.format {
                    InlineImageFormat::Png => Cow::Borrowed("png"),
                    InlineImageFormat::Jpeg => Cow::Borrowed("jpeg"),
                    InlineImageFormat::Gif => Cow::Borrowed("gif"),
                    InlineImageFormat::Bmp => Cow::Borrowed("bmp"),
                    InlineImageFormat::Webp => Cow::Borrowed("webp"),
                    InlineImageFormat::Svg => Cow::Borrowed("svg"),
                    InlineImageFormat::Other(ref s) => Cow::Owned(s.clone()),
                };

                let extracted = ExtractedImage {
                    data: Bytes::from(img.data),
                    format,
                    image_index: i as u32,
                    page_number: None,
                    width,
                    height,
                    colorspace: None,
                    bits_per_component: None,
                    is_mask: false,
                    description: img.description,
                    ocr_result: None,
                    bounding_box: None,
                    source_path: None,
                    image_kind: None,
                    kind_confidence: None,
                    cluster_id: None,
                    caption: None,
                    qr_codes: Vec::new(),
                };
                let description = extracted.description.clone();
                let image_index = doc.push_image(extracted);
                let text = description.unwrap_or_default();
                doc.push_element(crate::types::internal::InternalElement::text(
                    crate::types::internal::ElementKind::Image { image_index },
                    text,
                    0,
                ));
            }
            crate::extractors::markdown_utils::classify_images(&mut doc.images, config);
        }

        if config.runs_ocr_on_embedded_images() && !doc.images.is_empty() {
            doc.pre_rendered_content = None;
            doc.metadata.output_format = None;
        }

        _span.record("element_count", doc.elements.len());

        Ok(doc)
    }
}

fn html_extract_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    HtmlExtractor::new().extract_sync(content, mime_type, config)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for HtmlExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        #[cfg(feature = "tokio-runtime")]
        if crate::core::batch_mode::is_batch_mode() {
            let content_owned = content.to_vec();
            let mime_owned = mime_type.to_string();
            let config_owned = config.clone();
            let span = tracing::Span::current();
            return tokio::task::spawn_blocking(move || {
                let _guard = span.entered();
                HtmlExtractor::new().extract_sync(&content_owned, &mime_owned, &config_owned)
            })
            .await
            .map_err(crate::core::runtime::join_error)?;
        }
        crate::core::io::extract_bytes_offloaded(content, mime_type, config, html_extract_sync).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        // A batch always parses off the async worker, as `extract_content` does, however small the
        // input; the blocking task takes a handle on the shared buffer instead of a copy.
        #[cfg(feature = "tokio-runtime")]
        if crate::core::batch_mode::is_batch_mode() {
            let mime_owned = mime_type.to_string();
            let config_owned = config.clone();
            let span = tracing::Span::current();
            return tokio::task::spawn_blocking(move || {
                let _guard = span.entered();
                HtmlExtractor::new().extract_sync(&content, &mime_owned, &config_owned)
            })
            .await
            .map_err(crate::core::runtime::join_error)?;
        }
        crate::core::io::extract_shared_offloaded(content, mime_type, config, html_extract_sync).await
    }

    #[cfg(feature = "tokio-runtime")]
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            crate::core::io::extract_path_blocking(path, mime_type, config, html_extract_sync).await
        }
        #[cfg(target_arch = "wasm32")]
        {
            let bytes = crate::core::io::read_file_async(path).await?;
            self.extract_content(&bytes, mime_type, config).await
        }
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/html", "application/xhtml+xml"]
    }

    fn priority(&self) -> i32 {
        50
    }

    fn builtin_kind(&self) -> BuiltinExtractor {
        BuiltinExtractor::Html
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extractors::security::SecurityError;

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn batch_mode_extraction_matches_inline_extraction() {
        let html = b"<html><body><h1>Title</h1><p>Body <b>text</b></p></body></html>";
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let inline = extractor.extract_content(html, "text/html", &config).await.unwrap();
        let batch = crate::core::batch_mode::with_batch_mode(extractor.extract_content(html, "text/html", &config))
            .await
            .unwrap();
        assert!(!inline.elements.is_empty());
        let texts = |doc: &InternalDocument| doc.elements.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&inline), texts(&batch));
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn extract_path_matches_extract_content() {
        let html = b"<html><body><h1>Title</h1><p>Body <b>text</b></p></body></html>";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.html");
        std::fs::write(&path, html).unwrap();
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let from_bytes = extractor.extract_content(html, "text/html", &config).await.unwrap();
        let from_path = extractor.extract_path(&path, "text/html", &config).await.unwrap();
        let texts = |doc: &InternalDocument| doc.elements.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert!(!from_bytes.elements.is_empty());
        assert_eq!(texts(&from_bytes), texts(&from_path));
    }

    #[test]
    fn redaction_heading_source_requires_matching_identity_and_exact_markup() {
        let html = "<h2 id='owned'>Jane <sup>Doe</sup></h2>";
        let (_, metadata, _, structure, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let metadata = metadata.unwrap();
        let structure = structure.unwrap();
        // html-to-markdown-rs 3.22 already reports the heading as plain text. ~keep
        assert_eq!(metadata.headers[0].text, "Jane Doe");

        let mut matching = metadata.clone();
        matching.headers[0].text = "Jane ^Doe^".to_string();
        normalize_redaction_headings(&mut matching, &structure);
        assert_eq!(matching.headers[0].text, "Jane Doe");

        for (level, id, rendered) in [
            (3, "owned", "Jane ^Doe^"),
            (2, "other", "Jane ^Doe^"),
            (2, "owned", "Jane ^Doe^^"),
        ] {
            let mut unproved = metadata.clone();
            let header = &mut unproved.headers[0];
            header.level = level;
            header.id = Some(id.to_string());
            header.text = rendered.to_string();
            normalize_redaction_headings(&mut unproved, &structure);
            assert_eq!(unproved.headers[0].text, rendered);
        }
    }

    /// Helper to extract tables from HTML using the unified converter.
    fn extract_tables(html: &str) -> Vec<Table> {
        let (_, _, table_data, _, _): (String, _, Vec<html_to_markdown_rs::types::TableData>, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        table_data
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
                let source = SourceTable::from_grid(&t.grid, None, &mut budget).expect("table fits the budget");
                Table {
                    cells: source.cells.clone(),
                    page_number: (i + 1) as u32,
                    columns: source.columns,
                    bounding_box: None,
                    ..Default::default()
                }
            })
            .collect()
    }

    /// A `<th>` row is the source declaring its column labels; a data row is not,
    /// even though Markdown renders the first row of every table as its header
    /// (GH#2332).
    #[test]
    fn source_header_roles_come_from_the_markup_not_the_row_index() {
        let headed = extract_tables("<table><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>");
        assert_eq!(headed[0].columns, Some(vec!["Name".to_string(), "Score".to_string()]));

        let headerless = extract_tables("<table><tr><td>A</td><td>1</td></tr><tr><td>B</td><td>2</td></tr></table>");
        assert_eq!(headerless[0].columns, None);
    }

    #[test]
    fn test_html_extractor_plugin_interface() {
        let extractor = HtmlExtractor::new();
        assert_eq!(extractor.name(), "html-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_html_extractor_supported_mime_types() {
        let extractor = HtmlExtractor::new();
        let mime_types = extractor.supported_mime_types();
        assert_eq!(mime_types.len(), 2);
        assert!(mime_types.contains(&"text/html"));
        assert!(mime_types.contains(&"application/xhtml+xml"));
    }

    #[test]
    fn test_extract_html_tables_basic() {
        let html = r#"
            <table>
                <tr><th>Header1</th><th>Header2</th></tr>
                <tr><td>Row1Col1</td><td>Row1Col2</td></tr>
                <tr><td>Row2Col1</td><td>Row2Col2</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert_eq!(table.cells.len(), 3);
        assert_eq!(table.cells[0], vec!["Header1", "Header2"]);
        assert_eq!(table.cells[1], vec!["Row1Col1", "Row1Col2"]);
        assert_eq!(table.cells[2], vec!["Row2Col1", "Row2Col2"]);
        assert_eq!(table.page_number, 1);
        let markdown = crate::table_to_markdown(table);
        assert!(markdown.contains("Header1"));
        assert!(markdown.contains("Row1Col1"));
    }

    /// A non-ASCII document whose link annotation lands mid-codepoint must not panic
    /// `push_link_uris_from_annotations`. `text` is "café" (5 bytes: c, a, f, then the
    /// 2-byte UTF-8 encoding of 'é'); an annotation ending at byte 4 splits that 'é' and
    /// is not a valid `&str` slice boundary. The link's label must be dropped (not sliced)
    /// while the URI itself is still recorded, and a `ProcessingWarning` must name the drop.
    #[test]
    fn should_not_panic_and_should_warn_when_link_annotation_splits_a_codepoint() {
        use crate::types::document_structure::AnnotationKind;

        let text = "caf\u{00e9}";
        assert_eq!(
            text.len(),
            5,
            "'café' must be 5 UTF-8 bytes for this test to be meaningful"
        );
        assert!(!text.is_char_boundary(4), "byte 4 must split the 2-byte 'é' encoding");

        let annotations = vec![TextAnnotation {
            start: 0,
            end: 4,
            kind: AnnotationKind::Link {
                url: "https://example.com".to_string(),
                title: None,
            },
        }];

        let mut builder = InternalDocumentBuilder::new("html");
        push_link_uris_from_annotations(&annotations, text, &mut builder);
        let doc = builder.build();

        assert_eq!(doc.uris.len(), 1, "the URI must still be recorded");
        assert_eq!(doc.uris[0].url, "https://example.com");
        assert_eq!(
            doc.uris[0].label, None,
            "label must be dropped, not sliced mid-codepoint"
        );

        assert_eq!(doc.processing_warnings.len(), 1);
        assert_eq!(doc.processing_warnings[0].source, HTML_WARNING_SOURCE);
        assert!(
            doc.processing_warnings[0].message.contains("character boundary"),
            "warning message was: {}",
            doc.processing_warnings[0].message
        );
    }

    #[test]
    fn test_extract_html_tables_multiple() {
        let html = r#"
            <table>
                <tr><th>Table1</th></tr>
                <tr><td>Data1</td></tr>
            </table>
            <p>Some text</p>
            <table>
                <tr><th>Table2</th></tr>
                <tr><td>Data2</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].page_number, 1);
        assert_eq!(tables[1].page_number, 2);
    }

    #[test]
    fn test_extract_html_tables_no_thead() {
        let html = r#"
            <table>
                <tr><td>Cell1</td><td>Cell2</td></tr>
                <tr><td>Cell3</td><td>Cell4</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert_eq!(table.cells.len(), 2);
        assert_eq!(table.cells[0], vec!["Cell1", "Cell2"]);
        assert_eq!(table.cells[1], vec!["Cell3", "Cell4"]);
    }

    #[test]
    fn test_extract_html_tables_empty() {
        let html = "<p>No tables here</p>";
        let tables = extract_tables(html);
        assert_eq!(tables.len(), 0);
    }

    #[test]
    fn test_extract_html_tables_with_nested_elements() {
        let html = r#"
            <table>
                <tr><th>Header <strong>Bold</strong></th></tr>
                <tr><td>Data with <em>emphasis</em></td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert!(table.cells[0][0].contains("Header"));
        assert!(table.cells[0][0].contains("Bold"));
        assert!(table.cells[1][0].contains("Data with"));
        assert!(table.cells[1][0].contains("emphasis"));
    }

    #[test]
    fn test_extract_nested_html_tables() {
        let html = r#"
            <table>
                <tr>
                    <th>Category</th>
                    <th>Details &amp; Nested Data</th>
                </tr>
                <tr>
                    <td><strong>Project Alpha</strong></td>
                    <td>
                    <table>
                        <tr><th>Task ID</th><th>Status</th><th>Priority</th></tr>
                        <tr><td>001</td><td>Completed</td><td>High</td></tr>
                        <tr><td>002</td><td>In Progress</td><td>Medium</td></tr>
                    </table>
                    </td>
                </tr>
                <tr>
                    <td><strong>Project Beta</strong></td>
                    <td>No sub-tasks assigned yet.</td>
                </tr>
            </table>
        "#;

        let tables = extract_tables(html);

        assert!(
            tables.len() >= 2,
            "Expected at least 2 tables (outer + nested), found {}",
            tables.len()
        );

        let nested = tables
            .iter()
            .find(|t| {
                t.cells
                    .first()
                    .is_some_and(|row| row.iter().any(|c| c.contains("Task ID")))
            })
            .expect("Should find nested table with Task ID header");

        assert_eq!(nested.cells[0].len(), 3, "Nested table header should have 3 columns");
        assert!(nested.cells[0][0].contains("Task ID"));
        assert!(nested.cells[0][1].contains("Status"));
        assert!(nested.cells[0][2].contains("Priority"));
        assert_eq!(
            nested.cells.len(),
            3,
            "Nested table should have 3 rows (header + 2 data)"
        );
        assert!(nested.cells[1][0].contains("001"));
        assert!(nested.cells[1][1].contains("Completed"));
        assert!(nested.cells[2][0].contains("002"));
        assert!(nested.cells[2][1].contains("In Progress"));
    }

    #[tokio::test]
    async fn test_html_extractor_with_table() {
        let html = r#"
            <html>
                <body>
                    <h1>Test Page</h1>
                    <table>
                        <tr><th>Name</th><th>Age</th></tr>
                        <tr><td>Alice</td><td>30</td></tr>
                        <tr><td>Bob</td><td>25</td></tr>
                    </table>
                </body>
            </html>
        "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(!result.tables.is_empty(), "Should have at least one table");
        let table = &result.tables[0];
        assert_eq!(table.cells.len(), 3);
        assert_eq!(table.cells[0], vec!["Name", "Age"]);
        assert_eq!(table.cells[1], vec!["Alice", "30"]);
        assert_eq!(table.cells[2], vec!["Bob", "25"]);
    }

    #[tokio::test]
    async fn should_carry_the_same_text_in_the_content_and_the_elements() {
        let html = "<html><body><h1>Title</h1><p>First <em>bold</em> paragraph.</p>\
            <p>See <a href=\"https://example.com/a\">the docs</a></p><ul><li>One item</li></ul>\
            <table><tr><th>Name</th></tr><tr><td>Alice</td></tr></table></body></html>";
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };

        let document = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction should succeed");

        let content = document.pre_rendered_content.clone().expect("Markdown is pre-rendered");
        let words = |text: &str| -> Vec<String> {
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect()
        };
        // A table element holds its cells in `tables`, and a link's target is markup, not text.
        let element_words: Vec<String> = document
            .elements
            .iter()
            .flat_map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { table_index } => document.tables[table_index as usize]
                    .cells
                    .iter()
                    .flatten()
                    .flat_map(|cell| words(cell))
                    .collect(),
                _ => words(&element.text),
            })
            .collect();
        assert_eq!(words(&content.replace("(https://example.com/a)", "")), element_words);
        assert_eq!(
            element_words,
            [
                "Title",
                "First",
                "bold",
                "paragraph",
                "See",
                "the",
                "docs",
                "One",
                "item",
                "Name",
                "Alice"
            ]
        );
    }

    #[tokio::test]
    async fn should_report_a_header_row_only_for_tables_that_mark_one() {
        let html = r#"<table><tr><th>Name</th></tr><tr><td>Alice</td></tr></table>
            <table><tr><td>Bob</td></tr><tr><td>Carol</td></tr></table>"#;

        let document = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();
        assert_eq!(headers, [true, false]);
    }

    #[tokio::test]
    async fn should_fail_when_table_spans_imply_more_cells_than_the_limit() {
        let html = r#"<table><tr><td colspan="1000">wide</td></tr><tr><td>a</td></tr></table>"#;
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_table_cells: 100,
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect_err("2000 cells exceed a limit of 100");

        assert!(error.to_string().contains("max_table_cells"), "{error}");
    }

    /// Regression test: `extract_sync` used to additionally re-push every table via the raw,
    /// element-less `InternalDocument::push_table`, on top of the correctly-created table
    /// element from `map_document_structure`. That created a duplicate, unreferenced entry in
    /// `doc.tables` for every table (and double-counted cells against the security budget)
    /// without changing rendered output. Assert there is exactly one table, not two.
    #[tokio::test]
    async fn test_html_extractor_table_is_not_duplicated_in_structured_output() {
        let html = r#"
            <html>
                <body>
                    <table>
                        <tr><th>Name</th><th>Age</th></tr>
                        <tr><td>Alice</td><td>30</td></tr>
                    </table>
                </body>
            </html>
        "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(
            result.tables.len(),
            1,
            "table should not be duplicated: {:?}",
            result.tables
        );
    }

    /// REV-C6 regression for GH#1662: an OCR-only config must read a real inline image's
    /// bytes, the same container-level fix `docx.rs`, `ppt.rs` and `pptx.rs` share through
    /// `needs_image_data`. HTML carried the identical latent defect: before the fix an
    /// OCR-only config (no `extract_images`) skipped reading the inline image at all.
    #[tokio::test]
    async fn test_html_ocr_only_config_reads_real_inline_image_bytes() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><img src="data:image/png;base64,{png_b64}" alt="a photo"></body></html>"#);

        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };

        let extractor = HtmlExtractor::new();
        let doc = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("inline image extraction must succeed");

        assert_eq!(doc.images.len(), 1, "the single inline image must be read");
        assert!(
            !doc.images[0].data.is_empty(),
            "an OCR-only config must read the real inline image bytes, not skip them"
        );
    }

    /// Regression test: extracted inline image bytes must be reachable from a matching
    /// `ElementKind::Image` element, otherwise renderers silently drop the image (and any OCR
    /// content attached to it) since they look images up by walking elements, not `doc.images`
    /// directly.
    #[tokio::test]
    async fn test_html_extractor_inline_image_produces_image_element() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><img src="data:image/png;base64,{png_b64}" alt="a photo"></body></html>"#);

        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let extractor = HtmlExtractor::new();
        let doc = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction should succeed");

        assert_eq!(doc.images.len(), 1, "expected one extracted image in {:?}", doc.images);
        let image_element_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Image { .. }))
            .count();
        assert_eq!(
            image_element_count, 1,
            "expected one Image element in {:?}",
            doc.elements
        );
    }

    #[tokio::test]
    async fn should_not_cache_markdown_before_inline_image_ocr_runs() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><p>Stock list</p><img src="data:image/png;base64,{png_b64}"></body></html>"#);
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };

        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed");

        assert!(doc.pre_rendered_content.is_none());
        assert_eq!(doc.images.len(), 1);
    }

    const SCRIPT_TABLE: &str = "<table><tr><th>Value</th></tr><tr><td>10<sup>9</sup> H<sub>2</sub>O</td></tr></table>";
    const LITERAL_TAG_TABLE: &str =
        "<table><tr><td>H<sub>2</sub>O</td></tr><tr><td>&lt;sub&gt;x&lt;/sub&gt;</td></tr></table>";

    #[tokio::test]
    async fn should_keep_html_cell_scripts_when_markdown_is_rendered_from_elements_gh3505() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(
            r#"<html><body>{SCRIPT_TABLE}<p>Between</p>{LITERAL_TAG_TABLE}<img src="data:image/png;base64,{png_b64}"></body></html>"#
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed");
        assert!(
            doc.pre_rendered_content.is_none(),
            "embedded-image OCR renders from elements"
        );
        assert_eq!(doc.tables[0].cells[1], ["109 H2O"]);
        let table_markdown = crate::rendering::render_markdown(&doc);
        assert!(
            table_markdown.contains("| 10<sup>9</sup> H<sub>2</sub>O |"),
            "{table_markdown}"
        );
        // A cell whose source spells a tag as text keeps its text as converted; the others split. ~keep
        assert_eq!(doc.tables[1].cells, [vec!["H2O"], vec!["<sub>x</sub>"]]);
        let markdown = crate::rendering::render_markdown(&doc);
        let rows: Vec<_> = markdown.lines().filter(|line| line.starts_with('|')).collect();
        // The second table marks no header cell, so its header row is empty.
        assert_eq!(
            rows,
            [
                "| Value |",
                "| --- |",
                "| 10<sup>9</sup> H<sub>2</sub>O |",
                "|  |",
                "| --- |",
                "| H<sub>2</sub>O |",
                "| \\<sub\\>x\\</sub\\> |",
            ],
            "{markdown}"
        );
    }

    async fn markdown_document(html: &str) -> InternalDocument {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed")
    }

    fn has_cell_scripts(doc: &InternalDocument) -> bool {
        doc.tables.iter().any(|table| !table.cell_annotations.is_empty())
    }

    #[tokio::test]
    async fn should_keep_the_converted_cell_markdown_in_a_scripted_html_table_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><code>k</code></td><td><del>old</del></td><td><a href="https://x.io">https://x.io</a></td><td>H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert_eq!(doc.tables[0].cells[0][3], "H2O");
        assert!(has_cell_scripts(&doc));
        let rendered = crate::rendering::render_markdown(&doc);
        assert_eq!(
            rendered.lines().collect::<Vec<_>>(),
            [
                "|  |  |  |  |",
                "| --- | --- | --- | --- |",
                "| \\`k\\` | \\~\\~old\\~\\~ | \\<https://x.io\\> | H<sub>2</sub>O |",
            ],
            "{rendered}"
        );
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_abbr_title_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">H2O</abbr></td><td>10<sup>9</sup></td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", doc.tables[0].cells);
        assert!(
            doc.tables[0].cells[0][0].contains("<sub>x</sub>"),
            "{:?}",
            doc.tables[0].cells
        );
        assert_eq!(doc.tables[0].cells[0][1], "109");
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_img_alt_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><img src="a.png" alt="&lt;sub&gt;x&lt;/sub&gt;"> H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert!(!has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert_eq!(doc.tables[0].cells[0][0], "![<sub>x</sub>](a.png) H<sub>2</sub>O");
    }

    /// `html-to-markdown-rs` 3.24.0 escapes a `<` that opens a tag so text spelling one cannot be
    /// re-read as live HTML (upstream #988). The structure keeps the document's text, so the
    /// escape comes off here, together with the annotation offsets it shifted.
    #[test]
    fn should_unescape_a_tag_spelled_as_text_and_keep_annotation_offsets() {
        let mut annotations = vec![TextAnnotation {
            start: 0,
            end: 14,
            kind: crate::types::document_structure::AnnotationKind::Bold,
        }];
        let text = plain_structure_text("\\<sub>x\\</sub> tail", &mut annotations);
        assert_eq!(text, "<sub>x</sub> tail");
        assert_eq!((annotations[0].start, annotations[0].end), (0, 12));
        assert_eq!(
            &text[annotations[0].start as usize..annotations[0].end as usize],
            "<sub>x</sub>"
        );
    }

    /// Only a `<` that opens a tag is escaped upstream, and only that escape is undone.
    #[test]
    fn should_keep_a_comparison_and_an_escaped_backslash() {
        assert_eq!(plain_structure_text("2 < 3", &mut []), "2 < 3");
        assert_eq!(plain_structure_text("\\<3", &mut []), "\\<3");
        assert_eq!(plain_structure_text("C:\\\\dir", &mut []), "C:\\\\dir");
        assert_eq!(plain_structure_text("\\\\<sub>", &mut []), "\\\\<sub>");
    }

    fn table_cells(doc: &InternalDocument) -> Vec<Vec<Vec<String>>> {
        doc.tables.iter().map(|table| table.cells.clone()).collect()
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_attribute_beside_a_caption_script_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><caption>H<sub>2</sub>O</caption><tr><td><abbr title="&lt;sup&gt;x&lt;/sup&gt;">y</abbr></td></tr></table>"#,
        )
        .await;
        assert!(!has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(
            doc.tables[0].cells[0][0].contains("<sup>x</sup>"),
            "{:?}",
            table_cells(&doc)
        );
    }

    #[tokio::test]
    async fn should_not_count_a_keyboard_script_as_a_cell_script_gh3505() {
        let doc = markdown_document(r#"<table><tr><td><kbd><sub>x</sub></kbd> H<sub>2</sub>O</td></tr></table>"#).await;
        assert_eq!(table_cells(&doc), [[["`x` H2O"]]]);
        assert!(has_cell_scripts(&doc));
    }

    #[tokio::test]
    async fn should_not_count_a_script_holding_only_a_no_break_space_gh3505() {
        let doc = markdown_document(r#"<table><tr><td>a<sub>&nbsp;</sub>b H<sub>2</sub>O</td></tr></table>"#).await;
        assert_eq!(table_cells(&doc), [[["a b H2O"]]]);
        assert!(has_cell_scripts(&doc));
    }

    #[tokio::test]
    async fn should_not_split_scripts_beside_a_nested_and_an_empty_table_gh3505_coverage() {
        // The source counts line up with the conversion's tables by position, so a nested table
        // (read as two) and an empty one must leave every table's tags as converted. ~keep
        let doc = markdown_document(
            r#"<table><tr><td>a<table><tr><td>H<sub>2</sub>O</td></tr></table></td></tr></table><table></table><table><tr><td>10<sup>9</sup></td></tr></table>"#,
        )
        .await;
        assert!(!has_cell_scripts(&doc), "{:?}", table_cells(&doc));
    }

    #[test]
    fn should_keep_a_script_pair_nested_in_image_alt_text_gh3505() {
        assert_eq!(
            crate::rendering::split_script_tags("![*<sub>x</sub>*](a) H<sub>2</sub>O"),
            Some((
                "![*<sub>x</sub>*](a) H2O".to_string(),
                vec![crate::types::builder::subscript(22, 23)]
            ))
        );
    }

    #[test]
    fn should_keep_an_empty_script_pair_as_text_gh3505() {
        assert_eq!(
            crate::rendering::split_script_tags("a<sub></sub>b H<sub>2</sub>O"),
            Some((
                "a<sub></sub>b H2O".to_string(),
                vec![crate::types::builder::subscript(15, 16)]
            ))
        );
    }

    #[tokio::test]
    async fn should_split_real_scripts_beside_a_cell_spelling_a_script_tag_gh3546() {
        let doc = markdown_document(
            r#"<table><tr><td rowspan="2">&lt;sup&gt;n&lt;/sup&gt;</td><td>10<sup>9</sup></td></tr><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">y</abbr></td></tr><tr><td>H<sub>2</sub>O</td><td>z</td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert_eq!(doc.tables[0].cells[0], ["<sup>n</sup>", "109"]);
        assert_eq!(doc.tables[0].cells[2], ["H2O", "z"]);
        let markdown = crate::rendering::render_markdown(&doc);
        let rows: Vec<_> = markdown.lines().filter(|line| line.starts_with('|')).collect();
        assert_eq!(rows[2], "| \\<sup\\>n\\</sup\\> | 10<sup>9</sup> |", "{markdown}");
        assert_eq!(rows[4], "| H<sub>2</sub>O | z |", "{markdown}");
    }

    #[tokio::test]
    async fn should_pair_source_cells_in_row_group_order_when_tfoot_comes_first_gh3546() {
        let doc = markdown_document(
            r#"<table><tfoot><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">y</abbr></td></tr></tfoot><tbody><tr><td>H<sub>2</sub>O</td></tr></tbody></table>"#,
        )
        .await;
        let cells = table_cells(&doc);
        assert_eq!(cells[0][0], ["H2O"], "{cells:?}");
        assert!(cells[0][1][0].contains("<sub>x</sub>"), "{cells:?}");
        assert!(has_cell_scripts(&doc), "{cells:?}");
    }

    #[tokio::test]
    async fn should_not_count_a_script_holding_only_a_named_space_reference_gh3546() {
        let doc = markdown_document(
            r#"<table><tr><td>a<sub>&ensp;</sub>b<sup>&ThinSpace;</sup>c<sub>&emsp13;</sub>d H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(doc.tables[0].cells[0][0].ends_with("d H2O"), "{:?}", table_cells(&doc));
    }

    #[tokio::test]
    async fn should_keep_header_cells_when_the_conversion_drops_an_earlier_table_gh3861() {
        let doc = markdown_document(
            "<nav><table><tr><th>Menu</th></tr><tr><td>Home</td></tr></table></nav>\
             <table><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>",
        )
        .await;
        let columns: Vec<_> = doc.tables.iter().map(|table| table.columns.clone()).collect();
        assert_eq!(
            columns,
            [Some(vec!["Name".to_string(), "Score".to_string()])],
            "{:?}",
            table_cells(&doc)
        );
    }

    #[tokio::test]
    async fn should_not_read_a_tag_named_like_a_script_as_a_script_tag_gh3546() {
        let doc = markdown_document(r#"<table><tr><td>&lt;subject&gt; H<sub>2</sub>O</td></tr></table>"#).await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(doc.tables[0].cells[0][0].ends_with(" H2O"), "{:?}", table_cells(&doc));
    }

    #[tokio::test]
    async fn should_match_pre_rendered_html_table_scripts_when_re_rendered_gh3505() {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let mut doc = HtmlExtractor::new()
            .extract_content(SCRIPT_TABLE.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed");
        let pre_rendered = doc
            .pre_rendered_content
            .take()
            .expect("Markdown output is pre-rendered");
        let row = |markdown: &str| {
            markdown
                .lines()
                .find(|line| line.contains("10<sup>9</sup>"))
                .map(str::to_owned)
        };
        assert_eq!(row(&pre_rendered).as_deref(), Some("| 10<sup>9</sup> H<sub>2</sub>O |"));
        assert_eq!(row(&crate::rendering::render_markdown(&doc)), row(&pre_rendered));
    }

    #[tokio::test]
    async fn test_html_extractor_with_djot_output() {
        let html = r#"
        <html>
            <body>
                <h1>Test Page</h1>
                <p>Content with <strong>emphasis</strong>.</p>
            </body>
        </html>
    "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig {
            output_format: OutputFormat::Djot,
            ..Default::default()
        };

        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/html");
        assert!(
            result.content.contains("Test Page"),
            "Should contain heading text: {}",
            result.content
        );
        assert!(
            result.content.contains("emphasis"),
            "Should contain emphasis text: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn test_html_extractor_djot_double_conversion_prevention() {
        let html = r#"
        <html>
            <body>
                <h1>Test</h1>
                <p>Content with <strong>bold</strong> text.</p>
            </body>
        </html>
    "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig {
            output_format: OutputFormat::Djot,
            ..Default::default()
        };

        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/html");
        let original_content = result.content.clone();

        let pipeline_result = crate::core::pipeline::apply_output_format(result.clone(), OutputFormat::Djot);

        assert_eq!(pipeline_result.content, original_content);
        assert_eq!(pipeline_result.mime_type, "text/html");
    }

    #[test]
    fn test_map_document_structure_basic() {
        let html = "<h1>Title</h1><p>Hello world.</p>";
        let (_, _, _, doc_structure, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let doc_structure = doc_structure.expect("should have document structure");
        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let doc =
            HtmlExtractor::map_document_structure(&doc_structure, &[], PictureLinks::new(), true, &mut budget).unwrap();
        assert!(!doc.elements.is_empty(), "Should have elements");
    }

    #[tokio::test]
    async fn test_extract_sync_plain_text_has_content() {
        let html = r#"<h1>Title</h1><p>Hello world</p>"#;
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        assert!(
            !result.elements.is_empty(),
            "InternalDocument should have elements, got: {:?}",
            result.elements.len()
        );
        let content = result.content();
        assert!(
            content.contains("Title"),
            "Content should contain heading: '{}'",
            content
        );
    }

    #[test]
    fn test_no_css_or_script_leaking() {
        let html = r#"
        <html>
            <head>
                <style>body { color: red; } .hidden { display: none; }</style>
                <script>alert('xss');</script>
                <script type="application/ld+json">{"@type": "Article"}</script>
            </head>
            <body>
                <h1>Clean Content</h1>
                <p>This should be the only content.</p>
            </body>
        </html>
        "#;

        let doc_structure = {
            let (_, _, _, ds, _) =
                crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
            ds.expect("should have document structure")
        };
        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let doc =
            HtmlExtractor::map_document_structure(&doc_structure, &[], PictureLinks::new(), true, &mut budget).unwrap();

        for elem in &doc.elements {
            let text = elem.text.as_str();
            assert!(
                !text.contains("color: red"),
                "CSS should not leak into elements: {:?}",
                text
            );
            assert!(
                !text.contains("alert("),
                "Script should not leak into elements: {:?}",
                text
            );
            assert!(
                !text.contains("@type"),
                "JSON-LD should not leak into elements: {:?}",
                text
            );
        }
    }

    #[test]
    fn test_html_inject_placeholders_true() {
        let html = r#"<html><body><img src="test.png" alt="test image"></body></html>"#;
        let (_, _, _, doc_structure, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let doc_structure = doc_structure.expect("should have document structure");
        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let doc =
            HtmlExtractor::map_document_structure(&doc_structure, &[], PictureLinks::new(), true, &mut budget).unwrap();
        let content = doc.content();
        assert!(
            content.contains("!["),
            "inject_placeholders=true should produce image markdown placeholder, got: '{}'",
            content
        );
    }

    #[test]
    fn test_html_inject_placeholders_false() {
        let html = r#"<html><body><img src="test.png" alt="test image"></body></html>"#;
        let (_, _, _, doc_structure, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let doc_structure = doc_structure.expect("should have document structure");
        let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
        let doc = HtmlExtractor::map_document_structure(&doc_structure, &[], PictureLinks::new(), false, &mut budget)
            .unwrap();
        let content = doc.content();
        assert!(
            !content.contains("!["),
            "inject_placeholders=false should not produce image markdown placeholder, got: '{}'",
            content
        );
        assert!(
            !doc.uris.is_empty(),
            "Image URI should still be collected when inject_placeholders=false"
        );
        assert!(
            doc.uris.iter().any(|u| u.url.contains("test.png")),
            "Should have URI for test.png"
        );
    }

    #[test]
    fn should_preserve_leading_yaml_metadata_delimiters_gh2295() {
        let input = "---\nmeta-description: d\ntitle: T\n---\n\nx\n";
        assert_eq!(normalize_html_markdown(input.to_string()), input);
    }

    #[test]
    fn should_preserve_front_matter_comments_and_block_scalars_gh2295() {
        let front_matter = "---\n# metadata comment\ntitle: |\n  A title  \n  ====\n---\n";
        let input = format!("{front_matter}\nHeading\n=======\ntext\n# Next\n");
        assert_eq!(
            normalize_html_markdown(input),
            format!("{front_matter}\n# Heading\ntext\n\n# Next\n")
        );
    }

    #[test]
    fn should_preserve_crlf_front_matter_bytes_gh2295() {
        let front_matter = "---\r\ntitle: T  \r\n# comment\r\n---\r\n";
        let input = format!("{front_matter}\r\nBody   \r\n");
        assert_eq!(normalize_html_markdown(input), format!("{front_matter}\nBody\n"));
    }

    #[test]
    fn should_preserve_front_matter_without_a_body_gh2295() {
        for input in ["---\ntitle: T\n---", "---\r\ntitle: T\r\n---\r\n"] {
            assert_eq!(normalize_html_markdown(input.to_string()), input);
        }
    }

    #[test]
    fn should_still_normalize_setext_after_a_thematic_break_gh2295() {
        let input = "Intro\n\n---\n\nTitle\n=====\n";
        assert_eq!(normalize_html_markdown(input.to_string()), "Intro\n\n---\n\n# Title\n");
    }

    #[test]
    fn should_preserve_fenced_code_after_front_matter_gh2295() {
        let input = "---\ntitle: T\n---\n\n```\n# comment\nname\n---\n```\n";
        assert_eq!(normalize_html_markdown(input.to_string()), input);
    }

    #[test]
    fn should_keep_html_metadata_as_front_matter_in_markdown_output_gh2295() {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let html = b"<html><head><title>T</title><meta name=\"description\" content=\"d\"></head>\
                     <body><p>x</p></body></html>";
        let document = HtmlExtractor.extract_sync(html, "text/html", &config).unwrap();
        assert_eq!(
            document.pre_rendered_content.as_deref(),
            Some("---\nmeta-description: d\ntitle: T\n---\n\nx\n")
        );
    }

    #[test]
    fn test_normalize_converts_setext_h1_to_atx() {
        let input = "Title\n=====\n\nSome paragraph.\n".to_string();
        let output = normalize_html_markdown(input);
        assert!(output.contains("# Title"), "should convert setext H1, got: {output}");
        assert!(!output.contains("====="), "should remove underline, got: {output}");
    }

    #[test]
    fn test_normalize_converts_setext_h2_to_atx() {
        let input = "Subtitle\n--------\n\nSome paragraph.\n".to_string();
        let output = normalize_html_markdown(input);
        assert!(
            output.contains("## Subtitle"),
            "should convert setext H2, got: {output}"
        );
        assert!(!output.contains("--------"), "should remove underline, got: {output}");
    }

    #[test]
    fn test_normalize_strips_trailing_whitespace() {
        let input = "Line one \nLine two\t\n".to_string();
        let output = normalize_html_markdown(input);
        assert_eq!(output, "Line one\nLine two\n");
    }

    #[test]
    fn should_keep_hard_line_break_before_a_continuation_line() {
        let input = "line one  \nline two\n".to_string();
        assert_eq!(normalize_html_markdown(input), "line one  \nline two\n");
    }

    #[test]
    fn should_normalize_hard_line_break_to_two_spaces() {
        let input = "line one     \nline two\n".to_string();
        assert_eq!(normalize_html_markdown(input), "line one  \nline two\n");
    }

    #[test]
    fn should_strip_hard_line_break_spaces_before_blank_line_or_end() {
        let input = "line one  \n\nline two  \n".to_string();
        assert_eq!(normalize_html_markdown(input), "line one\n\nline two\n");
    }

    #[test]
    fn should_strip_hard_line_break_spaces_before_an_inserted_heading_separator() {
        let input = "line one  \n# Heading\n".to_string();
        assert_eq!(normalize_html_markdown(input), "line one\n\n# Heading\n");
    }

    #[test]
    fn should_strip_trailing_spaces_on_whitespace_only_lines() {
        let input = "line one\n   \nline two\n".to_string();
        assert_eq!(normalize_html_markdown(input), "line one\n\nline two\n");
    }

    #[test]
    fn test_normalize_ensures_blank_line_before_atx_heading() {
        let input = "Some text\n# Heading\n".to_string();
        let output = normalize_html_markdown(input);
        let lines: Vec<&str> = output.lines().collect();
        let heading_idx = lines.iter().position(|l| l.starts_with("# Heading")).unwrap();
        assert!(heading_idx > 0, "heading should not be at line 0");
        assert!(
            lines[heading_idx - 1].is_empty(),
            "blank line before ATX heading required, found: {:?}",
            lines[heading_idx - 1]
        );
    }

    #[test]
    fn test_normalize_atx_heading_at_file_start_no_blank_line_needed() {
        let input = "# Top Heading\n\nSome text.\n".to_string();
        let output = normalize_html_markdown(input.clone());
        assert!(
            output.starts_with("# Top Heading"),
            "heading at file start should not have leading blank line, got: {output:?}"
        );
    }

    #[test]
    fn test_normalize_single_trailing_newline() {
        let input = "Content\n\n\n".to_string();
        let output = normalize_html_markdown(input);
        assert!(output.ends_with('\n'), "should end with newline");
        assert!(
            !output.ends_with("\n\n"),
            "should have exactly one trailing newline, got: {output:?}"
        );
    }

    #[test]
    fn test_normalize_does_not_convert_table_separator_as_setext_h2() {
        let input = "| Col1 | Col2 |\n|------|------|\n| A    | B    |\n".to_string();
        let output = normalize_html_markdown(input);
        assert!(
            output.contains("|------|"),
            "table separator should not be treated as setext H2, got: {output}"
        );
    }

    #[test]
    fn test_normalize_empty_input() {
        let input = String::new();
        let output = normalize_html_markdown(input);
        assert!(output.is_empty(), "empty input should produce empty output");
    }

    #[test]
    fn test_normalize_preserves_backtick_fenced_code_block() {
        let input = "# Fence check\n\n```\ntitle: x\n---\n# a comment\nbanner\n=====\nend\n```\n".to_string();
        let output = normalize_html_markdown(input.clone());
        assert_eq!(output, input);
    }

    #[test]
    fn test_normalize_preserves_tilde_fenced_code_block() {
        let input = "Intro\n\n~~~\nname\n---\n# comment\nbanner\n=====\n~~~\n".to_string();
        let output = normalize_html_markdown(input.clone());
        assert_eq!(output, input);
    }

    #[test]
    fn test_normalize_fence_closes_only_on_matching_longer_fence() {
        let input = "````\ncode\n---\n```\n# still inside\n=====\n~~~~\n`````\n\n# After\n".to_string();
        let output = normalize_html_markdown(input.clone());
        assert_eq!(output, input);
    }

    #[test]
    fn test_normalize_unclosed_fence_preserves_rest_of_document() {
        let input = "```\nkey: v\n---\n# note\nbanner\n=====\n".to_string();
        let output = normalize_html_markdown(input.clone());
        assert_eq!(output, input);
    }

    #[test]
    fn test_normalize_still_normalizes_prose_around_fenced_code() {
        let input = "Title\n=====\n\n```\nx\n---\n# c\n```\n\nSub\n---\ntext\n# H\n".to_string();
        let output = normalize_html_markdown(input);
        assert_eq!(output, "# Title\n\n```\nx\n---\n# c\n```\n\n## Sub\ntext\n\n# H\n");
    }

    /// Test that extract_metadata=false is respected (issue #1171).
    /// When the user explicitly sets extract_metadata to false, no metadata
    /// should be returned, even if the HTML contains meta tags.
    #[test]
    fn test_extract_metadata_false_is_respected() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="John Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = html_to_markdown_rs::ConversionOptions {
            extract_metadata: false,
            ..Default::default()
        };

        let (content, metadata, _, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(
            metadata.is_none() || metadata.as_ref().unwrap().is_empty(),
            "Metadata should be None or empty when extract_metadata=false, but got: {:?}",
            metadata
        );
    }

    /// Test that extract_metadata=true returns metadata (default behavior).
    #[test]
    fn test_extract_metadata_true_returns_metadata() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="Jane Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = html_to_markdown_rs::ConversionOptions {
            extract_metadata: true,
            ..Default::default()
        };

        let (content, metadata, _, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(metadata.is_some(), "Metadata should be Some when extract_metadata=true");
        let meta = metadata.unwrap();
        assert_eq!(
            meta.title,
            Some("This Is A Title".to_string()),
            "Title should be extracted"
        );
        assert_eq!(
            meta.description,
            Some("This is the description".to_string()),
            "Description should be extracted"
        );
        assert_eq!(meta.author, Some("Jane Doe".to_string()), "Author should be extracted");
    }

    // Formula recovery is compiled only under `office`: `recover_mathml_formulas`
    // gates its whole body on that feature because the MathML->LaTeX converter needs
    // roxmltree. Without it no `Formula` element is ever produced, so the assertions
    // below are unsatisfiable rather than wrong.
    /// MathJax v2 pages carry the LaTeX source in a `math/tex` script, which is
    /// the only copy of the math on a page that ships no MathML.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_math_tex_script_becomes_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Einstein wrote
            <script type="math/tex; mode=display">E = mc^2</script></p></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["E = mc^2"]);
    }

    /// MathML reaches Markdown output as delimited LaTeX.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_reaches_markdown_as_latex() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Set <math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow><mo>{</mo><mi>x</mi></mrow><annotation encoding="application/x-tex">\{x</annotation></semantics></math> here.</p>
<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>2</mn></mtd></mtr><mtr><mtd><mn>3</mn></mtd><mtd><mn>4</mn></mtd></mtr></mtable></math><math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mi>y</mi></math></body></html>"#;
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = doc.pre_rendered_content.expect("markdown is pre-rendered");
        assert!(markdown.contains(r"Set $\\{x$ here."), "got: {markdown}");
        assert!(
            markdown.contains(r"$$\begin{matrix}1 & 2 \\\ 3 & 4\end{matrix}$$ $$y$$"),
            "got: {markdown}"
        );
    }

    /// Display math stays inline, and list items, table columns and a literal `$` survive the
    /// equations.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_latex_keeps_its_markdown_context() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body>
<p>Let <math display="block"><mi>x</mi></math> where x.</p>
<p><span><math display="block"><mi>y</mi></math></span> follows.</p>
<ul><li>Item <math display="block"><mi>w</mi></math> ends.</li><li>Next</li></ul>
<table><tr><th>A</th><th>B</th></tr>
<tr><td><math display="block"><mi>z</mi></math></td><td><math><mo>|</mo><mi>x</mi><mo>|</mo></math></td></tr></table>
<p>It costs $5, and <math><mi>x</mi></math> is free.</p>
<p>Elsewhere $3.</p>
</body></html>"#;
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = doc.pre_rendered_content.expect("markdown is pre-rendered");
        assert!(markdown.contains("Let $$x$$ where x."), "got: {markdown}");
        assert!(markdown.contains("$$y$$ follows."), "got: {markdown}");
        assert!(markdown.contains("- Item $$w$$ ends.\n- Next"), "got: {markdown}");
        assert!(markdown.contains(r"| $$z$$ | $\|x\|$ |"), "got: {markdown}");
        assert!(markdown.contains(r"It costs \$5, and $x$ is free."), "got: {markdown}");
        assert!(markdown.contains("Elsewhere $3."), "got: {markdown}");
    }

    /// A table in a blockquote, as the converter writes it: every row after its `>` markers.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_pipes_are_escaped_on_a_quoted_table_row() {
        use crate::core::config::ExtractionConfig;
        let table = r#"<table><tr><th><math><mo>|</mo><mi>a</mi><mo>|</mo></math></th></tr>
<tr><td><math><mo>|</mo><mi>x</mi><mo>|</mo></math></td></tr></table>"#;
        let html = format!(
            "<html><body><blockquote>{table}</blockquote><blockquote><blockquote>{table}</blockquote></blockquote>\
<ol><li><blockquote>{table}</blockquote></li></ol></body></html>"
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = doc.pre_rendered_content.expect("markdown is pre-rendered");
        for row in [
            r"> | $\|x\|$ |",
            r"> > | $\|x\|$ |",
            r"1. > | $\|a\|$",
            r"   > | $\|x\|$ |",
        ] {
            assert!(
                markdown.lines().any(|line| line.starts_with(row)),
                "{row} got: {markdown}"
            );
        }
        assert!(!markdown.contains("$|"), "got: {markdown}");
    }

    /// Other formats, the element tree and an unconvertible equation never see a placeholder.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_placeholders_stay_out_of_other_output() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Area <math><mi>a</mi><mo>&notanentity;</mo><mi>b</mi></math> and
<math><msup><mi>r</mi><mn>2</mn></msup></math> here.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let rendered = doc.pre_rendered_content.clone().unwrap_or_default();
            assert!(!rendered.contains("XBERGMATH"), "{output_format:?} got: {rendered}");
            assert!(!rendered.contains("<!-- MathML"), "{output_format:?} got: {rendered}");
            assert_eq!(rendered.contains("$r^{2}$"), output_format == OutputFormat::Markdown);
            assert!(!rendered.contains("$a"), "{output_format:?} got: {rendered}");
            assert!(doc.elements.iter().all(|e| !e.text.contains("XBERGMATH")));
            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["r^{2}"], "{output_format:?}");
        }
    }

    /// A TeX annotation holding only a comment gives way to the presentation markup, and an
    /// equation that converts to nothing is dropped, in every format.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_comment_only_annotation_falls_back_in_every_format() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Note <math><semantics><mi>x</mi><annotation encoding="application/x-tex">% just a comment</annotation></semantics></math>, <math><semantics><mrow></mrow><annotation encoding="application/x-tex">% only a comment</annotation></semantics></math> and <math><mi>y</mi></math>.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["x", "y"], "{output_format:?}");
        }
    }

    /// The caller's security limits bound every MathML conversion, so a stricter limit drops the
    /// same equations from the element tree whatever the output format.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_formulas_honour_the_configured_limits_in_every_format() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Let <math><mi>x</mi></math> and
<math><mi>abcdefghijklmnopqrstuvwxyz</mi></math> hold.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                security_limits: Some(SecurityLimits {
                    max_entity_length: 16,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["x"], "{output_format:?}");
        }
    }

    /// A MathML comment inside a TeX annotation stays in the escaped equation, so the tag
    /// after it never reaches the Markdown live.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_comment_in_an_annotation_cannot_unescape_a_tag() {
        use crate::core::config::ExtractionConfig;
        let html = concat!(
            r#"<html><body><p>See <math><semantics><mi>x</mi><annotation encoding="application/x-tex">"#,
            r#"&lt;!-- MathML: --&gt;&lt;img src=x onerror=y&gt;</annotation></semantics></math> now.</p>"#,
            r#"</body></html>"#,
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = doc.pre_rendered_content.expect("markdown is pre-rendered");
        assert!(
            markdown.contains(r"$\<!-- MathML: -->\<img src=x onerror=y>$"),
            "got: {markdown}"
        );
        let escaped_once = |at: usize| markdown[..at].ends_with('\\') && !markdown[..at].ends_with(r"\\");
        assert!(
            markdown.match_indices("<img").all(|(at, _)| escaped_once(at)),
            "got: {markdown}"
        );
    }

    /// A rendered-equation image carries its source in `alt`, and the entities
    /// in it decode.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_tex_image_alt_becomes_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><img class="mwe-math-fallback-image-inline"
            alt="a &lt; b" src="eq.png"/></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["a < b"]);
    }

    /// An ordinary image is not an equation.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_plain_image_alt_is_not_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><img class="photo" alt="a cat" src="cat.png"/></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        assert!(
            !doc.elements
                .iter()
                .any(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
        );
    }

    /// MediaWiki ships one equation twice: the `math` element and a fallback
    /// image whose `alt` holds the same TeX. The second is a representation of
    /// the first, not another formula.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_and_its_fallback_image_are_one_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><span class="mwe-math-element">
            <math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow><mi>E</mi></mrow>
            <annotation encoding="application/x-tex">E=mc^{2}</annotation></semantics></math>
            <img class="mwe-math-fallback-image-inline" alt="{\displaystyle E=mc^{2}}" src="eq.png"/>
            </span></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["E=mc^{2}"], "the fallback image is the same equation");
    }

    /// `html-to-markdown-rs` 3.24.0 gives a standalone `<math>` its own structure node.
    /// The equation is already recovered from the source, so the node must not add a second
    /// `Formula` element for the same `<math>`.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_standalone_mathml_is_one_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><div>
            <math xmlns="http://www.w3.org/1998/Math/MathML" display="block">
            <semantics><mrow><mi>E</mi><mo>=</mo><mi>m</mi></mrow>
            <annotation encoding="application/x-tex">E=m</annotation></semantics></math>
            </div></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(
            latex,
            vec!["E=m"],
            "the structure node must not report the formula twice"
        );
    }

    /// A page repeats a short formula legitimately, and each occurrence is its
    /// own equation.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_repeated_formulas_are_kept() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body>
            <p>Let <math xmlns="http://www.w3.org/1998/Math/MathML"><mi>n</mi></math> be even.</p>
            <p>Then <math xmlns="http://www.w3.org/1998/Math/MathML"><mi>n</mi></math> divides it.</p>
            </body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["n", "n"], "both occurrences are formulas");
    }

    fn config_with_html_element_cap(max_html_elements: usize) -> ExtractionConfig {
        ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_html_elements,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        }
    }

    #[test]
    fn html_at_the_element_cap_is_extracted() {
        let html = "<html><body><p>one</p><p>two</p></body></html>";
        let doc = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &config_with_html_element_cap(8))
            .expect("eight tags are within an eight-tag cap");
        let text: Vec<&str> = doc.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(text, vec!["one", "two"]);
    }

    #[test]
    fn html_over_the_element_cap_fails_before_conversion() {
        let html = "<html><body><p>one</p><p>two</p><p>three</p></body></html>";
        let error = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &config_with_html_element_cap(8))
            .expect_err("ten tags exceed an eight-tag cap");
        let crate::XbergError::Security { message, source } = &error else {
            panic!("expected a security error, got {error:?}");
        };
        assert!(
            matches!(
                source.as_deref().and_then(|s| s.downcast_ref::<SecurityError>()),
                Some(SecurityError::TooManyHtmlElements { count: 10, max: 8 })
            ),
            "{error:?}"
        );
        assert!(message.contains("security_limits.max_html_elements"), "{message}");
    }

    /// Everything a caller can observe from an extraction, as one comparable string.
    fn observed_output(doc: &InternalDocument) -> String {
        let elements: Vec<String> = doc
            .elements
            .iter()
            .map(|e| format!("{:?}:{}", e.kind, e.text))
            .collect();
        let uris: Vec<String> = doc.uris.iter().map(|u| format!("{}|{:?}", u.url, u.label)).collect();
        let images: Vec<String> = doc
            .images
            .iter()
            .map(|i| {
                format!(
                    "{}:{}x{:?}:{}",
                    i.format,
                    i.data.len(),
                    i.width,
                    i.description.clone().unwrap_or_default()
                )
            })
            .collect();
        format!(
            "pre={:?}\nelements={elements:?}\ntables={:?}\nuris={uris:?}\nimages={images:?}",
            doc.pre_rendered_content, doc.tables
        )
    }

    const PINNED_PAGE: &str = concat!(
        "<html><head><title>Pinned</title></head><body><h1>Report</h1><p>Intro <b>bold</b> <a href=\"https://e.com\">link</a></p>",
        "<table><caption>Scores</caption><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>",
        "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==\" alt=\"a photo\">",
        "<img src=\"https://e.com/x.png\" alt=\"remote\"><p>End</p></body></html>"
    );

    #[test]
    fn should_pin_every_output_format_with_and_without_image_extraction() {
        let mut observed = String::new();
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Plain,
            OutputFormat::Html,
            OutputFormat::Djot,
        ] {
            for extract_images in [false, true] {
                let config = ExtractionConfig {
                    output_format: format.clone(),
                    images: extract_images.then(|| crate::core::config::ImageExtractionConfig {
                        extract_images: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let doc = HtmlExtractor::new()
                    .extract_sync(PINNED_PAGE.as_bytes(), "text/html", &config)
                    .unwrap();
                observed.push_str(&format!(
                    "### {format:?} images={extract_images}\n{}\n",
                    observed_output(&doc)
                ));
            }
        }
        assert_eq!(observed, include_str!("html/pinned_output.txt"));
    }

    const SVG_PAGE: &str = concat!(
        "<html><head><title>Svg</title></head><body><nav><svg aria-label=\"navsvg\"><circle r=\"2\"/></svg></nav>",
        "<h1>T</h1><p>a <svg aria-label=\"dot\" width=\"10\" height=\"10\"><circle cx=\"5\" cy=\"5\" r=\"4\"/></svg> b ",
        "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==\" alt=\"pic\"></p>",
        "<table><tr><td><svg aria-label=\"cell\"><rect/></svg></td></tr></table>",
        "<footer><svg aria-label=\"foot\"><rect/></svg></footer></body></html>"
    );

    #[test]
    fn should_capture_inline_svg_and_data_uri_images_without_changing_the_text() {
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Plain,
            OutputFormat::Html,
            OutputFormat::Djot,
        ] {
            let extract = |extract_images: bool| {
                let config = ExtractionConfig {
                    output_format: format.clone(),
                    images: extract_images.then(|| crate::core::config::ImageExtractionConfig {
                        extract_images: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                HtmlExtractor::new()
                    .extract_sync(SVG_PAGE.as_bytes(), "text/html", &config)
                    .unwrap()
            };
            let without = extract(false);
            let with = extract(true);
            assert!(without.images.is_empty(), "{format:?}");
            let described: Vec<(String, Option<String>)> = with
                .images
                .iter()
                .map(|i| (i.format.to_string(), i.description.clone()))
                .collect();
            let expected: Vec<(String, Option<String>)> =
                [("svg", "dot"), ("png", "pic"), ("svg", "cell"), ("svg", "foot")]
                    .iter()
                    .map(|(f, d)| (f.to_string(), Some(d.to_string())))
                    .collect();
            assert_eq!(described, expected, "{format:?}");
            assert_eq!(
                with.processing_warnings.len(),
                without.processing_warnings.len(),
                "{format:?}"
            );
            let text = |doc: &InternalDocument| -> Vec<String> {
                doc.elements
                    .iter()
                    .filter(|e| !matches!(e.kind, crate::types::internal::ElementKind::Image { .. }))
                    .map(|e| format!("{:?}:{}", e.kind, e.text))
                    .collect()
            };
            assert_eq!(text(&with), text(&without), "{format:?}");
            if with.pre_rendered_content.is_some() {
                assert_eq!(with.pre_rendered_content, without.pre_rendered_content, "{format:?}");
            }
        }
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::types::ImageKind;

        let content = format!(
            r#"<html><body><img src="data:image/png;base64,{}" alt="a"></body></html>"#,
            classification_fixture::png_base64()
        );

        let images = Some(crate::core::config::ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        });
        // The HTML converter supplies the dimensions, so only the entropy decode is refused. ~keep
        for (config, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.50),
            ),
        ] {
            let config = ExtractionConfig {
                images: images.clone(),
                ..config
            };
            let document = HtmlExtractor::new()
                .extract_content(content.as_bytes(), "text/html", &config)
                .await
                .expect("extraction should succeed");

            let image = &document.images[0];
            assert_eq!(
                (image.image_kind, image.kind_confidence),
                (Some(expected.0), Some(expected.1))
            );
        }
    }

    const LINKED_PAGE: &str = concat!(
        "<p>See <a href=\"https://example.org/q?a=1&amp;b=2\">here</a> now.</p>\n",
        "<p><a href=\"https://example.org/page\"><img src=\"https://example.org/i.png\" alt=\"An icon\"/></a></p>\n"
    );

    #[test]
    fn should_list_decoded_addresses_and_the_link_around_a_picture_in_uris() {
        let doc = HtmlExtractor::new()
            .extract_sync(LINKED_PAGE.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap();
        let urls: Vec<&str> = doc.uris.iter().map(|uri| uri.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://example.org/q?a=1&b=2",
                "https://example.org/i.png",
                "https://example.org/page"
            ]
        );
    }

    #[test]
    fn should_count_the_address_of_a_link_for_every_picture_it_holds() {
        let page = |pictures: usize| {
            let address = "a".repeat(1000);
            let pictures = "<img src=\"i.png\" alt=\"i\"/>".repeat(pictures);
            format!("<p><a href=\"https://example.org/{address}\">{pictures}</a></p>")
        };
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: 20_000,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extract = |pictures| HtmlExtractor::new().extract_sync(page(pictures).as_bytes(), "text/html", &config);
        assert!(extract(3).is_ok());
        assert!(matches!(extract(100), Err(crate::XbergError::Security { .. })));
    }

    #[test]
    fn should_decode_a_link_address_and_title_once() {
        use crate::types::document_structure::AnnotationKind;

        let html = "<p><a href=\"https://example.org/?q=&amp;amp;&copy=2\" title=\"A &#38; B\">x</a></p>";
        let doc = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap();
        let links: Vec<(&str, Option<&str>)> = doc
            .elements
            .iter()
            .flat_map(|element| &element.annotations)
            .filter_map(|annotation| match &annotation.kind {
                AnnotationKind::Link { url, title } => Some((url.as_str(), title.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(links, [("https://example.org/?q=&amp;&copy=2", Some("A & B"))]);
    }

    fn paragraphs_and_links(html: &str) -> Vec<(String, Vec<String>)> {
        HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap()
            .elements
            .into_iter()
            .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Paragraph))
            .map(|element| {
                let links = element
                    .annotations
                    .iter()
                    .filter_map(|annotation| match &annotation.kind {
                        crate::types::AnnotationKind::Link { url, .. } => Some(url.clone()),
                        _ => None,
                    });
                (element.text.to_string(), links.collect())
            })
            .collect()
    }

    #[test]
    fn should_not_give_a_picture_the_link_of_a_dropped_one() {
        let dropped = [
            r#"<nav><a href="https://example.org/a"><img src="i.png" alt="first"/></a></nav>"#,
            r#"<div hidden><a href="https://example.org/a"><img src="i.png" alt="first"/></a></div>"#,
        ];
        for dropped in dropped {
            let page = format!(r#"{dropped}<p><img src="i.png" alt="plain"/></p>"#);
            assert_eq!(
                paragraphs_and_links(&page),
                [("![plain](i.png)".to_owned(), vec![])],
                "{dropped}"
            );
        }
        let page = r#"<nav><a href="https://example.org/a"><img src="i.png" alt="first"/></a></nav>
            <p><a href="https://example.org/a"><img src="i.png" alt="second"/></a></p>"#;
        let link = "https://example.org/a".to_owned();
        assert_eq!(
            paragraphs_and_links(page),
            [("![second](i.png)".to_owned(), vec![link])]
        );
    }

    #[test]
    fn should_print_the_picture_of_a_table_cell_only_in_the_table() {
        let table = r#"<table><tr><td><a href="https://example.org/a"><img src="i.png" alt="cell"/></a></td>
            <td><a href="j.png">a plain link</a></td></tr></table>"#;
        assert_eq!(paragraphs_and_links(table), []);
        let page = format!(r#"{table}<p><img src="i.png" alt="below"/></p><p><img src="j.png" alt="other"/></p>"#);
        let texts: Vec<String> = paragraphs_and_links(&page).into_iter().map(|(text, _)| text).collect();
        assert_eq!(texts, ["![below](i.png)", "![other](j.png)"]);
    }

    #[cfg(all(feature = "email", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn should_keep_the_addresses_of_an_attached_page_in_the_message() {
        let message = format!(
            "From: a@example.com\r\nTo: b@example.com\r\nSubject: page\r\n\
             Content-Type: multipart/mixed; boundary=part\r\n\r\n\
             --part\r\nContent-Type: text/plain\r\n\r\nBody.\r\n\
             --part\r\nContent-Type: text/html\r\n\
             Content-Disposition: attachment; filename=\"page.html\"\r\n\r\n\
             {LINKED_PAGE}\r\n--part--\r\n"
        );
        // Markdown reads `&amp;` in a link address as `&`.
        for (output_format, link, picture) in [
            (
                OutputFormat::Markdown,
                "[here](https://example.org/q?a=1&amp;b=2)",
                "[![An icon](https://example.org/i.png)](https://example.org/page)",
            ),
            (
                OutputFormat::Djot,
                "[here](https://example.org/q?a=1&b=2)",
                "[![An icon](https://example.org/i.png)](https://example.org/page)",
            ),
        ] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let result = crate::core::extractor::extract_bytes(message.as_bytes(), "message/rfc822", &config)
                .await
                .unwrap();
            let lines: Vec<&str> = result
                .content
                .lines()
                .filter(|line| line.contains("example.org/"))
                .collect();
            let expected = [format!("See {link} now."), picture.to_string()];
            assert_eq!(lines, expected, "{output_format:?}");
        }
    }
}
