//! The text placed from another PDF that a page shows and that a read of the page does not give.
//!
//! A read keeps or drops a `/PlacedPDF` region as a whole. A second reader of the same bytes
//! judges each glyph of such a region by what the page shows. Its words that the first read does
//! not hold at the same place are the added text. The first read does not change.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use crate::error::Result;
use crate::extractors::TextExtractor;
use crate::geometry::Rect;
use crate::layout::{TextChar, TextSpan};
use crate::optional_content::ExcludedLayers;

use super::{MutexExt, PdfDocument, ReadingOrder};

mod angled;
mod single_space;

use angled::{AngledGlyphs, Baseline};

/// Two glyphs are at one place if their left edges differ by at most this part of the text height, or
/// by half the width of the narrower glyph.
const SAME_PLACE_SHARE: f32 = 0.25;
/// Baseline tolerance in points for small or non-upright glyphs.
const SAME_BASELINE: f32 = 1.0;
const LARGE_UPRIGHT_BASELINE_SHARE: f32 = 0.1;
// The widened search covers at most twelve rounded row bins.
const MAX_UPRIGHT_BASELINE: f32 = 5.0;
impl PdfDocument {
    /// The spans of placed text that page `page_index` shows, cut to the words that the text of the
    /// page does not hold, in the order of the read from top to bottom.
    pub fn shown_placed_spans(&self, page_index: usize) -> Result<Vec<TextSpan>> {
        // Never hold the snapshot lock while parsing or calling an interrupt callback.
        let (generation, cached) = {
            let state = self.shown_reader_state.lock_or_recover();
            (state.generation, state.reader.clone())
        };
        // Do not construct a reader with an unauthenticated handler.
        if self.is_encrypted_unreadable() || !self.page_holds_placed_tag(page_index)? {
            return Ok(Vec::new());
        }
        let hidden_layers = crate::optional_content::compute_default_off_layers(self);
        let (held, held_spans) = self.glyphs_of_the_page(page_index, hidden_layers.clone())?;
        let reader = match cached {
            Some(reader) => reader,
            None => {
                let Some(reader) = self.new_shown_reader() else {
                    return Ok(Vec::new());
                };
                let reader: std::sync::Arc<PdfDocument> = reader.into();
                let mut state = self.shown_reader_state.lock_or_recover();
                if state.generation != generation {
                    return Ok(Vec::new());
                }
                if let Some(existing) = &state.reader {
                    let existing = std::sync::Arc::clone(existing);
                    drop(state);
                    drop(reader);
                    existing
                } else {
                    state.reader = Some(std::sync::Arc::clone(&reader));
                    reader
                }
            }
        };
        let shown = reader.extract_spans_filtered_with_reading_order_with_layers(
            page_index,
            ReadingOrder::TopToBottom,
            hidden_layers,
            HashSet::new(),
        )?;
        let (left, bottom, right, top) = self.get_page_visible_box(page_index)?;
        let page = Rect::new(
            left.min(right),
            bottom.min(top),
            (right - left).abs(),
            (top - bottom).abs(),
        );
        // The read of the page can print placed text that the judged read rejects. What it prints is
        // never added, whatever layer drew it.
        let additions = spans_not_held(&shown, &held, &held_spans, &page);
        // A state change during either read makes this pair inconsistent. Do not publish it.
        if self.shown_reader_state.lock_or_recover().generation != generation {
            return Ok(Vec::new());
        }
        Ok(additions)
    }

    /// Drop the cached snapshot after a change to the state it copies. Readers already in use
    /// retain their own snapshot and reject its results if this generation has changed.
    pub(super) fn invalidate_shown_reader(&self) {
        let old = {
            let mut state = self.shown_reader_state.lock_or_recover();
            state.generation = state.generation.wrapping_add(1);
            state.reader.take()
        };
        drop(old);
    }

    /// The places of the glyphs that the read of the page gives. A glyph at one of them is not added.
    fn glyphs_of_the_page(&self, page_index: usize, hidden_layers: ExcludedLayers) -> Result<(Glyphs, Vec<TextSpan>)> {
        let spans = self.extract_spans_filtered_with_reading_order_with_layers(
            page_index,
            ReadingOrder::TopToBottom,
            hidden_layers.clone(),
            HashSet::new(),
        )?;
        let chars = self.extract_chars_impl(page_index, hidden_layers, HashSet::new())?;
        Ok((Glyphs::of(&spans).with_chars(&chars, &spans), spans))
    }

    /// Whether the content of the page, or a form that it names, holds a `/PlacedPDF` tag.
    fn page_holds_placed_tag(&self, page_index: usize) -> Result<bool> {
        let limits = self.limits();
        limits.check_interrupt()?;
        let content = self.get_page_content_data(page_index)?;
        let holds_tag = TextExtractor::has_placed_tag(&content, limits.max_operators, limits.interrupt());
        limits.check_interrupt()?;
        if holds_tag {
            return Ok(true);
        }
        let resources = self.get_page_resources_shared(page_index)?;
        TextExtractor::forms_hold_the_tag(self, &content, &resources)
    }

    fn new_shown_reader(&self) -> Option<Box<PdfDocument>> {
        let reader = PdfDocument::from_bytes_with_limits(self.source_bytes.clone(), self.limits().clone()).ok()?;
        reader.ensure_encryption_initialized().ok()?;
        *crate::cache::MutexExt::lock_or_recover(&reader.encryption_handler) =
            crate::cache::MutexExt::lock_or_recover(&self.encryption_handler).clone();
        reader.set_keep_white_text(self.keep_white_text.load(Ordering::Relaxed));
        *reader.erase_regions.lock_or_recover() = self.erase_regions.lock_or_recover().clone();
        reader.placed_text_by_visibility.store(true, Ordering::Relaxed);
        Some(Box::new(reader))
    }
}

/// The places of the glyphs of a read, by character and by baseline.
#[derive(Default)]
struct Glyphs {
    places: HashMap<(char, i32), Vec<GlyphPlace>>,
    quarter_turns: HashMap<(QuarterTurn, char, i32), Vec<QuarterTurnPlace>>,
    angled: AngledGlyphs,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum QuarterTurn {
    Positive,
    Negative,
}

impl QuarterTurn {
    fn of(span: &TextSpan) -> Option<Self> {
        let turn = Self::from_rotation(span.rotation_degrees)?;
        (span.wmode == 0 && !span.mirrored && span.page_rotation_applied == 0).then_some(turn)
    }

    fn from_rotation(degrees: f32) -> Option<Self> {
        match crate::extractors::text::snap_run_angle(degrees) {
            90.0 => Some(Self::Positive),
            -90.0 => Some(Self::Negative),
            _ => None,
        }
    }

    fn sign(self) -> f32 {
        match self {
            Self::Positive => 1.0,
            Self::Negative => -1.0,
        }
    }

    fn glyph_x(glyph: &TextChar) -> f32 {
        // Rect stores the left edge even when a signed advance moves backward.
        glyph.bbox.x - glyph.advance_width.min(0.0)
    }

    fn anchor_piece(self, span: &TextSpan, bbox: Rect, first_x: f32) -> Rect {
        let advance = first_x - span.bbox.x;
        Rect::new(
            span.bbox.x,
            span.bbox.y + self.sign() * advance,
            bbox.width,
            bbox.height,
        )
    }

    /// Project the centre of a word in the flattened run frame into page space.
    fn page_centre(self, span: &TextSpan, bbox: &Rect) -> (f32, f32) {
        let centre = bbox.center();
        (
            span.bbox.x - self.sign() * (centre.y - span.bbox.y),
            span.bbox.y + self.sign() * (centre.x - span.bbox.x),
        )
    }

    fn place(self, span: &TextSpan, glyph: &TextChar) -> QuarterTurnPlace {
        let sign = self.sign();
        // The span origin is in page space. to_chars places its advances on a
        // flattened x axis, so project the origin and add only that local offset.
        QuarterTurnPlace {
            along: sign * span.bbox.y + (Self::glyph_x(glyph) - span.bbox.x),
            across: -sign * span.bbox.x,
            width: glyph.bbox.width,
        }
    }
}

struct QuarterTurnPlace {
    along: f32,
    across: f32,
    width: f32,
}

struct GlyphPlace {
    x: f32,
    y: f32,
    width: f32,
    large_upright_height: f32,
}

fn upright_span(span: &TextSpan) -> bool {
    span.bbox.height.is_finite()
        && span.rotation_degrees == 0.0
        && span.wmode == 0
        && !span.mirrored
        && !crate::text::bidi::looks_rtl(&span.text)
}

fn large_upright_span(span: &TextSpan) -> bool {
    span.font_size > 10.0 && upright_span(span)
}

fn baseline_reach(height: f32) -> f32 {
    (height * LARGE_UPRIGHT_BASELINE_SHARE).clamp(SAME_BASELINE, MAX_UPRIGHT_BASELINE)
}

impl Glyphs {
    fn of(spans: &[TextSpan]) -> Self {
        let mut places = Self::default();
        for span in spans {
            let large_upright = large_upright_span(span);
            let quarter_turn = QuarterTurn::of(span).filter(|_| !crate::text::bidi::looks_rtl(&span.text));
            let baseline = Baseline::of(span);
            for glyph in span.to_chars() {
                if let Some(baseline) = &baseline {
                    places.angled.push(baseline, &glyph);
                }
                places.push(&glyph, large_upright);
                if let Some(turn) = quarter_turn {
                    places.push_quarter_turn(turn, glyph.char, turn.place(span, &glyph));
                }
            }
        }
        places
    }

    fn push(&mut self, glyph: &TextChar, large_upright: bool) {
        let bbox = &glyph.bbox;
        self.places
            .entry((glyph.char, bbox.y.round() as i32))
            .or_default()
            .push(GlyphPlace {
                x: bbox.x,
                y: bbox.y,
                width: bbox.width,
                large_upright_height: if large_upright { bbox.height } else { 0.0 },
            });
    }

    fn push_quarter_turn(&mut self, turn: QuarterTurn, character: char, place: QuarterTurnPlace) {
        self.quarter_turns
            .entry((turn, character, place.across.floor() as i32))
            .or_default()
            .push(place);
    }

    /// The char read supplies exact kerned positions but carries no writing-mode marker.
    fn with_chars(mut self, chars: &[TextChar], spans: &[TextSpan]) -> Self {
        // Bidi processing can reverse a whole mixed run and clear its advances. Use the raw
        // glyph origins for its Latin text only where the held spans confirm quarter-turn geometry.
        let ranges = mixed_quarter_turn_ranges(spans);
        for glyph in chars {
            self.push(glyph, false);
            if !glyph.char.is_ascii_alphanumeric() || ranges.0.is_empty() {
                continue;
            }
            let Some(turn) = QuarterTurn::from_rotation(glyph.rotation_degrees) else {
                continue;
            };
            let sign = turn.sign();
            let along = sign * glyph.origin_y;
            let across = -sign * glyph.origin_x;
            let width = glyph.advance_width.abs();
            if !along.is_finite() || !across.is_finite() || !width.is_finite() || width == 0.0 {
                continue;
            }
            if !glyph
                .matrix
                .is_some_and(|[a, b, c, d, ..]| b * sign > 0.0 && c * sign < 0.0 && a * d - b * c > 0.0)
            {
                continue;
            }
            if let Some(place) = ranges.place(turn, glyph, width) {
                self.push_quarter_turn(turn, glyph.char, place);
            }
        }
        self
    }

    fn holds(&self, character: char, bbox: &Rect, large_upright: bool) -> bool {
        let height = if large_upright { bbox.height } else { 0.0 };
        let reach = baseline_reach(height);
        // Round the endpoints: half-integer ties on either side of zero
        // can be an extra bin apart, even within the exact distance limit.
        let mut rows = ((bbox.y - reach).round() as i32)..=((bbox.y + reach).round() as i32);
        let least = (bbox.height * SAME_PLACE_SHARE).max(1.0);
        rows.any(|near| {
            self.places.get(&(character, near)).is_some_and(|places| {
                places.iter().any(|place| {
                    // Two drawings of one glyph that overlap by half the width of the narrower one are
                    // one glyph to a reader.
                    let reach = least.max(bbox.width.min(place.width) * 0.5);
                    let baseline = baseline_reach(height.min(place.large_upright_height));
                    (place.x - bbox.x).abs() <= reach && (place.y - bbox.y).abs() <= baseline
                })
            })
        })
    }

    fn holds_quarter_turn(&self, turn: QuarterTurn, span: &TextSpan, glyph: &TextChar) -> bool {
        let place = turn.place(span, glyph);
        let row = place.across.floor() as i32;
        let least = (glyph.bbox.height * SAME_PLACE_SHARE).max(1.0);
        (row.saturating_sub(1)..=row.saturating_add(1)).any(|near| {
            self.quarter_turns.get(&(turn, glyph.char, near)).is_some_and(|places| {
                places.iter().any(|held| {
                    let reach = least.max(place.width.min(held.width) * 0.5);
                    (place.along - held.along).abs() <= reach && (place.across - held.across).abs() <= SAME_BASELINE
                })
            })
        })
    }
}

/// Index mixed-script spans by their signed page y. Raw glyphs can drift across
/// the snapped baseline near a quadrant, so their x alone is not a stable key.
#[derive(Default)]
struct MixedQuarterTurns(HashMap<QuarterTurn, Vec<MixedQuarterTurnRange>>);

struct MixedQuarterTurnRange {
    along: f32,
    across: f32,
    end: f32,
    max_end: f32,
}

impl MixedQuarterTurns {
    fn place(&self, turn: QuarterTurn, glyph: &TextChar, width: f32) -> Option<QuarterTurnPlace> {
        // Bound work on crowded or overlapping pages. If the search cannot be completed,
        // abstain instead of guessing which span owns the glyph.
        const MAX_CANDIDATES: usize = 64;
        let ranges = self.0.get(&turn)?;
        let sign = turn.sign();
        let raw_along = sign * glyph.origin_y;
        let (sin, cos) = glyph.rotation_degrees.to_radians().sin_cos();
        let mut index = ranges.partition_point(|range| range.along <= raw_along + SAME_BASELINE);
        let mut checked = 0;
        let mut found: Option<QuarterTurnPlace> = None;
        while index > 0 && ranges[index - 1].max_end >= raw_along - SAME_BASELINE {
            if checked == MAX_CANDIDATES {
                return None;
            }
            checked += 1;
            index -= 1;
            let range = &ranges[index];
            if range.end < raw_along - SAME_BASELINE {
                continue;
            }
            let dx = glyph.origin_x + sign * range.across;
            let dy = glyph.origin_y - sign * range.along;
            let along = dx * cos + dy * sin;
            let across = -dx * sin + dy * cos;
            if across.abs() > SAME_BASELINE || along < -SAME_BASELINE || along > range.end - range.along + SAME_BASELINE
            {
                continue;
            }
            let place = QuarterTurnPlace {
                along: range.along + along,
                across: range.across,
                width,
            };
            if let Some(previous) = &found {
                if (previous.along - place.along).abs() > SAME_BASELINE
                    || (previous.across - place.across).abs() > SAME_BASELINE
                {
                    return None;
                }
            } else {
                found = Some(place);
            }
        }
        found
    }
}

/// Prefix maxima let each raw glyph find possible spans without scanning the page.
fn mixed_quarter_turn_ranges(spans: &[TextSpan]) -> MixedQuarterTurns {
    let mut ranges = MixedQuarterTurns::default();
    for span in spans {
        let Some(turn) = QuarterTurn::of(span).filter(|_| crate::text::bidi::looks_rtl(&span.text)) else {
            continue;
        };
        let along = turn.sign() * span.bbox.y;
        let across = -turn.sign() * span.bbox.x;
        let end = along + span.bbox.width;
        if along.is_finite() && across.is_finite() && end.is_finite() && end > along {
            ranges.0.entry(turn).or_default().push(MixedQuarterTurnRange {
                along,
                across,
                end,
                max_end: end,
            });
        }
    }
    for intervals in ranges.0.values_mut() {
        intervals.sort_unstable_by(|left, right| left.along.total_cmp(&right.along));
        let mut max_end = f32::NEG_INFINITY;
        for range in intervals {
            max_end = max_end.max(range.end);
            range.max_end = max_end;
        }
    }
    ranges
}

/// Whether a word centre in page coordinates lies on the visible page.
fn centre_is_on((x, y): (f32, f32), page: &Rect) -> bool {
    x >= page.x && x <= page.x + page.width && y >= page.y && y <= page.y + page.height
}

/// Only project a quarter-turn run when its glyph advances are available. Otherwise
/// `to_chars` can synthesize uniform widths, which do not establish page positions.
fn has_run_advances(span: &TextSpan, glyphs: &[TextChar]) -> bool {
    let count = glyphs.len();
    let widths = span.char_widths.len() == count && span.char_widths.iter().all(|width| width.is_finite());
    // Match the offset acceptance used by TextSpan::to_chars.
    let offsets = span.char_x_offsets.len() == count
        && span
            .char_x_offsets
            .iter()
            .all(|&x| x.is_finite() && x >= span.bbox.x - 0.5 && x <= span.bbox.x + span.bbox.width + 0.5);
    span.bbox.x.is_finite()
        && span.bbox.y.is_finite()
        && span.bbox.width.is_finite()
        && span.bbox.height.is_finite()
        && (widths || offsets)
        && glyphs.iter().all(|glyph| {
            glyph.bbox.x.is_finite()
                && glyph.bbox.y.is_finite()
                && glyph.bbox.width.is_finite()
                && glyph.bbox.height.is_finite()
        })
}

/// The spans of `spans` cut to their words on `page` of which most glyphs are not in `held`. A span that
/// keeps each word is returned as it is. Words that follow each other in a span stay in one piece, with
/// the whitespace between them.
fn spans_not_held(spans: &[TextSpan], held: &Glyphs, held_spans: &[TextSpan], page: &Rect) -> Vec<TextSpan> {
    let spaced = single_space::held_words(spans, held_spans);
    let mut kept = Vec::new();
    // Text of size 0 paints nothing. ~keep
    for (span_index, span) in spans.iter().enumerate().filter(|(_, span)| span.bbox.height > 0.0) {
        let glyphs = span.to_chars();
        let large_upright = large_upright_span(span);
        let quarter_turn = QuarterTurn::of(span).filter(|_| !crate::text::bidi::looks_rtl(&span.text));
        let baseline = span.text.is_ascii().then(|| Baseline::of(span)).flatten();
        let page_turn = quarter_turn.filter(|_| has_run_advances(span, &glyphs));
        // The glyph ranges of the words, and whether each is kept. ~keep
        let mut words: Vec<(usize, usize, bool)> = Vec::new();
        let mut start = None;
        for index in 0..=glyphs.len() {
            let inside = glyphs.get(index).is_some_and(|glyph| !glyph.char.is_whitespace());
            match (start, inside) {
                (None, true) => start = Some(index),
                (Some(from), false) => {
                    let run = &glyphs[from..index];
                    let new = run
                        .iter()
                        .filter(|glyph| {
                            let already_held = match (quarter_turn, &baseline) {
                                (Some(turn), _) => held.holds_quarter_turn(turn, span, glyph),
                                (None, Some(baseline)) => held.angled.holds(baseline, glyph),
                                (None, None) => held.holds(glyph.char, &glyph.bbox, large_upright),
                            };
                            !already_held
                        })
                        .count();
                    let bbox = run
                        .iter()
                        .map(|glyph| glyph.bbox)
                        .reduce(|one, other| one.union(&other));
                    let on_page = bbox.is_some_and(|bbox| {
                        let centre = if let Some(turn) = page_turn {
                            turn.page_centre(span, &bbox)
                        } else if let Some(baseline) = &baseline {
                            baseline.page_centre(&bbox)
                        } else {
                            let centre = bbox.center();
                            (centre.x, centre.y)
                        };
                        centre_is_on(centre, page)
                    });
                    words.push((
                        from,
                        index,
                        new * 2 > run.len() && on_page && !spaced.contains(&(span_index, from)),
                    ));
                    start = None;
                }
                _ => {}
            }
        }
        if words.is_empty() || words.iter().all(|word| !word.2) {
            continue;
        }
        if words.iter().all(|word| word.2) {
            kept.push(span.clone());
            continue;
        }
        let count = glyphs.len();
        for group in words.chunk_by(|one, other| one.2 == other.2).filter(|group| group[0].2) {
            let range = group[0].0..group[group.len() - 1].1;
            let Some(bbox) = glyphs[range.clone()]
                .iter()
                .map(|glyph| glyph.bbox)
                .reduce(|one, other| one.union(&other))
            else {
                continue;
            };
            let mut piece = span.clone();
            piece.text = glyphs[range.clone()].iter().map(|glyph| glyph.char).collect();
            let first_x = QuarterTurn::glyph_x(&glyphs[range.start]);
            piece.bbox = match (quarter_turn, &baseline) {
                (Some(turn), _) => turn.anchor_piece(span, bbox, first_x),
                (None, Some(baseline)) => baseline.anchor_piece(bbox),
                (None, None) => bbox,
            };
            if span.char_widths.len() == count {
                piece.char_widths = span.char_widths[range.clone()].to_vec();
            } else {
                piece.char_widths.clear();
            }
            if span.char_x_offsets.len() == count {
                piece.char_x_offsets = if quarter_turn.is_some() {
                    glyphs[range]
                        .iter()
                        .map(|glyph| piece.bbox.x + (QuarterTurn::glyph_x(glyph) - first_x))
                        .collect()
                } else {
                    span.char_x_offsets[range].to_vec()
                };
            } else {
                piece.char_x_offsets.clear();
            }
            kept.push(piece);
        }
    }
    kept
}

#[cfg(test)]
mod quarter_turn_tests {
    use super::*;

    #[test]
    fn retained_quarter_turn_suffix_uses_its_drawn_origin() {
        let span = |text: &str, y, angle| TextSpan {
            text: text.into(),
            bbox: Rect::new(500.0, y, text.len() as f32 * 4.0, 10.0),
            char_widths: vec![4.0; text.len()],
            font_size: 10.0,
            rotation_degrees: angle,
            ..Default::default()
        };
        let page = Rect::new(0.0, 0.0, 700.0, 700.0);
        for sign in [1.0, -1.0] {
            let held_spans = [span("ALPHA", 300.0, sign * 90.0)];
            let shown_origin = 300.0 + sign * 1.5;
            for offsets in [
                vec![],
                vec![
                    500.0, 504.0, 508.0, 512.0, 516.0, 520.0, 523.0, 526.0, 530.0, 535.0, 540.0,
                ],
            ] {
                let expected_advance = offsets.get(6).map_or(24.0, |first| first - 500.0);
                let mut shown = [span("ALPHA BRAVO", shown_origin, sign * 90.0)];
                shown[0].char_x_offsets = offsets;
                let kept = spans_not_held(&shown, &Glyphs::of(&held_spans), &held_spans, &page);
                assert_eq!(kept.len(), 1);
                assert_eq!(kept[0].text, "BRAVO");
                assert_eq!(kept[0].bbox.x, 500.0);
                assert_eq!(kept[0].bbox.y, shown_origin + sign * expected_advance);
                if !shown[0].char_x_offsets.is_empty() {
                    assert_eq!(kept[0].char_x_offsets, [500.0, 503.0, 507.0, 512.0, 517.0]);
                    assert_eq!(kept[0].to_chars()[1].bbox.x, 503.0);
                }
            }
        }
    }

    #[test]
    fn a_quarter_turn_suffix_starts_at_its_first_glyph_after_backward_advances() {
        let page = Rect::new(0.0, 0.0, 700.0, 700.0);
        for sign in [1.0, -1.0] {
            let held_spans = [TextSpan {
                text: "ALPHA".into(),
                bbox: Rect::new(500.0, 300.0, 20.0, 10.0),
                char_widths: vec![4.0; 5],
                font_size: 10.0,
                rotation_degrees: sign * 90.0,
                ..Default::default()
            }];
            let shown = [TextSpan {
                text: "ALPHA BRAVO".into(),
                bbox: Rect::new(500.0, 300.0, 26.0, 10.0),
                char_widths: vec![4.0, 4.0, 4.0, 4.0, 4.0, 4.0, -2.0, -2.0, -2.0, 4.0, 4.0],
                ..held_spans[0].clone()
            }];
            let kept = spans_not_held(&shown, &Glyphs::of(&held_spans), &held_spans, &page);
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].text, "BRAVO");
            assert_eq!(kept[0].bbox.y, 300.0 + sign * 24.0);
            assert_eq!(kept[0].to_chars()[3].bbox.x, 494.0);
        }
    }

    #[test]
    fn near_quarter_turn_raw_glyphs_follow_the_mixed_span_baseline() {
        for angle in [88.0_f32, 92.0, -88.0, -92.0] {
            let sign = angle.signum();
            let held_spans = [TextSpan {
                text: "ALPHA אבג".into(),
                bbox: Rect::new(500.1, 300.0, 120.0, 10.0),
                rotation_degrees: sign * 90.0,
                ..Default::default()
            }];
            let (sin, cos) = angle.to_radians().sin_cos();
            // The final glyph has drifted several page-x bins from the snapped origin.
            let distance = 100.0;
            let x = 500.1 + distance * cos;
            let y = 300.0 + distance * sin;
            let raw = TextChar {
                char: 'A',
                origin_x: x,
                origin_y: y,
                rotation_degrees: angle,
                advance_width: 6.0,
                matrix: Some([cos, sin, -sin, cos, x, y]),
                ..Default::default()
            };
            let held = Glyphs::default().with_chars(&[raw], &held_spans);
            for (x, turn, expected) in [
                (500.1, sign * 90.0, true),
                (503.1, sign * 90.0, false),
                (500.1, -sign * 90.0, false),
            ] {
                let shown = TextSpan {
                    text: "A".into(),
                    bbox: Rect::new(x, 300.0 + sign * distance, 6.0, 10.0),
                    char_widths: vec![6.0],
                    rotation_degrees: turn,
                    ..Default::default()
                };
                let quadrant = QuarterTurn::of(&shown).expect("quarter turn");
                assert_eq!(
                    held.holds_quarter_turn(quadrant, &shown, &shown.to_chars()[0]),
                    expected,
                    "angle={angle} x={x} turn={turn}"
                );
            }
        }
    }

    #[test]
    fn a_quarter_turn_word_requires_a_majority_of_new_glyphs() {
        let span = |text: &str| TextSpan {
            text: text.into(),
            bbox: Rect::new(500.0, 300.0, text.len() as f32 * 2.78, 10.0),
            char_widths: vec![2.78; text.len()],
            rotation_degrees: 90.0,
            ..Default::default()
        };
        let held = [span("I")];
        let glyphs = Glyphs::of(&held);
        let page = Rect::new(0.0, 0.0, 600.0, 800.0);
        for (text, expected) in [("I", 0), ("II", 0), ("III", 1)] {
            assert_eq!(
                spans_not_held(&[span(text)], &glyphs, &held, &page).len(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn quarter_turn_glyph_lookup_keeps_across_and_direction_separate() {
        let span = |x, rotation_degrees| TextSpan {
            text: "Ho".into(),
            bbox: Rect::new(x, 300.0, 13.0, 10.0),
            font_size: 10.0,
            rotation_degrees,
            ..Default::default()
        };
        let held = Glyphs::of(&[span(500.0, 90.0)]);
        for (x, rotation, expected) in [(500.5, 90.0, true), (501.5, 90.0, false), (500.0, -90.0, false)] {
            let shown = span(x, rotation);
            let turn = QuarterTurn::of(&shown).expect("eligible horizontal quarter turn");
            assert!(
                shown
                    .to_chars()
                    .iter()
                    .all(|glyph| held.holds_quarter_turn(turn, &shown, glyph) == expected)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_lookup_covers_rounding_across_zero() {
        for (height, offset, large) in [(10.0, 0.5, false), (30.0, 1.5, true), (50.0, 2.5, true)] {
            let below = TextSpan {
                text: "H".into(),
                bbox: Rect::new(0.0, -offset, 12.0, height),
                font_size: height,
                ..Default::default()
            };
            let above = Rect::new(0.0, offset, 12.0, height);
            let held = Glyphs::of(&[below]);
            assert!(held.holds('H', &above, large));
        }
    }
}

#[cfg(test)]
mod page_membership_tests {
    use super::*;

    fn span(text: &str, x: f32, y: f32, angle: f32, advance: f32) -> TextSpan {
        let count = text.chars().count();
        TextSpan {
            text: text.into(),
            bbox: Rect::new(x, y, count as f32 * advance, 10.0),
            char_widths: vec![advance; count],
            font_size: 10.0,
            rotation_degrees: angle,
            ..Default::default()
        }
    }

    fn additions(shown: TextSpan) -> Vec<TextSpan> {
        spans_not_held(&[shown], &Glyphs::default(), &[], &Rect::new(0.0, 0.0, 100.0, 100.0))
    }

    #[test]
    fn quarter_turn_word_centres_follow_the_page_axis() {
        for (y, angle) in [(80.0, 90.0), (20.0, -90.0)] {
            let kept = additions(span("WORD WORD", 30.0, y, angle, 8.0));
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].text, "WORD");
        }

        // A flattened box is outside the right edge, but the turned word is on-page.
        let kept = additions(span("WORD", 102.0, 30.0, 90.0, 8.0));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "WORD");
        // Conversely, the flattened box overlaps the page at the left edge.
        assert!(additions(span("WORD", -12.0, 50.0, -90.0, 8.0)).is_empty());
    }

    #[test]
    fn eligible_angled_word_centres_follow_the_baseline() {
        for (y, angle) in [(92.0, 6.0), (-2.0, -6.0)] {
            assert!(additions(span("WORD", 20.0, y, angle, 20.0)).is_empty());
        }
        let kept = additions(span("WORD", 20.0, 50.0, 6.0, 20.0));
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "WORD");
    }

    #[test]
    fn missing_advances_and_vertical_writing_keep_the_existing_membership_rule() {
        let mut unknown = span("WORD", 102.0, 30.0, 90.0, 8.0);
        unknown.char_widths.clear();
        assert!(additions(unknown).is_empty());

        let mut vertical = span("WORD", 102.0, 30.0, 90.0, 8.0);
        vertical.wmode = 1;
        assert!(additions(vertical).is_empty());
    }
}
