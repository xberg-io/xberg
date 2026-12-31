//! Opening and decryption; page and document classification lives in `classify.rs`.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::*;
use crate::object::StreamFilterOptions;
use crate::xref_reconstruction::RecoveredObjects;

struct InitialXref {
    xref: CrossRefTable,
    trailer: Object,
    xref_reconstructed: bool,
    synthetic_objects: RecoveredObjects,
}

/// Pages of extracted characters kept by `page_chars_cache`. Each reader of a
/// page's characters (span postprocessing, the table decimal stamp, ruled-cell
/// repair, decimal-power evidence) reads them while the pass is still on that
/// page, and the passes sweep the document one after another, so an entry is
/// next wanted a whole sweep later. Two entries cover the current page and the
/// one a reader looks back to; each entry holds every glyph of a page. ~keep
pub(crate) const PAGE_CHARS_CACHE_ENTRIES: usize = 2;

/// Pages of decoded content streams kept by `page_content_cache`.
const PAGE_CONTENT_CACHE_ENTRIES: usize = 64;

/// Pages of annotation summaries kept by `page_annotations_cache`.
const PAGE_ANNOTATIONS_CACHE_ENTRIES: usize = 16;

/// Bytes of decoded content streams kept by `page_content_cache`. Vector-heavy
/// pages decode to tens of megabytes each, so 64 of them alone could hold
/// gigabytes; a page that misses decodes again to the same bytes. ~keep
pub(crate) const PAGE_CONTENT_CACHE_MAX_BYTES: usize = 128 * 1024 * 1024;

/// Bytes of decoded images `form_xobject_images_cache` holds. The entry bound alone let each
/// entry keep every raster of its Form; a Form that misses decodes again (pdf_oxide #2658). ~keep
pub(super) const FORM_IMAGES_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// What one `form_xobject_images_cache` entry keeps alive: the image records and their bytes.
pub(super) fn form_images_bytes(images: &[crate::extractors::PdfImage]) -> usize {
    images
        .iter()
        .map(|image| {
            let buffers = image.retained_image_buffer_bytes().unwrap_or(u64::MAX);
            size_of::<crate::extractors::PdfImage>().saturating_add(usize::try_from(buffers).unwrap_or(usize::MAX))
        })
        .fold(0, usize::saturating_add)
}

/// Upper bound on the filters one stream may name; real PDFs chain two or three.
const MAX_STREAM_FILTERS: usize = 32;

/// Per ISO 32000-2:2020 Section 7.6.3, object streams (/Type /ObjStm) and cross-reference streams
/// (/Type /XRef) shall NOT be encrypted; decrypting one fails on the AES block size. The object
/// stream reader still tries decryption when the plain bytes do not parse. ~keep
fn is_never_encrypted_stream(stream: &Object) -> bool {
    matches!(stream, Object::Stream { dict, .. }
        if dict.get("Type").and_then(|t| t.as_name()).is_some_and(|name| name == "ObjStm" || name == "XRef"))
}

impl PdfDocument {
    /// Open a PDF document from in-memory bytes.
    ///
    /// This is the primary constructor for cases where
    /// the PDF data is already fully loaded in memory. This parses the PDF by
    /// wrapping the bytes in a memory reader and delegating to internal parsers.
    ///
    /// `data` is anything convertible into [`bytes::Bytes`]: a `Vec<u8>` is
    /// adopted without copying and a `Bytes` shares the caller's buffer, so the
    /// document never holds a second copy of the file.
    ///
    /// # Errors
    ///
    /// Returns an error if the PDF data is invalid, unsupported, or cannot be parsed.
    pub fn from_bytes(data: impl Into<bytes::Bytes>) -> Result<Self> {
        Self::from_bytes_with_limits(data, ResourceLimits::default())
    }

    /// [`Self::from_bytes`] with the resource limits the document applies to every stream it
    /// decodes, from the cross-reference streams read while opening onwards.
    ///
    /// # Errors
    ///
    /// Returns an error if the PDF data is invalid, unsupported, or cannot be parsed.
    pub fn from_bytes_with_limits(data: impl Into<bytes::Bytes>, limits: ResourceLimits) -> Result<Self> {
        Self::from_shared_bytes(data.into(), limits)
    }

    /// The [`ResourceLimits`] that the document was opened with.
    #[doc(hidden)]
    pub fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Whether [`RenderWork`](crate::limits::RenderWork) limits a render of the page of index `page` now.
    #[doc(hidden)]
    pub fn limits_render_work(&self, page: usize) -> bool {
        let work = self.limits.render_work.as_ref();
        work.is_some_and(|work| work.left(page).is_some())
    }

    /// Decode a stream object under this document's [`ResourceLimits`].
    ///
    /// The bytes are decoded as they are held: nothing is decrypted here, since a stream loaded
    /// from this document is already plain.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] when the decoded data passes a limit, and the errors of
    /// [`Object::decode_stream_data`] otherwise.
    pub fn decode_stream(&self, stream_obj: &Object) -> Result<Vec<u8>> {
        stream_obj.decode_stream_data_with_limits(&self.limits)
    }

    #[tracing::instrument(name = "pdf.from_bytes", skip_all, fields(bytes = data.len()))]
    fn from_shared_bytes(data: bytes::Bytes, limits: ResourceLimits) -> Result<Self> {
        let warning_sink = crate::extractors::warnings::WarningSink::new();
        let _warnings = warning_sink.enter();
        match Self::open_from_bytes_inner(data, warning_sink, limits) {
            Ok(document) => Ok(document),
            Err(error) => {
                trace_open_error(&error);
                Err(error)
            }
        }
    }

    /// Open a PDF document from a file path.
    ///
    /// Reads the entire file into memory, then parses the PDF structure.
    /// This is the standard constructor for desktop/server environments.
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The file cannot be opened or read
    /// - The PDF header is invalid
    /// - The cross-reference table is corrupted
    /// - The trailer dictionary is invalid
    ///
    /// # Example
    ///
    /// ```no_run
    /// use xberg_native_pdf::document::PdfDocument;
    ///
    /// let doc = PdfDocument::open("sample.pdf")?;
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    #[cfg(not(target_arch = "wasm32"))]
    #[tracing::instrument(name = "pdf.open", skip_all, fields(path = %path.as_ref().display()))]
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        // Read once and route through `from_bytes` so the in-memory
        // `source_bytes` field is populated. Path-loaded documents that
        // skip this lose access to APIs that re-read the bytes
        // (notably `compliance::convert_to_pdf_a`, which constructs a
        // `DocumentEditor` from `source_bytes` — an empty Vec breaks
        // it with `"Invalid PDF header: ... File is empty"`).
        //
        // The doc comment on this function already promised "Reads the
        // entire file into memory"; this is making it true. ~keep
        let data = match std::fs::read(path.as_ref()) {
            Ok(data) => data,
            Err(error) => {
                let error = Error::Io(error);
                trace_open_error(&error);
                return Err(error);
            }
        };
        Self::from_bytes(data)
    }

    /// Parse `data` into a document. The reader built here lives only for the
    /// header, xref and trailer parse; the finished document keeps the bytes and
    /// reads them by offset instead. ~keep
    fn open_from_bytes_inner(
        data: bytes::Bytes,
        warning_sink: crate::extractors::warnings::WarningSink,
        limits: ResourceLimits,
    ) -> Result<Self> {
        let mut reader = PdfReader::Memory(BufReader::new(Cursor::new(data)));
        // Parse header with lenient mode by default (handle PDFs with binary prefixes) ~keep
        let (major, minor, header_offset) = parse_header(&mut reader, true)?;
        let version = (major, minor);

        let InitialXref {
            mut xref,
            trailer,
            mut xref_reconstructed,
            mut synthetic_objects,
        } = Self::load_initial_xref_and_trailer(&mut reader, &limits)?;

        if header_offset > 0 {
            Self::adjust_xref_for_header_offset(&mut reader, &mut xref, &trailer, header_offset);
        }

        // Validate the /Root catalog is actually loadable. If not, the xref data is
        // corrupt despite parsing successfully — fall back to reconstruction. ~keep
        let (xref, trailer) = if validate_root_loadable(&mut reader, &xref, &trailer) {
            (xref, trailer)
        } else {
            crate::diagnostics::diag_warn!(target: LOG_TARGET, "Root object not loadable after xref parse, falling back to xref reconstruction");
            match Self::try_reconstruct_xref(&mut reader, &limits) {
                Ok((x, t, syn)) => {
                    xref_reconstructed = true;
                    synthetic_objects = syn;
                    (x, t)
                }
                Err(_) => (xref, trailer),
            }
        };

        let prepopulated_scan = Self::build_prepopulated_scan(&xref, xref_reconstructed);

        // The reader ends here: the document keeps the bytes and reads them by
        // offset, so nothing downstream shares a cursor. ~keep
        let PdfReader::Memory(buffered) = reader;
        let source_bytes = buffered.into_inner().into_inner();

        // Note: Encryption initialization was originally lazy, but decode_stream_with_encryption
        // only has &self access which prevents initialization.
        // We now initialize eagerly to ensure the handler is ready when needed. ~keep
        let document = Self::build_document(
            (source_bytes, version, xref, trailer),
            (header_offset, xref_reconstructed, prepopulated_scan),
            warning_sink,
            limits,
        );

        // Seed any SYNTHETIC recovery objects (a Catalog / page-tree root rebuilt
        // for a truncated file) into the object cache. They have no byte offset,
        // so `load_object` - which checks the cache before the xref - is the only
        // way to reach them. Done before encryption init so the /Root resolves. ~keep
        if !synthetic_objects.is_empty() {
            let mut cache = document.object_cache.lock_or_recover();
            for (obj_ref, obj) in synthetic_objects {
                cache.insert_pinned(obj_ref, obj);
            }
        }

        if let Err(error) = document.ensure_encryption_initialized() {
            trace_recoverable_pdf_error("initialize_encryption", &error);
            // We continue anyway, as it might just be an unsupported security handler
            // and maybe we can still read parts of the file (or fail later) ~keep
        }

        // After encryption init: the sweep caches every object it parses, and a cached object is
        // never decrypted again. ~keep
        document.recover_object_streams_if_reconstructed(); // GH#1774 ~keep

        Ok(document)
    }

    /// A reconstruction scan already located every uncompressed "N G obj" in
    /// the file, so a later full-file rescan (on the first object miss) would
    /// find nothing new. Pre-seed the scan-offset cache so that miss is O(1);
    /// only when reconstructed, since a normal (parsed) xref may be
    /// legitimately partial and the full scan is the intended recovery path. ~keep
    fn build_prepopulated_scan(xref: &CrossRefTable, xref_reconstructed: bool) -> Option<HashMap<u32, u64>> {
        if !xref_reconstructed {
            return None;
        }
        Some(
            xref.all_object_numbers()
                .filter_map(|id| {
                    xref.get(id).and_then(|e| {
                        (e.in_use && e.entry_type == crate::xref::XRefEntryType::Uncompressed).then_some((id, e.offset))
                    })
                })
                .collect(),
        )
    }

    fn load_initial_xref_and_trailer<R: Read + Seek>(reader: &mut R, limits: &ResourceLimits) -> Result<InitialXref> {
        let mut xref_reconstructed = false;
        let mut synthetic_objects = RecoveredObjects::new();

        let (xref, trailer) = match Self::try_open_regular(reader, limits) {
            Ok((xref, trailer)) => {
                // Success with regular parsing
                // However, if the xref is suspiciously small (< 5 entries), it's likely corrupted
                // Try reconstruction to get a complete table ~keep
                if xref.is_empty() {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET, "Regular xref parsing succeeded but table is empty, attempting reconstruction");
                    xref_reconstructed = true;
                    let (x, t, syn) = Self::try_reconstruct_xref(reader, limits)?;
                    synthetic_objects = syn;
                    (x, t)
                } else {
                    // A valid xref can have any number of entries (§7.5.4).
                    // Small xrefs (e.g. portfolio PDFs with 3-4 objects) are perfectly
                    // normal — don't trigger expensive full-file reconstruction for them. ~keep
                    (xref, trailer)
                }
            }
            Err(e) => {
                trace_xref_parse_failure(&e);
                match Self::try_reconstruct_xref(reader, limits) {
                    Ok((reconstructed_xref, reconstructed_trailer, syn)) => {
                        tracing::info!(target: LOG_TARGET, "Successfully reconstructed xref table");
                        xref_reconstructed = true;
                        synthetic_objects = syn;
                        (reconstructed_xref, reconstructed_trailer)
                    }
                    Err(recon_err) => {
                        crate::diagnostics::diag_warn!(
                            target: crate::LOG_TARGET_ROOT,
                            operation = "reconstruct_xref",
                            primary_error_code = e.telemetry_code(),
                            primary_error_offset = ?e.telemetry_offset(),
                            reconstruction_error_code = recon_err.telemetry_code(),
                            reconstruction_error_offset = ?recon_err.telemetry_offset(),
                            "xref reconstruction failed; propagating original parse error"
                        );
                        return Err(e);
                    }
                }
            }
        };

        Ok(InitialXref {
            xref,
            trailer,
            xref_reconstructed,
            synthetic_objects,
        })
    }

    /// If PDF header is not at byte 0 (garbage-prepended), xref offsets may need adjustment.
    /// The xref offsets are relative to the original PDF start, but file positions are
    /// shifted by header_offset bytes. ~keep
    fn adjust_xref_for_header_offset<R: Read + Seek>(
        reader: &mut R,
        xref: &mut CrossRefTable,
        trailer: &Object,
        header_offset: u64,
    ) {
        // Probe an object to decide whether xref offsets are off by
        // header_offset. Prefer /Root (common case), but the probe MUST
        // be seek-validatable: `validate_object_at_offset` returns true
        // for *compressed* entries without seeking, so a /Root that
        // lives in an object stream would falsely report "no shift
        // needed" and leave every uncompressed offset wrong. Use /Root
        // only when its entry is in-use + uncompressed; otherwise (no
        // /Root — or a compressed /Root) fall back to the
        // first in-use uncompressed object. ~keep
        let probe = get_root_ref_from_trailer(trailer)
            .filter(|r| {
                xref.get(r.id)
                    .is_some_and(|e| e.in_use && e.entry_type == crate::xref::XRefEntryType::Uncompressed)
            })
            .or_else(|| first_in_use_uncompressed(xref));
        if let Some(probe_ref) = probe
            && !validate_object_at_offset(reader, xref, probe_ref)
        {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                "Probe object {} not loadable at xref offset, adjusting all offsets by header_offset={}",
                probe_ref.id,
                header_offset
            );
            xref.shift_offsets(header_offset);
        }
    }

    fn build_document(
        parsed: (bytes::Bytes, (u8, u8), CrossRefTable, Object),
        recovery: (u64, bool, Option<HashMap<u32, u64>>),
        warning_sink: crate::extractors::warnings::WarningSink,
        limits: ResourceLimits,
    ) -> Self {
        let (source_bytes, version, xref, trailer) = parsed;
        let (header_offset, xref_reconstructed, prepopulated_scan) = recovery;
        let object_cache = BoundedObjectCache::sharing(DEFAULT_OBJECT_CACHE_MAX_BYTES, &source_bytes);
        Self {
            source_bytes,
            version,
            xref,
            trailer,
            object_cache: Mutex::new(object_cache),
            object_recovery_epoch: AtomicUsize::new(0),
            visibility_expression_overruns: Default::default(),
            corrupt_placeholders: Mutex::new(HashSet::new()),
            missing_object: Arc::new(Object::Null),
            object_stream_cache: Mutex::new(BoundedObjectStreamCache::new(DEFAULT_OBJECT_STREAM_CACHE_MAX_BYTES)),
            object_stream_telemetry_seen: Mutex::new(BoundedRecoveryTelemetry::new(
                DEFAULT_OBJECT_STREAM_RECOVERY_MARKERS,
            )),
            encryption_handler: Mutex::new(None),
            encrypt_dict_ref: Mutex::new(None),
            limits: limits.clone(),
            header_offset,
            font_cache: Mutex::new(BoundedEntryCache::new(512)),
            font_set_cache: Mutex::new(BoundedEntryCache::new(256)),
            font_fingerprint_cache: Mutex::new(BoundedEntryCache::new(256)),
            font_name_set_cache: Mutex::new(BoundedEntryCache::new(256)),
            icc_projection_cache: Mutex::new(BoundedEntryCache::new(64)),
            icc_cache: Arc::new(crate::color::DocumentIccCache::new()),
            font_set_donated_cache: Mutex::new(BoundedEntryCache::new(256)),
            font_fingerprint_donated_cache: Mutex::new(BoundedEntryCache::new(256)),
            #[cfg(test)]
            donation_call_count: AtomicUsize::new(0),
            #[cfg(test)]
            donation_apply_count: AtomicUsize::new(0),
            #[cfg(test)]
            cached_object_clone_count: AtomicUsize::new(0),
            #[cfg(test)]
            cached_object_clone_ids: Mutex::new(Vec::new()),
            #[cfg(test)]
            annotation_summary_build_count: AtomicUsize::new(0),
            font_identity_cache: Mutex::new(BoundedEntryCache::new(512)),
            font_id_hash_cache: Mutex::new(HashMap::new()),
            font_reference_hash_cache: Mutex::new(BoundedEntryCache::new(FONT_IDENTITY_MAX_RESOLVED_REFERENCES)),
            font_identity_hashed_bytes: AtomicUsize::new(0),
            font_identity_shared_cache_enabled: AtomicBool::new(true),
            structure_tree_cache: Mutex::new(None),
            structure_content_cache: std::sync::OnceLock::new(),
            actualtext_index_cache: Mutex::new(None),
            mc_actualtext_mcids: Mutex::new(HashMap::new()),
            script_baselines: Mutex::new(HashMap::new()),
            table_elements_cache: Mutex::new(None),
            page_cache: Mutex::new(pages::PageCache::default()),
            page_cache_generation: AtomicU64::new(0),
            authentication_generation: AtomicU64::new(0),
            page_count_cache: Mutex::new(None),
            recovered_page_refs: Mutex::new(None),
            page_tree_reports: Mutex::new(HashSet::new()),
            scanned_object_offsets: Mutex::new(prepopulated_scan),
            scanned_generation_offsets: Default::default(),
            objstm_recovery_done: Mutex::new(false),
            objstm_inflate_budget: crate::objstm::ObjectStreamInflateBudget::new(limits),
            xref_reconstructed,
            image_xobject_cache: Mutex::new(HashSet::new()),
            xobject_text_free_cache: Mutex::new(HashSet::new()),
            placed_tag_forms: Mutex::new(HashMap::new()),
            #[cfg(test)]
            placed_tag_searches: AtomicUsize::new(0),
            xobject_stream_cache: Mutex::new(HashMap::new()),
            xobject_stream_cache_bytes: AtomicUsize::new(0),
            xobject_spans_cache: Mutex::new(BoundedEntryCache::new(DEFAULT_XOBJECT_CACHE_MAX_ENTRIES)),
            form_xobject_images_cache: Mutex::new(BoundedEntryCache::with_byte_budget(
                DEFAULT_XOBJECT_CACHE_MAX_ENTRIES,
                FORM_IMAGES_CACHE_MAX_BYTES,
                |images: &Vec<crate::extractors::PdfImage>| form_images_bytes(images),
            )),
            page_annotations_cache: Mutex::new(BoundedEntryCache::new(PAGE_ANNOTATIONS_CACHE_ENTRIES)),
            erase_regions: Mutex::new(HashMap::new()),
            page_content_cache: Mutex::new(extract_api::PageContentCache::with_byte_budget(
                PAGE_CONTENT_CACHE_ENTRIES,
                PAGE_CONTENT_CACHE_MAX_BYTES,
            )),
            page_spans_cache: Mutex::new(BoundedEntryCache::new(8)),
            raw_page_spans_cache: Mutex::new(None),
            paired_geometry_pages: AtomicUsize::new(0),
            painted_regions_cache: Mutex::new(None),
            keep_white_text: AtomicBool::new(false),
            read_styles: AtomicBool::new(false),
            page_limit: None,
            dropped_white_text: Mutex::new(HashMap::new()),
            placed_text_by_visibility: AtomicBool::new(false),
            saw_placed_text: AtomicBool::new(false),
            shown_reader_state: Mutex::new(ShownReaderState::default()),
            small_painted_text: std::sync::OnceLock::new(),
            page_chars_cache: Mutex::new(BoundedEntryCache::new(PAGE_CHARS_CACHE_ENTRIES)),
            running_artifact_signatures: Mutex::new(None),
            article_threads_cache: Mutex::new(None),
            output_intent_cmyk_profile_cache: Mutex::new(None),
            undecrypted_streams: Mutex::default(),
            separation_tint_cache: Mutex::default(),
            devicen_colour_cache: Mutex::default(),
            accumulated_warnings: Mutex::new(Vec::new()),
            warning_sink,
            recovery: std::sync::Arc::default(),
        }
    }

    /// Try to open the PDF using regular xref parsing.
    fn try_open_regular<R: Read + Seek>(reader: &mut R, limits: &ResourceLimits) -> Result<(CrossRefTable, Object)> {
        let xref_offset = find_xref_offset(reader)?;

        let xref = parse_xref_with_limits(reader, xref_offset, limits)?;

        let trailer = if let Some(trailer_dict) = xref.trailer() {
            Object::Dictionary(trailer_dict.clone())
        } else {
            reader.seek(SeekFrom::Start(xref_offset))?;
            parse_trailer(reader)?
        };

        Ok((xref, trailer))
    }

    /// Try to reconstruct the xref table by scanning the file. The third tuple
    /// element is any SYNTHETIC objects (a rebuilt Catalog / page-tree root for a
    /// truncated file) the caller must seed into the object cache - empty in the
    /// ordinary case.
    fn try_reconstruct_xref<R: Read + Seek>(
        reader: &mut R,
        limits: &ResourceLimits,
    ) -> Result<(CrossRefTable, Object, RecoveredObjects)> {
        crate::xref_reconstruction::reconstruct_xref_with_limits(reader, limits)
    }

    /// Initialize encryption handler lazily if PDF is encrypted.
    ///
    /// PDF Spec: Section 7.6.1 - Encryption dictionary in trailer
    ///
    /// This checks for the /Encrypt entry in the trailer, loads it if it's a
    /// reference, and creates an encryption handler. It automatically attempts
    /// to authenticate with an empty password (common for PDFs with default encryption).
    ///
    /// This is called lazily the first time we need to decrypt something, after
    /// the document is fully constructed and can load objects.
    pub(super) fn ensure_encryption_initialized(&self) -> Result<()> {
        if self.encryption_handler.lock_or_recover().is_some() {
            return Ok(());
        }
        let Some(trailer_dict) = self.trailer.as_dict() else {
            return Ok(());
        };
        let encrypt_ref = match trailer_dict.get("Encrypt") {
            Some(obj) => obj.clone(),
            None => {
                tracing::debug!(target: LOG_TARGET, "PDF is not encrypted (no /Encrypt entry)");
                return Ok(());
            }
        };
        let file_id = match trailer_dict.get("ID") {
            Some(Object::Array(arr)) => match arr.first() {
                Some(first_id) => match first_id.as_string() {
                    Some(id_bytes) => id_bytes.to_vec(),
                    None => {
                        crate::diagnostics::diag_warn!(target: LOG_TARGET, "Invalid /ID array entry (not a string), using empty file ID");
                        vec![]
                    }
                },
                None => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET, "Empty /ID array, using empty file ID");
                    vec![]
                }
            },
            _ => {
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "Missing or invalid /ID entry in trailer, using empty file ID");
                vec![]
            }
        };
        let encrypt_obj = match encrypt_ref {
            Object::Dictionary(_) => encrypt_ref,
            Object::Reference(obj_ref) => {
                tracing::debug!(target: LOG_TARGET,
                    object_id = obj_ref.id,
                    generation = obj_ref.generation,
                    "loading /Encrypt object reference"
                );
                *self.encrypt_dict_ref.lock_or_recover() = Some(obj_ref);
                self.load_object(obj_ref)?
            }
            _ => {
                return Err(Error::InvalidPdf(format!(
                    "Invalid /Encrypt entry type: {}",
                    encrypt_ref.type_name()
                )));
            }
        };
        let encrypt_obj = match encrypt_obj.as_dict() {
            Some(dict) => Object::Dictionary(resolve_encrypt_dictionary_references(dict, |reference| {
                self.load_object(reference)
            })),
            None => encrypt_obj,
        };
        let mut handler = EncryptionHandler::new(&encrypt_obj, file_id)?;

        match handler.authenticate(b"") {
            Ok(true) => {
                tracing::info!(target: LOG_TARGET, "Successfully authenticated with empty password");
            }
            Ok(false) => {
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "PDF is encrypted and requires a password");
                self.push_warning(
                    "PDF is encrypted and requires a password; call authenticate() before extracting text".to_string(),
                );
            }
            Err(error) => {
                trace_fatal_pdf_error("authenticate_empty_password", &error);
                return Err(error);
            }
        }
        *self.encryption_handler.lock_or_recover() = Some(handler);
        Ok(())
    }

    /// Decode stream data with encryption support.
    ///
    /// This is a helper method that decodes stream data using the PDF's encryption handler
    /// if the document is encrypted. It automatically handles object-specific key derivation.
    ///
    /// # Arguments
    ///
    /// * `stream_obj` - The stream object to decode
    /// * `obj_ref` - The object reference (for encryption key derivation)
    ///
    /// # Returns
    ///
    /// The decoded (and decrypted if needed) stream data.
    ///
    /// # PDF Spec Reference
    ///
    /// ISO 32000-1:2008, Section 7.6.2 - Streams must be decrypted BEFORE applying filters.
    pub(crate) fn decode_stream_with_encryption(&self, stream_obj: &Object, obj_ref: ObjectRef) -> Result<Vec<u8>> {
        self.decode_stream_with_encryption_and_expected_size(stream_obj, obj_ref, None, false, None)
    }

    /// Decrypts a freshly parsed stream under its own object number (ISO 32000-1 §7.6.2), as its
    /// strings are, so every reader of a loaded object sees plain bytes. A stream that cannot be
    /// decrypted keeps its bytes and is recorded, so [`Self::decode_stream_with_encryption`] still
    /// reports the error.
    pub(super) fn decrypt_loaded_stream(&self, obj_ref: ObjectRef, object: &mut Object) {
        if !matches!(object, Object::Stream { .. }) || is_never_encrypted_stream(object) {
            return;
        }
        let is_metadata_stream = matches!(object, Object::Stream { dict, .. }
            if dict.get("Type").and_then(|t| t.as_name()) == Some("Metadata"));
        let (authenticated, metadata_is_clear) = match self.encryption_handler.lock_or_recover().as_ref() {
            Some(handler) => (handler.is_authenticated(), handler.metadata_is_clear()),
            None => return,
        };
        // Only the catalog's metadata is left plain; page and image metadata is encrypted. ~keep
        if is_metadata_stream && metadata_is_clear && self.is_catalog_metadata(obj_ref) {
            self.undecrypted_streams.lock_or_recover().remove(&obj_ref);
            return;
        }
        if !authenticated {
            // Recorded, and kept across `authenticate()`: a load racing it can cache these bytes
            // after the cache is cleared. ~keep
            self.undecrypted_streams.lock_or_recover().insert(obj_ref);
            return;
        }
        // Resolved before the handler is locked again because loading an object may lock it. ~keep
        let crypt_names_identity = self
            .resolve_indirect_filters(object)
            .and_then(|direct| self.first_crypt_filter_is_identity(direct.as_ref().unwrap_or(object)));
        match crypt_names_identity {
            Ok(None) => {}
            // `/Identity` data is already plain; any other crypt filter is refused at decode. ~keep
            Ok(Some(_)) => return,
            Err(error) => {
                crate::error::trace_recovery("decrypt_loaded_stream", &error);
                self.undecrypted_streams.lock_or_recover().insert(obj_ref);
                return;
            }
        }
        let Object::Stream { data, .. } = object else {
            return;
        };
        let handler_ref = self.encryption_handler.lock_or_recover();
        let Some(handler) = handler_ref.as_ref() else {
            return;
        };
        match handler.decrypt_stream(data, obj_ref.id, u32::from(obj_ref.generation)) {
            Ok(plain) => {
                *data = plain.into();
                self.undecrypted_streams.lock_or_recover().remove(&obj_ref);
            }
            Err(error) => {
                crate::error::trace_recovery("decrypt_loaded_stream", &error);
                self.undecrypted_streams.lock_or_recover().insert(obj_ref);
            }
        }
    }

    fn is_catalog_metadata(&self, obj_ref: ObjectRef) -> bool {
        let Some(root) = self
            .trailer
            .as_dict()
            .and_then(|trailer| trailer.get("Root"))
            .and_then(Object::as_reference)
        else {
            return false;
        };
        self.load_object(root)
            .ok()
            .and_then(|catalog| catalog.as_dict()?.get("Metadata")?.as_reference())
            == Some(obj_ref)
    }

    pub(crate) fn decode_image_stream_with_encryption(
        &self,
        stream_obj: &Object,
        obj_ref: ObjectRef,
        expected_filter_output_size: Option<usize>,
    ) -> Result<Vec<u8>> {
        self.decode_stream_with_encryption_and_expected_size(
            stream_obj,
            obj_ref,
            expected_filter_output_size,
            true,
            None,
        )
    }

    pub(crate) fn decode_form_stream_with_limit(
        &self,
        stream_obj: &Object,
        obj_ref: ObjectRef,
        byte_limit: usize,
    ) -> Result<Vec<u8>> {
        let direct_filters = self.resolve_indirect_filters(stream_obj)?;
        let stream_obj = direct_filters.as_ref().unwrap_or(stream_obj);
        let resolved_stream = match stream_obj {
            Object::Stream { dict, data } => {
                if let Some(params) = dict.get("DecodeParms")
                    && let Some(params) = self.resolve_form_decode_parms(params, dict.get("Filter"))?
                {
                    let mut dict = dict.clone();
                    dict.insert("DecodeParms".into(), params);
                    Some(Object::Stream {
                        dict,
                        data: data.clone(),
                    })
                } else {
                    None
                }
            }
            _ => None,
        };
        self.decode_stream_with_encryption_and_expected_size(
            resolved_stream.as_ref().unwrap_or(stream_obj),
            obj_ref,
            None,
            false,
            Some(byte_limit),
        )
    }

    /// `None` when `/Filter` is already direct, or is a reference to an object that is no name,
    /// array or null; otherwise a copy of the stream with the references in that entry resolved.
    /// The filter decoders read names only and treat a reference as no filter, which hands the
    /// encoded bytes on as if they were the content. A member that resolves to an integer,
    /// dictionary or stream is left for the decoder to read as no filter, as a direct member and
    /// the top level are; only a member that resolves to an array refuses the stream.
    pub(super) fn resolve_indirect_filters(&self, stream_obj: &Object) -> Result<Option<Object>> {
        let Object::Stream { dict, data } = stream_obj else {
            return Ok(None);
        };
        let Some(entry) = dict.get("Filter") else {
            return Ok(None);
        };
        // The target is read in place: a reference to a huge array must fail the cap without being
        // copied, and a direct array is only copied once it is known to fit. ~keep
        let target;
        let named: &Object = match entry {
            Object::Reference(reference) => {
                target = self.load_object_shared(*reference)?;
                &target
            }
            Object::Array(filters) if filters.iter().any(|filter| filter.as_reference().is_some()) => entry,
            _ => return Ok(None),
        };
        let filter = match named {
            Object::Name(_) | Object::Null => named.clone(),
            Object::Array(filters) => {
                if filters.len() > MAX_STREAM_FILTERS {
                    return Err(Error::Decode(format!(
                        "stream names {} filters, more than the {MAX_STREAM_FILTERS} allowed",
                        filters.len()
                    )));
                }
                let mut resolved = Vec::with_capacity(filters.len());
                for member in filters {
                    let Some(reference) = member.as_reference() else {
                        resolved.push(member.clone());
                        continue;
                    };
                    let member = match self.load_object_shared(reference) {
                        Ok(member) => member,
                        Err(Error::ObjectNotFound(..)) => Arc::new(Object::Null),
                        Err(error) => return Err(error),
                    };
                    if matches!(member.as_ref(), Object::Array(_)) {
                        return Err(Error::Decode("invalid indirect filter entry".into()));
                    }
                    resolved.push(member.as_ref().clone());
                }
                Object::Array(resolved)
            }
            _ => return Ok(None),
        };
        let mut dict = dict.clone();
        dict.insert("Filter".into(), filter);
        Ok(Some(Object::Stream {
            dict,
            data: data.clone(),
        }))
    }

    /// `None` when the stream's first filter is not `/Crypt`; otherwise whether its parameters name `/Identity`.
    /// Resolved before the encryption handler is locked because loading an object may lock it.
    fn first_crypt_filter_is_identity(&self, stream_obj: &Object) -> Result<Option<bool>> {
        let Object::Stream { dict, .. } = stream_obj else {
            return Ok(None);
        };
        let Some(params) = crate::decoders::first_crypt_decode_parms(dict) else {
            return Ok(None);
        };
        let resolved = match params {
            Some(params) if params.as_reference().is_some() => Some(self.resolve_object(params)?),
            other => other.cloned(),
        };
        Ok(Some(crate::decoders::names_identity_crypt_filter(resolved.as_ref())))
    }

    fn resolve_form_decode_parms(&self, params: &Object, filters: Option<&Object>) -> Result<Option<Object>> {
        let is_lzw_stage = |index| {
            match filters {
                Some(Object::Name(name)) if index == 0 => Some(name.as_str()),
                Some(Object::Array(filters)) => filters.get(index).and_then(Object::as_name),
                _ => None,
            }
            .is_some_and(crate::decoders::is_lzw_filter)
        };
        let needs_resolution = |stage: &Object, index| {
            stage.as_reference().is_some()
                || (is_lzw_stage(index)
                    && stage
                        .as_dict()
                        .and_then(|dict| dict.get("EarlyChange"))
                        .is_some_and(|value| value.as_reference().is_some()))
        };
        let has_references = match params {
            Object::Array(stages) => stages
                .iter()
                .enumerate()
                .any(|(index, stage)| needs_resolution(stage, index)),
            _ => needs_resolution(params, 0),
        };
        if !has_references {
            return Ok(None);
        }

        let mut resolved = self.resolve_object(params)?;
        match &mut resolved {
            Object::Array(stages) => {
                for (index, stage) in stages.iter_mut().enumerate() {
                    if stage.as_reference().is_some() {
                        *stage = self.resolve_object(stage)?;
                    }
                    if !matches!(stage, Object::Dictionary(_) | Object::Null) {
                        return Err(Error::Decode("invalid Form filter-stage DecodeParms".into()));
                    }
                    if is_lzw_stage(index) {
                        self.resolve_form_early_change(stage)?;
                    }
                }
            }
            Object::Dictionary(_) if is_lzw_stage(0) => self.resolve_form_early_change(&mut resolved)?,
            Object::Dictionary(_) | Object::Null => {}
            _ => return Err(Error::Decode("invalid indirect Form DecodeParms".into())),
        }
        Ok(Some(resolved))
    }

    /// A copy of an LZW stream with its indirect `/DecodeParms` and `/EarlyChange` resolved: the
    /// stream decoders read direct values only, and would take late-change data for early-change.
    /// `None` when there is nothing to resolve.
    pub(super) fn resolve_lzw_decode_parms(&self, stream_obj: &Object) -> Option<Object> {
        let Object::Stream { dict, data } = stream_obj else {
            return None;
        };
        let filters = dict.get("Filter");
        let has_lzw = match filters {
            Some(Object::Name(name)) => crate::decoders::is_lzw_filter(name),
            Some(Object::Array(filters)) => filters
                .iter()
                .filter_map(Object::as_name)
                .any(crate::decoders::is_lzw_filter),
            _ => false,
        };
        if !has_lzw {
            return None;
        }
        let params = self
            .resolve_form_decode_parms(dict.get("DecodeParms")?, filters)
            .inspect_err(|error| crate::error::trace_recovery("resolve_lzw_decode_parms", error))
            .ok()??;
        let mut dict = dict.clone();
        dict.insert("DecodeParms".into(), params);
        Some(Object::Stream {
            dict,
            data: data.clone(),
        })
    }

    fn resolve_form_early_change(&self, params: &mut Object) -> Result<()> {
        if let Object::Dictionary(dict) = params
            && let Some(value @ Object::Reference(_)) = dict.get_mut("EarlyChange")
        {
            *value = self.resolve_object(value)?;
        }
        Ok(())
    }

    fn decode_stream_with_encryption_and_expected_size(
        &self,
        stream_obj: &Object,
        obj_ref: ObjectRef,
        expected_filter_output_size: Option<usize>,
        image_stream: bool,
        byte_limit: Option<usize>,
    ) -> Result<Vec<u8>> {
        if matches!(stream_obj, Object::Null) {
            return Ok(Vec::new());
        }

        let direct_filters = self.resolve_indirect_filters(stream_obj)?;
        let stream_obj = direct_filters.as_ref().unwrap_or(stream_obj);
        // The bounded Form path resolves and validates these itself. ~keep
        let direct_parms = match byte_limit {
            None => self.resolve_lzw_decode_parms(stream_obj),
            Some(_) => None,
        };
        let stream_obj = direct_parms.as_ref().unwrap_or(stream_obj);

        let is_unencrypted_stream_type = is_never_encrypted_stream(stream_obj);

        let is_metadata_stream = matches!(stream_obj, Object::Stream { dict, .. }
            if dict.get("Type").and_then(|t| t.as_name()) == Some("Metadata"));

        let crypt_names_identity = self.first_crypt_filter_is_identity(stream_obj)?;
        let is_identity_crypt_stream = crypt_names_identity == Some(true);

        let metadata_is_clear = self
            .encryption_handler
            .lock_or_recover()
            .as_ref()
            .is_some_and(|handler| handler.metadata_is_clear());
        // Resolved before `handler_ref` is taken: loading the catalog may lock the handler. ~keep
        let clear_catalog_metadata = is_metadata_stream && metadata_is_clear && self.is_catalog_metadata(obj_ref);

        let handler_ref = self.encryption_handler.lock_or_recover();
        if handler_ref.is_some() && !is_unencrypted_stream_type && crypt_names_identity == Some(false) {
            return Err(Error::UnsupportedFilter(
                "Crypt filter naming a non-Identity crypt filter".to_string(),
            ));
        }
        // A loaded stream is already plain: decrypt here only what loading could not. ~keep
        if let Some(handler) = handler_ref.as_ref()
            && !is_unencrypted_stream_type
            && !is_identity_crypt_stream
            && !clear_catalog_metadata
            && (!handler.is_authenticated() || self.undecrypted_streams.lock_or_recover().contains(&obj_ref))
        {
            let decrypt_fn = |data: &[u8]| -> Result<Vec<u8>> {
                handler.decrypt_stream(data, obj_ref.id, obj_ref.generation as u32)
            };
            return stream_obj.decode_stream_data_with_decryption_and_expected_size(
                Some(&decrypt_fn),
                obj_ref.id,
                obj_ref.generation as u32,
                StreamFilterOptions {
                    expected_filter_output_size,
                    image_stream,
                },
                byte_limit,
                &self.limits,
            );
        }
        drop(handler_ref);
        if image_stream {
            stream_obj.decode_image_stream_data(expected_filter_output_size, &self.limits)
        } else {
            stream_obj.decode_stream_data_with_decryption_and_expected_size(
                None,
                0,
                0,
                StreamFilterOptions::default(),
                byte_limit,
                &self.limits,
            )
        }
    }

    /// Authenticate with a password to decrypt encrypted PDFs.
    ///
    /// If the PDF is encrypted, `open()` automatically tries an empty password.
    /// Call this method to authenticate with a non-empty password.
    ///
    /// # Arguments
    ///
    /// * `password` - The password as bytes
    ///
    /// # Returns
    ///
    /// `Ok(true)` if authentication succeeded, `Ok(false)` if the password was wrong,
    /// or `Ok(true)` if the PDF is not encrypted (no authentication needed).
    pub fn authenticate(&self, password: &[u8]) -> Result<bool> {
        self.ensure_encryption_initialized()?;
        // Capture current authentication state *before* calling the
        // handler so we can detect the transition from "not authenticated"
        // to "authenticated" and invalidate the object cache accordingly.
        // Any objects loaded and cached before successful authentication
        // still hold ciphertext strings (see `load_uncompressed_object_impl`
        // at the `handler.is_authenticated()` guard), so a cache hit after
        // authentication would return those stale values forever. ~keep
        let was_authenticated = self
            .encryption_handler
            .lock_or_recover()
            .as_ref()
            .map(|h| h.is_authenticated())
            .unwrap_or(true);

        let result = match self.encryption_handler.lock_or_recover().as_mut() {
            Some(handler) => handler.authenticate(password),
            None => return Ok(true),
        };

        if let Ok(true) = result
            && !was_authenticated
        {
            // Transitioned from "encrypted, not authenticated" to
            // "authenticated". Drop every cached object so subsequent
            // `load_object` calls re-parse through the path that now
            // runs `decrypt_strings_in_object` on the uncompressed
            // string values. The `/Encrypt` dictionary is not in this
            // cache path (it is resolved independently), so clearing
            // is always safe. The generation moves on first, so a racing read
            // cannot publish after the clear. ~keep
            self.authentication_generation.fetch_add(1, Ordering::AcqRel);
            self.object_cache.lock_or_recover().clear();
            if let Some(cache) = self.painted_regions_cache.lock_or_recover().as_mut() {
                cache.clear();
            }
            self.page_content_cache.lock_or_recover().clear();
            self.placed_tag_forms.lock_or_recover().clear();
            self.icc_cache.clear();
            // A profile looked up before authentication was cached as absent. ~keep
            *self.output_intent_cmyk_profile_cache.lock_or_recover() = None;
            // The page tree may decrypt to something else: drop every page read from it. The count
            // is cleared after the generation moves on, so a count read before either stored first
            // and is cleared here or fails the generation check in `cache_page_count`. ~keep
            {
                let mut page_cache = self.page_cache.lock_or_recover();
                *page_cache = pages::PageCache::default();
                self.page_cache_generation.fetch_add(1, Ordering::AcqRel);
            }
            *self.page_count_cache.lock_or_recover() = None;
            *self.recovered_page_refs.lock_or_recover() = None;
            self.page_tree_reports.lock_or_recover().clear();
            // Every per-page result read before authentication came from
            // undecrypted streams or an empty encrypted-page read. Both caches
            // now refuse a read that started before this clear, so no later read
            // decodes a content stream or serves spans read before
            // authentication — including a page-content read that skipped an
            // encrypted `/Contents` element it could not yet decrypt. ~keep
            if let Some(cache) = self.raw_page_spans_cache.lock_or_recover().as_mut() {
                cache.clear();
            }
            self.page_spans_cache.lock_or_recover().clear();
            self.page_chars_cache.lock_or_recover().clear();
            self.page_annotations_cache.lock_or_recover().clear();
            self.invalidate_shown_reader();
            tracing::debug!(target: LOG_TARGET,
                "authenticate(): object cache cleared after successful authentication \
                     to force re-decryption of any pre-auth cached objects"
            );
        }

        result
    }

    /// Check if the PDF is encrypted.
    ///
    /// Returns `true` if the PDF has an `/Encrypt` entry in its trailer,
    /// regardless of whether it has been authenticated.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// if doc.is_encrypted() {
    ///     println!("PDF is encrypted");
    /// }
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn is_encrypted(&self) -> bool {
        if self.encryption_handler.lock_or_recover().is_some() {
            return true;
        }
        self.trailer.as_dict().and_then(|d| d.get("Encrypt")).is_some()
    }

    /// Whether content extraction is permitted right now — `true` if the
    /// PDF is unencrypted, or encrypted and successfully authenticated.
    ///
    /// Cheap, side-effect-free preflight for the auto-extraction
    /// classifier: lets it emit
    /// [`ReasonCode::EncryptedNoExtractPermission`](crate::extractors::auto::ReasonCode)
    /// gracefully instead of attempting extraction and erroring.
    #[must_use]
    pub fn is_authenticated(&self) -> bool {
        // Fail closed: if encryption init errors (malformed / unsupported
        // `/Encrypt`), the document IS encrypted but we cannot have
        // authenticated it — a security preflight must report `false`
        // here, not `true`. Only when init succeeds
        // (incl. the trivial unencrypted case) do we trust the guard. ~keep
        if self.ensure_encryption_initialized().is_err() {
            return false;
        }
        !self.is_encrypted_and_unauthenticated()
    }

    /// Document Info dictionary `/Producer` (decoded, trimmed), if present
    /// and non-empty. A weak document-level prior for the scanner-vs-
    /// authoring heuristic (case P) — never decisive.
    #[must_use]
    pub fn document_producer(&self) -> Option<String> {
        self.document_info_string("Producer")
    }

    /// Document Info dictionary `/Creator` (decoded, trimmed), if present
    /// and non-empty. See [`document_producer`](Self::document_producer).
    #[must_use]
    pub fn document_creator(&self) -> Option<String> {
        self.document_info_string("Creator")
    }

    fn document_info_string(&self, key: &str) -> Option<String> {
        let info_raw = self.trailer.as_dict()?.get("Info")?;
        let info = self.resolve_obj_ref(info_raw);
        let val_raw = info.as_dict()?.get(key)?.clone();
        let val = self.resolve_obj_ref(&val_raw);
        let s = Self::decode_pdf_text_string(val.as_string()?);
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    /// Check if the PDF is encrypted but has NOT been successfully authenticated.
    ///
    /// This returns `true` when the document requires a password that has not
    /// yet been provided. Extraction methods use this to return a clear error
    /// instead of silently producing empty output.
    fn is_encrypted_and_unauthenticated(&self) -> bool {
        if let Some(handler) = self.encryption_handler.lock_or_recover().as_ref() {
            !handler.is_authenticated()
        } else {
            // Handler not yet initialized — check if /Encrypt exists
            // If it does, we don't know auth state yet, so return false
            // (ensure_encryption_initialized will handle it) ~keep
            false
        }
    }

    /// Guard that returns `Err(Error::EncryptedPdf)` if the PDF is encrypted
    /// and not authenticated. Call this at the top of extraction methods.
    pub(super) fn require_authenticated(&self) -> Result<()> {
        self.ensure_encryption_initialized()?;
        if self.is_encrypted_and_unauthenticated() {
            return Err(Error::EncryptedPdf);
        }
        Ok(())
    }

    /// True once the empty user password has been tried and the document is
    /// still locked. Text extraction degrades to empty output in this case
    /// (matching pdftotext/PyMuPDF) rather than erroring; `page_count` and
    /// write paths keep using [`Self::require_authenticated`].
    pub(super) fn is_encrypted_unreadable(&self) -> bool {
        let _ = self.ensure_encryption_initialized();
        self.is_encrypted_and_unauthenticated()
    }
}
