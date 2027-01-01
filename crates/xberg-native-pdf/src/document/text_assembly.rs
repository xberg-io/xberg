//! Plain-text assembly from ordered spans.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::*;
use crate::extractors::TextExtractor;
use crate::text::cjk_ranges::is_vertical_text_cjk;

/// The rotated reading frame a page's spans were mapped into.
///
/// A landscape table typeset on a portrait page carries a dominant text-matrix
/// rotation, and the row-major assembler only reads it once the spans are
/// rotated upright. Every other page-space value compared against those spans (a
/// widget `/Rect`, a table's boxes) must be mapped with the same frame, so the
/// frame is a value a consumer can apply rather than a convention of whichever
/// variable holds the mapped spans.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReadingFrame {
    /// Quadrant rotation applied: 90, 180 or 270.
    rot: u16,
    /// The media box the map was built against.
    llx: f32,
    lly: f32,
    w: f32,
    h: f32,
}

impl ReadingFrame {
    fn map_point(&self, x: f32, y: f32) -> (f32, f32) {
        let (rx, ry) = (x - self.llx, y - self.lly);
        let (mx, my) = match self.rot {
            90 => (ry, self.w - rx),
            180 => (self.w - rx, self.h - ry),
            270 => (self.h - ry, rx),
            _ => (rx, ry),
        };
        (self.llx + mx, self.lly + my)
    }

    /// A quadrant rotation takes an axis-aligned rectangle to an axis-aligned
    /// rectangle, so mapping two opposite corners and normalising is exact.
    fn map_rect(&self, r: &crate::geometry::Rect) -> crate::geometry::Rect {
        let (x0, y0) = self.map_point(r.x, r.y);
        let (x1, y1) = self.map_point(r.x + r.width, r.y + r.height);
        crate::geometry::Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())
    }

    /// The runs a cell draws travel with it: ownership is decided by measuring a
    /// page span against the spans a cell renders, so both sides must share a frame.
    fn map_table(&self, table: &mut crate::structure::table_extractor::Table) {
        if let Some(ref b) = table.bbox {
            table.bbox = Some(self.map_rect(b));
        }
        for row in &mut table.rows {
            for cell in &mut row.cells {
                if let Some(ref b) = cell.bbox {
                    cell.bbox = Some(self.map_rect(b));
                }
                for span in &mut cell.spans {
                    self.map_span_origin(span);
                }
            }
        }
    }

    /// A widget's `/Rect` is a page-space rectangle, so its extents turn with
    /// the frame, unlike a rotated run's text-local ones.
    fn map_widget_span(&self, span: &mut crate::layout::TextSpan) {
        span.bbox = self.map_rect(&span.bbox);
        span.rotation_degrees = 0.0;
    }

    /// Rotated spans store text-local extents (origin, advance-along-the-run as
    /// `width`, font size as `height`) that already describe the run in its own
    /// upright frame, so only the origin moves.
    fn map_span_origin(&self, span: &mut crate::layout::TextSpan) {
        let (x, y) = self.map_point(span.bbox.x, span.bbox.y);
        span.bbox.x = x;
        span.bbox.y = y;
        span.rotation_degrees = 0.0;
    }
}

impl PdfDocument {
    /// Circular references and recursion limit errors are handled gracefully
    /// with warning messages in the output.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # let mut doc = PdfDocument::open("sample.pdf")?;
    /// let text = doc.extract_text(0)?;
    /// println!("Page 1 text: {}", text);
    /// # Ok::<(), xberg_native_pdf::error::Error>(())
    /// ```
    ///
    /// # Extract text from a page
    ///
    /// xberg-native-pdf exposes three plain-text surfaces with different strengths.
    /// Pick by document shape:
    ///
    /// - `extract_text(page)` (this method) — glyph-walk assembly with
    ///   row-aware ordering, inline table rendering, and artifact filtering.
    ///   The most discoverable default; strongest on single-column prose.
    /// - `to_plain_text(page, opts)` / `to_plain_text_all(opts)` — runs the
    ///   full pipeline (reading-order strategy incl. XY-cut). Best on
    ///   multi-column / complex layouts where reading order matters.
    /// - `to_markdown_all(opts)` then strip markup — preserves structure
    ///   (headings, lists, tables) and often scores highest on heavily
    ///   structured documents; lossiest for pure prose.
    ///
    /// No single mode wins on every PDF; when extraction quality is critical
    /// and the layout is unknown, compare `to_plain_text_all` and
    /// markdown-stripped output and keep whichever is better for your corpus.
    #[tracing::instrument(name = "pdf.extract_text", skip_all, fields(page = page_index))]
    pub fn extract_text(&self, page_index: usize) -> Result<String> {
        let options = crate::converters::ConversionOptions {
            extract_tables: true,
            ..Default::default()
        };
        let result = self.extract_text_with_options(page_index, &options);
        if let Err(error) = &result {
            crate::error::trace_failure("extract_text", error);
        }
        result
    }

    /// Extract text from a page with specific options.
    pub fn extract_text_with_options(
        &self,
        page_index: usize,
        options: &crate::converters::ConversionOptions,
    ) -> Result<String> {
        let base_spans = self.extract_spans(page_index)?;
        // Vertical CJK (tategaki, ISO 32000-1 §9.7.4.3 vertical writing mode):
        // glyphs run top-to-bottom in columns that progress right-to-left, so
        // the horizontal row-major assembler shreds the reading order. When the
        // page is geometrically vertical, read it column-major instead. ~keep
        if let Some(vertical) = Self::vertical_cjk_text(&base_spans, options) {
            return Ok(vertical);
        }
        let text = self.assemble_text_from_spans(page_index, base_spans, options, &Default::default())?;
        // Table and path recovery during assembly may have skipped work that was only cancelled. ~keep
        self.limits().check_interrupt()?;
        Ok(Self::apply_mixed_rtl_line_pass(text))
    }

    /// The page's spans in the frame the text reads in, together with the frame
    /// itself when one was applied.
    ///
    /// Every library text surface goes through this. Callers must apply
    /// `ConversionOptions` region filters BEFORE it (region rects are page-space
    /// coordinates, and the map rewrites the geometry they select against), and
    /// must map any other page-space geometry they compare these spans against,
    /// widget rectangles and detected tables included, with the returned frame.
    fn spans_in_reading_frame(
        &self,
        page_index: usize,
        spans: Vec<crate::layout::TextSpan>,
    ) -> (Vec<crate::layout::TextSpan>, Option<ReadingFrame>) {
        match self.map_dominant_rotation_into_reading_frame(page_index, spans) {
            Ok((mapped, frame)) => (mapped, Some(frame)),
            Err(original) => (original, None),
        }
    }

    /// Detected tables in the same frame as the caller's page spans.
    /// `extract_page_tables` works from page-space words and paths, so without
    /// this every ownership test between a table and the spans it renders
    /// compares two frames and the cells are emitted twice.
    fn tables_in_frame(
        mut tables: Vec<crate::structure::table_extractor::Table>,
        frame: Option<ReadingFrame>,
    ) -> Vec<crate::structure::table_extractor::Table> {
        if let Some(f) = frame {
            for t in &mut tables {
                f.map_table(t);
            }
        }
        tables
    }

    /// Widget spans in the same frame as the caller's page spans. A widget's
    /// `/Rect` is page space (ISO 32000-1:2008 §12.5.2); appending it unmapped
    /// to mapped page spans puts two frames in one vector.
    fn widget_spans_in_frame(
        &self,
        page_index: usize,
        captions: Vec<TextSpan>,
        frame: Option<ReadingFrame>,
    ) -> Vec<TextSpan> {
        let mut spans = self.extract_widget_spans(page_index);
        spans.extend(captions);
        if let Some(f) = frame {
            for s in &mut spans {
                f.map_widget_span(s);
            }
        }
        spans
    }

    /// Map a dominant-rotation page's spans into their rotated reading
    /// frame so the standard horizontal assembler applies.
    ///
    /// Returns `Ok(mapped)` when the page is unrotated (`/Rotate 0` — on
    /// rotated pages `postprocess_spans` already handles content rotation,
    ///) and at least half its non-whitespace spans share one
    /// quadrant text rotation; the mapped spans are horizontal in the
    /// frame a reader turns the page into, with `rotation_degrees` cleared
    /// so downstream passes treat them as the upright text they now are.
    /// Returns `Err(spans)` — the input unchanged — on every other page,
    /// keeping output byte-identical there.
    ///
    /// Only used for plain-text assembly, where no coordinates leak to the
    /// caller (region rects leak IN, so they are filtered out before this
    /// runs); coordinate-bearing APIs (`extract_words`) reorder in the
    /// rotated frame but report true page-space bboxes instead (see
    /// `crate::pipeline::page_reading_order`).
    fn map_dominant_rotation_into_reading_frame(
        &self,
        page_index: usize,
        spans: Vec<crate::layout::TextSpan>,
    ) -> std::result::Result<(Vec<crate::layout::TextSpan>, ReadingFrame), Vec<crate::layout::TextSpan>> {
        if self.get_page_rotation(page_index).unwrap_or(0) != 0 {
            return Err(spans);
        }
        let Some(deg) = crate::utils::dominant_rotation(&spans) else {
            return Err(spans);
        };
        // Same quadrant mapping as the word path: 90° text reads upright
        // under a /Rotate-90-style display transform, -90° under 270,
        // 180° under 180. Mirrored / free-angle runs have no frame. ~keep
        let rot = if (deg - 90.0).abs() < 0.5 {
            90
        } else if (deg - 180.0).abs() < 0.5 {
            180
        } else if (deg + 90.0).abs() < 0.5 {
            270
        } else {
            return Err(spans);
        };
        tracing::debug!(target: LOG_TARGET, "page {page_index}: dominant text rotation {deg}° — assembling text in rotated frame");
        let (llx, lly, urx, ury) = self.get_page_media_box(page_index).unwrap_or((0.0, 0.0, 612.0, 792.0));
        let frame = ReadingFrame {
            rot,
            llx,
            lly,
            w: urx - llx,
            h: ury - lly,
        };
        let mut spans = spans;
        for s in &mut spans {
            frame.map_span_origin(s);
        }
        Ok((spans, frame))
    }

    /// Assemble page text from the page's native spans **plus** caller-supplied
    /// extra spans, positioned together in a single reading-order pass.
    ///
    /// The Auto extractor uses this to drop text recovered from an image region
    /// (via OCR) into the page at the image's spatial location — so a chart
    /// caption embedded in a figure reads in its correct place rather than being
    /// appended after the whole page. The native spans are extracted and
    /// assembled exactly as [`extract_text_with_options`](Self::extract_text_with_options)
    /// would, so the native text is byte-for-byte preserved; the extra spans
    /// only add content, sorted in by their bounding box.
    // Only the unit test that pins span placement calls this, so it is
    // compiled only under `cfg(test)` (no dead code). ~keep
    #[cfg(test)]
    pub(crate) fn extract_text_with_extra_spans(
        &self,
        page_index: usize,
        extra: Vec<crate::layout::TextSpan>,
        options: &crate::converters::ConversionOptions,
    ) -> Result<String> {
        let mut base_spans = self.extract_spans(page_index)?;
        base_spans.extend(extra);
        let text = self.assemble_text_from_spans(page_index, base_spans, options, &Default::default())?;
        Ok(Self::apply_mixed_rtl_line_pass(text))
    }

    /// Returns column-major text when the page is a vertical-CJK (tategaki)
    /// layout, or `None` for every other page (so horizontal documents are
    /// byte-for-byte unchanged).
    ///
    /// Detection is purely geometric: among CJK glyph spans, count how many
    /// neighbour pairs are stacked *vertically* (same column, one glyph-height
    /// apart) versus *horizontally* (same row, one glyph-width apart). Vertical
    /// writing is declared only when CJK is the clear majority of the page and
    /// vertical adjacencies dominate horizontal ones — so horizontal CJK
    /// (Chinese/Japanese prose set left-to-right) never triggers it. Assembly
    /// then orders spans by column right-to-left (X descending, banded to the
    /// glyph width) and top-to-bottom within a column (Y descending), matching
    /// how the script is read.
    #[cfg(test)]
    pub(super) fn try_assemble_vertical_cjk(spans: &[TextSpan]) -> Option<String> {
        Self::vertical_cjk_band(spans).map(|band| Self::order_vertical_cjk(spans.iter().collect(), band))
    }

    /// The vertical-CJK reading of the spans `options` asks for, or `None` when the page is not
    /// vertical. The whole page decides that, so selecting part of a column does not change how it
    /// is read.
    fn vertical_cjk_text(spans: &[TextSpan], options: &crate::converters::ConversionOptions) -> Option<String> {
        let band = Self::vertical_cjk_band(spans)?;
        let mut selected = Self::apply_region_filters(spans.to_vec(), options);
        if !options.include_artifacts {
            selected.retain(|span| span.artifact_type.is_none());
        }
        Some(Self::order_vertical_cjk(selected.iter().collect(), band))
    }

    /// Columns right to left, `band` wide, each read top to bottom.
    fn order_vertical_cjk(mut ordered: Vec<&TextSpan>, band: f32) -> String {
        ordered.sort_by(|a, b| {
            let ca = (a.bbox.x / band).round() as i32;
            let cb = (b.bbox.x / band).round() as i32;
            cb.cmp(&ca).then(crate::utils::safe_float_cmp(b.bbox.y, a.bbox.y))
        });
        ordered.iter().map(|s| s.text.as_str()).collect()
    }

    /// The column width of a vertical-CJK page, `None` for every other page.
    fn vertical_cjk_band(spans: &[TextSpan]) -> Option<f32> {
        let cjk: Vec<&TextSpan> = spans
            .iter()
            .filter(|s| s.text.chars().any(is_vertical_text_cjk))
            .collect();
        if cjk.len() < 8 {
            return None;
        }
        let single_glyph_cjk = cjk
            .iter()
            .filter(|s| {
                let t = s.text.trim();
                t.chars().count() == 1 && t.chars().all(is_vertical_text_cjk)
            })
            .count();
        if single_glyph_cjk * 2 < cjk.len() {
            return None;
        }
        let total_chars: usize = spans
            .iter()
            .map(|s| s.text.chars().filter(|c| !c.is_whitespace()).count())
            .sum();
        let cjk_chars: usize = cjk
            .iter()
            .map(|s| s.text.chars().filter(|c| is_vertical_text_cjk(*c)).count())
            .sum();
        if total_chars == 0 || cjk_chars * 2 < total_chars {
            return None;
        }

        let mut widths: Vec<f32> = cjk.iter().map(|s| s.bbox.width).filter(|w| *w > 0.0).collect();
        if widths.is_empty() {
            return None;
        }
        widths.sort_by(|a, b| crate::utils::safe_float_cmp(*a, *b));
        let gw = widths[widths.len() / 2];

        let sample = &cjk[..cjk.len().min(250)];
        let (mut vert, mut horiz) = (0usize, 0usize);
        for (i, a) in sample.iter().enumerate() {
            let (mut best, mut bdx, mut bdy) = (f32::MAX, 0.0f32, 0.0f32);
            for (j, b) in sample.iter().enumerate() {
                if i == j {
                    continue;
                }
                let dx = a.bbox.x - b.bbox.x;
                let dy = a.bbox.y - b.bbox.y;
                let d2 = dx * dx + dy * dy;
                if d2 < best {
                    best = d2;
                    bdx = dx.abs();
                    bdy = dy.abs();
                }
            }
            if bdy > bdx {
                vert += 1;
            } else if bdx > bdy {
                horiz += 1;
            }
        }
        if vert == 0 || vert <= horiz * 2 {
            return None;
        }

        Some((gw * 0.5).max(1.0))
    }

    /// Per-line UAX #9 pass for mixed-direction lines (bidi item 4): for each
    /// output line that is confidently RTL and mixes Arabic/Hebrew with
    /// European/Arabic-Indic numerals or Latin words (e.g. a date
    /// `14 april 1434 ٤٣٤١`), give the embedded LTR sub-runs their left-to-right
    /// sublevel (UAX #9 §3.3.4) while leaving the already-logical RTL runs fixed.
    /// Gated inside `reorder_mixed_rtl_line`, so pure-RTL, pure-LTR, and
    /// non-RTL lines are returned byte-for-byte unchanged; the ASCII fast path
    /// keeps all Latin-only extraction identical.
    pub(super) fn apply_mixed_rtl_line_pass(text: String) -> String {
        if text.is_ascii() {
            return text;
        }
        text.split('\n')
            .map(crate::text::bidi::reorder_mixed_rtl_line)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Apply caller-specified region filters to a span set: drop spans matching
    /// any `exclude_regions` (under `exclude_regions_mode`), then keep only spans
    /// inside `include_region` if one is set. Exclusion runs first so it takes
    /// precedence. Shared by the plain-text, markdown, and HTML conversion paths
    /// so `ConversionOptions` region filtering behaves identically across every
    /// text surface. A no-op when neither field is set.
    fn apply_region_filters(
        base_spans: Vec<crate::layout::TextSpan>,
        options: &crate::converters::ConversionOptions,
    ) -> Vec<crate::layout::TextSpan> {
        use crate::layout::SpatialCollectionFiltering;
        let mut spans = base_spans;
        if !options.exclude_regions.is_empty() {
            spans = spans.exclude_rects(&options.exclude_regions, options.exclude_regions_mode);
        }
        if let Some((ref region, mode)) = options.include_region {
            spans = spans.filter_by_rect(region, mode);
        }
        spans
    }

    pub(super) fn assemble_text_from_spans(
        &self,
        page_index: usize,
        base_spans: Vec<crate::layout::TextSpan>,
        options: &crate::converters::ConversionOptions,
        excluded_layers: &std::collections::HashSet<String>,
    ) -> Result<String> {
        if self.is_encrypted_unreadable() {
            crate::diagnostics::diag_warn!(target: LOG_TARGET, "PDF is encrypted and could not be decrypted; returning empty text");
            return Ok(String::new());
        }

        // Before the region filters and the frame map: the captions are compared with the
        // page text as it was read. ~keep
        let captions = self.push_button_captions(page_index, excluded_layers, || base_spans.as_slice());
        let base_spans = Self::apply_region_filters(base_spans, options);
        // Table detection reads page-space words and paths, and a tagged table
        // derives its box from the spans it is given, so it runs on the
        // unmapped spans and its result moves into the frame afterwards. ~keep
        let page_tables = options.extract_tables.then(|| {
            // text_fallback=false: extract_text preserves the prior behaviour
            // where line-less pages return no tables. Only the structured-output
            // converters (to_markdown, to_html) opt in to text-only spatial fallback. ~keep
            self.extract_page_tables(page_index, &base_spans, options, false)
        });
        // Table detection drops what it cannot read, a cancelled read included. ~keep
        self.limits().check_interrupt()?;
        // Dominant text-matrix rotation (a landscape table typeset on a
        // portrait page): the row-major assembler groups lines in the
        // portrait frame and interleaves every rotated row. Assemble such
        // pages in their rotated reading frame instead — after the region
        // filters, whose rects select in page space. ~keep
        let (base_spans, reading_frame) = self.spans_in_reading_frame(page_index, base_spans);
        // Struct-tree-scope `/ActualText` is applied per branch below
        // — the structure-order assembler handles it natively via the
        // per-page action map, and the geometric branch applies the
        // raw-span applier on its own input. Pre-applying here would
        // double-process: the structure-order path would see already-
        // mutated spans and lose run-position information, dropping
        // sibling MCIDs of a nested scope (CRITICAL-1 shape). ~keep

        // Structure tree: use it for reading order only when it is trustworthy
        // per the shared predicate (§14.8.2.3.1) — the document is /Marked or
        // the catalog references a /StructTreeRoot (PDF 1.4 documents such as
        // hello_structure.pdf predate /MarkInfo but are still tagged, §14.7.1),
        // AND /MarkInfo /Suspects is not true. Suspect documents fall through to
        // the geometric `else` arm below, the spec-correct behaviour. ~keep
        let cached_tree = self.struct_tree_trustworthy();
        let widget_spans = self.widget_spans_in_frame(page_index, captions, reading_frame);

        let tables = page_tables.map_or_else(Vec::new, |t| Self::tables_in_frame(t, reading_frame));

        let mut all_spans = base_spans;
        all_spans.extend(widget_spans);

        if all_spans.is_empty() {
            let page = self.get_page_shared(page_index)?;
            let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
                offset: 0,
                reason: "Page is not a dictionary".to_string(),
            })?;
            let no_content_text = if self.page_cannot_have_text(page_dict) {
                true
            } else {
                match self.get_page_content_shared(page_index) {
                    Ok(ref content_data) => !Self::may_contain_text(content_data),
                    Err(_) => false, // Can't read content stream — be conservative ~keep
                }
            };
            if no_content_text {
                let mut text = String::new();
                self.append_non_widget_annotation_text(page_index, &mut text);
                return Ok(text);
            }
        }

        let text = if let Some(ref struct_tree) = cached_tree {
            // Build per-page traversal cache once, then O(1) lookup per page. ~keep
            self.structure_content_for(struct_tree);
            self.extract_text_structure_order_cached_with_spans(page_index, all_spans, options.include_artifacts)?
        } else {
            self.assemble_geometric_text(page_index, all_spans, &tables, options.include_artifacts)
        };

        // Annotation text is already included via annotation_content_spans() in
        // extract_spans() — do NOT call append_non_widget_annotation_text() here,
        // as that would emit every annotation a second time. ~keep

        let final_text = Self::filter_leaked_metadata(&text);

        let final_text = Self::normalize_kangxi_radicals(&final_text);

        let final_text = Self::normalize_arabic_presentation_forms(&final_text);

        let cleaned_text = crate::converters::whitespace::cleanup_plain_text(&final_text);

        // For tagged PDFs, the structure-tree traversal at line 4306 already
        // captures all table-cell content via MCIDs. Appending tables here
        // would double-emit that content (structure-tree text + table render),
        // dropping precision. For untagged PDFs, tables are inlined via
        // pending_tables above, so this block is never reached (cached_tree
        // is None → condition would be false). The block is removed. ~keep

        // UTF-8 mojibake repair: a run of Latin-1 Supplement chars
        // whose raw bytes form valid UTF-8 decoding to non-Latin-1 code
        // points is almost certainly a double-encoded non-Latin string
        // (Cyrillic, Greek, CJK, Arabic, Hebrew, …) that surfaced
        // because the producing font had no ToUnicode CMap and the
        // /Differences / AGL lookup returned the UTF-8 byte sequence
        // re-interpreted as Latin-1. Re-decode those runs in place. ~keep
        let cleaned_text = Self::repair_utf8_mojibake(&cleaned_text);

        // Drop stray spaces a producer inserted between a CJK ideograph and an
        // embedded ASCII number (e.g. "公元前 1000 年" → "公元前1000年"). ~keep
        let cleaned_text = crate::extractors::text::strip_cjk_digit_boundary_spaces(&cleaned_text);

        // Drop a space the word-break heuristic injected inside a prime-notation
        // number (e.g. "0′′ .28" / "0′′. 28" → "0′′.28"). ~keep
        let cleaned_text = crate::extractors::text::strip_prime_decimal_boundary_spaces(&cleaned_text);

        Ok(cleaned_text)
    }

    /// The page text in content (geometric) order, for an untagged or `/Suspects` document.
    fn assemble_geometric_text(
        &self,
        page_index: usize,
        all_spans: Vec<TextSpan>,
        tables: &[crate::structure::table_extractor::Table],
        include_artifacts: bool,
    ) -> String {
        // Untagged or Suspects=true PDF: use page content
        // (geometric) order. Apply struct-tree-scope `/ActualText`
        // here — the structure-order assembler above handles it
        // natively for the trustworthy branch. Suspects=true
        // documents still get their producer-supplied replacement
        // because `actualtext_index()` is decoupled from
        // `struct_tree_marked` (§14.9.4 is content replacement,
        // not a reading-order signal). ~keep
        let mut spans = all_spans;
        self.apply_actualtext_to_spans(page_index, &mut spans);

        // Exclude spans that are inside detected tables, BUT
        // preserve multi-row-spanning label columns.
        // The spatial table extractor clusters data cells into
        // table cells but does NOT emit the sparse label column
        // that sits vertically centred within each multi-row data
        // block (common on CJK lab-report reference tables like
        // WS/T 779). Those labels would otherwise be dropped
        // entirely from the output: the retain below would remove
        // them because their bbox is inside the table,
        // `table.render_text()` would not re-emit them because the
        // extractor never captured them as cells. Before running
        // the retain filter we identify these rowspan labels (same
        // heuristic `reorder_rowspan_labels` uses) and keep them in
        // the span list so `reorder_rowspan_labels` below can
        // promote them to the top of their row block. ~keep
        if !tables.is_empty() {
            Self::drop_table_cell_spans(&mut spans, tables);
        }

        Self::order_geometric_spans(&mut spans, tables);

        // Drop content marked /Artifact (PDF Spec ISO 32000-1:2008
        // §14.8.2.2 — headers, footers, page numbers, decorations) —
        // unless the caller opted in via `options.include_artifacts`
        // (default true). Untagged-PDF running-header detection
        // runs at document level and feeds the same artifact_type flag. ~keep
        if !include_artifacts {
            spans.retain(|s| s.artifact_type.is_none());
        }

        Self::reverse_rtl_visual_order_runs(&mut spans);

        spans.retain(|s| {
            s.bbox.x.is_finite()
                && s.bbox.y.is_finite()
                && s.bbox.width.is_finite()
                && s.bbox.height.is_finite()
                && s.font_size.is_finite()
        });

        // as isolated fragments interleaved with other spans (pdfa_004).
        Self::merge_sub_superscript_spans(&mut spans);

        Self::join_spans_with_tables(&spans, tables)
    }

    /// Removes the spans a detected table renders itself, keeping the labels no cell captured.
    fn drop_table_cell_spans(spans: &mut Vec<TextSpan>, tables: &[crate::structure::table_extractor::Table]) {
        // Absorb floating-point accumulation error in the
        // difference between a span's directly-computed
        // bbox.right (origin + width, small accumulation)
        // and a table bbox.right (min/max reduction across
        // many cell edges, larger accumulation). Without
        // this slack, a span whose real geometry is inside
        // the table by construction but whose f32 right-edge
        // exceeds the table's f32 right-edge by ~0.01–0.05pt
        // gets wrongly kept in the flow stream, producing
        // duplicated output. 0.1pt is well below any
        // visually meaningful PDF layout distance. ~keep
        const RETAIN_TOLERANCE: f32 = 0.1;

        // Build the set of cell text strings that every detected
        // table will render via `table.render_text()`. Labels
        // whose exact text already appears as a cell in some
        // table are already covered by the inline-table flush
        // below, so we must NOT also preserve them in the flow
        // span list (it would produce duplicate output). ~keep
        let mut table_cell_texts: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for t in tables {
            for row in &t.rows {
                for cell in &row.cells {
                    let trimmed = cell.text.trim();
                    if !trimmed.is_empty() {
                        table_cell_texts.insert(trimmed);
                    }
                }
            }
        }

        // For tagged PDFs, collect the MCIDs that are actually owned by
        // table cells. When a span's MCID is NOT in this set, the span is
        // NOT part of the table even if it lies inside the table's bbox
        // (e.g. a paragraph physically adjacent to a table that was tagged
        // as a sibling <P> element, not as a <TD>). Filtering such spans
        // by bbox alone would silently drop real content.
        // Falls back to bbox-only filtering when no MCIDs are present
        // (untagged PDFs or spatial-detection tables).
        // Only tables with a bbox reach the inline flush below; a
        // cell of an unflushed table renders nowhere and must not
        // absorb anything — whether ownership is decided by MCID or
        // by geometry. ~keep
        let table_cell_mcids = TableCellMcids::of(tables);
        // Flatten every flushed cell once (bbox plus the cell, whose
        // text and member spans drive the ownership test below) and
        // index it into coarse y-bands, so the per-span containment
        // test below scans only the cells in the span's y-band
        // instead of every cell on the page (was O(spans x cells) on
        // untagged table pages). A cell that contains a span
        // necessarily shares the span's y-band, so this is
        // byte-identical to the full scan. ~keep
        let flushed_cells: Vec<(crate::geometry::Rect, &crate::structure::table_extractor::TableCell)> = tables
            .iter()
            .filter(|t| t.bbox.is_some())
            .flat_map(|t| {
                t.rows
                    .iter()
                    .flat_map(|r| r.cells.iter().filter_map(|c| c.bbox.map(|b| (b, c))))
            })
            .collect();
        // Same-text cell lookup for the fallback path: a span that no
        // cell bbox contains can still be absorbed by a cell whose
        // exact text it carries, as long as that cell's budget is
        // untouched. ~keep
        let mut cell_text_index: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
        for (ci, (_, c)) in flushed_cells.iter().enumerate() {
            let text = c.text.trim();
            if !text.is_empty() {
                cell_text_index.entry(text).or_default().push(ci);
            }
        }
        const CELL_Y_BIN: f32 = 18.0;
        let cell_bin = |y: f32| (y / CELL_Y_BIN).floor() as i32;
        let mut cell_y_index = CellBands::default();
        for (ci, (b, _)) in flushed_cells.iter().enumerate() {
            cell_y_index.insert(ci, cell_bin(b.y), cell_bin(b.y + b.height));
        }
        // Per-cell token budgets. `render_text()` emits each cell's
        // content exactly once, so a cell can absorb dropped spans
        // totalling at most the material it was built from. Bbox
        // containment alone cannot decide a drop: a rowspan-merged
        // cell's bbox can cover far more spans than its text was
        // built from (a schedule column's tall cell covering
        // hundreds of repeated marks while holding six lines of
        // them), and an empty cell re-emits nothing at all (a value
        // column without row rules becomes one tall empty cell whose
        // bbox swallows every figure in the column). A span leaves
        // the flow only by consuming its tokens from a covering
        // cell's budget — the fragment-level form of the same rule
        // the text fallback needs: membership cannot see
        // multiplicity.
        //
        // Budgets are denominated in the cell's member-span tokens,
        // not its rendered text: the cell builders rewrite text
        // while joining spans (sub-em gaps and CJK/fullwidth pairs
        // glue two spans with no separator, column-spanning decimals
        // split "12.11" into "12 11"), so the rendered text is not a
        // token superset of the spans the cell was built from. The
        // member spans are, by construction — they are clones of the
        // same flow spans this filter walks. A cell recorded without
        // member spans falls back to its rendered text. ~keep
        let mut cell_remaining: Vec<std::collections::HashMap<&str, usize>> = flushed_cells
            .iter()
            .map(|(_, c)| {
                let mut m = std::collections::HashMap::new();
                if c.spans.is_empty() {
                    for tok in c.text.split_whitespace() {
                        *m.entry(tok).or_insert(0) += 1;
                    }
                } else {
                    for sp in &c.spans {
                        for tok in sp.text.split_whitespace() {
                            *m.entry(tok).or_insert(0) += 1;
                        }
                    }
                }
                m
            })
            .collect();
        let preserved_label_indices: std::collections::HashSet<usize> = Self::identify_multi_row_labels(spans)
            .into_iter()
            .filter(|&idx| {
                // Only preserve labels whose text is NOT
                // already emitted by any table's
                // `render_text()`. This is what makes the
                // fix safe on pages where the spatial
                // extractor captured the sparse label
                // column as cells — we let the table
                // render them and drop them from flow.
                // On pages like WS/T 779 where the label
                // column is a genuine multi-row-spanning
                // column that the extractor did NOT
                // capture, the set is empty and every
                // identified label stays in flow where
                // `reorder_rowspan_labels` below can
                // promote it. ~keep
                let t = spans[idx].text.trim();
                !t.is_empty() && !table_cell_texts.contains(t)
            })
            .collect();

        // One pass covers both cases: with no preserved labels the
        // index test is simply never true.
        //
        // A cell-covered span leaves the flow by consuming its tokens
        // from the covering cell's budget. A text-fallback span
        // (matching a cell's exact text without lying inside any cell
        // — the ascent-overshoot geometry the fallback exists for)
        // claims a same-text cell whose budget is still whole. Both
        // paths draw on the SAME per-cell budgets, so a cell that
        // absorbed its own spans cannot also be claimed from a
        // distance: with split accounting, a page carrying one
        // repeated label per row dropped three spans against two
        // rendering cells.
        //
        // Once every cell that could absorb a text is spoken for,
        // further spans matching it stay in the flow, because
        // `render_text()` will not emit them again. Membership cannot
        // see multiplicity. Spans no cell can absorb stay in the
        // flow: better to duplicate than to silently drop. ~keep
        let mut kept: Vec<crate::layout::TextSpan> = Vec::with_capacity(spans.len());
        for (i, s) in spans.drain(..).enumerate() {
            if preserved_label_indices.contains(&i) {
                kept.push(s);
                continue;
            }
            if !table_cell_mcids.is_empty() {
                // Tagged PDF: MCID decides ownership precisely. A span
                // with no MCID (widget/annotation) stays in flow —
                // better to duplicate than to silently drop. ~keep
                if table_cell_mcids.owns(&s, RETAIN_TOLERANCE) {
                    continue;
                }
                kept.push(s);
                continue;
            }
            // Inner scope: every borrow of `s.text` ends before the
            // span is moved into `kept`. ~keep
            let dropped = {
                let trimmed = s.text.trim();
                // A span rarely carries more than a few tokens; a
                // linear-scan Vec beats allocating a HashMap per span. ~keep
                let mut span_tokens: Vec<(&str, usize)> = Vec::new();
                for tok in trimmed.split_whitespace() {
                    if let Some(entry) = span_tokens.iter_mut().find(|(t, _)| *t == tok) {
                        entry.1 += 1;
                    } else {
                        span_tokens.push((tok, 1));
                    }
                }
                // Probe only the cells in the span's y-band (±1 bin
                // guards the containment tolerance). Equivalent to
                // scanning every cell. ~keep
                let slo = cell_bin(s.bbox.y).saturating_sub(1);
                let shi = cell_bin(s.bbox.y + s.bbox.height).saturating_add(1);
                let mut decided = false;
                for ci in cell_y_index.in_range(slo, shi) {
                    let (cell_bbox, _) = &flushed_cells[ci];
                    if !Self::contains_rect_with_tolerance(cell_bbox, &s.bbox, RETAIN_TOLERANCE) {
                        continue;
                    }
                    if try_consume(&mut cell_remaining[ci], &span_tokens, true) {
                        decided = true;
                        break;
                    }
                }
                if !decided {
                    let (sx0, sx1) = (s.bbox.x, s.bbox.x + s.bbox.width);
                    let mut spanned: Vec<usize> = Vec::new();
                    for ci in cell_y_index.in_range(slo, shi) {
                        let (b, _) = &flushed_cells[ci];
                        if !spanned.contains(&ci)
                            && b.y - RETAIN_TOLERANCE <= s.bbox.y
                            && s.bbox.y + s.bbox.height <= b.y + b.height + RETAIN_TOLERANCE
                            && b.x < sx1
                            && b.x + b.width > sx0
                        {
                            spanned.push(ci);
                        }
                    }
                    spanned.sort_by(|&a, &b| crate::utils::safe_float_cmp(flushed_cells[a].0.x, flushed_cells[b].0.x));
                    if spanned.len() > 1 {
                        let right = spanned
                            .iter()
                            .map(|&ci| flushed_cells[ci].0.x + flushed_cells[ci].0.width)
                            .fold(f32::MIN, f32::max);
                        if flushed_cells[spanned[0]].0.x <= sx0 + RETAIN_TOLERANCE && right >= sx1 - RETAIN_TOLERANCE {
                            decided = try_consume_across(&mut cell_remaining, &spanned, &span_tokens);
                        }
                    }
                }
                // Fallback: text-based match. The bbox check above
                // uses a tight 0.1pt tolerance and rejects spans whose
                // font ascent extends slightly above the cell's ink
                // box ("FY 15 1st Q TTL" labels in a regional airline's
                // traffic table). Require spatial proximity so body
                // text that coincidentally matches a cell's text
                // elsewhere on the page is not dropped. ~keep
                if !decided && !trimmed.is_empty() && cell_text_index.contains_key(trimmed) {
                    let near_table = tables.iter().any(|t| {
                        t.bbox.is_some_and(|tb| {
                            let cx = s.bbox.x + s.bbox.width / 2.0;
                            let cy = s.bbox.y + s.bbox.height / 2.0;
                            cx >= tb.x - RETAIN_TOLERANCE
                                && cx <= tb.x + tb.width + RETAIN_TOLERANCE
                                && cy >= tb.y - RETAIN_TOLERANCE
                                && cy <= tb.y + tb.height + RETAIN_TOLERANCE
                        })
                    });
                    if near_table {
                        for &ci in &cell_text_index[trimmed] {
                            if try_consume(&mut cell_remaining[ci], &span_tokens, false) {
                                decided = true;
                                break;
                            }
                        }
                    }
                }
                decided
            };
            if !dropped {
                kept.push(s);
            }
        }
        *spans = kept;
    }

    /// Puts the flow spans of a page in reading order.
    fn order_geometric_spans(spans: &mut Vec<TextSpan>, tables: &[crate::structure::table_extractor::Table]) {
        // Row-aware ordering: quantize Y into bands and sort band-
        // descending, then X ascending within a band. Strict Y sorting
        // would interleave cells from the same tabular row whose Y
        // values differ by typographic jitter (common in CJK layouts,
        // superscripts, and centered multi-line labels).
        //
        // Skip for multi-column pages: extract_spans() already applied
        // XY-cut column ordering. Re-sorting with row-aware would interleave
        // left/right columns line-by-line, splicing words from adjacent
        // columns into each other. A topological block order (a precede
        // relation over text blocks) handles genuine multi-region pages (a
        // two-column body/footer, a sidebar beside the body) that a flat
        // row-aware (y,x) sort interleaves. The gate (substantial, text-dense,
        // dominant side-by-side blocks) rejects single-column pages, tables,
        // TOCs and forms; it de-interleaves real two-column bodies and
        // sidebar+body layouts. topological_block_order runs unconditionally;
        // it self-gates to None unless the page has dominant side-by-side
        // text-dense blocks (see its side_by_side gate), so single-column,
        // table, and TOC pages are byte-identical.
        //
        // Item 2 (M2): first lift a narrow, sparse, body-aligned marginalia
        // rail (manuscript line numbers / a folio rail) OUT of the body, so
        // the column dispatch below sees a clean body. A rail otherwise
        // injects a spurious second corridor (disqualifying prose detection)
        // and a sparse block (defeating the topological side-by-side gate),
        // and a flat (y,x) sort then weaves its numerals into the prose. The
        // rail is re-appended at the end of the reading order after the
        // ladder, before the artifact retain. No-op (None) on ordinary pages
        // → byte-identical. ~keep
        let marginalia_trailing: Vec<crate::layout::TextSpan> = if let Some(idx) = Self::lift_marginalia_column(spans) {
            let idxset: std::collections::HashSet<usize> = idx.into_iter().collect();
            let mut keep = Vec::with_capacity(spans.len());
            let mut marg = Vec::new();
            for (i, s) in std::mem::take(spans).into_iter().enumerate() {
                if idxset.contains(&i) {
                    marg.push(s);
                } else {
                    keep.push(s);
                }
            }
            crate::layout::column_tail::sort_by_reading_order(
                &mut marg,
                |span| span.reading_order_y(),
                |span| span.bbox.x,
                |span| span.wmode != 0,
                |span| !span.text.trim().is_empty(),
            );
            *spans = keep;
            marg
        } else {
            Vec::new()
        };

        let mut topo_applied = false;
        if let Some(reordered) = Self::topological_block_order(spans) {
            *spans = reordered;
            topo_applied = true;
        }
        if topo_applied {
        } else if let Some(ordered) = Self::sidebar_body_reading_order(spans) {
            // Narrow metadata SIDEBAR + wide body (e.g. an MDPI first page
            // whose left rail carries Citation:/Received:/Accepted:/Copyright
            // furniture). The row-aware (y,x) sort otherwise threads that rail
            // INTO the body paragraphs at matching Y-bands; segregating it so
            // each region reads contiguously matches a block-based extractor
            // and stops the rail-into-body interleave. Already used by the
            // md/html/structured paths; this wires the SAME ordering into the
            // plain-text path. Tightly gated (≥30 spans, narrow sidebar with
            // ≥2 furniture labels), so it is a no-op (None) on ordinary pages. ~keep
            *spans = ordered;
        } else if let Some(gutter_x) = Self::prose_two_column_gutter(spans).or_else(|| {
            // The fallback detector is not consulted when the page's only
            // multi-column signal is a table. A data grid's own inter-column
            // gap is a real empty vertical corridor that neither half of a
            // numeric grid classifies Table/Form, so the classifier admits
            // it and every grid row is cut at that x, its right-hand cells
            // surfacing a whole column-run below their label. A grid row is
            // one reading unit (ISO 32000-1:2008 §14.8.4.3.4: TR holds its
            // TD cells). `multicol_signal_is_tabular` cannot see a right
            // column sharing bands with the left one, so a body with exactly
            // two column starts outside the tables still opens the gate.
            // `prose_two_column_gutter` is content-balance gated and keeps
            // deciding genuine two-column bodies on its own. ~keep
            (tables.is_empty()
                || !Self::multicol_signal_is_tabular(spans, tables)
                || Self::two_column_starts_outside_tables(spans, tables))
            .then(|| Self::classifier_column_gutter(spans))
            .flatten()
        }) {
            // Genuine two-column prose (content-balance gated — forms /
            // TOC / tables / figures are rejected), OR a ragged
            // reference list / dense results body that the clean corridor
            // sweep and `is_multi_column_page` MISS but the per-column region
            // classifier confirms (`classifier_column_gutter`). Both read
            // column-major with band separation: full-width rows (titles,
            // mid-body section headings, footers — spans crossing the gutter)
            // are emitted at their vertical position, between the column runs
            // around them, so they are never split across the gutter
            // (§14.8.3). This branch is tried BEFORE the single-column
            // row-aware path so a 2-column reference page (which fails
            // `is_multi_column_page`) is reordered instead of interleaved;
            // both gutter detectors return None on single-column pages, which
            // then fall through to the row-aware branch unchanged. ~keep
            Self::reorder_column_major_with_bands(spans, gutter_x);
            // NB: do NOT run reorder_same_line_runs here. The column emit
            // already orders each column by (y desc, x asc); a same-line
            // X-sort would re-merge vertically-adjacent lines whenever the
            // body leading (e.g. ~9pt) is tighter than same_line_threshold
            // (min_fs·1.2 ≈ 10.8pt), pulling a new left-margin reference
            // ahead of the previous reference's indented continuation
            // (bibliography interleave) or shattering wrapped hyphenated
            // lines in dense two-column bodies. ~keep
        } else if !Self::is_multi_column_page(spans)
            || (!tables.is_empty()
                && Self::multicol_signal_is_tabular(spans, tables)
                && !Self::two_column_starts_outside_tables(spans, tables))
        {
            // Either a genuine single-column page, OR a single-column page
            // whose only multi-column geometric signal comes from a TABLE
            // (a data grid whose column-aligned cells trip
            // `is_multi_column_page`). In the latter case the genuine
            // two-column branches (topological / prose-gutter / classifier)
            // above all declined, so the page is NOT a two-column body; the
            // multi-column false positive is purely tabular. The correct
            // reading order is then the row-aware (y desc, x asc) band sort
            // — it linearises both the surrounding prose AND the table rows.
            // Without it the page keeps raw content-stream order, which on
            // these journal pages interleaves the table's column-major cell
            // stream INTO the prose paragraph (PMC8078162 §3.1). Gated on a
            // detected table whose region accounts for the multi-column
            // signal (`multicol_signal_is_tabular`), so genuine two-column
            // pages — which the column branches catch first, and which carry
            // no page-dominating table — are unaffected. ~keep
            crate::layout::column_tail::sort_by_reading_order_tied(
                spans,
                |span| span.reading_order_y(),
                |span| span.bbox.x,
                |span| span.wmode != 0,
                |span| !span.text.trim().is_empty(),
                |a, b| a.sequence.cmp(&b.sequence),
            );

            // Only where the page has a table: the promotion reasons in table
            // terms and finds the same shape on prose, promoting display
            // equation glyphs ahead of the line they belong to. ~keep
            if !tables.is_empty() {
                Self::reorder_rowspan_labels(spans);
            }

            // Restore intra-line reading order after the row-aware band sort.
            // Off-baseline glyphs (e.g. superscripts/subscripts) can land in
            // adjacent bands and be emitted out of X order; fix that per line. ~keep
            Self::reorder_same_line_runs(spans);
        }

        // Re-append the lifted marginalia rail at the end of the body
        // reading order (Item 2 / M2). Done before the artifact retain so
        // any artifact-marked rail spans are still dropped. ~keep
        spans.extend(marginalia_trailing);
    }

    /// The text of the flow spans, with each table rendered where it starts.
    fn join_spans_with_tables(spans: &[TextSpan], tables: &[crate::structure::table_extractor::Table]) -> String {
        // Inline table insertion.
        //
        // Tables were previously rendered in a single block appended
        // at the end of the page text, after all flow spans. That
        // matches how `extract_text` historically worked but it means
        // tabular content appears far away from the prose that
        // surrounds it in reading order — on product data sheets
        // like ORAFOL 5900 the "Physical and Chemical Properties"
        // label/value rows showed up 20+ lines below the section
        // they belong to, which was perceived as
        // the content being dropped entirely.
        //
        // Instead, maintain a sorted queue of tables keyed by their
        // top-Y (the larger Y coordinate of the table's bbox, per PDF
        // user-space conventions where Y grows upward). As we walk
        // the flow spans in row-aware reading order, whenever the
        // next span's top-Y falls below the top-Y of the queue's
        // leading table, we flush that table's rendered text at
        // that point, then continue. A final pass at the end emits
        // any tables whose top-Y is below all remaining spans (or
        // that have no flow spans at all).
        //
        // Tables are emitted at most once regardless of how many
        // spans sit above them, preserving existing behaviour
        // semantics while inlining the rendering at its spatial
        // reading-order position. ~keep
        let mut pending_tables: Vec<(f32, &crate::structure::table_extractor::Table)> = tables
            .iter()
            .filter_map(|t| t.bbox.map(|b| (b.y + b.height, t)))
            .collect();
        // Sort descending by top-Y so `pop()` returns the next table
        // to emit in reading order (larger Y first). ~keep
        pending_tables.sort_by(|(a, _), (b, _)| crate::utils::safe_float_cmp(*b, *a));

        let flush_table = |text: &mut String, table: &crate::structure::table_extractor::Table| {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push('\n');
            text.push_str(&table.render_text());
            if !text.ends_with('\n') {
                text.push('\n');
            }
        };

        let mut text = String::with_capacity(spans.len() * 20);
        let mut prev_span: Option<&TextSpan> = None;

        for span in spans {
            // Flush any tables that sit above this span in PDF
            // reading order (their top-Y is greater than or equal
            // to the span's top-Y, meaning they should appear first). ~keep
            while let Some(&(table_top_y, table)) = pending_tables.last() {
                let span_top_y = span.bbox.y + span.bbox.height;
                if table_top_y >= span_top_y {
                    flush_table(&mut text, table);
                    pending_tables.pop();
                    // Reset prev_span so the flow-text glue logic
                    // doesn't try to stitch the table's rendered
                    // block together with the next flow span. ~keep
                    prev_span = None;
                } else {
                    break;
                }
            }

            if prev_span.is_some_and(|prev| Self::apply_soft_hyphen_seam(&mut text, prev, span)) {
                prev_span = Some(span);
                continue;
            }

            if let Some(prev) = prev_span {
                if Self::repeats_previous_span(prev, span) {
                    continue;
                }
                Self::push_span_separator(&mut text, prev, span);
            }

            Self::push_span_text(&mut text, span);
            prev_span = Some(span);
        }

        // Drain any tables that sit below all flow spans (or the
        // page had no flow spans at all). Without this final
        // pass they would be silently dropped now that the
        // end-of-page `for table in tables` block has been
        // removed. ~keep
        while let Some((_, table)) = pending_tables.pop() {
            flush_table(&mut text, table);
        }
        text
    }

    /// Whether `span` repeats `prev`: the same text, geometrically inside it. Distinct lines that
    /// only overlap, as small Tm-scaled offsets make them, are not repeats.
    fn repeats_previous_span(prev: &TextSpan, span: &TextSpan) -> bool {
        let prev_end_x = prev.bbox.x + prev.bbox.width;
        let span_end_x = span.bbox.x + span.bbox.width;
        let line_reach = TextExtractor::same_line_reach(span, span.bbox.height);
        (prev.bbox.y - span.bbox.y).abs() < line_reach
            && TextExtractor::same_direction(prev.rotation_degrees, span.rotation_degrees)
            && span.bbox.x >= prev.bbox.x - 0.5
            && span_end_x <= prev_end_x + 0.5
            && span.text == prev.text
    }

    /// Appends to `text` the space or line breaks that separate `span` from `prev`, if any.
    fn push_span_separator(text: &mut String, prev: &TextSpan, span: &TextSpan) {
        let prev_end_x = prev.bbox.x + prev.bbox.width;
        let span_end_x = span.bbox.x + span.bbox.width;
        let y_diff = (prev.bbox.y - span.bbox.y).abs();
        let gap = span.bbox.x - prev_end_x;
        let delta_x = span.bbox.x - prev.bbox.x;

        // Korean mid-eojeol soft wrap (SEG-KO): keep a Hangul word whole
        // when it wrapped mid-syllable. The wrap surfaces either as a
        // y-line break OR (when the two halves share a baseline band) as a
        // large backward X jump, so it is gated at each break site below. ~keep
        let hangul_midword_wrap = Self::hangul_midword_line_wrap(text, prev, span);
        // A blank run is on no axis: its `rotation_degrees` records
        // the matrix in force, not evidence about the page, and a
        // rotated watermark scatters blanks across the rows it
        // crosses. Only two inked runs on different writing axes
        // are not one line (ISO 32000-1:2008 §9.4.4); the gap
        // arithmetic below reads an axis-aligned `bbox.width` and
        // cannot see it. ~keep
        let both_carry_ink = !prev.text.trim().is_empty() && !span.text.trim().is_empty();
        if both_carry_ink && (prev.rotation_degrees - span.rotation_degrees).abs() > 0.5 {
            // `dehyphenate_line_breaks` rejoins `<lowercase>-` across
            // a single line break; a run on another axis is never the
            // continuation of a hyphenated word, so end the paragraph
            // rather than the line. ~keep
            let ends_on_a_wrap_hyphen = {
                let t = text.trim_end_matches([' ', '\t']);
                let mut back = t.chars().rev();
                back.next() == Some('-') && back.next().is_some_and(|c| c.is_ascii_lowercase())
            };
            if !text.ends_with('\n') {
                text.push('\n');
            }
            if ends_on_a_wrap_hyphen && !text.ends_with("\n\n") {
                text.push('\n');
            }
        } else if y_diff > Self::same_line_threshold(prev, span) {
            let font_size = prev.font_size.max(span.font_size).max(10.0);
            let line_height = font_size * 1.2;
            let num_breaks = (y_diff / line_height).round() as usize;
            if !(hangul_midword_wrap && num_breaks == 1) {
                for _ in 0..num_breaks.clamp(1, 3) {
                    text.push('\n');
                }
            }
        } else if gap < -1.0 {
            let fs = span.font_size.max(prev.font_size).max(6.0);
            if gap < -(fs * 20.0) {
                if !hangul_midword_wrap && !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if delta_x < -fs * 3.0 {
                // Same visual line, but the current span starts well to the LEFT of the
                // previous span's start — i.e., the upstream ordering is non-monotonic in X.
                // This commonly occurs with multi-column layouts or XY-cut artifacts where
                // spans from different visual rows fall within the same Y tolerance band
                // (see `same_line_threshold`).
                //
                // Without inserting a separator, these spans would be concatenated
                // (e.g. `instancesinstancesinstances` from adjacent table headers).
                // Treat this backward X jump as a logical break and emit a newline.
                // ~keep
                if !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if gap < -fs * 3.0 && y_diff > fs * 0.5 && delta_x <= fs * 0.5 {
                // Soft-wrapped next line (carriage return). Three
                // signals must coincide so inline math/super-scripts
                // and chart labels are NOT mistaken for a wrap:
                //   • `gap < -fs*3` — the previous span ended far to
                //     the RIGHT of where this one starts, i.e. the
                //     line filled and wrapped (adjacent math glyphs
                //     have a near-zero gap, so they are excluded);
                //   • `y_diff > fs*0.5` — a real baseline drop (a
                //     super/sub-script shift is smaller);
                //   • `delta_x <= fs*0.5` — it returned to ~the line's
                //     left margin.
                // Its leading sits UNDER `same_line_threshold`
                // (single-spaced body at ~1.0 em vs the 1.2 em
                // threshold) so the y-newline branch above never
                // fired, leaving the line-final and line-initial words
                // glued together. A line break encodes no space (ISO
                // 32000 §9.4.2 — positioning is geometric); synthesize
                // one as a newline, which the downstream join /
                // `normalize_text` collapses to a space and
                // de-hyphenates. ~keep
                if !hangul_midword_wrap && !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if y_diff > 1.0
                && delta_x <= 0.5
                && gap < -fs
                && !prev.rtl_draw_logical
                && !span.rtl_draw_logical
                && !crate::text::bidi::looks_rtl(&prev.text)
                && !crate::text::bidi::looks_rtl(&span.text)
            {
                // Backtracking span with a real baseline offset,
                // under the soft-wrap thresholds above: displayed
                // math draws a fraction's denominator AFTER the
                // relation sign that follows the numerator, so
                // the next span starts at-or-left-of the previous
                // span's ORIGIN with an overlap far beyond
                // kerning (a denominator sits ~2 em back at a
                // ~0.3 em baseline offset; stacked column cells
                // land at delta_x ≈ 0 a row-pitch down). Bare
                // concatenation fused these into tokens like
                // "=dt" — break the line instead. Same-baseline
                // kerned runs (y_diff ≈ 0) and forward-advancing
                // subscripts (gap > -1 em) never reach here. ~keep
                if !hangul_midword_wrap && !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if prev.font_name != span.font_name
                && span_end_x > prev_end_x + 0.5
                && !text.ends_with(' ')
                && !text.ends_with('\n')
            {
                text.push(' ');
            } else if delta_x > fs * 1.5
                && !text.ends_with(' ')
                && !text.ends_with('\n')
                && !Self::is_reliable_kerning_overlap(prev, span, gap)
            {
                // Inflated-width overlap recovery.
                // A negative raw gap here usually comes from a
                // font whose `/Widths` array is missing
                // `FontInfo::new` fell back to the 550/1000-em
                // constant, which over-reports each glyph's
                // advance and drags `prev_end_x` past the real
                // start of the next span. When the two spans'
                // actual origins (`delta_x`) are separated by
                // more than 1.5 em, they cannot both belong to
                // the same word — the overlap is a width-table
                // artifact, not real kerning — so insert a
                // space to preserve the word boundary. This
                // rescues cases like "STATION" + "FREEDOM"
                // "UTILIZATION" + "CONFERENCE" in the NASA
                // Apollo report header where raw gaps of
                // -1.75 pt and -12.75 pt sit alongside
                // delta_x values of 56 pt and 78 pt. ~keep
                text.push(' ');
            } else if y_diff > 1.0
                && gap < -fs
                && (span_end_x - prev_end_x).abs() <= fs / 12.0
                && !prev.rtl_draw_logical
                && !span.rtl_draw_logical
                && !crate::text::bidi::looks_rtl(&prev.text)
                && !crate::text::bidi::looks_rtl(&span.text)
            {
                // Right-aligned column stack. The backtracking arm
                // above only reaches stacks that share a LEFT edge
                // (delta_x ≈ 0); a right-aligned numeric column
                // shares its RIGHT edge instead, so a shorter
                // successor starts further right by the width
                // difference — the one band no arm above tests. A
                // row pitch under `same_line_threshold` then fused
                // figures from consecutive rows ("22,796" + "3,052"
                // → "22,7963,052"). Coincident right edges plus a
                // full-em backward gap at a real baseline offset is
                // the stack signature. The right-edge tolerance
                // is a twelfth of the font size: the calibration
                // column right-aligns its negative rows 0.371 pt
                // left of its positive ones at 6 pt (0.062 em),
                // and fs/12 (0.083 em) covers that with margin
                // while reproducing the validated 0.5 pt band at
                // the calibration size. Wider em-fractions sweep
                // in coincidental ragged-edge alignments (a
                // half-advance band separated twenty times the
                // measured column population). Placed last, so it
                // can only add a separator where none is emitted
                // today. ~keep
                if !hangul_midword_wrap && !text.ends_with('\n') {
                    text.push('\n');
                }
            } else if gap < -fs * 3.0
                && delta_x.abs() <= fs * 0.5
                && !hangul_midword_wrap
                && !prev.rtl_draw_logical
                && !span.rtl_draw_logical
                && !text.ends_with(' ')
                && !text.ends_with('\n')
            {
                // Two runs over the same extent from the same
                // origin: a second line drawn in the same place
                // (overlaid labels, a stamped duplicate), neither
                // kerning nor a wrap. Superscripts advance forward,
                // kerning overlaps stay above -fs, and a fraction
                // denominator sits ~2 em back. ~keep
                text.push('\n');
            }
        } else if y_diff >= prev.font_size.max(span.font_size).max(1.0)
            && gap < FORWARD_GAP_K * prev.font_size.max(span.font_size).max(1.0)
        {
            // Stacked lines one em or more apart: `same_line_threshold`
            // admits 1.2x the smaller font, and stacked labels that
            // start at or right of the line above have a ~0 gap that
            // no arm above separates ("Latency" over "Efficiency").
            // One em bounds it: a superscript shift is smaller. ~keep
            if !text.ends_with('\n') {
                text.push('\n');
            }
        } else if y_diff > 2.0 && gap > FORWARD_GAP_K * prev.font_size.max(span.font_size).max(1.0) {
            // Forward-gap guard: pairs newly admitted to same-line
            // handling by the widened threshold get a column/field-
            // boundary check against FORWARD_GAP_K * max(fs).
            // the constant's doc comment for calibration notes. ~keep
            if !text.ends_with('\n') {
                text.push('\n');
            }
        } else if prev.font_name != span.font_name
            && gap > 0.5
            && gap < prev.font_size.max(span.font_size).max(6.0) * 3.0
            && !text.ends_with(' ')
            && !text.ends_with('\n')
        {
            // Same-line font transition with a meaningful
            // positive gap. Cross-font runs that survive the
            // upstream `cross_font_word_glue` merge (i.e.
            // both sides are multi-char) are word boundaries
            // even when the gap is too small for the generic
            // `should_insert_space` threshold (0.15 × fs) —
            // e.g. roman → italic transitions in academic
            // paper headers sit at ~2.7 pt at 10.9 pt body. ~keep
            text.push(' ');
        } else if Self::should_insert_space(prev, span)
            || Self::numeric_labels_have_ink_gap(prev, span, gap)
            || Self::offset_numeric_labels_need_space(prev, span, gap)
        {
            text.push(' ');
        } else {
            let fs = span.font_size.max(prev.font_size).max(6.0);
            if gap > fs * 3.0 {
                text.push('\n');
            }
        }
    }

    /// The advance box can hide a word-sized gap between separately drawn numeric labels.
    fn numeric_labels_have_ink_gap(previous: &TextSpan, next: &TextSpan, advance_gap: f32) -> bool {
        let is_label = |span: &TextSpan| {
            span.wmode == 0
                && span.rotation_degrees == 0.0
                && span.text_rise == 0.0
                && !span.rtl_draw_logical
                && !span.mirrored
                && span.text.len() > 1
                && span.text.bytes().all(|byte| byte.is_ascii_digit())
        };
        if advance_gap <= 0.0
            || previous.font_size <= 0.0
            || previous.bbox.y != next.bbox.y
            || previous.font_size != next.font_size
            || !is_label(previous)
            || !is_label(next)
        {
            return false;
        }
        let (Some((left_start, left_end)), Some((right_start, right_end))) =
            (previous.ink_x_range(), next.ink_x_range())
        else {
            return false;
        };
        let Some(tracking) = Self::last_digit_tracking(previous) else {
            return false;
        };
        left_start < left_end
            && right_start < right_end
            && right_start - left_end - tracking > previous.font_size.max(1.0) * 0.15
    }

    /// Reconciling draw order can put two numeric labels next to each other even when
    /// their baselines differ slightly and the advance gap alone looks like tracking. ~keep
    fn offset_numeric_labels_need_space(previous: &TextSpan, next: &TextSpan, advance_gap: f32) -> bool {
        let same_axes = |span: &TextSpan| {
            span.wmode == 0
                && span.rotation_degrees == 0.0
                && span.text_rise == 0.0
                && !span.rtl_draw_logical
                && !span.mirrored
                && !span.sheared
        };
        let font_size = previous.font_size;
        let baseline_delta = (previous.bbox.y - next.bbox.y).abs();
        let same_stream = previous.mcid_scope.is_some() && previous.mcid_scope == next.mcid_scope;
        // Sequence records span order, not a text-show identity. Keep consecutive spans
        // on the ordinary path, where two shows may still be one number. ~keep
        let consecutive = previous.sequence == next.sequence || previous.sequence.checked_add(1) == Some(next.sequence);
        if !advance_gap.is_finite()
            || advance_gap <= 0.0
            || !font_size.is_finite()
            || font_size <= 0.0
            || font_size != next.font_size
            || !baseline_delta.is_finite()
            || baseline_delta == 0.0
            || baseline_delta > font_size / 16.0
            || previous.font_name != next.font_name
            || !same_stream
            || consecutive
            || previous.mcid.is_some()
            || next.mcid.is_some()
            || !same_axes(previous)
            || !same_axes(next)
        {
            return false;
        }
        Self::offset_numeric_gap_exceeds_tracking(previous, next, font_size).unwrap_or(false)
    }

    fn offset_numeric_gap_exceeds_tracking(previous: &TextSpan, next: &TextSpan, font_size: f32) -> Option<bool> {
        let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        let mut words = previous.text.split_ascii_whitespace();
        let suffix = words.next_back()?;
        let mixed_left = suffix.len() != previous.text.len();
        let numeric_suffix =
            !mixed_left || (previous.text.ends_with(suffix) && words.clone().next().is_some() && words.all(digits));
        if !numeric_suffix || suffix.len() < 2 || !digits(suffix) || next.text.len() < 2 || !digits(&next.text) {
            return None;
        }

        let right_tracking = Self::edge_digit_spacing(next, 0)?;
        let suffix_spacing = previous.terminal_digit_spacing();
        let left_tracking = match Self::edge_digit_spacing(previous, previous.text.len() - 2)
            .or_else(|| suffix_spacing.map(|(pair, _)| pair))
        {
            Some(gap) => gap,
            // A preceding numeric token already establishes a boundary before this suffix.
            // Without its glyph measurements, require zero explicit tracking on the left. ~keep
            None if mixed_left && previous.char_spacing == 0.0 => right_tracking,
            None => return None,
        };
        let tight_spacing = font_size / 32.0;
        if left_tracking.abs() > tight_spacing || right_tracking.abs() > tight_spacing {
            return None;
        }
        let trailing_tracking = suffix_spacing
            .map(|(_, trailing)| trailing)
            .or_else(|| Self::last_digit_tracking(previous))?;
        let tracking = left_tracking.max(right_tracking).max(trailing_tracking);
        let (left_start, left_end) = previous.ink_x_range()?;
        let (right_start, right_end) = next.ink_x_range()?;
        Some(left_start < left_end && right_start < right_end && right_start - left_end - tracking > font_size / 16.0)
    }

    fn edge_digit_spacing(span: &TextSpan, index: usize) -> Option<f32> {
        let widths = span.glyph_widths()?;
        if widths.len() != span.text.len() || span.char_x_offsets.len() != span.text.len() {
            return None;
        }
        let left = span.char_x_offsets[index];
        let right = span.char_x_offsets[index + 1];
        let glyph_width = widths[index];
        let within_span = left >= span.bbox.x - 0.5 && right <= span.bbox.x + span.bbox.width + 0.5;
        (within_span && left < right && glyph_width.is_finite() && glyph_width > 0.0)
            .then_some(right - left - glyph_width)
    }

    fn last_digit_tracking(span: &TextSpan) -> Option<f32> {
        if span.char_spacing > 0.0 {
            let glyph_widths = span.glyph_widths()?;
            if glyph_widths.len() != span.text.len() || span.char_widths.len() != span.text.len() {
                return None;
            }
            // Compare advances measured in page units, not the raw Tc in text space. ~keep
            let tracking = span.char_widths.last()? - glyph_widths.last()?;
            return tracking.is_finite().then_some(tracking.max(0.0));
        }
        Some(0.0)
    }

    /// Walk `input` and repair runs of Latin-1 Supplement characters
    /// whose raw byte values form a valid UTF-8 sequence whose decoded
    /// codepoints include at least one non-Latin-1 character.
    ///
    /// This undoes the most common shape of "Cyrillic served as
    /// Latin-1" mojibake that surfaces on PDFs whose fonts have no
    /// ToUnicode CMap. The decoded-codepoint gate (≥ U+0100 somewhere
    /// in the decoded run) ensures genuine Latin-1 content like
    /// "Résumé" — which also decodes as valid UTF-8 but stays entirely
    /// within U+0000..U+00FF — is left alone.
    fn repair_utf8_mojibake(input: &str) -> String {
        // Fast-path: if the string contains no Latin-1 Supplement codepoints
        // (U+0080..=U+00FF), there is nothing to repair. This avoids the
        // O(n) `Vec<char>` allocation on every ASCII-only page. ~keep
        if !input.chars().any(|c| matches!(c as u32, 0x80..=0xFF)) {
            return input.to_string();
        }
        let mut out = String::with_capacity(input.len());
        let chars: Vec<char> = input.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let mut j = i;
            while j < chars.len() && (0x80..=0xFF).contains(&(chars[j] as u32)) {
                j += 1;
            }
            if j == i {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            // Only the run's valid UTF-8 tail can decode, and it is found in one pass: retrying
            // every start position is quadratic in a long run. ~keep
            let bytes: Vec<u8> = chars[i..j].iter().map(|&c| c as u8).collect();
            let tail = match bytes.utf8_chunks().last() {
                Some(chunk) if chunk.invalid().is_empty() => chunk.valid(),
                _ => "",
            };
            if tail.chars().any(|c| c as u32 > 0xFF) {
                out.extend(&chars[i..j - tail.len()]);
                out.push_str(tail);
            } else {
                out.extend(&chars[i..j]);
            }
            i = j;
        }
        out
    }

    /// Extract text from all pages of the document.
    ///
    /// Concatenates text from every page, separated by form feed characters (`\x0c`).
    /// This is a convenience method equivalent to calling `extract_text()` for each page.
    ///
    /// # Returns
    ///
    /// The combined text from all pages.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("paper.pdf")?;
    /// let all_text = doc.extract_all_text()?;
    /// println!("Full document: {} chars", all_text.len());
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_all_text(&self) -> Result<String> {
        let num_pages = self.page_count()?;
        let mut result = String::new();

        for i in 0..num_pages {
            if i > 0 {
                result.push('\x0c');
            }
            match self.extract_text(i) {
                Ok(text) => result.push_str(&text),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    crate::diagnostics::diag_warn!(target: LOG_TARGET,
                        page_index = i,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "failed to extract text from page"
                    );
                }
            }
        }

        Ok(result)
    }
}

// The detector runs on `extract_words` output, so a budget
// token can itself be a glued compound of several flow spans
// drawn with no gap ("12,3" + "45" -> "12,345"). A contained
// span may therefore consume a substring of one budget
// token; the unmatched remainder returns to the budget so
// the sibling fragments can follow. Absorption stays bounded
// by the material the cell was built from. The text-fallback
// path keeps whole-token matching: it has no containment
// evidence, so fragments would let distant same-substring
// text vanish. ~keep
fn take_one(work: &mut std::collections::HashMap<&str, usize>, tok: &str, allow_fragment: bool) -> bool {
    if let Some(r) = work.get_mut(tok)
        && *r > 0
    {
        *r -= 1;
        return true;
    }
    if !allow_fragment {
        return false;
    }
    // Shortest host wins: splits are deterministic (HashMap
    // iteration order is not) and minimal. ~keep
    let Some(host) = work
        .iter()
        .filter(|(k, n)| **n > 0 && k.len() > tok.len() && k.contains(tok))
        .map(|(k, _)| *k)
        .min_by_key(|k| (k.len(), *k))
    else {
        return false;
    };
    *work.get_mut(host).unwrap() -= 1;
    let start = host.find(tok).unwrap();
    let before = &host[..start];
    let after = &host[start + tok.len()..];
    if !before.is_empty() {
        *work.entry(before).or_insert(0) += 1;
    }
    if !after.is_empty() {
        *work.entry(after).or_insert(0) += 1;
    }
    true
}

// How many times this thread entered `take_concatenation`'s cover search, so a test can bound the search
// without timing it. ~keep
#[cfg(test)]
thread_local! {
    static COVER_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// The search is exponential when several budget tokens tile the same text
// ({"a": 40, "aa": 40} against "aaaa...z"), so it is capped: past the cap
// the span is not a concatenation and stays in flow. ~keep
const COVER_STEP_LIMIT: usize = 10_000;

// The mirror of `take_one`'s containment case: one span token
// may be the concatenation of several budget tokens. Word
// clustering and the flow assembler split at different
// distances, so a cell yielding {"abc", "def"} faces a flow
// span "abcdef" that no single budget token contains. Consumes
// the covering sequence only when the whole token is covered
// exactly, so nothing is spent on a partial match. ~keep
fn take_concatenation(work: &mut std::collections::HashMap<&str, usize>, tok: &str) -> bool {
    // Longest available prefix first, ties by text: HashMap
    // iteration order is not stable and this decides what the
    // page emits. ~keep
    fn cover<'a>(work: &mut std::collections::HashMap<&'a str, usize>, rest: &str, steps: &mut usize) -> bool {
        #[cfg(test)]
        COVER_CALLS.set(COVER_CALLS.get() + 1);
        if rest.is_empty() {
            return true;
        }
        if *steps == 0 {
            return false;
        }
        *steps -= 1;
        let mut candidates: Vec<&'a str> = work
            .iter()
            .filter(|(k, n)| **n > 0 && !k.is_empty() && rest.starts_with(**k))
            .map(|(k, _)| *k)
            .collect();
        candidates.sort_by_key(|k| (std::cmp::Reverse(k.len()), *k));
        for cand in candidates {
            if let Some(slot) = work.get_mut(cand) {
                *slot -= 1;
            }
            if cover(work, &rest[cand.len()..], steps) {
                return true;
            }
            *work.entry(cand).or_insert(0) += 1;
        }
        false
    }

    cover(work, tok, &mut COVER_STEP_LIMIT.clone())
}
// Test plus decrement, in one place so the containment and
// text-fallback paths cannot drift apart — they must draw on
// the SAME accounting. All-or-nothing: a span either fits
// the cell's remaining budget whole or leaves it untouched. ~keep
fn try_consume(
    remaining: &mut std::collections::HashMap<&str, usize>,
    span_tokens: &[(&str, usize)],
    allow_fragment: bool,
) -> bool {
    let mut work = remaining.clone();
    for (tok, n) in span_tokens {
        for _ in 0..*n {
            if !take_one(&mut work, tok, allow_fragment) && !(allow_fragment && take_concatenation(&mut work, tok)) {
                return false;
            }
        }
    }
    *remaining = work;
    true
}

// A flow span can run across a column rule and so lie inside no
// single cell (one text run drawn cell after cell on a row).
// Such a span is absorbed from the pooled budgets of the cells
// it covers, so the table's rendering stays the only copy.
// Spending is leftmost-first and a fragment remainder returns
// to the cell whose token it was split from, so the pool is conserved. ~keep
fn try_consume_across<'a>(
    remaining: &mut [std::collections::HashMap<&'a str, usize>],
    cells: &[usize],
    span_tokens: &[(&str, usize)],
) -> bool {
    let mut pooled: std::collections::HashMap<&'a str, usize> = std::collections::HashMap::new();
    for &ci in cells {
        for (tok, n) in &remaining[ci] {
            *pooled.entry(*tok).or_insert(0) += n;
        }
    }
    let before = pooled.clone();
    if !try_consume(&mut pooled, span_tokens, true) {
        return false;
    }
    let mut spent_from: Vec<(usize, &'a str)> = Vec::new();
    for (tok, was) in &before {
        let mut spend = was.saturating_sub(pooled.get(tok).copied().unwrap_or(0));
        for &ci in cells {
            if spend == 0 {
                break;
            }
            if let Some(left) = remaining[ci].get_mut(tok) {
                let taken = (*left).min(spend);
                if taken > 0 {
                    spent_from.push((ci, *tok));
                }
                *left -= taken;
                spend -= taken;
            }
        }
    }
    for (tok, now) in &pooled {
        let was = before.get(tok).copied().unwrap_or(0);
        if *now > was {
            let owner = spent_from
                .iter()
                .filter(|(_, host)| host.len() > tok.len() && host.contains(*tok))
                .map(|(ci, _)| *ci)
                .min()
                .unwrap_or(cells[0]);
            *remaining[owner].entry(*tok).or_insert(0) += *now - was;
        }
    }
    true
}

/// The MCIDs the flushed tables' cells hold, each with the box of its table and the content stream
/// it was read from, when the cell records one. An MCID is a number local to one content stream and
/// producers reuse it, so the number alone does not put a span in a table. ~keep
struct TableCellMcids(
    std::collections::HashMap<u32, Vec<(crate::geometry::Rect, Option<crate::structure::McidScope>)>>,
);

impl TableCellMcids {
    fn of(tables: &[crate::structure::table_extractor::Table]) -> Self {
        let mut owners = Self(Default::default());
        for table in tables {
            let Some(bbox) = table.bbox else { continue };
            for cell in table.rows.iter().flat_map(|row| &row.cells) {
                if cell.spans.is_empty() {
                    for &mcid in &cell.mcids {
                        owners.insert(mcid, (bbox, None));
                    }
                }
                for span in &cell.spans {
                    if let Some(mcid) = span.mcid.filter(|mcid| cell.mcids.contains(mcid)) {
                        owners.insert(mcid, (bbox, span.mcid_scope.clone()));
                    }
                }
            }
        }
        owners
    }

    fn insert(&mut self, mcid: u32, owner: (crate::geometry::Rect, Option<crate::structure::McidScope>)) {
        let owners = self.0.entry(mcid).or_default();
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether a cell holds `span`'s MCID, in the same content stream, and the span's centre lies
    /// in that cell's table.
    fn owns(&self, span: &crate::layout::TextSpan, tolerance: f32) -> bool {
        let Some(owners) = span.mcid.and_then(|mcid| self.0.get(&mcid)) else {
            return false;
        };
        let x = span.bbox.x + span.bbox.width / 2.0;
        let y = span.bbox.y + span.bbox.height / 2.0;
        owners.iter().any(|(table, scope)| {
            let same_stream = match (scope, &span.mcid_scope) {
                (Some(cell), Some(span)) => cell == span,
                _ => true,
            };
            same_stream
                && x >= table.x - tolerance
                && x <= table.x + table.width + tolerance
                && y >= table.y - tolerance
                && y <= table.y + table.height + tolerance
        })
    }
}

/// Bins one cell is listed in before it is kept as a range instead.
const MAX_LISTED_CELL_BINS: i32 = 1024;

/// Table cells by the vertical bins they cover. A cell's height comes from page geometry, so a
/// corrupt one could cover billions of bins; such a cell is kept once, as its bin range
/// (pdf_oxide #3112). ~keep
#[derive(Default)]
struct CellBands {
    bins: std::collections::BTreeMap<i32, Vec<usize>>,
    tall: Vec<(i32, i32, usize)>,
}

impl CellBands {
    /// Cells are inserted in ascending `cell` order.
    fn insert(&mut self, cell: usize, low: i32, high: i32) {
        if high.saturating_sub(low) >= MAX_LISTED_CELL_BINS {
            self.tall.push((low, high, cell));
            return;
        }
        for bin in low..=high {
            self.bins.entry(bin).or_default().push(cell);
        }
    }

    /// The cells of bins `low..=high`, ordered by bin and then by cell. A cell covering several
    /// of them may repeat, and its first occurrence is at the first bin it shares with the range.
    fn in_range(&self, low: i32, high: i32) -> impl Iterator<Item = usize> + '_ {
        let mut tall: Vec<(i32, usize)> = self
            .tall
            .iter()
            .filter(|(bottom, top, _)| low <= high && *bottom <= high && *top >= low)
            .map(|&(bottom, _, cell)| (bottom.max(low), cell))
            .collect();
        tall.sort_unstable();
        let mut tall = tall.into_iter().peekable();
        let mut listed = (low <= high)
            .then(|| self.bins.range(low..=high))
            .into_iter()
            .flatten()
            .flat_map(|(&bin, cells)| cells.iter().map(move |&cell| (bin, cell)))
            .peekable();
        std::iter::from_fn(move || {
            let tall_is_next = match (tall.peek(), listed.peek()) {
                (Some(tall), Some(listed)) => tall < listed,
                (tall, _) => tall.is_some(),
            };
            let next = if tall_is_next { tall.next() } else { listed.next() };
            next.map(|(_, cell)| cell)
        })
    }
}

#[cfg(test)]
mod cell_band_tests {
    use super::{CellBands, MAX_LISTED_CELL_BINS};

    #[test]
    fn a_tall_cell_takes_one_slot_and_keeps_its_place_in_bin_order() {
        let mut bands = CellBands::default();
        bands.insert(0, 2, 3);
        bands.insert(1, i32::MIN, i32::MAX);
        bands.insert(2, 1, 1);
        bands.insert(3, 0, MAX_LISTED_CELL_BINS);
        assert_eq!(bands.bins.values().map(Vec::len).sum::<usize>(), 3);
        assert_eq!(bands.in_range(1, 3).collect::<Vec<_>>(), [1, 2, 3, 0, 0]);
        assert_eq!(bands.in_range(i32::MIN, i32::MAX).collect::<Vec<_>>(), [1, 3, 2, 0, 0]);
        assert_eq!(bands.in_range(3, 1).count(), 0);
    }
}

#[cfg(test)]
mod cell_budget_tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn concatenation_joins_budget_tokens_that_tile_the_span() {
        let mut work: HashMap<&str, usize> = HashMap::from([("abc", 1), ("def", 1)]);
        assert!(take_concatenation(&mut work, "abcdef"));
        assert_eq!(work.values().sum::<usize>(), 0);
    }

    #[test]
    fn concatenation_search_is_bounded_on_a_token_that_cannot_be_covered() {
        let tok = format!("{}z", "a".repeat(34));
        let mut work: HashMap<&str, usize> = HashMap::from([("a", 40), ("aa", 40)]);
        COVER_CALLS.set(0);
        assert!(!take_concatenation(&mut work, &tok));
        // Each counted step tries at most the two candidates, so the capped search makes at most
        // 2 * cap + 1 calls; uncapped it walks all ~9 million tilings of 34 `a`s by "a" and "aa".
        let calls = COVER_CALLS.get();
        assert!(
            (COVER_STEP_LIMIT..=2 * COVER_STEP_LIMIT + 1).contains(&calls),
            "uncoverable token made {calls} cover calls"
        );
        assert_eq!((work["a"], work["aa"]), (40, 40));
    }

    #[test]
    fn fragment_remainder_returns_to_the_cell_it_was_split_from() {
        let mut cells: Vec<HashMap<&str, usize>> = vec![HashMap::from([("x", 1)]), HashMap::from([("abc", 1)])];
        assert!(try_consume_across(&mut cells, &[0, 1], &[("ab", 1)]));
        assert_eq!(cells[1].get("c"), Some(&1), "remainder must return to the right cell");
        assert_eq!(cells[0].get("c"), None);
        assert_eq!(cells[0].get("x"), Some(&1));
    }
}

#[cfg(test)]
mod numeric_span_seam_tests {
    use super::{PdfDocument, TextSpan};
    use crate::{converters::ConversionOptions, geometry::Rect};

    fn number_span(text: &str, x: f32, ink: (f32, f32)) -> TextSpan {
        let mut span = TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, 500.0, 8.0, 8.0),
            font_size: 8.0,
            ..Default::default()
        };
        span.set_ink_x_range(Some(ink));
        span
    }

    #[test]
    fn geometric_join_keeps_separately_positioned_numeric_labels() {
        let spans = vec![
            number_span("17", 100.0, (100.25, 107.5)),
            number_span("42", 108.75, (109.0, 116.25)),
        ];
        let mut ordered = spans.clone();
        PdfDocument::order_geometric_spans(&mut ordered, &[]);
        PdfDocument::merge_sub_superscript_spans(&mut ordered);
        assert_eq!(
            ordered.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
            ["17", "42"],
            "the ordered spans still carry two labels",
        );

        let joined = PdfDocument::join_spans_with_tables(&ordered, &[]);
        let doc = PdfDocument::from_bytes(crate::document::tests::common::build_minimal_pdf(b"")).unwrap();
        let options = ConversionOptions {
            extract_tables: false,
            ..Default::default()
        };
        let final_text = doc
            .assemble_text_from_spans(0, spans, &options, &Default::default())
            .unwrap();
        assert_eq!(
            final_text.trim(),
            joined,
            "the later text cleanup preserves the join's output"
        );
        assert_eq!(
            joined, "17 42",
            "the geometric join must emit a separator between the labels"
        );
    }

    fn placed_numeric_span(text: &str, x: f32, y: f32, tracking: f32, sequence: usize) -> TextSpan {
        let count = text.chars().count();
        let advance = 4.0 + tracking;
        let mut span = TextSpan {
            text: text.to_string(),
            bbox: Rect::new(x, y, count as f32 * advance, 8.0),
            font_size: 8.0,
            char_spacing: tracking,
            sequence,
            mcid_scope: Some(crate::structure::McidScope::Page(0)),
            char_x_offsets: (0..count).map(|index| x + index as f32 * advance).collect(),
            char_widths: vec![advance; count],
            ..Default::default()
        };
        span.set_ink_and_glyph_widths(Some((x, x + count as f32 * advance - tracking)), vec![4.0; count]);
        span
    }

    #[test]
    fn geometric_numeric_labels_use_internal_digit_spacing_for_offset_runs() {
        let left = placed_numeric_span("17", 100.0, 500.0, 0.125, 3);
        let right = placed_numeric_span("42", 108.875, 500.125, 0.125, 7);
        assert!(!PdfDocument::should_insert_space(&left, &right));
        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "17 42");
    }

    #[test]
    fn geometric_numeric_labels_can_follow_a_spaced_numeric_suffix() {
        let mut left = placed_numeric_span("03 17", 100.0, 500.125, 0.0, 9);
        left.char_x_offsets.clear();
        let right = placed_numeric_span("42", 120.75, 500.0, 0.125, 4);
        assert!(!PdfDocument::should_insert_space(&left, &right));
        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "03 17 42");
    }

    #[test]
    fn merged_numeric_suffix_requires_two_unambiguous_measured_digit_anchors() {
        let mut append = placed_numeric_span("17", 112.375, 500.0, 0.125, 4);
        append.font_name = "F1".into();
        append.set_terminal_digit_base_font("Measured-Font");
        let mut left = placed_numeric_span("03 17", 100.0, 500.0, 0.125, 3);
        left.font_name = "F1".into();
        left.set_ink_x_range(Some((100.0, 120.5)));
        left.keep_appended_terminal_digits(&append);
        let mut right = placed_numeric_span("42", 121.25, 500.125, 0.125, 7);
        right.font_name = "F1".into();

        let glyph = |digit, x| crate::layout::TextChar {
            char: digit,
            origin_x: x,
            origin_y: 500.0,
            font_name: "Measured-Font".into(),
            font_size: 8.0,
            advance_width: 4.0,
            matrix: Some([1.0, 0.0, 0.0, 1.0, x, 500.0]),
            ..Default::default()
        };
        let observed = [
            glyph('0', 100.0),
            glyph('3', 104.125),
            glyph('1', 112.375),
            glyph('7', 116.5),
        ];
        let mut verified = left.clone();
        PdfDocument::stamp_char_x_offsets_from_chars(&observed, std::slice::from_mut(&mut verified), false);
        assert!(verified.glyph_widths().is_none());
        assert_eq!(verified.terminal_digit_spacing(), Some((0.125, 0.125)));
        assert_eq!(
            PdfDocument::join_spans_with_tables(&[verified.clone(), right.clone()], &[]),
            "03 17 42"
        );

        let mut ambiguous = observed.to_vec();
        ambiguous.push(glyph('7', 116.5));
        let mut other_font = observed.clone();
        other_font[3].font_name = "Other-Font".into();
        let mut nonfinite_size = observed.clone();
        nonfinite_size[3].font_size = f32::NAN;
        let mut reflected_axis = observed.clone();
        reflected_axis[3].matrix.as_mut().unwrap()[0] = -1.0;
        for raw in [
            &observed[..3],
            &ambiguous,
            &other_font,
            &nonfinite_size,
            &reflected_axis,
        ] {
            let mut refused = left.clone();
            PdfDocument::stamp_char_x_offsets_from_chars(raw, std::slice::from_mut(&mut refused), false);
            assert!(refused.terminal_digit_spacing().is_none());
            assert_eq!(
                PdfDocument::join_spans_with_tables(&[refused, right.clone()], &[]),
                "03 1742"
            );
        }
        verified.bbox.y += 1.0;
        assert!(verified.terminal_digit_spacing().is_none());
    }

    #[test]
    fn geometric_numeric_labels_do_not_split_tracked_digit_continuations() {
        let left = placed_numeric_span("17", 100.0, 500.0, 0.75, 9);
        let right = placed_numeric_span("42", 109.75, 500.125, 0.75, 4);
        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "1742");
    }

    #[test]
    fn geometric_numeric_labels_do_not_split_number_fragments_with_ordinary_identity_or_token_boundaries() {
        for (text, next, baseline, marked, expected) in [
            ("17", 4, 500.125, false, "1742"),
            ("17", 7, 500.125, true, "1742"),
            ("3.17", 7, 500.125, false, "3.1742"),
            ("A17", 7, 500.125, false, "A1742"),
            ("17", 7, 501.0, false, "1742"),
        ] {
            let mut left = placed_numeric_span(text, 100.0, 500.0, 0.125, 3);
            let mut right = placed_numeric_span("42", left.bbox.x + left.bbox.width + 0.625, baseline, 0.125, next);
            if marked {
                left.mcid = Some(8);
                right.mcid = Some(9);
            }
            assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), expected);
        }
    }

    #[test]
    fn geometric_join_keeps_numeric_labels_with_a_gap_beyond_character_spacing() {
        let mut left = number_span("17", 100.0, (100.0, 107.0));
        left.char_spacing = 1.0;
        left.char_widths = vec![4.0, 4.0];
        left.set_ink_and_glyph_widths(Some((100.0, 107.0)), vec![3.0, 3.0]);
        let right = number_span("42", 108.75, (109.5, 116.25));
        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "17 42");
    }

    #[test]
    fn geometric_join_keeps_touching_fragments_and_in_span_spaces() {
        let touching = [
            number_span("17", 100.0, (100.0, 108.0)),
            number_span("42", 108.0, (108.0, 116.0)),
        ];
        assert_eq!(PdfDocument::join_spans_with_tables(&touching, &[]), "1742");

        let mut within_span = number_span("17 42", 100.0, (100.0, 108.0));
        within_span.mark_inferred_space(2);
        assert_eq!(PdfDocument::join_spans_with_tables(&[within_span], &[]), "17 42");
    }

    #[test]
    fn geometric_join_requires_a_clear_ink_gap_and_forward_advance_between_numeric_labels() {
        let left = number_span("17", 100.0, (100.25, 107.5));
        let with_touching_advance = number_span("42", 108.0, (109.0, 115.75));
        let with_narrow_ink_gap = number_span("42", 108.5, (108.5, 116.0));
        let mut without_measured_ink = number_span("42", 108.75, (109.0, 116.25));
        without_measured_ink.set_ink_x_range(None);

        for (next, label) in [
            (with_touching_advance, "touching advances"),
            (with_narrow_ink_gap, "narrow ink gap"),
            (without_measured_ink, "missing ink extent"),
        ] {
            assert_eq!(
                PdfDocument::join_spans_with_tables(&[left.clone(), next], &[]),
                "1742",
                "{label}"
            );
        }
        let digit_fragment = number_span("4", 108.75, (109.0, 112.25));
        assert_eq!(PdfDocument::join_spans_with_tables(&[left, digit_fragment], &[]), "174");
    }
}

#[cfg(test)]
mod measured_ink_continuation_tests {
    use super::*;

    fn measured_span(text: &str, x: f32, advance_width: f32, ink: (f32, f32)) -> TextSpan {
        let mut span = TextSpan {
            text: text.to_owned(),
            bbox: Rect::new(x, 500.0, advance_width, 9.0),
            font_name: "Measured-Proportional".into(),
            font_size: 9.0,
            char_widths: vec![4.968; text.chars().count()],
            ..Default::default()
        };
        span.set_ink_x_range(Some(ink));
        span
    }

    #[test]
    fn strong_measured_overlap_keeps_a_same_case_word_continuation_whole() {
        let left = measured_span("trans", 100.0, 24.84, (100.0, 124.49));
        let right = measured_span("port", 121.6, 20.0, (121.6, 141.6));

        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "transport");
    }

    #[test]
    fn large_advance_overlap_still_separates_without_measured_ink_overlap() {
        let left = measured_span("trans", 100.0, 24.84, (100.0, 120.0));
        let right = measured_span("port", 121.6, 20.0, (121.6, 141.6));

        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "trans port");
    }

    #[test]
    fn contained_ink_with_a_later_origin_does_not_count_as_word_continuation() {
        let left = measured_span("trans", 100.0, 24.84, (100.0, 124.49));
        let right = measured_span("port", 121.6, 20.0, (121.6, 123.0));

        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "trans port");
    }

    #[test]
    fn measured_ink_exception_does_not_change_numeric_seams() {
        let left = measured_span("12345", 100.0, 24.84, (100.0, 124.49));
        let right = measured_span("6789", 121.6, 20.0, (121.6, 141.6));

        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "12345 6789");
    }

    #[test]
    fn strong_measured_overlap_does_not_join_lowercase_to_uppercase_boundary() {
        let left = measured_span("trans", 100.0, 24.84, (100.0, 124.49));
        let right = measured_span("Port", 121.6, 20.0, (121.6, 141.6));

        assert_eq!(PdfDocument::join_spans_with_tables(&[left, right], &[]), "trans Port");
    }
}

#[cfg(test)]
mod frame_tests {
    use super::ReadingFrame;

    #[test]
    fn widget_rect_extents_turn_with_the_frame() {
        let frame = ReadingFrame {
            rot: 90,
            llx: 0.0,
            lly: 0.0,
            w: 612.0,
            h: 792.0,
        };
        let mut span = crate::layout::TextSpan {
            bbox: crate::geometry::Rect::new(100.0, 200.0, 80.0, 20.0),
            ..Default::default()
        };

        frame.map_widget_span(&mut span);

        assert_eq!((span.bbox.width, span.bbox.height), (20.0, 80.0));
    }
}
