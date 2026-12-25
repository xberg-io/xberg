//! Embedded charcode → CID CMap stream parser.
//!
//! ISO 32000-1:2008 §9.7.5.2: when a Type0 font's `/Encoding` is a CMap
//! *stream* (rather than a predefined name like `Identity-H`), the stream is
//! a small PostScript-like program declaring:
//!
//! - `begincodespacerange` / `endcodespacerange` — the valid domain of
//!   character codes AND how many bytes each occupies. A codespace can be
//!   variable-width (e.g. a Shift-JIS-flavoured CMap declaring both 1-byte
//!   and 2-byte ranges); [`CidCMap::code_length`] resolves this per code.
//! - `begincidrange` / `endcidrange` — `<lo> <hi> cid` triples: codes
//!   `lo..=hi` map to `cid, cid+1, cid+2, …`.
//! - `begincidchar` / `endcidchar` — `<code> cid` pairs: a single code maps
//!   to a single CID.
//!
//! This is a *different* mapping from [`super::cmap::CMap`] (`/ToUnicode`:
//! charcode → Unicode string) even though the container syntax is nearly
//! identical — cidrange/cidchar targets are bare decimal integers, not hex
//! strings, and there is no `bfrange`-style array form. The shared
//! `begin…end` block tokenizer (`extract_sections`, `significant_lines`) is
//! reused from `cmap.rs` rather than duplicated (see GH #1631).
//!
//! `usecmap` (a CMap extending a base CMap by reference) is not resolved —
//! an `/Encoding` stream containing only `usecmap` with no inline
//! `cidrange`/`cidchar` data parses to an empty, mapping-less [`CidCMap`],
//! which callers treat the same as "no embedded CID map" and fall back to
//! the honest degraded path (see `FontInfo::code_to_cid`).

use crate::error::Result;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use super::cmap::{extract_sections, significant_lines};

/// Most `begincodespacerange` entries kept. Every code is matched against them, and CMaps declare a
/// handful.
const MAX_CODESPACE_RANGES: usize = 256;

/// Most `begincidchar` entries, and most `begincidrange` entries, kept: one for each CID there is.
const MAX_CID_ENTRIES: usize = 1 << 16;

/// One `begincodespacerange` entry: character codes `low..=high` (inclusive,
/// big-endian) occupy `n_bytes` bytes each (Adobe CMap & CIDFont Files Spec
/// §7.3, ISO 32000-1 §9.7.6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CodespaceRange {
    low: u32,
    high: u32,
    n_bytes: u8,
}

/// One `begincidrange` entry: codes `start..=end` map to `start_cid,
/// start_cid + 1, …`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CidRangeEntry {
    start: u32,
    end: u32,
    start_cid: u16,
}

/// Parsed charcode → CID mapping from an embedded `/Encoding` CMap stream.
///
/// `Default` (empty) is a legitimate value: it means the stream declared no
/// codespace/cidrange/cidchar data this parser recognised (e.g. a bare
/// `usecmap` reference), and callers must treat it exactly like "no embedded
/// CID map" rather than as CID 0 for every code.
///
/// `pub` only so it can appear in the type of the `pub`
/// [`FontInfo::embedded_cid_map`](super::font_dict::FontInfo::embedded_cid_map)
/// field (every `FontInfo` field is `pub`, including this one, for
/// struct-literal construction in this crate's own integration tests).
/// Every constructor and lookup method stays `pub(crate)`, and every field
/// stays private — external code can hold, clone, `Debug`-print, or
/// compare a value of this type, or set the field to `None`, but cannot
/// construct a meaningful instance or read anything out of one.
///
/// `#[doc(hidden)]`: NOT part of this published crate's public API or
/// semver contract — it is reachable only because Rust requires a `pub`
/// field's type to be at least as visible as the field itself.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CidCMap {
    chars: HashMap<u32, u16>,
    /// Disjoint and sorted by `start`; see [`disjoint_ranges`].
    ranges: Vec<CidRangeEntry>,
    codespace: Vec<CodespaceRange>,
    /// The distinct `n_bytes` of `codespace`, ascending. Derived once at parse
    /// time because segmentation asks for it at every code.
    widths: Vec<u8>,
}

impl CidCMap {
    /// `true` when nothing was parsed — no cidchar/cidrange entries at all.
    /// A codespace with no CID data is still "empty" for lookup purposes.
    pub(crate) fn is_empty(&self) -> bool {
        self.chars.is_empty() && self.ranges.is_empty()
    }

    /// Resolve a character code to its CID.
    ///
    /// 1. `chars` (`begincidchar`) — O(1) exact match.
    /// 2. `ranges` (`begincidrange`) — binary search.
    /// 3. `None` when the code is in neither — the caller (`FontInfo::
    ///    code_to_cid`) decides the fallback (CID 0 / `.notdef`, letting
    ///    `/DW` apply, rather than guessing).
    pub(crate) fn lookup(&self, code: u32) -> Option<u16> {
        if let Some(&cid) = self.chars.get(&code) {
            return Some(cid);
        }
        let after = self.ranges.partition_point(|r| r.start <= code);
        let range = self.ranges[..after].last().filter(|r| code <= r.end)?;
        let offset = u16::try_from(code - range.start).ok()?;
        Some(range.start_cid.wrapping_add(offset))
    }

    /// The distinct byte-widths declared by `begincodespacerange`, sorted
    /// ascending and deduplicated. Empty when no codespace was declared.
    pub(crate) fn codespace_widths(&self) -> &[u8] {
        &self.widths
    }

    /// Number of bytes the code starting at `bytes[pos]` occupies, per the
    /// declared codespace (ISO 32000-1 §9.7.6.2).
    ///
    /// Tries each declared width in ascending order and returns the first
    /// one whose leading bytes fall inside a codespace range of that width —
    /// this is what makes a mixed-width codespace (e.g. 1-byte ASCII plus
    /// 2-byte CJK) resolve per-code rather than as one fixed width for the
    /// whole stream. Falls back to the narrowest declared width (clamped to
    /// the bytes actually remaining) when no range matches, so a single
    /// out-of-gamut or malformed code cannot stall the scan.
    ///
    /// Returns `0` when `pos` is already past the end of `bytes`.
    pub(crate) fn code_length(&self, bytes: &[u8], pos: usize) -> usize {
        let remaining = bytes.len().saturating_sub(pos);
        if remaining == 0 {
            return 0;
        }
        let widths = self.codespace_widths();
        if widths.is_empty() {
            return 1;
        }
        for width in widths {
            let w = *width as usize;
            if w > remaining {
                continue;
            }
            let mut code: u32 = 0;
            for &b in &bytes[pos..pos + w] {
                code = (code << 8) | u32::from(b);
            }
            let matches = self
                .codespace
                .iter()
                .any(|r| r.n_bytes == *width && code >= r.low && code <= r.high);
            if matches {
                return w;
            }
        }
        (widths[0] as usize).min(remaining)
    }
}

/// Structural keywords that mark a stream as at least attempting to be a CID
/// CMap (Adobe CMap & CIDFont Files Spec §7). Mirrors
/// `cmap::CMAP_STRUCTURAL_KEYWORDS`'s "not a CMap at all vs. a malformed
/// CMap" distinction for the CID-keyed keywords.
const CID_CMAP_STRUCTURAL_KEYWORDS: [&str; 4] = ["begincmap", "begincidchar", "begincidrange", "begincodespacerange"];

fn has_any_structural_keyword(content: &str) -> bool {
    CID_CMAP_STRUCTURAL_KEYWORDS
        .iter()
        .any(|keyword| content.contains(keyword))
}

/// Parse a `begincodespacerange` line, returning every `<lo> <hi>` entry on it.
/// The hex-digit count of the wider of the two operands determines the byte
/// width (2 digits/byte, rounded up).
fn parse_codespacerange_line(line: &str) -> impl Iterator<Item = CodespaceRange> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<([^<>]*)>\s*<([^<>]*)>").unwrap());
    RE.captures_iter(line).filter_map(|caps| codespace_range(&caps))
}

fn codespace_range(caps: &regex::Captures) -> Option<CodespaceRange> {
    let lo_hex = &caps[1];
    let hi_hex = &caps[2];
    let n_bytes = lo_hex.len().max(hi_hex.len()).div_ceil(2).clamp(1, 4) as u8;
    let low = u32::from_str_radix(lo_hex, 16).ok()?;
    let high = u32::from_str_radix(hi_hex, 16).ok()?;
    if low > high {
        return None;
    }
    Some(CodespaceRange { low, high, n_bytes })
}

/// Parse a `begincidchar` line, returning every `<code> cid` pair found
/// (multiple pairs per line are legal, mirroring `bfchar`'s syntax).
fn parse_cidchar_line(line: &str) -> impl Iterator<Item = (u32, u16)> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<([0-9A-Fa-f]+)>\s*(\d+)").unwrap());
    RE.captures_iter(line).filter_map(|caps| {
        let code = u32::from_str_radix(&caps[1], 16).ok()?;
        let cid: u32 = caps[2].parse().ok()?;
        let cid = u16::try_from(cid).ok()?;
        Some((code, cid))
    })
}

/// Parse a `begincidrange` line, returning every `<lo> <hi> cid` entry on it.
fn parse_cidrange_line(line: &str) -> impl Iterator<Item = CidRangeEntry> {
    static RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>\s*(\d+)").unwrap());
    RE.captures_iter(line).filter_map(|caps| cid_range(&caps))
}

fn cid_range(caps: &regex::Captures) -> Option<CidRangeEntry> {
    let start = u32::from_str_radix(&caps[1], 16).ok()?;
    let end = u32::from_str_radix(&caps[2], 16).ok()?;
    let start_cid: u32 = caps[3].parse().ok()?;
    let start_cid = u16::try_from(start_cid).ok()?;
    if start > end {
        return None;
    }
    Some(CidRangeEntry { start, end, start_cid })
}

/// The first `cap` entries of one `kind`, with a warning when the stream declares more.
fn capped<T>(kind: &str, entries: impl Iterator<Item = T>, cap: usize) -> Vec<T> {
    let mut kept: Vec<T> = entries.take(cap + 1).collect();
    if kept.len() > cap {
        kept.truncate(cap);
        crate::diagnostics::diag_warn!("Encoding CMap stream: more than {cap} {kind} entries; the rest are ignored");
    }
    kept
}

/// Turn ranges in declaration order into disjoint ranges sorted by `start`, so a code can be found
/// by binary search. A code that several ranges cover keeps the one declared first.
fn disjoint_ranges(declared: &[CidRangeEntry]) -> Vec<CidRangeEntry> {
    // A range only reaches the codes whose offset from its start fits a CID. ~keep
    let last = |r: &CidRangeEntry| u64::from(r.end.min(r.start.saturating_add(u32::from(u16::MAX))));
    let mut by_start: Vec<usize> = (0..declared.len()).collect();
    by_start.sort_by_key(|&i| declared[i].start);
    let mut disjoint = Vec::with_capacity(declared.len());
    // Ranges that have started, the first declared on top. ~keep
    let mut open = BinaryHeap::<Reverse<usize>>::new();
    let mut next = 0;
    let mut code = 0_u64;
    loop {
        while open.peek().is_some_and(|&Reverse(i)| last(&declared[i]) < code) {
            open.pop();
        }
        if open.is_empty() {
            let Some(&i) = by_start.get(next) else { break };
            code = code.max(u64::from(declared[i].start));
        }
        while let Some(&i) = by_start.get(next)
            && u64::from(declared[i].start) <= code
        {
            open.push(Reverse(i));
            next += 1;
        }
        let Some(&Reverse(i)) = open.peek() else { break };
        let range = declared[i];
        let mut end = last(&range);
        if let Some(&following) = by_start.get(next) {
            end = end.min(u64::from(declared[following].start) - 1);
        }
        let start = code as u32;
        disjoint.push(CidRangeEntry {
            start,
            end: end as u32,
            start_cid: range.start_cid.wrapping_add((start - range.start) as u16),
        });
        code = end + 1;
    }
    disjoint
}

/// Parse an embedded `/Encoding` CMap stream into a charcode → CID map.
///
/// # Errors
///
/// Only a **non-empty** stream carrying none of `begincmap`/`begincidchar`/
/// `begincidrange`/`begincodespacerange` fails loudly (wrong stream, not a
/// CMap at all — mirrors `parse_tounicode_cmap`'s error policy). A
/// zero-length stream, a `usecmap`-only stream, and any malformed
/// line/block are all DEGRADED: parsing continues with whatever the rest of
/// the stream yields, and the result may legitimately be empty.
pub(crate) fn parse_cid_cmap(data: &[u8]) -> Result<CidCMap> {
    let mut map = CidCMap::default();
    let content = String::from_utf8_lossy(data);

    if !data.is_empty() && !has_any_structural_keyword(&content) {
        return Err(crate::error::Error::Font(format!(
            "Encoding CMap stream ({} byte(s)) has none of begincmap/begincidchar/begincidrange/\
             begincodespacerange; not a valid CID CMap",
            data.len()
        )));
    }

    let lines = |begin: &str, end: &str| {
        extract_sections(&content, begin, end)
            .into_iter()
            .flat_map(significant_lines)
    };

    map.codespace = capped(
        "codespacerange",
        lines("begincodespacerange", "endcodespacerange").flat_map(parse_codespacerange_line),
        MAX_CODESPACE_RANGES,
    );
    map.widths = map.codespace.iter().map(|r| r.n_bytes).collect();
    map.widths.sort_unstable();
    map.widths.dedup();

    map.chars = capped(
        "cidchar",
        lines("begincidchar", "endcidchar").flat_map(parse_cidchar_line),
        MAX_CID_ENTRIES,
    )
    .into_iter()
    .collect();

    let declared = capped(
        "cidrange",
        lines("begincidrange", "endcidrange").flat_map(parse_cidrange_line),
        MAX_CID_ENTRIES,
    );
    map.ranges = disjoint_ranges(&declared);

    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_single_cidrange() {
        let data = b"1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
                      1 begincidrange\n<0000> <005E> 1\nendcidrange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.lookup(0x0000), Some(1));
        assert_eq!(map.lookup(0x0041), Some(0x42));
        assert_eq!(map.lookup(0x005E), Some(0x5F));
        assert_eq!(map.lookup(0x005F), None);
        assert_eq!(map.codespace_widths(), vec![2]);
    }

    #[test]
    fn parses_cidchar_single_pairs() {
        let data = b"1 begincidchar\n<0041> 34\nendcidchar\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.lookup(0x41), Some(34));
    }

    #[test]
    fn cidchar_takes_precedence_over_overlapping_cidrange() {
        // Document declares both; the single-char override must win
        // regardless of parse order (mirrors bfchar/bfrange precedence). ~keep
        let data = b"1 begincidrange\n<0000> <00FF> 100\nendcidrange\n\
                      1 begincidchar\n<0041> 999\nendcidchar\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.lookup(0x41), Some(999));
        assert_eq!(map.lookup(0x42), Some(100 + 0x42));
    }

    #[test]
    fn variable_width_codespace_segments_per_code() {
        // A Shift-JIS-flavoured codespace: single bytes below 0x80, and a
        // 2-byte lead range 0x8140-0x9FFC. ~keep
        let data = b"2 begincodespacerange\n<00> <80>\n<8140> <9FFC>\nendcodespacerange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.codespace_widths(), vec![1, 2]);
        // Offsets 0/1/3 decode as 'A', the 2-byte lead 0x8140, and a space; 4 is past the end. ~keep
        let bytes = [0x41u8, 0x81, 0x40, 0x20];
        assert_eq!(map.code_length(&bytes, 0), 1);
        assert_eq!(map.code_length(&bytes, 1), 2);
        assert_eq!(map.code_length(&bytes, 3), 1);
        assert_eq!(map.code_length(&bytes, 4), 0);
    }

    #[test]
    fn repeated_and_unordered_codespace_widths_are_reported_once_ascending() {
        let data = b"4 begincodespacerange\n<8140> <9FFC>\n<00> <7F>\n<E040> <FCFC>\n<A0> <DF>\nendcodespacerange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.codespace_widths(), vec![1, 2]);
        assert_eq!(map.code_length(&[0xE0, 0x40, 0xA1], 0), 2);
        assert_eq!(map.code_length(&[0xE0, 0x40, 0xA1], 2), 1);
    }

    #[test]
    fn fixed_two_byte_codespace_reports_single_width() {
        let data = b"1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.codespace_widths(), vec![2]);
        assert_eq!(map.code_length(&[0x00, 0x41], 0), 2);
    }

    #[test]
    fn usecmap_only_stream_parses_to_empty_map() {
        // No inline cidrange/cidchar/codespacerange data — degraded, not an
        // error, and callers must see this as "no embedded CID map". ~keep
        let data = b"/Identity-H usecmap\nbegincmap\nendcmap\n";
        let map = parse_cid_cmap(data).unwrap();
        assert!(map.is_empty());
        assert!(map.codespace_widths().is_empty());
    }

    #[test]
    fn non_cmap_stream_is_rejected() {
        let data = b"this is not a cmap at all, just some random text of enough length";
        assert!(parse_cid_cmap(data).is_err());
    }

    #[test]
    fn empty_stream_is_legitimately_empty() {
        let map = parse_cid_cmap(b"").unwrap();
        assert!(map.is_empty());
    }

    #[test]
    fn truncated_cidrange_block_is_dropped_without_panicking() {
        let data = b"1 begincidrange\n<0000> <005E> 1\n"; // no endcidrange
        let map = parse_cid_cmap(data).unwrap();
        assert!(map.is_empty());
    }

    #[test]
    fn should_read_every_codespacerange_and_cidrange_entry_on_one_line() {
        let data = b"2 begincodespacerange\n<00> <7F> <8140> <9FFC>\nendcodespacerange\n\
                      2 begincidrange\n<41> <41> 7 <8140> <8141> 100\nendcidrange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.codespace_widths(), vec![1, 2]);
        assert_eq!(map.lookup(0x41), Some(7));
        assert_eq!(map.lookup(0x8141), Some(101));
    }

    #[test]
    fn should_ignore_cid_entries_after_an_inline_comment() {
        let data = b"1 begincodespacerange\n<0000> <FFFF> % <00> <7F>\nendcodespacerange\n\
                      1 begincidrange\n<0041> <0041> 7 % <0042> <0042> 9\nendcidrange\n\
                      1 begincidchar\n<0043> 11 % <0044> 12\rendcidchar\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.codespace_widths(), vec![2]);
        assert_eq!(map.lookup(0x41), Some(7));
        assert_eq!(map.lookup(0x42), None);
        assert_eq!(map.lookup(0x43), Some(11));
        assert_eq!(map.lookup(0x44), None);
    }

    #[test]
    fn should_not_let_a_malformed_codespacerange_entry_consume_the_next_one() {
        let data = b"3 begincodespacerange\n<00> <7F> <GG> <80> <8140> <9FFC>\nendcodespacerange\n";
        let map = parse_cid_cmap(data).unwrap();
        let ranges: Vec<_> = map.codespace.iter().map(|r| (r.low, r.high)).collect();
        assert_eq!(ranges, vec![(0x00, 0x7F), (0x8140, 0x9FFC)]);
    }

    #[test]
    fn should_keep_the_first_declared_of_overlapping_cidranges() {
        let data = b"3 begincidrange\n<0010> <001F> 100\n<0000> <00FF> 500\n<0018> <0030> 900\nendcidrange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.lookup(0x00), Some(500));
        assert_eq!(map.lookup(0x0F), Some(515));
        assert_eq!(map.lookup(0x10), Some(100));
        assert_eq!(map.lookup(0x1F), Some(115));
        assert_eq!(map.lookup(0x20), Some(532));
        assert_eq!(map.lookup(0xFF), Some(755));
        assert_eq!(map.lookup(0x100), None);
    }

    #[test]
    fn should_reach_past_a_range_only_as_far_as_a_cid_offset_goes() {
        let data = b"2 begincidrange\n<000000> <02FFFF> 1\n<000000> <02FFFF> 7\nendcidrange\n";
        let map = parse_cid_cmap(data).unwrap();
        assert_eq!(map.lookup(0xFFFF), Some(0));
        assert_eq!(map.lookup(0x1_0000), None);
    }

    #[test]
    fn should_keep_a_bounded_number_of_entries_of_each_kind() {
        let mut data = b"begincodespacerange\n".to_vec();
        data.extend("<0000> <FFFF>\n".repeat(MAX_CODESPACE_RANGES + 1).into_bytes());
        data.extend_from_slice(b"endcodespacerange\nbegincidrange\n");
        for code in 0..=MAX_CID_ENTRIES {
            data.extend(format!("<{code:06X}> <{code:06X}> 1\n").into_bytes());
        }
        data.extend_from_slice(b"endcidrange\nbegincidchar\n");
        for code in 0..=MAX_CID_ENTRIES {
            data.extend(format!("<{:06X}> 2\n", code + 0x10_0000).into_bytes());
        }
        data.extend_from_slice(b"endcidchar\n");

        let map = parse_cid_cmap(&data).unwrap();

        assert_eq!(map.codespace.len(), MAX_CODESPACE_RANGES);
        assert_eq!(map.ranges.len(), MAX_CID_ENTRIES);
        assert_eq!(map.chars.len(), MAX_CID_ENTRIES);
    }
}
