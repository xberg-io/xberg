//! PPTX slide comment extraction.
//!
//! A slide links its comment parts through its own relationships; part names say nothing
//! about the slide they belong to. Both comment formats produce
//! `DocumentRevision { kind: Comment }` entries: `p:cm` parts, with authors in
//! `ppt/commentAuthors.xml`, and threaded (`p188:cm`) parts, with authors in
//! `ppt/authors.xml`.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};

use crate::core::diagnostics::push_warning;
use crate::error::{Result, XbergError};
use crate::extraction::ooxml_constants::{DRAWINGML_NAMESPACE, PRESENTATIONML_NAMESPACE, normalize_strict_namespaces};
use crate::extraction::package::optional;
use crate::extractors::security::resolve_container_entry;
use crate::types::ProcessingWarning;
use crate::types::revisions::{DiffLine, DocumentRevision, RevisionAnchor, RevisionDelta, RevisionKind};

use super::container::PptxContainer;
use super::parser::{CommentRelationship, parse_slide_rels};

/// Namespace of threaded comment parts and of `ppt/authors.xml`.
const THREADED_COMMENT_NAMESPACE: &str = "http://schemas.microsoft.com/office/powerpoint/2018/8/main";

/// Extract all slide comments as `DocumentRevision` entries, anchored to the slide's
/// position in `slide_paths`.
///
/// Returns `None` when no slide links a comment part, and `Some(vec![])` when linked parts
/// hold no comments or cannot be read. A linked part or an author list that cannot be read
/// or parsed is surfaced as a `ProcessingWarning` (#238).
pub(super) fn extract_comments<R: Read + Seek>(
    container: &mut PptxContainer<R>,
    slide_paths: &[String],
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Option<Vec<DocumentRevision>>> {
    let authors = load_authors(container, "ppt/commentAuthors.xml", parse_comment_authors_xml, warnings)?;
    let threaded_authors = load_authors(container, "ppt/authors.xml", parse_threaded_authors_xml, warnings)?;
    let mut all_comments: Vec<DocumentRevision> = Vec::new();
    let mut any_part_linked = false;
    // A part linked more than once is read once, so the work stays bounded by the archive.
    let mut read_parts = HashSet::new();

    for (slide_index, slide_path) in slide_paths.iter().enumerate() {
        let links = match comment_links(container, slide_path) {
            Ok(links) => links,
            Err(error @ XbergError::Security { .. }) => return Err(error),
            Err(e) => {
                push_warning(
                    warnings,
                    "pptx",
                    format!(
                        "Could not read the relationships of slide {}: {}; comments were not extracted",
                        slide_index + 1,
                        e
                    ),
                );
                continue;
            }
        };
        let base = slide_path.rsplit_once('/').map_or("", |(directory, _)| directory);
        let mut unreadable = Vec::new();

        for link in links {
            any_part_linked = true;
            let part = match resolve_container_entry(base, &link.target) {
                Ok(part) => part,
                Err(e) => {
                    unreadable.push(format!("'{}': {}", link.target, e));
                    continue;
                }
            };
            if !read_parts.insert(part.clone()) {
                continue;
            }
            let xml_bytes = match container.read_file(&part) {
                Ok(bytes) => bytes,
                Err(error @ XbergError::Security { .. }) => return Err(error),
                Err(e) => {
                    unreadable.push(format!("'{part}': {e}"));
                    continue;
                }
            };
            let parsed = if link.modern {
                parse_threaded_comment_xml(&xml_bytes, slide_index, &threaded_authors)
            } else {
                parse_comment_xml(&xml_bytes, slide_index, &authors)
            };
            match parsed {
                Ok(revisions) => all_comments.extend(revisions),
                Err(e) => push_warning(
                    warnings,
                    "pptx",
                    format!(
                        "Could not parse comments for slide {} ('{}'): {}; comments were not extracted",
                        slide_index + 1,
                        part,
                        e
                    ),
                ),
            }
        }

        // One warning per slide: a slide may link any number of missing parts.
        if let Some(first) = unreadable.first() {
            push_warning(
                warnings,
                "pptx",
                format!(
                    "Could not read {} comment parts of slide {} (first {}); comments were not extracted",
                    unreadable.len(),
                    slide_index + 1,
                    first
                ),
            );
        }
    }

    Ok(any_part_linked.then_some(all_comments))
}

fn comment_links<R: Read + Seek>(
    container: &mut PptxContainer<R>,
    slide_path: &str,
) -> Result<Vec<CommentRelationship>> {
    let rels_path = container.get_slide_rels_path(slide_path);
    if !container.package.contains(&rels_path) {
        return Ok(Vec::new());
    }
    let rels_data = container.read_file(&rels_path)?;
    Ok(parse_slide_rels(&rels_data)?.comment_parts)
}

/// Load an author list as an `authorId → name` map.
///
/// Returns an empty map when the part is absent. A part that exists but
/// fails to parse is surfaced as a `ProcessingWarning`, since comments will
/// then be missing author attribution (#238).
fn load_authors<R: Read + Seek, K>(
    container: &mut PptxContainer<R>,
    path: &str,
    parse: fn(&[u8]) -> Result<HashMap<K, String>>,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<HashMap<K, String>> {
    let Some(xml_bytes) = optional(container.read_file(path))? else {
        return Ok(HashMap::new());
    };
    Ok(parse(&xml_bytes).unwrap_or_else(|e| {
        push_warning(
            warnings,
            "pptx",
            format!("Could not parse {path}: {e}; comment authors were not resolved"),
        );
        HashMap::new()
    }))
}

/// Parse `ppt/authors.xml` and return `authorId → name`.
fn parse_threaded_authors_xml(xml_bytes: &[u8]) -> Result<HashMap<String, String>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| XbergError::parsing(format!("invalid UTF-8 in authors.xml: {e}")))?;
    let xml_str = normalize_strict_namespaces(xml_str);
    let doc = roxmltree::Document::parse(&xml_str)
        .map_err(|e| XbergError::parsing(format!("failed to parse authors.xml: {e}")))?;

    Ok(doc
        .descendants()
        .filter(|node| node.has_tag_name((THREADED_COMMENT_NAMESPACE, "author")))
        .filter_map(|node| {
            let name = node.attribute("name").filter(|name| !name.is_empty())?;
            Some((node.attribute("id")?.to_string(), name.to_string()))
        })
        .collect())
}

/// Parse one threaded comment part. Each comment and each reply to it is its own revision,
/// replies following the comment they answer.
fn parse_threaded_comment_xml(
    xml_bytes: &[u8],
    slide_index: usize,
    authors: &HashMap<String, String>,
) -> Result<Vec<DocumentRevision>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| XbergError::parsing(format!("invalid UTF-8 in comment XML: {e}")))?;
    let xml_str = normalize_strict_namespaces(xml_str);
    let doc = roxmltree::Document::parse(&xml_str)
        .map_err(|e| XbergError::parsing(format!("failed to parse comment XML: {e}")))?;

    let mut revisions = Vec::new();
    for cm in doc
        .descendants()
        .filter(|node| node.has_tag_name((THREADED_COMMENT_NAMESPACE, "cm")))
    {
        let replies = cm
            .children()
            .filter(|node| node.has_tag_name((THREADED_COMMENT_NAMESPACE, "replyLst")))
            .flat_map(|list| list.children())
            .filter(|node| node.has_tag_name((THREADED_COMMENT_NAMESPACE, "reply")));

        for comment in std::iter::once(cm).chain(replies) {
            let revision_id = comment
                .attribute("id")
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("pptx-comment-slide-{}-{}", slide_index + 1, revisions.len()));
            revisions.push(DocumentRevision {
                revision_id,
                author: comment.attribute("authorId").and_then(|id| authors.get(id)).cloned(),
                timestamp: comment
                    .attribute("created")
                    .filter(|created| !created.is_empty())
                    .map(str::to_string),
                kind: RevisionKind::Comment,
                anchor: Some(RevisionAnchor::Slide { index: slide_index }),
                delta: RevisionDelta {
                    content: threaded_comment_lines(comment),
                    ..Default::default()
                },
            });
        }
    }
    Ok(revisions)
}

/// The non-empty paragraphs of a comment's own `p188:txBody`.
fn threaded_comment_lines(comment: roxmltree::Node) -> Vec<DiffLine> {
    comment
        .children()
        .filter(|node| node.has_tag_name((THREADED_COMMENT_NAMESPACE, "txBody")))
        .flat_map(|body| body.children())
        .filter(|node| node.has_tag_name((DRAWINGML_NAMESPACE, "p")))
        .filter_map(|paragraph| {
            let text: String = paragraph
                .descendants()
                .filter_map(|node| {
                    if node.has_tag_name((DRAWINGML_NAMESPACE, "t")) {
                        node.text()
                    } else if node.has_tag_name((DRAWINGML_NAMESPACE, "br")) {
                        Some(" ")
                    } else {
                        None
                    }
                })
                .collect();
            (!text.is_empty()).then_some(DiffLine::Context(text))
        })
        .collect()
}

/// Parse `ppt/commentAuthors.xml` and return `authorId → name`.
fn parse_comment_authors_xml(xml_bytes: &[u8]) -> crate::error::Result<HashMap<u32, String>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| crate::error::XbergError::parsing(format!("invalid UTF-8 in commentAuthors.xml: {e}")))?;
    let xml_str = crate::extraction::ooxml_constants::normalize_strict_namespaces(xml_str);

    let doc = roxmltree::Document::parse(&xml_str)
        .map_err(|e| crate::error::XbergError::parsing(format!("failed to parse commentAuthors.xml: {e}")))?;

    let mut map = HashMap::new();
    for node in doc.descendants() {
        if node.has_tag_name((PRESENTATIONML_NAMESPACE, "cmAuthor")) {
            let id = node
                .attribute("id")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(u32::MAX);
            if let Some(name) = node.attribute("name").filter(|s| !s.is_empty()) {
                map.insert(id, name.to_string());
            }
        }
    }
    Ok(map)
}

/// Parse one `ppt/comments/comment{N}.xml` file and return its comments as
/// `DocumentRevision` entries anchored to `slide_index` (0-based).
fn parse_comment_xml(
    xml_bytes: &[u8],
    slide_index: usize,
    author_map: &HashMap<u32, String>,
) -> crate::error::Result<Vec<DocumentRevision>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| crate::error::XbergError::parsing(format!("invalid UTF-8 in comment XML: {e}")))?;
    let xml_str = crate::extraction::ooxml_constants::normalize_strict_namespaces(xml_str);

    let doc = roxmltree::Document::parse(&xml_str)
        .map_err(|e| crate::error::XbergError::parsing(format!("failed to parse comment XML: {e}")))?;

    let mut revisions = Vec::new();
    let mut seq: usize = 0;

    for cm in doc.descendants() {
        if !cm.has_tag_name((PRESENTATIONML_NAMESPACE, "cm")) {
            continue;
        }

        let revision_id = cm
            .attribute("idx")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                let id = format!("pptx-comment-slide-{}-{}", slide_index + 1, seq);
                seq += 1;
                id
            });

        let author_id: Option<u32> = cm.attribute("authorId").and_then(|s| s.parse().ok());
        let author = author_id.and_then(|id| author_map.get(&id)).cloned();

        let timestamp = cm.attribute("dt").filter(|s| !s.is_empty()).map(str::to_string);

        let comment_text: String = cm
            .descendants()
            .filter(|n| n.has_tag_name((PRESENTATIONML_NAMESPACE, "text")))
            .filter_map(|n| n.text())
            .collect::<Vec<_>>()
            .join(" ");

        let delta = if comment_text.is_empty() {
            RevisionDelta::default()
        } else {
            RevisionDelta {
                content: vec![DiffLine::Context(comment_text)],
                ..Default::default()
            }
        };

        revisions.push(DocumentRevision {
            revision_id,
            author,
            timestamp,
            kind: RevisionKind::Comment,
            anchor: Some(RevisionAnchor::Slide { index: slide_index }),
            delta,
        });
    }

    Ok(revisions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_author_map(entries: &[(u32, &str)]) -> HashMap<u32, String> {
        entries.iter().map(|(id, name)| (*id, name.to_string())).collect()
    }

    /// Build minimal `ppt/commentAuthors.xml` bytes.
    fn make_authors_xml(authors: &[(u32, &str)]) -> Vec<u8> {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<p:cmAuthorLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">"#,
        );
        for (id, name) in authors {
            xml.push_str(&format!(
                r#"<p:cmAuthor id="{id}" name="{name}" initials="A" lastIdx="0" clrIdx="0"/>"#
            ));
        }
        xml.push_str("</p:cmAuthorLst>");
        xml.into_bytes()
    }

    /// Build a minimal `ppt/comments/comment{N}.xml` with the given comments.
    ///
    /// Each entry is `(idx, author_id, datetime, text)`.
    fn make_comment_xml(comments: &[(u32, u32, &str, &str)]) -> Vec<u8> {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">"#,
        );
        for (idx, author_id, dt, text) in comments {
            xml.push_str(&format!(
                r#"<p:cm authorId="{author_id}" dt="{dt}" idx="{idx}"><p:text>{text}</p:text></p:cm>"#
            ));
        }
        xml.push_str("</p:cmLst>");
        xml.into_bytes()
    }

    #[test]
    fn should_parse_comment_authors_xml() {
        let xml = make_authors_xml(&[(0, "Alice"), (1, "Bob")]);
        let map = parse_comment_authors_xml(&xml).expect("should parse");
        assert_eq!(map.get(&0).map(String::as_str), Some("Alice"));
        assert_eq!(map.get(&1).map(String::as_str), Some("Bob"));
    }

    #[test]
    fn should_parse_single_comment_with_known_author() {
        let author_map = make_author_map(&[(0, "Alice")]);
        let xml = make_comment_xml(&[(1, 0, "2024-03-15T10:30:00Z", "Please revise this slide")]);
        let revisions = parse_comment_xml(&xml, 0, &author_map).expect("should parse");

        assert_eq!(revisions.len(), 1);
        let rev = &revisions[0];
        assert_eq!(rev.revision_id, "1");
        assert_eq!(rev.author.as_deref(), Some("Alice"));
        assert_eq!(rev.timestamp.as_deref(), Some("2024-03-15T10:30:00Z"));
        assert!(matches!(rev.kind, RevisionKind::Comment));
        assert!(
            matches!(&rev.anchor, Some(RevisionAnchor::Slide { index: 0 })),
            "anchor should be Slide {{ index: 0 }} for the first slide"
        );
        assert_eq!(rev.delta.content.len(), 1);
        assert!(matches!(&rev.delta.content[0], DiffLine::Context(t) if t == "Please revise this slide"));
    }

    #[test]
    fn should_resolve_author_none_when_author_id_is_unmapped() {
        let author_map = make_author_map(&[(0, "Alice")]);
        let xml = make_comment_xml(&[(1, 99, "2024-03-15T10:30:00Z", "Orphan comment")]);
        let revisions = parse_comment_xml(&xml, 2, &author_map).expect("should parse");

        assert_eq!(revisions.len(), 1);
        assert!(
            revisions[0].author.is_none(),
            "author should be None when authorId is not in the map"
        );
        assert!(
            matches!(&revisions[0].anchor, Some(RevisionAnchor::Slide { index: 2 })),
            "slide anchor should match the provided slide index"
        );
    }

    #[test]
    fn should_parse_multiple_comments_preserving_document_order() {
        let author_map = make_author_map(&[(0, "Alice"), (1, "Bob")]);
        let xml = make_comment_xml(&[
            (1, 0, "2024-03-15T09:00:00Z", "First comment"),
            (2, 1, "2024-03-15T10:00:00Z", "Second comment"),
            (3, 0, "2024-03-15T11:00:00Z", "Third comment"),
        ]);
        let revisions = parse_comment_xml(&xml, 1, &author_map).expect("should parse");

        assert_eq!(revisions.len(), 3);
        assert_eq!(revisions[0].revision_id, "1");
        assert_eq!(revisions[0].author.as_deref(), Some("Alice"));
        assert_eq!(revisions[1].revision_id, "2");
        assert_eq!(revisions[1].author.as_deref(), Some("Bob"));
        assert_eq!(revisions[2].revision_id, "3");
        for rev in &revisions {
            assert!(matches!(&rev.anchor, Some(RevisionAnchor::Slide { index: 1 })));
        }
    }
}
