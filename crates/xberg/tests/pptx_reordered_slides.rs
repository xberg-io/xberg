#![cfg(feature = "office")]

use std::io::{Cursor, Write};

use xberg::{ExtractInput, ExtractionConfig, extract};

const MIME: &str = "application/vnd.openxmlformats-officedocument.presentationml.presentation";

fn slide(text: &str) -> String {
    format!(
        r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
    )
}

/// Two slides whose parts are numbered slide1 and slide2, listed in `order`
/// (relationship ids) in presentation.xml.
fn deck(order: &[&str]) -> Vec<u8> {
    let ids: String = order
        .iter()
        .enumerate()
        .map(|(i, rel)| format!(r#"<p:sldId id="{}" r:id="{rel}"/>"#, 256 + i))
        .collect();
    let presentation = format!(
        r#"<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><p:sldIdLst>{ids}</p:sldIdLst></p:presentation>"#
    );
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/></Relationships>"#;
    let first = slide("First slide part");
    let second = slide("Second slide part");

    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        ("ppt/presentation.xml", presentation.as_str()),
        ("ppt/_rels/presentation.xml.rels", rels),
        ("ppt/slides/slide1.xml", first.as_str()),
        ("ppt/slides/slide2.xml", second.as_str()),
    ] {
        archive.start_file(name, options).unwrap();
        archive.write_all(text.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

async fn text(bytes: Vec<u8>) -> String {
    let result = extract(
        ExtractInput::from_bytes(bytes, MIME, None),
        &ExtractionConfig::default(),
    )
    .await
    .unwrap();
    result.results.iter().map(|r| r.content.clone()).collect()
}

#[tokio::test]
async fn slides_follow_the_order_in_presentation_xml() {
    let out = text(deck(&["rId2", "rId1"])).await;
    let second = out.find("Second slide part").expect("second part missing");
    let first = out.find("First slide part").expect("first part missing");
    assert!(second < first, "slides came out in part order:\n{out}");
}

#[tokio::test]
async fn slides_keep_part_order_when_the_list_matches_it() {
    let out = text(deck(&["rId1", "rId2"])).await;
    let first = out.find("First slide part").expect("first part missing");
    let second = out.find("Second slide part").expect("second part missing");
    assert!(first < second, "{out}");
}
