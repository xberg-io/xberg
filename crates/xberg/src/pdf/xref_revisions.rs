//! PDF incremental-update history via xref chain walk.
//!
//! PDFs support incremental updates: each save appends a new `xref` section and
//! `trailer` to the end of the file, with the trailer's `/Prev` key pointing to
//! the previous xref byte offset. This module surfaces those historical saves as
//! [`DocumentRevision`] values.
//!
//! # What is extracted
//!
//! For each historical xref section (all but the current/latest one) we emit one
//! [`DocumentRevision`]:
//!
//! - `revision_id` — `"xref-offset-{N}"` where N is the byte offset of the xref.
//! - `author` — `/Author` from the `/Info` dictionary when present.
//! - `timestamp` — `/ModDate` (preferred) or `/CreationDate` from `/Info`, parsed
//!   from the PDF date format into ISO-8601 when feasible.
//! - `kind` — [`RevisionKind::Insertion`] is used as a placeholder; PDF incremental
//!   updates carry no typed change classification analogous to DOCX w:ins/w:del.
//!   ([`RevisionKind`] is not `#[non_exhaustive]`, so adding a new `Snapshot` variant
//!   would be a breaking change — deferred until the enum is marked non_exhaustive.)
//! - `anchor` — `None`; whole-file revisions have no natural paragraph-level anchor.
//! - `delta` — [`RevisionDelta::default()`]; per-revision content extraction requires
//!   re-parsing the document at each historical xref state and is deferred.
//!
//! # Algorithm
//!
//! The raw PDF bytes are scanned backwards for every `%%EOF` marker. Just before
//! each `%%EOF` we search for the preceding `startxref\n<offset>` line. This gives
//! us the byte offset of every xref section in the file. We then walk the `/Prev`
//! chain from the final xref backwards to build a sorted list of historical offsets
//! (excluding the current/latest xref that represents the live state).
//!
//! For `/Info` metadata we read the document's current object graph, so author
//! and date are resolved from the latest revision.
//!
//! # No-revision case
//!
//! Single-save PDFs (no `/Prev` in the trailer) return `None`. Only PDFs with at
//! least one prior xref section return `Some(Vec<DocumentRevision>)`.

use crate::pdf::object_graph::{self, ObjectGraph};
use crate::types::revisions::{DocumentRevision, RevisionDelta, RevisionKind};

/// Maximum number of revisions to emit. Guards against pathological inputs with
/// thousands of incremental updates — each revision is a cheap struct allocation
/// but we cap to keep output size bounded.
const MAX_REVISIONS: usize = 128;

/// Number of leading bytes of a PDF date string's digit portion that
/// [`parse_pdf_date_string`] requires to be pure ASCII before it will slice
/// out a date-only (`YYYYMMDD`) timestamp.
const DATE_ONLY_ASCII_BYTES: usize = 8;

/// Number of leading bytes of a PDF date string's digit portion that
/// [`parse_pdf_date_string`] requires to be pure ASCII before it will slice
/// out a full (`YYYYMMDDHHmmSS`) timestamp.
const FULL_TIMESTAMP_ASCII_BYTES: usize = 14;

/// Maximum search window (bytes from end of file) when scanning for `startxref`.
/// Covers even large PDF trailers.
#[cfg(test)]
const EOF_SCAN_WINDOW: usize = 1024;

/// Scan PDF `content` for all `startxref` byte offsets present in the file.
///
/// Returns offsets in the order they appear in the file (first save → last save),
/// with the final entry being the current/latest xref. Returns an empty `Vec` on
/// parse failure.
///
/// Used in tests to verify the file-level xref count independently of the `/Prev`
/// chain walk done in production by [`collect_prev_chain`].
#[cfg(test)]
fn collect_startxref_offsets(content: &[u8]) -> Vec<usize> {
    let mut offsets: Vec<usize> = Vec::new();
    let len = content.len();

    let mut search_start = 0usize;
    while search_start < len {
        let Some(eof_pos) = find_subsequence(&content[search_start..], b"%%EOF").map(|p| p + search_start) else {
            break;
        };

        let window_start = eof_pos.saturating_sub(EOF_SCAN_WINDOW);
        let window = &content[window_start..eof_pos];
        if let Some(sx_rel) = find_last_subsequence(window, b"startxref") {
            let sx_abs = window_start + sx_rel;
            let after = sx_abs + b"startxref".len();
            if let Some(offset) = parse_decimal_after(content, after)
                && offset < len
                && !offsets.contains(&offset)
            {
                offsets.push(offset);
            }
        }

        search_start = eof_pos + b"%%EOF".len();
    }

    offsets.sort_unstable();
    offsets
}

/// Bytes read from one xref section's trailer or cross-reference stream dictionary.
/// A dictionary longer than this is not searched further and its `/Prev` is not followed.
const MAX_TRAILER_DICT_BYTES: usize = 4096;

/// Upper bound on subsection headers skipped while crossing a classic xref table.
const MAX_XREF_SUBSECTIONS: usize = 4096;

/// Bytes per entry of a classic xref table (ISO 32000-1 §7.5.4).
const XREF_ENTRY_BYTES: usize = 20;

/// How far into the file the linearization parameter dictionary is searched.
const LINEARIZATION_SEARCH_BYTES: usize = 1024;

/// Bytes the revision walk actually read; the test seam for the bounded-scan guarantee.
#[derive(Default)]
struct ScanMeter {
    bytes: usize,
}

impl ScanMeter {
    fn window<'a>(&mut self, content: &'a [u8], start: usize, max: usize) -> &'a [u8] {
        let start = start.min(content.len());
        let end = start.saturating_add(max).min(content.len());
        self.bytes += end - start;
        &content[start..end]
    }
}

/// The `/E` (end of first page) of a linearization dictionary near the start of `content`.
///
/// In a linearized file the first-page xref section precedes this offset and its `/Prev`
/// names the main xref of the same save, not an earlier revision.
fn linearized_first_page_end(content: &[u8], meter: &mut ScanMeter) -> Option<usize> {
    let head = meter.window(content, 0, LINEARIZATION_SEARCH_BYTES);
    let key = memchr::memmem::find(head, b"/Linearized")?;
    let rest = &head[key..];
    let e = memchr::memmem::find(rest, b"/E ")?;
    parse_decimal_value(&rest[e + b"/E ".len()..])
}

/// Walk the `/Prev` chain stored in the raw PDF bytes starting at `xref_offset`.
///
/// Returns a list of historical xref byte offsets that are reachable via `/Prev`
/// links, in oldest-to-newest order (earliest save first). The offset of the
/// starting (current) xref is **not** included in the returned list.
///
/// Each step reads at most [`MAX_TRAILER_DICT_BYTES`] plus the xref table header, never the rest
/// of the file. The `/Prev` of a linearized file's first-page xref names the main xref of the
/// same save and is not followed.
///
/// If the trailer at `xref_offset` has no `/Prev`, returns an empty `Vec`.
fn collect_prev_chain(content: &[u8], xref_offset: usize) -> Vec<usize> {
    collect_prev_chain_metered(content, xref_offset, &mut ScanMeter::default())
}

fn collect_prev_chain_metered(content: &[u8], xref_offset: usize, meter: &mut ScanMeter) -> Vec<usize> {
    let mut chain: Vec<usize> = Vec::new();
    if xref_offset == 0 || xref_offset >= content.len() {
        return chain;
    }
    let first_page_end = linearized_first_page_end(content, meter);
    let mut current = xref_offset;
    let mut seen: Vec<usize> = Vec::new();

    loop {
        if seen.contains(&current) {
            break;
        }
        seen.push(current);

        if first_page_end.is_some_and(|end| current < end) {
            break;
        }

        match section_prev(content, current, meter) {
            Some(p) if p < content.len() && p != current => {
                chain.push(p);
                current = p;
            }
            _ => break,
        }

        if chain.len() >= MAX_REVISIONS {
            break;
        }
    }

    chain.reverse();
    chain
}

/// The `/Prev` offset of the xref section at `at`: a classic table followed by `trailer`, or a
/// cross-reference stream object whose dictionary carries it.
fn section_prev(content: &[u8], at: usize, meter: &mut ScanMeter) -> Option<usize> {
    let mut pos = skip_whitespace(content, at);
    let dict_start = if content.get(pos..)?.starts_with(b"xref") {
        pos += b"xref".len();
        let mut subsections = 0usize;
        loop {
            pos = skip_whitespace(content, pos);
            if content.get(pos..)?.starts_with(b"trailer") {
                break pos + b"trailer".len();
            }
            subsections += 1;
            if subsections > MAX_XREF_SUBSECTIONS {
                return None;
            }
            let (_, after_start) = parse_number_at(content, pos)?;
            let (count, after_count) = parse_number_at(content, skip_whitespace(content, after_start))?;
            pos = skip_whitespace(content, after_count).checked_add(count.checked_mul(XREF_ENTRY_BYTES)?)?;
            if pos > content.len() {
                return None;
            }
        }
    } else {
        let (_, after_number) = parse_number_at(content, pos)?;
        let (_, after_generation) = parse_number_at(content, skip_whitespace(content, after_number))?;
        let after_generation = skip_whitespace(content, after_generation);
        if !content.get(after_generation..)?.starts_with(b"obj") {
            return None;
        }
        after_generation + b"obj".len()
    };
    let window = meter.window(content, dict_start, MAX_TRAILER_DICT_BYTES);
    prev_in_dictionary(window)
}

/// The integer value of a top-level `/Prev` key in the dictionary that starts the window.
fn prev_in_dictionary(window: &[u8]) -> Option<usize> {
    let start = memchr::memmem::find(window, b"<<")?;
    if skip_whitespace(window, 0) != start {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < window.len() {
        match window[i..] {
            [b'<', b'<', ..] => {
                depth += 1;
                i += 2;
            }
            [b'>', b'>', ..] => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return None;
                }
                i += 2;
            }
            _ if depth == 1 && window[i..].starts_with(b"/Prev") => {
                let after = &window[i + b"/Prev".len()..];
                if after.first().is_some_and(|b| b.is_ascii_alphanumeric()) {
                    i += 1;
                    continue;
                }
                return parse_decimal_value(after);
            }
            _ => i += 1,
        }
    }
    None
}

fn skip_whitespace(content: &[u8], from: usize) -> usize {
    let Some(rest) = content.get(from..) else {
        return content.len();
    };
    from + rest
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0 | 0x0C))
        .unwrap_or(rest.len())
}

/// The unsigned decimal at `at` and the offset just past it.
fn parse_number_at(content: &[u8], at: usize) -> Option<(usize, usize)> {
    let rest = content.get(at..)?;
    let len = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if len == 0 {
        return None;
    }
    let value = std::str::from_utf8(&rest[..len]).ok()?.parse::<usize>().ok()?;
    Some((value, at + len))
}

/// Extract `/Info` metadata from the document's object graph.
///
/// Returns `(author, timestamp)` where `timestamp` is the `/ModDate` field
/// (preferred) or `/CreationDate` if `/ModDate` is absent.
fn extract_info_metadata<G: ObjectGraph>(document: &G) -> (Option<String>, Option<String>) {
    use lopdf::Object;

    let info_id = match document.trailer_entry(b"Info").and_then(|obj| obj.as_reference().ok()) {
        Some(id) => id,
        None => return (None, None),
    };

    let info_dict = match object_graph::get_object(document, info_id) {
        Some(Object::Dictionary(dict)) => dict,
        _ => return (None, None),
    };

    let author = info_dict.get(b"Author").ok().and_then(extract_lopdf_string);

    // `parse_pdf_date_string` refuses to reformat a date string that isn't pure
    // ASCII where it needs to slice (GH#1422). On that error we fall back to the
    // original (untouched) string rather than surfacing a hard failure — a
    // malformed date is still useful revision metadata.
    let timestamp = info_dict
        .get(b"ModDate")
        .ok()
        .and_then(extract_lopdf_string)
        .or_else(|| info_dict.get(b"CreationDate").ok().and_then(extract_lopdf_string))
        .map(|raw| parse_pdf_date_string(&raw).unwrap_or(raw));

    (author, timestamp)
}

/// Decode a `lopdf` string or name object to a Rust `String`.
fn extract_lopdf_string(obj: &lopdf::Object) -> Option<String> {
    use lopdf::Object;
    match obj {
        Object::String(bytes, _) => {
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u16s: Vec<u16> = bytes[2..]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                let s = String::from_utf16_lossy(&u16s);
                let trimmed = s.trim().to_string();
                if trimmed.is_empty() { None } else { Some(trimmed) }
            } else {
                let s = String::from_utf8_lossy(bytes);
                let trimmed = s.trim().to_string();
                if trimmed.is_empty() { None } else { Some(trimmed) }
            }
        }
        Object::Name(bytes) => {
            let s = String::from_utf8_lossy(bytes);
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        }
        _ => None,
    }
}

/// A PDF `/ModDate`/`/CreationDate` string was not pure ASCII in the byte range
/// [`parse_pdf_date_string`] needs to slice to extract date components.
///
/// PDF date strings are ASCII by spec (ISO 32000-1 §7.9.4: `D:YYYYMMDDHHmmSS…`).
/// [`extract_lopdf_string`] decodes the raw `/Info` bytes with
/// `String::from_utf8_lossy`, which silently substitutes any invalid byte
/// sequence with the 3-byte replacement character `U+FFFD`. If that
/// substitution lands inside the fixed byte offsets this function slices at
/// (e.g. `&digits[..4]` for the year), the offset no longer falls on a `char`
/// boundary and slicing would panic — this was GH#1422, which aborted the
/// whole process (SIGABRT) when the panic crossed the Go FFI/cgo boundary,
/// since a panic cannot unwind through a non-Rust-created OS thread. We
/// detect the non-ASCII byte up front and return an error instead of ever
/// taking the slice.
#[derive(Debug, thiserror::Error)]
#[error(
    "parsing PDF date string failed: the first {required_ascii_bytes} byte(s) of {raw:?} are \
     not pure ASCII, so slicing them into date components would not land on a char boundary; \
     this usually means the /Info string was decoded from non-UTF-8 bytes via a lossy \
     conversion — treat the date as unparseable and fall back to the raw string"
)]
struct NonAsciiPdfDateError {
    /// The original (untruncated) `/ModDate` or `/CreationDate` string.
    raw: String,
    /// How many leading bytes of the digit portion were required to be ASCII.
    required_ascii_bytes: usize,
}

/// Parse a PDF date string of the form `D:YYYYMMDDHHmmSS…` into ISO-8601.
///
/// On malformed (too-short) input the raw string is returned unchanged. Returns
/// [`NonAsciiPdfDateError`] rather than panicking when the region that must be
/// sliced contains non-ASCII bytes — see that type's documentation for why this
/// can happen even though PDF dates are nominally ASCII-only.
fn parse_pdf_date_string(raw: &str) -> Result<String, NonAsciiPdfDateError> {
    let cleaned = raw.trim();
    let digits = if let Some(stripped) = cleaned.strip_prefix("D:") {
        stripped
    } else {
        cleaned
    };

    if digits.len() < DATE_ONLY_ASCII_BYTES {
        return Ok(raw.to_string());
    }

    let required_ascii_bytes = if digits.len() >= FULL_TIMESTAMP_ASCII_BYTES {
        FULL_TIMESTAMP_ASCII_BYTES
    } else {
        DATE_ONLY_ASCII_BYTES
    };

    // Slicing `digits` at the fixed byte offsets below is only safe once we know
    // the region being sliced is pure ASCII: ASCII bytes are always exactly one
    // byte per `char`, so any offset inside an all-ASCII prefix is guaranteed to
    // land on a char boundary. `bytes::is_ascii` scans the whole sub-slice, so
    // this never itself risks a non-boundary panic (byte slicing has no char
    // boundary concept). ~keep
    let prefix_is_ascii = digits
        .as_bytes()
        .get(..required_ascii_bytes)
        .is_some_and(<[u8]>::is_ascii);
    if !prefix_is_ascii {
        return Err(NonAsciiPdfDateError {
            raw: raw.to_string(),
            required_ascii_bytes,
        });
    }

    let year = &digits[..4];
    let month = &digits[4..6];
    let day = &digits[6..8];
    if required_ascii_bytes >= FULL_TIMESTAMP_ASCII_BYTES {
        let hour = &digits[8..10];
        let min = &digits[10..12];
        let sec = &digits[12..14];
        Ok(format!("{year}-{month}-{day}T{hour}:{min}:{sec}Z"))
    } else {
        Ok(format!("{year}-{month}-{day}T00:00:00Z"))
    }
}

/// Find the first occurrence of `needle` in `haystack`. Returns the byte position.
#[cfg(test)]
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(haystack, needle)
}

/// Find the *last* occurrence of `needle` in `haystack`.
#[cfg(test)]
fn find_last_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).rposition(|window| window == needle)
}

/// Skip leading ASCII whitespace bytes (space, tab, CR, LF) and return the rest.
fn trim_leading_whitespace(bytes: &[u8]) -> &[u8] {
    let skip = bytes
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .unwrap_or(bytes.len());
    &bytes[skip..]
}

/// Parse the first ASCII decimal integer from `bytes`, ignoring leading whitespace.
fn parse_decimal_value(bytes: &[u8]) -> Option<usize> {
    let bytes = trim_leading_whitespace(bytes);
    let end = bytes.iter().position(|b| !b.is_ascii_digit()).unwrap_or(bytes.len());
    if end == 0 {
        return None;
    }
    std::str::from_utf8(&bytes[..end])
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
}

/// Parse the first decimal integer from `content` starting at byte `after`,
/// ignoring leading whitespace and newlines.
#[cfg(test)]
fn parse_decimal_after(content: &[u8], after: usize) -> Option<usize> {
    parse_decimal_value(&content[after.min(content.len())..])
}

/// Extract `DocumentRevision` entries from the incremental-update xref chain in `content`.
///
/// Returns `None` for single-save PDFs (no `/Prev` in the trailer). Returns
/// `Some(revisions)` where each entry corresponds to one historical xref section,
/// ordered oldest-first. The current/latest xref is not included — it represents
/// the live state of the document.
///
/// # Fields populated
///
/// - `revision_id`: `"xref-offset-{N}"` (byte offset of the historical xref).
/// - `author`: from `/Info/Author` in the document's object graph.
/// - `timestamp`: from `/Info/ModDate` or `/Info/CreationDate`, ISO-8601 when parseable.
/// - `kind`: [`RevisionKind::Insertion`] as placeholder (PDF revisions carry no typed
///   change classification; [`RevisionKind`] is not `#[non_exhaustive]` so we cannot
///   add `Snapshot` without a breaking change).
/// - `anchor`: `None` — whole-file revisions have no paragraph-level anchor.
/// - `delta`: [`RevisionDelta::default()`] — per-revision content extraction deferred.
pub(crate) fn extract_pdf_xref_revisions<G: ObjectGraph>(
    content: &[u8],
    document: &G,
) -> Option<Vec<DocumentRevision>> {
    let final_offset = document.xref_start();
    let historical_offsets = collect_prev_chain(content, final_offset);

    if historical_offsets.is_empty() {
        return None;
    }

    let (author, timestamp) = extract_info_metadata(document);

    let revisions: Vec<DocumentRevision> = historical_offsets
        .into_iter()
        .take(MAX_REVISIONS)
        .map(|offset| DocumentRevision {
            revision_id: format!("xref-offset-{offset}"),
            author: author.clone(),
            timestamp: timestamp.clone(),
            kind: RevisionKind::Insertion,
            anchor: None,
            delta: RevisionDelta::default(),
        })
        .collect();

    if revisions.is_empty() { None } else { Some(revisions) }
}

#[cfg(test)]
mod tests;
