//! Indirect-object loading, xref recovery, and reference resolution.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::*;

// Covers bounded object parsing and its temporary buffers. ~keep
const PROOF_OBJECT_PARSE_FACTOR: usize = 256;
const MAX_PROOF_OBJECT_INPUT: usize = 64 * 1024;
const PROOF_OBJECT_COPY_OVERHEAD: usize = 128;
const MAX_PROOF_OBJECT_COPY_DEPTH: usize = 16;

fn proof_copy_charge(object: &Object, remaining: &mut usize, depth: usize) -> Option<()> {
    if depth == 0 {
        return None;
    }
    *remaining = remaining.checked_sub(PROOF_OBJECT_COPY_OVERHEAD)?;
    match object {
        Object::String(bytes) => *remaining = remaining.checked_sub(bytes.capacity())?,
        Object::Name(name) => *remaining = remaining.checked_sub(name.capacity())?,
        Object::Array(items) => {
            *remaining = remaining.checked_sub(items.capacity().saturating_mul(std::mem::size_of::<Object>()))?;
            for item in items {
                proof_copy_charge(item, remaining, depth - 1)?;
            }
        }
        Object::Dictionary(dict) | Object::Stream { dict, .. } => {
            *remaining = remaining.checked_sub(dict.capacity().saturating_mul(PROOF_OBJECT_COPY_OVERHEAD))?;
            for (key, value) in dict {
                *remaining = remaining.checked_sub(key.capacity())?;
                proof_copy_charge(value, remaining, depth - 1)?;
            }
        }
        _ => {}
    }
    Some(())
}

fn proof_clone(object: &Object, max_bytes: usize) -> Option<(Object, usize)> {
    let mut remaining = max_bytes;
    proof_copy_charge(object, &mut remaining, MAX_PROOF_OBJECT_COPY_DEPTH)?;
    Some((object.clone(), max_bytes - remaining))
}

fn proof_object_body(input: &[u8], reference: ObjectRef) -> Option<&[u8]> {
    use crate::lexer::{Token, token};

    let (input, Token::Integer(id)) = token(input).ok()? else {
        return None;
    };
    let (input, Token::Integer(generation)) = token(input).ok()? else {
        return None;
    };
    let (input, Token::ObjStart) = token(input).ok()? else {
        return None;
    };
    (id == i64::from(reference.id) && generation == i64::from(reference.generation) && keyword_boundary(input))
        .then_some(input)
}

fn stream_length(dict: &HashMap<String, Object>) -> Option<usize> {
    usize::try_from(dict.get("Length")?.as_integer()?).ok()
}

fn stream_end(input: &[u8]) -> Option<&[u8]> {
    use crate::lexer::{Token, token};

    let (tail, Token::StreamEnd) = token(input).ok()? else {
        return None;
    };
    keyword_boundary(tail).then_some(tail)
}

/// The next `N G obj` header at or after `pos` that opens a line: the object number, where the
/// header starts and where its `obj` keyword ends.
fn next_object_header(content: &[u8], mut pos: usize) -> Option<(u32, usize, usize)> {
    while pos < content.len() {
        let valid_start = pos == 0 || content[pos - 1] == b'\n' || content[pos - 1] == b'\r';
        if !valid_start || !content[pos].is_ascii_digit() {
            pos += 1;
            continue;
        }

        let start = pos;
        while pos < content.len() && content[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos >= content.len() || content[pos] != b' ' {
            continue;
        }
        let obj_num_str = std::str::from_utf8(&content[start..pos]).unwrap_or("");
        let obj_num: u32 = match obj_num_str.parse() {
            Ok(n) => n,
            Err(_) => continue,
        };

        pos += 1;
        while pos < content.len() && content[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos >= content.len() || content[pos] != b' ' {
            continue;
        }
        pos += 1;

        if pos + 3 <= content.len() && &content[pos..pos + 3] == b"obj" {
            let after_obj = pos + 3;
            let valid_end = after_obj >= content.len() || {
                let c = content[after_obj];
                c == b'\n' || c == b'\r' || c == b' ' || c == b'\t' || c == b'<'
            };
            if valid_end {
                return Some((obj_num, start, after_obj));
            }
        }
        // Reset pos to just after the start to avoid infinite loop ~keep
        pos = start + 1;
    }
    None
}

/// The generation a header found by [`next_object_header`] names.
fn header_generation(header: &[u8]) -> Option<u16> {
    std::str::from_utf8(header).ok()?.split(' ').nth(1)?.parse().ok()
}

/// The value of an object whose whole body, `input` onwards, is one non-negative integer.
fn integer_object_value(input: &[u8]) -> Option<usize> {
    use crate::lexer::{Token, token};

    let input = input.trim_ascii_start();
    // Anything else is left unread: a string opened here could run to the end of the file. ~keep
    if !input.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let (input, Token::Integer(value)) = token(input).ok()? else {
        return None;
    };
    // Matched as bytes, so that no further token of any length is read. ~keep
    if !input.trim_ascii_start().starts_with(b"endobj") {
        return None;
    }
    usize::try_from(value).ok()
}

/// The first and last integer each object number is defined as, for resolving an indirect /Length.
fn integer_objects(content: &[u8]) -> HashMap<u32, [usize; 2]> {
    let mut integers = HashMap::new();
    let mut pos = 0;
    while let Some((obj_num, _, after_obj)) = next_object_header(content, pos) {
        pos = after_obj;
        if let Some(value) = integer_object_value(&content[after_obj..]) {
            integers
                .entry(obj_num)
                .and_modify(|values: &mut [usize; 2]| values[1] = value)
                .or_insert([value; 2]);
        }
    }
    integers
}

/// Where the payload ends of the stream whose dictionary opens `input`, the text after an object
/// header, when it declares a /Length, direct or one of those `lengths_of` gives, that lands on
/// `endstream`.
fn scanned_payload_end(input: &[u8], lengths_of: impl FnOnce(ObjectRef) -> Option<[usize; 2]>) -> Option<usize> {
    // Stream dictionaries are short; the bound keeps a scan over broken ones linear. ~keep
    const MAX_DICTIONARY_BYTES: usize = 4096;
    let window = &input[..input.len().min(MAX_DICTIONARY_BYTES)];
    let (payload, dict) = crate::parser::parse_stream_header(window)?;
    let payload_start = window.len() - payload.len();
    let lengths = match dict.get("Length")? {
        Object::Reference(reference) => lengths_of(*reference)?,
        _ => [stream_length(&dict)?; 2],
    };
    let length = lengths
        .into_iter()
        .rev()
        .find(|&length| crate::parser::declared_stream_end_at(&input[payload_start..], length))?;
    payload_start.checked_add(length)
}

/// Where the payload ends of the stream whose `stream` keyword closes `line`, a line ending at
/// `line_end`, when the dictionary at `object_start` declares a /Length, direct or resolved by
/// `length_of`, that lands on `endstream`. `None` for any other shape, which leaves the object to
/// the line scan.
fn declared_stream_payload_end(
    source: &[u8],
    object_start: usize,
    line: &[u8],
    line_end: usize,
    length_of: crate::parser::LengthOf<'_>,
) -> Option<usize> {
    let keyword_line = line.trim_ascii_end();
    if !keyword_line.ends_with(b"stream") || keyword_line.ends_with(b"endstream") {
        return None;
    }
    let (payload, dict) = crate::parser::parse_stream_header(source.get(object_start..)?)?;
    let payload_start = source.len() - payload.len();
    if payload_start != line_end {
        return None;
    }
    let length = match dict.get("Length")? {
        Object::Reference(reference) => length_of(*reference)?,
        _ => stream_length(&dict)?,
    };
    let payload_end = payload_start.checked_add(length)?;
    (payload_end <= source.len() && crate::parser::declared_stream_end_at(payload, length)).then_some(payload_end)
}

fn keyword_boundary(input: &[u8]) -> bool {
    input
        .first()
        .is_some_and(|byte| matches!(byte, 0 | 9 | 10 | 12 | 13 | 32 | b'<' | b'[' | b'%'))
}

/// A read-only view holds a cache hit without deep-copying it. A miss that
/// filled the cache shares the cached allocation instead of copying it; a miss
/// the cache did not take keeps the owned parse result.
#[derive(Debug)]
pub(super) enum LoadedObject {
    Cached(Arc<Object>),
    /// Parsed by this read and handed to the cache alongside this handle.
    Fresh(Arc<Object>),
    Owned(Object),
}

impl LoadedObject {
    /// The object by value, copied only when the cache still shares it.
    pub(super) fn into_object(self) -> Object {
        match self {
            Self::Cached(object) | Self::Fresh(object) => {
                Arc::try_unwrap(object).unwrap_or_else(|shared| Object::clone(&shared))
            }
            Self::Owned(object) => object,
        }
    }
}

/// What [`PdfDocument::resolve_borrowed`] found.
pub(crate) enum ResolvedObject<'a> {
    Direct(&'a Object),
    Shared(Arc<Object>),
}

impl std::ops::Deref for ResolvedObject<'_> {
    type Target = Object;

    fn deref(&self) -> &Object {
        match self {
            Self::Direct(object) => object,
            Self::Shared(object) => object,
        }
    }
}

impl AsRef<Object> for LoadedObject {
    fn as_ref(&self) -> &Object {
        match self {
            Self::Cached(object) | Self::Fresh(object) => object.as_ref(),
            Self::Owned(object) => object,
        }
    }
}

impl std::ops::Deref for LoadedObject {
    type Target = Object;

    fn deref(&self) -> &Object {
        self.as_ref()
    }
}

/// Marks `obj_ref` as being resolved on this thread for the guard's lifetime.
///
/// Dropping the guard restores `RESOLVING_STACK` and `RECURSION_DEPTH` on every
/// exit, including an unwinding panic: callers such as `guard_native_panic` catch
/// panics and keep the thread, which would otherwise report a false
/// `CircularReference` for the same object id in every later document. ~keep
struct ResolvingGuard {
    obj_ref: ObjectRef,
}

impl ResolvingGuard {
    fn enter(obj_ref: ObjectRef) -> Self {
        RESOLVING_STACK.with(|s| {
            s.borrow_mut().insert(obj_ref);
        });
        RECURSION_DEPTH.with(|d| *d.borrow_mut() += 1);
        Self { obj_ref }
    }
}

impl Drop for ResolvingGuard {
    fn drop(&mut self) {
        // Saturating: an overflow panic here while unwinding would abort. ~keep
        RECURSION_DEPTH.with(|d| {
            let mut depth = d.borrow_mut();
            *depth = depth.saturating_sub(1);
        });
        RESOLVING_STACK.with(|s| {
            s.borrow_mut().remove(&self.obj_ref);
        });
    }
}

/// Test-only fault injected while an object is being resolved.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(super) enum ResolveFault {
    Panic,
    Fail,
}

#[cfg(test)]
thread_local! {
    pub(super) static RESOLVE_FAULT: std::cell::Cell<Option<(ObjectRef, ResolveFault)>> =
        const { std::cell::Cell::new(None) };
}

/// Fires the fault armed for `obj_ref` on this thread, once.
#[cfg(test)]
fn inject_resolve_fault(obj_ref: ObjectRef) -> Result<()> {
    let armed = RESOLVE_FAULT.with(|fault| match fault.get() {
        Some((target, kind)) if target == obj_ref => {
            fault.set(None);
            Some(kind)
        }
        _ => None,
    });
    match armed {
        Some(ResolveFault::Panic) => panic!("injected panic while resolving object {}", obj_ref.id),
        Some(ResolveFault::Fail) => Err(Error::ObjectNotFound(obj_ref.id, obj_ref.generation)),
        None => Ok(()),
    }
}

impl PdfDocument {
    /// Resolve an object whose copy or ordinary uncompressed read fits a proof work budget.
    /// Returns `None` for opaque recovery paths or work without a certified bound.
    #[doc(hidden)]
    pub fn resolve_object_for_proof(&self, object: &Object, max_bytes: usize) -> Result<Option<(Object, usize)>> {
        let Some(reference) = object.as_reference() else {
            return Ok(proof_clone(object, max_bytes));
        };
        {
            let cache = self.object_cache.lock_or_recover();
            if let Some(cached) = cache.get(&reference) {
                return Ok(proof_clone(cached, max_bytes));
            }
        }
        let Some((offset, bytes)) = self.proof_object_span(reference, max_bytes) else {
            return Ok(None);
        };
        let object = self
            .read_uncompressed_object(reference, offset, true, false)?
            .into_object();
        Ok(Some((object, bytes)))
    }

    /// Read a font already loaded by the native page pass, without inserting into a cache.
    #[doc(hidden)]
    pub fn cached_font_for_proof(&self, object: &Object) -> Option<Arc<crate::fonts::FontInfo>> {
        self.font_cache.lock_or_recover().get(&object.as_reference()?).cloned()
    }

    fn proof_object_span(&self, reference: ObjectRef, max_bytes: usize) -> Option<(u64, usize)> {
        let (offset, tail) = self.proof_object_source(reference)?;
        let input = &tail[..tail
            .len()
            .min(MAX_PROOF_OBJECT_INPUT)
            .min(max_bytes / PROOF_OBJECT_PARSE_FACTOR)];
        let header_end = input.iter().position(|&byte| byte == b'\n')?;
        let mut header = std::str::from_utf8(&input[..header_end]).ok()?.split_ascii_whitespace();
        if header.next()?.parse::<u32>().ok()? != reference.id
            || header.next()?.parse::<u16>().ok()? != reference.generation
            || header.next()? != "obj"
        {
            return None;
        }
        // The ordinary loader reads whole lines through the endobj marker that ends the object. ~keep
        let body = &input[header_end + 1..];
        let mut scanner = crate::parser::EndobjScanner::default();
        let marker = scanner.scan(body, 0).or(scanner.skipped)?;
        let last_line = body[marker..].iter().position(|&byte| byte == b'\n')?;
        let extent = header_end + marker + last_line + 2;
        Some((offset, extent * PROOF_OBJECT_PARSE_FACTOR))
    }

    fn proof_object_source(&self, reference: ObjectRef) -> Option<(u64, &[u8])> {
        if self.is_encrypted() || self.xref_reconstructed {
            return None;
        }
        let entry = self.xref.get(reference.id)?;
        if !entry.in_use
            || entry.entry_type != crate::xref::XRefEntryType::Uncompressed
            || entry.generation != reference.generation
        {
            return None;
        }
        let tail = self.source_bytes.get(usize::try_from(entry.offset).ok()?..)?;
        Some((entry.offset, tail))
    }

    pub(super) fn resolve_density_object(&self, object: &Object, remaining: &mut usize) -> Option<Object> {
        use crate::lexer::{Token, token};
        use crate::parser::{parse_stream_header, parse_strict_object};

        let (object, charge) = if let Some(reference) = object.as_reference() {
            let (_, source) = self.proof_object_source(reference)?;
            let limit = source
                .len()
                .min(MAX_PROOF_OBJECT_INPUT)
                .min(*remaining / PROOF_OBJECT_PARSE_FACTOR);
            let body = proof_object_body(&source[..limit], reference)?;
            let (tail, object) = parse_strict_object(body).ok()?;
            let (tail, object) =
                if matches!(object, Object::Dictionary(_)) && matches!(token(tail), Ok((_, Token::StreamStart))) {
                    let (payload, dict) = parse_stream_header(body)?;
                    let length = stream_length(&dict)?;
                    let data = payload.get(..length)?;
                    let tail = stream_end(payload.get(length..)?)?;
                    (
                        tail,
                        Object::Stream {
                            dict,
                            data: crate::parser::shared_or_copied(Some(&self.source_bytes), data),
                        },
                    )
                } else {
                    (tail, object)
                };
            let (tail, Token::ObjEnd) = token(tail).ok()? else {
                return None;
            };
            if !keyword_boundary(tail) {
                return None;
            }
            (object, (limit - tail.len() + 1) * PROOF_OBJECT_PARSE_FACTOR)
        } else {
            proof_clone(object, *remaining)?
        };
        *remaining = remaining.checked_sub(charge)?;
        Some(object)
    }

    pub(super) fn prove_image_stream(&self, reference: ObjectRef, remaining: &mut usize) -> Option<()> {
        use crate::lexer::{Token, token};

        const MAX_HEADER: usize = 1024;
        const MAX_TRAILER: usize = 32;
        let (_, source) = self.proof_object_source(reference)?;
        let limit = source.len().min(MAX_HEADER).min(*remaining / PROOF_OBJECT_PARSE_FACTOR);
        let body = proof_object_body(&source[..limit], reference)?;
        let (payload, dictionary) = crate::parser::parse_stream_header(body)?;
        if dictionary.get("Subtype")?.as_name()? != "Image" {
            return None;
        }
        let payload_start = limit - payload.len();
        let suffix = source.get(payload_start.checked_add(stream_length(&dictionary)?)?..)?;
        let suffix = &suffix[..suffix.len().min(MAX_TRAILER)];
        let (tail, Token::ObjEnd) = token(stream_end(suffix)?).ok()? else {
            return None;
        };
        if !keyword_boundary(tail) {
            return None;
        }
        *remaining =
            remaining.checked_sub((payload_start + suffix.len() - tail.len() + 1) * PROOF_OBJECT_PARSE_FACTOR)?;
        Some(())
    }

    /// Get the PDF version.
    ///
    /// Returns a tuple (major, minor) representing the PDF version.
    /// For example, PDF 1.7 returns (1, 7).
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let (major, minor) = doc.version();
    /// println!("PDF version: {}.{}", major, minor);
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn version(&self) -> (u8, u8) {
        self.version
    }

    /// Get a reference to the trailer dictionary.
    ///
    /// The trailer dictionary contains important document metadata including:
    /// - /Root: Reference to the catalog dictionary
    /// - /Info: Reference to the document info dictionary (optional)
    /// - /Size: Number of entries in the cross-reference table
    /// - /Encrypt: Encryption dictionary (if encrypted)
    /// - /ID: File identifier array
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let trailer = doc.trailer();
    /// if let Some(dict) = trailer.as_dict() {
    ///     if let Some(info_ref) = dict.get("Info") {
    ///         println!("Document has an Info dictionary");
    ///     }
    /// }
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn trailer(&self) -> &Object {
        &self.trailer
    }

    /// Whether the reference identifies a live entry that parsed to its own object: an uncompressed
    /// object that was replaced by a null placeholder after a parse failure does not count, and a
    /// compressed one must be an actual stream member.
    pub(crate) fn has_live_reference(&self, reference: ObjectRef) -> bool {
        use crate::xref::XRefEntryType;
        self.xref.get(reference.id).is_some_and(|entry| match entry.entry_type {
            XRefEntryType::Uncompressed => {
                entry.generation == reference.generation
                    && !self.corrupt_placeholders.lock_or_recover().contains(&reference)
            }
            XRefEntryType::Compressed => {
                reference.generation == 0
                    && u32::try_from(entry.offset)
                        .ok()
                        .and_then(|stream| self.load_object_stream_objects(stream).ok().flatten())
                        .is_some_and(|(members, _)| members.get_shared(&reference.id).is_some())
            }
            XRefEntryType::Free => false,
        })
    }

    /// Return every object ID known to this document.
    ///
    /// Unions the cross-reference table with any object IDs that were
    /// recovered from compressed object streams (which may not have an
    /// explicit xref entry). The result is sorted and deduplicated so
    /// callers can iterate once and write each object exactly once.
    ///
    /// Used by `DocumentEditor::write_full_to_writer` to sweep any
    /// objects that were not reached during the shallow page-tree
    /// traversal (e.g. embedded font sub-objects such as
    /// `DescendantFonts`, `FontFile2`, `ToUnicode`, `FontDescriptor`).
    pub fn all_object_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.xref.all_object_numbers().collect();
        for r in self.object_cache.lock_or_recover().keys() {
            ids.push(r.id);
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Return references to every leaf page, in document order, with a single
    /// page-tree traversal.
    ///
    /// Replaces the O(n²) pattern of calling [`get_page_ref`] in a 0..n loop:
    /// each `get_page_ref(i)` walks the tree from the root and stops at the
    /// i-th leaf, so collecting all n refs walks 1+2+...+n nodes.
    ///
    /// Every node is loaded and classified by its `/Type` (or, without one, by
    /// whether it has `/Kids`), and a branch that fails is skipped.
    pub(crate) fn all_page_refs(&self) -> Result<Vec<ObjectRef>> {
        let catalog = self.catalog_shared()?;
        let catalog_dict = catalog.as_dict().ok_or_else(|| Error::InvalidObjectType {
            expected: "Dictionary".to_string(),
            found: catalog.type_name().to_string(),
        })?;
        let pages_ref = catalog_dict
            .get("Pages")
            .and_then(|p| p.as_reference())
            .ok_or_else(|| Error::InvalidPdf("Catalog missing /Pages entry".to_string()))?;

        let mut out: Vec<ObjectRef> = Vec::new();
        let mut visited: HashSet<ObjectRef> = HashSet::new();
        let generation = self.page_cache_generation();
        self.collect_page_refs(pages_ref, &mut out, &mut visited, generation, 0)?;
        Ok(out)
    }

    fn collect_page_refs(
        &self,
        node_ref: ObjectRef,
        out: &mut Vec<ObjectRef>,
        visited: &mut HashSet<ObjectRef>,
        generation: u64,
        depth: u32,
    ) -> Result<()> {
        if depth >= MAX_PAGE_TREE_DEPTH {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                object_id = node_ref.id,
                max_depth = MAX_PAGE_TREE_DEPTH,
                "page tree depth limit exceeded while collecting page references"
            );
            return Err(Error::RecursionLimitExceeded(MAX_PAGE_TREE_DEPTH));
        }
        if !visited.insert(node_ref) {
            return Ok(());
        }
        let node = self.load_object_shared(node_ref)?;
        let dict = match node.as_dict() {
            Some(d) => d,
            None => return Ok(()),
        };

        // Classified as the per-page walks classify a node, so this numbering matches theirs:
        // only a `Page` is a page, and only a `Pages` node's `/Kids` are walked. ~keep
        let kids = match super::pages::page_tree_node_type(dict) {
            Some("Page") => {
                out.push(node_ref);
                return Ok(());
            }
            Some("Pages") => match self.unwalked_page_kids(dict, visited) {
                Some(k) => k,
                None => return Ok(()),
            },
            _ => return Ok(()),
        };

        // GH#1755: degrade rather than abort. One unloadable branch (corrupt object,
        // recursion limit, ...) must not cost the caller every OTHER page in the
        // document. Matches `collect_all_pages`'s per-kid handling in `pages.rs`, and
        // brings this walker in line with the other four page-tree walkers, which all
        // skip a bad branch instead of failing the whole traversal. ~keep
        let first_leaf = out.len();
        for kid in kids.iter() {
            if self.page_limit.is_some_and(|count| out.len() >= count) {
                break;
            }
            if let Some(kid_ref) = kid.as_reference()
                && let Err(error) = self.collect_page_refs(kid_ref, out, visited, generation, depth + 1)
            {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    error_code = error.telemetry_code(),
                    error_offset = ?error.telemetry_offset(),
                    "error collecting page ref from tree; skipping branch"
                );
            }
        }
        if self.page_limit.is_none_or(|count| out.len() < count) {
            self.verify_subtree_count(dict, out.len() - first_leaf, generation);
        }
        Ok(())
    }

    /// Up to `len` bytes of the document starting at `offset`, or `None` when
    /// `offset` is past the end. Every read of the file body goes through an
    /// absolute offset into the document's own bytes, so no two callers share a
    /// cursor and no read depends on what another thread did first. ~keep
    pub(super) fn bytes_at(&self, offset: u64, len: usize) -> Option<&[u8]> {
        let start = usize::try_from(offset).ok()?;
        let bytes = self.source_bytes.get(start..)?;
        Some(&bytes[..len.min(bytes.len())])
    }

    /// The offset of the last `N G obj` header for every object number in the file body: a later
    /// revision of an object is written after the one it replaces.
    fn scan_object_offsets(&self) -> HashMap<u32, u64> {
        let mut offsets = HashMap::new();
        self.visit_object_headers(|obj_num, start, _| {
            offsets.insert(obj_num, start as u64);
        });
        offsets
    }

    /// The offset of the last header that names both the number and the generation of `obj_ref`.
    fn scanned_generation_offset(&self, obj_ref: ObjectRef) -> Option<u64> {
        let offsets = self.scanned_generation_offsets.get_or_init(|| {
            let mut offsets = HashMap::new();
            self.visit_object_headers(|obj_num, start, after_obj| {
                if let Some(generation) = header_generation(&self.source_bytes[start..after_obj]) {
                    offsets.insert(ObjectRef::new(obj_num, generation), start as u64);
                }
            });
            offsets
        });
        offsets.get(&obj_ref).copied()
    }

    /// Calls `visit` for every `N G obj` header of the file body, in file order, with the object
    /// number, where the header starts and where its `obj` keyword ends.
    fn visit_object_headers(&self, mut visit: impl FnMut(u32, usize, usize)) {
        let content: &[u8] = &self.source_bytes;

        // Read once, and only for a file with an indirect stream length. ~keep
        let mut integers = None;

        let mut pos = 0;
        while let Some((obj_num, start, after_obj)) = next_object_header(content, pos) {
            visit(obj_num, start, after_obj);
            let payload_end = scanned_payload_end(&content[after_obj..], |length| {
                integers
                    .get_or_insert_with(|| integer_objects(content))
                    .get(&length.id)
                    .copied()
            });
            // A header inside a stream payload does not define an object of this file. ~keep
            pos = after_obj + payload_end.unwrap_or(0);
        }
    }

    /// The highest object number with a header in the file body, found by scanning when the xref
    /// omits objects. The scan is shared with [`Self::scan_for_object`]: it runs once per document.
    pub(crate) fn highest_scanned_object_id(&self) -> u32 {
        let mut cache = self.scanned_object_offsets.lock_or_recover();
        let offsets = cache.get_or_insert_with(|| self.scan_object_offsets());
        offsets.keys().copied().max().unwrap_or(0)
    }

    /// Scan the file to find an object by its header.
    ///
    /// This is a fallback method used when an object is not in the xref table
    /// but is referenced by critical structures (like Pages from Catalog).
    /// Some PDFs have incomplete xref tables that are missing entries for
    /// objects that actually exist in the file.
    fn scan_for_object(&self, obj_ref: ObjectRef) -> Result<u64> {
        {
            let scan_cache = self.scanned_object_offsets.lock_or_recover();
            if let Some(offsets) = scan_cache.as_ref() {
                if let Some(&offset) = offsets.get(&obj_ref.id) {
                    return Ok(offset);
                }
                return Err(Error::ObjectNotFound(obj_ref.id, obj_ref.generation));
            }
        }

        tracing::info!(target: LOG_TARGET,
            "Building object offset map from file scan (triggered by object {} {})",
            obj_ref.id,
            obj_ref.generation
        );

        let offsets = self.scan_object_offsets();

        tracing::debug!(target: LOG_TARGET, "File scan found {} objects", offsets.len());

        let result = offsets.get(&obj_ref.id).copied();
        *self.scanned_object_offsets.lock_or_recover() = Some(offsets);

        match result {
            Some(offset) => Ok(offset),
            None => Err(Error::ObjectNotFound(obj_ref.id, obj_ref.generation)),
        }
    }

    /// [`Self::scan_for_object`] for a reference the xref leaves unresolved, without the scan
    /// when the reference is to object 0 and the file holds no header for it.
    ///
    /// Object 0 heads the free list and is never defined (ISO 32000-1 §7.5.4), and producers
    /// write `0 0 R` as a null placeholder. On a well-formed file the scan could only confirm
    /// the absence, after indexing every object header in the file. ~keep
    fn scan_for_unresolved_object(&self, obj_ref: ObjectRef) -> Result<u64> {
        if obj_ref.id == 0 && !self.object_zero_header_exists() {
            return Err(Error::ObjectNotFound(obj_ref.id, obj_ref.generation));
        }
        self.scan_for_object(obj_ref)
    }

    /// Whether the file body holds a `0 G obj` header in the shape [`Self::scan_for_object`]
    /// accepts: the only evidence that a damaged xref hides a real object 0.
    fn object_zero_header_exists(&self) -> bool {
        if let Some(offsets) = self.scanned_object_offsets.lock_or_recover().as_ref() {
            return offsets.contains_key(&0);
        }
        let content: &[u8] = &self.source_bytes;
        memchr::memmem::find_iter(content, b" obj").any(|keyword| {
            let terminated = content
                .get(keyword + 4)
                .is_none_or(|&byte| matches!(byte, b'\n' | b'\r' | b' ' | b'\t' | b'<'));
            let digits_start = |end: usize| {
                content[..end]
                    .iter()
                    .rposition(|byte| !byte.is_ascii_digit())
                    .map_or(0, |separator| separator + 1)
            };
            let generation_start = digits_start(keyword);
            if !terminated || generation_start == 0 || content[generation_start - 1] != b' ' {
                return false;
            }
            let number_end = generation_start - 1;
            let number_start = digits_start(number_end);
            number_start < number_end
                && content[number_start..number_end].iter().all(|digit| *digit == b'0')
                && (number_start == 0 || matches!(content[number_start - 1], b'\n' | b'\r'))
        })
    }

    /// One-time sweep over every known object stream (`/Type /ObjStm`),
    /// used to recover from xref tables that mis-mark compressed objects as
    /// free.
    ///
    /// Some PDF producers emit an xref where a compressed object's slot is
    /// type 0 (free) instead of type 2 (compressed → stream#). The object
    /// is physically stored inside an `ObjStm`, but `scan_for_object` can't
    /// find it because it has no standalone `N G obj` marker in the body.
    ///
    /// The recovery: iterate every uncompressed candidate, peek at the
    /// dictionary, and for those that are `/Type /ObjStm`, parse the stream
    /// and cache everything inside (overwriting any stale `Object::Null`
    /// entries from earlier free-entry short-circuits).
    ///
    /// Runs at most once per document — guarded by `objstm_recovery_done`.
    /// Cost is amortised across every recovered object.
    pub(super) fn recover_from_object_streams(&self) {
        let _warnings = self.warning_scope();
        use crate::objstm::parse_object_stream_in_budget;

        {
            let done = self.objstm_recovery_done.lock_or_recover();
            if *done {
                return;
            }
        }
        let Some(_sweeping) = SweepGuard::enter() else {
            return;
        };

        tracing::debug!(target: LOG_TARGET, "Sweeping object streams to recover xref-flagged-free objects");

        // Find ObjStm candidates by raw pattern search in the file body.
        //
        // Why not iterate xref entries here: the xref is precisely what we
        // don't trust in this recovery path — its offsets may be wrong
        // its type tags may be lying about what each slot contains. A raw
        // search for `N G obj ... /Type /ObjStm` finds every object stream
        // the producer actually wrote, independent of how the xref
        // describes them.
        //
        // Only flip `objstm_recovery_done` after we finish the scan+parse
        // pass, so a later retry can still attempt recovery. ~keep
        let candidates = find_objstm_candidates(&self.source_bytes);
        let generation = self.authentication_generation();

        let mut objstms_found = 0usize;
        let mut recovered = 0usize;
        // What this sweep published, which a later object stream may replace. ~keep
        let mut swept: HashSet<u32> = HashSet::new();
        for (stream_obj_num, offset) in &candidates {
            let stream_ref = ObjectRef::new(*stream_obj_num, 0);
            let stream_obj = match self.load_uncompressed_object(stream_ref, *offset) {
                Ok(obj) => obj,
                Err(_) => continue,
            };

            let is_objstm = stream_obj
                .as_dict()
                .and_then(|d| d.get("Type"))
                .and_then(|t| t.as_name())
                .is_some_and(|n| n == "ObjStm");
            if !is_objstm {
                continue;
            }
            objstms_found += 1;

            // A malformed stream must not load its parameter objects: that can inflate further streams. ~keep
            let direct_parms = crate::objstm::object_stream_layout(&stream_obj)
                .ok()
                .and_then(|_| self.resolve_lzw_decode_parms(&stream_obj));
            let stream_obj: &Object = direct_parms.as_ref().unwrap_or(&stream_obj);

            // Parse the stream body. ISO 32000-2:2020 §7.6.3 says ObjStm
            // shall NOT be individually encrypted, so skip decryption here
            // — mirrors the default branch in `load_compressed_object`. ~keep
            let outcome = match parse_object_stream_in_budget(stream_obj, None, 0, 0, &self.objstm_inflate_budget) {
                Ok(outcome) => outcome,
                Err(error) => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "recover_object_stream",
                        stream_object_id = stream_obj_num,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "skipping malformed object stream during recovery"
                    );
                    continue;
                }
            };
            self.trace_object_stream_recovery_once(*stream_obj_num, &outcome);
            let objects_map = Arc::new(ObjectStreamMembers::from(outcome.objects));
            self.object_stream_cache
                .lock_or_recover()
                .insert(ObjectRef::new(*stream_obj_num, 0), Arc::clone(&objects_map));

            // A header for the object after this stream is a later revision than the member. ~keep
            let superseded: HashSet<u32> = objects_map
                .iter()
                .map(|(obj_num, _)| *obj_num)
                .filter(|&obj_num| {
                    self.scan_for_object(ObjectRef::new(obj_num, 0))
                        .is_ok_and(|header| header > *offset)
                })
                .collect();

            let mut cache = self.object_cache.lock_or_recover();
            if self.authentication_generation() != generation {
                // `authenticate` ran: leave the sweep unfinished so a later read repeats it. ~keep
                return;
            }
            let mut published = false;
            for (obj_num, object) in objects_map.iter() {
                if superseded.contains(obj_num) {
                    continue;
                }
                let cache_ref = ObjectRef::new(*obj_num, 0);
                // Only overwrite entries we'd otherwise have resolved to
                // Null (the free-entry short-circuit caches Null), and members
                // of earlier streams. Never clobber a real object loaded
                // through the normal path. ~keep
                let replaceable = swept.contains(obj_num) || matches!(cache.get(&cache_ref), Some(Object::Null) | None);
                if replaceable {
                    swept.insert(*obj_num);
                    cache.insert_shared(cache_ref, Arc::clone(object));
                    published |= cache
                        .get(&cache_ref)
                        .is_some_and(|value| !matches!(value, Object::Null));
                    recovered += 1;
                }
            }
            if published {
                self.object_recovery_epoch.fetch_add(1, Ordering::Release);
            }
        }

        tracing::debug!(target: LOG_TARGET,
            "Object-stream recovery sweep: {} candidate positions, {} ObjStms, {} objects cached",
            candidates.len(),
            objstms_found,
            recovered
        );

        *self.objstm_recovery_done.lock_or_recover() = true;
    }

    /// Run [`recover_from_object_streams`](Self::recover_from_object_streams)
    /// proactively, once, when this document's xref came from full-file
    /// reconstruction (GH#1774).
    ///
    /// Reconstruction only ever finds objects via a literal "N G obj" header
    /// scan, so it is structurally blind to anything packed inside a
    /// `/ObjStm` — routinely true for font dictionaries etc. in the final
    /// revision of an incrementally-updated PDF. Left unrecovered, such a
    /// reference resolves to `Object::Null` per §7.3.10 on first use, with no
    /// error anywhere: exactly the "86 of 88 pages silently empty" shape of
    /// GH#1774. The sweep is guarded by `objstm_recovery_done`, so calling it
    /// here costs one whole-file scan, not a per-miss cost — the same sweep
    /// `pages.rs::get_page_by_scanning` already runs for the analogous
    /// "compressed object's xref slot is wrong" shape on a *parsed* xref that
    /// mis-flags a compressed object as free. ~keep
    pub(super) fn recover_object_streams_if_reconstructed(&self) {
        if self.xref_reconstructed {
            self.recover_from_object_streams();
        }
    }

    /// Load an object by its reference.
    ///
    /// This function:
    /// 1. Checks the object cache first
    /// 2. If not cached, looks up the byte offset in the xref table
    /// 3. Seeks to that offset and parses the object
    /// 4. Caches the result for future access
    /// 5. If object not in xref but is critical, scans file for it
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The object reference is not in the xref table and file scan fails
    /// - The object is not in use (free object)
    /// - Seeking to the object offset fails
    /// - Parsing the object fails
    /// - A circular reference is detected
    /// - The recursion depth limit is exceeded
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # use xberg_native_pdf::object::ObjectRef;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let obj_ref = ObjectRef::new(1, 0);
    /// let obj = doc.load_object(obj_ref)?;
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn load_object(&self, obj_ref: ObjectRef) -> Result<Object> {
        self.load_object_for_read(obj_ref).map(|loaded| match loaded {
            LoadedObject::Cached(object) => {
                self.count_cached_object_clone(Some(obj_ref));
                Object::clone(&object)
            }
            fresh @ (LoadedObject::Fresh(_) | LoadedObject::Owned(_)) => fresh.into_object(),
        })
    }

    /// Numeric value of the object at `obj_ref`, read without cloning a cached non-numeric object.
    pub(crate) fn load_number(&self, obj_ref: ObjectRef) -> Option<f32> {
        match self.load_object_for_read(obj_ref).ok()?.as_ref() {
            Object::Integer(value) => Some(*value as f32),
            Object::Real(value) => Some(*value as f32),
            _ => None,
        }
    }

    /// Like [`Self::load_object`] but shares a cached object instead of deep-copying it.
    #[doc(hidden)]
    pub fn load_object_shared(&self, obj_ref: ObjectRef) -> Result<Arc<Object>> {
        self.load_object_for_read(obj_ref).map(|loaded| match loaded {
            LoadedObject::Cached(object) | LoadedObject::Fresh(object) => object,
            LoadedObject::Owned(object) => Arc::new(object),
        })
    }

    /// Follows `obj` when it is an indirect reference, without copying it: a direct object is
    /// borrowed in place and a cached one is shared.
    pub(crate) fn resolve_borrowed<'a>(&self, obj: &'a Object) -> Result<ResolvedObject<'a>> {
        match obj.as_reference() {
            Some(reference) => self.load_object_shared(reference).map(ResolvedObject::Shared),
            None => Ok(ResolvedObject::Direct(obj)),
        }
    }

    /// Counts one deep copy of a cached object, for tests that pin a read path to none.
    /// `reference` is the copied object, when the caller knows it.
    pub(super) fn count_cached_object_clone(&self, reference: Option<ObjectRef>) {
        #[cfg(test)]
        {
            self.cached_object_clone_count.fetch_add(1, Ordering::Relaxed);
            if let Some(reference) = reference {
                self.cached_object_clone_ids.lock_or_recover().push(reference.id);
            }
        }
        #[cfg(not(test))]
        let _ = reference;
    }

    /// Object numbers of the cached objects copied since the last call.
    #[cfg(test)]
    pub(crate) fn take_cached_object_clone_ids(&self) -> Vec<u32> {
        std::mem::take(&mut *self.cached_object_clone_ids.lock_or_recover())
    }

    #[cfg(test)]
    pub(crate) fn cached_object_clone_count(&self) -> usize {
        self.cached_object_clone_count.load(Ordering::Relaxed)
    }

    pub(super) fn load_object_for_read(&self, obj_ref: ObjectRef) -> Result<LoadedObject> {
        tracing::trace!(target: LOG_TARGET,
            object_id = obj_ref.id,
            generation = obj_ref.generation,
            "loading object"
        );

        // Check recursion depth (per-thread counter; no lock needed) ~keep
        {
            let depth = RECURSION_DEPTH.with(|d| *d.borrow());
            if depth >= MAX_RECURSION_DEPTH {
                crate::diagnostics::diag_error!(target: LOG_TARGET,
                    "Recursion depth limit exceeded ({}) while loading object {} gen {}",
                    MAX_RECURSION_DEPTH,
                    obj_ref.id,
                    obj_ref.generation
                );
                return Err(Error::RecursionLimitExceeded(MAX_RECURSION_DEPTH));
            }
        }

        // Check for circular references (per-thread stack; concurrent threads
        // resolving the same object do NOT appear as a false cycle) ~keep
        if RESOLVING_STACK.with(|s| s.borrow().contains(&obj_ref)) {
            crate::diagnostics::diag_error!(target: LOG_TARGET,
                "Circular reference detected for object {} gen {} (depth: {})",
                obj_ref.id,
                obj_ref.generation,
                RECURSION_DEPTH.with(|d| *d.borrow())
            );
            return Err(Error::CircularReference(obj_ref));
        }

        // Check cache first (warm path: fully parallel, no serialization). ~keep
        let cached_opt = self.object_cache.lock_or_recover().get_shared(&obj_ref);
        if let Some(cached) = cached_opt {
            return Ok(LoadedObject::Cached(cached));
        }

        let generation = self.authentication_generation();
        let entry = match self.xref.get(obj_ref.id) {
            Some(entry) => entry,
            None => {
                // Object not in xref table - try scanning the file as fallback
                // This handles PDFs with incomplete/corrupted xref tables ~keep
                self.recovery
                    .charge(&crate::extractors::recovery_tally::RecoverySnapshot {
                        xref_misses: 1,
                        ..Default::default()
                    });
                let available: Vec<u32> = self.xref.entries.keys().take(20).collect();
                tracing::trace!(target: LOG_TARGET,
                    "Object {} not in xref table. Total entries: {}. First 20 objects: {:?}",
                    obj_ref.id,
                    self.xref.len(),
                    available
                );

                match self.scan_for_unresolved_object(obj_ref) {
                    Ok(offset) => {
                        self.recovery
                            .charge(&crate::extractors::recovery_tally::RecoverySnapshot {
                                file_scan_recoveries: 1,
                                ..Default::default()
                            });
                        tracing::trace!(target: LOG_TARGET,
                            "Successfully found object {} via file scan at offset {}",
                            obj_ref.id,
                            offset
                        );

                        let _resolving = ResolvingGuard::enter(obj_ref);
                        return self.load_uncompressed_object(obj_ref, offset);
                    }
                    Err(_) => {
                        // PDF Spec §7.3.10: missing object reference "shall be treated as null"
                        // ~keep
                        self.recovery
                            .charge(&crate::extractors::recovery_tally::RecoverySnapshot {
                                objects_treated_as_null: 1,
                                ..Default::default()
                            });
                        tracing::trace!(target: LOG_TARGET,
                            "Object {} gen {} not found (xref + file scan failed), treating as Null per §7.3.10",
                            obj_ref.id,
                            obj_ref.generation
                        );
                        // GH#1774: on a document whose xref came from full-file
                        // reconstruction, "not in the xref table at all" (this
                        // branch) is a materially different situation than a
                        // reference that is legitimately free per §7.3.10 (the
                        // `!entry.in_use` branch above, reached only for an
                        // entry the xref DOES contain) — a reconstructed xref
                        // never emits a free entry in the first place (see
                        // `xref_reconstruction.rs`'s `XRefEntry::uncompressed`
                        // use), so that branch can't fire here regardless. This
                        // one fires when reconstruction's header-only scan
                        // simply never saw the object, which is exactly what
                        // happens for one still compressed inside an `/ObjStm`
                        // that `recover_from_object_streams` (already run
                        // proactively in `open.rs` for a reconstructed xref)
                        // could not recover either — genuinely gone, not a
                        // silent-by-design deletion. Surface it instead of
                        // reproducing the empty-page-with-no-error shape. ~keep
                        if self.xref_reconstructed {
                            let msg = format!(
                                "Object {} {} referenced but absent from the reconstructed xref table \
                                 (not found by header scan or object-stream recovery); treating as Null \
                                 per §7.3.10, but this document's xref was reconstructed and content may \
                                 be missing as a result",
                                obj_ref.id, obj_ref.generation
                            );
                            crate::diagnostics::diag_warn!(target: LOG_TARGET, "{}", msg);
                            self.push_structured_warning(crate::extractors::warnings::Warning {
                                category: crate::extractors::warnings::WarningCategory::XrefRecovery,
                                page: None,
                                message: msg,
                                spec_section: Some("7.3.10"),
                            });
                        }
                        return Ok(self.missing_object(generation, obj_ref));
                    }
                }
            }
        };

        tracing::trace!(target: LOG_TARGET,
            "  → Found in xref: type={:?}, offset={}, gen={}, in_use={}",
            entry.entry_type,
            entry.offset,
            entry.generation,
            entry.in_use
        );

        if !entry.in_use {
            tracing::debug!(target: LOG_TARGET,
                "Object {} is marked as free (not in use). This may be due to a corrupted xref table.",
                obj_ref.id
            );

            // xref flags the object free, but this may be xref corruption
            // rather than an actual deletion. Run two recovery paths before
            // falling back to §7.3.10's null. The branches below apply
            // uniformly for all object ids (critical low-numbered catalog
            // objects and page objects in the thousands); previously low
            // ids took a separate "fall through to loading logic" path
            // that silently hit the Free arm of the entry_type match
            // still ended up Null.
            //
            // Recovery path 1 — standalone `N G obj` marker in the file
            // body. `scan_for_object` builds a whole-file offset map once
            // per document and caches it, so the amortised cost is a
            // single O(filesize) pass no matter how many free-marked
            // objects we probe. ~keep
            if let Ok(scanned_offset) = self.scan_for_unresolved_object(obj_ref) {
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Object {} marked free in xref but found in file scan at offset {}; recovering",
                    obj_ref.id,
                    scanned_offset
                );
                let _resolving = ResolvingGuard::enter(obj_ref);
                return self.load_uncompressed_object(obj_ref, scanned_offset);
            }

            // Recovery path 2 — the object may be compressed inside a
            // `/Type /ObjStm`. Real-world producers have been seen to
            // mis-flag every compressed object's xref slot as free, so
            // sweep the object streams once and recheck the cache. A reference
            // to object 0 still runs the sweep: it republishes every compressed
            // object, which repairs later lookups of objects the xref omits. ~keep
            self.recover_from_object_streams();
            let recovered = self.object_cache.lock_or_recover().get_shared(&obj_ref);
            if let Some(obj) = recovered
                && !matches!(*obj, Object::Null)
            {
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "Object {} recovered from object-stream sweep", obj_ref.id);
                return Ok(LoadedObject::Cached(obj));
            }

            // PDF Spec §7.3.10: free object treated as null ~keep
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                "Free object {} gen {}, treating as Null per §7.3.10",
                obj_ref.id,
                obj_ref.generation
            );
            self.publish_object(generation, obj_ref, Arc::new(Object::Null));
            return Ok(LoadedObject::Owned(Object::Null));
        }

        let _resolving = ResolvingGuard::enter(obj_ref);
        #[cfg(test)]
        inject_resolve_fault(obj_ref)?;

        use crate::xref::XRefEntryType;
        let entry_type = entry.entry_type;
        let entry_offset = entry.offset;
        let entry_gen = entry.generation;
        match entry_type {
            XRefEntryType::Compressed => {
                // Type 2 entry: object is in an object stream
                // entry.offset = stream object number
                // entry.generation = index within stream ~keep
                tracing::trace!(target: LOG_TARGET, "  → Compressed object in stream {}, index {}", entry_offset, entry_gen);
                self.load_compressed_object(obj_ref, entry_offset as u32, entry_gen)
            }
            XRefEntryType::Uncompressed => {
                tracing::trace!(target: LOG_TARGET, "  → Uncompressed object at offset {}", entry_offset);
                self.load_uncompressed_object(obj_ref, entry_offset)
            }
            XRefEntryType::Free => {
                // Free object - shouldn't happen since we check in_use above
                // PDF Spec §7.3.10: treat as null ~keep
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Object {} has type Free despite in_use=true, treating as Null",
                    obj_ref.id
                );
                self.publish_object(generation, obj_ref, Arc::new(Object::Null));
                Ok(LoadedObject::Owned(Object::Null))
            }
        }
    }

    /// Resolve references within an object recursively.
    ///
    /// This utility method resolves indirect references within an object,
    /// handling nested dictionaries and arrays up to a specified depth.
    /// Useful for processing complex PDF structures where properties
    /// may be stored as indirect references.
    ///
    /// # Arguments
    ///
    /// * `obj` - The object to resolve references within
    /// * `max_depth` - Maximum recursion depth to prevent infinite loops
    ///
    /// # Returns
    ///
    /// The object with all references resolved up to max_depth levels.
    /// If a reference cannot be resolved, it is left as-is.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// # let obj = doc.catalog()?;
    /// // Resolve all references in a dictionary up to 3 levels deep
    /// let resolved = doc.resolve_references(&obj, 3)?;
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    pub fn resolve_references(&self, obj: &Object, max_depth: usize) -> Result<Object> {
        if max_depth == 0 {
            return Ok(obj.clone());
        }

        match obj {
            Object::Reference(obj_ref) => match self.load_object(*obj_ref) {
                Ok(resolved) => self.resolve_references(&resolved, max_depth - 1),
                Err(error) => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        operation = "resolve_reference",
                        object_id = obj_ref.id,
                        generation = obj_ref.generation,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "failed to resolve reference"
                    );
                    Ok(obj.clone())
                }
            },

            Object::Dictionary(dict) => {
                let mut resolved_dict = std::collections::HashMap::new();
                for (key, value) in dict.iter() {
                    let resolved_value = self.resolve_references(value, max_depth - 1)?;
                    resolved_dict.insert(key.clone(), resolved_value);
                }
                Ok(Object::Dictionary(resolved_dict))
            }

            Object::Array(arr) => {
                let resolved_arr: Result<Vec<Object>> = arr
                    .iter()
                    .map(|item| self.resolve_references(item, max_depth - 1))
                    .collect();
                Ok(Object::Array(resolved_arr?))
            }

            _ => Ok(obj.clone()),
        }
    }

    /// Resolve a single-level indirect reference (PDF spec §7.3.10).
    ///
    /// If `obj` is `Object::Reference(...)`, loads and returns the target object.
    /// For any other object type, returns a clone unchanged. This is the
    /// canonical way to handle "any value may be a direct or indirect reference"
    /// throughout the parser.
    pub(super) fn resolve_obj_ref(&self, obj: &Object) -> Object {
        if let Some(obj_ref) = obj.as_reference() {
            match self.load_object(obj_ref) {
                Ok(resolved) => resolved,
                Err(error) => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        operation = "resolve_indirect_reference",
                        object_id = obj_ref.id,
                        generation = obj_ref.generation,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "failed to resolve indirect reference"
                    );
                    obj.clone()
                }
            }
        } else {
            obj.clone()
        }
    }

    /// Peek at an XObject's /Subtype without loading the full object.
    /// Returns true if the XObject is a Form XObject, false if Image or unknown.
    /// For compressed objects or on any error, returns true (conservative — will load fully).
    pub fn is_form_xobject(&self, obj_ref: ObjectRef) -> bool {
        {
            if self.image_xobject_cache.lock_or_recover().contains(&obj_ref) {
                return false;
            }
        }

        let cached_opt = self.object_cache.lock_or_recover().get_shared(&obj_ref);
        if let Some(cached) = cached_opt {
            let is_form = cached
                .as_dict()
                .and_then(|d| d.get("Subtype"))
                .and_then(|s| s.as_name())
                == Some("Form");
            if !is_form {
                self.image_xobject_cache.lock_or_recover().insert(obj_ref);
            }
            return is_form;
        }

        let entry = match self.xref.get(obj_ref.id) {
            Some(e) => e,
            None => return true,
        };

        // Only peek uncompressed objects — compressed ones require full load ~keep
        use crate::xref::XRefEntryType;
        if entry.entry_type != XRefEntryType::Uncompressed || !entry.in_use {
            return true;
        }

        let Some(data) = self.bytes_at(entry.offset, 1024) else {
            return true;
        };

        if let Some(pos) = data.windows(8).position(|w| w == b"/Subtype") {
            let after = &data[pos + 8..];
            let trimmed = after
                .iter()
                .position(|&b| b != b' ' && b != b'\t' && b != b'\r' && b != b'\n');
            if let Some(start) = trimmed {
                let name_data = &after[start..];
                if name_data.starts_with(b"/Form") {
                    return true;
                }
                self.image_xobject_cache.lock_or_recover().insert(obj_ref);
                return false;
            }
        }

        true
    }

    /// Load an uncompressed object (Type 1 xref entry).
    fn load_uncompressed_object(&self, obj_ref: ObjectRef, offset: u64) -> Result<LoadedObject> {
        self.load_uncompressed_object_impl(obj_ref, offset, false)
    }

    /// Recursively decrypt every `Object::String` inside `obj` using the
    /// per-object key derived from `obj_num`/`gen_num`. Stream data is left
    /// to [`Self::decrypt_loaded_stream`]. The `/Encrypt` dictionary itself
    /// must never be passed to this function; its strings are key material,
    /// not ciphertext.
    ///
    /// Per ISO 32000-1:2008 §7.6.2, strings inside encrypted-document
    /// objects are individually encrypted with the standard encryption
    /// algorithm. Parsed string tokens hold raw ciphertext and must be
    /// decrypted before downstream consumers (widget text, form field
    /// values, outlines, document info) can read them.
    fn decrypt_strings_in_object(handler: &EncryptionHandler, obj: &mut Object, obj_num: u32, gen_num: u32) {
        // A failure here leaves ciphertext in place for downstream readers, so
        // it must be visible — but this walk recurses through every array and
        // dictionary, so logging per string would emit thousands of identical
        // events for one broken key. Count instead, and report once per
        // object. ~keep
        let mut failed = 0usize;
        Self::decrypt_strings_in_object_inner(handler, obj, obj_num, gen_num, &mut failed);
        if failed > 0 {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                object_id = obj_num,
                generation = gen_num,
                count = failed,
                "string decryption failed; ciphertext left in place"
            );
        }
    }

    fn decrypt_strings_in_object_inner(
        handler: &EncryptionHandler,
        obj: &mut Object,
        obj_num: u32,
        gen_num: u32,
        failed: &mut usize,
    ) {
        match obj {
            Object::String(bytes) => match handler.decrypt_string(bytes, obj_num, gen_num) {
                Ok(decrypted) => *bytes = decrypted,
                Err(e) => {
                    *failed += 1;
                    tracing::trace!(target: LOG_TARGET,
                        object_id = obj_num,
                        generation = gen_num,
                        "string decryption failed: {}",
                        e
                    );
                }
            },
            Object::Array(items) => {
                for item in items {
                    Self::decrypt_strings_in_object_inner(handler, item, obj_num, gen_num, failed);
                }
            }
            Object::Dictionary(dict) => {
                for value in dict.values_mut() {
                    Self::decrypt_strings_in_object_inner(handler, value, obj_num, gen_num, failed);
                }
            }
            Object::Stream { dict, .. } => {
                // Stream *data* is decrypted separately in
                // `decode_stream_with_encryption`. Its dict may still
                // contain encrypted strings (e.g., /Metadata). ~keep
                for value in dict.values_mut() {
                    Self::decrypt_strings_in_object_inner(handler, value, obj_num, gen_num, failed);
                }
            }
            _ => {}
        }
    }

    /// Implementation with recursion guard to prevent infinite loops.
    pub(super) fn load_uncompressed_object_impl(
        &self,
        obj_ref: ObjectRef,
        offset: u64,
        already_corrected: bool,
    ) -> Result<LoadedObject> {
        self.read_uncompressed_object(obj_ref, offset, already_corrected, true)
    }

    fn read_uncompressed_object(
        &self,
        obj_ref: ObjectRef,
        offset: u64,
        already_corrected: bool,
        cache: bool,
    ) -> Result<LoadedObject> {
        // The header and the body are read through ONE cursor, private to this
        // call, over the document's own bytes. The body read continues from where
        // the header read stopped, so the two must not be separable: a cursor any
        // other reader can move between them reads the body of a different object.
        // ~keep
        // Cap a single header-line read so a CR-terminated PDF (legal per ISO
        // 32000-1) whose next LF is far away — or absent for the rest of the
        // file — cannot make one `read_until` call allocate without limit
        // before any size check runs. MAX_BYTES on the body loop further down
        // does not cover this: it only checks *between* calls, and both reads
        // in this header phase had no cap of their own at all. A well-formed
        // header is a handful of bytes, so this is comfortably above any
        // legitimate header line while still bounding the pathological case.
        // ~keep
        const MAX_HEADER_LINE_BYTES: u64 = 64 * 1024; // 64 KB safety limit per header line ~keep
        let mut cursor = Cursor::new(&self.source_bytes[..]);
        let (header_bytes, full_header) = {
            let reader = &mut cursor;
            reader.seek(SeekFrom::Start(offset))?;

            let mut header_bytes = Vec::new();
            let bytes_read = reader
                .by_ref()
                .take(MAX_HEADER_LINE_BYTES)
                .read_until(b'\n', &mut header_bytes)?;

            if bytes_read == 0 {
                // The offset is at or past the end of the file, so look for the header itself. ~keep
                if !already_corrected
                    && let Ok(scan_offset) = self.scan_for_object(obj_ref)
                    && scan_offset != offset
                {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        operation = "load_uncompressed_object",
                        error_code = "xref_offset_past_end",
                        error_offset = offset,
                        recovered_offset = scan_offset,
                        object_id = obj_ref.id,
                        generation = obj_ref.generation,
                        "retrying PDF object load at scan-reported offset"
                    );
                    return self.read_uncompressed_object(obj_ref, scan_offset, true, cache);
                }
                let msg = format!("Unexpected EOF while reading object {} header", obj_ref.id);
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "{}", msg);
                // also push into structured sink so
                // callers can retrieve as data via flatten_warnings. ~keep
                self.push_structured_warning(crate::extractors::warnings::Warning {
                    category: crate::extractors::warnings::WarningCategory::EofPremature,
                    page: None,
                    message: msg,
                    spec_section: Some("7.5"),
                });
                return Err(Error::UnexpectedEof);
            }

            let line = String::from_utf8_lossy(&header_bytes);

            // Handle multi-line object headers ~keep
            let mut full_header = line.to_string();
            let max_header_lines = 5;
            let mut lines_read = 1;

            while !has_standalone_obj_keyword(full_header.as_bytes()) && lines_read < max_header_lines {
                let mut next_bytes = Vec::new();
                // Same cap as the first header-line read above: without it, a
                // CR-terminated stream with no standalone "obj" keyword would
                // just move the unbounded single-call read from the first
                // line to this continuation read instead of bounding it. ~keep
                let next_read = reader
                    .by_ref()
                    .take(MAX_HEADER_LINE_BYTES)
                    .read_until(b'\n', &mut next_bytes)?;
                if next_read == 0 {
                    break;
                }
                let next_line = String::from_utf8_lossy(&next_bytes);
                full_header.push(' ');
                full_header.push_str(&next_line);
                lines_read += 1;
            }
            (header_bytes, full_header)
        };

        let parts: Vec<&str> = full_header.split_whitespace().collect();

        let obj_pos = parts
            .iter()
            .position(|&p| p == "obj" || (p.starts_with("obj") && !p.starts_with("endobj")));

        let obj_pos = match obj_pos {
            Some(pos) if pos >= 2 => pos,
            _ => {
                // Only try backwards search once to prevent infinite recursion ~keep
                if !already_corrected {
                    // xref offset might be incorrect (pointing to object body instead of header)
                    // Try searching backwards for the object header ~keep
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        "No object header at offset {}, searching backwards for object {} {} obj",
                        offset,
                        obj_ref.id,
                        obj_ref.generation
                    );

                    if let Ok(corrected_offset) = self.find_object_header_backwards(obj_ref, offset) {
                        crate::diagnostics::diag_warn!(target: LOG_TARGET,
                            "Found object header at offset {} (xref said {})",
                            corrected_offset,
                            offset
                        );
                        return self.load_uncompressed_object_impl(obj_ref, corrected_offset, true);
                    }
                }

                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    operation = "load_uncompressed_object",
                    error_code = "malformed_object_header",
                    error_offset = offset,
                    object_id = obj_ref.id,
                    generation = obj_ref.generation,
                    "PDF object recovery failed"
                );
                return Err(Error::ParseError {
                    offset: offset as usize,
                    reason: format!("Expected object header, found: {}", full_header.trim()),
                });
            }
        };

        let _obj_pos = obj_pos;

        // Parse the object number and generation from header. If either
        // fails to parse as a number, the xref-reported offset is pointing
        // into the middle of a previous object's tail (e.g. xref says 12345
        // but the real `N G obj` header starts at 12348 because three bytes
        // of CR/LF/terminator got mis-accounted for by the producer — a
        // pattern seen in the wild). Fall back to the whole-file scan
        // cache: if scan recorded a different offset for this id, retry
        // from there before giving up. ~keep
        let obj_num_parsed = parts[0].parse::<u32>();
        let gen_num_parsed = parts[1].parse::<u16>();
        if !already_corrected
            && (obj_num_parsed.is_err() || gen_num_parsed.is_err())
            && let Ok(scan_offset) = self.scan_for_object(obj_ref)
            && scan_offset != offset
        {
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                operation = "load_uncompressed_object",
                error_code = "invalid_object_header_number",
                error_offset = offset,
                recovered_offset = scan_offset,
                object_id = obj_ref.id,
                generation = obj_ref.generation,
                "retrying PDF object load at scan-reported offset"
            );
            return self.load_uncompressed_object_impl(obj_ref, scan_offset, true);
        }
        let obj_num: u32 = obj_num_parsed.map_err(|_| Error::ParseError {
            offset: offset as usize,
            reason: format!("Invalid object number in header: {}", parts[0]),
        })?;
        let gen_num: u16 = gen_num_parsed.map_err(|_| Error::ParseError {
            offset: offset as usize,
            reason: format!("Invalid generation number in header: {}", parts[1]),
        })?;

        // An xref entry that points at another object's valid header must not
        // poison the cache under the requested reference. Retry once at the
        // whole-file scan's offset for the requested object, then fail closed
        // if that header still disagrees. ~keep
        if obj_num != obj_ref.id || gen_num != obj_ref.generation {
            // The last header of a number may name another generation than the reference, also when
            // a fallback for a broken offset is what led here. ~keep
            let retry_offset = if already_corrected {
                (obj_num == obj_ref.id)
                    .then(|| self.scanned_generation_offset(obj_ref))
                    .flatten()
            } else {
                self.scan_for_object(obj_ref)
                    .ok()
                    .map(|latest| self.scanned_generation_offset(obj_ref).unwrap_or(latest))
            }
            .filter(|&scan_offset| scan_offset != offset);
            if let Some(scan_offset) = retry_offset {
                self.recovery
                    .charge(&crate::extractors::recovery_tally::RecoverySnapshot {
                        file_scan_recoveries: 1,
                        ..Default::default()
                    });
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    operation = "load_uncompressed_object",
                    error_code = "object_reference_mismatch",
                    error_offset = offset,
                    recovered_offset = scan_offset,
                    expected_object_id = obj_ref.id,
                    expected_generation = obj_ref.generation,
                    found_object_id = obj_num,
                    found_generation = gen_num,
                    "retrying PDF object load at scan-reported offset"
                );
                return self.load_uncompressed_object_impl(obj_ref, scan_offset, true);
            }

            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                operation = "load_uncompressed_object",
                error_code = "object_reference_mismatch",
                error_offset = offset,
                expected_object_id = obj_ref.id,
                expected_generation = obj_ref.generation,
                found_object_id = obj_num,
                found_generation = gen_num,
                "PDF object header does not match requested reference"
            );
            return Err(Error::ParseError {
                offset: offset as usize,
                reason: format!(
                    "Object reference mismatch: expected {} {} obj, found {} {} obj",
                    obj_ref.id, obj_ref.generation, obj_num, gen_num
                ),
            });
        }

        // Check if there's content after "obj" on the same line
        // Some PDFs have "N G obj\n<<..." while others have "N G obj<<..." on one line ~keep
        // The object text is a contiguous range of the document's own bytes, so it
        // is sliced rather than copied; the parser slices stream payloads out of it
        // the same way. ~keep
        let body_start = usize::try_from(cursor.position())
            .unwrap_or(usize::MAX)
            .min(self.source_bytes.len());
        let first_line_end = usize::try_from(offset)
            .ok()
            .and_then(|start| start.checked_add(header_bytes.len()));
        let mut data_start = body_start;
        let mut prefix: Vec<u8> = Vec::new();

        if let Some(obj_keyword_pos) = header_bytes.windows(3).position(|w| w == b"obj") {
            let after_obj_pos = obj_keyword_pos + 3;

            let mut content_start = after_obj_pos;
            while content_start < header_bytes.len()
                && (header_bytes[content_start] == b' '
                    || header_bytes[content_start] == b'\t'
                    || header_bytes[content_start] == b'\r')
            {
                content_start += 1;
            }

            // If there's a newline, skip it (normal case: "N G obj\n")
            // If there's content (like "<<"), include it (malformed case: "N G obj<<...") ~keep
            if content_start < header_bytes.len() && header_bytes[content_start] != b'\n' {
                // Contiguous with the body unless continuation header lines were read in between.
                match usize::try_from(offset)
                    .ok()
                    .and_then(|start| start.checked_add(content_start))
                {
                    Some(remainder_start) if first_line_end == Some(body_start) => data_start = remainder_start,
                    _ => prefix.extend_from_slice(&header_bytes[content_start..]),
                }
                tracing::trace!(target: LOG_TARGET,
                    "Object {} has content after 'obj' on header line ({} bytes)",
                    obj_ref.id,
                    header_bytes.len() - content_start
                );
            }
        }

        // Body, scanned from where the header left off.
        // Use byte limit instead of line count — large uncompressed streams can have
        // hundreds of thousands of short lines (e.g., vector path drawing commands). ~keep
        const MAX_BYTES: usize = 100 * 1024 * 1024; // 100 MB safety limit ~keep

        let source: &[u8] = &self.source_bytes;
        let mut data_end = body_start;
        let mut line_start = body_start;
        let mut payload_skipped = false;
        // A string or `stream` keyword opened on the header line carries into the body. ~keep
        let mut scanner = crate::parser::EndobjScanner::default();
        if let Some(keyword) = header_bytes.windows(3).position(|w| w == b"obj") {
            scanner.scan(&header_bytes[keyword + 3..], 0);
            scanner.skipped = None;
        }
        let length_of = |reference: ObjectRef| {
            if reference == obj_ref {
                return None;
            }
            usize::try_from(self.load_object_shared(reference).ok()?.as_integer()?).ok()
        };
        loop {
            let line_end =
                memchr::memchr(b'\n', &source[line_start..]).map_or(source.len(), |newline| line_start + newline + 1);
            let bytes_read = line_end - line_start;
            let data_len = prefix.len() + (data_end - data_start);

            if data_len > MAX_BYTES {
                data_end = scanner.skipped.unwrap_or(data_end);
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Object {} exceeded maximum byte limit ({} bytes), truncating",
                    obj_ref.id,
                    MAX_BYTES
                );
                break;
            }

            if bytes_read == 0 {
                if let Some(skipped) = scanner.skipped {
                    data_end = skipped;
                    break;
                }
                let msg = format!(
                    "Unexpected EOF while reading object {} (no endobj found after {} bytes)",
                    obj_ref.id, data_len
                );
                crate::diagnostics::diag_warn!(target: LOG_TARGET, "{}", msg);
                // structured-warnings sink. ~keep
                self.push_structured_warning(crate::extractors::warnings::Warning {
                    category: crate::extractors::warnings::WarningCategory::EofPremature,
                    page: None,
                    message: msg,
                    spec_section: Some("7.5"),
                });
                // Don't fail - try to parse what we have ~keep
                break;
            }

            let chunk = &source[line_start..line_end];
            if let Some(end) = scanner.scan(chunk, line_start) {
                data_end = end;
                break;
            }

            data_end = line_end;
            line_start = line_end;

            // A stream whose /Length lands on `endstream` is stepped over rather than
            // scanned: scanning it pages in every payload byte, an image nothing decodes
            // included. The scan would stop early only on an `endobj` inside the payload. ~keep
            if !payload_skipped
                && prefix.is_empty()
                && let Some(payload_end) = declared_stream_payload_end(source, data_start, chunk, line_end, &length_of)
                && payload_end - data_start <= MAX_BYTES
            {
                payload_skipped = true;
                data_end = payload_end;
                line_start = payload_end;
            }
        }

        let data: bytes::Bytes = if prefix.is_empty() {
            self.source_bytes.slice(data_start..data_end)
        } else {
            prefix.extend_from_slice(&source[body_start..data_end]);
            bytes::Bytes::from(prefix)
        };

        tracing::trace!(target: LOG_TARGET,
            "About to parse object {} gen {} ({} bytes)",
            obj_ref.id,
            obj_ref.generation,
            data.len()
        );

        let _warnings = self.warning_scope();
        let mut obj = match crate::parser::parse_object_shared(&data, &self.source_bytes, &length_of) {
            Ok((_, parsed_obj)) => parsed_obj,
            Err(e) => {
                let error_kind = match &e {
                    nom::Err::Incomplete(_) => "Incomplete data",
                    nom::Err::Error(err) | nom::Err::Failure(err) => match err.code {
                        nom::error::ErrorKind::Eof => "Unexpected EOF",
                        nom::error::ErrorKind::Tag => "Expected tag not found",
                        nom::error::ErrorKind::Fail => "Parse failed",
                        _ => "Parse error",
                    },
                };
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Object {} at offset {} is corrupted ({}), using Null placeholder. \
                     This may result in missing content from the PDF.",
                    obj_ref.id,
                    offset,
                    error_kind
                );
                self.corrupt_placeholders.lock_or_recover().insert(obj_ref);
                Object::Null
            }
        };

        // Read before the decision to decrypt, so bytes left encrypted are never published after it. ~keep
        let generation = self.authentication_generation();
        let is_encrypt_dict = *self.encrypt_dict_ref.lock_or_recover() == Some(obj_ref);
        if !is_encrypt_dict {
            let handler_guard = self.encryption_handler.lock_or_recover();
            if let Some(handler) = handler_guard.as_ref()
                && handler.is_authenticated()
            {
                Self::decrypt_strings_in_object(handler, &mut obj, obj_ref.id, obj_ref.generation as u32);
            }
            drop(handler_guard);
            self.decrypt_loaded_stream(obj_ref, &mut obj);
        }

        if cache {
            let shared = Arc::new(obj);
            self.publish_object(generation, obj_ref, Arc::clone(&shared));
            return Ok(LoadedObject::Fresh(shared));
        }

        Ok(LoadedObject::Owned(obj))
    }

    /// Load a compressed object from an object stream (Type 2 xref entry).
    ///
    /// # Arguments
    ///
    /// * `obj_ref` - The object reference being loaded
    /// * `stream_obj_num` - The object number of the object stream
    /// * `index_in_stream` - The index within the stream (unused but provided for completeness)
    pub(super) fn load_compressed_object(
        &self,
        obj_ref: ObjectRef,
        stream_obj_num: u32,
        _index_in_stream: u16,
    ) -> Result<LoadedObject> {
        tracing::trace!(target: LOG_TARGET,
            object_id = obj_ref.id,
            stream_object_id = stream_obj_num,
            "loading compressed object from object stream"
        );

        if let Err(error) = self.ensure_encryption_initialized() {
            trace_recoverable_pdf_error("initialize_object_stream_encryption", &error);
        }
        let generation = self.authentication_generation();

        let Some((objects_map, newly_parsed)) = self.load_object_stream_objects(stream_obj_num)? else {
            return Ok(self.missing_object(generation, obj_ref));
        };

        let obj = match objects_map.get_shared(&obj_ref.id) {
            Some(shared) => LoadedObject::Fresh(Arc::clone(shared)),
            None => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "load_compressed_object",
                    error_code = "missing_stream_object",
                    object_id = obj_ref.id,
                    stream_object_id = stream_obj_num,
                    "treating missing compressed object as null"
                );
                self.missing_object(generation, obj_ref)
            }
        };

        if newly_parsed {
            self.cache_object_stream_entries(stream_obj_num, &objects_map, generation);
        }
        Ok(obj)
    }

    fn load_object_stream_objects(&self, stream_obj_num: u32) -> Result<Option<(Arc<ObjectStreamMembers>, bool)>> {
        use crate::objstm::parse_object_stream_in_budget;

        let stream_ref = ObjectRef::new(stream_obj_num, 0);
        if let Some(cached) = self.object_stream_cache.lock_or_recover().get(&stream_ref).cloned() {
            return Ok(Some((cached, false)));
        }
        let _warnings = self.warning_scope();
        let Some(stream_entry) = self.xref.get(stream_obj_num) else {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "load_object_stream",
                error_code = "missing_xref_entry",
                stream_object_id = stream_obj_num,
                "treating compressed object as null"
            );
            return Ok(None);
        };
        if stream_entry.entry_type != crate::xref::XRefEntryType::Uncompressed {
            return Err(Error::InvalidPdf(format!(
                "object stream {} is not an uncompressed object",
                stream_obj_num
            )));
        }
        let stream_obj = self.load_uncompressed_object(stream_ref, stream_entry.offset)?;
        // A malformed stream must not load its parameter objects: that can inflate further streams. Resolved
        // before the handler is locked: loading objects may lock it. ~keep
        let direct_parms = crate::objstm::object_stream_layout(&stream_obj)
            .ok()
            .and_then(|_| self.resolve_lzw_decode_parms(&stream_obj));
        let stream_obj: &Object = direct_parms.as_ref().unwrap_or(&stream_obj);
        let handler_ref = self.encryption_handler.lock_or_recover();
        let outcome = if let Some(handler) = handler_ref.as_ref() {
            match parse_object_stream_in_budget(stream_obj, None, 0, 0, &self.objstm_inflate_budget) {
                Ok(outcome) => outcome,
                Err(_) => {
                    let decrypt_fn =
                        |data: &[u8]| -> Result<Vec<u8>> { handler.decrypt_stream(data, stream_obj_num, 0) };
                    parse_object_stream_in_budget(
                        stream_obj,
                        Some(&decrypt_fn),
                        stream_obj_num,
                        0,
                        &self.objstm_inflate_budget,
                    )?
                }
            }
        } else {
            parse_object_stream_in_budget(stream_obj, None, 0, 0, &self.objstm_inflate_budget)?
        };
        drop(handler_ref);
        self.trace_object_stream_recovery_once(stream_obj_num, &outcome);
        let parsed = Arc::new(ObjectStreamMembers::from(outcome.objects));
        self.object_stream_cache
            .lock_or_recover()
            .insert(stream_ref, Arc::clone(&parsed));
        Ok(Some((parsed, true)))
    }

    pub(super) fn trace_object_stream_recovery_once(
        &self,
        stream_obj_num: u32,
        outcome: &crate::objstm::ObjectStreamParseOutcome,
    ) {
        if !outcome.has_recovery() {
            return;
        }
        if self
            .object_stream_telemetry_seen
            .lock_or_recover()
            .should_emit(stream_obj_num)
        {
            outcome.trace_recovery();
        }
    }

    /// The generation an object read that starts now may publish under; `authenticate` moves it on.
    pub(super) fn authentication_generation(&self) -> u64 {
        self.authentication_generation.load(Ordering::Acquire)
    }

    /// Caches `object` unless `authenticate` ran since `generation`: what was read before it may still be
    /// encrypted, or be `Null` for what could not be decrypted.
    pub(super) fn publish_object(&self, generation: u64, obj_ref: ObjectRef, object: Arc<Object>) {
        let mut cache = self.object_cache.lock_or_recover();
        if self.authentication_generation() == generation {
            cache.insert_shared(obj_ref, object);
        }
    }

    /// The null for an object the file does not hold, cached like any other object so that a later read
    /// neither looks for it again nor takes it for a null of the file.
    fn missing_object(&self, generation: u64, obj_ref: ObjectRef) -> LoadedObject {
        self.publish_object(generation, obj_ref, Arc::clone(&self.missing_object));
        LoadedObject::Fresh(Arc::clone(&self.missing_object))
    }

    fn cache_object_stream_entries(&self, stream_obj_num: u32, objects_map: &ObjectStreamMembers, generation: u64) {
        let mut published = false;
        let mut cache = self.object_cache.lock_or_recover();
        if self.authentication_generation() != generation {
            return;
        }
        for (obj_num, object) in objects_map.iter() {
            let cache_ref = ObjectRef::new(*obj_num, 0);
            let should_cache = if let Some(entry) = self.xref.get(*obj_num) {
                entry.entry_type == crate::xref::XRefEntryType::Compressed && entry.offset == stream_obj_num as u64
            } else {
                true
            };
            if should_cache {
                let previously_missing = cache.get(&cache_ref).is_none_or(|value| matches!(value, Object::Null));
                cache.insert_shared(cache_ref, Arc::clone(object));
                published |= previously_missing
                    && cache
                        .get(&cache_ref)
                        .is_some_and(|value| !matches!(value, Object::Null));
            } else {
                tracing::trace!(target: LOG_TARGET,
                    object_id = obj_num,
                    stream_object_id = stream_obj_num,
                    "not caching object from stream — xref points elsewhere"
                );
            }
        }
        drop(cache);
        if published {
            self.object_recovery_epoch.fetch_add(1, Ordering::Release);
        }
    }

    /// Find object header by searching backwards from a given offset.
    ///
    /// Some PDF generators create xref tables with incorrect offsets that point
    /// to the object body instead of the header. This function searches backwards
    /// from the xref offset to find the actual "N G obj" header.
    ///
    /// We search up to 100 bytes backwards, looking for a line that matches
    /// the expected object header format.
    fn find_object_header_backwards(&self, obj_ref: ObjectRef, wrong_offset: u64) -> Result<u64> {
        if wrong_offset == 0 {
            return Err(Error::ParseError {
                offset: wrong_offset as usize,
                reason: "Cannot search backwards from offset 0".to_string(),
            });
        }

        let search_distance = std::cmp::min(100, wrong_offset);
        let search_start = wrong_offset - search_distance;

        let buffer = self
            .bytes_at(search_start, search_distance as usize + 100)
            .unwrap_or_default();
        let bytes_read = buffer.len();

        if bytes_read == 0 {
            return Err(Error::ParseError {
                offset: wrong_offset as usize,
                reason: "Could not read backwards search region".to_string(),
            });
        }

        // Build the expected header pattern as bytes (NOT string to avoid UTF-8 corruption) ~keep
        let expected_header = format!("{} {} obj", obj_ref.id, obj_ref.generation);
        let pattern_bytes = expected_header.as_bytes();

        // Search for the byte pattern directly (avoids UTF-8 conversion issues with binary data)
        // Find the match closest to wrong_offset (prefer before, but allow small offsets after)
        // ~keep
        let mut best_match: Option<(usize, i64)> = None;

        for (i, window) in buffer[..bytes_read].windows(pattern_bytes.len()).enumerate() {
            if window == pattern_bytes {
                let candidate_offset = search_start + i as u64;
                let distance = (candidate_offset as i64) - (wrong_offset as i64);

                // Accept matches within -100 to +10 bytes of wrong_offset
                // (xref might be slightly off by a few bytes) ~keep
                if (-100..=10).contains(&distance) {
                    let is_better = best_match
                        .as_ref()
                        .is_none_or(|(_, best_dist)| distance.abs() < best_dist.abs());

                    if is_better {
                        best_match = Some((i, distance));
                    }
                }
            }
        }

        if let Some((pos, distance)) = best_match {
            let absolute_offset = search_start + pos as u64;
            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                "Found object header '{}' at offset {} ({:+} bytes from xref at {})",
                expected_header,
                absolute_offset,
                distance,
                wrong_offset
            );
            return Ok(absolute_offset);
        }

        // Try with whitespace variations (space, double-space, tab between obj_id and gen) ~keep
        let patterns = [
            format!("{} {} obj", obj_ref.id, obj_ref.generation).into_bytes(),
            format!("{}  {} obj", obj_ref.id, obj_ref.generation).into_bytes(),
            format!("{}\t{} obj", obj_ref.id, obj_ref.generation).into_bytes(),
            format!("{} {}\tobj", obj_ref.id, obj_ref.generation).into_bytes(),
        ];

        for pattern in &patterns {
            let mut best_match: Option<(usize, i64)> = None;

            for (i, window) in buffer[..bytes_read].windows(pattern.len()).enumerate() {
                if window == pattern.as_slice() {
                    let candidate_offset = search_start + i as u64;
                    let distance = (candidate_offset as i64) - (wrong_offset as i64);

                    if (-100..=10).contains(&distance) {
                        let is_better = best_match
                            .as_ref()
                            .is_none_or(|(_, best_dist)| distance.abs() < best_dist.abs());

                        if is_better {
                            best_match = Some((i, distance));
                        }
                    }
                }
            }

            if let Some((pos, distance)) = best_match {
                let absolute_offset = search_start + pos as u64;
                crate::diagnostics::diag_warn!(target: LOG_TARGET,
                    "Found object header '{}' at offset {} ({:+} bytes, pattern match)",
                    expected_header,
                    absolute_offset,
                    distance
                );
                return Ok(absolute_offset);
            }
        }

        Err(Error::ParseError {
            offset: wrong_offset as usize,
            reason: format!(
                "Could not find object header '{}' within {} bytes before offset",
                expected_header, search_distance
            ),
        })
    }
}
