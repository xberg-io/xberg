//! Vector path extraction and optional-content layer resolution.
//!
//! Split out of the parent's single 18,544-line `impl PdfDocument`, which made
//! `document.rs` 1.2 MiB and tripped the 500 KiB file-safety limit. A child module's
//! `impl` is the same inherent impl and sees the parent's private items unchanged. ~keep

use super::pagination_separators::BottomPaginationSeparators;
use super::*;

// Apply these totals only to Form work. Page streams retain their existing parser limits. ~keep
pub(super) const MAX_FORM_VISITS_PER_PAGE: usize = 16_384;
const MAX_FORM_BYTES_PER_PAGE: usize = crate::limits::DEFAULT_MAX_BYTES;
const MAX_FORM_OPERATORS_PER_PAGE: usize = 1_000_000;

pub(super) struct FormPathBudget {
    visits: usize,
    decoded_bytes: usize,
    operators: usize,
    incomplete: bool,
    complete_streams: HashMap<ObjectRef, std::sync::Arc<Vec<u8>>>,
    complete_stream_bytes: usize,
}

impl FormPathBudget {
    pub(super) fn new(visits: usize, decoded_bytes: usize, operators: usize) -> Self {
        Self {
            visits,
            decoded_bytes,
            operators,
            incomplete: false,
            complete_streams: HashMap::new(),
            complete_stream_bytes: 0,
        }
    }

    fn incomplete(&mut self, message: String) -> Error {
        self.incomplete = true;
        Error::LayoutAnalysis(message)
    }

    fn charge(&mut self, visits: usize, decoded_bytes: usize, operators: usize) -> Result<()> {
        if visits > self.visits || decoded_bytes > self.decoded_bytes || operators > self.operators {
            return Err(self.incomplete("Form path extraction exceeded the page work budget".into()));
        }
        self.visits -= visits;
        self.decoded_bytes -= decoded_bytes;
        self.operators -= operators;
        Ok(())
    }
}

/// How the bounded page-local read treats a Form XObject whose own stream paints.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FormRead {
    StopAtPainting,
    FollowPainting,
}

/// Whether the bounded page-local scan accepts a clip in the page stream. A read that keeps filled paths
/// tracks the clips itself; the read that returns every path of the page does not, so it refuses them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipRead {
    Refuse,
    Pass,
}

/// Which paths a walk of the page stream keeps, and what the page clip does to them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PathKeep {
    /// Every path.
    All,
    /// The filled paths the page clip leaves visible.
    VisibleFills,
}

/// The resource scope that an XObject name resolves in, named by the object that holds the names: the
/// page, a form with direct Resources, an indirect Resources dictionary, or an indirect XObject dictionary.
/// Forms that share one such object share one scope.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FormScope {
    Page,
    Form(ObjectRef),
    Resources(ObjectRef),
    XObjects(ObjectRef),
}

/// What the bounded read found for one XObject painted in one scope, kept for every later paint there.
#[derive(Clone, Copy)]
enum FormVerdict {
    Image,
    /// A form the read is inside. A form that paints itself passes here; the read that entered it decides.
    Entered,
    /// A form that passes, and the longest chain of forms it starts, itself included.
    Form(usize),
    Refused,
}

/// The work one bounded read may still do: the form paints and form stream bytes left in a page budget,
/// and the operator limit that each form stream gets in full. It keeps the XObject names of each scope
/// and the verdict of each XObject per scope, so a form is read once however often a scope paints it.
struct BoundedFormRead {
    budget: FormPathBudget,
    operator_limit: usize,
    read: FormRead,
    scopes: HashMap<FormScope, HashMap<String, ObjectRef>>,
    verdicts: HashMap<(ObjectRef, FormScope), FormVerdict>,
}

impl BoundedFormRead {
    fn new(byte_limit: usize, operator_limit: usize, read: FormRead) -> Self {
        Self {
            // The paints share the visit limit of the filled-path read and the streams share `byte_limit`;
            // operators are limited per stream, not per page. ~keep
            budget: FormPathBudget::new(MAX_FORM_VISITS_PER_PAGE, byte_limit, 0),
            operator_limit,
            read,
            scopes: HashMap::new(),
            verdicts: HashMap::new(),
        }
    }
}

impl PdfDocument {
    /// Inspect only a bounded page-local stream before materializing its vector paths.
    ///
    /// The read stops at a Form XObject whose own stream paints, so the paths it returns are complete.
    /// The page stream must fit `byte_limit`. The form streams read for it share one `byte_limit` between
    /// them, and each stream, page or form, gets the full `operator_limit`. Every paint of a form spends one
    /// of the form visits that [`Self::extract_paths`] allows a page.
    #[doc(hidden)]
    pub fn extract_bounded_page_local_paths(
        &self,
        page_index: usize,
        byte_limit: usize,
        operator_limit: usize,
    ) -> Result<Vec<crate::elements::PathContent>> {
        if !self.bounded_page_local_scan(
            page_index,
            byte_limit,
            operator_limit,
            FormRead::StopAtPainting,
            ClipRead::Refuse,
        )? {
            return Ok(Vec::new());
        }
        self.extract_paths(page_index)
    }

    /// Whether the read of [`Self::extract_bounded_page_local_paths`] accepts the page: the strict scan of
    /// the page stream and its forms under the same limits, without building a path. With `through_forms`,
    /// the scan also follows a Form XObject that paints a rule, a fill or an image, and the forms that form
    /// paints. The caller owns the claim that the paths of such a form are not evidence, as for a running
    /// header on a page that holds no body text. The outline check runs it only on a page whose filled
    /// paths already show rows of outlined text. ~keep
    #[doc(hidden)]
    pub fn bounded_page_local_read_passes(
        &self,
        page_index: usize,
        byte_limit: usize,
        operator_limit: usize,
        through_forms: bool,
    ) -> Result<bool> {
        let read = if through_forms {
            FormRead::FollowPainting
        } else {
            FormRead::StopAtPainting
        };
        self.bounded_page_local_scan(page_index, byte_limit, operator_limit, read, ClipRead::Pass)
    }

    fn bounded_page_local_scan(
        &self,
        page_index: usize,
        byte_limit: usize,
        operator_limit: usize,
        read: FormRead,
        clips: ClipRead,
    ) -> Result<bool> {
        use crate::content::Operator;
        use crate::content::parser::visit_complete_content_stream_with_limit;

        let content = self.get_page_content_shared(page_index)?;
        if content.len() > byte_limit {
            return Ok(false);
        }
        let mut has_curve = false;
        let mut page_scope = None;
        let mut forms = BoundedFormRead::new(byte_limit, operator_limit, read);
        let limits = self.limits();
        let supported = visit_complete_content_stream_with_limit(&content, operator_limit, limits, |op| {
            has_curve |= matches!(
                op,
                Operator::CurveTo { .. } | Operator::CurveToV { .. } | Operator::CurveToY { .. }
            );
            match op {
                // An image paints no path, so the page-local paths stay complete. A form that paints
                // nothing, such as a running header, leaves them complete too. ~keep
                Operator::Do { name } => {
                    let scope = *page_scope.get_or_insert_with(|| {
                        let resources = self.get_page_resources_shared(page_index).ok()?;
                        self.form_scope(FormScope::Page, &resources, &mut forms)
                    });
                    scope.is_some_and(|scope| self.paint_passes(scope, &name, &mut forms, 0).is_some())
                }
                Operator::InlineImage { .. } => false,
                Operator::ClipNonZero | Operator::ClipEvenOdd => clips == ClipRead::Pass,
                _ => true,
            }
        });
        Ok(matches!(supported, Ok(true)) && has_curve)
    }

    /// The scope of a resource dictionary, with its XObject names resolved once to the objects they name.
    /// `owner` is the scope when neither the dictionary nor its XObject entry is an indirect object; `None`
    /// when an indirect dictionary does not load.
    fn form_scope(
        &self,
        owner: FormScope,
        resources: &crate::object::Object,
        forms: &mut BoundedFormRead,
    ) -> Option<FormScope> {
        let loaded;
        let (mut scope, resources) = match resources.as_reference() {
            Some(reference) => {
                loaded = self.load_object_shared(reference).ok()?;
                (FormScope::Resources(reference), &*loaded)
            }
            None => (owner, resources),
        };
        let loaded_xobjects;
        let xobjects = match resources.as_dict().and_then(|resources| resources.get("XObject")) {
            Some(entry) => match entry.as_reference() {
                Some(reference) => {
                    scope = FormScope::XObjects(reference);
                    loaded_xobjects = self.load_object_shared(reference).ok();
                    loaded_xobjects.as_deref()
                }
                None => Some(entry),
            },
            None => None,
        };
        forms.scopes.entry(scope).or_insert_with(|| {
            xobjects
                .and_then(|xobjects| xobjects.as_dict())
                .map(|xobjects| {
                    xobjects
                        .iter()
                        .filter_map(|(name, entry)| Some((name.clone(), entry.as_reference()?)))
                        .collect()
                })
                .unwrap_or_default()
        });
        Some(scope)
    }

    /// Whether the bounded read may pass the XObject that `name` names in `scope`, painted at `depth`
    /// below the page, and the longest chain of forms it starts. Every paint of a form spends one form
    /// visit. A chain passes only when it ends at most the fixed depth below the page, whatever order the
    /// page paints its forms in.
    fn paint_passes(&self, scope: FormScope, name: &str, forms: &mut BoundedFormRead, depth: usize) -> Option<usize> {
        let reference = *forms.scopes.get(&scope)?.get(name)?;
        // A form without Resources of its own resolves its names in the scope that paints it. ~keep
        let key = (reference, scope);
        let verdict = match forms.verdicts.get(&key) {
            Some(&verdict) => verdict,
            None => {
                forms.verdicts.insert(key, FormVerdict::Entered);
                let verdict = self.read_xobject(reference, scope, forms, depth);
                forms.verdicts.insert(key, verdict);
                verdict
            }
        };
        let chain = match verdict {
            FormVerdict::Image => return Some(0),
            FormVerdict::Refused => return None,
            FormVerdict::Entered => 0,
            FormVerdict::Form(chain) => chain,
        };
        forms.budget.charge(1, 0, 0).ok()?;
        (depth + chain <= self.limits().max_form_depth as usize).then_some(chain)
    }

    /// Both reads pass an image and a Form whose own stream paints no path, shading, image or nested
    /// XObject, so that painting it adds nothing to the page's vector paths. `FollowPainting` also passes a
    /// Form that paints, when it holds no inline image or clip and each XObject it paints passes the same
    /// test.
    fn read_xobject(
        &self,
        reference: ObjectRef,
        inherited: FormScope,
        forms: &mut BoundedFormRead,
        depth: usize,
    ) -> FormVerdict {
        use crate::content::Operator;
        use crate::content::parser::visit_complete_content_stream_with_limit;

        let Ok(object) = self.load_object_shared(reference) else {
            return FormVerdict::Refused;
        };
        let crate::object::Object::Stream { ref dict, .. } = *object else {
            return FormVerdict::Refused;
        };
        match dict.get("Subtype").and_then(|subtype| subtype.as_name()) {
            Some("Image") => return FormVerdict::Image,
            Some("Form") if depth < self.limits().max_form_depth as usize => {}
            _ => return FormVerdict::Refused,
        }
        let Ok(data) = self.decode_form_stream_with_limit(&object, reference, forms.budget.decoded_bytes) else {
            return FormVerdict::Refused;
        };
        if forms.budget.charge(0, data.len(), 0).is_err() {
            return FormVerdict::Refused;
        }
        let follow = forms.read == FormRead::FollowPainting;
        let (mut paints, mut clips, mut nested) = (false, false, Vec::new());
        let limits = self.limits();
        let complete = visit_complete_content_stream_with_limit(&data, forms.operator_limit, limits, |op| {
            match op {
                Operator::Do { name } => {
                    paints = true;
                    nested.push(name);
                }
                Operator::InlineImage { .. } => {
                    paints = true;
                    clips = true;
                }
                Operator::ClipNonZero | Operator::ClipEvenOdd => clips = true,
                Operator::Stroke
                | Operator::CloseStroke
                | Operator::Fill
                | Operator::FillEvenOdd
                | Operator::CloseFillStroke
                | Operator::FillStroke
                | Operator::FillStrokeEvenOdd
                | Operator::CloseFillStrokeEvenOdd
                | Operator::PaintShading { .. } => paints = true,
                _ => {}
            }
            !paints || (follow && !clips)
        });
        if !matches!(complete, Ok(true)) {
            return FormVerdict::Refused;
        }
        if !paints {
            return FormVerdict::Form(1);
        }
        // Only a form with no Resources entry takes the names of the scope that paints it; an entry that
        // does not load leaves the form's names unknown. ~keep
        let Some(scope) = dict.get("Resources").map_or(Some(inherited), |resources| {
            self.form_scope(FormScope::Form(reference), resources, forms)
        }) else {
            return FormVerdict::Refused;
        };
        let mut chain = 0;
        for name in nested {
            let Some(child) = self.paint_passes(scope, &name, forms, depth + 1) else {
                return FormVerdict::Refused;
            };
            chain = chain.max(child);
        }
        FormVerdict::Form(chain + 1)
    }

    pub(super) fn is_image_xobject(&self, resources: &crate::object::Object, name: &str) -> bool {
        let xobjects = resources
            .as_dict()
            .and_then(|resources| resources.get("XObject"))
            .and_then(|xobjects| self.deref_object(xobjects));
        let xobject = xobjects
            .as_deref()
            .and_then(|xobjects| xobjects.as_dict()?.get(name))
            .and_then(|entry| self.deref_object(entry));
        matches!(
            xobject.as_deref(),
            Some(crate::object::Object::Stream { dict, .. })
                if dict.get("Subtype").and_then(|subtype| subtype.as_name()) == Some("Image")
        )
    }

    /// Extract path (vector graphics) content from a page.
    ///
    /// This extracts all vector graphics operations from the page's content stream,
    /// including lines, curves, rectangles, and shapes.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    ///
    /// # Returns
    ///
    /// A vector of `PathContent` objects representing all paths on the page.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("example.pdf")?;
    ///
    /// // Extract paths from first page
    /// let paths = doc.extract_paths(0)?;
    ///
    /// for path in paths {
    ///     println!("Path with {} operations, bbox: {:?}",
    ///         path.operations.len(), path.bbox);
    ///     if path.has_stroke() {
    ///         println!(" Stroked with width: {}", path.stroke_width);
    ///     }
    ///     if path.has_fill() {
    ///         println!(" Filled");
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_paths(&self, page_index: usize) -> Result<Vec<crate::elements::PathContent>> {
        self.extract_paths_with_form_budget(
            page_index,
            FormPathBudget::new(
                MAX_FORM_VISITS_PER_PAGE,
                MAX_FORM_BYTES_PER_PAGE,
                MAX_FORM_OPERATORS_PER_PAGE,
            ),
        )
    }

    pub(super) fn extract_paths_with_form_budget(
        &self,
        page_index: usize,
        form_budget: FormPathBudget,
    ) -> Result<Vec<crate::elements::PathContent>> {
        self.walk_page_paths(page_index, form_budget, None)
    }

    pub(super) fn walk_page_paths(
        &self,
        page_index: usize,
        form_budget: FormPathBudget,
        bottom_pagination: Option<&mut BottomPaginationSeparators>,
    ) -> Result<Vec<crate::elements::PathContent>> {
        self.walk_page_paths_kept(page_index, form_budget, bottom_pagination, PathKeep::All)
    }

    /// The filled paths of the page, as [`Self::extract_paths`] builds them, in one read of the page
    /// stream with the fast path parser. A path painted without a visible fill is dropped as soon as it
    /// is painted. So is a fill that lies outside the page clip: the clip is the bounding box of its
    /// path, cut to the clips that enclose it, and a fill is kept when its bounding box meets it. The read
    /// gives no paths at all for a page stream longer than `byte_limit` or at the first inline image of the
    /// page stream, which [`Self::bounded_page_local_read_passes`] refuses too. A clip inside a form stays
    /// in the form. Forms are read under the page budget of [`Self::extract_paths`]. ~keep
    #[doc(hidden)]
    pub fn extract_bounded_page_filled_paths(
        &self,
        page_index: usize,
        byte_limit: usize,
    ) -> Result<Vec<crate::elements::PathContent>> {
        if self.get_page_content_shared(page_index)?.len() > byte_limit {
            return Ok(Vec::new());
        }
        self.walk_page_paths_kept(
            page_index,
            FormPathBudget::new(
                MAX_FORM_VISITS_PER_PAGE,
                MAX_FORM_BYTES_PER_PAGE,
                MAX_FORM_OPERATORS_PER_PAGE,
            ),
            None,
            PathKeep::VisibleFills,
        )
    }

    fn walk_page_paths_kept(
        &self,
        page_index: usize,
        mut form_budget: FormPathBudget,
        mut bottom_pagination: Option<&mut BottomPaginationSeparators>,
        keep: PathKeep,
    ) -> Result<Vec<crate::elements::PathContent>> {
        let _warnings = self.warning_scope();
        use crate::content::Operator;
        use crate::elements::{LineCap, LineJoin};
        use crate::extractors::paths::{FillRule, PathExtractor, PathGraphicsStateStack};
        use crate::layout::Color;
        use std::ops::ControlFlow;

        let page = self.get_page_shared(page_index)?;
        let page_dict = page.as_dict().ok_or_else(|| Error::ParseError {
            offset: 0,
            reason: "Page is not a dictionary".to_string(),
        })?;

        let paginating = bottom_pagination.is_some();
        // The page's operators are visited straight from the content stream instead of being
        // collected first; only the focused separator query hands over a ready list. ~keep
        let (separator_ops, page_content) = if paginating {
            let Some(operators) = self.separator_operators(page_dict) else {
                return Ok(Vec::new());
            };
            (Some(operators), None)
        } else {
            match self.get_page_content_shared(page_index) {
                Ok(data) => (None, Some(data)),
                Err(error) => {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "decode_page_path_content",
                        page_index,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "returning empty paths after decode failure"
                    );
                    return Ok(Vec::new());
                }
            }
        };

        let mut extractor = PathExtractor::new();
        extractor.set_max_form_depth(self.limits().max_form_depth);
        let fills_only = keep == PathKeep::VisibleFills;
        match keep {
            PathKeep::All => {}
            PathKeep::VisibleFills => extractor.keep_fills_only(),
        }
        let mut refused = false;
        let mut state_stack = PathGraphicsStateStack::new();

        if let Some(resources) = page_dict.get("Resources") {
            let resolved_resources = if let Some(ref_obj) = resources.as_reference() {
                self.load_object_shared(ref_obj)?
            } else {
                std::sync::Arc::new(resources.clone())
            };
            extractor.set_shared_resources(resolved_resources);
        }

        let interrupt = self.limits().interrupt();
        let mut applied = 0_usize;
        let mut apply = |op: Operator| -> ControlFlow<Error> {
            if let Err(error) = crate::limits::check_interrupt_at(interrupt, applied) {
                return ControlFlow::Break(error);
            }
            applied += 1;
            if let Some(evidence) = bottom_pagination.as_deref_mut() {
                evidence.observe(&op, &extractor);
            }
            if fills_only && matches!(op, Operator::InlineImage { .. }) {
                refused = true;
                return ControlFlow::Break(Error::LayoutAnalysis("bounded path read refused".into()));
            }
            match op {
                Operator::SaveState => {
                    state_stack.save();
                    extractor.save_clip();
                }
                Operator::RestoreState => {
                    state_stack.restore();
                    extractor.update_from_path_state(state_stack.current());
                    extractor.restore_clip();
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    let state = state_stack.current_mut();
                    let new_matrix = crate::content::Matrix { a, b, c, d, e, f };
                    // PDF spec ISO 32000-1:2008 §8.3.4: cm concatenates as M_cm × CTM ~keep
                    state.ctm = new_matrix.multiply(&state.ctm);
                    extractor.set_ctm(state.ctm);
                }

                Operator::SetStrokeRgb { r, g, b } => {
                    state_stack.current_mut().stroke_color_rgb = (r, g, b);
                    extractor.set_stroke_color(Color::new(r, g, b));
                }
                Operator::SetStrokeGray { gray } => {
                    state_stack.current_mut().stroke_color_rgb = (gray, gray, gray);
                    extractor.set_stroke_color(Color::new(gray, gray, gray));
                }
                Operator::SetStrokeCmyk { c, m, y, k } => {
                    let (r, g, b) = crate::color::cmyk_to_rgb(c, m, y, k);
                    state_stack.current_mut().stroke_color_rgb = (r, g, b);
                    extractor.set_stroke_color(Color::new(r, g, b));
                }

                Operator::SetFillRgb { r, g, b } => {
                    state_stack.current_mut().fill_color_rgb = (r, g, b);
                    extractor.set_fill_color(Color::new(r, g, b));
                }
                Operator::SetFillGray { gray } => {
                    state_stack.current_mut().fill_color_rgb = (gray, gray, gray);
                    extractor.set_fill_color(Color::new(gray, gray, gray));
                }
                Operator::SetFillCmyk { c, m, y, k } => {
                    let (r, g, b) = crate::color::cmyk_to_rgb(c, m, y, k);
                    state_stack.current_mut().fill_color_rgb = (r, g, b);
                    extractor.set_fill_color(Color::new(r, g, b));
                }

                Operator::SetLineWidth { width } => {
                    state_stack.current_mut().line_width = width;
                    extractor.set_line_width(width);
                }
                Operator::SetLineCap { cap_style } => {
                    state_stack.current_mut().line_cap = cap_style;
                    let cap = match cap_style {
                        1 => LineCap::Round,
                        2 => LineCap::Square,
                        _ => LineCap::Butt,
                    };
                    extractor.set_line_cap(cap);
                }
                Operator::SetExtGState { dict_name } => {
                    self.apply_path_extgstate(&dict_name, &mut extractor, &mut state_stack);
                }
                Operator::SetDash { array, phase } => {
                    state_stack.current_mut().dash = (array.clone(), phase);
                    extractor.set_dash(array, phase);
                }
                Operator::SetLineJoin { join_style } => {
                    state_stack.current_mut().line_join = join_style;
                    let join = match join_style {
                        1 => LineJoin::Round,
                        2 => LineJoin::Bevel,
                        _ => LineJoin::Miter,
                    };
                    extractor.set_line_join(join);
                }

                Operator::MoveTo { x, y } => {
                    extractor.move_to(x, y);
                }
                Operator::LineTo { x, y } => {
                    extractor.line_to(x, y);
                }
                Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => {
                    extractor.curve_to(x1, y1, x2, y2, x3, y3);
                }
                Operator::CurveToV { x2, y2, x3, y3 } => {
                    extractor.curve_to_v(x2, y2, x3, y3);
                }
                Operator::CurveToY { x1, y1, x3, y3 } => {
                    extractor.curve_to_y(x1, y1, x3, y3);
                }
                Operator::Rectangle { x, y, width, height } => {
                    extractor.rectangle(x, y, width, height);
                }
                Operator::ClosePath => {
                    extractor.close_path();
                }

                Operator::Stroke => {
                    extractor.stroke();
                }
                Operator::Fill => {
                    extractor.fill(FillRule::NonZero);
                }
                Operator::FillEvenOdd => {
                    extractor.fill(FillRule::EvenOdd);
                }
                Operator::CloseStroke => {
                    extractor.close_and_stroke();
                }
                Operator::CloseFillStroke => {
                    extractor.close_fill_and_stroke(FillRule::NonZero);
                }
                Operator::FillStroke => {
                    extractor.fill_and_stroke(FillRule::NonZero);
                }
                Operator::FillStrokeEvenOdd => {
                    extractor.fill_and_stroke(FillRule::EvenOdd);
                }
                Operator::CloseFillStrokeEvenOdd => {
                    extractor.close_fill_and_stroke(FillRule::EvenOdd);
                }
                Operator::EndPath => {
                    extractor.end_path();
                }

                Operator::ClipNonZero => {
                    extractor.clip_non_zero();
                }
                Operator::ClipEvenOdd => {
                    extractor.clip_even_odd();
                }

                Operator::Do { name } => {
                    // The focused query observes page-local paths only. ~keep
                    if paginating {
                        return ControlFlow::Continue(());
                    }
                    if let Err(error) =
                        self.process_form_xobject_paths(&name, &mut extractor, &mut state_stack, &mut form_budget)
                    {
                        // A truncated paint sequence cannot safely serve as source evidence. ~keep
                        if form_budget.incomplete {
                            return ControlFlow::Break(error);
                        }
                        crate::diagnostics::diag_warn!(target: LOG_TARGET,
                            error_code = error.telemetry_code(),
                            error_offset = ?error.telemetry_offset(),
                            "failed to process XObject in path extraction"
                        );
                    }
                }

                // Marked content operators — maintain the active Optional
                // Content Group (PDF "layer") so each finalized path gets
                // tagged with the OCG it was emitted under. Per ISO 32000-1
                // §14.6, every `BDC`/`BMC` must be balanced by an `EMC`,
                // so we always push (with `None` for non-`/OC` tags) and
                // always pop — keeps the stack depth in sync with the
                // marked-content nesting. ~keep
                Operator::BeginMarkedContent { .. } => {
                    extractor.push_oc_layer(None);
                }
                Operator::BeginMarkedContentDict { tag, properties } => {
                    let layer = if tag == "OC" {
                        self.resolve_oc_layer_name(extractor.current_resources(), &properties)
                    } else {
                        None
                    };
                    extractor.push_oc_layer(layer);
                }
                Operator::EndMarkedContent => {
                    extractor.pop_oc_layer();
                }
                Operator::Other { ref name, .. } if name == "re" => extractor.rectangle_without_operands(),

                _ => {}
            }
            ControlFlow::Continue(())
        };
        let flow = match (separator_ops, page_content) {
            (Some(operators), _) => operators.into_iter().try_for_each(&mut apply),
            (None, Some(data)) => {
                crate::content::parser::visit_page_path_operators(&data, self.limits().max_operators, &mut apply)
            }
            (None, None) => ControlFlow::Continue(()),
        };
        if let ControlFlow::Break(error) = flow {
            return if refused { Ok(Vec::new()) } else { Err(error) };
        }
        self.limits().check_interrupt()?;

        Ok(extractor.finish())
    }

    /// Resolve a `BDC /OC <properties>` property operand to the human-readable
    /// layer name of the Optional Content it refers to (PDF spec
    /// ISO 32000-1:2008 §8.11, §14.6).
    ///
    /// `properties` is the operand parsed by `Operator::BeginMarkedContentDict`
    /// — per spec it is either:
    ///
    /// 1. An inline dictionary: an OCG (or OCMD) — read its name directly.
    /// 2. A name (e.g. `/MC0`) that references `<resources> /Properties
    ///    <name>` → an OCG or OCMD dictionary → read its name.
    ///
    /// `resources` is the resource dictionary currently in scope: the page
    /// `/Resources` at page level, or the active Form XObject's own
    /// `/Resources` when extracting inside an XObject (§14.6.2, §8.10.1).
    ///
    /// Returns `None` for malformed PDFs, missing `/Resources /Properties`
    /// entries, or optional-content objects without a resolvable name.
    /// Callers treat `None` as "path belongs to no named layer" — extraction
    /// continues normally.
    pub(super) fn resolve_oc_layer_name(
        &self,
        resources: Option<&crate::object::Object>,
        properties: &crate::object::Object,
    ) -> Option<String> {
        const OC_NAME_MAX_DEPTH: u8 = 8;

        if let Some(dict) = properties.as_dict() {
            return self.read_oc_name(dict, OC_NAME_MAX_DEPTH);
        }

        let prop_name = properties.as_name()?;
        let resources_obj = self.deref_object(resources?)?;
        let properties_dict = resources_obj.as_dict()?.get("Properties")?;
        let properties_obj = self.deref_object(properties_dict)?;
        let target = properties_obj.as_dict()?.get(prop_name)?;
        let target_obj = self.deref_object(target)?;
        self.read_oc_name(target_obj.as_dict()?, OC_NAME_MAX_DEPTH)
    }

    /// Read the human-readable layer name from an Optional Content dictionary.
    ///
    /// - An **OCG** (§8.11.2.1) carries its label in `/Name` — a PDF *text
    ///   string*, decoded via [`Self::decode_pdf_text_string`] so
    ///   PDFDocEncoding (Annex D) and UTF-16 (BE/LE, with BOM) layer names
    ///   round-trip identically to the rest of the library.
    /// - An **OCMD** (§8.11.3.2, Table 99) has no `/Name` of its own; its
    ///   member OCGs live in `/OCGs`, which is *either* a single OCG *or* an
    ///   array of them (array entries may be `null`). We follow the first
    ///   entry that resolves to a dictionary and read its name.
    ///
    /// `depth` bounds the `/OCGs` chain so a malformed PDF whose membership
    /// dictionary points back to another OCMD cannot recurse forever.
    /// Returns `None` for missing / non-dictionary / nameless inputs — the
    /// path is simply left unlabelled.
    pub(super) fn read_oc_name(
        &self,
        dict: &std::collections::HashMap<String, crate::object::Object>,
        depth: u8,
    ) -> Option<String> {
        use crate::object::Object;

        if depth == 0 {
            return None;
        }

        if matches!(dict.get("Type").and_then(|t| t.as_name()), Some("OCMD")) {
            let ocgs = self.deref_object(dict.get("OCGs")?)?;
            let first_ocg = match ocgs.as_array() {
                Some(entries) => entries
                    .iter()
                    .find_map(|e| self.deref_object(e).filter(|o| o.as_dict().is_some())),
                None => Some(ResolvedObject::Direct(&ocgs)),
            };
            return self.read_oc_name(first_ocg?.as_dict()?, depth - 1);
        }

        match dict.get("Name")? {
            Object::String(bytes) => Some(Self::decode_pdf_text_string(bytes)),
            // Tolerate a /Name written as a PDF name object (non-conformant,
            // but seen in real exports). ~keep
            Object::Name(s) => Some(s.clone()),
            _ => None,
        }
    }

    fn apply_path_extgstate(
        &self,
        name: &str,
        extractor: &mut crate::extractors::paths::PathExtractor,
        stack: &mut crate::extractors::paths::PathGraphicsStateStack,
    ) {
        extractor.prepare_path_extgstates(name, self.object_recovery_epoch.load(Ordering::Acquire), |reference| {
            self.path_reference_available(reference)
        });
        if extractor.apply_cached_path_extgstate(name, stack.current_mut()) {
            return;
        }
        extractor.extgstate_container(
            |reference| self.path_reference_available(reference),
            |reference| self.load_object_shared(reference),
        );
        let parsed = self.resolve_path_extgstate(name, extractor);
        extractor.cache_path_extgstate(name, parsed);
        extractor.apply_cached_path_extgstate(name, stack.current_mut());
    }

    fn resolve_path_extgstate(
        &self,
        name: &str,
        extractor: &crate::extractors::paths::PathExtractor,
    ) -> crate::rendering::ext_gstate::ParsedExtGState {
        let entry = extractor
            .current_resources()
            .and_then(|resources| resources.as_dict()?.get("ExtGState"));
        let states = match entry {
            Some(entry) if entry.as_reference().is_some() => extractor.loaded_extgstate_container(),
            other => other,
        };
        let resolver = PathStateResolver { doc: self, extractor };
        states
            .and_then(|states| states.as_dict()?.get(name))
            .and_then(|state| crate::rendering::ext_gstate::parse_ext_g_state_inner(state, &resolver).ok())
            .unwrap_or_default()
    }

    fn path_reference_available(&self, reference: crate::object::ObjectRef) -> bool {
        if self
            .object_cache
            .lock_or_recover()
            .get(&reference)
            .is_some_and(|object| !matches!(object, Object::Null))
        {
            return true;
        }
        let Some(entry) = self.xref.get(reference.id) else {
            return false;
        };
        if entry.entry_type != crate::xref::XRefEntryType::Compressed || reference.generation != 0 {
            return false;
        }
        let Ok(stream) = u32::try_from(entry.offset) else {
            return false;
        };
        self.object_stream_cache
            .lock_or_recover()
            .get(&crate::object::ObjectRef::new(stream, 0))
            .and_then(|objects| objects.get(&reference.id))
            .is_some_and(|object| !matches!(object, Object::Null))
    }

    /// Dereference one level of indirection, loading the target object;
    /// pass direct objects through unchanged. `None` if a reference fails to
    /// load — callers treat that as "unresolvable, leave unlabelled".
    pub(super) fn deref_object<'a>(&self, obj: &'a crate::object::Object) -> Option<ResolvedObject<'a>> {
        self.resolve_borrowed(obj).ok()
    }

    /// Extract rectangles from a page.
    ///
    /// Identifies paths that form axis-aligned rectangles.
    pub fn extract_rects(&self, page_index: usize) -> Result<Vec<crate::elements::PathContent>> {
        let paths = self.extract_paths(page_index)?;
        Ok(paths.into_iter().filter(|p| p.is_rectangle()).collect())
    }

    /// Extract straight lines from a page.
    ///
    /// Identifies paths that form a single straight line segment.
    pub fn extract_lines(&self, page_index: usize) -> Result<Vec<crate::elements::PathContent>> {
        let paths = self.extract_paths(page_index)?;
        Ok(paths.into_iter().filter(|p| p.is_straight_line()).collect())
    }

    /// Process paths from a Form XObject.
    ///
    /// This method recursively extracts paths from Form XObjects encountered via the `Do` operator.
    /// It handles:
    /// - XObject resolution from resources
    /// - Type checking (Form vs Image)
    /// - Stream decoding and operator parsing
    /// - Coordinate transformations via /Matrix
    /// - Graphics state isolation
    ///
    /// # Arguments
    ///
    /// * `name` - The XObject name from the `Do` operator
    /// * `extractor` - The path extractor to accumulate paths
    /// * `state_stack` - The graphics state stack for transformations
    fn process_form_xobject_paths(
        &self,
        name: &str,
        extractor: &mut crate::extractors::paths::PathExtractor,
        state_stack: &mut crate::extractors::paths::PathGraphicsStateStack,
        form_budget: &mut FormPathBudget,
    ) -> Result<()> {
        use crate::content::parser::{count_complete_form_path_operators, visit_form_path_operators};
        use crate::content::{Matrix, Operator};
        use crate::elements::{LineCap, LineJoin};
        use crate::extractors::paths::FillRule;
        use crate::layout::Color;

        let xobject_ref = match extractor.resolve_xobject_ref(name, |ref_obj| self.load_object_shared(ref_obj)) {
            Some(r) => r,
            None => return Ok(()),
        };

        if !extractor.can_process_xobject(xobject_ref) {
            return Ok(());
        }
        extractor.push_xobject(xobject_ref);

        let xobject = match self.load_object_shared(xobject_ref) {
            Ok(obj) => obj,
            Err(e) => {
                extractor.pop_xobject_failed();
                return Err(e);
            }
        };
        let xobject_dict = match xobject.as_dict() {
            Some(dict) => dict,
            None => {
                extractor.pop_xobject_failed();
                return Err(Error::ParseError {
                    offset: 0,
                    reason: "XObject is not a dictionary".to_string(),
                });
            }
        };

        match xobject_dict.get("Subtype") {
            Some(subtype_obj) => {
                if let Some(subtype_name) = subtype_obj.as_name() {
                    if subtype_name != "Form" {
                        extractor.pop_xobject();
                        return Ok(());
                    }
                } else {
                    extractor.pop_xobject();
                    return Ok(());
                }
            }
            None => {
                extractor.pop_xobject();
                return Ok(());
            }
        }

        form_budget.charge(1, 0, 0)?;
        // Only successful strict decodes enter this page-local cache. The shared
        // text/image cache can contain recovered prefixes. ~keep
        let stream_data = if let Some(cached) = form_budget.complete_streams.get(&xobject_ref) {
            std::sync::Arc::clone(cached)
        } else {
            let data = match self.decode_form_stream_with_limit(&xobject, xobject_ref, form_budget.decoded_bytes) {
                Ok(data) => std::sync::Arc::new(data),
                Err(error) => {
                    extractor.pop_xobject_failed();
                    return Err(form_budget.incomplete(format!("incomplete Form path decode: {error}")));
                }
            };
            const MAX_STREAM_CACHE_BYTES: usize = 50 * 1024 * 1024;
            if data.len() <= MAX_STREAM_CACHE_BYTES - form_budget.complete_stream_bytes {
                form_budget.complete_stream_bytes += data.len();
                form_budget
                    .complete_streams
                    .insert(xobject_ref, std::sync::Arc::clone(&data));
            }
            data
        };

        // Cached Forms consume the same traversal work on each painted occurrence. ~keep
        form_budget.charge(0, stream_data.len(), 0)?;
        let operator_limit = form_budget.operators.min(self.limits().operator_cap());
        let Some(operator_count) = count_complete_form_path_operators(&stream_data, operator_limit) else {
            extractor.pop_xobject_failed();
            return Err(form_budget.incomplete("incomplete Form path parse".into()));
        };

        form_budget.charge(0, 0, operator_count)?;
        let matrix = if let Some(matrix_obj) = xobject_dict.get("Matrix") {
            if let Some(array) = matrix_obj.as_array() {
                if array.len() >= 6 {
                    let mut matrix = Matrix::identity();
                    let mut values = [0.0f32; 6];
                    let mut valid = true;

                    for (i, val) in array.iter().take(6).enumerate() {
                        let num = if let Some(f) = val.as_real() {
                            f as f32
                        } else if let Some(i_val) = val.as_integer() {
                            i_val as f32
                        } else {
                            valid = false;
                            break;
                        };
                        values[i] = num;
                    }

                    if valid {
                        matrix.a = values[0];
                        matrix.b = values[1];
                        matrix.c = values[2];
                        matrix.d = values[3];
                        matrix.e = values[4];
                        matrix.f = values[5];
                        matrix
                    } else {
                        Matrix::identity()
                    }
                } else {
                    Matrix::identity()
                }
            } else {
                Matrix::identity()
            }
        } else {
            Matrix::identity()
        };

        let state_frame = state_stack.enter_form();
        let clip_frame = extractor.enter_form_clip();

        if extractor.has_current_path() {
            extractor.end_path();
        }

        // Apply XObject transformation to CTM
        // PDF spec ISO 32000-1:2008 §8.10.1: Form XObject Matrix concatenates as M × CTM ~keep
        let state = state_stack.current_mut();
        state.ctm = matrix.multiply(&state.ctm);
        extractor.set_ctm(state.ctm);

        // Switch resource scope to this Form XObject's own /Resources, if any.
        // Form XObjects with their own Resources define a fresh XObject name
        // scope (ISO 32000-1 §8.10.1). Looking up nested `Do` names against the
        // parent scope can pick up unrelated sibling forms with colliding
        // names, which turns sibling Form XObjects into a cross-recursive tree
        // (O(N!) traversals and unbounded path accumulation). ~keep
        let saved_scope = if let Some(xobj_resources) = xobject_dict.get("Resources") {
            let resolved = if let Some(res_ref) = xobj_resources.as_reference() {
                self.load_object_shared(res_ref)
                    .unwrap_or_else(|_| std::sync::Arc::new(xobj_resources.clone()))
            } else {
                std::sync::Arc::new(xobj_resources.clone())
            };
            Some(extractor.swap_resources(Some(resolved)))
        } else {
            None
        };

        // Remember the marked-content nesting depth on entry so we can drop
        // anything this XObject leaves unbalanced (see truncate below). ~keep
        let oc_base_depth = extractor.oc_layer_depth();
        let oc_floor = extractor.set_oc_layer_floor(oc_base_depth);

        let mut nested_failure = None;
        visit_form_path_operators(&stream_data, operator_limit, |op| {
            if nested_failure.is_some() {
                return;
            }
            match op {
                Operator::SaveState => {
                    state_stack.save();
                    extractor.save_clip();
                }
                Operator::RestoreState => {
                    state_stack.restore();
                    extractor.update_from_path_state(state_stack.current());
                    extractor.restore_clip();
                }
                Operator::Cm { a, b, c, d, e, f } => {
                    let state = state_stack.current_mut();
                    let new_matrix = Matrix { a, b, c, d, e, f };
                    // PDF spec ISO 32000-1:2008 §8.3.4: cm concatenates as M_cm × CTM ~keep
                    state.ctm = new_matrix.multiply(&state.ctm);
                    extractor.set_ctm(state.ctm);
                }

                // Color and line style operators — must update both state_stack
                // and extractor so q/Q save/restore works correctly. ~keep
                Operator::SetStrokeRgb { r, g, b } => {
                    state_stack.current_mut().stroke_color_rgb = (r, g, b);
                    extractor.set_stroke_color(Color::new(r, g, b));
                }
                Operator::SetStrokeGray { gray } => {
                    state_stack.current_mut().stroke_color_rgb = (gray, gray, gray);
                    extractor.set_stroke_color(Color::new(gray, gray, gray));
                }
                Operator::SetStrokeCmyk { c, m, y, k } => {
                    let (r, g, b) = crate::color::cmyk_to_rgb(c, m, y, k);
                    state_stack.current_mut().stroke_color_rgb = (r, g, b);
                    extractor.set_stroke_color(Color::new(r, g, b));
                }
                Operator::SetFillRgb { r, g, b } => {
                    state_stack.current_mut().fill_color_rgb = (r, g, b);
                    extractor.set_fill_color(Color::new(r, g, b));
                }
                Operator::SetFillGray { gray } => {
                    state_stack.current_mut().fill_color_rgb = (gray, gray, gray);
                    extractor.set_fill_color(Color::new(gray, gray, gray));
                }
                Operator::SetFillCmyk { c, m, y, k } => {
                    let (r, g, b) = crate::color::cmyk_to_rgb(c, m, y, k);
                    state_stack.current_mut().fill_color_rgb = (r, g, b);
                    extractor.set_fill_color(Color::new(r, g, b));
                }
                Operator::SetLineWidth { width } => {
                    state_stack.current_mut().line_width = width;
                    extractor.set_line_width(width);
                }
                Operator::SetLineCap { cap_style } => {
                    state_stack.current_mut().line_cap = cap_style;
                    let cap = match cap_style {
                        1 => LineCap::Round,
                        2 => LineCap::Square,
                        _ => LineCap::Butt,
                    };
                    extractor.set_line_cap(cap);
                }
                Operator::SetExtGState { dict_name } => {
                    self.apply_path_extgstate(&dict_name, extractor, state_stack);
                }
                Operator::SetDash { array, phase } => {
                    state_stack.current_mut().dash = (array.clone(), phase);
                    extractor.set_dash(array, phase);
                }
                Operator::SetLineJoin { join_style } => {
                    state_stack.current_mut().line_join = join_style;
                    let join = match join_style {
                        1 => LineJoin::Round,
                        2 => LineJoin::Bevel,
                        _ => LineJoin::Miter,
                    };
                    extractor.set_line_join(join);
                }

                Operator::MoveTo { x, y } => extractor.move_to(x, y),
                Operator::LineTo { x, y } => extractor.line_to(x, y),
                Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => {
                    extractor.curve_to(x1, y1, x2, y2, x3, y3);
                }
                Operator::CurveToV { x2, y2, x3, y3 } => {
                    extractor.curve_to_v(x2, y2, x3, y3);
                }
                Operator::CurveToY { x1, y1, x3, y3 } => {
                    extractor.curve_to_y(x1, y1, x3, y3);
                }
                Operator::Rectangle { x, y, width, height } => {
                    extractor.rectangle(x, y, width, height);
                }
                Operator::ClosePath => extractor.close_path(),

                Operator::Stroke => extractor.stroke(),
                Operator::CloseStroke => extractor.close_and_stroke(),
                Operator::Fill => extractor.fill(FillRule::NonZero),
                Operator::FillEvenOdd => extractor.fill(FillRule::EvenOdd),
                Operator::CloseFillStroke => extractor.close_fill_and_stroke(FillRule::NonZero),
                Operator::FillStroke => extractor.fill_and_stroke(FillRule::NonZero),
                Operator::FillStrokeEvenOdd => extractor.fill_and_stroke(FillRule::EvenOdd),
                Operator::CloseFillStrokeEvenOdd => {
                    extractor.close_fill_and_stroke(FillRule::EvenOdd);
                }
                Operator::EndPath => extractor.end_path(),

                Operator::ClipNonZero => {
                    extractor.clip_non_zero();
                }
                Operator::ClipEvenOdd => {
                    extractor.clip_even_odd();
                }

                Operator::Do { name: nested_name } => {
                    if let Err(error) =
                        self.process_form_xobject_paths(&nested_name, extractor, state_stack, form_budget)
                    {
                        if form_budget.incomplete {
                            nested_failure = Some(error);
                            return;
                        }
                        crate::diagnostics::diag_warn!(target: LOG_TARGET,
                            error_code = error.telemetry_code(),
                            error_offset = ?error.telemetry_offset(),
                            "failed to process nested XObject"
                        );
                    }
                }

                // Marked content — same Optional Content Group ("layer")
                // tracking as the page-level loop, but `/OC` property
                // references resolve against *this* XObject's resource scope
                // (swapped in above), per §14.6.2 + §8.10.1. CAD exports that
                // reuse Form XObjects for repeated symbols (gridline labels,
                // callouts) carry their `/OC` markers and local `/Properties`
                // here rather than on the page. ~keep
                Operator::BeginMarkedContent { .. } => {
                    extractor.push_oc_layer(None);
                }
                Operator::BeginMarkedContentDict { tag, properties } => {
                    let layer = if tag == "OC" {
                        self.resolve_oc_layer_name(extractor.current_resources(), &properties)
                    } else {
                        None
                    };
                    extractor.push_oc_layer(layer);
                }
                Operator::EndMarkedContent => {
                    extractor.pop_oc_layer();
                }
                Operator::Other { ref name, .. } if name == "re" => extractor.rectangle_without_operands(),

                _ => {}
            }
        });
        if let Some(error) = nested_failure {
            return Err(error);
        }

        if extractor.has_current_path() {
            extractor.end_path();
        }

        extractor.truncate_oc_layers(oc_base_depth);
        extractor.set_oc_layer_floor(oc_floor);

        if let Some(saved) = saved_scope {
            extractor.restore_resources(saved);
        }

        state_stack.leave_form(state_frame);
        extractor.update_from_path_state(state_stack.current());
        extractor.leave_form_clip(clip_frame);

        extractor.pop_xobject();

        Ok(())
    }

    /// Extract paths from a specific rectangular region of a page.
    ///
    /// Only paths whose bounding box intersects the specified region are returned.
    ///
    /// # Arguments
    ///
    /// * `page_index` - Zero-based page index
    /// * `region` - The rectangular region to extract from
    ///
    /// # Returns
    ///
    /// A vector of `PathContent` objects within the specified region.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use xberg_native_pdf::document::PdfDocument;
    /// # use xberg_native_pdf::geometry::Rect;
    /// # fn example() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut doc = PdfDocument::open("example.pdf")?;
    ///
    /// // Extract paths from a specific region (e.g., header area)
    /// let header_region = Rect::new(0.0, 700.0, 612.0, 92.0);
    /// let paths = doc.extract_paths_in_rect(0, header_region)?;
    ///
    /// println!("Found {} paths in header region", paths.len());
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_paths_in_rect(
        &self,
        page_index: usize,
        region: crate::geometry::Rect,
    ) -> Result<Vec<crate::elements::PathContent>> {
        let paths = self.extract_paths(page_index)?;

        // Filter paths by region intersection against RENDERED extents: a
        // region query answers "what does the reader see here", so a rule
        // whose drawn bar crosses the region must match even when its
        // geometric bbox is a distant speck. Identical to the
        // geometric test for unstroked paths. ~keep
        Ok(paths
            .into_iter()
            .filter(|path| path.rendered_bbox().intersects(&region))
            .collect())
    }
}

/// Lets the shared ExtGState parser load references through the extractor's failure ledger:
/// a failed load is remembered, and retried only after recovery publishes the object. ~keep
struct PathStateResolver<'a> {
    doc: &'a PdfDocument,
    extractor: &'a crate::extractors::paths::PathExtractor,
}

impl crate::rendering::ext_gstate::ObjectResolver for PathStateResolver<'_> {
    fn resolve_object<'a>(&self, obj: &'a Object) -> Result<ResolvedObject<'a>> {
        let Some(reference) = obj.as_reference() else {
            return Ok(ResolvedObject::Direct(obj));
        };
        self.extractor
            .load_path_object(
                reference,
                |reference| self.doc.path_reference_available(reference),
                |reference| self.doc.load_object_shared(reference),
            )
            .map(ResolvedObject::Shared)
            .ok_or_else(|| Error::ParseError {
                offset: 0,
                reason: "ExtGState reference could not be loaded".to_string(),
            })
    }
}
