//! Package children named by explicit HWPX OLE references.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Seek};

use quick_xml::NsReader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;

use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::extraction::package::Package;
use crate::extractors::security::{SecurityBudget, charge_child_output, is_cancelled, resolve_container_entry};
use crate::types::{ArchiveEntry, ProcessingWarning, internal::InternalDocument};

const PARAGRAPH_NS: &str = "http://www.hancom.co.kr/hwpml/2011/paragraph";
const OPF_NS: &str = "http://www.idpf.org/2007/opf/";
const LEGACY_OPF_NS: &str = "http://www.idpf.org/2007/opf";

pub(super) struct Object {
    path: String,
    bytes: Vec<u8>,
    mime: String,
}

fn visit_elements(
    xml: &str,
    namespace: &str,
    budget: &mut SecurityBudget,
    mut visit: impl FnMut(&BytesStart<'_>, Parent, &SecurityBudget) -> crate::Result<()>,
) -> crate::Result<()> {
    let mut reader = NsReader::from_str(xml);
    let mut parents = Vec::new();
    loop {
        budget.step()?;
        let (resolved, event) = reader
            .read_resolved_event()
            .map_err(|error| crate::XbergError::parsing(format!("Invalid HWPX object XML: {error}")))?;
        match event {
            Event::Start(ref element) | Event::Empty(ref element) => {
                budget.enter()?;
                let mut kind = Parent::Other;
                if matches!(resolved, ResolveResult::Bound(ns) if ns.as_ref() == namespace
                    || (namespace == OPF_NS && ns.as_ref() == LEGACY_OPF_NS))
                {
                    let parent = parents.last().copied().unwrap_or(Parent::Other);
                    visit(element, parent, budget)?;
                    kind = match element.local_name().as_ref() {
                        "manifest" => Parent::Manifest,
                        "spine" => Parent::Spine,
                        "run" => Parent::Run,
                        _ => Parent::Other,
                    };
                }
                if matches!(event, Event::Empty(_)) {
                    budget.leave();
                } else {
                    parents.push(kind);
                }
            }
            Event::End(_) => {
                parents.pop();
                budget.leave();
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Parent {
    Other,
    Manifest,
    Spine,
    Run,
}

fn attributes<'a>(
    element: &'a BytesStart<'_>,
    budget: &'a SecurityBudget,
) -> impl Iterator<Item = crate::Result<(&'a str, String)>> + 'a {
    element.attributes().map(move |attribute| {
        let attribute =
            attribute.map_err(|error| crate::XbergError::parsing(format!("Invalid HWPX object attribute: {error}")))?;
        budget.check_entity(&attribute.value)?;
        let decoded = quick_xml::escape::unescape(&attribute.value)
            .map_err(|error| crate::XbergError::parsing(format!("Invalid HWPX object attribute: {error}")))?;
        budget.check_entity(&decoded)?;
        Ok((attribute.key.into_inner(), decoded.into_owned()))
    })
}

fn local_manifest_path(href: &str) -> Option<String> {
    if href.starts_with("//") || href.contains([':', '?', '#', '\\']) {
        return None;
    }
    let base = if href.starts_with("BinData/") || href.starts_with("Contents/") {
        ""
    } else {
        "Contents"
    };
    resolve_container_entry(base, href).ok()
}

struct Manifest {
    paths: HashMap<String, Option<String>>,
    spine: Vec<String>,
}

fn package_paths(xml: &str, budget: &mut SecurityBudget) -> crate::Result<Manifest> {
    let mut ids = HashMap::new();
    let mut spine = Vec::new();
    visit_elements(xml, OPF_NS, budget, |element, parent, budget| {
        match (parent, element.local_name().as_ref()) {
            (Parent::Manifest, "item") => {
                let mut id = None;
                let mut path = None;
                let mut local = true;
                for attr in attributes(element, budget) {
                    let (key, value) = attr?;
                    match key {
                        "id" => id = Some(value),
                        "href" => path = local_manifest_path(&value),
                        "isEmbeded" => local = matches!(value.as_str(), "1" | "true"),
                        _ => {}
                    }
                }
                if let Some(id) = id {
                    ids.entry(id)
                        .and_modify(|previous| *previous = None)
                        .or_insert(if local { path } else { None });
                }
            }
            (Parent::Spine, "itemref") => {
                for attr in attributes(element, budget) {
                    let (key, value) = attr?;
                    if key == "idref" {
                        spine.push(value);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(Manifest { paths: ids, spine })
}

fn object_refs(xml: &str, budget: &mut SecurityBudget) -> crate::Result<Vec<String>> {
    let mut references = Vec::new();
    if !xml.contains("binaryItemIDRef") || !xml.contains("ole") {
        return Ok(references);
    }
    visit_elements(xml, PARAGRAPH_NS, budget, |element, parent, budget| {
        if matches!(parent, Parent::Run) && element.local_name().as_ref() == "ole" {
            let mut id = None;
            let mut embedded = true;
            for attr in attributes(element, budget) {
                let (key, value) = attr?;
                match key {
                    "binaryItemIDRef" => id = Some(value),
                    "objectType" => embedded = value == "EMBEDDED",
                    _ => {}
                }
            }
            if embedded && let Some(id) = id {
                references.push(id);
            }
        }
        Ok(())
    })?;
    Ok(references)
}

pub(super) fn read<R: Read + Seek>(
    package: &mut Package<R>,
    config: &ExtractionConfig,
    child_config: &ExtractionConfig,
    warnings: &mut Vec<ProcessingWarning>,
) -> crate::Result<Vec<Object>> {
    if config.max_archive_depth == 0 {
        return Ok(Vec::new());
    }
    let Some(manifest) =
        optional_structure(super::read_section_xml(package, "Contents/content.hpf"), warnings)?.flatten()
    else {
        return Ok(Vec::new());
    };
    let mut budget = SecurityBudget::from_config(config);
    let Some(Manifest { paths, spine }) = optional_structure(package_paths(&manifest, &mut budget), warnings)? else {
        return Ok(Vec::new());
    };

    let mut seen_sections = HashSet::new();
    let mut seen_objects = HashSet::new();
    let mut objects = Vec::new();
    for section in spine.iter().filter_map(|id| paths.get(id)?.as_deref()) {
        if !section
            .strip_prefix("Contents/")
            .is_some_and(|name| !name.contains('/') && super::section_index_of(name).is_some())
            || !seen_sections.insert(section)
        {
            continue;
        }
        let Some(xml) = super::read_section_xml(package, section)? else {
            continue;
        };
        let Some(references) = optional_structure(object_refs(&xml, &mut budget), warnings)? else {
            break;
        };
        for path in references.iter().filter_map(|id| paths.get(id)?.as_deref()) {
            budget.step()?;
            if !path
                .strip_prefix("BinData/")
                .is_some_and(|name| !name.is_empty() && !name.contains('/'))
                || !seen_objects.insert(path)
            {
                continue;
            }
            if let Some(object) = read_object(package, path, child_config, warnings) {
                objects.push(object);
            }
        }
    }
    Ok(objects)
}

fn optional_structure<T>(result: crate::Result<T>, warnings: &mut Vec<ProcessingWarning>) -> crate::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(crate::XbergError::Cancelled) => Err(crate::XbergError::Cancelled),
        Err(error) => {
            push_warning(warnings, super::HWPX_WARNING_SOURCE, error.to_string());
            Ok(None)
        }
    }
}

fn read_object<R: Read + Seek>(
    package: &mut Package<R>,
    path: &str,
    config: &ExtractionConfig,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<Object> {
    if !package
        .archive_mut()
        .by_name(path)
        .is_ok_and(|member| member.is_file() && !member.is_symlink())
    {
        return None;
    }
    let shared = config.runtime.archive_budget.as_ref()?;
    let ceiling = config
        .max_embedded_file_bytes
        .unwrap_or(u64::MAX)
        .min(shared.remaining_decompressed() as u64);
    let wrapper = match package.read_member_within(path, ceiling) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(error) => {
            push_warning(
                warnings,
                super::HWPX_WARNING_SOURCE,
                format!("Skipped embedded '{path}': {error}"),
            );
            return None;
        }
    };
    let mut compound = cfb::CompoundFile::open(Cursor::new(wrapper.as_slice())).ok()?;
    if !compound.is_stream("Package") {
        return None;
    }
    if let Err(error) = shared.charge_decompressed(wrapper.len()) {
        push_warning(
            warnings,
            super::HWPX_WARNING_SOURCE,
            format!("Skipped embedded '{path}': {error}"),
        );
        return None;
    }
    let (bytes, mime) = crate::extraction::ole::read_ole_package(&mut compound, wrapper.len(), config)?;
    Some(Object {
        path: path.to_owned(),
        bytes,
        mime,
    })
}

pub(super) async fn extract(
    mut doc: InternalDocument,
    objects: Vec<Object>,
    child_config: &ExtractionConfig,
) -> crate::Result<InternalDocument> {
    let mut children = Vec::new();
    for Object { path, bytes, mime } in objects {
        if is_cancelled(child_config) {
            return Err(crate::XbergError::Cancelled);
        }
        match crate::core::extractor::extract_bytes(&bytes, &mime, child_config).await {
            Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
            Err(error) => push_warning(
                &mut doc.processing_warnings,
                super::HWPX_WARNING_SOURCE,
                format!("Failed to extract embedded '{path}': {error}"),
            ),
            Ok(result) => {
                if let Err(error) = charge_child_output(child_config, result.content.len()) {
                    push_warning(
                        &mut doc.processing_warnings,
                        super::HWPX_WARNING_SOURCE,
                        format!("Skipped embedded '{path}' and remaining objects: {error}"),
                    );
                    break;
                }
                children.push(ArchiveEntry {
                    path,
                    mime_type: mime,
                    result: Box::new(result),
                });
            }
        }
    }
    if !children.is_empty() {
        doc.children = Some(children);
    }
    Ok(doc)
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests {
    use super::*;
    use crate::plugins::InternalDocumentExtractor;
    use std::io::Write;

    #[test]
    fn manifest_resolves_canonical_and_legacy_opf_namespaces() {
        for namespace in [OPF_NS, LEGACY_OPF_NS] {
            let xml = format!(
                r#"<opf:package xmlns:opf="{namespace}"><opf:manifest><opf:item id="child" href="BinData/child.ole"/></opf:manifest><opf:spine><opf:itemref idref="child"/></opf:spine></opf:package>"#
            );
            let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
            let manifest = package_paths(&xml, &mut budget).unwrap();
            assert_eq!(
                manifest.paths.get("child").and_then(Option::as_deref),
                Some("BinData/child.ole")
            );
            assert_eq!(manifest.spine, ["child"]);
        }
    }

    #[tokio::test]
    async fn only_manifest_referenced_embedded_package_objects_become_children() {
        let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound
            .create_stream("Package")
            .unwrap()
            .write_all(b"Synthetic HWPX child text.")
            .unwrap();
        let wrapper = compound.into_inner().into_inner();

        let manifest = r#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf/">
            <opf:manifest>
                <opf:item id="section" href="Contents/section0.xml"/>
                <opf:item id="child" href="BinData/child.ole" isEmbeded="1"/>
                <opf:item id="alias" href="../BinData/child.ole" isEmbeded="1"/>
                <opf:item id="linked" href="BinData/linked.ole"/>
                <opf:item id="orphan" href="BinData/orphan.ole"/>
            </opf:manifest>
            <opf:spine><opf:itemref idref="section"/></opf:spine>
        </opf:package>"#;
        let section = r#"<hs:sec xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section"
                xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph"
                xmlns:hc="http://www.hancom.co.kr/hwpml/2011/core">
            <hp:p><hp:run><hp:t>Parent text.</hp:t>
                <hp:ole binaryItemIDRef="child" objectType="EMBEDDED"/>
                <hp:ole binaryItemIDRef="alias" objectType="EMBEDDED"/>
                <hp:ole binaryItemIDRef="linked" objectType="LINK"/>
                <hp:ole binaryItemIDRef="missing" objectType="EMBEDDED"/>
                <hp:pic><hc:img binaryItemIDRef="ordinary"/></hp:pic>
            </hp:run></hp:p>
        </hs:sec>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (path, data) in [
            ("mimetype", b"application/hwp+zip".as_slice()),
            ("Contents/content.hpf", manifest.as_bytes()),
            ("Contents/section0.xml", section.as_bytes()),
            ("BinData/child.ole", wrapper.as_slice()),
            ("BinData/linked.ole", wrapper.as_slice()),
            ("BinData/orphan.ole", wrapper.as_slice()),
            ("BinData/missing.ole", wrapper.as_slice()),
            ("BinData/ordinary.png", b"\x89PNG\r\n\x1a\n".as_slice()),
        ] {
            zip.start_file(path, stored).unwrap();
            zip.write_all(data).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();

        for (depth, expected) in [(1, 1), (0, 0)] {
            let config = ExtractionConfig {
                max_archive_depth: depth,
                ..Default::default()
            };
            let doc = super::super::HwpxExtractor::new()
                .extract_content(&bytes, "application/haansofthwpx", &config)
                .await
                .expect("extract HWPX");
            let children = doc.children.as_deref().unwrap_or_default();
            assert_eq!(children.len(), expected);
            if let Some(child) = children.first() {
                assert_eq!(child.path, "BinData/child.ole");
                assert!(child.result.content.contains("Synthetic HWPX child text."));
            }
            assert!(doc.elements.iter().any(|element| element.text.contains("Parent text.")));
            assert!(doc.images.iter().any(|image| image.format == "png"));
        }
    }
}
