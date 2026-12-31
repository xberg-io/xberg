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

const ENCODING_NAME: &[u8] = b"/Encoding";

/// Parse the encoding from a Type 1 font program.
///
/// Scans the clear text section of the font program for `/Encoding` array
/// definitions and extracts `dup CODE /GLYPHNAME put` entries.
///
/// Returns a HashMap mapping character codes (u8) to Unicode characters,
/// with U+FFFD for explicit assignments to unmappable glyphs, or None if no custom encoding is found.
pub fn parse_type1_encoding(font_data: &[u8]) -> Option<HashMap<u8, char>> {
    let encoding = type1_encoding_declaration(font_data)?;
    let mut encoding_map = HashMap::new();
    match standard_encoding_use(&encoding[ENCODING_NAME.len()..]) {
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
    for (code, glyph_name) in explicit_assignments(encoding) {
        // An explicit slot assignment replaces any inherited glyph, even when its name
        // has no Unicode mapping. Leave slots without an assignment alone. ~keep
        let unicode_char = super::font_dict::glyph_name_to_unicode(glyph_name).unwrap_or(char::REPLACEMENT_CHARACTER);
        encoding_map.insert(code, unicode_char);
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

/// Name explicitly assigned to this byte, using its final assignment in the encoding declaration.
pub(crate) fn explicit_glyph_name(font_data: &[u8], code: u8) -> Option<&str> {
    let encoding = type1_encoding_declaration(font_data)?;
    if standard_encoding_use(&encoding[ENCODING_NAME.len()..]) == Some(StandardEncodingUse::Unchanged) {
        return None;
    }
    explicit_assignments(encoding)
        .filter_map(|(assigned, name)| (assigned == code).then_some(name))
        .last()
}

fn type1_encoding_declaration(font_data: &[u8]) -> Option<&[u8]> {
    // Find the /Encoding keyword in the clear text section.
    // The clear text section ends at "currentfile eexec" or at binary data.
    // We search within the first portion of the file (clear text is typically <10KB). ~keep
    let search_limit = font_data.len().min(65536);
    let mut remaining = &font_data[..search_limit];
    while let Some((token, tail)) = next_token(remaining) {
        if token == ENCODING_NAME {
            return Some(declaration(skip_whitespace(remaining)));
        }
        if token == b"eexec" {
            break;
        }
        remaining = tail;
    }
    None
}

fn explicit_assignments(mut remaining: &[u8]) -> impl Iterator<Item = (u8, &str)> {
    std::iter::from_fn(move || {
        while let Some((token, tail)) = next_token(remaining) {
            remaining = tail;
            if token == b"readonly" || token == b"def" {
                remaining = &[];
                break;
            }
            if token == b"dup"
                && let Some((code, name, consumed)) = parse_dup_entry(remaining)
            {
                remaining = &remaining[consumed..];
                return Some((code, name));
            }
        }
        None
    })
}

fn next_token(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let data = skip_whitespace(data);
    let end = data.iter().position(|&byte| is_whitespace(byte) || byte == b'%');
    (!data.is_empty()).then(|| data.split_at(end.unwrap_or(data.len())))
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

/// The start of `data` up to the `def` that ends a declaration, or all of it without one.
fn declaration(data: &[u8]) -> &[u8] {
    let mut rest = skip_whitespace(data);
    while !rest.is_empty() {
        let end_of_token = rest.iter().position(|&byte| is_whitespace(byte) || byte == b'%');
        let (token, after) = rest.split_at(end_of_token.unwrap_or(rest.len()));
        if token == b"def" {
            return &data[..data.len() - rest.len()];
        }
        rest = skip_whitespace(after);
    }
    data
}

/// Whether a Type 1 font program names StandardEncoding as its encoding instead of listing glyphs.
/// [`parse_type1_encoding`] gives `None` for such a program.
pub(crate) fn uses_standard_encoding(font_data: &[u8]) -> bool {
    type1_encoding_declaration(font_data).is_some_and(|encoding| {
        standard_encoding_use(&encoding[ENCODING_NAME.len()..]) == Some(StandardEncodingUse::Unchanged)
    })
}

/// Parse a single "CODE /GLYPHNAME put" entry after "dup".
/// Returns (code, glyph_name, bytes_consumed) or None.
fn parse_dup_entry(data: &[u8]) -> Option<(u8, &str, usize)> {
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

    Some((code as u8, glyph_name, pos))
}

/// Skip whitespace and comments, returning the remaining slice. A comment goes from `%` to the end
/// of the line.
fn skip_whitespace(data: &[u8]) -> &[u8] {
    let mut pos = 0;
    let mut in_comment = false;
    while pos < data.len() && (in_comment || is_whitespace(data[pos]) || data[pos] == b'%') {
        in_comment = !matches!(data[pos], b'\n' | b'\r') && (in_comment || data[pos] == b'%');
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
    fn explicit_type1_glyph_name_keeps_the_final_slot_assignment() {
        let program = b"/Encoding 256 array dup 54 /negationslash put dup 54 /slash put readonly def\n\
            /Unused 256 array dup 54 /negationslash put dup 55 /negationslash put readonly def";
        assert_eq!(explicit_glyph_name(program, 54), Some("slash"));
        assert_eq!(explicit_glyph_name(program, 55), None);
    }

    #[test]
    fn explicit_type1_glyph_name_ignores_commented_assignments() {
        let program = b"% /Encoding 256 array dup 54 /negationslash put readonly def\n\
            /Encoding 256 array dup 54 /slash put\n\
            % dup 54 /negationslash put\nreadonly def";
        assert_eq!(explicit_glyph_name(program, 54), Some("slash"));
        assert_eq!(
            parse_type1_encoding(program).expect("real encoding").get(&54),
            Some(&'/')
        );
        assert!(uses_standard_encoding(
            b"% /Encoding 256 array dup 54 /negationslash put readonly def\n/Encoding StandardEncoding def"
        ));
    }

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
        let copy = b"/Encoding StandardEncoding 256 array copy\ndup 65 /Alpha put\ndup 67 /g123 put\ndup 68 /.notdef put\nreadonly def\n";
        let map = parse_type1_encoding(copy).unwrap();
        assert_eq!(
            [65, 66, 67, 68, 0xAE, 0x80].map(|code| map.get(&code).copied()),
            [
                Some('Α'),
                Some('B'),
                Some('\u{FFFD}'),
                Some('\u{FFFD}'),
                Some('ﬁ'),
                None
            ]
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
    fn explicit_unmappable_slots_in_a_custom_encoding_are_distinct_from_unspecified_slots() {
        let custom = b"/Encoding 256 array
0 1 255 {1 index exch /.notdef put} for
dup 67 /g123 put
dup 68 /.notdef put
readonly def";
        let map = parse_type1_encoding(custom).unwrap();
        assert_eq!(
            [66, 67, 68, 69].map(|code| map.get(&code).copied()),
            [None, Some('\u{FFFD}'), Some('\u{FFFD}'), None]
        );
    }

    #[test]
    fn a_comment_in_the_declaration_changes_nothing() {
        let commented =
            b"/Encoding % of the font\n StandardEncoding% def\r\n%\n256 array copy\ndup 65 /Alpha put\nreadonly def\n";
        assert_eq!(parse_type1_encoding(commented).unwrap().get(&65), Some(&'Α'));
        assert!(!uses_standard_encoding(commented));
        assert!(uses_standard_encoding(b"/Encoding StandardEncoding def % 256\n"));
    }

    #[test]
    fn another_declaration_does_not_change_the_encoding() {
        let other = "/OtherArray 256 array\ndup 65 /Alpha put\ndup 66 /Beta put\nreadonly def\n";
        for (encoding, expected) in [
            ("StandardEncoding 256 array copy", [Some('A'), Some('B')]),
            (
                "StandardEncoding 256 array copy\ndup 66 /Gamma put",
                [Some('A'), Some('Γ')],
            ),
            (
                "256 array\n0 1 255 {1 index exch /.notdef put} for\ndup 66 /B put",
                [None, Some('B')],
            ),
        ] {
            let program = format!("/Encoding {encoding} noaccess def\n{other}");
            let map = parse_type1_encoding(program.as_bytes()).unwrap();
            assert_eq!([65, 66].map(|code| map.get(&code).copied()), expected, "{encoding}");
        }
        let empty = format!("/Encoding 256 array\n0 1 255 {{1 index exch /.notdef put}} for\nreadonly def\n{other}");
        assert_eq!(parse_type1_encoding(empty.as_bytes()), None);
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
