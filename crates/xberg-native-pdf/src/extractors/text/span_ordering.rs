//! Span deduplication, column detection, and reading-order sorting.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;

impl<'doc> TextExtractor<'doc> {
    /// Repair a /ReversedChars scope made of individually positioned glyphs.
    /// The scope and the raw, increasing-x draw sequence are both required.
    /// Never reverse a whole page or infer table/column membership from text.
    pub(super) fn repair_reversed_glyph_runs(&mut self, start: usize, invisible_start: usize) {
        if start >= self.spans.len() {
            return;
        }
        // Preserve the scope identity through sorting, clipping and Form caching.
        // A repaired run retains the first glyph's sequence.
        let scope = self.spans[start..]
            .iter()
            .find(|span| !self.reversed_chars_sequences.contains_key(&span.sequence))
            .map(|span| span.sequence);
        if let Some(scope) = scope {
            for span in &self.spans[start..] {
                // Keep the innermost scope when marked content nests.
                self.reversed_chars_sequences.entry(span.sequence).or_insert(scope);
            }
        }
        // The visibility verdict needs the original per-glyph paint records.
        // On judged pages, repair only after the final clip/cover pass.
        if self.document.is_some_and(|doc| doc.judges_placed_visibility(false)) {
            return;
        }
        self.repair_reversed_glyph_runs_now(start, invisible_start);
    }

    /// Repair the surviving source glyphs after the placed-paint verdict.
    pub(super) fn repair_visible_reversed_glyph_runs(&mut self) {
        if !self.document.is_some_and(|doc| doc.judges_placed_visibility(false)) {
            return;
        }
        if self.reversed_chars_sequences.is_empty() {
            return;
        }
        let mut spans = std::mem::take(&mut self.spans).into_iter().peekable();
        let holds = std::mem::take(&mut self.span_holds);
        let has_holds = !holds.is_empty();
        let mut holds = holds.into_iter();
        while let Some(first) = spans.next() {
            let scope = self.reversed_chars_sequences.get(&first.sequence).copied();
            let start = self.spans.len();
            self.spans.push(first);
            if has_holds {
                self.span_holds.push(holds.next().unwrap_or(0));
            }
            while spans
                .peek()
                .is_some_and(|span| self.reversed_chars_sequences.get(&span.sequence).copied() == scope)
            {
                self.spans.push(spans.next().expect("peeked span"));
                if has_holds {
                    self.span_holds.push(holds.next().unwrap_or(0));
                }
            }
            if scope.is_some() {
                self.repair_reversed_glyph_runs_now(start, 0);
            }
        }
    }

    fn repair_reversed_glyph_runs_now(&mut self, start: usize, invisible_start: usize) {
        use crate::text::rtl_detector::{is_rtl_diacritic, is_rtl_text};
        if start >= self.spans.len() {
            return;
        }
        let had_holds = !self.span_holds.is_empty();
        if had_holds {
            // Cached form replay can append spans without recording zero holds.
            self.span_holds.resize(self.spans.len(), 0);
        }
        let spans = self.spans.split_off(start);
        let holds = if had_holds {
            self.span_holds.split_off(start)
        } else {
            vec![0; spans.len()]
        };
        // Visibility is decided per original sequence after marked scopes close.
        let invisible_sequences: std::collections::HashSet<_> = self.invisible_spans[invisible_start..]
            .iter()
            .map(|&(sequence, _)| sequence)
            .collect();
        let single_glyph = |s: &TextSpan| {
            if invisible_sequences.contains(&s.sequence) {
                return false;
            }
            let mut chars = s.text.chars();
            let Some(c) = chars.next() else { return false };
            chars.next().is_none()
                && (is_rtl_text(c as u32) || c.is_ascii_digit() || c.is_whitespace() || c.is_ascii_punctuation())
                // Presentation forms have their own normalization and reversal path.
                && !((0xfb50..=0xfdff).contains(&(c as u32)) || (0xfe70..=0xfeff).contains(&(c as u32)))
                && s.wmode == 0
                && s.rotation_degrees == 0.0
        };
        let mut i = 0;
        while i < spans.len() {
            let mut end = i + 1;
            if single_glyph(&spans[i]) {
                while end < spans.len() && single_glyph(&spans[end]) {
                    let a = &spans[end - 1];
                    let b = &spans[end];
                    let fs = a.font_size.max(b.font_size).max(1.0);
                    let gap = b.bbox.x - (a.bbox.x + a.bbox.width);
                    if holds[end] != holds[i]
                        || a.mcid != b.mcid
                        || a.mcid_scope != b.mcid_scope
                        || a.artifact_type != b.artifact_type
                        || a.font_name != b.font_name
                        || (a.font_size - b.font_size).abs() > 0.01
                        || (a.bbox.y - b.bbox.y).abs() > fs * 0.2
                        || b.bbox.x <= a.bbox.x + 0.01
                        || gap
                            > self
                                .merging_config
                                .column_boundary_threshold_pt
                                .max(a.font_size.max(b.font_size) * 0.5)
                        || gap < -fs * 0.5
                    {
                        break;
                    }
                    end += 1;
                }
            }
            let run = &spans[i..end];
            let chars: Vec<char> = run.iter().flat_map(|s| s.text.chars()).collect();
            let rtl_count = chars
                .iter()
                .filter(|&&c| is_rtl_text(c as u32) && !is_rtl_diacritic(c as u32))
                .count();
            if run.len() >= 4 && rtl_count >= 4 {
                // Move each base with its trailing marks while preserving numeric runs.
                let groups: Vec<_> = (0..chars.len())
                    .filter(|&j| {
                        let code = chars[j] as u32;
                        j == 0 || !(is_rtl_diacritic(code) || (0x0591..=0x05af).contains(&code))
                    })
                    .collect();
                let heads: Vec<_> = groups.iter().map(|&j| chars[j]).collect();
                let order: Vec<_> = crate::text::bidi::reverse_marked_rtl_indices(&heads)
                    .into_iter()
                    .flat_map(|j| groups[j]..groups.get(j + 1).copied().unwrap_or(chars.len()))
                    .collect();
                let mut merged = run[0].clone();
                let right = run
                    .iter()
                    .map(|s| {
                        let glyph_width = s.glyph_widths().and_then(|widths| widths.first().copied());
                        s.bbox.x + glyph_width.unwrap_or(s.bbox.width).max(s.bbox.width)
                    })
                    .fold(f32::MIN, f32::max);
                let lower = run.iter().map(|s| s.bbox.y).fold(f32::INFINITY, f32::min);
                let upper = run.iter().map(|s| s.bbox.y + s.bbox.height).fold(f32::MIN, f32::max);
                merged.bbox.width = right - merged.bbox.x;
                merged.bbox.y = lower;
                merged.bbox.height = upper - lower;
                merged.text = order.iter().map(|&j| chars[j]).collect();
                merged.char_x_offsets = order.iter().map(|&j| run[j].bbox.x).collect();
                merged.char_widths = order.iter().map(|&j| run[j].bbox.width).collect();
                merged.inferred_space_offsets.clear();
                let glyph_widths = order
                    .iter()
                    .map(|&j| {
                        run[j]
                            .glyph_widths()
                            .and_then(|widths| widths.first().copied())
                            .unwrap_or(run[j].bbox.width)
                    })
                    .collect();
                merged.set_ink_and_glyph_widths(None, glyph_widths);
                merged.rtl_draw_logical = true;
                merged.ligature_glyph = false;
                let mut style: Option<crate::layout::TextStyles> = None;
                for (pos, &j) in order.iter().enumerate() {
                    let Some(next) = run[j].style.as_ref().and_then(|s| s.slice(0, 1)) else {
                        style = None;
                        break;
                    };
                    if let Some(current) = style.as_mut() {
                        if !current.append(pos, pos, 1, &next) {
                            style = None;
                            break;
                        }
                    } else {
                        style = Some(next);
                    }
                }
                merged.style = style;
                self.spans.push(merged);
                if had_holds {
                    self.span_holds.push(holds[i]);
                }
            } else {
                self.spans.extend_from_slice(run);
                if had_holds {
                    self.span_holds.extend_from_slice(&holds[i..end]);
                }
            }
            i = end;
        }
    }

    pub(super) fn sort_spans_preserving_script_geometry(&mut self) {
        // Use dense indices during sorting, then restore source sequence gaps
        // and raw baselines before deduplication or merging (GH#2275). ~keep
        let original_geometry = self.preserve_script_baselines.then(|| {
            self.spans
                .iter_mut()
                .enumerate()
                .map(|(index, span)| {
                    let original = (span.sequence, span.bbox.y);
                    span.sequence = index;
                    original
                })
                .collect::<Vec<_>>()
        });
        self.snap_superscript_baselines();
        self.sort_spans_by_reading_order();
        if let Some(original_geometry) = original_geometry {
            for span in &mut self.spans {
                let (sequence, baseline) = original_geometry[span.sequence];
                span.sequence = sequence;
                span.bbox.y = baseline;
            }
        }
    }

    /// Deduplicate overlapping characters on the same line.
    ///
    /// Some PDFs render text multiple times at slightly different X positions
    /// (e.g., for bold effect or shadowing). This causes garbled text output when
    /// all renders are extracted. We keep only one character when multiple chars
    /// at nearly the same position exist.
    ///
    /// Heuristic: If two consecutive characters on the same line (Y rounded to
    /// integer) overlap by a fraction of their own advance width, keep only the
    /// first one.
    ///
    /// The threshold is expressed as a fraction of the glyph's `advance_width`
    /// (see [`Self::DEDUP_OVERLAP_RATIO`]) rather than an absolute point
    /// value. Real rendering duplicates (stroke+fill, bold shadow,
    /// outline+fill) sit at nearly identical positions — well under 30 % of
    /// one advance apart. Legitimate adjacent doublets of narrow glyphs
    /// (`ll`, `rr`, `II`, `ii` at small font sizes) are separated by one
    /// full advance; an absolute threshold of e.g. 2 pt would wrongly
    /// collapse them on fonts where a narrow glyph's advance drops below
    /// ~2 pt (e.g. Helvetica at ≤ 9 pt).
    ///
    /// Capped at [`Self::DEDUP_OVERLAP_CAP_PT`] to preserve the existing
    /// behaviour for pathologically oversized advance values, and falls
    /// back to `bbox.width` when `advance_width` is missing from the font
    /// dictionary.
    pub(super) fn deduplicate_overlapping_chars(&mut self) {
        if self.chars.is_empty() {
            return;
        }

        let before = self.chars.len();
        let mut prev_y_rounded: Option<i32> = None;
        let mut prev_x: Option<f32> = None;
        let mut prev_char: Option<char> = None;

        // Retained in place: the predicate only looks back at the previously
        // KEPT glyph, which `retain`'s in-order visit preserves. Building a
        // second Vec instead deep-cloned every glyph — and `TextChar` owns a
        // `font_name` String, so that was one malloc per glyph, per page. ~keep
        self.chars.retain(|ch| {
            let y_rounded = ch.bbox.y.round() as i32;
            let x = ch.bbox.x;

            let should_skip =
                if let (Some(prev_y), Some(prev_x_val), Some(prev_ch)) = (prev_y_rounded, prev_x, prev_char) {
                    let ref_width = if ch.advance_width > 0.0 {
                        ch.advance_width
                    } else if ch.bbox.width > 0.0 {
                        ch.bbox.width
                    } else {
                        Self::DEDUP_OVERLAP_CAP_PT
                    };
                    ch.char == prev_ch && y_rounded == prev_y && Self::overlaps_as_one_glyph(ref_width, x - prev_x_val)
                } else {
                    false
                };

            if !should_skip {
                prev_y_rounded = Some(y_rounded);
                prev_x = Some(x);
                prev_char = Some(ch.char);
            } else {
                tracing::trace!(target: LOG_TARGET,
                    "Deduplicating overlapping char '{}' at X={:.1}, Y={:.1} (too close to previous)",
                    ch.char,
                    x,
                    ch.bbox.y
                );
            }
            !should_skip
        });

        tracing::debug!(target: LOG_TARGET,
            "Deduplicated {} overlapping characters ({} -> {} chars)",
            before - self.chars.len(),
            before,
            self.chars.len()
        );
    }

    /// Snap super/subscript glyph spans onto the baseline of an
    /// adjacent base span so downstream row-aware sorting keeps
    /// them inline.
    ///
    /// PDF §9.3.7 defines text rise (`Ts`) as a per-text-state
    /// vertical offset added to the rendering position; the
    /// resulting glyphs sit above (super) or below (sub) the
    /// surrounding baseline. The raw extracted bbox preserves
    /// that offset, so sorting by Y descending interprets a
    /// superscript line of affiliation markers (`1,2 ★ 3,4 …`)
    /// as a row that precedes the author names that they actually
    /// annotate. Snapping each candidate's Y to the matched base
    /// puts them back in the same Y-band.
    ///
    /// A span is a snap candidate when:
    /// - its font_size is < 85 % of a nearby larger-font span,
    /// - its Y is above that base by ≤ 50 % of the base's font_size
    ///   (or below it by the same — covers subscript too), and
    /// - its X falls between the base's right edge and one base
    ///   font_size beyond (the position a superscript would
    ///   appear when typeset directly after the base), and
    /// - the span is upright. The test reads y as the line and x as
    ///   the advance, which is false for a turned span: a mark on the
    ///   baseline of a label turned 45 degrees sits half its size above
    ///   and right of the glyph before it, so it would move onto that
    ///   glyph's page y. A turned span is read in its own frame
    ///   (`turned_runs`), not here. ~keep
    pub(super) fn snap_superscript_baselines(&mut self) {
        let snapshot: Vec<(f32, f32, f32, f32)> = self
            .spans
            .iter()
            .map(|s| (s.bbox.x, s.bbox.y, s.bbox.width, s.font_size))
            .collect();
        // When the snap is kept, the spans still carry their sequence, so a pen mark follows the span
        // to its snapped y. Under `preserve_script_baselines` the caller renumbers the spans and
        // restores the original geometry, which the marks were taken at. ~keep
        let moves_marks = !self.preserve_script_baselines;
        for (span, base_y) in self
            .spans
            .iter_mut()
            .zip(snapped_script_baselines(&snapshot, SnapReach::EXTRACTOR))
        {
            if let Some(base_y) = base_y.filter(|_| span.rotation_degrees == 0.0) {
                if moves_marks {
                    self.raw_script_baselines
                        .push((span.bbox.x, span.font_size, base_y, span.bbox.y));
                }
                let marked = moves_marks && self.pen_continuations.remove(&SpanKey::of(span));
                let ocr_layer = moves_marks && self.ocr_layer_spans.remove(&SpanKey::of(span));
                span.bbox.y = base_y;
                if marked {
                    self.pen_continuations.insert(SpanKey::of(span));
                }
                if ocr_layer {
                    self.ocr_layer_spans.insert(SpanKey::of(span));
                }
            }
        }
    }

    /// Sort extracted text spans by reading order (top-to-bottom, left-to-right).
    pub(super) fn sort_spans_by_reading_order(&mut self) {
        if self.spans.is_empty() {
            return;
        }

        // Vertical-mode (tategaki) routing. Each span carries the writing
        // mode it was emitted under (`wmode == 1` for vertical text). When
        // the page is *predominantly* vertical we apply column-aware
        // top-to-bottom + right-to-left ordering. When the page is
        // predominantly horizontal we fall through to the existing
        // horizontal sort; the rare mixed-mode case stays governed by the
        // dominant mode here. Per-span wmode is preserved on every span
        // either way, so downstream consumers (export, search) can still
        // distinguish them. ~keep
        let vertical_count = self.spans.iter().filter(|s| s.wmode == 1).count();
        let total = self.spans.len();
        if total > 0 && vertical_count * 2 >= total {
            tracing::debug!(target: LOG_TARGET,
                "Reading order: {}/{} spans are vertical — using tategaki sort",
                vertical_count,
                total
            );
            self.sort_spans_vertical_tategaki();
            return;
        }

        let columns = self.detect_span_columns();

        tracing::debug!(target: LOG_TARGET,
            "Column detection: found {} columns from {} spans",
            columns.len(),
            self.spans.len()
        );
        for (i, (left, right)) in columns.iter().enumerate() {
            tracing::trace!(target: LOG_TARGET,
                "  Column {}: X range [{:.1}, {:.1}] (width: {:.1})",
                i,
                left,
                right,
                right - left
            );
        }

        if columns.len() <= 1 {
            tracing::debug!(target: LOG_TARGET, "Using simple Y-then-X sorting (single column)");
            self.simple_sort_spans();
        } else {
            tracing::debug!(target: LOG_TARGET, "Using column-aware sorting ({} columns)", columns.len());
            self.sort_spans_by_columns(&columns);
        }
        self.place_spacing_accents_before_overlapped_runs();
    }

    /// A spacing accent drawn over the letter after it can start a hair right of the letter's
    /// origin (see #4977). The X order would then put the letter first, splitting the accent from
    /// the run it belongs to. When the accent was drawn before the letter it overlaps, move it
    /// back before that letter. ~keep
    fn place_spacing_accents_before_overlapped_runs(&mut self) {
        for index in 1..self.spans.len() {
            let mut at = index;
            while at > 0
                && Self::spacing_accent_belongs_before(
                    (at >= 2).then(|| &self.spans[at - 2]),
                    &self.spans[at - 1],
                    &self.spans[at],
                )
            {
                self.spans.swap(at - 1, at);
                at -= 1;
            }
        }
    }

    fn spacing_accent_belongs_before(
        previous_before: Option<&TextSpan>,
        previous: &TextSpan,
        accent: &TextSpan,
    ) -> bool {
        let mut glyphs = accent.text.chars();
        let single_accent = glyphs
            .next()
            .is_some_and(|glyph| crate::text::spacing_accents::spacing_accent_combining_mark(glyph).is_some())
            && glyphs.next().is_none();
        if !single_accent || accent.sequence >= previous.sequence {
            return false;
        }
        let font_size = accent.font_size.max(previous.font_size).max(1.0);
        let starts_a_word = previous_before.is_some_and(|before| {
            (before.bbox.y - previous.bbox.y).abs() < font_size * 0.5
                && previous.bbox.x - (before.bbox.x + before.bbox.width) > font_size * 0.15
        });
        if starts_a_word {
            return false;
        }
        let same_line = (accent.bbox.y - previous.bbox.y).abs() < font_size * 0.5;
        let overlaps_previous = accent.bbox.x > previous.bbox.x
            && accent.bbox.x < previous.bbox.x + previous.bbox.width
            && previous.text.chars().next().is_some_and(char::is_alphabetic);
        same_line && overlaps_previous
    }

    /// Sort spans in vertical writing (tategaki) order: right-to-left
    /// across columns, top-to-bottom within each column. See
    /// `crate::utils::sort_vertical_tategaki` for the column-clustering
    /// algorithm and the total-order rationale.
    fn sort_spans_vertical_tategaki(&mut self) {
        self.spans = crate::utils::sort_vertical_tategaki(std::mem::take(&mut self.spans), |s| &s.bbox);
    }

    /// Simple Y-then-X sorting for single-column layouts.
    fn simple_sort_spans(&mut self) {
        crate::layout::column_tail::sort_by_row_key_reading_order(
            &mut self.spans,
            |span| span.reading_order_y().round() as i32,
            |span| span.reading_order_y(),
            |span| span.bbox.x,
            |span| span.wmode != 0,
            |span| !span.text.trim().is_empty(),
        );
    }

    /// Detect columns by analyzing X-coordinate distribution.
    ///
    /// Returns column boundaries as (left_x, right_x) pairs, sorted left-to-right.
    pub(super) fn detect_span_columns(&self) -> Vec<(f32, f32)> {
        if self.spans.is_empty() {
            return vec![];
        }

        let min_x = self.spans.iter().map(|s| s.bbox.x).fold(f32::INFINITY, f32::min);
        let max_x = self
            .spans
            .iter()
            .map(|s| s.bbox.x + s.bbox.width)
            .fold(f32::NEG_INFINITY, f32::max);

        let page_width = max_x - min_x;

        let bins = 100;
        let bin_width = page_width / bins as f32;
        let mut histogram = vec![0; bins];

        for span in &self.spans {
            let start_bin = ((span.bbox.x - min_x) / bin_width) as usize;
            let end_bin = ((span.bbox.x + span.bbox.width - min_x) / bin_width) as usize;

            for bucket in histogram.iter_mut().take(end_bin.min(bins - 1) + 1).skip(start_bin) {
                *bucket += 1;
            }
        }

        let avg_density: f32 = histogram.iter().sum::<i32>() as f32 / bins as f32;
        let gap_threshold = (avg_density * 0.2).max(1.0); // 20% of average or at least 1 ~keep

        let mut gaps = vec![];
        let mut in_gap = false;
        let mut gap_start = 0;

        for (i, &count) in histogram.iter().enumerate() {
            if count as f32 <= gap_threshold {
                if !in_gap {
                    gap_start = i;
                    in_gap = true;
                }
            } else if in_gap {
                // End of gap - record if significant
                // Use 2% of page width OR absolute 15pt minimum (catches narrow column gutters)
                // ~keep
                let gap_width = (i - gap_start) as f32 * bin_width;
                if gap_width > (page_width * 0.02).max(15.0) {
                    let gap_x = min_x + gap_start as f32 * bin_width;
                    gaps.push(gap_x);
                }
                in_gap = false;
            }
        }

        if gaps.is_empty() {
            return vec![(min_x, max_x)];
        }

        let mut columns = vec![];
        let mut left = min_x;

        for gap_x in gaps {
            columns.push((left, gap_x));
            left = gap_x;
        }
        columns.push((left, max_x));

        tracing::debug!(target: LOG_TARGET, "Detected {} columns: {:?}", columns.len(), columns);

        columns
    }

    /// Sort spans by column-aware reading order.
    ///
    /// Process columns left-to-right, and within each column, top-to-bottom.
    pub(super) fn sort_spans_by_columns(&mut self, columns: &[(f32, f32)]) {
        let mut column_spans: Vec<Vec<TextSpan>> = vec![vec![]; columns.len()];

        for span in self.spans.drain(..) {
            let span_center_x = span.bbox.x + span.bbox.width / 2.0;

            let col_idx = columns
                .iter()
                .position(|&(left, right)| span_center_x >= left && span_center_x <= right)
                .unwrap_or(0);

            column_spans[col_idx].push(span);
        }

        for col_spans in &mut column_spans {
            crate::layout::column_tail::sort_by_row_key_reading_order(
                col_spans,
                |span| span.reading_order_y().round() as i32,
                |span| span.reading_order_y(),
                |span| span.bbox.x,
                |span| span.wmode != 0,
                |span| !span.text.trim().is_empty(),
            );
        }

        for col_spans in column_spans {
            self.spans.extend(col_spans);
        }
    }

    /// Deduplicate overlapping text spans on the same line.
    ///
    /// Uses hybrid geometric + content-based deduplication:
    /// - Geometric check (same Y, X within a fraction of the span's per-glyph
    ///   advance) — catches identical positions
    /// - Content check (same text, same line Y, different X) — catches
    ///   duplicates across columns
    ///
    /// The geometric threshold is expressed as a fraction of the span's
    /// per-glyph width (bbox.width / char_count), capped by
    /// [`Self::DEDUP_OVERLAP_CAP_PT`] and scaled by
    /// [`Self::DEDUP_OVERLAP_RATIO`]. An absolute threshold would wrongly
    /// collapse legitimate single-glyph spans of adjacent narrow glyphs
    /// (`ll`, `rr`, `II`, `ii` at small font sizes) in PDFs that emit text
    /// glyph-by-glyph with kerning.
    ///
    /// Geometric check — require BOTH position AND text to match. Split out
    /// of `deduplicate_overlapping_spans` unchanged, for file size. ~keep
    fn is_geometric_duplicate_span(span: &TextSpan, previous: Option<&TextSpan>) -> bool {
        let Some(previous) = previous else {
            return false;
        };
        let char_count = span.text.chars().count().max(1) as f32;
        let per_glyph_width = (span.bbox.width / char_count).max(0.1);
        let threshold = (per_glyph_width * Self::DEDUP_OVERLAP_RATIO).min(Self::DEDUP_OVERLAP_CAP_PT);
        span.bbox.y.round() == previous.bbox.y.round()
            && (span.bbox.y - previous.bbox.y).abs() < Self::same_line_reach(span, span.bbox.height)
            && (span.bbox.x - previous.bbox.x).abs() < threshold
            && span.text == previous.text
            && Self::same_direction(span.rotation_degrees, previous.rotation_degrees)
    }

    /// How far apart two copies of one run may lie across their line: within half
    /// the run's size, so lines of small text set closer than 2 pt stay apart. ~keep
    pub(crate) fn same_line_reach(span: &TextSpan, cross_extent: f32) -> f32 {
        let size = span.font_size.abs().max(cross_extent.abs()).max(0.1);
        (0.5 * size).min(2.0)
    }

    /// Runs drawn from one origin in different directions are different text. ~keep
    pub(crate) fn same_direction(a: f32, b: f32) -> bool {
        let difference = (a - b).rem_euclid(360.0);
        !(1.0..=359.0).contains(&difference)
    }

    /// Content-based deduplication — require positions to OVERLAP. Split out
    /// of `deduplicate_overlapping_spans`. Short runs are included so a fake-bold
    /// overprint is deduplicated, on the per-glyph advance bar PHASE 1 uses, so
    /// repeated letters a full advance apart are not confused with one. ~keep
    fn is_content_duplicate_span(span: &TextSpan, seen_content: &AHashMap<String, Vec<(f32, f32, f32)>>) -> bool {
        // A quarter-turned run advances along the page's Y axis, so the overlap
        // bar applies to Y and the line tolerance to X. ~keep
        let vertical = (span.rotation_degrees.rem_euclid(180.0) - 90.0).abs() < 45.0;
        let advance_extent = if vertical { span.bbox.height } else { span.bbox.width };
        let per_glyph_width = (advance_extent / span.text.chars().count().max(1) as f32).max(0.1);
        let x_bar = if span.text.len() >= 5 {
            5.0
        } else {
            (per_glyph_width * Self::DEDUP_OVERLAP_RATIO).min(Self::DEDUP_OVERLAP_CAP_PT)
        };
        let line_reach = Self::same_line_reach(span, if vertical { span.bbox.width } else { span.bbox.height });
        seen_content.get(&span.text).is_some_and(|seen| {
            seen.iter().any(|(prev_x_val, prev_y_val, prev_rotation)| {
                let (along, cross) = if vertical {
                    ((span.bbox.y - prev_y_val).abs(), (span.bbox.x - prev_x_val).abs())
                } else {
                    ((span.bbox.x - prev_x_val).abs(), (span.bbox.y - prev_y_val).abs())
                };
                cross < line_reach && along < x_bar && Self::same_direction(span.rotation_degrees, *prev_rotation)
            })
        })
    }

    /// In a read that judges placed text: the page's own spans, before the doubles go.
    pub(super) fn own_spans_of_judged_read(&self) -> Option<Vec<TextSpan>> {
        let placed = self.placed_paint.placed.as_ref()?;
        Some(
            self.spans
                .iter()
                .filter(|span| !placed.contains(&span.sequence))
                .cloned()
                .collect(),
        )
    }

    /// In a read that judges placed text, after the doubles went: keep the placed spans only. A placed
    /// span that took the place of a span of the page is a second drawing of it and goes too. `own` is
    /// what [`Self::own_spans_of_judged_read`] gave.
    pub(super) fn keep_added_placed_spans(&mut self, own: Option<Vec<TextSpan>>) {
        let (Some(own), Some(placed)) = (own, self.placed_paint.placed.clone()) else {
            return;
        };
        let kept: std::collections::HashSet<usize> = self.spans.iter().map(|span| span.sequence).collect();
        let mut lost_at: AHashMap<String, Vec<(f32, f32, f32)>> = AHashMap::new();
        let mut lost = Vec::new();
        for span in own.into_iter().filter(|span| !kept.contains(&span.sequence)) {
            lost_at
                .entry(span.text.clone())
                .or_default()
                .push((span.bbox.x, span.bbox.y, span.rotation_degrees));
            lost.push(span);
        }
        self.spans.retain(|span| {
            placed.contains(&span.sequence)
                && !Self::is_content_duplicate_span(span, &lost_at)
                && !lost
                    .iter()
                    .any(|own| Self::is_geometric_duplicate_span(span, Some(own)))
        });
    }

    /// In a read that judges placed text, after the join: drop each added span that the joined text of
    /// the page holds at the same place, by the test for a repeated run. `own` is the page's own spans in
    /// reading order, before the doubles went.
    pub(super) fn drop_second_drawings(&mut self, own: Vec<TextSpan>) {
        let added = std::mem::replace(&mut self.spans, own);
        self.deduplicate_overlapping_spans();
        self.merge_adjacent_spans();
        let joined = span_gaps::split_spans_at_glyph_gaps(
            std::mem::take(&mut self.spans),
            &self.word_spaced_spans,
            &self.stretched_spans,
        );
        let mut held: AHashMap<String, Vec<(f32, f32, f32)>> = AHashMap::new();
        for span in &joined {
            held.entry(span.text.clone())
                .or_default()
                .push((span.bbox.x, span.bbox.y, span.rotation_degrees));
        }
        self.spans = added
            .into_iter()
            .filter(|span| !Self::is_content_duplicate_span(span, &held))
            .collect();
    }

    pub(super) fn deduplicate_overlapping_spans(&mut self) {
        if self.spans.is_empty() {
            return;
        }

        // Same-text overlapping spans from stroke+fill render
        // passes. Maps (newspaper / poster) frequently draw every label
        // twice — once stroked for outline, once filled — and both passes
        // land at essentially the same CTM. Without this up-front filter,
        // the merge step later concatenates them into "EverestEverest" /
        // "CentralCentral". We bucket by lowercased text and compare each
        // new span's bbox against prior entries via IoU; any later span
        // whose bbox overlaps an earlier one by >= 70 % is dropped. ~keep
        self.dedup_stroke_fill_overlap();

        let old_len = self.spans.len();
        let spans = std::mem::take(&mut self.spans);
        let mut deduplicated: Vec<TextSpan> = Vec::with_capacity(old_len);
        // The most recent positions a string was kept at: one slot misses an overprint. ~keep
        const MAX_TRACKED_POSITIONS: usize = 32;
        let mut seen_content: AHashMap<String, Vec<(f32, f32, f32)>> = AHashMap::new();

        let mut drawn_cores = redraw::DrawnCores::default();

        let mut geometric_skips = 0;
        let mut content_skips = 0;

        for span in spans {
            let geometric_duplicate = Self::is_geometric_duplicate_span(&span, deduplicated.last());
            let content_duplicate = Self::is_content_duplicate_span(&span, &seen_content);

            if geometric_duplicate {
                geometric_skips += 1;
            } else if content_duplicate || drawn_cores.absorb(&span, &mut deduplicated) {
                content_skips += 1;
            } else {
                drawn_cores.record(&span, deduplicated.len());
                let at = seen_content.entry(span.text.clone()).or_default();
                if at.len() == MAX_TRACKED_POSITIONS {
                    at.remove(0);
                }
                at.push((span.bbox.x, span.bbox.y, span.rotation_degrees));
                deduplicated.push(span);
            }
        }

        tracing::debug!(target: LOG_TARGET,
            "Deduplicated {} spans (geometric: {}, content: {}) ({} -> {} spans)",
            geometric_skips + content_skips,
            geometric_skips,
            content_skips,
            old_len,
            deduplicated.len()
        );

        self.spans = deduplicated;
    }

    /// Drop same-text spans whose bounding boxes overlap heavily with an
    /// earlier span. This is the canonical stroke+fill pattern on maps,
    /// posters, and marketing materials: a label is drawn twice (once
    /// stroked for the outline, once filled for the glyph) at identical
    /// positions. Both passes surface as distinct spans; without this
    /// filter the downstream merge pass concatenates them.
    ///
    /// Keyed by lowercased text + rounded (x, y) bucket to make the
    /// lookup O(1) without quadratic bbox comparisons on large pages.
    /// The actual overlap check falls through to a real IoU on collision.
    ///
    /// Intersection-over-union of two bounding boxes. Split out of
    /// `dedup_stroke_fill_overlap` unchanged, for file size. ~keep
    fn bbox_iou(a: &crate::geometry::Rect, b: &crate::geometry::Rect) -> f32 {
        let ix1 = a.x.max(b.x);
        let iy1 = a.y.max(b.y);
        let ix2 = (a.x + a.width).min(b.x + b.width);
        let iy2 = (a.y + a.height).min(b.y + b.height);
        if ix2 <= ix1 || iy2 <= iy1 {
            return 0.0;
        }
        let inter = (ix2 - ix1) * (iy2 - iy1);
        let area_a = a.width * a.height;
        let area_b = b.width * b.height;
        let union = area_a + area_b - inter;
        if union > 0.0 { inter / union } else { 0.0 }
    }

    /// True if `b` has an IoU-duplicate (>= `threshold`) among the bboxes
    /// stored in `grid`'s 3x3 cell neighbourhood around `(cx, cy)`. A
    /// partner with IoU >= 0.7 is within ≈0.176·width, so it always falls in
    /// this neighbourhood — querying it finds every match a full scan would.
    /// Saturating bounds: a span with an extreme/out-of-page bbox can push
    /// cx/cy to the i32 limits, where `cx + 1` would overflow in an
    /// overflow-checked build (observed on 1008.3918v2.pdf). Split out of
    /// `dedup_stroke_fill_overlap` unchanged, for file size. ~keep
    fn grid_has_iou_duplicate(
        grid: &AHashMap<(i32, i32), Vec<(crate::geometry::Rect, f32)>>,
        cx: i32,
        cy: i32,
        b: &crate::geometry::Rect,
        rotation: f32,
        threshold: f32,
    ) -> bool {
        for gx in cx.saturating_sub(1)..=cx.saturating_add(1) {
            for gy in cy.saturating_sub(1)..=cy.saturating_add(1) {
                let Some(others) = grid.get(&(gx, gy)) else {
                    continue;
                };
                if others.iter().any(|(other, drawn)| {
                    Self::same_direction(rotation, *drawn) && Self::bbox_iou(b, other) >= threshold
                }) {
                    return true;
                }
            }
        }
        false
    }

    fn dedup_stroke_fill_overlap(&mut self) {
        if self.spans.len() < 2 {
            return;
        }
        let old_len = self.spans.len();
        let spans = std::mem::take(&mut self.spans);
        // Bucket each text key into a coarse (cx,cy) grid instead of one flat
        // Vec (O(k²) when a short label repeats N times). The IoU ≥ 0.7 test is
        // unchanged: a partner with that overlap is within ≈0.176·width, so it
        // falls in this cell or a neighbour — querying the 3×3 neighbourhood
        // finds every match the full scan would. Only runs for text ≥ 2 chars
        // (shorter candidates rely on downstream positional dedup). ~keep
        const CELL: f32 = 16.0;
        type Grid = AHashMap<(i32, i32), Vec<(crate::geometry::Rect, f32)>>;
        let mut seen: AHashMap<String, Grid> = AHashMap::new();
        let mut kept: Vec<TextSpan> = Vec::with_capacity(old_len);
        let mut skipped = 0usize;
        for span in spans {
            let trimmed = span.text.trim();
            if trimmed.chars().count() < 2 {
                kept.push(span);
                continue;
            }
            let key = trimmed.to_ascii_lowercase();
            let b = span.bbox;
            let cx = ((b.x + b.width * 0.5) / CELL).floor() as i32;
            let cy = ((b.y + b.height * 0.5) / CELL).floor() as i32;
            let is_dup = seen
                .get(&key)
                .is_some_and(|grid| Self::grid_has_iou_duplicate(grid, cx, cy, &b, span.rotation_degrees, 0.7));
            if is_dup {
                skipped += 1;
            } else {
                seen.entry(key)
                    .or_default()
                    .entry((cx, cy))
                    .or_default()
                    .push((b, span.rotation_degrees));
                kept.push(span);
            }
        }
        if skipped > 0 {
            tracing::debug!(target: LOG_TARGET, "Stroke+fill dedup: dropped {skipped} duplicate spans of {old_len}");
        }
        self.spans = kept;
    }

    /// Merge adjacent text spans on the same line to reconstruct complete words.
    ///
    /// PDF content streams often break words into multiple Tj operators for precise
    /// kerning/positioning. This causes word fragmentation like "Intr oduction" instead
    /// of "Introduction". We merge spans that are:
    /// - On the same line (Y coordinates within 1pt)
    /// - Very close horizontally (gap < 3pt, approximately average char width)
    ///
    /// Mark spans whose RTL glyphs were drawn **right-to-left** — the producer
    /// stored the text in LOGICAL order and positioned each glyph individually at
    /// decreasing x (ISO 32000-1 §14.8.2.3.3 method 1). Such spans' characters are
    /// already logical and must NOT be character-reversed by the structure-path
    /// `push_span_text_bidi`. VISUAL storage (glyphs drawn left-to-right) is never
    /// marked, so it keeps the default character-reversal and stays byte-identical.
    ///
    /// MUST run on the raw stream order (right after the content stream is parsed),
    /// before `sort_spans_by_reading_order`, which reorders the spans into
    /// left-to-right and erases the draw direction.
    ///
    /// The draw direction is the only signal that separates logical-stored RTL
    /// from visual-stored RTL when both use base-form characters with no Arabic
    /// presentation forms and no `/ReversedChars` (the two are otherwise
    /// indistinguishable yet need opposite treatment).
    pub(super) fn detect_rtl_draw_direction(&mut self) {
        use crate::text::rtl_detector::is_rtl_text;
        fn is_rtl_span(s: &TextSpan) -> bool {
            let mut rtl = false;
            for c in s.text.chars() {
                if c.is_ascii_alphabetic() {
                    return false;
                }
                if is_rtl_text(c as u32) {
                    rtl = true;
                }
            }
            rtl
        }
        let n = self.spans.len();
        // Index of the previous RTL span in stream order; a pure-whitespace span
        // between two RTL glyphs (a word break) does not break the run. ~keep
        let mut prev: Option<usize> = None;
        for i in 0..n {
            if self.spans[i].text.chars().all(char::is_whitespace) {
                continue;
            }
            // A repaired span is already logical. Its position says nothing about a neighboring run.
            if self.spans[i].rtl_draw_logical || !is_rtl_span(&self.spans[i]) {
                prev = None;
                continue;
            }
            if let Some(p) = prev {
                let same_line =
                    (self.spans[i].bbox.y - self.spans[p].bbox.y).abs() < self.spans[p].font_size.max(1.0) * 0.6;
                // The incoming glyph sits to the LEFT of the previous one on the
                // same baseline ⇒ right-to-left placement ⇒ logical storage. ~keep
                if same_line && self.spans[i].bbox.x < self.spans[p].bbox.x - 0.5 {
                    self.spans[i].rtl_draw_logical = true;
                    self.spans[p].rtl_draw_logical = true;
                }
            }
            prev = Some(i);
        }
    }

    /// Per-line bimodal word-gap thresholds for the narrow-space rescue.
    ///
    /// The fixed intra-word kerning guard in `should_insert_space`
    /// (0.75× the space-glyph advance) suppresses genuine but *narrow* word
    /// gaps on condensed/tracked lines — a bold heading or a running footer
    /// typeset with NO space glyph, whose inter-word gaps are ~0.18 em, just
    /// under the guard. A fixed magnitude cannot separate a 0.18 em word gap
    /// from ~0.15 em intra-word kerning. But within one line the intra-word
    /// glyph gaps cluster near zero (tight/slightly-overlapping side-bearings)
    /// while the inter-word gaps form a distinct larger cluster: a clean
    /// bimodal split that pins the word boundary *regardless of absolute
    /// magnitude*.
    ///
    /// This walks the content-order span list, groups it into baseline runs,
    /// and for each run whose inter-span gaps are clearly bimodal returns the
    /// gap value separating the two clusters (indexed per span). Spans on
    /// unimodal or too-short lines get `None` and keep the default guard. The
    /// merge loop uses a returned threshold only to *rescue* a suppressed word
    /// gap — it never removes a space the default logic already inserts.
    pub(super) fn bimodal_line_gap_thresholds(spans: &[TextSpan]) -> Vec<Option<f32>> {
        let n = spans.len();
        let mut out = vec![None; n];
        let mut i = 0;
        while i < n {
            let mut j = i;
            while j + 1 < n && (spans[j].bbox.y - spans[j + 1].bbox.y).abs() < 1.0 {
                j += 1;
            }
            if j > i {
                let fs = spans[i..=j].iter().map(|s| s.font_size).fold(0.0f32, f32::max).max(1.0);
                // ALL consecutive gaps (intra-word gaps are near-zero or
                // slightly negative, so they must be kept, not filtered) — but
                // ONLY between glyphs sharing a baseline. A super/subscript sits
                // at a baseline shift (~0.15 em) and its horizontal gap to the
                // base is the same ~0.10 em magnitude as a condensed footer's
                // word gap; including it would let the narrow-gap rescue split a
                // math subscript from its variable (`λᵢ` → `λ i`), which the
                // advance-aware extractors correctly do NOT do. Excluding
                // baseline-shifted pairs keeps the footer word gap (same
                // baseline) while leaving dense math untouched. ~keep
                let gaps: Vec<f32> = (i..j)
                    .filter(|&k| (spans[k].bbox.y - spans[k + 1].bbox.y).abs() < fs * 0.04)
                    .map(|k| spans[k + 1].bbox.x - (spans[k].bbox.x + spans[k].bbox.width))
                    .collect();
                if let Some(split) = Self::bimodal_gap_split(&gaps, fs) {
                    for slot in out.iter_mut().take(j + 1).skip(i) {
                        *slot = Some(split);
                    }
                }
            }
            i = j + 1;
        }
        out
    }

    /// Given the consecutive inter-span gaps of one baseline run, return the
    /// threshold separating an intra-word cluster from an inter-word cluster
    /// when the distribution is clearly bimodal, else `None`. `fs` is the
    /// run's font size; all bounds are expressed as em fractions so headings
    /// and body calibrate independently.
    pub(super) fn bimodal_gap_split(gaps: &[f32], fs: f32) -> Option<f32> {
        if gaps.len() < 3 {
            return None;
        }
        let mut sorted = gaps.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        // Return the LOWEST cluster border, not the widest jump: walking the
        // sorted gaps from the bottom, the first jump that leaves the intra-word
        // cluster for a real word gap. A qualifying border needs
        //   * an intra-word-sized low side (< 0.10 em — kerning, tight
        //     side-bearings, or overlap),
        //   * a high side that is a real (if narrow) word gap (>= 0.09 em) —
        //     reaching the ~0.10 em gaps of condensed running footers that
        //     pymupdf/pdfplumber's fixed thresholds miss (an explicit positive
        //     advance IS a word-boundary signal, ISO 32000-1 §9.4.4), and
        //   * a real separation between them (>= 0.08 em), not a smooth spread.
        // Taking the LOWEST such border handles a *multi-level* condensed line —
        // tight intra-word gaps, a narrow ~0.10 em word gap, AND a wide real
        // space glyph — splitting at every level above intra-word, matching the
        // advance-aware extractors (pdfminer, poppler). A single-word line (all
        // gaps low) yields no qualifying border and returns None. The caller
        // feeds only SAME-BASELINE gaps, so a math subscript gap of the same
        // magnitude (which sits at a baseline shift) never enters this
        // distribution and is not split. ~keep
        for w in sorted.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            if lo < fs * 0.10 && hi >= fs * 0.09 && (hi - lo) >= fs * 0.08 {
                return Some((lo + hi) * 0.5);
            }
        }
        None
    }
}

// Base candidates this thread examined for script snapping, so a test can bound the search without timing it.
// ~keep
#[cfg(test)]
thread_local! {
    pub(super) static SNAP_CANDIDATES_EXAMINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Base-line Y each span would snap to, by `(x, y, width, font_size)` snapshot, or `None`
/// when the span is not a raised mark. Shared by the extractor's own sort and by the
/// script-preserving row sort, so both agree on which marks stay inside their line.
pub(crate) fn snapped_script_baselines(snapshot: &[(f32, f32, f32, f32)], reach: SnapReach) -> Vec<Option<f32>> {
    snapped_script_bases(snapshot, reach)
        .into_iter()
        .map(|base| base.map(|(y, _)| y))
        .collect()
}

/// Base line and base span index each span would snap to, or `None` when it is not a raised mark.
///
/// The index lets a reader that orders on script base lines keep a mark next to the span it
/// annotates even when the input arrived with the mark on its own row.
pub(crate) fn snapped_script_bases(snapshot: &[(f32, f32, f32, f32)], reach: SnapReach) -> Vec<Option<(f32, usize)>> {
    let n = snapshot.len();
    let mut snapped = vec![None; n];
    if n < 2 {
        return snapped;
    }

    // A valid base candidate `j` always has `y_offset = sy - by` in
    // `[0, bfs*0.5]` (see the gates below), so `by` lies in
    // `[sy - bfs*0.5, sy] ⊆ [sy - max_fs*0.5, sy]`. Sort span indices by
    // Y once and, per candidate, binary-search that Y-window instead of
    // rescanning all spans — this turns the previous O(n²) double loop
    // (which hung for >30 s on archive.org / Google-Books pages whose
    // invisible hOCR layer emits thousands of spans) into roughly
    // O(n log n + n·window). The window is a strict superset of the
    // acceptable bases, so the result is identical to the full scan. ~keep
    let max_fs = snapshot.iter().map(|s| s.3).fold(0.0f32, f32::max);
    let max_half_em = max_fs * reach.max_shift_em;
    let mut by_order: Vec<usize> = (0..n).collect();
    by_order.sort_by(|&a, &b| crate::utils::safe_float_cmp(snapshot[a].1, snapshot[b].1));
    let ys_sorted: Vec<f32> = by_order.iter().map(|&idx| snapshot[idx].1).collect();

    let size_classes = snap_size_classes(snapshot, &by_order, max_fs);
    let search = SnapBaseSearch {
        snapshot,
        by_order: &by_order,
        ys_sorted: &ys_sorted,
        size_classes: &size_classes,
        max_half_em,
        reach,
    };
    for (i, slot) in snapped.iter_mut().enumerate() {
        if snapshot[i].3 > 0.0 {
            *slot = search.base_for(i);
        }
    }
    snapped
}

/// How far a raised mark may sit from its base and how much smaller it must be.
#[derive(Clone, Copy)]
pub(crate) struct SnapReach {
    /// Largest rise above the base line, in ems of the base.
    pub(crate) max_shift_em: f32,
    /// The base font size must be at least the mark's times this factor.
    pub(crate) min_base_size_factor: f32,
    /// Largest gap between the base's right edge and the mark, in ems of the base.
    pub(crate) max_gap_em: f32,
}

impl SnapReach {
    /// The extractor's own snap, which runs before the spans are merged.
    pub(crate) const EXTRACTOR: Self = Self {
        max_shift_em: 0.5,
        min_base_size_factor: 1.15,
        max_gap_em: 1.0,
    };
    /// The reading-order snap for a single raised glyph: at most 0.8 of its base (0.8 itself
    /// qualifies), abutting it. Prose at 0.83 of a bullet, or a word 17pt right of a caution
    /// icon, is not a mark. ~keep
    pub(crate) const ORDERING: Self = Self {
        max_shift_em: 0.35,
        min_base_size_factor: 1.25,
        max_gap_em: 0.25,
    };
    /// The reading-order snap for a phrase (a space, or more than three characters): it keeps the
    /// looser size ratio but only when it abuts its base, so a phrase that continues a line
    /// ("Dependents (see instructions):") stays on it while a step label beside a wider space
    /// glyph does not. ~keep
    pub(crate) const ORDERING_PHRASE: Self = Self {
        max_shift_em: 0.35,
        min_base_size_factor: 1.15,
        max_gap_em: 0.4,
    };
    /// What counts as raised at all when grouping glyphs into clusters.
    pub(crate) const RAISED: Self = Self {
        max_shift_em: 0.35,
        min_base_size_factor: 1.15,
        max_gap_em: 1.0,
    };
}

/// Bases of one font-size range, as ascending positions in the Y order.
struct SnapSizeClass {
    max_font_size: f32,
    ranks: Vec<usize>,
}

/// Group the Y-ordered spans by the binary magnitude of their font size, so that one huge glyph
/// widens the Y window of its own class only instead of the window of every candidate
/// (pdf_oxide #2902). A size that is not finite and positive takes the page-wide bound. ~keep
fn snap_size_classes(snapshot: &[(f32, f32, f32, f32)], by_order: &[usize], max_fs: f32) -> Vec<SnapSizeClass> {
    let mut classes = std::collections::BTreeMap::<i32, SnapSizeClass>::new();
    for (rank, &index) in by_order.iter().enumerate() {
        let font_size = snapshot[index].3;
        let (key, bound) = if font_size.is_finite() && font_size > 0.0 {
            ((font_size.log2().floor() as i32).clamp(-32, 32), font_size)
        } else {
            (i32::MIN, max_fs)
        };
        let class = classes.entry(key).or_insert_with(|| SnapSizeClass {
            max_font_size: 0.0,
            ranks: Vec::new(),
        });
        class.max_font_size = class.max_font_size.max(bound);
        class.ranks.push(rank);
    }
    classes.into_values().collect()
}

/// Y-sorted view of the span geometry `snap_superscript_baselines` searches.
///
/// `snapshot` holds `(x, y, width, font_size)` per span in span order;
/// `by_order` is the span indices sorted by Y and `ys_sorted` the matching Y
/// values, so a candidate's admissible base window is a contiguous slice.
struct SnapBaseSearch<'a> {
    snapshot: &'a [(f32, f32, f32, f32)],
    by_order: &'a [usize],
    ys_sorted: &'a [f32],
    size_classes: &'a [SnapSizeClass],
    max_half_em: f32,
    reach: SnapReach,
}

impl SnapBaseSearch<'_> {
    /// Closest base candidate (in Y) that satisfies the super/subscript
    /// geometry for span `i`, as its baseline and span index. Ties break on the
    /// smallest `|y_offset|` so a candidate sandwiched between two body lines
    /// snaps onto the nearer one.
    fn base_for(&self, i: usize) -> Option<(f32, usize)> {
        let (sx, sy, _sw, sfs) = self.snapshot[i];
        let mut best_base: Option<(f32, usize)> = None;
        let mut best_abs_offset = f32::MAX;
        // Candidates have `by ∈ [sy - max_half_em, sy]`, and within one size class also
        // `by >= sy - class half em`, widened past the rounding of that subtraction. Ranks
        // break ties so the answer is that of one scan in Y order. ~keep
        let lo = self.ys_sorted.partition_point(|&y| y < sy - self.max_half_em);
        let hi = self.ys_sorted.partition_point(|&y| y <= sy);
        let mut best_rank = usize::MAX;
        let candidates = self.size_classes.iter().flat_map(|class| {
            let half = class.max_font_size * self.reach.max_shift_em;
            let floor = sy - half - (sy.abs() + half.abs()) * 4.0 * f32::EPSILON;
            let start = class
                .ranks
                .partition_point(|&rank| rank < lo || self.ys_sorted[rank] < floor);
            class.ranks[start..].iter().copied().take_while(move |&rank| rank < hi)
        });
        for rank in candidates {
            let j = self.by_order[rank];
            #[cfg(test)]
            SNAP_CANDIDATES_EXAMINED.set(SNAP_CANDIDATES_EXAMINED.get() + 1);
            if i == j {
                continue;
            }
            let (bx, by, bw, bfs) = self.snapshot[j];
            if bfs < sfs * self.reach.min_base_size_factor {
                continue;
            }
            let y_offset = sy - by;
            let half_em = bfs * self.reach.max_shift_em;
            if y_offset.abs() > half_em {
                continue;
            }
            // Skip subscripts (lowered glyphs). The document-level
            // pass `apply_super_sub_script_substitutions` needs to
            // see them at their original lowered baseline so it can
            // substitute ASCII digits with U+2080..U+2089 (e.g.
            // H2O -> H\u{2082}O). Snapping them onto the base
            // baseline would defeat that substitution. ~keep
            if y_offset < 0.0 {
                continue;
            }
            // X adjacency: the candidate's left edge must sit
            // near the base's right edge — within one base
            // font_size to the right and a small slack to the
            // left for kerning. Combining diacritics are
            // excluded by the size-ratio gate above (they
            // typically share font_size with their base
            // letter, failing the size-ratio gate). ~keep
            let base_right = bx + bw;
            let dx = sx - base_right;
            if dx < -bfs * 0.25 || dx > bfs * self.reach.max_gap_em {
                continue;
            }
            let abs_off = y_offset.abs();
            let ties_earlier = abs_off == best_abs_offset && best_base.is_some() && rank < best_rank;
            if abs_off < best_abs_offset || ties_earlier {
                best_abs_offset = abs_off;
                best_rank = rank;
                best_base = Some((by, j));
            }
        }
        best_base
    }
}

#[cfg(test)]
mod reversed_glyph_tests {
    use super::*;

    fn glyph_run(text: &str) -> Vec<TextSpan> {
        text.chars()
            .enumerate()
            .map(|(index, ch)| TextSpan {
                text: ch.to_string(),
                bbox: crate::geometry::Rect::new(index as f32 * 6.0, 100.0, 5.0, 10.0),
                font_size: 10.0,
                sequence: index,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn reversed_glyph_repair_respects_the_column_boundary_threshold() {
        for (gap, expected) in [(4.5, 1), (5.0, 1), (5.5, 4)] {
            let mut extractor = TextExtractor::new();
            extractor.merging_config.column_boundary_threshold_pt = 5.0;
            extractor.spans = glyph_run("דגבא");
            for (index, span) in extractor.spans.iter_mut().enumerate() {
                span.bbox.x = index as f32 * (5.0 + gap);
            }
            extractor.repair_reversed_glyph_runs(0, 0);
            assert_eq!(extractor.spans.len(), expected, "gap {gap}");
            if expected == 1 {
                assert_eq!(extractor.spans[0].text, "אבגד");
            } else {
                assert!(extractor.spans.iter().all(|span| !span.rtl_draw_logical));
            }
        }
    }

    #[test]
    fn reversed_hebrew_cantillation_stays_with_each_base() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("ד\u{0591}ג\u{0591}ב\u{0591}א\u{0591}");
        extractor.repair_reversed_glyph_runs(0, 0);
        let [span] = extractor.spans.as_slice() else {
            panic!("expected one repaired run")
        };
        assert_eq!(span.text, "א\u{0591}ב\u{0591}ג\u{0591}ד\u{0591}");
        assert_eq!(span.char_x_offsets, [36.0, 42.0, 24.0, 30.0, 12.0, 18.0, 0.0, 6.0]);
    }

    #[test]
    fn reversed_glyph_repair_pads_unrecorded_form_holds() {
        for holds in [vec![7], vec![7, 0, 0]] {
            let mut extractor = TextExtractor::new();
            extractor.spans = glyph_run("ABדגבא");
            extractor.span_holds = holds;
            extractor.repair_reversed_glyph_runs(2, 0);
            assert_eq!(extractor.span_holds, [7, 0, 0]);
            assert_eq!(extractor.spans.len(), 3);
            assert_eq!(extractor.spans[2].text, "אבגד");
        }
    }

    #[test]
    fn reversed_glyph_repair_keeps_artifacts_separate_from_visible_text() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("הדגבא");
        extractor.spans[0].artifact_type = Some(ArtifactType::UnpaintedLayout);
        extractor.repair_reversed_glyph_runs(0, 0);
        assert_eq!(extractor.spans.len(), 2);
        assert_eq!(extractor.spans[0].artifact_type, Some(ArtifactType::UnpaintedLayout));
        assert_eq!(extractor.spans[1].artifact_type, None);
        assert_eq!(extractor.spans[1].text, "אבגד");
    }

    #[test]
    fn reversed_glyph_repair_keeps_visibility_records_on_original_glyphs() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("הדגבא");
        let invisible = &extractor.spans[0];
        let record = (invisible.sequence, invisible.bbox);
        extractor.invisible_spans.push(record);
        extractor.repair_reversed_glyph_runs(0, 0);
        let [first, repaired] = extractor.spans.as_slice() else {
            panic!("expected the original glyph and one repaired run");
        };
        assert_eq!(first.text, "ה");
        assert_eq!(first.sequence, record.0);
        assert_eq!(repaired.text, "אבגד");
        assert_eq!(extractor.invisible_spans, [record]);
    }

    #[test]
    fn reversed_glyph_repair_keeps_combining_marks_and_measured_widths() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("דג\u{05b0}בא12");
        for (index, span) in extractor.spans.iter_mut().enumerate() {
            span.set_ink_and_glyph_widths(None, vec![1.0 + index as f32 * 0.25]);
        }
        extractor.repair_reversed_glyph_runs(0, 0);
        let [repaired] = extractor.spans.as_slice() else {
            panic!("expected one repaired run");
        };
        assert_eq!(repaired.text, "12אבג\u{05b0}ד");
        assert_eq!(repaired.char_x_offsets, [30.0, 36.0, 24.0, 18.0, 6.0, 12.0, 0.0]);
        assert_eq!(repaired.char_widths, [5.0; 7]);
        assert_eq!(repaired.glyph_widths().unwrap(), [2.25, 2.5, 2.0, 1.75, 1.25, 1.5, 1.0]);
    }

    #[test]
    fn reversed_glyph_repair_clips_using_the_drawn_glyph_center() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("דגבא");
        for span in &mut extractor.spans {
            span.bbox.width = 2.5;
            span.set_ink_and_glyph_widths(None, vec![5.0]);
        }
        extractor.repair_reversed_glyph_runs(0, 0);
        let clip =
            crate::extractors::text::form_bbox_clip::FormBBoxClip::new([0.0, 98.0, 19.0, 112.0], &Matrix::identity())
                .unwrap();
        let repaired = extractor.spans.pop().unwrap();
        assert!(clip.span_needs_clip(&repaired));
        let pieces = clip.clip_span(repaired);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "בגד");
    }

    #[test]
    fn reversed_glyph_repair_keeps_adjacent_visual_text_separate() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("דגבא");
        extractor.repair_reversed_glyph_runs(0, 0);
        let mut visual = glyph_run("ה").remove(0);
        visual.text = "חזוה".to_string();
        visual.bbox.x = 24.0;
        extractor.spans.push(visual);
        extractor.merge_adjacent_spans();
        let [repaired, visual] = extractor.spans.as_slice() else {
            panic!("expected logical and visual text to remain separate");
        };
        assert!(repaired.rtl_draw_logical);
        assert_eq!(visual.text, "חזוה");
        assert!(!visual.rtl_draw_logical);

        // A visual run drawn just to the left must also remain unclassified.
        extractor.spans[1].bbox.x = -6.0;
        extractor.detect_rtl_draw_direction();
        assert!(!extractor.spans[1].rtl_draw_logical);
    }

    #[test]
    fn reversed_glyph_repair_preserves_each_forms_mcid_namespace() {
        use crate::structure::McidScope;

        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("דגבאחזוה");
        let scopes = [
            McidScope::Form(ObjectRef::new(1, 0)),
            McidScope::Form(ObjectRef::new(2, 0)),
        ];
        for (index, span) in extractor.spans.iter_mut().enumerate() {
            span.mcid = Some(0);
            span.mcid_scope = Some(scopes[index / 4].clone());
        }
        extractor.repair_reversed_glyph_runs(0, 0);
        let [first, second] = extractor.spans.as_slice() else {
            panic!("expected two distinct Form runs");
        };
        assert_eq!(first.mcid_scope.as_ref(), Some(&scopes[0]));
        assert_eq!(first.text, "אבגד");
        assert_eq!(second.mcid_scope.as_ref(), Some(&scopes[1]));
        assert_eq!(second.text, "הוזח");
    }

    #[test]
    fn reversed_glyph_repair_unions_the_vertical_glyph_edges() {
        let mut extractor = TextExtractor::new();
        extractor.spans = glyph_run("דגבא");
        extractor.spans[1].bbox.y = 99.0;
        extractor.spans[2].bbox.y = 101.0;
        extractor.repair_reversed_glyph_runs(0, 0);
        assert_eq!(extractor.spans.len(), 1);
        assert_eq!(extractor.spans[0].text, "אבגד");
        assert_eq!(extractor.spans[0].bbox.y, 99.0);
        assert_eq!(extractor.spans[0].bbox.height, 12.0);
    }
}

#[cfg(test)]
mod accent_ordering_tests {
    use super::*;

    fn shaped_span(text: &str, x: f32, width: f32, sequence: usize) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: crate::geometry::Rect::new(x, 700.0, width, 10.0),
            font_size: 10.0,
            sequence,
            ..Default::default()
        }
    }

    fn placed(prefix: &str, word: &str, accent_x: f32) -> (TextSpan, TextSpan, TextSpan) {
        let previous = shaped_span(prefix, 0.0, 10.0, 1);
        let word_x = 13.0;
        let letter = shaped_span(word, word_x, 5.0, 3);
        let accent = shaped_span("\u{2c6}", accent_x, 3.0, 2);
        (previous, letter, accent)
    }

    /// A word-start accent must not be swapped ahead of the letter, or it merges into the word
    /// before it and splits a hyphenated word across the page.
    #[test]
    fn keeps_an_accent_on_a_word_starting_letter_after_it() {
        let (previous, letter, accent) = placed("and", "y", 14.0);
        assert!(!TextExtractor::spacing_accent_belongs_before(
            Some(&previous),
            &letter,
            &accent,
        ));
    }

    /// A run at the start of a line whose preceding run ended on another line is not a word gap:
    /// only a same-line gap makes the letter a word start, so the accent still moves before it.
    #[test]
    fn moves_an_accent_before_a_line_start_letter_whose_preceding_run_is_on_another_line() {
        let (mut before, letter, accent) = placed("word", "y", 14.0);
        before.bbox.y = 680.0;
        assert!(TextExtractor::spacing_accent_belongs_before(
            Some(&before),
            &letter,
            &accent,
        ));
    }

    /// An accent over a letter that touches the run before it keeps its place before the letter.
    #[test]
    fn moves_an_accent_before_a_letter_that_touches_the_previous_run() {
        let (mut previous, mut letter, accent) = placed("(", "x", 5.0);
        previous.bbox.width = 4.0;
        letter.bbox.x = 4.5;
        assert!(TextExtractor::spacing_accent_belongs_before(
            Some(&previous),
            &letter,
            &accent,
        ));
    }
}

#[cfg(test)]
mod script_geometry_tests {
    use super::*;

    fn source_spans(script_y: f32, text_rise: f32, source_sequence: usize) -> Vec<TextSpan> {
        [
            ("base", 100.0, 700.0, 10.0, 12.0, 1),
            ("2", 110.0, script_y, 4.0, 8.0, source_sequence),
            ("figure label", 100.0, 500.0, 40.0, 8.0, source_sequence),
            ("caption", 100.0, 300.0, 40.0, 10.0, source_sequence),
        ]
        .into_iter()
        .map(|(text, x, y, width, font_size, sequence)| TextSpan {
            text: text.to_string(),
            bbox: crate::geometry::Rect::new(x, y, width, font_size),
            font_size,
            font_name: format!("source-{text}").into(),
            is_italic: text == "caption",
            primary_detected: text == "figure label",
            mirrored: text == "caption",
            page_rotation_applied: if text == "figure label" { 90 } else { 0 },
            sequence,
            text_rise: if text == "2" { text_rise } else { 0.0 },
            char_x_offsets: vec![x],
            char_widths: vec![width],
            ..Default::default()
        })
        .collect()
    }

    fn span_multiset(spans: &[TextSpan]) -> Vec<(String, bool, i32)> {
        let mut records = spans
            .iter()
            .map(|span| {
                (
                    serde_json::to_string(span).unwrap(),
                    span.mirrored,
                    span.page_rotation_applied,
                )
            })
            .collect::<Vec<_>>();
        records.sort();
        records
    }

    fn assert_preserved_after_sort(original: Vec<TextSpan>) {
        let mut extractor = TextExtractor::new();
        extractor.preserve_script_baselines = true;
        extractor.spans = original.clone();
        extractor.spans.reverse();
        extractor.sort_spans_preserving_script_geometry();
        assert_eq!(extractor.spans.len(), 4);
        assert_eq!(span_multiset(&extractor.spans), span_multiset(&original));
        assert_eq!(
            extractor
                .spans
                .iter()
                .map(|span| span.text.as_str())
                .collect::<Vec<_>>(),
            ["base", "2", "figure label", "caption"]
        );
    }

    #[test]
    fn should_preserve_each_source_span_when_form_and_page_sequences_collide() {
        for (script_y, text_rise, sequence) in [
            (703.0, 0.0, 0),
            (700.0, 0.375, 0),
            (703.0, 0.0, usize::MAX),
            (700.0, 0.375, usize::MAX),
        ] {
            let original = source_spans(script_y, text_rise, sequence);
            assert_eq!(original.iter().filter(|span| span.sequence == sequence).count(), 3);
            assert_preserved_after_sort(original);
        }
    }

    #[test]
    fn should_preserve_unique_source_sequences_and_geometry_after_reordering() {
        for (script_y, text_rise) in [(703.0, 0.0), (700.0, 0.375)] {
            let mut original = source_spans(script_y, text_rise, 0);
            for (span, sequence) in original.iter_mut().zip([usize::MAX, 7, 2, 99]) {
                span.sequence = sequence;
            }
            assert_preserved_after_sort(original);
        }
    }

    #[test]
    fn should_keep_default_script_snapping_with_colliding_source_sequences() {
        let mut extractor = TextExtractor::new();
        extractor.spans = source_spans(703.0, 0.0, usize::MAX);
        extractor.sort_spans_preserving_script_geometry();
        let coordinates = extractor
            .spans
            .iter()
            .map(|span| (span.text.as_str(), span.bbox.y))
            .collect::<Vec<_>>();
        assert_eq!(
            coordinates,
            [
                ("base", 700.0),
                ("2", 700.0),
                ("figure label", 500.0),
                ("caption", 300.0)
            ]
        );
        assert_eq!(
            extractor.spans.iter().map(|span| span.sequence).collect::<Vec<_>>(),
            [1, usize::MAX, usize::MAX, usize::MAX]
        );
    }
}
