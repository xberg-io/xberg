//! Paragraph properties (`PAPX`) for legacy `.doc`, limited to list and table
//! membership.
//!
//! [MS-DOC] stores paragraph formatting in `PAPX` grpprls held in 512-byte
//! `PapxFkp` pages, indexed by byte offset (`FC`) through the FIB's
//! `PlcfBtePapx`. This module reads whether a paragraph is bound to an
//! automatic list (`sprmPIlfo`) and at what depth (`sprmPIlvl`), whether it
//! sits in a table (`sprmPFInTable`) or ends a table row (`sprmPFTtp`), and
//! -- since #2857 -- the number Word paints for a bound paragraph: the list
//! identity (`ilfo` -> `LFO` -> `lsid`) and a counter walk over [MS-DOC]
//! "Determining Level Number of a Paragraph", which is what keeps a list's
//! sequence running across the headings between its paragraphs.

use std::io::{Read, Seek, SeekFrom};

use ahash::AHashMap;

use super::list_numbers::{DocListMembership, ListFormats, NumberingState};
use super::{DataStream, MAX_GROUP_BYTES};
use crate::error::{Result, XbergError};
use crate::extractors::security::{SecurityBudget, SecurityError};

/// `FibRgFcLcb97` pair holding `fcPlcfBtePapx`/`lcbPlcfBtePapx`.
const FIB_FC_LCB_IDX_PLCF_BTE_PAPX: usize = 13;

/// `FibRgFcLcb97` pair holding `fcStshf` -- the style sheet.
const FIB_FC_LCB_IDX_STSHF: usize = 1;

/// `STD.istdBase` value meaning "this style has no base style".
const ISTD_NO_BASE: u16 = 0x0FFF;

/// Built-in style identifiers 1..=9 are `heading 1`..`heading 9`; [MS-DOC]
/// reserves the low `sti` range for fixed built-in styles, so this mapping is
/// specified rather than conventional. ~keep
const STI_HEADING_MIN: u16 = 1;
const STI_HEADING_MAX: u16 = 9;

/// Bound on how far a style's base chain is followed. Chains are shallow in
/// practice; the bound exists so a malformed self- or cycle-referencing sheet
/// cannot spin. ~keep
const MAX_STYLE_BASE_DEPTH: usize = 8;

/// `sprmPIlfo` -- the 1-based list index binding a paragraph to a list. Zero
/// means the paragraph is not in a list. `spra` = 2, so a 2-byte operand.
const SPRM_P_ILFO: u16 = 0x460B;

/// `sprmPIlvl` -- the zero-based nesting depth within that list. `spra` = 1,
/// so a 1-byte operand.
const SPRM_P_ILVL: u16 = 0x260A;

/// `sprmPFInTable` -- the paragraph is in a table cell. `spra` = 1.
const SPRM_P_F_IN_TABLE: u16 = 0x2416;

/// `sprmPFTtp` -- the paragraph is the table terminating paragraph that ends
/// a row: it holds only the row's end mark. `spra` = 1.
const SPRM_P_F_TTP: u16 = 0x2417;

/// `sprmPHugePapx` -- offset of a PrcData record in the Data stream.
const SPRM_P_HUGE_PAPX: u16 = 0x6646;

/// `sprmPTableProps` -- offset of a PrcData record in the Data stream.
const SPRM_P_TABLE_PROPS: u16 = 0x646B;

/// `sprmPItap` -- the paragraph's table depth (1 = outermost table). `spra` = 3,
/// so a 4-byte operand.
const SPRM_P_ITAP: u16 = 0x6649;

/// `sprmPFInnerTableCell` -- the paragraph ends a cell of a table nested at
/// depth two or more. `spra` = 1.
const SPRM_P_F_INNER_TABLE_CELL: u16 = 0x244B;

/// `sprmPFInnerTtp` -- the paragraph ends a row of a table nested at depth two
/// or more. `spra` = 1.
const SPRM_P_F_INNER_TTP: u16 = 0x244C;

/// The deepest nesting Word writes ([MS-DOC] `sprmPItap` is at most 15).
pub(crate) const MAX_TABLE_DEPTH: u8 = 15;

/// `sprmTDefTable` and `sprmTDefTable10` -- a row's cell layout, the sprms
/// whose length takes two bytes. A row's terminating paragraph carries the
/// row's table sprms, so its PAPX has one.
const SPRM_T_DEF_TABLE: u16 = 0xD608;
const SPRM_T_DEF_TABLE_10: u16 = 0xD606;

/// `sprmPChgTabs` -- tab stops changed; a length of 255 starts its long form.
const SPRM_P_CHG_TABS: u16 = 0xC615;

/// Every `PapxFkp` is exactly one 512-byte page, and its entry count lives in
/// the final byte. ~keep
const FKP_PAGE_LEN: usize = 512;

/// `BxPap` is 13 bytes in the Word 97 FKP layout: a 1-byte word offset
/// followed by 12 reserved bytes. ~keep
const BX_PAP_LEN: usize = 13;

/// A paragraph's binding to an automatic list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ListBinding {
    /// 1-based index into the list-format overrides. A negated operand is stored
    /// here as the index it negates; zero, 2047 (`ilfoNil`) and 0xF801 mean "not
    /// in a list" and give `None` rather than a binding.
    pub ilfo: u16,
    /// Zero-based nesting depth. Absent `sprmPIlvl` means level 0.
    pub ilvl: u8,
}

/// Operand length in bytes for a sprm, from its `spra` field (bits 13-15).
///
/// `spra` 6 is variable-length, where the first operand byte is the count;
/// returning `None` lets the caller read it. Any other value is a malformed
/// sprm and stops the walk rather than guessing a stride.
fn sprm_operand_len(sprm: u16) -> Option<usize> {
    match sprm >> 13 {
        0 | 1 => Some(1),
        2 | 4 | 5 => Some(2),
        3 => Some(4),
        7 => Some(3),
        _ => None,
    }
}

// Shared with CHPX so operands containing opcode-like bytes remain opaque. ~keep
pub(super) fn sprm_operand_length(sprm: u16, operand: &[u8]) -> Option<usize> {
    match sprm {
        SPRM_T_DEF_TABLE | SPRM_T_DEF_TABLE_10 => {
            let bytes = operand.get(..2)?;
            Some(usize::from(u16::from_le_bytes([bytes[0], bytes[1]])) + 1)
        }
        SPRM_P_CHG_TABS if operand.first() == Some(&255) => {
            let deleted = usize::from(*operand.get(1)?);
            let added = usize::from(*operand.get(2 + 4 * deleted)?);
            Some(3 + 4 * deleted + 3 * added)
        }
        _ if sprm >> 13 == 6 => Some(usize::from(*operand.first()?) + 1),
        _ => sprm_operand_len(sprm),
    }
}

/// A paragraph's place in a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TableParagraph {
    /// The paragraph is the row's terminating paragraph (`sprmPFTtp`, or
    /// `sprmPFInnerTtp` in a nested table).
    pub row_end: bool,
    /// The paragraph ends a cell of a nested table (`sprmPFInnerTableCell`).
    /// Only set below depth one, where the cell mark is a paragraph mark.
    pub inner_cell_end: bool,
    /// Table depth (`sprmPItap`); 1 for an outermost table.
    pub depth: u8,
}

/// Scan a `grpprl` for the two sprms that describe list membership.
#[cfg(test)]
pub(super) fn list_binding_from_grpprl(grpprl: &[u8]) -> Option<ListBinding> {
    ParagraphProperties::parse(grpprl).list_binding()
}

/// Scan a `grpprl` for table membership; `None` when the paragraph is not in a
/// table.
#[cfg(test)]
fn table_paragraph_from_grpprl(grpprl: &[u8]) -> Option<TableParagraph> {
    ParagraphProperties::parse(grpprl).table_paragraph()
}

/// Extract one `BxPap` entry's `GrpPrlAndIstd`: the paragraph's style index
/// and the grpprl that overrides it.
///
/// `bOffset` is a *word* offset into the page; zero means the paragraph has no
/// `PAPX` at all. Measured across every `.doc` available, no paragraph is in
/// that state -- but it is returned as `None` rather than defaulted, so a
/// document that does have one is not silently attributed style 0. ~keep
fn style_and_grpprl_at(page: &[u8], b_offset: u8) -> Option<(u16, &[u8])> {
    if b_offset == 0 {
        return None;
    }
    let at = usize::from(b_offset) * 2;
    let cb = *page.get(at)?;
    let (start, len) = if cb != 0 {
        (at + 1, usize::from(cb) * 2 - 1)
    } else {
        let cb2 = *page.get(at + 1)?;
        (at + 2, usize::from(cb2) * 2)
    };
    let run = page.get(start..start + len)?;
    let istd = u16::from_le_bytes([*run.first()?, *run.get(1)?]);
    Some((istd, run.get(2..)?))
}

/// [MS-DOC] 2.6.2: an indirect GrpPrlAndIstd has style zero and a single sprmPHugePapx.
fn huge_papx_offset(istd: u16, grpprl: &[u8]) -> Option<u32> {
    if istd != 0 || grpprl.len() != 6 {
        return None;
    }
    leading_huge_papx(grpprl)
}

// In PrcData a leading sprmPHugePapx supersedes any following properties.
fn leading_huge_papx(grpprl: &[u8]) -> Option<u32> {
    let operand = grpprl.strip_prefix(&SPRM_P_HUGE_PAPX.to_le_bytes())?;
    Some(u32::from_le_bytes(*operand.first_chunk()?))
}

#[derive(Clone, Copy, Default)]
struct ListProperties {
    ilfo: Option<u16>,
    ilfo_seen: bool,
    ilvl: u8,
    ilvl_seen: bool,
}

impl ListProperties {
    fn binding(self) -> Option<ListBinding> {
        self.ilfo.map(|ilfo| ListBinding { ilfo, ilvl: self.ilvl })
    }
}

#[derive(Clone, Copy, Default)]
struct TableProperties {
    in_table: Option<bool>,
    row_end: Option<bool>,
    inner_row_end: Option<bool>,
    inner_cell_end: Option<bool>,
    itap: Option<u32>,
}

impl TableProperties {
    fn paragraph(self) -> Option<TableParagraph> {
        let row_end = self.row_end.unwrap_or(false) || self.inner_row_end.unwrap_or(false);
        // A row's terminating paragraph is in the table whether or not it also ~keep
        // says so. ~keep
        let depth = u8::try_from(self.itap.unwrap_or(0)).unwrap_or(u8::MAX);
        (self.in_table.unwrap_or(false) || row_end || self.inner_cell_end.unwrap_or(false) || depth > 0).then_some(
            TableParagraph {
                row_end,
                inner_cell_end: self.inner_cell_end.unwrap_or(false),
                depth: depth.max(1),
            },
        )
    }
}

#[derive(Clone, Copy, Default)]
struct ParagraphProperties {
    list: ListProperties,
    table: TableProperties,
}

#[derive(Clone, Copy)]
struct ParsedGrpprl {
    properties: ParagraphProperties,
    reference: Option<u32>,
}

impl ParagraphProperties {
    fn parse(grpprl: &[u8]) -> Self {
        Self::walk(grpprl, false).properties
    }

    /// A `GrpPrlAndIstd`: a sole `sprmPHugePapx` with style zero, or a
    /// `sprmPTableProps` in any position, refers to properties in the Data
    /// stream. Properties before a `sprmPTableProps` still apply; no later
    /// sprm in the array does. ~keep
    fn parse_inline(istd: u16, grpprl: &[u8]) -> ParsedGrpprl {
        if let Some(offset) = huge_papx_offset(istd, grpprl) {
            return ParsedGrpprl {
                properties: Self::default(),
                reference: Some(offset),
            };
        }
        Self::walk(grpprl, true)
    }

    /// A PrcData grpprl: a leading `sprmPHugePapx` or a `sprmPTableProps`
    /// anywhere in the array refers to more properties in the Data stream. ~keep
    fn parse_record(grpprl: &[u8]) -> ParsedGrpprl {
        if let Some(offset) = leading_huge_papx(grpprl) {
            return ParsedGrpprl {
                properties: Self::default(),
                reference: Some(offset),
            };
        }
        Self::walk(grpprl, true)
    }

    fn walk(grpprl: &[u8], follow_table_props: bool) -> ParsedGrpprl {
        let mut properties = Self::default();
        let mut pos = 0usize;
        while pos + 2 <= grpprl.len() {
            let sprm = u16::from_le_bytes([grpprl[pos], grpprl[pos + 1]]);
            pos += 2;
            let Some(len) = sprm_operand_length(sprm, &grpprl[pos..]) else {
                break;
            };
            let Some(operand) = grpprl.get(pos..pos + len) else {
                break;
            };
            pos += len;
            if follow_table_props && sprm == SPRM_P_TABLE_PROPS {
                if let Some(bytes) = operand.get(..4) {
                    return ParsedGrpprl {
                        properties,
                        reference: Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])),
                    };
                }
                break;
            }
            properties.apply_sprm(sprm, operand);
        }
        ParsedGrpprl {
            properties,
            reference: None,
        }
    }

    fn apply_sprm(&mut self, sprm: u16, operand: &[u8]) {
        match sprm {
            SPRM_P_ILFO if operand.len() >= 2 => {
                let raw = u16::from_le_bytes([operand[0], operand[1]]);
                // [MS-DOC] 2.6.2 sprmPIlfo, a signed value: 0 and 0xF801 are not in a
                // list; 0xF802-0xFFFF negate a 1-based LFO index, and the paragraph
                // is in that list but keeps its own indentation, which is not
                // extracted. LibreOffice and antiword bind no list there; wvWare
                // takes the absolute value. 0x07FF is `ilfoNil`. ~keep
                self.list.ilfo = match raw {
                    0 | 0x07FF => None,
                    0xF802..=0xFFFF => Some(raw.wrapping_neg()),
                    0x8000.. => None,
                    _ => Some(raw),
                };
                self.list.ilfo_seen = true;
            }
            SPRM_P_ILVL if !operand.is_empty() => {
                self.list.ilvl = operand[0];
                self.list.ilvl_seen = true;
            }
            SPRM_P_F_IN_TABLE => self.table.in_table = Some(operand.first().is_some_and(|&v| v != 0)),
            SPRM_P_F_TTP => self.table.row_end = Some(operand.first().is_some_and(|&v| v != 0)),
            SPRM_P_F_INNER_TTP => self.table.inner_row_end = Some(operand.first().is_some_and(|&v| v != 0)),
            SPRM_P_F_INNER_TABLE_CELL => {
                self.table.inner_cell_end = Some(operand.first().is_some_and(|&v| v != 0));
            }
            SPRM_P_ITAP => {
                if let Some(bytes) = operand.get(..4) {
                    self.table.itap = Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
            }
            _ => {}
        }
    }

    fn list_binding(&self) -> Option<ListBinding> {
        self.list.binding()
    }

    fn table_paragraph(&self) -> Option<TableParagraph> {
        self.table.paragraph()
    }

    fn overlay(mut self, later: Self) -> Self {
        if later.list.ilfo_seen {
            self.list.ilfo = later.list.ilfo;
            self.list.ilfo_seen = true;
        }
        if later.list.ilvl_seen {
            self.list.ilvl = later.list.ilvl;
            self.list.ilvl_seen = true;
        }
        if later.table.in_table.is_some() {
            self.table.in_table = later.table.in_table;
        }
        if later.table.row_end.is_some() {
            self.table.row_end = later.table.row_end;
        }
        if later.table.inner_row_end.is_some() {
            self.table.inner_row_end = later.table.inner_row_end;
        }
        if later.table.inner_cell_end.is_some() {
            self.table.inner_cell_end = later.table.inner_cell_end;
        }
        if later.table.itap.is_some() {
            self.table.itap = later.table.itap;
        }
        self
    }

    fn resolve(
        stream: &mut DataStream<'_>,
        mut offset: u32,
        resolved: &mut AHashMap<u32, Self>,
        budget: &mut SecurityBudget,
    ) -> Result<Self> {
        let mut chain = Vec::new();
        let mut properties = loop {
            budget
                .step()
                .map_err(|error| XbergError::validation(error.to_string()))?;
            if let Some(&cached) = resolved.get(&offset) {
                break cached;
            }
            let bytes = read_prc_data(stream, offset, budget)?;
            let parsed = Self::parse_record(&bytes);
            let Some(next) = parsed.reference else {
                resolved.insert(offset, parsed.properties);
                break parsed.properties;
            };
            // A cycle hits this empty result. A successful walk replaces it for every hop.
            resolved.insert(offset, Self::default());
            chain.push((offset, parsed.properties));
            offset = next;
        };
        for (offset, prefix) in chain.into_iter().rev() {
            properties = prefix.overlay(properties);
            resolved.insert(offset, properties);
        }
        Ok(properties)
    }
}

fn read_prc_data(stream: &mut DataStream<'_>, offset: u32, budget: &mut SecurityBudget) -> Result<Vec<u8>> {
    let validation = |error: SecurityError| XbergError::validation(error.to_string());
    let offset = u64::from(offset);
    let mut cb = [0; 2];
    if offset + 2 > stream.len() {
        return Ok(Vec::new());
    }
    budget.account_text(cb.len()).map_err(validation)?;
    if stream.seek(SeekFrom::Start(offset)).is_err() || stream.read_exact(&mut cb).is_err() {
        return Ok(Vec::new());
    }
    let len = i16::from_le_bytes(cb);
    if !(10..=MAX_GROUP_BYTES).contains(&len) || offset + 2 + len as u64 > stream.len() {
        return Ok(Vec::new());
    }
    let len = len as usize;
    budget.account_text(len).map_err(validation)?;
    let mut properties = vec![0; len];
    if stream.read_exact(&mut properties).is_err() {
        return Ok(Vec::new());
    }
    Ok(properties)
}

/// Read one `FibRgFcLcb97` pair, rejecting an absent or empty structure.
pub(super) fn read_fc_lcb(word_doc: &[u8], rg_fc_lcb_offset: usize, index: usize) -> Option<(usize, usize)> {
    let at = rg_fc_lcb_offset + index * 8;
    let bytes = word_doc.get(at..at + 8)?;
    let fc = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let lcb = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    (lcb > 0).then_some((fc, lcb))
}

/// The document's style sheet, reduced to the one question this module asks:
/// does a given `istd` denote a heading, and at what level.
///
/// Resolution follows `istdBase`, so a custom style derived from a built-in
/// heading resolves too. That case is real and not hypothetical -- a corpus
/// document carries `istd` 97 = `TOC Heading`, whose `sti` is 46 but whose
/// base is `heading 1`. Checking `sti` 1..=9 alone would miss it. ~keep
#[derive(Default)]
pub(super) struct StyleSheet {
    /// Indexed by `istd`; `None` for an absent or unparseable entry.
    styles: Vec<Option<StyleEntry>>,
}

#[derive(Clone, Copy)]
struct StyleEntry {
    sti: u16,
    istd_base: u16,
}

impl StyleSheet {
    fn build(word_doc: &[u8], table_stream: &[u8], rg_fc_lcb_offset: usize) -> Self {
        let mut sheet = Self::default();
        let Some((fc, lcb)) = read_fc_lcb(word_doc, rg_fc_lcb_offset, FIB_FC_LCB_IDX_STSHF) else {
            return sheet;
        };
        let Some(stsh) = table_stream.get(fc..fc + lcb) else {
            return sheet;
        };
        // STSH: cbStshi, then STSHI (whose first field is cstd), then one
        // LPStd per style -- a 16-bit length followed by that many bytes.
        let Some(cb_stshi) = stsh.get(..2) else {
            return sheet;
        };
        let cb_stshi = usize::from(u16::from_le_bytes([cb_stshi[0], cb_stshi[1]]));
        let Some(cstd) = stsh.get(2..4) else {
            return sheet;
        };
        let cstd = usize::from(u16::from_le_bytes([cstd[0], cstd[1]]));

        let mut pos = 2 + cb_stshi;
        for _ in 0..cstd {
            let Some(raw) = stsh.get(pos..pos + 2) else {
                break;
            };
            let cb_std = usize::from(u16::from_le_bytes([raw[0], raw[1]]));
            pos += 2;
            if cb_std == 0 {
                // An empty slot: the istd exists but names no style.
                sheet.styles.push(None);
                continue;
            }
            let Some(std) = stsh.get(pos..pos + cb_std) else {
                break;
            };
            pos += cb_std;
            // STDFBase's first two 16-bit words: sti in the low 12 bits of the
            // first, istdBase in the high 12 bits of the second.
            sheet.styles.push(match (std.get(..2), std.get(2..4)) {
                (Some(first), Some(second)) => Some(StyleEntry {
                    sti: u16::from_le_bytes([first[0], first[1]]) & 0x0FFF,
                    istd_base: (u16::from_le_bytes([second[0], second[1]]) >> 4) & 0x0FFF,
                }),
                _ => None,
            });
        }

        sheet
    }

    /// Heading level for a paragraph style, or `None` if it is not a heading.
    pub(super) fn heading_level(&self, istd: u16) -> Option<u8> {
        let mut current = istd;
        for _ in 0..MAX_STYLE_BASE_DEPTH {
            let entry = (*self.styles.get(usize::from(current))?)?;
            if (STI_HEADING_MIN..=STI_HEADING_MAX).contains(&entry.sti) {
                return u8::try_from(entry.sti).ok();
            }
            if entry.istd_base == ISTD_NO_BASE || entry.istd_base == current {
                return None;
            }
            current = entry.istd_base;
        }
        None
    }
}

/// List bindings for a document, keyed by the byte offset (`FC`) of each
/// paragraph mark.
#[derive(Default)]
pub(super) struct ParagraphListIndex {
    by_end_fc: AHashMap<u32, ListBinding>,
    /// Paragraph style index (`istd`), for every paragraph that carries a
    /// `PAPX` -- not only list-bound ones.
    style_by_end_fc: AHashMap<u32, u16>,
    style_runs: Vec<(u32, u32, u16)>,
    /// FKP runs whose paragraphs sit in a table, as `(first FC, FC one past
    /// the run, membership)`, sorted by their end. Looked up by range rather
    /// than by the run's end: one run covers every consecutive paragraph that
    /// shares a `PAPX`, and the cells of a row usually do. ~keep
    table_runs: Vec<(u32, u32, TableParagraph)>,
}

impl ParagraphListIndex {
    /// Build the index from the `PlcfBtePapx` plex and the FKP pages it names.
    ///
    /// Returns an empty index rather than an error whenever the structures are
    /// absent or malformed: list membership is additive, and a document whose
    /// paragraph properties cannot be read must still yield its text.
    /// Exhausting the shared parse budget is a hard error.
    pub(super) fn build(
        word_doc: &[u8],
        table_stream: &[u8],
        rg_fc_lcb_offset: usize,
        mut data: Option<DataStream<'_>>,
        budget: &mut SecurityBudget,
    ) -> Result<Self> {
        let mut index = Self::default();

        let Some((fc, lcb)) = read_fc_lcb(word_doc, rg_fc_lcb_offset, FIB_FC_LCB_IDX_PLCF_BTE_PAPX) else {
            return Ok(index);
        };
        if lcb < 4 {
            return Ok(index);
        }
        let Some(plex) = table_stream.get(fc..fc + lcb) else {
            return Ok(index);
        };

        // PlcfBtePapx: (n+1) FCs then n 4-byte page numbers, whose low 22 bits
        // are the FKP page index. ~keep
        let n = (lcb - 4) / 8;
        // Pages can share offsets. Cache the decoded properties, including failed reads.
        let mut resolved = AHashMap::new();
        for i in 0..n {
            let pn_at = (n + 1) * 4 + i * 4;
            let Some(raw) = plex.get(pn_at..pn_at + 4) else {
                break;
            };
            let pn = (u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) & 0x003F_FFFF) as usize;
            index.absorb_fkp_page(word_doc, pn, data.as_mut(), &mut resolved, budget)?;
        }
        index.table_runs.sort_unstable_by_key(|&(_, end, _)| end);
        index.style_runs.sort_unstable_by_key(|&(_, end, _)| end);

        Ok(index)
    }

    fn absorb_fkp_page(
        &mut self,
        word_doc: &[u8],
        pn: usize,
        mut data: Option<&mut DataStream<'_>>,
        resolved: &mut AHashMap<u32, ParagraphProperties>,
        budget: &mut SecurityBudget,
    ) -> Result<()> {
        let Some(page) = word_doc.get(pn * FKP_PAGE_LEN..(pn + 1) * FKP_PAGE_LEN) else {
            return Ok(());
        };
        let crun = usize::from(page[FKP_PAGE_LEN - 1]);
        if crun == 0 {
            return Ok(());
        }
        // rgfc holds crun+1 FCs, then rgbx holds crun BxPap entries.
        let rgbx_at = (crun + 1) * 4;
        if rgbx_at + crun * BX_PAP_LEN > FKP_PAGE_LEN - 1 {
            return Ok(());
        }

        for i in 0..crun {
            let start_fc_at = i * 4;
            let end_fc_at = (i + 1) * 4;
            let (Some(start), Some(raw)) = (page.get(start_fc_at..end_fc_at), page.get(end_fc_at..end_fc_at + 4))
            else {
                break;
            };
            let start_fc = u32::from_le_bytes([start[0], start[1], start[2], start[3]]);
            let end_fc = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);

            let b_offset = page[rgbx_at + i * BX_PAP_LEN];
            let Some((istd, grpprl)) = style_and_grpprl_at(page, b_offset) else {
                continue;
            };
            // The FKP's rgfc entry i+1 is the FC one past the paragraph's last
            // character, i.e. just past its paragraph mark.
            self.style_by_end_fc.insert(end_fc, istd);
            if start_fc < end_fc {
                self.style_runs.push((start_fc, end_fc, istd));
            }
            let properties = match data.as_deref_mut() {
                Some(stream) => {
                    let parsed = ParagraphProperties::parse_inline(istd, grpprl);
                    if let Some(offset) = parsed.reference {
                        let referenced = ParagraphProperties::resolve(stream, offset, resolved, budget)?;
                        parsed.properties.overlay(referenced)
                    } else {
                        parsed.properties
                    }
                }
                None => ParagraphProperties::parse(grpprl),
            };
            if let Some(binding) = properties.list_binding() {
                self.by_end_fc.insert(end_fc, binding);
            }
            if let Some(table) = properties.table_paragraph()
                && start_fc < end_fc
            {
                self.table_runs.push((start_fc, end_fc, table));
            }
        }
        Ok(())
    }

    /// Table membership of the paragraph whose mark ends at `end_fc`: the run
    /// that holds the mark's last byte.
    fn table_for_paragraph_end(&self, end_fc: u32) -> Option<TableParagraph> {
        let at = self.table_runs.partition_point(|&(_, end, _)| end < end_fc);
        let &(start, _, table) = self.table_runs.get(at)?;
        (start < end_fc).then_some(table)
    }

    pub(super) fn style_for_character_end(&self, end_fc: u32) -> u16 {
        let at = self.style_runs.partition_point(|&(_, end, _)| end < end_fc);
        self.style_runs
            .get(at)
            .filter(|&&(start, _, _)| start < end_fc)
            .map_or(0, |&(_, _, style)| style)
    }

    /// Look up the binding for a paragraph whose mark ends at `end_fc`.
    pub(super) fn binding_for_paragraph_end(&self, end_fc: u32) -> Option<ListBinding> {
        self.by_end_fc.get(&end_fc).copied()
    }

    /// Look up the style index for a paragraph whose mark ends at `end_fc`.
    fn style_for_paragraph_end(&self, end_fc: u32) -> Option<u16> {
        self.style_by_end_fc.get(&end_fc).copied()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.by_end_fc.len()
    }
}

/// The two list structures a paragraph needs: which paragraphs are bound to a
/// list, and whether each level paints numbers or bullets. Bundled so the
/// piece-table walk does not thread two references through every frame.
pub(super) struct ListTables {
    pub index: ParagraphListIndex,
    pub formats: ListFormats,
    pub styles: StyleSheet,
}

impl ListTables {
    pub(super) fn build(
        word_doc: &[u8],
        table_stream: &[u8],
        rg_fc_lcb_offset: usize,
        data: Option<DataStream<'_>>,
        budget: &mut SecurityBudget,
    ) -> Result<Self> {
        Ok(Self {
            index: ParagraphListIndex::build(word_doc, table_stream, rg_fc_lcb_offset, data, budget)?,
            formats: ListFormats::build(table_stream, word_doc, rg_fc_lcb_offset),
            styles: StyleSheet::build(word_doc, table_stream, rg_fc_lcb_offset),
        })
    }

    /// Declared heading level for the paragraph whose mark ends at `end_fc`.
    pub(super) fn heading_level_for_paragraph_end(&self, end_fc: u32) -> Option<u8> {
        self.styles.heading_level(self.index.style_for_paragraph_end(end_fc)?)
    }

    /// Table membership for the paragraph whose mark ends at `end_fc`.
    pub(super) fn table_for_paragraph_end(&self, end_fc: u32) -> Option<TableParagraph> {
        self.index.table_for_paragraph_end(end_fc)
    }

    /// Whether the paragraph whose mark ends at `end_fc` carries a list
    /// binding, whether or not the list tables resolve it -- the question the
    /// picture-location heuristics ask (#1550), where the numbering asks the
    /// resolved one.
    pub(super) fn is_list_bound_paragraph_end(&self, end_fc: u32) -> bool {
        self.index.binding_for_paragraph_end(end_fc).is_some()
    }

    /// Membership and the number Word paints for the paragraph whose mark
    /// ends at `end_fc`, advancing `state`'s counters; see
    /// [`ListFormats::membership_for`](super::list_numbers::ListFormats).
    pub(super) fn membership_for_paragraph_end(
        &self,
        end_fc: u32,
        state: &mut NumberingState,
    ) -> Option<DocListMembership> {
        self.index
            .binding_for_paragraph_end(end_fc)
            .and_then(|binding| self.formats.membership_for(binding, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprm_operand_len_covers_every_documented_spra() {
        assert_eq!(sprm_operand_len(SPRM_P_ILVL), Some(1), "sprmPIlvl is spra 1");
        assert_eq!(sprm_operand_len(SPRM_P_ILFO), Some(2), "sprmPIlfo is spra 2");
        assert_eq!(sprm_operand_len(0x6000), Some(4), "spra 3 is a 4-byte operand");
        assert_eq!(sprm_operand_len(0xE000), Some(3), "spra 7 is a 3-byte operand");
        assert_eq!(sprm_operand_len(0xC000), None, "spra 6 is variable-length");
    }

    #[test]
    fn table_membership_is_read_from_in_table_and_ttp() {
        assert_eq!(table_paragraph_from_grpprl(&[0x03, 0x24, 0x01]), None, "sprmPJc alone");
        assert_eq!(
            table_paragraph_from_grpprl(&[0x16, 0x24, 0x01]),
            Some(TableParagraph {
                row_end: false,
                inner_cell_end: false,
                depth: 1
            })
        );
        assert_eq!(
            table_paragraph_from_grpprl(&[0x16, 0x24, 0x01, 0x17, 0x24, 0x01]),
            Some(TableParagraph {
                row_end: true,
                inner_cell_end: false,
                depth: 1
            })
        );
        assert_eq!(table_paragraph_from_grpprl(&[0x16, 0x24, 0x00]), None, "fInTable off");
    }

    #[test]
    fn nested_table_depth_and_inner_marks_are_read() {
        // sprmPItap = 2, sprmPFInnerTableCell on, no fInTable: still a table paragraph.
        assert_eq!(
            table_paragraph_from_grpprl(&[0x49, 0x66, 2, 0, 0, 0, 0x4B, 0x24, 1]),
            Some(TableParagraph {
                row_end: false,
                inner_cell_end: true,
                depth: 2
            })
        );
        // sprmPFInnerTtp ends a nested row.
        assert_eq!(
            table_paragraph_from_grpprl(&[0x49, 0x66, 3, 0, 0, 0, 0x4C, 0x24, 1]),
            Some(TableParagraph {
                row_end: true,
                inner_cell_end: false,
                depth: 3
            })
        );
        assert_eq!(table_paragraph_from_grpprl(&[0x49, 0x66, 0, 0, 0, 0]), None, "itap 0");
    }

    #[test]
    fn table_membership_is_read_after_a_table_definition() {
        // sprmTDefTable first, as long as a row of 12 cells makes it: its ~keep
        // 2-byte length (the operand's size minus one) must be read as such ~keep
        // for the flags after it to be found. ~keep
        let mut grpprl = vec![0x08, 0xD6, 0x01, 0x01];
        grpprl.extend_from_slice(&[0; 256]);
        grpprl.extend_from_slice(&[0x16, 0x24, 0x01, 0x17, 0x24, 0x01]);
        assert_eq!(
            table_paragraph_from_grpprl(&grpprl),
            Some(TableParagraph {
                row_end: true,
                inner_cell_end: false,
                depth: 1
            })
        );

        // sprmPChgTabs in its long form: one tab deleted, two added. ~keep
        let mut grpprl = vec![0x15, 0xC6, 255, 1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        grpprl.extend_from_slice(&[0x16, 0x24, 0x01]);
        assert_eq!(
            table_paragraph_from_grpprl(&grpprl),
            Some(TableParagraph {
                row_end: false,
                inner_cell_end: false,
                depth: 1
            })
        );
    }

    #[test]
    fn table_runs_are_looked_up_by_the_range_that_holds_the_mark() {
        let index = ParagraphListIndex {
            table_runs: vec![
                (
                    100,
                    120,
                    TableParagraph {
                        row_end: false,
                        inner_cell_end: false,
                        depth: 1,
                    },
                ),
                (
                    120,
                    122,
                    TableParagraph {
                        row_end: true,
                        inner_cell_end: false,
                        depth: 1,
                    },
                ),
            ],
            ..Default::default()
        };
        assert_eq!(
            index.table_for_paragraph_end(106),
            Some(TableParagraph {
                row_end: false,
                inner_cell_end: false,
                depth: 1
            }),
            "inside a run"
        );
        assert_eq!(
            index.table_for_paragraph_end(120),
            Some(TableParagraph {
                row_end: false,
                inner_cell_end: false,
                depth: 1
            }),
            "a run's last byte"
        );
        assert_eq!(
            index.table_for_paragraph_end(122),
            Some(TableParagraph {
                row_end: true,
                inner_cell_end: false,
                depth: 1
            })
        );
        assert_eq!(index.table_for_paragraph_end(100), None, "before the first run");
        assert_eq!(index.table_for_paragraph_end(130), None, "after the last run");
    }

    #[test]
    fn grpprl_without_ilfo_is_not_a_list_paragraph() {
        // sprmPJc (0x2403), spra 1: a paragraph property that is not a list binding.
        let grpprl = [0x03, 0x24, 0x01];
        assert_eq!(list_binding_from_grpprl(&grpprl), None);
    }

    #[test]
    fn ilfo_zero_means_not_in_a_list_rather_than_list_zero() {
        let mut grpprl = vec![0x0B, 0x46];
        grpprl.extend_from_slice(&0u16.to_le_bytes());
        assert_eq!(
            list_binding_from_grpprl(&grpprl),
            None,
            "ilfo == 0 is Word's encoding for 'no list', not a binding to list 0"
        );
    }

    #[test]
    fn special_ilfo_values_mean_not_in_a_list() {
        // 2047 is `ilfoNil` and 0xF801 its negation; 0x8000 and 0xF800 are outside every
        // range [MS-DOC] 2.6.2 defines.
        for raw in [2047u16, 0xF801, 0x8000, 0xF800] {
            let mut grpprl = vec![0x0B, 0x46];
            grpprl.extend_from_slice(&raw.to_le_bytes());
            assert_eq!(list_binding_from_grpprl(&grpprl), None, "ilfo {raw} binds no list");
        }
    }

    #[test]
    fn a_negated_ilfo_binds_the_list_it_negates() {
        for (raw, ilfo) in [(0xFFFFu16, 1u16), (0xFFFD, 3), (0xF802, 2046)] {
            let mut grpprl = vec![0x0A, 0x26, 0x02]; // sprmPIlvl = 2
            grpprl.extend_from_slice(&[0x0B, 0x46]); // sprmPIlfo
            grpprl.extend_from_slice(&raw.to_le_bytes());
            assert_eq!(
                list_binding_from_grpprl(&grpprl),
                Some(ListBinding { ilfo, ilvl: 2 }),
                "ilfo {raw:#06x}"
            );
        }
    }

    #[test]
    fn ilfo_and_ilvl_are_read_together() {
        let mut grpprl = vec![0x0A, 0x26, 0x02]; // sprmPIlvl = 2
        grpprl.extend_from_slice(&[0x0B, 0x46]); // sprmPIlfo
        grpprl.extend_from_slice(&9u16.to_le_bytes());
        assert_eq!(
            list_binding_from_grpprl(&grpprl),
            Some(ListBinding { ilfo: 9, ilvl: 2 })
        );
    }

    #[test]
    fn ilvl_defaults_to_zero_when_only_ilfo_is_present() {
        let mut grpprl = vec![0x0B, 0x46];
        grpprl.extend_from_slice(&3u16.to_le_bytes());
        assert_eq!(
            list_binding_from_grpprl(&grpprl),
            Some(ListBinding { ilfo: 3, ilvl: 0 })
        );
    }

    #[test]
    fn an_unknown_sprm_is_skipped_by_its_spra_stride_not_by_guessing() {
        // A 4-byte-operand sprm (spra 3) ahead of the binding: reading its
        // length wrong would desynchronize the walk and lose the ilfo behind it.
        let mut grpprl = vec![0x00, 0x60, 0xDE, 0xAD, 0xBE, 0xEF];
        grpprl.extend_from_slice(&[0x0B, 0x46]);
        grpprl.extend_from_slice(&7u16.to_le_bytes());
        assert_eq!(
            list_binding_from_grpprl(&grpprl),
            Some(ListBinding { ilfo: 7, ilvl: 0 }),
            "a preceding 4-byte sprm must be stepped over exactly"
        );
    }

    #[test]
    fn a_truncated_operand_stops_the_walk_instead_of_reading_past_the_end() {
        let grpprl = [0x0B, 0x46, 0x01]; // sprmPIlfo declaring 2 bytes, only 1 present
        assert_eq!(list_binding_from_grpprl(&grpprl), None);
    }

    #[test]
    fn huge_papx_requires_style_zero() {
        assert_eq!(huge_papx_offset(1, &[0x46, 0x66, 3, 0, 0, 0]), None);
    }

    #[test]
    fn huge_papx_requires_the_right_opcode() {
        // sprmPItap has the same operand width.
        assert_eq!(huge_papx_offset(0, &[0x49, 0x66, 3, 0, 0, 0]), None);
        assert_eq!(huge_papx_offset(0, &[0x6b, 0x64, 3, 0, 0, 0]), None);
    }

    #[test]
    fn table_props_applies_prefix_and_ignores_the_rest_of_the_array() {
        let mut grpprl = vec![0x16, 0x24, 0x01]; // sprmPFInTable
        grpprl.extend_from_slice(&[0x6b, 0x64, 3, 0, 0, 0]); // sprmPTableProps -> 3 ~keep
        grpprl.extend_from_slice(&[0x17, 0x24, 0x01]); // sprmPFTtp after the reference ~keep
        let parsed = ParagraphProperties::parse_inline(1, &grpprl);
        assert_eq!(parsed.reference, Some(3));
        assert_eq!(parsed.properties.table.in_table, Some(true));
        assert_eq!(
            parsed.properties.table.row_end, None,
            "sprms after sprmPTableProps are ignored"
        );
    }

    #[test]
    fn record_with_leading_huge_papx_ignores_later_properties() {
        let grpprl = [0x46, 0x66, 3, 0, 0, 0, 0x16, 0x24, 0x01];
        let parsed = ParagraphProperties::parse_record(&grpprl);
        assert_eq!(parsed.reference, Some(3));
        assert_eq!(parsed.properties.table.in_table, None);
    }

    #[test]
    fn inline_huge_papx_must_be_the_only_property() {
        let mixed = [0x46, 0x66, 3, 0, 0, 0, 0x17, 0x24, 1];
        assert_eq!(huge_papx_offset(0, &mixed), None);
        assert_eq!(leading_huge_papx(&mixed), Some(3));
        assert_eq!(leading_huge_papx(&[0x17, 0x24, 1, 0x46, 0x66, 3, 0, 0, 0]), None);
    }

    #[test]
    fn a_zero_boffset_paragraph_has_no_papx() {
        let page = vec![0u8; FKP_PAGE_LEN];
        assert!(
            style_and_grpprl_at(&page, 0).is_none(),
            "bOffset 0 means the paragraph has no PAPX at all"
        );
    }

    fn sheet(entries: &[(u16, u16)]) -> StyleSheet {
        StyleSheet {
            styles: entries
                .iter()
                .map(|&(sti, istd_base)| Some(StyleEntry { sti, istd_base }))
                .collect(),
        }
    }

    #[test]
    fn a_built_in_heading_style_resolves_to_its_level() {
        let styles = sheet(&[(0, ISTD_NO_BASE), (1, ISTD_NO_BASE), (3, ISTD_NO_BASE)]);
        assert_eq!(styles.heading_level(1), Some(1));
        assert_eq!(styles.heading_level(2), Some(3), "istd 2 carries sti 3 here");
        assert_eq!(styles.heading_level(0), None, "sti 0 is Normal");
    }

    /// A custom style derived from a heading is still a heading. `TOC Heading`
    /// in a corpus document is exactly this shape -- `sti` 46, base `heading
    /// 1` -- so checking `sti` 1..=9 alone would miss it. No corpus document
    /// *applies* such a style, which is why this case is synthesized rather
    /// than asserted against a fixture. ~keep
    #[test]
    fn a_custom_style_based_on_a_heading_resolves_through_its_base() {
        let styles = sheet(&[(0, ISTD_NO_BASE), (1, ISTD_NO_BASE), (46, 1)]);
        assert_eq!(styles.heading_level(2), Some(1), "sti 46 based on heading 1");
    }

    #[test]
    fn a_base_chain_that_cycles_terminates_instead_of_spinning() {
        // Two styles naming each other as base, and one naming itself.
        let styles = sheet(&[(40, 1), (41, 0), (42, 2)]);
        assert_eq!(styles.heading_level(0), None);
        assert_eq!(styles.heading_level(2), None, "self-referencing base must terminate");
    }

    #[test]
    fn an_istd_past_the_end_of_the_sheet_is_not_a_heading() {
        let styles = sheet(&[(1, ISTD_NO_BASE)]);
        assert_eq!(
            styles.heading_level(99),
            None,
            "out-of-range istd must not panic or match"
        );
    }

    #[test]
    fn build_returns_an_empty_index_rather_than_failing_on_a_missing_plex() {
        let index = ParagraphListIndex::build(&[], &[], 0, None, &mut SecurityBudget::with_defaults()).expect("index");
        assert_eq!(index.len(), 0, "text extraction must survive unreadable properties");
    }

    /// Reads a real document rather than a synthesized FKP. Both matter: the
    /// synthetic cases above pin the sprm decoding, but #1551 is the standing
    /// proof that a suite built only from this module's own assumptions will
    /// agree with them even when they are wrong about the format.
    ///
    /// `unit_test_lists.doc` has been in the corpus exercising nothing --
    /// until `fcClx` was fixed the extractor could not see a list at all.
    /// The expected counts were derived by an independent parser written
    /// against [MS-DOC], not by recording what this code produces. ~keep
    #[test]
    fn real_corpus_document_yields_its_known_list_paragraph_count() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/doc/unit_test_lists.doc");
        assert!(
            path.exists(),
            "corpus fixture missing at {}; fetch test_documents rather than skipping -- \
             a skipped test and a passing test are indistinguishable in a summary",
            path.display()
        );

        let content = std::fs::read(&path).expect("read corpus fixture");
        let mut comp = cfb::CompoundFile::open(std::io::Cursor::new(content.as_slice())).expect("open OLE");
        let word_doc = read_test_stream(&mut comp, "/WordDocument");
        let flags_a = u16::from_le_bytes([word_doc[0x0A], word_doc[0x0B]]);
        let table_name = if (flags_a & 0x0200) != 0 { "/1Table" } else { "/0Table" };
        let table_stream = read_test_stream(&mut comp, table_name);

        let csw = usize::from(u16::from_le_bytes([word_doc[32], word_doc[33]]));
        let cslw_offset = 34 + csw * 2;
        let cslw = usize::from(u16::from_le_bytes([word_doc[cslw_offset], word_doc[cslw_offset + 1]]));
        let rg_fc_lcb_offset = cslw_offset + 2 + cslw * 4 + 2;

        let index = ParagraphListIndex::build(
            &word_doc,
            &table_stream,
            rg_fc_lcb_offset,
            None,
            &mut SecurityBudget::with_defaults(),
        )
        .expect("index");

        assert_eq!(
            index.len(),
            25,
            "expected 25 list-bound paragraphs in unit_test_lists.doc (ilfo 1 at ilvl 0/1/2 \
             and ilfo 2 at ilvl 0); got {}",
            index.len()
        );
    }

    fn read_test_stream(comp: &mut cfb::CompoundFile<std::io::Cursor<&[u8]>>, name: &str) -> Vec<u8> {
        use std::io::Read;
        let mut stream = comp.open_stream(name).expect("open stream");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).expect("read stream");
        buf
    }
}
