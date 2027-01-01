//! Inline DOCX XML parser.
//!
//! Vendored and adapted from [docx-lite](https://github.com/v-lawyer/docx-lite) v0.2.0
//! (MIT OR Apache-2.0, V-Lawyer Team). See ATTRIBUTIONS.md for details.
//!
//! Changes from upstream:
//! - `Paragraph::to_text()` joins runs with `" "` instead of `""` (fixes #359)
//! - Adapted to use xberg's existing `quick-xml` and `zip` versions
//! - Removed file-path based APIs (we only need bytes/reader)
//! - Added markdown rendering and formatting support (fixes #376)

use super::style_toggles::Strike;
use crate::error::XbergError;
use crate::extraction::field_code::hyperlink_field_target;
use crate::extraction::math_symbols::needs_space_after_latex;
use crate::extraction::ooxml::rels::{Relationships, parse_relationships};
use crate::extraction::package::Package;
use crate::security::{SecurityBudget, SecurityError, SecurityLimits};
use ahash::AHashMap;
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read, Seek};
use std::ops::Range;

use crate::types::TextAnnotation;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

/// Byte range of one equation in rendered Markdown, `$` delimiters included, and whether it is
/// display math.
pub(crate) type MathSpan = (Range<usize>, bool);

/// A table cell's Markdown text, its equations and its script annotations.
pub(crate) type CellMarkdown = (String, Vec<MathSpan>, Vec<TextAnnotation>);

/// Tracks document element ordering (paragraphs, tables, and drawings interleaved).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum DocumentElement {
    Paragraph(usize),
    Table(usize),
    Drawing(usize),
    PageBreak,
}

#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub(crate) struct Document {
    pub paragraphs: Vec<Paragraph>,
    pub note_refs_by_paragraph: AHashMap<usize, Vec<NoteRef>>,
    /// The note references of each top-level table, in reading order, by index into `tables`.
    pub(crate) note_refs_by_table: AHashMap<usize, Vec<NoteRef>>,
    pub(crate) note_numbers: NoteNumbers,
    pub tables: Vec<Table>,
    pub headers: Vec<HeaderFooter>,
    pub footers: Vec<HeaderFooter>,
    /// The relationship id of each entry of `headers`, which `w:headerReference` names it by.
    pub(crate) header_rel_ids: Vec<String>,
    /// The relationship id of each entry of `footers`.
    pub(crate) footer_rel_ids: Vec<String>,
    /// `w:evenAndOddHeaders` in `word/settings.xml`: even pages use the even-page header and footer.
    pub(crate) even_and_odd_headers: bool,
    pub footnotes: Vec<Note>,
    pub endnotes: Vec<Note>,
    pub numbering_defs: AHashMap<(i64, i64), ListType>,
    /// The level definitions each list paints its labels from.
    pub(crate) numbering_levels: NumberingLevels,
    /// The label Word paints before each numbered body paragraph, such as `3.`, `(b)` or `Q4.`,
    /// by index into `paragraphs`.
    ///
    /// Kept here rather than on [`Paragraph`]: that struct is public and exhaustive, so a new
    /// field would break every caller that builds one field by field.
    pub(crate) list_labels: AHashMap<usize, String>,
    /// Document elements in their original order.
    pub elements: Vec<DocumentElement>,
    /// Parsed style catalog from `word/styles.xml`, if available.
    pub style_catalog: Option<super::styles::StyleCatalog>,
    /// Section properties parsed from `w:sectPr` elements.
    pub sections: Vec<super::section::SectionProperties>,
    /// Drawing objects parsed from `w:drawing` elements.
    pub drawings: Vec<super::drawing::Drawing>,
    /// Image relationships (rId → target path) for image extraction.
    pub image_relationships: AHashMap<String, String>,
    /// Images that headers, footers and notes hold, in that order. Their relationship ids are
    /// those of the part, so they are resolved while the part is parsed.
    pub(crate) part_images: Vec<PartImage>,
    /// Track-changes revisions captured from `w:ins`, `w:del`, and `w:rPrChange` elements.
    pub revisions: Vec<crate::types::revisions::DocumentRevision>,
    /// Comments parsed from `word/comments.xml`, joined to the body via
    /// `w:commentRangeStart`/`w:commentRangeEnd` and `w:commentReference` (#82).
    pub comments: Vec<Comment>,
    /// Non-fatal degradation warnings accumulated while parsing (#171).
    pub warnings: Vec<crate::types::ProcessingWarning>,
}

/// A DOCX paragraph containing formatted text runs.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Paragraph {
    /// Formatted text runs that make up this paragraph.
    pub runs: Vec<Run>,
    /// Style ID applied to this paragraph (e.g. `"Heading1"`, `"Normal"`).
    pub style: Option<String>,
    /// Numbering definition ID for bulleted or numbered lists.
    pub numbering_id: Option<i64>,
    /// Indentation level within the numbering definition (0-based).
    pub numbering_level: Option<i64>,
    /// Bookmark names (`w:bookmarkStart/@w:name`) that start inside this paragraph.
    ///
    /// A generated table of contents links each entry to the `_Toc…` bookmark Word
    /// writes into the heading paragraph, so these are the link targets internal
    /// `w:hyperlink w:anchor` references resolve against. Word's `_GoBack` bookmark
    /// is filtered out — it records the last edit position, not a link target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bookmarks: Vec<String>,
    /// True when this paragraph is part of a table of contents.
    ///
    /// Set by either of the two markers Word emits: a `w:sdt` whose
    /// `w:sdtPr/w:docPartObj/w:docPartGallery` is `Table of Contents`, or a `TOC`
    /// field code.
    #[serde(default)]
    pub in_table_of_contents: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NoteRef {
    pub(crate) id: String,
    pub(crate) note_type: NoteType,
}

/// The number each referenced note carries in the output, in order of first reference.
///
/// Word numbers footnotes and endnotes separately and starts a LibreOffice document at
/// `w:id="2"`, so a source id can neither be told apart across the two kinds nor be matched
/// to the number the renderers give the note. The `[^n]` literal in the parser's own text and
/// the definitions written under it use this numbering, which is the renderers' own: one
/// sequence for footnotes and endnotes, in the order the references appear. ~keep
#[derive(Debug, Clone, Default)]
pub(crate) struct NoteNumbers {
    by_note: AHashMap<(NoteType, String), u32>,
}

impl NoteNumbers {
    /// The number of this note, assigning the next one on its first reference.
    fn number(&mut self, note_type: NoteType, id: &str) -> u32 {
        let next = self.by_note.len() as u32 + 1;
        *self.by_note.entry((note_type, id.to_string())).or_insert(next)
    }

    /// The numbers of every note that has a definition to write, referenced or not.
    /// Definitions nothing references follow the referenced ones, footnotes before endnotes.
    fn with_unreferenced<'a>(&self, notes: impl IntoIterator<Item = &'a Note>) -> Self {
        let mut numbers = self.clone();
        for note in notes {
            let text = note
                .paragraphs
                .iter()
                .map(|p| p.runs_to_markdown())
                .collect::<Vec<_>>()
                .join(" ");
            if !text.is_empty() {
                numbers.number(note.note_type, &note.id);
            }
        }
        numbers
    }

    /// The label a definition is written under: its number, or its source id when no
    /// reference gave it one.
    fn label(&self, note: &Note) -> String {
        self.by_note
            .get(&(note.note_type, note.id.clone()))
            .map_or_else(|| note.id.clone(), |number| number.to_string())
    }
}

/// A formatted text run within a DOCX paragraph.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Run {
    /// Plain text content of this run.
    pub text: String,
    /// Bold formatting flag.
    pub bold: bool,
    /// Italic formatting flag.
    pub italic: bool,
    /// Underline formatting flag.
    pub underline: bool,
    /// Strikethrough formatting flag.
    pub strikethrough: bool,
    /// Subscript vertical alignment flag.
    pub subscript: bool,
    /// Superscript vertical alignment flag.
    pub superscript: bool,
    /// Font size in half-points (from `w:sz`).
    pub font_size: Option<u32>,
    /// Font color as "RRGGBB" hex (from `w:color`).
    pub font_color: Option<String>,
    /// Highlight color name (from `w:highlight`).
    pub highlight: Option<String>,
    /// Hyperlink URL, if this run is wrapped in a `<w:hyperlink>`.
    pub hyperlink_url: Option<String>,
    /// LaTeX math content: (latex_source, is_display_math).
    /// When set, this run represents an equation and `text` is ignored.
    pub math_latex: Option<(String, bool)>,
    /// Byte ranges of `text` holding the `[^id]` literal of a note reference that is also
    /// recorded in `Document::note_refs_by_paragraph`; the element list drops these, because
    /// a `FootnoteRef` element carries the marker there. ~keep
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub note_marker_ranges: Vec<std::ops::Range<usize>>,
}

/// A DOCX table parsed from `<w:tbl>`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Table {
    /// Ordered list of table rows.
    pub rows: Vec<TableRow>,
    /// Table-level properties from `<w:tblPr>`.
    pub properties: Option<super::table::TableProperties>,
    /// Column width definitions from `<w:tblGrid>`.
    pub grid: Option<super::table::TableGrid>,
}

/// A single row within a DOCX table.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableRow {
    /// Cells in this row.
    pub cells: Vec<TableCell>,
    /// Row-level properties from `<w:trPr>`.
    pub properties: Option<super::table::RowProperties>,
}

/// A single cell within a DOCX table row.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableCell {
    /// Paragraphs contained in this cell.
    pub paragraphs: Vec<Paragraph>,
    /// Cell-level properties from `<w:tcPr>`.
    pub properties: Option<super::table::CellProperties>,
    /// The cell is not in the source: it stands for grid columns its row leaves empty.
    #[serde(default)]
    pub is_grid_padding: bool,
}

#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ListType {
    Bullet,
    Numbered,
}

/// One level of a list definition (`w:abstractNum/w:lvl`, or a list's own
/// `w:lvlOverride/w:lvl`), as far as painting its label needs it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct NumberingLevel {
    /// `w:start`, when written. ISO/IEC 29500-1 §17.9.26 makes an omitted start zero, not one.
    pub(crate) start: Option<i64>,
    /// `w:numFmt`. An omitted format is decimal (§17.9.18).
    pub(crate) num_fmt: Option<String>,
    /// `w:lvlText`, the label's template: `%1` to `%9` stand for the counters of levels 1 to 9
    /// (§17.9.12).
    pub(crate) lvl_text: Option<String>,
    /// `w:lvlRestart`: the one-based level whose use restarts this one, where 0 never restarts.
    /// When omitted, any shallower level restarts it (§17.9.11).
    pub(crate) restart: Option<i64>,
    /// `w:isLgl`: every counter in the label is written as a decimal.
    pub(crate) is_legal: bool,
}

/// The level definitions every list paints its labels from.
///
/// Lists that share a definition read it where it is. Copying it into each list would let a
/// small `numbering.xml`, one long `w:lvlText` and many `w:num` elements, grow without bound.
#[derive(Debug, Clone, Default)]
pub(crate) struct NumberingLevels {
    /// `w:abstractNum/w:lvl` by `(abstractNumId, ilvl)`.
    definitions: AHashMap<(i64, i64), NumberingLevel>,
    /// `w:num/w:lvlOverride/w:lvl` by `(numId, ilvl)`: a list's own definition of one level,
    /// used in place of the shared one.
    level_overrides: AHashMap<(i64, i64), NumberingLevel>,
    /// The definition (`w:abstractNumId`) each list (`w:num`) uses.
    num_to_abstract: AHashMap<i64, i64>,
    /// `w:num/w:lvlOverride/w:startOverride` by `(numId, ilvl)`: how Word restarts a list.
    start_overrides: AHashMap<(i64, i64), i64>,
}

impl NumberingLevels {
    /// The definition one level of a list is painted with: the list's own override, else the
    /// definition it shares.
    fn definition(&self, num_id: i64, level: usize) -> Option<&NumberingLevel> {
        self.level_overrides
            .get(&(num_id, level as i64))
            .or_else(|| self.shared_definition(num_id, level))
    }

    /// The level of the definition (`w:abstractNum`) a list shares.
    fn shared_definition(&self, num_id: i64, level: usize) -> Option<&NumberingLevel> {
        let abstract_id = self.num_to_abstract.get(&num_id)?;
        self.definitions.get(&(*abstract_id, level as i64))
    }

    /// The definition (`abstractNumId`) whose counters a list advances.
    fn counted_by(&self, num_id: i64) -> Option<i64> {
        self.num_to_abstract.get(&num_id).copied()
    }

    /// The number a level's count begins at: the shared definition's `w:start`. Word does not
    /// begin a list at its own override's `w:start` unless a `w:startOverride` restarts it.
    fn start(&self, num_id: i64, level: usize) -> i64 {
        self.shared_definition(num_id, level)
            .and_then(|definition| definition.start)
            .unwrap_or(0)
    }

    /// Where a list's `w:startOverride` restarts its count: at the override level's own
    /// `w:start` if it writes one, as Word does, else at the `w:startOverride` value.
    fn restart(&self, num_id: i64, level: usize) -> Option<i64> {
        let key = (num_id, level as i64);
        let start_override = *self.start_overrides.get(&key)?;
        let own_start = self.level_overrides.get(&key).and_then(|definition| definition.start);
        Some(own_start.unwrap_or(start_override))
    }

    /// Whether each list's levels are bullets or numbered.
    fn list_types(&self) -> AHashMap<(i64, i64), ListType> {
        let mut list_types = AHashMap::new();
        for num_id in self.num_to_abstract.keys() {
            for lvl in 0..LIST_LEVELS {
                if let Some(list_type) = self.definition(*num_id, lvl).and_then(level_list_type) {
                    list_types.insert((*num_id, lvl as i64), list_type);
                }
            }
        }
        list_types
    }
}

/// What `word/numbering.xml` defines.
#[derive(Debug, Default)]
pub(crate) struct Numbering {
    /// Whether each `(numId, ilvl)` is a bullet or a numbered level.
    pub(crate) list_types: AHashMap<(i64, i64), ListType>,
    pub(crate) levels: NumberingLevels,
}

/// A drawing in a header, footer or note whose image is stored in the package.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub(crate) struct PartImage {
    pub(crate) drawing: super::drawing::Drawing,
    /// The relationship target as the part writes it.
    pub(crate) target: String,
    /// The package member the target names.
    pub(crate) path: String,
    pub(crate) origin: PartOrigin,
}

/// The kind of part that holds a [`PartImage`].
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub(crate) enum PartOrigin {
    Header,
    Footer,
    Note,
}

/// A header or footer block from a DOCX section.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct HeaderFooter {
    /// Paragraphs in this header or footer.
    pub paragraphs: Vec<Paragraph>,
    /// Tables in this header or footer.
    pub tables: Vec<Table>,
    /// Which pages this header/footer applies to.
    pub header_type: HeaderFooterType,
}

/// Specifies which pages a header or footer applies to.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum HeaderFooterType {
    /// Default header/footer (applies to all pages not covered by First or Even).
    #[default]
    Default,
    /// First-page header/footer.
    First,
    /// Even-page header/footer.
    Even,
    /// Odd-page header/footer.
    Odd,
}

/// A footnote or endnote from a DOCX document.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct Note {
    /// Note identifier matching the in-text reference mark.
    pub id: String,
    /// Whether this is a footnote or an endnote.
    pub note_type: NoteType,
    /// Paragraphs of note content.
    pub paragraphs: Vec<Paragraph>,
}

/// Distinguishes footnotes from endnotes in DOCX documents.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoteType {
    /// Note appears at the bottom of the page.
    Footnote,
    /// Note appears at the end of the document.
    Endnote,
}

/// A comment from `word/comments.xml` (#82).
///
/// Joined to the body text via `w:commentRangeStart`/`w:commentRangeEnd` (anchors,
/// not carrying content) and `w:commentReference` (the marker matched to this `id`).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
pub struct Comment {
    /// Comment identifier matching `w:commentReference/@w:id`.
    pub id: String,
    /// Comment author, if present.
    pub author: Option<String>,
    /// Paragraphs of comment content.
    pub paragraphs: Vec<Paragraph>,
}

/// Check if a formatting element is enabled (not explicitly set to false/0/off/none).
pub(super) fn is_format_enabled(e: &BytesStart) -> bool {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == "w:val" {
            let val = attr.value.as_ref();
            return !matches!(val, "false" | "0" | "off" | "none");
        }
    }
    true
}

/// Read `w:val` attribute as i64.
fn get_val_attr(e: &BytesStart) -> Option<i64> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == "w:val" {
            let val = attr.value.as_ref();
            return val.parse().ok();
        }
    }
    None
}

/// Read `w:val` attribute as String, as an XML reader gives it: `&#65;` is `A`. A
/// value with a malformed reference is returned as written.
pub(super) fn get_val_attr_string(e: &BytesStart) -> Option<String> {
    let attr = e.attributes().flatten().find(|attr| attr.key.as_ref() == "w:val")?;
    Some(match attr.normalized_value(quick_xml::XmlVersion::Explicit1_0) {
        Ok(value) => value.into_owned(),
        Err(_) => attr.value.as_ref().to_string(),
    })
}

/// The list kind a `w:numFmt` value stands for. `bullet` is a bullet list, and `none`, a
/// level that shows no marker, stays a bullet as before. Every other `ST_NumberFormat` value
/// numbers the items: besides the Latin decimal, letter and roman forms, that includes the CJK
/// counting forms (`chineseCounting`, `japaneseCounting`, `ideographTraditional`), the enclosed
/// and full-width digits, `ordinal`, `cardinalText`, the Hebrew, Arabic, Hindi, Thai and Russian
/// letters, and Word's `custom` format.
fn list_type_for_num_fmt(fmt: Option<&str>) -> ListType {
    match fmt {
        None | Some("bullet") | Some("none") => ListType::Bullet,
        Some(_) => ListType::Numbered,
    }
}

/// Whether a level is a bullet or numbered, or `None` to leave it unnumbered as before.
///
/// An omitted `w:numFmt` is decimal (§17.9.18), so a level with a `w:lvlText` and no format is
/// numbered. A level with neither shows no number in Word, which a counted item would misstate.
fn level_list_type(level: &NumberingLevel) -> Option<ListType> {
    match (level.num_fmt.as_deref(), level.lvl_text.as_deref()) {
        (Some(num_fmt), _) => Some(list_type_for_num_fmt(Some(num_fmt))),
        (None, Some(_)) => Some(ListType::Numbered),
        (None, None) => None,
    }
}

/// One pass over `word/numbering.xml`.
#[derive(Default)]
struct NumberingReader {
    levels: NumberingLevels,
    abstract_num_id: Option<i64>,
    num_id: Option<i64>,
    lvl: Option<i64>,
    override_lvl: Option<i64>,
}

impl NumberingReader {
    /// An element's start tag, or the whole of an empty one.
    fn element(&mut self, e: &BytesStart, is_start: bool, budget: &SecurityBudget) -> Result<(), SecurityError> {
        match e.name().as_ref() {
            "w:abstractNum" if is_start => self.abstract_num_id = get_attr_i64(e, "w:abstractNumId"),
            "w:num" if is_start => self.num_id = get_attr_i64(e, "w:numId"),
            "w:lvl" if is_start => self.lvl = list_level(e),
            "w:lvlOverride" if is_start => self.override_lvl = list_level(e),
            "w:abstractNumId" => {
                if let (Some(num_id), Some(abstract_id)) = (self.num_id, get_val_attr(e)) {
                    self.levels.num_to_abstract.insert(num_id, abstract_id);
                }
            }
            "w:startOverride" => {
                if let (Some(num_id), Some(lvl), Some(start)) = (self.num_id, self.override_lvl, get_val_attr(e)) {
                    self.levels.start_overrides.insert((num_id, lvl), start);
                }
            }
            name if LEVEL_LABEL_PROPERTIES.contains(&name) => {
                if let Some(level) = self.current_level() {
                    read_level_label_property(e, level, budget)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The level definition being read: a `w:abstractNum/w:lvl`, or a list's own
    /// `w:num/w:lvlOverride/w:lvl`, kept under the level it overrides.
    fn current_level(&mut self) -> Option<&mut NumberingLevel> {
        let lvl = self.lvl?;
        match (self.abstract_num_id, self.num_id, self.override_lvl) {
            (Some(abstract_id), _, _) => Some(self.levels.definitions.entry((abstract_id, lvl)).or_default()),
            (None, Some(num_id), Some(overridden)) => {
                Some(self.levels.level_overrides.entry((num_id, overridden)).or_default())
            }
            _ => None,
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "w:abstractNum" => {
                self.abstract_num_id = None;
                self.lvl = None;
            }
            "w:lvl" => self.lvl = None,
            "w:lvlOverride" => self.override_lvl = None,
            "w:num" => self.num_id = None,
            _ => {}
        }
    }

    /// Whether each list's levels are bullets or numbered, beside the definitions themselves.
    fn finish(self) -> Numbering {
        Numbering {
            list_types: self.levels.list_types(),
            levels: self.levels,
        }
    }
}

/// A `w:ilvl` within Word's levels 0 to 8. A paragraph's level is clamped into that range, so a
/// definition outside it could never be read; keeping none bounds the work for each list. ~keep
fn list_level(e: &BytesStart) -> Option<i64> {
    get_attr_i64(e, "w:ilvl").filter(|lvl| (0..LIST_LEVELS as i64).contains(lvl))
}

/// Read an attribute as i64.
fn get_attr_i64(e: &BytesStart, key: &str) -> Option<i64> {
    e.attributes()
        .flatten()
        .find(|attr| attr.key.as_ref() == key)
        .and_then(|attr| attr.value.as_ref().parse().ok())
}

/// The `w:lvl` properties a list label is painted from.
const LEVEL_LABEL_PROPERTIES: [&str; 5] = ["w:numFmt", "w:start", "w:lvlText", "w:lvlRestart", "w:isLgl"];

/// Read one of [`LEVEL_LABEL_PROPERTIES`] into `level`.
///
/// The two strings kept with a level, its format and its template, are held to the entity
/// limit before they are copied: a `w:lvlText` is painted again on every paragraph of its list.
fn read_level_label_property(
    e: &BytesStart,
    level: &mut NumberingLevel,
    budget: &SecurityBudget,
) -> Result<(), SecurityError> {
    match e.name().as_ref() {
        "w:numFmt" => level.num_fmt = bounded_val_attr_string(e, budget)?,
        "w:start" => level.start = get_val_attr(e),
        "w:lvlText" => {
            level.lvl_text = bounded_val_attr_string(e, budget)?.map(|text| match quick_xml::escape::unescape(&text) {
                Ok(unescaped) => unescaped.into_owned(),
                Err(_) => text,
            });
        }
        "w:lvlRestart" => level.restart = get_val_attr(e),
        "w:isLgl" => level.is_legal = is_format_enabled(e),
        _ => {}
    }
    Ok(())
}

/// Read `w:val` as a String, refused before it is copied when it is longer than an entity
/// may be.
fn bounded_val_attr_string(e: &BytesStart, budget: &SecurityBudget) -> Result<Option<String>, SecurityError> {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == "w:val" {
            let value = attr.value.as_ref();
            budget.check_entity(value)?;
            return Ok(Some(value.to_string()));
        }
    }
    Ok(None)
}

/// A counter written in a `w:numFmt` format, or `None` for a format no label is painted in here.
///
/// Covers the decimal, zero-padded decimal, letter and roman formats, and `none`, which shows
/// no number. An item whose label needs any other format keeps no label, so the renderers
/// number it as they did before.
fn format_list_counter(value: i64, num_fmt: Option<&str>) -> Option<String> {
    match num_fmt.unwrap_or("decimal") {
        "decimal" => Some(value.to_string()),
        "decimalZero" if (0..10).contains(&value) => Some(format!("0{value}")),
        "decimalZero" => Some(value.to_string()),
        "lowerLetter" => letter_counter(value),
        "upperLetter" => letter_counter(value).map(|letters| letters.to_ascii_uppercase()),
        "lowerRoman" => roman_counter(value).map(|numeral| numeral.to_ascii_lowercase()),
        "upperRoman" => roman_counter(value),
        "none" => Some(String::new()),
        _ => None,
    }
}

/// Word's letter counter: `a` to `z`, then `aa` to `zz`, then `aaa`, one letter repeated.
///
/// A count past 26 × 32 is refused rather than written: the repeat grows with the number,
/// and a `w:start` is the document's to choose.
fn letter_counter(value: i64) -> Option<String> {
    if !(1..=26 * 32).contains(&value) {
        return None;
    }
    let letter = char::from(b'a' + ((value - 1) % 26) as u8);
    let repeat = ((value - 1) / 26 + 1) as usize;
    Some(std::iter::repeat_n(letter, repeat).collect())
}

/// An upper-case roman numeral, for the numbers that have one (1 to 3999).
fn roman_counter(value: i64) -> Option<String> {
    const NUMERALS: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if !(1..4000).contains(&value) {
        return None;
    }
    let mut rest = value;
    let mut numeral = String::new();
    for (amount, symbol) in NUMERALS {
        while rest >= amount {
            numeral.push_str(symbol);
            rest -= amount;
        }
    }
    Some(numeral)
}

/// Levels a Word list can have: `w:ilvl` 0 to 8.
const LIST_LEVELS: usize = MAX_LIST_NESTING_LEVEL as usize + 1;

/// The counter of each level of one list; `None` for a level not used since it last restarted.
type ListCounters = [Option<i64>; LIST_LEVELS];

/// The counts Word keeps while it numbers the main story.
#[derive(Debug, Default)]
struct ListCounting {
    /// The counters of each list definition (`abstractNumId`), shared by every list using it.
    by_definition: AHashMap<i64, ListCounters>,
    /// The `(numId, level)` pairs already numbered, so a `w:startOverride` restarts only once.
    used: ahash::AHashSet<(i64, usize)>,
}

/// Paint the label Word shows before every numbered paragraph of the main story.
///
/// Word keeps a counter for each level of each list definition (`abstractNumId`), and every
/// list (`numId`) that uses the definition advances the same counters, so a second list
/// carries on from the first. A list's `w:startOverride` restarts the count, once, at the
/// list's first paragraph on that level. A numbered paragraph advances its level's counter,
/// starting it at `w:start` the first time, and restarts the deeper levels that `w:lvlRestart`
/// ties to it. The label is the level's `w:lvlText`, from the list's own `w:lvlOverride` when
/// it has one, with each `%N` replaced by level N's counter in level N's format. Paragraphs in
/// table cells are in the same sequence, as Word numbers them in reading order with the rest
/// of the body; only the body's labels are kept, as no list item is built from a cell
/// paragraph.
fn assign_list_labels(document: &mut Document, budget: &mut SecurityBudget) -> Result<(), DocxParseError> {
    let Document {
        elements,
        paragraphs,
        tables,
        numbering_defs,
        numbering_levels,
        list_labels,
        ..
    } = document;
    let mut counting = ListCounting::default();
    let mut label = |paragraph: &Paragraph| {
        label_list_paragraph(paragraph, numbering_defs, numbering_levels, &mut counting, budget)
    };
    for element in elements.iter() {
        match *element {
            DocumentElement::Paragraph(index) => {
                if let Some(paragraph) = paragraphs.get(index)
                    && let Some(painted) = label(paragraph)?
                {
                    list_labels.insert(index, painted);
                }
            }
            DocumentElement::Table(index) => {
                let Some(table) = tables.get(index) else {
                    continue;
                };
                for paragraph in table
                    .rows
                    .iter()
                    .flat_map(|row| row.cells.iter())
                    .flat_map(|cell| cell.paragraphs.iter())
                {
                    label(paragraph)?;
                }
            }
            DocumentElement::Drawing(_) | DocumentElement::PageBreak => {}
        }
    }
    Ok(())
}

/// Advance the counters for one paragraph and paint its label if its level is numbered.
fn label_list_paragraph(
    paragraph: &Paragraph,
    list_types: &AHashMap<(i64, i64), ListType>,
    levels: &NumberingLevels,
    counting: &mut ListCounting,
    budget: &mut SecurityBudget,
) -> Result<Option<String>, SecurityError> {
    let (Some(num_id), Some(level)) = (paragraph.numbering_id, paragraph.numbering_level) else {
        return Ok(None);
    };
    let Some(definition_id) = levels.counted_by(num_id) else {
        return Ok(None);
    };
    let level = clamp_numbering_level(level) as usize;
    let restart = if counting.used.insert((num_id, level)) {
        levels.restart(num_id, level)
    } else {
        None
    };
    let list = counting
        .by_definition
        .entry(definition_id)
        .or_insert([None; LIST_LEVELS]);
    list[level] = Some(match restart {
        Some(value) => value,
        None => list[level].map_or_else(|| levels.start(num_id, level), |count| count.saturating_add(1)),
    });
    for (deeper, counter) in list.iter_mut().enumerate().skip(level + 1) {
        let restart = levels
            .definition(num_id, deeper)
            .and_then(|definition| definition.restart);
        let restarts = match restart {
            Some(0) => false,
            // A one-based level above `deeper` restarts it when that level or a shallower one
            // is used. A level that is not above it is ignored, as §17.9.11 says. ~keep
            Some(restart) if (1..=deeper as i64).contains(&restart) => (level as i64) < restart,
            _ => true,
        };
        if restarts {
            *counter = None;
        }
    }
    if list_types.get(&(num_id, level as i64)) != Some(&ListType::Numbered) {
        return Ok(None);
    }
    paint_list_label(num_id, level, list, levels, budget)
}

/// A list label as Markdown text after a bullet. `3.` and `3)` are escaped, as the renderers
/// escape them: unescaped, CommonMark reads them as the start of a numbered list.
fn markdown_list_label(label: &str) -> std::borrow::Cow<'_, str> {
    let digits = label.bytes().take_while(u8::is_ascii_digit).count();
    let is_list_marker =
        (1..=9).contains(&digits) && label.len() == digits + 1 && matches!(label.as_bytes()[digits], b'.' | b')');
    if is_list_marker {
        format!("{}\\{}", &label[..digits], &label[digits..]).into()
    } else {
        label.into()
    }
}

/// Fill a level's `w:lvlText` with the list's counters, or `None` when it has no label to show.
///
/// The label is text the file does not hold: its template repeats on every paragraph of the
/// list, and each `%N` can grow to 32 letters. So every piece counts against the content limit
/// before it is appended, and a label that would pass the limit stops there rather than being
/// painted in full first. A label abandoned part-way, for a format it cannot be written in,
/// keeps the pieces it charged: the limit may count bytes never written, never fewer.
fn paint_list_label(
    num_id: i64,
    level: usize,
    list: &ListCounters,
    levels: &NumberingLevels,
    budget: &mut SecurityBudget,
) -> Result<Option<String>, SecurityError> {
    let Some(definition) = levels.definition(num_id, level) else {
        return Ok(None);
    };
    let Some(template) = definition.lvl_text.as_deref() else {
        return Ok(None);
    };
    let mut label = String::new();
    let mut chars = template.chars().peekable();
    while let Some(character) = chars.next() {
        let placeholder = chars
            .peek()
            .and_then(|next| next.to_digit(10))
            .filter(|digit| *digit >= 1);
        let (Some(digit), '%') = (placeholder, character) else {
            budget.account_text(character.len_utf8())?;
            label.push(character);
            continue;
        };
        chars.next();
        let at = digit as usize - 1;
        // A deeper level's number is not shown at this level (§17.9.12). ~keep
        if at > level {
            continue;
        }
        let value = list[at].unwrap_or_else(|| levels.start(num_id, at));
        let num_fmt = if definition.is_legal {
            Some("decimal")
        } else {
            levels
                .definition(num_id, at)
                .and_then(|definition| definition.num_fmt.as_deref())
        };
        let Some(counter) = format_list_counter(value, num_fmt) else {
            return Ok(None);
        };
        budget.account_text(counter.len())?;
        label.push_str(&counter);
    }
    let label = label.trim();
    Ok((!label.is_empty()).then(|| label.to_string()))
}

/// Collect the standard revision-mark attributes from a `w:ins`, `w:del`, or
/// `w:rPrChange` start element: `w:id`, `w:author`, and `w:date`.
///
/// Returns `(id_opt, author_opt, date_opt)` where `id_opt` is the raw string
/// value of the `w:id` attribute (a numeric string like `"42"`).
fn collect_revision_attrs(e: &BytesStart) -> (Option<String>, Option<String>, Option<String>) {
    let mut id: Option<String> = None;
    let mut author: Option<String> = None;
    let mut date: Option<String> = None;
    for attr in e.attributes().flatten() {
        match attr.key.as_ref() {
            "w:id" => {
                id = Some(attr.value.to_string());
            }
            "w:author" => {
                author = Some(attr.value.to_string());
                if author.as_deref() == Some("") {
                    author = None;
                }
            }
            "w:date" => {
                date = Some(attr.value.to_string());
                if date.as_deref() == Some("") {
                    date = None;
                }
            }
            _ => {}
        }
    }
    (id, author, date)
}

/// Map heading style name to markdown heading level (fallback for docs without styles.xml).
fn heading_level_from_style_name(style: &str) -> Option<u8> {
    match style {
        "Title" => Some(1),
        s if s.starts_with("Heading") || s.starts_with("heading") => {
            let num_part = s.trim_start_matches("Heading").trim_start_matches("heading");
            if let Ok(n) = num_part.parse::<u8>()
                && (1..=6).contains(&n)
            {
                // The trailing digit of a Word style ID is already the 1-indexed heading
                // level: `Heading1` IS level 1. The `+ 1` that the StyleCatalog branch
                // applies belongs to `w:outlineLvl`, which is 0-indexed; applying it here
                // too reported every H1 as an H2 (#732).
                return Some(n);
            }
            None
        }
        _ => None,
    }
}

/// One active header or footer reference: the part's relationship id and the page type it shows on.
type ActiveReference<'a> = (&'a str, HeaderFooterType);

/// The header and footer parts the sections show, each once, in section order, with the type
/// of the reference that first shows each.
///
/// A section shows its default-type reference, plus its first-page reference when it sets
/// `w:titlePg` and its even-page reference when `evenAndOddHeaders` is on. A type a section
/// gives no reference for is inherited from the previous section.
fn active_reference_ids(
    sections: &[super::section::SectionProperties],
    even_and_odd_headers: bool,
) -> (Vec<ActiveReference<'_>>, Vec<ActiveReference<'_>>) {
    const SLOT_TYPES: [HeaderFooterType; 3] = [
        HeaderFooterType::First,
        HeaderFooterType::Default,
        HeaderFooterType::Even,
    ];
    fn slot(kind: HeaderFooterType) -> usize {
        match kind {
            HeaderFooterType::First => 0,
            HeaderFooterType::Default | HeaderFooterType::Odd => 1,
            HeaderFooterType::Even => 2,
        }
    }
    fn resolve<'a>(
        inherited: &mut [Option<&'a str>; 3],
        refs: &'a [(HeaderFooterType, String)],
        wanted: [bool; 3],
        out: &mut Vec<ActiveReference<'a>>,
        seen: &mut ahash::AHashSet<&'a str>,
    ) {
        for (kind, id) in refs {
            inherited[slot(*kind)] = Some(id.as_str());
        }
        for (index, active) in wanted.into_iter().enumerate() {
            if let Some(id) = inherited[index].filter(|_| active)
                && seen.insert(id)
            {
                out.push((id, SLOT_TYPES[index]));
            }
        }
    }

    let (mut headers, mut footers) = (Vec::new(), Vec::new());
    let (mut inherited_headers, mut inherited_footers) = ([None; 3], [None; 3]);
    let (mut seen_headers, mut seen_footers) = (ahash::AHashSet::new(), ahash::AHashSet::new());
    for section in sections {
        let wanted = [section.title_page, true, even_and_odd_headers];
        resolve(
            &mut inherited_headers,
            &section.header_refs,
            wanted,
            &mut headers,
            &mut seen_headers,
        );
        resolve(
            &mut inherited_footers,
            &section.footer_refs,
            wanted,
            &mut footers,
            &mut seen_footers,
        );
    }
    (headers, footers)
}

impl Document {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The headers and the footers Word shows, each part once, in section order.
    ///
    /// A section shows its default-type part, plus its first-page part when it sets
    /// `w:titlePg` and its even-page part when `word/settings.xml` sets
    /// `w:evenAndOddHeaders`. A type a section gives no reference for is inherited from the
    /// previous section; a part no section reaches is not returned.
    pub(crate) fn active_headers_footers(&self) -> (Vec<&HeaderFooter>, Vec<&HeaderFooter>) {
        fn parts<'a>(
            parts: &'a [HeaderFooter],
            rel_ids: &[String],
            ids: Vec<ActiveReference<'_>>,
        ) -> Vec<&'a HeaderFooter> {
            let mut positions = ahash::AHashMap::with_capacity(rel_ids.len());
            for (at, rel_id) in rel_ids.iter().enumerate() {
                positions.entry(rel_id.as_str()).or_insert(at);
            }
            ids.into_iter()
                .filter_map(|(id, _)| parts.get(*positions.get(id)?))
                .collect()
        }
        let (header_ids, footer_ids) = active_reference_ids(&self.sections, self.even_and_odd_headers);
        (
            parts(&self.headers, &self.header_rel_ids, header_ids),
            parts(&self.footers, &self.footer_rel_ids, footer_ids),
        )
    }

    /// The numbers the notes' definitions are written under in the parser's own text.
    fn definition_numbers(&self) -> NoteNumbers {
        self.note_numbers
            .with_unreferenced(self.footnotes.iter().chain(self.endnotes.iter()))
    }

    /// Render the document and return both the text and accurate page boundaries.
    ///
    /// `inject_placeholders` controls whether image reference markers (`![](image_N)`) are
    /// emitted in the markdown text. Passing `false` suppresses them, which is honoured when
    /// `ImageExtractionConfig::inject_placeholders` is set to `false` by the caller.
    pub fn extract_text_with_boundaries(
        &self,
        is_markdown: bool,
        inject_placeholders: bool,
    ) -> (String, Vec<crate::types::PageBoundary>) {
        let text = if is_markdown {
            self.to_markdown(inject_placeholders)
        } else {
            self.to_plain_text()
        };

        let mut boundaries = Vec::new();
        let mut start_idx = 0;
        let mut page_num = 1;

        for (idx, _) in text.match_indices('\x0c') {
            boundaries.push(crate::types::PageBoundary {
                byte_start: start_idx,
                byte_end: idx,
                page_number: page_num,
            });
            start_idx = idx + 1;
            page_num += 1;
        }

        boundaries.push(crate::types::PageBoundary {
            byte_start: start_idx,
            byte_end: text.len(),
            page_number: page_num,
        });

        (text, boundaries)
    }

    /// Return the 1-based page number for each top-level table in the document.
    pub fn table_page_numbers(&self) -> Vec<usize> {
        let mut table_page_numbers = Vec::new();
        let mut current_page = 1;

        for element in &self.elements {
            match element {
                DocumentElement::PageBreak => current_page += 1,
                DocumentElement::Table(_) => {
                    table_page_numbers.push(current_page);
                }
                _ => {}
            }
        }

        table_page_numbers
    }

    /// Return the 1-based page number for each drawing, in `self.drawings` index order.
    ///
    /// Derived by walking the parsed element list, exactly as `table_page_numbers` does, rather
    /// than by searching rendered markdown for a placeholder. `to_markdown` renders every drawing
    /// to the same `![alt](image)` target, so no per-image key exists in the text to search for;
    /// the previous lookup asked for one and always missed, reporting page 1 for every image
    /// (GH#1546). Walking the elements is also independent of `inject_placeholders`, which
    /// suppresses those placeholders entirely. ~keep
    pub fn drawing_page_numbers(&self) -> Vec<usize> {
        let mut drawing_page_numbers = vec![1; self.drawings.len()];
        let mut current_page = 1;

        for element in &self.elements {
            match element {
                DocumentElement::PageBreak => current_page += 1,
                DocumentElement::Drawing(index) => {
                    if let Some(page) = drawing_page_numbers.get_mut(*index) {
                        *page = current_page;
                    }
                }
                _ => {}
            }
        }

        drawing_page_numbers
    }

    /// Internal helper to ensure a blank line before appending new content.
    fn ensure_blank_line(output: &mut String) {
        if !output.is_empty() && !output.ends_with("\n\n") {
            if output.ends_with('\n') {
                output.push('\n');
            } else {
                output.push_str("\n\n");
            }
        }
    }

    /// Resolve heading level for a paragraph style using the StyleCatalog.
    ///
    /// Walks the style inheritance chain to find `outline_level`.
    /// Falls back to string-matching on style name/ID if no StyleCatalog is available.
    /// Returns 1-6 (markdown heading levels).
    pub(crate) fn resolve_heading_level(&self, style_id: &str) -> Option<u8> {
        if let Some(ref catalog) = self.style_catalog {
            let mut current_id = Some(style_id);
            let mut visited = 0;
            while let Some(id) = current_id {
                if visited > 20 {
                    break;
                }
                visited += 1;
                if let Some(style_def) = catalog.styles.get(id) {
                    if let Some(level) = style_def.paragraph_properties.outline_level {
                        // ISO/IEC 29500-1 (`outlineLvl`): 9 means "no outline level", i.e. body
                        // text. It also overrides a level inherited through `w:basedOn`, so the
                        // walk stops here instead of reporting a level-6 heading.
                        if level >= 9 {
                            return None;
                        }
                        // `outline_level` is a document-controlled `u8` (styles.xml's
                        // `w:outlineLvl w:val`) that can legally be as high as 255; a
                        // plain `level + 1` overflows when `level == 255` (panics under
                        // overflow-checks, wraps to 0 otherwise). `saturating_add` keeps
                        // this branch's result pinned at the `.min(6)` ceiling either way.
                        return Some(level.saturating_add(1).min(6));
                    }
                    if let Some(ref name) = style_def.name
                        && (name == "Title" || name == "title")
                    {
                        return Some(1);
                    }
                    current_id = style_def.based_on.as_deref();
                } else {
                    break;
                }
            }
        }
        heading_level_from_style_name(style_id)
    }

    /// The `w:outlineLvl` a paragraph style declares, its own or the nearest along `basedOn`.
    pub(crate) fn resolve_outline_level(&self, style_id: &str) -> Option<u8> {
        let catalog = self.style_catalog.as_ref()?;
        // Bounded like `resolve_heading_level`, for the same cycles.
        std::iter::successors(catalog.styles.get(style_id), |style| {
            style.based_on.as_deref().and_then(|id| catalog.styles.get(id))
        })
        .take(21)
        .find_map(|style| style.paragraph_properties.outline_level)
    }

    /// Resolve the human-readable style name for a paragraph style using the StyleCatalog.
    ///
    /// Walks the style inheritance chain (via `w:basedOn`) until it finds a `w:name`,
    /// so styles that only set `w:basedOn` without their own name still resolve to the
    /// ancestor's canonical name. Returns `None` if no `StyleCatalog` is available or no
    /// style in the chain has a name.
    pub(crate) fn resolve_style_name(&self, style_id: &str) -> Option<String> {
        let catalog = self.style_catalog.as_ref()?;
        let mut current_id = Some(style_id);
        let mut visited = 0;
        while let Some(id) = current_id {
            if visited > 20 {
                break;
            }
            visited += 1;
            let style_def = catalog.styles.get(id)?;
            if let Some(ref name) = style_def.name {
                return Some(name.clone());
            }
            current_id = style_def.based_on.as_deref();
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn extract_text(&self) -> String {
        let mut text = String::new();

        for paragraph in &self.paragraphs {
            let para_text = paragraph.to_text();
            if !para_text.is_empty() {
                text.push_str(&para_text);
                text.push('\n');
            }
        }

        for table in &self.tables {
            for row in &table.rows {
                for cell in &row.cells {
                    for paragraph in &cell.paragraphs {
                        let para_text = paragraph.to_text();
                        if !para_text.is_empty() {
                            text.push_str(&para_text);
                            text.push('\t');
                        }
                    }
                }
                text.push('\n');
            }
            text.push('\n');
        }

        text
    }

    /// Render the document as markdown.
    ///
    /// When `inject_placeholders` is `true`, drawings that reference an image
    /// emit `![alt](image)` placeholders. When `false` they are silently
    /// skipped, which is useful when the caller only wants text.
    pub(crate) fn to_markdown(&self, inject_placeholders: bool) -> String {
        use std::fmt::Write;

        let mut output = String::new();
        let mut list_counters: AHashMap<(i64, i64), usize> = AHashMap::new();
        let mut prev_was_list = false;

        if !self.elements.is_empty() {
            for element in &self.elements {
                match element {
                    DocumentElement::Paragraph(idx) => {
                        self.append_paragraph_markdown(*idx, &mut output, &mut list_counters, &mut prev_was_list);
                    }
                    DocumentElement::Table(idx) => {
                        let Some(table) = self.tables.get(*idx) else { continue };
                        Self::ensure_blank_line(&mut output);
                        if let Some(ref props) = table.properties
                            && let Some(ref caption) = props.caption
                        {
                            output.push_str(caption);
                            output.push_str("\n\n");
                        }
                        output.push_str(&table.to_markdown());
                        prev_was_list = false;
                    }
                    DocumentElement::Drawing(idx) => {
                        let Some(drawing) = self.drawings.get(*idx) else {
                            continue;
                        };
                        if drawing.image_ref.is_none() {
                            continue;
                        }
                        if inject_placeholders {
                            let alt = drawing
                                .doc_properties
                                .as_ref()
                                .and_then(|dp| dp.description.as_deref())
                                .unwrap_or("");
                            Self::ensure_blank_line(&mut output);
                            let _ = writeln!(output, "![{}](image)", alt);
                        }
                        prev_was_list = false;
                    }
                    DocumentElement::PageBreak => {
                        output.push('\x0c');
                        prev_was_list = false;
                    }
                }
            }
        } else {
            for index in 0..self.paragraphs.len() {
                self.append_paragraph_markdown(index, &mut output, &mut list_counters, &mut prev_was_list);
            }
        }

        let note_numbers = self.definition_numbers();

        if !self.footnotes.is_empty() {
            output.push_str("\n\n");
            for note in &self.footnotes {
                let note_text: String = note
                    .paragraphs
                    .iter()
                    .map(|p| p.runs_to_markdown())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !note_text.is_empty() {
                    let _ = writeln!(output, "[^{}]: {}", note_numbers.label(note), note_text);
                }
            }
        }

        if !self.endnotes.is_empty() {
            output.push_str("\n\n");
            for note in &self.endnotes {
                let note_text: String = note
                    .paragraphs
                    .iter()
                    .map(|p| p.runs_to_markdown())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !note_text.is_empty() {
                    let _ = writeln!(output, "[^{}]: {}", note_numbers.label(note), note_text);
                }
            }
        }

        let (content_start, content_end) = blank_line_trim_range(&output);
        output.truncate(content_end);
        output.drain(..content_start);
        output
    }

    /// Render the document as plain text (no markdown formatting).
    pub(crate) fn to_plain_text(&self) -> String {
        let mut output = String::new();

        if !self.elements.is_empty() {
            for element in &self.elements {
                match element {
                    DocumentElement::Paragraph(idx) => {
                        let Some(paragraph) = self.paragraphs.get(*idx) else {
                            continue;
                        };
                        let text = paragraph.to_text();
                        if !text.is_empty() {
                            Self::ensure_blank_line(&mut output);
                            let is_heading = paragraph
                                .style
                                .as_deref()
                                .is_some_and(|s| self.resolve_heading_level(s).is_some());
                            if let Some(label) = self.list_labels.get(idx).filter(|_| is_heading) {
                                output.push_str(label);
                                output.push(' ');
                            }
                            output.push_str(&text);
                        }
                    }
                    DocumentElement::Table(idx) => {
                        let Some(table) = self.tables.get(*idx) else { continue };
                        Self::ensure_blank_line(&mut output);
                        if let Some(ref props) = table.properties
                            && let Some(ref caption) = props.caption
                        {
                            output.push_str(caption);
                            output.push_str("\n\n");
                        }
                        output.push_str(&table.to_plain_text());
                    }
                    DocumentElement::Drawing(idx) => {
                        let Some(drawing) = self.drawings.get(*idx) else {
                            continue;
                        };
                        if let Some(alt) = drawing.doc_properties.as_ref().and_then(|dp| dp.description.as_deref())
                            && !alt.is_empty()
                        {
                            Self::ensure_blank_line(&mut output);
                            output.push_str(alt);
                        }
                    }
                    DocumentElement::PageBreak => {
                        output.push('\x0c');
                    }
                }
            }
        } else {
            for paragraph in &self.paragraphs {
                let text = paragraph.to_text();
                if !text.is_empty() {
                    Self::ensure_blank_line(&mut output);
                    output.push_str(&text);
                }
            }
        }

        let note_numbers = self.definition_numbers();

        if !self.footnotes.is_empty() {
            output.push_str("\n\n");
            for note in &self.footnotes {
                let note_text: String = note
                    .paragraphs
                    .iter()
                    .map(|p| p.to_text())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !note_text.is_empty() {
                    output.push_str(&note_numbers.label(note));
                    output.push_str(": ");
                    output.push_str(&note_text);
                    output.push('\n');
                }
            }
        }

        if !self.endnotes.is_empty() {
            output.push_str("\n\n");
            for note in &self.endnotes {
                let note_text: String = note
                    .paragraphs
                    .iter()
                    .map(|p| p.to_text())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !note_text.is_empty() {
                    output.push_str(&note_numbers.label(note));
                    output.push_str(": ");
                    output.push_str(&note_text);
                    output.push('\n');
                }
            }
        }

        let trimmed_end = output.trim_end().len();
        output.truncate(trimmed_end);
        let trimmed_start = output.len() - output.trim_start().len();
        if trimmed_start > 0 {
            output.drain(..trimmed_start);
        }
        output
    }

    /// Helper: append the markdown of the body paragraph at `index` to output, managing list
    /// transitions.
    fn append_paragraph_markdown(
        &self,
        index: usize,
        output: &mut String,
        list_counters: &mut AHashMap<(i64, i64), usize>,
        prev_was_list: &mut bool,
    ) {
        let Some(paragraph) = self.paragraphs.get(index) else {
            return;
        };
        let is_list = paragraph.numbering_id.is_some();

        if is_list && !*prev_was_list {
            Self::ensure_blank_line(output);
        }

        if !is_list && *prev_was_list {
            Self::ensure_blank_line(output);
        }

        let heading_level = paragraph.style.as_deref().and_then(|s| self.resolve_heading_level(s));
        let list_label = self.list_labels.get(&index).map(String::as_str);
        let md = paragraph.to_markdown(&self.numbering_defs, list_counters, heading_level, list_label);
        if md.is_empty() {
            *prev_was_list = is_list;
            return;
        }

        let is_quote = paragraph.style.as_deref().is_some_and(|s| {
            let lower = s.to_ascii_lowercase();
            lower == "quote" || lower == "blockquote" || lower.contains("quote")
        });

        if is_list {
            if *prev_was_list {
                output.push('\n');
            }
            output.push_str(&md);
        } else if is_quote {
            Self::ensure_blank_line(output);
            output.push_str("> ");
            output.push_str(&md);
        } else {
            Self::ensure_blank_line(output);
            output.push_str(&md);
        }

        *prev_was_list = is_list;
    }
}

impl Paragraph {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Concatenate text runs to produce paragraph text.
    ///
    /// In DOCX, whitespace between words is stored inside `<w:t>` elements
    /// (e.g. `<w:t>Hello </w:t><w:t>World</w:t>`), so runs are joined
    /// directly without adding extra separators. The parser must use
    /// `trim_text(false)` to preserve this whitespace.
    pub(crate) fn to_text(&self) -> String {
        self.join_runs(false)
    }

    /// `to_text` with each equation between `$` (inline) or `$$` (display) delimiters, as the
    /// Markdown of the runs writes it, so a Plain table cell keeps its math notation.
    pub(crate) fn to_text_with_math_delimiters(&self) -> String {
        self.join_runs(true)
    }

    /// Whether the paragraph holds text or an equation. Asked of the runs, not of their Markdown,
    /// which wraps formatted whitespace in markers.
    fn has_text(&self) -> bool {
        !self.to_text().trim().is_empty()
    }

    fn join_runs(&self, delimit_math: bool) -> String {
        let mut text = String::new();
        // Only the preceding equation's own LaTeX is checked, never plain run text. ~keep
        let mut prev_math: Option<&str> = None;
        for run in &self.runs {
            let (piece, display) = match run.math_latex {
                Some((ref latex, display)) => (latex.as_str(), Some(display)),
                None => (run.text.as_str(), None),
            };
            if piece.is_empty() {
                continue;
            }
            if prev_math.is_some_and(|latex| needs_space_after_latex(latex, piece)) {
                text.push(' ');
            }
            match display {
                Some(display) if delimit_math => {
                    let delimiter = if display { "$$" } else { "$" };
                    text.push_str(delimiter);
                    text.push_str(piece);
                    text.push_str(delimiter);
                }
                _ => text.push_str(piece),
            }
            prev_math = run.math_latex.is_some().then_some(piece);
        }
        text
    }

    /// Render inline runs as markdown (no paragraph-level wrapping), writing a script run as
    /// `<sup>`/`<sub>`, as the Markdown renderer writes a script annotation.
    ///
    /// Uses a two-level grouping strategy to avoid spurious marker sequences like `****`:
    /// 1. Groups consecutive runs that share the same bold/italic/hyperlink properties.
    /// 2. Within each group, opens bold/italic once and toggles underline/strikethrough per run.
    pub(crate) fn runs_to_markdown(&self) -> String {
        self.write_runs(None).0
    }

    /// [`Self::runs_to_markdown`] without the script, underline and strikethrough markup, with the
    /// span of each equation it writes and an annotation for each such run instead. Text the
    /// renderer escapes cannot carry markup the renderer owns, so element and cell text takes
    /// them as annotations.
    pub(crate) fn runs_to_markdown_with_annotations(&self) -> (String, Vec<MathSpan>, Vec<TextAnnotation>) {
        let mut scripts = Vec::new();
        let (text, math) = self.write_runs(Some(&mut scripts));
        (text, math, scripts)
    }

    /// Write the runs, scripts, underline and strikethrough as markup when `scripts` is `None`,
    /// otherwise as annotations.
    fn write_runs(&self, mut scripts: Option<&mut Vec<TextAnnotation>>) -> (String, Vec<MathSpan>) {
        let mut text = String::new();
        let mut math = Vec::new();
        let mut i = 0;
        while i < self.runs.len() {
            let run = &self.runs[i];

            if run.math_latex.is_some() || run.text.is_empty() {
                let start = text.len();
                text.push_str(&run.to_markdown());
                if let Some((_, display)) = &run.math_latex
                    && text.len() > start
                {
                    math.push((start..text.len(), *display));
                }
                i += 1;
                continue;
            }

            let group_start = i;
            let mut j = i + 1;
            while j < self.runs.len() {
                let next = &self.runs[j];
                if next.math_latex.is_some()
                    || next.text.is_empty()
                    || next.bold != run.bold
                    || next.italic != run.italic
                    || next.hyperlink_url != run.hyperlink_url
                {
                    break;
                }
                j += 1;
            }
            let group_end = j;

            let all_same_inner = self.runs[group_start..group_end].iter().all(|r| {
                r.underline == run.underline && r.strikethrough == run.strikethrough && r.script() == run.script()
            });

            if all_same_inner {
                let mut merged_text = String::new();
                for r in &self.runs[group_start..group_end] {
                    merged_text.push_str(&r.text);
                }
                let merged_run = Run {
                    text: merged_text,
                    bold: run.bold,
                    italic: run.italic,
                    underline: run.underline,
                    strikethrough: run.strikethrough,
                    superscript: run.superscript,
                    subscript: run.subscript,
                    hyperlink_url: run.hyperlink_url.clone(),
                    ..Default::default()
                };
                merged_run.write_markdown(&mut text, scripts.as_deref_mut());
            } else {
                if run.hyperlink_url.is_some() {
                    text.push('[');
                }
                if run.bold && run.italic {
                    text.push_str("***");
                } else if run.bold {
                    text.push_str("**");
                } else if run.italic {
                    text.push('*');
                }

                let mut script = None;
                let mut script_start = text.len();
                for r in &self.runs[group_start..group_end] {
                    let next_script = r.script();
                    if next_script != script {
                        if let Some(open) = script {
                            open.close(&mut text, script_start, scripts.as_deref_mut());
                        }
                        if let Some(next) = next_script {
                            script_start = next.open(&mut text, scripts.is_some());
                        }
                        script = next_script;
                    }
                    let annotated = scripts.is_some();
                    if r.underline && !annotated {
                        text.push_str("<u>");
                    }
                    if r.strikethrough && !annotated {
                        text.push_str("~~");
                    }
                    let start = text.len();
                    text.push_str(&r.text);
                    if let Some(annotations) = scripts.as_deref_mut() {
                        r.annotate_line_styles(annotations, start, text.len());
                    }
                    if r.strikethrough && !annotated {
                        text.push_str("~~");
                    }
                    if r.underline && !annotated {
                        text.push_str("</u>");
                    }
                }

                if let Some(open) = script {
                    open.close(&mut text, script_start, scripts.as_deref_mut());
                }
                if run.bold && run.italic {
                    text.push_str("***");
                } else if run.bold {
                    text.push_str("**");
                } else if run.italic {
                    text.push('*');
                }
                if let Some(ref url) = run.hyperlink_url {
                    text.push_str("](");
                    text.push_str(url);
                    text.push(')');
                }
            }

            i = group_end;
        }
        (text, math)
    }

    /// Render as markdown with heading/list context.
    ///
    /// If `heading_level` is provided (resolved via `Document::resolve_heading_level`),
    /// it takes precedence over style name matching. `list_label` is the label Word paints
    /// before this paragraph, from [`Document::list_labels`].
    pub(crate) fn to_markdown(
        &self,
        numbering_defs: &AHashMap<(i64, i64), ListType>,
        list_counters: &mut AHashMap<(i64, i64), usize>,
        heading_level: Option<u8>,
        list_label: Option<&str>,
    ) -> String {
        let inline = self.runs_to_markdown();

        if let Some(level) = heading_level {
            let hashes = "#".repeat(level as usize);
            return match list_label {
                Some(label) => format!("{hashes} {label} {inline}"),
                None => format!("{hashes} {inline}"),
            };
        }

        if let (Some(num_id), Some(level)) = (self.numbering_id, self.numbering_level) {
            let indent = "  ".repeat(level as usize);
            let key = (num_id, level);
            let list_type = numbering_defs.get(&key).copied().unwrap_or(ListType::Bullet);

            match list_type {
                ListType::Bullet => {
                    return format!("{}- {}", indent, inline);
                }
                ListType::Numbered => {
                    let counter = list_counters.entry(key).or_insert(0);
                    *counter += 1;
                    // Word's own label is written as text on a bullet, as the renderers write a
                    // list item's source label: CommonMark cannot number with `(b)` or `Q4.`.
                    // A plain `N.` on the Nth item reads the same as a numbered list item. ~keep
                    if let Some(label) = list_label
                        && label != format!("{}.", *counter)
                    {
                        return format!("{}- {} {}", indent, markdown_list_label(label), inline);
                    }
                    return format!("{}{}. {}", indent, *counter, inline);
                }
            }
        }

        inline
    }

    pub(crate) fn add_run(&mut self, run: Run) {
        self.runs.push(run);
    }
}

impl Run {
    #[cfg(test)]
    pub(crate) fn new(text: String) -> Self {
        Self {
            text,
            ..Default::default()
        }
    }

    fn script(&self) -> Option<Script> {
        if self.superscript {
            Some(Script::Superscript)
        } else if self.subscript {
            Some(Script::Subscript)
        } else {
            None
        }
    }

    /// Render this run as markdown with formatting markers.
    pub(crate) fn to_markdown(&self) -> String {
        if let Some((ref latex, is_display)) = self.math_latex {
            if latex.is_empty() {
                return String::new();
            }
            return if is_display {
                format!("$${}$$", latex)
            } else {
                format!("${}$", latex)
            };
        }
        let mut out = String::new();
        self.write_markdown(&mut out, None);
        out
    }

    /// Append this text run's markdown to `out`, its script, underline and strikethrough as markup
    /// when `scripts` is `None`, otherwise as annotations over its text in `out`.
    fn write_markdown(&self, out: &mut String, mut scripts: Option<&mut Vec<TextAnnotation>>) {
        if self.text.is_empty() {
            return;
        }

        let extra = (if self.bold && self.italic {
            6
        } else if self.bold || self.italic {
            4
        } else {
            0
        }) + (if self.strikethrough { 4 } else { 0 })
            + (if self.underline { 7 } else { 0 })
            + (if self.script().is_some() { 11 } else { 0 })
            + self.hyperlink_url.as_ref().map_or(0, |u| u.len() + 4);
        out.reserve(self.text.len() + extra);

        let annotated = scripts.is_some();
        if self.hyperlink_url.is_some() {
            out.push('[');
        }
        if self.underline && !annotated {
            out.push_str("<u>");
        }
        if self.strikethrough && !annotated {
            out.push_str("~~");
        }
        if self.bold && self.italic {
            out.push_str("***");
        } else if self.bold {
            out.push_str("**");
        } else if self.italic {
            out.push('*');
        }

        let script = self.script();
        let script_start = script.map_or(out.len(), |script| script.open(out, annotated));
        out.push_str(&self.text);
        if let Some(annotations) = scripts.as_deref_mut() {
            self.annotate_line_styles(annotations, script_start, out.len());
        }
        if let Some(script) = script {
            script.close(out, script_start, scripts);
        }

        if self.bold && self.italic {
            out.push_str("***");
        } else if self.bold {
            out.push_str("**");
        } else if self.italic {
            out.push('*');
        }
        if self.strikethrough && !annotated {
            out.push_str("~~");
        }
        if self.underline && !annotated {
            out.push_str("</u>");
        }
        if let Some(ref url) = self.hyperlink_url {
            out.push_str("](");
            out.push_str(url);
            out.push(')');
        }
    }

    /// Record this run's underline and strikethrough over `start..end`, its text in the output.
    fn annotate_line_styles(&self, annotations: &mut Vec<TextAnnotation>, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let (start, end) = (start as u32, end as u32);
        if self.underline {
            annotations.push(crate::types::builder::underline(start, end));
        }
        if self.strikethrough {
            annotations.push(crate::types::builder::strikethrough(start, end));
        }
    }
}

/// A run's vertical alignment off the baseline.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Superscript,
    Subscript,
}

impl Script {
    /// Open the script in `out` and return where its text starts. An annotated script writes no tag.
    fn open(self, out: &mut String, annotated: bool) -> usize {
        if !annotated {
            out.push_str(match self {
                Self::Superscript => "<sup>",
                Self::Subscript => "<sub>",
            });
        }
        out.len()
    }

    /// Close the script opened at `start`: a closing tag, or an annotation over its text.
    fn close(self, out: &mut String, start: usize, scripts: Option<&mut Vec<TextAnnotation>>) {
        let Some(scripts) = scripts else {
            out.push_str(match self {
                Self::Superscript => "</sup>",
                Self::Subscript => "</sub>",
            });
            return;
        };
        if start < out.len() {
            let (start, end) = (start as u32, out.len() as u32);
            scripts.push(match self {
                Self::Superscript => crate::types::builder::superscript(start, end),
                Self::Subscript => crate::types::builder::subscript(start, end),
            });
        }
    }
}

impl TableCell {
    /// The cell's Markdown text as [`Table::to_cell_grid`] writes it, with the span of each
    /// equation in that text and its scripts as annotations instead of tags.
    fn markdown_with_annotations(&self) -> CellMarkdown {
        let mut text = String::new();
        let mut math = Vec::new();
        let mut scripts = Vec::new();
        for paragraph in &self.paragraphs {
            if !paragraph.has_text() {
                continue;
            }
            let (paragraph_text, spans, paragraph_scripts) = paragraph.runs_to_markdown_with_annotations();
            if !text.is_empty() {
                text.push('\n');
            }
            let offset = text.len();
            text.push_str(&paragraph_text);
            math.extend(
                spans
                    .into_iter()
                    .map(|(range, display)| (range.start + offset..range.end + offset, display)),
            );
            scripts.extend(paragraph_scripts.into_iter().map(|mut annotation| {
                annotation.start += offset as u32;
                annotation.end += offset as u32;
                annotation
            }));
        }
        // A span opens and closes with `$`, so trimming never cuts one; it only moves.
        let leading = text.len() - text.trim_start().len();
        for (range, _) in &mut math {
            *range = range.start - leading..range.end - leading;
        }
        let trimmed = text.trim();
        // A script's own leading or trailing whitespace can be trimmed; the script keeps the rest.
        let kept = |offset: u32| (offset as usize).saturating_sub(leading).min(trimmed.len()) as u32;
        scripts.retain_mut(|annotation| {
            annotation.start = kept(annotation.start);
            annotation.end = kept(annotation.end);
            annotation.start < annotation.end
        });
        (trimmed.to_string(), math, scripts)
    }

    /// An empty cell spanning `columns` grid columns. It stands for the columns a row leaves
    /// empty with `w:gridBefore`/`w:gridAfter`, so the row's real cells sit under the grid
    /// columns they belong to wherever the row's cells are laid out by their spans.
    fn grid_padding(columns: u32) -> Self {
        Self {
            paragraphs: Vec::new(),
            properties: Some(super::table::CellProperties {
                grid_span: Some(columns),
                ..Default::default()
            }),
            is_grid_padding: true,
        }
    }
}

/// One cell of a table and the grid rectangle it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellSpan {
    pub(crate) row: u32,
    pub(crate) col: u32,
    pub(crate) row_span: u32,
    pub(crate) col_span: u32,
}

impl Table {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The first row carries `w:trPr/w:tblHeader`, so the document declares it the header row.
    pub(crate) fn declares_header_row(&self) -> bool {
        self.rows
            .first()
            .and_then(|row| row.properties.as_ref())
            .is_some_and(|props| props.is_header)
    }

    /// The cells of this table by the grid rectangle each covers, or `None` when no `gridSpan` or
    /// `vMerge` merges any. A covered position has no entry. A `vMerge` run ends at the first row
    /// with no continuation cell of the same width in its column.
    pub(crate) fn merged_cell_spans(&self) -> Option<Vec<CellSpan>> {
        let mut spans: Vec<CellSpan> = Vec::new();
        // The `vMerge` cells the next row can continue, by first grid column.
        let mut open: AHashMap<u32, usize> = AHashMap::new();
        for (row, table_row) in (0u32..).zip(&self.rows) {
            let mut next_open = AHashMap::new();
            let mut col = 0u32;
            for cell in &table_row.cells {
                let properties = cell.properties.as_ref();
                let col_span = properties.and_then(|p| p.grid_span).unwrap_or(1).max(1);
                let v_merge = properties.and_then(|p| p.v_merge.as_ref());
                let single = |col, col_span| CellSpan {
                    row,
                    col,
                    row_span: 1,
                    col_span,
                };
                match v_merge {
                    Some(super::table::VerticalMerge::Continue) => {
                        match open.get(&col).copied().filter(|&at| spans[at].col_span == col_span) {
                            Some(at) => {
                                spans[at].row_span += 1;
                                next_open.insert(col, at);
                            }
                            None => spans.push(single(col, col_span)),
                        }
                    }
                    Some(super::table::VerticalMerge::Restart) => {
                        next_open.insert(col, spans.len());
                        spans.push(single(col, col_span));
                    }
                    // Padding stands for separate empty columns, not for one merged cell. ~keep
                    None if cell.is_grid_padding => {
                        spans.extend((col..col + col_span).map(|col| single(col, 1)));
                    }
                    None => spans.push(single(col, col_span)),
                }
                col += col_span;
            }
            open = next_open;
        }
        spans
            .iter()
            .any(|span| span.row_span > 1 || span.col_span > 1)
            .then_some(spans)
    }

    /// Build this table's cell grid, writing each `gridSpan`/`vMerge`-spanned cell once at
    /// its origin and leaving the columns and rows it covers blank.
    ///
    /// `render` extracts a paragraph's text (`runs_to_markdown` for Markdown output,
    /// `to_text` for plain text); it is the only difference between `to_markdown` and
    /// `to_plain_text`'s grids, so both share this builder (xberg-io/xberg#1549 — this is
    /// also the one grid `extractors/docx.rs`'s consumer-visible paths must match, instead
    /// of separately cloning a spanned cell's text into every covered column). ~keep
    pub(crate) fn to_cell_grid(&self, render: impl Fn(&Paragraph) -> String) -> Vec<Vec<String>> {
        self.layout_cells(|cell| {
            cell.paragraphs
                .iter()
                .filter(|paragraph| paragraph.has_text())
                .map(&render)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        })
    }

    /// `to_cell_grid(Paragraph::runs_to_markdown)` without script tags, with the span of each
    /// equation and a script annotation for each script in its cell's text. Both are located
    /// while the text is written, never found by scanning it.
    pub(crate) fn to_markdown_cell_grid_with_annotations(&self) -> Vec<Vec<CellMarkdown>> {
        self.layout_cells(TableCell::markdown_with_annotations)
    }

    /// Lay out one value per grid position: a cell's at its origin, the default in every column
    /// and row a `gridSpan`/`vMerge` cell covers.
    fn layout_cells<T: Default>(&self, value: impl Fn(&TableCell) -> T) -> Vec<Vec<T>> {
        let mut grid: Vec<Vec<T>> = Vec::new();
        for row in &self.rows {
            let mut row_values = Vec::new();
            for cell in &row.cells {
                let is_vmerge_continue = cell
                    .properties
                    .as_ref()
                    .is_some_and(|p| matches!(p.v_merge, Some(super::table::VerticalMerge::Continue)));

                row_values.push(if is_vmerge_continue { T::default() } else { value(cell) });

                let span = cell.properties.as_ref().and_then(|p| p.grid_span).unwrap_or(1);
                for _ in 1..span {
                    row_values.push(T::default());
                }
            }
            grid.push(row_values);
        }
        grid
    }

    /// Build the per-cell paragraph style ids for this table, in the exact layout
    /// [`Table::to_cell_grid`] produces.
    ///
    /// Same origin-once rule: a `gridSpan`/`vMerge` cell contributes its style at its origin and
    /// `None` in every column it covers, so this grid indexes cell-for-cell against the text grid
    /// and the two cannot drift apart. A cell takes the first style any of its paragraphs
    /// declares, which is the banner-row case GH#1587 is about -- a single heading-styled
    /// paragraph in a merged row-0 cell.
    ///
    /// Returns style *ids* (`"Heading2"`); resolving those to an outline level and a display name
    /// needs the document's `StyleCatalog`, which lives on the parser, not on `Table`. ~keep
    pub(crate) fn to_cell_style_grid(&self) -> Vec<Vec<Option<String>>> {
        let mut styles: Vec<Vec<Option<String>>> = Vec::new();
        for row in &self.rows {
            let mut row_styles = Vec::new();
            for cell in &row.cells {
                let is_vmerge_continue = cell
                    .properties
                    .as_ref()
                    .is_some_and(|p| matches!(p.v_merge, Some(super::table::VerticalMerge::Continue)));

                let style = if is_vmerge_continue {
                    None
                } else {
                    cell.paragraphs.iter().find_map(|p| p.style.clone())
                };
                row_styles.push(style);

                let span = cell.properties.as_ref().and_then(|p| p.grid_span).unwrap_or(1);
                for _ in 1..span {
                    row_styles.push(None);
                }
            }
            styles.push(row_styles);
        }
        styles
    }

    /// Render this table as a markdown table.
    ///
    /// Uses table row and cell properties to improve formatting:
    /// - Respects `RowProperties.is_header` to identify header rows
    /// - Handles `CellProperties.grid_span` to account for merged cells
    ///
    /// If no explicit header row is marked, treats the first row as the header.
    pub(crate) fn to_markdown(&self) -> String {
        if self.rows.is_empty() {
            return String::new();
        }

        // A raw newline would end the pipe row. ~keep
        let mut cells = self.to_cell_grid(Paragraph::runs_to_markdown);
        for cell in cells.iter_mut().flatten().filter(|cell| cell.contains('\n')) {
            *cell = cell.replace('\n', "<br>");
        }

        if cells.is_empty() {
            return String::new();
        }

        let num_cols = cells.iter().map(|r| r.len()).max().unwrap_or(0);
        if num_cols == 0 {
            return String::new();
        }

        let mut col_widths = vec![3usize; num_cols];
        for row in &cells {
            for (i, cell) in row.iter().enumerate() {
                col_widths[i] = col_widths[i].max(cell.len());
            }
        }

        let header_row_index = self
            .rows
            .iter()
            .position(|row| row.properties.as_ref().map(|p| p.is_header).unwrap_or(false))
            .unwrap_or(0);

        let mut md = String::new();

        for (row_idx, row) in cells.iter().enumerate() {
            md.push('|');
            for (i, cell) in row.iter().enumerate() {
                let width = col_widths.get(i).copied().unwrap_or(3);
                md.push_str(&format!(" {:width$} |", cell, width = width));
            }
            for i in row.len()..num_cols {
                let width = col_widths.get(i).copied().unwrap_or(3);
                md.push_str(&format!(" {:width$} |", "", width = width));
            }
            md.push('\n');

            if row_idx == header_row_index {
                md.push('|');
                for i in 0..num_cols {
                    let width = col_widths.get(i).copied().unwrap_or(3);
                    md.push_str(&format!(" {} |", "-".repeat(width)));
                }
                md.push('\n');
            }
        }

        md.trim_end().to_string()
    }

    /// Render this table as plain text with tab-separated cells.
    pub(crate) fn to_plain_text(&self) -> String {
        if self.rows.is_empty() {
            return String::new();
        }

        let cells = self.to_cell_grid(Paragraph::to_text);

        crate::extraction::cells_to_text(&cells)
    }
}

/// Context for tracking nested table parsing state.
///
/// Each level of table nesting gets its own context on the stack,
/// allowing arbitrary nesting depth (e.g. tables within table cells).
struct TableContext {
    table: Table,
    current_row: Option<TableRow>,
    current_cell: Option<TableCell>,
    paragraph: Option<Paragraph>,
    /// Ordinal of the most recently opened `<w:tr>` in this table (0 before the first
    /// row opens), incremented on every `<w:tr>` `Event::Start`.
    ///
    /// Together with [`Self::cell_ordinal`], lets a page-break handler firing inside a
    /// cell identify which row *and which cell of that row* it belongs to, so a
    /// `lastRenderedPageBreak` hint Word duplicated into another cell of the same
    /// straddling row can be recognized as an echo of the same physical break — while a
    /// row deep enough that one cell alone spans several page breaks still counts each
    /// of that cell's own hints separately (#1592).
    row_ordinal: u32,
    /// Ordinal of the most recently opened `<w:tc>` in this table (0 before the first
    /// cell opens), incremented on every `<w:tc>` `Event::Start`. Monotonic across the
    /// whole table, not reset per row, so every cell instance gets a distinct id. See
    /// [`Self::row_ordinal`].
    cell_ordinal: u32,
    /// `w:gridAfter` of the open row, padded in when the row closes.
    pending_grid_after: u32,
    /// The open row carries `w:trPr/w:del` (a tracked row deletion); it is dropped when it closes.
    pending_row_deleted: bool,
    /// The open cell carries `w:tcPr/w:cellDel` (a tracked cell deletion); it is dropped when it
    /// closes.
    pending_cell_deleted: bool,
    /// Cells dropped from the open row for a tracked cell deletion.
    row_deleted_cells: u32,
    /// Cells kept in the open row.
    row_live_cells: u32,
    /// Indices in `table.rows` of rows that lost a cell; at `</w:tbl>` those still narrower than
    /// the table are padded to its width.
    rows_with_deleted_cells: Vec<usize>,
    /// `PageBreakState::text_since_break` when the open deleted row began, restored when it is
    /// dropped so its discarded text cannot make a later live hint look new.
    text_since_break_before_deleted_row: bool,
    /// The same restore point for an open deleted cell.
    text_since_break_before_deleted_cell: bool,
    /// Note references read in this table's cells, in reading order.
    note_refs: Vec<NoteRef>,
}

impl TableContext {
    /// The open row or cell is a tracked deletion, so what it holds is not kept.
    /// Pad each row that lost a deleted cell out to the widest row, so a cell deleted from one
    /// row leaves it as wide as its neighbours while a column deleted from every row leaves no
    /// empty column behind.
    fn pad_rows_with_deleted_cells(
        &mut self,
        budget: &mut SecurityBudget,
        retained: bool,
    ) -> Result<(), SecurityError> {
        let width = |row: &TableRow| -> u32 {
            row.cells
                .iter()
                .map(|c| c.properties.as_ref().and_then(|p| p.grid_span).unwrap_or(1))
                .fold(0u32, u32::saturating_add)
        };
        let table_width = self.table.rows.iter().map(width).max().unwrap_or(0);
        for &index in &self.rows_with_deleted_cells {
            let row = &mut self.table.rows[index];
            let missing = table_width - width(row);
            if missing > 0 {
                budget.add_cells(missing as usize)?;
                row.cells.push(TableCell::grid_padding(missing));
            }
        }
        // The extractor pads the rows of a retained table it reads as merged to the widest row, so
        // those cells count too. A nested table is flattened into paragraphs and is never padded.
        let merged = retained && self.table.merged_cell_spans().is_some();
        if merged {
            let missing = self
                .table
                .rows
                .iter()
                .map(|row| u64::from(table_width - width(row)))
                .sum::<u64>();
            budget.add_cells(usize::try_from(missing).unwrap_or(usize::MAX))?;
        }
        Ok(())
    }

    fn in_deleted_content(&self) -> bool {
        self.pending_row_deleted || self.pending_cell_deleted
    }

    fn new() -> Self {
        Self {
            table: Table::new(),
            current_row: None,
            current_cell: None,
            paragraph: None,
            row_ordinal: 0,
            cell_ordinal: 0,
            pending_grid_after: 0,
            pending_row_deleted: false,
            pending_cell_deleted: false,
            row_deleted_cells: 0,
            row_live_cells: 0,
            rows_with_deleted_cells: Vec::new(),
            text_since_break_before_deleted_row: false,
            text_since_break_before_deleted_cell: false,
            note_refs: Vec::new(),
        }
    }
}

mod field_instructions;
mod hyperlink_occurrence;
mod references;
use field_instructions::FieldInstructions;
use hyperlink_occurrence::ExplicitHyperlink;
use references::{DocumentReferences, DroppedReferences};
pub(super) use references::{Place, StoryReferences};

pub(crate) type BodyHyperlinks = AHashMap<usize, Vec<Range<usize>>>;

/// Whether the current content is deleted with a `w:del` around it or with its table row or cell.
fn in_deletion(deletion_depth: usize, table_stack: &[TableContext]) -> bool {
    deletion_depth > 0 || table_stack.iter().any(TableContext::in_deleted_content)
}

#[derive(Clone, Copy)]
enum ParsedStory {
    Body,
    HeaderFooter,
    NoteOrComment,
}

impl ParsedStory {
    fn keep_text_box_in_run(self, drawing: &super::drawing::Drawing, run: Option<&mut Run>) {
        if matches!(self, Self::Body) {
            return;
        }
        let Some((run, text)) = run.zip(
            drawing
                .text_box_content
                .as_deref()
                .filter(|text| !text.trim().is_empty()),
        ) else {
            return;
        };
        // Non-body consumers emit the runs, while their drawings are retained for image collection.
        run.text.push('\n');
        run.text.push_str(text);
        run.text.push('\n');
    }
}

/// Output of [`DocxParser::parse_body_elements`], the element-dispatch loop shared by
/// the main document body, headers/footers, and footnotes/endnotes (#85).
///
/// Callers pick the fields relevant to their content type; e.g. `HeaderFooter` only
/// keeps `paragraphs`/`tables`, while `Note` keeps just `paragraphs` (any top-level
/// table content is flattened into it, matching how a table nested in a table cell
/// is already flattened elsewhere in this parser).
#[derive(Debug, Default)]
struct BodyParseOutputs {
    hyperlinks: BodyHyperlinks,
    paragraphs: Vec<Paragraph>,
    note_refs_by_paragraph: AHashMap<usize, Vec<NoteRef>>,
    note_refs_by_table: AHashMap<usize, Vec<NoteRef>>,
    note_numbers: NoteNumbers,
    /// The notes and comments this content refers to, see [`DocumentReferences`].
    references: StoryReferences,
    tables: Vec<Table>,
    drawings: Vec<super::drawing::Drawing>,
    elements: Vec<DocumentElement>,
    sections: Vec<ParsedSection>,
    /// True when a malformed placement made section-to-element ownership ambiguous.
    ambiguous_sections: bool,
    revisions: Vec<crate::types::revisions::DocumentRevision>,
    /// `w:id` values from `w:commentReference` markers encountered in this content,
    /// for validation against `word/comments.xml` (#82).
    comment_ref_ids: Vec<String>,
}

/// Section properties plus the exclusive end of the element range they govern.
///
/// Word stores a section's properties at its end: either inside the final
/// paragraph's `w:pPr`, or as the final body-level `w:sectPr`. Keeping that
/// endpoint lets post-parse layout heuristics select the section actually in
/// force without exposing a rendering-only marker in [`DocumentElement`].
#[derive(Debug)]
struct ParsedSection {
    properties: super::section::SectionProperties,
    end_element_index: Option<usize>,
}

/// Apply run-level formatting from run property child elements.
///
/// Handles `<w:b>`, `<w:i>`, `<w:u>`, `<w:strike>`, `<w:dstrike>`,
/// `<w:vertAlign>`, `<w:sz>`, `<w:color>`, and `<w:highlight>`.
/// Works for both `Event::Start` and `Event::Empty` events. `direct_strike` records the
/// strikethrough the run sets itself, which its styles do not override.
fn apply_run_formatting(e: &BytesStart, current_run: &mut Option<Run>, direct_strike: &mut Strike) {
    if let Some(run) = current_run {
        match e.name().as_ref() {
            "w:b" => run.bold = is_format_enabled(e),
            "w:i" => run.italic = is_format_enabled(e),
            "w:u" => run.underline = is_format_enabled(e),
            "w:strike" | "w:dstrike" => {
                direct_strike.record(e);
                run.strikethrough = direct_strike.on();
            }
            "w:vertAlign" => {
                if let Some(val) = get_val_attr_string(e) {
                    match val.as_str() {
                        "subscript" => {
                            run.subscript = true;
                            run.superscript = false;
                        }
                        "superscript" => {
                            run.superscript = true;
                            run.subscript = false;
                        }
                        _ => {
                            run.subscript = false;
                            run.superscript = false;
                        }
                    }
                }
            }
            "w:sz" => {
                if let Some(val) = get_val_attr(e) {
                    run.font_size = Some(val as u32);
                }
            }
            "w:color" => {
                if let Some(val) = get_val_attr_string(e)
                    && val != "auto"
                    && val.len() == 6
                    && val.chars().all(|c| c.is_ascii_hexdigit())
                {
                    run.font_color = Some(val);
                }
            }
            "w:highlight" => {
                if let Some(val) = get_val_attr_string(e) {
                    const VALID_HIGHLIGHTS: &[&str] = &[
                        "yellow",
                        "green",
                        "cyan",
                        "magenta",
                        "blue",
                        "red",
                        "darkBlue",
                        "darkCyan",
                        "darkGreen",
                        "darkMagenta",
                        "darkRed",
                        "darkYellow",
                        "darkGray",
                        "lightGray",
                        "black",
                        "none",
                    ];
                    if VALID_HIGHLIGHTS.contains(&val.as_str()) {
                        run.highlight = Some(val);
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_run_property_change(e: &BytesStart, changes: &mut Vec<crate::types::revisions::PropertyChange>) {
    let (name, from) = match e.name().as_ref() {
        "w:b" => ("bold", Some(is_format_enabled(e).to_string())),
        "w:i" => ("italic", Some(is_format_enabled(e).to_string())),
        "w:u" => ("underline", Some(is_format_enabled(e).to_string())),
        "w:strike" | "w:dstrike" => ("strikethrough", Some(is_format_enabled(e).to_string())),
        "w:vertAlign" => ("vertical_align", get_val_attr_string(e)),
        "w:sz" => ("font_size", get_val_attr(e).map(|v| v.to_string())),
        "w:color" => ("font_color", get_val_attr_string(e)),
        "w:highlight" => ("highlight", get_val_attr_string(e)),
        _ => return,
    };

    if let Some(change) = changes.iter_mut().find(|change| change.name == name) {
        change.from = from;
        return;
    }

    changes.push(crate::types::revisions::PropertyChange {
        name: name.to_string(),
        from,
        to: None,
    });
}

fn run_property_value(run: &Run, name: &str) -> Option<String> {
    match name {
        "bold" => Some(run.bold.to_string()),
        "italic" => Some(run.italic.to_string()),
        "underline" => Some(run.underline.to_string()),
        "strikethrough" => Some(run.strikethrough.to_string()),
        "vertical_align" => {
            if run.subscript {
                Some("subscript".to_string())
            } else if run.superscript {
                Some("superscript".to_string())
            } else {
                None
            }
        }
        "font_size" => run.font_size.map(|v| v.to_string()),
        "font_color" => run.font_color.clone(),
        "highlight" => run.highlight.clone(),
        _ => None,
    }
}

fn push_current_run_property_changes(run: &Run, changes: &mut Vec<crate::types::revisions::PropertyChange>) {
    let current_properties = [
        ("bold", run.bold.then_some("true".to_string())),
        ("italic", run.italic.then_some("true".to_string())),
        ("underline", run.underline.then_some("true".to_string())),
        ("strikethrough", run.strikethrough.then_some("true".to_string())),
        (
            "vertical_align",
            if run.subscript {
                Some("subscript".to_string())
            } else if run.superscript {
                Some("superscript".to_string())
            } else {
                None
            },
        ),
        ("font_size", run.font_size.map(|v| v.to_string())),
        ("font_color", run.font_color.clone()),
        ("highlight", run.highlight.clone()),
    ];

    for (name, to) in current_properties {
        let Some(to) = to else {
            continue;
        };
        if changes.iter().any(|change| change.name == name) {
            continue;
        }
        changes.push(crate::types::revisions::PropertyChange {
            name: name.to_string(),
            from: None,
            to: Some(to),
        });
    }
}

/// A run's strikethrough before and after a tracked format change, each with the styles
/// that version uses counted.
#[derive(Debug, Clone, Copy)]
struct StrikeChange {
    from: bool,
    to: bool,
}

impl StrikeChange {
    /// `old` and `new` are each version's own strikethrough and character style.
    fn between(
        toggles: &super::style_toggles::StyleToggles,
        paragraph_style: Option<&str>,
        old: (Strike, Option<&str>),
        new: (Strike, Option<&str>),
    ) -> Self {
        Self {
            from: old.0.resolved(toggles, paragraph_style, old.1),
            to: new.0.resolved(toggles, paragraph_style, new.1),
        }
    }
}

/// Strikethrough is reported from `strikethrough`, the two resolved values, and only when
/// they differ: a style can strike a run through with nothing on the run itself, and a style
/// both versions use changes nothing.
fn finalize_run_property_changes(
    mut changes: Vec<crate::types::revisions::PropertyChange>,
    current_run: Option<&Run>,
    strikethrough: StrikeChange,
) -> Vec<crate::types::revisions::PropertyChange> {
    const STRIKETHROUGH: &str = "strikethrough";
    if let Some(run) = current_run {
        for change in &mut changes {
            change.to = run_property_value(run, &change.name);
        }
        let recorded = changes.iter().position(|change| change.name == STRIKETHROUGH);
        push_current_run_property_changes(run, &mut changes);
        let position = recorded
            .or_else(|| changes.iter().position(|change| change.name == STRIKETHROUGH))
            .unwrap_or(changes.len());
        changes.retain(|change| change.name != STRIKETHROUGH);
        if strikethrough.from != strikethrough.to {
            changes.insert(
                position.min(changes.len()),
                crate::types::revisions::PropertyChange {
                    name: STRIKETHROUGH.to_string(),
                    // An old version that says nothing about a strikethrough it lacks has none to name.
                    from: (recorded.is_some() || strikethrough.from).then(|| strikethrough.from.to_string()),
                    to: Some(strikethrough.to.to_string()),
                },
            );
        }
    }

    changes.into_iter().filter(|change| change.from != change.to).collect()
}

fn push_format_revision(
    revisions: &mut Vec<crate::types::revisions::DocumentRevision>,
    attrs: (Option<String>, Option<String>, Option<String>),
    property_changes: Vec<crate::types::revisions::PropertyChange>,
    current_run: Option<&Run>,
    strikethrough: StrikeChange,
    current_paragraph_index: usize,
    revision_id_counter: &mut usize,
) {
    let (id_opt, author, timestamp) = attrs;
    let revision_id = id_opt.unwrap_or_else(|| {
        let fallback = format!("docx-fmt-{}", *revision_id_counter);
        *revision_id_counter += 1;
        fallback
    });

    revisions.push(crate::types::revisions::DocumentRevision {
        revision_id,
        author,
        timestamp,
        kind: crate::types::revisions::RevisionKind::FormatChange,
        anchor: Some(crate::types::revisions::RevisionAnchor::Paragraph {
            index: current_paragraph_index,
        }),
        delta: crate::types::revisions::RevisionDelta {
            property_changes: finalize_run_property_changes(property_changes, current_run, strikethrough),
            ..Default::default()
        },
    });
}

/// Copy numbering a paragraph inherits from its style onto the paragraph itself.
///
/// A paragraph is recognised as a list item through `Paragraph::numbering_id`, and
/// two separate readers ask that question: the markdown rendering in this module,
/// and the document-structure node builder in `extractors/docx.rs`. Resolving the
/// inheritance once, here, is what keeps the two answers the same; resolving it at
/// either reader would fix one and leave the other emitting plain paragraphs.
///
/// Word lets a style own the numbering reference rather than the paragraph, which
/// is how the built-in `List Bullet` and `List Number` styles work, so a list
/// authored with them carries no `w:numPr` in `document.xml` at all.
fn apply_style_numbering(catalog: &super::styles::StyleCatalog, document: &mut Document) {
    fn fill(catalog: &super::styles::StyleCatalog, paragraphs: &mut [Paragraph]) {
        for para in paragraphs {
            if para.numbering_id.is_some() {
                continue;
            }
            let Some(style_id) = para.style.as_deref() else {
                continue;
            };
            let Some((numbering_id, level)) = resolve_style_numbering(catalog, style_id) else {
                continue;
            };
            para.numbering_id = Some(numbering_id);
            para.numbering_level = Some(para.numbering_level.unwrap_or(level));
        }
    }

    fn fill_tables(catalog: &super::styles::StyleCatalog, tables: &mut [Table]) {
        for table in tables {
            for row in &mut table.rows {
                for cell in &mut row.cells {
                    fill(catalog, &mut cell.paragraphs);
                }
            }
        }
    }

    fill(catalog, &mut document.paragraphs);
    fill_tables(catalog, &mut document.tables);
    for header_footer in document.headers.iter_mut().chain(document.footers.iter_mut()) {
        fill(catalog, &mut header_footer.paragraphs);
        fill_tables(catalog, &mut header_footer.tables);
    }
    for note in document.footnotes.iter_mut().chain(document.endnotes.iter_mut()) {
        fill(catalog, &mut note.paragraphs);
    }
    for comment in &mut document.comments {
        fill(catalog, &mut comment.paragraphs);
    }
}

/// Walk a style's `basedOn` chain for the first numbering reference it carries.
///
/// The level is defaulted to 0 when the style sets `w:numId` without `w:ilvl`, which
/// is the common shape and is how Word reads it. That default is load-bearing:
/// `Paragraph::to_markdown` needs both values before it treats a paragraph as a list
/// item, so inheriting the id alone would change nothing.
///
/// The chain is bounded at 20 like `resolve_heading_level`, for the same cycles.
fn resolve_style_numbering(catalog: &super::styles::StyleCatalog, style_id: &str) -> Option<(i64, i64)> {
    let mut current_id = Some(style_id);
    let mut visited = 0;
    while let Some(id) = current_id {
        if visited > 20 {
            break;
        }
        visited += 1;
        let style_def = catalog.styles.get(id)?;
        if let Some(numbering_id) = style_def.paragraph_properties.numbering_id {
            let level = style_def
                .paragraph_properties
                .numbering_level
                .map(clamp_numbering_level)
                .unwrap_or(0);
            return Some((numbering_id, level));
        }
        current_id = style_def.based_on.as_deref();
    }
    None
}

/// Maximum indentation depth honoured for a `w:ilvl` (list nesting level).
///
/// Word's own list-formatting UI caps nesting at 9 levels (`w:ilvl` 0-8); this is also
/// the practical ceiling for `Paragraph::to_markdown`'s two-space-per-level indent and
/// for the internal-document builder's per-level `push_list` loop
/// (`extractors/docx.rs::build_internal_document`). `w:ilvl` is a bare `.parse::<i64>()`
/// of document-controlled text with no sign check or upper bound, so without this clamp
/// a crafted `w:val="-1"` turns into `usize::MAX` in the indent's `"  ".repeat(level as
/// usize)` (capacity-overflow panic), and `w:val="10000000000"` turns into a ~20 GB
/// allocation attempt (uncatchable `handle_alloc_error` abort) or, via the list-depth
/// loop, billions of `push_list` calls.
const MAX_LIST_NESTING_LEVEL: i64 = 8;

/// Clamp a raw `w:ilvl` value into the plausible `0..=MAX_LIST_NESTING_LEVEL` range.
///
/// A negative or absurdly large indentation level is malformed input, not a list depth
/// to be honoured verbatim: this clamps rather than rejecting the whole paragraph, so a
/// document with one garbage `w:ilvl` still extracts its text and list structure (just
/// pinned to the nearest valid depth), matching the crate's "preserve partial results on
/// failure" extraction-safety rule instead of discarding an otherwise-good paragraph.
fn clamp_numbering_level(level: i64) -> i64 {
    level.clamp(0, MAX_LIST_NESTING_LEVEL)
}

/// Byte range of `text` with its leading and trailing blank lines removed, keeping the
/// indentation of the first content line intact.
///
/// `Paragraph::to_markdown` encodes list nesting depth as leading spaces
/// (`"  ".repeat(level)`), so the blanket `trim_start` this replaced silently flattened
/// any list whose first item was also the document's first line: a list starting at
/// `w:ilvl="8"` rendered with zero indentation while the same list preceded by one
/// ordinary paragraph rendered with all sixteen spaces.
pub(crate) fn blank_line_trim_range(text: &str) -> (usize, usize) {
    let end = text.trim_end().len();
    let head = &text[..end];
    let start = head
        .char_indices()
        .find(|(_, character)| !character.is_whitespace())
        .map_or(end, |(index, _)| {
            head[..index].rfind('\n').map_or(0, |newline| newline + 1)
        });
    (start, end)
}

/// `text` with its leading and trailing blank lines removed, preserving the first
/// content line's indentation. See [`blank_line_trim_range`].
pub(crate) fn trim_blank_lines(text: &str) -> &str {
    let (start, end) = blank_line_trim_range(text);
    &text[start..end]
}

/// Apply paragraph-level properties from a `<w:pStyle>`, `<w:ilvl>`, or `<w:numId>` element.
///
/// Resolves the correct paragraph (table context vs top-level) automatically.
fn apply_paragraph_property(
    e: &BytesStart,
    table_stack: &mut [TableContext],
    current_paragraph: &mut Option<Paragraph>,
) {
    let para = if let Some(ctx) = table_stack.last_mut() {
        ctx.paragraph.as_mut()
    } else {
        current_paragraph.as_mut()
    };

    if let Some(para) = para {
        match e.name().as_ref() {
            "w:pStyle" => para.style = get_val_attr_string(e),
            "w:ilvl" => para.numbering_level = get_val_attr(e).map(clamp_numbering_level),
            "w:numId" => para.numbering_id = get_val_attr(e),
            _ => {}
        }
    }
}

/// Push a run into whichever paragraph is currently open: a table cell's last
/// paragraph, an in-progress table-cell paragraph, or the top-level paragraph.
/// Shared by math-formula runs and by the `</w:r>` end-tag handler.
fn push_run_to_current(table_stack: &mut [TableContext], current_paragraph: &mut Option<Paragraph>, run: Run) {
    if let Some(ctx) = table_stack.last_mut() {
        if let Some(ref mut para) = ctx.paragraph {
            para.add_run(run);
        } else if let Some(ref mut cell) = ctx.current_cell {
            if cell.paragraphs.is_empty() {
                cell.paragraphs.push(Paragraph::new());
            }
            if let Some(para) = cell.paragraphs.last_mut() {
                para.add_run(run);
            }
        }
    } else if let Some(para) = current_paragraph {
        para.add_run(run);
    }
}

/// Handle a `<w:fldChar>` event (identical whether it arrives as `Event::Start` or
/// `Event::Empty`; `w:fldChar` never has children).
///
/// Tracks the begin/separate/end field-character state machine and, on `separate`,
/// extracts a `HYPERLINK` field's URL from the instruction text accumulated in
/// `field_instruction` so the following result run(s) pick it up via
/// `current_hyperlink_url`, the same mechanism `<w:hyperlink>` uses (#88, #239).
fn apply_fld_char(
    e: &BytesStart,
    in_field_instruction: &mut bool,
    field_instruction: &mut String,
    current_hyperlink_url: &mut Option<String>,
    field_hyperlink_stack: &mut Vec<Option<String>>,
    toc: &mut TocState,
) {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == "w:fldCharType" {
            match attr.value.as_ref() {
                "begin" => {
                    *in_field_instruction = true;
                    field_instruction.clear();
                    toc.field_begin();
                }
                "separate" => {
                    *in_field_instruction = false;
                    toc.field_separate(field_instruction);
                    let url = hyperlink_field_target(field_instruction);
                    field_hyperlink_stack.push(current_hyperlink_url.clone());
                    if url.is_some() {
                        *current_hyperlink_url = url;
                    }
                }
                "end" => {
                    *in_field_instruction = false;
                    toc.field_end();
                    // The field around this one goes on, and its result has nothing to do with this one.
                    field_instruction.clear();
                    if let Some(saved) = field_hyperlink_stack.pop() {
                        *current_hyperlink_url = saved;
                    }
                }
                _ => {}
            }
        }
    }
}

/// The `w:id` of a note, a comment or a reference to one, as an XML reader gives it: `&#55;` is `7`.
pub(super) fn reference_id(e: &BytesStart) -> Option<String> {
    let id = e.attributes().flatten().find(|attr| attr.key.as_ref() == "w:id")?;
    id.normalized_value(quick_xml::XmlVersion::Explicit1_0)
        .ok()
        .map(std::borrow::Cow::into_owned)
}

/// Add the note that a `w:footnoteReference` or `w:endnoteReference` refers to, and its marker to the
/// open run. Returns whether there is a marker.
fn apply_note_reference(
    e: &BytesStart,
    place: Place,
    current_run: &mut Option<Run>,
    table_stack: &mut [TableContext],
    paragraph_index: Option<usize>,
    out: &mut BodyParseOutputs,
) -> bool {
    let (Some(run), Some(id)) = (current_run, reference_id(e)) else {
        return false;
    };
    // A reference in the body always points at a real note; id 1 is Word's first one (see
    // `parse_notes`).
    if id == "-1" || id == "0" {
        return false;
    }
    let note_type = if e.name().as_ref() == "w:endnoteReference" {
        NoteType::Endnote
    } else {
        NoteType::Footnote
    };
    out.references.add_note(note_type, &id, place);
    let recorded = place == Place::Kept && (!table_stack.is_empty() || paragraph_index.is_some());
    let label = if recorded {
        out.note_numbers.number(note_type, &id).to_string()
    } else {
        id.clone()
    };
    let marker_start = run.text.len();
    run.text.push_str(&format!("[^{label}]"));
    if recorded {
        run.note_marker_ranges.push(marker_start..run.text.len());
        let note_ref = NoteRef { id, note_type };
        if let Some(ctx) = table_stack.last_mut() {
            ctx.note_refs.push(note_ref);
        } else if let Some(index) = paragraph_index {
            out.note_refs_by_paragraph.entry(index).or_default().push(note_ref);
        }
    }
    true
}

/// Add the comment that a `w:commentReference` refers to, and its marker to the open run unless both
/// are deleted.
fn apply_comment_reference(e: &BytesStart, place: Place, current_run: &mut Option<Run>, out: &mut BodyParseOutputs) {
    let Some(id) = reference_id(e) else {
        return;
    };
    out.references.add_comment(&id, place);
    if place == Place::Deleted {
        return;
    }
    if let Some(run) = current_run {
        run.text.push_str(&format!("[cmt:{id}]"));
    }
    out.comment_ref_ids.push(id);
}

/// How many complex fields (`w:fldChar`) are open: those that began in kept content, and those that
/// began in content that is read but not kept, such as a tracked deletion. The latter must not act on
/// the text around them.
#[derive(Debug, Default, Clone)]
struct OpenFields {
    kept: usize,
    dropped: usize,
}

impl OpenFields {
    /// Follow a `w:fldChar`, and return whether it belongs to a field that is not kept.
    ///
    /// A field can miss its end, or have it outside the deletion it began in. So a separator or end
    /// belongs to a field that began in the same kind of content, and only without one to the other
    /// kind.
    fn is_dropped(&mut self, e: &BytesStart, in_dropped_content: bool) -> bool {
        let field_char = e
            .attributes()
            .flatten()
            .find(|attr| attr.key.as_ref() == "w:fldCharType");
        let field_char = field_char.as_ref().map(|attr| attr.value.as_ref());
        let is_dropped = match (field_char, in_dropped_content) {
            (Some("begin"), _) => in_dropped_content,
            (_, true) => self.dropped > 0 || self.kept == 0,
            (_, false) => self.dropped > 0 && self.kept == 0,
        };
        let open = if is_dropped { &mut self.dropped } else { &mut self.kept };
        match field_char {
            Some("begin") => *open += 1,
            Some("end") => *open = open.saturating_sub(1),
            _ => {}
        }
        is_dropped
    }
}

/// `w:sdtPr/w:docPartObj/w:docPartGallery/@w:val` value that marks a structured
/// document tag as a Word-generated table of contents.
const TOC_DOC_PART_GALLERY: &str = "Table of Contents";

/// Bookmark Word writes to remember the last edit position. Never a link target.
const GO_BACK_BOOKMARK: &str = "_GoBack";

/// True when a field instruction is a table-of-contents field (`TOC \o "1-3" \h \z \u`).
///
/// Only the leading keyword is matched: the switches vary per document and carry no
/// membership information. `TOA` (table of authorities) and `TC` (a TOC *entry* marker
/// placed on the target, not on the entry) are deliberately not matched.
fn is_toc_field_instruction(instruction: &str) -> bool {
    instruction
        .split_whitespace()
        .next()
        .is_some_and(|keyword| keyword.eq_ignore_ascii_case("TOC"))
}

/// Tracks whether the element-dispatch loop is currently inside a table of contents.
///
/// Word marks a generated TOC two independent ways, and normally emits both:
///
/// - a `w:sdt` structured document tag whose `w:sdtPr/w:docPartObj/w:docPartGallery`
///   has `w:val="Table of Contents"` — the reliable marker when present;
/// - a `TOC` field code, written either as `w:fldSimple/@w:instr` or as the
///   `w:fldChar` begin/separate/end triple with the instruction in `w:instrText` —
///   the only marker for a TOC that is not wrapped in an `sdt`.
///
/// The field-code form needs real nesting bookkeeping: a TOC field's *result* contains
/// one nested `PAGEREF` field per entry, so the region must close on the TOC field's own
/// `end`, not on the first `end` that arrives.
#[derive(Debug, Default)]
struct TocState {
    /// One entry per currently-open `w:sdt`; `true` once its gallery said TOC.
    sdt_stack: Vec<bool>,
    /// Number of `true` entries in `sdt_stack`, so [`Self::active`] stays O(1).
    open_toc_sdts: usize,
    /// One entry per currently-open `w:fldSimple`; `true` when its instruction is TOC.
    fld_simple_stack: Vec<bool>,
    /// Number of `true` entries in `fld_simple_stack`.
    open_toc_fld_simple: usize,
    /// Current `w:fldChar` begin/end nesting depth.
    field_depth: usize,
    /// `field_depth` of the TOC field code currently open, if any.
    toc_field_depth: Option<usize>,
}

impl TocState {
    /// True when content parsed right now belongs to a table of contents.
    fn active(&self) -> bool {
        self.open_toc_sdts > 0 || self.open_toc_fld_simple > 0 || self.toc_field_depth.is_some()
    }

    fn open_sdt(&mut self) {
        self.sdt_stack.push(false);
    }

    fn close_sdt(&mut self) {
        if self.sdt_stack.pop() == Some(true) {
            self.open_toc_sdts = self.open_toc_sdts.saturating_sub(1);
        }
    }

    /// Apply a `w:docPartGallery` to the innermost open `w:sdt`.
    fn apply_doc_part_gallery(&mut self, e: &BytesStart) {
        let is_toc = get_val_attr_string(e).is_some_and(|val| val.trim().eq_ignore_ascii_case(TOC_DOC_PART_GALLERY));
        if !is_toc {
            return;
        }
        if let Some(flag) = self.sdt_stack.last_mut()
            && !*flag
        {
            *flag = true;
            self.open_toc_sdts += 1;
        }
    }

    fn open_fld_simple(&mut self, instruction: Option<&str>) {
        let is_toc = instruction.is_some_and(is_toc_field_instruction);
        self.fld_simple_stack.push(is_toc);
        if is_toc {
            self.open_toc_fld_simple += 1;
        }
    }

    fn close_fld_simple(&mut self) {
        if self.fld_simple_stack.pop() == Some(true) {
            self.open_toc_fld_simple = self.open_toc_fld_simple.saturating_sub(1);
        }
    }

    fn field_begin(&mut self) {
        self.field_depth += 1;
    }

    /// A field's instruction is complete at `separate`; that is where the result
    /// content starts, so that is where a TOC region opens.
    fn field_separate(&mut self, instruction: &str) {
        if self.toc_field_depth.is_none() && is_toc_field_instruction(instruction) {
            self.toc_field_depth = Some(self.field_depth);
        }
    }

    fn field_end(&mut self) {
        if self.toc_field_depth == Some(self.field_depth) {
            self.toc_field_depth = None;
        }
        self.field_depth = self.field_depth.saturating_sub(1);
    }
}

/// Content controls (`w:sdt`) that still show their placeholder.
///
/// An empty content control holds Word's prompt ("Click or tap here to enter text.") and
/// flags it with `w:sdtPr/w:showingPlcHdr`. The prompt is not document content, so what
/// such a control's `w:sdtContent` holds is read but not kept, as for a `w:moveFrom`
/// source. Shared with the text box collector in `drawing.rs`.
#[derive(Debug, Default)]
pub(super) struct PlaceholderState {
    /// One entry per open `w:sdt`; `true` once its `w:sdtPr` holds `w:showingPlcHdr`.
    sdt_stack: Vec<bool>,
    /// One entry per open `w:sdtContent`; `true` when its control shows the placeholder.
    content_stack: Vec<bool>,
    /// Number of `true` entries in `content_stack`.
    hidden_contents: usize,
}

impl PlaceholderState {
    /// True while the content being read is a placeholder prompt.
    pub(super) fn active(&self) -> bool {
        self.hidden_contents > 0
    }

    pub(super) fn open_sdt(&mut self) {
        self.sdt_stack.push(false);
    }

    pub(super) fn close_sdt(&mut self) {
        self.sdt_stack.pop();
    }

    /// Apply a `w:showingPlcHdr` to the innermost open `w:sdt`. It is an on/off flag, so
    /// `w:val` "false", "0" or "off" turns it off and an absent `w:val` means on.
    pub(super) fn apply_showing_placeholder(&mut self, e: &BytesStart) {
        let shown = !matches!(get_val_attr_string(e).as_deref(), Some("false" | "0" | "off"));
        if shown && let Some(flag) = self.sdt_stack.last_mut() {
            *flag = true;
        }
    }

    pub(super) fn open_content(&mut self) {
        let hidden = self.sdt_stack.last().copied().unwrap_or(false);
        self.content_stack.push(hidden);
        if hidden {
            self.hidden_contents += 1;
        }
    }

    pub(super) fn close_content(&mut self) {
        if self.content_stack.pop() == Some(true) {
            self.hidden_contents = self.hidden_contents.saturating_sub(1);
        }
    }
}

/// Resolve whichever paragraph is currently open — a table cell's or the top-level one —
/// exactly as [`apply_paragraph_property`] does.
fn current_paragraph_mut<'a>(
    table_stack: &'a mut [TableContext],
    current_paragraph: &'a mut Option<Paragraph>,
) -> Option<&'a mut Paragraph> {
    if let Some(ctx) = table_stack.last_mut() {
        ctx.paragraph.as_mut()
    } else {
        current_paragraph.as_mut()
    }
}

/// Whether the open run is hidden text that the parse leaves out (#3440). Always `false`
/// when the parse keeps hidden text, which is when `hidden_text` is `None`.
fn run_is_hidden(
    hidden_text: Option<&super::hidden_text::HiddenText>,
    table_stack: &[TableContext],
    current_paragraph: &Option<Paragraph>,
    run: &super::hidden_text::RunVisibility,
) -> bool {
    hidden_text
        .is_some_and(|hidden_text| hidden_text.is_hidden(open_paragraph_style(table_stack, current_paragraph), run))
}

/// The style of the paragraph being read, in the innermost open table cell or the body.
fn open_paragraph_style<'a>(
    table_stack: &'a [TableContext],
    current_paragraph: &'a Option<Paragraph>,
) -> Option<&'a str> {
    let paragraph = match table_stack.last() {
        Some(ctx) => ctx.paragraph.as_ref(),
        None => current_paragraph.as_ref(),
    };
    paragraph.and_then(|paragraph| paragraph.style.as_deref())
}

/// Mark the open paragraph as part of a table of contents.
///
/// Called both when a paragraph opens inside an already-active TOC region and right
/// after a `w:fldChar` moves the parser into one: Word puts the TOC field's `begin`
/// inside the first entry's paragraph, so a check made only at `<w:p>` would miss it.
/// The flag is never cleared, which is what lets the *last* entry stay marked even
/// though its `</w:p>` arrives after the field's `end`.
fn mark_paragraph_in_toc(table_stack: &mut [TableContext], current_paragraph: &mut Option<Paragraph>) {
    if let Some(para) = current_paragraph_mut(table_stack, current_paragraph) {
        para.in_table_of_contents = true;
    }
}

/// Record a `w:bookmarkStart` on the open paragraph so internal `w:hyperlink w:anchor`
/// references — every entry of a generated TOC — have something to resolve against.
fn apply_bookmark_start(e: &BytesStart, table_stack: &mut [TableContext], current_paragraph: &mut Option<Paragraph>) {
    let Some(name) = e
        .attributes()
        .flatten()
        .find(|attr| attr.key.as_ref() == "w:name")
        .map(|attr| attr.value.to_string())
    else {
        return;
    };
    if name.is_empty() || name == GO_BACK_BOOKMARK {
        return;
    }
    if let Some(para) = current_paragraph_mut(table_stack, current_paragraph) {
        para.bookmarks.push(name);
    }
}

/// Page-break bookkeeping threaded through the `<w:br>` and `<w:lastRenderedPageBreak>`
/// handlers.
///
/// These fields are one piece of state: every handler that touches any of them touches
/// all of them, and they are only meaningful relative to one another.
#[derive(Debug, Default)]
struct PageBreakState {
    /// Breaks seen inside a table, flushed once the outermost `</w:tbl>` closes (#1419).
    pending_table: u32,
    /// Breaks seen after text in the current paragraph, flushed once its `</w:p>` closes.
    pending_paragraph: u32,
    /// Whether real text has been emitted since the last recorded break (#1416).
    ///
    /// Starts `true` so a break with nothing before it is still recorded.
    text_since_break: bool,
    /// `(table nesting depth, row ordinal, cell ordinal)` of the most recent table-scoped
    /// page break event seen — hint or authored, suppressed or recorded.
    ///
    /// Word writes `w:lastRenderedPageBreak` into *every* cell of a row that straddles a
    /// page boundary: one physical break, one hint per cell. [`push_or_defer_page_break`]
    /// treats a hint as that same duplicated echo — and skips it — only when it shares
    /// the *row* of this position but names a *different cell*; a hint that shares both
    /// the row and the cell (a row deep enough that one cell alone spans several breaks)
    /// is a genuinely new transition and still counts (#1592). Updated on every
    /// table-scoped break regardless of whether it was suppressed, so a chain of
    /// alternating duplicate/genuine hints across several cells of one row is tracked
    /// correctly. Cleared whenever `pending_table` is flushed, since the identity is only
    /// meaningful relative to the table currently being deferred.
    last_table_break: Option<(usize, u32, u32)>,
}

fn section_text_column_height_emu(section: &super::section::SectionProperties) -> Option<i64> {
    const EMUS_PER_TWIP: i64 = super::EMUS_PER_INCH / 1440;

    let page_height = i64::from(section.page_height_twips?);
    let top = i64::from(section.margins.top?);
    let bottom = i64::from(section.margins.bottom?);
    let usable_twips = page_height - top - bottom;
    (usable_twips > 0).then(|| usable_twips * EMUS_PER_TWIP)
}

/// Insert conservative page breaks where inline drawings alone cannot fit in
/// the text column of the section that owns them (#1559).
fn insert_missing_inline_drawing_page_breaks(
    elements: &mut Vec<DocumentElement>,
    drawings: &[super::drawing::Drawing],
    sections: &[ParsedSection],
    ambiguous_sections: bool,
) {
    if ambiguous_sections || sections.is_empty() {
        return;
    }

    let original = std::mem::take(elements);
    let Some(ends) = sections
        .iter()
        .map(|section| section.end_element_index)
        .collect::<Option<Vec<_>>>()
    else {
        *elements = original;
        return;
    };
    if ends.windows(2).any(|pair| pair[0] > pair[1]) || ends.last().is_some_and(|end| *end > original.len()) {
        *elements = original;
        return;
    }

    let mut rebuilt = Vec::with_capacity(original.len());
    let mut start = 0usize;
    for (section, end) in sections.iter().zip(ends) {
        let Some(capacity) = section_text_column_height_emu(&section.properties) else {
            rebuilt.extend_from_slice(&original[start..end]);
            start = end;
            continue;
        };

        let mut used_height = 0i64;
        for element in &original[start..end] {
            match element {
                DocumentElement::PageBreak => used_height = 0,
                DocumentElement::Drawing(index) => {
                    let height = drawings
                        .get(*index)
                        .filter(|drawing| matches!(drawing.drawing_type, super::drawing::DrawingType::Inline))
                        .and_then(|drawing| drawing.extent.as_ref())
                        .map(|extent| extent.cy)
                        .filter(|height| *height > 0);
                    if let Some(height) = height {
                        let next_height = used_height.saturating_add(height);
                        if used_height > 0 && next_height > capacity {
                            rebuilt.push(DocumentElement::PageBreak);
                            used_height = height;
                        } else {
                            used_height = next_height;
                        }
                    }
                }
                _ => {}
            }
            rebuilt.push(element.clone());
        }
        start = end;
    }
    rebuilt.extend_from_slice(&original[start..]);
    *elements = rebuilt;
}

/// Push a page-break marker, or defer it, depending on where it was encountered.
///
/// Inside a table it is always deferred to [`PageBreakState::pending_table`], flushed
/// once the outermost `</w:tbl>` closes and the table element has been pushed (#1419),
/// since a form feed cannot be written into the middle of a table that renders as a
/// single markdown block.
///
/// Word writes `w:lastRenderedPageBreak` into *every* cell of a row that straddles a
/// page boundary — one physical break, one hint per cell — so a table-deferred break
/// also carries a position: table nesting depth plus [`TableContext::row_ordinal`] and
/// [`TableContext::cell_ordinal`]. A *hint* (`is_hint = true`) that shares its row and
/// depth with [`PageBreakState::last_table_break`] but names a *different* cell is that
/// duplicated echo and is skipped; one that shares row, depth, *and* cell — a row deep
/// enough that a single cell alone spans several page breaks — is a genuinely new
/// transition and is not skipped. An authored `<w:br w:type="page"/>` (`is_hint =
/// false`) is never skipped this way — two deliberate breaks in the same row are
/// legitimate — but its position is still recorded so a later hint echoing it is
/// recognized (#1592).
///
/// Outside a table, `elements` only gains a `DocumentElement::Paragraph` entry for
/// the paragraph currently being parsed once its `</w:p>` closes — so a break
/// encountered before any text has been collected into that paragraph can be pushed
/// immediately (it correctly precedes the not-yet-pushed paragraph), but a break
/// encountered *after* text already collected in that same paragraph must not jump
/// ahead of its own paragraph's entry. That case is deferred to
/// [`PageBreakState::pending_paragraph`] and flushed right after the paragraph is
/// pushed, mirroring the table deferral above.
fn push_or_defer_page_break(
    table_stack: &[TableContext],
    current_run: Option<&Run>,
    current_paragraph: &Option<Paragraph>,
    elements: &mut Vec<DocumentElement>,
    page_breaks: &mut PageBreakState,
    is_hint: bool,
) {
    if table_stack.iter().any(TableContext::in_deleted_content) {
        return;
    }
    if let Some(row_context) = table_stack.last() {
        let position = (table_stack.len(), row_context.row_ordinal, row_context.cell_ordinal);
        let is_duplicate_row_hint = is_hint
            && page_breaks
                .last_table_break
                .is_some_and(|(depth, row, cell)| depth == position.0 && row == position.1 && cell != position.2);
        // Track the position of every table-scoped break seen, suppressed or not: a
        // duplicate hint in cell 2 must not hide a genuine later break in cell 3 behind
        // cell 1's stale position.
        page_breaks.last_table_break = Some(position);
        if is_duplicate_row_hint {
            // Word's per-cell echo of the row's break: the physical break was already
            // counted from a different cell of this same row.
            return;
        }
        page_breaks.pending_table += 1;
        return;
    }

    let paragraph_has_content = current_run.is_some_and(|run| !run.text.is_empty())
        || current_paragraph
            .as_ref()
            .is_some_and(|paragraph| !paragraph.runs.is_empty());

    if paragraph_has_content {
        page_breaks.pending_paragraph += 1;
    } else {
        elements.push(DocumentElement::PageBreak);
    }
}

/// Handle a `<w:br>` event (`Event::Start` or `Event::Empty`).
///
/// A `page`-type break outside a table records a `DocumentElement::PageBreak`; any
/// other break type (`column`, `textWrapping`, or no `w:type` at all) inserts a
/// newline into the current run instead (#224).
///
/// See [`push_or_defer_page_break`] for how (and when) the marker is placed relative
/// to its enclosing table or paragraph.
///
/// This is the author's own explicit break, so it is always recorded — unlike
/// `w:lastRenderedPageBreak` (see [`apply_last_rendered_page_break`]), it is never
/// suppressed as a duplicate.
fn apply_break(
    e: &BytesStart,
    table_stack: &[TableContext],
    current_run: &mut Option<Run>,
    current_paragraph: &Option<Paragraph>,
    elements: &mut Vec<DocumentElement>,
    page_breaks: &mut PageBreakState,
) {
    let mut is_page_break = false;
    for attr in e.attributes().flatten() {
        if attr.key.as_ref() == "w:type" && attr.value.as_ref() == "page" {
            is_page_break = true;
            break;
        }
    }

    if is_page_break {
        if table_stack.iter().any(TableContext::in_deleted_content) {
            return;
        }
        push_or_defer_page_break(
            table_stack,
            current_run.as_ref(),
            current_paragraph,
            elements,
            page_breaks,
            false,
        );
        page_breaks.text_since_break = false;
    } else if let Some(run) = current_run {
        run.text.push('\n');
    }
}

/// Handle a `w:tab` or `w:ptab` run element (`Event::Start` or `Event::Empty`): written
/// self-closing or as a start/end pair, either one stands for a tab character. A `w:tab`
/// that defines a tab stop under `w:pPr/w:tabs` comes before the paragraph's first run, so
/// there is no run to add to.
fn apply_tab(current_run: &mut Option<Run>, page_breaks: &mut PageBreakState) {
    if let Some(run) = current_run {
        run.text.push('\t');
        page_breaks.text_since_break = true;
    }
}

/// Handle a `<w:lastRenderedPageBreak/>` event (`Event::Start` or `Event::Empty`).
///
/// Word writes this hint at the start of the first run on a page *it* rendered —
/// including, redundantly, right after an authored `<w:br w:type="page"/>` that
/// already recorded the same transition (#1416). It is the only page-break signal
/// in documents Word paginated itself with no manual breaks at all, so it cannot be
/// dropped outright; instead, it is only recorded when real text has been emitted
/// since the previous break, which is exactly the case where it is *not* a redundant
/// echo of a break already counted.
///
/// Inside a table, Word additionally repeats this same hint once per cell of a row
/// that straddles a page boundary (#1592); the `text_since_break` check above cannot
/// tell that apart from a hint in a genuinely new row, since a cell's own text between
/// two hints resets it regardless. [`push_or_defer_page_break`] carries the
/// row-and-cell identity check (`is_hint = true`) that does.
///
/// See [`push_or_defer_page_break`] for how (and when) the marker is placed relative
/// to its enclosing table or paragraph, including the [`PageBreakState::pending_table`]
/// deferral for a hint seen inside a table (#1419).
fn apply_last_rendered_page_break(
    table_stack: &[TableContext],
    current_run: &Option<Run>,
    current_paragraph: &Option<Paragraph>,
    elements: &mut Vec<DocumentElement>,
    page_breaks: &mut PageBreakState,
) {
    if !page_breaks.text_since_break || table_stack.iter().any(TableContext::in_deleted_content) {
        return;
    }
    push_or_defer_page_break(
        table_stack,
        current_run.as_ref(),
        current_paragraph,
        elements,
        page_breaks,
        true,
    );
    page_breaks.text_since_break = false;
}

/// The character of a `w:noBreakHyphen` or `<w:sym w:font="…" w:char="…"/>` element (#224).
///
/// `w:char` is a hex code of the named font, which `symbol_character` maps to Unicode. When
/// it isn't a character code, this is a placeholder and a `ProcessingWarning` records the
/// degradation (#171).
fn element_character(e: &BytesStart, warnings: &mut Vec<crate::types::ProcessingWarning>) -> char {
    if e.name().as_ref() == "w:noBreakHyphen" {
        return '\u{2011}';
    }
    let (font, code) = super::symbol_fonts::symbol_attributes(e);
    super::symbol_fonts::symbol_character(font.as_deref(), code.as_deref()).unwrap_or_else(|| {
        crate::core::diagnostics::push_warning(
            warnings,
            "docx",
            format!(
                "Could not map w:sym character code {:?} in font {:?}; inserted a placeholder",
                code, font
            ),
        );
        '\u{FFFD}'
    })
}

/// One open `mc:AlternateContent`: whether its `mc:Choice` gave the output any content.
#[derive(Default)]
pub(super) struct AlternateContent {
    pub(super) content_before_choice: usize,
    pub(super) choice_contributed: bool,
}

/// Consume the rest of the element whose start tag was just read, charging the budget as the
/// body loop does.
fn skip_subtree(reader: &mut Reader<&[u8]>, budget: &mut SecurityBudget) -> Result<(), DocxParseError> {
    let mut depth = 1usize;
    let mut buf = Vec::new();
    while depth > 0 {
        budget.step()?;
        match reader.read_event_into(&mut buf)? {
            Event::Start(_) => {
                budget.enter()?;
                depth += 1;
            }
            Event::End(_) => {
                budget.leave();
                depth -= 1;
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}

/// What a parse keeps of content the printed document leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParseOptions {
    /// Keep runs hidden with `w:vanish` (see [`super::hidden_text`]).
    pub(crate) include_hidden_text: bool,
    /// Keep comment bodies and their reference markers.
    pub(crate) include_comments: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            include_hidden_text: true,
            include_comments: true,
        }
    }
}

impl ParseOptions {
    pub(crate) fn from_content_filter(filter: Option<&crate::core::config::ContentFilterConfig>) -> Self {
        filter.map_or_else(Self::default, |filter| Self {
            include_hidden_text: filter.include_hidden_text,
            include_comments: filter.include_comments,
        })
    }
}

/// What a part's relationship ids name, for the hyperlinks and drawings inside that part.
#[derive(Debug, Default)]
struct PartRelationships {
    /// rId → target of the hyperlink and image relationships.
    targets: AHashMap<String, String>,
    /// Ids of the images that live outside the package and so are never read.
    external_images: ahash::AHashSet<String>,
}

/// The directory of a part and the path of its relationships part.
fn part_location(path: &str) -> (&str, String) {
    match path.rsplit_once('/') {
        Some((directory, name)) => (directory, format!("{directory}/_rels/{name}.rels")),
        None => ("", format!("_rels/{path}.rels")),
    }
}

impl PartRelationships {
    /// The package images that `drawings` of a part in `directory` name, warning about the
    /// ones outside the package.
    fn part_images(
        &self,
        directory: &str,
        drawings: impl IntoIterator<Item = (PartOrigin, super::drawing::Drawing)>,
        images: &mut Vec<PartImage>,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) {
        for (origin, drawing) in drawings {
            self.warn_about_external_images(std::slice::from_ref(&drawing), warnings);
            let Some(id) = drawing.image_ref.as_ref() else {
                continue;
            };
            if self.external_images.contains(id) {
                continue;
            }
            let Some(target) = self.targets.get(id).cloned() else {
                continue;
            };
            if target.starts_with("http://") || target.starts_with("https://") {
                continue;
            }
            let Ok(path) = crate::security::resolve_container_entry(directory, &target) else {
                continue;
            };
            images.push(PartImage {
                drawing,
                target,
                path,
                origin,
            });
        }
    }

    fn new(rels: &Relationships) -> Self {
        let mut part = Self::default();
        for rel in &rels.entries {
            let is_image = rel.rel_type.contains("image");
            if !(is_image || rel.rel_type.contains("hyperlink")) || rel.id.is_empty() || rel.target.is_empty() {
                continue;
            }
            if is_image && rel.external {
                part.external_images.insert(rel.id.clone());
            }
            part.targets.insert(rel.id.clone(), rel.target.clone());
        }
        part
    }

    fn warn_about_external_images(
        &self,
        drawings: &[super::drawing::Drawing],
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) {
        let links_external_image = drawings.iter().any(|drawing| {
            drawing
                .image_ref
                .as_ref()
                .is_some_and(|id| self.external_images.contains(id))
        });
        if links_external_image {
            crate::core::diagnostics::push_warning(
                warnings,
                "docx",
                "A drawing links an image outside the document; the image was not read",
            );
        }
    }
}

/// The drawings of a notes part, until it is known which of its notes are kept.
struct NotePart {
    directory: String,
    relationships: PartRelationships,
    note_type: NoteType,
    drawings: Vec<(String, Vec<super::drawing::Drawing>)>,
}

impl NotePart {
    fn keep_images(self, dropped: &DroppedReferences, document: &mut Document) {
        let drawings = self
            .drawings
            .into_iter()
            .filter(|(id, _)| !dropped.has_note(self.note_type, id))
            .flat_map(|(_, drawings)| drawings)
            .map(|drawing| (PartOrigin::Note, drawing));
        self.relationships.part_images(
            &self.directory,
            drawings,
            &mut document.part_images,
            &mut document.warnings,
        );
    }
}

#[derive(Debug)]
struct DocxParser<R: Read + Seek> {
    archive: Package<R>,
    relationships: PartRelationships,
    styles: Option<super::style_toggles::ParsedStyles>,
    /// Parts whose non-conventional namespace prefixes could not be canonicalized.
    namespace_failures: Vec<String>,
    options: ParseOptions,
}

impl<R: Read + Seek> DocxParser<R> {
    /// `limits` is the caller's configured `SecurityLimits` (see `parse_document`), not a
    /// hardcoded ceiling.
    fn new(reader: R, limits: &SecurityLimits, options: ParseOptions) -> Result<Self, DocxParseError> {
        Ok(Self {
            archive: Package::open(reader, limits)?,
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options,
        })
    }

    fn parse(mut self, budget: &mut SecurityBudget) -> Result<(Document, BodyHyperlinks), DocxParseError> {
        let mut document = Document::new();

        self.load_styles(&mut document.warnings)?;
        let document_rels = self.read_relationships("word/_rels/document.xml.rels", &mut document.warnings)?;
        self.relationships = PartRelationships::new(&document_rels);

        let document_xml = self.read_file("word/document.xml")?;
        let (mut references, comment_ref_ids, hyperlinks) =
            self.parse_document_xml(&document_xml, &mut document, budget)?;

        if self.options.include_comments
            && let Some(comments_xml) = self.read_optional_part("word/comments.xml", &mut document.warnings)?
        {
            let document_relationships = self.enter_part("word/comments.xml", &mut document.warnings)?;
            let parsed = self.parse_comments(&comments_xml, &mut document.comments, budget, &mut document.warnings);
            self.relationships = document_relationships;
            parsed?;
        }
        if !comment_ref_ids.is_empty() {
            let known_ids: ahash::AHashSet<&str> = document.comments.iter().map(|c| c.id.as_str()).collect();
            for id in &comment_ref_ids {
                if !known_ids.contains(id.as_str()) {
                    crate::core::diagnostics::push_warning(
                        &mut document.warnings,
                        "docx",
                        format!(
                            "Comment reference id {id} has no matching entry in comments.xml; the comment text was dropped"
                        ),
                    );
                }
            }
        }

        if let Some(numbering_xml) = self.read_optional_part("word/numbering.xml", &mut document.warnings)? {
            let numbering = self.parse_numbering(&numbering_xml, budget)?;
            document.numbering_defs = numbering.list_types;
            document.numbering_levels = numbering.levels;
        }

        self.parse_headers_footers(&document_rels, &mut document, &mut references, budget)?;

        let mut note_parts = Vec::new();
        for (path, note_type) in [
            ("word/footnotes.xml", NoteType::Footnote),
            ("word/endnotes.xml", NoteType::Endnote),
        ] {
            if let Some(xml) = self.read_optional_part(path, &mut document.warnings)? {
                note_parts.push(self.parse_note_part(path, &xml, note_type, &mut document, &mut references, budget)?);
            }
        }

        let dropped = references.dropped();
        for part in note_parts {
            part.keep_images(&dropped, &mut document);
        }
        document
            .footnotes
            .retain(|note| !dropped.has_note(note.note_type, &note.id));
        document
            .endnotes
            .retain(|note| !dropped.has_note(note.note_type, &note.id));
        document.comments.retain(|comment| !dropped.has_comment(&comment.id));

        document.style_catalog = self.styles.take().map(|styles| styles.catalog);
        if let Some(catalog) = document.style_catalog.take() {
            apply_style_numbering(&catalog, &mut document);
            document.style_catalog = Some(catalog);
        }
        assign_list_labels(&mut document, budget)?;
        self.relationships
            .warn_about_external_images(&document.drawings, &mut document.warnings);
        document.image_relationships = self
            .relationships
            .targets
            .iter()
            .filter(|(id, _)| !self.relationships.external_images.contains(*id))
            .filter(|(_, target)| !target.starts_with("http://") && !target.starts_with("https://"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        for part in std::mem::take(&mut self.namespace_failures) {
            crate::core::diagnostics::push_warning(
                &mut document.warnings,
                "docx",
                format!(
                    "{part} binds the WordprocessingML namespace to a non-standard prefix and is not well-formed XML; its content could not be read"
                ),
            );
        }

        Ok((document, hyperlinks))
    }

    /// `None` when the package has no such part. A part that is there but cannot be read is
    /// reported, so that its loss is not mistaken for its absence; one over a security limit
    /// is an error.
    fn read_optional_part(
        &mut self,
        path: &str,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<Option<String>, DocxParseError> {
        if !self.archive.contains(path) {
            return Ok(None);
        }
        match self.read_file(path) {
            Ok(xml) => Ok(Some(xml)),
            Err(error @ DocxParseError::Package(XbergError::Security { .. })) => Err(error),
            Err(_) => {
                crate::core::diagnostics::push_warning(
                    warnings,
                    "docx",
                    format!("{path} could not be read; it was ignored"),
                );
                Ok(None)
            }
        }
    }

    /// The relationships a part declares; none when the package has no relationships part for it.
    fn read_relationships(
        &mut self,
        path: &str,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<Relationships, DocxParseError> {
        let Some(xml) = self.read_optional_part(path, warnings)? else {
            return Ok(Relationships::default());
        };
        let rels = parse_relationships(&xml);
        if let Some(error) = &rels.error {
            crate::core::diagnostics::push_warning(
                warnings,
                "docx",
                format!("{path} is not well-formed; some relationships may be missing: {error}"),
            );
        }
        Ok(rels)
    }

    fn load_styles(&mut self, warnings: &mut Vec<crate::types::ProcessingWarning>) -> Result<(), DocxParseError> {
        const PATH: &str = "word/styles.xml";
        // Not `read_file`: roxmltree resolves the prefixes itself and only needs the strict URIs mapped.
        let styles = match self.archive.read_member_to_string(PATH) {
            Ok(None) => return Ok(()),
            Ok(Some(xml)) => super::style_toggles::ParsedStyles::parse(&super::namespace::strict_to_transitional(&xml))
                .map_err(|error| error.to_string()),
            Err(error @ XbergError::Security { .. }) => return Err(error.into()),
            Err(error) => Err(error.to_string()),
        };
        match styles {
            Ok(styles) => self.styles = Some(styles),
            Err(error) => crate::core::diagnostics::push_warning(
                warnings,
                "docx",
                format!("{PATH} could not be read; styles were ignored: {error}"),
            ),
        }
        Ok(())
    }

    /// Make the relationships of the part at `path` the active ones, returning the ones they
    /// replace. A part without a relationships part has none; it does not share the document's.
    fn enter_part(
        &mut self,
        path: &str,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<PartRelationships, DocxParseError> {
        let (_, rels_path) = part_location(path);
        let rels = self.read_relationships(&rels_path, warnings)?;
        Ok(std::mem::replace(
            &mut self.relationships,
            PartRelationships::new(&rels),
        ))
    }

    fn parse_note_part(
        &mut self,
        path: &str,
        xml: &str,
        note_type: NoteType,
        document: &mut Document,
        references: &mut DocumentReferences,
        budget: &mut SecurityBudget,
    ) -> Result<NotePart, DocxParseError> {
        let document_relationships = self.enter_part(path, &mut document.warnings)?;
        let notes = match note_type {
            NoteType::Footnote => &mut document.footnotes,
            NoteType::Endnote => &mut document.endnotes,
        };
        let drawings = self.parse_notes(xml, notes, note_type, references, budget, &mut document.warnings);
        let relationships = std::mem::replace(&mut self.relationships, document_relationships);
        Ok(NotePart {
            directory: part_location(path).0.to_string(),
            relationships,
            note_type,
            drawings: drawings?,
        })
    }

    fn read_file(&mut self, path: &str) -> Result<String, DocxParseError> {
        let contents = self
            .archive
            .read_member_to_string(path)?
            .ok_or_else(|| DocxParseError::FileNotFound(path.to_string()))?;
        let canonical = super::namespace::canonicalize_prefixes(&contents);
        if canonical.gave_up {
            self.namespace_failures.push(path.to_string());
        }
        let rewritten = match canonical.xml {
            std::borrow::Cow::Owned(rewritten) => Some(rewritten),
            // Nothing to rewrite: keep the original allocation.
            std::borrow::Cow::Borrowed(_) => None,
        };
        Ok(rewritten.unwrap_or(contents))
    }

    /// Parse `word/document.xml`'s body content and populate `document` from it.
    ///
    /// Delegates to [`Self::parse_body_elements`] (shared with headers/footers and
    /// footnotes/endnotes/comments, #85) for the element vocabulary common to all
    /// DOCX body-like content, then additionally keeps the page-break/section/
    /// revision output that's only meaningful at the main-body level.
    ///
    /// Returns what the body refers to, the comment ids for validation and proven explicit
    /// hyperlink run ranges.
    fn parse_document_xml(
        &self,
        xml: &str,
        document: &mut Document,
        budget: &mut SecurityBudget,
    ) -> Result<(DocumentReferences, Vec<String>, BodyHyperlinks), DocxParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);
        let mut out = self.parse_body_elements(&mut reader, None, budget, &mut document.warnings, ParsedStory::Body)?;
        insert_missing_inline_drawing_page_breaks(
            &mut out.elements,
            &out.drawings,
            &out.sections,
            out.ambiguous_sections,
        );
        let mut references = DocumentReferences::default();
        references.add(out.references);
        document.paragraphs = out.paragraphs;
        document.note_refs_by_paragraph = out.note_refs_by_paragraph;
        document.note_refs_by_table = out.note_refs_by_table;
        document.note_numbers = out.note_numbers;
        document.tables = out.tables;
        document.drawings = out.drawings;
        document.elements = out.elements;
        document.sections = out.sections.into_iter().map(|section| section.properties).collect();
        document.revisions = out.revisions;
        Ok((references, out.comment_ref_ids, out.hyperlinks))
    }

    /// Shared element-dispatch loop for DOCX body-like content (#85): paragraphs,
    /// runs and their formatting, tables, hyperlinks, drawings — including
    /// DrawingML text boxes and the VML `v:textbox` fallback (#81) — field codes
    /// (`HYPERLINK` via both `w:fldSimple` and `w:fldChar`/`w:instrText`, #88/#239),
    /// symbols and non-breaking hyphens (#224), and footnote/endnote/comment
    /// reference markers (#82).
    ///
    /// Used by the main document body, headers/footers, and footnotes/endnotes/
    /// comments so all four content types recognize the same element vocabulary
    /// instead of drifting through separately-maintained reduced copies.
    ///
    /// `reader` must already be positioned at the first event *inside* the content
    /// to parse (e.g. right after `<w:document><w:body>`, or right after a
    /// `<w:footnote w:id="…">`/`<w:comment w:id="…">` start tag). When `stop_tag` is
    /// `Some(name)`, the loop returns as soon as the matching (depth-tracked)
    /// `</name>` end tag is consumed — used to carve one footnote/comment subtree
    /// out of a shared reader without a two-pass parse. When `stop_tag` is `None`,
    /// the loop runs to `Event::Eof` — used for whole-part parses (document body,
    /// headers, footers).
    fn parse_body_elements(
        &self,
        reader: &mut Reader<&[u8]>,
        stop_tag: Option<String>,
        budget: &mut SecurityBudget,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
        story: ParsedStory,
    ) -> Result<BodyParseOutputs, DocxParseError> {
        let track_hyperlinks = matches!(story, ParsedStory::Body);
        let retains_tables = !matches!(story, ParsedStory::NoteOrComment);
        use crate::types::revisions::{
            DiffLine, DocumentRevision, PropertyChange, RevisionAnchor, RevisionDelta, RevisionKind,
        };

        let mut out = BodyParseOutputs::default();

        let mut buf = Vec::new();
        let mut current_paragraph: Option<Paragraph> = None;
        let mut current_run: Option<Run> = None;
        let mut in_text = false;
        let mut in_field_instruction = false;
        let mut in_instr_text = false;
        let mut field_instruction = String::new();
        let mut open_fields = OpenFields::default();
        let mut instructions = FieldInstructions::default();
        let mut in_instruction = false;
        // The length of the open run's text, and `content_read`, when the instruction began.
        let mut kept_run_text = 0usize;
        let mut content_before_instruction = 0usize;
        let mut field_hyperlink_stack: Vec<Option<String>> = Vec::new();
        let mut current_hyperlink_url: Option<String> = None;
        let mut hyperlink_scope = ExplicitHyperlink::default();
        let mut toc = TocState::default();
        let mut placeholder = PlaceholderState::default();
        let mut table_stack: Vec<TableContext> = Vec::new();
        let mut alternate_content: Vec<AlternateContent> = Vec::new();
        // Counts the text, drawings, equations, symbols and references read so far, so that an
        // `mc:Choice` can be seen to have contributed. Word writes some characters, such as
        // emoji, as a choice this parser does not read plus a plain-text fallback.
        let mut content_read: usize = 0;
        let mut stop_depth: u32 = if stop_tag.is_some() { 1 } else { 0 };
        // Page-break bookkeeping shared by `w:br` and `w:lastRenderedPageBreak` (#1416, #1419).
        // `text_since_break` starts `true` so a break with nothing before it (including the
        // very first one in the document) is never treated as a spurious duplicate.
        let mut page_breaks = PageBreakState {
            text_since_break: true,
            ..PageBreakState::default()
        };
        let mut pending_section: Option<usize> = None;

        let mut revision_kind: Option<RevisionKind> = None;
        let mut revision_attrs: (Option<String>, Option<String>, Option<String>) = (None, None, None);
        let mut revision_text = String::new();
        let mut revision_id_counter: usize = 0;
        let mut in_del_text = false;
        // Depth of open `w:moveFrom` wrappers. A tracked move leaves the moved
        // content at its old place inside `w:moveFrom` (text in `w:t`, not
        // `w:delText`) and copies it to the new place inside `w:moveTo`. Word shows
        // it only at the new place, so runs, drawings, text boxes and equations
        // inside `w:moveFrom` are read but not kept. Revisions recorded inside it
        // keep their text. A tracked deletion (`w:del`) is read the same way: its text is in
        // `w:delText`, but its tabs, symbols, pictures and equations look like any other.
        let mut move_from_depth: usize = 0;
        // Depth of open `w:del` wrappers. Notes and comments referenced only from inside go too.
        let mut deletion_depth: usize = 0;
        let mut current_paragraph_index: usize = 0;
        let mut in_run_property_change = false;
        // Inside `w:pPrChange`, whose paragraph properties (and any `w:sectPr` in them) are the old ones.
        let mut paragraph_property_change_depth = 0usize;
        // Inside a paragraph's `w:pPr`, and whether its `w:rPr` marks the paragraph mark as a tracked
        // deletion or move away (`w:del`, `w:moveFrom`): a section break in such a paragraph is gone in
        // the final view.
        let mut in_paragraph_properties = false;
        let mut paragraph_mark_deleted = false;
        let mut pending_format_revision_attrs: Option<(Option<String>, Option<String>, Option<String>)> = None;
        let mut pending_property_changes: Vec<PropertyChange> = Vec::new();
        // When the options leave hidden text out (#3440), a run hidden with `w:vanish` is read
        // but not kept, like a `w:moveFrom`: no text, drawing, break or note numbering from it
        // reaches the output. Its field characters still count, so fields stay balanced.
        let hidden_text =
            (!self.options.include_hidden_text).then(|| super::hidden_text::HiddenText::new(self.styles.as_ref()));
        let mut run_visibility = super::hidden_text::RunVisibility::default();
        let mut run_vanishes = false;
        let mut run_symbol_fonts = super::symbol_fonts::RunSymbolFonts::default();
        // Strikethrough the open run sets itself. A run that sets none takes it from its styles.
        let style_toggles = super::style_toggles::StyleToggles::new(self.styles.as_ref());
        let mut run_strike = Strike::default();
        // The same for the run's old formatting in a `w:rPrChange`, with its old character style.
        let mut old_run_strike = Strike::default();
        let mut old_run_style: Option<String> = None;
        // The character style of a run being moved away, which `run_visibility` does not read.
        let mut moved_run_style: Option<String> = None;
        // The open paragraph lost a run to hidden text. Left with no text or equation, it is
        // dropped whole, so it adds no empty paragraph and takes no list number.
        let mut paragraph_lost_hidden_run = false;

        loop {
            budget.step()?;
            // What stands in a field instruction is read but not kept either.
            let run_hidden = run_vanishes || in_instruction;
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    budget.enter()?;
                    let name = e.name();
                    hyperlink_scope.reject_unsupported(name.as_ref());
                    if Some(name.as_ref()) == stop_tag.as_deref() {
                        stop_depth += 1;
                    }
                    match name.as_ref() {
                        "w:p" => {
                            paragraph_mark_deleted = false;
                            paragraph_lost_hidden_run = false;
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.paragraph = Some(Paragraph::new());
                            } else {
                                current_paragraph_index = out.paragraphs.len();
                                current_paragraph = Some(Paragraph::new());
                            }
                            if toc.active() {
                                mark_paragraph_in_toc(&mut table_stack, &mut current_paragraph);
                            }
                        }
                        "w:r" => {
                            let mut run = Run::default();
                            if let Some(ref url) = current_hyperlink_url {
                                run.hyperlink_url = Some(url.clone());
                            }
                            run_symbol_fonts = super::symbol_fonts::RunSymbolFonts::default();
                            current_run = Some(run);
                            kept_run_text = 0;
                            run_visibility = super::hidden_text::RunVisibility::default();
                            run_strike = Strike::default();
                            old_run_strike = Strike::default();
                            old_run_style = None;
                            moved_run_style = None;
                            run_vanishes = move_from_depth > 0
                                || run_is_hidden(
                                    hidden_text.as_ref(),
                                    &table_stack,
                                    &current_paragraph,
                                    &run_visibility,
                                );
                        }
                        "w:t" if !in_field_instruction => {
                            in_text = true;
                        }
                        "w:moveFrom" => {
                            paragraph_mark_deleted |= in_paragraph_properties
                                && paragraph_property_change_depth == 0
                                && !in_run_property_change;
                            move_from_depth += 1;
                        }
                        "w:fldChar" => {
                            if !open_fields.is_dropped(e, move_from_depth > 0) {
                                if current_paragraph_mut(&mut table_stack, &mut current_paragraph).is_some() {
                                    instructions.follow(e, reader.get_ref(), &open_fields, budget)?;
                                }
                                apply_fld_char(
                                    e,
                                    &mut in_field_instruction,
                                    &mut field_instruction,
                                    &mut current_hyperlink_url,
                                    &mut field_hyperlink_stack,
                                    &mut toc,
                                );
                                if toc.active() {
                                    mark_paragraph_in_toc(&mut table_stack, &mut current_paragraph);
                                }
                            }
                        }
                        "w:sdt" => {
                            toc.open_sdt();
                            placeholder.open_sdt();
                        }
                        "w:sdtContent" => {
                            placeholder.open_content();
                        }
                        "w:showingPlcHdr" => {
                            placeholder.apply_showing_placeholder(e);
                        }
                        "w:docPartGallery" => {
                            toc.apply_doc_part_gallery(e);
                        }
                        "w:bookmarkStart" if move_from_depth == 0 => {
                            apply_bookmark_start(e, &mut table_stack, &mut current_paragraph);
                        }
                        "w:instrText" => {
                            in_instr_text = true;
                        }
                        "w:fldSimple" => {
                            // Normalized, not raw: Word writes the instruction's quotes
                            // as `&quot;`, and the URL extractor looks for real quote
                            // characters. OOXML parts are XML 1.0.
                            let instr = e
                                .attributes()
                                .flatten()
                                .find(|a| a.key.as_ref() == "w:instr")
                                // In content that is not kept there is nothing for it to act on.
                                .filter(|_| move_from_depth == 0)
                                .and_then(|a| {
                                    a.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                                        .ok()
                                        .map(|v| v.into_owned())
                                });
                            let url = instr.as_deref().and_then(hyperlink_field_target);
                            field_hyperlink_stack.push(current_hyperlink_url.clone());
                            if url.is_some() {
                                current_hyperlink_url = url;
                            }
                            toc.open_fld_simple(instr.as_deref());
                            if toc.active() {
                                mark_paragraph_in_toc(&mut table_stack, &mut current_paragraph);
                            }
                        }
                        "mc:AlternateContent" => alternate_content.push(AlternateContent::default()),
                        "mc:Choice" => {
                            if let Some(alternate) = alternate_content.last_mut() {
                                alternate.content_before_choice = content_read;
                            }
                        }
                        "mc:Fallback" => {
                            if alternate_content
                                .last()
                                .is_some_and(|alternate| alternate.choice_contributed)
                            {
                                skip_subtree(reader, budget)?;
                            }
                        }
                        "w:pict" => {
                            // `parse_vml_pict` now threads `budget` through and balances
                            // its own `</w:pict>` end tag against the `enter()` above
                            // internally, so no manual `budget.leave()` is needed here. ~keep
                            let mut references = StoryReferences::default();
                            let parsed =
                                super::drawing::parse_vml_pict(reader, budget, hidden_text.as_ref(), &mut references)?;
                            let is_kept = move_from_depth == 0 && !placeholder.active() && !run_hidden;
                            out.references.add_text_box(
                                references,
                                Place::new(in_deletion(deletion_depth, &table_stack), is_kept),
                            );
                            content_read += usize::from(parsed.as_ref().is_some_and(|d| d.text_box_content.is_some()));
                            if is_kept
                                && let Some(drawing) = parsed
                                && drawing.text_box_content.is_some()
                            {
                                if !in_deletion(deletion_depth, &table_stack) {
                                    story.keep_text_box_in_run(&drawing, current_run.as_mut());
                                }
                                let idx = out.drawings.len();
                                out.drawings.push(drawing);
                                out.elements.push(DocumentElement::Drawing(idx));
                                page_breaks.text_since_break = true;
                            }
                        }
                        "m:oMathPara" => {
                            let latex = super::math::collect_and_convert_omath_para(reader, budget)?;
                            content_read += usize::from(!latex.is_empty());
                            if !latex.is_empty() && move_from_depth == 0 && !placeholder.active() && !run_hidden {
                                let run = Run {
                                    math_latex: Some((latex, true)),
                                    ..Default::default()
                                };
                                push_run_to_current(&mut table_stack, &mut current_paragraph, run);
                                page_breaks.text_since_break = true;
                            }
                        }
                        "m:oMath" => {
                            let latex = super::math::collect_and_convert_omath(reader, budget)?;
                            content_read += usize::from(!latex.is_empty());
                            if !latex.is_empty() && move_from_depth == 0 && !placeholder.active() && !run_hidden {
                                let run = Run {
                                    math_latex: Some((latex, false)),
                                    ..Default::default()
                                };
                                push_run_to_current(&mut table_stack, &mut current_paragraph, run);
                                page_breaks.text_since_break = true;
                            }
                        }
                        "w:tbl" => {
                            table_stack.push(TableContext::new());
                        }
                        "w:tblPr" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                // `parse_table_properties` now threads `budget` through and
                                // balances its own `</w:tblPr>` end tag against the `enter()`
                                // above internally, so no manual `budget.leave()` is needed here. ~keep
                                ctx.table.properties = Some(super::table::parse_table_properties(reader, budget)?);
                            }
                        }
                        "w:tblGrid" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.table.grid = Some(super::table::parse_table_grid(reader, budget)?);
                            }
                        }
                        "w:tr" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.current_row = Some(TableRow::default());
                                ctx.row_ordinal += 1;
                                ctx.row_deleted_cells = 0;
                                ctx.row_live_cells = 0;
                                if std::mem::take(&mut ctx.pending_row_deleted) {
                                    move_from_depth = move_from_depth.saturating_sub(1);
                                }
                            }
                        }
                        "w:trPr" => {
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(ref mut row) = ctx.current_row
                            {
                                let (properties, skips) = super::table::parse_row_properties(reader, budget)?;
                                row.properties = Some(properties);
                                // The skipped grid columns are cells of the table grid too, so
                                // they count against the cell budget before any grid is built.
                                if skips.before > 0 {
                                    budget.add_cells(skips.before as usize)?;
                                    row.cells.push(TableCell::grid_padding(skips.before));
                                }
                                ctx.pending_grid_after = skips.after;
                                // The row's cells follow `w:trPr`. A deleted row is read but not
                                // kept, like a `w:moveFrom`: no run, drawing, equation or note
                                // numbering from it reaches the output.
                                if skips.deleted && !ctx.pending_row_deleted {
                                    ctx.pending_row_deleted = true;
                                    ctx.text_since_break_before_deleted_row = page_breaks.text_since_break;
                                    move_from_depth += 1;
                                }
                            }
                        }
                        "w:tc" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.current_cell = Some(TableCell::default());
                                ctx.cell_ordinal += 1;
                                if std::mem::take(&mut ctx.pending_cell_deleted) {
                                    move_from_depth = move_from_depth.saturating_sub(1);
                                }
                            }
                        }
                        "w:tcPr" => {
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(ref mut cell) = ctx.current_cell
                            {
                                let (properties, deleted) = super::table::parse_cell_properties(reader, budget)?;
                                cell.properties = Some(properties);
                                // The cell's content follows `w:tcPr`. A deleted cell is read but
                                // not kept, like a deleted row or a `w:moveFrom`.
                                if deleted && !ctx.pending_cell_deleted {
                                    ctx.pending_cell_deleted = true;
                                    ctx.text_since_break_before_deleted_cell = page_breaks.text_since_break;
                                    move_from_depth += 1;
                                }
                            }
                        }
                        "w:rStyle" | "w:vanish"
                            if current_run.is_some() && !in_run_property_change && move_from_depth == 0 =>
                        {
                            run_visibility.apply(e);
                            run_vanishes =
                                run_is_hidden(hidden_text.as_ref(), &table_stack, &current_paragraph, &run_visibility);
                        }
                        "w:rStyle" if current_run.is_some() => {
                            if in_run_property_change {
                                old_run_style = get_val_attr_string(e);
                            } else {
                                moved_run_style = get_val_attr_string(e);
                            }
                        }
                        "w:rFonts" | "w:cs" | "w:rtl" | "w:lang"
                            if current_run.is_some() && !in_run_property_change =>
                        {
                            run_symbol_fonts.apply(e);
                        }
                        "w:b" | "w:i" | "w:u" | "w:strike" | "w:dstrike" | "w:vertAlign" | "w:sz" | "w:color"
                        | "w:highlight" => {
                            if in_run_property_change {
                                collect_run_property_change(e, &mut pending_property_changes);
                                old_run_strike.record(e);
                            } else {
                                apply_run_formatting(e, &mut current_run, &mut run_strike);
                            }
                        }
                        // Inside `w:pPrChange` these are the paragraph's properties before a tracked change.
                        "w:pStyle" | "w:ilvl" | "w:numId" if paragraph_property_change_depth == 0 => {
                            apply_paragraph_property(e, &mut table_stack, &mut current_paragraph);
                        }
                        // The runs of a link that is not kept need no address, and a field or link
                        // around it keeps its own.
                        "w:hyperlink" if move_from_depth == 0 => {
                            let can_witness = track_hyperlinks
                                && table_stack.is_empty()
                                && current_hyperlink_url.is_none()
                                && field_hyperlink_stack.is_empty()
                                && !placeholder.active();
                            let mut has_relationship_id = false;
                            let mut relationship_url: Option<String> = None;
                            let mut anchor: Option<String> = None;
                            for attr in e.attributes().flatten() {
                                match attr.key.as_ref() {
                                    "r:id" => {
                                        has_relationship_id = true;
                                        let rid = attr.value.as_ref();
                                        relationship_url = self.relationships.targets.get(rid).cloned();
                                    }
                                    "w:anchor" => {
                                        anchor = Some(attr.value.as_ref())
                                            .filter(|value| !value.is_empty())
                                            .map(String::from);
                                    }
                                    _ => {}
                                }
                            }
                            // `w:anchor` names a bookmark inside the document and was
                            // previously ignored, so an internal jump — every entry of a
                            // generated table of contents — produced no link at all. On its
                            // own the anchor is the whole target; alongside an `r:id` it is
                            // that external URL's fragment.
                            match (has_relationship_id, relationship_url, anchor) {
                                (_, Some(url), Some(anchor)) if !url.contains('#') => {
                                    current_hyperlink_url = Some(format!("{url}#{anchor}"));
                                }
                                (_, Some(url), _) => current_hyperlink_url = Some(url),
                                (_, None, Some(anchor)) => current_hyperlink_url = Some(format!("#{anchor}")),
                                (true, None, None) => current_hyperlink_url = None,
                                (false, None, None) => {}
                            }
                            hyperlink_scope.open(
                                can_witness.then_some(current_paragraph.as_ref()).flatten(),
                                current_hyperlink_url.as_deref(),
                                out.paragraphs.len(),
                            );
                        }
                        "w:footnoteReference" | "w:endnoteReference" => {
                            content_read += 1;
                            let place = Place::new(
                                in_deletion(deletion_depth, &table_stack),
                                move_from_depth == 0 && !placeholder.active() && !run_hidden,
                            );
                            let paragraph_index = current_paragraph.as_ref().map(|_| current_paragraph_index);
                            if apply_note_reference(
                                e,
                                place,
                                &mut current_run,
                                &mut table_stack,
                                paragraph_index,
                                &mut out,
                            ) {
                                page_breaks.text_since_break |= !run_hidden;
                            }
                        }
                        "w:commentReference" if self.options.include_comments => {
                            content_read += 1;
                            let place = Place::new(
                                in_deletion(deletion_depth, &table_stack),
                                move_from_depth == 0 && !placeholder.active() && !run_hidden,
                            );
                            apply_comment_reference(e, place, &mut current_run, &mut out);
                        }
                        "w:drawing" => {
                            // `parse_drawing` now threads `budget` through and balances its
                            // own `</w:drawing>` end tag against the `enter()` above
                            // internally, so no manual `budget.leave()` is needed here. ~keep
                            let mut references = StoryReferences::default();
                            let drawing =
                                super::drawing::parse_drawing(reader, budget, hidden_text.as_ref(), &mut references)?;
                            let is_kept = move_from_depth == 0 && !placeholder.active() && !run_hidden;
                            out.references.add_text_box(
                                references,
                                Place::new(in_deletion(deletion_depth, &table_stack), is_kept),
                            );
                            content_read += 1;
                            if is_kept {
                                if !in_deletion(deletion_depth, &table_stack) {
                                    story.keep_text_box_in_run(&drawing, current_run.as_mut());
                                }
                                let idx = out.drawings.len();
                                out.drawings.push(drawing);
                                out.elements.push(DocumentElement::Drawing(idx));
                                page_breaks.text_since_break = true;
                            }
                        }
                        // `w:cr` is a carriage return inside a run, which Word shows as a line break.
                        "w:br" | "w:cr" if !run_hidden => {
                            apply_break(
                                e,
                                &table_stack,
                                &mut current_run,
                                &current_paragraph,
                                &mut out.elements,
                                &mut page_breaks,
                            );
                        }
                        "w:tab" | "w:ptab" if !run_hidden => apply_tab(&mut current_run, &mut page_breaks),
                        "w:noBreakHyphen" | "w:sym" => {
                            content_read += 1;
                            if let Some(ref mut run) = current_run {
                                let character = element_character(e, warnings);
                                budget.account_text(character.len_utf8())?;
                                if revision_kind.is_some() {
                                    revision_text.push(character);
                                }
                                // Like `w:delText`, a deleted one belongs to the revision only.
                                if revision_kind != Some(RevisionKind::Deletion) {
                                    run.text.push(character);
                                    page_breaks.text_since_break |= !run_hidden;
                                }
                            }
                        }
                        "w:lastRenderedPageBreak" if !run_hidden => {
                            apply_last_rendered_page_break(
                                &table_stack,
                                &current_run,
                                &current_paragraph,
                                &mut out.elements,
                                &mut page_breaks,
                            );
                        }
                        "w:pPr" => in_paragraph_properties = true,
                        "w:pPrChange" => paragraph_property_change_depth += 1,
                        "w:sectPr" if paragraph_property_change_depth > 0 => {
                            super::section::parse_section_properties_streaming(reader, budget)?;
                        }
                        "w:sectPr" => {
                            // `parse_section_properties_streaming` now threads `budget`
                            // through and balances its own `</w:sectPr>` end tag against the
                            // `enter()` above internally, so no manual `budget.leave()` is
                            // needed here. ~keep
                            let mut sect_props = super::section::parse_section_properties_streaming(reader, budget)?;
                            let mark_deleted = std::mem::take(&mut paragraph_mark_deleted);
                            if mark_deleted && current_paragraph.is_some() {
                                // The break is tracked as deleted or moved away: its paragraphs merge into the next
                                // section, whose references govern them.
                                sect_props.header_refs.clear();
                                sect_props.footer_refs.clear();
                                sect_props.title_page = false;
                            }
                            let section_index = out.sections.len();
                            out.sections.push(ParsedSection {
                                properties: sect_props,
                                end_element_index: None,
                            });
                            if !table_stack.is_empty() {
                                out.ambiguous_sections = true;
                            } else if current_paragraph.is_some() {
                                if pending_section.replace(section_index).is_some() {
                                    out.ambiguous_sections = true;
                                }
                            } else {
                                out.sections[section_index].end_element_index = Some(out.elements.len());
                            }
                        }
                        "w:ins" => {
                            revision_kind = Some(RevisionKind::Insertion);
                            revision_attrs = collect_revision_attrs(e);
                            revision_text.clear();
                        }
                        "w:del" => {
                            paragraph_mark_deleted |= in_paragraph_properties
                                && paragraph_property_change_depth == 0
                                && !in_run_property_change;
                            move_from_depth += 1;
                            deletion_depth += 1;
                            revision_kind = Some(RevisionKind::Deletion);
                            revision_attrs = collect_revision_attrs(e);
                            revision_text.clear();
                        }
                        // The properties in here are the run's old ones, also inside an insertion or a
                        // deletion, which is the only revision recorded for the run.
                        "w:rPrChange" => {
                            in_run_property_change = true;
                            pending_property_changes.clear();
                            old_run_strike = Strike::default();
                            old_run_style = None;
                            if revision_kind.is_none() {
                                pending_format_revision_attrs = Some(collect_revision_attrs(e));
                            }
                        }
                        "w:delText" => {
                            in_del_text = true;
                        }
                        _ => {}
                    }
                }
                Ok(Event::Empty(ref e)) => {
                    let name = e.name();
                    hyperlink_scope.reject_unsupported(name.as_ref());
                    match name.as_ref() {
                        "w:fldChar" => {
                            if !open_fields.is_dropped(e, move_from_depth > 0) {
                                if current_paragraph_mut(&mut table_stack, &mut current_paragraph).is_some() {
                                    instructions.follow(e, reader.get_ref(), &open_fields, budget)?;
                                }
                                apply_fld_char(
                                    e,
                                    &mut in_field_instruction,
                                    &mut field_instruction,
                                    &mut current_hyperlink_url,
                                    &mut field_hyperlink_stack,
                                    &mut toc,
                                );
                                if toc.active() {
                                    mark_paragraph_in_toc(&mut table_stack, &mut current_paragraph);
                                }
                            }
                        }
                        "w:docPartGallery" => {
                            toc.apply_doc_part_gallery(e);
                        }
                        "w:showingPlcHdr" => {
                            placeholder.apply_showing_placeholder(e);
                        }
                        "w:bookmarkStart" if move_from_depth == 0 => {
                            apply_bookmark_start(e, &mut table_stack, &mut current_paragraph);
                        }
                        "w:rStyle" | "w:vanish"
                            if current_run.is_some() && !in_run_property_change && move_from_depth == 0 =>
                        {
                            run_visibility.apply(e);
                            run_vanishes =
                                run_is_hidden(hidden_text.as_ref(), &table_stack, &current_paragraph, &run_visibility);
                        }
                        "w:rStyle" if current_run.is_some() => {
                            if in_run_property_change {
                                old_run_style = get_val_attr_string(e);
                            } else {
                                moved_run_style = get_val_attr_string(e);
                            }
                        }
                        "w:rFonts" | "w:cs" | "w:rtl" | "w:lang"
                            if current_run.is_some() && !in_run_property_change =>
                        {
                            run_symbol_fonts.apply(e);
                        }
                        "w:b" | "w:i" | "w:u" | "w:strike" | "w:dstrike" | "w:vertAlign" | "w:sz" | "w:color"
                        | "w:highlight" => {
                            if in_run_property_change {
                                collect_run_property_change(e, &mut pending_property_changes);
                                old_run_strike.record(e);
                            } else {
                                apply_run_formatting(e, &mut current_run, &mut run_strike);
                            }
                        }
                        // Inside `w:pPrChange` these are the paragraph's properties before a tracked change.
                        "w:pStyle" | "w:ilvl" | "w:numId" if paragraph_property_change_depth == 0 => {
                            apply_paragraph_property(e, &mut table_stack, &mut current_paragraph);
                        }
                        // `w:cr` is a carriage return inside a run, which Word shows as a line break.
                        "w:br" | "w:cr" if !run_hidden => {
                            apply_break(
                                e,
                                &table_stack,
                                &mut current_run,
                                &current_paragraph,
                                &mut out.elements,
                                &mut page_breaks,
                            );
                        }
                        // `w:ptab` is an absolute position tab, such as the one that moves a
                        // footer's page number to the right margin.
                        "w:tab" | "w:ptab" if !run_hidden => apply_tab(&mut current_run, &mut page_breaks),
                        "w:noBreakHyphen" | "w:sym" => {
                            content_read += 1;
                            if let Some(ref mut run) = current_run {
                                let character = element_character(e, warnings);
                                budget.account_text(character.len_utf8())?;
                                if revision_kind.is_some() {
                                    revision_text.push(character);
                                }
                                // Like `w:delText`, a deleted one belongs to the revision only.
                                if revision_kind != Some(RevisionKind::Deletion) {
                                    run.text.push(character);
                                    page_breaks.text_since_break |= !run_hidden;
                                }
                            }
                        }
                        "w:lastRenderedPageBreak" if !run_hidden => {
                            apply_last_rendered_page_break(
                                &table_stack,
                                &current_run,
                                &current_paragraph,
                                &mut out.elements,
                                &mut page_breaks,
                            );
                        }
                        "w:footnoteReference" | "w:endnoteReference" => {
                            content_read += 1;
                            let place = Place::new(
                                in_deletion(deletion_depth, &table_stack),
                                move_from_depth == 0 && !placeholder.active() && !run_hidden,
                            );
                            let paragraph_index = current_paragraph.as_ref().map(|_| current_paragraph_index);
                            if apply_note_reference(
                                e,
                                place,
                                &mut current_run,
                                &mut table_stack,
                                paragraph_index,
                                &mut out,
                            ) {
                                page_breaks.text_since_break |= !run_hidden;
                            }
                        }
                        "w:commentReference" if self.options.include_comments => {
                            content_read += 1;
                            let place = Place::new(
                                in_deletion(deletion_depth, &table_stack),
                                move_from_depth == 0 && !placeholder.active() && !run_hidden,
                            );
                            apply_comment_reference(e, place, &mut current_run, &mut out);
                        }
                        "w:del" | "w:moveFrom"
                            if in_paragraph_properties
                                && paragraph_property_change_depth == 0
                                && !in_run_property_change =>
                        {
                            paragraph_mark_deleted = true;
                        }
                        "w:sectPr" if paragraph_property_change_depth > 0 => {}
                        "w:sectPr" => {
                            let section_index = out.sections.len();
                            out.sections.push(ParsedSection {
                                properties: super::section::SectionProperties::default(),
                                end_element_index: None,
                            });
                            if !table_stack.is_empty() {
                                out.ambiguous_sections = true;
                            } else if current_paragraph.is_some() {
                                if pending_section.replace(section_index).is_some() {
                                    out.ambiguous_sections = true;
                                }
                            } else {
                                out.sections[section_index].end_element_index = Some(out.elements.len());
                            }
                        }
                        "w:tblPr" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.table.properties = Some(super::table::TableProperties::default());
                            }
                        }
                        "w:tblGrid" => {
                            if let Some(ctx) = table_stack.last_mut() {
                                ctx.table.grid = Some(super::table::TableGrid::default());
                            }
                        }
                        "w:trPr" => {
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(ref mut row) = ctx.current_row
                            {
                                row.properties = Some(super::table::RowProperties::default());
                            }
                        }
                        "w:tcPr" => {
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(ref mut cell) = ctx.current_cell
                            {
                                cell.properties = Some(super::table::CellProperties::default());
                            }
                        }
                        _ => {}
                    }
                }
                Ok(Event::Text(e)) => {
                    if in_instr_text {
                        let text = e.xml10_content();
                        budget.check_entity(&text)?;
                        budget.account_text(text.len())?;
                        if move_from_depth == 0 {
                            field_instruction.push_str(&text);
                        }
                    } else if in_text && let Some(ref mut run) = current_run {
                        let text = run_symbol_fonts.decode(e.xml10_content());
                        budget.check_entity(&text)?;
                        budget.account_text(text.len())?;
                        content_read += usize::from(!text.is_empty());
                        run.text.push_str(&text);
                        if !text.is_empty() && !run_hidden {
                            page_breaks.text_since_break = true;
                        }
                        if revision_kind == Some(RevisionKind::Insertion) {
                            revision_text.push_str(&text);
                        }
                    } else if in_del_text {
                        content_read += 1;
                        let text = run_symbol_fonts.decode(e.xml10_content());
                        budget.check_entity(&text)?;
                        budget.account_text(text.len())?;
                        revision_text.push_str(&text);
                    }
                }
                Ok(Event::GeneralRef(e)) => {
                    if in_text && let Some(ref mut run) = current_run {
                        let text = run_symbol_fonts.decode(crate::utils::xml_utils::resolve_general_ref(&e));
                        budget.account_text(text.len())?;
                        content_read += usize::from(!text.is_empty());
                        run.text.push_str(&text);
                        if !text.is_empty() && !run_hidden {
                            page_breaks.text_since_break = true;
                        }
                        if revision_kind == Some(RevisionKind::Insertion) {
                            revision_text.push_str(&text);
                        }
                    } else if in_del_text {
                        let text = run_symbol_fonts.decode(crate::utils::xml_utils::resolve_general_ref(&e));
                        budget.account_text(text.len())?;
                        revision_text.push_str(&text);
                    } else if in_instr_text {
                        let text = crate::utils::xml_utils::resolve_general_ref(&e);
                        budget.account_text(text.len())?;
                        if move_from_depth == 0 {
                            field_instruction.push_str(&text);
                        }
                    }
                }
                Ok(Event::End(ref e)) => {
                    budget.leave();
                    let name = e.name();
                    if Some(name.as_ref()) == stop_tag.as_deref() {
                        stop_depth = stop_depth.saturating_sub(1);
                    }
                    if name.as_ref() == "w:del" {
                        move_from_depth = move_from_depth.saturating_sub(1);
                        deletion_depth = deletion_depth.saturating_sub(1);
                    }
                    match name.as_ref() {
                        "w:t" => {
                            in_text = false;
                        }
                        "w:moveFrom" => {
                            move_from_depth = move_from_depth.saturating_sub(1);
                        }
                        "w:instrText" => {
                            in_instr_text = false;
                        }
                        "w:sdt" => {
                            toc.close_sdt();
                            placeholder.close_sdt();
                        }
                        "w:sdtContent" => {
                            placeholder.close_content();
                        }
                        "w:fldSimple" => {
                            toc.close_fld_simple();
                            if let Some(saved) = field_hyperlink_stack.pop() {
                                current_hyperlink_url = saved;
                            }
                        }
                        "mc:Choice" => {
                            if let Some(alternate) = alternate_content.last_mut() {
                                alternate.choice_contributed |= content_read > alternate.content_before_choice;
                            }
                        }
                        "mc:AlternateContent" => {
                            alternate_content.pop();
                        }
                        "w:rPrChange" => {
                            in_run_property_change = false;
                        }
                        "w:pPr" => in_paragraph_properties = false,
                        "w:pPrChange" => {
                            paragraph_property_change_depth = paragraph_property_change_depth.saturating_sub(1);
                        }
                        "w:rPr" if !in_run_property_change => {
                            if let Some(attrs) = pending_format_revision_attrs.take() {
                                push_format_revision(
                                    &mut out.revisions,
                                    attrs,
                                    std::mem::take(&mut pending_property_changes),
                                    current_run.as_ref(),
                                    StrikeChange::between(
                                        &style_toggles,
                                        open_paragraph_style(&table_stack, &current_paragraph),
                                        (old_run_strike, old_run_style.as_deref()),
                                        (run_strike, run_visibility.style().or(moved_run_style.as_deref())),
                                    ),
                                    current_paragraph_index,
                                    &mut revision_id_counter,
                                );
                            }
                        }
                        "w:r" => {
                            if let Some(attrs) = pending_format_revision_attrs.take() {
                                push_format_revision(
                                    &mut out.revisions,
                                    attrs,
                                    std::mem::take(&mut pending_property_changes),
                                    current_run.as_ref(),
                                    StrikeChange::between(
                                        &style_toggles,
                                        open_paragraph_style(&table_stack, &current_paragraph),
                                        (old_run_strike, old_run_style.as_deref()),
                                        (run_strike, run_visibility.style().or(moved_run_style.as_deref())),
                                    ),
                                    current_paragraph_index,
                                    &mut revision_id_counter,
                                );
                            }
                            if let Some(mut run) = current_run.take()
                                && move_from_depth == 0
                                && !placeholder.active()
                            {
                                run.strikethrough = run_strike.resolved(
                                    &style_toggles,
                                    open_paragraph_style(&table_stack, &current_paragraph),
                                    run_visibility.style(),
                                );
                                if run_vanishes {
                                    paragraph_lost_hidden_run |= !in_instruction;
                                } else {
                                    if in_instruction {
                                        run.text.truncate(kept_run_text);
                                    }
                                    push_run_to_current(&mut table_stack, &mut current_paragraph, run);
                                }
                            }
                            run_vanishes = false;
                        }
                        "w:p" => {
                            paragraph_mark_deleted = false;
                            // A `w:numPr` without `w:ilvl` is at level 0; `w:numId="0"` removes numbering.
                            if let Some(paragraph) = current_paragraph_mut(&mut table_stack, &mut current_paragraph)
                                && paragraph.numbering_id.is_some_and(|id| id != 0)
                                && paragraph.numbering_level.is_none()
                            {
                                paragraph.numbering_level = Some(0);
                            }
                            let emptied_by_hidden_text = std::mem::take(&mut paragraph_lost_hidden_run)
                                && current_paragraph_mut(&mut table_stack, &mut current_paragraph).is_some_and(
                                    |paragraph| {
                                        paragraph
                                            .runs
                                            .iter()
                                            .all(|run| run.text.is_empty() && run.math_latex.is_none())
                                    },
                                );
                            if let Some(ctx) = table_stack.last_mut() {
                                if let Some(para) = ctx.paragraph.take()
                                    && !emptied_by_hidden_text
                                    && let Some(ref mut cell) = ctx.current_cell
                                {
                                    cell.paragraphs.push(para);
                                }
                            } else if emptied_by_hidden_text {
                                current_paragraph = None;
                                for _ in 0..std::mem::take(&mut page_breaks.pending_paragraph) {
                                    out.elements.push(DocumentElement::PageBreak);
                                }
                                if let Some(section_index) = pending_section.take() {
                                    out.sections[section_index].end_element_index = Some(out.elements.len());
                                }
                            } else if let Some(para) = current_paragraph.take() {
                                let idx = out.paragraphs.len();
                                out.paragraphs.push(para);
                                out.elements.push(DocumentElement::Paragraph(idx));
                                for _ in 0..std::mem::take(&mut page_breaks.pending_paragraph) {
                                    out.elements.push(DocumentElement::PageBreak);
                                }
                                if let Some(section_index) = pending_section.take() {
                                    out.sections[section_index].end_element_index = Some(out.elements.len());
                                }
                            }
                        }
                        "w:tc" => {
                            let builds_grid = retains_tables && table_stack.len() == 1;
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(cell) = ctx.current_cell.take()
                                && let Some(ref mut row) = ctx.current_row
                            {
                                if std::mem::take(&mut ctx.pending_cell_deleted) {
                                    // Word's final view removes the cell and shifts the cells
                                    // after it left.
                                    move_from_depth = move_from_depth.saturating_sub(1);
                                    page_breaks.text_since_break = ctx.text_since_break_before_deleted_cell;
                                    ctx.row_deleted_cells += 1;
                                } else {
                                    // A spanned cell fills one grid column per spanned column. A nested
                                    // or note table is flattened into paragraphs and builds no grid.
                                    let span = cell.properties.as_ref().and_then(|p| p.grid_span).unwrap_or(1);
                                    budget.add_cells(if builds_grid { span.max(1) as usize } else { 1 })?;
                                    ctx.row_live_cells += 1;
                                    row.cells.push(cell);
                                }
                            }
                        }
                        "w:tr" => {
                            if let Some(ctx) = table_stack.last_mut()
                                && let Some(mut row) = ctx.current_row.take()
                            {
                                let grid_after = std::mem::take(&mut ctx.pending_grid_after);
                                let deleted_cells = std::mem::take(&mut ctx.row_deleted_cells);
                                let live_cells = std::mem::take(&mut ctx.row_live_cells);
                                // Word hides a row whose deletion is tracked, so no output keeps it.
                                if std::mem::take(&mut ctx.pending_row_deleted) {
                                    move_from_depth = move_from_depth.saturating_sub(1);
                                    page_breaks.text_since_break = ctx.text_since_break_before_deleted_row;
                                } else if deleted_cells > 0 && live_cells == 0 {
                                    // Every cell of the row was deleted, so the row is gone too.
                                } else {
                                    if grid_after > 0 {
                                        budget.add_cells(grid_after as usize)?;
                                        row.cells.push(TableCell::grid_padding(grid_after));
                                    }
                                    if deleted_cells > 0 {
                                        ctx.rows_with_deleted_cells.push(ctx.table.rows.len());
                                    }
                                    ctx.table.rows.push(row);
                                }
                            }
                        }
                        "w:tbl" => {
                            if let Some(mut completed_ctx) = table_stack.pop() {
                                completed_ctx
                                    .pad_rows_with_deleted_cells(budget, retains_tables && table_stack.is_empty())?;
                                let completed_table = completed_ctx.table;
                                let completed_note_refs = completed_ctx.note_refs;
                                if let Some(parent_ctx) = table_stack.last_mut() {
                                    parent_ctx.note_refs.extend(completed_note_refs);
                                    if let Some(ref mut cell) = parent_ctx.current_cell {
                                        for row in completed_table.rows {
                                            for table_cell in row.cells {
                                                for para in table_cell.paragraphs {
                                                    cell.paragraphs.push(para);
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    let idx = out.tables.len();
                                    if !completed_note_refs.is_empty() {
                                        out.note_refs_by_table.insert(idx, completed_note_refs);
                                    }
                                    out.tables.push(completed_table);
                                    out.elements.push(DocumentElement::Table(idx));
                                    // The outermost table close is the only point that flushes
                                    // page breaks deferred while inside a table (#1419); a nested
                                    // instead, so breaks in an inner table stay pending until the
                                    // outer one closes and only ever flush once.
                                    page_breaks.text_since_break = true;
                                    let deferred_breaks = std::mem::take(&mut page_breaks.pending_table);
                                    for _ in 0..deferred_breaks {
                                        out.elements.push(DocumentElement::PageBreak);
                                    }
                                    if deferred_breaks > 0 {
                                        page_breaks.text_since_break = false;
                                    }
                                    // The row/cell position recorded for dedup (#1592) is only
                                    // meaningful relative to the table just flushed; clear it so
                                    // a later, unrelated table's first row can't collide with it.
                                    page_breaks.last_table_break = None;
                                }
                            }
                        }
                        "w:hyperlink" if move_from_depth == 0 => {
                            hyperlink_scope.close(
                                table_stack.is_empty().then_some(current_paragraph.as_ref()).flatten(),
                                out.paragraphs.len(),
                                &mut out.hyperlinks,
                            );
                            current_hyperlink_url = None;
                        }
                        "w:ins" if revision_kind == Some(RevisionKind::Insertion) => {
                            let (id_opt, author_opt, date_opt) = (
                                revision_attrs.0.take(),
                                revision_attrs.1.take(),
                                revision_attrs.2.take(),
                            );
                            let revision_id = id_opt.unwrap_or_else(|| {
                                let fallback = format!("docx-ins-{}", revision_id_counter);
                                revision_id_counter += 1;
                                fallback
                            });
                            let delta = if revision_text.is_empty() {
                                RevisionDelta::default()
                            } else {
                                RevisionDelta {
                                    content: vec![DiffLine::Added(std::mem::take(&mut revision_text))],
                                    ..Default::default()
                                }
                            };
                            out.revisions.push(DocumentRevision {
                                revision_id,
                                author: author_opt,
                                timestamp: date_opt,
                                kind: RevisionKind::Insertion,
                                anchor: Some(RevisionAnchor::Paragraph {
                                    index: current_paragraph_index,
                                }),
                                delta,
                            });
                            revision_kind = None;
                            revision_text.clear();
                        }
                        "w:del" if revision_kind == Some(RevisionKind::Deletion) => {
                            let (id_opt, author_opt, date_opt) = (
                                revision_attrs.0.take(),
                                revision_attrs.1.take(),
                                revision_attrs.2.take(),
                            );
                            let revision_id = id_opt.unwrap_or_else(|| {
                                let fallback = format!("docx-del-{}", revision_id_counter);
                                revision_id_counter += 1;
                                fallback
                            });
                            let delta = if revision_text.is_empty() {
                                RevisionDelta::default()
                            } else {
                                RevisionDelta {
                                    content: vec![DiffLine::Removed(std::mem::take(&mut revision_text))],
                                    ..Default::default()
                                }
                            };
                            out.revisions.push(DocumentRevision {
                                revision_id,
                                author: author_opt,
                                timestamp: date_opt,
                                kind: RevisionKind::Deletion,
                                anchor: Some(RevisionAnchor::Paragraph {
                                    index: current_paragraph_index,
                                }),
                                delta,
                            });
                            revision_kind = None;
                            revision_text.clear();
                        }
                        "w:delText" => {
                            in_del_text = false;
                        }
                        _ => {}
                    }
                    if stop_tag.is_some() && stop_depth == 0 {
                        break;
                    }
                }
                Ok(Event::Eof) => {
                    if in_field_instruction {
                        crate::core::diagnostics::push_warning(
                            warnings,
                            "docx",
                            "A DOCX field instruction (w:fldChar begin) was never closed with a \
                             matching separate/end; trailing body content may have been treated \
                             as field instruction text and dropped",
                        );
                    }
                    break;
                }
                Err(e) => return Err(e.into()),
                _ => {}
            }
            // An instruction can start or end within a run, whose other text is kept.
            if instructions.contain(reader.get_ref().len()) != in_instruction {
                if in_instruction {
                    if let Some(ref mut run) = current_run {
                        run.text.truncate(kept_run_text);
                    }
                    // Nothing in it counts as contributed, also for a `mc:Choice` that began in it.
                    content_read = content_before_instruction;
                    for alternate in &mut alternate_content {
                        alternate.content_before_choice = alternate.content_before_choice.min(content_read);
                    }
                } else {
                    kept_run_text = current_run.as_ref().map_or(0, |run| run.text.len());
                    content_before_instruction = content_read;
                }
                in_instruction = !in_instruction;
            }
            buf.clear();
        }

        Ok(out)
    }

    fn parse_numbering(&self, xml: &str, budget: &mut SecurityBudget) -> Result<Numbering, DocxParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);

        let mut numbering = NumberingReader::default();
        let mut buf = Vec::new();
        loop {
            budget.step()?;
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) => {
                    budget.enter()?;
                    numbering.element(e, true, budget)?;
                }
                Ok(Event::Empty(ref e)) => numbering.element(e, false, budget)?,
                Ok(Event::End(ref e)) => {
                    budget.leave();
                    numbering.end(e.name().as_ref());
                }
                Ok(Event::Eof) => break,
                _ => {}
            }
            buf.clear();
        }

        Ok(numbering.finish())
    }

    /// Parse every header/footer part the document relationships declare (#83).
    ///
    /// The relationships in `word/_rels/document.xml.rels` are the authoritative index, in
    /// declaration order, so a package may carry any number of parts. Only the parts a
    /// section activates (see [`active_reference_ids`]) are read: an unreferenced part, a
    /// first-page part without `w:titlePg` and an even-page part without `evenAndOddHeaders`
    /// are never shown, so a malformed one cannot fail the extraction.
    fn parse_headers_footers(
        &mut self,
        document_rels: &Relationships,
        document: &mut Document,
        references: &mut DocumentReferences,
        budget: &mut SecurityBudget,
    ) -> Result<(), DocxParseError> {
        let targets = Self::header_footer_relationship_targets(document_rels);

        let settings_path =
            Self::settings_relationship_target(document_rels).unwrap_or_else(|| "word/settings.xml".into());
        if let Some(settings_xml) = self.read_optional_part(&settings_path, &mut document.warnings)? {
            match Self::parse_even_and_odd_headers(&settings_xml, budget) {
                Ok(even_and_odd) => document.even_and_odd_headers = even_and_odd,
                Err(DocxParseError::Xml(error)) => crate::core::diagnostics::push_warning(
                    &mut document.warnings,
                    "docx",
                    format!("{settings_path} is not well-formed; its settings were ignored: {error}"),
                ),
                Err(error) => return Err(error),
            }
        }

        let (active_headers, active_footers) = active_reference_ids(&document.sections, document.even_and_odd_headers);
        let mut active: AHashMap<String, HeaderFooterType> = AHashMap::new();
        for (id, kind) in active_headers.into_iter().chain(active_footers) {
            active.entry(id.to_string()).or_insert(kind);
        }
        let targets: Vec<_> = targets
            .into_iter()
            .filter_map(|(is_header, path, rel_id)| {
                let kind = *active.get(&rel_id)?;
                Some((is_header, path, rel_id, kind))
            })
            .collect();

        // The extractor writes parts with the same content once, so they are parsed, and charged
        // against the table budget, once as well.
        let mut parsed: AHashMap<(bool, String, String, Relationships), HeaderFooter> = AHashMap::new();
        for (is_header, path, rel_id, header_type) in targets {
            match self.read_file(&path) {
                Ok(xml) => {
                    let (directory, rels_path) = part_location(&path);
                    let rels = self.read_relationships(&rels_path, &mut document.warnings)?;
                    // Equal XML can name different targets, through its own relationships or its
                    // directory.
                    let key = (is_header, directory.to_string(), xml, rels);
                    let header_footer = if let Some(copy) = parsed.get(&key) {
                        HeaderFooter {
                            header_type,
                            ..copy.clone()
                        }
                    } else {
                        let mut header_footer = HeaderFooter {
                            header_type,
                            ..HeaderFooter::default()
                        };
                        let part_relationships = PartRelationships::new(&key.3);
                        let document_relationships = std::mem::replace(&mut self.relationships, part_relationships);
                        let drawings = self.parse_header_footer_content(
                            &key.2,
                            &mut header_footer,
                            references,
                            budget,
                            &mut document.warnings,
                        );
                        if let Ok(drawings) = &drawings {
                            let origin = if is_header {
                                PartOrigin::Header
                            } else {
                                PartOrigin::Footer
                            };
                            self.relationships.part_images(
                                &key.1,
                                drawings.iter().map(|drawing| (origin.clone(), drawing.clone())),
                                &mut document.part_images,
                                &mut document.warnings,
                            );
                        }
                        self.relationships = document_relationships;
                        drawings?;
                        parsed.insert(key, header_footer.clone());
                        header_footer
                    };
                    if is_header {
                        document.headers.push(header_footer);
                        document.header_rel_ids.push(rel_id);
                    } else {
                        document.footers.push(header_footer);
                        document.footer_rel_ids.push(rel_id);
                    }
                }
                Err(error @ DocxParseError::Package(XbergError::Security { .. })) => return Err(error),
                Err(_) => {
                    crate::core::diagnostics::push_warning(
                        &mut document.warnings,
                        "docx",
                        format!(
                            "{} relationship target '{}' could not be read; that {} was dropped",
                            if is_header { "Header" } else { "Footer" },
                            path,
                            if is_header { "header" } else { "footer" }
                        ),
                    );
                }
            }
        }

        Ok(())
    }

    /// The part a `/settings` relationship names, which need not be called `word/settings.xml`.
    fn settings_relationship_target(rels: &Relationships) -> Option<String> {
        let settings = rels
            .entries
            .iter()
            .find(|rel| rel.rel_type.ends_with("/settings") && !rel.target.is_empty())?;
        crate::security::resolve_container_entry("word", &settings.target).ok()
    }

    /// Read only the `w:evenAndOddHeaders` flag from `word/settings.xml`.
    fn parse_even_and_odd_headers(xml: &str, budget: &mut SecurityBudget) -> Result<bool, DocxParseError> {
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        loop {
            budget.step()?;
            match reader.read_event_into(&mut buf) {
                Ok(Event::Empty(ref e)) | Ok(Event::Start(ref e)) if e.name().as_ref() == "w:evenAndOddHeaders" => {
                    return Ok(!e.attributes().flatten().any(|attr| {
                        attr.key.as_ref() == "w:val"
                            && matches!(
                                super::section::unescape_attribute(&attr.value).as_str(),
                                "0" | "false" | "off"
                            )
                    }));
                }
                Ok(Event::Eof) => return Ok(false),
                Err(error) => return Err(error.into()),
                _ => {}
            }
            buf.clear();
        }
    }

    /// The header/footer parts the document relationships declare.
    ///
    /// Returns `(is_header, resolved_zip_path, relationship_id)` triples in document order. Relationship
    /// targets are resolved relative to `word/` (the directory containing
    /// `document.xml`, per OPC convention), or treated as package-root-absolute when
    /// they start with `/`.
    fn header_footer_relationship_targets(rels: &Relationships) -> Vec<(bool, String, String)> {
        rels.entries
            .iter()
            .filter_map(|rel| {
                let is_header = if rel.rel_type.ends_with("/header") {
                    true
                } else if rel.rel_type.ends_with("/footer") {
                    false
                } else {
                    return None;
                };
                if rel.id.is_empty() || rel.target.is_empty() {
                    return None;
                }
                let path = crate::security::resolve_container_entry("word", &rel.target).ok()?;
                Some((is_header, path, rel.id.clone()))
            })
            .collect()
    }

    /// Parse one header or footer part, sharing the same element vocabulary as the
    /// main document body and footnotes/endnotes (#85).
    fn parse_header_footer_content(
        &self,
        xml: &str,
        header_footer: &mut HeaderFooter,
        references: &mut DocumentReferences,
        budget: &mut SecurityBudget,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<Vec<super::drawing::Drawing>, DocxParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);
        let out = self.parse_body_elements(&mut reader, None, budget, warnings, ParsedStory::HeaderFooter)?;
        references.add(out.references);
        header_footer.paragraphs = out.paragraphs;
        header_footer.tables = out.tables;
        Ok(out.drawings)
    }

    /// Parse `word/footnotes.xml` or `word/endnotes.xml`, delegating each individual
    /// `<w:footnote>`/`<w:endnote>` subtree to the shared body element loop (#85) so
    /// notes recognize the same tables/hyperlinks/fields/symbols as the main body.
    ///
    /// A top-level table inside a note (rare, but structurally possible) is
    /// flattened into the note's paragraph list, the same way a table nested inside
    /// a table cell is flattened by the shared loop itself.
    ///
    /// Returns the drawings of each note that has some, by the id of the note. The notes that only
    /// deleted content refers to are known, and left out, when every story has been read (see
    /// [`DocumentReferences`]).
    fn parse_notes(
        &self,
        xml: &str,
        notes: &mut Vec<Note>,
        note_type: NoteType,
        references: &mut DocumentReferences,
        budget: &mut SecurityBudget,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<Vec<(String, Vec<super::drawing::Drawing>)>, DocxParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();
        let mut drawings = Vec::new();

        loop {
            budget.step()?;
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) if matches!(e.name().as_ref(), "w:footnote" | "w:endnote") => {
                    let id = reference_id(e).unwrap_or_default();
                    // The separator lines above the notes carry a `w:type` (separator,
                    // continuationSeparator, continuationNotice); a real note has none or
                    // "normal". Their ids differ by producer: Word writes the separators as -1
                    // and 0 and its first note as 1, LibreOffice uses 0 and 1 and starts at 2.
                    // Skipping id 1 unconditionally dropped the first note of every Word file.
                    let is_separator = e
                        .attributes()
                        .flatten()
                        .any(|attr| attr.key.as_ref() == "w:type" && attr.value.as_ref() != "normal");
                    let stop_tag = e.name().as_ref().to_string();
                    let out = self.parse_body_elements(
                        &mut reader,
                        Some(stop_tag),
                        budget,
                        warnings,
                        ParsedStory::NoteOrComment,
                    )?;

                    if !is_separator && id != "-1" && id != "0" {
                        references.add_note(note_type, &id, out.references);
                        let mut paragraphs = out.paragraphs;
                        for table in out.tables {
                            for row in table.rows {
                                for cell in row.cells {
                                    paragraphs.extend(cell.paragraphs);
                                }
                            }
                        }
                        if !out.drawings.is_empty() {
                            drawings.push((id.clone(), out.drawings));
                        }
                        notes.push(Note {
                            id,
                            note_type,
                            paragraphs,
                        });
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => return Err(e.into()),
                _ => {}
            }
            buf.clear();
        }

        Ok(drawings)
    }

    /// Parse `word/comments.xml`, delegating each `<w:comment>` subtree to the
    /// shared body element loop (#82, #85).
    fn parse_comments(
        &self,
        xml: &str,
        comments: &mut Vec<Comment>,
        budget: &mut SecurityBudget,
        warnings: &mut Vec<crate::types::ProcessingWarning>,
    ) -> Result<(), DocxParseError> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().trim_text(false);
        let mut buf = Vec::new();

        loop {
            budget.step()?;
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) if e.name().as_ref() == "w:comment" => {
                    let id = reference_id(e).unwrap_or_default();
                    let author = e
                        .attributes()
                        .flatten()
                        .find(|attr| attr.key.as_ref() == "w:author")
                        .map(|attr| attr.value.to_string())
                        .filter(|author| !author.is_empty());
                    let out = self.parse_body_elements(
                        &mut reader,
                        Some("w:comment".to_string()),
                        budget,
                        warnings,
                        ParsedStory::NoteOrComment,
                    )?;
                    let mut paragraphs = out.paragraphs;
                    for table in out.tables {
                        for row in table.rows {
                            for cell in row.cells {
                                paragraphs.extend(cell.paragraphs);
                            }
                        }
                    }
                    comments.push(Comment { id, author, paragraphs });
                }
                Ok(Event::Eof) => break,
                Err(e) => return Err(e.into()),
                _ => {}
            }
            buf.clear();
        }

        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DocxParseError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("XML parsing error: {0}")]
    Xml(#[from] quick_xml::Error),

    #[error("Required file not found in DOCX: {0}")]
    FileNotFound(String),

    #[error("Security limit exceeded: {0}")]
    SecurityLimit(String),

    /// A package or part that [`Package`] refused; a security error keeps its variant.
    #[error(transparent)]
    Package(#[from] XbergError),
}

impl DocxParseError {
    fn into_error(self) -> XbergError {
        match self {
            Self::Package(error @ XbergError::Security { .. }) => error,
            other => XbergError::parsing(format!("DOCX parsing failed: {other}")),
        }
    }
}

impl From<quick_xml::encoding::EncodingError> for DocxParseError {
    fn from(e: quick_xml::encoding::EncodingError) -> Self {
        DocxParseError::Xml(quick_xml::Error::Encoding(e))
    }
}

impl From<SecurityError> for DocxParseError {
    fn from(e: SecurityError) -> Self {
        DocxParseError::SecurityLimit(e.to_string())
    }
}

/// Parse a DOCX document from bytes and return the structured document.
///
/// `limits` caps the archive's entry count, per-entry and total declared size, and
/// compression ratio; callers read it from `ExtractionConfig.security_limits` (falling
/// back to `SecurityLimits::default()`) so the limits are configurable rather than
/// hardcoded ceilings baked into the parser.
#[cfg(test)]
pub(crate) fn parse_document(
    bytes: &[u8],
    budget: &mut SecurityBudget,
    limits: &SecurityLimits,
) -> crate::error::Result<Document> {
    parse_document_with_hyperlinks(bytes, budget, limits).map(|(document, _)| document)
}

/// [`parse_document_with_options`] with the default options, which keep everything.
#[cfg(test)]
pub(crate) fn parse_document_with_hyperlinks(
    bytes: &[u8],
    budget: &mut SecurityBudget,
    limits: &SecurityLimits,
) -> crate::error::Result<(Document, BodyHyperlinks)> {
    parse_document_with_options(bytes, budget, limits, ParseOptions::default())
}

/// Parse a DOCX package, keeping only the content `options` allows.
pub(crate) fn parse_document_with_options(
    bytes: &[u8],
    budget: &mut SecurityBudget,
    limits: &SecurityLimits,
    options: ParseOptions,
) -> crate::error::Result<(Document, BodyHyperlinks)> {
    let cursor = Cursor::new(bytes);
    let parser = DocxParser::new(cursor, limits, options).map_err(DocxParseError::into_error)?;
    parser.parse(budget).map_err(DocxParseError::into_error)
}

/// Extract text from DOCX bytes.
#[cfg(test)]
pub(crate) fn extract_text_from_bytes(bytes: &[u8]) -> crate::error::Result<String> {
    let mut budget = SecurityBudget::with_defaults();
    let limits = crate::security::SecurityLimits::default();
    let doc = parse_document(bytes, &mut budget, &limits)?;
    Ok(doc.extract_text())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityBudget;

    /// The default security limits `parse_document`/`Package::open` enforce
    /// when a test has no `ExtractionConfig` of its own to derive them from.
    fn default_limits() -> SecurityLimits {
        SecurityLimits::default()
    }

    /// Runs are concatenated directly; whitespace comes from the XML text content.
    #[test]
    fn test_paragraph_to_text_concatenates_runs() {
        let mut para = Paragraph::new();
        para.add_run(Run::new("Hello ".to_string()));
        para.add_run(Run::new("World".to_string()));
        assert_eq!(para.to_text(), "Hello World");
    }

    /// Mid-word run splits (e.g. drop caps) must not insert extra spaces.
    #[test]
    fn test_paragraph_to_text_mid_word_split() {
        let mut para = Paragraph::new();
        para.add_run(Run::new("S".to_string()));
        para.add_run(Run::new("ermocination".to_string()));
        assert_eq!(para.to_text(), "Sermocination");
    }

    #[test]
    fn test_paragraph_to_text_single_run() {
        let mut para = Paragraph::new();
        para.add_run(Run::new("Hello".to_string()));
        assert_eq!(para.to_text(), "Hello");
    }

    #[test]
    fn test_paragraph_to_text_no_runs() {
        let para = Paragraph::new();
        assert_eq!(para.to_text(), "");
    }

    /// Whitespace between words is stored in the run text, not added by join.
    #[test]
    fn test_paragraph_to_text_whitespace_in_runs() {
        let mut para = Paragraph::new();
        para.add_run(Run::new("The ".to_string()));
        para.add_run(Run::new("quick ".to_string()));
        para.add_run(Run::new("fox".to_string()));
        assert_eq!(para.to_text(), "The quick fox");
    }

    fn math_run(latex: &str) -> Run {
        Run {
            math_latex: Some((latex.to_string(), false)),
            ..Default::default()
        }
    }

    /// A backslash in plain text before an equation is not a control word to keep apart.
    #[test]
    fn test_paragraph_to_text_only_checks_equation_latex() {
        let mut para = Paragraph::new();
        para.add_run(Run::new("path\\to".to_string()));
        para.add_run(math_run("x"));
        para.add_run(Run::new("y".to_string()));
        assert_eq!(para.to_text(), "path\\toxy");
    }

    /// A non-ASCII letter after a control word would still extend it in XeTeX and LuaTeX.
    #[test]
    fn test_paragraph_to_text_spaces_non_ascii_letter_after_control_word() {
        let mut para = Paragraph::new();
        para.add_run(math_run("\\alpha"));
        para.add_run(Run::new("\u{e9}t\u{e9}".to_string()));
        para.add_run(math_run("\\beta"));
        para.add_run(Run::new(String::new()));
        para.add_run(Run::new("\u{3b3}".to_string()));
        assert_eq!(para.to_text(), "\\alpha \u{e9}t\u{e9}\\beta \u{3b3}");
    }

    #[test]
    fn test_run_bold_to_markdown() {
        let run = Run {
            text: "hello".to_string(),
            bold: true,
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "**hello**");
    }

    #[test]
    fn test_run_italic_to_markdown() {
        let run = Run {
            text: "hello".to_string(),
            italic: true,
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "*hello*");
    }

    #[test]
    fn test_run_bold_italic_to_markdown() {
        let run = Run {
            text: "hello".to_string(),
            bold: true,
            italic: true,
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "***hello***");
    }

    #[test]
    fn test_run_strikethrough_to_markdown() {
        let run = Run {
            text: "hello".to_string(),
            strikethrough: true,
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "~~hello~~");
    }

    #[test]
    fn test_run_hyperlink_to_markdown() {
        let run = Run {
            text: "click here".to_string(),
            hyperlink_url: Some("https://example.com".to_string()),
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "[click here](https://example.com)");
    }

    #[test]
    fn test_run_bold_hyperlink_to_markdown() {
        let run = Run {
            text: "click".to_string(),
            bold: true,
            hyperlink_url: Some("https://example.com".to_string()),
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "[**click**](https://example.com)");
    }

    #[test]
    fn test_run_empty_text_to_markdown() {
        let run = Run {
            text: String::new(),
            bold: true,
            ..Default::default()
        };
        assert_eq!(run.to_markdown(), "");
    }

    /// Adjacent bold runs must be merged to avoid spurious `****` sequences.
    #[test]
    fn test_adjacent_bold_runs_merged() {
        let mut para = Paragraph::new();
        let mut r1 = Run::new("Shuishang".to_string());
        r1.bold = true;
        let mut r2 = Run::new(" Township".to_string());
        r2.bold = true;
        para.add_run(r1);
        para.add_run(r2);
        assert_eq!(para.runs_to_markdown(), "**Shuishang Township**");
    }

    /// Adjacent italic runs must be merged to avoid spurious `**` sequences.
    #[test]
    fn test_adjacent_italic_runs_merged() {
        let mut para = Paragraph::new();
        let mut r1 = Run::new("he".to_string());
        r1.italic = true;
        let mut r2 = Run::new("llo".to_string());
        r2.italic = true;
        para.add_run(r1);
        para.add_run(r2);
        assert_eq!(para.runs_to_markdown(), "*hello*");
    }

    /// Runs with different formatting must NOT be merged.
    #[test]
    fn test_different_formatting_runs_not_merged() {
        let mut para = Paragraph::new();
        let mut r1 = Run::new("bold".to_string());
        r1.bold = true;
        let r2 = Run::new(" normal".to_string());
        para.add_run(r1);
        para.add_run(r2);
        assert_eq!(para.runs_to_markdown(), "**bold** normal");
    }

    /// Three adjacent bold runs produce a single merged bold span.
    #[test]
    fn test_three_adjacent_bold_runs_merged() {
        let mut para = Paragraph::new();
        for text in &["i", "l", "l"] {
            let mut r = Run::new(text.to_string());
            r.bold = true;
            para.add_run(r);
        }
        assert_eq!(para.runs_to_markdown(), "**ill**");
    }

    #[test]
    fn test_paragraph_heading_to_markdown() {
        let mut para = Paragraph::new();
        para.style = Some("Title".to_string());
        para.add_run(Run::new("My Title".to_string()));
        let defs = AHashMap::new();
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, Some(1), None), "# My Title");
    }

    #[test]
    fn test_paragraph_heading1_to_markdown() {
        let mut para = Paragraph::new();
        para.style = Some("Heading1".to_string());
        para.add_run(Run::new("Section".to_string()));
        let defs = AHashMap::new();
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, Some(2), None), "## Section");
    }

    #[test]
    fn test_paragraph_heading2_to_markdown() {
        let mut para = Paragraph::new();
        para.style = Some("Heading2".to_string());
        para.add_run(Run::new("Subsection".to_string()));
        let defs = AHashMap::new();
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, Some(3), None), "### Subsection");
    }

    #[test]
    fn test_paragraph_bullet_list_to_markdown() {
        let mut para = Paragraph::new();
        para.numbering_id = Some(1);
        para.numbering_level = Some(0);
        para.add_run(Run::new("Item".to_string()));
        let mut defs = AHashMap::new();
        defs.insert((1, 0), ListType::Bullet);
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, None, None), "- Item");
    }

    #[test]
    fn test_paragraph_numbered_list_to_markdown() {
        let mut para = Paragraph::new();
        para.numbering_id = Some(2);
        para.numbering_level = Some(0);
        para.add_run(Run::new("Item".to_string()));
        let mut defs = AHashMap::new();
        defs.insert((2, 0), ListType::Numbered);
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, None, None), "1. Item");
    }

    /// Only `bullet` and `none` are not numbered. The CJK, enclosed, ordinal and other
    /// non-Latin formats used to be read as bullets, so such a list lost its order.
    #[test]
    fn test_every_numbering_format_except_bullet_and_none_is_numbered() {
        let formats = [
            "decimal",
            "upperRoman",
            "chineseCounting",
            "chineseCountingThousand",
            "japaneseCounting",
            "ideographTraditional",
            "decimalEnclosedCircle",
            "decimalFullWidth",
            "koreanDigital",
            "ordinal",
            "cardinalText",
            "hebrew1",
            "russianLower",
            "custom",
            "bullet",
            "none",
        ];
        // Word has levels 0 to 8 only, so each format is level 0 of its own list. The last
        // list writes its numFmt as a start/end pair instead of self-closing. ~keep
        let mut lists: String = formats
            .iter()
            .enumerate()
            .map(|(id, fmt)| {
                format!(
                    r#"<w:abstractNum w:abstractNumId="{id}"><w:lvl w:ilvl="0"><w:numFmt w:val="{fmt}"/></w:lvl></w:abstractNum>"#
                )
            })
            .collect();
        let paired = formats.len();
        lists.push_str(&format!(
            r#"<w:abstractNum w:abstractNumId="{paired}"><w:lvl w:ilvl="0"><w:numFmt w:val="taiwaneseCounting"></w:numFmt></w:lvl></w:abstractNum>"#
        ));
        let nums: String = (0..=paired)
            .map(|id| format!(r#"<w:num w:numId="{}"><w:abstractNumId w:val="{id}"/></w:num>"#, id + 1))
            .collect();
        let xml = format!(
            r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{lists}{nums}</w:numbering>"#
        );
        let parser = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut budget = SecurityBudget::with_defaults();
        let defs = parser.parse_numbering(&xml, &mut budget).unwrap().list_types;

        for (id, fmt) in formats.iter().enumerate() {
            let expected = if matches!(*fmt, "bullet" | "none") {
                ListType::Bullet
            } else {
                ListType::Numbered
            };
            assert_eq!(defs.get(&(id as i64 + 1, 0)), Some(&expected), "numFmt {fmt}");
        }
        assert_eq!(
            defs.get(&(paired as i64 + 1, 0)),
            Some(&ListType::Numbered),
            "paired numFmt"
        );
    }

    #[test]
    fn test_paragraph_nested_list_to_markdown() {
        let mut para = Paragraph::new();
        para.numbering_id = Some(1);
        para.numbering_level = Some(1);
        para.add_run(Run::new("Nested".to_string()));
        let mut defs = AHashMap::new();
        defs.insert((1, 1), ListType::Bullet);
        let mut counters = AHashMap::new();
        assert_eq!(para.to_markdown(&defs, &mut counters, None, None), "  - Nested");
    }

    #[test]
    fn test_labelled_list_item_to_markdown() {
        let mut para = Paragraph::new();
        para.numbering_id = Some(1);
        para.numbering_level = Some(0);
        para.add_run(Run::new("Scope.".to_string()));
        let defs = AHashMap::from_iter([((1, 0), ListType::Numbered)]);
        let mut counters = AHashMap::new();

        // Each call is the next item of the same list: the first is item 1, so its `1.` reads
        // the same as a numbered item and is written as one. ~keep
        for (label, expected) in [
            ("1.", "1. Scope."),
            ("3.", "- 3\\. Scope."),
            ("4)", "- 4\\) Scope."),
            ("3.1", "- 3.1 Scope."),
            ("(b)", "- (b) Scope."),
            ("Q4.", "- Q4. Scope."),
        ] {
            assert_eq!(
                para.to_markdown(&defs, &mut counters, None, Some(label)),
                expected,
                "label {label}"
            );
        }
    }

    fn numbered_level(num_fmt: &str, lvl_text: &str) -> NumberingLevel {
        NumberingLevel {
            start: Some(1),
            num_fmt: Some(num_fmt.to_string()),
            lvl_text: Some(lvl_text.to_string()),
            ..Default::default()
        }
    }

    /// List 1 reads `definitions`, one for each level from 0.
    fn list_of_levels(definitions: Vec<NumberingLevel>) -> (AHashMap<(i64, i64), ListType>, NumberingLevels) {
        let mut levels = NumberingLevels::default();
        levels.num_to_abstract.insert(1, 0);
        let mut list_types = AHashMap::new();
        for (lvl, definition) in definitions.into_iter().enumerate() {
            let lvl = lvl as i64;
            if let Some(list_type) = level_list_type(&definition) {
                list_types.insert((1, lvl), list_type);
            }
            levels.definitions.insert((0, lvl), definition);
        }
        (list_types, levels)
    }

    /// The labels of list 1's paragraphs at `sequence`'s levels, in order.
    fn list_labels(definitions: Vec<NumberingLevel>, sequence: &[i64]) -> Vec<Option<String>> {
        let (list_types, levels) = list_of_levels(definitions);
        let mut counting = ListCounting::default();
        let mut budget = SecurityBudget::with_defaults();
        sequence
            .iter()
            .map(|level| {
                let mut paragraph = Paragraph::new();
                paragraph.numbering_id = Some(1);
                paragraph.numbering_level = Some(*level);
                label_list_paragraph(&paragraph, &list_types, &levels, &mut counting, &mut budget).unwrap()
            })
            .collect()
    }

    fn some_labels(labels: &[&str]) -> Vec<Option<String>> {
        labels.iter().map(|label| Some((*label).to_string())).collect()
    }

    #[test]
    fn test_list_counter_formats() {
        assert_eq!(format_list_counter(7, None).as_deref(), Some("7"));
        assert_eq!(format_list_counter(9, Some("decimalZero")).as_deref(), Some("09"));
        assert_eq!(format_list_counter(10, Some("decimalZero")).as_deref(), Some("10"));
        assert_eq!(format_list_counter(1, Some("lowerLetter")).as_deref(), Some("a"));
        assert_eq!(format_list_counter(27, Some("lowerLetter")).as_deref(), Some("aa"));
        assert_eq!(format_list_counter(54, Some("upperLetter")).as_deref(), Some("BBB"));
        assert_eq!(format_list_counter(9, Some("lowerRoman")).as_deref(), Some("ix"));
        assert_eq!(
            format_list_counter(3999, Some("upperRoman")).as_deref(),
            Some("MMMCMXCIX")
        );
        assert_eq!(format_list_counter(3, Some("none")).as_deref(), Some(""));
        // The last letter count written, and the first refused. ~keep
        assert_eq!(format_list_counter(26 * 32, Some("lowerLetter")), Some("z".repeat(32)));
        assert_eq!(format_list_counter(26 * 32 + 1, Some("lowerLetter")), None);
        assert_eq!(format_list_counter(0, Some("lowerLetter")), None);
        assert_eq!(format_list_counter(0, Some("upperRoman")), None);
        assert_eq!(format_list_counter(4000, Some("upperRoman")), None);
        assert_eq!(format_list_counter(1, Some("chineseCounting")), None);
    }

    #[test]
    fn test_list_label_restarts_deeper_levels() {
        let definitions = vec![numbered_level("decimal", "%1."), numbered_level("lowerLetter", "(%2)")];
        assert_eq!(
            list_labels(definitions, &[0, 1, 1, 0, 1]),
            some_labels(&["1.", "(a)", "(b)", "2.", "(a)"])
        );
    }

    /// `w:lvlRestart` 1 restarts level 3 only when level 1 is used, not level 2.
    #[test]
    fn test_list_label_restarts_after_the_named_level_only() {
        let mut third = numbered_level("lowerRoman", "%3.");
        third.restart = Some(1);
        let definitions = vec![
            numbered_level("decimal", "%1."),
            numbered_level("lowerLetter", "%2."),
            third,
        ];
        assert_eq!(
            list_labels(definitions, &[0, 1, 2, 1, 2, 0, 1, 2]),
            some_labels(&["1.", "a.", "i.", "b.", "ii.", "2.", "a.", "i."])
        );
    }

    /// A restart level that is not above the level, or is not a level, leaves the default:
    /// the level restarts whenever a shallower one is used. ~keep
    #[test]
    fn test_list_label_ignores_a_restart_level_not_above_it() {
        for restart in [3, 5, -1] {
            let mut third = numbered_level("lowerRoman", "%3.");
            third.restart = Some(restart);
            let definitions = vec![
                numbered_level("decimal", "%1."),
                numbered_level("lowerLetter", "%2."),
                third,
            ];
            assert_eq!(
                list_labels(definitions, &[0, 1, 2, 1, 2]),
                some_labels(&["1.", "a.", "i.", "b.", "i."]),
                "w:lvlRestart {restart}"
            );
        }
    }

    #[test]
    fn test_list_label_never_restarts_at_restart_zero() {
        let mut second = numbered_level("lowerLetter", "(%2)");
        second.restart = Some(0);
        let definitions = vec![numbered_level("decimal", "%1."), second];
        assert_eq!(
            list_labels(definitions, &[0, 1, 0, 1]),
            some_labels(&["1.", "(a)", "2.", "(b)"])
        );
    }

    /// `w:isLgl` writes every counter as a decimal, and a `%N` for a deeper level shows nothing.
    #[test]
    fn test_list_label_with_legal_numbering_and_a_deeper_placeholder() {
        let mut second = numbered_level("lowerLetter", "%1.%2");
        second.is_legal = true;
        let definitions = vec![numbered_level("upperLetter", "%1.%2"), second];
        assert_eq!(list_labels(definitions, &[0, 1, 1]), some_labels(&["A.", "1.1", "1.2"]));
    }

    #[test]
    fn test_list_label_starts_at_zero_without_a_start() {
        let mut first = numbered_level("decimal", "%1.");
        first.start = None;
        assert_eq!(list_labels(vec![first], &[0, 0]), some_labels(&["0.", "1."]));
    }

    /// A numbered level whose label comes out empty, here one that shows only a deeper level's
    /// number, keeps no label.
    #[test]
    fn test_list_label_left_off_when_empty() {
        assert_eq!(list_labels(vec![numbered_level("decimal", "%2")], &[0]), vec![None]);
    }

    /// Labels count against the content limit: a long template repeats on every paragraph.
    #[test]
    fn test_list_labels_count_against_the_content_limit() {
        let (list_types, levels) = list_of_levels(vec![numbered_level("decimal", "Question %1.")]);
        let mut document = Document::new();
        for _ in 0..3 {
            let mut paragraph = Paragraph::new();
            paragraph.numbering_id = Some(1);
            paragraph.numbering_level = Some(0);
            document
                .elements
                .push(DocumentElement::Paragraph(document.paragraphs.len()));
            document.paragraphs.push(paragraph);
        }
        document.numbering_defs = list_types;
        document.numbering_levels = levels;

        let roomy = SecurityLimits::default();
        assert!(assign_list_labels(&mut document.clone(), &mut SecurityBudget::from_limits(&roomy)).is_ok());

        // Three labels of 11 bytes do not fit in 30. ~keep
        let tight = SecurityLimits {
            max_content_size: 30,
            ..SecurityLimits::default()
        };
        let result = assign_list_labels(&mut document, &mut SecurityBudget::from_limits(&tight));
        assert!(matches!(result, Err(DocxParseError::SecurityLimit(_))), "{result:?}");
    }

    #[test]
    fn test_numbering_reads_what_a_list_label_needs() {
        let xml = r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="2"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="&#40;%1&#41;"/></w:lvl><w:lvl w:ilvl="1"><w:lvlRestart w:val="0"/><w:isLgl/><w:lvlText w:val="%1.%2"/></w:lvl><w:lvl w:ilvl="2"><w:start w:val="1"/></w:lvl><w:lvl w:ilvl="9"><w:numFmt w:val="decimal"/></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="5"/></w:lvlOverride></w:num><w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:start w:val="4"/><w:lvlText w:val="%1)"/></w:lvl></w:lvlOverride></w:num></w:numbering>"#;
        let parser = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut budget = SecurityBudget::with_defaults();
        let numbering = parser.parse_numbering(xml, &mut budget).unwrap();
        let levels = &numbering.levels;

        assert_eq!(
            levels.definition(1, 0),
            Some(&NumberingLevel {
                start: Some(2),
                num_fmt: Some("lowerLetter".to_string()),
                lvl_text: Some("(%1)".to_string()),
                restart: None,
                is_legal: false,
            })
        );
        assert_eq!(
            levels.definition(1, 1),
            Some(&NumberingLevel {
                start: None,
                num_fmt: None,
                lvl_text: Some("%1.%2".to_string()),
                restart: Some(0),
                is_legal: true,
            })
        );
        // Both lists read the one definition and begin at its start; the second restarts it
        // at 5 where it is first used. ~keep
        assert_eq!(levels.definition(2, 0), levels.definition(1, 0));
        assert_eq!((levels.start(1, 0), levels.start(2, 0)), (2, 2));
        assert_eq!((levels.restart(1, 0), levels.restart(2, 0)), (None, Some(5)));
        // The third list paints level 0 from its own `w:lvlOverride/w:lvl`, and level 1 from
        // the shared definition. ~keep
        assert_eq!(
            levels.definition(3, 0),
            Some(&NumberingLevel {
                start: Some(4),
                num_fmt: None,
                lvl_text: Some("%1)".to_string()),
                restart: None,
                is_legal: false,
            })
        );
        assert_eq!(levels.definition(3, 1), levels.definition(1, 1));
        assert_eq!(levels.shared_definition(3, 0), levels.definition(1, 0));
        assert_eq!(numbering.list_types.get(&(3, 0)), Some(&ListType::Numbered));
        // Word has no level 9, so none is kept. ~keep
        assert_eq!(levels.definitions.len(), 3);
        assert_eq!(numbering.list_types.get(&(1, 0)), Some(&ListType::Numbered));
        // Level 1 writes no `w:numFmt`, which is decimal (§17.9.18). Level 2 has no format and
        // no `w:lvlText` either, so Word shows no number for it and none is counted. ~keep
        assert_eq!(numbering.list_types.get(&(1, 1)), Some(&ListType::Numbered));
        assert_eq!(numbering.list_types.get(&(1, 2)), None);
    }

    /// `word/numbering.xml` holding `body`, read under `limits`.
    fn parse_numbering_with(body: &str, limits: &SecurityLimits) -> Result<Numbering, DocxParseError> {
        let xml = format!(
            r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{body}</w:numbering>"#
        );
        let parser = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        parser.parse_numbering(&xml, &mut SecurityBudget::from_limits(limits))
    }

    /// `word/numbering.xml` holding `body`, as the parser reads it.
    fn numbering_of(body: &str) -> Numbering {
        parse_numbering_with(body, &SecurityLimits::default()).unwrap()
    }

    /// The labels of paragraphs at `sequence`'s `(numId, ilvl)`, in order.
    fn labels_in_order(numbering: &Numbering, sequence: &[(i64, i64)]) -> Vec<Option<String>> {
        let mut counting = ListCounting::default();
        let mut budget = SecurityBudget::with_defaults();
        sequence
            .iter()
            .map(|&(num_id, level)| {
                let mut paragraph = Paragraph::new();
                paragraph.numbering_id = Some(num_id);
                paragraph.numbering_level = Some(level);
                label_list_paragraph(
                    &paragraph,
                    &numbering.list_types,
                    &numbering.levels,
                    &mut counting,
                    &mut budget,
                )
                .unwrap()
            })
            .collect()
    }

    /// A definition with a decimal level 0 and a lettered level 1.
    const SHARED_DEFINITION: &str = r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2)"/></w:lvl></w:abstractNum>"#;

    /// Lists that use one definition share its count, as Word paints them: a second list
    /// carries on from the first, and a `w:startOverride` restarts the count once, where its
    /// list is first used.
    #[test]
    fn test_lists_sharing_a_definition_share_its_count() {
        let numbering = numbering_of(&format!(
            r#"{SHARED_DEFINITION}<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="1"/></w:lvlOverride></w:num>"#
        ));
        assert_eq!(
            labels_in_order(
                &numbering,
                &[(1, 0), (2, 0), (2, 1), (3, 0), (3, 0), (1, 0), (1, 1), (3, 0)]
            ),
            some_labels(&["1.", "2.", "a)", "1.", "2.", "3.", "a)", "4."])
        );
    }

    /// A list's own level definition changes how the level is written, not its count: the
    /// override's roman numbers and the shared letters advance one counter.
    #[test]
    fn test_a_level_override_paints_its_own_format_on_the_shared_count() {
        let numbering = numbering_of(&format!(
            r#"{SHARED_DEFINITION}<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="1"><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerRoman"/><w:lvlText w:val="%2."/></w:lvl></w:lvlOverride></w:num>"#
        ));
        assert_eq!(
            labels_in_order(&numbering, &[(1, 0), (2, 0), (2, 1), (2, 1), (1, 1)]),
            some_labels(&["1.", "2.", "i.", "ii.", "c)"])
        );
    }

    /// An override's `w:start` takes effect only where a `w:startOverride` restarts its list:
    /// the restart begins at that `w:start`, or at the `w:startOverride` value when the
    /// override writes none.
    #[test]
    fn test_a_level_override_starts_only_where_a_start_override_restarts_it() {
        let numbering = numbering_of(&format!(
            r#"{SHARED_DEFINITION}<w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num><w:num w:numId="2"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:lvl w:ilvl="0"><w:start w:val="4"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1)"/></w:lvl></w:lvlOverride></w:num><w:num w:numId="3"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="7"/><w:lvl w:ilvl="0"><w:start w:val="4"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1)"/></w:lvl></w:lvlOverride></w:num><w:num w:numId="4"><w:abstractNumId w:val="0"/><w:lvlOverride w:ilvl="0"><w:startOverride w:val="7"/><w:lvl w:ilvl="0"><w:numFmt w:val="decimal"/><w:lvlText w:val="(%1)"/></w:lvl></w:lvlOverride></w:num>"#
        ));
        assert_eq!(
            labels_in_order(&numbering, &[(2, 0), (2, 0), (1, 0), (3, 0), (4, 0), (4, 0)]),
            some_labels(&["1)", "2)", "3.", "d)", "(7)", "(8)"])
        );
    }

    /// Limits a short template fits and a long one does not: 64 bytes for one string, 128
    /// for all the text.
    fn tight_limits() -> SecurityLimits {
        SecurityLimits {
            max_entity_length: 64,
            max_content_size: 128,
            ..SecurityLimits::default()
        }
    }

    /// A `w:lvlText` or `w:numFmt` longer than an entity may be is refused while
    /// `numbering.xml` is read, before it is kept or painted.
    #[test]
    fn test_numbering_refuses_a_level_string_longer_than_an_entity() {
        let level_of = |properties: &str| {
            format!(
                r#"<w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0">{properties}</w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num>"#
            )
        };
        let too_long = SecurityError::EntityTooLong { length: 80, max: 64 }.to_string();
        let template = "%1".repeat(40);
        let format = "x".repeat(80);
        for properties in [
            format!(r#"<w:numFmt w:val="lowerLetter"/><w:lvlText w:val="{template}"/>"#),
            format!(r#"<w:numFmt w:val="{format}"/><w:lvlText w:val="%1."/>"#),
        ] {
            let result = parse_numbering_with(&level_of(&properties), &tight_limits());
            assert!(
                matches!(&result, Err(DocxParseError::SecurityLimit(message)) if *message == too_long),
                "{properties}: {result:?}"
            );
        }
        // The same level with a short template is read under the same limits. ~keep
        let short = parse_numbering_with(
            &level_of(r#"<w:numFmt w:val="lowerLetter"/><w:lvlText w:val="(%1)"/>"#),
            &tight_limits(),
        );
        assert!(short.is_ok(), "{short:?}");
    }

    /// Each piece of a label counts against the content limit before it is appended, so a
    /// label that would pass the limit stops there instead of being painted in full first.
    #[test]
    fn test_list_label_stops_at_the_content_limit_while_painting() {
        // Thirty placeholders fit in a 64-byte entity. At the last count a letter counter
        // writes, each paints 32 letters: 960 bytes in all, against a limit of 128. ~keep
        let mut level = numbered_level("lowerLetter", &"%1".repeat(30));
        level.start = Some(26 * 32);
        let (list_types, levels) = list_of_levels(vec![level]);
        let mut paragraph = Paragraph::new();
        paragraph.numbering_id = Some(1);
        paragraph.numbering_level = Some(0);
        let mut budget = SecurityBudget::from_limits(&tight_limits());

        let result = label_list_paragraph(
            &paragraph,
            &list_types,
            &levels,
            &mut ListCounting::default(),
            &mut budget,
        );

        // The error reports the running total where painting stopped: one 32-letter piece
        // past the limit, not the whole 960-byte label. ~keep
        assert!(
            matches!(result, Err(SecurityError::ContentTooLarge { size, max: 128 }) if size <= 128 + 32),
            "{result:?}"
        );
    }

    #[test]
    fn test_heading_level_from_style_name() {
        assert_eq!(heading_level_from_style_name("Title"), Some(1));
        assert_eq!(heading_level_from_style_name("Heading1"), Some(1));
        assert_eq!(heading_level_from_style_name("Heading2"), Some(2));
        assert_eq!(heading_level_from_style_name("Heading3"), Some(3));
        assert_eq!(heading_level_from_style_name("Heading6"), Some(6));
        assert_eq!(heading_level_from_style_name("Normal"), None);
    }

    #[test]
    fn test_resolve_heading_level_with_style_catalog() {
        use super::super::styles::{ParagraphProperties, StyleCatalog, StyleDefinition, StyleType};

        let mut doc = Document::new();
        let mut catalog = StyleCatalog::default();

        catalog.styles.insert(
            "CustomHeading".to_string(),
            StyleDefinition {
                id: "CustomHeading".to_string(),
                name: Some("Custom Heading".to_string()),
                style_type: StyleType::Paragraph,
                based_on: None,
                next_style: None,
                is_default: false,
                paragraph_properties: ParagraphProperties {
                    outline_level: Some(2),
                    ..Default::default()
                },
                run_properties: Default::default(),
            },
        );

        doc.style_catalog = Some(catalog);
        assert_eq!(doc.resolve_heading_level("CustomHeading"), Some(3));
    }

    #[test]
    fn test_resolve_heading_level_inheritance_chain() {
        use super::super::styles::{ParagraphProperties, StyleCatalog, StyleDefinition, StyleType};

        let mut doc = Document::new();
        let mut catalog = StyleCatalog::default();

        catalog.styles.insert(
            "ParentStyle".to_string(),
            StyleDefinition {
                id: "ParentStyle".to_string(),
                name: Some("Parent".to_string()),
                style_type: StyleType::Paragraph,
                based_on: None,
                next_style: None,
                is_default: false,
                paragraph_properties: ParagraphProperties {
                    outline_level: Some(0),
                    ..Default::default()
                },
                run_properties: Default::default(),
            },
        );

        catalog.styles.insert(
            "ChildStyle".to_string(),
            StyleDefinition {
                id: "ChildStyle".to_string(),
                name: Some("Child".to_string()),
                style_type: StyleType::Paragraph,
                based_on: Some("ParentStyle".to_string()),
                next_style: None,
                is_default: false,
                paragraph_properties: ParagraphProperties::default(),
                run_properties: Default::default(),
            },
        );

        doc.style_catalog = Some(catalog);
        assert_eq!(doc.resolve_heading_level("ChildStyle"), Some(1));
    }

    #[test]
    fn resolve_outline_level_reports_a_level_inherited_from_a_heading_style() {
        use super::super::styles::{ParagraphProperties, StyleCatalog, StyleDefinition, StyleType};

        let style = |id: &str, based_on: Option<&str>, outline_level: Option<u8>| StyleDefinition {
            id: id.to_string(),
            name: Some(id.to_string()),
            style_type: StyleType::Paragraph,
            based_on: based_on.map(str::to_string),
            next_style: None,
            is_default: false,
            paragraph_properties: ParagraphProperties {
                outline_level,
                ..Default::default()
            },
            run_properties: Default::default(),
        };

        let mut doc = Document::new();
        let mut catalog = StyleCatalog::default();
        for def in [
            style("Heading2", None, Some(1)),
            style("BasedOnHeading", Some("Heading2"), None),
        ] {
            catalog.styles.insert(def.id.clone(), def);
        }
        doc.style_catalog = Some(catalog);

        assert_eq!(doc.resolve_outline_level("BasedOnHeading"), Some(1));
    }

    #[test]
    fn resolve_outline_level_walks_more_than_one_based_on_step() {
        use super::super::styles::{ParagraphProperties, StyleCatalog, StyleDefinition, StyleType};

        let style = |id: &str, based_on: Option<&str>, outline_level: Option<u8>| StyleDefinition {
            id: id.to_string(),
            name: Some(id.to_string()),
            style_type: StyleType::Paragraph,
            based_on: based_on.map(str::to_string),
            next_style: None,
            is_default: false,
            paragraph_properties: ParagraphProperties {
                outline_level,
                ..Default::default()
            },
            run_properties: Default::default(),
        };

        let mut doc = Document::new();
        let mut catalog = StyleCatalog::default();
        for def in [
            style("BaseHeading", None, Some(2)),
            style("Child", Some("BaseHeading"), None),
            style("Grandchild", Some("Child"), None),
        ] {
            catalog.styles.insert(def.id.clone(), def);
        }
        doc.style_catalog = Some(catalog);

        assert_eq!(doc.resolve_outline_level("Grandchild"), Some(2));
    }

    // Issue #4355: `w:outlineLvl w:val="9"` marks body text, not a level-6 heading.
    #[test]
    fn test_resolve_heading_level_outline_level_nine_is_body_text() {
        use super::super::styles::{ParagraphProperties, StyleCatalog, StyleDefinition, StyleType};

        let style = |id: &str, based_on: Option<&str>, outline_level: Option<u8>| StyleDefinition {
            id: id.to_string(),
            name: Some(id.to_string()),
            style_type: StyleType::Paragraph,
            based_on: based_on.map(str::to_string),
            next_style: None,
            is_default: false,
            paragraph_properties: ParagraphProperties {
                outline_level,
                ..Default::default()
            },
            run_properties: Default::default(),
        };

        let mut doc = Document::new();
        let mut catalog = StyleCatalog::default();
        for def in [
            style("Heading1Base", None, Some(0)),
            style("BodyNote", None, Some(9)),
            style("Heading1Body", Some("Heading1Base"), Some(9)),
            style("Level9Heading", None, Some(8)),
            // Values above 9 are also "no outline level"; 255 is the u8 maximum.
            style("BodyTen", None, Some(10)),
            style("BodyMax", None, Some(255)),
            // A style without its own level inherits the 9 from its parent.
            style("ChildOfBody", Some("BodyNote"), None),
            style("ChildOfHeadingBody", Some("Heading1Body"), None),
        ] {
            catalog.styles.insert(def.id.clone(), def);
        }
        doc.style_catalog = Some(catalog);

        assert_eq!(doc.resolve_heading_level("BodyNote"), None);
        assert_eq!(doc.resolve_heading_level("Heading1Body"), None);
        assert_eq!(doc.resolve_heading_level("BodyTen"), None);
        assert_eq!(doc.resolve_heading_level("BodyMax"), None);
        assert_eq!(doc.resolve_heading_level("ChildOfBody"), None);
        assert_eq!(doc.resolve_heading_level("ChildOfHeadingBody"), None);
        assert_eq!(doc.resolve_heading_level("Heading1Base"), Some(1));
        // Word levels 7-9 stay clamped to the markdown maximum of 6.
        assert_eq!(doc.resolve_heading_level("Level9Heading"), Some(6));
    }

    #[test]
    fn test_flat_text_writes_a_heading_label() {
        let mut doc = Document::new();
        let mut paragraph = Paragraph::new();
        paragraph.style = Some("Heading2".to_string());
        paragraph.add_run(Run::new("Prices".to_string()));
        doc.paragraphs.push(paragraph);
        doc.elements.push(DocumentElement::Paragraph(0));
        doc.list_labels.insert(0, "1.1".to_string());

        assert_eq!(doc.to_markdown(false), "## 1.1 Prices");
        assert_eq!(doc.to_plain_text(), "1.1 Prices");
    }

    #[test]
    fn test_underline_rendering() {
        let mut run = Run::new("underlined text".to_string());
        run.underline = true;
        assert_eq!(run.to_markdown(), "<u>underlined text</u>");
    }

    #[test]
    fn test_underline_combined_with_bold_italic() {
        let mut run = Run::new("styled".to_string());
        run.bold = true;
        run.italic = true;
        run.underline = true;
        let md = run.to_markdown();
        assert!(md.contains("<u>"));
        assert!(md.contains("</u>"));
        assert!(md.contains("**"));
        assert!(md.contains("*"));
    }

    #[test]
    fn test_header_footer_excluded_from_output() {
        let mut doc = Document::new();

        let mut header = HeaderFooter::default();
        let mut para = Paragraph::new();
        para.add_run(Run::new("Header Text".to_string()));
        header.paragraphs.push(para);
        doc.headers.push(header);

        let mut body_para = Paragraph::new();
        body_para.add_run(Run::new("Body content".to_string()));
        let idx = doc.paragraphs.len();
        doc.paragraphs.push(body_para);
        doc.elements.push(DocumentElement::Paragraph(idx));

        let mut footer = HeaderFooter::default();
        let mut footer_para = Paragraph::new();
        footer_para.add_run(Run::new("Footer Text".to_string()));
        footer.paragraphs.push(footer_para);
        doc.footers.push(footer);

        let md = doc.to_markdown(true);
        assert!(!md.contains("Header Text"), "Header should not be in markdown output");
        assert!(md.contains("Body content"), "Should contain body content");
        assert!(!md.contains("Footer Text"), "Footer should not be in markdown output");

        let plain = doc.to_plain_text();
        assert!(
            !plain.contains("Header Text"),
            "Header should not be in plain text output"
        );
        assert!(plain.contains("Body content"), "Should contain body content");
        assert!(
            !plain.contains("Footer Text"),
            "Footer should not be in plain text output"
        );

        assert_eq!(doc.headers.len(), 1);
        assert_eq!(doc.footers.len(), 1);
        assert_eq!(doc.headers[0].paragraphs[0].runs[0].text, "Header Text");
        assert_eq!(doc.footers[0].paragraphs[0].runs[0].text, "Footer Text");
    }

    #[test]
    fn test_footnote_reference_in_parsing() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:body>
                <w:p>
                    <w:r>
                        <w:t>See note</w:t>
                    </w:r>
                    <w:r>
                        <w:footnoteReference w:id="2"/>
                    </w:r>
                </w:p>
            </w:body>
        </w:document>"#;

        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        {
            let mut budget = crate::security::SecurityBudget::with_defaults();
            parser_struct
                .parse_document_xml(xml, &mut document, &mut budget)
                .unwrap();
        }

        assert_eq!(document.paragraphs.len(), 1);
        let full_text = document.paragraphs[0].to_text();
        assert!(
            full_text.contains("[^1]"),
            "Should contain the first reference's number [^1], got: {}",
            full_text
        );
    }

    #[test]
    fn test_inline_tab_preserved_between_words() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:body>
                <w:p>
                    <w:r>
                        <w:t>Alpha</w:t>
                        <w:tab/>
                        <w:t>Beta</w:t>
                    </w:r>
                </w:p>
            </w:body>
        </w:document>"#;

        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        {
            let mut budget = crate::security::SecurityBudget::with_defaults();
            parser_struct
                .parse_document_xml(xml, &mut document, &mut budget)
                .unwrap();
        }

        assert_eq!(document.paragraphs.len(), 1);
        let full_text = document.paragraphs[0].to_text();
        assert_eq!(
            full_text, "Alpha\tBeta",
            "Tab character inside a run must separate the words, got: {:?}",
            full_text
        );
    }

    #[test]
    fn test_tab_stop_definition_does_not_emit_tab_character() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:body>
                <w:p>
                    <w:pPr>
                        <w:tabs>
                            <w:tab w:val="left" w:pos="720"/>
                        </w:tabs>
                    </w:pPr>
                    <w:r>
                        <w:t>Alpha</w:t>
                    </w:r>
                </w:p>
            </w:body>
        </w:document>"#;

        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        {
            let mut budget = crate::security::SecurityBudget::with_defaults();
            parser_struct
                .parse_document_xml(xml, &mut document, &mut budget)
                .unwrap();
        }

        assert_eq!(document.paragraphs.len(), 1);
        let full_text = document.paragraphs[0].to_text();
        assert_eq!(
            full_text, "Alpha",
            "Tab-stop definition in w:pPr/w:tabs must not emit a tab character, got: {:?}",
            full_text
        );
    }

    fn parse_footnotes_xml(xml: &str) -> Vec<Note> {
        parse_footnotes_with_budget(xml, &mut SecurityBudget::with_defaults()).unwrap()
    }

    fn parse_footnotes_with_budget(xml: &str, budget: &mut SecurityBudget) -> Result<Vec<Note>, DocxParseError> {
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut notes = Vec::new();
        let mut warnings = Vec::new();
        parser_struct.parse_notes(
            xml,
            &mut notes,
            NoteType::Footnote,
            &mut DocumentReferences::default(),
            budget,
            &mut warnings,
        )?;
        Ok(notes)
    }

    #[test]
    fn test_separator_footnotes_filtered() {
        // LibreOffice numbers the separators 0 and 1 and its first note 2.
        let xml = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:footnote w:type="separator" w:id="0">
                <w:p><w:r><w:separator/></w:r></w:p>
            </w:footnote>
            <w:footnote w:type="continuationSeparator" w:id="1">
                <w:p><w:r><w:continuationSeparator/></w:r></w:p>
            </w:footnote>
            <w:footnote w:id="2">
                <w:p><w:r><w:t>Actual footnote</w:t></w:r></w:p>
            </w:footnote>
        </w:footnotes>"#;

        let notes = parse_footnotes_xml(xml);

        assert_eq!(notes.len(), 1, "Only actual footnote should remain");
        assert_eq!(notes[0].id, "2");
    }

    #[test]
    fn test_word_first_footnote_is_kept() {
        // Word numbers the separators -1 and 0, so its first real note is id 1.
        let xml = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
            <w:footnote w:type="separator" w:id="-1">
                <w:p><w:r><w:separator/></w:r></w:p>
            </w:footnote>
            <w:footnote w:type="continuationSeparator" w:id="0">
                <w:p><w:r><w:continuationSeparator/></w:r></w:p>
            </w:footnote>
            <w:footnote w:id="1">
                <w:p><w:r><w:t>First footnote</w:t></w:r></w:p>
            </w:footnote>
            <w:footnote w:type="normal" w:id="2">
                <w:p><w:r><w:t>Second footnote</w:t></w:r></w:p>
            </w:footnote>
            <w:footnote w:type="continuationNotice" w:id="3">
                <w:p><w:r><w:t>continued on next page</w:t></w:r></w:p>
            </w:footnote>
        </w:footnotes>"#;

        let notes = parse_footnotes_xml(xml);
        let ids: Vec<&str> = notes.iter().map(|note| note.id.as_str()).collect();

        assert_eq!(
            ids,
            ["1", "2"],
            "real notes kept, separators and the continuation notice skipped"
        );
    }

    fn create_minimal_zip() -> Vec<u8> {
        use std::io::Write;
        let buf = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut zip = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(b"<w:document/>").unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn test_is_format_enabled_no_val() {
        let xml = r#"<w:b/>"#;
        let mut reader = Reader::from_str(xml);
        let mut buf = Vec::new();
        if let Ok(Event::Empty(ref e)) = reader.read_event_into(&mut buf) {
            assert!(is_format_enabled(e));
        }
    }

    #[test]
    fn test_security_valid_minimal_archive() {
        use std::io::Cursor;
        let zip_data = vec![
            0x50, 0x4b, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ];
        let cursor = Cursor::new(zip_data);
        let result = DocxParser::new(cursor, &default_limits(), ParseOptions::default());
        assert!(
            result.is_ok(),
            "Empty valid ZIP should pass security checks: {:?}",
            result.err()
        );
    }

    #[test]
    fn test_security_default_entry_limit_is_reasonable() {
        assert!(
            SecurityLimits::default().max_files_in_archive >= 1_000,
            "Entry limit must be at least 1,000"
        );
    }

    /// A DOCX package whose `name` part carries a comment that pads it past `padding` bytes
    /// while adding no text, so that only the member cap can refuse it.
    fn docx_with_padded_part(name: &str, padding: usize) -> Vec<u8> {
        use std::io::{Cursor, Write};

        const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let pad = format!("<!--{}-->", "x".repeat(padding));
        let is_header = name == "word/header1.xml";
        let section = if is_header {
            format!(r#"<w:sectPr xmlns:r="{REL}"><w:headerReference w:type="default" r:id="rId1"/></w:sectPr>"#)
        } else {
            String::new()
        };
        let document = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}<w:body><w:p><w:r><w:t>Hi</w:t></w:r></w:p>{section}</w:body></w:document>"#,
            if name == "word/document.xml" { pad.as_str() } else { "" }
        );
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document.as_bytes()).unwrap();
        if name != "word/document.xml" {
            zip.start_file(name, options).unwrap();
            let root = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
            let tag = if is_header { "w:hdr" } else { "w:comments" };
            zip.write_all(format!("<{tag} {root}>{pad}</{tag}>").as_bytes())
                .unwrap();
        }
        if is_header {
            zip.start_file("word/_rels/document.xml.rels", options).unwrap();
            let rels = format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/header" Target="header1.xml"/></Relationships>"#
            );
            zip.write_all(rels.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn a_part_over_the_member_cap_is_a_security_error_not_a_truncation() {
        let limits = SecurityLimits {
            max_content_size: 2048,
            ..SecurityLimits::default()
        };
        // The comments and header parts are optional: a refused one must not be dropped with a warning.
        for name in ["word/document.xml", "word/comments.xml", "word/header1.xml"] {
            let data = docx_with_padded_part(name, 4096);
            let mut budget = SecurityBudget::from_limits(&limits);

            let result = parse_document(&data, &mut budget, &limits);

            assert!(
                matches!(&result, Err(XbergError::Security { message, .. }) if message.ends_with("(max: 2048 bytes)")),
                "{name}: {:?}",
                result.err()
            );
            let mut roomy = SecurityBudget::with_defaults();
            assert!(parse_document(&data, &mut roomy, &default_limits()).is_ok(), "{name}");
        }
    }

    #[test]
    fn test_security_normal_docx_passes() {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(b"<w:document/>").unwrap();

        zip.start_file("docProps/core.xml", options).unwrap();
        zip.write_all(b"<cp:coreProperties/>").unwrap();

        let cursor = zip.finish().unwrap();
        let data = cursor.into_inner();

        let result = Package::open(Cursor::new(data), &default_limits());
        assert!(
            result.is_ok(),
            "A normal small archive must pass security validation: {:?}",
            result.err()
        );
    }

    #[test]
    fn test_security_rejects_too_many_entries() {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        for i in 0..10_001 {
            zip.start_file(format!("file_{}.txt", i), options).unwrap();
            zip.write_all(b"").unwrap();
        }

        let cursor = zip.finish().unwrap();
        let data = cursor.into_inner();

        let result = Package::open(Cursor::new(data), &default_limits());
        assert!(result.is_err(), "Archive with >10,000 entries must be rejected");

        let err_msg = format!("{}", result.unwrap_err());
        assert!(
            err_msg.contains("10001") && err_msg.contains("10000"),
            "Error should mention actual and limit counts, got: {}",
            err_msg
        );
    }

    /// GH#639: `Package::open` must honour a caller-supplied limit rather
    /// than a hardcoded ceiling. A limit above 10,000 would pass under the old hardcoded
    /// constant too, so this stays well under it - only reading `max_entries` catches it.
    #[test]
    fn test_security_rejects_too_many_entries_under_configured_limit() {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        for i in 0..5 {
            zip.start_file(format!("file_{}.txt", i), options).unwrap();
            zip.write_all(b"").unwrap();
        }

        let cursor = zip.finish().unwrap();
        let data = cursor.into_inner();

        let limits = SecurityLimits {
            max_files_in_archive: 3,
            ..SecurityLimits::default()
        };
        let result = Package::open(Cursor::new(data), &limits);
        assert!(
            result.is_err(),
            "5 entries must be rejected against a configured limit of 3"
        );

        let err_msg = format!("{}", result.unwrap_err());
        assert!(
            err_msg.contains('5') && err_msg.contains('3'),
            "Error should mention actual and configured limit counts, got: {}",
            err_msg
        );
    }

    /// Sibling of the rejection test above: the same entry count under a configured
    /// limit that comfortably fits it must pass.
    #[test]
    fn test_security_allows_entries_within_configured_limit() {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        for i in 0..5 {
            zip.start_file(format!("file_{}.txt", i), options).unwrap();
            zip.write_all(b"").unwrap();
        }

        let cursor = zip.finish().unwrap();
        let data = cursor.into_inner();

        let limits = SecurityLimits {
            max_files_in_archive: 10,
            ..SecurityLimits::default()
        };
        let result = Package::open(Cursor::new(data), &limits);
        assert!(
            result.is_ok(),
            "5 entries must pass against a configured limit of 10: {:?}",
            result.err()
        );
    }

    #[test]
    fn test_security_rejects_oversized_file() {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(&[b'x'; 1024]).unwrap();

        let cursor = zip.finish().unwrap();
        let data = cursor.into_inner();

        let result = Package::open(Cursor::new(data), &default_limits());
        assert!(
            result.is_ok(),
            "A 1 KB file must pass size validation: {:?}",
            result.err()
        );
    }

    /// Helper: create a minimal DOCX ZIP with the given XML as word/document.xml.
    fn create_test_docx(document_xml: &str) -> Vec<u8> {
        use std::io::{Cursor, Write};

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document_xml.as_bytes()).unwrap();

        let cursor = zip.finish().unwrap();
        cursor.into_inner()
    }

    #[test]
    fn test_nested_table_parsing() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc>
          <w:p><w:r><w:t>Outer Cell 1</w:t></w:r></w:p>
          <w:tbl>
            <w:tr>
              <w:tc>
                <w:p><w:r><w:t>Inner Cell</w:t></w:r></w:p>
              </w:tc>
            </w:tr>
          </w:tbl>
        </w:tc>
        <w:tc>
          <w:p><w:r><w:t>Outer Cell 2</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse_document should succeed");

        assert_eq!(doc.tables.len(), 1, "Expected exactly 1 (outer) table");

        let table = &doc.tables[0];
        assert_eq!(table.rows.len(), 1, "Outer table should have 1 row");
        assert_eq!(table.rows[0].cells.len(), 2, "Outer row should have 2 cells");

        let cell0 = &table.rows[0].cells[0];
        let cell0_texts: Vec<String> = cell0.paragraphs.iter().map(|p| p.to_text()).collect();
        assert!(
            cell0_texts.iter().any(|t| t.contains("Outer Cell 1")),
            "First cell must contain 'Outer Cell 1', got: {:?}",
            cell0_texts
        );
        assert!(
            cell0_texts.iter().any(|t| t.contains("Inner Cell")),
            "First cell must contain flattened 'Inner Cell', got: {:?}",
            cell0_texts
        );

        let cell1 = &table.rows[0].cells[1];
        let cell1_texts: Vec<String> = cell1.paragraphs.iter().map(|p| p.to_text()).collect();
        assert!(
            cell1_texts.iter().any(|t| t.contains("Outer Cell 2")),
            "Second cell must contain 'Outer Cell 2', got: {:?}",
            cell1_texts
        );
    }

    #[test]
    fn test_parser_loads_styles() {
        use std::io::{Cursor, Write};

        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:outlineLvl w:val="0"/></w:pPr>
    <w:rPr><w:b/><w:sz w:val="32"/></w:rPr>
  </w:style>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
</w:styles>"#;

        let doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:r><w:t>Hello</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let buffer = Vec::new();
        let cursor = Cursor::new(buffer);
        let mut zip = zip::ZipWriter::new(cursor);
        let options = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(doc_xml.as_bytes()).unwrap();
        zip.start_file("word/styles.xml", options).unwrap();
        zip.write_all(styles_xml.as_bytes()).unwrap();

        let cursor = zip.finish().unwrap();
        let bytes = cursor.into_inner();

        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("should parse");

        assert!(doc.style_catalog.is_some(), "Style catalog should be loaded");
        let catalog = doc.style_catalog.as_ref().unwrap();
        assert!(catalog.styles.contains_key("Heading1"));
        assert!(catalog.styles.contains_key("Normal"));

        let h1 = &catalog.styles["Heading1"];
        assert_eq!(h1.run_properties.bold, Some(true));
        assert_eq!(h1.run_properties.font_size_half_points, Some(32));
        assert_eq!(h1.paragraph_properties.outline_level, Some(0));
    }

    #[test]
    fn test_table_properties_integration() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tblPr>
        <w:tblStyle w:val="TableGrid"/>
        <w:tblW w:w="5000" w:type="dxa"/>
        <w:jc w:val="center"/>
      </w:tblPr>
      <w:tblGrid>
        <w:gridCol w:w="2500"/>
        <w:gridCol w:w="2500"/>
      </w:tblGrid>
      <w:tr>
        <w:trPr>
          <w:tblHeader/>
        </w:trPr>
        <w:tc>
          <w:tcPr>
            <w:tcW w:w="2500" w:type="dxa"/>
            <w:shd w:val="clear" w:fill="D9E2F3"/>
          </w:tcPr>
          <w:p><w:r><w:t>Header 1</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:tcPr>
            <w:tcW w:w="2500" w:type="dxa"/>
            <w:gridSpan w:val="1"/>
          </w:tcPr>
          <w:p><w:r><w:t>Header 2</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
      <w:tr>
        <w:tc>
          <w:tcPr>
            <w:vMerge w:val="restart"/>
          </w:tcPr>
          <w:p><w:r><w:t>Merged</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:p><w:r><w:t>Data</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");

        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];

        let tbl_props = table.properties.as_ref().expect("table should have properties");
        assert_eq!(tbl_props.style_id.as_deref(), Some("TableGrid"));
        assert_eq!(tbl_props.alignment.as_deref(), Some("center"));
        assert!(tbl_props.width.is_some());
        assert_eq!(tbl_props.width.as_ref().unwrap().value, 5000);

        let grid = table.grid.as_ref().expect("table should have grid");
        assert_eq!(grid.columns, vec![2500, 2500]);

        let row0 = &table.rows[0];
        let row_props = row0.properties.as_ref().expect("header row should have properties");
        assert!(row_props.is_header);

        let cell00 = &row0.cells[0];
        let cell_props = cell00.properties.as_ref().expect("cell should have properties");
        assert!(cell_props.shading.is_some());
        assert_eq!(cell_props.shading.as_ref().unwrap().fill.as_deref(), Some("D9E2F3"));

        let cell10 = &table.rows[1].cells[0];
        let cell10_props = cell10.properties.as_ref().expect("merged cell should have properties");
        assert_eq!(
            cell10_props.v_merge,
            Some(crate::extraction::docx::table::VerticalMerge::Restart)
        );
    }

    #[test]
    fn test_tracked_deleted_table_row_is_dropped_and_inserted_row_kept() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A" w:date="2024-01-01T00:00:00Z"/></w:trPr>
        <w:tc><w:p><w:r><w:t>GoneHead</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>GoneHead2</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:trPr><w:tblHeader/></w:trPr>
        <w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Age</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:trPr><w:del w:id="2" w:author="A" w:date="2024-01-01T00:00:00Z"></w:del></w:trPr>
        <w:tc><w:p><w:r><w:t>Bob</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>99</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:trPr><w:ins w:id="3" w:author="A" w:date="2024-01-01T00:00:00Z"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Alice</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>30</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");

        let table = &doc.tables[0];
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.to_markdown(), "| Name  | Age |\n| ----- | --- |\n| Alice | 30  |");
        assert_eq!(
            table.to_cell_grid(Paragraph::runs_to_markdown),
            vec![vec!["Name", "Age"], vec!["Alice", "30"]]
        );
    }

    #[test]
    fn a_paragraph_keeps_its_current_style_and_numbering_over_tracked_older_ones() {
        // Each paragraph's `w:pPrChange` records the properties it had before a tracked change.
        let paragraph = |current: &str, older: &str, text: &str| {
            format!(
                r#"<w:p><w:pPr>{current}<w:pPrChange w:id="9" w:author="A"><w:pPr>{older}</w:pPr></w:pPrChange></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
            )
        };
        let numbered = |level: u8| format!(r#"<w:numPr><w:ilvl w:val="{level}"/><w:numId w:val="1"/></w:numPr>"#);
        let paragraphs = [
            paragraph("", &numbered(0), "NUMBERING_REMOVED"),
            paragraph(&numbered(0), &numbered(1), "LEVEL_RAISED"),
            paragraph(
                r#"<w:pStyle w:val="Heading1"/>"#,
                r#"<w:pStyle w:val="Normal"/>"#,
                "RESTYLED",
            ),
        ]
        .concat();
        let xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paragraphs}<w:tbl><w:tr><w:tc>{paragraphs}</w:tc></w:tr></w:tbl></w:body></w:document>"#
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let cell_paragraphs = doc.tables[0].rows[0].cells[0].paragraphs.iter();
        let properties: Vec<_> = doc
            .paragraphs
            .iter()
            .chain(cell_paragraphs)
            .map(|p| (p.to_text(), p.style.as_deref(), p.numbering_id, p.numbering_level))
            .collect();
        let expected = [
            ("NUMBERING_REMOVED".to_string(), None, None, None),
            ("LEVEL_RAISED".to_string(), None, Some(1), Some(0)),
            ("RESTYLED".to_string(), Some("Heading1"), None, None),
        ];
        assert_eq!(properties, [expected.clone(), expected].concat());
    }

    #[test]
    fn a_numbered_paragraph_without_a_level_is_at_level_zero() {
        let paragraphs = [
            // Only `w:numId` now; the tracked older properties had a level.
            r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr><w:pPrChange w:id="9" w:author="A"><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>TRACKED</w:t></w:r></w:p>"#,
            r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>UNTRACKED</w:t></w:r></w:p>"#,
            // `w:numId="0"` removes numbering, so it gets no level.
            r#"<w:p><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr><w:r><w:t>REMOVED</w:t></w:r></w:p>"#,
        ]
        .concat();
        let xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{paragraphs}<w:tbl><w:tr><w:tc>{paragraphs}</w:tc></w:tr></w:tbl></w:body></w:document>"#
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let cell_paragraphs = doc.tables[0].rows[0].cells[0].paragraphs.iter();
        let numbering: Vec<_> = doc
            .paragraphs
            .iter()
            .chain(cell_paragraphs)
            .map(|p| (p.to_text(), p.numbering_id, p.numbering_level))
            .collect();
        let expected = [
            ("TRACKED".to_string(), Some(1), Some(0)),
            ("UNTRACKED".to_string(), Some(1), Some(0)),
            ("REMOVED".to_string(), Some(0), None),
        ];
        assert_eq!(numbering, [expected.clone(), expected].concat());
        let markdown = doc.to_markdown(true);
        assert!(markdown.starts_with("- TRACKED\n- UNTRACKED\nREMOVED\n"), "{markdown}");
    }

    #[test]
    fn test_tracked_properties_change_does_not_delete_a_live_row() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr>
          <w:tblHeader/>
          <w:trPrChange w:id="1" w:author="A">
            <w:trPr><w:del w:id="2" w:author="A"/></w:trPr>
          </w:trPrChange>
        </w:trPr>
        <w:tc><w:p><w:r><w:t>Live</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let table = &doc.tables[0];
        assert_eq!(table.rows.len(), 1);
        assert!(table.rows[0].properties.as_ref().is_some_and(|p| p.is_header));
        assert_eq!(table.to_cell_grid(Paragraph::runs_to_markdown), vec![vec!["Live"]]);
    }

    #[test]
    fn test_deleted_vmerge_restart_row_leaves_a_blank_continuation() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A"/></w:trPr>
        <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>Top</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let table = &doc.tables[0];
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.to_cell_grid(Paragraph::runs_to_markdown), vec![vec![""]]);
    }

    #[test]
    fn test_table_with_every_row_deleted_renders_nothing() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr><w:trPr><w:del w:id="1" w:author="A"/></w:trPr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc></w:tr>
      <w:tr><w:trPr><w:del w:id="2" w:author="A"/></w:trPr><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert_eq!(doc.tables[0].rows.len(), 0);
        assert_eq!(doc.tables[0].to_markdown(), "");
    }

    #[test]
    fn test_nested_table_inside_a_deleted_row_is_dropped_with_it() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A"/></w:trPr>
        <w:tc>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          <w:p><w:r><w:t>Outer gone</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
      <w:tr><w:tc><w:p><w:r><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].to_cell_grid(Paragraph::runs_to_markdown),
            vec![vec!["Kept"]]
        );
    }

    /// Cell grid of the first table of a body made of `rows` (each row's `<w:tc>` list).
    fn deleted_cell_grid(rows: &[&str]) -> Vec<Vec<String>> {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl>{}</w:tbl></w:body>
</w:document>"#,
            rows.iter().map(|r| format!("<w:tr>{r}</w:tr>")).collect::<String>()
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        doc.tables[0].to_cell_grid(Paragraph::runs_to_markdown)
    }

    fn tc(text: &str) -> String {
        format!(r#"<w:tc><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"#)
    }

    fn deleted_tc(props: &str, text: &str) -> String {
        format!(
            r#"<w:tc><w:tcPr><w:cellDel w:id="1" w:author="A"/>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>"#
        )
    }

    #[test]
    fn test_deleted_middle_cell_is_dropped_and_later_cells_shift_left() {
        let row = format!("{}{}{}", tc("A"), deleted_tc("", "B"), tc("C"));
        let grid = deleted_cell_grid(&[&row, &format!("{}{}{}", tc("D"), tc("E"), tc("F"))]);
        assert_eq!(grid, vec![vec!["A", "C", ""], vec!["D", "E", "F"]]);
    }

    #[test]
    fn test_deleted_first_and_last_cells_are_dropped() {
        let first = format!("{}{}{}", deleted_tc("", "A"), tc("B"), tc("C"));
        let last = format!("{}{}{}", tc("D"), tc("E"), deleted_tc("", "F"));
        let grid = deleted_cell_grid(&[&first, &last]);
        assert_eq!(grid, vec![vec!["B", "C"], vec!["D", "E"]]);
    }

    #[test]
    fn test_deleted_spanning_cell_pads_every_column_it_covered() {
        let row = format!("{}{}", deleted_tc(r#"<w:gridSpan w:val="2"/>"#, "Wide"), tc("Kept"));
        let grid = deleted_cell_grid(&[&row, &format!("{}{}{}", tc("A"), tc("B"), tc("C"))]);
        assert_eq!(grid, vec![vec!["Kept", "", ""], vec!["A", "B", "C"]]);
    }

    #[test]
    fn test_deleted_vmerge_restart_cell_leaves_its_continuation_blank() {
        let first = format!("{}{}", deleted_tc(r#"<w:vMerge w:val="restart"/>"#, "Top"), tc("R1"));
        let second = format!(r#"<w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>{}"#, tc("R2"));
        let grid = deleted_cell_grid(&[&first, &second]);
        assert_eq!(grid, vec![vec!["R1", ""], vec!["", "R2"]]);
    }

    #[test]
    fn test_cell_del_inside_tcprchange_does_not_delete_the_cell() {
        let changed = r#"<w:tc><w:tcPr><w:gridSpan w:val="2"/><w:tcPrChange w:id="1" w:author="A"><w:tcPr><w:cellDel w:id="2" w:author="A"/><w:gridSpan w:val="1"/></w:tcPr></w:tcPrChange></w:tcPr><w:p><w:r><w:t>Stays</w:t></w:r></w:p></w:tc>"#;
        let grid = deleted_cell_grid(&[changed]);
        assert_eq!(grid, vec![vec!["Stays", ""]]);
    }

    #[test]
    fn test_deleting_a_column_in_every_row_leaves_no_empty_column() {
        let r1 = format!("{}{}{}", tc("A"), deleted_tc("", "B"), tc("C"));
        let r2 = format!("{}{}{}", tc("D"), deleted_tc("", "E"), tc("F"));
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{r1}</w:tr><w:tr>{r2}</w:tr></w:tbl></w:body>
</w:document>"#
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert_eq!(
            doc.tables[0].to_cell_grid(Paragraph::runs_to_markdown),
            vec![vec!["A", "C"], vec!["D", "F"]]
        );
        assert_eq!(
            doc.tables[0].to_markdown(),
            "| A   | C   |\n| --- | --- |\n| D   | F   |"
        );
    }

    #[test]
    fn test_row_whose_every_cell_is_deleted_is_dropped() {
        let all_gone = format!("{}{}", deleted_tc("", "X"), deleted_tc("", "Y"));
        let live = format!("{}{}", tc("A"), tc("B"));
        let grid = deleted_cell_grid(&[&all_gone, &live]);
        assert_eq!(grid, vec![vec!["A", "B"]]);
    }

    #[test]
    fn test_row_that_was_empty_to_begin_with_is_kept() {
        let grid = deleted_cell_grid(&["", &tc("A")]);
        assert_eq!(grid, vec![vec![], vec!["A"]]);
    }

    #[test]
    fn test_header_row_with_every_cell_deleted_is_dropped_with_its_separator() {
        let header = format!(
            r#"<w:trPr><w:tblHeader/></w:trPr>{}{}"#,
            deleted_tc("", "H1"),
            deleted_tc("", "H2")
        );
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{header}</w:tr><w:tr>{}{}</w:tr></w:tbl></w:body>
</w:document>"#,
            tc("a"),
            tc("b")
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert_eq!(doc.tables[0].rows.len(), 1);
        assert_eq!(doc.tables[0].to_markdown(), "| a   | b   |\n| --- | --- |");
    }

    #[test]
    fn test_cell_del_only_inside_tcprchange_keeps_the_cell() {
        let changed = r#"<w:tc><w:tcPr><w:tcPrChange w:id="1" w:author="A"><w:tcPr><w:cellDel w:id="2" w:author="A"/></w:tcPr></w:tcPrChange></w:tcPr><w:p><w:r><w:t>Stays</w:t></w:r></w:p></w:tc>"#;
        let grid = deleted_cell_grid(&[changed]);
        assert_eq!(grid, vec![vec!["Stays"]]);
    }

    #[test]
    fn test_previous_vmerge_and_width_inside_tcprchange_do_not_leak_into_the_cell() {
        let changed = r#"<w:tc><w:tcPr><w:tcPrChange w:id="1" w:author="A"><w:tcPr><w:tcW w:w="999" w:type="dxa"/><w:vMerge/></w:tcPr></w:tcPrChange></w:tcPr><w:p><w:r><w:t>Live</w:t></w:r></w:p></w:tc>"#;
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{changed}</w:tr></w:tbl></w:body>
</w:document>"#
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let props = doc.tables[0].rows[0].cells[0].properties.as_ref().expect("properties");
        assert!(props.v_merge.is_none() && props.width.is_none(), "{props:?}");
        assert_eq!(
            doc.tables[0].to_cell_grid(Paragraph::runs_to_markdown),
            vec![vec!["Live"]]
        );
    }

    #[test]
    fn test_deleted_cell_in_a_row_with_grid_before_and_after_keeps_its_live_cells_in_place() {
        let row = format!(
            r#"<w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="1"/></w:trPr>{}{}"#,
            deleted_tc("", "Gone"),
            tc("Kept")
        );
        let full = format!("{}{}{}{}", tc("A"), tc("B"), tc("C"), tc("D"));
        let grid = deleted_cell_grid(&[&row, &full]);
        assert_eq!(grid, vec![vec!["", "Kept", "", ""], vec!["A", "B", "C", "D"]]);
    }

    #[test]
    fn test_page_break_inside_a_deleted_cell_is_not_emitted() {
        let row = format!(
            r#"<w:tc><w:tcPr><w:cellDel w:id="1" w:author="A"/></w:tcPr><w:p><w:r><w:t>Gone</w:t><w:br w:type="page"/></w:r></w:p></w:tc>{}"#,
            tc("Kept")
        );
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{row}</w:tr></w:tbl></w:body>
</w:document>"#
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert!(
            !doc.elements.iter().any(|e| matches!(e, DocumentElement::PageBreak)),
            "elements: {:?}",
            doc.elements
        );
    }

    #[test]
    fn test_deleted_cell_text_does_not_make_the_next_live_hint_look_new() {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl>
    <w:tr><w:tc><w:p><w:r><w:t>Live</w:t><w:br w:type="page"/></w:r></w:p></w:tc></w:tr>
    <w:tr>{}<w:tc><w:p><w:r><w:lastRenderedPageBreak/><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr>
  </w:tbl></w:body>
</w:document>"#,
            deleted_tc("", "Gone")
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let breaks = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(breaks, 1, "elements: {:?}", doc.elements);
    }

    #[test]
    fn test_nested_table_inside_a_deleted_cell_is_dropped_and_later_content_survives() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc>
          <w:tcPr><w:cellDel w:id="1" w:author="A"/></w:tcPr>
          <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Inner</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          <w:p><w:r><w:t>Outer gone</w:t></w:r></w:p>
        </w:tc>
        <w:tc><w:p><w:r><w:t>Kept</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>After</w:t></w:r></w:p>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert_eq!(doc.tables.len(), 1);
        assert_eq!(
            doc.tables[0].to_cell_grid(Paragraph::runs_to_markdown),
            vec![vec!["Kept"]]
        );
        assert!(
            doc.paragraphs.iter().any(|p| p.to_text().contains("After")),
            "text after the table must survive a deleted cell: {:?}",
            doc.paragraphs
        );
    }

    #[test]
    fn test_inserted_cell_is_kept() {
        let inserted =
            r#"<w:tc><w:tcPr><w:cellIns w:id="1" w:author="A"/></w:tcPr><w:p><w:r><w:t>New</w:t></w:r></w:p></w:tc>"#;
        let grid = deleted_cell_grid(&[&format!("{inserted}{}", tc("Old"))]);
        assert_eq!(grid, vec![vec!["New", "Old"]]);
    }

    #[test]
    fn test_deleted_header_row_cell_is_dropped() {
        let header = format!(
            r#"<w:trPr><w:tblHeader/></w:trPr>{}{}{}"#,
            tc("H1"),
            deleted_tc("", "H2"),
            tc("H3")
        );
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr>{header}</w:tr><w:tr>{}{}{}</w:tr></w:tbl></w:body>
</w:document>"#,
            tc("a"),
            tc("b"),
            tc("c")
        );
        let bytes = create_test_docx(&xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let md = doc.tables[0].to_markdown();
        assert!(!md.contains("H2"), "{md}");
        let lines: Vec<&str> = md.lines().collect();
        assert_eq!(lines.len(), 3, "{md}");
        assert!(lines[0].contains("H1") && lines[0].contains("H3"), "{md}");
        assert!(lines[1].contains("---"), "{md}");
        assert_eq!(doc.tables[0].to_plain_text(), "H1\tH3\t\na\tb\tc\n");
    }

    #[test]
    fn test_page_break_inside_a_deleted_row_is_not_emitted() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Gone</w:t><w:br w:type="page"/></w:r></w:p></w:tc>
      </w:tr>
      <w:tr><w:tc><w:p><w:r><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        assert!(
            !doc.elements.iter().any(|e| matches!(e, DocumentElement::PageBreak)),
            "elements: {:?}",
            doc.elements
        );
    }

    #[test]
    fn a_page_break_inside_a_tracked_deletion_or_move_source_is_not_emitted() {
        for wrapper in ["del", "moveFrom"] {
            let xml = format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Before</w:t></w:r><w:{wrapper} w:id="1" w:author="A"><w:r><w:br w:type="page"/></w:r></w:{wrapper}><w:r><w:t>After</w:t></w:r></w:p>
  </w:body>
</w:document>"#
            );
            let bytes = create_test_docx(&xml);
            let mut budget = SecurityBudget::with_defaults();
            let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
            assert!(
                !doc.elements.iter().any(|e| matches!(e, DocumentElement::PageBreak)),
                "{wrapper}: {:?}",
                doc.elements
            );
        }
    }

    const FIELD_BEGIN: &str = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#;
    const FIELD_SEPARATE: &str = r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    const FIELD_END: &str = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;

    /// The first paragraph of a document whose body is one paragraph of `runs`.
    fn parse_paragraph(runs: &str) -> Paragraph {
        let xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p>{runs}</w:p></w:body></w:document>"#
        );
        let mut budget = SecurityBudget::with_defaults();
        let mut doc =
            parse_document(&create_test_docx(&xml), &mut budget, &default_limits()).expect("test body parses");
        doc.paragraphs.remove(0)
    }

    fn instruction_run(instruction: &str) -> String {
        format!(r#"<w:r><w:instrText xml:space="preserve"> {instruction} </w:instrText></w:r>"#)
    }

    fn text_run(text: &str) -> String {
        format!(r#"<w:r><w:t xml:space="preserve">{text}</w:t></w:r>"#)
    }

    fn field(instruction: &str, result: &str) -> String {
        let instruction = instruction_run(instruction);
        format!("{FIELD_BEGIN}{instruction}{FIELD_SEPARATE}{result}{FIELD_END}")
    }

    #[test]
    fn the_result_of_a_field_in_an_instruction_is_left_out() {
        let amount = field("MERGEFIELD Amount", &text_run("1500"));
        let other = field(
            "MERGEFIELD Other",
            r#"<w:r><w:t>555</w:t><w:noBreakHyphen/><w:tab/><w:br/><w:sym w:font="Arial" w:char="0041"/></w:r>
            <m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>"#,
        );
        let compare = instruction_run(r#"> 1000 "high" "low""#);
        let nested = |inner: &str| {
            let start = instruction_run("IF");
            let result = text_run("high");
            format!("{FIELD_BEGIN}{start}{inner}{compare}{FIELD_SEPARATE}{result}{FIELD_END}")
        };
        for field in [nested(&amount), nested(&other), nested(&nested(&amount))] {
            let paragraph = parse_paragraph(&format!("{}{field}{}", text_run("Rate: "), text_run(" now")));
            assert_eq!(paragraph.to_text(), "Rate: high now", "{field}");
        }
    }

    /// Markers, results and the text around them can share a run.
    #[test]
    fn the_result_of_a_field_in_an_instruction_is_left_out_of_a_shared_run() {
        const BEGIN: &str = r#"<w:fldChar w:fldCharType="begin"/>"#;
        const SEPARATE: &str = r#"<w:fldChar w:fldCharType="separate"/>"#;
        const END: &str = r#"<w:fldChar w:fldCharType="end"/>"#;
        let parts = [
            "<w:t>Größe: </w:t>",
            BEGIN,
            "<w:instrText>IF</w:instrText>",
            BEGIN,
            "<w:instrText>MERGEFIELD Amount</w:instrText>",
            SEPARATE,
            "<w:t>1500</w:t>",
            END,
            "<w:instrText>&gt; 1000 \"high\" \"low\"</w:instrText>",
            SEPARATE,
            "<w:t>high</w:t>",
            END,
            "<w:t> now</w:t>",
        ];
        for split in 0..parts.len() {
            let (first, second) = parts.split_at(split);
            let run = |parts: &[&str]| format!("<w:r><w:rPr><w:b/></w:rPr>{}</w:r>", parts.concat());
            let paragraph = parse_paragraph(&format!("{}{}", run(first), run(second)));
            assert_eq!(paragraph.runs_to_markdown(), "**Größe: high now**", "split at {split}");
        }
    }

    /// A link in an instruction must not leave its label to the link after it.
    #[test]
    fn a_link_in_an_instruction_is_left_out() {
        let link = |parts: &[&str]| {
            let runs: String = parts.iter().map(|text| text_run(text)).collect();
            format!(r#"<w:hyperlink w:anchor="a">{runs}</w:hyperlink>"#)
        };
        let before = link(&["be", "fore"]);
        let start = instruction_run("IF");
        let inner = field("REF x", &text_run("5"));
        let hidden = link(&["o", "l", "d"]);
        let after = link(&["af", "ter"]);
        let xml = wrap_body(&format!(
            "<w:p>{before}{FIELD_BEGIN}{start}{inner}{hidden}{FIELD_SEPARATE}{}{FIELD_END}{after}</w:p>",
            text_run(" and ")
        ));
        let mut budget = SecurityBudget::with_defaults();
        let (doc, links) = parse_document_with_hyperlinks(&create_test_docx(&xml), &mut budget, &default_limits())
            .expect("test body parses");
        let runs = &doc.paragraphs[0].runs;
        let text: String = runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(text, "before and after");
        let labels: Vec<String> = links[&0]
            .iter()
            .map(|link| runs[link.clone()].iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert_eq!(labels, ["before", "after"]);
    }

    /// Reading ahead and skipping what is left out count towards the limits like any other reading.
    #[test]
    fn a_field_instruction_counts_towards_the_limits() {
        let start = instruction_run("IF");
        let paragraph = |inner: &str| {
            let result = text_run("high");
            wrap_body(&format!(
                "<w:p>{FIELD_BEGIN}{start}{inner}{FIELD_SEPARATE}{result}{FIELD_END}</w:p>"
            ))
        };
        let budget = |max_iterations, max_depth| {
            SecurityBudget::from_limits(&crate::security::SecurityLimits {
                max_iterations,
                max_nesting_depth: max_depth,
                max_xml_depth: max_depth,
                ..Default::default()
            })
        };

        let xml = paragraph(&field("PAGE", &text_run("3")));
        let mut reader = Reader::from_str(&xml);
        let mut events = 0;
        while !matches!(reader.read_event().expect("test body parses"), Event::Eof) {
            events += 1;
        }
        let mut enough = budget(2 * events, 64);
        assert!(try_parse_xml_with_budget(&xml, &mut enough).is_ok());
        assert_eq!(probe_remaining_depth(&mut enough, 64), 64);
        // Enough to read each event once, but not to look ahead too.
        assert!(matches!(
            try_parse_xml_with_budget(&xml, &mut budget(events + 1, 64)),
            Err(DocxParseError::SecurityLimit(_))
        ));

        // A paragraph in the paragraph doesn't make each later field read ahead again.
        let nested = format!("<w:p></w:p>{FIELD_BEGIN}").repeat(200);
        assert!(try_parse_xml_with_budget(&paragraph(&nested), &mut budget(5_000, 64)).is_ok());

        let equation = format!("<m:oMath>{}{}</m:oMath>", "<m:e>".repeat(20), "</m:e>".repeat(20));
        assert!(try_parse_xml_with_budget(&paragraph(&equation), &mut budget(10_000, 64)).is_ok());
        assert!(matches!(
            try_parse_xml_with_budget(&paragraph(&equation), &mut budget(10_000, 16)),
            Err(DocxParseError::SecurityLimit(_))
        ));
    }

    #[test]
    fn a_field_outside_of_a_paragraph_does_not_read_ahead() {
        let note = format!(
            r#"<w:footnote w:id="2"><w:p>{}</w:p>{FIELD_BEGIN}</w:footnote>"#,
            text_run("x")
        );
        let xml = format!("<w:footnotes>{}</w:footnotes>", note.repeat(10));
        let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits {
            max_iterations: 200,
            ..Default::default()
        });
        assert_eq!(parse_footnotes_with_budget(&xml, &mut budget).unwrap().len(), 10);
    }

    #[test]
    fn a_field_instruction_keeps_the_limits_for_tokens_and_depth() {
        let limits = crate::security::SecurityLimits {
            max_iterations: 90,
            max_nesting_depth: 16,
            max_entity_length: 8,
            ..Default::default()
        };
        let error = |instruction: &str| {
            let xml = wrap_body(&format!(
                "<w:p>{FIELD_BEGIN}{instruction}{FIELD_SEPARATE}{FIELD_END}</w:p>"
            ));
            match try_parse_xml_with_budget(&xml, &mut SecurityBudget::from_limits(&limits)) {
                Err(DocxParseError::SecurityLimit(message)) => message,
                other => panic!("{other:?}"),
            }
        };
        let token = error(&field("REF x", &text_run("123456789")));
        assert_eq!(token, SecurityError::EntityTooLong { length: 9, max: 8 }.to_string());
        // Reading ahead stops at the depth limit, not when it runs out of iterations, and what follows
        // the paragraph is as deep as before.
        let nested = |depth| format!("{}{}", "<w:x>".repeat(depth), "</w:x>".repeat(depth));
        let next = format!("{FIELD_SEPARATE}{FIELD_END}</w:p>{}<w:p>", nested(15));
        for instruction in [nested(100), next] {
            let too_deep = SecurityError::NestingTooDeep { depth: 17, max: 16 };
            assert_eq!(error(&instruction), too_deep.to_string(), "{instruction}");
        }
    }

    /// A deleted `end` closes the inner field, as it does for its link, but a deleted `begin` opens none.
    #[test]
    fn a_field_in_an_instruction_can_have_its_end_in_a_deletion() {
        let deleted = |mark: &str| format!(r#"<w:del w:id="1" w:author="A">{mark}</w:del>"#);
        let inner = format!("{FIELD_BEGIN}{FIELD_SEPARATE}{}", text_run("1500"));
        let result = text_run("high");
        for inner in [
            format!("{inner}{}", deleted(FIELD_END)),
            format!("{inner}{FIELD_END}{}", deleted(FIELD_BEGIN)),
        ] {
            let paragraph = parse_paragraph(&format!("{FIELD_BEGIN}{inner}{FIELD_SEPARATE}{result}{FIELD_END}"));
            assert_eq!(paragraph.to_text(), "high", "{inner}");
        }
    }

    /// The paragraph stays, unlike one that is left empty by hidden text.
    #[test]
    fn an_insertion_in_an_instruction_keeps_its_revision_text() {
        let inserted = format!(r#"<w:ins w:id="7" w:author="A">{}</w:ins>"#, text_run("1500"));
        let inner = field("REF x", &inserted);
        let doc = parse_xml(&wrap_body(&format!(
            "<w:p>{FIELD_BEGIN}{inner}{FIELD_SEPARATE}{FIELD_END}</w:p>"
        )));
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].to_text(), "");
        let added = crate::types::revisions::DiffLine::Added("1500".to_string());
        assert_eq!(doc.revisions[0].delta.content, [added]);
    }

    #[test]
    fn a_result_does_not_get_the_link_of_a_field_in_the_instruction() {
        let start = instruction_run("IF");
        let inner = field(r#"HYPERLINK "https://a.example""#, &text_run("5"));
        let result = text_run("high");
        let paragraph = parse_paragraph(&format!(
            "{FIELD_BEGIN}{start}{inner}{FIELD_SEPARATE}{result}{FIELD_END}"
        ));
        assert_eq!(links(&paragraph), [("high", None)]);
    }

    #[test]
    fn a_field_in_a_result_is_kept() {
        let page = field("PAGE", &text_run("3"));
        let paragraph = parse_paragraph(&field("IF 1 = 1", &format!("{}{page}", text_run("Page "))));
        assert_eq!(paragraph.to_text(), "Page 3");
    }

    /// Without a separator Word shows the inner result (`GOTOBUTTON`), or the file is damaged.
    #[test]
    fn a_field_in_an_instruction_without_a_separator_is_kept() {
        let inner = field("REF x", &text_run("(2.3)"));
        let start = instruction_run("GOTOBUTTON x");
        for outer_end in [FIELD_END, ""] {
            let paragraph = parse_paragraph(&format!(
                "{}{FIELD_BEGIN}{start}{inner}{outer_end}{}",
                text_run("see "),
                text_run(" here")
            ));
            assert_eq!(paragraph.to_text(), "see (2.3) here", "{outer_end}");
        }
    }

    #[test]
    fn a_field_that_never_ends_does_not_remove_text_of_later_paragraphs() {
        let start = instruction_run("IF");
        let page = field("PAGE", &text_run("3"));
        let xml = wrap_body(&format!(
            "<w:p>{FIELD_BEGIN}{start}{page}</w:p><w:p>{}{page}{FIELD_SEPARATE}{}</w:p>",
            text_run("Terms "),
            text_run(" pages")
        ));
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs[1].to_text(), "Terms 3 pages");
    }

    #[test]
    fn a_deleted_field_or_bookmark_does_not_act_on_the_text_after_it() {
        const LINK: &str = r#"<w:r><w:instrText>HYPERLINK "https://old.example"</w:instrText></w:r>"#;
        const TOC: &str = r#"<w:r><w:instrText>TOC \o "1-3"</w:instrText></w:r>"#;
        const RESULT: &str = "<w:r><w:delText>old</w:delText></w:r>";
        for deleted in [
            format!("{FIELD_BEGIN}{LINK}{FIELD_SEPARATE}{RESULT}{FIELD_END}"),
            // The rest of the field is missing, as when a file was cut or merged by a tool.
            format!("{FIELD_BEGIN}{LINK}{FIELD_SEPARATE}{RESULT}"),
            format!("{FIELD_BEGIN}{LINK}"),
            FIELD_BEGIN.to_string(),
            FIELD_END.to_string(),
            format!("{FIELD_BEGIN}{TOC}{FIELD_SEPARATE}{RESULT}"),
            format!(r#"<w:fldSimple w:instr="TOC \o">{RESULT}</w:fldSimple>"#),
            format!(r#"<w:fldSimple w:instr="HYPERLINK &quot;https://old.example&quot;">{RESULT}</w:fldSimple>"#),
            r#"<w:bookmarkStart w:id="7" w:name="old"/><w:bookmarkEnd w:id="7"/>"#.to_string(),
        ] {
            let paragraph = parse_paragraph(&format!(
                r#"<w:r><w:t>Kept</w:t></w:r><w:del w:id="1" w:author="A">{deleted}</w:del><w:r><w:t> text</w:t></w:r>"#
            ));
            assert_eq!(paragraph.to_text(), "Kept text", "{deleted}");
            assert!(
                paragraph.runs.iter().all(|run| run.hyperlink_url.is_none()),
                "{deleted}"
            );
            assert!(!paragraph.in_table_of_contents, "{deleted}");
            assert!(paragraph.bookmarks.is_empty(), "{deleted}");
        }
    }

    /// The text of each run that has some, and its link.
    fn links(paragraph: &Paragraph) -> Vec<(&str, Option<&str>)> {
        paragraph
            .runs
            .iter()
            .filter(|run| !run.text.is_empty())
            .map(|run| (run.text.as_str(), run.hyperlink_url.as_deref()))
            .collect()
    }

    #[test]
    fn a_live_field_keeps_its_link_around_a_deleted_one_and_closes_at_its_own_end() {
        let instruction = |url: &str| format!(r#"<w:r><w:instrText>HYPERLINK "{url}"</w:instrText></w:r>"#);
        let live = instruction("https://live.example");
        let old = instruction("https://old.example");
        let old_result = "<w:r><w:delText>old</w:delText></w:r>";
        let old_field = format!("{FIELD_BEGIN}{old}{FIELD_SEPARATE}{old_result}{FIELD_END}");
        let old_code = format!(r#"<w:del w:id="1" w:author="A">{old}</w:del>"#);
        for (code, deleted, end) in [
            (live.clone(), old_field.clone(), FIELD_END.to_string()),
            // The deletion holds the old code of the live field, or its last character.
            (format!("{old_code}{live}"), old_field.clone(), FIELD_END.to_string()),
            (
                live.clone(),
                old_field,
                format!(r#"<w:del w:id="2" w:author="A">{FIELD_END}</w:del>"#),
            ),
            // A deleted field without its end, or only its beginning.
            (
                live.clone(),
                format!("{FIELD_BEGIN}{old}{FIELD_SEPARATE}{old_result}"),
                FIELD_END.to_string(),
            ),
            (live.clone(), FIELD_BEGIN.to_string(), FIELD_END.to_string()),
            // Links of another kind.
            (
                live.clone(),
                format!(r#"<w:hyperlink w:anchor="old">{old_result}</w:hyperlink>"#),
                FIELD_END.to_string(),
            ),
            (
                live,
                format!(r#"<w:hyperlink w:tooltip="old">{old_result}</w:hyperlink>"#),
                FIELD_END.to_string(),
            ),
        ] {
            let paragraph = parse_paragraph(&format!(
                r#"{FIELD_BEGIN}{code}{FIELD_SEPARATE}<w:r><w:t>link</w:t></w:r><w:del w:id="3" w:author="A">{deleted}</w:del><w:r><w:t> goes on</w:t></w:r>{end}<w:r><w:t>, then ends</w:t></w:r>"#
            ));
            assert_eq!(
                links(&paragraph),
                [
                    ("link", Some("https://live.example")),
                    (" goes on", Some("https://live.example")),
                    (", then ends", None),
                ],
                "{code} {deleted} {end}"
            );
        }
    }

    #[test]
    fn a_field_that_began_in_a_deletion_does_not_act_with_its_end_outside() {
        let instruction = |url: &str| format!(r#"<w:r><w:instrText>HYPERLINK "{url}"</w:instrText></w:r>"#);
        let old = instruction("https://old.example");
        let live = instruction("https://live.example");
        for (deleted, rest) in [
            (format!("{FIELD_BEGIN}{old}{FIELD_SEPARATE}"), ""),
            (format!("{FIELD_BEGIN}{old}"), FIELD_SEPARATE),
        ] {
            let paragraph = parse_paragraph(&format!(
                r#"<w:del w:id="1" w:author="A">{deleted}</w:del>{rest}<w:r><w:t>text</w:t></w:r>{FIELD_END}<w:r><w:t> and </w:t></w:r>{FIELD_BEGIN}{live}{FIELD_SEPARATE}<w:r><w:t>link</w:t></w:r>{FIELD_END}<w:r><w:t>.</w:t></w:r>"#
            ));
            assert_eq!(
                links(&paragraph),
                [
                    ("text", None),
                    (" and ", None),
                    ("link", Some("https://live.example")),
                    (".", None)
                ],
                "{deleted}"
            );
        }
    }

    #[test]
    fn test_deleted_row_text_does_not_make_the_next_live_hint_look_new() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr><w:tc><w:p><w:r><w:t>Live</w:t><w:br w:type="page"/></w:r></w:p></w:tc></w:tr>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Gone</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr><w:tc><w:p><w:r><w:lastRenderedPageBreak/><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let breaks = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(breaks, 1, "elements: {:?}", doc.elements);
    }

    #[test]
    fn test_deleted_row_page_break_does_not_suppress_the_next_live_hint() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="1" w:author="A"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Gone</w:t><w:br w:type="page"/></w:r></w:p></w:tc>
      </w:tr>
      <w:tr><w:tc><w:p><w:r><w:lastRenderedPageBreak/><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");
        let breaks = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(breaks, 1, "elements: {:?}", doc.elements);
    }

    #[test]
    fn test_table_with_explicit_header_row_renders_correctly() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr>
          <w:tblHeader/>
        </w:trPr>
        <w:tc>
          <w:p><w:r><w:t>Name</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:p><w:r><w:t>Age</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
      <w:tr>
        <w:tc>
          <w:p><w:r><w:t>Alice</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:p><w:r><w:t>30</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");

        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];

        let row0_props = table.rows[0]
            .properties
            .as_ref()
            .expect("first row should have properties");
        assert!(row0_props.is_header, "First row should be marked as header");

        let markdown = table.to_markdown();
        let lines: Vec<&str> = markdown.lines().collect();

        assert!(
            lines.len() >= 3,
            "Table should have at least 3 lines, got: {}",
            markdown
        );

        assert!(
            lines[1].contains("---"),
            "Second line should be separator, got: {}",
            lines[1]
        );
    }

    #[test]
    fn test_table_with_merged_cells_expands_columns() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc>
          <w:p><w:r><w:t>A</w:t></w:r></w:p>
        </w:tc>
        <w:tc>
          <w:p><w:r><w:t>B</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
      <w:tr>
        <w:tc>
          <w:tcPr>
            <w:gridSpan w:val="2"/>
          </w:tcPr>
          <w:p><w:r><w:t>Merged</w:t></w:r></w:p>
        </w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let bytes = create_test_docx(xml);
        let mut budget = SecurityBudget::with_defaults();
        let doc = parse_document(&bytes, &mut budget, &default_limits()).expect("parse should succeed");

        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];

        let merged_cell = &table.rows[1].cells[0];
        let cell_props = merged_cell.properties.as_ref().expect("cell should have properties");
        assert_eq!(cell_props.grid_span, Some(2), "Cell should have grid_span=2");

        let markdown = table.to_markdown();
        let lines: Vec<&str> = markdown.lines().collect();

        let pipes_row0 = lines[0].matches('|').count();
        let pipes_row1 = lines[2].matches('|').count();

        assert_eq!(
            pipes_row0, pipes_row1,
            "All rows should have same column count in markdown"
        );
    }

    /// Helper: parse document XML through DocxParser and return the Document.
    fn parse_xml(xml: &str) -> Document {
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        {
            let mut budget = crate::security::SecurityBudget::with_defaults();
            parser_struct
                .parse_document_xml(xml, &mut document, &mut budget)
                .unwrap();
        }
        document
    }

    /// Helper: parse document XML through DocxParser, threading a caller-supplied
    /// budget instead of a fresh default one, so the caller can inspect the budget's
    /// residual state (e.g. leaked nesting depth, GH#1395) after parsing completes.
    fn parse_xml_with_budget(xml: &str, budget: &mut SecurityBudget) -> Document {
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        parser_struct.parse_document_xml(xml, &mut document, budget).unwrap();
        document
    }

    /// Helper: parse document XML through DocxParser, returning the raw `Result`
    /// instead of unwrapping (GH#384) — needed to assert on the exact error variant
    /// produced once nesting inside a delegating helper's subtree trips the depth cap.
    fn try_parse_xml_with_budget(xml: &str, budget: &mut SecurityBudget) -> Result<Document, DocxParseError> {
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        parser_struct.parse_document_xml(xml, &mut document, budget)?;
        Ok(document)
    }

    /// Test-only probe (GH#1395): count how many more `budget.enter()` calls succeed
    /// before the depth cap trips. A freshly-built budget accepts exactly `max_depth`
    /// more entries; if parsing leaked N depth levels, only `max_depth - N` succeed.
    /// This makes the *value* of the private depth counter observable through the
    /// budget's existing public API, without touching `extractors/security.rs`.
    fn probe_remaining_depth(budget: &mut SecurityBudget, max_depth: usize) -> usize {
        let mut successes = 0usize;
        for _ in 0..=max_depth {
            if budget.enter().is_ok() {
                successes += 1;
            } else {
                break;
            }
        }
        successes
    }

    /// GH#1395: a single `w:tblPr` inside a table must not leave the depth counter
    /// above zero after parsing — `parse_table_properties` consumes its own
    /// `</w:tblPr>`, so the outer loop's `Event::End` arm never runs for it.

    #[test]
    fn test_grid_before_and_after_keep_cells_under_their_columns() {
        let xml = wrap_body(
            r#"<w:tbl>
  <w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
  <w:tr>
    <w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>C</w:t></w:r></w:p></w:tc>
  </w:tr>
  <w:tr>
    <w:trPr><w:gridBefore w:val="1"/></w:trPr>
    <w:tc><w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>b2</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>c2</w:t></w:r></w:p></w:tc>
  </w:tr>
  <w:tr>
    <w:trPr><w:gridAfter w:val="1"/></w:trPr>
    <w:tc><w:p><w:r><w:t>a3</w:t></w:r></w:p></w:tc>
    <w:tc><w:p><w:r><w:t>b3</w:t></w:r></w:p></w:tc>
  </w:tr>
</w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        let table = &doc.tables[0];

        assert_eq!(
            table.to_cell_grid(Paragraph::to_text),
            vec![vec!["A", "B", "C"], vec!["", "b2", "c2"], vec!["a3", "b3", ""]],
            "a row's cells must sit under the grid columns gridBefore/gridAfter leave them"
        );

        let styles = table.to_cell_style_grid();
        assert_eq!(styles.iter().map(Vec::len).collect::<Vec<_>>(), vec![3, 3, 3]);
        assert_eq!(styles[1][1].as_deref(), Some("Heading2"));
    }

    /// The skipped grid columns are cells too: they count against `max_table_cells` before
    /// any grid is built, so padding cannot allocate past the limit.
    #[test]
    fn test_grid_padding_counts_against_the_cell_budget() {
        let budget_for = |max_table_cells| {
            SecurityBudget::from_limits(&crate::security::SecurityLimits {
                max_table_cells,
                ..Default::default()
            })
        };
        // One physical cell between one skipped column on each side: three grid cells.
        let one_cell = wrap_body(
            r#"<w:tbl><w:tr><w:trPr><w:gridBefore w:val="1"/><w:gridAfter w:val="1"/></w:trPr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        );
        assert!(try_parse_xml_with_budget(&one_cell, &mut budget_for(3)).is_ok());
        assert!(matches!(
            try_parse_xml_with_budget(&one_cell, &mut budget_for(2)),
            Err(DocxParseError::SecurityLimit(_))
        ));

        // A row with no cells at all still pays for the columns it skips.
        let no_cells = wrap_body(
            r#"<w:tbl><w:tr><w:trPr><w:gridBefore w:val="1024"/><w:gridAfter w:val="1024"/></w:trPr></w:tr></w:tbl>"#,
        );
        assert!(try_parse_xml_with_budget(&no_cells, &mut budget_for(2048)).is_ok());
        assert!(matches!(
            try_parse_xml_with_budget(&no_cells, &mut budget_for(2047)),
            Err(DocxParseError::SecurityLimit(_))
        ));
    }
    #[test]
    fn should_charge_one_cell_per_grid_column_a_cell_spans() {
        let budget_for = |max_table_cells| {
            SecurityBudget::from_limits(&crate::security::SecurityLimits {
                max_table_cells,
                ..Default::default()
            })
        };
        let spanned =
            wrap_body(r#"<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="100"/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#);
        assert!(try_parse_xml_with_budget(&spanned, &mut budget_for(100)).is_ok());
        assert!(matches!(
            try_parse_xml_with_budget(&spanned, &mut budget_for(99)),
            Err(DocxParseError::SecurityLimit(_))
        ));
    }

    /// The extractor pads the rows of a merged table to the widest row, so the padding counts
    /// against `max_table_cells` at parse time.
    #[test]
    fn test_merged_table_row_padding_counts_against_the_cell_budget() {
        let budget_for = |max_table_cells| {
            SecurityBudget::from_limits(&crate::security::SecurityLimits {
                max_table_cells,
                ..Default::default()
            })
        };
        let single = "<w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr>".repeat(100);
        let wide =
            r#"<w:tr><w:tc><w:tcPr><w:gridSpan w:val="50"/></w:tcPr><w:p><w:r><w:t>y</w:t></w:r></w:p></w:tc></w:tr>"#;
        let merged = wrap_body(&format!("<w:tbl>{single}{wide}</w:tbl>"));
        // 100 single cells, one cell spanning 50 columns, and 100 rows padded by 49 columns.
        assert!(try_parse_xml_with_budget(&merged, &mut budget_for(150 + 4900)).is_ok());
        assert!(matches!(
            try_parse_xml_with_budget(&merged, &mut budget_for(150 + 4899)),
            Err(DocxParseError::SecurityLimit(_))
        ));

        // With no merge the rows stay ragged and nothing is padded.
        let ragged = wrap_body(&format!(
            "<w:tbl>{single}<w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>"
        ));
        assert!(try_parse_xml_with_budget(&ragged, &mut budget_for(102 + 2)).is_ok());
    }

    /// A `vMerge` start with no continuation merges nothing, so the extractor leaves the table
    /// ragged and the parser charges no padding for it.
    #[test]
    fn test_lone_vertical_merge_start_charges_no_row_padding() {
        let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits {
            max_table_cells: 4,
            ..Default::default()
        });
        let restart = r#"<w:tr><w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr>"#;
        let wide = "<w:tr><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>";
        let table = wrap_body(&format!("<w:tbl>{restart}{wide}</w:tbl>"));

        assert!(try_parse_xml_with_budget(&table, &mut budget).is_ok());
    }

    /// A nested table is flattened into its outer cell's paragraphs, so its rows are not padded
    /// and the padding is not charged.
    #[test]
    fn test_nested_table_row_padding_is_not_charged() {
        let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits {
            max_table_cells: 5,
            ..Default::default()
        });
        let inner = r#"<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#;
        let table = wrap_body(&format!("<w:tbl><w:tr><w:tc>{inner}<w:p/></w:tc></w:tr></w:tbl>"));

        assert!(try_parse_xml_with_budget(&table, &mut budget).is_ok());
    }

    /// Footnotes, endnotes and comments are read as text only; the extractor builds no grid for
    /// their tables, so padding their rows is not charged against `max_table_cells`.
    #[test]
    fn test_note_table_row_padding_is_not_charged() {
        let xml = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="2"><w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:footnote></w:footnotes>"#;
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut notes = Vec::new();
        // Two physical cells; the second row would add one padded position.
        let mut budget = SecurityBudget::from_limits(&crate::security::SecurityLimits {
            max_table_cells: 2,
            ..Default::default()
        });
        let mut warnings = Vec::new();

        let parsed = parser_struct.parse_notes(
            xml,
            &mut notes,
            NoteType::Footnote,
            &mut DocumentReferences::default(),
            &mut budget,
            &mut warnings,
        );

        assert!(parsed.is_ok(), "{parsed:?}");
    }

    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_tblpr() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tblPr><w:tblStyle w:val="TableGrid"/></w:tblPr>
                <w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:tblPr must not leak a depth level"
        );
    }

    /// GH#1395: same as `w:tblPr` — `parse_table_grid` consumes its own `</w:tblGrid>`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_tblgrid() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tblGrid><w:gridCol w:w="2500"/></w:tblGrid>
                <w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:tblGrid must not leak a depth level"
        );
    }

    /// GH#1395: `parse_row_properties` consumes its own `</w:trPr>`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_trpr() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:trPr><w:tblHeader/></w:trPr>
                    <w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:trPr must not leak a depth level"
        );
    }

    /// GH#1395: `parse_cell_properties` consumes its own `</w:tcPr>`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_tcpr() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:tc>
                        <w:tcPr><w:tcW w:w="2500" w:type="dxa"/></w:tcPr>
                        <w:p><w:r><w:t>x</w:t></w:r></w:p>
                    </w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:tcPr must not leak a depth level"
        );
    }

    /// GH#1395: `parse_drawing` consumes its own `</w:drawing>`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_drawing() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:p><w:r>
                <w:drawing>
                    <wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
                        <wp:extent cx="914400" cy="914400"/>
                        <wp:docPr id="1" name="Picture 1"/>
                    </wp:inline>
                </w:drawing>
            </w:r></w:p>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:drawing must not leak a depth level"
        );
    }

    /// GH#1395: `parse_section_properties_streaming` consumes its own `</w:sectPr>`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_sectpr() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Content</w:t></w:r></w:p>
            <w:sectPr>
                <w:pgSz w:w="12240" w:h="15840"/>
            </w:sectPr>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:sectPr must not leak a depth level"
        );
    }

    /// GH#1395: `m:oMath` and `m:oMathPara` already thread `budget` through to
    /// `collect_and_convert_omath{,_para}`, which recursively balance every
    /// `enter()`/`leave()` pair themselves — including the enter made by the
    /// outer loop for the `m:oMath`/`m:oMathPara` start tag itself, refunded when
    /// the recursive `collect_children` consumes the matching end tag. Confirm
    /// they are NOT double-leaking (over-refunding would also be a bug: it would
    /// silently mask genuinely deep documents by under-counting).
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_omath_para() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:p><w:r>
                <m:oMathPara xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
                    <m:oMath>
                        <m:r><m:rPr><m:sty m:val="p"/></m:rPr><m:t>x</m:t></m:r>
                        <m:sSup>
                            <m:e><m:r><m:t>y</m:t></m:r></m:e>
                            <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                        </m:sSup>
                    </m:oMath>
                </m:oMathPara>
            </w:r></w:p>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "m:oMathPara/m:oMath (with nested m:rPr and m:sSup) must not leak a depth level"
        );
    }

    /// GH#3479: a formula nested far past the converter's cap is dropped without
    /// overflowing the stack, and the text around it survives.
    #[test]
    fn should_keep_surrounding_text_when_omath_is_nested_too_deep() {
        const LEVELS: usize = 200_000;
        let body = format!(
            r#"<w:p><w:r><w:t>before</w:t></w:r><m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">{}<m:r><m:t>x</m:t></m:r>{}</m:oMath><w:r><w:t>after</w:t></w:r></w:p>"#,
            "<m:sSup><m:e>".repeat(LEVELS),
            "</m:e></m:sSup>".repeat(LEVELS),
        );
        let xml = wrap_body(&body);
        let document = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || parse_xml(&xml))
            .unwrap()
            .join()
            .expect("deeply nested OMML must not overflow the stack");
        let text = document.extract_text();
        assert!(text.contains("before") && text.contains("after"), "got {text:?}");
        assert!(
            !text.contains('x'),
            "dropped formula must leave no residue, got {text:?}"
        );
    }

    /// GH#1395: the reporter's reproducer — a flat one-column table whose real
    /// nesting depth is small (~8) leaked `2*rows + 3` levels because every row's
    /// `w:tcPr` and `w:trPr` each leaked one level. At 600 rows that is 1203 leaked
    /// levels, enough to trip the default 1024-level cap outright with no partial
    /// result. Assert the fixed parser extracts the full table at both 400 and 600
    /// rows, with identical, exact structural counts — proving the row count no
    /// longer influences whether extraction succeeds.
    #[test]
    fn should_extract_full_table_regardless_of_row_count_after_fixing_depth_leak() {
        fn build_table_xml(rows: usize) -> String {
            // Deliberately `<w:tblPr></w:tblPr>` (Start+End events), not the
            // self-closing `<w:tblPr/>` form (a single Empty event) — only the
            // Start/End form goes through the leaking `parse_table_properties`
            // delegation path this test is guarding against.
            let mut body = String::from("<w:tbl><w:tblPr></w:tblPr><w:tblGrid><w:gridCol w:w=\"2500\"/></w:tblGrid>");
            for i in 0..rows {
                body.push_str(&format!(
                    "<w:tr><w:trPr></w:trPr><w:tc><w:tcPr></w:tcPr><w:p><w:r><w:t>row{i}</w:t></w:r></w:p></w:tc></w:tr>"
                ));
            }
            body.push_str("</w:tbl>");
            wrap_body(&body)
        }

        for rows in [400usize, 600usize] {
            let mut budget = SecurityBudget::with_defaults();
            let xml = build_table_xml(rows);
            let doc = parse_xml_with_budget(&xml, &mut budget);

            assert_eq!(doc.tables.len(), 1, "rows={rows}: expected exactly 1 table");
            assert_eq!(doc.tables[0].rows.len(), rows, "rows={rows}: row count mismatch");
            assert_eq!(
                doc.elements.len(),
                1,
                "rows={rows}: a single top-level table must yield exactly 1 document element"
            );
            assert_eq!(
                probe_remaining_depth(&mut budget, 1024),
                1024,
                "rows={rows}: depth counter must return to zero after a {rows}-row table"
            );
        }
    }

    /// GH#384: the GH#1395 fix only stopped the depth counter from *leaking* at each
    /// delegating call site — it left the content *inside* those helpers completely
    /// unmeasured. `parse_drawing` is one of them: before this fix it read through its
    /// own `</w:drawing>` without ever calling `budget.enter()`/`leave()` for anything
    /// nested inside. Confirm a genuinely deeply-nested drawing subtree now trips the
    /// depth cap instead of sailing through unaccounted, and that the exact error
    /// variant surfaces (not just "parsing failed somehow").
    #[test]
    fn should_trip_nesting_too_deep_when_drawing_subtree_nests_beyond_the_depth_cap() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 10,
            max_xml_depth: 10,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);

        let nest_depth = 20;
        let mut inner = String::from("<a:sp>");
        for _ in 0..nest_depth {
            inner.push_str("<a:grp>");
        }
        for _ in 0..nest_depth {
            inner.push_str("</a:grp>");
        }
        inner.push_str("</a:sp>");

        let xml = wrap_body(&format!(
            "<w:p><w:r><w:drawing><wp:inline>{inner}</wp:inline></w:drawing></w:r></w:p>"
        ));

        let result = try_parse_xml_with_budget(&xml, &mut budget);

        match result {
            Err(DocxParseError::SecurityLimit(msg)) => {
                assert!(
                    msg.contains("Nesting too deep"),
                    "expected a nesting-depth security error, got: {msg}"
                );
            }
            other => {
                panic!("expected Err(DocxParseError::SecurityLimit(_)) for a deeply-nested drawing, got {other:?}")
            }
        }
    }

    /// GH#384: same gap as `parse_drawing`, but for `parse_cell_properties` — nesting
    /// inside a `w:tcPr` subtree was completely invisible to the depth budget before
    /// this fix. Confirm it now trips the depth cap with the exact `SecurityLimit`
    /// error variant.
    #[test]
    fn should_trip_nesting_too_deep_when_tcpr_subtree_nests_beyond_the_depth_cap() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 10,
            max_xml_depth: 10,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);

        let nest_depth = 20;
        let mut inner = String::new();
        for _ in 0..nest_depth {
            inner.push_str("<evil>");
        }
        for _ in 0..nest_depth {
            inner.push_str("</evil>");
        }

        let xml = wrap_body(&format!(
            "<w:tbl><w:tr><w:tc><w:tcPr>{inner}</w:tcPr><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"
        ));

        let result = try_parse_xml_with_budget(&xml, &mut budget);

        match result {
            Err(DocxParseError::SecurityLimit(msg)) => {
                assert!(
                    msg.contains("Nesting too deep"),
                    "expected a nesting-depth security error, got: {msg}"
                );
            }
            other => panic!("expected Err(DocxParseError::SecurityLimit(_)) for a deeply-nested tcPr, got {other:?}"),
        }
    }

    /// a25335db0a threaded `budget` through every DOCX delegating helper except
    /// `parse_vml_pict`: it consumes its own `</w:pict>` end tag with a private
    /// `depth` counter, so the main loop's `Event::End` arm never sees the closing
    /// tag and `budget.leave()` is never called for it. Confirm the fixed parser
    /// leaves the depth counter at exactly zero after parsing a single `w:pict`.
    #[test]
    fn should_reset_depth_counter_to_zero_after_parsing_pict() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:p><w:r>
                <w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml"><v:textbox><w:txbxContent>
                    <w:p><w:r><w:t>Legacy VML text box.</w:t></w:r></w:p>
                </w:txbxContent></v:textbox></v:shape></w:pict>
            </w:r></w:p>"#,
        );
        parse_xml_with_budget(&xml, &mut budget);
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "w:pict must not leak a depth level"
        );
    }

    /// Regression test for the `w:pict` depth leak (a25335db0a): before this fix,
    /// each `<w:pict>` element permanently leaked one depth unit (the main loop's
    /// `enter()` for its opening tag was never matched by a `leave()`), even though
    /// each element's *real* nesting is trivial and never overlaps with the next.
    /// Legacy `.doc`-to-`.docx` conversions and documents saved by older Word
    /// versions commonly contain many `w:pict` elements, so this leak would
    /// eventually trip `SecurityError::NestingTooDeep` on a perfectly legitimate
    /// document. Use a count comfortably above the default `max_nesting_depth`
    /// (1024) so the unfixed code genuinely fails this test.
    #[test]
    fn should_extract_all_pict_textboxes_regardless_of_element_count_after_fixing_depth_leak() {
        fn build_pict_xml(count: usize) -> String {
            let mut body = String::new();
            for i in 0..count {
                body.push_str(&format!(
                    r#"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml"><v:textbox><w:txbxContent>
                        <w:p><w:r><w:t>pict{i}</w:t></w:r></w:p>
                    </w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"#
                ));
            }
            wrap_body(&body)
        }

        let count = 1500;
        let mut budget = SecurityBudget::with_defaults();
        let xml = build_pict_xml(count);
        let doc = try_parse_xml_with_budget(&xml, &mut budget)
            .expect("legacy VML w:pict content must not trip the depth cap");

        assert_eq!(
            doc.drawings.len(),
            count,
            "expected exactly {count} extracted text boxes"
        );
        assert_eq!(
            doc.paragraphs.len(),
            count,
            "each w:pict is wrapped in its own top-level w:p, so paragraph count must match"
        );
        assert_eq!(
            probe_remaining_depth(&mut budget, 1024),
            1024,
            "depth counter must return to zero after {count} w:pict elements"
        );
    }

    /// GH#384-style gap for `w:pict`: before this fix, none of `parse_vml_pict`,
    /// `parse_vml_textbox`, or `collect_txbx_content_text` called `budget.step()`,
    /// so content nested inside a `w:pict` was completely exempt from the
    /// iteration-count limit — a single `w:pict` padded with many trivial elements
    /// was processed with zero budget enforcement. Confirm the fixed parser now
    /// trips `SecurityError::TooManyIterations` once padding inside `w:pict`
    /// exceeds the configured cap, with the exact error variant surfaced.
    #[test]
    fn should_trip_too_many_iterations_when_pict_subtree_is_padded_beyond_the_iteration_cap() {
        let limits = crate::security::SecurityLimits {
            max_iterations: 50,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);

        let padding_count = 200;
        let mut inner = String::new();
        for _ in 0..padding_count {
            inner.push_str("<v:fill/>");
        }

        let xml = wrap_body(&format!(
            r#"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml">
                {inner}
            </v:shape></w:pict></w:r></w:p>"#
        ));

        let result = try_parse_xml_with_budget(&xml, &mut budget);

        match result {
            Err(DocxParseError::SecurityLimit(msg)) => {
                assert!(
                    msg.contains("Too many iterations"),
                    "expected an iteration-count security error, got: {msg}"
                );
            }
            other => {
                panic!("expected Err(DocxParseError::SecurityLimit(_)) for a padded w:pict subtree, got {other:?}")
            }
        }
    }

    /// GH#384: threading `budget` into the table/drawing/section delegating helpers
    /// must not turn ordinary, real-world-shaped documents into false rejections.
    /// Parses a table with populated `tblPr`/`tblGrid`/`trPr`/`tcPr`, an inline
    /// drawing, and a section — all well within the default depth cap — and asserts
    /// the structural results are still fully populated, not just that parsing
    /// returned `Ok`.
    #[test]
    fn should_extract_realistic_table_and_drawing_without_false_rejection() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="5000" w:type="dxa"/></w:tblPr>
                <w:tblGrid><w:gridCol w:w="2500"/><w:gridCol w:w="2500"/></w:tblGrid>
                <w:tr>
                    <w:trPr><w:tblHeader/></w:trPr>
                    <w:tc>
                        <w:tcPr>
                            <w:tcW w:w="2500" w:type="dxa"/>
                            <w:shd w:val="clear" w:color="auto" w:fill="D9E2F3"/>
                        </w:tcPr>
                        <w:p><w:r><w:t>Header A</w:t></w:r></w:p>
                    </w:tc>
                    <w:tc>
                        <w:tcPr><w:tcW w:w="2500" w:type="dxa"/></w:tcPr>
                        <w:p><w:r><w:t>Header B</w:t></w:r></w:p>
                    </w:tc>
                </w:tr>
                <w:tr>
                    <w:tc>
                        <w:tcPr><w:tcW w:w="2500" w:type="dxa"/></w:tcPr>
                        <w:p><w:r><w:t>Row 1</w:t></w:r></w:p>
                    </w:tc>
                    <w:tc>
                        <w:tcPr><w:tcW w:w="2500" w:type="dxa"/></w:tcPr>
                        <w:p><w:r><w:t>Value</w:t></w:r></w:p>
                    </w:tc>
                </w:tr>
            </w:tbl>
            <w:p><w:r>
                <w:drawing>
                    <wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
                        <wp:extent cx="914400" cy="457200"/>
                        <wp:docPr id="1" name="Picture 1"/>
                    </wp:inline>
                </w:drawing>
            </w:r></w:p>
            <w:sectPr>
                <w:pgSz w:w="12240" w:h="15840"/>
                <w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440"
                         w:header="720" w:footer="720" w:gutter="0"/>
            </w:sectPr>"#,
        );

        let mut budget = SecurityBudget::with_defaults();
        let doc = try_parse_xml_with_budget(&xml, &mut budget)
            .expect("a realistic table + drawing + section must not trip the default depth cap");

        assert_eq!(doc.tables.len(), 1, "expected exactly one table");
        assert_eq!(doc.tables[0].rows.len(), 2, "expected a header row and a data row");
        assert!(
            doc.tables[0].properties.is_some(),
            "table properties must still be populated"
        );
        assert!(doc.tables[0].grid.is_some(), "table grid must still be populated");
        assert_eq!(doc.drawings.len(), 1, "expected exactly one drawing");
        assert_eq!(doc.sections.len(), 1, "expected exactly one section");
        assert_eq!(
            doc.sections[0].page_width_twips,
            Some(12240),
            "section properties must still be populated"
        );
    }

    /// Helper: parse document XML with custom relationships.
    fn parse_xml_with_rels(xml: &str, rels: AHashMap<String, String>) -> Document {
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships {
                targets: rels,
                ..Default::default()
            },
            styles: None,
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        {
            let mut budget = crate::security::SecurityBudget::with_defaults();
            parser_struct
                .parse_document_xml(xml, &mut document, &mut budget)
                .unwrap();
        }
        document
    }

    /// Wrap body XML in a w:document envelope.
    fn wrap_body(body: &str) -> String {
        format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{}</w:body></w:document>"#,
            body
        )
    }

    fn inline_drawing_xml(id: usize, height_emu: i64) -> String {
        format!(
            r#"<w:p><w:r><w:drawing>
                <wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
                    <wp:extent cx="5400000" cy="{height_emu}"/>
                    <wp:docPr id="{id}" name="Picture {id}"/>
                    <a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
                        <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                            <pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
                                <pic:blipFill><a:blip r:embed="rId1"/></pic:blipFill>
                            </pic:pic>
                        </a:graphicData>
                    </a:graphic>
                </wp:inline>
            </w:drawing></w:r></w:p>"#
        )
    }

    #[test]
    fn test_plain_paragraph_text() {
        let xml = wrap_body(r#"<w:p><w:r><w:t>Hello World</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].to_text(), "Hello World");
    }

    #[test]
    fn test_multiple_paragraphs() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>First</w:t></w:r></w:p>
               <w:p><w:r><w:t>Second</w:t></w:r></w:p>
               <w:p><w:r><w:t>Third</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(doc.paragraphs[0].to_text(), "First");
        assert_eq!(doc.paragraphs[1].to_text(), "Second");
        assert_eq!(doc.paragraphs[2].to_text(), "Third");

        let plain = doc.to_plain_text();
        assert!(plain.contains("First"));
        assert!(plain.contains("Second"));
        assert!(plain.contains("Third"));
    }

    #[test]
    fn test_empty_paragraph() {
        let xml = wrap_body(r#"<w:p></w:p>"#);
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].to_text(), "");
    }

    #[test]
    fn test_multiple_runs_in_paragraph() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:t>Hello </w:t></w:r>
                <w:r><w:t>World</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs[0].to_text(), "Hello World");
    }

    #[test]
    fn should_not_record_a_note_reference_at_a_move_source() {
        let xml = wrap_body(
            r#"<w:p><w:moveFrom w:id="1" w:author="a"><w:r><w:t>Moved</w:t><w:footnoteReference w:id="2"/></w:r></w:moveFrom></w:p>
               <w:p><w:moveTo w:id="3" w:author="a"><w:r><w:t>Moved</w:t><w:footnoteReference w:id="2"/></w:r></w:moveTo></w:p>"#,
        );
        let doc = parse_xml(&xml);

        assert_eq!(doc.paragraphs[0].to_text(), "");
        assert_eq!(doc.paragraphs[1].to_text(), "Moved[^1]");
        let recorded: Vec<usize> = doc.note_refs_by_paragraph.keys().copied().collect();
        assert_eq!(recorded, vec![1], "only the move destination references the note");
    }

    #[test]
    fn test_line_break_in_run() {
        let xml = wrap_body(r#"<w:p><w:r><w:t>Before</w:t><w:br/><w:t>After</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(text.contains("Before"));
        assert!(text.contains("After"));
        assert!(text.contains('\n'));
    }

    #[test]
    fn test_carriage_return_in_run_breaks_the_line() {
        for cr in ["<w:cr/>", "<w:cr></w:cr>"] {
            let xml = wrap_body(&format!(
                r#"<w:p><w:r><w:t>line one</w:t>{cr}<w:t>line two</w:t></w:r></w:p>"#
            ));
            let doc = parse_xml(&xml);
            assert_eq!(doc.paragraphs[0].to_text(), "line one\nline two", "{cr}");
        }
    }

    #[test]
    fn test_position_tab_in_run_separates_the_words() {
        for tab in [
            r#"<w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"/>"#,
            r#"<w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"></w:ptab>"#,
            "<w:tab></w:tab>",
        ] {
            let xml = wrap_body(&format!(
                r#"<w:p><w:r><w:t>Report</w:t>{tab}<w:t>Page 1</w:t></w:r></w:p>"#
            ));
            let doc = parse_xml(&xml);
            assert_eq!(doc.paragraphs[0].to_text(), "Report\tPage 1", "{tab}");
        }
    }

    /// The same text box with self-closing and with paired run elements, including a paired
    /// tab stop definition, which must still add nothing.
    #[test]
    fn should_keep_breaks_and_tabs_but_not_tab_stops_in_textboxes() {
        let self_closing = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
                   <w:r><w:t>one</w:t><w:cr/><w:t>two</w:t><w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"/><w:t>three</w:t><w:tab/><w:t>four</w:t></w:r></w:p>"#;
        let paired = r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"></w:tab></w:tabs></w:pPr>
                   <w:r><w:t>one</w:t><w:cr></w:cr><w:t>two</w:t><w:ptab w:relativeTo="margin" w:alignment="right" w:leader="none"></w:ptab><w:t>three</w:t><w:tab></w:tab><w:t>four</w:t></w:r></w:p>"#;
        for content in [self_closing, paired] {
            let xml = wrap_body(&format!(
                r#"<w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml"><v:textbox><w:txbxContent>
                 {content}
               </w:txbxContent></v:textbox></v:shape></w:pict></w:r></w:p>"#
            ));
            let limits = crate::security::SecurityLimits {
                max_nesting_depth: 64,
                max_xml_depth: 64,
                ..Default::default()
            };
            let mut budget = SecurityBudget::from_limits(&limits);
            let doc = parse_xml_with_budget(&xml, &mut budget);
            let textboxes: Vec<&str> = doc
                .drawings
                .iter()
                .filter_map(|drawing| drawing.text_box_content.as_deref())
                .collect();
            assert_eq!(textboxes, vec!["one\ntwo\tthree\tfour"], "{content}");
            assert_eq!(
                probe_remaining_depth(&mut budget, 64),
                64,
                "paired run elements must not leak a depth level"
            );
        }
    }

    /// Word writes both `<w:br w:type="page"/>` (the author's break) and, at the
    /// start of the first run on the new page, `<w:lastRenderedPageBreak/>` (its own
    /// record of the same transition). Counting both inflates the page total and
    /// produces a spurious zero-length page between them (GH#1416).
    #[test]
    fn should_yield_one_page_boundary_when_manual_break_is_followed_by_last_rendered_hint() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Page one text</w:t><w:br w:type="page"/></w:r></w:p>
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>Page two text</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 1,
            "the render hint duplicates the manual break and must not be counted again"
        );

        let (text, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 2, "one break must produce exactly two pages");
        assert_eq!(boundaries[0].page_number, 1);
        assert_eq!(boundaries[1].page_number, 2);
        assert_ne!(
            boundaries[0].byte_start, boundaries[0].byte_end,
            "page 1 must not be reported as a zero-length blank page"
        );
        assert!(text[boundaries[0].byte_start..boundaries[0].byte_end].contains("Page one text"));
        assert!(text[boundaries[1].byte_start..boundaries[1].byte_end].contains("Page two text"));
    }

    /// A document Word paginated itself (no manual `w:br` at all) carries only
    /// `w:lastRenderedPageBreak` hints. The fix for GH#1416 must not drop those
    /// outright — that's the only page-break signal such a document has.
    #[test]
    fn should_paginate_when_document_has_only_last_rendered_page_break_hints() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Page one text</w:t></w:r></w:p>
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>Page two text</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 1,
            "the sole render hint must still register a page break"
        );

        let (text, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 2);
        assert_eq!(boundaries[0].page_number, 1);
        assert_eq!(boundaries[1].page_number, 2);
        assert!(text[boundaries[0].byte_start..boundaries[0].byte_end].contains("Page one text"));
        assert!(text[boundaries[1].byte_start..boundaries[1].byte_end].contains("Page two text"));
    }

    /// A page break inside a table cannot be written into the rendered markdown
    /// without splitting the table in half, so it must be deferred to right after
    /// the completed `DocumentElement::Table` — not dropped (GH#1419).
    #[test]
    fn should_place_deferred_break_after_table_when_break_occurs_inside_table() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Before table</w:t></w:r></w:p>
               <w:tbl>
                 <w:tblPr></w:tblPr>
                 <w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>Cell one</w:t><w:br w:type="page"/></w:r></w:p>
                 </w:tc></w:tr>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>Cell two</w:t></w:r></w:p>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:t>After table</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        assert_eq!(doc.tables.len(), 1);
        let table_markdown = doc.tables[0].to_markdown();
        assert!(
            !table_markdown.contains('\x0c'),
            "the table markdown must not contain a form feed: {table_markdown}"
        );
        assert!(table_markdown.contains("Cell one"));
        assert!(table_markdown.contains("Cell two"));

        // Elements must read: Paragraph, Table, PageBreak, Paragraph — the break comes
        // *after* the table, not inside it and not dropped.
        let kinds: Vec<&str> = doc
            .elements
            .iter()
            .map(|e| match e {
                DocumentElement::Paragraph(_) => "paragraph",
                DocumentElement::Table(_) => "table",
                DocumentElement::PageBreak => "page_break",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, vec!["paragraph", "table", "page_break", "paragraph"]);

        let (text, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(
            boundaries.len(),
            2,
            "the table-internal break must still produce two pages"
        );
        let page_one = &text[boundaries[0].byte_start..boundaries[0].byte_end];
        let page_two = &text[boundaries[1].byte_start..boundaries[1].byte_end];
        assert!(page_one.contains("Before table"));
        assert!(page_one.contains("Cell one"));
        assert!(
            page_one.contains("Cell two"),
            "the table must not be split across the boundary"
        );
        assert!(page_two.contains("After table"));
    }

    /// A break inside a *nested* table must be deferred just like a top-level one,
    /// but flushed exactly once when the outermost `</w:tbl>` closes — not once per
    /// nesting level (GH#1419).
    #[test]
    fn should_not_double_count_page_break_inside_nested_table() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Before table</w:t></w:r></w:p>
               <w:tbl>
                 <w:tblPr></w:tblPr>
                 <w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:tbl>
                       <w:tblPr></w:tblPr>
                       <w:tblGrid><w:gridCol w:w="1000"/></w:tblGrid>
                       <w:tr><w:tc><w:tcPr><w:tcW w:w="1000" w:type="dxa"/></w:tcPr>
                           <w:p><w:r><w:t>Inner cell</w:t><w:br w:type="page"/></w:r></w:p>
                       </w:tc></w:tr>
                     </w:tbl>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:t>After table</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        assert_eq!(
            doc.tables.len(),
            1,
            "the inner table is flattened into the outer cell, not a separate element"
        );
        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 1,
            "the break must be flushed once at the outermost table close, not once per nesting level"
        );

        let (_, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 2);
    }

    /// Word writes the render hint for a break it already saw even when that break
    /// was inside a table: the hint appears right after the table in the next
    /// paragraph, with no real content between the deferred break and the hint.
    /// That must still collapse to a single boundary (GH#1416 + GH#1419 combined).
    #[test]
    fn should_dedupe_last_rendered_hint_immediately_following_deferred_table_break() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Before table</w:t></w:r></w:p>
               <w:tbl>
                 <w:tblPr></w:tblPr>
                 <w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>Cell one</w:t><w:br w:type="page"/></w:r></w:p>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>After table</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 1,
            "the hint right after the table duplicates the deferred table break"
        );

        let (text, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 2);
        assert_ne!(
            boundaries[0].byte_start, boundaries[0].byte_end,
            "page 1 must not be reported as a zero-length blank page"
        );
        assert!(text[boundaries[1].byte_start..boundaries[1].byte_end].contains("After table"));
    }

    /// GH#1592 reproducer `A-body`: page breaks between body paragraphs, outside any
    /// table. No table-deferral logic is exercised here at all; this is the baseline
    /// the table cases below are compared against.
    #[test]
    fn gh1592_body_only_breaks_count_once_each() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>body 0</w:t></w:r></w:p>
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>body 1</w:t></w:r></w:p>
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>body 2</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let (_, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(
            boundaries.len(),
            3,
            "two breaks between body paragraphs must yield three pages"
        );
    }

    /// GH#1592 reproducer `B-rows`: one `lastRenderedPageBreak` hint per row, written
    /// into the first cell only — the shape Word writes when a row's own single-cell
    /// content is what straddles the boundary. Already correct before the fix; kept as
    /// a regression guard alongside `C`.
    #[test]
    fn gh1592_one_hint_per_row_counts_once_per_row() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>before</w:t></w:r></w:p>
               <w:tbl><w:tblPr></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r0c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>r0c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r1c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>r1c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r2c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>r2c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:t>after</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let (_, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 4, "three rows, one hint each, must yield four pages");
    }

    /// GH#1592 reproducer `C-both-cells`: the defect. The *same* three physical breaks
    /// as `B` above, but Word wrote each row's hint into *both* cells — the shape Word
    /// actually produces for a straddling row. Duplicates across cells of one row must
    /// collapse to a single break; rows must still count separately from each other.
    #[test]
    fn gh1592_hint_duplicated_into_every_cell_of_a_row_counts_once_per_row() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>before</w:t></w:r></w:p>
               <w:tbl><w:tblPr></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r0c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r0c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r1c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r1c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r2c0</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r2c1</w:t></w:r></w:p>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:t>after</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 3,
            "three rows must contribute three breaks, not six (one per duplicated hint) \
             or one (collapsed as a single run)"
        );

        let (_, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(
            boundaries.len(),
            4,
            "the per-cell duplicated hint must not inflate or collapse the row count"
        );
    }

    /// GH#1592 reproducer `D-one-cell-deep`: all breaks fall inside a single deep cell
    /// of a single row, each preceded by that cell's own paragraph text. These are
    /// genuinely distinct transitions and must all count, even though they share both
    /// the table and the row with each other — the row-level dedup added for `C` must
    /// key on cell identity too, or this collapses to one break exactly like `C` did.
    #[test]
    fn gh1592_multiple_hints_in_one_deep_cell_of_one_row_all_count() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>before</w:t></w:r></w:p>
               <w:tbl><w:tblPr></w:tblPr><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>long 0</w:t></w:r></w:p>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>long 1</w:t></w:r></w:p>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>long 2</w:t></w:r></w:p>
                     <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>long 3</w:t></w:r></w:p>
                 </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
                     <w:p><w:r><w:t>side</w:t></w:r></w:p>
                 </w:tc></w:tr>
               </w:tbl>
               <w:p><w:r><w:t>after</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);

        let page_break_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e, DocumentElement::PageBreak))
            .count();
        assert_eq!(
            page_break_count, 3,
            "three hints inside one cell of one row are three distinct transitions"
        );

        let (_, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 4);
    }

    /// GH#1559: Word can paginate a vertical block of inline images without
    /// writing a `lastRenderedPageBreak` for one of the transitions.
    #[test]
    fn should_infer_missing_page_break_when_inline_drawings_exceed_section_height() {
        let xml = wrap_body(&format!(
            r#"<w:p><w:r><w:t>PAGE ONE TEXT</w:t></w:r></w:p>
               {}
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>PAGE TWO TEXT</w:t></w:r></w:p>
               {}{}{}
               <w:p><w:r><w:lastRenderedPageBreak/><w:t>TAIL MARKER</w:t></w:r></w:p>
               <w:sectPr>
                 <w:pgSz w:w="11906" w:h="16838"/>
                 <w:pgMar w:top="1417" w:right="1417" w:bottom="1417" w:left="1417"/>
               </w:sectPr>"#,
            inline_drawing_xml(1, 4_000_000),
            inline_drawing_xml(2, 3_500_000),
            inline_drawing_xml(3, 3_500_000),
            inline_drawing_xml(4, 3_500_000),
        ));
        let doc = parse_xml(&xml);

        assert_eq!(doc.drawing_page_numbers(), vec![1, 2, 2, 3]);
        let page_breaks = doc
            .elements
            .iter()
            .filter(|element| matches!(element, DocumentElement::PageBreak))
            .count();
        assert_eq!(page_breaks, 3, "two recorded breaks plus one inferred break");

        let (text, boundaries) = doc.extract_text_with_boundaries(true, true);
        assert_eq!(boundaries.len(), 4);
        let tail = &boundaries[3];
        assert!(text[tail.byte_start..tail.byte_end].contains("TAIL MARKER"));
    }

    /// Section properties describe the content that precedes them. A paragraph-level
    /// `sectPr` therefore closes the first span after that paragraph, while the final
    /// body-level `sectPr` closes the second span (#1559).
    #[test]
    fn should_use_the_geometry_of_each_section_for_inferred_breaks() {
        let xml = wrap_body(&format!(
            r#"{}{}
               <w:p><w:pPr><w:sectPr>
                 <w:pgSz w:w="10000" w:h="10000"/>
                 <w:pgMar w:top="1000" w:right="1000" w:bottom="1000" w:left="1000"/>
               </w:sectPr></w:pPr><w:r><w:t>END FIRST SECTION</w:t></w:r></w:p>
               {}{}
               <w:sectPr>
                 <w:pgSz w:w="12000" w:h="12000"/>
                 <w:pgMar w:top="500" w:right="500" w:bottom="500" w:left="500"/>
               </w:sectPr>"#,
            inline_drawing_xml(1, 3_000_000),
            inline_drawing_xml(2, 3_000_000),
            inline_drawing_xml(3, 3_000_000),
            inline_drawing_xml(4, 3_000_000),
        ));
        let doc = parse_xml(&xml);

        assert_eq!(doc.sections.len(), 2);
        assert_eq!(doc.sections[0].page_height_twips, Some(10_000));
        assert_eq!(doc.sections[1].page_height_twips, Some(12_000));
        let page_breaks = doc
            .elements
            .iter()
            .filter(|element| matches!(element, DocumentElement::PageBreak))
            .count();
        assert_eq!(page_breaks, 1, "only the tighter first section should overflow");
        assert_eq!(doc.drawing_page_numbers(), vec![1, 2, 2, 2]);
    }

    #[test]
    fn should_skip_only_a_section_whose_page_geometry_is_incomplete() {
        let xml = wrap_body(&format!(
            r#"{}{}
               <w:p><w:pPr><w:sectPr><w:pgSz w:w="10000" w:h="10000"/></w:sectPr></w:pPr></w:p>
               {}{}
               <w:sectPr>
                 <w:pgSz w:w="10000" w:h="10000"/>
                 <w:pgMar w:top="1000" w:right="1000" w:bottom="1000" w:left="1000"/>
               </w:sectPr>"#,
            inline_drawing_xml(1, 3_000_000),
            inline_drawing_xml(2, 3_000_000),
            inline_drawing_xml(3, 3_000_000),
            inline_drawing_xml(4, 3_000_000),
        ));
        let doc = parse_xml(&xml);

        assert_eq!(doc.drawing_page_numbers(), vec![1, 1, 1, 2]);
    }

    #[test]
    fn should_not_create_a_blank_page_for_one_oversized_inline_drawing() {
        let xml = wrap_body(&format!(
            r#"{}
               <w:sectPr>
                 <w:pgSz w:w="10000" w:h="10000"/>
                 <w:pgMar w:top="1000" w:right="1000" w:bottom="1000" w:left="1000"/>
               </w:sectPr>"#,
            inline_drawing_xml(1, 6_000_000),
        ));
        let doc = parse_xml(&xml);
        assert!(
            !doc.elements
                .iter()
                .any(|element| matches!(element, DocumentElement::PageBreak))
        );
        assert_eq!(doc.drawing_page_numbers(), vec![1]);
    }

    #[test]
    fn should_ignore_anchored_and_dimensionless_drawings_and_allow_an_exact_fit() {
        let mut elements = vec![
            DocumentElement::Drawing(0),
            DocumentElement::Drawing(1),
            DocumentElement::Drawing(2),
            DocumentElement::Drawing(3),
            DocumentElement::Drawing(4),
        ];
        let drawings = vec![
            super::super::drawing::Drawing {
                extent: Some(super::super::drawing::Extent { cx: 1, cy: 4_000_000 }),
                ..Default::default()
            },
            super::super::drawing::Drawing {
                drawing_type: super::super::drawing::DrawingType::Anchored(Default::default()),
                extent: Some(super::super::drawing::Extent { cx: 1, cy: 4_000_000 }),
                ..Default::default()
            },
            super::super::drawing::Drawing::default(),
            super::super::drawing::Drawing {
                extent: Some(super::super::drawing::Extent { cx: 1, cy: 1_080_000 }),
                ..Default::default()
            },
            super::super::drawing::Drawing {
                extent: Some(super::super::drawing::Extent { cx: 1, cy: -1 }),
                ..Default::default()
            },
        ];
        let sections = vec![ParsedSection {
            properties: super::super::section::SectionProperties {
                page_height_twips: Some(10_000),
                margins: super::super::section::PageMargins {
                    top: Some(1_000),
                    bottom: Some(1_000),
                    ..Default::default()
                },
                ..Default::default()
            },
            end_element_index: Some(elements.len()),
        }];

        insert_missing_inline_drawing_page_breaks(&mut elements, &drawings, &sections, false);

        assert!(
            !elements
                .iter()
                .any(|element| matches!(element, DocumentElement::PageBreak)),
            "4,000,000 + 1,080,000 EMU exactly fills the column"
        );

        let mut reset_elements = vec![
            DocumentElement::Drawing(0),
            DocumentElement::PageBreak,
            DocumentElement::Drawing(0),
        ];
        let reset_sections = vec![ParsedSection {
            properties: sections[0].properties.clone(),
            end_element_index: Some(reset_elements.len()),
        }];
        insert_missing_inline_drawing_page_breaks(&mut reset_elements, &drawings, &reset_sections, false);
        assert_eq!(
            reset_elements
                .iter()
                .filter(|element| matches!(element, DocumentElement::PageBreak))
                .count(),
            1,
            "the recorded break must reset the height budget without gaining a duplicate"
        );
    }

    #[test]
    fn should_disable_inference_when_a_section_is_nested_in_a_table() {
        let xml = wrap_body(&format!(
            r#"{}{}
               <w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
                 <w:tr><w:tc><w:p><w:pPr><w:sectPr>
                   <w:pgSz w:w="10000" w:h="10000"/>
                   <w:pgMar w:top="1000" w:bottom="1000"/>
                 </w:sectPr></w:pPr></w:p></w:tc></w:tr>
               </w:tbl>
               <w:sectPr>
                 <w:pgSz w:w="10000" w:h="10000"/>
                 <w:pgMar w:top="1000" w:bottom="1000"/>
               </w:sectPr>"#,
            inline_drawing_xml(1, 3_000_000),
            inline_drawing_xml(2, 3_000_000),
        ));
        let doc = parse_xml(&xml);

        assert!(
            !doc.elements
                .iter()
                .any(|element| matches!(element, DocumentElement::PageBreak)),
            "ambiguous section ownership must disable synthetic pagination"
        );
    }

    #[test]
    fn should_disable_inference_for_nonmonotonic_section_endpoints() {
        let mut elements = vec![DocumentElement::Drawing(0), DocumentElement::Drawing(1)];
        let drawings = vec![
            super::super::drawing::Drawing {
                extent: Some(super::super::drawing::Extent { cx: 1, cy: 3_000_000 }),
                ..Default::default()
            },
            super::super::drawing::Drawing {
                extent: Some(super::super::drawing::Extent { cx: 1, cy: 3_000_000 }),
                ..Default::default()
            },
        ];
        let properties = super::super::section::SectionProperties {
            page_height_twips: Some(10_000),
            margins: super::super::section::PageMargins {
                top: Some(1_000),
                bottom: Some(1_000),
                ..Default::default()
            },
            ..Default::default()
        };
        let sections = vec![
            ParsedSection {
                properties: properties.clone(),
                end_element_index: Some(2),
            },
            ParsedSection {
                properties,
                end_element_index: Some(1),
            },
        ];

        insert_missing_inline_drawing_page_breaks(&mut elements, &drawings, &sections, false);

        assert!(
            !elements
                .iter()
                .any(|element| matches!(element, DocumentElement::PageBreak)),
            "invalid section ownership must leave the original elements untouched"
        );
    }

    /// GH#1562: quick-xml emits XML and numeric references as `GeneralRef`
    /// events, so both text-box routes must resolve them explicitly.
    #[test]
    fn should_preserve_entity_references_in_drawingml_and_vml_textboxes() {
        let escaped = "Research &amp; Development &lt;tagged&gt; &#8364;50 &amp; more";
        let xml = wrap_body(&format!(
            r#"<w:p><w:r><w:t>BODY: {escaped}</w:t></w:r></w:p>
               <w:p><w:r><w:drawing>
                 <wps:wsp xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
                   <wps:txbx><w:txbxContent><w:p><w:r><w:t>{escaped}</w:t></w:r></w:p></w:txbxContent></wps:txbx>
                 </wps:wsp>
               </w:drawing></w:r></w:p>
               <w:p><w:r><w:pict><v:shape xmlns:v="urn:schemas-microsoft-com:vml">
                 <v:textbox><w:txbxContent><w:p><w:r><w:t>{escaped}</w:t></w:r></w:p></w:txbxContent></v:textbox>
               </v:shape></w:pict></w:r></w:p>"#,
        ));
        let doc = parse_xml(&xml);
        let expected = "Research & Development <tagged> €50 & more";

        assert_eq!(doc.paragraphs[0].to_text(), format!("BODY: {expected}"));
        let textboxes: Vec<&str> = doc
            .drawings
            .iter()
            .filter_map(|drawing| drawing.text_box_content.as_deref())
            .collect();
        assert_eq!(textboxes, vec![expected, expected]);
    }

    #[test]
    fn should_account_textbox_text_against_the_content_budget() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:drawing>
                 <wps:wsp xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
                   <wps:txbx><w:txbxContent><w:p><w:r><w:t>1234&amp;6789</w:t></w:r></w:p></w:txbxContent></wps:txbx>
                 </wps:wsp>
               </w:drawing></w:r></w:p>"#,
        );
        let limits = crate::security::SecurityLimits {
            max_content_size: 8,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);

        let result = try_parse_xml_with_budget(&xml, &mut budget);
        assert!(matches!(result, Err(DocxParseError::SecurityLimit(_))));
    }

    #[test]
    fn a_text_box_charges_its_symbols_to_the_text_budget() {
        for symbol in [
            r#"<w:sym w:font="Symbol" w:char="F06D"/>"#,
            r#"<w:sym w:font="Symbol" w:char="F06D"></w:sym>"#,
        ] {
            let xml = wrap_body(&format!(
                "<w:p><w:r><w:drawing><wps:txbx><w:txbxContent><w:p><w:r>{}</w:r></w:p></w:txbxContent></wps:txbx></w:drawing></w:r></w:p>",
                symbol.repeat(5)
            ));
            // A `μ` takes two bytes.
            for (max_content_size, fits) in [(10, true), (9, false)] {
                let limits = crate::security::SecurityLimits {
                    max_content_size,
                    ..Default::default()
                };
                let result = try_parse_xml_with_budget(&xml, &mut SecurityBudget::from_limits(&limits));
                assert_eq!(result.is_ok(), fits, "{symbol} {max_content_size}");
            }
        }
    }

    #[test]
    fn the_body_charges_its_symbols_to_the_text_budget() {
        for (symbol, size) in [
            (r#"<w:sym w:font="Symbol" w:char="F06D"/>"#, 2),
            (r#"<w:sym w:font="Symbol" w:char="F06D"></w:sym>"#, 2),
            ("<w:noBreakHyphen/>", 3),
            ("<w:noBreakHyphen></w:noBreakHyphen>", 3),
            // The placeholder for a code that is none.
            (r#"<w:sym w:font="Symbol" w:char="none"/>"#, 3),
            (r#"<w:sym w:font="Symbol" w:char="none"></w:sym>"#, 3),
        ] {
            let xml = wrap_body(&format!("<w:p><w:r>{}</w:r></w:p>", symbol.repeat(5)));
            for (max_content_size, fits) in [(5 * size, true), (5 * size - 1, false)] {
                let limits = crate::security::SecurityLimits {
                    max_content_size,
                    ..Default::default()
                };
                let result = try_parse_xml_with_budget(&xml, &mut SecurityBudget::from_limits(&limits));
                assert_eq!(result.is_ok(), fits, "{symbol} {max_content_size}");
            }
        }
    }

    #[test]
    fn a_revision_holds_the_symbols_of_its_text() {
        use crate::types::revisions::DiffLine;

        let symbols = r#"<w:sym w:font="Symbol" w:char="F06D"/><w:sym w:font="Symbol" w:char="F06D"></w:sym><w:noBreakHyphen/><w:noBreakHyphen></w:noBreakHyphen>"#;
        let doc = parse_xml(&wrap_body(&format!(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:r><w:t>5 </w:t>{symbols}<w:t>m</w:t></w:r></w:ins><w:del w:id="2" w:author="A"><w:r><w:delText>6 </w:delText>{symbols}</w:r></w:del></w:p>"#
        )));
        let revisions: Vec<&DiffLine> = doc
            .revisions
            .iter()
            .flat_map(|revision| &revision.delta.content)
            .collect();
        assert!(
            matches!(
                revisions[..],
                [DiffLine::Added(added), DiffLine::Removed(removed)]
                    if added == "5 μμ\u{2011}\u{2011}m" && removed == "6 μμ\u{2011}\u{2011}"
            ),
            "{revisions:?}"
        );
        assert_eq!(doc.paragraphs[0].to_text(), "5 μμ\u{2011}\u{2011}m");
    }

    #[test]
    fn a_deleted_symbol_in_a_text_box_is_left_out() {
        for symbol in [
            r#"<w:sym w:font="Symbol" w:char="F06D"/>"#,
            r#"<w:sym w:font="Symbol" w:char="F06D"></w:sym>"#,
            "<w:noBreakHyphen/>",
            "<w:noBreakHyphen></w:noBreakHyphen>",
        ] {
            let doc = parse_xml(&wrap_body(&format!(
                r#"<w:p><w:r><w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>kept</w:t></w:r><w:del w:id="1" w:author="A"><w:r>{symbol}</w:r></w:del><w:r><w:t> text</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing></w:r></w:p>"#
            )));
            assert_eq!(
                doc.drawings[0].text_box_content.as_deref(),
                Some("kept text"),
                "{symbol}"
            );
        }
    }

    /// The deletion of a row or cell is marked in its properties, before its content.
    #[test]
    fn a_deleted_row_or_cell_in_a_text_box_is_left_out() {
        const SYMBOL: &str = r#"<w:sym w:font="Symbol" w:char="F06D"/>"#;
        let cell = |properties: &str, content: &str| {
            format!("<w:tc><w:tcPr>{properties}</w:tcPr><w:p><w:r>{content}</w:r></w:p></w:tc>")
        };
        let row = |properties: &str, cells: &str| format!("<w:tr><w:trPr>{properties}</w:trPr>{cells}</w:tr>");
        for end in ["/>", "></w:del>"] {
            let deleted_row = format!(r#"<w:del w:id="1" w:author="A"{end}"#);
            let deleted_cell = format!(r#"<w:cellDel w:id="2" w:author="A"{}"#, end.replace("del", "cellDel"));
            let gone = cell("", &format!("<w:t>gone</w:t>{SYMBOL}"));
            // The old properties of a tracked change delete nothing.
            let changed_row =
                format!(r#"<w:trPrChange w:id="3" w:author="A"><w:trPr>{deleted_row}</w:trPr></w:trPrChange>"#);
            let changed_cell =
                format!(r#"<w:tcPrChange w:id="4" w:author="A"><w:tcPr>{deleted_cell}</w:tcPr></w:tcPrChange>"#);
            let nested = format!(
                "<w:tc><w:tcPr>{changed_cell}</w:tcPr><w:tbl>{}</w:tbl><w:p><w:r><w:t>last</w:t></w:r></w:p></w:tc>",
                row(&deleted_row, &gone)
            );
            let content = format!(
                "<w:txbxContent><w:tbl>{}{}{}</w:tbl><w:p><w:r><w:t>below</w:t></w:r></w:p></w:txbxContent>",
                row(&deleted_row, &gone),
                row(
                    "<w:cantSplit/>",
                    &format!(
                        "{}{}",
                        cell(&deleted_cell, &format!("<w:t>gone</w:t>{SYMBOL}")),
                        cell("", &format!("<w:t>5 </w:t>{SYMBOL}"))
                    )
                ),
                row(&changed_row, &nested),
            );
            let doc = parse_xml(&wrap_body(&format!(
                "<w:p><w:r><w:drawing><wps:txbx>{content}</wps:txbx></w:drawing></w:r><w:r><w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict></w:r></w:p>"
            )));
            let text_boxes: Vec<_> = doc
                .drawings
                .iter()
                .filter_map(|drawing| drawing.text_box_content.as_deref())
                .collect();
            assert_eq!(text_boxes, ["5 μ\nlast\nbelow"; 2], "{deleted_row}");
        }
    }

    #[test]
    fn a_run_is_decoded_with_the_font_its_text_is_shown_in() {
        const SYMBOL: &str = r#"w:ascii="Symbol" w:hAnsi="Symbol""#;
        for (fonts, script, text, expected) in [
            (SYMBOL, "", "m \u{F06D}", "μ μ"),
            // Private use characters are shown in the font for the characters above ASCII.
            (r#"w:ascii="Symbol" w:hAnsi="Arial""#, "", "m \u{F06D}", "μ \u{F06D}"),
            (
                r#"w:ascii="Symbol" w:hAnsiTheme="minorHAnsi""#,
                "",
                "\u{F06D}",
                "\u{F06D}",
            ),
            (r#"w:ascii="Arial" w:hAnsi="Symbol""#, "", "m \u{F06D}", "m μ"),
            (r#"w:ascii="Symbol""#, "", "\u{F06D}", "μ"),
            // Complex script and right to left text has a font of its own.
            (
                r#"w:ascii="Symbol" w:hAnsi="Symbol" w:cs="Arial""#,
                "<w:cs/>",
                "m \u{F06D}",
                "m \u{F06D}",
            ),
            (SYMBOL, "<w:rtl/>", "m", "m"),
            (
                r#"w:ascii="Arial" w:hAnsi="Arial" w:cs="Symbol""#,
                "<w:rtl/>",
                "m \u{F06D}",
                "μ μ",
            ),
            (r#"w:ascii="Arial" w:hAnsi="Arial" w:cs="Symbol""#, "", "m", "m"),
            (SYMBOL, r#"<w:rtl w:val="0"/><w:cs w:val="off"/>"#, "m", "μ"),
            (SYMBOL, r#"<w:rtl w:val="false"></w:rtl>"#, "m", "μ"),
            (SYMBOL, "<w:rtl></w:rtl>", "m", "m"),
            // `w:hint` moves private use characters and some of Latin-1 to the East Asian font.
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial""#,
                "",
                "\u{F06D}\u{B4}\u{C9}",
                "μ×⊃",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial" w:hint="eastAsia""#,
                "",
                "\u{F06D}\u{B4}\u{C9}",
                "\u{F06D}\u{B4}⊃",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Symbol" w:hint="eastAsia""#,
                "",
                "m\u{F06D}",
                "mμ",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Arial" w:eastAsia="Symbol" w:hint="default""#,
                "",
                "\u{F06D}",
                "\u{F06D}",
            ),
            // Times New Roman as the East Asian font gives way when the other two are the same.
            (
                r#"w:ascii="Symbol" w:hAnsi="symbol" w:eastAsia="Times new Roman" w:hint="eastAsia""#,
                "",
                "\u{F06D}\u{B4}",
                "μ×",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Times New Roman" w:hint="eastAsia""#,
                "",
                "\u{F06D}\u{B4}\u{C9}",
                "\u{F06D}\u{B4}⊃",
            ),
            // In Chinese text the hint also moves the accented letters of Pinyin.
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial" w:hint="eastAsia""#,
                r#"<w:lang w:val="zh-CN" w:eastAsia="zh-CN"/>"#,
                "\u{E0}\u{C9}",
                "\u{E0}⊃",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial" w:hint="eastAsia""#,
                r#"<w:lang w:val="en-US" w:eastAsia="zh-TW"></w:lang>"#,
                "\u{FC}",
                "\u{FC}",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial" w:hint="eastAsia""#,
                r#"<w:lang w:val="en-US" w:eastAsia="ja-JP"/>"#,
                "\u{E0}",
                "◊",
            ),
            (
                r#"w:ascii="Arial" w:hAnsi="Symbol" w:eastAsia="Arial""#,
                r#"<w:lang w:val="zh-CN" w:eastAsia="zh-CN"/>"#,
                "\u{E0}",
                "◊",
            ),
            // Without an East Asian font the hint changes nothing, and complex script comes first.
            (r#"w:hAnsi="Symbol" w:hint="eastAsia""#, "", "\u{F06D}", "μ"),
            (
                r#"w:hAnsi="Arial" w:eastAsia="Arial" w:cs="Symbol" w:hint="eastAsia""#,
                "<w:cs/>",
                "\u{F06D}",
                "μ",
            ),
        ] {
            let run = format!("<w:r><w:rPr><w:rFonts {fonts}/>{script}</w:rPr><w:t>{text}</w:t></w:r>");
            let doc = parse_xml(&wrap_body(&format!(
                "<w:p>{run}</w:p><w:p><w:r><w:drawing><wps:txbx><w:txbxContent><w:p>{run}</w:p></w:txbxContent></wps:txbx></w:drawing></w:r></w:p>"
            )));
            assert_eq!(doc.paragraphs[0].to_text(), expected, "{run}");
            assert_eq!(
                doc.drawings[0].text_box_content.as_deref(),
                Some(expected),
                "text box: {run}"
            );
        }
    }

    #[test]
    fn the_old_formatting_of_an_inserted_run_is_not_applied() {
        let xml = wrap_body(
            r#"<w:p><w:ins w:id="1" w:author="A"><w:r><w:rPr><w:b/><w:rPrChange w:id="2" w:author="A"><w:rPr><w:b w:val="0"/><w:i/></w:rPr></w:rPrChange></w:rPr><w:t>new</w:t></w:r></w:ins></w:p>"#,
        );
        let doc = parse_xml(&xml);
        let run = &doc.paragraphs[0].runs[0];
        assert!(run.bold && !run.italic, "{run:?}");
        assert_eq!(doc.revisions.len(), 1);
    }

    #[test]
    fn test_bold_formatting() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Bold</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs[0].runs[0].bold);
        let md = doc.to_markdown(true);
        assert!(md.contains("**Bold**"), "Markdown: {}", md);
    }

    #[test]
    fn test_bold_disabled_with_val_0() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t>Not Bold</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(!doc.paragraphs[0].runs[0].bold);
    }

    #[test]
    fn test_italic_formatting() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:i/></w:rPr><w:t>Italic</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs[0].runs[0].italic);
        let md = doc.to_markdown(true);
        assert!(md.contains("*Italic*"), "Markdown: {}", md);
    }

    #[test]
    fn test_bold_italic_combined() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>Both</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        let run = &doc.paragraphs[0].runs[0];
        assert!(run.bold);
        assert!(run.italic);
        let md = doc.to_markdown(true);
        assert!(md.contains("***Both***"), "Markdown: {}", md);
    }

    #[test]
    fn test_underline_formatting() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t>Underlined</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs[0].runs[0].underline);
    }

    #[test]
    fn test_underline_none_disabled() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:u w:val="none"/></w:rPr><w:t>No Underline</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(!doc.paragraphs[0].runs[0].underline);
    }

    #[test]
    fn test_strikethrough_formatting() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:strike/></w:rPr><w:t>Struck</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs[0].runs[0].strikethrough);
        let md = doc.to_markdown(true);
        assert!(md.contains("~~Struck~~"), "Markdown: {}", md);
    }

    #[test]
    fn test_double_strikethrough() {
        let xml = wrap_body(r#"<w:p><w:r><w:rPr><w:dstrike/></w:rPr><w:t>DStruck</w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs[0].runs[0].strikethrough);
    }

    /// Parse document XML with the styles of a `word/styles.xml` body.
    fn parse_xml_with_styles(xml: &str, styles: &str) -> Document {
        let styles = super::super::style_toggles::ParsedStyles::parse(&format!(
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{styles}</w:styles>"#
        ))
        .unwrap();
        let parser_struct = DocxParser {
            archive: Package::open(std::io::Cursor::new(create_minimal_zip()), &default_limits()).unwrap(),
            relationships: PartRelationships::default(),
            styles: Some(styles),
            namespace_failures: Vec::new(),
            options: ParseOptions::default(),
        };
        let mut document = Document::new();
        let mut budget = crate::security::SecurityBudget::with_defaults();
        parser_struct
            .parse_document_xml(xml, &mut document, &mut budget)
            .unwrap();
        document
    }

    const STRUCK_STYLES: &str = r#"
        <w:style w:type="paragraph" w:default="1" w:styleId="Normal"/>
        <w:style w:type="paragraph" w:styleId="StruckPara"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="StruckParaChild"><w:basedOn w:val="StruckPara"/></w:style>
        <w:style w:type="character" w:styleId="StruckChar"><w:rPr><w:strike/></w:rPr></w:style>
        <w:style w:type="paragraph" w:styleId="DoubleStruckPara"><w:rPr><w:dstrike/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="DoubleStruckChar"><w:rPr><w:dstrike/></w:rPr></w:style>
    "#;

    #[test]
    fn test_double_strikethrough_from_styles_does_not_toggle() {
        let run = |paragraph_style: &str, run_properties: &str| {
            format!(
                r#"<w:p><w:pPr><w:pStyle w:val="{paragraph_style}"/></w:pPr><w:r><w:rPr>{run_properties}</w:rPr><w:t>Text</w:t></w:r></w:p>"#
            )
        };
        let xml = wrap_body(
            &[
                run("DoubleStruckPara", r#"<w:rStyle w:val="DoubleStruckChar"/>"#),
                run("StruckPara", r#"<w:rStyle w:val="DoubleStruckChar"/>"#),
                run("StruckPara", r#"<w:dstrike w:val="0"/>"#),
                run("DoubleStruckPara", r#"<w:dstrike w:val="0"/>"#),
            ]
            .concat(),
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        let struck: Vec<bool> = doc
            .paragraphs
            .iter()
            .map(|paragraph| paragraph.runs[0].strikethrough)
            .collect();
        assert_eq!(struck, [true, true, true, false]);
    }

    #[test]
    fn a_format_revision_reports_strikethrough_a_style_gives() {
        let xml = wrap_body(
            r#"<w:p><w:pPr><w:pStyle w:val="StruckPara"/></w:pPr><w:r><w:rPr><w:rPrChange w:id="1" w:author="A"><w:rPr><w:strike w:val="0"/></w:rPr></w:rPrChange></w:rPr><w:t>Struck</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        assert!(doc.paragraphs[0].runs[0].strikethrough);
        let changes = &doc.revisions[0].delta.property_changes;
        assert_eq!(changes.len(), 1, "{changes:?}");
        assert_eq!(
            (
                changes[0].name.as_str(),
                changes[0].from.as_deref(),
                changes[0].to.as_deref()
            ),
            ("strikethrough", Some("false"), Some("true"))
        );
    }

    #[test]
    fn a_format_revision_reports_strikethrough_from_a_changed_character_style() {
        let run = |new: &str, old: &str| {
            format!(
                r#"<w:p><w:r><w:rPr><w:rStyle w:val="{new}"/><w:rPrChange w:id="1" w:author="A"><w:rPr><w:rStyle w:val="{old}"/></w:rPr></w:rPrChange></w:rPr><w:t>Text</w:t></w:r></w:p>"#
            )
        };
        let xml = wrap_body(&[run("StruckChar", "PlainChar"), run("PlainChar", "StruckChar")].concat());
        let styles = format!(r#"{STRUCK_STYLES}<w:style w:type="character" w:styleId="PlainChar"/>"#);
        let doc = parse_xml_with_styles(&xml, &styles);
        let changes: Vec<_> = doc
            .revisions
            .iter()
            .map(|revision| {
                let changes = &revision.delta.property_changes;
                assert_eq!(changes.len(), 1, "{changes:?}");
                (
                    changes[0].name.as_str(),
                    changes[0].from.as_deref(),
                    changes[0].to.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            changes,
            [
                ("strikethrough", None, Some("true")),
                ("strikethrough", Some("true"), Some("false"))
            ]
        );
    }

    #[test]
    fn a_format_revision_in_moved_text_reads_the_runs_character_style() {
        let xml = wrap_body(
            r#"<w:p><w:moveFrom w:id="1" w:author="A"><w:r><w:rPr><w:rStyle w:val="StruckChar"/><w:b/><w:rPrChange w:id="2" w:author="A"><w:rPr><w:rStyle w:val="StruckChar"/></w:rPr></w:rPrChange></w:rPr><w:t>Moved</w:t></w:r></w:moveFrom></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        let names: Vec<&str> = doc
            .revisions
            .iter()
            .flat_map(|revision| &revision.delta.property_changes)
            .map(|change| change.name.as_str())
            .collect();
        assert_eq!(names, ["bold"]);
    }

    #[test]
    fn a_format_revision_leaves_out_strikethrough_a_style_gives_both_versions() {
        let xml = wrap_body(
            r#"<w:p><w:pPr><w:pStyle w:val="StruckPara"/></w:pPr><w:r><w:rPr><w:b/><w:rPrChange w:id="1" w:author="A"><w:rPr/></w:rPrChange></w:rPr><w:t>Struck</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        assert!(doc.paragraphs[0].runs[0].strikethrough);
        let names: Vec<&str> = doc.revisions[0]
            .delta
            .property_changes
            .iter()
            .map(|change| change.name.as_str())
            .collect();
        assert_eq!(names, ["bold"]);
    }

    #[test]
    fn test_strikethrough_from_a_character_style() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Kept </w:t></w:r><w:r><w:rPr><w:rStyle w:val="StruckChar"/></w:rPr><w:t>Struck</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        let runs = &doc.paragraphs[0].runs;
        assert!(!runs[0].strikethrough);
        assert!(runs[1].strikethrough);
        let md = doc.to_markdown(true);
        assert!(md.contains("Kept ~~Struck~~"), "Markdown: {}", md);
    }

    #[test]
    fn test_strikethrough_from_a_paragraph_style_and_its_direct_override() {
        let xml = wrap_body(
            r#"<w:p><w:pPr><w:pStyle w:val="StruckParaChild"/></w:pPr><w:r><w:t>Struck </w:t></w:r><w:r><w:rPr><w:strike w:val="0"/></w:rPr><w:t>Kept</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        let runs = &doc.paragraphs[0].runs;
        assert!(runs[0].strikethrough);
        assert!(!runs[1].strikethrough);
    }

    #[test]
    fn test_strikethrough_from_a_paragraph_style_in_a_table_cell() {
        let xml = wrap_body(
            r#"<w:tbl><w:tr><w:tc><w:p><w:pPr><w:pStyle w:val="StruckPara"/></w:pPr><w:r><w:t>Struck</w:t></w:r></w:p></w:tc></w:tr></w:tbl><w:p><w:r><w:t>Kept</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_styles(&xml, STRUCK_STYLES);
        assert!(doc.tables[0].rows[0].cells[0].paragraphs[0].runs[0].strikethrough);
        assert!(!doc.paragraphs[0].runs[0].strikethrough);
    }

    #[test]
    fn test_external_hyperlink() {
        let mut rels = AHashMap::new();
        rels.insert("rId1".to_string(), "https://example.com".to_string());

        let xml = wrap_body(r#"<w:p><w:hyperlink r:id="rId1"><w:r><w:t>Click here</w:t></w:r></w:hyperlink></w:p>"#);
        let doc = parse_xml_with_rels(&xml, rels);
        assert_eq!(doc.paragraphs.len(), 1);
        let run = &doc.paragraphs[0].runs[0];
        assert_eq!(run.text, "Click here");
        assert_eq!(run.hyperlink_url.as_deref(), Some("https://example.com"));

        let md = doc.to_markdown(true);
        assert!(md.contains("[Click here](https://example.com)"), "Markdown: {}", md);
    }

    #[test]
    fn test_hyperlink_with_no_relationship() {
        let xml = wrap_body(r#"<w:p><w:hyperlink r:id="rId99"><w:r><w:t>Broken link</w:t></w:r></w:hyperlink></w:p>"#);
        let doc = parse_xml(&xml);
        let run = &doc.paragraphs[0].runs[0];
        assert_eq!(run.text, "Broken link");
        assert!(run.hyperlink_url.is_none());
    }

    #[test]
    fn test_multiple_hyperlinks() {
        let mut rels = AHashMap::new();
        rels.insert("rId1".to_string(), "https://one.com".to_string());
        rels.insert("rId2".to_string(), "https://two.com".to_string());

        let xml = wrap_body(
            r#"<w:p>
                <w:hyperlink r:id="rId1"><w:r><w:t>First</w:t></w:r></w:hyperlink>
                <w:r><w:t> and </w:t></w:r>
                <w:hyperlink r:id="rId2"><w:r><w:t>Second</w:t></w:r></w:hyperlink>
            </w:p>"#,
        );
        let doc = parse_xml_with_rels(&xml, rels);
        let md = doc.to_markdown(true);
        assert!(md.contains("[First](https://one.com)"), "Markdown: {}", md);
        assert!(md.contains("[Second](https://two.com)"), "Markdown: {}", md);
    }

    #[test]
    fn test_basic_2x2_table() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>A1</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>B1</w:t></w:r></w:p></w:tc>
                </w:tr>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>A2</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>B2</w:t></w:r></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.tables.len(), 1);
        let table = &doc.tables[0];
        assert_eq!(table.rows.len(), 2);
        assert_eq!(table.rows[0].cells.len(), 2);

        let md = doc.to_markdown(true);
        assert!(md.contains("A1"), "Markdown: {}", md);
        assert!(md.contains("B2"), "Markdown: {}", md);

        let plain = doc.to_plain_text();
        assert!(plain.contains("A1"), "Plain: {}", plain);
        assert!(plain.contains("B2"), "Plain: {}", plain);
    }

    #[test]
    fn a_table_keeps_its_current_properties_and_grid_over_tracked_older_ones() {
        let limits = crate::security::SecurityLimits {
            max_nesting_depth: 64,
            max_xml_depth: 64,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_limits(&limits);
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tblPr>
                    <w:tblStyle w:val="NewStyle"/>
                    <w:tblCaption w:val="NEW_CAPTION"/>
                    <w:tblPrChange w:id="1" w:author="A"><w:tblPr><w:tblStyle w:val="OldStyle"/><w:tblCaption w:val="OLD_CAPTION"/></w:tblPr></w:tblPrChange>
                </w:tblPr>
                <w:tblGrid>
                    <w:gridCol w:w="2500"/>
                    <w:tblGridChange w:id="2"><w:tblGrid><w:gridCol w:w="4500"/></w:tblGrid></w:tblGridChange>
                </w:tblGrid>
                <w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>
            <w:p><w:r><w:t>After</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml_with_budget(&xml, &mut budget);

        let table = &doc.tables[0];
        let properties = table.properties.as_ref().expect("table properties");
        assert_eq!(properties.style_id.as_deref(), Some("NewStyle"));
        assert_eq!(properties.caption.as_deref(), Some("NEW_CAPTION"));
        assert_eq!(table.grid.as_ref().map(|grid| grid.columns.clone()), Some(vec![2500]));
        let markdown = doc.to_markdown(true);
        assert!(markdown.starts_with("NEW_CAPTION\n"), "{markdown}");
        assert!(!markdown.contains("OLD_CAPTION"), "{markdown}");
        assert!(markdown.trim_end().ends_with("After"), "{markdown}");
        assert_eq!(
            probe_remaining_depth(&mut budget, 64),
            64,
            "a tracked table change must not leak a depth level"
        );
    }

    #[test]
    fn test_table_with_caption() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tblPr>
                    <w:tblCaption w:val="My Table Caption"/>
                </w:tblPr>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc>
                </w:tr>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>Data</w:t></w:r></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.tables.len(), 1);
        let caption = doc.tables[0].properties.as_ref().and_then(|p| p.caption.as_deref());
        assert_eq!(caption, Some("My Table Caption"));

        let md = doc.to_markdown(true);
        assert!(md.contains("My Table Caption"), "Caption should be in markdown: {}", md);

        let plain = doc.to_plain_text();
        assert!(
            plain.contains("My Table Caption"),
            "Caption should be in plain text: {}",
            plain
        );
    }

    #[test]
    fn test_table_column_span() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:tc>
                        <w:tcPr><w:gridSpan w:val="2"/></w:tcPr>
                        <w:p><w:r><w:t>Spanning</w:t></w:r></w:p>
                    </w:tc>
                </w:tr>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>Left</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p><w:r><w:t>Right</w:t></w:r></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        let table = &doc.tables[0];
        let first_cell = &table.rows[0].cells[0];
        assert_eq!(first_cell.properties.as_ref().and_then(|p| p.grid_span), Some(2));
    }

    #[test]
    fn test_table_vertical_merge() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:tc>
                        <w:tcPr><w:vMerge w:val="restart"/></w:tcPr>
                        <w:p><w:r><w:t>Merged</w:t></w:r></w:p>
                    </w:tc>
                    <w:tc><w:p><w:r><w:t>Right1</w:t></w:r></w:p></w:tc>
                </w:tr>
                <w:tr>
                    <w:tc>
                        <w:tcPr><w:vMerge/></w:tcPr>
                        <w:p></w:p>
                    </w:tc>
                    <w:tc><w:p><w:r><w:t>Right2</w:t></w:r></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        let table = &doc.tables[0];
        let cell_0_0 = &table.rows[0].cells[0];
        assert_eq!(
            cell_0_0.properties.as_ref().and_then(|p| p.v_merge.as_ref()),
            Some(&super::super::table::VerticalMerge::Restart)
        );
        let cell_1_0 = &table.rows[1].cells[0];
        assert_eq!(
            cell_1_0.properties.as_ref().and_then(|p| p.v_merge.as_ref()),
            Some(&super::super::table::VerticalMerge::Continue)
        );
    }

    #[test]
    fn test_table_empty_cells() {
        let xml = wrap_body(
            r#"<w:tbl>
                <w:tr>
                    <w:tc><w:p><w:r><w:t>Has content</w:t></w:r></w:p></w:tc>
                    <w:tc><w:p></w:p></w:tc>
                </w:tr>
            </w:tbl>"#,
        );
        let doc = parse_xml(&xml);
        let table = &doc.tables[0];
        assert_eq!(table.rows[0].cells.len(), 2);
        let md = doc.to_markdown(true);
        assert!(md.contains("Has content"), "Markdown: {}", md);
    }

    /// A list authored with Word's built-in `List Bullet` style carries no
    /// `w:numPr` in `document.xml`: the numbering reference lives on the style.
    /// The paragraph still has to read as a list item (GH#1663).
    #[test]
    fn a_paragraph_inherits_the_numbering_its_style_carries() {
        let mut catalog = super::super::styles::StyleCatalog::default();
        catalog.styles.insert(
            "ListBullet".to_string(),
            super::super::styles::StyleDefinition {
                id: "ListBullet".to_string(),
                name: Some("List Bullet".to_string()),
                style_type: super::super::styles::StyleType::Paragraph,
                based_on: None,
                next_style: None,
                is_default: false,
                paragraph_properties: super::super::styles::ParagraphProperties {
                    numbering_id: Some(1),
                    ..Default::default()
                },
                run_properties: Default::default(),
            },
        );
        let mut doc = Document {
            paragraphs: vec![Paragraph {
                style: Some("ListBullet".to_string()),
                ..Default::default()
            }],
            ..Default::default()
        };

        apply_style_numbering(&catalog, &mut doc);

        assert_eq!(doc.paragraphs[0].numbering_id, Some(1));
        assert_eq!(
            doc.paragraphs[0].numbering_level,
            Some(0),
            "a style that sets w:numId without w:ilvl is level 0, and to_markdown needs both"
        );
    }

    /// Numbering written on the paragraph itself outranks the style's, so a list
    /// item that overrides its style keeps its own definition and level.
    #[test]
    fn paragraph_numbering_outranks_the_numbering_on_its_style() {
        let mut catalog = super::super::styles::StyleCatalog::default();
        catalog.styles.insert(
            "ListBullet".to_string(),
            super::super::styles::StyleDefinition {
                id: "ListBullet".to_string(),
                name: Some("List Bullet".to_string()),
                style_type: super::super::styles::StyleType::Paragraph,
                based_on: None,
                next_style: None,
                is_default: false,
                paragraph_properties: super::super::styles::ParagraphProperties {
                    numbering_id: Some(1),
                    ..Default::default()
                },
                run_properties: Default::default(),
            },
        );
        let mut doc = Document {
            paragraphs: vec![Paragraph {
                style: Some("ListBullet".to_string()),
                numbering_id: Some(7),
                numbering_level: Some(2),
                ..Default::default()
            }],
            ..Default::default()
        };

        apply_style_numbering(&catalog, &mut doc);

        assert_eq!(doc.paragraphs[0].numbering_id, Some(7));
        assert_eq!(doc.paragraphs[0].numbering_level, Some(2));
    }

    const LIST_BULLET_STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
  <w:style w:type="paragraph" w:styleId="ListBullet">
    <w:name w:val="List Bullet"/>
    <w:basedOn w:val="Normal"/>
    <w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr>
  </w:style>
  <w:style w:type="paragraph" w:styleId="ListBulletChild">
    <w:name w:val="List Bullet Child"/>
    <w:basedOn w:val="ListBullet"/>
  </w:style>
</w:styles>"#;

    fn list_styled_paragraph(text: &str) -> String {
        format!(r#"<w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#)
    }

    fn docx_with_list_style(body: &str, extra_parts: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options: zip::write::FileOptions<()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(wrap_body(body).as_bytes()).unwrap();
        zip.start_file("word/styles.xml", options).unwrap();
        zip.write_all(LIST_BULLET_STYLES_XML.as_bytes()).unwrap();
        for (path, xml) in extra_parts {
            zip.start_file(*path, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn parse_bytes(bytes: &[u8]) -> Document {
        let mut budget = SecurityBudget::with_defaults();
        parse_document(bytes, &mut budget, &default_limits()).expect("docx parses")
    }

    #[test]
    fn a_hyperlink_target_is_unescaped() {
        let body = r#"<w:p><w:hyperlink xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" r:id="rId1"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/?a=1&amp;b=2" TargetMode="External"/></Relationships>"#;
        let doc = parse_bytes(&docx_with_list_style(body, &[("word/_rels/document.xml.rels", rels)]));
        assert_eq!(
            doc.paragraphs[0].runs[0].hyperlink_url.as_deref(),
            Some("https://example.com/?a=1&b=2")
        );
    }

    fn alternate_content_paragraph(choice: &str, fallback: &str) -> Document {
        let body = format!(
            r#"<w:p><w:r><mc:AlternateContent><mc:Choice Requires="x">{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent></w:r></w:p>"#
        );
        parse_bytes(&docx_with_list_style(&body, &[]))
    }

    #[test]
    fn a_fallback_is_skipped_when_its_choice_has_text() {
        let doc = alternate_content_paragraph("<w:t>choice</w:t>", "<w:t>fallback</w:t>");
        assert_eq!(doc.paragraphs[0].to_text(), "choice");
    }

    #[test]
    fn a_fallback_is_read_when_its_choice_gives_nothing() {
        let doc = alternate_content_paragraph(
            r#"<w16se:symEx w16se:font="Segoe UI Emoji" w16se:char="1F60A"/>"#,
            "<w:t>\u{1F60A}</w:t>",
        );
        assert_eq!(doc.paragraphs[0].to_text(), "\u{1F60A}");
    }

    #[test]
    fn a_fallback_is_read_when_its_choice_gives_only_a_field_instruction() {
        const BEGIN: &str = r#"<w:fldChar w:fldCharType="begin"/>"#;
        const SEPARATE: &str = r#"<w:fldChar w:fldCharType="separate"/>"#;
        const END: &str = r#"<w:fldChar w:fldCharType="end"/>"#;
        for hidden in ["<w:t>1500</w:t>", "<w:noBreakHyphen/>"] {
            let doc = alternate_content_paragraph(
                &format!("{BEGIN}{BEGIN}{SEPARATE}{hidden}{END}{SEPARATE}{END}"),
                "<w:t>fallback</w:t>",
            );
            assert_eq!(doc.paragraphs[0].to_text(), "fallback", "{hidden}");
        }
    }

    /// A field can begin before the choice, but nothing in the fallback belongs to a field outside of it.
    #[test]
    fn a_field_is_matched_with_the_choice_and_not_with_the_fallback() {
        let choice_and_fallback = |choice: &str, fallback: &str| {
            format!(
                "<mc:AlternateContent><mc:Choice>{choice}</mc:Choice><mc:Fallback>{fallback}</mc:Fallback></mc:AlternateContent>"
            )
        };
        let inner = field("REF x", &text_run("3"));
        let backup = format!("{FIELD_SEPARATE}{}", text_run("backup"));
        let button = choice_and_fallback(&inner, &backup);
        let paragraph = parse_paragraph(&format!("{FIELD_BEGIN}{button}{FIELD_END}"));
        assert_eq!(paragraph.to_text(), "3");

        let result = choice_and_fallback(&format!("{FIELD_SEPARATE}{}", text_run("high")), &backup);
        let paragraph = parse_paragraph(&format!("{FIELD_BEGIN}{inner}{result}{FIELD_END}"));
        assert_eq!(paragraph.to_text(), "high");
    }

    /// The separator can stand in a choice of its own, after what counted in the instruction.
    #[test]
    fn a_choice_around_a_field_instruction_counts_only_what_is_shown() {
        const BEGIN: &str = r#"<w:fldChar w:fldCharType="begin"/>"#;
        const SEPARATE: &str = r#"<w:fldChar w:fldCharType="separate"/>"#;
        const END: &str = r#"<w:fldChar w:fldCharType="end"/>"#;
        for (result, expected) in [("", "fallback"), ("<w:t>result</w:t>", "result")] {
            let inner = format!(
                r#"<mc:AlternateContent><mc:Choice Requires="x">{SEPARATE}{result}{END}</mc:Choice></mc:AlternateContent>"#
            );
            let doc = alternate_content_paragraph(&format!("{BEGIN}<w:noBreakHyphen/>{inner}"), "<w:t>fallback</w:t>");
            assert_eq!(doc.paragraphs[0].to_text(), expected, "{result}");
        }
    }

    #[test]
    fn a_fallback_is_skipped_when_its_choice_has_a_drawing() {
        let doc = alternate_content_paragraph(
            r#"<w:drawing><wp:inline><wp:docPr id="1" name="Shape 1"/></wp:inline></w:drawing>"#,
            "<w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict><w:t>fallback</w:t>",
        );
        assert_eq!(doc.drawings.len(), 1);
        assert_eq!(doc.paragraphs.iter().map(Paragraph::to_text).collect::<String>(), "");
    }

    #[test]
    fn a_text_box_in_a_fallback_is_kept_when_its_choice_gives_nothing() {
        const BOX: &str = "<w:pict><v:textbox><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></v:textbox></w:pict>";
        let text_boxes = |doc: &Document| -> Vec<String> {
            doc.drawings
                .iter()
                .filter_map(|drawing| drawing.text_box_content.clone())
                .collect()
        };

        let doc = alternate_content_paragraph("<x:shape/>", BOX);
        assert_eq!(text_boxes(&doc), ["box"]);

        // A choice that has the text box is the one read: the fallback's copy is not added.
        let doc = alternate_content_paragraph(
            "<w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>box</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing>",
            BOX,
        );
        assert_eq!(text_boxes(&doc), ["box"]);
    }

    #[test]
    fn each_part_resolves_hyperlinks_through_its_own_relationships() {
        const WML: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
        const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let link = r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
        let link_rels = |url: &str| {
            format!(
                r#"<Relationships><Relationship Id="rId9" Type="{REL}/hyperlink" Target="{url}" TargetMode="External"/></Relationships>"#
            )
        };
        let document_rels = format!(
            r#"<Relationships><Relationship Id="rId9" Type="{REL}/hyperlink" Target="https://body.example/" TargetMode="External"/><Relationship Id="rId1" Type="{REL}/header" Target="header1.xml"/><Relationship Id="rId2" Type="{REL}/header" Target="header2.xml"/></Relationships>"#
        );
        // The two header parts are byte-identical and differ only in their relationships.
        let header = format!(r#"<w:hdr {WML}>{link}</w:hdr>"#);
        let footnotes = format!(r#"<w:footnotes {WML}><w:footnote w:id="1">{link}</w:footnote></w:footnotes>"#);
        let comments = format!(r#"<w:comments {WML}><w:comment w:id="0">{link}</w:comment></w:comments>"#);
        let (header1_rels, header2_rels) = (link_rels("https://one.example/"), link_rels("https://two.example/"));
        let (note_rels, comment_rels) = (
            link_rels("https://note.example/"),
            link_rels("https://comment.example/"),
        );
        let body = format!(
            r#"{link}<w:sectPr xmlns:r="{REL}"><w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="first" r:id="rId2"/><w:titlePg/></w:sectPr>"#
        );

        let doc = parse_bytes(&docx_with_list_style(
            &body,
            &[
                ("word/_rels/document.xml.rels", &document_rels),
                ("word/header1.xml", &header),
                ("word/_rels/header1.xml.rels", &header1_rels),
                ("word/header2.xml", &header),
                ("word/_rels/header2.xml.rels", &header2_rels),
                ("word/footnotes.xml", &footnotes),
                ("word/_rels/footnotes.xml.rels", &note_rels),
                ("word/comments.xml", &comments),
                ("word/_rels/comments.xml.rels", &comment_rels),
            ],
        ));

        let url = |paragraphs: &[Paragraph]| paragraphs[0].runs[0].hyperlink_url.clone().unwrap_or_default();
        assert_eq!(url(&doc.paragraphs), "https://body.example/");
        assert_eq!(url(&doc.headers[0].paragraphs), "https://one.example/");
        assert_eq!(url(&doc.headers[1].paragraphs), "https://two.example/");
        assert_eq!(url(&doc.footnotes[0].paragraphs), "https://note.example/");
        assert_eq!(url(&doc.comments[0].paragraphs), "https://comment.example/");
    }

    /// End-to-end proof that `apply_style_numbering` is wired into `DocxParser::parse`:
    /// a real archive through `parse_document`, not the extracted helper called directly
    /// against a hand-built `Document` (GH#1663).
    #[test]
    fn a_body_paragraph_inherits_list_numbering_from_its_style_through_parse_document() {
        let body = format!("{}{}", list_styled_paragraph("First"), list_styled_paragraph("Second"));
        let doc = parse_bytes(&docx_with_list_style(&body, &[]));
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(doc.paragraphs[0].numbering_id, Some(1));
        assert_eq!(doc.paragraphs[0].numbering_level, Some(0));
        let md = doc.to_markdown(true);
        assert_eq!(md, "- First\n- Second", "markdown: {md:?}");
    }

    /// The numbering reference is found through `basedOn`: `ListBulletChild` carries no
    /// `w:numPr` of its own and inherits it from `ListBullet` (GH#1663).
    #[test]
    fn a_paragraph_inherits_list_numbering_from_a_style_two_levels_up() {
        let body = r#"<w:p><w:pPr><w:pStyle w:val="ListBulletChild"/></w:pPr><w:r><w:t>Nested</w:t></w:r></w:p>"#;
        let doc = parse_bytes(&docx_with_list_style(body, &[]));
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].numbering_id, Some(1));
        assert_eq!(doc.paragraphs[0].numbering_level, Some(0));
        assert_eq!(doc.to_markdown(true), "- Nested");
    }

    #[test]
    fn a_table_cell_paragraph_inherits_list_numbering_from_its_style() {
        let body = format!(
            "<w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>",
            list_styled_paragraph("In a cell")
        );
        let doc = parse_bytes(&docx_with_list_style(&body, &[]));
        let cell = &doc.tables[0].rows[0].cells[0];
        assert_eq!(cell.paragraphs[0].numbering_id, Some(1));
        assert_eq!(cell.paragraphs[0].numbering_level, Some(0));
    }

    #[test]
    fn a_header_paragraph_inherits_list_numbering_from_its_style() {
        let header = format!(
            r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{}</w:hdr>"#,
            list_styled_paragraph("In a header")
        );
        let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#;
        let sect = r#"<w:sectPr xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:headerReference w:type="default" r:id="rId1"/></w:sectPr>"#;
        let doc = parse_bytes(&docx_with_list_style(
            sect,
            &[("word/header1.xml", &header), ("word/_rels/document.xml.rels", rels)],
        ));
        assert_eq!(doc.headers.len(), 1, "header part was picked up");
        assert_eq!(doc.headers[0].paragraphs[0].numbering_id, Some(1));
    }

    /// Texts of the active headers, in emitted order, for a body of sections closed by `sects`
    /// (every one but the last by a paragraph-level `w:sectPr`; `mark` goes in the paragraph's
    /// `w:pPr` before it) over the header parts `header1..` with the given texts.
    fn active_header_texts(sects: &[(&str, &str)], headers: &[&str], settings: Option<&str>) -> Vec<String> {
        active_header_texts_after("", sects, headers, settings)
    }

    /// Like [`active_header_texts`], with `lead` body content ahead of the sections.
    fn active_header_texts_after(
        lead: &str,
        sects: &[(&str, &str)],
        headers: &[&str],
        settings: Option<&str>,
    ) -> Vec<String> {
        sectioned_document(lead, sects, headers, settings)
            .active_headers_footers()
            .0
            .iter()
            .map(|header| header.paragraphs[0].runs_to_markdown())
            .collect()
    }

    /// The document [`active_header_texts_after`] reads its headers from.
    fn sectioned_document(lead: &str, sects: &[(&str, &str)], headers: &[&str], settings: Option<&str>) -> Document {
        const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let wml = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let mut body = String::from(lead);
        for (i, (mark, inner)) in sects.iter().enumerate() {
            let sect = format!(r#"<w:sectPr xmlns:r="{REL}">{inner}</w:sectPr>"#);
            if i + 1 == sects.len() {
                body.push_str(&sect);
            } else {
                body.push_str(&format!("<w:p><w:pPr>{mark}{sect}</w:pPr></w:p>"));
            }
        }
        let mut rels =
            String::from(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#);
        let mut parts: Vec<(String, String)> = Vec::new();
        for (i, text) in headers.iter().enumerate() {
            let n = i + 1;
            rels.push_str(&format!(
                r#"<Relationship Id="rId{n}" Type="{REL}/header" Target="header{n}.xml"/>"#
            ));
            parts.push((
                format!("word/header{n}.xml"),
                format!(r#"<w:hdr xmlns:w="{wml}"><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:hdr>"#),
            ));
        }
        rels.push_str("</Relationships>");
        parts.push(("word/_rels/document.xml.rels".into(), rels));
        if let Some(settings) = settings {
            parts.push(("word/settings.xml".into(), settings.into()));
        }
        let extra: Vec<(&str, &str)> = parts.iter().map(|(n, c)| (n.as_str(), c.as_str())).collect();
        parse_bytes(&docx_with_list_style(&body, &extra))
    }

    const HDR_DEFAULT_1: &str = r#"<w:headerReference w:type="default" r:id="rId1"/>"#;

    #[test]
    fn should_list_each_of_many_section_header_references_once_in_first_seen_order() {
        let sections: Vec<crate::extraction::docx::section::SectionProperties> = (0..200_000)
            .map(|index| crate::extraction::docx::section::SectionProperties {
                header_refs: vec![(HeaderFooterType::Default, format!("rId{index}"))],
                ..Default::default()
            })
            .collect();

        let (headers, footers) = active_reference_ids(&sections, false);

        assert_eq!(headers.len(), 200_000);
        assert_eq!(headers[0].0, "rId0");
        assert_eq!(headers[199_999].0, "rId199999");
        assert!(footers.is_empty());
    }

    #[test]
    fn each_header_part_carries_the_type_of_the_section_reference_that_shows_it() {
        let refs = r#"<w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="first" r:id="rId2"/><w:headerReference w:type="even" r:id="rId3"/><w:titlePg/>"#;
        let settings = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders/></w:settings>"#;
        let doc = sectioned_document("", &[("", refs)], &["Default", "First", "Even"], Some(settings));
        let types: Vec<(String, HeaderFooterType)> = doc
            .active_headers_footers()
            .0
            .iter()
            .map(|header| (header.paragraphs[0].runs_to_markdown(), header.header_type))
            .collect();
        assert_eq!(
            types,
            [
                ("First".to_string(), HeaderFooterType::First),
                ("Default".to_string(), HeaderFooterType::Default),
                ("Even".to_string(), HeaderFooterType::Even),
            ]
        );
    }

    #[test]
    fn a_second_title_pg_section_adds_no_duplicate_of_the_parts_it_inherits() {
        let first = r#"<w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="first" r:id="rId2"/><w:titlePg/>"#;
        let active = active_header_texts(&[("", first), ("", "<w:titlePg/>")], &["Default", "First"], None);
        assert_eq!(active, ["First", "Default"]);
    }

    #[test]
    fn a_tracked_deleted_section_break_leaves_its_references_to_the_following_section() {
        let deleted = r#"<w:rPr><w:del w:id="1" w:author="A"/></w:rPr>"#;
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let kept = active_header_texts(&[("", HDR_DEFAULT_1), ("", second), ("", "")], &["A", "B"], None);
        assert_eq!(kept, ["A", "B"], "control: a live break activates its own header");
        let removed = active_header_texts(&[("", HDR_DEFAULT_1), (deleted, second), ("", "")], &["A", "B"], None);
        assert_eq!(removed, ["A"]);
        let start_form = r#"<w:rPr><w:del w:id="1" w:author="A"></w:del></w:rPr>"#;
        let removed = active_header_texts(
            &[("", HDR_DEFAULT_1), (start_form, second), ("", "")],
            &["A", "B"],
            None,
        );
        assert_eq!(removed, ["A"]);
    }

    #[test]
    fn a_deletion_recorded_in_a_mark_property_change_does_not_remove_the_section_break() {
        let historical = r#"<w:rPr><w:rPrChange w:id="2" w:author="A"><w:rPr><w:del w:id="1" w:author="A"/></w:rPr></w:rPrChange></w:rPr>"#;
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let active = active_header_texts(
            &[("", HDR_DEFAULT_1), (historical, second), ("", "")],
            &["A", "B"],
            None,
        );
        assert_eq!(active, ["A", "B"]);
    }

    #[test]
    fn a_moved_away_section_break_leaves_its_references_to_the_following_section() {
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let moved_away = r#"<w:rPr><w:moveFrom w:id="1" w:author="A"/></w:rPr>"#;
        let removed = active_header_texts(
            &[("", HDR_DEFAULT_1), (moved_away, second), ("", "")],
            &["A", "B"],
            None,
        );
        assert_eq!(removed, ["A"]);
        let start_form = r#"<w:rPr><w:moveFrom w:id="1" w:author="A"></w:moveFrom></w:rPr>"#;
        let removed = active_header_texts(
            &[("", HDR_DEFAULT_1), (start_form, second), ("", "")],
            &["A", "B"],
            None,
        );
        assert_eq!(removed, ["A"]);
    }

    #[test]
    fn a_moved_in_section_break_keeps_its_references() {
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let moved_in = r#"<w:rPr><w:moveTo w:id="1" w:author="A"/></w:rPr>"#;
        let active = active_header_texts(&[("", HDR_DEFAULT_1), (moved_in, second), ("", "")], &["A", "B"], None);
        assert_eq!(active, ["A", "B"]);
    }

    #[test]
    fn a_move_recorded_in_a_mark_property_change_does_not_remove_the_section_break() {
        let historical = r#"<w:rPr><w:rPrChange w:id="2" w:author="A"><w:rPr><w:moveFrom w:id="1" w:author="A"/></w:rPr></w:rPrChange></w:rPr>"#;
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let active = active_header_texts(
            &[("", HDR_DEFAULT_1), (historical, second), ("", "")],
            &["A", "B"],
            None,
        );
        assert_eq!(active, ["A", "B"]);
    }

    #[test]
    fn a_deleted_paragraph_mark_without_a_section_break_leaves_the_final_section_alone() {
        let lead = r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="A"/></w:rPr></w:pPr></w:p><w:p/>"#;
        let active = active_header_texts_after(lead, &[("", HDR_DEFAULT_1)], &["A"], None);
        assert_eq!(active, ["A"]);
    }

    #[test]
    fn a_deleted_paragraph_mark_does_not_carry_into_the_next_paragraphs_section_break() {
        let lead = r#"<w:p><w:pPr><w:rPr><w:del w:id="1" w:author="A"/></w:rPr></w:pPr></w:p>"#;
        let second = r#"<w:headerReference w:type="default" r:id="rId2"/>"#;
        let active = active_header_texts_after(lead, &[("", HDR_DEFAULT_1), ("", second), ("", "")], &["A", "B"], None);
        assert_eq!(active, ["A", "B"]);
    }

    #[test]
    fn a_reference_with_an_unknown_type_does_not_displace_the_default_reference() {
        let sect =
            r#"<w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="bogus" r:id="rId2"/>"#;
        assert_eq!(
            active_header_texts(&[("", sect)], &["Default", "Bogus"], None),
            ["Default"]
        );
    }

    #[test]
    fn a_footnote_paragraph_inherits_list_numbering_from_its_style() {
        // ids -1/0/1 are reserved separators; 2 is the first real footnote id.
        let footnotes = format!(
            r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:footnote w:id="2">{}</w:footnote></w:footnotes>"#,
            list_styled_paragraph("In a footnote")
        );
        let doc = parse_bytes(&docx_with_list_style("", &[("word/footnotes.xml", &footnotes)]));
        assert_eq!(doc.footnotes.len(), 1);
        assert_eq!(doc.footnotes[0].paragraphs[0].numbering_id, Some(1));
    }

    #[test]
    fn a_comment_paragraph_inherits_list_numbering_from_its_style() {
        let comments = format!(
            r#"<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:comment w:id="0" w:author="A">{}</w:comment></w:comments>"#,
            list_styled_paragraph("In a comment")
        );
        let doc = parse_bytes(&docx_with_list_style("", &[("word/comments.xml", &comments)]));
        assert_eq!(doc.comments.len(), 1);
        assert_eq!(doc.comments[0].paragraphs[0].numbering_id, Some(1));
    }

    #[test]
    fn test_bullet_list_extraction() {
        let xml = wrap_body(
            r#"<w:p>
                <w:pPr>
                    <w:numId w:val="1"/>
                    <w:ilvl w:val="0"/>
                </w:pPr>
                <w:r><w:t>Bullet item</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(doc.paragraphs[0].to_text(), "Bullet item");
        assert!(doc.paragraphs[0].numbering_id.is_some());
    }

    #[test]
    fn test_heading_style() {
        let xml = wrap_body(
            r#"<w:p>
                <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
                <w:r><w:t>My Heading</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs[0].style.as_deref(), Some("Heading1"));
        let md = doc.to_markdown(true);
        assert!(md.contains("# My Heading"), "Markdown: {}", md);
    }

    #[test]
    fn test_heading2_style() {
        let xml = wrap_body(
            r#"<w:p>
                <w:pPr><w:pStyle w:val="Heading2"/></w:pPr>
                <w:r><w:t>Sub Heading</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let md = doc.to_markdown(true);
        assert!(md.contains("## Sub Heading"), "Markdown: {}", md);
    }

    #[test]
    fn test_title_style() {
        let xml = wrap_body(
            r#"<w:p>
                <w:pPr><w:pStyle w:val="Title"/></w:pPr>
                <w:r><w:t>Document Title</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let md = doc.to_markdown(true);
        assert!(md.contains("Document Title"), "Markdown: {}", md);
    }

    #[test]
    fn test_inline_drawing_with_alt_text() {
        let xml = wrap_body(
            r#"<w:p><w:r>
                <w:drawing>
                    <wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
                        <wp:extent cx="914400" cy="914400"/>
                        <wp:docPr id="1" name="Picture 1" descr="A logo image"/>
                        <a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
                            <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                                <pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
                                    <pic:blipFill>
                                        <a:blip r:embed="rId5"/>
                                    </pic:blipFill>
                                </pic:pic>
                            </a:graphicData>
                        </a:graphic>
                    </wp:inline>
                </w:drawing>
            </w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.drawings.len(), 1);
        let drawing = &doc.drawings[0];
        assert_eq!(
            drawing.doc_properties.as_ref().and_then(|dp| dp.description.as_deref()),
            Some("A logo image")
        );
        assert_eq!(drawing.image_ref.as_deref(), Some("rId5"));

        let md = doc.to_markdown(true);
        assert!(md.contains("![A logo image]"), "Markdown: {}", md);
    }

    #[test]
    fn test_drawing_dimensions() {
        let xml = wrap_body(
            r#"<w:p><w:r>
                <w:drawing>
                    <wp:inline xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing">
                        <wp:extent cx="1828800" cy="914400"/>
                        <wp:docPr id="1" name="Pic"/>
                    </wp:inline>
                </w:drawing>
            </w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);
        let extent = doc.drawings[0].extent.as_ref().unwrap();
        assert_eq!(extent.cx, 1828800);
        assert_eq!(extent.cy, 914400);
    }

    #[test]
    fn test_section_properties_parsed() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Content</w:t></w:r></w:p>
            <w:sectPr>
                <w:pgSz w:w="12240" w:h="15840"/>
                <w:pgMar w:top="1440" w:right="1800" w:bottom="1440" w:left="1800"/>
            </w:sectPr>"#,
        );
        let doc = parse_xml(&xml);
        assert!(!doc.sections.is_empty(), "Should have sections");
        let sect = &doc.sections[0];
        assert_eq!(sect.page_width_twips, Some(12240));
        assert_eq!(sect.page_height_twips, Some(15840));
        assert_eq!(sect.margins.top, Some(1440));
        assert_eq!(sect.margins.left, Some(1800));
    }

    #[test]
    fn test_footnote_reference_marker() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:t>Main text</w:t></w:r>
                <w:r><w:footnoteReference w:id="2"/></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(
            text.contains("[^1]"),
            "the marker carries the note's number, not its source id 2: {}",
            text
        );
    }

    #[test]
    fn test_footnote_separator_ids_filtered() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:footnoteReference w:id="0"/></w:r>
                <w:r><w:footnoteReference w:id="1"/></w:r>
                <w:r><w:t>text</w:t></w:r>
                <w:r><w:footnoteReference w:id="2"/></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(!text.contains("[^0]"), "Separator id 0 should be filtered");
        assert!(text.contains("[^1]"), "Word's first footnote is id 1: {}", text);
        assert!(text.contains("[^2]"), "Real footnote 2 should be present");
    }

    /// LibreOffice writes the quotes as `&quot;`, and a link to a part of a page as such a field.
    #[test]
    fn a_hyperlink_field_keeps_its_whole_target() {
        for (instruction, target) in [
            (
                r#" HYPERLINK &quot;https://example.com/page&quot; \l &quot;part&quot;"#,
                "https://example.com/page#part",
            ),
            (
                r#"HYPERLINK "https://example.com/?a=1&amp;b=2&#38;c=3""#,
                "https://example.com/?a=1&b=2&c=3",
            ),
            (r#"HYPERLINK \l "_Toc1""#, "#_Toc1"),
        ] {
            let doc = parse_xml(&wrap_body(&format!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText>{instruction}</w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>link</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:t> after</w:t></w:r></w:p>"#
            )));
            let runs: Vec<_> = doc.paragraphs[0]
                .runs
                .iter()
                .filter(|run| !run.text.is_empty())
                .map(|run| (run.text.as_str(), run.hyperlink_url.as_deref()))
                .collect();
            assert_eq!(runs, [("link", Some(target)), (" after", None)], "{instruction}");
        }
    }

    #[test]
    fn test_field_instruction_skipped_result_kept() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:t>Before </w:t></w:r>
                <w:r><w:fldChar w:fldCharType="begin"/></w:r>
                <w:r><w:instrText> SEQ Figure \* ARABIC </w:instrText></w:r>
                <w:r><w:fldChar w:fldCharType="separate"/></w:r>
                <w:r><w:t>2</w:t></w:r>
                <w:r><w:fldChar w:fldCharType="end"/></w:r>
                <w:r><w:t> After</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(text.contains("Before"), "Text: {}", text);
        assert!(text.contains("After"), "Text: {}", text);
        assert!(text.contains("2"), "Field result '2' should be kept: {}", text);
        assert!(!text.contains("SEQ"), "Field instruction should be skipped: {}", text);
    }

    #[test]
    fn test_page_field_result_kept() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:t>Page </w:t></w:r>
                <w:r><w:fldChar w:fldCharType="begin"/></w:r>
                <w:r><w:instrText> PAGE </w:instrText></w:r>
                <w:r><w:fldChar w:fldCharType="separate"/></w:r>
                <w:r><w:t>1</w:t></w:r>
                <w:r><w:fldChar w:fldCharType="end"/></w:r>
                <w:r><w:t> of 5</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert_eq!(text.trim(), "Page 1 of 5", "Text: '{}'", text);
    }

    #[test]
    fn test_text_after_field_resumes() {
        let xml = wrap_body(
            r#"<w:p>
                <w:r><w:fldChar w:fldCharType="begin"/></w:r>
                <w:r><w:instrText> NUMPAGES </w:instrText></w:r>
                <w:r><w:fldChar w:fldCharType="separate"/></w:r>
                <w:r><w:t>10</w:t></w:r>
                <w:r><w:fldChar w:fldCharType="end"/></w:r>
                <w:r><w:t>Normal text</w:t></w:r>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(text.contains("Normal text"), "Text: {}", text);
        assert!(text.contains("10"), "Field result should be kept: {}", text);
    }

    #[test]
    fn test_math_text_extracted() {
        let xml = wrap_body(
            r#"<w:p>
                <m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
                    <m:r>
                        <m:t>E=mc</m:t>
                    </m:r>
                    <m:sSup>
                        <m:e><m:r><m:t></m:t></m:r></m:e>
                        <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                    </m:sSup>
                </m:oMath>
            </w:p>"#,
        );
        let doc = parse_xml(&xml);
        let text = doc.paragraphs[0].to_text();
        assert!(text.contains("E=mc"), "Math text should contain E=mc: {}", text);
        assert!(text.contains("^{2}"), "Math text should contain ^{{2}}: {}", text);
        let md = doc.paragraphs[0].runs_to_markdown();
        assert!(md.starts_with('$'), "Inline math should start with $: {}", md);
        assert!(md.ends_with('$'), "Inline math should end with $: {}", md);
    }

    #[test]
    fn test_element_ordering_preserved() {
        let xml = wrap_body(
            r#"<w:p><w:r><w:t>Para 1</w:t></w:r></w:p>
            <w:tbl>
                <w:tr><w:tc><w:p><w:r><w:t>Cell</w:t></w:r></w:p></w:tc></w:tr>
                <w:tr><w:tc><w:p><w:r><w:t>Data</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>
            <w:p><w:r><w:t>Para 2</w:t></w:r></w:p>"#,
        );
        let doc = parse_xml(&xml);
        assert_eq!(doc.elements.len(), 3);
        assert!(matches!(doc.elements[0], DocumentElement::Paragraph(0)));
        assert!(matches!(doc.elements[1], DocumentElement::Table(0)));
        assert!(matches!(doc.elements[2], DocumentElement::Paragraph(1)));

        let md = doc.to_markdown(true);
        let para1_pos = md.find("Para 1").unwrap();
        let cell_pos = md.find("Cell").unwrap();
        let para2_pos = md.find("Para 2").unwrap();
        assert!(para1_pos < cell_pos, "Para 1 before table");
        assert!(cell_pos < para2_pos, "Table before Para 2");
    }

    #[test]
    fn test_empty_document() {
        let xml = wrap_body("");
        let doc = parse_xml(&xml);
        assert!(doc.paragraphs.is_empty());
        assert!(doc.tables.is_empty());
        let md = doc.to_markdown(true);
        assert!(md.trim().is_empty(), "Empty doc markdown: '{}'", md);
    }

    #[test]
    fn test_paragraph_with_only_whitespace() {
        let xml = wrap_body(r#"<w:p><w:r><w:t>   </w:t></w:r></w:p>"#);
        let doc = parse_xml(&xml);
        assert_eq!(doc.paragraphs[0].to_text(), "   ");
    }

    #[test]
    fn test_extract_lorem_ipsum_docx() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/docx/lorem_ipsum.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty(), "Should extract text from lorem ipsum");
            assert!(
                text.contains("Lorem"),
                "Should contain 'Lorem': {}",
                &text[..100.min(text.len())]
            );
        }
    }

    #[test]
    fn test_extract_word_tables_docx() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/docx/word_tables.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty(), "Should extract text from word tables");
        }
    }

    #[test]
    fn test_extract_unit_test_lists_docx() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/docx/unit_test_lists.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty(), "Should extract text from list document");
        }
    }

    #[test]
    fn test_extract_python_docx_test_file() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/vendored/python-docx/test.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty(), "Should extract text from python-docx test.docx");
        }
    }

    #[test]
    fn test_extract_python_docx_having_images() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/vendored/python-docx/having-images.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            let _ = text;
        }
    }

    #[test]
    fn test_extract_word_sample_no_field_leaks() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/docx/word_sample.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty());
        }
    }

    /// Regression: adjacent bold runs in textbox.docx must not produce `****`.
    #[test]
    fn test_textbox_no_spurious_bold_markers() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/docx/textbox.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let mut budget = SecurityBudget::with_defaults();
            let doc = super::parse_document(&bytes, &mut budget, &default_limits()).unwrap();
            let md = doc.to_markdown(true);
            assert!(
                !md.contains("****"),
                "Markdown output should not contain spurious '****' sequences. Got:\n{}",
                md
            );
        }
    }

    #[test]
    fn test_extract_unit_test_formatting_no_headers() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/docx/unit_test_formatting.docx");
        if let Ok(bytes) = std::fs::read(&path) {
            let text = super::super::extract_text(&bytes).unwrap();
            assert!(!text.is_empty());
        }
    }

    #[test]
    fn test_to_markdown_inject_placeholders_true() {
        use crate::extraction::docx::drawing::{DocProperties, Drawing, DrawingType};

        let mut doc = Document::new();

        let mut para = Paragraph::new();
        para.add_run(Run::new("Hello world".to_string()));
        let p_idx = doc.paragraphs.len();
        doc.paragraphs.push(para);
        doc.elements.push(DocumentElement::Paragraph(p_idx));

        let drawing = Drawing {
            drawing_type: DrawingType::Inline,
            extent: None,
            doc_properties: Some(DocProperties {
                id: Some("1".to_string()),
                name: Some("Pic".to_string()),
                description: Some("alt text".to_string()),
            }),
            image_ref: Some("rId1".to_string()),
            text_box_content: None,
        };
        let d_idx = doc.drawings.len();
        doc.drawings.push(drawing);
        doc.elements.push(DocumentElement::Drawing(d_idx));

        let md = doc.to_markdown(true);
        assert!(
            md.contains("![alt text](image)"),
            "Expected image placeholder, got: {md}"
        );
        assert!(md.contains("Hello world"));
    }

    #[test]
    fn test_to_markdown_inject_placeholders_false() {
        use crate::extraction::docx::drawing::{DocProperties, Drawing, DrawingType};

        let mut doc = Document::new();

        let mut para = Paragraph::new();
        para.add_run(Run::new("Hello world".to_string()));
        let p_idx = doc.paragraphs.len();
        doc.paragraphs.push(para);
        doc.elements.push(DocumentElement::Paragraph(p_idx));

        let drawing = Drawing {
            drawing_type: DrawingType::Inline,
            extent: None,
            doc_properties: Some(DocProperties {
                id: Some("1".to_string()),
                name: Some("Pic".to_string()),
                description: Some("alt text".to_string()),
            }),
            image_ref: Some("rId1".to_string()),
            text_box_content: None,
        };
        let d_idx = doc.drawings.len();
        doc.drawings.push(drawing);
        doc.elements.push(DocumentElement::Drawing(d_idx));

        let md = doc.to_markdown(false);
        assert!(!md.contains("!["), "Should NOT contain image placeholder, got: {md}");
        assert!(md.contains("Hello world"), "Text content must be preserved");
    }

    /// `w:ilvl` is a bare `.parse::<i64>()` of an attacker-controlled attribute, and the
    /// value reaches `"  ".repeat(level as usize)`. `-1 as usize` is `usize::MAX`, so the
    /// repeat's internal `len().checked_mul(n)` panics with "capacity overflow"; a large
    /// positive value asks for an allocation big enough to abort the process outright.
    /// These pin the clamp directly, because the end-to-end DOCX tests cannot: a list
    /// starting at a non-zero level renders flat today, so every level above 0 produces
    /// identical markdown there regardless of the cap.
    #[test]
    fn clamp_numbering_level_floors_a_negative_level_at_zero() {
        assert_eq!(clamp_numbering_level(-1), 0);
        assert_eq!(clamp_numbering_level(i64::MIN), 0);
    }

    #[test]
    fn clamp_numbering_level_caps_an_oversized_level_at_the_nesting_ceiling() {
        assert_eq!(clamp_numbering_level(10_000_000_000), MAX_LIST_NESTING_LEVEL);
        assert_eq!(clamp_numbering_level(i64::MAX), MAX_LIST_NESTING_LEVEL);
    }

    #[test]
    fn clamp_numbering_level_leaves_every_level_word_itself_permits_untouched() {
        for level in 0..=MAX_LIST_NESTING_LEVEL {
            assert_eq!(
                clamp_numbering_level(level),
                level,
                "level {level} is within Word's own range"
            );
        }
    }

    fn cell_math_run(latex: &str, display: bool) -> Run {
        Run {
            math_latex: Some((latex.to_string(), display)),
            ..Default::default()
        }
    }

    fn paragraph_of(runs: Vec<Run>) -> Paragraph {
        let mut paragraph = Paragraph::new();
        for run in runs {
            paragraph.add_run(run);
        }
        paragraph
    }

    #[test]
    fn should_place_table_cell_math_ranges_on_the_stored_cell_text() {
        let bold = Run {
            text: "Area".to_string(),
            bold: true,
            ..Default::default()
        };
        // Each cell's paragraphs and the equations it must locate, as `(span, display)`.
        type Case = (Vec<Paragraph>, &'static [(&'static str, bool)]);
        let cells: Vec<Case> = vec![
            (
                vec![paragraph_of(vec![
                    Run::new("\u{E9}t\u{E9} ".into()),
                    cell_math_run("x", false),
                ])],
                &[("$x$", false)],
            ),
            (
                vec![
                    paragraph_of(vec![Run::new("\u{E9}t\u{E9}".into())]),
                    paragraph_of(vec![Run::new("see ".into()), cell_math_run("y", false)]),
                ],
                &[("$y$", false)],
            ),
            (
                vec![paragraph_of(vec![
                    Run::new("  ".into()),
                    cell_math_run("z", false),
                    Run::new(" ".into()),
                ])],
                &[("$z$", false)],
            ),
            (
                vec![paragraph_of(vec![
                    bold,
                    Run::new(" ".into()),
                    cell_math_run("A", false),
                ])],
                &[("$A$", false)],
            ),
            (
                vec![paragraph_of(vec![cell_math_run("x", false), cell_math_run("y", false)])],
                &[("$x$", false), ("$y$", false)],
            ),
            (
                vec![paragraph_of(vec![
                    cell_math_run("", false),
                    Run::new("k ".into()),
                    cell_math_run(" ", false),
                ])],
                &[("$ $", false)],
            ),
            (
                vec![paragraph_of(vec![cell_math_run("a \\\\ b", true)])],
                &[("$$a \\\\ b$$", true)],
            ),
        ];

        let mut table = Table::new();
        let mut row = TableRow::default();
        for (paragraphs, _) in &cells {
            row.cells.push(TableCell {
                paragraphs: paragraphs.clone(),
                ..Default::default()
            });
        }
        table.rows.push(row);

        let grid = table.to_markdown_cell_grid_with_annotations();
        let texts: Vec<Vec<String>> = grid
            .iter()
            .map(|row| row.iter().map(|(text, _, _)| text.clone()).collect())
            .collect();
        assert_eq!(texts, table.to_cell_grid(Paragraph::runs_to_markdown));
        for ((text, math, _), (_, expected)) in grid[0].iter().zip(&cells) {
            let spans: Vec<(&str, bool)> = math
                .iter()
                .map(|(range, display)| (&text[range.clone()], *display))
                .collect();
            assert_eq!(spans, *expected, "{text:?}");
        }
    }
}

#[cfg(test)]
#[path = "script_tests.rs"]
mod script_tests;
