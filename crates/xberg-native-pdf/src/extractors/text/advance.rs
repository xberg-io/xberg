//! Text-position advance, space insertion, and glyph emission.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;
use smallvec::SmallVec;

/// The share of a word space that a `Tm` gap must reach, past the run's own placement gap, to part
/// two words. Measured on synthetic seams: a word a producer sets in pieces leaves a seam of up to
/// 0.79 of Helvetica's space (0.22 em), and the words of a line placed one by one leave 0.98 to 1.03
/// of it. 0.85 sits between them and clears the rounding of a placed coordinate. ~keep
const TM_WORD_GAP_OF_SPACE: f32 = 0.85;

/// The least gap, in word spaces, that ends a run, whatever its placement gap. Measured on synthetic
/// glyph-placed words: words tracked at -0.05 em leave 0.82 of Helvetica's space and part, while a word
/// gap near zero or below, as tighter tracking leaves, keeps letters drawn over each other in their run. ~keep
const TM_LEAST_WORD_GAP_OF_SPACE: f32 = 0.8;

/// The least word space of any face, in 1000ths of em: Helvetica's advance of the space glyph. A seam
/// inside a word scales with the em and not with the space a face declares, which an embedded face
/// can declare far narrower. ~keep
const TM_WORD_SPACE_FLOOR: f32 = 278.0;

/// A run of one letter is not ended by a gap under this many word spaces. A word placed glyph by
/// glyph shows its first letter alone, and a lone letter has no placement gap to take off yet. ~keep
const TM_LONE_LETTER_GAP_OF_SPACE: f32 = 1.5;

impl<'doc> TextExtractor<'doc> {
    /// Advance text position for a string (used in TJ array processing).
    /// Advance the text matrix position by the width of a text string.
    /// Returns the computed width so callers can accumulate it.
    pub(super) fn advance_position_for_string(
        &mut self,
        text: &[u8],
        repair_zero_widths: bool,
    ) -> Result<f32> {
        let state = self.state_stack.current();
        let font_size = state.font_size;
        let horizontal_scaling = state.horizontal_scaling;
        let char_space = state.char_space;
        let word_space = state.word_space;
        let wmode = state.text_wmode;

        let font = self.cached_current_font.as_deref();

        // Hoist loop-invariant computations (font cannot change mid-operator).
        // font_matrix_a converts glyph-space widths to text-space units.
        // Standard fonts (Type1/TrueType): font_matrix_a = 0.001.
        // Type3 with identity FontMatrix: font_matrix_a = 1.0 (no /1000 division).
        // Assumes FontMatrix[1] = 0 (no glyph-axis rotation), which holds for all
        // standard fonts and virtually all Type3 fonts encountered in practice. ~keep
        let font_matrix_a = font.map(|f| f.font_matrix_a).unwrap_or(0.001);
        let fs_factor = font_size * font_matrix_a;
        let hs_factor = horizontal_scaling / 100.0;
        let cs_hs = char_space * hs_factor;
        let ws_hs = word_space * hs_factor;

        let total_width = if let Some(font) = font {
            if font.subtype != "Type0" {
                // Fast path: use precomputed 256-entry width table (simple fonts) ~keep
                let width_table = Self::simple_widths(
                    self.cached_extraction_widths.as_deref(),
                    font,
                    repair_zero_widths,
                );
                let mut w_sum = 0.0f32;
                for &byte in text {
                    let mut w = width_table[byte as usize] * fs_factor * hs_factor;
                    w += cs_hs;
                    if byte == 0x20 {
                        w += ws_hs;
                    }
                    w_sum += w;
                }
                w_sum
            } else if wmode == 0 {
                // Type0/CID font, horizontal: use `shown_codes` so that the byte-width
                // (1 or 2) is determined by the font's encoding / ToUnicode CMap
                // codespace, not hardcoded to 2. Per ISO 32000-1:2008 §9.7.6.2. ~keep
                let mut w_sum = 0.0f32;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    // GH #1631: `code` is a raw content-stream character
                    // code, not a CID — it must go through `code_to_cid`
                    // before it keys /W/DW/W2, or a non-Identity
                    // predefined/embedded CMap gets the wrong width. The
                    // Tw-eligibility check below stays on the untranslated
                    // `code`: ISO 32000-1 §9.3.3 gates on the single-byte
                    // *character code* 32, not on whatever CID it resolves
                    // to. ~keep
                    let cid = font.code_to_cid(code);
                    let mut w = font.get_glyph_width(cid) * fs_factor * hs_factor;
                    w += cs_hs;
                    // Per ISO 32000-1:2008 §9.3.3: Tw applies ONLY to the
                    // single-byte character code 32, never to the byte value 32
                    // inside a multi-byte code. `shown_codes` yields the raw
                    // code plus its byte width, so gate on a single-byte 32 — a
                    // 2-byte CID #32 (0x0020) in an Identity-H/CJK font must not
                    // take Tw (it would over-advance and mis-position the run). ~keep
                    if nbytes == 1 && code == 32 {
                        w += ws_hs;
                    }
                    w_sum += w;
                }
                w_sum
            } else {
                // Type0/CID font, vertical (WMode 1): per-glyph displacement
                // is `w1y` (from /W2 or /DW2 default), in 1000ths-of-em. ~keep
                //
                // Per ISO 32000-1:2008 §9.4.4 the vertical formula is
                //     ty = (w1y * Tfs) + Tc + Tw
                // with NO Th factor. §9.3.4 defines Tz as the horizontal
                // glyph-stretching axis — it does not scale w1y, Tc, or
                // Tw in vertical mode. ~keep
                let mut w_sum = 0.0f32;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    // GH #1631: translate the raw code to a CID before the
                    // /W2 lookup; the Tw check stays on the raw code. ~keep
                    let cid = font.code_to_cid(code);
                    let w1y = font.get_vertical_metrics(cid).w1y;
                    let mut w = w1y * fs_factor;
                    w += char_space;
                    if nbytes == 1 && code == 32 {
                        w += word_space;
                    }
                    w_sum += w;
                }
                w_sum
            }
        } else {
            let default_w = 500.0 * fs_factor * hs_factor + cs_hs;
            let space_w = default_w + ws_hs;
            let mut w_sum = 0.0f32;
            for &byte in text {
                w_sum += if byte == 0x20 { space_w } else { default_w };
            }
            w_sum
        };

        // Update text matrix position per ISO 32000-1:2008 §9.4.4. The
        // axis-swap (horizontal vs vertical) is encapsulated in
        // GraphicsState::advance_text_matrix so this site does not branch. ~keep
        self.state_stack
            .current_mut()
            .advance_text_matrix(total_width);

        Ok(total_width)
    }

    /// Combined Unicode decode + width calculation in a single pass.
    /// Merges TjBuffer::append and advance_position_for_string for simple fonts,
    /// eliminating one full per-byte iteration per Tj operator.
    pub(super) fn append_and_advance(&mut self, text: &[u8]) -> Result<()> {
        if !text.is_empty()
            && self.tj_span_buffer.as_ref().is_some_and(|buffer| {
                buffer.is_empty()
                    && buffer.char_widths.is_empty()
                    && buffer.accumulated_width != 0.0
            })
        {
            let mut buffer = self
                .tj_span_buffer
                .take()
                .expect("tj_span_buffer initialized in begin_text_object");
            self.anchor_textless_buffer(&mut buffer, text);
            self.tj_span_buffer = Some(buffer);
        }

        let state = self.state_stack.current();
        let font_size = state.font_size;
        let horizontal_scaling = state.horizontal_scaling;
        let char_space = state.char_space;
        let word_space = state.word_space;
        let wmode = state.text_wmode;

        // Disjoint field borrows: cached_current_font (immutable) + tj_span_buffer (mutable) ~keep
        let font = self.cached_current_font.as_deref();
        // font_matrix_a converts glyph-space widths to text-space units.
        // Standard fonts (Type1/TrueType): font_matrix_a = 0.001.
        // Type3 with identity FontMatrix: font_matrix_a = 1.0 (no /1000 division).
        // Assumes FontMatrix[1] = 0 (no glyph-axis rotation), which holds for all
        // standard fonts and virtually all Type3 fonts encountered in practice. ~keep
        let font_matrix_a = font.map(|f| f.font_matrix_a).unwrap_or(0.001);
        let fs_factor = font_size * font_matrix_a;
        let hs_factor = horizontal_scaling / 100.0;
        let cs_hs = char_space * hs_factor;
        let ws_hs = word_space * hs_factor;
        // Safety: tj_span_buffer is always initialized via begin_text_object() ~keep
        let buffer = self
            .tj_span_buffer
            .as_mut()
            .expect("tj_span_buffer initialized in begin_text_object");

        let total_width = if let Some(font) = font {
            if font.subtype != "Type0" {
                // UTF-8-in-simple-font detection (same heuristic as
                // `append_advance_buffer`). Some producers emit raw UTF-8
                // bytes inside PDF string literals when the font declares
                // only a Latin encoding and no ToUnicode CMap. Byte-by-byte
                // Latin decoding produces mojibake. When the slice is valid
                // UTF-8 with at least one non-Latin-1 codepoint, decode as
                // UTF-8 so non-Latin scripts (Cyrillic, Greek, CJK, …) come
                // through as their intended codepoints. ~keep
                if font.to_unicode.is_none() && text.len() >= 2 {
                    let has_high = text.iter().any(|&b| b >= 0x80);
                    if has_high
                        && let Ok(decoded) = std::str::from_utf8(text)
                        && decoded.chars().any(|c| c as u32 > 0xFF)
                    {
                        let width_table = Self::simple_widths(
                            self.cached_extraction_widths.as_deref(),
                            font,
                            true,
                        );
                        let mut w_sum = 0.0f32;
                        let mut glyph_sum = 0.0f32;
                        for &byte in text {
                            let glyph_w = width_table[byte as usize] * fs_factor * hs_factor;
                            glyph_sum += glyph_w;
                            let mut w = glyph_w;
                            w += cs_hs;
                            if byte == 0x20 {
                                w += ws_hs;
                            }
                            w_sum += w;
                        }
                        let decoded = without_symbol_marker(decoded);
                        let char_count = decoded.chars().count();
                        if char_count > 0 {
                            let per_char = w_sum / char_count as f32;
                            let glyph_per_char = glyph_sum / char_count as f32;
                            for ch in decoded.chars() {
                                buffer.unicode.push(ch);
                                buffer.char_widths.push(per_char);
                                buffer.glyph_widths.push(glyph_per_char);
                            }
                        }
                        buffer.ligature_tail = false;
                        buffer.ink_unknown();
                        buffer.clear_glyph_tracking();
                        // Fall through to the matrix update at the
                        // bottom of the function via `w_sum`. Vertical
                        // mode flips the axis inside the helper. ~keep
                        self.state_stack.current_mut().advance_text_matrix(w_sum);
                        return Ok(());
                    }
                }

                let char_table = font.get_byte_to_char_table();
                let width_table =
                    Self::simple_widths(self.cached_extraction_widths.as_deref(), font, true);
                let mut w_sum = 0.0f32;
                buffer.note_cmsy_slot(text);
                let run_start = buffer.unicode.len();
                let two_letter_show = text.len() == 2 && text.is_ascii();
                for (byte_index, &byte) in text.iter().enumerate() {
                    let c = char_table[byte as usize];
                    let current_is_text = c != '\0' && !c.is_whitespace();
                    buffer.split_before_tracking_word_gap(char_space, font_size, current_is_text);
                    let len_before = buffer.unicode.len();
                    if c != '\0' {
                        buffer.unicode.push(c);
                    } else {
                        // Rare: multi-char mapping or unmapped byte ~keep
                        push_unmapped_simple_glyph(
                            &mut buffer.unicode,
                            font,
                            byte as u32,
                            buffer.unmapped_type3,
                        );
                    }
                    let glyph_w = width_table[byte as usize] * fs_factor * hs_factor;
                    if buffer.unicode[len_before..]
                        .chars()
                        .any(|c| !c.is_whitespace())
                    {
                        let pen = buffer.accumulated_width + w_sum;
                        buffer.note_ink(pen, glyph_w);
                    }
                    let mut w = glyph_w;
                    w += cs_hs;
                    if byte == 0x20 {
                        w += ws_hs;
                    }
                    w_sum += w;
                    let chars_added = buffer.unicode[len_before..].chars().count();
                    buffer.ligature_tail = chars_added > 1;
                    if chars_added == 1 {
                        buffer.char_widths.push(w);
                        buffer.glyph_widths.push(glyph_w);
                    } else if chars_added > 1 {
                        let per_char = w / chars_added as f32;
                        let glyph_per_char = glyph_w / chars_added as f32;
                        for _ in 0..chars_added {
                            buffer.char_widths.push(per_char);
                            buffer.glyph_widths.push(glyph_per_char);
                        }
                    }
                    buffer.record_glyph_tracking(
                        char_space,
                        font_size,
                        cs_hs,
                        two_letter_show && byte_index == 0,
                    );
                }
                buffer.record_decode(run_start, || text.len() == 1);
                w_sum
            } else if wmode == 0 {
                // Type0/CID font, horizontal: unified iterator handles 1- or
                // 2-byte codes per ToUnicode codespace. ~keep
                buffer.append(text)?;
                let mut w_sum = 0.0f32;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    // GH #1631: translate to a CID before the width lookup;
                    // Tw stays keyed on the raw code (§9.3.3). ~keep
                    let cid = font.code_to_cid(code);
                    let glyph_w = font.get_glyph_width(cid) * fs_factor * hs_factor;
                    let mut w = glyph_w;
                    w += cs_hs;
                    // Per ISO 32000-1:2008 §9.3.3: Tw applies only to the
                    // single-byte character code 32 — a 2-byte CID 32 inside
                    // an Identity-H/CJK font must not take Tw. ~keep
                    if nbytes == 1 && code == 32 {
                        w += ws_hs;
                    }
                    let (ink, letter_count) = font.with_char_to_unicode(code, |letters| {
                        (shows_ink(letters), count_letters(letters))
                    });
                    if ink {
                        let pen = buffer.accumulated_width + w_sum;
                        buffer.note_ink(pen, glyph_w);
                    }
                    w_sum += w;
                    // One width for each output letter, as in the string-array path. ~keep
                    buffer.ligature_tail = letter_count > 1;
                    buffer.push_letter_widths(letter_count, w);
                    buffer.push_glyph_widths(letter_count, glyph_w);
                }
                w_sum
            } else {
                // Type0/CID font, vertical (WMode 1): per-glyph displacement
                // is `w1y` (from /W2 or /DW2), in 1000ths-of-em.
                //
                // Per ISO 32000-1:2008 §9.4.4: `ty = (w1y * Tfs) + Tc + Tw`,
                // with no Th (Tz only stretches glyphs along the horizontal
                // axis per §9.3.4). ~keep
                buffer.append(text)?;
                if !text.is_empty() {
                    buffer.ink_unknown();
                }
                let mut w_sum = 0.0f32;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    let cid = font.code_to_cid(code);
                    let w1y = font.get_vertical_metrics(cid).w1y;
                    let glyph_w = w1y * fs_factor;
                    let mut w = glyph_w;
                    w += char_space;
                    // Per ISO 32000-1:2008 §9.3.3: Tw applies only to the
                    // single-byte character code 32. ~keep
                    if nbytes == 1 && code == 32 {
                        w += word_space;
                    }
                    w_sum += w;
                    let letters = letter_count_of(font, code);
                    buffer.push_letter_widths(letters, w);
                    buffer.push_glyph_widths(letters, glyph_w);
                }
                w_sum
            }
        } else {
            buffer.append(text)?;
            if !text.is_empty() {
                buffer.ink_unknown();
            }
            let default_glyph = 500.0 * fs_factor * hs_factor;
            let default_w = default_glyph + cs_hs;
            let space_w = default_w + ws_hs;
            let mut w_sum = 0.0f32;
            for &byte in text {
                let w = if byte == 0x20 { space_w } else { default_w };
                w_sum += w;
                buffer.char_widths.push(w);
                buffer.glyph_widths.push(default_glyph);
            }
            w_sum
        };

        buffer.add_width(total_width);

        // Update text matrix position per ISO 32000-1:2008 §9.4.4. The
        // axis-swap (H vs V) is encapsulated in advance_text_matrix. ~keep
        self.state_stack
            .current_mut()
            .advance_text_matrix(total_width);

        Ok(())
    }

    /// A glyph with no text leaves the buffer empty of text but records its advance. When a string
    /// with text follows in the same buffer, start the run at the pen that string is drawn at (#4977). ~keep
    fn anchor_textless_buffer(&self, buffer: &mut TjBuffer, text: &[u8]) {
        if text.is_empty()
            || !buffer.is_empty()
            || !buffer.char_widths.is_empty()
            || buffer.accumulated_width == 0.0
        {
            return;
        }
        let pen_continuation = buffer.pen_continuation;
        *buffer = TjBuffer::new_with_provenance_cache(
            self.state_stack.current(),
            self.current_mcid,
            self.cached_current_font.clone(),
            &self.font_provenance_cache,
        );
        buffer.pen_continuation = pen_continuation;
    }

    /// Combined Unicode decode + width + position advance for a local buffer.
    /// Same as append_and_advance but works on an explicit buffer parameter
    /// instead of self.tj_span_buffer. Used by TJ array processing.
    pub(super) fn append_advance_buffer(
        &mut self,
        buffer: &mut TjBuffer,
        text: &[u8],
        repair_zero_widths: bool,
    ) -> Result<()> {
        self.anchor_textless_buffer(buffer, text);

        let state = self.state_stack.current();
        let font_size = state.font_size;
        let horizontal_scaling = state.horizontal_scaling;
        let char_space = state.char_space;
        let word_space = state.word_space;
        let wmode = state.text_wmode;

        let font = self.cached_current_font.as_deref();
        // font_matrix_a converts glyph-space widths to text-space units.
        // Standard fonts (Type1/TrueType): font_matrix_a = 0.001.
        // Type3 with identity FontMatrix: font_matrix_a = 1.0 (no /1000 division).
        // Assumes FontMatrix[1] = 0 (no glyph-axis rotation), which holds for all
        // standard fonts and virtually all Type3 fonts encountered in practice. ~keep
        let font_matrix_a = font.map(|f| f.font_matrix_a).unwrap_or(0.001);
        let fs_factor = font_size * font_matrix_a;
        let hs_factor = horizontal_scaling / 100.0;
        let cs_hs = char_space * hs_factor;
        let ws_hs = word_space * hs_factor;

        let total_width = if let Some(font) = font {
            if font.subtype != "Type0" {
                // UTF-8-in-simple-font detection.
                //
                // Some producers (Russian CAD exporters, MS Office via
                // non-English locales) emit UTF-8 byte sequences inside PDF
                // string literals for a font that only declares a Latin
                // encoding (WinAnsi, StandardEncoding, MacRoman) and no
                // ToUnicode CMap. Byte-by-byte decoding through the Latin
                // encoding produces mojibake like `ÐÐ¸ÑÑ` for "Лист".
                //
                // Heuristic: when the font has no ToUnicode and the entire
                // text slice is a valid UTF-8 sequence whose decoded
                // codepoints contain at least one non-Latin-1 character
                // (U+0100 and above), treat the slice as UTF-8 directly.
                // The non-Latin-1 gate prevents mis-interpreting genuine
                // Latin-1 Supplement content (`Résumé`, etc.) — those
                // decode entirely into U+0000..U+00FF and are left alone. ~keep
                let utf8_width: Option<f32> = if font.to_unicode.is_none() && text.len() >= 2 {
                    let has_high = text.iter().any(|&b| b >= 0x80);
                    if has_high {
                        if let Ok(decoded) = std::str::from_utf8(text) {
                            let has_non_latin1 = decoded.chars().any(|c| c as u32 > 0xFF);
                            if has_non_latin1 {
                                let width_table = Self::simple_widths(
                                    self.cached_extraction_widths.as_deref(),
                                    font,
                                    repair_zero_widths,
                                );
                                let mut w_sum = 0.0f32;
                                let mut glyph_sum = 0.0f32;
                                for &byte in text {
                                    let glyph_w =
                                        width_table[byte as usize] * fs_factor * hs_factor;
                                    glyph_sum += glyph_w;
                                    let mut w = glyph_w;
                                    w += cs_hs;
                                    if byte == 0x20 {
                                        w += ws_hs;
                                    }
                                    w_sum += w;
                                }
                                let decoded = without_symbol_marker(decoded);
                                let char_count = decoded.chars().count();
                                if char_count > 0 {
                                    let per_char = w_sum / char_count as f32;
                                    let glyph_per_char = glyph_sum / char_count as f32;
                                    for ch in decoded.chars() {
                                        buffer.unicode.push(ch);
                                        buffer.char_widths.push(per_char);
                                        buffer.glyph_widths.push(glyph_per_char);
                                    }
                                }
                                tracing::trace!(target: LOG_TARGET,
                                    "UTF-8 mojibake repair: decoded {} Latin-1 bytes as {} chars via UTF-8 in font '{}'",
                                    text.len(),
                                    char_count,
                                    font.base_font
                                );
                                Some(w_sum)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(w) = utf8_width {
                    buffer.ink_unknown();
                    buffer.clear_glyph_tracking();
                    buffer.add_width(w);
                    self.state_stack.current_mut().advance_text_matrix(w);
                    return Ok(());
                }

                let char_table = font.get_byte_to_char_table();
                let width_table = Self::simple_widths(
                    self.cached_extraction_widths.as_deref(),
                    font,
                    repair_zero_widths,
                );
                let mut w_sum = 0.0f32;
                buffer.note_cmsy_slot(text);
                let run_start = buffer.unicode.len();
                let two_letter_show = text.len() == 2 && text.is_ascii();
                for (byte_index, &byte) in text.iter().enumerate() {
                    let c = char_table[byte as usize];
                    if c == ' ' {
                        let mut space_w =
                            width_table[byte as usize] * fs_factor * hs_factor + cs_hs;
                        if byte == 0x20 {
                            space_w += ws_hs;
                        }
                        if buffer.absorb_roomless_space(space_w) {
                            w_sum += space_w;
                            continue;
                        }
                    }
                    let current_is_text = c != '\0' && !c.is_whitespace();
                    buffer.split_before_tracking_word_gap(char_space, font_size, current_is_text);
                    let len_before = buffer.unicode.len();
                    buffer.pullback = 0.0;
                    if c != '\0' {
                        buffer.unicode.push(c);
                    } else {
                        push_unmapped_simple_glyph(
                            &mut buffer.unicode,
                            font,
                            byte as u32,
                            buffer.unmapped_type3,
                        );
                    }
                    let glyph_w = width_table[byte as usize] * fs_factor * hs_factor;
                    if buffer.unicode[len_before..]
                        .chars()
                        .any(|c| !c.is_whitespace())
                    {
                        let pen = buffer.accumulated_width + w_sum;
                        buffer.note_ink(pen, glyph_w);
                    }
                    let mut w = glyph_w;
                    w += cs_hs;
                    if byte == 0x20 {
                        w += ws_hs;
                    }
                    w_sum += w;
                    let chars_added = buffer.unicode[len_before..].chars().count();
                    buffer.ligature_tail = chars_added > 1;
                    if chars_added == 1 {
                        buffer.char_widths.push(w);
                        buffer.glyph_widths.push(glyph_w);
                    } else if chars_added > 1 {
                        let per_char = w / chars_added as f32;
                        let glyph_per_char = glyph_w / chars_added as f32;
                        for _ in 0..chars_added {
                            buffer.char_widths.push(per_char);
                            buffer.glyph_widths.push(glyph_per_char);
                        }
                    }
                    buffer.record_glyph_tracking(
                        char_space,
                        font_size,
                        cs_hs,
                        two_letter_show && byte_index == 0,
                    );
                }
                buffer.record_decode(run_start, || text.len() == 1);
                w_sum
            } else if wmode == 0 {
                // Width calculation: use `shown_codes` so byte-width respects the
                // CMap codespace (1 or 2 bytes per character). Fixes CJK fonts
                // whose encoding name doesn't match the well-known Identity-H/EUC/…
                // keyword patterns but whose ToUnicode CMap declares a 2-byte
                // codespace range (§9.7.5). ~keep
                let mut w_sum = 0.0f32;
                // `kept_from` is where the text not yet appended starts; `offset` is the current code. ~keep
                let mut kept_from = 0usize;
                let mut offset = 0usize;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    // GH #1631: translate to a CID before the width lookup;
                    // Tw stays keyed on the raw code (§9.3.3). ~keep
                    let cid = font.code_to_cid(code);
                    let glyph_w = font.get_glyph_width(cid) * fs_factor * hs_factor;
                    let mut w = glyph_w;
                    w += cs_hs;
                    if nbytes == 1 && code == 32 {
                        w += ws_hs;
                    }
                    let (is_space, ink, letter_count) =
                        font.with_char_to_unicode(code, |letters| {
                            (
                                letters == Some(" "),
                                shows_ink(letters),
                                count_letters(letters),
                            )
                        });
                    if is_space && buffer.absorb_roomless_space(w) {
                        buffer.append(&text[kept_from..offset])?;
                        kept_from = offset + nbytes;
                        offset = kept_from;
                        w_sum += w;
                        continue;
                    }
                    if ink {
                        let pen = buffer.accumulated_width + w_sum;
                        buffer.note_ink(pen, glyph_w);
                    }
                    buffer.pullback = 0.0;
                    buffer.ligature_tail = letter_count > 1;
                    offset += nbytes;
                    w_sum += w;
                    buffer.push_letter_widths(letter_count, w);
                    buffer.push_glyph_widths(letter_count, glyph_w);
                }
                buffer.append(&text[kept_from..])?;
                w_sum
            } else {
                // Type0/CID font, vertical mode: per-glyph displacement is
                // /W2 `w1y` (or /DW2 default), in 1000ths-of-em. The
                // vertical formula `ty = (w1y * Tfs) + Tc + Tw` (§9.4.4)
                // does NOT apply Th — Tz only scales glyphs horizontally
                // (§9.3.4). ~keep
                buffer.append(text)?;
                if !text.is_empty() {
                    buffer.ink_unknown();
                }
                let mut w_sum = 0.0f32;
                for (code, nbytes) in shown_codes(text, Some(font)) {
                    let cid = font.code_to_cid(code);
                    let w1y = font.get_vertical_metrics(cid).w1y;
                    let glyph_w = w1y * fs_factor;
                    let mut w = glyph_w;
                    w += char_space;
                    if nbytes == 1 && code == 32 {
                        w += word_space;
                    }
                    w_sum += w;
                    let letters = letter_count_of(font, code);
                    buffer.push_letter_widths(letters, w);
                    buffer.push_glyph_widths(letters, glyph_w);
                }
                w_sum
            }
        } else {
            buffer.append(text)?;
            if !text.is_empty() {
                buffer.ink_unknown();
            }
            let default_glyph = 500.0 * fs_factor * hs_factor;
            let default_w = default_glyph + cs_hs;
            let space_w = default_w + ws_hs;
            let mut w_sum = 0.0f32;
            for &byte in text {
                let w = if byte == 0x20 { space_w } else { default_w };
                w_sum += w;
                buffer.char_widths.push(w);
                buffer.glyph_widths.push(default_glyph);
            }
            w_sum
        };

        buffer.add_width(total_width);

        self.state_stack
            .current_mut()
            .advance_text_matrix(total_width);

        Ok(())
    }

    /// Insert a space character as a separate span. `closes_ltr_run` says the run the space follows
    /// ends in a left-to-right character.
    pub(super) fn insert_space_as_span(&mut self, closes_ltr_run: bool) -> Result<()> {
        let mcid_scope = self.current_mcid_owner_scope();
        let state = self.state_stack.current();
        let font_size = state.font_size;
        let text_matrix = state.text_matrix;
        let ctm = state.ctm;
        let effective_font_size = font_size * Matrix::text_scales(&text_matrix, &ctm).1;
        let word_space = state.word_space;
        let horizontal_scaling = state.horizontal_scaling;
        let wmode = state.text_wmode;

        // Calculate space displacement along the active writing axis. In
        // horizontal mode this is the glyph width (250/1000 em ≈ quarter
        // em) plus Tw, scaled by Th. In vertical mode Tz does not apply
        // (§9.3.4) and we use the same magnitude as a writing-axis step
        // — the synthetic gap a TJ offset stands in for.
        //
        // NOTE: the displacement is expressed against the raw `Tf` size,
        // not the `Tm`-scaled effective size, so for print-era producers
        // that set `/F 1 Tf` with the size in `Tm` this span is narrower
        // in device space than a quarter em. That geometry is load-bearing
        // for the downstream column/line heuristics, which were tuned
        // against it — widening it reorders text on real documents — so
        // the lockstep fix below keeps a `char_widths` entry
        // consistent with this bbox rather than rescaling both. ~keep
        let space_advance = if wmode == 0 {
            (250.0 * font_size / 1000.0 + word_space) * horizontal_scaling / 100.0
        } else {
            250.0 * font_size / 1000.0 + word_space
        };

        // Apply CTM to get position in user space
        // Per PDF Spec ISO 32000-1:2008 Section 9.4.4 ~keep
        let text_pos = text_matrix.transform_point(0.0, 0.0);
        let user_pos = ctm.transform_point(text_pos.x, text_pos.y);

        tracing::trace!(target: LOG_TARGET,
            "Inserting space span from TJ offset (offset_semantic=true) at position ({:.2}, {:.2})",
            user_pos.x,
            user_pos.y
        );

        let font_name_space = state
            .font_name
            .clone()
            .unwrap_or_else(|| "Unknown".to_string());
        let space_font = state
            .font_name
            .as_ref()
            .and_then(|name| self.fonts.get(name));
        let is_italic_space = space_font.is_some_and(|font| font.is_italic());
        // After a left-to-right run the space carries the weight of its font, as a glyph run's buffer
        // does: span merging joins only same-weight spans, so a regular space between two bold words
        // stays a span of its own, which segment projection drops as blank, and a word gap narrower
        // than the geometric threshold (a bold heading set with 0.13 em `TJ` gaps) loses its space.
        // A right-to-left run is drawn in visual order and put in logical order span by span, so a
        // bold space there stays regular: joined to its run, it would let the merge pass weld the
        // next word drawn onto it, two words in visual order (`التحقق خطوات`). ~keep
        let space_weight = if closes_ltr_run && space_font.is_some_and(|font| font.is_bold()) {
            FontWeight::Bold
        } else {
            FontWeight::Normal
        };
        // Bbox geometry follows the writing axis: a horizontal gap is
        // wide and font-tall; a vertical gap is glyph-em-wide and tall
        // along the writing direction. Downstream layout heuristics
        // (column detection, line breaking) read width vs height to
        // decide orientation, so labeling the synthetic-space geometry
        // correctly keeps them honest. ~keep
        let (space_width, space_height) = if wmode == 0 {
            (space_advance, effective_font_size)
        } else {
            (effective_font_size, space_advance.abs())
        };
        let span = TextSpan {
            provenance: None,
            text: " ".to_string(),
            bbox: Rect {
                x: user_pos.x,
                y: user_pos.y,
                width: space_width,
                height: space_height,
            },
            font_name: font_name_space.into(),
            font_size: effective_font_size,
            font_weight: space_weight,
            color: Color::new(
                state.fill_color_rgb.0,
                state.fill_color_rgb.1,
                state.fill_color_rgb.2,
            ),
            mcid: self.current_mcid,
            mcid_scope: Some(mcid_scope),
            sequence: self.span_sequence_counter,
            split_boundary_before: false,
            offset_semantic: true,
            char_spacing: state.char_space, // Tc - captured from PDF content stream ~keep
            word_spacing: state.word_space, // Tw - captured from PDF content stream ~keep
            horizontal_scaling: state.horizontal_scaling,
            // ~keep
            is_italic: is_italic_space,
            is_monospace: false,
            primary_detected: false,
            artifact_type: self.current_artifact_type(),
            // One synthetic space char ⇒ one width entry, so the span-merge
            // lockstep (`char_widths.len() == text.chars().count()`) holds
            // from birth regardless of merge order. Horizontal widths are the
            // bbox extent along x; vertical widths are the signed downward
            // advance matching `space_height`, so `to_chars_vertical` rebuilds
            // the same vertical box instead of a full-em glyph. ~keep
            char_widths: vec![if wmode == 0 {
                space_width
            } else {
                -space_height
            }],
            char_x_offsets: Vec::new(),
            heading_level: None,
            rotation_degrees: snap_run_rotation(&state.text_matrix.multiply(&state.ctm)),
            wmode: state.text_wmode,
            text_rise: if state.font_size > 0.0 {
                state.text_rise / state.font_size
            } else {
                0.0
            },
            rtl_draw_logical: false,
            ligature_glyph: false,
            inferred_space_offsets: vec![0],
            sheared: false,
            mirrored: run_is_mirrored(&state.text_matrix.multiply(&state.ctm)),
            page_rotation_applied: 0,
            ink_extent: None,
            style: self.read_styles.then(|| {
                crate::layout::TextStyles::new(
                    crate::layout::TextStyle::of_fill(
                        Color::new(
                            state.fill_color_rgb.0,
                            state.fill_color_rgb.1,
                            state.fill_color_rgb.2,
                        ),
                        state.fills_default_black(),
                    ),
                    1,
                )
            }),
        };
        self.span_sequence_counter += 1;

        tracing::trace!(target: LOG_TARGET, "PUSH space span with offset_semantic={}", span.offset_semantic);

        let invisible = super::paints_invisible_text(state);
        let rendering = text_matrix.multiply(&ctm);
        self.push_span(span, state.render_mode, invisible, &rendering, None);

        // Do NOT advance the text matrix here. The caller drives the
        // matrix forward by the *actual* TJ offset via
        // `advance_position_for_offset` immediately after; advancing
        // by `space_width` on top of that would double-count the gap
        // and capture the wrong `user_pos_x` when the next buffer is
        // created, producing spans whose bbox.x sits ~one synthetic
        // space-width to the right of the character actually drawn. ~keep

        Ok(())
    }

    /// Advance text position for a TJ offset value.
    ///
    /// Per ISO 32000-1:2008 §9.4.4 a number element in a TJ array shifts
    /// the position along the **active** writing axis:
    ///   horizontal: tx = -offset / 1000 * font_size * Th
    ///   vertical:   ty = -offset / 1000 * font_size     (NO Th)
    /// Th (Tz) is the horizontal glyph-stretching axis (§9.3.4) and does
    /// not apply in vertical mode. The matrix-side axis-swap lives in
    /// `advance_text_matrix`.
    pub(super) fn advance_position_for_offset(&mut self, offset: f32) -> Result<()> {
        let tx = self.tj_offset_advance(offset);
        self.state_stack.current_mut().advance_text_matrix(tx);

        Ok(())
    }

    /// The shift along the active writing axis, in text space, of a TJ offset value. ~keep
    pub(super) fn tj_offset_advance(&self, offset: f32) -> f32 {
        let state = self.state_stack.current();
        if state.text_wmode == 0 {
            -offset / 1000.0 * state.font_size * state.horizontal_scaling / 100.0
        } else {
            -offset / 1000.0 * state.font_size
        }
    }

    /// Fold a sub-threshold TJ offset into the active buffer's advance record
    /// so its `char_widths`/`accumulated_width` track the text-matrix position.
    ///
    /// The displacement is computed identically to `advance_position_for_offset`
    /// (text space, before the `user_h_scale` applied at flush) so it lands in
    /// the same units as the per-glyph advances pushed during string append.
    /// The offset conventionally belongs to the *preceding* glyph (it adjusts
    /// spacing after it), so it is added to the last recorded advance; if no
    /// glyph has been recorded yet the matrix move alone already positions the
    /// next buffer, so there is nothing to fold.
    pub(super) fn fold_offset_into_buffer(&self, buffer: &mut TjBuffer, offset: f32) {
        let Some(last) = buffer.char_widths.last_mut() else {
            return;
        };
        let state = self.state_stack.current();
        let adv = if state.text_wmode == 0 {
            -offset / 1000.0 * state.font_size * state.horizontal_scaling / 100.0
        } else {
            -offset / 1000.0 * state.font_size
        };
        *last += adv;
        let offset = buffer.offset_after_last_glyph() + adv;
        buffer.trailing_offset = (buffer.char_widths.len(), offset);
        buffer.add_width(adv);
        buffer.pullback = (buffer.pullback - adv).max(0.0);
    }

    /// Whether `(e, f)` continues `start`'s run along that run's writing axis.
    ///
    /// ISO 32000-1:2008 §9.4.4 places the writing direction along the matrix's
    /// `(a, b)` row, so the displacement resolves into a component along it
    /// (the advance) and one perpendicular (the line offset). For any `b = 0,
    /// a > 0` matrix the along test equals the caller's raw `e` test and the
    /// perpendicular test is implied by the raw `f` band (`hypot(c, d) >=
    /// |d|`, equal only when unskewed), so ANDing it in cannot change upright
    /// output.
    ///
    /// WMode 1 is exempt: vertical text advances along `(c, d)` instead, the
    /// branch [`GraphicsState::advance_text_matrix`] already makes, and reading
    /// its advance as a perpendicular offset splits a column glyph by glyph.
    pub(super) fn advances_along_writing_axis(
        start: Matrix,
        wmode: u8,
        e: f32,
        f: f32,
        font_size: f32,
    ) -> bool {
        if wmode != 0 {
            return true;
        }
        // Unit vector along the writing direction. A degenerate (zero-scale)
        // matrix has no direction to speak of; fall back to +x so such runs
        // behave exactly as they did before this test existed. ~keep
        let axis = (start.a * start.a + start.b * start.b).sqrt();
        let (ux, uy) = if axis > 0.0 {
            (start.a / axis, start.b / axis)
        } else {
            (1.0, 0.0)
        };
        let (dx, dy) = (e - start.e, f - start.f);
        let along = ux * dx + uy * dy;
        let perp = -uy * dx + ux * dy;
        // Perpendicular scale; `hypot(c, d) >= |d|`, so an upright (`b == 0`)
        // run keeps at least the raw `f` band. ~keep
        let line_scale = (start.c * start.c + start.d * start.d).sqrt();
        let tolerance = ((font_size * line_scale).abs() * 0.5).max(0.5);
        perp.abs() <= tolerance && along >= 0.0
    }

    /// The run's displacement along its writing axis when `(e, f)` continues the run that started at
    /// `start`, or `None` when it ends the run. On top of [`Self::advances_along_writing_axis`], a
    /// jump past the run's end (`accumulated`, in the units of `e` and `f`) by more than a column gap
    /// ends it: `max(3 x font size, 30 pt)` is the threshold the line grouping already uses to
    /// separate columns, so a producer that positions every cell with an absolute `Tm` does not glue
    /// columns into one span. Vertical writing mode keeps the raw same-line, forward test. ~keep
    pub(super) fn run_continuation_along(
        start: Matrix,
        wmode: u8,
        e: f32,
        f: f32,
        font_size: f32,
        accumulated: f32,
    ) -> Option<f32> {
        if wmode != 0 {
            let on_line = (f - start.f).abs() <= ((font_size * start.d).abs() * 0.5).max(0.5);
            return (on_line && e >= start.e).then_some(e - start.e);
        }
        if !Self::advances_along_writing_axis(start, wmode, e, f, font_size) {
            return None;
        }
        let axis = (start.a * start.a + start.b * start.b).sqrt();
        let (ux, uy) = if axis > 0.0 {
            (start.a / axis, start.b / axis)
        } else {
            (1.0, 0.0)
        };
        let along = ux * (e - start.e) + uy * (f - start.f);
        let limit = (font_size * axis * 3.0).abs().max(30.0);
        (along - accumulated <= limit).then_some(along)
    }

    /// How far the pen at `(e, f)` lies from `start`'s origin along the run, in text space.
    ///
    /// `e` and `f` are user-space coordinates, while a run's `accumulated_width` is in text space and
    /// the flush scales it by the run's matrix. A text matrix that scales the glyphs (`a = 0.75`) needs
    /// the user-space move divided by that scale, or the run comes out narrower than the glyphs it
    /// holds. For `a = 1` this is `e - start.e`. A turned matrix takes the move along its writing axis
    /// `(a, b)` (ISO 32000-1 §9.4.4), in the same unit. WMode 1 and a matrix with no writing axis keep
    /// the raw difference, as before. ~keep
    pub(super) fn text_space_advance(start: Matrix, wmode: u8, e: f32, f: f32) -> f32 {
        let dx = e - start.e;
        if wmode != 0 {
            return dx;
        }
        if start.b == 0.0 && start.a > 0.0 {
            return dx / start.a;
        }
        let axis = start.a * start.a + start.b * start.b;
        if axis == 0.0 {
            return dx;
        }
        (dx * start.a + (f - start.f) * start.b) / axis
    }

    /// Whether a `Tm` that changes the horizontal scale of an upright run from `start.a` to `a` puts its
    /// origin `e` at the run's pen (GH#2664): within `[severe_overlap_pt, 0]` of it in user space, with
    /// the rounding error of the coordinate allowed above zero, and forward of the run's start, as
    /// the continuation under an unchanged matrix requires. The caller has checked that `b`, `c`,
    /// `d` and the line are unchanged. ~keep
    pub(super) fn stretched_tm_starts_at_the_pen(
        buffer: &TjBuffer,
        a: f32,
        e: f32,
        severe_overlap_pt: f32,
    ) -> bool {
        let start = buffer.start_matrix;
        if buffer.is_empty()
            || buffer.wmode != 0
            || start.b != 0.0
            || start.a <= 0.0
            || a <= 0.0
            || a == start.a
        {
            return false;
        }
        if e < start.e {
            return false;
        }
        let gap = (Self::text_space_advance(start, 0, e, start.f) - buffer.accumulated_width)
            * buffer.user_h_scale;
        gap >= severe_overlap_pt && gap <= edge_rounding_error(e)
    }

    /// Whether a `Tm` that continues an OCR-layer run (render mode 3) shows the next string at least
    /// `OCR_LAYER_MIN_WORD_GAP_EM` past the run's last glyph. Such a layer shows each recognised word
    /// as its own string at the word's box, so the run ends there and the span merge decides the word
    /// break, as for strings a `Td` apart; a word split into abutting strings stays one run. ~keep
    pub(super) fn tm_parts_ocr_layer_words(buffer: &TjBuffer, e: f32) -> bool {
        let start = buffer.start_matrix;
        if buffer.render_mode != 3 || buffer.wmode != 0 || start.b != 0.0 || start.a <= 0.0 {
            return false;
        }
        let end = buffer
            .ends_at_continuing_tm()
            .unwrap_or(buffer.accumulated_width);
        let gap = (Self::text_space_advance(start, 0, e, start.f) - end) * buffer.user_h_scale;
        gap >= super::span_merging::OCR_LAYER_MIN_WORD_GAP_EM * buffer.effective_font_size
    }

    /// Whether a `Tm` that continues a proportional run puts the next string a word space past the
    /// run's last glyph, in the unit of the run's width. The word space is the face's space, never
    /// under `TM_WORD_SPACE_FLOOR`. The run ends when the gap reaches `TM_LEAST_WORD_GAP_OF_SPACE` of
    /// it and, less the run's placement gap, `TM_WORD_GAP_OF_SPACE` of it; the span merge then decides
    /// the word break. The placement gap is the mean gap of the run's `Tm` jumps when at least half of
    /// its letter boundaries are jumps, else 0. A run of one letter ends only at
    /// `TM_LONE_LETTER_GAP_OF_SPACE` word spaces. Fixed-pitch, vertical, rotated and mirrored
    /// (`a <= 0`) runs, runs that end in white space or hold a letter of a script written without word
    /// spaces, and runs with no cached font keep the old path. ~keep
    pub(super) fn tm_parts_words(buffer: &TjBuffer, e: f32, font_size: f32) -> bool {
        use crate::text::complex_script_detector::has_spaceless_script;
        let start = buffer.start_matrix;
        if buffer.wmode != 0
            || buffer.is_monospace
            || start.b != 0.0
            || start.a <= 0.0
            || buffer.unicode.ends_with(char::is_whitespace)
            || has_spaceless_script(&buffer.unicode)
        {
            return false;
        }
        let Some(font) = buffer.cached_font.as_ref() else {
            return false;
        };
        let gap = Self::text_space_advance(start, 0, e, start.f) - buffer.accumulated_width;
        // A Type3 face gives its widths in glyph space, which its font matrix maps to text space. ~keep
        let declared = if font.subtype == "Type3" {
            font.get_glyph_width(0x20) * font.font_matrix_a / 0.001
        } else {
            font.get_space_glyph_width()
        };
        let declared = declared.max(TM_WORD_SPACE_FLOOR);
        let space = declared / 1000.0 * font_size * buffer.horizontal_scaling / 100.0;
        let letters = buffer.char_widths.len();
        if letters < 2 && gap < TM_LONE_LETTER_GAP_OF_SPACE * space {
            return false;
        }
        let jumps = buffer.tm_jumps as usize;
        let placement = if jumps > 0 && 2 * jumps + 1 >= letters {
            buffer.tm_gap_sum / jumps as f32
        } else {
            0.0
        };
        gap >= TM_LEAST_WORD_GAP_OF_SPACE * space && gap - placement >= TM_WORD_GAP_OF_SPACE * space
    }

    /// Restate the run in the unit of the new horizontal scale `a`, so that the glyphs it holds keep
    /// their user-space width and the glyphs to come are measured in the new unit: the widths scale by
    /// the old `a` over the new one, the user-space scale by the inverse, and the pen reads from `e`
    /// under the new matrix, and the width a continuing `Tm` recorded scales with the glyphs. The
    /// pull-back is not scaled: only a `TJ` array raises it, in its own buffer, so the run a `Tm`
    /// restates holds none. ~keep
    pub(super) fn restate_run_under_stretched_tm(buffer: &mut TjBuffer, a: f32, e: f32) {
        let ratio = buffer.start_matrix.a / a;
        for width in &mut buffer.char_widths {
            *width *= ratio;
        }
        buffer.user_h_scale /= ratio;
        buffer.start_matrix.a = a;
        let pen = Self::text_space_advance(buffer.start_matrix, 0, e, buffer.start_matrix.f);
        buffer.restate_width_under_stretched_tm(ratio, pen);
        if let Some(tracking) = &mut buffer.last_glyph_tracking {
            tracking.advance *= ratio;
        }
        // A new matrix sets the pen again: the pull-back after a ligature no longer refers to the
        // glyph that ends the run. ~keep
        buffer.ligature_tail = false;
    }

    /// A `Td` or `TD` with no line move right after a `TJ` array that marked a word boundary keeps the
    /// array's pen for the next `TJ` (see `PenSeam`). ~keep
    pub(super) fn carry_pen_seam(&mut self, seam: Option<PenSeam>, ty: f32) {
        if ty == 0.0 && seam == Some(PenSeam::TjArrayEnd) {
            self.pen_seam = Some(PenSeam::ContinuesPen);
        }
    }

    /// Whether the current font gives the width of its glyphs, from a `/Widths` array or from the
    /// Adobe metrics of a standard font, so that the extractor's pen is the producer's pen. ~keep
    pub(super) fn current_font_gives_widths(&self) -> bool {
        self.cached_current_font
            .as_deref()
            .is_some_and(|font| font.has_explicit_widths() || font.has_standard_font_metrics())
    }

    /// Flush accumulated Tj span buffer into a single TextSpan.
    ///
    /// This is similar to flush_tj_buffer but works with the tj_span_buffer field
    /// which accumulates consecutive Tj operators.
    pub(super) fn flush_tj_span_buffer(&mut self) -> Result<()> {
        if let Some(mut buffer) = self.tj_span_buffer.take()
            && !buffer.is_empty()
        {
            // A run that a continuing `Tm` moved past its last glyph, with no glyph or width change
            // after it, ends at that glyph, not at the `Tm`'s pen. A `Tm` set back into the run and a
            // word-gap lead in the next `TJ` keep the pen width (`ends_at_continuing_tm`). ~keep
            let width = buffer
                .ends_at_continuing_tm()
                .unwrap_or(buffer.accumulated_width);
            // A word drawn a second time on itself (faux bold) goes before the span is built. ~keep
            let redrawn = buffer.drop_redrawn_draws();

            // Use pre-computed values from buffer creation (avoids
            // matrix multiply + sqrt + HashMap lookup per flush) ~keep
            let effective_font_size = buffer.effective_font_size;
            let font_weight = buffer.font_weight;
            let is_italic_buf = buffer.is_italic;

            // Move owned strings out of buffer (avoids clone) ~keep
            let resource = self
                .cmsy_witnesses
                .is_some()
                .then(|| buffer.font_name.clone())
                .flatten();
            let font_name_buf = buffer
                .font_name
                .take()
                .unwrap_or_else(|| "Unknown".to_string());

            // RTL visual-order detection for the Tj-span
            // path, via the shared `apply_rtl_verdict` decision point
            // (also used by `flush_tj_buffer`) —
            // geometric detector when `char_widths` give us per-char x,
            // falling back to the coarse `accumulated_width > 0`
            // heuristic only when ambiguous. ~keep
            let ligature_glyph = buffer.is_lone_ligature();
            let mut text = std::mem::take(&mut buffer.unicode);
            let mut inferred_space_offsets = std::mem::take(&mut buffer.inferred_space_offsets);
            if text.len() > 1 {
                let has_rtl = text
                    .chars()
                    .any(|c| crate::text::rtl_detector::is_rtl_text(c as u32));
                if has_rtl {
                    // char_widths contains text-space relative widths;
                    // reconstruct absolute user-space x by accumulating,
                    // scaling by user_h_scale and offsetting by user_pos_x. ~keep
                    let chars: Vec<char> = text.chars().collect();
                    let verdict = if chars.len() == buffer.char_widths.len()
                        && !buffer.char_widths.is_empty()
                    {
                        let mut chars_with_x: Vec<(char, f32)> = Vec::with_capacity(chars.len());
                        let mut cursor_text_space = 0.0_f32;
                        for (i, c) in chars.iter().enumerate() {
                            let user_x =
                                buffer.user_pos_x + cursor_text_space * buffer.user_h_scale;
                            chars_with_x.push((*c, user_x));
                            cursor_text_space += buffer.char_widths[i];
                        }
                        crate::text::bidi::detect_visual_order_run(&chars_with_x)
                    } else {
                        crate::text::bidi::RunOrder::Ambiguous
                    };
                    let stream_text = text.clone();
                    text = crate::text::bidi::apply_rtl_verdict(
                        &text,
                        verdict,
                        buffer.accumulated_width > 0.0,
                        matches!(buffer.render_mode, 3 | 7),
                    );
                    // The widths are in stream order; once the text is reversed
                    // they no longer describe its characters, and an empty
                    // list is the shape every consumer already tolerates. ~keep
                    if text != stream_text {
                        buffer.char_widths.clear();
                        buffer.glyph_widths.clear();
                        inferred_space_offsets.clear();
                    }
                }
            }

            let style = self
                .read_styles
                .then(|| buffer.text_styles(&text, TjBuffer::styles_fit(redrawn, &text)))
                .flatten();
            if buffer.word_space > 0.0 {
                self.word_spaced_spans.insert(self.span_sequence_counter);
            }
            if let Some(stretch) = buffer.stretch() {
                self.stretched_spans
                    .insert(self.span_sequence_counter, stretch);
            }
            let offset = buffer.offset_after_last_glyph();
            let (offset_in_box, offset_in_widths) = (
                offset * buffer.user_h_scale,
                offset * buffer.advance_scale(),
            );
            let advance_scale = buffer.advance_scale();
            let mut char_widths = std::mem::take(&mut buffer.char_widths);
            let mut glyph_widths = std::mem::take(&mut buffer.glyph_widths);
            for width in char_widths.iter_mut().chain(glyph_widths.iter_mut()) {
                *width *= advance_scale;
            }
            let mut span = TextSpan {
                provenance: None,
                text,
                bbox: buffer.span_bbox(width, effective_font_size),
                font_name: font_name_buf.into(),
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
                is_italic: is_italic_buf,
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

            tracing::trace!(target: LOG_TARGET,
                "FLUSH_TJ_SPAN_BUFFER creating span: text='{}', offset_semantic={} (space-only spans marked as offset_semantic)",
                if span.text.chars().all(|c| c.is_whitespace()) {
                    "<space-only>"
                } else {
                    crate::utils::safe_prefix(&span.text, 20)
                },
                span.offset_semantic
            );

            self.trim_offset_after_last_glyph(&mut span, offset_in_box, offset_in_widths);
            if let Some(font) = &buffer.cached_font {
                span.set_terminal_digit_base_font(&font.base_font);
            }
            let source = buffer.form_glyph_source.filter(|source| {
                redrawn == 0
                    && !span.ligature_glyph
                    && span.inferred_space_offsets.is_empty()
                    && span.text.is_ascii()
                    && span.text.len() == source.len
                    && span.char_widths.len() == source.len
            });
            self.push_span(
                span,
                buffer.render_mode,
                buffer.invisible,
                &buffer.rendering,
                source,
            );
        }
        Ok(())
    }

    pub(super) fn show_text(&mut self, text: &[u8], repair_zero_widths: bool) -> Result<()> {
        let drop_regions = if super::paints_invisible_text(self.state_stack.current()) {
            self.char_drop_regions()
        } else {
            None
        };
        let state = self.state_stack.current();
        let font_size = state.font_size;
        let horizontal_scaling = state.horizontal_scaling;
        let char_space = state.char_space;
        let word_space = state.word_space;
        let fill_color_rgb = state.fill_color_rgb;
        let ctm = state.ctm;
        let wmode = state.text_wmode;

        let font = self.cached_current_font.as_deref();
        let unmapped_type3 = self.cached_current_font.as_ref().is_some_and(|font| {
            font.subtype == "Type3"
                && self.font_provenance_cache.resolve(font)
                    == crate::fonts::MappingProvenance::Fallback
        });

        let simple_widths = font.filter(|font| font.subtype != "Type0").map(|font| {
            Self::simple_widths(
                self.cached_extraction_widths.as_deref(),
                font,
                repair_zero_widths,
            )
        });

        for (char_code, nbytes) in shown_codes(text, font) {
            // Get current text matrix (may be updated by previous characters in this string) ~keep
            let state = self.state_stack.current();
            let text_matrix = state.text_matrix;

            let glyph = GlyphText::decode(font, char_code, unmapped_type3);

            let text_pos = text_matrix.transform_point(0.0, 0.0);
            let pos = ctm.transform_point(text_pos.x, text_pos.y);

            let across_scale = Matrix::text_scales(&text_matrix, &ctm).1;
            let effective_font_size = font_size * across_scale;
            // A character advances along the baseline: the length of the image of the x unit vector
            // under `Tm × CTM` (ISO 32000-1 §9.4.4). A horizontal shear leaves it at `|a|`. ~keep
            let advance_scale = text_matrix.multiply(&ctm).advance_scale();

            let glyph_width_font_units = if let Some(widths) = simple_widths.as_ref() {
                widths[char_code as usize]
            } else if let Some(font) = font {
                // GH #1631: `simple_widths` is `None` here only because this
                // font is Type0 (the `None`-font case is handled by the
                // `else` arm below), so `char_code` is a raw content-stream
                // code that must be translated to a CID before the /W
                // lookup. ~keep
                font.get_glyph_width(font.code_to_cid_if_type0(char_code))
            } else {
                500.0
            };

            // font_matrix_a converts glyph-space widths to text-space units.
            // Standard fonts (Type1/TrueType): font_matrix_a = 0.001.
            // Type3 with identity FontMatrix: font_matrix_a = 1.0 (no /1000 division).
            // Assumes FontMatrix[1] = 0 (no glyph-axis rotation), which holds for all
            // standard fonts and virtually all Type3 fonts encountered in practice. ~keep
            let font_matrix_a = font.map(|f| f.font_matrix_a).unwrap_or(0.001);
            let fs_factor = font_size * font_matrix_a;
            let hs_factor = horizontal_scaling / 100.0;
            let glyph_width_user_space = glyph_width_font_units * fs_factor * hs_factor;

            // Advance along the active writing axis per ISO 32000-1 §9.4.4:
            //   horizontal: tx = (w0 * Tfs + Tc + Tw) * Th
            //   vertical:   ty = w1y * Tfs + Tc + Tw    (NO Th — Tz is a
            //               glyph-stretching factor on the X axis only;
            //               see §9.3.4).
            // Word spacing applies only to the SINGLE-BYTE code 32
            // (ISO 32000-1 §9.3.3), never to a multi-byte code whose value
            // happens to be 32. ~keep
            let ws_applies = char_code == 32 && nbytes == 1;
            let mut tx = if wmode == 0 {
                glyph_width_user_space
                    + char_space * hs_factor
                    + if ws_applies {
                        word_space * hs_factor
                    } else {
                        0.0
                    }
            } else {
                // GH #1631: translate to a CID before the /W2 lookup. ~keep
                let w1y = font
                    .map(|f| {
                        f.get_vertical_metrics(f.code_to_cid_if_type0(char_code))
                            .w1y
                    })
                    .unwrap_or(crate::fonts::VerticalMetrics::SPEC_DEFAULT.w1y);
                w1y * fs_factor + char_space + if ws_applies { word_space } else { 0.0 }
            };

            let glyph_width_device_space = glyph_width_user_space * advance_scale;
            let tx_device_space = tx * advance_scale;
            let height_device_space = effective_font_size;
            // Quiet unused-mut warning when wmode != 0 and tx is read-only after this point. ~keep
            let _ = &mut tx;

            let (font_weight, is_italic_char) = if let Some(font) = font {
                (
                    if font.is_bold() {
                        FontWeight::Bold
                    } else {
                        FontWeight::Normal
                    },
                    font.is_italic(),
                )
            } else {
                (FontWeight::Normal, false)
            };

            let (r, g, b) = fill_color_rgb;
            let color = Color::new(r, g, b);

            let final_matrix = text_matrix.multiply(&ctm);
            let rotation_degrees = final_matrix.b.atan2(final_matrix.a).to_degrees();

            let char_count = glyph.chars.len();
            let char_width_device = if char_count > 0 {
                glyph_width_device_space / char_count as f32
            } else {
                glyph_width_device_space
            };
            let char_width_user = if char_count > 0 {
                glyph_width_user_space / char_count as f32
            } else {
                glyph_width_user_space
            };
            // Spread the total advance evenly across the ligature's output chars.
            // Tc applies once per character *code*, not per output glyph, so this
            // approximation slightly over-distributes Tc for multi-char ligatures —
            // the same trade-off advance_width already makes for glyph_width_device. ~keep
            let rendered_advance_per_char = if char_count > 0 {
                tx_device_space / char_count as f32
            } else {
                tx_device_space
            };

            let mut dropped_roomless = false;
            for (char_index, unicode_char) in glyph.chars.iter().copied().enumerate() {
                let should_skip = unicode_char == '\0'
                    || (unicode_char.is_control()
                        && unicode_char != '\t'
                        && unicode_char != '\n'
                        && unicode_char != '\r');

                let x_offset_device = char_index as f32 * char_width_device;
                let char_origin_x = pos.x + x_offset_device;
                let char_origin_y = pos.y;
                // A space that starts inside the glyph before it takes no room, so the gap test decides. The
                // baseline tolerance of a tenth of the font size is chosen, as the overlap share is. ~keep
                let roomless_space = unicode_char == ' '
                    && self.after_ligature
                    && rotation_degrees.abs() < 1.0
                    && self.chars.last().is_some_and(|prev| {
                        prev.rotation_degrees.abs() < 1.0
                            && (prev.origin_y - char_origin_y).abs() < effective_font_size * 0.1
                            && prev.origin_x + prev.advance_width - char_origin_x
                                >= char_width_device * ROOMLESS_SPACE_OVERLAP
                    });

                dropped_roomless |= roomless_space;
                if !should_skip && !roomless_space {
                    let x_offset_user = char_index as f32 * char_width_user;

                    let text_char = TextChar {
                        char: unicode_char,
                        bbox: Rect::new(
                            char_origin_x,
                            char_origin_y,
                            char_width_device,
                            height_device_space,
                        ),
                        font_name: self.glyph_font_name.clone(),
                        font_size: effective_font_size,
                        font_weight,
                        color,
                        mcid: self.current_mcid,
                        is_italic: is_italic_char,
                        is_monospace: false,
                        origin_x: char_origin_x,
                        origin_y: char_origin_y,
                        rotation_degrees,
                        advance_width: char_width_device,
                        rendered_advance: rendered_advance_per_char,
                        ascent: font.map(|f| f.ascent).unwrap_or(0.95) * effective_font_size,
                        descent: font.map(|f| f.descent).unwrap_or(-0.35) * effective_font_size,
                        matrix: Some([
                            final_matrix.a,
                            final_matrix.b,
                            final_matrix.c,
                            final_matrix.d,
                            final_matrix.e + x_offset_user,
                            final_matrix.f,
                        ]),
                    };

                    let unpainted_white = drop_regions.as_ref().is_some_and(|painted| {
                        !painted
                            .iter()
                            .any(|region| region.intersects(&text_char.bbox))
                    });
                    if let Some(hold) = self.emit_hold()
                        && !unpainted_white
                    {
                        if let Some(font) = font
                            && font.subtype == "Type1"
                            && let Ok(code) = u8::try_from(char_code)
                            && let Some(data) = font.embedded_font_data.as_deref()
                            && let Some(
                                name
                                @ ("radicalbig" | "radicalbigg" | "radicalBig" | "radicalBigg"),
                            ) = crate::fonts::type1_encoding::explicit_glyph_name(data, code)
                        {
                            let mapping = match unicode_char {
                                '\u{221a}' => "radical",
                                '\u{fffd}' => "replacement",
                                '\u{fffe}' => "unresolved",
                                _ => "other",
                            };
                            eprintln!(
                                "radical_slot name={name} code={code} mapping={mapping} x={char_origin_x:.3} y={char_origin_y:.3}"
                            );
                        }
                        super::marked_content::push_held(
                            &mut self.chars,
                            &mut self.char_holds,
                            text_char,
                            hold,
                        );
                    }
                }
            }

            if !dropped_roomless {
                self.after_ligature = char_count > 1;
            }

            // Update text matrix per ISO 32000-1:2008 §9.4.4. The axis swap
            // (x for WMode 0, y for WMode 1) is encapsulated in
            // advance_text_matrix so this site does not branch. ~keep
            self.state_stack.current_mut().advance_text_matrix(tx);
        }

        Ok(())
    }
}

/// The most chars one glyph contributes to the extracted text.
const MAX_GLYPH_CHARS: usize = 8;

/// The decoded text of one glyph, held inline so the glyph path allocates nothing per glyph.
struct GlyphText {
    chars: SmallVec<char, MAX_GLYPH_CHARS>,
}

impl GlyphText {
    /// A longer decode comes from a malformed font and keeps only its first char. ~keep
    fn from_str(text: &str) -> Self {
        let mut chars = SmallVec::new();
        for ch in text.chars() {
            if chars.len() == MAX_GLYPH_CHARS {
                chars.clear();
                chars.push(text.chars().next().unwrap_or('?'));
                break;
            }
            chars.push(ch);
        }
        Self { chars }
    }

    fn decode(font: Option<&FontInfo>, char_code: u32, unmapped_type3: bool) -> Self {
        match font {
            Some(font) => font.with_char_to_unicode(char_code, |mapped| match mapped {
                Some(text) => Self::from_str(text),
                None => with_fallback_extraction_char_to_unicode(
                    unmapped_type3,
                    char_code,
                    Self::from_str,
                ),
            }),
            None if char_code < 256 && (char_code as u8).is_ascii() => {
                Self::from_str(char::from(char_code as u8).encode_utf8(&mut [0u8; 4]))
            }
            None => Self::from_str("?"),
        }
    }
}

/// Whether a glyph whose code the font maps to `letters` puts ink on the page: it maps to a letter
/// that is not whitespace, or to nothing, which the decoder shows as a replacement character. ~keep
fn shows_ink(letters: Option<&str>) -> bool {
    letters.is_none_or(|letters| letters.chars().any(|c| !c.is_whitespace()))
}

fn count_letters(letters: Option<&str>) -> usize {
    letters.map_or(1, |s| s.chars().count().max(1))
}

/// How many letters a Type0 code yields, at least one. ~keep
fn letter_count_of(font: &FontInfo, code: u32) -> usize {
    font.with_char_to_unicode(code, count_letters)
}

/// The codes a shown string holds, segmented as `decode_text_to_unicode` segments them, so the
/// widths pushed per code stay aligned with the decoded letters. A UTF-8 CMap's 1-4 byte codes
/// are not `TextCharIter`'s fixed grouping. ~keep
pub(super) fn shown_codes<'a>(text: &'a [u8], font: Option<&FontInfo>) -> ShownCodes<'a> {
    match font {
        Some(font) if crate::fonts::unicode_decode::font_has_utf8_cmap(font) => ShownCodes::Utf8(
            crate::fonts::unicode_decode::char_codes_with_len(text, font).into_iter(),
        ),
        _ => ShownCodes::Fixed(TextCharIter::new(text, font)),
    }
}

pub(super) enum ShownCodes<'a> {
    Fixed(TextCharIter<'a>),
    Utf8(std::vec::IntoIter<(u32, usize)>),
}

impl Iterator for ShownCodes<'_> {
    type Item = (u32, usize);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Fixed(codes) => codes.next(),
            Self::Utf8(codes) => codes.next(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type0_code_that_maps_to_the_empty_string_counts_one_letter() {
        let font = super::super::tests::utf8_cmap_advance::type0_font_with_space_empty_and_letter();
        assert_eq!(letter_count_of(&font, 0x0002), 1);
        assert_eq!(letter_count_of(&font, 0x0003), 1);
        assert_eq!(count_letters(Some("")), 1);
        assert_eq!(count_letters(Some("ffi")), 3);
        assert_eq!(count_letters(None), 1);
    }

    #[test]
    fn only_a_non_whitespace_or_unmapped_glyph_shows_ink() {
        assert!(!shows_ink(Some(" ")));
        assert!(!shows_ink(Some("")));
        assert!(shows_ink(Some("A")));
        assert!(shows_ink(None));
    }
}
