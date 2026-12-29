//! Package-local documents explicitly embedded by XHTML object elements.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Cursor;

use super::content::{EpubSpineDocument, XHTML_NAMESPACE};
use super::metadata::EpubPackageDocument;
use super::parsing::resolve_path;
use crate::core::config::ExtractionConfig;
use crate::extraction::package::Package;
use crate::extractors::security::{SecurityBudget, charge_child_output, is_cancelled};
use crate::types::{ArchiveEntry, ProcessingWarning, internal::InternalDocument};

pub(super) struct Reference {
    path: String,
    mime: &'static str,
}

pub(super) struct Object {
    reference: Reference,
    bytes: Vec<u8>,
}

pub(super) fn find(
    documents: &[EpubSpineDocument],
    package: &EpubPackageDocument,
    encrypted: &BTreeSet<String>,
    config: &ExtractionConfig,
) -> crate::Result<Vec<Reference>> {
    if config.max_archive_depth == 0 || !documents.iter().any(|doc| doc.xhtml.contains("object")) {
        return Ok(Vec::new());
    }

    let mut budget = SecurityBudget::from_config(config);
    let mut spine_paths: HashSet<&str> = documents.iter().map(|doc| doc.file_path.as_str()).collect();
    for spine in &package.spine_items {
        let mut id = Some(spine.idref.as_str());
        let mut seen = HashSet::new();
        while let Some(item) = id.filter(|id| seen.insert(*id)).and_then(|id| package.manifest.get(id)) {
            budget.step()?;
            if let Some(path) = item.path.as_deref() {
                spine_paths.insert(path);
            }
            id = item.fallback.as_deref();
        }
    }

    let mut manifest = HashMap::new();
    for item in package.manifest.values() {
        budget.step()?;
        let (Some(path), Some(media_type)) = (item.path.as_deref(), item.media_type.as_deref()) else {
            continue;
        };
        let mime = crate::core::mime::canonical_mime_type(media_type);
        // Limit this to document children. Images, media, scripts, and other book
        // resources continue through their existing handling.
        let mime = mime.filter(|mime| matches!(*mime, "text/plain" | "text/html" | "application/pdf"));
        manifest
            .entry(path)
            .and_modify(|existing| {
                if *existing != mime {
                    *existing = None;
                }
            })
            .or_insert(mime);
    }

    let mut seen_paths = HashSet::new();
    let mut references = Vec::new();
    for doc in documents.iter().filter(|doc| doc.xhtml.contains("object")) {
        let rendered = super::content::resolve_epub_switch_elements(&doc.xhtml, super::MARKUP_SWITCH_NAMESPACES);
        let Ok(chapter) = roxmltree::Document::parse(&rendered) else {
            continue;
        };
        let base = doc.file_path.rsplit_once('/').map_or("", |(dir, _)| dir);
        for node in chapter.descendants() {
            budget.step()?;
            if !node.has_tag_name((XHTML_NAMESPACE, "object")) {
                continue;
            }
            let Some(data) = node.attribute("data").map(str::trim) else {
                continue;
            };
            budget.check_attr("data", data)?;
            // Only literal local file references. Never dereference a URL, a
            // fragment, or the document's own fallback markup as an object.
            if data.is_empty() || data.starts_with("//") || data.contains([':', '?', '#']) {
                continue;
            }
            let Ok(resolved) = resolve_path(base, data) else {
                continue;
            };
            let path = resolved.path;
            let Some(mime) = manifest.get(path.as_str()).copied().flatten() else {
                continue;
            };
            if !spine_paths.contains(path.as_str()) && !encrypted.contains(&path) && seen_paths.insert(path.clone()) {
                references.push(Reference { path, mime });
            }
        }
    }
    Ok(references)
}

pub(super) fn read(
    package: &mut Package<Cursor<&[u8]>>,
    references: Vec<Reference>,
    warnings: &mut Vec<ProcessingWarning>,
    config: &ExtractionConfig,
) -> crate::Result<Vec<Object>> {
    let limits = config.security_limits.as_ref().cloned().unwrap_or_default();
    let mut remaining = limits.max_archive_size;
    let member_cap = config.max_embedded_file_bytes.unwrap_or(remaining as u64);
    let mut objects = Vec::new();
    for reference in references {
        if is_cancelled(config) {
            return Err(crate::XbergError::Cancelled);
        }
        if remaining == 0 {
            break;
        }
        if !package
            .archive_mut()
            .by_name(&reference.path)
            .is_ok_and(|member| member.is_file() && !member.is_symlink())
        {
            continue;
        }
        let ceiling = member_cap.min(remaining as u64);
        match package.read_member_within(&reference.path, ceiling) {
            Ok(Some(bytes)) => {
                remaining -= bytes.len();
                objects.push(Object { reference, bytes });
            }
            Ok(None) => continue,
            Err(error) => warn(
                warnings,
                format!("Could not read embedded '{}': {error}", reference.path),
            ),
        }
    }
    Ok(objects)
}

pub(super) async fn extract(
    mut doc: InternalDocument,
    objects: Vec<Object>,
    config: &ExtractionConfig,
) -> crate::Result<InternalDocument> {
    if objects.is_empty() {
        return Ok(doc);
    }

    let child_config = config.child_for_container();
    let mut children = Vec::new();
    for Object { reference, bytes } in objects {
        if is_cancelled(config) {
            return Err(crate::XbergError::Cancelled);
        }
        let Reference { path, mime } = reference;
        match crate::core::extractor::extract_bytes(&bytes, mime, &child_config).await {
            Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
            Err(error) => warn(
                &mut doc.processing_warnings,
                format!("Could not extract embedded '{path}': {error}"),
            ),
            Ok(result) => {
                if let Err(error) = charge_child_output(&child_config, result.content.len()) {
                    warn(
                        &mut doc.processing_warnings,
                        format!("Skipped embedded '{path}' and remaining objects: {error}"),
                    );
                    break;
                }
                children.push(ArchiveEntry {
                    path,
                    mime_type: mime.to_owned(),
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

fn warn(warnings: &mut Vec<ProcessingWarning>, message: String) {
    warnings.push(ProcessingWarning {
        source: "epub".into(),
        message: message.into(),
    });
}
