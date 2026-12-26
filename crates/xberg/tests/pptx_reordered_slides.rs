#![cfg(feature = "office")]

use std::io::{Cursor, Write};

use xberg::{ExtractInput, ExtractionConfig, extract};

const MIME: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

fn slide(text: &str) -> String {
    format!(
        r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    )
}

const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#;

fn presentation(body: &str) -> String {
    format!(
        r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">{body}</p:presentation>"#
    )
}

fn slide_list(order: &[&str]) -> String {
    let ids: String = order
        .iter()
        .enumerate()
        .map(|(i, rel)| format!(r#"<p:sldId id="{}" r:id="{rel}"/>"#, 256 + i))
        .collect();
    format!("<p:sldIdLst>{ids}</p:sldIdLst>")
}

/// Two slides whose parts are numbered slide1 and slide2, with the given `ppt/presentation.xml`.
fn deck_with(presentation_xml: Option<&str>) -> Vec<u8> {
    let first = slide("First slide part");
    let second = slide("Second slide part");
    let mut parts = vec![
        ("ppt/_rels/presentation.xml.rels", RELS),
        ("ppt/slides/slide1.xml", first.as_str()),
        ("ppt/slides/slide2.xml", second.as_str()),
    ];
    if let Some(xml) = presentation_xml {
        parts.push(("ppt/presentation.xml", xml));
    }

    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in parts {
        archive.start_file(name, options).unwrap();
        archive.write_all(text.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

/// [`deck_with`] a slide list naming the relationship ids in `order`.
fn deck(order: &[&str]) -> Vec<u8> {
    deck_with(Some(&presentation(&slide_list(order))))
}

/// The extracted text and the warnings about slides.
async fn text_and_warnings(bytes: Vec<u8>) -> (String, Vec<String>) {
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let result = extract(ExtractInput::from_bytes(bytes, MIME, None), &config)
        .await
        .unwrap();
    let text = result.results.iter().map(|r| r.content.clone()).collect();
    let warnings = result
        .results
        .iter()
        .flat_map(|r| &r.processing_warnings)
        .filter(|w| w.source == "pptx" && w.message.contains("slide"))
        .map(|w| w.message.to_string())
        .collect();
    (text, warnings)
}

#[tokio::test]
async fn slides_follow_the_order_in_presentation_xml() {
    let (out, warnings) = text_and_warnings(deck(&["rId2", "rId1"])).await;
    let second = out.find("Second slide part").expect("second part missing");
    let first = out.find("First slide part").expect("first part missing");
    assert!(second < first, "slides came out in part order:\n{out}");
    assert_eq!(warnings, Vec::<String>::new());
}

#[tokio::test]
async fn slides_keep_part_order_when_the_list_matches_it() {
    let (out, warnings) = text_and_warnings(deck(&["rId1", "rId2"])).await;
    let first = out.find("First slide part").expect("first part missing");
    let second = out.find("Second slide part").expect("second part missing");
    assert!(first < second, "{out}");
    assert_eq!(warnings, Vec::<String>::new());
}

#[tokio::test]
async fn an_unlisted_slide_part_is_dropped_with_a_warning() {
    let (out, warnings) = text_and_warnings(deck(&["rId2"])).await;
    assert!(out.contains("Second slide part"), "{out}");
    assert!(!out.contains("First slide part"), "{out}");
    assert_eq!(
        warnings,
        vec!["1 slide parts are not in the presentation's slide list and were not extracted: ppt/slides/slide1.xml"]
    );
}

#[tokio::test]
async fn an_unknown_relationship_id_is_skipped_with_a_warning() {
    let (out, warnings) = text_and_warnings(deck(&["rId9", "rId2", "rId1"])).await;
    let second = out.find("Second slide part").expect("second part missing");
    let first = out.find("First slide part").expect("first part missing");
    assert!(second < first, "{out}");
    assert_eq!(
        warnings,
        vec!["1 slide list entries in ppt/presentation.xml name no slide relationship and were skipped"]
    );
}

#[tokio::test]
async fn a_slide_listed_twice_is_extracted_once() {
    let (out, warnings) = text_and_warnings(deck(&["rId2", "rId1", "rId2"])).await;
    assert_eq!(out.matches("Second slide part").count(), 1, "{out}");
    assert_eq!(out.matches("First slide part").count(), 1, "{out}");
    assert_eq!(warnings, Vec::<String>::new());
}

#[tokio::test]
async fn a_deck_without_a_slide_list_keeps_file_number_order() {
    let no_list = presentation("");
    let empty_list = presentation("<p:sldIdLst/>");
    for presentation_xml in [None, Some(no_list.as_str()), Some(empty_list.as_str())] {
        let (out, warnings) = text_and_warnings(deck_with(presentation_xml)).await;
        let first = out.find("First slide part").expect("first part missing");
        let second = out.find("Second slide part").expect("second part missing");
        assert!(first < second, "{presentation_xml:?}: {out}");
        assert_eq!(
            warnings,
            vec!["ppt/presentation.xml has no readable slide list; slides were ordered by file number"],
            "{presentation_xml:?}"
        );
    }
}
