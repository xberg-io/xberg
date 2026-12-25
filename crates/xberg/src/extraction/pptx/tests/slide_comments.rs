use super::*;
use crate::types::DocumentRevision;
use crate::types::revisions::{DiffLine, RevisionAnchor};
use std::io::{Cursor, Write};
use zip::write::{SimpleFileOptions, ZipWriter};

const LEGACY_TYPE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
const THREADED_TYPE: &str = "http://schemas.microsoft.com/office/2018/10/relationships/comments";

/// Append `parts` to a three-slide deck listed in file-number order.
fn three_slides_with(parts: &[(&str, &str)]) -> Vec<u8> {
    let bytes = create_pptx_with_sections_and_notes(&[("Slide 1", None), ("Slide 2", None), ("Slide 3", None)], &[]);
    let mut zip = ZipWriter::new_append(Cursor::new(bytes)).unwrap();
    for (path, xml) in parts {
        zip.start_file(*path, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn slide_rels(rel_type: &str, target: &str) -> String {
    format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel_type}" Target="{target}"/></Relationships>"#
    )
}

fn legacy_comments(text: &str) -> String {
    format!(
        r#"<p:cmLst xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cm authorId="0" idx="1"><p:text>{text}</p:text></p:cm></p:cmLst>"#
    )
}

fn extracted(bytes: &[u8]) -> (Option<Vec<DocumentRevision>>, Vec<String>) {
    let mut warnings = Vec::new();
    let options = PptxExtractionOptions {
        extract_images: false,
        ..Default::default()
    };
    let result = extract_pptx_from_bytes(bytes, &options, &mut warnings).unwrap();
    let warnings = warnings
        .iter()
        .map(|warning| warning.message.to_string())
        .filter(|message| message.contains("comment"))
        .collect();
    (result.revisions, warnings)
}

fn anchor_index(revision: &DocumentRevision) -> Option<usize> {
    match revision.anchor {
        Some(RevisionAnchor::Slide { index }) => Some(index),
        _ => None,
    }
}

fn lines(revision: &DocumentRevision) -> Vec<&str> {
    revision
        .delta
        .content
        .iter()
        .filter_map(|line| match line {
            DiffLine::Context(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_comment_belongs_to_the_slide_that_links_it_not_to_its_part_number() {
    let rels = slide_rels(LEGACY_TYPE, "../comments/comment1.xml");
    let comments = legacy_comments("On the third slide");
    let bytes = three_slides_with(&[
        ("ppt/slides/_rels/slide3.xml.rels", &rels),
        ("ppt/comments/comment1.xml", &comments),
    ]);

    let (revisions, warnings) = extracted(&bytes);
    let revisions = revisions.expect("a slide links a comment part");

    assert_eq!(revisions.len(), 1);
    assert_eq!(anchor_index(&revisions[0]), Some(2));
    assert_eq!(lines(&revisions[0]), vec!["On the third slide"]);
    assert_eq!(warnings, Vec::<String>::new());
}

#[test]
fn a_comment_anchor_is_the_position_in_the_slide_list() {
    let presentation = r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst><p:sldId id="257" r:id="rId2"/><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>"#;
    let presentation_rels = r#"<Relationships><Relationship Id="rId1" Type="t/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="t/slide" Target="slides/slide2.xml"/></Relationships>"#;
    let slide = r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#;
    let rels = slide_rels(LEGACY_TYPE, "../comments/comment1.xml");
    let comments = legacy_comments("On the first part");

    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, xml) in [
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", presentation_rels),
        ("ppt/slides/slide1.xml", slide),
        ("ppt/slides/slide2.xml", slide),
        ("ppt/slides/_rels/slide1.xml.rels", rels.as_str()),
        ("ppt/comments/comment1.xml", comments.as_str()),
    ] {
        zip.start_file(path, SimpleFileOptions::default()).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();

    let revisions = extracted(&bytes).0.expect("a slide links a comment part");

    assert_eq!(revisions.len(), 1);
    assert_eq!(anchor_index(&revisions[0]), Some(1));
}

#[test]
fn a_threaded_comment_and_its_reply_are_separate_revisions() {
    let rels = slide_rels(THREADED_TYPE, "../comments/modernComment_100_0.xml");
    let comments = r#"<p188:cmLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main"><p188:cm id="{C1}" authorId="{A1}" created="2024-03-15T10:30:00.000"><p188:replyLst><p188:reply id="{R1}" authorId="{A2}" created="2024-03-16T08:00:00.000"><p188:txBody><a:bodyPr/><a:p><a:r><a:t>Done</a:t></a:r></a:p></p188:txBody></p188:reply></p188:replyLst><p188:txBody><a:bodyPr/><a:p><a:r><a:t>Please </a:t></a:r><a:r><a:t>revise</a:t></a:r></a:p><a:p><a:r><a:t>Second paragraph</a:t></a:r></a:p></p188:txBody></p188:cm></p188:cmLst>"#;
    let authors = r#"<p188:authorLst xmlns:p188="http://schemas.microsoft.com/office/powerpoint/2018/8/main"><p188:author id="{A1}" name="Alice"/><p188:author id="{A2}" name="Bob"/></p188:authorLst>"#;
    let bytes = three_slides_with(&[
        ("ppt/slides/_rels/slide2.xml.rels", &rels),
        ("ppt/comments/modernComment_100_0.xml", comments),
        ("ppt/authors.xml", authors),
    ]);

    let (revisions, warnings) = extracted(&bytes);
    let revisions = revisions.expect("a slide links a comment part");

    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0].revision_id, "{C1}");
    assert_eq!(revisions[0].author.as_deref(), Some("Alice"));
    assert_eq!(revisions[0].timestamp.as_deref(), Some("2024-03-15T10:30:00.000"));
    assert_eq!(lines(&revisions[0]), vec!["Please revise", "Second paragraph"]);
    assert_eq!(revisions[1].revision_id, "{R1}");
    assert_eq!(revisions[1].author.as_deref(), Some("Bob"));
    assert_eq!(lines(&revisions[1]), vec!["Done"]);
    assert_eq!(anchor_index(&revisions[1]), Some(1));
    assert_eq!(warnings, Vec::<String>::new());
}

#[test]
fn a_linked_comment_part_that_is_missing_is_reported() {
    let rels = slide_rels(LEGACY_TYPE, "../comments/comment7.xml");
    let bytes = three_slides_with(&[("ppt/slides/_rels/slide1.xml.rels", &rels)]);

    let (revisions, warnings) = extracted(&bytes);

    assert_eq!(revisions.map(|revisions| revisions.len()), Some(0));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("Could not read 1 comment parts of slide 1 (first 'ppt/comments/comment7.xml': "),
        "{warnings:?}"
    );
}

#[test]
fn an_unlinked_comment_part_is_not_read() {
    let comments = legacy_comments("Orphan");
    let bytes = three_slides_with(&[("ppt/comments/comment1.xml", &comments)]);

    assert!(extracted(&bytes).0.is_none());
}
