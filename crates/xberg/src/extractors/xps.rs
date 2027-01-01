//! Stored Unicode text extraction from XPS and OpenXPS fixed pages.

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::ExtractionConfig;
use crate::core::mime::{OXPS_MIME_TYPE, XPS_MIME_TYPE};
use crate::extraction::package::Package;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, enforce_page_count, resolve_container_entry};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::{Result, XbergError};
use ahash::AHashSet;
use async_trait::async_trait;
use quick_xml::{Reader, events::Event};
use roxmltree::{Document, Node};
use std::io::{Cursor, Read, Seek};

const XPS_NS: &str = "http://schemas.microsoft.com/xps/2005/06";
const OXPS_NS: &str = "http://schemas.openxps.org/oxps/v1.0";
const XPS_START_REL: &str = "http://schemas.microsoft.com/xps/2005/06/fixedrepresentation";
const OXPS_START_REL: &str = "http://schemas.openxps.org/oxps/v1.0/fixedrepresentation";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const ROOT_RELS: &str = "_rels/.rels";

pub(super) struct XpsExtractor;

impl Plugin for XpsExtractor {
    fn name(&self) -> &str {
        "xps-extractor"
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
impl InternalDocumentExtractor for XpsExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract(content, mime_type, config)
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[XPS_MIME_TYPE, OXPS_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

fn start_part(root: Node<'_, '_>) -> Result<(&'static str, String)> {
    if !root.has_tag_name((REL_NS, "Relationships")) {
        return Err(XbergError::parsing("Invalid XPS package relationship root".to_string()));
    }
    let mut start = None;
    for relation in root
        .children()
        .filter(|node| node.has_tag_name((REL_NS, "Relationship")))
    {
        let mime = match relation.attribute("Type") {
            Some(XPS_START_REL) => XPS_MIME_TYPE,
            Some(OXPS_START_REL) => OXPS_MIME_TYPE,
            _ => continue,
        };
        if !matches!(relation.attribute("TargetMode"), None | Some("Internal")) {
            return Err(XbergError::parsing("XPS start part must be package-local".to_string()));
        }
        let path = part_path("", relation.attribute("Target"))?;
        if start.replace((mime, path)).is_some() {
            return Err(XbergError::parsing("Multiple XPS start parts".to_string()));
        }
    }
    start.ok_or_else(|| XbergError::parsing("Missing XPS start part".to_string()))
}

pub(crate) fn sniff_package<R: Read + Seek>(archive: &mut zip::ZipArchive<R>) -> Option<&'static str> {
    const RELS_CAP: u64 = 64 * 1024;
    let file = archive.by_name(ROOT_RELS).ok()?;
    if file.size() > RELS_CAP {
        return None;
    }
    let xml = crate::utils::xml_utils::read_package_xml(file.take(RELS_CAP + 1)).ok()?;
    let document = Document::parse(&xml).ok()?;
    let (mime, path) = start_part(document.root_element()).ok()?;
    archive.index_for_name(&path).map(|_| mime)
}

fn part_path(base: &str, target: Option<&str>) -> Result<String> {
    let target = target
        .filter(|value| !value.is_empty() && !value.contains([':', '?', '#', '\\']))
        .ok_or_else(|| XbergError::parsing("Invalid XPS package-local part reference".to_string()))?;
    resolve_container_entry(base, target)
        .map_err(|error| XbergError::parsing(format!("Invalid XPS part path: {error}")))
}

fn parent_dir(part: &str) -> &str {
    part.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn read_xml<R: Read + Seek>(
    package: &mut Package<R>,
    path: &str,
    cancel: Option<&CancellationToken>,
) -> Result<String> {
    check_cancelled(cancel)?;
    package
        .read_member_to_string(path)?
        .ok_or_else(|| XbergError::parsing(format!("Missing XPS part {path}")))
}

fn parse_xml<'a>(xml: &'a str, root: (&str, &str), budget: &mut SecurityBudget) -> Result<Document<'a>> {
    let mut reader = Reader::from_str(xml);
    loop {
        budget.step()?;
        let event = reader
            .read_event()
            .map_err(|error| XbergError::parsing(format!("Invalid XPS XML: {error}")))?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                budget.enter()?;
                for attribute in element.attributes() {
                    let attribute =
                        attribute.map_err(|error| XbergError::parsing(format!("Invalid XPS attribute: {error}")))?;
                    let key = std::borrow::Cow::Borrowed(attribute.key.as_ref());
                    let value = std::borrow::Cow::Borrowed(attribute.value.as_ref());
                    budget.check_attr(&key, &value)?;
                }
                if matches!(event, Event::Empty(_)) {
                    budget.leave();
                }
            }
            Event::End(_) => budget.leave(),
            Event::DocType(_) => return Err(XbergError::parsing("XPS XML cannot contain a DTD".to_string())),
            Event::Eof => break,
            _ => {}
        }
    }
    let options = roxmltree::ParsingOptions {
        nodes_limit: 1_000_000,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options)
        .map_err(|error| XbergError::parsing(format!("Invalid XPS XML: {error}")))?;
    if !doc.root_element().has_tag_name(root) {
        return Err(XbergError::parsing(format!("Expected XPS {} element", root.1)));
    }
    Ok(doc)
}

fn extract(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    let cancel = config.runtime.cancel_token.as_ref();
    check_cancelled(cancel)?;
    let limits = config.security_limits.clone().unwrap_or_default();
    let mut package = Package::open(Cursor::new(content), &limits)?;
    let mut budget = SecurityBudget::from_limits(&limits).with_cancel(cancel);

    let rel_xml = read_xml(&mut package, ROOT_RELS, cancel)?;
    let rels = parse_xml(&rel_xml, (REL_NS, "Relationships"), &mut budget)?;
    let (declared_mime, sequence_path) = start_part(rels.root_element())?;
    if mime_type != declared_mime {
        return Err(XbergError::parsing(
            "XPS MIME type disagrees with the start relationship".to_string(),
        ));
    }
    let (namespace, source_format) = if declared_mime == OXPS_MIME_TYPE {
        (OXPS_NS, "oxps")
    } else {
        (XPS_NS, "xps")
    };
    let sequence_xml = read_xml(&mut package, &sequence_path, cancel)?;
    let sequence = parse_xml(&sequence_xml, (namespace, "FixedDocumentSequence"), &mut budget)?;

    // A package reader charges each unique member only once. The fixed payload does not
    // permit repeat references to a document or page (ECMA-388 M12.2 and M12.3).
    let mut document_parts = AHashSet::new();
    let mut page_parts = AHashSet::new();
    let mut page_number = 0usize;
    let mut builder = InternalDocumentBuilder::new(source_format);
    for reference in sequence.root_element().children() {
        check_cancelled(cancel)?;
        if !reference.has_tag_name((namespace, "DocumentReference")) {
            continue;
        }
        let path = part_path(parent_dir(&sequence_path), reference.attribute("Source"))?;
        if !document_parts.insert(path.clone()) {
            return Err(XbergError::parsing("Duplicate XPS FixedDocument reference".to_string()));
        }
        let document_xml = read_xml(&mut package, &path, cancel)?;
        let document = parse_xml(&document_xml, (namespace, "FixedDocument"), &mut budget)?;
        for page in document.root_element().children() {
            check_cancelled(cancel)?;
            if !page.has_tag_name((namespace, "PageContent")) {
                continue;
            }
            page_number += 1;
            enforce_page_count(page_number, limits.max_pages)?;
            let page_path = part_path(parent_dir(&path), page.attribute("Source"))?;
            if !page_parts.insert(page_path.clone()) {
                return Err(XbergError::parsing("Duplicate XPS FixedPage reference".to_string()));
            }
            let page_xml = read_xml(&mut package, &page_path, cancel)?;
            let page = parse_xml(&page_xml, (namespace, "FixedPage"), &mut budget)?;
            for glyphs in page.root_element().descendants() {
                check_cancelled(cancel)?;
                if !glyphs.has_tag_name((namespace, "Glyphs")) {
                    continue;
                }
                let Some(text) = glyphs.attribute("UnicodeString") else {
                    continue;
                };
                let text = text.strip_prefix("{}").unwrap_or(text);
                if text.trim().is_empty() {
                    continue;
                }
                budget.account_text(text.len())?;
                builder.push_paragraph(text, Vec::new(), Some(page_number as u32), None);
            }
        }
    }

    let mut document = builder.build();
    document.mime_type = mime_type.to_string();
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityLimits;

    const XPS: &[u8] = include_bytes!("../../tests/fixtures/office/ordered-glyphs.xps");
    const OXPS: &[u8] = include_bytes!("../../tests/fixtures/office/ordered-glyphs.oxps");

    #[test]
    fn extracts_xps_and_openxps_unicode_in_document_and_page_order() {
        for (bytes, filename, mime) in [
            (XPS, "drawing.xps", XPS_MIME_TYPE),
            (OXPS, "drawing.oxps", OXPS_MIME_TYPE),
        ] {
            assert_eq!(crate::detect_mime_type(filename.to_owned(), false).unwrap(), mime);
            assert_eq!(crate::detect_mime_type_from_bytes(bytes).unwrap(), mime);

            let document = extract(bytes, mime, &ExtractionConfig::default()).unwrap();
            let text: Vec<_> = document.elements.iter().map(|element| element.text.as_str()).collect();
            assert_eq!(text, ["Orchard & garden", "Nested label", "Harbor inventory"]);
        }
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn routes_xps_and_openxps_bytes_and_files_to_ordered_unicode_text() {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/office");
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        for (bytes, filename, mime) in [
            (XPS, "ordered-glyphs.xps", XPS_MIME_TYPE),
            (OXPS, "ordered-glyphs.oxps", OXPS_MIME_TYPE),
        ] {
            let path = fixtures.join(filename);
            let mut outputs = Vec::new();
            for input in [
                crate::ExtractInput::from_uri(path.to_string_lossy()),
                crate::ExtractInput::from_bytes(bytes.to_vec(), mime, None),
            ] {
                let output = crate::extract(input, &config).await.unwrap();
                let [document] = <[_; 1]>::try_from(output.results).unwrap();
                assert_eq!(document.mime_type, mime);
                let mut remaining = document.content.as_str();
                for text in ["Orchard & garden", "Nested label", "Harbor inventory"] {
                    let (_, after) = remaining.split_once(text).expect("glyph text in page order");
                    remaining = after;
                }
                outputs.push(document.content);
            }
            assert_eq!(outputs[0], outputs[1]);
        }
    }

    #[test]
    fn resolves_only_package_local_xps_references() {
        assert_eq!(
            part_path("drawing/docs", Some("../pages/first.fpage")).unwrap(),
            "drawing/pages/first.fpage"
        );
        assert_eq!(
            part_path("drawing/docs", Some("/drawing/first.fpage")).unwrap(),
            "drawing/first.fpage"
        );
        for reference in [None, Some(""), Some("https://example.invalid/page.fpage")] {
            assert!(part_path("drawing/docs", reference).is_err());
        }
    }

    #[test]
    fn rejects_duplicate_xps_members_after_resolving_part_paths() {
        use std::io::Write;

        for (replacement, close_tag, duplicate, error_message) in [
            (
                "drawing/main.fdseq",
                "</FixedDocumentSequence>",
                r#"<DocumentReference Source="/drawing/docs/second.fdoc"/>"#,
                "Duplicate XPS FixedDocument reference",
            ),
            (
                "drawing/docs/first.fdoc",
                "</FixedDocument>",
                r#"<PageContent Source="/drawing/pages/third.fpage"/>"#,
                "Duplicate XPS FixedPage reference",
            ),
        ] {
            let mut input = zip::ZipArchive::new(Cursor::new(XPS)).unwrap();
            let mut output = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for index in 0..input.len() {
                let mut member = input.by_index(index).unwrap();
                let name = member.name().unwrap().into_owned();
                output
                    .start_file(&name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                if name == replacement {
                    let mut xml = String::new();
                    member.read_to_string(&mut xml).unwrap();
                    let insertion = xml.find(close_tag).unwrap();
                    xml.insert_str(insertion, duplicate);
                    output.write_all(xml.as_bytes()).unwrap();
                } else {
                    std::io::copy(&mut member, &mut output).unwrap();
                }
            }
            let bytes = output.finish().unwrap().into_inner();
            let error = extract(&bytes, XPS_MIME_TYPE, &ExtractionConfig::default()).unwrap_err();
            assert!(error.to_string().contains(error_message), "{error}");
        }
    }

    #[test]
    fn checks_xml_attribute_limits_for_start_and_empty_elements() {
        let limits = SecurityLimits {
            max_entity_length: 8,
            ..Default::default()
        };
        for xml in [
            r#"<root xmlns="urn:v" label="ShortName"/>"#,
            r#"<root xmlns="urn:v" label="ShortName"></root>"#,
        ] {
            let mut budget = SecurityBudget::from_limits(&limits);
            let error = parse_xml(xml, ("urn:v", "root"), &mut budget).unwrap_err();
            assert!(matches!(error, XbergError::Security { .. }));
        }
        let mut budget = SecurityBudget::from_limits(&limits);
        assert!(parse_xml(r#"<root xmlns="urn:v" label="Short"/>"#, ("urn:v", "root"), &mut budget).is_ok());
    }

    #[test]
    fn bounds_xps_archive_pages_and_xml_work() {
        for limits in [
            SecurityLimits {
                max_files_in_archive: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_archive_size: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_content_size: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_pages: Some(2),
                ..Default::default()
            },
            SecurityLimits {
                max_xml_depth: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_nesting_depth: 1,
                ..Default::default()
            },
            SecurityLimits {
                max_iterations: 1,
                ..Default::default()
            },
        ] {
            let config = ExtractionConfig {
                security_limits: Some(limits),
                ..Default::default()
            };
            assert!(matches!(
                extract(XPS, XPS_MIME_TYPE, &config),
                Err(XbergError::Security { .. })
            ));
        }

        let mut config = ExtractionConfig::default();
        let cancel = CancellationToken::new();
        cancel.cancel();
        config.runtime.cancel_token = Some(cancel);
        assert!(matches!(
            extract(XPS, XPS_MIME_TYPE, &config),
            Err(XbergError::Cancelled)
        ));
    }
}
