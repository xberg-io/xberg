//! Files placed in an iWork document, returned as child documents.
//!
//! An iWork package keeps media under `Data/`, next to files that belong to the theme and
//! renditions the app made for itself. `Index/Metadata.iwa` maps a data identifier to each file,
//! and media objects refer to those identifiers. Only a file named by a media object that the
//! document places becomes a child: each object's archive header lists the objects it holds, and
//! those lists lead from the document object to everything placed in it, except through a theme or
//! a template slide. A later record of an object replaces an earlier one of the same type. A merge
//! patch changes only some fields and cannot be applied without the full schema, and a later record
//! of another type leaves open whether the earlier one still counts, so a placement that depends on
//! either is left out with a warning. ~keep

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use std::io::{Cursor, Read, Seek};

use crate::Result;
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::ExtractionConfig;
use crate::core::diagnostics::push_warning;
use crate::error::XbergError;
use crate::extraction::package::Package;
use crate::extractors::iwork::keynote::natural_path_order;
use crate::extractors::iwork::numbers::{
    checked_end, field_bytes, field_references, field_varint, iwa_message_references, parse_iwa_segment_header,
    parse_proto_fields,
};
use crate::extractors::iwork::{
    IWORK_WARNING_SOURCE, IwaExpansionBudget, open_iwork_package, push_member_parse_warning, read_iwa_file,
};
use crate::security::{ArchiveBudget, SecurityBudget, SecurityLimits, charge_child_output, is_cancelled};
use crate::types::internal::InternalDocument;
use crate::types::{ArchiveEntry, ProcessingWarning};

const METADATA_MEMBER: &str = "Index/Metadata.iwa";
const DOCUMENT_MEMBER: &str = "Index/Document.iwa";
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

/// The fields of an object that lead to its theme or template, which are no part of the document.
fn template_fields(app: IworkApp, identifier: u64, object_type: u32) -> &'static [u32] {
    match (app, object_type) {
        // KN.ShowArchive: theme. ~keep
        (IworkApp::Keynote, 2) => &[2],
        // KN.SlideArchive: templateSlide. ~keep
        (IworkApp::Keynote, 5 | 6) => &[17],
        // TP.DocumentArchive and TN.DocumentArchive: theme. ~keep
        (IworkApp::Pages | IworkApp::Numbers, _) if identifier == DOCUMENT_IDENTIFIER => &[6],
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
/// be read or extracted leaves a warning, and the parent keeps its text. When a limit or damage
/// keeps a part of the document from being read, no child is returned, because that part may hold
/// a later record of what is placed.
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
    let found = discover_attachments(content, app, &limits, config.runtime.cancel_token.as_ref(), warnings).await?;
    let DiscoveredAttachments {
        mut archive, mut paths, ..
    } = match found {
        Ok(found) => found,
        Err(XbergError::Cancelled) => return Err(XbergError::Cancelled),
        Err(error) => {
            push_warning(
                warnings,
                IWORK_WARNING_SOURCE,
                format!("Skipped all embedded files: {error}"),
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
        match Box::pin(crate::core::extractor::extract_bytes(&bytes, &mime_type, &child_config)).await {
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

struct DiscoveredAttachments<'a> {
    archive: Package<Cursor<Cow<'a, [u8]>>>,
    paths: Vec<String>,
    #[cfg(all(test, async_native))]
    scan_thread: std::thread::ThreadId,
}

async fn discover_attachments<'a>(
    content: &'a [u8],
    app: IworkApp,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Result<DiscoveredAttachments<'a>>> {
    check_cancelled(cancel)?;
    // ZIP validation bounds expanded members; it does not bound a copy of the raw input.
    #[cfg(async_native)]
    if content.len() <= limits.max_content_size
        && !crate::core::runtime::is_in_blocking_work()
        && let Some(runtime) = crate::core::runtime::current_global_runtime()
    {
        let owned = content.to_vec();
        let limits = limits.clone();
        let (found, scan_warnings) = crate::core::runtime::run_blocking(&runtime, cancel, move |cancel| {
            let mut scan_warnings = Vec::new();
            let found = scan_package(Cow::Owned(owned), app, &limits, cancel, &mut scan_warnings);
            Ok((found, scan_warnings))
        })
        .await?;
        for warning in scan_warnings {
            crate::core::diagnostics::push_warning_deduped(warnings, warning);
        }
        return Ok(found);
    }
    Ok(scan_package(Cow::Borrowed(content), app, limits, cancel, warnings))
}

fn scan_package<'a>(
    content: Cow<'a, [u8]>,
    app: IworkApp,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<DiscoveredAttachments<'a>> {
    let mut archive = open_iwork_package(Cursor::new(content), limits)?;
    let paths = referenced_files(&mut archive, app, limits, cancel, warnings)?;
    Ok(DiscoveredAttachments {
        archive,
        paths,
        #[cfg(all(test, async_native))]
        scan_thread: std::thread::current().id(),
    })
}

/// The package members that media objects placed in the document name, each once, in member order.
fn referenced_files<R: Read + Seek>(
    archive: &mut Package<R>,
    app: IworkApp,
    limits: &SecurityLimits,
    cancel: Option<&CancellationToken>,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<String>> {
    let names: Vec<String> = archive
        .archive_mut()
        .file_names()
        .filter_map(|name| name.ok().map(|name| name.into_owned()))
        .collect();
    let root_of = |member: &str| names.iter().find_map(|name| name.strip_suffix(member));
    let listed = root_of(METADATA_MEMBER);
    let Some(root) = listed.or_else(|| root_of(DOCUMENT_MEMBER)) else {
        return Ok(Vec::new());
    };
    let data_folder = format!("{root}Data/");

    // This is a second pass over members the text was read from, so it has budgets of its own. ~keep
    let mut budget = SecurityBudget::for_iwork(limits).with_cancel(cancel);
    let mut expansion = IwaExpansionBudget::from_limits(limits);
    let files = if listed.is_some() {
        let metadata = read_iwa_file(archive, &format!("{root}{METADATA_MEMBER}"), &mut expansion)?;
        package_files(&metadata, &data_folder, archive, &mut budget)?
    } else {
        HashMap::new()
    };

    let index = format!("{root}Index/");
    let mut members: Vec<&String> = names
        .iter()
        .filter(|name| name.starts_with(&index) && name.ends_with(".iwa") && holds_content(name))
        .collect();
    members.sort_by(|a, b| natural_path_order(a, b));

    let mut objects = Objects::default();
    let mut complete = true;
    for member in members {
        let scanned = read_iwa_file(archive, member, &mut expansion)
            .and_then(|data| for_each_record(&data, &mut budget, |record, budget| objects.add(app, record, budget)));
        match scanned {
            Ok(()) => {}
            Err(error @ (XbergError::Cancelled | XbergError::Security { .. })) => return Err(error),
            Err(error) => {
                push_member_parse_warning(warnings, member, &error);
                complete = false;
            }
        }
    }
    // A record that was not read may replace one that was, and move or remove a placement. ~keep
    if !complete {
        return Err(XbergError::parsing(
            "a part of the document could not be read, and it may change which files are placed",
        ));
    }
    if !objects.0.contains_key(&DOCUMENT_IDENTIFIER) {
        return Err(XbergError::parsing("the package holds no document object"));
    }
    let placed = objects.placed(false, &mut budget)?;
    let maybe_placed = objects.placed(true, &mut budget)?;
    let found = objects.placed_files(&files, &placed, &maybe_placed);
    if found.absent > 0 && listed.is_none() {
        return Err(XbergError::parsing("the package holds no list of its files"));
    }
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
    if found.unresolved > 0 {
        push_warning(
            warnings,
            IWORK_WARNING_SOURCE,
            format!(
                "Skipped {} media object(s): the document holds edits to their placement that Xberg cannot apply",
                found.unresolved
            ),
        );
    }
    Ok(found.paths)
}

/// One archive of an IWA stream: an object, as one or more messages.
struct Record<'a> {
    identifier: u64,
    /// Whether messages of type 0 are merge patches to the others.
    should_merge: bool,
    messages: Vec<RecordMessage<'a>>,
}

struct RecordMessage<'a> {
    object_type: u32,
    /// The objects this one holds, from the archive header.
    held: Vec<u64>,
    payload: &'a [u8],
}

impl Record<'_> {
    fn is_patch(&self, message: &RecordMessage<'_>) -> bool {
        self.should_merge && message.object_type == 0
    }
}

/// The objects of a document by identifier, as far as they matter for finding placed files.
#[derive(Default)]
struct Objects(HashMap<u64, Object>);

/// The current state of one object.
#[derive(Default)]
struct Object {
    /// Where the object comes in member order.
    position: usize,
    /// The last complete message of each type, by type.
    messages: BTreeMap<u32, Message>,
    /// The objects that merge patches to this one refer to.
    patched: Vec<u64>,
    /// Whether a merge patch or a change of type leaves open what the object is now.
    uncertain: bool,
}

struct Message {
    held: Vec<u64>,
    /// The theme or template slide of the object.
    templates: Vec<u64>,
    /// For a media object, the data identifiers in each of its file fields.
    media: Option<Vec<Vec<u64>>>,
}

impl Object {
    fn is_media(&self) -> bool {
        self.messages.values().any(|message| message.media.is_some())
    }
}

/// The files that placed media objects name.
#[derive(Default)]
struct Found {
    paths: Vec<String>,
    /// How many files the package does not hold.
    absent: usize,
    /// How many media objects may be placed or not, depending on edits.
    unresolved: usize,
}

impl Objects {
    fn add(&mut self, app: IworkApp, record: Record<'_>, budget: &mut SecurityBudget) -> Result<()> {
        let position = self.0.len();
        let object = self.0.entry(record.identifier).or_insert_with(|| Object {
            position,
            ..Default::default()
        });
        let mut is_replaced = false;
        for message in record.messages.iter().filter(|message| !record.is_patch(message)) {
            object.messages.remove(&message.object_type);
            is_replaced = true;
        }
        if is_replaced {
            object.uncertain = !object.messages.is_empty();
            // While an earlier type may still count, so may the patches to it. ~keep
            if !object.uncertain {
                object.patched.clear();
            }
        }
        for message in &record.messages {
            if record.is_patch(message) {
                object.patched.extend(&message.held);
                object.uncertain = true;
                continue;
            }
            let alternatives = file_fields(app, message.object_type);
            let template_fields = template_fields(app, record.identifier, message.object_type);
            let fields = if alternatives.is_empty() && template_fields.is_empty() {
                Vec::new()
            } else {
                parse_proto_fields(message.payload, budget)?
            };
            let mut named = |number: &u32| field_references(&fields, *number, budget);
            let templates: Vec<Vec<u64>> = template_fields.iter().map(&mut named).collect::<Result<_>>()?;
            let media: Vec<Vec<u64>> = alternatives.iter().map(&mut named).collect::<Result<_>>()?;
            let message_state = Message {
                held: message.held.clone(),
                templates: templates.concat(),
                media: (!alternatives.is_empty()).then_some(media),
            };
            object.messages.insert(message.object_type, message_state);
        }
        Ok(())
    }

    /// The identifiers of every object the document holds, directly or through other objects.
    /// What an uncertain object holds counts only when `with_uncertain` is set.
    fn placed(&self, with_uncertain: bool, budget: &mut SecurityBudget) -> Result<HashSet<u64>> {
        let mut placed = HashSet::from([DOCUMENT_IDENTIFIER]);
        let mut pending = vec![DOCUMENT_IDENTIFIER];
        while let Some(object) = pending.pop().map(|identifier| self.0.get(&identifier)) {
            let Some(object) = object.filter(|object| with_uncertain || !object.uncertain) else {
                continue;
            };
            // An object leaves out only its own template. What another object uses as one may be
            // placed here. ~keep
            //
            // The messages of an uncertain object are alternatives, so there each one leaves out only
            // what it names itself, and a patch leaves out nothing. ~keep
            let shared: HashSet<&u64> = object
                .messages
                .values()
                .filter(|_| !object.uncertain)
                .flat_map(|message| &message.templates)
                .collect();
            let mut place = |identifier: &u64| {
                if placed.insert(*identifier) {
                    pending.push(*identifier);
                }
            };
            for message in object.messages.values() {
                let own: HashSet<&u64> = message.templates.iter().collect();
                for identifier in &message.held {
                    budget.step()?;
                    if !shared.contains(identifier) && !own.contains(identifier) {
                        place(identifier);
                    }
                }
            }
            for identifier in &object.patched {
                budget.step()?;
                place(identifier);
            }
        }
        Ok(placed)
    }

    /// Take the files of each placed media object from the first of its fields that leads to one.
    fn placed_files(
        &self,
        files: &HashMap<u64, DataFile>,
        placed: &HashSet<u64>,
        maybe_placed: &HashSet<u64>,
    ) -> Found {
        let mut media: Vec<_> = self
            .0
            .iter()
            .filter(|(identifier, object)| object.is_media() && maybe_placed.contains(identifier))
            .collect();
        media.sort_by_key(|(_, object)| object.position);
        let (certain, unresolved): (Vec<_>, Vec<_>) = media
            .into_iter()
            .partition(|(identifier, object)| !object.uncertain && placed.contains(identifier));
        let mut found = Found {
            unresolved: unresolved.len(),
            ..Default::default()
        };
        let mut paths = Vec::new();
        let messages = certain.iter().flat_map(|(_, object)| object.messages.values());
        for fields in messages.filter_map(|message| message.media.as_ref()) {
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
        found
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
fn package_files<R: Read + Seek>(
    metadata: &[u8],
    data_folder: &str,
    archive: &Package<R>,
    budget: &mut SecurityBudget,
) -> Result<HashMap<u64, DataFile>> {
    let mut files = HashMap::new();
    for_each_record(metadata, budget, |record, budget| {
        if record.messages.iter().any(|message| record.is_patch(message)) {
            return Err(XbergError::parsing(
                "the list of files holds edits that Xberg cannot apply",
            ));
        }
        let is_list = |message: &&RecordMessage<'_>| message.object_type == PACKAGE_METADATA_TYPE;
        let Some(list) = record.messages.iter().rfind(is_list) else {
            return Ok(());
        };
        // A later list replaces an earlier one, so a file it leaves out is gone. ~keep
        files = HashMap::new();
        let package = parse_proto_fields(list.payload, budget)?;
        let entries = field_bytes(&package, field::PACKAGE_DATA);
        for data in entries {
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

/// Call `visit` with every record of a decoded IWA stream.
fn for_each_record(
    data: &[u8],
    budget: &mut SecurityBudget,
    mut visit: impl FnMut(Record<'_>, &mut SecurityBudget) -> Result<()>,
) -> Result<()> {
    let mut position = 0usize;
    while position < data.len() {
        budget.step()?;
        let references = iwa_message_references(data, position, budget)?;
        let (identifier, should_merge, infos) = parse_iwa_segment_header(data, &mut position, budget)?;
        let mut messages = Vec::with_capacity(infos.len());
        for (info, held) in infos.into_iter().zip(references) {
            let end = checked_end(position, info.payload_length, data.len(), "IWA object payload")?;
            messages.push(RecordMessage {
                object_type: info.object_type,
                held,
                payload: &data[position..end],
            });
            position = end;
        }
        let record = Record {
            identifier,
            should_merge,
            messages,
        };
        visit(record, budget)?;
    }
    Ok(())
}

/// Read one file and tell its type. `None` for a picture, and, with a warning, for a file that is
/// empty, over a limit or of no known type.
fn read_file<R: Read + Seek>(
    archive: &mut Package<R>,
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
    let before = archive.decompressed();
    let bytes = match archive.read_member_within(path, ceiling) {
        Ok(bytes) => bytes.unwrap_or_default(),
        Err(error) => {
            // What was decompressed before the read failed counts as well. ~keep
            if let Some(budget) = shared {
                let read = usize::try_from(archive.decompressed() - before).unwrap_or(usize::MAX);
                // Capped at what is left, so the charge cannot be refused. ~keep
                let _ = budget.charge_decompressed(read.min(budget.remaining_decompressed()));
            }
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

#[cfg(all(test, async_native))]
mod offload_tests {
    use super::*;

    #[test]
    fn attachment_discovery_on_shared_runtime_returns_the_charged_package() {
        let content = include_bytes!("../../../tests/fixtures/iwork/embedded.pages");
        let DiscoveredAttachments {
            mut archive,
            paths,
            scan_thread,
        } = crate::core::runtime::block_on_shared_runtime(async {
            let limits = SecurityLimits::default();
            let mut warnings = Vec::new();
            assert!(crate::core::runtime::current_global_runtime().is_some());
            assert!(!crate::core::runtime::is_in_blocking_work());
            discover_attachments(content, IworkApp::Pages, &limits, None, &mut warnings)
                .await
                .expect("discovery worker completed")
                .expect("fixture attachments were discovered")
        })
        .expect("shared runtime");
        assert_ne!(scan_thread, std::thread::current().id());
        assert_eq!(paths, ["Data/Pages attachment-1.pdf"]);
        let discovery_bytes = archive.decompressed();
        assert!(discovery_bytes > 0);
        let member = archive
            .read_member_within(&paths[0], SecurityLimits::default().max_content_size as u64)
            .expect("same package can read the referenced child")
            .expect("child exists");
        assert!(member.starts_with(b"%PDF-"));
        assert_eq!(archive.decompressed(), discovery_bytes + member.len() as u64);
    }

    #[test]
    fn attachment_discovery_reuses_the_current_blocking_worker() {
        use crate::core::runtime::{block_on_shared_runtime, current_global_runtime, run_blocking};

        let content = include_bytes!("../../../tests/fixtures/iwork/embedded.pages");
        block_on_shared_runtime(async {
            let runtime = current_global_runtime().expect("shared runtime");
            let handle = runtime.clone();
            run_blocking(&runtime, None, move |cancel| {
                handle.block_on(async {
                    let limits = SecurityLimits::default();
                    let mut warnings = Vec::new();
                    let found =
                        discover_attachments(content, IworkApp::Pages, &limits, cancel, &mut warnings).await??;
                    assert_eq!(found.scan_thread, std::thread::current().id());
                    assert_eq!(found.paths, ["Data/Pages attachment-1.pdf"]);
                    Ok(())
                })
            })
            .await
            .expect("registry-style blocking work");
        })
        .expect("shared runtime");
    }
}
