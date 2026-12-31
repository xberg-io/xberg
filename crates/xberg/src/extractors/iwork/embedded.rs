//! Files placed in an iWork document, returned as child documents.
//!
//! An iWork package keeps media under `Data/`, next to files that belong to the theme and
//! renditions the app made for itself. `Index/Metadata.iwa` maps a data identifier to each file,
//! and media objects refer to those identifiers. Only a file named by a media object that the
//! document places becomes a child: each object's archive header lists the objects it holds, and
//! those lists lead from the document object to everything placed in it. ~keep

use std::collections::{HashMap, HashSet};

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::error::XbergError;
use crate::extractors::iwork::keynote::natural_path_order;
use crate::extractors::iwork::numbers::{
    IwaMessageInfo, checked_end, field_bytes, field_varint, parse_iwa_segment_header, parse_proto_fields,
    reference_identifier,
};
use crate::extractors::iwork::{
    IWORK_WARNING_SOURCE, IwaExpansionBudget, IworkArchive, open_iwork_zip, push_member_parse_warning, read_iwa_file,
};
use crate::security::{ArchiveBudget, SecurityBudget, SecurityLimits, charge_child_output, is_cancelled};
use crate::types::internal::InternalDocument;
use crate::types::{ArchiveEntry, ProcessingWarning};

const METADATA_MEMBER: &str = "Index/Metadata.iwa";
const PACKAGE_METADATA_TYPE: u32 = 11006;
/// The object that holds the whole document has this identifier in every app.
const DOCUMENT_IDENTIFIER: u64 = 1;

mod field {
    pub(super) const PACKAGE_DATA: u32 = 4;
    pub(super) const DATA_IDENTIFIER: u32 = 1;
    pub(super) const DATA_FILE_NAME: u32 = 4;
    pub(super) const DATA_APP_RESOURCE: u32 = 5;
}

/// The app a package belongs to. Low object type numbers mean different things in each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IworkApp {
    Pages,
    Numbers,
    Keynote,
}

/// The fields of a media object that name its file, the original before the copy the app shows.
/// Thumbnails, posters and adjusted renditions are left out: they are not files a user placed.
fn file_fields(app: IworkApp, object_type: u32) -> &'static [u32] {
    match (app, object_type) {
        // TSD.ImageArchive, which also holds a placed PDF: originalSVGData, originalData, data. ~keep
        (_, 3005) => &[23, 13, 11],
        // TSD.MovieArchive, for video and audio: movieData. ~keep
        (_, 3007) => &[14],
        // TSA.GalleryItem: image_data. ~keep
        (_, 623) => &[3],
        // KN.Soundtrack: movie_media, one for each track. ~keep
        (IworkApp::Keynote, 21) => &[3],
        _ => &[],
    }
}

/// Where a data identifier leads.
enum DataFile {
    /// A member of the package.
    Member(String),
    /// A resource installed with the app, which is no part of the document.
    AppResource,
    /// A file the package does not hold, such as one not downloaded from iCloud.
    Absent,
}

/// Extract the files placed in the document and attach them to `doc`.
///
/// A placed file of any type Xberg reads is a child, except a picture, as in the other office
/// formats. The apps themselves place PDFs, video and audio besides pictures. A file that cannot
/// be read or extracted leaves a warning, and the parent keeps its text.
pub(super) async fn attach_children(
    doc: &mut InternalDocument,
    content: &[u8],
    app: IworkApp,
    config: &ExtractionConfig,
) -> Result<()> {
    if config.max_archive_depth == 0 {
        return Ok(());
    }
    let limits = config.security_limits.clone().unwrap_or_default();
    let warnings = &mut doc.processing_warnings;
    let mut archive = open_iwork_zip(content, &limits)?;
    let mut paths = match referenced_files(&mut archive, app, &limits, config, warnings) {
        Ok(paths) => paths,
        Err(XbergError::Cancelled) => return Err(XbergError::Cancelled),
        Err(error) => {
            push_warning(
                warnings,
                IWORK_WARNING_SOURCE,
                format!("Could not look for embedded files: {error}"),
            );
            return Ok(());
        }
    };
    if paths.len() > limits.max_files_in_archive {
        push_warning(
            warnings,
            IWORK_WARNING_SOURCE,
            format!(
                "Skipped {} embedded file(s): max_files_in_archive ({}) reached",
                paths.len() - limits.max_files_in_archive,
                limits.max_files_in_archive
            ),
        );
        paths.truncate(limits.max_files_in_archive);
    }

    let child_config = config.child_for_container();
    let mut children = Vec::new();
    for path in paths {
        if is_cancelled(config) {
            return Err(XbergError::Cancelled);
        }
        let Some((bytes, mime_type)) = read_file(&mut archive, &path, &limits, &child_config, warnings) else {
            continue;
        };
        match crate::core::extractor::extract_bytes(&bytes, &mime_type, &child_config).await {
            Err(XbergError::Cancelled) => return Err(XbergError::Cancelled),
            Err(error) => push_warning(
                warnings,
                IWORK_WARNING_SOURCE,
                format!("Failed to extract embedded '{path}': {error}"),
            ),
            Ok(result) => {
                if let Err(error) = charge_child_output(&child_config, result.content.len()) {
                    push_warning(
                        warnings,
                        IWORK_WARNING_SOURCE,
                        format!("Skipped embedded '{path}' and the remaining files: {error}"),
                    );
                    break;
                }
                children.push(ArchiveEntry {
                    path,
                    mime_type,
                    result: Box::new(result),
                });
            }
        }
    }
    if !children.is_empty() {
        doc.children = Some(children);
    }
    Ok(())
}

/// The package members that media objects placed in the document name, each once, in member order.
fn referenced_files(
    archive: &mut IworkArchive<'_>,
    app: IworkApp,
    limits: &SecurityLimits,
    config: &ExtractionConfig,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<String>> {
    let names: Vec<String> = archive
        .archive_mut()
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .collect();
    let Some(root) = names.iter().find_map(|name| name.strip_suffix(METADATA_MEMBER)) else {
        return Ok(Vec::new());
    };
    let data_folder = format!("{root}Data/");
    if !names.iter().any(|name| name.starts_with(&data_folder)) {
        return Ok(Vec::new());
    }

    // This is a second pass over members the text was read from, so it has budgets of its own. ~keep
    let mut budget = SecurityBudget::for_iwork(limits).with_cancel(config.runtime.cancel_token.as_ref());
    let mut expansion = IwaExpansionBudget::from_limits(limits);
    let metadata = read_iwa_file(archive, &format!("{root}{METADATA_MEMBER}"), &mut expansion)?;
    let files = package_files(&metadata, &data_folder, archive, &mut budget)?;

    let index = format!("{root}Index/");
    let mut members: Vec<&String> = names
        .iter()
        .filter(|name| name.starts_with(&index) && name.ends_with(".iwa") && holds_content(name))
        .collect();
    members.sort_by(|a, b| natural_path_order(a, b));

    let mut objects = Objects::default();
    for member in members {
        let scanned = read_iwa_file(archive, member, &mut expansion).and_then(|data| {
            for_each_object(&data, &mut budget, |identifier, message, payload, budget| {
                objects.add(app, identifier, message, payload, budget)
            })
        });
        match scanned {
            Ok(()) => {}
            Err(XbergError::Cancelled) => return Err(XbergError::Cancelled),
            Err(error @ XbergError::Security { .. }) => {
                push_warning(
                    warnings,
                    IWORK_WARNING_SOURCE,
                    format!("Stopped looking for embedded files at '{member}': {error}"),
                );
                break;
            }
            Err(error) => push_member_parse_warning(warnings, member, &error),
        }
    }
    if !objects.has_document {
        return Err(XbergError::parsing("the package holds no document object"));
    }
    let found = objects.placed_files(&files, &mut budget)?;
    if found.absent > 0 {
        push_warning(
            warnings,
            IWORK_WARNING_SOURCE,
            format!(
                "Skipped {} embedded file reference(s): the package does not hold the file",
                found.absent
            ),
        );
    }
    Ok(found.paths)
}

/// The objects of a document, as far as they matter for finding placed files.
#[derive(Default)]
struct Objects {
    /// Whether the document object was read.
    has_document: bool,
    /// The objects each object holds.
    held: HashMap<u64, Vec<u64>>,
    /// Media objects in member order, each with the data identifiers in its file fields.
    media: Vec<(u64, Vec<Vec<u64>>)>,
}

/// The files that placed media objects name.
#[derive(Default)]
struct Found {
    paths: Vec<String>,
    /// How many files the package does not hold.
    absent: usize,
}

impl Objects {
    fn add(
        &mut self,
        app: IworkApp,
        identifier: u64,
        message: &IwaMessageInfo,
        payload: &[u8],
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        self.has_document |= identifier == DOCUMENT_IDENTIFIER;
        if !message.object_references.is_empty() {
            self.held
                .entry(identifier)
                .or_default()
                .extend(&message.object_references);
        }
        let alternatives = file_fields(app, message.object_type);
        if !alternatives.is_empty() {
            let fields = parse_proto_fields(payload, budget)?;
            let named = alternatives
                .iter()
                .map(|number| field_bytes(&fields, *number).filter_map(reference_identifier).collect())
                .collect();
            self.media.push((identifier, named));
        }
        Ok(())
    }

    /// The identifiers of every object the document holds, directly or through other objects.
    fn placed(&self, budget: &mut SecurityBudget) -> Result<HashSet<u64>> {
        let mut placed = HashSet::from([DOCUMENT_IDENTIFIER]);
        let mut pending = vec![DOCUMENT_IDENTIFIER];
        while let Some(identifier) = pending.pop() {
            for held in self.held.get(&identifier).into_iter().flatten() {
                budget.step()?;
                if placed.insert(*held) {
                    pending.push(*held);
                }
            }
        }
        Ok(placed)
    }

    /// Take the files of each placed media object from the first of its fields that leads to one.
    fn placed_files(&self, files: &HashMap<u64, DataFile>, budget: &mut SecurityBudget) -> Result<Found> {
        let placed = self.placed(budget)?;
        let mut found = Found::default();
        let mut paths = Vec::new();
        for (_, fields) in self.media.iter().filter(|(identifier, _)| placed.contains(identifier)) {
            let mut absent = 0usize;
            for named in fields {
                let mut resolved = false;
                let mut missing = 0usize;
                for identifier in named {
                    match files.get(identifier) {
                        Some(DataFile::Member(path)) => {
                            resolved = true;
                            paths.push(path);
                        }
                        Some(DataFile::AppResource) => resolved = true,
                        Some(DataFile::Absent) | None => missing += 1,
                    }
                }
                // A lacking original does not count when a later field leads to the shown copy,
                // but a lacking soundtrack file does, next to one the package holds. ~keep
                absent = if resolved { missing } else { absent.max(missing) };
                if resolved {
                    break;
                }
            }
            found.absent += absent;
        }
        let mut seen = HashSet::new();
        paths.retain(|path| seen.insert(*path));
        found.paths = paths.into_iter().cloned().collect();
        Ok(found)
    }
}

/// Whether a member describes the document itself, not its theme or how a window shows it.
fn holds_content(member: &str) -> bool {
    let name = member.rsplit('/').next().unwrap_or(member);
    !["Stylesheet", "Metadata", "ViewState", "MasterSlide", "TemplateSlide"]
        .iter()
        .any(|part| name.contains(part))
}

/// The files listed in the package metadata, by data identifier.
fn package_files(
    metadata: &[u8],
    data_folder: &str,
    archive: &IworkArchive<'_>,
    budget: &mut SecurityBudget,
) -> Result<HashMap<u64, DataFile>> {
    let mut files = HashMap::new();
    for_each_object(metadata, budget, |_, message, payload, budget| {
        if message.object_type != PACKAGE_METADATA_TYPE {
            return Ok(());
        }
        let package = parse_proto_fields(payload, budget)?;
        for data in field_bytes(&package, field::PACKAGE_DATA) {
            let info = parse_proto_fields(data, budget)?;
            let Some(identifier) = field_varint(&info, field::DATA_IDENTIFIER) else {
                continue;
            };
            let text = |number| {
                field_bytes(&info, number)
                    .next()
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .filter(|value| !value.is_empty())
            };
            let member = text(field::DATA_FILE_NAME)
                .filter(|name| !name.contains(['/', '\\']))
                .map(|name| format!("{data_folder}{name}"))
                .filter(|path| archive.contains(path));
            let file = match member {
                Some(path) => DataFile::Member(path),
                None if text(field::DATA_FILE_NAME).is_none() && text(field::DATA_APP_RESOURCE).is_some() => {
                    DataFile::AppResource
                }
                None => DataFile::Absent,
            };
            files.insert(identifier, file);
        }
        Ok(())
    })?;
    Ok(files)
}

/// Call `visit` with the identifier, header and payload of every object in a decoded IWA stream.
fn for_each_object(
    data: &[u8],
    budget: &mut SecurityBudget,
    mut visit: impl FnMut(u64, &IwaMessageInfo, &[u8], &mut SecurityBudget) -> Result<()>,
) -> Result<()> {
    let mut position = 0usize;
    while position < data.len() {
        budget.step()?;
        let (identifier, _, messages) = parse_iwa_segment_header(data, &mut position, budget)?;
        for message in messages {
            let end = checked_end(position, message.payload_length, data.len(), "IWA object payload")?;
            visit(identifier, &message, &data[position..end], budget)?;
            position = end;
        }
    }
    Ok(())
}

/// Read one file and tell its type. `None` for a picture, and, with a warning, for a file that is
/// empty, over a limit or of no known type.
fn read_file(
    archive: &mut IworkArchive<'_>,
    path: &str,
    limits: &SecurityLimits,
    child_config: &ExtractionConfig,
    warnings: &mut Vec<ProcessingWarning>,
) -> Option<(Vec<u8>, String)> {
    let mut skip = |reason: &dyn std::fmt::Display| {
        push_warning(
            warnings,
            IWORK_WARNING_SOURCE,
            format!("Skipped embedded '{path}': {reason}"),
        );
    };
    let shared: Option<&ArchiveBudget> = child_config.runtime.archive_budget.as_deref();
    let ceiling = child_config
        .max_embedded_file_bytes
        .unwrap_or(u64::MAX)
        .min(shared.map_or(u64::MAX, |budget| budget.remaining_decompressed() as u64));
    let bytes = match archive.read_member_within(path, ceiling) {
        Ok(bytes) => bytes.unwrap_or_default(),
        Err(error) => {
            skip(&error);
            return None;
        }
    };
    // A picture was read as well, so it counts toward the budget too. ~keep
    if let Some(Err(error)) = shared.map(|budget| budget.charge_decompressed(bytes.len())) {
        skip(&error);
        return None;
    }
    if bytes.is_empty() {
        skip(&"the file is empty");
        return None;
    }
    let Some(mime_type) = crate::core::mime::member_mime_type(path, &bytes, None, limits) else {
        skip(&"its type could not be determined");
        return None;
    };
    if mime_type.starts_with("image/") {
        return None;
    }
    Some((bytes, mime_type))
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests;
