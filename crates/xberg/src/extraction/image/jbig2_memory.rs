//! What a JBIG2 decode may allocate, planned from the segment headers before anything is parsed.
//!
//! `hayro-jbig2` charges its bitmaps to `DecodeSettings::memory_limit` and nothing else. The
//! segment list, the dictionary tables and the MMR line buffers are not charged, and the global
//! segments get a second budget of the same size. The plan bounds all of these, so that the parts
//! that are live together stay within one limit:
//!
//! - while decoding: encoded bytes, parser, uncharged tables, and each charged budget;
//! - while expanding: encoded bytes, packed page, and grayscale page.
//!
//! The walk allocates nothing. It reads headers as the decoder does and stops where the decoder
//! stops, so it never sees fewer segments. `tests/jbig2_memory_plan.rs` measures the plan against
//! real allocations.

const SEQUENTIAL: u8 = 0x01;
const UNKNOWN_PAGE_COUNT: u8 = 0x02;
const UNKNOWN_LENGTH: u32 = u32::MAX;

const SYMBOL_DICTIONARY: u8 = 0;
const PATTERN_DICTIONARY: u8 = 16;
const END_OF_FILE: u8 = 51;
const TABLES: u8 = 53;

/// The most symbols one dictionary declares, or one segment refers to.
const MAX_SYMBOLS: u64 = 1 << 20;
/// The widest bitmap the decoder accepts.
const MAX_WIDTH: u64 = 1 << 22;

/// Per segment: its entry in the header, segment and page lists while they grow and are sorted.
const PARSER_BYTES_PER_SEGMENT: u64 = 640;
const PARSER_BYTES_PER_REFERENCE: u64 = 4;
/// Lists start with room for four entries, however few segments there are.
const PARSER_MINIMUM_SEGMENTS: u64 = 4;

/// Shared arithmetic contexts, integer decoders and the standard Huffman tables.
const DECODER_BASE_BYTES: u64 = 192 * 1024;
/// A decoded segment's entry in the dictionary lists.
const RETAINED_BYTES_PER_SEGMENT: u64 = 512;
/// The arithmetic contexts a symbol dictionary keeps for later ones.
const RETAINED_BYTES_PER_DICTIONARY: u64 = 80 * 1024;
/// A symbol's reference count and its place in the export list.
const RETAINED_BYTES_PER_SYMBOL: u64 = 48;
/// A symbol's entries in the reference, width and code tables of the segment being decoded.
const WORKING_BYTES_PER_SYMBOL: u64 = 320;
/// A custom Huffman table: at most four lines for each byte, two tree nodes for each line.
const TABLE_BYTES_PER_INPUT_BYTE: u64 = 1024;
const TABLE_BASE_BYTES: u64 = 20 * 1024;
/// The changing positions of two MMR lines while they grow.
const MMR_BYTES_PER_CHANGE: u64 = 24;

/// A pattern's place in its dictionary's list, reserved before the pattern is charged.
const WORKING_BYTES_PER_PATTERN: u64 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Jbig2MemoryPlan {
    /// Upper bound of the segment lists that the parser builds.
    pub(crate) parser_bytes: u64,
    /// Upper bound of what decoding the first page allocates beyond the charged bitmaps.
    pub(crate) uncharged_bytes: u64,
    /// How many separate budgets the decoder charges: one for the page, one for global segments.
    pub(crate) charged_budgets: u64,
}

impl Jbig2MemoryPlan {
    pub(crate) fn for_first_page(bytes: &[u8]) -> Self {
        let mut segments = 0u64;
        let mut references = 0u64;
        let mut first: Option<(u32, u32)> = None;
        let mut walk = Segments::new(bytes);
        for segment in walk.by_ref() {
            segments += 1;
            references += segment.references;
            // The decoder sorts by segment number, then takes pages in the order they appear. It drops
            // a last segment without its data.
            if segment.complete && segment.page != 0 && first.is_none_or(|(number, _)| segment.number < number) {
                first = Some((segment.number, segment.page));
            }
        }
        references += walk.cut_off_references();
        let first_page = first.map(|(_, page)| page);
        let decoded = || Segments::new(bytes).filter(|segment| segment.page == 0 || Some(segment.page) == first_page);

        let mut has_globals = false;
        let mut most_exported = 0;
        let mut largest_table = 0;
        for segment in decoded() {
            has_globals |= segment.page == 0;
            most_exported = most_exported.max(segment.symbol_counts().map_or(0, |(exported, _)| exported));
            largest_table = largest_table.max(segment.table_bytes());
        }

        let mut retained = 0u64;
        let mut working = 0u64;
        for segment in decoded() {
            let input_symbols = segment.references.saturating_mul(most_exported).min(MAX_SYMBOLS);
            let mut segment_working = segment.mmr_bytes() + segment.pattern_list_bytes();
            retained = retained
                .saturating_add(RETAINED_BYTES_PER_SEGMENT)
                .saturating_add(segment.table_bytes());
            if segment.kind == SYMBOL_DICTIONARY {
                // The input symbols are listed even when the dictionary itself cannot be read. ~keep
                let new = segment.symbol_counts().map_or(0, |(_, new)| new);
                let symbols = input_symbols + new;
                retained = retained
                    .saturating_add(RETAINED_BYTES_PER_DICTIONARY)
                    .saturating_add(symbols * RETAINED_BYTES_PER_SYMBOL);
                segment_working = segment_working.saturating_add(symbols * WORKING_BYTES_PER_SYMBOL);
            } else if segment.is_text_region() {
                segment_working = segment_working.saturating_add(input_symbols * WORKING_BYTES_PER_SYMBOL);
            }
            if segment.kind == SYMBOL_DICTIONARY || segment.is_text_region() {
                // Referred tables are copied for each reference.
                segment_working = segment_working.saturating_add(segment.references.saturating_mul(largest_table));
            }
            working = working.max(segment_working);
        }

        Self {
            parser_bytes: (segments + PARSER_MINIMUM_SEGMENTS)
                .saturating_mul(PARSER_BYTES_PER_SEGMENT)
                .saturating_add(references.saturating_mul(PARSER_BYTES_PER_REFERENCE)),
            uncharged_bytes: DECODER_BASE_BYTES.saturating_add(retained).saturating_add(working),
            charged_budgets: if has_globals { 2 } else { 1 },
        }
    }

    /// Bytes live beside the charged bitmaps while the page is decoded.
    pub(crate) fn fixed_bytes(self, encoded_bytes: u64) -> u64 {
        encoded_bytes
            .saturating_add(self.parser_bytes)
            .saturating_add(self.uncharged_bytes)
    }

    /// The limit for each charged budget that keeps the whole decode within `limit`, or `None`
    /// when the fixed bytes alone exceed it.
    pub(crate) fn budget_limit(self, encoded_bytes: u64, limit: u64) -> Option<u64> {
        Some(limit.checked_sub(self.fixed_bytes(encoded_bytes))? / self.charged_budgets)
    }
}

/// Bytes live while the packed page is expanded to one byte for each pixel.
pub(crate) fn expansion_bytes(width: u32, height: u32, encoded_bytes: u64) -> Option<u64> {
    let packed_row = u64::from(width).div_ceil(32) * 4;
    packed_row
        .checked_add(u64::from(width))?
        .checked_mul(u64::from(height))?
        .checked_add(encoded_bytes)
}

struct Segment<'a> {
    number: u32,
    kind: u8,
    page: u32,
    references: u64,
    /// Whether the file holds all of the data.
    complete: bool,
    data: &'a [u8],
}

impl Segment<'_> {
    fn u32_at(&self, at: usize) -> Option<u64> {
        let bytes = self.data.get(at..at + 4)?;
        Some(u64::from(u32::from_be_bytes(bytes.try_into().ok()?)))
    }

    fn is_text_region(&self) -> bool {
        matches!(self.kind, 4 | 6 | 7)
    }

    /// The exported and new symbols of a symbol dictionary the decoder accepts.
    fn symbol_counts(&self) -> Option<(u64, u64)> {
        if self.kind != SYMBOL_DICTIONARY {
            return None;
        }
        let flags = u16::from_be_bytes(self.data.get(..2)?.try_into().ok()?);
        let (huffman, refinement) = (flags & 0x0001 != 0, flags & 0x0002 != 0);
        let mut at = 2;
        if !huffman {
            at += if (flags >> 10) & 0x03 == 0 { 8 } else { 2 };
        }
        if refinement && flags & 0x1000 == 0 {
            at += 4;
        }
        let (exported, new) = (self.u32_at(at)?, self.u32_at(at + 4)?);
        (exported <= MAX_SYMBOLS && new <= MAX_SYMBOLS).then_some((exported, new))
    }

    fn table_bytes(&self) -> u64 {
        if self.kind != TABLES {
            return 0;
        }
        TABLE_BASE_BYTES + self.data.len() as u64 * TABLE_BYTES_PER_INPUT_BYTE
    }

    /// The list of a pattern dictionary. The patterns lie side by side in one bitmap, so there are
    /// at most as many as that bitmap is wide.
    fn pattern_list_bytes(&self) -> u64 {
        if self.kind != PATTERN_DICTIONARY {
            return 0;
        }
        self.u32_at(3)
            .map_or(0, |last| (last + 1).min(MAX_WIDTH) * WORKING_BYTES_PER_PATTERN)
    }

    /// The line buffers of an MMR-coded bitmap. A line has at most one change for each pixel, and
    /// each change takes at least one bit of input.
    fn mmr_bytes(&self) -> u64 {
        let flag = |at: usize| self.data.get(at).is_some_and(|flags| flags & 0x01 != 0);
        let width = match self.kind {
            36 | 38 | 39 if flag(17) => self.u32_at(0),
            20 | 22 | 23 if flag(17) => self.u32_at(18),
            PATTERN_DICTIONARY if flag(0) => self
                .u32_at(3)
                .zip(self.data.get(1))
                .map(|(last, width)| (last + 1) * u64::from(*width)),
            SYMBOL_DICTIONARY if flag(1) => Some(MAX_WIDTH),
            _ => return 0,
        };
        let changes = (self.data.len() as u64 * 8).min(width.unwrap_or(MAX_WIDTH).min(MAX_WIDTH) + 1);
        // Buffers start with room for four changes.
        (changes + 4) * MMR_BYTES_PER_CHANGE
    }
}

/// The segments of a JBIG2 file, in file order.
struct Segments<'a> {
    bytes: &'a [u8],
    header_at: usize,
    /// Where the next segment's data starts when all headers come first, else `None`.
    data_at: Option<usize>,
    done: bool,
}

struct Header {
    number: u32,
    kind: u8,
    page: u32,
    references: u64,
    data_length: u32,
    end: usize,
}

impl<'a> Segments<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        let flags = bytes.get(8).copied().unwrap_or(0);
        let header_at = if flags & UNKNOWN_PAGE_COUNT != 0 { 9 } else { 13 };
        let data_at = (flags & SEQUENTIAL == 0).then(|| {
            let mut at = header_at;
            while let Some(header) = read_header(bytes, at) {
                at = header.end;
                if header.kind == END_OF_FILE {
                    break;
                }
            }
            at
        });
        Self {
            bytes,
            header_at,
            data_at,
            done: false,
        }
    }

    /// The references of a header that is cut off after them, once the walk has stopped there. The
    /// parser lists them before it misses the rest of the header.
    fn cut_off_references(&self) -> u64 {
        if self.done {
            return 0;
        }
        read_references(self.bytes, self.header_at).map_or(0, |(references, _)| references)
    }
}

impl<'a> Iterator for Segments<'a> {
    type Item = Segment<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let header = read_header(self.bytes, self.header_at)?;
        let start = self.data_at.unwrap_or(header.end);
        let rest = self.bytes.get(start..).unwrap_or_default();
        let length = if header.data_length == UNKNOWN_LENGTH {
            unknown_length(rest)
        } else {
            usize::try_from(header.data_length).ok()
        };
        let data = length.and_then(|length| rest.get(..length));
        self.done = header.kind == END_OF_FILE;
        match (data, &mut self.data_at) {
            (Some(data), Some(data_at)) => {
                *data_at += data.len();
                self.header_at = header.end;
            }
            (Some(data), None) => self.header_at = header.end + data.len(),
            // The decoder read all headers before it missed this data. Nothing after it has data,
            // so the rest is not searched again for each header. ~keep
            (None, Some(data_at)) => {
                *data_at = self.bytes.len();
                self.header_at = header.end;
            }
            (None, None) => self.done = true,
        }
        Some(Segment {
            number: header.number,
            kind: header.kind,
            page: header.page,
            references: header.references,
            complete: data.is_some(),
            data: data.unwrap_or_default(),
        })
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let raw = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(raw.try_into().ok()?))
}

/// How many segments the header at `at` refers to, and where that list ends, if all of it is there.
fn read_references(bytes: &[u8], at: usize) -> Option<(u64, usize)> {
    let number = read_u32(bytes, at)?;
    let count = *bytes.get(at + 5)?;
    let mut end = at + 6;
    let references = match count >> 5 {
        5 | 6 => return None,
        7 => {
            let long = read_u32(bytes, at + 5)? & 0x1FFF_FFFF;
            end = end.checked_add(3 + (long as usize + 1).div_ceil(8))?;
            long
        }
        short => u32::from(short),
    };
    let number_size = match number {
        0..=256 => 1,
        257..=65_536 => 2,
        _ => 4,
    };
    end = end.checked_add((references as usize).checked_mul(number_size)?)?;
    (end <= bytes.len()).then_some((u64::from(references), end))
}

fn read_header(bytes: &[u8], at: usize) -> Option<Header> {
    let (references, mut end) = read_references(bytes, at)?;
    let number = read_u32(bytes, at)?;
    let flags = *bytes.get(at + 4)?;
    let page = if flags & 0x40 != 0 {
        let page = read_u32(bytes, end)?;
        end += 4;
        page
    } else {
        let page = *bytes.get(end)?;
        end += 1;
        u32::from(page)
    };
    let data_length = read_u32(bytes, end)?;
    Some(Header {
        number,
        kind: flags & 0x3F,
        page,
        references,
        data_length,
        end: end + 4,
    })
}

/// The length of a generic region that states none: it ends at a marker and a row count.
fn unknown_length(data: &[u8]) -> Option<usize> {
    let flags = *data.get(17)?;
    let mmr = flags & 0x01 != 0;
    let adaptive_pixels = match (mmr, (flags >> 1) & 0x03, flags & 0x10 != 0) {
        (true, _, _) => 0,
        (false, 0, false) => 8,
        (false, 0, true) => 24,
        (false, _, _) => 2,
    };
    let start = 18 + adaptive_pixels;
    let marker: [u8; 2] = if mmr { [0x00, 0x00] } else { [0xFF, 0xAC] };
    let found = data.get(start..)?.windows(6).position(|window| window[..2] == marker)?;
    Some(start + found + 6)
}
