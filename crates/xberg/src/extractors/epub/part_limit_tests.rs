use super::*;
use crate::extraction::package::test_support::{pad_member, tight_limits};
use std::io::Write;

fn epub_with_cover_and_inline_image() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, contents) in [
        (
            "META-INF/container.xml",
            r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
        ),
        (
            "OEBPS/content.opf",
            r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Stock</dc:title></metadata><manifest><item id="c1" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="label.png" media-type="image/png"/><item id="p2" href="cover.png" media-type="image/png" properties="cover-image"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
        ),
        (
            "OEBPS/chapter.xhtml",
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Stock list</p><img src="label.png"/></body></html>"#,
        ),
        ("OEBPS/label.png", "label"),
        ("OEBPS/cover.png", "cover"),
    ] {
        writer.start_file(name, options).expect("start member");
        writer.write_all(contents.as_bytes()).expect("write member");
    }
    writer.finish().expect("finish archive").into_inner()
}

#[test]
fn an_oversized_chapter_or_image_is_a_security_error() {
    let epub = epub_with_cover_and_inline_image();
    let config = ExtractionConfig {
        images: Some(crate::core::config::ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        }),
        security_limits: Some(tight_limits()),
        ..Default::default()
    };
    let extract = |data: &[u8]| extract_epub_sync(data, "application/epub+zip", &config).map(|(doc, _)| doc);
    let intact = extract(&epub).expect("the book reads under the limit");
    assert_eq!(intact.images.len(), 2);

    for part in ["OEBPS/chapter.xhtml", "OEBPS/label.png", "OEBPS/cover.png"] {
        let result = extract(&pad_member(&epub, part));
        assert!(
            matches!(result, Err(crate::XbergError::Security { .. })),
            "{part}: {:?}",
            result.map(|document| document.elements.len())
        );
    }
}
