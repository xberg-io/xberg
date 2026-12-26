//! Line-level parsers for the `begincodespacerange`, `beginbfchar`, `beginbfrange` and
//! `beginnotdefrange` sections of a ToUnicode CMap.
//!
//! Split out of `cmap.rs` purely for file size (GH#1567); the parsers are unchanged. ~keep

use super::{decode_utf16_surrogate_pair, parse_escape_sequence};
use regex::Regex;

/// Most codes one `bfrange` or `notdefrange` entry maps: every two-byte code. ISO 32000-1 §9.10.3 keeps a range
/// within its last byte, but producers write wider ones (`<4E00> <9FA5>`). ~keep
const MAX_RANGE_CODES: u32 = 1 << 16;

/// Longest destination a sequential `bfrange` repeats per code: 512 bytes, the ISO 32000-1 §9.10.3 limit for a
/// destination string. ~keep
const MAX_RANGE_DESTINATION_DIGITS: usize = 1024;

/// Decode a destination of UTF-16BE code units, four hex digits each. A half surrogate pair with no partner is
/// skipped; `None` when nothing is left. ~keep
fn decode_utf16_hex(hex: &str) -> Option<String> {
    let units = hex
        .as_bytes()
        .chunks(4)
        .filter_map(|unit| u16::from_str_radix(std::str::from_utf8(unit).ok()?, 16).ok());
    let text: String = char::decode_utf16(units).filter_map(Result::ok).collect();
    (!text.is_empty()).then_some(text)
}

/// How many codes of `start..=end` to expand, spending `cost` of the CMap-wide `budget` on each. The budget bounds
/// the work and memory of ranges that redefine each other. `None` for a reversed range. ~keep
fn take_range_codes(start: u32, end: u32, cost: usize, budget: &mut usize) -> Option<u32> {
    let wanted = end.checked_sub(start)?.min(MAX_RANGE_CODES - 1) + 1;
    let granted = u32::try_from(*budget / cost).map_or(wanted, |affordable| affordable.min(wanted));
    *budget -= granted as usize * cost;
    if granted < end.saturating_sub(start).saturating_add(1) {
        crate::diagnostics::diag_warn!("ToUnicode range 0x{start:X}-0x{end:X} cut after {granted} codes");
    }
    Some(granted)
}

/// Parse a `begincodespacerange` line and return the maximum code byte-width found.
///
/// Each entry is a pair of hex strings: `<lo> <hi>`.  The number of hex digits
/// in each string determines the byte width of the character codes:
/// - 2 hex digits  → 1-byte code  (e.g. `<00> <FF>`)
/// - 4 hex digits  → 2-byte code  (e.g. `<0000> <FFFF>`)
///
/// Returns 1 if the line does not contain a valid codespace pair, or 2 if at
/// least one 2-byte (4-hex-digit) entry is found.
pub(super) fn parse_codespacerange_line_width(line: &str) -> u8 {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>\s*<([^>]*)>").unwrap());

    let mut max_width: u8 = 1;
    for caps in RE.captures_iter(line) {
        let lo_hex = caps[1].trim().replace(char::is_whitespace, "");
        let hi_hex = caps[2].trim().replace(char::is_whitespace, "");
        if lo_hex.len() >= 4 || hi_hex.len() >= 4 {
            max_width = 2;
        }
    }
    max_width
}

/// Returns `true` if every byte of `s` is an ASCII hex digit (`0-9`, `a-f`, `A-F`),
/// and `s` is non-empty.
///
/// PDF ToUnicode CMap hex strings (`<...>`) are defined to contain only ASCII
/// hex digits (Adobe CMap & CIDFont Files Spec §7, ISO 32000-1 §9.10.3). The
/// capture regexes used throughout this module (`<([^>]*)>`) match any byte
/// sequence between angle brackets, so a raw stream containing invalid UTF-8
/// — decoded upstream via `String::from_utf8_lossy`, which substitutes each
/// invalid byte sequence with the 3-byte U+FFFD replacement character — can
/// hand a capture that is not what it looks like: a length check such as
/// `dst_hex.len() > 8` counts BYTES, not hex digits, so a captured string
/// that mixes ASCII bytes with one U+FFFD can satisfy that check while the
/// `step_by(4)` loop it guards then slices `&dst_hex[i..i+4]` at an offset
/// landing inside the middle of the replacement character, panicking with
/// "byte index N is not a char boundary". Validating ASCII-hex-only at the
/// capture boundary, before any length check or slicing, guarantees every
/// subsequent byte offset is also a char boundary (every ASCII byte is one
/// char), and rejects the corrupted capture the same way any other malformed
/// hex is already rejected. ~keep
fn is_ascii_hex_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse a bfchar line, returning all `<src> <dst>` pairs found on the line.
///
/// Example: `<0041> <0041>` maps character code 0x41 to Unicode U+0041.
/// Example: `<0003> <00410042>` maps character code 0x03 to Unicode "AB" (multi-char mapping).
/// Example: `<01> <0041> <02> <0042>` maps two character codes on one line.
///
/// Supports multiple pairs per line, hex code points, ligatures, escape sequences,
/// and flexible whitespace inside angle brackets.
pub(super) fn parse_bfchar_line(line: &str) -> Vec<(u32, String)> {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>\s*<([^>]*)>").unwrap());

    let mut results = Vec::new();

    for caps in RE.captures_iter(line) {
        let parsed = (|| -> Option<(u32, String)> {
            let src_str = caps[1].trim().replace(char::is_whitespace, "");
            let src = u32::from_str_radix(&src_str, 16).ok()?;

            let dst_str = caps[2].trim();

            let dst = if let Some(escape) = parse_escape_sequence(&format!("<{}>", dst_str)) {
                escape
            } else {
                let dst_hex = dst_str.replace(char::is_whitespace, "");
                // Reject a corrupted capture (e.g. a lossy-decoded U+FFFD from
                // invalid UTF-8 in the raw stream) before any length check or
                // byte-index slice below can misread its byte count as a hex
                // digit count. See `is_ascii_hex_digits`. ~keep
                if !is_ascii_hex_digits(&dst_hex) {
                    return None;
                }

                if dst_hex.len() <= 4 {
                    let dst_code = u32::from_str_radix(&dst_hex, 16).ok()?;
                    char::from_u32(dst_code)?.to_string()
                } else if dst_hex.len() <= 6 {
                    // 5-6 hex digits: direct supplementary Unicode code point (e.g., 020BB7 = U+20BB7)
                    // ~keep
                    let dst_code = u32::from_str_radix(&dst_hex, 16).ok()?;
                    char::from_u32(dst_code)?.to_string()
                } else if dst_hex.len() == 8 {
                    let dst_code = u32::from_str_radix(&dst_hex, 16).ok()?;
                    if let Some(decoded) = decode_utf16_surrogate_pair(dst_code) {
                        decoded
                    } else {
                        let mut result = String::new();
                        if let Ok(code1) = u32::from_str_radix(&dst_hex[0..4], 16)
                            && let Some(ch) = char::from_u32(code1)
                        {
                            result.push(ch);
                        }
                        if let Ok(code2) = u32::from_str_radix(&dst_hex[4..8], 16)
                            && let Some(ch) = char::from_u32(code2)
                        {
                            result.push(ch);
                        }
                        if result.is_empty() {
                            return None;
                        }
                        result
                    }
                } else {
                    decode_utf16_hex(&dst_hex)?
                }
            };

            Some((src, dst))
        })();

        if let Some(pair) = parsed {
            results.push(pair);
        }
    }

    results
}

static BFRANGE_SEQUENTIAL: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>\s*<([^>]*)>\s*<([^>]*)>").unwrap());

fn bfrange_array_header_offset(header: &str) -> Option<usize> {
    static SOURCE_PAIR: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"^<[^>]*>\s*<[^>]*>$").unwrap());
    let (offset, _) = header.rmatch_indices('<').nth(1)?;
    SOURCE_PAIR.is_match(header[offset..].trim_end()).then_some(offset)
}

/// Visit bfrange records, keeping explicit destination arrays together across physical lines.
pub(super) fn for_each_bfrange_record(section: &str, mut visit: impl FnMut(&str)) {
    let mut lines = super::significant_lines(section).peekable();
    let mut suffix = "";
    let mut record = String::new();
    while let Some(mut line) = if suffix.is_empty() {
        lines.next()
    } else {
        Some(std::mem::take(&mut suffix))
    } {
        let opening = line.find('[');
        let header = opening
            .map(|offset| &line[..offset])
            .or_else(|| lines.peek().is_some_and(|next| next.starts_with('[')).then_some(line));
        if let Some(offset) = header.and_then(bfrange_array_header_offset) {
            for prefix in BFRANGE_SEQUENTIAL.find_iter(&line[..offset]) {
                visit(prefix.as_str());
            }
            line = &line[offset..];
        } else if opening.is_none() {
            visit(line);
            continue;
        }

        let mut depth = 0;
        if let Some(end) = bfrange_array_end(line, &mut depth) {
            visit(&line[..end]);
            suffix = line[end..].trim();
            continue;
        }

        record.clear();
        record.push_str(line);
        for next in lines.by_ref() {
            let end = bfrange_array_end(next, &mut depth);
            record.push(' ');
            record.push_str(&next[..end.unwrap_or(next.len())]);
            if let Some(end) = end {
                suffix = next[end..].trim();
                break;
            }
        }
        visit(&record);
    }
}

fn bfrange_array_end(fragment: &str, depth: &mut usize) -> Option<usize> {
    for (offset, byte) in fragment.bytes().enumerate() {
        if byte == b'[' {
            *depth += 1;
        } else if byte == b']' && *depth > 0 {
            *depth -= 1;
            if *depth == 0 {
                return Some(offset + 1);
            }
        }
    }
    None
}

/// Parse a bfrange line: `<start> <end> <dst>`
///
/// Example: `<0020> <007E> <0020>` maps codes 0x20-0x7E to Unicode U+0020-U+007E.
///
/// There are two formats:
/// 1. `<start> <end> <dst>` - Sequential mapping starting at dst
/// 2. `<start> <end> [<dst1> <dst2> ...]` - Array of individual destinations
///
/// This function supports both formats and flexible whitespace within angle brackets.
pub(super) fn parse_bfrange_line(line: &str, budget: &mut usize) -> Option<Vec<(u32, String)>> {
    static RE_ARRAY: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>\s*<([^>]*)>\s*\[((?:\s*<[^>]+>\s*)+)\]").unwrap());

    if line.contains(['[', ']']) {
        if line.matches('[').count() != 1 || line.matches(']').count() != 1 {
            return None;
        }
        return RE_ARRAY.captures(line).and_then(|caps| parse_bfrange_array_form(&caps));
    }

    // One physical line may hold any number of entries. ~keep
    let mut mappings = None;
    for caps in BFRANGE_SEQUENTIAL.captures_iter(line) {
        if let Some(entry) = parse_bfrange_sequential_form(&caps, budget) {
            mappings.get_or_insert_with(Vec::new).extend(entry);
        }
    }
    mappings
}

/// Parse the `<start> <end> [<dst1> <dst2> ...]` bfrange form: an explicit
/// array of individual destinations, one per code in `start..=end`. Split
/// out of `parse_bfrange_line` purely to keep that function within the
/// repository's line-length guideline; behavior, `?`-propagated abort
/// semantics, and per-entry `continue`-skip semantics are all unchanged. ~keep
fn parse_bfrange_array_form(caps: &regex::Captures) -> Option<Vec<(u32, String)>> {
    let start_str = caps[1].trim().replace(char::is_whitespace, "");
    let end_str = caps[2].trim().replace(char::is_whitespace, "");
    let start = u32::from_str_radix(&start_str, 16).ok()?;
    let end = u32::from_str_radix(&end_str, 16).ok()?;
    let array_str = &caps[3];

    static RE_HEX: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>").unwrap());
    // Drop any array entry that is not pure ASCII hex (e.g. a lossy-decoded
    // U+FFFD from invalid UTF-8 in the raw stream) before it can reach the
    // byte-index slices below. See `is_ascii_hex_digits`. A dropped entry
    // shrinks `dst_hexes` below `range_size`, which the existing
    // size-mismatch warning already surfaces. Keep its original slot so later entries do not shift. ~keep
    let dst_hexes: Vec<(usize, String)> = RE_HEX
        .captures_iter(array_str)
        .enumerate()
        .filter_map(|(slot, cap)| {
            let s = cap.get(1).unwrap().as_str().trim().replace(char::is_whitespace, "");
            is_ascii_hex_digits(&s).then_some((slot, s))
        })
        .collect();

    let mut result = Vec::new();

    // Both ends come from the font, so neither a reversed range nor `end == u32::MAX` may overflow. A reversed
    // array keeps its first entry: the array is literal, so nothing is walked. ~keep
    let range_size = end.saturating_sub(start).saturating_add(1) as usize;

    // SPEC VALIDATION: PDF Spec ISO 32000-1:2008, Section 9.10.3
    // The array must have exactly (end - start + 1) entries.
    // Current behavior (lenient): Use what's available, ignore extras/missing.
    // Proper strict mode: Should fail if array size doesn't match range_size. ~keep
    if dst_hexes.len() != range_size {
        crate::diagnostics::diag_warn!(
            "ToUnicode bfrange array size mismatch: expected {} entries for range 0x{:X}-0x{:X}, got {}",
            range_size,
            start,
            end,
            dst_hexes.len()
        );
    }

    for (slot, dst_hex) in dst_hexes.iter().take_while(|(slot, _)| *slot < range_size) {
        let src = start + *slot as u32;

        let Some(dst) = decode_bfrange_array_entry(dst_hex)? else {
            continue;
        };

        result.push((src, dst));
    }
    Some(result)
}

/// Decode one bfrange array entry (a single `<dstN>` hex string) to its
/// Unicode string. The outer `Option` (propagated with `?` by the caller)
/// is this entry's *abort-the-whole-line* signal — a malformed hex digit
/// sequence, matching the original inline `.ok()?` sites. The inner
/// `Option` is this entry's *skip-just-this-entry* signal — a
/// well-formed-hex but otherwise unusable value, matching the original
/// inline `continue` sites. Split out of `parse_bfrange_array_form` purely
/// to keep nesting within the repository's guideline; behavior is
/// unchanged. ~keep
fn decode_bfrange_array_entry(dst_hex: &str) -> Option<Option<String>> {
    if dst_hex.len() <= 4 {
        let dst_code = u32::from_str_radix(dst_hex, 16).ok()?;
        return Some(Some(char::from_u32(dst_code)?.to_string()));
    }
    if dst_hex.len() <= 6 {
        let dst_code = u32::from_str_radix(dst_hex, 16).ok()?;
        return Some(char::from_u32(dst_code).map(|ch| ch.to_string()));
    }
    if dst_hex.len() == 8 {
        let dst_code = u32::from_str_radix(dst_hex, 16).ok()?;
        if let Some(decoded) = decode_utf16_surrogate_pair(dst_code) {
            return Some(Some(decoded));
        }
        let mut unicode_string = String::new();
        if let Ok(code) = u32::from_str_radix(&dst_hex[0..4], 16)
            && let Some(ch) = char::from_u32(code)
        {
            unicode_string.push(ch);
        }
        if let Ok(code) = u32::from_str_radix(&dst_hex[4..8], 16)
            && let Some(ch) = char::from_u32(code)
        {
            unicode_string.push(ch);
        }
        return Some(if unicode_string.is_empty() {
            None
        } else {
            Some(unicode_string)
        });
    }

    Some(decode_utf16_hex(dst_hex))
}

/// Parse the `<start> <end> <dst>` bfrange form: a sequential mapping
/// starting at `dst` and incrementing per code in `start..=end`. Split out
/// of `parse_bfrange_line` purely to keep that function within the
/// repository's line-length guideline; behavior is unchanged. ~keep
fn parse_bfrange_sequential_form(caps: &regex::Captures, budget: &mut usize) -> Option<Vec<(u32, String)>> {
    let start_str = caps[1].trim().replace(char::is_whitespace, "");
    let end_str = caps[2].trim().replace(char::is_whitespace, "");
    let dst_start_str = caps[3].trim().replace(char::is_whitespace, "");
    let start = u32::from_str_radix(&start_str, 16).ok()?;
    let end = u32::from_str_radix(&end_str, 16).ok()?;
    // Eight digits or fewer that name a character or a surrogate pair are one destination that counts up as a
    // code point. Anything longer, or past U+10FFFF, is a string of code units. ~keep
    let dst_start = u32::from_str_radix(&dst_start_str, 16)
        .ok()
        .filter(|&value| value <= u32::from(char::MAX) || decode_utf16_surrogate_pair(value).is_some())
        .filter(|_| dst_start_str.len() <= 8);
    let Some(dst_start) = dst_start else {
        return parse_bfrange_multi_unit(start, end, &dst_start_str, budget);
    };

    let mut result = Vec::new();
    let codes = take_range_codes(start, end, 1, budget)?;

    // For surrogate pair destinations (8 hex digits), decode to Unicode code point
    // first, then increment the code point. Naively incrementing the raw u32 would
    // overflow across the low surrogate boundary (0xDFFF → 0xE000). ~keep
    let base_cp = decode_utf16_surrogate_pair(dst_start)
        .and_then(|decoded| decoded.chars().next())
        .map_or(dst_start, u32::from);

    for i in 0..codes {
        if let Some(ch) = char::from_u32(base_cp + i) {
            result.push((start + i, ch.to_string()));
        }
    }
    Some(result)
}

/// A sequential `bfrange` whose destination is several characters (a ligature, or surrogate pairs): §9.10.3 counts
/// up the end of the string, here its last character. Each code costs the budget one unit per character. ~keep
fn parse_bfrange_multi_unit(start: u32, end: u32, dst: &str, budget: &mut usize) -> Option<Vec<(u32, String)>> {
    if dst.len() > MAX_RANGE_DESTINATION_DIGITS || !dst.len().is_multiple_of(4) || !is_ascii_hex_digits(dst) {
        return None;
    }
    // Strict, unlike `decode_utf16_hex`: counting up a destination whose half surrogate was dropped would map
    // codes to characters the font never named. ~keep
    let units = dst
        .as_bytes()
        .chunks(4)
        .map(|unit| u16::from_str_radix(std::str::from_utf8(unit).ok()?, 16).ok())
        .collect::<Option<Vec<u16>>>()?;
    let text = char::decode_utf16(units).collect::<Result<String, _>>().ok()?;
    let mut chars = text.chars();
    let last = u32::from(chars.next_back()?);
    let prefix = chars.as_str();

    let codes = take_range_codes(start, end, prefix.chars().count() + 1, budget)?;
    let mappings = (0..codes).filter_map(|i| Some((start + i, format!("{prefix}{}", char::from_u32(last + i)?))));
    Some(mappings.collect())
}

/// Parse a notdefrange line: `<start> <end> <dst>`
///
/// Phase 4.1 addition: Support for beginnotdefrange sections
///
/// Example: `<0000> <0040> <FFFD>` maps codes 0x0000-0x0040 to U+FFFD (replacement character)
/// for unmapped character codes (fallback/notdef handling).
///
/// Unlike bfrange, notdefrange only supports the sequential format (not arrays).
/// Notdefrange mappings are applied only to codes not already mapped by bfchar/bfrange.
pub(super) fn parse_notdefrange_line(line: &str, budget: &mut usize) -> Option<Vec<(u32, String)>> {
    static RE_SEQ: std::sync::LazyLock<Regex> =
        std::sync::LazyLock::new(|| Regex::new(r"<([^>]*)>\s*<([^>]*)>\s*<([^>]*)>").unwrap());

    let mut mappings = None;
    for caps in RE_SEQ.captures_iter(line) {
        if let Some(entry) = parse_notdefrange_entry(&caps, budget) {
            mappings.get_or_insert_with(Vec::new).extend(entry);
        }
    }
    mappings
}

fn parse_notdefrange_entry(caps: &regex::Captures, budget: &mut usize) -> Option<Vec<(u32, String)>> {
    let start_str = caps[1].trim().replace(char::is_whitespace, "");
    let end_str = caps[2].trim().replace(char::is_whitespace, "");
    let dst_str = caps[3].trim();

    let start = u32::from_str_radix(&start_str, 16).ok()?;
    let end = u32::from_str_radix(&end_str, 16).ok()?;

    let dst = if let Some(escape) = parse_escape_sequence(&format!("<{}>", dst_str)) {
        escape
    } else {
        let dst_hex = dst_str.replace(char::is_whitespace, "");
        let dst_code = u32::from_str_radix(&dst_hex, 16).ok()?;
        if dst_code > 0xFFFF {
            decode_utf16_surrogate_pair(dst_code).or_else(|| char::from_u32(dst_code).map(|ch| ch.to_string()))?
        } else {
            char::from_u32(dst_code)?.to_string()
        }
    };

    let codes = take_range_codes(start, end, 1, budget)?;
    Some((0..codes).map(|i| (start + i, dst.clone())).collect())
}
