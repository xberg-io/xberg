//! Type 1 font encoding parser.
//!
//! Parses the built-in encoding table from Type 1 font programs (FontFile)
//! to extract character code → glyph name mappings.
//!
//! Type 1 fonts store their encoding in the clear text (ASCII) section as:
//! ```text
//! /Encoding 256 array
//! 0 1 255 {1 index exch /.notdef put} for
//! dup 11 /ff put
//! dup 12 /fi put
//! ...
//! readonly def
//! ```
//!
//! Per PDF spec §9.6.6.2: when no /BaseEncoding is specified, the implicit
//! base encoding for an embedded font is the font program's built-in encoding.

use std::collections::HashMap;

/// Parse the encoding from a Type 1 font program.
///
/// Scans the clear text section of the font program for `/Encoding` array
/// definitions and extracts `dup CODE /GLYPHNAME put` entries.
///
/// Returns a HashMap mapping character codes (u8) to Unicode characters,
/// or None if no custom encoding is found.
pub fn parse_type1_encoding(font_data: &[u8]) -> Option<HashMap<u8, char>> {
    // Find the /Encoding keyword in the clear text section.
    // The clear text section ends at "currentfile eexec" or at binary data.
    // We search within the first portion of the file (clear text is typically <10KB). ~keep
    let search_limit = font_data.len().min(65536);
    let search_data = &font_data[..search_limit];

    let encoding_pos = find_bytes(search_data, b"/Encoding")?;

    // Check if it's "/Encoding StandardEncoding def" — if so, return None
    // to let the default StandardEncoding handling work. ~keep
    let mut encoding_map = HashMap::new();
    match standard_encoding_use(&search_data[encoding_pos + 9..]) {
        Some(StandardEncodingUse::Unchanged) => {
            tracing::debug!("Type 1 font uses StandardEncoding (predefined)");
            return None;
        }
        Some(StandardEncodingUse::Copied) => encoding_map.extend((0..=u8::MAX).filter_map(|code| {
            let name = super::cff_encoding::mac_encoding_tables::standard_encoding_byte_to_name(code)?;
            Some((code, super::font_dict::glyph_name_to_unicode(name)?))
        })),
        None => {}
    }
    let mut pos = encoding_pos;

    while pos < search_limit {
        let remaining = &search_data[pos..];
        let dup_offset = match find_bytes(remaining, b"dup") {
            Some(off) => off,
            None => break,
        };
        pos += dup_offset + 3;

        let before_dup = &search_data[pos - 3..pos.min(search_limit)];
        if before_dup == b"def" {
            break;
        }

        let remaining = &search_data[pos..search_limit.min(search_data.len())];
        if let Some((code, glyph_name, consumed)) = parse_dup_entry(remaining) {
            if let Some(unicode_char) = super::font_dict::glyph_name_to_unicode(&glyph_name) {
                encoding_map.insert(code, unicode_char);
            } else {
                encoding_map.remove(&code);
            }
            pos += consumed;
        }

        let remaining = &search_data[pos..search_limit.min(search_data.len())];
        let trimmed = skip_whitespace(remaining);
        if trimmed.starts_with(b"readonly") || trimmed.starts_with(b"def") {
            break;
        }
    }

    if encoding_map.is_empty() {
        None
    } else {
        tracing::debug!(
            "Type 1 built-in encoding parsed: {} character mappings",
            encoding_map.len()
        );
        Some(encoding_map)
    }
}

/// How an `/Encoding` uses StandardEncoding.
#[derive(PartialEq)]
enum StandardEncodingUse {
    /// `StandardEncoding def`
    Unchanged,
    /// `StandardEncoding 256 array copy dup 65 /Alpha put readonly def` changes some of its codes.
    Copied,
}

/// `encoding` is what follows `/Encoding`.
fn standard_encoding_use(encoding: &[u8]) -> Option<StandardEncodingUse> {
    let rest = skip_whitespace(encoding).strip_prefix(b"StandardEncoding")?;
    Some(if skip_whitespace(rest).starts_with(b"256") {
        StandardEncodingUse::Copied
    } else {
        StandardEncodingUse::Unchanged
    })
}

/// Whether a Type 1 font program names StandardEncoding as its encoding instead of listing glyphs.
/// [`parse_type1_encoding`] gives `None` for such a program.
pub(crate) fn uses_standard_encoding(font_data: &[u8]) -> bool {
    let clear_text = &font_data[..font_data.len().min(65536)];
    find_bytes(clear_text, b"/Encoding").is_some_and(|position| {
        standard_encoding_use(&clear_text[position + 9..]) == Some(StandardEncodingUse::Unchanged)
    })
}

/// Parse a single "CODE /GLYPHNAME put" entry after "dup".
/// Returns (code, glyph_name, bytes_consumed) or None.
fn parse_dup_entry(data: &[u8]) -> Option<(u8, String, usize)> {
    let mut pos = 0;

    while pos < data.len() && is_whitespace(data[pos]) {
        pos += 1;
    }

    let code_start = pos;
    while pos < data.len() && data[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos == code_start {
        return None;
    }
    let code_str = std::str::from_utf8(&data[code_start..pos]).ok()?;
    let code: u16 = code_str.parse().ok()?;
    if code > 255 {
        return None;
    }

    while pos < data.len() && is_whitespace(data[pos]) {
        pos += 1;
    }

    if pos >= data.len() || data[pos] != b'/' {
        return None;
    }
    pos += 1;

    let name_start = pos;
    while pos < data.len() && is_glyph_name_char(data[pos]) {
        pos += 1;
    }
    if pos == name_start {
        return None;
    }
    let glyph_name = std::str::from_utf8(&data[name_start..pos]).ok()?;

    while pos < data.len() && is_whitespace(data[pos]) {
        pos += 1;
    }
    if !data[pos..].starts_with(b"put") {
        return None;
    }
    pos += 3;

    Some((code as u8, glyph_name.to_string(), pos))
}

/// Find a byte sequence in data, returning its starting offset.
fn find_bytes(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

/// Skip whitespace bytes, returning the remaining slice.
fn skip_whitespace(data: &[u8]) -> &[u8] {
    let mut pos = 0;
    while pos < data.len() && is_whitespace(data[pos]) {
        pos += 1;
    }
    &data[pos..]
}

fn is_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn is_glyph_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'.' || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_type1_encoding_basic() {
        let font_data = b"/Encoding 256 array\n\
            0 1 255 {1 index exch /.notdef put} for\n\
            dup 65 /A put\n\
            dup 66 /B put\n\
            dup 97 /a put\n\
            readonly def\n";

        let map = parse_type1_encoding(font_data).unwrap();
        assert_eq!(map.get(&65), Some(&'A'));
        assert_eq!(map.get(&66), Some(&'B'));
        assert_eq!(map.get(&97), Some(&'a'));
    }

    #[test]
    fn test_parse_type1_encoding_ligatures() {
        let font_data = b"/Encoding 256 array\n\
            0 1 255 {1 index exch /.notdef put} for\n\
            dup 11 /ff put\n\
            dup 12 /fi put\n\
            dup 14 /ffi put\n\
            readonly def\n";

        let map = parse_type1_encoding(font_data).unwrap();
        assert_eq!(map.get(&11), Some(&'\u{FB00}'));
        assert_eq!(map.get(&12), Some(&'\u{FB01}'));
        assert_eq!(map.get(&14), Some(&'\u{FB03}'));
    }

    #[test]
    fn test_parse_type1_encoding_standard() {
        let font_data = b"/Encoding StandardEncoding def\n";
        assert!(parse_type1_encoding(font_data).is_none());
    }

    #[test]
    fn a_changed_copy_of_the_standard_encoding_is_read() {
        let copy = b"/Encoding StandardEncoding 256 array copy\ndup 65 /Alpha put\ndup 67 /g123 put\nreadonly def\ndup 66 /Beta put\n";
        let map = parse_type1_encoding(copy).unwrap();
        // Nothing is known about the glyph of code 67, but it isn't `C` anymore.
        assert_eq!(
            [65, 66, 67, 0xAE, 0x80].map(|code| map.get(&code).copied()),
            [Some('Α'), Some('B'), None, Some('ﬁ'), None]
        );
        assert!(!uses_standard_encoding(copy));
        for unchanged in [
            &b"/Encoding StandardEncoding def\ndup 65 /Alpha put\n"[..],
            b"/Encoding  StandardEncoding readonly def\n",
        ] {
            assert!(uses_standard_encoding(unchanged));
            assert!(parse_type1_encoding(unchanged).is_none());
        }
    }

    #[test]
    fn test_parse_type1_encoding_empty() {
        let font_data = b"no encoding here";
        assert!(parse_type1_encoding(font_data).is_none());
    }

    #[test]
    fn test_parse_type1_cmr_style_encoding() {
        let font_data = b"%!PS-AdobeFont-1.0: CMR9 003.002\n\
            /Encoding 256 array\n\
            0 1 255 {1 index exch /.notdef put} for\n\
            dup 11 /ff put\n\
            dup 12 /fi put\n\
            dup 13 /fl put\n\
            dup 14 /ffi put\n\
            dup 15 /ffl put\n\
            dup 65 /A put\n\
            dup 97 /a put\n\
            dup 48 /zero put\n\
            dup 58 /colon put\n\
            dup 123 /endash put\n\
            readonly def\n\
            currentdict end\n\
            currentfile eexec\n";

        let map = parse_type1_encoding(font_data).unwrap();
        assert_eq!(map.len(), 10);
        assert_eq!(map.get(&11), Some(&'\u{FB00}'));
        assert_eq!(map.get(&12), Some(&'\u{FB01}'));
        assert_eq!(map.get(&13), Some(&'\u{FB02}'));
        assert_eq!(map.get(&14), Some(&'\u{FB03}'));
        assert_eq!(map.get(&15), Some(&'\u{FB04}'));
        assert_eq!(map.get(&65), Some(&'A'));
        assert_eq!(map.get(&97), Some(&'a'));
        assert_eq!(map.get(&48), Some(&'0'));
        assert_eq!(map.get(&58), Some(&':'));
        assert_eq!(map.get(&123), Some(&'\u{2013}'));
    }
}
