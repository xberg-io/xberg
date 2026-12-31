//! Form-XObject resolution and recursive processing.
//!
//! Split out of the parent's single 5,806-line `impl TextExtractor`, which made
//! `extractors/text.rs` 673 KiB — over the repository's 500 KiB file-safety limit.
//! A child module's `impl` is the same inherent impl and sees the parent's private
//! items unchanged. ~keep

use super::*;
use crate::cache::MutexExt;

impl<'doc> TextExtractor<'doc> {
    /// Key each form-local font binding used by spans and characters created in
    /// this form under a name unique to the form, so resolving and merging them
    /// after the form scope closes does not read another scope's font under the
    /// same resource alias. ~keep
    fn key_form_fonts(
        &mut self,
        spans_before: usize,
        chars_before: usize,
        form_ref: crate::object::ObjectRef,
        caller_fonts: &crate::document::ExtractorFonts,
    ) {
        let mut keys = ahash::AHashMap::<String, String>::new();
        let mut keyed: Vec<(String, Arc<FontInfo>)> = Vec::new();
        for alias in self
            .spans
            .get(spans_before..)
            .unwrap_or(&[])
            .iter()
            .map(|span| span.font_name.to_string())
            .chain(
                self.chars
                    .get(chars_before..)
                    .unwrap_or(&[])
                    .iter()
                    .map(|character| character.font_name.to_string()),
            )
        {
            if alias.starts_with(crate::document::FORM_FONT_KEY_PREFIX) || keys.contains_key(&alias) {
                continue;
            }
            let Some(font) = self.fonts.get(&alias) else {
                continue;
            };
            if caller_fonts
                .get(&alias)
                .is_some_and(|caller| std::ptr::eq(Arc::as_ptr(caller), Arc::as_ptr(font)))
            {
                continue;
            }
            let key = format!(
                "{}{}:{}:{alias}",
                crate::document::FORM_FONT_KEY_PREFIX,
                form_ref.id,
                form_ref.generation
            );
            keyed.push((key.clone(), Arc::clone(font)));
            keys.insert(alias, key);
        }
        for (key, font) in keyed {
            self.fonts.insert(key, font);
        }
        for span in self.spans.get_mut(spans_before..).unwrap_or(&mut []) {
            if let Some(key) = keys.get(span.font_name.as_str()) {
                span.font_name = key.as_str().into();
            }
        }
        for character in self.chars.get_mut(chars_before..).unwrap_or(&mut []) {
            if let Some(key) = keys.get(character.font_name.as_str()) {
                character.font_name = key.as_str().into();
            }
        }
    }
    /// Resolve XObject name to ObjectRef using cached mapping.
    fn resolve_xobject_ref(&mut self, name: &str) -> Result<Option<ObjectRef>> {
        if let Some(cached) = self.cached_xobject_refs.get(name) {
            return Ok(*cached);
        }

        let resources = match &self.resources {
            Some(res) => res.clone(),
            None => return Ok(None),
        };

        let doc = match self.document {
            Some(d) => d,
            None => return Ok(None),
        };

        let resources_obj = if let Some(res_ref) = resources.as_reference() {
            doc.load_object_shared(res_ref)?
        } else {
            resources
        };

        let resources_dict = match resources_obj.as_dict() {
            Some(d) => d,
            None => return Ok(None),
        };

        let xobject_entry = match resources_dict.get("XObject") {
            Some(xobj) => xobj,
            None => return Ok(None),
        };

        let loaded_xobjects;
        let xobject_obj = match xobject_entry.as_reference() {
            Some(xobj_ref) => {
                loaded_xobjects = doc.load_object_shared(xobj_ref)?;
                loaded_xobjects.as_ref()
            }
            None => xobject_entry,
        };

        let xobject_dict = match xobject_obj.as_dict() {
            Some(d) => d,
            None => return Ok(None),
        };

        for (key, val) in xobject_dict.iter() {
            let obj_ref = val.as_reference();
            self.cached_xobject_refs.insert(key.clone(), obj_ref);
        }

        Ok(self.cached_xobject_refs.get(name).copied().flatten())
    }

    /// Quantize a CTM to 6 i64 values so it can be used as a HashSet/HashMap
    /// key without floating-point equality hazards. The translation rounds to
    /// the nearest millipoint, and so does a linear component that rounds to 100
    /// millipoints or more. A smaller one keeps five significant digits instead: a
    /// millipoint grid sent every scale below 0.0005 to zero, so two distinct
    /// small-scale placements of one Form shared a key and the second was
    /// dropped as a duplicate or replayed the first one's cached spans. The
    /// significant-digit cells do not nest inside millipoint cells, so values
    /// straddling a half-millipoint boundary (0.0124996 / 0.0125004, which
    /// keyed 12 and 13 millipoints) now share a key, a position difference
    /// under 0.001 pt at form coordinates near 1000. A component below 1e-5 of the matrix
    /// magnitude is rotation noise and keys as zero, but only when it also
    /// rounds to zero millipoints, so a mixed-scale matrix such as
    /// `a = 1e4, d = 0.05` keeps its small component.
    /// Rounding (not truncating) keeps float noise around decimal values such
    /// as 0.99999... / 1.00001... in one bucket. ~keep
    pub(crate) fn quantize_ctm(ctm: Matrix) -> [i64; 6] {
        let magnitude = ctm.a.abs().max(ctm.b.abs()).max(ctm.c.abs()).max(ctm.d.abs());
        // Below 100 millipoints the millipoint grid keeps under three digits. ~keep
        const MILLIPOINT_FLOOR: i64 = 100;
        let linear = |value: f32| {
            let millipoints = (value * 1000.0).round() as i64;
            if millipoints.unsigned_abs() >= MILLIPOINT_FLOOR as u64 {
                millipoints
            } else if millipoints == 0 && value.abs() <= magnitude * 1e-5 {
                0
            } else {
                Self::significant_key(value)
            }
        };
        [
            linear(ctm.a),
            linear(ctm.b),
            linear(ctm.c),
            linear(ctm.d),
            (ctm.e * 1000.0).round() as i64,
            (ctm.f * 1000.0).round() as i64,
        ]
    }

    /// Encode `value` as decimal exponent and five-digit mantissa, sign applied
    /// to the whole key. Zero and non-finite values encode as zero.
    fn significant_key(value: f32) -> i64 {
        const DIGITS: i32 = 5;
        const MANTISSA_CEILING: i64 = 100_000;
        if !value.is_finite() || value == 0.0 {
            return 0;
        }
        let abs = f64::from(value.abs());
        let mut exponent = abs.log10().floor() as i32;
        let mut mantissa = (abs / 10f64.powi(exponent - (DIGITS - 1))).round() as i64;
        if mantissa >= MANTISSA_CEILING {
            mantissa /= 10;
            exponent += 1;
        }
        // The tag keeps these keys apart from millipoint keys, which cannot collide with them:
        // exponent + 64 lies in [19, 62] here, so a significant key lies in
        // [2^50 + 19 * 2^20, 2^50 + 2^26), and f32 `value * 1000` near 2^50 is spaced 2^27 apart,
        // so the only millipoint key in that span's reach is exactly 2^50, which no significant
        // key equals. ~keep
        const SIGNIFICANT_TAG: i64 = 1 << 50;
        let key = SIGNIFICANT_TAG | (i64::from(exponent + 64) << 20) | mantissa;
        if value < 0.0 { -key } else { key }
    }

    /// Parse /Matrix from a Form XObject dict. Defaults to identity per ISO
    /// 32000-1 §8.10.1 when absent or malformed. Split out of
    /// `process_xobject` unchanged, for file size. ~keep
    fn parse_form_matrix(xobject_dict: &std::collections::HashMap<String, Object>) -> Matrix {
        let Some(Object::Array(arr)) = xobject_dict.get("Matrix") else {
            return Matrix::identity();
        };
        let get_f32 = |i: usize| -> f32 {
            match arr.get(i) {
                Some(Object::Real(v)) => *v as f32,
                Some(Object::Integer(v)) => *v as f32,
                _ => {
                    if i == 0 || i == 3 {
                        1.0
                    } else {
                        0.0
                    }
                }
            }
        };
        Matrix {
            a: get_f32(0),
            b: get_f32(1),
            c: get_f32(2),
            d: get_f32(3),
            e: get_f32(4),
            f: get_f32(5),
        }
    }

    /// Parse /BBox (form coordinate space) from a Form XObject dict, for the
    /// §8.10.1 form clip. A form XObject's painting is clipped to its /BBox;
    /// text the form draws outside the BBox is invisible in a conformant
    /// renderer and must not be extracted. Returns `[x0,y0,x1,y1]` with
    /// `[x0,y0]` normalized to the min corner; `None` disables the clip
    /// (defensive — /BBox is required, but malformed dicts exist). Split out
    /// of `process_xobject` unchanged, for file size. ~keep
    fn parse_form_bbox(xobject_dict: &std::collections::HashMap<String, Object>) -> Option<[f32; 4]> {
        let Some(Object::Array(arr)) = xobject_dict.get("BBox") else {
            return None;
        };
        if arr.len() < 4 {
            return None;
        }
        let f = |i: usize| -> Option<f32> {
            match arr.get(i) {
                Some(Object::Real(v)) => Some(*v as f32),
                Some(Object::Integer(v)) => Some(*v as f32),
                _ => None,
            }
        };
        match (f(0), f(1), f(2), f(3)) {
            (Some(a), Some(b), Some(c), Some(d))
                if a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite() =>
            {
                Some([a.min(c), b.min(d), a.max(c), b.max(d)])
            }
            _ => None,
        }
    }

    /// Positive media-box area of `page_idx`, read from the document once per page. A failed
    /// read is not kept, so it is tried again as it was before the area was cached. ~keep
    fn page_area(&mut self, doc: &crate::document::PdfDocument, page_idx: usize) -> Option<f32> {
        if let Some((cached_idx, area)) = self.page_area
            && cached_idx == page_idx
        {
            return area;
        }
        let (llx, lly, urx, ury) = doc.get_page_media_box(page_idx).ok()?;
        let area = Some(((urx - llx) * (ury - lly)).abs()).filter(|area| *area > 0.0);
        self.page_area = Some((page_idx, area));
        area
    }

    /// Charge one walk of a Form to the page's content budget. `false` when it does not fit, which
    /// is reported once and ends Form walking for the page.
    fn charge_form_content(&mut self, doc: &crate::document::PdfDocument, len: usize) -> bool {
        let limit = doc.limits().max_form_content_bytes;
        if limit == 0 {
            return true;
        }
        let cost = len.max(crate::limits::MIN_FORM_CONTENT_CHARGE);
        if cost <= limit.saturating_sub(self.form_content_bytes) {
            self.form_content_bytes += cost;
            return true;
        }
        self.form_content_spent = true;
        let message =
            format!("Form XObject content limit of {limit} bytes reached; the text of further forms is omitted");
        crate::diagnostics::diag_warn!(target: LOG_TARGET, "{}", message);
        doc.push_structured_warning(crate::extractors::warnings::Warning {
            category: crate::extractors::warnings::WarningCategory::OperatorCapExceeded,
            page: crate::extractors::warnings::current_page(),
            message,
            spec_section: None,
        });
        false
    }

    pub(super) fn process_xobject(&mut self, name: &str) -> Result<()> {
        if self.xobject_depth >= self.max_form_depth() {
            self.xobject_subtree_depth = None;
            return Ok(());
        }
        if self.form_content_spent {
            self.xobject_subtree_depth = None;
            return Ok(());
        }

        // Resolve name → ObjectRef using cached mapping (avoids expensive
        // repeated resolution of resources/XObject dict chain) ~keep
        let xobject_ref = match self.resolve_xobject_ref(name)? {
            Some(r) => r,
            None => return Ok(()),
        };

        // Build a CTM-aware deduplication key.
        //
        // Using just `xobject_ref` as the key incorrectly blocked re-processing
        // the same Form XObject when it was invoked a second time on the same page
        // with a different CTM (e.g., same header/footer XObject stamped at two
        // different Y positions, or the pattern where each page's
        // content stream sets a different `cm` translation before calling `Do`).
        //
        // The CTM is encoded by `quantize_ctm` so it can be stored in a
        // HashSet without floating-point equality hazards.
        // Infinite-recursion cycles are still prevented because a truly recursive
        // call re-enters with the *same* XObject ref AND the same CTM at that
        // nesting depth; the depth limiter (`max_form_depth`) provides a
        // second backstop. ~keep
        let current_ctm = self.state_stack.current().ctm;
        let ctm_key = Self::quantize_ctm(current_ctm);
        let nonpainting = self.skip_nonpainting_text && matches!(self.state_stack.current().render_mode, 3 | 7);
        let xobj_key = (xobject_ref, ctm_key, nonpainting);

        // A containing form skipped this text because of an earlier paint on this
        // page, so its partial result must not enter the shared cache. ~keep
        let repeated = !self.processed_xobjects.insert(xobj_key);
        let mixed_entry = self.mixed_replay_entry();
        let mixed_replay = repeated
            .then(|| self.mixed_form_replays.get(&xobj_key))
            .flatten()
            .filter(|replay| self.matches_mixed_entry(replay))
            .cloned();
        if repeated {
            self.page_bound_forms += 1;
            // Replay only Forms already proven unable to emit text or recurse.
            // Use this invocation's graphics state and charge the full walk below.
            if !self.placed_paint.track || (!self.paint_only_forms.contains(&xobject_ref) && mixed_replay.is_none()) {
                if self.placed_paint.track && self.document.is_some_and(|doc| !doc.is_form_xobject(xobject_ref)) {
                    self.cover_with_image();
                }
                return Ok(());
            }
        }

        if self.xobject_depth != 0 {
            self.nested_xobject_placements.push(xobj_key);
        } else {
            self.nested_xobject_placements.clear();
        }

        let doc = match self.document {
            Some(d) => d,
            None => return Ok(()),
        };

        if !self.placed_paint.track && doc.xobject_text_free_cache.lock_or_recover().contains(&xobject_ref) {
            return Ok(());
        }

        // Quick Subtype check: skip Image XObjects without loading the full object.
        // Image XObjects can be megabytes of compressed pixel data — loading them
        // just to discover Subtype=Image is a major bottleneck (10-15ms per image). ~keep
        if !doc.is_form_xobject(xobject_ref) {
            if self.placed_paint.track {
                self.cover_with_image();
            }
            return Ok(());
        }

        // Span result cache: reuse extracted spans from self-contained Form XObjects.
        //
        // Spans are cached after the figure/wrapper clip, whose policy depends on
        // page area. Use the same unrounded area for identity and clipping. ~keep
        let page_idx = match self.mcid_scope_stack.first() {
            Some(crate::structure::McidScope::Page(p)) => *p as usize,
            _ => 0,
        };
        let page_area = self.page_area(doc, page_idx);
        let spans_cache_key = (xobject_ref, ctm_key, page_area.map(f32::to_bits));
        let caller_ctm_bits = [
            current_ctm.a,
            current_ctm.b,
            current_ctm.c,
            current_ctm.d,
            current_ctm.e,
            current_ctm.f,
        ]
        .map(f32::to_bits);
        let has_filters =
            self.skip_nonpainting_text || !self.excluded_layers.is_empty() || !self.excluded_inks.is_empty();
        // Cached spans carry no hold identity. A placed scope or a character
        // verdict pass must walk the form to preserve its groups. ~keep
        // Spans drawn under an inherited MCID carry this caller's id and scope. ~keep
        // ReversedChars repair is depth-limited, so inherited scopes change the result. ~keep
        let span_cache_open = self.extract_spans
            && !has_filters
            && !self.verdict_run
            && !self.inside_placed_pdf
            && self.reversed_chars_starts.is_empty()
            && self.current_mcid.is_none()
            && !self.placed_paint.track;
        if span_cache_open {
            let max_form_depth = self.max_form_depth();
            let cached_spans = doc
                .xobject_spans_cache
                .lock_or_recover()
                .get(&spans_cache_key)
                .filter(|cached| {
                    cached.required_depth <= max_form_depth - self.xobject_depth
                        && cached.matches_render_mode(self.state_stack.current().render_mode)
                        && cached.matches_inherited_fonts(&self.fonts)
                        && cached.matches_descendant_placements(caller_ctm_bits, &self.processed_xobjects)
                })
                .map(|cached| {
                    cached.install_fonts(&mut self.fonts);
                    // A flattened hit must reserve the placements its cold walk would visit,
                    // including descendants whose text was clipped by the parent. ~keep
                    self.processed_xobjects
                        .extend(cached.descendants.placements.iter().copied());
                    if self.xobject_depth != 0 {
                        self.nested_xobject_placements
                            .extend_from_slice(&cached.descendants.placements);
                    }
                    cached.replay_pen_continuations(&mut self.pen_continuations, self.span_sequence_counter);
                    cached.replay_stretched(&mut self.stretched_spans, self.span_sequence_counter);
                    cached.replay_nonpainting(&mut self.nonpainting_form_spans, self.span_sequence_counter);
                    cached.replay_invisible(&mut self.invisible_spans, self.span_sequence_counter);
                    cached.replay_reversed_chars(&mut self.reversed_chars_sequences, self.span_sequence_counter);
                    (cached.required_depth, cached.replay(&mut self.span_sequence_counter))
                });
            if let Some((required_depth, spans)) = cached_spans {
                self.xobject_subtree_depth = self.xobject_subtree_depth.map(|depth| depth.max(required_depth));
                self.spans.extend(spans);
                return Ok(());
            }
        }

        // Load the XObject (now known to be Form or unknown — worth the full load) ~keep
        let xobject = doc.load_object_shared(xobject_ref)?;

        let xobject_dict = match xobject.as_dict() {
            Some(d) => d,
            None => {
                tracing::debug!(target: LOG_TARGET, "XObject '{}' is not a dictionary", name);
                return Ok(());
            }
        };

        let subtype = xobject_dict.get("Subtype").and_then(|s| s.as_name());

        match subtype {
            Some("Form") => {
                tracing::debug!(target: LOG_TARGET, "Processing Form XObject: {}", name);

                // Pre-decode resource check: if the XObject's own /Resources has
                // neither /Font nor /XObject entries, it cannot render text directly
                // and cannot invoke nested XObjects. Skip it without decoding the
                // stream, which avoids expensive FlateDecode decompression. ~keep
                if let Some(xobj_resources) = xobject_dict.get("Resources") {
                    let xobj_res = if let Some(res_ref) = xobj_resources.as_reference() {
                        doc.load_object_shared(res_ref).ok()
                    } else {
                        Some(Arc::new(xobj_resources.clone()))
                    };

                    if let Some(ref res_obj) = xobj_res
                        && let Some(res_dict) = res_obj.as_dict()
                    {
                        let has_font = res_dict.contains_key("Font");
                        let has_xobject = res_dict.contains_key("XObject");
                        // A form of fills alone can cover placed text. ~keep
                        if !has_font && !has_xobject && !self.placed_paint.track {
                            tracing::debug!(target: LOG_TARGET, "Skipping Form XObject '{}': no Font/XObject in Resources", name);
                            doc.xobject_text_free_cache.lock_or_recover().insert(xobject_ref);
                            return Ok(());
                        }
                    }
                } else {
                    // No Resources at all — XObject inherits page-level fonts but
                    // still must be decoded to check for text operators. However,
                    // Form XObjects that are pure graphics often omit Resources
                    // entirely when they have no font/xobject needs. Check if the
                    // page has any active fonts; if not, skip. ~keep
                }

                // Share the decoded stream: a document that invokes a heavy Form once per
                // placement would otherwise deep-copy it on every hit (18.6 MB per call in
                // the benchmark that motivated this), and the parse only reads it. ~keep
                let cached_stream = { doc.xobject_stream_cache.lock_or_recover().get(&xobject_ref).cloned() };
                let stream_data = if let Some(cached) = cached_stream {
                    cached
                } else {
                    match doc.decode_stream_with_encryption(&xobject, xobject_ref) {
                        Ok(data) => doc.share_decoded_form_stream(xobject_ref, data),
                        Err(error) => {
                            crate::diagnostics::diag_warn!(target: LOG_TARGET,
                                error_code = error.telemetry_code(),
                                error_offset = ?error.telemetry_offset(),
                                "failed to decode Form XObject stream; skipping"
                            );
                            return Ok(());
                        }
                    }
                };

                if !self.placed_paint.track && !crate::document::PdfDocument::may_contain_text(&stream_data) {
                    tracing::debug!(target: LOG_TARGET,
                        "Skipping text-free Form XObject '{}' ({} bytes)",
                        name,
                        stream_data.len()
                    );
                    doc.xobject_text_free_cache.lock_or_recover().insert(xobject_ref);
                    return Ok(());
                }

                if !self.charge_form_content(doc, stream_data.len()) {
                    self.xobject_subtree_depth = None;
                    return Ok(());
                }

                // Parse /Matrix (default: identity per ISO 32000-1 §8.10.1) and
                // /BBox (the §8.10.1 form clip) from the Form XObject dict. See
                // `parse_form_matrix`/`parse_form_bbox` for the per-field
                // parsing rules (unchanged, just split out for file size). ~keep
                let form_matrix = Self::parse_form_matrix(xobject_dict);
                let form_bbox = Self::parse_form_bbox(xobject_dict);

                // Only save/restore fonts+resources when XObject has its own Resources.
                // Avoids expensive HashMap clone for XObjects that inherit page fonts. ~keep
                let has_own_resources = xobject_dict.contains_key("Resources");

                let saved_fonts;
                let saved_resources;
                let saved_xobj_cache;

                if has_own_resources {
                    saved_fonts = Some(self.fonts.clone());
                    saved_resources = self.resources.clone();
                    saved_xobj_cache = Some(std::mem::take(&mut self.cached_xobject_refs));

                    // Safety: has_own_resources was set by contains_key("Resources")
                    // so get("Resources") will always return Some here ~keep
                    let xobj_resources = xobject_dict
                        .get("Resources")
                        .expect("contains_key confirmed Resources exists");
                    let xobj_res = if let Some(res_ref) = xobj_resources.as_reference() {
                        match doc.load_object_shared(res_ref) {
                            Ok(obj) => obj,
                            Err(_) => Arc::new(xobj_resources.clone()),
                        }
                    } else {
                        Arc::new(xobj_resources.clone())
                    };

                    if let Err(error) = doc.load_fonts(&xobj_res, self) {
                        crate::diagnostics::diag_warn!(
                            target: crate::LOG_TARGET_ROOT,
                            operation = "load_form_fonts",
                            error_code = error.telemetry_code(),
                            error_offset = ?error.telemetry_offset(),
                            "using page fonts for form"
                        );
                    }

                    self.resources = Some(xobj_res);
                } else {
                    saved_fonts = None;
                    saved_resources = None;
                    saved_xobj_cache = None;
                }

                let spans_before = self.spans.len();
                let sequence_start = self.span_sequence_counter;
                let caller_render_mode = self.state_stack.current().render_mode;
                let descendants_start = self.nested_xobject_placements.len();
                let invisible_start = self.invisible_spans.len();
                // The /BBox clip below must prune the character layer on the
                // same decision it prunes spans, or `extract_chars` reports
                // marks `extract_text` correctly dropped. ~keep
                let chars_before = self.chars.len();

                let has_placed_tag = Self::has_placed_tag(&stream_data, self.max_operators(), self.interrupt());
                let tracked = self.placed_paint.track;
                self.placed_paint.track |=
                    has_placed_tag && self.document.is_some_and(|d| d.judges_placed_visibility(true));

                // Save graphics state (implicit q per ISO 32000-1 §8.10.1). The form's own
                // `q`, `Q` and marked content must not change its caller's. ~keep
                let state_frame = self.state_stack.enter_isolated();
                let marked_depth = self.marked_content_stack.len();
                let reversed_depth = self.reversed_chars_starts.len();
                let enclosing_marked_floor = std::mem::replace(&mut self.marked_content_floor, marked_depth);
                let paint_frame = self.placed_paint.enter_isolated();
                // The read of shown text must not give the text of a form whose layer is off. The form is
                // still read: its glyphs take part in the verdict of their group. ~keep
                self.placed_paint.state.off |= doc.judges_placed_visibility(false)
                    && xobject_dict.get("OC").is_some_and(|layer| {
                        crate::optional_content::annotation_is_excluded_in(layer, doc, &self.excluded_layers)
                    });

                let state = self.state_stack.current_mut();
                state.ctm = form_matrix.multiply(&state.ctm);
                let ctm = self.state_stack.current().ctm;
                self.placed_paint.enter_form(form_bbox, &ctm);

                // Effective form→page transform used for every span drawn inside
                // the form; the /BBox clip below maps the BBox through this same
                // CTM so the comparison happens in one coordinate space. ~keep
                let form_ctm = self.state_stack.current().ctm;

                // Push the Form XObject scope (ISO 32000-1:2008
                // §14.7.4.3). Every MCID emitted inside this form's
                // content stream lives in the form's MCID namespace,
                // *not* the page's. Two distinct forms on the same
                // page that both emit MCID 0 stay distinct because
                // they push different `Form(form_ref)` scopes. ~keep
                self.mcid_scope_stack
                    .push(crate::structure::McidScope::Form(xobject_ref));

                let enclosing_hold = self.placed_hold;
                // The page pre-scan cannot count text behind a Do operator. ~keep
                let inherits_unheld_placed_scope =
                    !has_placed_tag && self.inside_placed_pdf && !self.placed_pdf_keep && enclosing_hold == 0;
                let page_bound_before = self.page_bound_forms;
                if has_placed_tag || inherits_unheld_placed_scope {
                    self.page_bound_forms += 1;
                }
                let enclosing_hold_scope = self.placed_hold_scope_start;
                // An outer page scope must not keep a parent's hold active after
                // the parent's own placed scope ends. ~keep
                let inside_held_scope = self
                    .marked_content_stack
                    .get(enclosing_hold_scope..)
                    .is_some_and(|stack| stack.iter().any(|context| context.is_placed_pdf));
                if !repeated
                    && (inherits_unheld_placed_scope || (has_placed_tag && (enclosing_hold == 0 || !inside_held_scope)))
                {
                    self.placed_hold_groups += 1;
                    self.placed_hold = self.placed_hold_groups;
                    self.placed_hold_scope_start = self.marked_content_stack.len();
                }

                let parent_subtree_depth = self.xobject_subtree_depth.replace(0);
                self.xobject_depth += 1;
                let parse_result = if let Some(replay) = &mixed_replay {
                    self.replay_mixed_form(&stream_data, replay, doc.limits())
                } else if repeated {
                    self.replay_form_covers(&stream_data, doc.limits())
                } else {
                    self.walk_form_content_stream(&stream_data, xobject_ref)
                };
                // A run the form left open belongs to the form's state and scope. ~keep
                let flush_result = self.flush_tj_span_buffer();
                self.xobject_depth -= 1;
                flush_result?;
                self.marked_content_stack.truncate(marked_depth);
                self.reversed_chars_starts.truncate(reversed_depth);
                self.marked_content_floor = enclosing_marked_floor;
                self.update_artifact_state();
                self.update_layer_state();
                self.current_mcid = self.enclosing_mcid();
                let required_depth = self.xobject_subtree_depth.map(|depth| depth + 1);
                self.xobject_subtree_depth = parent_subtree_depth
                    .zip(required_depth)
                    .map(|(parent, child)| parent.max(child));
                self.placed_hold = enclosing_hold;
                self.placed_hold_scope_start = enclosing_hold_scope;
                // Pop the Form XObject scope pushed before the
                // content-stream walk. Cleared regardless of parse
                // success so the parent stream's scope is correctly
                // restored even on errors. ~keep
                self.mcid_scope_stack.pop();
                let cancelled = matches!(&parse_result, Err(Error::Cancelled));
                let parsed_mixed_candidate = !repeated && matches!(&parse_result, Ok(false));
                match parse_result {
                    Ok(true) => {
                        if !repeated {
                            self.paint_only_forms.insert(xobject_ref);
                        }
                    }
                    Ok(false) => {}
                    Err(Error::Cancelled) if !repeated => return Err(Error::Cancelled),
                    Err(Error::Cancelled) => {}
                    Err(error) => {
                        let message = if repeated {
                            "discarding incomplete Form cover replay"
                        } else {
                            "returning partial form text after parse failure"
                        };
                        crate::diagnostics::diag_warn!(
                            target: crate::LOG_TARGET_ROOT,
                            operation = "parse_form_content",
                            error_code = error.telemetry_code(),
                            error_offset = ?error.telemetry_offset(),
                            "{message}"
                        );
                    }
                }

                // Apply the Form XObject /BBox clip (ISO 32000-1:2008 §8.10.1): a
                // form's marks are clipped to its BBox, so text the form paints
                // OUTSIDE the BBox is invisible in a conformant renderer (pdfium,
                // Acrobat, MuPDF) and must not be extracted. Some producers (e.g.
                // pdfTeX \includegraphics of a figure PDF that retained a full
                // draft-galley page) paint a redundant copy of the article body
                // outside the figure's BBox; without this clip it surfaces as
                // duplicate text overlapping the real page body. Done BEFORE the
                // span cache so cached results are already clipped. Byte-identical
                // on every form whose painted text lies inside its BBox (the
                // conformant majority) — only out-of-BBox marks are dropped. ~keep
                if let Some(bbox) = form_bbox
                    && (self.spans.len() > spans_before || self.chars.len() > chars_before)
                    && let Some(clip) = super::form_bbox_clip::FormBBoxClip::new(bbox, &form_ctm)
                {
                    // Cut every run and glyph at the box instead of keeping or
                    // dropping the whole run by its centre. Fast paths inside the
                    // clip skip all spans/glyphs already inside (the conformant
                    // majority), so only boundary-crossing runs pay for the cut. ~keep
                    let spans_stray = self.spans.len() > spans_before
                        && self.spans[spans_before..].iter().any(|s| clip.span_needs_clip(s));
                    let chars_stray = self.chars.len() > chars_before
                        && self.chars[chars_before..].iter().any(|c| !clip.char_inside(c));
                    if spans_stray || chars_stray {
                        // Out-of-BBox text exists. Distinguish a real figure form
                        // (whose stray text is a draft-galley underlay safe to
                        // clip) from a full-page content-frame wrapper whose
                        // declared BBox happens to exclude real body text. A
                        // conformant *renderer* clips both, but every text
                        // *extractor* (poppler/pdftotext, the common reference)
                        // keeps a wrapper's body — and that body may be its only
                        // copy. The discriminator is coverage: a figure occupies a
                        // sub-region of the page; a wrapper covers most of it. Only
                        // clip when the form is figure-sized, so the galley-dedup
                        // win stays while page-wrapper bodies are preserved. ~keep
                        let clip_area = clip.page_clip_area();
                        // ≥60% of page area ⇒ content-frame wrapper, not a
                        // figure (figures measured ≤27%; wrappers ≥82%). ~keep
                        let is_page_wrapper = page_area.is_some_and(|pa| clip_area >= 0.6 * pa);
                        if !is_page_wrapper {
                            if spans_stray {
                                self.clip_form_spans_to_bbox(spans_before, &clip);
                            }
                            if chars_stray {
                                super::marked_content::retain_held_from(
                                    &mut self.chars,
                                    &mut self.char_holds,
                                    chars_before,
                                    |character| clip.char_inside(character),
                                );
                            }
                        }
                    }
                }

                // A direct leaf Form with its own fonts can reuse first-draw geometry only
                // after every surviving fragment is tied to its original show.
                if parsed_mixed_candidate
                    && !xobject_dict.contains_key("Group")
                    && !xobject_dict.contains_key("OC")
                    && has_own_resources
                    && self
                        .resources
                        .as_deref()
                        .and_then(Object::as_dict)
                        .is_some_and(|r| r.contains_key("Font"))
                    && let Some(entry) = mixed_entry
                    && let Some(replay) =
                        self.certify_mixed_form(entry, xobject_ref, &stream_data, spans_before, doc.limits())
                {
                    self.mixed_form_replays.insert(xobj_key, replay);
                }

                // Keep a form's own font bindings distinct from the caller's under
                // the same resource alias, so a later form or the page does not
                // decode or merge this form's spans with the wrong font. ~keep
                if let Some(caller_fonts) = &saved_fonts {
                    self.key_form_fonts(spans_before, chars_before, xobject_ref, caller_fonts);
                }

                // Cache span results for self-contained Form XObjects.
                //
                // The key separates caller CTMs and page-area clipping contexts,
                // so cached results retain the destination page's clipping policy.
                //
                // Require own resources and the matching caller fonts. A Form
                // can use inherited glyph mappings even with its own Font dictionary. ~keep
                // A placed tag or skipped descendant makes the result page-dependent;
                // an incomplete depth-limited run cannot be shared either. ~keep
                if let Some(required_depth) = required_depth
                    && let Some(caller_fonts) = &saved_fonts
                    && span_cache_open
                    && self.page_bound_forms == page_bound_before
                {
                    let new_spans = (self.spans.len() > spans_before).then(|| self.spans[spans_before..].to_vec());
                    let new_continuations = self.spans[spans_before..]
                        .iter()
                        .map(SpanKey::of)
                        .filter(|key| self.pen_continuations.contains(key));
                    let stretched = self.spans[spans_before..].iter().filter_map(|span| {
                        self.stretched_spans
                            .get(&span.sequence)
                            .map(|&stretch| (span.sequence, stretch))
                    });
                    let new_nonpainting = self.spans[spans_before..]
                        .iter()
                        .map(|span| span.sequence)
                        .filter(|sequence| self.nonpainting_form_spans.contains(sequence));
                    let cached = crate::document::CachedFormSpans::new(
                        required_depth,
                        new_spans,
                        sequence_start..self.span_sequence_counter,
                        caller_render_mode,
                        crate::document::FormDescendantPlacements {
                            caller_ctm_bits,
                            placements: self.nested_xobject_placements[descendants_start..].to_vec(),
                        },
                        caller_fonts,
                        &self.fonts,
                    )
                    .with_pen_continuations(new_continuations, sequence_start)
                    .with_stretched(stretched, sequence_start)
                    .with_nonpainting(new_nonpainting, sequence_start)
                    .with_invisible(&self.invisible_spans[invisible_start..], sequence_start)
                    .with_reversed_chars(&self.reversed_chars_sequences, sequence_start);
                    doc.xobject_spans_cache
                        .lock_or_recover()
                        .insert(spans_cache_key, cached);
                }

                // Restore graphics state (implicit Q per ISO 32000-1 §8.10.1) ~keep
                self.state_stack.leave_isolated(state_frame);
                self.placed_paint.leave_isolated(paint_frame);
                self.placed_paint.track = tracked;
                self.forget_drawn_end();
                if let Some(mut fonts) = saved_fonts {
                    // Carry this form's keyed fonts to the caller for span merging; a
                    // raw resource alias keeps the caller's own binding. ~keep
                    for (name, font) in &self.fonts {
                        if name.starts_with(crate::document::FORM_FONT_KEY_PREFIX) {
                            fonts.insert(name.clone(), std::sync::Arc::clone(font));
                        }
                    }
                    self.fonts = fonts;
                }
                self.restore_cached_current_font();

                if let Some(res) = saved_resources {
                    self.resources = Some(res);
                }
                if let Some(cache) = saved_xobj_cache {
                    self.cached_xobject_refs = cache;
                }
                // Re-evaluate ink exclusion against the restored color space
                // and resources. The XObject may have set an excluded ink that
                // must not persist into the caller's scope. ~keep
                if !self.excluded_inks.is_empty() {
                    let cs = self.state_stack.current().fill_color_space.clone();
                    self.inside_excluded_ink = self.is_excluded_ink_color_space(&cs);
                }

                if cancelled {
                    return Err(Error::Cancelled);
                }

                // Keep xobject_ref in processed_xobjects permanently.
                // For text extraction, re-processing the same Form XObject produces
                // identical text. Keeping it prevents O(n!) fan-out in pages with
                // deep XObject trees (e.g., 4000+ nested chart elements). ~keep

                Ok(())
            }
            Some("Image") => {
                tracing::debug!(target: LOG_TARGET, "Skipping Image XObject: {}", name);
                Ok(())
            }
            _ => {
                tracing::debug!(target: LOG_TARGET, "Unknown XObject subtype for '{}': {:?}", name, subtype);
                Ok(())
            }
        }
    }
}
