/// Minimal document model for HWP text extraction.
///
/// Only the types needed to walk body-text sections and collect plain text.
use super::error::Result;
use super::parser::Record;
// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------

#[cfg_attr(alef, alef(skip))]
/// An extracted HWP document, consisting of one or more body-text sections.
#[derive(Debug, Default)]
pub struct HwpDocument {
    /// All sections from all BodyText/SectionN streams.
    pub sections: Vec<Section>,
    /// Global character shape table from DocInfo.
    pub char_shapes: Vec<CharShape>,
    /// Extracted images from BinData.
    pub images: Vec<HwpImage>,
    /// Document metadata from the `\x05HwpSummaryInformation` OLE property-set stream,
    /// or `None` if the stream was absent or unparsable (#105).
    pub summary_info: Option<SummaryInfo>,
    /// Human-readable descriptions of content that could not be fully parsed
    /// (truncated body-text streams, unsupported nested tables, etc.) — surfaced by
    /// the extractor as `ProcessingWarning`s instead of silently dropping the data
    /// (#236). Each entry names what was lost, per the extractor warning convention
    /// (`crate::core::diagnostics`).
    pub warnings: Vec<String>,
}

/// A body-text section containing a flat list of paragraphs and tables.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Section {
    /// All paragraphs in this section, in document order.
    pub paragraphs: Vec<Paragraph>,
    /// All tables found in this section (#105, #236), in reading order. Each records
    /// where it sits among `paragraphs` in [`HwpTable::paragraphs_before`].
    ///
    /// Invariant: `paragraphs_before` never decreases along this list, since the parser
    /// pushes each table as its record is reached in the stream; tables with the same
    /// value were anchored in the same paragraph and keep their source order.
    #[serde(default)]
    pub tables: Vec<HwpTable>,
}

/// A table extracted from a `HWPTAG_TABLE` record and its nested `HWPTAG_LIST_HEADER`
/// cells.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HwpTable {
    /// Cell text, as a row-major grid (`rows[r][c]`). Cells covered by a merged
    /// (rowspan/colspan > 1) neighbor are empty strings rather than omitted, so every
    /// row has `column_count` entries.
    pub rows: Vec<Vec<String>>,
    /// How many of the section's `paragraphs` come before this table in reading order.
    /// A table sits in the paragraph whose control anchors it, so it follows
    /// `paragraphs[paragraphs_before - 1]`; `0` puts it at the start of the section.
    ///
    /// A model serialized before this field existed has none. It deserializes to
    /// `usize::MAX`, which places the table after all of the section's paragraphs, where
    /// tables were placed before positions were recorded. `HwpTable::default()` uses the
    /// same value.
    #[serde(default = "HwpTable::after_all_paragraphs")]
    pub paragraphs_before: usize,
    /// The LaTeX of every equation the table's cells hold, in record order. The same
    /// equations stay inline in [`HwpTable::rows`].
    #[serde(default)]
    pub equations: Vec<String>,
}

impl Default for HwpTable {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            paragraphs_before: Self::after_all_paragraphs(),
            equations: Vec::new(),
        }
    }
}

impl HwpTable {
    /// The position given to a table whose position was not recorded: after every
    /// paragraph of its section.
    fn after_all_paragraphs() -> usize {
        usize::MAX
    }
}

/// Document metadata decoded from the OLE `SummaryInformation`-compatible property-set
/// stream HWP names `\x05HwpSummaryInformation` (same binary layout as the
/// `\x05SummaryInformation` stream used by Microsoft Office documents; see MS-OLEPS).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Default, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SummaryInfo {
    /// PIDSI_TITLE (property ID 2).
    pub title: Option<String>,
    /// PIDSI_SUBJECT (property ID 3).
    pub subject: Option<String>,
    /// PIDSI_AUTHOR (property ID 4).
    pub author: Option<String>,
    /// PIDSI_KEYWORDS (property ID 5), stored verbatim (HWP does not split it into a list).
    pub keywords: Option<String>,
    /// PIDSI_COMMENTS (property ID 6).
    pub comments: Option<String>,
    /// PIDSI_LASTAUTHOR (property ID 8).
    pub last_author: Option<String>,
    /// PIDSI_CREATE_DTM (property ID 12), rendered as an RFC 3339 UTC timestamp.
    pub created: Option<String>,
    /// PIDSI_LASTSAVE_DTM (property ID 13), rendered as an RFC 3339 UTC timestamp.
    pub modified: Option<String>,
}

#[cfg_attr(alef, alef(skip))]
/// A single paragraph; may or may not carry a text payload.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Paragraph {
    /// The decoded paragraph text, or `None` if this paragraph has no text record.
    pub text: Option<ParaText>,
    /// Heading level (0 = body text). The parser does not read it, so parsed paragraphs are body text.
    pub outline_level: u8,
    /// Runs of (byte offset in `text` where the run starts, char_shape index), in text order.
    pub char_shape_runs: Vec<(u32, u16)>,
    /// The LaTeX of every equation this paragraph holds, in document order.
    ///
    /// The parser knows each equation exactly, because it substitutes the text
    /// itself. Reading it here is exact, where searching the finished text for
    /// `$` would take a price for an equation and an equation for a price.
    pub equations: Vec<String>,
}

/// Character formatting attributes from the HWP DocInfo CharShape table.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default)]
pub struct CharShape {
    /// Bold formatting flag.
    pub bold: bool,
    /// Italic formatting flag.
    pub italic: bool,
    /// Underline formatting flag.
    pub underline: bool,
}

/// A raw image blob extracted from a BinData stream in an HWP document.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct HwpImage {
    /// Stream path used as a stable identifier (e.g. `"BinData/BIN0001.jpg"`).
    pub name: String,
    /// Raw image bytes as stored in the BinData stream.
    pub data: Vec<u8>,
}

/// Placeholder inserted into `ParaText::content` at the position of an inline
/// equation anchor (extended control `0x000B` with ctrl-id `"eqed"`), reserving a
/// spot for the script that arrives in a later `HWPTAG_EQEDIT` record (#99).
///
/// `U+E000` is the first codepoint of the Private Use Area (Supplementary, Plane 0
/// BMP) and is distinct from the `0xF020..=0xF07F` PUA range HWP itself uses for
/// other inline controls, so it cannot collide with decoded document text.
pub(crate) const EQUATION_PLACEHOLDER: char = '\u{E000}';

/// The two UTF-16 code units spanning the 4-byte equation ctrl-id.
///
/// HWP stores a control's 4-character id byte-reversed, so the "eqed" (EQEdit)
/// anchor is written as the literal bytes `"deqe"` (`0x64 0x65 0x71 0x65`). Reading
/// those bytes back as two little-endian `u16`s (the same code-unit width the
/// surrounding text stream uses) gives `0x6564` then `0x6571`.
const EQED_CTRL_ID: [u16; 2] = [0x6564, 0x6571];

#[cfg_attr(alef, alef(skip))]
/// Plain text content decoded from a ParaText record (tag 0x43).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct ParaText {
    /// Decoded UTF-8 text with HWP character controls rendered as text or omitted.
    /// May contain [`EQUATION_PLACEHOLDER`] markers awaiting substitution.
    pub content: String,
}

impl ParaText {
    /// Decode a ParaText record from raw bytes.
    ///
    /// The data field of a TAG_PARA_TEXT record is a sequence of UTF-16LE code
    /// units. The hyphen control produces a hyphen, spacing controls produce
    /// whitespace, and reserved character controls are omitted. The private-use
    /// range 0xF020–0xF07F is discarded. An inline equation anchor (extended control `0x000B` whose
    /// ctrl-id is `"eqed"`) is replaced with [`EQUATION_PLACEHOLDER`] instead of being
    /// skipped, so the caller can fill in the equation script once the matching
    /// `HWPTAG_EQEDIT` record is parsed.
    pub(crate) fn from_record(record: &Record) -> Result<Self> {
        let content = Self::decode(record, |_, _| {})?;
        Ok(Self { content })
    }

    /// Replaces each run's start, a UTF-16 code-unit position in the record, with the byte offset
    /// of that position in the decoded text. `runs` must be sorted by position. A position inside a
    /// control maps to the text after it, and one past the end maps to the text's length.
    pub(crate) fn map_to_byte_offsets(record: &Record, runs: &mut [(u32, u16)]) -> Result<()> {
        let mut mapped = 0;
        let content = Self::decode(record, |unit, offset| {
            while let Some(run) = runs.get_mut(mapped).filter(|run| run.0 as usize <= unit) {
                run.0 = offset as u32;
                mapped += 1;
            }
        })?;
        for run in &mut runs[mapped..] {
            run.0 = content.len() as u32;
        }
        Ok(())
    }

    /// Decodes the record's text, calling `at_unit` before each character or control with its
    /// code-unit position and the length of the text decoded so far.
    fn decode(record: &Record, mut at_unit: impl FnMut(usize, usize)) -> Result<String> {
        let mut reader = record.data_reader();
        let mut chars: Vec<u16> = Vec::with_capacity(record.data.len() / 2);

        while reader.remaining() >= 2 {
            chars.push(reader.read_u16()?);
        }

        let mut content = String::with_capacity(chars.len());
        let mut i = 0;
        while i < chars.len() {
            at_unit(i, content.len());
            let ch = chars[i];
            match ch {
                0x0000 => {}
                0x0001..=0x0008 => {
                    i += 7;
                }
                0x0009 => {
                    content.push('\t');
                    i += 7;
                }
                0x000A => content.push('\n'),
                0x000D => {}
                0x000B => {
                    if chars.get(i + 1..i + 3) == Some(&EQED_CTRL_ID) {
                        content.push(EQUATION_PLACEHOLDER);
                    }
                    i += 7;
                }
                // Extended and inline controls take eight code units: the code, six
                // units of control data and the code again.
                0x000C | 0x000E..=0x0017 => {
                    i += 7;
                }
                // Char controls (24-31) take one unit, like 10 and 13: a hyphen, five
                // reserved codes, a non-breaking space and a fixed-width space.
                0x0018 => content.push('-'),
                0x001E | 0x001F => content.push(' '),
                0x0019..=0x001D => {}
                0xF020..=0xF07F => {}
                _ => {
                    if let Some(c) = char::from_u32(ch as u32) {
                        content.push(c);
                    }
                }
            }
            i += 1;
        }

        Ok(content)
    }
}

/// Replaces the leftmost remaining [`EQUATION_PLACEHOLDER`] in `content` with
/// `replacement`, returning the byte offset it was at, or `None` if there was none. Equation scripts fill
/// slots in the same left-to-right order they were reserved in, so repeated calls
/// with successive `HWPTAG_EQEDIT` records naturally resolve to the correct slot
/// without tracking explicit indices.
pub(crate) fn fill_next_equation_placeholder(content: &mut String, replacement: &str) -> Option<usize> {
    let pos = content.find(EQUATION_PLACEHOLDER)?;
    content.replace_range(pos..pos + EQUATION_PLACEHOLDER.len_utf8(), replacement);
    Some(pos)
}

#[cfg(test)]
mod char_control_tests {
    use super::*;

    fn para_text(units: &[u16]) -> String {
        let data: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let record = Record {
            tag_id: 67,
            level: 1,
            data,
        };
        ParaText::from_record(&record).expect("decodes").content
    }

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn should_keep_the_text_after_a_one_unit_char_control() {
        // "2026. 4." fixed-width space "19.(일)" non-breaking space "12:00"
        let mut input = units("2026. 4.");
        input.push(0x001F);
        input.extend(units("19.(일)"));
        input.push(0x001E);
        input.extend(units("12:00"));
        assert_eq!(para_text(&input), "2026. 4. 19.(일) 12:00");
    }

    #[test]
    fn should_render_a_hyphen_control_and_drop_reserved_char_controls() {
        for reserved in 25..=29 {
            let mut input = units("e");
            input.push(24);
            input.extend(units("mail"));
            input.push(reserved);
            input.extend(units(" ok"));
            assert_eq!(para_text(&input), "e-mail ok", "reserved control {reserved}");
        }
    }

    #[test]
    fn should_still_skip_the_eight_units_of_an_extended_control() {
        for code in [12, 14, 21, 23] {
            let mut input = units("A");
            input.push(code);
            input.extend([0x6770, 0x6e20, 0, 0, 0, 0]);
            input.push(code);
            input.extend(units("B"));
            assert_eq!(para_text(&input), "AB", "eight-unit control {code}");
        }
    }
}

#[cfg(test)]
mod equation_placeholder_tests {
    use super::*;

    #[test]
    fn should_replace_leftmost_placeholder_first() {
        let mut content = format!("a{EQUATION_PLACEHOLDER}b{EQUATION_PLACEHOLDER}c");
        assert_eq!(fill_next_equation_placeholder(&mut content, "X"), Some(1));
        assert_eq!(content, format!("aXb{EQUATION_PLACEHOLDER}c"));
        assert_eq!(fill_next_equation_placeholder(&mut content, "Y"), Some(3));
        assert_eq!(content, "aXbYc");
    }

    #[test]
    fn should_return_false_when_no_placeholder_present() {
        let mut content = String::from("plain text");
        assert_eq!(fill_next_equation_placeholder(&mut content, "X"), None);
        assert_eq!(content, "plain text");
    }

    fn utf16le(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn should_insert_equation_placeholder_for_eqed_anchor() {
        let mut data = utf16le("Result: ");
        data.extend_from_slice(&0x000Bu16.to_le_bytes());
        data.extend_from_slice(b"deqe"); // ctrl-id, byte-reversed "eqed"
        data.extend_from_slice(&[0u8; 10]); // instance id + reserved
        data.extend_from_slice(&utf16le(" done"));

        let record = Record {
            tag_id: 0x43,
            level: 1,
            data,
        };
        let para_text = ParaText::from_record(&record).expect("decode must succeed");
        assert_eq!(para_text.content, format!("Result: {EQUATION_PLACEHOLDER} done"));
    }

    #[test]
    fn should_not_insert_placeholder_for_other_extended_controls() {
        // Same extended-control shape (0x000B + 4-byte ctrl-id + 10 reserved bytes),
        // but a different ctrl-id (a table/GSO anchor, "gso " reversed) — must be
        // skipped like before, not mistaken for an equation.
        let mut data = utf16le("Before ");
        data.extend_from_slice(&0x000Bu16.to_le_bytes());
        data.extend_from_slice(b" osg");
        data.extend_from_slice(&[0u8; 10]);
        data.extend_from_slice(&utf16le("after"));

        let record = Record {
            tag_id: 0x43,
            level: 1,
            data,
        };
        let para_text = ParaText::from_record(&record).expect("decode must succeed");
        assert_eq!(para_text.content, "Before after");
        assert!(!para_text.content.contains(EQUATION_PLACEHOLDER));
    }
}
