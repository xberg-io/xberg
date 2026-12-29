//! DOCX drawing object parsing.
//!
//! This module handles extraction and parsing of drawing objects (`<w:drawing>`)
//! from DOCX documents. Drawing objects can be inline or anchored and may contain
//! images or shapes.

use super::hidden_text::{HiddenText, RunVisibility};
use super::parser::AlternateContent;
use super::symbol_fonts::{RunSymbolFonts, symbol_attributes, symbol_character};
use crate::security::{SecurityBudget, SecurityError};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// A drawing object extracted from `<w:drawing>`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Drawing {
    /// Whether the drawing is inline (in text flow) or anchored (floating).
    pub drawing_type: DrawingType,
    /// Physical dimensions in EMUs (English Metric Units).
    pub extent: Option<Extent>,
    /// Document properties such as ID, name, and alt-text description.
    pub doc_properties: Option<DocProperties>,
    /// Relationship ID (`r:embed`) referencing the image part in the DOCX package.
    pub image_ref: Option<String>,
    /// Text extracted from a text box hosted by this drawing (#81): either the
    /// DrawingML `wps:txbx/w:txbxContent` path, or the VML `v:textbox/w:txbxContent`
    /// fallback path parsed via [`parse_vml_pict`].
    pub text_box_content: Option<String>,
}

/// Whether the drawing is inline or anchored.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum DrawingType {
    /// Drawing is inline: placed within the text flow at its insertion point.
    #[default]
    Inline,
    /// Drawing is anchored: floats at a fixed position relative to the page or paragraph.
    Anchored(AnchorProperties),
}

/// Size in EMUs (English Metric Units, 1 inch = 914400 EMU).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Extent {
    /// Width in EMU.
    pub cx: i64,
    /// Height in EMU.
    pub cy: i64,
}

impl Extent {
    /// Convert width to inches.
    pub(crate) fn width_inches(&self) -> f64 {
        self.cx as f64 / super::EMUS_PER_INCH as f64
    }

    /// Convert height to inches.
    pub(crate) fn height_inches(&self) -> f64 {
        self.cy as f64 / super::EMUS_PER_INCH as f64
    }
}

/// Document properties from `<wp:docPr>`.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DocProperties {
    /// Unique numeric identifier for this drawing within the document.
    pub id: Option<String>,
    /// Human-readable name for this drawing object.
    pub name: Option<String>,
    /// Alt-text description for accessibility.
    pub description: Option<String>,
}

/// Properties for anchored drawings.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AnchorProperties {
    /// Whether the drawing is placed behind the document text.
    pub behind_doc: bool,
    /// Whether the drawing is laid out inside a table cell.
    pub layout_in_cell: bool,
    /// Z-order relative height used for stacking overlapping objects.
    pub relative_height: Option<i64>,
    /// Horizontal position specification.
    pub position_h: Option<Position>,
    /// Vertical position specification.
    pub position_v: Option<Position>,
    /// Text-wrapping mode around this drawing.
    pub wrap_type: WrapType,
}

/// Horizontal or vertical position.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Position {
    /// Reference object for this position: `"page"`, `"margin"`, `"column"`, `"paragraph"`, or `"character"`.
    pub relative_from: String,
    /// Offset from the reference object in EMUs.
    pub offset: Option<i64>,
}

/// Text wrapping type around an anchored drawing.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum WrapType {
    /// No text wrapping; drawing floats above or below text.
    #[default]
    None,
    /// Text wraps in a square around the drawing bounding box.
    Square,
    /// Text wraps tightly to the drawing outline.
    Tight,
    /// Text appears above and below but not to the sides.
    TopAndBottom,
    /// Text flows through the drawing's transparent areas.
    Through,
}

/// Parse a `positionH`/`positionV` element and apply its offset to the matching field on
/// the drawing's anchor, consuming through the element's own end tag.
fn apply_drawing_position(
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    drawing: &mut Drawing,
    e: &BytesStart,
    is_horizontal: bool,
) {
    let element_name = if is_horizontal { "positionH" } else { "positionV" };
    let default_relative_from = if is_horizontal { "page" } else { "paragraph" };
    let relative_from = get_attr(e, "relativeFrom").unwrap_or_else(|| default_relative_from.to_string());
    let offset = parse_position(reader, element_name);
    // `parse_position` reads through its own end tag without touching `budget`;
    // refund the caller's `enter()`.
    budget.leave();
    if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
        let position = Some(Position { relative_from, offset });
        if is_horizontal {
            anchor.position_h = position;
        } else {
            anchor.position_v = position;
        }
    }
}

/// Handle one `Event::Start` child element of `<w:drawing>`, mutating `drawing` and the
/// manual `depth` counter `parse_drawing` uses to find its own closing tag (see that
/// function's doc comment for why `depth` and `budget`'s document-wide accounting are
/// unrelated mechanisms).
fn handle_drawing_start_event(
    e: &BytesStart,
    drawing: &mut Drawing,
    depth: &mut i32,
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    hidden_text: Option<&HiddenText>,
    references: &mut super::parser::StoryReferences,
) -> Result<(), SecurityError> {
    let local = e.local_name();
    let local_name = local.as_ref();

    match local_name {
        "inline" => {
            drawing.drawing_type = DrawingType::Inline;
            *depth += 1;
        }
        "anchor" => {
            let anchor = AnchorProperties {
                behind_doc: get_attr_bool(e, "behindDoc"),
                layout_in_cell: get_attr_bool(e, "layoutInCell"),
                relative_height: get_attr_i64(e, "relativeHeight"),
                ..Default::default()
            };
            drawing.drawing_type = DrawingType::Anchored(anchor);
            *depth += 1;
        }
        "positionH" => apply_drawing_position(reader, budget, drawing, e, true),
        "positionV" => apply_drawing_position(reader, budget, drawing, e, false),
        "blip" => {
            if drawing.image_ref.is_none() {
                drawing.image_ref = get_attr(e, "embed").or_else(|| get_attr(e, "link"));
            }
            *depth += 1;
        }
        "txbxContent" => {
            // Consumes through its own `</w:txbxContent>` end tag, so it
            // must not also increment `depth` (#81). `collect_txbx_content_text`
            // now threads `budget` through and balances the `enter()` above
            // internally, so no manual `budget.leave()` is needed here. ~keep
            let text = collect_txbx_content_text(reader, budget, hidden_text, references)?;
            if !text.is_empty() {
                drawing.text_box_content = Some(text);
            }
        }
        "wrapSquare" | "wrapTight" | "wrapTopAndBottom" | "wrapThrough" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                match local_name {
                    "wrapSquare" => anchor.wrap_type = WrapType::Square,
                    "wrapTight" => anchor.wrap_type = WrapType::Tight,
                    "wrapTopAndBottom" => anchor.wrap_type = WrapType::TopAndBottom,
                    "wrapThrough" => anchor.wrap_type = WrapType::Through,
                    _ => {}
                }
            }
            *depth += 1;
        }
        _ => {
            *depth += 1;
        }
    }

    Ok(())
}

/// Apply one `Event::Empty` child element of `<w:drawing>` to `drawing`.
fn apply_drawing_empty_event(e: &BytesStart, drawing: &mut Drawing) {
    let local = e.local_name();
    let local_name = local.as_ref();

    match local_name {
        "extent" => {
            if let (Some(cx), Some(cy)) = (get_attr_i64(e, "cx"), get_attr_i64(e, "cy")) {
                drawing.extent = Some(Extent { cx, cy });
            }
        }
        "docPr" => {
            drawing.doc_properties = Some(DocProperties {
                id: get_attr(e, "id"),
                name: get_attr(e, "name"),
                description: get_attr(e, "descr"),
            });
        }
        "blip" if drawing.image_ref.is_none() => {
            drawing.image_ref = get_attr(e, "embed").or_else(|| get_attr(e, "link"));
        }
        "wrapNone" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                anchor.wrap_type = WrapType::None;
            }
        }
        "wrapSquare" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                anchor.wrap_type = WrapType::Square;
            }
        }
        "wrapTight" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                anchor.wrap_type = WrapType::Tight;
            }
        }
        "wrapTopAndBottom" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                anchor.wrap_type = WrapType::TopAndBottom;
            }
        }
        "wrapThrough" => {
            if let DrawingType::Anchored(ref mut anchor) = drawing.drawing_type {
                anchor.wrap_type = WrapType::Through;
            }
        }
        _ => {}
    }
}

/// Parse a drawing object starting after the `<w:drawing>` Start event.
///
/// This function reads events until it encounters the closing `</w:drawing>` tag,
/// parsing the drawing type (inline or anchored), extent, properties, and image references.
///
/// Threads `budget` through every event so nesting inside `w:drawing` is measured
/// against the caller's depth cap instead of passing through unaccounted (GH#384).
/// The local `depth` counter below is a separate, pre-existing mechanism: it tracks
/// same-named nesting so this function can find its *own* matching `</w:drawing>`
/// end tag, and is unrelated to `budget`'s document-wide depth accounting.
///
/// `hidden_text` is `Some` when hidden text is left out of a hosted text box (#3440). What a hosted
/// text box refers to is added to `references`.
pub(in crate::extraction::docx) fn parse_drawing(
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    hidden_text: Option<&HiddenText>,
    references: &mut super::parser::StoryReferences,
) -> Result<Drawing, SecurityError> {
    let mut drawing = Drawing {
        drawing_type: DrawingType::Inline,
        extent: None,
        doc_properties: None,
        image_ref: None,
        text_box_content: None,
    };

    let mut depth = 1;
    let mut buf = Vec::new();

    loop {
        budget.step()?;
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                budget.enter()?;
                handle_drawing_start_event(e, &mut drawing, &mut depth, reader, budget, hidden_text, references)?;
            }
            Ok(Event::Empty(ref e)) => {
                apply_drawing_empty_event(e, &mut drawing);
            }
            Ok(Event::End(e)) => {
                budget.leave();
                depth -= 1;
                if e.local_name().as_ref() == "drawing" && depth == 0 {
                    break;
                }
            }
            Ok(Event::Eof) => {
                break;
            }
            Err(_) => {
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(drawing)
}

/// Parse position offset from positionH or positionV element.
/// Consumes all events through the closing element_name end tag.
fn parse_position(reader: &mut Reader<&[u8]>, element_name: &str) -> Option<i64> {
    let mut buf = Vec::new();
    let mut result = None;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) if e.local_name().as_ref() == "posOffset" => {
                let mut text_buf = Vec::new();
                if let Ok(Event::Text(t)) = reader.read_event_into(&mut text_buf) {
                    let text = t.xml10_content();
                    result = text.parse::<i64>().ok();
                }
                let mut end_buf = Vec::new();
                let _ = reader.read_event_into(&mut end_buf);
            }
            Ok(Event::End(e)) if e.local_name().as_ref() == element_name => {
                return result;
            }
            Ok(Event::Eof) => {
                return result;
            }
            Err(_) => {
                return result;
            }
            _ => {}
        }
        buf.clear();
    }
}

/// Extract a string attribute by local name.
fn get_attr(e: &BytesStart, key: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|attr| attr.key.local_name().as_ref() == key)
        .and_then(|attr| {
            let raw = attr.value.as_ref();
            quick_xml::escape::unescape(raw).ok().map(|s| s.into_owned())
        })
}

/// Extract an i64 attribute by local name.
fn get_attr_i64(e: &BytesStart, key: &str) -> Option<i64> {
    get_attr(e, key).and_then(|s| s.parse().ok())
}

/// Extract a boolean attribute by local name (value "1" = true).
fn get_attr_bool(e: &BytesStart, key: &str) -> bool {
    get_attr(e, key).as_deref() == Some("1")
}

/// The character a run element adds to text box text, for either event form: `<w:cr/>` and
/// `<w:cr></w:cr>` mean the same. A `w:tab` under `w:pPr/w:tabs` defines a tab stop and adds
/// nothing.
fn txbx_run_char(local_name: &str, in_tab_stops: bool) -> Option<char> {
    match local_name {
        "tab" if !in_tab_stops => Some('\t'),
        "ptab" => Some('\t'),
        "br" | "cr" => Some('\n'),
        "noBreakHyphen" => Some('\u{2011}'),
        _ => None,
    }
}

/// An open `w:r` of a text box, and whether it is hidden text the parse leaves out.
#[derive(Debug, Default)]
struct TxbxRun {
    visibility: RunVisibility,
    symbol_fonts: RunSymbolFonts,
    hidden: bool,
}

/// The table rows and cells that are open in a text box. A tracked deletion of one is a mark in its
/// properties (`w:trPr/w:del` or `w:tcPr/w:cellDel`), which come before its content.
#[derive(Debug, Default)]
struct TxbxRowsAndCells {
    /// Whether each of them is deleted, innermost last.
    deleted: Vec<bool>,
    in_row_properties: bool,
    /// Inside `w:trPrChange` or `w:tcPrChange`, which hold the properties before a tracked change.
    in_property_change: bool,
}

impl TxbxRowsAndCells {
    fn any_deleted(&self) -> bool {
        self.deleted.contains(&true)
    }

    /// Track an opening (`paired`) or self-closing tag. Returns whether it is one of these tags.
    fn open(&mut self, local_name: &str, paired: bool) -> bool {
        match local_name {
            "tr" | "tc" if paired => self.deleted.push(false),
            "trPr" if paired => self.in_row_properties = true,
            "trPrChange" | "tcPrChange" if paired => self.in_property_change = true,
            // Outside of row properties `w:del` holds deleted content.
            "del" if !self.in_row_properties => return false,
            "del" | "cellDel" => {
                if !self.in_property_change
                    && let Some(is_deleted) = self.deleted.last_mut()
                {
                    *is_deleted = true;
                }
            }
            _ => return false,
        }
        true
    }

    fn close(&mut self, local_name: &str) -> bool {
        match local_name {
            "tr" | "tc" => {
                self.deleted.pop();
            }
            "trPrChange" | "tcPrChange" => self.in_property_change = false,
            // The old properties in a `w:trPrChange` are a `w:trPr` too.
            "trPr" => self.in_row_properties = self.in_property_change,
            "del" => return self.in_row_properties,
            _ => return false,
        }
        true
    }
}

/// What a text box reads but does not keep. As in the body loop, that is a `w:moveFrom`
/// source, a tracked deletion (`w:del`), a deleted table row or cell, the prompt of a content
/// control that shows its placeholder, and, when `hidden_text` is set, a run hidden with
/// `w:vanish` (#3440). A run's
/// `w:rPr` comes before its content, so the run is known to be hidden before any of its text
/// is read.
#[derive(Debug, Default)]
struct TxbxHiddenContent<'a> {
    move_from_depth: usize,
    deletion_depth: usize,
    rows_and_cells: TxbxRowsAndCells,
    placeholder: super::parser::PlaceholderState,
    hidden_text: Option<HiddenText<'a>>,
    /// Open runs, innermost last; a text box nested in a run opens its own.
    runs: Vec<TxbxRun>,
    /// `w:pStyle` of each open paragraph, innermost last.
    paragraph_styles: Vec<Option<String>>,
    paragraph_properties_depth: usize,
    /// Inside `w:pPrChange`, whose `w:pStyle` is the paragraph's style before a tracked change.
    paragraph_property_change_depth: usize,
    run_property_change_depth: usize,
}

impl<'a> TxbxHiddenContent<'a> {
    fn new(hidden_text: Option<&HiddenText<'a>>) -> Self {
        Self {
            hidden_text: hidden_text.copied(),
            ..Self::default()
        }
    }

    fn visible(&self) -> bool {
        self.move_from_depth == 0
            && !self.rows_and_cells.any_deleted()
            && !self.placeholder.active()
            && !self.runs.iter().any(|run| run.hidden)
    }

    fn reference_place(&self) -> super::parser::Place {
        let is_deleted = self.deletion_depth > 0 || self.rows_and_cells.any_deleted();
        super::parser::Place::new(is_deleted, self.visible())
    }

    /// Track an opening (`paired`) or self-closing tag, and return the tab or line break
    /// it stands for when it is neither a tracked tag nor inside hidden content.
    fn track(&mut self, local_name: &str, e: &BytesStart, paired: bool, in_tab_stops: bool) -> Option<char> {
        if self.rows_and_cells.open(local_name, paired) {
            return None;
        }
        match local_name {
            "showingPlcHdr" => self.placeholder.apply_showing_placeholder(e),
            "moveFrom" if paired => self.move_from_depth += 1,
            "del" if paired => {
                self.move_from_depth += 1;
                self.deletion_depth += 1;
            }
            "sdt" if paired => self.placeholder.open_sdt(),
            "sdtContent" if paired => self.placeholder.open_content(),
            "p" if paired => self.paragraph_styles.push(None),
            "pPr" if paired => self.paragraph_properties_depth += 1,
            "rPrChange" if paired => self.run_property_change_depth += 1,
            "pPrChange" if paired => self.paragraph_property_change_depth += 1,
            "pStyle" if self.paragraph_properties_depth > 0 && self.paragraph_property_change_depth == 0 => {
                if let Some(style) = self.paragraph_styles.last_mut() {
                    *style = super::parser::get_val_attr_string(e);
                }
            }
            "r" if paired => {
                self.runs.push(TxbxRun::default());
                self.refresh_innermost_run();
            }
            "rStyle" | "vanish" if self.paragraph_properties_depth == 0 && self.run_property_change_depth == 0 => {
                if let Some(run) = self.runs.last_mut() {
                    run.visibility.apply(e);
                    self.refresh_innermost_run();
                }
            }
            // DrawingML has an `a:cs` of its own.
            "rFonts" | "cs" | "rtl" | "lang"
                if e.name().as_ref().starts_with("w:")
                    && self.paragraph_properties_depth == 0
                    && self.run_property_change_depth == 0 =>
            {
                if let Some(run) = self.runs.last_mut() {
                    run.symbol_fonts.apply(e);
                }
            }
            "sym" if self.visible() => {
                let (font, code) = symbol_attributes(e);
                return Some(symbol_character(font.as_deref(), code.as_deref()).unwrap_or('\u{FFFD}'));
            }
            name if self.visible() => return txbx_run_char(name, in_tab_stops),
            _ => {}
        }
        None
    }

    /// Read `text` through the symbol fonts of the innermost run.
    fn decode<'t>(&self, text: impl Into<Cow<'t, str>>) -> Cow<'t, str> {
        let fonts = self.runs.last().map(|run| run.symbol_fonts).unwrap_or_default();
        fonts.decode(text)
    }

    fn close(&mut self, local_name: &str) {
        if self.rows_and_cells.close(local_name) {
            return;
        }
        match local_name {
            "moveFrom" => self.move_from_depth = self.move_from_depth.saturating_sub(1),
            "del" => {
                self.move_from_depth = self.move_from_depth.saturating_sub(1);
                self.deletion_depth = self.deletion_depth.saturating_sub(1);
            }
            "sdt" => self.placeholder.close_sdt(),
            "sdtContent" => self.placeholder.close_content(),
            "p" => {
                self.paragraph_styles.pop();
            }
            "pPr" => self.paragraph_properties_depth = self.paragraph_properties_depth.saturating_sub(1),
            "rPrChange" => self.run_property_change_depth = self.run_property_change_depth.saturating_sub(1),
            "pPrChange" => {
                self.paragraph_property_change_depth = self.paragraph_property_change_depth.saturating_sub(1)
            }
            "r" => {
                self.runs.pop();
            }
            _ => {}
        }
    }

    fn refresh_innermost_run(&mut self) {
        let Some(hidden_text) = self.hidden_text else {
            return;
        };
        let paragraph_style = self.paragraph_styles.last().and_then(Option::as_deref);
        if let Some(run) = self.runs.last_mut() {
            run.hidden = hidden_text.is_hidden(paragraph_style, &run.visibility);
        }
    }
}

/// Add the note or comment that a run element of a text box refers to, if it is such an element.
fn add_txbx_reference(
    references: &mut super::parser::StoryReferences,
    local_name: &str,
    e: &BytesStart,
    place: super::parser::Place,
) {
    use super::parser::NoteType;

    let note_type = match local_name {
        "footnoteReference" => Some(NoteType::Footnote),
        "endnoteReference" => Some(NoteType::Endnote),
        "commentReference" => None,
        _ => return,
    };
    let Some(id) = super::parser::reference_id(e) else {
        return;
    };
    match note_type {
        Some(note_type) => references.add_note(note_type, &id, place),
        None => references.add_comment(&id, place),
    }
}

/// Collect visible text from a `<w:txbxContent>` subtree (#81): the paragraphs of a
/// text box, reached either via the DrawingML `wps:txbx` path (from [`parse_drawing`])
/// or the VML `v:textbox` fallback path (from [`parse_vml_pict`]).
///
/// Called with the reader positioned right after the `<w:txbxContent>` start tag;
/// consumes events through the matching `</w:txbxContent>` end tag. Paragraphs are
/// joined with newlines; `w:tab`/`w:ptab` and `w:br`/`w:cr` become `\t` and `\n` within
/// a paragraph ([`txbx_run_char`]), matching how the main body loop renders inline breaks.
///
/// Of an `mc:AlternateContent`, the `mc:Fallback` is skipped when its `mc:Choice` added text.
///
/// Threads `budget` through every event so nesting and iteration count inside
/// `w:txbxContent` are measured against the caller's caps instead of passing through
/// unaccounted (GH#1395/#384). The caller already performed `budget.enter()` for the
/// opening `<w:txbxContent>` tag; this function balances that when it reaches its own
/// matching `</w:txbxContent>` (depth 0).
///
/// References to notes and comments add no text here. They go to `references`, so that what a text
/// box still refers to is kept.
fn collect_txbx_content_text(
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    hidden_text: Option<&HiddenText>,
    references: &mut super::parser::StoryReferences,
) -> Result<String, SecurityError> {
    let mut buf = Vec::new();
    let mut depth = 1u32;
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_text = false;
    let mut in_tab_stops = false;
    let mut hidden = TxbxHiddenContent::new(hidden_text);
    let mut alternate_content: Vec<AlternateContent> = Vec::new();
    // Counts the text and breaks read so far, hidden or not.
    let mut content_read: usize = 0;
    // Open elements of an `mc:Fallback` that is being skipped.
    let mut skip_depth: usize = 0;

    loop {
        budget.step()?;
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(_)) if skip_depth > 0 => {
                budget.enter()?;
                skip_depth += 1;
            }
            Ok(Event::End(_)) if skip_depth > 0 => {
                budget.leave();
                skip_depth -= 1;
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) if skip_depth > 0 => {}
            Ok(Event::Start(ref e)) => {
                budget.enter()?;
                match e.local_name().as_ref() {
                    "AlternateContent" => alternate_content.push(AlternateContent::default()),
                    "Choice" => {
                        if let Some(alternate) = alternate_content.last_mut() {
                            alternate.content_before_choice = content_read;
                        }
                    }
                    "Fallback"
                        if alternate_content
                            .last()
                            .is_some_and(|alternate| alternate.choice_contributed) =>
                    {
                        skip_depth = 1;
                    }
                    "txbxContent" => depth += 1,
                    "t" => in_text = true,
                    "tabs" => in_tab_stops = true,
                    name => {
                        add_txbx_reference(references, name, e, hidden.reference_place());
                        if let Some(c) = hidden.track(name, e, true, in_tab_stops) {
                            budget.account_text(c.len_utf8())?;
                            current.push(c);
                            content_read += 1;
                        }
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                add_txbx_reference(references, e.local_name().as_ref(), e, hidden.reference_place());
                if let Some(c) = hidden.track(e.local_name().as_ref(), e, false, in_tab_stops) {
                    budget.account_text(c.len_utf8())?;
                    current.push(c);
                    content_read += 1;
                }
            }
            Ok(Event::Text(e)) if in_text => {
                let text = hidden.decode(e.xml10_content());
                budget.check_entity(&text)?;
                budget.account_text(text.len())?;
                content_read += usize::from(!text.is_empty());
                if hidden.visible() {
                    current.push_str(&text);
                }
            }
            Ok(Event::GeneralRef(ref e)) if in_text => {
                let text = hidden.decode(crate::utils::xml_utils::resolve_general_ref(e));
                budget.account_text(text.len())?;
                content_read += usize::from(!text.is_empty());
                if hidden.visible() {
                    current.push_str(&text);
                }
            }
            Ok(Event::End(ref e)) => {
                budget.leave();
                match e.local_name().as_ref() {
                    "t" => in_text = false,
                    "tabs" => in_tab_stops = false,
                    "Choice" => {
                        if let Some(alternate) = alternate_content.last_mut() {
                            alternate.choice_contributed |= content_read > alternate.content_before_choice;
                        }
                    }
                    "AlternateContent" => {
                        alternate_content.pop();
                    }
                    "p" => {
                        hidden.close("p");
                        paragraphs.push(std::mem::take(&mut current));
                    }
                    "txbxContent" => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    name => hidden.close(name),
                }
            }
            _ => {}
        }
        buf.clear();
    }

    if !current.is_empty() {
        paragraphs.push(current);
    }

    Ok(paragraphs
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// Parse a `<v:textbox>` element (already open), looking for a nested
/// `<w:txbxContent>` (#81). Consumes events through the matching `</v:textbox>` end
/// tag regardless of whether a `w:txbxContent` was found.
///
/// Threads `budget` through every event so nesting and iteration count inside
/// `v:textbox` are measured against the caller's caps instead of passing through
/// unaccounted (GH#1395/#384). The caller already performed `budget.enter()` for the
/// opening `<v:textbox>` tag; this function balances that when it reaches its own
/// matching `</v:textbox>` (depth 0).
fn parse_vml_textbox(
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    hidden_text: Option<&HiddenText>,
    references: &mut super::parser::StoryReferences,
) -> Result<Option<String>, SecurityError> {
    let mut buf = Vec::new();
    let mut depth = 1u32;
    let mut text: Option<String> = None;

    loop {
        budget.step()?;
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                budget.enter()?;
                if e.local_name().as_ref() == "txbxContent" {
                    // `collect_txbx_content_text` consumes its own end tag and
                    // balances the `enter()` above internally, so no manual
                    // `budget.leave()` is needed here. ~keep
                    let collected = collect_txbx_content_text(reader, budget, hidden_text, references)?;
                    if !collected.is_empty() {
                        text = Some(collected);
                    }
                } else {
                    depth += 1;
                }
            }
            Ok(Event::End(_)) => {
                budget.leave();
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    Ok(text)
}

/// Parse a `<w:pict>` VML fallback wrapper, extracting text-box content from a
/// nested `<v:textbox><w:txbxContent>` if present (#81, #224).
///
/// Consumes events through the matching `</w:pict>` end tag regardless of whether a
/// text box was found, so the caller's own event loop never sees `w:pict`'s inner
/// `v:shape`/`w:p`/`w:r`/`w:t` events leak out as if they were ordinary body content.
/// Returns `Ok(None)` when no text box was found (nothing to attach to the document).
///
/// Threads `budget` through every event so nesting and iteration count inside
/// `w:pict` are measured against the caller's caps instead of passing through
/// unaccounted (a25335db0a left this delegate unthreaded, unlike every other
/// budget-aware delegate in this module; see GH#1395/#384). The caller already
/// performed `budget.enter()` for the opening `<w:pict>` tag; this function balances
/// that when it reaches its own matching `</w:pict>` (depth 0).
pub(in crate::extraction::docx) fn parse_vml_pict(
    reader: &mut Reader<&[u8]>,
    budget: &mut SecurityBudget,
    hidden_text: Option<&HiddenText>,
    references: &mut super::parser::StoryReferences,
) -> Result<Option<Drawing>, SecurityError> {
    let mut buf = Vec::new();
    let mut depth = 1u32;
    let mut text_box_content: Option<String> = None;

    loop {
        budget.step()?;
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                budget.enter()?;
                if e.local_name().as_ref() == "textbox" {
                    // `parse_vml_textbox` consumes its own end tag and balances
                    // the `enter()` above internally, so no manual
                    // `budget.leave()` is needed here. ~keep
                    text_box_content = parse_vml_textbox(reader, budget, hidden_text, references)?;
                } else {
                    depth += 1;
                }
            }
            Ok(Event::End(_)) => {
                budget.leave();
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    Ok(text_box_content.map(|text| Drawing {
        text_box_content: Some(text),
        ..Default::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Helper to parse drawing XML and return the Drawing object.
    fn parse_drawing_from_xml(xml: &[u8]) -> Drawing {
        let mut reader = Reader::from_reader(xml);
        let mut buf = Vec::new();

        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) if e.local_name().as_ref() == "drawing" => {
                    break;
                }
                Ok(Event::Eof) => {
                    return Drawing {
                        drawing_type: DrawingType::Inline,
                        extent: None,
                        doc_properties: None,
                        image_ref: None,
                        text_box_content: None,
                    };
                }
                Err(_) => {
                    return Drawing {
                        drawing_type: DrawingType::Inline,
                        extent: None,
                        doc_properties: None,
                        image_ref: None,
                        text_box_content: None,
                    };
                }
                _ => {}
            }
            buf.clear();
        }

        let mut budget = SecurityBudget::with_defaults();
        parse_drawing(
            &mut reader,
            &mut budget,
            None,
            &mut super::super::parser::StoryReferences::default(),
        )
        .expect("parse_drawing should not exceed the default budget")
    }

    fn alternate_content_text_box(choice: &str) -> Option<String> {
        let xml = format!(
            r#"<w:drawing><wps:txbx><w:txbxContent><w:p><w:r><mc:AlternateContent><mc:Choice Requires="x">{choice}</mc:Choice><mc:Fallback><w:t>fallback</w:t></mc:Fallback></mc:AlternateContent></w:r><w:r><w:t> after</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing>"#
        );
        parse_drawing_from_xml(xml.as_bytes()).text_box_content
    }

    #[test]
    fn a_text_box_skips_the_fallback_of_a_choice_with_text() {
        assert_eq!(
            alternate_content_text_box("<w:t>choice</w:t>").as_deref(),
            Some("choice after")
        );
    }

    #[test]
    fn a_text_box_reads_the_fallback_of_a_choice_without_text() {
        assert_eq!(
            alternate_content_text_box(r#"<w16se:symEx w16se:char="1F60A"/>"#).as_deref(),
            Some("fallback after")
        );
    }

    #[test]
    fn a_text_box_leaves_out_the_tabs_and_breaks_of_a_tracked_deletion() {
        let xml = r#"<w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>Kept</w:t></w:r><w:del w:id="1" w:author="A"><w:r><w:delText>gone</w:delText><w:tab/><w:br/></w:r></w:del><w:r><w:t>text</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing>"#;
        assert_eq!(
            parse_drawing_from_xml(xml.as_bytes()).text_box_content.as_deref(),
            Some("Kepttext")
        );
    }

    #[test]
    fn test_parse_inline_drawing() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:inline>
            <wp:extent cx="914400" cy="457200"/>
            <wp:docPr id="1" name="Picture 1" descr="A test image"/>
            <a:graphic>
              <a:graphicData>
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId5"/>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        assert_eq!(drawing.drawing_type, DrawingType::Inline);
        assert_eq!(drawing.extent, Some(Extent { cx: 914400, cy: 457200 }));
        assert_eq!(
            drawing.doc_properties,
            Some(DocProperties {
                id: Some("1".to_string()),
                name: Some("Picture 1".to_string()),
                description: Some("A test image".to_string()),
            })
        );
        assert_eq!(drawing.image_ref, Some("rId5".to_string()));
    }

    #[test]
    fn a_text_box_keeps_its_symbols_and_no_break_hyphens() {
        let xml = r#"<w:drawing><wps:txbx><w:txbxContent><w:p><w:r><w:t>co</w:t><w:noBreakHyphen/><w:t>op 5 </w:t></w:r><w:r><w:sym w:font="Symbol" w:char="F06D"/></w:r><w:r><w:t>g </w:t></w:r><w:r><w:rPr><w:rFonts w:ascii="Symbol" w:hAnsi="Symbol"/></w:rPr><w:t>m</w:t></w:r><w:r><w:t>m</w:t></w:r></w:p></w:txbxContent></wps:txbx></w:drawing>"#;
        assert_eq!(
            parse_drawing_from_xml(xml.as_bytes()).text_box_content.as_deref(),
            Some("co\u{2011}op 5 μg μm")
        );
    }

    #[test]
    fn test_parse_anchored_drawing() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:anchor behindDoc="0" layoutInCell="1" relativeHeight="251573248">
            <wp:positionH relativeFrom="page">
              <wp:posOffset>621792</wp:posOffset>
            </wp:positionH>
            <wp:positionV relativeFrom="paragraph">
              <wp:posOffset>274320</wp:posOffset>
            </wp:positionV>
            <wp:extent cx="209550" cy="209550"/>
            <wp:wrapSquare/>
            <wp:docPr id="2" name="Picture 2"/>
            <a:graphic>
              <a:graphicData>
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId6"/>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:anchor>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        match drawing.drawing_type {
            DrawingType::Anchored(anchor) => {
                assert!(!anchor.behind_doc);
                assert!(anchor.layout_in_cell);
                assert_eq!(anchor.relative_height, Some(251573248));
                assert_eq!(anchor.wrap_type, WrapType::Square);

                assert!(anchor.position_h.is_some());
                if let Some(pos_h) = anchor.position_h {
                    assert_eq!(pos_h.relative_from, "page");
                    assert_eq!(pos_h.offset, Some(621792));
                }

                assert!(anchor.position_v.is_some());
                if let Some(pos_v) = anchor.position_v {
                    assert_eq!(pos_v.relative_from, "paragraph");
                    assert_eq!(pos_v.offset, Some(274320));
                }
            }
            _ => panic!("Expected DrawingType::Anchored"),
        }

        assert_eq!(drawing.extent, Some(Extent { cx: 209550, cy: 209550 }));
        assert_eq!(drawing.image_ref, Some("rId6".to_string()));
    }

    #[test]
    fn test_parse_drawing_wrap_none() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:anchor behindDoc="0" layoutInCell="0" relativeHeight="0">
            <wp:wrapNone/>
            <wp:extent cx="100000" cy="100000"/>
            <wp:docPr id="3" name="Picture 3"/>
            <a:graphic>
              <a:graphicData>
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId7"/>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:anchor>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        match drawing.drawing_type {
            DrawingType::Anchored(anchor) => {
                assert_eq!(anchor.wrap_type, WrapType::None);
            }
            _ => panic!("Expected DrawingType::Anchored"),
        }
    }

    #[test]
    fn test_parse_drawing_wrap_top_and_bottom() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:anchor behindDoc="0" layoutInCell="0" relativeHeight="0">
            <wp:wrapTopAndBottom/>
            <wp:extent cx="100000" cy="100000"/>
            <wp:docPr id="4" name="Picture 4"/>
            <a:graphic>
              <a:graphicData>
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId8"/>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:anchor>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        match drawing.drawing_type {
            DrawingType::Anchored(anchor) => {
                assert_eq!(anchor.wrap_type, WrapType::TopAndBottom);
            }
            _ => panic!("Expected DrawingType::Anchored"),
        }
    }

    #[test]
    fn test_extent_conversion() {
        let extent = Extent { cx: 914400, cy: 914400 };

        assert_eq!(extent.width_inches(), 1.0);
        assert_eq!(extent.height_inches(), 1.0);

        let extent2 = Extent {
            cx: 1828800,
            cy: 914400,
        };

        assert_eq!(extent2.width_inches(), 2.0);
        assert_eq!(extent2.height_inches(), 1.0);
    }

    #[test]
    fn test_parse_drawing_no_image() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <wp:inline>
            <wp:extent cx="100000" cy="100000"/>
            <wp:docPr id="5" name="Shape 5"/>
            <a:graphic>
              <a:graphicData>
                <!-- No blip element, just a shape -->
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        assert_eq!(drawing.drawing_type, DrawingType::Inline);
        assert_eq!(drawing.extent, Some(Extent { cx: 100000, cy: 100000 }));
        assert_eq!(drawing.image_ref, None);
    }

    #[test]
    fn test_parse_drawing_empty_extent() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:inline>
            <wp:docPr id="6" name="Picture 6"/>
            <a:graphic>
              <a:graphicData>
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId9"/>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        assert_eq!(drawing.drawing_type, DrawingType::Inline);
        assert_eq!(drawing.extent, None);
        assert_eq!(drawing.image_ref, Some("rId9".to_string()));
    }

    /// Regression test for issue #590: <a:blip> with children (e.g. <a:extLst>) is parsed
    /// as Event::Start, not Event::Empty — the image reference must still be extracted.
    #[test]
    fn test_parse_blip_with_extlst_children() {
        let xml = br#"<w:drawing xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                        xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
                        xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                        xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <wp:inline distT="0" distB="0" distL="0" distR="0">
            <wp:extent cx="6480175" cy="9064625"/>
            <wp:docPr id="1" name="Picture 1"/>
            <a:graphic>
              <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                <pic:pic>
                  <pic:blipFill>
                    <a:blip r:embed="rId4" cstate="print">
                      <a:extLst>
                        <a:ext uri="{28A0092B-C50C-407E-A947-70E740481C1C}">
                          <a14:useLocalDpi val="0"/>
                        </a:ext>
                      </a:extLst>
                    </a:blip>
                  </pic:blipFill>
                </pic:pic>
              </a:graphicData>
            </a:graphic>
          </wp:inline>
        </w:drawing>"#;

        let drawing = parse_drawing_from_xml(xml);

        assert_eq!(drawing.drawing_type, DrawingType::Inline);
        assert_eq!(
            drawing.image_ref,
            Some("rId4".to_string()),
            "image_ref must be extracted even when <a:blip> has child elements"
        );
    }

    #[test]
    fn test_drawing_serialization() {
        let drawing = Drawing {
            drawing_type: DrawingType::Inline,
            extent: Some(Extent { cx: 914400, cy: 457200 }),
            doc_properties: Some(DocProperties {
                id: Some("1".to_string()),
                name: Some("Test".to_string()),
                description: Some("Test description".to_string()),
            }),
            image_ref: Some("rId5".to_string()),
            text_box_content: None,
        };

        let json = serde_json::to_string(&drawing).expect("Failed to serialize");

        let deserialized: Drawing = serde_json::from_str(&json).expect("Failed to deserialize");

        assert_eq!(drawing, deserialized);
    }
}
