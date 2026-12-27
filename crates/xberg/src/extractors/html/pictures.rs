//! Which `<img>` of the source each image node of the conversion's structure stands for.
//!
//! The structure holds neither the link around a picture nor whether a table already writes it,
//! and its address does not name the `<img>`: the conversion drops the pictures of menus and
//! hidden blocks, takes addresses from lazy-loading attributes and `srcset`, and pictures share
//! addresses. So the page is converted once more with each `alt` replaced by a mark that holds
//! the position of its `<img>`, and the marks are read back from the image nodes and the table
//! cells of that structure. ~keep

use crate::core::config::OutputFormat;
use crate::extraction::html::{ConversionOptions, StructuredParts, convert_html_structured};
use html_to_markdown_rs::types::{DocumentStructure, NodeContent};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;

/// The address and title of a link.
type LinkTarget = (String, Option<String>);

/// The `<img>` behind one image node of the structure.
#[derive(Clone, Default)]
pub(super) struct SourcePicture {
    pub(super) link: Option<Rc<LinkTarget>>,
    /// A table of the structure writes this picture in one of its cells.
    pub(super) in_table: bool,
    src: Option<String>,
    alt: Option<String>,
}

/// [`SourcePicture`] by the index of its image node in the structure.
pub(super) type Pictures = HashMap<usize, SourcePicture>;

// Private-use characters, which no rule of the conversion rewrites.
const MARK_START: char = '\u{e000}';
const MARK_END: char = '\u{e001}';

/// The pictures of `structure`, which `options` and `output_format` converted `html` to.
pub(super) fn read_pictures(
    structure: &DocumentStructure,
    html: &str,
    options: Option<ConversionOptions>,
    output_format: OutputFormat,
) -> Pictures {
    let nodes: Vec<usize> = image_nodes(structure).map(|(index, _)| index).collect();
    if nodes.is_empty() {
        return Pictures::new();
    }
    let Some((marked_html, links, direct)) = mark_pictures(html) else {
        return Pictures::new();
    };
    let table_images: usize = structure
        .nodes
        .iter()
        .map(|node| match &node.content {
            NodeContent::Table { grid } => grid
                .cells
                .iter()
                .map(|cell| cell.content.matches("![").count())
                .sum::<usize>(),
            _ => 0,
        })
        .sum();
    let source_table_images = direct.iter().filter(|picture| picture.in_table).count();
    let aligned: Option<Vec<(usize, SourcePicture)>> =
        if direct.len() == nodes.len() && table_images == source_table_images {
            Some(nodes.iter().copied().zip(direct.iter().cloned()).collect())
        } else if direct.len() != nodes.len() {
            (|| {
                let mut cursor = 0usize;
                let mut matched = Vec::new();
                for (node, content) in structure.nodes.iter().enumerate() {
                    let NodeContent::Image { description, src, .. } = &content.content else {
                        continue;
                    };
                    let source = direct[cursor..].iter().position(|picture| {
                        picture.alt.as_deref() == description.as_deref()
                            && match (&picture.src, src) {
                                (Some(own), Some(expected)) => own == expected,
                                (None, None) => true,
                                _ => false,
                            }
                    })?;
                    let picture = direct[cursor + source].clone();
                    cursor += source + 1;
                    matched.push((node, picture));
                }
                (matched.len() == nodes.len()).then_some(matched)
            })()
        } else {
            None
        };
    if let Some(pairs) = aligned {
        return pairs.into_iter().collect();
    }
    // The page itself passed the size limit, and the marks must not push it over. ~keep
    let options = options.map(|mut options| {
        options.max_input_size = None;
        options
    });
    let parts = StructuredParts {
        tables: false,
        images: false,
    };
    match convert_html_structured(&marked_html, options, Some(output_format), parts) {
        Ok((_, _, _, Some(marked), _, _)) => pictures_by_node(structure, &marked, &links),
        Ok(_) => Pictures::new(),
        Err(error) => {
            tracing::debug!(error = %error, "picture pass failed; pictures keep no link");
            Pictures::new()
        }
    }
}

type MarkedPictures = (String, Vec<Option<Rc<LinkTarget>>>, Vec<SourcePicture>);

/// `html` with a mark as the `alt` of each `<img>`, the link around each picture in the order
/// of the marks, and the source picture details in the same DOM order. `None` when no picture
/// stands in a link or a table: the marks could tell nothing.
fn mark_pictures(html: &str) -> Option<MarkedPictures> {
    use html_to_markdown_rs::dom::Node;

    let dom = html_to_markdown_rs::dom::parse(html, html_to_markdown_rs::dom::ParserOptions::new()).ok()?;
    let parser = dom.parser();
    let mut marked = String::with_capacity(html.len());
    let mut copied = 0;
    let mut links = Vec::new();
    let mut direct = Vec::new();
    let mut needed = false;
    // The open link and the index of the first node after it, and the same end for tables.
    let mut link: Option<(usize, Rc<LinkTarget>)> = None;
    let mut table_end = 0;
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
        let end = || index + 1 + tag.children().all(parser).len();
        let name = tag.name().as_utf8_str();
        if name.eq_ignore_ascii_case("a") {
            link = attribute("href")
                .filter(|href| !href.is_empty())
                .map(|href| (end(), Rc::new((href, attribute("title")))));
        } else if name.eq_ignore_ascii_case("table") {
            table_end = table_end.max(end());
        } else if name.eq_ignore_ascii_case("img") {
            // Of two attributes with one name the first counts, so the mark goes before the rest. ~keep
            let after_name = tag.boundaries(parser).0 + "<img".len();
            marked.push_str(html.get(copied..after_name)?);
            write!(marked, " alt=\"{MARK_START}{}{MARK_END}\"", links.len()).ok()?;
            copied = after_name;
            needed |= link.is_some() || index < table_end;
            links.push(link.as_ref().map(|(_, target)| Rc::clone(target)));
            direct.push(SourcePicture {
                link: link.as_ref().map(|(_, target)| Rc::clone(target)),
                in_table: index < table_end,
                src: attribute("src")
                    .or_else(|| attribute("data-src"))
                    .or_else(|| attribute("data-lazy-src"))
                    .or_else(|| attribute("data-original")),
                alt: attribute("alt").filter(|alt| !alt.is_empty()),
            });
        }
    }
    marked.push_str(html.get(copied..)?);
    needed.then_some((marked, links, direct))
}

/// Each image node of `structure` with its description.
fn image_nodes(structure: &DocumentStructure) -> impl Iterator<Item = (usize, Option<&str>)> {
    structure
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| match &node.content {
            NodeContent::Image { description, .. } => Some((index, description.as_deref())),
            _ => None,
        })
}

/// The position held by the mark that `text` starts with.
fn marked_position(text: &str) -> Option<usize> {
    text.strip_prefix(MARK_START)?.split_once(MARK_END)?.0.parse().ok()
}

/// The pictures of `structure`, read from the structure of the `marked` page. The two hold the
/// same images in the same order; if their numbers differ, no picture is matched. ~keep
fn pictures_by_node(
    structure: &DocumentStructure,
    marked: &DocumentStructure,
    links: &[Option<Rc<LinkTarget>>],
) -> Pictures {
    if image_nodes(structure).count() != image_nodes(marked).count() {
        return Pictures::new();
    }
    // Only a mark written as a picture counts: a cell that holds the alt text alone, as in a
    // heading, leaves the picture to be written after the table. ~keep
    let in_tables: HashSet<usize> = marked
        .nodes
        .iter()
        .filter_map(|node| match &node.content {
            NodeContent::Table { grid } => Some(grid),
            _ => None,
        })
        .flat_map(|grid| &grid.cells)
        .flat_map(|cell| cell.content.split("![").skip(1))
        .filter_map(marked_position)
        .collect();
    image_nodes(structure)
        .zip(image_nodes(marked))
        .filter_map(|((node, _), (_, mark))| {
            let position = marked_position(mark?)?;
            let picture = SourcePicture {
                link: links.get(position)?.clone(),
                in_table: in_tables.contains(&position),
                ..Default::default()
            };
            Some((node, picture))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn structure(html: &str) -> DocumentStructure {
        let parts = StructuredParts {
            tables: false,
            images: false,
        };
        convert_html_structured(html, None, None, parts)
            .unwrap()
            .3
            .expect("the conversion builds a structure")
    }

    #[test]
    fn should_match_no_picture_when_the_two_structures_differ_in_pictures() {
        let page = r#"<p><a href="https://example.org/a"><img src="i.png" alt="one"/></a></p>"#;
        let (marked_html, links, _) = mark_pictures(page).expect("a linked picture is marked");
        let marked = structure(&marked_html);
        assert_eq!(pictures_by_node(&structure(page), &marked, &links).len(), 1);

        let two = format!(r#"{page}<p><img src="j.png" alt="two"/></p>"#);
        assert!(pictures_by_node(&structure(&two), &marked, &links).is_empty());
    }
}
