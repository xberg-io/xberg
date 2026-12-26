//! PDF embedded file (portfolio/attachment) extraction.
//!
//! Attachments are listed from the document extraction already opened, so reading the objects
//! is bounded by the limits of that open.
//!
//! Attachment streams are listed first and inflated one at a time, each with an output limit of
//! `min(max_compression_ratio x compressed size, max_embedded_file_bytes)`, so a Flate bomb is
//! cut off at the limit instead of being fully inflated before the caps are applied.
//!
//! PDFs can contain file attachments via the `/Names` → `/EmbeddedFiles` name tree
//! in the document catalog. This module extracts those files, detects their MIME
//! type, and returns them as `ArchiveEntry` values for recursive processing.

#[cfg(feature = "tokio-runtime")]
use crate::extractors::security::SecurityLimits;
#[cfg(feature = "tokio-runtime")]
use crate::pdf::object_graph::{self, NativeObjectGraph, ObjectGraph};
#[cfg(feature = "tokio-runtime")]
use crate::types::{ArchiveEntry, ProcessingWarning};
#[cfg(feature = "tokio-runtime")]
use lopdf::Object;
#[cfg(feature = "tokio-runtime")]
use std::borrow::Cow;
#[cfg(feature = "tokio-runtime")]
use std::ops::ControlFlow;

/// Maximum recursion depth when walking the `/EmbeddedFiles` name tree's `/Kids`
/// chain. Mirrors `bookmarks.rs`'s `MAX_NAME_TREE_DEPTH`: without a depth cap, a
/// name-tree node whose `/Kids` array references one of its own ancestors (or
/// itself) makes `collect_from_name_tree` recurse without ever returning, which
/// overflows the stack and aborts the whole process — unlike an ordinary panic,
/// a stack overflow cannot be caught with `catch_unwind`.
#[cfg(feature = "tokio-runtime")]
const MAX_EMBEDDED_NAME_TREE_DEPTH: usize = 50;

/// Maximum number of name-tree nodes visited in total, independent of depth, so
/// a wide (rather than deep) malformed tree cannot force unbounded work either.
#[cfg(feature = "tokio-runtime")]
const MAX_EMBEDDED_NAME_TREE_NODES: usize = 500;

/// The type that names no format.
#[cfg(feature = "tokio-runtime")]
const OCTET_STREAM_MIME_TYPE: &str = "application/octet-stream";

/// Embedded file descriptor extracted from the PDF name tree.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EmbeddedFile {
    /// The filename as stored in the PDF name tree.
    pub name: String,
    /// File bytes from the embedded stream, decompressed up to the configured caps.
    pub data: Vec<u8>,
    /// Compressed byte count of the original stream (before decompression).
    ///
    /// Used by callers to compute the decompression ratio and detect zip-bomb-style
    /// attacks that embed a tiny compressed stream expanding to gigabytes of data.
    pub compressed_size: usize,
    /// MIME type if specified in the filespec, otherwise `None`.
    pub mime_type: Option<String>,
}

/// How an attachment stream's bytes are encoded.
#[cfg(feature = "tokio-runtime")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamEncoding {
    Identity,
    Flate,
    /// Any other filter chain, or a Flate stream with a predictor; decoded by lopdf.
    Other,
}

/// An attachment stream as stored, not yet decoded.
#[cfg(feature = "tokio-runtime")]
struct AttachmentSource {
    name: String,
    mime_type: Option<String>,
    encoded: Vec<u8>,
    /// The stream dictionary, which lopdf needs for [`StreamEncoding::Other`].
    dict: lopdf::Dictionary,
    encoding: StreamEncoding,
}

/// The caps an attachment is decoded under.
#[cfg(feature = "tokio-runtime")]
#[derive(Clone, Copy)]
struct AttachmentLimits {
    max_ratio: usize,
    max_embedded_file_bytes: Option<u64>,
}

/// Bounds on the attachment collection walk before any stream content is cloned.
#[cfg(feature = "tokio-runtime")]
#[derive(Clone, Copy)]
struct AttachmentCollectionLimits {
    max_entries: usize,
    max_encoded_bytes: usize,
}

#[cfg(feature = "tokio-runtime")]
impl AttachmentCollectionLimits {
    fn from_config(config: &crate::core::config::ExtractionConfig) -> Self {
        let default = SecurityLimits::default();
        let limits = config.security_limits.as_ref().unwrap_or(&default);
        Self {
            max_entries: limits.max_files_in_archive,
            max_encoded_bytes: limits.max_archive_size,
        }
    }
}

/// Running accounting for the name-tree walk, carrying the one warning a limit hit produces.
#[cfg(feature = "tokio-runtime")]
struct CollectionBudget {
    limits: AttachmentCollectionLimits,
    entries_seen: usize,
    encoded_bytes: usize,
    stopped: bool,
    warning: Option<ProcessingWarning>,
}

#[cfg(feature = "tokio-runtime")]
impl CollectionBudget {
    fn new(limits: AttachmentCollectionLimits) -> Self {
        Self {
            limits,
            entries_seen: 0,
            encoded_bytes: 0,
            stopped: false,
            warning: None,
        }
    }

    fn stop_with_warning(&mut self, message: String) {
        if self.warning.is_none() {
            self.warning = Some(ProcessingWarning {
                source: Cow::Borrowed("pdf_embedded_files"),
                message: Cow::Owned(message),
            });
        }
        self.stopped = true;
    }

    fn reserve_entry(&mut self) -> bool {
        if self.entries_seen >= self.limits.max_entries {
            self.stop_with_warning(format!(
                "Skipped remaining embedded files: max_files_in_archive ({}) reached",
                self.limits.max_entries
            ));
            return false;
        }
        self.entries_seen += 1;
        true
    }

    fn reserve_encoded_bytes(&mut self, bytes: usize) -> bool {
        let Some(total) = self.encoded_bytes.checked_add(bytes) else {
            self.stop_with_warning(format!(
                "Skipped remaining embedded files: aggregate encoded size exceeds max_archive_size ({} bytes)",
                self.limits.max_encoded_bytes
            ));
            return false;
        };
        if total > self.limits.max_encoded_bytes {
            self.stop_with_warning(format!(
                "Skipped remaining embedded files: aggregate encoded size exceeds max_archive_size ({} bytes)",
                self.limits.max_encoded_bytes
            ));
            return false;
        }
        self.encoded_bytes = total;
        true
    }
}

/// The attachments of one document, listed but not decoded.
#[cfg(feature = "tokio-runtime")]
#[derive(Default)]
pub(crate) struct AttachmentSources {
    sources: Vec<AttachmentSource>,
    warnings: Vec<ProcessingWarning>,
}

/// List the attachments of the opened `document`. A document that is encrypted and was not
/// authenticated lists none, as its attachment streams are still ciphertext.
#[cfg(feature = "tokio-runtime")]
pub(crate) fn collect_embedded_files(
    document: &xberg_native_pdf::PdfDocument,
    config: &crate::core::config::ExtractionConfig,
) -> AttachmentSources {
    if config.max_archive_depth == 0 || !document.is_authenticated() {
        return AttachmentSources::default();
    }
    let limits = AttachmentCollectionLimits::from_config(config);
    let graph = ListingGraph::new(document);
    let (sources, limit_warning) = collect_attachment_sources(&graph, limits);
    let warnings = limit_warning.into_iter().chain(graph.load_warning()).collect();
    AttachmentSources { sources, warnings }
}

/// A [`NativeObjectGraph`] that keeps the first load failure, which the [`ObjectGraph`] methods
/// report only as `None`.
#[cfg(feature = "tokio-runtime")]
struct ListingGraph<'a> {
    document: &'a xberg_native_pdf::PdfDocument,
    graph: NativeObjectGraph<'a>,
    load_error: std::cell::RefCell<Option<String>>,
}

#[cfg(feature = "tokio-runtime")]
impl<'a> ListingGraph<'a> {
    fn new(document: &'a xberg_native_pdf::PdfDocument) -> Self {
        Self {
            document,
            graph: NativeObjectGraph::new(document),
            load_error: std::cell::RefCell::new(None),
        }
    }

    /// `loaded`, after recording why the object `id` could not be loaded when it is `None`.
    fn noting_failure<T>(&self, (number, generation): lopdf::ObjectId, loaded: Option<T>) -> Option<T> {
        if loaded.is_none() {
            let reference = xberg_native_pdf::object::ObjectRef::new(number, generation);
            if let Err(error) = self.document.load_object(reference) {
                self.load_error.borrow_mut().get_or_insert_with(|| error.to_string());
            }
        }
        loaded
    }

    fn load_warning(&self) -> Option<ProcessingWarning> {
        self.load_error.borrow().as_ref().map(|error| ProcessingWarning {
            source: Cow::Borrowed("pdf_embedded_files"),
            message: Cow::Owned(format!(
                "Embedded files may be missing: a PDF object could not be loaded: {error}"
            )),
        })
    }
}

#[cfg(feature = "tokio-runtime")]
impl ObjectGraph for ListingGraph<'_> {
    fn trailer_entry(&self, key: &[u8]) -> Option<Object> {
        self.graph.trailer_entry(key)
    }

    fn stored_object(&self, id: lopdf::ObjectId) -> Option<Object> {
        self.noting_failure(id, self.graph.stored_object(id))
    }

    fn stored_stream(&self, id: lopdf::ObjectId) -> Option<(lopdf::Dictionary, bytes::Bytes)> {
        self.noting_failure(id, self.graph.stored_stream(id))
    }

    fn object_count(&self) -> usize {
        self.graph.object_count()
    }

    fn xref_start(&self) -> usize {
        self.graph.xref_start()
    }
}

/// List the attachment streams of a PDF's object graph, without decoding them.
///
/// Walks the `/Names` → `/EmbeddedFiles` name tree in the catalog.
/// Returns an empty `Vec` if the document has no embedded files.
#[cfg(feature = "tokio-runtime")]
fn collect_attachment_sources<G: ObjectGraph>(
    document: &G,
    limits: AttachmentCollectionLimits,
) -> (Vec<AttachmentSource>, Option<ProcessingWarning>) {
    let mut files = Vec::new();
    let Some(ef_dict) = embedded_files_name_tree(document) else {
        return (files, None);
    };

    let mut visited_nodes = 0usize;
    let mut budget = CollectionBudget::new(limits);
    collect_from_name_tree(document, &ef_dict, &mut files, &mut visited_nodes, 0, &mut budget);

    (files, budget.warning)
}

#[cfg(feature = "tokio-runtime")]
fn embedded_files_name_tree<G: ObjectGraph>(document: &G) -> Option<lopdf::Dictionary> {
    let catalog = object_graph::catalog(document)?;
    let names_obj = resolve_object(document, catalog.get(b"Names").ok()?);
    let Some(Object::Dictionary(names_dict)) = names_obj else {
        return None;
    };
    match resolve_object(document, names_dict.get(b"EmbeddedFiles").ok()?) {
        Some(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    }
}

/// Recursively collect embedded files from a PDF name tree node.
///
/// Traversal is bounded by both `depth` and `visited_nodes` (see
/// `MAX_EMBEDDED_NAME_TREE_DEPTH`/`MAX_EMBEDDED_NAME_TREE_NODES`) so a
/// malformed or cyclic `/Kids` chain cannot recurse indefinitely.
#[cfg(feature = "tokio-runtime")]
fn collect_from_name_tree<G: ObjectGraph>(
    document: &G,
    dict: &lopdf::Dictionary,
    files: &mut Vec<AttachmentSource>,
    visited_nodes: &mut usize,
    depth: usize,
    budget: &mut CollectionBudget,
) {
    if budget.stopped || depth > MAX_EMBEDDED_NAME_TREE_DEPTH || *visited_nodes >= MAX_EMBEDDED_NAME_TREE_NODES {
        return;
    }
    *visited_nodes += 1;

    if let Ok(Object::Array(names_arr)) = dict.get(b"Names") {
        let mut i = 0;
        while i + 1 < names_arr.len() {
            if !budget.reserve_entry() {
                return;
            }
            let name = match &names_arr[i] {
                Object::String(bytes, _) => String::from_utf8_lossy(bytes).into_owned(),
                _ => {
                    i += 2;
                    continue;
                }
            };

            let filespec = resolve_object(document, &names_arr[i + 1]);
            if let Some(Object::Dictionary(fs_dict)) = filespec
                && let Some(ef) = attachment_from_filespec(document, &name, &fs_dict, budget)
            {
                files.push(ef);
            }
            if budget.stopped {
                return;
            }

            i += 2;
        }
    }

    if let Ok(Object::Array(kids)) = dict.get(b"Kids") {
        for kid in kids {
            if budget.stopped || *visited_nodes >= MAX_EMBEDDED_NAME_TREE_NODES {
                break;
            }
            let kid_obj = resolve_object(document, kid);
            if let Some(Object::Dictionary(kid_dict)) = kid_obj {
                collect_from_name_tree(document, &kid_dict, files, visited_nodes, depth + 1, budget);
            }
        }
    }
}

/// Extract an embedded file from a filespec dictionary.
///
/// The filespec has:
/// - `/UF` or `/F`: display filename
/// - `/EF` → `/F`: reference to the embedded file stream
/// - `/AFRelationship`: optional relationship type
#[cfg(feature = "tokio-runtime")]
fn attachment_from_filespec<G: ObjectGraph>(
    document: &G,
    tree_name: &str,
    fs_dict: &lopdf::Dictionary,
    budget: &mut CollectionBudget,
) -> Option<AttachmentSource> {
    let display_name = fs_dict
        .get(b"UF")
        .or_else(|_| fs_dict.get(b"F"))
        .ok()
        .and_then(|obj| match obj {
            Object::String(bytes, _) => Some(String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        })
        .unwrap_or_else(|| tree_name.to_string());

    let ef_obj = resolve_object(document, fs_dict.get(b"EF").ok()?)?;
    let ef_dict = match ef_obj {
        Object::Dictionary(d) => d,
        _ => return None,
    };

    let stream_obj = ef_dict.get(b"F").or_else(|_| ef_dict.get(b"UF")).ok()?;
    let stream_id = stream_obj.as_reference().ok()?;

    let (stream_dict, content) = object_graph::get_stream(document, stream_id)?;
    if !budget.reserve_encoded_bytes(content.len()) {
        return None;
    }

    let encoding = stream_encoding(&stream_dict);

    let mime_type = stream_dict
        .get(b"Subtype")
        .ok()
        .and_then(|obj| obj.as_name().ok())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .or_else(|| {
            std::path::Path::new(&display_name)
                .extension()
                .and_then(|ext| ext.to_str())
                .and_then(|ext| mime_guess::from_ext(ext).first())
                .map(|m| m.to_string())
        });

    Some(AttachmentSource {
        name: display_name,
        mime_type,
        encoded: content.to_vec(),
        dict: stream_dict,
        encoding,
    })
}

/// The encoding of a stream: [`StreamEncoding::Identity`] without a filter, [`StreamEncoding::Flate`]
/// for a lone `FlateDecode` without a predictor, [`StreamEncoding::Other`] for anything else.
#[cfg(feature = "tokio-runtime")]
fn stream_encoding(dict: &lopdf::Dictionary) -> StreamEncoding {
    let is_flate = |name: &[u8]| matches!(name, b"FlateDecode" | b"Fl");
    let encoding = match dict.get(b"Filter") {
        Err(_) => StreamEncoding::Identity,
        Ok(Object::Name(name)) if is_flate(name) => StreamEncoding::Flate,
        Ok(Object::Array(filters)) => match filters.as_slice() {
            [] => StreamEncoding::Identity,
            [Object::Name(name)] if is_flate(name) => StreamEncoding::Flate,
            _ => return StreamEncoding::Other,
        },
        Ok(_) => return StreamEncoding::Other,
    };
    let has_predictor = |params: &Object| matches!(params, Object::Dictionary(d) if d.get(b"Predictor").ok().and_then(|p| p.as_i64().ok()).is_some_and(|p| p > 1));
    let predictor = match dict.get(b"DecodeParms") {
        Ok(Object::Array(params)) => params.iter().any(has_predictor),
        Ok(params) => has_predictor(params),
        Err(_) => false,
    };
    if predictor { StreamEncoding::Other } else { encoding }
}

/// Decode `source`. A plain Flate stream is inflated to an output limit of
/// `min(ratio x compressed, cap)` plus one byte, enough to tell that the limit was exceeded
/// without producing the rest. Any other filter chain goes through lopdf under the same output
/// limit, and is attempted only when the compressed length is within the byte cap.
#[cfg(feature = "tokio-runtime")]
fn decode_attachment(source: AttachmentSource, limits: &AttachmentLimits) -> Result<EmbeddedFile, ProcessingWarning> {
    use std::io::Read;

    let AttachmentSource {
        name,
        mime_type,
        encoded,
        dict,
        encoding,
    } = source;
    let compressed_size = encoded.len();
    let ratio_limit = (compressed_size > 0).then(|| (limits.max_ratio as u64).saturating_mul(compressed_size as u64));
    let limit = [ratio_limit, limits.max_embedded_file_bytes]
        .into_iter()
        .flatten()
        .min();

    let data = match encoding {
        StreamEncoding::Identity => encoded,
        StreamEncoding::Flate => {
            let reader = flate2::read::ZlibDecoder::new(encoded.as_slice());
            let mut data = Vec::new();
            let read = match limit {
                Some(limit) => reader.take(limit.saturating_add(1)).read_to_end(&mut data),
                None => {
                    let mut reader = reader;
                    reader.read_to_end(&mut data)
                }
            };
            if read.is_err() {
                encoded
            } else if let Some(limit) = limit.filter(|&limit| data.len() as u64 > limit) {
                return Err(limit_reached_warning(
                    &name,
                    compressed_size,
                    data.len(),
                    limits,
                    ratio_limit.is_some_and(|ratio| ratio == limit),
                ));
            } else {
                data
            }
        }
        StreamEncoding::Other => {
            if let Some(cap) = limits.max_embedded_file_bytes
                && compressed_size as u64 > cap
            {
                return Err(ProcessingWarning {
                    source: Cow::Borrowed("pdf_embedded_files"),
                    message: Cow::Owned(format!(
                        "Skipped embedded file '{name}': size {compressed_size} bytes exceeds cap {cap} bytes"
                    )),
                });
            }
            let stream = lopdf::Stream::new(dict, encoded);
            let decoded = match limit {
                Some(limit) => stream.decompressed_content_with_limit(usize::try_from(limit).unwrap_or(usize::MAX)),
                None => stream.decompressed_content(),
            };
            match decoded {
                Ok(data) => data,
                Err(lopdf::Error::Decompress(lopdf::DecompressError::MemoryLimitExceeded { limit: stopped_at })) => {
                    return Err(limit_reached_warning(
                        &name,
                        compressed_size,
                        stopped_at,
                        limits,
                        ratio_limit.is_some_and(|ratio| Some(ratio) == limit),
                    ));
                }
                Err(_) => stream.content.clone(),
            }
        }
    };

    let file = EmbeddedFile {
        name,
        data,
        compressed_size,
        mime_type,
    };
    match embedded_file_skip_warning(&file, limits.max_ratio, limits.max_embedded_file_bytes) {
        Some(warning) => Err(warning),
        None => Ok(file),
    }
}

/// The skip warning for a stream whose bounded decode reached its output limit: the real
/// decoded size is unknown, so it reports the limit and where decoding stopped.
#[cfg(feature = "tokio-runtime")]
fn limit_reached_warning(
    name: &str,
    compressed_size: usize,
    stopped_at: usize,
    limits: &AttachmentLimits,
    ratio_was_binding: bool,
) -> ProcessingWarning {
    let message = match limits.max_embedded_file_bytes {
        Some(cap) if !ratio_was_binding => {
            format!("Skipped embedded file '{name}': size exceeds cap {cap} bytes (decoding stopped at {stopped_at} B)")
        }
        _ => format!(
            "Skipped embedded file '{name}': decompression ratio exceeds limit {}x \
             (compressed {compressed_size} B, decoding stopped at {stopped_at} B)",
            limits.max_ratio
        ),
    };
    ProcessingWarning {
        source: Cow::Borrowed("pdf_embedded_files"),
        message: Cow::Owned(message),
    }
}

/// Resolve a PDF object through references.
#[cfg(feature = "tokio-runtime")]
fn resolve_object<G: ObjectGraph>(document: &G, obj: &Object) -> Option<Object> {
    object_graph::dereference(document, obj).map(|(_, object)| object.into_owned())
}

/// Check an embedded file against the decompression-ratio and size caps.
///
/// Returns the warning to record when the file must be skipped, or `None` when
/// it is eligible for extraction.
#[cfg(feature = "tokio-runtime")]
fn embedded_file_skip_warning(
    file: &EmbeddedFile,
    max_ratio: usize,
    max_embedded_file_bytes: Option<u64>,
) -> Option<ProcessingWarning> {
    if file.compressed_size > 0 {
        let ratio = file.data.len() as f64 / file.compressed_size as f64;
        if ratio > max_ratio as f64 {
            return Some(ProcessingWarning {
                source: Cow::Borrowed("pdf_embedded_files"),
                message: Cow::Owned(format!(
                    "Skipped embedded file '{}': decompression ratio {:.0}x exceeds limit {}x \
                     (compressed {} B → decompressed {} B)",
                    file.name,
                    ratio,
                    max_ratio,
                    file.compressed_size,
                    file.data.len(),
                )),
            });
        }
    }

    if max_embedded_file_bytes.is_some_and(|cap| file.data.len() as u64 > cap) {
        let cap = max_embedded_file_bytes.unwrap_or(0);
        return Some(ProcessingWarning {
            source: Cow::Borrowed("pdf_embedded_files"),
            message: Cow::Owned(format!(
                "Skipped embedded file '{}': size {} bytes exceeds cap {} bytes",
                file.name,
                file.data.len(),
                cap,
            )),
        });
    }

    None
}

/// Recursively process the attachments [`collect_embedded_files`] listed.
///
/// Returns `(children, warnings)`. The children are `ArchiveEntry` values
/// suitable for attaching to `InternalDocument.children`.
///
/// Every stream inflate runs on the blocking pool, and attachments are inflated one at a time
/// under [`AttachmentLimits`].
#[cfg(feature = "tokio-runtime")]
pub(crate) async fn process_embedded_files(
    attachments: AttachmentSources,
    config: &crate::core::config::ExtractionConfig,
) -> (Vec<ArchiveEntry>, Vec<ProcessingWarning>) {
    let mut children = Vec::new();
    let AttachmentSources { sources, mut warnings } = attachments;
    if sources.is_empty() {
        return (children, warnings);
    }

    let mut child_config = config.child_for_container();
    if let Some(token) = child_config.runtime.cancel_token.as_mut() {
        token.pdf_page_limit = None;
    }

    let limits = AttachmentLimits {
        max_ratio: config
            .security_limits
            .as_ref()
            .map(|sl| sl.max_compression_ratio)
            .unwrap_or(100),
        max_embedded_file_bytes: config.max_embedded_file_bytes,
    };

    for source in sources {
        if crate::extractors::security::is_cancelled(config) {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("pdf_embedded_files"),
                message: Cow::Borrowed("Extraction cancelled; remaining embedded files were not processed"),
            });
            break;
        }

        let name = source.name.clone();
        let decoded = match run_blocking_work(move || decode_attachment(source, &limits)).await {
            Ok(decoded) => decoded,
            Err(error) => {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("pdf_embedded_files"),
                    message: Cow::Owned(format!("Skipped embedded file '{name}': decoding failed: {error}")),
                });
                continue;
            }
        };
        let file = match decoded {
            Ok(file) => file,
            Err(warning) => {
                warnings.push(warning);
                continue;
            }
        };

        if process_attachment(file, &child_config, &mut children, &mut warnings)
            .await
            .is_break()
        {
            break;
        }
    }

    (children, warnings)
}

/// Extract one attachment into `children`. `Break` once the output budget the attachments
/// share is exhausted.
#[cfg(feature = "tokio-runtime")]
async fn process_attachment(
    file: EmbeddedFile,
    child_config: &crate::core::config::ExtractionConfig,
    children: &mut Vec<ArchiveEntry>,
    warnings: &mut Vec<ProcessingWarning>,
) -> ControlFlow<()> {
    let declared = file.mime_type.filter(|mime| mime != OCTET_STREAM_MIME_TYPE);
    let Some(mime) = declared.or_else(|| undeclared_mime_type(&file.name, &file.data, child_config)) else {
        warnings.push(ProcessingWarning {
            source: Cow::Borrowed("pdf_embedded_files"),
            message: Cow::Owned(format!(
                "Skipped embedded file '{}': its file type was not recognised",
                file.name
            )),
        });
        return ControlFlow::Continue(());
    };

    match crate::core::extractor::extract_bytes(&file.data, &mime, child_config).await {
        Ok(result) => {
            if let Err(error) = crate::extractors::security::charge_child_output(child_config, result.content.len()) {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed("pdf_embedded_files"),
                    message: Cow::Owned(format!(
                        "Skipped '{}' and the remaining embedded files: extracted output across the container \
                         exceeds the max_content_size budget ({error})",
                        file.name
                    )),
                });
                return ControlFlow::Break(());
            }
            children.push(ArchiveEntry {
                path: file.name,
                mime_type: mime,
                result: Box::new(result),
            });
        }
        Err(e) => {
            warnings.push(ProcessingWarning {
                source: Cow::Borrowed("pdf_embedded_files"),
                message: Cow::Owned(format!("Failed to extract embedded '{}': {}", file.name, e)),
            });
        }
    }
    ControlFlow::Continue(())
}

/// The type of an attachment that declares none: what its file name says, else what its bytes
/// show. The name comes first because content detection cannot tell textual formats apart.
#[cfg(feature = "tokio-runtime")]
fn undeclared_mime_type(name: &str, data: &[u8], config: &crate::core::config::ExtractionConfig) -> Option<String> {
    use crate::core::mime;

    let known = |mime: &String| mime != OCTET_STREAM_MIME_TYPE;
    mime::detect_mime_type(name, false).ok().filter(known).or_else(|| {
        let limits = config.security_limits.clone().unwrap_or_default();
        mime::detect_mime_type_from_bytes_with_limits(data, &limits)
            .ok()
            .filter(known)
    })
}

/// Run synchronous work on the blocking pool.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
async fn run_blocking_work<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    tokio::task::spawn_blocking(work).await
}

/// wasm32 has no tokio runtime, so `spawn_blocking` panics there and leaves the extract promise
/// pending forever; the work runs inline on the single thread instead. ~keep
#[cfg(all(feature = "tokio-runtime", target_arch = "wasm32"))]
async fn run_blocking_work<T>(work: impl FnOnce() -> T) -> Result<T, std::convert::Infallible> {
    Ok(work())
}

#[cfg(all(test, feature = "tokio-runtime"))]
mod tests;
