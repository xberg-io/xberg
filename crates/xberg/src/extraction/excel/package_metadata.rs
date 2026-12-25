//! Office-metadata, revision-header, and cell-comment extraction from the OOXML/ODS
//! package parts of a spreadsheet, split out of `excel.rs` to keep that file under the
//! line-count limit.

use super::final_view::{
    part_names_match, read_zip_member, resolve_part, sheet_paths, split_part_path, well_formed_relationships,
    workbook_part_path,
};
use super::*;
use crate::extraction::package::{Package, optional};
#[cfg(feature = "office")]
use crate::types::metadata_keys;

#[cfg(feature = "office")]
pub(super) fn extract_xlsx_office_metadata_from_file(
    file_path: &str,
    limits: &SecurityLimits,
) -> Result<HashMap<String, String>> {
    // OSError/RuntimeError must bubble up - system errors need user reports ~keep
    let file = std::fs::File::open(file_path)?;

    extract_xlsx_office_metadata_from_archive(&mut Package::open(file, limits)?)
}

/// The office metadata of an archive, if it could be read, and the archive itself.
#[cfg(feature = "office")]
type MetadataAndArchive<R> = (Option<HashMap<String, String>>, zip::ZipArchive<R>);

/// The office metadata of an already validated archive, which is handed back to the caller.
#[cfg(feature = "office")]
pub(super) fn extract_validated_xlsx_office_metadata<R: Read + Seek>(
    archive: zip::ZipArchive<R>,
    limits: &SecurityLimits,
) -> Result<MetadataAndArchive<R>> {
    let mut package = Package::validated(archive, limits);
    let metadata = optional(extract_xlsx_office_metadata_from_archive(&mut package))?;
    Ok((metadata, package.into_archive()))
}

#[cfg(feature = "office")]
pub(super) fn extract_xlsx_office_metadata_from_bytes(
    data: &[u8],
    limits: &SecurityLimits,
) -> Result<HashMap<String, String>> {
    extract_xlsx_office_metadata_from_archive(&mut Package::open(Cursor::new(data), limits)?)
}

/// Read ODS document metadata from the spreadsheet's `meta.xml`.
///
/// An `.ods` is an ODF package, not an OOXML one: its metadata lives in `meta.xml`
/// under the ODF namespaces rather than in `docProps/core.xml`, so the OOXML reader
/// finds nothing and every ODS came back with no title, author or dates at all. ODT
/// and ODP already read this exact part through the same helper (#102).
///
/// The keys match [`extract_xlsx_office_metadata_from_archive`]'s so both spreadsheet
/// families populate `Metadata` identically downstream.
#[cfg(feature = "office")]
fn extract_ods_office_metadata_from_archive<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
) -> Result<HashMap<String, String>> {
    let properties = read_properties(
        package,
        "meta.xml",
        crate::extraction::office_metadata::parse_odt_properties,
    )?;
    let mut metadata = HashMap::new();

    let mut insert = |key: &str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            metadata.insert(key.to_string(), value);
        }
    };

    insert(metadata_keys::TITLE, properties.title);
    insert(metadata_keys::SUBJECT, properties.subject);
    insert(metadata_keys::KEYWORDS, properties.keywords);
    insert(metadata_keys::DESCRIPTION, properties.description);
    insert(metadata_keys::LANGUAGE, properties.language);
    insert(metadata_keys::REVISION, properties.editing_cycles);
    insert(metadata_keys::CREATED_AT, properties.creation_date);
    insert(metadata_keys::MODIFIED_AT, properties.date);

    // ODF splits authorship the other way round from OOXML: `meta:initial-creator` is
    // who created the document and `dc:creator` is who touched it last, whereas OOXML's
    // `dc:creator` is the original author. Map by role, not by tag name, and fall back to
    // `dc:creator` for the author when a producer omits `meta:initial-creator`.
    let author = properties.initial_creator.or_else(|| properties.creator.clone());
    insert("creator", author.clone());
    insert(metadata_keys::CREATED_BY, author);
    insert(metadata_keys::MODIFIED_BY, properties.creator);

    Ok(metadata)
}

#[cfg(feature = "office")]
pub(super) fn extract_ods_office_metadata_from_file(
    file_path: &str,
    limits: &SecurityLimits,
) -> Result<HashMap<String, String>> {
    // OSError/RuntimeError must bubble up - system errors need user reports ~keep
    let file = std::fs::File::open(file_path)?;

    extract_ods_office_metadata_from_archive(&mut Package::open(file, limits)?)
}

#[cfg(feature = "office")]
pub(super) fn extract_ods_office_metadata_from_bytes(
    data: &[u8],
    limits: &SecurityLimits,
) -> Result<HashMap<String, String>> {
    extract_ods_office_metadata_from_archive(&mut Package::open(Cursor::new(data), limits)?)
}

/// Insert the ECMA-376 core properties (title, creator, subject, …) into `metadata`, if the
/// archive carries a readable core-properties part. A missing/unreadable part is not an
/// error here — the archive simply contributes nothing to `metadata` for this part.
#[cfg(feature = "office")]
fn insert_core_properties_metadata<R: std::io::Read + std::io::Seek>(
    metadata: &mut HashMap<String, String>,
    package: &mut Package<R>,
) -> Result<()> {
    let Some(core) = optional(read_properties(package, "docProps/core.xml", parse_core_properties))? else {
        return Ok(());
    };
    if let Some(title) = core.title {
        metadata.insert(metadata_keys::TITLE.to_string(), title);
    }
    if let Some(creator) = core.creator {
        metadata.insert("creator".to_string(), creator.clone());
        metadata.insert(metadata_keys::CREATED_BY.to_string(), creator);
    }
    if let Some(subject) = core.subject {
        metadata.insert(metadata_keys::SUBJECT.to_string(), subject);
    }
    if let Some(keywords) = core.keywords {
        metadata.insert(metadata_keys::KEYWORDS.to_string(), keywords);
    }
    if let Some(description) = core.description {
        metadata.insert(metadata_keys::DESCRIPTION.to_string(), description);
    }
    if let Some(modified_by) = core.last_modified_by {
        metadata.insert(metadata_keys::MODIFIED_BY.to_string(), modified_by);
    }
    if let Some(created) = core.created {
        metadata.insert(metadata_keys::CREATED_AT.to_string(), created);
    }
    if let Some(modified) = core.modified {
        metadata.insert(metadata_keys::MODIFIED_AT.to_string(), modified);
    }
    if let Some(revision) = core.revision {
        metadata.insert(metadata_keys::REVISION.to_string(), revision);
    }
    if let Some(category) = core.category {
        metadata.insert(metadata_keys::CATEGORY.to_string(), category);
    }
    if let Some(content_status) = core.content_status {
        metadata.insert(metadata_keys::CONTENT_STATUS.to_string(), content_status);
    }
    if let Some(language) = core.language {
        metadata.insert(metadata_keys::LANGUAGE.to_string(), language);
    }
    Ok(())
}

/// Insert the XLSX app-properties part (worksheet names, application, DocSecurity, …) into
/// `metadata`, if the archive carries a readable app-properties part.
#[cfg(feature = "office")]
fn insert_app_properties_metadata<R: std::io::Read + std::io::Seek>(
    metadata: &mut HashMap<String, String>,
    package: &mut Package<R>,
) -> Result<()> {
    let Some(app) = optional(read_properties(package, "docProps/app.xml", parse_xlsx_app_properties))? else {
        return Ok(());
    };
    if !app.worksheet_names.is_empty() {
        metadata.insert("worksheet_names".to_string(), app.worksheet_names.join(", "));
    }
    if let Some(company) = app.company {
        metadata.insert(metadata_keys::ORGANIZATION.to_string(), company);
    }
    if let Some(application) = app.application {
        metadata.insert(metadata_keys::APPLICATION.to_string(), application);
    }
    if let Some(app_version) = app.app_version {
        metadata.insert(metadata_keys::APPLICATION_VERSION.to_string(), app_version);
    }
    // #230: surface the raw DocSecurity integer plus its decoded ECMA-376 flags.
    // `XlsxAppProperties` never reaches `FormatMetadata::Excel`, so without this the
    // workbook's protection state was discarded entirely. ~keep
    if let Some(raw) = app.doc_security {
        metadata.insert(DOC_SECURITY_KEY.to_string(), raw.to_string());
        for (key, value) in decode_doc_security_flags(raw) {
            metadata.insert(key.to_string(), value.to_string());
        }
    }
    Ok(())
}

/// Insert the workbook's custom properties into `metadata` under a `custom_` prefix, if the
/// archive carries a readable custom-properties part. Each JSON value is flattened to its
/// display string the same way regardless of its JSON type.
#[cfg(feature = "office")]
fn insert_custom_properties_metadata<R: std::io::Read + std::io::Seek>(
    metadata: &mut HashMap<String, String>,
    package: &mut Package<R>,
) -> Result<()> {
    let Some(custom) = optional(read_properties(package, "docProps/custom.xml", parse_custom_properties))? else {
        return Ok(());
    };
    for (key, value) in custom {
        let value_str = match value {
            Value::String(s) => s,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
        };
        metadata.insert([metadata_keys::CUSTOM_PREFIX, key.as_str()].concat(), value_str);
    }
    Ok(())
}

#[cfg(feature = "office")]
pub(super) fn extract_xlsx_office_metadata_from_archive<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
) -> Result<HashMap<String, String>> {
    let mut metadata = HashMap::new();

    insert_core_properties_metadata(&mut metadata, package)?;
    insert_app_properties_metadata(&mut metadata, package)?;
    insert_custom_properties_metadata(&mut metadata, package)?;

    Ok(metadata)
}

/// Extract revision headers from an in-memory `.xlsx`/`.xlsm`/`.xltm` blob.
///
/// Returns `None` when `xl/revisions/revisionHeaders.xml` is absent (the
/// common case for modern files that don't use legacy shared-workbook mode).
/// Returns `Some(vec![])` when the file exists but contains no `<header>`
/// elements. On any parse error the function logs a warning and returns `None`
/// so that the rest of extraction succeeds.
#[cfg(test)]
pub(super) fn extract_xlsx_revisions_from_bytes(data: &[u8]) -> Result<Option<Vec<DocumentRevision>>> {
    extract_xlsx_revisions_from_archive(&mut Package::open(Cursor::new(data), &SecurityLimits::default())?)
}

const REVISION_HEADERS_PATH: &str = "xl/revisions/revisionHeaders.xml";

fn is_xlsx_comments_part(name: &str) -> bool {
    name.starts_with("xl/comments") && name.ends_with(".xml")
}

pub(super) fn has_xlsx_sidecars<R: Read + Seek>(archive: &zip::ZipArchive<R>) -> bool {
    archive.index_for_name(REVISION_HEADERS_PATH).is_some()
        || archive
            .file_names()
            .filter_map(std::result::Result::ok)
            .any(|name| is_xlsx_comments_part(&name))
}

pub(super) fn extract_xlsx_revisions_from_archive<R: Read + Seek>(
    package: &mut Package<R>,
) -> Result<Option<Vec<DocumentRevision>>> {
    let xml_bytes = match package.read_member(REVISION_HEADERS_PATH) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(None),
        Err(error @ XbergError::Security { .. }) => return Err(error),
        Err(error) => {
            tracing::warn!(
                path = REVISION_HEADERS_PATH,
                error = %error,
                "failed to open xl/revisions/revisionHeaders.xml"
            );
            return Ok(None);
        }
    };

    match parse_revision_headers_xml(&xml_bytes) {
        Ok(revisions) => Ok(Some(revisions)),
        Err(e) => {
            tracing::warn!(error = %e, "failed to parse xl/revisions/revisionHeaders.xml");
            Ok(None)
        }
    }
}

/// Parse `xl/revisions/revisionHeaders.xml` and emit one `DocumentRevision`
/// per `<header>` element.
///
/// Each header carries a `guid` (→ `revision_id`), `userName` (→ `author`),
/// and `dateTime` (→ `timestamp`). `anchor` and `delta` are empty for v1;
/// per-cell log parsing (`revisionLog*.xml`) is a future follow-up.
///
/// `RevisionKind::FormatChange` is used as the closest available variant
/// because the header file does not distinguish what *kind* of changes the
/// revision contains — that information is in the per-revision log file.
fn parse_revision_headers_xml(xml_bytes: &[u8]) -> Result<Vec<DocumentRevision>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| XbergError::parsing(format!("invalid UTF-8 in revisionHeaders.xml: {e}")))?;

    let doc = roxmltree::Document::parse(xml_str)
        .map_err(|e| XbergError::parsing(format!("failed to parse revisionHeaders.xml: {e}")))?;

    const SPREADSHEETML_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    let mut revisions = Vec::new();
    for node in doc.descendants() {
        if !node.has_tag_name((SPREADSHEETML_NS, "header")) {
            continue;
        }
        let revision_id = node
            .attribute("guid")
            .unwrap_or("")
            .trim_matches(|c| c == '{' || c == '}')
            .to_string();
        let revision_id = if revision_id.is_empty() {
            format!("xlsx-rev-{}", revisions.len())
        } else {
            revision_id
        };
        let author = node.attribute("userName").filter(|s| !s.is_empty()).map(str::to_string);
        let timestamp = node.attribute("dateTime").filter(|s| !s.is_empty()).map(str::to_string);
        revisions.push(DocumentRevision {
            revision_id,
            author,
            timestamp,
            kind: RevisionKind::FormatChange,
            anchor: None,
            delta: RevisionDelta::default(),
        });
    }

    Ok(revisions)
}

/// The parts of the hidden and very-hidden sheets and of the other sheets, both empty when no
/// sheet is hidden. `None` when the package does not let the hidden sheets be located.
fn sheet_parts_by_visibility<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    limit: usize,
) -> Option<(Vec<String>, Vec<String>)> {
    let workbook_part = workbook_part_path(archive, limit)?;
    let workbook = read_zip_member(archive, &workbook_part, limit)?;
    let document = roxmltree::Document::parse(std::str::from_utf8(&workbook).ok()?).ok()?;
    let hidden: Vec<Option<&str>> = document
        .descendants()
        .filter(|node| {
            node.tag_name().name() == "sheet" && matches!(node.attribute("state"), Some("hidden" | "veryHidden"))
        })
        .map(|node| node.attribute("name"))
        .collect();
    if hidden.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let (workbook_dir, workbook_name) = split_part_path(&workbook_part);
    let relationships = read_zip_member(archive, &format!("{workbook_dir}_rels/{workbook_name}.rels"), limit)?;
    let mut paths = sheet_paths(&workbook, &relationships, workbook_dir)?;
    let hidden = hidden
        .into_iter()
        .map(|name| paths.remove(name?))
        .collect::<Option<Vec<_>>>()?;
    Some((hidden, paths.into_values().collect()))
}

/// The comment parts the hidden and very-hidden worksheets link, or `None` when the package
/// does not let them be told apart from the other comment parts.
pub(super) fn hidden_sheet_comment_parts<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    limit: usize,
) -> Option<std::collections::HashSet<String>> {
    let (hidden, _) = sheet_parts_by_visibility(archive, limit)?;
    let mut parts = std::collections::HashSet::new();
    for sheet in hidden {
        let (sheet_dir, sheet_name) = split_part_path(&sheet);
        let relationships_part = format!("{sheet_dir}_rels/{sheet_name}.rels");
        // A sheet with no relationships part links no comments.
        if !archive
            .file_names()
            .any(|entry| entry.is_ok_and(|entry| part_names_match(&entry, &relationships_part)))
        {
            continue;
        }
        let sheet_relationships = read_zip_member(archive, &relationships_part, limit)?;
        parts.extend(
            well_formed_relationships(&sheet_relationships)?
                .iter()
                .filter(|relationship| relationship.rel_type.ends_with("/comments"))
                .map(|relationship| resolve_part(sheet_dir, &relationship.target.replace('\\', "/"))),
        );
    }
    Some(parts)
}

/// A part name as a lookup key that ignores ASCII case and separator style.
#[cfg(feature = "office")]
fn part_key(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

#[cfg(feature = "office")]
const EMBEDDINGS_PREFIX: &str = "xl/embeddings/";

/// The embedding parts that only hidden and very-hidden sheets reach through their
/// relationships, lowercased. `None` when the package does not let them be told apart.
#[cfg(feature = "office")]
pub(crate) fn hidden_sheet_embedding_parts<R: Read + Seek>(
    reader: R,
    limit: usize,
) -> Option<std::collections::HashSet<String>> {
    let mut archive = zip::ZipArchive::new(reader).ok()?;
    let entries: HashMap<String, String> = archive
        .file_names()
        .filter_map(std::result::Result::ok)
        .map(|name| (part_key(&name), name.into_owned()))
        .collect();
    if !entries.keys().any(|name| name.starts_with(EMBEDDINGS_PREFIX)) {
        return Some(Default::default());
    }
    let (hidden, shown) = sheet_parts_by_visibility(&mut archive, limit)?;
    if hidden.is_empty() {
        return Some(Default::default());
    }
    let sheets = hidden.iter().chain(&shown).map(|part| part_key(part)).collect();
    let (mut reached, complete) = reachable_embeddings(&mut archive, &entries, &sheets, hidden, limit);
    if !complete {
        return None;
    }
    if !reached.is_empty() {
        let (kept, _) = reachable_embeddings(&mut archive, &entries, &sheets, shown, limit);
        reached.retain(|name| !kept.contains(name));
    }
    Some(reached)
}

/// The embeddings reachable from `roots` without passing through another sheet, and whether
/// every relationships part on the way could be read.
#[cfg(feature = "office")]
fn reachable_embeddings<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    entries: &HashMap<String, String>,
    sheets: &std::collections::HashSet<String>,
    roots: Vec<String>,
    limit: usize,
) -> (std::collections::HashSet<String>, bool) {
    let mut embeddings = std::collections::HashSet::new();
    let mut complete = true;
    let mut visited = std::collections::HashSet::new();
    let mut pending = roots;
    while let Some(part) = pending.pop() {
        let (directory, name) = split_part_path(&part);
        let Some(rels_entry) = entries.get(&part_key(&format!("{directory}_rels/{name}.rels"))) else {
            continue;
        };
        let Some(relationships) =
            read_zip_member(archive, rels_entry, limit).and_then(|data| well_formed_relationships(&data))
        else {
            complete = false;
            continue;
        };
        for relationship in relationships {
            if relationship.external || relationship.target.is_empty() {
                continue;
            }
            // A target that leaves the package names no part. ~keep
            let Ok(resolved) = crate::extractors::security::resolve_container_entry(
                directory.trim_end_matches('/'),
                &relationship.target,
            ) else {
                continue;
            };
            let key = part_key(&resolved);
            if key.starts_with(EMBEDDINGS_PREFIX) {
                embeddings.insert(key);
            } else if !sheets.contains(&key) && visited.insert(key) {
                pending.push(resolved);
            }
        }
    }
    (embeddings, complete)
}

/// Extract cell comments from an opened `.xlsx`/`.xlsm`/`.xltm` package.
///
/// Returns `None` when the archive contains no `xl/comments*.xml` parts. Otherwise returns every
/// comment found across all comment parts as `"<cell_ref>: <text>"` entries joined by `"; "`.
///
/// Comments are *not* attributed to a specific sheet here: resolving which
/// `xl/comments<N>.xml` part belongs to which worksheet requires walking
/// `xl/worksheets/_rels/sheetN.xml.rels`, which is a follow-up (xberg-io/xberg#89).
/// The cell reference in each entry is still enough to locate the comment
/// inside the workbook.
pub(super) fn extract_xlsx_comments_from_archive<R: Read + Seek>(
    package: &mut Package<R>,
    excluded: &std::collections::HashSet<String>,
) -> Result<Option<String>> {
    let archive = package.archive_mut();
    let mut comment_parts: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            return Ok(None);
        };
        let Ok(name) = entry.name() else {
            return Ok(None);
        };
        if is_xlsx_comments_part(&name) && !excluded.iter().any(|part| part_names_match(&name, part)) {
            comment_parts.push(name.into_owned());
        }
    }
    if comment_parts.is_empty() {
        return Ok(None);
    }
    comment_parts.sort();

    let mut entries = Vec::new();
    for part in comment_parts {
        let Some(xml_bytes) = optional(package.read_member(&part))?.flatten() else {
            continue;
        };
        if let Ok(parsed) = parse_comments_xml(&xml_bytes) {
            entries.extend(parsed);
        } else {
            tracing::warn!(part = %part, "failed to parse worksheet comments part");
        }
    }

    Ok((!entries.is_empty()).then(|| entries.join("; ")))
}

/// Parse a single `xl/comments<N>.xml` part into `"<cell_ref>: <text>"`
/// strings, one per `<comment>` element with non-empty text. A comment's text
/// may be split across multiple `<r><t>` runs (rich text); these are
/// concatenated in document order.
pub(super) fn parse_comments_xml(xml_bytes: &[u8]) -> Result<Vec<String>> {
    let xml_str = crate::text::utf8_validation::from_utf8(xml_bytes)
        .map_err(|e| XbergError::parsing(format!("invalid UTF-8 in comments.xml: {e}")))?;

    let doc = roxmltree::Document::parse(xml_str)
        .map_err(|e| XbergError::parsing(format!("failed to parse comments.xml: {e}")))?;

    const SPREADSHEETML_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    let mut entries = Vec::new();
    for node in doc.descendants() {
        if !node.has_tag_name((SPREADSHEETML_NS, "comment")) {
            continue;
        }
        let cell_ref = node.attribute("ref").unwrap_or("");
        let text: String = node
            .descendants()
            .filter(|n| n.has_tag_name((SPREADSHEETML_NS, "t")))
            .filter_map(|n| n.text())
            .collect();
        let text = text.trim();
        if !text.is_empty() {
            entries.push(format!("{cell_ref}: {text}"));
        }
    }

    Ok(entries)
}

#[cfg(all(test, feature = "office"))]
mod tests {
    use super::*;
    use crate::extraction::package::test_support::{pad_member, tight_limits};
    use std::io::Write;

    fn zip_of(members: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, contents) in members {
            writer.start_file(*name, options).expect("start member");
            writer.write_all(contents.as_bytes()).expect("write member");
        }
        writer.finish().expect("finish archive").into_inner()
    }

    fn xlsx_with_properties() -> Vec<u8> {
        zip_of(&[
            (
                "[Content_Types].xml",
                r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#,
            ),
            (
                "_rels/.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData></worksheet>"#,
            ),
            (
                "docProps/core.xml",
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Stock</dc:title></cp:coreProperties>"#,
            ),
            (
                "docProps/app.xml",
                r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties"><Company>Acme</Company></Properties>"#,
            ),
            (
                "docProps/custom.xml",
                r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Batch"><vt:lpwstr>7</vt:lpwstr></property></Properties>"#,
            ),
        ])
    }

    fn ods_with_meta() -> Vec<u8> {
        zip_of(&[
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            (
                "META-INF/manifest.xml",
                r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.spreadsheet"/></manifest:manifest>"#,
            ),
            (
                "content.xml",
                r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" office:version="1.2"><office:body><office:spreadsheet><table:table table:name="Data"><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row></table:table></office:spreadsheet></office:body></office:document-content>"#,
            ),
            (
                "meta.xml",
                r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>Stock</dc:title></office:meta></office:document-meta>"#,
            ),
        ])
    }

    fn assert_part_is_held_to_the_member_limit(data: &[u8], extension: &str, part: &str) {
        let directory = tempfile::tempdir().expect("create temporary directory");
        let path = directory.path().join(format!("book{extension}"));
        let path = path.to_str().expect("UTF-8 path");
        let limits = tight_limits();
        let read = |data: &[u8]| {
            std::fs::write(path, data).expect("write workbook");
            [
                ("bytes", read_excel_bytes(data, extension, &limits)),
                ("file", read_excel_file(path, &limits)),
            ]
        };

        for (route, result) in read(data) {
            let (workbook, _) = result.unwrap_or_else(|error| panic!("{extension} {route}: {error}"));
            assert_eq!(
                workbook.metadata.get("title").map(String::as_str),
                Some("Stock"),
                "{extension} {route}"
            );
        }
        for (route, result) in read(&pad_member(data, part)) {
            assert!(
                matches!(result, Err(XbergError::Security { .. })),
                "{extension} {route} {part}: {result:?}"
            );
        }
    }

    #[test]
    fn an_oversized_ooxml_properties_part_is_a_security_error() {
        let data = xlsx_with_properties();
        for extension in [".xlsx", ".xlsm", ".xlam"] {
            for part in ["docProps/core.xml", "docProps/app.xml", "docProps/custom.xml"] {
                assert_part_is_held_to_the_member_limit(&data, extension, part);
            }
        }
    }

    #[test]
    fn an_oversized_ods_meta_part_is_a_security_error() {
        assert_part_is_held_to_the_member_limit(&ods_with_meta(), ".ods", "meta.xml");
    }
}
