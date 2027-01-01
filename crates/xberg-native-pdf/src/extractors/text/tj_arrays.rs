//! TJ-array buffering and displacement handling.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;

/// Text-state snapshot needed to size and advance one `TJ` show-string's
/// glyphs, captured once per array so per-character work doesn't re-borrow
/// `self.state_stack`.
struct TjCharacterMetrics {
    font_size: f32,
    horizontal_scaling: f32,
    char_space: f32,
    word_space: f32,
}

/// Primary's verdict on one `TJ` offset between two glyphs. ~keep
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PrimaryGap {
    /// The offset is a word gap: the run ends and a space follows.
    Word,
    /// The offset kerns the glyphs: it folds into the run.
    Kern,
    /// An earlier offset of a word gap made of several: it moves the pen only, so the run before the
    /// gap keeps the width of its glyphs.
    LeadsWord,
}

/// Whether an element of a `TJ` array is a string that draws something.
pub(super) fn is_shown_string(element: &TextElement) -> bool {
    matches!(element, TextElement::String(text) if !text.is_empty())
}

impl<'doc> TextExtractor<'doc> {
    /// Get the current artifact type from the marked content stack.
    pub(super) fn current_artifact_type(&self) -> Option<ArtifactType> {
        let mut tags = self
            .marked_content_stack
            .iter()
            .rev()
            .filter_map(|ctx| ctx.artifact_type.clone());
        let innermost = tags.next()?;
        if innermost != ArtifactType::Layout {
            return Some(innermost);
        }
        // ~keep A layout tag says less than any other tag around it: a layout run inside a page, background or
        // pagination artifact is that artifact's text.
        Some(tags.find(|tag| *tag != ArtifactType::Layout).unwrap_or(innermost))
    }

    /// Flush accumulated TJ buffer into a single TextSpan.
    ///
    /// This creates one span for the entire buffer content, properly calculating
    /// the total width including character spacing (Tc) and word spacing (Tw).
    pub(super) fn flush_tj_buffer(&mut self, mut buffer: TjBuffer) -> Result<()> {
        if buffer.is_empty() {
            return Ok(());
        }

        if buffer.pen_continuation {
            self.pen_continuations.insert(SpanKey::at(
                self.span_sequence_counter,
                buffer.user_pos_x,
                buffer.user_pos_y,
            ));
        }

        // Use pre-computed values from buffer creation (avoids
        // matrix multiply + sqrt + HashMap lookup + transform_point per flush) ~keep
        let effective_font_size = buffer.effective_font_size;
        let font_weight = buffer.font_weight;
        let is_italic_span = buffer.is_italic;

        // Move owned strings out of buffer (avoids clone) ~keep
        let resource = self
            .cmsy_witnesses
            .is_some()
            .then(|| buffer.font_name.clone())
            .flatten();
        let font_name_span = buffer.font_name.take().unwrap_or_else(|| "Unknown".to_string());

        // RTL text correction. See `correct_tj_buffer_rtl_order` for the full
        // rationale (unchanged, just split out for file size). ~keep
        let ligature_glyph = buffer.is_lone_ligature();
        let text = std::mem::take(&mut buffer.unicode);
        let mut inferred_space_offsets = std::mem::take(&mut buffer.inferred_space_offsets);
        let (text, reordered) = Self::correct_tj_buffer_rtl_order(text, &buffer);
        // The widths are in stream order; once the text is reversed they no
        // longer describe its characters, and an empty list is the shape every
        // consumer already tolerates. ~keep
        if reordered {
            buffer.char_widths.clear();
            buffer.glyph_widths.clear();
            inferred_space_offsets.clear();
        }
        let style = self
            .read_styles
            .then(|| buffer.text_styles(&text, !reordered))
            .flatten();
        if let Some(stretch) = buffer.stretch() {
            self.stretched_spans.insert(self.span_sequence_counter, stretch);
        }

        let offset = buffer.offset_after_last_glyph();
        let (offset_in_box, offset_in_widths) = (offset * buffer.user_h_scale, offset * buffer.advance_scale());
        let advance_scale = buffer.advance_scale();
        let mut char_widths = std::mem::take(&mut buffer.char_widths);
        let mut glyph_widths = std::mem::take(&mut buffer.glyph_widths);
        for width in char_widths.iter_mut().chain(glyph_widths.iter_mut()) {
            *width *= advance_scale;
        }
        let mut span = TextSpan {
            provenance: None,
            text,
            bbox: buffer.span_bbox(buffer.accumulated_width, effective_font_size),
            font_name: font_name_span.into(),
            font_size: effective_font_size,
            font_weight,
            color: Color::new(
                buffer.fill_color_rgb.0,
                buffer.fill_color_rgb.1,
                buffer.fill_color_rgb.2,
            ),
            mcid: buffer.mcid,
            mcid_scope: Some(self.current_mcid_owner_scope()),
            sequence: self.span_sequence_counter,
            split_boundary_before: false,
            offset_semantic: false,
            char_spacing: buffer.char_space, // Tc - captured from PDF content stream ~keep
            word_spacing: buffer.word_space, // Tw - captured from PDF content stream ~keep
            horizontal_scaling: buffer.horizontal_scaling,
            // ~keep
            is_italic: is_italic_span,
            is_monospace: buffer.is_monospace,
            primary_detected: false,
            artifact_type: self.current_artifact_type(),
            char_widths,
            char_x_offsets: Vec::new(),
            heading_level: None,
            rotation_degrees: buffer.rotation_degrees,
            wmode: buffer.wmode,
            text_rise: buffer.text_rise,
            rtl_draw_logical: false,
            ligature_glyph,
            inferred_space_offsets,
            sheared: buffer.sheared,
            mirrored: buffer.mirrored,
            page_rotation_applied: 0,
            ink_extent: None,
            style,
        };
        span.set_ink_and_glyph_widths(buffer.user_ink_range(), glyph_widths);
        span.set_ink_rooms(buffer.user_ink_rooms());
        self.capture_cmsy_witness(&span, &buffer, resource.as_deref());
        self.span_sequence_counter += 1;

        self.trim_offset_after_last_glyph(&mut span, offset_in_box, offset_in_widths);
        if let Some(font) = &buffer.cached_font {
            span.set_terminal_digit_base_font(&font.base_font);
        }
        self.push_span(span, buffer.render_mode, buffer.invisible, &buffer.rendering, None);
        Ok(())
    }

    /// RTL text correction for a flushed TJ buffer: use the confidence-gated
    /// geometric detector when `char_widths` gives us per-character
    /// user-space x-positions, falling back to the coarse "buffer's net
    /// horizontal advance is positive" heuristic only for genuinely
    /// ambiguous/short runs. Mirrors `flush_tj_span_buffer`'s handling — this
    /// used to be the one flush site still on the older
    /// `accumulated_width > 0.0` check, which (since `accumulated_width`
    /// only ever sums *positive* glyph widths — TJ kerning offsets never
    /// subtract from it) is true for nearly every non-empty RTL buffer and
    /// so was unconditionally reversing every RTL run regardless of its
    /// actual source order.
    ///
    /// Returns the corrected text and whether it differs from the stream
    /// order it arrived in. ~keep
    fn correct_tj_buffer_rtl_order(text: String, buffer: &TjBuffer) -> (String, bool) {
        if text.len() <= 1 {
            return (text, false);
        }
        let has_rtl = text.chars().any(|c| crate::text::rtl_detector::is_rtl_text(c as u32));
        if !has_rtl {
            return (text, false);
        }
        let chars: Vec<char> = text.chars().collect();
        let verdict = if chars.len() == buffer.char_widths.len() && !buffer.char_widths.is_empty() {
            let mut chars_with_x: Vec<(char, f32)> = Vec::with_capacity(chars.len());
            let mut cursor_text_space = 0.0_f32;
            for (i, c) in chars.iter().enumerate() {
                let user_x = buffer.user_pos_x + cursor_text_space * buffer.user_h_scale;
                chars_with_x.push((*c, user_x));
                cursor_text_space += buffer.char_widths[i];
            }
            crate::text::bidi::detect_visual_order_run(&chars_with_x)
        } else {
            crate::text::bidi::RunOrder::Ambiguous
        };
        let corrected = crate::text::bidi::apply_rtl_verdict(
            &text,
            verdict,
            buffer.accumulated_width > 0.0,
            matches!(buffer.render_mode, 3 | 7),
        );
        let reordered = corrected != text;
        (corrected, reordered)
    }

    /// Process TJ array according to configured word boundary detection mode.
    ///
    /// Both modes buffer the array through [`Self::process_tj_array_tiebreaker`]; they differ in who
    /// judges a `TJ` offset between two glyphs a word gap. `WordBoundaryMode::Tiebreaker` (the default)
    /// compares it with the adaptive threshold; `WordBoundaryMode::Primary` asks the word-boundary
    /// detector about the array's own characters (see [`Self::primary_tj_offset_verdicts`]).
    ///
    /// `continues_pen` marks the array's first span as starting where the previous array left the
    /// pen (see [`PenSeam`]). Returns whether the array flushed a span at a word-boundary offset.
    pub(super) fn process_tj_array(
        &mut self,
        array: &[TextElement],
        continues_pen: bool,
        negates_equals: bool,
    ) -> Result<bool> {
        self.settle_taken_back_tracking_before(array);
        // A bare `Tj` immediately before this array leaves `self.tj_span_buffer` open: `Tj`
        // buffers into that field, while `TJ` runs through its own local buffer below and never
        // reads or clears it. Every other run-closing boundary -- Td, TD, T*, a non-continuing
        // Tm, BMC/BDC, ' and ", ET -- already flushes it first; TJ was the sole omission. Left
        // open, the buffer keeps the origin captured at its first `Tj`, so a later `Tj` appends
        // onto it and the eventual flush emits the combined run at that stale x. The
        // reading-order sort then splices it in beside whatever sits near that stale position,
        // scrambling the line (GH#1544). ~keep
        //
        // A run that ends in a ligature stays open for this array: a space that the pull-back
        // puts inside the ligature box is dropped only when the ligature is in the same buffer.
        // Nothing moved the pen since the ligature (a `Tm` ends the ligature, `Td` and the other
        // line moves flush the run), so the array continues the run from its origin. ~keep
        let carried = if self.word_boundary_mode == WordBoundaryMode::Tiebreaker {
            let state = self.state_stack.current();
            self.tj_span_buffer
                .take_if(|b| b.ligature_tail && !b.is_empty() && b.continues_under(state))
        } else {
            None
        };
        self.prepare_tj_lead(array);
        self.flush_tj_span_buffer()?;
        match self.word_boundary_mode {
            WordBoundaryMode::Tiebreaker => {
                self.process_tj_array_tiebreaker(array, carried, continues_pen, negates_equals)
            }
            WordBoundaryMode::Primary => {
                self.process_tj_array_tiebreaker(array, None, false, negates_equals)?;
                Ok(false)
            }
        }
    }

    /// Settle a spacing that the last `Tm` took back at the first glyph of `array`, past the offsets before
    /// it (#6194). An array with no glyph settles nothing. ~keep
    fn settle_taken_back_tracking_before(&mut self, array: &[TextElement]) {
        let Some(first) = array.iter().position(is_shown_string) else {
            return;
        };
        let Some(mut run) = self.tj_span_buffer.take_if(|run| run.taken_back_tracking.is_some()) else {
            return;
        };
        let lead: f32 = array[..first]
            .iter()
            .map(|element| match element {
                TextElement::Offset(offset) => self.tj_offset_advance(*offset),
                _ => 0.0,
            })
            .sum();
        let mut pen = self.state_stack.current().text_matrix;
        pen.e += lead * pen.a;
        pen.f += lead * pen.b;
        let (along, _, scale) = self.baseline_reach(run.start_matrix, pen);
        // A raised or lowered string does not show where the run ends. ~keep
        if run.text_rise == text_rise_em(self.state_stack.current()) {
            run.settle_taken_back_tracking(along / scale);
        } else {
            run.restore_taken_back_tracking();
        }
        self.tj_span_buffer = Some(run);
    }

    fn prepare_tj_lead(&mut self, array: &[TextElement]) {
        if let Some(TextElement::Offset(lead)) = array.first() {
            // Primary records the lead before classifying it; preview that same distribution without
            // recording twice. ~keep
            let threshold = if self.word_boundary_mode == WordBoundaryMode::Primary {
                self.calculate_tj_threshold_after_offset(*lead)
            } else {
                self.calculate_adaptive_tj_threshold()
            };
            if self.word_boundary_mode == WordBoundaryMode::Tiebreaker {
                self.lead_threshold = Some(threshold);
            }
            if *lead < threshold
                && let Some(mut run) = self.tj_span_buffer.take()
            {
                self.end_set_back_run_at_drawn_end(&mut run);
                run.keep_continuing_tm_width();
                self.tj_span_buffer = Some(run);
            }
        }
    }

    pub(super) fn has_following_tj_displacement(array: &[TextElement], index: usize) -> bool {
        matches!(array.get(index + 1), Some(TextElement::Offset(offset)) if *offset != 0.0)
    }

    /// Process a TJ array into buffered spans, in either word-boundary mode.
    ///
    /// In `WordBoundaryMode::Primary` the word-boundary detector judges the offsets between the
    /// array's glyphs before any is shown; every other offset, and every offset in the default mode,
    /// is compared with the adaptive threshold.
    ///
    /// Per PDF Spec ISO 32000-1:2008, Section 9.4.4 NOTE 6:
    /// "The performance of text searching (and other text extraction operations) is
    /// significantly better if the text strings are as long as possible."
    ///
    /// This method buffers consecutive strings into a single span, only breaking on:
    /// - Large negative offsets (indicating word boundaries)
    /// - End of TJ array
    ///
    /// Returns whether a word-boundary offset flushed a span.
    fn process_tj_array_tiebreaker(
        &mut self,
        array: &[TextElement],
        carried: Option<TjBuffer>,
        continues_pen: bool,
        negates_equals: bool,
    ) -> Result<bool> {
        // Character-level tracking for word boundary detection
        // Collect detailed character information during TJ array processing
        // Per ISO 32000-1:2008 Section 9.4.4, character-level data improves accuracy ~keep

        self.tj_character_array.clear();
        self.current_x_position = 0.0;

        // Copy state data to avoid holding reference while borrowing self mutably ~keep
        let font_size = self.state_stack.current().font_size;
        let horizontal_scaling = self.state_stack.current().horizontal_scaling / 100.0;
        // Only Primary detection reads the character array, so only it pays to fill it. ~keep
        let font_name = (self.word_boundary_mode == WordBoundaryMode::Primary)
            .then(|| self.state_stack.current().font_name.clone())
            .flatten();
        let char_space = self.state_stack.current().char_space;
        let word_space = self.state_stack.current().word_space;
        let mut pull = self.tj_compensated_pull(array);
        pull.letters = self.tj_letter_spacing(array, pull);
        self.tj_character_pull_taken_back = pull.glyph > 0.0;

        let mut buffer = carried.unwrap_or_else(|| {
            TjBuffer::new_with_provenance_cache(
                self.state_stack.current(),
                self.current_mcid,
                self.cached_current_font.clone(),
                &self.font_provenance_cache,
            )
        });
        // Only the first run of the array starts at the pen the previous array left. ~keep
        buffer.pen_continuation = continues_pen;
        let mut word_boundary_flushed = false;
        let metrics = TjCharacterMetrics {
            font_size,
            horizontal_scaling,
            char_space,
            word_space,
        };
        // The threshold judges an array whose `Tc` is its word gap, in both modes. ~keep
        let detector_font = font_name.as_deref().filter(|_| pull.tracking <= 0.0);
        let verdicts = self.primary_tj_offset_verdicts(array, &metrics, detector_font, pull)?;

        for (idx, element) in array.iter().enumerate() {
            match element {
                TextElement::String(s) => {
                    let repair_zero_widths = !Self::has_following_tj_displacement(array, idx);
                    self.append_tj_string_with_tracking_boundaries(
                        &mut buffer,
                        s,
                        repair_zero_widths,
                        pull.tracking > 0.0,
                    )?;
                }
                TextElement::Offset(offset) => {
                    let verdict = verdicts.get(idx).copied().flatten();
                    let (next, flushed) = self.process_tj_offset_element(array, idx, *offset, pull, verdict, buffer)?;
                    buffer = next;
                    word_boundary_flushed |= flushed;
                }
            }
        }

        if negates_equals {
            buffer.finish_tex_negation();
        }
        if !buffer.is_empty() {
            self.flush_tj_buffer(buffer)?;
        }

        Ok(word_boundary_flushed)
    }

    /// Primary's verdict on each `TJ` offset of `array`, indexed like it: whether the word-boundary
    /// detector, judging the array's own characters, finds a word gap where the offset moves the pen.
    /// `font_name` is the font to track characters in, or `None` to judge nothing, as in the default
    /// mode. An offset before the first glyph or after the last has no verdict and is left to the
    /// threshold. Every offset between two tracked glyphs gets the detector's verdict, also in an array
    /// in which it finds no boundary, so a gap reads the same whatever else the array holds, unless
    /// pattern protection holds a glyph beside it: the threshold judges that gap. Of several
    /// offsets between two glyphs only the last can be a word gap, so the gap adds one space. A
    /// boundary inside a string, as after a space glyph, needs no space: the string shows it. ~keep
    fn primary_tj_offset_verdicts(
        &mut self,
        array: &[TextElement],
        metrics: &TjCharacterMetrics,
        font_name: Option<&str>,
        pull: adaptive_spacing::TjPull,
    ) -> Result<Vec<Option<PrimaryGap>>> {
        if font_name.is_none() {
            return Ok(Vec::new());
        }
        // Each glyph gap with offsets: the indices of those offsets and the index of the glyph after it. ~keep
        let mut gaps: Vec<(Vec<usize>, usize)> = Vec::new();
        let mut offsets = Vec::new();
        for (idx, element) in array.iter().enumerate() {
            match element {
                TextElement::String(s) => {
                    let before = self.tj_character_array.len();
                    self.track_tj_characters(array, idx, s, metrics, font_name);
                    if self.tj_character_array.len() > before && !offsets.is_empty() {
                        gaps.push((std::mem::take(&mut offsets), before));
                    }
                }
                TextElement::Offset(offset) => {
                    let gap = Self::tj_offset_glyph_gap(array, idx, *offset, pull);
                    self.record_tj_character_gap(array, idx, gap);
                    if !self.tj_character_array.is_empty() {
                        offsets.push(idx);
                    }
                }
            }
        }
        let boundaries = self.primary_tj_boundaries()?;
        let mut verdicts = vec![None; array.len()];
        for (offsets, next_glyph) in gaps {
            // Pattern protection runs over the array as one run, where an offset adds no space, so an
            // e-mail address or URL reaches into the word after a gap and the detector refuses every
            // protected pair. The threshold judges such a gap, as in the default mode. ~keep
            let chars = &self.tj_character_array;
            if chars[next_glyph - 1].protected_from_split || chars[next_glyph].protected_from_split {
                continue;
            }
            let word_gap = boundaries.binary_search(&next_glyph).is_ok();
            let (earlier, last) = if word_gap {
                (PrimaryGap::LeadsWord, PrimaryGap::Word)
            } else {
                (PrimaryGap::Kern, PrimaryGap::Kern)
            };
            for &idx in &offsets {
                verdicts[idx] = Some(earlier);
            }
            if let Some(&idx) = offsets.last() {
                verdicts[idx] = Some(last);
            }
        }
        Ok(verdicts)
    }

    /// Track per-character info for one `TJ` show-string element in `font_name`. ~keep
    fn track_tj_characters(
        &mut self,
        array: &[TextElement],
        idx: usize,
        s: &[u8],
        metrics: &TjCharacterMetrics,
        font_name: Option<&str>,
    ) {
        if let Some(name) = font_name
            && let Some(font) = self.fonts.get(name)
        {
            let width_table = Self::simple_widths(
                self.cached_extraction_widths.as_deref(),
                font,
                !Self::has_following_tj_displacement(array, idx),
            );
            for &byte in s.iter() {
                // Normalize character code through encoding.
                // This ensures word boundary detection works on actual characters,
                // not raw byte codes from custom encodings ~keep
                let char_code = font.get_encoded_char(byte).map(|ch| ch as u32).unwrap_or(byte as u32);

                let glyph_width = width_table[byte as usize];

                let is_ligature = Self::is_ligature_code(char_code);

                // Create CharacterInfo for this character
                // The tj_offset will be applied when we encounter the next Offset element
                // ~keep
                let char_info = CharacterInfo {
                    code: char_code,
                    glyph_id: None, // Could be enhanced to extract actual GID ~keep
                    width: glyph_width,
                    x_position: self.current_x_position,
                    tj_offset: None,
                    font_size: metrics.font_size,
                    is_ligature,
                    original_ligature: None,
                    protected_from_split: false,
                };

                self.tj_character_array.push(char_info);

                let char_advance = glyph_width * metrics.horizontal_scaling
                    + metrics.char_space
                    + (if byte == 0x20 { metrics.word_space } else { 0.0 });
                self.current_x_position += char_advance;
            }
        }
    }

    fn append_tj_string_with_tracking_boundaries(
        &mut self,
        buffer: &mut TjBuffer,
        text: &[u8],
        repair_zero_widths: bool,
        taken_back: bool,
    ) -> Result<()> {
        let state = self.state_stack.current();
        let tracking = state.char_space * (state.horizontal_scaling / 100.0);
        const COLUMN_TRACKING_EM: f32 = 2.0;
        let can_split = state.font_size > 0.0
            && (taken_back || state.char_space >= state.font_size * COLUMN_TRACKING_EM)
            && tracking.is_finite()
            && tracking > 0.0
            && buffer.wmode == 0
            && (taken_back || buffer.rotation_degrees == 0.0)
            && !buffer.mirrored
            && buffer.render_mode == 0
            && text.len() <= MAX_WORD_SPLIT_BYTES
            && text
                .windows(2)
                .any(|pair| pair[0].is_ascii_alphanumeric() && pair[1].is_ascii_alphanumeric())
            && text.is_ascii();
        if !can_split || !self.has_literal_tj_decoding(text) {
            return self.append_advance_buffer(buffer, text, repair_zero_widths);
        }

        let unicode_start = buffer.unicode.len();
        let widths_start = buffer.char_widths.len();
        self.append_advance_buffer(buffer, text, repair_zero_widths)?;
        if buffer.unicode.as_bytes().get(unicode_start..) != Some(text)
            || buffer.char_widths.len() - widths_start != text.len()
        {
            return Ok(());
        }

        let widths = buffer.char_widths.split_off(widths_start);
        buffer.unicode.truncate(unicode_start);
        buffer.inferred_space_offsets.retain(|&offset| offset < unicode_start);
        append_tracking_boundaries(
            &mut buffer.unicode,
            &mut buffer.char_widths,
            &mut buffer.inferred_space_offsets,
            text,
            widths,
            tracking,
        );
        Ok(())
    }

    fn has_literal_tj_decoding(&self, text: &[u8]) -> bool {
        self.cached_current_font.as_ref().is_some_and(|font| {
            matches!(font.subtype.as_str(), "Type1" | "TrueType")
                && text
                    .iter()
                    .all(|&byte| font.get_byte_to_char_table()[usize::from(byte)] == char::from(byte))
        })
    }

    /// Associate the `TJ` offset at `idx` with the last character: it applies after that character,
    /// as `gap`, the glyph gap the word-boundary threshold judges past a taken-back `Tc` (#3963).
    /// Offsets with no glyph between them move the pen once together, so their gaps add up. ~keep
    fn record_tj_character_gap(&mut self, array: &[TextElement], idx: usize, gap: f32) {
        let follows_offset = matches!(
            array[..idx]
                .iter()
                .rev()
                .find(|element| !matches!(element, TextElement::String(text) if text.is_empty())),
            Some(TextElement::Offset(_))
        );
        if let Some(last) = self.tj_character_array.last_mut() {
            last.tj_offset = match last.tj_offset {
                Some(previous) if follows_offset => Some(previous.saturating_add(gap as i32)),
                _ => Some(gap as i32),
            };
        }
    }

    /// Apply one `TJ` numeric offset: update the running statistics, decide
    /// whether it is a word boundary, and either flush `buffer` into a span
    /// (returning a fresh one and `true`) or fold the offset into it. `verdict` is
    /// Primary's decision, if it made one; otherwise the threshold decides. An offset that leads a
    /// word gap only moves the pen. Split out of
    /// [`Self::process_tj_array_tiebreaker`] to keep it short. ~keep
    fn process_tj_offset_element(
        &mut self,
        array: &[TextElement],
        idx: usize,
        offset: f32,
        pull: adaptive_spacing::TjPull,
        verdict: Option<PrimaryGap>,
        mut buffer: TjBuffer,
    ) -> Result<(TjBuffer, bool)> {
        // Track TJ offset for statistical analysis
        // Per ISO 32000-1:2008 Section 9.4.4, collect all TJ values
        // to detect justified vs normal text through coefficient of variation ~keep
        if self.tj_offset_history.len() < adaptive_spacing::TJ_OFFSET_HISTORY_LIMIT {
            // Keep history reasonable size (first 10k offsets per document)
            // and update the running accumulators. ~keep
            let x = offset as f64;
            self.tj_sum += x;
            self.tj_sum_sq += x * x;
            self.tj_offset_history.push(offset);
            self.tj_stats_len = self.tj_offset_history.len();
        }

        if let Some(gap) = self.tracked_word_gap(array, idx, offset, pull.tracking) {
            self.apply_subthreshold_tj_offset(offset, &mut buffer)?;
            // The glyph's advance holds the whole gap, so the space takes its width from there: the
            // pen can stand past the next glyph here, where a space span would sort after it. ~keep
            let next_is_text = matches!(
                array.get(idx + 1),
                Some(TextElement::String(next)) if next.first().is_some_and(|byte| !byte.is_ascii_whitespace())
            );
            let after_text = buffer.unicode.ends_with(|c: char| !c.is_whitespace());
            if next_is_text
                && after_text
                && let Some(last) = buffer.char_widths.last_mut()
            {
                let width = self.tj_offset_advance(gap);
                *last -= width;
                buffer.char_widths.push(width);
                buffer.glyph_widths.push(0.0);
                buffer.push_inferred_space();
            }
            return Ok((buffer, false));
        }

        // Check if this offset indicates a word boundary
        // Per PDF spec: negative offsets increase spacing
        // Use geometry-based adaptive threshold ~keep
        let word_gap = match verdict {
            Some(PrimaryGap::LeadsWord) => {
                self.advance_position_for_offset(offset)?;
                buffer.clear_glyph_tracking();
                return Ok((buffer, false));
            }
            Some(gap) => gap == PrimaryGap::Word,
            None => {
                let gap = Self::tj_offset_glyph_gap(array, idx, offset, pull);
                let threshold = match self.lead_threshold.take() {
                    Some(lead_threshold) if idx == 0 => lead_threshold,
                    _ => self.calculate_adaptive_tj_threshold(),
                };
                // The half-cell rule measures the whole gap after the glyph, letter spacing included. ~keep
                gap < threshold && !self.is_monospace_letter_spacing(array, idx, gap - pull.letters)
            }
        };
        if word_gap {
            let fresh = self.flush_buffer_at_tj_word_boundary(array, idx, offset, buffer)?;
            Ok((fresh, true))
        } else {
            self.apply_subthreshold_tj_offset(offset, &mut buffer)?;
            Ok((buffer, false))
        }
    }

    /// Apply a sub-threshold `TJ` offset: the matrix advances while the current buffer keeps
    /// accumulating. ~keep
    fn apply_subthreshold_tj_offset(&mut self, offset: f32, buffer: &mut TjBuffer) -> Result<()> {
        let at_positioned_pen = self.positioned_pen == Some(self.state_stack.current().text_matrix);
        // A glyph with no text adds width but leaves no glyph to anchor the run at: a leading
        // offset after it still starts the run it draws at the moved pen (#4977). ~keep
        let leading = buffer.is_empty() && buffer.char_widths.is_empty();
        self.advance_position_for_offset(offset)?;
        // A leading offset moves the pen before the first glyph: the run starts at the moved
        // pen, not at the position where the array began (#4904). A zero offset after a textless
        // glyph still re-anchors the run, since the textless advance moved the pen off its origin. ~keep
        if leading && (offset != 0.0 || buffer.accumulated_width != 0.0) {
            let pen_continuation = buffer.pen_continuation;
            *buffer = TjBuffer::new_with_provenance_cache(
                self.state_stack.current(),
                self.current_mcid,
                self.cached_current_font.clone(),
                &self.font_provenance_cache,
            );
            // The run starts at the pen the offset left, so its gap to the run before it is the
            // drawn one, not a fallback-width overlap (#4977); a zero offset keeps its prior mark. ~keep
            buffer.pen_continuation = offset != 0.0 || pen_continuation;
        }
        // A sub-threshold offset moves the pen but not the end of the run drawn last: the pen
        // stays the positioned pen until a glyph or an offset past the threshold moves it. ~keep
        let pen = self.state_stack.current().text_matrix;
        if at_positioned_pen && self.drawn_end.is_none_or(|end| self.baseline_reach(pen, end).0 >= 0.0) {
            self.positioned_pen = Some(pen);
        }
        // Fold the same displacement into the buffer's advance record. Historically only the text
        // matrix moved, so these kerning/word-space offsets were dropped from
        // `char_widths`/`accumulated_width` — leaving the span's reconstructed per-glyph positions
        // drifting behind the true render (poppler/PDFium/pymupdf all fold the offset into the
        // advance). On justified body text drawn as one continuous buffer, the many small
        // post-space offsets accumulate into a multi-point undershoot. Folding keeps
        // `sum(char_widths) == accumulated_width == matrix advance` by construction. ~keep
        self.fold_offset_into_buffer(buffer, offset);
        buffer.clear_glyph_tracking();
        Ok(())
    }

    /// A `TJ` offset past the word-boundary threshold: flush the current
    /// buffer into a span, insert a space unless one is already implied, and
    /// start a fresh buffer positioned after the offset. Split out of
    /// [`Self::process_tj_offset_element`] to keep it short. ~keep
    fn flush_buffer_at_tj_word_boundary(
        &mut self,
        array: &[TextElement],
        idx: usize,
        offset: f32,
        buffer: TjBuffer,
    ) -> Result<TjBuffer> {
        // Note: split-word symptoms ("diffe rent", "cha nge",
        // "equivalen t") are handled at the higher level by the
        // intra-word kerning guard in `should_insert_space`. An
        // earlier TJ-side guard here (commit b2c6484) used a
        // letter-letter + |offset| < space-glyph-width rule, but
        // that rule misclassified real inter-word gaps in
        // tightly-justified PDFs (LaTeX academic papers, Docling
        // output) where producers encode word boundaries as TJ
        // offsets smaller than a full space glyph. The
        // span-merge-time guard has more context (full bbox,
        // WordBoundaryDetector) and avoids that false positive. ~keep
        //
        // Check if buffer ends with space BEFORE flushing
        // This prevents double spaces when TJ processor inserts space
        // AND span merging would insert space at the same boundary. ~keep
        let set_back_depth = self.pen_set_back_depth();
        let buffer_ends_with_space = !buffer.unicode.is_empty()
            && buffer
                .unicode
                .chars()
                .next_back()
                .map(|c| c.is_whitespace())
                .unwrap_or(false);
        let closes_ltr_run = buffer
            .unicode
            .chars()
            .rev()
            .find(|c| !c.is_whitespace())
            .is_some_and(|c| !crate::text::is_rtl_text(c as u32));

        self.flush_tj_buffer(buffer)?;

        // Check if the next element in the TJ array is a string
        // that starts with whitespace. If so, DON'T insert a space to avoid doubling.
        // This prevents patterns like "word " + " next" = "word next" (double space)
        // ~keep
        let next_element_starts_with_space = if idx + 1 < array.len() {
            if let TextElement::String(next_s) = &array[idx + 1] {
                next_s
                    .first()
                    .is_some_and(|&byte| byte == 0x20 || byte == 0x09 || byte == 0x0A || byte == 0x0D)
            } else {
                false
            }
        } else {
            false
        };

        if !buffer_ends_with_space && !next_element_starts_with_space {
            match set_back_depth {
                None => self.insert_space_as_span(closes_ltr_run)?,
                Some(depth) => self.insert_space_past_drawn_run(offset, depth, closes_ltr_run)?,
            }
        }

        // Apply the TJ offset to the text matrix BEFORE
        // creating the new buffer so its `user_pos_x`
        // captures the actual draw position of the next
        // string. Otherwise the buffer anchors at the
        // pre-offset position and every subsequent span
        // on the line inherits the missing tx. ~keep
        self.advance_position_for_offset(offset)?;

        Ok(TjBuffer::new_with_provenance_cache(
            self.state_stack.current(),
            self.current_mcid,
            self.cached_current_font.clone(),
            &self.font_provenance_cache,
        ))
    }

    /// Set the text matrix and the text line matrix for a positioning operator (`BT`, `Tm`, `Td`, `TD`,
    /// `T*`). If a glyph or an offset moved the pen since the last such operator, the old pen is the end
    /// of what the content stream drew last. ~keep
    pub(super) fn position_pen(&mut self, line_matrix: Matrix) {
        self.drawn_end = self.current_drawn_end();
        let state = self.state_stack.current_mut();
        state.text_line_matrix = line_matrix;
        state.text_matrix = line_matrix;
        self.positioned_pen = Some(line_matrix);
    }

    /// The end of what the content stream drew last: the pen itself if a glyph or an offset moved it
    /// since the last positioning operator, else the end that operator kept. ~keep
    fn current_drawn_end(&self) -> Option<Matrix> {
        let pen = self.state_stack.current().text_matrix;
        // With no positioning operator since the last forget, the pen records no drawn run. ~keep
        if self.positioned_pen.is_none() || self.positioned_pen == Some(pen) {
            self.drawn_end
        } else {
            Some(pen)
        }
    }

    /// Forget the end of the run drawn last. It is a raw text-space matrix read under the current CTM, so it
    /// means nothing once a `Q`, a `cm` or a form `Do` changed the CTM it was drawn under. A run drawn before
    /// the next positioning operator has no end: that operator records the pen it finds as the end. ~keep
    pub(super) fn forget_drawn_end(&mut self) {
        self.positioned_pen = None;
        self.drawn_end = None;
        self.tracking_seam = None;
    }

    /// Give a run that is about to start the character spacing of the run before it, when it continues the
    /// word that run ends with: same font, text rise, baseline and direction, and a start within `TRACKING_SEAM_EM` of the end
    /// of its last glyph. A two-letter show that opens the run can then tell a word gap inside it from
    /// uniform letter spacing (#6194). A symbol font sets notation, not words: in `∆α = δ` one string holds
    /// `α` and `δ`, and its spacing is the room for the `=` that the next string draws there. ~keep
    pub(super) fn continue_tracking_seam(&mut self, buffer: &mut TjBuffer) {
        let Some(seam) = self.tracking_seam.take() else {
            return;
        };
        if buffer.wmode != 0
            || buffer.font_name != seam.font_name
            || buffer.text_rise != seam.text_rise
            || self
                .cached_current_font
                .as_ref()
                .is_some_and(|font| font.is_symbol_font())
            || !self.runs_the_same_way(seam.start_matrix, buffer.start_matrix)
        {
            return;
        }
        let (along, across, scale) = self.baseline_reach(seam.start_matrix, buffer.start_matrix);
        let reach = TRACKING_SEAM_EM * seam.em;
        if (along - seam.ink_end * scale).abs() <= reach && across <= reach {
            buffer.last_glyph_tracking = Some(GlyphTracking::untracked(seam.tracking_em));
            self.trim_unshown_tracking(&seam, scale);
        }
    }

    /// The set-back depth of the pen, when a positioning operator set it back into the run drawn last and
    /// no glyph and no offset moved it since that operator. A pen that a glyph or an offset moved is the end
    /// of the run drawn last, so its depth is zero and needs no separate test. ~keep
    fn pen_set_back_depth(&self) -> Option<f32> {
        self.set_back_depth(self.state_stack.current().text_matrix)
    }

    /// A word-boundary offset at a pen set back into the run drawn last, `depth` before its end. A space
    /// span at the pen would sort into a word that is already drawn and cut it (GH#2322). Only the part of
    /// the offset past the end of that run is a gap: when that part is a word-boundary offset too, the
    /// space span goes at the end of the run, as after a pen set to that end. ~keep
    fn insert_space_past_drawn_run(&mut self, offset: f32, depth: f32, closes_ltr_run: bool) -> Result<()> {
        let past_end = self.tj_offset_advance(offset) - depth;
        let pen = self.state_stack.current().text_matrix;
        match self.current_drawn_end() {
            Some(end) if past_end > self.tj_offset_advance(self.calculate_adaptive_tj_threshold()) => {
                self.state_stack.current_mut().text_matrix = end;
                let inserted = self.insert_space_as_span(closes_ltr_run);
                self.state_stack.current_mut().text_matrix = pen;
                inserted
            }
            _ => Ok(()),
        }
    }

    /// A `Tm` that set the pen back into the open run continued it with the width of the pen move, narrower
    /// than its glyphs (GH#2690). When a `TJ` lead follows at that pen, the producer reaches the next glyph
    /// from there, so the run holds only glyphs drawn before that `Tm` and ends at the end of what the content
    /// stream drew last. Glyphs drawn at the pen itself keep the pen move: their place says where the run
    /// before them ends. Only a lead past the word-boundary threshold does this. The glyph widths in
    /// `char_widths` are untouched: the `Tm` continuation never added to them, so they already hold the glyph
    /// run that `accumulated_width` is restored to. It applies in both word-boundary modes. ~keep
    pub(super) fn end_set_back_run_at_drawn_end(&self, buffer: &mut TjBuffer) {
        if self.pen_set_back_depth().is_some()
            && let Some(end) = self.current_drawn_end()
            && buffer.user_h_scale > 0.0
        {
            let (along, _, scale) = self.baseline_reach(buffer.start_matrix, end);
            let width = along / buffer.user_h_scale;
            if scale > 0.0 && width.is_finite() {
                buffer.accumulated_width = width;
            }
        }
    }

    /// Take the spacing that the page does not show out of the span that the run of `seam` flushed to, so
    /// that the span ends where the next run starts. `scale` is the user-space length of a text-space unit
    /// of that run. ~keep
    fn trim_unshown_tracking(&mut self, seam: &TrackingSeam, scale: f32) {
        if seam.unshown == 0.0 || self.judges_placed_text() {
            return;
        }
        let Some(span) = self.spans.last_mut().filter(|span| span.sequence == seam.sequence) else {
            return;
        };
        let width = seam.unshown * scale;
        super::placed_paint::trim_after_last_glyph(span, width, width, seam.letters);
        // Recording the ink again drops the font of a digit that ends the span. ~keep
        if let Some(font) = &self.cached_current_font {
            span.set_terminal_digit_base_font(&font.base_font);
        }
    }

    /// How far the run drawn last reaches past `pen`, in text space along the baseline of `pen`, when `pen`
    /// is on the baseline of that run and more than a quarter em before its end. ~keep
    fn set_back_depth(&self, pen: Matrix) -> Option<f32> {
        let end = self.current_drawn_end()?;
        let (along, across, scale) = self.baseline_reach(pen, end);
        let em = self.state_stack.current().font_size * scale;
        (along > 0.25 * em && across < 0.5 * em).then_some(along / scale)
    }

    /// The user-space distance from the origin of `from` to the origin of `to`, along and across the baseline
    /// of `from`, and the user-space length of one text-space unit of `from`. ~keep
    pub(super) fn baseline_reach(&self, from: Matrix, to: Matrix) -> (f32, f32, f32) {
        let ctm = self.state_stack.current().ctm;
        let user = |m: &Matrix, x: f32| {
            let p = m.transform_point(x, 0.0);
            ctm.transform_point(p.x, p.y)
        };
        let (origin, unit, end) = (user(&from, 0.0), user(&from, 1.0), user(&to, 0.0));
        let (dx, dy) = (unit.x - origin.x, unit.y - origin.y);
        // A degenerate matrix gives a scale of 0 and NaN distances, and every comparison with them is false. ~keep
        let scale = dx.hypot(dy);
        let (ex, ey) = (end.x - origin.x, end.y - origin.y);
        ((ex * dx + ey * dy) / scale, (ey * dx - ex * dy).abs() / scale, scale)
    }

    /// Whether horizontal text under `to` runs the way it runs under `from` on the page, to the tolerance
    /// that snaps a run's angle. The scales may differ. Turned and reversed text runs another way. ~keep
    pub(super) fn runs_the_same_way(&self, from: Matrix, to: Matrix) -> bool {
        let ctm = self.state_stack.current().ctm;
        let (from, to) = (from.multiply(&ctm), to.multiply(&ctm));
        let along = from.a * to.a + from.b * to.b;
        let across = from.a * to.b - from.b * to.a;
        // A degenerate matrix gives 0 for both and runs no way. ~keep
        along > 0.0 && across.atan2(along).abs().to_degrees() <= SNAP_RUN_ROTATION_TOL_DEG
    }

    /// The word boundaries the word-boundary detector finds in the characters of the current `TJ`. ~keep
    pub(super) fn primary_tj_boundaries(&mut self) -> Result<Vec<usize>> {
        if self.tj_character_array.is_empty() {
            return Ok(Vec::new());
        }
        // Mark pattern contexts BEFORE boundary detection
        // This protects email and URL patterns from being split at word boundaries ~keep
        let pattern_config = crate::extractors::PatternPreservationConfig::default();
        crate::extractors::PatternDetector::mark_pattern_contexts(&mut self.tj_character_array, &pattern_config)?;

        let context = self.create_boundary_context();

        // Step 3: Create WordBoundaryDetector and detect boundaries
        // OPTIMIZATION: Detect document script profile to skip unnecessary detectors
        // ~keep
        let script = DocumentScript::detect_from_characters(&self.tj_character_array);
        let detector = WordBoundaryDetector::new()
            .with_document_script(script)
            .with_tc_pull_taken_back(self.tj_character_pull_taken_back);
        let boundaries = detector.detect_word_boundaries(&self.tj_character_array, &context);

        Ok(boundaries)
    }

    /// Create BoundaryContext from current graphics state.
    ///
    /// Per ISO 32000-1:2008 Section 9.3, extracts text state parameters
    /// used by WordBoundaryDetector to make boundary decisions.
    pub(super) fn create_boundary_context(&self) -> BoundaryContext {
        let state = self.state_stack.current();
        BoundaryContext {
            font_size: state.font_size,
            horizontal_scaling: state.horizontal_scaling,
            word_spacing: state.word_space,
            char_spacing: state.char_space,
        }
    }
}

// Preserve the span and pen advance by assigning the inter-glyph tracking to a separator.
fn append_tracking_boundaries(
    unicode: &mut String,
    char_widths: &mut Vec<f32>,
    inferred_space_offsets: &mut Vec<usize>,
    text: &[u8],
    widths: impl IntoIterator<Item = f32>,
    tracking: f32,
) {
    unicode.reserve(text.len() * 2);
    char_widths.reserve(text.len() * 2);
    for (index, (&byte, width)) in text.iter().zip(widths).enumerate() {
        unicode.push(char::from(byte));
        if width.is_finite()
            && width > tracking
            && byte.is_ascii_alphanumeric()
            && text.get(index + 1).is_some_and(u8::is_ascii_alphanumeric)
        {
            let offset = unicode.len();
            unicode.push(' ');
            if let Err(position) = inferred_space_offsets.binary_search(&offset) {
                inferred_space_offsets.insert(position, offset);
            }
            char_widths.extend([width - tracking, tracking]);
        } else {
            char_widths.push(width);
        }
    }
}

#[cfg(test)]
mod tracking_boundary_tests {
    use super::append_tracking_boundaries;

    #[test]
    fn rebuilds_a_long_tracked_suffix_with_one_visit_per_width() {
        const GLYPHS: usize = 32_767;
        let text = vec![b'A'; GLYPHS];
        let mut unicode = String::from("prefix:");
        let mut widths = vec![2.0; unicode.len()];
        let mut inferred_space_offsets = Vec::new();
        let mut visits = 0;
        let input_widths = std::iter::repeat_n(30.0, GLYPHS).inspect(|_| visits += 1);
        append_tracking_boundaries(
            &mut unicode,
            &mut widths,
            &mut inferred_space_offsets,
            &text,
            input_widths,
            25.0,
        );

        assert_eq!(visits, GLYPHS);
        assert_eq!(unicode, format!("prefix:{}A", "A ".repeat(GLYPHS - 1)));
        assert_eq!(&widths[..7], &[2.0; 7]);
        assert_eq!(&widths[7..widths.len() - 1], [5.0, 25.0].repeat(GLYPHS - 1));
        assert_eq!(widths.last(), Some(&30.0));
        assert_eq!(widths.iter().sum::<f32>(), 14.0 + GLYPHS as f32 * 30.0);
    }
}
