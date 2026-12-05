//! KMZ (zipped KML) extractor.
//!
//! A KMZ is a ZIP archive whose main document is `doc.kml` (or, failing that, the
//! first `.kml` at the archive root). Only that document is read; overlays, icons and
//! models in the archive are not extracted. The archive passes the same
//! `ZipBombValidator` checks as every other ZIP-based format, and the KML member is read
//! through a bounded reader, then extracted exactly like a standalone `.kml`.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{KML_MIME_TYPE, KMZ_MIME_TYPE};
use crate::extractors::SyncExtractor;
use crate::extractors::security::{SecurityLimits, ZipBombValidator};
use crate::extractors::xml::XmlExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::{Cursor, Read};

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

/// Read the main KML document out of a KMZ archive. Returns its entry name and bytes.
fn read_main_kml(content: &[u8], limits: &SecurityLimits) -> Result<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(content))
        .map_err(|error| crate::error::XbergError::parsing(format!("Failed to open KMZ archive: {error}")))?;
    ZipBombValidator::new(limits.clone()).validate(&mut archive)?;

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
    let (index, name) = main_index
        .ok_or_else(|| crate::error::XbergError::parsing("KMZ archive contains no root-level `.kml` document"))?;

    let max_bytes = limits.max_archive_size as u64;
    let entry = archive
        .by_index(index)
        .map_err(|error| crate::error::XbergError::parsing(format!("Failed to read `{name}` from KMZ: {error}")))?;
    let mut kml = Vec::new();
    entry
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut kml)
        .map_err(|error| crate::error::XbergError::parsing(format!("Failed to read `{name}` from KMZ: {error}")))?;
    if kml.len() as u64 > max_bytes {
        return Err(crate::error::XbergError::security(format!(
            "KMZ member `{name}` exceeds the {max_bytes} byte archive limit"
        )));
    }
    Ok((name, kml))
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

    fn description(&self) -> &str {
        "Extracts the main KML document from KMZ archives"
    }

    fn author(&self) -> &str {
        "Xberg Team"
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
        let limits = config.security_limits.clone().unwrap_or_default();
        let (member, kml) = read_main_kml(content, &limits)?;
        let mut doc = XmlExtractor::new().extract_sync(&kml, KML_MIME_TYPE, config)?;
        doc.mime_type = mime_type.to_string();
        doc.metadata
            .additional
            .insert(Cow::Borrowed("kmz_main_document"), serde_json::Value::String(member));
        Ok(doc)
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
