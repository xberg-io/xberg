//! What a damaged file has lost: pages whose content streams cannot be read in full, and a file
//! that stops before its end. Nothing here changes what is extracted.

use super::*;

/// Whether the file is missing its end: no `startxref` or `%%EOF`, or objects after the last one.
/// Trailing bytes that are not objects are allowed.
fn ends_properly(bytes: &[u8]) -> bool {
    static OBJECT_HEADER: std::sync::LazyLock<Option<regex::bytes::Regex>> =
        std::sync::LazyLock::new(|| regex::bytes::Regex::new(r"(?-u)\d+[ \t\r\n]+\d+[ \t\r\n]+obj\b").ok());
    let Some(startxref) = memchr::memmem::rfind(bytes, b"startxref") else {
        return false;
    };
    let Some(eof) = memchr::memmem::rfind(bytes, b"%%EOF") else {
        return false;
    };
    if eof < startxref + b"startxref".len() {
        return false;
    }
    let end = eof + b"%%EOF".len();
    !OBJECT_HEADER
        .as_ref()
        .is_some_and(|header| header.is_match(&bytes[end..]))
}

/// Whether zlib data stops before its final block, or is corrupt. Data that only lacks its
/// checksum holds every byte and is complete. A bad header is left to the decoder's fallbacks.
fn zlib_ends_early(data: &[u8], limit: u64) -> bool {
    let [method, flags, body @ ..] = data else {
        return false;
    };
    if method & 0x0f != 8 || u16::from_be_bytes([*method, *flags]) % 31 != 0 {
        // The decoder also accepts raw deflate when there is no zlib wrapper.
        return !matches!(inflate_reaches_end(data, false, limit), Ok(true));
    }
    match inflate_reaches_end(data, true, limit) {
        Ok(true) => false,
        Ok(false) => !matches!(inflate_reaches_end(body, false, limit), Ok(true)),
        Err(_) => true,
    }
}

/// Inflate `data`, discarding the output, and report whether the final block was reached.
fn inflate_reaches_end(
    data: &[u8],
    zlib_header: bool,
    limit: u64,
) -> std::result::Result<bool, flate2::DecompressError> {
    let mut decoder = flate2::Decompress::new(zlib_header);
    let mut chunk = [0; 8192];
    loop {
        let (read, written) = (decoder.total_in(), decoder.total_out());
        let status = decoder.decompress(&data[read as usize..], &mut chunk, flate2::FlushDecompress::None)?;
        if status == flate2::Status::StreamEnd {
            return Ok(true);
        }
        if (decoder.total_in(), decoder.total_out()) == (read, written) || decoder.total_out() > limit {
            return Ok(false);
        }
    }
}

impl PdfDocument {
    /// Whether the file stops before its end, as a cut-off download does. A file cut inside a later
    /// revision still opens with the table of the one before, so this does not depend on the table.
    pub fn looks_cut_off(&self) -> bool {
        !ends_properly(&self.source_bytes)
    }

    /// The pages (0-indexed) read so far whose content is missing, undecodable or ends early.
    pub fn unreadable_content_pages(&self) -> Vec<usize> {
        self.page_content_cache.lock_or_recover().unreadable_pages()
    }

    pub(super) fn note_unreadable_content(&self, page_index: usize, generation: u64) {
        self.page_content_cache
            .lock_or_recover()
            .note_unreadable(page_index, generation);
    }

    /// Records the page when one of its `/Contents` entries cannot be read in full.
    pub(super) fn check_page_content(
        &self,
        page_index: usize,
        generation: u64,
        reference: Option<ObjectRef>,
        contents: &Object,
        decoded: bool,
    ) {
        let lost = match contents {
            // A reference to object 0 or to a freed object is a deliberate null, and so is a null that the file
            // holds. The read that found it already tells it from a missing object: to look again could inflate
            // an object stream a second time, on the budget that the streams of later pages need. ~keep
            Object::Null => reference.is_some_and(|r| {
                r.id != 0 && (std::ptr::eq(contents, Arc::as_ptr(&self.missing_object)) || self.is_corrupt_or_stale(r))
            }),
            Object::Dictionary(_) => true,
            Object::Stream { .. } => !decoded || self.flate_stream_ends_early(contents),
            _ => !decoded,
        };
        if lost {
            self.note_unreadable_content(page_index, generation);
        }
    }

    /// Whether a null read for `reference` stands for an object that did not parse, or the reference names
    /// another generation than the cross-reference table.
    fn is_corrupt_or_stale(&self, reference: ObjectRef) -> bool {
        use crate::xref::XRefEntryType;
        match self.xref.get(reference.id) {
            Some(entry) if !entry.in_use => false,
            Some(entry) if entry.entry_type == XRefEntryType::Compressed => reference.generation != 0,
            Some(_) => !self.has_live_reference(reference),
            None => self.corrupt_placeholders.lock_or_recover().contains(&reference),
        }
    }

    /// The decoders keep what they can of a cut deflate stream and report success, so ask zlib.
    fn flate_stream_ends_early(&self, stream: &Object) -> bool {
        let Ok(direct) = self.resolve_indirect_filters(stream) else {
            return false;
        };
        let Object::Stream { dict, data } = direct.as_ref().unwrap_or(stream) else {
            return false;
        };
        let filters = dict
            .get("Filter")
            .map(crate::object::extract_filter_names)
            .unwrap_or_default();
        let Some(flate) = filters
            .iter()
            .position(|name| matches!(crate::decoders::normalize_filter_name(name), Ok("FlateDecode")))
        else {
            return false;
        };
        let limit = match self.limits.max_decompressed_size {
            0 => u64::MAX,
            limit => limit as u64,
        };
        if flate == 0 {
            return zlib_ends_early(data, limit);
        }
        crate::decoders::decode_stream_with_options(data, &filters[..flate], None, Some(&self.limits))
            .is_ok_and(|compressed| zlib_ends_early(&compressed, limit))
    }
}
