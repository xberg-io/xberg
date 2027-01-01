//! Stored shape text extraction from a Visio drawing package.

use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::ExtractionConfig;
use crate::core::mime::VSDX_MIME_TYPE;
use crate::extraction::package::Package;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, enforce_page_count, resolve_container_entry};
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::{Result, XbergError};
use ahash::{AHashMap, AHashSet};
use async_trait::async_trait;
use quick_xml::{Reader, events::Event};
use roxmltree::{Document, Node};
use std::io::{Cursor, Read, Seek};

const VISIO_NS: &str = "http://schemas.microsoft.com/office/visio/2012/main";
const PACKAGE_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE_REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PAGE_REL_TYPE: &str = "http://schemas.microsoft.com/visio/2010/relationships/page";

pub(super) struct VsdxExtractor;

impl Plugin for VsdxExtractor {
    fn name(&self) -> &str {
        "vsdx-extractor"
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
impl InternalDocumentExtractor for VsdxExtractor {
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
        &[VSDX_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

fn read_xml<R: Read + Seek>(
    package: &mut Package<R>,
    path: &str,
    cancel: Option<&CancellationToken>,
) -> Result<String> {
    check_cancelled(cancel)?;
    package
        .read_member_to_string(path)?
        .ok_or_else(|| XbergError::parsing(format!("Missing VSDX part {path}")))
}

fn parse_xml<'a>(xml: &'a str, root: (&str, &str), budget: &mut SecurityBudget) -> Result<Document<'a>> {
    let mut reader = Reader::from_str(xml);
    loop {
        budget.step()?;
        let event = reader
            .read_event()
            .map_err(|error| XbergError::parsing(format!("Invalid VSDX XML: {error}")))?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                budget.enter()?;
                for attribute in element.attributes() {
                    let attribute =
                        attribute.map_err(|error| XbergError::parsing(format!("Invalid VSDX attribute: {error}")))?;
                    let key = std::borrow::Cow::Borrowed(attribute.key.as_ref());
                    let value = std::borrow::Cow::Borrowed(attribute.value.as_ref());
                    budget.check_attr(&key, &value)?;
                }
                if matches!(event, Event::Empty(_)) {
                    budget.leave();
                }
            }
            Event::End(_) => budget.leave(),
            Event::DocType(_) => return Err(XbergError::parsing("VSDX XML cannot contain a DTD".to_string())),
            Event::Eof => break,
            _ => {}
        }
    }

    let options = roxmltree::ParsingOptions {
        nodes_limit: 1_000_000,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options)
        .map_err(|error| XbergError::parsing(format!("Invalid VSDX XML: {error}")))?;
    if !doc.root_element().has_tag_name(root) {
        return Err(XbergError::parsing(format!("Expected VSDX {} element", root.1)));
    }
    Ok(doc)
}

fn page_targets(doc: &Document<'_>, cancel: Option<&CancellationToken>) -> Result<AHashMap<String, Option<String>>> {
    let mut targets = AHashMap::new();
    for relation in doc.root_element().children() {
        check_cancelled(cancel)?;
        if !relation.has_tag_name((PACKAGE_REL_NS, "Relationship")) || relation.attribute("Type") != Some(PAGE_REL_TYPE)
        {
            continue;
        }
        let (Some(id), Some(target)) = (relation.attribute("Id"), relation.attribute("Target")) else {
            return Err(XbergError::parsing("Incomplete VSDX page relationship".to_string()));
        };
        let path = match relation.attribute("TargetMode") {
            Some("External") => None,
            None | Some("Internal") => Some(
                resolve_container_entry("visio/pages", target)
                    .map_err(|error| XbergError::parsing(format!("Invalid VSDX page path: {error}")))?,
            ),
            Some(_) => return Err(XbergError::parsing("Invalid VSDX page target mode".to_string())),
        };
        if targets.insert(id.to_string(), path).is_some() {
            return Err(XbergError::parsing("Duplicate VSDX page relationship".to_string()));
        }
    }
    Ok(targets)
}

fn extract(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    let cancel = config.runtime.cancel_token.as_ref();
    check_cancelled(cancel)?;
    let limits = config.security_limits.clone().unwrap_or_default();
    let mut package = Package::open(Cursor::new(content), &limits)?;
    let mut budget = SecurityBudget::from_limits(&limits).with_cancel(cancel);
    {
        let drawing_xml = read_xml(&mut package, "visio/document.xml", cancel)?;
        parse_xml(&drawing_xml, (VISIO_NS, "VisioDocument"), &mut budget)?;
    }
    let pages_xml = read_xml(&mut package, "visio/pages/pages.xml", cancel)?;
    let pages = parse_xml(&pages_xml, (VISIO_NS, "Pages"), &mut budget)?;
    let pages = pages
        .root_element()
        .children()
        .filter(|node| node.has_tag_name((VISIO_NS, "Page")));
    enforce_page_count(pages.clone().count(), limits.max_pages)?;

    let rels_xml = read_xml(&mut package, "visio/pages/_rels/pages.xml.rels", cancel)?;
    let rels = parse_xml(&rels_xml, (PACKAGE_REL_NS, "Relationships"), &mut budget)?;
    let targets = page_targets(&rels, cancel)?;

    let mut builder = InternalDocumentBuilder::new("vsdx");
    let mut seen_parts = AHashSet::new();
    for (index, page) in pages.enumerate() {
        check_cancelled(cancel)?;
        let id = page
            .children()
            .find(|node| node.has_tag_name((VISIO_NS, "Rel")))
            .and_then(|node| node.attribute((OFFICE_REL_NS, "id")))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| XbergError::parsing("Missing VSDX page relationship ID".to_string()))?;
        let path = targets
            .get(id)
            .ok_or_else(|| XbergError::parsing(format!("Unknown VSDX page relationship {id}")))?;
        let Some(path) = path else {
            continue;
        };
        if !seen_parts.insert(path.as_str()) {
            return Err(XbergError::parsing("Duplicate VSDX page part".to_string()));
        }
        let page_xml = read_xml(&mut package, path, cancel)?;
        let contents = parse_xml(&page_xml, (VISIO_NS, "PageContents"), &mut budget)?;
        let mut visibility = AHashMap::new();
        for element in contents.root_element().descendants() {
            check_cancelled(cancel)?;
            if !element.has_tag_name((VISIO_NS, "Text")) {
                continue;
            }
            let Some(shape) = element
                .parent()
                .filter(|parent| parent.has_tag_name((VISIO_NS, "Shape")))
            else {
                continue;
            };
            if !*visibility.entry(shape.id()).or_insert_with(|| visible_shape(shape)) {
                continue;
            }

            // Visio inserts empty formatting markers between text runs and may wrap a
            // displayed field value in a Visio element. Keep their surrounding text intact.
            let mut text = String::new();
            for node in element.children() {
                check_cancelled(cancel)?;
                if (node.is_text() || node.has_tag_name((VISIO_NS, "fld")))
                    && let Some(part) = node.text()
                {
                    budget.account_text(part.len())?;
                    text.push_str(part);
                }
            }
            if !text.trim().is_empty() {
                builder.push_paragraph(text.trim(), Vec::new(), Some(index as u32 + 1), None);
            }
        }
    }
    let mut document = builder.build();
    document.mime_type = mime_type.to_string();
    Ok(document)
}

fn visible_shape(node: Node<'_, '_>) -> bool {
    !node.children().any(|cell| {
        cell.has_tag_name((VISIO_NS, "Cell"))
            && cell.attribute("N") == Some("HideText")
            && matches!(cell.attribute("V"), Some("1" | "true"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityLimits;

    const DRAWING: &[u8] = include_bytes!("../../tests/fixtures/office/ordered-shapes.vsdx");

    #[test]
    fn extracts_vsdx_page_text_in_relationship_order() {
        assert_eq!(
            crate::detect_mime_type("drawing.vsdx".to_owned(), false).unwrap(),
            VSDX_MIME_TYPE
        );
        assert_eq!(crate::detect_mime_type_from_bytes(DRAWING).unwrap(), VSDX_MIME_TYPE);

        let document = extract(DRAWING, VSDX_MIME_TYPE, &ExtractionConfig::default()).unwrap();
        let text: Vec<_> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(text, ["Orchard & garden", "Nested label", "Harbor inventory"]);
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn routes_vsdx_bytes_and_files_to_the_same_ordered_shape_text() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/office/ordered-shapes.vsdx");
        let config = ExtractionConfig {
            use_cache: false,
            ..Default::default()
        };
        let mut outputs = Vec::new();
        for input in [
            crate::ExtractInput::from_uri(path.to_string_lossy()),
            crate::ExtractInput::from_bytes(DRAWING.to_vec(), VSDX_MIME_TYPE, None),
        ] {
            let output = crate::extract(input, &config).await.unwrap();
            let [document] = <[_; 1]>::try_from(output.results).unwrap();
            assert_eq!(document.mime_type, VSDX_MIME_TYPE);
            let mut remaining = document.content.as_str();
            for text in ["Orchard & garden", "Nested label", "Harbor inventory"] {
                let (_, after) = remaining.split_once(text).expect("shape text in relationship order");
                remaining = after;
            }
            outputs.push(document.content);
        }
        assert_eq!(outputs[0], outputs[1]);
    }

    fn drawing_with_main_and_page(main: &str, page: &str) -> Vec<u8> {
        use std::io::Write;

        let pages = format!(r#"<Pages xmlns="{VISIO_NS}" xmlns:r="{OFFICE_REL_NS}">{page}</Pages>"#);
        let rels = format!(r#"<Relationships xmlns="{PACKAGE_REL_NS}"/>"#);
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, value) in [
            ("visio/document.xml", main),
            ("visio/pages/pages.xml", pages.as_str()),
            ("visio/pages/_rels/pages.xml.rels", rels.as_str()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(value.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn rejects_vsdx_without_the_visio_main_root() {
        let wrong_root = format!(r#"<Pages xmlns="{VISIO_NS}"/>"#);
        for (main, diagnostic) in [
            ("", "Invalid VSDX XML:"),
            (
                r#"<VisioDocument xmlns="urn:other"/>"#,
                "Expected VSDX VisioDocument element",
            ),
            (wrong_root.as_str(), "Expected VSDX VisioDocument element"),
        ] {
            let bytes = drawing_with_main_and_page(main, r#"<Page><Rel r:id="page1"/></Page>"#);
            let error = extract(&bytes, VSDX_MIME_TYPE, &ExtractionConfig::default()).unwrap_err();
            assert!(matches!(error, XbergError::Parsing { message, .. } if message.contains(diagnostic)));
        }
    }

    #[test]
    fn rejects_missing_or_unknown_vsdx_page_relationship_ids() {
        let main = format!(r#"<VisioDocument xmlns="{VISIO_NS}"/>"#);

        for (page, message) in [
            ("<Page/>", "Missing VSDX page relationship ID"),
            (
                r#"<Page><Rel r:id="unknown"/></Page>"#,
                "Unknown VSDX page relationship",
            ),
        ] {
            let bytes = drawing_with_main_and_page(&main, page);
            let error = extract(&bytes, VSDX_MIME_TYPE, &ExtractionConfig::default()).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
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
    fn bounds_vsdx_package_parts_pages_and_cancellation() {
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
            SecurityLimits {
                max_pages: Some(1),
                ..Default::default()
            },
        ] {
            let config = ExtractionConfig {
                security_limits: Some(limits),
                ..Default::default()
            };
            assert!(matches!(
                extract(DRAWING, VSDX_MIME_TYPE, &config),
                Err(XbergError::Security { .. })
            ));
        }

        let mut config = ExtractionConfig::default();
        let cancel = CancellationToken::new();
        cancel.cancel();
        config.runtime.cancel_token = Some(cancel);
        assert!(matches!(
            extract(DRAWING, VSDX_MIME_TYPE, &config),
            Err(XbergError::Cancelled)
        ));
    }
}
