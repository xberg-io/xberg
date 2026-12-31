//! Construction, configuration, and per-page state setters.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;

impl<'doc> TextExtractor<'doc> {
    /// Create a new text extractor with default configuration.
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::TextExtractor;
    ///
    /// let extractor = TextExtractor::new();
    /// ```
    pub fn new() -> Self {
        Self::with_config(TextExtractionConfig::default())
    }

    /// Create a new text extractor with custom configuration.
    ///
    /// # Arguments
    ///
    /// * `config` - Configuration for text extraction heuristics
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::{TextExtractor, TextExtractionConfig};
    ///
    /// // Use custom space threshold
    /// let config = TextExtractionConfig::with_space_threshold(-80.0);
    /// let extractor = TextExtractor::with_config(config);
    /// ```
    pub fn with_config(config: TextExtractionConfig) -> Self {
        let word_boundary_mode = config.word_boundary_mode;
        Self {
            state_stack: GraphicsStateStack::new(),
            fonts: HashMap::new(),
            cmsy_witnesses: None,
            unordered_fold_sequences: None,
            raw_script_baselines: Vec::new(),
            cmsy_proof_budget: 32,
            font_provenance_cache: Default::default(),
            spans: Vec::new(),
            preserve_script_baselines: false,
            read_styles: false,
            skip_nonpainting_text: false,
            invisible_text_page: None,
            invisible_spans: Vec::new(),
            placed_paint: PlacedPaint::default(),
            char_painted_regions: None,
            chars: Vec::new(),
            after_ligature: false,
            resources: None,
            document: None,
            processed_xobjects: HashSet::new(),
            paint_only_forms: HashSet::new(),
            mixed_form_replays: HashMap::new(),
            nested_xobject_placements: Vec::new(),
            cached_xobject_refs: HashMap::new(),
            xobject_depth: 0,
            xobject_subtree_depth: Some(0),
            form_content_bytes: 0,
            form_content_spent: false,
            config,
            merging_config: SpanMergingConfig::default(),
            current_mcid: None,
            mc_actualtext_mcids: HashSet::new(),
            extract_spans: true,
            tj_span_buffer: None,
            span_sequence_counter: 0,
            word_spaced_spans: Default::default(),
            stretched_spans: Default::default(),
            pen_seam: None,
            tex_negation: Default::default(),
            pen_continuations: AHashSet::new(),
            ocr_layer_spans: AHashSet::new(),
            nonpainting_form_spans: AHashSet::new(),
            marked_content_stack: Vec::new(),
            reversed_chars_starts: Vec::new(),
            marked_content_floor: 0,
            reversed_chars_sequences: HashMap::new(),
            inside_artifact: false,
            excluded_layers: crate::optional_content::ExcludedLayers::new(),
            inside_excluded_layer: false,
            inside_placed_pdf: false,
            placed_pdf_keep: false,
            placed_hold: 0,
            placed_hold_scope_start: 0,
            placed_hold_groups: 0,
            placed_page_group: 0,
            verdict_run: false,
            span_holds: Vec::new(),
            char_holds: Vec::new(),
            page_bound_forms: 0,
            excluded_inks: HashSet::new(),
            inside_excluded_ink: false,
            tj_offset_history: Vec::with_capacity(1000),
            tj_sum: 0.0,
            tj_sum_sq: 0.0,
            tj_stats_len: 0,
            tj_character_array: Vec::new(),
            tj_character_pull_taken_back: false,
            current_x_position: 0.0,
            positioned_pen: None,
            drawn_end: None,
            lead_threshold: None,
            tj_pull_carry: None,
            glyph_pen: None,
            word_boundary_mode,
            cached_current_font: None,
            glyph_font_name: FontName::default(),
            font_names: AHashSet::new(),
            extraction_width_tables: AHashMap::new(),
            cached_extraction_widths: None,
            // Default to Page(0); `set_page_index` overrides before
            // extraction. Form XObject `Do` invocations push their
            // own scope on top. ~keep
            mcid_scope_stack: vec![crate::structure::McidScope::Page(0)],
            page_area: None,
            offpage_bounds: None,
        }
    }

    /// Set the bounds a span must overlap to be on the page being read (see
    /// `PdfDocument::offpage_span_bounds`). The fold of a turned run judges each piece against them
    /// before the pieces join, so a piece off the page never joins the pieces on it. ~keep
    pub(crate) fn set_offpage_bounds(&mut self, bounds: Option<(f32, f32, f32, f32)>) {
        self.offpage_bounds = bounds;
    }

    /// Stamp this extractor with the page index it is processing.
    ///
    /// Used so spans (and the lookup keys for `/ActualText`) carry the
    /// correct `McidScope::Page(page_index)` when the extractor is not
    /// currently inside a Form XObject.
    pub fn set_page_index(&mut self, page_index: u32) {
        // The first entry is always the page scope (Form scopes are
        // pushed on top by `Do` and popped before the extractor
        // finishes); update it in place. ~keep
        if let Some(first) = self.mcid_scope_stack.first_mut() {
            *first = crate::structure::McidScope::Page(page_index);
        } else {
            self.mcid_scope_stack
                .push(crate::structure::McidScope::Page(page_index));
        }
    }

    pub(super) fn set_cached_current_font(&mut self, font: Option<Arc<FontInfo>>) {
        self.cached_extraction_widths = font.as_ref().filter(|font| font.subtype != "Type0").map(|font| {
            let key = Arc::as_ptr(font) as usize;
            self.extraction_width_tables
                .entry(key)
                .or_insert_with(|| (font.clone(), Arc::new(font.build_extraction_byte_widths())))
                .1
                .clone()
        });
        self.glyph_font_name = font.as_ref().map_or_else(FontName::default, |font| {
            intern_font_name(&mut self.font_names, &font.base_font)
        });
        self.cached_current_font = font;
    }

    /// Point the font cache at the font the current graphics state names, after a `Q` or a form
    /// exit restored that state. The width table and the glyph font name derive from the font
    /// object alone, so the same object needs no refresh. ~keep
    pub(super) fn restore_cached_current_font(&mut self) {
        let restored = self
            .state_stack
            .current()
            .font_name
            .as_ref()
            .and_then(|name| self.fonts.get(name));
        if restored.map(Arc::as_ptr) == self.cached_current_font.as_ref().map(Arc::as_ptr) {
            return;
        }
        let restored = restored.cloned();
        self.set_cached_current_font(restored);
    }

    pub(super) fn simple_widths<'a>(
        cached: Option<&'a [f32; 256]>,
        font: &'a FontInfo,
        repair_zero_widths: bool,
    ) -> &'a [f32; 256] {
        if repair_zero_widths {
            cached.unwrap_or_else(|| font.get_byte_to_width_table())
        } else {
            font.get_byte_to_width_table()
        }
    }

    /// Current MCID scope (top of the stack) — what should be stamped
    /// on every new `TextSpan`.
    pub(super) fn current_mcid_scope(&self) -> crate::structure::McidScope {
        self.mcid_scope_stack
            .last()
            .cloned()
            .unwrap_or(crate::structure::McidScope::Page(0))
    }

    /// The scope of the MCID in effect: the stream whose `BDC` opened it, or the current
    /// stream when no sequence carries one.
    pub(super) fn current_mcid_owner_scope(&self) -> crate::structure::McidScope {
        self.marked_content_stack
            .iter()
            .rev()
            .find_map(|ctx| ctx.own_mcid.as_ref().map(|(_, scope)| scope.clone()))
            .unwrap_or_else(|| self.current_mcid_scope())
    }

    /// Create a new text extractor with custom merging configuration.
    ///
    /// This allows fine-tuning how adjacent spans are merged and when spaces
    /// are inserted, useful for documents with unusual spacing patterns.
    ///
    /// # Arguments
    ///
    /// * `merging_config` - Configuration for span merging thresholds
    ///
    /// # Examples
    ///
    /// ```
    /// use xberg_native_pdf::extractors::{TextExtractor, SpanMergingConfig};
    ///
    /// // Use aggressive space insertion for dense layouts
    /// let config = SpanMergingConfig::aggressive();
    /// let extractor = TextExtractor::new().with_merging_config(config);
    /// ```
    pub fn with_merging_config(mut self, merging_config: SpanMergingConfig) -> Self {
        self.merging_config = merging_config;
        self
    }

    /// Set the resources dictionary for this extractor.
    ///
    /// This allows the extractor to access XObjects and fonts during extraction.
    pub fn set_resources(&mut self, resources: Object) {
        self.resources = Some(Arc::new(resources));
    }

    /// Set the document reference for loading XObjects.
    pub fn set_document(&mut self, document: &'doc crate::document::PdfDocument) {
        self.paint_only_forms.clear();
        self.mixed_form_replays.clear();
        self.document = Some(document);
        self.page_area = None;
    }

    /// Take ownership of the set of MCIDs whose marked-content
    /// sequence carried an inline `/ActualText` property on this
    /// extraction.
    ///
    /// The set is observed by the BDC handler; this method drains it
    /// out so the document layer can stash it on a per-page side
    /// channel for the struct-tree-scope ActualText applier.
    pub fn take_mc_actualtext_mcids(&mut self) -> HashSet<u32> {
        std::mem::take(&mut self.mc_actualtext_mcids)
    }

    /// Set layer names (Optional Content Groups) to exclude from extraction.
    ///
    /// Content within BDC/EMC scopes tagged "OC" whose OCG /Name matches one of
    /// the provided names will be suppressed during text extraction.
    pub fn set_excluded_layers(&mut self, layers: HashSet<String>) {
        self.excluded_layers = crate::optional_content::ExcludedLayers::from_names(layers);
    }

    /// Set optional-content layers to exclude, preserving object identity for
    /// default-off groups.
    pub(crate) fn set_excluded_layer_set(&mut self, layers: crate::optional_content::ExcludedLayers) {
        self.excluded_layers = layers;
    }

    /// Set ink / separation names to exclude from extraction.
    ///
    /// When the fill color space is a Separation or DeviceN whose ink name(s)
    /// intersect with any of the provided names, subsequent text is suppressed
    /// until the color space changes to a non-excluded one.
    ///
    /// **DeviceN behavior:** For DeviceN color spaces (e.g.
    /// `[/DeviceN [/Cyan /SpotGold] ...]`), text is suppressed if ANY ink in
    /// the array matches — even process colors sharing the DeviceN definition.
    /// This is because tint values are not evaluated during extraction.
    pub fn set_excluded_inks(&mut self, inks: HashSet<String>) {
        self.excluded_inks = inks;
    }

    /// Convenience wrapper: identical to `set_document`.
    pub fn set_document_ptr(&mut self, doc: &'doc crate::document::PdfDocument) {
        self.set_document(doc);
    }

    /// Prepare for span extraction mode (same setup as extract_text_spans preamble).
    pub fn prepare_for_span_extraction(&mut self) {
        self.extract_spans = true;
        self.spans.clear();
        self.reversed_chars_starts.clear();
        self.reversed_chars_sequences.clear();
        self.span_sequence_counter = 0;
        self.word_spaced_spans.clear();
        self.stretched_spans.clear();
        self.pen_seam = None;
        self.forget_drawn_end();
        self.pen_continuations.clear();
        self.ocr_layer_spans.clear();
        self.nonpainting_form_spans.clear();
    }

    pub(crate) fn density_probe_font_height(&self) -> f32 {
        let state = self.state_stack.current();
        // The renderer applies the text matrix before the CTM. The c and d
        // components map a unit vector along the glyph's vertical axis.
        let text_to_page = state.text_matrix.multiply(&state.ctm);
        state.font_size.abs() * text_to_page.c.hypot(text_to_page.d)
    }

    pub(crate) fn finish_density_probe(mut self) -> Option<Vec<TextSpan>> {
        self.flush_tj_span_buffer().ok()?;
        Some(std::mem::take(&mut self.spans))
    }

    /// Public wrapper for execute_operator (normally private).
    pub fn execute_operator_public(&mut self, op: crate::content::Operator) -> Result<()> {
        self.execute_operator(op)
    }

    /// Public wrapper for flush_tj_span_buffer (normally private).
    pub fn flush_public(&mut self) -> Result<()> {
        self.flush_tj_span_buffer()
    }

    /// Get the number of extracted characters.
    pub fn char_count(&self) -> usize {
        self.chars.len()
    }

    /// Clear all extracted characters.
    pub fn clear(&mut self) {
        self.chars.clear();
    }
}

impl TextExtractor<'_> {
    pub(crate) fn take_body_paint_chars(&mut self) -> Vec<TextChar> {
        self.extract_spans = false;
        std::mem::take(&mut self.chars)
    }
}
