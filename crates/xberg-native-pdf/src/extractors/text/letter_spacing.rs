//! Letter spacing that a producer draws with one `TJ` offset after every letter (#6197).

use super::adaptive_spacing::TjPull;
use super::advance::shown_codes;
use super::*;

/// Fewest gaps between two letters that must share one offset to show letter spacing.
const MIN_SPACED_LETTER_GAPS: usize = 3;

/// How far from the common offset, in thousandths of an em, a gap can lie and still be that offset:
/// kerning pairs and rounding move it a little.
const LETTER_SPACING_SLACK: f32 = 40.0;

/// Widest letter spacing, in thousandths of an em, of an array that draws its own space glyphs.
const MAX_LETTER_SPACING_WITH_SPACES: f32 = 500.0;

/// Widest letter spacing, in thousandths of an em, of an array with no space glyph. Nothing else tells
/// spaced letters from a row of one-letter words there, and a word gap is seldom narrower than this.
const MAX_LETTER_SPACING_WITHOUT_SPACES: f32 = 200.0;

/// What one code of a shown string draws.
enum Shown {
    Space,
    Letter,
    Other,
}

/// The gaps between neighbouring visible glyphs of an array, where each string draws one at most.
#[derive(Default)]
struct GlyphGaps {
    /// Each gap with no space glyph in it, and whether letters stand on both its sides.
    gaps: Vec<(f32, bool)>,
    /// Whether a space glyph stands between two visible glyphs.
    has_space: bool,
}

impl<'doc> TextExtractor<'doc> {
    /// The letter spacing, in thousandths of an em, that the offsets of `array` put after every glyph;
    /// else 0.
    ///
    /// A heading can be spaced with `[(T) -150 (A) -150 (B) ...]`. Each offset alone is past the
    /// word-boundary threshold, but all of them together are letter spacing, and a word gap is what an
    /// offset adds to it. The array must draw glyph by glyph, and of its gaps that are no wider than the
    /// letter spacing, three in four must be the same: wider gaps are word gaps. An array under a negative
    /// `Tc` is judged as written (#3960). A positive `Tc` counts towards the widest letter spacing. ~keep
    pub(super) fn tj_letter_spacing(&self, array: &[TextElement], pull: TjPull) -> f32 {
        let state = self.state_stack.current();
        let tracking = state.char_space * 1000.0 / state.font_size;
        if !(tracking >= 0.0 && tracking.is_finite())
            || pull.tracking > 0.0
            || state.text_wmode != 0
            || matches!(state.render_mode, 3 | 7)
        {
            return 0.0;
        }
        let Some(GlyphGaps { gaps, has_space }) = self.glyph_gaps(array) else {
            return 0.0;
        };
        if gaps.len() < MIN_SPACED_LETTER_GAPS {
            return 0.0;
        }
        let mut sorted: Vec<f32> = gaps.iter().map(|(gap, _)| *gap).collect();
        sorted.sort_by(f32::total_cmp);
        // Wider gaps are more negative, so the upper median leaves a tie to the narrower gap. ~keep
        let common = sorted[sorted.len() / 2];
        let widest = if has_space {
            MAX_LETTER_SPACING_WITH_SPACES
        } else {
            MAX_LETTER_SPACING_WITHOUT_SPACES
        };
        if common > self.calculate_adaptive_tj_threshold() || tracking - common > widest {
            return 0.0;
        }
        let (mut judged, mut same, mut same_letters) = (0usize, 0usize, 0usize);
        for (gap, letters) in gaps {
            if gap < common - LETTER_SPACING_SLACK {
                continue;
            }
            judged += 1;
            if gap <= common + LETTER_SPACING_SLACK {
                same += 1;
                same_letters += usize::from(letters);
            }
        }
        if same_letters >= MIN_SPACED_LETTER_GAPS && same_letters * 2 >= same && same * 4 >= judged * 3 {
            -common
        } else {
            0.0
        }
    }

    /// The glyph gaps of `array`; `None` when a string draws several visible glyphs or several offsets make
    /// one gap. ~keep
    fn glyph_gaps(&self, array: &[TextElement]) -> Option<GlyphGaps> {
        let font = self.cached_current_font.as_deref()?;
        let mut found = GlyphGaps::default();
        // Whether the last visible glyph is a letter, and the gap after it so far. ~keep
        let mut previous: Option<bool> = None;
        let (mut gap, mut space_in_gap, mut after_offset) = (0.0, false, false);
        for element in array {
            let text = match element {
                TextElement::Offset(offset) if *offset == 0.0 => continue,
                TextElement::Offset(offset) => {
                    if after_offset || !offset.is_finite() {
                        return None;
                    }
                    after_offset = true;
                    gap = *offset;
                    continue;
                }
                TextElement::String(text) => text,
            };
            let mut visible = 0;
            for (code, _) in shown_codes(text, Some(font)) {
                after_offset = false;
                let letter = match shown(font, code) {
                    Shown::Space => {
                        space_in_gap = true;
                        continue;
                    }
                    Shown::Letter => true,
                    Shown::Other => false,
                };
                visible += 1;
                if visible > 1 {
                    return None;
                }
                if let Some(previous) = previous {
                    if space_in_gap {
                        found.has_space = true;
                    } else {
                        found.gaps.push((gap, previous && letter));
                    }
                }
                previous = Some(letter);
                (gap, space_in_gap) = (0.0, false);
            }
        }
        Some(found)
    }
}

/// What `code` of `font` draws. ~keep
fn shown(font: &FontInfo, code: u32) -> Shown {
    font.with_char_to_unicode(code, |text| match text {
        Some(text) if !text.is_empty() && text.chars().all(char::is_whitespace) => Shown::Space,
        Some(text) if !text.is_empty() && text.chars().all(char::is_alphabetic) => Shown::Letter,
        _ => Shown::Other,
    })
}

/// What `gap`, the glyph gap of one offset, adds to the letter spacing `letters` of its array. A gap
/// that is the letter spacing adds nothing, whatever its rounding. ~keep
pub(super) fn gap_past_letter_spacing(gap: f32, letters: f32) -> f32 {
    let past = gap + letters;
    if past.abs() <= LETTER_SPACING_SLACK { 0.0 } else { past }
}
