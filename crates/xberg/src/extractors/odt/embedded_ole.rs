//! Referenced OLE objects in an OpenDocument Text package.

use crate::core::config::ExtractionConfig;
use std::collections::HashSet;

const DRAW_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// Resolve an internal package link without allowing external URLs or path traversal.
pub(in crate::extractors) fn package_path(href: &str) -> Option<String> {
    let decoded = urlencoding::decode(href).ok()?;
    let path = decoded.strip_prefix("./").unwrap_or(&decoded);
    if path.is_empty()
        || path.contains(['\\', ':', '?', '#', '\0'])
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    Some(path.to_string())
}

/// Keep the first occurrence of each referenced object in document order.
pub(in crate::extractors) fn referenced_objects(
    root: roxmltree::Node<'_, '_>,
    config: &ExtractionConfig,
) -> Vec<String> {
    let limits = config.security_limits.clone().unwrap_or_default();
    if config.max_archive_depth == 0
        || limits.max_files_in_archive == 0
        || crate::extractors::security::is_cancelled(config)
    {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for object in root
        .descendants()
        .filter(|node| node.has_tag_name((DRAW_NS, "object-ole")))
    {
        if crate::extractors::security::is_cancelled(config) || names.len() >= limits.max_files_in_archive {
            break;
        }
        if let Some(path) = object.attribute((XLINK_NS, "href")).and_then(package_path)
            && seen.insert(path.clone())
        {
            names.push(path);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    const ODT: &str = "application/vnd.oasis.opendocument.text";

    fn odt(text: &str, links: &[&str], objects: &[(&str, &[u8])]) -> Vec<u8> {
        let frames: String = links
            .iter()
            .map(|link| format!(r#"<draw:frame><draw:object-ole xlink:href="{link}"/></draw:frame>"#))
            .collect();
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
 xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
 xmlns:draw="{DRAW_NS}" xmlns:xlink="{XLINK_NS}">
 <office:body><office:text><text:p>{text}</text:p>{frames}</office:text></office:body>
</office:document-content>"#
        );
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in [("mimetype", ODT.as_bytes()), ("content.xml", xml.as_bytes())]
            .into_iter()
            .chain(objects.iter().copied())
        {
            zip.start_file(name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn ole_package(payload: &[u8]) -> Vec<u8> {
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound.create_stream("Package").unwrap().write_all(payload).unwrap();
        compound.into_inner().into_inner()
    }

    async fn extract(bytes: &[u8], config: &ExtractionConfig) -> crate::types::ExtractedDocument {
        crate::core::extractor::extract_bytes(bytes, ODT, config)
            .await
            .expect("ODT extracts")
    }

    #[tokio::test]
    async fn odt_extracts_referenced_ole_children_once_in_document_order() {
        let first = ole_package(&odt("First child", &[], &[]));
        let second = ole_package(&odt("Second child", &[], &[]));
        let bytes = odt(
            "Parent text",
            &[
                "./Object%202",
                "Object 1",
                "Object 2",
                "../outside",
                "https://example.test/object",
            ],
            &[("Object 1", &first), ("Object 2", &second), ("outside", &first)],
        );
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("embedded.odt");
        std::fs::write(&path, &bytes).unwrap();
        let inputs = [
            crate::ExtractInput::from_uri(path.to_string_lossy()),
            crate::ExtractInput::from_bytes(bytes, ODT, None),
        ];
        for input in inputs {
            let response = crate::extract(input, &config).await.unwrap();
            assert!(response.errors.is_empty());
            assert_eq!(response.results.len(), 1);
            let result = &response.results[0];
            assert!(result.content.contains("Parent text"));
            assert_eq!(result.children.len(), 2);
            assert_eq!(result.children[0].path, "Object 2");
            assert_eq!(result.children[0].mime_type, ODT);
            assert!(result.children[0].result.content.contains("Second child"));
            assert_eq!(result.children[1].path, "Object 1");
            assert!(result.children[1].result.content.contains("First child"));
        }
    }

    #[tokio::test]
    async fn odt_ole_children_obey_depth_and_byte_limits() {
        let object = ole_package(&odt("Child", &[], &[]));
        let bytes = odt("Parent", &["Object 1"], &[("Object 1", &object)]);
        let config = ExtractionConfig {
            use_cache: false,
            max_archive_depth: 0,
            ..Default::default()
        };
        let result = extract(&bytes, &config).await;
        assert!(result.content.contains("Parent"));
        assert!(result.children.is_empty());

        let config = ExtractionConfig {
            max_archive_depth: 1,
            max_embedded_file_bytes: Some(8),
            ..config
        };
        let result = extract(&bytes, &config).await;
        assert!(result.content.contains("Parent"));
        assert!(result.children.is_empty());
    }

    #[test]
    fn package_links_reject_external_and_encoded_traversal() {
        assert_eq!(package_path("./Object%201").as_deref(), Some("Object 1"));
        for link in [
            "../Object",
            "%2e%2e/Object",
            "/Object",
            "//host/Object",
            "file:Object",
            "Object%5C1",
            "Object#part",
        ] {
            assert!(package_path(link).is_none(), "{link}");
        }
    }
}
