//! LaTeX for the math of a native PDF page.
//!
//! TeX sets math in dedicated font families (CMMI, CMSY, CMEX, AMS MSBM, ...), so glyphs in
//! those fonts, with the digits, brackets and operators of the text font between them, form
//! a formula. Assembled as prose, a formula's scripts and fraction parts scatter into
//! single-letter words on separate lines. This pass rebuilds each formula from glyph
//! geometry (script baselines and sizes, numerators stacked over denominators) and replaces
//! its spans with one span holding LaTeX: `$$...$$` for a display line, `$...$` inline.
//!
//! The pass returns `None`, leaving the caller's spans untouched, unless the page has a
//! math-font span and at least one formula is rewritten; text fonts alone (CMR included)
//! never start a formula.

mod binding;
mod evidence;
pub(crate) mod glyphs;
mod index;
mod layout;
#[cfg(test)]
mod refusal_tests;
mod reliability;
#[cfg(test)]
mod scaling_tests;
pub(crate) mod sentinels;
#[cfg(test)]
mod tests;

use binding::{RowBinding, Runs, Surroundings, stacked_across_operator};
use evidence::{
    has_math_evidence, has_structure, is_operator_line, is_trailing_note_mark, missing_closers, missing_openers,
    only_operator_glyphs, reads_as_numeric_row,
};
use glyphs::{
    MathFont, accent_command, is_extension_font, is_mark, is_operator, is_radical_glyph, is_relation,
    is_tall_radical_slot, is_unmapped, math_font,
};
use index::{Neighbours, PROBE_SLACK, around, count_steps};
use layout::{group_tex, split_stray_rows};
use reliability::{holds_every_glyph_among, juxtaposes_apart_glyphs, publishable_tex};
use xberg_native_pdf::layout::TextSpan;

/// A glyph below this fraction of the formula's largest size is a script or limit.
const SCRIPT_SIZE_RATIO: f32 = 0.85;
/// Baseline offset, in ems, within which two pieces share a row or one scripts the other.
const SAME_ROW_EM: f32 = 0.6;
/// Largest baseline offset of a fraction part from its axis, in ems.
const STACK_EM: f32 = 1.1;
/// Largest baseline offset of two fraction parts from each other, in ems, when tall delimiters
/// stretch the stack: the denominator's depth and the numerator's height push the parts apart
/// (Gutenberg 33283 p139 sets `x^2` over `(x^3-8)(x-2)` 16.29 pt apart on 11.96 pt type, 1.36 em,
/// where a plain fraction sets its parts about one em apart).
const FRACTION_STACK_EM: f32 = 1.45;
/// Largest baseline offset of a big operator's limit from the axis, in ems.
const LIMIT_EM: f32 = 1.6;
/// Largest horizontal gap linking two pieces of one formula row, in ems.
const ROW_GAP_EM: f32 = 1.2;
/// Largest horizontal gap linking a limit to the formula, in ems.
const STACK_GAP_EM: f32 = 0.6;
/// A prose span nearer than this, in ems, on the formula's line makes the formula inline.
const PROSE_DISTANCE_EM: f32 = 1.5;
/// A piece this close to prose on its own row, in ems, belongs to that line of prose.
const PROSE_ADJACENT_EM: f32 = 0.5;
/// Baseline tolerance of one row, in ems.
const ROW_TOLERANCE_EM: f32 = 0.12;
/// Horizontal overlap, in ems, at which a piece covers an axis glyph (another row's glyph).
const AXIS_OVERLAP_EM: f32 = 0.1;
/// Baseline offset, in ems, within which a formula member counts as on the axis.
const AXIS_MEMBER_EM: f32 = 0.2;
/// Baseline offset, in ems, past which a piece sits above or below the axis.
const OFF_AXIS_EM: f32 = 0.05;
/// Smallest baseline offset of a numerator or denominator, in ems.
const FRACTION_OFFSET_EM: f32 = 0.3;
/// TeX's null delimiter space keeps a fraction this far, in ems, from the glyph before it.
const FRACTION_LEFT_GAP_EM: f32 = 0.08;
/// Smallest baseline offset of a big operator's limits, in ems.
const LIMIT_OFFSET_EM: f32 = 0.8;
/// Largest gap, in ems, between the pieces of one script or fraction part.
const CLUSTER_GAP_EM: f32 = 0.35;
/// Smallest gap, in ems, between a problem label and its formula: most of a word space.
const LABEL_GAP_EM: f32 = 0.15;
/// Gap, in ems, wider than any space TeX sets between two glyphs of one formula row: a quad
/// apart, or two array columns (`2\arraycolsep`, about one em) apart.
const WORD_GAP_EM: f32 = 2.0;
/// Smallest gap, in ems, between two words of one formula row: wider than the thin space
/// (3/18 em) TeX sets in `x\,dx` or after `\sin`, as wide as most of a text font's word space.
/// A word processor sets each word of an equation's prose as its own run, with no space glyph.
const WORD_SPACE_EM: f32 = 0.2;
/// Largest gap, in ems, between a script and its base.
const SCRIPT_REACH_EM: f32 = 0.6;
/// How far, in ems, a script may start left of its base's left edge.
const BASE_REACH_EM: f32 = 0.15;
/// Baseline offset, in ems, that counts as a script or stacked part.
const STRUCTURE_OFFSET_EM: f32 = 0.1;
/// Ascender and descender of a glyph box, in ems, for vertical overlap tests.
const ASCENT_EM: f32 = 0.75;
const DESCENT_EM: f32 = 0.25;
/// Share of the narrower part a numerator and denominator overlap by.
const STACK_SHARE: f32 = 0.5;
/// Share of an accent's width that lies over its base.
const ACCENT_SHARE: f32 = 0.5;
/// Share of a limit's width that lies under or over its big operator.
const LIMIT_SHARE: f32 = 0.3;
/// Baseline distance, in ems, within which a prose span can share a formula's band.
const PROSE_BAND_EM: f32 = 3.0;
/// Components larger than this are left as they are: no formula has this many runs, and the
/// row split is cubic in the worst case.
const MAX_COMPONENT_PIECES: usize = 256;
/// More than this many purely numeric text runs with no relation reads as a table row.
const MAX_NUMERIC_RUNS: usize = 3;
/// Nesting depth past which a group is spelled flat.
const MAX_DEPTH: usize = 6;
/// Share of the narrower of two axis glyphs they overlap by when one is drawn over the other.
const COLLISION_SHARE: f32 = 0.5;
/// Distance, in ems, within which a glyph run with the same text is an overdraw of another.
const OVERDRAW_EM: f32 = 0.1;
/// A page with more math and neutral text runs than this keeps its source spans.
const MAX_MATH_CANDIDATES: usize = 20_000;
/// Script chain links walked on a page, per math or neutral text run, while looking for the
/// text-font scripts of the math. A row long enough to spend this is no formula.
const CHAIN_LINKS_PER_PIECE: usize = 32;

/// The text a radical sign of a TeX extension font is read as.
const RADICAL: &str = "√";

/// How a rewritten formula is delimited in its span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delimiters {
    /// `$...$` and `$$...$$`, for text written as is.
    Dollars,
    /// The [`sentinels`] pairs, for text that structure assembly turns into math annotations.
    Sentinels,
}

impl Delimiters {
    fn wrap(self, tex: &str, display: bool) -> String {
        use sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN, INLINE_CLOSE, INLINE_OPEN};
        let (open, close) = match (self, display) {
            (Self::Dollars, false) => ('$'.to_string(), '$'.to_string()),
            (Self::Dollars, true) => ("$$".to_owned(), "$$".to_owned()),
            (Self::Sentinels, false) => (INLINE_OPEN.to_string(), INLINE_CLOSE.to_string()),
            (Self::Sentinels, true) => (DISPLAY_OPEN.to_string(), DISPLAY_CLOSE.to_string()),
        };
        format!("{open}{tex}{close}")
    }
}

/// Rewrite the math of one page as LaTeX delimited by `delimiters`, or `None` when nothing
/// changes.
pub(crate) fn rewrite_math_spans_with(spans: &[TextSpan], delimiters: Delimiters) -> Option<Vec<TextSpan>> {
    rewrite_with_baselines(spans, delimiters, &RawBaselines::default()).map(|(rewritten, _)| rewritten)
}

/// [`rewrite_math_spans_with`] for spans read with flattened script geometry, which snaps a
/// script's baseline onto its base: the raw baselines the page's read recorded put each
/// script back where it was drawn, without reading the page again.
pub(crate) fn rewrite_page_math(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &[TextSpan],
) -> Option<Vec<TextSpan>> {
    rewrite_page_math_indexed(doc, page_index, spans).map(|(rewritten, _)| rewritten)
}

/// Rewritten spans and, for each source span, its index among them; `None` for a span a
/// formula absorbed. A formula takes its anchor span's index.
pub(crate) type IndexedRewrite = (Vec<TextSpan>, Vec<Option<usize>>);

/// [`rewrite_page_math`] with the source-to-rewritten index map, for a caller that holds
/// an order over the source spans.
pub(crate) fn rewrite_page_math_indexed(
    doc: &xberg_native_pdf::PdfDocument,
    page_index: usize,
    spans: &[TextSpan],
) -> Option<IndexedRewrite> {
    if !has_math_font(spans) {
        return None;
    }
    let baselines = RawBaselines::new(&doc.flattened_script_baselines(page_index));
    rewrite_with_baselines(spans, Delimiters::Dollars, &baselines)
}

/// [`rewrite_math_spans_with`] `$`-delimited, with the source-to-rewritten index map.
#[cfg(all(test, feature = "layout-detection"))]
pub(crate) fn rewrite_math_spans_indexed(spans: &[TextSpan]) -> Option<IndexedRewrite> {
    rewrite_with_baselines(spans, Delimiters::Dollars, &RawBaselines::default())
}

fn has_math_font(spans: &[TextSpan]) -> bool {
    spans.iter().any(|span| math_font(&span.font_name).is_some())
}

/// The pieces with each overdrawn copy removed (the same text drawn again at the same place,
/// as fake bold does), and the removed copies as (copy span, original span). A formula takes
/// its copies with it; a copy outside every formula keeps its text.
fn without_overdraws(pieces: Vec<Piece<'_>>) -> (Vec<Piece<'_>>, Vec<(usize, usize)>) {
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_by(|&a, &b| {
        pieces[a]
            .base
            .total_cmp(&pieces[b].base)
            .then(pieces[a].x0.total_cmp(&pieces[b].x0))
    });
    let mut copy_of: Vec<Option<usize>> = vec![None; pieces.len()];
    let sorted = Neighbours::new(order.iter().map(|&i| &pieces[i]).collect());
    for (position, &i) in order.iter().enumerate() {
        if copy_of[i].is_some() {
            continue;
        }
        let piece = &pieces[i];
        let reach = piece.size * OVERDRAW_EM;
        let window = (piece.base, piece.base + reach + PROBE_SLACK);
        let probe = (piece.x0 - reach - PROBE_SLACK, piece.x0 + reach + PROBE_SLACK);
        let _ = sorted.visit(window, probe, |rank, other| {
            let same = rank > position
                && other.base - piece.base <= reach
                && other.text.trim() == piece.text.trim()
                && other.size == piece.size
                && (other.x0 - piece.x0).abs() <= reach;
            if same && copy_of[order[rank]].is_none() {
                copy_of[order[rank]] = Some(piece.span);
            }
            std::ops::ControlFlow::Continue(())
        });
    }
    let overdraws = pieces
        .iter()
        .zip(&copy_of)
        .filter_map(|(piece, original)| original.map(|original| (piece.span, original)))
        .collect();
    let kept = pieces
        .into_iter()
        .zip(copy_of)
        .filter_map(|(piece, original)| original.is_none().then_some(piece))
        .collect();
    (kept, overdraws)
}

/// Raw baselines of snapped script spans.
#[derive(Default)]
pub(super) struct RawBaselines(std::collections::HashMap<(u32, u32, u32), f32>);

impl RawBaselines {
    /// Keyed by origin x, snapped baseline and size: aligned equations stacked on a page
    /// share script x positions, so x and size alone would mix their rows.
    pub(super) fn new(recorded: &[(f32, f32, f32, f32)]) -> Self {
        let mut baselines = std::collections::HashMap::with_capacity(recorded.len());
        for &(x, size, snapped, raw) in recorded {
            baselines
                .entry((x.to_bits(), snapped.to_bits(), size.to_bits()))
                .or_insert(raw);
        }
        Self(baselines)
    }

    pub(super) fn of(&self, span: &TextSpan) -> f32 {
        if self.0.is_empty() {
            return span.bbox.y;
        }
        self.0
            .get(&(span.bbox.x.to_bits(), span.bbox.y.to_bits(), span.font_size.to_bits()))
            .copied()
            .unwrap_or(span.bbox.y)
    }
}

fn rewrite_with_baselines(
    spans: &[TextSpan],
    delimiters: Delimiters,
    baselines: &RawBaselines,
) -> Option<IndexedRewrite> {
    // Text drawn inside a Form XObject keeps its own drawing scope: reading it as page math
    // joins paragraphs and pulls footnote marks into the body sentence. Its spans stay as
    // read, as they did before the form's fonts reached the page. ~keep
    // A page whose math fonts are all inside a Form XObject keeps its spans as read: reading
    // them as page math joins paragraphs and pulls footnote marks into the body sentence, as
    // they did not before the form's fonts reached the page. ~keep
    let page_math = spans.iter().any(|span| {
        math_font(&span.font_name).is_some()
            && !matches!(span.mcid_scope, Some(xberg_native_pdf::structure::McidScope::Form(_)))
    });
    if !page_math {
        return None;
    }
    let all: Vec<Piece<'_>> = spans
        .iter()
        .enumerate()
        .filter_map(|(i, span)| Piece::new(i, span, baselines.of(span)))
        .collect();
    let candidates = all.iter().filter(|piece| piece.class != Class::Prose).count();
    if candidates > MAX_MATH_CANDIDATES {
        tracing::warn!(
            candidates,
            limit = MAX_MATH_CANDIDATES,
            "page has too many math text runs to rebuild formulas; its text is kept as read"
        );
        return None;
    }
    let (mut pieces, overdraws) = without_overdraws(all);
    take_text_scripts(&mut pieces);
    let every = Neighbours::new(pieces.iter().collect());
    let (mut formulas, refused) = find_formulas(&pieces, &every);
    let has_radical_sign = spans.iter().any(|span| is_radical_glyph(&span.font_name, &span.text));
    if formulas.is_empty() && refused.is_empty() && !has_radical_sign {
        return None;
    }
    let mut replacement: Vec<Option<TextSpan>> = vec![None; spans.len()];
    let mut removed = vec![false; spans.len()];
    // A prose span can lend a closing bracket to the formula before it and an opening bracket to
    // the one after it (`) and (`): each trim applies to what the previous one left.
    let lender = |replacement: &[Option<TextSpan>], removed: &[bool], index: usize| {
        replacement[index]
            .clone()
            .or_else(|| (!removed[index]).then(|| spans[index].clone()))
    };
    let mut copies: std::collections::HashMap<usize, Vec<usize>> = std::collections::HashMap::new();
    for &(copy, original) in &overdraws {
        copies.entry(original).or_default().push(copy);
    }
    for formula in &mut formulas {
        if let Some((index, count)) = formula.openers
            && let Some(source) = lender(&replacement, &removed, index)
            && let Some(trimmed) = trim_trailing_chars(&source, count)
        {
            let opening: String = source.text.trim_end().chars().rev().take(count).collect();
            formula.tex.insert_str(0, &opening.chars().rev().collect::<String>());
            formula.x0 = formula.x0.min(trimmed.bbox.x + trimmed.bbox.width);
            replacement[index] = (!trimmed.text.trim().is_empty()).then_some(trimmed);
            removed[index] = true;
        }
        if let Some((index, count)) = formula.closers
            && let Some(source) = lender(&replacement, &removed, index)
            && let Some(trimmed) = trim_leading_chars(&source, count)
        {
            formula.tex.extend(source.text.chars().take(count));
            formula.x1 = formula.x1.max(trimmed.bbox.x);
            replacement[index] = (!trimmed.text.trim().is_empty()).then_some(trimmed);
            removed[index] = true;
        }
        for piece in &formula.members {
            removed[piece.span] = true;
            for &copy in copies.get(&piece.span).into_iter().flatten() {
                removed[copy] = true;
            }
        }
        replacement[formula.anchor_span] = Some(formula.to_span(&spans[formula.anchor_span], delimiters));
    }
    let mut piece_of: Vec<Option<&Piece<'_>>> = vec![None; spans.len()];
    for piece in &pieces {
        piece_of[piece.span] = Some(piece);
    }
    for &index in &refused {
        if replacement[index].is_none()
            && !removed[index]
            && let Some(piece) = piece_of[index]
        {
            replacement[index] = set_apart_among(&spans[index], piece, &every);
        }
    }
    name_kept_radicals(spans, &removed, &mut replacement);
    if formulas.is_empty() && replacement.iter().all(Option::is_none) {
        return None;
    }
    let mut rewritten = Vec::with_capacity(spans.len());
    let mut index_map = Vec::with_capacity(spans.len());
    for (i, span) in spans.iter().enumerate() {
        let kept = match replacement[i].take() {
            Some(merged) => Some(merged),
            None if removed[i] => None,
            None => Some(span.clone()),
        };
        index_map.push(kept.map(|kept| {
            rewritten.push(kept);
            rewritten.len() - 1
        }));
    }
    Some((rewritten, index_map))
}

/// `span` with a space on each side where prose reaches it, so a math glyph kept as source
/// text is never read as part of the word beside it; `None` when no side needs one. Prose
/// runs under the glyph on its line: a span that covers it, as a line of prose does a sum sign
/// drawn between two lines. A smaller prose glyph off the glyph's baseline is its script, not a
/// word beside it (the `þ` under `R` in `R_þ`).
fn set_apart_among(span: &TextSpan, piece: &Piece<'_>, pieces: &Neighbours<'_, '_>) -> Option<TextSpan> {
    let same_line = |other: &Piece<'_>| {
        let rise = (other.base - piece.base).abs();
        let scripts_it = other.size <= piece.size * SCRIPT_SIZE_RATIO && rise > piece.size * ROW_TOLERANCE_EM;
        other.class == Class::Prose && rise <= piece.size * SAME_ROW_EM && !scripts_it
    };
    let reach = piece.size * SAME_ROW_EM;
    let window = (piece.base - reach, piece.base + reach);
    let at = |x: f32| (x - PROBE_SLACK, x + PROBE_SLACK);
    let prose_before = pieces.any(window, at(piece.x0), |other| {
        same_line(other) && other.x0 < piece.x0 && other.x1 > piece.x0
    });
    let prose_after = pieces.any(window, at(piece.x1), |other| {
        same_line(other) && other.x1 > piece.x1 && other.x0 < piece.x1
    });
    let lead = prose_before && !span.text.starts_with(char::is_whitespace);
    let trail = prose_after && !span.text.ends_with(char::is_whitespace);
    if !lead && !trail {
        return None;
    }
    let mut apart = span.clone();
    apart.text = format!(
        "{}{}{}",
        if lead { " " } else { "" },
        span.text,
        if trail { " " } else { "" }
    );
    if lead {
        for offset in &mut apart.inferred_space_offsets {
            *offset += 1;
        }
    }
    apart.char_widths.clear();
    apart.char_x_offsets.clear();
    Some(apart)
}

/// [`set_apart_among`] over unindexed pieces.
#[cfg(test)]
fn set_apart(span: &TextSpan, piece: &Piece<'_>, pieces: &[Piece<'_>]) -> Option<TextSpan> {
    set_apart_among(span, piece, &Neighbours::new(pieces.iter().collect()))
}

/// Each radical sign no formula took, read as `√` rather than the letter of its slot; the
/// whitespace around it stays.
fn name_kept_radicals(spans: &[TextSpan], removed: &[bool], replacement: &mut [Option<TextSpan>]) {
    for (index, span) in spans.iter().enumerate() {
        if !removed[index] && span.text.trim() != RADICAL && is_radical_glyph(&span.font_name, &span.text) {
            let mut kept = replacement[index].take().unwrap_or_else(|| span.clone());
            kept.text = kept.text.replacen(kept.text.trim(), RADICAL, 1);
            kept.inferred_space_offsets.clear();
            replacement[index] = Some(kept);
        }
    }
}

/// `span` without its last `count` characters (after its trailing whitespace), its right edge
/// moved to the end of the glyph before them; `None` when the glyph positions are unknown.
fn trim_trailing_chars(span: &TextSpan, count: usize) -> Option<TextSpan> {
    let kept = span.text.trim_end().chars().count().checked_sub(count)?;
    let mut trimmed = span.clone();
    trimmed.text = span.text.chars().take(kept).collect();
    let byte_len = trimmed.text.len();
    trimmed.inferred_space_offsets.retain(|&offset| offset < byte_len);
    if kept == 0 {
        trimmed.bbox.width = 0.0;
        trimmed.char_widths.clear();
        trimmed.char_x_offsets.clear();
        return Some(trimmed);
    }
    let chars = span.to_chars();
    let last = chars.get(kept - 1)?;
    trimmed.bbox.width = (last.bbox.x + last.bbox.width - span.bbox.x).max(0.0);
    let char_count = span.text.chars().count();
    for positions in [&mut trimmed.char_widths, &mut trimmed.char_x_offsets] {
        if positions.len() == char_count {
            positions.truncate(kept);
        } else {
            positions.clear();
        }
    }
    Some(trimmed)
}

/// `tex` with a space after a leading problem label (`14.`), which would otherwise read as part
/// of the formula (`14.16c^{2}` as the decimal `14.16`).
fn apart_from_label(tex: String, members: &[&Piece<'_>]) -> String {
    let (Some(first), Some(next)) = (members.first(), members.get(1)) else {
        return tex;
    };
    let label = first.text.trim();
    // A label stands a space before its formula; `3.` touching `14` is one decimal.
    let is_label = next.x0 - first.x1 >= first.size * LABEL_GAP_EM
        && label
            .strip_suffix('.')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
    if is_label && tex.len() > label.len() && tex.starts_with(label) {
        format!("{label}\\ {}", &tex[label.len()..])
    } else {
        tex
    }
}

/// `span` without its first `count` characters, its left edge moved to the next glyph;
/// `None` when the glyph positions are unknown.
fn trim_leading_chars(span: &TextSpan, count: usize) -> Option<TextSpan> {
    let chars = span.to_chars();
    let next = chars.get(count)?;
    let bytes = span.text.char_indices().nth(count)?.0;
    let mut trimmed = span.clone();
    trimmed.text = span.text[bytes..].to_owned();
    trimmed.inferred_space_offsets = span
        .inferred_space_offsets
        .iter()
        .filter(|&&offset| offset >= bytes)
        .map(|offset| offset - bytes)
        .collect();
    trimmed.bbox.width = (span.bbox.x + span.bbox.width - next.bbox.x).max(0.0);
    trimmed.bbox.x = next.bbox.x;
    let char_count = span.text.chars().count();
    for positions in [&mut trimmed.char_widths, &mut trimmed.char_x_offsets] {
        if positions.len() == char_count {
            positions.drain(..count);
        } else {
            positions.clear();
        }
    }
    Some(trimmed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Math(MathFont),
    /// Text-font glyphs a formula may hold: digits, brackets, operators, operator names.
    Neutral,
    Prose,
}

/// One upright span with its ink extent and baseline in page space (y grows upward).
#[derive(Debug, Clone, Copy)]
struct Piece<'a> {
    span: usize,
    text: &'a str,
    x0: f32,
    x1: f32,
    base: f32,
    size: f32,
    class: Class,
    /// A radical sign of a TeX extension font, drawn off the axis of the radicand it covers.
    radical: bool,
    /// A tall radical sign, which covers a fraction.
    tall: bool,
    /// The text of the span as read, before a radical sign was named; its class.
    source_text: &'a str,
    source_class: Class,
    /// Drawn in a TeX extension font: a big delimiter, radical, sum or integral.
    extension: bool,
}

impl<'a> Piece<'a> {
    fn new(span: usize, source: &'a TextSpan, baseline: f32) -> Option<Self> {
        let upright = source.rotation_degrees == 0.0 && !source.mirrored && source.wmode == 0;
        let radical = is_radical_glyph(&source.font_name, &source.text);
        let text = if radical { RADICAL } else { source.text.as_str() };
        let geometry_ok = source.font_size.is_finite()
            && source.font_size > 0.0
            && source.bbox.x.is_finite()
            && baseline.is_finite()
            && source.bbox.width.is_finite();
        if !upright || source.rtl_draw_logical || !geometry_ok || text.trim().is_empty() {
            return None;
        }
        let (x0, x1) = ink_extent(source);
        Some(Self {
            span,
            text,
            x0,
            x1,
            base: baseline + source.text_rise * source.font_size,
            size: source.font_size,
            class: classify(text, &source.font_name),
            radical,
            tall: radical && is_tall_radical_slot(&source.text),
            source_text: source.text.as_str(),
            source_class: classify(source.text.as_str(), &source.font_name),
            extension: is_extension_font(&source.font_name),
        })
    }

    fn is_math(&self) -> bool {
        matches!(self.class, Class::Math(_))
    }

    fn font(&self) -> Option<MathFont> {
        match self.class {
            Class::Math(font) => Some(font),
            _ => None,
        }
    }

    /// A glyph that decoded to nothing (an unmapped big delimiter or operator).
    fn is_blank(&self) -> bool {
        self.text.trim().chars().all(is_unmapped)
    }

    /// The piece as main read it: a radical sign is the letter of its slot.
    fn without_radical(mut self) -> Self {
        self.radical = false;
        self.tall = false;
        self.text = self.source_text;
        self.class = self.source_class;
        self
    }

    fn accent(&self) -> Option<&'static str> {
        let mut chars = self.text.trim().chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => accent_command(c),
            _ => None,
        }
    }

    fn top(&self) -> f32 {
        self.base + self.size * ASCENT_EM
    }

    fn bottom(&self) -> f32 {
        self.base - self.size * DESCENT_EM
    }

    fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    /// Horizontal gap to `other`; negative when they overlap.
    fn gap(&self, other: &Piece<'_>) -> f32 {
        self.x0.max(other.x0) - self.x1.min(other.x1)
    }

    fn overlap(&self, x0: f32, x1: f32) -> f32 {
        self.x1.min(x1) - self.x0.max(x0)
    }
}

/// The horizontal extent of a span's visible glyphs, without edge whitespace.
fn ink_extent(span: &TextSpan) -> (f32, f32) {
    let full = (span.bbox.x, span.bbox.x + span.bbox.width);
    let text = span.text.as_str();
    let leading = text.chars().take_while(|c| c.is_whitespace()).count();
    let trailing = text.chars().rev().take_while(|c| c.is_whitespace()).count();
    if leading == 0 && trailing == 0 {
        return full;
    }
    let count = text.chars().count();
    if span.char_widths.len() != count || leading + trailing >= count {
        return full;
    }
    let start = span.bbox.x + span.char_widths[..leading].iter().sum::<f32>();
    let end = start + span.char_widths[leading..count - trailing].iter().sum::<f32>();
    (start, end)
}

fn classify(text: &str, font_name: &str) -> Class {
    if let Some(font) = math_font(font_name) {
        return Class::Math(font);
    }
    if is_neutral(text) { Class::Neutral } else { Class::Prose }
}

/// Text-font content that reads as math: no word except an operator name.
fn is_neutral(text: &str) -> bool {
    if !spells_in_math(text) {
        return false;
    }
    text.split(|c: char| !c.is_ascii_alphabetic())
        .filter(|word| word.len() > 1)
        .all(|word| glyphs::OPERATOR_NAMES.contains(&word) || glyphs::ROMAN_MATH_WORDS.contains(&word))
}

/// Text-font content a formula can spell: digits, ASCII words (`\mathrm{des}`), Greek letters,
/// brackets, operators and punctuation.
fn spells_in_math(text: &str) -> bool {
    const PUNCTUATION: &str = "()[]{}+−-=<>,.;:!/|'′″*·×÷±∓≤≥…⋯⟨⟩∗";
    text.chars().all(|c: char| {
        c.is_ascii_digit()
            || c.is_whitespace()
            || c.is_ascii_alphabetic()
            || PUNCTUATION.contains(c)
            || glyphs::greek_command(c).is_some()
    })
}

/// Each prose piece set as a script of a math glyph taken into the math (`des` of
/// `H^{(g),\mathrm{des}}`, set in a text font): script-size, raised or lowered off the math
/// glyph's baseline, and after it: touching a chain of math script pieces that starts there, or
/// within script reach of a glyph that stands in a formula row ([`in_math_row`]). A lone letter
/// of prose keeps its text script as markup. Only text a formula can spell is taken; any other
/// stays prose, and a formula that leaves it in its extent is refused
/// ([`reliability::holds_every_glyph_among`]).
fn take_text_scripts(pieces: &mut [Piece<'_>]) {
    for index in text_scripts(pieces) {
        pieces[index].class = Class::Neutral;
    }
}

/// Whether `piece` sits where a script of `base` would.
fn is_script_of_base(piece: &Piece<'_>, base: &Piece<'_>) -> bool {
    let rise = (piece.base - base.base).abs();
    piece.size <= base.size * SCRIPT_SIZE_RATIO
        && rise > base.size * ROW_TOLERANCE_EM
        && rise <= base.size * SAME_ROW_EM
        && piece.x0 >= base.x0
}

/// The indices of the prose pieces [`take_text_scripts`] takes. A math glyph's script chain is
/// built only when some prose sits where its script would, and is offered only the prose within
/// its baseline band and reach. The links walked are bounded per page
/// ([`CHAIN_LINKS_PER_PIECE`]); past that a chain ends early.
fn text_scripts(pieces: &[Piece<'_>]) -> Vec<usize> {
    let spellable: Vec<usize> = (0..pieces.len())
        .filter(|&index| pieces[index].class == Class::Prose && spells_in_math(pieces[index].text))
        .collect();
    if spellable.is_empty() {
        return spellable;
    }
    let math = Neighbours::new(pieces.iter().filter(|piece| piece.class != Class::Prose).collect());
    let mut links_left = math.pieces().len().saturating_mul(CHAIN_LINKS_PER_PIECE);
    let prose = Neighbours::new(spellable.iter().map(|&index| &pieces[index]).collect());
    let mut taken = vec![false; spellable.len()];
    for &base in math.pieces() {
        if !base.is_math() || base.is_blank() || !has_free_script(base, &prose, &taken) {
            continue;
        }
        let window = (base.base - base.size * SAME_ROW_EM, base.base + base.size * SAME_ROW_EM);
        let chain = ScriptChain::of(base, &math, &mut links_left);
        let mut in_row = None;
        let reach = chain.frontier() + base.size * CLUSTER_GAP_EM + PROBE_SLACK;
        let _ = prose.visit(window, (base.x0 - PROBE_SLACK, reach), |rank, piece| {
            if !taken[rank] && is_script_of_base(piece, base) {
                let (linked, frontier) = chain.before(piece.x0);
                taken[rank] = piece.x0 - frontier <= base.size * CLUSTER_GAP_EM
                    && (linked || *in_row.get_or_insert_with(|| in_math_row(base, &math)));
            }
            std::ops::ControlFlow::Continue(())
        });
    }
    spellable
        .into_iter()
        .zip(taken)
        .filter_map(|(index, taken)| taken.then_some(index))
        .collect()
}

/// Whether a prose piece not yet taken sits where a script of `base` would. The probe leaves out
/// the base's own line, so the prose of that line is not read.
fn has_free_script(base: &Piece<'_>, prose: &Neighbours<'_, '_>, taken: &[bool]) -> bool {
    let near = base.size * ROW_TOLERANCE_EM;
    let far = base.size * SAME_ROW_EM;
    let right = (base.x0 - PROBE_SLACK, f32::INFINITY);
    [(base.base + near, base.base + far), (base.base - far, base.base - near)]
        .into_iter()
        .any(|window| {
            prose
                .visit(window, right, |rank, piece| {
                    if !taken[rank] && is_script_of_base(piece, base) {
                        std::ops::ControlFlow::Break(())
                    } else {
                        std::ops::ControlFlow::Continue(())
                    }
                })
                .is_break()
        })
}

/// The math script pieces chained one after another from a base.
struct ScriptChain {
    /// How far right the chain reaches before its first link.
    start: f32,
    /// Each link's left edge, ascending, and the chain's reach once it has joined.
    links: Vec<(f32, f32)>,
}

impl ScriptChain {
    /// Each link taken comes out of `links_left`; the chain ends where that runs out.
    fn of(base: &Piece<'_>, math: &Neighbours<'_, '_>, links_left: &mut usize) -> Self {
        let gap = base.size * CLUSTER_GAP_EM;
        let window = (base.base - base.size * SAME_ROW_EM, base.base + base.size * SAME_ROW_EM);
        let start = base.x1 + base.size * (SCRIPT_REACH_EM - CLUSTER_GAP_EM);
        let mut frontier = start;
        let mut links = Vec::new();
        let mut searched = f32::NEG_INFINITY;
        // Each round reads only the pieces the chain has newly grown to reach.
        while *links_left > 0 && frontier + gap > searched {
            let to = frontier + gap;
            let probe = (searched.max(base.x0) - PROBE_SLACK, to + PROBE_SLACK);
            let mut found = math.matching(window, probe, |_, other| {
                other.x0 > searched && other.x0 <= to && is_script_of_base(other, base)
            });
            found.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            for link in found {
                if link.x0 - frontier > gap || *links_left == 0 {
                    break;
                }
                *links_left -= 1;
                count_steps(1);
                frontier = frontier.max(link.x1);
                links.push((link.x0, frontier));
            }
            searched = to;
        }
        Self { start, links }
    }

    fn frontier(&self) -> f32 {
        self.links.last().map_or(self.start, |link| link.1)
    }

    /// Whether any link starts left of `x0`, and how far the links that do reach.
    fn before(&self, x0: f32) -> (bool, f32) {
        let count = self.links.partition_point(|link| link.0 < x0);
        match count.checked_sub(1) {
            Some(last) => (true, self.links[last].1),
            None => (false, self.start),
        }
    }
}

/// Whether another math or neutral glyph (one of `math`) stands on `base`'s baseline within a row
/// gap of it: a formula row, not a lone letter in prose (`m` of `the m<sup>th</sup> degree`).
fn in_math_row(base: &Piece<'_>, math: &Neighbours<'_, '_>) -> bool {
    let tolerance = base.size * ROW_TOLERANCE_EM;
    let window = (base.base - tolerance, base.base + tolerance);
    math.any(window, around(base, base.size * ROW_GAP_EM), |other| {
        other.span != base.span
            && !other.is_blank()
            && (other.base - base.base).abs() <= tolerance
            && other.gap(base) <= base.size * ROW_GAP_EM
    })
}

/// `(4)`, `(2.13)`, `(A.1)`, `(3b)`: a display equation's number, kept outside the math.
pub(crate) fn is_equation_number(text: &str) -> bool {
    let Some(inner) = text.trim().strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) else {
        return false;
    };
    let inner = inner.trim();
    let inner = match inner.strip_prefix(|c: char| c.is_ascii_uppercase()) {
        Some(rest) => rest.strip_prefix('.').unwrap_or(rest),
        None => inner,
    };
    let inner = inner.strip_suffix(|c: char| c.is_ascii_lowercase()).unwrap_or(inner);
    !inner.is_empty()
        && inner
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `(15)`, `14.`, `(2.13)`: a problem or equation label, no part of the formula it stands by.
fn is_problem_label(text: &str) -> bool {
    let text = text.trim();
    is_equation_number(text)
        || text
            .strip_suffix('.')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// One rewritten formula: the spans it replaces and the span it is written in place of.
struct Formula<'a> {
    members: Vec<Piece<'a>>,
    anchor_span: usize,
    display: bool,
    tex: String,
    x0: f32,
    x1: f32,
    base: f32,
    size: f32,
    /// A prose span starting with the closing brackets this formula lacks: (span, count).
    closers: Option<(usize, usize)>,
    /// A prose span ending with the opening brackets this formula lacks: (span, count).
    openers: Option<(usize, usize)>,
}

impl Formula<'_> {
    fn to_span(&self, anchor: &TextSpan, delimiters: Delimiters) -> TextSpan {
        let mut span = anchor.clone();
        span.text = delimiters.wrap(&self.tex, self.display);
        span.inferred_space_offsets.clear();
        span.bbox.x = self.x0;
        span.bbox.y = self.base;
        span.bbox.width = self.x1 - self.x0;
        span.bbox.height = span.bbox.height.max(self.size);
        span.font_size = self.size;
        span.text_rise = 0.0;
        span.char_widths.clear();
        span.char_x_offsets.clear();
        span.ligature_glyph = false;
        span
    }
}

/// The page's body size: its most common text-font size, against which a run of table-cell
/// fragments set at script size is smaller than any formula of the page. The largest prose size
/// is a title's, too large for the comparison. Equal frequencies resolve to the larger size: a
/// `HashMap`'s iteration order is arbitrary, and a page that sets two sizes equally often must
/// still pick one `page_size` on every run.
fn body_size(pieces: &[Piece<'_>]) -> f32 {
    let mut counts: std::collections::HashMap<u32, (usize, f32)> = std::collections::HashMap::new();
    for piece in pieces.iter().filter(|piece| piece.class == Class::Prose) {
        let entry = counts.entry(piece.size.to_bits()).or_insert((0, piece.size));
        entry.0 += 1;
    }
    counts
        .values()
        .max_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .map_or(0.0, |(_, size)| *size)
}

/// The formulas rebuilt from `pieces`, and the spans of the math glyphs of each group whose
/// rebuild was refused: they stay as the source's plain reading, set apart from the prose
/// around them.
fn find_formulas<'a>(pieces: &[Piece<'a>], every: &Neighbours<'_, 'a>) -> (Vec<Formula<'a>>, Vec<usize>) {
    let mut prose: Vec<&Piece<'a>> = pieces.iter().filter(|piece| piece.class == Class::Prose).collect();
    prose.sort_by(|a, b| a.base.total_cmp(&b.base));
    let page_size = body_size(pieces);
    let indexed_prose = Neighbours::new(prose.clone());
    let candidates: Vec<&Piece<'a>> = pieces.iter().filter(|piece| piece.class != Class::Prose).collect();
    let mut formulas = Vec::new();
    let mut refused = Vec::new();
    for component in connected_components(&candidates, &prose) {
        let mut units = split_rows(component);
        while let Some(unit) = units.pop() {
            let unit = match split_stray_rows(unit) {
                Ok(parts) => {
                    units.extend(parts);
                    continue;
                }
                Err(unit) => unit,
            };
            for unit in split_at_prose_among(unit, &indexed_prose) {
                let math_spans: Vec<usize> = unit
                    .iter()
                    .filter(|piece| piece.is_math())
                    .map(|piece| piece.span)
                    .collect();
                match build_formula(unit, &indexed_prose, page_size) {
                    Built::Formula(formula)
                        if holds_every_glyph_among(&formula, every) && !juxtaposes_apart_glyphs(&formula) =>
                    {
                        formulas.push(*formula);
                    }
                    Built::Formula(_) | Built::Refused => refused.extend(math_spans),
                    Built::NotMath => {}
                }
            }
        }
    }
    (formulas, refused)
}

/// What a group of pieces came to.
enum Built<'a> {
    Formula(Box<Formula<'a>>),
    /// A structured group whose geometry cannot be spelled as one formula.
    Refused,
    NotMath,
}

/// Group candidate pieces that sit on one formula row or stack into one formula. A component
/// of more than [`MAX_COMPONENT_PIECES`] is left out.
fn connected_components<'p, 'a>(candidates: &[&'p Piece<'a>], prose: &[&Piece<'a>]) -> Vec<Vec<&'p Piece<'a>>> {
    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|&a, &b| candidates[a].base.total_cmp(&candidates[b].base));
    // A piece's rank in `surroundings.by_base` is its position in `order`.
    let by_base: Vec<&Piece<'a>> = order.iter().map(|&i| candidates[i]).collect();
    let surroundings = Surroundings::new(by_base.clone(), prose.to_vec());
    let adjacent: Vec<bool> = candidates
        .iter()
        .map(|piece| is_prose_adjacent(piece, &surroundings.prose))
        .collect();
    let labels = Neighbours::new(by_base.iter().copied().filter(|piece| is_label_glyph(piece)).collect());
    let bindings: Vec<Option<RowBinding>> = candidates.iter().map(|piece| surroundings.binding(piece)).collect();
    let mut parent: Vec<usize> = (0..candidates.len()).collect();
    // Two pieces link only within LIMIT_EM and ROW_GAP_EM of the larger one's size, so each
    // probe reaches as far as the size of the piece it looks for.
    for (position, &i) in order.iter().enumerate() {
        let piece = candidates[i];
        let probe = |other_size: f32| {
            let size = piece.size.max(other_size);
            let window = (piece.base, piece.base + size * LIMIT_EM + PROBE_SLACK);
            (window, around(piece, size * ROW_GAP_EM))
        };
        let mut near = Vec::new();
        let _ = surroundings.by_base.visit_sized(probe, |rank, _| {
            if rank > position {
                near.push(rank);
            }
            std::ops::ControlFlow::Continue(())
        });
        // Unions in rank order keep each component's root, and so the order of the components.
        near.sort_unstable();
        for rank in near {
            let j = order[rank];
            let row_bound = || {
                adjacent[i]
                    || adjacent[j]
                    || bindings[i].is_some_and(|binding| !binding.reaches_among(candidates[j], &surroundings))
                    || bindings[j].is_some_and(|binding| !binding.reaches_among(candidates[i], &surroundings))
            };
            if linked(candidates[i], candidates[j], row_bound, &surroundings.prose, &labels)
                || stacked_across_operator(candidates[i], candidates[j], &surroundings)
            {
                let (root_i, root_j) = (find(&mut parent, i), find(&mut parent, j));
                parent[root_i] = root_j;
            }
        }
    }
    let roots: Vec<usize> = (0..candidates.len()).map(|i| find(&mut parent, i)).collect();
    let mut sizes = vec![0_usize; candidates.len()];
    for &root in &roots {
        sizes[root] += 1;
    }
    let mut groups: std::collections::BTreeMap<usize, Vec<&'p Piece<'a>>> = std::collections::BTreeMap::new();
    for (&piece, &root) in candidates.iter().zip(&roots) {
        if sizes[root] <= MAX_COMPONENT_PIECES {
            groups.entry(root).or_default().push(piece);
        }
    }
    groups
        .into_values()
        .filter(|group| group.iter().any(|piece| piece.is_math()))
        .collect()
}

fn find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn is_prose_adjacent(piece: &Piece<'_>, prose: &Neighbours<'_, '_>) -> bool {
    let reach = piece.size * SAME_ROW_EM / 2.0;
    let window = (piece.base - reach, piece.base + reach);
    prose.any(window, around(piece, piece.size * PROSE_ADJACENT_EM), |other| {
        (other.base - piece.base).abs() <= reach && piece.gap(other) <= piece.size * PROSE_ADJACENT_EM
    })
}

/// `row_bound`: one of the two belongs to its own row, the line of prose beside it or the
/// row it scripts ([`RowBinding`]) where that row does not reach the other, so it links
/// only to pieces of that row.
fn linked(
    a: &Piece<'_>,
    b: &Piece<'_>,
    row_bound: impl FnOnce() -> bool,
    prose: &Neighbours<'_, '_>,
    labels: &Neighbours<'_, '_>,
) -> bool {
    let size = a.size.max(b.size);
    let rise = (a.base - b.base).abs();
    let gap = a.gap(b);
    if rise <= size * SAME_ROW_EM {
        gap <= size * ROW_GAP_EM && !prose_between(a, b, prose)
    } else if rise <= size * STACK_EM {
        gap <= size * ROW_GAP_EM && !row_bound()
    } else if rise <= size * FRACTION_STACK_EM && stacks_as_one_fraction(a, b) && straddles_a_label(a, b, labels) {
        // An exercise's fraction stretched by tall delimiters: a label at its bar level proves
        // the two parts are one fraction, not two rows of a display one under the other.
        !row_bound()
    } else if rise <= size * LIMIT_EM && a.size.min(b.size) <= size * SCRIPT_SIZE_RATIO {
        gap <= size * STACK_GAP_EM && !row_bound()
    } else {
        false
    }
}

/// Whether two pieces are the upper and lower part of one fraction: they overlap across most of
/// the narrower part and are centred on each other, as a numerator over its denominator is;
/// two lines of a display that merely overlap are not.
fn stacks_as_one_fraction(a: &Piece<'_>, b: &Piece<'_>) -> bool {
    let narrower = a.width().min(b.width());
    if narrower <= 0.0 {
        return false;
    }
    let overlap = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let centre_offset = ((a.x0 + a.x1) - (b.x0 + b.x1)).abs() / 2.0;
    overlap >= narrower * STACK_SHARE && centre_offset <= narrower * STACK_SHARE
}

/// Whether a problem label sits at the bar level between two fraction parts: an exercise number
/// set left of and level with the fraction bar that stretches the stack (Gutenberg 33283 p139's
/// `(18) .`, level with `x^2` over `(x^3-8)(x-2)`). Two rows of a display or of a number column
/// have no exercise number beside them.
fn straddles_a_label(a: &Piece<'_>, b: &Piece<'_>, labels: &Neighbours<'_, '_>) -> bool {
    let mid = (a.base + b.base) / 2.0;
    let tolerance = a.size.max(b.size) * ROW_TOLERANCE_EM;
    let left = a.x0.min(b.x0);
    let left_of_parts = (f32::NEG_INFINITY, left + PROBE_SLACK);
    labels.any((mid - tolerance, mid + tolerance), left_of_parts, |label| {
        label.x1 <= left
    })
}

/// Whether a piece reads as a problem label: an equation number or the punctuation that follows
/// one.
fn is_label_glyph(piece: &Piece<'_>) -> bool {
    let text = piece.text.trim();
    is_equation_number(text) || matches!(text, "." | "," | ";")
}

/// Whether a prose span lies in the horizontal gap between two pieces of one row.
fn prose_between(a: &Piece<'_>, b: &Piece<'_>, prose: &Neighbours<'_, '_>) -> bool {
    if a.gap(b) <= 0.0 {
        return false;
    }
    let (left, right) = (a.x1.min(b.x1), a.x0.max(b.x0));
    let reach = a.size.max(b.size) * PROSE_BAND_EM;
    let window = (a.base.min(b.base) - reach, a.base.max(b.base) + reach);
    prose.any(window, (left - PROBE_SLACK, right + PROBE_SLACK), |other| {
        other.overlap(left, right) > 0.0
            && a.bottom().max(b.bottom()) < other.top()
            && a.top().min(b.top()) > other.bottom()
    })
}

/// Split a component into formulas: an axis row and the scripts and stacked parts that hang
/// off it. A piece covering an axis glyph belongs to another row and starts its own formula,
/// and a script joins only the formula of the glyph it scripts: a stack of fractions read
/// around its numerator row would otherwise take the denominator's exponent (`a_{2}^{2}`). An
/// extension-font glyph (an integral drawn as `Z`) joins only through its limits, so its
/// limits do not wait for it.
fn split_rows<'p, 'a>(component: Vec<&'p Piece<'a>>) -> Vec<Vec<&'p Piece<'a>>> {
    let mut by_base = component.clone();
    by_base.sort_by(|a, b| a.base.total_cmp(&b.base));
    let surroundings = Surroundings::new(by_base, Vec::new());
    let own_base: std::collections::HashMap<usize, usize> = component
        .iter()
        .filter_map(|piece| surroundings.scripted_base(piece).map(|base| (piece.span, base)))
        .filter(|(_, base)| !base.extension)
        .map(|(span, base)| (span, base.span))
        .collect();
    let runs = Runs::of(&component);
    let mut units = Vec::new();
    let mut remaining = component;
    while remaining.iter().any(|piece| piece.is_math() && !piece.is_blank()) {
        let Some(axis) = axis_row(&remaining) else { break };
        let size = axis.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
        let base = axis[0].base;
        let mut unit = axis.clone();
        let covers_axis = |piece: &Piece<'_>| {
            piece.accent().is_none()
                && !piece.radical
                && axis
                    .iter()
                    .any(|glyph| piece.overlap(glyph.x0, glyph.x1) > size * AXIS_OVERLAP_EM)
        };
        let mut changed = true;
        let mut members: std::collections::HashSet<usize> = unit.iter().map(|piece| piece.span).collect();
        let pending: std::collections::HashSet<usize> = remaining.iter().map(|piece| piece.span).collect();
        let by_span: std::collections::HashMap<usize, &Piece<'_>> =
            remaining.iter().map(|piece| (piece.span, *piece)).collect();
        while changed {
            changed = false;
            let others = scripts_of_other_rows(&remaining, &members, size);
            for &piece in &remaining {
                let elsewhere = |other: Option<&usize>| {
                    other.is_some_and(|other| pending.contains(other) && !members.contains(other))
                };
                if members.contains(&piece.span)
                    || covers_axis(piece)
                    || elsewhere(own_base.get(&piece.span))
                    || runs.holds(
                        piece,
                        &by_span,
                        |span| members.contains(&span),
                        |other| covers_axis(other) || elsewhere(own_base.get(&other.span)),
                    )
                    || others.contains(&piece.span)
                    || !hangs_off(piece, &unit, &remaining, base, size)
                {
                    continue;
                }
                members.insert(piece.span);
                unit.push(piece);
                changed = true;
            }
        }
        remaining.retain(|piece| !members.contains(&piece.span));
        units.push(unit);
    }
    units
}

fn contains(group: &[&Piece<'_>], piece: &Piece<'_>) -> bool {
    group.iter().any(|member| std::ptr::eq(*member, piece))
}

/// Split a unit where a word of the page's prose stands inside the formula's row: the row split
/// joins the pieces of two statements across the word (`(11) y = \sqrt[3]{...} = (...). Let
/// z = ...`, where `. Let` is prose on the axis), and a formula cannot hold prose. A word splits
/// the row only with a relation on each side of it, so each half is a statement of its own. Each
/// piece goes with the group whose span holds its centre, and every piece the unit holds stays in
/// its half: a script the row split attached to its base (the inner `3` of `b^{2^{3}}`) must not
/// be dropped, or the shorter formula would state another expression.
fn split_at_prose_among<'p, 'a>(unit: Vec<&'p Piece<'a>>, prose: &Neighbours<'_, 'a>) -> Vec<Vec<&'p Piece<'a>>> {
    let Some(axis) = axis_row(&unit) else {
        return vec![unit];
    };
    let size = unit.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
    let base = axis[0].base;
    let left = unit.iter().map(|piece| piece.x0).fold(f32::INFINITY, f32::min);
    let right = unit.iter().map(|piece| piece.x1).fold(f32::NEG_INFINITY, f32::max);
    let tolerance = size * ROW_TOLERANCE_EM;
    let mut boundaries: Vec<f32> = prose
        .matching(
            (base - tolerance, base + tolerance),
            (left - PROBE_SLACK, right + PROBE_SLACK),
            |_, piece| piece.text.chars().filter(|c| c.is_alphabetic()).count() >= 2,
        )
        .into_iter()
        .map(|piece| (piece.x0 + piece.x1) / 2.0)
        .filter(|&centre| centre > left && centre < right)
        .filter(|&centre| {
            let relation = |piece: &Piece<'_>| piece.text.chars().any(is_relation);
            axis.iter().any(|piece| piece.x1 <= centre && relation(piece))
                && axis.iter().any(|piece| piece.x0 >= centre && relation(piece))
        })
        .collect();
    if boundaries.is_empty() {
        return vec![unit];
    }
    boundaries.sort_by(f32::total_cmp);
    let mut groups: Vec<Vec<&'p Piece<'a>>> = vec![Vec::new(); boundaries.len() + 1];
    for piece in unit {
        let centre = (piece.x0 + piece.x1) / 2.0;
        let group = boundaries.iter().filter(|&&boundary| boundary < centre).count();
        groups[group].push(piece);
    }
    groups.retain(|group| !group.is_empty());
    groups
}

/// [`split_at_prose_among`] over unindexed prose.
#[cfg(test)]
fn split_at_prose<'p, 'a>(unit: Vec<&'p Piece<'a>>, prose: &[&Piece<'a>]) -> Vec<Vec<&'p Piece<'a>>> {
    split_at_prose_among(unit, &Neighbours::new(prose.to_vec()))
}

/// Whether a script-size piece beside a full-size glyph on its own row belongs to that row, not to
/// this unit: the `\epsilon` after the `x` of the `\log^2_\epsilon x` above Gutenberg 33283
/// p161's `(11)` line, which is that row's subscript rather than a limit under the `)` of the line
/// below. A limit cluster holds only script-size glyphs.
fn beside_a_full_size_glyph(piece: &Piece<'_>, remaining: &[&Piece<'_>], size: f32) -> bool {
    piece.size <= size * SCRIPT_SIZE_RATIO
        && remaining.iter().any(|other| {
            other.span != piece.span
                && other.size > size * SCRIPT_SIZE_RATIO
                && (other.base - piece.base).abs() <= piece.size * SAME_ROW_EM
                && piece.gap(other) <= size * CLUSTER_GAP_EM
        })
}

/// Whether script-size `piece`, off this unit's axis, is a script of a full-size glyph of
/// another row instead: on that glyph's baseline and right after it, as the exponent of the
/// line below is when exercises are set one per line (`(a-5b)^2` under `(a+3b)^2`).
fn scripts_another_row(
    piece: &Piece<'_>,
    remaining: &[&Piece<'_>],
    members: &std::collections::HashSet<usize>,
    size: f32,
) -> bool {
    piece.size <= size * SCRIPT_SIZE_RATIO
        && remaining.iter().any(|other| {
            !members.contains(&other.span)
                && !other.is_blank()
                && other.size >= size * SCRIPT_SIZE_RATIO
                && piece.base > other.base + size * STRUCTURE_OFFSET_EM
                && piece.base - other.base <= other.size * SAME_ROW_EM
                && piece.x0 >= other.x0
                && piece.x0 - other.x1 <= size * SCRIPT_REACH_EM
        })
}

/// The script-size pieces that script a full-size glyph of another row ([`scripts_another_row`]),
/// with every script-size piece chained after one of them on its baseline: the `.3` after the
/// `+0` of an exponent `+0.3` belongs to the same row as the `+0`. A piece, seed or chained,
/// that scripts a member of the unit being built more closely than it touches the other row stays
/// with the unit.
fn scripts_of_other_rows(
    remaining: &[&Piece<'_>],
    members: &std::collections::HashSet<usize>,
    size: f32,
) -> std::collections::HashSet<usize> {
    let script = |piece: &Piece<'_>| piece.size <= size * SCRIPT_SIZE_RATIO && !members.contains(&piece.span);
    let unit_reach = |piece: &Piece<'_>| {
        remaining
            .iter()
            .filter(|member| members.contains(&member.span) && !member.is_blank())
            .filter(|member| (piece.base - member.base).abs() <= member.size * SAME_ROW_EM)
            .map(|member| piece.gap(member))
            .fold(f32::INFINITY, f32::min)
    };
    // How far a seed stands from the glyph of the other row it scripts.
    let seed_gap = |piece: &Piece<'_>| {
        remaining
            .iter()
            .filter(|other| {
                !members.contains(&other.span)
                    && !other.is_blank()
                    && other.size >= size * SCRIPT_SIZE_RATIO
                    && piece.base > other.base + size * STRUCTURE_OFFSET_EM
                    && piece.base - other.base <= other.size * SAME_ROW_EM
                    && piece.x0 >= other.x0
            })
            .map(|other| piece.gap(other))
            .fold(f32::INFINITY, f32::min)
    };
    let mut queue: Vec<&Piece<'_>> = remaining
        .iter()
        .copied()
        .filter(|piece| {
            script(piece)
                && scripts_another_row(piece, remaining, members, size)
                && unit_reach(piece) >= seed_gap(piece)
        })
        .collect();
    let mut found: std::collections::HashSet<usize> = queue.iter().map(|piece| piece.span).collect();
    while let Some(anchor) = queue.pop() {
        for &piece in remaining {
            if script(piece)
                && !found.contains(&piece.span)
                && piece.x0 >= anchor.x0
                && (piece.base - anchor.base).abs() <= size * ROW_TOLERANCE_EM
                && piece.gap(anchor) <= size * CLUSTER_GAP_EM
                && unit_reach(piece) >= piece.gap(anchor)
            {
                found.insert(piece.span);
                queue.push(piece);
            }
        }
    }
    found
}

/// Whether `piece` attaches to a formula whose axis is at `base`.
fn hangs_off(piece: &Piece<'_>, unit: &[&Piece<'_>], remaining: &[&Piece<'_>], base: f32, size: f32) -> bool {
    let rise = (piece.base - base).abs();
    let near = |reach: f32| unit.iter().any(|member| piece.gap(member) <= size * reach);
    if piece.is_blank() {
        return rise <= size * LIMIT_EM && near(LIMIT_EM);
    }
    if rise <= size * STACK_EM {
        return near(LIMIT_EM);
    }
    let scripts_member = unit.iter().any(|member| {
        !member.is_blank()
            && (piece.base - member.base).abs() <= member.size * SAME_ROW_EM
            && piece.gap(member) <= size * SCRIPT_REACH_EM
    });
    if scripts_member {
        return true;
    }
    let is_limit = piece.size <= size * SCRIPT_SIZE_RATIO && rise <= size * LIMIT_EM;
    is_limit
        && !beside_a_full_size_glyph(piece, remaining, size)
        && unit.iter().any(|member| {
            (member.base - base).abs() <= size * AXIS_MEMBER_EM && piece.gap(member) <= size * STACK_GAP_EM
        })
}

/// The row a formula is built around: one holding a relation, else the widest.
fn axis_row<'p, 'a>(pieces: &[&'p Piece<'a>]) -> Option<Vec<&'p Piece<'a>>> {
    let on_axis = |piece: &Piece<'_>| !piece.is_blank() && !piece.radical;
    let size = pieces
        .iter()
        .filter(|piece| on_axis(piece))
        .map(|piece| piece.size)
        .fold(0.0_f32, f32::max);
    let full: Vec<&'p Piece<'a>> = pieces
        .iter()
        .copied()
        .filter(|piece| on_axis(piece) && piece.size >= size * SCRIPT_SIZE_RATIO)
        .collect();
    let lines = rows(&full, size);
    let ranks: Vec<(bool, bool, f32)> = (0..lines.len()).map(|index| row_rank(&lines, index, size)).collect();
    let best =
        (0..lines.len()).max_by(|&a, &b| ranks[a].partial_cmp(&ranks[b]).unwrap_or(std::cmp::Ordering::Equal))?;
    lines.into_iter().nth(best)
}

/// How well a row anchors a formula: whether it holds a relation, whether it is the line of
/// operators between two lines of fractions, and its width.
fn row_rank(lines: &[Vec<&Piece<'_>>], index: usize, size: f32) -> (bool, bool, f32) {
    let row = &lines[index];
    let relation = row
        .iter()
        .any(|piece| piece.accent().is_none() && piece.text.chars().any(is_relation));
    let (x0, x1) = (
        row.iter().map(|piece| piece.x0).fold(f32::INFINITY, f32::min),
        row.iter().map(|piece| piece.x1).fold(f32::NEG_INFINITY, f32::max),
    );
    let neighbour = |other: Option<&Vec<&Piece<'_>>>| {
        other.is_some_and(|other| {
            (other[0].base - row[0].base).abs() <= size * LIMIT_EM
                && other.iter().any(|piece| piece.overlap(x0, x1) > 0.0)
        })
    };
    let operator_line = row
        .iter()
        .any(|piece| !piece.text.trim().is_empty() && piece.text.trim().chars().all(|c| matches!(c, '×' | '÷')));
    let below = index.checked_sub(1).and_then(|below| lines.get(below));
    let above = lines.get(index + 1);
    let label_axis = is_label_line(row)
        && below
            .zip(above)
            .is_some_and(|(below, above)| stacks_beside(row, below, above));
    let joins_fractions =
        (operator_line || is_operator_line(row) || label_axis) && neighbour(below) && neighbour(above);
    (relation, joins_fractions, row.iter().map(|piece| piece.width()).sum())
}

/// A row of only a problem label (`(15)`, `9.`) and closing punctuation: set level with the
/// fraction bar of the exercise beside it, it is that fraction's axis, not a script of a part.
fn is_label_line(row: &[&Piece<'_>]) -> bool {
    row.iter().any(|piece| is_problem_label(piece.text))
        && row.iter().all(|piece| {
            let text = piece.text.trim();
            piece.class == Class::Neutral && (is_problem_label(text) || matches!(text, "." | "," | ";"))
        })
}

/// Whether `above` and `below` stand as one fraction's parts beside the label of `row`: both
/// right of the label, overlapping across half the narrower part, and centred on each other,
/// as a numerator over its denominator is; two lines of a display beside a centred equation
/// number are not.
fn stacks_beside(row: &[&Piece<'_>], below: &[&Piece<'_>], above: &[&Piece<'_>]) -> bool {
    let extent = |pieces: &[&Piece<'_>]| {
        (
            pieces.iter().map(|piece| piece.x0).fold(f32::INFINITY, f32::min),
            pieces.iter().map(|piece| piece.x1).fold(f32::NEG_INFINITY, f32::max),
        )
    };
    let label_end = row.iter().map(|piece| piece.x1).fold(f32::INFINITY, f32::min);
    stacks_beside_label(label_end, extent(below), extent(above))
}

/// [`stacks_beside`] for the extents of the two parts and the right edge of the label.
fn stacks_beside_label(label_end: f32, below: (f32, f32), above: (f32, f32)) -> bool {
    let narrower = (below.1 - below.0).min(above.1 - above.0);
    let overlap = below.1.min(above.1) - below.0.max(above.0);
    below.0.min(above.0) >= label_end
        && overlap >= narrower * STACK_SHARE
        && ((below.0 + below.1) / 2.0 - (above.0 + above.1) / 2.0).abs() <= narrower * STACK_SHARE
}

/// Group pieces into rows of one baseline, bottom to top.
fn rows<'p, 'a>(pieces: &[&'p Piece<'a>], size: f32) -> Vec<Vec<&'p Piece<'a>>> {
    let mut sorted = pieces.to_vec();
    sorted.sort_by(|a, b| a.base.total_cmp(&b.base));
    let mut rows: Vec<Vec<&'p Piece<'a>>> = Vec::new();
    for piece in sorted {
        match rows.last_mut() {
            Some(row) if (row[0].base - piece.base).abs() <= size * ROW_TOLERANCE_EM => row.push(piece),
            _ => rows.push(vec![piece]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }
    rows
}

fn build_formula<'a>(members: Vec<&Piece<'a>>, prose: &Neighbours<'_, 'a>, page_size: f32) -> Built<'a> {
    let built = |result: Result<Option<Formula<'a>>, ()>| match result {
        Ok(formula) => Some(formula.map_or(Built::NotMath, |formula| Built::Formula(Box::new(formula)))),
        Err(()) => None,
    };
    let radicals = members.iter().any(|piece| piece.radical);
    if let Some(result) = built(build_formula_inner(&mut members.clone(), prose, page_size)) {
        return result;
    }
    if !radicals {
        return Built::Refused;
    }
    // The radical could not be read (its radicand is not drawn): read the group as main did,
    // with the sign as the letter of its slot, rather than lose a formula main published.
    let plain: Vec<Piece<'a>> = members.iter().map(|piece| (**piece).without_radical()).collect();
    built(build_formula_inner(&mut plain.iter().collect(), prose, page_size)).unwrap_or(Built::Refused)
}

/// Whether the TeX of a formula with a radical sign can be trusted: no script without a base,
/// which marks rows already mixed; no sign left bare or empty (a sign alone in a script or a
/// fraction part has no radicand); and every script-size piece over the left half of a sign (its
/// degree) written as a sign's degree, not hung on a glyph beside it.
fn radical_tex_is_sound(tex: &str, members: &[&Piece<'_>]) -> bool {
    if tex.contains("{}_") || tex.contains("{}^") || tex.contains("\\sqrt{}") {
        return false;
    }
    if tex
        .match_indices("\\sqrt")
        .any(|(at, sign)| !tex[at + sign.len()..].starts_with(['{', '[']))
    {
        return false;
    }
    let signs_with_degree = members
        .iter()
        .filter(|sign| sign.radical)
        .filter(|sign| {
            members.iter().any(|piece| {
                !piece.radical
                    && piece.size <= sign.size * SCRIPT_SIZE_RATIO
                    && piece.x1 > sign.x0
                    && piece.x0 < sign.x0 + sign.width() / 2.0
                    && (piece.base - sign.base).abs() <= sign.size * SAME_ROW_EM * 2.0
            })
        })
        .count();
    tex.matches("\\sqrt[").count() >= signs_with_degree
}

/// Whether `members` hang a problem number on the axis as a script: a full-size label line
/// (`(18)`, `9.`) set above or below an expression rather than beside it. No script is as
/// large as its base, so the group is not one formula. Only a line that reads as a label is
/// refused: a line of operator signs is a big operator's limit or bracket piece, and another
/// line of the page (`− 3` of an exercise above) is text the row split left in this unit.
fn hangs_a_label_line(members: &[&Piece<'_>], axis: &[&Piece<'_>], size: f32) -> bool {
    let axis_base = axis.first().map_or(0.0, |piece| piece.base);
    let mut lines: Vec<Vec<&Piece<'_>>> = Vec::new();
    let mut full: Vec<&Piece<'_>> = members
        .iter()
        .copied()
        .filter(|piece| {
            !piece.is_blank()
                && piece.accent().is_none()
                && !piece.radical
                && piece.size > size * SCRIPT_SIZE_RATIO
                && (piece.base - axis_base).abs() > size * OFF_AXIS_EM
        })
        .collect();
    full.sort_by(|a, b| a.base.total_cmp(&b.base).then(a.x0.total_cmp(&b.x0)));
    for piece in full {
        match lines.last_mut() {
            Some(line)
                if (piece.base - line[0].base).abs() <= size * ROW_TOLERANCE_EM
                    && piece.gap(line[line.len() - 1]) <= size * CLUSTER_GAP_EM =>
            {
                line.push(piece);
            }
            _ => lines.push(vec![piece]),
        }
    }
    lines.iter().any(|line| {
        line.iter()
            .map(|piece| piece.text.trim().chars().filter(|c| !is_unmapped(*c)).count())
            .sum::<usize>()
            >= 2
            && is_label_line(line)
    })
}

/// Whether the group cannot be one formula: it hangs a problem number on its axis as a script
/// ([`hangs_a_label_line`]), or it is a run of table-cell fragments set at script size around a
/// lone sign (`{}_{1}-` of a `1/2` cell) that carries no operand of its own, so its TeX would
/// invent a formula from scraps. A script-size group whose axis holds only signs and punctuation
/// is still a formula when its fraction parts carry an operand
/// (`-\frac{2}{4}=-\frac{13}{26}.`): `tex` is the group's rebuilt TeX, which names those parts.
fn is_unspellable(members: &[&Piece<'_>], axis: &[&Piece<'_>], size: f32, page_size: f32, tex: &str) -> bool {
    let unspelled_by_the_axis = size <= page_size * SCRIPT_SIZE_RATIO
        && !axis.iter().any(|piece| spells_an_operand(piece))
        && !(tex.contains("\\frac") && members.iter().any(|piece| spells_an_operand(piece)));
    hangs_a_label_line(members, axis, size) || unspelled_by_the_axis
}

/// The group's rebuilt `tex`, or `Err(())` when a refusal rule rejects it: a label line hung on
/// the axis or a script-size group with no operand ([`is_unspellable`]), then TeX that
/// [`publishable_tex`] will not publish.
fn vetted_tex(
    members: &[&Piece<'_>],
    axis: &[&Piece<'_>],
    size: f32,
    page_size: f32,
    tex: String,
) -> Result<String, ()> {
    if is_unspellable(members, axis, size, page_size, &tex) {
        return Err(());
    }
    publishable_tex(&tex).ok_or(())
}

/// Whether `piece` carries a letter, digit or Greek letter: an operand of the formula rather
/// than a sign or a delimiter.
fn spells_an_operand(piece: &Piece<'_>) -> bool {
    piece
        .text
        .chars()
        .any(|c| !is_unmapped(c) && (c.is_alphanumeric() || glyphs::greek_command(c).is_some()) && !is_mark(c))
}

fn build_formula_inner<'a>(
    members: &mut Vec<&Piece<'a>>,
    prose: &Neighbours<'_, 'a>,
    page_size: f32,
) -> Result<Option<Formula<'a>>, ()> {
    members.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    while members
        .last()
        .is_some_and(|piece| piece.class == Class::Neutral && is_equation_number(piece.text))
    {
        members.pop();
    }
    while is_trailing_note_mark(members) {
        members.pop();
    }
    if !has_math_evidence(members) {
        return Ok(None);
    }
    let size = members.iter().map(|piece| piece.size).fold(0.0_f32, f32::max);
    let x0 = members.iter().map(|piece| piece.x0).fold(f32::INFINITY, f32::min);
    let x1 = members.iter().map(|piece| piece.x1).fold(f32::NEG_INFINITY, f32::max);
    let top = members
        .iter()
        .map(|piece| piece.top())
        .fold(f32::NEG_INFINITY, f32::max);
    let bottom = members.iter().map(|piece| piece.bottom()).fold(f32::INFINITY, f32::min);
    let band = size * PROSE_BAND_EM;
    let beside = size * PROSE_DISTANCE_EM + PROBE_SLACK;
    let display = !prose.any((bottom - band, top + band), (x0 - beside, x1 + beside), |other| {
        other.bottom() < top && other.top() > bottom && other.x0.max(x0) - other.x1.min(x1) < size * PROSE_DISTANCE_EM
    });
    let structured = has_structure(members, size);
    let related = members.iter().any(|piece| piece.text.chars().any(is_relation));
    let operated = related || members.iter().any(|piece| piece.text.chars().any(is_operator));
    if !structured && !(display && operated) {
        return Ok(None);
    }
    if !structured && !related && (only_operator_glyphs(members) || reads_as_numeric_row(members)) {
        return Ok(None);
    }
    let Some(axis) = axis_row(members) else {
        return Ok(None);
    };
    let Some(tex) = group_tex(members, 0).map(|tex| apart_from_label(tex, members)) else {
        return Err(());
    };
    let tex = vetted_tex(members, &axis, size, page_size, tex)?;
    if members.iter().any(|piece| piece.radical) && !radical_tex_is_sound(&tex, members) {
        return Err(());
    }
    let Some(anchor) = axis.iter().min_by(|a, b| a.x0.total_cmp(&b.x0)) else {
        return Ok(None);
    };
    if tex.is_empty() {
        return Ok(None);
    }
    let closers = (!display)
        .then(|| missing_closers(members, prose, x1, anchor.base, size))
        .flatten();
    let openers = (!display)
        .then(|| missing_openers(members, prose, x0, anchor.base, size))
        .flatten();
    Ok(Some(Formula {
        closers,
        openers,
        anchor_span: anchor.span,
        base: anchor.base,
        members: members.iter().map(|piece| **piece).collect(),
        display,
        tex,
        x0,
        x1,
        size,
    }))
}
