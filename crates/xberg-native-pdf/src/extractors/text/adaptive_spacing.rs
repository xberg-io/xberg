//! Adaptive TJ-threshold estimation from the page's gap distribution.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;

pub(super) const TJ_OFFSET_HISTORY_LIMIT: usize = 10_000;

/// Share of a monospace glyph cell a `TJ` offset after it must reach to be a word gap.
const MONOSPACE_WORD_GAP_CELLS: f32 = 0.5;

/// Fewest glyphs a `/Widths` array must give one advance for its font to count as monospace. A
/// figures-only subset of a proportional face (ten tabular digits and a few signs) stays under it.
const MIN_ONE_ADVANCE_GLYPHS: usize = 32;

/// Whether a simple font's `/Widths` give at least [`MIN_ONE_ADVANCE_GLYPHS`] glyphs, every one
/// of them the same advance.
fn has_one_glyph_advance(font: &FontInfo) -> bool {
    let Some(widths) = font.widths.as_deref() else {
        return false;
    };
    let mut drawn = widths.iter().copied().filter(|width| *width > 0.0);
    let Some(first) = drawn.next() else {
        return false;
    };
    let mut count = 1;
    for width in drawn {
        if (width - first).abs() > 0.5 {
            return false;
        }
        count += 1;
    }
    count >= MIN_ONE_ADVANCE_GLYPHS
}

#[cfg(test)]
thread_local! {
    /// Array elements the `TJ` scans below visited on this thread, for tests that bound their work.
    pub(super) static TJ_SCAN_STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count one array element a `TJ` scan visits.
fn scan_step() {
    #[cfg(test)]
    TJ_SCAN_STEPS.with(|steps| steps.set(steps.get() + 1));
}

/// Fewest single-glyph strings followed by an offset that show an array takes back a negative `Tc`.
const MIN_COMPENSATED_BOUNDARIES: usize = 3;

/// Narrowest positive `Tc`, in thousandths of an em, that can be the word gap of an array.
const MIN_WORD_GAP_TRACKING: f32 = 200.0;

/// Fewest offsets that take back a positive `Tc` to show that it is the word gap of an array.
const MIN_TRACKING_OFFSETS: usize = 3;

/// Smallest negative offset, in thousandths of an em, that jumps to another column.
const COLUMN_JUMP: f32 = 2000.0;

/// How far from the full `Tc`, as a share of it, an offset that takes it back can lie: it also kerns.
const TRACKING_OFFSET_SLACK: f32 = 0.1;

/// The string drawn just before the element at `index` of `array`, when that element is a nonzero
/// offset and only zero offsets and empty strings stand between them: the offset is the first to move
/// the pen after the last glyph of that string.
fn glyph_before_offset(array: &[TextElement], index: usize) -> Option<&[u8]> {
    if !matches!(array.get(index), Some(TextElement::Offset(offset)) if *offset != 0.0) {
        return None;
    }
    match array[..index].iter().rev().find(|element| {
        scan_step();
        match element {
            TextElement::Offset(offset) => *offset != 0.0,
            TextElement::String(text) => !text.is_empty(),
        }
    })? {
        TextElement::String(text) => Some(text),
        TextElement::Offset(_) => None,
    }
}

/// The glyph boundaries of `array` (the boundaries inside each string, and each glyph followed by an
/// offset), and the offsets that follow a single-glyph string.
fn glyph_boundaries(array: &[TextElement]) -> (usize, Vec<f32>) {
    let mut boundaries = 0usize;
    let mut compensated: Vec<f32> = Vec::new();
    for (index, element) in array.iter().enumerate() {
        match element {
            TextElement::String(text) => boundaries += text.len().saturating_sub(1),
            TextElement::Offset(offset) => {
                if let Some(glyph) = glyph_before_offset(array, index) {
                    boundaries += 1;
                    if glyph.len() == 1 && offset.is_finite() {
                        compensated.push(*offset);
                    }
                }
            }
        }
    }
    (boundaries, compensated)
}

/// The index of the lead offset of `array`: its first element that moves the pen, when that is an
/// offset, the first move of the pen after the glyph a previous operator drew last.
pub(super) fn lead_offset_index(array: &[TextElement]) -> Option<usize> {
    let index = array.iter().position(|element| {
        scan_step();
        match element {
            TextElement::Offset(offset) => *offset != 0.0,
            TextElement::String(text) => !text.is_empty(),
        }
    })?;
    matches!(array[index], TextElement::Offset(_)).then_some(index)
}

/// Whether the last element of `array` that moves the pen is a glyph.
pub(super) fn tj_ends_with_glyph(array: &[TextElement]) -> bool {
    matches!(
        array.iter().rev().find(|element| match element {
            TextElement::Offset(offset) => *offset != 0.0,
            TextElement::String(text) => !text.is_empty(),
        }),
        Some(TextElement::String(_))
    )
}

/// The `Tc`, in thousandths of an em, that a `TJ` array takes back.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct TjPull {
    /// Taken back by the first nonzero offset after a glyph of the array.
    pub(super) glyph: f32,
    /// Taken back by the lead offset, when it follows the last glyph of an earlier `Tj` or `TJ`.
    pub(super) lead: f32,
    /// The index of the lead offset in the array.
    pub(super) lead_index: Option<usize>,
    /// A positive `Tc` as wide as a word gap that the offsets take back between the letters of a
    /// word ([`TextExtractor::tj_taken_back_tracking`]), or 0.
    pub(super) tracking: f32,
    /// The letter spacing that the offsets put after every glyph ([`TextExtractor::tj_letter_spacing`]),
    /// or 0.
    pub(super) letters: f32,
}

/// A pull an array took back, with the `Tc` and font size it was taken back under. ~keep
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TjPullCarry {
    char_space: f32,
    font_size: f32,
}

impl<'doc> TextExtractor<'doc> {
    /// Whether the `TJ` offset at `index` of `array`, past the word-boundary threshold, is letter
    /// spacing inside a word of a monospace face: it follows a visible glyph of that face and is
    /// narrower than half its cell.
    ///
    /// A monospace word gap is a whole cell, but tracked small caps in a monospace face set their
    /// letters a fraction of a cell apart: FIPS 197 p38 draws `[(O)-150 (T)]` in NimbusMonL, a
    /// 0.15 em gap past the -120 default, so `ROTWORD()` read as `RO TWO R D()` while p37 draws
    /// the same gap with `Td` and reads it whole (#3550). That subset neither sets the FixedPitch
    /// flag nor has a monospace name, so a face whose `/Widths` give every glyph one advance is
    /// monospace here too. ~keep
    pub(super) fn is_monospace_letter_spacing(&self, array: &[TextElement], index: usize, offset: f32) -> bool {
        let state = self.state_stack.current();
        if state.render_mode == 3 || state.render_mode == 7 {
            return false;
        }
        let Some(font) = state.font_name.as_ref().and_then(|name| self.fonts.get(name)) else {
            return false;
        };
        // Type0 codes span several bytes, and Type3 widths are in glyph space, not thousandths of an em.
        if matches!(font.subtype.as_str(), "Type0" | "Type3") {
            return false;
        }
        let Some(TextElement::String(previous)) = index.checked_sub(1).and_then(|previous| array.get(previous)) else {
            return false;
        };
        let Some(&code) = previous.last() else {
            return false;
        };
        let cell = font.get_glyph_width(u16::from(code));
        if !cell.is_finite() || cell <= 0.0 || -offset >= cell * MONOSPACE_WORD_GAP_CELLS {
            return false;
        }
        let traits = self.font_provenance_cache.name_traits(font);
        if traits.glyphless {
            return false;
        }
        font.flags.is_some_and(|flags| flags & 1 != 0) || traits.monospace || has_one_glyph_advance(font)
    }

    /// The pull of a negative `Tc` on each glyph, in thousandths of an em, when the offsets of `array`
    /// take it back glyph by glyph; else 0. Its `lead` is the pull a lead offset takes back.
    ///
    /// `Tc` moves the pen after every glyph (ISO 32000-1 §9.4.4), so a `TJ` offset that follows a glyph
    /// leaves the offset plus that pull between the glyph edges. InDesign sets tracked text as `-1 Tc`
    /// with an adjustment after every glyph, near -120, that puts the letters back together, so
    /// `probni` read as `pr obni` when the adjustment alone was judged (#3960). Negatively tracked text
    /// without such adjustments, a headline at -80 tracking or whole words with a word gap between them,
    /// draws its word gaps as offsets the pull shrinks, and every letter inside a word string still
    /// carries the full pull, so those gaps must be judged as written. The pull therefore counts only
    /// when the array adjusts glyph by glyph: of its glyph boundaries (the boundaries inside each string,
    /// and each glyph followed by an offset) at least [`MIN_COMPENSATED_BOUNDARIES`] and at least half
    /// are a single-glyph string followed by an offset, and at least a third of those offsets cancel
    /// the pull, lying within half the pull of taking it back exactly. Offsets that merely move the pen
    /// forward, small kerns or wide word gaps, are no such evidence. The share is a third, not a
    /// majority, because the adjustments also carry the justification and kerning: the issue's array
    /// cancels the pull at 13 of its 20 glyphs, and a short word can show a single cancelling glyph
    /// among small kerns, as `[(p) -20 (r) -125 (o) -13 (b)]` at `-1 Tc` does. Type0 codes span several bytes, so a composite font's array is judged as written. A
    /// positive `Tc` spaces every letter alike, so the gap a word boundary adds to it is the offset
    /// alone.
    ///
    /// A producer can break one tracked line into several arrays, at a font change mid-word or a
    /// fallback glyph, and an array of one or two glyphs has too few boundaries to qualify (#3967). An
    /// accepted pull is therefore carried within the `BT` under the same `Tc` and font size: an array
    /// whose glyph boundaries are all single-glyph strings followed by an offset needs no minimum count,
    /// and a lead offset that follows the last glyph of the previous `Tj` or `TJ` takes it back. The
    /// font is no part of the key: the pull is `Tc` over the font size, whatever the face, and a font
    /// change is the break the carry bridges. Whatever shows the text is not adjusted glyph by glyph
    /// ends the carry: an array whose glyph boundaries do not qualify, a `Tj`, `'` or `"` of several glyphs, an
    /// array under a `Tc` of 0 or more, in a composite font or replaced by `/ActualText`. ~keep
    pub(super) fn tj_compensated_pull(&mut self, array: &[TextElement]) -> TjPull {
        let state = self.state_stack.current();
        let key = TjPullCarry {
            char_space: state.char_space,
            font_size: state.font_size,
        };
        let pull = -state.char_space * 1000.0 / state.font_size;
        if state.char_space >= 0.0 || state.font_size <= 0.0 || !pull.is_finite() {
            self.tj_pull_carry = None;
            let pull = TjPull {
                tracking: self.tj_taken_back_tracking(array),
                ..TjPull::default()
            };
            return TjPull {
                letters: self.tj_letter_spacing(array, pull),
                ..pull
            };
        }
        let simple_font = state
            .font_name
            .as_ref()
            .and_then(|name| self.fonts.get(name))
            .is_some_and(|font| font.subtype != "Type0");
        let carried = self.tj_pull_carry == Some(key);
        let lead = if carried && self.glyph_pen == Some((state.text_matrix, state.char_space)) {
            pull
        } else {
            0.0
        };
        let mut result = TjPull {
            glyph: 0.0,
            lead,
            lead_index: lead_offset_index(array),
            tracking: 0.0,
            letters: 0.0,
        };
        if !simple_font {
            self.tj_pull_carry = None;
            return result;
        }
        let (boundaries, compensated) = glyph_boundaries(array);
        let enough = compensated.len() >= MIN_COMPENSATED_BOUNDARIES && compensated.len() * 2 >= boundaries;
        let all_carried = carried && !compensated.is_empty() && compensated.len() == boundaries;
        let cancelling = compensated
            .iter()
            .filter(|offset| (-1.5 * pull..=-0.5 * pull).contains(*offset))
            .count();
        let accepted = (enough || all_carried) && cancelling * 3 >= compensated.len();
        if boundaries > 0 {
            self.tj_pull_carry = accepted.then_some(key);
        }
        if accepted {
            result.glyph = pull;
        }
        result
    }

    /// The positive `Tc`, in thousandths of an em, that `array` uses as its word gap; else 0.
    ///
    /// Some producers set `Tc` to the word gap and take it back after each letter that continues a
    /// word, `0.3071 Tc [(=1)301.2(6)-36.1(c)305.4(o)301.2(m)309(-)] TJ` for `=16 com-`. The word
    /// gap is then the place with no such offset, and chart ticks `0 10 20` read as `01020`
    /// (#4623). At least [`MIN_TRACKING_OFFSETS`] offsets, and half of those that follow a glyph,
    /// must take `Tc` back: ordinary letter spacing has no such offsets. ~keep
    fn tj_taken_back_tracking(&self, array: &[TextElement]) -> f32 {
        let state = self.state_stack.current();
        let tracking = state.char_space * 1000.0 / state.font_size;
        let simple_font = self
            .cached_current_font
            .as_ref()
            .is_some_and(|font| font.subtype != "Type0");
        if !simple_font || state.text_wmode != 0 || !tracking.is_finite() || tracking < MIN_WORD_GAP_TRACKING {
            return 0.0;
        }
        let (mut after_glyph, mut taking_back) = (0usize, 0usize);
        for (index, element) in array.iter().enumerate() {
            if let TextElement::Offset(offset) = element
                && glyph_before_offset(array, index).is_some()
            {
                after_glyph += 1;
                taking_back += usize::from((offset - tracking).abs() <= tracking * TRACKING_OFFSET_SLACK);
            }
        }
        if taking_back >= MIN_TRACKING_OFFSETS && taking_back * 2 >= after_glyph {
            tracking
        } else {
            0.0
        }
    }

    /// The gap that the `TJ` offset at `index` leaves after a glyph once the array's taken-back
    /// `tracking` is counted, in thousandths of an em, when it is a word gap. A negative offset that jumps
    /// to the next column keeps the ordinary path, which ends the span. ~keep
    pub(super) fn tracked_word_gap(
        &self,
        array: &[TextElement],
        index: usize,
        offset: f32,
        tracking: f32,
    ) -> Option<f32> {
        if tracking <= 0.0 || glyph_before_offset(array, index).is_none() {
            return None;
        }
        let gap = offset - tracking;
        (offset > -COLUMN_JUMP
            && gap < self.calculate_adaptive_tj_threshold()
            && !self.is_monospace_letter_spacing(array, index, gap))
        .then_some(gap)
    }

    /// The `TJ` offset at `index` of `array` as the word-boundary threshold judges it, in thousandths of
    /// an em: the first nonzero offset after a glyph also takes back `pull`, the
    /// [`Self::tj_compensated_pull`] of the array, which the pen moved once after that glyph, and leaves
    /// out the letter spacing of the array. ~keep
    pub(super) fn tj_offset_glyph_gap(array: &[TextElement], index: usize, offset: f32, pull: TjPull) -> f32 {
        if pull.letters > 0.0 && glyph_before_offset(array, index).is_some() {
            letter_spacing::gap_past_letter_spacing(offset, pull.letters)
        } else if pull.glyph > 0.0 && glyph_before_offset(array, index).is_some() {
            offset + pull.glyph
        } else if pull.lead > 0.0 && pull.lead_index == Some(index) {
            offset + pull.lead
        } else {
            offset
        }
    }

    /// Record where a `Tj` or `TJ` left the pen, and the `Tc` it moved the pen by: right after a glyph
    /// when `ends_with_glyph`. ~keep
    pub(super) fn note_show_end(&mut self, ends_with_glyph: bool) {
        let state = self.state_stack.current();
        self.glyph_pen = ends_with_glyph.then_some((state.text_matrix, state.char_space));
    }

    /// Record the end of a `Tj`, `'` or `"` of `text`: a string of several glyphs is no per-glyph adjustment and
    /// ends the carried pull. ~keep
    pub(super) fn note_tj_end(&mut self, text: &[u8]) {
        if text.len() > 1 {
            self.tj_pull_carry = None;
        }
        self.note_show_end(!text.is_empty());
    }

    /// Calculate adaptive TJ offset threshold based on font size and text justification.
    ///
    /// When `use_adaptive_tj_threshold` is enabled, this method calculates the TJ offset
    /// threshold dynamically using the formula:
    ///
    /// ```text
    /// adaptive_threshold = -(space_width * font_size * margin_ratio) / 1000
    /// ```
    ///
    /// Where `margin_ratio` is adjusted based on justified vs normal text detection:
    /// - **Justified text** (high CV > 0.5): Uses 3× the normal ratio (conservative)
    ///   to prevent false space insertions from arbitrary TJ offsets
    /// - **Normal text** (low CV ≤ 0.5): Uses the default ratio (aggressive)
    ///
    /// # Adaptive Threshold Enhancement
    ///
    /// Per ISO 32000-1:2008 Section 9.4.4, justified text uses arbitrary TJ offsets to
    /// distribute whitespace. This method detects justified text through statistical
    /// analysis (coefficient of variation) and adapts the threshold accordingly.
    ///
    /// # Fallback Behavior
    ///
    /// If adaptive thresholds are disabled, this method returns the static
    /// `space_insertion_threshold` from the configuration.
    ///
    /// # PDF Spec Compliance
    ///
    /// Per Section 9.10: "Determining word boundaries is not specified by PDF."
    /// This method uses only spec-defined TJ values and geometric positions.
    pub(super) fn calculate_adaptive_tj_threshold(&self) -> f32 {
        if !self.config.use_adaptive_tj_threshold {
            return self.config.space_insertion_threshold;
        }

        self.adaptive_tj_threshold(self.analyze_tj_distribution())
    }

    pub(super) fn calculate_tj_threshold_after_offset(&self, offset: f32) -> f32 {
        if !self.config.use_adaptive_tj_threshold || self.tj_offset_history.len() >= TJ_OFFSET_HISTORY_LIMIT {
            return self.calculate_adaptive_tj_threshold();
        }
        let offset = f64::from(offset);
        let distribution = Self::tj_distribution_from_stats(
            self.tj_offset_history.len() + 1,
            self.tj_sum + offset,
            self.tj_sum_sq + offset * offset,
        );
        self.adaptive_tj_threshold(distribution)
    }

    fn adaptive_tj_threshold(&self, (is_justified, cv): (bool, f32)) -> f32 {
        let state = self.state_stack.current();

        let font_size = state.font_size;

        let space_width_units = state
            .font_name
            .as_ref()
            .and_then(|name| self.fonts.get(name))
            .map(|font| font.get_space_glyph_width())
            .unwrap_or(250.0); // Fallback: Times-Roman typical space width ~keep

        let margin_ratio = if is_justified {
            self.config.word_margin_ratio * 3.0
        } else {
            self.config.word_margin_ratio
        };

        // Calculate threshold: negative offset required to trigger space insertion
        // Normalized by 1000 (PDF spec font units are 1/1000em) ~keep
        let adaptive_threshold = -((space_width_units * font_size * margin_ratio) / 1000.0);

        tracing::trace!(target: LOG_TARGET,
            "TJ threshold: {} (justified={}, cv={:.2}, margin_ratio={:.3}, ISO 32000-1 §9.4.4)",
            adaptive_threshold,
            is_justified,
            cv,
            margin_ratio
        );

        adaptive_threshold
    }

    /// Analyze TJ offset distribution to detect justified vs normal text.
    ///
    /// This method performs statistical analysis on collected TJ offsets to determine
    /// if the document uses justified alignment. Justified text has high variance in TJ
    /// offsets (to distribute whitespace), while normally-spaced text has low variance.
    ///
    /// # Returns
    ///
    /// A tuple `(is_justified: bool, coefficient_of_variation: f32)` where:
    /// - `is_justified`: true if CV > 0.5 (high variance = justified text)
    /// - `coefficient_of_variation`: standard deviation / mean (normalized spread)
    ///
    /// # Algorithm
    ///
    /// Per ISO 32000-1:2008 Section 9.4.4, TJ array offsets are in font-relative units
    /// (1/1000 of text space). The distribution is analyzed as:
    ///
    /// 1. Calculate mean of all TJ offsets
    /// 2. Calculate variance: average of squared deviations from mean
    /// 3. Calculate standard deviation: sqrt(variance)
    /// 4. Calculate coefficient of variation: std_dev / |mean|
    ///
    /// # Thresholds
    ///
    /// - CV > 0.5: Justified text (high variance in offsets)
    /// - CV ≤ 0.5: Normal text (consistent spacing)
    ///
    /// # PDF Spec Compliance
    ///
    /// Per ISO 32000-1:2008 Section 9.10 ("Extraction of Text Content"):
    /// "Determining word boundaries is not specified by PDF." This method uses only
    /// spec-defined TJ offset values to infer text characteristics, not semantic assumptions.
    pub(super) fn analyze_tj_distribution(&self) -> (bool, f32) {
        let n = self.tj_offset_history.len();
        if n == 0 {
            return (false, 0.0);
        }

        // Use the accumulators when current; recompute from the slice if the
        // history was replaced wholesale (same sum order → same result). ~keep
        let (sum, sum_sq) = if self.tj_stats_len == n {
            (self.tj_sum, self.tj_sum_sq)
        } else {
            let mut s = 0.0f64;
            let mut sq = 0.0f64;
            for &x in &self.tj_offset_history {
                let x = x as f64;
                s += x;
                sq += x * x;
            }
            (s, sq)
        };

        Self::tj_distribution_from_stats(n, sum, sum_sq)
    }

    fn tj_distribution_from_stats(n: usize, sum: f64, sum_sq: f64) -> (bool, f32) {
        let nf = n as f64;
        let mean = sum / nf;
        // Variance from accumulators: E[x²] − E[x]². Clamp to ≥0 to absorb
        // floating-point cancellation when the spread is tiny. ~keep
        let variance = ((sum_sq / nf) - mean * mean).max(0.0);
        let std_dev = variance.sqrt();

        // Coefficient of variation (normalized spread); guard zero mean. ~keep
        let cv = if mean.abs() > 0.001 {
            (std_dev / mean.abs()) as f32
        } else {
            0.0
        };

        let is_justified = cv > 0.5;

        tracing::trace!(target: LOG_TARGET,
            "TJ distribution analysis: mean={:.2}, std_dev={:.2}, cv={:.2}, justified={}",
            mean,
            std_dev,
            cv,
            is_justified
        );

        (is_justified, cv)
    }
}
