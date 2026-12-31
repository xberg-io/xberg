//! XML parsing for PPTX slide content.
//!
//! This module handles parsing slide XML, extracting text, tables, lists, images,
//! and relationships from PowerPoint presentations.

use ahash::AHashMap;
use roxmltree::{Document, Node};

use crate::error::{Result, XbergError};
use crate::extraction::ooxml::rels::{Relationship, parse_relationships};
use crate::text::utf8_validation;

use super::elements::{
    ChartReference, DiagramReference, ElementPosition, Formatting, ImageReference, ListElement, ListItem,
    ParsedContent, Run, SlideElement, TableCell, TableElement, TableRow, TextElement,
};

use crate::extraction::ooxml_constants::{
    DRAWINGML_NAMESPACE, PRESENTATIONML_NAMESPACE, RELATIONSHIPS_NAMESPACE, normalize_strict_namespaces,
};

mod chart_numbers;
pub(super) use chart_numbers::MAX_BLANK_POINTS;
mod omml;

use omml::omml_node_to_run;

/// Markup-compatibility namespace (`mc:AlternateContent`/`mc:Choice`/`mc:Fallback`).
///
/// PowerPoint wraps most non-baseline shape content (extension shapes,
/// connectors carrying newer geometry, and OMML math) in `mc:AlternateContent`
/// so older readers can fall back to a simpler representation. A namespace
/// filter that only accepts PresentationML elements silently drops the whole
/// subtree — see #79.
const MARKUP_COMPATIBILITY_NAMESPACE: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// OMML (Office Math Markup Language) namespace for `m:oMath`/`m:oMathPara`.
const MATH_NAMESPACE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// The Office 2010 drawing extension namespace, whose `m` element wraps OMML
/// that PowerPoint writes straight into a paragraph.
const DRAWING_2010_NAMESPACE: &str = "http://schemas.microsoft.com/office/drawing/2010/main";

/// DrawingML chart namespace for `p:graphicFrame` chart payloads.
const CHART_NAMESPACE: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

/// DrawingML diagram (SmartArt) namespace for `p:graphicFrame` diagram payloads.
const DIAGRAM_NAMESPACE: &str = "http://schemas.openxmlformats.org/drawingml/2006/diagram";

/// A `p:graphicFrame`'s parsed payload: a table, a chart reference, or a
/// SmartArt/diagram reference. Chart and diagram text lives in a separate ZIP
/// part resolved later against the slide's relationships (see
/// `container::resolve_graphic_frame_text`).
enum GraphicFrameContent {
    Table(TableElement),
    Chart(ChartReference),
    SmartArt(DiagramReference),
}

pub(super) fn parse_slide_xml(xml_data: &[u8]) -> Result<ParsedSlide> {
    let xml_str = utf8_validation::from_utf8(xml_data)
        .map_err(|_| XbergError::parsing("Invalid UTF-8 in slide XML".to_string()))?;
    let xml_str = normalize_strict_namespaces(xml_str);

    let doc =
        Document::parse(&xml_str).map_err(|e| XbergError::parsing(format!("Failed to parse slide XML: {}", e)))?;

    let root = doc.root_element();
    let ns = root.tag_name().namespace();

    let c_sld = root
        .descendants()
        .find(|n| n.tag_name().name() == "cSld" && n.tag_name().namespace() == ns)
        .ok_or_else(|| XbergError::parsing("No <p:cSld> tag found".to_string()))?;

    let sp_tree = c_sld
        .children()
        .find(|n| n.tag_name().name() == "spTree" && n.tag_name().namespace() == ns)
        .ok_or_else(|| XbergError::parsing("No <p:spTree> tag found".to_string()))?;

    let mut elements = Vec::new();
    let mut nesting_truncated = false;
    for child_node in sp_tree.children().filter(|n| n.is_element()) {
        elements.extend(parse_group(&child_node, 0, &mut nesting_truncated)?);
    }

    Ok(ParsedSlide {
        elements,
        nesting_truncated,
        hidden: matches!(root.attribute("show"), Some("0" | "false")),
    })
}

/// Deepest group or `mc:AlternateContent` nesting read as shapes, the bound the OMML
/// converter uses.
pub(super) const MAX_SHAPE_NESTING: usize = 128;

/// The shapes of one slide, and whether any were nested too deeply to be read as shapes.
pub(super) struct ParsedSlide {
    pub(super) elements: Vec<SlideElement>,
    pub(super) nesting_truncated: bool,
    /// The slide show skips the slide (`p:sld/@show`).
    pub(super) hidden: bool,
}

/// The text of every paragraph under `node`, as one text element, without recursing.
///
/// One walk over the subtree: paragraphs may nest here, so reading each paragraph's own
/// descendants would repeat the inner text once per enclosing paragraph.
fn flattened_text(node: &Node) -> Option<SlideElement> {
    let mut runs = Vec::new();
    let mut text = String::new();
    for descendant in node.descendants() {
        if descendant.tag_name().namespace() != Some(DRAWINGML_NAMESPACE) {
            continue;
        }
        match descendant.tag_name().name() {
            "p" => push_flattened_run(&mut runs, &mut text),
            "t" => text.push_str(descendant.text().unwrap_or_default()),
            _ => {}
        }
    }
    push_flattened_run(&mut runs, &mut text);
    (!runs.is_empty()).then(|| {
        let paragraph_ends = (1..=runs.len()).collect();
        SlideElement::Text(
            TextElement {
                runs,
                paragraph_ends,
                is_title: false,
            },
            extract_position(node),
        )
    })
}

/// Move the text collected so far into `runs` as one line, leaving `text` empty.
fn push_flattened_run(runs: &mut Vec<Run>, text: &mut String) {
    if text.is_empty() {
        return;
    }
    let mut text = std::mem::take(text);
    text.push('\n');
    runs.push(Run {
        text,
        formatting: Formatting::default(),
        hyperlink_id: None,
        math_latex: None,
    });
}

/// Parse a shape-tree node into zero or more `SlideElement`s.
fn parse_group(node: &Node, depth: usize, nesting_truncated: &mut bool) -> Result<Vec<SlideElement>> {
    if depth > MAX_SHAPE_NESTING {
        *nesting_truncated = true;
        return Ok(flattened_text(node).into_iter().collect());
    }

    let tag_name = node.tag_name().name();
    let namespace = node.tag_name().namespace().unwrap_or("");

    // mc:AlternateContent can wrap an entire shape (extension shapes, newer
    // connector geometry). Recurse into mc:Choice (preferred) or mc:Fallback
    // rather than dropping the subtree — see #79.
    if namespace == MARKUP_COMPATIBILITY_NAMESPACE && tag_name == "AlternateContent" {
        return parse_alternate_content_shapes(node, depth, nesting_truncated);
    }

    let mut elements = Vec::new();

    if namespace != PRESENTATIONML_NAMESPACE {
        return Ok(elements);
    }

    let position = extract_position(node);

    match tag_name {
        "sp" | "cxnSp" => {
            if let Some(content) = parse_sp(node)? {
                match content {
                    ParsedContent::Text(text) => elements.push(SlideElement::Text(text, position)),
                    ParsedContent::List(list) => elements.push(SlideElement::List(list, position)),
                }
            }
        }
        "graphicFrame" => {
            if let Some(content) = parse_graphic_frame(node)? {
                match content {
                    GraphicFrameContent::Table(table) => elements.push(SlideElement::Table(table, position)),
                    GraphicFrameContent::Chart(chart) => elements.push(SlideElement::Chart(chart, position)),
                    GraphicFrameContent::SmartArt(diagram) => elements.push(SlideElement::SmartArt(diagram, position)),
                }
            }
        }
        "pic" => match parse_pic(node) {
            Ok(image_reference) => elements.push(SlideElement::Image(image_reference, position)),
            Err(e) => tracing::warn!("Skipping broken image in slide: {}", e),
        },
        "grpSp" => {
            for child in node.children().filter(|n| n.is_element()) {
                elements.extend(parse_group(&child, depth + 1, nesting_truncated)?);
            }
        }
        _ => elements.push(SlideElement::Unknown),
    }

    Ok(elements)
}

/// Resolve an `mc:AlternateContent` shape wrapper: prefer `mc:Choice` content
/// (the modern representation, e.g. an extension shape or connector), and
/// fall back to `mc:Fallback` only if `mc:Choice` yielded nothing.
fn parse_alternate_content_shapes(
    node: &Node,
    depth: usize,
    nesting_truncated: &mut bool,
) -> Result<Vec<SlideElement>> {
    let choice = node.children().find(|n| {
        n.is_element()
            && n.tag_name().namespace() == Some(MARKUP_COMPATIBILITY_NAMESPACE)
            && n.tag_name().name() == "Choice"
    });
    let fallback = node.children().find(|n| {
        n.is_element()
            && n.tag_name().namespace() == Some(MARKUP_COMPATIBILITY_NAMESPACE)
            && n.tag_name().name() == "Fallback"
    });

    if let Some(choice_node) = choice {
        let mut elements = Vec::new();
        for child in choice_node.children().filter(|n| n.is_element()) {
            elements.extend(parse_group(&child, depth + 1, nesting_truncated)?);
        }
        if !elements.is_empty() {
            return Ok(elements);
        }
    }

    if let Some(fallback_node) = fallback {
        let mut elements = Vec::new();
        for child in fallback_node.children().filter(|n| n.is_element()) {
            elements.extend(parse_group(&child, depth + 1, nesting_truncated)?);
        }
        return Ok(elements);
    }

    Ok(Vec::new())
}

/// Check whether a shape node contains a title placeholder.
///
/// OOXML placeholder types for titles:
/// - `type="title"` (general title, idx 0 in most slide layouts)
/// - `type="ctrTitle"` (centered title, used on title slides)
fn is_title_placeholder(sp_node: &Node) -> bool {
    let nv_sp_pr = sp_node
        .children()
        .find(|n| n.tag_name().namespace() == Some(PRESENTATIONML_NAMESPACE) && n.tag_name().name().starts_with("nv"));
    if let Some(nv_sp_pr) = nv_sp_pr {
        let nv_pr = nv_sp_pr
            .children()
            .find(|n| n.tag_name().name() == "nvPr" && n.tag_name().namespace() == Some(PRESENTATIONML_NAMESPACE));
        if let Some(nv_pr) = nv_pr {
            let ph = nv_pr
                .children()
                .find(|n| n.tag_name().name() == "ph" && n.tag_name().namespace() == Some(PRESENTATIONML_NAMESPACE));
            if let Some(ph) = ph {
                return matches!(ph.attribute("type"), Some("title") | Some("ctrTitle"));
            }
        }
    }
    false
}

fn parse_sp(sp_node: &Node) -> Result<Option<ParsedContent>> {
    let tx_body_node = match sp_node
        .children()
        .find(|n| n.tag_name().name() == "txBody" && n.tag_name().namespace() == Some(PRESENTATIONML_NAMESPACE))
    {
        Some(node) => node,
        None => return Ok(None),
    };

    let is_title = is_title_placeholder(sp_node);

    let is_list = !is_title
        && tx_body_node.descendants().any(|n| {
            n.is_element()
                && n.tag_name().name() == "pPr"
                && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
                && (n.attribute("lvl").is_some()
                    || n.children().any(|child| {
                        child.is_element()
                            && (child.tag_name().name() == "buAutoNum" || child.tag_name().name() == "buChar")
                    }))
        });

    if is_list {
        Ok(Some(ParsedContent::List(parse_list(&tx_body_node)?)))
    } else {
        let mut text_el = parse_text(&tx_body_node)?;
        text_el.is_title = is_title;
        Ok(Some(ParsedContent::Text(text_el)))
    }
}

pub(super) fn parse_text(tx_body_node: &Node) -> Result<TextElement> {
    let mut runs = Vec::new();
    let mut paragraph_ends = Vec::new();

    for p_node in tx_body_node.children().filter(|n| {
        n.is_element() && n.tag_name().name() == "p" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        let mut paragraph_runs = parse_paragraph(&p_node, true)?;
        runs.append(&mut paragraph_runs);
        paragraph_ends.push(runs.len());
    }

    Ok(TextElement {
        runs,
        paragraph_ends,
        is_title: false,
    })
}

fn parse_graphic_frame(node: &Node) -> Result<Option<GraphicFrameContent>> {
    let graphic_data_node = node.descendants().find(|n| {
        n.is_element() && n.tag_name().name() == "graphicData" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    });

    let Some(graphic_data) = graphic_data_node else {
        return Ok(None);
    };

    let uri = graphic_data.attribute("uri").unwrap_or("");

    if uri == "http://schemas.openxmlformats.org/drawingml/2006/table" {
        if let Some(tbl_node) = graphic_data.children().find(|n| {
            n.is_element() && n.tag_name().name() == "tbl" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
        }) {
            return Ok(Some(GraphicFrameContent::Table(parse_table(&tbl_node)?)));
        }
        return Ok(None);
    }

    if uri == CHART_NAMESPACE {
        let rel_id = graphic_data
            .children()
            .find(|n| {
                n.is_element() && n.tag_name().name() == "chart" && n.tag_name().namespace() == Some(CHART_NAMESPACE)
            })
            .and_then(|n| n.attribute((RELATIONSHIPS_NAMESPACE, "id")).map(|s| s.to_string()));
        return Ok(rel_id.map(|rel_id| {
            GraphicFrameContent::Chart(ChartReference {
                rel_id,
                resolved_text: None,
            })
        }));
    }

    if uri == DIAGRAM_NAMESPACE {
        let rel_id = graphic_data
            .children()
            .find(|n| {
                n.is_element() && n.tag_name().name() == "relIds" && n.tag_name().namespace() == Some(DIAGRAM_NAMESPACE)
            })
            .and_then(|n| n.attribute((RELATIONSHIPS_NAMESPACE, "dm")).map(|s| s.to_string()));
        return Ok(rel_id.map(|rel_id| {
            GraphicFrameContent::SmartArt(DiagramReference {
                rel_id,
                resolved_text: None,
            })
        }));
    }

    Ok(None)
}

/// Parse the text content of a chart part (e.g. `ppt/charts/chart1.xml`).
///
/// Recovers the chart title and every cached string/numeric value (`c:v`),
/// which together cover series names, category labels, and data points.
/// A missing or blank point in a cached series keeps its slot as an empty entry.
/// Returns no text when the chart carries none that is recoverable. The flag is set when the text
/// holds entries whose position is unknown.
pub(super) fn parse_chart_text(xml_data: &[u8]) -> Result<(Option<String>, bool)> {
    let xml_str = utf8_validation::from_utf8(xml_data)
        .map_err(|e| XbergError::parsing(format!("Invalid UTF-8 in chart XML: {}", e)))?;
    let xml_str = normalize_strict_namespaces(xml_str);
    let doc =
        Document::parse(&xml_str).map_err(|e| XbergError::parsing(format!("Failed to parse chart XML: {}", e)))?;

    let title = chart_numbers::chosen_descendants(doc.root())
        .find(|n| n.tag_name().namespace() == Some(CHART_NAMESPACE) && n.tag_name().name() == "title")
        .map(|title_node| {
            chart_numbers::chosen_descendants(title_node)
                .filter(|n| n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE) && n.tag_name().name() == "t")
                .filter_map(|n| n.text())
                .collect::<Vec<_>>()
                .join("")
        })
        .filter(|s| !s.trim().is_empty());

    let mut values: Vec<String> = Vec::new();
    let mut blank_budget = chart_numbers::MAX_BLANK_POINTS;
    let mut unpositioned = None;
    for node in chart_numbers::chosen_descendants(doc.root()) {
        if chart_numbers::is_cache(node) {
            let was_positioned = unpositioned.is_none();
            let entries = chart_numbers::cache_entries(node, &mut blank_budget, &mut unpositioned);
            if was_positioned {
                unpositioned = unpositioned.map(|index| values.len() + index);
            }
            values.extend(entries);
        } else if node.has_tag_name((CHART_NAMESPACE, "v")) && !node.ancestors().any(chart_numbers::is_cache) {
            values.extend(chart_numbers::value_text(node, || {
                chart_numbers::is_numeric_value(node)
            }));
        }
    }

    let mut parts = Vec::new();
    if let Some(t) = title {
        parts.push(t);
    }
    // ~keep A gap that did not fit matters only if an entry with text follows it.
    let unpositioned = unpositioned.filter(|index| values[*index..].iter().any(|value| !value.is_empty()));
    if let Some(index) = unpositioned {
        values.insert(index, chart_numbers::UNPOSITIONED.to_string());
    }

    // ~keep Blank entries only keep positions; alone they are not chart text.
    if values.iter().any(|value| !value.is_empty()) {
        parts.push(values.join(", "));
    }

    let text = (!parts.is_empty()).then(|| parts.join("\n"));
    Ok((text, unpositioned.is_some()))
}

/// Parse the text content of a SmartArt/diagram data part (e.g.
/// `ppt/diagrams/data1.xml`). Every diagram node's text lives in a
/// `<dgm:t>` element containing a normal DrawingML paragraph/run body, so
/// collecting all `a:t` descendants recovers every node's text.
/// Returns `Ok(None)` when the diagram carries no recoverable text.
pub(super) fn parse_diagram_text(xml_data: &[u8]) -> Result<Option<String>> {
    let xml_str = utf8_validation::from_utf8(xml_data)
        .map_err(|e| XbergError::parsing(format!("Invalid UTF-8 in diagram XML: {}", e)))?;
    let xml_str = normalize_strict_namespaces(xml_str);
    let doc =
        Document::parse(&xml_str).map_err(|e| XbergError::parsing(format!("Failed to parse diagram XML: {}", e)))?;

    let texts: Vec<String> = doc
        .descendants()
        .filter(|n| n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE) && n.tag_name().name() == "t")
        .filter_map(|n| n.text())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    if texts.is_empty() {
        Ok(None)
    } else {
        Ok(Some(texts.join("\n")))
    }
}

fn parse_table(tbl_node: &Node) -> Result<TableElement> {
    let mut rows = Vec::new();
    let first_row_is_header = tbl_node
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == "tblPr" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
        })
        .and_then(|tbl_pr| tbl_pr.attribute("firstRow"))
        .is_some_and(|value| matches!(value, "1" | "true"));

    for tr_node in tbl_node.children().filter(|n| {
        n.is_element() && n.tag_name().name() == "tr" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        let row = parse_table_row(&tr_node)?;
        rows.push(row);
    }

    Ok(TableElement {
        rows,
        first_row_is_header,
    })
}

fn parse_table_row(tr_node: &Node) -> Result<TableRow> {
    let mut cells = Vec::new();

    for tc_node in tr_node.children().filter(|n| {
        n.is_element() && n.tag_name().name() == "tc" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        let cell = parse_table_cell(&tc_node)?;
        cells.push(cell);
    }

    Ok(TableRow { cells })
}

fn parse_table_cell(tc_node: &Node) -> Result<TableCell> {
    let mut runs = Vec::new();

    if let Some(tx_body_node) = tc_node.children().find(|n| {
        n.is_element() && n.tag_name().name() == "txBody" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        for p_node in tx_body_node.children().filter(|n| {
            n.is_element() && n.tag_name().name() == "p" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
        }) {
            let mut paragraph_runs = parse_paragraph(&p_node, false)?;
            // A cell renders on one line, so its paragraphs are separated by a space.
            if !runs.is_empty() && !paragraph_runs.is_empty() {
                runs.push(Run {
                    text: " ".to_string(),
                    ..line_break_run()
                });
            }
            runs.append(&mut paragraph_runs);
        }
    }

    Ok(TableCell { runs })
}

fn parse_pic(pic_node: &Node) -> Result<ImageReference> {
    let blip_node = pic_node
        .descendants()
        .find(|n| {
            n.is_element() && n.tag_name().name() == "blip" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
        })
        .ok_or_else(|| XbergError::parsing("Image blip not found".to_string()))?;

    let embed_attr = blip_node
        .attribute((RELATIONSHIPS_NAMESPACE, "embed"))
        .ok_or_else(|| XbergError::parsing("Image embed attribute not found".to_string()))?;

    let description = pic_node
        .descendants()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "cNvPr"
                && n.tag_name().namespace() == Some(PRESENTATIONML_NAMESPACE)
        })
        .or_else(|| {
            pic_node.descendants().find(|n| {
                n.is_element()
                    && n.tag_name().name() == "cNvPr"
                    && n.parent().is_some_and(|p| p.tag_name().name() == "nvPicPr")
            })
        })
        .and_then(|cnv| cnv.attribute("descr"))
        .filter(|d| !d.is_empty())
        .map(|d| d.to_string());

    let image_ref = ImageReference {
        id: embed_attr.to_string(),
        target: String::new(),
        description,
    };

    Ok(image_ref)
}

fn parse_list(tx_body_node: &Node) -> Result<ListElement> {
    let mut items = Vec::new();

    for p_node in tx_body_node.children().filter(|n| {
        n.is_element() && n.tag_name().name() == "p" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        let (level, is_ordered, has_bullet) = parse_list_properties(&p_node)?;

        let runs = parse_paragraph(&p_node, true)?;

        items.push(ListItem {
            level,
            is_ordered,
            runs,
            has_bullet,
        });
    }

    Ok(ListElement { items })
}

/// Maximum PowerPoint list nesting level (`<a:pPr lvl="…">`) honoured for indentation.
///
/// PowerPoint's own list UI caps nesting at 9 levels (`lvl` 0-8), mirroring the
/// `w:ilvl` ceiling DOCX enforces for the same reason
/// (`extraction::docx::parser::MAX_LIST_NESTING_LEVEL`). `lvl` is document-controlled
/// text parsed with no upper bound: without this clamp, a crafted `lvl="4294967294"`
/// turns `ContentBuilder::add_list_item`'s per-level `"  "` indent loop
/// (`content_builder.rs`) into ~4.29 billion pushes -- several GB of string growth --
/// instead of a bounded few.
const MAX_LIST_NESTING_LEVEL: u32 = 8;

/// Returns (level, is_ordered, has_bullet).
fn parse_list_properties(p_node: &Node) -> Result<(u32, bool, bool)> {
    let mut level = 1;
    let mut is_ordered = false;
    let mut has_bullet = false;

    if let Some(p_pr_node) = p_node.children().find(|n| {
        n.is_element() && n.tag_name().name() == "pPr" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        if let Some(lvl_attr) = p_pr_node.attribute("lvl") {
            let raw_level = lvl_attr.parse::<u32>().unwrap_or(0);
            level = raw_level.min(MAX_LIST_NESTING_LEVEL) + 1;
        }

        is_ordered = p_pr_node.children().any(|n| {
            n.is_element()
                && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
                && n.tag_name().name() == "buAutoNum"
        });

        let has_bu_none = p_pr_node.children().any(|n| {
            n.is_element() && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE) && n.tag_name().name() == "buNone"
        });
        has_bullet = !has_bu_none
            && (is_ordered
                || p_pr_node.children().any(|n| {
                    n.is_element()
                        && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
                        && n.tag_name().name() == "buChar"
                })
                || p_pr_node.attribute("lvl").is_some());
    }

    Ok((level, is_ordered, has_bullet))
}

/// Parse a paragraph's inline content into a flat run list, in document order.
///
/// Handles the run types PowerPoint emits as direct `a:p` children:
/// - `a:r` — a normal formatted text run.
/// - `a:fld` — a field run (slide number, date/time); PowerPoint caches the
///   rendered text in a nested `a:t`, so the field is read like a run (#90).
/// - `a:br` — an explicit in-paragraph line break, emitted as a `"\n"` run (#90).
/// - `mc:AlternateContent` — an extension wrapper; `mc:Choice` commonly carries
///   OMML math (`a14:m/m:oMath(Para)`) with `mc:Fallback` holding a plain-text
///   or image substitute for older readers (#47, #79).
/// - `m:oMathPara` / `m:oMath` — math written straight into the paragraph, with
///   no compatibility wrapper. DOCX paragraphs accept the same two shapes.
/// - `a14:m` — the Office 2010 wrapper PowerPoint writes around OMML when the
///   paragraph holds only math, with no `mc:AlternateContent` around it.
///
/// `add_new_line` mirrors the pre-existing behavior of appending a trailing
/// `"\n"` after the paragraph's last run (matching a `<a:p>` boundary).
fn parse_paragraph(p_node: &Node, add_new_line: bool) -> Result<Vec<Run>> {
    let mut runs: Vec<Run> = Vec::new();

    for child in p_node.children().filter(|n| n.is_element()) {
        let ns = child.tag_name().namespace();
        let name = child.tag_name().name();

        if ns == Some(DRAWINGML_NAMESPACE) && name == "r" {
            runs.push(parse_run(&child)?);
        } else if ns == Some(DRAWINGML_NAMESPACE) && name == "br" {
            runs.push(line_break_run());
        } else if ns == Some(DRAWINGML_NAMESPACE) && name == "fld" {
            runs.push(parse_field(&child));
        } else if ns == Some(MARKUP_COMPATIBILITY_NAMESPACE) && name == "AlternateContent" {
            runs.extend(parse_alternate_content_runs(&child));
        } else if (ns == Some(MATH_NAMESPACE) && (name == "oMathPara" || name == "oMath")
            || ns == Some(DRAWING_2010_NAMESPACE) && name == "m")
            && let Some(math_run) = omml_node_to_run(&child)
        {
            runs.push(math_run);
        }
    }

    if add_new_line {
        match runs.last_mut() {
            Some(last) if last.math_latex.is_none() => last.text.push('\n'),
            Some(_) => runs.push(line_break_run()),
            None => {}
        }
    }

    Ok(runs)
}

fn line_break_run() -> Run {
    Run {
        text: "\n".to_string(),
        formatting: Formatting::default(),
        hyperlink_id: None,
        math_latex: None,
    }
}

/// Parse an `a:fld` field run (slide number, date/time, etc.).
///
/// PowerPoint always caches the rendered field value in a nested `a:t`, so a
/// field is read exactly like a run: formatting from `a:rPr`, text from `a:t`.
fn parse_field(fld_node: &Node) -> Run {
    let mut formatting = Formatting::default();

    if let Some(r_pr_node) = fld_node.children().find(|n| {
        n.is_element() && n.tag_name().name() == "rPr" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        apply_run_properties(&r_pr_node, &mut formatting);
    }

    let text = fld_node
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "t" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE))
        .and_then(|t| t.text())
        .unwrap_or("")
        .to_string();

    Run {
        text,
        formatting,
        hyperlink_id: None,
        math_latex: None,
    }
}

/// Resolve an `mc:AlternateContent` run-level wrapper found inside a paragraph.
///
/// Prefers `mc:Choice` (where OMML math lives), falling back to `mc:Fallback`
/// runs when the choice carries no recognized content.
fn parse_alternate_content_runs(node: &Node) -> Vec<Run> {
    let choice = node.children().find(|n| {
        n.is_element()
            && n.tag_name().namespace() == Some(MARKUP_COMPATIBILITY_NAMESPACE)
            && n.tag_name().name() == "Choice"
    });
    let fallback = node.children().find(|n| {
        n.is_element()
            && n.tag_name().namespace() == Some(MARKUP_COMPATIBILITY_NAMESPACE)
            && n.tag_name().name() == "Fallback"
    });

    if let Some(choice_node) = choice {
        if let Some(math_run) = omml_node_to_run(&choice_node) {
            return vec![math_run];
        }
        let runs = collect_runs_from_descendants(&choice_node);
        if !runs.is_empty() {
            return runs;
        }
    }

    if let Some(fallback_node) = fallback {
        return collect_runs_from_descendants(&fallback_node);
    }

    Vec::new()
}

/// Collect `a:r`/`a:br`/`a:fld` runs from anywhere within `container`, used
/// for `mc:Choice`/`mc:Fallback` bodies whose structure varies by extension.
fn collect_runs_from_descendants(container: &Node) -> Vec<Run> {
    let mut out = Vec::new();
    for n in container.descendants() {
        if !n.is_element() {
            continue;
        }
        let ns = n.tag_name().namespace();
        let name = n.tag_name().name();
        if ns == Some(DRAWINGML_NAMESPACE) && name == "r" {
            if let Ok(run) = parse_run(&n) {
                out.push(run);
            }
        } else if ns == Some(DRAWINGML_NAMESPACE) && name == "br" {
            out.push(line_break_run());
        } else if ns == Some(DRAWINGML_NAMESPACE) && name == "fld" {
            out.push(parse_field(&n));
        }
    }
    out
}

/// Apply `a:rPr` run-property attributes and `a:hlinkClick` to `formatting`,
/// returning the resolved hyperlink relationship ID if present.
fn apply_run_properties(r_pr_node: &Node, formatting: &mut Formatting) -> Option<String> {
    if let Some(b_attr) = r_pr_node.attribute("b") {
        formatting.bold = b_attr == "1" || b_attr.eq_ignore_ascii_case("true");
    }
    if let Some(i_attr) = r_pr_node.attribute("i") {
        formatting.italic = i_attr == "1" || i_attr.eq_ignore_ascii_case("true");
    }
    if let Some(u_attr) = r_pr_node.attribute("u") {
        formatting.underlined = u_attr != "none";
    }
    if let Some(strike_attr) = r_pr_node.attribute("strike") {
        formatting.strikethrough = matches!(strike_attr, "sngStrike" | "dblStrike");
    }

    r_pr_node
        .children()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "hlinkClick"
                && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
        })
        .and_then(|hlink_node| {
            hlink_node
                .attribute((RELATIONSHIPS_NAMESPACE, "id"))
                .map(|s| s.to_string())
        })
}

fn parse_run(r_node: &Node) -> Result<Run> {
    let mut text = String::new();
    let mut formatting = Formatting::default();
    let mut hyperlink_id = None;

    if let Some(r_pr_node) = r_node.children().find(|n| {
        n.is_element() && n.tag_name().name() == "rPr" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE)
    }) {
        hyperlink_id = apply_run_properties(&r_pr_node, &mut formatting);
    }

    if let Some(t_node) = r_node
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "t" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE))
        && let Some(t) = t_node.text()
    {
        text.push_str(t);
    }
    Ok(Run {
        text,
        formatting,
        hyperlink_id,
        math_latex: None,
    })
}

/// Read a shape's offset and size from its transform. A shape, picture or group carries
/// it as `a:xfrm` in its properties; a graphic frame (a table, chart or SmartArt diagram)
/// carries it as its own `p:xfrm`, with the same `a:off`/`a:ext` children.
pub(super) fn extract_position(node: &Node) -> ElementPosition {
    let default = ElementPosition::default();

    node.descendants()
        .find(|n| {
            n.tag_name().name() == "xfrm"
                && matches!(
                    n.tag_name().namespace(),
                    Some(DRAWINGML_NAMESPACE) | Some(PRESENTATIONML_NAMESPACE)
                )
        })
        .and_then(|xfrm| {
            let x = xfrm
                .children()
                .find(|n| n.tag_name().name() == "off" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE))
                .and_then(|off| off.attribute("x")?.parse::<i64>().ok())?;

            let y = xfrm
                .children()
                .find(|n| n.tag_name().name() == "off" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE))
                .and_then(|off| off.attribute("y")?.parse::<i64>().ok())?;

            let (cx, cy) = xfrm
                .children()
                .find(|n| n.tag_name().name() == "ext" && n.tag_name().namespace() == Some(DRAWINGML_NAMESPACE))
                .map(|ext| {
                    let cx = ext.attribute("cx").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                    let cy = ext.attribute("cy").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                    (cx, cy)
                })
                .unwrap_or((0, 0));

            Some(ElementPosition { x, y, cx, cy })
        })
        .unwrap_or(default)
}

/// Parsed relationships from a slide rels file.
pub(super) struct SlideRels {
    pub(super) notes_target: Option<String>,
    pub(super) images: Vec<ImageReference>,
    pub(super) hyperlinks: Vec<super::elements::HyperlinkReference>,
    /// Every relationship ID in the rels file mapped to its target, regardless
    /// of relationship type. Used to resolve chart/SmartArt `graphicData`
    /// references, which are neither images nor hyperlinks.
    pub(super) targets: AHashMap<String, String>,
    /// The comment parts this slide links, in relationship order.
    pub(super) comment_parts: Vec<CommentRelationship>,
}

/// One comment part a slide links.
pub(super) struct CommentRelationship {
    pub(super) target: String,
    /// A threaded ("modern") comment part, as opposed to a `p:cmLst` one.
    pub(super) modern: bool,
}

const MODERN_COMMENT_RELATIONSHIP: &str = "http://schemas.microsoft.com/office/2018/10/relationships/comments";

pub(super) fn parse_slide_rels(rels_data: &[u8]) -> Result<SlideRels> {
    let mut images = Vec::new();
    let mut hyperlinks = Vec::new();
    let mut targets = AHashMap::new();
    let mut notes_target = None;
    let mut comment_parts = Vec::new();

    for rel in parse_part_relationships(rels_data)? {
        if rel.id.is_empty() || rel.rel_type.is_empty() || rel.target.is_empty() {
            continue;
        }
        targets.insert(rel.id.clone(), rel.target.clone());
        if matches!(
            rel.rel_type.as_str(),
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide"
                | "http://purl.oclc.org/ooxml/officeDocument/relationships/notesSlide"
        ) && !rel.external
        {
            notes_target = Some(rel.target.clone());
        }
        if rel.rel_type.ends_with("/comments") && !rel.external {
            comment_parts.push(CommentRelationship {
                target: rel.target.clone(),
                modern: rel.rel_type == MODERN_COMMENT_RELATIONSHIP,
            });
        }

        if rel.rel_type.contains("image") {
            images.push(ImageReference {
                id: rel.id,
                target: rel.target,
                description: None,
            });
        } else if rel.rel_type.contains("hyperlink") {
            hyperlinks.push(super::elements::HyperlinkReference {
                id: rel.id,
                url: rel.target,
            });
        }
    }

    Ok(SlideRels {
        notes_target,
        images,
        hyperlinks,
        targets,
        comment_parts,
    })
}

/// The targets of the relationships of one part that stay inside the package.
pub(super) fn parse_internal_targets(rels_data: &[u8]) -> Result<Vec<String>> {
    Ok(parse_part_relationships(rels_data)?
        .into_iter()
        .filter(|relationship| !relationship.external && !relationship.target.is_empty())
        .map(|relationship| relationship.target)
        .collect())
}

/// The relationships of one part. A part that is not well-formed is rejected as a whole.
fn parse_part_relationships(rels_data: &[u8]) -> Result<Vec<Relationship>> {
    let xml_str = utf8_validation::from_utf8(rels_data)
        .map_err(|e| XbergError::parsing(format!("Invalid UTF-8 in rels XML: {}", e)))?;

    let parsed = parse_relationships(xml_str);
    if let Some(error) = parsed.error {
        return Err(XbergError::parsing(format!("Failed to parse rels XML: {}", error)));
    }
    if !xml_str.trim_start_matches('\u{feff}').trim_start().starts_with('<') {
        return Err(XbergError::parsing(
            "Failed to parse rels XML: no root element".to_string(),
        ));
    }
    Ok(parsed.entries)
}

/// Slide parts listed in `ppt/_rels/presentation.xml.rels`, as `(relationship id, part path)`.
pub(super) fn parse_presentation_slide_rels(rels_data: &[u8]) -> Result<Vec<(String, String)>> {
    let slides = parse_part_relationships(rels_data)?
        .into_iter()
        .filter(|rel| rel.rel_type.contains("slide") && !rel.rel_type.contains("slideMaster") && !rel.target.is_empty())
        .map(|rel| {
            let normalized_target = rel.target.strip_prefix('/').unwrap_or(&rel.target);
            let path = if normalized_target.starts_with("ppt/") {
                normalized_target.to_string()
            } else {
                format!("ppt/{}", normalized_target)
            };
            (rel.id, path)
        })
        .collect();
    Ok(slides)
}

/// One `<p:sldId>` of the presentation's slide list.
pub(super) struct ListedSlide {
    /// The slide id that section lists refer to.
    pub(super) id: Option<u32>,
    /// The `r:id` of the slide part's relationship; empty when the element has none.
    pub(super) rel_id: String,
}

/// The `<p:sldIdLst>` of `ppt/presentation.xml`, in the order PowerPoint shows the slides.
pub(super) fn parse_slide_id_list(presentation_data: &[u8]) -> Result<Vec<ListedSlide>> {
    let xml_str = utf8_validation::from_utf8(presentation_data)
        .map_err(|e| XbergError::parsing(format!("Invalid UTF-8 in presentation.xml: {}", e)))?;
    let xml_str = normalize_strict_namespaces(xml_str);
    let doc = Document::parse(&xml_str)
        .map_err(|e| XbergError::parsing(format!("Failed to parse presentation.xml: {}", e)))?;

    let Some(list) = doc
        .descendants()
        .find(|node| node.has_tag_name((PRESENTATIONML_NAMESPACE, "sldIdLst")))
    else {
        return Ok(Vec::new());
    };
    let slides = list
        .children()
        .filter(|node| node.has_tag_name((PRESENTATIONML_NAMESPACE, "sldId")))
        .map(|node| ListedSlide {
            id: node.attribute("id").and_then(|id| id.parse().ok()),
            rel_id: node
                .attribute((RELATIONSHIPS_NAMESPACE, "id"))
                .unwrap_or_default()
                .to_string(),
        })
        .collect();
    Ok(slides)
}

#[cfg(test)]
mod chart_number_tests;

#[cfg(test)]
mod nesting_depth_tests {
    use super::*;

    #[test]
    fn should_keep_the_text_of_shapes_past_the_nesting_depth() {
        let slide = format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree>{}<p:sp><p:txBody><a:p><a:r><a:t>one</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:txBody><a:p><a:r><a:t>tw</a:t></a:r><a:r><a:t>o</a:t></a:r></a:p></p:txBody></p:sp>{}</p:spTree></p:cSld></p:sld>"#,
            "<p:grpSp>".repeat(20_000),
            "</p:grpSp>".repeat(20_000),
        );

        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let parsed = parse_slide_xml(slide.as_bytes()).expect("slide parses");

                assert!(parsed.nesting_truncated);
                let text: String = parsed
                    .elements
                    .iter()
                    .filter_map(|element| match element {
                        SlideElement::Text(text, _) => Some(text.runs.iter().map(|run| run.text.as_str())),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                assert_eq!(text, "one\ntwo\n");
            })
            .expect("spawn")
            .join()
            .expect("parsing returns");
    }

    #[test]
    fn should_read_each_nested_paragraph_once_past_the_nesting_depth() {
        let paragraphs: String = (0..3_000)
            .map(|index| format!("<a:p><a:r><a:t>{index}</a:t></a:r>"))
            .collect();
        let slide = format!(
            r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree>{}<p:sp><p:txBody>{paragraphs}{}</p:txBody></p:sp>{}</p:spTree></p:cSld></p:sld>"#,
            "<p:grpSp>".repeat(MAX_SHAPE_NESTING + 1),
            "</a:p>".repeat(3_000),
            "</p:grpSp>".repeat(MAX_SHAPE_NESTING + 1),
        );

        let parsed = parse_slide_xml(slide.as_bytes()).expect("slide parses");

        let text: String = parsed
            .elements
            .iter()
            .filter_map(|element| match element {
                SlideElement::Text(text, _) => Some(text.runs.iter().map(|run| run.text.as_str())),
                _ => None,
            })
            .flatten()
            .collect();
        let expected: String = (0..3_000).map(|index| format!("{index}\n")).collect();
        assert_eq!(text, expected);
    }
}

#[cfg(test)]
mod relationship_tests {
    use super::*;

    #[test]
    fn slide_relationship_targets_are_unescaped() {
        let rels = parse_slide_rels(
            br#"<Relationships><Relationship Id="rId1" Type="t/hyperlink" Target="https://example.com/?a=1&amp;b=2" TargetMode="External"/></Relationships>"#,
        )
        .unwrap();

        assert_eq!(rels.hyperlinks.len(), 1);
        assert_eq!(rels.hyperlinks[0].url, "https://example.com/?a=1&b=2");
    }

    #[test]
    fn damaged_slide_relationships_are_rejected() {
        for xml in [
            &br#"<Relationships><Relationship Id="rId1" Type="t" Target="x"/>"#[..],
            b"not xml",
            b"\xff\xfe\x00",
        ] {
            assert!(parse_slide_rels(xml).is_err(), "{xml:?}");
        }
    }
}
