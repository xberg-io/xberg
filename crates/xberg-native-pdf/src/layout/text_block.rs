//! Text block representation for layout analysis.
//!
//! This module defines structures for representing text elements in a PDF document
//! with their geometric and styling information.

use super::FontName;
use crate::extractors::text::ArtifactType;
use crate::geometry::{Point, Rect};
use crate::structure::McidScope;
use std::collections::HashMap;

/// A text span (complete string from a Tj/TJ operator).
///
/// This represents text as the PDF specification provides it - complete strings
/// from text showing operators, not individual characters. This is the correct
/// approach per PDF spec ISO 32000-1:2008.
///
/// Extracting complete strings instead of individual characters:
/// - Avoids overlapping character issues
/// - Preserves PDF's text positioning intent
/// - Matches industry best practices
/// - More robust for complex layouts
#[derive(Debug, Clone, serde::Serialize)]
pub struct TextSpan {
    /// The complete text string
    pub text: String,
    /// Bounding box of the entire span in PDF coordinates (points)
    pub bbox: Rect,
    /// Font name/family
    pub font_name: FontName,
    /// Font size in points
    pub font_size: f32,
    /// Font weight (normal or bold)
    pub font_weight: FontWeight,
    /// Font style: italic or normal
    pub is_italic: bool,
    /// Whether the font is monospaced (from PDF font descriptor FixedPitch flag)
    pub is_monospace: bool,
    /// Text color
    pub color: Color,
    /// Marked Content ID (for Tagged PDFs)
    pub mcid: Option<u32>,
    /// Content-stream scope of [`Self::mcid`] (ISO 32000-1:2008 §14.7.4.3).
    ///
    /// MCIDs are scoped to a single content stream — page, Form
    /// XObject, or Tiling Pattern — not to a page globally. When this
    /// span's `mcid` was emitted inside a Form XObject's content
    /// stream, `mcid_scope` is `Form(<form_ref>)`; inside a Tiling
    /// Pattern, `Pattern(<pattern_ref>)`; otherwise `Page(page_index)`
    /// for the page that owns the top-level content stream the span
    /// came from.
    ///
    /// The struct-tree `/ActualText` applier keys lookups by
    /// `(mcid_scope, mcid)` so two Form XObjects on the same page that
    /// each carry MCID 0 do not collide and overwrite each other's
    /// replacements.
    ///
    /// `None` for spans extracted before page-index attribution
    /// completes (e.g. mid-extraction internal spans) or for synthetic
    /// test fixtures.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub mcid_scope: Option<McidScope>,
    /// Extraction sequence number
    pub sequence: usize,
    /// If true, this span was created by splitting fused words
    pub split_boundary_before: bool,
    /// If true, this span was created by the TJ processor as a space
    pub offset_semantic: bool,
    /// Character spacing (Tc parameter)
    pub char_spacing: f32,
    /// Word spacing (Tw parameter)
    pub word_spacing: f32,
    /// Horizontal scaling (Tz parameter)
    pub horizontal_scaling: f32,
    /// Extraction leaves it false: Primary word-boundary mode creates its spans as the default mode does.
    pub primary_detected: bool,
    /// Artifact type classification for filtered content (PDF Spec Section 14.8.2.2)
    pub artifact_type: Option<ArtifactType>,
    /// Per-character advance widths in user-space points.
    /// When non-empty and matching text length, to_chars() uses these
    /// for accurate per-glyph bounding boxes instead of uniform division.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub char_widths: Vec<f32>,
    /// Accurate per-glyph baseline x-origins (user-space points), sourced from
    /// the spec-aligned char-level extractor that `extract_chars` uses.
    ///
    /// When non-empty and matching `text.chars().count()`, [`Self::to_chars`]
    /// uses these directly for each glyph's `origin_x` / `bbox.x` instead of
    /// prefix-summing the nominal `char_widths` from `bbox.x`. The nominal
    /// widths omit ISO 32000-1:2008 §9.4.3 TJ-array kerning adjustments and the
    /// full §9.4.4 text-space displacement, so prefix-summing them drifts
    /// cumulatively along a line; these offsets carry the real positions and so
    /// do not drift. Empty (the default) preserves the legacy prefix-sum path
    /// byte-for-byte.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub char_x_offsets: Vec<f32>,
    /// Heading level (1-6) when this span belongs to a document heading.
    /// Populated either from the source PDF's structure tree
    /// (`StructRole::Heading(n)`) or from a font-size-ratio heuristic when
    /// the PDF is untagged. Layout-preserving DOCX export uses this to
    /// emit `<w:pStyle w:val="HeadingN"/>` so the output document
    /// preserves heading semantics for accessibility, navigation, and
    /// outline panes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_level: Option<u8>,
    /// Display rotation of the run in degrees, from `atan2(b, a)` of the composed
    /// text rendering matrix (`T_m × CTM`, ISO 32000-1 §9.4.4), normalised so a
    /// near-quadrant angle snaps to `0` / `90` / `180` / `-90`. `0.0` for ordinary
    /// horizontal text. Reading order segregates non-zero-rotation runs out of the
    /// horizontal flow so they are ordered as their own blocks rather than
    /// interleaved (the axis-aligned assumptions in the row-band / XY-cut sort do
    /// not hold for rotated text).
    #[serde(skip_serializing_if = "is_zero_f32", default)]
    pub rotation_degrees: f32,
    /// Writing mode under which the glyphs in this span were emitted.
    ///
    /// `0` = horizontal (the overwhelming default), `1` = vertical (tategaki
    /// / lateral CJK). Set from `GraphicsState::text_wmode` when the span
    /// is constructed, so each span carries its own writing-mode metadata
    /// even on mixed-mode pages (e.g. horizontal headings above vertical
    /// body copy). The reading-order sort consults this to advance
    /// downward-then-right-to-left within blocks of vertical spans while
    /// leaving horizontal spans on their existing top-to-bottom,
    /// left-to-right path.
    #[serde(skip_serializing_if = "is_zero_u8", default)]
    pub wmode: u8,
    /// Baseline shift of this run as a ratio of font size (`Ts ÷ font_size`),
    /// from the text-rise text-state parameter (ISO 32000-1 §9.3.7). `Ts > 0`
    /// raises the baseline (superscript), `Ts < 0` lowers it (subscript); `0.0`
    /// for ordinary on-baseline text. Stored as a ratio (rather than raw points)
    /// so it is independent of the text/CTM scale and directly comparable to the
    /// font-size-ratio used by the sub/superscript rejoin. Reading order uses a
    /// non-zero value as the authoritative, untagged-available signal that the
    /// run is an off-baseline super/subscript to be rejoined inline rather than
    /// split onto its own line by the row-band sort.
    #[serde(skip_serializing_if = "is_zero_f32", default)]
    pub text_rise: f32,
    /// True when this span's glyphs were drawn **right-to-left** — successive
    /// glyphs placed at decreasing x (the producer stored RTL text in LOGICAL
    /// order and positioned each glyph individually, ISO 32000-1 §14.8.2.3.3
    /// method 1). Such a span's characters are already in logical order, so the
    /// structure-path `push_span_text_bidi` must NOT apply its visual→logical
    /// character reversal to it. Detected from raw draw geometry before any
    /// reading-order sort (`detect_rtl_draw_direction`) and OR-ed through
    /// `merge_adjacent_spans`. Default `false` = VISUAL storage (glyphs drawn
    /// left-to-right, the common case), kept byte-identical. The draw direction
    /// is the only signal that separates logical- from visual-stored RTL when
    /// both use base-form characters (no presentation forms, no `/ReversedChars`).
    #[serde(skip_serializing_if = "is_false", default)]
    pub rtl_draw_logical: bool,
    /// True when the composed text rendering matrix has a negative
    /// determinant — the run is mirrored, so its glyph-up axis is the writing
    /// axis *reflected*, not rotated (`snap_run_rotation` likewise refuses to
    /// snap these so they are never confused with a clean rotation).
    /// [`Self::page_bbox`] reflects the across-axis for such runs instead of
    /// rotating it. Runtime metadata — deliberately not serialized.
    #[serde(skip)]
    pub mirrored: bool,
    /// Clockwise page `/Rotate` (`0`/`90`/`180`/`270`) already folded into
    /// [`Self::bbox`] by span postprocessing; `0` means `bbox` is raw user
    /// space. On a `/Rotate`d page rotated-content bboxes are rewritten into
    /// the displayed frame while `rotation_degrees` keeps the raw content
    /// angle (it is the marker the reading-order passes select on), so
    /// [`Self::page_bbox`] needs this to reconstruct the run frame without
    /// double-transforming. Runtime metadata — deliberately not
    /// serialized.
    ///
    /// Written only by `map_span_into_rotated_frame` in
    /// `xberg_native_pdf::document`, reached only via `extract_spans` /
    /// `extract_spans_filtered`. The reading-order extraction path
    /// (`extract_spans_filtered_with_reading_order`) never calls it, so spans
    /// from that path always carry `0` here, even on a rotated page — see its
    /// doc comment for why that is intentional, not a gap.
    #[serde(skip)]
    pub page_rotation_applied: i32,
    /// Provenance of this span's Unicode text — which ISO 32000-1 §9.10.2
    /// mapping tier the font offered, as a
    /// [`MappingProvenance`](crate::fonts::MappingProvenance). `None` when the
    /// span was not produced by the extractor (synthetic/test spans). A
    /// [`Fallback`](crate::fonts::MappingProvenance::Fallback) value means the
    /// font carried no mapping resource, so the text is a fabricated glyph-index
    /// echo, not read from the file. Runtime metadata only — deliberately not
    /// serialized (kept out of span JSON so existing output is byte-identical);
    /// bindings surface it through explicit accessors.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub provenance: Option<crate::fonts::MappingProvenance>,
    /// True when the whole span is one glyph that the font decoded to the letters of a ligature
    /// (`ff`, `fi`, `ffl`): the decoder sets it where one character code yields exactly those
    /// letters. The gap checks that join a word around a ligature read it through
    /// [`Self::is_expanded_ligature`], which also asks whether the text is still those letters,
    /// so a run that later gains text (a drop-cap initial, a subscript) leaves the rule without a
    /// clear. Span merging clears it, since a merged run is no longer one glyph. Runtime
    /// metadata, not serialized.
    #[serde(skip)]
    pub ligature_glyph: bool,
    /// Sorted byte offsets into [`Self::text`] of spaces the extractor synthesized from positioning
    /// (`TJ` offsets, glyph-gap geometry, fixed-pitch gaps) rather than decoded from a space in the
    /// PDF string. The structure text repair may only weld a decomposed-ligature gap across an
    /// inferred space, never across an encoded one (#4256). Runtime metadata, not serialized.
    #[serde(skip)]
    pub inferred_space_offsets: Vec<usize>,
    /// True when the run keeps a horizontal baseline and its text matrix shears the glyphs, as faux
    /// italic does (see `Matrix::shears_upright_run`). The span is as wide as its advance, `|a|`
    /// of the text rendering matrix; this flag only marks the run, so a pass that reads the page
    /// can tell that the page holds slanted text. Span merging keeps it when either run has it.
    /// Runtime metadata, not serialized.
    #[serde(skip)]
    pub sheared: bool,
    /// Where the span's visible glyphs lie along x, read through [`Self::ink_x_range`]. `bbox` runs
    /// the whole pen advance, so it also holds the character and word spacing (`Tc`, `Tw`) and the
    /// spaces a producer pads a table cell with; this holds only the glyphs. Runtime metadata, not
    /// serialized.
    #[serde(skip)]
    pub ink_extent: Option<InkExtent>,
    /// The fill colour and font of each run of the span's characters, read when the caller asks for
    /// style runs (`PdfDocument::set_read_styles`) and `None` otherwise. Span merging carries the runs
    /// along and never reads them, so reading styles changes no span. Runtime metadata, not serialized.
    #[serde(skip)]
    pub style: Option<TextStyles>,
}

/// The fill colour and font of a span, as the style annotations of a text run report them.
///
/// The colour is the 8-bit sRGB of the fill; the default black of the fill's own colour space (`GraphicsState::fills_default_black`) is `None`.
/// The font is the `/BaseFont` with any subset tag removed, and `None` when the font has none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextStyle {
    /// Fill colour as `[red, green, blue]`; `None` for black.
    pub color: Option<[u8; 3]>,
    /// The font's `/BaseFont` without its subset tag; `None` when the font has none.
    pub font: Option<FontName>,
}

impl TextStyle {
    /// The style of a span filled with `fill`, with no font yet. `default_black` is the verdict of
    /// `GraphicsState::fills_default_black` on the source colour.
    pub fn of_fill(fill: Color, default_black: bool) -> Self {
        let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        let color = (!default_black).then(|| [channel(fill.r), channel(fill.g), channel(fill.b)]);
        Self { color, font: None }
    }

    /// Set the font to `base_font`. A subset tag (`ABCDEF+`) is removed and an empty name counts as
    /// no name.
    pub fn set_font(&mut self, base_font: &str) {
        let name = crate::fonts::unicode_decode::strip_subset_prefix(base_font);
        self.font =
            (!name.is_empty() && name != crate::fonts::font_dict::UNNAMED_BASE_FONT).then(|| FontName::new(name));
    }
}

/// The styles of the characters of one span, as runs. A run starts at a character index and lasts
/// until the next run or the end. `len` is the character count the runs were made for: a consumer
/// that finds another count in the text it holds ignores the runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextStyles {
    runs: Vec<(u32, TextStyle)>,
    len: u32,
}

impl TextStyles {
    /// One run of `len` characters.
    pub fn new(style: TextStyle, len: usize) -> Self {
        Self {
            runs: vec![(0, style)],
            len: len as u32,
        }
    }

    /// The character count the runs cover.
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// True when the runs cover no characters.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Start a run of `style` at character `start`, unless the run before it has that style.
    pub fn restyle(&mut self, start: usize, style: TextStyle) {
        match self.runs.last_mut() {
            Some((last_start, last)) if *last_start as usize == start => *last = style,
            Some((_, last)) if *last == style => {}
            _ => self.runs.push((start as u32, style)),
        }
    }

    /// Set the font of every run.
    pub fn set_font(&mut self, base_font: &str) {
        for (_, style) in &mut self.runs {
            style.set_font(base_font);
        }
    }

    /// Append the runs of a span merged in after these characters. `chars_before` is the character count
    /// these runs must cover, `start` the index where `other`'s text starts in the merged text and
    /// `other_chars` the character count of that text. Characters between `chars_before` and `start`
    /// (a separator the merge inserted) stay in the last run. Returns false, and changes nothing, when
    /// either side covers another character count.
    pub fn append(&mut self, chars_before: usize, start: usize, other_chars: usize, other: &TextStyles) -> bool {
        if self.len() != chars_before || other.len() != other_chars || start < chars_before {
            return false;
        }
        for (at, style) in &other.runs {
            self.restyle(start + *at as usize, style.clone());
        }
        self.len = (start + other_chars) as u32;
        true
    }

    /// The runs of the characters `start..end`, counted from `start`. `None` when the range is empty or
    /// reaches past the characters the runs cover.
    pub fn slice(&self, start: usize, end: usize) -> Option<TextStyles> {
        if start >= end || end > self.len() {
            return None;
        }
        let mut slice: Option<TextStyles> = None;
        let covering = self
            .runs
            .partition_point(|(at, _)| *at as usize <= start)
            .saturating_sub(1);
        for (index, (at, style)) in self.runs.iter().enumerate().skip(covering) {
            let at = *at as usize;
            if at >= end {
                break;
            }
            let next = self.runs.get(index + 1).map_or(self.len, |(next, _)| *next);
            if next as usize <= start {
                continue;
            }
            let from = at.max(start) - start;
            match slice.as_mut() {
                Some(runs) => runs.restyle(from, style.clone()),
                None => slice = Some(TextStyles::new(style.clone(), end - start)),
            }
        }
        slice
    }

    /// Make room for `count` characters a caller put in the text at character index `at`. They take
    /// the style of the character before them, or of the first run when they start the text. Returns
    /// false, and changes nothing, when `at` lies past the characters the runs cover.
    pub fn grow(&mut self, at: usize, count: usize) -> bool {
        if at > self.len() {
            return false;
        }
        for (start, _) in &mut self.runs {
            if *start as usize >= at && *start > 0 {
                *start += count as u32;
            }
        }
        self.len += count as u32;
        true
    }

    /// Each run as the range of character indices it covers, and its style.
    pub fn runs(&self) -> impl Iterator<Item = (std::ops::Range<usize>, &TextStyle)> {
        self.runs.iter().enumerate().map(|(index, (start, style))| {
            let end = self.runs.get(index + 1).map_or(self.len, |(next, _)| *next);
            (*start as usize..end as usize, style)
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TerminalDigitEvidence {
    SourceFont(FontName),
    MergedPair(TerminalDigitPair),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TerminalDigitPair {
    token: Box<str>,
    text_len: usize,
    merged_baseline: f32,
    scope: McidScope,
    pub(crate) baseline: f32,
    pub(crate) ink_end: f32,
    pub(crate) widths: [f32; 2],
    pub(crate) base_font: FontName,
    trailing_spacing: f32,
    verified_spacing: Option<f32>,
}

/// The x range from the origin of a span's first visible glyph to the end of its last one's own
/// width, with no `Tc`, `Tw` or `TJ` offset, in the units of the span's `bbox`.
///
/// It holds for the `bbox.x` and `bbox.width` it was measured against and for no other: a pass that
/// moves or resizes the span and does not measure again leaves a range [`TextSpan::ink_x_range`]
/// does not return, rather than one that no longer fits the span. ~keep
#[derive(Debug, Clone, PartialEq)]
pub struct InkExtent {
    start: f32,
    end: f32,
    has_range: bool,
    bbox_x: f32,
    bbox_width: f32,
    /// Width of each drawn glyph along the run without `Tc`, `Tw` or `TJ` offsets.
    glyph_widths: Option<std::sync::Arc<[f32]>>,
    /// The rooms the pen left free inside the span, read through [`TextSpan::ink_rooms`]. Shared,
    /// because a pass that cuts a span into pieces copies the span once for each piece. ~keep
    rooms: Option<std::sync::Arc<[InkRoom]>>,
    terminal_digits: Option<Box<TerminalDigitEvidence>>,
}

/// A stretch of a span's line that the pen left free between two visible glyphs it drew one after
/// the other, as x in the units of the span's `bbox`. The pen notes it while it draws, so it
/// holds whatever moved the pen: `Tc`, a `TJ` offset or a `Tm`. ~keep
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct InkRoom {
    /// The origin of the glyph before the room.
    pub(crate) before: f32,
    /// The end of that glyph's own width, where the room starts.
    pub(crate) from: f32,
    /// The origin of the glyph after the room, where it ends.
    pub(crate) to: f32,
}

impl InkExtent {
    /// The extent `range` of a span whose bbox is `bbox`, or `None` when the range is not known or
    /// not a finite, ordered pair.
    pub fn measured(range: Option<(f32, f32)>, bbox: &Rect) -> Option<Self> {
        let (start, end) = range?;
        (start.is_finite() && end.is_finite() && start <= end).then_some(Self {
            start,
            end,
            has_range: true,
            bbox_x: bbox.x,
            bbox_width: bbox.width,
            glyph_widths: None,
            rooms: None,
            terminal_digits: None,
        })
    }

    fn measured_with_glyphs(range: Option<(f32, f32)>, bbox: &Rect, glyph_widths: Vec<f32>) -> Option<Self> {
        let range = range.filter(|&(start, end)| start.is_finite() && end.is_finite() && start <= end);
        let glyph_widths: Option<std::sync::Arc<[f32]>> = {
            let glyphs: Vec<f32> = glyph_widths.into_iter().map(|width| width.abs()).collect();
            (!glyphs.is_empty() && glyphs.iter().all(|width| width.is_finite())).then(|| glyphs.into())
        };
        if range.is_none() && glyph_widths.is_none() {
            return None;
        }
        let (start, end) = range.unwrap_or((0.0, 0.0));
        Some(Self {
            start,
            end,
            has_range: range.is_some(),
            bbox_x: bbox.x,
            bbox_width: bbox.width,
            glyph_widths,
            rooms: None,
            terminal_digits: None,
        })
    }

    fn bbox_matches(&self, bbox: &Rect) -> bool {
        self.bbox_x.to_bits() == bbox.x.to_bits() && self.bbox_width.to_bits() == bbox.width.to_bits()
    }

    fn range_for(&self, bbox: &Rect) -> Option<(f32, f32)> {
        (self.has_range && self.bbox_matches(bbox)).then_some((self.start, self.end))
    }

    fn glyph_widths_for(&self, bbox: &Rect) -> Option<&[f32]> {
        self.bbox_matches(bbox)
            .then_some(self.glyph_widths.as_deref())
            .flatten()
    }
}

fn has_terminal_token(text: &str, token: &str) -> bool {
    text.strip_suffix(token)
        .is_some_and(|prefix| prefix.as_bytes().last().is_none_or(u8::is_ascii_whitespace))
}

/// serde skip helper: omit a `false` flag (the common case) from serialized output.
pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

/// serde skip helper: omit a `0` writing mode (horizontal, the common case)
/// from serialized output so existing fixtures stay unchanged.
pub(crate) fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

/// serde skip helper: omit a `0.0` rotation (the overwhelming common case) from
/// serialized output so existing fixtures stay unchanged.
pub(crate) fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

impl Default for TextSpan {
    fn default() -> Self {
        Self {
            text: String::new(),
            bbox: Rect::default(),
            font_name: "Helvetica".into(),
            font_size: 12.0,
            font_weight: FontWeight::Normal,
            is_italic: false,
            is_monospace: false,
            color: Color::black(),
            mcid: None,
            mcid_scope: None,
            sequence: 0,
            split_boundary_before: false,
            offset_semantic: false,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scaling: 100.0,
            primary_detected: false,
            artifact_type: None,
            char_widths: Vec::new(),
            char_x_offsets: Vec::new(),
            heading_level: None,
            rotation_degrees: 0.0,
            wmode: 0,
            text_rise: 0.0,
            rtl_draw_logical: false,
            mirrored: false,
            page_rotation_applied: 0,
            provenance: None,
            ligature_glyph: false,
            inferred_space_offsets: Vec::new(),
            sheared: false,
            ink_extent: None,
            style: None,
        }
    }
}

impl TextSpan {
    /// Whether the span is a layout artifact with no letter or digit: dot leaders, ruled lines of dashes, single
    /// symbols. Such a run is decoration, not text of the page.
    pub fn is_layout_decoration(&self) -> bool {
        self.artifact_type == Some(crate::extractors::text::ArtifactType::Layout)
            && !self.text.chars().any(char::is_alphanumeric)
    }

    /// Record `offset` as the byte position of a synthesized space in [`Self::text`].
    pub fn mark_inferred_space(&mut self, offset: usize) {
        if let Err(index) = self.inferred_space_offsets.binary_search(&offset) {
            self.inferred_space_offsets.insert(index, offset);
        }
    }

    /// Drop all inferred-space provenance after rewriting [`Self::text`].
    pub fn clear_inferred_spaces(&mut self) {
        self.inferred_space_offsets.clear();
    }

    /// The `(start, end)` x range of the span's visible glyphs (see [`InkExtent`]), when the
    /// extractor measured it for the span's current `bbox`.
    pub fn ink_x_range(&self) -> Option<(f32, f32)> {
        self.ink_extent.as_ref().and_then(|ink| ink.range_for(&self.bbox))
    }

    /// Width of each drawn glyph along the span's writing axis without spacing or kerning
    /// adjustments, when the extractor recorded it for the current `bbox`.
    pub fn glyph_widths(&self) -> Option<&[f32]> {
        self.ink_extent
            .as_ref()
            .and_then(|ink| ink.glyph_widths_for(&self.bbox))
    }

    /// The rooms the pen left free between the span's glyphs (see [`InkRoom`]), for the span as
    /// the pen drew it. A pass that moves, cuts or joins the span measures its ink again or leaves
    /// it unknown, and either way the rooms are gone: they name places of glyphs that the span no
    /// longer has to hold. ~keep
    pub(crate) fn ink_rooms(&self) -> &[InkRoom] {
        match &self.ink_extent {
            Some(ink) if ink.range_for(&self.bbox).is_some() => ink.rooms.as_deref().unwrap_or_default(),
            _ => &[],
        }
    }

    /// Records the rooms the pen left free, for a span whose ink range is known.
    pub(crate) fn set_ink_rooms(&mut self, rooms: Vec<InkRoom>) {
        if let Some(ink) = &mut self.ink_extent {
            ink.rooms = (!rooms.is_empty()).then(|| rooms.into());
        }
    }

    /// Records `range` as the x range of the span's visible glyphs for its current `bbox`.
    pub fn set_ink_x_range(&mut self, range: Option<(f32, f32)>) {
        self.ink_extent = InkExtent::measured(range, &self.bbox);
    }

    /// Records the visible ink range and each glyph's own width without spacing.
    pub fn set_ink_and_glyph_widths(&mut self, range: Option<(f32, f32)>, glyph_widths: Vec<f32>) {
        self.ink_extent = InkExtent::measured_with_glyphs(range, &self.bbox, glyph_widths);
    }

    /// Store the source font in the same BaseFont namespace as raw characters.
    pub(crate) fn set_terminal_digit_base_font(&mut self, base_font: &str) {
        if base_font.is_empty() || !self.text.as_bytes().last().is_some_and(u8::is_ascii_digit) {
            return;
        }
        if let Some(ink) = &mut self.ink_extent
            && ink.glyph_widths.is_some()
        {
            ink.terminal_digits = Some(Box::new(TerminalDigitEvidence::SourceFont(base_font.into())));
        }
    }

    /// Reframe an actually visible terminal digit run after a paint split. The caller has
    /// checked visibility before it expands a run to include hidden glyphs by word voting.
    pub(crate) fn keep_visible_terminal_digits(&mut self, source: &Self, first: usize) {
        const POSITION_TOLERANCE: f32 = 0.001;
        if !(2..=16).contains(&self.text.len())
            || !self.text.bytes().all(|byte| byte.is_ascii_digit())
            || source.wmode != 0
            || source.rotation_degrees != 0.0
            || source.text_rise != 0.0
            || source.rtl_draw_logical
            || source.mirrored
            || source.sheared
            || source.ligature_glyph
            || !source.inferred_space_offsets.is_empty()
            || !source.char_x_offsets.is_empty()
        {
            return;
        }
        let Some(TerminalDigitEvidence::SourceFont(base_font)) = source
            .ink_extent
            .as_ref()
            .and_then(|ink| ink.terminal_digits.as_deref())
        else {
            return;
        };
        let count = first + self.text.len();
        let advances = source.char_widths.as_slice();
        let Some(widths) = source.glyph_widths().filter(|widths| widths.len() == count) else {
            return;
        };
        let Some((source_start, source_end)) = source.ink_x_range() else {
            return;
        };
        if advances.len() != count || !advances.iter().all(|advance| advance.is_finite() && *advance > 0.0) {
            return;
        }
        // A discarded glyph must end by its next advance so its ink cannot supply the source end. ~keep
        if widths[..first]
            .iter()
            .zip(advances)
            .any(|(&width, &advance)| width > advance)
        {
            return;
        }
        let start = source.bbox.x + advances[..first].iter().sum::<f32>();
        let end = start + advances[first..count - 1].iter().sum::<f32>() + widths[count - 1];
        // The visibility splitter normalizes advances to the box. Accept the measured range only
        // when that frame agrees with the original pen and the measured final glyph edge. ~keep
        let agrees_with_fragment = (start - self.bbox.x).abs() <= POSITION_TOLERANCE
            && source_end <= self.bbox.x + self.bbox.width + POSITION_TOLERANCE;
        let agrees_with_source =
            (end - source_end).abs() <= POSITION_TOLERANCE && source_start <= start && start < source_end;
        if !agrees_with_fragment || !agrees_with_source {
            return;
        }
        self.set_ink_and_glyph_widths(Some((start, source_end)), widths[first..].to_vec());
        self.set_terminal_digit_base_font(base_font.as_str());
    }

    /// Keep a measured suffix when the normal span fold has kept only the union of the ink ranges.
    pub(crate) fn keep_appended_terminal_digits(&mut self, appended: &Self) {
        let same_axes = |span: &Self| {
            span.wmode == 0
                && span.rotation_degrees == 0.0
                && span.text_rise == 0.0
                && !span.rtl_draw_logical
                && !span.mirrored
                && !span.sheared
        };
        let Some(scope) = &appended.mcid_scope else { return };
        let Some(token) = appended.text.split_ascii_whitespace().next_back() else {
            return;
        };
        if !(2..=16).contains(&token.len())
            || !token.bytes().all(|byte| byte.is_ascii_digit())
            || !appended.text.ends_with(token)
            || !has_terminal_token(&self.text, token)
            || !self.text.ends_with(appended.text.as_str())
            || self.mcid_scope.as_ref() != Some(scope)
            || self.mcid.is_some()
            || appended.mcid.is_some()
            || self.font_name != appended.font_name
            || self.font_size != appended.font_size
            || !self.font_size.is_finite()
            || self.font_size <= 0.0
            || !same_axes(self)
            || !same_axes(appended)
        {
            return;
        }
        let Some(TerminalDigitEvidence::SourceFont(base_font)) = appended
            .ink_extent
            .as_ref()
            .and_then(|ink| ink.terminal_digits.as_deref())
        else {
            return;
        };
        let count = appended.text.chars().count();
        let Some(widths) = appended.glyph_widths().filter(|widths| widths.len() == count) else {
            return;
        };
        let widths = [widths[count - 2], widths[count - 1]];
        let Some((start, ink_end)) = appended.ink_x_range() else {
            return;
        };
        if start >= ink_end
            || !widths.iter().all(|width| width.is_finite() && *width > 0.0)
            || !appended.char_spacing.is_finite()
        {
            return;
        }
        let trailing_spacing = if appended.char_spacing > 0.0 {
            if appended.char_widths.len() != count {
                return;
            }
            appended.char_widths[count - 1] - widths[1]
        } else {
            0.0
        };
        if !trailing_spacing.is_finite() {
            return;
        }
        if let Some(ink) = &mut self.ink_extent {
            ink.terminal_digits = Some(Box::new(TerminalDigitEvidence::MergedPair(TerminalDigitPair {
                token: token.into(),
                text_len: self.text.len(),
                merged_baseline: self.bbox.y,
                scope: scope.clone(),
                baseline: appended.bbox.y,
                ink_end,
                widths,
                base_font: base_font.clone(),
                trailing_spacing: trailing_spacing.max(0.0),
                verified_spacing: None,
            })));
        }
    }

    pub(crate) fn terminal_digit_pair(&self) -> Option<&TerminalDigitPair> {
        let ink = self.ink_extent.as_ref()?;
        let TerminalDigitEvidence::MergedPair(digits) = ink.terminal_digits.as_deref()? else {
            return None;
        };
        (ink.bbox_matches(&self.bbox)
            && self.text.len() == digits.text_len
            && self.bbox.y == digits.merged_baseline
            && self.mcid_scope.as_ref() == Some(&digits.scope)
            && has_terminal_token(&self.text, &digits.token))
        .then_some(digits)
    }

    pub(crate) fn verify_terminal_digit_pair(&mut self, spacing: Option<f32>) {
        if let Some(TerminalDigitEvidence::MergedPair(digits)) = self
            .ink_extent
            .as_mut()
            .and_then(|ink| ink.terminal_digits.as_deref_mut())
        {
            digits.verified_spacing = spacing;
        }
    }

    pub(crate) fn terminal_digit_spacing(&self) -> Option<(f32, f32)> {
        let digits = self.terminal_digit_pair()?;
        Some((digits.verified_spacing?, digits.trailing_spacing))
    }

    /// Whether the span is still the one ligature glyph the decoder marked: `ligature_glyph` is set
    /// and the text is still exactly a ligature's letters. Text added after the mark ends it.
    #[inline]
    pub(crate) fn is_expanded_ligature(&self) -> bool {
        self.ligature_glyph && crate::extractors::text::is_ligature_expansion(&self.text)
    }

    /// The y coordinate at which the span starts in reading order.
    ///
    /// A horizontal span starts on its baseline (`bbox.y`). A vertical-writing span's box covers the
    /// whole physical column, with `bbox.y` at its lower end, while its reading starts at the top
    /// of that box. Sorting or measuring a vertical span by `bbox.y` therefore makes its position
    /// depend on how many glyphs the column holds. ~keep
    pub fn reading_order_y(&self) -> f32 {
        if self.wmode == 0 {
            self.bbox.y
        } else {
            self.bbox.y + self.bbox.height
        }
    }

    /// The span's type-size analogue for reading-order and spacing decisions.
    ///
    /// For a horizontal span this is the box height, keeping existing upright calculations
    /// byte-identical. For a vertical-writing span `bbox.height` is the advance length of the whole
    /// column, not a font size, so the span's font size is used instead (with the across-line width
    /// as a fallback when no font size was recorded). ~keep
    pub fn reading_order_height(&self) -> f32 {
        if self.wmode == 0 {
            return self.bbox.height;
        }
        if self.font_size.is_finite() && self.font_size > 0.0 {
            self.font_size
        } else if self.bbox.width.is_finite() && self.bbox.width > 0.0 {
            self.bbox.width
        } else {
            self.bbox.height
        }
    }

    /// Where the run physically sits on the page.
    ///
    /// [`Self::bbox`] carries the run's own extents: `width` is the advance
    /// along the writing axis and `height` the font size, whatever the
    /// rotation. That is the right frame for measuring the text, and it is the
    /// frame every existing consumer already reads, so it is left alone — but
    /// it means a run drawn with `Tm [0 1 -1 0]` reports a wide, short box for
    /// text that is physically tall and narrow.
    ///
    /// This rotates those extents about the run origin into the same frame
    /// `bbox` lives in. At `rotation_degrees == 0` it returns `bbox`
    /// unchanged, so upright pages cannot move; free angles get the
    /// axis-aligned hull of the rotated box. On a `/Rotate`d page, where span
    /// postprocessing already rewrote `bbox` into the displayed frame
    /// ([`Self::page_rotation_applied`]), the hull is built in that displayed
    /// frame rather than re-rotating the already-mapped rect.
    ///
    /// Mirrors [`crate::elements::PathContent::rendered_bbox`]: a derived accessor
    /// rather than a second stored rectangle that could drift out of sync.
    pub fn page_bbox(&self) -> Rect {
        // A vertical-writing span is already measured in page space by the
        // extractor (its advance runs down text y, which `rotation_degrees`
        // does not describe), so it needs no run-frame rotation. ~keep
        if self.rotation_degrees == 0.0 || self.wmode != 0 {
            return self.bbox;
        }
        // Conjugate the run frame by the clockwise page rotation already
        // applied to `bbox`: the run origin's image is a fixed, known corner
        // of the mapped rect; a rotation conjugates to itself, a mirror to
        // `θ - 2·rot`. ~keep
        let rot = self.page_rotation_applied.rem_euclid(360);
        let theta = if self.mirrored {
            self.rotation_degrees - 2.0 * rot as f32
        } else {
            self.rotation_degrees
        }
        .to_radians();
        let (sin, cos) = theta.sin_cos();
        // Writing axis and the across-line axis, the same pair the assembler
        // resolves displacements onto (ISO 32000-1 §9.4.4). A mirrored run
        // (negative determinant) carries its across-axis on the clockwise
        // side of the baseline: v is reflected, not rotated. ~keep
        let (ux, uy) = (cos, sin);
        let (vx, vy) = if self.mirrored { (sin, -cos) } else { (-sin, cos) };
        let b = self.bbox;
        // Image of the run origin under the applied page rotation — the
        // anchor the run frame pivots about in `bbox`'s current frame. ~keep
        let (px, py) = match rot {
            90 => (b.x, b.y + b.height),
            180 => (b.x + b.width, b.y + b.height),
            270 => (b.x + b.width, b.y),
            _ => (b.x, b.y),
        };
        let corners = [
            (b.x, b.y),
            (b.x + b.width, b.y),
            (b.x, b.y + b.height),
            (b.x + b.width, b.y + b.height),
        ]
        .map(|(cx, cy)| {
            let (dx, dy) = (cx - px, cy - py);
            (px + dx * ux + dy * vx, py + dx * uy + dy * vy)
        });

        let min_x = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
        let max_x = corners.iter().map(|c| c.0).fold(f32::NEG_INFINITY, f32::max);
        let min_y = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
        let max_y = corners.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max);
        Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
    }

    /// Decompose the span into individual characters.
    pub fn to_chars(&self) -> Vec<TextChar> {
        let char_count = self.text.chars().count();
        if char_count == 0 {
            return Vec::new();
        }

        if self.wmode != 0 {
            return self.to_chars_vertical(char_count);
        }

        // Preferred path: accurate per-glyph x-origins captured from the
        // spec-aligned char extractor (ISO 32000-1:2008 §9.4.3 / §9.4.4). These
        // carry the real text-space positions, so they do not accumulate the
        // TJ-kerning drift that prefix-summing `char_widths` from `bbox.x`
        // produces. Only taken when the offsets cover every glyph exactly. ~keep
        const OFFSET_BBOX_TOLERANCE: f32 = 0.5;
        let offsets_fit_bbox = self.char_x_offsets.iter().all(|&x| {
            x.is_finite()
                && x >= self.bbox.x - OFFSET_BBOX_TOLERANCE
                && x <= self.bbox.x + self.bbox.width + OFFSET_BBOX_TOLERANCE
        });
        if self.char_x_offsets.len() == char_count && offsets_fit_bbox {
            let has_widths = self.char_widths.len() == char_count;
            let offsets = &self.char_x_offsets;
            return self
                .text
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let char_x = offsets[i];
                    let w = if has_widths {
                        self.char_widths[i]
                    } else if i + 1 < char_count {
                        (offsets[i + 1] - char_x).max(0.0)
                    } else {
                        (self.bbox.x + self.bbox.width - char_x).max(0.0)
                    };
                    self.text_char_at(c, char_x, w)
                })
                .collect();
        }

        if self.char_widths.len() == char_count {
            let mut x = self.bbox.x;
            self.text
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let w = self.char_widths[i];
                    let char_x = x;
                    x += w;
                    self.text_char_at(c, char_x, w)
                })
                .collect()
        } else {
            let char_width = self.bbox.width / (char_count as f32);
            self.text
                .chars()
                .enumerate()
                .map(|(i, c)| self.text_char_at(c, self.bbox.x + (i as f32) * char_width, char_width))
                .collect()
        }
    }

    /// Decompose a vertical-writing span down its column: each glyph's box has the span's
    /// across-line width and its own vertical advance, placed from the top of the span down.
    /// Negative `char_widths` are the extractor's signed vertical advances. ~keep
    fn to_chars_vertical(&self, char_count: usize) -> Vec<TextChar> {
        let uniform = self.bbox.height / char_count as f32;
        let has_widths = self.char_widths.len() == char_count;
        let mut top = self.bbox.y + self.bbox.height;
        self.text
            .chars()
            .enumerate()
            .map(|(i, c)| {
                let advance = if has_widths && self.char_widths[i].is_finite() {
                    self.char_widths[i].abs()
                } else {
                    uniform
                };
                let char_y = top - advance;
                top = char_y;
                self.text_char_at_rect(c, Rect::new(self.bbox.x, char_y, self.bbox.width, advance), advance)
            })
            .collect()
    }

    /// Builds a single [`TextChar`] at `char_x` with `width`, inheriting every other
    /// styling and geometry field from this span. Split out of [`Self::to_chars`]'s
    /// branches, which otherwise built an identical [`TextChar`] shape from
    /// differently-derived `(char_x, width)` pairs.
    fn text_char_at(&self, c: char, char_x: f32, width: f32) -> TextChar {
        self.text_char_at_rect(c, Rect::new(char_x, self.bbox.y, width, self.bbox.height), width)
    }

    /// Builds one [`TextChar`] from an explicit glyph box and advance, inheriting every
    /// styling field from this span.
    fn text_char_at_rect(&self, c: char, bbox: Rect, advance: f32) -> TextChar {
        TextChar {
            char: c,
            bbox,
            font_name: self.font_name.clone(),
            font_size: self.font_size,
            font_weight: self.font_weight,
            is_italic: self.is_italic,
            is_monospace: self.is_monospace,
            color: self.color,
            mcid: self.mcid,
            origin_x: bbox.x,
            origin_y: bbox.y,
            rotation_degrees: self.rotation_degrees,
            advance_width: advance,
            rendered_advance: advance,
            ascent: 0.95 * self.font_size,
            descent: -0.35 * self.font_size,
            matrix: Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        }
    }
}

/// The spans as column geometry should see them: when upright inked spans outnumber rotated
/// runs, each rotated run's stored `bbox` (which flattens its advance onto its own axis) is
/// replaced by its page-space [`TextSpan::page_bbox`] so a turned line cannot appear to cross
/// into a neighbouring column. Upright pages and pages whose rotated runs are not a minority
/// borrow the original slice unchanged, keeping their output byte-identical.
///
/// `keep_rotation` keeps a turned run's orientation metadata (`rotation_degrees`, `mirrored`
/// and `page_rotation_applied`) for callers whose orientation predicates still need to
/// recognize it. Passing `false` clears that metadata on the copy, so applying the view again
/// (at a nested column-probe entry point, for example) is a no-op on the already-normalized
/// boxes.
pub fn column_layout_spans(spans: &[TextSpan], keep_rotation: bool) -> std::borrow::Cow<'_, [TextSpan]> {
    let (mut upright, mut rotated) = (0usize, 0usize);
    for span in spans.iter().filter(|span| !span.text.trim().is_empty()) {
        if span.rotation_degrees == 0.0 {
            upright += 1;
        } else {
            rotated += 1;
        }
    }
    if rotated == 0 || upright <= rotated {
        return std::borrow::Cow::Borrowed(spans);
    }
    std::borrow::Cow::Owned(
        spans
            .iter()
            .map(|span| {
                if span.rotation_degrees == 0.0 {
                    return span.clone();
                }
                let mut layout = span.clone();
                layout.bbox = span.page_bbox();
                if !keep_rotation {
                    layout.rotation_degrees = 0.0;
                    layout.mirrored = false;
                    layout.page_rotation_applied = 0;
                }
                layout
            })
            .collect(),
    )
}

/// A single character with its position and styling.
///
/// NOTE: This is kept for backward compatibility and special use cases.
/// For normal text extraction, prefer TextSpan which represents complete
/// text strings as the PDF provides them.
///
/// ## Transformation Properties
///
/// TextChar now includes transformation information for precise text positioning:
/// - `origin_x`, `origin_y`: Baseline position (where the character sits)
/// - `rotation_degrees`: Text rotation angle
/// - `advance_width`: Horizontal distance to next character
/// - `matrix`: Full 6-element transformation matrix for advanced use cases
///
/// These properties match industry standards.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TextChar {
    /// The character itself
    pub char: char,
    /// Bounding box of the character
    pub bbox: Rect,
    /// Font name/family
    pub font_name: FontName,
    /// Font size in points
    pub font_size: f32,
    /// Font weight (normal or bold)
    pub font_weight: FontWeight,
    /// Font style: italic or normal
    pub is_italic: bool,
    /// Whether the font is monospaced (from PDF font descriptor FixedPitch flag)
    pub is_monospace: bool,
    /// Text color
    pub color: Color,
    /// Marked Content ID (for Tagged PDFs)
    ///
    /// This field stores the MCID if this character was extracted within
    /// a marked content sequence in a Tagged PDF.
    pub mcid: Option<u32>,

    /// Baseline origin X coordinate.
    ///
    /// This is the X position where the character's baseline starts,
    /// which is the standard reference point for text positioning in PDFs.
    /// Unlike bbox.x which is the left edge of the glyph, origin_x is
    /// the typographic origin point.
    pub origin_x: f32,

    /// Baseline origin Y coordinate.
    ///
    /// This is the Y position of the character's baseline. For horizontal
    /// text, this is where the bottom of letters like 'a', 'x' sit, while
    /// letters with descenders like 'g', 'y' extend below this line.
    pub origin_y: f32,

    /// Rotation angle in degrees (0-360, clockwise from horizontal).
    ///
    /// Calculated from the text transformation matrix using atan2(b, a).
    /// - 0° = normal horizontal text (left to right)
    /// - 90° = vertical text (top to bottom)
    /// - 180° = upside down text
    /// - 270° = vertical text (bottom to top)
    pub rotation_degrees: f32,

    /// Horizontal advance width (distance to next character position).
    ///
    /// Glyph advance width from font metrics (device space).
    ///
    /// This is the advance for the glyph shape only — it does **not** include
    /// character spacing (Tc), word spacing (Tw), or TJ array adjustments.
    /// For word-boundary detection and the full cursor advance including all
    /// spacing, use [`Self::rendered_advance`].
    pub advance_width: f32,

    /// Actual rendered advance to the next character's origin (device space).
    ///
    /// This is the per-glyph cursor advance including character spacing (Tc)
    /// and word spacing (Tw for U+0020), per the PDF spec Tx formula:
    /// `(w0 × Tfs / 1000 + Tc + Tw) × Th` converted to device space.
    ///
    /// TJ array adjustments between strings are **not** folded into this
    /// field.  They are emitted as separate synthetic-space [`TextChar`]s
    /// inserted between the glyphs they affect, so the overall cursor
    /// displacement is correctly represented by walking the full char list.
    ///
    /// Equivalent to Poppler's `dx` argument in `drawChar`.
    ///
    /// For the last character on a line this falls back to `advance_width`.
    /// Use this field (not `advance_width`) to detect word boundaries:
    /// a gap `next.origin_x − (this.origin_x + this.rendered_advance) > threshold`
    /// reliably identifies inter-word spacing.
    pub rendered_advance: f32,

    /// Distance from the baseline to the top of the typographic glyph box (device space).
    ///
    /// From the font descriptor `/Ascent`; falls back to Adobe AFM values for the 14
    /// standard PDF fonts, then to 0.95 × font_size (Poppler's default).
    ///
    /// `bbox.height` is the full em square and does not reflect the font's actual cap
    /// height. Use `origin_y + ascent` for the glyph's true top edge.
    pub ascent: f32,

    /// Distance from the baseline to the bottom of the typographic glyph box (device space, negative).
    ///
    /// From the font descriptor `/Descent`; falls back to Adobe AFM values for the 14
    /// standard PDF fonts, then to −0.35 × font_size (Poppler's default).
    ///
    /// `bbox` does not represent the descender region at all (its origin is the
    /// baseline). Use `origin_y + descent` for the glyph's true bottom edge.
    pub descent: f32,

    /// Full transformation matrix [a, b, c, d, e, f].
    ///
    /// The composed text rendering matrix (Tm × CTM) that transforms this character
    /// from text space to device space. Provides complete transformation
    /// info for advanced use cases like re-rendering or precise positioning.
    ///
    /// Matrix layout:
    /// ```text
    /// [ a  b  0 ]
    /// [ c  d  0 ]
    /// [ e  f  1 ]
    /// ```
    /// Where (a,d) = scaling, (b,c) = rotation/skew, (e,f) = translation.
    pub matrix: Option<[f32; 6]>,
}

impl Default for TextChar {
    fn default() -> Self {
        Self {
            char: ' ',
            bbox: Rect::default(),
            font_name: "Helvetica".into(),
            font_size: 12.0,
            font_weight: FontWeight::Normal,
            is_italic: false,
            is_monospace: false,
            color: Color::black(),
            mcid: None,
            origin_x: 0.0,
            origin_y: 0.0,
            rotation_degrees: 0.0,
            advance_width: 0.0,
            rendered_advance: 0.0,
            ascent: 0.95 * 12.0,
            descent: -0.35 * 12.0,
            matrix: Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        }
    }
}

impl TextChar {
    /// Get the rotation angle in radians.
    pub fn rotation_radians(&self) -> f32 {
        self.rotation_degrees.to_radians()
    }

    /// Check if this character is rotated (non-zero rotation).
    pub fn is_rotated(&self) -> bool {
        self.rotation_degrees.abs() > 0.01
    }

    /// Set the transformation matrix and update derived values.
    ///
    /// This method sets the full transformation matrix and automatically
    /// calculates the rotation angle and origin from the matrix components.
    ///
    /// # Arguments
    ///
    /// * `matrix` - A 6-element transformation matrix [a, b, c, d, e, f]
    pub fn with_matrix(mut self, matrix: [f32; 6]) -> Self {
        self.matrix = Some(matrix);
        self.origin_x = matrix[4];
        self.origin_y = matrix[5];
        self.rotation_degrees = matrix[1].atan2(matrix[0]).to_degrees();
        self
    }

    /// Get the transformation matrix, computing from basic values if not stored.
    ///
    /// If the matrix was stored during extraction, returns it directly.
    /// Otherwise, reconstructs a basic matrix from origin and rotation.
    ///
    /// # Returns
    ///
    /// A 6-element transformation matrix [a, b, c, d, e, f]
    pub fn get_matrix(&self) -> [f32; 6] {
        if let Some(m) = self.matrix {
            m
        } else {
            let rad = self.rotation_radians();
            let cos_r = rad.cos();
            let sin_r = rad.sin();
            [cos_r, sin_r, -sin_r, cos_r, self.origin_x, self.origin_y]
        }
    }

    /// Create a simple TextChar with default transformation values.
    ///
    /// This is a convenience constructor for creating TextChar instances
    /// when transformation data is not available (e.g., programmatic creation).
    /// The origin defaults to the bbox position, rotation to 0, and
    /// advance_width to the bbox width.
    pub fn simple(char: char, bbox: Rect, font_name: String, font_size: f32) -> Self {
        Self {
            char,
            bbox,
            font_name: font_name.into(),
            font_size,
            font_weight: FontWeight::Normal,
            is_italic: false,
            is_monospace: false,
            color: Color::black(),
            mcid: None,
            origin_x: bbox.x,
            origin_y: bbox.y,
            rotation_degrees: 0.0,
            advance_width: bbox.width,
            rendered_advance: bbox.width,
            ascent: 0.95 * font_size,
            descent: -0.35 * font_size,
            matrix: None,
        }
    }
}

/// Font weight classification following PDF spec numeric scale.
///
/// PDF Spec: ISO 32000-1:2008, Table 122 - FontDescriptor
/// Values: 100-900 where 400 = normal, 700 = bold
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, Default)]
#[repr(u16)]
pub enum FontWeight {
    /// Thin (100)
    Thin = 100,
    /// Extra Light (200)
    ExtraLight = 200,
    /// Light (300)
    Light = 300,
    /// Normal (400) - default weight
    #[default]
    Normal = 400,
    /// Medium (500)
    Medium = 500,
    /// Semi Bold (600)
    SemiBold = 600,
    /// Bold (700) - standard bold weight
    Bold = 700,
    /// Extra Bold (800)
    ExtraBold = 800,
    /// Black (900) - heaviest weight
    Black = 900,
}

impl FontWeight {
    /// Check if this weight is considered bold (>= 600).
    ///
    /// Per PDF spec, weights 600+ are semi-bold or bolder.
    pub fn is_bold(&self) -> bool {
        *self as u16 >= 600
    }

    /// Create FontWeight from PDF numeric value.
    ///
    /// Rounds to nearest standard weight value.
    pub fn from_pdf_value(value: i32) -> Self {
        match value {
            ..=150 => FontWeight::Thin,
            151..=250 => FontWeight::ExtraLight,
            251..=350 => FontWeight::Light,
            351..=450 => FontWeight::Normal,
            451..=550 => FontWeight::Medium,
            551..=650 => FontWeight::SemiBold,
            651..=750 => FontWeight::Bold,
            751..=850 => FontWeight::ExtraBold,
            851.. => FontWeight::Black,
        }
    }

    /// Get the numeric PDF value for this weight.
    pub fn to_pdf_value(&self) -> u16 {
        *self as u16
    }
}

/// RGB color representation.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, Default)]
pub struct Color {
    /// Red channel (0.0 - 1.0)
    pub r: f32,
    /// Green channel (0.0 - 1.0)
    pub g: f32,
    /// Blue channel (0.0 - 1.0)
    pub b: f32,
}

impl Color {
    /// Create a new color.
    pub fn new(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b }
    }

    /// Create a black color.
    pub fn black() -> Self {
        Self::new(0.0, 0.0, 0.0)
    }

    /// Create a white color.
    pub fn white() -> Self {
        Self::new(1.0, 1.0, 1.0)
    }

    /// Whether every channel is at or above the threshold the text reader uses for white paint.
    pub fn is_white(&self) -> bool {
        [self.r, self.g, self.b]
            .iter()
            .all(|channel| *channel >= crate::document::painted::WHITE_PAINT_MIN)
    }
}

/// Complete text extraction result for a single page.
///
/// Single-call API that provides spans, per-character data, and page dimensions.
/// The `chars` field is derived from spans via `TextSpan::to_chars()`, using
/// font-metric widths when available for accurate per-glyph bounding boxes.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PageText {
    /// Text spans in reading order.
    pub spans: Vec<TextSpan>,
    /// Per-character data derived from spans (uses font metric widths when available).
    pub chars: Vec<TextChar>,
    /// Page width in PDF points.
    pub page_width: f32,
    /// Page height in PDF points.
    pub page_height: f32,
}

/// A text block (word, line, or paragraph).
#[derive(Debug, Clone, serde::Serialize)]
pub struct TextBlock {
    /// Characters in this block
    pub chars: Vec<TextChar>,
    /// Bounding box of the entire block
    pub bbox: Rect,
    /// Text content
    pub text: String,
    /// Average font size
    pub avg_font_size: f32,
    /// Dominant font name
    pub dominant_font: FontName,
    /// Whether the block contains bold text
    pub is_bold: bool,
    /// Whether the block contains italic text
    pub is_italic: bool,
    /// Marked Content ID (for Tagged PDFs)
    pub mcid: Option<u32>,
    /// Content stream the `mcid` is numbered within (ISO 32000-1 §14.7.4.3).
    /// An MCID is unique only inside its own stream, so a page and a Form
    /// XObject drawn on it may both number a sequence 0. Consumers that look
    /// a sequence up must key by `(mcid_scope, mcid)`, never the number alone.
    pub mcid_scope: Option<crate::structure::McidScope>,
    /// Content-stream emission order of the originating span(s) — lets
    /// callers tell "drawn consecutively in the content stream" apart
    /// from "merely spatially close" (e.g. table cells vs. overlays).
    /// `from_chars` has no span to draw this from, so it defaults to 0;
    /// word-assembly call sites that build a block from a single span
    /// set it explicitly from that span's `sequence`.
    pub sequence: usize,
    /// Rotation of the block's glyph run in degrees, snapped to a quadrant
    /// (`0` / `90` / `180` / `-90`), from the composed text-rendering
    /// matrix (ISO 32000-1:2008 §9.4.4). `90` means the text reads
    /// bottom-to-top on an unrotated page — a landscape table typeset on a
    /// portrait page. Lets consumers transform coordinates into the
    /// reading frame instead of guessing from bbox aspect.
    /// Derived in `from_chars` from the constituent chars.
    #[serde(skip_serializing_if = "is_zero_f32", default)]
    pub rotation_degrees: f32,
}

impl TextBlock {
    /// Create a text block from a collection of characters.
    ///
    /// This computes the bounding box, text content, average font size,
    /// and dominant font from the character data.
    ///
    /// # Panics
    ///
    /// Panics if the `chars` vector is empty.
    pub fn from_chars(chars: Vec<TextChar>) -> Self {
        assert!(!chars.is_empty(), "Cannot create TextBlock from empty chars");

        let text: String = chars.iter().map(|c| c.char).collect();

        let bbox = chars.iter().map(|c| c.bbox).fold(chars[0].bbox, |acc, r| acc.union(&r));

        let avg_font_size = chars.iter().map(|c| c.font_size).sum::<f32>() / chars.len() as f32;

        let mut font_counts = HashMap::new();
        for c in &chars {
            *font_counts.entry(c.font_name.clone()).or_insert(0) += 1;
        }
        // Explicit tie-break, not `max_by_key`: it returns the LAST maximal
        // element, and over a `HashMap` that is the per-process-randomized
        // iteration order. A block whose two fonts carry the same character
        // count would otherwise pick a different dominant font per process.
        // Ties resolve to the lexicographically smaller font name. ~keep
        let dominant_font = font_counts
            .iter()
            .max_by(|(a_font, a_count), (b_font, b_count)| a_count.cmp(b_count).then_with(|| b_font.cmp(a_font)))
            .map(|(font, _)| font.clone())
            .unwrap_or_default();

        let is_bold = chars.iter().any(|c| c.font_weight.is_bold());
        let is_italic = chars.iter().any(|c| c.is_italic);

        let mcid = chars
            .first()
            .and_then(|c| c.mcid)
            .filter(|&first_mcid| chars.iter().all(|c| c.mcid == Some(first_mcid)));

        // A word's glyphs share one text-rendering matrix in practice; take
        // the rotation all chars agree on, and fall back to upright when a
        // block mixes rotations (no single frame describes it). ~keep
        let rotation_degrees = chars
            .first()
            .map(|c| c.rotation_degrees)
            .filter(|&r| chars.iter().all(|c| c.rotation_degrees == r))
            .unwrap_or(0.0);

        Self {
            chars,
            bbox,
            text,
            avg_font_size,
            dominant_font,
            is_bold,
            is_italic,
            mcid,
            mcid_scope: None,
            sequence: 0,
            rotation_degrees,
        }
    }

    /// Append `other`'s glyphs to this block, growing the bbox to their union
    /// and re-deriving the aggregate attributes.
    ///
    /// Incremental by design: O(len(other)) per call, so folding a run of `k`
    /// blocks costs O(total_chars) instead of the O(n²) of rebuilding through
    /// [`Self::from_chars`] at every step.
    ///
    /// Attribute rules, which are NOT the same as rebuilding from the
    /// concatenated chars: `avg_font_size` becomes the glyph-count-weighted
    /// mean, `dominant_font` follows the larger side, the style flags OR
    /// together, and a differing `mcid` collapses to `None` (the union no
    /// longer belongs to one marked-content sequence). `sequence` and
    /// `rotation_degrees` are left as this block's — callers fold blocks from
    /// a single run, where both already agree.
    pub(crate) fn absorb(&mut self, other: TextBlock) {
        let self_n = self.chars.len() as f32;
        let other_n = other.chars.len() as f32;
        self.bbox = self.bbox.union(&other.bbox);
        // Both sides can be chars-empty (several call sites build blocks with
        // no chars); a plain weighted mean would divide 0.0 by 0.0 and poison
        // the font size with NaN, which then propagates into every downstream
        // gap threshold. ~keep
        if self_n + other_n > 0.0 {
            self.avg_font_size = (self.avg_font_size * self_n + other.avg_font_size * other_n) / (self_n + other_n);
        }
        if other_n > self_n {
            self.dominant_font = other.dominant_font;
        }
        self.is_bold |= other.is_bold;
        self.is_italic |= other.is_italic;
        if self.mcid != other.mcid {
            self.mcid = None;
        }
        self.text.push_str(&other.text);
        self.chars.extend(other.chars);
    }

    /// Get the center point of the text block.
    pub fn center(&self) -> Point {
        self.bbox.center()
    }

    /// Check if this block is horizontally aligned with another block.
    pub fn is_horizontally_aligned(&self, other: &TextBlock, tolerance: f32) -> bool {
        (self.bbox.y - other.bbox.y).abs() < tolerance
    }

    /// Check if this block is vertically aligned with another block.
    pub fn is_vertically_aligned(&self, other: &TextBlock, tolerance: f32) -> bool {
        (self.bbox.x - other.bbox.x).abs() < tolerance
    }
}

/// A word is a semantic unit of text (alias for TextBlock).
pub type Word = TextBlock;

/// A line of text containing multiple words.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TextLine {
    /// Words in this line
    pub words: Vec<Word>,
    /// Bounding box of the entire line
    pub bbox: Rect,
    /// Complete text content of the line (words joined by spaces)
    pub text: String,
}

impl TextLine {
    /// Create a new TextLine from a list of words.
    ///
    /// # Panics
    ///
    /// Panics if the `words` vector is empty.
    pub fn new(words: Vec<Word>) -> Self {
        assert!(!words.is_empty(), "Cannot create TextLine from empty words");

        let bbox = words.iter().map(|w| w.bbox).fold(words[0].bbox, |acc, r| acc.union(&r));

        let text = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");

        Self { words, bbox, text }
    }
}

mod page_test;

#[cfg(test)]
mod tests;
