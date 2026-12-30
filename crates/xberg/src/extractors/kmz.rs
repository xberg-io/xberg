//! KMZ (zipped KML) extractor.
//!
//! A KMZ is a ZIP archive whose main document is `doc.kml` (or, failing that, the
//! first `.kml` at the archive root). Local KML targets of NetworkLinks are read
//! from that same ZIP and extracted like standalone KML. Each member is read at
//! most once under the same archive limits. External targets are never fetched.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{KML_MIME_TYPE, KMZ_MIME_TYPE};
use crate::extractors::SyncExtractor;
use crate::extractors::xml::XmlExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{ArchiveBudget, SecurityError, ZipBombValidator};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use async_trait::async_trait;
use std::borrow::Cow;
use std::collections::{HashSet, VecDeque};
use std::io::{Cursor, Read};
use std::sync::Arc;

const MAIN_KML_NAME: &str = "doc.kml";

/// KMZ extractor.
#[cfg_attr(alef, alef(skip))]
pub struct KmzExtractor;

impl KmzExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for KmzExtractor {
    fn default() -> Self {
        Self::new()
    }
}

fn is_root_kml(name: &str) -> bool {
    !name.contains('/') && !name.contains('\\') && name.to_ascii_lowercase().ends_with(".kml")
}

fn main_member(archive: &mut zip::ZipArchive<Cursor<&[u8]>>) -> Result<(usize, String)> {
    let mut main_index = None;
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let Ok(name) = entry.name() else {
            continue;
        };
        if name.as_ref() == MAIN_KML_NAME {
            main_index = Some((index, name.to_string()));
            break;
        }
        if main_index.is_none() && is_root_kml(name.as_ref()) {
            main_index = Some((index, name.to_string()));
        }
    }
    main_index.ok_or_else(|| crate::error::XbergError::parsing("KMZ archive contains no root-level `.kml` document"))
}

fn read_member(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    index: usize,
    name: &str,
    budget: &ArchiveBudget,
) -> Result<Vec<u8>> {
    let max_bytes = budget.remaining_decompressed() as u64;
    let entry = archive
        .by_index(index)
        .map_err(|error| crate::error::XbergError::parsing(format!("Failed to read `{name}` from KMZ: {error}")))?;
    let mut kml = Vec::new();
    let read = entry.take(max_bytes.saturating_add(1)).read_to_end(&mut kml);
    if kml.len() as u64 > max_bytes {
        return Err(crate::error::XbergError::security(format!(
            "KMZ member `{name}` exceeds the {max_bytes} byte archive limit"
        )));
    }
    // A read can append bytes and then fail its checksum. A skipped member still spends them.
    budget.charge_decompressed(kml.len())?;
    read.map_err(|error| crate::error::XbergError::parsing(format!("Failed to read `{name}` from KMZ: {error}")))?;
    Ok(kml)
}

fn decode_path_segment(segment: &str) -> Option<Cow<'_, str>> {
    if !segment.contains('%') {
        return Some(Cow::Borrowed(segment));
    }
    let mut decoded = Vec::with_capacity(segment.len());
    let mut bytes = segment.bytes();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)? as u8;
            let low = char::from(bytes.next()?).to_digit(16)? as u8;
            (high << 4) | low
        } else {
            byte
        };
        decoded.push(byte);
    }
    let decoded = String::from_utf8(decoded).ok()?;
    if matches!(decoded.as_str(), "." | "..")
        || decoded.contains(['/', '\\', ':'])
        || decoded.chars().any(char::is_control)
    {
        return None;
    }
    Some(Cow::Owned(decoded))
}

fn local_kml_target(member: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.starts_with('/') || href.contains(['\\', ':', '?', '#']) || href.chars().any(char::is_control) {
        return None;
    }

    let mut parts: Vec<_> = member
        .rsplit_once('/')
        .map_or_else(Vec::new, |(parent, _)| parent.split('/').map(Cow::Borrowed).collect());
    for part in href.split('/') {
        match part {
            "." => {}
            ".." => {
                parts.pop()?;
            }
            "" => return None,
            part => parts.push(decode_path_segment(part)?),
        }
    }
    let (_, extension) = parts.last()?.rsplit_once('.')?;
    extension.eq_ignore_ascii_case("kml").then(|| parts.join("/"))
}

fn linked_members(
    archive: &zip::ZipArchive<Cursor<&[u8]>>,
    member: &str,
    kml: &[u8],
    seen: &mut HashSet<usize>,
) -> Vec<(usize, String)> {
    let (decoded, _) = crate::utils::xml_utils::decode_xml_to_utf8(kml);
    let Ok(xml) = roxmltree::Document::parse(&decoded) else {
        return Vec::new();
    };
    let root = xml.root_element();
    let Some(namespace) = root.tag_name().namespace() else {
        return Vec::new();
    };
    if root.tag_name().name() != "kml"
        || !matches!(
            namespace,
            "http://www.opengis.net/kml/2.2"
                | "http://earth.google.com/kml/2.0"
                | "http://earth.google.com/kml/2.1"
                | "http://earth.google.com/kml/2.2"
        )
    {
        return Vec::new();
    }

    xml.descendants()
        .filter(|node| node.has_tag_name((namespace, "NetworkLink")))
        .filter(|node| {
            node.ancestors().filter(roxmltree::Node::is_element).all(|ancestor| {
                ancestor.tag_name().namespace() == Some(namespace)
                    && matches!(
                        ancestor.tag_name().name(),
                        "NetworkLink" | "Document" | "Folder" | "kml"
                    )
                    && ancestor
                        .attribute(("http://www.w3.org/XML/1998/namespace", "base"))
                        .is_none()
            })
        })
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name((namespace, "Link")) || node.has_tag_name((namespace, "Url")))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name((namespace, "href")) && !node.children().any(|child| child.is_element()))
        .filter(|node| {
            node.attribute(("http://www.w3.org/XML/1998/namespace", "base"))
                .is_none()
                && node.parent_element().is_some_and(|parent| {
                    parent
                        .attribute(("http://www.w3.org/XML/1998/namespace", "base"))
                        .is_none()
                })
        })
        .filter_map(|node| {
            let href: String = node
                .children()
                .filter(roxmltree::Node::is_text)
                .filter_map(|child| child.text())
                .collect();
            let target = local_kml_target(member, &href)?;
            let index = archive.index_for_name(&target)?;
            seen.insert(index).then_some((index, target))
        })
        .collect()
}

fn extract_kmz(content: &[u8], config: &ExtractionConfig) -> Result<(String, InternalDocument)> {
    let mut limits = config.security_limits.clone().unwrap_or_default();
    let budget = config
        .runtime
        .archive_budget
        .clone()
        .unwrap_or_else(|| Arc::new(ArchiveBudget::new(&limits)));
    limits.max_archive_size = limits.max_archive_size.min(budget.remaining_decompressed());
    let mut archive = zip::ZipArchive::new(Cursor::new(content))
        .map_err(|error| crate::error::XbergError::parsing(format!("Failed to open KMZ archive: {error}")))?;
    ZipBombValidator::new(limits).validate(&mut archive)?;

    let (index, main_name) = main_member(&mut archive)?;
    let kml = read_member(&mut archive, index, &main_name, &budget)?;
    let xml = XmlExtractor::new();
    let mut main = xml.extract_sync(&kml, KML_MIME_TYPE, config)?;
    if config.max_archive_depth == 0 {
        return Ok((main_name, main));
    }

    let mut seen = HashSet::from([index]);
    let mut pending: VecDeque<_> = linked_members(&archive, &main_name, &kml, &mut seen)
        .into_iter()
        .map(|(index, name)| (index, name, 1))
        .collect();
    if pending.is_empty() {
        return Ok((main_name, main));
    }

    let metadata = std::mem::take(&mut main.metadata);
    let mut element_index = main.elements.len() as u32;
    let mut builder = InternalDocumentBuilder::new(main.source_format.clone());
    builder.append_document(main);
    while let Some((index, name, depth)) = pending.pop_front() {
        if crate::security::is_cancelled(config) {
            return Err(SecurityError::Cancelled.into());
        }
        let is_file = archive
            .by_index_raw(index)
            .map_err(|error| crate::error::XbergError::parsing(format!("Failed to read `{name}` from KMZ: {error}")))?
            .is_file();
        if !is_file {
            continue;
        }
        let kml = match read_member(&mut archive, index, &name, &budget) {
            Err(crate::error::XbergError::Parsing { .. }) if !config.strict_parse => {
                builder.add_warning(crate::types::ProcessingWarning {
                    source: Cow::Borrowed("kmz"),
                    message: Cow::Owned(format!("Could not read linked KML member `{name}`")),
                });
                continue;
            }
            result => result?,
        };
        let mut child = match xml.extract_sync(&kml, KML_MIME_TYPE, config) {
            Err(crate::error::XbergError::Parsing { .. }) if !config.strict_parse => {
                builder.add_warning(crate::types::ProcessingWarning {
                    source: Cow::Borrowed("kmz"),
                    message: Cow::Owned(format!("Could not parse linked KML member `{name}`")),
                });
                continue;
            }
            result => result?,
        };
        let child_bytes = child
            .elements
            .iter()
            .map(|element| element.text.len())
            .fold(0_usize, usize::saturating_add);
        budget.charge_child_output(child_bytes)?;
        child.elements = child
            .elements
            .into_iter()
            .map(|element| {
                let element = element.with_index(element_index);
                element_index += 1;
                element
            })
            .collect();
        builder.append_document(child);
        if depth < config.max_archive_depth {
            pending.extend(
                linked_members(&archive, &name, &kml, &mut seen)
                    .into_iter()
                    .map(|(index, name)| (index, name, depth + 1)),
            );
        }
    }
    builder.set_metadata(metadata);
    Ok((main_name, builder.build()))
}

impl Plugin for KmzExtractor {
    fn name(&self) -> &str {
        "kmz-extractor"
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

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for KmzExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let (member, mut doc) = extract_kmz(content, config)?;
        doc.mime_type = mime_type.to_string();
        doc.metadata.additional.insert(
            Cow::Borrowed(crate::types::metadata_keys::KMZ_MAIN_DOCUMENT),
            serde_json::Value::String(member),
        );
        Ok(doc)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[KMZ_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityLimits;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    const KML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><name>Berlin</name></Placemark></kml>"#;

    fn kmz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("start entry");
            writer.write_all(bytes).expect("write entry");
        }
        writer.finish().expect("finish archive").into_inner()
    }

    async fn extract(content: &[u8], config: &ExtractionConfig) -> Result<InternalDocument> {
        KmzExtractor::new()
            .extract_content(content, KMZ_MIME_TYPE, config)
            .await
    }

    #[tokio::test]
    async fn doc_kml_is_extracted_like_a_standalone_kml() {
        let archive = kmz(&[("files/icon.png", b"\x89PNG"), ("doc.kml", KML.as_bytes())]);
        let doc = extract(&archive, &ExtractionConfig::default()).await.unwrap();

        let standalone = XmlExtractor::new()
            .extract_sync(KML.as_bytes(), KML_MIME_TYPE, &ExtractionConfig::default())
            .unwrap();
        let texts = |doc: &InternalDocument| doc.elements.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&doc), texts(&standalone));
        assert!(texts(&doc).contains(&"Berlin".to_string()));
        assert_eq!(doc.mime_type, KMZ_MIME_TYPE);
        assert_eq!(doc.metadata.additional["kmz_main_document"], "doc.kml");
    }

    #[tokio::test]
    async fn first_root_kml_is_used_when_doc_kml_is_absent() {
        let archive = kmz(&[("nested/other.kml", b"<kml/>"), ("tour.KML", KML.as_bytes())]);
        let doc = extract(&archive, &ExtractionConfig::default()).await.unwrap();
        assert_eq!(doc.metadata.additional["kmz_main_document"], "tour.KML");
    }

    #[tokio::test]
    async fn local_links_are_bounded_by_depth_and_followed_once() {
        let main = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <NetworkLink><Link><href>layers/a.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>./layers/a.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>https://example.test/unlinked.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>../unlinked.kml</href></Link></NetworkLink>
            <Style><Link><href>unlinked.kml</href></Link></Style>
        </Document></kml>"#;
        let layer = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <Placemark><name>First layer</name></Placemark>
            <NetworkLink><Link><href>../doc.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>b.kml</href></Link></NetworkLink>
        </Document></kml>"#;
        let archive = kmz(&[
            ("doc.kml", main.as_bytes()),
            ("layers/a.kml", layer.as_bytes()),
            ("layers/b.kml", KML.as_bytes()),
            (
                "unlinked.kml",
                b"<kml><Placemark><name>Unlinked feature</name></Placemark></kml>",
            ),
        ]);
        for (depth, expected) in [(0, (0, 0)), (1, (1, 0)), (2, (1, 1))] {
            let config = ExtractionConfig {
                max_archive_depth: depth,
                ..ExtractionConfig::default()
            };
            let doc = extract(&archive, &config).await.unwrap();
            let count = |text| doc.elements.iter().filter(|element| element.text == text).count();
            assert_eq!((count("First layer"), count("Berlin")), expected);
            assert_eq!(count("Unlinked feature"), 0);
            assert_eq!(doc.metadata.additional["kmz_main_document"], "doc.kml");
        }
    }

    #[tokio::test]
    async fn linked_members_spend_the_inherited_decompression_budget() {
        let main = br#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <NetworkLink><Link><href>layers/a.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>./layers/a.kml</href></Link></NetworkLink>
        </Document></kml>"#;
        let archive = kmz(&[("doc.kml", main), ("layers/a.kml", KML.as_bytes())]);
        let total = main.len() + KML.len();
        let budget = Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: total + 1,
            ..Default::default()
        }));
        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(Arc::clone(&budget));

        budget.charge_decompressed(1).unwrap();
        let doc = extract(&archive, &config).await.unwrap();
        assert_eq!(
            doc.elements.iter().filter(|element| element.text == "Berlin").count(),
            1
        );
        assert_eq!(budget.remaining_decompressed(), 0);

        let error = extract(&archive, &config).await.unwrap_err();
        assert!(matches!(error, crate::error::XbergError::Security { .. }));
    }

    #[test]
    fn local_link_segments_are_decoded_exactly_once() {
        let target = |href| local_kml_target("layers/index.kml", href);
        for (href, expected) in [
            ("../quarter%20one.kml", "quarter one.kml"),
            ("caf%C3%A9%2Ekml", "layers/café.kml"),
            ("a%252Fb.kml", "layers/a%2Fb.kml"),
            ("a%23b%3F.kml", "layers/a#b?.kml"),
        ] {
            assert_eq!(target(href).as_deref(), Some(expected), "{href}");
        }
        for href in [
            "layer%.kml",
            "layer%Fe.kml",
            "layer%xx.kml",
            "sub%2flayer.kml",
            "sub%5Clayer.kml",
            "layer%00.kml",
            "layer%0A.kml",
            "%2e%2e/layer.kml",
            ".%2E/layer.kml",
            "../%2E/layer.kml",
            "../../layer.kml",
            "layer.kml?source=other",
            "layer.kml#selected",
        ] {
            assert_eq!(target(href), None, "{href}");
        }
    }

    #[tokio::test]
    async fn malformed_linked_kml_warns_in_lenient_mode_and_fails_in_strict_mode() {
        let main = br#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <Placemark><name>Main feature</name></Placemark>
            <NetworkLink><Link><href>bad.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>layers/a%20b.kml</href></Link></NetworkLink>
        </Document></kml>"#;
        let archive = kmz(&[
            ("doc.kml", main),
            ("bad.kml", b"<kml><Placemark><name>Broken feature</name><"),
            ("layers/a b.kml", KML.as_bytes()),
        ]);
        let doc = extract(&archive, &ExtractionConfig::default()).await.unwrap();
        for (text, count) in [("Main feature", 1), ("Berlin", 1), ("Broken feature", 0)] {
            assert_eq!(
                doc.elements.iter().filter(|element| element.text == text).count(),
                count
            );
        }
        assert_eq!(
            doc.processing_warnings
                .iter()
                .filter(|warning| warning.source == "kmz" && warning.message.contains("bad.kml"))
                .count(),
            1
        );

        let config = ExtractionConfig {
            strict_parse: true,
            ..Default::default()
        };
        let error = extract(&archive, &config).await.unwrap_err();
        assert!(matches!(error, crate::error::XbergError::Parsing { .. }));
    }

    #[tokio::test]
    async fn unreadable_linked_kml_spends_its_read_budget_and_warns_in_lenient_mode() {
        let main = br#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
            <Placemark><name>Main feature</name></Placemark>
            <NetworkLink><Link><href>unreadable.kml</href></Link></NetworkLink>
            <NetworkLink><Link><href>layer.kml</href></Link></NetworkLink>
        </Document></kml>"#;
        let unreadable = br#"<kml xmlns="http://www.opengis.net/kml/2.2"><Placemark><name>Unreadable feature</name></Placemark></kml>"#;
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [
            ("doc.kml", main.as_slice()),
            ("unreadable.kml", unreadable.as_slice()),
            ("layer.kml", KML.as_bytes()),
        ] {
            writer.start_file(name, stored).unwrap();
            writer.write_all(bytes).unwrap();
        }
        let mut archive = writer.finish().unwrap().into_inner();
        let data_start = zip::ZipArchive::new(Cursor::new(archive.as_slice()))
            .unwrap()
            .by_index_raw(1)
            .unwrap()
            .data_start()
            .unwrap() as usize;
        assert_eq!(&archive[data_start..data_start + unreadable.len()], unreadable);
        let label_start = unreadable.iter().position(|&byte| byte == b'U').unwrap();
        archive[data_start + label_start] = b'u';

        let budget = Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_archive_size: main.len() + unreadable.len() + KML.len(),
            ..Default::default()
        }));
        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(Arc::clone(&budget));
        let doc = extract(&archive, &config)
            .await
            .expect("other KML members still extract");
        for (text, count) in [("Main feature", 1), ("Berlin", 1), ("Unreadable feature", 0)] {
            assert_eq!(
                doc.elements.iter().filter(|element| element.text == text).count(),
                count
            );
        }
        assert_eq!(budget.remaining_decompressed(), 0);
        let warnings: Vec<_> = doc
            .processing_warnings
            .iter()
            .filter(|warning| warning.source == "kmz")
            .collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].message, "Could not read linked KML member `unreadable.kml`");

        let strict = ExtractionConfig {
            strict_parse: true,
            ..Default::default()
        };
        let error = extract(&archive, &strict).await.unwrap_err();
        let crate::error::XbergError::Parsing { message, .. } = error else {
            panic!("expected parsing failure for the unreadable member");
        };
        assert!(message.starts_with("Failed to read `unreadable.kml` from KMZ:"));
    }

    #[tokio::test]
    async fn linked_output_budget_failure_is_fatal_in_lenient_mode() {
        let main = br#"<kml xmlns="http://www.opengis.net/kml/2.2">
            <NetworkLink><Link><href>layer.kml</href></Link></NetworkLink>
        </kml>"#;
        let archive = kmz(&[("doc.kml", main), ("layer.kml", KML.as_bytes())]);
        let mut config = ExtractionConfig::default();
        config.runtime.archive_budget = Some(Arc::new(ArchiveBudget::new(&SecurityLimits {
            max_content_size: 1,
            ..Default::default()
        })));
        let error = extract(&archive, &config).await.unwrap_err();
        assert!(matches!(error, crate::error::XbergError::Security { .. }));
    }

    #[tokio::test]
    async fn archive_without_a_root_kml_is_an_error() {
        let archive = kmz(&[("nested/doc.kml", KML.as_bytes()), ("readme.txt", b"hi")]);
        assert!(extract(&archive, &ExtractionConfig::default()).await.is_err());
    }

    #[tokio::test]
    async fn malformed_kml_inside_the_archive_is_an_error() {
        let archive = kmz(&[(
            "doc.kml",
            b"<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Placemark><name>x</name></Placemark><",
        )]);
        let config = ExtractionConfig {
            strict_parse: true,
            ..Default::default()
        };
        assert!(extract(&archive, &config).await.is_err());
    }

    #[tokio::test]
    async fn non_zip_bytes_are_an_error() {
        assert!(extract(b"not a zip", &ExtractionConfig::default()).await.is_err());
    }

    fn config_with(limits: SecurityLimits) -> ExtractionConfig {
        ExtractionConfig {
            security_limits: Some(limits),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn archive_over_the_size_limit_is_rejected() {
        let archive = kmz(&[("doc.kml", KML.as_bytes())]);
        let config = config_with(SecurityLimits {
            max_archive_size: KML.len() - 1,
            ..Default::default()
        });
        assert!(extract(&archive, &config).await.is_err());
    }

    #[tokio::test]
    async fn archive_with_too_many_entries_is_rejected() {
        let archive = kmz(&[("doc.kml", KML.as_bytes()), ("a.png", b"a"), ("b.png", b"b")]);
        let config = config_with(SecurityLimits {
            max_files_in_archive: 2,
            ..Default::default()
        });
        assert!(extract(&archive, &config).await.is_err());
    }

    #[tokio::test]
    async fn highly_compressed_member_is_rejected_as_a_zip_bomb() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("doc.kml", options).unwrap();
        writer.write_all(KML.as_bytes()).unwrap();
        writer.start_file("padding.bin", options).unwrap();
        let chunk = vec![0_u8; 1024 * 1024];
        for _ in 0..40 {
            writer.write_all(&chunk).unwrap();
        }
        let archive = writer.finish().unwrap().into_inner();

        let error = extract(&archive, &ExtractionConfig::default()).await.unwrap_err();
        assert!(
            matches!(error, crate::error::XbergError::Security { .. }),
            "expected a security error, got {error:?}"
        );
    }

    #[test]
    fn plugin_interface_and_mime_types() {
        let extractor = KmzExtractor::new();
        assert_eq!(extractor.name(), "kmz-extractor");
        assert_eq!(extractor.supported_mime_types(), &[KMZ_MIME_TYPE]);
    }
}
