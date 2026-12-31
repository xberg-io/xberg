//! Content-stream entry points.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::operators::{Walked, walk_operator};
use super::*;
use crate::content::walk::ContentWalk;

// Only operators with no text, marked-content emission or XObject invocation
// qualify. In particular a fill followed by text must keep the original dedup
// behavior, or a later fill would erase the first text without redrawing it.
fn is_form_paint_operator(op: &Operator) -> bool {
    matches!(
        op,
        Operator::SaveState
            | Operator::RestoreState
            | Operator::Cm { .. }
            | Operator::SetFillRgb { .. }
            | Operator::SetStrokeRgb { .. }
            | Operator::SetFillGray { .. }
            | Operator::SetStrokeGray { .. }
            | Operator::SetFillCmyk { .. }
            | Operator::SetStrokeCmyk { .. }
            | Operator::MoveTo { .. }
            | Operator::LineTo { .. }
            | Operator::CurveTo { .. }
            | Operator::CurveToV { .. }
            | Operator::CurveToY { .. }
            | Operator::ClosePath
            | Operator::Rectangle { .. }
            | Operator::Stroke
            | Operator::CloseStroke
            | Operator::Fill
            | Operator::FillEvenOdd
            | Operator::CloseFillStroke
            | Operator::FillStroke
            | Operator::FillStrokeEvenOdd
            | Operator::CloseFillStrokeEvenOdd
            | Operator::EndPath
            | Operator::ClipNonZero
            | Operator::ClipEvenOdd
            | Operator::SetLineWidth { .. }
            | Operator::SetDash { .. }
            | Operator::SetLineCap { .. }
            | Operator::SetLineJoin { .. }
            | Operator::SetMiterLimit { .. }
            | Operator::SetExtGState { .. }
            | Operator::InlineImage { .. }
    )
}

impl<'doc> TextExtractor<'doc> {
    /// Extract text from a content stream.
    ///
    /// Parses the content stream and executes operators to extract positioned
    /// characters with Unicode mappings and font information.
    ///
    /// # Arguments
    ///
    /// * `content_stream` - The raw content stream data (should be decoded first)
    ///
    /// # Returns
    ///
    /// A vector of TextChar structures containing positioned characters.
    ///
    /// # Errors
    ///
    /// Returns an error if the content stream cannot be parsed.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::extractors::TextExtractor;
    /// # fn example(content_data: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    /// let mut extractor = TextExtractor::new();
    /// let chars = extractor.extract(content_data)?;
    /// println!("Extracted {} characters", chars.len());
    /// # Ok(())
    /// # }
    /// ```
    /// Extract text as complete spans (PDF spec compliant).
    ///
    /// This is the recommended method for text extraction. It extracts complete
    /// text strings as the PDF provides them via Tj/TJ operators, following the
    /// PDF specification ISO 32000-1:2008.
    ///
    /// # Benefits
    /// - Avoids overlapping character issues
    /// - Preserves PDF's text positioning intent
    /// - More robust for complex layouts
    /// - Matches industry best practices
    ///
    /// # Arguments
    ///
    /// * `content_stream` - The PDF content stream data
    ///
    /// # Returns
    ///
    /// Vector of TextSpan objects in reading order
    #[tracing::instrument(name = "pdf.extract_spans", skip_all, fields(bytes = content_stream.len()))]
    pub fn extract_text_spans(&mut self, content_stream: &[u8]) -> Result<Vec<TextSpan>> {
        // Charge every recoverable decode in this page to the document, so it
        // reports one summary instead of one WARN per byte run (GH#1547). ~keep
        let _recovery_scope = self
            .document
            .map(|doc| crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts()));
        let result = self.extract_text_spans_impl(content_stream);
        if let Err(error) = &result {
            crate::error::trace_failure("extract_text_spans", error);
        }
        result
    }

    fn extract_text_spans_impl(&mut self, content_stream: &[u8]) -> Result<Vec<TextSpan>> {
        let _warnings = self.document.map(crate::PdfDocument::warning_scope);
        self.interpret_text_spans(content_stream)?;
        Ok(self.finish_text_spans())
    }

    /// [`Self::extract_text_spans`] once per script geometry from a single run of the content
    /// stream: `(flattened, preserved)`, each equal to what an extractor with
    /// `preserve_script_baselines` off, respectively on, returns for the stream. Leaves
    /// `preserve_script_baselines` off and `raw_script_baselines` as the flattened read left it.
    ///
    /// Only the steps after the stream has run read the geometry flag. They read the spans, the pen
    /// continuations, the fonts, the merging configuration and the reversed-glyph flag, and only
    /// the flattened snap rewrites the pen continuations, so the preserved spans are finished first,
    /// on a copy, and the flattened ones on the extractor's own spans.
    #[tracing::instrument(name = "pdf.extract_spans", skip_all, fields(bytes = content_stream.len()))]
    pub(crate) fn extract_text_spans_in_both_script_geometries(
        &mut self,
        content_stream: &[u8],
    ) -> Result<(Vec<TextSpan>, Vec<TextSpan>)> {
        let _recovery_scope = self
            .document
            .map(|doc| crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts()));
        let _warnings = self.document.map(crate::PdfDocument::warning_scope);
        let result = self.interpret_text_spans(content_stream).map(|()| {
            let copy = self.spans.clone();
            let interpreted = std::mem::replace(&mut self.spans, copy);
            self.preserve_script_baselines = true;
            let source_order = self.unordered_fold_sequences.take();
            let preserved = self.finish_text_spans();
            self.unordered_fold_sequences = source_order;
            self.spans = interpreted;
            self.preserve_script_baselines = false;
            (self.finish_text_spans(), preserved)
        });
        if let Err(error) = &result {
            crate::error::trace_failure("extract_text_spans", error);
        }
        result
    }

    /// Run the content stream into raw, unordered spans: the part of span extraction that does not
    /// depend on the script geometry.
    fn interpret_text_spans(&mut self, content_stream: &[u8]) -> Result<()> {
        self.extract_spans = true;
        self.spans.clear();
        self.span_sequence_counter = 0;
        self.word_spaced_spans.clear();
        self.stretched_spans.clear();
        self.pen_seam = None;
        self.tex_negation = Default::default();
        self.forget_drawn_end();
        self.pen_continuations.clear();
        self.ocr_layer_spans.clear();
        self.nonpainting_form_spans.clear();
        self.invisible_spans.clear();
        self.open_placed_page_verdict(content_stream);

        extract_log_debug!("Parsing content stream for text extraction");
        self.run_content_stream(content_stream)?;

        self.flush_tj_span_buffer()?;
        self.settle_span_holds();
        self.drop_unpainted_invisible_text();
        self.keep_shown_placed_spans();

        // Detect RTL glyph DRAW DIRECTION on the raw stream order, BEFORE the
        // reading-order sort destroys it (ISO 32000-1 §14.8.2.3.3 method 1). ~keep
        self.detect_rtl_draw_direction();

        // Before the sort, the dedup and the merge, all of which read a span's baseline and size. ~keep
        self.level_ocr_layer_rows();
        Ok(())
    }

    /// Order, deduplicate and merge the raw spans for the extractor's script geometry and resolve
    /// their fonts, handing the finished spans over.
    fn finish_text_spans(&mut self) -> Vec<TextSpan> {
        if tracing::enabled!(tracing::Level::DEBUG) {
            let space_spans = self
                .spans
                .iter()
                .filter(|s| s.text.chars().all(|c| c.is_whitespace()))
                .count();
            let offset_semantic = self.spans.iter().filter(|s| s.offset_semantic).count();
            tracing::debug!(target: LOG_TARGET,
                "Before sort_spans_by_reading_order(): {} spans total, {} space-only, {} offset_semantic=true",
                self.spans.len(),
                space_spans,
                offset_semantic
            );
        }

        // ~keep Unpainted layout text is left out later by its type. It is ordered, deduplicated and joined apart
        // from all other text, so it can neither stand for a shown copy nor split a shown line.
        let (unpainted, shown): (Vec<TextSpan>, Vec<TextSpan>) = std::mem::take(&mut self.spans)
            .into_iter()
            .partition(|span| span.artifact_type == Some(ArtifactType::UnpaintedLayout));
        self.spans = shown;
        self.order_and_join_spans();
        if !unpainted.is_empty() {
            let shown = std::mem::replace(&mut self.spans, unpainted);
            self.order_and_join_spans();
            let unpainted = std::mem::replace(&mut self.spans, shown);
            self.spans.extend(unpainted);
        }

        // Resolve each span's font resource alias (e.g. "F1") to the resolved
        // /BaseFont name (e.g. "Helvetica", "CIDFont+F1") so extract_spans /
        // extract_words / extract_text_lines report the same font name that
        // extract_chars already does (which reads `font.base_font`). Run AFTER
        // merging so span reconstruction still keys off the raw resource alias
        // exactly as before, and it has no effect on the assembled text/md/html
        // output (font names are not emitted there) — only the API surface.
        //
        // The §9.10.2 mapping provenance (the tier the span's font offered, or
        // `Fallback` when it carries no mapping resource — the text is then a
        // fabricated glyph-index echo, not read from the file) is looked up in
        // THIS SAME PASS, by the raw resource alias: `self.fonts` is keyed by
        // that alias (`add_font`/`add_font_shared`), never by the resolved
        // /BaseFont name. Looking it up after the rename below finds nothing
        // for any font whose /BaseFont differs from its resource alias — which
        // is effectively every real font — silently dropping the provenance
        // fact issue #1254 exists to carry (issue #1667). `None` when the font
        // is unresolvable. ~keep
        self.resolve_span_font_provenance();

        std::mem::take(&mut self.spans)
    }

    /// Order the spans, drop repeated copies and join the runs of one line.
    fn order_and_join_spans(&mut self) {
        // Snap super/subscript glyph spans onto the baseline of an
        // adjacent base span BEFORE row-aware sorting. PDFs raise
        // or lower the text matrix via the `Ts` (text-rise) operator
        // for super/subscripts (§9.3.7); the rendered glyphs end up
        // at a Y offset of typically 0.3–0.5 × font_size from the
        // baseline. Without the snap, sorting groups all raised
        // glyphs into a separate Y-band above the body, producing
        // output like `"1,2 ★ 3,4 5 / Chibueze, …"` instead of
        // `"Chibueze,1,2★ Caleb,3,4† …"`. ~keep
        // Before the sort, so that a piece cut out of a string sorts to the place it was drawn. ~keep
        let spans = std::mem::take(&mut self.spans);
        self.spans = span_gaps::split_spans_around_ink(spans, &mut self.ocr_layer_spans);

        self.sort_spans_preserving_script_geometry();

        let own = self.own_spans_of_judged_read();
        self.deduplicate_overlapping_spans();
        let page_text = own.clone();
        self.keep_added_placed_spans(own);

        self.stamp_span_styles();

        self.merge_adjacent_spans();
        self.spans = span_gaps::split_spans_at_glyph_gaps(
            std::mem::take(&mut self.spans),
            &self.word_spaced_spans,
            &self.stretched_spans,
        );
        if let Some(page_text) = page_text {
            self.drop_second_drawings(page_text);
        }
    }

    /// Add each span's `/BaseFont` to its style runs when `read_styles` is set.
    /// Runs while the spans still carry the raw resource alias, which keys `self.fonts`, so a font
    /// that does not resolve, or has no `/BaseFont`, reports no font and never its alias.
    fn stamp_span_styles(&mut self) {
        if !self.read_styles {
            return;
        }
        for span in &mut self.spans {
            let base_font = self
                .fonts
                .get(span.font_name.as_str())
                .map_or("", |f| f.base_font.as_str());
            if let Some(style) = span.style.as_mut() {
                style.set_font(base_font);
            }
        }
    }

    /// Resolve each span's font resource alias to its `/BaseFont` name and
    /// §9.10.2 mapping provenance, in place. Split out of
    /// `finish_text_spans` for readability only — same single pass over
    /// `self.spans`, same lookup keyed by the raw resource alias. ~keep
    fn resolve_span_font_provenance(&mut self) {
        let fonts = &self.fonts;
        let provenance_cache = &self.font_provenance_cache;
        let font_names = &mut self.font_names;
        // Spans come in runs of one alias, and each lookup answers the same for the same alias, so
        // a run reuses its first span's answer instead of hashing the alias again. ~keep
        let mut previous: Option<(FontName, Option<FontName>, Option<crate::fonts::MappingProvenance>)> = None;
        for span in &mut self.spans {
            let (resolved_base_font, provenance) = match &previous {
                Some((alias, base_font, provenance)) if *alias == span.font_name => (base_font.clone(), *provenance),
                _ => {
                    let resolved = fonts.get(span.font_name.as_str()).map_or((None, None), |f| {
                        (
                            Some(f.base_font.as_str())
                                .filter(|b| !b.is_empty())
                                .map(|b| intern_font_name(font_names, b)),
                            Some(provenance_cache.resolve(f)),
                        )
                    });
                    previous = Some((span.font_name.clone(), resolved.0.clone(), resolved.1));
                    resolved
                }
            };
            if let Some(base_font) = resolved_base_font {
                span.font_name = base_font;
            }
            span.provenance = provenance;
        }
    }

    pub(super) fn has_emission_filter(&self) -> bool {
        !self.excluded_inks.is_empty() || !self.excluded_layers.is_empty()
    }

    /// Feed a content stream's operators through one content walk.
    ///
    /// The single parser dispatch for every extraction mode (chars, spans,
    /// Form XObject recursion). The modes must differ only in how
    /// `read_operator` handles the show-text operators, never in which
    /// operators reach it: char and span mode once used different parsers
    /// (`parse_content_stream_text_only` vs `parse_and_execute_text_only`),
    /// which reconstruct the graphics state around a text region by different
    /// routes, so they could agree on every text operator and still hand the
    /// extractor a different CTM. On one real-world page that cost
    /// a 90°-rotated chart axis: char mode returned 2322 glyphs, all at
    /// rotation 0, where span mode saw 2590 glyphs, 122 at 90°.
    pub(super) fn run_content_stream(&mut self, content_stream: &[u8]) -> Result<()> {
        self.walk_content_stream(content_stream, None).map(|_| ())
    }

    pub(super) fn walk_form_content_stream(&mut self, content_stream: &[u8], form: ObjectRef) -> Result<bool> {
        self.walk_content_stream(content_stream, self.placed_paint.track.then_some(form))
    }

    /// Re-evaluate the paints of an already certified text-free Form. Recovery
    /// of an incomplete stream must not publish the prefix of a replay.
    pub(super) fn replay_form_covers(
        &mut self,
        content_stream: &[u8],
        limits: &crate::limits::ResourceLimits,
    ) -> Result<bool> {
        self.placed_paint.begin_cover_replay();
        let mut execution = Ok(());
        let completed = {
            let mut walk = ContentWalk::new(Walked(self));
            crate::content::parser::visit_complete_content_stream_with_limit(
                content_stream,
                limits.operator_cap(),
                limits,
                |op| {
                    if !is_form_paint_operator(&op) {
                        return false;
                    }
                    execution = walk_operator(&mut walk, op, None);
                    execution.is_ok()
                },
            )
        };
        self.placed_paint
            .finish_cover_replay(matches!(&completed, Ok(true)) && execution.is_ok());
        execution?;
        completed
    }

    fn walk_content_stream(&mut self, content_stream: &[u8], form: Option<ObjectRef>) -> Result<bool> {
        let interrupt = self.interrupt();
        check_interrupt_at(interrupt, 0)?;
        let mut executed = 0_usize;
        if !self.has_emission_filter() && !self.placed_paint.track {
            let (document, resources) = (self.document, self.resources.clone());
            let mut gs_selects_font = |dict_name: &str| {
                document.zip(resources.as_deref()).is_some_and(|(doc, resources)| {
                    super::operators::ext_g_state_font(doc, resources, dict_name)
                        .is_some_and(|font| doc.get_or_load_font_for_rendering(&font.reference).is_ok())
                })
            };
            let max_operators = self.max_operators();
            let mut walk = ContentWalk::new(Walked(self));
            parse_and_execute_text_only_with_fonts(content_stream, max_operators, &mut gs_selects_font, |op| {
                executed += 1;
                check_interrupt_at(interrupt, executed)?;
                walk_operator(&mut walk, op, None)
            })?;
            Ok(false)
        } else {
            // Ink filtering needs the color operators (cs, rg, g, k) and layer
            // filtering needs BDC/EMC. The text-only parser does not guarantee
            // either — its >256KB prescan route parses only text regions — so
            // use the full parser. ~keep
            let max_operators = self.max_operators();
            let operators = parse_operators(content_stream, max_operators, interrupt)?;
            let under_cap = operators.len() < crate::limits::operator_cap(max_operators);
            let form = form.filter(|_| under_cap);
            let mut paint_only = form.is_some() && !operators.is_empty();
            let direct_form = form.filter(|_| self.xobject_depth == 1);
            let mut operators = operators.into_iter().peekable();
            let mut walk = ContentWalk::new(Walked(self));
            while let Some(op) = operators.next() {
                executed += 1;
                check_interrupt_at(interrupt, executed)?;
                paint_only = paint_only && is_form_paint_operator(&op);
                let source = direct_form.and_then(|form| {
                    let Operator::Tj { text } = &op else {
                        return None;
                    };
                    // Only a single, directly mapped show, immediately flushed by ET.
                    // Multiple shows, text replacement, and decoded Unicode are untagged.
                    if !matches!(operators.peek(), Some(Operator::EndText))
                        || !walk.state.0.can_identify_form_glyphs(text)
                    {
                        return None;
                    }
                    Some(super::placed_paint::FormGlyphSource {
                        form,
                        operator: executed - 1,
                        start: 0,
                        len: text.len(),
                    })
                });
                walk_operator(&mut walk, op, None)?;
                if let Some(source) = source
                    && let Some(buffer) = &mut walk.state.0.tj_span_buffer
                {
                    buffer.form_glyph_source = Some(source);
                }
            }
            Ok(paint_only)
        }
    }

    fn can_identify_form_glyphs(&self, bytes: &[u8]) -> bool {
        self.extract_spans
            && !bytes.is_empty()
            && self.state_stack.current().text_wmode == 0
            && self.tj_span_buffer.as_ref().is_none_or(|buffer| buffer.is_empty())
            && self
                .marked_content_stack
                .iter()
                .all(|scope| scope.actual_text.is_none())
            && self.cached_current_font.as_ref().is_some_and(|font| {
                if !matches!(font.subtype.as_str(), "Type1" | "TrueType") {
                    return false;
                }
                let characters = font.get_byte_to_char_table();
                bytes.iter().all(|&byte| {
                    (byte.is_ascii_graphic() || byte == b' ') && characters[byte as usize] == char::from(byte)
                })
            })
    }

    /// Extract individual characters from a PDF content stream.
    ///
    /// This is a low-level method that extracts characters one by one.
    /// For most use cases, prefer using `extract_text_spans()` which groups
    /// characters into text spans according to PDF semantics.
    pub fn extract(&mut self, content_stream: &[u8]) -> Result<Vec<TextChar>> {
        // Charge every recoverable decode in this page to the document, so it
        // reports one summary instead of one WARN per byte run (GH#1547). ~keep
        let _recovery_scope = self
            .document
            .map(|doc| crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts()));
        self.extract_into_self(content_stream)?;
        Ok(self.chars.clone())
    }

    /// Run the character extraction and leave the result in `self.chars`.
    fn extract_into_self(&mut self, content_stream: &[u8]) -> Result<()> {
        let _warnings = self.document.map(crate::PdfDocument::warning_scope);
        self.extract_spans = false;
        self.chars.clear();
        self.spans.clear(); // Ensure spans are clear so they don't poison xobject_spans_cache ~keep
        self.begin_placed_page(content_stream);

        self.run_content_stream(content_stream)?;
        self.settle_char_holds(content_stream)?;

        // Sort characters by reading order (top-to-bottom, left-to-right)
        // PDF content streams are in rendering order, not reading order.
        // PDF Y coordinates increase upward, so higher Y = top of page.
        // We need to sort by Y descending (top first), then X ascending (left to right). ~keep
        self.sort_by_reading_order();

        // Deduplicate overlapping characters
        // Some PDFs render text multiple times (for effects like boldness, shadowing).
        // This causes characters to appear at very close X positions (< 2pt).
        // We deduplicate by keeping only the first character when multiple chars
        // at the same Y position have X positions within 2pt of each other. ~keep
        self.deduplicate_overlapping_chars();

        Ok(())
    }

    /// Same extraction as [`Self::extract`], but hands the buffer over instead
    /// of copying it. Every `TextChar` owns a `font_name` String, so `extract`'s
    /// clone re-allocates once per glyph — measurable on long documents. Leaves
    /// `self.chars` empty, so callers that read `char_count`/`chars` afterwards
    /// must keep using [`Self::extract`].
    pub fn extract_owned(&mut self, content_stream: &[u8]) -> Result<Vec<TextChar>> {
        self.extract_into_self(content_stream)?;
        Ok(std::mem::take(&mut self.chars))
    }
}
